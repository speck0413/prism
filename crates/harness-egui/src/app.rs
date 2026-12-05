//! The App: state, the message bus from background threads, the first-run stages (welcome,
//! sign in, set up) and the main window shell (nav, status bar, toasts, Details log).

use crate::auth::{self, Login};
use crate::persist::Settings;
use crate::theme::{self, Look, Width};
use crate::views::{
    board::BoardState, chat::ChatState, context::ContextState, runs::RunsState, setup::SetupState,
};
use harness_core::breakdown::Breakdown;
use harness_core::events::WsEvent;
use harness_core::workspace::Workspace;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

type Opener<T> = Arc<dyn Fn(&T) + Send + Sync>;

/// Everything the outside world provides. Production uses real dialogs and the system browser;
/// tests inject recorders, so no window ever opens.
#[derive(Clone)]
pub struct AppConfig {
    /// Where settings and recent folders live (the user's config folder).
    pub config_dir: PathBuf,
    /// A folder to open at start.
    pub workspace: Option<PathBuf>,
    /// The "Open folder" dialog; `None` when the person cancels.
    pub pick_folder: Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>,
    pub open_url: Opener<str>,
    /// Run this command line in the system terminal.
    pub open_terminal: Opener<str>,
    pub open_path: Opener<Path>,
    /// How often sign-in is checked while waiting.
    pub auth_poll: Duration,
    /// How long to wait for the sign-in URL before offering the terminal.
    pub url_wait: Duration,
    pub toast_time: Duration,
}

impl AppConfig {
    pub fn production() -> Self {
        Self {
            config_dir: dirs::config_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("harness-gui"),
            workspace: None,
            pick_folder: Arc::new(crate::os::pick_folder),
            open_url: Arc::new(|u: &str| crate::os::open_with_default(u)),
            open_terminal: Arc::new(|c: &str| crate::os::open_terminal(c)),
            open_path: Arc::new(|p: &Path| crate::os::open_path(p)),
            auth_poll: Duration::from_secs(2),
            url_wait: Duration::from_secs(10),
            toast_time: Duration::from_secs(3),
        }
    }
}

/// What background threads tell the UI thread.
pub(crate) enum Msg {
    Auth(auth::Status),
    Wake,
    Picked(Option<PathBuf>),
    Ws(u64, WsEvent),
    ChatStarted(u64, Result<crate::views::chat::Started, String>),
    Chat(u64, harness_core::stream::Event),
    ChatEnded(u64),
    Breakdown(Result<Box<Breakdown>, String>),
    Hints(Vec<harness_core::advisor::Hint>),
    Models(Result<Vec<crate::views::setup::FamilyRow>, String>),
    Reloaded(Result<harness_core::reload::Report, String>),
    /// A background action finished: `Ok` is the toast, `Err` the plain-English problem.
    Action(Result<String, Problem>),
}

/// A problem in plain English, with what is underneath for the Details log.
#[derive(Clone, Debug)]
pub struct Problem {
    pub text: String,
    pub details: String,
}

