//! The core `RemoteWorkspace` end to end: the same data APIs the front ends use on a local
//! folder, answered by a pretend host through the fake ssh (see `common`), with a fake claude.
//! Live events, chat, several viewers of one session, and a connection that drops and comes back.

// Unix only: needs the fake ssh/claude shell scripts (see `common`); the one ignored real-ssh test is run by hand.
#![cfg(unix)]

mod common;

use common::*;
use prism_core::api::{LinkState, Workspace};
use prism_core::client::SshTransport;
use prism_core::remote::{RemoteWorkspace, Retry};
use prism_core::stream::Event;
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
fn chat_starts_a_session_on_the_host_and_replays_it_to_a_late_viewer() {
    let f = fixture();
    let ws = f.open();
    let a = ws.chat(None).unwrap();
    a.control.send("hello").unwrap();
    let seen = collect(&a.events, |s| has_text(s, "echo hello"));
    // The holder records the message; this client's own is marked, not shown twice.
    assert!(seen.iter().any(
        |e| matches!(e, Event::User { text, cid, .. } if text == "hello" && cid.as_deref() == Some("self"))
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
        |e| matches!(e, Event::User { text, cid, .. } if text == "hello" && cid.as_deref() != Some("self"))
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
        |e| matches!(e, Event::User { text, cid, .. } if text == "from a" && cid.as_deref() != Some("self"))
    ));
    b.control.send("from b").unwrap();
    let on_a = collect(&a.events, |s| has_text(s, "echo from b"));
    assert!(on_a.iter().any(
        |e| matches!(e, Event::User { text, cid, .. } if text == "from b" && cid.as_deref() != Some("self"))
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
        .runs(None)
        .is_err_and(|e| prism_core::api::is_link_down(&e)));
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
    // And the data calls work again.
    assert!(ws.runs(None).is_ok());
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

#[test]
fn a_retryable_inbox_failure_keeps_the_queue_on_the_same_attachment() {
    let f = fixture();
    let ws = f.open();
    let a = ws.chat(None).unwrap();
    let inbox = f.t.live_dir(&f.t.proj(), &a.id).join("inbox.jsonl");
    std::fs::create_dir(&inbox).unwrap();
    a.control.send("first").unwrap();
    a.control.send("second").unwrap();
    let seen = collect(&a.events, |s| {
        s.iter()
            .any(|e| matches!(e, Event::Note { text } if text.contains("queued")))
    });
    assert!(!has_text(&seen, "echo first"));
    std::fs::remove_dir(&inbox).unwrap();
    collect(&a.events, |s| has_text(s, "echo second"));
    assert_eq!(f.t.texts(&f.t.proj(), &a.id), ["echo first", "echo second"]);
}

#[test]
fn a_remote_interrupt_confirms_the_turn_ended_and_the_chat_continues() {
    let f = fixture();
    let ws = f.open();
    let a = ws.chat(None).unwrap();
    a.control.send("slow").unwrap();
    collect(&a.events, |s| {
        s.iter().any(|e| matches!(e, Event::Routed { .. }))
    });
    a.control.interrupt();
    collect(&a.events, |s| {
        s.iter().any(|e| matches!(e, Event::Interrupted { .. }))
    });
    assert!(!a.control.is_busy());
    a.control.send("again").unwrap();
    collect(&a.events, |s| has_text(s, "echo again"));
}
