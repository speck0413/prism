//! The Board view: a kanban from `board::snapshot`, cards that move live (`events::watch` makes
//! the app refresh), and a per-card menu: conversation, feedback, thread, move, approve, reject,
//! retry, run now and the check log.

use super::app::App;
use super::widgets::{centered, contains, trunc, wrap, Input};
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use harness_core::board::{self, Board, Card, Color as CardColor, Status};
use harness_core::conversation::{self, Turn};
use harness_core::ext::Extensions;
use harness_core::thread::{self, Delivery, Entry, Kind};
use harness_core::workspace::Workspace;
use harness_core::{actions, tasks};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

const MIN_COLUMN: u16 = 18;
const CARD_ROWS: u16 = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Act {
    Conversation,
    Feedback,
    History,
    Move,
    Approve,
    Reject,
    Retry,
    RunNow,
    CheckLog,
}

const MENU: [(&str, Act); 9] = [
    ("View conversation", Act::Conversation),
    ("Give feedback", Act::Feedback),
    ("Status & history", Act::History),
    ("Move…", Act::Move),
    ("Approve", Act::Approve),
    ("Reject…", Act::Reject),
    ("Retry", Act::Retry),
    ("Run now", Act::RunNow),
    ("Open check log", Act::CheckLog),
];

struct Menu {
    task: u32,
    sel: usize,
    area: Rect,
    items: Vec<Rect>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PromptKind {
    Feedback,
    Move,
    Reject,
}

enum Overlay {
    Conversation {
        task: u32,
        turns: Vec<Turn>,
        open: Vec<bool>,
        sel: usize,
        scroll: usize,
    },
    Thread {
        task: u32,
        entries: Vec<Entry>,
        /// Lines scrolled up from the newest entry; 0 follows new entries.
        up: usize,
    },
    Text {
        title: String,
        lines: Vec<String>,
        up: usize,
    },
    Prompt {
        kind: PromptKind,
        task: u32,
        input: Input,
    },
}

#[derive(Default)]
pub struct BoardState {
    board: Option<Board>,
    error: Option<String>,
    col: usize,
    row: usize,
    cur_id: Option<u32>,
    offset: usize,
    /// The cursor has been put on a card once; later refreshes keep where the user went.
    placed: bool,
    hits: Vec<(Rect, u32)>,
    menu: Option<Menu>,
    overlay: Option<Overlay>,
}

impl BoardState {
    pub fn modal(&self) -> bool {
        self.menu.is_some() || self.overlay.is_some()
    }

    #[cfg(test)]
    pub fn card_state(&self, id: u32) -> Option<String> {
        self.board
            .as_ref()?
            .cards
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.state.clone())
    }

