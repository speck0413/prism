//! The actions of a chat's messages, end to end: the right-click menu, Edit and Resend with the
//! later messages deleted or replayed, Branch from here, and the handoff (suggested past 60% of
//! the window, its note written by the chat's model, changed and used). A fake `claude`.

// Unix only: every test drives a shell-script fake `claude` (see `common`).
#![cfg(unix)]

mod common;
use common::*;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use prism_core::topic_edit::Block;
use prism_egui::App;

fn open_main(env: &Env) -> Harness<'static, App> {
    env.init_workspace();
    env.sign_in();
    let mut h = env.prism(env.config(true));
    wait_until(&mut h, "main", |h| h.state().stage_name() == "main");
    h
}

/// A shot in `target/egui-shots/`, and a copy where `PRISM_ACTION_SHOTS` says (if it does).
fn keep(h: &mut Harness<'static, App>, name: &str) {
    shot(h, &format!("actions-{name}"));
    if let Some(dir) = std::env::var_os("PRISM_ACTION_SHOTS") {
        let dir = std::path::PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::copy(
            shots_dir().join(format!("actions-{name}.png")),
            dir.join(format!("egui-{name}.png")),
        );
    }
}

fn contains(h: &Harness<'static, App>, text: &str) -> bool {
    h.query_all_by_label_contains(text).next().is_some()
}

/// Send `text` and wait for its answer to end.
fn say(h: &mut Harness<'static, App>, text: &str) {
    type_into(h, "Message", text);
    click(h, "Send");
    let want = format!("echo {text}");
    wait_until(h, "the answer", move |h| {
        contains(h, &want) && !h.state().chat_busy()
    });
}

/// Send `text` and wait until the fake has answered it (the answer may carry more than the
/// words: an access line, a handoff note).
fn say_loose(h: &mut Harness<'static, App>, env: &Env, text: &str) {
    let before = received(env).len();
    line(h, text);
    let want = text.to_string();
    wait_until(h, "the answer", |h| {
        let got = received(env);
        got.len() > before
            && got.last().is_some_and(|l| l.ends_with(&want))
            && !h.state().chat_busy()
    });
}

/// Type a line in the message box and send it, without waiting.
fn line(h: &mut Harness<'static, App>, text: &str) {
    type_into(h, "Message", text);
    click(h, "Send");
}

/// The chats in the workspace, newest last as the index lists them.
fn chats(env: &Env) -> Vec<prism_core::topics::Index> {
    prism_core::topics::Index::all(&env.ws())
}

/// The person's messages in the current topic's file of `chat`.
fn users(env: &Env, idx: &prism_core::topics::Index) -> Vec<String> {
    prism_core::topic_edit::read_blocks(&env.ws(), &idx.chat, &idx.current)
        .into_iter()
        .filter_map(|b| match b {
            Block::Turn { user, .. } => Some(user),
            Block::Note(_) => None,
        })
        .collect()
}

fn notes(env: &Env, idx: &prism_core::topics::Index) -> Vec<String> {
    prism_core::topic_edit::read_blocks(&env.ws(), &idx.chat, &idx.current)
        .into_iter()
        .filter_map(|b| match b {
            Block::Note(n) => Some(n),
            Block::Turn { .. } => None,
        })
        .collect()
}

/// What the live fake received, as the last word of each message.
fn received(env: &Env) -> Vec<String> {
    env.t("order.log")
        .lines()
        .map(|l| {
            let text = l.strip_prefix("recv:").unwrap_or(l);
            text.rsplit("\\n").next().unwrap_or("").to_string()
        })
        .collect()
}

const MINE: [&str; 7] = [
    "Copy",
    "Edit",
    "Resend",
    "Branch from here",
    "Summarize and fork",
    "Summarize and clear",
    "Hand off",
];

#[test]
fn the_menu_of_a_message_and_of_an_answer_offers_their_actions() {
    let env = Env::new();
    let mut h = open_main(&env);
    say(&mut h, "alpha");
    for label in MINE {
        assert!(!has(&h, label), "{label} shows before the menu opens");
    }
    click_secondary(&mut h, "Your message 1");
    wait_until(&mut h, "the menu", |h| has(h, "Branch from here"));
    for label in MINE {
        assert!(has(&h, label), "your message's menu has {label}");
    }
    keep(&mut h, "menu-mine");
    h.key_press(egui::Key::Escape);
    h.run_ok();
    wait_until(&mut h, "closed", |h| !has(h, "Branch from here"));
    click_secondary(&mut h, "Answer 1");
    wait_until(&mut h, "the menu", |h| has(h, "Branch from here"));
    for label in [
        "Copy",
        "Branch from here",
        "Summarize and fork",
        "Summarize and clear",
        "Hand off",
    ] {
        assert!(has(&h, label), "the answer's menu has {label}");
    }
    assert!(
        !has(&h, "Edit") && !has(&h, "Resend"),
        "an answer is not edited"
    );
    keep(&mut h, "menu-answer");
    // Copy puts the answer's words on the clipboard.
    click(&mut h, "Copy");
    wait_until(&mut h, "copied", |h| has(h, "Copied"));
}

