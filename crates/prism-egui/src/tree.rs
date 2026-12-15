//! The sidebar's chat tree: every chat with a disclosure arrow and its topics under it, right-click
//! menus on both, and the edits they start (rename, new topic, import, merge, move, extract,
//! delete). Nothing here is modal: renames, pickers and delete confirmations open inline under
//! the row. Every edit goes through `prism_core::topic_edit`.

use crate::app::App;
use crate::icons::{self, Icon};
use crate::theme::Tokens;
use crate::views::chat::ChatState;
use crate::widgets::*;
use egui::{FontId, Pos2, Rect, RichText, Sense, Ui, Vec2};
use prism_core::topic_edit::{Editor, Target};
use prism_core::topics::{Index, Thread};

/// What opens inline under a row.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Inline {
    /// A name being typed (`topic` None: the chat's own name).
    Rename {
        chat: String,
        topic: Option<String>,
        text: String,
    },
    DeleteChat(String),
    DeleteTopic(String, String),
    /// Pick the topic of this chat to merge into.
    MergeInto(String, String),
    /// Pick the chat to move the topic to.
    MoveToChat(String, String),
    /// Pick a topic of another chat to import into this one.
    ImportInto(String),
}

#[derive(Default)]
pub(crate) struct TreeState {
    pub(crate) inline: Option<Inline>,
    /// The rename box takes the keyboard once when it opens.
    focus: bool,
    /// The topic just made from the menu, whose name is being typed.
    named_new: Option<String>,
    /// The project and chat rows the last frame painted: (title, state word).
    pub(crate) painted: Vec<(String, &'static str)>,
}

/// An edit of topics or messages on disk.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Edit {
    RenameChat(String, String),
    RenameTopic(String, String, String),
    NewTopic(String),
    Import {
        into: String,
        from: String,
        topic: String,
    },
    DeleteChat(String),
    Merge {
        chat: String,
        from: String,
        into: String,
    },
    MoveTopic {
        chat: String,
        topic: String,
        to: String,
    },
    Extract(String, String),
    DeleteTopic(String, String),
    Messages {
        chat: String,
        topic: String,
        picked: Vec<usize>,
        to: Target,
    },
}

impl Edit {
    /// The chats the edit changes.
    fn chats(&self) -> Vec<&str> {
        match self {
            Edit::RenameChat(c, _)
            | Edit::RenameTopic(c, _, _)
            | Edit::NewTopic(c)
            | Edit::DeleteChat(c)
            | Edit::Extract(c, _)
            | Edit::DeleteTopic(c, _) => vec![c],
            Edit::Import { into, from, .. } => vec![into, from],
            Edit::Merge { chat, .. } => vec![chat],
            Edit::MoveTopic { chat, to, .. } => vec![chat, to],
            Edit::Messages { chat, to, .. } => match to {
                Target::Topic { chat: t, .. } | Target::NewTopic { chat: t, .. } => vec![chat, t],
                _ => vec![chat],
            },
        }
    }
}

enum Act {
    Toggle(String, bool),
    OpenChat(String),
    OpenTopic(String, String),
    Inline(Inline),
    Cancel,
    Edit(Edit),
}

/// The topics a chat shows under it: those with a name or a message.
/// When a chat was last used, for sorting it into recent or "Earlier". A live chat (on screen
/// or away) is in use now, even before its first answer has ended (the demo video showed a new
/// chat as "Earlier (1)" during its first answer).
fn used(i: &Index, live: &[String], now: u64) -> u64 {
    if live.contains(&i.chat) {
        now
    } else {
        i.last_used()
    }
}

fn shown_topics(i: &Index) -> Vec<&Thread> {
    i.threads
        .iter()
        .filter(|t| !t.label.is_empty() || !t.messages.is_empty())
        .collect()
}

pub(crate) fn chat_name(index: &Index) -> String {
    let name = index.name();
    if name == index.chat {
        "Untitled chat".into()
    } else {
        name
    }
}

fn topic_name(t: &Thread) -> String {
    if t.label.is_empty() {
        "Untitled topic".into()
    } else {
        t.label.clone()
    }
}

impl App {
    /// The project and chat rows of the sidebar as last painted: (title, state word), in order.
    pub fn tree_rows(&self) -> Vec<(String, String)> {
        self.tree
            .painted
            .iter()
            .map(|(t, s)| (t.clone(), s.to_string()))
            .collect()
    }

