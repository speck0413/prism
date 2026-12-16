//! End-to-end tests: the real App under egui_kittest, a fake `claude`, a temp workspace. Widgets
//! are found by their accessible names. Each step leaves a PNG in `target/egui-shots/`.

// Unix only: every test drives a shell-script fake `claude` (see `common`).
#![cfg(unix)]

mod common;
use common::*;
use egui_kittest::kittest::Queryable;

use prism_egui::theme;

/// A finished plan with no cards, so the folder counts as planned: feature and bug can be
/// chosen and start straight away.
fn planned(env: &Env) {
    let d = env.ws_root().join(".prism/plans/0-earlier");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("plan.json"),
        r#"{"id":"0-earlier","idea":"earlier","created":1,"updated":1,"messages":[],"lines":{},"finished":{"reason":"r","tickets":0,"files":[],"note":""}}"#,
    )
    .unwrap();
}

fn open_main(env: &Env) -> egui_kittest::Harness<'static, prism_egui::App> {
    env.init_workspace();
    open_prepared(env)
}

fn open_prepared(env: &Env) -> egui_kittest::Harness<'static, prism_egui::App> {
    env.sign_in();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    h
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
    // C-07: with nothing typed, the send button is Stop while Claude works, and asks the same.
    assert!(!has(&h, "Send"));
    click(&mut h, "Stop Claude");
    wait_until(&mut h, "dialog", |h| has(h, "Stop Claude?"));
    // X-05: the dialog starts on the safe answer, so Enter keeps going.
    h.run_ok();
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "dialog closed by Enter", |h| {
        !has(h, "Stop Claude?")
    });
    assert!(has(&h, "Stop Claude"), "still working");
    // With text it sends again (the message is queued).
    type_into(&mut h, "Message", "more");
    assert!(has(&h, "Send") && !has(&h, "Stop Claude"));
}

#[test]
fn a_long_answer_shows_its_text_while_it_is_written() {
    // Found by the demo video: only "Working" and the time showed until the answer was done.
    let env = Env::new();
    let mut h = open_main(&env);
    send_msg(&mut h, "stream");
    wait_until(&mut h, "the piece so far", |h| {
        h.query_by_label_contains("Half an answer").is_some()
    });
    assert!(h.state().chat_busy());
    assert!(env
        .t("argv.live.1")
        .contains("--include-partial-messages\0"));
    shot(&mut h, "22b-chat-streaming");
    std::fs::write(env.path("t/go-on"), "").unwrap();
    wait_until(&mut h, "the whole answer", |h| {
        h.query_by_label_contains("Half an answer, and the rest.")
            .is_some()
            && !h.state().chat_busy()
    });
    // The piece is gone: the answer shows once.
    assert_eq!(h.query_all_by_label_contains("Half an answer").count(), 1);
    // And the transcript keeps the whole answer, not its pieces.
    let dir = env.ws_root().join(".prism/runs/transcripts");
    let all: String = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap())
        .collect();
    assert!(
        all.contains("and the rest") && !all.contains("stream_event"),
        "{all}"
    );
}

#[test]
fn the_context_panel_shows_the_session_numbers() {
    let env = Env::new();
    let mut h = open_main(&env);
    // A finished session with a transcript: 6000 tokens in a 200000 window.
    let dir = env.ws_root().join(".prism/runs/transcripts");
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
        env.ws_root().join(".prism/runs/dispatches.jsonl"),
        dispatch_line("claude-haiku-9-1", 0.01, None).replace("s-claude-haiku-9-1", "ctx1"),
    )
    .unwrap();
    // Context use is a tab of the bottom panel: F6, the gauge in the status bar, or Ctrl+K.
    h.key_press(egui::Key::F6);
    h.run_ok();
    wait_until(&mut h, "numbers", |h| {
        h.query_by_label_contains("Space used: 6,000 of 200,000 (3%)")
            .is_some()
    });
    // One bar by default; the table and the rule are behind a closed "Details".
    assert!(!has(&h, "Free space"));
    shot_both(&mut h, "50-context-panel");
    click(&mut h, "Details");
    assert!(h.query_by_label_contains("Auto-compact at").is_some());
    assert!(has(&h, "Free space"));
    // The model by its name, and no technical source in the panel itself.
    assert!(h.query_by_label_contains("default_window").is_none());
    assert!(has(&h, "This chat (Haiku 9.1 · Claude)"));
    shot(&mut h, "50b-context-details");

    // Measure what the fixed part costs (one small call to the fake).
    std::fs::write(env.path("t/overhead"), "4000").unwrap();
    click(&mut h, "Measure what is loaded");
    wait_until(&mut h, "measured", |h| has(h, "≈2,001"));
    shot(&mut h, "51-context-measured");

    // The per-model override writes prism.toml through the core.
    click(&mut h, "Change auto-compact");
    click(&mut h, "100,000");
    let toml = std::fs::read_to_string(env.ws_root().join(".prism/prism.toml")).unwrap();
    assert!(
        toml.contains("[compaction.claude-haiku-9-1]") && toml.contains("window = 100000"),
        "{toml}"
    );
}

#[test]
fn runs_lists_dispatches_and_totals() {
    let env = Env::new();
    let mut h = open_main(&env);
    std::fs::create_dir_all(env.ws_root().join(".prism/runs")).unwrap();
    std::fs::write(
        env.ws_root().join(".prism/runs/dispatches.jsonl"),
        format!(
            "{}{}",
            dispatch_line("claude-haiku-9-1", 0.10, None),
            dispatch_line("claude-sonnet-9-1", 0.20, None)
        ),
    )
    .unwrap();
    click(&mut h, "Runs");
    wait_until(&mut h, "total", |h| has(h, "Total $0.30 · 2 calls"));
    // Models show by default: totals by model too.
    wait_until(&mut h, "totals by model", |h| {
        has(h, "Total for Sonnet 9.1 · Claude: $0.20")
    });
    shot_both(&mut h, "60-runs");
    click(&mut h, "Settings");
    click(&mut h, "Options section");
    click(&mut h, "Show model details");
    click(&mut h, "Home");
    click(&mut h, "Runs");
    wait_until(&mut h, "totals only", |h| {
        !has(h, "Total for Sonnet 9.1 · Claude: $0.20")
    });
    shot(&mut h, "61-runs-without-models");
}

#[test]
fn an_open_runs_page_updates_when_the_answer_lands_after_its_charge() {
    use prism_core::detached::{self, EventLog, State, Status};
    use prism_core::stream::{Done, Event, Usage};

    let env = Env::new();
    env.init_workspace();
    let ws = env.ws();
    let (id, paths) = detached::create(&ws).unwrap();
    let mut state = State::new(&id, "m");
    state.status = Status::Stopped;
    paths.write_state(&state).unwrap();
    let mut log = EventLog::open(&paths);
    let turn = Event::Turn {
        topic: "t1".into(),
        n: 0,
        cid: None,
    };
    let answer = |session: &str, failed| {
        Event::Done(Done {
            session_id: session.into(),
            is_error: failed,
            duration_ms: 1500,
            usage: Usage {
                input_tokens: 100,
                output_tokens: 50,
                ..Default::default()
            },
            ..Default::default()
        })
    };
    log.append(&turn).unwrap();
    log.append(&answer("s-a", true)).unwrap();
    log.append(&Event::Rewound {
        topic: "t1".into(),
        n: 0,
    })
    .unwrap();
    log.append(&turn).unwrap();
    let first = dispatch_line("a", 0.1, None).replace(r#""is_error":false"#, r#""is_error":true"#);
    let second = dispatch_line("b", 0.2, None);
    std::fs::write(ws.dispatches_path(), first + &second).unwrap();
    let mut h = open_prepared(&env);
    click(&mut h, "Runs");
    wait_until(&mut h, "both calls", |h| {
        has(h, "Total $0.30 · 2 calls · 1 failed")
    });
    assert!(rect_of(&h, "Failed").top() < rect_of(&h, "Done").top());

    // The engine records the charge first. Only the holder can say it
    // answered the earlier question, and it can be in another process.
    log.append(&answer("s-b", false)).unwrap();
    assert_eq!(prism_core::stats::history(&ws, None).unwrap().failed(), 0);
    wait_until(&mut h, "the answer resolved the earlier try", |h| {
        has(h, "Total $0.30 · 2 calls")
            && h.query_by_label_contains("1 earlier try failed").is_some()
    });
}

#[test]
fn a_chat_answer_on_runs_names_its_topic() {
    // Found by the demo video: chat answers showed "–" in the Task column.
    let env = Env::new();
    let mut h = open_main(&env);
    send_msg(&mut h, "plan the shed roof");
    wait_until(&mut h, "answered", |h| {
        h.query_by_label_contains("echo plan the shed roof")
            .is_some()
            && !h.state().chat_busy()
    });
    click(&mut h, "Runs");
    wait_until(&mut h, "the row", |h| has(h, "Chat answer"));
    assert!(
        has(&h, "plan the shed roof"),
        "the topic's name as the task"
    );
    assert!(!has(&h, "–"));
    shot(&mut h, "60b-runs-chat-row");
}

#[test]
fn a_click_on_the_words_of_a_run_row_opens_its_details() {
    // Found by the demo video: the row's text took the click (selectable labels), so only a
    // click on the row's empty parts opened it. This clicks on the words themselves.
    let env = Env::new();
    let mut h = open_main(&env);
    std::fs::create_dir_all(env.ws_root().join(".prism/runs")).unwrap();
    std::fs::write(
        env.ws_root().join(".prism/runs/dispatches.jsonl"),
        dispatch_line("claude-haiku-9-1", 0.10, None),
    )
    .unwrap();
    click(&mut h, "Runs");
    wait_until(&mut h, "row", |h| has(h, "Chat answer"));
    assert!(!has(&h, "It answered without using a tool."));
    h.get_by_label("Chat answer").click();
    h.run_ok();
    wait_until(&mut h, "details", |h| {
        has(h, "It answered without using a tool.")
    });
}

#[test]
fn setup_adds_and_removes_things_and_extensions_need_a_trust_click() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Settings");
    wait_until(&mut h, "settings", |h| has(h, "Reload everything"));
    shot_both(&mut h, "70-setup");
    // Memory.
    click(&mut h, "Rules we keep section");
    type_into(&mut h, "New rule", "we use tabs");
    click(&mut h, "Keep this rule");
    wait_until(&mut h, "memory shown", |h| has(h, "we use tabs"));
    assert!(
        std::fs::read_to_string(env.ws_root().join(".prism/memory.md"))
            .unwrap()
            .contains("we use tabs")
    );
    // MCP server.
    click(&mut h, "MCP servers section");
    type_into(&mut h, "Name", "files");
    type_into(&mut h, "Command or web address", "npx -y some-server");
    click(&mut h, "Add tool");
    wait_until(&mut h, "mcp listed", |h| has(h, "Remove tool files"));
    // S-05: the confirmation names what was added.
    assert!(has(&h, "Tool files added"));
    assert!(
        std::fs::read_to_string(env.ws_root().join(".prism/mcp.json"))
            .unwrap()
            .contains("some-server")
    );
    click(&mut h, "Remove tool files");
    wait_until(&mut h, "mcp gone", |h| !has(h, "Remove tool files"));
    click(&mut h, "Extensions section");
    // An extension is code: it loads only after the trust click, and the page warns about that.
    let file = prism_core::ext::new_extension(&env.ws(), "hello").unwrap();
    let code = std::fs::read_to_string(file).unwrap();
    click(&mut h, "Reload everything");
    // The list updates first. Reload then reports that it skipped the
    // untrusted code. That banner moves the button under the pointer.
    wait_until(&mut h, "the untrusted extension was skipped", |h| {
        h.query_by_label_contains("Some settings couldn't be reloaded")
            .is_some()
            && h.query_by_label_contains("runs with your rights").is_some()
            && has(h, "Not trusted yet")
    });
    assert!(!prism_core::trust::is_trusted(&env.ws(), "hello.js", &code));
    click(&mut h, "Dismiss");
    click(&mut h, "Trust extensions");
    wait_until(&mut h, "trusted", |h| has(h, "Extensions are trusted"));
    assert!(prism_core::trust::is_trusted(&env.ws(), "hello.js", &code));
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
fn model_choices_are_hidden_by_default_and_appear_with_the_toggle() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Settings");
    click(&mut h, "Options section");
    wait_until(&mut h, "settings", |h| has(h, "Reload everything"));
    wait_until(&mut h, "models section by default", |h| {
        has(h, "Model versions section")
    });
    assert!(has(&h, "Show model details"));
    assert!(
        h.state().status_text().contains("Model: Auto · Default"),
        "{}",
        h.state().status_text()
    );
    shot(&mut h, "73-setup-models-shown");
    click(&mut h, "Show model details");
    wait_until(&mut h, "hidden", |h| !has(h, "Model versions section"));
    let toml = std::fs::read_to_string(env.ws_root().join(".prism/prism.toml")).unwrap();
    assert!(
        toml.contains("[ui]") && toml.contains("show_models = false"),
        "{toml}"
    );
    shot(&mut h, "72-setup-models-hidden");
    click(&mut h, "Show model details");
    wait_until(&mut h, "shown again", |h| has(h, "Model versions section"));
}

#[test]
fn the_safety_group_toggles_the_sandbox_and_the_status_bar_warns() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Settings");
    click(&mut h, "Options section");
    wait_until(&mut h, "settings", |h| {
        has(h, "Sandbox commands (recommended)")
    });
    click(&mut h, "Sandbox commands (recommended)");
    // S-02: turning it off asks first.
    wait_until(&mut h, "confirm", |h| has(h, "Turn the sandbox off?"));
    click(&mut h, "Turn off");
    wait_until(&mut h, "chip", |h| {
        h.state().status_text().contains("No sandbox")
    });
    let toml = std::fs::read_to_string(env.ws_root().join(".prism/prism.toml")).unwrap();
    assert!(
        toml.contains("[sandbox]") && toml.contains("enabled = false"),
        "{toml}"
    );
    // R5: Prism's own settings write raises no "changed outside Prism" notice.
    for _ in 0..16 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        h.run_ok();
    }
    assert_eq!(
        h.state().reload_hint(),
        None,
        "own settings change was reported as outside"
    );
    // A hand edit of prism.toml still does.
    let cfg = env.ws_root().join(".prism/prism.toml");
    std::fs::write(&cfg, toml + "\n# edited by hand\n").unwrap();
    wait_until(&mut h, "outside change", |h| {
        h.state().reload_hint().is_some()
    });
    assert!(h
        .state()
        .reload_hint()
        .unwrap()
        .contains(&"config".to_string()));
    // S-01: the helpers Prism needs cannot be removed from the window.
    click(&mut h, "Subagents section");
    wait_until(&mut h, "helpers", |h| {
        h.query_all_by_label_contains("Built in").next().is_some()
    });
    assert!(!has(&h, "Remove subagent run"));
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
    wait_until(&mut h, "settings", |h| has(h, "Rules we keep section"));
    type_into(&mut h, "Search settings", "mcp");
    wait_until(&mut h, "filtered", |h| !has(h, "Rules we keep section"));
    assert!(has(&h, "MCP servers section"));
    shot(&mut h, "74-setup-search");
    type_into(&mut h, "Search settings", "zzzz");
    wait_until(&mut h, "none", |h| has(h, "No setting matches."));
}

// ---------------------------------------------------------------- modes

#[test]
fn an_unreachable_remote_is_a_needs_you_card_with_a_reconnect_badge() {
    let env = Env::new();
    env.sign_in();
    let reg = prism_core::registry::Registry::at(&env.path("state"));
    reg.touch_at(
        &prism_core::registry::Entry::remote("buildbox", "~/shop"),
        1000,
    )
    .unwrap();
    let mut h = env.prism(env.config(false));
    wait_until(&mut h, "the remote card", |h| {
        h.state().dashboard_cards().len() == 1
    });
    let cards = h.state().dashboard_cards();
    assert_eq!(cards[0].1, "Needs you", "{cards:?}");
    shot_both(&mut h, "05-dashboard-remote");
}

#[test]
fn a_project_whose_folder_is_gone_says_so_and_remove_takes_it_off_the_list() {
    let env = Env::new();
    env.sign_in();
    let reg = prism_core::registry::Registry::at(&env.path("state"));
    reg.touch_at(
        &prism_core::registry::Entry::local(env.path("deleted-project").display().to_string()),
        1000,
    )
    .unwrap();
    let mut h = env.prism(env.config(false));
    wait_until(&mut h, "the card", |h| {
        h.state().dashboard_cards().len() == 1
    });
    let cards = h.state().dashboard_cards();
    assert_eq!(cards[0].1, "Folder not found", "{cards:?}");
    // Not counted as Idle; it has its own chip.
    assert!(has(&h, "Filter Idle"));
    assert!(has(&h, "Filter Not found"));
    shot(&mut h, "06-dashboard-folder-not-found");
    click(&mut h, "Remove deleted-project from the list");
    wait_until(&mut h, "gone", |h| h.state().dashboard_cards().is_empty());
    assert!(reg.list().is_empty());
}

/// HS-32: each project's card shows its state colour and word, what it is doing or waiting on,
/// the model its chat last ran on and how far its build has got.
#[test]
fn dashboard_cards_show_state_model_and_progress_for_running_and_needs_you_chats() {
    let env = Env::new();
    env.sign_in();
    let reg = prism_core::registry::Registry::at(&env.path("state"));
    // One project is running: a live run holds its lock, its chat last ran on Haiku, and two of
    // its three cards are built.
    let running = env.path("shop-running");
    prism_core::init::init(&running).unwrap();
    let rws = prism_core::workspace::Workspace::at(&running);
    std::fs::create_dir_all(running.join(".prism/runs")).unwrap();
    std::fs::write(
        running.join(".prism/runs/dispatches.jsonl"),
        dispatch_line("claude-haiku-4-5", 0.01, None),
    )
    .unwrap();
    let ticket = |id: &str| prism_core::plan::Ticket {
        id: id.into(),
        title: format!("Card {id}"),
        ..Default::default()
    };
    let mut plan = prism_core::plan::Plan {
        id: "1-shop".into(),
        idea: "shop".into(),
        created: 1,
        updated: 1,
        ..Default::default()
    };
    plan.tickets = vec![ticket("T1"), ticket("T2"), ticket("T3")];
    plan.mark_done("T1");
    plan.mark_done("T2");
    plan.save(&rws).unwrap();
    prism_core::runstate::RunState {
        state: "run".into(),
        request: "price the basket".into(),
        ..Default::default()
    }
    .save(&rws);
    let _lock = prism_core::runstate::RunLock::take(&rws).unwrap();
    // The other waits for the person.
    let waiting = env.path("shop-waiting");
    prism_core::init::init(&waiting).unwrap();
    let wws = prism_core::workspace::Workspace::at(&waiting);
    prism_core::runstate::RunState {
        state: "run".into(),
        needs_you: Some(prism_core::runstate::Recommendation {
            why: "The agent gave up: need the discount rates.".into(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .save(&wws);
    reg.touch_at(
        &prism_core::registry::Entry::local(running.display().to_string()),
        1000,
    )
    .unwrap();
    reg.touch_at(
        &prism_core::registry::Entry::local(waiting.display().to_string()),
        2000,
    )
    .unwrap();
    let mut h = env.prism(env.config(false));
    wait_until(&mut h, "both cards", |h| {
        h.state().dashboard_cards().len() == 2 && !h.state().dashboard_facts().is_empty()
    });
    let cards = h.state().dashboard_cards();
    // Needs you sorts first, then running.
    assert_eq!(cards[0], ("shop-waiting".into(), "Needs you".into()));
    assert_eq!(cards[1], ("shop-running".into(), "Running".into()));
    let facts = h.state().dashboard_facts();
    let running_facts = facts.iter().find(|f| f.0 == "shop-running").unwrap();
    assert_eq!(running_facts.1.as_deref(), Some("Haiku 4.5"), "{facts:?}");
    assert_eq!(running_facts.2, Some((2, 3)), "{facts:?}");
    assert!(h
        .query_by_label_contains("shop-running, Running, Model Haiku 4.5, Cards 2 of 3 done")
        .is_some());
    assert!(h
        .query_by_label_contains("shop-waiting, Needs you, Run stopped")
        .is_some());
    shot_both(&mut h, "08-dashboard-chat-cards");
}

/// At a narrow window the filter chips wrap onto a second line; none of them is drawn under the
/// "Connect to a computer…" button, and "Not found N" is whole and on screen.
#[test]
fn the_dashboard_filter_row_never_runs_under_the_connect_button() {
    for width in [900.0_f32, 1100.0] {
        let env = Env::new();
        env.sign_in();
        let reg = prism_core::registry::Registry::at(&env.path("state"));
        for (i, n) in ["gone-a", "gone-b", "gone-c"].iter().enumerate() {
            reg.touch_at(
                &prism_core::registry::Entry::local(env.path(n).display().to_string()),
                1000 + i as u64,
            )
            .unwrap();
        }
        reg.touch_at(
            &prism_core::registry::Entry::remote("buildbox", "~/shop"),
            2000,
        )
        .unwrap();
        let mut h = env.sized(env.config(false), (width, 800.0));
        wait_until(&mut h, "the cards", |h| {
            h.state().dashboard_cards().len() == 4
        });
        h.run_ok();
        h.run_ok();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 800.0));
        let connect = rect_of(&h, "Connect to a computer…");
        assert!(screen.contains_rect(connect), "{width}: {connect:?}");
        let mut chips = vec![];
        for f in [
            "Filter All",
            "Filter Needs you",
            "Filter Failed",
            "Filter Running",
            "Filter Idle",
            "Filter Not found",
        ] {
            let r = rect_of(&h, f);
            assert!(
                !r.intersects(connect),
                "{width}: {f} {r:?} runs under Connect {connect:?}"
            );
            assert!(screen.contains_rect(r), "{width}: {f} {r:?} is cut off");
            chips.push((f, r));
        }
        for (i, (a, ra)) in chips.iter().enumerate() {
            for (b, rb) in &chips[i + 1..] {
                assert!(!ra.intersects(*rb), "{width}: {a} overlaps {b}");
            }
        }
        // The count is in the chip's own name, so the whole "Not found 3" text is there.
        assert!(has(&h, "Filter Not found"));
        shot_both(&mut h, &format!("07-dashboard-filter-row-{}", width as u32));
    }
}

// ---------------------------------------------------------------- chat modes

fn wait_for_mode(h: &mut egui_kittest::Harness<'static, prism_egui::App>, mode: &str) {
    use egui_kittest::kittest::NodeT;
    wait_until(h, mode, |h| {
        h.query_all_by_label(mode)
            .any(|n| n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True))
    });
    assert!(h
        .query_by_label_contains(&format!("{mode} mode:"))
        .is_none());
}

fn prepare_edit(env: &Env, h: &mut egui_kittest::Harness<'static, prism_egui::App>) {
    let root = env.ws_root();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&root)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(root.join(".git/info/exclude"), ".prism/\n").unwrap();
    std::fs::write(root.join("a.txt"), "before\n").unwrap();
    git(&["add", "a.txt"]);
    git(&["commit", "-q", "-m", "one"]);
    std::fs::write(env.path("t/run.edit"), "echo after > a.txt\n").unwrap();
    click(h, "Code");
    wait_for_mode(h, "Code");
}

