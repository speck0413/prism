//! The parent's Claude Code session variables never reach an agent CLI, and PATH and HOME do.
#![cfg(unix)]
use prism_core::{
    backend::TurnRequest,
    config::Config,
    setup::{Overrides, Setup},
    workspace::Workspace,
};
use std::{fs, os::unix::fs::PermissionsExt};

static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

const LEAKS: [&str; 9] = [
    "CLAUDECODE",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_BRIDGE_X",
    "BRIDGE_Y",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
];
/// Set on purpose by a person: stays.
const KEPT: [&str; 2] = ["CLAUDE_CODE_OAUTH_TOKEN", "ANTHROPIC_BASE_URL"];

#[test]
fn no_backend_starts_with_the_parents_session_environment() {
    let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
    for (h, key) in [
        ("claude", None),
        ("pi", Some("pi:openai-codex/swift")),
        ("opencode", Some("opencode:cloud/gpt")),
        ("codex", Some("codex:swift")),
        ("agy", Some("agy:gem")),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("HOME", tmp.path());
        for k in LEAKS.iter().chain(KEPT.iter()) {
            std::env::set_var(k, "not-printed");
        }
        let ws = Workspace::at(tmp.path());
        prism_core::init::init(tmp.path()).unwrap();
        let bin = tmp.path().join(h);
        // The fake writes only variable NAMES.
        fs::write(
            &bin,
            "#!/bin/sh\ncase \"$1\" in --version) echo 1.0; exit 0;; esac\nenv | sed 's/=.*//' > envnames\n[ \"$1\" = serve ] && { echo 'server listening on http://127.0.0.1:4096'; exec sleep 20; }\ncat > /dev/null\n",
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var(format!("PRISM_{}_BIN", h.to_uppercase()), &bin);
        let mut cfg = Config::default();
        cfg.sandbox.enabled = false;
        cfg.sandbox.fail_if_unavailable = false;
        let setup = Setup::from_config(cfg);
        let spec = setup.spec(
            &ws,
            Overrides {
                model: key,
                tools: Some(&["Read".into()]),
                ..Default::default()
            },
        );
        let backend = setup.backend(Some(&spec.backend)).unwrap();
        let _ = backend
            .start_turn(&TurnRequest {
                spec,
                prompt: "hi".into(),
            })
            .unwrap()
            .events
            .into_iter()
            .count();
        let names = fs::read_to_string(tmp.path().join("envnames"))
            .unwrap_or_else(|_| panic!("{h}: the fake did not run"));
        let seen: Vec<&str> = names.lines().collect();
        for k in LEAKS {
            assert!(!seen.contains(&k), "{h} got {k}");
        }
        for k in KEPT.iter().chain(["PATH", "HOME"].iter()) {
            assert!(seen.contains(k), "{h} lost {k}");
        }
    }
    for k in LEAKS.iter().chain(KEPT.iter()) {
        std::env::remove_var(k);
    }
}
