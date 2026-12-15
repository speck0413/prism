//! Google Antigravity's CLI (`agy`) as a backend: `agy --print` with stream-json in and out, run
//! headless in the task's workspace inside the agent sandbox (agy has no Claude Code hooks, so the
//! sandbox is what keeps its writes in the workspace, as with pi). The only module that knows
//! agy's flags and its stream; what comes out is the same normalized [`Event`]s the other
//! backends produce. A usage limit is read from agy's structured `AGY_ERROR: {json}` line on
//! stderr (see docs/BACKENDS.md), never from its prose.

use crate::backend::{Backend, CallSpec, Capabilities, Runtime, TurnHandle, TurnRequest};
use crate::config::{ModelEntry, SandboxConfig};
use crate::engine::{self, Price, ProcessSpec};
use crate::sandbox::AgentSandbox;
use crate::stream::{Done, Event, Usage};
use anyhow::Result;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::path::PathBuf;

/// The model setting that names Antigravity when `prism.toml` has no `[models.agy]`.
pub const NAME: &str = "agy";
/// The harness's name for people.
pub const LABEL: &str = "Antigravity";
/// The model the built-in `agy` entry runs (agy's own ids, as `agy models` lists them).
pub const DEFAULT_MODEL: &str = "gemini-4-neon-medium";
/// Environment variable that overrides the `agy` binary (tests point it at a fake).
pub const BIN_ENV: &str = "PRISM_AGY_BIN";

/// The `agy` binary to run: `$PRISM_AGY_BIN`, `agy` on PATH, else `~/.local/bin/agy` (where its
/// installer puts it, which a desktop app's PATH may lack).
pub fn binary() -> String {
    if let Ok(b) = std::env::var(BIN_ENV) {
        return b;
    }
    let exts: &[&str] = if cfg!(windows) { &["exe", "cmd"] } else { &[] };
    if crate::shell::find_on_path("agy", exts).is_some() {
        return "agy".into();
    }
    crate::rpc::home_dir()
        .map(|h| h.join(".local").join("bin").join("agy"))
        .filter(|p| p.is_file())
        .map_or_else(|| "agy".into(), |p| p.display().to_string())
}

/// Whether `agy` can be run here.
pub fn installed() -> bool {
    let b = binary();
    std::path::Path::new(&b).is_file()
        || crate::shell::find_on_path(&b, if cfg!(windows) { &["exe", "cmd"] } else { &[] })
            .is_some()
}

/// The model ids `agy models` lists (empty when agy cannot be run).
pub fn models() -> Vec<String> {
    let Ok(out) = crate::childenv::command(binary()).arg("models").output() else {
        return Vec::new();
    };
    parse_models(&String::from_utf8_lossy(&out.stdout))
}

pub(crate) fn parse_models(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| l.split('\t').next())
        .map(str::trim)
        .filter(|id| !id.is_empty() && !id.contains(' '))
        .map(String::from)
        .collect()
}

/// `[models.<name>] backend = "agy"` (or the built-in `agy`).
pub struct AgyCli {
    name: String,
    binary: String,
    entry: ModelEntry,
    sandbox: SandboxConfig,
}

impl AgyCli {
    pub fn new(name: &str, entry: &ModelEntry, sandbox: &SandboxConfig) -> Self {
        Self {
            name: name.to_string(),
            binary: binary(),
            entry: entry.clone(),
            sandbox: sandbox.clone(),
        }
    }

    /// The arguments of `agy` (the message is sent on stdin as one stream-json line).
    fn args(&self, spec: &CallSpec) -> Vec<String> {
        let s = |v: &str| v.to_string();
        let mut a = vec![
            s("--output-format"),
            s("stream-json"),
            s("--input-format"),
            s("stream-json"),
            s("--disable-slash-commands"),
            s("--model"),
            spec.model.clone(),
        ];
        if spec.meta.read_only {
            // Ask mode: agy's own plan mode, and no permission-skipping flag; the sandbox also
            // holds the project read-only.
            a.extend([s("--mode"), s("plan")]);
        } else {
            // Print mode must never stop to ask; the sandbox is what bounds it.
            a.push(s("--dangerously-skip-permissions"));
        }
        if let Some(id) = &spec.resume {
            a.extend([s("--conversation"), id.clone()]);
        }
        // `-p` with an empty value: the message comes on stdin.
        a.push(s("-p="));
        a
    }

