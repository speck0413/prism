//! The backend seam: everything the core needs from a coding-agent runtime, as a trait.
//!
//! Engine, dispatch, flow, stats and the CLI depend only on this module and the normalized
//! [`Event`]s. Wire formats and command lines live inside each backend (see `claude/`).

use crate::agents::Agent;
use crate::claude::ClaudeCli;
use crate::config::Config;
use crate::engine::{Meta, TurnOutcome};
use crate::ext::Extensions;
use crate::session::SessionHandle;
use crate::stream::Event;
use crate::workspace::Workspace;
use anyhow::{bail, Result};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::Arc;

/// Backend kinds that can appear in `[backends.<name>] kind = ...`.
pub const SUPPORTED_KINDS: [&str; 2] = ["claude-cli", "jsonl-adapter"];

/// What a backend can do. The core warns or fails when a workspace uses a feature the selected
/// backend lacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Capabilities {
    /// Loads MCP servers from the workspace's `mcp.json`.
    pub mcp: bool,
    /// Supports pre-tool-call hooks (extension `pre_tool` vetoes).
    pub pre_tool_hooks: bool,
    /// Can continue an earlier session by id.
    pub resume: bool,
    /// Offers delegated subagents (`.prism/agents`).
    pub subagents: bool,
    /// Reports a cost per call.
    pub cost: bool,
    /// Accepts further user messages while a turn is running.
    pub live_input: bool,
    /// Can set the context size at which it auto-compacts (or turn auto-compaction off).
    pub compaction_window: bool,
}

/// Turns one line of a raw transcript into events.
pub type TranscriptParser = fn(&str) -> Vec<Event>;

/// The runtime behind a backend: a display name and its version.
#[derive(Debug, Clone, PartialEq)]
pub struct Runtime {
    pub label: String,
    pub version: String,
}

/// Result of a fingerprint probe.
#[derive(Debug, Clone, PartialEq)]
pub enum Probe {
    /// Everything sent as input: fresh + cached + cache-written tokens.
    Done {
        input_total: u64,
    },
    /// The model was refused (unknown or unavailable).
    ModelRejected,
    Failed(String),
    Unsupported,
}

/// Everything a backend needs to run a call, independent of any backend's flags.
#[derive(Debug, Clone)]
pub struct CallSpec {
    pub ws: Workspace,
    /// Name of the configured backend running this call (recorded in dispatch records).
    pub backend: String,
    pub model: String,
    /// Set when `model` came from a family word (it may then fall back if refused).
    pub family: Option<String>,
    pub system_prompt: String,
    pub tools: Vec<String>,
    pub allow: Vec<String>,
    /// The user's own denies (`deny` in the config); they beat every allow.
    pub deny: Vec<String>,
    pub permission_mode: String,
    /// Set only when MCP servers are enabled for this call (or extensions define tools).
    pub mcp_config: Option<PathBuf>,
    /// The `mcp.json` servers enabled for this session (none by default).
    pub enabled_mcp: Vec<String>,
    pub agents: Vec<Agent>,
    /// Continue this session.
    pub resume: Option<String>,
    /// With `resume`: continue it only up to this message (the backend's id of an assistant
    /// message, [`crate::stream::Event::MessageId`]); what came after is left out.
    pub resume_at: Option<String>,
    /// With `resume`: continue under a new session id, leaving the resumed one as it was.
    pub fork_session: bool,
    /// The id a new session is created with, so everything the agent does under it (context
    /// loads, MCP requests) names its session from the first turn. Set by the backend.
    pub session_id: Option<String>,
    pub meta: Meta,
    /// Loaded extensions: the engine feeds them events and finished dispatch records.
    pub ext: Extensions,
    /// Set when extensions have `pre_tool` handlers and the backend supports pre-tool hooks:
    /// the backend arranges for `<this binary> hook pre_tool` to be run before each tool call.
    pub hook_exe: Option<PathBuf>,
    /// The Prism CLI for output offload, summary instructions and re-pinning the brief.
    pub repin_exe: Option<PathBuf>,
    pub claude: crate::config::ClaudeConfig,
    /// Set when the call's commands run in the backend's sandbox.
    pub sandbox: Option<crate::sandbox::Plan>,
    /// Auto-compaction asked of the backend (only set when it has `compaction_window`).
    pub compaction: crate::compaction::Compaction,
    /// The task's or agent's own compaction setting, kept so a model fallback resolves it again.
    pub compaction_over: Option<crate::compaction::Override>,
    /// Runaway-guard limits; the engine enforces them and the backend passes on what it can.
    pub guard: crate::guard::GuardConfig,
    /// Folders (absolute) no command and no Read of this call may touch: a blind task's.
    pub hide: Vec<String>,
    /// How hard the model thinks (`low`, `medium`, `high`); empty leaves it to the CLI.
    pub effort: String,
}