#[test]
fn size_limit_keeps_undo_for_the_partial_edit() {
    let env = Env::new();
    let mut h = open_main(&env);
    prepare_edit(&env, &mut h);
    std::fs::write(env.path("t/tokens"), "100001").unwrap();
    send_msg(&mut h, "edit");
    wait_until(&mut h, "guard", |h| has(h, "Stop here"));
    assert!(has(&h, "Undo this turn"));
    shot(&mut h, "60-chat-size-limit");
    click(&mut h, "Stop here");
    wait_until(&mut h, "dismissed", |h| !has(h, "Stop here"));
    assert_eq!(
        std::fs::read(env.ws_root().join("a.txt")).unwrap(),
        b"after\n"
    );
    click(&mut h, "Undo this turn");
    wait_until(&mut h, "undone", |h| !has(h, "Undo this turn"));
    assert_eq!(
        std::fs::read(env.ws_root().join("a.txt")).unwrap(),
        b"before\n"
    );
}

#[test]
fn code_mode_folds_the_turn_into_a_row_and_undo_puts_the_file_back() {
    let env = Env::new();
    let root = env.ws_root();
    let mut h = open_main(&env);
    prepare_edit(&env, &mut h);
    send_msg(&mut h, "edit");
    wait_until(&mut h, "the turn's row", |h| {
        has(h, "Undo this turn") && !h.state().chat_busy()
    });
    assert!(has(&h, "Edited 1 file"), "two edits to one file count once");
    assert!(h.query_by_label_contains("edited it").is_some());
    assert_eq!(
        std::fs::read_to_string(root.join("a.txt")).unwrap(),
        "after\n"
    );
    // The Code turn ran on the run role's tools.
    assert!(
        env.t("argv.live.1").contains("Edit"),
        "{}",
        env.t("argv.live.1")
    );
    shot(&mut h, "60-chat-code-turn-row");
    assert!(!has(&h, "+after"));
    std::fs::write(root.join("a.txt"), "editor save\n").unwrap();
    click(&mut h, "Show changes");
    wait_until(&mut h, "the saved diff", |h| {
        has(h, "-before") && has(h, "+after") && has(h, "a.txt  +1  −1")
    });
    assert!(!has(&h, "+editor save"));
    assert!(!has(&h, "@@ -1 +1 @@"));
    shot_both(&mut h, "60-chat-code-turn-diff");
    click(&mut h, "Undo this turn");
    wait_until(&mut h, "holder refuses to overwrite the save", |h| {
        h.query_by_label_contains("a.txt changed after this turn")
            .is_some()
    });
    assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"editor save\n");
    std::fs::write(root.join("a.txt"), "after\n").unwrap();
    click(&mut h, "Hide changes");
    assert!(!has(&h, "+after"));
    click(&mut h, "…");
    assert!(has(&h, "Review changes"));
    h.key_press(egui::Key::Escape);
    h.run_ok();
    click_secondary(&mut h, "Edited 1 file");
    click(&mut h, "Review changes");
    wait_until(&mut h, "diff from menu", |h| has(h, "+after"));
    click(&mut h, "Undo this turn");
    wait_until(&mut h, "undone", |h| {
        h.query_by_label_contains("Undone: 1 file(s)").is_some()
    });
    assert!(!has(&h, "Undo this turn"));
    assert_eq!(
        std::fs::read_to_string(root.join("a.txt")).unwrap(),
        "before\n"
    );
    // Thinking shows, and folds into the turn's row when it is done.
    send_msg(&mut h, "think");
    // Wait for the turn's end too: the row is rebuilt when the turn folds.
    wait_until(&mut h, "thought", |h| {
        has(h, "Thought")
            && h.query_by_label_contains("thought it over").is_some()
            && !h.state().chat_busy()
    });
    assert!(h
        .query_by_label_contains("Weighing the two options.")
        .is_none());
    // The turn's row opens, then the thinking inside it.
    click(&mut h, "Thought");
    wait_until(&mut h, "row opened", |h| {
        h.query_all_by_label("Thought").count() == 2
    });
    h.query_all_by_label("Thought").last().unwrap().click();
    h.run_ok();
    wait_until(&mut h, "opened", |h| {
        h.query_by_label_contains("Weighing the two options.")
            .is_some()
    });
    // /ask goes back; the mode is kept for the chat.
    send_msg(&mut h, "/ask");
    wait_for_mode(&mut h, "Ask");
    assert!(
        std::fs::read_to_string(root.join(".prism/runs/chat-mode.json"))
            .unwrap()
            .contains("\"mode\": \"ask\"")
    );
}

#[test]
fn plan_mode_starts_the_interview_and_shows_the_numbered_draft() {
    let env = Env::new();
    let mut h = open_main(&env);
    send_msg(&mut h, "/plan");
    wait_for_mode(&mut h, "Plan");
    let next = env.t("n").trim().parse::<u32>().unwrap_or(0) + 1;
    std::fs::write(
        env.path(&format!("t/reply.{next}")),
        "Stage: drafts\\n## Area 1 of 1: Tags\\n[1] A tag is written #word.\\n[2] Tags list in the sidebar. (assumed)",
    )
    .unwrap();
    send_msg(&mut h, "tags for notes");
    wait_until(&mut h, "the draft", |h| {
        h.query_by_label_contains("A tag is written #word.")
            .is_some()
            && !h.state().chat_busy()
    });
    assert!(h
        .query_by_label_contains("Answer lines by number")
        .is_some());
    let plans = env.ws_root().join(".prism/plans");
    assert!(std::fs::read_dir(&plans)
        .unwrap()
        .flatten()
        .any(|e| e.path().join("plan.json").exists()));
    shot(&mut h, "61-chat-plan-draft");
}

// ---------------------------------------------------------------- the workflow setting

fn send_msg(h: &mut egui_kittest::Harness<'static, prism_egui::App>, text: &str) {
    type_into(h, "Message", text);
    click(h, "Send");
}

/// A big chat about TVs, then a message on another subject: the topic card waits.
fn card_env() -> (Env, egui_kittest::Harness<'static, prism_egui::App>) {
    let env = Env::new();
    let mut h = open_main(&env);
    std::fs::write(env.path("t/tokens"), "50000").unwrap();
    send_msg(&mut h, "let us research TVs");
    wait_until(&mut h, "reply", |h| {
        h.query_by_label_contains("echo let us research TVs")
            .is_some()
    });
    wait_until(&mut h, "selector", |h| has(h, "Topic selector"));
    wait_until(&mut h, "the first turn's end", |h| !h.state().chat_busy());
    send_msg(&mut h, "which audio mixer works with surround sound");
    wait_until(&mut h, "card", |h| {
        h.query_by_label_contains("This looks like a different subject from")
            .is_some()
    });
    (env, h)
}

#[test]
fn auto_asks_before_it_switches_the_model_and_keep_stays() {
    let env = Env::new();
    env.init_workspace();
    env.router_on();
    // One step up is enough for a card mid-chat (the default waits for two).
    let cfg = env.ws_root().join(".prism/prism.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, text.replacen("\njump = 2", "\njump = 1", 1)).unwrap();
    env.sign_in();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    // Small: the chat starts on the small size without asking.
    send_msg(&mut h, "hi");
    wait_until(&mut h, "reply", |h| {
        h.query_by_label_contains("echo hi").is_some()
    });
    wait_until(&mut h, "the first turn's end", |h| !h.state().chat_busy());
    assert!(env.t("route.1").contains("hi"));
    // Medium, with a conversation carried: a Needs-you card asks first; nothing is sent yet.
    std::fs::write(env.path("t/size"), "MEDIUM").unwrap();
    send_msg(&mut h, "design the schema");
    wait_until(&mut h, "switch card", |h| {
        h.query_by_label_contains("Sonnet 9.1 is the ideal model")
            .is_some()
    });
    assert_eq!(env.t("starts").trim(), "1");
    shot(&mut h, "47-chat-auto-switch-card");
    click(&mut h, "Switch");
    wait_until(&mut h, "second session", |_h| env.t("starts").trim() == "2");
    wait_until(&mut h, "reply", |h| {
        h.query_by_label_contains("echo design the schema")
            .is_some()
    });
    let argv = env.t("argv.live.2");
    assert!(
        argv.contains("--model\0claude-sonnet-9-1") || argv.contains("--model\0sonnet"),
        "{argv:?}"
    );
    assert!(argv.contains("--resume"), "{argv:?}");
    assert!(h.query_by_label_contains("Now on Sonnet 9.1").is_some());
    wait_until(&mut h, "turn end", |h| !h.state().chat_busy());
    // Small mid-chat: a step down waits for a free point; no card, no restart.
    std::fs::write(env.path("t/size"), "SMALL").unwrap();
    send_msg(&mut h, "thanks");
    wait_until(&mut h, "stayed", |h| {
        h.query_by_label_contains("echo thanks").is_some()
    });
    assert_eq!(env.t("starts").trim(), "2", "no restart");
    assert!(h
        .query_by_label_contains("Haiku 9.1 is the ideal model")
        .is_none());
}

#[test]
fn the_topic_card_starts_a_named_topic_and_brings_the_ticked_ones() {
    let (env, mut h) = card_env();
    assert!(h
        .query_by_label_contains("1. Keep it in \"let us research TVs\"")
        .is_some());
    assert!(h.query_by_label_contains("2. Start a new topic:").is_some());
    shot(&mut h, "31-chat-topic-card");
    // A name of one's own; the related topic is ticked already.
    click(&mut h, "New topic name");
    h.key_press(egui::Key::End);
    h.run_ok();
    type_into_focused(&mut h, " gear");
    click(&mut h, "Go on");
    wait_until(&mut h, "second session", |_h| env.t("starts").trim() == "2");
    wait_until(&mut h, "reply", |h| {
        h.query_by_label_contains("Brought along from earlier topics")
            .is_some()
    });
    assert!(h
        .query_by_label_contains("New topic \"which audio mixer works with surround gear\"")
        .is_some());
}

#[test]
fn enter_on_the_topic_card_keeps_the_message_and_esc_does_too() {
    let (env, mut h) = card_env();
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "kept", |h| {
        h.query_by_label_contains("echo which audio mixer")
            .is_some()
    });
    assert_eq!(env.t("starts").trim(), "1", "same session");
    assert!(!has(&h, "Topic card"));
}

#[test]
fn a_new_message_while_the_card_waits_keeps_the_first_in_this_topic() {
    let (env, mut h) = card_env();
    send_msg(&mut h, "and a soundbar");
    wait_until(&mut h, "both sent", |_h| {
        let log = env.t("order.log");
        log.contains("recv:which audio mixer") && log.contains("and a soundbar")
    });
    assert_eq!(env.t("starts").trim(), "1");
}

#[test]
fn the_topic_card_moves_a_message_to_the_topic_it_matches() {
    let (env, mut h) = card_env();
    // Keyboard: 2 is the new topic, Enter goes on.
    h.key_press(egui::Key::Num2);
    h.run_ok();
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "second session", |_h| env.t("starts").trim() == "2");
    wait_until(&mut h, "its turn's end", |h| {
        h.query_by_label_contains("Topics of this chat").is_some() && !h.state().chat_busy()
    });
    send_msg(&mut h, "I bought TV X");
    wait_until(&mut h, "move card", |h| {
        h.query_by_label_contains("This looks like your earlier topic \"let us research TVs\"")
            .is_some()
    });
    assert!(h
        .query_by_label_contains("2. Move it to \"let us research TVs\"")
        .is_some());
    shot(&mut h, "32-chat-topic-card-move");
    // Moving is the suggestion: Enter takes it.
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "third start resumes the first", |_h| {
        env.t("starts").trim() == "3" && env.t("argv.live.3").contains("--resume\0live-1")
    });
}

#[test]
fn a_stopped_run_is_a_needs_you_card_with_its_options_on_runs() {
    // B-05/B-10: a run that waits for the person can be answered in the window.
    let env = Env::new();
    let mut h = open_main(&env);
    let ws = prism_core::workspace::Workspace::at(env.ws_root());
    prism_core::runstate::RunState {
        state: "run".into(),
        request: "price the basket".into(),
        needs_you: Some(prism_core::runstate::Recommendation {
            why: "The agent gave up: need the discount rates.".into(),
            options: [("add-fact", "Add the missing fact"), ("stop", "Stop here")]
                .iter()
                .map(|(id, title)| prism_core::runstate::EscalateOption {
                    id: id.to_string(),
                    title: title.to_string(),
                    needs_text: *id == "add-fact",
                    ..Default::default()
                })
                .collect(),
            default: "add-fact".into(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .save(&ws);
    click(&mut h, "Runs");
    wait_until(&mut h, "card", |h| {
        has(h, "The agent gave up: need the discount rates.")
    });
    assert!(has(&h, "Needs you"));
    // N-03: the badge names what to do, the card names the run, and no empty state under it.
    assert!(has(&h, "Choose next step") && has(&h, "Task: price the basket"));
    assert!(!has(&h, "Nothing has run yet"));
    shot(&mut h, "62-runs-needs-you");
    click(&mut h, "Add the missing fact (suggested)");
    wait_until(&mut h, "fact field", |h| {
        has(h, "The fact the agent was missing")
    });
    click(&mut h, "Cancel");
    // On the Dashboard the badge says what happened and the button what to do (the demo video
    // showed "Choose next step" twice on one card).
    click(&mut h, "Dashboard");
    wait_until(&mut h, "the card's badge", |h| {
        h.query_by_label_contains(", Needs you, Run stopped")
            .is_some()
    });
    click(&mut h, "Runs");
    click(&mut h, "Stop here");
    wait_until(&mut h, "stopped", |h| {
        !has(h, "The agent gave up: need the discount rates.")
    });
    assert!(prism_core::run::pending(&ws).is_none());
}

#[test]
fn remember_saves_on_enter_and_is_not_a_change_made_outside() {
    // B-06: Enter in the Remember dialog saves. B-07: the app's own save shows no
    // "changed outside Prism" banner; a real outside change still does.
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Remember…");
    wait_until(&mut h, "dialog", |h| has(h, "Remember something"));
    type_into(&mut h, "What to remember", "we use tabs");
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "saved", |h| !has(h, "Remember something"));
    let mem = std::fs::read_to_string(env.ws_root().join(".prism/memory.md")).unwrap_or_default();
    assert!(mem.contains("we use tabs"), "{mem}");
    let cfg = env.ws_root().join(".prism/prism.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, text + "\n").unwrap();
    wait_until(&mut h, "outside change", |h| {
        h.state().reload_hint().is_some()
    });
    let items = h.state().reload_hint().unwrap();
    assert!(!items.contains(&"memory".to_string()), "{items:?}");
}

#[test]
fn without_a_folder_dialog_the_path_can_be_typed() {
    // B-02: with no desktop portal the folder dialog returns at once with nothing; the app
    // says so in plain words and asks for the path.
    let env = Env::new();
    env.init_workspace();
    env.sign_in();
    let mut h = env.prism(env.config(false));
    wait_until(&mut h, "welcome", |h| has(h, "Open a project"));
    click(&mut h, "Open project…");
    wait_until(&mut h, "path box", |h| {
        has(
            h,
            "I could not open the folder picker. Type the folder's path instead.",
        )
    });
    shot(&mut h, "06-type-folder-path");
    type_into(&mut h, "Folder path", &env.ws_root().display().to_string());
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "opened", |h| h.state().workspace_title().is_some());
}

#[test]
fn the_models_page_opens_after_model_choices_are_turned_on() {
    // B-08: in the take, clicking Models after the toggle left Options showing.
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Settings");
    click(&mut h, "Options section");
    wait_until(&mut h, "models section", |h| {
        has(h, "Model versions section")
    });
    click(&mut h, "Model versions section");
    let on_models = |h: &egui_kittest::Harness<'static, prism_egui::App>| {
        h.query_by_label_contains("Default model:").is_some()
    };
    wait_until(&mut h, "models page", on_models);
    // The app's own prism.toml write reaches the watcher later: the page stays.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < end {
        h.run_ok();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(on_models(&h), "the Models page stays open");
    assert!(
        h.state().reload_hint().is_none(),
        "the app's own setting is not a change made outside: {:?}",
        h.state().reload_hint()
    );
}

#[test]
fn other_topic_on_the_card_sends_the_message_to_any_topic() {
    let (env, mut h) = card_env();
    std::fs::write(env.path("t/hold.2"), "").unwrap();
    h.key_press(egui::Key::Num2);
    h.run_ok();
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "second session", |_h| env.t("starts").trim() == "2");
    // Starting a process and saving the answer are separate events. Switching
    // topics between them would close the session we want to resume below.
    let mixer = prism_core::topics::Index::all(&env.ws()).pop().unwrap();
    assert!(mixer.current().session.is_empty());
    std::fs::remove_file(env.path("t/hold.2")).unwrap();
    let saved = |session: &str| {
        prism_core::topics::Index::load(&env.ws(), &mixer.chat)
            .is_some_and(|i| i.current().session == session)
    };
    wait_until(&mut h, "the mixer answer was saved", |h| {
        saved("live-2") && !h.state().chat_busy()
    });
    send_msg(&mut h, "/new-topic cooking");
    wait_until(&mut h, "cooking topic", |h| {
        h.query_by_label_contains("New topic \"cooking\"").is_some()
    });
    send_msg(&mut h, "pasta recipe");
    wait_until(&mut h, "the recipe was saved", |h| {
        saved("live-3") && !h.state().chat_busy()
    });
    send_msg(&mut h, "I bought TV X");
    wait_until(&mut h, "move card", |h| has(h, "Other topic"));
    click(&mut h, "Other topic");
    click(&mut h, "Pick topic which audio mixer works with surround");
    shot(&mut h, "33-chat-topic-card-other");
    click(&mut h, "Go on");
    wait_until(&mut h, "resumes the mixer topic", |h| {
        saved("live-4") && !h.state().chat_busy()
    });
    assert_eq!(env.t("starts").trim(), "4");
    assert!(env.t("argv.live.4").contains("--resume\0live-2"));
}

#[test]
fn a_run_starts_from_the_run_box_and_says_how_it_ended() {
    let env = Env::new();
    env.init_workspace();
    // The fake project's check must run on hosts without a working sandbox.
    // The refusal and its red card have their own run-box test.
    let path = env.ws().config_path();
    let cfg = std::fs::read_to_string(&path).unwrap();
    let test_cfg = cfg.replace("fail_if_unavailable = true", "fail_if_unavailable = false");
    assert_ne!(test_cfg, cfg);
    std::fs::write(path, test_cfg).unwrap();
    let mut h = open_prepared(&env);
    click(&mut h, "Runs");
    wait_until(&mut h, "run box", |h| has(h, "Start a run"));
    // The agent's call makes the check pass, once the test lets it go on.
    std::fs::write(
        env.path("t/hook.1"),
        "while [ ! -f \"$PRISM_TEST_DIR/go\" ]; do sleep 0.05; done; touch built",
    )
    .unwrap();
    type_into(&mut h, "Check command for this run", "test -f built");
    type_into(&mut h, "What the run should do", "make it build");
    shot(&mut h, "63-run-box");
    h.key_press(egui::Key::Enter);
    h.run_ok();
    // Found by the demo video: the status row said Idle while the run worked.
    wait_until(&mut h, "status row says working", |h| {
        has(h, "Working") && has(h, "A run is working")
    });
    std::fs::write(env.path("t/go"), "").unwrap();
    wait_until(&mut h, "done", |h| {
        h.query_by_label_contains("Done: the check passed.")
            .is_some()
    });
    assert!(has(&h, "Idle"));
    // The box is empty again, so Start can't run the same request by accident.
    let request = h
        .query_by_label("What the run should do")
        .and_then(|n| n.value())
        .unwrap_or_default();
    assert_eq!(request, "");
    shot(&mut h, "64-run-box-done");
    assert!(
        env.t("prompt.1").contains("make it build"),
        "{}",
        env.t("prompt.1")
    );
}

#[test]
fn check_setup_lists_problems_with_one_action_each() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Settings");
    click(&mut h, "Check setup section");
    wait_until(&mut h, "lines", |h| {
        has(h, "This folder is set up for Prism.")
    });
    assert!(has(&h, "You are signed in to Claude."));
    assert!(has(
        &h,
        "No check is set, so a run can't tell whether it worked."
    ));
    shot(&mut h, "74-check-setup");
    type_into(&mut h, "Check command", "npm test");
    click(&mut h, "Set a check");
    wait_until(&mut h, "saved", |h| {
        h.query_by_label_contains("Runs are checked with: npm test")
            .is_some()
    });
    let toml = std::fs::read_to_string(env.ws_root().join(".prism/prism.toml")).unwrap();
    assert!(toml.contains("cmd = \"npm test\""), "{toml}");
}

