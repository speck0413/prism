//! The core `RemoteWorkspace` end to end: the same data APIs the front ends use on a local
//! folder, answered by a pretend host through the fake ssh (see `common`), with a fake claude.
//! Live events, chat, several viewers of one session, and a connection that drops and comes back.

// Unix only: needs the fake ssh/claude shell scripts (see `common`); the one ignored real-ssh test is run by hand.
#![cfg(unix)]

mod common;

use common::*;
use harness_core::api::{Action, LinkState, Workspace};
use harness_core::client::SshTransport;
use harness_core::events::WsEvent;
use harness_core::remote::{RemoteWorkspace, Retry};
use harness_core::stream::Event;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

static ENV: Mutex<()> = Mutex::new(());

/// A pretend host and this process as its client; one test at a time (the environment is shared).
struct Fixture {
    t: T,
    _guard: MutexGuard<'static, ()>,
}

fn fixture() -> Fixture {
    let guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let t = T::new();
    t.apply_env();
    Fixture { t, _guard: guard }
}

const FAST: Retry = Retry {
    first: Duration::from_millis(40),
    max: Duration::from_millis(160),
};

impl Fixture {
    fn open(&self) -> Arc<RemoteWorkspace> {
        RemoteWorkspace::open(
            Arc::new(SshTransport),
            FAST,
            "fakehost",
            &self.t.proj().display().to_string(),
        )
        .unwrap_or_else(|e| panic!("open: {e}"))
    }
}

/// Events from a session until `done` says stop (or 15 s pass).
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
fn a_remote_workspace_answers_the_data_apis_like_a_local_one() {
    let f = fixture();
    f.t.ok_in(&f.t.proj(), &["task", "add", "Login page"]);
    let ws = f.open();
    assert_eq!(ws.name(), "proj");
    assert_eq!(ws.title(), "proj · fakehost");
    assert!(ws.is_remote());

    let board = ws.board().unwrap();
    assert_eq!(board.cards.len(), 1);
    assert_eq!(board.cards[0].title, "Login page");
    // The same board the host's own code computes.
    let local =
        harness_core::board::snapshot(&harness_core::workspace::Workspace::at(f.t.proj())).unwrap();
    assert_eq!(board, local);

    assert!(ws
        .workflow_names()
        .unwrap()
        .contains(&"standard".to_string()));
    let added = ws.add_task("Second", "standard").unwrap();
    assert_eq!((added.title.as_str(), added.id), ("Second", 2));
    assert_eq!(ws.board().unwrap().cards.len(), 2);

    // A note waits for the next run; moving a task changes its state; both are on the thread.
    let out = ws
        .act(&Action::Note {
            id: 1,
            text: "use bcrypt".into(),
        })
        .unwrap();
    assert!(out.delivery.is_some());
    let out = ws
        .act(&Action::Move {
            id: 2,
            to: "blocked".into(),
            note: "waiting".into(),
        })
        .unwrap();
    assert_eq!(out.state, "blocked");
    let thread = ws.thread(1).unwrap();
    assert!(
        thread.iter().any(|e| e.text.contains("use bcrypt")),
        "{thread:?}"
    );
    assert!(ws
        .act(&Action::Retry {
            id: 2,
            note: String::new()
        })
        .is_ok());
    assert!(ws
        .act(&Action::Approve {
            id: 99,
            note: String::new()
        })
        .is_err());

    assert!(ws.conversation(1).unwrap().is_empty());
    assert!(ws.runs(None).unwrap().is_empty());
    assert_eq!(ws.check_log(1).unwrap(), None);
    // The context breakdown is the host's own: a typed error before any session, never a crash.
    let _ = ws.context(None, false);

    let status = ws.status().unwrap();
    assert_eq!(status.host.as_deref(), Some("fakehost"));
    assert_eq!(status.tasks_total, 2);
    assert_eq!(ws.link(), LinkState::Up);
    assert!(ws.sessions().unwrap().is_empty());
}

