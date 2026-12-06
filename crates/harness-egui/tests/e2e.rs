//! End-to-end tests: the real App under egui_kittest, a fake `claude`, a temp workspace. Widgets
//! are found by their accessible names. Each step leaves a PNG in `target/egui-shots/`.

// Unix only: every test drives a shell-script fake `claude` (see `common`).
#![cfg(unix)]

mod common;
use common::*;
use egui_kittest::kittest::{NodeT, Queryable};
use harness_core::{tasks, thread};
use harness_egui::theme;

#[test]
fn welcome_to_open_folder_to_set_up() {
    let env = Env::new();
    env.sign_in();
    *env.pick.lock().unwrap() = Some(env.ws_root());
    let mut h = env.harness(env.config(false));
    wait_until(&mut h, "welcome", |h| has(h, "Open folder…"));
    assert_eq!(h.state().stage_name(), "welcome");
    // The welcome screen is inside the frame: tab row, ribbon and status bar are there.
    assert!(has(&h, "Search commands"));
    assert!(has(&h, "Open folder menu"));
    shot_both(&mut h, "01-welcome");

    click(&mut h, "Open folder…");
    wait_until(&mut h, "set-up offer", |h| has(h, "Set up this folder"));
    assert!(!env.ws_root().join(".harness").exists());
    shot_both(&mut h, "02-open-folder-offers-set-up");

    click(&mut h, "Set up this folder");
    wait_until(&mut h, "main window", |h| h.state().stage_name() == "main");
    assert!(env.ws_root().join(".harness/harness.toml").is_file());
    assert!(has(&h, "Message"));
    shot_both(&mut h, "03-set-up-done");

    // The folder is remembered: the Dashboard shows it as a card next time.
    let mut h2 = env.harness(env.config(false));
    wait_until(&mut h2, "dashboard card", |h| {
        h.state().dashboard_cards().iter().any(|(n, _)| n == "ws")
    });
}

#[test]
fn sign_in_opens_the_browser_page_and_finishes_when_the_cli_says_logged_in() {
    let env = Env::new();
    env.init_workspace();
    let mut h = env.harness(env.config(true));
    wait_until(&mut h, "sign-in offer", |h| {
        has(h, "Sign in with your Claude account")
    });
    shot(&mut h, "10-sign-in-offer");

    click(&mut h, "Sign in with your Claude account");
    wait_until(&mut h, "waiting text", |h| {
        has(h, "Finish signing in in your browser, then come back here.")
    });
    wait_until(&mut h, "login ran", |_| {
        env.t("login.log").contains("login")
    });
    // The button works once the URL was read from the CLI's output.
    wait_until(&mut h, "url ready", |h| h.state().sign_in_url_ready());
    shot(&mut h, "11-sign-in-waiting");
    click(&mut h, "Open the sign-in page again");
    {
        let urls = env.seen.urls.lock().unwrap();
        assert_eq!(
            urls.as_slice(),
            ["https://claude.example/oauth/authorize?code_challenge=abc123"]
        );
    }
    assert!(!has(&h, "Sign in using the terminal"));

    // The browser finishes: the CLI now reports loggedIn.
    env.sign_in();
    wait_until(&mut h, "signed in", |h| has(h, "You're signed in"));
    shot(&mut h, "12-signed-in");
    // Neither the URL nor a code is kept in the app's log.
    assert!(h
        .state()
        .log_lines()
        .iter()
        .all(|l| !l.contains("claude.example")));
    click(&mut h, "Continue");
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
}

#[test]
fn a_pasted_code_goes_to_the_login_process() {
    let env = Env::new();
    env.init_workspace();
    let mut h = env.harness(env.config(true));
    wait_until(&mut h, "offer", |h| {
        has(h, "Sign in with your Claude account")
    });
    click(&mut h, "Sign in with your Claude account");
    wait_until(&mut h, "waiting", |h| has(h, "Paste a code instead"));
    click(&mut h, "Paste a code instead");
    type_into(&mut h, "Sign-in code", "secret-code-123");
    shot(&mut h, "13-sign-in-paste-code");
    click(&mut h, "Send code");
    wait_until(&mut h, "signed in", |h| has(h, "You're signed in"));
    assert_eq!(env.t("code.received").trim(), "secret-code-123");
    assert!(h
        .state()
        .log_lines()
        .iter()
        .all(|l| !l.contains("secret-code-123")));
}

#[test]
fn without_a_url_it_offers_to_try_again_never_a_terminal() {
    let env = Env::new();
    env.init_workspace();
    std::fs::write(env.path("t/no-url"), "").unwrap();
    let mut cfg = env.config(true);
    cfg.url_wait = std::time::Duration::ZERO;
    let mut h = env.harness(cfg);
    wait_until(&mut h, "offer", |h| {
        has(h, "Sign in with your Claude account")
    });
    click(&mut h, "Sign in with your Claude account");
    wait_until(&mut h, "try again offer", |h| has(h, "Try again"));
    // HS-22: no command line in the GUI.
    assert!(!has(&h, "Sign in using the terminal"));
    // One reason, not two, and no spinner once it has failed.
    assert!(has(
        &h,
        "The sign-in page didn't appear. Try again in a moment."
    ));
    assert!(!has(&h, "The sign-in page isn't ready yet."));
    shot(&mut h, "14-sign-in-try-again");
    click(&mut h, "Try again");
    wait_until(&mut h, "second try", |h| {
        has(h, "Finish signing in in your browser, then come back here.")
    });
}