    pub fn refresh(&mut self, ws: &Workspace) {
        match board::snapshot(ws) {
            Ok(b) => {
                self.board = Some(b);
                self.error = None;
                self.relocate();
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    /// Cards per column, in column order.
    fn grid(&self) -> Vec<Vec<&Card>> {
        match &self.board {
            Some(b) => b
                .columns
                .iter()
                .map(|c| b.cards.iter().filter(|k| k.state == c.id).collect())
                .collect(),
            None => Vec::new(),
        }
    }

    /// Keep the cursor on the card it was on (cards move between columns), else on the first card.
    fn relocate(&mut self) {
        let (target, ncols) = {
            let grid = self.grid();
            let at = |id: u32| {
                grid.iter().enumerate().find_map(|(c, cards)| {
                    cards.iter().position(|k| k.id == id).map(|r| (c, r, id))
                })
            };
            let first = grid
                .iter()
                .enumerate()
                .find_map(|(c, cards)| cards.first().map(|k| (c, 0, k.id)));
            (
                self.cur_id
                    .and_then(at)
                    .or(if self.placed { None } else { first }),
                grid.len(),
            )
        };
        match target {
            Some((c, r, id)) => {
                self.col = c;
                self.row = r;
                self.cur_id = Some(id);
                self.placed = true;
            }
            None => {
                self.col = self.col.min(ncols.saturating_sub(1));
                self.row = 0;
                self.cur_id = None;
            }
        }
    }

    fn selected(&self) -> Option<u32> {
        self.grid().get(self.col)?.get(self.row).map(|c| c.id)
    }

    fn go(&mut self, dc: i32, dr: i32) {
        let grid = self.grid();
        if grid.is_empty() {
            return;
        }
        let col = (self.col as i32 + dc).clamp(0, grid.len() as i32 - 1) as usize;
        let len = grid[col].len();
        let row = if dc != 0 {
            self.row.min(len.saturating_sub(1))
        } else {
            (self.row as i32 + dr).clamp(0, len.saturating_sub(1) as i32) as usize
        };
        let id = grid[col].get(row).map(|c| c.id);
        self.col = col;
        self.row = row;
        self.cur_id = id;
    }

    /// A message board entry arrived for `id`: add it to an open thread view.
    pub fn thread_appended(&mut self, id: u32, new: Vec<Entry>) {
        if let Some(Overlay::Thread { task, entries, .. }) = &mut self.overlay {
            if *task == id {
                for e in new {
                    // The overlay may already have read the entry from the file.
                    if !entries
                        .iter()
                        .any(|x| x.ts == e.ts && x.kind == e.kind && x.text == e.text)
                    {
                        entries.push(e);
                    }
                }
            }
        }
    }
}

fn status_word(c: &Card) -> &'static str {
    match c.status {
        Status::Done => "done",
        Status::InProgress => "in progress",
        Status::Failed if c.state == tasks::BLOCKED => "blocked",
        Status::Failed => "failed",
        Status::Queued => "queued",
    }
}

fn card_color(c: CardColor) -> Color {
    match c {
        CardColor::Green => Color::Green,
        CardColor::Yellow => Color::Yellow,
        CardColor::Red => Color::Red,
        CardColor::Grey => Color::Gray,
    }
}

impl App {
    fn ext(&self) -> Extensions {
        self.rl.setup.ext.clone()
    }

    // ------------------------------------------------------------ keys

    pub(super) fn board_key(&mut self, k: KeyEvent) {
        if self.board.overlay.is_some() {
            return self.overlay_key(k);
        }
        if self.board.menu.is_some() {
            return self.menu_key(k);
        }
        match k.code {
            KeyCode::Left | KeyCode::Char('h') => self.board.go(-1, 0),
            KeyCode::Right | KeyCode::Char('l') => self.board.go(1, 0),
            KeyCode::Up | KeyCode::Char('k') => self.board.go(0, -1),
            KeyCode::Down | KeyCode::Char('j') => self.board.go(0, 1),
            KeyCode::Enter => self.open_menu(),
            KeyCode::Char('r') => self.board.refresh(&self.ws),
            _ => {}
        }
    }

    fn open_menu(&mut self) {
        if let Some(task) = self.board.selected() {
            self.board.menu = Some(Menu {
                task,
                sel: 0,
                area: Rect::default(),
                items: Vec::new(),
            });
        }
    }

    fn menu_key(&mut self, k: KeyEvent) {
        let Some(m) = &mut self.board.menu else {
            return;
        };
        match k.code {
            KeyCode::Esc => self.board.menu = None,
            KeyCode::Up | KeyCode::Char('k') => m.sel = m.sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => m.sel = (m.sel + 1).min(MENU.len() - 1),
            KeyCode::Enter => {
                let (task, act) = (m.task, MENU[m.sel].1);
                self.board.menu = None;
                self.run_act(act, task);
            }
            _ => {}
        }
    }

    pub(super) fn board_mouse(&mut self, m: MouseEvent) {
        let (x, y) = (m.column, m.row);
        if let Some(Overlay::Conversation { .. } | Overlay::Thread { .. } | Overlay::Text { .. }) =
            self.board.overlay
        {
            match m.kind {
                MouseEventKind::ScrollUp => self.overlay_scroll(3),
                MouseEventKind::ScrollDown => self.overlay_scroll(-3),
                _ => {}
            }
            return;
        }
        if self.board.overlay.is_some() {
            return;
        }
        if let Some(menu) = &self.board.menu {
            if let MouseEventKind::Down(_) = m.kind {
                let hit = menu.items.iter().position(|r| contains(*r, x, y));
                let (task, inside) = (menu.task, contains(menu.area, x, y));
                match hit {
                    Some(i) => {
                        self.board.menu = None;
                        self.run_act(MENU[i].1, task);
                    }
                    None if !inside => self.board.menu = None,
                    None => {}
                }
            }
            return;
        }
        if let MouseEventKind::Down(b @ (MouseButton::Left | MouseButton::Right)) = m.kind {
            let hit = self
                .board
                .hits
                .iter()
                .find(|(r, _)| contains(*r, x, y))
                .map(|(_, id)| *id);
            if let Some(id) = hit {
                self.board.cur_id = Some(id);
                self.board.relocate();
                if b == MouseButton::Right {
                    self.open_menu();
                }
            }
        }
    }

    // ------------------------------------------------------------ actions

    fn run_act(&mut self, act: Act, id: u32) {
        let result: anyhow::Result<()> = (|| {
            match act {
                Act::Conversation => {
                    let turns = conversation::for_task(&self.ws, id)?;
                    self.board.overlay = Some(Overlay::Conversation {
                        task: id,
                        open: vec![false; turns.len()],
                        turns,
                        sel: 0,
                        scroll: 0,
                    });
                }
                Act::Feedback => self.prompt(PromptKind::Feedback, id),
                Act::Move => self.prompt(PromptKind::Move, id),
                Act::Reject => self.prompt(PromptKind::Reject, id),
                Act::History => {
                    tasks::get(&self.ws, id)?;
                    self.board.overlay = Some(Overlay::Thread {
                        task: id,
                        entries: thread::read(&self.ws, id),
                        up: 0,
                    });
                }
                Act::Approve => {
                    let t = actions::approve(&self.ws, &self.ext(), id, "")?;
                    self.set_flash(format!("task {id:04} approved: now {}", t.state), false);
                }
                Act::Retry => {
                    let t = actions::retry(&self.ws, &self.ext(), id, "")?;
                    self.set_flash(format!("task {id:04} retried: now {}", t.state), false);
                }
                Act::RunNow => {
                    let log = actions::run_now(&self.ws, &actions::harness_exe(), id)?;
                    self.set_flash(
                        format!("task {id:04} is running; log {}", log.display()),
                        false,
                    );
                }
                Act::CheckLog => match check_log(&self.ws, id) {
                    Some(path) => {
                        let text = std::fs::read_to_string(&path)?;
                        self.board.overlay = Some(Overlay::Text {
                            title: format!("Check log of task {id:04}: {}", path.display()),
                            lines: text.lines().map(String::from).collect(),
                            up: 0,
                        });
                    }
                    None => self.set_flash(format!("no check log for task {id:04} yet"), true),
                },
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.set_flash(format!("error: {e:#}"), true);
        }
        self.board.refresh(&self.ws);
    }

    fn prompt(&mut self, kind: PromptKind, task: u32) {
        self.board.overlay = Some(Overlay::Prompt {
            kind,
            task,
            input: Input::default(),
        });
    }

    fn submit_prompt(&mut self, kind: PromptKind, id: u32, text: &str) {
        let text = text.trim();
        let ext = self.ext();
        let r: anyhow::Result<String> = match kind {
            PromptKind::Feedback => actions::note(&self.ws, id, text).map(|d| match d {
                Delivery::Session(s) => {
                    format!("task {id:04}: feedback delivered to live session {s}")
                }
                Delivery::Pending => {
                    format!("task {id:04}: feedback queued for the next run")
                }
            }),
            PromptKind::Move => actions::move_to(&self.ws, &ext, id, text, "")
                .map(|t| format!("task {id:04} moved to {}", t.state)),
            PromptKind::Reject => actions::reject(&self.ws, &ext, id, text)
                .map(|t| format!("task {id:04} rejected: now {}", t.state)),
        };
        match r {
            Ok(m) => self.set_flash(m, false),
            Err(e) => self.set_flash(format!("error: {e:#}"), true),
        }
        self.board.overlay = None;
        self.board.refresh(&self.ws);
    }

    fn overlay_scroll(&mut self, d: i32) {
        match &mut self.board.overlay {
            Some(Overlay::Thread { up, .. }) | Some(Overlay::Text { up, .. }) => {
                *up = (*up as i32 + d).max(0) as usize;
            }
            Some(Overlay::Conversation { scroll, .. }) => {
                *scroll = (*scroll as i32 - d).max(0) as usize;
            }
            _ => {}
        }
    }

    fn overlay_key(&mut self, k: KeyEvent) {
        let Some(ov) = &mut self.board.overlay else {
            return;
        };
        if let Overlay::Prompt { kind, task, input } = ov {
            match k.code {
                KeyCode::Esc => self.board.overlay = None,
                KeyCode::Enter => {
                    let (kind, task, text) = (*kind, *task, input.take());
                    if text.trim().is_empty() {
                        return;
                    }
                    self.submit_prompt(kind, task, &text);
                }
                _ => {
                    input.edit(k);
                }
            }
            return;
        }
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => self.board.overlay = None,
            KeyCode::PageUp => self.overlay_scroll(10),
            KeyCode::PageDown => self.overlay_scroll(-10),
            KeyCode::Up => match &mut self.board.overlay {
                Some(Overlay::Conversation { sel, scroll, .. }) => {
                    *sel = sel.saturating_sub(1);
                    *scroll = 0;
                }
                _ => self.overlay_scroll(1),
            },
            KeyCode::Down => match &mut self.board.overlay {
                Some(Overlay::Conversation {
                    sel, turns, scroll, ..
                }) => {
                    *sel = (*sel + 1).min(turns.len().saturating_sub(1));
                    *scroll = 0;
                }
                _ => self.overlay_scroll(-1),
            },
            KeyCode::End => match &mut self.board.overlay {
                Some(Overlay::Thread { up, .. }) | Some(Overlay::Text { up, .. }) => *up = 0,
                _ => {}
            },
            KeyCode::Enter => {
                if let Some(Overlay::Conversation { open, sel, .. }) = &mut self.board.overlay {
                    if let Some(o) = open.get_mut(*sel) {
                        *o = !*o;
                    }
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ drawing

    pub(super) fn draw_board(&mut self, f: &mut Frame, area: Rect) {
        self.board.hits.clear();
        if self.board.overlay.is_some() {
            return self.draw_overlay(f, area);
        }
        let rows = Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).split(area);
        let body = rows[0];
        let show_models = self.rl.setup.config.show_models();
        let b = &mut self.board;
        let Some(board) = b.board.clone() else {
            let msg = b.error.clone().unwrap_or_else(|| "loading…".into());
            f.render_widget(Paragraph::new(msg), body);
            return;
        };
        let n = board.columns.len();
        let visible = ((body.width / MIN_COLUMN) as usize).clamp(1, n.max(1));
        if b.col < b.offset {
            b.offset = b.col;
        }
        if b.col >= b.offset + visible {
            b.offset = b.col + 1 - visible;
        }
        b.offset = b.offset.min(n.saturating_sub(visible));
        let cols =
            Layout::horizontal(vec![Constraint::Ratio(1, visible as u32); visible]).split(body);
        for (slot, ci) in (b.offset..(b.offset + visible).min(n)).enumerate() {
            let column = &board.columns[ci];
            let cards: Vec<&Card> = board
                .cards
                .iter()
                .filter(|k| k.state == column.id)
                .collect();
            let here = ci == b.col;
            let block = Block::default()
                .borders(Borders::ALL)
                .border_style(if here {
                    Style::default().fg(Color::White)
                } else {
                    Style::default().fg(Color::DarkGray)
                })
                .title(format!(" {} ({}) ", column.id, cards.len()));
            let inner = block.inner(cols[slot]);
            f.render_widget(block, cols[slot]);
            let fit = (inner.height / CARD_ROWS).max(1) as usize;
            let skip = if here {
                b.row.saturating_sub(fit - 1)
            } else {
                0
            };
            for (i, card) in cards.iter().skip(skip).take(fit).enumerate() {
                let r = Rect::new(
                    inner.x,
                    inner.y + i as u16 * CARD_ROWS,
                    inner.width,
                    (CARD_ROWS - 1).min(inner.height.saturating_sub(i as u16 * CARD_ROWS)),
                );
                let selected = here && b.cur_id == Some(card.id);
                draw_card(f, r, card, selected, show_models);
                b.hits.push((r, card.id));
            }
        }
        let help = format!(
            " ←→ column  ↑↓ card  Enter or right-click: menu  r refresh · columns {}-{} of {n}",
            b.offset + 1,
            (b.offset + visible).min(n)
        );
        f.render_widget(
            Paragraph::new(help).style(Style::default().fg(Color::DarkGray)),
            rows[1],
        );
        self.draw_menu(f, body);
    }

    fn draw_menu(&mut self, f: &mut Frame, body: Rect) {
        let Some(m) = &mut self.board.menu else {
            return;
        };
        let area = centered(body, 30, MENU.len() as u16 + 2);
        f.render_widget(Clear, area);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" Task {:04} ", m.task));
        let inner = block.inner(area);
        f.render_widget(block, area);
        m.area = area;
        m.items.clear();
        for (i, (label, _)) in MENU.iter().enumerate() {
            let r = Rect::new(inner.x, inner.y + i as u16, inner.width, 1);
            let style = if i == m.sel {
                Style::default().add_modifier(Modifier::REVERSED)
            } else {
                Style::default()
            };
            f.render_widget(Paragraph::new(format!(" {label}")).style(style), r);
            m.items.push(r);
        }
    }

    fn draw_overlay(&mut self, f: &mut Frame, area: Rect) {
        let show_models = self.rl.setup.config.show_models();
        let Some(ov) = &mut self.board.overlay else {
            return;
        };
        let w = area.width as usize;
        let (title, lines, footer): (String, Vec<Line>, &str) = match ov {
            Overlay::Prompt { kind, task, input } => {
                let title = match kind {
                    PromptKind::Feedback => format!("Feedback for task {task:04}"),
                    PromptKind::Move => format!("Move task {task:04} to"),
                    PromptKind::Reject => format!("Reject task {task:04}: say why"),
                };
                let mut lines = vec![Line::from(format!("> {}", input.text))];
                if *kind == PromptKind::Move {
                    let states: Vec<String> = self
                        .board
                        .board
                        .as_ref()
                        .map(|b| b.columns.iter().map(|c| c.id.clone()).collect())
                        .unwrap_or_default();
                    lines.push(Line::from(""));
                    lines.push(Line::from(Span::styled(
                        format!("states: {}", states.join(", ")),
                        Style::default().fg(Color::DarkGray),
                    )));
                }
                let area = centered(area, area.width.min(80), lines.len() as u16 + 2);
                f.render_widget(Clear, area);
                let block = Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" {title} "));
                let inner = block.inner(area);
                f.render_widget(block, area);
                f.render_widget(Paragraph::new(lines), inner);
                f.set_cursor_position((inner.x + 2 + input.cursor as u16, inner.y));
                return;
            }
            Overlay::Conversation {
                task,
                turns,
                open,
                sel,
                scroll,
            } => {
                let mut lines: Vec<Line> = Vec::new();
                let mut header_at = Vec::new();
                for (i, t) in turns.iter().enumerate() {
                    header_at.push(lines.len());
                    lines.extend(turn_lines(t, open[i], i == *sel, w, show_models));
                }
                if turns.is_empty() {
                    lines.push(Line::from("no dispatches yet for this task"));
                }
                let top = header_at.get(*sel).copied().unwrap_or(0) + *scroll;
                let h = area.height.saturating_sub(2) as usize;
                let top = top.min(lines.len().saturating_sub(h.min(lines.len())));
                let shown: Vec<Line> = lines.into_iter().skip(top).take(h).collect();
                (
                    format!("Conversation of task {task:04} ({} turns)", turns.len()),
                    shown,
                    "↑↓ turn  Enter collapse/expand  PgUp/PgDn scroll  Esc back",
                )
            }
            Overlay::Thread { task, entries, up } => {
                let all = thread_lines(entries, w);
                let h = area.height.saturating_sub(2) as usize;
                *up = (*up).min(all.len().saturating_sub(h));
                let end = all.len() - *up;
                let start = end.saturating_sub(h);
                (
                    format!(
                        "Status & history of task {task:04} ({})",
                        if *up == 0 {
                            "following"
                        } else {
                            "paused; End follows"
                        }
                    ),
                    all[start..end].to_vec(),
                    "↑↓ PgUp/PgDn scroll  End follow  Esc back",
                )
            }
            Overlay::Text { title, lines, up } => {
                let h = area.height.saturating_sub(2) as usize;
                let all: Vec<Line> = lines
                    .iter()
                    .flat_map(|l| wrap(l, w.max(1)))
                    .map(Line::from)
                    .collect();
                *up = (*up).min(all.len().saturating_sub(h));
                let end = all.len() - *up;
                let start = end.saturating_sub(h);
                (
                    title.clone(),
                    all[start..end].to_vec(),
                    "↑↓ PgUp/PgDn scroll  Esc back",
                )
            }
        };
        let rows = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(area);
        f.render_widget(
            Paragraph::new(format!(" {title}"))
                .style(Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)),
            rows[0],
        );
        f.render_widget(Paragraph::new(lines), rows[1]);
        f.render_widget(
            Paragraph::new(format!(" {footer}")).style(Style::default().fg(Color::DarkGray)),
            rows[2],
        );
    }
}

/// What happened to the card's model and review on the way, one short mark each: an escalation
/// (`↑sonnet`, or `↑ escalated` while models are hidden) and the floor audit's raise
/// (`audit:full`).
fn marks(c: &Card, show_models: bool) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(to) = &c.escalated_to {
        out.push(if show_models {
            format!("↑{to}")
        } else {
            "↑ escalated".to_string()
        });
    }
    if let Some(r) = &c.review_raised_to {
        out.push(format!("audit:{r}"));
    }
    out
}

