//! The Board: columns from `board::snapshot`, live through `events::watch`. Cards have a 3 px
//! edge in the owner's colours, an icon and a plain status word. Empty columns collapse to a
//! 44 px strip. A card menu (right-click, or "..." for touch) opens the conversation, feedback,
//! history and the task actions. Selecting a card opens the 340 px detail panel.

use crate::app::{App, Drawer, Main, PaintedCard, Problem};
use crate::fmt;
use crate::icons::{self, Icon};
use crate::status;
use crate::theme::{self, Tokens, Width};
use crate::widgets::*;
use egui::{Align, Color32, FontId, Layout, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use harness_core::api::Action;
use harness_core::board::{Board, Card, Status};
use harness_core::conversation::Turn;
use harness_core::events::WsEvent;
use harness_core::thread::{self, Delivery, Kind};
use std::collections::HashMap;

const COLLAPSED_W: f32 = 44.0;
const MIN_COL_W: f32 = 160.0;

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
    pub(crate) selected: Option<u32>,
    pub(crate) detail_dirty: bool,
    pub(crate) thread: Vec<thread::Entry>,
    turns: Vec<Turn>,
    turns_error: Option<String>,
    pub(crate) dialog: BoardDialog,
    pub(crate) new_title: String,
}

impl BoardState {
    pub(crate) fn data(&self) -> Option<&Board> {
        self.data.as_ref()
    }
}

/// What a menu click asks for; applied after drawing.
#[derive(Clone, Copy)]
pub(crate) enum Act {
    Details(u32),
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

/// The colour of a card's edge: the status solid; queued cards use the strong border.
fn edge_colour(t: &Tokens, c: &Card) -> Color32 {
    match c.status {
        Status::Done => t.ok.solid,
        Status::InProgress if c.waiting_for_human => t.error.solid,
        Status::InProgress => t.running.solid,
        Status::Failed => t.error.solid,
        Status::Queued => t.border_strong,
    }
}

impl App {
    pub(crate) fn on_board_event(&mut self, e: &WsEvent) {
        match e {
            WsEvent::TaskChanged { id } | WsEvent::ThreadAppended { id, .. } => {
                self.board.dirty = true;
                self.dash.dirty = true;
                if self.board.selected == Some(*id) || self.main == Main::Task(*id) {
                    self.board.detail_dirty = true;
                }
            }
            WsEvent::DispatchRecorded { .. } => {
                self.board.dirty = true;
                self.board.detail_dirty = true;
                self.dash.dirty = true;
            }
            _ => {}
        }
    }

