//! The kanban board: columns from `board::snapshot`, live through `events::watch`. Cards have a
//! left border in the owner's colours and always a status word. A card menu (right-click, or the
//! "More" button for touch) opens the conversation, feedback, history and the task actions.

use crate::app::{App, PaintedCard, Problem, WsState};
use crate::fmt;
use crate::theme::{self, Tokens, Width};
use crate::widgets::*;
use egui::{Align, Color32, CornerRadius, Layout, Rect, RichText, Sense, Stroke, Ui};
use harness_core::board::{Board, Card, Color, Status};
use harness_core::conversation::Turn;
use harness_core::events::WsEvent;
use harness_core::ext::Extensions;
use harness_core::thread::{self, Delivery, Kind};
use harness_core::{actions, conversation, tasks};
use std::collections::HashMap;

const CARD_H: f32 = 124.0;
const COLUMN_W: f32 = 264.0;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Detail {
    #[default]
    None,
    Conversation(u32),
    History(u32),
}

#[derive(Default)]
pub(crate) enum BoardDialog {
    #[default]
    None,
    Feedback {
        id: u32,
        text: String,
    },
    Move {
        id: u32,
        to: String,
        note: String,
    },
    Reject {
        id: u32,
        note: String,
    },
}

#[derive(Default)]
pub struct BoardState {
    data: Option<Board>,
    pub(crate) dirty: bool,
    pub(crate) painted: HashMap<u32, PaintedCard>,
    detail: Detail,
    detail_dirty: bool,
    thread: Vec<thread::Entry>,
    turns: Vec<Turn>,
    turns_error: Option<String>,
    pub(crate) dialog: BoardDialog,
    new_title: String,
}

/// What a menu click asks for; applied after drawing.
enum Act {
    Conversation(u32),
    Feedback(u32),
    History(u32),
    Move(u32),
    Approve(u32),
    Reject(u32),
    Retry(u32),
    RunNow(u32),
    CheckLog(u32),
}

pub(crate) fn status_word(c: &Card) -> &'static str {
    match c.status {
        Status::Done => "Done",
        Status::InProgress if c.waiting_for_human => "Waiting for you",
        Status::InProgress => "In progress",
        Status::Failed if c.state == "blocked" => "Blocked",
        Status::Failed => "Failed",
        Status::Queued => "Queued",
    }
}

/// A task's stage in plain words; the state id when there is no plain word for it.
pub(crate) fn stage_word(state: &str) -> String {
    match state {
        "red" => "Writing tests",
        "green" => "Making it pass",
        "review" | "redteam" => "Reviewing",
        other => other,
    }
    .to_string()
}

/// One short mark each for an escalation (`↑ escalated`, or `↑sonnet` with models shown) and the
/// floor audit's raise (`audit:full`).
fn marks(c: &Card, show_models: bool) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(to) = &c.escalated_to {
        out.push(if show_models {
            format!("↑{to}")
        } else {
            "↑ escalated".to_string()
        });
    }
    if let Some(r) = &c.review_raised_to {
        out.push(format!("audit:{r}"));
    }
    out
}

fn colour(t: &Tokens, c: Color) -> Color32 {
    match c {
        Color::Green => t.ok.solid,
        Color::Yellow => t.needs_you.solid,
        Color::Red => t.error.solid,
        Color::Grey => t.waiting.solid,
    }
}

fn status_colors(t: &Tokens, c: Color) -> theme::StatusColors {
    match c {
        Color::Green => t.ok,
        Color::Yellow => t.needs_you,
        Color::Red => t.error,
        Color::Grey => t.waiting,
    }
}

fn column_title(id: &str) -> String {
    match id {
        "todo" => "To do".into(),
        "blocked" => "Blocked".into(),
        "done" => "Done".into(),
        other => {
            let mut c = other.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        }
    }
}

impl App {
    pub(crate) fn on_board_event(&mut self, e: &WsEvent) {
        match e {
            WsEvent::TaskChanged { id } | WsEvent::ThreadAppended { id, .. } => {
                self.board.dirty = true;
                if matches!(self.board.detail, Detail::History(d) | Detail::Conversation(d) if d == *id)
                {
                    self.board.detail_dirty = true;
                }
            }
            WsEvent::DispatchRecorded { .. } => {
                self.board.dirty = true;
                self.board.detail_dirty = true;
            }
            _ => {}
        }
    }