impl Problem {
    pub fn new(text: impl Into<String>, details: impl std::fmt::Display) -> Self {
        Self {
            text: text.into(),
            details: details.to_string(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Bus {
    tx: Sender<Msg>,
    ctx: egui::Context,
}

impl Bus {
    pub fn send(&self, m: Msg) {
        let _ = self.tx.send(m);
        self.ctx.request_repaint();
    }
    pub fn wake(&self) {
        self.send(Msg::Wake);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum View {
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
    pub fn name(self) -> &'static str {
        match self {
            View::Chat => "Chat",
            View::Board => "Board",
            View::Runs => "Runs",
            View::Context => "Context",
            View::Setup => "Setup",
        }
    }
}

pub(crate) struct Waiting {
    pub login: Option<Login>,
    pub terminal: bool,
    pub started: Instant,
    pub last_poll: Instant,
    pub inflight: bool,
    pub code: String,
    pub notice: Option<String>,
}

pub(crate) enum SignIn {
    Idle,
    Waiting(Box<Waiting>),
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Welcome,
    Checking,
    SignIn,
    SetUp,
    Main,
}

struct Toast {
    text: String,
    expires: Instant,
}

pub(crate) struct WsState {
    pub ws: Workspace,
    pub gen: u64,
    stop: Arc<AtomicBool>,
    pub initialised: bool,
}

impl Drop for WsState {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// What the board last painted for a card (the tests read it; the user sees it).
#[derive(Clone, Debug, PartialEq)]
pub struct PaintedCard {
    pub column: String,
    pub status_word: String,
    pub border: egui::Color32,
}

pub struct App {
    pub(crate) cfg: AppConfig,
    pub(crate) bus: Bus,
    rx: Receiver<Msg>,
    pub(crate) settings: Settings,
    look: Look,
    last_class: Option<Width>,
    pub(crate) ws: Option<WsState>,
    ws_gen: u64,
    auth: Option<auth::Status>,
    auth_inflight: bool,
    pub(crate) sign_in: SignIn,
    skipped_sign_in: bool,
    pub(crate) view: View,
    log: Vec<String>,
    pub(crate) show_details: bool,
    pub(crate) show_models: bool,
    toasts: Vec<Toast>,
    pub(crate) banner: Option<Problem>,
    pub(crate) chat: ChatState,
    pub(crate) board: BoardState,
    pub(crate) runs: RunsState,
    pub(crate) context: ContextState,
    pub(crate) setup: SetupState,
    pub(crate) hints: Vec<harness_core::advisor::Hint>,
    pub(crate) show_hints: bool,
}

impl App {
    pub fn new(ctx: &egui::Context, cfg: AppConfig) -> Self {
        let (tx, rx) = channel();
        let settings = Settings::load(&cfg.config_dir);
        // So the agent's `harness ...` commands find the harness binary next to this one.
        let _ = harness_core::context::expose_binary_on_path();
        let pref = match settings.theme.as_str() {
            "light" => egui::ThemePreference::Light,
            "dark" => egui::ThemePreference::Dark,
            _ => egui::ThemePreference::System,
        };
        let look = Look {
            preference: pref,
            reduced_motion: settings.reduced_motion,
            touch: false,
        };
        theme::apply(ctx, look);
        ctx.set_zoom_factor(settings.zoom);
        let mut app = Self {
            bus: Bus {
                tx,
                ctx: ctx.clone(),
            },
            rx,
            look,
            last_class: None,
            ws: None,
            ws_gen: 0,
            auth: None,
            auth_inflight: false,
            sign_in: SignIn::Idle,
            skipped_sign_in: false,
            view: View::Chat,
            log: Vec::new(),
            show_details: false,
            show_models: false,
            toasts: Vec::new(),
            banner: None,
            chat: ChatState::default(),
            board: BoardState::default(),
            runs: RunsState::default(),
            context: ContextState::default(),
            setup: SetupState::default(),
            hints: Vec::new(),
            show_hints: false,
            settings,
            cfg,
        };
        app.check_auth();
        if let Some(root) = app.cfg.workspace.clone() {
            app.open_workspace(&root);
        }
        app
    }

    // ---- test and status hooks ----

    pub fn stage(&self) -> Stage {
        if self.ws.is_none() {
            return Stage::Welcome;
        }
        if matches!(self.sign_in, SignIn::Done) {
            return Stage::SignIn;
        }
        let signed_in = matches!(self.auth, Some(auth::Status::SignedIn));
        if self.auth.is_none() {
            return Stage::Checking;
        }
        if !signed_in && !self.skipped_sign_in {
            return Stage::SignIn;
        }
        if self.ws.as_ref().is_some_and(|w| !w.initialised) {
            return Stage::SetUp;
        }
        Stage::Main
    }

    pub fn stage_name(&self) -> &'static str {
        match self.stage() {
            Stage::Welcome => "welcome",
            Stage::Checking => "checking",
            Stage::SignIn => "sign-in",
            Stage::SetUp => "set-up",
            Stage::Main => "main",
        }
    }

    /// The sign-in URL has been read from the CLI (the button is usable).
    pub fn sign_in_url_ready(&self) -> bool {
        matches!(&self.sign_in, SignIn::Waiting(w) if w.login.as_ref().is_some_and(Login::has_url))
    }

    /// The Details log: what the app did underneath, never a URL or code.
    pub fn log_lines(&self) -> &[String] {
        &self.log
    }

    pub fn chat_ready(&self) -> bool {
        self.chat.is_ready()
    }

    pub fn painted_card(&self, id: u32) -> Option<PaintedCard> {
        self.board.painted.get(&id).cloned()
    }

    /// The status bar as one line (model, context, session cost, tips).
    pub fn status_text(&self) -> String {
        self.chat.status_text(self.hints.len(), self.show_models)
    }

    pub fn theme_preference(&self) -> egui::ThemePreference {
        self.look.preference
    }

    // ---- helpers for the views ----

    pub(crate) fn log(&mut self, line: impl Into<String>) {
        self.log.push(line.into());
        if self.log.len() > 500 {
            self.log.drain(..100);
        }
    }

    pub(crate) fn toast(&mut self, text: impl Into<String>) {
        let expires = Instant::now() + self.cfg.toast_time;
        self.toasts.push(Toast {
            text: text.into(),
            expires,
        });
        self.bus.ctx.request_repaint_after(self.cfg.toast_time);
    }

    pub(crate) fn problem(&mut self, p: Problem) {
        self.log(format!("problem: {} ({})", p.text, p.details));
        self.banner = Some(p);
    }

    pub(crate) fn ws(&self) -> Option<&Workspace> {
        self.ws.as_ref().map(|w| &w.ws)
    }

    pub(crate) fn set_look(&mut self, ctx: &egui::Context, f: impl FnOnce(&mut Look)) {
        f(&mut self.look);
        theme::apply(ctx, self.look);
        self.settings.theme = match self.look.preference {
            egui::ThemePreference::Light => "light",
            egui::ThemePreference::Dark => "dark",
            egui::ThemePreference::System => "system",
        }
        .into();
        self.settings.reduced_motion = self.look.reduced_motion;
        self.settings.save(&self.cfg.config_dir);
    }

    pub(crate) fn reduced_motion(&self) -> bool {
        self.look.reduced_motion
    }

    /// Run `f` on a thread; its result becomes a toast or a problem banner.
    pub(crate) fn background(
        &mut self,
        what: &str,
        f: impl FnOnce() -> Result<String, Problem> + Send + 'static,
    ) {
        self.log(format!("started: {what}"));
        let bus = self.bus.clone();
        std::thread::spawn(move || bus.send(Msg::Action(f())));
    }

    // ---- auth ----

    pub(crate) fn check_auth(&mut self) {
        if self.auth_inflight {
            return;
        }
        self.auth_inflight = true;
        self.log("checking sign-in: claude auth status --json");
        let bus = self.bus.clone();
        std::thread::spawn(move || bus.send(Msg::Auth(auth::check())));
    }

    pub(crate) fn start_sign_in(&mut self) {
        self.log("started: claude auth login (output is read for the sign-in page; never logged)");
        let bus = self.bus.clone();
        let (login, notice) = match Login::start(move || bus.wake()) {
            Ok(l) => (Some(l), None),
            Err(e) => {
                self.log(format!("could not start claude auth login: {e}"));
                (
                    None,
                    Some(
                        "Sign-in could not start. Is Claude Code installed on this computer?"
                            .to_string(),
                    ),
                )
            }
        };
        self.sign_in = SignIn::Waiting(Box::new(Waiting {
            login,
            terminal: false,
            started: Instant::now(),
            last_poll: Instant::now(),
            inflight: false,
            code: String::new(),
            notice,
        }));
    }

    pub(crate) fn sign_in_in_terminal(&mut self) {
        let bin = auth::binary().unwrap_or_else(|| "claude".into());
        let bin = if bin.contains(' ') {
            format!("'{bin}'")
        } else {
            bin
        };
        self.log("opened the system terminal to run: claude auth login");
        (self.cfg.open_terminal)(&format!("{bin} auth login"));
        if let SignIn::Waiting(w) = &mut self.sign_in {
            w.login = None;
            w.terminal = true;
            w.notice = None;
        }
    }

    fn poll_sign_in(&mut self, ctx: &egui::Context) {
        let poll = self.cfg.auth_poll;
        let mut fire = false;
        if let SignIn::Waiting(w) = &mut self.sign_in {
            if !w.inflight && w.last_poll.elapsed() >= poll {
                w.inflight = true;
                w.last_poll = Instant::now();
                fire = true;
            }
            if let Some(l) = &w.login {
                if l.ended() && w.notice.is_none() {
                    w.notice = Some(
                        "The sign-in program stopped before you were signed in. You can try again."
                            .into(),
                    );
                }
            }
            ctx.request_repaint_after(poll);
        }
        if fire {
            let bus = self.bus.clone();
            std::thread::spawn(move || bus.send(Msg::Auth(auth::check())));
        }
    }

    // ---- workspace ----

    pub(crate) fn pick_folder(&mut self) {
        self.log("opening the folder dialog");
        let (pick, bus) = (self.cfg.pick_folder.clone(), self.bus.clone());
        std::thread::spawn(move || bus.send(Msg::Picked(pick())));
    }

    pub(crate) fn open_workspace(&mut self, root: &Path) {
        self.ws_gen += 1;
        let ws = Workspace::at(root);
        let stop = Arc::new(AtomicBool::new(false));
        let rx = harness_core::events::watch(&ws);
        let (bus, gen, flag) = (self.bus.clone(), self.ws_gen, stop.clone());
        std::thread::spawn(move || loop {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(e) => bus.send(Msg::Ws(gen, e)),
                Err(RecvTimeoutError::Timeout) if !flag.load(Ordering::SeqCst) => {}
                Err(_) => return,
            }
        });
        let initialised = ws.dir().is_dir();
        self.log(format!("opened folder {}", root.display()));
        self.settings.remember(root);
        self.settings.save(&self.cfg.config_dir);
        self.chat = ChatState::default();
        self.board = BoardState::default();
        self.runs = RunsState::default();
        self.context = ContextState::default();
        self.setup = SetupState::default();
        self.hints.clear();
        self.banner = None;
        self.ws = Some(WsState {
            ws,
            gen: self.ws_gen,
            stop,
            initialised,
        });
        self.refresh_show_models();
    }

    pub(crate) fn set_up_folder(&mut self) {
        let Some(root) = self.ws().map(|w| w.root.clone()) else {
            return;
        };
        match harness_core::init::init(&root) {
            Ok(created) => {
                self.log(format!("set up folder: created {} files", created.len()));
                if let Some(w) = &mut self.ws {
                    w.initialised = true;
                }
                self.toast("This folder is ready");
            }
            Err(e) => self.problem(Problem::new(
                "We couldn't set up this folder. Check that you're allowed to write to it.",
                format!("{e:#}"),
            )),
        }
    }

    // ---- messages ----

    fn pump(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Wake => {}
                Msg::Auth(s) => self.on_auth(s),
                Msg::Picked(Some(p)) => self.open_workspace(&p),
                Msg::Picked(None) => self.log("the folder dialog was closed without a choice"),
                Msg::Ws(gen, e) if self.ws.as_ref().is_some_and(|w| w.gen == gen) => {
                    self.on_ws_event(e)
                }
                Msg::Ws(..) => {}
                Msg::ChatStarted(g, r) => self.on_chat_started(g, r),
                Msg::Chat(g, e) => self.on_chat_event(g, e),
                Msg::ChatEnded(g) => self.on_chat_ended(g),
                Msg::Breakdown(r) => self.on_breakdown(r),
                Msg::Hints(h) => self.on_hints(h),
                Msg::Models(r) => self.on_models(r),
                Msg::Reloaded(r) => self.on_reloaded(r),
                Msg::Action(Ok(text)) => self.toast(text),
                Msg::Action(Err(p)) => self.problem(p),
            }
        }
        self.toasts.retain(|t| t.expires > Instant::now());
        self.poll_sign_in(ctx);
    }

    fn on_auth(&mut self, status: auth::Status) {
        self.auth_inflight = false;
        if let SignIn::Waiting(w) = &mut self.sign_in {
            w.inflight = false;
            if status == auth::Status::SignedIn {
                self.log("signed in");
                self.sign_in = SignIn::Done;
            }
        }
        if let auth::Status::Unknown(d) = &status {
            self.log(format!("sign-in check was unclear: {d}"));
        }
        self.auth = Some(status);
    }

    fn on_ws_event(&mut self, e: WsEvent) {
        self.on_board_event(&e);
        match &e {
            WsEvent::DispatchRecorded { .. } => self.runs.dirty = true,
            WsEvent::ContextChanged => self.context.dirty = true,
            WsEvent::ReloadNeeded { items } => {
                self.chat.reload_hint = Some(items.clone());
                self.refresh_show_models();
                self.setup.dirty = true;
            }
            _ => {}
        }
    }

    // ---- frame ----

    fn frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.pump(&ctx);
        // Width class and touch decide sizes (UI-08, UI-33).
        let class = theme::width_class(&ctx);
        let touch = class == Width::Phone || ctx.input(|i| i.has_touch_screen());
        if self.last_class != Some(class) || touch != self.look.touch {
            self.last_class = Some(class);
            self.look.touch = touch;
            theme::apply(&ctx, self.look);
        }
        let stage = self.stage();
        match stage {
            Stage::Main => self.shell(ui, class),
            _ => {
                let t = theme::current(&ctx);
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(t.surface_app)
                            .inner_margin(theme::S6 as i8),
                    )
                    .show(ui, |ui| match stage {
                        Stage::Welcome => self.welcome(ui),
                        Stage::Checking => self.checking(ui),
                        Stage::SignIn => self.sign_in_screen(ui),
                        _ => self.set_up_screen(ui),
                    });
            }
        }
        self.toasts_ui(&ctx);
    }

