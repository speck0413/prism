//! The Board view: a kanban from `board::snapshot`, cards that move live (`events::watch` makes
//! the app refresh), and a per-card menu: conversation, feedback, thread, move, approve, reject,
//! retry, run now and the check log.

use super::app::App;
use super::theme::{Look, Theme, Tok};
use super::widgets::{centered, contains, pad, trunc, wrap, Input};
use super::words::{clock_iso, count, kind_word, money, plain_state, task_ref};
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use harness_core::board::{self, Board, Card, Status};
use harness_core::conversation::{self, Turn};
use harness_core::ext::Extensions;
use harness_core::thread::{self, Delivery, Entry, Kind};
use harness_core::words as plain;
use harness_core::workspace::Workspace;
use harness_core::{actions, tasks};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

const MIN_COLUMN: u16 = 26;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Act {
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
    Add,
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

    pub fn snapshot(&self) -> Option<&Board> {
        self.board.as_ref()
    }

    /// The task the cursor is on.
    pub fn current(&self) -> Option<u32> {
        self.cur_id
    }

    /// (tasks done, tasks in all).
    pub fn progress(&self) -> (usize, usize) {
        self.board.as_ref().map_or((0, 0), |b| {
            (
                b.cards.iter().filter(|c| c.status == Status::Done).count(),
                b.cards.len(),
            )
        })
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

/// How a card looks: waiting for the person is "Needs you", the rest follows the owner's
/// colours (done green, in progress yellow, failed red, queued grey).
pub(super) fn card_look(c: &Card) -> Look {
    match c.status {
        Status::Done => Look::Done,
        Status::InProgress if c.waiting_for_human => Look::NeedsYou,
        Status::InProgress => Look::Running,
        Status::Failed => Look::Failed,
        Status::Queued => Look::Idle,
    }
}

fn status_word(c: &Card) -> &'static str {
    match card_look(c) {
        Look::NeedsYou => "Needs you",
        Look::Done => "Done",
        Look::Running => "In progress",
        Look::Failed if c.state == tasks::BLOCKED => "Blocked",
        Look::Failed => "Failed",
        Look::Idle => "Queued",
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
            KeyCode::Char('d') => self.details = !self.details,
            KeyCode::Char('r') => self.board.refresh(&self.ws),
            _ => {}
        }
    }

    pub(super) fn board_selected(&self) -> Option<u32> {
        self.board.selected()
    }

    /// Put the cursor on a task (the sidebar and the dashboard use this).
    pub(super) fn board_select(&mut self, id: u32) {
        self.board.cur_id = Some(id);
        self.board.relocate();
    }

    pub(super) fn board_add_prompt(&mut self) {
        self.prompt(PromptKind::Add, 0);
    }

    /// Tasks that wait for the person.
    pub(super) fn waiting_count(&self) -> usize {
        self.board.board.as_ref().map_or(0, |b| {
            b.cards
                .iter()
                .filter(|c| c.waiting_for_human && c.status != Status::Done)
                .count()
        })
    }

    /// `#1 Login` for the title line of an overlay.
    fn task_label(&self, id: u32) -> String {
        let title = self
            .board
            .board
            .as_ref()
            .and_then(|b| b.cards.iter().find(|c| c.id == id))
            .map(|c| c.title.clone())
            .unwrap_or_default();
        format!("{} {}", task_ref(id), title).trim().to_string()
    }

    /// The state id for what the person typed: an id, or a plain name such as "To do".
    fn state_id(&self, typed: &str) -> String {
        let typed = typed.trim();
        self.board
            .board
            .as_ref()
            .and_then(|b| {
                b.columns.iter().find(|c| {
                    c.id.eq_ignore_ascii_case(typed)
                        || plain_state(&c.id).eq_ignore_ascii_case(typed)
                })
            })
            .map_or_else(|| typed.to_string(), |c| c.id.clone())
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

    /// Why `act` does not apply to task `id`, in a plain sentence; `None` when it does.
    pub(super) fn act_block(&self, act: Act, id: u32) -> Option<&'static str> {
        let card = self
            .board
            .board
            .as_ref()
            .and_then(|b| b.cards.iter().find(|c| c.id == id))?;
        let waiting = card.waiting_for_human && card.status != Status::Done;
        match act {
            Act::Approve | Act::Reject if !waiting => {
                Some("Approve and Reject are for tasks that wait for you.")
            }
            Act::Retry if card.status != Status::Failed => {
                Some("Retry is for tasks that failed or are blocked.")
            }
            Act::RunNow if card.status != Status::Queued => {
                Some("Run now starts a task that is queued.")
            }
            _ => None,
        }
    }

    /// Whether the ribbon and the menu show `act` as available for the selected task.
    pub(super) fn act_enabled(&self, act: Act) -> bool {
        match self.board.selected() {
            Some(id) => self.act_block(act, id).is_none(),
            None => false,
        }
    }

    pub(super) fn run_act(&mut self, act: Act, id: u32) {
        if let Some(why) = self.act_block(act, id) {
            return self.set_flash(why, true);
        }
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
                    self.set_flash(
                        format!(
                            "{} approved. Next: {}.",
                            task_ref(id),
                            plain_state(&t.state)
                        ),
                        false,
                    );
                }
                Act::Retry => {
                    let t = actions::retry(&self.ws, &self.ext(), id, "")?;
                    self.set_flash(
                        format!(
                            "{} is trying again: {}.",
                            task_ref(id),
                            plain_state(&t.state)
                        ),
                        false,
                    );
                }
                Act::RunNow => {
                    actions::run_now(&self.ws, &actions::harness_exe(), id)?;
                    self.set_flash(format!("{} is running.", task_ref(id)), false);
                }
                Act::CheckLog => match check_log(&self.ws, id) {
                    Some(path) => {
                        let text = std::fs::read_to_string(&path)?;
                        self.board.overlay = Some(Overlay::Text {
                            title: format!("Check log of {}", self.task_label(id)),
                            lines: text.lines().map(String::from).collect(),
                            up: 0,
                        });
                    }
                    None => self.set_flash(format!("{} has no check log yet.", task_ref(id)), true),
                },
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.set_flash(format!("{e:#}"), true);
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
                Delivery::Session(_) => "Feedback sent. Claude has it now.".to_string(),
                Delivery::Pending => "Feedback saved. Claude reads it next run.".to_string(),
            }),
            PromptKind::Add => tasks::add(&self.ws, text, "", "standard")
                .map(|t| format!("Added {} {}.", task_ref(t.id), t.title)),
            PromptKind::Move => actions::move_to(&self.ws, &ext, id, &self.state_id(text), "")
                .map(|t| format!("{} moved to {}.", task_ref(id), plain_state(&t.state))),
            PromptKind::Reject => actions::reject(&self.ws, &ext, id, text).map(|t| {
                format!(
                    "{} sent back. Next: {}.",
                    task_ref(id),
                    plain_state(&t.state)
                )
            }),
        };
        match r {
            Ok(m) => self.set_flash(m, false),
            Err(e) => self.set_flash(format!("{e:#}"), true),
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
            KeyCode::Char('d') => self.details = !self.details,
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
        let th = self.theme;
        let rows = Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).split(area);
        let body = rows[0];
        let show_models = self.rl.setup.config.show_models();
        let details = self.details;
        let b = &mut self.board;
        let Some(board) = b.board.clone() else {
            let msg = b.error.clone().unwrap_or_else(|| "loading…".into());
            f.render_widget(Paragraph::new(format!(" {msg}")).style(th.dim()), body);
            return;
        };
        let n = board.columns.len();
        let counts: Vec<usize> = board
            .columns
            .iter()
            .map(|c| board.cards.iter().filter(|k| k.state == c.id).count())
            .collect();
        let names: Vec<String> = board.columns.iter().map(|c| plain_state(&c.id)).collect();
        // An empty column is only its name and count; the others share what is left.
        let min_w = |ci: usize| -> usize {
            if counts[ci] == 0 {
                names[ci].chars().count() + 4
            } else {
                MIN_COLUMN as usize
            }
        };
        let window = |offset: usize| -> (usize, usize) {
            let (mut last, mut sum) = (offset, 0);
            for ci in offset..n {
                let need = min_w(ci) + usize::from(ci > offset);
                if ci > offset && sum + need > body.width as usize {
                    break;
                }
                sum += need;
                last = ci;
            }
            (last, sum)
        };
        b.offset = b.offset.min(b.col).min(n.saturating_sub(1));
        while window(b.offset).0 < b.col {
            b.offset += 1;
        }
        let (last, used) = window(b.offset);
        let filled: Vec<usize> = (b.offset..=last).filter(|ci| counts[*ci] > 0).collect();
        let extra = (body.width as usize).saturating_sub(used);
        let mut x = body.x;
        for ci in b.offset..=last.min(n.saturating_sub(1)) {
            let mut w = min_w(ci);
            if let Some(pos) = filled.iter().position(|c| *c == ci) {
                w += extra / filled.len();
                if pos == filled.len() - 1 {
                    w += extra % filled.len();
                }
            }
            let w = w.min((body.x + body.width).saturating_sub(x) as usize) as u16;
            if w == 0 {
                break;
            }
            let here = ci == b.col;
            let head = format!("{} {}", names[ci], counts[ci]);
            let head_style = if here {
                th.bold(Tok::Accent).add_modifier(Modifier::UNDERLINED)
            } else if counts[ci] == 0 {
                th.dim()
            } else {
                th.bold(Tok::Text)
            };
            f.render_widget(
                Paragraph::new(trunc(&head, w as usize)).style(head_style),
                Rect::new(x, body.y, w, 1),
            );
            let cards: Vec<&Card> = board
                .cards
                .iter()
                .filter(|k| k.state == board.columns[ci].id)
                .collect();
            let avail = body.height.saturating_sub(1);
            let heights: Vec<u16> = cards
                .iter()
                .map(|c| card_lines(c, w as usize, false, show_models, details, &th).len() as u16)
                .collect();
            // Scroll so that the selected card is the last one that has to fit.
            let mut skip = 0;
            if here {
                while skip < b.row.min(cards.len().saturating_sub(1))
                    && heights[skip..=b.row.min(cards.len() - 1)]
                        .iter()
                        .sum::<u16>()
                        > avail
                {
                    skip += 1;
                }
            }
            let mut y = body.y + 1;
            for (card, h) in cards.iter().zip(&heights).skip(skip) {
                if y + h > body.y + body.height {
                    break;
                }
                let selected = here && b.cur_id == Some(card.id);
                let r = Rect::new(x, y, w, *h);
                let lines = card_lines(card, w as usize, selected, show_models, details, &th);
                let style = if selected {
                    Style::default().bg(th.c(Tok::Selected))
                } else {
                    Style::default()
                };
                f.render_widget(Paragraph::new(lines).style(style), r);
                b.hits.push((r, card.id));
                y += h;
            }
            x += w;
            if ci < last {
                for yy in body.y..body.y + body.height {
                    f.render_widget(
                        Paragraph::new("│").style(th.fg(Tok::Hairline)),
                        Rect::new(x, yy, 1, 1),
                    );
                }
                x += 1;
            }
        }
        let (offset, shown_last) = (b.offset, last);
        let reason = self
            .board
            .menu
            .as_ref()
            .and_then(|m| self.act_block(MENU[m.sel].1, m.task));
        let help = match reason {
            Some(why) => format!(" {why}"),
            None => format!(
                " ←→ column  ↑↓ task  Enter or right-click: menu  d details · columns {}-{} of {n}",
                offset + 1,
                shown_last + 1
            ),
        };
        f.render_widget(Paragraph::new(help).style(th.dim()), rows[1]);
        self.draw_menu(f, body);
    }

    fn draw_menu(&mut self, f: &mut Frame, body: Rect) {
        let th = self.theme;
        let Some(task) = self.board.menu.as_ref().map(|m| m.task) else {
            return;
        };
        let title = self.task_label(task);
        let enabled: Vec<bool> = MENU
            .iter()
            .map(|(_, a)| self.act_block(*a, task).is_none())
            .collect();
        let Some(m) = &mut self.board.menu else {
            return;
        };
        let area = centered(body, 32, MENU.len() as u16 + 2);
        f.render_widget(Clear, area);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(th.fg(Tok::Hairline))
            .title(format!(" {} ", trunc(&title, 26)))
            .title_style(th.bold(Tok::Text));
        let inner = block.inner(area);
        f.render_widget(block, area);
        m.area = area;
        m.items.clear();
        for (i, (label, _)) in MENU.iter().enumerate() {
            let r = Rect::new(inner.x, inner.y + i as u16, inner.width, 1);
            let style = match (i == m.sel, enabled[i]) {
                (true, _) => th.selected(),
                (false, true) => th.text(),
                (false, false) => th.dim(),
            };
            f.render_widget(Paragraph::new(format!(" {label}")).style(style), r);
            m.items.push(r);
        }
    }

    fn draw_overlay(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let show_models = self.rl.setup.config.show_models();
        let details = self.details;
        let label_of = |id: u32, app: &App| app.task_label(id);
        let prompt_title = match &self.board.overlay {
            Some(Overlay::Prompt { kind, task, .. }) => Some(match kind {
                PromptKind::Add => "Add a task: say what it should do".to_string(),
                PromptKind::Feedback => format!("Feedback for {}", label_of(*task, self)),
                PromptKind::Move => format!("Move {} to", label_of(*task, self)),
                PromptKind::Reject => format!("Reject {}: say why", label_of(*task, self)),
            }),
            _ => None,
        };
        let conv_label = match &self.board.overlay {
            Some(Overlay::Conversation { task, .. } | Overlay::Thread { task, .. }) => {
                label_of(*task, self)
            }
            _ => String::new(),
        };
        let states: Vec<String> = self
            .board
            .board
            .as_ref()
            .map(|b| b.columns.iter().map(|c| plain_state(&c.id)).collect())
            .unwrap_or_default();
        let Some(ov) = &mut self.board.overlay else {
            return;
        };
        let w = area.width as usize;
        let (title, lines, footer): (String, Vec<Line>, &str) = match ov {
            Overlay::Prompt { kind, input, .. } => {
                let title = prompt_title.unwrap_or_default();
                let mut lines = vec![Line::from(vec![
                    Span::styled("› ", th.fg(Tok::Accent)),
                    Span::styled(input.text.clone(), th.text()),
                ])];
                if *kind == PromptKind::Move {
                    lines.push(Line::styled(
                        format!("states: {}", states.join(", ")),
                        th.dim(),
                    ));
                }
                let area = centered(area, area.width.min(80), lines.len() as u16 + 2);
                f.render_widget(Clear, area);
                let block = Block::default()
                    .borders(Borders::ALL)
                    .border_style(th.fg(Tok::Hairline))
                    .title(format!(" {title} "))
                    .title_style(th.bold(Tok::Text));
                let inner = block.inner(area);
                f.render_widget(block, area);
                f.render_widget(Paragraph::new(lines), inner);
                f.set_cursor_position((inner.x + 2 + input.cursor as u16, inner.y));
                return;
            }
            Overlay::Conversation {
                turns,
                open,
                sel,
                scroll,
                ..
            } => {
                let mut lines: Vec<Line> = Vec::new();
                let mut header_at = Vec::new();
                for (i, t) in turns.iter().enumerate() {
                    header_at.push(lines.len());
                    lines.extend(turn_lines(
                        t,
                        open[i],
                        i == *sel,
                        w,
                        show_models,
                        details,
                        &th,
                    ));
                }
                if turns.is_empty() {
                    lines.push(Line::styled(
                        " Nothing has run for this task yet.",
                        th.dim(),
                    ));
                }
                let top = header_at.get(*sel).copied().unwrap_or(0) + *scroll;
                let h = area.height.saturating_sub(3) as usize;
                let top = top.min(lines.len().saturating_sub(h.min(lines.len())));
                let shown: Vec<Line> = lines.into_iter().skip(top).take(h).collect();
                (
                    format!(
                        "Conversation · {conv_label} · {}",
                        count(turns.len(), "step", "steps")
                    ),
                    shown,
                    "↑↓ step  Enter open or close  d details  PgUp/PgDn scroll  Esc back",
                )
            }
            Overlay::Thread { entries, up, .. } => {
                let all = thread_lines(entries, w, &th, details);
                let h = area.height.saturating_sub(3) as usize;
                *up = (*up).min(all.len().saturating_sub(h));
                let end = all.len() - *up;
                let start = end.saturating_sub(h);
                (
                    format!(
                        "Status and history · {conv_label} ({})",
                        if *up == 0 {
                            "live"
                        } else {
                            "paused; End goes live"
                        }
                    ),
                    all[start..end].to_vec(),
                    "↑↓ PgUp/PgDn scroll  End live  d details  Esc back",
                )
            }
            Overlay::Text { title, lines, up } => {
                let h = area.height.saturating_sub(3) as usize;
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
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(area);
        f.render_widget(
            Paragraph::new(format!(" {title}")).style(th.bold(Tok::Text)),
            rows[0],
        );
        f.render_widget(
            Paragraph::new("─".repeat(w)).style(th.fg(Tok::Hairline)),
            rows[1],
        );
        f.render_widget(Paragraph::new(lines), rows[2]);
        f.render_widget(
            Paragraph::new(format!(" {footer}")).style(th.dim()),
            rows[3],
        );
    }
}

/// What happened on the way, in plain words: a stronger model was used (and which, while model
/// choices are shown), and the extra review the floor audit asked for (details only).
fn marks(c: &Card, show_models: bool, details: bool) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(to) = &c.escalated_to {
        out.push(if show_models {
            format!("↑ Stronger model ({to})")
        } else {
            "↑ Stronger model".to_string()
        });
    }
    if c.review_raised_to.is_some() && details {
        out.push("Extra review".to_string());
    }
    out
}

