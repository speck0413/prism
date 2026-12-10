//! The actions of a chat's messages (right-click, or a long press on touch): Copy, Edit, Resend,
//! Branch from here, Summarize and fork, Summarize and clear, Hand off. Each is also a slash
//! command (`/msg:edit N words`, `/msg:resend N`, `/msg:branch N`, `/chat:handoff`,
//! `/chat:compact`, `/chat:summarize-fork`, `/chat:summarize-clear`). The window's own chat runs
//! them here, the way a host's chat holder does (`crates/prism/src/sessions.rs`); a chat on
//! another computer is sent the command and its holder runs it.

use super::{ChatState, Conn, Item};
use crate::app::{App, Msg};
use crate::icons::Icon;
use crate::theme;
use crate::widgets::*;
use egui::{RichText, Ui};
use prism_core::chatops::{self, Action, Later};
use prism_core::modes::SendOpts;
use std::collections::VecDeque;

/// What the message actions wait for, and what the next session starts from.
#[derive(Default)]
pub(crate) struct Acts {
    /// The message (number from 0, of the current topic) the box is editing.
    pub(crate) editing: Option<usize>,
    /// The person's later messages an Edit or a Resend sends again, oldest first.
    replay: VecDeque<String>,
    /// The replay stopped at a question, an approval or an error: "Go on" or "Stop the replay".
    replay_paused: bool,
    /// The question about the later messages of an Edit or a Resend.
    rewind: Option<RewindAsk>,
    /// The question "compact or hand off?", with its words.
    handoff: Option<String>,
    /// The handoff note being written, or waiting for the person.
    note: Option<Note>,
    note_gen: u64,
    /// A `/compact` runs: its end is no turn of the topic.
    pub(crate) compacting: bool,
    /// The next session forks this one (a branch, an Edit or a Resend of an earlier message).
    pub(crate) start_from: Option<prism_core::topics::ForkFrom>,
    /// The next session starts fresh after an Edit or a Resend: its first message says where
    /// what was said before is.
    pub(crate) pointer: bool,
    /// A host's chat: the topic its last message went to (what its numbers count in).
    remote_topic: Option<String>,
}

struct RewindAsk {
    n: usize,
    text: String,
    question: String,
    /// "Also undo their file changes", when cut Code turns can still be undone; ticked or not.
    undo: Option<(String, bool)>,
}

struct Note {
    gen: u64,
    /// `here` (a fresh start in this chat) or `new` (a new chat).
    action: String,
    model: String,
    /// The note as written, and as the person leaves it in the box.
    written: String,
    text: String,
    ready: bool,
}

/// What a click in a message's menu asks for.
pub(crate) enum MenuAct {
    Copy(String),
    Edit(usize, String),
    Line(String),
    SelectFrom(bool, String),
}

/// What the menu of a message can offer now.
pub(crate) struct MenuCtx {
    /// The topic the numbers count in (the chat's current topic).
    pub(crate) topic: Option<String>,
    /// The chat keeps topics: the chat-wide actions work.
    pub(crate) chat_wide: bool,
    /// "Select from here" works (a local chat with topics, not busy).
    pub(crate) selectable: bool,
}

impl Acts {
    /// A host's chat: the last message shown is turn `n` of `topic`.
    pub(crate) fn turn_seen(&mut self, items: &mut [Item], topic: String, n: usize) {
        if let Some(Item::User { turn, .. }) = items
            .iter_mut()
            .rev()
            .find(|i| matches!(i, Item::User { turn: None, .. }))
        {
            *turn = Some((topic.clone(), n));
        }
        self.remote_topic = Some(topic);
    }

    /// An error, a question or an approval stops a replay until the person says go on.
    pub(crate) fn pause_replay(&mut self) {
        if !self.replay.is_empty() {
            self.replay_paused = true;
        }
    }

    /// The handoff note is being written.
    pub(crate) fn writing_note(&self) -> bool {
        self.note.as_ref().is_some_and(|n| !n.ready)
    }

    /// Something of these waits for the person.
    fn asking(&self) -> bool {
        self.rewind.is_some() || self.replay_paused || self.handoff.is_some() || self.note.is_some()
    }
}

