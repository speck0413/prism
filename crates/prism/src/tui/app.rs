//! The application state and its event seam: keys, mouse events and background messages go in,
//! a frame comes out. The terminal loop (`mod.rs`) and the tests drive exactly the same methods.
//! Everything that is not drawing goes through `prism-core`.

use super::chat::Chat;
use super::context_view::ContextState;
use super::dashboard::DashState;
use super::runs::RunsState;
use super::setup_view::SetupState;
use super::theme::Theme;
use super::widgets::{contains, Input};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind};
use prism_core::api::{self, Attached, LocalWorkspace};
use prism_core::breakdown::Breakdown;
use prism_core::events::WsEvent;
use prism_core::registry::Registry;
use prism_core::reload::{Item, Reloadable};
use prism_core::remote::Remote;
use prism_core::stream::Event;
use prism_core::workspace::Workspace;
use ratatui::layout::Rect;
use std::collections::BTreeSet;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
#[cfg(all(test, unix))]
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Dashboard,
    Chat,
    Runs,
    Settings,
}

impl View {
    pub const ALL: [View; 4] = [View::Dashboard, View::Chat, View::Runs, View::Settings];

    fn index(self) -> usize {
        Self::ALL.iter().position(|v| *v == self).unwrap_or(0)
    }
}

/// The tabs of the bottom panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Context,
    Logs,
}

impl Panel {
    pub const ALL: [Panel; 2] = [Panel::Context, Panel::Logs];

    pub fn title(self) -> &'static str {
        match self {
            Panel::Context => "Context use",
            Panel::Logs => "Logs",
        }
    }
}

/// The ribbon-like tab row: which group of commands the command row shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ribbon {
    Home,
    View,
    Settings,
}

impl Ribbon {
    pub const ALL: [Ribbon; 3] = [Ribbon::Home, Ribbon::View, Ribbon::Settings];

    pub fn title(self) -> &'static str {
        match self {
            Ribbon::Home => "Home",
            Ribbon::View => "View",
            Ribbon::Settings => "Settings",
        }
    }
}

/// Everything the ribbon, the palette and the menus can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Go(View),
    ShowPanel(Panel),
    TogglePanel,
    ToggleTheme,
    ToggleModels,
    ToggleDetails,
    ReloadAll,
    Section(Section),
    /// Open a workspace on another computer.
    OpenRemote,
    Quit,
}

/// A click target recorded while drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Hit {
    Ribbon(Ribbon),
    Cmd(Cmd),
    Panel(Panel),
}

/// The Ctrl+K command search.
pub(super) struct Palette {
    pub input: Input,
    pub sel: usize,
}

/// A line of the Ctrl+K search.
pub(super) enum PItem {
    Cmd(&'static super::commands::CmdDef),
}

pub(super) enum Target {
    Cmd(Cmd),
}

impl PItem {
    pub fn label(&self) -> &str {
        match self {
            PItem::Cmd(d) => d.label,
        }
    }

    /// The dim left column: where the command lives.
    pub fn group(&self) -> &'static str {
        match self {
            PItem::Cmd(d) => d.ribbon.title(),
        }
    }

    pub fn key(&self) -> &'static str {
        match self {
            PItem::Cmd(d) => d.key,
        }
    }

    fn target(&self) -> Target {
        match self {
            PItem::Cmd(d) => Target::Cmd(d.cmd),
        }
    }
}

/// The lists of the Setup view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// "Check setup": what works and the one thing to do about each problem.
    Checkup,
    Mcp,
    Agents,
    Skills,
    Extensions,
    Models,
    Memory,
    /// Display options: the "show model choices" toggle.
    Options,
    /// This computer's web app, and how another computer controls this one.
    Remote,
    /// The models that read attached documents on this computer.
    DocModels,
}

