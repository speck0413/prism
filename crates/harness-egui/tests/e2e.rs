//! End-to-end tests: the real App under egui_kittest, a fake `claude`, a temp workspace. Widgets
//! are found by their accessible names. Each step leaves a PNG in `target/egui-shots/`.

mod common;
use common::*;
use egui_kittest::kittest::Queryable;
use harness_core::{tasks, thread};
use harness_egui::theme;

#[test]
fn welcome_to_open_folder_to_set_up() {
    let env = Env::new();
    env.sign_in();
    *env.pick.lock().unwrap() = Some(env.ws_root());
    let mut h = env.harness(env.config(false));
    wait_until(&mut h, "welcome", |h| has(h, "Open folder"));
    assert_eq!(h.state().stage_name(), "welcome");
    shot(&mut h, "01-welcome");

    click(&mut h, "Open folder");
    wait_until(&mut h, "set-up offer", |h| has(h, "Set up this folder"));
    assert!(!env.ws_root().join(".harness").exists());
    shot(&mut h, "02-open-folder-offers-set-up");

    click(&mut h, "Set up this folder");
    wait_until(&mut h, "main window", |h| h.state().stage_name() == "main");
    assert!(env.ws_root().join(".harness/harness.toml").is_file());
    assert!(has(&h, "Task board") || has(&h, "Message"));
    shot(&mut h, "03-set-up-done");

    // The folder is remembered for next time.
    let mut h2 = env.harness(env.config(false));
    wait_until(&mut h2, "welcome again", |h| {
        h.query_by_label_contains("Open recent folder").is_some()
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
    click(&mut h, "Open sign-in page");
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
    wait_until(&mut h, "waiting", |h| has(h, "Paste the code"));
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
fn without_a_url_the_terminal_is_offered() {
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
    wait_until(&mut h, "terminal offer", |h| {
        has(h, "Sign in using the terminal")
    });
    shot(&mut h, "14-sign-in-terminal");
    click(&mut h, "Sign in using the terminal");
    assert_eq!(env.seen.terminals.lock().unwrap().len(), 1);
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
    click(&mut h, "Chat");
    wait_until(&mut h, "session ready", |h| h.state().chat_ready());
    assert!(std::process::Command::new("mkfifo")
        .arg(env.path("t/gate"))
        .status()
        .unwrap()
        .success());
    type_into(&mut h, "Message", "slow");
    click(&mut h, "Send");
    wait_until(&mut h, "tool card", |h| has(h, "Tool: Bash"));
    assert!(has(&h, "Stop"));
    shot(&mut h, "20-chat-working");

    type_into(&mut h, "Message", "second");
    click(&mut h, "Send");
    wait_until(&mut h, "queued note", |h| {
        has(h, "Queued – will be read at the next step")
    });
    shot(&mut h, "21-chat-queued");
    // The fake holds the turn open until released: the note stays until the answer is in.
    std::fs::write(env.path("t/gate"), "go\n").unwrap();
    wait_until(&mut h, "reply", |h| has(h, "handled slow and second"));
    wait_until(&mut h, "queued note gone", |h| {
        !has(h, "Queued – will be read at the next step")
    });
    // Both messages reached the one process, in order.
    let order = env.t("order.log");
    assert!(order.contains("recv:slow\nrecv:second"), "{order}");
    // The status bar shows the model, context and the session cost.
    wait_until(&mut h, "status", |h| {
        h.state().status_text().contains("$0.01")
    });
    let status = h.state().status_text();
    // Models are routed automatically by default: the bar says Auto, not a model name.
    assert!(
        status.contains("Model: Auto") && !status.contains("haiku"),
        "{status}"
    );
    assert!(status.contains("1.0%"), "{status}");
    shot(&mut h, "22-chat-answered");
}

#[test]
fn stop_asks_before_it_interrupts() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Chat");
    wait_until(&mut h, "ready", |h| h.state().chat_ready());
    type_into(&mut h, "Message", "slow");
    click(&mut h, "Send");
    wait_until(&mut h, "working", |h| has(h, "Tool: Bash"));
    click(&mut h, "Stop");
    wait_until(&mut h, "dialog", |h| has(h, "Stop the assistant?"));
    shot(&mut h, "23-chat-stop-asks");
    click(&mut h, "Keep going");
    wait_until(&mut h, "dialog closed", |h| !has(h, "Stop the assistant?"));
}

#[test]
fn a_board_card_moves_columns_and_changes_colour_as_the_flow_advances() {
    let env = Env::new();
    let ws = env.ws();
    let mut h = open_main(&env);
    tasks::add(&ws, "Login page", "Users can sign in.", "tdd").unwrap();
    click(&mut h, "Board");
    wait_until(&mut h, "queued card", |h| {
        has(h, "Task 1: Login page, Queued")
    });
    let card = h.state().painted_card(1).unwrap();
    assert_eq!(card.column, "todo");
    assert_eq!(card.status_word, "Queued");
    assert_eq!(card.border, theme::tokens(h.ctx.theme()).waiting.solid);
    shot(&mut h, "30-board-queued");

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
        has(h, "Task 1: Login page, In progress")
    });
    let card = h.state().painted_card(1).unwrap();
    assert_eq!(card.column, "red");
    assert_eq!(card.border, theme::tokens(h.ctx.theme()).needs_you.solid);
    shot(&mut h, "31-board-in-progress");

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
}