impl ChatState {
    /// Turn `n` of `topic` and everything after it leave the view (an Edit or a Resend runs
    /// again from there). False when that message is not on screen.
    pub(crate) fn rewound(&mut self, topic: &str, n: usize) -> bool {
        let at = self.items.iter().position(
            |i| matches!(i, Item::User { turn: Some((t, m)), .. } if t == topic && *m >= n),
        );
        match at {
            Some(at) => {
                self.items.truncate(at);
                self.partial.clear();
                true
            }
            None => false,
        }
    }

    /// The menu's context: the current topic and what works now.
    pub(crate) fn menu_ctx(&self, remote: bool) -> MenuCtx {
        let topic = if remote {
            self.acts.remote_topic.clone()
        } else {
            self.topics.as_ref().map(|t| t.index.current.clone())
        };
        MenuCtx {
            chat_wide: if remote {
                self.acts.remote_topic.is_some()
            } else {
                self.topics.is_some()
            },
            selectable: !remote && self.topics.is_some() && !self.busy,
            topic,
        }
    }
}

/// The one menu of a message: Copy, then (your messages) Edit and Resend, Branch from here, and
/// the chat's Summarize and fork, Summarize and clear and Hand off. Each says its command.
pub(crate) fn message_menu(
    ui: &mut Ui,
    mine: bool,
    text: &str,
    turn: Option<&(String, usize)>,
    cx: &MenuCtx,
    act: &mut Option<MenuAct>,
) {
    let here = turn.filter(|(t, _)| cx.topic.as_deref() == Some(t.as_str()));
    let n = here.map(|(_, n)| *n);
    let why = if turn.is_none() {
        "Not saved in this chat yet"
    } else {
        "This message is in another topic: choose that topic first"
    };
    let item = |ui: &mut Ui, icon: Icon, label: &str, cmd: String, on: bool| {
        let r = menu_item(ui, Some(icon), label, on);
        let r = if on {
            r.on_hover_text(cmd)
        } else {
            r.on_hover_text(why)
        };
        r.clicked()
    };
    if menu_item(ui, Some(Icon::NoteAdd), "Copy", true).clicked() {
        *act = Some(MenuAct::Copy(text.to_string()));
        ui.close();
    }
    let num = n.map_or(0, |n| n + 1);
    if mine {
        if item(
            ui,
            Icon::Edit,
            "Edit",
            format!("/msg:edit {num} …"),
            n.is_some(),
        ) {
            *act = n.map(|n| MenuAct::Edit(n, text.to_string()));
            ui.close();
        }
        if item(
            ui,
            Icon::Retry,
            "Resend",
            format!("/msg:resend {num}"),
            n.is_some(),
        ) {
            *act = Some(MenuAct::Line(format!("/msg:resend {num}")));
            ui.close();
        }
    }
    if item(
        ui,
        Icon::Workflow,
        "Branch from here",
        format!("/msg:branch {num}"),
        n.is_some(),
    ) {
        *act = Some(MenuAct::Line(format!("/msg:branch {num}")));
        ui.close();
    }
    let chat_item = |ui: &mut Ui, icon: Icon, label: &str, cmd: &str, act: &mut Option<MenuAct>| {
        let r = menu_item(ui, Some(icon), label, cx.chat_wide).on_hover_text(cmd);
        if r.clicked() {
            *act = Some(MenuAct::Line(cmd.to_string()));
            ui.close();
        }
    };
    chat_item(
        ui,
        Icon::Add,
        "Summarize and fork",
        "/chat:summarize-fork",
        act,
    );
    chat_item(
        ui,
        Icon::Refresh,
        "Summarize and clear",
        "/chat:summarize-clear",
        act,
    );
    chat_item(ui, Icon::History, "Hand off", "/chat:handoff", act);
    if cx.selectable {
        ui.separator();
        if menu_item(ui, Some(Icon::Check), "Select from here", true).clicked() {
            *act = Some(MenuAct::SelectFrom(mine, text.to_string()));
            ui.close();
        }
    }
}

/// The red Needs-you frame the chat's questions share.
fn needs_you(ui: &mut Ui, name: &str, body: impl FnOnce(&mut Ui, &theme::Tokens)) {
    let t = *theme::current(ui.ctx());
    let r = egui::Frame::new()
        .fill(t.needs_you.bg)
        .stroke(egui::Stroke::new(1.0, t.needs_you.border))
        .corner_radius(theme::RADIUS_CARD)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            body(ui, &t)
        });
    accessible_name(ui.ctx(), &r.response, name);
}