#[test]
fn slash_opens_the_command_popup_which_filters_and_completes() {
    let env = Env::new();
    let mut h = open_main(&env);
    type_into(&mut h, "Message", "/");
    wait_until(&mut h, "popup", |h| has(h, "Start a new topic"));
    assert!(
        has(&h, "Remember a one-line fact for every new conversation")
            && has(&h, "List the commands")
    );
    assert!(h.query_all_by_label_contains("[name]").next().is_none());
    shot(&mut h, "26-slash-popup");
    // Esc closes the popup and the box keeps the keyboard (found by the demo video).
    h.key_press(egui::Key::Escape);
    h.run_ok();
    assert!(!has(&h, "Start a new topic"), "closed");
    type_into_focused(&mut h, "t");
    assert_eq!(h.state().chat_input_text(), "/t", "still typing in the box");
    wait_until(&mut h, "popup again", |h| has(h, "Start a new topic"));
    type_into_focused(&mut h, "new");
    assert!(
        has(&h, "Start a new topic")
            && !has(&h, "Remember a one-line fact for every new conversation")
    );
    h.key_press(egui::Key::Tab);
    h.run_ok();
    assert_eq!(h.state().chat_input_text(), "/topic:new ");
    type_into_focused(&mut h, "gear");
    assert_eq!(h.state().chat_input_text(), "/topic:new gear");
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "new topic", |h| {
        h.query_by_label_contains("New topic \"gear\"").is_some()
    });
    assert!(h
        .query_all_by_label_contains("/new-topic is now called")
        .next()
        .is_none());
    // An old name still works and says the new one.
    send_msg(&mut h, "/back");
    wait_until(&mut h, "hint", |h| {
        h.query_by_label_contains("/back is now called /topic:back.")
            .is_some()
    });
    assert_eq!(
        h.query_all_by_label_contains("/back is now called").count(),
        1
    );
    send_msg(&mut h, "/help");
    wait_until(&mut h, "help", |h| {
        h.query_by_label_contains("/topic:new [name]").is_some()
    });
}

#[test]
fn an_earlier_chat_is_listed_and_reopens_with_its_conversation() {
    // C-01: the sidebar listed only the chat on screen.
    let env = Env::new();
    env.init_workspace();
    let ws = prism_core::workspace::Workspace::at(env.ws_root());
    let cfg = prism_core::config::Config::load(&ws).unwrap();
    let mut t = prism_core::topics::Topics::open(&ws, &cfg.topics, "claude", None).unwrap();
    let now = prism_core::detached::now();
    t.message("let us plan the garden", now - 3600);
    t.turn_done("live-old", 500, &[], "Plant tulips in autumn.", now - 3599);
    let mut h = open_main(&env);
    wait_until(&mut h, "listed", |h| {
        has(h, "Open chat let us plan the garden")
    });
    // A chat with one topic has no arrow: the topic would repeat the chat's title.
    assert!(!has(&h, "Expand let us plan the garden"));
    shot(&mut h, "07-chat-list");
    click(&mut h, "Open chat let us plan the garden");
    wait_until(&mut h, "its conversation", |h| {
        h.query_by_label_contains("Plant tulips in autumn.")
            .is_some()
    });
    send_msg(&mut h, "and roses?");
    wait_until(&mut h, "resumed", |_h| {
        (1..4).any(|n| {
            env.t(&format!("argv.live.{n}"))
                .contains("--resume\0live-old")
        })
    });
}

#[test]
fn a_reopened_chat_shows_its_tool_rows_and_costs() {
    // Found by the demo video: a topic or an extracted chat, opened on its own, showed its
    // messages without times, costs or tool rows.
    let env = Env::new();
    let mut h = open_main(&env);
    send_msg(&mut h, "slow");
    wait_until(&mut h, "tool row", |h| has(h, "Ran a command: ls"));
    // While its first answer runs, the new chat is listed as itself, not under "Earlier".
    wait_until(&mut h, "listed", |h| has(h, "Open chat slow"));
    assert!(h.state().chat_busy(), "listed while the first answer runs");
    assert!(h.query_by_label_contains("Earlier (").is_none());
    send_msg(&mut h, "more");
    wait_until(&mut h, "answered", |h| {
        h.query_by_label_contains("handled slow and more").is_some() && !h.state().chat_busy()
    });
    assert!(has(&h, "$0.01"));
    click(&mut h, "New chat");
    wait_until(&mut h, "a new chat", |h| {
        !has(h, "Ran a command: ls") && has(h, "Open chat slow")
    });
    // In this window the chat is still live (it comes back as it was); a new window reads it
    // from its topic file.
    drop(h);
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "listed again", |h| has(h, "Open chat slow"));
    click(&mut h, "Open chat slow");
    wait_until(&mut h, "its conversation", |h| {
        h.query_by_label_contains("handled slow and more").is_some()
    });
    // The turn is one row; its tool rows are inside it.
    assert!(has(&h, "Ran 1 command"), "the turn's row");
    assert!(has(&h, "$0.01"), "the cost");
    click(&mut h, "Ran 1 command");
    wait_until(&mut h, "the tool row", |h| has(h, "Ran a command: ls"));
    shot(&mut h, "07b-chat-reopened-with-tools");
}

#[test]
fn tab_moves_a_visible_focus_and_f_keys_switch_pages() {
    let env = Env::new();
    let mut h = open_main(&env);
    for _ in 0..3 {
        h.key_press(egui::Key::Tab);
        h.run_ok();
    }
    assert!(h.ctx.memory(|m| m.focused()).is_some());
    shot(&mut h, "08-keyboard-focus");
    h.key_press(egui::Key::F3);
    h.run_ok();
    wait_until(&mut h, "runs", |h| has(h, "Start a run"));
    h.key_press(egui::Key::F2);
    h.run_ok();
    wait_until(&mut h, "chat", |h| has(h, "Message"));
}

/// A saved chat with two topics (garden, then mixers), each with messages and answers.
fn two_topic_chat(env: &Env) -> String {
    env.init_workspace();
    let ws = prism_core::workspace::Workspace::at(env.ws_root());
    let cfg = prism_core::config::Config::load(&ws).unwrap();
    let mut t = prism_core::topics::Topics::open(&ws, &cfg.topics, "claude", None).unwrap();
    let now = prism_core::detached::now();
    let cur = t.index.current.clone();
    t.pin(Some(&cur));
    t.message("let us plan the garden", now - 60);
    t.turn_done("live-old", 500, &[], "Plant tulips in autumn.", now - 59);
    t.message("which mixer for the shed speakers", now - 50);
    t.turn_done("live-old", 500, &[], "A small Yamaha.", now - 49);
    t.command("/new-topic Mixers").unwrap();
    let cur = t.index.current.clone();
    t.pin(Some(&cur));
    t.message("mixers with eight channels", now - 40);
    t.turn_done("live-mix", 500, &[], "Eight is plenty.", now - 39);
    t.index.chat.clone()
}

fn index_of(env: &Env, chat: &str) -> prism_core::topics::Index {
    prism_core::topics::Index::load(&env.ws(), chat).unwrap()
}

#[test]
fn the_sidebar_shows_topics_under_a_chat_and_a_topic_opens_on_its_own() {
    let env = Env::new();
    let chat = two_topic_chat(&env);
    env.sign_in();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "listed", |h| {
        has(h, "Open chat let us plan the garden")
    });
    // Closed by default (it is not the chat on screen).
    assert!(!has(&h, "Open topic Mixers"));
    click(&mut h, "Expand let us plan the garden");
    wait_until(&mut h, "topics", |h| has(h, "Open topic Mixers"));
    shot(&mut h, "09-chat-tree");
    // The open state is kept for this folder.
    let saved = std::fs::read_to_string(env.path("config/settings.json")).unwrap();
    assert!(saved.contains(&chat) && saved.contains("true"), "{saved}");
    click(&mut h, "Open topic Mixers");
    wait_until(&mut h, "its conversation", |h| {
        h.query_by_label_contains("Eight is plenty.").is_some()
    });
    assert!(h.query_by_label_contains("Plant tulips").is_none());
    // The topic is chosen: the next message resumes its session.
    send_msg(&mut h, "and twelve?");
    wait_until(&mut h, "resumed the topic's session", |_h| {
        (1..4).any(|n| {
            env.t(&format!("argv.live.{n}"))
                .contains("--resume\0live-mix")
        })
    });
    // The row's "…" opens the same menu as a right-click.
    click(&mut h, "More actions for Mixers");
    wait_until(&mut h, "menu", |h| has(h, "Extract to new chat"));
    h.key_press(egui::Key::Escape);
    h.run_ok();
    // A click on the chat itself, while it is open on that topic, goes back to Auto (found by
    // the demo video: it only showed the chat, still on the topic).
    wait_until(&mut h, "answered", |h| !h.state().chat_busy());
    assert!(has(&h, "Back to Auto"));
    click(&mut h, "Open chat let us plan the garden");
    wait_until(&mut h, "on Auto", |h| !has(h, "Back to Auto"));
    click(&mut h, "Collapse let us plan the garden");
    wait_until(&mut h, "closed", |h| !has(h, "Open topic Mixers"));
}

#[test]
fn right_click_on_a_topic_merges_it_into_another() {
    let env = Env::new();
    let chat = two_topic_chat(&env);
    env.sign_in();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "listed", |h| {
        has(h, "Open chat let us plan the garden")
    });
    click(&mut h, "Expand let us plan the garden");
    wait_until(&mut h, "topics", |h| has(h, "Open topic Mixers"));
    click_secondary(&mut h, "Open topic Mixers");
    wait_until(&mut h, "menu", |h| has(h, "Merge into…"));
    assert!(has(&h, "Extract to new chat") && has(&h, "Delete topic"));
    shot(&mut h, "09b-topic-menu");
    click(&mut h, "Merge into…");
    wait_until(&mut h, "picker", |h| {
        has(h, "Merge into let us plan the garden")
    });
    // Esc backs out of the picker, as Cancel does.
    h.key_press(egui::Key::Escape);
    h.run_ok();
    wait_until(&mut h, "picker closed", |h| {
        !has(h, "Merge into let us plan the garden")
    });
    click_secondary(&mut h, "Open topic Mixers");
    click(&mut h, "Merge into…");
    wait_until(&mut h, "picker again", |h| {
        has(h, "Merge into let us plan the garden")
    });
    click(&mut h, "Merge into let us plan the garden");
    wait_until(&mut h, "merged", |h| !has(h, "Open topic Mixers"));
    let idx = index_of(&env, &chat);
    assert_eq!(idx.threads.len(), 1);
    assert_eq!(idx.threads[0].messages.len(), 3);
    // Delete asks inline first.
    click_secondary(&mut h, "Open chat let us plan the garden");
    click(&mut h, "Delete chat");
    wait_until(&mut h, "asks", |h| has(h, "Delete chat"));
    assert!(prism_core::topics::Index::load(&env.ws(), &chat).is_some());
    click(&mut h, "Delete chat");
    wait_until(&mut h, "gone", |h| {
        !has(h, "Open chat let us plan the garden")
    });
    assert!(prism_core::topics::Index::load(&env.ws(), &chat).is_none());
}

#[test]
fn selected_messages_move_to_another_topic_and_leave_a_note() {
    let env = Env::new();
    let chat = two_topic_chat(&env);
    env.sign_in();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "listed", |h| {
        has(h, "Open chat let us plan the garden")
    });
    click(&mut h, "Expand let us plan the garden");
    click(&mut h, "Open topic let us plan the garden");
    wait_until(&mut h, "conversation", |h| {
        h.query_by_label_contains("A small Yamaha.").is_some()
    });
    click(&mut h, "Select");
    wait_until(&mut h, "checkboxes", |h| has(h, "Select message 2"));
    click(&mut h, "Select message 2");
    wait_until(&mut h, "bar", |h| has(h, "1 message selected"));
    shot(&mut h, "09c-select-messages");
    click(&mut h, "Move to topic…");
    click(&mut h, "Mixers");
    wait_until(&mut h, "moved", |h| {
        h.query_by_label_contains("1 message moved to").is_some()
    });
    assert!(h.query_by_label_contains("A small Yamaha.").is_none());
    let idx = index_of(&env, &chat);
    let mix = idx.threads.iter().find(|t| t.label == "Mixers").unwrap();
    assert_eq!(mix.messages.len(), 2);
    assert!(mix.moved_in);
    // Esc ends a selection without doing anything.
    click(&mut h, "Select");
    wait_until(&mut h, "checkboxes", |h| has(h, "Select message 1"));
    h.key_press(egui::Key::Escape);
    h.run_ok();
    wait_until(&mut h, "ended", |h| !has(h, "Select message 1"));
}

#[test]
fn sidebar_edits_say_what_they_did_in_plain_words() {
    // Found by the demo video: "its 1 message(s)", a new chat named as its source, and the
    // toast "Renamed to" for a topic just made.
    let env = Env::new();
    let chat = two_topic_chat(&env);
    env.sign_in();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "listed", |h| {
        has(h, "Open chat let us plan the garden")
    });
    click(&mut h, "Expand let us plan the garden");
    wait_until(&mut h, "topics", |h| has(h, "Open topic Mixers"));
    click_secondary(&mut h, "Open topic Mixers");
    click(&mut h, "Delete topic");
    wait_until(&mut h, "asks", |h| {
        h.query_by_label_contains("and its 1 message?").is_some()
    });
    h.key_press(egui::Key::Escape);
    h.run_ok();
    // The first message makes a new chat; its name is not the source chat's.
    click(&mut h, "Open topic let us plan the garden");
    wait_until(&mut h, "conversation", |h| {
        h.query_by_label_contains("A small Yamaha.").is_some()
    });
    click(&mut h, "Select");
    wait_until(&mut h, "checkboxes", |h| has(h, "Select message 1"));
    click(&mut h, "Select message 1");
    click(&mut h, "New chat from these");
    wait_until(&mut h, "the new chat", |h| {
        has(h, "Open chat let us plan the garden 2")
    });
    assert!(has(&h, "Open chat let us plan the garden"));
    // New topic from the chat's menu: the toast says a topic was made.
    click_secondary(&mut h, "Open chat let us plan the garden");
    click(&mut h, "New topic");
    wait_until(&mut h, "name box", |h| has(h, "New name"));
    type_into_focused(&mut h, "Wall mount");
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "made", |h| {
        h.query_by_label_contains("New topic \"Wall mount\".")
            .is_some()
    });
    assert!(h.query_by_label_contains("Renamed to").is_none());
    let idx = index_of(&env, &chat);
    assert!(idx.threads.iter().any(|t| t.label == "Wall mount"));
}

/// A walk through every page at 1440 x 900, one PNG each (`tour-*`): what a reviewer looks at.
#[test]
fn a_tour_of_every_page_leaves_a_picture_of_each() {
    let env = Env::new();
    // Welcome, signed out, nothing known.
    let mut h = env.sized(env.config(false), (1440.0, 900.0));
    wait_until(&mut h, "welcome", |h| has(h, "Open a project"));
    shot(&mut h, "tour-01-welcome-signed-out");
    drop(h);
    // A project with an earlier two-topic chat and three calls on record.
    two_topic_chat(&env);
    env.sign_in();
    std::fs::create_dir_all(env.ws_root().join(".prism/runs")).unwrap();
    std::fs::write(
        env.ws_root().join(".prism/runs/dispatches.jsonl"),
        format!(
            "{}{}{}",
            dispatch_line("claude-haiku-9-1", 0.0042, None),
            dispatch_line("claude-sonnet-9-1", 0.20, None).replace("1500", "771"),
            dispatch_line("claude-sonnet-9-1", 0.31, None)
                .replace("1500", "95000")
                .replace("\"is_error\":false", "\"is_error\":true"),
        ),
    )
    .unwrap();
    let mut h = env.sized(env.config(true), (1440.0, 900.0));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    click(&mut h, "Dashboard");
    wait_until(&mut h, "card", |h| h.state().dashboard_cards().len() == 1);
    shot_both(&mut h, "tour-02-dashboard");
    click(&mut h, "Chat");
    wait_until(&mut h, "chat", |h| has(h, "Message"));
    shot(&mut h, "tour-03-chat-empty");
    send_msg(&mut h, "hello there");
    wait_until(&mut h, "reply", |h| {
        h.query_by_label_contains("echo hello there").is_some()
    });
    wait_until(&mut h, "idle", |h| !h.state().chat_busy());
    shot_both(&mut h, "tour-04-chat-answered");
    send_msg(&mut h, "slow");
    wait_until(&mut h, "working", |h| has(h, "Ran a command: ls"));
    shot(&mut h, "tour-05-chat-working");
    send_msg(&mut h, "go on");
    wait_until(&mut h, "idle", |h| !h.state().chat_busy());
    click(&mut h, "Runs");
    wait_until(&mut h, "both chat calls", |h| {
        has(h, "Start a run") && h.query_all_by_label("0.0 s").count() == 2
    });
    // R-03: the failure starts open. Both fake answers took 1 ms.
    // Open the newer answer, the one that ran a command.
    assert!(has(&h, "It ended with an error."));
    click(&mut h, "0.0 s");
    wait_until(&mut h, "details", |h| {
        h.query_by_label_contains("What it did: Ran a command (1)")
            .is_some()
    });
    assert!(has(&h, "It ended with an error."));
    shot_both(&mut h, "tour-06-runs");
    // R-04: one unit down the column.
    assert!(has(&h, "0.8 s") && has(&h, "1 min 35 s") && !has(&h, "771 ms"));
    h.key_press(egui::Key::F4);
    h.run_ok();
    for s in [
        "Check setup",
        "Rules we keep",
        "MCP servers",
        "Subagents",
        "Skills",
        "Extensions",
        "Options",
    ] {
        let label = format!("{s} section");
        if has(&h, &label) {
            click(&mut h, &label);
            shot(
                &mut h,
                &format!("tour-07-settings-{}", s.to_lowercase().replace(' ', "-")),
            );
        }
    }
    h.ctx.set_theme(egui::Theme::Dark);
    h.run_ok();
    shot(&mut h, "tour-07-settings-options-dark");
    h.ctx.set_theme(egui::Theme::Light);
    h.key_press(egui::Key::F2);
    h.run_ok();
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::K);
    h.run_ok();
    wait_until(&mut h, "palette", |h| has(h, "Command search"));
    shot(&mut h, "tour-08-palette");
    h.key_press(egui::Key::Escape);
    h.run_ok();
    h.key_press(egui::Key::F7);
    h.run_ok();
    assert!(has(&h, "Copy all"));
    shot(&mut h, "tour-09-logs");
    h.key_press(egui::Key::F6);
    h.run_ok();
    shot(&mut h, "tour-10-context");
    h.key_press(egui::Key::F12);
    h.run_ok();
    click(&mut h, "Project switcher");
    shot(&mut h, "tour-11-folder-menu");
}

#[test]
fn the_ribbon_lists_only_what_can_run_and_ctrl_k_lists_everything() {
    // W-05, F-06, F-10, F-05.
    let env = Env::new();
    env.init_workspace();
    let mut h = env.prism(env.config(false));
    wait_until(&mut h, "welcome", |h| has(h, "Open a project"));
    // No project: nothing grey in the ribbon, no Settings tab, no View tab anywhere.
    for gone in [
        "New chat",
        "Chat",
        "Runs",
        "Settings",
        "View",
        "Commands menu",
    ] {
        assert!(!has(&h, gone), "{gone} is not offered without a project");
    }
    assert!(has(&h, "Dashboard") && has(&h, "Open project…"));
    // Signed out: the palette offers Sign in.
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::K);
    h.run_ok();
    wait_until(&mut h, "palette", |h| has(h, "Run command Sign in"));
    assert!(has(&h, "Run command Connect to a computer…"));
    h.key_press(egui::Key::Escape);
    h.run_ok();
    drop(h);
    env.sign_in();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    assert!(has(&h, "New chat") && has(&h, "Remember…") && has(&h, "Settings"));
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::K);
    h.run_ok();
    wait_until(&mut h, "palette", |h| has(h, "Run command Logs"));
    for all in [
        "Settings: Options",
        "Context use",
        "Dark theme",
        "Larger text",
        "Hide model details",
        "Type a folder path…",
    ] {
        assert!(has(&h, &format!("Run command {all}")), "{all}");
    }
    assert!(!has(&h, "Run command Sign in"));
    // The palette runs what is chosen, and the tab follows the page. Typing narrows the list
    // (it is taller than the window here).
    h.event(egui::Event::Text("Settings: Options".into()));
    h.run_ok();
    click(&mut h, "Run command Settings: Options");
    wait_until(&mut h, "options", |h| has(h, "Reduce motion"));
}