    fn refresh_board(&mut self) {
        let Some(WsState { ws, .. }) = &self.ws else {
            return;
        };
        match harness_core::board::snapshot(ws) {
            Ok(b) => self.board.data = Some(b),
            Err(e) => {
                let p = Problem::new(
                    "The board couldn't be read. A task file may be damaged.",
                    format!("{e:#}"),
                );
                self.problem(p);
            }
        }
        self.board.dirty = false;
    }

    fn refresh_detail(&mut self) {
        let Some(ws) = self.ws().cloned() else { return };
        match self.board.detail {
            Detail::History(id) => self.board.thread = thread::read(&ws, id),
            Detail::Conversation(id) => match conversation::for_task(&ws, id) {
                Ok(t) => {
                    self.board.turns = t;
                    self.board.turns_error = None;
                }
                Err(e) => {
                    self.board.turns_error = Some("The conversation couldn't be read.".into());
                    self.log(format!("conversation error: {e:#}"));
                }
            },
            Detail::None => {}
        }
        self.board.detail_dirty = false;
    }

    pub(crate) fn board_view(&mut self, ui: &mut Ui, class: Width) {
        if self.board.dirty || self.board.data.is_none() {
            self.refresh_board();
        }
        if self.board.detail_dirty {
            self.refresh_detail();
        }
        let t = *theme::current(ui.ctx());
        heading(ui, "Task board");
        ui.horizontal(|ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.board.new_title)
                    .hint_text("New task, in a few words")
                    .font(theme::input())
                    .desired_width(260.0),
            );
            let r = named_edit(r, "Task title");
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui
                .add_enabled(
                    !self.board.new_title.trim().is_empty(),
                    egui::Button::new("Add task"),
                )
                .clicked()
                || enter)
                && !self.board.new_title.trim().is_empty()
            {
                self.add_task();
            }
        });
        ui.add_space(theme::S2);
        let Some(board) = self.board.data.clone() else {
            return;
        };
        self.board.painted.clear();
        let mut acts: Vec<Act> = Vec::new();
        let phone = class == Width::Phone;
        let col_w = if phone {
            (ui.available_width() - theme::S4).max(240.0)
        } else {
            COLUMN_W
        };
        let show_models = self.show_models;
        let motion = if self.reduced_motion() { 0.0 } else { 0.2 };
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let origin = ui.cursor().min;
                ui.horizontal_top(|ui| {
                    for col in &board.columns {
                        let cards: Vec<&Card> =
                            board.cards.iter().filter(|c| c.state == col.id).collect();
                        // Empty workflow columns stay: they are where work will go.
                        egui::Frame::new()
                            .fill(t.surface_sunken)
                            .corner_radius(theme::RADIUS_PANEL)
                            .inner_margin(theme::S2 as i8)
                            .show(ui, |ui| {
                                ui.set_width(col_w - theme::S4);
                                ui.set_min_height(160.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(column_title(&col.id))
                                            .text_style(theme::title())
                                            .strong(),
                                    );
                                    let n = cards.len();
                                    ui.label(RichText::new(format!("{n}")).color(t.text_secondary));
                                    if col.kind == "human" {
                                        chip(ui, "You decide", &t.needs_you);
                                    }
                                });
                                for c in cards {
                                    let (_, slot) =
                                        ui.allocate_space(egui::vec2(col_w - theme::S4, CARD_H));
                                    let rel = slot.min - origin;
                                    let (ax, ay) = (
                                        ui.ctx().animate_value_with_time(
                                            egui::Id::new(("card_x", c.id)),
                                            rel.x,
                                            motion,
                                        ),
                                        ui.ctx().animate_value_with_time(
                                            egui::Id::new(("card_y", c.id)),
                                            rel.y,
                                            motion,
                                        ),
                                    );
                                    let rect = Rect::from_min_size(
                                        origin + egui::vec2(ax, ay),
                                        slot.size(),
                                    );
                                    self.board.painted.insert(
                                        c.id,
                                        PaintedCard {
                                            column: col.id.clone(),
                                            status_word: status_word(c).into(),
                                            border: colour(&t, c.color),
                                        },
                                    );
                                    card_ui(ui, rect, c, &t, show_models, &mut acts);
                                }
                            });
                        ui.add_space(theme::S2);
                    }
                });
            });
        for a in acts {
            self.apply(a);
        }
    }

    fn add_task(&mut self) {
        let Some(ws) = self.ws().cloned() else { return };
        let title = std::mem::take(&mut self.board.new_title);
        let wf = harness_core::edit::workflow_names(&ws)
            .into_iter()
            .find(|n| n == "standard")
            .unwrap_or_else(|| "standard".into());
        match tasks::add(&ws, title.trim(), "", &wf) {
            Ok(t) => {
                self.toast(format!("Added task {}", t.id));
                self.board.dirty = true;
            }
            Err(e) => self.problem(Problem::new(
                "That task couldn't be added.",
                format!("{e:#}"),
            )),
        }
    }

    fn apply(&mut self, a: Act) {
        let Some(ws) = self.ws().cloned() else { return };
        match a {
            Act::Conversation(id) => {
                self.board.detail = Detail::Conversation(id);
                self.refresh_detail();
            }
            Act::History(id) => {
                self.board.detail = Detail::History(id);
                self.refresh_detail();
            }
            Act::Feedback(id) => {
                self.board.dialog = BoardDialog::Feedback {
                    id,
                    text: String::new(),
                }
            }
            Act::Move(id) => {
                let to = self
                    .board
                    .data
                    .as_ref()
                    .and_then(|b| b.cards.iter().find(|c| c.id == id))
                    .map(|c| c.state.clone())
                    .unwrap_or_default();
                self.board.dialog = BoardDialog::Move {
                    id,
                    to,
                    note: String::new(),
                };
            }
            Act::Reject(id) => {
                self.board.dialog = BoardDialog::Reject {
                    id,
                    note: String::new(),
                }
            }
            Act::Approve(id) => self.task_action(
                &format!("approve task {id}"),
                format!("Approved task {id}"),
                move |ws, ext| actions::approve(ws, ext, id, "approved in the app").map(|_| ()),
            ),
            Act::Retry(id) => self.task_action(
                &format!("retry task {id}"),
                format!("Task {id} will try again"),
                move |ws, ext| actions::retry(ws, ext, id, "retried in the app").map(|_| ()),
            ),
            Act::RunNow(id) => {
                let exe = actions::harness_exe();
                self.background(&format!("run task {id} now"), move || {
                    actions::run_now(&ws, &exe, id)
                        .map(|_| format!("Started the work on task {id}"))
                        .map_err(|e| Problem::new("The work couldn't be started. Is the harness program installed next to this app?", format!("{e:#}")))
                });
            }
            Act::CheckLog(id) => {
                let log = thread::read(&ws, id)
                    .iter()
                    .rev()
                    .find(|e| e.kind == Kind::Check)
                    .and_then(|e| e.ref_str("log").map(std::path::PathBuf::from));
                match log {
                    Some(p) => {
                        let p = if p.is_absolute() { p } else { ws.root.join(p) };
                        (self.cfg.open_path)(&p);
                        self.log(format!("opened check log {}", p.display()));
                    }
                    None => self.toast("No check has run for this task yet"),
                }
            }
        }
    }

    fn task_action(
        &mut self,
        what: &str,
        done: String,
        f: impl FnOnce(&harness_core::workspace::Workspace, &Extensions) -> anyhow::Result<()>
            + Send
            + 'static,
    ) {
        let Some(ws) = self.ws().cloned() else { return };
        self.background(what, move || {
            let (ext, _) = Extensions::load(&ws);
            f(&ws, &ext).map(|()| done).map_err(|e| {
                Problem::new(
                    "That didn't work. The task may not be in a state where this is possible.",
                    format!("{e:#}"),
                )
            })
        });
    }

    pub(crate) fn board_dialogs(&mut self, ctx: &egui::Context) {
        let t = *theme::current(ctx);
        let states: Vec<String> = self
            .board
            .data
            .as_ref()
            .map(|b| b.columns.iter().map(|c| c.id.clone()).collect())
            .unwrap_or_default();
        let mut done: Option<bool> = None;
        match &mut self.board.dialog {
            BoardDialog::None => {}
            BoardDialog::Feedback { id, text } => {
                let id = *id;
                let m = egui::Modal::new(egui::Id::new("feedback_dialog")).backdrop_color(t.scrim).show(ctx, |ui| {
                    ui.set_width(420.0);
                    subheading(ui, &format!("Give feedback on task {id}"));
                    help(ui, "If the agent is working on it now, it reads this at its next step. Otherwise it reads it the next time it runs.");
                    let l = ui.label(RichText::new("Your feedback").text_style(theme::label()));
                    let r = ui.add(egui::TextEdit::multiline(text).desired_rows(4).desired_width(f32::INFINITY).font(theme::input()));
                    r.labelled_by(l.id).request_focus();
                    ui.add_space(theme::S4);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if primary_button_enabled(ui, "Send feedback", !text.trim().is_empty()).clicked() {
                            done = Some(true);
                        }
                        if ui.button("Cancel").clicked() {
                            done = Some(false);
                        }
                    });
                });
                if m.should_close() {
                    done = Some(false);
                }
                if let Some(ok) = done {
                    let text = std::mem::take(text);
                    self.board.dialog = BoardDialog::None;
                    if ok {
                        self.send_feedback(id, &text);
                    }
                }
            }
            BoardDialog::Move { id, to, note } => {
                let id = *id;
                let m = egui::Modal::new(egui::Id::new("move_dialog"))
                    .backdrop_color(t.scrim)
                    .show(ctx, |ui| {
                        ui.set_width(380.0);
                        subheading(ui, &format!("Move task {id}"));
                        ui.label(RichText::new("Move to").text_style(theme::label()));
                        egui::ComboBox::from_id_salt("move_to")
                            .selected_text(column_title(to))
                            .show_ui(ui, |ui| {
                                for s in &states {
                                    ui.selectable_value(to, s.clone(), column_title(s));
                                }
                            });
                        field(ui, "Note (optional)", note, "");
                        ui.add_space(theme::S4);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if primary_button(ui, "Move task").clicked() {
                                done = Some(true);
                            }
                            if ui.button("Cancel").clicked() {
                                done = Some(false);
                            }
                        });
                    });
                if m.should_close() {
                    done = Some(false);
                }
                if let Some(ok) = done {
                    let (to, note) = (std::mem::take(to), std::mem::take(note));
                    self.board.dialog = BoardDialog::None;
                    if ok {
                        self.task_action(
                            &format!("move task {id} to {to}"),
                            format!("Moved task {id} to {}", column_title(&to)),
                            move |ws, ext| actions::move_to(ws, ext, id, &to, &note).map(|_| ()),
                        );
                    }
                }
            }
            BoardDialog::Reject { id, note } => {
                let id = *id;
                let m = egui::Modal::new(egui::Id::new("reject_dialog"))
                    .backdrop_color(t.scrim)
                    .show(ctx, |ui| {
                        ui.set_width(380.0);
                        subheading(ui, &format!("Send task {id} back"));
                        help(
                            ui,
                            "Say what needs to change. The agent reads this on its next try.",
                        );
                        field(ui, "What needs to change", note, "");
                        ui.add_space(theme::S4);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if danger_button(ui, "Send back").clicked() {
                                done = Some(true);
                            }
                            if ui.button("Cancel").clicked() {
                                done = Some(false);
                            }
                        });
                    });
                if m.should_close() {
                    done = Some(false);
                }
                if let Some(ok) = done {
                    let note = std::mem::take(note);
                    self.board.dialog = BoardDialog::None;
                    if ok {
                        self.task_action(
                            &format!("reject task {id}"),
                            format!("Sent task {id} back"),
                            move |ws, ext| actions::reject(ws, ext, id, &note).map(|_| ()),
                        );
                    }
                }
            }
        }
    }

    fn send_feedback(&mut self, id: u32, text: &str) {
        let Some(ws) = self.ws().cloned() else { return };
        match actions::note(&ws, id, text.trim()) {
            Ok(Delivery::Session(_)) => self.toast("Sent to the running agent"),
            Ok(Delivery::Pending) => self.toast("Will be read on the next run"),
            Err(e) => self.problem(Problem::new(
                "Your feedback couldn't be saved.",
                format!("{e:#}"),
            )),
        }
        self.board.detail_dirty = true;
    }

    /// The side panel: a conversation or a task's thread as a message board.
    pub(crate) fn detail_panel(&mut self, ui: &mut Ui, class: Width) {
        if self.view != crate::app::View::Board || self.board.detail == Detail::None {
            return;
        }
        let t = *theme::current(ui.ctx());
        let width = if class == Width::Phone {
            ui.ctx().content_rect().width()
        } else {
            theme::DETAIL_PANEL
        };
        let mut close = false;
        egui::Panel::right("detail")
            .exact_size(width)
            .frame(
                egui::Frame::new()
                    .fill(t.surface_paper)
                    .stroke(Stroke::new(1.0, t.border_hairline))
                    .inner_margin(theme::S4 as i8),
            )
            .show(ui, |ui| {
                let (id, history) = match self.board.detail {
                    Detail::History(id) => (id, true),
                    Detail::Conversation(id) => (id, false),
                    Detail::None => return,
                };
                let title = self
                    .board
                    .data
                    .as_ref()
                    .and_then(|b| b.cards.iter().find(|c| c.id == id))
                    .map(|c| c.title.clone())
                    .unwrap_or_default();
                ui.horizontal(|ui| {
                    subheading(
                        ui,
                        &if history {
                            format!("History: {}", fmt::clip(&title, 30))
                        } else {
                            format!("Conversation: {}", fmt::clip(&title, 24))
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            close = true;
                        }
                    });
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .stick_to_bottom(history)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if history {
                            thread_board(ui, &self.board.thread, &t);
                        } else {
                            conversation_ui(
                                ui,
                                &self.board.turns,
                                self.board.turns_error.as_deref(),
                                &t,
                            );
                        }
                    });
            });
        if close {
            self.board.detail = Detail::None;
        }
    }
}

