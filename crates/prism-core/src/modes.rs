//! Chat kinds: a message is an ask (a plain chat turn), research (`/web`: it may search the web)
//! or code (a turn of a chat in Code mode: it may edit and run).
//!
//! A chat has a [`Mode`] the person picks: Ask (read-only), Code (edit and run, with the run
//! role's permissions and a git checkpoint per turn) or Plan ("Plan it with me" in the chat). The
//! mode is kept per chat (`runs/chat-mode.json`).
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
    /// A turn of a chat in Code mode: edits and runs, as the run role does.
    Code,
}

impl Kind {
    /// `ask` or `research` in any case.
    pub fn parse(word: &str) -> Option<Kind> {
        match word.trim().to_ascii_lowercase().as_str() {
            "ask" => Some(Kind::Ask),
            "research" => Some(Kind::Research),
            "code" => Some(Kind::Code),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Kind::Ask => "ask",
            Kind::Research => "research",
            Kind::Code => "code",
        }
    }
}

/// What a chat does with the messages typed into it, picked beside the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Answers; read-only tools (`[modes] ask_tools`).
    #[default]
    Ask,
    /// Edits and runs with the run role's tools, permissions, sandbox and deny list.
    Code,
    /// "Plan it with me" in the chat: the interview, numbered drafts, then the spec and cards.
    Plan,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Ask, Mode::Code, Mode::Plan];

    /// `ask`, `code` or `plan` in any case.
    pub fn parse(word: &str) -> Option<Mode> {
        match word.trim().to_ascii_lowercase().as_str() {
            "ask" => Some(Mode::Ask),
            "code" => Some(Mode::Code),
            "plan" => Some(Mode::Plan),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Mode::Ask => "ask",
            Mode::Code => "code",
            Mode::Plan => "plan",
        }
    }

    /// The kind of a plain message in this mode (Plan never reaches a live session).
    pub fn kind(self) -> Kind {
        match self {
            Mode::Code => Kind::Code,
            _ => Kind::Ask,
        }
    }
}

/// `/ask`, `/code` or `/plan` typed alone (an argument after `/plan` says what kind of plan:
/// `new`, `feature` or `bug`): the mode, and the argument.
pub fn mode_command(line: &str) -> Option<(Mode, &str)> {
    let rest = line.trim().strip_prefix('/')?;
    let (word, arg) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let mode = match word {
        "ask" => Mode::Ask,
        "code" => Mode::Code,
        "plan" => Mode::Plan,
        // `/import` is Plan mode with an import as the next plan.
        "import" => return Some((Mode::Plan, "import")),
        _ => return None,
    };
    Some((mode, arg.trim()))
}

/// `/undo` typed alone, or `/undo N`: the turn to undo (`None`: the last one that can be).
pub fn undo_command(line: &str) -> Option<Option<&str>> {
    let rest = line.trim().strip_prefix("/undo")?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let arg = rest.trim();
    Some((!arg.is_empty()).then_some(arg))
}

/// Undo a Code turn of the chat `key`: `turn`, or the last one that can be undone. The text
/// that says what happened, and the turn and its files when it was undone.
pub fn undo_turn(
    ws: &Workspace,
    key: &str,
    turn: Option<&str>,
) -> (String, Option<(String, Vec<String>)>) {
    let msg = |k: &str, vars: &[(&str, &str)]| crate::templates::message(Some(ws), k, vars);
    let id = match turn {
        Some(t) => Some(t.to_string()),
        None => crate::checkpoint::last_undoable(&ws.root, key),
    };
    let Some(id) = id else {
        return (msg("undo_none", &[]), None);
    };
    match crate::checkpoint::undo(&ws.root, key, &id) {
        Ok(files) => {
            let n = files.len().to_string();
            (msg("undo_done", &[("n", &n)]), Some((id, files)))
        }
        Err(e) => (msg("undo_failed", &[("why", &format!("{e:#}"))]), None),
    }
}

/// A chat's mode, kept between runs, and the plan its Plan mode is working on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMode {
    #[serde(default)]
    pub mode: Mode,
    /// The plan (id) the chat's Plan mode is on; `None`: the next message starts one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// The kind of plan the next one starts as (`new`, `feature`, `bug`); empty: Prism picks.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub plan_kind: String,
    /// Checkpoints taken so far (the next Code turn's is one more).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub turns: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

fn mode_path(ws: &Workspace) -> std::path::PathBuf {
    ws.dir().join("runs").join("chat-mode.json")
}

