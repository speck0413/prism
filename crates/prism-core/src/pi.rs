//! The `pi` agent as a backend: `pi --mode json` run headless in the task's workspace, inside the
//! gate sandbox (pi has no Claude Code hooks, so the sandbox is what keeps its writes in the
//! workspace). The only module that knows pi's flags and its JSON event stream; what comes out is
//! the same normalized [`Event`]s the Claude backend produces, so the flow does not care which one
//! ran.

pub mod search;

use crate::backend::{Backend, Capabilities, Probe, Runtime, TurnHandle, TurnRequest};
use crate::config::{ModelEntry, SandboxConfig};
use crate::engine::{self, Price, ProcessSpec};
use crate::sandbox::AgentSandbox;
use crate::stream::{Done, Event, Usage};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::time::Instant;

/// The variable that carries an entry's API key to pi, and how pi's provider file names it.
const KEY_ENV: &str = "PRISM_MODEL_API_KEY";
const KEY_ENV_REF: &str = "$PRISM_MODEL_API_KEY";

/// Environment variable that overrides the `pi` binary (tests point it at a fake).
pub const BIN_ENV: &str = "PRISM_PI_BIN";

/// The provider name the prism gives the server of a `base_url` entry in pi's own configuration.
const PROVIDER: &str = "prism";

/// The `pi` binary to run: `$PRISM_PI_BIN` or `pi` on PATH.
pub fn binary() -> String {
    std::env::var(BIN_ENV).unwrap_or_else(|_| "pi".to_string())
}

/// `[models.<name>] backend = "pi"`.
pub struct PiCli {
    name: String,
    binary: String,
    entry: ModelEntry,
    sandbox: SandboxConfig,
}

impl PiCli {
    pub fn new(name: &str, entry: &ModelEntry, sandbox: &SandboxConfig) -> Self {
        Self {
            name: name.to_string(),
            binary: binary(),
            entry: entry.clone(),
            sandbox: sandbox.clone(),
        }
    }