fn named_edit(r: egui::Response, name: &str) -> egui::Response {
    let name = name.to_string();
    r.widget_info(move || egui::WidgetInfo::text_edit(true, "", "", name.clone()));
    r
}

fn card_ui(ui: &mut Ui, rect: Rect, c: &Card, t: &Tokens, show_models: bool, acts: &mut Vec<Act>) {
    let word = status_word(c);
    let id = ui.id().with(("card", c.id));
    let resp = ui.interact(rect, id, Sense::click());
    let name = format!("Task {}: {}, {}", c.id, c.title, word);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name.clone()));
    let fill = if resp.hovered() {
        t.action_hover
    } else {
        t.surface_raised
    };
    let p = ui.painter();
    p.add(
        t.shadow_card
            .as_shape(rect, CornerRadius::same(theme::RADIUS_CARD)),
    );
    p.rect(
        rect,
        theme::RADIUS_CARD,
        fill,
        Stroke::new(1.0, t.border_hairline),
        egui::StrokeKind::Inside,
    );
    p.rect_filled(
        Rect::from_min_max(rect.min, egui::pos2(rect.min.x + 5.0, rect.max.y)),
        CornerRadius {
            nw: theme::RADIUS_CARD,
            sw: theme::RADIUS_CARD,
            ne: 0,
            se: 0,
        },
        colour(t, c.color),
    );
    let inner = rect
        .shrink2(egui::vec2(theme::S3, theme::S2))
        .translate(egui::vec2(3.0, 0.0));
    // Keep the content clear of the "…" button at the top right.
    let inner = Rect::from_min_max(inner.min, egui::pos2(inner.max.x - 28.0, inner.max.y));
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.add(
                egui::Label::new(RichText::new(&c.title).text_style(theme::title()).strong())
                    .truncate(),
            );
            let mut meta = format!("#{} · {}", c.id, stage_word(&c.state));
            if show_models {
                if let Some(m) = &c.model {
                    meta += &format!(" · {m}");
                }
            }
            ui.add(
                egui::Label::new(
                    RichText::new(meta)
                        .text_style(theme::dense())
                        .color(t.text_secondary),
                )
                .truncate(),
            );
            // The pill and the attempt share one line inside the card.
            ui.horizontal(|ui| {
                chip(ui, word, &status_colors(t, c.color));
                if c.attempt > 0 {
                    ui.label(
                        RichText::new(format!("attempt {}", c.attempt))
                            .text_style(theme::dense())
                            .color(t.text_secondary),
                    );
                }
            });
            let mut extra = marks(c, show_models);
            if c.cost_usd > 0.0 {
                extra.push(fmt::usd(c.cost_usd));
            }
            if !extra.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(extra.join(" · "))
                            .text_style(theme::dense())
                            .color(t.text_secondary),
                    )
                    .truncate(),
                );
            }
            if let Some(s) = &c.last_signal {
                ui.add(
                    egui::Label::new(
                        RichText::new(fmt::clip(s, 60))
                            .text_style(theme::dense())
                            .color(t.text_secondary),
                    )
                    .truncate(),
                );
            }
        },
    );
    // "More" is the touch way in to the same menu as the right click.
    let more_rect = Rect::from_min_size(
        egui::pos2(rect.max.x - 36.0, rect.min.y + 4.0),
        egui::vec2(32.0, 28.0),
    );
    let more = ui.put(more_rect, egui::Button::new("…").frame(false));
    let more = named(more, &format!("More actions for task {}", c.id));
    if resp.clicked() {
        acts.push(Act::History(c.id));
    }
    resp.context_menu(|ui| card_menu(ui, c, acts));
    egui::Popup::menu(&more).show(|ui| card_menu(ui, c, acts));
}