fn draw_card(f: &mut Frame, r: Rect, c: &Card, selected: bool, show_models: bool) {
    let color = card_color(c.color);
    let w = r.width as usize;
    let mut title_style = Style::default().fg(color).add_modifier(Modifier::BOLD);
    if selected {
        title_style = title_style.add_modifier(Modifier::REVERSED);
    }
    let dim = Style::default().fg(Color::DarkGray);
    let mut lines = vec![
        Line::from(Span::styled(
            trunc(&format!("{:04} {}", c.id, c.title), w),
            title_style,
        )),
        Line::from(Span::styled(status_word(c), Style::default().fg(color))),
    ];
    let marks = marks(c, show_models);
    for m in &marks {
        lines.push(Line::from(Span::styled(
            trunc(m, w),
            Style::default().fg(Color::Magenta),
        )));
    }
    if c.waiting_for_human {
        lines.push(Line::from(Span::styled(
            "waiting for you",
            Style::default().fg(Color::Yellow),
        )));
    } else if let (Some(a), true) = (&c.agent, marks.is_empty()) {
        lines.push(Line::from(Span::styled(trunc(a, w), dim)));
    }
    let mut detail = Vec::new();
    if c.attempt > 0 {
        detail.push(format!("try {}", c.attempt));
    }
    if c.cost_usd > 0.0 {
        detail.push(format!("${:.2}", c.cost_usd));
    }
    if !detail.is_empty() {
        lines.push(Line::from(Span::styled(trunc(&detail.join(" "), w), dim)));
    }
    f.render_widget(Paragraph::new(lines), r);
}