fn question(ui: &mut Ui, t: &theme::Tokens, text: &str) {
    ui.horizontal(|ui| {
        chip_icon(ui, Some(Icon::Error), "Needs you", &t.needs_you);
        ui.add(egui::Label::new(RichText::new(text).color(t.text_primary)).wrap());
    });
}

impl App {
    pub(super) fn say(&mut self, key: &str, vars: &[(&str, &str)]) {
        let text = prism_core::templates::message(self.ws(), key, vars);
        self.chat.notice(text, false);
    }

    fn words(&self, key: &str, vars: &[(&str, &str)]) -> String {
        prism_core::templates::message(self.ws(), key, vars)
    }

    /// The message about to be shown was just recorded in the current topic: its number.
    pub(super) fn place(&mut self) {
        self.chat.placed = self
            .chat
            .topics
            .as_ref()
            .and_then(|t| t.last_turn().map(|n| (t.index.current.clone(), n)));
    }

    /// The model the chat's next message runs on, as a setting (Auto's small size for Auto).
    fn chat_model_setting(&self) -> String {
        if let Some(m) = self.chat.session_model() {
            return m;
        }
        self.ws()
            .and_then(|ws| prism_core::config::Config::load(ws).ok())
            .map(|c| {
                if c.model == "auto" {
                    c.route.small.clone()
                } else {
                    c.model.clone()
                }
            })
            .unwrap_or_default()
    }

    fn chat_model_name(&self) -> String {
        self.model_words(&self.chat_model_setting())
    }

    /// A model setting as people read it: the live session's own name when it runs that model
    /// ("Haiku 9.1"), else its family word, capitalised.
    fn model_words(&self, setting: &str) -> String {
        let live = &self.chat.model;
        let same = !live.is_empty()
            && (live == setting
                || prism_core::catalogue::family_of(live).is_some_and(|f| f == setting));
        if same {
            return self.model_display(live);
        }
        let name = prism_core::words::model_name(setting);
        let mut c = name.chars();
        c.next()
            .map(|x| x.to_uppercase().collect::<String>() + c.as_str())
            .unwrap_or_default()
    }

    /// Whether the chat's model runs outside Claude Code (pi, agy): no session Prism can fork
    /// or compact.
    fn chat_on_pi(&self) -> bool {
        let m = self.chat_model_setting();
        self.ws()
            .and_then(|ws| prism_core::config::Config::load(ws).ok())
            .and_then(|c| c.model_entry(&m).map(|e| e.is_other_harness()))
            .unwrap_or(false)
    }

    /// The current topic's file, as the agent is told it (absolute: Claude's Read wants that).
    fn topic_path(&self) -> Option<String> {
        let t = self.chat.topics.as_ref()?;
        let rel = prism_core::topics::topic_file_rel(&t.index.chat, &t.index.current);
        Some(self.ws()?.root.join(rel).display().to_string())
    }

    /// The first message of a session that starts fresh says where what was said before is.
    pub(super) fn point_to_topic_file(&mut self) {
        let Some(path) = self.topic_path() else {
            return;
        };
        let line = self.words("rewind_context", &[("path", &path)]);
        if let Some((text, _)) = self.chat.pending.first_mut() {
            *text = format!("{line}\n{text}");
        }
    }

    /// The live session ends; the next message starts a fresh one (or a fork of `start_from`).
    fn switch_fresh(&mut self) {
        if let Conn::Ready(c) = &self.chat.conn {
            c.close();
        }
        self.chat.gen += 1;
        self.chat.conn = Conn::None;
        self.chat.busy = false;
        self.chat.session_id.clear();
        self.chat.context_tokens = None;
    }

    /// A typed line that names a message action: run it (here, or by the host's holder).
    /// False when it is not one.
    pub(super) fn action_line(&mut self, line: &str) -> bool {
        let last = self.chat.topics.as_ref().and_then(|t| t.last_turn());
        let Some(r) = chatops::parse(line, last) else {
            return false;
        };
        if self.is_remote() {
            self.remote_line(line);
            return true;
        }
        match r {
            Ok(a) => self.chat_action(a),
            Err(key) => {
                let n = line.split_whitespace().nth(1).unwrap_or("").to_string();
                self.say(key, &[("n", &n)]);
            }
        }
        true
    }

