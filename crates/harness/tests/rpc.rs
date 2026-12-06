//! The `harness rpc` protocol, end to end: a client speaks JSON-RPC lines to `harness rpc` through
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

/// A raw JSON-RPC client on `ssh fakehost harness rpc`.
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
        Self::open_with(t, "harness rpc")
    }

    fn open_with(t: &T, command: &str) -> Rpc {
        let c = t.cmd(&t.ws(), &[]);
        let mut cmd = std::process::Command::new(t.p("bin/ssh"));
        cmd.args(["-o", "BatchMode=yes", "fakehost", command]);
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
fn hello_reports_version_os_arch_the_harness_path_claude_and_sign_in() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let h = r.call("hello", json!({"protocol": 1}));
    assert_eq!(h["protocol"], 1);
    assert_eq!(h["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(h["os"], std::env::consts::OS);
    assert_eq!(h["arch"], std::env::consts::ARCH);
    assert!(
        h["harness_path"].as_str().unwrap().contains("harness"),
        "{h}"
    );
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
    let cfg = t.proj().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    let custom = t.p("rhome/custom-claude");
    std::fs::write(
        &cfg,
        text.replace(
            "cli = \"latest\"",
            &format!("cli = \"{}\"", custom.display()),
        ),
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
    assert!(fresh.join(".harness/harness.toml").is_file());
    assert_eq!(
        r.call("init", json!({"path": p}))["already_initialised"],
        true
    );
    r.close();
}

#[test]
fn status_is_the_dashboard_summary_of_the_workspace() {
    let t = T::new();
    t.ok_in(&t.proj(), &["task", "add", "Login page"]);
    let mut r = Rpc::open(&t);
    let s = r.call("status", json!({"path": path(&t)}));
    assert_eq!(s["name"], "proj");
    assert_eq!(s["state"], "idle", "{s}");
    assert_eq!(s["tasks_total"], 1);
    assert_eq!(s["host"], Value::Null);
    // The result is the shape the dashboard parses.
    let parsed: harness_core::dashboard::Summary = serde_json::from_value(s).unwrap();
    assert_eq!(parsed.tasks_total, 1);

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
    t.ok_in(&t.proj(), &["task", "add", "streamed task"]);
    let p = path(&t);
    let mut r = Rpc::open(&t);
    let run = r.call("run", json!({"path": p, "args": ["task", "list"]}));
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
fn board_returns_the_columns_and_cards() {
    let t = T::new();
    t.ok_in(&t.proj(), &["task", "add", "on the board"]);
    let mut r = Rpc::open(&t);
    let b = r.call("board", json!({"path": path(&t)}));
    assert!(b["columns"].as_array().unwrap().len() >= 3, "{b}");
    assert_eq!(b["cards"][0]["title"], "on the board");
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
    for method in [
        "status",
        "sessions",
        "board",
        "session.start",
        "run",
        "logs",
        "context",
    ] {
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
    assert!(std::fs::read_dir(t.proj().join(".harness/runs/live")).map_or(true, |d| d.count() == 0));
    r.close();

    std::fs::remove_file(t.p("t/loggedout")).unwrap();
    t.extra_env
        .push(("HARNESS_CLAUDE_BIN".into(), "/nonexistent/claude".into()));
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
    let run = r.call("run", json!({"path": p, "args": ["task", "add", evil]}));
    let _ = r.call(
        "logs",
        json!({"path": p, "log_id": run["log_id"], "follow": true}),
    );
    assert!(t.ok_in(&t.proj(), &["task", "list"]).contains("rm -rf"));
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
        assert!(line.ends_with(" fakehost harness rpc"), "{line}");
    }
}

#[test]
fn the_client_finds_harness_on_path_then_the_per_os_install_path() {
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
    assert_eq!(ssh_calls(&t), ["harness rpc"]);

    // Not on PATH, installed under ~/.local/bin: PATH first, then the install path.
    let exe = std::fs::read_link(t.p("rbin/harness")).unwrap();
    std::fs::remove_file(t.p("rbin/harness")).unwrap();
    std::fs::remove_file(t.p("state/remote-hosts.json")).unwrap();
    std::fs::create_dir_all(t.p("rhome/.local/bin")).unwrap();
    std::fs::copy(&exe, t.p("rhome/.local/bin/harness")).unwrap();
    reset(&t);
    t.ok(&["remote", "check", "fakehost"]);
    assert_eq!(ssh_calls(&t), ["harness rpc", "~/.local/bin/harness rpc"]);
    // The recorded launch means the next call goes straight there.
    reset(&t);
    t.ok(&["remote", "check", "fakehost"]);
    assert_eq!(ssh_calls(&t), ["~/.local/bin/harness rpc"]);

    // A Windows-style install location is tried last, then remembered.
    std::fs::remove_file(t.p("rhome/.local/bin/harness")).unwrap();
    std::fs::remove_file(t.p("state/remote-hosts.json")).unwrap();
    std::fs::create_dir_all(t.p("rhome/AppData/Local/harness")).unwrap();
    std::fs::copy(&exe, t.p("rhome/AppData/Local/harness/harness.exe")).unwrap();
    reset(&t);
    t.ok(&["remote", "check", "fakehost"]);
    assert_eq!(
        ssh_calls(&t),
        [
            "harness rpc",
            "~/.local/bin/harness rpc",
            "%LOCALAPPDATA%\\harness\\harness.exe rpc"
        ]
    );
    reset(&t);
    t.ok(&["remote", "check", "fakehost"]);
    assert_eq!(ssh_calls(&t), ["%LOCALAPPDATA%\\harness\\harness.exe rpc"]);
}

#[test]
fn harness_remote_bin_names_the_binary_on_the_host() {
    let mut t = T::new();
    let exe = std::fs::read_link(t.p("rbin/harness")).unwrap();
    std::fs::remove_file(t.p("rbin/harness")).unwrap();
    let custom = t.p("rhome/opt/harness-here");
    std::fs::create_dir_all(custom.parent().unwrap()).unwrap();
    std::fs::copy(&exe, &custom).unwrap();
    make_executable(&custom);
    t.extra_env
        .push(("HARNESS_REMOTE_BIN".into(), custom.display().to_string()));
    t.extra_env
        .push(("FAKE_REMOTE_CUSTOM".into(), custom.display().to_string()));
    let out = t.ok(&["remote", "check", "fakehost"]);
    assert!(out.contains("harness-here"), "{out}");
}

#[test]
fn a_host_with_an_older_harness_gets_one_clear_upgrade_message() {
    let t = T::new();
    std::fs::remove_file(t.p("rbin/harness")).unwrap();
    std::fs::write(
        t.p("rbin/harness"),
        "#!/bin/sh\necho \"error: unrecognized subcommand 'rpc'\" >&2\nexit 2\n",
    )
    .unwrap();
    make_executable(&t.p("rbin/harness"));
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
            err.contains("too old") && err.contains("harness remote install fakehost"),
            "{err}"
        );
    }
}

#[test]
fn the_dashboard_shows_real_remote_state_and_a_lost_connection_needs_you() {
    let t = T::new();
    t.ok_in(
        &t.proj(),
        &["task", "add", "Remote task", "--workflow", "tdd"],
    );
    t.ok_in(&t.proj(), &["task", "move", "1", "approve"]);
    t.ok(&["remote", "sessions", &t.target()]);
    let out = t.ok(&["dashboard", "--json"]);
    let v: Vec<Value> = serde_json::from_str(&out).unwrap();
    let card = v.iter().find(|s| s["host"] == "fakehost").unwrap();
    // The host's own summary, not just its session list.
    assert_eq!(card["state"], "needs_you", "{card}");
    assert_eq!(card["needs_you_reason"], "approval");
    assert_eq!(card["task"]["title"], "Remote task");
    assert_eq!(card["name"], "proj");

    // A host that cannot be reached: the card says reconnect.
    let _ = t.run(&t.ws(), &["remote", "sessions", "nopass:/x"]);
    let out = t.ok(&["dashboard", "--json"]);
    let v: Vec<Value> = serde_json::from_str(&out).unwrap();
    let lost = v.iter().find(|s| s["host"] == "nopass").unwrap();
    assert_eq!(lost["state"], "needs_you");
    assert_eq!(lost["needs_you_reason"], "connection_lost");
    assert_eq!(lost["colour"], "needs_you");
    // A folder without .harness on a reachable host is "not set up", not a lost connection.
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
    t.ok_in(&t.proj(), &["task", "add", "Login page"]);
    let mut r = Rpc::open(&t);
    let p = path(&t);

    let wf = r.call("workflows", json!({"path": p}));
    assert!(wf["names"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n == "standard"));
    let added = r.call(
        "tasks.add",
        json!({"path": p, "title": "Second", "workflow": "standard"}),
    );
    assert_eq!(
        (added["id"].as_u64(), added["title"].as_str()),
        (Some(2), Some("Second"))
    );
    let (kind, _) = r.fail("tasks.add", json!({"path": p, "title": "  "}));
    assert_eq!(kind, "bad_params");

    let note = r.call(
        "actions.note",
        json!({"path": p, "id": 1, "text": "use bcrypt"}),
    );
    assert_eq!(note["delivery"]["delivery"], "pending", "{note}");
    let moved = r.call(
        "actions.move",
        json!({"path": p, "id": 2, "to": "blocked", "note": "waiting"}),
    );
    assert_eq!(moved["state"], "blocked");
    let retried = r.call("actions.retry", json!({"path": p, "id": 2}));
    assert_ne!(retried["state"], "blocked");
    let (kind, _) = r.fail("actions.approve", json!({"path": p, "id": 99}));
    assert_eq!(kind, "internal");
    let (kind, _) = r.fail("actions.move", json!({"path": p, "id": 1}));
    assert_eq!(kind, "bad_params");
    let (kind, _) = r.fail("actions.reject", json!({"path": p}));
    assert_eq!(kind, "bad_params");

    let th = r.call("thread", json!({"path": p, "id": 1}));
    assert!(
        th["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["text"] == "use bcrypt"),
        "{th}"
    );
    assert_eq!(
        r.call("conversation", json!({"path": p, "id": 1}))["turns"],
        json!([])
    );
    assert_eq!(r.call("runs", json!({"path": p}))["records"], json!([]));
    assert_eq!(
        r.call("check_log", json!({"path": p, "id": 1}))["log"],
        Value::Null
    );
    r.close();
}

#[test]
fn ws_watch_streams_the_workspace_events_until_the_connection_closes() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let id = r.send("ws.watch", json!({"path": path(&t)}));
    std::thread::sleep(Duration::from_millis(600));
    t.ok_in(&t.proj(), &["task", "add", "Seen live"]);
    let n = loop {
        let n = r.note("ws.event");
        if n["params"]["event"]["type"] == "task_changed" {
            break n;
        }
    };
    assert_eq!(n["params"]["stream"], id);
    assert_eq!(n["params"]["event"]["id"], 1);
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
    std::fs::read_to_string(t.proj().join(".harness").join(name)).unwrap_or_default()
}

/// The next one-shot call (router or planner) of the fake claude answers `reply`, after `hook`
/// ran in the host's workspace.
fn script_call(t: &T, n: u32, reply: &str, hook: Option<&str>) {
    std::fs::write(t.p(&format!("t/reply.{n}")), reply).unwrap();
    if let Some(h) = hook {
        std::fs::write(t.p(&format!("t/hook.{n}")), h).unwrap();
    }
}

#[test]
fn settings_get_returns_the_hosts_config_as_data_and_every_list() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let s = r.call("settings.get", json!({"path": p}));
    assert_eq!(s["flow_tier"], "auto");
    assert_eq!(s["show_models"], false);
    assert_eq!(
        s["config"]["flow"]["tier"], "auto",
        "harness.toml as data: {s}"
    );
    assert_eq!(s["config"]["ui"]["show_models"], false);
    let workflows: Vec<&str> = s["workflows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["name"].as_str().unwrap())
        .collect();
    assert!(workflows.contains(&"standard"), "{workflows:?}");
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
        json!({"path": p, "key": "flow.tier", "value": "quick"}),
    );
    assert!(host_file(&t, "harness.toml").contains("tier = \"quick\""));
    assert_eq!(
        r.call("settings.get", json!({"path": p}))["flow_tier"],
        "quick"
    );
    r.call(
        "settings.set",
        json!({"path": p, "key": "show_models", "value": true}),
    );
    assert!(host_file(&t, "harness.toml").contains("show_models = true"));
    r.call(
        "settings.set",
        json!({"path": p, "key": "model", "value": "sonnet"}),
    );
    assert!(host_file(&t, "harness.toml").contains("model = \"sonnet\""));
    // The Safety group: the sandbox and the command policy, over the same call.
    let safety = r.call("settings.get", json!({"path": p}))["safety"].clone();
    assert_eq!(safety["sandbox"], true);
    assert_eq!(safety["policy"], "open");
    r.call(
        "settings.set",
        json!({"path": p, "key": "sandbox", "value": false}),
    );
    r.call(
        "settings.set",
        json!({"path": p, "key": "permissions.policy", "value": "narrow"}),
    );
    let text = host_file(&t, "harness.toml");
    assert!(text.contains("enabled = false") && text.contains("policy = \"narrow\""));
    let safety = r.call("settings.get", json!({"path": p}))["safety"].clone();
    assert_eq!(
        (safety["sandbox"].clone(), safety["warning"].clone()),
        (json!(false), json!(null))
    );
    r.call(
        "settings.set",
        json!({"path": p, "key": "permissions.policy", "value": "open"}),
    );
    let safety = r.call("settings.get", json!({"path": p}))["safety"].clone();
    assert_eq!(safety["warning"], "No sandbox", "off while open warns");
    r.call(
        "settings.set",
        json!({"path": p, "key": "sandbox", "value": true}),
    );
    // Wrong values and unknown keys are refused, and change nothing.
    let (kind, msg) = r.fail(
        "settings.set",
        json!({"path": p, "key": "flow.tier", "value": "huge"}),
    );
    assert_eq!(kind, "internal");
    assert!(msg.contains("auto, quick, standard, full"), "{msg}");
    assert_eq!(
        r.fail(
            "settings.set",
            json!({"path": p, "key": "backend", "value": "x"})
        )
        .0,
        "internal"
    );
    assert!(host_file(&t, "harness.toml").contains("tier = \"quick\""));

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
    r.call(
        "settings.add",
        json!({"path": p, "section": "workflows", "text": "mine | | standard"}),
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
    assert!(s["workflows"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["name"] == "mine"));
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
        ("workflows", "mine"),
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
    let file = t.proj().join(".harness/extensions/hello.js");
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
    std::fs::write(t.proj().join(".harness/memory.md"), "- from the host\n").unwrap();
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
    assert!(names.iter().any(|n| n.starts_with("design:")), "{names:?}");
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
fn plan_runs_the_planner_on_the_host_and_the_tasks_are_there() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    script_call(
        &t,
        1,
        "planned",
        Some("harness task add 'Login page'; harness task add 'Logout'"),
    );
    let out = r.call(
        "plan",
        json!({"path": p, "request": "build login", "tier": "quick"}),
    );
    let titles: Vec<&str> = out["added"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Login page", "Logout"], "{out}");
    let board = r.call("board", json!({"path": p}));
    assert_eq!(board["cards"].as_array().unwrap().len(), 2);
    // The tier of this request reached the planner and the tasks.
    let prompt = std::fs::read_to_string(t.p("t/prompt.1")).unwrap();
    assert!(
        prompt.contains("quick") && prompt.contains("build login"),
        "{prompt}"
    );
    let task = std::fs::read_to_string(
        t.proj().join(".harness/tasks").join(
            std::fs::read_dir(t.proj().join(".harness/tasks"))
                .unwrap()
                .flatten()
                .next()
                .unwrap()
                .file_name(),
        ),
    )
    .unwrap();
    assert!(task.contains("quick"), "{task}");

    // A chat is framed by the host's own template.
    script_call(&t, 2, "planned", None);
    r.call("plan", json!({"path": p, "turns": [{"user": true, "text": "I want dark mode"}, {"user": false, "text": "Sure"}]}));
    let prompt = std::fs::read_to_string(t.p("t/prompt.2")).unwrap();
    assert!(
        prompt.contains("I want dark mode") && prompt.contains("Sure"),
        "{prompt}"
    );
    assert_eq!(r.fail("plan", json!({"path": p})).0, "bad_params");
    assert_eq!(
        r.fail("plan", json!({"path": p, "request": "  "})).0,
        "bad_params"
    );
}

fn events_of(t: &T, id: &str, kind: &str) -> Vec<Value> {
    t.events(&t.proj(), id)
        .into_iter()
        .map(|e| e["event"].clone())
        .filter(|e| e["type"] == kind)
        .collect()
}

#[test]
fn the_host_routes_each_message_by_the_mode_and_switches_profiles() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "mode": "auto"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        r.call("sessions", json!({"path": p}))["sessions"][0]["mode"],
        "auto"
    );

    // Auto: the router (on the host) says ask: a chat turn on the ask profile.
    script_call(&t, 1, "MODEL: haiku\\nKIND: ask", None);
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "what is rust", "mode": "auto", "cid": "a1"}),
    );
    t.wait_text(&t.proj(), &id, "echo what is rust");
    assert_eq!(events_of(&t, &id, "routed")[0]["route"], "ask");
    assert_eq!(t.fake_calls(), 1);

    // Auto, a build request: an offer, not an answer, and no second claude.
    script_call(&t, 2, "MODEL: sonnet\\nKIND: build", None);
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "add a login page", "mode": "auto"}),
    );
    poll("the offer", || {
        (events_of(&t, &id, "routed").len() == 2).then_some(())
    });
    let offer = &events_of(&t, &id, "routed")[1];
    assert_eq!(
        (offer["route"].as_str(), offer["text"].as_str()),
        (Some("suggest"), Some("add a login page"))
    );
    assert_eq!(t.fake_calls(), 1);

    // "Just answer": the same message with profile ask goes straight through.
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "add a login page", "mode": "auto", "profile": "ask"}),
    );
    t.wait_text(&t.proj(), &id, "echo add a login page");

    // Research needs another profile: the session restarts once with --resume.
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "latest rust", "mode": "chat", "profile": "research"}),
    );
    t.wait_text(&t.proj(), &id, "echo latest rust");
    assert_eq!(t.fake_calls(), 2);
    let argv = std::fs::read(t.p("t/argv.2")).unwrap();
    let argv = String::from_utf8_lossy(&argv).replace('\0', " ");
    assert!(argv.contains("--resume live-1"), "{argv}");
    // The same profile again does not restart it.
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "more", "mode": "chat", "profile": "research"}),
    );
    t.wait_text(&t.proj(), &id, "echo more");
    assert_eq!(t.fake_calls(), 2);

    // Code: straight to the planner, whose tasks are on the host and reported to every viewer.
    script_call(&t, 3, "done", Some("harness task add 'Login'"));
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "add login", "mode": "code", "tier": "full"}),
    );
    poll("planned", || {
        (!events_of(&t, &id, "planned").is_empty()).then_some(())
    });
    let planned = &events_of(&t, &id, "planned")[0];
    assert_eq!(planned["added"][0]["title"], "Login", "{planned}");
    assert_eq!(
        events_of(&t, &id, "routed").last().unwrap()["route"],
        "plan"
    );
    assert!(std::fs::read_to_string(t.p("t/prompt.3"))
        .unwrap()
        .contains("full"));
    assert_eq!(t.state(&t.proj(), &id)["mode"], "code");
    assert_eq!(t.fake_calls(), 2, "a plan never starts a chat turn");
    r.call(
        "session.control",
        json!({"path": p, "id": id, "cmd": "stop"}),
    );
}

