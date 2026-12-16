//! The real window with no installed programs, plus a fake one appearing after setup.
#![cfg(unix)]

mod common;
use common::*;
use egui_kittest::{kittest::Queryable, Harness};
use prism_egui::App;

const START: &str = "Install a harness to chat and run tasks.";
const RESTART: &str = "If you just installed it, restart Prism and check again.";
const LINKS: [(&str, &str); 4] = [
    ("Claude Code", "https://claude.com/claude-code"),
    ("pi", "https://pi.dev/"),
    ("Codex", "https://developers.openai.com/codex/cli/"),
    ("OpenCode", "https://opencode.ai/download"),
];

fn hide_harnesses(env: &Env) {
    for key in ["CLAUDE", "PI", "CODEX", "OPENCODE", "AGY"] {
        std::env::set_var(format!("PRISM_{key}_BIN"), env.path("missing"));
    }
}

fn clean(env: &Env, initialised: bool) -> Harness<'static, App> {
    if initialised {
        env.init_workspace();
    }
    let cfg = env.config(true);
    hide_harnesses(env);
    let mut h = env.prism(cfg);
    wait_until(&mut h, "sign-in check", |h| {
        h.state().stage_name() != "checking"
    });
    h.run_ok();
    h
}

#[test]
fn install_links_wrap_in_the_smallest_window() {
    let env = Env::new();
    env.init_workspace();
    hide_harnesses(&env);
    let mut h = env.sized(env.config(true), (360., 520.));
    wait_until(&mut h, "setup card", |h| has(h, START));
    shot_both(&mut h, "clean-small");
    let heading = rect_of(&h, START);
    for label in [
        "Get Claude Code",
        "Get pi",
        "Get Codex",
        "Get OpenCode",
        "Check setup",
    ] {
        let rect = rect_of(&h, label);
        assert!(
            rect.min.x >= 0. && rect.max.x <= 360.,
            "{label} at {rect:?}"
        );
    }
    open_links(&mut h, &env);
    click(&mut h, "Check setup");
    shot_both(&mut h, "clean-small-check");
    let action = rect_of(&h, "How to install");
    assert!(
        heading.min.y >= 166. && action.max.x <= 360.,
        "heading at {heading:?}, install action at {action:?}"
    );
    click(&mut h, "How to install");
    assert_eq!(env.seen.urls.lock().unwrap().last().unwrap(), LINKS[0].1);
}

fn open_links(h: &mut Harness<'static, App>, env: &Env) {
    for (name, url) in LINKS {
        let text = format!("Get {name}");
        assert_eq!(h.query_all_by_label(&text).count(), 1, "{name}");
        click(h, &text);
        assert_eq!(env.seen.urls.lock().unwrap().last().unwrap(), url);
    }
}

fn search(h: &mut Harness<'static, App>, query: &str) {
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::K);
    h.run_ok();
    type_into_focused(h, query);
}

#[test]
fn first_run_has_one_card_and_no_sign_in_or_fallback_dialog() {
    let env = Env::new();
    let mut h = clean(&env, false);
    assert_eq!(h.state().stage_name(), "set-up");
    assert!(!has(&h, "Sign in to Claude"));
    click(&mut h, "Set up this folder");
    assert_eq!(h.state().stage_name(), "main");
    assert!(!has(&h, "Fallback order"));
    assert!(!has(&h, "Claude needs you to sign in"));
    assert_eq!(h.query_all_by_label(START).count(), 1);
    open_links(&mut h, &env);
    shot_both(&mut h, "clean-first-run");
    click(&mut h, "Check setup");
    assert!(has(&h, "How to install"));
    assert!(!has(&h, "You are not signed in to Claude."));
    assert!(!has(&h, "Claude needs you to sign in"));
    click(&mut h, "Dashboard");
    assert!(!has(&h, "Signed out"));
}

