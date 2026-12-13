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

#[test]
fn chat_and_run_through_discovered_routes() {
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
        fs::write(&bin,format!("#!/bin/sh\necho \"$* $CODEX_HOME\" >> args\nmsg=$(cat)\necho '{start}'\ncase $msg in *wait*) exec sleep 15;; esac\necho '{finish}'\n")).unwrap();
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
            assert!(
                matches!(events.last(),Some(Event::Done(d)) if d.usage.input_tokens==8 && d.usage.output_tokens==4 && d.usage.cache_read_tokens==2),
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
                "opencode" => assert!(
                    a.contains("run")
                        && a.contains("cloud/claude-sonnet")
                        && a.contains("--format json")
                        && a.contains("--standalone"),
                    "{a}"
                ),
                _ => assert!(
                    a.contains("--provider openai-codex --model swift --thinking high"),
                    "{a}"
                ),
            }
            if backend.capabilities().resume {
                assert_eq!(a.contains("s1"), n == 1);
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
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::GuardTripped { .. })),
            "{events:?}"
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
        s.close();
    }
}
