//! One process per turn. Both CLIs read stdin and report a resumable session in JSONL.
//!
//! OpenCode runs its turns through a server of its own (`opencode serve`) that Prism starts in
//! the sandbox for the chat and stops with it (see [`opencode`]): never `--standalone`, never the
//! person's background service, which runs outside the sandbox.
use crate::{
    backend::{Backend, Capabilities, TurnHandle, TurnRequest},
    config::{ModelEntry, SandboxConfig},
    discovery,
    engine::{self, Price, ProcessSpec},
    stream::{Done, Event, Usage},
};
use anyhow::Result;
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub(crate) mod opencode;

pub(crate) struct Cli {
    pub name: String,
    pub entry: ModelEntry,
    pub sandbox: SandboxConfig,
    /// OpenCode: the chat's own server, kept between its turns.
    pub served: Arc<Mutex<opencode::Served>>,
}

impl Backend for Cli {
    fn name(&self) -> &str {
        &self.name
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            resume: true,
            cost: self.entry.price_in > 0. || self.entry.price_out > 0.,
            ..Default::default()
        }
    }
    fn transcript_parser(&self) -> Option<crate::backend::TranscriptParser> {
        Some(parse)
    }
    fn start_turn(&self, req: &TurnRequest) -> Result<TurnHandle> {
        let s = &req.spec;
        let h = &self.entry.backend;
        discovery::check(h, &self.entry.provider, &s.model)?;
        let ask = s.meta.read_only
            || !s.tools.iter().any(|t| {
                matches!(
                    t.as_str(),
                    "Edit" | "MultiEdit" | "Write" | "Bash" | "NotebookEdit"
                )
            });
        // OpenCode's server outlives a turn: it keeps one scratch folder for the chat.
        let tmp = if h == "opencode" {
            opencode::scratch(&self.served, &s.ws)
        } else {
            Arc::new(crate::tmp::CallTmp::new(&s.ws))
        };
        let mut writable = vec![tmp.dir().to_owned()];
        let mut env = vec![("TMPDIR".into(), tmp.env_path().display().to_string())];
        if let Some(dir) = crate::shim::install(&s.ws, &s.deny) {
            env.push(("PATH".into(), crate::shim::path_with(&dir)));
        }
        let mut profile = |key: &str, default: &str, sub: &str| -> Result<()> {
            let path = if self.entry.profile.is_empty() {
                std::env::var_os(key)
                    .map(PathBuf::from)
                    .or_else(|| crate::rpc::home_dir().map(|p| p.join(default)))
            } else {
                let path = PathBuf::from(&self.entry.profile).join(sub);
                env.push((key.into(), path.display().to_string()));
                Some(path)
            };
            if let Some(path) = path {
                let dir = if h == "opencode" {
                    path.join("opencode")
                } else {
                    path
                };
                std::fs::create_dir_all(&dir)?;
                writable.push(dir);
            }
            Ok(())
        };
        let mut args: Vec<String>;
        // Held to the levels the picker shows for the model (its own list), when known.
        let chosen = if s.effort.is_empty() {
            self.entry.effort.clone()
        } else {
            s.effort.clone()
        };
        let effort = &match discovery::cached(&format!("{h}:{}", s.model)) {
            Some(m) => crate::settings::Levels {
                levels: m.efforts,
                on_off: false,
            }
            .to_send(&chosen)
            .unwrap_or_default(),
            None => chosen,
        };
        if h == "codex" {
            profile("CODEX_HOME", ".codex", "")?;
            args = vec![
                "exec".into(),
                "--json".into(),
                "--skip-git-repo-check".into(),
                "--sandbox".into(),
                // Settled below, once Prism's own sandbox is known.
                String::new(),
                "-m".into(),
                s.model.clone(),
            ];
            if !effort.is_empty() {
                args.extend(["-c".into(), format!("model_reasoning_effort={effort:?}")])
            }
            // Prism's prompt is Codex's developer instructions of a new thread (a resumed thread
            // keeps them), not the person's words.
            if s.resume.is_none() && !s.system_prompt.trim().is_empty() {
                let text = toml::Value::String(s.system_prompt.clone());
                args.extend(["-c".into(), format!("developer_instructions={text}")])
            }
            if let Some(id) = &s.resume {
                args.extend(["resume".into(), id.clone()])
            }
            args.push("-".into());
        } else {
            for (key, default, sub) in [
                ("XDG_CONFIG_HOME", ".config", "config"),
                ("XDG_CACHE_HOME", ".cache", "cache"),
                ("XDG_DATA_HOME", ".local/share", "data"),
                ("XDG_STATE_HOME", ".local/state", "state"),
            ] {
                profile(key, default, sub)?
            }
            args = vec![
                "run".into(),
                "--format".into(),
                "json".into(),
                "-m".into(),
                s.model.clone(),
            ];
            // Every turn names its agent: a resumed session otherwise keeps the one it had last
            // (a chat that started in Ask would stay in Plan after a switch to Code).
            args.extend(["--agent".into(), if ask { "plan" } else { "build" }.into()]);
            if !ask {
                args.push("--auto".into())
            }
            if let Some(id) = &s.resume {
                args.extend(["--session".into(), id.clone()])
            }
        }
        // OpenCode adds the files its config names under `instructions` to its own system
        // prompt: Prism's prompt is one of them, in the chat's scratch folder.
        if h == "opencode" && !s.system_prompt.trim().is_empty() {
            let file = tmp.dir().join("prism-instructions.md");
            std::fs::write(&file, &s.system_prompt)?;
            env.push((
                "OPENCODE_CONFIG_CONTENT".into(),
                json!({ "instructions": [file.display().to_string()] }).to_string(),
            ));
        }
        let mut sandbox =
            crate::sandbox::AgentSandbox::resolve(&self.sandbox, &s.ws, &s.hide, &writable)
                .map_err(anyhow::Error::new)?;
        if ask {
            sandbox.rules.read_only.push(sandbox.rules.root.clone());
        }
        if let Some(i) = args.iter().position(|a| a == "--sandbox") {
            args[i + 1] = codex_sandbox(sandbox.wraps(), ask).into();
        }
        let server = if h == "opencode" {
            let server = opencode::server(&self.served, &s.ws, &sandbox, &env)?;
            args.splice(1..1, ["--server".to_string(), server.url.clone()]);
            env.push((opencode::PASSWORD_ENV.into(), server.password.clone()));
            Some(server)
        } else {
            None
        };
        // Both take pictures on the command line, so the prompt only says they are attached.
        let images = crate::attachments::image_files(&s.ws, &req.prompt);
        let flag = |p: &std::path::Path| {
            format!(
                "--{}={}",
                if h == "codex" { "image" } else { "file" },
                p.display()
            )
        };
        if h == "codex" {
            // Before the flags, and after `resume ID` for a resumed thread (whose option takes one).
            let at = args.iter().position(|a| a == "resume").map_or(1, |i| i + 2);
            args.splice(at..at, images.iter().map(|p| flag(p)));
        } else {
            args.splice(1..1, images.iter().map(|p| flag(p)));
        }
        if h == "codex" {
            if let Some(id) = &s.resume {
                seed_totals(&s.ws, id);
            }
        }
        let (binary, argv) = sandbox.wrap(&discovery::binary(h), &args);
        let input =
            crate::attachments::for_cli(&s.ws, &req.prompt, crate::attachments::Pictures::Flag);
        let turn = engine::spawn_turn(ProcessSpec {
            ws: s.ws.clone(),
            backend: self.name.clone(),
            binary,
            argv,
            env,
            stdin: Some(input),
            model: s.model.clone(),
            meta: s.meta.clone(),
            ext: s.ext.clone(),
            parse,
            stderr_events: None,
            guard: s.guard.clone(),
            window: None,
            tmp: Some(tmp),
            price: Some(Price {
                input: self.entry.price_in,
                output: self.entry.price_out,
            }),
        })?;
        Ok(match server {
            Some(server) => opencode::watch(turn, server, &self.served, &s.ws),
            None if h == "codex" => keep_totals(turn, &s.ws),
            None => turn,
        })
    }
}