#[test]
fn a_missing_program_keeps_the_draft_and_files_and_rechecks_after_install() {
    let env = Env::new();
    let mut h = clean(&env, true);
    assert_eq!(h.state().stage_name(), "main");
    h.input_mut().dropped_files.push(egui::DroppedFile {
        name: "note.txt".into(),
        bytes: Some(b"notes".as_slice().into()),
        ..Default::default()
    });
    wait_until(&mut h, "attachment", |h| has(h, "Remove note.txt"));
    type_into(&mut h, "Message", "my question");
    click(&mut h, "Send");
    wait_until(&mut h, "editable draft", |h| {
        h.state().chat_input_text() == "my question" && !h.state().chat_busy()
    });
    assert!(has(&h, "Remove note.txt"));
    assert!(!has(&h, "Prism could not reach this chat. Try again."));
    wait_until(&mut h, "the missing-program note", |h| {
        has(h, "Claude Code is not installed on this computer.")
    });
    open_links(&mut h, &env);
    shot_both(&mut h, "clean-send");
    env.sign_in();
    std::env::set_var("PRISM_CLAUDE_BIN", env.path("fake-claude"));
    click(&mut h, "Check setup");
    wait_until(&mut h, "fresh check", |h| {
        has(h, "You are signed in to Claude.")
    });
    click(&mut h, "Chat");
    assert!(!has(&h, START));
    assert!(!has(&h, "Claude Code is not installed on this computer."));
    assert_eq!(h.state().chat_input_text(), "my question");
    assert!(has(&h, "Remove note.txt"));
    assert!(
        env.t("order.log").is_empty(),
        "the user decides when to send"
    );
    click(&mut h, "Send");
    wait_until(&mut h, "sent after setup", |_| {
        env.t("order.log").contains("my question")
    });
    assert_eq!(env.t("order.log").matches("my question").count(), 1);
}

#[test]
fn harness_search_opens_four_short_install_cards() {
    let env = Env::new();
    let mut h = clean(&env, true);
    assert_eq!(h.state().stage_name(), "main");
    search(&mut h, "harness");
    click(&mut h, "Run command Settings: Models & effort");
    assert!(!has(&h, "No harness installed"));
    assert!(!has(&h, "No models available"));
    assert!(!has(&h, "Large model"));
    open_links(&mut h, &env);
    shot_both(&mut h, "clean-models");
}

#[test]
fn after_following_the_download_link_check_again_works_in_place() {
    let env = Env::new();
    let mut h = clean(&env, true);
    click(&mut h, "Check setup");
    click(&mut h, "How to install");
    assert_eq!(*env.seen.urls.lock().unwrap(), [LINKS[0].1]);
    assert!(!has(&h, RESTART));
    click(&mut h, "Check again");
    wait_until(&mut h, "still missing", |h| has(h, RESTART));
    env.sign_in();
    std::env::set_var("PRISM_CLAUDE_BIN", env.path("fake-claude"));
    click(&mut h, "Check again");
    wait_until(&mut h, "installed", |h| {
        has(h, "You are signed in to Claude.")
    });
    assert!(!has(&h, RESTART));
    assert!(!has(&h, "How to install"));
    click(&mut h, "Chat");
    assert!(!has(&h, START));
}

#[test]
fn an_explicit_sign_in_offers_a_real_install_link() {
    let env = Env::new();
    let mut h = clean(&env, true);
    search(&mut h, "sign in");
    click(&mut h, "Run command Sign in");
    click(&mut h, "claude.com/claude-code");
    assert_eq!(*env.seen.urls.lock().unwrap(), [LINKS[0].1]);
    assert!(has(&h, "Check again"));
    assert!(!has(&h, "Sign in with your Claude account"));
    shot_both(&mut h, "clean-sign-in");
    click(&mut h, "Check again");
    wait_until(&mut h, "still missing", |h| has(h, RESTART));
    env.sign_in();
    std::env::set_var("PRISM_CLAUDE_BIN", env.path("fake-claude"));
    click(&mut h, "Check again");
    wait_until(&mut h, "rechecked", |h| {
        has(h, "Signed in") || has(h, "Sign in with your Claude account") || has(h, "Continue")
    });
    assert!(!has(&h, "Sign in with your Claude account"));
}