fn read_modes(ws: &Workspace) -> BTreeMap<String, ChatMode> {
    std::fs::read_to_string(mode_path(ws))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// The chat's mode (Ask when nothing was kept). `chat` is the chat's id.
pub fn chat_mode(ws: &Workspace, chat: &str) -> ChatMode {
    read_modes(ws).remove(chat).unwrap_or_default()
}

/// The chat's mode when one was kept (`None`: the chat never chose one).
pub fn kept_mode(ws: &Workspace, chat: &str) -> Option<ChatMode> {
    read_modes(ws).remove(chat)
}

/// Keep `mode` for the chat.
pub fn set_chat_mode(ws: &Workspace, chat: &str, mode: &ChatMode) {
    if chat.is_empty() {
        return;
    }
    // Under the file's lock, read whole: holders that keep their chats' modes at once never
    // lose each other's, and a file that does not parse is left as it is.
    let path = mode_path(ws);
    let _ = crate::statefile::locked(&path, || {
        let mut all: BTreeMap<String, ChatMode> = crate::statefile::read_json_or_default(&path)?;
        all.insert(chat.to_string(), mode.clone());
        crate::statefile::write(&path, &serde_json::to_vec_pretty(&all)?)
    });
}

/// Switch the chat `key` to the mode `word` (`ask`, `code`, `plan`; a word after `plan` says
/// what kind of plan the next one is: `new`, `feature`, `bug` or `import`) and keep it. Returns the key
/// of the message that says so, or the key of the message that
/// says the word was wrong.
pub fn switch(
    ws: &Workspace,
    key: &str,
    mode: &mut ChatMode,
    word: &str,
) -> std::result::Result<&'static str, &'static str> {
    let word = word.trim();
    let (w, arg) = word.split_once(char::is_whitespace).unwrap_or((word, ""));
    let next = Mode::parse(w).ok_or("mode_unknown")?;
    let kind = crate::plan::Mode::parse(arg.trim());
    if next == Mode::Plan && !arg.trim().is_empty() && kind.is_none() {
        return Err("mode_plan_kind");
    }
    mode.mode = next;
    if let Some(k) = kind {
        mode.plan_kind = k.word().to_string();
        // Asking for a kind of plan starts a new one with the next message.
        mode.plan = None;
    }
    set_chat_mode(ws, key, mode);
    let note = match next {
        Mode::Ask => "mode_now_ask",
        Mode::Code => "mode_now_code",
        Mode::Plan if kind == Some(crate::plan::Mode::Import) => "mode_now_import",
        Mode::Plan => "mode_now_plan",
    };
    Ok(note)
}

impl ChatMode {
    /// The kind of plan the chat's next Plan-mode message starts (or Prism's pick).
    pub fn plan_kind(&self, ws: &Workspace) -> crate::plan::Mode {
        crate::plan::Mode::parse(&self.plan_kind).unwrap_or_else(|| crate::plan::chat_kind(ws))
    }

    /// After a Plan-mode message: the chat stays on the plan until it is done. Kept for `key`.
    pub fn planned(&mut self, ws: &Workspace, key: &str, reply: &crate::plan::ChatReply) {
        self.plan = (!reply.done).then(|| reply.id.clone());
        if reply.done {
            self.plan_kind.clear();
        }
        set_chat_mode(ws, key, self);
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
    /// What the web app knows about the screen the message was sent from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<Device>,
}

/// The device a message was sent from, as the web app reports it: the agent gets it as a short
/// block (`device-context`) after the message, so "the bar got huge" can be read against a real
/// screen. `picked` is the element the person tapped to point at, when they did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    /// Opened from the Home Screen (no browser bars).
    #[serde(default)]
    pub standalone: bool,
    #[serde(default)]
    pub touch: bool,
    /// The screen or tab the person is on.
    #[serde(default)]
    pub screen: String,
    #[serde(default)]
    pub picked: String,
}

/// The first line of the device block: how a shown message drops it again.
const DEVICE_HEAD: &str = "Device context (from the web app):";

fn one_line(s: &str, max: usize) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}

