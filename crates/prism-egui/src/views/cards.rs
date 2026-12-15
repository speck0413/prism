//! The finished plan as a list: areas, and under each area its cards (the tickets), coloured by
//! where they are (grey not started, yellow in progress, red needs you, green done). Areas
//! expand; done cards can be archived; cards not started can be dragged by their grip; every
//! card has a right-click menu (and a "…") with the actions its state allows.
//!
//! The Build button runs the cards one at a time (`prism_core::build`); the list follows the
//! build as its cards turn yellow, green or red.

use crate::app::App;
use crate::app::{Bus, Msg};
use crate::icons::{self, Icon};
use crate::theme::{self, StatusColors, Tokens};
use crate::views::plan::PlanMsg;
use crate::widgets::*;
use egui::{Pos2, Rect, RichText, Sense, Ui, Vec2};
use prism_core::cards::{area_target, Aside, Proposal, Status, SPLIT_OVER};
use std::collections::{HashMap, HashSet};

/// A thing the person is doing to a card or area in a dialog.
pub(crate) enum Dlg {
    Edit {
        id: String,
        title: String,
        acceptance: String,
        spec: String,
    },
    Comment {
        target: String,
        label: String,
        text: String,
    },
    Reopen {
        id: String,
        text: String,
    },
    Why {
        card: Option<String>,
        area: u32,
        label: String,
        text: String,
        answer: Option<Result<Proposal, String>>,
        busy: bool,
    },
    Add {
        area: u32,
        label: String,
        text: String,
        proposal: Option<Result<Proposal, String>>,
        busy: bool,
    },
    Split {
        id: String,
        proposal: Option<Result<Proposal, String>>,
        busy: bool,
    },
}

/// Starts a build's error that is the uncommitted-files refusal (the files follow, one a line).
const UNCOMMITTED_MARK: &str = "\u{1}uncommitted\n";

#[derive(Default)]
pub struct CardsState {
    /// The conversation shows instead of the cards.
    pub(crate) conversation: bool,
    pub(crate) show_archived: bool,
    /// Areas the person opened or closed; the rest open unless every card in them is done.
    area_open: HashMap<u32, bool>,
    open_card: HashSet<String>,
    pub(crate) dlg: Option<Dlg>,
    drag: Option<String>,
    /// Last frame's places of areas and cards, for dropping a dragged card.
    rects: Vec<Slot>,
    /// A plain sentence about what the last action did.
    pub(crate) notice: Option<String>,
    /// The build that is running, if one is.
    pub(crate) build: Option<std::sync::Arc<prism_core::build::Ctl>>,
    last_sync: Option<std::time::Instant>,
    /// The running card the list last scrolled to.
    followed: Option<String>,
    /// When the person last scrolled the list themselves.
    scrolled: Option<std::time::Instant>,
}

/// Whether the list should scroll to the card that is running: when the card is a new one, and
/// the person has not scrolled in the last few seconds.
pub(crate) fn should_follow(
    running: &str,
    followed: Option<&str>,
    since_scroll: Option<std::time::Duration>,
) -> bool {
    followed != Some(running) && since_scroll.is_none_or(|d| d >= std::time::Duration::from_secs(4))
}

#[derive(Clone)]
struct Slot {
    /// A card id, or empty for an area header.
    card: String,
    area: u32,
    rect: Rect,
}

enum Act {
    Dialog(Dlg),
    DoNext(String),
    Move(String, i32),
    Hold(String, bool),
    Drop(String),
    MarkDone(String),
    Archive(String, bool),
    ArchiveArea(u32),
    DragTo(String, u32, Option<String>),
    ToggleCard(String),
    ToggleArea(u32, bool),
    /// A red card tried again.
    Retry(String),
    /// A red card put back to waiting.
    StopCard(String),
    /// Stop the run that is going now.
    StopNow,
}

fn grey(t: &Tokens) -> StatusColors {
    t.waiting
}

fn colours(t: &Tokens, s: Status) -> StatusColors {
    match s {
        Status::NotStarted => grey(t),
        Status::InProgress => t.running,
        Status::NeedsAttention => t.needs_you,
        Status::Done => t.ok,
    }
}

fn icon_of(s: Status) -> Icon {
    match s {
        Status::NotStarted => Icon::Idle,
        Status::InProgress => Icon::PlayArrow,
        Status::NeedsAttention => Icon::Flag,
        Status::Done => Icon::CheckCircle,
    }
}

const NO_STOP: &str = "Nothing is running on this card.";

