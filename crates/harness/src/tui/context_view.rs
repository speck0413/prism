//! "Context use", a bottom-panel tab: what fills the session's window (`breakdown.rs`, the numbers
//! of `harness context`).

use super::app::{App, Msg};
use super::theme::Tok;
use super::widgets::{bar_spans, trunc};
use super::words::thousands;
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

fn bar_width(p: f64, width: usize) -> usize {
    ((p / 100.0) * width as f64)
        .round()
        .clamp(0.0, width as f64) as usize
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
                        profile: None,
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
            KeyCode::Char('d') => self.details = !self.details,
            KeyCode::Char(d @ '1'..='3') if self.details => {
                let i = d as usize - '1' as usize;
                c.open[i] = !c.open[i];
            }
            KeyCode::Char('r') => self.request_context(),
            _ => {}
        }
    }

    pub(super) fn draw_context(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let details = self.details;
        let show_models = self.rl.setup.config.show_models();
        let c = &mut self.context;
        let dim = th.dim();
        let bold = th.bold(Tok::Text);
        let text = th.text();
        let w = area.width as usize;
        let mut lines: Vec<Line> = Vec::new();
        match &c.result {
            None => lines.push(Line::styled(" Working out what fills the context…", dim)),
            Some(Err(e)) => {
                lines.push(Line::styled(trunc(&format!(" {e}"), w), th.fg(Tok::Error)));
                lines.push(Line::styled(" r tries again", dim));
            }
            Some(Ok(b)) => {
                let used = b.total.percent.unwrap_or(0.0);
                // Ok below 65, yellow from 65, red from 85 (PRISM's Context use).
                let tok = if used >= 85.0 {
                    Tok::Error
                } else if used >= 65.0 {
                    Tok::Running
                } else {
                    Tok::Ok
                };
                let note = if c.loading {
                    "  (refreshing…)"
                } else if c.stale {
                    "  (changed; r refreshes)"
                } else {
                    ""
                };
                // One summary line and the bar; everything else is Details.
                let mut head = vec![Span::styled(" Context  ", bold)];
                match b.limit {
                    Some(l) => {
                        head.push(Span::styled(
                            format!(
                                "{} of {} ({}) ",
                                thousands(b.total.tokens),
                                thousands(l),
                                pct(b.total.percent).replace(".0%", "%")
                            ),
                            text,
                        ));
                        head.extend(bar_spans(&th, bar_width(used, 30), 30, tok));
                    }
                    None => head.push(Span::styled(
                        format!("{} used", thousands(b.total.tokens)),
                        text,
                    )),
                }
                head.push(Span::styled(note, dim));
                lines.push(Line::from(head));
                if show_models || details {
                    lines.push(Line::styled(format!(" Model: {}", b.model), dim));
                }
                if !details {
                    lines.push(Line::styled(" d shows the details", dim));
                } else {
                    let a = &b.auto_compact;
                    let fires = match (a.trigger, a.buffer) {
                        (Some(t), Some(buf)) => {
                            format!("; fires near {}, buffer ≈{}", thousands(t), thousands(buf))
                        }
                        (Some(t), None) => format!("; fires near {}", thousands(t)),
                        _ => String::new(),
                    };
                    let mut push = |style, t: String| lines.push(Line::styled(trunc(&t, w), style));
                    push(
                        text,
                        format!(" Auto-compact: {} ({}){fires}", a.setting, a.source),
                    );
                    push(
                        text,
                        match b.overhead.tokens {
                            Some(t) => format!(
                                " Overhead: {} tokens (system prompt, tools, MCP; {}{})",
                                thousands(t),
                                if b.overhead.measured {
                                    "measured"
                                } else {
                                    "estimated"
                                },
                                if b.overhead.cached { ", cached" } else { "" }
                            ),
                            None => {
                                " Overhead: not measured; the split below is estimated".to_string()
                            }
                        },
                    );
                    push(
                        dim,
                        format!(" {:<24} {:>10} {:>7}", "Category", "tokens", "of limit"),
                    );
                    for cat in &b.categories {
                        let tokens = match (cat.tokens, cat.exact) {
                            (Some(t), true) => thousands(t),
                            (Some(t), false) => format!("≈{}", thousands(t)),
                            (None, _) => "unknown".to_string(),
                        };
                        push(
                            text,
                            format!(" {:<24} {:>10} {:>7}", cat.label, tokens, pct(cat.percent)),
                        );
                    }
                    push(
                        text,
                        match &b.last_compaction {
                            Some(l) => format!(
                                " Last compaction: {} {} -> {} tokens ({})",
                                l.ts,
                                thousands(l.pre_tokens),
                                thousands(l.post_tokens),
                                l.trigger
                            ),
                            None => " Last compaction: none".to_string(),
                        },
                    );
                    let sections: [(String, Vec<String>); 3] = [
                        (
                            format!("Loaded items ({})", b.loaded_context.len()),
                            b.loaded_context
                                .iter()
                                .map(|l| {
                                    format!(
                                        "{} {} bytes ≈{} tokens",
                                        l.item,
                                        thousands(l.bytes),
                                        thousands(l.tokens)
                                    )
                                })
                                .collect(),
                        ),
                        (
                            format!("MCP servers ({})", b.mcp_servers.len()),
                            b.mcp_servers
                                .iter()
                                .map(|s| match (s.tools, s.tokens) {
                                    (Some(n), Some(t)) => {
                                        format!("{} {n} tools ≈{} tokens", s.name, thousands(t))
                                    }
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
                                trunc(
                                    &format!(" [{}] {title}", if c.open[i] { "-" } else { "+" }),
                                    w.saturating_sub(2),
                                ),
                                text,
                            ),
                        ]));
                        if c.open[i] {
                            if items.is_empty() {
                                lines.push(Line::styled("       none", dim));
                            }
                            for it in items {
                                lines.push(Line::styled(trunc(&format!("       {it}"), w), text));
                            }
                        }
                    }
                    lines.push(Line::styled(
                        trunc(
                            " ↑↓ scroll  1 2 3 open a list  r refresh  d hide details  (≈ is an estimate)",
                            w,
                        ),
                        dim,
                    ));
                }
            }
        }
        let h = area.height as usize;
        c.scroll = c.scroll.min(lines.len().saturating_sub(h));
        let shown: Vec<Line> = lines.into_iter().skip(c.scroll).take(h).collect();
        f.render_widget(Paragraph::new(shown), area);
    }
}