/// One prompt, one answer.
#[derive(Debug, Clone)]
pub struct TurnRequest {
    pub spec: CallSpec,
    pub prompt: String,
}

/// A long-lived conversation; messages arrive through the [`SessionHandle`].
#[derive(Debug, Clone)]
pub struct SessionRequest {
    pub spec: CallSpec,
}

/// A running turn. The channel closes after the dispatch record has been written.
pub struct TurnHandle {
    pub(crate) child: Option<Arc<std::sync::Mutex<std::process::Child>>>,
    pub events: Receiver<Event>,
}

/// A coding-agent runtime.
pub trait Backend: Send + Sync {
    /// The configured name (recorded as `backend` in dispatch records).
    fn name(&self) -> &str;
    fn capabilities(&self) -> Capabilities;
    /// Start one turn; events stream over the handle, and one dispatch record is written.
    fn start_turn(&self, req: &TurnRequest) -> Result<TurnHandle>;
    /// Whether `session` can be continued (up to message `at`, when given); only asked when the
    /// backend can resume at all. A backend that keeps its sessions where they can be lost says
    /// no when the session is gone, so the caller starts fresh and hands over the conversation.
    fn can_continue(&self, session: &str, at: Option<&str>) -> bool {
        let _ = (session, at);
        true
    }
    /// Start a live session. Only called when `live_input` is true; use
    /// [`crate::session::start`], which falls back to queued turns for other backends.
    fn start_session(&self, req: &SessionRequest) -> Result<SessionHandle> {
        let _ = req;
        bail!("backend {} has no live sessions", self.name())
    }
    /// The model catalogue provider this backend's model ids come from (`None`: no catalogue).
    fn provider(&self) -> Option<&str> {
        None
    }
    /// Whether the finished turn was refused for free because the model is unknown or not
    /// available to this account.
    fn model_rejected(&self, outcome: &TurnOutcome) -> bool {
        let _ = outcome;
        false
    }
    /// The runtime behind the backend and its version, when it has one.
    fn runtime(&self) -> Option<Runtime> {
        None
    }
    /// The fingerprint probe on `model` with the tools the workspace gives its agents (see
    /// `fingerprint`), so a change in any of their definitions shows up.
    fn probe(&self, model: &str, tools: &[String]) -> Probe {
        let _ = (model, tools);
        Probe::Unsupported
    }
    /// One call with `spec`'s real flags and the prompt "ok", to measure what the backend sends
    /// before the user's words (system prompt, tool definitions, MCP schemas). The result's
    /// `input_total` is the whole input of that call.
    fn overhead_probe(&self, spec: &CallSpec) -> Probe {
        let _ = spec;
        Probe::Unsupported
    }
    /// Parser for the lines of this backend's raw transcripts (the advisor reads them).
    fn transcript_parser(&self) -> Option<TranscriptParser> {
        None
    }
    /// Lines for `prism doctor`: the runtime, its version, how the call is built.
    fn doctor(&self, req: &TurnRequest) -> Vec<String> {
        let _ = req;
        Vec::new()
    }
}

/// `[backends.<name>]` in `prism.toml`.
#[derive(Debug, Clone, PartialEq, Default, serde::Deserialize)]
#[serde(default)]
pub struct BackendConfig {
    pub kind: String,
    /// `jsonl-adapter` only: the adapter command and its arguments.
    pub command: Vec<String>,
    /// `claude-cli` only: `latest` (default), a version kept by Claude Code, or a path.
    pub cli: Option<String>,
}

/// Build the backend called `name` from the configuration. `claude` needs no entry.
pub fn resolve(config: &Config, name: &str) -> Result<Arc<dyn Backend>> {
    if let Some(model) = config.model_entry(name) {
        return resolve_model(config, name, &model);
    }
    let Some(entry) = config.backends.get(name) else {
        if matches!(name, "codex" | "opencode") {
            return resolve_model(
                config,
                name,
                &crate::config::ModelEntry {
                    backend: name.into(),
                    ..Default::default()
                },
            );
        }
        if name == "claude" {
            return Ok(Arc::new(
                ClaudeCli::new(name).with_sandbox(&config.sandbox, ""),
            ));
        }
        let known: Vec<&str> = config.backends.keys().map(String::as_str).collect();
        bail!(
            "unknown backend {name:?}; configure it under [backends.{name}] (configured: {})",
            if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            }
        );
    };
    match entry.kind.as_str() {
        "claude-cli" | "" if name == "claude" || entry.kind == "claude-cli" => Ok(Arc::new(
            ClaudeCli::configured(name, entry.cli.as_deref())?.with_sandbox(&config.sandbox, ""),
        )),
        "jsonl-adapter" => {
            if entry.command.is_empty() {
                bail!("backend {name}: kind jsonl-adapter needs `command = [..]`");
            }
            Ok(Arc::new(JsonlAdapter {
                name: name.to_string(),
                command: entry.command.clone(),
            }))
        }
        other => bail!(
            "backend {name}: unknown kind {other:?}; supported kinds: {}",
            SUPPORTED_KINDS.join(", ")
        ),
    }
}

