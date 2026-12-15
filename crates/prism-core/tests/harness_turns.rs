#![cfg(unix)]
use prism_core::{
    backend::{SessionRequest, TurnRequest},
    config::Config,
    session,
    setup::{Overrides, Setup},
    stream::Event,
    workspace::Workspace,
};
use std::{fs, os::unix::fs::PermissionsExt, time::Duration};

/// The fake's OpenCode server: notes its pid and password, says where it listens (unless
/// `stall-serve` exists) and waits to be stopped. `run` notes the password it presents.
const SERVE: &str = r#"if [ "$1" = serve ]; then echo $$ >> serves; printf %s "$OPENCODE_SERVER_PASSWORD" > serve-pw; [ -f stall-serve ] && exec sleep 30; echo "server listening on http://127.0.0.1:4096"; exec sleep 60; fi
[ "$1" = run ] && printf %s "$OPENCODE_SERVER_PASSWORD" > run-pw
"#;

/// The pids of the servers the fake started, oldest first.
fn serves(dir: &std::path::Path) -> Vec<String> {
    fs::read_to_string(dir.join("serves"))
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Both tests set the process's environment (HOME, the fake binaries): one at a time.
static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn chat_and_run_through_discovered_routes() {
    let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
    for (h, key, start, finish) in [
        (
            "codex",
            "codex:swift",
            r#"{"type":"thread.started","thread_id":"s1"}"#,
            r#"{"type":"item.started","item":{"type":"command_execution","id":"t","command":"pwd"}}
{"type":"item.completed","item":{"type":"command_execution","id":"t","exit_code":0}}
{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}
{"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":2,"output_tokens":4}}"#,
        ),
        (
            "opencode",
            "opencode:cloud/claude-sonnet",
            r#"{"type":"step_start","sessionID":"s1"}"#,
            r#"{"type":"tool_use","sessionID":"s1","part":{"tool":"bash","callID":"t","state":{"status":"completed","input":{"command":"pwd"},"output":"."}}}
{"type":"step_finish","part":{"reason":"tool-calls","tokens":{"input":3}}}
{"type":"text","part":{"text":"ok"}}
{"type":"step_finish","part":{"reason":"stop","tokens":{"input":5,"output":4,"cache":{"read":2}}}}"#,
        ),
        (
            "pi",
            "pi:openai-codex/swift",
            r#"{"type":"session","id":"s1"}"#,
            r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"toolCall","name":"bash","id":"t","arguments":{"command":"pwd"}},{"type":"text","text":"ok"}],"usage":{"input":8,"cacheRead":2,"output":4},"stopReason":"stop"}}
{"type":"agent_settled","aborted":false}"#,
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("HOME", tmp.path());
        for key in [
            "CODEX_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "PI_CODING_AGENT_DIR",
        ] {
            std::env::remove_var(key)
        }
        let ws = Workspace::at(tmp.path());
        prism_core::init::init(tmp.path()).unwrap();
        let bin = tmp.path().join(h);
        // pi keeps the session it starts in the folder it is given (a resumed call names its file).
        let keep = r#"p=; for a; do [ "$p" = --session-dir ] && mkdir -p "$a" && : > "$a/0_s1.jsonl"; p=$a; done"#;
        fs::write(&bin,format!("#!/bin/sh\n{SERVE}{keep}\necho \"$* $CODEX_HOME\" >> args\nmsg=$(cat)\necho '{start}'\ncase $msg in *wait*) exec sleep 15;; esac\necho '{finish}'\n")).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var(format!("PRISM_{}_BIN", h.to_uppercase()), &bin);
        let mut cfg = Config::default();
        cfg.sandbox.enabled = false;
        cfg.sandbox.fail_if_unavailable = false;
        let setup = Setup::from_config(cfg);
        let mut spec = setup.spec(
            &ws,
            Overrides {
                model: Some(key),
                tools: Some(&["Read".into()]),
                ..Default::default()
            },
        );
        let backend = setup.backend(Some(&spec.backend)).unwrap();
        spec.effort = "high".into();
        for n in 0..2 {
            let events: Vec<_> = backend
                .start_turn(&TurnRequest {
                    spec: spec.clone(),
                    prompt: "hi".into(),
                })
                .unwrap()
                .events
                .into_iter()
                .collect();
            assert!(
                events.iter().any(|e| matches!(e, Event::ToolUse { .. })),
                "{events:?}"
            );
            assert!(events
                .iter()
                .any(|e| matches!(e,Event::Text{text} if text=="ok")));
            // Codex reports its thread's running totals: the resumed turn (which reports the same
            // totals again) added nothing.
            let own = if h == "codex" && n == 1 {
                (0, 0, 0)
            } else {
                (8, 4, 2)
            };
            assert!(
                matches!(events.last(),Some(Event::Done(d)) if (d.usage.input_tokens, d.usage.output_tokens, d.usage.cache_read_tokens) == own),
                "{events:?}"
            );
            let args = fs::read_to_string(tmp.path().join("args")).unwrap();
            let a = args.lines().last().unwrap();
            match h {
                "codex" => {
                    assert!(
                        a.contains("exec")
                            && a.contains("--json")
                            && a.contains("-m swift")
                            && a.contains("model_reasoning_effort")
                            && a.contains("high")
                            && !a.contains("bypass"),
                        "{a}"
                    );
                    assert!(a.contains(if n == 0 {
                        "read-only"
                    } else {
                        "workspace-write"
                    }));
                }
                "opencode" => {
                    assert!(
                        a.contains("run --server http://127.0.0.1:4096")
                            && a.contains("cloud/claude-sonnet")
                            && a.contains("--format json")
                            && !a.contains("--standalone"),
                        "{a}"
                    );
                    // Every turn names its agent, a resumed one too (Ask, then Code).
                    let agent = if n == 0 {
                        "--agent plan"
                    } else {
                        "--agent build"
                    };
                    assert!(a.contains(agent), "{a}");
                    assert_eq!(a.contains("--auto"), n == 1, "{a}");
                    // One server for both turns, and the turn presents its password.
                    assert_eq!(serves(tmp.path()).len(), 1);
                    assert_eq!(
                        fs::read_to_string(tmp.path().join("run-pw")).unwrap(),
                        fs::read_to_string(tmp.path().join("serve-pw")).unwrap()
                    );
                }
                _ => assert!(
                    a.contains("--provider openai-codex --model swift --thinking high"),
                    "{a}"
                ),
            }
            if backend.capabilities().resume {
                // The session's id as a word of its own (a temp folder's name may hold "s1").
                let resumed = a
                    .split_whitespace()
                    .any(|w| w == "s1" || w.ends_with("_s1.jsonl"));
                assert_eq!(resumed, n == 1, "{h} {a}");
                spec.resume = Some("s1".into());
            }
            spec.tools.push("Write".into());
        }
        let mut guarded = spec.clone();
        guarded.guard.max_prompt_tokens = 1;
        let events: Vec<_> = backend
            .start_turn(&TurnRequest {
                spec: guarded,
                prompt: "hi".into(),
            })
            .unwrap()
            .events
            .into_iter()
            .collect();
        // Codex reports its usage only with its result: that turn has finished, so a size limit
        // does not stop it (and does not ask to go on).
        assert_eq!(
            events
                .iter()
                .any(|e| matches!(e, Event::GuardTripped { .. })),
            h != "codex",
            "{h} {events:?}"
        );
        if h == "codex" {
            let mut config = setup.config.clone();
            let mut entry = config.model_entry(key).unwrap();
            entry.profile = tmp.path().join("profile").display().to_string();
            config.models.entries.insert("work".into(), entry);
            let b = prism_core::backend::resolve(&config, "work").unwrap();
            let _ = b
                .start_turn(&TurnRequest {
                    spec: spec.clone(),
                    prompt: "hi".into(),
                })
                .unwrap()
                .events
                .into_iter()
                .count();
            assert!(fs::read_to_string(tmp.path().join("args"))
                .unwrap()
                .contains("profile"));
        }
        let s = session::start(&backend, &SessionRequest { spec }).unwrap();
        s.send("wait").unwrap();
        let next = || s.events().recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(matches!(next(), Event::Init { .. }));
        s.interrupt();
        assert!(matches!(next(), Event::Interrupted { .. }));
        if h == "opencode" {
            // Stop ends the chat's server too: no work goes on behind it.
            let pid = serves(tmp.path()).last().cloned().unwrap();
            wait_until(|| !alive(&pid), "the server stopped on Stop");
        }
        s.close();
    }
}