#[test]
fn the_host_streams_live_workspace_events() {
    let f = fixture();
    let ws = f.open();
    let rx = ws.watch();
    // Give the host's watcher a moment to take its baseline, then change something there.
    std::thread::sleep(Duration::from_millis(600));
    f.t.ok_in(&f.t.proj(), &["task", "add", "Appears live"]);
    let end = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        assert!(std::time::Instant::now() < end, "no live event arrived");
        if let Ok(WsEvent::TaskChanged { id }) = rx.recv_timeout(Duration::from_millis(100)) {
            assert_eq!(id, 1);
            break;
        }
    }
    assert_eq!(ws.board().unwrap().cards[0].title, "Appears live");
}

#[test]
fn chat_starts_a_session_on_the_host_and_replays_it_to_a_late_viewer() {
    let f = fixture();
    let ws = f.open();
    let a = ws.chat(None).unwrap();
    a.control.send("hello").unwrap();
    let seen = collect(&a.events, |s| has_text(s, "echo hello"));
    // The holder records the message; this client's own is marked, not shown twice.
    assert!(seen.iter().any(
        |e| matches!(e, Event::User { text, cid } if text == "hello" && cid.as_deref() == Some("self"))
    ));
    let rows = ws.sessions().unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].is_active());

    // A second window opens the same workspace later: it joins the running session and gets the
    // whole history first.
    let ws2 = f.open();
    let b = ws2.attach_active().unwrap().expect("a session is running");
    let seen = collect(&b.events, |s| has_text(s, "echo hello"));
    assert!(seen.iter().any(
        |e| matches!(e, Event::User { text, cid } if text == "hello" && cid.as_deref() != Some("self"))
    ));
}

#[test]
fn two_viewers_see_the_same_events_and_each_others_messages() {
    let f = fixture();
    let one = f.open();
    let two = f.open();
    let a = one.chat(None).unwrap();
    let b = two
        .attach_active()
        .unwrap()
        .expect("attached to the same session");
    assert_eq!(a.id, b.id);

    a.control.send("from a").unwrap();
    let on_b = collect(&b.events, |s| has_text(s, "echo from a"));
    assert!(on_b.iter().any(
        |e| matches!(e, Event::User { text, cid } if text == "from a" && cid.as_deref() != Some("self"))
    ));
    b.control.send("from b").unwrap();
    let on_a = collect(&a.events, |s| has_text(s, "echo from b"));
    assert!(on_a.iter().any(
        |e| matches!(e, Event::User { text, cid } if text == "from b" && cid.as_deref() != Some("self"))
    ));
    // Both inboxes are the host's one inbox: the model saw both, in order.
    let texts = f.t.texts(&f.t.proj(), &a.id);
    assert_eq!(texts, ["echo from a", "echo from b"]);

    // The holder reports two attached viewers; each client is told.
    poll("both windows count as viewers", || {
        (one.viewers() == 2 && two.viewers() == 2).then_some(())
    });
    assert_eq!(f.t.state(&f.t.proj(), &a.id)["viewers"], 2);
    // One leaves: the other is alone again.
    drop(b);
    drop(two);
    poll("one viewer left", || (one.viewers() == 1).then_some(()));
}