    fn ws_key(&self) -> String {
        self.ws()
            .map(|w| w.root.display().to_string())
            .unwrap_or_default()
    }

    /// Open in the tree: what the person chose, else open only for the chat on screen.
    fn tree_open(&self, chat: &str, on_screen: bool) -> bool {
        self.settings
            .expanded
            .get(&self.ws_key())
            .and_then(|m| m.get(chat))
            .copied()
            .unwrap_or(on_screen)
    }

    fn set_tree_open(&mut self, chat: &str, open: bool) {
        let key = self.ws_key();
        self.settings
            .expanded
            .entry(key)
            .or_default()
            .insert(chat.to_string(), open);
        self.settings.save(&self.cfg.config_dir);
    }

    /// The state of the open project: what needs the person first, then what runs, then the
    /// last known state from the dashboard's list.
    fn project_row_state(&self) -> RowState {
        if self.claude_signed_out()
            || self.pending_choice().is_some()
            || self.away.iter().any(|c| c.guard_reason().is_some())
        {
            return RowState::NeedsYou;
        }
        if self.chat.held_limit.is_some() {
            return RowState::Held;
        }
        if self.chat.is_busy()
            || self.away.iter().any(ChatState::is_busy)
            || self.runs.started.is_some()
            || self.runs.answering
        {
            return RowState::Running;
        }
        let key = self.ws_key();
        self.dash
            .summaries()
            .iter()
            .find(|s| s.host.is_none() && s.path == key)
            .map_or(RowState::Idle, |s| RowState::from_dashboard(s.state))
    }

    /// A chat's state, live for the chat on screen and the chats away; the rest are idle.
    pub(crate) fn chat_row_state(&self, chat: &str, on_screen: bool) -> RowState {
        let c = if on_screen {
            Some(&self.chat)
        } else {
            self.away.iter().find(|c| c.key() == Some(chat))
        };
        match c {
            None => RowState::Idle,
            Some(c) if c.guard_reason().is_some() => RowState::NeedsYou,
            Some(c) if c.has_failed() => RowState::Failed,
            Some(c) if c.held_limit.is_some() => RowState::Held,
            Some(c) if c.is_busy() => RowState::Running,
            Some(_) => RowState::Idle,
        }
    }

    /// The open project's row, the top of the tree (Project > Chat > Topic, like the web menu).
    /// Returns whether its chats are shown. Folds and remembers it per project.
    pub(crate) fn tree_project_row(&mut self, ui: &mut Ui, t: &Tokens) -> bool {
        let Some(root) = self.ws().map(|w| w.root.clone()) else {
            return true;
        };
        let open = self.tree_open("", true);
        let name = crate::fmt::folder_name(&root);
        self.tree.painted.clear();
        let state = self.project_row_state();
        self.tree.painted.push((name.clone(), state.word()));
        let row = tree_row(
            ui,
            t,
            &RowLook {
                title: &name,
                when: "",
                on: false,
                indent: 0.0,
                arrow: Some(open),
                icon: Icon::FolderOpen,
                name: format!("Project {name}"),
                menu: false,
                state: Some(state),
            },
        );
        if row.arrow_clicked || row.r.clicked() {
            self.set_tree_open("", !open);
            return !open;
        }
        open
    }

    /// The other projects of this computer, under the open one: a row each with its state;
    /// a click opens it. Nothing is listed until the dashboard has its list.
    pub(crate) fn tree_other_projects(&mut self, ui: &mut Ui, t: &Tokens) {
        self.load_dashboard_once();
        let here = self.ws_key();
        let others: Vec<(String, String, RowState)> = self
            .dash
            .summaries()
            .iter()
            .filter(|s| {
                s.host.is_none()
                    && s.path != here
                    && s.state != prism_core::dashboard::State::Missing
            })
            .map(|s| {
                (
                    s.path.clone(),
                    s.name.clone(),
                    RowState::from_dashboard(s.state),
                )
            })
            .collect();
        let mut open: Option<String> = None;
        for (path, name, state) in &others {
            self.tree.painted.push((name.clone(), state.word()));
            let row = tree_row(
                ui,
                t,
                &RowLook {
                    title: name,
                    when: "",
                    on: false,
                    indent: 0.0,
                    arrow: Some(false),
                    icon: Icon::FolderOpen,
                    name: format!("Open project {name}"),
                    menu: false,
                    state: Some(*state),
                },
            );
            if row.arrow_clicked || row.r.clicked() {
                open = Some(path.clone());
            }
        }
        if let Some(path) = open {
            self.open_workspace(std::path::Path::new(&path));
        }
    }

