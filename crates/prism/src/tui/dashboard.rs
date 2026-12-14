//! The Dashboard view: one line per workspace, sorted as core sorts (Needs you first), with a
//! search (`/`) and a state filter (`f`). Enter opens the workspace. The data is
//! `prism_core::dashboard`; this file only filters and draws.

use super::app::{App, Effect, View};
use super::theme::{Look, Theme, Tok};
use super::widgets::{contains, pad, trunc, Input};
use super::words::age;
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use prism_core::api::{self, LinkState};
use prism_core::dashboard::{self, Reason, State, Summary};
use prism_core::registry::{Entry, Registry};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    NeedsYou,
    Failed,
    Running,
    Held,
    Idle,
    NotFound,
}

impl Filter {
    const ALL: [Filter; 7] = [
        Filter::All,
        Filter::NeedsYou,
        Filter::Failed,
        Filter::Running,
        Filter::Held,
        Filter::Idle,
        Filter::NotFound,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::NeedsYou => "Needs you",
            Filter::Failed => "Failed",
            Filter::Running => "Running",
            Filter::Held => "Held",
            Filter::Idle => "Idle",
            Filter::NotFound => "Not found",
        }
    }

    fn matches(self, s: &Summary) -> bool {
        match self {
            Filter::All => true,
            Filter::NeedsYou => s.state == State::NeedsYou,
            Filter::Failed => s.state == State::Failed,
            Filter::Running => s.state == State::Running,
            Filter::Held => s.state == State::Held,
            Filter::Idle => s.state == State::Idle,
            Filter::NotFound => s.state == State::Missing,
        }
    }

    fn step(self, d: i32) -> Filter {
        let i = Self::ALL.iter().position(|f| *f == self).unwrap_or(0) as i32;
        Self::ALL[(i + d).rem_euclid(Self::ALL.len() as i32) as usize]
    }
}

#[derive(Default)]
pub struct DashState {
    items: Vec<Summary>,
    sel: usize,
    pub filter: Filter,
    pub search: Input,
    pub searching: bool,
    rows: Vec<(Rect, usize)>,
    /// The folder of the open workspace, as the registry spells it.
    current: String,
    /// The host of the open workspace when it is a remote one.
    current_host: Option<String>,
    now: u64,
}

fn canon(p: &str) -> String {
    std::fs::canonicalize(p).map_or_else(|_| p.to_string(), |c| c.display().to_string())
}

impl DashState {
    /// Read every known workspace (the open one always among them).
    pub fn refresh(
        &mut self,
        registry: &Registry,
        ws: &dyn api::Workspace,
        signed_in: Option<bool>,
    ) {
        let keep = self.selected().map(|s| (s.host.clone(), s.path.clone()));
        self.current_host = ws.host();
        self.current = if self.current_host.is_some() {
            ws.path()
        } else {
            canon(&ws.path())
        };
        let mut entries = registry.list();
        let known = entries.iter().any(|e| self.is_current_entry(e));
        if !known {
            entries.push(match &self.current_host {
                Some(h) => Entry::remote(h.clone(), self.current.clone()),
                None => Entry::local(self.current.clone()),
            });
        }
        let cx = dashboard::Context {
            now: prism_core::detached::now(),
            signed_in,
            remote: None,
        };
        self.now = cx.now;
        self.items = dashboard::list_with(&entries, &cx);
        // The open remote workspace is asked over its own connection; while that is down its
        // card says Reconnect (the default for a host nobody can ask).
        if self.current_host.is_some() && ws.link() == LinkState::Up {
            if let Ok(mine) = ws.status() {
                if let Some(i) = self.items.iter().position(|s| self.is_current_summary(s)) {
                    let opened = self.items[i].last_opened;
                    self.items[i] = mine;
                    self.items[i].last_opened = opened;
                }
                self.items = dashboard::sort(std::mem::take(&mut self.items));
            }
        }
        if let Some(k) = keep {
            let at = self
                .visible()
                .iter()
                .position(|s| (s.host.clone(), s.path.clone()) == k);
            if let Some(i) = at {
                self.sel = i;
            }
        }
        self.sel = self.sel.min(self.visible().len().saturating_sub(1));
    }

    /// How many known workspaces are not the open one.
    pub fn others(&self) -> usize {
        self.items.iter().filter(|s| !self.is_current(s)).count()
    }

    fn is_current(&self, s: &Summary) -> bool {
        self.is_current_summary(s)
    }

    fn is_current_summary(&self, s: &Summary) -> bool {
        s.host == self.current_host
            && match &s.host {
                Some(_) => s.path == self.current,
                None => canon(&s.path) == self.current,
            }
    }

