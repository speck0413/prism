//! Chat modes: `Auto | Chat | Code` and the three kinds of message the router tells apart.
//!
//! `Mode` is the person's choice, kept per chat session. `Kind` is what one message is, from the
//! router's `KIND:` line. [`decide`] turns the two into what happens to the message ([`Route`]).
//! An ask or research message runs on a [`Profile`]: the tools, MCP servers, subagents and system
//! prompt sections of that call. A live session keeps its profile until a message needs another;
//! only then does it restart with `--resume` (one uncached turn, written to the Logs).
//!
//! No wording a model reads lives here; see `defaults/prompts/` (`router`, `mode-research`,
//! `chat-handoff`).

use crate::backend::SessionRequest;
use crate::setup::{Overrides, Setup};
use crate::workspace::Workspace;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What the person chose for a chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// The router decides per message.
    #[default]
    Auto,
    /// Every message is a question or a lookup, never a plan.
    Chat,
    /// Every message goes to the planner.
    Code,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Auto, Mode::Chat, Mode::Code];

    /// The word on the control.
    pub fn label(self) -> &'static str {
        match self {
            Mode::Auto => "Auto",
            Mode::Chat => "Chat",
            Mode::Code => "Code",
        }
    }

    /// The mode after this one on Alt+M.
    pub fn next(self) -> Mode {
        match self {
            Mode::Auto => Mode::Chat,
            Mode::Chat => Mode::Code,
            Mode::Code => Mode::Auto,
        }
    }

    /// `auto`, `chat` or `code` in any case.
    pub fn parse(word: &str) -> Option<Mode> {
        Mode::ALL
            .into_iter()
            .find(|m| m.label().eq_ignore_ascii_case(word.trim()))
    }
}

/// What one message is, as the router says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A question: answered from what the model knows, no tools.
    #[default]
    Ask,
    /// Needs current facts from the web.
    Research,
    /// Asks for files or code to be made or changed.
    Build,
}

impl Kind {
    /// `ask`, `research` or `build` in any case.
    pub fn parse(word: &str) -> Option<Kind> {
        match word.trim().to_ascii_lowercase().as_str() {
            "ask" => Some(Kind::Ask),
            "research" => Some(Kind::Research),
            "build" => Some(Kind::Build),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Kind::Ask => "ask",
            Kind::Research => "research",
            Kind::Build => "build",
        }
    }
}

/// What happens to a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// A chat turn on this profile.
    Chat(Kind),
    /// Straight to the planner.
    Plan,
    /// Auto found a build request: offer "Make this a task" instead of answering.
    Suggest,
}

impl Route {
    /// The word a session event carries: `ask`, `research`, `build` (a chat turn on that profile,
    /// build only from a forced profile), `plan` or `suggest`.
    pub fn wire(self) -> &'static str {
        match self {
            Route::Chat(k) => k.word(),
            Route::Plan => "plan",
            Route::Suggest => "suggest",
        }
    }

    pub fn from_wire(word: &str) -> Option<Route> {
        match word {
            "plan" => Some(Route::Plan),
            "suggest" => Some(Route::Suggest),
            other => Kind::parse(other).map(Route::Chat),
        }
    }
}

/// What a front end says about one message it sends to a session that routes on the host: the
/// chat's mode, a profile it already knows the message needs (an answered offer is `ask`), a
/// forced `/web`, and the MCP servers the person turned on. Nothing set: the message goes to
/// the session as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendOpts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<Kind>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub web: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<String>,
    /// For Code mode: the workflow tier for the tasks this message makes (`auto`, `quick`,
    /// `standard`, `full`); empty means `[flow] tier`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tier: String,
}

impl SendOpts {
    /// Whether the host should route this message.
    pub fn routed(&self) -> bool {
        self.mode.is_some() || self.profile.is_some() || self.web
    }
}

/// The mode, the router's kind (`None` where the router is not asked) and a forced `/web` give
/// the route. In Chat a build request is still just a message; in Code the router is not asked.
pub fn decide(mode: Mode, kind: Option<Kind>, web: bool) -> Route {
    if web {
        return Route::Chat(Kind::Research);
    }
    match (mode, kind.unwrap_or_default()) {
        (Mode::Code, _) => Route::Plan,
        (Mode::Auto, Kind::Build) => Route::Suggest,
        (_, Kind::Research) => Route::Chat(Kind::Research),
        _ => Route::Chat(Kind::Ask),
    }
}

/// Whether a message needs the router: not in Code mode, and not when `/web` already decided.
pub fn needs_router(mode: Mode, web: bool) -> bool {
    mode != Mode::Code && !web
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

/// The chat's request for the planner: the conversation so far, as the handoff template frames it.
pub fn handoff_request(ws: &Workspace, turns: &[(bool, String)]) -> String {
    let label = |user: bool| {
        crate::templates::message(
            Some(ws),
            if user {
                "handoff_user"
            } else {
                "handoff_assistant"
            },
            &[],
        )
    };
    let conversation = turns
        .iter()
        .map(|(user, text)| format!("{}: {}", label(*user), text.trim()))
        .collect::<Vec<_>>()
        .join("\n\n");
    crate::templates::text(Some(ws), "chat-handoff", &[("conversation", &conversation)])
}

/// What a chat session remembers between runs: its mode and the profile it last used.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub mode: Mode,
    /// The kind of the last chat turn (what `harness context` measures).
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
    fn modes_cycle_and_parse() {
        assert_eq!(Mode::default(), Mode::Auto);
        assert_eq!(Mode::Auto.next(), Mode::Chat);
        assert_eq!(Mode::Chat.next(), Mode::Code);
        assert_eq!(Mode::Code.next(), Mode::Auto);
        assert_eq!(Mode::parse(" CODE "), Some(Mode::Code));
        assert_eq!(Mode::parse("x"), None);
    }

    #[test]
    fn the_route_follows_mode_and_kind() {
        use Kind::*;
        assert_eq!(decide(Mode::Auto, Some(Ask), false), Route::Chat(Ask));
        assert_eq!(
            decide(Mode::Auto, Some(Research), false),
            Route::Chat(Research)
        );
        assert_eq!(decide(Mode::Auto, Some(Build), false), Route::Suggest);
        assert_eq!(decide(Mode::Chat, Some(Build), false), Route::Chat(Ask));
        assert_eq!(
            decide(Mode::Chat, Some(Research), false),
            Route::Chat(Research)
        );
        for k in [Ask, Research, Build] {
            assert_eq!(decide(Mode::Code, Some(k), false), Route::Plan);
        }
        assert_eq!(decide(Mode::Code, None, false), Route::Plan);
        assert_eq!(decide(Mode::Auto, None, false), Route::Chat(Ask));
        assert_eq!(decide(Mode::Chat, Some(Ask), true), Route::Chat(Research));
        assert!(!needs_router(Mode::Code, false));
        assert!(!needs_router(Mode::Chat, true));
        assert!(needs_router(Mode::Auto, false));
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
                mode: Mode::Code,
                profile: Some(Kind::Research),
            },
        );
        save(&ws, "s2", &Saved::default());
        assert_eq!(recall(&ws, "s1").unwrap().mode, Mode::Code);
        assert_eq!(recall(&ws, "s1").unwrap().profile, Some(Kind::Research));
        assert_eq!(recall(&ws, "s2").unwrap().mode, Mode::Auto);
    }
}
