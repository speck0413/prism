//! The `prism rpc` protocol, end to end: a client speaks JSON-RPC lines to `prism rpc` through
//! the fake ssh (see `common`), which only ever receives the launch command and never a shell
//! string. The Claude CLI is a fake script.

// Unix only: every test needs the fake ssh/claude shell scripts (see `common`).
#![cfg(unix)]

mod common;

use common::*;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

/// A raw JSON-RPC client on `ssh fakehost prism rpc`.
struct Rpc {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Value>,
    next: u64,
    /// Notifications that arrived while waiting for a response.
    notes: Vec<Value>,
}

impl Rpc {
    fn open(t: &T) -> Rpc {
        Self::open_with(t, "prism rpc")
    }

    fn open_with(t: &T, command: &str) -> Rpc {
        let mut cmd = std::process::Command::new(t.p("bin/ssh"));
        cmd.args(["-o", "BatchMode=yes", "fakehost", command]);
        Self::spawn(t, cmd)
    }

    /// `prism rpc` of the given program, run directly (no ssh): the program that then holds
    /// the sessions it starts is that file. Only the Linux-only `mixed_version` tests use it.
    #[cfg(target_os = "linux")]
    fn open_program(t: &T, program: &std::path::Path) -> Rpc {
        let mut cmd = std::process::Command::new(program);
        cmd.arg("rpc")
            .env("HOME", t.p("rhome"))
            .env("XDG_CONFIG_HOME", t.p("rhome/.config"))
            .env("XDG_STATE_HOME", t.p("rhome/.state"));
        Self::spawn(t, cmd)
    }

    fn spawn(t: &T, mut cmd: std::process::Command) -> Rpc {
        let c = t.cmd(&t.ws(), &[]);
        for (k, v) in c.get_envs() {
            if let Some(v) = v {
                cmd.env(k, v);
            }
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
                let v: Value = serde_json::from_str(&l).unwrap_or_else(|e| {
                    panic!("the server printed a line that is not JSON ({e}): {l:?}")
                });
                let _ = tx.send(v);
            }
        });
        Rpc {
            child,
            stdin,
            rx,
            next: 1,
            notes: Vec::new(),
        }
    }

    fn write(&mut self, line: &str) {
        let w = self.stdin.as_mut().unwrap();
        writeln!(w, "{line}").unwrap();
        w.flush().unwrap();
    }

    fn send(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next;
        self.next += 1;
        let line = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string();
        self.write(&line);
        id
    }

    fn next_msg(&mut self) -> Value {
        match self.rx.recv_timeout(Duration::from_secs(20)) {
            Ok(v) => v,
            Err(RecvTimeoutError::Timeout) => panic!("timed out; notes so far: {:?}", self.notes),
            Err(e) => panic!("the server ended: {e}"),
        }
    }

    /// The whole response message for `id` (notifications are kept in `notes`).
    fn response(&mut self, id: u64) -> Value {
        if let Some(i) = self.notes.iter().position(|n| n["id"] == json!(id)) {
            return self.notes.remove(i);
        }
        loop {
            let m = self.next_msg();
            if m["id"] == json!(id) {
                assert_eq!(m["jsonrpc"], "2.0");
                return m;
            }
            self.notes.push(m);
        }
    }

    /// The `result`, or panic with the error.
    fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params);
        let m = self.response(id);
        assert!(m.get("error").is_none(), "{method}: {m}");
        m["result"].clone()
    }

    /// The error type name (`error.data.type`) of a failing call, and the message.
    fn fail(&mut self, method: &str, params: Value) -> (String, String) {
        let id = self.send(method, params);
        let m = self.response(id);
        let e = m
            .get("error")
            .unwrap_or_else(|| panic!("{method} should fail: {m}"));
        assert!(e["code"].is_i64(), "{e}");
        (
            e["data"]["type"].as_str().unwrap().to_string(),
            e["message"].as_str().unwrap().to_string(),
        )
    }

    /// The next notification of `method` (earlier unrelated ones are dropped).
    fn note(&mut self, method: &str) -> Value {
        if let Some(i) = self.notes.iter().position(|n| n["method"] == method) {
            return self.notes.remove(i);
        }
        loop {
            let m = self.next_msg();
            if m["method"] == method {
                return m;
            }
            self.notes.push(m);
        }
    }

    /// Events (seq, text) until one carries `text`.
    fn events_until(&mut self, text: &str) -> Vec<(u64, Value)> {
        let mut seen = Vec::new();
        loop {
            let n = self.note("session.event");
            let p = &n["params"];
            let seq = p["seq"].as_u64().unwrap();
            let done = p["event"]["type"] == "text" && p["event"]["text"] == text;
            seen.push((seq, p["event"].clone()));
            if done {
                return seen;
            }
        }
    }

    fn close(mut self) {
        drop(self.stdin.take());
        let _ = self.child.wait();
    }
}

fn path(t: &T) -> String {
    t.proj().display().to_string()
}

#[test]
fn hello_reports_version_os_arch_the_prism_path_claude_and_sign_in() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let h = r.call("hello", json!({"protocol": 1}));
    assert_eq!(h["protocol"], 1);
    assert_eq!(h["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(h["os"], std::env::consts::OS);
    assert_eq!(h["arch"], std::env::consts::ARCH);
    assert!(h["prism_path"].as_str().unwrap().contains("prism"), "{h}");
    assert_eq!(h["claude"]["version"], "9.9.9 (fake)");
    assert!(
        h["claude"]["path"].as_str().unwrap().ends_with("claude"),
        "{h}"
    );
    assert_eq!(h["loggedIn"], true);
    // Only the sign-in flag leaves the host, nothing else of the account.
    assert_eq!(h.as_object().unwrap().len(), 7, "{h}");

    std::fs::write(t.p("t/loggedout"), "").unwrap();
    let mut r2 = Rpc::open(&t);
    assert_eq!(r2.call("hello", json!({}))["loggedIn"], false);
    // signin:false skips asking claude at all.
    assert_eq!(
        r2.call("hello", json!({"signin": false}))["loggedIn"],
        Value::Null
    );
    r.close();
    r2.close();
}

#[test]
fn hello_reads_the_claude_setting_of_the_given_workspace() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    std::fs::copy(t.p("bin/claude"), t.p("rhome/custom-claude")).unwrap();
    make_executable(&t.p("rhome/custom-claude"));
    let custom = t.p("rhome/custom-claude");
    std::fs::create_dir_all(t.p("state/prefs")).unwrap();
    std::fs::write(
        t.p("state/prefs/prism.toml"),
        format!("[backends.claude]\ncli = \"{}\"\n", custom.display()),
    )
    .unwrap();
    let h = r.call("hello", json!({"path": path(&t)}));
    assert!(
        h["claude"]["path"]
            .as_str()
            .unwrap()
            .ends_with("custom-claude"),
        "{h}"
    );
    r.close();
}

#[test]
fn init_creates_the_workspace_once() {
    let t = T::new();
    let fresh = t.p("rhome/fresh");
    std::fs::create_dir_all(&fresh).unwrap();
    let mut r = Rpc::open(&t);
    let p = fresh.display().to_string();
    let a = r.call("init", json!({"path": p}));
    assert_eq!(a["already_initialised"], false);
    assert!(!a["created"].as_array().unwrap().is_empty());
    assert!(fresh.join(".prism/prism.toml").is_file());
    assert_eq!(
        r.call("init", json!({"path": p}))["already_initialised"],
        true
    );
    r.close();
}

#[test]
fn status_is_the_dashboard_summary_of_the_workspace() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let s = r.call("status", json!({"path": path(&t)}));
    assert_eq!(s["name"], "proj");
    assert_eq!(s["state"], "idle", "{s}");
    assert_eq!(s["host"], Value::Null);
    // The result is the shape the dashboard parses.
    let parsed: prism_core::dashboard::Summary = serde_json::from_value(s).unwrap();
    assert_eq!(parsed.name, "proj");

    // Signed out: the workspace needs the person.
    std::fs::write(t.p("t/loggedout"), "").unwrap();
    let mut r2 = Rpc::open(&t);
    let s = r2.call("status", json!({"path": path(&t)}));
    assert_eq!(s["state"], "needs_you");
    assert_eq!(s["needs_you_reason"], "sign_in");
    r.close();
    r2.close();
}

#[test]
fn sessions_start_send_control_and_stop() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    assert_eq!(
        r.call("sessions", json!({"path": p}))["sessions"],
        json!([])
    );
    let id = r.call("session.start", json!({"path": p}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let rows = r.call("sessions", json!({"path": p}));
    let row = &rows["sessions"][0];
    assert_eq!(row["id"], id.as_str());
    assert_eq!(row["stale"], false);
    assert!(["idle", "working", "starting"].contains(&row["status"].as_str().unwrap()));

    assert_eq!(
        r.call("session.send", json!({"path": p, "id": id, "text": "hi"}))["ok"],
        true
    );
    t.wait_text(&t.proj(), &id, "echo hi");
    assert_eq!(
        r.call(
            "session.control",
            json!({"path": p, "id": id, "cmd": "interrupt"})
        )["ok"],
        true
    );
    let stop = r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    assert!(
        stop["message"].as_str().unwrap().contains("stopped"),
        "{stop}"
    );
    assert_eq!(t.state(&t.proj(), &id)["status"], "stopped");
    let (kind, _) = r.fail("session.send", json!({"path": p, "id": id, "text": "late"}));
    assert_eq!(kind, "session_ended");
    r.close();
}

#[test]
fn attach_streams_events_and_reconnects_from_a_sequence_number() {
    let t = T::new();
    let p = path(&t);
    let mut a = Rpc::open(&t);
    let id = a.call("session.start", json!({"path": p}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let attach = a.send(
        "session.attach",
        json!({"path": p, "id": id, "from_seq": 0}),
    );
    a.call("session.send", json!({"path": p, "id": id, "text": "one"}));
    let first = a.events_until("echo one");
    assert_eq!(first[0].0, 1, "events start at seq 1");
    for w in first.windows(2) {
        assert_eq!(w[1].0, w[0].0 + 1, "sequence numbers rise by one");
    }
    let last_seen = first.last().unwrap().0;
    // Every notification names the stream (the attach request id) and the session.
    let n = a.note("session.event");
    assert_eq!(n["params"]["stream"], json!(attach));
    assert_eq!(n["params"]["id"], id.as_str());

    // The client goes away without detaching: the session lives on.
    let seen_before_drop = n["params"]["seq"].as_u64().unwrap();
    a.child.kill().unwrap();
    let _ = a.child.wait();
    t.inbox(&t.proj(), &id, r#"{"text":"two"}"#);
    t.wait_text(&t.proj(), &id, "echo two");

    // Reconnect from the last seq seen: nothing is replayed, the missed events arrive.
    let mut b = Rpc::open(&t);
    let from = seen_before_drop.max(last_seen);
    let b_attach = b.send(
        "session.attach",
        json!({"path": p, "id": id, "from_seq": from}),
    );
    let missed = b.events_until("echo two");
    assert!(missed.iter().all(|(s, _)| *s > from), "{missed:?}");
    assert!(
        !missed.iter().any(|(_, e)| e["text"] == "echo one"),
        "replayed what was seen: {missed:?}"
    );
    // A fresh attach from 0 replays everything.
    let mut c = Rpc::open(&t);
    let c_attach = c.send(
        "session.attach",
        json!({"path": p, "id": id, "from_seq": 0}),
    );
    let all = c.events_until("echo two");
    assert_eq!(all[0].0, 1);

    // session.detach ends the stream with a result, and the session keeps running.
    let detached = b.call("session.detach", json!({"path": p, "id": id}));
    assert!(detached["detached"].as_u64().unwrap() >= 1);
    assert_eq!(b.response(b_attach)["result"]["end"], "detached");
    assert_ne!(t.state(&t.proj(), &id)["status"], "stopped");

    // Stopping the session ends the stream of the others by itself.
    c.send(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    assert_eq!(c.response(c_attach)["result"]["end"], "stopped");
    b.close();
}

#[test]
fn closing_the_connection_ends_streams_and_the_server() {
    let t = T::new();
    let p = path(&t);
    let mut a = Rpc::open(&t);
    let id = a.call("session.start", json!({"path": p}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    a.send(
        "session.attach",
        json!({"path": p, "id": id, "from_seq": 0}),
    );
    let Rpc {
        mut child, stdin, ..
    } = a;
    drop(stdin);
    let end = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        assert!(
            std::time::Instant::now() < end,
            "the server did not exit on end of input"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn run_and_logs_stream_a_detached_command_with_its_exit_code() {
    let t = T::new();
    t.ok_in(&t.proj(), &["remember", "streamed task"]);
    let p = path(&t);
    let mut r = Rpc::open(&t);
    let run = r.call("run", json!({"path": p, "args": ["ctx", "load", "memory"]}));
    let log_id = run["log_id"].as_str().unwrap().to_string();
    assert!(log_id.starts_with("remote-"), "{run}");
    let id = r.send("logs", json!({"path": p, "log_id": log_id, "follow": true}));
    let end = r.response(id);
    assert_eq!(end["result"]["exit_code"], 0, "{end}");
    let text: String = r
        .notes
        .iter()
        .filter(|n| n["method"] == "log")
        .map(|n| n["params"]["text"].as_str().unwrap())
        .collect();
    assert!(text.contains("streamed task"), "{text}");
    assert!(r.notes.iter().all(|n| n["params"]["stream"] == json!(id)));
    // Without a log id the newest log is read; a finished run has its exit code.
    r.notes.clear();
    let again = r.call("logs", json!({"path": p, "follow": false}));
    assert_eq!(again["log_id"], log_id.as_str());
    assert_eq!(again["exit_code"], 0);
    assert!(r.note("log")["params"]["text"]
        .as_str()
        .unwrap()
        .contains("streamed task"));
    // A failing command reports its code.
    let bad = r.call("run", json!({"path": p, "args": ["no-such-subcommand"]}));
    let end = r.call(
        "logs",
        json!({"path": p, "log_id": bad["log_id"], "follow": true}),
    );
    assert_eq!(end["exit_code"], 2);
    r.close();
}

#[test]
fn context_returns_the_breakdown_or_a_typed_error() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let id = r.send("context", json!({"path": path(&t)}));
    let m = r.response(id);
    if let Some(e) = m.get("error") {
        // The fake claude is not a full CLI; whatever happens is typed, never a crash.
        assert!(e["data"]["type"].is_string(), "{m}");
    } else {
        assert!(m["result"].is_object(), "{m}");
    }
    r.close();
}

#[test]
fn errors_are_typed() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);

    let bare = t.p("rhome/bare");
    std::fs::create_dir_all(&bare).unwrap();
    // Not on the list: nothing is set up by itself; status says so instead of failing.
    let st = r.call("status", json!({"path": bare.display().to_string()}));
    assert_eq!(st["setup"], false, "{st}");
    assert!(
        st["setup_error"].as_str().unwrap().contains(".prism"),
        "{st}"
    );
    assert!(!bare.join(".prism").exists());
    for method in ["sessions", "session.start", "run", "logs", "context"] {
        let (kind, _) = r.fail(
            method,
            json!({"path": bare.display().to_string(), "args": ["x"]}),
        );
        assert_eq!(kind, "not_initialised", "{method}");
    }
    for bad in ["rel/dir", "", &t.p("nowhere").display().to_string()] {
        let (kind, _) = r.fail("status", json!({"path": bad}));
        assert_eq!(kind, "bad_path", "{bad:?}");
    }
    assert_eq!(r.fail("status", json!({})).0, "bad_params");
    assert_eq!(
        r.fail("session.send", json!({"path": p, "id": "x y", "text": "t"}))
            .0,
        "bad_params"
    );
    assert_eq!(
        r.fail(
            "session.control",
            json!({"path": p, "id": "nope", "cmd": "x"})
        )
        .0,
        "not_found"
    );
    assert_eq!(
        r.fail("session.attach", json!({"path": p, "id": "nope"})).0,
        "not_found"
    );
    assert_eq!(r.fail("logs", json!({"path": p})).0, "not_found");
    assert_eq!(r.fail("no.such.method", json!({})).0, "unknown_method");
    assert_eq!(r.fail("hello", json!({"protocol": 99})).0, "version");

    // Garbage on the wire is answered, not fatal.
    r.write("this is not json");
    let m = r.next_msg();
    assert_eq!(m["id"], Value::Null);
    assert_eq!(m["error"]["data"]["type"], "bad_params");
    assert_eq!(r.call("hello", json!({}))["protocol"], 1);
    r.close();
}

#[test]
fn a_session_needs_claude_installed_and_signed_in() {
    let mut t = T::new();
    let p = path(&t);
    std::fs::write(t.p("t/loggedout"), "").unwrap();
    let mut r = Rpc::open(&t);
    let (kind, msg) = r.fail("session.start", json!({"path": p}));
    assert_eq!(kind, "not_signed_in");
    assert!(msg.contains("claude auth login"), "{msg}");
    assert!(std::fs::read_dir(t.proj().join(".prism/runs/live")).map_or(true, |d| d.count() == 0));
    r.close();

    std::fs::remove_file(t.p("t/loggedout")).unwrap();
    t.extra_env
        .push(("PRISM_CLAUDE_BIN".into(), "/nonexistent/claude".into()));
    let mut r = Rpc::open(&t);
    let (kind, _) = r.fail("session.start", json!({"path": p}));
    assert_eq!(kind, "claude_missing");
    let h = r.call("hello", json!({}));
    assert!(
        h["claude"]["version"].is_null() && h["claude"]["error"].is_string(),
        "{h}"
    );
    r.close();
}

#[test]
fn only_the_launch_command_ever_reaches_ssh_and_no_shell_runs_for_any_method() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    // Values a shell would act on, passed as JSON data in every place data is accepted.
    let pwned = t.p("pwned").display().to_string();
    let evil = format!("$(touch {pwned}); `touch {pwned}` && rm -rf ~ | cat > /dev/null");
    let evil = evil.as_str();
    r.call("hello", json!({"path": evil}));
    let (kind, _) = r.fail("status", json!({"path": evil}));
    assert_eq!(kind, "bad_path");
    let id = r.call("session.start", json!({"path": p, "model": evil}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call("session.send", json!({"path": p, "id": id, "text": evil}));
    t.wait_text(&t.proj(), &id, &format!("echo {evil}"));
    let run = r.call("run", json!({"path": p, "args": ["remember", evil]}));
    let _ = r.call(
        "logs",
        json!({"path": p, "log_id": run["log_id"], "follow": true}),
    );
    assert!(t
        .ok_in(&t.proj(), &["ctx", "load", "memory"])
        .contains("rm -rf"));
    assert!(
        !std::path::Path::new(&pwned).exists(),
        "a shell ran something"
    );
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();

    let log = std::fs::read_to_string(t.p("rroot/ssh.log")).unwrap();
    for line in log.lines() {
        assert!(line.ends_with(" fakehost prism rpc"), "{line}");
    }
}

#[test]
fn the_client_finds_prism_on_path_then_the_per_os_install_path() {
    let t = T::new();
    let ssh_calls = |t: &T| {
        std::fs::read_to_string(t.p("rroot/ssh.log"))
            .unwrap_or_default()
            .lines()
            .map(|l| l.rsplit_once("fakehost ").unwrap().1.to_string())
            .collect::<Vec<_>>()
    };
    let reset = |t: &T| {
        let _ = std::fs::remove_file(t.p("rroot/ssh.log"));
    };

    // On PATH: one ssh call.
    t.ok(&["remote", "check", "fakehost"]);
    assert_eq!(ssh_calls(&t), ["prism rpc"]);

    // Not on PATH, installed under ~/.local/bin: PATH first, then the install path.
    let exe = std::fs::read_link(t.p("rbin/prism")).unwrap();
    std::fs::remove_file(t.p("rbin/prism")).unwrap();
    std::fs::remove_file(t.p("state/remote-hosts.json")).unwrap();
    std::fs::create_dir_all(t.p("rhome/.local/bin")).unwrap();
    std::fs::copy(&exe, t.p("rhome/.local/bin/prism")).unwrap();
    reset(&t);
    t.ok(&["remote", "check", "fakehost"]);
    assert_eq!(ssh_calls(&t), ["prism rpc", "~/.local/bin/prism rpc"]);
    // The recorded launch means the next call goes straight there.
    reset(&t);
    t.ok(&["remote", "check", "fakehost"]);
    assert_eq!(ssh_calls(&t), ["~/.local/bin/prism rpc"]);

    // A Windows-style install location is tried last, then remembered.
    std::fs::remove_file(t.p("rhome/.local/bin/prism")).unwrap();
    std::fs::remove_file(t.p("state/remote-hosts.json")).unwrap();
    std::fs::create_dir_all(t.p("rhome/AppData/Local/prism")).unwrap();
    std::fs::copy(&exe, t.p("rhome/AppData/Local/prism/prism.exe")).unwrap();
    reset(&t);
    t.ok(&["remote", "check", "fakehost"]);
    assert_eq!(
        ssh_calls(&t),
        [
            "prism rpc",
            "~/.local/bin/prism rpc",
            "%LOCALAPPDATA%\\prism\\prism.exe rpc"
        ]
    );
    reset(&t);
    t.ok(&["remote", "check", "fakehost"]);
    assert_eq!(ssh_calls(&t), ["%LOCALAPPDATA%\\prism\\prism.exe rpc"]);
}

#[test]
fn prism_remote_bin_names_the_binary_on_the_host() {
    let mut t = T::new();
    let exe = std::fs::read_link(t.p("rbin/prism")).unwrap();
    std::fs::remove_file(t.p("rbin/prism")).unwrap();
    let custom = t.p("rhome/opt/prism-here");
    std::fs::create_dir_all(custom.parent().unwrap()).unwrap();
    std::fs::copy(&exe, &custom).unwrap();
    make_executable(&custom);
    t.extra_env
        .push(("PRISM_REMOTE_BIN".into(), custom.display().to_string()));
    t.extra_env
        .push(("FAKE_REMOTE_CUSTOM".into(), custom.display().to_string()));
    let out = t.ok(&["remote", "check", "fakehost"]);
    assert!(out.contains("prism-here"), "{out}");
}

#[test]
fn a_host_with_an_older_prism_gets_one_clear_upgrade_message() {
    let t = T::new();
    std::fs::remove_file(t.p("rbin/prism")).unwrap();
    std::fs::write(
        t.p("rbin/prism"),
        "#!/bin/sh\necho \"error: unrecognized subcommand 'rpc'\" >&2\nexit 2\n",
    )
    .unwrap();
    make_executable(&t.p("rbin/prism"));
    for args in [
        vec!["remote", "init", "fakehost:/x"],
        vec!["remote", "sessions", "fakehost:/x"],
        vec!["remote", "chat", "fakehost:/x"],
        vec!["remote", "logs", "fakehost:/x"],
    ] {
        let out = t.run(&t.ws(), &args);
        assert!(!out.status.success(), "{args:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(err.lines().count(), 1, "{args:?}: {err}");
        assert!(
            err.contains("too old") && err.contains("prism remote install fakehost"),
            "{err}"
        );
    }
}

#[test]
fn the_dashboard_shows_real_remote_state_and_a_lost_connection_needs_you() {
    let t = T::new();
    t.ok(&["remote", "sessions", &t.target()]);
    let out = t.ok(&["dashboard", "--json"]);
    let v: Vec<Value> = serde_json::from_str(&out).unwrap();
    let card = v.iter().find(|s| s["host"] == "fakehost").unwrap();
    // The host's own summary, not just its session list.
    assert_eq!(card["state"], "idle", "{card}");
    assert_eq!(card["name"], "proj");

    // A host that cannot be reached: the card says reconnect.
    let _ = t.run(&t.ws(), &["remote", "sessions", "nopass:/x"]);
    let out = t.ok(&["dashboard", "--json"]);
    let v: Vec<Value> = serde_json::from_str(&out).unwrap();
    let lost = v.iter().find(|s| s["host"] == "nopass").unwrap();
    assert_eq!(lost["state"], "needs_you");
    assert_eq!(lost["needs_you_reason"], "connection_lost");
    assert_eq!(lost["colour"], "needs_you");
    // A folder without .prism on a reachable host is "not set up", not a lost connection.
    let _ = t.run(&t.ws(), &["remote", "sessions", "fakehost:/nowhere/at/all"]);
    let out = t.ok(&["dashboard", "--json"]);
    let v: Vec<Value> = serde_json::from_str(&out).unwrap();
    let gone = v.iter().find(|s| s["path"] == "/nowhere/at/all").unwrap();
    assert_eq!(gone["state"], "unknown");
    assert_eq!(gone["detail"], "this folder was not found");
}

#[test]
fn the_data_methods_answer_what_the_local_functions_answer() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    assert_eq!(r.call("runs", json!({"path": p}))["records"], json!([]));
    r.close();
}

#[test]
fn attach_reports_viewers_and_the_inbox_dedupes_a_resent_message() {
    let t = T::new();
    let mut a = Rpc::open(&t);
    let mut b = Rpc::open(&t);
    let p = path(&t);
    let sid = a.call("session.start", json!({"path": p}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let attach = |r: &mut Rpc| {
        r.send(
            "session.attach",
            json!({"path": p, "id": sid, "from_seq": 0}),
        )
    };
    attach(&mut a);
    let first = a.note("session.viewers");
    assert_eq!(first["params"]["viewers"], 1);
    attach(&mut b);
    // The holder counts both streams and tells each.
    loop {
        let n = a.note("session.viewers");
        if n["params"]["viewers"] == 2 {
            break;
        }
    }
    assert_eq!(t.state(&t.proj(), &sid)["viewers"], 2);
    let rows = b.call("sessions", json!({"path": p}));
    assert_eq!(rows["sessions"][0]["viewers"], 2);

    // The same cid twice is one message; each viewer sees one `user` event with that cid.
    for _ in 0..2 {
        b.call(
            "session.send",
            json!({"path": p, "id": sid, "text": "once", "cid": "c-1"}),
        );
    }
    a.call(
        "session.send",
        json!({"path": p, "id": sid, "text": "other", "cid": "c-2"}),
    );
    for r in [&mut a, &mut b] {
        let mut users = Vec::new();
        while users.len() < 2 {
            let n = r.note("session.event");
            let e = &n["params"]["event"];
            if e["type"] == "user" {
                users.push((
                    e["text"].as_str().unwrap().to_string(),
                    e["cid"].as_str().unwrap().to_string(),
                ));
            }
        }
        assert_eq!(
            users,
            [
                ("once".to_string(), "c-1".to_string()),
                ("other".to_string(), "c-2".to_string())
            ]
        );
    }
    // The model was asked once per message, not once per send.
    poll("both answers", || {
        (t.texts(&t.proj(), &sid).len() >= 2).then_some(())
    });
    assert_eq!(t.texts(&t.proj(), &sid), ["echo once", "echo other"]);
    a.close();
    b.close();
}

// ---- settings, reload, context, plan and routed sessions: what a remote UI needs ----

fn host_file(t: &T, name: &str) -> String {
    std::fs::read_to_string(t.proj().join(".prism").join(name)).unwrap_or_default()
}

#[test]
fn settings_get_returns_the_hosts_config_as_data_and_every_list() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let s = r.call("settings.get", json!({"path": p}));
    assert_eq!(s["show_models"], true);
    assert_eq!(
        s["config"]["run"]["tail_lines"], 40,
        "prism.toml as data: {s}"
    );
    assert_eq!(s["config"]["ui"]["show_models"], true);
    for list in ["mcp", "agents", "skills", "extensions", "memory"] {
        assert!(s[list].is_array(), "{list}: {s}");
    }
    // Sign-in is the host's own.
    assert_eq!(s["host_signed_in"], true);
    std::fs::write(t.p("t/loggedout"), "").unwrap();
    std::thread::sleep(Duration::from_millis(1));
    let (kind, _) = r.fail("settings.get", json!({"path": "/no/such"}));
    assert_eq!(kind, "bad_path");
}

#[test]
fn settings_changes_are_made_on_the_host_with_the_edit_functions() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    r.call(
        "settings.set",
        json!({"path": p, "key": "show_models", "value": false}),
    );
    assert!(host_file(&t, "prism.toml").contains("show_models = false"));
    r.call(
        "settings.set",
        json!({"path": p, "key": "model", "value": "sonnet"}),
    );
    assert!(host_file(&t, "prism.toml").contains("model = \"sonnet\""));
    // The Safety group: the sandbox, over the same call.
    let safety = r.call("settings.get", json!({"path": p}))["safety"].clone();
    assert_eq!(safety["sandbox"], true);
    assert!(safety.get("policy").is_none());
    r.call(
        "settings.set",
        json!({"path": p, "key": "sandbox", "value": false}),
    );
    let text = host_file(&t, "prism.toml");
    assert!(text.contains("enabled = false"));
    let safety = r.call("settings.get", json!({"path": p}))["safety"].clone();
    assert_eq!(safety["warning"], "No sandbox", "off warns");
    r.call(
        "settings.set",
        json!({"path": p, "key": "sandbox", "value": true}),
    );
    // Wrong values and unknown keys are refused, and change nothing.
    assert_eq!(
        r.fail(
            "settings.set",
            json!({"path": p, "key": "backend", "value": "x"})
        )
        .0,
        "internal"
    );

    // Lists: add and remove each kind.
    r.call(
        "settings.add",
        json!({"path": p, "section": "memory", "text": "we use tabs"}),
    );
    r.call(
        "settings.add",
        json!({"path": p, "section": "skills", "text": "release | when releasing"}),
    );
    r.call(
        "settings.add",
        json!({"path": p, "section": "mcp", "text": "files npx -y srv"}),
    );
    r.call(
        "settings.add",
        json!({"path": p, "section": "agents", "text": "scout | looks around"}),
    );
    let s = r.call("settings.get", json!({"path": p}));
    assert_eq!(s["memory"], json!(["- we use tabs"]));
    assert_eq!(s["skills"][0]["name"], "release");
    assert_eq!(s["mcp"][0]["name"], "files");
    assert!(s["agents"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["name"] == "scout"));
    assert_eq!(
        r.fail(
            "settings.add",
            json!({"path": p, "section": "mcp", "text": "../x npx"})
        )
        .0,
        "internal"
    );
    assert_eq!(
        r.fail(
            "settings.add",
            json!({"path": p, "section": "nope", "text": "x"})
        )
        .0,
        "internal"
    );
    for (section, key) in [
        ("memory", "1"),
        ("skills", "release"),
        ("mcp", "files"),
        ("agents", "scout"),
    ] {
        r.call(
            "settings.remove",
            json!({"path": p, "section": section, "key": key}),
        );
    }
    let s = r.call("settings.get", json!({"path": p}));
    assert!(
        s["memory"].as_array().unwrap().is_empty() && s["skills"].as_array().unwrap().is_empty()
    );
    assert!(s["mcp"].as_array().unwrap().is_empty());
}

#[test]
fn an_extension_is_trusted_only_as_the_code_that_was_shown() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    r.call(
        "settings.add",
        json!({"path": p, "section": "extensions", "text": "hello"}),
    );
    let s = r.call("settings.get", json!({"path": p}));
    let ext = &s["extensions"][0];
    assert_eq!(ext["file"], "hello.js");
    assert_eq!(ext["state"], "untrusted");
    let hash = ext["hash"].as_str().unwrap().to_string();
    assert_eq!(hash.len(), 64, "the sha-256 of the code is shown: {hash}");

    // A hash that is not the code on the host is refused, and trusts nothing.
    let (kind, msg) = r.fail(
        "settings.trust",
        json!({"path": p, "seen": {"hello.js": "0".repeat(64)}}),
    );
    assert_eq!(kind, "internal");
    assert!(msg.contains("not the code that was shown"), "{msg}");
    assert_eq!(
        r.call("settings.get", json!({"path": p}))["extensions"][0]["state"],
        "untrusted"
    );
    // Code that changes after it was looked at is not trusted by an old hash.
    let file = t.proj().join(".prism/extensions/hello.js");
    let code = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{code}\n// changed after it was shown\n")).unwrap();
    assert_eq!(
        r.fail(
            "settings.trust",
            json!({"path": p, "seen": {"hello.js": hash}})
        )
        .0,
        "internal"
    );

    let now = r.call("settings.get", json!({"path": p}));
    let hash = now["extensions"][0]["hash"].as_str().unwrap().to_string();
    r.call(
        "settings.trust",
        json!({"path": p, "seen": {"hello.js": hash}}),
    );
    assert_eq!(
        r.call("settings.get", json!({"path": p}))["extensions"][0]["state"],
        "trusted"
    );
}

#[test]
fn reload_says_what_changed_since_the_last_one_on_the_host() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let first = r.call("reload", json!({"path": p}));
    assert_eq!(first["changes"], json!([]), "{first}");
    // Edited on the host, outside the rpc.
    std::fs::write(t.proj().join(".prism/memory.md"), "- from the host\n").unwrap();
    let again = r.call("reload", json!({"path": p, "items": ["memory"]}));
    let changes = again["changes"].as_array().unwrap();
    assert_eq!(changes[0][0], "memory", "{again}");
    assert!(again["restart"].is_boolean() && again["reasons"].is_array());
    assert_eq!(
        r.fail("reload", json!({"path": p, "items": ["bogus"]})).0,
        "bad_params"
    );
    // Nothing more to find.
    let last = r.call("reload", json!({"path": p, "items": ["memory"]}));
    assert_eq!(last["changes"], json!([]));
}

#[test]
fn context_items_come_from_the_host_and_load_wrapped() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    r.call(
        "settings.add",
        json!({"path": p, "section": "skills", "text": "release | when releasing"}),
    );
    r.call(
        "settings.add",
        json!({"path": p, "section": "memory", "text": "tabs"}),
    );
    let items = r.call("context.items", json!({"path": p}))["items"].clone();
    let names: Vec<&str> = items
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"skill:release") && names.contains(&"memory"),
        "{names:?}"
    );
    assert!(names.iter().all(|n| !n.starts_with("design:")), "{names:?}");
    let text = r.call("context.item", json!({"path": p, "name": "memory"}))["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        text.starts_with("<context name=\"memory\">") && text.contains("- tabs"),
        "{text}"
    );
    assert_eq!(
        r.fail("context.item", json!({"path": p, "name": "skill:nope"}))
            .0,
        "internal"
    );
}

#[test]
fn a_reload_tells_the_hosts_session_to_restart_at_its_next_message() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "routed": true}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call("session.send", json!({"path": p, "id": id, "text": "one"}));
    t.wait_text(&t.proj(), &id, "echo one");
    r.call("reload", json!({"path": p}));
    r.call(
        "settings.add",
        json!({"path": p, "section": "memory", "text": "new fact"}),
    );
    let rep = r.call("reload", json!({"path": p, "items": ["memory"]}));
    assert_eq!(rep["restart"], true, "{rep}");
    r.call("session.send", json!({"path": p, "id": id, "text": "two"}));
    t.wait_text(&t.proj(), &id, "echo two");
    assert_eq!(
        t.fake_calls(),
        2,
        "the session restarted to use the new settings"
    );
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
}