    /// pi's own tool names for the tools the call is given; unknown ones are left out.
    pub(crate) fn tools(spec_tools: &[String]) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = Vec::new();
        for t in spec_tools {
            let name = match t.as_str() {
                "Read" => "read",
                "Edit" | "MultiEdit" => "edit",
                "Write" => "write",
                "Bash" => "bash",
                "Grep" => "grep",
                "Glob" => "find",
                _ => continue,
            };
            if !out.contains(&name) {
                out.push(name);
            }
            // find needs the `fd` program, which a sealed host may lack; `ls` needs nothing, so
            // listing a folder always works.
            if name == "find" && !out.contains(&"ls") {
                out.push("ls");
            }
        }
        out
    }

    /// The thinking level of a call: the level the chat or the run chose when pi takes it (the
    /// effort a picker offers for a pi model is pi's thinking level), else the entry's own
    /// `thinking`. Only ever passed as `--thinking`.
    fn thinking(&self, spec: &crate::backend::CallSpec) -> String {
        let own = if self.entry.thinking.is_empty() && self.entry.thinking_format == "qwen-effort" {
            "high".to_string()
        } else {
            self.entry.thinking.clone()
        };
        self.levels().to_send(&spec.effort).unwrap_or(own)
    }

    /// The levels the pickers show for this model, the ones a call is held to: a model pi lists
    /// itself has the levels of that list; an entry of your own those of its server.
    pub(crate) fn levels(&self) -> crate::settings::Levels {
        let e = &self.entry;
        if e.base_url.is_empty() && !e.provider.is_empty() {
            let key = format!("pi:{}/{}", e.provider, e.model);
            if let Some(m) = crate::discovery::cached(&key) {
                return crate::settings::Levels {
                    levels: m.efforts,
                    on_off: false,
                };
            }
        }
        crate::settings::Levels::of_entry("pi", &e.base_url, &e.thinking_format)
    }

    /// The arguments of `pi` (the prompt is sent on stdin). pi keeps its sessions in
    /// [`sessions_dir`]; a call that resumes names the session's file (an id alone could make pi
    /// ask on stdin), forked for a call that must leave it as it was.
    fn args(&self, spec: &crate::backend::CallSpec) -> Vec<String> {
        self.args_in(spec, &sessions_dir())
    }

    fn args_in(&self, spec: &crate::backend::CallSpec, dir: &std::path::Path) -> Vec<String> {
        let s = |v: &str| v.to_string();
        let mut a = vec![
            s("--mode"),
            s("json"),
            s("--session-dir"),
            dir.display().to_string(),
        ];
        if let Some(file) = spec.resume.as_deref().and_then(|id| session_file(dir, id)) {
            let flag = if spec.fork_session {
                "--fork"
            } else {
                "--session"
            };
            a.extend([s(flag), file.display().to_string()]);
        }
        a.extend([
            s("--offline"),
            s("--no-context-files"),
            s("--no-extensions"),
            s("--no-skills"),
            s("--no-mcp"),
            s("--no-prompt-templates"),
            s("--no-themes"),
            s("--provider"),
            if self.entry.base_url.is_empty() {
                self.entry.provider.clone()
            } else {
                s(PROVIDER)
            },
            s("--model"),
            spec.model.clone(),
        ]);
        let thinking = self.thinking(spec);
        if !thinking.is_empty() {
            a.extend([s("--thinking"), thinking]);
        }
        a.extend([s("--system-prompt"), spec.system_prompt.clone()]);
        let tools = Self::tools(&spec.tools);
        if tools.is_empty() {
            a.push(s("--no-tools"));
        } else {
            a.extend([s("--tools"), tools.join(",")]);
        }
        a
    }

    /// pi's own configuration folder for a `base_url` entry: just the one provider, so nothing of
    /// the user's own pi setup (extensions, other servers) reaches the call. Rewritten every call.
    fn agent_dir(&self, spec: &crate::backend::CallSpec) -> Result<std::path::PathBuf> {
        let dir = crate::sandbox::ensure_tmp(&spec.ws)
            .join("pi")
            .join(&self.name);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let e = &self.entry;
        let mut model = json!({
            "id": spec.model,
            "name": spec.model,
            // A model whose server takes a level stays a reasoning model at off: pi then still
            // sends the level word the map gives for off.
            "reasoning": e.thinking_format == "qwen-effort"
                || !matches!(self.thinking(spec).as_str(), "" | "off"),
            "input": ["text"],
        });
        if e.context_window > 0 {
            model["contextWindow"] = e.context_window.into();
        }
        if e.max_tokens > 0 {
            model["maxTokens"] = e.max_tokens.into();
        }
        if !e.sampling.is_empty() {
            model["samplingParams"] = serde_json::to_value(&e.sampling)?;
        }
        if e.thinking_format == "qwen-effort" {
            // The server's chat template takes the level (`reasoning_effort`); pi's levels map
            // onto the four it has, and off is the word the server takes for no thinking.
            model["compat"] = json!({
                "thinkingFormat": "chat-template",
                "chatTemplateKwargs": {
                    "reasoning_effort": {"$var": "thinking.effort"},
                    "preserve_thinking": true,
                },
            });
            model["thinkingLevelMap"] = json!({
                "off": "none", "minimal": "low", "low": "low", "medium": "high",
                "high": "high", "xhigh": "xhigh", "max": "xhigh",
            });
        } else if !e.thinking_format.is_empty() {
            model["compat"] = json!({ "thinkingFormat": e.thinking_format });
        }
        let file = json!({"providers": {PROVIDER: {
            "name": self.name,
            "baseUrl": e.base_url,
            "api": "openai-completions",
            // A key is handed over in the call's environment (never written into this file).
            "apiKey": if e.api_key().is_some() { KEY_ENV_REF } else { "none" },
            "models": [model],
        }}});
        let path = dir.join("models.json");
        std::fs::write(&path, serde_json::to_string_pretty(&file)?)
            .with_context(|| format!("writing {}", path.display()))?;
        // pi compacts when the context passes its window less `reserveTokens`: a reserve of 30%
        // makes that the 70% point a chat on Claude has too.
        if e.context_window > 0 {
            let reserve = e.context_window * (100 - crate::compaction::CHAT_COMPACT_PERCENT) / 100;
            let settings = json!({"compaction": {"enabled": true, "reserveTokens": reserve}});
            let path = dir.join("settings.json");
            std::fs::write(&path, serde_json::to_string_pretty(&settings)?)
                .with_context(|| format!("writing {}", path.display()))?;
        }
        Ok(dir)
    }

    /// The folders pi keeps its own state in that the sandbox must let it write: the entry's
    /// `profile`, or for an entry that uses the user's own pi configuration, pi's default
    /// (`$PI_CODING_AGENT_DIR`, else `~/.pi/agent`). A `base_url` entry's configuration lives in
    /// the workspace's scratch folder, which is writable anyway.
    pub(crate) fn profile_dirs(&self) -> Vec<std::path::PathBuf> {
        let dir = if !self.entry.profile.is_empty() {
            Some(std::path::PathBuf::from(&self.entry.profile))
        } else if self.entry.base_url.is_empty() {
            std::env::var_os("PI_CODING_AGENT_DIR")
                .map(std::path::PathBuf::from)
                .or_else(|| crate::rpc::home_dir().map(|h| h.join(".pi").join("agent")))
        } else {
            None
        };
        dir.into_iter()
            .filter(|d| std::fs::create_dir_all(d).is_ok())
            .collect()
    }

    /// The program and the arguments before pi's own: `self.binary`, except that an npm
    /// command shim (`pi.cmd`, what `npm install -g` makes on Windows) is run as the `node`
    /// script it starts, since a `.cmd` cannot take pi's multi-line arguments intact.
    fn program(&self) -> (String, Vec<String>) {
        program_of(&self.binary)
    }

    /// The folder pi is installed in: the folder of its command (with npm's shim, the prefix
    /// that holds `node_modules`).
    fn install_dir(&self) -> Option<std::path::PathBuf> {
        let exts: &[&str] = if cfg!(windows) { &["cmd", "exe"] } else { &[] };
        let found = crate::shell::find_on_path(&self.binary, exts).or_else(|| {
            let p = std::path::Path::new(&self.binary);
            p.is_file().then(|| p.to_path_buf())
        })?;
        found.parent().map(std::path::Path::to_path_buf)
    }

    fn version(&self) -> Option<String> {
        let (bin, pre) = self.program();
        let out = crate::childenv::command(bin)
            .args(pre)
            .arg("--version")
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

impl Backend for PiCli {
    fn name(&self) -> &str {
        &self.name
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            cost: true,
            resume: true,
            ..Capabilities::default()
        }
    }

    /// pi continues a session it still has, and only as a whole: it cannot stop at a message.
    fn can_continue(&self, session: &str, at: Option<&str>) -> bool {
        at.is_none() && session_file(&sessions_dir(), session).is_some()
    }

    fn start_turn(&self, req: &TurnRequest) -> Result<TurnHandle> {
        crate::discovery::check("pi", &self.entry.provider, &req.spec.model)?;
        let spec = &req.spec;
        // The deny list of [permissions] reaches pi as commands that refuse (see `shim`), written
        // before the sandbox is made so that the sandbox keeps them read-only.
        let shims = crate::shim::install(&spec.ws, &spec.deny);
        let (bin, mut line) = self.program();
        // Windows shuts the user folder to the sandbox: pi's own install must stay readable.
        let mut cfg = self.sandbox.clone();
        if let Some(dir) = self.install_dir() {
            cfg.read_folders.push(dir.display().to_string());
        }
        let call_tmp = std::sync::Arc::new(crate::tmp::CallTmp::new(&spec.ws));
        let mut writable = self.profile_dirs();
        writable.push(call_tmp.dir().to_path_buf());
        let sessions = sessions_dir();
        std::fs::create_dir_all(&sessions)
            .with_context(|| format!("creating {}", sessions.display()))?;
        writable.push(sessions);
        let mut sandbox = AgentSandbox::resolve(&cfg, &spec.ws, &spec.hide, &writable)
            .map_err(anyhow::Error::new)?;
        if spec.meta.read_only {
            sandbox.rules.read_only.push(sandbox.rules.root.clone());
        }
        line.extend(self.args(spec));
        let (binary, argv) = sandbox.wrap(&bin, &line);
        let tmp = call_tmp.env_path().display().to_string();
        let mut env: Vec<(String, String)> = [
            ("PI_OFFLINE", "1"),
            ("PI_SKIP_VERSION_CHECK", "1"),
            ("PI_TELEMETRY", "0"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .to_vec();
        env.push(("TMPDIR".into(), tmp));
        let mut path = shims.as_deref().map(crate::shim::path_with);
        if spec.tools.iter().any(|tool| tool == "Grep") {
            let old = path.unwrap_or_else(|| std::env::var("PATH").unwrap_or_default());
            let fallback = search::install(call_tmp.dir())?;
            let dirs = std::env::split_paths(&old).chain([fallback]);
            path = Some(std::env::join_paths(dirs)?.to_string_lossy().into_owned());
        }
        if let Some(path) = path {
            env.push(("PATH".into(), path));
        }
        if let Some(key) = self.entry.api_key() {
            env.push((KEY_ENV.into(), key));
        }
        if !self.entry.base_url.is_empty() {
            env.push((
                "PI_CODING_AGENT_DIR".into(),
                self.agent_dir(spec)?.display().to_string(),
            ));
        } else if !self.entry.profile.is_empty() {
            env.push(("PI_CODING_AGENT_DIR".into(), self.entry.profile.clone()));
        }
        let process = ProcessSpec {
            stdin: Some(crate::attachments::for_cli(
                &spec.ws,
                &req.prompt,
                crate::attachments::Pictures::Blind,
            )),
            ws: spec.ws.clone(),
            backend: self.name.clone(),
            binary,
            argv,
            env,
            model: spec.model.clone(),
            meta: spec.meta.clone(),
            ext: spec.ext.clone(),
            parse: parse_line,
            stderr_events: None,
            guard: spec.guard.clone(),
            window: None,
            tmp: Some(call_tmp),
            price: Some(Price {
                input: self.entry.price_in,
                output: self.entry.price_out,
            }),
        };
        engine::spawn_turn(process)
    }

    fn runtime(&self) -> Option<Runtime> {
        Some(Runtime {
            label: "pi".into(),
            version: self.version()?,
        })
    }

    fn probe(&self, _model: &str, _tools: &[String]) -> Probe {
        Probe::Unsupported
    }

    fn transcript_parser(&self) -> Option<crate::backend::TranscriptParser> {
        Some(parse_line)
    }

    fn doctor(&self, req: &TurnRequest) -> Vec<String> {
        let mut args = self.args(&req.spec);
        if let Some(i) = args.iter().position(|a| a == "--system-prompt") {
            args[i + 1] = "<elided>".into();
        }
        vec![
            format!(
                "pi: {} ({})",
                self.binary,
                self.version().unwrap_or_else(|| "not runnable".into())
            ),
            format!("argv: {}", args.join(" ")),
            "pi runs inside the gate sandbox; the files the prism keeps in .prism/ are read-only to it".into(),
        ]
    }
}

/// The program and the arguments before an agent's own: `binary`, except that on Windows an npm
/// command shim (`x.cmd`, what `npm install -g` makes) is run as the `node` script it starts, since
/// a `.cmd` cannot take multi-line arguments intact.
pub(crate) fn program_of(binary: &str) -> (String, Vec<String>) {
    if cfg!(windows) {
        if let Some(shim) = crate::shell::find_on_path(binary, &["cmd"]) {
            if let Some(js) = std::fs::read_to_string(&shim)
                .ok()
                .and_then(|t| npm_shim_script(&t))
            {
                let dir = shim.parent().unwrap_or(std::path::Path::new("."));
                let js = dir.join(js).display().to_string();
                let node = dir.join("node.exe");
                let node = if node.is_file() {
                    node.display().to_string()
                } else {
                    "node".into()
                };
                return (node, vec![js]);
            }
        }
    }
    (binary.to_string(), Vec::new())
}

/// The script an npm command shim runs: the quoted `%dp0%\...\x.js` of its last line, relative
/// to the shim's folder. `None` for any other `.cmd`.
fn npm_shim_script(text: &str) -> Option<String> {
    text.split('"')
        .filter_map(|part| {
            part.strip_prefix("%dp0%\\")
                .or_else(|| part.strip_prefix("%~dp0\\"))
        })
        .rfind(|rest| rest.ends_with(".js") || rest.ends_with(".mjs") || rest.ends_with(".cjs"))
        .map(String::from)
}

/// The folder pi keeps the prism's sessions in, one file each (`<time>_<id>.jsonl`): in the
/// prism's own state folder, so they outlive the call's scratch folder and a restart.
pub fn sessions_dir() -> std::path::PathBuf {
    crate::registry::state_dir().join("pi-sessions")
}

/// The file of session `id` in `dir`.
fn session_file(dir: &std::path::Path, id: &str) -> Option<std::path::PathBuf> {
    if id.is_empty() {
        return None;
    }
    let end = format!("_{id}.jsonl");
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(&end))
        })
}

