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
    let mut h = Harness::builder().with_size(egui::vec2(1100.,800.)).wgpu().build_eframe(|cc| {
        let mut app = App::new(&cc.egui_ctx,cfg);
        app.skipped_sign_in = true;
        app.auth = Some(crate::auth::Status::SignedIn);
        app.show_main(crate::app::Main::Chat);
        app.chat.conn = Conn::Starting;
        for n in 1..=count/2 {
            app.chat.items.push(Item::User { files: vec![], text: format!("What should I plant in bed {n}?"), cid: None, queued:false, when:"10:15".into(), turn:None });
            app.chat.items.push(saved_row(&format!("tools-{n}"), &[("Read".into(),"garden.md".into())],None));
            app.on_chat_event(app.chat.gen, Event::Text { text: format!("For **bed {n}**, try basil next to the tomatoes.\n\nKeep the soil moist and leave room for airflow.") });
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
