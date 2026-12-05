//! Shared fixture for the remote and rpc tests. The remote host is a directory on this machine: a
//! fake `ssh` runs the one command a client may send (`harness rpc`, or its install path) with
//! `$HOME` set to it. The Claude CLI is always a fake script; no real ssh or claude is ever started.
#![allow(dead_code)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

/// Live-session fake claude: answers `echo <text>`; `slow` waits for one more queued line.
pub const LIVE_FAKE: &str = r#"#!/bin/bash
D="$HARNESS_TEST_DIR"
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
if [ "$1" = "auth" ]; then
  if [ -f "$D/loggedout" ]; then echo '{"loggedIn":false}'; else echo '{"loggedIn":true}'; fi
  exit 0
fi
if [ -n "$HARNESS_PROBE" ]; then
  echo '{"type":"system","subtype":"init","session_id":"probe","model":"m","tools":["Task"],"agents":["Explore","general-purpose"],"mcp_servers":[]}'
  exit 0
fi
n=$(( $(cat "$D/starts" 2>/dev/null || echo 0) + 1 ))
echo $n > "$D/starts"
printf '%s\0' "$@" > "$D/argv.$n"
sid="live-$n"
inited=0
content() { printf '%s' "$1" | sed 's/.*"content":"\([^"]*\)".*/\1/'; }
while IFS= read -r line; do
  text=$(content "$line")
  if [ $inited = 0 ]; then
    echo '{"type":"system","subtype":"init","session_id":"'$sid'","model":"fake","tools":[],"mcp_servers":[]}'
    inited=1
  fi
  if [ "$text" = slow ]; then
    echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"sleep"}}],"usage":{}}}'
    if IFS= read -r -t 10 more; then
      more=$(content "$more")
      reply="handled slow and $more"
    else
      reply="handled slow"
    fi
  else
    reply="echo $text"
  fi
  echo '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$reply"'"}],"usage":{}}}'
  echo '{"type":"result","session_id":"'$sid'","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.01,"usage":{"input_tokens":10,"output_tokens":5},"result":"x"}'
done
"#;

/// Fake ssh: drops its options, logs the call, and runs only what a client may send. The remote
/// command is matched as a whole string and never handed to a shell: `harness rpc` (harness on the
/// pretend host's PATH), `~/.local/bin/harness rpc`, `%LOCALAPPDATA%\harness\harness.exe rpc`
/// (as `AppData/Local/harness/harness.exe` under the host's home), or `$FAKE_REMOTE_CUSTOM rpc`.
/// The fixed install-time probes are the only other commands. Host `nopass` fails like a
/// password-only host. With `$FAKE_SSH_DROP_AFTER=N` the connection dies after N session events.
pub const SSH: &str = r#"#!/bin/sh
echo "$*" >> "$FAKE_REMOTE_ROOT/ssh.log"
while [ $# -gt 0 ]; do
  case "$1" in
    -o|-p|-i|-l|-F) shift 2;;
    -*) shift;;
    *) break;;
  esac
done
host="$1"; shift
if [ "$host" = nopass ]; then
  echo "$host: Permission denied (publickey,password)." >&2
  exit 255