#[test]
fn run_state_says_whether_a_run_waits_and_what_its_choices_are() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let idle = r.call("run.state", json!({"path": p}));
    assert_eq!(idle["running"], false, "{idle}");
    assert!(idle["needs_you"].is_null(), "{idle}");
    // A run that stopped for the person keeps its question in the run-state file.
    let rec = json!({"task": 0, "state": "run", "attempts": 2, "request": "make it work",
        "needs_you": {"why": "The check failed twice.", "cmd": "t", "tail": "STILL-RED", "tried": "x",
        "size": "small", "default": "add-fact",
        "options": [{"id": "add-fact", "title": "Add the missing fact", "reason": "r", "cost": "c", "needs_text": true}]}});
    std::fs::create_dir_all(t.proj().join(".prism/runs")).unwrap();
    std::fs::write(t.proj().join(".prism/runs/run-state.json"), rec.to_string()).unwrap();
    let st = r.call("run.state", json!({"path": p}));
    assert_eq!(st["request"], "make it work");
    assert_eq!(st["needs_you"]["options"][0]["id"], "add-fact", "{st}");
    assert_eq!(st["needs_you"]["tail"], "STILL-RED");
    r.close();
}

#[test]
fn runs_and_dashboard_distinguish_an_answered_retry_from_an_unrelated_success() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path":p,"chat":"new"}))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    r.send("session.attach", json!({"path":p, "id":id, "from_seq":0}));
    let send = |r: &mut Rpc, text: &str, fail| {
        if fail {
            std::fs::write(t.p("t/fail-next"), "").unwrap();
        }
        r.call("session.send", json!({"path":p,"id":id,"text":text}));
        loop {
            let event = &r.note("session.event")["params"]["event"];
            if event["type"] == "done" {
                assert_eq!(event["is_error"], fail, "{event}");
                break;
            }
        }
        t.wait_status(&t.proj(), &id, "idle");
    };
    send(&mut r, "garden", true);
    send(&mut r, "something else", false);
    assert_eq!(r.call("status", json!({"path":p}))["state"], "failed");
    send(&mut r, "/msg:resend 1 later=delete", true);
    assert_eq!(r.call("status", json!({"path":p}))["state"], "failed");
    send(&mut r, "/msg:edit 1 flowers", false);
    r.call("session.control", json!({"path":p,"id":id,"cmd":"stop"}));
    t.wait_status(&t.proj(), &id, "stopped");
    r.close();

    // A fresh viewer must still see the history and the cost of every attempt.
    let mut r = Rpc::open(&t);
    let runs = r.call("runs", json!({"path":p}));
    assert_eq!(runs["records"].as_array().unwrap().len(), 4);
    assert_eq!(runs["earlier"]["3"]["calls"], json!([0, 2]), "{runs}");
    assert_eq!(runs["earlier"]["3"]["label"], "2 earlier tries failed");
    assert_eq!(r.call("status", json!({"path":p}))["state"], "idle");
    let old = &runs["records"][0];
    let record = r.call(
        "run.record",
        json!({"path":p, "ts":old["ts"], "session_id":old["session_id"]}),
    );
    assert!(record["text"].as_str().unwrap().contains("offline"));
    r.close();
}

#[test]
fn a_successful_edit_resolves_the_try_stopped_by_a_size_limit() {
    let t = T::new();
    let large = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"partial"}],"usage":{"input_tokens":100001}}}
"#;
    std::fs::write(t.p("t/tools.large"), large).unwrap();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path":p,"chat":"new","model":"sonnet","routed":true}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    r.call("session.send", json!({"path":p,"id":id,"text":"large"}));
    let ask = wait_event(&t, &id, "size card", |e| e["type"] == "ask");
    r.call(
        "session.control",
        json!({"path":p,"id":id,"cmd":"choose","ask":ask["id"],"key":"stop"}),
    );
    wait_event(&t, &id, "stopped", |e| e["type"] == "answered");
    let before = r.call("runs", json!({"path":p}));
    assert!(before["records"][0]["guard_tripped"].is_string());
    assert!(before["earlier"].is_null());
    r.call(
        "session.send",
        json!({"path":p,"id":id,"text":"/msg:edit 1 water"}),
    );
    t.wait_text(&t.proj(), &id, "echo water");
    t.wait_status(&t.proj(), &id, "idle");
    let after = r.call("runs", json!({"path":p}));
    assert_eq!(after["earlier"]["1"]["calls"], json!([0]), "{after}");
    assert_eq!(r.call("status", json!({"path":p}))["state"], "idle");
    r.call("session.control", json!({"path":p,"id":id,"cmd":"stop"}));
    r.close();
}

#[test]
fn run_record_reads_a_call_by_its_time_and_session_never_by_a_path() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let file = t.p("record.jsonl");
    std::fs::write(&file, "line one\nline two\n").unwrap();
    let rec = json!({"ts": "2026-01-01T00:00:00Z", "session_id": "s1", "model": "m", "duration_ms": 1,
        "num_turns": 1, "input_tokens": 1, "output_tokens": 1, "cache_read_tokens": 0,
        "cache_creation_tokens": 0, "cost_usd": 0.5, "tool_counts": {}, "is_error": false,
        "permission_denials": [], "transcript": file.display().to_string()});
    std::fs::create_dir_all(t.proj().join(".prism/runs")).unwrap();
    std::fs::write(
        t.proj().join(".prism/runs/dispatches.jsonl"),
        format!("{rec}\n"),
    )
    .unwrap();
    let got = r.call(
        "run.record",
        json!({"path": p, "ts": "2026-01-01T00:00:00Z", "session_id": "s1"}),
    );
    assert_eq!(got["text"], "line one\nline two\n");
    assert_eq!(got["cut"], false);
    let (kind, _) = r.fail(
        "run.record",
        json!({"path": p, "ts": "2026-01-01T00:00:00Z", "session_id": "other"}),
    );
    assert_eq!(kind, "not_found");
    let (kind, _) = r.fail("run.record", json!({"path": p, "ts": "x"}));
    assert_eq!(kind, "bad_params");
    r.close();
}

#[test]
fn checkup_lists_plain_lines_and_a_problem_names_its_one_action() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let c = r.call("checkup", json!({"path": p}));
    let lines = c["lines"].as_array().unwrap();
    assert!(lines.len() >= 3, "{c}");
    for l in lines {
        assert!(
            ["ok", "warn", "problem"].contains(&l["level"].as_str().unwrap()),
            "{l}"
        );
        assert!(!l["text"].as_str().unwrap().is_empty());
    }
    // No check command is set in a fresh folder: a note with the action that sets one.
    let set = lines
        .iter()
        .find(|l| l["fix"]["id"] == "set_check")
        .unwrap_or_else(|| panic!("{c}"));
    assert_eq!(set["level"], "warn");
    assert!(set["fix"]["label"].as_str().is_some_and(|s| !s.is_empty()));
    let (kind, _) = r.fail("checkup", json!({"path": "/no/such"}));
    assert_eq!(kind, "bad_path");
    r.close();
}

#[test]
fn the_method_list_names_every_new_method() {
    for m in [
        "settings.get",
        "settings.set",
        "settings.add",
        "settings.remove",
        "settings.trust",
        "settings.pin",
        "reload",
        "context.items",
        "context.item",
        "run.state",
        "run.record",
        "checkup",
        "checkup.selftest",
        "files.list",
        "files.read",
        "files.search",
        "git.status",
        "git.diff",
        "git.log",
        "git.show",
        "plan.list",
        "plan.get",
        "plan.start",
        "plan.send",
        "plan.answer",
        "cards.act",
        "cards.ask",
        "build.start",
        "build.stop",
        "projects.add",
        "projects.create",
        "projects.kind",
        "projects.remove",
        "fs.dirs",
        "chat.info",
        "plan.accept",
        "board.get",
        "projects.likely",
        "projects.clone",
    ] {
        assert!(prism_core::rpc::METHODS.contains(&m), "{m}");
    }
}

// ---- chats: a holder that runs a saved chat (topics, slash commands, model and effort) ----

/// The first event of the session that `pred` accepts, waiting for it.
fn wait_event(t: &T, id: &str, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
    poll(what, || {
        t.events(&t.proj(), id)
            .into_iter()
            .map(|e| e["event"].clone())
            .find(|e| pred(e))
    })
}

fn note_has(e: &Value, text: &str) -> bool {
    e["type"] == "note" && e["text"].as_str().is_some_and(|s| s.contains(text))
}

/// The arguments the fake claude got at its `n`th start.
fn argv(t: &T, n: usize) -> Vec<String> {
    std::fs::read_to_string(t.p(&format!("t/argv.{n}")))
        .unwrap_or_default()
        .split('\0')
        .map(String::from)
        .collect()
}

/// Empty the messages of a chat's record, as when its holder died before the record filled.
fn empty_record(t: &T, chat: &str, session: &str) {
    let f = t.proj().join(format!(".prism/chats/{chat}/index.json"));
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    for th in v["threads"].as_array_mut().unwrap() {
        th["messages"] = json!([]);
        th["label"] = json!("");
        th["session"] = json!(session);
    }
    v["name"] = json!("");
    std::fs::write(&f, serde_json::to_string(&v).unwrap()).unwrap();
}

#[test]
fn a_chat_whose_record_never_filled_is_listed_and_seeded_from_its_transcript() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let chat = poll("the chat in the state", || {
        t.state(&t.proj(), &id)["chat"]
            .as_str()
            .filter(|c| !c.is_empty())
            .map(String::from)
    });
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "Tell me about the project."}),
    );
    t.wait_text(&t.proj(), &id, "echo Tell me about the project.");
    t.wait_status(&t.proj(), &id, "idle");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    t.wait_status(&t.proj(), &id, "stopped");
    // No transcript to seed from: still listed, titled by what the holder was told.
    empty_record(&t, &chat, "no-such-session");
    let chats = r.call("chats", json!({"path": p}))["chats"].clone();
    assert_eq!(chats.as_array().unwrap().len(), 1, "{chats}");
    assert_eq!(chats[0]["id"], chat.as_str(), "{chats}");
    assert_eq!(chats[0]["title"], "Tell me about the project.", "{chats}");
    // With Claude's transcript, its messages come back into the record.
    let dir = t.p("rhome/.claude/projects/p");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("old-session.jsonl"),
        concat!(
            r#"{"type":"user","message":{"content":"Tell me about the project."}}"#,
            "\n",
            r#"{"type":"assistant","uuid":"a1","message":{"content":[{"type":"text","text":"It is a show controller."}]}}"#,
            "\n"
        ),
    )
    .unwrap();
    empty_record(&t, &chat, "old-session");
    let chats = r.call("chats", json!({"path": p}))["chats"].clone();
    assert_eq!(chats.as_array().unwrap().len(), 1, "{chats}");
    assert_eq!(chats[0]["topics"], 1, "{chats}");
    let rec =
        std::fs::read_to_string(t.proj().join(format!(".prism/chats/{chat}/index.json"))).unwrap();
    assert!(rec.contains("Tell me about the project."), "{rec}");
    r.close();
}

/// Kill a holder the way a crash does (no goodbye, its files left as they are), and the fake
/// claude it runs. Returns once the holder's process is gone.
fn crash_holder(pid: u64) {
    let pid = pid.to_string();
    let kids: Vec<String> = std::fs::read_dir(format!("/proc/{pid}/task"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|t| std::fs::read_to_string(t.path().join("children")).ok())
        .flat_map(|c| c.split_whitespace().map(String::from).collect::<Vec<_>>())
        .collect();
    std::process::Command::new("kill")
        .args(["-KILL", &pid])
        .status()
        .unwrap();
    for k in kids {
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &k])
            .stderr(Stdio::null())
            .status();
    }
    poll("the holder to be gone", || {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        // Gone, or a zombie its parent (the test's server) has not reaped yet.
        (stat.is_empty() || stat.split_whitespace().nth(2) == Some("Z")).then_some(())
    });
}

#[test]
fn a_message_for_a_holder_that_died_is_refused_and_its_viewers_are_told() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "hello", "cid": "c1"}),
    );
    t.wait_text(&t.proj(), &id, "echo hello");
    t.wait_status(&t.proj(), &id, "idle");
    // A phone stays attached while the holder dies.
    let mut viewer = Rpc::open(&t);
    let attach = viewer.send("session.attach", json!({"path": p, "id": id}));
    viewer.note("session.viewers");
    crash_holder(t.state(&t.proj(), &id)["pid"].as_u64().unwrap());
    // Its heartbeat is still fresh: a message now would never run, so it is not taken.
    let (kind, msg) = r.fail(
        "session.send",
        json!({"path": p, "id": id, "text": "anyone there?", "cid": "c2"}),
    );
    assert_eq!(kind, "session_ended", "{msg}");
    let inbox = std::fs::read_to_string(t.live_dir(&t.proj(), &id).join("inbox.jsonl")).unwrap();
    assert!(!inbox.contains("anyone there?"), "{inbox}");
    assert_eq!(t.state(&t.proj(), &id)["status"], "stopped");
    // The attached viewer hears that it ended, and how.
    let end = viewer.response(attach)["result"]["end"].clone();
    assert!(end == "gone" || end == "stopped", "{end}");
    viewer.close();
    r.close();
}

#[test]
fn an_attached_viewer_is_told_when_the_holder_dies() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    t.wait_status(&t.proj(), &id, "idle");
    let attach = r.send("session.attach", json!({"path": p, "id": id}));
    r.note("session.viewers");
    crash_holder(t.state(&t.proj(), &id)["pid"].as_u64().unwrap());
    assert_eq!(r.response(attach)["result"]["end"], "gone");
    assert_eq!(t.state(&t.proj(), &id)["status"], "stopped");
    r.close();
}

#[test]
fn a_holder_killed_in_its_first_turn_comes_back_with_its_session() {
    killed_in_first_turn(false);
}

/// Killed after it wrote the message into the record and before it noted the message as taken:
/// the message comes back once, answered by the session's transcript, not twice.
#[test]
fn a_holder_killed_before_it_noted_its_first_message_taken_shows_it_once() {
    killed_in_first_turn(true);
}