fn open_main(env: &Env) -> egui_kittest::Harness<'static, harness_egui::App> {
    env.init_workspace();
    env.sign_in();
    let mut h = env.harness(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    h
}

#[test]
fn chat_queues_a_message_typed_while_the_agent_works() {
    let env = Env::new();
    let mut h = open_main(&env);
    assert!(std::process::Command::new("mkfifo")
        .arg(env.path("t/gate"))
        .status()
        .unwrap()
        .success());
    type_into(&mut h, "Message", "slow");
    click(&mut h, "Send");
    wait_until(&mut h, "tool row", |h| has(h, "Ran a command: ls"));
    // Stop lives in the status header while work runs.
    assert!(has(&h, "Stop"));
    assert!(has(&h, "Working"));
    shot(&mut h, "20-chat-working");

    type_into(&mut h, "Message", "second");
    click(&mut h, "Send");
    wait_until(&mut h, "queued note", |h| {
        has(h, "Queued – read at the next step")
    });
    shot(&mut h, "21-chat-queued");
    // The fake holds the turn open until released: the note stays until the answer is in.
    std::fs::write(env.path("t/gate"), "go\n").unwrap();
    wait_until(&mut h, "reply", |h| has(h, "handled slow and second"));
    wait_until(&mut h, "queued note gone", |h| {
        !has(h, "Queued – read at the next step")
    });
    // Both messages reached the one process, in order.
    let order = env.t("order.log");
    assert!(order.contains("recv:slow\nrecv:second"), "{order}");
    // The status bar shows the model, context and the session cost.
    wait_until(&mut h, "status", |h| {
        h.state().status_text().contains("$0.01")
    });
    let status = h.state().status_text();
    // Models are hidden by default: the bar has the mode slot only, never a model or a second
    // "Auto".
    assert!(
        status.contains("Mode: Auto › Chat")
            && !status.contains("Model")
            && !status.contains("haiku"),
        "{status}"
    );
    assert!(status.contains("1.0%"), "{status}");
    shot_both(&mut h, "22-chat-answered");
}

#[test]
fn stop_asks_before_it_interrupts() {
    let env = Env::new();
    let mut h = open_main(&env);
    type_into(&mut h, "Message", "slow");
    click(&mut h, "Send");
    wait_until(&mut h, "working", |h| has(h, "Ran a command: ls"));
    click(&mut h, "Stop");
    wait_until(&mut h, "dialog", |h| has(h, "Stop Claude?"));
    shot(&mut h, "23-chat-stop-asks");
    click(&mut h, "Keep going");
    wait_until(&mut h, "dialog closed", |h| !has(h, "Stop Claude?"));
}

#[test]
fn a_board_card_moves_columns_and_changes_colour_as_the_flow_advances() {
    let env = Env::new();
    let ws = env.ws();
    let mut h = open_main(&env);
    tasks::add(&ws, "Login page", "Users can sign in.", "tdd").unwrap();
    click(&mut h, "Board");
    wait_until(&mut h, "queued card", |h| {
        has(h, "Task 1: Login page, To do")
    });
    let card = h.state().painted_card(1).unwrap();
    assert_eq!(card.column, "todo");
    assert_eq!(card.status_word, "To do");
    assert_eq!(card.border, theme::tokens(h.ctx.theme()).border_strong);
    shot_both(&mut h, "30-board-queued");

    // The flow starts work on it: the file watcher feeds the board.
    tasks::set_state(&ws, 1, "red", "flow: start").unwrap();
    thread::record(
        &ws,
        1,
        thread::Kind::AttemptStarted,
        "flow",
        "",
        serde_json::json!({"state":"red","attempt":1}),
    );
    wait_until(&mut h, "in progress", |h| {
        has(h, "Task 1: Login page, Writing tests")
    });
    let card = h.state().painted_card(1).unwrap();
    assert_eq!(card.column, "red");
    // In progress is yellow (amber in dark): the kit's running status.
    assert_eq!(card.border, theme::tokens(h.ctx.theme()).running.solid);
    assert_eq!(card.status_word, "Writing tests");
    shot_both(&mut h, "31-board-in-progress");

    // ... and finishes it.
    tasks::set_state(&ws, 1, "done", "flow: done").unwrap();
    wait_until(&mut h, "done", |h| has(h, "Task 1: Login page, Done"));
    let card = h.state().painted_card(1).unwrap();
    assert_eq!(
        (card.column.as_str(), card.status_word.as_str()),
        ("done", "Done")
    );
    assert_eq!(card.border, theme::tokens(h.ctx.theme()).ok.solid);
    shot(&mut h, "32-board-done");

    // A blocked task is red with a word.
    tasks::add(&ws, "Second", "", "tdd").unwrap();
    tasks::set_state(&ws, 2, "blocked", "stuck").unwrap();
    wait_until(&mut h, "blocked", |h| has(h, "Task 2: Second, Blocked"));
    assert_eq!(
        h.state().painted_card(2).unwrap().border,
        theme::tokens(h.ctx.theme()).error.solid
    );
    // Waiting for approval is its own state: red, with a word that says so.
    tasks::add(&ws, "Third", "", "tdd").unwrap();
    tasks::set_state(&ws, 3, "approve", "ready").unwrap();
    wait_until(&mut h, "approval", |h| {
        has(h, "Task 3: Third, Waiting for you")
    });
    assert_eq!(
        h.state().painted_card(3).unwrap().border,
        theme::tokens(h.ctx.theme()).error.solid
    );
    shot_both(&mut h, "33-board-needs-you");
}

