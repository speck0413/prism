//! Detached sessions and remote development, end to end through the binary. The remote host is a
//! directory on this machine: a fake `ssh` runs the remote command locally with `$HOME` set to it.
//! The Claude CLI is always a fake script; no real ssh or claude is ever started.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

/// Live-session fake claude: answers `echo <text>`; `slow` waits for one more queued line.
const LIVE_FAKE: &str = r#"#!/bin/bash
D="$HARNESS_TEST_DIR"
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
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

/// Fake ssh: drops its options, logs the call, and runs the remote command string in `sh -c` with
/// `$HOME` and `$PATH` set for the pretend host. Host `nopass` fails like a password-only host.
/// With `$FAKE_SSH_DROP_AFTER=N` an attach connection dies after N output lines.
const SSH: &str = r#"#!/bin/sh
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
export HOME="$FAKE_REMOTE_HOME" PATH="$FAKE_REMOTE_BIN:$PATH"
if [ -n "$FAKE_SSH_DROP_AFTER" ]; then
  case "$cmd" in
    *"'attach'"*)
      fifo="$FAKE_REMOTE_ROOT/fifo.$$"
      mkfifo "$fifo"
      exec 3<&0
      sh -c "$cmd" <&3 >"$fifo" &
      pid=$!
      head -n "$FAKE_SSH_DROP_AFTER" < "$fifo"
      kill "$pid" 2>/dev/null
      rm -f "$fifo"
      exit 255;;
  esac
fi
exec sh -c "$cmd"
"#;

/// Fake scp: `scp [options] src host:dst`, dst relative to the pretend host's home.
const SCP: &str = r#"#!/bin/sh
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

fn make_executable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Poll `f` until it returns Some, or panic after 15 s.
fn poll<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct T {
    dir: tempfile::TempDir,
    extra_env: Vec<(String, String)>,
    removed_env: Vec<String>,
}

struct Proc {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    seen: String,
}