#[test]
fn runs_keeps_earlier_tries_under_the_answer_and_only_the_open_failure_red() {
    let env = Env::new();
    let mut h = open_main(&env);
    let fail = |h: &mut Harness<'static, App>, text: &str| {
        std::fs::write(env.path("t/fail-next"), "").unwrap();
        line(h, text);
        wait_until(h, "the failed turn", |h| {
            contains(h, "That didn't work") && !h.state().chat_busy()
        });
    };
    fail(&mut h, "garden");
    click_secondary(&mut h, "Your message 1");
    click(&mut h, "Resend");
    wait_until(&mut h, "the resend", |h| {
        contains(h, "echo garden") && !h.state().chat_busy()
    });
    fail(&mut h, "seeds");
    line(&mut h, "/msg:edit 2 flowers");
    wait_until(&mut h, "the edit", |h| {
        // The fresh session also sees a pointer to the earlier conversation.
        h.query_all_by_label_contains("flowers").count() >= 2 && !h.state().chat_busy()
    });
    fail(&mut h, "still waiting");
    click(&mut h, "Runs");
    wait_until(&mut h, "all five calls", |h| contains(h, "5 calls"));
    assert_eq!(h.query_all_by_label("Failed").count(), 1);
    assert!(contains(&h, "5 calls · 1 failed"));
    assert_eq!(h.query_all_by_label("Chat answer").count(), 3);
    assert_eq!(
        h.query_all_by_label_contains("1 earlier try failed")
            .count(),
        2
    );
    assert_eq!(h.query_all_by_label("It ended with an error.").count(), 1);
    shot_both(&mut h, "runs-one-open-failure");
    click(&mut h, "Failed");
    assert!(!has(&h, "It ended with an error."));
    h.query_all_by_label_contains("1 earlier try failed")
        .next()
        .unwrap()
        .click();
    h.run_ok();
    assert!(has(&h, "It ended with an error."));
    assert!(contains(&h, "0 in, 0 out"));
    assert_eq!(
        h.query_all_by_label("It answered without using a tool.")
            .count(),
        1,
        "only the successful call answered"
    );
    shot_both(&mut h, "runs-earlier-tries");
    let records = h.query_all_by_label("Show the full record").count();
    assert_eq!(records, 2, "both attempts have a record");
    h.query_all_by_label("Show the full record")
        .last()
        .unwrap()
        .click();
    h.run_ok();
    assert!(has(&h, "What happened in this call"));
    assert!(
        contains(&h, "offline"),
        "the earlier error is in the record"
    );
}

#[test]
fn edit_of_an_earlier_message_deletes_the_later_ones_from_the_file_and_the_view() {
    let env = Env::new();
    let mut h = open_main(&env);
    for m in ["alpha", "beta", "gamma"] {
        say(&mut h, m);
    }
    // Edit from the menu: the words go in the box with a bar; Esc cancels.
    click_secondary(&mut h, "Your message 1");
    wait_until(&mut h, "the menu", |h| has(h, "Edit"));
    click(&mut h, "Edit");
    wait_until(&mut h, "the edit bar", |h| contains(h, "Editing message 1"));
    assert_eq!(h.state().chat_input_text(), "alpha");
    keep(&mut h, "editing");
    h.key_press(egui::Key::Escape);
    h.run_ok();
    wait_until(&mut h, "cancelled", |h| !contains(h, "Editing message 1"));
    assert_eq!(h.state().chat_input_text(), "");
    // The command does the same: two later messages, so the card asks first.
    line(&mut h, "/msg:edit 1 omega");
    wait_until(&mut h, "the card", |h| {
        contains(h, "You sent 2 more messages after this one")
    });
    keep(&mut h, "rewind-card");
    click(&mut h, "Delete the later ones");
    wait_until(&mut h, "the edited message's answer", |h| {
        contains(h, "omega") && !h.state().chat_busy() && contains(h, "echo")
    });
    wait_until(&mut h, "answered", |h| {
        h.query_all_by_label_contains("omega").count() >= 2 && !h.state().chat_busy()
    });
    // Only the edited path is left, on screen and in the topic's file.
    for gone in ["echo alpha", "echo beta", "echo gamma"] {
        assert!(!contains(&h, gone), "{gone} is still shown");
    }
    let all = chats(&env);
    assert_eq!(all.len(), 1);
    let u = users(&env, &all[0]);
    assert_eq!(u.len(), 1, "{u:?}");
    assert!(u[0].ends_with("omega"), "{u:?}");
    keep(&mut h, "edited");
}