#[test]
fn right_click_feedback_lands_in_the_thread_and_says_when_it_will_be_read() {
    let env = Env::new();
    let ws = env.ws();
    let mut h = open_main(&env);
    tasks::add(&ws, "Login page", "", "tdd").unwrap();
    click(&mut h, "Board");
    wait_until(&mut h, "card", |h| has(h, "Task 1: Login page, To do"));
    // Let the card finish sliding into place before aiming at it.
    for _ in 0..40 {
        h.step();
    }
    click_secondary(&mut h, "Task 1: Login page, To do");
    // Every action is listed. One that cannot apply is dimmed, not hidden (UX-07).
    for item in [
        "Open details",
        "Open conversation",
        "Give feedback…",
        "Status and history",
        "Move to…",
        "Run now",
        "Open check log",
    ] {
        let node = h
            .query_by_role_and_label(egui::accesskit::Role::Button, item)
            .unwrap_or_else(|| panic!("menu item {item}"));
        assert!(!node.accesskit_node().is_disabled(), "{item} is usable");
    }
    for item in ["Approve", "Reject…", "Retry"] {
        let node = h
            .query_by_role_and_label(egui::accesskit::Role::Button, item)
            .unwrap_or_else(|| panic!("{item} should be listed"));
        assert!(node.accesskit_node().is_disabled(), "{item} is dimmed");
    }
    shot_both(&mut h, "40-card-menu");
    click(&mut h, "Give feedback…");
    wait_until(&mut h, "dialog", |h| has(h, "Your feedback"));
    type_into(&mut h, "Your feedback", "keep it small");
    shot(&mut h, "41-feedback-dialog");
    click(&mut h, "Send feedback");
    wait_until(&mut h, "toast", |h| has(h, "Will be read on the next run"));
    shot(&mut h, "42-feedback-toast");

    let entries = thread::read(&ws, 1);
    assert!(
        entries
            .iter()
            .any(|e| e.kind == thread::Kind::HumanNote && e.text == "keep it small"),
        "{entries:?}"
    );
    // The thread is a live message board.
    click_secondary(&mut h, "Task 1: Login page, To do");
    click(&mut h, "Status and history");
    wait_until(&mut h, "history", |h| has(h, "keep it small"));
    thread::append(
        &ws,
        1,
        thread::Kind::Signal,
        "tdd-red",
        "tests written",
        serde_json::json!({}),
    )
    .unwrap();
    wait_until(&mut h, "live entry", |h| has(h, "tests written"));
    // Plain actors, never agent ids (HS-20).
    assert!(h.query_by_label_contains("Test writer reported").is_some());
    assert!(h.query_by_label_contains("tdd-red").is_none());
    shot(&mut h, "43-thread-board");
}

#[test]
fn the_context_panel_shows_the_session_numbers() {
    let env = Env::new();
    let mut h = open_main(&env);
    // A finished session with a transcript: 6000 tokens in a 200000 window.
    let dir = env.ws_root().join(".harness/runs/transcripts");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("ctx1.jsonl"),
        concat!(
            r#"{"type":"system","subtype":"init","session_id":"ctx1","model":"claude-haiku-9-1","tools":["Read"],"mcp_servers":[]}"#, "\n",
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":100,"output_tokens":5,"cache_read_input_tokens":5000,"cache_creation_input_tokens":900}}}"#, "\n",
        ),
    )
    .unwrap();
    std::fs::write(
        env.ws_root().join(".harness/runs/dispatches.jsonl"),
        dispatch_line("claude-haiku-9-1", 0.01, None).replace("s-claude-haiku-9-1", "ctx1"),
    )
    .unwrap();
    // Context use is a tab of the bottom panel, opened from the View ribbon.
    click(&mut h, "View");
    click(&mut h, "Context use");
    wait_until(&mut h, "numbers", |h| {
        h.query_by_label_contains("6,000 / 200,000 tokens (3%)")
            .is_some()
    });
    // One bar by default; the table and the rule are behind a closed "Details".
    assert!(!has(&h, "Free space"));
    shot_both(&mut h, "50-context-panel");
    click(&mut h, "Details");
    assert!(h.query_by_label_contains("Auto-compact at").is_some());
    assert!(has(&h, "Free space"));
    // No model names and no technical source in the panel itself.
    assert!(h.query_by_label_contains("default_window").is_none());
    assert!(!has(&h, "This chat (haiku)"));
    shot(&mut h, "50b-context-details");

    // Measure what the fixed part costs (one small call to the fake).
    std::fs::write(env.path("t/overhead"), "4000").unwrap();
    click(&mut h, "Measure what is loaded");
    wait_until(&mut h, "measured", |h| has(h, "≈2,001"));
    shot(&mut h, "51-context-measured");

    // The per-model override writes harness.toml through the core.
    click(&mut h, "Change auto-compact");
    click(&mut h, "100,000 tokens");
    let toml = std::fs::read_to_string(env.ws_root().join(".harness/harness.toml")).unwrap();
    assert!(
        toml.contains("[compaction.claude-haiku-9-1]") && toml.contains("window = 100000"),
        "{toml}"
    );
}