/// Models of the user's own go in the user settings file, which a project may not hold.
fn user_settings(env: &Env, text: &str) {
    let dir = env.path("state/prefs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("prism.toml"), text).unwrap();
}

const LOCAL: &str = "\n[models.qwen4]\nbackend = \"pi\"\nbase_url = \"http://127.0.0.1:9/v1\"\nmodel = \"qwen4-35b\"\ncontext_window = 131072\n";

#[test]
fn the_sign_in_banner_and_the_chat_labels_follow_the_backend_in_use() {
    // The sign-in banner depends on the backend. The question stays neutral.
    let env = Env::new();
    env.init_workspace();
    let cfg = env.ws_root().join(".prism/prism.toml");
    let claude_toml = std::fs::read_to_string(&cfg).unwrap();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "sign-in", |h| has(h, "Not now"));
    click(&mut h, "Not now");
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    wait_until(&mut h, "banner", |h| has(h, "Claude needs you to sign in"));
    assert!(has(&h, "Ask about this project"));
    drop(h);
    // The same folder with a local model answering: nothing to sign in to.
    let text = claude_toml
        .lines()
        .filter(|l| !l.trim_start().starts_with("model ="))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&cfg, format!("model = \"qwen4\"\n{text}")).unwrap();
    user_settings(&env, LOCAL);
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main (local)", |h| h.state().stage_name() == "main");
    wait_until(&mut h, "question", |h| has(h, "Ask about this project"));
    assert!(!has(&h, "Claude needs you to sign in"));
    assert!(!has(&h, "Ask Claude about this project"));
}

// ---- Plan it with me -------------------------------------------------------------------------

const PLAN_Q: &str = "Stage: areas\\nQ1. Do you want tags?\\nQ2. Do you want search?";
const PLAN_DRAFT: &str = "Stage: drafts\\n## Area 1 of 2: Tags\\n[1] A tag is written #word.\\n[2] Tags list in the sidebar under Tags. (assumed)\\n[3] Clicking a tag filters the notes. (assumed)\\nWhich lines are wrong?";
const PLAN_DONE: &str = "Stage: read-back\\nStage: area-check\\nStage: assumptions\\n## Area 2 of 2: Search\\nDONE\\nReason: every area is covered\\n```json\\n[{\\\"id\\\":\\\"T01\\\",\\\"title\\\":\\\"Tags\\\",\\\"acceptance\\\":\\\"type #a, see tag a\\\",\\\"spec\\\":\\\"A tag is written #word.\\\",\\\"lines\\\":[1],\\\"est_lines\\\":40},{\\\"id\\\":\\\"T02\\\",\\\"title\\\":\\\"Filter\\\",\\\"acceptance\\\":\\\"click a tag\\\",\\\"spec\\\":\\\"filters\\\",\\\"lines\\\":[3],\\\"est_lines\\\":30}]\\n```";

fn plan_reply(env: &Env, n: u32, text: &str) {
    std::fs::write(env.path(&format!("t/reply.{n}")), text).unwrap();
}

#[test]
fn plan_it_with_me_asks_drafts_settles_lines_and_saves_the_output() {
    let env = Env::new();
    plan_reply(&env, 1, PLAN_Q);
    plan_reply(&env, 2, PLAN_DRAFT);
    plan_reply(&env, 3, PLAN_DRAFT.replace("(assumed)", "").as_str());
    // Prism's ledger of the answers (A1, A2, A3) is accounted for before the DONE.
    plan_reply(
        &env,
        4,
        &format!(
            "[ans A1] -> none: tags are line 1\\n[ans A2] -> 2\\n[ans A3] -> none: a question mark\\n{PLAN_DONE}"
        ),
    );
    // The fake prints replies inside JSON: real newlines are the two characters \n.
    let mut h = open_main(&env);
    click(&mut h, "Plan it with me");
    wait_until(&mut h, "start box", |h| has(h, "What do you want to build"));
    type_into(&mut h, "What do you want to build", "a notes app");
    click(&mut h, "Start planning");
    wait_until(&mut h, "questions", |h| {
        h.query_by_label_contains("Q1. Do you want tags?").is_some()
    });
    assert_eq!(env.t("prompt.1"), "a notes app");
    assert!(
        env.t("argv.1").contains("You interview a person"),
        "the interviewer prompt is the system prompt"
    );
    type_into(&mut h, "Your answer", "Q1: yes tags, Q2: yes search");
    click(&mut h, "Send");
    wait_until(&mut h, "draft", |h| has(h, "Confirm line 1"));
    shot(&mut h, "70-plan-draft");
    // Assumed lines show their own state until settled.
    assert!(h
        .query_by_label_contains("2 assumed, not settled")
        .is_some());
    assert!(h
        .query_by_label_contains("Area 1 of 2 · 0 lines confirmed")
        .is_some());
    // Click one line, type another by number, leave 3 alone.
    click(&mut h, "Confirm line 1");
    assert!(h
        .query_by_label_contains("Area 1 of 2 · 1 line confirmed")
        .is_some());
    type_into(&mut h, "Your answer", "2: the sidebar says Tags");
    click(&mut h, "Send");
    wait_until(&mut h, "next turn", |h| env_has(h, &env, "prompt.3"));
    assert!(
        env.t("prompt.3")
            .starts_with("1: ok\n2: the sidebar says Tags"),
        "{}",
        env.t("prompt.3")
    );
    let id = prism_core::plan::Plan::all(&env.ws())[0].id.clone();
    let p = prism_core::plan::Plan::load(&env.ws(), &id).unwrap();
    assert_eq!(p.lines[&2].state, prism_core::plan::State::Changed);
    // Numbers did not move when the agent wrote line 3 again without the marker.
    assert_eq!(p.lines.len(), 3);
    // Save and leave, then Resume brings the same plan back.
    wait_until(&mut h, "idle", |h| !h.state().plan_busy());
    click(&mut h, "Save and leave");
    wait_until(&mut h, "earlier", |h| has(h, "Resume a notes app"));
    click(&mut h, "Resume a notes app");
    wait_until(&mut h, "resumed", |h| has(h, "Confirm line 3"));
    click(&mut h, "Agent's call line 3");
    type_into(&mut h, "Your answer", "done?");
    click(&mut h, "Send");
    wait_until(&mut h, "done card", |h| {
        h.query_by_label_contains("tickets. Saved").is_some()
    });
    shot(&mut h, "71-plan-done");
    let spec = std::fs::read_to_string(env.ws_root().join("plan/spec.md")).unwrap();
    assert!(spec.contains("1. A tag is written #word."), "{spec}");
    assert!(
        spec.contains("2. A tag is written") || spec.contains("the sidebar says Tags"),
        "{spec}"
    );
    assert!(spec.contains("3. Agent's call."), "{spec}");
    let tickets: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(env.ws_root().join("plan/tickets.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(tickets.as_array().unwrap().len(), 2);
    assert_eq!(tickets[1]["spec"], "Agent's call.");
    assert_eq!(tickets[0]["spec"], "A tag is written #word.");
    assert!(env.ws_root().join("plan/tickets.md").exists());
    assert!(
        h.query_by_label_contains("no task list").is_some()
            || h.query_by_label_contains("Prism has no task list")
                .is_some()
    );
}

fn env_has(_h: &egui_kittest::Harness<'static, prism_egui::App>, env: &Env, f: &str) -> bool {
    env.path(&format!("t/{f}")).exists()
}

#[test]
fn plan_it_with_me_picks_new_app_feature_or_bug() {
    let env = Env::new();
    planned(&env);
    plan_reply(&env, 1, PLAN_Q);
    let mut h = open_main(&env);
    click(&mut h, "Plan it with me");
    wait_until(&mut h, "mode choice", |h| has(h, "Plan mode: Fix a bug"));
    click(&mut h, "Plan mode: Fix a bug");
    type_into(&mut h, "What goes wrong", "save loses the last line");
    click(&mut h, "Start planning");
    wait_until(&mut h, "reply", |h| {
        h.query_by_label_contains("Q1.").is_some()
    });
    assert!(env.t("argv.1").contains("plan the fix of a bug"));
    let p = &prism_core::plan::Plan::all(&env.ws())[0];
    assert_eq!(p.mode, prism_core::plan::Mode::Bug);
}

#[test]
fn the_start_screen_offers_thorough_or_quick_with_a_default_per_mode() {
    {
        let env = Env::new();
        let mut h = open_main(&env);
        click(&mut h, "Plan it with me");
        wait_until(&mut h, "depth choice", |h| has(h, "Plan depth: Quick plan"));
        // A new app starts thorough, and the line says what that costs in questions.
        assert!(h
            .query_by_label_contains("Thorough: up to 6 rounds of yes/no questions")
            .is_some());
        // The folder is empty, so a feature or a fix is greyed out with the plain reason.
        assert!(h
            .query_by_label_contains("Add a feature is greyed out: This folder is empty")
            .is_some());
        shot_both(&mut h, "plan-depth-new-app");
    }
    // Once the folder holds a plan, a feature can be chosen and is quick by default.
    let env = Env::new();
    planned(&env);
    plan_reply(&env, 1, PLAN_Q);
    let mut h = open_main(&env);
    click(&mut h, "Plan it with me");
    wait_until(&mut h, "depth choice", |h| has(h, "Plan depth: Quick plan"));
    assert!(!has(&h, "Plan mode: New app"));
    click(&mut h, "Plan mode: Add a feature");
    h.run_ok();
    shot(&mut h, "plan-depth-feature");
    assert!(h
        .query_by_label_contains("Quick: up to 3 rounds; the builder decides more")
        .is_some());
    assert!(h.query_by_label_contains("Thorough: up to 6").is_none());
    // The person picks per plan; the choice reaches the prompt and is kept with the plan.
    click(&mut h, "Plan depth: Thorough plan");
    type_into(&mut h, "Which feature should it get", "a tag filter");
    click(&mut h, "Start planning");
    wait_until(&mut h, "reply", |h| {
        h.query_by_label_contains("Q1.").is_some()
    });
    assert!(env.t("argv.1").contains("at most 6 batches in all"));
    let p = &prism_core::plan::Plan::all(&env.ws())[0];
    assert_eq!(p.depth, prism_core::plan::Depth::Thorough);
    assert_eq!(p.mode, prism_core::plan::Mode::Feature);
}

#[test]
fn a_quick_new_app_asks_for_three_rounds() {
    let env = Env::new();
    plan_reply(&env, 1, PLAN_Q);
    let mut h = open_main(&env);
    click(&mut h, "Plan it with me");
    wait_until(&mut h, "depth choice", |h| has(h, "Plan depth: Quick plan"));
    click(&mut h, "Plan depth: Quick plan");
    type_into(&mut h, "What do you want to build", "a notes app");
    click(&mut h, "Start planning");
    wait_until(&mut h, "reply", |h| {
        h.query_by_label_contains("Q1.").is_some()
    });
    assert!(env.t("argv.1").contains("at most 3 batches of 12-16"));
}

#[test]
fn change_opens_a_box_that_takes_the_new_wording_on_enter() {
    let env = Env::new();
    plan_reply(&env, 1, PLAN_DRAFT);
    let mut h = open_main(&env);
    click(&mut h, "Plan it with me");
    type_into(&mut h, "What do you want to build", "a notes app");
    click(&mut h, "Start planning");
    wait_until(&mut h, "draft", |h| has(h, "Change line 2"));
    click(&mut h, "Change line 2");
    type_into(&mut h, "New text for line 2", "the sidebar says Tags");
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "changed", |h| {
        h.query_by_label_contains("you: the sidebar says tags")
            .is_some()
            || h.query_by_label_contains("You: the sidebar says Tags")
                .is_some()
    });
    assert!(
        h.query_by_label("New text for line 2").is_none(),
        "the box closed"
    );
    assert!(h
        .query_by_label_contains("1 answer ready to send")
        .is_some());
}

#[test]
fn many_long_areas_keep_the_lines_list_inside_its_column() {
    let env = Env::new();
    let mut msg = String::from("Stage: drafts");
    let mut n = 1;
    for a in 1..=14 {
        msg.push_str(&format!("\\n## Area {a} of 14: Command palette, Go to file, Settings, keyboard shortcuts and a name that is far too long {a}"));
        for _ in 0..2 {
            msg.push_str(&format!("\\n[{n}] Line {n} says something with `code` and quite a few words so that it wraps in the narrow column. (assumed)"));
            n += 1;
        }
    }
    plan_reply(&env, 1, &msg);
    let mut h = open_main(&env);
    click(&mut h, "Plan it with me");
    type_into(&mut h, "What do you want to build", "a notes app");
    click(&mut h, "Start planning");
    wait_until(&mut h, "lines", |h| has(h, "Confirm line 28"));
    shot(&mut h, "72-plan-many-areas");
}

#[test]
fn a_done_without_a_readable_ticket_list_is_asked_for_once_more_and_then_said_plainly() {
    let env = Env::new();
    let bad = "Stage: read-back\\nStage: area-check\\nStage: assumptions\\n## Area 1 of 2: Tags\\n## Area 2 of 2: Search\\nDONE\\nReason: x\\n```json\\n[{\\\"id\\\": \\\"T01\\\", \\\"title\\\": \\\"cut off";
    plan_reply(&env, 1, bad);
    plan_reply(&env, 2, bad);
    plan_reply(&env, 3, PLAN_Q);
    let mut h = open_main(&env);
    click(&mut h, "Plan it with me");
    type_into(&mut h, "What do you want to build", "a notes app");
    click(&mut h, "Start planning");
    wait_until(&mut h, "error", |h| {
        h.query_by_label_contains("ticket list could not be read")
            .is_some()
    });
    // The repair ask was made, and the page shows everything the turn saved.
    assert!(
        env.t("prompt.2").contains("no ticket list Prism can read"),
        "{}",
        env.t("prompt.2")
    );
    let p = &prism_core::plan::Plan::all(&env.ws())[0];
    assert_eq!(p.messages.len(), 4);
    assert!(!h.state().plan_busy());
    // The next message goes on from the saved conversation, not from an older copy.
    type_into(&mut h, "Your answer", "send the tickets again");
    click(&mut h, "Send");
    wait_until(&mut h, "q", |h| {
        h.query_by_label_contains("Q1. Do you want tags?").is_some()
    });
    let p = &prism_core::plan::Plan::all(&env.ws())[0];
    assert_eq!(p.messages.len(), 6);
}

// ---- Plan it with me, rework 2: the answer box ----------------------------------------------

fn start_plan(h: &mut egui_kittest::Harness<'static, prism_egui::App>, wait_for: &str) {
    click(h, "Plan it with me");
    wait_until(h, "start box", |h| has(h, "What do you want to build"));
    type_into(h, "What do you want to build", "a notes app");
    click(h, "Start planning");
    let w = wait_for.to_string();
    wait_until(h, "first message", move |h| has(h, &w));
}

fn input_text(h: &egui_kittest::Harness<'static, prism_egui::App>) -> String {
    h.state().plan_input_text()
}

#[test]
fn typing_a_number_focuses_that_line_and_tab_takes_suggestions() {
    let env = Env::new();
    plan_reply(&env, 1, PLAN_DRAFT);
    let mut h = open_main(&env);
    start_plan(&mut h, "Confirm line 1");
    // An empty box offers the next open number.
    click(&mut h, "Your answer");
    h.run_ok();
    assert!(has(&h, "Suggestion 1."), "the next open number is offered");
    h.key_press(egui::Key::Tab);
    h.run_ok();
    assert_eq!(input_text(&h), "1. ");
    // "N." names the item and shows the three suggestions.
    for _ in 0..3 {
        h.key_press(egui::Key::Backspace);
        h.run_ok();
    }
    type_into_focused(&mut h, "2.");
    assert_eq!(input_text(&h), "2.");
    assert_eq!(h.state().plan_focus(), Some((2, false)));
    assert!(has(&h, "Answering line 2"), "named beside the box");
    for c in [
        "Suggestion Confirm",
        "Suggestion Agent's call",
        "Suggestion Manual",
    ] {
        assert!(has(&h, c), "{c}");
    }
    // Tab takes Confirm and starts the next open line.
    h.key_press(egui::Key::Tab);
    h.run_ok();
    assert_eq!(input_text(&h), "2. Confirm\n1. ");
    assert_eq!(h.state().plan_focus(), Some((1, false)));
    // Manual leaves "1. " for the person's own words, with no suggestions.
    click(&mut h, "Suggestion Manual");
    assert_eq!(input_text(&h), "2. Confirm\n1. ");
    assert!(
        !has(&h, "Suggestion Confirm"),
        "type-ahead hides after Manual"
    );
    type_into_focused(&mut h, "the sidebar says Tags");
    assert!(!has(&h, "Suggestion Confirm"));
    shot(&mut h, "73-plan-answer-box");
}

#[test]
fn the_popup_moves_accepts_closes_and_reopens() {
    let env = Env::new();
    plan_reply(&env, 1, PLAN_DRAFT);
    let mut h = open_main(&env);
    start_plan(&mut h, "Confirm line 1");
    click(&mut h, "Your answer");
    h.run_ok();
    type_into_focused(&mut h, "2.");
    assert!(has(&h, "Suggestion Confirm"), "the popup opens after N.");
    // Down moves the mark and not the text cursor; Tab takes the marked entry.
    h.key_press(egui::Key::ArrowDown);
    h.run_ok();
    assert_eq!(input_text(&h), "2.");
    h.key_press(egui::Key::Tab);
    h.run_ok();
    assert!(
        input_text(&h).starts_with("2. Agent's call\n"),
        "{}",
        input_text(&h)
    );
    // The next number is offered on the new line; Escape closes it, text unchanged, Enter then sends.
    let before = input_text(&h);
    assert!(has(&h, "Suggestion Confirm"));
    h.key_press(egui::Key::Escape);
    h.run_ok();
    assert_eq!(input_text(&h), before);
    assert!(!has(&h, "Suggestion Confirm"), "Escape closes it");
    // Enter with the popup closed sends.
    h.key_press(egui::Key::Enter);
    h.run_ok();
    assert!(has(&h, "Undo"), "Enter sends when the popup is closed");
}

#[test]
fn a_question_is_answered_by_its_plain_number() {
    let env = Env::new();
    plan_reply(&env, 1, PLAN_Q);
    plan_reply(&env, 2, PLAN_Q);
    let mut h = open_main(&env);
    start_plan(&mut h, "Q1. Do you want tags?");
    click(&mut h, "Your answer");
    type_into_focused(&mut h, "1.");
    assert_eq!(h.state().plan_focus(), Some((1, false)));
    assert!(has(&h, "Answering question 1"));
    click(&mut h, "Suggestion Agent's call");
    assert_eq!(input_text(&h), "1. Agent's call\n2. ");
    type_into_focused(&mut h, "yes, search");
    h.key_press(egui::Key::Enter);
    h.run_ok();
    // The answer waits with an Undo; Undo puts it back.
    assert!(has(&h, "Undo"), "an Undo shows after Enter");
    assert_eq!(input_text(&h), "");
    click(&mut h, "Undo");
    assert_eq!(input_text(&h), "1. Agent's call\n2. yes, search");
    assert!(!env_has(&h, &env, "prompt.2"), "nothing was sent");
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "sent", |h| env_has(h, &env, "prompt.2"));
    assert_eq!(env.t("prompt.2"), "Q1: your call\nQ2: yes, search");
}

#[test]
fn shift_enter_and_ctrl_enter_add_a_line_and_ctrl_z_undoes_a_send() {
    let env = Env::new();
    plan_reply(&env, 1, PLAN_Q);
    let mut h = open_main(&env);
    start_plan(&mut h, "Q1. Do you want tags?");
    click(&mut h, "Your answer");
    type_into_focused(&mut h, "one");
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
    h.run_ok();
    type_into_focused(&mut h, "two");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_ok();
    type_into_focused(&mut h, "three");
    assert_eq!(input_text(&h), "one\ntwo\nthree");
    h.key_press(egui::Key::Enter);
    h.run_ok();
    assert_eq!(input_text(&h), "");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_ok();
    assert_eq!(input_text(&h), "one\ntwo\nthree");
}

// ---- Plan it with me, rework 2: the list of cards ------------------------------------------

const PLAN_DONE_BIG: &str = "Stage: read-back\\nStage: area-check\\nStage: assumptions\\n## Area 2 of 2: Search\\nDONE\\nReason: every area is covered\\n```json\\n[{\\\"id\\\":\\\"T01\\\",\\\"title\\\":\\\"Tags\\\",\\\"acceptance\\\":\\\"type #a, see tag a\\\",\\\"spec\\\":\\\"A tag is written #word.\\\",\\\"lines\\\":[1],\\\"est_lines\\\":40},{\\\"id\\\":\\\"T02\\\",\\\"title\\\":\\\"Sidebar\\\",\\\"acceptance\\\":\\\"open the sidebar\\\",\\\"spec\\\":\\\"s\\\",\\\"lines\\\":[2],\\\"est_lines\\\":420},{\\\"id\\\":\\\"T03\\\",\\\"title\\\":\\\"Filter\\\",\\\"acceptance\\\":\\\"click a tag\\\",\\\"spec\\\":\\\"filters\\\",\\\"lines\\\":[3],\\\"est_lines\\\":30}]\\n```";

/// A plan with three cards, done, open on the Cards list.
fn finished_plan(env: &Env) -> egui_kittest::Harness<'static, prism_egui::App> {
    plan_reply(env, 1, PLAN_DRAFT);
    plan_reply(env, 2, PLAN_DONE_BIG);
    let mut h = open_main(env);
    start_plan(&mut h, "Confirm line 1");
    click(&mut h, "Confirm all open lines");
    click(&mut h, "Send");
    wait_until(&mut h, "done", |h| has(h, "Card Tags"));
    h
}

fn plan_of(env: &Env) -> prism_core::plan::Plan {
    prism_core::plan::Plan::all(&env.ws()).remove(0)
}

