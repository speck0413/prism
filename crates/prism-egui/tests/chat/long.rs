//! Included by chat.rs so we can feed events directly without starting a holder.
use super::*;
use crate::markdown::PARSES;
use egui_kittest::{kittest::Queryable, Harness};

fn chat(count: usize) -> (tempfile::TempDir, Harness<'static, App>) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Garden");
    std::fs::create_dir(&root).unwrap();
    prism_core::init::init(&root).unwrap();
    let mut cfg = crate::AppConfig::production();
    cfg.workspace = Some(root);
    cfg.config_dir = dir.path().join("config");
    cfg.registry = prism_core::registry::Registry::at(dir.path());
    cfg.host_remote = false;
    cfg.cli = None;
    let builder = Harness::builder().with_size(egui::vec2(1100., 800.)).wgpu();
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
    use std::time::{Duration, Instant};
    PARSES.set(0);
    let (_dir, mut h) = chat(count);
    let initial = PARSES.get();
    h.state_mut().chat.partial.push_str("Still");
    for _ in 0..3 {
        h.step();
    }
    PARSES.set(0);
    let mut frames = Vec::new();
    for _ in 0..30 {
        h.state_mut().chat.partial.push_str(" growing");
        let start = Instant::now();
        h.step();
        frames.push(start.elapsed());
    }
    frames.sort();
    eprintln!(
        "{count} messages, initial parses {initial}, median {:?}, p95 {:?}, max {:?}",
        frames[15], frames[28], frames[29]
    );
    assert!(frames[28] < Duration::from_millis(16));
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
