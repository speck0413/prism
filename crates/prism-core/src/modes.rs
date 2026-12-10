//! Chat kinds: a message is an ask (a plain chat turn) or research (`/web`: it may search the web).
//!
//! An ask or research message runs on a [`Profile`]: the tools, MCP servers, subagents and system
//! prompt sections of that call. A live session keeps its profile until a message needs another;
//! only then does it restart with `--resume` (one uncached turn, written to the Logs).
//!
//! No wording a model reads lives here; see `defaults/prompts/` (`mode-research`).

use crate::backend::SessionRequest;
use crate::setup::{Overrides, Setup};
use crate::workspace::Workspace;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What one message is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A question: answered from what the model knows, no tools.
    #[default]
    Ask,
    /// Needs current facts from the web.
    Research,
}

impl Kind {
    /// `ask` or `research` in any case.
    pub fn parse(word: &str) -> Option<Kind> {
        match word.trim().to_ascii_lowercase().as_str() {
            "ask" => Some(Kind::Ask),
            "research" => Some(Kind::Research),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Kind::Ask => "ask",
            Kind::Research => "research",
        }
    }
}

/// What a front end says about one message it sends to a session: the profile it needs, a
/// forced `/web`, and the MCP servers the person turned on. Nothing set: the message goes to
/// the session as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendOpts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<Kind>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub web: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<String>,
    /// Topics (`<chat>/<thread>`) the person pointed to with `@`; a chat holder names each one
    /// in a line before the message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
    /// Files the person attached, as paths relative to the project; a chat holder names each one
    /// in a line before the message (never the file's bytes).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

impl SendOpts {
    /// Whether the host should route this message.
    pub fn routed(&self) -> bool {
        self.profile.is_some() || self.web
    }
}

/// The message the agent gets for what the person sent with attached files: a line per file
/// naming its path (`attached_file`), then the person's text, or `attached_only` when they wrote
/// nothing. Without files, the text as it is.
pub fn with_attachments(ws: Option<&Workspace>, files: &[String], text: &str) -> String {
    if files.is_empty() {
        return text.to_string();
    }
    let mut lines: Vec<String> = files
        .iter()
        .map(|f| crate::templates::message(ws, "attached_file", &[("path", f.as_str())]))
        .collect();
    lines.push(if text.trim().is_empty() {
        crate::templates::message(ws, "attached_only", &[])
    } else {
        text.to_string()
    });
    lines.join("\n")
}

/// The other way round, for showing a message again: the attached files' paths and the person's
/// own text, without the lines Prism added for the agent.
pub fn split_attachments(ws: Option<&Workspace>, message: &str) -> (Vec<String>, String) {
    const MARK: &str = "\u{1}";
    let line = crate::templates::message(ws, "attached_file", &[("path", MARK)]);
    let only = crate::templates::message(ws, "attached_only", &[]);
    let Some((pre, post)) = line.split_once(MARK) else {
        return (Vec::new(), message.to_string());
    };
    let mut files = Vec::new();
    let mut rest = message;
    while !rest.is_empty() {
        let (first, more) = rest.split_once('\n').unwrap_or((rest, ""));
        let path = first
            .strip_prefix(pre)
            .and_then(|r| r.strip_suffix(post))
            .filter(|p| !pre.is_empty() && !p.is_empty());
        let Some(p) = path else { break };
        files.push(p.to_string());
        rest = more;
    }
    if files.is_empty() {
        return (files, message.to_string());
    }
    let text = if rest.trim() == only.trim() {
        String::new()
    } else {
        rest.to_string()
    };
    (files, text)
}

/// `/web <question>`: the question, `Some("")` for a bare `/web`, `None` for anything else.
pub fn web_question(line: &str) -> Option<&str> {
    let rest = line.trim().strip_prefix("/web")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// The calls of one kind, as a live session runs them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub kind: Kind,
    pub model: String,
    pub tools: Vec<String>,
    /// `mcp.json` servers attached (the ones the person enabled, plus `research_mcp` in research).
    pub mcp: Vec<String>,
}

/// The tool names that need an allow rule to run without a prompt in a one-shot or live call.
const WEB_TOOLS: [&str; 2] = ["WebSearch", "WebFetch"];