fn card_menu(ui: &mut Ui, c: &Card, acts: &mut Vec<Act>) {
    let mut item = |ui: &mut Ui, label: &str, enabled: bool, why: &str, act: Act| {
        let mut r = ui.add_enabled(enabled, egui::Button::new(label).frame(false));
        if !enabled {
            r = r.on_disabled_hover_text(why);
        }
        if r.clicked() {
            acts.push(act);
            ui.close();
        }
    };
    let id = c.id;
    item(ui, "View conversation", true, "", Act::Conversation(id));
    item(ui, "Give feedback", true, "", Act::Feedback(id));
    item(ui, "Status & history", true, "", Act::History(id));
    ui.separator();
    item(ui, "Move to…", true, "", Act::Move(id));
    item(
        ui,
        "Approve",
        c.waiting_for_human,
        "Only a task waiting for you can be approved",
        Act::Approve(id),
    );
    item(
        ui,
        "Reject…",
        c.waiting_for_human,
        "Only a task waiting for you can be sent back",
        Act::Reject(id),
    );
    item(
        ui,
        "Retry",
        c.state == "blocked",
        "Only a blocked task can try again",
        Act::Retry(id),
    );
    ui.separator();
    item(
        ui,
        "Run now",
        c.state != "done",
        "This task is done",
        Act::RunNow(id),
    );
    item(ui, "Open check log", true, "", Act::CheckLog(id));
}