/// A holder killed in its first turn, once the message is in the record: after it noted the
/// message as taken, or (`before_taken`) held just before it does.
fn killed_in_first_turn(before_taken: bool) {
    let t = T::new();
    if before_taken {
        std::fs::write(t.p("t/pause.taken"), "").unwrap();
    }
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let chat = poll("the chat in the state", || {
        t.state(&t.proj(), &id)["chat"]
            .as_str()
            .filter(|c| !c.is_empty())
            .map(String::from)
    });
    // A first turn that is still working when the holder dies.
    std::fs::write(t.p("t/tools.hang"), "").unwrap();
    std::fs::write(t.p("t/pause.hang"), "30").unwrap();
    r.call("session.send", json!({"path": p, "id": id, "text": "hang"}));
    let sid = poll("the holder to know its session", || {
        t.state(&t.proj(), &id)["session_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(String::from)
    });
    let index = t.proj().join(format!(".prism/chats/{chat}/index.json"));
    poll("the message in the record", || {
        std::fs::read_to_string(&index)
            .ok()
            .filter(|s| s.contains("hang"))
    });
    // The holder writes the message into the record and then notes it as taken; it dies once
    // both are done, or while it waits between them.
    let taken = t.live_dir(&t.proj(), &id).join("taken");
    if before_taken {
        poll("the holder held before it notes the message taken", || {
            t.p("t/paused.taken").exists().then_some(())
        });
        let noted = std::fs::read_to_string(&taken).unwrap_or_default();
        assert!(noted.trim().is_empty(), "{noted}");
    } else {
        poll("the message noted as taken", || {
            std::fs::read_to_string(&taken)
                .ok()
                .filter(|s| !s.trim().is_empty())
        });
    }
    crash_holder(t.state(&t.proj(), &id)["pid"].as_u64().unwrap());
    let _ = std::fs::remove_file(t.p("t/pause.taken"));
    // What a crash leaves: the record has the message and no session yet; Claude's transcript
    // has the turn so far.
    let rec: Value = serde_json::from_str(&std::fs::read_to_string(&index).unwrap()).unwrap();
    assert_eq!(rec["threads"][0]["session"], "", "{rec}");
    let dir = t.p("rhome/.claude/projects/p");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{sid}.jsonl")),
        concat!(
            r#"{"type":"user","message":{"content":"hang"}}"#,
            "\n",
            r#"{"type":"assistant","uuid":"h1","message":{"content":[{"type":"text","text":"Looking into it."}]}}"#,
            "\n"
        ),
    )
    .unwrap();
    // Opened again, the chat carries on in the same session, with its first turn in the record.
    let again = r.call("session.start", json!({"path": p, "chat": chat}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    t.wait_text(&t.proj(), &again, "Looking into it.");
    let rec: Value = serde_json::from_str(&std::fs::read_to_string(&index).unwrap()).unwrap();
    assert_eq!(rec["threads"][0]["session"], sid.as_str(), "{rec}");
    assert_eq!(rec["threads"][0]["messages"], json!(["hang"]), "{rec}");
    assert_eq!(rec["threads"][0]["turns"], 1, "{rec}");
    let topic = std::fs::read_to_string(t.proj().join(format!(".prism/chats/{chat}/topics/t1.md")))
        .unwrap();
    assert_eq!(topic.matches("\nhang\n").count(), 1, "{topic}");
    r.call(
        "session.send",
        json!({"path": p, "id": again, "text": "next"}),
    );
    t.wait_text(&t.proj(), &again, "echo next");
    let starts: usize = std::fs::read_to_string(t.p("t/starts"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let args = argv(&t, starts);
    assert!(
        args.windows(2).any(|w| w[0] == "--resume" && w[1] == sid),
        "{args:?}"
    );
    r.call(
        "session.control",
        json!({"path": p, "id": again, "cmd": "stop"}),
    );
    r.close();
}

/// The holders that are live for the saved chat `chat` (by session id).
fn live_holders_of(t: &T, chat: &str) -> Vec<String> {
    std::fs::read_dir(t.proj().join(".prism/runs/live"))
        .unwrap()
        .flatten()
        .filter_map(|e| {
            let id = e.file_name().to_string_lossy().into_owned();
            let s: Value =
                serde_json::from_str(&std::fs::read_to_string(e.path().join("state.json")).ok()?)
                    .ok()?;
            let live = s["status"] != "stopped" && s["status"] != "error";
            (s["chat"] == chat && live).then_some(id)
        })
        .collect()
}

#[test]
fn a_reopened_chat_has_an_owner_as_soon_as_start_returns() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let first = r.call("session.start", json!({"path": p, "chat": "new"}));
    let id = first["id"].as_str().unwrap();
    t.wait_status(&t.proj(), id, "idle");
    let chat = t.state(&t.proj(), id)["chat"].clone();
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    t.wait_status(&t.proj(), id, "stopped");

    let next = r.call("session.start", json!({"path": p, "chat": chat}));
    let id = next["id"].as_str().unwrap();
    // Another opener can take the lock now, even while this holder is starting.
    assert_eq!(t.state(&t.proj(), id)["chat"], chat);
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

#[test]
fn two_devices_opening_the_same_saved_chat_get_one_holder() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "hello"}),
    );
    t.wait_text(&t.proj(), &id, "echo hello");
    let chat = t.state(&t.proj(), &id)["chat"]
        .as_str()
        .unwrap()
        .to_string();
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    t.wait_status(&t.proj(), &id, "stopped");
    // Two devices open the saved chat at the same moment.
    let mut a = Rpc::open(&t);
    let mut b = Rpc::open(&t);
    let (ia, ib) = (
        a.send("session.start", json!({"path": p, "chat": chat})),
        b.send("session.start", json!({"path": p, "chat": chat})),
    );
    let (sa, sb) = (a.response(ia), b.response(ib));
    let (sa, sb) = (sa["result"]["id"].clone(), sb["result"]["id"].clone());
    assert!(sa.is_string(), "{sa}");
    assert_eq!(sa, sb, "both devices are on the one holder of the chat");
    assert_eq!(
        live_holders_of(&t, &chat),
        vec![sa.as_str().unwrap().to_string()]
    );
    // A third, later, joins it too; one stopped is not joined.
    let sc = r.call("session.start", json!({"path": p, "chat": chat}))["id"].clone();
    assert_eq!(sc, sa);
    a.call(
        "session.control",
        json!({"path": p, "id": sa, "cmd": "stop"}),
    );
    let sd = r.call("session.start", json!({"path": p, "chat": chat}))["id"].clone();
    assert_ne!(sd, sa, "a holder told to stop is not joined");
    assert_eq!(
        live_holders_of(&t, &chat),
        vec![sd.as_str().unwrap().to_string()]
    );
    r.call(
        "session.control",
        json!({"path": p, "id": sd, "cmd": "stop"}),
    );
    a.close();
    b.close();
    r.close();
}

#[test]
fn a_chat_holder_runs_slash_commands_and_topics_like_the_chat_windows() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    // The chat is named in the holder's state and in its first topics event.
    let first = wait_event(&t, &id, "topics", |e| e["type"] == "topics");
    let chat = first["chat"].as_str().unwrap().to_string();
    assert!(!chat.is_empty(), "{first}");
    assert_eq!(first["choices"][0]["key"], "auto", "{first}");
    assert_eq!(t.state(&t.proj(), &id)["chat"], chat.as_str());
    // `/help` lists the commands of commands.md; nothing goes to claude.
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "/help"}),
    );
    wait_event(&t, &id, "help", |e| note_has(e, "/topic:new"));
    // An old name runs and says its new one.
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "/model auto"}),
    );
    wait_event(&t, &id, "renamed", |e| note_has(e, "/model:auto"));
    wait_event(&t, &id, "auto", |e| note_has(e, "Back to Auto"));
    assert_eq!(t.fake_calls(), 0, "commands never reach claude");
    t.wait_status(&t.proj(), &id, "idle");
    // A message names the chat and its first topic.
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "hello there"}),
    );
    t.wait_text(&t.proj(), &id, "echo hello there");
    wait_event(&t, &id, "named", |e| {
        e["type"] == "topics" && e["name"] == "hello there" && e["current"] == "hello there"
    });
    // A new topic through the same path the windows use.
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "/topic:new gear"}),
    );
    let tp = wait_event(&t, &id, "new topic", |e| {
        e["type"] == "topics" && e["current"] == "gear"
    });
    let labels: Vec<&str> = tp["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["label"].as_str().unwrap())
        .collect();
    assert!(labels.contains(&"hello there"), "{tp}");
    // The chat list shows it, with the session that runs it.
    let chats = r.call("chats", json!({"path": p}))["chats"].clone();
    assert_eq!(chats.as_array().unwrap().len(), 1, "{chats}");
    assert_eq!(chats[0]["id"], chat.as_str());
    assert_eq!(chats[0]["title"], "hello there");
    assert_eq!(chats[0]["session"], id.as_str());
    assert!(chats[0]["last_used"].as_u64().unwrap() > 0, "{chats}");
    // The selector's keys choose a topic.
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "/topic 1"}),
    );
    wait_event(&t, &id, "back on topic 1", |e| {
        e["type"] == "topics"
            && e["choices"]
                .as_array()
                .is_some_and(|c| c.iter().any(|x| x["key"] == "1" && x["on"] == true))
    });
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    // Reopened, the chat shows its conversation so far and goes on in it.
    let again = r.call("session.start", json!({"path": p, "chat": chat}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    wait_event(&t, &again, "replayed", |e| {
        e["type"] == "user" && e["text"] == "hello there"
    });
    t.wait_text(&t.proj(), &again, "echo hello there");
    // Deleting it stops the session that runs it; the list is empty again.
    r.call("chat.delete", json!({"path": p, "chat": chat}));
    t.wait_status(&t.proj(), &again, "stopped");
    let chats = r.call("chats", json!({"path": p}));
    assert_eq!(chats["chats"], json!([]), "{chats}");
    assert_eq!(
        r.fail("chat.delete", json!({"path": p, "chat": chat})).0,
        "not_found"
    );
    assert_eq!(
        r.fail("session.start", json!({"path": p, "chat": "nope"}))
            .0,
        "not_found"
    );
    assert_eq!(
        r.fail("chat.delete", json!({"path": p, "chat": "../x"})).0,
        "bad_params"
    );
    r.close();
}

#[test]
fn a_rule_kept_mid_chat_reaches_the_same_chats_next_turn() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call("session.send", json!({"path": p, "id": id, "text": "one"}));
    t.wait_text(&t.proj(), &id, "echo one");
    // No memory block (the rule note may name the tag).
    assert!(!argv(&t, 1).join(" ").contains("<memory>\n"));
    // Nothing changed: no restart.
    r.call("session.send", json!({"path": p, "id": id, "text": "two"}));
    t.wait_text(&t.proj(), &id, "echo two");
    assert_eq!(t.fake_calls(), 1);
    // A rule kept now: the session restarts, resuming, and its prompt carries the rule.
    r.call(
        "settings.add",
        json!({"path": p, "section": "memory", "text": "totals show two decimals"}),
    );
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "three"}),
    );
    t.wait_text(&t.proj(), &id, "echo three");
    assert_eq!(t.fake_calls(), 2);
    let b = argv(&t, 2);
    assert!(b.iter().any(|x| x == "--resume"), "{b:?}");
    assert!(!b.join(" ").contains("<memory>\n"));
    let input: Value = serde_json::from_str(&tfile(&t, "live-input")).unwrap();
    let text = input["message"]["content"].as_str().unwrap();
    assert!(
        text.contains("<memory>\n- totals show two decimals\n</memory>"),
        "{text}"
    );
    assert!(text.contains("</cwd>\n\nthree\n\nMode: "), "{text}");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

#[test]
fn session_model_changes_the_model_and_effort_from_the_next_message() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path": p, "chat": "new", "effort": "low"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call("session.send", json!({"path": p, "id": id, "text": "one"}));
    t.wait_text(&t.proj(), &id, "echo one");
    let a = argv(&t, 1);
    let effort = |a: &[String]| {
        a.iter()
            .position(|x| x == "--effort")
            .map(|i| a[i + 1].clone())
    };
    assert_eq!(effort(&a).as_deref(), Some("low"), "{a:?}");
    // The same choices again: no restart.
    r.call(
        "session.model",
        json!({"path": p, "id": id, "model": "auto", "effort": "low"}),
    );
    r.call("session.send", json!({"path": p, "id": id, "text": "two"}));
    t.wait_text(&t.proj(), &id, "echo two");
    assert_eq!(t.fake_calls(), 1);
    // Another effort: the session restarts on it, resuming the conversation.
    r.call(
        "session.model",
        json!({"path": p, "id": id, "model": "auto", "effort": "high"}),
    );
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "three"}),
    );
    t.wait_text(&t.proj(), &id, "echo three");
    assert_eq!(t.fake_calls(), 2);
    let b = argv(&t, 2);
    assert_eq!(effort(&b).as_deref(), Some("high"), "{b:?}");
    assert!(b.iter().any(|x| x == "--resume"), "{b:?}");
    assert_eq!(
        r.fail(
            "session.model",
            json!({"path": p, "id": id, "effort": "loud"})
        )
        .0,
        "bad_params"
    );
    assert_eq!(
        r.fail("session.start", json!({"path": p, "effort": "$(rm -rf ~)"}))
            .0,
        "bad_params"
    );
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    assert_eq!(
        r.fail(
            "session.model",
            json!({"path": p, "id": id, "model": "opus"})
        )
        .0,
        "session_ended"
    );
    r.close();
}

/// F11: a model name the backend does not list is refused in plain words when it is chosen,
/// before it reaches the chat; known names and families still go through.
#[test]
fn an_unknown_model_name_is_refused_in_plain_words() {
    let t = T::new();
    std::fs::write(
        t.p("catalogue.json"),
        r#"{"anthropic": {"models": {
  "claude-haiku-9-1": {"name": "H1", "release_date": "2026-10-01", "cost": {"input": 1.0}}}}}"#,
    )
    .unwrap();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    // The picker's list reads the catalogue (and keeps its copy), as the web does on opening.
    r.call("chat.choices", json!({"path": p}));
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    for bad in ["claude-haiku-9-9", "qwen5"] {
        let (kind, words) = r.fail("session.model", json!({"path": p, "id": id, "model": bad}));
        assert_eq!(kind, "bad_params");
        assert!(words.contains(bad) && !words.contains("--model"), "{words}");
        let (kind, _) = r.fail(
            "session.control",
            json!({"path": p, "id": id, "cmd": "model", "model": bad}),
        );
        assert_eq!(kind, "bad_params");
        let (kind, _) = r.fail(
            "session.send",
            json!({"path": p, "id": id, "text": "hi", "model": bad}),
        );
        assert_eq!(kind, "bad_params");
    }
    assert_eq!(t.fake_calls(), 0, "nothing reached the backend");
    for good in ["haiku", "claude-haiku-9-1", "auto"] {
        r.call("session.model", json!({"path": p, "id": id, "model": good}));
    }
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "one", "model": "haiku"}),
    );
    t.wait_text(&t.proj(), &id, "echo one");
    r.close();
}

#[test]
fn auto_sizes_each_message_and_asks_before_it_changes_the_model() {
    let t = T::new();
    // Prices, so the card can say what each choice costs.
    std::fs::write(
        t.p("catalogue.json"),
        r#"{"anthropic": {"models": {
  "claude-haiku-9-1": {"name": "H1", "release_date": "2026-10-01", "cost": {"input": 1.0, "output": 5.0, "cache_read": 0.1}},
  "claude-sonnet-9-1": {"name": "S1", "release_date": "2026-10-02", "cost": {"input": 3.0, "output": 15.0, "cache_read": 0.3}},
  "claude-opus-9-1": {"name": "O1", "release_date": "2026-10-03", "cost": {"input": 15.0, "output": 75.0, "cache_read": 1.5}}}}}"#,
    )
    .unwrap();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    // Auto may route to Opus; one step up is enough for a card mid-chat (the default waits for
    // two, see `autoroute`'s own tests).
    let cfg = t.proj().join(".prism/prism.toml");
    let text = std::fs::read_to_string(&cfg).unwrap_or_default();
    let text = text
        .replacen("\nlarge = \"\"", "\nlarge = \"opus\"", 1)
        .replacen("\njump = 2", "\njump = 1", 1);
    assert!(text.contains("jump = 1") && text.contains("large = \"opus\""));
    std::fs::write(&cfg, text).unwrap();
    // The conversation carries 40k tokens from its first answer on.
    std::fs::write(t.p("t/ctx"), "40000").unwrap();
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let model = |a: &[String]| {
        a.iter()
            .position(|x| x == "--model")
            .map(|i| a[i + 1].clone())
            .unwrap_or_default()
    };
    let routing =
        || std::fs::read_to_string(t.proj().join(".prism/runs/routing.jsonl")).unwrap_or_default();
    // The router rates traits (no trait): the chat starts on the first model of Auto.
    r.call("session.send", json!({"path": p, "id": id, "text": "hi"}));
    t.wait_text(&t.proj(), &id, "echo hi");
    let asked = std::fs::read_to_string(t.p("t/route.1")).unwrap();
    assert!(asked.contains("hi") && asked.contains("TRAITS:"), "{asked}");
    assert!(model(&argv(&t, 1)).contains("haiku"), "{:?}", argv(&t, 1));
    assert!(routing().contains(r#""trigger":"first""#), "{}", routing());
    // Design work on a conversation that carries 40k, cache warm: it asks first, with both
    // prices and the cache state.
    std::fs::write(t.p("t/size"), "MEDIUM").unwrap();
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "design the schema"}),
    );
    let ask = wait_event(&t, &id, "ask", |e| e["type"] == "ask");
    let text = ask["text"].as_str().unwrap();
    assert!(
        text.contains("S1") && text.contains("cache is warm") && text.contains("(now $"),
        "{ask}"
    );
    assert_eq!(ask["choices"][0]["key"], "switch", "{ask}");
    assert_eq!(ask["choices"][1]["key"], "keep", "{ask}");
    assert!(
        ask["choices"][1]["label"].as_str().unwrap().contains("H1"),
        "{ask}"
    );
    t.wait_status(&t.proj(), &id, "idle");
    assert_eq!(t.fake_calls(), 1, "nothing is sent before the answer");
    let ask_id = ask["id"].as_str().unwrap().to_string();
    assert_eq!(
        r.fail(
            "session.control",
            json!({"path": p, "id": id, "cmd": "choose", "ask": ask_id, "key": "maybe"})
        )
        .0,
        "bad_params"
    );
    // Switch: the session restarts on the medium model, resuming the conversation.
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "choose", "ask": ask_id, "key": "switch"}),
    );
    wait_event(&t, &id, "answered", |e| {
        e["type"] == "answered" && e["key"] == "switch"
    });
    t.wait_text(&t.proj(), &id, "echo design the schema");
    let b = argv(&t, 2);
    assert!(model(&b).contains("sonnet"), "{b:?}");
    assert!(b.iter().any(|x| x == "--resume"), "{b:?}");
    // The decision and the answer are both recorded, in the file and in the chat's events.
    let log = routing();
    assert!(
        log.contains(r#""decision":"ask""#) && log.contains(r#""answer":"switch""#),
        "{log}"
    );
    wait_event(&t, &id, "routing record", |e| e["type"] == "routing");
    // On the medium model a medium message just goes.
    r.call("session.send", json!({"path": p, "id": id, "text": "more"}));
    t.wait_text(&t.proj(), &id, "echo more");
    assert_eq!(t.fake_calls(), 2);
    // Small mid-chat, cache warm: a step down waits for a free point, no question.
    std::fs::write(t.p("t/size"), "SMALL").unwrap();
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "thanks"}),
    );
    t.wait_text(&t.proj(), &id, "echo thanks");
    assert_eq!(t.fake_calls(), 2, "stayed: no restart");
    assert!(
        routing().contains(r#""why":"step_down_waits""#),
        "{}",
        routing()
    );
    // A new message while a question waits sends the waiting one as it is.
    std::fs::write(t.p("t/size"), "LARGE").unwrap();
    r.call("session.send", json!({"path": p, "id": id, "text": "a"}));
    let ask2 = wait_event(&t, &id, "second ask", |e| {
        e["type"] == "ask" && e["id"] != ask_id.as_str()
    });
    assert!(ask2["text"].as_str().unwrap().contains("O1"), "{ask2}");
    // The next message stays on Sonnet whether it joins the running turn or is routed itself.
    std::fs::write(t.p("t/size"), "MEDIUM").unwrap();
    r.call("session.send", json!({"path": p, "id": id, "text": "b"}));
    t.wait_text(&t.proj(), &id, "echo a");
    // Both messages are handled before the router's calls are counted (the old race: "b" was
    // still being routed when the count was taken).
    t.wait_text(&t.proj(), &id, "echo b");
    t.wait_status(&t.proj(), &id, "idle");
    assert_eq!(t.fake_calls(), 2);
    // Picking a model ends Auto: no more questions.
    r.call(
        "session.model",
        json!({"path": p, "id": id, "model": "opus"}),
    );
    let routes = std::fs::read_to_string(t.p("t/routes")).unwrap();
    r.call("session.send", json!({"path": p, "id": id, "text": "c"}));
    t.wait_text(&t.proj(), &id, "echo c");
    assert_eq!(
        std::fs::read_to_string(t.p("t/routes")).unwrap(),
        routes,
        "no router call off Auto"
    );
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

#[test]
fn a_hidden_model_leaves_the_picker_and_comes_back_in_your_own_settings() {
    let t = T::new();
    std::fs::write(
        t.p("catalogue.json"),
        r#"{"anthropic": {"models": {
  "claude-haiku-9-1": {"name": "H1", "release_date": "2026-10-01", "cost": {"input": 1.0}},
  "claude-sonnet-9-1": {"name": "S1", "release_date": "2026-10-02", "cost": {"input": 3.0}}}}}"#,
    )
    .unwrap();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let pick = |r: &mut Rpc| {
        let c = r.call("chat.choices", json!({"path": p}));
        let m = c["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["value"] == "sonnet")
            .cloned()
            .unwrap_or_else(|| panic!("{c}"));
        (m["pick"].as_bool().unwrap(), m["auto"].clone(), c)
    };
    assert!(pick(&mut r).0);
    r.call(
        "settings.set",
        json!({"path": p, "key": "route.hidden", "value": ["sonnet"]}),
    );
    let (on, auto, c) = pick(&mut r);
    assert!(!on, "{c}");
    assert_eq!(auto, json!(1), "Auto keeps it: {c}");
    assert_eq!(c["hidden"], json!(["sonnet"]));
    r.call(
        "settings.set",
        json!({"path": p, "key": "route.hidden", "value": []}),
    );
    assert!(pick(&mut r).0);
    let user = std::fs::read_to_string(t.p("state/prefs/prism.toml")).unwrap();
    assert!(user.contains("hidden = []"), "{user}");
    let proj = std::fs::read_to_string(t.proj().join(".prism/prism.toml")).unwrap();
    assert!(
        !proj.contains("\"sonnet\"]"),
        "the project file is not touched"
    );
    r.close();
}

#[test]
fn a_model_that_cannot_be_reached_asks_before_anything_is_sent() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    // A server of your own (user settings: a project may not name servers) that nothing answers
    // at: port 1 on this computer.
    let prefs = t.p("state/prefs/prism.toml");
    std::fs::create_dir_all(prefs.parent().unwrap()).unwrap();
    let text = std::fs::read_to_string(&prefs).unwrap_or_default();
    std::fs::write(
        &prefs,
        format!("{text}\n[models.dead]\nmodel = \"dead-1\"\nbase_url = \"http://127.0.0.1:1\"\n"),
    )
    .unwrap();
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call(
        "session.model",
        json!({"path": p, "id": id, "model": "dead"}),
    );
    r.call("session.send", json!({"path": p, "id": id, "text": "hi"}));
    let ask = wait_event(&t, &id, "probe card", |e| {
        e["type"] == "ask" && e["id"].as_str().unwrap_or("").starts_with("probe")
    });
    let text = ask["text"].as_str().unwrap();
    assert!(
        text.contains("can't be reached")
            && text.contains("127.0.0.1:1")
            && text.contains("Nothing was sent"),
        "{ask}"
    );
    assert_eq!(ask["choices"][0]["key"], "retry", "{ask}");
    assert_eq!(ask["choices"][1]["key"], "stop", "{ask}");
    assert_eq!(t.fake_calls(), 0, "no silent switch to another model");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "choose", "ask": ask["id"], "key": "stop"}),
    );
    wait_event(&t, &id, "stopped note", |e| note_has(e, "Not sent."));
    assert_eq!(t.fake_calls(), 0);
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

#[test]
fn a_file_sent_over_the_connection_is_staged_and_goes_with_the_message() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let bytes = b"remote notes".to_vec();
    let staged = r.call(
        "upload.stage",
        json!({"path":p,"name":"note.txt","data":prism_core::rpc::b64_encode(&bytes)}),
    );
    let file = staged["path"].as_str().unwrap().to_string();
    assert!(file.starts_with(".prism/uploads/"), "{staged}");
    assert_eq!(staged["size"], 12);
    assert_eq!(std::fs::read(t.proj().join(&file)).unwrap(), bytes);
    // Not base64 and an empty file are refused in words.
    for data in ["!!", ""] {
        assert_eq!(
            r.fail("upload.stage", json!({"path":p,"name":"a.txt","data":data}))
                .0,
            "bad_params"
        );
    }
    // A draft nobody sends is thrown away; a path that is no draft is refused.
    r.call("upload.discard", json!({"path":p,"file":file}));
    assert!(!t.proj().join(&file).exists());
    assert_eq!(
        r.fail("upload.discard", json!({"path":p,"file":"../x"})).0,
        "not_found"
    );
    // A staged file goes with the message and is claimed into the chat's library.
    let staged = r.call(
        "upload.stage",
        json!({"path":p,"name":"note.txt","data":prism_core::rpc::b64_encode(&bytes)}),
    );
    let file = staged["path"].as_str().unwrap();
    let id = r.call("session.start", json!({"path":p,"chat":"new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call(
        "session.send",
        json!({"path":p,"id":id,"files":[file],"text":"read it","cid":"up-1"}),
    );
    let user = wait_event(&t, &id, "user", |e| e["type"] == "user");
    let kept = user["files"][0].as_str().unwrap();
    assert!(
        kept.starts_with(".prism/chats/") && kept.ends_with("note.txt"),
        "{user}"
    );
    assert_eq!(std::fs::read(t.proj().join(kept)).unwrap(), bytes);
    r.call("session.control", json!({"path":p,"id":id,"cmd":"stop"}));
    r.close();
}

#[test]
fn the_effort_of_a_chat_is_set_in_order_with_its_messages() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path":p,"chat":"new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        r.fail(
            "session.control",
            json!({"path":p,"id":id,"cmd":"effort","level":"loud"})
        )
        .0,
        "bad_params"
    );
    r.call(
        "session.control",
        json!({"path":p,"id":id,"cmd":"effort","level":"high"}),
    );
    r.call(
        "session.send",
        json!({"path":p,"id":id,"text":"after","cid":"e-1"}),
    );
    let inbox = std::fs::read_to_string(t.live_dir(&t.proj(), &id).join("inbox.jsonl")).unwrap();
    let lines: Vec<Value> = inbox
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let at = |f: &dyn Fn(&Value) -> bool| lines.iter().position(f).unwrap();
    let set = at(&|l| l["set_model"]["effort"] == "high");
    assert_eq!(lines[set]["set_model"]["model"], "auto");
    assert!(set < at(&|l| l["text"] == "after"), "{inbox}");
    // Empty is the model's default.
    r.call(
        "session.control",
        json!({"path":p,"id":id,"cmd":"effort","level":""}),
    );
    r.call("session.control", json!({"path":p,"id":id,"cmd":"stop"}));
    r.close();
}

