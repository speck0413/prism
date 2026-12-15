//! Included by chat.rs so we can feed events directly without starting a holder.
use super::*;
use crate::markdown::PARSES;
use egui_kittest::{kittest::Queryable, Harness};

/// A scratch folder that stays gone. Background threads (a staged attachment's conversion, the
/// discard of an abandoned draft) can write into it after the window closes, so removal repeats
/// until nothing comes back.
struct Scratch(Option<tempfile::TempDir>);
impl Scratch {
    fn path(&self) -> &std::path::Path {
        self.0.as_ref().unwrap().path()
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let dir = self.0.take().unwrap();
        let path = dir.path().to_path_buf();
        let start = std::time::Instant::now();
        let mut quiet = 0;
        while quiet < 10 && start.elapsed() < std::time::Duration::from_secs(10) {
            let _ = std::fs::remove_dir_all(&path);
            quiet = if path.exists() { 0 } else { quiet + 1 };
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        drop(dir);
    }
}

fn chat(count: usize) -> (Scratch, Harness<'static, App>) {
    build_chat(count, false)
}

fn build_chat(count: usize, render: bool) -> (Scratch, Harness<'static, App>) {
    let dir = Scratch(Some(tempfile::tempdir().unwrap()));
    let root = dir.path().join("Garden");
    std::fs::create_dir(&root).unwrap();
    prism_core::init::init(&root).unwrap();
    let mut cfg = crate::AppConfig::production();
    cfg.workspace = Some(root);
    cfg.config_dir = dir.path().join("config");
    cfg.registry = prism_core::registry::Registry::at(dir.path());
    cfg.host_remote = false;
    cfg.cli = None;
    let builder = Harness::builder().with_size(egui::vec2(1100., 800.));
    let builder = if render { builder.wgpu() } else { builder };
    let mut h = builder.build_eframe(|cc| {
        let mut app = App::new(&cc.egui_ctx, cfg);
        app.skipped_sign_in = true;
        app.auth = Some(crate::auth::Status::SignedIn);
        app.show_main(crate::app::Main::Chat);
        app.chat.conn = Conn::Starting;
        for n in 1..=count / 2 {
            app.chat.items.push(Item::User {
                files: vec![],
                text: format!("What should I plant in bed {n}?"),
                cid: None,
                queued: false,
                when: "10:15".into(),
                turn: None,
            });
            app.chat.items.push(saved_row(
                &format!("tools-{n}"),
                &[("Read".into(), "garden.md".into())],
                None,
            ));
            let text = format!(
                "For **bed {n}**, try basil next to the tomatoes.\n\n\
                 Keep the soil moist and leave room for airflow."
            );
            app.chat.items.push(Item::Assistant {
                text,
                when: "10:16".into(),
            });
        }
        app
    });
    // App::new starts a real `claude auth status` on a thread. Let its answer land before pinning
    // the sign-in, or a machine with its own `claude` signed out would overwrite it mid-test.
    for _ in 0..500 {
        h.step();
        if !h.state().auth_inflight {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    h.state_mut().auth = Some(crate::auth::Status::SignedIn);
    // The project list was made while the real answer (signed out, on a machine with its own
    // `claude`) was in force, so its state says "Needs you". List again with the pinned sign-in.
    for _ in 0..500 {
        if h.state_mut().dash.forget_list() {
            break;
        }
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    for _ in 0..500 {
        h.step();
        if h.state().dash.has_list() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    for _ in 0..6 {
        h.step();
    }
    assert!(h
        .query_all_by_label("Keep the soil moist and leave room for airflow.")
        .next()
        .is_some());
    (dir, h)
}

#[test]
fn only_changed_markdown_is_parsed() {
    let (_dir, mut h) = chat(6);
    PARSES.set(0);
    h.step();
    assert_eq!(PARSES.get(), 0);
    for piece in ["Hello", " there"] {
        h.state_mut().chat.partial.push_str(piece);
        h.step();
        h.step();
        assert_eq!(PARSES.get(), 1);
        PARSES.set(0);
    }
}

fn budget(count: usize) {
    PARSES.set(0);
    let (_dir, mut h) = chat(count);
    let initial = PARSES.get();
    h.state_mut().chat.partial.push_str("Still");
    for _ in 0..3 {
        h.step();
    }
    PARSES.set(0);
    // A full 800 px window holds at most 34 of these rows at 24 px each.
    // Allow a partial row at each edge and a second layout pass. The same
    // budget applies to either history, even on a busy test machine.
    const MAX_ROWS: usize = (34 + 2) * 2;
    let mut peak = 0;
    for _ in 0..30 {
        h.state_mut().chat.partial.push_str(" growing");
        rows::ROWS_DRAWN.set(0);
        h.step();
        let drawn = rows::ROWS_DRAWN.get();
        assert!(
            (1..=MAX_ROWS).contains(&drawn),
            "{count} messages: drew {drawn} rows"
        );
        peak = peak.max(drawn);
    }
    eprintln!("{count} messages, initial parses {initial}, up to {peak} rows per frame");
    assert!(initial < 20);
    assert_eq!(PARSES.get(), 30);
    assert!(h
        .query_all_by_label("What should I plant in bed 1?")
        .next()
        .is_none());
}

#[test]
fn five_hundred_messages() {
    budget(500);
}
#[test]
fn two_thousand_messages() {
    budget(2000);
}

#[test]
fn expanded_activity_only_builds_visible_tools() {
    let (_dir, mut h) = chat(2);
    let tools = (0..500)
        .map(|n| ("Bash".into(), format!("command {n}")))
        .collect::<Vec<_>>();
    let c = &mut h.state_mut().chat;
    c.items.push(saved_row("large", &tools, None));
    c.open_tools.insert("large".into());
    for _ in 0..5 {
        h.step();
    }
    assert!(h
        .query_all_by_label("Ran a command: command 499")
        .next()
        .is_some());
    assert!(h
        .query_all_by_label("Ran a command: command 0")
        .next()
        .is_none());
}

#[test]
fn selecting_only_lays_out_visible_turns() {
    let (_dir, mut h) = chat(2);
    let app = h.state_mut();
    let ws = app.ws().unwrap();
    let cfg = prism_core::config::Config::load(ws).unwrap();
    let mut topics = prism_core::topics::Topics::open(ws, &cfg.topics, &cfg.backend, None).unwrap();
    topics.message("First bed", 1);
    topics.turn_done("garden", 1, &[], "Start here", 2);
    let path = ws.root.join(prism_core::topics::topic_file_rel(
        &topics.index.chat,
        &topics.index.current,
    ));
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    for n in 2..=100 {
        writeln!(
            file,
            "\n## user\nBed {n}\n\n## assistant\nAnswer for bed {n}"
        )
        .unwrap();
    }
    app.chat.topics = Some(topics);
    app.chat.select = Some(Selection::default());
    for _ in 0..5 {
        h.step();
    }
    assert!(h.query_all_by_label("Select message 100").next().is_some());
    assert!(h.query_all_by_label("Select message 1").next().is_none());
}

fn wheel(h: &mut Harness<'_, App>, delta: f32) {
    h.event(egui::Event::PointerMoved(egui::pos2(770., 390.)));
    h.step();
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0., delta),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
    });
    for _ in 0..30 {
        h.step();
    }
}

fn has(h: &Harness<'_, App>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

#[test]
fn streaming_follows_the_end_until_scrolled_then_jump_pins_again() {
    let (_dir, mut h) = chat(100);
    let tail = "The last line";
    h.state_mut().chat.partial = format!("{}\n\n{tail}", "Basil\n\n".repeat(24));
    for _ in 0..5 {
        h.step();
    }
    assert!(h.get_by_label(tail).rect().bottom() <= h.get_by_label("Message").rect().top());
    assert!(!has(&h, "Jump to latest"));
    wheel(&mut h, 1400.);
    assert!(has(&h, "Jump to latest"));
    let anchor = h
        .query_all_by_label("Keep the soil moist and leave room for airflow.")
        .next()
        .unwrap()
        .rect();
    h.state_mut().chat.partial.push_str(&"\n\nMint".repeat(20));
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(
        anchor,
        h.query_all_by_label("Keep the soil moist and leave room for airflow.")
            .next()
            .unwrap()
            .rect()
    );
    h.get_by_label("Jump to latest").click();
    for _ in 0..6 {
        h.step();
    }
    assert!(!has(&h, "Jump to latest"));
    h.state_mut().chat.partial.push_str("\n\nAll done");
    for _ in 0..4 {
        h.step();
    }
    assert!(h.get_by_label("All done").rect().bottom() <= h.get_by_label("Message").rect().top());
}

#[test]
fn sending_from_history_returns_to_latest() {
    let (_dir, mut h) = chat(100);
    wheel(&mut h, 900.);
    assert!(!has(&h, "What should I plant in bed 50?"));
    h.state_mut().chat.input = "More ideas".into();
    h.state_mut().submit_chat();
    assert_eq!(h.state().chat.waiting.len(), 1);
    for _ in 0..5 {
        h.step();
    }
    assert!(has(&h, "What should I plant in bed 50?"));
    assert!(!has(&h, "Jump to latest"));
}

fn copied<'a>(h: &'a Harness<'_, App>) -> Option<&'a str> {
    h.output()
        .platform_output
        .commands
        .iter()
        .find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text.as_str()),
            _ => None,
        })
}

