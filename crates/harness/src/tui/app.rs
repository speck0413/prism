//! The application state and its event seam: keys, mouse events and background messages go in,
//! a frame comes out. The terminal loop (`mod.rs`) and the tests drive exactly the same methods.
//! Everything that is not drawing goes through `harness-core`.

use super::board::BoardState;
use super::chat::Chat;
use super::context_view::ContextState;
use super::runs::RunsState;
use super::setup_view::SetupState;
use super::widgets::contains;
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind};
use harness_core::breakdown::Breakdown;
use harness_core::events::{self, WsEvent};
use harness_core::reload::{Item, Reloadable};
use harness_core::stream::Event;
use harness_core::workspace::Workspace;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use std::collections::BTreeSet;
use std::sync::mpsc::{channel, Receiver, Sender};
#[cfg(test)]
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Chat,
    Board,
    Runs,
    Context,
    Setup,
}

impl View {
    pub const ALL: [View; 5] = [
        View::Chat,
        View::Board,
        View::Runs,
        View::Context,
        View::Setup,
    ];

    pub fn title(self) -> &'static str {
        match self {
            View::Chat => "Chat",
            View::Board => "Board",
            View::Runs => "Runs",
            View::Context => "Context",
            View::Setup => "Setup",
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|v| *v == self).unwrap_or(0)
    }
}

/// The lists of the Setup view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Mcp,
    Agents,
    Skills,
    Extensions,
    Workflows,
    Models,
    Memory,
    /// Display options: the "show model choices" toggle.
    Options,
}

/// Something the terminal loop must do for the app because it needs the whole terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    SignIn,
}

/// What background threads tell the app.
pub enum Msg {
    Session {
        gen: u64,
        event: Event,
    },
    SessionEnded {
        gen: u64,
    },
    Ws(WsEvent),
    /// `claude auth status`: logged in or not; `None` when it could not be asked.
    Auth(Option<bool>),
    Context(u64, Result<Box<Breakdown>, String>),
    Hints(Vec<(String, String)>),
    /// The router's answer for the message(s) that waited for it.
    Routed(Result<harness_core::auto::Routed, String>),
}

pub(super) struct Flash {
    pub text: String,
    pub error: bool,
}

pub struct App {
    pub(super) ws: Workspace,
    pub(super) rl: Reloadable,
    pub(super) tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub(super) view: View,
    auth_checked: bool,
    pub(super) signed_in: Option<bool>,
    pub(super) flash: Option<Flash>,
    effect: Option<Effect>,
    /// Reloadable items whose files changed since they were last loaded.
    pub(super) pending_reload: BTreeSet<String>,
    pub(super) chat: Chat,
    pub(super) board: BoardState,
    pub(super) runs: RunsState,
    pub(super) context: ContextState,
    pub(super) setup: SetupState,
    tab_rects: Vec<(Rect, View)>,
    pub quit: bool,
}

impl App {
    pub fn new(ws: Workspace) -> Result<App> {
        harness_core::context::expose_binary_on_path()?;
        let rl = Reloadable::load(&ws)?;
        let (tx, rx) = channel();
        let mut app = App {
            chat: Chat::new(harness_core::auto::is_auto(&rl.setup.config.model)),
            board: BoardState::default(),
            runs: RunsState::default(),
            context: ContextState::default(),
            setup: SetupState::default(),
            ws,
            rl,
            tx,
            rx,
            view: View::Chat,
            auth_checked: false,
            signed_in: None,
            flash: None,
            effect: None,
            pending_reload: BTreeSet::new(),
            tab_rects: Vec::new(),
            quit: false,
        };
        app.refresh_model();
        app.board.refresh(&app.ws);
        app.runs.refresh(&app.ws);
        app.setup.refresh(&app.ws, &app.rl);
        // Subscribe before anything can change, so no change is missed.
        let changes = events::watch(&app.ws);
        let tx = app.tx.clone();
        std::thread::spawn(move || {
            for e in changes {
                if tx.send(Msg::Ws(e)).is_err() {
                    return;
                }
            }
        });
        app.check_auth();
        app.refresh_hints();
        Ok(app)
    }

