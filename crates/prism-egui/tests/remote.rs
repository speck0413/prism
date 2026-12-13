//! Remote workspaces in the desktop app, end to end: the Connect dialog, a remote workspace that
//! works like a local one (chat, board, runs, context), live updates, a connection that drops and
//! comes back with the queued messages intact, and two windows on one session. The remote host is
//! a directory on this machine behind the fake ssh (see `fixtures/remote`), claude is the fake.

// Unix only: needs the fake ssh/claude shell scripts (see `common`).
#![cfg(unix)]

mod common;
use common::*;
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