#[test]
fn the_model_of_a_chat_is_set_as_a_control_in_order_with_its_messages() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path":p,"chat":"new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    // An effort that is no level is refused; so is a model of the wrong type.
    assert_eq!(
        r.fail(
            "session.control",
            json!({"path":p,"id":id,"cmd":"model","model":"haiku","effort":"loud"})
        )
        .0,
        "bad_params"
    );
    r.call(
        "session.control",
        json!({"path":p,"id":id,"cmd":"model","model":"haiku","effort":"low"}),
    );
    r.call(
        "session.send",
        json!({"path":p,"id":id,"text":"after","cid":"m-1"}),
    );
    let inbox = std::fs::read_to_string(t.live_dir(&t.proj(), &id).join("inbox.jsonl")).unwrap();
    let lines: Vec<Value> = inbox
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let at = |f: &dyn Fn(&Value) -> bool| lines.iter().position(f).unwrap();
    let set = at(&|l| l["set_model"]["model"] == "haiku");
    assert_eq!(lines[set]["set_model"]["effort"], "low");
    assert!(set < at(&|l| l["text"] == "after"), "{inbox}");
    // Without a model it is Auto again.
    r.call(
        "session.control",
        json!({"path":p,"id":id,"cmd":"model","model":"auto"}),
    );
    r.call("session.control", json!({"path":p,"id":id,"cmd":"stop"}));
    r.close();
}

#[test]
fn a_draft_is_claimed_once_and_only_by_its_chat() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let ws = prism_core::workspace::Workspace::at(t.proj());
    let file = prism_core::attachments::stage(&ws, "part.png", b"image").unwrap();
    let mut sent = None;
    for _ in 0..2 {
        let id = r.call("session.start", json!({"path":p,"chat":"new"}))["id"]
            .as_str()
            .unwrap()
            .to_string();
        let params = json!({"path":p,"id":id,"files":[file],"cid":"file-test"});
        if let Some(ref original) = sent {
            assert_eq!(r.fail("session.send", params).0, "bad_path");
            assert_eq!(
                r.fail("session.send", json!({"path":p,"id":id,"files":[original]}))
                    .0,
                "bad_path"
            );
        } else {
            r.call("session.send", params.clone());
            r.call("session.send", params);
            let user = wait_event(&t, &id, "user", |e| e["type"] == "user");
            let path = user["files"][0].as_str().unwrap();
            assert!(path.starts_with(".prism/chats/") && t.proj().join(path).is_file());
            poll("attachment instruction", || {
                t.texts(&t.proj(), &id)
                    .into_iter()
                    .find(|x| x.contains("see the image") && x.contains(path))
            });
            sent = Some(path.to_string());
        }
        r.call("session.control", json!({"path":p,"id":id,"cmd":"stop"}));
    }
    r.close();
}

#[test]
fn attached_files_reach_the_agent_by_path_and_show_as_files_again() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    std::fs::create_dir_all(t.proj().join(".prism/uploads/d")).unwrap();
    std::fs::write(t.proj().join(".prism/uploads/d/pic.png"), "x").unwrap();
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    // Files alone, without words.
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "", "files": [".prism/uploads/d/pic.png"]}),
    );
    let user = wait_event(&t, &id, "user", |e| e["type"] == "user");
    assert_eq!(user["text"], "", "{user}");
    assert_eq!(user["files"], json!([".prism/uploads/d/pic.png"]), "{user}");
    // The agent got the lines that name the file and say there is no message.
    poll("the agent's message", || {
        t.texts(&t.proj(), &id)
            .into_iter()
            .find(|x| x.contains("pic.png") && x.contains("without a message"))
    });
    let chat = t.state(&t.proj(), &id)["chat"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        r.fail("session.send", json!({"path": p, "id": id, "text": " "}))
            .0,
        "bad_params"
    );
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    // Reopened, the message shows as the file again, without the lines for the agent.
    let again = r.call("session.start", json!({"path": p, "chat": chat}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let replayed = wait_event(&t, &again, "replayed", |e| e["type"] == "user");
    assert_eq!(replayed["text"], "", "{replayed}");
    assert_eq!(
        replayed["files"],
        json!([".prism/uploads/d/pic.png"]),
        "{replayed}"
    );
    r.close();
}

#[test]
fn chat_choices_offer_auto_the_families_and_your_own_models_with_their_efforts() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let toml = t.proj().join(".prism/prism.toml");
    let text = std::fs::read_to_string(&toml).unwrap();
    std::fs::write(
        &toml,
        format!("{text}\n[models.qwen4]\nmodel = \"qwen4\"\n[models.qwen5]\nbackend = \"pi\"\nprovider = \"lab\"\nmodel = \"qwen5-35b-a3b\"\nthinking = \"high\"\nthinking_format = \"qwen-chat-template\"\n[models.local]\nbackend = \"pi\"\nprovider = \"lab\"\nmodel = \"local-9b\"\n"),
    )
    .unwrap();
    let c = r.call("chat.choices", json!({"path": p}));
    assert_eq!(c["show"], true, "models are shown by default: {c}");
    assert_eq!(c["model"], "auto");
    let models = c["models"].as_array().unwrap();
    assert_eq!(models[0]["value"], "auto");
    assert_eq!(models[0]["label"], "Auto");
    assert_eq!(models[0]["efforts"][0], "low", "{c}");
    let own = models
        .iter()
        .find(|m| m["value"] == "qwen4")
        .unwrap_or_else(|| panic!("{c}"));
    assert_eq!(own["own"], true);
    assert_eq!(
        own["efforts"],
        json!(["low", "medium", "high", "xhigh", "max"]),
        "a Claude Code entry of your own on Anthropic's service takes the effort sent to it"
    );
    // A model pi runs: named by the model id it runs, with pi's thinking levels.
    let local = models.iter().find(|m| m["value"] == "local").unwrap();
    assert_eq!(local["label"], "local");
    assert_eq!(local["name"], "local-9b", "{local}");
    assert_eq!(
        local["efforts"],
        json!(["off", "minimal", "low", "medium", "high", "xhigh", "max"])
    );
    assert_eq!(local["on_off"], false);
    // A server that only switches thinking on or off offers just that.
    let q = models.iter().find(|m| m["value"] == "qwen5").unwrap();
    assert_eq!(q["name"], "qwen5-35b-a3b");
    assert_eq!(q["efforts"], json!(["off", "high"]));
    assert_eq!(q["on_off"], true);
    r.close();
}

#[test]
fn slash_list_filters_the_commands_file_like_the_popup() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let all = r.call("slash.list", json!({"path": p}))["commands"].clone();
    let all = all.as_array().unwrap();
    assert!(all.len() > 20, "{all:?}");
    assert_eq!(all[0]["name"], "topic:list");
    assert_eq!(all[0]["category"], "topic");
    let help = all.iter().find(|c| c["name"] == "help").unwrap();
    assert_eq!(help["category"], "");
    assert_eq!(help["completion"], "/help");
    let some = r.call("slash.list", json!({"path": p, "query": "topic:n"}))["commands"].clone();
    assert_eq!(some[0]["name"], "topic:new", "{some}");
    assert_eq!(some[0]["completion"], "/topic:new ");
    let none = r.call("slash.list", json!({"path": p, "query": "zzzz"}));
    assert_eq!(none["commands"], json!([]));
    r.close();
}

// ---- Plan it with me, its cards and its build ----

/// Interviewer replies as the fake prints them inside JSON (`\n` is two characters).
const PLAN_Q: &str = "Stage: areas\\nQ1. Do you want tags?\\nQ2. Do you want search?";
const PLAN_DRAFT: &str = "Stage: drafts\\n## Area 1 of 1: Tags\\n[1] A tag is written #word.\\n[2] Tags list in the sidebar. (assumed)\\n[3] Clicking a tag filters the notes. (assumed)";
const PLAN_DONE: &str = "[ans A1] -> 1\\n[ans A2] -> 2\\n[ans A3] -> 3\\nStage: read-back\\nStage: area-check\\nStage: assumptions\\nDONE\\nReason: every area is covered\\n```json\\n[{\\\"id\\\":\\\"T01\\\",\\\"title\\\":\\\"Tags\\\",\\\"acceptance\\\":\\\"type #a, see tag a\\\",\\\"spec\\\":\\\"s\\\",\\\"lines\\\":[1],\\\"est_lines\\\":40},{\\\"id\\\":\\\"T02\\\",\\\"title\\\":\\\"Filter\\\",\\\"acceptance\\\":\\\"click a tag\\\",\\\"spec\\\":\\\"s\\\",\\\"lines\\\":[3],\\\"est_lines\\\":450}]\\n```";
const PLAN_PIECES: &str = "Two pieces.\\n```json\\n[{\\\"id\\\":\\\"X1\\\",\\\"title\\\":\\\"Filter list\\\",\\\"acceptance\\\":\\\"a\\\",\\\"lines\\\":[3],\\\"est_lines\\\":200},{\\\"id\\\":\\\"X2\\\",\\\"title\\\":\\\"Filter click\\\",\\\"acceptance\\\":\\\"b\\\",\\\"lines\\\":[3],\\\"est_lines\\\":200}]\\n```";

fn tfile(t: &T, name: &str) -> String {
    std::fs::read_to_string(t.p(&format!("t/{name}"))).unwrap_or_default()
}

/// The next one-shot call of the fake answers `text`.
fn next_reply(t: &T, text: &str) -> usize {
    let n = std::fs::read_to_string(t.p("t/oneshot"))
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0)
        + 1;
    std::fs::write(t.p(&format!("t/reply.{n}")), text).unwrap();
    n
}

#[test]
fn a_plan_runs_its_interview_over_rpc_like_the_window() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let l = r.call("plan.list", json!({"path": p}));
    assert_eq!(l["plans"], json!([]));
    assert_eq!(l["modes"][0]["label"], "New app");
    assert_eq!(l["modes"][0]["depth"], "thorough", "{l}");
    assert_eq!(l["modes"][1]["depth"], "quick");
    assert!(l["depths"][0]["note"].as_str().unwrap().len() > 10, "{l}");
    // The first turn: the idea, and numbered questions back, streamed as they come.
    let k = next_reply(&t, PLAN_Q);
    let s = r.call(
        "plan.start",
        json!({"path": p, "idea": "a notes app", "mode": "new", "depth": "quick"}),
    );
    assert!(s["error"].is_null(), "{s}");
    assert_eq!(tfile(&t, &format!("prompt.{k}")), "a notes app");
    let plan = &s["plan"];
    let id = plan["id"].as_str().unwrap().to_string();
    assert_eq!(plan["phase"], "questions");
    assert_eq!(plan["depth"], "quick");
    assert_eq!(plan["items"][1]["n"], 2);
    assert_eq!(plan["progress"]["stage"], "Finding areas");
    let prose = &plan["messages"][1]["blocks"][0];
    assert_eq!(prose["kind"], "prose");
    assert_eq!(prose["lines"][0]["q"], 1, "{prose}");
    // Answers by number, in the words of the window ("Confirm"); the agent hears its own markers.
    let k = next_reply(&t, PLAN_DRAFT);
    let s = r.call(
        "plan.send",
        json!({"path": p, "plan": id, "text": "1. Confirm\n2. yes, search too"}),
    );
    assert!(s["error"].is_null(), "{s}");
    assert!(
        tfile(&t, &format!("prompt.{k}")).contains("Q1: ok\nQ2: yes, search too"),
        "{}",
        tfile(&t, &format!("prompt.{k}"))
    );
    let plan = &s["plan"];
    assert_eq!(plan["phase"], "lines");
    assert_eq!(plan["progress"]["unsettled_assumed"], 2);
    assert_eq!(plan["last_lines"], json!([1, 2, 3]));
    // A click on a line, then Confirm for every open line; both go with the next message.
    let v = r.call(
        "plan.answer",
        json!({"path": p, "plan": id, "line": 2, "state": "changed", "text": "Tags list on top"}),
    );
    assert_eq!(v["lines"][1]["state"], "changed");
    assert_eq!(v["lines"][1]["unsent"], true);
    let v = r.call(
        "plan.answer",
        json!({"path": p, "plan": id, "state": "confirmed"}),
    );
    assert_eq!(v["progress"]["text"], "Area 1 of 1 · 3 lines confirmed");
    let (kind, _) = r.fail(
        "plan.answer",
        json!({"path": p, "plan": id, "line": 99, "state": "confirmed"}),
    );
    assert_eq!(kind, "not_found");
    // The list shows the plan in progress; plan.get reads it back (resume).
    let l = r.call("plan.list", json!({"path": p}));
    assert_eq!(l["plans"][0]["id"], id.as_str());
    assert_eq!(l["plans"][0]["done"], false);
    let g = r.call("plan.get", json!({"path": p, "plan": id}));
    assert_eq!(g["lines"].as_array().unwrap().len(), 3);
    // The last turn ends the plan: the cards are there.
    let k = next_reply(&t, PLAN_DONE);
    let s = r.call("plan.send", json!({"path": p, "plan": id, "text": ""}));
    assert!(s["error"].is_null(), "{s}");
    let sent = tfile(&t, &format!("prompt.{k}"));
    assert!(
        sent.starts_with("1: ok\n2: change: Tags list on top\n3: ok"),
        "{sent}"
    );
    let plan = &s["plan"];
    assert_eq!(plan["finished"]["tickets"], 2, "{plan}");
    assert_eq!(plan["cards"]["areas"][0]["name"], "Tags");
    assert_eq!(plan["cards"]["cards"]["T02"]["can_split"], true);
    assert_eq!(plan["cards"]["cards"]["T01"]["status_label"], "Not started");
    let (kind, _) = r.fail("plan.send", json!({"path": p, "plan": id, "text": "more"}));
    assert_eq!(kind, "bad_params", "a done plan takes no more answers");
    let (kind, _) = r.fail("plan.get", json!({"path": p, "plan": "plan-1"}));
    assert_eq!(kind, "not_found");
    r.close();
}

/// A finished plan with two cards (T01, T02 of 450 lines), as the interview leaves it.
fn finished_plan(t: &T, r: &mut Rpc) -> String {
    let p = path(t);
    next_reply(t, PLAN_DRAFT);
    let s = r.call(
        "plan.start",
        json!({"path": p, "idea": "a notes app", "mode": "new"}),
    );
    let id = s["plan"]["id"].as_str().unwrap().to_string();
    next_reply(t, PLAN_DONE);
    let s = r.call(
        "plan.send",
        json!({"path": p, "plan": id, "text": "all fine"}),
    );
    assert_eq!(s["plan"]["finished"]["tickets"], 2, "{s}");
    id
}

#[test]
fn cards_take_the_windows_actions_and_a_split_only_once_agreed() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = finished_plan(&t, &mut r);
    let act = |r: &mut Rpc, a: Value| {
        let mut a = a;
        a["path"] = json!(p);
        a["plan"] = json!(id);
        r.call("cards.act", a)
    };
    let v = act(&mut r, json!({"act": "do_next", "card": "T02"}));
    assert_eq!(v["notice"], "T02 will be done next.");
    assert_eq!(v["plan"]["cards"]["cards"]["T02"]["next"], true);
    assert_eq!(
        v["plan"]["cards"]["areas"][0]["cards"],
        json!(["T02", "T01"]),
        "{v}"
    );
    assert_eq!(v["plan"]["cards"]["cards"]["T02"]["can_up"], false);
    let v = act(&mut r, json!({"act": "move", "card": "T02", "step": 1}));
    assert_eq!(
        v["plan"]["cards"]["areas"][0]["cards"],
        json!(["T01", "T02"]),
        "{v}"
    );
    let v = act(&mut r, json!({"act": "hold", "card": "T01", "on": true}));
    assert_eq!(v["plan"]["cards"]["cards"]["T01"]["held"], true);
    let v = act(
        &mut r,
        json!({"act": "comment", "card": "T01", "text": "keep it small", "label": "T01 Tags"}),
    );
    assert_eq!(v["plan"]["cards"]["cards"]["T01"]["queued"], 1);
    assert!(v["notice"]
        .as_str()
        .unwrap()
        .starts_with("Comment on T01 Tags"));
    let v = act(&mut r, json!({"act": "mark_done", "card": "T01"}));
    assert_eq!(v["plan"]["cards"]["cards"]["T01"]["status"], "done");
    let v = act(&mut r, json!({"act": "archive", "card": "T01", "on": true}));
    assert_eq!(v["plan"]["cards"]["cards"]["T01"]["archived"], true);
    assert_eq!(v["plan"]["cards"]["has_archived"], true);
    // A card that is done can be edited, and moving it puts it back to To do.
    let v = act(
        &mut r,
        json!({"act": "edit", "card": "T01", "title": "Tags again", "acceptance": "a", "spec": "b"}),
    );
    assert_eq!(v["plan"]["cards"]["cards"]["T01"]["title"], "Tags again");
    assert_eq!(v["plan"]["cards"]["cards"]["T01"]["status"], "done");
    let v = act(&mut r, json!({"act": "move", "card": "T01", "step": 1}));
    assert_eq!(v["plan"]["cards"]["cards"]["T01"]["status"], "not_started");
    // A card that is running cannot be edited or moved, and the reason is in plain words.
    let f = std::path::Path::new(&p)
        .join(".prism/plans")
        .join(&id)
        .join("plan.json");
    let mut j: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    j["cards"]["T01"]["status"] = json!("in_progress");
    std::fs::write(&f, j.to_string()).unwrap();
    for a in [
        json!({"act": "edit", "card": "T01", "title": "x"}),
        json!({"act": "move", "card": "T01", "step": 1}),
        json!({"act": "move_to", "card": "T01", "area": 1}),
    ] {
        let mut a = a;
        a["path"] = json!(p);
        a["plan"] = json!(id);
        let (kind, msg) = r.fail("cards.act", a);
        assert_eq!(kind, "bad_params");
        assert_eq!(
            msg,
            "This card is running. Stop it first to edit or move it."
        );
    }
    j["cards"]["T01"]["status"] = json!("done");
    std::fs::write(&f, j.to_string()).unwrap();
    let (kind, _) = r.fail(
        "cards.act",
        json!({"path": p, "plan": id, "act": "fly", "card": "T01"}),
    );
    assert_eq!(kind, "bad_params");
    // Split asks the agent for pieces; nothing changes until they are taken in.
    let k = next_reply(&t, PLAN_PIECES);
    let a = r.call(
        "cards.ask",
        json!({"path": p, "plan": id, "kind": "split", "card": "T02"}),
    );
    assert!(tfile(&t, &format!("prompt.{k}")).contains("Split this card."));
    assert_eq!(a["text"], "Two pieces.");
    assert_eq!(a["cards"].as_array().unwrap().len(), 2);
    let g = r.call("plan.get", json!({"path": p, "plan": id}));
    assert!(g["cards"]["cards"]["T02"].is_object(), "still one card");
    let v = act(
        &mut r,
        json!({"act": "split", "card": "T02", "cards": a["cards"]}),
    );
    assert!(
        v["notice"].as_str().unwrap().starts_with("T02 is now "),
        "{v}"
    );
    assert_eq!(
        v["plan"]["cards"]["cards"]["T03"]["title"], "Filter click",
        "{v}"
    );
    // Nothing is building; stopping says so.
    let s = r.call("build.stop", json!({"path": p, "plan": id}));
    assert_eq!(s["stopping"], false);
    assert_eq!(g["build"]["running"], false);
    r.close();
}

#[test]
fn a_build_needs_a_finished_plan() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    // An empty folder has nothing to fix yet: the bug choice is greyed out.
    let (kind, msg) = r.fail("plan.start", json!({"path": p, "idea": "x", "mode": "bug"}));
    assert_eq!(kind, "bad_params");
    assert!(msg.contains("Start with New app"), "{msg}");
    // Once the folder holds a finished plan, a bug plan starts straight away.
    let d = std::path::Path::new(&p).join(".prism/plans/0-earlier");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("plan.json"),
        r#"{"id":"0-earlier","idea":"earlier","created":1,"updated":1,"messages":[],"lines":{},"finished":{"reason":"r","tickets":0,"files":[],"note":""}}"#,
    )
    .unwrap();
    next_reply(&t, PLAN_Q);
    let s = r.call("plan.start", json!({"path": p, "idea": "x", "mode": "bug"}));
    let id = s["plan"]["id"].as_str().unwrap();
    assert_eq!(s["plan"]["mode_label"], "Fix a bug");
    let (kind, _) = r.fail("build.start", json!({"path": p, "plan": id}));
    assert_eq!(kind, "bad_params");
    let (kind, _) = r.fail(
        "plan.start",
        json!({"path": p, "idea": "x", "mode": "poem"}),
    );
    assert_eq!(kind, "bad_params");
    r.close();
}

