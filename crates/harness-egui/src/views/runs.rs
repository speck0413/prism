//! Runs: every model call the harness made for this folder, newest first, as a dense table
//! (13 px cells, 34 px rows, hairlines), with totals by model when model choices are shown.

use crate::app::{App, Problem};
use crate::fmt;
use crate::theme::{self, Tokens, Width};
use crate::widgets::*;
use egui::{Align, Layout, Pos2, Rect, RichText, Sense, Ui};
use harness_core::engine::DispatchRecord;
use harness_core::stats::{self, GroupBy, Row};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SortBy {
    #[default]
    When,
    Model,
    Duration,
    Cost,
}

#[derive(Default)]
pub struct RunsState {
    records: Vec<DispatchRecord>,
    by_model: Vec<Row>,
    total: Row,
    pub(crate) dirty: bool,
    loaded: bool,
    sort: SortBy,
    ascending: bool,
}

impl RunsState {
    fn sorted(&self) -> Vec<&DispatchRecord> {
        let mut v: Vec<&DispatchRecord> = self.records.iter().collect();
        match self.sort {
            SortBy::When => v.sort_by(|a, b| a.ts.cmp(&b.ts)),
            SortBy::Model => v.sort_by(|a, b| a.model.cmp(&b.model)),
            SortBy::Duration => v.sort_by_key(|r| r.duration_ms),
            SortBy::Cost => v.sort_by(|a, b| {
                a.cost_usd
                    .partial_cmp(&b.cost_usd)
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
        }
        if !self.ascending {
            v.reverse();
        }
        v
    }
}

/// `4:33 PM`-style time of a record: the time today, the date and time otherwise (UTC).
fn when(ts: &str, today: &str) -> String {
    let (date, time) = (ts.get(..10).unwrap_or(ts), ts.get(11..16).unwrap_or(""));
    if date.len() < 10 || time.is_empty() {
        return "—".to_string();
    }
    if date == today {
        return format!("Today {time}");
    }
    let month = date
        .get(5..7)
        .and_then(|m| m.parse::<usize>().ok())
        .and_then(|m| {
            [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ]
            .get(m.wrapping_sub(1))
            .copied()
        });
    let day = date.get(8..10).and_then(|d| d.parse::<u32>().ok());
    match (day, month) {
        (Some(d), Some(m)) => format!("{d} {m} {time}"),
        _ => "—".to_string(),
    }
}

impl App {
    /// Everything spent in this project, as the Runs list totals it.
    pub(crate) fn spent(&self) -> f64 {
        self.runs.total.cost_usd
    }

    /// Keep the runs fresh for the status bar and header even when Runs is not shown.
    pub(crate) fn ensure_runs(&mut self) {
        if (self.runs.dirty || !self.runs.loaded) && self.ws.as_ref().is_some_and(|w| w.initialised)
        {
            self.refresh_runs_quietly(false);
        }
    }

    fn refresh_runs(&mut self) {
        self.refresh_runs_quietly(true);
    }

    /// Read the runs. A read that fails while the file is being written keeps what was shown;
    /// only the Runs page complains.
    fn refresh_runs_quietly(&mut self, complain: bool) {
        let Some(api) = self.api() else { return };
        match api.runs(None) {
            Ok(records) => {
                let (rows, total) = stats::aggregate(&records, GroupBy::Model);
                self.runs.records = records;
                self.runs.by_model = rows;
                self.runs.total = total;
            }
            Err(e) if harness_core::api::is_link_down(&e) => {}
            Err(e) if complain => self.problem(Problem::new(
                "The list of runs couldn't be read.",
                format!("{e:#}"),
            )),
            Err(e) => self.log(format!("runs could not be read just now: {e:#}")),
        }
        self.runs.loaded = true;
        self.runs.dirty = false;
    }

    pub(crate) fn runs_view(&mut self, ui: &mut Ui, class: Width) {
        if self.runs.dirty || !self.runs.loaded {
            self.refresh_runs();
        }
        let t = *theme::current(ui.ctx());
        if self.runs.records.is_empty() {
            ui.add_space(ui.available_height() * 0.25);
            empty_state(
                ui,
                crate::icons::Icon::Runs,
                "Nothing has run yet",
                "Every call to Claude shows up here with what it cost.",
                None,
            );
            return;
        }
        let n = self.runs.records.len();
        ui.label(
            RichText::new(format!(
                "Total {} · {n} run{}",
                fmt::usd(self.runs.total.cost_usd),
                if n == 1 { "" } else { "s" }
            ))
            .size(12.0)
            .family(crate::fonts::semibold()),
        );
        ui.add_space(4.0);
        let today = harness_core::engine::now_iso()[..10].to_string();
        let titles: std::collections::HashMap<u32, String> = self
            .board
            .data()
            .map(|b| b.cards.iter().map(|c| (c.id, c.title.clone())).collect())
            .unwrap_or_default();
        let rows: Vec<DispatchRecord> = self.runs.sorted().into_iter().cloned().collect();
        let show_models = self.show_models;
        if class == Width::Phone {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for r in &rows {
                        card_frame(ui).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(step_of(r)).text_style(theme::label()));
                            ui.label(
                                RichText::new(format!(
                                    "{} · {} · {}",
                                    when(&r.ts, &today),
                                    fmt::duration_ms(r.duration_ms),
                                    fmt::usd(r.cost_usd)
                                ))
                                .size(12.0)
                                .color(t.text_secondary),
                            );
                        });
                        ui.add_space(4.0);
                    }
                });
            return;
        }
        // Columns: (name, width or 0 = the rest, sort key, right aligned)
        let mut cols: Vec<(&str, f32, Option<SortBy>, bool)> = vec![
            ("When", 92.0, Some(SortBy::When), false),
            ("Task", 0.0, None, false),
            ("Step", 130.0, None, false),
        ];
        if show_models {
            cols.push(("Model", 150.0, Some(SortBy::Model), false));
        }
        cols.push(("Took", 80.0, Some(SortBy::Duration), true));
        if show_models {
            // Token counts are machinery: only with model choices shown (HS-21).
            cols.push(("Tokens in / out", 130.0, None, true));
        }
        cols.push(("Cost", 80.0, Some(SortBy::Cost), true));
        let full = ui.available_width();
        let fixed: f32 = cols.iter().map(|c| c.1).sum();
        let rest = (full - fixed).max(140.0);
        let widths: Vec<f32> = cols
            .iter()
            .map(|c| if c.1 == 0.0 { rest } else { c.1 })
            .collect();
        let mut sort = None;
        // Header.
        let (hrect, _) = ui.allocate_exact_size(egui::vec2(full, 30.0), Sense::hover());
        let mut x = hrect.min.x;
        for ((name, _, by, right), w) in cols.iter().zip(&widths) {
            let cell = Rect::from_min_size(Pos2::new(x, hrect.min.y), egui::vec2(*w, 30.0))
                .shrink2(egui::vec2(10.0, 0.0));
            let sorted = by.is_some_and(|b| b == self.runs.sort);
            let text = RichText::new(*name)
                .size(12.0)
                .family(crate::fonts::semibold())
                .color(t.text_secondary);
            let layout = if *right {
                Layout::right_to_left(Align::Center)
            } else {
                Layout::left_to_right(Align::Center)
            };
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(cell).layout(layout));
            if by.is_some() {
                let r = child.add(egui::Label::new(text).sense(Sense::click()));
                if sorted {
                    crate::icons::icon_colored(
                        &mut child,
                        if self.runs.ascending {
                            crate::icons::Icon::ArrowUp
                        } else {
                            crate::icons::Icon::ArrowDown
                        },
                        12.0,
                        t.text_secondary,
                    );
                }
                let r = r.on_hover_text("Sort by this column");
                let nm = format!("Sort by {name}");
                r.widget_info(move || {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, nm.clone())
                });
                if r.clicked() {
                    sort = *by;
                }
            } else {
                child.label(text);
            }
            x += w;
        }
        ui.painter().hline(
            hrect.x_range(),
            hrect.max.y - 0.5,
            egui::Stroke::new(1.0, t.border_strong),
        );
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for r in &rows {
                    let (rect, resp) =
                        ui.allocate_exact_size(egui::vec2(full, 34.0), Sense::hover());
                    if resp.hovered() {
                        ui.painter().rect_filled(rect, 0, t.action_hover);
                    }
                    ui.painter().hline(
                        rect.x_range(),
                        rect.max.y - 0.5,
                        egui::Stroke::new(1.0, t.border_hairline),
                    );
                    let task = r
                        .task
                        .as_deref()
                        .and_then(|s| s.parse::<u32>().ok())
                        .map_or_else(
                            || "–".to_string(),
                            |id| match titles.get(&id) {
                                Some(title) => format!("#{id} {title}"),
                                None => format!("#{id}"),
                            },
                        );
                    let mut cells: Vec<String> = vec![when(&r.ts, &today), task, step_of(r)];
                    if show_models {
                        cells.push(r.model.clone());
                    }
                    cells.push(fmt::duration_ms(r.duration_ms));
                    if show_models {
                        cells.push(format!(
                            "{} / {}",
                            fmt::thousands(r.input_tokens),
                            fmt::thousands(r.output_tokens)
                        ));
                    }
                    cells.push(fmt::usd(r.cost_usd));
                    let mut x = rect.min.x;
                    for ((text, (_, _, _, right)), w) in cells.iter().zip(&cols).zip(&widths) {
                        let cell =
                            Rect::from_min_size(Pos2::new(x, rect.min.y), egui::vec2(*w, 34.0))
                                .shrink2(egui::vec2(10.0, 0.0));
                        let layout = if *right {
                            Layout::right_to_left(Align::Center)
                        } else {
                            Layout::left_to_right(Align::Center)
                        };
                        let mut child =
                            ui.new_child(egui::UiBuilder::new().max_rect(cell).layout(layout));
                        child.add(
                            egui::Label::new(RichText::new(text).text_style(theme::dense()))
                                .truncate(),
                        );
                        x += w;
                    }
                }
                if show_models && !self.runs.by_model.is_empty() {
                    ui.add_space(16.0);
                    ui.label(RichText::new("Totals by model").text_style(theme::label()));
                    ui.add_space(4.0);
                    totals_table(ui, &self.runs.by_model, &t, full);
                }
            });
        if let Some(by) = sort {
            if self.runs.sort == by {
                self.runs.ascending = !self.runs.ascending;
            } else {
                self.runs.sort = by;
                self.runs.ascending = false;
            }
        }
    }
}

fn step_of(r: &DispatchRecord) -> String {
    r.state
        .as_deref()
        .map(|s| harness_core::words::step(s).to_string())
        .or_else(|| {
            r.agent
                .as_deref()
                .map(|a| harness_core::words::actor(a).to_string())
        })
        .unwrap_or_else(|| "Chat".into())
}

fn totals_table(ui: &mut Ui, rows: &[Row], t: &Tokens, full: f32) {
    for r in rows {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(full, 34.0), Sense::hover());
        ui.painter().hline(
            rect.x_range(),
            rect.max.y - 0.5,
            egui::Stroke::new(1.0, t.border_hairline),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(egui::vec2(10.0, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        child.label(
            RichText::new(format!("Total for {}: {}", r.key, fmt::usd(r.cost_usd)))
                .text_style(theme::dense()),
        );
    }
}