    // ------------------------------------------------------------ queries (tests, status)

    #[cfg(test)]
    pub fn view(&self) -> View {
        self.view
    }

    #[cfg(test)]
    pub fn auth_known(&self) -> bool {
        self.auth_checked
    }

    #[cfg(test)]
    pub fn signed_in(&self) -> Option<bool> {
        self.signed_in
    }

    #[cfg(test)]
    pub fn chat_busy(&self) -> bool {
        self.chat.busy()
    }

    /// The state a card is in on the board as last loaded.
    #[cfg(test)]
    pub fn card_state(&self, id: u32) -> Option<String> {
        self.board.card_state(id)
    }

    pub fn flash_error(&mut self, text: &str) {
        self.set_flash(text, true);
    }

    pub fn take_effect(&mut self) -> Option<Effect> {
        self.effect.take()
    }

    pub fn select_section(&mut self, s: Section) {
        self.setup_select(s);
    }

    pub(super) fn set_flash(&mut self, text: impl Into<String>, error: bool) {
        self.flash = Some(Flash {
            text: text.into(),
            error,
        });
    }

    // ------------------------------------------------------------ messages

    /// Apply every message that has arrived.
    pub fn drain(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            self.apply(m);
        }
    }

    #[cfg(test)]
    /// Block until one message arrives (or `d` passes), apply it, and say whether one came.
    pub fn wait_msg(&mut self, d: Duration) -> bool {
        match self.rx.recv_timeout(d) {
            Ok(m) => {
                self.apply(m);
                true
            }
            Err(_) => false,
        }
    }

    fn apply(&mut self, m: Msg) {
        match m {
            Msg::Session { gen, event } => self.chat_event(gen, event),
            Msg::SessionEnded { gen } => self.chat_ended(gen),
            Msg::Ws(e) => self.on_ws(e),
            Msg::Auth(r) => {
                self.auth_checked = true;
                self.signed_in = r;
            }
            Msg::Context(id, r) => self.context.arrived(id, r),
            Msg::Hints(h) => self.chat_hints(h),
            Msg::Routed(r) => self.chat_routed(r),
        }
    }

    fn on_ws(&mut self, e: WsEvent) {
        match e {
            WsEvent::TaskChanged { .. } => self.board.refresh(&self.ws),
            WsEvent::ThreadAppended { id, entries } => {
                self.board.refresh(&self.ws);
                self.board.thread_appended(id, entries);
            }
            WsEvent::DispatchRecorded { .. } => self.runs.refresh(&self.ws),
            WsEvent::SessionEvent { .. } => {}
            WsEvent::ReloadNeeded { items } => {
                self.pending_reload.extend(items);
                self.setup.refresh(&self.ws, &self.rl);
            }
            WsEvent::ContextChanged => {
                self.context.stale = true;
                if self.view == View::Context {
                    self.request_context();
                }
            }
        }
    }

    // ------------------------------------------------------------ sign-in

    fn claude_bin(&self) -> Option<String> {
        let cli = self
            .rl
            .setup
            .config
            .backends
            .get("claude")
            .and_then(|b| b.cli.clone());
        harness_core::claude::cli::resolve(cli.as_deref().unwrap_or("latest")).ok()
    }

    /// Ask `claude auth status --json` in the background; the answer arrives as `Msg::Auth`.
    pub fn check_auth(&mut self) {
        let tx = self.tx.clone();
        let bin = self.claude_bin();
        std::thread::spawn(move || {
            let logged_in = bin.and_then(|bin| {
                let out = std::process::Command::new(bin)
                    .args(["auth", "status", "--json"])
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .output()
                    .ok()?;
                super::parse_logged_in(&String::from_utf8_lossy(&out.stdout))
            });
            let _ = tx.send(Msg::Auth(logged_in));
        });
    }

    /// The command `claude auth login` as the terminal loop runs it.
    pub fn login_command(&self) -> Option<std::process::Command> {
        let mut c = std::process::Command::new(self.claude_bin()?);
        c.args(["auth", "login"]);
        Some(c)
    }

    // ------------------------------------------------------------ reload and hints

    /// Re-read workspace items (like `/reload`), report what changed, and restart the live
    /// session when it must.
    pub(super) fn reload(&mut self, items: &[Item]) {
        match self.rl.reload(items) {
            Ok(report) => {
                for c in &report.changes {
                    self.chat_note(format!("reloaded {}: {}", c.item.name(), c.summary));
                }
                for w in &report.warnings {
                    self.chat_note(format!("warning: {w}"));
                }
                if report.changes.is_empty() {
                    self.chat_note("nothing changed".to_string());
                }
                for i in items {
                    self.pending_reload.remove(i.name());
                }
                if report.restart {
                    self.chat_note(format!(
                        "restarting the session ({} changed): it resumes with the new settings, which costs one uncached turn",
                        report.reasons.join(", ")
                    ));
                    self.chat_restart_when_idle();
                }
                self.refresh_model();
                self.setup.refresh(&self.ws, &self.rl);
                let n = report.changes.len();
                self.set_flash(
                    if n == 0 {
                        "reloaded: nothing changed".to_string()
                    } else {
                        format!("reloaded {n} item(s)")
                    },
                    false,
                );
            }
            Err(e) => self.set_flash(format!("error: {e:#}"), true),
        }
    }

    /// Count the advisor's recommendations in the background.
    pub(super) fn refresh_hints(&self) {
        let (tx, ws, config) = (
            self.tx.clone(),
            self.ws.clone(),
            self.rl.setup.config.clone(),
        );
        std::thread::spawn(move || {
            let models = harness_core::models::Models::new(&config);
            let hints =
                harness_core::advisor::advise(&ws, &config, &models, None).unwrap_or_default();
            let _ = tx.send(Msg::Hints(
                hints.into_iter().map(|h| (h.key(), h.line())).collect(),
            ));
        });
    }

    // ------------------------------------------------------------ keys

    pub fn on_key(&mut self, k: KeyEvent) {
        if k.kind == KeyEventKind::Release {
            return;
        }
        self.flash = None;
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('q') {
            self.quit = true;
            return;
        }
        if !self.modal() {
            if let Some(v) = view_for_key(k, self.view != View::Chat) {
                self.switch(v);
                return;
            }
            if self.view != View::Chat {
                match k.code {
                    KeyCode::Tab => return self.switch(self.step(1)),
                    KeyCode::BackTab => return self.switch(self.step(-1)),
                    _ => {}
                }
            }
            let plain = !k
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
            let nothing_typed = self.view != View::Chat || self.chat.input.is_empty();
            if plain
                && nothing_typed
                && self.signed_in == Some(false)
                && matches!(k.code, KeyCode::Char('S' | 's'))
            {
                self.effect = Some(Effect::SignIn);
                return;
            }
        } else if let Some(v) = view_for_key(k, false) {
            // Function keys and Alt+number leave any prompt.
            self.switch(v);
            return;
        }
        match self.view {
            View::Chat => self.chat_key(k),
            View::Board => self.board_key(k),
            View::Runs => self.runs_key(k),
            View::Context => self.context_key(k),
            View::Setup => self.setup_key(k),
        }
    }

    /// True while a prompt, menu or confirmation owns the keys.
    fn modal(&self) -> bool {
        match self.view {
            View::Chat => self.chat.confirm_interrupt,
            View::Board => self.board.modal(),
            View::Setup => self.setup.modal(),
            _ => false,
        }
    }

    fn step(&self, d: i32) -> View {
        let n = View::ALL.len() as i32;
        View::ALL[((self.view.index() as i32 + d).rem_euclid(n)) as usize]
    }

    pub(super) fn switch(&mut self, v: View) {
        self.view = v;
        match v {
            View::Board => self.board.refresh(&self.ws),
            View::Runs => self.runs.refresh(&self.ws),
            View::Context => {
                if self.context.result.is_none() || self.context.stale {
                    self.request_context();
                }
            }
            View::Setup => self.setup.refresh(&self.ws, &self.rl),
            View::Chat => {}
        }
    }

    // ------------------------------------------------------------ mouse

    pub fn on_mouse(&mut self, m: MouseEvent) {
        if let MouseEventKind::Down(crossterm::event::MouseButton::Left) = m.kind {
            if let Some((_, v)) = self
                .tab_rects
                .iter()
                .find(|(r, _)| contains(*r, m.column, m.row))
                .copied()
            {
                self.switch(v);
                return;
            }
        }
        match self.view {
            View::Board => self.board_mouse(m),
            View::Chat => self.chat_mouse(m),
            _ => {}
        }
    }

    // ------------------------------------------------------------ drawing

    pub fn draw(&mut self, f: &mut Frame) {
        let banner = u16::from(self.signed_in == Some(false));
        let rows = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(banner),
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(f.area());
        self.draw_tabs(f, rows[0]);
        if banner > 0 {
            f.render_widget(
                Paragraph::new(" Not signed in to Claude. Press S to sign in.").style(
                    Style::default()
                        .fg(Color::White)
                        .bg(Color::Red)
                        .add_modifier(Modifier::BOLD),
                ),
                rows[1],
            );
        }
        match self.view {
            View::Chat => self.draw_chat(f, rows[2]),
            View::Board => self.draw_board(f, rows[2]),
            View::Runs => self.draw_runs(f, rows[2]),
            View::Context => self.draw_context(f, rows[2]),
            View::Setup => self.draw_setup(f, rows[2]),
        }
        self.draw_flash(f, rows[3]);
        self.draw_status(f, rows[4]);
    }

    fn draw_tabs(&mut self, f: &mut Frame, area: Rect) {
        self.tab_rects.clear();
        let mut spans = Vec::new();
        let mut x = area.x;
        for (i, v) in View::ALL.iter().enumerate() {
            let label = format!(" {} {} ", i + 1, v.title());
            let w = label.chars().count() as u16;
            self.tab_rects.push((Rect::new(x, area.y, w, 1), *v));
            let style = if *v == self.view {
                Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            };
            spans.push(Span::styled(label, style));
            spans.push(Span::raw(" "));
            x += w + 1;
        }
        spans.push(Span::styled(
            "  F1-F5 / Alt+1-5 switch · Ctrl+Q quits",
            Style::default().fg(Color::DarkGray),
        ));
        f.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn draw_flash(&self, f: &mut Frame, area: Rect) {
        let (text, style) = if self.chat.confirm_interrupt && self.view == View::Chat {
            (
                "Interrupt the running turn? (y/n)".to_string(),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )
        } else if let Some(fl) = &self.flash {
            (
                fl.text.clone(),
                Style::default().fg(if fl.error { Color::Red } else { Color::Green }),
            )
        } else {
            (String::new(), Style::default())
        };
        f.render_widget(Paragraph::new(format!(" {text}")).style(style), area);
    }

    fn draw_status(&self, f: &mut Frame, area: Rect) {
        let auth = match self.signed_in {
            Some(true) => "signed in",
            Some(false) => "NOT signed in",
            None => "sign-in ?",
        };
        let reload = if self.pending_reload.is_empty() {
            "reload: ok".to_string()
        } else {
            format!(
                "reload pending: {}",
                self.pending_reload
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(",")
            )
        };
        let text = format!(
            " model {} | {} | ${:.2} | advice {} | {} | watch on, {}",
            self.chat.model_label(self.rl.setup.config.show_models()),
            self.chat.context_label(),
            self.chat.cost,
            self.chat.hint_count,
            auth,
            reload
        );
        f.render_widget(
            Paragraph::new(text).style(Style::default().fg(Color::Black).bg(Color::Gray)),
            area,
        );
    }
}

/// The view a function key (or Alt+number, or a bare number outside the chat) selects.
fn view_for_key(k: KeyEvent, bare_digits: bool) -> Option<View> {
    let by_digit = |c: char| {
        c.to_digit(10)
            .filter(|d| (1..=5).contains(d))
            .map(|d| View::ALL[d as usize - 1])
    };
    match k.code {
        KeyCode::F(n) if (1..=5).contains(&n) => Some(View::ALL[n as usize - 1]),
        KeyCode::Char(c) if k.modifiers.contains(KeyModifiers::ALT) => by_digit(c),
        KeyCode::Char(c) if bare_digits && k.modifiers.is_empty() => by_digit(c),
        _ => None,
    }
}