#[test]
fn resend_with_replay_sends_the_later_messages_again_in_order() {
    let env = Env::new();
    let mut h = open_main(&env);
    for m in ["alpha", "beta", "gamma"] {
        say(&mut h, m);
    }
    click_secondary(&mut h, "Your message 1");
    wait_until(&mut h, "the menu", |h| has(h, "Resend"));
    click(&mut h, "Resend");
    wait_until(&mut h, "the card", |h| has(h, "Replay them"));
    click(&mut h, "Replay them");
    wait_until(&mut h, "replayed", |_| received(&env).len() >= 6);
    wait_until(&mut h, "the last answer", |h| !h.state().chat_busy());
    let got = received(&env);
    let tail: Vec<&str> = got[got.len() - 3..].iter().map(String::as_str).collect();
    assert!(
        tail[0].ends_with("alpha") && tail[1].ends_with("beta") && tail[2].ends_with("gamma"),
        "{got:?}"
    );
    let all = chats(&env);
    let u = users(&env, &all[0]);
    assert_eq!(u.len(), 3, "{u:?}");
    assert!(
        u[0].ends_with("alpha") && u[1].ends_with("beta") && u[2].ends_with("gamma"),
        "{u:?}"
    );
    // Each message shows once.
    assert_eq!(h.query_all_by_label("echo beta").count(), 1);
    keep(&mut h, "replayed");
}

#[test]
fn branch_from_here_opens_a_new_chat_with_the_conversation_up_to_that_message() {
    let env = Env::new();
    let mut h = open_main(&env);
    for m in ["alpha", "beta"] {
        say(&mut h, m);
    }
    click_secondary(&mut h, "Answer 1");
    wait_until(&mut h, "the menu", |h| has(h, "Branch from here"));
    click(&mut h, "Branch from here");
    wait_until(&mut h, "the branch", |h| {
        contains(h, "Branched into a new chat") && !contains(h, "echo beta")
    });
    assert!(contains(&h, "echo alpha"));
    let all = chats(&env);
    assert_eq!(all.len(), 2);
    let branch = all
        .iter()
        .find(|i| i.name().contains("(branch)"))
        .expect("a branch");
    let u = users(&env, branch);
    assert_eq!(u.len(), 1, "{u:?}");
    assert!(u[0].ends_with("alpha"));
    let name = branch.name();
    wait_until(&mut h, "listed", move |h| {
        h.query_by_label_contains(&format!("Open chat {name}"))
            .is_some()
    });
    keep(&mut h, "branched");
    // The original is untouched.
    let orig = all.iter().find(|i| i.chat != branch.chat).unwrap();
    assert_eq!(users(&env, orig).len(), 2);
    // The branch goes on from there.
    say_loose(&mut h, &env, "delta");
    let b = prism_core::topics::Index::load(&env.ws(), &branch.chat).unwrap();
    assert_eq!(users(&env, &b).len(), 2);
}

#[test]
fn the_handoff_is_suggested_past_sixty_percent_and_its_note_can_be_changed_and_used() {
    let env = Env::new();
    let mut h = open_main(&env);
    // 2000 + 130000 of a 200k window: 66%. Let this turn reach the handoff threshold.
    let cfg = env.ws_root().join(".prism/prism.toml");
    let settings = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        settings.replace("max_prompt_tokens = 100000", "max_prompt_tokens = 150000"),
    )
    .unwrap();
    std::fs::write(env.path("t/tokens"), "130000").unwrap();
    for n in 1..6 {
        std::fs::write(
            env.path(&format!("t/reply.{n}")),
            "Goal: plan the garden. Next: tulips in autumn.",
        )
        .unwrap();
    }
    say(&mut h, "alpha");
    wait_until(&mut h, "the suggestion", |h| {
        contains(h, "This conversation is long: 66%")
    });
    keep(&mut h, "handoff-suggested");
    click(&mut h, "Not now");
    wait_until(&mut h, "gone", |h| {
        !contains(h, "This conversation is long")
    });
    // Once only: the next answer does not ask again.
    say(&mut h, "beta");
    assert!(!contains(&h, "This conversation is long"));
    // Hand off from the menu: the choice, then the note the chat's model wrote.
    click_secondary(&mut h, "Answer 2");
    wait_until(&mut h, "the menu", |h| has(h, "Hand off"));
    click(&mut h, "Hand off");
    wait_until(&mut h, "the choice", |h| has(h, "Hand off here"));
    assert!(has(&h, "Compact") && has(&h, "Hand off to a new chat"));
    click(&mut h, "Hand off here");
    wait_until(&mut h, "the note", |h| has(h, "Handoff note"));
    // Changed before it is used.
    click(&mut h, "Handoff note");
    h.key_press(egui::Key::End);
    h.run_ok();
    type_into_focused(&mut h, " Ask about roses.");
    keep(&mut h, "handoff-note");
    click(&mut h, "Use this");
    wait_until(&mut h, "handed off", |h| {
        !has(h, "Handoff note") && contains(h, "Handed off")
    });
    let all = chats(&env);
    let idx = &all[0];
    let n = notes(&env, idx).join("\n");
    assert!(n.contains("Goal: plan the garden"), "{n}");
    assert!(n.contains("Ask about roses."), "{n}");
    assert!(
        !idx.current().seed.is_empty(),
        "the note waits for the next message"
    );
    assert!(idx.current().session.is_empty(), "a fresh session starts");
    keep(&mut h, "handed-off");
    // The note rides with the next message, once, in a fresh session.
    std::fs::remove_file(env.path("t/tokens")).unwrap();
    say_loose(&mut h, &env, "gamma");
    let idx = prism_core::topics::Index::load(&env.ws(), &idx.chat).unwrap();
    assert!(idx.current().seed.is_empty());
    assert!(env.t("starts").trim().parse::<u32>().unwrap() >= 2);
    assert!(!env.t("argv.live.2").contains("--resume"));
}