impl App {
    /// The switch between the cards and the conversation.
    pub(crate) fn plan_tabs_only(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| self.plan_tabs(ui));
    }

    fn plan_tabs(&mut self, ui: &mut Ui) {
        let opts = vec![
            ("Cards".to_string(), "Show the cards".to_string()),
            (
                "Conversation".to_string(),
                "Show the conversation".to_string(),
            ),
        ];
        let sel = usize::from(self.plan.cards.conversation);
        if let Some(i) = segmented(ui, &opts, sel) {
            self.plan.cards.conversation = i == 1;
        }
    }

    /// The list view: a switch between the cards and the conversation, then the areas.
    pub(crate) fn plan_cards_view(&mut self, ui: &mut Ui, t: &Tokens) {
        ui.horizontal(|ui| {
            self.plan_tabs(ui);
            if !self.plan.cards.conversation {
                let archived = self.plan.cards.show_archived;
                let has_archived = self
                    .plan
                    .plan
                    .as_ref()
                    .is_some_and(|p| p.cards.values().any(|c| c.archived));
                if has_archived || archived {
                    let label = if archived {
                        "Hide archived"
                    } else {
                        "Show archived"
                    };
                    if button_compact(ui, label, true).clicked() {
                        self.plan.cards.show_archived = !archived;
                    }
                }
            }
            if !self.plan.cards.conversation {
                self.build_controls(ui, t);
            }
            if let Some(n) = &self.plan.cards.notice {
                ui.label(
                    RichText::new(n)
                        .text_style(theme::dense())
                        .color(t.text_secondary),
                );
            }
        });
        if let Some(n) = self
            .plan
            .plan
            .as_ref()
            .map(|p| p.build_note.clone())
            .filter(|n| !n.is_empty())
        {
            help(ui, &n);
        }
        ui.add_space(4.0);
        self.commit_first_card(ui, t, crate::views::commitfirst::Start::Build);
        self.build_sync(ui.ctx());
        if ui.input(|i| i.smooth_scroll_delta != Vec2::ZERO) {
            self.plan.cards.scrolled = Some(std::time::Instant::now());
        }
        self.cards_dialog(ui.ctx());
        let Some(p) = self.plan.plan.clone() else {
            return;
        };
        let archived = self.plan.cards.show_archived;
        let areas = p.areas_with_cards(archived);
        let mut acts: Vec<Act> = Vec::new();
        let mut slots: Vec<Slot> = Vec::new();
        let mut dropped: Option<(String, Pos2)> = None;
        egui::ScrollArea::vertical()
            .id_salt("plan_cards")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if areas.is_empty() {
                    help(
                        ui,
                        "No cards. Everything is archived, or the plan has no tickets.",
                    );
                }
                for a in &areas {
                    let done = a
                        .cards
                        .iter()
                        .filter(|c| p.card(c).status == Status::Done)
                        .count();
                    let all_done = p.area_done(a.n);
                    // An area is shut at first sight only when it was already done; it never
                    // closes by itself when the last card goes green.
                    let open = *self.plan.cards.area_open.entry(a.n).or_insert(!all_done);
                    self.area_row(ui, t, &p, a, done, open, &mut acts, &mut slots);
                    if !open {
                        continue;
                    }
                    for id in &a.cards {
                        if let Some(d) = self.card_row(ui, t, &p, id, a.n, &mut acts, &mut slots) {
                            dropped = Some(d);
                        }
                    }
                    ui.add_space(4.0);
                }
            });
        // A dragged card: the line where it would land, and a label at the pointer.
        if let Some(id) = self.plan.cards.drag.clone() {
            if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("plan_drag"));
                let painter = ui.ctx().layer_painter(layer);
                if let Some((rect, _, _)) = drop_place(&self.plan.cards.rects, pos) {
                    painter.hline(
                        rect.x_range(),
                        rect.center().y,
                        egui::Stroke::new(2.0, t.primary),
                    );
                }
                let title = p.ticket(&id).map(|x| x.title.clone()).unwrap_or_default();
                let g = painter.layout_no_wrap(
                    title,
                    egui::FontId::new(13.0, egui::FontFamily::Proportional),
                    t.text_primary,
                );
                let r = Rect::from_min_size(
                    pos + Vec2::new(12.0, 6.0),
                    g.size() + Vec2::new(12.0, 6.0),
                );
                painter.rect(
                    r,
                    4,
                    t.surface_raised,
                    egui::Stroke::new(1.0, t.primary),
                    egui::StrokeKind::Inside,
                );
                painter.galley(r.min + Vec2::new(6.0, 3.0), g, t.text_primary);
                ui.ctx().request_repaint();
            }
        }
        if let Some((id, pos)) = dropped {
            self.plan.cards.drag = None;
            if let Some((_, area, before)) = drop_place(&self.plan.cards.rects, pos) {
                acts.push(Act::DragTo(id, area, before));
            }
        }
        self.plan.cards.rects = slots;
        for a in acts {
            self.card_act(a);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn area_row(
        &mut self,
        ui: &mut Ui,
        t: &Tokens,
        p: &prism_core::plan::Plan,
        a: &prism_core::cards::AreaView,
        done: usize,
        open: bool,
        acts: &mut Vec<Act>,
        slots: &mut Vec<Slot>,
    ) {
        let (rect, r) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), Sense::click());
        let more_rect = Rect::from_min_max(Pos2::new(rect.max.x - 24.0, rect.min.y), rect.max);
        let more = ui.interact(more_rect, r.id.with("more"), Sense::click());
        if r.hovered() || more.hovered() {
            ui.painter().rect_filled(rect, 4, t.action_hover);
        }
        let status = area_status(p, a);
        let c = colours(t, status);
        ui.painter().rect_filled(
            Rect::from_min_size(rect.min, Vec2::new(4.0, rect.height())),
            1,
            c.solid,
        );
        icons::paint(
            ui,
            if open {
                Icon::ExpandMore
            } else {
                Icon::ChevronRight
            },
            Rect::from_center_size(
                Pos2::new(rect.min.x + 18.0, rect.center().y),
                Vec2::splat(14.0),
            ),
            t.text_secondary,
        );
        let queued = p.queued(&area_target(a.n));
        let mut right = rect.max.x - 30.0;
        if queued > 0 {
            right = paint_chip(
                ui,
                right,
                rect.center().y,
                &format!(
                    "{queued} comment{} waiting",
                    if queued == 1 { "" } else { "s" }
                ),
                &t.waiting,
            );
        }
        right = paint_chip(ui, right, rect.center().y, status.label(), &c);
        let name = format!("Area {}", a.name);
        let text = format!("{}   {} of {} done", a.name, done, a.cards.len());
        let g = ui.painter().layout_no_wrap(
            text,
            egui::FontId::new(13.0, crate::fonts::semibold()),
            t.text_primary,
        );
        ui.painter().galley(
            Pos2::new(rect.min.x + 32.0, rect.center().y - g.size().y / 2.0),
            g,
            t.text_primary,
        );
        let _ = right;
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
        more.widget_info({
            let n = format!("Area actions {}", a.name);
            move || egui::WidgetInfo::labeled(egui::WidgetType::Button, true, n.clone())
        });
        r.widget_info({
            let n = name.clone();
            move || egui::WidgetInfo::labeled(egui::WidgetType::Button, true, n.clone())
        });
        slots.push(Slot {
            card: String::new(),
            area: a.n,
            rect,
        });
        if r.clicked() {
            acts.push(Act::ToggleArea(a.n, !open));
        }
        let mut menu = |ui: &mut Ui| {
            if menu_item(ui, Some(Icon::Add), "Add card here", true).clicked() {
                acts.push(Act::Dialog(Dlg::Add {
                    area: a.n,
                    label: a.name.clone(),
                    text: String::new(),
                    proposal: None,
                    busy: false,
                }));
                ui.close();
            }
            if menu_item(ui, Some(Icon::NoteAdd), "Comment", true).clicked() {
                acts.push(Act::Dialog(Dlg::Comment {
                    target: area_target(a.n),
                    label: a.name.clone(),
                    text: String::new(),
                }));
                ui.close();
            }
            if menu_item(ui, Some(Icon::Info), "Ask why", true).clicked() {
                acts.push(Act::Dialog(Dlg::Why {
                    card: None,
                    area: a.n,
                    label: a.name.clone(),
                    text: "Why is this area here?".into(),
                    answer: None,
                    busy: false,
                }));
                ui.close();
            }
            let any_done = a
                .cards
                .iter()
                .any(|c| p.card(c).status == Status::Done && !p.card(c).archived);
            if menu_item(ui, Some(Icon::Block), "Archive the done cards", any_done).clicked() {
                acts.push(Act::ArchiveArea(a.n));
                ui.close();
            }
            if !any_done {
                help(ui, "No card in this area is done yet.");
            }
        };
        egui::Popup::context_menu(&r).show(&mut menu);
        egui::Popup::menu(&more).show(&mut menu);
    }

    #[allow(clippy::too_many_arguments)]
    fn card_row(
        &mut self,
        ui: &mut Ui,
        t: &Tokens,
        p: &prism_core::plan::Plan,
        id: &str,
        area: u32,
        acts: &mut Vec<Act>,
        slots: &mut Vec<Slot>,
    ) -> Option<(String, Pos2)> {
        let tk = p.ticket(id)?;
        let card = p.card(id);
        let status = card.status;
        let c = if card.dropped || card.held {
            grey(t)
        } else {
            colours(t, status)
        };
        let (rect, r) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), Sense::click());
        let more_rect = Rect::from_min_max(Pos2::new(rect.max.x - 24.0, rect.min.y), rect.max);
        let more = ui.interact(more_rect, r.id.with("more"), Sense::click());
        let can_drag = status != Status::InProgress && !card.dropped;
        let grip_rect = Rect::from_min_size(
            Pos2::new(rect.min.x + 8.0, rect.min.y),
            Vec2::new(20.0, rect.height()),
        );
        let grip = ui.interact(
            grip_rect,
            r.id.with("grip"),
            if can_drag {
                Sense::drag()
            } else {
                Sense::hover()
            },
        );
        let dragging = self.plan.cards.drag.as_deref() == Some(id);
        ui.painter().rect_filled(
            rect.shrink2(Vec2::new(0.0, 1.0)),
            4,
            if dragging {
                t.action_selected
            } else {
                t.surface_raised
            },
        );
        if r.hovered() || more.hovered() {
            ui.painter()
                .rect_filled(rect.shrink2(Vec2::new(0.0, 1.0)), 4, t.action_hover);
        }
        ui.painter().rect_stroke(
            rect.shrink2(Vec2::new(0.0, 1.0)),
            4,
            egui::Stroke::new(1.0, t.border_hairline),
            egui::StrokeKind::Inside,
        );
        ui.painter().rect_filled(
            Rect::from_min_size(rect.min, Vec2::new(4.0, rect.height())),
            1,
            c.solid,
        );
        if can_drag {
            paint_grip(
                ui,
                grip_rect,
                if grip.hovered() || dragging {
                    t.text_primary
                } else {
                    t.text_secondary
                },
            );
            grip.widget_info({
                let n = format!("Drag {}", tk.title);
                move || egui::WidgetInfo::labeled(egui::WidgetType::Button, true, n.clone())
            });
            if grip.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
        }
        let mut out = None;
        if can_drag && grip.drag_started() {
            self.plan.cards.drag = Some(id.to_string());
        }
        if dragging && grip.drag_stopped() {
            if let Some(pos) = ui.input(|i| i.pointer.latest_pos()) {
                out = Some((id.to_string(), pos));
            } else {
                self.plan.cards.drag = None;
            }
        }
        icons::paint(
            ui,
            icon_of(status),
            Rect::from_center_size(
                Pos2::new(rect.min.x + 42.0, rect.center().y),
                Vec2::splat(14.0),
            ),
            c.fg,
        );
        let mut right = rect.max.x - 30.0;
        let words = if card.dropped {
            "Dropped"
        } else if card.held {
            "On hold"
        } else {
            status.label()
        };
        right = paint_chip(ui, right, rect.center().y, words, &c);
        if p.next_card == id {
            right = paint_chip(ui, right, rect.center().y, "Next", &t.ok);
        }
        let queued = p.queued(id);
        if queued > 0 {
            right = paint_chip(
                ui,
                right,
                rect.center().y,
                &format!(
                    "{queued} comment{} waiting",
                    if queued == 1 { "" } else { "s" }
                ),
                &t.waiting,
            );
        }
        if !card.fix_of.is_empty() {
            right = paint_chip(ui, right, rect.center().y, "Fix", &t.needs_you);
        }
        let tx = rect.min.x + 56.;
        let mut job = egui::text::LayoutJob::simple_singleline(
            tk.title.clone(),
            egui::FontId::new(13.0, egui::FontFamily::Proportional),
            if card.dropped {
                t.text_disabled
            } else {
                t.text_primary
            },
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width((right - tx - 8.0).max(20.0));
        let g = ui.painter().layout_job(job);
        ui.painter().galley(
            Pos2::new(tx, rect.center().y - g.size().y / 2.0),
            g,
            t.text_primary,
        );
        icons::paint(
            ui,
            Icon::MoreHoriz,
            Rect::from_center_size(more_rect.center(), Vec2::splat(16.0)),
            t.text_secondary,
        );
        more.widget_info({
            let n = format!("Card actions {}", tk.title);
            move || egui::WidgetInfo::labeled(egui::WidgetType::Button, true, n.clone())
        });
        r.widget_info({
            let n = format!("Card {}", tk.title);
            move || egui::WidgetInfo::labeled(egui::WidgetType::Button, true, n.clone())
        });
        slots.push(Slot {
            card: id.to_string(),
            area,
            rect,
        });
        if status == Status::InProgress
            && self.plan.cards.build.is_some()
            && should_follow(
                id,
                self.plan.cards.followed.as_deref(),
                self.plan.cards.scrolled.map(|t| t.elapsed()),
            )
        {
            ui.scroll_to_rect(
                rect.expand2(Vec2::new(0.0, 40.0)),
                Some(egui::Align::Center),
            );
            self.plan.cards.followed = Some(id.to_string());
        }
        // A card that turns red while the build runs is brought into view the same way.
        if status == Status::NeedsAttention
            && card.waiting_on.is_empty()
            && self.plan.cards.build.is_some()
            && should_follow(
                &format!("red:{id}"),
                self.plan.cards.followed.as_deref(),
                self.plan.cards.scrolled.map(|t| t.elapsed()),
            )
        {
            ui.scroll_to_rect(
                rect.expand2(Vec2::new(0.0, 40.0)),
                Some(egui::Align::Center),
            );
            self.plan.cards.followed = Some(format!("red:{id}"));
        }
        let open = self.plan.cards.open_card.contains(id);
        if r.clicked() && !grip.dragged() {
            acts.push(Act::ToggleCard(id.to_string()));
        }
        if open || status == Status::NeedsAttention {
            card_details(ui, t, p, id);
        }
        let building = self.plan.cards.build.is_some();
        let mut menu = |ui: &mut Ui| card_menu(ui, p, id, area, building, acts);
        egui::Popup::context_menu(&r).show(&mut menu);
        egui::Popup::menu(&more).show(&mut menu);
        out
    }

    /// The build and the window both change the plan file: while a build runs, take what is on
    /// disk before changing it.
    fn take_disk_plan(&mut self) {
        if self.plan.cards.build.is_none() {
            return;
        }
        if let (Some(ws), Some(id)) = (
            self.ws().cloned(),
            self.plan.plan.as_ref().map(|p| p.id.clone()),
        ) {
            if let Some(p) = prism_core::plan::Plan::load(&ws, &id) {
                self.plan.plan = Some(p);
            }
        }
    }

    /// Keep the list in step with the build: reload the plan a few times a second while it runs,
    /// and take a card left "running" by a Prism that was closed back to waiting.
    fn build_sync(&mut self, ctx: &egui::Context) {
        let Some(ws) = self.ws().cloned() else { return };
        let _g = prism_core::build::lock();
        if self.plan.cards.build.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
            let due = self
                .plan
                .cards
                .last_sync
                .is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(150));
            if due {
                self.plan.cards.last_sync = Some(std::time::Instant::now());
                self.take_disk_plan();
            }
        } else if let Some(p) = self.plan.plan.as_mut() {
            if p.recover() {
                let _ = p.save(&ws);
            }
        }
    }

    fn build_controls(&mut self, ui: &mut Ui, t: &Tokens) {
        let Some(p) = self.plan.plan.as_ref() else {
            return;
        };
        let order = p.build_order();
        let done = order
            .iter()
            .filter(|x| p.card(&x.id).status == Status::Done)
            .count();
        let can = order.iter().any(|x| p.card(&x.id).status != Status::Done);
        let started = p.build_started();
        let n = order.len();
        match self.plan.cards.build.clone() {
            Some(ctl) => {
                ui.label(
                    RichText::new(format!("Building: {done} of {n} cards done"))
                        .text_style(theme::dense())
                        .color(t.running.fg),
                );
                if ctl.stopping() {
                    help(ui, "Stopping...");
                } else {
                    if button_compact(ui, "Stop after this card", true).clicked() {
                        ctl.stop_after_card();
                    }
                    if button_compact(ui, "Stop now", true).clicked() {
                        ctl.stop_now();
                    }
                }
            }
            None => {
                let label = if started { "Resume build" } else { "Build" };
                if primary_button_enabled(ui, label, can && n > 0).clicked() {
                    self.build_start();
                }
                if !can && n > 0 {
                    help(ui, "Every card is done.");
                }
            }
        }
    }

    /// Run the cards on a worker thread.
    pub(crate) fn build_start(&mut self) {
        if self.plan.cards.build.is_some() {
            return;
        }
        let Some(ws) = self.ws().cloned() else { return };
        let Some(id) = self.plan.plan.as_ref().map(|p| p.id.clone()) else {
            return;
        };
        // The person's uncommitted changes are committed first (or the build is cancelled).
        if !self.clean_to_start(crate::views::commitfirst::Start::Build) {
            return;
        }
        let ctl = prism_core::build::Ctl::new();
        self.plan.cards.build = Some(ctl.clone());
        self.plan.cards.notice = None;
        let bus: Bus = self.bus.clone();
        std::thread::spawn(move || {
            let r = (|| -> anyhow::Result<prism_core::build::End> {
                let over =
                    prism_core::setup::Setup::load(&ws).map_or(300, |s| s.config.build.split_over);
                let mut runner = prism_core::build::make_runner(&ws)?;
                prism_core::build::build(&ws, &id, &mut *runner, &ctl, over)
            })();
            // Stopped before a card on files nobody committed: the card asks to commit them.
            let r = r.map_err(|e| match prism_core::gitguard::refusal(&e) {
                Some(u) => format!("{UNCOMMITTED_MARK}{}", u.files.join("\n")),
                None => format!("{e:#}"),
            });
            bus.send(Msg::Plan(0, PlanMsg::BuildEnded(r)));
        });
    }

    pub(crate) fn on_build_ended(&mut self, r: Result<prism_core::build::End, String>) {
        use prism_core::build::End;
        self.plan.cards.build = None;
        if let Err(e) = &r {
            if let Some(files) = e.strip_prefix(UNCOMMITTED_MARK) {
                let files = files.lines().map(String::from).collect();
                self.commit_first = Some(crate::views::commitfirst::CommitFirst::new(
                    crate::views::commitfirst::Start::Build,
                    files,
                ));
                self.plan.cards.notice = Some(
                    "The build stopped before the next card: some files have changes nobody committed."
                        .into(),
                );
                return;
            }
        }
        self.plan.cards.notice = Some(match r {
            Ok(End::Finished) => "The build is finished: every card is done.".to_string(),
            Ok(End::Stopped) => "The build is stopped. Resume build carries on from the first card that is not done.".to_string(),
            Ok(End::NeedsYou) => "Some cards need you; the rest are built. Retry, reopen or hold the red ones, then resume.".to_string(),
            Err(e) => {
                self.log(format!("the build could not run: {e:#}"));
                "The build couldn't start. Check that you can write to the project folder, then press Resume build.".to_string()
            }
        });
        if let (Some(ws), Some(id)) = (
            self.ws().cloned(),
            self.plan.plan.as_ref().map(|p| p.id.clone()),
        ) {
            let _g = prism_core::build::lock();
            if let Some(p) = prism_core::plan::Plan::load(&ws, &id) {
                self.plan.plan = Some(p);
            }
        }
    }

    fn card_act(&mut self, a: Act) {
        let Some(ws) = self.ws().cloned() else { return };
        let _g = prism_core::build::lock();
        self.take_disk_plan();
        let mut changed = true;
        let mut start = false;
        let mut say: Option<String> = None;
        if let Act::Dialog(d) = a {
            // The agent's own turn starts at once for Split.
            let split = matches!(d, Dlg::Split { .. });
            self.plan.cards.dlg = Some(d);
            if split {
                self.card_ask();
            }
            return;
        }
        {
            let Some(p) = self.plan.plan.as_mut() else {
                return;
            };
            match a {
                Act::Dialog(_) => {}
                Act::DoNext(id) => {
                    p.do_next(&id);
                    say = Some(format!("{} will be done next.", card_title(p, &id)));
                }
                Act::Move(id, step) => {
                    p.move_card(&id, step);
                }
                Act::Hold(id, on) => {
                    if !p.hold(&id, on) {
                        self.plan.cards.notice = Some(prism_core::templates::message(
                            Some(&ws),
                            "card_started",
                            &[],
                        ));
                        return;
                    }
                    say = Some(if on {
                        format!("{} is on hold; the build skips it.", card_title(p, &id))
                    } else {
                        format!("{} is back in the build.", card_title(p, &id))
                    });
                }
                Act::Drop(id) => {
                    if !p.drop_card(&id) {
                        self.plan.cards.notice = Some(prism_core::templates::message(
                            Some(&ws),
                            "card_started",
                            &[],
                        ));
                        return;
                    }
                    say = Some(format!(
                        "{} is dropped; the build skips it.",
                        card_title(p, &id)
                    ));
                }
                Act::MarkDone(id) => {
                    p.mark_done(&id);
                    say = Some(format!("{} is marked done.", card_title(p, &id)));
                }
                Act::Archive(id, on) => {
                    p.archive(&id, on);
                    say = Some(if on {
                        format!(
                            "{} is archived. Show archived brings it back.",
                            card_title(p, &id)
                        )
                    } else {
                        format!("{} is back in the list.", card_title(p, &id))
                    });
                }
                Act::ArchiveArea(n) => {
                    let k = p.archive_area(n);
                    say = Some(format!(
                        "{k} done card{} archived.",
                        if k == 1 { "" } else { "s" }
                    ));
                }
                Act::DragTo(id, area, before) => {
                    if p.move_to(&id, area, before.as_deref()) {
                        say = Some(format!("{} moved.", card_title(p, &id)));
                    }
                }
                Act::ToggleCard(id) => {
                    changed = false;
                    if !self.plan.cards.open_card.remove(&id) {
                        self.plan.cards.open_card.insert(id);
                    }
                }
                Act::ToggleArea(n, on) => {
                    changed = false;
                    self.plan.cards.area_open.insert(n, on);
                }
                Act::Retry(id) => {
                    p.stop_card(&id);
                    start = true;
                    say = Some(format!("{} will be tried again.", card_title(p, &id)));
                }
                Act::StopCard(id) => {
                    p.stop_card(&id);
                    say = Some(format!("{} is back to waiting.", card_title(p, &id)));
                }
                Act::StopNow => {
                    changed = false;
                    if let Some(c) = &self.plan.cards.build {
                        c.stop_now();
                    }
                }
            }
        }
        if changed {
            self.plan.cards.notice = say;
            self.card_save(&ws);
        }
        drop(_g);
        if start {
            self.build_start();
        }
    }

    fn card_save(&mut self, ws: &prism_core::workspace::Workspace) {
        if let Some(p) = &self.plan.plan {
            let _ = p.save(ws);
            let _ = p.write_outputs(ws);
        }
    }

    /// Send the open dialog's question to the agent, on a thread.
    fn card_ask(&mut self) {
        let Some(ws) = self.ws().cloned() else { return };
        let Some(plan) = self.plan.plan.clone() else {
            return;
        };
        let (kind, card, area, said) = match &mut self.plan.cards.dlg {
            Some(Dlg::Why {
                card,
                area,
                text,
                busy,
                answer,
                ..
            }) => {
                *busy = true;
                *answer = None;
                (Aside::Why, card.clone(), *area, text.clone())
            }
            Some(Dlg::Add {
                area,
                text,
                busy,
                proposal,
                ..
            }) => {
                *busy = true;
                *proposal = None;
                (Aside::Add, None, *area, text.clone())
            }
            Some(Dlg::Split { id, busy, proposal }) => {
                *busy = true;
                *proposal = None;
                (
                    Aside::Split,
                    Some(id.clone()),
                    0,
                    "Split this card.".to_string(),
                )
            }
            _ => return,
        };
        self.plan.gen += 1;
        let (gen, bus): (u64, Bus) = (self.plan.gen, self.bus.clone());
        std::thread::spawn(move || {
            let mut p = plan;
            let before = p.cost;
            let r = p
                .card_turn(&ws, kind, card.as_deref(), area, &said)
                .map(|x| (x, p.cost - before))
                .map_err(|e| format!("{e:#}"));
            bus.send(Msg::Plan(gen, PlanMsg::Card(r)));
        });
    }

    pub(crate) fn on_card_answer(&mut self, r: Result<(Proposal, f64), String>) {
        let r = match r {
            Ok((p, cost)) => {
                if let Some(pl) = self.plan.plan.as_mut() {
                    pl.cost += cost;
                }
                Ok(p)
            }
            Err(e) => Err(e),
        };
        match &mut self.plan.cards.dlg {
            Some(Dlg::Why { answer, busy, .. }) => {
                *answer = Some(r);
                *busy = false;
            }
            Some(Dlg::Add { proposal, busy, .. }) | Some(Dlg::Split { proposal, busy, .. }) => {
                *proposal = Some(r);
                *busy = false;
            }
            _ => {}
        }
    }

    fn cards_dialog(&mut self, ctx: &egui::Context) {
        let Some(dlg) = self.plan.cards.dlg.as_mut() else {
            return;
        };
        let mut close = false;
        let mut apply = false;
        let mut ask = false;
        let out = match dlg {
            Dlg::Edit {
                id,
                title,
                acceptance,
                spec,
            } => {
                let name = self
                    .plan
                    .plan
                    .as_ref()
                    .map_or("card", |p| card_title(p, id));
                dialog_with(
                    ctx,
                    "card_edit",
                    520.0,
                    &format!("Edit {name}"),
                    |ui, part| {
                        if part == Part::Body {
                            help(
                                ui,
                                "Change the card here. A card that is already built or failed keeps its status until it is moved or reopened.",
                            );
                            field(ui, "Title", title, "");
                            label_text(ui, "What a tester checks");
                            ui.add(
                                egui::TextEdit::multiline(acceptance)
                                    .desired_rows(3)
                                    .desired_width(f32::INFINITY)
                                    .font(theme::input()),
                            );
                            label_text(ui, "What it builds");
                            ui.add(
                                egui::TextEdit::multiline(spec)
                                    .desired_rows(3)
                                    .desired_width(f32::INFINITY)
                                    .font(theme::input()),
                            );
                        } else {
                            apply |= primary_button_enabled(
                                ui,
                                "Save changes",
                                !title.trim().is_empty(),
                            )
                            .clicked();
                            close |= button(ui, "Cancel").clicked();
                        }
                    },
                )
            }
            Dlg::Comment { label, text, .. } => {
                let label = label.clone();
                dialog_with(
                    ctx,
                    "card_comment",
                    480.0,
                    &format!("Comment on {label}"),
                    |ui, part| {
                        if part == Part::Body {
                            help(ui, "Say what you want changed or kept in mind. It waits and is read at the next natural break in the work; it never interrupts.");
                            let r = ui.add(
                                egui::TextEdit::multiline(text)
                                    .desired_rows(4)
                                    .desired_width(f32::INFINITY)
                                    .font(theme::input())
                                    .hint_text("Your comment"),
                            );
                            accessible_name(ui.ctx(), &r, "Your comment");
                            r.request_focus();
                        } else {
                            apply |= primary_button_enabled(
                                ui,
                                "Leave comment",
                                !text.trim().is_empty(),
                            )
                            .clicked();
                            close |= button(ui, "Cancel").clicked();
                        }
                    },
                )
            }
            Dlg::Reopen { id, text } => {
                let name = self
                    .plan
                    .plan
                    .as_ref()
                    .map_or("card", |p| card_title(p, id));
                dialog_with(
                    ctx,
                    "card_reopen",
                    480.0,
                    &format!("Reopen {name}"),
                    |ui, part| {
                        if part == Part::Body {
                            help(ui, "Say what is wrong. The card goes back to not started as a fix, and the fix gets its own check when it is built.");
                            let r = ui.add(
                                egui::TextEdit::multiline(text)
                                    .desired_rows(4)
                                    .desired_width(f32::INFINITY)
                                    .font(theme::input())
                                    .hint_text("What is wrong"),
                            );
                            accessible_name(ui.ctx(), &r, "What is wrong");
                            r.request_focus();
                        } else {
                            apply |= primary_button_enabled(
                                ui,
                                "Reopen as a fix",
                                !text.trim().is_empty(),
                            )
                            .clicked();
                            close |= button(ui, "Cancel").clicked();
                        }
                    },
                )
            }
            Dlg::Why {
                label,
                text,
                answer,
                busy,
                ..
            } => {
                let label = label.clone();
                let (b, has) = (*busy, answer.is_some());
                dialog_with(
                    ctx,
                    "card_why",
                    560.0,
                    &format!("Ask about {label}"),
                    |ui, part| {
                        if part == Part::Body {
                            help(ui, "A question only: nothing in the plan changes.");
                            let r = ui.add(
                                egui::TextEdit::multiline(text)
                                    .desired_rows(2)
                                    .desired_width(f32::INFINITY)
                                    .font(theme::input()),
                            );
                            accessible_name(ui.ctx(), &r, "Your question");
                            match answer {
                                Some(Ok(a)) => {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&a.text).text_style(theme::dense()),
                                        )
                                        .wrap(),
                                    );
                                }
                                Some(Err(e)) => error_text(ui, e),
                                None if b => {
                                    help(ui, "Waiting for the answer.");
                                }
                                None => {}
                            }
                        } else {
                            ask |= primary_button_enabled(
                                ui,
                                if has { "Ask again" } else { "Ask" },
                                !b && !text.trim().is_empty(),
                            )
                            .clicked();
                            close |= button(ui, "Close").clicked();
                        }
                    },
                )
            }
            Dlg::Add {
                label,
                text,
                proposal,
                busy,
                ..
            } => {
                let label = label.clone();
                let b = *busy;
                let can_add = matches!(proposal, Some(Ok(p)) if !p.cards.is_empty());
                dialog_with(
                    ctx,
                    "card_add",
                    560.0,
                    &format!("Add a card to {label}"),
                    |ui, part| {
                        if part == Part::Body {
                            help(ui, "Say what to add. Prism asks for the card, shows it, and adds it only when you agree.");
                            let r = ui.add(
                                egui::TextEdit::multiline(text)
                                    .desired_rows(3)
                                    .desired_width(f32::INFINITY)
                                    .font(theme::input())
                                    .hint_text("What should be added?"),
                            );
                            accessible_name(ui.ctx(), &r, "What should be added");
                            match proposal {
                                Some(Ok(p)) => {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&p.text).text_style(theme::dense()),
                                        )
                                        .wrap(),
                                    );
                                    for c in &p.cards {
                                        ui.label(
                                            RichText::new(format!("New card: {}", c.title))
                                                .text_style(theme::label()),
                                        );
                                        help(ui, &c.acceptance);
                                    }
                                }
                                Some(Err(e)) => error_text(ui, e),
                                None if b => {
                                    help(ui, "Waiting for the proposal.");
                                }
                                None => {}
                            }
                        } else {
                            apply |= primary_button_enabled(ui, "Add the card", can_add).clicked();
                            ask |= button_enabled(
                                ui,
                                if proposal.is_some() {
                                    "Propose again"
                                } else {
                                    "Propose a card"
                                },
                                !b && !text.trim().is_empty(),
                            )
                            .clicked();
                            close |= button(ui, "Cancel").clicked();
                        }
                    },
                )
            }
            Dlg::Split { id, proposal, busy } => {
                let name = self
                    .plan
                    .plan
                    .as_ref()
                    .map_or("card", |p| card_title(p, id));
                let b = *busy;
                let can = matches!(proposal, Some(Ok(p)) if p.cards.len() >= 2);
                dialog_with(
                    ctx,
                    "card_split",
                    560.0,
                    &format!("Split {name}"),
                    |ui, part| {
                        if part == Part::Body {
                            help(ui, "The card is too big to review in one go. Prism asks for smaller pieces and splits it only when you agree.");
                            match proposal {
                                Some(Ok(p)) => {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&p.text).text_style(theme::dense()),
                                        )
                                        .wrap(),
                                    );
                                    for c in &p.cards {
                                        ui.label(
                                            RichText::new(format!("Piece: {}", c.title))
                                                .text_style(theme::label()),
                                        );
                                        help(ui, &c.acceptance);
                                    }
                                }
                                Some(Err(e)) => error_text(ui, e),
                                None if b => {
                                    help(ui, "Waiting for the pieces.");
                                }
                                None => {}
                            }
                        } else {
                            apply |= primary_button_enabled(ui, "Split into these pieces", can)
                                .clicked();
                            close |= button(ui, "Cancel").clicked();
                        }
                    },
                )
            }
        };
        if out.closed && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close = true;
        }
        if ask {
            self.card_ask();
        }
        if apply {
            self.card_apply();
        } else if close {
            self.plan.cards.dlg = None;
        }
    }

    /// The dialog's Save, Leave comment, Reopen, Add or Split button.
    fn card_apply(&mut self) {
        let Some(ws) = self.ws().cloned() else { return };
        let _g = prism_core::build::lock();
        self.take_disk_plan();
        let Some(dlg) = self.plan.cards.dlg.take() else {
            return;
        };
        let Some(p) = self.plan.plan.as_mut() else {
            return;
        };
        let mut say = None;
        let mut start = false;
        match dlg {
            Dlg::Edit {
                id,
                title,
                acceptance,
                spec,
            } => match p.edit_card(&id, &title, &acceptance, &spec) {
                Ok(()) => say = Some(format!("{title} changed.")),
                Err(e) => say = Some(e.to_string()),
            },
            Dlg::Comment {
                target,
                label,
                text,
            } => {
                p.comment(&target, &text);
                say = Some(format!(
                    "Comment on {label} is waiting for a natural break in the work."
                ));
            }
            Dlg::Reopen { id, text } => {
                // A red card carries on like Retry; a done one waits for the next build.
                let was_red = p.card(&id).status == Status::NeedsAttention;
                let name = card_title(p, &id).to_owned();
                if p.reopen(&id, &text) {
                    start = was_red;
                    say = Some(if was_red {
                        format!("{name} is reopened as a fix and will be tried again.")
                    } else {
                        format!("{name} is reopened as a fix.")
                    });
                }
            }
            Dlg::Add {
                area,
                proposal: Some(Ok(pr)),
                ..
            } => {
                let ids = p.add_cards(area, pr.cards);
                say = Some(format!(
                    "Added {}.",
                    ids.iter()
                        .map(|id| card_title(p, id))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            Dlg::Split {
                id,
                proposal: Some(Ok(pr)),
                ..
            } => {
                let name = card_title(p, &id).to_owned();
                let ids = p.split(&id, pr.cards);
                say = Some(format!(
                    "{name} is now {}.",
                    ids.iter()
                        .map(|id| card_title(p, id))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            _ => {}
        }
        self.plan.cards.notice = say;
        self.card_save(&ws);
        drop(_g);
        if start {
            self.build_start();
        }
    }
}

/// Where a dragged card would land: the line's rectangle, the area, the card it goes before.
fn drop_place(slots: &[Slot], pos: Pos2) -> Option<(Rect, u32, Option<String>)> {
    let i = slots.iter().position(|s| s.rect.contains(pos))?;
    let s = &slots[i];
    if s.card.is_empty() {
        // On an area header: last in that area.
        let last = slots.iter().rposition(|o| o.area == s.area).unwrap_or(i);
        let r = slots[last].rect;
        return Some((
            Rect::from_min_max(Pos2::new(r.min.x, r.max.y), r.max),
            s.area,
            None,
        ));
    }
    if pos.y < s.rect.center().y {
        Some((
            Rect::from_min_max(s.rect.min, Pos2::new(s.rect.max.x, s.rect.min.y)),
            s.area,
            Some(s.card.clone()),
        ))
    } else {
        let next = slots[i + 1..]
            .iter()
            .find(|o| o.area == s.area && !o.card.is_empty());
        Some((
            Rect::from_min_max(Pos2::new(s.rect.min.x, s.rect.max.y), s.rect.max),
            s.area,
            next.map(|n| n.card.clone()),
        ))
    }
}

fn area_status(p: &prism_core::plan::Plan, a: &prism_core::cards::AreaView) -> Status {
    let live: Vec<Status> = a
        .cards
        .iter()
        .filter(|c| !p.card(c).dropped)
        .map(|c| p.card(c).status)
        .collect();
    if live.contains(&Status::NeedsAttention) {
        Status::NeedsAttention
    } else if live.contains(&Status::InProgress) {
        Status::InProgress
    } else if !live.is_empty() && live.iter().all(|s| *s == Status::Done) {
        Status::Done
    } else {
        Status::NotStarted
    }
}

/// A small rounded label ending at `right`; returns where the next one ends.
fn paint_chip(ui: &Ui, right: f32, y: f32, text: &str, c: &StatusColors) -> f32 {
    let g = ui.painter().layout_no_wrap(
        text.to_string(),
        egui::FontId::new(12.0, egui::FontFamily::Proportional),
        c.fg,
    );
    let r = Rect::from_center_size(
        Pos2::new(right - (g.size().x + 14.0) / 2.0, y),
        Vec2::new(g.size().x + 14.0, 20.0),
    );
    ui.painter().rect(
        r,
        255,
        c.bg,
        egui::Stroke::new(1.0, c.border),
        egui::StrokeKind::Inside,
    );
    ui.painter()
        .galley(Pos2::new(r.min.x + 7.0, y - g.size().y / 2.0), g, c.fg);
    let label = text.to_string();
    ui.interact(
        r,
        ui.id().with(("chip", text, r.min.x as i32, r.min.y as i32)),
        Sense::hover(),
    )
    .widget_info(move || egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label.clone()));
    r.min.x - 6.0
}

/// Six dots, two by three: the grip of a card that can be dragged.
fn paint_grip(ui: &Ui, rect: Rect, colour: egui::Color32) {
    let c = rect.center();
    for dx in [-3.0, 3.0] {
        for dy in [-5.0, 0.0, 5.0] {
            ui.painter()
                .circle_filled(c + Vec2::new(dx, dy), 1.5, colour);
        }
    }
}

fn card_title<'a>(p: &'a prism_core::plan::Plan, id: &str) -> &'a str {
    p.ticket(id).map_or("This card", |ticket| &ticket.title)
}

/// What a card holds, under its row.
fn card_details(ui: &mut Ui, t: &Tokens, p: &prism_core::plan::Plan, id: &str) {
    let Some(tk) = p.ticket(id) else { return };
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: 56,
            right: 8,
            top: 2,
            bottom: 4,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let line = |ui: &mut Ui, k: &str, v: &str| {
                if !v.trim().is_empty() {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("{k}: {v}"))
                                .text_style(theme::dense())
                                .color(t.text_secondary),
                        )
                        .wrap(),
                    );
                }
            };
            line(ui, "A tester", &tk.acceptance);
            line(ui, "Builds", &tk.spec);
            if tk.est_lines > 0 {
                line(ui, "Size", &format!("about {} changed lines", tk.est_lines));
            }
            let c = p.card(id);
            line(ui, "What was wrong", &c.fix_of);
            if c.status == Status::NeedsAttention {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("Needs you: {}", c.reason))
                            .text_style(theme::dense())
                            .color(t.needs_you.fg),
                    )
                    .wrap(),
                );
                expander(ui, t, id, "Show evidence", &c.detail);
            }
            if c.status == Status::Done {
                line(ui, "Evidence", &c.evidence);
                line(ui, "Commit", &c.commit);
                expander(ui, t, id, "Details", &c.detail);
            }
            for cm in p.comments.iter().filter(|c| c.target == id) {
                line(
                    ui,
                    if cm.rolled_in {
                        "Comment (read)"
                    } else {
                        "Comment (waiting)"
                    },
                    &cm.text,
                );
            }
        });
}

