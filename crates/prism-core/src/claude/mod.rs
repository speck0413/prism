//! The Claude Code CLI backend: builds the `claude` command line, parses its stream-json output
//! and runs live sessions. The only module that knows Claude's flags and wire format.

pub mod cli;
mod live;
pub mod parse;
mod probe;
pub mod transcript;

use crate::agents;
use crate::backend::{
    Backend, CallSpec, Capabilities, Probe, Runtime, SessionRequest, TranscriptParser, TurnHandle,
    TurnRequest,
};
use crate::compaction::Compaction;
use crate::engine::{self, Meta, ProcessSpec, TurnOutcome};
use crate::session::SessionHandle;
use anyhow::Result;

/// Environment variable that overrides the `claude` binary (tests point it at a fake).
pub const BIN_ENV: &str = "PRISM_CLAUDE_BIN";

/// The model catalogue provider of Claude's model ids.
pub const PROVIDER: &str = "anthropic";

/// Nothing is remembered unless the user asks (`prism remember`).
const NO_AUTO_MEMORY: (&str, &str) = ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1");

const COMPACT_WINDOW_ENV: &str = "CLAUDE_CODE_AUTO_COMPACT_WINDOW";
const COMPACT_OFF_ENV: &str = "DISABLE_AUTO_COMPACT";

/// What the prism keeps in `.prism/` besides the scratch folder `tmp`: the files that judge
/// and permit the agent. Claude's rules have no "all but", so the deny rules are listed per entry.
const GUARDED: [&str; 13] = [
    ".gitignore",
    "agents",
    "brief.md",
    "chats",
    "design",
    "extensions",
    "prism.toml",
    "mcp.json",
    "memory.md",
    "prompts",
    "retros",
    "runs",
    "skills",
];

/// Permission rules that deny the built-in edit tools (and `rm`, `mv` and the like, which Claude
/// checks against the same rules) on everything the prism keeps in `.prism/` except its
/// scratch folder `.prism/tmp`, where the agent works: the entries named in [`GUARDED`] plus
/// whatever else the folder holds now.
pub fn deny_edit(ws: &crate::workspace::Workspace) -> Vec<String> {
    let mut names: Vec<String> = GUARDED.iter().map(|n| n.to_string()).collect();
    if let Ok(rd) = std::fs::read_dir(ws.dir()) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n != "tmp" && !names.contains(&n) {
                names.push(n);
            }
        }
    }
    names.sort();
    let mut rules = Vec::new();
    for tool in ["Edit", "Write"] {
        for n in &names {
            rules.push(format!("{tool}(.prism/{n})"));
            rules.push(format!("{tool}(.prism/{n}/**)"));
        }
    }
    rules
}

const ELIDED: &str = "<elided>";

fn cli_env(c: &crate::config::ClaudeConfig, steps: u64, live: bool) -> Vec<(String, String)> {
    let ttl = if live { &c.chat_ttl } else { &c.headless_ttl };
    let mut env = vec![
        (NO_AUTO_MEMORY.0.into(), NO_AUTO_MEMORY.1.into()),
        ("CLAUDE_CODE_PROMPT_CACHE_TTL".into(), ttl.clone()),
    ];
    if c.disable_builtin_agents {
        env.push(("CLAUDE_AGENT_SDK_DISABLE_BUILTIN_AGENTS".into(), "1".into()));
    }
    if !live {
        env.extend([
            (
                "BASH_MAX_OUTPUT_LENGTH".into(),
                c.bash_max_output_length.to_string(),
            ),
            (
                "CLAUDE_CODE_FILE_READ_MAX_OUTPUT_TOKENS".into(),
                c.file_read_max_output_tokens.to_string(),
            ),
            (
                "CLAUDE_CODE_MAX_TURNS".into(),
                c.max_turns.max(steps.saturating_add(1)).to_string(),
            ),
        ]);
        if c.disable_auto_compact {
            env.push((COMPACT_OFF_ENV.into(), "1".into()));
        }
    }
    env
}

/// The topic helpers and fingerprint probe have no CallSpec.
pub(crate) fn helper_env(dir: &std::path::Path) -> Vec<(String, String)> {
    let cfg = crate::workspace::Workspace::find(dir)
        .ok()
        .and_then(|ws| crate::config::Config::load(&ws).ok())
        .unwrap_or_default();
    cli_env(&cfg.claude, cfg.guard.max_turns, false)
}

/// Environment for the process: no auto memory, and the session id when the call resumes one, so
/// `prism ctx load` can tell which session asked.
fn process_env(spec: &CallSpec, tmp: &std::path::Path, live: bool) -> Vec<(String, String)> {
    let mut env = cli_env(&spec.claude, spec.guard.max_turns, live);
    // Scratch files go inside the workspace, where the sandbox and the write guard allow them.
    let tmp = tmp.display().to_string();
    let names: &[&str] = if cfg!(windows) {
        &["TMPDIR", "TEMP", "TMP"]
    } else {
        &["TMPDIR"]
    };
    env.extend(names.iter().map(|n| (n.to_string(), tmp.clone())));
    let id = if spec.fork_session {
        spec.session_id.as_ref()
    } else {
        spec.resume.as_ref().or(spec.session_id.as_ref())
    };
    if let Some(id) = id {
        env.push((crate::context::SESSION_ENV.to_string(), id.clone()));
    }
    // A task's call tells `prism ctx load` which task it serves and what the task lists, so a
    // load outside the lists is logged as unlisted.
    if let Some(task) = &spec.meta.task {
        env.push((crate::context::TASK_ENV.to_string(), task.clone()));
        if spec.meta.scoped {
            let listed: Vec<String> = spec
                .meta
                .skills
                .iter()
                .map(|s| format!("skill:{s}"))
                .chain(spec.meta.mcp.iter().map(|m| format!("mcp:{m}")))
                .collect();
            env.push((crate::context::LISTED_ENV.to_string(), listed.join(",")));
        }
    }
    if !live {
        return env;
    }
    match spec.compaction {
        Compaction::Default => {}
        Compaction::Window(n) => env.extend([
            (
                COMPACT_WINDOW_ENV.into(),
                crate::compaction::CLI_WINDOW.to_string(),
            ),
            (
                "CLAUDE_AUTOCOMPACT_PCT_OVERRIDE".into(),
                crate::compaction::percent(n).to_string(),
            ),
        ]),
        Compaction::Off => env.push((COMPACT_OFF_ENV.to_string(), "1".to_string())),
    }
    env
}

/// The `claude` binary to run: `$PRISM_CLAUDE_BIN` or `claude` on PATH.
pub fn binary() -> String {
    std::env::var(BIN_ENV).unwrap_or_else(|_| "claude".to_string())
}

/// `kind = "claude-cli"`: one `claude -p` process per turn, or one long-lived process per session.
pub struct ClaudeCli {
    pub(crate) name: String,
    pub(crate) binary: String,
    /// Set for a `[models.<name>]` entry with a `base_url`: the same CLI, another server.
    pub(crate) endpoint: Option<Endpoint>,
    /// `[sandbox]`, set by [`Self::with_sandbox`]: on Windows, Claude Code has no sandbox of its
    /// own, so Prism's wraps it (see `sandbox::claude`).
    pub(crate) sandbox: Option<crate::config::SandboxConfig>,
    /// The `profile` of a `[models.<name>]` entry: Claude's settings and sign-in folder
    /// (`CLAUDE_CONFIG_DIR`). Empty: Claude's own.
    pub(crate) profile: String,
}