    /// A command for the chat on another computer: its holder runs it and says what happened.
    fn remote_line(&mut self, line: &str) {
        match &self.chat.conn {
            Conn::Ready(c) => {
                let _ = c.send(line);
            }
            Conn::Starting => self
                .chat
                .pending
                .push((line.to_string(), SendOpts::default())),
            Conn::None | Conn::Failed => {
                self.chat
                    .pending
                    .push((line.to_string(), SendOpts::default()));
                self.start_remote_chat(false);
            }
        }
    }

    /// What a click in a message's menu asked for.
    pub(super) fn menu_act(&mut self, a: MenuAct) {
        match a {
            MenuAct::Copy(text) => {
                self.bus.ctx.copy_text(text);
                self.toast("Copied");
            }
            MenuAct::Edit(n, text) => {
                let words = match self.ws() {
                    Some(ws) => prism_core::modes::split_attachments(Some(ws), &text).1,
                    None => text,
                };
                self.chat.acts.editing = Some(n);
                self.chat.input = words;
                self.chat.focus_input = true;
            }
            MenuAct::Line(line) => {
                self.open_topics();
                self.action_line(&line);
            }
            MenuAct::SelectFrom(mine, text) => self.select_from(mine, &text),
        }
    }

    /// One of the actions (and its slash command), in the window's own chat.
    fn chat_action(&mut self, a: Action) {
        if self.chat.topics.is_none() {
            return self.say("actions_no_topics", &[]);
        }
        if self.chat.busy || self.chat.acts.note.is_some() || !self.chat.acts.replay.is_empty() {
            return self.say("rewind_wait", &[]);
        }
        match a {
            Action::Edit { n, text, later } => self.rewind(n, Some(text), later),
            Action::Resend { n, later } => self.rewind(n, None, later),
            Action::Branch { n } => self.branch(n),
            Action::Handoff => {
                let text = self.words("handoff_ask", &[("model", &self.chat_model_name())]);
                self.chat.acts.handoff = Some(text);
            }
            Action::Compact => self.compact(),
            Action::SummarizeFork => self.start_note("new"),
            Action::SummarizeClear => self.start_note("here"),
        }
    }

    fn editor_parts(
        &self,
    ) -> Option<(
        prism_core::workspace::Workspace,
        prism_core::config::Config,
        String,
        String,
    )> {
        let ws = self.ws()?.clone();
        let cfg = prism_core::config::Config::load(&ws).ok()?;
        let t = self.chat.topics.as_ref()?;
        Some((ws, cfg, t.index.chat.clone(), t.index.current.clone()))
    }

    /// Edit (`text`) or Resend message `n`: with later messages of the person's after it, they
    /// choose (unless `later` says) what happens to them first.
    fn rewind(&mut self, n: usize, text: Option<String>, later: Option<Later>) {
        let Some((ws, cfg, chat, topic)) = self.editor_parts() else {
            return;
        };
        let ed = prism_core::topic_edit::Editor::new(&ws, &cfg.topics);
        let last = self
            .chat
            .topics
            .as_ref()
            .and_then(|t| t.last_turn())
            .unwrap_or(n);
        let Some(plan) = chatops::rewind_plan(&ws, &ed, &chat, &topic, n, last, text.as_deref())
        else {
            return self.say("rewind_no_message", &[("n", &(n + 1).to_string())]);
        };
        if let Some(later) = later {
            return self.rewind_run(n, &plan.text, later);
        }
        if plan.mine_after == 0 {
            return self.rewind_run(
                n,
                &plan.text,
                Later {
                    replay: false,
                    undo: false,
                },
            );
        }
        let (what, them) = chatops::messages_word(plan.mine_after);
        let question = self.words(
            "rewind_ask",
            &[
                ("count", &plan.mine_after.to_string()),
                ("what", what),
                ("them", them),
            ],
        );
        let undo = (plan.undoable > 0).then(|| {
            let label = self.words(
                "rewind_undo",
                &[
                    ("n", &plan.undoable.to_string()),
                    ("turns", if plan.undoable == 1 { "turn" } else { "turns" }),
                ],
            );
            (label, true)
        });
        self.chat.acts.rewind = Some(RewindAsk {
            n,
            text: plan.text,
            question,
            undo,
        });
    }

