//! Detached sessions and remote development, end to end through the binary. The remote host is a
//! directory on this machine behind a fake `ssh` (see `common`); the Claude CLI is a fake script.

// Unix only: every test needs the fake ssh/scp/claude shell scripts (see `common`).
#![cfg(unix)]

mod common;

use common::*;
use std::process::Command;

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
fn interrupt_stops_the_turn_and_the_session_continues() {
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
    poll("the stop", || {
        t.events(&ws, &id)
            .iter()
            .any(|e| e["event"]["type"] == "interrupted")
            .then_some(())
    });
    t.inbox(&ws, &id, r#"{"text":"after"}"#);
    t.wait_text(&ws, &id, "echo after");
    // The process ended the turn when asked and went on: no second start.
    assert_eq!(t.fake_calls(), 1);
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
    poll("the stop", || {
        t.events(&t.ws(), &id)
            .iter()
            .any(|e| e["event"]["type"] == "interrupted")
            .then_some(())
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
        .push(("PRISM_CLAUDE_BIN".into(), "/nonexistent/claude".into()));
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
    t.extra_env.push(("PRISM_NO_TMUX".into(), String::new()));
    // An empty PRISM_NO_TMUX counts as unset.
    let id = t.start();
    let ws = t.ws();
    t.inbox(&ws, &id, r#"{"text":"in tmux"}"#);
    t.wait_text(&ws, &id, "echo in tmux");
    let out = Command::new("tmux")
        .args(["has-session", "-t", &format!("prism-{id}")])
        .output()
        .unwrap();
    assert!(out.status.success(), "tmux session prism-{id} missing");
    t.ok(&["session", "stop", &id]);
    t.wait_status(&ws, &id, "stopped");
}

// ---- remote ----

#[test]
fn remote_check_reports_prism_platform_claude_and_sign_in() {
    let t = T::new();
    let out = t.ok(&["remote", "check", "fakehost"]);
    assert!(
        out.contains("prism:") && out.contains(env!("CARGO_PKG_VERSION")),
        "{out}"
    );
    assert!(out.contains("platform:"), "{out}");
    assert!(out.contains("claude: 9.9.9"), "{out}");
    assert!(out.contains("signed in: yes"), "{out}");
    let log = std::fs::read_to_string(t.p("rroot/ssh.log")).unwrap();
    assert!(log.contains("BatchMode=yes"), "{log}");
}

#[test]
fn remote_commands_without_a_remote_prism_print_the_install_command() {
    let t = T::new();
    std::fs::remove_file(t.p("rbin/prism")).unwrap();
    let out = t.run(&t.ws(), &["remote", "init", &t.target()]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("prism remote install fakehost"), "{err}");
    let check = t.ok(&["remote", "check", "fakehost"]);
    assert!(check.contains("prism: not found"), "{check}");
}

#[test]
fn remote_install_asks_first_and_copies_only_on_yes() {
    let t = T::new();
    std::fs::remove_file(t.p("rbin/prism")).unwrap();
    let dst = t.p("rhome/.local/bin/prism");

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
    assert!(check.contains(".local/bin/prism"), "{check}");
    let log = std::fs::read_to_string(t.p("rroot/ssh.log")).unwrap();
    assert!(log.trim_end().ends_with("~/.local/bin/prism rpc"), "{log}");
}

#[test]
fn remote_install_yes_skips_the_question_and_a_platform_mismatch_is_refused() {
    let t = T::new();
    std::fs::remove_file(t.p("rbin/prism")).unwrap();
    let out = t.ok(&["remote", "install", "fakehost", "--yes"]);
    assert!(out.contains("installed"), "{out}");
    assert!(t.p("rhome/.local/bin/prism").is_file());

    std::fs::remove_file(t.p("rhome/.local/bin/prism")).unwrap();
    std::fs::write(t.p("rbin/uname"), "#!/bin/sh\necho 'Plan9 vax'\n").unwrap();
    make_executable(&t.p("rbin/uname"));
    let out = t.run(&t.ws(), &["remote", "install", "fakehost", "--yes"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("Plan9 vax") && err.contains("cross-compile"),
        "{err}"
    );
    // A Windows host is refused too, and told where its own build goes.
    std::fs::write(t.p("rbin/uname"), "#!/bin/sh\nexit 1\n").unwrap();
    make_executable(&t.p("rbin/uname"));
    let mut win = t.cmd(&t.ws(), &["remote", "install", "fakehost", "--yes"]);
    let out = win.env("FAKE_WINDOWS_ARCH", "AMD64").output().unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("windows x86_64") && err.contains("%LOCALAPPDATA%\\prism\\prism.exe"),
        "{err}"
    );
    assert!(!t.p("rhome/.local/bin/prism").exists());
}

#[test]
fn remote_add_checks_the_host_then_lists_the_project() {
    let t = T::new();
    let target = t.target();
    let out = t.ok(&["remote", "add", &target]);
    assert!(out.contains("signed in: yes"), "{out}");
    assert!(out.contains(&format!("added: {target}")), "{out}");
    let list = walk_text(&t.p("state"));
    assert!(
        list.contains("fakehost"),
        "the project list names the host: {list}"
    );
    // A host without prism is not added: it says how to install it.
    std::fs::remove_file(t.p("rbin/prism")).unwrap();
    let other = format!("otherhost:{}", t.proj().display());
    let out = t.run(&t.ws(), &["remote", "add", &other]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("prism remote install otherhost"), "{err}");
    assert!(!walk_text(&t.p("state")).contains("otherhost"));
}

/// Every file's text under `dir`, joined.
fn walk_text(dir: &std::path::Path) -> String {
    let mut out = String::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out += &walk_text(&p);
            } else if let Ok(t) = std::fs::read_to_string(&p) {
                out += &t;
            }
        }
    }
    out
}

#[test]
fn remote_init_runs_init_in_the_remote_directory() {
    let t = T::new();
    let fresh = t.p("rhome/fresh");
    std::fs::create_dir_all(&fresh).unwrap();
    t.ok(&["remote", "init", &format!("fakehost:{}", fresh.display())]);
    assert!(fresh.join(".prism/prism.toml").is_file());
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
    let dirs = std::fs::read_dir(root.join(".prism/runs/live"))
        .unwrap()
        .count();
    assert_eq!(dirs, 1);
    // The ssh calls used the system client with BatchMode and nothing but `prism rpc`.
    let log = std::fs::read_to_string(t.p("rroot/ssh.log")).unwrap();
    assert!(log.contains("BatchMode=yes"), "{log}");
    assert_only_rpc_commands(&t);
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
    assert!(out.contains("prism remote attach"), "{out}");
    let id = std::fs::read_dir(t.proj().join(".prism/runs/live"))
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
        .push(("PRISM_CLAUDE_BIN".into(), "/nonexistent/claude".into()));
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
fn remote_run_detaches_a_prism_command_and_logs_its_output() {
    let t = T::new();
    t.ok_in(&t.proj(), &["remember", "remote task"]);
    let out = t.ok(&["remote", "run", &t.target(), "--", "ctx", "load", "memory"]);
    let log = out
        .lines()
        .find_map(|l| l.split_whitespace().find(|w| w.ends_with(".log")))
        .unwrap_or_else(|| panic!("no log path in: {out}"))
        .to_string();
    let path = log
        .split_once(':')
        .map_or(log.as_str(), |(_, p)| p)
        .to_string();
    assert!(path.contains(".prism/runs/remote-"), "{path}");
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
    t.removed_env.push("PRISM_CLAUDE_BIN".into());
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
    let custom = t.p("rhome/custom-claude");
    std::fs::create_dir_all(t.p("state/prefs")).unwrap();
    std::fs::write(
        t.p("state/prefs/prism.toml"),
        format!("[backends.claude]\ncli = \"{}\"\n", custom.display()),
    )
    .unwrap();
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
    let id = std::fs::read_dir(t.proj().join(".prism/runs/live"))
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
    t.ok_in(&t.proj(), &["remember", "followed task"]);
    let out = t.ok(&["remote", "run", &t.target(), "--", "ctx", "load", "memory"]);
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
    t.ok_in(&t.proj(), &["remember", "evil\u{1b}[2Jtitle\u{7}"]);
    let out = t.ok(&["remote", "run", &t.target(), "--", "ctx", "load", "memory"]);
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
    assert!(!t.ws().join(".prism/workspaces.json").exists());

    // A second project is listed too, idle, with no host.
    let other = t.p("other");
    std::fs::create_dir_all(&other).unwrap();
    t.ok_in(&other, &["init"]);

    let v = dashboard(&t);
    assert_eq!(find(&v, "other")["state"], "idle");
    assert_eq!(find(&v, "other")["host"], serde_json::Value::Null);
    assert_eq!(find(&v, "ws")["state"], "idle");

    // Text output has a line per workspace.
    let text = t.ok(&["dashboard"]);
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

/// Every command the fake ssh was given is exactly one of the rpc launch commands.
fn assert_only_rpc_commands(t: &T) {
    let log = std::fs::read_to_string(t.p("rroot/ssh.log")).unwrap();
    let allowed = [
        "prism rpc",
        "~/.local/bin/prism rpc",
        "%LOCALAPPDATA%\\prism\\prism.exe rpc",
    ];
    assert!(!log.trim().is_empty());
    for line in log.lines() {
        assert!(
            allowed.iter().any(|a| line.ends_with(&format!(" {a}"))),
            "ssh was given something else than the rpc launch command: {line}"
        );
    }
}