    fn is_current_entry(&self, e: &Entry) -> bool {
        e.host == self.current_host
            && match &e.host {
                Some(_) => e.path == self.current,
                None => canon(&e.path) == self.current,
            }
    }

    /// The lines shown: the filter and the search applied, in core's order.
    pub fn visible(&self) -> Vec<&Summary> {
        let q = self.search.text.to_lowercase();
        self.items
            .iter()
            .filter(|s| self.filter.matches(s))
            .filter(|s| {
                q.is_empty()
                    || [
                        s.name.as_str(),
                        s.host.as_deref().unwrap_or("local"),
                        s.path.as_str(),
                        s.detail.as_deref().unwrap_or(""),
                    ]
                    .iter()
                    .any(|f| f.to_lowercase().contains(&q))
            })
            .collect()
    }

    fn selected(&self) -> Option<&Summary> {
        self.visible().get(self.sel).copied()
    }

    fn count(&self, f: Filter) -> usize {
        self.items.iter().filter(|s| f.matches(s)).count()
    }
}

fn reason_word(r: Option<Reason>) -> &'static str {
    match r {
        Some(Reason::SignIn) => "Sign in",
        Some(Reason::ConnectionLost) => "Reconnect",
        Some(Reason::Choose) => "Choose next step",
        None => "Your turn",
    }
}

fn look(s: &Summary) -> Look {
    match s.state {
        State::NeedsYou => Look::NeedsYou,
        State::Failed => Look::Failed,
        State::Running => Look::Running,
        State::Held => Look::Held,
        State::Idle | State::Unknown | State::Missing => Look::Idle,
    }
}

fn state_word(s: &Summary) -> &'static str {
    match s.state {
        State::NeedsYou => "Needs you",
        State::Failed => "Failed",
        State::Running => "Running",
        State::Held => "Held by a usage limit",
        State::Idle => "Idle",
        State::Missing => "Folder not found",
        State::Unknown if s.host.is_some() => "No answer",
        State::Unknown => "Not set up",
    }
}

/// `text` with its first letter in capitals.
fn sentence(text: &str) -> String {
    let mut c = text.chars();
    c.next().map_or(String::new(), |f| {
        f.to_uppercase().collect::<String>() + c.as_str()
    })
}

fn now_text(s: &Summary) -> String {
    match &s.detail {
        Some(_) if s.state == State::Unknown && s.host.is_some() => {
            format!("Can't reach {}", s.host.as_deref().unwrap_or("it"))
        }
        Some(d) => sentence(d),
        None if s.state == State::Running => "Working".into(),
        None => "Nothing running".into(),
    }
}

/// `Context █░░░░ 38%`, green below 65, yellow 65-84, red from 85.
fn ctx_spans(pct: Option<u8>, th: &Theme, bg: Option<Tok>) -> Vec<Span<'static>> {
    let on = |t: Tok| {
        let s = th.fg(t);
        match bg {
            Some(b) => s.bg(th.c(b)),
            None => s,
        }
    };
    let Some(p) = pct else {
        return vec![Span::styled(pad("Context -", 18), on(Tok::Secondary))];
    };
    let bar_style = |t: Tok| match bg {
        Some(b) => th.fg(t).bg(th.c(b)),
        None => th.fg(t),
    };
    let filled = ((p as usize * 5 + 50) / 100).min(5);
    let tok = match p {
        0..=64 => Tok::Ok,
        65..=84 => Tok::Running,
        _ => Tok::Error,
    };
    vec![
        Span::styled("Context ", on(Tok::Secondary)),
        Span::styled("█".repeat(filled), on(tok)),
        Span::styled("░".repeat(5 - filled), bar_style(Tok::Secondary)),
        Span::styled(format!(" {:>3}%", p), on(Tok::Secondary)),
    ]
}

