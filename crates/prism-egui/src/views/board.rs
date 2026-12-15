//! The Board: every card of the project's plans by stage (`prism_core::board`), the same columns
//! as the web app and `prism board`. All six columns side by side when the window is wide; on a
//! narrow window they scroll sideways. A card opens its details with Build, Move up/down and
//! Open in the plan.

use crate::app::{App, Main};
use crate::theme::{self, StatusColors, Tokens};
use crate::widgets::*;
use egui::{Color32, RichText, Stroke, Ui};
use prism_core::board::{self, Board, Column};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct BoardState {
    board: Option<Board>,
    read_at: Option<Instant>,
    /// (plan, card) open in the details.
    open: Option<(String, String)>,
    /// The group shown; none: every group.
    group: Option<String>,
    pub(crate) notice: Option<String>,
}

fn colours(t: &Tokens, c: Column) -> StatusColors {
    match c {
        Column::Building | Column::Checking => t.running,
        Column::NeedsYou => t.needs_you,
        Column::Done => t.ok,
        Column::Todo | Column::Planned => t.waiting,
    }
}

impl App {
    pub(crate) fn board_shown(&mut self) {
        self.board.read_at = None;
    }

    fn board_read(&mut self) {
        let fresh = self
            .board
            .read_at
            .is_some_and(|at| at.elapsed() < Duration::from_millis(1000));
        if fresh {
            return;
        }
        let Some(ws) = self.ws().cloned() else { return };
        let running = self.plan.cards.build.is_some();
        let cur = self.plan.plan.as_ref().map(|p| p.id.clone());
        self.board.board = Some(board::board(&ws, &|id| {
            running && cur.as_deref() == Some(id)
        }));
        self.board.read_at = Some(Instant::now());
    }