/// A server that speaks Anthropic's /v1/messages other than Anthropic's own.
#[derive(Debug, Clone, PartialEq)]
pub struct Endpoint {
    pub base_url: String,
    /// The model name the server knows.
    pub model: String,
    pub effort: String,
    /// What a call costs (nothing unless the entry sets prices): the CLI's own figure is for
    /// Anthropic's models and means nothing here.
    pub price: crate::engine::Price,
    /// More variables, which beat the ones set here (a real auth token, say).
    pub env: Vec<(String, String)>,
}

impl Endpoint {
    /// What turns Claude Code to this server: its address and model (for the big and the small
    /// fast model alike), a placeholder login, and nothing sent to Anthropic.
    fn env(&self) -> Vec<(String, String)> {
        let kv = |k: &str, v: &str| (k.to_string(), v.to_string());
        let mut env = vec![
            kv("ANTHROPIC_BASE_URL", &self.base_url),
            kv("ANTHROPIC_MODEL", &self.model),
            kv("ANTHROPIC_SMALL_FAST_MODEL", &self.model),
            kv("ANTHROPIC_DEFAULT_HAIKU_MODEL", &self.model),
            kv("ANTHROPIC_DEFAULT_SONNET_MODEL", &self.model),
            kv("ANTHROPIC_DEFAULT_OPUS_MODEL", &self.model),
            kv("ANTHROPIC_AUTH_TOKEN", "prism-endpoint"),
            kv("ANTHROPIC_API_KEY", ""),
            kv("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
        ];
        env.extend(self.env.iter().cloned());
        env
    }
}

/// The program, its arguments, and the environment variable the sandbox needs Claude told.
type Wrapped = (String, Vec<String>, Option<(String, String)>, bool);

impl ClaudeCli {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            binary: cli::resolve("latest").unwrap_or_else(|_| binary()),
            endpoint: None,
            sandbox: None,
            profile: String::new(),
        }
    }

    /// Run inside Prism's sandbox where Claude Code has none (native Windows), with the settings
    /// folder `profile` (may be empty).
    pub fn with_sandbox(mut self, cfg: &crate::config::SandboxConfig, profile: &str) -> Self {
        self.sandbox = Some(cfg.clone());
        self.profile = profile.to_string();
        self
    }

    /// The backend of a `[models.<name>]` entry with a `base_url`; `cli` is the claude backend's.
    pub fn at_endpoint(name: &str, cli: Option<&str>, endpoint: Endpoint) -> Result<Self> {
        Ok(Self {
            endpoint: Some(endpoint),
            ..Self::configured(name, cli)?
        })
    }

    /// The environment of one call: the prism's variables, then the endpoint's.
    fn call_env(
        &self,
        spec: &CallSpec,
        tmp: &std::path::Path,
        live: bool,
    ) -> Vec<(String, String)> {
        let mut env = process_env(spec, tmp, live);
        if let Some(e) = &self.endpoint {
            env.extend(e.env());
        }
        env
    }

    /// The backend for `[backends.<name>] cli = ...`: `latest` (default), a version or a path.
    pub fn configured(name: &str, cli: Option<&str>) -> Result<Self> {
        Ok(Self {
            name: name.to_string(),
            binary: cli::resolve(cli.unwrap_or("latest"))?,
            endpoint: None,
            sandbox: None,
            profile: String::new(),
        })
    }

    pub(crate) fn process(&self, spec: &CallSpec, argv: Vec<String>) -> Result<ProcessSpec> {
        Ok(self.process_with_lifetime(spec, argv, false)?.0)
    }

    fn process_with_lifetime(
        &self,
        spec: &CallSpec,
        argv: Vec<String>,
        live: bool,
    ) -> Result<(ProcessSpec, bool)> {
        let mut tmp = crate::tmp::CallTmp::new(&spec.ws);
        if spec.sandbox.is_some() {
            crate::sandbox::hide_placeholders(&spec.ws);
        }
        let mut env = self.call_env(spec, tmp.env_path(), live);
        if spec.repin_exe.is_some() && spec.claude.offload_chars > 0 {
            if let Some(dir) = tmp.spool_dir(&spec.ws).and_then(|p| p.to_str()) {
                env.push(("PRISM_OFFLOAD_DIR".into(), dir.into()));
            }
        }
        if !self.profile.trim().is_empty() {
            env.push(("CLAUDE_CONFIG_DIR".into(), self.profile.trim().to_string()));
        }
        let (binary, argv, settings, one_turn) = self.wrapped(spec, argv)?;
        // Prism named the settings folder (the sandbox is on): bring in the user's MCP servers and
        // folder trust once per call, from outside the sandbox. Never fails the call.
        if let (Some((_, dir)), Some(home)) = (&settings, crate::sandbox::user_folder()) {
            let (src, dst) = (
                home.join(".claude.json"),
                std::path::Path::new(dir).join(".claude.json"),
            );
            if let Err(why) = crate::sandbox::claude::copy_user_settings(&src, &dst) {
                eprintln!("prism: Claude's MCP servers and folder trust were not copied into the sandbox ({why})");
            }
        }
        env.extend(settings);
        let process = ProcessSpec {
            stdin: None,
            ws: spec.ws.clone(),
            backend: self.name.clone(),
            binary,
            argv,
            env,
            model: spec.model.clone(),
            price: self.endpoint.as_ref().map(|e| e.price),
            tmp: Some(std::sync::Arc::new(tmp)),
            meta: Meta {
                compaction_source: if live {
                    spec.meta.compaction_source.clone()
                } else if spec.claude.disable_auto_compact {
                    Some("headless: off".into())
                } else {
                    None
                },
                effort: self
                    .endpoint
                    .as_ref()
                    .map(|e| e.effort.clone())
                    .filter(|e| !e.is_empty())
                    .or_else(|| Some(spec.effort.clone()).filter(|e| !e.is_empty())),
                ..spec.meta.clone()
            },
            ext: spec.ext.clone(),
            parse: parse::parse_line,
            stderr_events: None,
            guard: spec.guard.clone(),
            window: match spec.compaction {
                Compaction::Window(n) if live => Some(n),
                _ => None,
            },
        };
        Ok((process, one_turn))
    }

    /// The program and arguments as they must be run: inside Prism's sandbox on Windows (when
    /// `[sandbox]` is on), where Claude Code has none; as they are elsewhere, where its own
    /// bubblewrap or Seatbelt does it. `Err` is [`crate::sandbox::Unavailable`] when the sandbox
    /// cannot start and the person did not choose to go without it this once. The third part is
    /// what the sandbox needs Claude told: its settings folder, so that `.claude.json` lives in
    /// the folder the sandbox opens (the user folder itself is shut, and Claude saves that file
    /// through a temporary file beside it, which would be refused and the settings lost).
    fn wrapped(&self, spec: &CallSpec, argv: Vec<String>) -> Result<Wrapped> {
        // `$PRISM_TEST_SANDBOX_UNAVAILABLE` (tests only) makes any system behave as one whose
        // sandbox cannot start, with that reason, so the failure card can be driven anywhere.
        let forced = std::env::var(crate::sandbox::FORCE_UNAVAILABLE_ENV).ok();
        let Some(cfg) = self
            .sandbox
            .as_ref()
            .filter(|c| c.enabled && (cfg!(windows) || forced.is_some()))
        else {
            return Ok((self.binary.clone(), argv, None, false));
        };
        let (bin, mut line) = crate::pi::program_of(&self.binary);
        line.extend(argv);
        let install: Vec<std::path::PathBuf> = {
            let exts: &[&str] = &["exe", "cmd"];
            crate::shell::find_on_path(&self.binary, exts)
                .or_else(|| {
                    let p = std::path::Path::new(&self.binary);
                    p.is_file().then(|| p.to_path_buf())
                })
                .and_then(|f| f.parent().map(std::path::Path::to_path_buf))
                .into_iter()
                .collect()
        };
        let home = crate::sandbox::user_folder();
        let set = std::env::var("CLAUDE_CONFIG_DIR").ok();
        let settings = crate::sandbox::claude::sandbox_settings_dir(
            &self.profile,
            set.as_deref(),
            home.as_deref(),
        );
        let g = crate::sandbox::claude::grants(
            &spec.ws,
            &self.profile,
            settings.as_deref().or(set.as_deref()),
            home.as_deref(),
            &install,
        );
        crate::sandbox::claude::ensure(&spec.ws, &g);
        let mut cfg = cfg.clone();
        cfg.read_folders
            .extend(g.readable.iter().map(|p| p.display().to_string()));
        let sandbox = match forced {
            Some(why) => crate::sandbox::AgentSandbox::with_mode(
                &cfg,
                &spec.ws,
                crate::sandbox::GateMode::Bare(why),
                &spec.hide,
                &g.writable,
            ),
            None => crate::sandbox::AgentSandbox::resolve(&cfg, &spec.ws, &spec.hide, &g.writable),
        }
        .map_err(anyhow::Error::new)?;
        let (bin, line) = sandbox.wrap(&bin, &line);
        let settings = settings.map(|d| ("CLAUDE_CONFIG_DIR".to_string(), d));
        Ok((bin, line, settings, sandbox.one_turn))
    }

    fn version(&self) -> String {
        match crate::childenv::command(&self.binary)
            .arg("--version")
            .output()
        {
            Ok(out) if out.status.success() => {
                String::from_utf8_lossy(&out.stdout).trim().to_string()
            }
            Ok(_) => "version check failed".into(),
            Err(e) => format!("not runnable: {e}"),
        }
    }

    pub(crate) fn argv(&self, spec: &CallSpec, live: bool) -> Vec<String> {
        argv_with(spec, live, self.endpoint.as_ref())
    }

    /// `2.1.333` from `2.1.333 (Claude Code)`; `None` when the binary does not answer.
    fn version_number(&self) -> Option<String> {
        let out = crate::childenv::command(&self.binary)
            .arg("--version")
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| {
                String::from_utf8_lossy(&out.stdout)
                    .split_whitespace()
                    .next()
                    .map(String::from)
            })
            .flatten()
    }
}