    fn refresh_board(&mut self) {
        let Some(api) = self.api() else {
            return;
        };
        match api.board() {
            Ok(b) => self.board.data = Some(b),
            // The link is down: the status bar says so, and the board is read again on return.
            Err(e) if harness_core::api::is_link_down(&e) => {}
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

    /// Keep the board data fresh for everything that reads it (sidebar, status header, ribbon).
    pub(crate) fn ensure_board(&mut self) {
        if self.ws.as_ref().is_none_or(|w| !w.initialised) {
            return;
        }
        if self.board.dirty || self.board.data.is_none() {
            self.refresh_board();
        }
        if self.board.detail_dirty {
            self.refresh_detail();
        }
    }

    fn refresh_detail(&mut self) {
        let Some(api) = self.api() else { return };
        if let Some(id) = self.board.selected {
            if let Ok(t) = api.thread(id) {
                self.board.thread = t;
            }
        } else {
            self.board.thread.clear();
        }
        if let Main::Task(id) = self.main {
            match api.conversation(id) {
                Ok(t) => {
                    self.board.turns = t;
                    self.board.turns_error = None;
                }
                Err(e) => {
                    self.board.turns_error = Some("The conversation couldn't be read.".into());
                    self.log(format!("conversation error: {e:#}"));
                }
            }
        }
        self.board.detail_dirty = false;
    }

    pub(crate) fn select_card(&mut self, id: u32) {
        self.board.selected = Some(id);
        self.board.detail_dirty = true;
        if self.ribbon == crate::app::Ribbon::Task {
            self.ribbon = crate::app::Ribbon::Home;
        }
    }

    pub(crate) fn card_act(&mut self, f: fn(u32) -> Act) {
        if let Some(id) = self.board.selected {
            self.apply(f(id));
        }
    }

    pub(crate) fn detail_visible(&self, class: Width) -> bool {
        class != Width::Phone && (self.board.selected.is_some() || self.requests_open)
    }

    pub(crate) fn board_view(&mut self, ui: &mut Ui, class: Width) {
        let t = *theme::current(ui.ctx());
        let Some(board) = self.board.data.clone() else {
            return;
        };
        self.board.painted.clear();
        if board.cards.is_empty() {
            ui.add_space(ui.available_height() * 0.25);
            if empty_state(
                ui,
                Icon::Board,
                "No tasks yet",
                "A task is one thing for Claude to build.",
                Some("Add task…"),
            ) {
                self.add_task = Some(String::new());
            }
            return;
        }
        let mut acts: Vec<Act> = Vec::new();
        let mut select: Option<u32> = None;
        let phone = class == Width::Phone;
        let show_models = self.show_models;
        let titles = status::board_titles(&board);
        let counts: Vec<usize> = board
            .columns
            .iter()
            .map(|c| board.cards.iter().filter(|k| k.state == c.id).count())
            .collect();
        let expanded = counts.iter().filter(|n| **n > 0).count().max(1);
        let collapsed = board.columns.len() - counts.iter().filter(|n| **n > 0).count();
        let gap = 6.0;
        let avail = ui.available_width() - 14.0;
        let col_w = if phone {
            // 16 px gutters on both sides of a phone column.
            (avail + 14.0 - 6.0).max(240.0)
        } else {
            ((avail
                - collapsed as f32 * (COLLAPSED_W + gap)
                - (expanded as f32 - 1.0).max(0.0) * gap)
                / expanded as f32)
                .max(MIN_COL_W)
        };
        let selected = self.board.selected;
        let full_h = (ui.available_height() - 4.0).max(200.0);
        let reduced = self.reduced_motion();
        let motion = if reduced { 0.0 } else { 0.2 };
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let origin = ui.cursor().min;
                ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                ui.horizontal_top(|ui| {
                    for ((col, title), n) in board.columns.iter().zip(&titles).zip(&counts) {
                        let human = col.kind == "human";
                        if *n == 0 && !phone {
                            collapsed_column(ui, title, human, &t, full_h);
                            continue;
                        }
                        if *n == 0 {
                            continue;
                        }
                        let cards: Vec<&Card> =
                            board.cards.iter().filter(|c| c.state == col.id).collect();
                        egui::Frame::new()
                            .fill(t.surface_sunken)
                            .corner_radius(theme::RADIUS_PANEL)
                            .inner_margin(4)
                            .show(ui, |ui| {
                                ui.vertical(|ui| {
                                    ui.set_width(col_w - 8.0);
                                    ui.set_min_height(full_h - 8.0);
                                    ui.spacing_mut().item_spacing.y = 4.0;
                                    let (hr, _) = ui.allocate_exact_size(
                                        egui::vec2(col_w - 8.0, 22.0),
                                        Sense::hover(),
                                    );
                                    let hc = if human { t.error.fg } else { t.text_primary };
                                    let mut x = hr.min.x + 2.0;
                                    if human {
                                        icons::paint(
                                            ui,
                                            Icon::Person,
                                            Rect::from_center_size(
                                                Pos2::new(x + 7.5, hr.center().y),
                                                Vec2::splat(15.0),
                                            ),
                                            hc,
                                        );
                                        x += 19.0;
                                    }
                                    ui.painter().text(
                                        Pos2::new(x, hr.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        title,
                                        FontId::new(12.0, crate::fonts::semibold()),
                                        hc,
                                    );
                                    ui.painter().text(
                                        Pos2::new(hr.max.x - 2.0, hr.center().y),
                                        egui::Align2::RIGHT_CENTER,
                                        n.to_string(),
                                        FontId::new(12.0, egui::FontFamily::Proportional),
                                        t.text_secondary,
                                    );
                                    for c in cards {
                                        let h = card_height(ui, c, col_w - 8.0, show_models);
                                        let (_, slot) =
                                            ui.allocate_space(egui::vec2(col_w - 8.0, h));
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
                                                status_word: status::card_word(c),
                                                border: edge_colour(&t, c),
                                            },
                                        );
                                        card_ui(
                                            ui,
                                            rect,
                                            c,
                                            &t,
                                            show_models,
                                            selected == Some(c.id),
                                            &mut acts,
                                            &mut select,
                                        );
                                    }
                                });
                            });
                    }
                });
            });
        if let Some(id) = select {
            self.select_card(id);
        }
        for a in acts {
            self.apply(a);
        }
    }