/// Prism's system prompt reaches Codex and OpenCode by their own instruction channels, never
/// as the person's first message.
#[test]
fn the_system_prompt_goes_by_each_harness_own_instructions_not_the_message() {
    let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
    for (h, key, out) in [
        (
            "codex",
            "codex:swift",
            r#"{"type":"thread.started","thread_id":"s1"}
{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}
{"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":4}}"#,
        ),
        (
            "opencode",
            "opencode:cloud/claude-sonnet",
            r#"{"type":"step_start","sessionID":"s1"}
{"type":"text","part":{"text":"ok"}}
{"type":"step_finish","part":{"reason":"stop","tokens":{"input":5,"output":4}}}"#,
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("HOME", tmp.path());
        for key in [
            "CODEX_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
        ] {
            std::env::remove_var(key)
        }
        let ws = Workspace::at(tmp.path());
        prism_core::init::init(tmp.path()).unwrap();
        let bin = tmp.path().join(h);
        let serve = r#"if [ "$1" = serve ]; then printf %s "$OPENCODE_CONFIG_CONTENT" > serve-config; echo "server listening on http://127.0.0.1:4096"; exec sleep 60; fi"#;
        fs::write(
            &bin,
            format!(
                "#!/bin/sh\n{serve}\nprintf '%s\\0' \"$@\" > argv\ncat > stdin\necho '{out}'\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var(format!("PRISM_{}_BIN", h.to_uppercase()), &bin);
        let mut cfg = Config::default();
        cfg.sandbox.enabled = false;
        cfg.sandbox.fail_if_unavailable = false;
        let setup = Setup::from_config(cfg);
        let mut spec = setup.spec(
            &ws,
            Overrides {
                model: Some(key),
                tools: Some(&["Read".into()]),
                ..Default::default()
            },
        );
        spec.system_prompt = "SYS-MARKER \"quoted\"\nsecond line".into();
        let backend = setup.backend(Some(&spec.backend)).unwrap();
        let s = session::start(&backend, &SessionRequest { spec }).unwrap();
        s.send("hi").unwrap();
        while !matches!(
            s.events().recv_timeout(Duration::from_secs(5)).unwrap(),
            Event::Done(_)
        ) {}
        let stdin = fs::read_to_string(tmp.path().join("stdin")).unwrap();
        assert!(
            stdin.contains("hi") && !stdin.contains("SYS-MARKER"),
            "{h}: {stdin}"
        );
        if h == "codex" {
            let argv = fs::read_to_string(tmp.path().join("argv")).unwrap();
            let argv: Vec<&str> = argv.split('\0').collect();
            let at = argv
                .iter()
                .position(|a| a.starts_with("developer_instructions="))
                .unwrap_or_else(|| panic!("{argv:?}"));
            assert_eq!(argv[at - 1], "-c");
            let value: toml::Value = toml::from_str(argv[at]).unwrap();
            assert_eq!(
                value["developer_instructions"].as_str(),
                Some("SYS-MARKER \"quoted\"\nsecond line")
            );
        } else {
            let config = fs::read_to_string(tmp.path().join("serve-config")).unwrap();
            let config: serde_json::Value = serde_json::from_str(&config).unwrap();
            let file = config["instructions"][0].as_str().unwrap();
            assert!(fs::read_to_string(file).unwrap().starts_with("SYS-MARKER"));
        }
        s.close();
    }
}

fn wait_until(ok: impl Fn() -> bool, what: &str) {
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while !ok() {
        assert!(std::time::Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// OpenCode's own server: started once for a chat, stopped with it; a server that never says
/// where it listens and a turn that never answers each end in one plain sentence.
#[test]
fn opencode_runs_on_a_private_server_that_ends_with_the_chat() {
    let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    std::env::set_var("HOME", tmp.path());
    for key in [
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
    ] {
        std::env::remove_var(key)
    }
    let ws = Workspace::at(tmp.path());
    prism_core::init::init(tmp.path()).unwrap();
    let bin = tmp.path().join("opencode-fake");
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\n{SERVE}msg=$(cat)\ncase $msg in *silent*) exec sleep 30;; esac\necho '{{\"type\":\"step_start\",\"sessionID\":\"s1\"}}'\necho '{{\"type\":\"text\",\"part\":{{\"text\":\"ok\"}}}}'\necho '{{\"type\":\"step_finish\",\"part\":{{\"reason\":\"stop\",\"tokens\":{{\"input\":1}}}}}}'\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("PRISM_OPENCODE_BIN", &bin);
    std::env::set_var("PRISM_OPENCODE_START_SECS", "2");
    std::env::set_var("PRISM_OPENCODE_FIRST_EVENT_SECS", "2");
    let mut cfg = Config::default();
    cfg.sandbox.enabled = false;
    cfg.sandbox.fail_if_unavailable = false;
    let setup = Setup::from_config(cfg);
    let spec = setup.spec(
        &ws,
        Overrides {
            model: Some("opencode:cloud/swift"),
            tools: Some(&["Read".into()]),
            ..Default::default()
        },
    );
    let turn = |b: &std::sync::Arc<dyn prism_core::backend::Backend>, prompt: &str| {
        b.start_turn(&TurnRequest {
            spec: spec.clone(),
            prompt: prompt.into(),
        })
        .map(|t| t.events.into_iter().collect::<Vec<_>>())
    };
    // A chat: two turns, one server, gone when the chat ends.
    let backend = setup.backend(Some(&spec.backend)).unwrap();
    for _ in 0..2 {
        let events = turn(&backend, "hi").unwrap();
        assert!(
            matches!(events.last(), Some(Event::Done(d)) if !d.is_error),
            "{events:?}"
        );
    }
    let first = serves(tmp.path());
    assert_eq!(first.len(), 1);
    assert!(alive(&first[0]));
    drop(backend);
    wait_until(|| !alive(&first[0]), "the server stopped with the chat");

    // A turn that never answers: stopped with one plain sentence, its server with it.
    let backend = setup.backend(Some(&spec.backend)).unwrap();
    let events = turn(&backend, "silent").unwrap();
    let said: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::Error { message } => Some(message.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(said.len(), 1, "{events:?}");
    assert!(
        said[0].starts_with("OpenCode gave no answer within 2 seconds"),
        "{said:?}"
    );
    let pid = serves(tmp.path()).last().cloned().unwrap();
    wait_until(|| !alive(&pid), "a stuck turn's server stopped");
    // The next turn starts a new one.
    let events = turn(&backend, "hi").unwrap();
    assert!(
        matches!(events.last(), Some(Event::Done(d)) if !d.is_error),
        "{events:?}"
    );
    assert_eq!(serves(tmp.path()).len(), 3);
    drop(backend);

    // A server that never says where it listens: not waited on for ever, and not left running.
    fs::write(tmp.path().join("stall-serve"), "").unwrap();
    let backend = setup.backend(Some(&spec.backend)).unwrap();
    let err = turn(&backend, "hi").err().unwrap().to_string();
    assert!(
        err.starts_with("OpenCode did not start within 2 seconds"),
        "{err}"
    );
    let pid = serves(tmp.path()).last().cloned().unwrap();
    wait_until(|| !alive(&pid), "a stalled server stopped");
    for key in [
        "PRISM_OPENCODE_BIN",
        "PRISM_OPENCODE_START_SECS",
        "PRISM_OPENCODE_FIRST_EVENT_SECS",
    ] {
        std::env::remove_var(key)
    }
}

/// Stop on OpenCode interrupts the session's run on its server before the server is stopped
/// (killing the client alone left the server writing the stopped answer on).
#[test]
fn stop_interrupts_opencodes_run_on_its_server() {
    use std::io::{Read, Write};
    let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    std::env::set_var("HOME", tmp.path());
    for key in [
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
    ] {
        std::env::remove_var(key)
    }
    // The server's address is this test's own listener, which keeps what it is asked.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (asked_tx, asked) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { return };
            let mut buf = [0u8; 2048];
            let n = conn.read(&mut buf).unwrap_or(0);
            let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
            let _ = asked_tx.send(String::from_utf8_lossy(&buf[..n]).to_string());
        }
    });
    let ws = Workspace::at(tmp.path());
    prism_core::init::init(tmp.path()).unwrap();
    let bin = tmp.path().join("opencode-fake");
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\nif [ \"$1\" = serve ]; then echo \"server listening on http://127.0.0.1:{port}\"; exec sleep 60; fi\ncat > /dev/null\necho '{{\"type\":\"step_start\",\"sessionID\":\"ses_s9\"}}'\nexec sleep 15\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("PRISM_OPENCODE_BIN", &bin);
    let mut cfg = Config::default();
    cfg.sandbox.enabled = false;
    cfg.sandbox.fail_if_unavailable = false;
    let setup = Setup::from_config(cfg);
    let spec = setup.spec(
        &ws,
        Overrides {
            model: Some("opencode:cloud/swift"),
            tools: Some(&["Read".into()]),
            ..Default::default()
        },
    );
    let backend = setup.backend(Some(&spec.backend)).unwrap();
    let s = session::start(&backend, &SessionRequest { spec }).unwrap();
    s.send("write a long story").unwrap();
    let next = || s.events().recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(next(), Event::Init { .. }));
    s.interrupt();
    assert!(matches!(next(), Event::Interrupted { .. }));
    let request = asked.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        request.starts_with("POST /api/session/ses_s9/interrupt HTTP/1.1"),
        "{request}"
    );
    assert!(request.contains("Authorization: Basic "), "{request}");
    s.close();
    std::env::remove_var("PRISM_OPENCODE_BIN");
}