fi
cmd="$*"
export HOME="$FAKE_REMOTE_HOME"
PATH="$FAKE_REMOTE_BIN:/usr/bin:/bin"
cd "$HOME" || exit 1
serve() {
  if [ ! -x "$1" ]; then echo "fake host: $1: not found" >&2; exit 127; fi
  if [ -z "$FAKE_SSH_DROP_AFTER" ]; then exec "$@"; fi
  fifo="$FAKE_REMOTE_ROOT/fifo.$$"
  mkfifo "$fifo"
  exec 3<&0
  "$@" <&3 >"$fifo" &
  pid=$!
  n=0
  while IFS= read -r line; do
    printf '%s\n' "$line"
    case "$line" in
      *session.event*) n=$((n+1)); [ "$n" -ge "$FAKE_SSH_DROP_AFTER" ] && break;;
    esac
  done < "$fifo"
  kill "$pid" 2>/dev/null
  rm -f "$fifo"
  exit 255
}
case "$cmd" in
  'harness rpc')
    h=$(command -v harness) || { echo "fake host: harness: command not found" >&2; exit 127; }
    serve "$h" rpc;;
  '~/.local/bin/harness rpc') serve "$HOME/.local/bin/harness" rpc;;
  '%LOCALAPPDATA%\harness\harness.exe rpc') serve "$HOME/AppData/Local/harness/harness.exe" rpc;;
  "$FAKE_REMOTE_CUSTOM rpc") serve "$FAKE_REMOTE_CUSTOM" rpc;;
  'uname -sm') exec uname -sm;;
  'mkdir -p .local/bin'|'chmod +x .local/bin/harness.new && mv -f .local/bin/harness.new .local/bin/harness') exec sh -c "$cmd";;
  'cmd /c echo %PROCESSOR_ARCHITECTURE%')
    [ -n "$FAKE_WINDOWS_ARCH" ] && { echo "$FAKE_WINDOWS_ARCH"; exit 0; }
    echo "fake host: cmd: command not found" >&2; exit 127;;
  'cmd /c'*) echo "fake host: cmd: command not found" >&2; exit 127;;
  *) echo "fake host: unexpected command: $cmd" >&2; exit 99;;
esac
"#;

/// Fake scp: `scp [options] src host:dst`, dst relative to the pretend host's home.
pub const SCP: &str = r#"#!/bin/sh
echo "$*" >> "$FAKE_REMOTE_ROOT/scp.log"
while [ $# -gt 0 ]; do
  case "$1" in
    -o|-P|-i|-F) shift 2;;
    --) shift; break;;
    -*) shift;;
    *) break;;
  esac
done
src="$1"; dst="${2#*:}"
cp "$src" "$FAKE_REMOTE_HOME/$dst"
"#;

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
        let fp = t.p("cache/harness");
        std::fs::create_dir_all(&fp).unwrap();
        std::fs::write(
            fp.join("cli-fingerprints.jsonl"),
            "{\"label\":\"Claude Code\",\"cli_version\":\"9.9.9\",\"model\":\"seed\",\"input_total\":1,\"ts\":\"t\"}\n",
        )
        .unwrap();
        // The pretend host has harness on its PATH, and `claude --version` works via the env.
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_harness"), t.p("rbin/harness")).unwrap();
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
        let mut c = Command::new(env!("CARGO_BIN_EXE_harness"));
        c.args(args)
            .current_dir(cwd)
            .env("HARNESS_CLAUDE_BIN", self.p("bin/claude"))
            .env("HARNESS_TEST_DIR", self.p("t"))
            .env("HARNESS_NO_TMUX", "1")
            .env("HARNESS_SSH_BIN", self.p("bin/ssh"))
            .env("HARNESS_SCP_BIN", self.p("bin/scp"))
            .env("FAKE_REMOTE_ROOT", self.p("rroot"))
            .env("FAKE_REMOTE_HOME", self.p("rhome"))
            .env("FAKE_REMOTE_BIN", self.p("rbin"))
            .env("HARNESS_STATE_DIR", self.p("state"))
            .env(
                "HARNESS_CATALOGUE_URL",
                format!("file://{}", self.p("catalogue.json").display()),
            )
            .env("XDG_CACHE_HOME", self.p("cache"))
            .env("HARNESS_CLAUDE_VERSIONS", self.p("versions"));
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

    /// A local harness command in the local workspace.
    pub fn ok(&self, args: &[&str]) -> String {
        self.ok_in(&self.ws(), args)
    }

    pub fn spawn(&self, cwd: &Path, args: &[&str]) -> Proc {
        let mut child = self
            .cmd(cwd, args)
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
        root.join(".harness/runs/live").join(id)
    }

    pub fn events(&self, root: &Path, id: &str) -> Vec<serde_json::Value> {
        std::fs::read_to_string(self.live_dir(root, id).join("events.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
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
        std::fs::read_to_string(self.p("t/starts")).map_or(0, |s| s.trim().parse().unwrap())
    }
}

impl Drop for T {
    /// Ask every holder to stop so none outlives the temp dir.
    fn drop(&mut self) {
        for root in [self.ws(), self.proj()] {
            if let Ok(rd) = std::fs::read_dir(root.join(".harness/runs/live")) {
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