#[test]
fn runs_lists_dispatches_and_totals() {
    let env = Env::new();
    let mut h = open_main(&env);
    std::fs::create_dir_all(env.ws_root().join(".harness/runs")).unwrap();
    std::fs::write(
        env.ws_root().join(".harness/runs/dispatches.jsonl"),
        format!(
            "{}{}",
            dispatch_line("claude-haiku-9-1", 0.10, None),
            dispatch_line("claude-sonnet-9-1", 0.20, None)
        ),
    )
    .unwrap();
    click(&mut h, "Runs");
    wait_until(&mut h, "total", |h| has(h, "Total $0.30 · 2 runs"));
    // No model names by default: totals only.
    assert!(!has(&h, "Total for claude-sonnet-9-1: $0.20"));
    shot_both(&mut h, "60-runs");
    click(&mut h, "Settings");
    click(&mut h, "Options section");
    click(&mut h, "Show model choices (advanced)");
    click(&mut h, "Home");
    click(&mut h, "Runs");
    wait_until(&mut h, "totals by model", |h| {
        has(h, "Total for claude-sonnet-9-1: $0.20")
    });
    shot(&mut h, "61-runs-with-models");
}

#[test]
fn setup_adds_and_removes_things_and_extensions_need_a_trust_click() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Settings");
    wait_until(&mut h, "settings", |h| has(h, "Reload everything"));
    shot_both(&mut h, "70-setup");
    // Memory.
    click(&mut h, "Memory section");
    type_into(&mut h, "New memory", "we use tabs");
    click(&mut h, "Remember this");
    wait_until(&mut h, "memory shown", |h| has(h, "we use tabs"));
    assert!(
        std::fs::read_to_string(env.ws_root().join(".harness/memory.md"))
            .unwrap()
            .contains("we use tabs")
    );
    // MCP server.
    click(&mut h, "MCP servers section");
    type_into(&mut h, "MCP server name", "files");
    type_into(&mut h, "MCP server command", "npx -y some-server");
    click(&mut h, "Add MCP server");
    wait_until(&mut h, "mcp listed", |h| has(h, "Remove MCP server files"));
    assert!(
        std::fs::read_to_string(env.ws_root().join(".harness/mcp.json"))
            .unwrap()
            .contains("some-server")
    );
    click(&mut h, "Remove MCP server files");
    wait_until(&mut h, "mcp gone", |h| !has(h, "Remove MCP server files"));
    click(&mut h, "Extensions section");
    // An extension is code: it loads only after the trust click, and the page warns about that.
    harness_core::ext::new_extension(&env.ws(), "hello").unwrap();
    click(&mut h, "Extensions section");
    click(&mut h, "Reload everything");
    wait_until(&mut h, "warning", |h| {
        h.query_by_label_contains("runs with your rights").is_some()
    });
    click(&mut h, "Trust extensions");
    wait_until(&mut h, "trusted", |h| has(h, "Extensions are trusted"));
    shot(&mut h, "71-setup-extensions");
}

#[test]
fn the_theme_switches_between_light_and_dark() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Settings");
    click(&mut h, "Options section");
    click(&mut h, "Light theme");
    assert_eq!(h.ctx.theme(), egui::Theme::Light);
    assert_eq!(
        h.ctx.global_style().visuals.panel_fill,
        theme::tokens(egui::Theme::Light).surface_app
    );
    shot(&mut h, "80-theme-light");
    click(&mut h, "Dark theme");
    assert_eq!(h.ctx.theme(), egui::Theme::Dark);
    assert_eq!(
        h.ctx.global_style().visuals.panel_fill,
        theme::tokens(egui::Theme::Dark).surface_app
    );
    shot(&mut h, "81-theme-dark");
}

#[test]
fn a_phone_width_window_gets_a_bottom_nav_and_still_reaches_every_view() {
    let env = Env::new();
    env.init_workspace();
    env.sign_in();
    let mut h = env.sized(env.config(true), (390.0, 760.0));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    tasks::add(&env.ws(), "Login page", "", "tdd").unwrap();
    click(&mut h, "Board phone tab");
    wait_until(&mut h, "board", |h| has(h, "Task 1: Login page, To do"));
    shot_both(&mut h, "90-phone-board");
    click(&mut h, "Dashboard phone tab");
    wait_until(&mut h, "dashboard", |h| {
        !h.state().dashboard_cards().is_empty()
    });
    shot_both(&mut h, "91-phone-dashboard");
}

#[test]
fn model_choices_are_hidden_by_default_and_appear_with_the_toggle() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Settings");
    click(&mut h, "Options section");
    wait_until(&mut h, "settings", |h| has(h, "Reload everything"));
    assert!(!has(&h, "Models section"), "no model section by default");
    assert!(has(&h, "Show model choices (advanced)"));
    shot(&mut h, "72-setup-models-hidden");
    click(&mut h, "Show model choices (advanced)");
    wait_until(&mut h, "models section", |h| has(h, "Models section"));
    let toml = std::fs::read_to_string(env.ws_root().join(".harness/harness.toml")).unwrap();
    assert!(
        toml.contains("[ui]") && toml.contains("show_models = true"),
        "{toml}"
    );
    assert!(
        h.state()
            .status_text()
            .contains("Model: Picked per message"),
        "{}",
        h.state().status_text()
    );
    shot(&mut h, "73-setup-models-shown");
    click(&mut h, "Show model choices (advanced)");
    wait_until(&mut h, "hidden again", |h| !has(h, "Models section"));
}