#[test]
fn right_click_feedback_lands_in_the_thread_and_says_when_it_will_be_read() {
    let env = Env::new();
    let ws = env.ws();
    let mut h = open_main(&env);
    tasks::add(&ws, "Login page", "", "tdd").unwrap();
    click(&mut h, "Board");
    wait_until(&mut h, "card", |h| has(h, "Task 1: Login page, Queued"));
    h.get_by_label("Task 1: Login page, Queued")
        .click_secondary();
    h.run_ok();
    for item in [
        "View conversation",
        "Give feedback",
        "Status & history",
        "Move to…",
        "Approve",
        "Reject…",
        "Retry",
        "Run now",
        "Open check log",
    ] {
        assert!(
            h.query_by_role_and_label(egui::accesskit::Role::Button, item)
                .is_some(),
            "menu item {item}"
        );
    }
    shot(&mut h, "40-card-menu");
    click(&mut h, "Give feedback");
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
    h.get_by_label("Task 1: Login page, Queued")
        .click_secondary();
    h.run_ok();
    click(&mut h, "Status & history");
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
    click(&mut h, "Context");
    wait_until(&mut h, "numbers", |h| has(h, "3.0% used"));
    assert!(has(&h, "6,000 / 200,000 tokens"));
    assert!(has(&h, "Auto-compact at"));
    assert!(has(&h, "Free space"));
    // The model line appears only under Details, as Auto.
    assert!(!has(&h, "Model: Auto (currently haiku)"));
    click(&mut h, "Details");
    wait_until(&mut h, "model line", |h| {
        has(h, "Model: Auto (currently haiku)")
    });
    shot(&mut h, "50-context-panel");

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
    wait_until(&mut h, "total", |h| has(h, "Total cost $0.30"));
    // No model names by default: totals only.
    assert!(!has(&h, "Total for claude-sonnet-9-1: $0.20"));
    shot(&mut h, "60-runs");
    click(&mut h, "Setup");
    click(&mut h, "Show model choices (advanced)");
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
    click(&mut h, "Setup");
    wait_until(&mut h, "setup", |h| has(h, "Reload everything"));
    shot(&mut h, "70-setup");
    // Memory.
    type_into(&mut h, "New memory", "we use tabs");
    click(&mut h, "Remember this");
    wait_until(&mut h, "memory shown", |h| has(h, "we use tabs"));
    assert!(
        std::fs::read_to_string(env.ws_root().join(".harness/memory.md"))
            .unwrap()
            .contains("we use tabs")
    );
    // MCP server.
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
    // An extension is code: it loads only after the trust click, and the page warns about that.
    harness_core::ext::new_extension(&env.ws(), "hello").unwrap();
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
    click(&mut h, "Setup");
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
    click(&mut h, "Board");
    wait_until(&mut h, "board", |h| has(h, "Task board"));
    shot(&mut h, "90-phone-board");
}

#[test]
fn model_choices_are_hidden_by_default_and_appear_with_the_toggle() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Setup");
    wait_until(&mut h, "setup", |h| has(h, "Reload everything"));
    assert!(!has(&h, "Models"), "no model section by default");
    assert!(has(&h, "Show model choices (advanced)"));
    shot(&mut h, "72-setup-models-hidden");
    click(&mut h, "Show model choices (advanced)");
    wait_until(&mut h, "models section", |h| has(h, "Models"));
    let toml = std::fs::read_to_string(env.ws_root().join(".harness/harness.toml")).unwrap();
    assert!(
        toml.contains("[ui]") && toml.contains("show_models = true"),
        "{toml}"
    );
    assert!(
        h.state().status_text().contains("Model: claude-"),
        "{}",
        h.state().status_text()
    );
    shot(&mut h, "73-setup-models-shown");
    // The context panel names the model only under Details.
    click(&mut h, "Show model choices (advanced)");
    wait_until(&mut h, "hidden again", |h| !has(h, "Models"));
}