/// Something the terminal loop must do for the app because it needs the whole terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    SignIn,
    /// Open another local workspace (a folder path) in this terminal.
    Open(String),
    /// Open `host:path`, saying what is wrong when it cannot be.
    OpenRemote {
        host: String,
        path: String,
    },
    /// Open it even though claude is missing or signed out there (only chat needs it).
    OpenRemoteAnyway {
        host: String,
        path: String,
    },
    /// Copy this binary to the host, then try again.
    InstallRemote {
        host: String,
    },
    /// Run a Remote access recipe's command (by id) with the terminal handed over.
    RunCommand(String),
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
    /// The chat on a remote host attached (an empty error: no session is running there).
    Attached(u64, Result<Attached, String>),
    /// A line of a run going on in the background.
    RunLine(String),
    /// A run (started, or a stopped one answered) ended: how.
    RunAnswered(Result<prism_core::run::Outcome, String>),
    /// Auto's router answered for the held message of this number.
    Routed(u64, Option<prism_core::autoroute::Decision>),
    /// The planner answered a Plan-mode message.
    Planned(Result<prism_core::plan::ChatReply, String>),
    /// The chat's model wrote a handoff note (`here` or `new`).
    HandoffNote(String, Result<String, String>),
}

pub(super) struct Flash {
    pub text: String,
    pub error: bool,
}

pub struct App {
    pub(super) ws: Workspace,
    /// The workspace as the views see it: a folder here, or one on another computer.
    pub(super) api: Arc<dyn api::Workspace>,
    /// How remote workspaces are reached and retried.
    pub remote: Remote,
    pub(super) connect: Option<super::remote::Connect>,
    pub(super) link: super::remote::LinkWatch,
    pub(super) rl: Reloadable,
    pub(super) tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub(super) view: View,
    auth_checked: bool,
    pub(super) signed_in: Option<bool>,
    pub(super) flash: Option<Flash>,
    pub(super) effect: Option<Effect>,
    /// Reloadable items whose files changed since they were last loaded.
    pub(super) pending_reload: BTreeSet<String>,
    /// The app wrote the memory file itself until this moment (B-14): not an outside change.
    pub(super) own_memory_until: Option<std::time::Instant>,
    pub(super) chat: Chat,
    pub(super) runs: RunsState,
    pub(super) context: ContextState,
    pub(super) setup: SetupState,
    pub(super) dash: DashState,
    pub(super) registry: Registry,
    pub(super) theme: Theme,
    pub(super) ribbon: Ribbon,
    pub(super) panel: Panel,
    pub(super) panel_open: bool,
    pub(super) panel_focus: bool,
    pub(super) logs_up: usize,
    /// Raw details (ids, prompts, tokens, formulas) shown beside the plain words.
    pub(super) details: bool,
    pub(super) palette: Option<Palette>,
    pub(super) hits: Vec<(Rect, Hit)>,
    pub(super) frame_no: usize,
    pub quit: bool,
}

impl App {
    pub fn new(ws: Workspace) -> Result<App> {
        Self::with_registry(ws, Registry::user())
    }

    /// An app whose dashboard reads `registry` (tests use a temporary one).
    pub fn with_registry(ws: Workspace, registry: Registry) -> Result<App> {
        let api = LocalWorkspace::shared(ws.clone());
        Self::with_api(ws, api, Remote::default(), registry, false)
    }

    /// An app for a workspace on another computer. The board, chat, runs, context and Settings
    /// all come over the connection (`api`); nothing about that workspace is read from, or kept
    /// in, a folder on this machine. The path below only names where local defaults would point
    /// and is never created.
    pub fn remote(api: Arc<dyn api::Workspace>, remote: Remote, registry: Registry) -> Result<App> {
        let dir = prism_core::registry::state_dir().join("no-local-workspace");
        let ws = Workspace::at(&dir);
        Self::with_api(ws, api, remote, registry, true)
    }