    /// Cut message `n` and everything after it from the topic, then run `text` in its place on
    /// the chosen model; the person's later messages are sent again after it when `later` says.
    fn rewind_run(&mut self, n: usize, text: &str, later: Later) {
        let Some((ws, cfg, chat, topic)) = self.editor_parts() else {
            return;
        };
        let cut =
            match prism_core::topic_edit::Editor::new(&ws, &cfg.topics).rewind(&chat, &topic, n) {
                Ok(c) => c,
                Err(e) => return self.chat.notice(format!("{e:#}"), true),
            };
        if !self.chat.rewound(&topic, n) {
            // Not on screen as numbered messages: show the topic again from its file.
            if let Some(t) = self.chat.topics.as_ref() {
                let key = t.index.chat.clone();
                self.chat.items = super::items_from_blocks(t.blocks(), &topic, |id| {
                    prism_core::checkpoint::can_undo(&ws.root, &key, id)
                });
            }
        }
        if later.undo {
            let key = super::mode_key(&self.chat);
            for (words, undone) in chatops::undo_cut(&ws, &key, &chat, &cut) {
                if let Some((id, _)) = undone {
                    self.chat.undone(&id);
                    self.context.dirty = true;
                }
                self.chat.notice(words, false);
            }
        }
        self.chat.acts.replay = if later.replay {
            chatops::replay_list(&cut)
        } else {
            VecDeque::new()
        };
        if let Some(t) = self.chat.topics.as_mut() {
            t.reload();
            t.forget_told();
        }
        // The next session continues the old one up to the turn before (or starts fresh, told
        // where the earlier messages are).
        self.switch_fresh();
        self.chat.acts.pointer = cut.had_history && cut.from.is_none();
        self.chat.acts.start_from = cut.from;
        self.rerun(text);
    }

    /// Run one of the person's messages again in the current topic, shown as theirs.
    fn rerun(&mut self, text: &str) {
        let shown = match self.ws() {
            Some(ws) => prism_core::modes::split_attachments(Some(ws), text).1,
            None => text.to_string(),
        };
        let sent = self
            .chat
            .topics
            .as_mut()
            .map(|t| t.message_here(text))
            .unwrap_or_else(|| text.to_string());
        self.place();
        self.chat.shown = Some(shown);
        self.message_as(sent, false, false);
    }

    /// After an answer: the replay goes on (or pauses), else the handoff may be suggested.
    pub(super) fn after_turn(&mut self, failed: bool) {
        if !self.chat.acts.replay.is_empty() {
            if failed || self.chat.gates.is_some() || self.chat.sandbox_card.is_some() {
                self.chat.acts.pause_replay();
            } else {
                self.replay_next();
            }
        } else {
            self.suggest_handoff();
        }
    }

    fn replay_next(&mut self) {
        if let Some(text) = self.chat.acts.replay.pop_front() {
            self.rerun(&text);
        }
    }

    fn stop_replay(&mut self) {
        let n = std::mem::take(&mut self.chat.acts.replay).len();
        if n > 0 {
            let (what, _) = chatops::messages_word(n);
            self.say(
                "replay_stopped",
                &[("count", &n.to_string()), ("what", what)],
            );
        }
    }

    /// Branch from message `n`: a new chat with the conversation up to it, opened here.
    fn branch(&mut self, n: usize) {
        let Some((ws, cfg, chat, topic)) = self.editor_parts() else {
            return;
        };
        match prism_core::topic_edit::Editor::new(&ws, &cfg.topics).branch_chat(&chat, &topic, n) {
            Ok(done) => {
                let name = prism_core::topics::Index::load(&ws, &done.chat)
                    .map(|i| i.name())
                    .unwrap_or_default();
                self.open_saved_chat(&done.chat);
                self.say("branched", &[("name", &name)]);
            }
            Err(_) => self.say("rewind_no_message", &[("n", &(n + 1).to_string())]),
        }
    }

