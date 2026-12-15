//! Shared fixture for the remote and rpc tests. The remote host is a directory on this machine: a
//! fake `ssh` runs the one command a client may send (`prism rpc`, or its install path) with
//! `$HOME` set to it. The Claude CLI is always a fake script; no real ssh or claude is ever started.
#![allow(dead_code)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

/// Live-session fake claude: answers `echo <text>`; `slow` waits for one more queued line.
pub const LIVE_FAKE: &str = include_str!("../../../prism-core/tests/fixtures/remote/claude");

/// Fake ssh (see the script): runs only what a client may send, never a shell.
pub const SSH: &str = include_str!("../../../prism-core/tests/fixtures/remote/ssh");

/// Fake scp: `scp [options] src host:dst`, dst relative to the pretend host's home.
pub const SCP: &str = include_str!("../../../prism-core/tests/fixtures/remote/scp");

pub fn make_executable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Poll `f` until it returns Some, or panic after 15 s.
pub fn poll<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The lines of an events.jsonl as JSON. The last line may still be mid-write, so one that does
/// not parse yet is left out; a line that does not parse anywhere else is a real failure.
pub fn parse_events(body: &str) -> Vec<serde_json::Value> {
    let lines: Vec<&str> = body.lines().collect();
    let mut out = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        match serde_json::from_str(l) {
            Ok(v) => out.push(v),
            Err(_) if i + 1 == lines.len() => {}
            Err(e) => panic!("events.jsonl line {} does not parse: {e}", i + 1),
        }
    }
    out
}

#[test]
fn a_last_events_line_still_being_written_is_left_out() {
    assert_eq!(parse_events("{\"a\":1}\n{\"b\":\"x").len(), 1);
    assert_eq!(parse_events("{\"a\":1}\n{\"b\":2}\n").len(), 2);
}

#[test]
#[should_panic(expected = "line 1 does not parse")]
fn a_bad_line_before_the_last_one_still_fails() {
    parse_events("{\"a\":\n{\"b\":2}\n");
}

pub struct T {
    pub dir: tempfile::TempDir,
    pub extra_env: Vec<(String, String)>,
    pub removed_env: Vec<String>,
}

pub struct Proc {
    pub child: Child,
    pub stdin: Option<ChildStdin>,
    pub lines: Receiver<String>,
    pub seen: String,
}

impl Proc {
    pub fn send(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
    }
    pub fn wait_for(&mut self, needle: &str) -> String {
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(15))
                .unwrap_or_else(|_| {
                    panic!("timed out waiting for {needle:?}; saw:\n{}", self.seen)
                });
            self.seen.push_str(&line);
            self.seen.push('\n');
            if line.contains(needle) {
                return line;
            }
        }
    }
    /// Everything until the process ends, with its exit status.
    pub fn finish(mut self) -> (String, bool) {
        drop(self.stdin.take());
        let end = Instant::now() + Duration::from_secs(15);
        let status = loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                break s;
            }
            assert!(
                Instant::now() < end,
                "process did not end; saw:\n{}",
                self.seen
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        while let Ok(l) = self.lines.recv_timeout(Duration::from_millis(200)) {
            self.seen.push_str(&l);
            self.seen.push('\n');
        }
        (self.seen, status.success())
    }
}

impl T {
    pub fn new() -> Self {
        let t = Self {
            dir: tempfile::tempdir().unwrap(),
            extra_env: Vec::new(),
            removed_env: Vec::new(),
        };
        for d in ["bin", "rbin", "rhome", "t", "ws", "state", "rroot"] {
            std::fs::create_dir_all(t.p(d)).unwrap();
        }
        for (name, text) in [("claude", LIVE_FAKE), ("ssh", SSH), ("scp", SCP)] {
            std::fs::write(t.p(&format!("bin/{name}")), text).unwrap();
            make_executable(&t.p(&format!("bin/{name}")));
        }
        std::fs::write(t.p("catalogue.json"), "{}").unwrap();
        let fp = t.p("cache/prism");
        std::fs::create_dir_all(&fp).unwrap();
        std::fs::write(
            fp.join("cli-fingerprints.jsonl"),
            "{\"label\":\"Claude Code\",\"cli_version\":\"9.9.9\",\"model\":\"seed\",\"input_total\":1,\"ts\":\"t\"}\n",
        )
        .unwrap();
        // The pretend host has prism on its PATH, and `claude --version` works via the env.
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_prism"), t.p("rbin/prism")).unwrap();
        t.run(&t.ws(), &["init"]);
        std::fs::create_dir_all(t.proj()).unwrap();
        t.run(&t.proj(), &["init"]);
        t
    }