    pub(crate) fn add_task_now(&mut self) {
        let Some(api) = self.api() else { return };
        let title = std::mem::take(&mut self.board.new_title);
        if title.trim().is_empty() {
            return;
        }
        let wf = api
            .workflow_names()
            .unwrap_or_default()
            .into_iter()
            .find(|n| n == "standard")
            .unwrap_or_else(|| "standard".into());
        match api.add_task(title.trim(), &wf) {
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

    pub(crate) fn apply(&mut self, a: Act) {
        let Some(api) = self.api() else { return };
        match a {
            Act::Details(id) => {
                self.select_card(id);
                self.requests_open = true;
            }
            Act::Conversation(id) => {
                self.select_card(id);
                self.show_main(Main::Task(id));
                self.board.detail_dirty = true;
            }
            Act::History(id) => {
                self.select_card(id);
                self.drawer = Some(Drawer::History);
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
                Action::Approve {
                    id,
                    note: "approved in the app".into(),
                },
            ),
            Act::Retry(id) => self.task_action(
                &format!("retry task {id}"),
                format!("Task {id} will try again"),
                Action::Retry {
                    id,
                    note: "retried in the app".into(),
                },
            ),
            Act::RunNow(id) => {
                self.background(&format!("run task {id} now"), move || {
                    api.act(&Action::RunNow { id })
                        .map(|_| format!("Started the work on task {id}"))
                        .map_err(|e| Problem::new("The work couldn't be started. Is the harness program installed next to this app?", format!("{e:#}")))
                });
            }
            Act::CheckLog(id) => match api.check_log(id) {
                Ok(Some(log)) if api.is_remote() => {
                    // The file is on the other computer: its text goes to the Logs panel.
                    self.log(format!("check log of task {id} ({}):", log.path));
                    for l in log.text.lines() {
                        self.log(l.to_string());
                    }
                    self.drawer = Some(Drawer::Logs);
                }
                Ok(Some(log)) => {
                    let p = std::path::PathBuf::from(&log.path);
                    (self.cfg.open_path)(&p);
                    self.log(format!("opened check log {}", p.display()));
                }
                Ok(None) => self.toast("No check has run for this task yet"),
                Err(e) => self.log(format!("check log: {e:#}")),
            },
        }
    }

    fn task_action(&mut self, what: &str, done: String, action: Action) {
        let Some(api) = self.api() else { return };
        self.background(what, move || {
            api.act(&action).map(|_| done).map_err(|e| {
                Problem::new(
                    "That didn't work. The task may not be in a state where this is possible.",
                    format!("{e:#}"),
                )
            })
        });
    }

    pub(crate) fn board_dialogs(&mut self, ctx: &egui::Context) {
        let states: Vec<String> = self
            .board
            .data
            .as_ref()
            .map(|b| b.columns.iter().map(|c| c.id.clone()).collect())
            .unwrap_or_default();
        let titles = self
            .board
            .data
            .as_ref()
            .map(status::board_titles)
            .unwrap_or_default();
        let title_of = |id: &str| {
            states
                .iter()
                .position(|s| s == id)
                .map_or_else(|| id.to_string(), |i| titles[i].clone())
        };
        let mut done: Option<bool> = None;
        match &mut self.board.dialog {
            BoardDialog::None => {}
            BoardDialog::Feedback { id, text } => {
                let id = *id;
                let out = dialog_with(
                    ctx,
                    "feedback_dialog",
                    420.0,
                    &format!("Give feedback on task {id}"),
                    |ui, part| {
                        if part == Part::Body {
                            help(ui, "If Claude is working on it now, it reads this at its next step. Otherwise it reads it the next time it runs.");
                            ui.add_space(4.0);
                            let l = label_text(ui, "Your feedback");
                            let r = ui.add(
                                egui::TextEdit::multiline(text)
                                    .desired_rows(4)
                                    .desired_width(f32::INFINITY)
                                    .margin(egui::Margin::symmetric(8, 6))
                                    .font(theme::input()),
                            );
                            r.labelled_by(l.id).request_focus();
                        } else {
                            if primary_button_enabled(ui, "Send feedback", !text.trim().is_empty())
                                .clicked()
                            {
                                done = Some(true);
                            }
                            if button(ui, "Cancel").clicked() {
                                done = Some(false);
                            }
                        }
                    },
                );
                if out.closed {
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
                let out = dialog(
                    ctx,
                    "move_dialog",
                    420.0,
                    &format!("Move task {id}"),
                    |ui| {
                        label_text(ui, "Move to");
                        egui::ComboBox::from_id_salt("move_to")
                            .selected_text(title_of(to))
                            .width(240.0)
                            .show_ui(ui, |ui| {
                                for s in &states {
                                    ui.selectable_value(to, s.clone(), title_of(s));
                                }
                            });
                        ui.add_space(4.0);
                        field(ui, "Note (optional)", note, "");
                    },
                    |ui| {
                        if primary_button(ui, "Move task").clicked() {
                            done = Some(true);
                        }
                        if button(ui, "Cancel").clicked() {
                            done = Some(false);
                        }
                    },
                );
                if out.closed {
                    done = Some(false);
                }
                if let Some(ok) = done {
                    let (to, note) = (std::mem::take(to), std::mem::take(note));
                    self.board.dialog = BoardDialog::None;
                    if ok {
                        let shown = title_of(&to);
                        self.task_action(
                            &format!("move task {id} to {to}"),
                            format!("Moved task {id} to {shown}"),
                            Action::Move { id, to, note },
                        );
                    }
                }
            }
            BoardDialog::Reject { id, note } => {
                let id = *id;
                let out = dialog(
                    ctx,
                    "reject_dialog",
                    420.0,
                    &format!("Send task {id} back"),
                    |ui| {
                        help(
                            ui,
                            "Say what needs to change. Claude reads this on its next try.",
                        );
                        ui.add_space(4.0);
                        field(ui, "What needs to change", note, "");
                    },
                    |ui| {
                        if danger_button(ui, "Send back").clicked() {
                            done = Some(true);
                        }
                        if button(ui, "Cancel").clicked() {
                            done = Some(false);
                        }
                    },
                );
                if out.closed {
                    done = Some(false);
                }
                if let Some(ok) = done {
                    let note = std::mem::take(note);
                    self.board.dialog = BoardDialog::None;
                    if ok {
                        self.task_action(
                            &format!("reject task {id}"),
                            format!("Sent task {id} back"),
                            Action::Reject { id, note },
                        );
                    }
                }
            }
        }
    }

    fn send_feedback(&mut self, id: u32, text: &str) {
        let Some(api) = self.api() else { return };
        let note = Action::Note {
            id,
            text: text.trim().to_string(),
        };
        match api.act(&note).map(|o| o.delivery) {
            Ok(Some(Delivery::Session(_))) => self.toast("Sent to the running agent"),
            Ok(_) => self.toast("Will be read on the next run"),
            Err(e) => self.problem(Problem::new(
                "Your feedback couldn't be saved.",
                format!("{e:#}"),
            )),
        }
        self.board.detail_dirty = true;
    }

    /// The right panel: requests that need you, and the selected task's details.
    pub(crate) fn detail_panel(&mut self, ui: &mut Ui, class: Width) {
        let t = *theme::current(ui.ctx());
        let _ = class;
        let mut close = false;
        let mut acts: Vec<Act> = Vec::new();
        let waiting: Vec<Card> = self
            .board
            .data
            .as_ref()
            .map(|b| {
                b.cards
                    .iter()
                    .filter(|c| c.waiting_for_human)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let selected = self.selected_card();
        let show_models = self.show_models;
        egui::Panel::right("detail")
            .exact_size(theme::DETAIL_PANEL)
            .frame(
                egui::Frame::new()
                    .fill(t.surface_paper)
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(match &selected {
                            Some(c) => format!("Task #{}", c.id),
                            None => "Needs you".to_string(),
                        })
                        .text_style(theme::h3()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icons::icon_button(ui, Icon::Close, "Close details").clicked() {
                            close = true;
                        }
                    });
                });
                hairline(ui);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if !waiting.is_empty() {
                            label_text(ui, &format!("Waiting for you ({})", waiting.len()));
                            for c in &waiting {
                                egui::Frame::new()
                                    .fill(t.error.bg)
                                    .stroke(Stroke::new(1.0, t.error.border))
                                    .corner_radius(theme::RADIUS_CARD)
                                    .inner_margin(8)
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!("#{} {}", c.id, c.title))
                                                    .text_style(theme::label()),
                                            )
                                            .wrap(),
                                        );
                                        help(ui, "Waiting for your approval.");
                                        ui.horizontal_wrapped(|ui| {
                                            ui.style_mut().wrap_mode =
                                                Some(egui::TextWrapMode::Extend);
                                            if named(
                                                quiet_button(ui, "Approve"),
                                                &format!("Approve task {}", c.id),
                                            )
                                            .clicked()
                                            {
                                                acts.push(Act::Approve(c.id));
                                            }
                                            if named(
                                                quiet_button(ui, "Reject…"),
                                                &format!("Reject task {}…", c.id),
                                            )
                                            .clicked()
                                            {
                                                acts.push(Act::Reject(c.id));
                                            }
                                        });
                                    });
                            }
                            ui.add_space(6.0);
                        }
                        let Some(c) = &selected else {
                            if waiting.is_empty() {
                                help(ui, "Nothing is waiting for you right now.");
                            }
                            return;
                        };
                        ui.add(
                            egui::Label::new(RichText::new(&c.title).text_style(theme::h3()))
                                .wrap(),
                        );
                        let sc = status::card_colors(&t, c);
                        chip_icon(
                            ui,
                            Some(status::status_icon(c.status, c.waiting_for_human)),
                            &status::card_word(c),
                            &sc,
                        );
                        ui.add_space(4.0);
                        label_text(ui, "What is happening now");
                        ui.add(
                            egui::Label::new(
                                RichText::new(happening_now(c)).text_style(theme::dense()),
                            )
                            .wrap(),
                        );
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            if quiet_button(ui, "Open conversation").clicked() {
                                acts.push(Act::Conversation(c.id));
                            }
                            if quiet_button(ui, "Give feedback…").clicked() {
                                acts.push(Act::Feedback(c.id));
                            }
                            if quiet_button(ui, "Status and history").clicked() {
                                acts.push(Act::History(c.id));
                            }
                        });
                        ui.add_space(4.0);
                        // Raw detail lives behind a closed "Details" (UI-83).
                        egui::CollapsingHeader::new(
                            RichText::new("Details").text_style(theme::label()),
                        )
                        .id_salt(("task_details", c.id))
                        .default_open(false)
                        .show(ui, |ui| {
                            kv(ui, "Step", harness_core::words::step(&c.state), &t);
                            kv(
                                ui,
                                "Workflow",
                                harness_core::words::workflow(&c.workflow),
                                &t,
                            );
                            if c.attempt > 0 {
                                kv(ui, "Attempt", &c.attempt.to_string(), &t);
                            }
                            if show_models {
                                if let Some(m) = &c.model {
                                    kv(ui, "Model", m, &t);
                                }
                            }
                            if c.cost_usd > 0.0 {
                                kv(ui, "Spent", &fmt::usd(c.cost_usd), &t);
                            }
                            if let Some(s) = &c.last_signal {
                                kv(ui, "Last note", &fmt::clip(s, 120), &t);
                            }
                        });
                    });
            });
        if close {
            self.board.selected = None;
            self.requests_open = false;
        }
        for a in acts {
            self.apply(a);
        }
    }

    /// The History tab of the bottom panel: the selected task's thread as a message board.
    pub(crate) fn history_panel(&mut self, ui: &mut Ui, t: &Tokens) {
        if self.board.selected.is_none() {
            ui.label(
                RichText::new("Select a task to see its status and history.")
                    .size(12.0)
                    .color(t.text_secondary),
            );
            return;
        }
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(ui, |ui| thread_board(ui, &self.board.thread, t));
    }

    /// A task's conversation as a main-area tab.
    pub(crate) fn task_view(&mut self, ui: &mut Ui, id: u32) {
        let t = *theme::current(ui.ctx());
        let title = self
            .board
            .data
            .as_ref()
            .and_then(|b| b.cards.iter().find(|c| c.id == id))
            .map(|c| c.title.clone())
            .unwrap_or_default();
        ui.label(
            RichText::new(format!("Task #{id}: {}", fmt::clip(&title, 60)))
                .text_style(theme::page()),
        );
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(theme::READING_WIDTH);
                conversation_ui(ui, &self.board.turns, self.board.turns_error.as_deref(), &t);
            });
    }
}