#[test]
fn drag_and_copy_questions_answers_and_code() {
    let (_dir, mut h) = chat(2);
    // Chat text must remain selectable even if ordinary UI captions aren't.
    h.ctx
        .global_style_mut(|style| style.interaction.selectable_labels = false);
    h.state_mut().chat.partial = "Water twice a week\n\n```rust\nlet water = 2;\n```".into();
    for _ in 0..4 {
        h.step();
    }
    for label in [
        "What should I plant in bed 1?",
        "Water twice a week",
        "let water = 2;",
    ] {
        let rect = h.get_by_label(label).rect();
        let start = rect.left_center() + egui::vec2(1., 0.);
        let end = rect.right_center() - egui::vec2(1., 0.);
        h.event(egui::Event::PointerMoved(start));
        h.drag_at(start);
        h.event(egui::Event::PointerMoved(rect.center()));
        h.event(egui::Event::PointerMoved(end));
        h.drop_at(end);
        h.step();
        // What eframe sends for Ctrl/Cmd+C.
        h.event(egui::Event::Copy);
        h.step();
        assert_eq!(copied(&h), Some(label));
    }
    h.get_by_label("Copy code").click();
    h.step();
    assert_eq!(copied(&h), Some("let water = 2;"));
}

#[test]
fn long_chat_in_both_themes() {
    let (_dir, mut h) = build_chat(2000, true);
    let c = &mut h.state_mut().chat;
    c.model = "Sonnet".into();
    let turns = [
        (998, "How much sun do tomatoes need?", "Give them **six to eight hours** of direct sunlight each day."),
        (999, "Can I grow herbs in the same bed?", "Yes. Plant basil along the sunny edge and leave space around each tomato stem."),
        (1000, "Show me the planting plan as a list.", "Here’s the plan for the south bed.\n\n```json\n[\"tomatoes\", \"basil\", \"marigolds\"]\n```")
    ];
    for (n, question, reply) in turns {
        if let Item::User { text, .. } = &mut c.items[3 * (n - 1)] {
            *text = question.into();
        }
        if let Item::Assistant { text, .. } = &mut c.items[3 * n - 1] {
            *text = reply.into();
        }
    }
    let dir = std::env::current_exe()
        .unwrap()
        .ancestors()
        .nth(3)
        .unwrap()
        .join("egui-shots");
    std::fs::create_dir_all(&dir).unwrap();
    for (theme, tag) in [(egui::Theme::Dark, "dark"), (egui::Theme::Light, "light")] {
        h.ctx.set_theme(theme);
        for _ in 0..8 {
            h.step();
        }
        assert!(has(&h, "Copy code"));
        let img = h.render().unwrap();
        assert_eq!(img.width(), 1100);
        img.save(dir.join(format!("long-chat-{tag}.png"))).unwrap();
    }
}

