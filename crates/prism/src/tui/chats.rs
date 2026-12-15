//! The chat list (Ctrl+L in Chat): this project's saved chats as a tree, each with its topics
//! under it. ↑↓ choose, → opens a chat's topics, ← closes them (or goes up from a topic), Enter
//! opens the chat (on Auto) or the topic (chosen), Esc closes the list. Edits are the `/topic:*`
//! and `/msg:*` commands.

use super::app::App;
use super::chat::Entry;
use super::theme::Tok;
use crossterm::event::{KeyCode, KeyEvent};
use prism_core::topic_edit::Block;
use prism_core::topics::{Index, Topics};
use ratatui::text::{Line, Span};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct ChatList {
    sel: usize,
    /// Chats shown open (their topics listed).
    open: BTreeSet<String>,
}

/// One line of the list: a chat, or a topic of it.
struct Row {
    chat: String,
    topic: Option<String>,
    text: String,
    here: bool,
}

const SHOWN: usize = 12;

impl App {
    fn chat_rows(&self, list: &ChatList) -> Vec<Row> {
        let current = self.chat.topics.as_ref().map(|t| t.index.chat.clone());
        let current_topic = self.chat.topics.as_ref().map(|t| t.index.current.clone());
        let now = prism_core::topics::now();
        let mut out = Vec::new();
        for i in Index::all(&self.ws)
            .into_iter()
            .filter(|i| i.threads.iter().any(|t| !t.messages.is_empty()))
        {
            let topics: Vec<_> = i
                .threads
                .iter()
                .filter(|t| !t.label.is_empty() || !t.messages.is_empty())
                .collect();
            let open = list.open.contains(&i.chat);
            let arrow = if open { "▾" } else { "▸" };
            let here_chat = current.as_deref() == Some(i.chat.as_str());
            out.push(Row {
                chat: i.chat.clone(),
                topic: None,
                text: format!(
                    "{arrow} {}  ({} topics, {})",
                    i.name(),
                    topics.len(),
                    super::words::ago(now.saturating_sub(i.last_used()))
                ),
                here: here_chat,
            });
            if open {
                for t in topics {
                    let label = if t.label.is_empty() {
                        "Untitled topic"
                    } else {
                        &t.label
                    };
                    out.push(Row {
                        chat: i.chat.clone(),
                        topic: Some(t.id.clone()),
                        text: format!("    {label}  ({})", t.turns.max(t.messages.len())),
                        here: here_chat && current_topic.as_deref() == Some(t.id.as_str()),
                    });
                }
            }
        }
        out
    }

    /// Ctrl+L: open the list, the chat on screen open in it.
    pub(super) fn chat_list_open(&mut self) {
        let mut list = ChatList::default();
        if let Some(t) = &self.chat.topics {
            list.open.insert(t.index.chat.clone());
        }
        let rows = self.chat_rows(&list);
        list.sel = rows.iter().position(|r| r.here).unwrap_or(0);
        self.chat.list = Some(list);
    }

    /// Keys while the list is open; true when it took the key.
    pub(super) fn chat_list_key(&mut self, k: KeyEvent) -> bool {
        let Some(mut list) = self.chat.list.take() else {
            return false;
        };
        let rows = self.chat_rows(&list);
        let at = list.sel.min(rows.len().saturating_sub(1));
        let row = rows.get(at);
        match k.code {
            KeyCode::Esc => return true,
            KeyCode::Up => list.sel = at.saturating_sub(1),
            KeyCode::Down => list.sel = (at + 1).min(rows.len().saturating_sub(1)),
            KeyCode::Right => {
                if let Some(r) = row.filter(|r| r.topic.is_none()) {
                    list.open.insert(r.chat.clone());
                }
            }
            KeyCode::Left => {
                if let Some(r) = row {
                    if r.topic.is_some() {
                        list.sel = rows
                            .iter()
                            .position(|p| p.chat == r.chat && p.topic.is_none())
                            .unwrap_or(at);
                    } else {
                        list.open.remove(&r.chat);
                    }
                }
            }
            KeyCode::Enter => {
                if let Some(r) = row {
                    let (chat, topic) = (r.chat.clone(), r.topic.clone());
                    self.chat_open_saved(&chat, topic.as_deref());
                }
                return true;
            }
            _ => {}
        }
        self.chat.list = Some(list);
        true
    }