    /// After a turn: past 60% of the model's window, the handoff is suggested once (again only
    /// after the conversation was compacted).
    fn suggest_handoff(&mut self) {
        let Some(t) = self.chat.topics.as_ref() else {
            return;
        };
        let cur = t.index.current();
        let tokens = cur.tokens;
        // Once per stretch, and not while another question waits.
        let offered = cur.handoff_offered
            || self.chat.acts.asking()
            || self.chat.switch_card.is_some()
            || self.chat.gates.is_some()
            || self.chat.sandbox_card.is_some();
        let model = self.chat_model_setting();
        // The window the context bar measures against.
        let window = self.chat.limit.filter(|w| *w > 0).unwrap_or_else(|| {
            self.ws()
                .and_then(|ws| prism_core::config::Config::load(ws).ok())
                .map(|c| prism_core::settings::model_window(&c, &model))
                .unwrap_or(0)
        });
        let Some(pct) = chatops::handoff_due(tokens, window, offered) else {
            return;
        };
        if let Some(t) = self.chat.topics.as_mut() {
            t.set_handoff_offered(true);
        }
        let text = self.words(
            "handoff_suggest",
            &[
                ("pct", &pct.to_string()),
                ("model", &self.model_words(&model)),
                ("window", &chatops::window_words(window)),
            ],
        );
        self.chat.acts.handoff = Some(text);
    }

    /// Compact: the backend shortens the conversation in place (Claude's `/compact`).
    fn compact(&mut self) {
        if self.chat.busy {
            return self.say("compact_wait", &[]);
        }
        let model = self.chat_model_name();
        let has = matches!(self.chat.conn, Conn::Ready(_)) || !self.chat.session_id.is_empty();
        if self.chat_on_pi() || !has {
            return self.say("compact_none", &[("model", &model)]);
        }
        self.chat.acts.compacting = true;
        self.chat.busy = true;
        self.chat.busy_from = Some(std::time::Instant::now());
        self.chat.last_event = Some(std::time::Instant::now());
        self.chat.last_route = None;
        match &self.chat.conn {
            Conn::Ready(c) => {
                if let Err(e) = c.send("/compact") {
                    self.chat.acts.compacting = false;
                    self.chat.busy = false;
                    self.chat.notice(format!("{e:#}"), true);
                }
            }
            Conn::Starting => self
                .chat
                .pending
                .push(("/compact".into(), SendOpts::default())),
            Conn::None | Conn::Failed => {
                self.chat
                    .pending
                    .push(("/compact".into(), SendOpts::default()));
                self.restart_chat();
            }
        }
    }

    /// Ask the chat's own model for a handoff note (`action`: `here` or `new`), off the drawing
    /// thread; it comes back as [`Msg::NoteReady`].
    fn start_note(&mut self, action: &str) {
        if self.chat.busy || self.chat.acts.note.is_some() {
            return self.say("rewind_wait", &[]);
        }
        let Some(path) = self.topic_path() else {
            return;
        };
        let Some(ws) = self.ws().cloned() else { return };
        let kind = self.chat.mode.mode.kind();
        let model = self.chat.session_model();
        let sid = self.chat.session_id.clone();
        let backend_now = if self.chat.backend.is_empty() {
            self.chat
                .topics
                .as_ref()
                .map(|t| t.index.current().backend.clone())
                .unwrap_or_default()
        } else {
            self.chat.backend.clone()
        };
        let pi = self.chat_on_pi();
        let name = self.chat_model_name();
        self.say("handoff_writing", &[("model", &name)]);
        self.chat.acts.note_gen += 1;
        let gen = self.chat.acts.note_gen;
        self.chat.acts.note = Some(Note {
            gen,
            action: action.to_string(),
            model: name,
            written: String::new(),
            text: String::new(),
            ready: false,
        });
        let bus = self.bus.clone();
        std::thread::spawn(move || {
            let r = (|| -> anyhow::Result<String> {
                let setup = prism_core::setup::Setup::load(&ws)?;
                let (_, req) = setup.chat_session(&ws, kind, model.as_deref(), None, &[])?;
                let spec = req.spec;
                // The session carries the conversation when it ran on the same backend; else
                // the model reads the topic's file.
                let carries = !sid.is_empty()
                    && (backend_now.is_empty() || backend_now == spec.backend)
                    && !pi;
                let spec = chatops::note_spec(spec, carries.then_some(sid.as_str()));
                let prompt = chatops::note_prompt(&ws, (!carries).then_some(path.as_str()));
                let backend = setup.backend(Some(&spec.backend))?;
                chatops::write_note(&backend, spec, prompt)
            })()
            .map_err(|e| format!("{e:#}"));
            bus.send(Msg::NoteReady(gen, r));
        });
    }

