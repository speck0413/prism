//! The core `RemoteWorkspace` over the direct TLS transport, end to end on 127.0.0.1: a real
//! `harness serve`, a client paired with it, the same workspace APIs as over ssh, chat with a fake
//! claude (the real one is never run), a connection that drops and comes back, and two viewers.

// Unix only: needs the fake claude shell script (see `common`).
#![cfg(unix)]

mod common;

use common::*;
use harness_core::api::{LinkState, Workspace};
use harness_core::client::AutoTransport;
use harness_core::remote::{RemoteWorkspace, Retry};
use harness_core::stream::Event;
use std::io::{BufRead, BufReader, Write};
use std::process::Stdio;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const FAST: Retry = Retry {
    first: Duration::from_millis(40),
    max: Duration::from_millis(160),
};

/// `harness serve` on 127.0.0.1 with its own state directory; killed when dropped.
struct Server {
    proc: Proc,
    addr: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.proc.child.kill();
        let _ = self.proc.child.wait();
    }
}

fn serve(t: &T, listen: &str) -> Server {
    let mut child = t
        .cmd(&t.ws(), &["serve", "--listen", listen])
        .env("HARNESS_STATE_DIR", t.p("sstate"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (tx, lines) = channel();
    let (out, err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let tx2 = tx.clone();
    std::thread::spawn(move || {
        for l in BufReader::new(out).lines().map_while(|l| l.ok()) {
            let _ = tx.send(l);
        }
    });
    std::thread::spawn(move || {
        for l in BufReader::new(err).lines().map_while(|l| l.ok()) {
            let _ = tx2.send(l);
        }
    });
    let mut proc = Proc {
        child,
        stdin: None,
        lines,
        seen: String::new(),
    };
    let l = proc.wait_for("listening on");
    let addr = l
        .split("listening on ")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    Server { proc, addr }
}

fn code_of(s: &mut Server) -> String {
    let l = s.proc.wait_for("pairing code: ");
    l.strip_prefix("pairing code: ")
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_string()
}

/// Events until `done` says stop (or 15 s pass).
fn collect(rx: &Receiver<Event>, mut done: impl FnMut(&[Event]) -> bool) -> Vec<Event> {
    let mut seen = Vec::new();
    let end = std::time::Instant::now() + Duration::from_secs(15);
    while !done(&seen) {
        assert!(std::time::Instant::now() < end, "timed out; saw {seen:#?}");
        if let Ok(e) = rx.recv_timeout(Duration::from_millis(50)) {
            seen.push(e);
        }
    }
    seen
}

fn has_text(seen: &[Event], text: &str) -> bool {
    seen.iter()
        .any(|e| matches!(e, Event::Text { text: t } if t == text))
}

fn count_text(seen: &[Event], text: &str) -> usize {
    seen.iter()
        .filter(|e| matches!(e, Event::Text { text: t } if t == text))
        .count()
}

#[test]
fn a_remote_workspace_works_over_tls_with_chat_reconnect_and_two_viewers() {
    // Environment variables are process-wide; this file has one test.
    static ONE: Mutex<()> = Mutex::new(());
    let _guard = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let t = T::new();
    t.apply_env();
    std::fs::create_dir_all(t.p("sstate")).unwrap();
    t.ok_in(&t.proj(), &["task", "add", "Login page"]);

    let mut server = serve(&t, "127.0.0.1:0");
    let addr = server.addr.clone();
    let code = code_of(&mut server);

    // Pair this client (its state directory is `state`, the one this process uses).
    let mut pair = t
        .cmd(&t.ws(), &["remote", "pair", &addr, "--name", "tester"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(pair.stdin.take().unwrap(), "{code}").unwrap();
    let out = pair.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let host = format!("tls://{addr}");
    let path = t.proj().display().to_string();
    let open = || {
        RemoteWorkspace::open(Arc::new(AutoTransport), FAST, &host, &path)
            .unwrap_or_else(|e| panic!("open: {e}"))
    };

    // The board, as the host computes it.
    let ws = open();
    assert!(ws.is_remote());
    assert_eq!(ws.title(), format!("proj · {host}"));
    let board = ws.board().unwrap();
    assert_eq!(board.cards.len(), 1);
    assert_eq!(board.cards[0].title, "Login page");
    let local =
        harness_core::board::snapshot(&harness_core::workspace::Workspace::at(t.proj())).unwrap();
    assert_eq!(board, local);

    // Chat through the fake claude, and a second viewer of the same session.
    let a = ws.chat(None).unwrap();
    a.control.send("hello").unwrap();
    let before = collect(&a.events, |s| has_text(s, "echo hello"));
    let two = open();
    let b = two
        .attach_active()
        .unwrap()
        .expect("the session is running");
    assert_eq!(a.id, b.id);
    collect(&b.events, |s| has_text(s, "echo hello"));
    b.control.send("from b").unwrap();
    collect(&a.events, |s| has_text(s, "echo from b"));
    poll("both windows count as viewers", || {
        (ws.viewers() == 2 && two.viewers() == 2).then_some(())
    });
    assert!(!ws.take_reconnected());

    // The server goes away: the link drops, a message typed meanwhile is held.
    drop(server);
    poll("the link to be seen down", || {
        matches!(ws.link(), LinkState::Reconnecting { .. }).then_some(())
    });
    assert!(ws
        .board()
        .is_err_and(|e| harness_core::api::is_link_down(&e)));
    a.control.send("while down").unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(matches!(ws.link(), LinkState::Reconnecting { .. }));

    // It comes back at the same address with the same certificate: pinned, token still good.
    let _again = serve(&t, &addr);
    poll("the link to come back", || {
        (ws.link() == LinkState::Up).then_some(())
    });
    assert!(ws.take_reconnected(), "the return is reported once");
    assert!(!ws.take_reconnected());
    let after = collect(&a.events, |s| has_text(s, "echo while down"));
    assert_eq!(count_text(&after, "echo hello"), 0, "{after:#?}");
    assert_eq!(count_text(&after, "echo while down"), 1);
    assert_eq!(count_text(&before, "echo hello"), 1);
    assert_eq!(
        t.texts(&t.proj(), &a.id),
        ["echo hello", "echo from b", "echo while down"]
    );
    assert!(ws.board().is_ok());
    // The second viewer came back too.
    poll("the other viewer is back", || {
        (two.link() == LinkState::Up && ws.viewers() == 2).then_some(())
    });
}
