//! The Runs view: the dispatch log as a table, newest first, with totals by model.

use super::app::App;
use super::theme::Tok;
use super::widgets::trunc;
use super::widgets::Input;
use super::words::thousands;
use crossterm::event::{KeyCode, KeyEvent};
use harness_core::api;
use harness_core::engine::DispatchRecord;
use harness_core::runstate::Recommendation;
use harness_core::stats::{self, GroupBy};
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
    /// The run that stopped for the person, with its options (a folder on this machine only).
    pub(super) pending: Option<Recommendation>,
    checked: Option<std::time::Instant>,
    /// The option picked that needs a line, and that line.
    pub(super) picked: Option<String>,
    pub(super) input: Input,
    /// An answer is running in the background.
    pub(super) answering: bool,
}

impl RunsState {
    /// What the task runs cost in all: the number the status bar and the cards agree with.
    pub fn cost(&self) -> f64 {
        self.records.iter().map(|r| r.cost_usd).sum()
    }

    pub fn refresh(&mut self, api: &dyn api::Workspace) {
        match api.runs(None) {
            Ok(r) => {
                self.records = r;
                self.error = None;
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }
}

/// The key of a stopped run's option: f add a fact, u size up, s split, x stop (none of them a
/// key of the Runs table).
fn option_key(id: &str) -> char {
    match id {
        "add-fact" => 'f',
        "size-up" => 'u',
        "split" => 's',
        "stop" => 'x',
        _ => '?',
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
    /// Read the stopped run's options again (at most once a second while Runs is shown).
    pub(super) fn refresh_pending(&mut self, now: bool) {
        if self.api.is_remote() {
            self.runs.pending = None;
            return;
        }
        let due = self
            .runs
            .checked
            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(1));
        if now || due {
            self.runs.pending = harness_core::run::pending(&self.ws);
            self.runs.checked = Some(std::time::Instant::now());
        }
    }

    /// Answer the stopped run on a worker thread; the run goes on there.
    fn answer_run(&mut self, id: String, text: Option<String>) {
        self.runs.answering = true;
        self.runs.picked = None;
        self.runs.input.take();
        let (ws, tx) = (self.ws.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let r = harness_core::run::answer(&ws, &id, text.as_deref(), &mut |_| {})
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(super::app::Msg::RunAnswered(r));
        });
    }

    pub(super) fn on_run_answered(&mut self, r: Result<harness_core::run::Outcome, String>) {
        use harness_core::run::Outcome;
        self.runs.answering = false;
        self.runs.refresh(&*self.api);
        self.refresh_pending(true);
        self.dash
            .refresh(&self.registry, &*self.api, self.signed_in);
        match r {
            Ok(Outcome::Done) => self.set_flash("The run finished and its check passed", false),
            Ok(Outcome::Left) => self.set_flash("Stopped. Your files stay as they are", false),
            Ok(Outcome::NeedsYou { why }) => {
                self.set_flash(format!("The run needs you again: {why}"), true)
            }
            Ok(Outcome::Choose(_)) => self.set_flash("The run needs you again", true),
            Err(e) => self.set_flash(format!("The answer could not be used: {e}"), true),
        }
    }

    /// Keys of a stopped run: f, u, s, x pick an option, Enter the suggested one; an option that
    /// needs a line opens a field (Enter goes on, Esc cancels). False: not a key of the card.
    fn needs_you_key(&mut self, k: KeyEvent) -> bool {
        let Some(rec) = self.runs.pending.clone() else {
            return false;
        };
        if self.runs.answering {
            return false;
        }
        if let Some(id) = self.runs.picked.clone() {
            match k.code {
                KeyCode::Esc => {
                    self.runs.picked = None;
                    self.runs.input.take();
                }
                KeyCode::Enter => {
                    let text = self.runs.input.text.trim().to_string();
                    if !text.is_empty() {
                        self.answer_run(id, Some(text));
                    }
                }
                _ => {
                    self.runs.input.edit(k);
                }
            }
            return true;
        }
        let id = match k.code {
            KeyCode::Enter => Some(rec.default.clone()),
            KeyCode::Char(c) if k.modifiers.is_empty() => rec
                .options
                .iter()
                .find(|o| option_key(&o.id) == c)
                .map(|o| o.id.clone()),
            _ => None,
        };
        let Some(id) = id else { return false };
        if rec.options.iter().any(|o| o.id == id && o.needs_text) {
            self.runs.picked = Some(id);
        } else {
            self.answer_run(id, None);
        }
        true
    }

    /// The red card of a stopped run: what happened and the options, lettered.
    fn needs_you_lines(&self, width: u16) -> Vec<Line<'static>> {
        let th = self.theme;
        let Some(rec) = &self.runs.pending else {
            return Vec::new();
        };
        let w = width.saturating_sub(4) as usize;
        let mut out = vec![Line::from(vec![
            Span::styled("▌", th.fg(Tok::Error)),
            Span::styled(" ● Needs you ", th.bold(Tok::Error)),
            Span::styled("A run stopped and waits for your choice", th.text()),
        ])];
        let edge = |text: String, style| {
            Line::from(vec![
                Span::styled("▌", th.fg(Tok::Error)),
                Span::styled(format!(" {}", trunc(&text, w)), style),
            ])
        };
        out.push(edge(rec.why.clone(), th.text()));
        if !rec.tried.is_empty() {
            out.push(edge(format!("The agent said: {}", rec.tried), th.dim()));
        }
        if self.runs.answering {
            out.push(edge("Working on your answer…".into(), th.fg(Tok::Running)));
        } else if let Some(id) = &self.runs.picked {
            let ask = if id == "split" {
                "The smaller first step"
            } else {
                "The fact the agent was missing"
            };
            out.push(edge(
                format!("{ask}: {}▏  Enter go on · Esc cancel", self.runs.input.text),
                th.text(),
            ));
        } else {
            for o in &rec.options {
                let letter = option_key(&o.id);
                let star = if o.id == rec.default { " (Enter)" } else { "" };
                out.push(edge(format!("{letter}  {}{star}", o.title), th.text()));
            }
        }
        out.push(Line::raw(""));
        out
    }

    pub(super) fn runs_key(&mut self, k: KeyEvent) {
        if self.needs_you_key(k) {
            return;
        }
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
            KeyCode::Char('r') => r.refresh(&*self.api),
            _ => {}
        }
    }

    pub(super) fn draw_runs(&mut self, f: &mut Frame, area: Rect) {
        self.refresh_pending(false);
        let card = self.needs_you_lines(area.width);
        let area = if card.is_empty() {
            area
        } else {
            let split = Layout::vertical([
                Constraint::Length((card.len() as u16).min(area.height / 2)),
                Constraint::Min(1),
            ])
            .split(area);
            f.render_widget(Paragraph::new(card), split[0]);
            split[1]
        };
        let th = self.theme;
        let show_models = self.show_models();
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
        let mut heads = vec!["Time", "Result", "Took", "Cost"];
        let mut widths = vec![
            Constraint::Length(7),
            Constraint::Length(10),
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
                heads.insert(4, "Model");
                widths.insert(4, Constraint::Length(25));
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
                let mut cells = vec![
                    super::words::clock_iso(&x.ts),
                    if failed { "Failed" } else { "Done" }.to_string(),
                    super::words::took(x.duration_ms),
                    super::words::money(x.cost_usd),
                ];
                if details {
                    if show_models {
                        cells.push(trunc(&x.model, 24));
                    }
                    cells.push(x.agent.as_deref().unwrap_or("-").to_string());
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