/// One plain sentence on what the task is doing now.
fn happening_now(c: &Card) -> String {
    match c.status {
        Status::Done => "It is finished.".to_string(),
        Status::Failed => "It is stuck and needs a fix before it can go on.".to_string(),
        Status::Queued => "It has not started yet.".to_string(),
        Status::InProgress if c.waiting_for_human => {
            "Claude is done with its part. It is waiting for you to approve.".to_string()
        }
        Status::InProgress => format!("{}.", harness_core::words::step(&c.state)),
    }
}

fn kv(ui: &mut Ui, k: &str, v: &str, t: &Tokens) {
    ui.horizontal_top(|ui| {
        ui.allocate_ui(egui::vec2(72.0, 18.0), |ui| {
            ui.label(RichText::new(k).size(12.0).color(t.text_secondary));
        });
        ui.add(egui::Label::new(RichText::new(v).text_style(theme::dense())).wrap());
    });
}

/// An empty column: 44 px wide with its name and count drawn vertically.
fn collapsed_column(ui: &mut Ui, title: &str, human: bool, t: &Tokens, height: f32) {
    let (rect, r) = ui.allocate_exact_size(egui::vec2(COLLAPSED_W, height), Sense::hover());
    ui.painter()
        .rect_filled(rect, theme::RADIUS_PANEL, t.surface_sunken);
    // An empty column is grey, like the others; "Waiting for you" turns red only with cards.
    let _ = human;
    let col = t.text_secondary;
    let g = ui.painter().layout_no_wrap(
        format!("{title}  0"),
        FontId::new(12.0, crate::fonts::semibold()),
        col,
    );
    let pos = Pos2::new(rect.center().x + g.size().y / 2.0, rect.min.y + 12.0);
    ui.painter()
        .add(egui::epaint::TextShape::new(pos, g, col).with_angle(std::f32::consts::FRAC_PI_2));
    let name = format!("{title} column, empty");
    r.widget_info(move || egui::WidgetInfo::labeled(egui::WidgetType::Label, true, name.clone()));
}