/// A card is two or three dense lines: the edge, number and title; the status in its colour
/// (and the reason when it needs you); the marks and small facts.
fn card_lines(
    c: &Card,
    w: usize,
    selected: bool,
    show_models: bool,
    details: bool,
    th: &Theme,
) -> Vec<Line<'static>> {
    let look = card_look(c);
    let bg = |s: Style| {
        if selected {
            s.bg(th.c(Tok::Selected))
        } else {
            s
        }
    };
    let mut title = vec![
        Span::styled("▌", bg(th.fg(look.edge()))),
        Span::styled(
            trunc(
                &format!("{} {}", task_ref(c.id), c.title),
                w.saturating_sub(1),
            ),
            bg(th.bold(Tok::Text)),
        ),
    ];
    if selected {
        let used: usize = title.iter().map(|s| s.content.chars().count()).sum();
        title.push(Span::styled(
            " ".repeat(w.saturating_sub(used)),
            bg(th.text()),
        ));
    }
    // The step is the plain word of what it is doing; Needs you adds the reason.
    let word = match look {
        Look::Running => plain_state(&c.state),
        Look::NeedsYou => format!("{}: approval", status_word(c)),
        _ => status_word(c).to_string(),
    };
    let status = trunc(&format!("  {} {}", look.glyph(), word), w);
    let mut lines = vec![
        Line::from(title),
        Line::from(Span::styled(
            if selected { pad(&status, w) } else { status },
            bg(th.bold(look.tok())),
        )),
    ];
    let mut facts: Vec<(String, Tok)> = marks(c, show_models, details)
        .into_iter()
        .map(|m| (m, Tok::Usage))
        .collect();
    if let (Some(a), true) = (&c.agent, details) {
        facts.push((plain::actor(a).to_string(), Tok::Secondary));
    }
    if let (Some(m), true) = (&c.model, show_models) {
        facts.push((m.clone(), Tok::Secondary));
    }
    if c.attempt > 1 {
        facts.push((format!("Attempt {}", c.attempt), Tok::Secondary));
    }
    if c.cost_usd > 0.0 {
        facts.push((money(c.cost_usd), Tok::Secondary));
    }
    if !facts.is_empty() {
        let mut spans = vec![Span::styled("  ", bg(th.dim()))];
        let mut used = 2;
        for (i, (t, tok)) in facts.iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled(" · ", bg(th.dim())));
                used += 3;
            }
            let t = trunc(t, w.saturating_sub(used));
            used += t.chars().count();
            spans.push(Span::styled(t, bg(th.fg(*tok))));
        }
        if selected {
            spans.push(Span::styled(
                " ".repeat(w.saturating_sub(used)),
                bg(th.dim()),
            ));
        }
        lines.push(Line::from(spans));
    }
    lines
}