    /// The saved chats as a tree (newest first; chats older than a week under a closed
    /// "Earlier"): a chat row with its arrow, its topics when open, and whatever is inline.
    pub(crate) fn chat_tree(&mut self, ui: &mut Ui, t: &Tokens, saved: &[Index]) {
        let now = prism_core::detached::now();
        let current = self.current_chat_id();
        let current_topic = self.chat.topics.as_ref().map(|tp| tp.index.current.clone());
        let mut acts: Vec<Act> = Vec::new();
        let week = 7 * 24 * 3600;
        let live: Vec<String> = current
            .iter()
            .cloned()
            .chain(self.away.iter().filter_map(|c| c.key().map(String::from)))
            .collect();
        let (recent, earlier): (Vec<&Index>, Vec<&Index>) = saved
            .iter()
            .partition(|i| now.saturating_sub(used(i, &live, now)) < week);
        for i in recent {
            self.tree_chat(ui, t, i, saved, now, &current, &current_topic, &mut acts);
        }
        if !earlier.is_empty() {
            egui::CollapsingHeader::new(format!("Earlier ({})", earlier.len()))
                .id_salt("earlier_chats")
                .default_open(false)
                .show(ui, |ui| {
                    for i in earlier {
                        self.tree_chat(ui, t, i, saved, now, &current, &current_topic, &mut acts);
                    }
                });
        }
        for a in acts {
            self.tree_act(a, &current);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn tree_chat(
        &mut self,
        ui: &mut Ui,
        t: &Tokens,
        i: &Index,
        all: &[Index],
        now: u64,
        current: &Option<String>,
        current_topic: &Option<String>,
        acts: &mut Vec<Act>,
    ) {
        let on_screen = current.as_deref() == Some(i.chat.as_str());
        let open = self.tree_open(&i.chat, on_screen);
        let topics = shown_topics(i);
        let several = topics.len() > 1;
        let name = chat_name(i);
        let renaming = matches!(&self.tree.inline,
            Some(Inline::Rename { chat, topic: None, .. }) if *chat == i.chat);
        if renaming {
            self.tree_rename_box(ui, acts);
        } else {
            // Topics are listed only when there is more than one: a single topic repeats the
            // chat's own title. When they are listed, the topic row carries the highlight.
            let on = on_screen && self.main == crate::app::Main::Chat && !(open && several);
            let state = self.chat_row_state(&i.chat, on_screen);
            self.tree.painted.push((name.clone(), state.word()));
            let row = tree_row(
                ui,
                t,
                &RowLook {
                    title: &name,
                    when: &crate::fmt::ago(
                        now,
                        if i.last_used() == 0
                            && (on_screen || self.away.iter().any(|c| c.key() == Some(&i.chat)))
                        {
                            now
                        } else {
                            i.last_used()
                        },
                    ),
                    on,
                    indent: 0.0,
                    arrow: several.then_some(open),
                    icon: Icon::ChatBubble,
                    name: format!("Open chat {name}"),
                    menu: true,
                    state: Some(state),
                },
            );
            if row.arrow_clicked {
                acts.push(Act::Toggle(i.chat.clone(), !open));
            } else if row.r.clicked() {
                acts.push(Act::OpenChat(i.chat.clone()));
            }
            let mut menu = |ui: &mut Ui| {
                if menu_item(ui, Some(Icon::Edit), "Rename", true).clicked() {
                    acts.push(Act::Inline(Inline::Rename {
                        chat: i.chat.clone(),
                        topic: None,
                        text: name.clone(),
                    }));
                    ui.close();
                }
                if menu_item(ui, Some(Icon::Add), "New topic", true).clicked() {
                    acts.push(Act::Edit(Edit::NewTopic(i.chat.clone())));
                    ui.close();
                }
                let others = all.iter().any(|o| o.chat != i.chat);
                if menu_item(
                    ui,
                    Some(Icon::NoteAdd),
                    "Import topic from another chat…",
                    others,
                )
                .clicked()
                {
                    acts.push(Act::Inline(Inline::ImportInto(i.chat.clone())));
                    ui.close();
                }
                if menu_item(ui, Some(Icon::Close), "Delete chat", true).clicked() {
                    acts.push(Act::Inline(Inline::DeleteChat(i.chat.clone())));
                    ui.close();
                }
            };
            // The same menu on right-click and on the row's "…" (house style: both).
            egui::Popup::context_menu(&row.r).show(&mut menu);
            egui::Popup::menu(&row.more).show(&mut menu);
        }
        self.tree_inline_for_chat(ui, t, i, all, acts);
        if !open || !several {
            return;
        }
        for th in topics {
            let renaming = matches!(&self.tree.inline,
                Some(Inline::Rename { chat, topic: Some(tp), .. }) if *chat == i.chat && *tp == th.id);
            if renaming {
                self.tree_rename_box(ui, acts);
                continue;
            }
            let label = topic_name(th);
            let on = on_screen
                && current_topic.as_deref() == Some(th.id.as_str())
                && self.main == crate::app::Main::Chat;
            let count = th.turns.max(th.messages.len());
            let row = tree_row(
                ui,
                t,
                &RowLook {
                    title: &label,
                    when: &count.to_string(),
                    on,
                    indent: 20.0,
                    arrow: None,
                    icon: Icon::Chat,
                    name: format!("Open topic {label}"),
                    menu: true,
                    state: None,
                },
            );
            let row_r = row.r.on_hover_text(format!(
                "{count} messages · {}",
                crate::fmt::ago(now, th.last_used)
            ));
            if row_r.clicked() {
                acts.push(Act::OpenTopic(i.chat.clone(), th.id.clone()));
            }
            let mut menu = |ui: &mut Ui| {
                if menu_item(ui, Some(Icon::Edit), "Rename", true).clicked() {
                    acts.push(Act::Inline(Inline::Rename {
                        chat: i.chat.clone(),
                        topic: Some(th.id.clone()),
                        text: th.label.clone(),
                    }));
                    ui.close();
                }
                if menu_item(ui, Some(Icon::Workflow), "Merge into…", several).clicked() {
                    acts.push(Act::Inline(Inline::MergeInto(
                        i.chat.clone(),
                        th.id.clone(),
                    )));
                    ui.close();
                }
                let others = all.iter().any(|o| o.chat != i.chat);
                if menu_item(ui, Some(Icon::Send), "Move to chat…", others).clicked() {
                    acts.push(Act::Inline(Inline::MoveToChat(
                        i.chat.clone(),
                        th.id.clone(),
                    )));
                    ui.close();
                }
                if menu_item(ui, Some(Icon::NewFolder), "Extract to new chat", true).clicked() {
                    acts.push(Act::Edit(Edit::Extract(i.chat.clone(), th.id.clone())));
                    ui.close();
                }
                if menu_item(ui, Some(Icon::Close), "Delete topic", true).clicked() {
                    acts.push(Act::Inline(Inline::DeleteTopic(
                        i.chat.clone(),
                        th.id.clone(),
                    )));
                    ui.close();
                }
            };
            egui::Popup::context_menu(&row_r).show(&mut menu);
            egui::Popup::menu(&row.more).show(&mut menu);
            self.tree_inline_for_topic(ui, t, i, all, th, acts);
        }
    }

    fn tree_rename_box(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let Some(Inline::Rename { chat, topic, text }) = self.tree.inline.as_mut() else {
            return;
        };
        let r = ui.add(
            egui::TextEdit::singleline(text)
                .desired_width(ui.available_width())
                .hint_text("New name"),
        );
        accessible_name(ui.ctx(), &r, "New name");
        if std::mem::take(&mut self.tree.focus) {
            r.request_focus();
        }
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
        let mut save = enter;
        let mut cancel = esc;
        ui.horizontal(|ui| {
            save |= button_compact(ui, "Save", true).clicked();
            cancel |= button_compact(ui, "Cancel", true).clicked();
        });
        if save && !text.trim().is_empty() {
            acts.push(Act::Edit(match topic {
                None => Edit::RenameChat(chat.clone(), text.clone()),
                Some(tp) => Edit::RenameTopic(chat.clone(), tp.clone(), text.clone()),
            }));
        } else if cancel {
            acts.push(Act::Cancel);
        }
    }

    /// A plain sentence, then one button per choice and Cancel (inline, under the row).
    fn tree_inline_box(
        ui: &mut Ui,
        t: &Tokens,
        say: &str,
        body: impl FnOnce(&mut Ui, &mut Vec<Act>),
        acts: &mut Vec<Act>,
    ) {
        egui::Frame::new()
            .fill(t.surface_app)
            .inner_margin(egui::Margin::symmetric(8, 6))
            .corner_radius(4)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.label(RichText::new(say).size(12.0).color(t.text_secondary));
                body(ui, acts);
                // Esc backs out, as in the rename box (found by the demo video: only Cancel did).
                let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                if button_compact(ui, "Cancel", true).clicked() || esc {
                    acts.push(Act::Cancel);
                }
            });
    }