fn thread_board(ui: &mut Ui, entries: &[thread::Entry], t: &Tokens) {
    if entries.is_empty() {
        help(ui, "Nothing has happened on this task yet. Notes you send and the agent's updates appear here.");
        return;
    }
    for e in entries {
        let (fill, border) = match e.kind {
            Kind::HumanNote => (t.accent_soft, t.running.border),
            Kind::Error | Kind::Guard => (t.error.bg, t.error.border),
            Kind::Check | Kind::Signal => (t.surface_raised, t.border_hairline),
            _ => (t.surface_sunken, t.border_hairline),
        };
        egui::Frame::new()
            .fill(fill)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(theme::RADIUS_CARD)
            .inner_margin(theme::S2 as i8)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let kind = match e.kind {
                    Kind::AttemptStarted => "started a try",
                    Kind::Signal => "reported",
                    Kind::Check => "ran a check",
                    Kind::Transition => "moved the task",
                    Kind::HumanNote => "left a note",
                    Kind::Handoff => "handed over",
                    Kind::Guard => "was stopped",
                    Kind::Error => "hit a problem",
                    Kind::Compaction => "shortened the conversation",
                };
                let who = if e.from == "owner" {
                    "You"
                } else {
                    e.from.as_str()
                };
                ui.label(
                    RichText::new(format!(
                        "{who} {kind} · {}",
                        e.ts.get(11..19).unwrap_or(&e.ts)
                    ))
                    .text_style(theme::dense())
                    .color(t.text_secondary),
                );
                let body = if e.kind == Kind::Check {
                    let passed = e.refs.get("passed").and_then(|v| v.as_bool());
                    format!(
                        "{}{}",
                        match passed {
                            Some(true) => "Passed. ",
                            Some(false) => "Failed. ",
                            None => "",
                        },
                        fmt::clip(&e.text, 200)
                    )
                } else if e.kind == Kind::Transition {
                    format!(
                        "{} to {}{}",
                        e.ref_str("from").unwrap_or("?"),
                        e.ref_str("to").unwrap_or("?"),
                        if e.text.is_empty() {
                            String::new()
                        } else {
                            format!(": {}", e.text)
                        }
                    )
                } else {
                    e.text.clone()
                };
                if !body.trim().is_empty() {
                    ui.add(egui::Label::new(body).wrap());
                }
            });
        ui.add_space(theme::S1);
    }
}