    /// The note is written: shown for the person to check and change.
    pub(crate) fn on_note_ready(&mut self, gen: u64, r: Result<String, String>) {
        let Some(note) = self.chat.acts.note.as_mut().filter(|n| n.gen == gen) else {
            return;
        };
        match r {
            Ok(text) => {
                note.written = text.clone();
                note.text = text;
                note.ready = true;
            }
            Err(why) => {
                self.chat.acts.note = None;
                self.say("handoff_failed", &[("why", &why)]);
            }
        }
    }

    /// "Use this" (with the note as the person left it) or "Cancel" on the handoff note.
    fn handoff_answer(&mut self, using: bool) {
        let Some(note) = self.chat.acts.note.take() else {
            return;
        };
        if !using {
            return self.say("handoff_cancelled", &[]);
        }
        let text = if note.text.trim().is_empty() {
            note.written
        } else {
            note.text.trim().to_string()
        };
        let Some((ws, cfg, chat, topic)) = self.editor_parts() else {
            return;
        };
        let ed = prism_core::topic_edit::Editor::new(&ws, &cfg.topics);
        if note.action == "here" {
            if let Err(e) = ed.hand_off_here(&chat, &topic, &text) {
                return self.chat.notice(format!("{e:#}"), true);
            }
            if let Some(t) = self.chat.topics.as_mut() {
                t.reload();
                t.forget_told();
            }
            self.switch_fresh();
            self.chat.acts.start_from = None;
            self.chat.acts.pointer = false;
            let words = self.words(
                "handoff_note_here",
                &[("note", &text), ("note_break", "\n\n")],
            );
            self.chat.notice(words, false);
        } else {
            match ed.hand_off_new(&chat, &topic, &text) {
                Ok(done) => {
                    let name = prism_core::topics::Index::load(&ws, &done.chat)
                        .map(|i| i.name())
                        .unwrap_or_default();
                    self.open_saved_chat(&done.chat);
                    self.say("handoff_new_done", &[("name", &name)]);
                }
                Err(e) => self.chat.notice(format!("{e:#}"), true),
            }
        }
    }

    // ---- drawing ----

    /// The questions of the message actions, above the message box.
    pub(super) fn action_cards(&mut self, ui: &mut Ui) {
        self.rewind_card(ui);
        self.replay_card(ui);
        self.handoff_card(ui);
        self.note_card(ui);
    }

    fn rewind_card(&mut self, ui: &mut Ui) {
        if self.chat.acts.rewind.is_none() {
            return;
        }
        let labels =
            ["rewind_delete", "rewind_replay", "rewind_cancel"].map(|k| self.words(k, &[]));
        let Some(ask) = self.chat.acts.rewind.as_mut() else {
            return;
        };
        let mut answer: Option<Option<bool>> = None;
        needs_you(ui, "Later messages", |ui, t| {
            question(ui, t, &ask.question);
            if let Some((label, on)) = ask.undo.as_mut() {
                ui.checkbox(on, label.as_str());
            }
            ui.horizontal(|ui| {
                if primary_button(ui, &labels[0]).clicked() {
                    answer = Some(Some(false));
                }
                if button(ui, &labels[1]).clicked() {
                    answer = Some(Some(true));
                }
                if quiet_button(ui, &labels[2]).clicked() {
                    answer = Some(None);
                }
            });
        });
        let Some(answer) = answer else { return };
        let Some(ask) = self.chat.acts.rewind.take() else {
            return;
        };
        match answer {
            Some(replay) => {
                let undo = ask.undo.is_some_and(|(_, on)| on);
                self.rewind_run(ask.n, &ask.text, Later { replay, undo });
            }
            None => self.say("rewind_cancelled", &[]),
        }
    }

