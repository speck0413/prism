//! Remote workspaces in the desktop app, end to end: the Connect dialog, a remote workspace that
//! works like a local one (chat, board, runs, context), live updates, a connection that drops and
//! comes back with the queued messages intact, and two windows on one session. The remote host is
//! a directory on this machine behind the fake ssh (see `fixtures/remote`), claude is the fake.

// Unix only: needs the fake ssh/claude shell scripts (see `common`).
#![cfg(unix)]

mod common;
use common::*;
use egui_kittest::kittest::Queryable;
use harness_core::client::SshTransport;
use harness_core::remote::{Remote, Retry};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[path = "../../harness-core/tests/fixtures/remote/host.rs"]
mod host;

type H = egui_kittest::Harness<'static, harness_egui::App>;

/// The `harness` binary the pretend host runs for `harness rpc`: built here when it is missing.
fn harness_bin() -> PathBuf {
    static BUILT: std::sync::Once = std::sync::Once::new();
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    BUILT.call_once(|| {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let ok = std::process::Command::new(cargo)
            .args(["build", "--quiet", "-p", "harness"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(ok, "cargo build -p harness failed");
    });
    let bin = target.join("debug/harness");
    assert!(bin.is_file(), "no harness binary at {bin:?}");
    bin
}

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
    let host = host::FakeHost::new(&harness_bin());
    host.set_env();
    // The app's own per-user state is not the pretend host's.
    std::env::set_var("HARNESS_STATE_DIR", env.path("state"));
    let path = host.proj().display().to_string();
    Setup { env, host, path }
}

impl Setup {
    fn app(&self) -> H {
        let mut cfg = self.env.config(false);
        cfg.remote = fast();
        self.env.harness(cfg)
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
fn the_connect_dialog_opens_a_remote_workspace_named_with_its_host() {
    let s = setup();
    s.host.run(&harness_bin(), &["task", "add", "Login page"]);
    let mut h = s.app();
    s.connect(&mut h);
    assert_eq!(
        h.state().workspace_title().as_deref(),
        Some("proj · fakehost")
    );
    wait_until(&mut h, "the name in the bar", |h| has(h, "Folder switcher"));
    shot_both(&mut h, "61-remote-workspace");

    // Board, live: the host's board is shown, and a task added there appears without a refresh.
    click(&mut h, "Board");
    wait_until(&mut h, "the card", |h| has(h, "Task 1: Login page, To do"));
    s.host.run(&harness_bin(), &["task", "add", "Second task"]);
    wait_until(&mut h, "the live card", |h| {
        has(h, "Task 2: Second task, To do")
    });
    shot(&mut h, "62-remote-board");

    // Runs and Context are the host's too.
    click(&mut h, "Runs");
    wait_until(&mut h, "the runs page", |h| has(h, "Nothing has run yet"));
    // The remote workspace is on the Dashboard with its host.
    click(&mut h, "Dashboard");
    wait_until(&mut h, "the card", |h| {
        h.state().dashboard_cards().iter().any(|(n, _)| n == "proj")
    });
    shot(&mut h, "63-remote-dashboard");
}

#[test]
fn a_remote_chat_keeps_queued_messages_through_a_dropped_connection() {
    let s = setup();
    let mut h = s.app();
    s.connect(&mut h);
    type_into(&mut h, "Message", "hello");
    click(&mut h, "Send");
    wait_until(&mut h, "the answer", |h| has(h, "echo hello"));
    shot(&mut h, "64-remote-chat");
    let id = s.host.session_id().unwrap();

    // The connection dies and the host stays unreachable for a while.
    s.host.set_down(true);
    s.host.cut();
    wait_until(&mut h, "the status bar says so", |h| {
        h.state().status_text().contains("Reconnecting…")
    });
    shot_both(&mut h, "65-remote-reconnecting");
    // The dashboard card of the workspace carries the red Reconnect badge.
    click(&mut h, "Dashboard");
    wait_until(&mut h, "the reconnect card", |h| {
        h.state()
            .dashboard_cards()
            .iter()
            .any(|(n, w)| n == "proj" && w == "Needs you")
    });
    shot(&mut h, "66-remote-dashboard-reconnect");
    click(&mut h, "Chat");

    // Typed while down: shown, kept, and sent when the host is back; never twice.
    type_into(&mut h, "Message", "typed while down");
    click(&mut h, "Send");
    wait_until(&mut h, "it is on screen", |h| has(h, "typed while down"));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(s.host.texts(&id), ["echo hello"]);

    s.host.set_down(false);
    wait_until(&mut h, "the answer after the outage", |h| {
        has(h, "echo typed while down")
    });
    assert!(!h.state().status_text().contains("Reconnecting"));
    assert_eq!(s.host.texts(&id), ["echo hello", "echo typed while down"]);
    // "Reconnected" is told once.
    assert!(h.state().toast_count() <= 1);
    assert!(
        h.state()
            .log_lines()
            .iter()
            .any(|l| l.contains("the connection is back")),
        "{:?}",
        h.state().log_lines()
    );
    shot(&mut h, "67-remote-reconnected");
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

#[test]
fn problems_connecting_are_said_in_words_with_what_to_do() {
    let s = setup();
    let mut h = s.app();
    // Claude is signed out on the host: open anyway, or try again after signing in there.
    std::fs::remove_file(s.env.path("t/signed-in")).unwrap();
    wait_until(&mut h, "the welcome", |h| has(h, "Connect to a computer…"));
    click(&mut h, "Connect to a computer…");
    wait_until(&mut h, "the dialog", |h| has(h, "Folder on that computer"));
    type_into(&mut h, "Computer", "fakehost");
    type_into(&mut h, "Folder on that computer", &s.path);
    click(&mut h, "Connect");
    wait_until(&mut h, "the problem", |h| {
        has(h, "Claude isn't signed in on fakehost. Sign in there (run `claude auth login`); chat needs it.")
    });
    shot(&mut h, "69-connect-not-signed-in");
    assert!(has(&h, "Open anyway") && has(&h, "Try again"));
    click(&mut h, "Open anyway");
    wait_until(&mut h, "it opens", |h| h.state().stage_name() == "main");

    // No harness on the host: the install command is offered.
    let mut h2 = s.app();
    std::fs::remove_file(s.host.p("rbin/harness")).unwrap();
    wait_until(&mut h2, "the welcome", |h| has(h, "Connect to a computer…"));
    click(&mut h2, "Connect to a computer…");
    wait_until(&mut h2, "the dialog", |h| has(h, "Folder on that computer"));
    type_into(&mut h2, "Computer", "fakehost");
    type_into(&mut h2, "Folder on that computer", &s.path);
    click(&mut h2, "Connect");
    wait_until(&mut h2, "the problem", |h| {
        has(h, "Harness isn't installed on fakehost.")
    });
    assert!(has(&h2, "Copy the command"));
    shot(&mut h2, "70-connect-no-harness");
}

// ---------------------------------------------------------------- parity with a local workspace

/// What the host's router says for its nth one-shot call (the fake puts the file into JSON).
fn router_says(s: &Setup, call: u32, kind: &str) {
    std::fs::write(
        s.env.path(&format!("t/reply.{call}")),
        format!("MODEL: haiku\\nKIND: {kind}"),
    )
    .unwrap();
}

/// What the host's nth one-shot call does in the project (the planner adds tasks this way).
fn host_does(s: &Setup, call: u32, script: &str) {
    std::fs::write(s.env.path(&format!("t/hook.{call}")), script).unwrap();
}

fn host_file(s: &Setup, name: &str) -> String {
    std::fs::read_to_string(s.host.proj().join(".harness").join(name)).unwrap_or_default()
}

fn say(h: &mut H, text: &str) {
    type_into(h, "Message", text);
    click(h, "Send");
    wait_until(h, "the echo", |h| has(h, &format!("echo {text}")));
    wait_until(h, "the turn to end", |h| {
        !has(
            h,
            "Claude is working. What you send is read at the next step.",
        )
    });
}

#[test]
fn a_remote_chat_has_modes_and_the_host_routes_each_message() {
    let s = setup();
    let mut h = s.app();
    s.connect(&mut h);
    assert!(has(&h, "Auto mode") && has(&h, "Chat mode") && has(&h, "Code mode"));

    // Auto: the host's router says it is a question; the status says what Auto picked.
    router_says(&s, 1, "ask");
    say(&mut h, "what is a mutex");
    wait_until(&mut h, "the mode in the status bar", |h| {
        h.state().status_text().contains("Mode: Auto › Chat")
    });
    shot_both(&mut h, "100-remote-modes-auto-chat");

    // Auto, a request to build: an offer instead of an answer, and nothing for claude to do.
    router_says(&s, 2, "build");
    type_into(&mut h, "Message", "add a login page");
    click(&mut h, "Send");
    wait_until(&mut h, "the offer", |h| {
        has(h, "Make this a task") && has(h, "Just answer")
    });
    shot(&mut h, "101-remote-offer");
    let id = s.host.session_id().unwrap();
    assert_eq!(s.host.texts(&id), ["echo what is a mutex"]);
    // "Just answer" sends the same message on the ask profile.
    click(&mut h, "Just answer");
    wait_until(&mut h, "the answer", |h| has(h, "echo add a login page"));

    // Chat mode never makes tasks, even for a request to build.
    click(&mut h, "Chat mode");
    router_says(&s, 3, "build");
    say(&mut h, "add a logout page");
    wait_until(&mut h, "Chat", |h| {
        h.state().status_text().contains("Mode: Chat")
    });
}

#[test]
fn code_mode_on_a_remote_workspace_makes_tasks_on_the_host_live_with_the_chosen_workflow() {
    let s = setup();
    let mut h = s.app();
    s.connect(&mut h);
    click(&mut h, "Code mode");
    wait_until(&mut h, "the workflow choice", |h| {
        has(h, "Workflow for this request: Quick")
    });
    // The configured workflow is the default; one request can pick another.
    click(&mut h, "Workflow for this request: Quick");
    shot_both(&mut h, "102-remote-code-mode-workflow");

    host_does(
        &s,
        1,
        "harness task add 'Login page'; harness task add 'Logout'",
    );
    type_into(&mut h, "Message", "add login and logout");
    click(&mut h, "Send");
    wait_until(&mut h, "the planner's result", |h| {
        has(h, "Open on the Board") || has(h, "Added 2 tasks")
    });
    shot(&mut h, "103-remote-planned");
    // They are on the host, with the workflow picked for this request, and the board shows them.
    let prompt = std::fs::read_to_string(s.env.path("t/prompt.1")).unwrap();
    assert!(
        prompt.contains("quick") && prompt.contains("add login and logout"),
        "{prompt}"
    );
    click(&mut h, "Board");
    wait_until(&mut h, "the live cards", |h| {
        has(h, "Task 1: Login page, To do") && has(h, "Task 2: Logout, To do")
    });
    for f in std::fs::read_dir(s.host.proj().join(".harness/tasks"))
        .unwrap()
        .flatten()
    {
        let text = std::fs::read_to_string(f.path()).unwrap();
        assert!(text.contains("workflow: quick"), "{text}");
    }
    // The override was for that request only: the next one is back on the configured workflow.
    click(&mut h, "Chat");
    wait_until(&mut h, "back to the configured workflow", |h| {
        has(h, "Workflow for this request: Auto")
    });
}

#[test]
fn make_this_a_task_on_a_remote_chat_plans_on_the_host() {
    let s = setup();
    let mut h = s.app();
    s.connect(&mut h);
    click(&mut h, "Chat mode");
    router_says(&s, 1, "ask");
    say(&mut h, "we need dark mode");
    wait_until(&mut h, "the button", |h| has(h, "Make this a task"));
    host_does(&s, 2, "harness task add 'Dark mode'");
    click(&mut h, "Make this a task");
    click(&mut h, "Board");
    wait_until(&mut h, "the task appears live", |h| {
        has(h, "Task 1: Dark mode, To do")
    });
    // The chat was framed by the host's own template, with what was said.
    let prompt = std::fs::read_to_string(s.env.path("t/prompt.2")).unwrap();
    assert!(prompt.contains("we need dark mode"), "{prompt}");
}

#[test]
fn remote_settings_change_the_host_and_every_ribbon_command_is_there() {
    let s = setup();
    let mut h = s.app();
    s.connect(&mut h);
    // The ribbon: Settings, Reload and Add context are all there and work.
    assert!(has(&h, "Settings tab") || has(&h, "Settings"));
    click(&mut h, "Settings");
    wait_until(&mut h, "settings", |h| has(h, "Memory section"));
    shot(&mut h, "104-remote-settings");

    // Memory is the host's.
    type_into(&mut h, "New memory", "we use tabs");
    click(&mut h, "Remember this");
    wait_until(&mut h, "listed", |h| has(h, "we use tabs"));
    assert!(host_file(&s, "memory.md").contains("we use tabs"));

    // The workflow row: always there, not behind the models toggle.
    click(&mut h, "Options section");
    wait_until(&mut h, "the workflow row", |h| {
        has(h, "Workflow: Full review")
    });
    assert!(
        !has(&h, "Models section"),
        "models stay hidden until asked for"
    );
    click(&mut h, "Workflow: Full review");
    wait_until(&mut h, "saved", |h| {
        has(h, "Full review: tests, review, approval.")
    });
    assert!(host_file(&s, "harness.toml").contains("tier = \"full\""));
    shot(&mut h, "105-remote-settings-workflow");

    // An extension: its code hash is shown and trusting is an explicit act.
    click(&mut h, "Extensions section");
    type_into(&mut h, "Extension name", "hello");
    click(&mut h, "Add extension");
    wait_until(&mut h, "listed", |h| has(h, "Not trusted yet"));
    assert!(has_text_starting(&h, "code "));
    shot(&mut h, "106-remote-extension-trust");
    click(&mut h, "Trust extensions");
    wait_until(&mut h, "trusted", |h| has(h, "Extensions are trusted"));

    // Reload on the host: a change made there is found.
    std::fs::write(
        s.host.proj().join(".harness/memory.md"),
        "- changed on the host\n",
    )
    .unwrap();
    click(&mut h, "Home");
    click(&mut h, "Reload everything");
    wait_until(&mut h, "the reload", |h| {
        h.state()
            .log_lines()
            .iter()
            .any(|l| l.starts_with("reloaded memory"))
    });
    shot(&mut h, "107-remote-reloaded");

    // Add context lists the host's items.
    click(&mut h, "Chat");
    click(&mut h, "Add context…");
    wait_until(&mut h, "the host's items", |h| has(h, "memory"));
    shot(&mut h, "108-remote-add-context");
}

fn has_text_starting(h: &H, prefix: &str) -> bool {
    h.query_all_by_label_contains(prefix).next().is_some()
}
