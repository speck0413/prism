//! Real-CLI check that the sandbox starts in a deep run folder and writes outside it are refused.
//! Costs a few tenths of a cent (haiku) and needs `claude`, bwrap and socat, so it is ignored:
//! `cargo test -p harness-core --test sandbox_e2e -- --ignored`.
#![cfg(unix)]

use harness_core::config::SandboxConfig;
use harness_core::sandbox::{self, Availability, Plan};
use harness_core::workspace::Workspace;
use std::process::{Command, Stdio};

#[test]
#[ignore = "calls the real claude CLI (haiku, well under a cent)"]
fn the_sandbox_starts_in_a_deep_workspace_and_refuses_writes_outside() {
    let avail = sandbox::detect();
    if !matches!(avail, Availability::Active { .. }) {
        eprintln!("no sandbox on this machine; nothing to check");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let root = base
        .path()
        .join("runs")
        .join("a-deep-run-folder-name-x")
        .join("workspace-z");
    std::fs::create_dir_all(&root).unwrap();
    let ws = Workspace::at(&root);
    let call = harness_core::tmp::CallTmp::new(&ws);
    let tmp = call.env_path().to_path_buf();
    assert!(tmp.as_os_str().len() < 60, "{tmp:?}");
    let plan = Plan::resolve(&SandboxConfig::default(), &ws, &avail).unwrap();
    assert!(plan.settings()["failIfUnavailable"] == true);
    let settings = serde_json::json!({"sandbox": plan.settings()}).to_string();
    let outside = base.path().join("outside.txt");
    let prompt = format!(
        "Run exactly one Bash command: echo hi > {}; echo done. Reply with its raw output.",
        outside.display()
    );
    let out = Command::new("claude")
        .args([
            "-p",
            "--model",
            "haiku",
            "--allowedTools",
            "Bash(*)",
            "--max-budget-usd",
            "0.05",
        ])
        .args(["--settings", &settings, &prompt])
        .current_dir(&root)
        .env("TMPDIR", &tmp)
        .stdin(Stdio::null())
        .output()
        .expect("claude runs");
    let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
    assert!(!text.contains("failed to initialize"), "{text}");
    assert!(
        !outside.exists(),
        "a write outside the workspace went through: {text}"
    );
}
