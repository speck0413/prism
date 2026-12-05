//! "Context use", a bottom-panel tab: what fills the session's window (`breakdown.rs`, the numbers
//! of `harness context`).

use super::app::{App, Msg};
use super::theme::Tok;
use crossterm::event::{KeyCode, KeyEvent};
use harness_core::breakdown::{Breakdown, Options};
use harness_core::setup::Setup;
use ratatui::layout::Rect;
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
    scroll: usize,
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
    format!("{}{}", "▮".repeat(full), "▯".repeat(width - full))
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
            KeyCode::Up | KeyCode::Char('k') => c.scroll = c.scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => c.scroll += 1,
            KeyCode::PageUp => c.scroll = c.scroll.saturating_sub(5),
            KeyCode::PageDown => c.scroll += 5,
            KeyCode::Char(d @ '1'..='3') => {
                let i = d as usize - '1' as usize;
                c.open[i] = !c.open[i];
            }
            KeyCode::Char('r') => self.request_context(),
            _ => {}
        }
    }

    pub(super) fn draw_context(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let c = &mut self.context;
        let dim = th.dim();
        let bold = th.bold(Tok::Text);
        let text = th.text();
        let mut lines: Vec<Line> = Vec::new();
        match &c.result {
            None => lines.push(Line::styled(" computing the context breakdown…", dim)),
            Some(Err(e)) => {
                lines.push(Line::styled(format!(" {e}"), th.fg(Tok::Error)));
                lines.push(Line::styled(" r tries again", dim));
            }
            Some(Ok(b)) => {
                let used = b.total.percent.unwrap_or(0.0);
                // Ok below 65, needs-you from 65, error from 85 (PRISM's Context use).
                let tok = if used >= 85.0 {
                    Tok::Error
                } else if used >= 65.0 {
                    Tok::NeedsYou
                } else {
                    Tok::Ok
                };
                lines.push(Line::from(vec![
                    Span::styled(format!(" Session on {}", b.model), bold),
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
                lines.push(match b.limit {
                    Some(l) => Line::from(vec![
                        Span::styled(
                            format!(
                                " {} / {l} tokens ({}) ",
                                b.total.tokens,
                                pct(b.total.percent)
                            ),
                            text,
                        ),
                        Span::styled(bar(used, 30), th.fg(tok)),
                        Span::styled(if b.total.exact { " exact" } else { " ≈" }, dim),
                    ]),
                    None => Line::styled(
                        format!(
                            " {} tokens (the catalogue has no limit for {})",
                            b.total.tokens, b.model
                        ),
                        text,
                    ),
                });
                let a = &b.auto_compact;
                let fires = match (a.trigger, a.buffer) {
                    (Some(t), Some(buf)) => format!("; fires near {t}, buffer ≈{buf}"),
                    (Some(t), None) => format!("; fires near {t}"),
                    _ => String::new(),
                };
                lines.push(Line::styled(
                    format!(" Auto-compact: {} ({}){fires}", a.setting, a.source),
                    text,
                ));
                lines.push(Line::styled(
                    match b.overhead.tokens {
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
                    },
                    text,
                ));
                lines.push(Line::styled(
                    format!(" {:<24} {:>10} {:>7}", "Category", "tokens", "of limit"),
                    dim,
                ));
                for cat in &b.categories {
                    let tokens = match (cat.tokens, cat.exact) {
                        (Some(t), true) => format!("{t}"),
                        (Some(t), false) => format!("≈{t}"),
                        (None, _) => "unknown".to_string(),
                    };
                    lines.push(Line::styled(
                        format!(" {:<24} {:>10} {:>7}", cat.label, tokens, pct(cat.percent)),
                        text,
                    ));
                }
                lines.push(Line::styled(
                    match &b.last_compaction {
                        Some(l) => format!(
                            " last compaction: {} {} -> {} tokens ({})",
                            l.ts, l.pre_tokens, l.post_tokens, l.trigger
                        ),
                        None => " last compaction: none".to_string(),
                    },
                    text,
                ));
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
                for (i, (title, items)) in sections.iter().enumerate() {
                    lines.push(Line::from(vec![
                        Span::styled(format!(" {}", i + 1), th.fg(Tok::Accent)),
                        Span::styled(
                            format!(" [{}] {title}", if c.open[i] { "-" } else { "+" }),
                            text,
                        ),
                    ]));
                    if c.open[i] {
                        if items.is_empty() {
                            lines.push(Line::styled("       none", dim));
                        }
                        for it in items {
                            lines.push(Line::styled(format!("       {it}"), text));
                        }
                    }
                }
                lines.push(Line::styled(
                    " ↑↓ scroll  1 2 3 expand a list  r refresh  (≈ marks an estimate)",
                    dim,
                ));
            }
        }
        let h = area.height as usize;
        c.scroll = c.scroll.min(lines.len().saturating_sub(h));
        let shown: Vec<Line> = lines.into_iter().skip(c.scroll).take(h).collect();
        f.render_widget(Paragraph::new(shown), area);
    }
}