    fn tree_inline_for_chat(
        &mut self,
        ui: &mut Ui,
        t: &Tokens,
        i: &Index,
        all: &[Index],
        acts: &mut Vec<Act>,
    ) {
        match self.tree.inline.clone() {
            Some(Inline::DeleteChat(c)) if c == i.chat => {
                let n = shown_topics(i).len();
                Self::tree_inline_box(
                    ui,
                    t,
                    &format!(
                        "Delete \"{}\" and its {}?",
                        chat_name(i),
                        prism_core::text::plural(n, "topic", "topics")
                    ),
                    |ui, acts| {
                        if danger_button(ui, "Delete chat").clicked() {
                            acts.push(Act::Edit(Edit::DeleteChat(c.clone())));
                        }
                    },
                    acts,
                );
            }
            Some(Inline::ImportInto(c)) if c == i.chat => {
                Self::tree_inline_box(
                    ui,
                    t,
                    "Let this chat search a topic of another chat:",
                    |ui, acts| {
                        for o in all.iter().filter(|o| o.chat != c) {
                            for th in shown_topics(o) {
                                let what = format!("{} / {}", chat_name(o), topic_name(th));
                                if quiet_button(ui, &format!("Import {what}")).clicked() {
                                    acts.push(Act::Edit(Edit::Import {
                                        into: c.clone(),
                                        from: o.chat.clone(),
                                        topic: th.id.clone(),
                                    }));
                                }
                            }
                        }
                    },
                    acts,
                );
            }
            _ => {}
        }
    }