fn turn_lines(
    t: &Turn,
    open: bool,
    selected: bool,
    w: usize,
    show_models: bool,
) -> Vec<Line<'static>> {
    let head = format!(
        "{} {}{} · {}{} · ${:.2} · {} in / {} out · {} tool call(s){}",
        if open { "▾" } else { "▸" },
        t.state.clone().unwrap_or_else(|| "-".into()),
        if t.attempt > 0 {
            format!(" #{}", t.attempt)
        } else {
            String::new()
        },
        t.agent.clone().unwrap_or_else(|| "-".into()),
        if show_models {
            format!(" · {}", t.model)
        } else {
            String::new()
        },
        t.cost_usd,
        t.input_tokens,
        t.output_tokens,
        t.tools.len(),
        if t.is_error { " · ERROR" } else { "" }
    );
    let mut style = Style::default().add_modifier(Modifier::BOLD);
    if t.is_error {
        style = style.fg(Color::Red);
    }
    if selected {
        style = style.add_modifier(Modifier::REVERSED);
    }
    let mut out = vec![Line::from(Span::styled(trunc(&head, w), style))];
    if open {
        let dim = Style::default().fg(Color::DarkGray);
        let mut push = |label: &str, text: &str, max: usize| {
            let lines = wrap(text, w.saturating_sub(6).max(1));
            for (i, l) in lines.iter().take(max).enumerate() {
                let tag = if i == 0 { label } else { "" };
                out.push(Line::from(vec![
                    Span::styled(format!("  {tag:<4} "), dim),
                    Span::raw(l.clone()),
                ]));
            }
            if lines.len() > max {
                out.push(Line::from(Span::styled("       …", dim)));
            }
        };
        push("user", &t.user, 6);
        push("ai", &t.assistant, 40);
        for c in &t.tools {
            let res = c.result_preview.clone().unwrap_or_default();
            push(
                "tool",
                &format!(
                    "[{}] {} → {}",
                    c.name,
                    trunc(&c.input, 120),
                    trunc(&res, 120)
                ),
                3,
            );
        }
    }
    out
}

