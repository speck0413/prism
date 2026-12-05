//! Runs: every model call the harness made for this folder, newest first, with totals by model.

use crate::app::{App, Problem};
use crate::fmt;
use crate::theme::{self, Width};
use crate::widgets::*;
use egui::{RichText, Ui};
use egui_extras::{Column, TableBuilder};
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

impl App {
    fn refresh_runs(&mut self) {
        let Some(ws) = self.ws().cloned() else { return };
        match stats::load(&ws, None) {
            Ok(records) => {
                let (rows, total) = stats::aggregate(&records, GroupBy::Model);
                self.runs.records = records;
                self.runs.by_model = rows;
                self.runs.total = total;
            }
            Err(e) => self.problem(Problem::new(
                "The list of runs couldn't be read.",
                format!("{e:#}"),
            )),
        }
        self.runs.loaded = true;
        self.runs.dirty = false;
    }

    pub(crate) fn runs_view(&mut self, ui: &mut Ui, class: Width) {
        if self.runs.dirty || !self.runs.loaded {
            self.refresh_runs();
        }
        let t = *theme::current(ui.ctx());
        heading(ui, "Dispatch runs");
        if self.runs.records.is_empty() {
            help(
                ui,
                "Nothing has run yet. Every call to Claude shows up here with what it cost.",
            );
            return;
        }
        ui.label(
            RichText::new(format!("Total cost {}", fmt::usd(self.runs.total.cost_usd)))
                .text_style(theme::h3()),
        );
        if self.show_models {
            ui.horizontal_wrapped(|ui| {
                for r in &self.runs.by_model {
                    chip(
                        ui,
                        &format!("Total for {}: {}", r.key, fmt::usd(r.cost_usd)),
                        &t.running,
                    );
                }
            });
        }
        ui.add_space(theme::S3);
        let rows: Vec<DispatchRecord> = self.runs.sorted().into_iter().cloned().collect();
        if class == Width::Phone {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for r in &rows {
                        card_frame(ui).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new(
                                    r.state.as_deref().or(r.agent.as_deref()).unwrap_or("chat"),
                                )
                                .text_style(theme::title())
                                .strong(),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{} · {} · {}",
                                    r.ts.get(..16).unwrap_or(&r.ts).replace('T', " "),
                                    fmt::duration_ms(r.duration_ms),
                                    fmt::usd(r.cost_usd)
                                ))
                                .text_style(theme::dense())
                                .color(t.text_secondary),
                            );
                        });
                        ui.add_space(theme::S1);
                    }
                });
            return;
        }
        let mut sort = None;
        let show_models = self.show_models;
        let mut table = TableBuilder::new(ui)
            .striped(true)
            .resizable(false)
            .column(Column::auto().at_least(130.0))
            .column(Column::auto().at_least(60.0))
            .column(Column::auto().at_least(110.0));
        if show_models {
            table = table.column(Column::remainder().at_least(160.0));
        }
        table
            .column(Column::auto().at_least(90.0))
            .column(Column::auto().at_least(120.0))
            .column(Column::auto().at_least(70.0))
            .header(28.0, |mut h| {
                let mut col = |h: &mut egui_extras::TableRow<'_, '_>,
                               name: &str,
                               by: Option<SortBy>,
                               state: &RunsState| {
                    h.col(|ui| match by {
                        Some(by) => {
                            let arrow = if state.sort == by {
                                if state.ascending {
                                    " ▲"
                                } else {
                                    " ▼"
                                }
                            } else {
                                ""
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(format!("{name}{arrow}"))
                                            .text_style(theme::label()),
                                    )
                                    .frame(false),
                                )
                                .on_hover_text("Sort by this column")
                                .clicked()
                            {
                                sort = Some(by);
                            }
                        }
                        None => {
                            ui.label(RichText::new(name).text_style(theme::label()));
                        }
                    });
                };
                col(&mut h, "When", Some(SortBy::When), &self.runs);
                col(&mut h, "Task", None, &self.runs);
                col(&mut h, "Step", None, &self.runs);
                if show_models {
                    col(&mut h, "Model", Some(SortBy::Model), &self.runs);
                }
                col(&mut h, "Took", Some(SortBy::Duration), &self.runs);
                col(&mut h, "Tokens in / out", None, &self.runs);
                col(&mut h, "Cost", Some(SortBy::Cost), &self.runs);
            })
            .body(|body| {
                body.rows(26.0, rows.len(), |mut row| {
                    let r = &rows[row.index()];
                    row.col(|ui| {
                        ui.label(r.ts.get(..16).unwrap_or(&r.ts).replace('T', " "));
                    });
                    row.col(|ui| {
                        ui.label(
                            r.task
                                .as_deref()
                                .map_or("–".to_string(), |t| format!("#{t}")),
                        );
                    });
                    row.col(|ui| {
                        ui.label(r.state.as_deref().or(r.agent.as_deref()).unwrap_or("chat"));
                    });
                    if show_models {
                        row.col(|ui| {
                            ui.add(egui::Label::new(&r.model).truncate());
                        });
                    }
                    row.col(|ui| {
                        ui.label(fmt::duration_ms(r.duration_ms));
                    });
                    row.col(|ui| {
                        ui.label(format!(
                            "{} / {}",
                            fmt::thousands(r.input_tokens),
                            fmt::thousands(r.output_tokens)
                        ));
                    });
                    row.col(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(fmt::usd(r.cost_usd))
                                    .text_style(egui::TextStyle::Monospace),
                            );
                        });
                    });
                });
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
