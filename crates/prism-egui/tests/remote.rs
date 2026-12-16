//! Remote workspaces in the desktop app, end to end: the Connect dialog, a remote workspace that
//! works like a local one (chat, board, runs, context), live updates, a connection that drops and
//! comes back with the queued messages intact, and two windows on one session. The remote host is
//! a directory on this machine behind the fake ssh (see `fixtures/remote`), claude is the fake.

// Unix only: needs the fake ssh/claude shell scripts (see `common`).
#![cfg(unix)]

mod common;
use common::*;
use egui_kittest::kittest::Queryable;
use prism_core::client::SshTransport;
use prism_core::remote::{Remote, Retry};
use std::sync::Arc;
use std::time::Duration;

#[path = "../../prism-core/tests/fixtures/remote/host.rs"]
mod host;

type H = egui_kittest::Harness<'static, prism_egui::App>;

fn fast() -> Remote {
    Remote {
        transport: Arc::new(SshTransport),
        retry: Retry {
            first: Duration::from_millis(40),
            max: Duration::from_millis(160),
        },
    }
}

struct Setup {
    env: Env,
    host: host::FakeHost,
    path: String,
}

fn setup() -> Setup {
    let env = Env::new();
    env.sign_in();
    let host = host::FakeHost::new(&prism_bin());
    host.set_env();
    // The app's own per-user state is not the pretend host's.
    std::env::set_var("PRISM_STATE_DIR", env.path("state"));
    std::env::set_var("PRISM_LINK_DIR", env.path("links"));
    let path = host.proj().display().to_string();
    Setup { env, host, path }
}

impl Setup {
    fn app(&self) -> H {
        let mut cfg = self.env.config(false);
        cfg.remote = fast();
        self.env.prism(cfg)
    }

    /// Open the Connect dialog from the Dashboard and connect, as a person would.
    fn connect(&self, h: &mut H) {
        wait_until(h, "the welcome", |h| has(h, "Connect to a computer…"));
        click(h, "Connect to a computer…");
        wait_until(h, "the dialog", |h| has(h, "Folder on that computer"));
        type_into(h, "Computer", "fakehost");
        type_into(h, "Folder on that computer", &self.path);
        shot(h, "60-connect-dialog");
        click(h, "Connect");
        wait_until(h, "the remote workspace", |h| {
            h.state().stage_name() == "main"
        });
    }
}

#[test]
fn two_windows_share_one_session_and_show_2_viewing() {
    let s = setup();
    let mut one = s.app();
    s.connect(&mut one);
    type_into(&mut one, "Message", "first");
    click(&mut one, "Send");
    wait_until(&mut one, "answer", |h| has(h, "echo first"));

    // A second window opens the same remote workspace and joins the running session.
    let mut two = s.app();
    s.connect(&mut two);
    wait_until(&mut two, "the history", |h| has(h, "echo first"));
    type_into(&mut two, "Message", "from the second window");
    click(&mut two, "Send");
    wait_until(&mut two, "its answer", |h| {
        has(h, "echo from the second window")
    });
    // The first window sees what the second said, and the answer.
    wait_until(&mut one, "the other window's message", |h| {
        has(h, "from the second window") && has(h, "echo from the second window")
    });
    wait_until(&mut one, "two viewing", |h| {
        h.state().status_text().contains("2 viewing")
    });
    wait_until(&mut two, "two viewing", |h| {
        h.state().status_text().contains("2 viewing")
    });
    shot(&mut one, "68-remote-two-viewing");
    assert_eq!(
        s.host.texts(&s.host.session_id().unwrap()),
        ["echo first", "echo from the second window"]
    );
}

// ---------------------------------------------------------------- parity with a local workspace

#[test]
fn remote_size_limit_can_continue_and_stop() {
    let s = setup();
    let mut h = s.app();
    s.connect(&mut h);
    std::fs::write(s.env.path("t/tokens"), "100001").unwrap();
    type_into(&mut h, "Message", "large");
    click(&mut h, "Send");
    wait_until(&mut h, "size question", |h| has(h, "Continue"));
    std::fs::write(s.env.path("t/tokens"), "200001").unwrap();
    click(&mut h, "Continue");
    wait_until(&mut h, "extended limit", |h| {
        has(h, "Stop here") && !has(h, "Continue")
    });
    click(&mut h, "Stop here");
    wait_until(&mut h, "dismissed", |h| {
        !has(h, "Stop here") && !h.state().chat_busy()
    });
}

