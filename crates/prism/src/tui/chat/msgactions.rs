//! The actions of the chat's messages in the terminal: Alt+↑/↓ selects a message, Enter opens its
//! actions (Copy, Edit, Resend, Branch from here, Summarize and fork, Summarize and clear, Hand
//! off), each also a slash command (`/msg:edit N words`, `/msg:resend N`, `/msg:branch N`,
//! `/chat:handoff`, `/chat:compact`, `/chat:summarize-fork`, `/chat:summarize-clear`). The topic
//! files are changed by `prism_core::topic_edit`; the words come from `messages.md`.

use super::{App, Entry, Msg};
use crate::tui::theme::Tok;
use crate::tui::widgets::wrap;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use prism_core::chatops::{self, Action, Later};
use prism_core::lineedit::{Editor, Key};
use prism_core::modes;
use prism_core::stream::Event;
use prism_core::topics::ForkFrom;
use ratatui::text::{Line, Span};
use std::collections::VecDeque;

/// What the actions keep between keys and turns.
#[derive(Default)]
pub(in crate::tui) struct Acts {
    /// The selected message (an index of the chat's items).
    pub sel: Option<usize>,
    /// Its actions card is open.
    pub menu: bool,
    /// A question with keys (what happens to later messages, the replay, the handoff).
    pub pick: Option<Pick>,
    /// The message (number from 0) whose words are in the composer to be edited.
    pub editing: Option<usize>,
    /// The handoff note in the composer, waiting for Enter (use it) or Esc.
    pub note: Option<Note>,
    /// The note is being written.
    pub writing: bool,
    /// The person's later messages a Replay still sends, in order.
    pub replay: VecDeque<String>,
    /// The next session forks this one (a rewind of a Claude chat).
    pub start_from: Option<ForkFrom>,
    /// The next message hands a fresh session the topic's latest messages.
    pub pointer: bool,
    /// ... and they were said with another model.
    pub switched: bool,
    /// The number of the message the answers that come now belong to.
    pub cur_turn: Option<usize>,
    /// The backend of the running session (kept with each turn).
    pub backend: String,
    /// The assistant message id of the running turn (where a fork stops).
    pub msg: String,
}

pub(in crate::tui) enum PickKind {
    Rewind { n: usize, text: String },
    Replay,
    Handoff,
}

pub(in crate::tui) struct Pick {
    kind: PickKind,
    text: String,
    /// (key, answer, label)
    keys: Vec<(char, &'static str, String)>,
    /// The undo box: ticked, and its label.
    undo: Option<(bool, String)>,
}

pub(in crate::tui) struct Note {
    action: String,
    written: String,
    model: String,
}

impl App {
    fn words(&self, key: &str, vars: &[(&str, &str)]) -> String {
        prism_core::templates::message(Some(&self.ws), key, vars)
    }

    fn say(&mut self, key: &str, vars: &[(&str, &str)]) {
        let text = self.words(key, vars);
        self.chat_note(text);
    }

    /// The chat's model setting now (the picked one, else Auto's, else the config's).
    fn act_model(&self) -> String {
        self.chat_model()
            .unwrap_or_else(|| self.rl.setup.config.model.clone())
    }

    /// The current topic's file, as the agent is told it.
    fn act_topic_path(&self) -> Option<String> {
        let t = self.chat.topics.as_ref()?;
        let rel = prism_core::topics::topic_file_rel(&t.index.chat, &t.index.current);
        Some(self.ws.root.join(rel).display().to_string())
    }

    /// A typed line that is one of the actions' commands: run it (true).
    pub(in crate::tui) fn act_command(&mut self, line: &str) -> bool {
        let last = self.chat.topics.as_ref().and_then(|t| t.last_turn());
        let Some(parsed) = chatops::parse(line, last) else {
            return false;
        };
        match parsed {
            Ok(a) => self.act(a),
            Err(key) => {
                let n = line.split_whitespace().nth(1).unwrap_or("").to_string();
                self.say(key, &[("n", &n)]);
            }
        }
        true
    }