/// `text` with the device block after it (from the `device-context` template); without a device,
/// the text as it is.
pub fn with_device(ws: Option<&Workspace>, device: Option<&Device>, text: &str) -> String {
    let Some(d) = device else {
        return text.to_string();
    };
    let block = crate::templates::text(
        ws,
        "device-context",
        &[
            ("width", &d.width.to_string()),
            ("height", &d.height.to_string()),
            (
                "mode",
                if d.standalone {
                    "Home Screen app (no browser bars)"
                } else {
                    "browser tab"
                },
            ),
            ("touch", if d.touch { "yes" } else { "no" }),
            ("screen", &one_line(&d.screen, 40)),
            ("picked", &one_line(&d.picked, 200)),
        ],
    );
    format!("{text}\n\n{}", block.trim())
}

/// The message without the device block `with_device` added.
pub fn split_device(message: &str) -> String {
    match message.rfind(&format!("\n\n{DEVICE_HEAD}")) {
        Some(i) => message[..i].to_string(),
        None => message.to_string(),
    }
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
    let (_, message) = split_refs(ws, message);
    let message = message.as_str();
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
    let text = if split_device(rest).trim() == only.trim() {
        String::new()
    } else {
        rest.to_string()
    };
    (files, text)
}

/// The labels of the `@` topic references at the start of a stored message (the lines Prism put
/// there for the agent, `topic_reference`), and the message without them.
pub fn split_refs(ws: Option<&Workspace>, message: &str) -> (Vec<String>, String) {
    const LABEL: &str = "\u{1}";
    const PATH: &str = "\u{2}";
    let line =
        crate::templates::message(ws, "topic_reference", &[("label", LABEL), ("path", PATH)]);
    let (Some((pre, rest)), true) = (line.split_once(LABEL), line.contains(PATH)) else {
        return (Vec::new(), message.to_string());
    };
    let (mid, post) = rest.split_once(PATH).unwrap_or((rest, ""));
    let mut labels = Vec::new();
    let mut rest = message;
    while let Some((first, more)) = rest.split_once('\n') {
        let label = first
            .strip_prefix(pre)
            .and_then(|r| r.strip_suffix(post))
            .and_then(|r| r.split_once(mid))
            .map(|(l, _)| l)
            .filter(|l| !l.is_empty());
        let Some(l) = label else { break };
        labels.push(l.to_string());
        rest = more;
    }
    if labels.is_empty() {
        return (labels, message.to_string());
    }
    (labels, rest.to_string())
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
    pub backend: String,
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
        // Code is the run role's: its tools, and its allow rules (the deny list, the sandbox and
        // the permission mode are every call's, from `spec`).
        let run_role = if kind == Kind::Code {
            Some(
                crate::agents::list(ws)?
                    .into_iter()
                    .find(|a| a.name == "run")
                    .ok_or_else(|| anyhow::anyhow!("no run agent: run `prism init`"))?,
            )
        } else {
            None
        };
        let mut tools: Vec<String> = match (&run_role, research) {
            (Some(a), _) if a.tools.as_ref().is_some_and(|t| !t.is_empty()) => {
                a.tools.clone().unwrap_or_default()
            }
            (Some(_), _) => self.config.effective_tools(false),
            (None, true) => m.research_tools.clone(),
            (None, false) => m.ask_tools.clone(),
        };
        let docs_shell = kind != Kind::Code && !tools.iter().any(|t| t == "Bash");
        if docs_shell {
            tools.push("Bash".into());
        }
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
        let setting = crate::autoroute::checked_chat_setting(&self.config, model)?;
        let mut req = self.session(
            ws,
            Overrides {
                model: Some(&setting),
                tools: Some(&tools),
                extra_allow: &extra,
                enabled_mcp: &mcp,
                resume,
                ..Overrides::default()
            },
        );
        req.spec.agents.clear();
        // A model entry with a window of its own (a small one) compacts before that window
        // fills: at the chat's share of it, unless the setting already asks for less or that
        // share is under the floor.
        if let (crate::compaction::Compaction::Window(n), Some(w)) = (
            req.spec.compaction,
            self.config
                .model_entry(&setting)
                .map(|e| e.context_window)
                .filter(|w| *w > 0),
        ) {
            let at = w * crate::compaction::CHAT_COMPACT_PERCENT / 100;
            if at < n && at >= crate::compaction::ENTRY_COMPACT_FLOOR {
                req.spec.compaction = crate::compaction::Compaction::Window(at);
                req.spec.meta.compaction_source = Some(format!(
                    "{}% of [models.{setting}] context_window",
                    crate::compaction::CHAT_COMPACT_PERCENT
                ));
            }
        }
        req.spec.meta.read_only = kind != Kind::Code;
        // Ask and research read attached documents with `prism docs`, so they get the shell, but
        // only prism's reading commands are allowed (`profile::reads_only`), and the default
        // permission mode refuses whatever else would change files, as a chat never prompts.
        // Other harnesses run a read-only turn in a sandbox whose project folder is read-only.
        if docs_shell {
            req.spec.permission_mode = "default".into();
            req.spec.allow.retain(|a| crate::profile::reads_only(a));
        }
        if let Some(a) = &run_role {
            req.spec.allow = crate::profile::effective_allow(ws, &self.config, Some(a), &extra);
        }
        req.spec.effort = self.config.chat.effort.clone();
        req.spec.meta.mode_note = mode_note(ws, kind, &self.config, &req.spec.backend, &tools);
        let mut notes = String::new();
        let note = crate::templates::entry(Some(ws), "messages", "chat_rule_note", &[]);
        if !note.trim().is_empty() {
            notes.push('\n');
            notes.push_str(note.trim_end());
        }
        if req.spec.meta.append_system.is_some() {
            // Claude Code's own prompt: the lean context and the chat's notes ride along, and the
            // mode's tool list stays (`--tools`), so ask and research remain read-only.
            self.claude_code_context(ws, &mut req.spec, true);
            let text = req.spec.meta.append_system.take().unwrap_or_default();
            req.spec.meta.append_system = Some(format!("{text}{notes}"));
            req.spec.meta.own_tools = true;
        } else {
            req.spec.meta.first_input = crate::prompt::workspace_context(ws, &self.config, true)?;
        }
        let prompt = format!("{}{notes}", crate::prompt::render_lean(ws)?);
        req.spec.system_prompt = prompt;
        let profile = Profile {
            kind,
            backend: req.spec.backend.clone(),
            model: req.spec.model.clone(),
            tools,
            mcp: req.spec.enabled_mcp.clone(),
        };
        Ok((profile, req))
    }
}