    fn tree_inline_for_topic(
        &mut self,
        ui: &mut Ui,
        t: &Tokens,
        i: &Index,
        all: &[Index],
        th: &Thread,
        acts: &mut Vec<Act>,
    ) {
        let here = |c: &str, tp: &str| c == i.chat && tp == th.id;
        match self.tree.inline.clone() {
            Some(Inline::DeleteTopic(c, tp)) if here(&c, &tp) => {
                let n = th.turns.max(th.messages.len());
                Self::tree_inline_box(
                    ui,
                    t,
                    &format!(
                        "Delete \"{}\" and its {}?",
                        topic_name(th),
                        prism_core::text::plural(n, "message", "messages")
                    ),
                    |ui, acts| {
                        if danger_button(ui, "Delete topic").clicked() {
                            acts.push(Act::Edit(Edit::DeleteTopic(c.clone(), tp.clone())));
                        }
                    },
                    acts,
                );
            }
            Some(Inline::MergeInto(c, tp)) if here(&c, &tp) => {
                Self::tree_inline_box(
                    ui,
                    t,
                    &format!("Merge \"{}\" into:", topic_name(th)),
                    |ui, acts| {
                        for o in shown_topics(i).into_iter().filter(|o| o.id != tp) {
                            let label = topic_name(o);
                            if quiet_button(ui, &format!("Merge into {label}")).clicked() {
                                acts.push(Act::Edit(Edit::Merge {
                                    chat: c.clone(),
                                    from: tp.clone(),
                                    into: o.id.clone(),
                                }));
                            }
                        }
                    },
                    acts,
                );
            }
            Some(Inline::MoveToChat(c, tp)) if here(&c, &tp) => {
                Self::tree_inline_box(
                    ui,
                    t,
                    &format!("Move \"{}\" to the chat:", topic_name(th)),
                    |ui, acts| {
                        for o in all.iter().filter(|o| o.chat != c) {
                            if quiet_button(ui, &format!("Move to {}", chat_name(o))).clicked() {
                                acts.push(Act::Edit(Edit::MoveTopic {
                                    chat: c.clone(),
                                    topic: tp.clone(),
                                    to: o.chat.clone(),
                                }));
                            }
                        }
                    },
                    acts,
                );
            }
            _ => {}
        }
    }