fn thread_lines(entries: &[Entry], w: usize) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    for e in entries {
        let kind = serde_json::to_value(e.kind)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        let time =
            e.ts.split('T')
                .nth(1)
                .map_or(e.ts.as_str(), |t| t.get(..8).unwrap_or(t));
        let passed = e.refs.get("passed").and_then(|p| p.as_bool());
        let color = match e.kind {
            Kind::HumanNote => Color::Cyan,
            Kind::Error | Kind::Guard => Color::Red,
            Kind::Check if passed == Some(false) => Color::Red,
            Kind::Check => Color::Green,
            Kind::Signal if e.ref_str("signal") == Some("done") => Color::Green,
            Kind::Signal => Color::Red,
            Kind::Transition => Color::Blue,
            Kind::AttemptStarted => Color::Yellow,
            _ => Color::Gray,
        };
        out.push(Line::from(vec![
            Span::styled(format!(" {time} "), Style::default().fg(Color::DarkGray)),
            Span::styled(
                e.from.to_string(),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("  {kind}"), Style::default().fg(Color::DarkGray)),
        ]));
        for l in wrap(&e.text, w.saturating_sub(6).max(1)) {
            if !(l.is_empty() && e.text.is_empty()) {
                out.push(Line::from(format!("     {l}")));
            }
        }
    }
    if out.is_empty() {
        out.push(Line::from(" no entries yet"));
    }
    out
}

/// The newest check log of a task: the one its last check entry names, else the newest file in
/// `runs/checks` for it.
fn check_log(ws: &Workspace, id: u32) -> Option<std::path::PathBuf> {
    let named = thread::read(ws, id)
        .into_iter()
        .rev()
        .find(|e| e.kind == Kind::Check)
        .and_then(|e| e.ref_str("log").map(|p| ws.root.join(p)))
        .filter(|p| p.is_file());
    named.or_else(|| {
        let prefix = format!("{id:04}-");
        std::fs::read_dir(ws.checks_dir())
            .ok()?
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
            .map(|e| e.path())
    })
}