    fn shell(&mut self, ui: &mut egui::Ui, class: Width) {
        let ctx = ui.ctx().clone();
        let t = theme::current(&ctx);
        egui::Panel::bottom("status_bar")
            .exact_size(theme::STATUS_BAR + 4.0)
            .frame(
                egui::Frame::new()
                    .fill(t.surface_paper)
                    .stroke(egui::Stroke::new(1.0, t.border_hairline))
                    .inner_margin(egui::Margin::symmetric(theme::S3 as i8, 2)),
            )
            .show(ui, |ui| self.status_bar(ui));
        if self.show_details {
            egui::Panel::bottom("details")
                .default_size(160.0)
                .resizable(true)
                .frame(
                    egui::Frame::new()
                        .fill(t.surface_sunken)
                        .inner_margin(theme::S2 as i8),
                )
                .show(ui, |ui| self.details_ui(ui));
        }
        if class == Width::Phone {
            egui::Panel::bottom("nav_bottom")
                .exact_size(56.0)
                .frame(
                    egui::Frame::new()
                        .fill(t.surface_paper)
                        .stroke(egui::Stroke::new(1.0, t.border_hairline))
                        .inner_margin(theme::S1 as i8),
                )
                .show(ui, |ui| {
                    ui.columns(View::ALL.len(), |cols| {
                        for (col, v) in cols.iter_mut().zip(View::ALL) {
                            self.nav_button(col, v, true);
                        }
                    });
                });
        } else {
            egui::Panel::left("nav")
                .exact_size(if class == Width::Wide {
                    theme::SIDE_PANEL
                } else {
                    180.0
                })
                .frame(
                    egui::Frame::new()
                        .fill(t.surface_paper)
                        .stroke(egui::Stroke::new(1.0, t.border_hairline))
                        .inner_margin(theme::S4 as i8),
                )
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new("Harness")
                            .text_style(theme::h3())
                            .strong(),
                    );
                    if let Some(w) = self.ws() {
                        ui.label(
                            egui::RichText::new(crate::fmt::folder_name(&w.root))
                                .color(t.text_secondary)
                                .text_style(theme::dense()),
                        );
                    }
                    ui.add_space(theme::S3);
                    for v in View::ALL {
                        self.nav_button(ui, v, false);
                    }
                });
        }
        self.detail_panel(ui, class);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(t.surface_app)
                    .inner_margin(theme::S4 as i8),
            )
            .show(ui, |ui| {
                self.banner_ui(ui);
                match self.view {
                    View::Chat => self.chat_view(ui),
                    View::Board => self.board_view(ui, class),
                    View::Runs => self.runs_view(ui, class),
                    View::Context => self.context_view(ui),
                    View::Setup => self.setup_view(ui, class),
                }
            });
        self.dialogs(&ctx);
    }

    fn nav_button(&mut self, ui: &mut egui::Ui, v: View, _compact: bool) {
        let selected = self.view == v;
        let t = theme::current(ui.ctx());
        let text = egui::RichText::new(v.name())
            .text_style(theme::title())
            .color(if selected {
                t.accent_fg
            } else {
                t.text_primary
            });
        let mut b = egui::Button::new(text).selected(selected);
        if selected {
            b = b.fill(t.accent_soft);
        } else {
            b = b
                .fill(egui::Color32::TRANSPARENT)
                .stroke(egui::Stroke::NONE);
        }
        let size = egui::vec2(ui.available_width(), 40.0);
        if ui.add_sized(size, b).clicked() {
            self.view = v;
            self.on_view_shown(v);
        }
    }

    pub(crate) fn on_view_shown(&mut self, v: View) {
        match v {
            View::Chat => self.ensure_chat(),
            View::Board => self.board.dirty = true,
            View::Runs => self.runs.dirty = true,
            View::Context => self.context.dirty = true,
            View::Setup => self.setup.dirty = true,
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let t = theme::current(ui.ctx());
        ui.horizontal_centered(|ui| {
            let text = self.chat.status_text(self.hints.len(), self.show_models);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(text)
                        .text_style(theme::dense())
                        .color(t.text_secondary),
                )
                .truncate(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.checkbox(&mut self.show_details, "Details")
                    .on_hover_text("Show what is happening underneath");
                if !self.hints.is_empty()
                    && ui
                        .small_button(format!("{} tips", self.hints.len()))
                        .clicked()
                {
                    self.show_hints = !self.show_hints;
                }
            });
        });
    }

    fn details_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("What is happening underneath").text_style(theme::label()));
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for l in &self.log {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(l).text_style(egui::TextStyle::Monospace),
                        )
                        .wrap(),
                    );
                }
            });
    }

    pub(crate) fn banner_ui(&mut self, ui: &mut egui::Ui) {
        let Some(p) = self.banner.clone() else { return };
        let t = theme::current(ui.ctx());
        theme_frame(&t.error).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(&p.text).color(t.error.fg));
                if ui.button("Dismiss").clicked() {
                    self.banner = None;
                }
                if !self.show_details && ui.button("Show details").clicked() {
                    self.show_details = true;
                }
            });
        });
        ui.add_space(theme::S2);
    }

    fn toasts_ui(&self, ctx: &egui::Context) {
        if self.toasts.is_empty() {
            return;
        }
        let t = theme::current(ctx);
        egui::Area::new(egui::Id::new("toasts"))
            .order(egui::Order::Tooltip)
            .anchor(
                egui::Align2::LEFT_BOTTOM,
                egui::vec2(theme::S4, -(theme::STATUS_BAR + theme::S6 + 8.0)),
            )
            .show(ctx, |ui| {
                for toast in &self.toasts {
                    egui::Frame::new()
                        .fill(t.surface_raised)
                        .stroke(egui::Stroke::new(1.0, t.border_strong))
                        .corner_radius(theme::RADIUS_CARD)
                        .shadow(t.shadow_popup)
                        .inner_margin(theme::S3 as i8)
                        .show(ui, |ui| {
                            ui.label(&toast.text);
                        });
                    ui.add_space(theme::S2);
                }
            });
    }
}