    fn with_api(
        ws: Workspace,
        api: Arc<dyn api::Workspace>,
        remote: Remote,
        registry: Registry,
        hosted: bool,
    ) -> Result<App> {
        prism_core::context::expose_binary_on_path()?;
        let rl = if hosted {
            Reloadable::defaults(&ws)
        } else {
            Reloadable::load(&ws)?
        };
        let (tx, rx) = channel();
        let mut app = App {
            chat: Chat::new(),
            runs: RunsState::default(),
            context: ContextState::default(),
            setup: SetupState::default(),
            ws,
            api,
            remote,
            connect: None,
            link: Default::default(),
            rl,
            tx,
            rx,
            view: View::Chat,
            dash: DashState::default(),
            registry,
            theme: Theme::detect(),
            ribbon: Ribbon::Home,
            panel: Panel::Context,
            panel_open: false,
            panel_focus: false,
            logs_up: 0,
            details: false,
            palette: None,
            hits: Vec::new(),
            frame_no: 0,
            auth_checked: false,
            signed_in: None,
            flash: None,
            effect: None,
            pending_reload: BTreeSet::new(),
            own_memory_until: None,
            quit: false,
        };
        app.refresh_model();
        app.runs.refresh(&*app.api);
        app.setup.refresh(&*app.api);
        app.dash.refresh(&app.registry, &*app.api, app.signed_in);
        // Several workspaces are known: start on the dashboard.
        if app.dash.others() > 0 {
            app.view = View::Dashboard;
        }
        // Subscribe before anything can change, so no change is missed.
        let changes = app.api.watch();
        let tx = app.tx.clone();
        std::thread::spawn(move || {
            for e in changes {
                if tx.send(Msg::Ws(e)).is_err() {
                    return;
                }
            }
        });
        if app.api.is_remote() {
            let api = app.api.clone();
            std::thread::spawn(move || api.prepare_reload());
            app.view = View::Chat;
            app.chat_attach_existing();
        } else {
            app.check_auth();
            app.refresh_hints();
        }
        Ok(app)
    }

    // ------------------------------------------------------------ queries (tests, status)

    #[cfg(all(test, unix))]
    pub fn view(&self) -> View {
        self.view
    }

    #[cfg(all(test, unix))]
    pub fn auth_known(&self) -> bool {
        self.auth_checked
    }

    #[cfg(all(test, unix))]
    pub fn signed_in(&self) -> Option<bool> {
        self.signed_in
    }

    #[cfg(all(test, unix))]
    pub fn chat_input(&self) -> String {
        self.chat.input.text()
    }