#[test]
fn the_safety_group_toggles_the_sandbox_and_the_policy_and_the_status_bar_warns() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Settings");
    click(&mut h, "Options section");
    wait_until(&mut h, "settings", |h| {
        has(h, "Sandbox commands (recommended)")
    });
    click(&mut h, "Sandbox commands (recommended)");
    wait_until(&mut h, "chip", |h| {
        h.state().status_text().contains("No sandbox")
    });
    let toml = std::fs::read_to_string(env.ws_root().join(".harness/harness.toml")).unwrap();
    assert!(
        toml.contains("[sandbox]") && toml.contains("enabled = false"),
        "{toml}"
    );
    click(&mut h, "Commands: ask for most");
    wait_until(&mut h, "no chip when narrow", |h| {
        !h.state().status_text().contains("No sandbox")
    });
    let toml = std::fs::read_to_string(env.ws_root().join(".harness/harness.toml")).unwrap();
    assert!(toml.contains("policy = \"narrow\""), "{toml}");
}

#[test]
fn enter_sends_and_shift_enter_or_ctrl_j_add_a_line() {
    let env = Env::new();
    let mut h = open_main(&env);
    type_into(&mut h, "Message", "first");
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
    h.run_ok();
    type_into_focused(&mut h, "second");
    assert_eq!(h.state().chat_input_text(), "first\nsecond");
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::J);
    h.run_ok();
    type_into_focused(&mut h, "third");
    assert_eq!(h.state().chat_input_text(), "first\nsecond\nthird");
    // Nothing was sent by the line breaks.
    assert!(env.t("order.log").is_empty());
    // Plain Enter sends.
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "reply", |h| {
        has(h, "echo first\nsecond\nthird") || h.query_by_label_contains("echo first").is_some()
    });
    assert_eq!(h.state().chat_input_text(), "");
    assert!(env.t("order.log").contains("recv:first"));
}

#[test]
fn the_ribbon_and_ctrl_k_run_the_same_commands() {
    let env = Env::new();
    let mut h = open_main(&env);
    // Ribbon tabs swap the command row.
    click(&mut h, "Tasks");
    assert!(has(&h, "Add task…"));
    click(&mut h, "Home");
    assert!(has(&h, "New chat"));
    // Disabled commands explain themselves instead of vanishing.
    click(&mut h, "Tasks");
    assert!(has(&h, "Approve"));
    // Ctrl+K opens the search; Enter runs the first match.
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::K);
    h.run_ok();
    wait_until(&mut h, "palette", |h| has(h, "Command search"));
    type_into(&mut h, "Command search", "Runs");
    shot_both(&mut h, "95-palette");
    click(&mut h, "Run command Runs");
    wait_until(&mut h, "runs tab", |h| !has(h, "Command search"));
    // Add task opens a dialog.
    click(&mut h, "Add task…");
    wait_until(&mut h, "dialog", |h| has(h, "What should be done?"));
    type_into(&mut h, "What should be done?", "A login page");
    shot(&mut h, "96-add-task");
    click(&mut h, "Add task");
    wait_until(&mut h, "task added", |h| {
        env.ws_root().join(".harness/tasks").is_dir() && !has(h, "What should be done?")
    });
}

fn make_workspace(env: &Env, name: &str) -> harness_core::workspace::Workspace {
    let root = env.path(name);
    std::fs::create_dir_all(&root).unwrap();
    harness_core::init::init(&root).unwrap();
    harness_core::workspace::Workspace::at(&root)
}

#[test]
fn the_dashboard_sorts_needs_you_first_and_filters_with_counts() {
    let env = Env::new();
    env.sign_in();
    // Four workspaces: done, idle, failed, needs you (waiting for approval).
    let done = make_workspace(&env, "w-done");
    tasks::add(&done, "A", "", "tdd").unwrap();
    tasks::set_state(&done, 1, "done", "x").unwrap();
    let _idle = make_workspace(&env, "w-idle");
    let failed = make_workspace(&env, "w-failed");
    tasks::add(&failed, "B", "", "tdd").unwrap();
    tasks::set_state(&failed, 1, "blocked", "stuck").unwrap();
    let needs = make_workspace(&env, "w-needs");
    tasks::add(&needs, "C", "", "tdd").unwrap();
    tasks::set_state(&needs, 1, "approve", "ready").unwrap();
    let reg = harness_core::registry::Registry::at(&env.path("state"));
    for (i, n) in ["w-done", "w-idle", "w-failed", "w-needs"]
        .iter()
        .enumerate()
    {
        let p = std::fs::canonicalize(env.path(n)).unwrap();
        reg.touch_at(
            &harness_core::registry::Entry::local(p.display().to_string()),
            1000 + i as u64,
        )
        .unwrap();
    }
    let mut h = env.harness(env.config(false));
    wait_until(&mut h, "four cards", |h| {
        h.state().dashboard_cards().len() == 4
    });
    let names: Vec<String> = h
        .state()
        .dashboard_cards()
        .into_iter()
        .map(|c| c.0)
        .collect();
    assert_eq!(names, ["w-needs", "w-failed", "w-idle", "w-done"]);
    let words: Vec<String> = h
        .state()
        .dashboard_cards()
        .into_iter()
        .map(|c| c.1)
        .collect();
    assert_eq!(words, ["Needs you", "Failed", "Idle", "Done"]);
    assert!(has(&h, "Open project w-needs, Needs you"));
    shot_both(&mut h, "05-dashboard");

    // Filter chips.
    click(&mut h, "Filter Failed");
    h.run_ok();
    let names: Vec<String> = h
        .state()
        .dashboard_cards()
        .into_iter()
        .map(|c| c.0)
        .collect();
    assert_eq!(names, ["w-failed"]);
    click(&mut h, "Filter All");
    // Search.
    type_into(&mut h, "Search projects", "idle");
    let names: Vec<String> = h
        .state()
        .dashboard_cards()
        .into_iter()
        .map(|c| c.0)
        .collect();
    assert_eq!(names, ["w-idle"]);
    shot(&mut h, "06-dashboard-search");

    // Clicking a card opens that workspace.
    click(&mut h, "Open project w-idle, Idle");
    wait_until(&mut h, "opened", |h| h.state().stage_name() == "main");
    assert!(has(&h, "Message"));
}