/// A banner frame in a status colour.
pub(crate) fn theme_frame(c: &theme::StatusColors) -> egui::Frame {
    egui::Frame::new()
        .fill(c.bg)
        .stroke(egui::Stroke::new(1.0, c.border))
        .corner_radius(theme::RADIUS_CARD)
        .inner_margin(theme::S3 as i8)
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frame(ui);
    }
}

impl App {
    pub(crate) fn auth_status(&self) -> Option<&auth::Status> {
        self.auth.as_ref()
    }
    pub(crate) fn skip_sign_in_flag(&mut self) {
        self.skipped_sign_in = true;
    }
}

impl App {
    fn dialogs(&mut self, ctx: &egui::Context) {
        self.chat_dialogs(ctx);
        self.board_dialogs(ctx);
        if self.show_hints {
            let mut open = true;
            let t = *theme::current(ctx);
            egui::Window::new("Tips")
                .open(&mut open)
                .collapsible(false)
                .default_width(420.0)
                .show(ctx, |ui| {
                    for h in &self.hints {
                        ui.add(egui::Label::new(&h.message).wrap());
                        ui.label(
                            egui::RichText::new(&h.target)
                                .text_style(theme::dense())
                                .color(t.text_secondary),
                        );
                        ui.separator();
                    }
                });
            self.show_hints = open;
        }
    }
}