    fn tree_act(&mut self, a: Act, current: &Option<String>) {
        match a {
            Act::Toggle(chat, open) => self.set_tree_open(&chat, open),
            Act::OpenChat(chat) => {
                let here = current.as_deref() == Some(chat.as_str());
                // The chat on screen, opened on one topic (chosen): a click on the chat goes back
                // to Auto, as on any other chat; without a chosen topic it only shows the chat.
                let chosen = self.chat.topics.as_ref().and_then(|t| t.pinned()).is_some();
                if here && !chosen {
                    self.show_main(crate::app::Main::Chat);
                } else if here && self.chat.is_busy() {
                    self.toast("Wait until the answer is finished, then switch topics.");
                } else {
                    self.open_saved_chat(&chat);
                }
            }
            Act::OpenTopic(chat, topic) => {
                let same = current.as_deref() == Some(chat.as_str())
                    && self.chat.topics.as_ref().map(|t| t.index.current.as_str())
                        == Some(topic.as_str())
                    && self.chat.topics.as_ref().and_then(|t| t.pinned()) == Some(topic.as_str());
                if same {
                    self.show_main(crate::app::Main::Chat);
                } else if self.chat.is_busy() && current.as_deref() == Some(chat.as_str()) {
                    self.toast("Wait until the answer is finished, then switch topics.");
                } else {
                    self.open_saved_chat_at(&chat, Some(&topic));
                }
            }
            Act::Inline(i) => {
                self.tree.focus = matches!(i, Inline::Rename { .. });
                self.tree.inline = Some(i);
            }
            Act::Cancel => self.tree.inline = None,
            Act::Edit(e) => {
                self.tree.inline = None;
                self.topic_edit(e);
            }
        }
    }

    /// Do one edit on disk, say what happened, and bring the open chat in step.
    pub(crate) fn topic_edit(&mut self, e: Edit) {
        let touched = e.chats();
        let busy_away = self
            .away
            .iter()
            .any(|c| c.is_busy() && c.key().is_some_and(|k| touched.contains(&k)));
        if self.chat.is_busy() || busy_away {
            self.toast("Wait until the answer is finished, then try again.");
            return;
        }
        // Chats away that the edit changes close their viewers; opened again, they read the
        // edited topic file and their holders replay.
        self.away
            .retain(|c| c.key().is_none_or(|k| !touched.contains(&k)));
        let Some(ws) = self.ws().cloned() else { return };
        let Ok(cfg) = prism_core::config::Config::load(&ws) else {
            return;
        };
        let ed = Editor::new(&ws, &cfg.topics);
        let name_of = |chat: &str| {
            Index::load(&ws, chat)
                .map(|i| chat_name(&i))
                .unwrap_or_default()
        };
        let label_of = |chat: &str, topic: &str| {
            Index::load(&ws, chat)
                .and_then(|i| i.thread(topic).map(topic_name))
                .unwrap_or_default()
        };
        // What to open afterwards, and what to say.
        let mut open: Option<(String, String)> = None;
        let mut rename_after = false;
        let said: anyhow::Result<String> = match e {
            Edit::RenameChat(c, n) => ed
                .rename_chat(&c, &n)
                .map(|_| format!("Renamed to \"{}\".", n.trim())),
            Edit::RenameTopic(c, tp, n) => {
                // Naming a topic just made from the menu is part of making it.
                let fresh = self.tree.named_new.take().as_deref() == Some(tp.as_str());
                ed.rename_topic(&c, &tp, &n).map(|_| {
                    if fresh {
                        format!("New topic \"{}\".", n.trim())
                    } else {
                        format!("Renamed to \"{}\".", n.trim())
                    }
                })
            }
            Edit::NewTopic(c) => ed.new_topic(&c, "New topic").map(|id| {
                open = Some((c.clone(), id));
                rename_after = true;
                "New topic. Type its name.".to_string()
            }),
            Edit::Import { into, from, topic } => {
                let what = label_of(&from, &topic);
                ed.import_topic(&into, &from, &topic)
                    .map(|_| format!("\"{what}\" can now be searched in this chat."))
            }
            Edit::DeleteChat(c) => {
                let n = name_of(&c);
                ed.delete_chat(&c).map(|_| format!("Deleted \"{n}\"."))
            }
            Edit::Merge { chat, from, into } => {
                let (a, b) = (label_of(&chat, &from), label_of(&chat, &into));
                ed.merge_topic(&chat, &from, &into)
                    .map(|_| format!("\"{a}\" is now part of \"{b}\"."))
            }
            Edit::MoveTopic { chat, topic, to } => {
                let (a, b) = (label_of(&chat, &topic), name_of(&to));
                ed.move_topic(&chat, &topic, &to)
                    .map(|_| format!("\"{a}\" moved to \"{b}\"."))
            }
            Edit::Extract(chat, topic) => {
                let a = label_of(&chat, &topic);
                ed.extract_topic(&chat, &topic).map(|d| {
                    open = Some((d.chat, d.topic));
                    format!("\"{a}\" is now a chat of its own.")
                })
            }
            Edit::DeleteTopic(chat, topic) => {
                let a = label_of(&chat, &topic);
                ed.delete_topic(&chat, &topic)
                    .map(|_| format!("Deleted \"{a}\"."))
            }
            Edit::Messages {
                chat,
                topic,
                picked,
                to,
            } => ed.move_messages(&chat, &topic, &picked, to).map(|d| {
                let n = d.count;
                let what = if n == 1 { "message" } else { "messages" };
                if d.chat.is_empty() {
                    format!("Deleted {n} {what}.")
                } else {
                    let place = label_of(&d.chat, &d.topic);
                    format!("Moved {n} {what} to \"{place}\".")
                }
            }),
        };
        match said {
            Ok(s) => {
                self.log(s.clone());
                self.toast(s);
            }
            Err(err) => {
                self.log(format!("topic edit failed: {err:#}"));
                self.toast("That did not work. Try again.");
            }
        }
        self.chat_after_edit();
        if let Some((chat, topic)) = open {
            self.set_tree_open(&chat, true);
            self.open_saved_chat_at(&chat, Some(&topic));
            if rename_after {
                self.tree.named_new = Some(topic.clone());
                self.tree.inline = Some(Inline::Rename {
                    chat,
                    topic: Some(topic),
                    text: String::new(),
                });
                self.tree.focus = true;
            }
        }
    }
}