struct CardText {
    title: std::sync::Arc<egui::Galley>,
    chips: Vec<String>,
}

fn card_text(ui: &Ui, c: &Card, width: f32, show_models: bool, t: &Tokens) -> CardText {
    let title = text_rows(
        ui,
        &c.title,
        FontId::new(13.0, crate::fonts::semibold()),
        t.text_primary,
        width - 6.0 - 4.0 - 6.0 - 6.0,
        3,
    );
    let mut chips = Vec::new();
    if show_models {
        if let Some(m) = &c.model {
            chips.push(m.clone());
        }
    }
    if c.attempt > 1 {
        chips.push(format!("Attempt {}", c.attempt));
    }
    chips.extend(marks(c, show_models));
    if c.cost_usd > 0.0 {
        chips.push(fmt::usd(c.cost_usd));
    }
    CardText { title, chips }
}

fn card_height(ui: &Ui, c: &Card, width: f32, show_models: bool) -> f32 {
    let t = *theme::current(ui.ctx());
    let ct = card_text(ui, c, width, show_models, &t);
    let mut h = 6.0 + 16.0 + 2.0 + ct.title.size().y + 4.0 + 20.0 + 6.0;
    if !ct.chips.is_empty() {
        h += 4.0 + 20.0;
    }
    h
}