fn card_ids(env: &Env) -> Vec<String> {
    plan_of(env).tickets.iter().map(|t| t.id.clone()).collect()
}

#[test]
fn a_finished_plan_lists_areas_and_cards_that_not_started_cards_can_edit_and_comment() {
    let env = Env::new();
    let mut h = finished_plan(&env);
    shot(&mut h, "74-plan-cards");
    assert!(has(&h, "Area Tags"));
    assert!(has(&h, "Drag Tags"), "a card not started has a grip");
    // Comment: queued, with a badge, until a run reads it.
    click_secondary(&mut h, "Card Tags");
    assert!(has(&h, "Edit") && has(&h, "Do next") && has(&h, "Hold") && has(&h, "Drop"));
    assert!(!has(&h, "Show evidence") && !has(&h, "Reopen") && !has(&h, "Stop"));
    click(&mut h, "Comment");
    type_into(&mut h, "Your comment", "also show a count");
    click(&mut h, "Leave comment");
    wait_until(&mut h, "badge", |h| has(h, "1 comment waiting"));
    assert_eq!(plan_of(&env).queued("T01"), 1);
    // Edit changes the card and the ticket file.
    click_secondary(&mut h, "Card Tags");
    click(&mut h, "Edit");
    click(&mut h, "Title");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_ok();
    type_into_focused(&mut h, "Tags in notes");
    click(&mut h, "Save changes");
    wait_until(&mut h, "renamed", |h| has(h, "Card Tags in notes"));
    let f = std::fs::read_to_string(env.ws_root().join("plan/tickets.json")).unwrap();
    assert!(f.contains("Tags in notes"), "{f}");
}

#[test]
fn cards_move_hold_drop_and_split_only_big_ones() {
    let env = Env::new();
    let mut h = finished_plan(&env);
    assert_eq!(card_ids(&env), ["T01", "T02", "T03"]);
    // T01 and T02 are in area 1? Lines 1, 2, 3 are all in "Tags": one area.
    click_secondary(&mut h, "Card Tags");
    click(&mut h, "Move down");
    assert_eq!(card_ids(&env), ["T02", "T01", "T03"]);
    click_secondary(&mut h, "Card Filter");
    click(&mut h, "Do next");
    assert_eq!(card_ids(&env), ["T03", "T02", "T01"]);
    assert!(has(&h, "Next"));
    click_secondary(&mut h, "Card Tags");
    click(&mut h, "Hold");
    wait_until(&mut h, "held", |h| has(h, "On hold"));
    let f = std::fs::read_to_string(env.ws_root().join("plan/tickets.json")).unwrap();
    assert!(
        !f.contains("\"T01\""),
        "a held card is not in the build list"
    );
    click_secondary(&mut h, "Card Filter");
    // A small card cannot be split; the reason is on screen.
    assert!(has(&h, "Split"));
    assert!(h.query_by_label_contains("over about 300").is_some());
    h.key_press(egui::Key::Escape);
    h.run_ok();
    click_secondary(&mut h, "Card Sidebar");
    assert!(
        h.query_by_label_contains("over about 300").is_none(),
        "T02 is big enough"
    );
    h.key_press(egui::Key::Escape);
    h.run_ok();
    click_secondary(&mut h, "Card Filter");
    click(&mut h, "Drop");
    wait_until(&mut h, "dropped", |h| has(h, "Dropped"));
    assert!(plan_of(&env).card("T03").dropped);
}

#[test]
fn a_done_card_shows_evidence_disabled_reopens_and_archives() {
    let env = Env::new();
    let mut h = finished_plan(&env);
    click_secondary(&mut h, "Card Tags");
    click(&mut h, "Mark done (I did it myself)");
    wait_until(&mut h, "done chip", |h| has(h, "Done"));
    click_secondary(&mut h, "Card Tags");
    assert!(has(&h, "Show evidence") && has(&h, "Reopen") && has(&h, "Archive"));
    assert!(has(&h, "Edit"), "a done card can be edited");
    click(&mut h, "Reopen");
    type_into(&mut h, "What is wrong", "tags have no colour");
    click(&mut h, "Reopen as a fix");
    wait_until(&mut h, "fix", |h| has(h, "Card Fix: Tags"));
    assert_eq!(plan_of(&env).card("T01").fix_of, "tags have no colour");
    // Done, then archive: it leaves the list and Show archived brings it back.
    click_secondary(&mut h, "Card Fix: Tags");
    click(&mut h, "Mark done (I did it myself)");
    click_secondary(&mut h, "Card Fix: Tags");
    click(&mut h, "Archive");
    wait_until(&mut h, "archived", |h| !has(h, "Card Fix: Tags"));
    click(&mut h, "Show archived");
    wait_until(&mut h, "shown", |h| has(h, "Card Fix: Tags"));
}

#[test]
fn a_card_in_progress_offers_stop_and_no_edit() {
    let env = Env::new();
    let fake = FakeBuild::new(1500);
    fake.heal.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut h = finished_plan(&env);
    wait_until(&mut h, "idle", |h| !h.state().plan_busy());
    click(&mut h, "Build");
    wait_until(&mut h, "running", |h| has(h, "In progress"));
    // The first card of a build sets the tests up, so it is the one that runs first.
    assert!(
        !has(&h, "Drag Set up the tests"),
        "a started card has no grip"
    );
    assert!(
        has(&h, "Drag Sidebar"),
        "a card not started can still be dragged during a build"
    );
    click_secondary(&mut h, "Card Set up the tests");
    assert!(has(&h, "Stop"));
    assert!(!has(&h, "Do next") && !has(&h, "Hold"));
    wait_until(&mut h, "the running card says why", |h| {
        h.query_all_by_label_contains("This card is running. Stop it first to edit or move it.")
            .next()
            .is_some()
    });
    h.key_press(egui::Key::Escape);
    h.run_ok();
    click(&mut h, "Stop now");
    wait_until(&mut h, "stopped", |h| {
        h.query_by_label_contains("The build is stopped").is_some()
    });
}

#[test]
fn ask_why_and_add_card_use_the_agent_and_change_nothing_until_agreed() {
    let env = Env::new();
    let mut h = finished_plan(&env);
    plan_reply(&env, 3, "Because line 1 asks for tags.");
    plan_reply(&env, 4, "I would add one card.\\n```json\\n[{\\\"id\\\":\\\"\\\",\\\"title\\\":\\\"Rename tag\\\",\\\"acceptance\\\":\\\"rename a tag\\\",\\\"spec\\\":\\\"renames\\\",\\\"lines\\\":[1],\\\"est_lines\\\":20}]\\n```");
    click_secondary(&mut h, "Card Tags");
    click(&mut h, "Ask why");
    click(&mut h, "Ask");
    wait_until(&mut h, "answer", |h| {
        h.query_by_label_contains("Because line 1").is_some()
    });
    assert_eq!(card_ids(&env).len(), 3);
    click(&mut h, "Close");
    wait_until(&mut h, "closed", |h| !has(h, "Ask again"));
    click_secondary(&mut h, "Card Tags");
    click(&mut h, "Add card here");
    type_into(&mut h, "What should be added", "renaming a tag");
    click(&mut h, "Propose a card");
    wait_until(&mut h, "proposal", |h| {
        h.query_by_label_contains("New card: Rename tag").is_some()
    });
    assert_eq!(
        card_ids(&env).len(),
        3,
        "nothing is added until the person agrees"
    );
    click(&mut h, "Add the card");
    wait_until(&mut h, "added", |h| has(h, "Card Rename tag"));
    assert_eq!(card_ids(&env), ["T01", "T02", "T03", "T04"]);
    assert!(env.t("prompt.3").contains("Why is this card here?"));
}

#[test]
fn dragging_the_grip_moves_a_card_not_started() {
    let env = Env::new();
    let mut h = finished_plan(&env);
    wait_until(&mut h, "idle", |h| !h.state().plan_busy());
    let from = h.get_by_label("Drag Tags").rect().center();
    let to = h.get_by_label("Card Filter").rect();
    let to = egui::pos2(to.center().x, to.max.y - 4.0);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    h.event(egui::Event::PointerMoved(from));
    h.run_ok();
    h.event(button(from, true));
    h.run_ok();
    // A human drags in small steps.
    for i in 1..=10 {
        let f = i as f32 / 10.0;
        h.event(egui::Event::PointerMoved(from + (to - from) * f));
        h.run_ok();
    }
    shot(&mut h, "75-plan-drag");
    h.event(button(to, false));
    h.run_ok();
    wait_until(&mut h, "moved", |_| card_ids(&env) == ["T02", "T03", "T01"]);
    // A card that is done can still be dragged: it goes back to To do.
    click_secondary(&mut h, "Card Sidebar");
    click(&mut h, "Mark done (I did it myself)");
    wait_until(&mut h, "done", |_| {
        plan_of(&env).card("T02").status == prism_core::cards::Status::Done
    });
    assert!(has(&h, "Drag Sidebar"));
}

#[test]
fn edit_and_move_work_on_a_done_card_and_a_running_card_says_why_it_cannot() {
    let env = Env::new();
    let mut h = finished_plan(&env);
    click_secondary(&mut h, "Card Tags");
    click(&mut h, "Mark done (I did it myself)");
    wait_until(&mut h, "done", |_| {
        plan_of(&env).card("T01").status == prism_core::cards::Status::Done
    });
    // Edit on a done card changes it and leaves it done.
    click_secondary(&mut h, "Card Tags");
    click(&mut h, "Edit");
    click(&mut h, "Title");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_ok();
    type_into_focused(&mut h, "Tags again");
    click(&mut h, "Save changes");
    wait_until(&mut h, "renamed", |_| {
        plan_of(&env).tickets[0].title == "Tags again"
    });
    assert_eq!(
        plan_of(&env).card("T01").status,
        prism_core::cards::Status::Done
    );
    // Move on a done card puts it back to To do.
    click_secondary(&mut h, "Card Tags again");
    click(&mut h, "Move down");
    wait_until(&mut h, "moved", |_| card_ids(&env)[0] == "T02");
    assert_eq!(
        plan_of(&env).card("T01").status,
        prism_core::cards::Status::NotStarted
    );
    // A running card: Edit and Move are off and the reason is on screen.
    let _fake = FakeBuild::new(30_000);
    click(&mut h, "Build");
    let running = |p: &prism_core::plan::Plan| {
        p.tickets
            .iter()
            .find(|t| {
                ["T01", "T02", "T03"].contains(&t.id.as_str())
                    && p.card(&t.id).status == prism_core::cards::Status::InProgress
            })
            .map(|t| t.title.clone())
    };
    wait_until(&mut h, "a card runs", |_| running(&plan_of(&env)).is_some());
    let run = running(&plan_of(&env)).unwrap();
    // The window shows the card as running only once it has re-read the plan from disk; a menu
    // opened before that still offers Edit and Move.
    wait_until(&mut h, "the window shows it running", |h| {
        has(h, "In progress")
    });
    click_secondary(&mut h, &format!("Card {run}"));
    assert!(has(&h, "Comment"), "the menu opened");
    assert!(has(&h, "Edit"), "Edit is listed, disabled");
    // The menu's items are laid out over a couple of frames, so wait for all three reasons.
    wait_until(&mut h, "Edit, Move up and Move down each say why", |h| {
        h.query_all_by_label_contains("This card is running. Stop it first to edit or move it.")
            .count()
            >= 3
    });
    h.key_press(egui::Key::Escape);
    h.run_ok();
    click(&mut h, "Stop now");
}

// ---- Build the plan -------------------------------------------------------------------------

/// Gives the window a runner that runs no model: every card is green after a short pause, except
/// T02 (red) until `heal` is set. Takes the factory away again when dropped.
struct FakeBuild {
    heal: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl FakeBuild {
    fn new(delay_ms: u64) -> Self {
        use prism_core::build::{ScriptRunner, Verdict};
        let heal = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let h2 = heal.clone();
        prism_core::build::set_runner_factory(Some(std::sync::Arc::new(move |_ws| {
            let mut r = ScriptRunner::default();
            r.delay_ms = delay_ms;
            if !h2.load(std::sync::atomic::Ordering::SeqCst) {
                r.verdicts.insert(
                    "T02".into(),
                    vec![Verdict::Red(
                        "The check still fails: the sidebar does not open.".into(),
                    )],
                );
            }
            Ok(Box::new(r))
        })));
        Self { heal }
    }
}

impl Drop for FakeBuild {
    fn drop(&mut self) {
        prism_core::build::set_runner_factory(None);
    }
}

#[test]
fn build_runs_the_cards_in_order_red_card_gives_its_reason_and_retry_finishes() {
    use prism_core::cards::Status;
    let env = Env::new();
    let fake = FakeBuild::new(400);
    let mut h = finished_plan(&env);
    wait_until(&mut h, "idle", |h| !h.state().plan_busy());
    assert!(has(&h, "Build"));
    click(&mut h, "Build");
    // Gray, then yellow ("In progress") while a card runs.
    wait_until(&mut h, "running", |h| {
        has(h, "In progress") && has(h, "Stop now")
    });
    shot(&mut h, "75-build-running");
    // The red card says why, in plain words, and offers its actions.
    wait_until(&mut h, "red", |h| {
        h.query_by_label_contains("sidebar does not open").is_some() && has(h, "Resume build")
    });
    shot(&mut h, "76-build-red");
    let p = plan_of(&env);
    assert_eq!(p.card("T01").status, Status::Done);
    assert_eq!(p.card("T02").status, Status::NeedsAttention);
    assert_eq!(
        p.card("T03").status,
        Status::Done,
        "cards that do not wait on T02 still run"
    );
    assert_eq!(p.card("FINAL").status, Status::NeedsAttention);
    assert!(!p.card("T01").commit.is_empty());
    click_secondary(&mut h, "Card Sidebar");
    assert!(
        has(&h, "Retry") && has(&h, "Reopen with a note") && has(&h, "Hold") && has(&h, "Stop")
    );
    fake.heal.store(true, std::sync::atomic::Ordering::SeqCst);
    click(&mut h, "Retry");
    wait_until(&mut h, "all done", |_h| {
        let p = plan_of(&env);
        p.build_order()
            .iter()
            .all(|t| p.card(&t.id).status == Status::Done)
    });
    wait_until(&mut h, "finished", |h| {
        h.query_by_label_contains("The build is finished").is_some()
    });
    shot(&mut h, "77-build-done");
    // Nothing closed by itself: the finished cards are still in the list.
    assert!(has(&h, "Card Tags"));
    click_secondary(&mut h, "Card Tags");
    click(&mut h, "Show evidence");
    assert!(h.query_by_label_contains("Commit: c0").is_some());
}

#[test]
fn the_plan_header_shows_what_the_build_spends_and_the_done_panel_shrinks_to_one_line() {
    use prism_core::build::ScriptRunner;
    use prism_core::cards::Status;
    let env = Env::new();
    prism_core::build::set_runner_factory(Some(std::sync::Arc::new(|_ws| {
        let mut r = ScriptRunner::default();
        r.delay_ms = 200;
        r.cost_per_run = 0.05;
        Ok(Box::new(r))
    })));
    let mut h = finished_plan(&env);
    wait_until(&mut h, "idle", |h| !h.state().plan_busy());
    assert!(
        h.query_by_label_contains("Why it is done").is_some(),
        "before the build the panel is whole"
    );
    click(&mut h, "Build");
    wait_until(&mut h, "all done", |_h| {
        let p = plan_of(&env);
        p.build_order()
            .iter()
            .all(|t| p.card(&t.id).status == Status::Done)
    });
    wait_until(&mut h, "cost", |h| {
        h.query_by_label_contains("Building $0.").is_some()
    });
    assert!(
        h.query_by_label_contains("Why it is done").is_none(),
        "the panel is one line once cards started"
    );
    assert!(has(&h, "Plan done · 3 tickets"));
    // Every group is still open: the last card is in view.
    assert!(has(&h, "Card The whole app passes its acceptance test"));
    prism_core::build::set_runner_factory(None);
}

#[test]
fn a_red_card_says_why_in_plain_words_keeps_the_agents_own_behind_evidence_and_reopen_carries_on() {
    use prism_core::build::{ScriptRunner, Verdict};
    use prism_core::cards::Status;
    let env = Env::new();
    let fake = FakeBuild::new(300);
    let healed = fake.heal.clone();
    prism_core::build::set_runner_factory(Some(std::sync::Arc::new(move |_ws| {
        let mut r = ScriptRunner::default();
        r.delay_ms = 300;
        if !healed.load(std::sync::atomic::Ordering::SeqCst) {
            r.verdicts.insert(
                "T02".into(),
                vec![Verdict::RedBecause {
                    why: "The agent stopped before this card was done. Show evidence has what it said.".into(),
                    detail: "The agent gave up: markdown-it cannot be installed in /home/speck/proj.".into(),
                }],
            );
        }
        Ok(Box::new(r))
    })));
    let mut h = finished_plan(&env);
    wait_until(&mut h, "idle", |h| !h.state().plan_busy());
    click(&mut h, "Build");
    wait_until(&mut h, "red", |h| {
        h.query_by_label_contains("The agent stopped before")
            .is_some()
            && has(h, "Resume build")
    });
    // The agent's own words, and the path in them, are not on the page until asked for.
    assert!(
        h.query_by_label_contains("gave up").is_none()
            && h.query_by_label_contains("/home/").is_none()
    );
    assert!(has(&h, "Show evidence"));
    click(&mut h, "Show evidence");
    wait_until(&mut h, "evidence", |h| {
        h.query_by_label_contains("gave up").is_some()
    });
    // Reopen with a note puts the card back in the queue and the build goes on by itself.
    fake.heal.store(true, std::sync::atomic::Ordering::SeqCst);
    click_secondary(&mut h, "Card Sidebar");
    click(&mut h, "Reopen with a note");
    type_into(&mut h, "What is wrong", "write it yourself, no new package");
    click(&mut h, "Reopen as a fix");
    wait_until(&mut h, "all done", |_h| {
        let p = plan_of(&env);
        p.build_order()
            .iter()
            .all(|t| p.card(&t.id).status == Status::Done)
    });
}

#[test]
fn stop_now_sends_the_card_back_to_gray_and_resume_continues() {
    use prism_core::cards::Status;
    let env = Env::new();
    let fake = FakeBuild::new(600);
    fake.heal.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut h = finished_plan(&env);
    wait_until(&mut h, "idle", |h| !h.state().plan_busy());
    click(&mut h, "Build");
    wait_until(&mut h, "running", |h| has(h, "Stop now"));
    click(&mut h, "Stop now");
    wait_until(&mut h, "stopped", |h| {
        has(h, "Resume build") || has(h, "Build")
    });
    wait_until(&mut h, "notice", |h| {
        h.query_by_label_contains("The build is stopped").is_some()
    });
    let p = plan_of(&env);
    assert!(p.cards.values().all(|c| c.status != Status::InProgress));
    assert_eq!(p.card("T01").status, Status::NotStarted);
    click(&mut h, "Build");
    wait_until(&mut h, "finished", |h| {
        h.query_by_label_contains("The build is finished").is_some()
    });
    assert_eq!(plan_of(&env).card("T01").status, Status::Done);
}

#[test]
fn the_folders_panel_lists_a_granted_folder_and_removes_it() {
    // Sandbox task 9: a folder granted for this project shows with its scope, and Remove closes it.
    let env = Env::new();
    env.init_workspace();
    let extra = env.ws_root().parent().unwrap().join("shared-out");
    std::fs::create_dir_all(&extra).unwrap();
    let ws = prism_core::workspace::Workspace::at(env.ws_root());
    use prism_core::sandbox::grants::{self, Scope};
    grants::add(&ws, &extra, Scope::Workspace, false).unwrap();
    env.sign_in();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::K);
    h.run_ok();
    h.event(egui::Event::Text("Settings: Folders".into()));
    h.run_ok();
    click(&mut h, "Run command Settings: Folders");
    wait_until(&mut h, "folders", |h| {
        has(h, "Folders the agent may change")
    });
    assert!(has(&h, "Choose a folder…"), "button");
    assert!(has(&h, "Allow for always for this project"), "scope");
    shot_both(&mut h, "settings-folders");
    let shown = extra.canonicalize().unwrap().display().to_string();
    click(&mut h, &format!("Remove folder {shown}"));
    wait_until(&mut h, "removed", |h| {
        has(h, "None. The agent can change files only in this project.")
    });
    assert!(grants::list(&ws).is_empty());
}

/// Makes every Claude call behave as on a system whose sandbox cannot start, until dropped.
struct SandboxCannotStart;
impl SandboxCannotStart {
    fn because(why: &str) -> Self {
        std::env::set_var(prism_core::sandbox::FORCE_UNAVAILABLE_ENV, why);
        Self
    }
}
impl Drop for SandboxCannotStart {
    fn drop(&mut self) {
        std::env::remove_var(prism_core::sandbox::FORCE_UNAVAILABLE_ENV);
    }
}