#[test]
fn a_dropped_connection_comes_back_from_the_last_seq_and_no_message_is_lost() {
    let f = fixture();
    let host = FakeRoot::of(&f.t);
    let ws = f.open();
    let a = ws.chat(None).unwrap();
    a.control.send("before").unwrap();
    let before = collect(&a.events, |s| has_text(s, "echo before"));
    assert!(!ws.take_reconnected());

    // The host becomes unreachable and the connection dies.
    host.set_down(true);
    host.cut();
    poll("the link to be seen down", || {
        matches!(ws.link(), LinkState::Reconnecting { .. }).then_some(())
    });
    assert!(ws
        .board()
        .is_err_and(|e| harness_core::api::is_link_down(&e)));
    // Typed while down: held here, never lost.
    a.control.send("while down").unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(matches!(ws.link(), LinkState::Reconnecting { .. }));

    host.set_down(false);
    poll("the link to come back", || {
        (ws.link() == LinkState::Up).then_some(())
    });
    assert!(ws.take_reconnected(), "the return is reported once");
    assert!(!ws.take_reconnected());
    let after = collect(&a.events, |s| has_text(s, "echo while down"));
    // Resumed from the last seq: nothing seen before is replayed, the held message arrived once.
    assert_eq!(count_text(&after, "echo before"), 0, "{after:#?}");
    assert_eq!(count_text(&after, "echo while down"), 1);
    assert_eq!(count_text(&before, "echo before"), 1);
    let texts = f.t.texts(&f.t.proj(), &a.id);
    assert_eq!(texts, ["echo before", "echo while down"]);
    // And the board works again.
    assert!(ws.board().is_ok());
}

/// The fake host's switches (`down`, `conns`) for a `T`.
struct FakeRoot(std::path::PathBuf);

impl FakeRoot {
    fn of(t: &T) -> Self {
        FakeRoot(t.p("rroot"))
    }

    fn set_down(&self, down: bool) {
        let f = self.0.join("down");
        if down {
            std::fs::write(f, "").unwrap();
        } else {
            let _ = std::fs::remove_file(f);
        }
    }

    fn cut(&self) {
        for e in std::fs::read_dir(self.0.join("conns"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let pid = e.file_name().to_string_lossy().into_owned();
            let _ = std::process::Command::new("kill")
                .args(["-9", &pid])
                .status();
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// By hand, against a real host over real ssh (never run by `cargo test`):
///
///     HARNESS_REAL_HOST=devai HARNESS_REAL_PATH=/tmp/harness-rui/ws \
///     HARNESS_REMOTE_BIN='env HARNESS_STATE_DIR=/tmp/harness-rui/state /tmp/harness-rui/harness' \
///     HARNESS_STATE_DIR=/tmp/harness-rui/client \
///     cargo test -p harness --test remote_ws -- --ignored --nocapture
///
/// It opens the workspace through the core `RemoteWorkspace` and prints what comes back. No
/// claude session is started.
#[test]
#[ignore = "needs ssh to a real host; see the doc comment"]
fn real_ssh_opens_a_workspace_and_returns_the_board_and_context() {
    let host = std::env::var("HARNESS_REAL_HOST").expect("HARNESS_REAL_HOST");
    let path = std::env::var("HARNESS_REAL_PATH").expect("HARNESS_REAL_PATH");
    let ws = RemoteWorkspace::open(Arc::new(SshTransport), Retry::default(), &host, &path)
        .unwrap_or_else(|e| panic!("open {host}:{path}: {e}"));
    println!("title: {}", ws.title());
    println!(
        "hello: harness {} on {} {}",
        ws.hello().version,
        ws.hello().os,
        ws.hello().arch
    );
    let board = ws.board().expect("board");
    println!(
        "board: {} columns, {} cards",
        board.columns.len(),
        board.cards.len()
    );
    for c in &board.cards {
        println!("  #{} {} [{}]", c.id, c.title, c.state);
    }
    assert!(!board.cards.is_empty(), "the workspace has tasks");
    match ws.context(None, false) {
        Ok(b) => println!(
            "context: {} tokens of {:?} ({} categories)",
            b.total.tokens,
            b.limit,
            b.categories.len()
        ),
        // Before any session there is nothing to measure: the host says so in words.
        Err(e) => println!("context: {e:#}"),
    }
    println!(
        "status: {:?}",
        ws.status().map(|s| (s.name, s.host, s.tasks_total))
    );
    println!("sessions: {}", ws.sessions().expect("sessions").len());
    assert_eq!(ws.link(), LinkState::Up);
}
