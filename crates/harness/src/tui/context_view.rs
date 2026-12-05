//! The Context view: what fills the session's window (`breakdown.rs`, the numbers of
//! `harness context`).

use super::app::{App, Msg};
use crossterm::event::{KeyCode, KeyEvent};
use harness_core::breakdown::{Breakdown, Options};
use harness_core::setup::Setup;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

#[derive(Default)]
pub struct ContextState {
    req: u64,
    loading: bool,
    pub result: Option<Result<Box<Breakdown>, String>>,
    /// Something changed since the numbers were taken.
    pub stale: bool,
    open: [bool; 3],
    sel: usize,
}

impl ContextState {
    pub fn arrived(&mut self, id: u64, r: Result<Box<Breakdown>, String>) {
        if id == self.req {
            self.loading = false;
            self.result = Some(r);
        }
    }
}

fn pct(p: Option<f64>) -> String {
    p.map_or(String::new(), |p| format!("{p:.1}%"))
}

fn bar(p: f64, width: usize) -> String {
    let full = ((p / 100.0) * width as f64)
        .round()
        .clamp(0.0, width as f64) as usize;
    format!("[{}{}]", "█".repeat(full), "░".repeat(width - full))
}

impl App {
    /// Compute the breakdown in the background (it may run one cheap cached probe).
    pub(super) fn request_context(&mut self) {
        let c = &mut self.context;
        c.req += 1;
        c.loading = true;
        c.stale = false;
        let (id, tx, ws) = (c.req, self.tx.clone(), self.ws.clone());
        let session = self.chat_session_id();
        std::thread::spawn(move || {
            let r = (|| -> anyhow::Result<Box<Breakdown>> {
                let setup = Setup::load(&ws)?;
                let backend = setup.backend(None)?;
                Ok(Box::new(harness_core::context::breakdown(
                    &ws,
                    &setup,
                    backend.as_ref(),
                    &Options {
                        session,
                        probe: true,
                    },
                )?))
            })()
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::Context(id, r));
        });
    }

    pub(super) fn context_key(&mut self, k: KeyEvent) {
        let c = &mut self.context;
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => c.sel = c.sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => c.sel = (c.sel + 1).min(2),
            KeyCode::Enter | KeyCode::Char(' ') => c.open[c.sel] = !c.open[c.sel],
            KeyCode::Char('r') => self.request_context(),
            _ => {}
        }
    }

    pub(super) fn draw_context(&mut self, f: &mut Frame, area: Rect) {
        let c = &self.context;
        let dim = Style::default().fg(Color::DarkGray);
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let mut lines: Vec<Line> = Vec::new();
        match &c.result {
            None => lines.push(Line::from(" computing the context breakdown…")),
            Some(Err(e)) => {
                lines.push(Line::from(Span::styled(
                    format!(" {e}"),
                    Style::default().fg(Color::Red),
                )));
                lines.push(Line::from(Span::styled(" r tries again", dim)));
            }
            Some(Ok(b)) => {
                lines.push(Line::from(vec![
                    Span::styled(format!(" session {} on {}", b.session_id, b.model), bold),
                    Span::styled(
                        if c.loading {
                            "  (refreshing…)"
                        } else if c.stale {
                            "  (changed; r refreshes)"
                        } else {
                            ""
                        },
                        dim,
                    ),
                ]));
                let used = b.total.percent.unwrap_or(0.0);
                let color = if used >= 80.0 {
                    Color::Red
                } else if used >= 50.0 {
                    Color::Yellow
                } else {
                    Color::Green
                };
                lines.push(match b.limit {
                    Some(l) => Line::from(vec![
                        Span::raw(format!(
                            " {} / {l} tokens ({}) ",
                            b.total.tokens,
                            pct(b.total.percent)
                        )),
                        Span::styled(bar(used, 30), Style::default().fg(color)),
                        Span::styled(if b.total.exact { " exact" } else { " ≈" }, dim),
                    ]),
                    None => Line::from(format!(
                        " {} tokens (the catalogue has no limit for {})",
                        b.total.tokens, b.model
                    )),
                });
                let a = &b.auto_compact;
                let fires = match (a.trigger, a.buffer) {
                    (Some(t), Some(buf)) => format!("; fires near {t}, buffer ≈{buf}"),
                    (Some(t), None) => format!("; fires near {t}"),
                    _ => String::new(),
                };
                lines.push(Line::from(format!(
                    " Auto-compact: {} ({}){fires}",
                    a.setting, a.source
                )));
                lines.push(Line::from(match b.overhead.tokens {
                    Some(t) => format!(
                        " overhead: {t} tokens (system prompt, tools, MCP; {}{})",
                        if b.overhead.measured {
                            "measured"
                        } else {
                            "estimated"
                        },
                        if b.overhead.cached { ", cached" } else { "" }
                    ),
                    None => " overhead: not measured; the split below is estimated".to_string(),
                }));
                lines.push(Line::from(""));
                lines.push(Line::styled(
                    format!("   {:<24} {:>10} {:>7}", "category", "tokens", "of limit"),
                    bold,
                ));
                for cat in &b.categories {
                    let tokens = match (cat.tokens, cat.exact) {
                        (Some(t), true) => format!("{t}"),
                        (Some(t), false) => format!("≈{t}"),
                        (None, _) => "unknown".to_string(),
                    };
                    lines.push(Line::from(format!(
                        "   {:<24} {:>10} {:>7}",
                        cat.label,
                        tokens,
                        pct(cat.percent)
                    )));
                }
                lines.push(Line::from(""));
                lines.push(Line::from(match &b.last_compaction {
                    Some(l) => format!(
                        " last compaction: {} {} -> {} tokens ({})",
                        l.ts, l.pre_tokens, l.post_tokens, l.trigger
                    ),
                    None => " last compaction: none".to_string(),
                }));
                let sections: [(String, Vec<String>); 3] = [
                    (
                        format!("Loaded items ({})", b.loaded_context.len()),
                        b.loaded_context
                            .iter()
                            .map(|l| format!("{} {} bytes ≈{} tokens", l.item, l.bytes, l.tokens))
                            .collect(),
                    ),
                    (
                        format!("MCP servers ({})", b.mcp_servers.len()),
                        b.mcp_servers
                            .iter()
                            .map(|s| match (s.tools, s.tokens) {
                                (Some(n), Some(t)) => format!("{} {n} tools ≈{t} tokens", s.name),
                                _ => format!("{} tools unknown", s.name),
                            })
                            .collect(),
                    ),
                    (format!("Memory ({} lines)", b.memory_lines), Vec::new()),
                ];
                lines.push(Line::from(""));
                for (i, (title, items)) in sections.iter().enumerate() {
                    let mut style = Style::default();
                    if i == c.sel {
                        style = style.add_modifier(Modifier::REVERSED);
                    }
                    lines.push(Line::from(Span::styled(
                        format!(" [{}] {title}", if c.open[i] { "-" } else { "+" }),
                        style,
                    )));
                    if c.open[i] {
                        if items.is_empty() {
                            lines.push(Line::from(Span::styled("       none", dim)));
                        }
                        for it in items {
                            lines.push(Line::from(format!("       {it}")));
                        }
                    }
                }
                lines.push(Line::from(Span::styled(
                    " ↑↓ select  Enter expand/collapse  r refresh  (≈ marks an estimate)",
                    dim,
                )));
            }
        }
        f.render_widget(Paragraph::new(lines), area);
    }
}