#[test]
fn a_sandbox_that_cannot_start_shows_a_red_card_and_nothing_runs_until_the_person_says_so() {
    // W11: never run unsandboxed silently. The card names the reason; Cancel leaves the message
    // unrun; "Run without it this once" runs it, once.
    let env = Env::new();
    let _guard = SandboxCannotStart::because("Windows would not give the sandbox a token.");
    let mut h = open_main(&env);
    // A holder starts the backend on the first message. Cancel that attempt.
    send_msg(&mut h, "cancel this");
    wait_until(&mut h, "the card", |h| {
        has(
            h,
            "The sandbox could not start: Windows would not give the sandbox a token.",
        )
    });
    assert!(has(&h, "Needs you"), "the red word, not only a colour");
    assert!(has(&h, "Run without it this once") && has(&h, "Cancel"));
    assert!(!h.state().chat_busy(), "nothing is running");
    assert_eq!(env.t("argv.live.1"), "", "claude was not started");
    shot_both(&mut h, "chat-sandbox-card");
    click(&mut h, "Cancel");
    wait_until(&mut h, "the card is gone", |h| {
        !has(h, "Run without it this once")
    });
    // A message brings the card back and is not run.
    send_msg(&mut h, "first try");
    wait_until(&mut h, "the card again", |h| {
        has(h, "Run without it this once")
    });
    assert!(h.query_by_label_contains("echo first try").is_none());
    assert_eq!(env.t("argv.live.1"), "", "nothing ran");
    // The person runs that message without the sandbox, once.
    click(&mut h, "Run without it this once");
    wait_until(&mut h, "the answer", |h| {
        h.query_by_label_contains("echo first try").is_some()
    });
    assert!(!has(&h, "Run without it this once"));
    // The next message in the same chat needs permission again.
    send_msg(&mut h, "second try");
    wait_until(&mut h, "the next turn", |h| {
        has(h, "Run without it this once") || h.query_by_label_contains("echo second try").is_some()
    });
    assert!(has(&h, "Run without it this once"));
    assert!(h.query_by_label_contains("echo second try").is_none());
}

#[test]
fn each_models_sign_in_folder_is_set_in_settings_and_saved_in_prism_toml() {
    let env = Env::new();
    env.init_workspace();
    user_settings(
        &env,
        "\n[models.work]\nbackend = \"claude\"\nbase_url = \"http://127.0.0.1:2\"\n",
    );
    env.sign_in();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::K);
    h.run_ok();
    h.event(egui::Event::Text("Settings: Folders".into()));
    h.run_ok();
    click(&mut h, "Run command Settings: Folders");
    wait_until(&mut h, "the profile section", |h| {
        has(h, "Where each assistant keeps its sign-in")
    });
    shot_both(&mut h, "settings-sign-in-folders");
    let folder = env.path("profiles/work");
    type_into(
        &mut h,
        "Sign-in folder for work",
        &folder.display().to_string(),
    );
    click(&mut h, "Save sign-in folder for work");
    wait_until(&mut h, "saved", |h| {
        has(h, "work keeps its sign-in in that folder")
    });
    let c = prism_core::config::Config::load(&env.ws()).unwrap();
    assert_eq!(
        c.models.entries["work"].profile,
        folder.display().to_string()
    );
}

#[test]
fn a_run_that_cannot_start_for_want_of_a_sandbox_shows_the_same_red_card_as_chat() {
    // 50e7a58: the card existed only in Chat; a run said "could not start or go on".
    let env = Env::new();
    let _guard = SandboxCannotStart::because("Windows would not give the sandbox a token.");
    let mut h = open_main(&env);
    click(&mut h, "Runs");
    wait_until(&mut h, "run box", |h| has(h, "Start a run"));
    type_into(&mut h, "What the run should do", "make it build");
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "the card", |h| {
        has(
            h,
            "The sandbox could not start: Windows would not give the sandbox a token.",
        )
    });
    assert!(has(&h, "Needs you"), "the red word, not only a colour");
    assert!(has(&h, "Run without it this once") && has(&h, "Cancel"));
    assert!(
        !has(
            &h,
            "The run couldn't start or carry on. Try again from Runs."
        ),
        "no bare error beside the card"
    );
    shot_both(&mut h, "runs-sandbox-card");
    click(&mut h, "Cancel");
    wait_until(&mut h, "the card is gone", |h| {
        !has(h, "Run without it this once")
    });
}

#[test]
fn stop_ends_a_running_run_and_leaves_the_files_alone() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Runs");
    wait_until(&mut h, "run box", |h| has(h, "Start a run"));
    // The agent's call never finishes by itself.
    std::fs::write(
        env.path("t/hook.1"),
        "touch \"$PRISM_TEST_DIR/started\"; sleep 611; touch \"$PRISM_TEST_DIR/finished\"",
    )
    .unwrap();
    type_into(&mut h, "What the run should do", "make it build");
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "the call runs", |h| {
        env.path("t/started").exists() && has(h, "Stop")
    });
    click(&mut h, "Stop");
    wait_until(&mut h, "asks first", |h| has(h, "Stop the run"));
    assert!(env.t("finished").is_empty(), "nothing stopped yet");
    shot_both(&mut h, "runs-stop-confirm");
    click(&mut h, "Stop the run");
    wait_until(&mut h, "stopped", |h| {
        h.query_by_label_contains("Stopped. Your files stay as they are.")
            .is_some()
    });
    assert!(!has(&h, "Stop the run"));
    assert!(!env.path("t/finished").exists());
    // The whole tree is gone: the sleep did not outlive the stop.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let left = std::process::Command::new("pgrep")
        .args(["-f", "sleep 611"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    assert!(left.is_empty(), "left running: {left}");
}

// ---- Models & effort ----

fn toml_of(env: &Env) -> String {
    std::fs::read_to_string(env.ws_root().join(".prism/prism.toml")).unwrap()
}

/// The command line of the newest live chat session the fake claude saw.
fn live_argv(env: &Env) -> Vec<String> {
    let n = env.t("starts").trim().to_string();
    env.t(&format!("argv.live.{n}"))
        .split('\0')
        .map(String::from)
        .collect()
}

fn after_flag(argv: &[String], flag: &str) -> Option<String> {
    argv.iter()
        .position(|a| a == flag)
        .map(|i| argv[i + 1].clone())
}

fn open_with_local_model() -> (Env, egui_kittest::Harness<'static, prism_egui::App>) {
    let env = Env::new();
    env.init_workspace();
    user_settings(&env, LOCAL);
    std::env::set_var("PRISM_PI_BIN", "/usr/bin/true");
    env.sign_in();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    (env, h)
}

#[test]
fn the_models_and_effort_page_is_always_there_and_saves_to_prism_toml() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Settings");
    // With model choices off, the page is there anyway.
    click(&mut h, "Options section");
    click(&mut h, "Show model details");
    wait_until(&mut h, "off", |h| !h.state().models_shown());
    click(&mut h, "Models & effort section");
    wait_until(&mut h, "page", |h| {
        has(h, "Chat model") && has(h, "Interviewer model")
    });
    assert!(
        !has(&h, "Model versions section"),
        "the pinning page stays behind Show model details"
    );
    shot_both(&mut h, "90-models-effort");
    click(&mut h, "Chat model");
    click(&mut h, "Sonnet 9.1 · Claude");
    wait_until(&mut h, "model saved", |_| {
        toml_of(&env).contains("model = \"sonnet\"")
    });
    click(&mut h, "Chat effort");
    click(&mut h, "High");
    wait_until(&mut h, "effort saved", |_| {
        toml_of(&env)
            .split("[chat]")
            .nth(1)
            .is_some_and(|t| t.contains("effort = \"high\""))
    });
    click(&mut h, "Small model");
    click(&mut h, "Sonnet 9.1 · Claude");
    click(&mut h, "Medium model");
    click(&mut h, "Haiku 9.1 · Claude");
    click(&mut h, "A failed check steps up by itself");
    click(&mut h, "Interviewer model");
    click(&mut h, "Sonnet 9.1 · Claude");
    wait_until(&mut h, "all saved", |_| {
        let t = toml_of(&env);
        t.contains("small = \"sonnet\"")
            && t.contains("medium = \"haiku\"")
            && t.contains("auto = false")
            && t.split("[plan]")
                .nth(1)
                .is_some_and(|p| p.contains("model = \"sonnet\""))
    });
    let t = toml_of(&env);
    assert!(
        t.contains("# where a failed check sends the run"),
        "comments are kept:\n{t}"
    );
    let c = prism_core::config::Config::load(&env.ws()).unwrap();
    assert_eq!(
        (c.model.as_str(), c.chat.effort.as_str()),
        ("sonnet", "high")
    );
    assert_eq!(
        (c.route.small.as_str(), c.route.medium.as_str()),
        ("sonnet", "haiku")
    );
    assert!(!c.escalate.auto);
    assert_eq!(c.plan.model, "sonnet");
}

#[test]
fn effort_options_follow_the_backend_of_the_chosen_model() {
    let (env, mut h) = open_with_local_model();
    click(&mut h, "Settings");
    click(&mut h, "Models & effort section");
    wait_until(&mut h, "page", |h| has(h, "Chat effort"));
    click(&mut h, "Chat effort");
    for l in ["Default", "Low", "Medium", "High", "Extra high", "Maximum"] {
        assert!(has(&h, l), "{l}");
    }
    click(&mut h, "Low");
    wait_until(&mut h, "saved", |_| {
        toml_of(&env).contains("effort = \"low\"")
    });
    // A model of your own (pi), shown by its chosen name: pi's thinking levels.
    click(&mut h, "Chat harness");
    click(&mut h, "pi");
    click(&mut h, "Chat model");
    assert!(h.query_all_by_label_contains("qwen4-35b").next().is_none());
    click(&mut h, "qwen4 · pi");
    wait_until(&mut h, "own model", |h| has(h, "Chat effort"));
    click(&mut h, "Chat effort");
    for l in [
        "Off",
        "Minimal",
        "Low",
        "Medium",
        "High",
        "Extra high",
        "Maximum",
    ] {
        assert!(has(&h, l), "{l}");
    }
    shot(&mut h, "91-models-effort-own-model");
    std::env::remove_var("PRISM_PI_BIN");
}

#[test]
fn the_interviewer_uses_the_model_and_effort_set_for_it() {
    let env = Env::new();
    env.init_workspace();
    prism_core::settings::set(&env.ws(), "plan.model", &serde_json::json!("sonnet")).unwrap();
    prism_core::settings::set(&env.ws(), "plan.effort", &serde_json::json!("max")).unwrap();
    plan_reply(&env, 1, PLAN_Q);
    let mut h = open_main_ready(&env);
    click(&mut h, "Plan it with me");
    wait_until(&mut h, "start box", |h| has(h, "What do you want to build"));
    type_into(&mut h, "What do you want to build", "a notes app");
    click(&mut h, "Start planning");
    wait_until(&mut h, "questions", |h| {
        h.query_by_label_contains("Q1. Do you want tags?").is_some()
    });
    let argv: Vec<String> = env.t("argv.1").split('\0').map(String::from).collect();
    assert!(
        after_flag(&argv, "--model").is_some_and(|m| m.contains("sonnet")),
        "{argv:?}"
    );
    assert_eq!(after_flag(&argv, "--effort").as_deref(), Some("max"));
}

fn open_main_ready(env: &Env) -> egui_kittest::Harness<'static, prism_egui::App> {
    env.sign_in();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    h
}

#[test]
fn the_chat_chip_changes_one_chat_and_can_make_it_the_default() {
    let env = Env::new();
    let mut h = open_main(&env);
    // Shown by default.
    assert!(h.state().models_shown());
    click(&mut h, "Chat");
    wait_until(&mut h, "chip", |h| {
        has(h, "Model and effort: Auto · Default")
    });
    shot_both(&mut h, "92-chat-chip");
    click(&mut h, "Model and effort: Auto · Default");
    click(&mut h, "This chat's model");
    click(&mut h, "Sonnet 9.1 · Claude");
    click(&mut h, "This chat's effort");
    click(&mut h, "High");
    shot_both(&mut h, "93-chat-chip-open");
    assert!(
        toml_of(&env).contains("model = \"auto\""),
        "the default is untouched"
    );
    type_into(&mut h, "Message", "hello");
    click(&mut h, "Send");
    wait_until(&mut h, "reply", |h| {
        h.query_by_label_contains("echo hello").is_some()
    });
    let a = live_argv(&env);
    assert!(
        after_flag(&a, "--model").is_some_and(|m| m.contains("sonnet")),
        "{a:?}"
    );
    assert_eq!(after_flag(&a, "--effort").as_deref(), Some("high"));
    assert!(
        toml_of(&env).contains("model = \"auto\""),
        "still untouched after the message"
    );
    assert!(!toml_of(&env).contains("effort = \"high\""));
    // The popover closes on outside clicks. Reopen it once the turn has ended (a late turn event
    // can close it under load), and click only when it is on the screen.
    wait_until(&mut h, "turn over", |h| {
        !has(h, "Stop") && !has(h, "Working")
    });
    for _ in 0..20 {
        if has(&h, "Make this the default") {
            break;
        }
        click(&mut h, "Model and effort: Sonnet 9.1 · Claude · High");
        for _ in 0..5 {
            h.step();
        }
    }
    // Make this the default writes prism.toml.
    click(&mut h, "Make this the default");
    wait_until(&mut h, "saved", |_| {
        let t = toml_of(&env);
        t.contains("model = \"sonnet\"") && t.contains("effort = \"high\"")
    });
    // The next chat message after the default is made keeps going on the same session.
    let c = prism_core::config::Config::load(&env.ws()).unwrap();
    assert_eq!(
        (c.model.as_str(), c.chat.effort.as_str()),
        ("sonnet", "high")
    );
}

#[test]
fn settings_remote_access_shows_the_web_app_its_address_status_and_pairing() {
    // Remote access step: this computer's web app, set to be reached by IP. Nothing is really
    // hosted here (the test window starts no helpers); a held lock stands in for a running one.
    use prism_core::access::host::{LockInfo, Place, Service};
    let env = Env::new();
    env.init_workspace();
    env.sign_in();
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    assert_ne!(port, 6080);
    let prefs = prism_core::userprefs::user_file();
    std::fs::create_dir_all(prefs.parent().unwrap()).unwrap();
    std::fs::write(
        &prefs,
        format!(
            "[remote]\nweb = true\nweb_recipe = \"ip\"\nweb_address = \"127.0.0.1\"\nweb_port = {port}\n"
        ),
    )
    .unwrap();
    std::env::set_var("PRISM_TAILSCALE", env.path("no-tailscale"));
    struct Unset;
    impl Drop for Unset {
        fn drop(&mut self) {
            std::env::remove_var("PRISM_TAILSCALE");
        }
    }
    let _unset = Unset;
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::K);
    h.run_ok();
    h.event(egui::Event::Text("Settings: Remote access".into()));
    h.run_ok();
    click(&mut h, "Run command Settings: Remote access");
    let address = format!("http://127.0.0.1:{port}/");
    wait_until(&mut h, "remote access", |h| has(h, &address));
    use egui::accesskit::Toggled;
    use egui_kittest::kittest::NodeT;
    let switch = h.get_by_label("Serve the web app");
    assert_eq!(switch.accesskit_node().toggled(), Some(Toggled::True));
    let ip = h.get_by_label("Reached By IP");
    assert_eq!(ip.accesskit_node().toggled(), Some(Toggled::True), "{ip:?}");
    assert!(has(&h, "Stopped"), "status");
    shot(&mut h, "settings-remote-access");
    click(&mut h, "Show a code");
    wait_until(&mut h, "a code", |h| {
        prism_core::access::pairing::current()
            .is_some_and(|c| has(h, &prism_core::access::pairing::show(&c.code)))
    });
    shot(&mut h, "settings-remote-access-code");

    // Hosted by this window (its own process holds the lock).
    let place = Place::state();
    let mut mine = LockInfo::new(
        port,
        format!("127.0.0.1:{port}"),
        prism_core::access::web_listen_word(&prism_core::access::load()),
    );
    mine.pid = std::process::id();
    let held = place.acquire(Service::Web, &mine).unwrap().expect("lock");
    wait_until(&mut h, "here", |h| has(h, "Running in this window"));
    shot(&mut h, "settings-remote-access-running");
    drop(held);
    // Hosted by another Prism.
    let mut other = mine.clone();
    other.pid = 4242;
    other.owner = None;
    let held = place.acquire(Service::Web, &other).unwrap().expect("lock");
    wait_until(&mut h, "elsewhere", |h| {
        has(h, "Running in another Prism (pid 4242)")
    });
    drop(held);
}

/// First run: setting up a folder offers the fallback order (the person's own list, saved in
/// their settings); Skip leaves no list.
#[test]
fn setting_up_a_folder_offers_the_fallback_order_step() {
    let env = Env::new();
    env.sign_in();
    std::env::set_var("PRISM_AGY_BIN", env.path("no-agy"));
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "set-up", |h| h.state().stage_name() == "set-up");
    click(&mut h, "Set up this folder");
    wait_until(&mut h, "fallback step", |h| has(h, "Fallback order"));
    assert!(has(&h, "Add Claude Code") && has(&h, "Add Antigravity"));
    click(&mut h, "Add Claude Code");
    h.run_ok();
    click(&mut h, "Add Antigravity");
    h.run_ok();
    assert!(has(&h, "Remove Antigravity"));
    shot(&mut h, "first-run-fallback-order");
    click(&mut h, "Save the order");
    wait_until(&mut h, "saved", |h| !has(h, "Save the order"));
    let prefs = std::fs::read_to_string(prism_core::userprefs::user_file()).unwrap();
    assert!(prefs.contains(r#"order = ["claude", "agy"]"#), "{prefs}");
    std::env::remove_var("PRISM_AGY_BIN");
}

#[test]
fn holder_finishes_code_after_the_window_closes() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Code");
    wait_for_mode(&mut h, "Code");
    send_msg(&mut h, "stream");
    wait_until(&mut h, "partial answer", |h| {
        h.query_by_label_contains("Half an answer").is_some()
    });
    drop(h);
    std::fs::write(env.path("t/go-on"), "").unwrap();
    let sessions = prism_core::detached::list(&env.ws());
    assert_eq!(sessions.len(), 1);
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "finished answer in reopened window", |h| {
        h.query_by_label_contains("Half an answer, and the rest.")
            .is_some()
            && !h.state().chat_busy()
    });
    assert_eq!(prism_core::detached::list(&env.ws())[0].id, sessions[0].id);
    assert_eq!(env.t("order.log"), "recv:stream\n");
}

#[test]
fn holder_delivers_the_first_message_once_during_startup() {
    let env = Env::new();
    let mut h = open_main(&env);
    send_msg(&mut h, "early");
    wait_until(&mut h, "answer", |h| {
        has(h, "echo early") && !h.state().chat_busy()
    });
    assert_eq!(prism_core::detached::list(&env.ws()).len(), 1);
    assert_eq!(env.t("order.log"), "recv:early\n");
    assert_eq!(h.query_all_by_label("early").count(), 1);
}

#[test]
fn holder_shares_the_same_chat_with_a_second_window() {
    let env = Env::new();
    let mut one = open_main(&env);
    send_msg(&mut one, "first");
    wait_until(&mut one, "answer", |h| has(h, "echo first"));
    let mut two = env.prism(env.config(true));
    assert_eq!(prism_core::detached::list(&env.ws()).len(), 1);
    wait_until(&mut two, "history", |h| has(h, "echo first"));
    send_msg(&mut two, "second");
    wait_until(&mut one, "other viewer", |h| {
        h.state().viewing() == Some(2) && has(h, "echo second")
    });
    assert_eq!(env.t("order.log"), "recv:first\nrecv:second\n");
}

#[test]
fn a_queued_message_and_stop_are_separate_holder_actions() {
    let env = Env::new();
    let mut h = open_main(&env);
    send_msg(&mut h, "stream");
    wait_until(&mut h, "partial answer", |h| {
        h.query_by_label_contains("Half an answer").is_some()
    });
    send_msg(&mut h, "more");
    wait_until(&mut h, "queued", |h| {
        has(h, "Queued – read at the next step")
    });
    click(&mut h, "Stop Claude");
    wait_until(&mut h, "dialog", |h| has(h, "Stop Claude?"));
    assert!(h.state().chat_busy());
    h.query_all_by_label("Stop").last().unwrap().click();
    h.run_ok();
    wait_until(&mut h, "holder confirmation", |h| {
        !h.state().chat_busy() && has(h, "Stopped. You can send a new message.")
    });
    assert!(!has(&h, "Queued – read at the next step"));
    send_msg(&mut h, "again");
    wait_until(&mut h, "next answer", |h| has(h, "echo again"));
}

#[test]
fn holder_admits_typing_once_while_a_saved_chat_is_starting() {
    use prism_core::detached;
    let env = Env::new();
    env.init_workspace();
    env.sign_in();
    let ws = env.ws();
    let cfg = prism_core::config::Config::load(&ws).unwrap();
    let chat = prism_core::topics::Topics::open(&ws, &cfg.topics, &cfg.backend, None)
        .unwrap()
        .index
        .chat;
    let lock = detached::lock(&detached::chat_lock(&ws, &chat), std::time::Duration::ZERO)
        .unwrap()
        .unwrap();
    let settings =
        serde_json::json!({"reduced_motion":true,"chats":{(ws.root.display().to_string()):chat}});
    std::fs::write(env.path("config/settings.json"), settings.to_string()).unwrap();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    send_msg(&mut h, "early");
    assert!(!h.state().chat_ready());
    assert!(detached::list(&ws).is_empty());
    drop(lock);
    wait_until(&mut h, "early answer", |h| {
        has(h, "echo early") && !h.state().chat_busy()
    });
    let sessions = detached::list(&ws);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].chat, chat);
    let inbox =
        std::fs::read_to_string(detached::Paths::new(&ws, &sessions[0].id).unwrap().inbox())
            .unwrap();
    assert_eq!(inbox.lines().count(), 1);
    assert!(detached::inbox_cid(inbox.trim()).is_some());
    assert_eq!(env.t("order.log"), "recv:early\n");
}