pub(crate) struct RowLook<'a> {
    pub(crate) title: &'a str,
    pub(crate) when: &'a str,
    pub(crate) on: bool,
    pub(crate) indent: f32,
    /// A disclosure arrow, open or closed (`None`: no arrow).
    pub(crate) arrow: Option<bool>,
    pub(crate) icon: Icon,
    /// The row's accessible name.
    pub(crate) name: String,
    /// The row has a menu: show its "…".
    pub(crate) menu: bool,
    /// The row's state (project and chat rows): a left edge and a dot on the icon, in the
    /// state's colour. The state's word is in the row's tooltip and accessible name.
    pub(crate) state: Option<RowState>,
}

/// What a project or chat row is doing, in the house colours: running yellow, needs you and
/// failed red, the rest grey (the web menu's rule).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowState {
    Running,
    NeedsYou,
    Failed,
    /// Held by a usage limit (purple, an hourglass).
    Held,
    Idle,
}

impl RowState {
    pub(crate) fn word(self) -> &'static str {
        match self {
            RowState::Running => "Running",
            RowState::NeedsYou => "Needs you",
            RowState::Failed => "Failed",
            RowState::Held => "Held by a usage limit",
            RowState::Idle => "Idle",
        }
    }
    pub(crate) fn from_dashboard(s: prism_core::dashboard::State) -> Self {
        use prism_core::dashboard::State;
        match s {
            State::NeedsYou => RowState::NeedsYou,
            State::Failed => RowState::Failed,
            State::Running => RowState::Running,
            State::Held => RowState::Held,
            _ => RowState::Idle,
        }
    }
    pub(crate) fn color(self, t: &Tokens) -> egui::Color32 {
        match self {
            RowState::Running => t.running.solid,
            RowState::NeedsYou | RowState::Failed => t.error.solid,
            RowState::Held => t.usage.solid,
            RowState::Idle => t.waiting.solid,
        }
    }
}

pub(crate) struct Row {
    pub(crate) r: egui::Response,
    /// The visible menu button on saved rows.
    pub(crate) more: egui::Response,
    arrow_clicked: bool,
}