#[allow(clippy::too_many_arguments)]
fn card_ui(
    ui: &mut Ui,
    rect: Rect,
    c: &Card,
    t: &Tokens,
    show_models: bool,
    selected: bool,
    acts: &mut Vec<Act>,
    select: &mut Option<u32>,
) {
    let word = status::card_word(c);
    let sc = status::card_colors(t, c);
    let needs = c.waiting_for_human;
    let id = ui.id().with(("card", c.id));
    let resp = ui.interact(rect, id, Sense::click());
    let name = format!("Task {}: {}, {}", c.id, c.title, word);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name.clone()));
    let fill = if needs {
        t.surface_raised.lerp_to_gamma(t.error.bg, 0.55)
    } else if selected {
        t.action_selected
    } else if resp.hovered() {
        t.action_hover
    } else {
        t.surface_raised
    };
    let border = if selected {
        t.accent_fg
    } else if needs {
        t.error.border
    } else {
        t.border_hairline
    };
    let p = ui.painter();
    p.add(
        t.shadow_card
            .as_shape(rect, egui::CornerRadius::same(theme::RADIUS_CARD)),
    );
    p.rect(
        rect,
        theme::RADIUS_CARD,
        fill,
        Stroke::new(if selected { 2.0 } else { 1.0 }, border),
        egui::StrokeKind::Inside,
    );
    p.rect_filled(
        Rect::from_min_max(rect.min, Pos2::new(rect.min.x + 3.0, rect.max.y)),
        egui::CornerRadius {
            nw: theme::RADIUS_CARD,
            sw: theme::RADIUS_CARD,
            ne: 0,
            se: 0,
        },
        edge_colour(t, c),
    );
    let ct = card_text(ui, c, rect.width(), show_models, t);
    let left = rect.min.x + 3.0 + 6.0;
    let right = rect.max.x - 6.0;
    let mut y = rect.min.y + 6.0;
    // Line 1: the number, the solid "Approval" badge when it waits for you, "..." at the right.
    ui.painter().text(
        Pos2::new(left, y + 8.0),
        egui::Align2::LEFT_CENTER,
        format!("#{}", c.id),
        FontId::new(12.0, egui::FontFamily::Monospace),
        t.text_secondary,
    );
    if needs {
        // Copied from the dashboard's badge: a solid red pill, an icon and a sentence-case word.
        let g = ui.painter().layout_no_wrap(
            "Approval".to_string(),
            FontId::new(12.0, crate::fonts::semibold()),
            t.error.on_solid,
        );
        let bw = 8.0 + 14.0 + 4.0 + g.size().x + 8.0;
        let brect = Rect::from_min_size(
            Pos2::new(right - 22.0 - 4.0 - bw, rect.min.y + 4.0),
            egui::vec2(bw, 20.0),
        );
        ui.painter().rect_filled(brect, 255, t.error.solid);
        icons::paint(
            ui,
            Icon::Person,
            Rect::from_center_size(
                Pos2::new(brect.min.x + 15.0, brect.center().y),
                Vec2::splat(14.0),
            ),
            t.error.on_solid,
        );
        ui.painter().galley(
            Pos2::new(brect.min.x + 26.0, brect.center().y - g.size().y / 2.0),
            g,
            t.error.on_solid,
        );
    }
    let more_rect =
        Rect::from_min_size(Pos2::new(right - 22.0, rect.min.y + 3.0), Vec2::splat(22.0));
    let more = ui.interact(more_rect, id.with("more"), Sense::click());
    if more.hovered() {
        ui.painter().rect_filled(more_rect, 4, t.action_hover);
    }
    icons::paint(
        ui,
        Icon::MoreHoriz,
        Rect::from_center_size(more_rect.center(), Vec2::splat(16.0)),
        t.text_secondary,
    );
    let mname = format!("More actions for task {}", c.id);
    more.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, mname.clone()));
    y += 18.0;
    // Line 2: the title.
    let th = ct.title.size().y;
    ui.painter()
        .galley(Pos2::new(left, y), ct.title, t.text_primary);
    y += th + 4.0;
    // Line 3: icon, status word.
    let ink = sc.fg;
    icons::paint(
        ui,
        status::status_icon(c.status, needs),
        Rect::from_min_size(Pos2::new(left, y + 2.0), Vec2::splat(16.0)),
        ink,
    );
    let wfont = if c.status == Status::Done {
        FontId::new(12.0, crate::fonts::semibold())
    } else {
        FontId::new(13.0, crate::fonts::semibold())
    };
    ui.painter().text(
        Pos2::new(left + 22.0, y + 10.0),
        egui::Align2::LEFT_CENTER,
        &word,
        wfont,
        ink,
    );
    y += 22.0;
    // Chips.
    if !ct.chips.is_empty() {
        let mut x = left;
        y += 4.0;
        for chip_text in &ct.chips {
            let g = ui.painter().layout_no_wrap(
                chip_text.clone(),
                FontId::new(12.0, egui::FontFamily::Proportional),
                t.text_secondary,
            );
            let w = g.size().x + 12.0;
            if x + w > right {
                break;
            }
            let cr = Rect::from_min_size(Pos2::new(x, y), egui::vec2(w, 18.0));
            ui.painter().rect(
                cr,
                255,
                t.surface_sunken,
                Stroke::new(1.0, t.border_hairline),
                egui::StrokeKind::Inside,
            );
            ui.painter().galley(
                Pos2::new(cr.min.x + 6.0, cr.center().y - g.size().y / 2.0),
                g,
                t.text_secondary,
            );
            x += w + 3.0;
        }
    }
    if resp.clicked() && !more.hovered() {
        *select = Some(c.id);
    }
    resp.context_menu(|ui| card_menu(ui, c, acts));
    egui::Popup::menu(&more).show(|ui| card_menu(ui, c, acts));
}