#[test]
fn the_folder_browser_lists_folders_in_the_home_folder_only() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let home = t.p("rhome");
    std::fs::create_dir_all(home.join("shop/src")).unwrap();
    std::fs::create_dir_all(home.join(".secret")).unwrap();
    std::fs::write(home.join("notes.txt"), "x").unwrap();
    let d = r.call("fs.dirs", json!({}));
    let names: Vec<&str> = d["dirs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"proj") && names.contains(&"shop"), "{d}");
    assert!(
        !names.contains(&".secret") && !names.contains(&"notes.txt"),
        "{d}"
    );
    assert!(d["parent"].is_null(), "nothing above home: {d}");
    assert_eq!(d["roots"][0]["name"], "Home");
    let proj = d["dirs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "proj")
        .unwrap();
    assert_eq!(proj["prism"], true);
    let shop = r.call("fs.dirs", json!({"path": "~/shop"}));
    assert_eq!(shop["dirs"][0]["name"], "src");
    assert!(shop["parent"].is_string());
    let (kind, _) = r.fail("fs.dirs", json!({"path": t.p("ws").display().to_string()}));
    assert_eq!(kind, "bad_path", "outside home");
    let (kind, _) = r.fail("fs.dirs", json!({"path": "~/shop/../.."}));
    assert_eq!(kind, "bad_path", "no way out with ..");
    // Add a folder: it is set up at once; take it off the list later (it stays on disk).
    let a = r.call("projects.add", json!({"path": "~/shop"}));
    assert_eq!(a["initialised"], true);
    assert!(home.join("shop/.prism/prism.toml").is_file());
    assert_eq!(a["name"], "shop");
    let listed = std::fs::read_to_string(t.p("state/web-projects.json")).unwrap();
    assert!(listed.contains("shop"), "{listed}");
    r.call("init", json!({"path": "~/shop"}));
    assert!(home.join("shop/.prism").is_dir());
    let (kind, _) = r.fail(
        "projects.add",
        json!({"path": t.p("ws").display().to_string()}),
    );
    assert_eq!(kind, "bad_path");
    // Start a new project inside a browsed folder: made, git-initialised, listed.
    let n = r.call(
        "projects.create",
        json!({"parent": "~/shop", "name": "fresh"}),
    );
    assert_eq!(n["name"], "fresh");
    assert_eq!(n["initialised"], true);
    assert!(home.join("shop/fresh/.git").exists(), "git init ran");
    let listed = std::fs::read_to_string(t.p("state/web-projects.json")).unwrap();
    assert!(listed.contains("fresh"), "{listed}");
    let (kind, msg) = r.fail(
        "projects.create",
        json!({"parent": "~/shop", "name": "fresh"}),
    );
    assert_eq!(kind, "bad_path");
    assert!(
        msg.contains("A folder named fresh is already here."),
        "{msg}"
    );
    for bad in ["", "  ", "a/b", "a\\b", ".", "..", ".hidden"] {
        let (kind, _) = r.fail("projects.create", json!({"parent": "~/shop", "name": bad}));
        assert_eq!(kind, "bad_params", "{bad:?}");
    }
    let (kind, _) = r.fail(
        "projects.create",
        json!({"parent": t.p("ws").display().to_string(), "name": "x"}),
    );
    assert_eq!(kind, "bad_path", "outside home");
    assert!(!t.p("ws").join("x").exists());
    // A chat project: set up at once with its kind in its own config; back to an app clears it.
    let c = r.call(
        "projects.create",
        json!({"parent": "~/shop", "name": "talk", "kind": "chat"}),
    );
    assert_eq!(c["initialised"], true);
    let toml = home.join("shop/talk/.prism/prism.toml");
    assert!(std::fs::read_to_string(&toml)
        .unwrap()
        .contains("[project]\nkind = \"chat\""));
    assert!(home.join("shop/talk/.git").exists());
    assert_eq!(
        r.call("status", json!({"path": "~/shop/talk"}))["kind"],
        "chat"
    );

    let k = r.call(
        "projects.kind",
        json!({"path": "~/shop/talk", "kind": "app"}),
    );
    assert_eq!(k["kind"], "app");
    assert!(!std::fs::read_to_string(&toml)
        .unwrap()
        .contains("[project]"));
    assert_eq!(
        r.call("status", json!({"path": "~/shop/talk"}))["kind"],
        "app"
    );
    r.call(
        "projects.kind",
        json!({"path": "~/shop/talk", "kind": "chat"}),
    );
    assert_eq!(
        r.call("status", json!({"path": "~/shop/talk"}))["kind"],
        "chat"
    );
    let (kind, _) = r.fail("projects.kind", json!({"path": "~/shop/talk", "kind": "x"}));
    assert_eq!(kind, "bad_params");
    std::fs::create_dir_all(home.join("plain")).unwrap();
    let (kind, _) = r.fail("projects.kind", json!({"path": "~/plain", "kind": "chat"}));
    assert_eq!(kind, "not_initialised");
    let (kind, _) = r.fail(
        "projects.create",
        json!({"parent": "~/shop", "name": "y", "kind": "zzz"}),
    );
    assert_eq!(kind, "bad_params");
    let g = r.call("projects.remove", json!({"path": "~/shop"}));
    assert_eq!(g["removed"], true);
    assert!(home.join("shop/.prism").is_dir(), "nothing on disk changes");
    let listed: Value =
        serde_json::from_str(&std::fs::read_to_string(t.p("state/web-projects.json")).unwrap())
            .unwrap();
    let added: Vec<&str> = listed["added"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap())
        .collect();
    assert!(!added.iter().any(|p| p.ends_with("/shop")), "{added:?}");
    assert_eq!(
        added.len(),
        2,
        "only the two projects made above: {added:?}"
    );
    assert_eq!(listed["hidden"].as_array().unwrap().len(), 1);
    r.close();
}

/// The lines of `git status --porcelain` in `dir`.
fn git_in(dir: &std::path::Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {o:?}");
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn a_listed_folder_is_set_up_by_itself_and_keeps_prism_out_of_git() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let home = t.p("rhome");
    let repo = home.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git_in(&repo, &["init", "-q"]);
    let a = r.call("projects.add", json!({"path": "~/repo"}));
    assert_eq!(a["initialised"], true, "{a}");
    assert_eq!(
        std::fs::read_to_string(repo.join(".prism/.gitignore")).unwrap(),
        prism_core::init::GITIGNORE
    );
    // A chat in it: nothing of .prism/ but its .gitignore shows in git.
    let p = repo.display().to_string();
    let id = r.call("session.start", json!({"path": p}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call("session.send", json!({"path": p, "id": id, "text": "hi"}));
    t.wait_text(&repo, &id, "echo hi");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    let status = git_in(&repo, &["status", "--porcelain", "--untracked-files=all"]);
    assert_eq!(status.trim(), "?? .prism/.gitignore", "{status}");

    // Listed before projects were set up when added: set up the first time it is used.
    std::fs::remove_dir_all(repo.join(".prism")).unwrap();
    assert_eq!(r.call("status", json!({"path": p}))["setup"], true);
    assert!(repo.join(".prism/prism.toml").is_file());
    // An older .prism/ without a .gitignore gets one when it is opened; a person's own is kept.
    std::fs::remove_file(repo.join(".prism/.gitignore")).unwrap();
    r.call("sessions", json!({"path": p}));
    assert!(repo.join(".prism/.gitignore").is_file());
    std::fs::write(repo.join(".prism/.gitignore"), "mine/\n").unwrap();
    r.call("sessions", json!({"path": p}));
    assert_eq!(
        std::fs::read_to_string(repo.join(".prism/.gitignore")).unwrap(),
        "mine/\n"
    );

    // A folder Prism cannot write in: listed, not set up, and status says why in words.
    use std::os::unix::fs::PermissionsExt;
    let ro = home.join("locked");
    std::fs::create_dir_all(&ro).unwrap();
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(ro.join("probe"), "").is_err() {
        let a = r.call("projects.add", json!({"path": "~/locked"}));
        assert_eq!(a["initialised"], false, "{a}");
        let why = a["setup_error"].as_str().unwrap();
        assert!(why.contains("can't write in this folder"), "{why}");
        let st = r.call("status", json!({"path": "~/locked"}));
        assert_eq!(st["setup"], false);
        assert_eq!(st["setup_error"], why);
        let (kind, msg) = r.fail("sessions", json!({"path": "~/locked"}));
        assert_eq!((kind.as_str(), msg.as_str()), ("not_initialised", why));
    }
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
    r.close();
}

#[test]
fn a_folder_of_repos_is_set_up_but_never_made_a_repo() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let u = t.p("rhome/umbrella");
    for repo in ["poc", "lib"] {
        std::fs::create_dir_all(u.join(repo)).unwrap();
        git_in(&u.join(repo), &["init", "-q"]);
    }
    r.call("projects.add", json!({"path": "~/umbrella"}));
    let st = r.call("status", json!({"path": "~/umbrella"}));
    let names: Vec<&str> = st["inner_repos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["lib", "poc"], "{st}");
    let p = u.display().to_string();
    let id = r.call("session.start", json!({"path": p}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call("session.send", json!({"path": p, "id": id, "text": "hi"}));
    t.wait_text(&u, &id, "echo hi");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    assert!(!u.join(".git").exists(), "a chat turn made no repo");
    // A repo added as its own project is set up and is no folder of repos.
    let a = r.call("projects.add", json!({"path": "~/umbrella/poc"}));
    assert_eq!(a["initialised"], true);
    let st = r.call("status", json!({"path": "~/umbrella/poc"}));
    assert!(st.get("inner_repos").is_none(), "{st}");
    assert!(!u.join(".git").exists());
    r.close();
}

#[test]
fn removing_a_project_keeps_trashes_or_deletes_its_folder() {
    let mut t = T::new();
    let data = t.p("rhome/.local/share");
    t.extra_env
        .push(("XDG_DATA_HOME".into(), data.display().to_string()));
    let mut r = Rpc::open(&t);
    let home = t.p("rhome");
    for d in ["keep", "bin1", "gone", "outer/inner"] {
        std::fs::create_dir_all(home.join(d)).unwrap();
        r.call("projects.add", json!({"path": format!("~/{d}")}));
    }
    std::fs::write(home.join("gone/notes.txt"), "x").unwrap();
    // Keep (the default): off the list, on disk as it was.
    let k = r.call("projects.remove", json!({"path": "~/keep"}));
    assert_eq!(
        (k["removed"].as_bool(), k["folder"].as_str()),
        (Some(true), Some("kept"))
    );
    assert!(home.join("keep/.prism").is_dir());
    // Trash: the folder and its .trashinfo in the home trash.
    let b = r.call(
        "projects.remove",
        json!({"path": "~/bin1", "folder": "trash"}),
    );
    assert_eq!(b["folder"], "trashed");
    assert!(!home.join("bin1").exists());
    // macOS keeps its trash in ~/.Trash with no notes; elsewhere the freedesktop.org home trash.
    let mac = cfg!(target_os = "macos");
    let files = if mac {
        home.join(".Trash")
    } else {
        data.join("Trash/files")
    };
    assert!(files.join("bin1/.prism").is_dir());
    if !mac {
        let info = std::fs::read_to_string(data.join("Trash/info/bin1.trashinfo")).unwrap();
        let real = home.canonicalize().unwrap().join("bin1");
        assert!(info.starts_with("[Trash Info]\nPath="), "{info}");
        assert!(
            info.contains(&format!("Path={}\n", real.display())),
            "{info}"
        );
        assert!(info.contains("DeletionDate=2"), "{info}");
    }
    // A second one of the same name gets its own name.
    std::fs::create_dir_all(home.join("bin1")).unwrap();
    r.call("projects.add", json!({"path": "~/bin1"}));
    r.call(
        "projects.remove",
        json!({"path": "~/bin1", "folder": "trash"}),
    );
    assert!(files.join("bin1.2").is_dir());
    assert!(mac || data.join("Trash/info/bin1.2.trashinfo").is_file());
    // Delete: gone for good.
    let g = r.call(
        "projects.remove",
        json!({"path": "~/gone", "folder": "delete"}),
    );
    assert_eq!(g["folder"], "deleted");
    assert!(!home.join("gone").exists());
    // Refused, in words: the home folder, a folder holding another project, outside home.
    for (path, words) in [
        ("~", "home folder"),
        ("~/outer", "holds another project (inner)"),
    ] {
        for how in ["trash", "delete"] {
            let (kind, msg) = r.fail("projects.remove", json!({"path": path, "folder": how}));
            assert_eq!(kind, "bad_path", "{path} {how}");
            assert!(msg.contains(words), "{msg}");
        }
    }
    assert!(home.join("outer/inner/.prism").is_dir());
    // A folder that is not on the list is never moved or deleted by path.
    std::fs::create_dir_all(home.join("stray")).unwrap();
    for how in ["trash", "delete"] {
        let (kind, msg) = r.fail("projects.remove", json!({"path": "~/stray", "folder": how}));
        assert_eq!(kind, "bad_path", "{how}");
        assert!(msg.contains("project list"), "{msg}");
    }
    assert!(home.join("stray").is_dir());
    let outside = t.p("ws").display().to_string();
    let (kind, _) = r.fail(
        "projects.remove",
        json!({"path": outside, "folder": "delete"}),
    );
    assert_eq!(kind, "bad_path");
    assert!(t.p("ws/.prism").is_dir());
    let (kind, _) = r.fail(
        "projects.remove",
        json!({"path": "~/outer", "folder": "burn"}),
    );
    assert_eq!(kind, "bad_params");
    r.close();
}

// ---- a model of your own runs on pi in a chat holder ----

/// A fake `pi --mode json`: call N logs its argv and prompt (`pi-argv.N`, `pi-stdin.N`) and
/// answers "pi says hi" (or, when `pi-length.N` exists, runs out of room thinking: no text,
/// `stopReason` length). Like pi, it continues the session whose file `--session` names and
/// otherwise starts session `pi-N`, kept as `<--session-dir>/0_pi-N.jsonl`.
const FAKE_PI: &str = r#"#!/bin/sh
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "0.0.0-fake"; exit 0; fi
n=$(( $(cat "$D/pn" 2>/dev/null || echo 0) + 1 ))
echo $n > "$D/pn"
printf '%s\0' "$@" > "$D/pi-argv.$n"
cat > "$D/pi-stdin.$n"
while [ -f "$D/pi-hold" ]; do sleep 0.1; done
dir=; file=; prev=
for a in "$@"; do
  case "$prev" in --session-dir) dir=$a;; --session) file=$a;; esac
  prev=$a
done
if [ -n "$file" ]; then
  sid=${file##*_}; sid=${sid%.jsonl}
else
  sid="pi-$n"
  if [ -n "$dir" ]; then mkdir -p "$dir"; : > "$dir/0_$sid.jsonl"; fi
fi
echo '{"type":"session","version":3,"id":"'$sid'","cwd":"."}'
if [ -f "$D/pi-length.$n" ]; then
echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"thinking","thinking":"hmm"}],"usage":{"input":120,"output":4000},"stopReason":"length"}}'
else
echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"pi says hi"}],"usage":{"input":120,"output":10},"stopReason":"stop"}}'
fi
echo '{"type":"agent_settled","aborted":false}'
"#;

/// A project with `qwen4`, a model of your own that pi runs (no sandbox: the fake logs to t/),
/// and a fake pi; `medium` is qwen4 when `routed`.
fn pi_project(routed: bool) -> T {
    let mut t = T::new();
    std::fs::write(t.p("bin/pi"), FAKE_PI).unwrap();
    make_executable(&t.p("bin/pi"));
    t.extra_env
        .push(("PRISM_PI_BIN".into(), t.p("bin/pi").display().to_string()));
    let toml = t.proj().join(".prism/prism.toml");
    let mut text =
        std::fs::read_to_string(&toml)
            .unwrap()
            .replacen("enabled = true", "enabled = false", 1);
    if routed {
        text = text.replacen("medium = \"sonnet\"", "medium = \"qwen4\"", 1);
    }
    std::fs::write(
        &toml,
        format!("{text}\n[models.qwen4]\nbackend = \"pi\"\nprovider = \"lab\"\nmodel = \"qwen4-35b-a3b\"\n"),
    )
    .unwrap();
    t
}

fn pi_argv(t: &T, n: usize) -> Vec<String> {
    let text = tfile(t, &format!("pi-argv.{n}"));
    assert!(!text.is_empty(), "pi call {n} did not happen");
    text.split('\0').map(String::from).collect()
}

fn model_of(a: &[String]) -> String {
    a.iter()
        .position(|x| x == "--model")
        .map(|i| a[i + 1].clone())
        .unwrap_or_default()
}

#[test]
fn model_choices_and_messages_apply_in_the_order_they_were_sent() {
    let t = pi_project(false);
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call("session.send", json!({"path": p, "id": id, "text": "one"}));
    t.wait_text(&t.proj(), &id, "echo one");
    t.wait_status(&t.proj(), &id, "idle");
    // While a turn runs, one after the other (each taken before the next is sent, as the web
    // app sends them): pi for "two", then back to Auto for "three".
    std::fs::write(t.p("t/tools.slow"), "").unwrap();
    std::fs::write(t.p("t/pause.slow"), "2").unwrap();
    r.call("session.send", json!({"path": p, "id": id, "text": "slow"}));
    t.wait_status(&t.proj(), &id, "working");
    r.call(
        "session.model",
        json!({"path": p, "id": id, "model": "qwen4"}),
    );
    r.call("session.send", json!({"path": p, "id": id, "text": "two"}));
    r.call(
        "session.model",
        json!({"path": p, "id": id, "model": "auto"}),
    );
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "three"}),
    );
    // Back on Claude (a new conversation there, handed the topic's messages).
    let answered = |what: &'static str| {
        poll(what, || {
            t.texts(&t.proj(), &id)
                .iter()
                .any(|x| x.starts_with("echo ") && x.ends_with(what))
                .then_some(())
        })
    };
    answered("three");
    assert_eq!(model_of(&pi_argv(&t, 1)), "qwen4-35b-a3b", "two ran on pi");
    let texts = t.texts(&t.proj(), &id);
    assert!(!texts.iter().any(|x| x == "echo two"), "{texts:?}");
    // A choice sent after a message applies from the next one.
    t.wait_status(&t.proj(), &id, "idle");
    r.call("session.send", json!({"path": p, "id": id, "text": "slow"}));
    t.wait_status(&t.proj(), &id, "working");
    r.call("session.send", json!({"path": p, "id": id, "text": "four"}));
    r.call(
        "session.model",
        json!({"path": p, "id": id, "model": "qwen4"}),
    );
    poll("four answered", || {
        t.texts(&t.proj(), &id)
            .iter()
            .any(|x| x.contains("four"))
            .then_some(())
    });
    t.wait_status(&t.proj(), &id, "idle");
    assert!(tfile(&t, "pi-argv.2").is_empty(), "four ran on pi");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

#[test]
fn a_model_choice_for_a_holder_that_died_is_refused() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    t.wait_status(&t.proj(), &id, "idle");
    crash_holder(t.state(&t.proj(), &id)["pid"].as_u64().unwrap());
    let (kind, msg) = r.fail(
        "session.model",
        json!({"path": p, "id": id, "model": "opus"}),
    );
    assert_eq!(kind, "session_ended", "{msg}");
    r.close();
}

#[test]
fn a_text_model_gets_the_office_file_in_the_library_and_a_picture_warning() {
    let t = pi_project(false);
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path":p,"chat":"new","model":"qwen4"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let ws = prism_core::workspace::Workspace::at(t.proj());
    let doc = prism_core::attachments::stage(
        &ws,
        "spec.docx",
        include_bytes!("../../prism-core/tests/fixtures/attachments/spec.docx"),
    )
    .unwrap();
    let pic = prism_core::attachments::stage(&ws, "pic.png", b"image").unwrap();
    r.call(
        "session.send",
        json!({"path":p,"id":id,"files":[doc,pic],"text":"compare"}),
    );
    t.wait_text(&t.proj(), &id, "pi says hi");
    let prompt = tfile(&t, "pi-stdin.1");
    assert!(
        prompt.contains("document 1 (1 page)")
            && prompt.contains("prism docs search")
            && prompt.contains("cannot see images")
            && !prompt.contains("Example spec"),
        "{prompt}"
    );
    r.call("session.control", json!({"path":p,"id":id,"cmd":"stop"}));
    r.close();
}

#[test]
fn a_chat_holder_runs_a_picked_pi_model_on_pi() {
    let t = pi_project(false);
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path": p, "chat": "new", "model": "qwen4", "effort": "minimal"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call("session.send", json!({"path": p, "id": id, "text": "one"}));
    t.wait_text(&t.proj(), &id, "pi says hi");
    let a = pi_argv(&t, 1);
    assert_eq!(model_of(&a), "qwen4-35b-a3b", "{a:?}");
    let level = a.iter().position(|x| x == "--thinking").map(|i| &a[i + 1]);
    assert_eq!(level.map(String::as_str), Some("minimal"), "{a:?}");
    assert_eq!(t.fake_calls(), 0, "the claude CLI was started");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

#[test]
fn a_pi_answer_that_ran_out_of_room_thinking_is_tried_once_more_with_thinking_off() {
    let t = pi_project(false);
    let mut r = Rpc::open(&t);
    let p = path(&t);
    std::fs::write(t.p("t/pi-length.1"), "").unwrap();
    let id = r.call(
        "session.start",
        json!({"path": p, "chat": "new", "model": "qwen4", "effort": "high"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call("session.send", json!({"path": p, "id": id, "text": "one"}));
    wait_event(&t, &id, "retry note", |e| {
        note_has(e, "Trying once more with thinking off")
    });
    t.wait_text(&t.proj(), &id, "pi says hi");
    let level = |a: Vec<String>| {
        a.iter()
            .position(|x| x == "--thinking")
            .map(|i| a[i + 1].clone())
    };
    assert_eq!(level(pi_argv(&t, 1)).as_deref(), Some("high"));
    assert_eq!(level(pi_argv(&t, 2)).as_deref(), Some("off"));
    assert!(tfile(&t, "pi-stdin.2").contains("one"));
    // Once only, and the chat's own effort is back for the next message.
    r.call("session.send", json!({"path": p, "id": id, "text": "two"}));
    poll("third call", || {
        (!tfile(&t, "pi-argv.3").is_empty()).then_some(())
    });
    assert_eq!(level(pi_argv(&t, 3)).as_deref(), Some("high"));
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

#[test]
fn a_local_single_slot_server_takes_turns_and_a_waiting_chat_says_it_is_busy() {
    let t = pi_project(false);
    // A server of your own on this computer (one call at a time); something answers there.
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let prefs = t.p("state/prefs/prism.toml");
    std::fs::create_dir_all(prefs.parent().unwrap()).unwrap();
    std::fs::write(
        &prefs,
        format!("[models.solo]\nbackend = \"pi\"\nbase_url = \"http://127.0.0.1:{port}/v1\"\nmodel = \"solo-1\"\n"),
    )
    .unwrap();
    // Another program (any front end or process) holds the slot.
    let lock = t.p(&format!("state/slots/127.0.0.1_{port}.lock"));
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    let held = std::fs::File::create(&lock).unwrap();
    held.try_lock().unwrap();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path": p, "chat": "new", "model": "solo"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call("session.send", json!({"path": p, "id": id, "text": "one"}));
    wait_event(&t, &id, "busy", |e| {
        e["type"] == "status" && e["status"] == "busy:solo"
    });
    std::thread::sleep(Duration::from_millis(700));
    assert!(tfile(&t, "pi-argv.1").is_empty(), "it waited for the slot");
    drop(held);
    t.wait_text(&t.proj(), &id, "pi says hi");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
    drop(server);
}

#[test]
fn a_server_with_two_slots_takes_two_chats_at_once_and_the_third_says_it_is_busy() {
    let t = pi_project(false);
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let prefs = t.p("state/prefs/prism.toml");
    std::fs::create_dir_all(prefs.parent().unwrap()).unwrap();
    std::fs::write(
        &prefs,
        format!("[models.duo]\nbackend = \"pi\"\nbase_url = \"http://127.0.0.1:{port}/v1\"\nmodel = \"duo-1\"\nslots = 2\n"),
    )
    .unwrap();
    // The fake pi keeps each call open until the hold file is removed.
    std::fs::write(t.p("t/pi-hold"), "").unwrap();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let mut chats = Vec::new();
    for _ in 0..3 {
        chats.push(
            r.call(
                "session.start",
                json!({"path": p, "chat": "new", "model": "duo"}),
            )["id"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    for (n, id) in chats.iter().take(2).enumerate() {
        r.call("session.send", json!({"path": p, "id": id, "text": "go"}));
        poll("a call to start", || {
            (!tfile(&t, &format!("pi-argv.{}", n + 1)).is_empty()).then_some(())
        });
    }
    let third = &chats[2];
    r.call(
        "session.send",
        json!({"path": p, "id": third, "text": "go"}),
    );
    wait_event(&t, third, "busy", |e| {
        e["type"] == "status" && e["status"] == "busy:duo"
    });
    std::thread::sleep(Duration::from_millis(700));
    assert!(
        tfile(&t, "pi-argv.3").is_empty(),
        "the third call ran with both slots taken"
    );
    // One of the two ends: the third starts.
    std::fs::remove_file(t.p("t/pi-hold")).unwrap();
    t.wait_text(&t.proj(), third, "pi says hi");
    for id in &chats {
        r.call(
            "session.control",
            json!({"path": p, "id": id, "cmd": "stop"}),
        );
    }
    r.close();
    drop(server);
}

#[test]
fn auto_routes_a_message_to_a_pi_model_on_pi() {
    let t = pi_project(true);
    let mut r = Rpc::open(&t);
    let p = path(&t);
    std::fs::write(t.p("t/size"), "MEDIUM").unwrap();
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "design it"}),
    );
    t.wait_text(&t.proj(), &id, "pi says hi");
    assert!(tfile(&t, "route.1").contains("design it"));
    assert_eq!(model_of(&pi_argv(&t, 1)), "qwen4-35b-a3b");
    assert_eq!(t.fake_calls(), 0, "the claude CLI was started");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

#[test]
fn a_switch_from_haiku_to_a_pi_model_starts_fresh_on_pi_and_says_so() {
    let t = pi_project(false);
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path": p, "chat": "new", "model": "haiku"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call("session.send", json!({"path": p, "id": id, "text": "one"}));
    t.wait_text(&t.proj(), &id, "echo one");
    assert_eq!(t.fake_calls(), 1);
    // The model change and the message right behind it: the message goes to the new model.
    r.call(
        "session.model",
        json!({"path": p, "id": id, "model": "qwen4"}),
    );
    r.call("session.send", json!({"path": p, "id": id, "text": "two"}));
    t.wait_text(&t.proj(), &id, "pi says hi");
    assert_eq!(
        t.fake_calls(),
        1,
        "the second message went to the claude CLI"
    );
    assert_eq!(model_of(&pi_argv(&t, 1)), "qwen4-35b-a3b");
    wait_event(&t, &id, "the switch note", |e| {
        note_has(e, "starts a new conversation")
    });
    // pi is handed the exchange so far in its first prompt, not only told where it is.
    let prompt = tfile(&t, "pi-stdin.1");
    assert!(
        prompt.contains("[Earlier in this conversation, with another model]")
            && prompt.contains("User: one\n\nAssistant: echo one")
            && prompt.contains("[New message]\ntwo\n\nMode: Ask."),
        "{prompt}"
    );
    // And back on Claude: its new session is handed what pi said.
    t.wait_status(&t.proj(), &id, "idle");
    r.call(
        "session.model",
        json!({"path": p, "id": id, "model": "haiku"}),
    );
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "three"}),
    );
    poll("claude started again", || {
        (t.fake_calls() == 2).then_some(())
    });
    let sent = poll("claude's first message", || {
        Some(tfile(&t, "live-input")).filter(|s| s.contains("three"))
    });
    assert!(
        sent.contains("[Earlier in this conversation, with another model]")
            && sent.contains("User: one")
            && sent.contains("User: two")
            && sent.contains("Assistant: pi says hi"),
        "{sent}"
    );
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

/// The value after `flag` in pi call `n`'s arguments.
fn pi_flag(t: &T, n: usize, flag: &str) -> Option<String> {
    let a = pi_argv(t, n);
    a.iter().position(|x| x == flag).map(|i| a[i + 1].clone())
}

#[test]
fn pi_turns_of_a_topic_continue_one_pi_session_and_a_lost_one_hands_over_the_messages() {
    let t = pi_project(false);
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let start = |r: &mut Rpc, chat: &str| {
        r.call(
            "session.start",
            json!({"path": p, "chat": chat, "model": "qwen4"}),
        )["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let send = |r: &mut Rpc, id: &str, text: &str, n: usize| {
        r.call("session.send", json!({"path": p, "id": id, "text": text}));
        poll("the pi call", || {
            (!tfile(&t, &format!("pi-argv.{n}")).is_empty()).then_some(())
        });
        t.wait_status(&t.proj(), id, "idle");
    };
    let id = start(&mut r, "new");
    send(&mut r, &id, "one", 1);
    let sessions = t.p("state/pi-sessions");
    assert_eq!(
        pi_flag(&t, 1, "--session-dir"),
        Some(sessions.display().to_string())
    );
    assert_eq!(pi_flag(&t, 1, "--session"), None, "a new session");
    // The next message continues pi's own session: the file of the id pi reported.
    send(&mut r, &id, "two", 2);
    let file = sessions.join("0_pi-1.jsonl").display().to_string();
    assert_eq!(pi_flag(&t, 2, "--session").as_deref(), Some(file.as_str()));
    assert!(!tfile(&t, "pi-stdin.2").contains("Earlier in this conversation"));
    // The chat closed and opened again still continues it.
    let chat = r.call("chats", json!({"path": p}))["chats"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    let id = start(&mut r, &chat);
    send(&mut r, &id, "three", 3);
    assert_eq!(pi_flag(&t, 3, "--session").as_deref(), Some(file.as_str()));
    // A session pi no longer has: a new one, handed the topic's latest messages.
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    std::fs::remove_file(&file).unwrap();
    let id = start(&mut r, &chat);
    send(&mut r, &id, "four", 4);
    assert_eq!(pi_flag(&t, 4, "--session"), None);
    let prompt = tfile(&t, "pi-stdin.4");
    assert!(
        prompt.contains("[Earlier in this conversation]")
            && prompt.contains("User: one\n\nAssistant: pi says hi")
            && prompt.contains("User: three\n\nAssistant: pi says hi")
            && prompt.contains("[New message]\nfour\n\nMode: Ask."),
        "{prompt}"
    );
    // Still the same model: the note says so, not that another model had the conversation.
    wait_event(&t, &id, "the fresh-session note", |e| {
        note_has(e, "can't continue the earlier one")
    });
    assert!(!t
        .events(&t.proj(), &id)
        .iter()
        .any(|e| note_has(&e["event"], "can't continue the one")));
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

/// Compact on pi: the summary is written in a fork of pi's own session file (the chat's
/// session stays as it was), and the next message starts a fresh pi session from it.
#[test]
fn compact_on_pi_forks_its_session_for_the_summary_and_starts_fresh() {
    let t = pi_project(false);
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path": p, "chat": "new", "model": "qwen4"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call("session.send", json!({"path": p, "id": id, "text": "one"}));
    poll("pi call 1", || {
        (!tfile(&t, "pi-argv.1").is_empty()).then_some(())
    });
    t.wait_status(&t.proj(), &id, "idle");
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "/chat:compact"}),
    );
    wait_event(&t, &id, "the compaction", |e| note_has(e, "Compacted"));
    let file = t.p("state/pi-sessions/0_pi-1.jsonl").display().to_string();
    assert_eq!(pi_flag(&t, 2, "--fork").as_deref(), Some(file.as_str()));
    let asked = tfile(&t, "pi-stdin.2");
    assert!(
        asked.contains("Write a handoff note") && !asked.contains("is in "),
        "the session carries the conversation: {asked}"
    );
    t.wait_status(&t.proj(), &id, "idle");
    r.call("session.send", json!({"path": p, "id": id, "text": "two"}));
    // The summary and the latest messages lead the fresh session's first message.
    poll("pi call 3", || {
        let prompt = tfile(&t, "pi-stdin.3");
        (prompt.contains("handoff note:\n\npi says hi")
            && prompt.contains("User: one\n\nAssistant: pi says hi"))
        .then_some(())
    });
    assert_eq!(pi_flag(&t, 3, "--session"), None, "a fresh session");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

// ---- tiered fallback in a chat: the holder asks before it moves to the next harness ----

/// A fake `agy` (stream-json in and out): logs its arguments and stdin, answers "agy says hi".
const FAKE_AGY: &str = r#"#!/bin/sh
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "0.0.0-fake"; exit 0; fi
n=$(( $(cat "$D/an" 2>/dev/null || echo 0) + 1 ))
echo $n > "$D/an"
printf '%s\0' "$@" > "$D/agy-argv.$n"
cat > "$D/agy-stdin.$n"
echo '{"event":"init","conversation_id":"agy-'$n'","init":{"cwd":".","tools":[]}}'
echo '{"event":"step_update","step_update":{"conversation_id":"agy-'$n'","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"agy says "}}'
echo '{"event":"step_update","step_update":{"conversation_id":"agy-'$n'","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"hi","usage":{"input_tokens":20,"output_tokens":4,"cache_read_tokens":0}}}'
echo '{"event":"result","result":{"conversation_id":"agy-'$n'","status":"SUCCESS","response":"agy says hi","duration_seconds":1,"num_turns":1,"usage":{"input_tokens":20,"output_tokens":4}}}'
"#;

/// A project whose chat runs on Sonnet, a fake agy, no sandbox (the fakes log to t/), and the
/// message `limit` answered by Claude's stream-json usage limit; `order` is the user's fallback
/// list (none: no list).
fn fallback_project(order: Option<&str>) -> T {
    let mut t = T::new();
    std::fs::write(t.p("bin/agy"), FAKE_AGY).unwrap();
    make_executable(&t.p("bin/agy"));
    t.extra_env
        .push(("PRISM_AGY_BIN".into(), t.p("bin/agy").display().to_string()));
    let toml = t.proj().join(".prism/prism.toml");
    let text =
        std::fs::read_to_string(&toml)
            .unwrap()
            .replacen("enabled = true", "enabled = false", 1);
    std::fs::write(&toml, text).unwrap();
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    std::fs::write(
        t.p("t/tools.limit"),
        format!("{{\"type\":\"rate_limit_event\",\"rate_limit_info\":{{\"status\":\"rejected\",\"resetsAt\":{at}}}}}\n"),
    )
    .unwrap();
    if let Some(o) = order {
        std::fs::create_dir_all(t.p("state/prefs")).unwrap();
        std::fs::write(
            t.p("state/prefs/prism.toml"),
            format!("[fallback]\norder = {o}\n"),
        )
        .unwrap();
    }
    t
}

fn fallback_lines(t: &T) -> Vec<Value> {
    std::fs::read_to_string(t.proj().join(".prism/runs/fallbacks.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn a_chat_out_of_tokens_asks_before_it_moves_down_the_fallback_list() {
    let t = fallback_project(Some(r#"["claude", "agy", "qwen4"]"#));
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path": p, "chat": "new", "model": "sonnet"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "limit"}),
    );
    let ask = wait_event(&t, &id, "fallback ask", |e| e["type"] == "ask");
    let text = ask["text"].as_str().unwrap();
    assert!(
        text.starts_with("Claude is out of tokens until ")
            && text.ends_with("Continue on gemini-4-neon-medium via Antigravity?"),
        "the real model, named: {ask}"
    );
    assert_eq!(ask["choices"][0]["key"], "continue", "{ask}");
    assert_eq!(ask["choices"][1]["key"], "stop", "{ask}");
    assert_eq!(tfile(&t, "an"), "", "nothing moves before the answer");
    // Stop: nothing moves, nothing is counted.
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "choose", "ask": ask["id"], "key": "stop"}),
    );
    wait_event(&t, &id, "stopped note", |e| note_has(e, "Stopped here"));
    assert!(fallback_lines(&t).is_empty());
    // Again, and Continue: a new session on agy with the same message, counted and said.
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "limit"}),
    );
    let ask2 = wait_event(&t, &id, "second ask", |e| {
        e["type"] == "ask" && e["id"] != ask["id"]
    });
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "choose", "ask": ask2["id"], "key": "continue"}),
    );
    wait_event(&t, &id, "answered", |e| {
        e["type"] == "answered" && e["key"] == "continue"
    });
    let moved = wait_event(&t, &id, "fallback event", |e| e["type"] == "fallback");
    assert_eq!(moved["n"], 1, "{moved}");
    assert_eq!(moved["to"], "agy");
    assert_eq!(moved["model"], "gemini-4-neon-medium");
    wait_event(&t, &id, "moved note", |e| {
        note_has(e, "Fallback 1: Claude is out of tokens")
            && note_has(e, "Moved to gemini-4-neon-medium via Antigravity.")
    });
    t.wait_text(&t.proj(), &id, "agy says hi");
    let a: Vec<String> = tfile(&t, "agy-argv.1")
        .split('\0')
        .map(String::from)
        .collect();
    assert_eq!(model_of(&a), "gemini-4-neon-medium", "{a:?}");
    assert!(!a.iter().any(|x| x == "--conversation"), "fresh: {a:?}");
    assert!(tfile(&t, "agy-stdin.1").contains("limit"));
    let f = fallback_lines(&t);
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(
        (f[0]["place"].as_str(), f[0]["asked"].as_bool()),
        (Some("chat"), Some(true))
    );
    // The answer is tagged with the model that gave it.
    let init = wait_event(&t, &id, "agy init", |e| {
        e["type"] == "init" && e["session_id"] == "agy-1"
    });
    assert_eq!(init["model"], "gemini-4-neon-medium");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