/// What the stream so far adds up to; one process, one reader thread, so one of these per call.
#[derive(Default)]
struct Acc {
    session_id: String,
    started: Option<Instant>,
    turns: u64,
    usage: Usage,
    cost: f64,
    last_text: String,
    error: Option<String>,
    stop_reason: String,
}

thread_local! {
    static ACC: RefCell<Acc> = RefCell::new(Acc::default());
}

fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

/// pi's tool names as the prism (and Claude) know them.
fn tool_name(pi: &str) -> String {
    match pi {
        "read" => "Read",
        "bash" => "Bash",
        "edit" => "Edit",
        "write" => "Write",
        "grep" => "Grep",
        "find" => "Glob",
        "ls" => "LS",
        other => return other.to_string(),
    }
    .to_string()
}

/// Parse one line of `pi --mode json`; unknown lines yield no events.
pub fn parse_line(line: &str) -> Vec<Event> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    ACC.with(|acc| {
        let mut acc = acc.borrow_mut();
        match v["type"].as_str() {
            Some("session") => {
                *acc = Acc {
                    session_id: str_of(&v["id"]),
                    started: Some(Instant::now()),
                    ..Acc::default()
                };
                vec![Event::Init {
                    session_id: acc.session_id.clone(),
                    model: String::new(),
                    tools: Vec::new(),
                    mcp_servers: Vec::new(),
                }]
            }
            // The thinking while it is written (pi's own stream events); the text is not taken
            // here: `message_end` carries the whole of it.
            Some("message_update") => {
                let e = &v["assistantMessageEvent"];
                match (e["type"].as_str(), e["delta"].as_str()) {
                    (Some("thinking_delta"), Some(d)) if !d.is_empty() => {
                        vec![Event::ThinkingDelta {
                            text: d.to_string(),
                        }]
                    }
                    _ => Vec::new(),
                }
            }
            Some("message_end") if v["message"]["role"] == "assistant" => {
                assistant(&v["message"], &mut acc)
            }
            Some("tool_execution_end") => {
                let text: String = v["result"]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|b| b["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                vec![Event::ToolResult {
                    id: str_of(&v["toolCallId"]),
                    is_error: v["isError"].as_bool().unwrap_or(false),
                    preview: text
                        .chars()
                        .take(crate::claude::parse::PREVIEW_CHARS)
                        .collect(),
                    chars: text.chars().count(),
                }]
            }
            Some("compaction_end") if v["result"].is_object() => vec![Event::Compacted {
                pre_tokens: v["result"]["tokensBefore"].as_u64().unwrap_or(0),
                post_tokens: v["result"]["estimatedTokensAfter"].as_u64().unwrap_or(0),
                duration_ms: 0,
                trigger: match v["reason"].as_str() {
                    Some("manual") => "manual".into(),
                    _ => "auto".into(),
                },
            }],
            Some("agent_settled") => {
                let failed = acc.error.is_some();
                let mut out: Vec<Event> = if failed {
                    acc.error
                        .as_deref()
                        .and_then(unavailable)
                        .into_iter()
                        .collect()
                } else {
                    Vec::new()
                };
                out.push(Event::Done(Done {
                    session_id: acc.session_id.clone(),
                    is_error: failed,
                    num_turns: acc.turns,
                    duration_ms: acc.started.map_or(0, |t| t.elapsed().as_millis() as u64),
                    cost_usd: acc.cost,
                    usage: acc.usage,
                    result: if failed {
                        acc.error.clone().unwrap_or_default()
                    } else {
                        acc.last_text.clone()
                    },
                    stop_reason: acc.stop_reason.clone(),
                    ..Done::default()
                }));
                out
            }
            _ => Vec::new(),
        }
    })
}

