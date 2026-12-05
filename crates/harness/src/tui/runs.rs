//! The Runs view: the dispatch log as a table, newest first, with totals by model.

use super::app::App;
use super::theme::Tok;
use super::widgets::trunc;
use super::words::{plain_state, task_ref_text, thousands};
use crossterm::event::{KeyCode, KeyEvent};
use harness_core::engine::DispatchRecord;
use harness_core::stats::{self, GroupBy};
use harness_core::workspace::Workspace;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Row, Table};
use ratatui::Frame;

#[derive(Default)]
pub struct RunsState {
    records: Vec<DispatchRecord>,
    error: Option<String>,
    /// Rows scrolled down from the newest.
    scroll: usize,
}

impl RunsState {
    /// What the task runs cost in all: the number the status bar and the cards agree with.
    pub fn cost(&self) -> f64 {
        self.records.iter().map(|r| r.cost_usd).sum()
    }

    pub fn refresh(&mut self, ws: &Workspace) {
        match stats::load(ws, None) {
            Ok(r) => {
                self.records = r;
                self.error = None;
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }
}

/// The guard, compaction and error marks of a dispatch.
fn marks(r: &DispatchRecord) -> String {
    let mut m = Vec::new();
    if let Some(rule) = &r.guard_tripped {
        m.push(format!("guard:{rule}"));
    }
    if r.compactions > 0 {
        m.push(format!("compacted×{}", r.compactions));
    }
    if r.is_error {
        m.push("error".to_string());
    }
    m.join(" ")
}

impl App {
    pub(super) fn runs_key(&mut self, k: KeyEvent) {
        let r = &mut self.runs;
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => r.scroll = r.scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                r.scroll = (r.scroll + 1).min(r.records.len().saturating_sub(1))
            }
            KeyCode::PageUp => r.scroll = r.scroll.saturating_sub(10),
            KeyCode::PageDown => r.scroll = (r.scroll + 10).min(r.records.len().saturating_sub(1)),
            KeyCode::Home => r.scroll = 0,
            KeyCode::Char('d') => self.details = !self.details,
            KeyCode::Char('r') => r.refresh(&self.ws),
            _ => {}
        }
    }

    pub(super) fn draw_runs(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let show_models = self.rl.setup.config.show_models();
        let details = self.details;
        let r = &self.runs;
        if let Some(e) = &r.error {
            f.render_widget(
                Paragraph::new(format!(" {e}")).style(th.fg(Tok::Error)),
                area,
            );
            return;
        }
        let (rows, total) = stats::aggregate(&r.records, GroupBy::Model);
        let totals_h = if details {
            (if show_models { rows.len() as u16 } else { 0 }) + 3
        } else {
            0
        };
        let parts = Layout::vertical([
            Constraint::Min(4),
            Constraint::Length(totals_h.min(area.height / 2)),
        ])
        .split(area);

        // The plain columns; Agent, Model, Tokens and Marks only with Details.
        let mut heads = vec!["Time", "Task", "Step", "Took", "Cost"];
        let mut widths = vec![
            Constraint::Length(7),
            Constraint::Length(6),
            Constraint::Length(24),
            Constraint::Length(9),
            Constraint::Length(8),
        ];
        if details {
            heads.extend(["Agent", "Tokens in/out", "Marks"]);
            widths.extend([
                Constraint::Length(13),
                Constraint::Length(15),
                Constraint::Min(8),
            ]);
            if show_models {
                heads.insert(5, "Model");
                widths.insert(5, Constraint::Length(25));
            }
        }
        let header = Row::new(heads).style(th.dim());
        let body: Vec<Row> = r
            .records
            .iter()
            .rev()
            .skip(r.scroll)
            .map(|x| {
                let failed = x.is_error || x.guard_tripped.is_some();
                let style = if failed { th.fg(Tok::Error) } else { th.text() };
                let step = x.state.as_deref().map_or("-".into(), plain_state);
                let mut cells = vec![
                    super::words::clock_iso(&x.ts),
                    x.task.as_deref().map_or("-".into(), task_ref_text),
                    if failed {
                        format!("{step} · Failed")
                    } else {
                        step
                    },
                    super::words::took(x.duration_ms),
                    super::words::money(x.cost_usd),
                ];
                if details {
                    if show_models {
                        cells.push(trunc(&x.model, 24));
                    }
                    cells.push(
                        x.agent
                            .as_deref()
                            .map_or("-".into(), |a| harness_core::words::actor(a).to_string()),
                    );
                    cells.push(format!(
                        "{}/{}",
                        thousands(x.input_tokens + x.cache_read_tokens + x.cache_creation_tokens),
                        thousands(x.output_tokens)
                    ));
                    cells.push(marks(x));
                }
                Row::new(cells).style(style)
            })
            .collect();
        let head = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).split(parts[0]);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(format!(" Runs · {}", r.records.len()), th.bold(Tok::Text)),
                Span::styled("   ↑↓ scroll  d details", th.dim()),
            ])),
            head[0],
        );
        if r.records.is_empty() {
            f.render_widget(
                Paragraph::new(" Nothing has run yet.").style(th.dim()),
                head[1],
            );
        } else {
            f.render_widget(Table::new(body, widths).header(header), head[1]);
        }
        if !details {
            return;
        }

        let totals_title = if show_models {
            "Totals by model"
        } else {
            "Totals"
        };
        let mut lines = vec![
            Line::styled("─".repeat(area.width as usize), th.fg(Tok::Hairline)),
            Line::styled(
                format!(
                    " {:<26} {:>6} {:>10} {:>10} {:>10} {:>11}",
                    totals_title, "calls", "input", "output", "cost", "compactions"
                ),
                th.bold(Tok::Text),
            ),
        ];
        let shown: Vec<_> = if show_models {
            rows.iter().chain([&total]).collect()
        } else {
            vec![&total]
        };
        for row in shown {
            lines.push(Line::styled(
                format!(
                    " {:<26} {:>6} {:>10} {:>10} {:>10} {:>11}",
                    trunc(if show_models { &row.key } else { "All" }, 26),
                    row.calls,
                    thousands(row.input_tokens + row.cache_read_tokens + row.cache_creation_tokens),
                    thousands(row.output_tokens),
                    super::words::money(row.cost_usd),
                    row.compactions
                ),
                th.text(),
            ));
        }
        f.render_widget(Paragraph::new(lines), parts[1]);
    }
}
