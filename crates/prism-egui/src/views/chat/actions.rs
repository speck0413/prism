//! The actions of a chat's messages (right-click, or a long press on touch): Copy, Edit, Resend,
//! Branch from here, Summarize and fork, Summarize and clear, Hand off. Each is also a slash
//! command.
//! The holder executes each command. The window keeps the editor and unanswered cards.
use super::{ChatState, Conn, Item};
use crate::app::App;
use crate::icons::Icon;
use crate::theme;
use crate::widgets::*;
use egui::{RichText, Ui};
use prism_core::modes::SendOpts;
use prism_core::stream::TopicChoice;
use serde_json::json;

#[derive(Default)]
pub(crate) struct Acts {
    pub(crate) editing: Option<usize>,
    pub(super) asks: Vec<Ask>,
    pub(super) note: Option<Note>,
    pub(super) writing: bool,
    pub(crate) compacting: bool,
    remote_topic: Option<String>,
}
pub(super) struct Ask {
    pub id: String,
    pub text: String,
    pub choices: Vec<TopicChoice>,
    pub option: Option<TopicChoice>,
}
pub(super) struct Note {
    pub id: String,
    pub action: String,
    pub model: String,
    pub text: String,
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
    pub(crate) fn turn_seen(
        &mut self,
        items: &mut [Item],
        topic: String,
        n: usize,
        cid: Option<String>,
    ) {
        if let Some(Item::User { turn, .. }) = items
            .iter_mut()
            .rev()
            .find(|i| matches!(i, Item::User { turn: None, cid: sent, .. } if cid.is_none() || sent == &cid))
        {
            *turn = Some((topic.clone(), n));
        }
        self.remote_topic = Some(topic);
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
    let rect = r.response.rect;
    ui.painter().rect_filled(
        egui::Rect::from_min_max(rect.min, egui::pos2(rect.left() + 3.0, rect.bottom())),
        1.0,
        t.needs_you.solid,
    );
    accessible_name(ui.ctx(), &r.response, name);
}

fn question(ui: &mut Ui, t: &theme::Tokens, text: &str) {
    ui.horizontal(|ui| {
        badge(ui, Icon::Error, "Needs you", &t.needs_you);
        ui.add(egui::Label::new(RichText::new(text).color(t.text_primary)).wrap());
    });
}

impl App {
    pub(super) fn say(&mut self, key: &str, vars: &[(&str, &str)]) {
        let text = prism_core::templates::message(self.ws(), key, vars);
        self.chat.notice(text, false);
    }

    /// A command for the chat on another computer: its holder runs it and says what happened.
    pub(super) fn remote_line(&mut self, line: &str) {
        match &self.chat.conn {
            Conn::Local(_) => unreachable!(),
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
                self.line(&line);
            }
            MenuAct::SelectFrom(mine, text) => self.select_from(mine, &text),
        }
    }

    pub(super) fn action_cards(&mut self, ui: &mut Ui) {
        let mut answer = None;
        for ask in &mut self.chat.acts.asks {
            needs_you(ui, "Question", |ui, t| {
                question(ui, t, &ask.text);
                if ask.id.starts_with("sandbox-") {
                    ui.label(
                        RichText::new(prism_core::templates::message(None, "sandbox_not_run", &[]))
                            .text_style(theme::dense())
                            .color(t.text_secondary),
                    );
                }
                if let Some(option) = &mut ask.option {
                    ui.checkbox(&mut option.on, &option.label);
                }
                ui.horizontal_wrapped(|ui| {
                    for choice in &ask.choices {
                        let r = if choice.key == "bare-once" {
                            danger_button(ui, &choice.label)
                        } else if choice.on {
                            primary_button(ui, &choice.label)
                        } else {
                            button(ui, &choice.label)
                        };
                        if r.clicked() {
                            let mut key = choice.key.clone();
                            if let Some(option) = ask.option.as_ref().filter(|o| o.on) {
                                key.push('-');
                                key.push_str(&option.key);
                            }
                            answer = Some((ask.id.clone(), key));
                        }
                    }
                });
            });
        }
        if let Some((id, key)) = answer {
            if self.is_remote() {
                if !matches!(&self.chat.conn, Conn::Ready(c) if c.choose(&id, &key)) {
                    self.say("session_ended", &[]);
                }
            } else {
                self.control(json!({"cmd":"choose","ask":id,"key":key}));
            }
        }
        self.note_card(ui);
    }
    fn note_card(&mut self, ui: &mut Ui) {
        let Some(note) = self.chat.acts.note.as_mut() else {
            return;
        };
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
            let key = if using { "use" } else { "cancel" };
            self.chat.follow_branch = using && note.action == "new";
            let params = json!({"cmd":"handoff","ask":note.id,"key":key,"note":note.text});
            self.control(params);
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