impl Backend for ClaudeCli {
    fn name(&self) -> &str {
        &self.name
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            mcp: true,
            pre_tool_hooks: true,
            resume: true,
            subagents: true,
            cost: true,
            live_input: true,
            compaction_window: true,
        }
    }

    fn start_turn(&self, req: &TurnRequest) -> Result<TurnHandle> {
        let spec = with_session_id(&req.spec);
        let argv = self.argv(&spec, false);
        let mut process = self.process(&spec, argv)?;
        // On stdin, so a prompt that starts with `--` is never read as a flag and its size is
        // not limited by the argument list.
        process.stdin = Some(crate::attachments::for_backend(&spec.ws, &req.prompt, true));
        engine::spawn_turn(process)
    }

    fn start_session(&self, req: &SessionRequest) -> Result<SessionHandle> {
        live::start(self, req)
    }

    fn provider(&self) -> Option<&str> {
        Some(PROVIDER)
    }

    fn model_rejected(&self, outcome: &TurnOutcome) -> bool {
        outcome.done.as_ref().is_some_and(|d| d.model_rejected)
            || outcome
                .error
                .as_deref()
                .is_some_and(|e| e.contains(parse::UNRECOGNIZED_MODEL))
    }

    fn runtime(&self) -> Option<Runtime> {
        Some(Runtime {
            label: "Claude Code".into(),
            version: self.version_number()?,
        })
    }

    fn probe(&self, model: &str, tools: &[String]) -> Probe {
        probe::run(
            &self.binary,
            model,
            tools,
            &crate::catalogue::cache_dir().join("probe"),
        )
    }

    fn overhead_probe(&self, spec: &CallSpec) -> Probe {
        let mut spec = with_session_id(spec);
        spec.resume = None;
        // One call, so the budget flag stays; the prompt is the probe's one word and nothing else.
        let argv = self.argv(&spec, false);
        let prompt = crate::templates::load(Some(&spec.ws), "probe")
            .setting("prompt")
            .to_string();
        let tmp = crate::tmp::CallTmp::new(&spec.ws);
        probe::run_argv(
            &self.binary,
            &argv,
            &self.call_env(&spec, tmp.env_path(), false),
            &prompt,
            &spec.ws.root,
        )
    }

    fn transcript_parser(&self) -> Option<TranscriptParser> {
        Some(parse::parse_line)
    }

    fn doctor(&self, req: &TurnRequest) -> Vec<String> {
        let mut lines = vec![
            format!("claude: {} ({})", self.binary, self.version()),
            format!("argv: {}", elide(self.argv(&req.spec, false)).join(" ")),
        ];
        lines.extend(cli::fallback_note(&self.binary));
        let installed = cli::installed();
        if !installed.is_empty() {
            let using = self.version_number().unwrap_or_default();
            let shown: Vec<String> = installed
                .iter()
                .map(|v| {
                    if *v == using {
                        format!("{v} (in use)")
                    } else {
                        v.clone()
                    }
                })
                .collect();
            lines.push(format!("claude versions installed: {}", shown.join(", ")));
        }
        lines
    }
}

/// The spec with a fresh session id when the call starts a new session (a resumed one has its
/// id already). Claude creates the session under that id, so it is known from the first turn.
pub(crate) fn with_session_id(spec: &CallSpec) -> CallSpec {
    let mut spec = spec.clone();
    if spec.resume.is_none() || spec.fork_session {
        spec.session_id = Some(crate::context::new_session_id());
    }
    spec
}

/// Arguments for `claude` (without the binary itself); the prompt is never among them.
#[cfg(test)]
fn argv(spec: &CallSpec, live: bool) -> Vec<String> {
    argv_with(spec, live, None)
}