/// Resolve a saved or discovered entry on its own harness. An entry whose server takes one call
/// at a time (`slots = N`, at most N calls) takes turns on it, whatever harness runs the call.
fn resolve_model(
    config: &Config,
    name: &str,
    model: &crate::config::ModelEntry,
) -> Result<Arc<dyn Backend>> {
    let inner = resolve_harness(config, name, model)?;
    Ok(match crate::reach::slot_key(model) {
        Some((key, count)) => Arc::new(Slotted { inner, key, count }),
        None => inner,
    })
}

/// A backend whose turns each hold a slot of its limited server.
struct Slotted {
    inner: Arc<dyn Backend>,
    key: String,
    count: u32,
}

impl Backend for Slotted {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn capabilities(&self) -> Capabilities {
        // Live sessions run one long process and could not give the slot back between
        // turns; queued turns take it one at a time.
        Capabilities {
            live_input: false,
            ..self.inner.capabilities()
        }
    }
    fn start_turn(&self, req: &TurnRequest) -> Result<TurnHandle> {
        let (inner, req) = (self.inner.clone(), req.clone());
        crate::reach::in_turn(&self.key, self.count, self.inner.name(), move || {
            inner.start_turn(&req)
        })
    }
    fn can_continue(&self, session: &str, at: Option<&str>) -> bool {
        self.inner.can_continue(session, at)
    }
    fn provider(&self) -> Option<&str> {
        self.inner.provider()
    }
    fn model_rejected(&self, outcome: &TurnOutcome) -> bool {
        self.inner.model_rejected(outcome)
    }
    fn runtime(&self) -> Option<Runtime> {
        self.inner.runtime()
    }
    fn probe(&self, model: &str, tools: &[String]) -> Probe {
        self.inner.probe(model, tools)
    }
    fn overhead_probe(&self, spec: &CallSpec) -> Probe {
        self.inner.overhead_probe(spec)
    }
    fn transcript_parser(&self) -> Option<TranscriptParser> {
        self.inner.transcript_parser()
    }
    fn doctor(&self, req: &TurnRequest) -> Vec<String> {
        self.inner.doctor(req)
    }
}

fn resolve_harness(
    config: &Config,
    name: &str,
    model: &crate::config::ModelEntry,
) -> Result<Arc<dyn Backend>> {
    crate::discovery::check(&model.backend, &model.provider, &model.model)?;
    if model.is_pi() {
        return Ok(Arc::new(crate::pi::PiCli::new(
            name,
            model,
            &config.sandbox,
        )));
    }
    if matches!(model.backend.as_str(), "codex" | "opencode") {
        return Ok(Arc::new(crate::exec_cli::Cli {
            name: name.into(),
            entry: model.clone(),
            sandbox: config.sandbox.clone(),
            served: Default::default(),
        }));
    }
    if model.is_agy() {
        return Ok(Arc::new(crate::agy::AgyCli::new(
            name,
            model,
            &config.sandbox,
        )));
    }
    let cli = config.backends.get("claude").and_then(|b| b.cli.as_deref());
    if model.base_url.is_empty() {
        return Ok(Arc::new(
            ClaudeCli::configured(name, cli)?.with_sandbox(&config.sandbox, &model.profile),
        ));
    }
    let endpoint = crate::claude::Endpoint {
        base_url: model.base_url.clone(),
        model: if model.model.is_empty() {
            name.to_string()
        } else {
            model.model.clone()
        },
        effort: model.effort.clone(),
        price: crate::engine::Price {
            input: model.price_in,
            output: model.price_out,
        },
        // The server's key goes in as the bearer token; an `env` entry of the same name wins.
        env: model
            .api_key()
            .map(|k| ("ANTHROPIC_AUTH_TOKEN".to_string(), k))
            .into_iter()
            .chain(model.env.clone())
            .collect(),
    };
    Ok(Arc::new(
        ClaudeCli::at_endpoint(name, cli, endpoint)?.with_sandbox(&config.sandbox, &model.profile),
    ))
}

/// The backend a call with this model setting must use: the model's own when it names a
/// `[models.<name>]` entry, else `over` (an agent's choice), else the configured default.
pub fn name_for<'a>(config: &'a Config, model: Option<&'a str>, over: Option<&'a str>) -> &'a str {
    match model.filter(|m| config.model_entry(m).is_some()) {
        Some(m) => m,
        None => over.unwrap_or(&config.backend),
    }
}