impl Proc {
    fn send(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
    }
    fn wait_for(&mut self, needle: &str) -> String {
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
    fn finish(mut self) -> (String, bool) {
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
    fn new() -> Self {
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

    fn p(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
    fn ws(&self) -> PathBuf {
        self.p("ws")
    }
    /// The project directory on the pretend remote host.
    fn proj(&self) -> PathBuf {
        self.p("rhome/proj")
    }
    fn target(&self) -> String {
        format!("fakehost:{}", self.proj().display())
    }

    fn cmd(&self, cwd: &Path, args: &[&str]) -> Command {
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

    fn run(&self, cwd: &Path, args: &[&str]) -> Output {
        self.cmd(cwd, args).stdin(Stdio::null()).output().unwrap()
    }

    fn ok_in(&self, cwd: &Path, args: &[&str]) -> String {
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
    fn ok(&self, args: &[&str]) -> String {
        self.ok_in(&self.ws(), args)
    }

    fn spawn(&self, cwd: &Path, args: &[&str]) -> Proc {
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
    fn start(&self) -> String {
        self.ok(&["session", "start"]).trim().to_string()
    }

    fn live_dir(&self, root: &Path, id: &str) -> PathBuf {
        root.join(".harness/runs/live").join(id)
    }

    fn events(&self, root: &Path, id: &str) -> Vec<serde_json::Value> {
        std::fs::read_to_string(self.live_dir(root, id).join("events.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn texts(&self, root: &Path, id: &str) -> Vec<String> {
        self.events(root, id)
            .iter()
            .filter(|e| e["event"]["type"] == "text")
            .map(|e| e["event"]["text"].as_str().unwrap().to_string())
            .collect()
    }

    fn wait_text(&self, root: &Path, id: &str, text: &str) {
        poll(text, || {
            self.texts(root, id).iter().any(|t| t == text).then_some(())
        });
    }

    fn state(&self, root: &Path, id: &str) -> serde_json::Value {
        let s = std::fs::read_to_string(self.live_dir(root, id).join("state.json")).unwrap();
        serde_json::from_str(&s).unwrap()
    }

    fn wait_status(&self, root: &Path, id: &str, status: &str) {
        poll(status, || {
            let s = std::fs::read_to_string(self.live_dir(root, id).join("state.json")).ok()?;
            let v: serde_json::Value = serde_json::from_str(&s).ok()?;
            (v["status"] == status).then_some(())
        });
    }

    fn inbox(&self, root: &Path, id: &str, line: &str) {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.live_dir(root, id).join("inbox.jsonl"))
            .unwrap();
        writeln!(f, "{line}").unwrap();
    }

    fn fake_calls(&self) -> usize {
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

// ---- detached sessions, local ----

#[test]
fn a_started_session_answers_inbox_lines_and_writes_the_protocol_files() {
    let t = T::new();
    let id = t.start();
    let ws = t.ws();
    let st = t.state(&ws, &id);
    assert_eq!(st["id"], id.as_str());
    assert!(st["pid"].as_u64().unwrap() > 0);
    assert!(st["heartbeat"].as_u64().unwrap() > 0);

    t.inbox(&ws, &id, r#"{"text":"hello"}"#);
    t.wait_text(&ws, &id, "echo hello");
    t.inbox(&ws, &id, "bare line");
    t.wait_text(&ws, &id, "echo bare line");

    let seqs: Vec<u64> = t
        .events(&ws, &id)
        .iter()
        .map(|e| e["seq"].as_u64().unwrap())
        .collect();
    assert!(seqs.len() >= 5, "{seqs:?}");
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "{seqs:?}");
    assert_eq!(seqs[0], 1);

    t.wait_status(&ws, &id, "idle");
    assert!(t.state(&ws, &id)["session_id"]
        .as_str()
        .unwrap()
        .starts_with("live-"));
    let list = t.ok(&["session", "list"]);
    assert!(list.contains(&id) && list.contains("idle"), "{list}");

    t.ok(&["session", "stop", &id]);
    t.wait_status(&ws, &id, "stopped");
}

#[test]
fn the_holder_outlives_the_process_that_started_it() {
    let t = T::new();
    let mut starter = t.spawn(&t.ws(), &["session", "start"]);
    let id = starter.wait_for("s1").trim().to_string();
    let _ = starter.child.kill();
    let _ = starter.child.wait();
    let ws = t.ws();
    for word in ["one", "two", "three"] {
        t.inbox(&ws, &id, &format!(r#"{{"text":"{word}"}}"#));
        t.wait_text(&ws, &id, &format!("echo {word}"));
    }
    assert_eq!(t.fake_calls(), 1, "one claude process served every message");
}

#[test]
fn a_message_sent_mid_turn_joins_the_running_turn() {
    let t = T::new();
    let id = t.start();
    let ws = t.ws();
    t.inbox(&ws, &id, r#"{"text":"slow"}"#);
    poll("tool use", || {
        t.events(&ws, &id)
            .iter()
            .any(|e| e["event"]["type"] == "tool_use")
            .then_some(())
    });
    t.inbox(&ws, &id, r#"{"text":"extra"}"#);
    t.wait_text(&ws, &id, "handled slow and extra");
}

#[test]
fn interrupt_restarts_the_turn_and_the_session_continues() {
    let t = T::new();
    let id = t.start();
    let ws = t.ws();
    t.inbox(&ws, &id, r#"{"text":"slow"}"#);
    poll("tool use", || {
        t.events(&ws, &id)
            .iter()
            .any(|e| e["event"]["type"] == "tool_use")
            .then_some(())
    });
    std::fs::write(t.live_dir(&ws, &id).join("control"), "interrupt\n").unwrap();
    poll("second claude start", || {
        (t.fake_calls() == 2).then_some(())
    });
    t.inbox(&ws, &id, r#"{"text":"after"}"#);
    t.wait_text(&ws, &id, "echo after");
}

#[test]
fn list_marks_a_session_with_an_old_heartbeat_stale() {
    let t = T::new();
    let dir = t.live_dir(&t.ws(), "sdead");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("state.json"),
        r#"{"id":"sdead","pid":1,"session_id":"","status":"working","model":"m","started":100,"updated":100,"heartbeat":100}"#,
    )
    .unwrap();
    let list = t.ok(&["session", "list"]);
    let row = list.lines().find(|l| l.starts_with("sdead")).expect(&list);
    assert!(row.contains("stale"), "{row}");
}

#[test]
fn attach_replays_from_a_sequence_then_follows_and_takes_input() {
    let t = T::new();
    let id = t.start();
    let ws = t.ws();
    t.inbox(&ws, &id, r#"{"text":"first"}"#);
    t.wait_text(&ws, &id, "echo first");
    let seen = t.events(&ws, &id).len();

    let mut a = t.spawn(
        &ws,
        &["session", "attach", &id, "--from", &seen.to_string()],
    );
    a.send("second");
    a.wait_for("echo second");
    a.send("/detach");
    let (out, ok) = a.finish();
    assert!(ok, "{out}");
    assert!(!out.contains("echo first"), "replayed too much:\n{out}");
    // Detaching leaves the session running.
    assert_ne!(t.state(&ws, &id)["status"], "stopped");

    let mut full = t.spawn(&ws, &["session", "attach", &id]);
    full.wait_for("echo first");
    full.send("/stop");
    let (out, _) = full.finish();
    assert!(out.contains("echo first"), "{out}");
    t.wait_status(&ws, &id, "stopped");
}

#[test]
fn attach_slash_interrupt_goes_to_the_control_file() {
    let t = T::new();
    let id = t.start();
    let mut a = t.spawn(&t.ws(), &["session", "attach", &id]);
    a.send("slow");
    a.wait_for("[Bash]");
    a.send("/interrupt");
    poll("second claude start", || {
        (t.fake_calls() == 2).then_some(())
    });
    let ctl = std::fs::read_to_string(t.live_dir(&t.ws(), &id).join("control")).unwrap();
    assert!(ctl.contains("interrupt"), "{ctl}");
    a.send("/detach");
    a.finish();
}

#[test]
fn chat_detached_starts_and_attaches_and_the_session_outlives_it() {
    let t = T::new();
    let mut c = t.spawn(&t.ws(), &["chat", "--detached"]);
    c.send("hello");
    c.wait_for("echo hello");
    c.send("/detach");
    let (_, ok) = c.finish();
    assert!(ok);
    let list = t.ok(&["session", "list"]);
    assert!(list.contains("idle") || list.contains("working"), "{list}");
}

#[test]
fn a_session_whose_claude_is_missing_reports_an_error_event() {
    let mut t = T::new();
    t.extra_env
        .push(("HARNESS_CLAUDE_BIN".into(), "/nonexistent/claude".into()));
    let id = t.start();
    let ws = t.ws();
    t.wait_status(&ws, &id, "error");
    let first = &t.events(&ws, &id)[0];
    assert_eq!(first["event"]["type"], "error", "{first}");
}

#[test]
fn a_session_runs_in_tmux_when_tmux_is_available() {
    if Command::new("tmux").arg("-V").output().is_err() {
        return;
    }
    let mut t = T::new();
    t.extra_env.push(("HARNESS_NO_TMUX".into(), String::new()));
    // An empty HARNESS_NO_TMUX counts as unset.
    let id = t.start();
    let ws = t.ws();
    t.inbox(&ws, &id, r#"{"text":"in tmux"}"#);
    t.wait_text(&ws, &id, "echo in tmux");
    let out = Command::new("tmux")
        .args(["has-session", "-t", &format!("harness-{id}")])
        .output()
        .unwrap();
    assert!(out.status.success(), "tmux session harness-{id} missing");
    t.ok(&["session", "stop", &id]);
    t.wait_status(&ws, &id, "stopped");
}

// ---- remote ----

#[test]
fn remote_check_reports_harness_platform_claude_and_tmux() {
    let t = T::new();
    let out = t.ok(&["remote", "check", "fakehost"]);
    assert!(
        out.contains("harness:") && out.contains(env!("CARGO_PKG_VERSION")),
        "{out}"
    );
    assert!(out.contains("platform:"), "{out}");
    assert!(out.contains("claude: 9.9.9"), "{out}");
    assert!(out.contains("tmux:"), "{out}");
    let log = std::fs::read_to_string(t.p("rroot/ssh.log")).unwrap();
    assert!(log.contains("BatchMode=yes"), "{log}");
}

#[test]
fn remote_commands_without_a_remote_harness_print_the_install_command() {
    let t = T::new();
    std::fs::remove_file(t.p("rbin/harness")).unwrap();
    let out = t.run(&t.ws(), &["remote", "init", &t.target()]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("harness remote install fakehost"), "{err}");
    let check = t.ok(&["remote", "check", "fakehost"]);
    assert!(check.contains("harness: not found"), "{check}");
}

#[test]
fn remote_install_asks_first_and_copies_only_on_yes() {
    let t = T::new();
    std::fs::remove_file(t.p("rbin/harness")).unwrap();
    let dst = t.p("rhome/.local/bin/harness");

    let mut no = t.spawn(&t.ws(), &["remote", "install", "fakehost"]);
    no.wait_for("[y/N]");
    no.send("n");
    let (_, ok) = no.finish();
    assert!(!ok);
    assert!(!dst.exists());

    let mut yes = t.spawn(&t.ws(), &["remote", "install", "fakehost"]);
    yes.wait_for("[y/N]");
    yes.send("y");
    let (out, ok) = yes.finish();
    assert!(ok, "{out}");
    assert!(dst.is_file(), "{out}");
    // The installed copy is found at ~/.local/bin even though it is not on PATH.
    let check = t.ok(&["remote", "check", "fakehost"]);
    assert!(check.contains(".local/bin/harness"), "{check}");
}

#[test]
fn remote_install_yes_skips_the_question_and_a_platform_mismatch_is_refused() {
    let t = T::new();
    std::fs::remove_file(t.p("rbin/harness")).unwrap();
    let out = t.ok(&["remote", "install", "fakehost", "--yes"]);
    assert!(out.contains("installed"), "{out}");
    assert!(t.p("rhome/.local/bin/harness").is_file());

    std::fs::remove_file(t.p("rhome/.local/bin/harness")).unwrap();
    std::fs::write(t.p("rbin/uname"), "#!/bin/sh\necho 'Plan9 vax'\n").unwrap();
    make_executable(&t.p("rbin/uname"));
    let out = t.run(&t.ws(), &["remote", "install", "fakehost", "--yes"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("Plan9 vax") && err.contains("cross-compile"),
        "{err}"
    );
    assert!(!t.p("rhome/.local/bin/harness").exists());
}

#[test]
fn remote_init_runs_init_in_the_remote_directory() {
    let t = T::new();
    let fresh = t.p("rhome/fresh");
    std::fs::create_dir_all(&fresh).unwrap();
    t.ok(&["remote", "init", &format!("fakehost:{}", fresh.display())]);
    assert!(fresh.join(".harness/harness.toml").is_file());
}

#[test]
fn remote_chat_reaches_a_detached_session_and_reattach_replays_only_what_was_missed() {
    let t = T::new();
    let mut c = t.spawn(&t.ws(), &["remote", "chat", &t.target()]);
    c.send("hello");
    c.wait_for("echo hello");
    c.send("/detach");
    let (_, ok) = c.finish();
    assert!(ok);

    let root = t.proj();
    let list = t.ok(&["remote", "sessions", &t.target()]);
    assert!(list.contains("idle") || list.contains("working"), "{list}");
    let id = list.split_whitespace().next().unwrap().to_string();

    // Typing while detached: the holder answers by itself.
    t.inbox(&root, &id, r#"{"text":"while away"}"#);
    t.wait_text(&root, &id, "echo while away");

    let mut a = t.spawn(&t.ws(), &["remote", "attach", &t.target()]);
    a.wait_for("echo while away");
    a.send("again");
    a.wait_for("echo again");
    a.send("/detach");
    let (out, ok) = a.finish();
    assert!(ok, "{out}");
    assert!(!out.contains("echo hello"), "replayed seen events:\n{out}");

    // Reusing the session: remote chat finds it instead of starting another.
    let mut c = t.spawn(&t.ws(), &["remote", "chat", &t.target()]);
    c.send("third");
    c.wait_for("echo third");
    c.send("/detach");
    c.finish();
    assert_eq!(
        t.fake_calls(),
        1,
        "one claude process for the whole conversation"
    );
    let dirs = std::fs::read_dir(root.join(".harness/runs/live"))
        .unwrap()
        .count();
    assert_eq!(dirs, 1);
    // The ssh calls used the system client with BatchMode and a single remote command argument.
    let log = std::fs::read_to_string(t.p("rroot/ssh.log")).unwrap();
    assert!(
        log.contains("-tt") && log.contains("BatchMode=yes"),
        "{log}"
    );
}

#[test]
fn a_dropped_connection_leaves_the_session_running_and_says_how_to_reattach() {
    let mut t = T::new();
    t.extra_env.push(("FAKE_SSH_DROP_AFTER".into(), "1".into()));
    let mut c = t.spawn(&t.ws(), &["remote", "chat", &t.target()]);
    c.send("hello");
    c.wait_for("connection lost");
    let (out, ok) = c.finish();
    assert!(!ok);
    assert!(
        out.contains("connection lost; the remote session keeps running."),
        "{out}"
    );
    assert!(out.contains("harness remote attach"), "{out}");
    let id = std::fs::read_dir(t.proj().join(".harness/runs/live"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .to_string_lossy()
        .into_owned();
    assert!(out.contains(&id), "{out}");
    t.inbox(&t.proj(), &id, r#"{"text":"still here"}"#);
    t.wait_text(&t.proj(), &id, "echo still here");

    // Reattach over a healthy link: the sequence saved before the drop is where replay starts.
    t.extra_env.clear();
    let mut a = t.spawn(&t.ws(), &["remote", "attach", &t.target(), &id]);
    a.wait_for("echo still here");
    a.send("/detach");
    a.finish();
}

#[test]
fn remote_chat_stops_with_a_clear_message_when_claude_is_unavailable() {
    let mut t = T::new();
    t.extra_env
        .push(("HARNESS_CLAUDE_BIN".into(), "/nonexistent/claude".into()));
    let c = t.spawn(&t.ws(), &["remote", "chat", &t.target()]);
    let (out, ok) = c.finish();
    assert!(!ok);
    assert!(out.contains("failed to start"), "{out}");
    assert!(out.contains("never copies credentials"), "{out}");
}

#[test]
fn a_host_that_needs_a_password_fails_clearly() {
    let t = T::new();
    let out = t.run(&t.ws(), &["remote", "check", "nopass"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("password") && err.contains("BatchMode"),
        "{err}"
    );
}

#[test]
fn a_host_that_looks_like_an_ssh_option_is_refused() {
    let t = T::new();
    let out = t.run(&t.ws(), &["remote", "check", "-oProxyCommand=evil"]);
    assert!(!out.status.success());
    assert!(!t.p("rroot/ssh.log").exists(), "ssh must not run");
}

#[test]
fn remote_run_detaches_a_harness_command_and_logs_its_output() {
    let t = T::new();
    t.ok_in(&t.proj(), &["task", "add", "remote task"]);
    let out = t.ok(&["remote", "run", &t.target(), "--", "task", "list"]);
    let log = out
        .lines()
        .find_map(|l| l.split_whitespace().find(|w| w.ends_with(".log")))
        .unwrap_or_else(|| panic!("no log path in: {out}"))
        .to_string();
    let path = log
        .split_once(':')
        .map_or(log.as_str(), |(_, p)| p)
        .to_string();
    assert!(path.contains(".harness/runs/remote-"), "{path}");
    poll("log content", || {
        std::fs::read_to_string(&path)
            .ok()
            .filter(|s| s.contains("remote task"))
    });
    let shown = t.ok(&["remote", "logs", &t.target()]);
    assert!(shown.contains("remote task"), "{shown}");
}

// ---- fixes found in real ssh tests ----

#[test]
fn remote_check_uses_the_backends_claude_resolution_and_names_the_path() {
    let mut t = T::new();
    // No env override and nothing on PATH: claude only lives in the remote ~/.local/bin.
    t.removed_env.push("HARNESS_CLAUDE_BIN".into());
    let out = t.ok(&["remote", "check", "fakehost"]);
    assert!(out.contains("claude: not found"), "{out}");

    std::fs::create_dir_all(t.p("rhome/.local/bin")).unwrap();
    std::fs::copy(t.p("bin/claude"), t.p("rhome/.local/bin/claude")).unwrap();
    make_executable(&t.p("rhome/.local/bin/claude"));
    let out = t.ok(&["remote", "check", "fakehost"]);
    assert!(
        out.contains("claude: 9.9.9") && out.contains(".local/bin/claude"),
        "{out}"
    );

    // The newest file in the versions directory is used when ~/.local/bin has none.
    std::fs::remove_file(t.p("rhome/.local/bin/claude")).unwrap();
    std::fs::create_dir_all(t.p("versions")).unwrap();
    std::fs::copy(t.p("bin/claude"), t.p("versions/2.1.5")).unwrap();
    make_executable(&t.p("versions/2.1.5"));
    let out = t.ok(&["remote", "check", "fakehost"]);
    assert!(
        out.contains("claude: 9.9.9") && out.contains("versions/2.1.5"),
        "{out}"
    );

    // A workspace `[backends.claude] cli` wins, and `check HOST:PATH` reads it.
    std::fs::copy(t.p("bin/claude"), t.p("rhome/custom-claude")).unwrap();
    make_executable(&t.p("rhome/custom-claude"));
    let cfg = t.proj().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    let custom = t.p("rhome/custom-claude");
    let edited = text.replace(
        "cli = \"latest\"",
        &format!("cli = \"{}\"", custom.display()),
    );
    assert_ne!(edited, text);
    std::fs::write(&cfg, edited).unwrap();
    let out = t.ok(&["remote", "check", &t.target()]);
    assert!(
        out.contains("claude: 9.9.9") && out.contains("custom-claude"),
        "{out}"
    );
}

#[test]
fn which_claude_prints_the_resolved_path_and_version() {
    let t = T::new();
    let out = t.ok_in(&t.proj(), &["which-claude"]);
    assert!(
        out.contains("claude.path=") && out.contains("claude.version=9.9.9"),
        "{out}"
    );
}

fn seq_saved(t: &T) -> Option<u64> {
    let s = std::fs::read_to_string(t.p("state/remote-seq.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&s).ok()?;
    v.as_object()?.values().next()?.as_u64()
}

#[test]
fn a_hard_killed_attach_still_reattaches_after_the_last_seen_event() {
    let t = T::new();
    let mut c = t.spawn(&t.ws(), &["remote", "chat", &t.target()]);
    c.send("one");
    c.wait_for("echo one");
    c.send("two");
    c.wait_for("echo two");
    let id = std::fs::read_dir(t.proj().join(".harness/runs/live"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .to_string_lossy()
        .into_owned();
    // Wait until the saved seq covers every event the holder wrote, then kill without cleanup.
    let total = poll("both turns done", || {
        let n = t.events(&t.proj(), &id).len() as u64;
        (t.events(&t.proj(), &id)
            .iter()
            .any(|e| e["event"]["type"] == "done")
            && n > 0)
            .then_some(n)
            .filter(|n| seq_saved(&t) == Some(*n))
    });
    let _ = c.child.kill(); // SIGKILL
    let _ = c.child.wait();
    assert_eq!(seq_saved(&t), Some(total));

    t.inbox(&t.proj(), &id, r#"{"text":"three"}"#);
    t.wait_text(&t.proj(), &id, "echo three");
    let mut a = t.spawn(&t.ws(), &["remote", "attach", &t.target(), &id]);
    a.wait_for("echo three");
    a.send("/detach");
    let (out, ok) = a.finish();
    assert!(ok, "{out}");
    assert!(
        !out.contains("echo one") && !out.contains("echo two"),
        "replayed:\n{out}"
    );
}

#[test]
fn remote_logs_follow_exits_with_the_runs_exit_code_through_a_pipe() {
    let t = T::new();
    t.ok_in(&t.proj(), &["task", "add", "followed task"]);
    let out = t.ok(&["remote", "run", &t.target(), "--", "task", "list"]);
    assert!(out.contains("--follow"), "{out}");
    // `run` captures stdout through a pipe, as a script would.
    let out = t.run(&t.ws(), &["remote", "logs", &t.target(), "--follow"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("followed task") && text.contains("exit code: 0"),
        "{text}"
    );

    // A failing run ends the follow with the same non-zero code.
    t.ok(&["remote", "run", &t.target(), "--", "no-such-subcommand"]);
    let out = t.run(&t.ws(), &["remote", "logs", &t.target(), "--follow"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(text.contains("exit code: 2"), "{text}");
}

#[test]
fn remote_stop_stops_the_newest_live_session_or_the_named_one() {
    let t = T::new();
    let mut c = t.spawn(&t.ws(), &["remote", "chat", &t.target()]);
    c.send("hello");
    c.wait_for("echo hello");
    c.send("/detach");
    c.finish();
    let list = t.ok(&["remote", "sessions", &t.target()]);
    let id = list.split_whitespace().next().unwrap().to_string();

    let out = t.ok(&["remote", "stop", &t.target()]);
    assert!(out.contains(&id) && out.contains("stopped"), "{out}");
    assert_eq!(t.state(&t.proj(), &id)["status"], "stopped");

    // Nothing left to stop without an id; naming a stopped session reports its status.
    let none = t.run(&t.ws(), &["remote", "stop", &t.target()]);
    assert!(!none.status.success());
    let out = t.ok(&["remote", "stop", &t.target(), &id]);
    assert!(out.contains("stopped"), "{out}");
}

// ---- council audit B12: text from the remote is printed without terminal control characters ----

#[test]
fn remote_output_has_its_terminal_control_characters_removed() {
    let t = T::new();
    t.ok_in(&t.proj(), &["task", "add", "evil\u{1b}[2Jtitle\u{7}"]);
    let out = t.ok(&["remote", "run", &t.target(), "--", "task", "list"]);
    assert!(out.contains("--follow"), "{out}");
    let followed = t.run(&t.ws(), &["remote", "logs", &t.target(), "--follow"]);
    let text = String::from_utf8_lossy(&followed.stdout);
    assert!(text.contains("evil[2Jtitle"), "{text:?}");
    assert!(
        !text.contains('\u{1b}') && !text.contains('\u{7}'),
        "{text:?}"
    );
    let plain = t.ok(&["remote", "logs", &t.target()]);
    assert!(!plain.contains('\u{1b}'), "{plain:?}");
}

fn dashboard(t: &T) -> Vec<serde_json::Value> {
    let out = t.ok(&["dashboard", "--json"]);
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"))
}

fn find<'a>(v: &'a [serde_json::Value], name: &str) -> &'a serde_json::Value {
    v.iter()
        .find(|s| s["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {v:?}"))
}

#[test]
fn every_command_that_opens_a_workspace_records_it_and_the_dashboard_sorts_them() {
    let t = T::new();
    // `init` in ws and proj (done by T::new) recorded both, per user, outside the projects.
    let state = std::fs::read_to_string(t.p("state/workspaces.json")).unwrap();
    assert!(
        state.contains("/ws") && state.contains("/rhome/proj"),
        "{state}"
    );
    assert!(!t.ws().join(".harness/workspaces.json").exists());

    // A second project with a task waiting for approval needs the person: it sorts first.
    let other = t.p("other");
    std::fs::create_dir_all(&other).unwrap();
    t.ok_in(&other, &["init"]);
    t.ok_in(&other, &["task", "add", "Login page", "--workflow", "tdd"]);
    t.ok_in(&other, &["task", "move", "1", "approve"]);

    let v = dashboard(&t);
    assert_eq!(v[0]["name"], "other");
    assert_eq!(v[0]["state"], "needs_you");
    assert_eq!(v[0]["needs_you_reason"], "approval");
    assert_eq!(v[0]["colour"], "needs_you");
    assert_eq!(v[0]["task"]["title"], "Login page");
    assert_eq!(v[0]["host"], serde_json::Value::Null);
    assert_eq!(find(&v, "ws")["state"], "idle");

    // Text output has a line per workspace.
    let text = t.ok(&["dashboard"]);
    assert!(
        text.lines()
            .next()
            .unwrap()
            .contains("needs you (approval)"),
        "{text}"
    );
    assert_eq!(text.lines().count(), v.len());
}

#[test]
fn remote_workspaces_are_recorded_by_remote_commands_and_asked_over_ssh() {
    let t = T::new();
    t.ok(&["remote", "sessions", &t.target()]);
    let v = dashboard(&t);
    let remote = v
        .iter()
        .find(|s| s["host"] == "fakehost")
        .expect("remote card");
    assert_eq!(remote["name"], "proj");
    assert_eq!(remote["state"], "idle");

    // A host that refuses: the card needs the person to reconnect.
    let out = t.run(&t.ws(), &["remote", "sessions", "nopass:/x"]);
    assert!(!out.status.success());
    let v = dashboard(&t);
    let lost = v
        .iter()
        .find(|s| s["host"] == "nopass")
        .expect("nopass card");
    assert_eq!(lost["state"], "needs_you");
    assert_eq!(lost["needs_you_reason"], "connection_lost");
    assert!(lost["detail"].as_str().unwrap().contains("nopass"));
    assert_eq!(
        v[0]["host"], "nopass",
        "needs you sorts before the idle ones"
    );
}