#[test]
fn holder_reopens_a_live_chat_with_topics_disabled() {
    let env = Env::new();
    env.init_workspace();
    env.sign_in();
    let path = env.ws().config_path();
    let config = std::fs::read_to_string(&path).unwrap();
    let (before, topics) = config.split_once("[topics]").unwrap();
    std::fs::write(
        path,
        format!(
            "{before}[topics]{}",
            topics.replacen("enabled = true", "enabled = false", 1)
        ),
    )
    .unwrap();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    send_msg(&mut h, "first");
    wait_until(&mut h, "answer", |h| has(h, "echo first"));
    assert!(prism_core::detached::list(&env.ws())[0].chat.is_empty());
    drop(h);
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "previous answer", |h| has(h, "echo first"));
    send_msg(&mut h, "second");
    wait_until(&mut h, "next answer", |h| has(h, "echo second"));
    assert_eq!(prism_core::detached::list(&env.ws()).len(), 1);
}

#[test]
fn attach_documents_and_paste_a_picture() {
    use std::sync::Arc;
    let env = Env::new();
    env.init_workspace();
    env.sign_in();
    let mut cfg = env.config(true);
    cfg.pick_files = Arc::new(|| {
        ["sheet.pdf", "part.png", "spec.docx"]
            .map(|name| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../prism-core/tests/fixtures/attachments")
                    .join(name)
            })
            .to_vec()
    });
    cfg.paste_files = Arc::new(|| {
        vec![egui::DroppedFile {
            name: "Clipboard.png".into(),
            bytes: Some(
                include_bytes!("../../prism-core/tests/fixtures/attachments/part.png")
                    .as_slice()
                    .into(),
            ),
            ..Default::default()
        }]
    });
    let mut h = env.prism(cfg);
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    h.input_mut().dropped_files.push(egui::DroppedFile {
        name: "note.txt".into(),
        bytes: Some(b"dropped".as_slice().into()),
        ..Default::default()
    });
    wait_until(&mut h, "drop", |h| has(h, "Remove note.txt"));
    click(&mut h, "Remove note.txt");
    click(&mut h, "Attach");
    wait_until(&mut h, "three attachments", |h| {
        ["sheet.pdf", "part.png", "spec.docx"]
            .iter()
            .all(|name| has(h, &format!("Remove {name}")))
    });
    click(&mut h, "Paste files");
    wait_until(&mut h, "pasted", |h| has(h, "Remove Clipboard.png"));
    click(&mut h, "Remove Clipboard.png");
    h.run_ok();
    assert!(!has(&h, "Remove Clipboard.png"));
    shot(&mut h, "chat-attachments");
    send_msg(&mut h, "compare");
    wait_until(&mut h, "received", |_| {
        env.t("order.log").contains("prism docs search")
    });
    let log = env.t("order.log");
    for word in [
        "/uploads/1/",
        "sheet.pdf",
        "document 1 (1 page)",
        "part.png",
        "see the image",
        "spec.docx",
        "document 2",
        "in this chat's document library",
        "library.docs",
    ] {
        assert!(log.contains(word), "{log}");
    }
    assert!(!log.contains("/uploads/draft-"), "{log}");
    assert!(!log.contains("Clipboard.png"));
    wait_until(&mut h, "sent chip", |h| has(h, "Open sheet.pdf"));
    click(&mut h, "Open sheet.pdf");
    assert!(env
        .seen
        .paths
        .lock()
        .unwrap()
        .iter()
        .any(|p| p.ends_with("sheet.pdf") && p.is_file()));
    shot(&mut h, "chat-sent-files");
}

#[test]
fn internal_ids_never_label_chats_runs_or_details() {
    let env = Env::new();
    let chat = two_topic_chat(&env);
    let mut index = index_of(&env, &chat);
    index.name.clear();
    for topic in &mut index.threads {
        topic.label.clear();
    }
    index.save(&env.ws()).unwrap();
    let runs = env.ws_root().join(".prism/runs");
    std::fs::create_dir_all(&runs).unwrap();
    std::fs::write(
        runs.join("dispatches.jsonl"),
        dispatch_line("claude-sonnet-9-1", 0.2, None)
            .replace("s-claude-sonnet-9-1", "private-session-871"),
    )
    .unwrap();
    env.sign_in();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    let check = |h: &egui_kittest::Harness<'_, prism_egui::App>| {
        for id in [&*chat, "private-session-871", "claude-sonnet-9-1"] {
            assert!(
                h.query_all_by_label_contains(id).next().is_none(),
                "visible id {id}"
            );
        }
    };
    check(&h);
    assert!(has(&h, "Open chat Untitled chat"));
    click(&mut h, "Runs");
    wait_until(&mut h, "row", |h| has(h, "Chat answer"));
    check(&h);
    click(&mut h, "Chat answer");
    assert!(has(&h, "It answered without using a tool."));
    check(&h);
}

#[test]
fn composer_grows_in_one_row_and_all_three_pickers_agree() {
    let env = Env::new();
    env.init_workspace();
    env.sign_in();
    let mut h = env.sized(env.config(true), (1100., 800.));
    wait_until(&mut h, "message", |h| has(h, "Message"));
    h.run_ok();
    let message = rect_of(&h, "Message");
    assert!(rect_of(&h, "Ask").left() < rect_of(&h, "Plan").left());
    for name in [
        "Attach",
        "Ask",
        "Code",
        "Plan",
        "Model and effort: Auto · Default",
        "Send",
    ] {
        let r = rect_of(&h, name);
        assert!(
            message.y_range().contains(r.center().y) && r.right() <= 1100.,
            "{name}: {r:?}, field {message:?}"
        );
    }
    click(&mut h, "Header model: Auto · Default");
    assert!(has(&h, "This chat's model"));
    assert_eq!(rect_of(&h, "Message"), message);
    click(&mut h, "This chat's model");
    click(&mut h, "Sonnet 9.1 · Claude");
    h.key_press(egui::Key::Escape);
    h.run_ok();
    click(&mut h, "Status model: Sonnet 9.1 · Claude · Default");
    click(&mut h, "This chat's effort");
    click(&mut h, "High");
    type_into(&mut h, "Message", "first\nsecond\nthird");
    assert!(!has(&h, "This chat's effort"));
    assert!(rect_of(&h, "Message").height() > message.height() + 20.);
    for name in ["Header model", "Status model", "Model and effort"] {
        assert!(
            has(&h, &format!("{name}: Sonnet 9.1 · Claude · High")),
            "{name}"
        );
    }
    click(&mut h, "Settings");
    click(&mut h, "Options section");
    click(&mut h, "Show model details");
    h.key_press(egui::Key::F2);
    h.run_ok();
    assert!(has(&h, "Model and effort: Sonnet 9.1 · Claude · High"));
}

#[test]
fn keyboard_only_chat_workflow() {
    use egui::{Key, Modifiers};
    let env = Env::new();
    two_topic_chat(&env);
    env.sign_in();
    let mut cfg = env.config(true);
    cfg.pick_files = std::sync::Arc::new(|| {
        vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../prism-core/tests/fixtures/attachments/part.png")]
    });
    let mut h = env.sized(cfg, (1100., 800.));
    wait_until(&mut h, "message", |h| has(h, "Message"));
    let ctrl = |h: &mut egui_kittest::Harness<'_, prism_egui::App>, key| {
        h.key_press_modifiers(Modifiers::CTRL, key);
        h.run_ok();
    };
    ctrl(&mut h, Key::PageDown);
    wait_until(&mut h, "saved conversation", |h| has(h, "Eight is plenty."));
    ctrl(&mut h, Key::N);
    assert!(!has(&h, "Eight is plenty."));
    ctrl(&mut h, Key::Num2);
    wait_for_mode(&mut h, "Code");
    assert!(!has(&h, "Ask about this project"));
    ctrl(&mut h, Key::M);
    assert!(has(&h, "This chat's model"));
    h.key_press(Key::ArrowDown);
    h.run_ok();
    h.key_press(Key::Enter);
    h.run_ok();
    assert!(has(&h, "Model and effort: Haiku 9.1 · Claude · Default"));
    assert!(!has(&h, "This chat's model"));
    ctrl(&mut h, Key::L);
    type_into_focused(&mut h, "stream");
    h.key_press(Key::Enter);
    wait_until(&mut h, "streaming", |h| has(h, "Half an answer"));
    h.key_press(Key::Escape);
    h.run_ok();
    assert!(h.state().chat_busy());
    ctrl(&mut h, Key::Period);
    assert!(has(&h, "Stop Claude?") && h.state().chat_busy());
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_ok();
    h.key_press(Key::Enter);
    wait_until(&mut h, "stopped", |h| {
        has(h, "Stopped. You can send a new message.")
    });
    ctrl(&mut h, Key::End);
    type_into_focused(&mut h, "next");
    assert_eq!(h.state().chat_input_text(), "next");
    ctrl(&mut h, Key::O);
    wait_until(&mut h, "file picked", |h| has(h, "Remove part.png"));
    assert_eq!(env.t("order.log"), "recv:stream\n");
}

#[test]
fn view_tabs_stay_above_the_page_and_settings_fill_it() {
    let env = Env::new();
    let mut h = open_main(&env);
    let ribbon = rect_of(&h, "New chat");
    for tab in ["Chat", "Plan it with me", "Board", "Runs"] {
        let r = rect_of(&h, tab);
        assert!(
            r.top() >= ribbon.bottom() && r.left() >= 240.,
            "{tab}: {r:?}"
        );
    }
    click(&mut h, "Settings");
    click(&mut h, "Rules we keep section");
    assert!(rect_of(&h, "New rule").right() > 1200.);
    click(&mut h, "Plan it with me");
    assert!(rect_of(&h, "What do you want to build").right() > 1200.);
    click(&mut h, "Chat");
    assert!(has(&h, "Message"));
}

#[test]
fn suggestions_leave_the_plan_send_button_clear() {
    let env = Env::new();
    plan_reply(&env, 1, PLAN_DRAFT);
    let mut h = open_main(&env);
    start_plan(&mut h, "Confirm line 1");
    click(&mut h, "Your answer");
    assert!(rect_of(&h, "Suggestion 1.").bottom() < rect_of(&h, "Your answer").top());
    assert!(!rect_of(&h, "Suggestion 1.").intersects(rect_of(&h, "Send")));
    assert!(!rect_of(&h, "Suggestion 1.").intersects(rect_of(&h, "Confirm all open lines")));
    type_into_focused(&mut h, "2. hello");
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::J);
    h.run_ok();
    assert_eq!(input_text(&h), "2. hello\n");
}

#[test]
fn cards_and_the_board_use_titles_even_in_action_menus() {
    let env = Env::new();
    let mut h = finished_plan(&env);
    let check = |h: &egui_kittest::Harness<'_, prism_egui::App>| {
        for id in ["T01", "T02", "T03"] {
            assert!(
                h.query_all_by_label_contains(id).next().is_none(),
                "visible ticket id {id}"
            );
        }
    };
    check(&h);
    click(&mut h, "Card actions Tags");
    click(&mut h, "Hold");
    check(&h);
    click(&mut h, "Board");
    wait_until(&mut h, "board", |h| has(h, "Card Tags"));
    check(&h);
    click(&mut h, "More actions for Tags");
    assert!(has(&h, "Edit in the plan"));
    check(&h);
}

/// The desktop review set. These are real holder states, including the size guard.
#[test]
fn house_style_at_1100_pixels() {
    let env = Env::new();
    env.init_workspace();
    env.sign_in();
    let mut cfg = env.config(true);
    cfg.pick_files = std::sync::Arc::new(|| {
        ["sheet.pdf", "part.png", "spec.docx"]
            .map(|name| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../prism-core/tests/fixtures/attachments")
                    .join(name)
            })
            .to_vec()
    });
    let mut h = env.sized(cfg, (1100., 800.));
    wait_until(&mut h, "message", |h| has(h, "Message"));
    send_msg(&mut h, "Check the garden planner");
    wait_until(&mut h, "idle", |h| {
        has(h, "echo Check the garden planner") && !h.state().chat_busy()
    });
    shot_both(&mut h, "house-idle");
    send_msg(&mut h, "stream");
    wait_until(&mut h, "writing", |h| has(h, "Half an answer"));
    shot_both(&mut h, "house-running");
    std::fs::write(env.path("t/tokens"), "100001").unwrap();
    std::fs::write(env.path("t/go-on"), "").unwrap();
    wait_until(&mut h, "size guard", |h| has(h, "Stop here"));
    assert!(has(&h, "Size limit"));
    shot_both(&mut h, "house-needs-you");
    click(&mut h, "Stop here");
    click(&mut h, "Settings");
    click(&mut h, "Models & effort section");
    shot_both(&mut h, "house-settings");
    click(&mut h, "Chat");
    click(&mut h, "Attach");
    wait_until(&mut h, "files", |h| has(h, "Remove spec.docx"));
    type_into(&mut h, "Message", "Compare the plans in these documents.");
    shot_both(&mut h, "house-attachments");
}

#[test]
fn runs_keep_step_keys_and_token_counts_out_of_the_table() {
    let env = Env::new();
    let mut h = open_main(&env);
    let runs = env.ws_root().join(".prism/runs");
    std::fs::create_dir_all(&runs).unwrap();
    let line =
        dispatch_line("private_model_418", 0.1, None).replacen('{', r#"{"agent":"tdd-red","#, 1);
    std::fs::write(runs.join("dispatches.jsonl"), line).unwrap();
    click(&mut h, "Runs");
    wait_until(&mut h, "record", |h| has(h, "Total $0.10 · 1 call"));
    for key in ["private_model_418", "tdd-red", "Tokens in / out"] {
        assert!(h.query_all_by_label_contains(key).next().is_none(), "{key}");
    }
    click(&mut h, "Writing tests");
    assert!(h
        .query_all_by_label_contains("100 in, 50 out")
        .next()
        .is_some());
}

#[test]
fn model_visibility_option_describes_what_it_hides() {
    let env = Env::new();
    let mut h = open_main(&env);
    click(&mut h, "Settings");
    click(&mut h, "Options section");
    assert!(has(&h, "Show model details"));
    assert!(h
        .query_all_by_label_contains("The chat picker stays visible")
        .next()
        .is_some());
}

#[test]
fn choose_harness_before_model_and_effort() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::new();
    let bin = env.ws_root().join("fake-codex");
    std::fs::write(&bin,r#"#!/bin/sh
[ "$*" = "debug models" ] || exit 1
echo '{"models":[{"slug":"swift","display_name":"Swift","supported_reasoning_levels":["low","ultra"]}]}'
"#).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("PRISM_CODEX_BIN", &bin);
    let mut h = open_main(&env);
    click(&mut h, "Model and effort: Auto · Default");
    click(&mut h, "This chat's harness");
    click(&mut h, "Codex");
    click(&mut h, "This chat's model");
    wait_until(&mut h, "discovered chat model", |h| has(h, "Swift · Codex"));
    click(&mut h, "Swift · Codex");
    h.key_press(egui::Key::Enter);
    h.run_ok();
    assert!(has(&h, "Model and effort: Swift · Codex · Default"));
    shot(&mut h, "94-discovered-chat");
    click(&mut h, "Settings");
    click(&mut h, "Models & effort section");
    wait_until(&mut h, "page", |h| has(h, "Chat model"));
    click(&mut h, "Chat harness");
    click(&mut h, "Codex");
    wait_until(&mut h, "list", |h| has(h, "Chat model"));
    click(&mut h, "Chat model");
    click(&mut h, "Swift · Codex");
    wait_until(&mut h, "saved", |_| toml_of(&env).contains("codex:swift"));
    click(&mut h, "Chat effort");
    assert!(!has(&h, "Maximum"));
    click(&mut h, "Ultra");
    wait_until(&mut h, "saved", |_| {
        toml_of(&env).contains("effort = \"ultra\"")
    });
    std::env::remove_var("PRISM_CODEX_BIN");
}

/// A text PDF of `pages` pages built by hand (page N says "Section N").
fn text_pdf(pages: usize) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        String::new(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut kids = vec![];
    for n in 1..=pages {
        let content = format!("BT /F1 12 Tf 72 720 Td (Page {n} Section {n} of the board) Tj ET");
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ));
        let page = objects.len() + 1;
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            page - 1
        ));
        kids.push(format!("{page} 0 R"));
    }
    objects[1] = format!(
        "<< /Type /Pages /Kids [{}] /Count {pages} >>",
        kids.join(" ")
    );
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![];
    for (i, o) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for o in offsets {
        out.extend(format!("{o:010} 00000 n \n").bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .bytes(),
    );
    out
}

#[test]
fn a_message_waits_for_a_converting_file_and_stop_cancels_the_conversion() {
    let env = Env::new();
    env.init_workspace();
    env.sign_in();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    let drop = |h: &mut egui_kittest::Harness<'static, prism_egui::App>, pages| {
        h.input_mut().dropped_files.push(egui::DroppedFile {
            name: "manual.pdf".into(),
            bytes: Some(text_pdf(pages).into()),
            ..Default::default()
        });
    };
    // Slow enough to watch: 20 ms a page.
    std::env::set_var("PRISM_TEST_PAGE_MS", "20");
    drop(&mut h, 400);
    wait_until(&mut h, "converting chip", |h| {
        h.query_by_label_contains("Converting… page").is_some()
    });
    shot(&mut h, "chat-attachment-converting");
    send_msg(&mut h, "summarise");
    wait_until(&mut h, "waiting chip", |h| {
        h.query_by_label_contains("sends when done").is_some()
    });
    assert!(!env.t("order.log").contains("summarise"));
    shot(&mut h, "chat-attachment-waiting");
    click(&mut h, "Stop converting");
    wait_until(&mut h, "stopped chip", |h| has(h, "Conversion stopped."));
    shot(&mut h, "chat-attachment-stopped");
    assert!(!env.t("order.log").contains("summarise"));
    assert!(h.query_by_label_contains("sends when done").is_none());
    click(&mut h, "Remove manual.pdf");

    drop(&mut h, 150);
    wait_until(&mut h, "chip", |h| has(h, "Remove manual.pdf"));
    send_msg(&mut h, "summarise");
    wait_until(&mut h, "sent after the conversion", |_| {
        env.t("order.log").contains("summarise")
    });
    let log = env.t("order.log");
    assert!(
        log.contains("document 1 (150 pages)") && log.contains("prism docs search"),
        "{log}"
    );
}

#[test]
fn text_typed_while_a_chat_starts_comes_back_after_the_window_closes() {
    use prism_core::detached;
    let env = Env::new();
    env.init_workspace();
    env.sign_in();
    let ws = env.ws();
    let cfg = prism_core::config::Config::load(&ws).unwrap();
    let chat = prism_core::topics::Topics::open(&ws, &cfg.topics, &cfg.backend, None)
        .unwrap()
        .index
        .chat;
    let lock = detached::lock(&detached::chat_lock(&ws, &chat), std::time::Duration::ZERO)
        .unwrap()
        .unwrap();
    let settings =
        serde_json::json!({"reduced_motion":true,"chats":{(ws.root.display().to_string()):chat}});
    std::fs::write(env.path("config/settings.json"), settings.to_string()).unwrap();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    // The chat is still starting: the message waits, and the window closes.
    send_msg(&mut h, "do not lose me");
    assert!(!h.state().chat_ready());
    h.run();
    drop(h);
    drop(lock);
    let saved = std::fs::read_to_string(env.path("config/settings.json")).unwrap();
    assert!(saved.contains("do not lose me"), "{saved}");
    // Reopen: the words are back in the message box.
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main again", |h| h.state().stage_name() == "main");
    wait_until(&mut h, "the draft", |h| {
        h.state().chat_input_text() == "do not lose me"
    });
}

// ---------------------------------------------------------------- the sidebar's project level

#[test]
fn the_sidebar_has_a_project_level_with_state_and_other_projects_open_from_it() {
    let env = Env::new();
    let chat = two_topic_chat(&env);
    env.sign_in();
    // A second project of this computer, known to the registry.
    let other = env.path("orchard");
    std::fs::create_dir_all(&other).unwrap();
    prism_core::init::init(&other).unwrap();
    prism_core::registry::Registry::at(&env.path("state"))
        .touch_at(
            &prism_core::registry::Entry::local(other.display().to_string()),
            1000,
        )
        .unwrap();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "listed", |h| {
        has(h, "Open chat let us plan the garden")
    });
    wait_until(&mut h, "the other project", |h| {
        has(h, "Open project orchard")
    });
    let rows = h.state().tree_rows();
    // Project, then its chat, then the other project, each with a state word.
    assert_eq!(rows[0], ("ws".to_string(), "Idle".to_string()), "{rows:?}");
    assert!(
        rows.iter()
            .any(|(t, s)| t == "let us plan the garden" && s == "Idle"),
        "{rows:?}"
    );
    assert!(rows.iter().any(|(t, _)| t == "orchard"), "{rows:?}");
    assert!(!rows.iter().any(|(t, _)| t.contains(&chat)), "{rows:?}");
    shot(&mut h, "09-project-level");
    // Folding the project hides its chats; the choice is remembered.
    click(&mut h, "Project ws");
    wait_until(&mut h, "folded", |h| {
        !has(h, "Open chat let us plan the garden")
    });
    let saved = std::fs::read_to_string(env.path("config/settings.json")).unwrap();
    assert!(saved.contains("false"), "{saved}");
    click(&mut h, "Project ws");
    wait_until(&mut h, "unfolded", |h| {
        has(h, "Open chat let us plan the garden")
    });
    // A click on the other project opens it.
    click(&mut h, "Open project orchard");
    wait_until(&mut h, "orchard is open", |h| has(h, "Project orchard"));
    assert_eq!(h.state().tree_rows()[0].0, "orchard");
}

