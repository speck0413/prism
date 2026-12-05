//! The Runs view: the dispatch log as a table, newest first, with totals by model.

use super::app::App;
use super::theme::Tok;
use super::widgets::trunc;
use super::words::{plain_state, task_ref_text};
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
            KeyCode::Char('r') => r.refresh(&self.ws),
            _ => {}
        }
    }

    pub(super) fn draw_runs(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let show_models = self.rl.setup.config.show_models();
        let r = &self.runs;
        if let Some(e) = &r.error {
            f.render_widget(
                Paragraph::new(format!(" error: {e}")).style(th.fg(Tok::Error)),
                area,
            );
            return;
        }
        let (rows, total) = stats::aggregate(&r.records, GroupBy::Model);
        let totals_h = if show_models { rows.len() as u16 } else { 0 } + 3;
        let parts = Layout::vertical([
            Constraint::Min(4),
            Constraint::Length(totals_h.min(area.height / 2)),
        ])
        .split(area);

        let mut widths = vec![
            Constraint::Length(9),
            Constraint::Length(6),
            Constraint::Length(15),
            Constraint::Length(16),
            Constraint::Length(25),
            Constraint::Length(14),
            Constraint::Length(9),
            Constraint::Min(8),
        ];
        let header = Row::new(
            [
                "Time",
                "Task",
                "Step",
                "Agent",
                "Model",
                "Tokens in/out",
                "Cost",
                "Marks",
            ]
            .into_iter()
            .enumerate()
            .filter(|(i, _)| show_models || *i != 4)
            .map(|(_, h)| h),
        )
        .style(th.dim());
        let body: Vec<Row> = r
            .records
            .iter()
            .rev()
            .skip(r.scroll)
            .map(|x| {
                let time =
                    x.ts.split('T')
                        .nth(1)
                        .map_or(x.ts.as_str(), |t| t.get(..8).unwrap_or(t));
                let style = if x.is_error || x.guard_tripped.is_some() {
                    th.fg(Tok::Error)
                } else {
                    th.text()
                };
                let mut cells = vec![
                    time.to_string(),
                    x.task.as_deref().map_or("-".into(), task_ref_text),
                    x.state.as_deref().map_or("-".into(), plain_state),
                    x.agent.clone().unwrap_or_else(|| "-".into()),
                    trunc(&x.model, 24),
                    format!(
                        "{}/{}",
                        x.input_tokens + x.cache_read_tokens + x.cache_creation_tokens,
                        x.output_tokens
                    ),
                    format!("${:.4}", x.cost_usd),
                    marks(x),
                ];
                if !show_models {
                    cells.remove(4);
                }
                Row::new(cells).style(style)
            })
            .collect();
        if !show_models {
            widths.remove(4);
        }
        let head = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).split(parts[0]);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!(" Dispatches · {}", r.records.len()),
                    th.bold(Tok::Text),
                ),
                Span::styled("   ↑↓ scroll  r reload", th.dim()),
            ])),
            head[0],
        );
        let table = Table::new(body, widths).header(header);
        f.render_widget(table, head[1]);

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
                    trunc(if show_models { &row.key } else { "all" }, 26),
                    row.calls,
                    row.input_tokens + row.cache_read_tokens + row.cache_creation_tokens,
                    row.output_tokens,
                    format!("${:.4}", row.cost_usd),
                    row.compactions
                ),
                th.text(),
            ));
        }
        f.render_widget(Paragraph::new(lines), parts[1]);
    }
}
