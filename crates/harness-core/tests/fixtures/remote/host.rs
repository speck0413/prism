//! A pretend remote host for the front-end tests: a directory on this machine, a fake `ssh` that
//! runs only `harness rpc` there (with `$HOME` set to it), and a project folder on it. Included
//! by path into the tests of each front end (`#[path = ".../host.rs"] mod host;`).
//!
//! The tests set the process environment (the caller holds its own lock), so the real `ssh`
//! client code runs unchanged against the fake. Claude is whatever fake the caller's tests
//! already installed (`HARNESS_CLAUDE_BIN`); the pretend host inherits it. No real ssh or claude
//! ever runs.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const SSH: &str = include_str!("ssh");
pub const SCP: &str = include_str!("scp");

pub struct FakeHost {
    pub dir: tempfile::TempDir,
}

impl FakeHost {
    /// `harness`: the built binary the pretend host runs for `harness rpc`.
    pub fn new(harness: &Path) -> FakeHost {
        let h = FakeHost {
            dir: tempfile::tempdir().unwrap(),
        };
        for d in ["bin", "rbin", "rhome", "rroot", "state"] {
            std::fs::create_dir_all(h.p(d)).unwrap();
        }
        for (name, text) in [("ssh", SSH), ("scp", SCP)] {
            let f = h.p(&format!("bin/{name}"));
            std::fs::write(&f, text).unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::os::unix::fs::symlink(harness, h.p("rbin/harness")).unwrap();
        std::fs::create_dir_all(h.proj()).unwrap();
        let out = Command::new(harness)
            .arg("init")
            .current_dir(h.proj())
            .env("HARNESS_STATE_DIR", h.p("state"))
            .env("HARNESS_LINK_DIR", h.p("links"))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(out.status.success(), "init: {out:?}");
        h
    }

    pub fn p(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// The project folder on the pretend host.
    pub fn proj(&self) -> PathBuf {
        self.p("rhome/proj")
    }

    pub fn target(&self) -> String {
        format!("fakehost:{}", self.proj().display())
    }

    /// Point this process at the pretend host: ssh and scp are the fakes, the per-user state
    /// directory is private.
    pub fn set_env(&self) {
        std::env::set_var("HARNESS_SSH_BIN", self.p("bin/ssh"));
        std::env::set_var("HARNESS_SCP_BIN", self.p("bin/scp"));
        std::env::set_var("FAKE_REMOTE_ROOT", self.p("rroot"));
        std::env::set_var("FAKE_REMOTE_HOME", self.p("rhome"));
        std::env::set_var("FAKE_REMOTE_BIN", self.p("rbin"));
        std::env::set_var("HARNESS_STATE_DIR", self.p("state"));
        std::env::set_var("HARNESS_LINK_DIR", self.p("links"));
        std::env::set_var("HARNESS_NO_TMUX", "1");
        std::env::remove_var("HARNESS_REMOTE_BIN");
    }

    /// A harness command run in the project on the host (not through ssh).
    pub fn run(&self, harness: &Path, args: &[&str]) -> String {
        let out = Command::new(harness)
            .args(args)
            .current_dir(self.proj())
            .env("HARNESS_STATE_DIR", self.p("state"))
            .env("HARNESS_LINK_DIR", self.p("links"))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Kill every open connection to the host, as a dropped Wi-Fi would.
    pub fn cut(&self) {
        let dir = self.p("rroot/conns");
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let pid = e.file_name().to_string_lossy().into_owned();
            let _ = Command::new("kill").args(["-9", &pid]).status();
            let _ = std::fs::remove_file(e.path());
        }
    }

    /// While down, every new connection is refused (the host is unreachable).
    pub fn set_down(&self, down: bool) {
        let f = self.p("rroot/down");
        if down {
            std::fs::write(f, "").unwrap();
        } else {
            let _ = std::fs::remove_file(f);
        }
    }

    pub fn live_dir(&self, id: &str) -> PathBuf {
        self.proj().join(".harness/runs/live").join(id)
    }

    /// The newest session id on the host, once there is one.
    pub fn session_id(&self) -> Option<String> {
        let mut ids: Vec<String> = std::fs::read_dir(self.proj().join(".harness/runs/live"))
            .ok()?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        ids.sort();
        ids.pop()
    }

    /// The texts of the events the holder has logged for session `id`.
    pub fn texts(&self, id: &str) -> Vec<String> {
        std::fs::read_to_string(self.live_dir(id).join("events.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|e| e["event"]["type"] == "text")
            .filter_map(|e| e["event"]["text"].as_str().map(String::from))
            .collect()
    }

    /// Ask every holder to stop, so none outlives the temp dir.
    pub fn stop_all(&self) {
        if let Ok(rd) = std::fs::read_dir(self.proj().join(".harness/runs/live")) {
            for e in rd.flatten() {
                use std::io::Write;
                let _ = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(e.path().join("control"))
                    .and_then(|mut f| writeln!(f, "stop"));
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

impl Drop for FakeHost {
    fn drop(&mut self) {
        self.stop_all();
    }
}

/// Poll `f` until it gives Some, or panic after `secs`.
pub fn poll_for<T>(what: &str, secs: u64, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}