#[test]
fn dashboard_cards_of_same_named_projects_name_their_folder() {
    let env = Env::new();
    let _chat = two_topic_chat(&env);
    env.sign_in();
    let mut dirs = Vec::new();
    for parent in ["north", "south", "lone"] {
        let d = env
            .path(parent)
            .join(if parent == "lone" { "pear" } else { "orchard" });
        std::fs::create_dir_all(&d).unwrap();
        prism_core::init::init(&d).unwrap();
        prism_core::registry::Registry::at(&env.path("state"))
            .touch_at(
                &prism_core::registry::Entry::local(d.display().to_string()),
                1000,
            )
            .unwrap();
        dirs.push(d);
    }
    let mut h = env.sized(env.config(true), (1440.0, 900.0));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    click(&mut h, "Dashboard");
    // Each same-named card carries its own folder in its accessible name.
    for d in &dirs[..2] {
        let want = format!("Open project orchard ({}), ", prism_egui::fmt::home_path(d));
        wait_until(&mut h, "a clashing card", |h| {
            h.query_by_label_contains(&want).is_some()
        });
    }
    // A name nobody else has stays plain.
    wait_until(&mut h, "the lone card", |h| {
        h.query_by_label_contains("Open project pear, ").is_some()
    });
    assert!(h.query_by_label_contains("Open project pear (").is_none());
}

// ---------------------------------------------------------------- the Files screen

fn git_in(dir: &std::path::Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?}");
}

#[test]
fn the_files_screen_browses_opens_a_file_and_shows_what_changed() {
    let env = Env::new();
    env.sign_in();
    let root = env.ws_root();
    std::fs::create_dir_all(&root).unwrap();
    prism_core::init::init(&root).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(root.join("notes.md"), "plant tulips\n").unwrap();
    std::fs::write(root.join("page.html"), "<h1>hi</h1>\n").unwrap();
    std::fs::write(root.join(".gitignore"), ".prism/\n").unwrap();
    git_in(&root, &["init", "-q"]);
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-q", "-m", "first commit"]);
    std::fs::write(
        root.join("src/main.rs"),
        "fn main() { println!(\"hello\"); }\n",
    )
    .unwrap();
    std::fs::write(root.join("fresh.txt"), "brand new\n").unwrap();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    click(&mut h, "Files");
    wait_until(&mut h, "the tree", |h| has(h, "Folder src"));
    assert!(has(&h, "File notes.md"));
    // The project's own hidden folder is ignored, so it is not listed.
    assert!(!has(&h, "Folder .prism"));
    click(&mut h, "Folder src");
    wait_until(&mut h, "the folder's files", |h| has(h, "File main.rs"));
    click(&mut h, "File main.rs");
    wait_until(&mut h, "the file's text", |h| {
        h.query_by_label_contains("println!").is_some()
    });
    shot(&mut h, "10-files-viewer");
    assert!(
        h.query_by_label("Open in your browser").is_none(),
        "only an HTML file offers the browser"
    );
    click(&mut h, "Back");
    wait_until(&mut h, "the tree again", |h| has(h, "Folder src"));
    // An HTML file opens in the system browser, and the button says so.
    click(&mut h, "File page.html");
    wait_until(&mut h, "the html text", |h| {
        h.query_by_label_contains("<h1>").is_some()
    });
    assert!(has(&h, "Open in your browser"));
    click(&mut h, "Back");
    wait_until(&mut h, "the tree after html", |h| has(h, "Folder src"));
    // Search by name.
    type_into(&mut h, "Search files by name", "notes");
    wait_until(&mut h, "the hit", |h| {
        has(h, "File notes.md") && !has(h, "Folder src")
    });
    // Changes: the edited and the new file, and the commit.
    click(&mut h, "Show changes");
    wait_until(&mut h, "changes", |h| has(h, "Changed: src/main.rs"));
    assert!(has(&h, "New: fresh.txt"));
    assert!(has(&h, "Commit: first commit"));
    click(&mut h, "Changed: src/main.rs");
    wait_until(&mut h, "the diff", |h| {
        h.query_by_label("Back").is_some()
            && h.query_all_by_label_contains("println!").next().is_some()
    });
    shot(&mut h, "11-files-diff");
}

// ---------------------------------------------------------------- lists that grow fold

#[test]
fn a_long_list_of_rules_shows_the_first_few_and_folds_the_rest() {
    let env = Env::new();
    let mut h = open_main(&env);
    let rules: String = (1..=11).map(|n| format!("- rule number {n}\n")).collect();
    std::fs::write(env.ws_root().join(".prism/memory.md"), rules).unwrap();
    click(&mut h, "Settings");
    wait_until(&mut h, "settings", |h| has(h, "Reload everything"));
    click(&mut h, "Rules we keep section");
    wait_until(&mut h, "the first rules", |h| has(h, "Delete rule 1"));
    assert!(has(&h, "Delete rule 8"));
    assert!(!has(&h, "Delete rule 9"), "the ninth rule starts folded");
    click(&mut h, "3 more");
    wait_until(&mut h, "the rest", |h| has(h, "Delete rule 11"));
}

#[test]
fn a_long_run_history_folds_its_oldest_calls_and_the_totals_fold_away() {
    let env = Env::new();
    let mut h = open_main(&env);
    std::fs::create_dir_all(env.ws_root().join(".prism/runs")).unwrap();
    let lines: String = (0..55)
        .map(|n| dispatch_line("claude-haiku-9-1", 0.01 + f64::from(n) / 1000.0, None))
        .collect();
    std::fs::write(env.ws_root().join(".prism/runs/dispatches.jsonl"), lines).unwrap();
    click(&mut h, "Runs");
    wait_until(&mut h, "the fold", |h| has(h, "Show 5 earlier calls"));
    wait_until(&mut h, "totals by model open", |h| {
        h.query_all_by_label_contains("Total for Haiku")
            .next()
            .is_some()
    });
    click(&mut h, "Show 5 earlier calls");
    wait_until(&mut h, "folded back", |h| {
        has(h, "Show only the newest calls")
    });
    click(&mut h, "Totals by model (1)");
    wait_until(&mut h, "totals folded", |h| {
        h.query_all_by_label_contains("Total for Haiku")
            .next()
            .is_none()
    });
}

// ---- Uncommitted changes: nothing starts on them ------------------------------------------

/// Commit the project as it is now (Prism's folder left out), so later edits are the person's.
fn commit_project(root: &std::path::Path) {
    std::fs::write(root.join(".gitignore"), ".prism/\n").unwrap();
    git_in(root, &["init", "-q"]);
    git_in(root, &["config", "user.name", "Person"]);
    git_in(root, &["config", "user.email", "person@example.com"]);
    git_in(root, &["add", "-A"]);
    git_in(root, &["commit", "-q", "-m", "start"]);
}

/// The newest commit with the person's default message (a run then makes its own on top).
fn last_commit(root: &std::path::Path) -> String {
    let o = std::process::Command::new("git")
        .args([
            "log",
            "-1",
            "--format=%s",
            "--name-only",
            "-F",
            "--grep=My changes before Prism's work",
        ])
        .current_dir(root)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    text.lines()
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_run_on_uncommitted_changes_asks_to_commit_them_first_then_starts() {
    let env = Env::new();
    env.init_workspace();
    let path = env.ws().config_path();
    let cfg = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        path,
        cfg.replace("fail_if_unavailable = true", "fail_if_unavailable = false"),
    )
    .unwrap();
    let root = env.ws_root();
    commit_project(&root);
    std::fs::write(root.join("notes.md"), "my notes\n").unwrap();
    let mut h = open_prepared(&env);
    click(&mut h, "Runs");
    wait_until(&mut h, "run box", |h| has(h, "Start a run"));
    std::fs::write(env.path("t/hook.1"), "touch built").unwrap();
    type_into(&mut h, "Check command for this run", "test -f built");
    type_into(&mut h, "What the run should do", "make it build");
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "the card", |h| has(h, "Commit my changes first"));
    assert!(has(&h, "Commit first") && has(&h, "The run did not start"));
    assert!(has(&h, "notes.md"), "the card names the file");
    assert!(has(&h, "Cancel"));
    assert!(!env.path("t/prompt.1").exists(), "no agent was called");
    shot_both(&mut h, "runs-commit-first");
    click(&mut h, "Cancel");
    wait_until(&mut h, "the card is gone", |h| {
        !has(h, "Commit my changes first")
    });
    assert_eq!(
        std::fs::read_to_string(root.join("notes.md")).unwrap(),
        "my notes\n"
    );
    assert!(!env.path("t/prompt.1").exists());
    // Start again, then commit first: one commit of exactly that file, and the run goes on.
    click(&mut h, "Start");
    wait_until(&mut h, "the card again", |h| {
        has(h, "Commit my changes first")
    });
    click(&mut h, "Commit my changes first");
    wait_until(&mut h, "done", |h| {
        h.query_by_label_contains("Done: the check passed.")
            .is_some()
    });
    assert_eq!(
        last_commit(&root),
        "My changes before Prism's work\nnotes.md"
    );
}

/// The window's runner: ScriptRunner's cards, with the real refusal between cards; T01's run
/// leaves a file of the person's behind (saved while it ran).
struct PersonEdits {
    inner: prism_core::build::ScriptRunner,
    root: std::path::PathBuf,
}

impl prism_core::build::Runner for PersonEdits {
    fn prepare(&mut self, branch: &str) -> anyhow::Result<()> {
        prism_core::gitguard::require_clean(&self.root)?;
        self.inner.prepare(branch)
    }
    fn run(
        &mut self,
        card: &prism_core::plan::Ticket,
        ctl: &prism_core::build::Ctl,
        lock: &prism_core::runstate::RunLock,
    ) -> anyhow::Result<prism_core::build::Verdict> {
        if card.id == "T01" && !self.root.join("later.md").exists() {
            std::fs::write(self.root.join("later.md"), "saved while it ran\n").unwrap();
        }
        self.inner.run(card, ctl, lock)
    }
    fn changed_lines(&mut self) -> anyhow::Result<u64> {
        self.inner.changed_lines()
    }
    fn commit(
        &mut self,
        card: &prism_core::plan::Ticket,
    ) -> anyhow::Result<prism_core::build::Commit> {
        self.inner.commit(card)
    }
    fn discard(&mut self) -> anyhow::Result<()> {
        self.inner.discard()
    }
    fn split(
        &mut self,
        plan: &mut prism_core::plan::Plan,
        id: &str,
    ) -> anyhow::Result<Vec<prism_core::plan::Ticket>> {
        self.inner.split(plan, id)
    }
    fn roll_in(
        &mut self,
        plan: &mut prism_core::plan::Plan,
        said: &str,
    ) -> anyhow::Result<prism_core::build::RollIn> {
        self.inner.roll_in(plan, said)
    }
    fn require_clean(&mut self) -> anyhow::Result<()> {
        prism_core::gitguard::require_clean(&self.root)
    }
}

#[test]
fn a_build_on_uncommitted_changes_asks_first_and_stops_again_for_an_edit_made_while_it_ran() {
    use prism_core::cards::Status;
    let env = Env::new();
    let root = env.ws_root();
    let r2 = root.clone();
    prism_core::build::set_runner_factory(Some(std::sync::Arc::new(move |_ws| {
        Ok(Box::new(PersonEdits {
            inner: prism_core::build::ScriptRunner::default(),
            root: r2.clone(),
        }))
    })));
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            prism_core::build::set_runner_factory(None);
        }
    }
    let _reset = Reset;
    let mut h = finished_plan(&env);
    wait_until(&mut h, "idle", |h| !h.state().plan_busy());
    commit_project(&root);
    std::fs::write(root.join("notes.md"), "my notes\n").unwrap();
    click(&mut h, "Build");
    wait_until(&mut h, "the card", |h| has(h, "Commit my changes first"));
    assert!(has(&h, "The build did not start") && has(&h, "notes.md"));
    assert_eq!(plan_of(&env).card("T01").status, Status::NotStarted);
    shot_both(&mut h, "build-commit-first");
    click(&mut h, "Cancel");
    wait_until(&mut h, "gone", |h| !has(h, "Commit my changes first"));
    assert!(plan_of(&env)
        .build_order()
        .iter()
        .all(|t| plan_of(&env).card(&t.id).status == Status::NotStarted));
    click(&mut h, "Build");
    wait_until(&mut h, "the card again", |h| {
        has(h, "Commit my changes first")
    });
    click(&mut h, "Commit my changes first");
    // The build runs; a file saved while T01 ran stops it before the next card, with the card.
    wait_until(&mut h, "stopped on the person's file", |h| {
        has(h, "later.md") && has(h, "Commit my changes first")
    });
    assert_eq!(
        last_commit(&root),
        "My changes before Prism's work\nnotes.md"
    );
    assert!(h
        .query_by_label_contains("some files have changes nobody committed")
        .is_some());
    click(&mut h, "Commit my changes first");
    wait_until(&mut h, "finished", |h| {
        h.query_by_label_contains("The build is finished").is_some()
    });
    assert_eq!(
        last_commit(&root),
        "My changes before Prism's work\nlater.md"
    );
}

#[test]
fn settings_document_models_show_each_role_and_take_a_custom_file() {
    let env = Env::new();
    env.init_workspace();
    env.sign_in();
    // An empty model cache, not this computer's; no models beside the test program.
    std::env::set_var("PRISM_MODELS_CACHE", env.path("models-cache"));
    let mine = env.path("my-table.safetensors");
    std::fs::write(&mine, b"mine").unwrap();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::K);
    h.run_ok();
    h.event(egui::Event::Text("Settings: Document models".into()));
    h.run_ok();
    click(&mut h, "Run command Settings: Document models");
    wait_until(&mut h, "the roles", |h| has(h, "Table structure"));
    for role in [
        "Text detection (OCR)",
        "Text recognition (OCR)",
        "Page layout",
    ] {
        assert!(has(&h, role), "{role}");
    }
    assert!(has(&h, "Missing"));
    assert!(has(&h, "Download the missing models (348 MB)"));
    assert!(
        has(&h, "Download Page layout"),
        "each missing role offers its download"
    );
    shot(&mut h, "settings-document-models");
    click(&mut h, "Use my own model for Table structure");
    h.run_ok();
    type_into(
        &mut h,
        "Custom model for Table structure",
        &mine.display().to_string(),
    );
    click(&mut h, "Save");
    wait_until(&mut h, "the custom file", |h| has(h, "Your model"));
    assert!(has(&h, "Your own model, used as given (no checksum)."));
    let text = std::fs::read_to_string(prism_core::userprefs::user_file()).unwrap();
    assert!(text.contains("[documents]"), "{text}");
    click(&mut h, "Use the default for Table structure");
    wait_until(&mut h, "back to the default", |h| !has(h, "Your model"));
    std::env::remove_var("PRISM_MODELS_CACHE");
}

// ---------------------------------------------------------------- several live chats

/// The state word of the chat row called `title` in the tree, as last painted.
fn row_state(h: &egui_kittest::Harness<'static, prism_egui::App>, title: &str) -> Option<String> {
    h.state()
        .tree_rows()
        .into_iter()
        .find(|(t, _)| t == title)
        .map(|(_, s)| s)
}

/// Chat "stream" writes half its answer and waits for `t/go-on`; then a new chat is on screen.
fn stream_then_new_chat(env: &Env) -> egui_kittest::Harness<'static, prism_egui::App> {
    let mut h = open_main(env);
    send_msg(&mut h, "stream");
    wait_until(&mut h, "A writes", |h| {
        h.query_by_label_contains("Half an answer").is_some()
    });
    wait_until(&mut h, "A listed", |h| has(h, "Open chat stream"));
    click(&mut h, "New chat");
    wait_until(&mut h, "a new chat on screen", |h| {
        h.query_by_label_contains("Half an answer").is_none()
    });
    h
}

#[test]
fn a_chat_keeps_running_while_another_is_on_screen_and_shows_its_answer_once() {
    let env = Env::new();
    let mut h = stream_then_new_chat(&env);
    // A goes on out of sight, and the tree says so in yellow.
    wait_until(&mut h, "A running in the tree", |h| {
        row_state(h, "stream").as_deref() == Some("Running")
    });
    send_msg(&mut h, "hello");
    wait_until(&mut h, "B answered", |h| {
        has(h, "echo hello") && !h.state().chat_busy()
    });
    assert_eq!(row_state(&h, "stream").as_deref(), Some("Running"));
    std::fs::write(env.path("t/go-on"), "").unwrap();
    wait_until(&mut h, "A finished away", |h| {
        row_state(h, "stream").as_deref() == Some("Idle")
    });
    // B's holder client is the only one on screen: A's answer never showed here.
    assert!(h.query_by_label_contains("Half an answer").is_none());
    click(&mut h, "Open chat stream");
    wait_until(&mut h, "A's whole answer", |h| {
        has(h, "Half an answer, and the rest.")
    });
    assert_eq!(
        h.query_all_by_label("Half an answer, and the rest.")
            .count(),
        1
    );
    assert!(!has(&h, "echo hello"));
    assert!(!h.state().chat_busy());
    // A's own holder answers its next message: it was live all along, never started again.
    send_msg(&mut h, "again");
    wait_until(&mut h, "A answered again", |h| {
        has(h, "echo again") && !h.state().chat_busy()
    });
    assert_eq!(env.t("starts").trim(), "2", "one claude per chat");
    assert_eq!(
        h.query_all_by_label("Half an answer, and the rest.")
            .count(),
        1
    );
}

#[test]
fn a_chat_away_that_needs_you_turns_red_in_the_tree() {
    let env = Env::new();
    let mut h = stream_then_new_chat(&env);
    send_msg(&mut h, "slow");
    wait_until(&mut h, "B works", |h| has(h, "Ran a command: ls"));
    // A's turn ends over the size limit while B is on screen: A asks the person.
    std::fs::write(env.path("t/tokens"), "100001").unwrap();
    std::fs::write(env.path("t/go-on"), "").unwrap();
    wait_until(&mut h, "A needs you in the tree", |h| {
        row_state(h, "stream").as_deref() == Some("Needs you")
    });
    wait_until(&mut h, "B running in the tree", |h| {
        row_state(h, "slow").as_deref() == Some("Running")
    });
    assert_eq!(h.state().tree_rows()[0].1, "Needs you", "the project row");
    // The question waits in its own chat, not on the one on screen.
    assert!(!has(&h, "Stop here"));
    shot(&mut h, "multichat-running-and-needs-you");
    std::fs::remove_file(env.path("t/tokens")).unwrap();
    send_msg(&mut h, "more");
    wait_until(&mut h, "B answered", |h| {
        has(h, "handled slow and more") && !h.state().chat_busy()
    });
    click(&mut h, "Open chat stream");
    wait_until(&mut h, "A's question", |h| has(h, "Stop here"));
    assert_eq!(row_state(&h, "stream").as_deref(), Some("Needs you"));
}

#[test]
fn switching_back_and_forth_between_live_chats_repeats_nothing() {
    let env = Env::new();
    let mut h = open_main(&env);
    send_msg(&mut h, "first");
    wait_until(&mut h, "A answered", |h| {
        has(h, "echo first") && !h.state().chat_busy()
    });
    wait_until(&mut h, "A listed", |h| has(h, "Open chat first"));
    click(&mut h, "New chat");
    wait_until(&mut h, "B on screen", |h| !has(h, "echo first"));
    send_msg(&mut h, "second");
    wait_until(&mut h, "B answered", |h| {
        has(h, "echo second") && !h.state().chat_busy()
    });
    wait_until(&mut h, "B listed", |h| has(h, "Open chat second"));
    let once = |h: &egui_kittest::Harness<'static, prism_egui::App>, text: &str| {
        assert_eq!(h.query_all_by_label(text).count(), 1, "{text}");
    };
    for _ in 0..3 {
        click(&mut h, "Open chat first");
        wait_until(&mut h, "A", |h| has(h, "echo first"));
        for _ in 0..5 {
            h.step();
        }
        once(&h, "echo first");
        assert!(!has(&h, "echo second"));
        click(&mut h, "Open chat second");
        wait_until(&mut h, "B", |h| has(h, "echo second"));
        for _ in 0..5 {
            h.step();
        }
        once(&h, "echo second");
        assert!(!has(&h, "echo first"));
    }
    click(&mut h, "Open chat first");
    wait_until(&mut h, "A", |h| has(h, "echo first"));
    send_msg(&mut h, "third");
    wait_until(&mut h, "A answered again", |h| {
        has(h, "echo third") && !h.state().chat_busy()
    });
    once(&h, "echo first");
    once(&h, "echo third");
}

#[test]
fn the_header_counts_a_chat_away_that_needs_you_and_opens_it() {
    let env = Env::new();
    let mut h = stream_then_new_chat(&env);
    send_msg(&mut h, "hello");
    wait_until(&mut h, "B answered", |h| {
        has(h, "echo hello") && !h.state().chat_busy()
    });
    // A's turn ends over the size limit while B is on screen.
    std::fs::write(env.path("t/tokens"), "100001").unwrap();
    std::fs::write(env.path("t/go-on"), "").unwrap();
    wait_until(&mut h, "the badge counts A", |h| has(h, "Needs you 1"));
    // The header names the chat and its reason, red, though the card is not on screen.
    assert!(h.query_by_label_contains("stream: ").is_some());
    assert!(has(&h, "Choose") && !has(&h, "Stop here"));
    shot(&mut h, "multichat-header-needs-you");
    click(&mut h, "Needs you 1");
    wait_until(&mut h, "A with its card", |h| has(h, "Stop here"));
    assert!(!has(&h, "echo hello"));
    // From B again, the header's Choose goes to A too.
    click(&mut h, "Open chat hello");
    wait_until(&mut h, "B", |h| has(h, "echo hello"));
    assert!(has(&h, "Needs you 1"));
    click(&mut h, "Choose");
    wait_until(&mut h, "A again", |h| has(h, "Stop here"));
}