/// What lies behind a plain line (the agent's own words, the change's file list): shut until asked for.
fn expander(ui: &mut Ui, t: &Tokens, id: &str, title: &str, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    egui::CollapsingHeader::new(
        RichText::new(title)
            .text_style(theme::dense())
            .color(t.text_secondary),
    )
    .id_salt(("card_detail", id))
    .default_open(false)
    .show(ui, |ui| {
        ui.add(
            egui::Label::new(
                RichText::new(text.trim())
                    .text_style(theme::dense())
                    .color(t.text_secondary),
            )
            .wrap(),
        );
    });
}

/// A disabled menu item shows its reason under it.
fn item(ui: &mut Ui, icon: Icon, label: &str, enabled: bool, reason: &str) -> bool {
    let r = menu_item(ui, Some(icon), label, enabled);
    if !enabled && !reason.is_empty() {
        help(ui, reason);
    }
    enabled && r.clicked()
}

fn card_menu(
    ui: &mut Ui,
    p: &prism_core::plan::Plan,
    id: &str,
    area: u32,
    building: bool,
    acts: &mut Vec<Act>,
) {
    let Some(tk) = p.ticket(id) else { return };
    let c = p.card(id);
    let s = c.status;
    let not_started = s == Status::NotStarted;
    let running = s == Status::InProgress;
    let title = tk.title.clone();
    if item(ui, Icon::NoteAdd, "Comment", true, "") {
        acts.push(Act::Dialog(Dlg::Comment {
            target: id.to_string(),
            label: title.clone(),
            text: String::new(),
        }));
        ui.close();
    }
    if !running {
        if item(ui, Icon::Edit, "Edit", true, "") {
            acts.push(Act::Dialog(Dlg::Edit {
                id: id.to_string(),
                title: tk.title.clone(),
                acceptance: tk.acceptance.clone(),
                spec: tk.spec.clone(),
            }));
            ui.close();
        }
    } else {
        item(
            ui,
            Icon::Edit,
            "Edit",
            false,
            &prism_core::plan::Plan::running_message(),
        );
    }
    if s == Status::Done {
        if item(ui, Icon::Search, "Show evidence", true, "") {
            acts.push(Act::ToggleCard(id.to_string()));
            ui.close();
        }
        if item(ui, Icon::Retry, "Reopen", true, "") {
            acts.push(Act::Dialog(Dlg::Reopen {
                id: id.to_string(),
                text: String::new(),
            }));
            ui.close();
        }
        if item(
            ui,
            Icon::Block,
            if c.archived {
                "Bring back from the archive"
            } else {
                "Archive"
            },
            true,
            "",
        ) {
            acts.push(Act::Archive(id.to_string(), !c.archived));
            ui.close();
        }
    }
    if s == Status::InProgress && item(ui, Icon::Stop, "Stop", building, NO_STOP) {
        acts.push(Act::StopNow);
        ui.close();
    }
    if s == Status::NeedsAttention {
        if item(ui, Icon::Retry, "Retry", true, "") {
            acts.push(Act::Retry(id.to_string()));
            ui.close();
        }
        if item(ui, Icon::Edit, "Reopen with a note", true, "") {
            acts.push(Act::Dialog(Dlg::Reopen {
                id: id.to_string(),
                text: String::new(),
            }));
            ui.close();
        }
        if item(ui, Icon::Hourglass, "Hold", true, "") {
            acts.push(Act::Hold(id.to_string(), true));
            ui.close();
        }
        if item(ui, Icon::Stop, "Stop", true, "") {
            acts.push(Act::StopCard(id.to_string()));
            ui.close();
        }
    }
    if not_started {
        if item(
            ui,
            Icon::PlayArrow,
            "Do next",
            p.next_card != id && !c.dropped,
            "This card is already next.",
        ) {
            acts.push(Act::DoNext(id.to_string()));
            ui.close();
        }
        if item(
            ui,
            Icon::Hourglass,
            if c.held { "Take off hold" } else { "Hold" },
            !c.dropped,
            "",
        ) {
            acts.push(Act::Hold(id.to_string(), !c.held));
            ui.close();
        }
        if item(ui, Icon::Close, "Drop", !c.dropped, "Already dropped.") {
            acts.push(Act::Drop(id.to_string()));
            ui.close();
        }
        let big = tk.est_lines > SPLIT_OVER;
        if item(
            ui,
            Icon::Workflow,
            "Split",
            big,
            "Only a card over about 300 changed lines can be split.",
        ) {
            acts.push(Act::Dialog(Dlg::Split {
                id: id.to_string(),
                proposal: None,
                busy: false,
            }));
            ui.close();
        }
        if item(
            ui,
            Icon::Check,
            "Mark done (I did it myself)",
            !c.dropped,
            "",
        ) {
            acts.push(Act::MarkDone(id.to_string()));
            ui.close();
        }
    }
    if !running {
        if item(
            ui,
            Icon::ArrowUp,
            "Move up",
            p.can_move(id, -1),
            "It is first in its area.",
        ) {
            acts.push(Act::Move(id.to_string(), -1));
            ui.close();
        }
        if item(
            ui,
            Icon::ArrowDown,
            "Move down",
            p.can_move(id, 1),
            "It is last in its area.",
        ) {
            acts.push(Act::Move(id.to_string(), 1));
            ui.close();
        }
    } else {
        item(
            ui,
            Icon::ArrowUp,
            "Move up",
            false,
            &prism_core::plan::Plan::running_message(),
        );
        item(
            ui,
            Icon::ArrowDown,
            "Move down",
            false,
            &prism_core::plan::Plan::running_message(),
        );
    }
    if item(ui, Icon::Add, "Add card here", true, "") {
        acts.push(Act::Dialog(Dlg::Add {
            area,
            label: p
                .areas_with_cards(true)
                .into_iter()
                .find(|a| a.n == area)
                .map(|a| a.name)
                .unwrap_or_default(),
            text: String::new(),
            proposal: None,
            busy: false,
        }));
        ui.close();
    }
    if item(ui, Icon::Info, "Ask why", true, "") {
        acts.push(Act::Dialog(Dlg::Why {
            card: Some(id.to_string()),
            area,
            label: title,
            text: "Why is this card here?".into(),
            answer: None,
            busy: false,
        }));
        ui.close();
    }
}

#[cfg(test)]
mod tests {
    use super::should_follow;
    use std::time::Duration;

    #[test]
    fn the_list_follows_a_new_running_card_unless_the_person_just_scrolled() {
        let s = |n| Some(Duration::from_secs(n));
        assert!(should_follow("T03", None, None));
        assert!(should_follow("T03", Some("T02"), s(10)));
        assert!(!should_follow("T03", Some("T03"), None), "already there");
        assert!(
            !should_follow("T03", Some("T02"), s(2)),
            "the person scrolled just now"
        );
        assert!(should_follow("T03", Some("T02"), s(4)));
        // A card that turned red follows the same rule, under its own key.
        assert!(should_follow("red:T02", Some("T02"), s(10)));
        assert!(!should_follow("red:T02", Some("red:T02"), None));
        assert!(!should_follow("red:T02", Some("T02"), s(1)));
    }
}