#[test]
fn a_file_dropped_on_a_remote_chat_is_staged_on_the_host_and_goes_with_the_message() {
    let s = setup();
    let mut h = s.app();
    s.connect(&mut h);
    h.input_mut().dropped_files.push(egui::DroppedFile {
        name: "note.txt".into(),
        bytes: Some(b"remote notes".as_slice().into()),
        ..Default::default()
    });
    wait_until(&mut h, "the chip", |h| has(h, "Remove note.txt"));
    // Staged on the host, not on this computer, and no "use the phone app" note.
    assert!(!has(&h, "phone app"));
    let drafts = s.host.proj().join(".prism/uploads");
    // The chip shows as the file is read; the host gets it a moment later.
    wait_until(&mut h, "the draft on the host", |_| {
        std::fs::read_dir(&drafts)
            .into_iter()
            .flatten()
            .flatten()
            .any(|d| d.path().join("note.txt").is_file())
    });
    type_into(&mut h, "Message", "read it");
    click(&mut h, "Send");
    wait_until(&mut h, "answer", |h| {
        h.query_by_label_contains("echo").is_some()
    });
    let id = s.host.session_id().unwrap();
    let events = std::fs::read_to_string(s.host.live_dir(&id).join("events.jsonl")).unwrap();
    let sent = events
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .map(|e| e["event"].clone())
        .find(|e| e["type"] == "user" && e["text"] == "read it")
        .expect("the message");
    let files = sent["files"].to_string();
    assert!(files.contains("note.txt"), "{sent}");
    // The host claimed it into the chat's own library.
    let kept = std::fs::read_dir(s.host.proj().join(".prism/chats"))
        .unwrap()
        .flatten()
        .any(|c| {
            std::fs::read_dir(c.path().join("uploads"))
                .into_iter()
                .flatten()
                .flatten()
                .any(|u| u.path().join("note.txt").is_file())
        });
    assert!(kept, "the file did not reach the chat's library");
}

#[test]
fn a_remote_chat_changes_its_effort_on_the_host() {
    let s = setup();
    let mut h = s.app();
    s.connect(&mut h);
    type_into(&mut h, "Message", "first");
    click(&mut h, "Send");
    wait_until(&mut h, "answer", |h| has(h, "echo first"));
    wait_until(&mut h, "the chip", |h| {
        has(h, "Model and effort: Auto · Default")
    });
    click(&mut h, "Model and effort: Auto · Default");
    // The picker opens (not Settings) and offers only the effort.
    assert!(has(&h, "This chat's effort"));
    assert!(!has(&h, "This chat's model"));
    click(&mut h, "This chat's effort");
    click(&mut h, "High");
    let id = s.host.session_id().unwrap();
    let inbox = s.host.live_dir(&id).join("inbox.jsonl");
    wait_until(&mut h, "the host to take it", |_| {
        std::fs::read_to_string(&inbox)
            .unwrap_or_default()
            .contains("\"effort\":\"high\"")
    });
    assert!(has(&h, "Model and effort: Auto · High"));
}

#[test]
fn a_question_of_the_hosts_chat_is_a_card_to_answer_that_counts_as_needing_you() {
    let s = setup();
    let mut one = s.app();
    s.connect(&mut one);
    type_into(&mut one, "Message", "first");
    click(&mut one, "Send");
    wait_until(&mut one, "answer", |h| has(h, "echo first"));
    // The host's holder asks about Auto's model switch (written as the holder writes it).
    let id = s.host.session_id().unwrap();
    let events = s.host.live_dir(&id).join("events.jsonl");
    let ask = serde_json::json!({"seq": 1000, "event": {
        "type": "ask", "id": "auto-1",
        "text": "Switch to the large model for this message?",
        "choices": [
            {"key": "switch", "label": "Switch to the large model"},
            {"key": "keep", "label": "Keep the current model"}],
        "option": {"key": "undo", "label": "Also undo their file changes"}}});
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&events)
            .unwrap();
        writeln!(f, "{ask}").unwrap();
    }
    // A window that joins now sees it, as a card with its choices, counted as needing the person.
    let mut two = s.app();
    s.connect(&mut two);
    wait_until(&mut two, "the question", |h| {
        has(h, "Switch to the large model for this message?")
    });
    assert!(has(&two, "Keep the current model"));
    assert!(has(&two, "Also undo their file changes"));
    assert!(two.query_by_label_contains("Needs you 1").is_some());
    shot(&mut two, "69-remote-host-question");
    click(&mut two, "Also undo their file changes");
    click(&mut two, "Switch to the large model");
    let control = s.host.live_dir(&id).join("control");
    wait_until(&mut two, "the answer to reach the host", |_| {
        std::fs::read_to_string(&control)
            .unwrap_or_default()
            .contains("choose auto-1 switch-undo")
    });
}