/// Codex's `--sandbox`. Its own sandbox (bubblewrap) cannot start inside Prism's, so there Prism's
/// sandbox is the wall (Ask's read-only project included) and Codex runs without its own; outside
/// Prism's sandbox Codex keeps its own.
fn codex_sandbox(in_prisms: bool, ask: bool) -> &'static str {
    match (in_prisms, ask) {
        (true, _) => "danger-full-access",
        (false, true) => "read-only",
        (false, false) => "workspace-write",
    }
}

// One reader thread per process, as in pi and agy.
thread_local! {
    static TURN: RefCell<Done> = RefCell::new(Done::default());
    /// Codex: the tool calls of the turn so far (each is answered by one more model request).
    static CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
fn word(v: &Value) -> String {
    v.as_str().unwrap_or_default().into()
}
fn count(v: &Value) -> u64 {
    v.as_u64().unwrap_or_default()
}

/// What Codex reports at the end of a turn: the running totals of its whole thread (every
/// request of every turn so far), not the turn's own.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Totals {
    input: u64,
    cached: u64,
    output: u64,
}

/// A Codex thread of a project.
type ThreadKey = (PathBuf, String);

/// The last totals each Codex thread reported, so a turn counts only what it added. Kept on
/// disk too (`.prism/runs/codex-threads/`), so a thread resumed after a restart counts right.
static THREADS: Mutex<std::collections::BTreeMap<ThreadKey, Totals>> =
    Mutex::new(std::collections::BTreeMap::new());