impl Setup {
    /// The session request for a chat turn of `kind` (ask or research): its tools, no subagents,
    /// rules left in the manifest, research's servers and web allowances. `model` is a setting
    /// (family or id) or `None` for the configured one; `enabled` are the servers the person
    /// turned on.
    pub fn chat_session(
        &self,
        ws: &Workspace,
        kind: Kind,
        model: Option<&str>,
        resume: Option<&str>,
        enabled: &[String],
    ) -> Result<(Profile, SessionRequest)> {
        let m = &self.config.modes;
        let research = kind == Kind::Research;
        let tools: Vec<String> = if research {
            m.research_tools.clone()
        } else {
            m.ask_tools.clone()
        };
        let mut mcp: Vec<String> = enabled.to_vec();
        if research {
            mcp.extend(m.research_mcp.iter().cloned());
        }
        mcp.sort();
        mcp.dedup();
        let extra: Vec<String> = WEB_TOOLS
            .iter()
            .filter(|t| tools.iter().any(|x| x == *t))
            .map(|t| t.to_string())
            .collect();
        let mut req = self.session(
            ws,
            Overrides {
                model,
                tools: Some(&tools),
                extra_allow: &extra,
                enabled_mcp: &mcp,
                resume,
                ..Overrides::default()
            },
        );
        req.spec.agents.clear();
        req.spec.effort = self.config.chat.effort.clone();
        let mut prompt = crate::prompt::render_lean(ws, &tools)?;
        if research {
            let note = crate::templates::text(Some(ws), "mode-research", &[]);
            if !note.trim().is_empty() {
                prompt.push('\n');
                prompt.push_str(note.trim_end());
            }
        }
        req.spec.system_prompt = prompt;
        let profile = Profile {
            kind,
            model: req.spec.model.clone(),
            tools,
            mcp: req.spec.enabled_mcp.clone(),
        };
        Ok((profile, req))
    }
}

/// What a chat session remembers between runs: the profile it last used.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    /// The kind of the last chat turn (what `prism context` measures).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<Kind>,
}

fn store_path(ws: &Workspace) -> std::path::PathBuf {
    ws.dir().join("runs").join("chat-modes.json")
}

fn read_all(ws: &Workspace) -> BTreeMap<String, Saved> {
    std::fs::read_to_string(store_path(ws))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Write `saved` under the chat's session id.
pub fn save(ws: &Workspace, session_id: &str, saved: &Saved) {
    if session_id.is_empty() {
        return;
    }
    let mut all = read_all(ws);
    all.insert(session_id.to_string(), saved.clone());
    let path = store_path(ws);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string_pretty(&all) {
        let _ = std::fs::write(path, text);
    }
}

/// What was saved for the session, if anything.
pub fn recall(ws: &Workspace, session_id: &str) -> Option<Saved> {
    read_all(ws).remove(session_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_lines_go_to_the_agent_and_come_off_again_for_people() {
        let files = vec![
            ".prism/uploads/a b.png".to_string(),
            "notes.txt".to_string(),
        ];
        let sent = with_attachments(None, &files, "what is this?\nsecond line");
        assert!(sent.contains("Read it with your Read tool"), "{sent}");
        assert_eq!(
            split_attachments(None, &sent),
            (files.clone(), "what is this?\nsecond line".to_string())
        );
        // Files alone: the agent gets a line that says so; people see no text.
        let alone = with_attachments(None, &files[..1], "");
        assert!(alone.contains("without a message"), "{alone}");
        assert_eq!(
            split_attachments(None, &alone),
            (files[..1].to_vec(), String::new())
        );
        // A message without files is left as it is.
        assert_eq!(with_attachments(None, &[], "hi"), "hi");
        assert_eq!(
            split_attachments(None, "hi"),
            (Vec::new(), "hi".to_string())
        );
    }

    #[test]
    fn web_needs_the_whole_word() {
        assert_eq!(
            web_question("/web rust 2027 release"),
            Some("rust 2027 release")
        );
        assert_eq!(web_question("/web"), Some(""));
        assert_eq!(web_question("/webfoo"), None);
        assert_eq!(web_question("hello /web"), None);
    }

    #[test]
    fn saved_modes_round_trip_per_session() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        assert_eq!(recall(&ws, "s1"), None);
        save(
            &ws,
            "s1",
            &Saved {
                profile: Some(Kind::Research),
            },
        );
        save(&ws, "s2", &Saved::default());
        assert_eq!(recall(&ws, "s1").unwrap().profile, Some(Kind::Research));
        assert_eq!(recall(&ws, "s2").unwrap().profile, None);
    }
}