/// The card menu: every action is listed; one that cannot apply is dimmed with its reason.
fn card_menu(ui: &mut Ui, c: &Card, acts: &mut Vec<Act>) {
    ui.set_max_width(280.0);
    let mut item = |ui: &mut Ui, icon: Icon, label: &str, act: Act, why: Option<&str>| {
        let r = menu_item(ui, Some(icon), label, why.is_none());
        if let Some(why) = why {
            r.on_hover_text(why);
        } else if r.clicked() {
            acts.push(act);
            ui.close();
        }
    };
    let id = c.id;
    item(ui, Icon::Info, "Open details", Act::Details(id), None);
    item(
        ui,
        Icon::Chat,
        "Open conversation",
        Act::Conversation(id),
        None,
    );
    item(ui, Icon::NoteAdd, "Give feedback…", Act::Feedback(id), None);
    item(
        ui,
        Icon::History,
        "Status and history",
        Act::History(id),
        None,
    );
    ui.add_space(4.0);
    hairline(ui);
    ui.add_space(4.0);
    item(ui, Icon::ChevronRight, "Move to…", Act::Move(id), None);
    let not_waiting = (!c.waiting_for_human).then_some("This task is not waiting for you");
    item(
        ui,
        Icon::CheckCircle,
        "Approve",
        Act::Approve(id),
        not_waiting,
    );
    item(ui, Icon::Block, "Reject…", Act::Reject(id), not_waiting);
    item(
        ui,
        Icon::Retry,
        "Retry",
        Act::Retry(id),
        (c.state != "blocked").then_some("Only a blocked task can try again"),
    );
    item(
        ui,
        Icon::PlayArrow,
        "Run now",
        Act::RunNow(id),
        (c.state == "done").then_some("This task is done"),
    );
    ui.add_space(4.0);
    hairline(ui);
    ui.add_space(4.0);
    item(
        ui,
        Icon::Terminal,
        "Open check log",
        Act::CheckLog(id),
        None,
    );
}