#[test]
fn selection_refreshes_when_the_holder_updates_the_topic() {
    let (_dir, mut h) = chat(2);
    let app = h.state_mut();
    let ws = app.ws().unwrap();
    let cfg = prism_core::config::Config::load(ws).unwrap();
    let mut topics = prism_core::topics::Topics::open(ws, &cfg.topics, &cfg.backend, None).unwrap();
    topics.message("First bed", 1);
    topics.turn_done("garden", 1, &[], "Start here", 2);
    let id = topics.index.chat.clone();
    app.chat.topics = prism_core::topics::Topics::open_chat(ws, &cfg.topics, &cfg.backend, &id);
    app.chat.select = Some(Selection::default());
    h.step();
    assert!(has(&h, "Select message 1"));
    topics.message("Second bed", 3);
    topics.turn_done("garden", 1, &[], "Next row", 4);
    h.state_mut().update_topics(&id, vec![]);
    h.step();
    assert!(has(&h, "Select message 2"));
}

#[test]
fn keyboard_jump_returns_to_the_latest_answer() {
    let (_dir, mut h) = chat(100);
    wheel(&mut h, 900.);
    assert!(has(&h, "Jump to latest"));
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::End);
    for _ in 0..6 {
        h.step();
    }
    assert!(has(&h, "What should I plant in bed 50?"));
    assert!(!has(&h, "Jump to latest"));
}