#[test]
fn summarize_and_fork_writes_a_note_and_opens_a_new_chat_from_it() {
    let env = Env::new();
    let mut h = open_main(&env);
    for n in 1..6 {
        std::fs::write(
            env.path(&format!("t/reply.{n}")),
            "Goal: plan the garden. Next: tulips in autumn.",
        )
        .unwrap();
    }
    say(&mut h, "alpha");
    line(&mut h, "/chat:summarize-fork");
    wait_until(&mut h, "the note", |h| has(h, "Handoff note"));
    // A waiting handoff note is a card that needs the person: the header and status bar say so.
    assert!(has(&h, "Needs you 1"), "handoff card counts as Needs you");
    assert!(!has(&h, "Idle"));
    click(&mut h, "Use this");
    wait_until(&mut h, "the new chat", |h| {
        contains(h, "Handed off to a new chat") && !contains(h, "echo alpha")
    });
    let all = chats(&env);
    assert_eq!(all.len(), 2);
    let new = all
        .iter()
        .find(|i| i.name().contains("(continued)"))
        .unwrap();
    assert!(!new.current().seed.is_empty());
    assert!(notes(&env, new).join("\n").contains("tulips in autumn"));
}

/// What Continue sends after the size card stopped the message `first`: the request again.
const RESUMED: &str =
    "Check what is already done before continuing this interrupted request. first";

#[test]
fn size_limit_offers_one_decision_and_stops_without_sending_more() {
    let env = Env::new();
    let mut h = open_main(&env);
    std::fs::write(env.path("t/tokens"), "100001").unwrap();
    line(&mut h, "first");
    wait_until(&mut h, "size question", |h| has(h, "Stop here"));
    assert!(has(&h, "Needs you"));
    assert!(has(&h, "Continue"));
    assert_eq!(h.query_all_by_label_contains("grown very large").count(), 1);
    assert!(!has(&h, "Idle"));
    click(&mut h, "Runs");
    wait_until(&mut h, "choice from another page", |h| has(h, "Choose"));
    assert!(has(&h, "Needs you 1"));
    click(&mut h, "Choose");
    wait_until(&mut h, "back at the guard", |h| has(h, "Stop here"));
    click(&mut h, "Continue");
    wait_until(&mut h, "continued", |h| {
        contains(h, &format!("echo {RESUMED}")) && !h.state().chat_busy()
    });
    assert!(!has(&h, "Stop here"));
    line(&mut h, "next");
    wait_until(&mut h, "new allowance", |h| has(h, "Continue"));
    click(&mut h, "Stop here");
    wait_until(&mut h, "dismissed", |h| !has(h, "Stop here"));
    assert!(has(&h, "Idle"));
    assert_eq!(received(&env), ["first", RESUMED, "next"]);
}

#[test]
fn dots_open_the_same_actions_as_right_click() {
    let env = Env::new();
    let mut h = open_main(&env);
    say(&mut h, "alpha");
    for (label, mine) in [("Your message 1", true), ("Answer 1", false)] {
        assert!(rect_of(&h, &format!("More actions for {label}")).left() > 1100.);
        click(&mut h, &format!("More actions for {label}"));
        assert!(has(&h, "Copy") && has(&h, "Branch from here"));
        assert_eq!(has(&h, "Edit"), mine);
        h.key_press(egui::Key::Escape);
        h.run_ok();
    }
}