fn message_row(
    ui: &mut Ui,
    t: &Tokens,
    who: &str,
    when: &str,
    accent: bool,
    error: bool,
    add: impl FnOnce(&mut Ui),
) {
    let frame = egui::Frame::new().inner_margin(egui::Margin {
        left: 8,
        right: 0,
        top: 2,
        bottom: 2,
    });
    let r = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(who)
                    .text_style(egui::TextStyle::Small)
                    .family(crate::fonts::semibold())
                    .color(if error { t.error.fg } else { t.text_secondary }),
            );
            if !when.is_empty() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(8.0);
                    ui.label(RichText::new(when).size(12.0).color(t.text_secondary));
                });
            }
        });
        add(ui);
    });
    if accent {
        let rect = r.response.rect;
        ui.painter().rect_filled(
            Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height())),
            0,
            t.accent_fg,
        );
    }
    ui.add_space(8.0);
}

fn thread_board(ui: &mut Ui, entries: &[thread::Entry], t: &Tokens) {
    if entries.is_empty() {
        help(ui, "Nothing has happened on this task yet. Notes you send and the agent's updates appear here.");
        return;
    }
    for e in entries {
        let kind_id = serde_json::to_value(e.kind)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        let kind = harness_core::words::event(&kind_id);
        let who = harness_core::words::actor(&e.from);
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
            let to = e.ref_str("to").unwrap_or("?");
            format!(
                "Moved to {}{}",
                harness_core::words::step(to),
                if e.text.is_empty() {
                    String::new()
                } else {
                    format!(": {}", e.text)
                }
            )
        } else {
            e.text.clone()
        };
        message_row(
            ui,
            t,
            &format!("{who} {kind}"),
            e.ts.get(11..19).unwrap_or(&e.ts),
            e.kind == Kind::HumanNote,
            matches!(e.kind, Kind::Error | Kind::Guard),
            |ui| {
                if !body.trim().is_empty() {
                    ui.add(egui::Label::new(RichText::new(body).text_style(theme::dense())).wrap());
                }
            },
        );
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
            ui.add_space(8.0);
            ui.label(
                RichText::new(format!(
                    "{} · attempt {}",
                    turn.state
                        .as_deref()
                        .map_or("No step", harness_core::words::step),
                    turn.attempt
                ))
                .text_style(theme::title()),
            );
            last = Some(key);
        }
        if !turn.user.is_empty() {
            egui::CollapsingHeader::new(
                RichText::new("What it was asked").text_style(theme::dense()),
            )
            .id_salt(("turn_user", i))
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(fmt::clip(&turn.user, 1500)).text_style(theme::dense()),
                    )
                    .wrap(),
                );
            });
        }
        message_row(
            ui,
            t,
            turn.agent
                .as_deref()
                .map_or("Claude", harness_core::words::actor),
            "",
            false,
            false,
            |ui| {
                if !turn.assistant.is_empty() {
                    ui.add(
                        egui::Label::new(RichText::new(&turn.assistant).text_style(theme::dense()))
                            .wrap(),
                    );
                }
                for (j, call) in turn.tools.iter().enumerate() {
                    egui::CollapsingHeader::new(
                        RichText::new(format!("{} {}", call.name, fmt::clip(&call.input, 40)))
                            .size(12.0),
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
                let model = if false {
                    turn.model.clone()
                } else {
                    String::new()
                };
                let _ = model;
                ui.label(
                    RichText::new(format!(
                        "{} · {} tokens in, {} out",
                        fmt::usd(turn.cost_usd),
                        fmt::thousands(turn.input_tokens),
                        fmt::thousands(turn.output_tokens)
                    ))
                    .size(12.0)
                    .color(t.text_secondary),
                );
            },
        );
    }
}