#[test]
fn only_a_handoff_keeps_the_header_working_between_turns() {
    let (_dir, mut h) = chat(2);
    for (status, expected) in [
        (Some("compacting"), "Idle"),
        (Some("writing"), "Working"),
        (None, "Idle"),
    ] {
        h.state_mut().on_chat_event(
            0,
            Event::Status {
                status: status.map(String::from),
            },
        );
        h.run_ok();
        assert!(has(&h, expected), "{status:?} should show {expected}");
    }
}

#[test]
fn changing_models_does_not_relabel_past_answers() {
    let (_dir, mut h) = chat(2);
    h.state_mut().chat.model_override = Some("qwen4".into());
    h.run_ok();
    assert!(has(&h, "Assistant"));
    assert_eq!(h.state().chat_hint(), "Ask about this project");
}

#[test]
fn paste_files_once_and_leave_text_paste_alone() {
    use egui::{Key, Modifiers};
    let (dir, mut h) = chat(2);
    let path = dir.path().join("sample.txt");
    std::fs::write(&path, "example").unwrap();
    h.state_mut().cfg.paste_files = std::sync::Arc::new(move || {
        vec![egui::DroppedFile {
            path: Some(path.clone()),
            ..Default::default()
        }]
    });
    h.get_by_label("Message").click();
    h.run_ok();
    h.key_press_modifiers(Modifiers::CTRL, Key::V);
    h.run_ok();
    assert_eq!(h.state().chat.files.len(), 1);
    // winit swallows the shortcut press when no text is offered. Ctrl may
    // already be up when V is released.
    let release = egui::Event::Key {
        key: Key::V,
        physical_key: Some(Key::V),
        pressed: false,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    h.event(release.clone());
    h.run_ok();
    assert_eq!(h.state().chat.files.len(), 2);
    h.key_press(Key::V);
    h.run_ok();
    assert_eq!(h.state().chat.files.len(), 2);
    h.event(egui::Event::Paste("file:///sample.txt".into()));
    h.run_ok();
    h.event(release);
    h.run_ok();
    assert_eq!(h.state().chat.files.len(), 3);
    assert!(h.state().chat.input.is_empty());
    h.state_mut().cfg.paste_files = std::sync::Arc::new(Vec::new);
    h.event(egui::Event::Paste("normal text".into()));
    h.run_ok();
    assert_eq!(h.state().chat.input, "normal text");
}

#[test]
fn unavailable_file_picker_leaves_the_window_usable() {
    let (_dir, mut h) = chat(2);
    let ui = std::thread::current().id();
    let (tx, rx) = std::sync::mpsc::channel();
    h.state_mut().cfg.pick_files = std::sync::Arc::new(move || {
        tx.send(std::thread::current().id()).unwrap();
        vec![]
    });
    h.get_by_label("Attach").click();
    h.run_ok();
    assert_ne!(
        ui,
        rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap()
    );
    for _ in 0..50 {
        h.step();
        if h.query_by_label_contains("drag and drop").is_some() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("missing paste and drop guidance");
}

#[test]
fn timed_out_pickers_offer_alternatives_and_ignore_late_choices() {
    use std::{sync::Arc, thread, time::Duration};
    for folder in [true, false] {
        let (dir, mut h) = chat(2);
        let late = dir.path().join("late.txt");
        std::fs::write(&late, "late").unwrap();
        h.state_mut().cfg.picker_wait = Duration::from_millis(20);
        if folder {
            let path = dir.path().to_owned();
            h.state_mut().cfg.pick_folder = Arc::new(move || {
                thread::sleep(Duration::from_millis(300));
                Some(path.clone())
            });
            h.state_mut().pick_folder();
        } else {
            h.state_mut().cfg.pick_files = Arc::new(move || {
                thread::sleep(Duration::from_millis(300));
                vec![late.clone()]
            });
            h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::O);
        }
        h.run_ok();
        thread::sleep(Duration::from_millis(350));
        h.run_ok();
        if folder {
            assert!(has(&h, "Folder path"));
        } else {
            assert!(h.state().chat.files.is_empty());
            assert!(h.query_by_label_contains("drag and drop").is_some());
        }
    }
}

#[test]
fn effort_click_survives_the_topic_bar_appearing() {
    // The holder started by choosing a model can send the first topics update
    // during either click, before the next frame handles the pointer events.
    for during in ["This chat's effort", "High"] {
        let (_dir, mut h) = chat(2);
        h.state_mut().chat.model_override = Some("sonnet".into());
        h.state_mut().chat.picker = Some("Model and effort");
        h.run_ok();
        for target in ["This chat's effort", "High"] {
            h.get_by_label(target).click();
            if target == during {
                let app = h.state_mut();
                let ws = app.ws().unwrap();
                let cfg = prism_core::config::Config::load(ws).unwrap();
                app.chat.topics = Some(
                    prism_core::topics::Topics::open(ws, &cfg.topics, &cfg.backend, None).unwrap(),
                );
            }
            h.run_ok();
        }
        assert_eq!(
            h.state().chat.effort_override.as_deref(),
            Some("high"),
            "{during}"
        );
    }
}

#[test]
fn an_open_tool_row_copies_its_input_and_output_in_full() {
    let (_dir, mut h) = chat(2);
    let long = "x".repeat(900);
    h.state_mut().chat.items.push(Item::Tool {
        id: "t1".into(),
        name: "Bash".into(),
        input: r#"{"command":"ls -la\necho done"}"#.into(),
        result: Some((false, long.clone(), 5000)),
    });
    h.state_mut().chat.open_tools.insert("t1".into());
    for _ in 0..4 {
        h.step();
    }
    h.get_by_label("Copy the Bash input").click();
    h.step();
    assert_eq!(copied(&h), Some("ls -la\necho done"));
    h.get_by_label("Copy the Bash output").click();
    h.step();
    assert_eq!(copied(&h), Some(long.as_str()));
    h.get_by_label("Copy the Bash input and output").click();
    h.step();
    assert_eq!(
        copied(&h),
        Some(format!("ls -la\necho done\n\n{long}").as_str())
    );
}

#[test]
fn tool_input_text_reads_like_the_web_app() {
    assert_eq!(tool_input_text("Bash", r#"{"command":"ls"}"#), "ls");
    assert_eq!(
        tool_input_text(
            "Edit",
            r#"{"file_path":"a","old_string":"x\ny","new_string":"z"}"#
        ),
        "- x\n- y\n+ z"
    );
    assert_eq!(
        tool_input_text("Write", r#"{"file_path":"a","content":"hi"}"#),
        "hi"
    );
    assert_eq!(tool_input_text("Read", "not json"), "not json");
}

#[test]
fn typing_at_offers_topics_and_the_chosen_one_travels_with_the_next_message() {
    use prism_core::topics::{Index, Thread};
    let (_dir, mut h) = chat(2);
    let ws = h.state().ws().unwrap().clone();
    Index {
        chat: "older".into(),
        threads: vec![Thread {
            id: "t1".into(),
            label: "garden plan".into(),
            messages: vec!["what to plant".into()],
            ..Thread::default()
        }],
        ..Index::default()
    }
    .save(&ws)
    .unwrap();
    h.state_mut().chat.input = "see @gar".into();
    for _ in 0..4 {
        h.step();
    }
    assert!(!has(&h, "No topic matches"));
    h.get_by_label_contains("@garden plan").click();
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(h.state().chat.input, "see ");
    assert_eq!(
        h.state().chat.refs,
        vec![("older/t1".to_string(), "garden plan".to_string())]
    );
    // The chip stays above the box until the message goes.
    assert!(has(&h, "@garden plan"));
    // A message on this computer carries it as `refs`; a slash command leaves it alone.
    let (tx, rx) = std::sync::mpsc::channel();
    h.state_mut().chat.conn = Conn::Local(tx);
    h.state_mut().local_line("/help");
    assert_eq!(h.state().chat.refs.len(), 1);
    assert!(rx.try_recv().unwrap().1.get("refs").is_none());
    h.state_mut().local_line("what did we plant?");
    let sent = rx.try_recv().unwrap();
    assert_eq!(sent.1["refs"], serde_json::json!(["older/t1"]));
    assert!(h.state().chat.refs.is_empty());
    // And a message on a host carries it in its send options.
    h.state_mut().chat.refs = vec![("older/t1".into(), "garden plan".into())];
    assert_eq!(h.state_mut().send_opts(false, None).refs, ["older/t1"]);
}

#[test]
fn an_at_word_with_no_match_says_so() {
    let (_dir, mut h) = chat(2);
    h.state_mut().chat.input = "@zzzz".into();
    for _ in 0..4 {
        h.step();
    }
    assert!(has(&h, "No topic matches"));
}

#[test]
fn project_and_chat_rows_show_running_and_needs_you() {
    let (_dir, mut h) = chat(2);
    let state = |h: &Harness<'static, App>| {
        let rows = h.state().tree_rows();
        (rows[0].1.clone(), h.state().chat_row_state("", true).word())
    };
    h.step();
    assert_eq!(state(&h), ("Idle".to_string(), "Idle"));
    h.state_mut().chat.working();
    h.step();
    assert_eq!(state(&h), ("Running".to_string(), "Running"));
    h.state_mut().chat.held_limit = Some("3 pm".into());
    h.step();
    assert_eq!(
        state(&h),
        ("Held by a usage limit".to_string(), "Held by a usage limit")
    );
    h.state_mut().chat.held_limit = None;
    // A run's guard stopped it: needs you, red, first.
    h.state_mut().chat.acts.asks.push(actions::Ask {
        id: "guard-1".into(),
        text: "Stopped by a guard".into(),
        choices: vec![],
        option: None,
    });
    h.step();
    assert_eq!(state(&h), ("Needs you".to_string(), "Needs you"));
}

#[test]
fn a_chat_away_takes_its_own_events_out_of_sight() {
    let (_dir, mut h) = chat(2);
    let app = h.state_mut();
    let gen = app.next_chat_gen();
    app.chat.gen = gen;
    app.reset_chat();
    // Live (starting here), so it went away instead of being dropped; its holder client reads
    // the flag and sends without a frame for each piece.
    assert_eq!(app.away.len(), 1);
    assert!(app.away[0].is_away() && !app.chat.is_away());
    let ask = Event::Ask {
        id: "guard-1".into(),
        text: "Stopped by a guard".into(),
        choices: vec![],
        option: None,
    };
    app.for_chat(gen, |a| a.on_chat_event(gen, ask));
    assert_eq!(app.away[0].guard_reason(), Some("Stopped by a guard"));
    assert!(app.chat.guard_reason().is_none() && app.chat.items.is_empty());
    // A connection no chat has any more reaches nothing.
    app.for_chat(gen + 100, |a| a.chat.notice("lost", true));
    assert!(app.chat.items.is_empty());
    assert_eq!(app.away[0].items.len(), 3);
    app.show_away(0, None);
    assert!(app.away.is_empty() && !app.chat.is_away());
    assert_eq!(app.chat.guard_reason(), Some("Stopped by a guard"));
}

#[test]
fn reopening_the_chat_on_screen_leaves_no_copy_away() {
    let (_dir, mut h) = chat(2);
    let app = h.state_mut();
    let ws = app.ws().unwrap().clone();
    let cfg = prism_core::config::Config::load(&ws).unwrap();
    let mut topics = prism_core::topics::Topics::open(&ws, &cfg.topics, "claude", None).unwrap();
    topics.message("plant tulips", prism_core::detached::now());
    let id = topics.index.chat.clone();
    app.chat.topics = Some(topics);
    app.open_saved_chat_at(&id, None);
    assert!(app.away.is_empty(), "the same chat is not kept twice");
    assert_eq!(app.current_chat_id(), Some(id));
}

#[test]
fn a_web_link_says_it_opens_in_your_browser() {
    use egui_kittest::kittest::NodeT;
    let (_dir, mut h) = chat(2);
    h.state_mut().chat.items.push(Item::Assistant {
        text: "The [report](https://example.com/report.html) or [mail us](mailto:a@example.com)."
            .into(),
        when: "10:16".into(),
    });
    h.state_mut().chat.jump_latest = true;
    let hover = |h: &mut Harness<'static, App>, link: &str| {
        for _ in 0..6 {
            h.step();
        }
        h.get_by_label(link).hover();
        // Tooltips wait a moment before they show.
        for _ in 0..60 {
            h.step();
        }
        h.query_by_label_contains("Open in your browser").map(|n| {
            let n = n.accesskit_node();
            n.label().or(n.value()).unwrap_or_default().to_string()
        })
    };
    let said = hover(&mut h, "Link report").expect("the plain label");
    assert!(said.contains("https://example.com/report.html"), "{said}");
    assert_eq!(hover(&mut h, "Link mail us"), None);
}