fn conversation_ui(ui: &mut Ui, turns: &[Turn], err: Option<&str>, t: &Tokens) {
    if let Some(e) = err {
        error_text(ui, e);
    }
    if turns.is_empty() {
        help(
            ui,
            "No conversation yet. It appears once an agent has worked on this task.",
        );
        return;
    }
    let mut last: Option<(Option<String>, u32)> = None;
    for (i, turn) in turns.iter().enumerate() {
        let key = (turn.state.clone(), turn.attempt);
        if last.as_ref() != Some(&key) {
            ui.add_space(theme::S2);
            ui.label(
                RichText::new(format!(
                    "{} · attempt {}",
                    turn.state.as_deref().unwrap_or("no state"),
                    turn.attempt
                ))
                .text_style(theme::title())
                .strong(),
            );
            last = Some(key);
        }
        egui::Frame::new()
            .fill(t.surface_raised)
            .stroke(Stroke::new(1.0, t.border_hairline))
            .corner_radius(theme::RADIUS_CARD)
            .inner_margin(theme::S2 as i8)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if !turn.user.is_empty() {
                    egui::CollapsingHeader::new(
                        RichText::new("What it was asked").text_style(theme::dense()),
                    )
                    .id_salt(("turn_user", i))
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(fmt::clip(&turn.user, 1500)).wrap());
                    });
                }
                ui.label(
                    RichText::new(turn.agent.as_deref().unwrap_or("Claude"))
                        .text_style(theme::label())
                        .color(t.text_secondary),
                );
                if !turn.assistant.is_empty() {
                    ui.add(egui::Label::new(&turn.assistant).wrap());
                }
                for (j, call) in turn.tools.iter().enumerate() {
                    egui::CollapsingHeader::new(
                        RichText::new(format!(
                            "Tool: {} {}",
                            call.name,
                            fmt::clip(&call.input, 40)
                        ))
                        .text_style(theme::dense()),
                    )
                    .id_salt(("turn_tool", i, j))
                    .show(ui, |ui| {
                        if let Some(r) = &call.result_preview {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(r).text_style(egui::TextStyle::Monospace),
                                )
                                .wrap(),
                            );
                        }
                    });
                }
                ui.label(
                    RichText::new(format!(
                        "{} · {} · {} tokens in, {} out",
                        turn.model,
                        fmt::usd(turn.cost_usd),
                        fmt::thousands(turn.input_tokens),
                        fmt::thousands(turn.output_tokens)
                    ))
                    .text_style(theme::dense())
                    .color(t.text_secondary),
                );
            });
    }
}

#[cfg(test)]
mod word_tests {
    use super::stage_word;

    #[test]
    fn stages_have_plain_words_and_fall_back_to_the_state_id() {
        assert_eq!(stage_word("red"), "Writing tests");
        assert_eq!(stage_word("green"), "Making it pass");
        assert_eq!(stage_word("review"), "Reviewing");
        assert_eq!(stage_word("deploy"), "deploy");
    }
}