/// One dense row: an optional arrow, an icon, the title elided to the room the right-hand
/// text leaves, that text in caption grey. 28 px for a chat, 24 px for a topic.
pub(crate) fn tree_row(ui: &mut Ui, t: &Tokens, look: &RowLook) -> Row {
    let h = if look.indent > 0.0 { 24.0 } else { 28.0 };
    let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), Sense::click());
    // Leave room for the menu alongside the time.
    let more_rect = Rect::from_min_max(Pos2::new(rect.max.x - 24.0, rect.min.y), rect.max);
    let more = ui.interact(more_rect, r.id.with("more"), Sense::click());
    let hot = look.menu
        && (r.hovered()
            || more.hovered()
            || egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&more)));
    if look.on {
        crate::widgets::selected_row(ui, rect, t);
    } else if hot {
        ui.painter().rect_filled(rect, 4, t.action_hover);
    }
    let name = format!("More actions for {}", look.title);
    more.widget_info(move || {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name.clone())
    });
    let x0 = rect.min.x + look.indent;
    let mut arrow_clicked = false;
    if let Some(open) = look.arrow {
        let ar = Rect::from_min_size(Pos2::new(x0, rect.min.y), Vec2::new(18.0, h));
        let a = ui.interact(ar, r.id.with("arrow"), Sense::click());
        icons::paint(
            ui,
            if open {
                Icon::ExpandMore
            } else {
                Icon::ChevronRight
            },
            Rect::from_center_size(ar.center(), Vec2::splat(14.0)),
            if a.hovered() {
                t.text_primary
            } else {
                t.text_secondary
            },
        );
        let name = format!(
            "{} {}",
            if open { "Collapse" } else { "Expand" },
            look.title
        );
        a.widget_info(move || {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name.clone())
        });
        arrow_clicked = a.clicked();
    }
    let icon_x = x0 + 18.0 + 8.0;
    icons::paint(
        ui,
        if look.state == Some(RowState::Held) {
            Icon::Hourglass
        } else {
            look.icon
        },
        Rect::from_center_size(Pos2::new(icon_x, rect.center().y), Vec2::splat(14.0)),
        if look.state == Some(RowState::Held) {
            t.usage.fg
        } else {
            t.text_secondary
        },
    );
    if let Some(state) = look.state {
        let c = state.color(t);
        if state != RowState::Idle {
            // Colour is never the only signal: the edge is the word's twin, the tooltip names it.
            ui.painter()
                .rect_filled(Rect::from_min_size(rect.min, Vec2::new(3.0, h)), 0, c);
        }
        ui.painter()
            .circle_filled(Pos2::new(icon_x + 6.0, rect.center().y + 5.0), 3.5, c);
    }
    let time = ui.painter().layout_no_wrap(
        look.when.to_string(),
        FontId::new(12.0, egui::FontFamily::Proportional),
        t.text_secondary,
    );
    let menu_w = if look.menu { more_rect.width() } else { 0. };
    let time_w = time.size().x + menu_w;
    if look.menu {
        if more.hovered() {
            ui.painter()
                .rect_filled(more_rect.shrink(2.0), 4, t.border_hairline);
        }
        icons::paint(
            ui,
            Icon::MoreHoriz,
            Rect::from_center_size(more_rect.center(), Vec2::splat(16.0)),
            t.text_secondary,
        );
    }
    ui.painter().galley(
        Pos2::new(
            rect.max.x - menu_w - 6.0 - time.size().x,
            rect.center().y - time.size().y / 2.0,
        ),
        time,
        t.text_secondary,
    );
    let text_x = icon_x + 14.0;
    let room = (rect.max.x - text_x - time_w - 14.0).max(20.0);
    let mut job = egui::text::LayoutJob::simple_singleline(
        look.title.to_string(),
        FontId::new(13.0, egui::FontFamily::Proportional),
        t.text_primary,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    let g = ui.painter().layout_job(job);
    ui.painter().galley(
        Pos2::new(text_x, rect.center().y - g.size().y / 2.0),
        g,
        t.text_primary,
    );
    let name = look.name.clone();
    let r = match look.state {
        Some(state) => r.on_hover_text(state.word()),
        None => r,
    };
    r.widget_info(move || egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name.clone()));
    Row {
        r,
        more,
        arrow_clicked,
    }
}