#[test]
fn a_chat_without_a_fallback_list_never_moves() {
    let t = fallback_project(None);
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path": p, "chat": "new", "model": "sonnet"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "limit"}),
    );
    t.wait_text(&t.proj(), &id, "done limit");
    t.wait_status(&t.proj(), &id, "idle");
    let events = t.events(&t.proj(), &id);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e["event"]["type"].as_str(), Some("ask" | "fallback"))),
        "{events:?}"
    );
    assert_eq!(tfile(&t, "an"), "");
    assert!(fallback_lines(&t).is_empty());
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

#[test]
fn a_message_with_device_context_reaches_the_agent_with_a_short_block_and_shows_without_it() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let first = wait_event(&t, &id, "topics", |e| e["type"] == "topics");
    let chat = first["chat"].as_str().unwrap().to_string();
    let device = json!({"width": 390, "height": 664, "standalone": true, "touch": true,
        "screen": "chat", "picked": "div.app-box > button#send"});
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "the bar got huge", "device": device}),
    );
    wait_event(&t, &id, "the reply", |e| {
        e["type"] == "text" && e["text"] == "echo the bar got huge"
    });
    let got = std::fs::read_to_string(t.p("t/live-last")).unwrap();
    let got = got.as_str();
    for line in [
        "the bar got huge",
        "viewport: 390 x 664 px",
        "mode: Home Screen app",
        "touch: yes",
        "screen: chat",
        "picked element: div.app-box > button#send",
    ] {
        assert!(got.contains(line), "{line}: {got}");
    }
    // A slash command carries none, and a message without a device none either.
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "/help", "device": device}),
    );
    t.wait_status(&t.proj(), &id, "idle");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    // Reopened, the person's own words show, not the block.
    let again = r.call("session.start", json!({"path": p, "chat": chat}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let shown = wait_event(&t, &again, "replayed", |e| e["type"] == "user");
    assert_eq!(shown["text"], "the bar got huge", "{shown}");
}

#[test]
fn a_code_turn_that_changed_no_file_says_so_and_offers_no_undo() {
    let t = T::new();
    let proj = t.proj();
    std::fs::write(proj.join("a.txt"), "one\n").unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &["commit", "-q", "-m", "first"],
    ] {
        assert!(std::process::Command::new("git")
            .current_dir(&proj)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .status()
            .unwrap()
            .success());
    }
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "mode", "mode": "code"}),
    );
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "just look"}),
    );
    wait_event(&t, &id, "no change", |e| note_has(e, "No file changed"));
    t.wait_status(&proj, &id, "idle");
    // A turn that did change a file says nothing of the kind and offers its undo.
    std::fs::write(t.p("t/tools.edit it"), r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"e","name":"Edit","input":{"file_path":"a.txt","old_string":"one","new_string":"one\ntwo"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"e"}]}}
"#).unwrap();
    std::fs::write(t.p("t/run.edit it"), "echo two >> a.txt").unwrap();
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "edit it"}),
    );
    let cp = wait_event(&t, &id, "checkpoint", |e| {
        e["type"] == "checkpoint" && e["files"].as_array().is_some_and(|f| !f.is_empty())
    });
    let chat = t.state(&proj, &id)["chat"].clone();
    std::fs::write(proj.join("a.txt"), "later").unwrap();
    let result = r.call(
        "git.diff",
        json!({"path":p,"chat":chat,"checkpoint":cp["id"]}),
    );
    let diff = result["diff"].as_str().unwrap();
    assert!(diff.contains("+two") && !diff.contains("later"), "{diff}");
    assert_eq!(result["files"], json!(["a.txt"]));
    r.fail(
        "git.diff",
        json!({"path":p,"chat":chat,"checkpoint":"../1"}),
    );
}

/// Put a copy of the program where the pretend host runs it from, so a test can replace it the
/// way an update does (a new file renamed over the old one).
fn own_program(t: &T) -> std::path::PathBuf {
    let at = t.p("rbin/prism");
    std::fs::remove_file(&at).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_prism"), &at).unwrap();
    at
}

/// The copy that [`replace_program`] puts in place, made ahead: copying the program takes long
/// on a busy machine, and a turn that is meant to be running at the swap must not end meanwhile.
fn next_program(t: &T) -> std::path::PathBuf {
    let next = t.p("rbin/prism.next");
    std::fs::copy(env!("CARGO_BIN_EXE_prism"), &next).unwrap();
    // A different size, so the new file differs however fast the clock and inodes are reused.
    std::fs::OpenOptions::new()
        .append(true)
        .open(&next)
        .and_then(|mut f| f.write_all(b"\0"))
        .unwrap();
    next
}

fn replace_program(t: &T, at: &std::path::Path) {
    std::fs::rename(next_program(t), at).unwrap();
}

#[test]
fn a_holder_whose_program_was_replaced_hands_over_when_idle_and_keeps_the_conversation() {
    let t = T::new();
    let at = own_program(&t);
    let mut r = Rpc::open(&t);
    let p = path(&t);
    // A routed holder started without a chat gets a chat record anyway.
    let id = r.call("session.start", json!({"path": p, "routed": true}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let first = wait_event(&t, &id, "topics", |e| e["type"] == "topics");
    let chat = first["chat"].as_str().unwrap().to_string();
    assert!(!chat.is_empty(), "{first}");
    r.call("session.send", json!({"path": p, "id": id, "text": "one"}));
    t.wait_text(&t.proj(), &id, "echo one");
    t.wait_status(&t.proj(), &id, "idle");
    let before = t.state(&t.proj(), &id);
    assert!(before["build"].as_str().is_some_and(|b| !b.is_empty()));
    // The update: nothing is asked of the person or the viewers.
    replace_program(&t, &at);
    let after = poll("the new holder", || {
        let s = t.state(&t.proj(), &id);
        (s["pid"] != before["pid"] && s["build"] != before["build"] && s["status"] == "idle")
            .then_some(s)
    });
    assert_eq!(after["chat"], chat.as_str(), "{after}");
    // Same session, same conversation: the next message resumes it, on the new program.
    r.call("session.send", json!({"path": p, "id": id, "text": "two"}));
    t.wait_text(&t.proj(), &id, "echo two");
    assert_eq!(
        t.fake_calls(),
        2,
        "one claude before the handover, one after"
    );
    assert!(
        argv(&t, 2).iter().any(|x| x == "--resume"),
        "{:?}",
        argv(&t, 2)
    );
    let texts = t.texts(&t.proj(), &id);
    assert_eq!(
        texts.iter().filter(|x| *x == "echo one").count(),
        1,
        "{texts:?}"
    );
    // Its chat record answers: the topics event comes again, for the same chat.
    let topics: Vec<Value> = t
        .events(&t.proj(), &id)
        .into_iter()
        .map(|e| e["event"].clone())
        .filter(|e| e["type"] == "topics")
        .collect();
    assert!(topics.len() >= 2 && topics.iter().all(|e| e["chat"] == chat.as_str()));
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
}

#[test]
fn a_chat_on_a_pi_entry_keeps_the_entry_and_pi_after_a_handover() {
    let t = pi_project(false);
    let at = own_program(&t);
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path": p, "chat": "new", "model": "haiku"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call("session.send", json!({"path": p, "id": id, "text": "one"}));
    t.wait_text(&t.proj(), &id, "echo one");
    // Switched to the entry, and a turn run on it: the state's model is the backend's id now.
    r.call(
        "session.model",
        json!({"path": p, "id": id, "model": "qwen4"}),
    );
    r.call("session.send", json!({"path": p, "id": id, "text": "two"}));
    t.wait_text(&t.proj(), &id, "pi says hi");
    t.wait_status(&t.proj(), &id, "idle");
    let before = t.state(&t.proj(), &id);
    assert_eq!(before["model"], "qwen4-35b-a3b", "{before}");
    assert_eq!(before["pin"], "qwen4", "{before}");
    replace_program(&t, &at);
    let after = poll("the new holder", || {
        let s = t.state(&t.proj(), &id);
        (s["pid"] != before["pid"] && s["build"] != before["build"] && s["status"] == "idle")
            .then_some(s)
    });
    // The choice, not the backend's id, is what was carried.
    assert_eq!(after["pin"], "qwen4", "{after}");
    assert_eq!(after["model"], "qwen4", "{after}");
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "three"}),
    );
    poll("the third message on pi", || {
        (!tfile(&t, "pi-argv.2").is_empty()).then_some(())
    });
    assert_eq!(model_of(&pi_argv(&t, 2)), "qwen4-35b-a3b");
    assert_eq!(
        t.fake_calls(),
        1,
        "the claude CLI answered after the handover"
    );
    let notes: Vec<String> = t
        .events(&t.proj(), &id)
        .into_iter()
        .filter_map(|e| e["event"]["text"].as_str().map(String::from))
        .collect();
    assert!(
        !notes
            .iter()
            .any(|n| n.contains("issue with the selected model")),
        "{notes:?}"
    );
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

#[test]
fn an_auto_chat_stays_on_auto_after_a_handover() {
    let t = pi_project(true);
    let at = own_program(&t);
    let mut r = Rpc::open(&t);
    let p = path(&t);
    std::fs::write(t.p("t/size"), "SMALL").unwrap();
    let id = r.call("session.start", json!({"path": p, "routed": true}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call("session.send", json!({"path": p, "id": id, "text": "one"}));
    t.wait_text(&t.proj(), &id, "echo one");
    t.wait_status(&t.proj(), &id, "idle");
    let before = t.state(&t.proj(), &id);
    replace_program(&t, &at);
    let after = poll("the new holder", || {
        let s = t.state(&t.proj(), &id);
        (s["pid"] != before["pid"] && s["build"] != before["build"] && s["status"] == "idle")
            .then_some(s)
    });
    assert_eq!(after["pin"], "", "{after}");
    assert_eq!(after["model"], "", "{after}");
    // Still routed: a message the router rates larger goes to the pi entry of the medium size.
    std::fs::write(t.p("t/size"), "MEDIUM").unwrap();
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "design it"}),
    );
    t.wait_text(&t.proj(), &id, "pi says hi");
    assert_eq!(model_of(&pi_argv(&t, 1)), "qwen4-35b-a3b");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

#[test]
fn a_busy_holder_finishes_its_turn_before_it_hands_over() {
    let t = T::new();
    let at = own_program(&t);
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "routed": true}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    wait_event(&t, &id, "topics", |e| e["type"] == "topics");
    std::fs::write(t.p("t/tools.linger"), "").unwrap();
    std::fs::write(t.p("t/pause.linger"), "5").unwrap();
    let next = next_program(&t);
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "linger"}),
    );
    t.wait_status(&t.proj(), &id, "working");
    let before = t.state(&t.proj(), &id);
    std::fs::rename(&next, &at).unwrap();
    // While the turn runs, the same holder is there; its answer comes, then it hands over.
    // The pid is read before the answer is looked for: no answer yet at the later look means the
    // holder was still in its turn at the earlier one.
    let mut worked = 0;
    loop {
        let pid = t.state(&t.proj(), &id)["pid"].clone();
        if t.texts(&t.proj(), &id).iter().any(|x| x == "done linger") {
            break;
        }
        assert_eq!(pid, before["pid"], "handed over during the turn");
        worked += 1;
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        worked > 0,
        "the answer was there before the program was swapped"
    );
    poll("the new holder", || {
        (t.state(&t.proj(), &id)["pid"] != before["pid"]).then_some(())
    });
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
}

// Old-holder takeover is Linux only: the product finds a replaced program through /proc.
/// A holder of a Prism from before holders handed over by themselves, idle, whose program file
/// was replaced by this one: a shell run from a copy that is then replaced (so its program shows
/// as deleted), which ends when asked to stop unless `stays`. Its inbox has a message it took
/// (`one`, shown as a user event) and one it did not take yet (`pending`).
/// A child process that is killed and waited for when the test ends, also when it fails.
#[cfg(target_os = "linux")]
struct Reap(Child);

#[cfg(target_os = "linux")]
impl Drop for Reap {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(target_os = "linux")]
fn legacy_holder(t: &T, stays: bool) -> (String, Reap) {
    let exe = t.p("rbin/oldprism");
    std::fs::copy("/bin/sh", &exe).unwrap();
    std::fs::File::open(&exe).unwrap().sync_all().unwrap();
    let script = if stays {
        "trap '' TERM; while :; do sleep 1; done"
    } else {
        "while :; do sleep 1; done"
    };
    // Another test thread forking while the copy above was open for writing can still hold that
    // descriptor for a moment, so exec answers "text file busy". That is transient: retry.
    let mut tries = 0;
    let child = loop {
        match std::process::Command::new(&exe)
            .args(["-c", script])
            .spawn()
        {
            Ok(c) => break c,
            Err(e) if e.raw_os_error() == Some(26) && tries < 200 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(e) => panic!("start the old holder: {e}"),
        }
    };
    poll("the old holder to run", || {
        std::fs::read_link(format!("/proc/{}/exe", child.id()))
            .ok()
            .filter(|l| *l == exe)
    });
    let next = t.p("rbin/oldprism.next");
    std::fs::copy(env!("CARGO_BIN_EXE_prism"), &next).unwrap();
    std::fs::rename(&next, &exe).unwrap();
    let id = "s100".to_string();
    let dir = t.live_dir(&t.proj(), &id);
    std::fs::create_dir_all(&dir).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let state = json!({"id": id, "pid": child.id(), "session_id": "", "status": "idle",
        "model": "", "started": now, "updated": now, "heartbeat": now});
    std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    std::fs::write(
        dir.join("inbox.jsonl"),
        "{\"text\":\"one\",\"cid\":\"c1\"}\n{\"text\":\"pending\",\"cid\":\"c2\"}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("events.jsonl"),
        "{\"seq\":1,\"event\":{\"type\":\"user\",\"text\":\"one\",\"cid\":\"c1\"}}\n",
    )
    .unwrap();
    (id, Reap(child))
}

/// Session ids are local to a project. Other test projects also have an s100.
#[cfg(target_os = "linux")]
fn holders_of(t: &T, id: &str) -> usize {
    let project = t.proj().canonicalize().unwrap();
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter(|e| std::fs::read_link(e.path().join("cwd")).is_ok_and(|p| p == project))
        .filter_map(|e| std::fs::read(e.path().join("cmdline")).ok())
        .filter(|c| {
            let words: Vec<&[u8]> = c.split(|b| *b == 0).collect();
            words
                .windows(3)
                .any(|w| w[0] == b"session" && w[1] == b"serve" && w[2] == id.as_bytes())
        })
        .count()
}

#[cfg(target_os = "linux")]
#[test]
fn an_old_holder_is_replaced_once_and_its_unread_message_still_runs() {
    let t = T::new();
    let (id, mut old) = legacy_holder(&t, false);
    let p = path(&t);
    // Two viewers look at it at once: one takeover.
    let mut a = Rpc::open(&t);
    let mut b = Rpc::open(&t);
    a.send("session.attach", json!({"path": p, "id": id}));
    b.send("session.attach", json!({"path": p, "id": id}));
    poll("the old holder to stop", || old.0.try_wait().unwrap());
    // The message the old holder never took runs on the new one, once; the one it took does not
    // run again.
    a.events_until("echo pending");
    b.events_until("echo pending");
    assert_eq!(holders_of(&t, &id), 1, "one holder took the session over");
    let s = t.state(&t.proj(), &id);
    assert!(s["build"].as_str().is_some_and(|b| !b.is_empty()), "{s}");
    a.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    t.wait_status(&t.proj(), &id, "stopped");
    // Count after the holder has finished writing, including any duplicate delivery.
    let texts = t.texts(&t.proj(), &id);
    assert_eq!(
        texts.iter().filter(|x| *x == "echo pending").count(),
        1,
        "{texts:?}"
    );
    assert!(!texts.iter().any(|x| x == "echo one"), "{texts:?}");
    a.close();
    b.close();
}

#[cfg(target_os = "linux")]
#[test]
fn an_old_holder_that_does_not_stop_keeps_its_session() {
    let t = T::new();
    let (id, old) = legacy_holder(&t, true);
    let p = path(&t);
    let mut r = Rpc::open(&t);
    r.send("session.attach", json!({"path": p, "id": id}));
    // Attaching happens once the takeover was tried.
    r.note("session.viewers");
    assert_eq!(
        t.state(&t.proj(), &id)["pid"],
        old.0.id(),
        "no second holder"
    );
    assert_eq!(holders_of(&t, &id), 0, "no second holder");
    drop(old);
    r.close();
}

/// A page's stall report lands as one plain line in the state folder; text it should not carry
/// is cut, and a second note within a second is dropped.
#[test]
fn client_note_writes_one_short_line() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let ok = r.call(
        "client.note",
        json!({"kind": "timeout", "method": "session.send", "age_ms": 12000, "ready": 1,
               "visible": true, "standalone": true, "text": "secret words"}),
    );
    assert_eq!(ok["ok"], true);
    let log = std::fs::read_to_string(t.p("state/web-client.log")).unwrap();
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(
        log.contains(
            "kind=timeout method=session.send age_ms=12000 ready=1 visible=true standalone=true"
        ),
        "{log}"
    );
    assert!(!log.contains("secret"), "{log}");
    assert_eq!(r.call("client.note", json!({"kind": "again"}))["ok"], false);
}

#[test]
fn bound_pick_overrides_another_viewers_choice() {
    let t = pi_project(false);
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"].clone();
    let config = std::fs::read_to_string(t.proj().join(".prism/prism.toml")).unwrap();
    let entry = config
        .rsplit("[models.")
        .next()
        .unwrap()
        .split(']')
        .next()
        .unwrap();
    r.call(
        "session.model",
        json!({"path": p, "id": id, "model": "auto"}),
    );
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "one", "model": entry, "effort": "minimal"}),
    );
    let id = id.as_str().unwrap();
    t.wait_text(&t.proj(), id, "pi says hi");
    let args = pi_argv(&t, 1);
    assert!(args.windows(2).any(|w| w == ["--thinking", "minimal"]));
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

#[test]
fn bound_pick_is_refused_by_an_older_busy_holder() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = "s100";
    let dir = t.live_dir(&t.proj(), id);
    std::fs::create_dir_all(&dir).unwrap();
    let now = prism_core::detached::now();
    let state = json!({"id": id, "pid": std::process::id(), "session_id": "", "status": "working",
        "build": "previous", "model": "current", "started": now, "updated": now, "heartbeat": now});
    std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    for method in ["session.model", "session.send"] {
        r.fail(
            method,
            json!({"path": p, "id": id, "model": "different", "text": "one"}),
        );
    }
    assert!(!dir.join("inbox.jsonl").exists());
    for model in ["auto", "current"] {
        r.call(
            "session.send",
            json!({"path": p, "id": id, "model": model, "effort": "high", "text": model, "cid": model}),
        );
    }
    let inbox = std::fs::read_to_string(dir.join("inbox.jsonl")).unwrap();
    assert_eq!(inbox.lines().count(), 2);
    for line in inbox.lines() {
        let msg: Value = serde_json::from_str(line).unwrap();
        assert!(msg.get("set_model").is_none());
        assert_eq!(msg["text"], msg["cid"]);
    }
    r.close();
}

#[test]
fn observers_never_accept_messages_for_a_stopped_or_unreadable_holder() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = "s101";
    let dir = t.live_dir(&t.proj(), id);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("state.json");
    let mut state = prism_core::detached::State::new(id, "");
    state.heartbeat = 0;
    std::fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
    let params = json!({"path": p, "id": id, "text": "hello"});
    let send = r.send("session.send", params.clone());
    // A second observer publishes Stopped during the handover grace period.
    std::thread::sleep(Duration::from_millis(300));
    state.status = prism_core::detached::Status::Stopped;
    std::fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
    let result = r.response(send);
    assert!(result.get("error").is_some(), "{result}");
    std::fs::write(file, "{").unwrap();
    r.fail("session.send", params);
    assert!(!dir.join("inbox.jsonl").exists());
    r.close();
}