    /// The list, boxed, for the lines above the message line.
    pub(super) fn chat_list_lines(&self, width: usize) -> Vec<Line<'static>> {
        let th = self.theme;
        let Some(list) = &self.chat.list else {
            return Vec::new();
        };
        let rows = self.chat_rows(list);
        let w = width.saturating_sub(4).max(20);
        let fit = |s: &str| super::widgets::trunc(s, w);
        let mut out = vec![Line::styled(
            "┌ Chats · ↑↓ choose · → ← open or close · Enter opens · Esc closes",
            th.fg(Tok::Accent),
        )];
        if rows.is_empty() {
            out.push(Line::from(vec![
                Span::styled("│ ", th.fg(Tok::Accent)),
                Span::styled("No saved chats yet.", th.dim()),
            ]));
        }
        let sel = list.sel.min(rows.len().saturating_sub(1));
        let start = sel.saturating_sub(SHOWN - 1);
        for (i, r) in rows.iter().enumerate().skip(start).take(SHOWN) {
            let pointer = if i == sel { "›" } else { " " };
            let mark = if r.here { " ●" } else { "" };
            let style = if i == sel {
                th.bold(Tok::Accent)
            } else if r.topic.is_some() {
                th.dim()
            } else {
                th.text()
            };
            out.push(Line::from(vec![
                Span::styled("│", th.fg(Tok::Accent)),
                Span::styled(fit(&format!("{pointer} {}{mark}", r.text)), style),
            ]));
        }
        out.push(Line::styled(
            "└ Edit with /topic:rename, /topic:merge, /topic:move, /topic:extract, /topic:delete, /msg:move",
            th.dim(),
        ));
        out
    }

    /// Reopen a saved chat: its conversation from the topic file, its session resumed with the
    /// next message. On a topic: that topic, chosen for the next messages.
    pub(super) fn chat_open_saved(&mut self, chat: &str, topic: Option<&str>) {
        if self.chat.switch_card.is_some() {
            let note = prism_core::templates::message(Some(&self.ws), "chat_switch_choice", &[]);
            return self.set_flash(note, true);
        }
        if self.chat.busy() || self.chat.waiting_to_switch() {
            return self.set_flash("Wait until the answer is finished.", true);
        }
        let cfg = &self.rl.setup.config;
        let Some(mut t) = Topics::open_chat(&self.ws, &cfg.topics, &cfg.backend, chat) else {
            return self.set_flash("That chat could not be opened.", true);
        };
        if let Some(id) = topic.filter(|id| t.index.thread(id).is_some()) {
            t.index.current = id.to_string();
            t.pin(Some(id));
            let _ = t.index.save(&self.ws);
        }
        if let Some(c) = self.chat.live.take() {
            c.close();
        }
        let mut items = Vec::new();
        let mut n = 0;
        for b in t.blocks() {
            match b {
                Block::Turn { user, answer, meta } => {
                    let turn = Some(n);
                    n += 1;
                    if !user.is_empty() {
                        // The lines that named attached files show as the files again.
                        let (files, user) =
                            prism_core::modes::split_attachments(Some(&self.ws), &user);
                        items.push(Entry::User {
                            text: user,
                            queued: false,
                            at: String::new(),
                            turn,
                            files: files
                                .iter()
                                .map(|f| f.rsplit('/').next().unwrap_or(f).to_string())
                                .collect(),
                        });
                    }
                    // What the turn did, as its one row (with /undo while it can be undone).
                    if let Some(m) = prism_core::topic_edit::TurnMeta::parse(&meta) {
                        if !m.tools.is_empty() {
                            let chat = t.index.chat.clone();
                            let checkpoint = m.checkpoint.filter(|id| {
                                prism_core::checkpoint::can_undo(&self.ws.root, &chat, id)
                            });
                            items.push(Entry::activity_row(&m.tools, checkpoint));
                        }
                    }
                    if !answer.is_empty() {
                        items.push(Entry::Assistant {
                            text: answer,
                            at: String::new(),
                            turn,
                        });
                    }
                }
                Block::Note(n) => items.push(Entry::Note(n)),
            }
        }
        let session = t.index.current().session.clone();
        self.chat.items = items;
        self.chat.shown_topic = Some(t.index.current().label.clone());
        self.chat.topics = Some(t);
        self.chat.mode_loaded = false;
        self.chat.resume_with(session);
    }
}
