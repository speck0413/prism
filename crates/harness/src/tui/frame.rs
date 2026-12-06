//! The PRISM-like frame, adapted to a terminal: a tab row with a ribbon-like set of tabs and the
//! Ctrl+K search, a command row, the main tabs, a status header while something needs a look, the
//! sidebar, the main view, a bottom panel (Context use, Logs, History) and a status bar.
//!
//! No box is drawn around columns or lists: dense rows, one-cell separators and bars of the
//! surface-paper colour do the framing.

use super::app::{App, Cmd, Hit, Panel, Ribbon, View};
use super::board::card_look;
use super::chat::Entry;
use super::commands::CMDS;
use super::theme::{Look, Tok};
use super::widgets::{bar_spans, centered, pad, trunc};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

const SIDEBAR_W: u16 = 26;
const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

fn width_of(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.content.chars().count()).sum()
}

impl App {
    pub fn draw(&mut self, f: &mut Frame) {
        self.frame_no = self.frame_no.wrapping_add(1);
        self.hits.clear();
        let th = self.theme;
        let area = f.area();
        let header = self.status_header();
        let panel_h = if self.panel_open && area.height >= 24 {
            (area.height * 2 / 5).clamp(8, 18)
        } else {
            0
        };
        let rows = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(u16::from(header.is_some())),
            Constraint::Min(3),
            Constraint::Length(panel_h),
            Constraint::Length(1),
        ])
        .split(area);
        self.draw_tabbar(f, rows[0]);
        self.draw_ribbon(f, rows[1]);
        self.draw_main_tabs(f, rows[2]);
        if let Some(spans) = header {
            f.render_widget(
                Paragraph::new(Line::from(spans)).style(th.on(Tok::Text, Tok::Paper)),
                rows[3],
            );
        }
        let body = rows[4];
        let main = if self.sidebar && area.width >= 90 && body.height >= 4 {
            let cols = Layout::horizontal([
                Constraint::Length(SIDEBAR_W),
                Constraint::Length(1),
                Constraint::Min(20),
            ])
            .split(body);
            self.draw_sidebar(f, cols[0]);
            for y in 0..cols[1].height {
                f.render_widget(
                    Paragraph::new("│").style(th.fg(Tok::Hairline)),
                    Rect::new(cols[1].x, cols[1].y + y, 1, 1),
                );
            }
            cols[2]
        } else {
            body
        };
        match self.view {
            View::Dashboard => self.draw_dashboard(f, main),
            View::Chat => self.draw_chat(f, main),
            View::Board => self.draw_board(f, main),
            View::Runs => self.draw_runs(f, main),
            View::Settings => self.draw_setup(f, main),
        }
        if panel_h > 0 {
            self.draw_panel(f, rows[5]);
        }
        self.draw_status(f, rows[6]);
        if self.palette.is_some() {
            self.draw_palette(f, area);
        }
        if self.connect.is_some() {
            self.draw_connect(f, area);
        }
    }

    // ------------------------------------------------------------ top rows

    fn draw_tabbar(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let bar = th.on(Tok::Secondary, Tok::Paper);
        let name = self.api.title();
        let mut spans = vec![
            Span::styled(" H ", th.primary_chip()),
            Span::styled(
                format!(" {} ", trunc(&name, 24)),
                th.bold(Tok::Text).bg(th.c(Tok::Paper)),
            ),
            Span::styled("  ", bar),
        ];
        let mut x = area.x + width_of(&spans) as u16;
        for r in Ribbon::ALL {
            let label = format!(" {} ", r.title());
            let w = label.chars().count() as u16;
            let style = if r == self.ribbon {
                th.bold(Tok::Text).bg(Color::Reset)
            } else {
                bar
            };
            spans.push(Span::styled(label, style));
            self.hits.push((Rect::new(x, area.y, w, 1), Hit::Ribbon(r)));
            x += w;
        }
        let needs = self.needs_you();
        let mut right = vec![Span::styled("Ctrl+K search", bar)];
        if needs > 0 {
            right.push(Span::styled("  ", bar));
            right.push(Span::styled(
                format!("● {needs}"),
                th.bold(Tok::Error).bg(th.c(Tok::Paper)),
            ));
        }
        right.push(Span::styled(" ", bar));
        let gap = (area.width as usize).saturating_sub(width_of(&spans) + width_of(&right));
        spans.push(Span::styled(" ".repeat(gap), bar));
        spans.extend(right);
        f.render_widget(Paragraph::new(Line::from(spans)).style(bar), area);
    }

    fn draw_ribbon(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let mut spans: Vec<Span> = vec![Span::raw(" ")];
        let mut x = area.x + 1;
        let mut last_group: Option<u8> = None;
        let mut cut = false;
        // Room for "… More (Ctrl+K)" is kept free, so the cut text always fits.
        let limit = area.width.saturating_sub(20);
        for d in CMDS.iter().filter(|d| d.ribbon == self.ribbon) {
            if !self.cmd_available(d.cmd) {
                continue;
            }
            let pressed = matches!(d.cmd, Cmd::Go(v) if v == self.view)
                || matches!(d.cmd, Cmd::ShowPanel(p) if self.panel_open && p == self.panel);
            let key_w = if d.key.is_empty() {
                0
            } else {
                d.key.chars().count() + 1
            };
            let w = (key_w + d.label.chars().count()) as u16;
            let sep = match last_group {
                Some(g) if g != d.group => 3,
                Some(_) => 2,
                None => 0,
            };
            if x + sep + w > area.x + limit {
                cut = true;
                break;
            }
            if let Some(g) = last_group {
                if g != d.group {
                    spans.push(Span::styled(" │ ", th.fg(Tok::Hairline)));
                } else {
                    spans.push(Span::raw("  "));
                }
            }
            x += sep;
            // A task action that does not apply to the selected task is dim.
            let off = match d.cmd {
                Cmd::Task(act) => !self.act_enabled(act),
                // "Make this a task" needs a chat answer to work from.
                Cmd::MakeTask => !self.chat.has_reply(),
                _ => false,
            };
            let bg = |s: Style| {
                if pressed {
                    s.bg(th.c(Tok::Selected))
                } else {
                    s
                }
            };
            if !d.key.is_empty() {
                spans.push(Span::styled(format!("{} ", d.key), bg(th.fg(Tok::Accent))));
            }
            spans.push(Span::styled(
                d.label,
                bg(if off { th.dim() } else { th.text() }),
            ));
            self.hits
                .push((Rect::new(x, area.y, w, 1), Hit::Cmd(d.cmd)));
            x += w;
            last_group = Some(d.group);
        }
        if cut {
            spans.push(Span::styled("  … More (Ctrl+K)", th.dim()));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn draw_main_tabs(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let mut spans: Vec<Span> = vec![Span::raw(" ")];
        let mut x = area.x + 1;
        let tabs = View::ALL
            .iter()
            .filter(|v| **v != View::Settings || self.view == View::Settings);
        for (i, v) in tabs.enumerate() {
            if i > 0 {
                spans.push(Span::styled(" │ ", th.fg(Tok::Hairline)));
                x += 3;
            }
            let label = v.title();
            let style = if *v == self.view {
                th.bold(Tok::Accent).add_modifier(Modifier::UNDERLINED)
            } else {
                th.dim()
            };
            spans.push(Span::styled(label, style));
            let w = label.chars().count() as u16;
            self.hits.push((Rect::new(x, area.y, w, 1), Hit::View(*v)));
            x += w;
        }
        let hint = "F1-F5 switch · F12 panel · Ctrl+Q quits";
        let gap = (area.width as usize).saturating_sub(width_of(&spans) + hint.chars().count() + 1);
        spans.push(Span::raw(" ".repeat(gap)));
        spans.push(Span::styled(hint, th.dim()));
        f.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    /// How many things wait for the person: tasks to decide and a missing sign-in.
    pub(super) fn needs_you(&self) -> usize {
        self.waiting_count() + usize::from(self.signed_in == Some(false))
    }

    /// The one line under the tabs while something is working or needs a look. A short message
    /// ("Feedback saved.") goes to the status bar instead, so nothing jumps.
    fn status_header(&self) -> Option<Vec<Span<'static>>> {
        let th = self.theme;
        if self.chat.confirm_interrupt && self.view == View::Chat {
            return Some(vec![Span::styled(
                " Stop Claude? It stops now; changes made so far stay. (y = stop, n = keep going)",
                th.bold(Tok::Error).bg(th.c(Tok::Paper)),
            )]);
        }
        let on = |s: Style| s.bg(th.c(Tok::Paper));
        let (done, total) = self.board.progress();
        let mut spans: Vec<Span> = Vec::new();
        if self.signed_in == Some(false) {
            spans.push(Span::styled(" ! Not signed in ", th.chip()));
            spans.push(Span::styled(
                " Claude needs you to sign in. Press Ctrl+S.",
                on(th.text()),
            ));
        } else if self.chat.busy() {
            let glyph = SPIN[self.frame_no % SPIN.len()];
            spans.push(Span::styled(
                format!(" {glyph} Working "),
                on(th.bold(Look::Running.tok())),
            ));
            spans.push(Span::styled(
                format!(" {}", super::words::money(self.spent())),
                on(th.dim()),
            ));
            spans.push(Span::styled("  Ctrl+C stops it", on(th.dim())));
        } else if self.waiting_count() > 0 {
            let n = self.waiting_count();
            spans.push(Span::styled(" ! Approval ", th.chip()));
            spans.push(Span::styled(
                format!(
                    " {n} task{} waiting for your approval. Press F9 to review.",
                    if n == 1 { " is" } else { "s are" }
                ),
                on(th.text()),
            ));
        } else {
            return None;
        }
        if total > 0 {
            let filled = ((done * 10 + total / 2) / total.max(1)).min(10);
            spans.push(Span::styled(
                format!("   {done} of {total} tasks done "),
                on(th.dim()),
            ));
            spans.extend(bar_spans(&th, filled, 10, Tok::Ok).into_iter().map(|s| {
                let st = s.style.bg(th.c(Tok::Paper));
                Span::styled(s.content, st)
            }));
        }
        Some(spans)
    }

    /// Everything spent so far: the task runs (what the Runs view lists and the cards show) and
    /// this chat.
    pub(super) fn spent(&self) -> f64 {
        self.runs.cost() + self.chat.cost
    }

    // ------------------------------------------------------------ sidebar

    fn draw_sidebar(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let Some(board) = self.board.snapshot().cloned() else {
            f.render_widget(Paragraph::new(" Tasks").style(th.bold(Tok::Text)), area);
            return;
        };
        let cur = self.board.current();
        let mut lines: Vec<(Line<'static>, Option<u32>)> = vec![(
            Line::from(vec![
                Span::styled(" Tasks", th.bold(Tok::Text)),
                Span::styled(format!("  {}", board.cards.len()), th.dim()),
            ]),
            None,
        )];
        // Needs you first, then blocked, running, queued and done (HS-11).
        for col in board.sidebar_order().into_iter().map(|i| &board.columns[i]) {
            let cards: Vec<_> = board.cards.iter().filter(|c| c.state == col.id).collect();
            if cards.is_empty() {
                continue;
            }
            lines.push((
                Line::from(vec![
                    Span::styled(
                        format!(" ▾ {}", super::words::plain_state(&col.id)),
                        th.bold(Tok::Secondary),
                    ),
                    Span::styled(format!("  {}", cards.len()), th.dim()),
                ]),
                None,
            ));
            for c in cards {
                let look = card_look(c);
                let selected = cur == Some(c.id);
                let st = |s: Style| {
                    if selected {
                        s.bg(th.c(Tok::Selected))
                    } else {
                        s
                    }
                };
                let w = area.width as usize;
                let label = format!("{} {}", super::words::task_ref(c.id), c.title);
                let text = trunc(&label, w.saturating_sub(5));
                let used = 4 + text.chars().count();
                let mut spans = vec![
                    Span::styled("   ", st(th.text())),
                    Span::styled(look.glyph(), st(th.fg(look.tok()))),
                    Span::styled(format!(" {text}"), st(th.text())),
                ];
                if selected {
                    spans.push(Span::styled(
                        " ".repeat(w.saturating_sub(used + 1)),
                        st(th.text()),
                    ));
                }
                lines.push((Line::from(spans), Some(c.id)));
            }
        }
        if board.cards.is_empty() {
            lines.push((Line::styled("  No tasks yet.", th.dim()), None));
            lines.push((Line::styled("  Tasks > Add task…", th.dim()), None));
        }
        let h = area.height as usize;
        let at = lines
            .iter()
            .position(|(_, id)| id.is_some() && *id == cur)
            .unwrap_or(0);
        let skip = (at + 1).saturating_sub(h);
        for (i, (line, id)) in lines.into_iter().skip(skip).take(h).enumerate() {
            let r = Rect::new(area.x, area.y + i as u16, area.width, 1);
            f.render_widget(Paragraph::new(line), r);
            if let Some(id) = id {
                self.hits.push((r, Hit::Task(id)));
            }
        }
    }

    // ------------------------------------------------------------ bottom panel

    fn draw_panel(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let bar = th.on(Tok::Secondary, Tok::Paper);
        let mut spans = vec![Span::styled(" ", bar)];
        let mut x = area.x + 1;
        for (i, p) in Panel::ALL.iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled("  ", bar));
                x += 2;
            }
            let on = *p == self.panel;
            let style = if on {
                let s = th.bold(Tok::Accent).bg(th.c(Tok::Paper));
                if self.panel_focus {
                    s.add_modifier(Modifier::UNDERLINED)
                } else {
                    s
                }
            } else {
                bar
            };
            let w = p.title().chars().count() as u16;
            spans.push(Span::styled(p.title(), style));
            self.hits.push((Rect::new(x, area.y, w, 1), Hit::Panel(*p)));
            x += w;
        }
        let hint = if self.panel_focus {
            "↑↓ scroll · Tab next · Esc back "
        } else {
            "F6 F7 F8 focus · F12 hide "
        };
        let gap = (area.width as usize).saturating_sub(width_of(&spans) + hint.chars().count());
        spans.push(Span::styled(" ".repeat(gap), bar));
        spans.push(Span::styled(hint, bar));
        f.render_widget(
            Paragraph::new(Line::from(spans)).style(bar),
            Rect::new(area.x, area.y, area.width, 1),
        );
        let body = Rect::new(
            area.x,
            area.y + 1,
            area.width,
            area.height.saturating_sub(1),
        );
        match self.panel {
            Panel::Context => self.draw_context(f, body),
            Panel::Logs => self.draw_logs(f, body),
            Panel::History => self.draw_history(f, body),
        }
    }

    fn draw_logs(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let mut lines: Vec<Line> = Vec::new();
        for item in &self.chat.items {
            match item {
                Entry::Note(t) | Entry::Log(t) => {
                    lines.push(Line::styled(format!(" · {t}"), th.dim()))
                }
                Entry::Error(t) => lines.push(Line::styled(format!(" ✗ {t}"), th.fg(Tok::Error))),
                Entry::Summary(t) => lines.push(Line::styled(format!(" — {t}"), th.text())),
                _ => {}
            }
        }
        if lines.is_empty() {
            lines.push(Line::styled(" Nothing logged yet.", th.dim()));
        }
        let h = area.height as usize;
        self.logs_up = self.logs_up.min(lines.len().saturating_sub(h));
        let end = lines.len() - self.logs_up;
        let start = end.saturating_sub(h);
        f.render_widget(Paragraph::new(lines[start..end].to_vec()), area);
    }

    fn draw_history(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let Some(id) = self.board_selected() else {
            f.render_widget(
                Paragraph::new(" Select a task on the Board to see its history.").style(th.dim()),
                area,
            );
            return;
        };
        let all = super::board::thread_lines(
            &self.api.thread(id).unwrap_or_default(),
            area.width as usize,
            &th,
            self.details,
        );
        let h = area.height as usize;
        self.history_up = self.history_up.min(all.len().saturating_sub(h));
        let end = all.len() - self.history_up;
        let start = end.saturating_sub(h);
        f.render_widget(Paragraph::new(all[start..end].to_vec()), area);
    }

    // ------------------------------------------------------------ status bar

    fn draw_status(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let bar = th.on(Tok::Secondary, Tok::Paper);
        let on = |s: Style| s.bg(th.c(Tok::Paper));
        let sep = || Span::styled("  │  ", on(th.fg(Tok::Hairline)));
        let mut left = vec![
            match (self.link_status(), self.api.host(), self.signed_in) {
                // Other computers: the link says it all (their sign-in is theirs to check).
                (Some((text, tok)), _, _) => Span::styled(format!(" {text}"), on(th.bold(tok))),
                (None, Some(host), _) => {
                    Span::styled(format!(" ✓ Connected to {host}"), on(th.fg(Tok::Ok)))
                }
                (None, None, Some(true)) => Span::styled(" ✓ Signed in", on(th.fg(Tok::Ok))),
                (None, None, Some(false)) => {
                    Span::styled(" ! Not signed in", on(th.bold(Tok::Error)))
                }
                (None, None, None) => Span::styled(" ○ Checking sign-in", bar),
            },
        ];
        let needs = self.needs_you();
        left.push(sep());
        left.push(if needs > 0 {
            Span::styled(format!("! {needs} needs you"), on(th.bold(Tok::Error)))
        } else {
            Span::styled("Nothing needs you", bar)
        });
        if let Some(w) = self.safety().warning {
            left.push(sep());
            left.push(Span::styled(format!("! {w}"), on(th.bold(Tok::Error))));
        }
        if !self.pending_reload.is_empty() {
            left.push(sep());
            left.push(Span::styled(
                "Settings changed: press R in Settings to reload",
                on(th.fg(Tok::Running)),
            ));
        }
        // The message slot: a short message replaces the middle for one key press.
        if let Some(fl) = &self.flash {
            let tok = if fl.error { Tok::Error } else { Tok::Ok };
            left = vec![Span::styled(format!(" {}", fl.text), on(th.fg(tok)))];
        }
        let logs_on = self.panel_open && self.panel == Panel::Logs;
        // The mode slot always; the model slot only while models are shown.
        let mut right = String::new();
        if let Some(v) = self.viewing() {
            right.push_str(&format!("● {v}  "));
        }
        right.push_str(&format!(
            "{}  ",
            harness_core::words::mode_status(self.chat.mode, self.chat.last_route)
        ));
        // Sign-in is per computer: a remote workspace shows the host's, and is not asked to sign in.
        if let Some(host) = self.api.host() {
            match self.setup.settings.as_ref().and_then(|s| s.host_signed_in) {
                Some(true) => right.push_str(&format!("Signed in on {host}  ")),
                Some(false) => right.push_str(&format!("Not signed in on {host}  ")),
                None => {}
            }
        }
        if self.show_models() && !self.api.is_remote() {
            right.push_str(&format!("{}  ", self.chat.model_label(true)));
        }
        // The context slot never drops out: a dash until the first measurement.
        match self.context_pct() {
            Some(p) => right.push_str(&format!("Context {p:.0}%  ")),
            None => right.push_str("Context –  "),
        }
        right.push_str(&format!("{}  │  ", super::words::money(self.spent())));
        let right = vec![
            Span::styled(right, bar),
            Span::styled(
                "Logs ",
                if logs_on {
                    on(th.bold(Tok::Accent))
                } else {
                    bar
                },
            ),
        ];
        let gap = (area.width as usize).saturating_sub(width_of(&left) + width_of(&right));
        let mut spans = left;
        spans.push(Span::styled(" ".repeat(gap), bar));
        spans.extend(right);
        f.render_widget(Paragraph::new(Line::from(spans)).style(bar), area);
        // A click on the right end toggles the Logs panel.
        let w = 5;
        self.hits.push((
            Rect::new(area.x + area.width.saturating_sub(w), area.y, w, 1),
            Hit::Cmd(Cmd::ShowPanel(Panel::Logs)),
        ));
    }

    /// The context use the Context panel shows, else what the chat's last call said: one number
    /// for the status bar and the panel.
    pub(super) fn context_pct(&self) -> Option<f64> {
        match &self.context.result {
            Some(Ok(b)) => b.total.percent,
            _ => None,
        }
        .or_else(|| self.chat.context_pct())
    }

    // ------------------------------------------------------------ palette

    fn draw_palette(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let Some(p) = &self.palette else {
            return;
        };
        let items = self.palette_items(&p.input.text);
        let h = (items.len().min(12) + 3) as u16;
        let w = area.width.saturating_sub(4).min(64);
        let mut r = centered(area, w, h);
        r.y = area.y + 3.min(area.height.saturating_sub(h));
        f.render_widget(Clear, r);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(th.fg(Tok::Hairline))
            .title(" Search commands ")
            .title_style(th.bold(Tok::Text));
        let inner = block.inner(r);
        f.render_widget(block, r);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("› ", th.fg(Tok::Accent)),
                Span::styled(p.input.text.clone(), th.text()),
            ])),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );
        f.set_cursor_position((inner.x + 2 + p.input.cursor as u16, inner.y));
        let w = inner.width as usize;
        if items.is_empty() {
            f.render_widget(
                Paragraph::new(" No command matches").style(th.dim()),
                Rect::new(inner.x, inner.y + 1, inner.width, 1),
            );
        }
        let shown = (h as usize).saturating_sub(3).max(1);
        let first = (p.sel + 1).saturating_sub(shown);
        for (i, d) in items.iter().enumerate().skip(first).take(shown) {
            let sel = i == p.sel;
            let base = if sel { th.selected() } else { th.text() };
            let key = if d.key().is_empty() {
                String::new()
            } else {
                format!("{} ", d.key())
            };
            let group = pad(&format!(" {}", d.group()), 10);
            let label = pad(
                d.label(),
                w.saturating_sub(key.chars().count() + group.chars().count()),
            );
            let dimmed = if sel { base } else { th.dim() };
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(group, dimmed),
                    Span::styled(label, base),
                    Span::styled(key, dimmed),
                ])),
                Rect::new(inner.x, inner.y + 1 + (i - first) as u16, inner.width, 1),
            );
        }
    }
}