/// Arguments for the selected endpoint.
fn argv_with(spec: &CallSpec, live: bool, endpoint: Option<&Endpoint>) -> Vec<String> {
    let s = |v: &str| v.to_string();
    // `-p` alone: a one-shot call's prompt is sent on stdin (see `start_turn`), a live
    // session's messages follow on stdin too.
    let mut a = vec![s("-p")];
    a.extend([s("--output-format"), s("stream-json")]);
    if live {
        a.extend([s("--input-format"), s("stream-json")]);
        if spec.meta.partial_text {
            a.push(s("--include-partial-messages"));
        }
    }
    a.extend([s("--verbose"), s("--model"), spec.model.clone()]);
    match &spec.meta.append_system {
        // Claude Code's own prompt, the role text added to it.
        Some(role) => {
            if !role.is_empty() {
                a.extend([s("--append-system-prompt"), role.clone()]);
            }
            if spec.meta.own_tools {
                a.extend([s("--tools"), spec.tools.join(",")]);
            }
        }
        None => a.extend([
            s("--system-prompt"),
            spec.system_prompt.clone(),
            s("--tools"),
            spec.tools.join(","),
        ]),
    }
    a.extend([s("--setting-sources"), s(""), s("--strict-mcp-config")]);
    if let Some(path) = &spec.mcp_config {
        a.extend([s("--mcp-config"), path.display().to_string()]);
    }
    a.extend([
        s("--disable-slash-commands"),
        s("--permission-mode"),
        spec.permission_mode.clone(),
    ]);
    if !spec.allow.is_empty() {
        a.push(s("--allowedTools"));
        a.extend(spec.allow.iter().cloned());
    }
    // The agent never edits the files that judge and permit it (see DESIGN.md, Trust boundary).
    a.push(s("--disallowedTools"));
    a.extend(deny_edit(&spec.ws));
    a.extend(spec.deny.iter().cloned());
    // A chat that shows the answer while it is written shows the thinking too: Claude Code's
    // summarized thinking (without it, thinking blocks reach the stream empty).
    let thinking = live && spec.meta.partial_text;
    if spec.hook_exe.is_some() || spec.repin_exe.is_some() || spec.sandbox.is_some() || thinking {
        a.extend([
            s("--settings"),
            settings_json(
                spec.hook_exe.as_deref(),
                spec.repin_exe.as_deref(),
                spec.sandbox.as_ref(),
                &spec.hide,
                thinking,
            ),
        ]);
    }
    if !spec.agents.is_empty() {
        a.extend([s("--agents"), agents::agents_json(&spec.agents).to_string()]);
    }
    if let Some(id) = &spec.resume {
        a.extend([s("--resume"), s(id)]);
        // Verified (claude 2.1.341, print mode and live stream-json input): `--resume-session-at`
        // (not in --help; the SDK's resumeSessionAt) keeps the session up to that assistant
        // message, and `--fork-session` with `--session-id` continues under the id given,
        // leaving the resumed session as it was.
        if let Some(at) = &spec.resume_at {
            a.extend([s("--resume-session-at"), s(at)]);
        }
        if spec.fork_session {
            a.push(s("--fork-session"));
            if let Some(new) = &spec.session_id {
                a.extend([s("--session-id"), s(new)]);
            }
        }
    } else if let Some(id) = &spec.session_id {
        a.extend([s("--session-id"), s(id)]);
    }
    // A model on another server fixes its own effort (the pickers offer none for it); on
    // Anthropic's own service, the routed effort held to Claude Code's levels.
    let effort = match endpoint {
        Some(e) => Some(e.effort.clone()).filter(|e| !e.is_empty()),
        None => crate::settings::Levels::claude().to_send(&spec.effort),
    };
    if let Some(e) = effort {
        a.extend([s("--effort"), e]);
    }
    // A live session's cost accumulates over many turns, so only one-shot calls carry the limit;
    // a server of another maker has no Anthropic prices for the CLI to count against it.
    if !live && endpoint.is_none() && spec.guard.max_budget_usd_per_call > 0.0 {
        a.extend([
            s("--max-budget-usd"),
            spec.guard.max_budget_usd_per_call.to_string(),
        ]);
    }
    a
}

/// The `--settings` value: the sandbox, and the hook that runs `<exe> hook pre_tool` before every
/// tool call (Claude Code's PreToolUse hook; `matcher: "*"` matches all tools). Auto memory stays
/// off. A SessionStart hook with the `compact` matcher runs `<exe> hook repin` after a
/// compaction and adds the brief's path to the context (Claude Code's `additionalContext`).
fn settings_json(
    exe: Option<&std::path::Path>,
    repin: Option<&std::path::Path>,
    sandbox: Option<&crate::sandbox::Plan>,
    hide: &[String],
    thinking: bool,
) -> String {
    let mut v = serde_json::json!({"autoMemoryEnabled": false});
    if thinking {
        v["showThinkingSummaries"] = serde_json::json!(true);
    }
    let quote =
        |p: &std::path::Path| format!("'{}'", p.display().to_string().replace('\'', "'\\''"));
    if let Some(exe) = exe {
        v["hooks"] = serde_json::json!({"PreToolUse": [{
            "matcher": "*",
            "hooks": [{"type": "command", "command": format!("{} hook pre_tool", quote(exe))}],
        }]});
    }
    if let Some(exe) = repin {
        v["hooks"]["PostToolUse"] = serde_json::json!([{
            "matcher": "Bash|Read|Grep",
            "hooks": [{"type": "command", "command": format!("{} hook post_tool", quote(exe))}],
        }]);
        v["hooks"]["PreCompact"] = serde_json::json!([{
            "hooks": [{"type": "command", "command": format!("{} hook pre_compact", quote(exe))}],
        }]);
        v["hooks"]["SessionStart"] = serde_json::json!([{
            "matcher": "compact",
            "hooks": [{"type": "command", "command": format!("{} hook repin", quote(exe))}],
        }]);
    }
    if let Some(plan) = sandbox {
        v["sandbox"] = plan.settings();
        if !hide.is_empty() {
            v["sandbox"]["filesystem"]["denyRead"] = serde_json::json!(hide);
        }
    }
    v.to_string()
}