fn turn_lines(
    t: &Turn,
    open: bool,
    selected: bool,
    w: usize,
    show_models: bool,
    details: bool,
    th: &Theme,
) -> Vec<Line<'static>> {
    let step = t.state.as_deref().map_or("Step".to_string(), plain_state);
    let mut head = format!(
        " {} {}{} · {}{}",
        if open { "▾" } else { "▸" },
        step,
        if t.attempt > 1 {
            format!(" (attempt {})", t.attempt)
        } else {
            String::new()
        },
        money(t.cost_usd),
        if t.is_error { " · Failed" } else { "" }
    );
    if details {
        head.push_str(&format!(
            " · {} · {}{} in / {} out · {}",
            plain::actor(t.agent.as_deref().unwrap_or("-")),
            if show_models {
                format!("{} · ", t.model)
            } else {
                String::new()
            },
            t.input_tokens,
            t.output_tokens,
            count(t.tools.len(), "tool call", "tool calls")
        ));
    }
    let mut style = th.bold(if t.is_error { Tok::Error } else { Tok::Text });
    if selected {
        style = style.bg(th.c(Tok::Selected));
    }
    let mut out = vec![Line::from(Span::styled(pad(&trunc(&head, w), w), style))];
    if open {
        let dim = th.dim();
        let mut push = |label: &str, text: &str, max: usize| {
            let lines = wrap(text, w.saturating_sub(10).max(1));
            for (i, l) in lines.iter().take(max).enumerate() {
                let tag = if i == 0 { label } else { "" };
                out.push(Line::from(vec![
                    Span::styled(format!("   {tag:<6} "), dim),
                    Span::styled(l.clone(), th.text()),
                ]));
            }
            if lines.len() > max {
                out.push(Line::from(Span::styled("          …", dim)));
            }
        };
        if details {
            push("Prompt", &t.user, 6);
            push("Reply", &t.assistant, 40);
        } else {
            let reply: Vec<&str> = t
                .assistant
                .lines()
                .filter(|l| !l.trim_start().starts_with("SIGNAL:"))
                .collect();
            let reply = reply.join("\n");
            let reply = reply.trim();
            let done = t.assistant.contains("SIGNAL: done");
            let fallback = if done { "Finished." } else { "(no message)" };
            push(
                "Claude",
                if reply.is_empty() { fallback } else { reply },
                40,
            );
        }
        if !t.tools.is_empty() {
            push("Tools", &count(t.tools.len(), "tool call", "tool calls"), 1);
        }
        if details {
            for c in &t.tools {
                let res = c.result_preview.clone().unwrap_or_default();
                push(
                    "Tool",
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
    }
    out
}

/// System-written text names workflow states by id ("redteam attempt 1"); say them in words.
fn plainify(text: &str) -> String {
    text.split(' ')
        .map(|w| {
            let bare = w.trim_matches(|c: char| !c.is_alphanumeric());
            if matches!(bare, "red" | "green" | "redteam" | "review") {
                w.replace(bare, &plain_state(bare))
            } else {
                w.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn thread_lines(
    entries: &[Entry],
    w: usize,
    th: &Theme,
    details: bool,
) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    for e in entries {
        let time = clock_iso(&e.ts);
        let passed = e.refs.get("passed").and_then(|p| p.as_bool());
        let tok = match e.kind {
            Kind::HumanNote => Tok::Accent,
            Kind::Error | Kind::Guard => Tok::Error,
            Kind::Check if passed == Some(false) => Tok::Error,
            Kind::Check => Tok::Ok,
            Kind::Signal if e.ref_str("signal") == Some("done") => Tok::Ok,
            Kind::Signal => Tok::Error,
            Kind::Transition => Tok::Accent,
            Kind::AttemptStarted => Tok::Running,
            _ => Tok::Secondary,
        };
        let who = plain::actor(&e.from);
        let mut head = vec![Span::styled(format!(" {time} "), th.dim())];
        if e.kind == Kind::HumanNote {
            head.push(Span::styled(format!("{who} left a note"), th.bold(tok)));
        } else {
            head.push(Span::styled(who.to_string(), th.bold(tok)));
            head.push(Span::styled(format!("  {}", kind_word(e.kind)), th.dim()));
        }
        if details {
            head.push(Span::styled(
                format!("  [{} · {:?}]", e.from, e.kind),
                th.dim(),
            ));
        }
        out.push(Line::from(head));
        // A move names its steps in plain words instead of the state ids.
        let mut text = if e.kind == Kind::HumanNote {
            e.text.clone()
        } else {
            plainify(&e.text)
        };
        if e.kind == Kind::Signal && !details {
            let kept: Vec<&str> = text
                .lines()
                .filter(|l| !l.trim_start().starts_with("SIGNAL:"))
                .collect();
            text = kept.join(" ");
            if text.trim().is_empty() {
                text = if e.ref_str("signal") == Some("done") {
                    "Finished.".to_string()
                } else {
                    "Could not finish.".to_string()
                };
            }
        }
        if e.kind == Kind::Transition {
            if let (Some(from), Some(to)) = (e.ref_str("from"), e.ref_str("to")) {
                let moved = format!("{} → {}", plain_state(from), plain_state(to));
                text = if text.is_empty() {
                    moved
                } else {
                    format!("{moved}: {text}")
                };
            }
        }
        for l in wrap(&text, w.saturating_sub(6).max(1)) {
            if !(l.is_empty() && text.is_empty()) {
                out.push(Line::styled(format!("     {l}"), th.text()));
            }
        }
    }
    if out.is_empty() {
        out.push(Line::styled(" Nothing has happened yet.", th.dim()));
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