fn threads() -> std::sync::MutexGuard<'static, std::collections::BTreeMap<ThreadKey, Totals>> {
    THREADS.lock().unwrap_or_else(|e| e.into_inner())
}

fn thread_key(root: &std::path::Path, thread: &str) -> ThreadKey {
    (root.to_path_buf(), thread.to_string())
}

fn totals_path(ws: &crate::workspace::Workspace, thread: &str) -> PathBuf {
    let name: String = thread
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    ws.runs_dir()
        .join("codex-threads")
        .join(format!("{name}.json"))
}

/// Before a resumed thread's turn: what it reported last, read from disk when this program has
/// not seen it yet.
fn seed_totals(ws: &crate::workspace::Workspace, thread: &str) {
    let key = thread_key(&ws.root, thread);
    let mut t = threads();
    if t.contains_key(&key) {
        return;
    }
    let saved = std::fs::read_to_string(totals_path(ws, thread))
        .ok()
        .and_then(|text| serde_json::from_str::<Totals>(&text).ok());
    if let Some(saved) = saved {
        t.insert(key, saved);
    }
}

fn save_totals(ws: &crate::workspace::Workspace, thread: &str) {
    let Some(now) = threads().get(&thread_key(&ws.root, thread)).copied() else {
        return;
    };
    let path = totals_path(ws, thread);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::to_string(&now).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// A Codex turn: its thread's totals are written down once the call ends.
fn keep_totals(turn: TurnHandle, ws: &crate::workspace::Workspace) -> TurnHandle {
    let (tx, rx) = std::sync::mpsc::channel();
    let ws = ws.clone();
    let inner = turn.events;
    std::thread::spawn(move || {
        let mut thread = String::new();
        for e in inner {
            match &e {
                Event::Init { session_id, .. } => thread.clone_from(session_id),
                Event::Done(d) if !d.session_id.is_empty() => thread.clone_from(&d.session_id),
                _ => {}
            }
            let _ = tx.send(e);
        }
        if !thread.is_empty() {
            save_totals(&ws, &thread);
        }
    });
    TurnHandle {
        child: turn.child,
        events: rx,
    }
}

/// The part of a thread's running totals this turn added (all of it for a thread not seen
/// before, or one whose totals went down: it started over).
fn turn_share(thread: &str, now: Totals) -> Totals {
    let key = thread_key(&engine::parsing_root(), thread);
    let before = threads().insert(key, now).unwrap_or_default();
    if now.input < before.input || now.output < before.output || now.cached < before.cached {
        return now;
    }
    Totals {
        input: now.input - before.input,
        cached: now.cached - before.cached,
        output: now.output - before.output,
    }
}

/// OpenCode's tool input with the names the rest of Prism reads (the file's path, and an
/// edit's old and new text, which Undo replays to know the edit is the agent's own).
fn opencode_input(input: &Value) -> Value {
    let mut input = input.clone();
    if let Some(o) = input.as_object_mut() {
        for (from, to) in [
            ("filePath", "file_path"),
            ("oldString", "old_string"),
            ("newString", "new_string"),
            ("replaceAll", "replace_all"),
        ] {
            if let Some(v) = o.get(from).cloned() {
                o.entry(to).or_insert(v);
            }
        }
    }
    input
}

fn parse(line: &str) -> Vec<Event> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return vec![];
    };
    TURN.with_borrow_mut(|d| {
        let mut events = vec![];
        let kind = word(&v["type"]);
        let part = &v["part"];
        let item = &v["item"];
        let id = if kind == "thread.started" {
            &v["thread_id"]
        } else {
            &v["sessionID"]
        };
        if kind == "thread.started" || kind == "turn.started" {
            CALLS.set(0);
        }
        if let Some(id) = id.as_str().filter(|id| *id != d.session_id) {
            *d = Done {
                session_id: id.into(),
                ..Default::default()
            };
            events.push(Event::Init {
                session_id: id.into(),
                model: String::new(),
                tools: vec![],
                mcp_servers: vec![],
            });
        }
        let text = match kind.as_str() {
            "text" => part["text"].as_str(),
            "item.completed" if item["type"] == "agent_message" => item["text"].as_str(),
            _ => None,
        };
        if let Some(text) = text {
            d.result.push_str(text);
            events.push(Event::Text { text: text.into() });
        }
        match kind.as_str() {
            // A file change names each file (and whether it was added, updated or deleted):
            // one call per file, so each is listed and can be checked for Undo.
            "item.started" | "item.completed" if item["type"] == "file_change" => {
                let id = word(&item["id"]);
                let changes = item["changes"].as_array().cloned().unwrap_or_default();
                for (n, c) in changes.iter().enumerate() {
                    let id = if n == 0 {
                        id.clone()
                    } else {
                        format!("{id}#{n}")
                    };
                    if kind == "item.started" {
                        if n == 0 {
                            CALLS.set(CALLS.get() + 1);
                        }
                        let name = match c["kind"].as_str() {
                            Some("add") => "Write",
                            Some("delete") => "Delete",
                            _ => "Edit",
                        };
                        events.push(Event::ToolUse {
                            id,
                            name: name.into(),
                            input: json!({"file_path": c["path"], "kind": c["kind"]}),
                        });
                    } else {
                        events.push(result(id, &Value::Null, item["status"] == "failed"));
                    }
                }
            }
            "item.started" | "item.completed"
                if matches!(
                    item["type"].as_str(),
                    Some("command_execution" | "mcp_tool_call" | "web_search")
                ) =>
            {
                let id = word(&item["id"]);
                if kind == "item.started" {
                    CALLS.set(CALLS.get() + 1);
                    let (name, input) = match word(&item["type"]).as_str() {
                        "command_execution" => ("Bash".into(), json!({"command":item["command"]})),
                        "mcp_tool_call" => (word(&item["tool"]), item["arguments"].clone()),
                        _ => ("WebSearch".into(), json!({"query":item["query"]})),
                    };
                    events.push(Event::ToolUse { id, name, input });
                } else {
                    events.push(result(
                        id,
                        &item["aggregated_output"],
                        item["status"] == "failed" || count(&item["exit_code"]) > 0,
                    ));
                }
            }
            "tool_use" => {
                let state = &part["state"];
                // The call's id is the part's `id` (`callID` in older OpenCode).
                let id = match word(&part["id"]) {
                    id if id.is_empty() => word(&part["callID"]),
                    id => id,
                };
                let name = match word(&part["tool"]).as_str() {
                    "bash" | "shell" => "Bash".into(),
                    "edit" => "Edit".into(),
                    "multiedit" => "MultiEdit".into(),
                    "write" => "Write".into(),
                    "read" => "Read".into(),
                    x => x.into(),
                };
                events.push(Event::ToolUse {
                    id: id.clone(),
                    name,
                    input: opencode_input(&state["input"]),
                });
                events.push(result(id, &state["output"], state["status"] == "error"));
            }
            "turn.completed" => {
                let t = &v["usage"];
                let own = turn_share(
                    &d.session_id,
                    Totals {
                        input: count(&t["input_tokens"]),
                        cached: count(&t["cached_input_tokens"]),
                        output: count(&t["output_tokens"]),
                    },
                );
                // Codex reports no request's own size: each tool call was answered by one more
                // request, so the turn's input is shared out over them for the context's size.
                let requests = CALLS.take() + 1;
                let cached = own.cached.min(own.input);
                events.push(Event::Usage(Usage {
                    input_tokens: (own.input - cached) / requests,
                    output_tokens: own.output / requests,
                    cache_read_tokens: cached / requests,
                    ..Default::default()
                }));
                d.usage = Usage {
                    input_tokens: own.input - cached,
                    output_tokens: own.output,
                    cache_read_tokens: cached,
                    ..Default::default()
                };
                d.num_turns += 1;
                events.push(Event::Done(std::mem::take(d)));
            }
            "step_finish" => {
                let t = &part["tokens"];
                let u = Usage {
                    input_tokens: count(&t["input"]),
                    output_tokens: count(&t["output"]),
                    cache_read_tokens: count(&t["cache"]["read"]),
                    cache_creation_tokens: count(&t["cache"]["write"]),
                    ..Default::default()
                };
                events.push(Event::Usage(u));
                d.usage.input_tokens += u.input_tokens;
                d.usage.output_tokens += u.output_tokens;
                d.usage.cache_read_tokens += u.cache_read_tokens;
                d.usage.cache_creation_tokens += u.cache_creation_tokens;
                d.num_turns += 1;
                if part["reason"] != "tool-calls" {
                    d.stop_reason = word(&part["reason"]);
                    events.push(Event::Done(std::mem::take(d)));
                }
            }
            "turn.failed" | "error" => {
                let e = &v["error"];
                let message = e["data"]["message"]
                    .as_str()
                    .or_else(|| e["message"].as_str())
                    .or_else(|| v["message"].as_str())
                    .unwrap_or_default();
                events.extend(usage_limit(e, message));
                if kind == "error" && e.is_null() {
                    events.push(Event::Error {
                        message: message.into(),
                    })
                } else {
                    d.result = if message.is_empty() {
                        e.to_string()
                    } else {
                        message.into()
                    };
                    d.is_error = true;
                    events.push(Event::Done(std::mem::take(d)));
                }
            }
            _ => {}
        }
        events
    })
}
/// A usage limit, read from what each CLI really reports (see docs/BACKENDS.md). OpenCode: its
/// structured `APIError` with `data.statusCode` 429. Codex reports no error code in `exec --json`,
/// only the message of its usage-limit error ("You've hit your usage limit. ... or try again at
/// <time>."), whose opening words are matched; the reset is kept as the words given.
fn usage_limit(error: &Value, message: &str) -> Option<Event> {
    let coded = error["name"] == "APIError" && error["data"]["statusCode"].as_u64() == Some(429);
    let codex = message
        .to_ascii_lowercase()
        .replace('\u{2019}', "'")
        .starts_with("you've hit your usage limit");
    if !coded && !codex {
        return None;
    }
    let resets = message
        .split_once("try again at ")
        .map(|(_, t)| t.trim().trim_end_matches('.').to_string())
        .unwrap_or_default();
    Some(Event::Unavailable {
        reason: crate::fallback::USAGE_LIMIT.into(),
        resets_at: None,
        resets,
        detail: if error.is_null() {
            message.into()
        } else {
            error.to_string()
        },
    })
}
fn result(id: String, output: &Value, is_error: bool) -> Event {
    let text = word(output);
    Event::ToolResult {
        id,
        is_error,
        chars: text.chars().count(),
        preview: text.chars().take(300).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unavailable(line: &str) -> Option<(String, String)> {
        parse(line).into_iter().find_map(|e| match e {
            Event::Unavailable { reason, resets, .. } => Some((reason, resets)),
            _ => None,
        })
    }

    fn run(lines: &[&str]) -> Vec<Event> {
        lines.iter().flat_map(|l| parse(l)).collect()
    }

    fn done(events: &[Event]) -> Done {
        events
            .iter()
            .find_map(|e| match e {
                Event::Done(d) => Some(d.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{events:?}"))
    }

    fn usages(events: &[Event]) -> Vec<Usage> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::Usage(u) => Some(*u),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn codex_runs_without_its_own_sandbox_only_inside_prisms() {
        assert_eq!(codex_sandbox(true, true), "danger-full-access");
        assert_eq!(codex_sandbox(true, false), "danger-full-access");
        assert_eq!(codex_sandbox(false, true), "read-only");
        assert_eq!(codex_sandbox(false, false), "workspace-write");
    }

    /// Recorded from codex-cli 0.177.4: a turn with one shell call, then a resumed turn with
    /// none. `turn.completed` reports the thread's running totals.
    fn codex_turns(thread: &str) -> [Vec<String>; 2] {
        let started = format!(r#"{{"type":"thread.started","thread_id":"{thread}"}}"#);
        [
            vec![
                started.clone(),
                r#"{"type":"turn.started"}"#.into(),
                r#"{"type":"item.started","item":{"id":"item_0","type":"command_execution","command":"/bin/bash -lc 'cat edit.txt'","aggregated_output":"","exit_code":null,"status":"in_progress"}}"#.into(),
                r#"{"type":"item.completed","item":{"id":"item_0","type":"command_execution","command":"/bin/bash -lc 'cat edit.txt'","aggregated_output":"colour = green\n","exit_code":0,"status":"completed"}}"#.into(),
                r#"{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"green","phase":"final_answer"}}"#.into(),
                r#"{"type":"turn.completed","usage":{"input_tokens":23438,"cached_input_tokens":16532,"cache_write_input_tokens":0,"output_tokens":74,"reasoning_output_tokens":9}}"#.into(),
            ],
            vec![
                started,
                r#"{"type":"turn.started"}"#.into(),
                r#"{"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":"hi","phase":"final_answer"}}"#.into(),
                r#"{"type":"turn.completed","usage":{"input_tokens":35225,"cached_input_tokens":28296,"cache_write_input_tokens":0,"output_tokens":79,"reasoning_output_tokens":9}}"#.into(),
            ],
        ]
    }

    fn lines(v: &[String]) -> Vec<&str> {
        v.iter().map(String::as_str).collect()
    }

    #[test]
    fn a_codex_turn_counts_only_what_it_added_to_its_thread() {
        let [one, two] = codex_turns("t-share");
        let first = run(&lines(&one));
        let d = done(&first);
        assert_eq!(
            (
                d.usage.input_tokens,
                d.usage.cache_read_tokens,
                d.usage.output_tokens
            ),
            (23438 - 16532, 16532, 74)
        );
        // Two requests (the shell call was answered by a second one): the context's size is one
        // request's share, not the turn's whole input.
        let u = usages(&first);
        assert_eq!(u.len(), 1);
        assert_eq!(u[0].input_tokens + u[0].cache_read_tokens, 23438 / 2);
        let second = run(&lines(&two));
        let d = done(&second);
        assert_eq!(
            (
                d.usage.input_tokens,
                d.usage.cache_read_tokens,
                d.usage.output_tokens
            ),
            (35225 - 23438 - (28296 - 16532), 28296 - 16532, 5)
        );
        let u = usages(&second);
        assert_eq!(u[0].input_tokens + u[0].cache_read_tokens, 35225 - 23438);
    }

    #[test]
    fn a_codex_threads_totals_survive_a_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = crate::workspace::Workspace::at(tmp.path());
        let [one, two] = codex_turns("t-restart");
        engine::set_parsing_root(&ws.root);
        run(&lines(&one));
        save_totals(&ws, "t-restart");
        // A new program: nothing in memory, the totals are read back for the resumed thread.
        threads().remove(&thread_key(&ws.root, "t-restart"));
        seed_totals(&ws, "t-restart");
        let d = done(&run(&lines(&two)));
        assert_eq!(
            d.usage.input_tokens + d.usage.cache_read_tokens,
            35225 - 23438
        );
    }

    /// Totals are kept per project: a thread of the same name in another project is a thread of
    /// its own, its first turn counted whole.
    #[test]
    fn a_codex_thread_is_counted_per_project() {
        let [one, _] = codex_turns("t-twice");
        for root in ["/a", "/b"] {
            engine::set_parsing_root(std::path::Path::new(root));
            let d = done(&run(&lines(&one)));
            assert_eq!(
                d.usage.input_tokens + d.usage.cache_read_tokens,
                23438,
                "{root}"
            );
        }
    }

    /// Recorded from codex-cli 0.177.4: a file change names only its files.
    #[test]
    fn a_codex_file_change_is_one_edit_per_file() {
        let started = r#"{"type":"item.started","item":{"id":"item_2","type":"file_change","changes":[{"kind":"update","path":"/w/edit.txt"},{"kind":"add","path":"/w/new.txt"}],"status":"in_progress"}}"#;
        let completed = started
            .replace("item.started", "item.completed")
            .replace("in_progress", "completed");
        let events = run(&[started, &completed]);
        let calls: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::ToolUse { id, name, input } => Some((
                    id.clone(),
                    crate::topics::changed_path(name, input).unwrap_or_default(),
                )),
                _ => None,
            })
            .collect();
        assert_eq!(
            calls,
            [
                ("item_2".to_string(), "/w/edit.txt".to_string()),
                ("item_2#1".to_string(), "/w/new.txt".to_string())
            ]
        );
        let ok: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::ToolResult {
                    id,
                    is_error: false,
                    ..
                } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ok, ["item_2", "item_2#1"]);
    }

    /// Recorded from OpenCode 2.3.2: the call's id is the part's `id`, and an edit's input uses
    /// OpenCode's own names.
    #[test]
    fn opencode_tool_calls_keep_their_id_and_a_replayable_edit() {
        let events = run(&[
            r#"{"type":"step_start","timestamp":1797373413564,"sessionID":"ses_oc1","part":{"id":"prt_1","sessionID":"ses_oc1","messageID":"msg_1","type":"step-start"}}"#,
            r#"{"type":"tool_use","timestamp":1797373413576,"sessionID":"ses_oc1","part":{"partID":"prt_2","sessionID":"ses_oc1","messageID":"msg_1","type":"tool","id":"call-b795668b","tool":"edit","state":{"status":"completed","input":{"path":"/w/edit.txt","oldString":"colour = green","newString":"colour = purple"},"output":"Edited edit.txt (1 replacement)","title":"edit"}}}"#,
            r#"{"type":"tool_use","sessionID":"ses_oc1","part":{"type":"tool","id":"call-2","tool":"shell","state":{"status":"completed","input":{"command":"ls"},"output":"edit.txt"}}}"#,
        ]);
        let calls: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::ToolUse { id, name, input } => {
                    Some((id.clone(), name.clone(), input.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(calls[0].0, "call-b795668b");
        assert_eq!(calls[0].1, "Edit");
        assert_eq!(calls[0].2["old_string"], "colour = green");
        assert_eq!(calls[0].2["new_string"], "colour = purple");
        assert_eq!(
            crate::topics::changed_path(&calls[0].1, &calls[0].2).as_deref(),
            Some("/w/edit.txt")
        );
        assert_eq!(
            (calls[1].0.as_str(), calls[1].1.as_str()),
            ("call-2", "Bash")
        );
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::ToolResult { id, .. } if id == "call-b795668b")));
    }

    #[test]
    fn codexs_usage_limit_is_unavailable_with_its_reset_words() {
        let failed = r#"{"type":"turn.failed","error":{"message":"You've hit your usage limit. Upgrade to Plus to continue using Codex (https://chatgpt.com/explore/plus), or try again at Dec 20th, 2026 3:42 PM."}}"#;
        assert_eq!(
            unavailable(failed),
            Some(("usage_limit".into(), "Dec 20th, 2026 3:42 PM".into()))
        );
        let plain = r#"{"type":"error","message":"You've hit your usage limit."}"#;
        assert_eq!(
            unavailable(plain),
            Some(("usage_limit".into(), String::new()))
        );
        // Another failure is not a usage limit.
        assert_eq!(
            unavailable(r#"{"type":"turn.failed","error":{"message":"stream disconnected"}}"#),
            None
        );
    }

    #[test]
    fn opencodes_429_api_error_is_unavailable() {
        let limited = r#"{"type":"error","error":{"name":"APIError","data":{"message":"Rate limit reached","statusCode":429,"isRetryable":true}}}"#;
        assert_eq!(
            unavailable(limited),
            Some(("usage_limit".into(), String::new()))
        );
        let other = r#"{"type":"error","error":{"name":"APIError","data":{"message":"boom","statusCode":500}}}"#;
        assert_eq!(unavailable(other), None);
    }
}