    fn act(&mut self, a: Action) {
        if self.api.is_remote() {
            return self.act_remote(a);
        }
        if self.chat.topics.is_none() {
            return self.say("actions_no_topics", &[]);
        }
        if self.chat.busy() || self.chat.acts.writing || !self.chat.acts.replay.is_empty() {
            return self.say("rewind_wait", &[]);
        }
        match a {
            Action::Edit { n, text, later } => self.act_rewind(n, Some(text), later),
            Action::Resend { n, later } => self.act_rewind(n, None, later),
            Action::Branch { n } => self.act_branch(n),
            Action::Handoff => {
                let model = words_model(&self.act_model());
                let text = self.words("handoff_ask", &[("model", &model)]);
                self.act_handoff_card(text);
            }
            Action::Compact => self.act_compact(),
            Action::SummarizeFork => self.act_start_note("new"),
            Action::SummarizeClear => self.act_start_note("here"),
        }
    }

    /// A chat on another computer: its holder runs the action; the choice an Edit or a Resend
    /// needs is asked here first and rides with the command.
    fn act_remote(&mut self, a: Action) {
        let line = match a {
            Action::Edit { n, text, later } => match later.or_else(|| self.act_view_later(n)) {
                Some(l) => format!("/msg:edit {} later={} {text}", n + 1, l.key()),
                None => return self.act_ask_rewind(n, text, 0),
            },
            Action::Resend { n, later } => match later.or_else(|| self.act_view_later(n)) {
                Some(l) => format!("/msg:resend {} later={}", n + 1, l.key()),
                None => return self.act_ask_rewind(n, String::new(), 0),
            },
            Action::Branch { n } => format!("/msg:branch {}", n + 1),
            Action::Handoff => "/chat:handoff".into(),
            Action::Compact => "/chat:compact".into(),
            Action::SummarizeFork => "/chat:summarize-fork".into(),
            Action::SummarizeClear => "/chat:summarize-clear".into(),
        };
        self.remote_send(&line, false, None);
    }

    /// For a remote chat: with no later message of the person on screen nothing needs asking.
    fn act_view_later(&self, n: usize) -> Option<Later> {
        let later = self
            .chat
            .items
            .iter()
            .any(|i| matches!(i, Entry::User { turn: Some(t), .. } if *t > n));
        (!later).then_some(Later {
            replay: false,
            undo: false,
        })
    }

    /// Edit (`new` words) or Resend message `n`; with later messages of the person the card asks
    /// what happens to them first (unless `later` says).
    fn act_rewind(&mut self, n: usize, new: Option<String>, later: Option<Later>) {
        let Some(t) = self.chat.topics.as_ref() else {
            return;
        };
        let (chat, topic) = (t.index.chat.clone(), t.index.current.clone());
        let last = t.last_turn().unwrap_or(n);
        let ed = prism_core::topic_edit::Editor::new(&self.ws, &self.rl.setup.config.topics);
        let Some(plan) =
            chatops::rewind_plan(&self.ws, &ed, &chat, &topic, n, last, new.as_deref())
        else {
            return self.say("rewind_no_message", &[("n", &(n + 1).to_string())]);
        };
        let later = later.or((plan.mine_after == 0).then_some(Later {
            replay: false,
            undo: false,
        }));
        match later {
            Some(l) => self.act_rewind_run(n, &plan.text, l),
            None => self.act_ask_rewind(n, plan.text, plan.undoable),
        }
    }

    fn act_ask_rewind(&mut self, n: usize, text: String, undoable: usize) {
        let mine_after = self
            .chat
            .items
            .iter()
            .filter(|i| matches!(i, Entry::User { turn: Some(t), .. } if *t > n))
            .count()
            .max(1);
        let (what, them) = chatops::messages_word(mine_after);
        let q = self.words(
            "rewind_ask",
            &[
                ("count", &mine_after.to_string()),
                ("what", what),
                ("them", them),
            ],
        );
        let undo = (undoable > 0).then(|| {
            (
                true,
                self.words(
                    "rewind_undo",
                    &[
                        ("n", &undoable.to_string()),
                        ("turns", if undoable == 1 { "turn" } else { "turns" }),
                    ],
                ),
            )
        });
        self.chat.acts.pick = Some(Pick {
            kind: PickKind::Rewind { n, text },
            text: q,
            keys: vec![
                ('d', "delete", self.words("rewind_delete", &[])),
                ('r', "replay", self.words("rewind_replay", &[])),
                ('c', "cancel", self.words("rewind_cancel", &[])),
            ],
            undo,
        });
    }