/// What a chat turn of `kind` may do, for the first message of its session: Ask and research
/// are read-only, Code changes files. The tools are named in the harness's own words where Prism
/// knows them (Claude Code, pi), else not at all.
fn mode_note(
    ws: &Workspace,
    kind: Kind,
    config: &crate::config::Config,
    backend: &str,
    tools: &[String],
) -> String {
    let names: Vec<String> = match crate::backend::kind_of(config, backend).as_str() {
        "claude-cli" => tools.to_vec(),
        "pi" => crate::pi::PiCli::tools(tools)
            .into_iter()
            .map(String::from)
            .collect(),
        _ => Vec::new(),
    };
    let shell = if tools.iter().any(|t| t == "Bash") {
        "yes"
    } else {
        ""
    };
    let vars = [("tools", names.join(", ")), ("shell", shell.to_string())];
    let vars: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let mut note = match kind {
        Kind::Code => crate::templates::text(Some(ws), "mode-code", &vars),
        _ => crate::templates::text(Some(ws), "mode-ask", &vars),
    }
    .trim()
    .to_string();
    if kind == Kind::Research {
        let data = crate::templates::text(Some(ws), "mode-research", &[]);
        if !data.trim().is_empty() {
            note = format!("{note}\n{}", data.trim());
        }
    }
    note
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
    let path = store_path(ws);
    let _ = crate::statefile::locked(&path, || {
        let mut all: BTreeMap<String, Saved> = crate::statefile::read_json_or_default(&path)?;
        all.insert(session_id.to_string(), saved.clone());
        crate::statefile::write(&path, &serde_json::to_vec_pretty(&all)?)
    });
}