/// `[ui] show_models` from harness.toml; a missing file, section or key means false.
pub fn read_show_models(text: &str) -> bool {
    text.parse::<toml::Table>()
        .ok()
        .and_then(|t| t.get("ui")?.get("show_models")?.as_bool())
        .unwrap_or(false)
}

/// harness.toml text with `[ui] show_models = <on>`; other text is untouched.
pub fn set_show_models(text: &str, on: bool) -> String {
    let line = format!("show_models = {on}");
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let Some(start) = lines.iter().position(|l| l.trim() == "[ui]") else {
        let mut out = text.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.is_empty() {
            out.push('\n');
        }
        return format!("{out}[ui]\n{line}\n");
    };
    let end = lines[start + 1..]
        .iter()
        .position(|l| l.trim_start().starts_with('['))
        .map_or(lines.len(), |i| start + 1 + i);
    match (start + 1..end).find(|&i| lines[i].trim_start().starts_with("show_models")) {
        Some(i) => lines[i] = line,
        None => lines.insert(start + 1, line),
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

impl App {
    pub(crate) fn refresh_show_models(&mut self) {
        let text = self
            .ws()
            .and_then(|w| std::fs::read_to_string(w.config_path()).ok())
            .unwrap_or_default();
        self.show_models = read_show_models(&text);
    }

    pub(crate) fn toggle_show_models(&mut self, on: bool) {
        let Some(ws) = self.ws().cloned() else { return };
        let text = std::fs::read_to_string(ws.config_path()).unwrap_or_default();
        let new = set_show_models(&text, on);
        if let Err(e) = harness_core::config::Config::parse(&new) {
            // An older core may not know the key: say so plainly and change nothing.
            self.problem(Problem::new(
                "That setting couldn't be saved.",
                format!("{e:#}"),
            ));
            return;
        }
        match std::fs::write(ws.config_path(), new) {
            Ok(()) => self.show_models = on,
            Err(e) => self.problem(Problem::new("harness.toml couldn't be written.", e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_models_is_read_leniently_and_written_in_its_section() {
        assert!(!read_show_models(""));
        assert!(!read_show_models("model = \"haiku\"\n[ui]\n"));
        assert!(read_show_models("[ui]\nshow_models = true\n"));
        let a = set_show_models("model = \"x\"\n", true);
        assert!(read_show_models(&a) && a.contains("model = \"x\""));
        let b = set_show_models(&a, false);
        assert!(!read_show_models(&b));
        assert_eq!(b.matches("[ui]").count(), 1);
        let c = set_show_models("[ui]\nother = 1\n[x]\na = 1\n", true);
        assert!(read_show_models(&c) && c.contains("[x]"));
    }
}