    #[cfg(all(test, unix))]
    pub fn chat_busy(&self) -> bool {
        self.chat.busy()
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

    /// The memory file is about to be written by the app itself.
    pub(super) fn writing_memory(&mut self) {
        self.own_memory_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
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
        self.poll_link();
        self.chat_tick();
    }

    #[cfg(all(test, unix))]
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
                if self.signed_in == Some(false) && r == Some(true) {
                    self.set_flash("✓ You're signed in", false);
                }
                self.auth_checked = true;
                self.signed_in = r;
                self.dash.refresh(&self.registry, &*self.api, r);
            }
            Msg::Context(id, r) => self.context.arrived(id, r),
            Msg::Hints(h) => self.chat_hints(h),
            Msg::Attached(gen, r) => self.on_attached(gen, r),
            Msg::RunAnswered(r) => self.on_run_answered(r),
            Msg::RunLine(l) => self.on_run_line(l),
            Msg::Routed(gen, d) => self.chat_routed(gen, d),
            Msg::Planned(r) => self.chat_planned(r),
            Msg::HandoffNote(action, r) => self.act_note_ready(action, r),
        }
    }

    fn on_ws(&mut self, e: WsEvent) {
        match e {
            WsEvent::DispatchRecorded { .. } => {
                self.runs.refresh(&*self.api);
                self.dash
                    .refresh(&self.registry, &*self.api, self.signed_in);
            }
            WsEvent::SessionEvent { .. } => {}
            WsEvent::ReloadNeeded { items } => {
                let own = self
                    .own_memory_until
                    .is_some_and(|u| std::time::Instant::now() < u);
                self.pending_reload
                    .extend(items.into_iter().filter(|i| !(own && i == "memory")));
                self.setup.refresh(&*self.api);
            }
            WsEvent::ContextChanged => {
                self.context.stale = true;
                if self.panel_open && self.panel == Panel::Context {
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
        prism_core::claude::cli::resolve(cli.as_deref().unwrap_or("latest")).ok()
    }

    /// Ask `claude auth status --json` in the background; the answer arrives as `Msg::Auth`.
    pub fn check_auth(&mut self) {
        let tx = self.tx.clone();
        let bin = self.claude_bin();
        std::thread::spawn(move || {
            let logged_in = bin.and_then(|bin| {
                let out = prism_core::childenv::command(bin)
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
        let mut c = prism_core::childenv::command(self.claude_bin()?);
        c.args(["auth", "login"]);
        Some(c)
    }

    // ------------------------------------------------------------ reload and hints

    /// Re-read workspace items (like `/reload`), report what changed, and restart the live
    /// session when it must.
    pub(super) fn reload(&mut self, items: &[Item]) {
        let report = if self.api.is_remote() {
            // The host re-reads its own files and tells its sessions to restart when they must.
            let names: Vec<String> = items.iter().map(|i| i.name().to_string()).collect();
            self.api.reload(&names)
        } else {
            self.rl
                .reload(items)
                .map(|r| prism_core::settings::ReloadReport::from(&r))
        };
        match report {
            Ok(report) => {
                for (item, summary) in &report.changes {
                    self.chat_log(format!("reloaded {item}: {summary}"));
                }
                for w in &report.warnings {
                    self.chat_log(format!("warning: {w}"));
                }
                if report.changes.is_empty() {
                    self.chat_log("nothing changed".to_string());
                }
                for i in items {
                    self.pending_reload.remove(i.name());
                }
                if report.restart {
                    self.chat_log(format!(
                        "restarting the session ({} changed): it resumes with the new settings, which costs one uncached turn",
                        report.reasons.join(", ")
                    ));
                    if !self.api.is_remote() {
                        self.chat_restart_when_idle();
                    }
                }
                if !self.api.is_remote() {
                    self.refresh_model();
                }
                self.setup.refresh(&*self.api);
                let n = report.changes.len();
                self.set_flash(
                    match n {
                        0 => "Nothing had changed.".to_string(),
                        1 => "Reloaded 1 setting.".to_string(),
                        n => format!("Reloaded {n} settings."),
                    },
                    false,
                );
            }
            Err(e) => self.set_flash(format!("Could not reload: {e:#}"), true),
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
            let models = prism_core::models::Models::new(&config);
            let hints =
                prism_core::advisor::advise(&ws, &config, &models, None).unwrap_or_default();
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
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && k.code == KeyCode::Char('q') {
            self.quit = true;
            return;
        }
        if self.connect.is_some() {
            return self.connect_key(k);
        }
        if self.palette.is_some() {
            return self.palette_key(k);
        }
        // Chords that work everywhere, in any prompt.
        if ctrl {
            match k.code {
                KeyCode::Char('k') => return self.open_palette(),
                KeyCode::Char('t') => return self.run_cmd(Cmd::ToggleTheme),
                KeyCode::Char('d') => return self.run_cmd(Cmd::ToggleDetails),
                _ => {}
            }
        }
        if let Some(c) = global_cmd(k, !self.modal() && self.view != View::Chat) {
            return self.run_cmd(c);
        }
        if !self.modal() {
            if self.view != View::Chat {
                match k.code {
                    KeyCode::Tab => return self.switch(self.step(1)),
                    KeyCode::BackTab => return self.switch(self.step(-1)),
                    _ => {}
                }
            }
            // Ctrl+S, never a bare letter: the composer may have the focus.
            if ctrl && self.signed_in == Some(false) && k.code == KeyCode::Char('s') {
                self.effect = Some(Effect::SignIn);
                return;
            }
        }
        if self.panel_open && self.panel_focus {
            return self.panel_key(k);
        }
        match self.view {
            View::Dashboard => self.dash_key(k),
            View::Chat => self.chat_key(k),
            View::Runs => self.runs_key(k),
            View::Settings => self.setup_key(k),
        }
    }

    /// Text pasted into the terminal (bracketed paste).
    pub fn on_paste(&mut self, text: &str) {
        self.flash = None;
        if self.connect.is_some() {
            for c in text.chars().filter(|c| !c.is_control()) {
                self.connect_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
            }
            return;
        }
        if self.palette.is_some() {
            for c in text.chars().filter(|c| !c.is_control()) {
                self.palette_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
            }
            return;
        }
        match self.view {
            View::Chat if !self.chat.confirm_interrupt => self.chat_paste(text),
            _ => {
                for c in text.chars().filter(|c| !c.is_control()) {
                    self.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
                }
            }
        }
    }

    /// True while a prompt, menu or confirmation owns the keys.
    pub(super) fn modal(&self) -> bool {
        if self.panel_open && self.panel_focus {
            return false;
        }
        match self.view {
            View::Chat => self.chat.confirm_interrupt,
            View::Settings => self.setup.modal(),
            View::Dashboard => self.dash.searching,
            View::Runs => self.runs.picked.is_some() || self.runs.form.is_some(),
        }
    }

    fn step(&self, d: i32) -> View {
        let n = View::ALL.len() as i32;
        View::ALL[((self.view.index() as i32 + d).rem_euclid(n)) as usize]
    }

    pub(super) fn switch(&mut self, v: View) {
        self.view = v;
        self.panel_focus = false;
        self.ribbon = match v {
            View::Settings => Ribbon::Settings,
            _ => Ribbon::Home,
        };
        match v {
            View::Dashboard => self
                .dash
                .refresh(&self.registry, &*self.api, self.signed_in),
            View::Runs => self.runs.refresh(&*self.api),
            View::Settings => self.setup.refresh(&*self.api),
            View::Chat => {}
        }
    }

    /// Show a bottom-panel tab and give it the keys.
    pub(super) fn show_panel(&mut self, p: Panel) {
        self.panel = p;
        self.panel_open = true;
        self.panel_focus = true;
        if p == Panel::Context && (self.context.result.is_none() || self.context.stale) {
            self.request_context();
        }
    }

    pub(super) fn run_cmd(&mut self, c: Cmd) {
        match c {
            Cmd::Go(v) => self.switch(v),
            Cmd::ShowPanel(p) => self.show_panel(p),
            Cmd::TogglePanel => {
                self.panel_open = !self.panel_open;
                self.panel_focus = false;
            }
            Cmd::ToggleTheme => self.theme.toggle_mode(),
            Cmd::ToggleModels => self.setup_toggle_models(),
            Cmd::ToggleDetails => self.details = !self.details,
            Cmd::ReloadAll => self.reload(&Item::ALL),
            Cmd::Section(s) => {
                self.switch(View::Settings);
                self.select_section(s);
            }
            Cmd::OpenRemote => self.open_connect(),
            Cmd::Quit => self.quit = true,
        }
    }

    fn panel_key(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Esc => self.panel_focus = false,
            KeyCode::Tab | KeyCode::Right => self.show_panel(step_panel(self.panel, 1)),
            KeyCode::BackTab | KeyCode::Left => self.show_panel(step_panel(self.panel, -1)),
            _ => match self.panel {
                Panel::Context => self.context_key(k),
                Panel::Logs => match k.code {
                    KeyCode::Up => self.logs_up += 1,
                    KeyCode::Down => self.logs_up = self.logs_up.saturating_sub(1),
                    KeyCode::PageUp => self.logs_up += 5,
                    KeyCode::PageDown => self.logs_up = self.logs_up.saturating_sub(5),
                    KeyCode::End => self.logs_up = 0,
                    _ => {}
                },
            },
        }
    }

    // ------------------------------------------------------------ palette

    fn open_palette(&mut self) {
        self.palette = Some(Palette {
            input: Input::default(),
            sel: 0,
        });
    }

    /// What the palette lists for `query`: every command of the registry whose label contains
    /// it (models-only entries hidden while models are).
    pub(super) fn palette_items(&self, query: &str) -> Vec<PItem> {
        let q = query.to_lowercase();
        let mut seen: Vec<Cmd> = Vec::new();
        let out: Vec<PItem> = super::commands::CMDS
            .iter()
            .filter(|d| self.cmd_available(d.cmd))
            .filter(|d| q.is_empty() || d.label.to_lowercase().contains(&q))
            .filter(|d| {
                let fresh = !seen.contains(&d.cmd);
                seen.push(d.cmd);
                fresh
            })
            .map(PItem::Cmd)
            .collect();
        out
    }

    pub(super) fn cmd_available(&self, c: Cmd) -> bool {
        match c {
            Cmd::Section(Section::Models) => self.show_models(),
            _ => true,
        }
    }

    fn palette_key(&mut self, k: KeyEvent) {
        let Some(q) = self.palette.as_ref().map(|p| p.input.text.clone()) else {
            return;
        };
        let items = self.palette_items(&q);
        let n = items.len();
        let sel = self.palette.as_ref().map_or(0, |p| p.sel);
        let chosen = items.get(sel).map(PItem::target);
        let Some(p) = &mut self.palette else {
            return;
        };
        match k.code {
            KeyCode::Esc => self.palette = None,
            KeyCode::Up => p.sel = p.sel.saturating_sub(1),
            KeyCode::Down => p.sel = (p.sel + 1).min(n.saturating_sub(1)),
            KeyCode::Enter => {
                self.palette = None;
                match chosen {
                    Some(Target::Cmd(c)) => self.run_cmd(c),
                    None => {}
                }
            }
            _ => {
                if p.input.edit(k) {
                    p.sel = 0;
                }
            }
        }
    }

    // ------------------------------------------------------------ mouse

    pub fn on_mouse(&mut self, m: MouseEvent) {
        if self.palette.is_some() || self.connect.is_some() {
            return;
        }
        if let MouseEventKind::Down(crossterm::event::MouseButton::Left) = m.kind {
            if let Some((_, h)) = self
                .hits
                .iter()
                .find(|(r, _)| contains(*r, m.column, m.row))
                .copied()
            {
                match h {
                    Hit::Ribbon(r) => {
                        self.ribbon = r;
                        if r == Ribbon::Settings {
                            self.switch(View::Settings);
                        }
                    }
                    Hit::Cmd(c) => self.run_cmd(c),
                    Hit::Panel(p) => self.show_panel(p),
                }
                return;
            }
        }
        match self.view {
            View::Dashboard => self.dash_mouse(m),
            View::Chat => self.chat_mouse(m),
            _ => {}
        }
    }
}

fn step_panel(p: Panel, d: i32) -> Panel {
    let i = Panel::ALL.iter().position(|x| *x == p).unwrap_or(0) as i32;
    Panel::ALL[(i + d).rem_euclid(Panel::ALL.len() as i32) as usize]
}

/// The command a function key (or Alt+number, or a bare number outside the chat) stands for.
fn global_cmd(k: KeyEvent, bare_digits: bool) -> Option<Cmd> {
    let by_digit = |c: char| {
        c.to_digit(10)
            .filter(|d| (1..=View::ALL.len() as u32).contains(d))
            .map(|d| Cmd::Go(View::ALL[d as usize - 1]))
    };
    match k.code {
        KeyCode::F(n) if (1..=View::ALL.len() as u8).contains(&n) => {
            Some(Cmd::Go(View::ALL[n as usize - 1]))
        }
        KeyCode::F(6) => Some(Cmd::ShowPanel(Panel::Context)),
        KeyCode::F(7) => Some(Cmd::ShowPanel(Panel::Logs)),
        KeyCode::F(12) => Some(Cmd::TogglePanel),
        KeyCode::Char(c) if k.modifiers.contains(KeyModifiers::ALT) => by_digit(c),
        KeyCode::Char(c) if bare_digits && k.modifiers.is_empty() => by_digit(c),
        _ => None,
    }
}