impl App {
    pub(super) fn dash_key(&mut self, k: KeyEvent) {
        let d = &mut self.dash;
        if d.searching {
            match k.code {
                KeyCode::Esc => {
                    d.search = Input::default();
                    d.searching = false;
                }
                KeyCode::Enter => d.searching = false,
                _ => {
                    if d.search.edit(k) {
                        d.sel = 0;
                    }
                }
            }
            return;
        }
        let n = d.visible().len();
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => d.sel = d.sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => d.sel = (d.sel + 1).min(n.saturating_sub(1)),
            KeyCode::Home => d.sel = 0,
            KeyCode::End => d.sel = n.saturating_sub(1),
            KeyCode::Char('/') => d.searching = true,
            KeyCode::Char('f') => {
                d.filter = d.filter.step(1);
                d.sel = 0;
            }
            KeyCode::Char('F') => {
                d.filter = d.filter.step(-1);
                d.sel = 0;
            }
            KeyCode::Char('r') => self
                .dash
                .refresh(&self.registry, &*self.api, self.signed_in),
            KeyCode::Esc => {
                d.search = Input::default();
                d.filter = Filter::All;
                d.sel = 0;
            }
            KeyCode::Enter => self.dash_open(),
            KeyCode::Char('x') | KeyCode::Delete => self.dash_remove(),
            _ => {}
        }
    }

    pub(super) fn dash_mouse(&mut self, m: MouseEvent) {
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let hit = self
                    .dash
                    .rows
                    .iter()
                    .find(|(r, _)| contains(*r, m.column, m.row))
                    .map(|(_, i)| *i);
                if let Some(i) = hit {
                    // A second click on the selected line opens it.
                    if self.dash.sel == i {
                        self.dash_open();
                    }
                    self.dash.sel = i;
                }
            }
            MouseEventKind::ScrollUp => self.dash.sel = self.dash.sel.saturating_sub(1),
            MouseEventKind::ScrollDown => {
                let n = self.dash.visible().len();
                self.dash.sel = (self.dash.sel + 1).min(n.saturating_sub(1));
            }
            _ => {}
        }
    }

    /// Take the selected project, when its folder is gone, off Prism's list. Nothing on disk is
    /// touched (the same as Remove on the Folder not found card).
    fn dash_remove(&mut self) {
        let Some(s) = self.dash.selected() else {
            return;
        };
        if s.state != State::Missing {
            return self.set_flash(
                "Only a project whose folder is not found can be removed.",
                true,
            );
        }
        let key = s.path.clone();
        let _ = self.registry.forget(&key);
        self.dash
            .refresh(&self.registry, &*self.api, self.signed_in);
        self.set_flash("Removed from the list", false);
    }

    /// Open the selected workspace: this one goes to its chat, another one (a folder here or a
    /// `host:path`) is opened by the terminal loop.
    fn dash_open(&mut self) {
        let Some(s) = self.dash.selected() else {
            return;
        };
        if self.dash.is_current(s) {
            return self.switch(View::Chat);
        }
        self.effect = Some(match &s.host {
            Some(host) => Effect::OpenRemote {
                host: host.clone(),
                path: s.path.clone(),
            },
            None => Effect::Open(s.path.clone()),
        });
    }

    pub(super) fn draw_dashboard(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let d = &mut self.dash;
        d.rows.clear();
        if area.height < 4 {
            return;
        }
        let w = area.width as usize;
        // Title row.
        let hint = if d.selected().is_some_and(|s| s.state == State::Missing) {
            "/ search  f filter  x remove from list"
        } else {
            "/ search  f filter  Enter open"
        };
        let title = " Your projects";
        let gap = w.saturating_sub(title.chars().count() + hint.chars().count() + 1);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(title, th.bold(Tok::Text)),
                Span::raw(" ".repeat(gap)),
                Span::styled(hint, th.dim()),
            ])),
            Rect::new(area.x, area.y, area.width, 1),
        );
        // Filter row: chips with their counts, then the search.
        let mut chips: Vec<Span> = vec![Span::raw(" ")];
        for fl in Filter::ALL {
            let on = fl == d.filter;
            let style = if on {
                th.on(Tok::Accent, Tok::Selected)
                    .add_modifier(Modifier::BOLD)
            } else {
                th.dim()
            };
            chips.push(Span::styled(
                format!(" {} {} ", fl.label(), d.count(fl)),
                style,
            ));
            chips.push(Span::raw(" "));
        }
        if d.searching || !d.search.is_empty() {
            chips.push(Span::styled("/ ", th.fg(Tok::Accent)));
            chips.push(Span::styled(d.search.text.clone(), th.text()));
            if d.searching {
                chips.push(Span::styled("▏", th.fg(Tok::Accent)));
            }
            chips.push(Span::styled(
                format!("  {} of {}", d.visible().len(), d.items.len()),
                th.dim(),
            ));
        }
        f.render_widget(
            Paragraph::new(Line::from(chips)),
            Rect::new(area.x, area.y + 1, area.width, 1),
        );

        // Columns.
        let show_ctx = w >= 104;
        let show_host = w >= 84;
        let (name_w, host_w, state_w) = (14usize, 8usize, 19usize);
        let tail_w = 8 + 6 + if show_ctx { 19 } else { 0 };
        let fixed = 1 + state_w + name_w + if show_host { host_w + 1 } else { 0 } + tail_w + 3;
        let now_w = w.saturating_sub(fixed).max(8);
        let head = format!(
            " {}{}{}{}{:>8}{:>6}",
            pad("State", state_w),
            pad("Workspace", name_w),
            if show_host {
                pad("Where", host_w + 1)
            } else {
                String::new()
            },
            pad("Now", now_w + 1),
            "Today",
            "Last"
        );
        let head_y = area.y + 2;
        f.render_widget(
            Paragraph::new(Line::styled(head, th.dim())),
            Rect::new(area.x, head_y, area.width, 1),
        );
        f.render_widget(
            Paragraph::new(Line::styled("─".repeat(w), th.fg(Tok::Hairline))),
            Rect::new(area.x, head_y + 1, area.width, 1),
        );

        let visible: Vec<Summary> = d.visible().into_iter().cloned().collect();
        let top = area.y + 4;
        let room = area.height.saturating_sub(4) as usize;
        if visible.is_empty() {
            let msg = if d.items.is_empty() {
                "No workspaces yet. Open a folder with prism in it to start."
            } else {
                "No workspace matches. Esc clears the search and the filter."
            };
            f.render_widget(
                Paragraph::new(Line::styled(format!(" {msg}"), th.dim())),
                Rect::new(area.x, top, area.width, 1),
            );
            return;
        }
        // The last row is the hint line: the full text of the selected row.
        let room = room.saturating_sub(1);
        if let Some(s) = visible.get(d.sel) {
            let full = match &s.detail {
                Some(x) => sentence(x),
                None => s.path.clone(),
            };
            f.render_widget(
                Paragraph::new(Line::styled(
                    format!(" {}", trunc(&full, w.saturating_sub(2))),
                    th.dim(),
                )),
                Rect::new(area.x, area.y + area.height - 1, area.width, 1),
            );
        }
        let skip = d.sel.saturating_sub(room.saturating_sub(1));
        let now = d.now;
        for (n, s) in visible.iter().enumerate().skip(skip).take(room) {
            let selected = n == d.sel;
            let bg = selected.then_some(Tok::Selected);
            let st = |t: Tok| {
                let base = th.fg(t);
                if selected {
                    base.bg(th.c(Tok::Selected))
                } else {
                    base
                }
            };
            let lk = look(s);
            let mut spans = vec![Span::styled("▌", st(lk.edge()))];
            if s.state == State::NeedsYou {
                spans.push(Span::styled(
                    format!(" ! {} ", reason_word(s.needs_you_reason)),
                    th.chip(),
                ));
                let used = reason_word(s.needs_you_reason).chars().count() + 4;
                spans.push(Span::styled(
                    " ".repeat((state_w - 1).saturating_sub(used).max(1)),
                    st(Tok::Text),
                ));
            } else {
                spans.push(Span::styled(
                    pad(&format!("{} {}", lk.glyph(), state_word(s)), state_w - 1),
                    st(lk.tok()).add_modifier(Modifier::BOLD),
                ));
            }
            spans.push(Span::styled(
                pad(&trunc(&s.name, name_w - 1), name_w),
                st(Tok::Text).add_modifier(Modifier::BOLD),
            ));
            if show_host {
                spans.push(Span::styled(
                    pad(
                        &trunc(s.host.as_deref().unwrap_or("local"), host_w),
                        host_w + 1,
                    ),
                    st(Tok::Secondary),
                ));
            }
            let idle = s.state != State::Running;
            spans.push(Span::styled(
                pad(&trunc(&now_text(s), now_w), now_w + 1),
                st(if idle { Tok::Secondary } else { Tok::Text }),
            ));
            spans.push(Span::styled(
                format!("{:>8}", super::words::money(s.cost_today_usd)),
                st(Tok::Text),
            ));
            spans.push(Span::styled(
                format!(
                    "{:>6}",
                    if s.last_activity.is_none() {
                        "never".to_string()
                    } else {
                        age(s.last_activity.as_deref(), now)
                    }
                ),
                st(Tok::Secondary),
            ));
            if show_ctx {
                spans.push(Span::styled("  ", st(Tok::Text)));
                spans.extend(ctx_spans(s.context_pct, &th, bg));
            }
            let r = Rect::new(area.x, top + (n - skip) as u16, area.width, 1);
            let row_style = if selected {
                Style::default().bg(th.c(Tok::Selected))
            } else {
                Style::default()
            };
            f.render_widget(Paragraph::new(Line::from(spans)).style(row_style), r);
            d.rows.push((r, n));
        }
    }
}