/// pi's last error, when it says the server cannot serve the call: pi writes an HTTP failure as
/// `<status>: <body>` (429 is a usage or rate limit; 502, 503, 504 a server that is down) and a
/// server it cannot reach as `Connection error.` (its OpenAI client's fixed message).
fn unavailable(error: &str) -> Option<Event> {
    let status = error
        .split_once(':')
        .map(|(code, _)| code.trim())
        .filter(|c| c.len() == 3 && c.chars().all(|d| d.is_ascii_digit()));
    let reason = match status {
        Some("429") => crate::fallback::USAGE_LIMIT,
        Some("502" | "503" | "504") => crate::fallback::UNREACHABLE,
        None if error.starts_with("Connection error.") => crate::fallback::UNREACHABLE,
        _ => return None,
    };
    Some(Event::Unavailable {
        reason: reason.into(),
        resets_at: None,
        resets: String::new(),
        detail: error.chars().take(400).collect(),
    })
}

/// A finished assistant message: its text, tool calls and usage, in the order Claude's stream has
/// them.
fn assistant(msg: &Value, acc: &mut Acc) -> Vec<Event> {
    let mut events = Vec::new();
    let mut text = String::new();
    for b in msg["content"].as_array().into_iter().flatten() {
        match b["type"].as_str() {
            Some("text") => {
                text.push_str(b["text"].as_str().unwrap_or_default());
                events.push(Event::Text {
                    text: str_of(&b["text"]),
                });
            }
            Some("thinking") => {
                if let Some(t) = b["thinking"].as_str().filter(|t| !t.trim().is_empty()) {
                    events.push(Event::Thinking {
                        text: t.to_string(),
                    });
                }
            }
            Some("toolCall") => events.push(Event::ToolUse {
                id: str_of(&b["id"]),
                name: tool_name(b["name"].as_str().unwrap_or_default()),
                input: b["arguments"].clone(),
            }),
            _ => {}
        }
    }
    acc.stop_reason = str_of(&msg["stopReason"]);
    acc.error = (msg["stopReason"] == "error").then(|| {
        msg["errorMessage"]
            .as_str()
            .unwrap_or("the model call failed")
            .to_string()
    });
    acc.last_text = text;
    let u = &msg["usage"];
    if u.is_object() {
        let n = |k: &str| u[k].as_u64().unwrap_or(0);
        let usage = Usage {
            input_tokens: n("input"),
            output_tokens: n("output"),
            cache_read_tokens: n("cacheRead"),
            cache_creation_tokens: n("cacheWrite"),
            ..Usage::default()
        };
        acc.turns += 1;
        acc.usage.input_tokens += usage.input_tokens;
        acc.usage.output_tokens += usage.output_tokens;
        acc.usage.cache_read_tokens += usage.cache_read_tokens;
        acc.usage.cache_creation_tokens += usage.cache_creation_tokens;
        acc.cost += u["cost"]["total"].as_f64().unwrap_or(0.0);
        events.push(Event::Usage(usage));
    }
    events
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_npm_shim_is_run_as_its_node_script() {
        let shim = "@ECHO off\r\nGOTO start\r\n:start\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n)\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@earendil-works\\pi-coding-agent\\dist\\bundle\\cli.js\" %*\r\n";
        assert_eq!(
            npm_shim_script(shim).as_deref(),
            Some("node_modules\\@earendil-works\\pi-coding-agent\\dist\\bundle\\cli.js")
        );
        assert_eq!(npm_shim_script("@echo off\r\nfoo.exe %*"), None);
    }

    use super::*;

    fn spec() -> crate::backend::CallSpec {
        crate::backend::CallSpec {
            ws: crate::workspace::Workspace::at("/w"),
            backend: "qwen4".into(),
            model: "qwen4-35b".into(),
            family: None,
            system_prompt: "SYS".into(),
            tools: vec!["Read".into()],
            allow: vec![],
            deny: vec![],
            permission_mode: String::new(),
            mcp_config: None,
            enabled_mcp: vec![],
            agents: vec![],
            resume: None,
            resume_at: None,
            fork_session: false,
            session_id: None,
            meta: Default::default(),
            ext: crate::ext::Extensions::none(),
            hook_exe: None,
            repin_exe: None,
            claude: Default::default(),
            sandbox: None,
            compaction: Default::default(),
            compaction_over: None,
            guard: Default::default(),
            hide: vec![],
            // No level chosen: the entry's own thinking.
            effort: String::new(),
        }
    }

    #[test]
    fn pi_gets_the_model_and_its_thinking_level_but_never_an_effort_flag() {
        let mut entry = crate::config::ModelEntry {
            backend: "pi".into(),
            base_url: "http://127.0.0.1:1/v1".into(),
            ..Default::default()
        };
        entry.thinking = "high".into();
        let pi = PiCli::new("qwen4", &entry, &Default::default());
        let spec = spec();
        let a = pi.args(&spec);
        let at = |a: &[String], f: &str| {
            a.iter()
                .position(|x| x == f)
                .unwrap_or_else(|| panic!("{f}"))
        };
        assert_eq!(a[at(&a, "--model") + 1], "qwen4-35b");
        assert_eq!(a[at(&a, "--thinking") + 1], "high");
        // A level chosen in the chat's picker is pi's thinking level, only ever as --thinking.
        let mut chosen = spec.clone();
        chosen.effort = "minimal".into();
        let a = pi.args(&chosen);
        assert_eq!(a[at(&a, "--thinking") + 1], "minimal");
        chosen.effort = "off".into();
        let a = pi.args(&chosen);
        assert_eq!(a[at(&a, "--thinking") + 1], "off");
        // A word pi does not take leaves the entry's own level.
        chosen.effort = "loud".into();
        let a = pi.args(&chosen);
        assert_eq!(a[at(&a, "--thinking") + 1], "high");
        assert!(!a.iter().any(|x| x == "--effort"), "{a:?}");
        // A server that only switches thinking on or off: the two levels the pickers show are
        // the two sent, and any other level is on.
        entry.thinking_format = "qwen-chat-template".into();
        let onoff = PiCli::new("qwen4", &entry, &Default::default());
        let shown = crate::settings::effort_levels(
            &serde_json::json!({"models": {"qwen4": {"backend": "pi", "base_url": "http://127.0.0.1:1/v1", "thinking_format": "qwen-chat-template"}}}),
            "qwen4",
        );
        assert_eq!(shown, ["off", "high"]);
        assert_eq!(onoff.levels().levels, shown);
        for (level, sent) in [
            ("off", "off"),
            ("high", "high"),
            ("low", "high"),
            ("max", "high"),
        ] {
            chosen.effort = level.into();
            let a = onoff.args(&chosen);
            assert_eq!(a[at(&a, "--thinking") + 1], sent, "{level}");
        }
    }

    fn effort_entry(base_url: &str) -> crate::config::ModelEntry {
        crate::config::ModelEntry {
            backend: "pi".into(),
            base_url: base_url.into(),
            model: "qwen4-35b".into(),
            thinking_format: "qwen-effort".into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_qwen_effort_model_has_four_levels_and_pi_is_told_to_send_them() {
        let entry = effort_entry("http://127.0.0.1:1/v1");
        let pi = PiCli::new("qwen4", &entry, &Default::default());
        let lv = pi.levels();
        assert_eq!(lv.levels, ["off", "low", "high", "xhigh"]);
        assert!(!lv.on_off);
        let dir = tempfile::tempdir().unwrap();
        let mut sp = spec();
        sp.ws = crate::workspace::Workspace::at(dir.path());
        let at = |a: &[String]| a.iter().position(|x| x == "--thinking").unwrap();
        // No level chosen and none set on the entry: High.
        let a = pi.args(&sp);
        assert_eq!(a[at(&a) + 1], "high");
        for (chosen, sent) in [
            ("off", "off"),
            ("low", "low"),
            ("xhigh", "xhigh"),
            ("max", "xhigh"),
        ] {
            sp.effort = chosen.into();
            let a = pi.args(&sp);
            assert_eq!(a[at(&a) + 1], sent, "{chosen}");
        }
        let agent = pi.agent_dir(&sp).unwrap();
        let file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(agent.join("models.json")).unwrap())
                .unwrap();
        let m = &file["providers"][PROVIDER]["models"][0];
        assert_eq!(m["compat"]["thinkingFormat"], "chat-template");
        assert_eq!(
            m["compat"]["chatTemplateKwargs"]["reasoning_effort"]["$var"],
            "thinking.effort"
        );
        assert_eq!(m["compat"]["chatTemplateKwargs"]["preserve_thinking"], true);
        assert_eq!(m["thinkingLevelMap"]["xhigh"], "xhigh");
        assert_eq!(m["thinkingLevelMap"]["off"], "none");
        // The older on/off format is written as it always was.
        let mut old = effort_entry("http://127.0.0.1:1/v1");
        old.thinking_format = "qwen-chat-template".into();
        let pi = PiCli::new("qwen3", &old, &Default::default());
        let agent = pi.agent_dir(&sp).unwrap();
        let file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(agent.join("models.json")).unwrap())
                .unwrap();
        let m = &file["providers"][PROVIDER]["models"][0];
        assert_eq!(
            m["compat"],
            serde_json::json!({"thinkingFormat": "qwen-chat-template"})
        );
        assert!(m.get("thinkingLevelMap").is_none());
    }

    /// The request pi really sends: a stub server keeps the body of the first request. Skipped
    /// where no `pi` is installed.
    #[test]
    fn pi_sends_the_chosen_level_as_reasoning_effort() {
        use std::io::{Read, Write};
        let have_pi = std::process::Command::new(binary())
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !have_pi {
            eprintln!("skipped: no pi binary");
            return;
        }
        for (chosen, expect) in [("low", "low"), ("xhigh", "xhigh"), ("off", "none")] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let (tx, rx) = std::sync::mpsc::channel::<String>();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut st) = stream else { return };
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 8192];
                    loop {
                        let n = st.read(&mut chunk).unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&buf).to_string();
                        if let Some(at) = text.find("\r\n\r\n") {
                            let len = text[..at]
                                .to_lowercase()
                                .lines()
                                .find_map(|l| {
                                    l.strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                                })
                                .unwrap_or(0);
                            if buf.len() >= at + 4 + len {
                                let body = text[at + 4..].to_string();
                                if body.contains("reasoning_effort") || body.contains("messages") {
                                    let _ = tx.send(body);
                                }
                                break;
                            }
                        }
                    }
                    let _ = st.write_all(b"HTTP/1.1 400 Bad Request\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}");
                }
            });
            let dir = tempfile::tempdir().unwrap();
            let entry = effort_entry(&format!("http://127.0.0.1:{port}/v1"));
            let pi = PiCli::new("qwen4", &entry, &Default::default());
            let mut sp = spec();
            sp.ws = crate::workspace::Workspace::at(dir.path());
            sp.effort = chosen.into();
            let agent = pi.agent_dir(&sp).unwrap();
            let sessions = dir.path().join("sessions");
            let mut child = std::process::Command::new(binary())
                .args(pi.args_in(&sp, &sessions))
                .arg("hello")
                .env("PI_CODING_AGENT_DIR", &agent)
                .env("HOME", dir.path())
                .current_dir(dir.path())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let body = rx.recv_timeout(std::time::Duration::from_secs(60));
            let _ = child.kill();
            let _ = child.wait();
            let body = body.unwrap_or_else(|_| panic!("no request for {chosen}"));
            let v: serde_json::Value = serde_json::from_str(&body).unwrap();
            let got = v["reasoning_effort"]
                .as_str()
                .or_else(|| v["chat_template_kwargs"]["reasoning_effort"].as_str());
            assert_eq!(got, Some(expect), "{chosen}: {body}");
        }
    }

    #[test]
    fn pi_continues_the_session_file_of_the_id_it_reported() {
        let entry = crate::config::ModelEntry {
            backend: "pi".into(),
            base_url: "http://127.0.0.1:1/v1".into(),
            ..Default::default()
        };
        let pi = PiCli::new("qwen4", &entry, &Default::default());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("2026-12-15T10-00-00-000Z_s1.jsonl");
        std::fs::write(&file, "").unwrap();
        let mut spec = spec();
        let flag = |a: &[String], f: &str| a.iter().position(|x| x == f).map(|i| a[i + 1].clone());
        // A new conversation: kept in the folder, no session named.
        let a = pi.args_in(&spec, dir.path());
        assert_eq!(
            flag(&a, "--session-dir"),
            Some(dir.path().display().to_string())
        );
        assert_eq!(flag(&a, "--session"), None);
        assert!(!a.iter().any(|x| x == "--no-session"), "{a:?}");
        // The next turn names the session's file (an id alone could make pi ask on stdin).
        spec.resume = Some("s1".into());
        let a = pi.args_in(&spec, dir.path());
        assert_eq!(flag(&a, "--session"), Some(file.display().to_string()));
        // A call that must leave it as it was forks it.
        spec.fork_session = true;
        let a = pi.args_in(&spec, dir.path());
        assert_eq!(flag(&a, "--fork"), Some(file.display().to_string()));
        assert_eq!(flag(&a, "--session"), None);
        // A session that is gone: a new one.
        spec.fork_session = false;
        spec.resume = Some("gone".into());
        let a = pi.args_in(&spec, dir.path());
        assert_eq!(flag(&a, "--session"), None);
    }

    fn run(lines: &[&str]) -> Vec<Event> {
        lines.iter().flat_map(|l| parse_line(l)).collect()
    }

    #[test]
    fn a_pi_run_becomes_the_same_events_a_claude_run_has() {
        let events = run(&[
            r#"{"type":"session","id":"s1","cwd":"/w"}"#,
            r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"on it"},{"type":"toolCall","id":"c1","name":"edit","arguments":{"path":"a"}}],"usage":{"input":10,"output":4,"cacheRead":2,"cacheWrite":0,"cost":{"total":0.5}},"stopReason":"toolUse"}}"#,
            r#"{"type":"tool_execution_end","toolCallId":"c1","toolName":"edit","result":{"content":[{"type":"text","text":"ok"}]},"isError":false}"#,
            r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"SIGNAL: done"}],"usage":{"input":12,"output":3},"stopReason":"stop"}}"#,
            r#"{"type":"agent_settled","aborted":false}"#,
        ]);
        assert!(matches!(&events[0], Event::Init { session_id, .. } if session_id == "s1"));
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::ToolUse { name, .. } if name == "Edit")));
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::ToolResult { id, .. } if id == "c1")));
        let Some(Event::Done(d)) = events.last() else {
            panic!("{events:?}")
        };
        assert_eq!(
            (d.num_turns, d.usage.input_tokens, d.usage.output_tokens),
            (2, 22, 7)
        );
        assert_eq!(d.usage.cache_read_tokens, 2);
        assert!(!d.is_error);
        assert_eq!(d.result, "SIGNAL: done");
        assert!((d.cost_usd - 0.5).abs() < 1e-9);
    }

    #[test]
    fn pi_thinking_comes_live_and_whole() {
        let events = run(&[
            r#"{"type":"session","id":"s3"}"#,
            r#"{"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","contentIndex":0,"delta":"Let me"}}"#,
            r#"{"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","contentIndex":0,"delta":""}}"#,
            r#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":1,"delta":"po"}}"#,
            r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"thinking","thinking":"Let me answer."},{"type":"text","text":"pong"}],"usage":{"input":1,"output":1},"stopReason":"stop"}}"#,
        ]);
        let kinds: Vec<&Event> = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Event::ThinkingDelta { .. } | Event::Thinking { .. } | Event::Text { .. }
                )
            })
            .collect();
        assert_eq!(
            kinds,
            [
                &Event::ThinkingDelta {
                    text: "Let me".into()
                },
                &Event::Thinking {
                    text: "Let me answer.".into()
                },
                &Event::Text {
                    text: "pong".into()
                }
            ]
        );
    }

    #[test]
    fn a_run_whose_last_message_failed_is_an_error_with_the_servers_words() {
        let events = run(&[
            r#"{"type":"session","id":"s2"}"#,
            r#"{"type":"message_end","message":{"role":"assistant","content":[],"usage":{"input":0,"output":0},"stopReason":"error","errorMessage":"Connection error."}}"#,
            r#"{"type":"agent_settled","aborted":false}"#,
        ]);
        let Some(Event::Done(d)) = events.last() else {
            panic!()
        };
        assert!(d.is_error);
        assert_eq!(d.result, "Connection error.");
    }

    #[test]
    fn partial_text_does_not_hide_a_failed_request() {
        let events = run(&[
            r#"{"type":"session","id":"s3"}"#,
            r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Partway through"}],"stopReason":"error","errorMessage":"Connection error."}}"#,
            r#"{"type":"agent_settled","aborted":false}"#,
        ]);
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::Text { text } if text == "Partway through")));
        let Some(Event::Done(d)) = events.last() else {
            panic!()
        };
        assert!(d.is_error);
        assert_eq!(d.result, "Connection error.");
    }

    /// Recorded from pi 1.6.0: a closed port, then a server answering 429.
    #[test]
    fn a_server_pi_cannot_reach_or_that_says_429_is_unavailable() {
        let failed = |msg: &str| {
            let end = format!(
                r#"{{"type":"message_end","message":{{"role":"assistant","content":[],"usage":{{"input":0,"output":0}},"stopReason":"error","errorMessage":{}}}}}"#,
                serde_json::to_string(msg).unwrap()
            );
            run(&[
                r#"{"type":"session","id":"s4"}"#,
                &end,
                r#"{"type":"agent_settled","aborted":false}"#,
            ])
        };
        let reason = |ev: &[Event]| {
            ev.iter().find_map(|e| match e {
                Event::Unavailable { reason, .. } => Some(reason.clone()),
                _ => None,
            })
        };
        assert_eq!(
            reason(&failed("Connection error.: bad port")).as_deref(),
            Some("unreachable")
        );
        assert_eq!(
            reason(&failed(
                r#"429: {"message":"busy","type":"rate_limit_error","code":429}"#
            ))
            .as_deref(),
            Some("usage_limit")
        );
        assert_eq!(
            reason(&failed("503: loading")).as_deref(),
            Some("unreachable")
        );
        assert_eq!(reason(&failed("400: bad request")), None);
        assert_eq!(
            reason(&failed("the model ran out of rate limit words")),
            None
        );
        assert!(matches!(failed("Connection error.").last(), Some(Event::Done(d)) if d.is_error));
    }

    #[test]
    fn pi_gets_its_own_names_for_the_tools_the_call_has() {
        let t = |v: &[&str]| PiCli::tools(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(
            t(&["Read", "Edit", "Write", "Bash", "Agent"]),
            ["read", "edit", "write", "bash"]
        );
        assert!(t(&[]).is_empty());
    }
}