    fn replay_card(&mut self, ui: &mut Ui) {
        if !self.chat.acts.replay_paused || self.chat.busy {
            return;
        }
        let n = self.chat.acts.replay.len();
        if n == 0 {
            self.chat.acts.replay_paused = false;
            return;
        }
        let (what, _) = chatops::messages_word(n);
        let text = self.words(
            "replay_paused",
            &[("count", &n.to_string()), ("what", what)],
        );
        let (go_on, stop) = (self.words("replay_go", &[]), self.words("replay_stop", &[]));
        let mut answer = None;
        needs_you(ui, "Replay paused", |ui, t| {
            question(ui, t, &text);
            ui.horizontal(|ui| {
                if primary_button(ui, &go_on).clicked() {
                    answer = Some(true);
                }
                if button(ui, &stop).clicked() {
                    answer = Some(false);
                }
            });
        });
        if let Some(go) = answer {
            self.chat.acts.replay_paused = false;
            if go {
                self.replay_next();
            } else {
                self.stop_replay();
            }
        }
    }

    fn handoff_card(&mut self, ui: &mut Ui) {
        let Some(text) = self.chat.acts.handoff.clone() else {
            return;
        };
        let can_compact = !self.chat_on_pi();
        let labels = [
            "handoff_compact",
            "handoff_here",
            "handoff_new",
            "handoff_later",
        ]
        .map(|k| self.words(k, &[]));
        let mut answer: Option<&str> = None;
        needs_you(ui, "Hand off", |ui, t| {
            question(ui, t, &text);
            ui.horizontal_wrapped(|ui| {
                if can_compact && button(ui, &labels[0]).clicked() {
                    answer = Some("compact");
                }
                if primary_button(ui, &labels[1]).clicked() {
                    answer = Some("here");
                }
                if button(ui, &labels[2]).clicked() {
                    answer = Some("new");
                }
                if quiet_button(ui, &labels[3]).clicked() {
                    answer = Some("later");
                }
            });
        });
        let Some(key) = answer else { return };
        self.chat.acts.handoff = None;
        match key {
            "compact" => self.compact(),
            "here" | "new" => self.start_note(key),
            _ => {}
        }
    }

    fn note_card(&mut self, ui: &mut Ui) {
        let Some(note) = self.chat.acts.note.as_mut() else {
            return;
        };
        if !note.ready {
            return;
        }
        let where_ = if note.action == "new" {
            "Handoff note for a new chat"
        } else {
            "Handoff note for a fresh start in this chat"
        };
        let mut answer = None;
        needs_you(ui, "Handoff note card", |ui, t| {
            ui.horizontal(|ui| {
                chip_icon(ui, Some(Icon::Error), "Needs you", &t.needs_you);
                ui.label(RichText::new(where_).color(t.text_primary));
                if !note.model.is_empty() {
                    ui.label(
                        RichText::new(format!("by {}", note.model))
                            .size(12.0)
                            .color(t.text_secondary),
                    );
                }
            });
            ui.label(
                RichText::new("Change it if you like; the fresh start reads it as written here.")
                    .size(12.0)
                    .color(t.text_secondary),
            );
            let r = ui.add(
                egui::TextEdit::multiline(&mut note.text)
                    .desired_rows(6)
                    .desired_width(f32::INFINITY)
                    .font(theme::input()),
            );
            accessible_name(ui.ctx(), &r, "Handoff note");
            ui.horizontal(|ui| {
                if primary_button(ui, "Use this").clicked() {
                    answer = Some(true);
                }
                if button(ui, "Cancel").clicked() {
                    answer = Some(false);
                }
            });
        });
        if let Some(using) = answer {
            self.handoff_answer(using);
        }
    }

    /// Over the message box while a message is edited: which one, and Cancel (Esc).
    pub(super) fn edit_bar(&mut self, ui: &mut Ui) {
        let Some(n) = self.chat.acts.editing else {
            return;
        };
        let t = *theme::current(ui.ctx());
        let mut cancel = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        egui::Frame::new()
            .fill(t.surface_app)
            .corner_radius(4)
            .inner_margin(egui::Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    crate::icons::icon_colored(ui, Icon::Edit, 14.0, t.accent_fg);
                    ui.label(
                        RichText::new(format!(
                            "Editing message {}… Enter runs it again from there.",
                            n + 1
                        ))
                        .text_style(theme::dense())
                        .color(t.text_primary),
                    );
                    if button_compact(ui, "Cancel", true).clicked() {
                        cancel = true;
                    }
                });
            });
        ui.add_space(4.0);
        if cancel {
            self.chat.acts.editing = None;
            self.chat.input.clear();
            self.chat.focus_input = true;
        }
    }
}