#[cfg(target_os = "linux")]
#[test]
fn a_stop_in_the_same_poll_runs_an_accepted_message_and_refuses_later_sends() {
    struct Paused(i32);
    impl Drop for Paused {
        fn drop(&mut self) {
            unsafe { libc::kill(self.0, libc::SIGCONT) };
        }
    }

    for routed in [false, true] {
        let t = T::new();
        let mut r = Rpc::open(&t);
        let p = path(&t);
        let start = r.call("session.start", json!({"path": p, "routed": routed}));
        let id = start["id"].as_str().unwrap();
        t.wait_status(&t.proj(), id, "idle");
        let pid = t.state(&t.proj(), id)["pid"].as_i64().unwrap() as i32;
        assert!(pid > 1);
        assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
        let paused = Paused(pid);
        poll("paused holder", || {
            let s = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
            s.contains("State:\tT").then_some(())
        });
        r.call(
            "session.send",
            json!({"path": p, "id": id, "text": "first"}),
        );
        let stop = r.send(
            "session.control",
            json!({"path": p, "id": id, "cmd": "stop"}),
        );
        let dir = t.live_dir(&t.proj(), id);
        poll("stop requested", || {
            std::fs::read_to_string(dir.join("control"))
                .ok()?
                .contains("stop")
                .then_some(())
        });
        let mut other = Rpc::open(&t);
        let late = other.send("session.send", json!({"path": p, "id": id, "text": "late"}));
        let reply = other.response(late);
        drop(paused);
        r.response(stop);
        assert!(
            t.texts(&t.proj(), id).iter().any(|s| s == "echo first"),
            "routed={routed}"
        );
        assert_eq!(reply["error"]["data"]["type"], "session_ended");
        other.close();
        r.close();
    }
}

#[test]
fn auto_stays_on_its_only_entry_even_without_a_rating() {
    for router in ["off", "auto", "cat >/dev/null; echo TRAITS:"] {
        let t = pi_project(false);
        let prefs = t.p("state/prefs/prism.toml");
        std::fs::create_dir_all(prefs.parent().unwrap()).unwrap();
        std::fs::write(
            prefs,
            format!("[route]\nauto = [\"qwen4\"]\n[chat]\nrouter = {router:?}\n"),
        )
        .unwrap();
        let mut r = Rpc::open(&t);
        let p = path(&t);
        let start = r.call("session.start", json!({"path": p, "chat": "new"}));
        let id = start["id"].as_str().unwrap();
        r.call(
            "session.send",
            json!({"path": p, "id": id, "text": "hello"}),
        );
        poll("a reply", || {
            (!t.texts(&t.proj(), id).is_empty()).then_some(())
        });
        assert_eq!(t.fake_calls(), 0, "wrong backend with {router}");
        assert!(tfile(&t, "route.1").is_empty());
        assert_eq!(model_of(&pi_argv(&t, 1)), "qwen4-35b-a3b");
        r.call(
            "session.control",
            json!({"path": p, "id": id, "cmd": "stop"}),
        );
        r.close();
    }
}

#[test]
fn a_saved_server_key_cannot_follow_an_address_change_into_a_probe() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let mut server = json!({"name":"lab", "harness":"claude", "address":"http://127.0.0.1:1",
        "model":"demo", "key":"private-test-value", "force":true});
    r.call("modelserver.save", server.clone());
    server["key"] = json!("");
    server["address"] = json!("http://127.0.0.1:2");
    server["replace"] = json!(true);
    let (_, message) = r.fail("modelserver.test", server.clone());
    assert!(message.contains("key") && !message.contains("private-test-value"));
    r.fail("modelserver.save", server);
    r.close();
}

#[test]
fn a_slow_start_keeps_the_viewer_and_admits_each_cid_in_order() {
    use prism_core::detached::{Paths, Status};
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let start = r.call("session.start", json!({"path": p, "chat": "new"}));
    let id = start["id"].as_str().unwrap();
    let paths = Paths {
        dir: t.live_dir(&t.proj(), id),
    };
    r.send("session.attach", json!({"path": p, "id": id}));
    r.note("session.viewers");
    // Hold publication at Starting while the real poll loop and fake
    // backend are available to catch any premature admission.
    let guard = paths.lock_state().unwrap();
    let mut state = paths.load_state().unwrap();
    state.status = Status::Starting;
    guard.write(&state).unwrap();
    let sends = ["first", "second", "first"].map(|text| {
        r.send(
            "session.send",
            json!({"path": p, "id": id, "text": text, "cid": text}),
        )
    });
    std::thread::sleep(Duration::from_secs(3));
    assert!(!paths.inbox().exists());
    assert_eq!(paths.count_viewers(), 1);
    let notes: Vec<_> = r.rx.try_iter().collect();
    assert!(
        notes.iter().all(|msg| msg.get("id").is_none()),
        "early response"
    );
    assert!(
        notes
            .iter()
            .any(|msg| msg["method"] == "session.progress" && msg["params"]["stream"] == sends[0]),
        "{notes:?}"
    );
    state.status = Status::Idle;
    guard.write(&state).unwrap();
    drop(guard);
    for send in sends {
        let reply = r.response(send);
        assert_eq!(reply["result"]["ok"], true, "{reply}");
    }
    let inbox = std::fs::read_to_string(paths.inbox()).unwrap();
    assert_eq!(
        inbox
            .lines()
            .map(prism_core::detached::inbox_text)
            .collect::<Vec<_>>(),
        ["first", "second"]
    );
    t.wait_text(&t.proj(), id, "echo second");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    assert_eq!(t.texts(&t.proj(), id), ["echo first", "echo second"]);
    r.close();
}

#[test]
fn start_reports_progress_before_reusing_a_slow_chat() {
    let t = T::new();
    let p = path(&t);
    let mut r = Rpc::open(&t);
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let paths = prism_core::detached::Paths {
        dir: t.live_dir(&t.proj(), &id),
    };
    let state = paths.load_state().unwrap();
    let lock = paths.lock_state().unwrap();
    let request = r.send("session.start", json!({"path": p, "chat": state.chat}));
    let progress = r.rx.recv_timeout(Duration::from_secs(5));
    drop(lock);
    let done = r.response(request);
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
    let progress = progress.unwrap();
    assert_eq!(progress["method"], "session.progress");
    assert_eq!(progress["params"]["stream"], request);
    assert_eq!(
        progress["params"]["message"],
        "This session is still starting."
    );
    assert_eq!(done["result"]["id"], id);
}

/// What Continue sends after the size card stopped the message `large`: the request again, with
/// what to do about it (never a bare "Continue.").
const RESUMED: &str =
    "Check what is already done before continuing this interrupted request. large";

#[test]
fn size_limit_asks_and_continue_is_only_for_this_turn() {
    let t = T::new();
    let large = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"partial"}],"usage":{"input_tokens":1001,"cache_read_input_tokens":98000,"cache_creation_input_tokens":1000}}}
"#;
    std::fs::write(t.p("t/tools.large"), large).unwrap();
    std::fs::write(t.p(&format!("t/tools.{RESUMED}")), large).unwrap();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path":p,"chat":"new","model":"sonnet"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut previous = Value::Null;
    for key in ["continue", "stop"] {
        r.call("session.send", json!({"path":p,"id":id,"text":"large"}));
        let ask = wait_event(&t, &id, "size card", |e| {
            e["type"] == "ask" && e["id"] != previous
        });
        assert!(
            ask["text"].as_str().unwrap().contains("grown very large"),
            "{ask}"
        );
        assert_eq!(ask["choices"][0]["label"], "Continue");
        assert_eq!(ask["choices"][1]["label"], "Stop here");
        previous = ask["id"].clone();
        r.call(
            "session.control",
            json!({"path":p,"id":id,"cmd":"choose","ask":previous,"key":key}),
        );
        wait_event(&t, &id, "choice", |e| {
            e["type"] == "answered" && e["id"] == previous
        });
        if key == "continue" {
            t.wait_text(&t.proj(), &id, &format!("done {RESUMED}"));
        }
    }
    assert_eq!(
        t.events(&t.proj(), &id)
            .iter()
            .filter(|e| e["event"]["type"] == "done")
            .count(),
        1
    );
}

#[test]
fn size_limit_asks_at_forty_steps_without_usage() {
    let t = T::new();
    let round = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"working"}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"e"}]}}
"#;
    std::fs::write(t.p("t/tools.long"), round.repeat(40)).unwrap();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path":p,"chat":"new","model":"sonnet"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call("session.send", json!({"path":p,"id":id,"text":"long"}));
    let ask = wait_event(&t, &id, "step card", |e| e["type"] == "ask");
    assert!(ask["text"].as_str().unwrap().contains("40 steps"), "{ask}");
}

#[test]
fn size_limit_keeps_a_code_checkpoint_for_undo() {
    let t = T::new();
    let proj = t.proj();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&proj)
        .status()
        .unwrap()
        .success());
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path":p,"chat":"new","model":"sonnet"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call(
        "session.control",
        json!({"path":p,"id":id,"cmd":"mode","mode":"code"}),
    );
    std::fs::write(t.p("t/tools.write"),r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"e","name":"Write","input":{"file_path":"added","content":"one"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"e"}]}}
"#).unwrap();
    std::fs::write(t.p("t/run.write"),r#"printf one > added
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"partial answer"}],"usage":{"input_tokens":100001}}}'
"#).unwrap();
    r.call("session.send", json!({"path":p,"id":id,"text":"write"}));
    let ask = wait_event(&t, &id, "size card", |e| e["type"] == "ask");
    let cp = wait_event(&t, &id, "checkpoint", |e| e["type"] == "checkpoint");
    assert_eq!(cp["files"], json!(["added"]), "{:?}", t.events(&proj, &id));
    assert!(proj.join("added").exists());
    r.call(
        "session.control",
        json!({"path":p,"id":id,"cmd":"choose","ask":ask["id"],"key":"stop"}),
    );
    r.call(
        "session.control",
        json!({"path":p,"id":id,"cmd":"undo","checkpoint":cp["id"]}),
    );
    poll("undo", || (!proj.join("added").exists()).then_some(()));
}

#[test]
fn interrupting_a_continuation_restores_the_size_limit() {
    let t = T::new();
    let large = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"partial"}],"usage":{"input_tokens":100001}}}
"#;
    std::fs::write(t.p("t/tools.large"), large).unwrap();
    std::fs::write(
        t.p(&format!("t/tools.{RESUMED}")),
        large.replace("partial", "resuming"),
    )
    .unwrap();
    std::fs::write(t.p(&format!("t/pause.{RESUMED}")), "20").unwrap();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path":p,"chat":"new","model":"sonnet","routed":true}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call("session.send", json!({"path":p,"id":id,"text":"large"}));
    let ask = wait_event(&t, &id, "size card", |e| e["type"] == "ask");
    r.call(
        "session.control",
        json!({"path":p,"id":id,"cmd":"choose","ask":ask["id"],"key":"continue"}),
    );
    t.wait_text(&t.proj(), &id, "resuming");
    r.call(
        "session.control",
        json!({"path":p,"id":id,"cmd":"interrupt","ordered":true}),
    );
    wait_event(&t, &id, "confirmed stop", |e| e["type"] == "interrupted");
    r.call("session.send", json!({"path":p,"id":id,"text":"large"}));
    let next = wait_event(&t, &id, "next turn", |e| {
        e["type"] == "done" || (e["type"] == "ask" && e["id"] != ask["id"])
    });
    assert_eq!(next["type"], "ask", "{next}");
    assert_eq!(next["choices"][0]["key"], "continue");
}

#[test]
fn a_discovered_chat_choice_reaches_the_holder_and_resumes() {
    let mut t = pi_project(false);
    let bin = t.p("bin/codex");
    std::fs::write(
        &bin,
        r#"#!/bin/sh
if [ "$*" = "debug models" ]; then
  echo '{"models":[{"slug":"swift","display_name":"Swift","supported_reasoning_levels":["ultra"]}]}'
  exit
fi
echo "$*" | tr '\n' ' ' >> .calls; echo >> .calls
cat >/dev/null
case "$*" in *resume*) reply=second;; *) reply=first;; esac
echo '{"type":"thread.started","thread_id":"s1"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"fake '$reply' reply"}}'
echo '{"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":1}}'
"#,
    )
    .unwrap();
    make_executable(&bin);
    t.extra_env
        .push(("PRISM_CODEX_BIN".into(), bin.display().to_string()));
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let c = r.call("chat.choices", json!({"path":p,"harness":"codex"}));
    let row = c["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["value"] == "codex:swift")
        .unwrap();
    assert_eq!(row["efforts"], json!(["ultra"]));
    let id = r.call(
        "session.start",
        json!({"path":p,"chat":"new","model":row["value"],"effort":"ultra"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for turn in ["first", "second"] {
        r.call("session.send", json!({"path":p,"id":id,"text":turn}));
        t.wait_text(&t.proj(), &id, &format!("fake {turn} reply"));
    }
    let calls = std::fs::read_to_string(t.proj().join(".calls")).unwrap();
    assert_eq!(calls.lines().count(), 2, "{calls}");
    assert!(
        calls
            .lines()
            .all(|s| s.contains("read-only") && s.contains("ultra") && s.contains("-m swift")),
        "{calls}"
    );
    assert!(calls.contains("resume s1"));
    r.call("session.control", json!({"path":p,"id":id,"cmd":"stop"}));
    r.close();
}

#[test]
fn saved_discovered_pi_choice_uses_its_saved_effort() {
    let t = pi_project(false);
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let model = "pi:openai/swift";
    for (key, value) in [("model", model), ("chat.effort", "high")] {
        r.call("settings.set", json!({"path":p,"key":key,"value":value}));
    }
    let id = r.call(
        "session.start",
        json!({"path":p,"chat":"new","model":model}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    r.call("session.send", json!({"path":p,"id":id,"text":"one"}));
    t.wait_text(&t.proj(), &id, "pi says hi");
    r.call("session.control", json!({"path":p,"id":id,"cmd":"stop"}));
    r.close();
    let args = pi_argv(&t, 1);
    assert!(
        args.windows(2).any(|w| w == ["--thinking", "high"]),
        "{args:?}"
    );
}

#[test]
fn a_missing_harness_is_named_before_a_chat_takes_the_message() {
    let mut t = pi_project(false);
    for key in ["CLAUDE", "PI", "CODEX", "OPENCODE", "AGY"] {
        t.extra_env.push((
            format!("PRISM_{key}_BIN"),
            t.p("missing").display().to_string(),
        ));
    }
    let mut r = Rpc::open(&t);
    let p = path(&t);
    for (model, key, name, url) in [
        (
            "auto",
            "claude",
            "Claude Code",
            "https://claude.com/claude-code",
        ),
        ("qwen4", "pi", "pi", "https://pi.dev/"),
        ("pi:local/sample", "pi", "pi", "https://pi.dev/"),
        (
            "codex:sample",
            "codex",
            "Codex",
            "https://developers.openai.com/codex/cli/",
        ),
        (
            "opencode:local/sample",
            "opencode",
            "OpenCode",
            "https://opencode.ai/download",
        ),
    ] {
        let id = r.send(
            "session.start",
            json!({"path":p,"chat":"new","model":model}),
        );
        let reply = r.response(id);
        let data = &reply["error"]["data"];
        assert_eq!(data["type"], format!("{key}_missing"), "{reply}");
        assert_eq!(data["harness"], key, "{reply}");
        let msg = reply["error"]["message"].as_str().unwrap();
        assert!(
            msg.contains(&format!("{name} is not installed")) && msg.contains(url),
            "{msg}"
        );
    }
    assert!(std::fs::read_dir(t.proj().join(".prism/runs/live")).map_or(true, |d| d.count() == 0));
    r.close();
}

#[test]
fn a_missing_harness_does_not_count_as_installed_in_the_picker() {
    let mut t = T::new();
    for key in ["CLAUDE", "PI", "CODEX", "OPENCODE", "AGY"] {
        t.extra_env.push((
            format!("PRISM_{key}_BIN"),
            t.p("missing").display().to_string(),
        ));
    }
    let mut r = Rpc::open(&t);
    for method in ["chat.choices", "settings.get"] {
        let rows = r.call(method, json!({"path":path(&t)}));
        assert_eq!(rows["harnesses"], json!([]), "{method}");
    }
    let form = r.call("modelserver.get", json!({"path":path(&t)}));
    assert!(form["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .all(|h| h["installed"] == false));
    r.close();
}

#[test]
fn a_missing_harness_for_a_live_chat_does_not_admit_a_bound_send() {
    let mut t = T::new();
    t.extra_env.push((
        "PRISM_CODEX_BIN".into(),
        t.p("missing").display().to_string(),
    ));
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path":p,"chat":"new"}))["id"].clone();
    let (kind, _) = r.fail(
        "session.send",
        json!({"path":p,"id":id,"text":"unsent","model":"codex:sample"}),
    );
    assert_eq!(kind, "codex_missing");
    assert!(!t
        .live_dir(&t.proj(), id.as_str().unwrap())
        .join("inbox.jsonl")
        .exists());
    r.call("session.control", json!({"path":p,"id":id,"cmd":"stop"}));
    r.close();
}

#[test]
fn a_missing_harness_for_other_models_does_not_block_a_working_choice() {
    let mut t = pi_project(false);
    t.extra_env.push((
        "PRISM_CLAUDE_BIN".into(),
        t.p("missing").display().to_string(),
    ));
    let mut r = Rpc::open(&t);
    let p = path(&t);
    for model in [Some("qwen4"), None] {
        if model.is_none() {
            r.call(
                "settings.set",
                json!({"path":p,"key":"model","value":"qwen4"}),
            );
        }
        let id = r.call(
            "session.start",
            json!({"path":p,"chat":"new","model":model}),
        )["id"]
            .clone();
        r.call("session.send", json!({"path":p,"id":id,"text":"hello"}));
        t.wait_text(&t.proj(), id.as_str().unwrap(), "pi says hi");
        r.call("session.control", json!({"path":p,"id":id,"cmd":"stop"}));
    }
    r.close();
}

#[test]
fn checkup_uses_the_chat_harness_and_does_not_ask_for_an_unrelated_login() {
    let mut t = pi_project(false);
    std::fs::write(t.p("t/loggedout"), "").unwrap();
    t.extra_env
        .push(("PRISM_PI_BIN".into(), t.p("no-pi").display().to_string()));
    let mut r = Rpc::open(&t);
    let p = path(&t);
    r.call(
        "settings.set",
        json!({"path":p,"key":"model","value":"qwen4"}),
    );
    let check = r.call("checkup", json!({"path":p}));
    let lines = check["lines"].as_array().unwrap();
    let missing = lines
        .iter()
        .find(|row| row["fix"]["id"] == "install_pi")
        .expect("install pi");
    assert_eq!(missing["text"], "pi is not installed on this computer.");
    assert!(!lines.iter().any(|row| row["fix"]["id"] == "sign_in"));
    r.close();
    t.extra_env.pop();
    let mut r = Rpc::open(&t);
    let check = r.call("checkup", json!({"path":p}));
    assert!(check["lines"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["level"] == "ok" && row["text"] == "pi is installed."));
    r.close();
}

#[test]
fn an_entry_of_your_own_keeps_its_window_whatever_model_answers() {
    let t = T::new();
    std::fs::write(
        t.p("catalogue.json"),
        r#"{"anthropic": {"models": {
  "claude-haiku-9-1": {"name": "Claude Haiku 9.1", "release_date": "2026-10-01", "limit": {"context": 1000000}, "cost": {"input": 1.0}}}}}"#,
    )
    .unwrap();
    std::fs::write(t.p("t/reports-model"), "claude-haiku-9-1").unwrap();
    // A Claude entry of your own over a family, with a small window set by hand.
    let prefs = t.p("state/prefs/prism.toml");
    std::fs::create_dir_all(prefs.parent().unwrap()).unwrap();
    let text = std::fs::read_to_string(&prefs).unwrap_or_default();
    std::fs::write(
        &prefs,
        format!("{text}\n[models.smallctx]\nmodel = \"haiku\"\ncontext_window = 2000\n"),
    )
    .unwrap();
    // 65% of the entry's window, a sliver of the reported model's.
    std::fs::write(t.p("t/ctx"), "1300").unwrap();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call(
        "session.model",
        json!({"path": p, "id": id, "model": "smallctx"}),
    );
    r.call("session.send", json!({"path": p, "id": id, "text": "hi"}));
    t.wait_text(&t.proj(), &id, "echo hi");
    let init = wait_event(&t, &id, "init", |e| e["type"] == "init");
    assert_eq!(init["model"], "claude-haiku-9-1");
    let w = wait_event(&t, &id, "window", |e| e["type"] == "window");
    assert_eq!(w["tokens"], 2000, "{w}");
    // Past 60% of the entry's window, the handoff is suggested.
    let ask = wait_event(&t, &id, "ask", |e| e["type"] == "ask");
    assert!(ask["text"].as_str().unwrap().contains("65%"), "{ask}");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

/// Compact, done by Prism: the chat's model writes a summary in a fork of the session (at the
/// chat's effort), and the next message starts a fresh, much shorter session from the summary
/// and the latest messages. Claude Code's own `/compact` is never sent: its slash commands are off.
#[test]
fn compact_summarizes_and_the_next_message_starts_fresh_from_it_and_the_latest_turns() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path": p, "chat": "new", "model": "haiku", "effort": "low"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    for text in ["one", "two"] {
        r.call("session.send", json!({"path": p, "id": id, "text": text}));
        t.wait_text(&t.proj(), &id, &format!("echo {text}"));
        t.wait_status(&t.proj(), &id, "idle");
    }
    let n = next_reply(&t, "SUMMARY-NOTE");
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "/chat:compact"}),
    );
    wait_event(&t, &id, "the compaction", |e| note_has(e, "SUMMARY-NOTE"));
    assert!(!tfile(&t, "live-input").contains("/compact"));
    let note: Vec<String> = tfile(&t, &format!("oargv.{n}"))
        .split('\0')
        .map(String::from)
        .collect();
    let after = |flag: &str| {
        note.iter()
            .position(|x| x == flag)
            .map(|i| note[i + 1].clone())
    };
    assert_eq!(after("--resume").as_deref(), Some("live-1"), "{note:?}");
    assert!(note.contains(&"--fork-session".to_string()), "{note:?}");
    assert_eq!(after("--effort").as_deref(), Some("low"), "{note:?}");
    let asked = tfile(&t, &format!("prompt.{n}"));
    assert!(
        asked.contains("handoff note") && !asked.contains("{{"),
        "{asked}"
    );
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "three"}),
    );
    poll("a fresh session", || (t.fake_calls() == 2).then_some(()));
    assert!(!argv(&t, 2).contains(&"--resume".to_string()));
    let sent = poll("its first message", || {
        Some(tfile(&t, "live-input")).filter(|s| s.contains("three"))
    });
    assert!(
        sent.contains("SUMMARY-NOTE")
            && sent.contains("[Earlier in this conversation]")
            && sent.contains("User: two"),
        "{sent}"
    );
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

#[test]
fn a_family_word_reaches_claude_as_written_and_the_chat_names_what_answered() {
    let t = T::new();
    std::fs::write(
        t.p("catalogue.json"),
        r#"{"anthropic": {"models": {
  "claude-haiku-9-1": {"name": "Claude Haiku 9.1", "release_date": "2026-10-01", "limit": {"context": 200000}, "cost": {"input": 1.0}},
  "claude-haiku-9-0": {"name": "Claude Haiku 9.0", "release_date": "2026-02-01", "limit": {"context": 100000}, "cost": {"input": 0.8}}}}}"#,
    )
    .unwrap();
    // The CLI picked an older haiku than the catalogue's newest (an account without the newest).
    std::fs::write(t.p("t/reports-model"), "claude-haiku-9-0").unwrap();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "chat": "new"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.call(
        "session.model",
        json!({"path": p, "id": id, "model": "haiku"}),
    );
    r.call("session.send", json!({"path": p, "id": id, "text": "hi"}));
    t.wait_text(&t.proj(), &id, "echo hi");
    let a = argv(&t, 1);
    let at = a.iter().position(|x| x == "--model").unwrap();
    assert_eq!(a[at + 1], "haiku", "{a:?}");
    let init = wait_event(&t, &id, "init", |e| e["type"] == "init");
    assert_eq!(init["model"], "claude-haiku-9-0");
    // The context bar measures against the model that answered, not the family's newest.
    let w = wait_event(&t, &id, "window", |e| e["type"] == "window");
    assert_eq!(w["tokens"], 100000, "{w}");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
    r.close();
}

#[test]
fn an_imports_planning_document_is_a_file_of_the_project() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    std::fs::create_dir_all(t.proj().join("docs")).unwrap();
    std::fs::write(t.proj().join("docs/ROADMAP.md"), "# Roadmap\nship tags\n").unwrap();
    for bad in ["../outside.md", "/etc/hostname", "docs/missing.md", "docs"] {
        let (kind, _) = r.fail(
            "plan.start",
            json!({"path": p, "idea": "", "mode": "import", "doc": bad}),
        );
        assert!(
            ["bad_path", "not_found"].contains(&kind.as_str()),
            "{bad}: {kind}"
        );
    }
    next_reply(&t, "[1] Built: notes.\\nDONE\\nReason: read");
    let s = r.call(
        "plan.start",
        json!({"path": p, "idea": "", "mode": "import", "doc": "docs/ROADMAP.md"}),
    );
    let id = s["plan"]["id"].as_str().unwrap().to_string();
    let copied = t
        .proj()
        .join(format!(".prism/plans/{id}/import/docs/ROADMAP.md"));
    assert_eq!(
        std::fs::read_to_string(&copied).unwrap_or_default(),
        "# Roadmap\nship tags\n",
        "the document is copied for the agent"
    );
    r.close();
}