    pub fn p(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
    pub fn ws(&self) -> PathBuf {
        self.p("ws")
    }
    /// The project directory on the pretend remote host.
    pub fn proj(&self) -> PathBuf {
        self.p("rhome/proj")
    }
    pub fn target(&self) -> String {
        format!("fakehost:{}", self.proj().display())
    }

    pub fn cmd(&self, cwd: &Path, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_prism"));
        c.args(args)
            .current_dir(cwd)
            .env("PRISM_CLAUDE_BIN", self.p("bin/claude"))
            .env("PRISM_TEST_DIR", self.p("t"))
            .env("PRISM_NO_TMUX", "1")
            .env("PRISM_SSH_BIN", self.p("bin/ssh"))
            .env("PRISM_SCP_BIN", self.p("bin/scp"))
            .env("FAKE_REMOTE_ROOT", self.p("rroot"))
            .env("FAKE_REMOTE_HOME", self.p("rhome"))
            .env("FAKE_REMOTE_BIN", self.p("rbin"))
            .env("PRISM_STATE_DIR", self.p("state"))
            .env("PRISM_LINK_DIR", self.p("links"))
            .env("PRISM_TRUST_DIR", self.p("trust"))
            .env(
                "PRISM_CATALOGUE_URL",
                format!("file://{}", self.p("catalogue.json").display()),
            )
            .env("XDG_CACHE_HOME", self.p("cache"))
            // Never the real tailscale: a test that wants one sets its own fake.
            .env("PRISM_TAILSCALE", self.p("no-tailscale"))
            .env("PRISM_CLAUDE_VERSIONS", self.p("versions"));
        // Never let a real `claude` on the developer's PATH leak into a test.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let clean: Vec<PathBuf> = std::env::split_paths(&path)
            .filter(|d| !d.join("claude").exists())
            .collect();
        c.env("PATH", std::env::join_paths(clean).unwrap());
        for (k, v) in &self.extra_env {
            c.env(k, v);
        }
        for k in &self.removed_env {
            c.env_remove(k);
        }
        c
    }

    /// Make this process look like a client of the pretend host: the environment a `cmd` gets.
    /// The caller holds a lock for the whole test; environment variables are process-wide.
    pub fn apply_env(&self) {
        for (k, v) in self.cmd(&self.ws(), &[]).get_envs() {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }

    pub fn run(&self, cwd: &Path, args: &[&str]) -> Output {
        self.cmd(cwd, args).stdin(Stdio::null()).output().unwrap()
    }

    pub fn ok_in(&self, cwd: &Path, args: &[&str]) -> String {
        let out = self.run(cwd, args);
        assert!(
            out.status.success(),
            "{args:?}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A local prism command in the local workspace.
    pub fn ok(&self, args: &[&str]) -> String {
        self.ok_in(&self.ws(), args)
    }

    pub fn spawn(&self, cwd: &Path, args: &[&str]) -> Proc {
        self.spawn_cmd(self.cmd(cwd, args))
    }

    pub fn spawn_cmd(&self, mut cmd: Command) -> Proc {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let (tx, lines) = std::sync::mpsc::channel();
        let tx2 = tx.clone();
        std::thread::spawn(move || {
            for l in std::io::BufRead::lines(std::io::BufReader::new(stdout)).map_while(|l| l.ok())
            {
                let _ = tx.send(l);
            }
        });
        std::thread::spawn(move || {
            for l in std::io::BufRead::lines(std::io::BufReader::new(stderr)).map_while(|l| l.ok())
            {
                let _ = tx2.send(l);
            }
        });
        Proc {
            child,
            stdin,
            lines,
            seen: String::new(),
        }
    }

    /// Start a local detached session and return its id.
    pub fn start(&self) -> String {
        self.ok(&["session", "start"]).trim().to_string()
    }

    pub fn live_dir(&self, root: &Path, id: &str) -> PathBuf {
        root.join(".prism/runs/live").join(id)
    }

    pub fn events(&self, root: &Path, id: &str) -> Vec<serde_json::Value> {
        parse_events(
            &std::fs::read_to_string(self.live_dir(root, id).join("events.jsonl"))
                .unwrap_or_default(),
        )
    }

    pub fn texts(&self, root: &Path, id: &str) -> Vec<String> {
        self.events(root, id)
            .iter()
            .filter(|e| e["event"]["type"] == "text")
            .map(|e| e["event"]["text"].as_str().unwrap().to_string())
            .collect()
    }

    pub fn wait_text(&self, root: &Path, id: &str, text: &str) {
        poll(text, || {
            self.texts(root, id).iter().any(|t| t == text).then_some(())
        });
    }

    pub fn state(&self, root: &Path, id: &str) -> serde_json::Value {
        let s = std::fs::read_to_string(self.live_dir(root, id).join("state.json")).unwrap();
        serde_json::from_str(&s).unwrap()
    }

    pub fn wait_status(&self, root: &Path, id: &str, status: &str) {
        poll(status, || {
            let s = std::fs::read_to_string(self.live_dir(root, id).join("state.json")).ok()?;
            let v: serde_json::Value = serde_json::from_str(&s).ok()?;
            (v["status"] == status).then_some(())
        });
    }

    pub fn inbox(&self, root: &Path, id: &str, line: &str) {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.live_dir(root, id).join("inbox.jsonl"))
            .unwrap();
        writeln!(f, "{line}").unwrap();
    }

    pub fn fake_calls(&self) -> usize {
        std::fs::read_to_string(self.p("t/starts")).map_or(0, |s| s.trim().parse().unwrap_or(0))
    }
}

impl Drop for T {
    /// Ask every holder to stop so none outlives the temp dir.
    fn drop(&mut self) {
        for root in [self.ws(), self.proj()] {
            if let Ok(rd) = std::fs::read_dir(root.join(".prism/runs/live")) {
                for e in rd.flatten() {
                    let _ = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(e.path().join("control"))
                        .and_then(|mut f| writeln!(f, "stop"));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}
