//! Run this in its own test process. Both PATH and the window's Stop are process-wide.
#![cfg(target_os = "linux")]

use prism_core::config::SandboxConfig;
use prism_core::gate::{run_check, CheckResult};
use prism_core::sandbox::{gate_mode, GateMode};
use prism_core::stop;
use prism_core::workspace::Workspace;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

// A launcher that only models bubblewrap's process tree. A new session is
// started in the child when asked. There are no namespaces on a restricted CI
// host. The sandbox module also tests the real launcher where it can run.
const LAUNCHER: &str = r#"#!/bin/sh
new_session=false
while [ "$#" -gt 0 ]; do
  case "$1" in
    --new-session) new_session=true ;;
    --chdir) shift; cd "$1" || exit 1 ;;
    true) exit 0 ;;
    sh) shift; break ;;
  esac
  shift
done
echo $$ > wrapper
if "$new_session"; then /usr/bin/setsid /bin/sh "$@" & else /bin/sh "$@" & fi
wait "$!"
"#;

fn alive(pid: i32) -> bool {
    // An orphan can be dead but waiting for init to reap it.
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z "))
}

#[test]
fn stop_ends_the_sandboxed_gate_and_its_child() {
    let d = tempfile::tempdir().unwrap();
    let bin = d.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let bwrap = bin.join("bwrap");
    fs::write(&bwrap, LAUNCHER).unwrap();
    fs::set_permissions(&bwrap, fs::Permissions::from_mode(0o755)).unwrap();
    // Only the launcher is on PATH. Stop must not need a working shell.
    std::env::set_var("PATH", &bin);
    let cfg = SandboxConfig::default();
    assert_eq!(gate_mode(&cfg), GateMode::Bwrap);
    let ws = Workspace::at(d.path());
    let runner = std::thread::spawn(move || {
        let _run = stop::RunScope::enter();
        run_check(
            &ws,
            &cfg,
            "echo $$ > shell; /bin/sleep 60 & echo $! > sleeper; wait",
            &ws.root.join("log"),
            Duration::from_secs(20),
        )
    });
    let pid = |file| {
        fs::read_to_string(d.path().join(file))
            .ok()?
            .trim()
            .parse::<i32>()
            .ok()
    };
    let start = Instant::now();
    while pid("sleeper").is_none() {
        assert!(
            !runner.is_finished() && start.elapsed() < Duration::from_secs(10),
            "gate never started: {:?}",
            fs::read_to_string(d.path().join("log"))
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let pids = ["wrapper", "shell", "sleeper"].map(|f| pid(f).unwrap());
    assert!(pids.iter().copied().all(alive));
    // SAFETY: these queries only read the IDs of the processes we just started.
    let groups = pids.map(|p| unsafe { libc::getpgid(p) });
    let session = unsafe { libc::getsid(pids[1]) };
    stop::cancel();
    let start = Instant::now();
    while pids.iter().copied().any(alive) && start.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let left: Vec<_> = pids.into_iter().filter(|&p| alive(p)).collect();
    for &pid in &left {
        // SAFETY: clean up only our own child processes on a failed assertion.
        assert!(pid > 1);
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
    }
    let result = runner.join().unwrap().unwrap();
    assert!(
        left.is_empty(),
        "still running after Stop: {left:?}, groups {groups:?}"
    );
    assert_eq!(groups, [pids[0]; 3], "one tracked process group");
    assert_eq!(session, pids[0], "the gate has its own session");
    assert_eq!(result, CheckResult::Exit(-1));
}