/// The release check for upgrades: chats held by an older real Prism (`PRISM_OLD_BIN`, a built
/// older `prism`) while this build is installed over it. Not part of the normal suite, which
/// never builds old versions: `PRISM_OLD_BIN=/path/to/old/prism cargo test -p prism --test rpc
/// -- --ignored mixed_version`. Linux only (a replaced program shows as deleted in /proc).
#[cfg(target_os = "linux")]
mod mixed_version {
    use super::*;

    fn old_bin() -> std::path::PathBuf {
        std::path::PathBuf::from(
            std::env::var_os("PRISM_OLD_BIN").expect("PRISM_OLD_BIN names an older prism binary"),
        )
    }

    /// The old program installed where the host runs prism from.
    fn install_old(t: &T) -> std::path::PathBuf {
        let at = t.p("rbin/prism");
        std::fs::remove_file(&at).unwrap();
        std::fs::copy(old_bin(), &at).unwrap();
        at
    }

    /// An update: this build renamed over the installed program.
    fn upgrade(t: &T, at: &std::path::Path) {
        let next = t.p("rbin/prism.next");
        std::fs::copy(env!("CARGO_BIN_EXE_prism"), &next).unwrap();
        std::fs::rename(&next, at).unwrap();
    }

    fn start_chat_held_by_old(t: &T, at: &std::path::Path) -> (Rpc, String, String) {
        let mut old = Rpc::open_program(t, at);
        let h = old.call("hello", json!({"protocol": 1}));
        eprintln!("old rpc says version {}", h["version"]);
        let id = old.call(
            "session.start",
            json!({"path": path(t), "routed": true, "chat": "new"}),
        )["id"]
            .as_str()
            .unwrap()
            .to_string();
        t.wait_status(&t.proj(), &id, "idle");
        old.call(
            "session.send",
            json!({"path": path(t), "id": id, "text": "one"}),
        );
        t.wait_text(&t.proj(), &id, "echo one");
        t.wait_status(&t.proj(), &id, "idle");
        let chat = t.state(&t.proj(), &id)["chat"]
            .as_str()
            .unwrap()
            .to_string();
        (old, id, chat)
    }

    #[test]
    #[ignore = "needs PRISM_OLD_BIN"]
    fn a_chat_held_by_an_older_prism_is_listed_attached_and_written_to_by_this_one() {
        let t = T::new();
        let at = install_old(&t);
        let (old, id, chat) = start_chat_held_by_old(&t, &at);
        let held = t.state(&t.proj(), &id);
        let mut r = Rpc::open_program(&t, std::path::Path::new(env!("CARGO_BIN_EXE_prism")));
        let p = path(&t);
        let chats = r.call("chats", json!({"path": p}));
        eprintln!("chats: {chats}");
        assert!(chats.to_string().contains(&chat), "{chats}");
        r.send("session.attach", json!({"path": p, "id": id}));
        r.events_until("echo one");
        r.call("session.send", json!({"path": p, "id": id, "text": "two"}));
        r.events_until("echo two");
        // A choice from this build is in the old holder's inbox as a line it knows.
        let m = r.call(
            "session.model",
            json!({"path": p, "id": id, "model": "opus", "effort": "high"}),
        );
        assert_eq!(m["ok"], true);
        r.call(
            "session.send",
            json!({"path": p, "id": id, "text": "three"}),
        );
        r.events_until("echo three");
        let texts = t.texts(&t.proj(), &id);
        assert!(!texts.iter().any(|x| x.contains("opus")), "{texts:?}");
        let last = argv(&t, t.fake_calls());
        let has = |a: &str, v: &str| last.windows(2).any(|w| w[0] == a && w[1] == v);
        assert!(
            has("--model", "opus") && has("--effort", "high"),
            "{last:?}"
        );
        let now = t.state(&t.proj(), &id);
        assert_eq!(now["pid"], held["pid"], "the old holder still holds it");
        r.call(
            "session.control",
            json!({"path": p, "id": id, "cmd": "stop"}),
        );
        t.wait_status(&t.proj(), &id, "stopped");
        r.close();
        old.close();
    }

    #[test]
    #[ignore = "needs PRISM_OLD_BIN"]
    fn an_older_holder_hands_the_chat_to_this_build_after_an_upgrade() {
        let t = T::new();
        let at = install_old(&t);
        let (old, id, chat) = start_chat_held_by_old(&t, &at);
        let before = t.state(&t.proj(), &id);
        let mut r = Rpc::open_program(&t, std::path::Path::new(env!("CARGO_BIN_EXE_prism")));
        let p = path(&t);
        r.send("session.attach", json!({"path": p, "id": id}));
        r.events_until("echo one");
        upgrade(&t, &at);
        let after = poll("the new holder", || {
            let s = t.state(&t.proj(), &id);
            (s["pid"] != before["pid"] && s["build"] != before["build"] && s["status"] == "idle")
                .then_some(s)
        });
        assert_eq!(after["chat"], chat.as_str(), "{after}");
        r.call(
            "session.send",
            json!({"path": p, "id": id, "text": "three"}),
        );
        r.events_until("echo three");
        assert!(
            argv(&t, 2).iter().any(|x| x == "--resume"),
            "{:?}",
            argv(&t, 2)
        );
        let texts = t.texts(&t.proj(), &id);
        assert_eq!(
            texts.iter().filter(|x| *x == "echo one").count(),
            1,
            "{texts:?}"
        );
        r.call(
            "session.control",
            json!({"path": p, "id": id, "cmd": "stop"}),
        );
        t.wait_status(&t.proj(), &id, "stopped");
        r.close();
        old.close();
    }

    #[test]
    #[ignore = "needs PRISM_OLD_BIN"]
    fn an_upgrade_during_a_turn_waits_for_the_turn_and_loses_nothing() {
        let t = T::new();
        let at = install_old(&t);
        let (old, id, chat) = start_chat_held_by_old(&t, &at);
        let before = t.state(&t.proj(), &id);
        let mut r = Rpc::open_program(&t, std::path::Path::new(env!("CARGO_BIN_EXE_prism")));
        let p = path(&t);
        r.send("session.attach", json!({"path": p, "id": id}));
        r.call("session.send", json!({"path": p, "id": id, "text": "slow"}));
        t.wait_status(&t.proj(), &id, "working");
        upgrade(&t, &at);
        // Still the old holder while it works; the fake claude takes the next line into the turn.
        r.call(
            "session.send",
            json!({"path": p, "id": id, "text": "after"}),
        );
        r.events_until("handled slow and after");
        let after = poll("the new holder", || {
            let s = t.state(&t.proj(), &id);
            (s["pid"] != before["pid"] && s["build"] != before["build"] && s["status"] == "idle")
                .then_some(s)
        });
        assert_eq!(after["chat"], chat.as_str(), "{after}");
        r.call("session.send", json!({"path": p, "id": id, "text": "last"}));
        r.events_until("echo last");
        let texts = t.texts(&t.proj(), &id);
        for x in ["echo one", "handled slow and after", "echo last"] {
            assert_eq!(
                texts.iter().filter(|y| *y == x).count(),
                1,
                "{x}: {texts:?}"
            );
        }
        r.call(
            "session.control",
            json!({"path": p, "id": id, "cmd": "stop"}),
        );
        t.wait_status(&t.proj(), &id, "stopped");
        r.close();
        old.close();
    }

    #[test]
    #[ignore = "needs PRISM_OLD_BIN"]
    fn a_chat_stopped_on_an_older_prism_opens_again_on_this_one() {
        let t = T::new();
        let at = install_old(&t);
        let (old, id, chat) = start_chat_held_by_old(&t, &at);
        let mut r = Rpc::open_program(&t, std::path::Path::new(env!("CARGO_BIN_EXE_prism")));
        let p = path(&t);
        let out = t.ok_in(&t.proj(), &["session", "list"]);
        assert!(out.contains(&id), "{out}");
        t.ok_in(&t.proj(), &["session", "stop", &id]);
        t.wait_status(&t.proj(), &id, "stopped");
        upgrade(&t, &at);
        let next = r.call("session.start", json!({"path": p, "chat": chat}));
        let id2 = next["id"].as_str().unwrap().to_string();
        t.wait_status(&t.proj(), &id2, "idle");
        r.call(
            "session.send",
            json!({"path": p, "id": id2, "text": "four"}),
        );
        t.wait_text(&t.proj(), &id2, "echo four");
        assert!(
            argv(&t, 2).iter().any(|x| x == "--resume"),
            "{:?}",
            argv(&t, 2)
        );
        r.call(
            "session.control",
            json!({"path": p, "id": id2, "cmd": "stop"}),
        );
        t.wait_status(&t.proj(), &id2, "stopped");
        r.close();
        old.close();
    }

    #[test]
    #[ignore = "needs PRISM_OLD_BIN"]
    fn a_chat_whose_older_holder_died_is_reopened_by_this_build() {
        let t = T::new();
        let at = install_old(&t);
        let (old, id, chat) = start_chat_held_by_old(&t, &at);
        let pid = t.state(&t.proj(), &id)["pid"].as_u64().unwrap();
        upgrade(&t, &at);
        crash_holder(pid);
        let mut r = Rpc::open_program(&t, std::path::Path::new(env!("CARGO_BIN_EXE_prism")));
        let p = path(&t);
        let (kind, msg) = r.fail("session.send", json!({"path": p, "id": id, "text": "x"}));
        eprintln!("send to dead old holder: {kind}: {msg}");
        let next = r.call("session.start", json!({"path": p, "chat": chat}));
        let id2 = next["id"].as_str().unwrap().to_string();
        t.wait_status(&t.proj(), &id2, "idle");
        r.call(
            "session.send",
            json!({"path": p, "id": id2, "text": "five"}),
        );
        t.wait_text(&t.proj(), &id2, "echo five");
        r.call(
            "session.control",
            json!({"path": p, "id": id2, "cmd": "stop"}),
        );
        t.wait_status(&t.proj(), &id2, "stopped");
        r.close();
        old.close();
    }
}

/// Send a signal (`-KILL`, `-STOP`, `-CONT`) to a process.
#[cfg(target_os = "linux")]
fn signal(sig: &str, pid: &str) {
    let _ = std::process::Command::new("kill")
        .args([sig, pid])
        .stderr(Stdio::null())
        .status();
}

/// The fields of `/proc/<pid>/stat` after the command name (state first), when it runs.
#[cfg(target_os = "linux")]
fn proc_stat(pid: &str) -> Option<Vec<String>> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.rsplit_once(')')?.1;
    Some(rest.split_whitespace().map(String::from).collect())
}

/// No such process any more, or a zombie nobody reaped yet: it runs nothing.
#[cfg(target_os = "linux")]
fn gone(pid: &str) -> bool {
    proc_stat(pid).is_none_or(|f| f[0] == "Z")
}

/// The live processes of the process group `pgid`.
#[cfg(target_os = "linux")]
fn group_members(pgid: &str) -> Vec<String> {
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|p| p.bytes().all(|b| b.is_ascii_digit()))
        .filter(|p| proc_stat(p).is_some_and(|f| f[0] != "Z" && f[2] == pgid))
        .collect()
}

/// Stop the holder while its session state is free, so messages are still accepted for it but
/// it takes none of them.
#[cfg(target_os = "linux")]
fn freeze(t: &T, id: &str, holder: &str) {
    let lock = t.live_dir(&t.proj(), id).join("state.lock");
    poll("the holder frozen with its state free", || {
        signal("-STOP", holder);
        let free = std::process::Command::new("flock")
            .arg("-n")
            .arg(&lock)
            .arg("true")
            .status()
            .unwrap()
            .success();
        if !free {
            signal("-CONT", holder);
            std::thread::sleep(Duration::from_millis(5));
        }
        free.then_some(())
    });
}

// Audit B, problem 7: a holder killed (-9) in the middle of a turn. Each round the agent is
// mid-turn (a slow fake), a second message is acknowledged that the holder never takes, and the
// holder is killed. Then: the agent and all it started are gone (by pid), the chat reopened shows
// both messages with the cut-off note (in the topic file and to the person), nothing ran again
// by itself, and Resend runs one again.
#[cfg(target_os = "linux")]
#[test]
fn a_holder_killed_mid_turn_marks_the_turn_keeps_each_acknowledged_message_and_leaves_no_agent() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let start = |r: &mut Rpc, chat: &str| {
        r.call("session.start", json!({"path": p, "chat": chat}))["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut id = start(&mut r, "new");
    let chat = poll("the chat in the state", || {
        t.state(&t.proj(), &id)["chat"]
            .as_str()
            .filter(|c| !c.is_empty())
            .map(String::from)
    });
    let topic = t.proj().join(format!(".prism/chats/{chat}/topics/t1.md"));
    let note = "This answer was cut off when Prism stopped. Send it again to retry.";
    r.call("session.send", json!({"path": p, "id": id, "text": "base"}));
    t.wait_text(&t.proj(), &id, "echo base");
    let rounds = 3;
    for round in 0..rounds {
        let (hang, lost) = (format!("hang{round}"), format!("lost{round}"));
        let agent_file = t.p(&format!("t/agent.{hang}"));
        std::fs::write(t.p(&format!("t/tools.{hang}")), "").unwrap();
        std::fs::write(
            t.p(&format!("t/run.{hang}")),
            format!("echo $PPID > '{}'", agent_file.display()),
        )
        .unwrap();
        std::fs::write(t.p(&format!("t/pause.{hang}")), "30").unwrap();
        r.call("session.send", json!({"path": p, "id": id, "text": hang}));
        let agent = poll("the agent mid-turn", || {
            std::fs::read_to_string(&agent_file)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        });
        let holder = t.state(&t.proj(), &id)["pid"].as_u64().unwrap().to_string();
        freeze(&t, &id, &holder);
        r.call("session.send", json!({"path": p, "id": id, "text": lost}));
        signal("-KILL", &holder);
        poll("the holder to be gone", || gone(&holder).then_some(()));
        poll("the agent and what it started to end", || {
            (gone(&agent) && group_members(&agent).is_empty()).then_some(())
        });
        id = start(&mut r, &chat);
        t.wait_status(&t.proj(), &id, "idle");
        let text = std::fs::read_to_string(&topic).unwrap();
        for m in [&hang, &lost] {
            let shown = format!("\n## user\n{m}\n\n## note\n{note}\n");
            assert_eq!(text.matches(&shown).count(), 1, "{m}:\n{text}");
        }
        let notes = t
            .events(&t.proj(), &id)
            .iter()
            .filter(|e| e["event"]["type"] == "note" && e["event"]["text"] == note)
            .count();
        assert_eq!(notes, 2 * (round + 1), "the reopened chat shows each note");
    }
    // Nothing that was cut off or lost ran again by itself.
    let text = std::fs::read_to_string(&topic).unwrap();
    for round in 0..rounds {
        for m in [format!("hang{round}"), format!("lost{round}")] {
            assert_eq!(
                text.matches(&format!("\n## user\n{m}\n")).count(),
                1,
                "{text}"
            );
            assert!(!text.contains(&format!("echo {m}")), "{text}");
        }
    }
    // Resend (one action) runs the last one again: answered, and no note left after it.
    let last = format!("lost{}", rounds - 1);
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "/msg:resend last"}),
    );
    let text = poll("the message sent again answered", || {
        std::fs::read_to_string(&topic)
            .ok()
            .filter(|s| s.contains(&format!("\n## user\n{last}\n\n## assistant\n")))
    });
    assert_eq!(
        text.matches(&format!("\n## user\n{last}\n")).count(),
        1,
        "{text}"
    );
    r.close();
}

/// A fake Codex: `debug models` lists `swift` and `nope`; `-m nope` fails before any answer, as
/// Codex does for a model the account cannot use; a message with `slowpoke` takes two seconds,
/// one with `glacier` thirty.
/// Each call's arguments go to `.calls` and its message to `.msg.<n>`; the reply names the
/// message's newest keyword.
const FAKE_CODEX: &str = r#"#!/bin/sh
if [ "$*" = "debug models" ]; then
  echo '{"models":[{"slug":"swift","display_name":"Swift","supported_reasoning_levels":["low"]},{"slug":"nope","display_name":"Nope","supported_reasoning_levels":["low"]}]}'
  exit
fi
args=$(printf %s "$*" | tr '\n' ' ')
echo "$args" >> .calls
n=$(wc -l < .calls)
msg=$(cat)
printf %s "$msg" > ".msg.$n"
case "$args" in *"-m nope"*)
  echo '{"type":"thread.started","thread_id":"bad'$n'"}'
  echo '{"type":"turn.started"}'
  echo '{"type":"turn.failed","error":{"message":"The nope model is not supported."}}'
  exit 1;;
esac
case "$args" in *" resume "*) id=$(echo "$args" | sed 's/.* resume \([^ ]*\).*/\1/');; *) id=s1;; esac
echo '{"type":"thread.started","thread_id":"'$id'"}'
echo '{"type":"turn.started"}'
word=none
for w in zebra yak walrus slowpoke quickstep glacier stranded; do
  case $msg in *$w*) word=$w;; esac
done
[ $word = slowpoke ] && sleep 2
[ $word = glacier ] && sleep 30
echo '{"type":"item.completed","item":{"type":"agent_message","text":"reply '$word'"}}'
echo '{"type":"turn.completed","usage":{"input_tokens":'$((n * 100))',"cached_input_tokens":'$((n * 60))',"output_tokens":'$n'}}'
"#;

fn codex_project() -> T {
    let mut t = pi_project(false);
    let bin = t.p("bin/codex");
    std::fs::write(&bin, FAKE_CODEX).unwrap();
    make_executable(&bin);
    t.extra_env
        .push(("PRISM_CODEX_BIN".into(), bin.display().to_string()));
    t
}

fn codex_calls(t: &T) -> Vec<String> {
    std::fs::read_to_string(t.proj().join(".calls"))
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

/// The text of every topic file of the project's chats.
fn topic_files(t: &T) -> String {
    let mut text = String::new();
    let mut dirs = vec![t.proj().join(".prism/chats")];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|x| x == "md") {
                text.push_str(&std::fs::read_to_string(&p).unwrap_or_default());
            }
        }
    }
    text
}

/// A message sent while a Codex turn runs waits for it and then goes as its own call: one call
/// per message, never two at once on one thread, and each answer filed under its own message.
#[test]
fn a_message_sent_while_a_codex_turn_runs_goes_after_it_as_its_own_turn() {
    let t = codex_project();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path":p,"chat":"new","model":"codex:swift"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    r.call("session.send", json!({"path":p,"id":id,"text":"slowpoke"}));
    poll("the first call", || {
        (codex_calls(&t).len() == 1).then_some(())
    });
    r.call("session.send", json!({"path":p,"id":id,"text":"quickstep"}));
    t.wait_text(&t.proj(), &id, "reply quickstep");
    let calls = codex_calls(&t);
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[1].contains("resume s1"), "{calls:?}");
    assert!(!tfile_in(&t, ".msg.2").contains("slowpoke"));
    let topic = poll("the second answer in the topic", || {
        let t = topic_files(&t);
        t.contains("reply quickstep").then_some(t)
    });
    let at = |s: &str| {
        topic
            .find(s)
            .unwrap_or_else(|| panic!("{s} missing from {topic}"))
    };
    assert!(
        at("slowpoke") < at("reply slowpoke")
            && at("reply slowpoke") < at("quickstep")
            && at("quickstep") < at("reply quickstep"),
        "{topic}"
    );
    // Each turn's own share of the thread's running totals (100 in, 60 of them cached), kept
    // as the whole input next to its uncached part.
    assert_eq!(
        topic
            .matches(r#""input_tokens":100,"uncached_input_tokens":40,"output_tokens":1"#)
            .count(),
        2,
        "{topic}"
    );
    // Codex reports no duration: the call's is measured (the first took two seconds).
    let done = wait_event(&t, &id, "first result", |e| e["type"] == "done");
    assert!(done["duration_ms"].as_u64().unwrap() >= 2000, "{done}");
    r.call("session.control", json!({"path":p,"id":id,"cmd":"stop"}));
    r.close();
}

/// A message waiting behind a running turn is taken only when it goes: a holder killed while
/// it waits leaves it unanswered, and the chat opened again shows it so, once, run by nothing.
#[cfg(target_os = "linux")]
#[test]
fn a_message_waiting_behind_a_codex_turn_is_shown_unanswered_after_the_holder_is_killed() {
    let t = codex_project();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path":p,"chat":"new","model":"codex:swift"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let chat = poll("the chat in the state", || {
        t.state(&t.proj(), &id)["chat"]
            .as_str()
            .filter(|c| !c.is_empty())
            .map(String::from)
    });
    r.call("session.send", json!({"path":p,"id":id,"text":"glacier"}));
    poll("the first call", || {
        (codex_calls(&t).len() == 1).then_some(())
    });
    r.call("session.send", json!({"path":p,"id":id,"text":"stranded"}));
    // The holder reads it at once and keeps it back while the turn runs.
    std::thread::sleep(Duration::from_millis(1500));
    let holder = t.state(&t.proj(), &id)["pid"].as_u64().unwrap().to_string();
    signal("-KILL", &holder);
    poll("the holder to be gone", || gone(&holder).then_some(()));
    let id = r.call("session.start", json!({"path":p,"chat":chat}))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    t.wait_status(&t.proj(), &id, "idle");
    let note = "This answer was cut off when Prism stopped. Send it again to retry.";
    let text = topic_files(&t);
    let shown = format!("\n## user\nstranded\n\n## note\n{note}\n");
    assert_eq!(text.matches(&shown).count(), 1, "{text}");
    assert!(!text.contains("reply stranded"), "{text}");
    assert_eq!(codex_calls(&t).len(), 1, "nothing ran again by itself");
    r.call("session.control", json!({"path":p,"id":id,"cmd":"stop"}));
    r.close();
}

fn tfile_in(t: &T, name: &str) -> String {
    std::fs::read_to_string(t.proj().join(name)).unwrap_or_default()
}

/// One message on a model the harness refuses fails before any answer: it replaces neither the
/// chat's session nor the topic's, so the chat goes on in the conversation that answered.
#[test]
fn a_turn_on_a_refused_model_keeps_the_codex_conversation() {
    let t = codex_project();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path":p,"chat":"new","model":"codex:swift"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    r.call("session.send", json!({"path":p,"id":id,"text":"zebra"}));
    t.wait_text(&t.proj(), &id, "reply zebra");
    r.call(
        "session.send",
        json!({"path":p,"id":id,"text":"yak","model":"codex:nope"}),
    );
    poll("the refused call", || {
        let n = t
            .events(&t.proj(), &id)
            .iter()
            .filter(|e| e["event"]["type"] == "done")
            .count();
        (n == 2).then_some(())
    });
    r.call(
        "session.send",
        json!({"path":p,"id":id,"text":"walrus","model":"codex:swift"}),
    );
    t.wait_text(&t.proj(), &id, "reply walrus");
    let calls = codex_calls(&t);
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert!(calls[1].contains("-m nope"), "{calls:?}");
    assert!(calls[2].contains("resume s1"), "{calls:?}");
    let topic = topic_files(&t);
    assert!(!topic.contains("bad2"), "{topic}");
    r.call("session.control", json!({"path":p,"id":id,"cmd":"stop"}));
    r.close();
}

/// A fake agy whose `huge` message reports a request far over the size limit, slowly; any other
/// message is answered at once. Each call's message goes to `agy-stdin.<n>`.
const FAKE_AGY_HUGE: &str = r#"#!/bin/sh
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "0.0.0-fake"; exit 0; fi
n=$(( $(cat "$D/an" 2>/dev/null || echo 0) + 1 ))
echo $n > "$D/an"
cat > "$D/agy-stdin.$n"
echo '{"event":"init","conversation_id":"agy-1","init":{"cwd":".","tools":[]}}'
if grep -q huge "$D/agy-stdin.$n"; then
  sleep 2
  echo '{"event":"step_update","step_update":{"conversation_id":"agy-1","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"partial","usage":{"input_tokens":200000,"output_tokens":4,"cache_read_tokens":0}}}'
  exec sleep 3
fi
echo '{"event":"step_update","step_update":{"conversation_id":"agy-1","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"agy says hi","usage":{"input_tokens":20,"output_tokens":4,"cache_read_tokens":0}}}'
echo '{"event":"result","result":{"conversation_id":"agy-1","status":"SUCCESS","response":"agy says hi","duration_seconds":1,"num_turns":1,"usage":{"input_tokens":20,"output_tokens":4}}}'
"#;

/// A message sent while a turn runs is not lost when the turn then stops at the size limit: the
/// card is closed by it, as by any new message, and the message goes.
#[test]
fn a_message_sent_before_a_size_card_still_goes() {
    let mut t = pi_project(false);
    std::fs::write(t.p("bin/agy"), FAKE_AGY_HUGE).unwrap();
    make_executable(&t.p("bin/agy"));
    t.extra_env
        .push(("PRISM_AGY_BIN".into(), t.p("bin/agy").display().to_string()));
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call(
        "session.start",
        json!({"path":p,"chat":"new","model":"agy"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    r.call("session.send", json!({"path":p,"id":id,"text":"huge"}));
    poll("the first call", || {
        (!tfile(&t, "agy-stdin.1").is_empty()).then_some(())
    });
    r.call(
        "session.send",
        json!({"path":p,"id":id,"text":"hello there"}),
    );
    let ask = wait_event(&t, &id, "size card", |e| e["type"] == "ask");
    wait_event(&t, &id, "card closed", |e| {
        e["type"] == "answered" && e["id"] == ask["id"]
    });
    t.wait_text(&t.proj(), &id, "agy says hi");
    assert!(tfile(&t, "agy-stdin.2").contains("hello there"));
    r.call("session.control", json!({"path":p,"id":id,"cmd":"stop"}));
    r.close();
}