/// Reserved: an external process that gets the [`TurnRequest`] as JSON on stdin and prints
/// [`Event`]s as JSON lines. Not implemented yet (see docs/BACKENDS.md).
pub struct JsonlAdapter {
    pub name: String,
    pub command: Vec<String>,
}

impl Backend for JsonlAdapter {
    fn name(&self) -> &str {
        &self.name
    }

    /// Conservative until the adapter protocol can declare its own.
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn start_turn(&self, _req: &TurnRequest) -> Result<TurnHandle> {
        bail!(
            "backend {}: kind jsonl-adapter is not implemented yet (see docs/BACKENDS.md)",
            self.name
        )
    }

    fn doctor(&self, _req: &TurnRequest) -> Vec<String> {
        vec![format!(
            "adapter command: {} (not implemented yet)",
            self.command.join(" ")
        )]
    }
}

/// Warnings for features the workspace uses but `caps` lacks.
pub fn capability_warnings(spec: &CallSpec, backend: &str, caps: &Capabilities) -> Vec<String> {
    let mut out = Vec::new();
    if spec.mcp_config.is_some() && !caps.mcp {
        out.push(format!(
            "MCP servers are configured but backend {backend} does not support MCP; they will be ignored"
        ));
    }
    if !spec.agents.is_empty() && !caps.subagents {
        out.push(format!(
            "subagents are defined but backend {backend} does not support subagents; they will be ignored"
        ));
    }
    if spec.resume.is_some() && !caps.resume {
        out.push(format!(
            "backend {backend} cannot resume sessions; the session id will be ignored"
        ));
    }
    out
}

/// Kind of the configured backend `name` (`claude-cli` for the built-in default).
pub fn kind_of(config: &Config, name: &str) -> String {
    if let Some(m) = config.model_entry(name) {
        return if m.is_other_harness() {
            m.backend
        } else {
            "claude-cli".into()
        };
    }
    match config.backends.get(name) {
        None if matches!(name, "codex" | "opencode") => name.into(),
        Some(b) if !(b.kind.is_empty() && name == "claude") => b.kind.clone(),
        _ => "claude-cli".to_string(),
    }
}

/// The catalogue provider of a backend kind.
pub fn provider_for_kind(kind: &str) -> Option<&'static str> {
    (kind == "claude-cli").then_some(crate::claude::PROVIDER)
}

/// The catalogue provider of the configured backend `name`.
pub fn provider_of(config: &Config, name: &str) -> Option<&'static str> {
    // A server of your own has no catalogue: its model names are used as written.
    if config
        .model_entry(name)
        .is_some_and(|m| !m.base_url.is_empty() || m.is_other_harness())
    {
        return None;
    }
    provider_for_kind(&kind_of(config, name))
}

/// A session the backend cannot continue (it keeps none, or the one named is gone): the call
/// starts a new conversation instead, and the caller hands its first message the earlier
/// messages. Every client (the holder, the desktop app, the terminal) decides it here, before
/// [`preflight`]. True when a session id was dropped.
pub fn drop_unresumable(backend: &dyn Backend, spec: &mut CallSpec) -> bool {
    let Some(id) = spec.resume.as_deref() else {
        return false;
    };
    if backend.capabilities().resume && backend.can_continue(id, spec.resume_at.as_deref()) {
        return false;
    }
    spec.resume = None;
    spec.resume_at = None;
    spec.fork_session = false;
    true
}

/// Before starting a call: warn on stderr about features the backend lacks, and refuse to resume
/// on a backend that cannot.
pub fn preflight(backend: &dyn Backend, spec: &CallSpec) -> Result<()> {
    let caps = backend.capabilities();
    if spec.resume.is_some() && !caps.resume {
        bail!("backend {} cannot resume sessions", backend.name());
    }
    for w in capability_warnings(spec, backend.name(), &caps) {
        eprintln!("warning: {w}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(text: &str) -> Config {
        Config::parse(text).unwrap()
    }

    #[test]
    fn claude_needs_no_entry() {
        let b = resolve(&Config::default(), "claude").unwrap();
        assert_eq!(b.name(), "claude");
        assert!(b.capabilities().live_input);
    }

    #[test]
    fn unknown_kind_lists_supported() {
        let c = cfg("[backends.x]\nkind = \"telepathy\"");
        let err = resolve(&c, "x").err().unwrap().to_string();
        assert!(
            err.contains("telepathy") && err.contains("claude-cli"),
            "{err}"
        );
    }

    #[test]
    fn adapter_needs_a_command_and_is_a_stub() {
        let c = cfg("[backends.a]\nkind = \"jsonl-adapter\"");
        assert!(resolve(&c, "a").is_err());
        let c = cfg("[backends.a]\nkind = \"jsonl-adapter\"\ncommand = [\"x\"]");
        let b = resolve(&c, "a").unwrap();
        assert_eq!(b.capabilities(), Capabilities::default());
    }
}