    /// Cut message `n` and what follows from the topic, then run `text` in its place.
    fn act_rewind_run(&mut self, n: usize, text: &str, later: Later) {
        if self.api.is_remote() {
            let line = if text.is_empty() {
                format!("/msg:resend {} later={}", n + 1, later.key())
            } else {
                format!("/msg:edit {} later={} {text}", n + 1, later.key())
            };
            return self.remote_send(&line, false, None);
        }
        let Some(t) = self.chat.topics.as_ref() else {
            return;
        };
        let (chat, topic) = (t.index.chat.clone(), t.index.current.clone());
        let ed = prism_core::topic_edit::Editor::new(&self.ws, &self.rl.setup.config.topics);
        let cut = match ed.rewind(&chat, &topic, n) {
            Ok(c) => c,
            Err(e) => return self.chat_error(format!("{e:#}")),
        };
        self.act_rewound(n);
        if later.undo {
            let key = self.chat_mode_key();
            for (words, _) in chatops::undo_cut(&self.ws, &key, &chat, &cut) {
                self.chat_note(words);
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
        // The next session continues the old one up to the message before (or starts fresh,
        // told where the earlier messages are).
        if let Some(c) = self.chat.live.take() {
            c.close();
        }
        self.chat.succeeded = false;
        self.chat.sid.clear();
        self.chat.acts.start_from = cut.from.clone();
        self.chat.acts.pointer = cut.had_history && cut.from.is_none();
        self.act_rerun(text);
    }

    /// Take message `n` and everything after it off the screen.
    fn act_rewound(&mut self, n: usize) {
        let at = self.chat.items.iter().position(|i| {
            matches!(i, Entry::User { turn: Some(t), .. } | Entry::Assistant { turn: Some(t), .. } if *t >= n)
        });
        if let Some(at) = at {
            self.chat.items.truncate(at);
        }
        self.chat.acts.sel = None;
        self.chat.selected_tool = None;
    }

    /// Run one of the person's messages again in the current topic, shown as theirs.
    fn act_rerun(&mut self, text: &str) {
        let (_, shown) = modes::split_attachments(Some(&self.ws), text);
        let sent = self
            .chat
            .topics
            .as_mut()
            .map(|t| t.message_here(text))
            .unwrap_or_else(|| text.to_string());
        self.chat.shown = Some(shown);
        self.chat_message(&sent, false);
    }

    /// Branch from message `n`: a new chat with the conversation up to it (Ctrl+L opens it).
    fn act_branch(&mut self, n: usize) {
        let Some(t) = self.chat.topics.as_ref() else {
            return;
        };
        let (chat, topic) = (t.index.chat.clone(), t.index.current.clone());
        let ed = prism_core::topic_edit::Editor::new(&self.ws, &self.rl.setup.config.topics);
        match ed.branch_chat(&chat, &topic, n) {
            Ok(done) => {
                let name = prism_core::topics::Index::load(&self.ws, &done.chat)
                    .map(|i| i.name())
                    .unwrap_or_default();
                self.say("branched", &[("name", &name)]);
            }
            Err(_) => self.say("rewind_no_message", &[("n", &(n + 1).to_string())]),
        }
    }

    fn act_handoff_card(&mut self, text: String) {
        let keys = vec![
            ('c', "compact", self.words("handoff_compact", &[])),
            ('h', "here", self.words("handoff_here", &[])),
            ('n', "new", self.words("handoff_new", &[])),
            ('l', "later", self.words("handoff_later", &[])),
        ];
        self.chat.acts.pick = Some(Pick {
            kind: PickKind::Handoff,
            text,
            keys,
            undo: None,
        });
    }

    /// Compact, done by Prism as the holder does it: the model writes a summary in a fork of
    /// its session, and the next message starts a fresh session from it and the latest messages.
    pub(super) fn act_compact(&mut self) {
        if self.chat.busy() || self.chat.acts.writing || self.chat.acts.note.is_some() {
            return self.say("compact_wait", &[]);
        }
        if !self.chat.succeeded || self.chat.sid.is_empty() {
            let model = words_model(&self.act_model());
            return self.say("compact_none", &[("model", &model)]);
        }
        self.act_start_note("compact");
    }

    /// Ask the chat's own model for a handoff note (`here` or `new`), off this thread.
    fn act_start_note(&mut self, action: &str) {
        let Some(path) = self.act_topic_path() else {
            return;
        };
        let setup = &self.rl.setup;
        let model = self.chat_model();
        let kind = self.chat.mode.mode.kind();
        let mut spec =
            match setup.chat_session(&self.ws, kind, model.as_deref(), None, &self.chat.enabled) {
                Ok((_, req)) => req.spec,
                Err(e) => return self.chat_error(format!("{e:#}")),
            };
        // The chat's own effort (it does not change what the cache holds).
        if !self.chat.effort.is_empty() {
            spec.effort = self.chat.effort.clone();
        }
        let backend = match setup.backend(Some(&spec.backend)) {
            Ok(b) => b,
            Err(e) => return self.chat_error(format!("{e:#}")),
        };
        // The session carries the conversation when it runs on the same backend and can still be
        // continued (pi forks its session file); else the model reads the topic's file.
        let carries = self.chat.succeeded
            && !self.chat.sid.is_empty()
            && self.chat.acts.backend == spec.backend
            && backend.can_continue(&self.chat.sid, None);
        let spec = chatops::note_spec(spec, carries.then_some(self.chat.sid.as_str()));
        let prompt = chatops::note_prompt(&self.ws, (!carries).then_some(path.as_str()));
        if action != "compact" {
            let name = words_model(&self.act_model());
            self.say("handoff_writing", &[("model", &name)]);
        }
        self.chat.acts.writing = true;
        let (tx, action) = (self.tx.clone(), action.to_string());
        std::thread::spawn(move || {
            let r = chatops::write_note(&backend, spec, prompt).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::HandoffNote(action, r));
        });
    }

    /// The note is written: it goes in the composer to be checked (Enter uses it, Esc cancels).
    pub(in crate::tui) fn act_note_ready(&mut self, action: String, r: Result<String, String>) {
        self.chat.acts.writing = false;
        match r {
            // A compaction uses the note as written.
            Ok(note) if action == "compact" => {
                self.chat.acts.note = Some(Note {
                    action,
                    written: note,
                    model: words_model(&self.act_model()),
                });
                self.act_note_use("");
            }
            Ok(note) => {
                self.chat.input = Editor::new();
                self.chat.input.apply(Key::Paste(note.clone()));
                self.chat.acts.note = Some(Note {
                    action,
                    written: note,
                    model: words_model(&self.act_model()),
                });
            }
            Err(why) if action == "compact" => self.say("compact_failed", &[("why", &why)]),
            Err(why) => self.say("handoff_failed", &[("why", &why)]),
        }
    }

    /// Enter on the note: hand off with it as the person left it.
    fn act_note_use(&mut self, text: &str) {
        let Some(n) = self.chat.acts.note.take() else {
            return;
        };
        self.chat.input = Editor::new();
        let note = if text.trim().is_empty() {
            n.written
        } else {
            text.trim().to_string()
        };
        let Some(t) = self.chat.topics.as_ref() else {
            return;
        };
        let (chat, topic) = (t.index.chat.clone(), t.index.current.clone());
        let ed = prism_core::topic_edit::Editor::new(&self.ws, &self.rl.setup.config.topics);
        if n.action == "here" || n.action == "compact" {
            let compact = n.action == "compact";
            let done = if compact {
                ed.compact_here(&chat, &topic, &note)
            } else {
                ed.hand_off_here(&chat, &topic, &note)
            };
            if let Err(e) = done {
                return self.chat_error(format!("{e:#}"));
            }
            if let Some(t) = self.chat.topics.as_mut() {
                t.reload();
                t.forget_told();
            }
            if let Some(c) = self.chat.live.take() {
                c.close();
            }
            self.chat.succeeded = false;
            self.chat.sid.clear();
            self.chat.acts.start_from = None;
            self.chat.ctx_tokens = None;
            // The fresh session is handed the topic's latest messages too, not only the note.
            self.chat.acts.pointer |= compact;
            let line = if compact {
                "compact_note"
            } else {
                "handoff_note_here"
            };
            let text = self.words(line, &[("note", &note), ("note_break", "\n\n")]);
            self.chat_note(text);
        } else {
            match ed.hand_off_new(&chat, &topic, &note) {
                Ok(done) => {
                    let name = prism_core::topics::Index::load(&self.ws, &done.chat)
                        .map(|i| i.name())
                        .unwrap_or_default();
                    self.say("handoff_new_done", &[("name", &name)]);
                    self.chat_open_saved(&done.chat, None);
                }
                Err(e) => self.chat_error(format!("{e:#}")),
            }
        }
    }

    /// What the actions see of the session's events.
    pub(in crate::tui) fn act_seen(&mut self, e: &Event) {
        match e {
            Event::MessageId { id } => self.chat.acts.msg = id.clone(),
            Event::Compacted { .. } => {
                if let Some(t) = self.chat.topics.as_mut() {
                    t.set_handoff_offered(false);
                }
            }
            Event::Error { .. } => self.act_pause_replay(),
            // A remote chat: its holder numbers the messages and cuts them.
            Event::Turn { n, .. } => {
                if let Some(Entry::User { turn, .. }) = self
                    .chat
                    .items
                    .iter_mut()
                    .rev()
                    .find(|i| matches!(i, Entry::User { turn: None, .. }))
                {
                    *turn = Some(*n);
                }
                self.chat.acts.cur_turn = Some(*n);
            }
            Event::Rewound { n, .. } => self.act_rewound(*n),
            _ => {}
        }
    }

    /// After a turn: the replay goes on (or pauses on an error), else past 60% of the model's
    /// window the handoff is suggested once.
    pub(in crate::tui) fn act_after_turn(&mut self, failed: bool) {
        if !self.chat.acts.replay.is_empty() {
            if failed {
                return self.act_pause_replay();
            }
            if let Some(text) = self.chat.acts.replay.pop_front() {
                self.act_rerun(&text);
            }
            return;
        }
        let Some(t) = self.chat.topics.as_ref() else {
            return;
        };
        let cur = t.index.current();
        let offered = cur.handoff_offered || self.chat.acts.pick.is_some();
        let setting = self.act_model();
        let window = prism_core::settings::model_window(&self.rl.setup.config, &setting);
        let Some(pct) = chatops::handoff_due(cur.tokens, window, offered) else {
            return;
        };
        if let Some(t) = self.chat.topics.as_mut() {
            t.set_handoff_offered(true);
        }
        let text = self.words(
            "handoff_suggest",
            &[
                ("pct", &pct.to_string()),
                ("model", &words_model(&setting)),
                ("window", &chatops::window_words(window)),
            ],
        );
        self.act_handoff_card(text);
    }

    fn act_pause_replay(&mut self) {
        if self.chat.acts.replay.is_empty() || self.chat.acts.pick.is_some() {
            return;
        }
        let n = self.chat.acts.replay.len();
        let (what, _) = chatops::messages_word(n);
        let text = self.words(
            "replay_paused",
            &[("count", &n.to_string()), ("what", what)],
        );
        self.chat.acts.pick = Some(Pick {
            kind: PickKind::Replay,
            text,
            keys: vec![
                ('g', "go", self.words("replay_go", &[])),
                ('s', "stop", self.words("replay_stop", &[])),
            ],
            undo: None,
        });
    }

    /// An answer on the card.
    fn act_answer(&mut self, key: &str) {
        let Some(p) = self.chat.acts.pick.take() else {
            return;
        };
        match p.kind {
            PickKind::Rewind { n, text } => {
                let undo = p.undo.is_some_and(|(on, _)| on);
                let later = match key {
                    "delete" => Later {
                        replay: false,
                        undo,
                    },
                    "replay" => Later { replay: true, undo },
                    _ => return self.say("rewind_cancelled", &[]),
                };
                self.act_rewind_run(n, &text, later);
            }
            PickKind::Replay => {
                if key == "go" {
                    if let Some(text) = self.chat.acts.replay.pop_front() {
                        self.act_rerun(&text);
                    }
                } else {
                    let n = std::mem::take(&mut self.chat.acts.replay).len();
                    let (what, _) = chatops::messages_word(n);
                    self.say(
                        "replay_stopped",
                        &[("count", &n.to_string()), ("what", what)],
                    );
                }
            }
            PickKind::Handoff => match key {
                "compact" => self.act_compact(),
                "here" | "new" => self.act_start_note(key),
                _ => {}
            },
        }
    }

    /// The keys of the actions: the card, the note and the edit in the composer, the message
    /// selection (Alt+↑/↓) and its menu (Enter). True when the key was theirs.
    pub(in crate::tui) fn act_key(&mut self, k: KeyEvent) -> bool {
        let plain = k.modifiers.is_empty() || k.modifiers == KeyModifiers::SHIFT;
        if let Some(p) = &mut self.chat.acts.pick {
            if !self.chat.input.is_empty() {
                return false;
            }
            let key = match k.code {
                KeyCode::Esc => Some(if matches!(p.kind, PickKind::Replay) {
                    "stop"
                } else if matches!(p.kind, PickKind::Handoff) {
                    "later"
                } else {
                    "cancel"
                }),
                KeyCode::Char('u') if p.undo.is_some() => {
                    if let Some((on, _)) = &mut p.undo {
                        *on = !*on;
                    }
                    return true;
                }
                KeyCode::Char(c) if plain => {
                    p.keys.iter().find(|(x, _, _)| *x == c).map(|(_, a, _)| *a)
                }
                _ => None,
            };
            if let Some(key) = key {
                self.act_answer(key);
                return true;
            }
            return false;
        }
        if self.chat.acts.menu {
            self.chat.acts.menu = false;
            let Some(i) = self.chat.acts.sel else {
                return true;
            };
            let (mine, text, turn) = match self.chat.items.get(i) {
                Some(Entry::User { text, turn, .. }) => (true, text.clone(), *turn),
                Some(Entry::Assistant { text, turn, .. }) => (false, text.clone(), *turn),
                _ => return true,
            };
            match (k.code, turn) {
                (KeyCode::Char('c'), _) => {
                    crate::tui::remote_view::copy(&text);
                    self.set_flash("Copied.", false);
                }
                (KeyCode::Char('e'), Some(n)) if mine => {
                    self.chat.input = Editor::new();
                    self.chat.input.apply(Key::Paste(text));
                    self.chat.acts.editing = Some(n);
                }
                (KeyCode::Char('r'), Some(n)) if mine => {
                    self.act(Action::Resend { n, later: None })
                }
                (KeyCode::Char('b'), Some(n)) => self.act(Action::Branch { n }),
                (KeyCode::Char('f'), _) => self.act(Action::SummarizeFork),
                (KeyCode::Char('l'), _) => self.act(Action::SummarizeClear),
                (KeyCode::Char('h'), _) => self.act(Action::Handoff),
                _ => {}
            }
            return true;
        }
        if self.chat.acts.note.is_some() || self.chat.acts.editing.is_some() {
            if k.code == KeyCode::Esc {
                self.chat.input = Editor::new();
                self.chat.acts.editing = None;
                if self.chat.acts.note.take().is_some() {
                    self.say("handoff_cancelled", &[]);
                }
                return true;
            }
            return false;
        }
        let alt = k.modifiers == KeyModifiers::ALT;
        match k.code {
            KeyCode::Up | KeyCode::Down if alt => {
                let msgs: Vec<usize> = self
                    .chat
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(_, i)| matches!(i, Entry::User { .. } | Entry::Assistant { .. }))
                    .map(|(n, _)| n)
                    .collect();
                if msgs.is_empty() {
                    return true;
                }
                let at = self
                    .chat
                    .acts
                    .sel
                    .and_then(|s| msgs.iter().position(|m| *m == s))
                    .map(|p| p as i64)
                    .unwrap_or(msgs.len() as i64);
                let d = if k.code == KeyCode::Up { -1 } else { 1 };
                let next = at + d;
                self.chat.acts.sel = (0..msgs.len() as i64)
                    .contains(&next)
                    .then(|| msgs[next as usize]);
                true
            }
            KeyCode::Enter
                if plain && self.chat.input.is_empty() && self.chat.acts.sel.is_some() =>
            {
                self.chat.acts.menu = true;
                true
            }
            KeyCode::Esc if self.chat.acts.sel.is_some() => {
                self.chat.acts.sel = None;
                false
            }
            _ => false,
        }
    }