#[test]
fn a_reload_tells_the_hosts_session_to_restart_at_its_next_message() {
    let t = T::new();
    let mut r = Rpc::open(&t);
    let p = path(&t);
    let id = r.call("session.start", json!({"path": p, "mode": "chat"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    script_call(&t, 1, "MODEL: haiku\\nKIND: ask", None);
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "one", "mode": "chat"}),
    );
    t.wait_text(&t.proj(), &id, "echo one");
    r.call("reload", json!({"path": p}));
    r.call(
        "settings.add",
        json!({"path": p, "section": "memory", "text": "new fact"}),
    );
    let rep = r.call("reload", json!({"path": p, "items": ["memory"]}));
    assert_eq!(rep["restart"], true, "{rep}");
    script_call(&t, 2, "MODEL: haiku\\nKIND: ask", None);
    r.call(
        "session.send",
        json!({"path": p, "id": id, "text": "two", "mode": "chat"}),
    );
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
fn the_method_list_names_every_new_method() {
    for m in [
        "plan",
        "settings.get",
        "settings.set",
        "settings.add",
        "settings.remove",
        "settings.trust",
        "settings.pin",
        "reload",
        "context.items",
        "context.item",
    ] {
        assert!(harness_core::rpc::METHODS.contains(&m), "{m}");
    }
}
