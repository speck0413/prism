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
                if ask { "read-only" } else { "workspace-write" }.into(),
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
            if ask {
                args.extend(["--agent".into(), "plan".into()]);
            } else {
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
            None => turn,
        })
    }
}

// One reader thread per process, as in pi and agy.
thread_local! {static TURN:RefCell<Done>=RefCell::new(Done::default());}
fn word(v: &Value) -> String {
    v.as_str().unwrap_or_default().into()
}
fn count(v: &Value) -> u64 {
    v.as_u64().unwrap_or_default()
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
            "item.started" | "item.completed"
                if matches!(
                    item["type"].as_str(),
                    Some("command_execution" | "mcp_tool_call" | "file_change" | "web_search")
                ) =>
            {
                let id = word(&item["id"]);
                if kind == "item.started" {
                    let (name, input) = match word(&item["type"]).as_str() {
                        "command_execution" => ("Bash".into(), json!({"command":item["command"]})),
                        "mcp_tool_call" => (word(&item["tool"]), item["arguments"].clone()),
                        "file_change" => ("Edit".into(), item["changes"].clone()),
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
                let id = word(&part["callID"]);
                let name = match word(&part["tool"]).as_str() {
                    "bash" => "Bash".into(),
                    "edit" => "Edit".into(),
                    "write" => "Write".into(),
                    "read" => "Read".into(),
                    x => x.into(),
                };
                events.push(Event::ToolUse {
                    id: id.clone(),
                    name,
                    input: state["input"].clone(),
                });
                events.push(result(id, &state["output"], state["status"] == "error"));
            }
            "turn.completed" | "step_finish" => {
                let u = if kind == "turn.completed" {
                    let t = &v["usage"];
                    let cached = count(&t["cached_input_tokens"]);
                    Usage {
                        input_tokens: count(&t["input_tokens"]).saturating_sub(cached),
                        output_tokens: count(&t["output_tokens"]),
                        cache_read_tokens: cached,
                        ..Default::default()
                    }
                } else {
                    let t = &part["tokens"];
                    Usage {
                        input_tokens: count(&t["input"]),
                        output_tokens: count(&t["output"]),
                        cache_read_tokens: count(&t["cache"]["read"]),
                        cache_creation_tokens: count(&t["cache"]["write"]),
                        ..Default::default()
                    }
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