/// What was saved for the session, if anything.
pub fn recall(ws: &Workspace, session_id: &str) -> Option<Saved> {
    read_all(ws).remove(session_id)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_mode_note_names_the_tools_in_the_harness_own_words() {
        let t = tempfile::tempdir().unwrap();
        let ws = super::Workspace::at(t.path());
        let cfg = crate::config::Config::parse(
            "[models.qwen4]\nbackend = \"pi\"\nprovider = \"lab\"\nmodel = \"q\"\n\
             [models.oc]\nbackend = \"opencode\"\nprovider = \"x\"\nmodel = \"y\"\n",
        )
        .unwrap();
        let ask: Vec<String> = ["Read", "Grep", "Glob", "Bash"].map(String::from).to_vec();
        let pi = super::mode_note(&ws, super::Kind::Ask, &cfg, "qwen4", &ask);
        assert!(
            pi.contains("(your tools: read, grep, find, ls, bash)"),
            "{pi}"
        );
        let claude = super::mode_note(&ws, super::Kind::Ask, &cfg, "claude", &ask);
        assert!(
            claude.contains("(your tools: Read, Grep, Glob, Bash)"),
            "{claude}"
        );
        // A harness whose tool names Prism does not know: none are named.
        let oc = super::mode_note(&ws, super::Kind::Ask, &cfg, "oc", &ask);
        assert!(
            oc.starts_with("Mode: Ask.") && !oc.contains("tools"),
            "{oc}"
        );
    }

    #[test]
    fn a_device_block_follows_the_message_and_comes_off_again() {
        let d = Device {
            width: 390,
            height: 664,
            standalone: true,
            touch: true,
            screen: "chat".into(),
            picked: "button#send \n  \"Send\"".into(),
        };
        let sent = with_device(None, Some(&d), "the bar got huge");
        assert!(
            sent.starts_with("the bar got huge\n\nDevice context"),
            "{sent}"
        );
        for want in [
            "viewport: 390 x 664 px",
            "Home Screen app",
            "touch: yes",
            "screen: chat",
            "picked element: button#send \"Send\"",
        ] {
            assert!(sent.contains(want), "{want}: {sent}");
        }
        assert_eq!(split_device(&sent), "the bar got huge");
        // Nothing picked: no such line. No device: the text as it is.
        let plain = with_device(
            None,
            Some(&Device {
                picked: String::new(),
                ..d
            }),
            "x",
        );
        assert!(!plain.contains("picked"), "{plain}");
        assert_eq!(with_device(None, None, "x"), "x");
        assert!(
            sent.contains("Never mention or comment on this block."),
            "{sent}"
        );
        assert_eq!(split_device("no block here"), "no block here");
    }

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
        let device = with_device(None, Some(&Device::default()), &alone);
        let (back, shown) = split_attachments(None, &device);
        assert_eq!(back, files[..1]);
        assert_eq!(split_device(&shown), "");
        // A message without files is left as it is.
        assert_eq!(with_attachments(None, &[], "hi"), "hi");
        assert_eq!(
            split_attachments(None, "hi"),
            (Vec::new(), "hi".to_string())
        );
    }

    #[test]
    fn topic_reference_lines_come_off_a_stored_message() {
        let line = crate::templates::message(
            None,
            "topic_reference",
            &[
                ("label", "Plan B"),
                ("path", ".prism/chats/c1/topics/t2.md"),
            ],
        );
        let stored = format!("{line}\n{line}\nwhat did we decide?");
        let (labels, text) = split_refs(None, &stored);
        assert_eq!(labels, vec!["Plan B".to_string(), "Plan B".to_string()]);
        assert_eq!(text, "what did we decide?");
        // Attachments sit after the references; both come off for people.
        let files = vec!["a.png".to_string()];
        let both = format!("{line}\n{}", with_attachments(None, &files, "look"));
        assert_eq!(split_attachments(None, &both), (files, "look".to_string()));
        // Words that only look like a reference are kept.
        assert_eq!(split_refs(None, "plain\ntext").1, "plain\ntext");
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

    #[test]
    fn chats_keeping_their_modes_at_once_lose_none() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let hs: Vec<_> = (0..8)
            .map(|t| {
                let ws = ws.clone();
                std::thread::spawn(move || {
                    for i in 0..25 {
                        set_chat_mode(&ws, &format!("c{t}-{i}"), &ChatMode::default());
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        let kept = (0..8)
            .flat_map(|t| (0..25).map(move |i| format!("c{t}-{i}")))
            .filter(|c| kept_mode(&ws, c).is_some())
            .count();
        assert_eq!(kept, 200);
    }

    #[test]
    fn a_mode_file_that_does_not_parse_is_left_as_it_is() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        set_chat_mode(&ws, "a", &ChatMode::default());
        let torn = "{\"a\": {";
        std::fs::write(mode_path(&ws), torn).unwrap();
        set_chat_mode(&ws, "b", &ChatMode::default());
        assert_eq!(std::fs::read_to_string(mode_path(&ws)).unwrap(), torn);
        std::fs::write(store_path(&ws), torn).unwrap();
        save(&ws, "s1", &Saved::default());
        assert_eq!(std::fs::read_to_string(store_path(&ws)).unwrap(), torn);
    }
}