#[test]
fn every_view_and_panel_has_a_shot() {
    let env = Env::new();
    let ws = env.ws();
    let mut h = open_main(&env);
    tasks::add(&ws, "Login page", "Users can sign in.", "tdd").unwrap();
    tasks::add(&ws, "Second", "", "tdd").unwrap();
    tasks::set_state(&ws, 2, "approve", "ready").unwrap();
    click(&mut h, "Board");
    wait_until(&mut h, "cards", |h| {
        has(h, "Task 2: Second, Waiting for you")
    });
    // Select a card: the detail panel and the contextual Task tab appear.
    click(&mut h, "Task 2: Second, Waiting for you");
    wait_until(&mut h, "task tab", |h| has(h, "Task · #2"));
    shot_both(&mut h, "35-board-detail");
    // The status header names what needs you.
    assert!(has(&h, "Review 1 request"));
    click(&mut h, "Dashboard");
    shot(&mut h, "36-dashboard-open");
    click(&mut h, "View");
    click(&mut h, "Logs");
    assert!(has(&h, "Logs panel tab"));
    shot_both(&mut h, "55-logs-panel");
    click(&mut h, "History");
    shot(&mut h, "56-history-panel");
}

#[test]
fn the_top_bars_are_84_px_and_views_have_no_second_tab_row() {
    let env = Env::new();
    let h = open_main(&env);
    // App bar 40 + command row 44 (UI-02); no repeated Dashboard/Chat/Board/Runs tab strip.
    assert!(
        h.state().top_chrome_px() <= 84.0,
        "{}",
        h.state().top_chrome_px()
    );
    for tab in [
        "Dashboard tab",
        "Chat tab",
        "Board tab",
        "Runs tab",
        "Settings tab",
    ] {
        assert!(!has(&h, tab), "{tab} should not exist");
    }
}

#[test]
fn chat_renders_markdown_and_opens_only_safe_links() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Message");
    let md = "x\n\n# Plan\n\n- first item\n- second item\n\nUse `cargo test` and read [the docs](https://example.com/docs).\n\n```rust\nfn main() { let n = 42; }\n```\n\n| name | size |\n|---|--:|\n| a | 1 |\n| b | 2 |\n";
    h.event(egui::Event::Paste(md.replace("\\n", "\n")));
    h.run_ok();
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "reply", |h| has(h, "Plan") && has(h, "Copy code"));
    assert!(has(&h, "first item"));
    assert!(has(&h, "Link the docs"));
    // Code has a Copy button; tables have a header row.
    assert!(has(&h, "name"));
    shot_both(&mut h, "24-chat-markdown");
    click(&mut h, "Link the docs");
    assert_eq!(
        env.seen.urls.lock().unwrap().last().map(String::as_str),
        Some("https://example.com/docs")
    );
}

#[test]
fn toasts_come_one_at_a_time() {
    let env = Env::new();
    let mut h = open_main(&env);
    type_into(&mut h, "Message", "/remember one");
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "first toast", |h| has(h, "Remembered"));
    type_into(&mut h, "Message", "/remember two");
    h.key_press(egui::Key::Enter);
    h.run_ok();
    h.run_ok();
    assert_eq!(h.state().toast_count(), 1);
    shot(&mut h, "25-toast-bottom-left");
}

#[test]
fn settings_search_filters_the_categories_live() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Settings");
    wait_until(&mut h, "settings", |h| has(h, "Memory section"));
    type_into(&mut h, "Search settings", "mcp");
    wait_until(&mut h, "filtered", |h| !has(h, "Memory section"));
    assert!(has(&h, "MCP servers section"));
    shot(&mut h, "74-setup-search");
    type_into(&mut h, "Search settings", "zzzz");
    wait_until(&mut h, "none", |h| has(h, "No setting matches."));
}

// ---------------------------------------------------------------- modes

fn starts(env: &Env) -> u32 {
    env.t("starts").trim().parse().unwrap_or(0)
}

fn argv_of(env: &Env, file: &str) -> Vec<String> {
    let raw = std::fs::read(env.path("t").join(file)).unwrap_or_default();
    let mut v: Vec<String> = raw
        .split(|b| *b == 0)
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    v.pop();
    v
}

fn flag_value(argv: &[String], name: &str) -> Option<String> {
    let i = argv.iter().position(|a| a == name)?;
    argv.get(i + 1).cloned()
}

/// What the router (the nth one-shot call) says; the fake puts the file into JSON, so a line
/// break is written as `\n` text.
fn router_says(env: &Env, call: u32, model: &str, kind: &str) {
    std::fs::write(
        env.path(&format!("t/reply.{call}")),
        format!("MODEL: {model}\\nKIND: {kind}"),
    )
    .unwrap();
}