/// Replace the user prompt and system prompt values so the argv stays readable.
fn elide(mut argv: Vec<String>) -> Vec<String> {
    if let Some(i) = argv.iter().position(|a| a == "-p") {
        argv.insert(i + 1, "<prompt on stdin>".into());
    }
    for flag in ["--system-prompt", "--append-system-prompt"] {
        if let Some(i) = argv.iter().position(|a| a == flag) {
            argv[i + 1] = ELIDED.into();
        }
    }
    argv.into_iter()
        .map(|a| if a.is_empty() { "\"\"".into() } else { a })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::Agent;
    use crate::workspace::Workspace;
    use std::path::PathBuf;

    fn spec() -> CallSpec {
        CallSpec {
            ws: Workspace::at("/w"),
            backend: "claude".into(),
            model: "sonnet".into(),
            family: None,
            system_prompt: "SYS".into(),
            tools: ["Read", "Edit", "Write", "Bash"].map(String::from).to_vec(),
            allow: [
                "Bash(cargo:*)",
                "Bash(git status:*)",
                "Bash(git diff:*)",
                "Bash(ls:*)",
                "Bash(rg:*)",
            ]
            .map(String::from)
            .to_vec(),
            deny: vec![],
            permission_mode: "acceptEdits".into(),
            mcp_config: None,
            enabled_mcp: vec![],
            agents: vec![],
            resume: None,
            resume_at: None,
            fork_session: false,
            session_id: None,
            meta: Meta::default(),
            ext: crate::ext::Extensions::none(),
            hook_exe: None,
            repin_exe: None,
            claude: Default::default(),
            sandbox: None,
            compaction: Default::default(),
            compaction_over: None,
            guard: Default::default(),
            hide: vec![],
            effort: String::new(),
        }
    }

    fn pos(argv: &[String], flag: &str) -> usize {
        argv.iter()
            .position(|a| a == flag)
            .unwrap_or_else(|| panic!("missing {flag}"))
    }

    #[test]
    fn the_scratch_folder_is_the_one_prism_entry_the_edit_tools_may_touch() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::at(dir.path());
        std::fs::create_dir_all(ws.dir().join("tmp/r")).unwrap();
        std::fs::create_dir_all(ws.dir().join("newthing")).unwrap();
        let rules = deny_edit(&ws);
        for want in [
            "Edit(.prism/prism.toml)",
            "Write(.prism/agents/**)",
            "Edit(.prism/newthing/**)",
            // The topic files of a chat: read by the agent, never written (even before they exist).
            "Write(.prism/chats/**)",
            "Edit(.prism/chats)",
        ] {
            assert!(rules.contains(&want.to_string()), "{want} in {rules:?}");
        }
        assert!(!rules
            .iter()
            .any(|r| r.contains("tmp") || r.contains(".prism/**")));
    }

    #[test]
    fn default_argv_is_exact() {
        let argv = argv(&spec(), false);
        let expected = [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--model",
            "sonnet",
            "--system-prompt",
            "SYS",
            "--tools",
            "Read,Edit,Write,Bash",
            "--setting-sources",
            "",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--permission-mode",
            "acceptEdits",
            "--allowedTools",
            "Bash(cargo:*)",
            "Bash(git status:*)",
            "Bash(git diff:*)",
            "Bash(ls:*)",
            "Bash(rg:*)",
            "--disallowedTools",
        ];
        let mut expected: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
        expected.extend(deny_edit(&Workspace::at("/w")));
        expected.extend(["--max-budget-usd".to_string(), "5".to_string()]);
        assert_eq!(argv, expected);
    }

    #[test]
    fn the_model_and_effort_of_every_route_size_reach_the_command_line() {
        let cfg = crate::config::Config::parse(
            "[route]\nsmall = \"haiku\"\nmedium = \"sonnet\"\nlarge = \"opus\"\neffort_small = \"low\"\neffort_medium = \"high\"\neffort_large = \"max\"\n",
        )
        .unwrap();
        let rungs = crate::run::ladder(&cfg);
        assert_eq!(rungs.len(), 3);
        for rung in rungs {
            let mut sp = spec();
            sp.model = rung.model.clone();
            sp.effort = rung.effort.clone();
            let a = argv(&sp, false);
            assert_eq!(a[pos(&a, "--model") + 1], rung.model);
            assert_eq!(a[pos(&a, "--effort") + 1], rung.effort);
        }
        // No effort set: the flag is left out and Claude Code decides.
        assert!(!argv(&spec(), false).iter().any(|a| a == "--effort"));
        // The chat's `[chat] effort` and a chat's own choice reach a live session the same way.
        let mut sp = spec();
        sp.effort = "xhigh".into();
        let a = argv(&sp, true);
        assert_eq!(a[pos(&a, "--effort") + 1], "xhigh");
        // Every level the pickers show for Claude is the level sent; pi's extra words are held
        // to the nearest Claude takes.
        for level in crate::settings::Levels::claude().levels {
            sp.effort = level.clone();
            let a = argv(&sp, false);
            assert_eq!(a[pos(&a, "--effort") + 1], level);
        }
        sp.effort = "minimal".into();
        let a = argv(&sp, false);
        assert_eq!(a[pos(&a, "--effort") + 1], "low");
        sp.effort = "ultra".into();
        assert!(!argv(&sp, false).iter().any(|a| a == "--effort"));
    }

    #[test]
    fn a_model_entry_on_another_server_keeps_its_own_effort() {
        let mut sp = spec();
        sp.effort = "high".into();
        let ep = Endpoint {
            base_url: "http://127.0.0.1:2".into(),
            model: "m".into(),
            effort: "low".into(),
            price: Default::default(),
            env: vec![],
        };
        let a = argv_with(&sp, false, Some(&ep));
        assert_eq!(a[pos(&a, "--effort") + 1], "low");
    }

    #[test]
    fn never_bypasses_permissions_or_uses_bare() {
        let argv = argv(&spec(), false);
        assert!(!argv.iter().any(|a| a == "--bare" || a.contains("bypass")));
    }

    #[test]
    fn model_override_and_resume() {
        let mut sp = spec();
        sp.resume = Some("abc".into());
        sp.model = "opus".into();
        let argv = argv(&sp, false);
        assert_eq!(argv[pos(&argv, "--model") + 1], "opus");
        assert_eq!(argv[pos(&argv, "--resume") + 1], "abc");
    }

    #[test]
    fn mcp_config_only_with_servers() {
        let mut s = spec();
        s.mcp_config = Some(PathBuf::from("/w/.prism/mcp.json"));
        let argv = argv(&s, false);
        assert_eq!(argv[pos(&argv, "--mcp-config") + 1], "/w/.prism/mcp.json");
        assert!(argv.contains(&"--strict-mcp-config".to_string()));
    }

    #[test]
    fn agents_add_tool_and_json() {
        let mut s = spec();
        s.agents = vec![Agent {
            name: "r".into(),
            description: "d".into(),
            model: None,
            tools: None,
            subagent: true,
            backend: None,
            compaction: None,
            allow: None,
            max_turns: None,
            prompt: "p".into(),
        }];
        let argv = argv(&s, false);
        assert!(argv[pos(&argv, "--agents") + 1].contains("\"r\""));
    }

    #[test]
    fn empty_allowlist_omits_flag() {
        let mut s = spec();
        s.allow.clear();
        assert!(!argv(&s, false).contains(&"--allowedTools".to_string()));
    }

    #[test]
    fn pre_tool_hook_adds_settings_with_the_hook_command() {
        let mut s = spec();
        s.hook_exe = Some(PathBuf::from("/opt/my dir/prism"));
        let argv = argv(&s, false);
        let v: serde_json::Value =
            serde_json::from_str(&argv[pos(&argv, "--settings") + 1]).unwrap();
        assert_eq!(v["autoMemoryEnabled"], false);
        let hook = &v["hooks"]["PreToolUse"][0];
        assert_eq!(hook["matcher"], "*");
        assert_eq!(hook["hooks"][0]["type"], "command");
        assert_eq!(
            hook["hooks"][0]["command"],
            "'/opt/my dir/prism' hook pre_tool"
        );
        assert!(!super::argv(&spec(), false).contains(&"--settings".to_string()));
    }

    #[test]
    fn output_spools_follow_the_process_even_with_a_short_tmpdir() {
        let dir = tempfile::tempdir().unwrap();
        let cli = ClaudeCli::new("claude");
        let mut s = spec();
        s.ws = Workspace::at(
            dir.path()
                .join("long workspace directory for a chat or a run"),
        );
        s.repin_exe = Some(PathBuf::from("/some dir/prism"));
        for live in [true, false] {
            let (p, _) = cli
                .process_with_lifetime(&s, cli.argv(&s, live), live)
                .unwrap();
            let v: serde_json::Value =
                serde_json::from_str(&p.argv[pos(&p.argv, "--settings") + 1]).unwrap();
            let hook = &v["hooks"]["PostToolUse"][0];
            assert_eq!(hook["matcher"], "Bash|Read|Grep");
            assert_eq!(
                hook["hooks"][0]["command"],
                "'/some dir/prism' hook post_tool"
            );
            let spool = PathBuf::from(
                &p.env
                    .iter()
                    .find(|(k, _)| k == "PRISM_OFFLOAD_DIR")
                    .unwrap()
                    .1,
            );
            assert_eq!(spool.parent().unwrap(), s.ws.dir().join("tmp"));
            std::fs::write(spool.join("test"), "test").unwrap();
            drop(p);
            assert!(!spool.exists());
        }
    }

    #[test]
    fn the_repin_hook_runs_after_compaction() {
        let mut s = spec();
        s.repin_exe = Some(PathBuf::from("/opt/my dir/prism"));
        let argv = argv(&s, true);
        let v: serde_json::Value =
            serde_json::from_str(&argv[pos(&argv, "--settings") + 1]).unwrap();
        assert_eq!(
            v["hooks"]["PreCompact"][0]["hooks"][0]["command"],
            "'/opt/my dir/prism' hook pre_compact"
        );
        let hook = &v["hooks"]["SessionStart"][0];
        assert_eq!(hook["matcher"], "compact");
        assert_eq!(hook["hooks"][0]["type"], "command");
        assert_eq!(
            hook["hooks"][0]["command"],
            "'/opt/my dir/prism' hook repin"
        );
        assert!(v["hooks"].get("PreToolUse").is_none());
    }

    #[cfg(unix)]
    fn live_permissions(once: bool, check: impl FnOnce(&Workspace, &SessionHandle)) {
        prepared_live_permissions(once, |_| {}, check);
    }

    #[cfg(unix)]
    fn prepared_live_permissions(
        once: bool,
        prepare: impl FnOnce(&Workspace),
        check: impl FnOnce(&Workspace, &SessionHandle),
    ) {
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                std::env::remove_var(crate::sandbox::FORCE_UNAVAILABLE_ENV);
            }
        }
        use std::os::unix::fs::PermissionsExt;

        let _guard = crate::sandbox::FORCE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let t = tempfile::tempdir().unwrap();
        let ws = Workspace::at(t.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let fake = t.path().join("fake");
        std::fs::write(
            &fake,
            r#"#!/bin/sh
echo "$*" >> starts
while IFS= read -r line; do
    printf '%s\n' "$line" >> received
    echo '{"type":"result","session_id":"live","is_error":false,"num_turns":1,"result":"ok"}'
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut cli =
            ClaudeCli::new("fake").with_sandbox(&crate::config::SandboxConfig::default(), "");
        cli.binary = fake.display().to_string();
        let mut spec = spec();
        spec.ws = ws.clone();
        spec.meta.first_input = "first input context".into();
        spec.meta.mode_note = "Mode: Ask.".into();
        std::env::set_var(crate::sandbox::FORCE_UNAVAILABLE_ENV, "no token");
        let _restore = Restore;
        if once {
            crate::sandbox::allow_bare_once(&ws);
        } else {
            cli.sandbox.as_mut().unwrap().fail_if_unavailable = false;
        }
        prepare(&ws);
        let handle = cli.start_session(&SessionRequest { spec }).unwrap();
        check(&ws, &handle);
        handle.close();
    }

    #[cfg(unix)]
    fn answer(handle: &SessionHandle) -> crate::stream::Event {
        use crate::stream::Event;
        use std::time::Duration;
        loop {
            let event = handle
                .events()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            if matches!(
                event,
                Event::Done(_) | Event::SandboxUnavailable { .. } | Event::Error { .. }
            ) {
                return event;
            }
        }
    }

    /// F15: Stop asks the running process to end the turn (stream-json's interrupt request), so
    /// the partial answer and the turn's cost arrive as its own result, then the stop; the
    /// process is not killed or started again.
    #[cfg(unix)]
    #[test]
    fn stop_asks_the_process_to_end_the_turn_and_keeps_its_answer_and_cost() {
        use crate::stream::Event;
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let ws = Workspace::at(t.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let fake = t.path().join("fake");
        std::fs::write(
            &fake,
            r#"#!/bin/sh
echo started >> starts
while IFS= read -r line; do
    case "$line" in
    *control_request*)
        echo '{"type":"assistant","message":{"content":[{"type":"text","text":"Once upon"}]},"session_id":"live"}'
        echo '{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_streaming","session_id":"live","total_cost_usd":0.002}'
        ;;
    *) echo '{"type":"system","subtype":"init","session_id":"live","model":"m"}' ;;
    esac
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut cli = ClaudeCli::new("fake");
        cli.binary = fake.display().to_string();
        let mut spec = spec();
        spec.ws = ws.clone();
        let handle = cli.start_session(&SessionRequest { spec }).unwrap();
        handle.send("a long story").unwrap();
        let next = || {
            handle
                .events()
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
        };
        while !matches!(next(), Event::Init { .. }) {}
        handle.control().interrupt();
        let mut seen = Vec::new();
        loop {
            let e = next();
            let end = matches!(e, Event::Interrupted { .. });
            seen.push(e);
            if end {
                break;
            }
        }
        assert!(seen.contains(&Event::Text {
            text: "Once upon".into()
        }));
        let n = seen.len();
        let Event::Done(d) = &seen[n - 2] else {
            panic!("{seen:?}")
        };
        assert_eq!(d.stop_reason, crate::stream::STOPPED);
        assert!(!d.is_error);
        assert!((d.cost_usd - 0.002).abs() < 1e-12, "{d:?}");
        let Event::Interrupted { text } = &seen[n - 1] else {
            unreachable!()
        };
        assert!(!text.is_empty());
        handle.close();
        let starts = std::fs::read_to_string(t.path().join("starts")).unwrap();
        assert_eq!(starts.lines().count(), 1, "{starts}");
    }

    /// F11: Claude Code keeps running after it refused the model, and exits with an error only
    /// when its input closes (the next message): that exit is not shown as a new error.
    #[cfg(unix)]
    #[test]
    fn a_refused_model_leaves_no_error_when_its_process_ends() {
        use crate::stream::Event;
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let ws = Workspace::at(t.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let fake = t.path().join("fake");
        std::fs::write(
            &fake,
            r#"#!/bin/sh
while IFS= read -r line; do
    echo '{"type":"system","subtype":"init","session_id":"live","model":"claude-haiku-9-9"}'
    echo '{"type":"result","subtype":"success","is_error":true,"api_error_status":404,"terminal_reason":"api_error","session_id":"live","total_cost_usd":0.004,"usage":{"input_tokens":0,"output_tokens":0},"result":"There is an issue with the selected model"}'
done
echo '[claude-code:unrecognized_model] {"model":"claude-haiku-9-9"}' >&2
exit 1
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut cli = ClaudeCli::new("fake");
        cli.binary = fake.display().to_string();
        let mut spec = spec();
        spec.ws = ws.clone();
        let handle = cli.start_session(&SessionRequest { spec }).unwrap();
        handle.send("hi").unwrap();
        let done = loop {
            if let Event::Done(d) = handle
                .events()
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
            {
                break d;
            }
        };
        assert!(done.is_error && done.model_rejected, "{done:?}");
        let (control, events) = handle.into_parts();
        control.close();
        let after: Vec<Event> = events.iter().collect();
        assert!(
            !after.iter().any(|e| matches!(e, Event::Error { .. })),
            "{after:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_context_and_the_mode_go_with_the_first_message_only() {
        live_permissions(false, |ws, handle| {
            for text in ["first", "second"] {
                handle.send(text).unwrap();
                assert!(matches!(answer(handle), crate::stream::Event::Done(_)));
            }
            let received = std::fs::read_to_string(ws.root.join("received")).unwrap();
            let inputs: Vec<_> = received
                .lines()
                .map(|line| {
                    serde_json::from_str::<serde_json::Value>(line).unwrap()["message"]["content"]
                        .clone()
                })
                .collect();
            assert_eq!(
                inputs,
                ["first input context\n\nfirst\n\nMode: Ask.", "second"]
            );
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_holder_sandbox_answer_only_retries_its_own_failed_message() {
        use crate::stream::Event;
        live_permissions(true, |ws, handle| {
            let control = handle.control();
            handle.send("allowed").unwrap();
            assert!(matches!(answer(handle), Event::Done(_)));
            let ask = |text| {
                control.send_for_holder(text).unwrap();
                loop {
                    if let Event::Ask { id, .. } = handle
                        .events()
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap()
                    {
                        break id;
                    }
                }
            };
            let old = ask("cancelled");
            let id = ask("approved");
            control.answer_sandbox(&old, true);
            control.answer_sandbox(&id, true);
            control.answer_sandbox(&id, true);
            assert!(matches!(answer(handle), Event::Done(_)));
            handle.send("later").unwrap();
            assert!(matches!(answer(handle), Event::SandboxUnavailable { .. }));
            let got = std::fs::read_to_string(ws.root.join("received")).unwrap();
            assert_eq!(got.lines().count(), 2, "{got}");
            assert!(got.contains("approved"));
        });
    }

    #[cfg(unix)]
    #[test]
    fn one_permission_cannot_authorize_two_live_messages() {
        use crate::stream::Event;
        live_permissions(true, |ws, handle| {
            handle.send("first").unwrap();
            let first = answer(handle);
            handle.send("second").unwrap();
            let second = answer(handle);
            assert!(matches!(first, Event::Done(_)), "{first:?}");
            assert!(
                matches!(second, Event::SandboxUnavailable { .. }),
                "{second:?}"
            );
            assert_eq!(
                std::fs::read_to_string(ws.root.join("received"))
                    .unwrap()
                    .lines()
                    .count(),
                1
            );
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_grant_before_opening_belongs_to_the_first_input() {
        use crate::sandbox::grants::{self, Scope};
        let folder = tempfile::tempdir().unwrap();
        prepared_live_permissions(
            false,
            |ws| {
                grants::add(ws, folder.path(), Scope::Turn, false).unwrap();
            },
            |ws, handle| {
                assert!(grants::next(ws).iter().any(|g| g.scope == Scope::Turn));
                for count in 1..=2 {
                    handle.send("message").unwrap();
                    assert!(matches!(answer(handle), crate::stream::Event::Done(_)));
                    assert!(!grants::next(ws).iter().any(|g| g.scope == Scope::Turn));
                    assert_eq!(
                        std::fs::read_to_string(ws.root.join("starts"))
                            .unwrap()
                            .lines()
                            .count(),
                        count
                    );
                }
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn live_messages_follow_folder_grants_and_resume_after_they_expire() {
        use crate::sandbox::grants::{self, Scope};
        use crate::stream::Event;
        live_permissions(false, |ws, handle| {
            let folder = tempfile::tempdir().unwrap();
            let send = || {
                handle.send("message").unwrap();
                let event = answer(handle);
                assert!(matches!(event, Event::Done(_)), "{event:?}");
            };
            send();
            grants::add(ws, folder.path(), Scope::Turn, false).unwrap();
            send();
            send();
            send();
            let grant = grants::add(ws, folder.path(), Scope::Session, false).unwrap();
            send();
            send();
            grants::remove(ws, &grant).unwrap();
            send();
            let starts = std::fs::read_to_string(ws.root.join("starts")).unwrap();
            assert_eq!(starts.lines().count(), 5);
            assert!(starts
                .lines()
                .skip(1)
                .all(|line| line.contains("--resume live")));
        });
    }

    #[test]
    fn a_sandbox_that_cannot_start_stops_the_call_with_the_reason_and_runs_once_when_allowed() {
        let _g = crate::sandbox::FORCE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let t = tempfile::tempdir().unwrap();
        let ws = crate::workspace::Workspace::at(t.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let cli =
            ClaudeCli::new("claude").with_sandbox(&crate::config::SandboxConfig::default(), "");
        let mut spec = spec();
        spec.ws = ws.clone();
        spec.meta.first_input = "first input context".into();
        std::env::set_var(crate::sandbox::FORCE_UNAVAILABLE_ENV, "no token");
        let err = cli
            .process(&spec, vec!["-p".into()])
            .err()
            .expect("stopped");
        let crate::stream::Event::SandboxUnavailable { why } = crate::sandbox::failure_event(&err)
        else {
            panic!("{err:#}");
        };
        assert_eq!(why, "no token");
        crate::sandbox::allow_bare_once(&ws);
        let p = cli.process(&spec, vec!["-p".into()]).unwrap();
        assert_eq!(p.argv, ["-p"], "the once-allowed call runs as it is");
        // Only once.
        assert!(cli.process(&spec, vec![]).is_err());
        std::env::remove_var(crate::sandbox::FORCE_UNAVAILABLE_ENV);
        // A sandbox that is off, or no sandbox configured, never stops it.
        assert!(ClaudeCli::new("claude").process(&spec, vec![]).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn the_sandboxed_call_copies_the_users_mcp_servers_and_trust_only_when_prism_named_the_folder()
    {
        let _g = crate::sandbox::FORCE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let t = tempfile::tempdir().unwrap();
        // A synthetic user folder: never the real one.
        let home = t.path().join("home");
        let work = t.path().join("work");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join(".claude.json"),
            r#"{"oauthAccount":{"a":1},"mcpServers":{"srv":{"command":"x"}},"projects":{"C:/p":{"hasTrustDialogAccepted":true,"history":[1]}}}"#,
        )
        .unwrap();
        let ws = crate::workspace::Workspace::at(&work);
        std::fs::create_dir_all(ws.dir()).unwrap();
        let mut spec = spec();
        spec.ws = ws;
        let old_home = std::env::var_os("PRISM_SANDBOX_HOME");
        let old_cfg = std::env::var_os("CLAUDE_CONFIG_DIR");
        std::env::set_var("PRISM_SANDBOX_HOME", &home);
        std::env::remove_var("CLAUDE_CONFIG_DIR");
        let cli =
            ClaudeCli::new("claude").with_sandbox(&crate::config::SandboxConfig::default(), "");
        let ran = cli.process(&spec, vec!["-p".into()]).is_ok();
        let inside = home
            .canonicalize()
            .unwrap()
            .join(".claude")
            .join(".claude.json");
        let copied = inside.is_file();
        let text = std::fs::read_to_string(&inside).unwrap_or_default();
        // A profile folder named by the person: Prism copies nothing.
        let other = t.path().join("profile");
        let cli2 = ClaudeCli::new("claude").with_sandbox(
            &crate::config::SandboxConfig::default(),
            other.to_str().unwrap(),
        );
        let _ = cli2.process(&spec, vec!["-p".into()]);
        let none = !other.join(".claude.json").exists();
        match old_home {
            Some(v) => std::env::set_var("PRISM_SANDBOX_HOME", v),
            None => std::env::remove_var("PRISM_SANDBOX_HOME"),
        }
        if let Some(v) = old_cfg {
            std::env::set_var("CLAUDE_CONFIG_DIR", v);
        }
        if !ran {
            println!("skipped: the sandbox cannot start here");
            return;
        }
        assert!(copied && text.contains("srv") && text.contains("hasTrustDialogAccepted"));
        assert!(!text.contains("oauthAccount") && !text.contains("history"));
        assert!(none, "a named settings folder is left alone");
    }

    #[test]
    fn the_sandbox_goes_into_the_settings_with_or_without_the_hook() {
        let mut s = spec();
        s.sandbox = crate::sandbox::Plan::resolve(
            &crate::config::SandboxConfig::default(),
            &s.ws,
            &crate::sandbox::Availability::Active {
                all_unix_sockets: false,
            },
        );
        let a = argv(&s, false);
        let v: serde_json::Value = serde_json::from_str(&a[pos(&a, "--settings") + 1]).unwrap();
        assert_eq!(v["sandbox"]["enabled"], true);
        assert_eq!(v["sandbox"]["allowUnsandboxedCommands"], false);
        assert!(v.get("hooks").is_none());
        s.hook_exe = Some(PathBuf::from("/x/prism"));
        let a = argv(&s, true);
        let v: serde_json::Value = serde_json::from_str(&a[pos(&a, "--settings") + 1]).unwrap();
        assert_eq!(v["sandbox"]["enabled"], true);
        assert_eq!(v["hooks"]["PreToolUse"][0]["matcher"], "*");
        s.sandbox = None;
        let a = argv(&s, false);
        let v: serde_json::Value = serde_json::from_str(&a[pos(&a, "--settings") + 1]).unwrap();
        assert!(v.get("sandbox").is_none());
    }

    #[test]
    fn scratch_files_go_to_a_folder_in_the_workspace() {
        let tmp = std::path::Path::new("/w/.prism/tmp/abc");
        let env = process_env(&spec(), tmp, false);
        let want = tmp.display().to_string();
        assert!(env.contains(&("TMPDIR".into(), want)), "{env:?}");
    }

    #[test]
    fn binary_defaults_to_claude() {
        if std::env::var(BIN_ENV).is_err() {
            assert_eq!(binary(), "claude");
        }
    }

    #[test]
    fn print_calls_have_a_backstop_but_chats_keep_the_long_cache() {
        let cli = ClaudeCli::new("claude");
        let mut s = spec();
        s.guard.max_turns = 250;
        s.compaction = Compaction::Window(60000);
        for live in [false, true] {
            let (p, _) = cli
                .process_with_lifetime(&s, cli.argv(&s, live), live)
                .unwrap();
            let env: std::collections::HashMap<_, _> = p.env.into_iter().collect();
            assert_eq!(
                env.get("CLAUDE_CODE_PROMPT_CACHE_TTL").map(String::as_str),
                Some(if live { "1h" } else { "5m" })
            );
            for key in [
                "BASH_MAX_OUTPUT_LENGTH",
                "CLAUDE_CODE_FILE_READ_MAX_OUTPUT_TOKENS",
                "CLAUDE_CODE_MAX_TURNS",
                COMPACT_OFF_ENV,
            ] {
                assert_eq!(env.contains_key(key), !live, "{key}");
            }
            assert_eq!(env["CLAUDE_AGENT_SDK_DISABLE_BUILTIN_AGENTS"], "1");
            assert_eq!(env.contains_key(COMPACT_WINDOW_ENV), live);
            if !live {
                assert!(env["CLAUDE_CODE_MAX_TURNS"].parse::<u64>().unwrap() > s.guard.max_turns);
                assert!(env["BASH_MAX_OUTPUT_LENGTH"].parse::<usize>().unwrap() < 30000);
                assert!(
                    env["CLAUDE_CODE_FILE_READ_MAX_OUTPUT_TOKENS"]
                        .parse::<usize>()
                        .unwrap()
                        < 25000
                );
            }
        }
    }

    #[test]
    fn budget_flag_follows_the_guard_and_is_left_off_live_sessions() {
        let mut s = spec();
        s.guard.max_budget_usd_per_call = 0.25;
        let a = argv(&s, false);
        assert_eq!(a[pos(&a, "--max-budget-usd") + 1], "0.25");
        assert!(!argv(&s, true).contains(&"--max-budget-usd".to_string()));
        s.guard.max_budget_usd_per_call = 0.0;
        assert!(!argv(&s, false).contains(&"--max-budget-usd".to_string()));
    }

    #[test]
    fn compaction_is_applied_by_environment_variable_only() {
        let mut s = spec();
        let has = |s: &CallSpec, k: &str| {
            process_env(s, std::path::Path::new("/t"), true)
                .iter()
                .any(|(n, _)| n == k)
        };
        assert!(!has(&s, COMPACT_WINDOW_ENV) && !has(&s, COMPACT_OFF_ENV));
        s.compaction = Compaction::Window(90_000);
        assert!(process_env(&s, std::path::Path::new("/t"), true)
            .contains(&(COMPACT_WINDOW_ENV.into(), "100000".into())));
        assert!(process_env(&s, std::path::Path::new("/t"), true)
            .contains(&("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE".into(), "90".into())));
        s.compaction = Compaction::Off;
        assert!(process_env(&s, std::path::Path::new("/t"), true)
            .contains(&(COMPACT_OFF_ENV.into(), "1".into())));
        assert!(!has(&s, COMPACT_WINDOW_ENV));
        assert!(!argv(&s, false).iter().any(|a| a.contains("autoCompact")));
    }

    #[test]
    fn live_argv_has_stream_json_input_and_no_prompt() {
        let argv = argv(&spec(), true);
        assert_eq!(
            &argv[..5],
            [
                "-p",
                "--output-format",
                "stream-json",
                "--input-format",
                "stream-json"
            ]
        );
        assert!(!argv.contains(&"hi".to_string()));
        assert!(!argv.contains(&"--include-partial-messages".to_string()));
        // The window asks for the answer's pieces as they are written; a one-shot call can't.
        let mut s = spec();
        s.meta.partial_text = true;
        assert!(super::argv(&s, true).contains(&"--include-partial-messages".to_string()));
        assert!(!super::argv(&s, false).contains(&"--include-partial-messages".to_string()));
        // ... and its thinking, as Claude Code's summaries.
        let live = super::argv(&s, true);
        let set: serde_json::Value =
            serde_json::from_str(&live[pos(&live, "--settings") + 1]).unwrap();
        assert_eq!(set["showThinkingSummaries"], true);
        assert!(!super::argv(&spec(), true).contains(&"--settings".to_string()));
    }

    #[test]
    fn elide_hides_prompts_and_quotes_empty_values() {
        let argv = ["-p", "--system-prompt", "long", "--setting-sources", ""]
            .map(String::from)
            .to_vec();
        assert_eq!(
            elide(argv).join(" "),
            "-p <prompt on stdin> --system-prompt <elided> --setting-sources \"\""
        );
    }
}