    /// Enter in the composer while a note or an edit is there (true: it was theirs).
    pub(in crate::tui) fn act_submit(&mut self, text: &str) -> bool {
        if self.chat.acts.note.is_some() {
            self.act_note_use(text);
            return true;
        }
        if let Some(n) = self.chat.acts.editing.take() {
            if !text.trim().is_empty() {
                self.chat_submit(&format!("/msg:edit {} {}", n + 1, text.trim()));
            }
            return true;
        }
        false
    }

    /// The card above the composer: the question with its keys, the note or the edit, or the
    /// selected message's actions.
    pub(in crate::tui) fn act_card_lines(&self, width: usize) -> Vec<Line<'static>> {
        let th = self.theme;
        let w = width.saturating_sub(4).max(20);
        let bar = |text: String, style| {
            Line::from(vec![
                Span::styled("│ ", th.fg(Tok::Error)),
                Span::styled(text, style),
            ])
        };
        let a = &self.chat.acts;
        if let Some(p) = &a.pick {
            let mut out = vec![Line::styled("┌ Needs you ──", th.fg(Tok::Error))];
            for l in wrap(&p.text, w) {
                out.push(bar(l, th.text()));
            }
            if let Some((on, label)) = &p.undo {
                let tick = if *on { "[x]" } else { "[ ]" };
                out.push(bar(format!("u {tick} {label}"), th.text()));
            }
            let keys: Vec<String> = p.keys.iter().map(|(c, _, l)| format!("{c} {l}")).collect();
            out.push(bar(keys.join(" · "), th.fg(Tok::Accent)));
            return out;
        }
        if let Some(n) = &a.note {
            let place = if n.action == "new" {
                "handoff_where_new"
            } else {
                "handoff_where_here"
            };
            let text = self.words(
                "handoff_edit",
                &[("where", &self.words(place, &[])), ("model", &n.model)],
            );
            return wrap(&text, w)
                .into_iter()
                .map(|l| bar(l, th.text()))
                .collect();
        }
        if let Some(n) = a.editing {
            let text = self.words("edit_bar", &[("n", &(n + 1).to_string())]);
            return vec![bar(text, th.fg(Tok::Accent))];
        }
        if a.menu {
            let mine = matches!(
                a.sel.and_then(|i| self.chat.items.get(i)),
                Some(Entry::User { .. })
            );
            let key = if mine {
                "actions_keys_mine"
            } else {
                "actions_keys_answer"
            };
            let mut out = vec![Line::styled("┌ Message actions ──", th.fg(Tok::Accent))];
            for l in wrap(&self.words(key, &[]), w) {
                out.push(Line::from(vec![
                    Span::styled("│ ", th.fg(Tok::Accent)),
                    Span::styled(l, th.fg(Tok::Accent)),
                ]));
            }
            return out;
        }
        Vec::new()
    }
}

/// A model setting as people read it.
fn words_model(setting: &str) -> String {
    prism_core::words::model_name(setting)
}