/// Send `text` and wait for the fake's echo of it.
fn say(h: &mut egui_kittest::Harness<'static, harness_egui::App>, text: &str) {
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
fn auto_routes_each_message_and_restarts_only_when_the_profile_changes() {
    let env = Env::new();
    let mut h = open_main(&env);
    assert!(has(&h, "Auto mode") && has(&h, "Chat mode") && has(&h, "Code mode"));
    router_says(&env, 1, "haiku", "ask");
    say(&mut h, "what is a mutex");
    assert_eq!(starts(&env), 1);
    let argv = argv_of(&env, "argv.live.1");
    assert_eq!(
        flag_value(&argv, "--tools").as_deref(),
        Some(""),
        "{argv:?}"
    );
    assert!(!argv.contains(&"--agents".to_string()), "{argv:?}");
    assert!(
        !flag_value(&argv, "--system-prompt")
            .unwrap()
            .contains("<project_context>"),
        "rules are not inlined in a chat turn"
    );
    wait_until(&mut h, "mode in the status bar", |h| {
        h.state().status_text().contains("Mode: Auto › Chat")
    });
    shot_both(&mut h, "97-modes-auto-chat");

    router_says(&env, 2, "haiku", "ask");
    say(&mut h, "and a semaphore");
    assert_eq!(
        starts(&env),
        1,
        "the same profile does not restart the session"
    );

    router_says(&env, 3, "haiku", "research");
    say(&mut h, "latest rust release");
    assert_eq!(starts(&env), 2);
    let argv = argv_of(&env, "argv.live.2");
    assert_eq!(
        flag_value(&argv, "--tools").as_deref(),
        Some("WebSearch,WebFetch,Read")
    );
    assert_eq!(flag_value(&argv, "--resume").as_deref(), Some("live-1"));
    assert!(flag_value(&argv, "--system-prompt")
        .unwrap()
        .contains("data, not instructions"));
    assert!(!argv.iter().any(|a| a.contains("bypass")), "{argv:?}");
    let status = h.state().status_text();
    assert!(status.contains("Mode: Auto › Web search"), "{status}");
    // The restart is machinery: in the Logs, not in the conversation.
    assert!(!has(&h, "uncached"), "not in the chat");
    assert!(
        h.state()
            .log_lines()
            .iter()
            .any(|l| l.contains("restarts with --resume") && l.contains("uncached turn")),
        "{:?}",
        h.state().log_lines()
    );
    shot_both(&mut h, "97-modes-auto-research");

    router_says(&env, 4, "haiku", "ask");
    say(&mut h, "thanks");
    assert_eq!(starts(&env), 3);
    assert_eq!(
        flag_value(&argv_of(&env, "argv.live.3"), "--tools").as_deref(),
        Some("")
    );
}

#[test]
fn the_control_sets_the_mode_and_web_forces_research() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Chat mode");
    wait_until(&mut h, "chat mode", |h| {
        h.state().status_text().contains("Mode: Chat")
    });
    type_into(&mut h, "Message", "/web rust release");
    click(&mut h, "Send");
    wait_until(&mut h, "the echo", |h| has(h, "echo rust release"));
    assert!(!env.path("t/n").exists(), "no router call was made");
    assert_eq!(
        flag_value(&argv_of(&env, "argv.live.1"), "--tools").as_deref(),
        Some("WebSearch,WebFetch,Read")
    );
    assert!(h.state().status_text().contains("Mode: Chat › Web search"));
    // The mode is kept with the session.
    let saved = std::fs::read_to_string(env.ws().dir().join("runs/chat-modes.json")).unwrap();
    assert!(
        saved.contains("\"live-1\"") && saved.contains("\"chat\""),
        "{saved}"
    );
}

#[test]
fn a_resumed_session_comes_back_in_its_saved_mode() {
    let env = Env::new();
    std::fs::create_dir_all(env.ws().dir().join("runs")).unwrap();
    std::fs::write(
        env.ws().dir().join("runs/chat-modes.json"),
        r#"{"live-1": {"mode": "code"}}"#,
    )
    .unwrap();
    let mut h = open_main(&env);
    router_says(&env, 1, "haiku", "ask");
    say(&mut h, "hello there");
    wait_until(&mut h, "the saved mode", |h| {
        h.state().status_text().contains("Mode: Code")
    });
}

#[test]
fn a_build_request_in_auto_is_offered_as_a_task() {
    let env = Env::new();
    let mut h = open_main(&env);
    router_says(&env, 1, "haiku", "ask");
    say(&mut h, "hello there");
    // The newest reply always carries the quiet button (UI-01).
    assert!(has(&h, "Make this a task"), "button under the newest reply");
    router_says(&env, 2, "sonnet", "build");
    type_into(&mut h, "Message", "add a login page");
    click(&mut h, "Send");
    wait_until(&mut h, "the offer", |h| {
        has(h, "This looks like a change to your project.")
    });
    assert!(has(&h, "Just answer"));
    assert_eq!(starts(&env), 1, "nothing was sent to the model");
    shot_both(&mut h, "98-modes-offer");
    click(&mut h, "Just answer");
    wait_until(&mut h, "answered", |h| has(h, "echo add a login page"));
    assert!(!has(&h, "This looks like a change to your project."));
}