#[test]
fn a_broken_program_does_not_turn_a_refusal_into_a_silent_failure() {
    let env = Env::new();
    env.init_workspace();
    hide_harnesses(&env);
    std::env::set_var("PRISM_CLAUDE_BIN", "/usr/bin/false");
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    type_into(&mut h, "Message", "a draft");
    click(&mut h, "Send");
    wait_until(&mut h, "refused", |h| {
        h.state().chat_input_text() == "a draft"
    });
    h.run_ok();
    assert!(has(&h, "Prism could not start Claude Code."));
    open_links(&mut h, &env);
    assert!(!has(&h, "Claude Code is not installed on this computer."));
    assert!(!has(&h, "Claude needs you to sign in"));
    click(&mut h, "Check setup");
    assert!(has(&h, "Prism could not start Claude Code."));
    std::env::set_var("PRISM_CLAUDE_BIN", env.path("fake-claude"));
    click(&mut h, "Check again");
    wait_until(&mut h, "working program", |h| has(h, "Not now"));
    click(&mut h, "Not now");
    assert!(has(&h, "You are not signed in to Claude."));
    assert!(!has(&h, "Prism could not start Claude Code."));
}

#[test]
fn an_unreadable_sign_in_check_is_not_a_signed_out_account() {
    let env = Env::new();
    env.init_workspace();
    std::env::set_var("PRISM_CLAUDE_BIN", "/usr/bin/true");
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "checked", |h| h.state().stage_name() != "checking");
    assert_eq!(h.state().stage_name(), "main");
    assert!(!has(&h, "Claude needs you to sign in"));
}

#[test]
fn picking_an_installed_harness_works_without_claude() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::new();
    env.init_workspace();
    // The fake runs in this temp workspace without an OS sandbox, like the RPC fixture.
    let cfg = env.ws().config_path();
    let text =
        std::fs::read_to_string(&cfg)
            .unwrap()
            .replacen("enabled = true", "enabled = false", 1);
    std::fs::write(cfg, text).unwrap();
    let bin = env.path("fake-codex");
    std::fs::write(&bin, r#"#!/bin/sh
if [ "$*" = "debug models" ]; then
  echo '{"models":[{"slug":"swift","display_name":"Swift"}]}'
  exit
fi
cat > /dev/null
echo '{"type":"thread.started","thread_id":"s1"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"a reply from the chosen tool"}}'
echo '{"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":1}}'
"#).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    for key in ["CLAUDE", "PI", "OPENCODE", "AGY"] {
        std::env::set_var(format!("PRISM_{key}_BIN"), env.path("missing"));
    }
    std::env::set_var("PRISM_CODEX_BIN", bin);
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "checked", |h| h.state().stage_name() != "checking");
    assert_eq!(h.state().stage_name(), "main");
    click(&mut h, "Model and effort: Auto · Default");
    wait_until(&mut h, "picker", |h| has(h, "This chat's model"));
    click(&mut h, "This chat's model");
    wait_until(&mut h, "choice", |h| has(h, "Swift · Codex"));
    click(&mut h, "Swift · Codex");
    h.key_press(egui::Key::Enter);
    h.run_ok();
    // Picking a model opens the chat and adds the topic bar. Wait for that
    // selection, then send with Enter as on the clean Windows machine.
    wait_until(&mut h, "selected chat", |h| {
        h.state().chat_ready()
            || has(h, "Prism could not reach this chat. Try again.")
            || has(h, "Claude Code is not installed on this computer.")
    });
    assert!(h.state().chat_ready());
    type_into(&mut h, "Message", "hello");
    h.key_press(egui::Key::Enter);
    h.run_ok();
    wait_until(&mut h, "answer or error", |h| {
        has(h, "a reply from the chosen tool")
            || has(h, "Prism could not reach this chat. Try again.")
            || has(h, "Claude Code is not installed on this computer.")
    });
    assert!(has(&h, "a reply from the chosen tool"));
}

#[test]
fn a_real_connection_failure_keeps_the_retry_message() {
    let env = Env::new();
    env.init_workspace();
    env.sign_in();
    let mut cfg = env.config(true);
    cfg.cli = None;
    let mut h = env.prism(cfg);
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    type_into(&mut h, "Message", "a draft");
    click(&mut h, "Send");
    wait_until(&mut h, "retry", |h| {
        has(h, "Prism could not reach this chat. Try again.")
    });
    assert_eq!(h.state().chat_input_text(), "a draft");
    assert!(!has(&h, START));
}