    pub(crate) fn board_view(&mut self, ui: &mut Ui) {
        self.board_read();
        // Cards move as a build runs: look again in a second.
        ui.ctx().request_repaint_after(Duration::from_millis(1000));
        let t = *theme::current(ui.ctx());
        let Some(b) = self.board.board.clone() else {
            return;
        };
        if b.groups.is_empty() {
            if let Some(ws) = self.ws().cloned() {
                help(ui, &board::text(&ws, &b));
            }
            if button(ui, "Plan it with me").clicked() {
                self.show_main(Main::Plan);
            }
            return;
        }
        if let Some(s) = &b.summary {
            card_frame(ui).show(ui, |ui| {
                ui.set_width(ui.available_width());
                label_text(ui, &prism_core::plan::shown(&s.title));
                if !s.about.is_empty() {
                    help(ui, &prism_core::plan::shown(&s.about));
                }
                let areas: Vec<String> =
                    s.areas.iter().map(|(n, k)| format!("{n} ({k})")).collect();
                help(
                    ui,
                    &format!("{} spec lines · {}", s.lines, areas.join(" · ")),
                );
            });
        }
        ui.add_space(6.0);
        if let Some(n) = &self.board.notice {
            help(ui, n);
        }
        self.commit_first_card(ui, &t, crate::views::commitfirst::Start::Build);
        // The groups: every plan, or one.
        if b.groups.len() > 1 {
            let mut opts = vec![("All".to_string(), "Group: all".to_string())];
            opts.extend(b.groups.iter().map(|g| {
                (
                    format!("{} {}/{}", g.label, g.done, g.total),
                    format!("Group: {}", g.label),
                )
            }));
            let sel = self
                .board
                .group
                .as_ref()
                .and_then(|p| b.groups.iter().position(|g| &g.plan == p))
                .map_or(0, |i| i + 1);
            if let Some(i) = segmented(ui, &opts, sel) {
                self.board.group = (i > 0).then(|| b.groups[i - 1].plan.clone());
            }
            ui.add_space(6.0);
        }
        let group = self.board.group.clone();
        let wide = ui.available_width() >= 900.0;
        let col_w = if wide {
            (ui.available_width() - 5.0 * 8.0) / 6.0
        } else {
            240.0
        };
        let mut clicked: Option<(String, String)> = None;
        egui::ScrollArea::horizontal()
            .id_salt("board_cols")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    for c in Column::ALL {
                        let cards: Vec<&board::Card> = b
                            .column(c)
                            .into_iter()
                            .filter(|k| group.as_ref().is_none_or(|g| &k.plan == g))
                            .collect();
                        ui.vertical(|ui| {
                            ui.set_width(col_w);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(c.label()).strong().size(13.0));
                                ui.label(
                                    RichText::new(cards.len().to_string())
                                        .size(12.0)
                                        .color(t.text_secondary),
                                );
                            });
                            egui::ScrollArea::vertical()
                                .id_salt(("board_col", c.key()))
                                .max_height(ui.available_height().max(200.0))
                                .show(ui, |ui| {
                                    ui.set_width(col_w);
                                    for k in cards {
                                        if self.board_card(ui, &t, c, k, col_w) {
                                            clicked = Some((k.plan.clone(), k.id.clone()));
                                        }
                                    }
                                });
                        });
                    }
                });
            });
        if let Some(k) = clicked {
            self.board.open = if self.board.open.as_ref() == Some(&k) {
                None
            } else {
                Some(k)
            };
        }
        self.board_details(ui, &b);
    }

    /// One card: a coloured left edge, its title, its area. True when clicked.
    fn board_card(&self, ui: &mut Ui, t: &Tokens, c: Column, k: &board::Card, w: f32) -> bool {
        let col = colours(t, c);
        let open = self.board.open.as_ref() == Some(&(k.plan.clone(), k.id.clone()));
        let r = egui::Frame::new()
            .fill(if open {
                t.accent_soft
            } else {
                t.surface_raised
            })
            .stroke(Stroke::new(1.0, t.border_hairline))
            .corner_radius(6)
            .inner_margin(egui::Margin {
                left: 10,
                right: 34,
                top: 6,
                bottom: 6,
            })
            .show(ui, |ui| {
                ui.set_width(w - 46.0);
                ui.label(RichText::new(&k.title).size(13.0).color(t.text_primary));
                let mut cap = k.area.clone();
                if k.held {
                    cap.push_str(" · On hold");
                }
                if k.next {
                    cap.push_str(" · Next");
                }
                if !cap.is_empty() {
                    ui.label(RichText::new(cap).size(12.0).color(t.text_secondary));
                }
                if c == Column::NeedsYou && !k.reason.is_empty() {
                    ui.label(RichText::new(&k.reason).size(12.0).color(col.fg));
                }
            });
        let rect = r.response.rect;
        ui.painter().rect_filled(
            egui::Rect::from_min_size(rect.min, egui::vec2(4.0, rect.height())),
            egui::CornerRadius::same(2),
            if col.solid == Color32::TRANSPARENT {
                t.border_control
            } else {
                col.solid
            },
        );
        ui.add_space(6.0);
        let resp = ui.interact(
            rect,
            ui.id().with(("board_card", &k.plan, &k.id)),
            egui::Sense::click(),
        );
        accessible_name(ui.ctx(), &resp, &format!("Card {}", k.title));
        let dots =
            egui::Rect::from_min_size(rect.right_top() - egui::vec2(28., 0.), egui::vec2(28., 28.));
        let more = ui.interact(dots, resp.id.with("more"), egui::Sense::click());
        crate::icons::paint(
            ui,
            crate::icons::Icon::MoreHoriz,
            egui::Rect::from_center_size(dots.center(), egui::Vec2::splat(16.)),
            t.text_secondary,
        );
        let more = named(more, &format!("More actions for {}", k.title));
        resp.clicked() || resp.secondary_clicked() || more.clicked()
    }

    /// The open card's details and actions.
    fn board_details(&mut self, ui: &mut Ui, b: &Board) {
        let Some((plan_id, id)) = self.board.open.clone() else {
            return;
        };
        let Some(ws) = self.ws().cloned() else { return };
        let Some(p) = prism_core::plan::Plan::load(&ws, &plan_id) else {
            return;
        };
        let Some(tk) = p.ticket(&id).cloned() else {
            return;
        };
        let card = p.card(&id);
        let group = b
            .groups
            .iter()
            .find(|g| g.plan == plan_id)
            .map(|g| g.label.clone())
            .unwrap_or_default();
        ui.add_space(8.0);
        section(ui, &tk.title, |ui| {
            help(ui, &format!("{group} · {}", card.status.label()));
            if !tk.acceptance.is_empty() {
                help(ui, &format!("A tester: {}", tk.acceptance));
            }
            if !tk.spec.is_empty() {
                help(ui, &format!("Builds: {}", tk.spec));
            }
            if !card.reason.is_empty() {
                error_text(ui, &format!("Needs you: {}", card.reason));
            }
            if !card.evidence.is_empty() {
                help(ui, &format!("Evidence: {}", card.evidence));
            }
            let running = card.status == prism_core::cards::Status::InProgress;
            let building = self.plan.cards.build.is_some();
            ui.horizontal(|ui| {
                if button_enabled(
                    ui,
                    "Build",
                    card.status != prism_core::cards::Status::Done && !building,
                )
                .clicked()
                {
                    self.board_build(&plan_id, &id, &tk.title);
                }
                if button_enabled(ui, "Move up", !running && p.can_move(&id, -1)).clicked() {
                    self.board_move(&plan_id, &id, -1);
                }
                if button_enabled(ui, "Move down", !running && p.can_move(&id, 1)).clicked() {
                    self.board_move(&plan_id, &id, 1);
                }
                if running {
                    help(ui, &prism_core::plan::Plan::running_message());
                }
                if quiet_button(ui, "Edit in the plan").clicked() {
                    self.plan.plan = Some(p.clone());
                    self.show_main(Main::Plan);
                }
            });
        });
    }

    fn board_move(&mut self, plan_id: &str, id: &str, step: i32) {
        let Some(ws) = self.ws().cloned() else { return };
        let r = prism_core::build::edit(&ws, plan_id, |p| p.move_card(id, step));
        self.board.notice = match r {
            Ok(true) => None,
            Ok(false) => Some("That card cannot move that way.".into()),
            Err(e) => Some(format!("{e:#}")),
        };
        self.board.read_at = None;
    }

    /// Build: this card next, and its plan's build starts.
    fn board_build(&mut self, plan_id: &str, id: &str, title: &str) {
        let Some(ws) = self.ws().cloned() else { return };
        if let Err(e) = prism_core::build::edit(&ws, plan_id, |p| p.do_next(id)) {
            self.board.notice = Some(format!("{e:#}"));
            return;
        }
        self.plan.plan = prism_core::plan::Plan::load(&ws, plan_id);
        self.build_start();
        self.board.notice = Some(format!("{title} is built next."));
        self.board.read_at = None;
    }
}