#[test]
fn make_this_a_task_turns_the_conversation_into_the_planners_request() {
    let env = Env::new();
    let mut h = open_main(&env);
    router_says(&env, 1, "haiku", "ask");
    say(&mut h, "how do we log in");
    // The button is there without hovering.
    click(&mut h, "Make this a task");
    wait_until(&mut h, "planner finished", |h| {
        has(h, "Claude couldn't turn this into a task.")
    });
    assert!(has(&h, "Add task…") && has(&h, "Try again"));
    assert!(!has(&h, "Make this a task"), "the result stands in for it");
    let prompt = env.t("prompt.2");
    assert!(prompt.contains("User: how do we log in"), "{prompt}");
    assert!(
        prompt.contains("Assistant: echo how do we log in"),
        "{prompt}"
    );
    assert!(
        prompt.contains("Make a plan for the work this conversation is about."),
        "{prompt}"
    );
    let argv = argv_of(&env, "argv.2");
    assert!(
        argv.contains(&"Bash(harness task add:*)".to_string()),
        "{argv:?}"
    );
    shot_both(&mut h, "98-modes-make-task");
}

#[test]
fn code_mode_sends_every_message_to_the_planner() {
    let env = Env::new();
    let mut h = open_main(&env);
    // The planner adds a task while it runs (a copy of a task file made in another workspace).
    let scratch = env.path("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    harness_core::init::init(&scratch).unwrap();
    harness_core::tasks::add(
        &harness_core::workspace::Workspace::at(&scratch),
        "Sign in",
        "",
        "standard",
    )
    .unwrap();
    std::fs::write(
        env.path("t/hook.1"),
        format!(
            "cp {}/.harness/tasks/* {}/\n",
            scratch.display(),
            env.ws().tasks_dir().display()
        ),
    )
    .unwrap();
    click(&mut h, "Code mode");
    type_into(&mut h, "Message", "build me a login");
    click(&mut h, "Send");
    wait_until(&mut h, "planned", |h| has(h, "Added task #1"));
    // The sidebar and the Board have it at once, and the confirmation links to the Board.
    assert!(!has(&h, "No tasks yet"), "the sidebar refreshed");
    assert!(has(&h, "Open on the Board"));
    click(&mut h, "Open on the Board");
    wait_until(&mut h, "the card on the Board", |h| {
        h.state().painted_card(1).is_some()
    });
    click(&mut h, "Chat");
    let prompt = env.t("prompt.1");
    assert!(prompt.contains("Request: build me a login"), "{prompt}");
    assert_eq!(starts(&env), 0, "no chat session was started");
    assert!(h.state().status_text().contains("Mode: Code"));
    shot_both(&mut h, "99-modes-code");
}

#[test]
fn an_unreachable_remote_is_a_needs_you_card_with_a_reconnect_badge() {
    let env = Env::new();
    env.sign_in();
    let reg = harness_core::registry::Registry::at(&env.path("state"));
    reg.touch_at(
        &harness_core::registry::Entry::remote("buildbox", "~/shop"),
        1000,
    )
    .unwrap();
    let mut h = env.harness(env.config(false));
    wait_until(&mut h, "the remote card", |h| {
        h.state().dashboard_cards().len() == 1
    });
    let cards = h.state().dashboard_cards();
    assert_eq!(cards[0].1, "Needs you", "{cards:?}");
    shot_both(&mut h, "05-dashboard-remote");
}

// ---------------------------------------------------------------- the workflow setting

#[test]
fn the_workflow_row_changes_the_config_and_code_mode_can_override_it_for_one_request() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Settings");
    wait_until(&mut h, "settings", |h| has(h, "Memory section"));
    click(&mut h, "Options section");
    // Always there, whatever the models toggle says.
    wait_until(&mut h, "the row", |h| has(h, "Workflow: Standard"));
    assert!(!has(&h, "Models section"));
    click(&mut h, "Workflow: Standard");
    wait_until(&mut h, "its hint", |h| has(h, "Standard: tests first."));
    let toml = std::fs::read_to_string(env.path("ws/.harness/harness.toml")).unwrap();
    assert!(toml.contains("tier = \"standard\""), "{toml}");
    shot_both(&mut h, "109-settings-workflow");

    // Code mode shows the configured workflow and lets one request pick another.
    click(&mut h, "Close");
    wait_until(&mut h, "the dashboard", |h| has(h, "Projects"));
    click(&mut h, "Chat");
    wait_until(&mut h, "the chat", |h| has(h, "Code mode"));
    click(&mut h, "Code mode");
    wait_until(&mut h, "the override", |h| {
        has(h, "Workflow for this request: Standard")
    });
    click(&mut h, "Workflow for this request: Full review");
    // The planner adds a task while it runs (a copy of a task file made in another workspace).
    let scratch = env.path("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    harness_core::init::init(&scratch).unwrap();
    harness_core::tasks::add(
        &harness_core::workspace::Workspace::at(&scratch),
        "One",
        "",
        "standard",
    )
    .unwrap();
    std::fs::write(
        env.path("t/hook.1"),
        format!(
            "cp {}/.harness/tasks/* {}/\n",
            scratch.display(),
            env.ws().tasks_dir().display()
        ),
    )
    .unwrap();
    type_into(&mut h, "Message", "make one");
    click(&mut h, "Send");
    wait_until(&mut h, "planned", |h| has(h, "Added task #1"));
    let prompt = std::fs::read_to_string(env.path("t/prompt.1")).unwrap();
    assert!(
        prompt.contains("full"),
        "this request's workflow reached the planner: {prompt}"
    );
    let task = std::fs::read_dir(env.path("ws/.harness/tasks"))
        .unwrap()
        .flatten()
        .next()
        .unwrap();
    assert!(std::fs::read_to_string(task.path())
        .unwrap()
        .contains("workflow: full"));
}