    /// The one stream-json line agy reads: the system prompt rides in front of the first message
    /// of a conversation (agy has no flag for it), marked as Prism's instructions so the model
    /// does not take it for the person's words.
    fn input(spec: &CallSpec, prompt: &str) -> String {
        let text = if spec.resume.is_none() && !spec.system_prompt.trim().is_empty() {
            let marked = crate::templates::text(
                Some(&spec.ws),
                "instructions",
                &[("instructions", spec.system_prompt.trim())],
            );
            format!("{}\n\n{prompt}", marked.trim())
        } else {
            prompt.to_string()
        };
        let line = json!({"event": "user", "message": {"role": "user", "content": text}});
        format!("{line}\n")
    }

    /// The folders agy keeps its own state in, which the sandbox must let it write: the entry's
    /// `profile`, else `~/.gemini`.
    fn profile_dirs(&self) -> Vec<PathBuf> {
        let dir = if self.entry.profile.is_empty() {
            crate::rpc::home_dir().map(|h| h.join(".gemini"))
        } else {
            Some(PathBuf::from(&self.entry.profile))
        };
        dir.into_iter().filter(|d| d.is_dir()).collect()
    }

    fn version(&self) -> Option<String> {
        let out = crate::childenv::command(&self.binary)
            .arg("--version")
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

impl Backend for AgyCli {
    fn name(&self) -> &str {
        &self.name
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            resume: true,
            cost: self.entry.price_in > 0.0 || self.entry.price_out > 0.0,
            ..Capabilities::default()
        }
    }

    fn start_turn(&self, req: &TurnRequest) -> Result<TurnHandle> {
        crate::discovery::check("agy", &self.entry.provider, &req.spec.model)?;
        let spec = &req.spec;
        let shims = crate::shim::install(&spec.ws, &spec.deny);
        let call_tmp = std::sync::Arc::new(crate::tmp::CallTmp::new(&spec.ws));
        let mut writable = self.profile_dirs();
        writable.push(call_tmp.dir().to_path_buf());
        let mut sandbox = AgentSandbox::resolve(&self.sandbox, &spec.ws, &spec.hide, &writable)
            .map_err(anyhow::Error::new)?;
        if spec.meta.read_only {
            // Read-only call (a chat's Ask mode): the project itself is read-only; the call's
            // scratch folder stays writable (mounted again on top).
            sandbox.rules.read_only.push(sandbox.rules.root.clone());
        }
        let (binary, argv) = sandbox.wrap(&self.binary, &self.args(spec));
        let mut env = vec![(
            "TMPDIR".to_string(),
            call_tmp.env_path().display().to_string(),
        )];
        if let Some(dir) = shims {
            env.push(("PATH".into(), crate::shim::path_with(&dir)));
        }
        engine::spawn_turn(ProcessSpec {
            stdin: Some(Self::input(
                spec,
                &crate::attachments::for_cli(
                    &spec.ws,
                    &req.prompt,
                    crate::attachments::Pictures::Blind,
                ),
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
            stderr_events: Some(parse_stderr),
            guard: spec.guard.clone(),
            window: None,
            tmp: Some(call_tmp),
            price: Some(Price {
                input: self.entry.price_in,
                output: self.entry.price_out,
            }),
        })
    }

    fn runtime(&self) -> Option<Runtime> {
        Some(Runtime {
            label: "agy".into(),
            version: self.version()?,
        })
    }

    fn transcript_parser(&self) -> Option<crate::backend::TranscriptParser> {
        Some(parse_line)
    }

    fn doctor(&self, req: &TurnRequest) -> Vec<String> {
        vec![
            format!(
                "agy: {} ({})",
                self.binary,
                self.version().unwrap_or_else(|| "not runnable".into())
            ),
            format!("argv: {}", self.args(&req.spec).join(" ")),
            "agy runs inside the agent sandbox; the files the prism keeps in .prism/ are read-only to it".into(),
        ]
    }
}

/// What the stream so far adds up to; one process, one reader thread, so one of these per call.
#[derive(Default)]
struct Acc {
    session_id: String,
    /// The answer being written, per step.
    text: String,
    /// Steps whose tool call was already reported.
    tools: Vec<u64>,
    turns: u64,
    /// The usage of this call's model requests: agy's result reports the whole conversation's.
    usage: Usage,
}

thread_local! {
    static ACC: RefCell<Acc> = RefCell::new(Acc::default());
}

fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

/// agy's tool names as the prism (and Claude) know them.
fn tool_name(agy: &str) -> String {
    match agy {
        "read_file" | "view_file" => "Read",
        "write_to_file" => "Write",
        "replace_file_content" | "multi_replace_file_content" | "sed_file" | "edit_file" => "Edit",
        "notebook_edit" => "NotebookEdit",
        "run_command" => "Bash",
        "grep_search" => "Grep",
        "find_by_name" => "Glob",
        "list_dir" => "LS",
        "search_web" => "WebSearch",
        "read_url_content" => "WebFetch",
        other => return other.to_string(),
    }
    .to_string()
}

/// agy's tool parameters, with the file path also under `file_path` (what the chat's activity
/// and the topics read).
fn tool_input(params: &Value) -> Value {
    let mut input = params.clone();
    if let Some(o) = input.as_object_mut() {
        let path = ["AbsolutePath", "TargetFile", "Path", "File", "path"]
            .iter()
            .find_map(|k| o.get(*k).and_then(Value::as_str).map(String::from));
        if let Some(p) = path {
            o.entry("file_path").or_insert(Value::String(p));
        }
        if let Some(c) = o
            .get("CommandLine")
            .and_then(Value::as_str)
            .map(String::from)
        {
            o.entry("command").or_insert(Value::String(c));
        }
    }
    input
}

fn usage_of(u: &Value) -> Usage {
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    Usage {
        input_tokens: n("input_tokens"),
        // agy's output count already holds its thinking tokens.
        output_tokens: n("output_tokens"),
        cache_read_tokens: n("cache_read_tokens"),
        cache_creation_tokens: 0,
        ..Usage::default()
    }
}

/// Parse one line of `agy --output-format stream-json`; unknown lines yield no events.
pub fn parse_line(line: &str) -> Vec<Event> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    ACC.with(|acc| {
        let mut acc = acc.borrow_mut();
        match v["event"].as_str() {
            Some("init") => {
                *acc = Acc {
                    session_id: str_of(&v["conversation_id"]),
                    ..Acc::default()
                };
                vec![Event::Init {
                    session_id: acc.session_id.clone(),
                    model: String::new(),
                    tools: Vec::new(),
                    mcp_servers: Vec::new(),
                }]
            }
            Some("step_update") => step(&v["step_update"], &mut acc),
            Some("result") => {
                let r = &v["result"];
                let ok = r["status"] == "SUCCESS";
                let mut out = Vec::new();
                if !ok {
                    // The error may carry agy's structured status (a usage limit).
                    out.extend(unavailable_in(&str_of(&r["error"])));
                }
                let id = str_of(&r["conversation_id"]);
                out.push(Event::Done(Done {
                    session_id: if id.is_empty() {
                        acc.session_id.clone()
                    } else {
                        id
                    },
                    is_error: !ok,
                    // After `--conversation` the result's counts, time and usage are the whole
                    // conversation's: the turn's own are what this call's steps reported (its
                    // time is measured by the engine).
                    num_turns: acc.turns,
                    usage: acc.usage,
                    result: if ok {
                        str_of(&r["response"]).trim_end().to_string()
                    } else {
                        str_of(&r["error"])
                    },
                    ..Done::default()
                }));
                out
            }
            _ => Vec::new(),
        }
    })
}

/// One `step_update`: the answer while it is written and whole, tool calls and their results,
/// and each model request's usage.
fn step(s: &Value, acc: &mut Acc) -> Vec<Event> {
    if acc.session_id.is_empty() {
        acc.session_id = str_of(&s["conversation_id"]);
    }
    let done = s["state"] == "DONE";
    let index = s["step_index"].as_u64().unwrap_or(0);
    let mut out = Vec::new();
    match s["step_type"].as_str() {
        Some("agent_response") => {
            if let Some(d) = s["text_delta"].as_str().filter(|d| !d.is_empty()) {
                acc.text.push_str(d);
                if !d.trim().is_empty() || !acc.text.trim().is_empty() {
                    out.push(Event::TextDelta {
                        text: d.to_string(),
                    });
                }
            }
            if done {
                let text = std::mem::take(&mut acc.text);
                let text = text.trim_end();
                if !text.is_empty() {
                    out.push(Event::Text {
                        text: text.to_string(),
                    });
                }
                if s["usage"].is_object() {
                    acc.turns += 1;
                    let u = usage_of(&s["usage"]);
                    acc.usage.input_tokens += u.input_tokens;
                    acc.usage.output_tokens += u.output_tokens;
                    acc.usage.cache_read_tokens += u.cache_read_tokens;
                    out.push(Event::Usage(u));
                }
            }
        }
        Some("tool") => {
            let info = &s["tool_info"];
            let id = format!("s{index}");
            if !acc.tools.contains(&index) {
                acc.tools.push(index);
                out.push(Event::ToolUse {
                    id: id.clone(),
                    name: tool_name(
                        info["name"]
                            .as_str()
                            .or(s["tool_name"].as_str())
                            .unwrap_or_default(),
                    ),
                    input: tool_input(&info["parameters"]),
                });
            }
            let state = s["state"].as_str().unwrap_or_default();
            if state != "ACTIVE" && !state.is_empty() {
                let text = match &info["output"] {
                    Value::String(t) => t.clone(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                };
                out.push(Event::ToolResult {
                    id,
                    is_error: !done,
                    preview: text
                        .chars()
                        .take(crate::claude::parse::PREVIEW_CHARS)
                        .collect(),
                    chars: text.chars().count(),
                });
            }
        }
        _ => {}
    }
    out
}

/// agy's structured error line on stderr: `AGY_ERROR: {"status":..,"error_code":..}`; a usage
/// limit (`RESOURCE_EXHAUSTED` or 429) or an unreachable service (`UNAVAILABLE` or 503) becomes
/// an [`Event::Unavailable`]. The reset comes from agy's `Resets in <Go duration>` line, only when
/// it is that machine format; other reset words are kept as given.
pub fn parse_stderr(stderr: &str) -> Vec<Event> {
    unavailable_in(stderr).into_iter().collect()
}

fn unavailable_in(text: &str) -> Option<Event> {
    let detail = text.lines().find_map(|l| {
        let json = l.trim().strip_prefix("AGY_ERROR:")?.trim();
        serde_json::from_str::<Value>(json).ok()
    })?;
    let status = detail["status"].as_str().unwrap_or_default();
    let code = detail["error_code"].as_u64().unwrap_or(0);
    let reason = match (status, code) {
        ("RESOURCE_EXHAUSTED", _) | (_, 429) => crate::fallback::USAGE_LIMIT,
        ("UNAVAILABLE", _) | (_, 503) => crate::fallback::UNREACHABLE,
        _ => return None,
    };
    let reset_line = text
        .lines()
        .map(str::trim)
        .find(|l| l.to_ascii_lowercase().contains("resets"));
    let secs = reset_line.and_then(|l| {
        let i = l.find("Resets in ")?;
        go_duration(l[i + "Resets in ".len()..].split_whitespace().next()?)
    });
    Some(Event::Unavailable {
        reason: reason.into(),
        resets_at: secs.map(|s| crate::detached::now() + s),
        resets: if secs.is_some() {
            String::new()
        } else {
            reset_line.unwrap_or_default().to_string()
        },
        detail: detail.to_string(),
    })
}

/// Seconds of a Go duration such as `79h51m36s` or `2m5.5s` (`None` for anything else).
pub fn go_duration(s: &str) -> Option<u64> {
    let s = s.trim_end_matches(['.', ',', ')']);
    if s.is_empty() {
        return None;
    }
    let (mut total, mut num) = (0.0f64, String::new());
    for c in s.chars() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
            continue;
        }
        let n: f64 = num.parse().ok()?;
        num.clear();
        total += n * match c {
            'h' => 3600.0,
            'm' => 60.0,
            's' => 1.0,
            _ => return None,
        };
    }
    num.is_empty().then_some(total.round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(lines: &[&str]) -> Vec<Event> {
        lines.iter().flat_map(|l| parse_line(l)).collect()
    }

    /// Recorded from agy 1.5.28 (`Read a.txt and tell me its content in one word`).
    #[test]
    fn an_agy_run_becomes_the_same_events_a_claude_run_has() {
        let events = run(&[
            r#"{"event":"init","conversation_id":"c1","init":{"cwd":"/w","tools":["read_file"],"permission_mode":"always-proceed"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c1","step_index":0,"state":"DONE","step_type":"user_input"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c1","step_index":1,"state":"DONE","step_type":"agent_response","duration_seconds":3.0,"usage":{"input_tokens":9152,"output_tokens":82,"thinking_tokens":48,"cache_read_tokens":0,"total_tokens":9234}}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c1","step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/w/a.txt"}}}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c1","step_index":2,"state":"DONE","step_type":"tool","tool_name":"read_file","duration_seconds":0.5,"tool_info":{"name":"read_file","parameters":{"Path":"/w/a.txt"},"output":"1 lines, 6 bytes"}}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c1","step_index":3,"state":"ACTIVE","step_type":"agent_response","text_delta":"hello"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c1","step_index":3,"state":"DONE","step_type":"agent_response","text_delta":"\n","duration_seconds":4.0,"usage":{"input_tokens":2318,"output_tokens":34,"thinking_tokens":32,"cache_read_tokens":6949,"total_tokens":2352}}}"#,
            r#"{"event":"result","result":{"conversation_id":"c1","status":"SUCCESS","response":"hello\n","duration_seconds":7.16,"num_turns":1,"usage":{"input_tokens":11470,"output_tokens":116,"thinking_tokens":80,"cache_read_tokens":6949,"total_tokens":11586}}}"#,
        ]);
        assert!(matches!(&events[0], Event::Init { session_id, .. } if session_id == "c1"));
        let tool = events
            .iter()
            .find_map(|e| match e {
                Event::ToolUse { name, input, .. } => Some((name.clone(), input.clone())),
                _ => None,
            })
            .unwrap();
        assert_eq!(tool.0, "Read");
        assert_eq!(tool.1["file_path"], "/w/a.txt");
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::ToolUse { .. }))
                .count(),
            1
        );
        assert!(events.iter().any(
            |e| matches!(e, Event::ToolResult { id, is_error: false, preview, .. } if id == "s2" && preview == "1 lines, 6 bytes")
        ));
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::Text { text } if text == "hello")));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Usage(_)))
                .count(),
            2
        );
        let Some(Event::Done(d)) = events.last() else {
            panic!("{events:?}")
        };
        assert_eq!(d.session_id, "c1");
        assert!(!d.is_error);
        assert_eq!(d.result, "hello");
        assert_eq!(
            (
                d.usage.input_tokens,
                d.usage.output_tokens,
                d.usage.cache_read_tokens
            ),
            (11470, 116, 6949)
        );
        // The time is measured by the engine (agy's is the conversation's after a resume).
        assert_eq!((d.duration_ms, d.num_turns), (0, 2));
    }

    /// A resumed conversation (agy 1.5.31, `--conversation`): the result reports the whole
    /// conversation's tokens, time and turns; the turn keeps only its own steps' usage.
    #[test]
    fn a_resumed_turn_counts_only_its_own_requests() {
        let events = run(&[
            r#"{"event":"init","conversation_id":"c2","init":{"model":"gemini-4-neon-medium","cwd":"/w","tools":[]}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c2","step_index":9,"state":"DONE","step_type":"user_input"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c2","step_index":10,"state":"DONE","step_type":"agent_response","text_delta":"hi","duration_seconds":2.2,"usage":{"input_tokens":301,"output_tokens":5,"thinking_tokens":0,"cache_read_tokens":9100,"total_tokens":306}}}"#,
            r#"{"event":"result","result":{"conversation_id":"c2","status":"SUCCESS","response":"hi\n","duration_seconds":25.5,"num_turns":3,"usage":{"input_tokens":16910,"output_tokens":402,"thinking_tokens":90,"cache_read_tokens":30123,"total_tokens":17312}}}"#,
        ]);
        let Some(Event::Done(d)) = events.last() else {
            panic!("{events:?}")
        };
        assert_eq!(
            (
                d.usage.input_tokens,
                d.usage.output_tokens,
                d.usage.cache_read_tokens,
                d.num_turns,
                d.duration_ms
            ),
            (301, 5, 9100, 1, 0)
        );
    }

    /// agy 1.5.31's own edit tool names only the file (no old or new text).
    #[test]
    fn agys_edit_file_is_an_edit_of_its_path() {
        let events = run(&[
            r#"{"event":"init","conversation_id":"c3","init":{"cwd":"/w","tools":[]}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c3","step_index":4,"state":"ACTIVE","step_type":"tool","tool_name":"edit_file","tool_info":{"name":"edit_file","parameters":{"Path":"/w/edit.txt"}}}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c3","step_index":4,"state":"DONE","step_type":"tool","tool_name":"edit_file","duration_seconds":0.39,"tool_info":{"name":"edit_file","parameters":{"Path":"/w/edit.txt"}}}}"#,
        ]);
        let Some(Event::ToolUse { id, name, input }) = events.get(1) else {
            panic!("{events:?}")
        };
        assert_eq!((id.as_str(), name.as_str()), ("s4", "Edit"));
        assert_eq!(
            crate::topics::changed_path(name, input).as_deref(),
            Some("/w/edit.txt")
        );
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::ToolResult { id, is_error: false, .. } if id == "s4")));
    }

    #[test]
    fn a_failed_result_is_an_error_with_agys_words() {
        let events = run(&[
            r#"{"event":"result","result":{"conversation_id":"","status":"ERROR","response":"","error":"invalid model selection","num_turns":0,"usage":{},"finished_reason":"error"}}"#,
        ]);
        let Some(Event::Done(d)) = events.last() else {
            panic!()
        };
        assert!(d.is_error);
        assert_eq!(d.result, "invalid model selection");
        assert!(!events
            .iter()
            .any(|e| matches!(e, Event::Unavailable { .. })));
    }

    /// The owner's real exhaustion (exit 3), as captured on 2026-11-30.
    #[test]
    fn agys_usage_limit_on_stderr_is_unavailable_with_its_reset() {
        let stderr = "AGY_ERROR: {\"status\":\"RESOURCE_EXHAUSTED\",\"error_code\":429,\"retryable\":true}\nYou have exhausted your quota. Resets in 79h51m36s.\n";
        let before = crate::detached::now();
        let ev = parse_stderr(stderr);
        let [Event::Unavailable {
            reason,
            resets_at,
            resets,
            detail,
        }] = ev.as_slice()
        else {
            panic!("{ev:?}")
        };
        assert_eq!(reason, "usage_limit");
        let at = resets_at.unwrap();
        let secs = 79 * 3600 + 51 * 60 + 36;
        assert!(at >= before + secs && at <= crate::detached::now() + secs);
        assert!(resets.is_empty());
        assert!(detail.contains("RESOURCE_EXHAUSTED"));
    }

    #[test]
    fn reset_words_that_are_not_a_go_duration_stay_as_given() {
        let ev = parse_stderr(
            "AGY_ERROR: {\"status\":\"RESOURCE_EXHAUSTED\",\"error_code\":429}\nResets tomorrow at noon\n",
        );
        assert!(
            matches!(ev.as_slice(), [Event::Unavailable { resets_at: None, resets, .. }] if resets == "Resets tomorrow at noon")
        );
        // Prose alone is never read.
        assert!(parse_stderr("quota exhausted, resets in 2h").is_empty());
        assert!(
            parse_stderr("AGY_ERROR: {\"status\":\"INVALID_ARGUMENT\",\"error_code\":400}")
                .is_empty()
        );
        assert!(matches!(
            parse_stderr("AGY_ERROR: {\"status\":\"UNAVAILABLE\",\"error_code\":503}").as_slice(),
            [Event::Unavailable { reason, .. }] if reason == "unreachable"
        ));
    }

    #[test]
    fn go_durations() {
        assert_eq!(go_duration("79h51m36s"), Some(287_496));
        assert_eq!(go_duration("2m5.5s"), Some(126));
        assert_eq!(go_duration("45s."), Some(45));
        assert_eq!(go_duration("tomorrow"), None);
        assert_eq!(go_duration("12"), None);
    }

    #[test]
    fn the_message_goes_on_stdin_with_the_system_prompt_only_at_the_start() {
        let entry = ModelEntry {
            backend: "agy".into(),
            model: "gemini-4-neon-low".into(),
            ..Default::default()
        };
        let agy = AgyCli::new("agy", &entry, &Default::default());
        let mut spec = CallSpec {
            ws: crate::workspace::Workspace::at("/w"),
            backend: "agy".into(),
            model: "gemini-4-neon-low".into(),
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
            effort: String::new(),
            resume_at: None,
            fork_session: false,
        };
        let a = agy.args(&spec);
        let i = a.iter().position(|x| x == "--model").unwrap();
        assert_eq!(a[i + 1], "gemini-4-neon-low");
        assert_eq!(a.last().map(String::as_str), Some("-p="));
        assert!(!a.iter().any(|x| x == "--conversation"));
        // Code keeps its flag. Ask (read-only by mode, even with Bash in its tools for the
        // document reader) gets none, and agy's plan mode instead.
        assert!(a.iter().any(|x| x == "--dangerously-skip-permissions"));
        assert!(!a.iter().any(|x| x == "--mode"));
        spec.tools.push("Bash".into());
        spec.meta.read_only = true;
        let ask = agy.args(&spec);
        assert!(
            !ask.iter().any(|x| x.contains("skip-permissions")),
            "{ask:?}"
        );
        let i = ask.iter().position(|x| x == "--mode").unwrap();
        assert_eq!(ask[i + 1], "plan");
        spec.meta.read_only = false;
        spec.tools.pop();
        let line: Value = serde_json::from_str(AgyCli::input(&spec, "hi").trim()).unwrap();
        assert_eq!(line["event"], "user");
        assert_eq!(
            line["message"]["content"],
            "<instructions from=\"prism\">\nSYS\n</instructions>\n\nhi"
        );
        spec.resume = Some("c1".into());
        let a = agy.args(&spec);
        let i = a.iter().position(|x| x == "--conversation").unwrap();
        assert_eq!(a[i + 1], "c1");
        let line: Value = serde_json::from_str(AgyCli::input(&spec, "hi").trim()).unwrap();
        assert_eq!(line["message"]["content"], "hi");
        // agy cannot fork a conversation: a branch or an Edit starts fresh instead of
        // continuing (and so changing) the chat's own conversation.
        let from = crate::topics::ForkFrom {
            session: "c1".into(),
            backend: "agy".into(),
            at: String::new(),
        };
        spec.resume = None;
        assert!(!crate::chatops::fork_spec(&mut spec, &from, "agy"));
        assert_eq!(spec.resume, None);
        let from = crate::topics::ForkFrom {
            backend: "claude".into(),
            ..from
        };
        assert!(crate::chatops::fork_spec(&mut spec, &from, "claude"));
        assert!(spec.fork_session);
    }
}
