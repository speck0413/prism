//! The App: state, the message bus from background threads and the first-run stages (welcome,
//! sign in, set up). The window shell (tab row, ribbon, tabs, panels, status bar) is in `shell.rs`.

use crate::auth::{self, Login};
use crate::persist::Settings;
use crate::theme::{self, Look, Width};
use crate::views::{
    chat::ChatState,
    context::ContextState,
    plan::{PlanMsg, PlanState},
    runs::RunsState,
    setup::SetupState,
};
use prism_core::breakdown::Breakdown;
use prism_core::events::WsEvent;
use prism_core::workspace::Workspace;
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
    /// The companion CLI that runs local chat holders.
    pub cli: Option<PathBuf>,
    /// A folder to open at start.
    pub workspace: Option<PathBuf>,
    /// The "Open folder" dialog; `None` when the person cancels.
    pub pick_folder: Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>,
    pub pick_files: Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>,
    pub paste_files: Arc<dyn Fn() -> Vec<egui::DroppedFile> + Send + Sync>,
    pub open_url: Opener<str>,
    pub open_path: Opener<Path>,
    /// How often sign-in is checked while waiting.
    pub auth_poll: Duration,
    /// How long to wait for a native chooser before offering alternatives.
    pub picker_wait: Duration,
    /// How long to wait for the sign-in URL before offering to try again.
    pub url_wait: Duration,
    pub toast_time: Duration,
    /// The workspaces this user has opened (the dashboard reads it).
    pub registry: prism_core::registry::Registry,
    /// How other computers are reached and how a lost connection is retried.
    pub remote: prism_core::remote::Remote,
    /// Host the web app when it is switched on (tests leave it off).
    pub host_remote: bool,
}

impl AppConfig {
    pub fn production() -> Self {
        Self {
            config_dir: {
                let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
                prism_core::compat::adopt_dir(&base.join("harness-gui"), &base.join("prism-gui"));
                base.join("prism-gui")
            },
            workspace: None,
            cli: prism_core::setup::cli_exe(),
            pick_folder: Arc::new(crate::os::pick_folder),
            pick_files: Arc::new(crate::os::pick_files),
            paste_files: Arc::new(crate::os::paste_files),
            open_url: Arc::new(|u: &str| crate::os::open_with_default(u)),
            open_path: Arc::new(|p: &Path| crate::os::open_path(p)),
            auth_poll: Duration::from_secs(2),
            picker_wait: Duration::from_secs(90),
            url_wait: Duration::from_secs(10),
            toast_time: Duration::from_secs(3),
            registry: prism_core::registry::Registry::user(),
            remote: prism_core::remote::Remote::default(),
            host_remote: true,
        }
    }
}

/// What background threads tell the UI thread.
pub(crate) enum Msg {
    Auth(auth::Status),
    Wake,
    Picked(Option<PathBuf>),
    FilesPicked(Vec<PathBuf>),
    Ws(WsEvent),
    ChatStarted(u64, Result<crate::views::chat::Started, String>),
    Chat(u64, prism_core::stream::Event),
    ChatEnded(u64),
    Breakdown(Result<Box<Breakdown>, String>),
    Hints(Vec<prism_core::advisor::Hint>),
    Reloaded(Result<prism_core::settings::ReloadReport, String>),
    Dashboard(
        Vec<prism_core::dashboard::Summary>,
        crate::views::dashboard::Facts,
    ),
    /// The Connect dialog's answer: the workspace is open, or why it cannot be.
    Connected(
        Result<std::sync::Arc<prism_core::remote::RemoteWorkspace>, prism_core::remote::Diagnosis>,
    ),
    ConnectProblem(prism_core::remote::Diagnosis),
    /// A line of a run going on in the background.
    RunLine(String),
    /// A run (started, or a stopped one answered) ended: how, and its log lines.
    RunAnswered(Result<(prism_core::run::Outcome, Vec<String>), String>),
    /// A turn of "Plan it with me": a piece of the answer, or the whole of it.
    Plan(u64, PlanMsg),
    /// An answer of the Files screen.
    Files(crate::views::files::Reply),
    Holder(u64, crate::views::chat::holder::Update),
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
    tx: Sender<(u64, u64, Msg)>,
    // Workers clone the bus when they start, before the next folder can open.
    ws_gen: u64,
    pub(crate) chat_gen: u64,
    pub(crate) ctx: egui::Context,
}

impl Bus {
    pub fn send(&self, m: Msg) {
        let _ = self.tx.send((self.ws_gen, self.chat_gen, m));
        self.ctx.request_repaint();
    }
    pub fn wake(&self) {
        self.send(Msg::Wake);
    }
    /// For a chat out of sight: its news waits for a frame at most `AWAY_FRAME` away, so a
    /// chat streaming in the background does not repaint the window at full rate.
    pub fn send_quiet(&self, m: Msg) {
        let _ = self.tx.send((self.ws_gen, self.chat_gen, m));
        self.ctx.request_repaint_after(AWAY_FRAME);
    }
}

/// How often news of chats out of sight is shown at most (the tree's state colours).
pub(crate) const AWAY_FRAME: Duration = Duration::from_secs(1);

/// A main-area tab. Dashboard, Chat and Runs are always there; Settings opens as a closable tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Main {
    Dashboard,
    Chat,
    Runs,
    Plan,
    Board,
    Files,
    Settings,
}

/// The ribbon's tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ribbon {
    Home,
    Settings,
}

/// The bottom panel's tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Drawer {
    Context,
    Logs,
}

/// The Ctrl+K command search.
#[derive(Default)]
pub(crate) struct Palette {
    pub query: String,
    pub selected: usize,
}

pub(crate) struct Waiting {
    pub login: Option<Login>,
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

pub(crate) struct Toast {
    pub text: String,
    pub expires: Instant,
}

pub(crate) struct WsState {
    /// The folder, when it is on this machine.
    pub ws: Option<Workspace>,
    /// The workspace as the views see it: a folder here, or one on another computer.
    pub api: Arc<dyn prism_core::api::Workspace>,
    pub gen: u64,
    stop: Arc<AtomicBool>,
    pub initialised: bool,
}

impl Drop for WsState {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

pub struct App {
    pub(crate) cfg: AppConfig,
    pub(crate) bus: Bus,
    rx: Receiver<(u64, u64, Msg)>,
    pub(crate) settings: Settings,
    pub(crate) look: Look,
    pub(crate) last_class: Option<Width>,
    pub(crate) ws: Option<WsState>,
    pub(crate) auth: Option<auth::Status>,
    pub(crate) auth_inflight: bool,
    pub(crate) sign_in: SignIn,
    pub(crate) skipped_sign_in: bool,
    pub(crate) main: Main,
    /// The last view that was not Settings (where leaving Settings goes back to).
    pub(crate) last_view: Main,
    pub(crate) ribbon_collapsed: bool,
    pub(crate) drawer: Option<Drawer>,
    pub(crate) palette: Option<Palette>,
    pub(crate) dash: crate::views::dashboard::DashState,
    pub(crate) sign_in_open: bool,
    /// The first-run step that sets up the fallback order, while it is open.
    pub(crate) fallback_step: Option<crate::views::first_run::FallbackStep>,
    pub(crate) log_times: Vec<String>,
    pub(crate) forget_confirm: Option<String>,
    picker: Arc<std::sync::Mutex<()>>,
    /// The "Open a folder" path box: the typed path, and whether the folder dialog failed.
    pub(crate) path_dialog: Option<(String, bool)>,
    pub(crate) log: Vec<String>,
    pub(crate) show_models: bool,
    pub(crate) toasts: Vec<Toast>,
    /// Where the main area ends and how tall the chat box is: toasts sit clear of both.
    pub(crate) main_rect: egui::Rect,
    pub(crate) toast_lift: f32,
    /// Changes seen on disk before this moment are the app's own.
    pub(crate) ignore_reload_until: Option<Instant>,
    /// Items the app wrote itself (Remember, Forget, the model-choices switch), each until a
    /// moment: those changes are not ones made outside Prism.
    pub(crate) own_writes: Vec<(&'static str, Instant)>,
    pub(crate) banner: Option<Problem>,
    pub(crate) chat: ChatState,
    /// The other open chats of this project, out of sight: each keeps its own state and its
    /// own holder client, and keeps taking its holder's events (oldest first).
    pub(crate) away: Vec<ChatState>,
    /// The last chat connection number given out: unique in this window, so an event finds
    /// its chat whether it is on screen or away.
    pub(crate) chat_gens: u64,
    /// The sidebar's chat tree: what is open inline under a row.
    pub(crate) tree: crate::tree::TreeState,
    pub(crate) runs: RunsState,
    /// A run or build that did not start on uncommitted changes, until committed or cancelled.
    pub(crate) commit_first: Option<crate::views::commitfirst::CommitFirst>,
    pub(crate) plan: PlanState,
    pub(crate) board: crate::views::board::BoardState,
    pub(crate) files: crate::views::files::FilesState,
    pub(crate) context: ContextState,
    pub(crate) setup: SetupState,
    pub(crate) hints: Vec<prism_core::advisor::Hint>,
    pub(crate) show_hints: bool,
    /// The "Connect to a computer…" dialog.
    pub(crate) connect: Option<crate::views::connect::ConnectState>,
    /// The connection to the open remote workspace was lost and is being made again.
    pub(crate) link_down: bool,
    /// The keyboard is moving the focus (Tab), so the focused control shows a ring.
    pub(crate) keyboard_nav: bool,
    /// The folder whose saved draft was last put back into the message box.
    pub(crate) draft_for: Option<String>,
    /// Settings > Remote access: the helpers this window hosts with and what the page shows.
    pub(crate) hosting: crate::views::remote::RemoteState,
}

impl App {
    pub fn new(ctx: &egui::Context, cfg: AppConfig) -> Self {
        let (tx, rx) = channel();
        let settings = Settings::load(&cfg.config_dir);
        // So the agent's `prism ...` commands find the prism binary next to this one.
        let _ = prism_core::context::expose_binary_on_path();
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
        crate::fonts::install(ctx);
        theme::apply(ctx, look);
        ctx.set_zoom_factor(settings.zoom);
        let mut app = Self {
            bus: Bus {
                tx,
                ws_gen: 0,
                chat_gen: 0,
                ctx: ctx.clone(),
            },
            rx,
            look,
            last_class: None,
            ws: None,
            auth: None,
            auth_inflight: false,
            sign_in: SignIn::Idle,
            skipped_sign_in: false,
            main: Main::Dashboard,
            last_view: Main::Dashboard,
            ribbon_collapsed: false,
            drawer: None,
            palette: None,
            dash: Default::default(),
            sign_in_open: false,
            fallback_step: None,
            log_times: Vec::new(),
            forget_confirm: None,
            picker: Default::default(),
            path_dialog: None,
            log: Vec::new(),
            show_models: true,
            toasts: Vec::new(),
            main_rect: egui::Rect::NOTHING,
            toast_lift: 0.0,
            ignore_reload_until: None,
            own_writes: Vec::new(),
            banner: None,
            chat: ChatState::default(),
            away: Vec::new(),
            chat_gens: 0,
            tree: Default::default(),
            runs: RunsState::default(),
            commit_first: None,
            plan: PlanState::default(),
            board: Default::default(),
            files: Default::default(),
            context: ContextState::default(),
            setup: SetupState::default(),
            hints: Vec::new(),
            show_hints: false,
            connect: None,
            link_down: false,
            keyboard_nav: false,
            draft_for: None,
            hosting: Default::default(),
            settings,
            cfg,
        };
        app.check_auth();
        if app.cfg.host_remote {
            app.start_remote_ticker();
        }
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
        // Another computer has its own claude: signing in here is not asked for it.
        if self.is_remote() {
            return Stage::Main;
        }
        if matches!(self.sign_in, SignIn::Done) {
            return Stage::SignIn;
        }
        if self.auth.is_none() {
            return Stage::Checking;
        }
        if self.claude_signed_out() && !self.skipped_sign_in {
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

    /// The status bar as one line (model, context, session cost, tips).
    pub fn status_text(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.link_down {
            parts.push("Reconnecting…".to_string());
        }
        if let Some(n) = self.viewing() {
            parts.push(format!("{n} viewing"));
        }
        if self.ws.is_some() {
            parts.push(format!("Model: {}", self.chat_label()));
        }
        // Sign-in is per computer: a remote workspace shows the host's.
        if let (Some(host), Some(ok)) = (
            self.api().and_then(|a| a.host()),
            self.setup.data.as_ref().and_then(|d| d.host_signed_in),
        ) {
            parts.push(if ok {
                format!("Signed in on {host}")
            } else {
                format!("Not signed in on {host}")
            });
        }
        if let Some(w) = self
            .setup
            .data
            .as_ref()
            .and_then(|d| d.safety.warning.clone())
        {
            parts.push(w);
        }
        parts.push(match self.context_percent() {
            Some(p) => format!("Context {}", crate::fmt::percent(p)),
            None => "Context: –".to_string(),
        });
        parts.push(format!("Session cost {}", crate::fmt::usd(self.spent())));
        if !self.hints.is_empty() {
            let n = self.hints.len();
            parts.push(format!("{n} tip{}", if n == 1 { "" } else { "s" }));
        }
        parts.join(" · ")
    }

    /// Where the main area starts, from the top of the window: the top bars (and the status
    /// header while it shows). UI-02 allows 84 px for the bars alone.
    pub fn top_chrome_px(&self) -> f32 {
        self.main_rect.min.y
    }

    /// How many toasts are on screen (never more than one).
    pub fn toast_count(&self) -> usize {
        self.toasts.len()
    }

    pub fn theme_preference(&self) -> egui::ThemePreference {
        self.look.preference
    }

    // ---- helpers for the views ----

    /// Record a diagnostic in the window's Logs panel.
    pub fn log(&mut self, line: impl Into<String>) {
        self.log.push(line.into());
        self.log_times.push(
            prism_core::text::local_iso(prism_core::detached::now())
                .get(11..19)
                .unwrap_or("")
                .to_string(),
        );
        if self.log.len() > 500 {
            self.log.drain(..100);
            self.log_times.drain(..100);
        }
    }

    pub(crate) fn toast(&mut self, text: impl Into<String>) {
        let expires = Instant::now() + self.cfg.toast_time;
        // One at a time: the newest replaces the one on screen (UI-51, UX-38).
        self.toasts.clear();
        self.toasts.push(Toast {
            text: text.into(),
            expires,
        });
        self.bus.ctx.request_repaint_after(self.cfg.toast_time);
    }

    /// `item` (a reload item name) is about to be written by the app itself.
    pub(crate) fn writing(&mut self, item: &'static str) {
        self.own_writes
            .push((item, Instant::now() + Duration::from_secs(3)));
    }

    /// The memory file is about to be written by the app itself.
    pub(crate) fn writing_memory(&mut self) {
        self.writing("memory");
    }

    pub(crate) fn problem(&mut self, p: Problem) {
        self.log(format!("problem: {} ({})", p.text, p.details));
        self.banner = Some(p);
    }

    /// The folder, when it is on this machine (settings, memory and the like work only here).
    pub(crate) fn ws(&self) -> Option<&Workspace> {
        self.ws.as_ref().and_then(|w| w.ws.as_ref())
    }

    /// The open workspace, wherever it is.
    pub(crate) fn api(&self) -> Option<Arc<dyn prism_core::api::Workspace>> {
        self.ws.as_ref().map(|w| w.api.clone())
    }

    pub(crate) fn is_remote(&self) -> bool {
        self.ws.as_ref().is_some_and(|w| w.api.is_remote())
    }

    /// "2 viewing" when more than one person looks at the chat.
    pub fn viewing(&self) -> Option<u32> {
        let n = if self.is_remote() {
            self.api()?.viewers()
        } else {
            self.chat.viewers
        };
        (n > 1).then_some(n)
    }

    /// What names the open workspace: `ws`, or `ws · devai` on another computer.
    pub fn workspace_title(&self) -> Option<String> {
        self.ws.as_ref().map(|w| w.api.title())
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
            started: Instant::now(),
            last_poll: Instant::now(),
            inflight: false,
            code: String::new(),
            notice,
        }));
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
        self.run_picker(self.cfg.pick_folder.clone(), Msg::Picked);
    }

    // A portal may never reply. Only the waiter owns a bus, so a late
    // choice cannot reach the UI. Bound stuck native threads to one.
    pub(crate) fn run_picker<T: Default + Send + 'static>(
        &self,
        pick: Arc<dyn Fn() -> T + Send + Sync>,
        reply: fn(T) -> Msg,
    ) {
        let (bus, wait, picker) = (self.bus.clone(), self.cfg.picker_wait, self.picker.clone());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            if let Ok(_guard) = picker.try_lock() {
                let _ = tx.send(pick());
            }
        });
        std::thread::spawn(move || {
            bus.send(reply(rx.recv_timeout(wait).unwrap_or_default()));
        });
    }

    /// The plain way to open a folder: type its path (also when no folder dialog can be shown).
    pub(crate) fn type_folder_path(&mut self) {
        self.path_dialog = Some((String::new(), false));
    }

    pub(crate) fn path_dialog_ui(&mut self, ctx: &egui::Context) {
        use crate::widgets::*;
        let Some((text, missing)) = self.path_dialog.as_mut() else {
            return;
        };
        let mut choice = None;
        let mut problem = None;
        let out = dialog_with(ctx, "path_dialog", 480.0, "Open a folder", |ui, part| {
            if part == Part::Body {
                if *missing {
                    error_text(
                        ui,
                        &prism_core::templates::message(None, "folder_picker_missing", &[]),
                    );
                }
                let r = field(
                    ui,
                    "Folder path",
                    text,
                    "For example: /home/me/projects/shop",
                );
                if ui.input(|i| i.key_pressed(egui::Key::Enter))
                    && (r.lost_focus() || r.has_focus())
                    && !text.trim().is_empty()
                {
                    choice = Some(true);
                }
                r.request_focus();
            } else {
                if primary_button_enabled(ui, "Open", !text.trim().is_empty()).clicked() {
                    choice = Some(true);
                }
                if button(ui, "Cancel").clicked() {
                    choice = Some(false);
                }
            }
        });
        if out.closed && choice.is_none() {
            choice = Some(false);
        }
        match choice {
            Some(true) => {
                let p = PathBuf::from(text.trim());
                if p.is_dir() {
                    self.path_dialog = None;
                    self.open_workspace(&p);
                } else {
                    problem = Some("That folder wasn't found. Check the path and try again.");
                }
            }
            Some(false) => self.path_dialog = None,
            None => {}
        }
        if let Some(p) = problem {
            self.toast(p);
        }
    }

    fn reset_workspace(&mut self) {
        self.bus.ws_gen += 1;
        self.plan = PlanState::default();
        self.board = Default::default();
        self.files = Default::default();
        self.tree = Default::default();
        self.chat = ChatState::default();
        // Their viewers close; the holders keep running, as when the window closes.
        self.away.clear();
        self.runs = RunsState::default();
        self.context = ContextState::default();
        self.setup = SetupState::default();
        self.hints.clear();
        self.banner = None;
        self.drawer = None;
        self.dash.dirty = true;
    }

    pub(crate) fn open_workspace(&mut self, root: &Path) {
        self.reset_workspace();
        let ws = Workspace::at(root);
        let api = prism_core::api::LocalWorkspace::shared(ws.clone());
        let stop = self.watch_events(&api);
        let initialised = ws.dir().is_dir();
        self.log(format!("opened folder {}", root.display()));
        self.settings.remember(root);
        self.settings.save(&self.cfg.config_dir);
        let abs = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let _ = self.cfg.registry.touch(&prism_core::registry::Entry::local(
            abs.display().to_string(),
        ));
        // Dashboard first when several workspaces are known; otherwise straight to Chat.
        self.main = if self.cfg.registry.list().len() > 1 {
            Main::Dashboard
        } else {
            Main::Chat
        };
        self.ws = Some(WsState {
            ws: Some(ws),
            api,
            gen: self.bus.ws_gen,
            stop,
            initialised,
        });
        self.refresh_show_models();
    }

    /// Forward the workspace's live events to the window until the returned flag is raised.
    fn watch_events(&self, api: &Arc<dyn prism_core::api::Workspace>) -> Arc<AtomicBool> {
        let stop = Arc::new(AtomicBool::new(false));
        let rx = api.watch();
        let (bus, flag) = (self.bus.clone(), stop.clone());
        std::thread::spawn(move || loop {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(e) => bus.send(Msg::Ws(e)),
                Err(RecvTimeoutError::Timeout) if !flag.load(Ordering::SeqCst) => {}
                Err(_) => return,
            }
        });
        stop
    }

    /// Open a workspace on another computer: the same tabs, over the connection.
    pub(crate) fn open_remote_workspace(
        &mut self,
        remote: Arc<prism_core::remote::RemoteWorkspace>,
    ) {
        self.reset_workspace();
        let api: Arc<dyn prism_core::api::Workspace> = remote;
        let stop = self.watch_events(&api);
        self.log(format!(
            "opened {}:{}",
            api.host().unwrap_or_default(),
            api.path()
        ));
        let _ = self
            .cfg
            .registry
            .touch(&prism_core::registry::Entry::remote(
                api.host().unwrap_or_default(),
                api.path(),
            ));
        self.link_down = false;
        self.main = Main::Chat;
        self.ws = Some(WsState {
            ws: None,
            api,
            gen: self.bus.ws_gen,
            stop,
            initialised: true,
        });
        self.show_models = true;
        self.refresh_show_models();
        self.preload_reloadable();
        self.on_view_shown(Main::Chat);
    }

    /// Say when the connection to a remote workspace drops and when it is back, and refresh what
    /// was shown after an outage. Called every frame.
    fn poll_link(&mut self) {
        let Some(api) = self.api().filter(|a| a.is_remote()) else {
            return;
        };
        self.bus
            .ctx
            .request_repaint_after(Duration::from_millis(400));
        let down = api.link() != prism_core::api::LinkState::Up;
        if down != self.link_down {
            self.link_down = down;
            self.dash.dirty = true;
            self.log(if down {
                "the connection was lost; trying to get it back"
            } else {
                "the connection is back"
            });
        }
        if !down && api.take_reconnected() {
            self.toast("Reconnected");
            self.runs.dirty = true;
            self.context.dirty = true;
            self.dash.dirty = true;
            self.chat_link_back();
        }
    }

    pub(crate) fn set_up_folder(&mut self) {
        let Some(root) = self.ws().map(|w| w.root.clone()) else {
            return;
        };
        self.ignore_reload_until = Some(Instant::now() + Duration::from_secs(3));
        match prism_core::init::init(&root) {
            Ok(created) => {
                self.log(format!("set up folder: created {} files", created.len()));
                if let Some(w) = &mut self.ws {
                    w.initialised = true;
                }
                self.toast("This folder is ready");
                self.refresh_setup();
                self.offer_fallback_step(&root);
            }
            Err(e) => self.problem(Problem::new(
                "We couldn't set up this folder. Check that you're allowed to write to it.",
                format!("{e:#}"),
            )),
        }
    }

    // ---- messages ----

    fn pump(&mut self, ctx: &egui::Context) {
        while let Ok((gen, chat, m)) = self.rx.try_recv() {
            // Hints and picked files belong to the conversation that asked for them. Holder
            // messages carry their own chat's number: they reach it on screen or away.
            if chat != self.bus.chat_gen && matches!(m, Msg::Hints(_) | Msg::FilesPicked(_)) {
                continue;
            }
            // Window-wide jobs survive a folder change. A late session still needs closing.
            if self.ws.as_ref().is_none_or(|w| w.gen != gen) {
                match &m {
                    Msg::Wake
                    | Msg::Auth(_)
                    | Msg::Picked(_)
                    | Msg::Dashboard(..)
                    | Msg::Connected(_)
                    | Msg::ConnectProblem(_) => {}
                    Msg::ChatStarted(_, Ok(s)) => {
                        s.control.close();
                        continue;
                    }
                    _ => continue,
                }
            }
            match m {
                Msg::Wake => {}
                Msg::Auth(s) => self.on_auth(s),
                Msg::Picked(Some(p)) => self.open_workspace(&p),
                Msg::FilesPicked(paths) => self.attach_selection(ctx, paths),
                Msg::Picked(None) => {
                    self.log("no folder dialog could be shown; asking for the path");
                    self.path_dialog = Some((String::new(), true));
                }
                Msg::Ws(e) => self.on_ws_event(e),
                Msg::ChatStarted(g, r) => self.on_chat_started(g, r),
                Msg::Chat(g, e) => self.for_chat(g, |a| a.on_chat_event(g, e)),
                Msg::ChatEnded(g) => self.for_chat(g, |a| a.on_chat_ended(g)),
                Msg::Holder(g, update) => self.for_chat(g, |a| a.on_holder(g, update)),
                Msg::Breakdown(r) => self.on_breakdown(r),
                Msg::Hints(h) => self.on_hints(h),
                Msg::Reloaded(r) => self.on_reloaded(r),
                Msg::Dashboard(list, facts) => self.dash.on_list(list, facts),
                Msg::Connected(r) => self.on_connected(r),
                Msg::ConnectProblem(d) => self.on_connect_problem(d),
                Msg::RunAnswered(r) => self.on_run_answered(r),
                Msg::RunLine(l) => self.on_run_line(l),
                Msg::Plan(g, m) => self.on_plan_msg(g, m),
                Msg::Files(r) => self.on_files_reply(r),
            }
        }
        self.toasts.retain(|t| t.expires > Instant::now());
        self.poll_link();
        self.poll_sign_in(ctx);
    }

    fn on_auth(&mut self, status: auth::Status) {
        self.auth_inflight = false;
        if matches!(status, auth::Status::SignedIn | auth::Status::SignedOut)
            && self.chat.missing == Some("claude")
            && self.has_harness("claude")
        {
            self.chat.missing = None;
        }
        if let SignIn::Waiting(w) = &mut self.sign_in {
            w.inflight = false;
            if status == auth::Status::SignedIn {
                self.log("signed in");
                self.sign_in = SignIn::Done;
            }
        } else if self.sign_in_open && status == auth::Status::SignedIn {
            // Check again can find an installation already signed in elsewhere.
            self.sign_in = SignIn::Done;
        }
        if let auth::Status::Unknown(d) = &status {
            self.log(format!("sign-in check was unclear: {d}"));
        }
        if self.auth.as_ref() != Some(&status) {
            self.dash.dirty = true;
        }
        self.auth = Some(status);
    }

    fn on_ws_event(&mut self, e: WsEvent) {
        match &e {
            // The holder can publish the answer after the charge was shown.
            WsEvent::DispatchRecorded { .. }
            | WsEvent::SessionEvent {
                event: prism_core::stream::Event::Done(_),
                ..
            } => {
                self.runs.dirty = true;
                self.dash.dirty = true;
            }
            WsEvent::ContextChanged => self.context.dirty = true,
            // The app's own writes (setting up a folder) are not outside changes.
            WsEvent::ReloadNeeded { .. }
                if self.ignore_reload_until.is_some_and(|u| Instant::now() < u) => {}
            WsEvent::ReloadNeeded { items } => {
                // The app's own writes are not changes made outside (B-07, B-08).
                let now = Instant::now();
                self.own_writes.retain(|(_, u)| now < *u);
                let items: Vec<String> = items
                    .iter()
                    .filter(|i| !self.own_writes.iter().any(|(o, _)| o == i))
                    .cloned()
                    .collect();
                if items.is_empty() {
                    return;
                }
                self.chat.reload_hint = Some(items);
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
        self.sync_draft();
        // Width class and touch decide sizes (UI-33).
        let class = theme::width_class(&ctx);
        let touch = ctx.input(|i| i.has_touch_screen());
        if self.last_class != Some(class) || touch != self.look.touch {
            self.last_class = Some(class);
            self.look.touch = touch;
            theme::apply(&ctx, self.look);
        }
        // A-01: Tab starts keyboard navigation, a pointer press ends it.
        ctx.input(|i| {
            for e in &i.events {
                match e {
                    egui::Event::Key {
                        key: egui::Key::Tab,
                        pressed: true,
                        ..
                    } => self.keyboard_nav = true,
                    egui::Event::PointerButton { pressed: true, .. } => self.keyboard_nav = false,
                    _ => {}
                }
            }
        });
        self.shell(ui, class);
        self.toasts_ui(&ctx);
        self.focus_ring(&ctx);
    }

    /// A-01: while the keyboard moves the focus, a 2 px accent ring around the focused control,
    /// whatever kind of widget it is (the custom-painted ones drew none).
    fn focus_ring(&self, ctx: &egui::Context) {
        if !self.keyboard_nav {
            return;
        }
        let Some(id) = ctx.memory(|m| m.focused()) else {
            return;
        };
        let Some(r) = ctx.read_response(id) else {
            return;
        };
        let t = theme::current(ctx);
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("focus_ring"),
        ))
        .rect_stroke(
            r.rect.expand(2.0),
            4,
            egui::Stroke::new(2.0, t.accent_fg),
            egui::StrokeKind::Outside,
        );
    }

    /// Show a main-area tab (opening it first when it is a closable one).
    pub(crate) fn show_main(&mut self, m: Main) {
        self.main = m;
        if m != Main::Settings {
            self.last_view = m;
        }
        self.on_view_shown(m);
    }

    /// The tab that owns the page on screen (F-01): the tab row always follows the page.
    pub(crate) fn ribbon(&self) -> Ribbon {
        if self.main == Main::Settings {
            Ribbon::Settings
        } else {
            Ribbon::Home
        }
    }

    pub(crate) fn on_view_shown(&mut self, m: Main) {
        match m {
            Main::Dashboard => self.dash.dirty = true,
            Main::Chat => self.ensure_chat(),
            Main::Runs => self.runs.dirty = true,
            Main::Plan => self.plan_shown(),
            Main::Board => self.board_shown(),
            Main::Files => self.files_shown(),
            Main::Settings => self.setup.dirty = true,
        }
    }

    pub(crate) fn banner_ui(&mut self, ui: &mut egui::Ui) {
        let Some(p) = self.banner.clone() else { return };
        let t = theme::current(ui.ctx());
        theme_frame(&t.error).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                crate::icons::icon_colored(ui, crate::icons::Icon::Error, 16.0, t.error.fg);
                ui.label(
                    egui::RichText::new(&p.text)
                        .text_style(theme::dense())
                        .color(t.error.fg),
                );
                if crate::widgets::button_compact(ui, "Dismiss", true).clicked() {
                    self.banner = None;
                }
                if self.drawer != Some(Drawer::Logs)
                    && crate::widgets::button_compact(ui, "Show details", true).clicked()
                {
                    self.drawer = Some(Drawer::Logs);
                }
            });
        });
        ui.add_space(theme::S2);
    }

    /// Toasts: bottom left above the status bar, one at a time, clear of the chat box.
    fn toasts_ui(&mut self, ctx: &egui::Context) {
        if self.toasts.is_empty() {
            return;
        }
        let t = *theme::current(ctx);
        let mut close = None;
        egui::Area::new(egui::Id::new("toasts"))
            .order(egui::Order::Tooltip)
            // X-03: bottom right, just above the status bar, clear of the message box and the
            // transcript's left column.
            .anchor(egui::Align2::RIGHT_BOTTOM, {
                let screen = ctx.content_rect();
                let below_main = if self.main_rect.is_positive() {
                    (screen.max.y - self.main_rect.max.y).max(0.0)
                } else {
                    theme::STATUS_BAR
                };
                egui::vec2(-theme::S4, -(below_main + self.toast_lift + theme::S2))
            })
            .show(ctx, |ui| {
                for (i, toast) in self.toasts.iter().enumerate() {
                    egui::Frame::new()
                        .fill(t.surface_raised)
                        .stroke(egui::Stroke::new(1.0, t.ok.border))
                        .corner_radius(theme::RADIUS_CARD)
                        .shadow(t.shadow_popup)
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                crate::icons::icon_colored(
                                    ui,
                                    crate::icons::Icon::CheckCircle,
                                    20.0,
                                    t.ok.fg,
                                );
                                ui.label(
                                    egui::RichText::new(&toast.text).text_style(theme::dense()),
                                );
                                if crate::icons::icon_button(ui, crate::icons::Icon::Close, "Close")
                                    .clicked()
                                {
                                    close = Some(i);
                                }
                            });
                        });
                    ui.add_space(theme::S1);
                }
            });
        if let Some(i) = close {
            self.toasts.remove(i);
        }
    }
}

/// A banner frame in a status colour.
pub(crate) fn theme_frame(c: &theme::StatusColors) -> egui::Frame {
    egui::Frame::new()
        .fill(c.bg)
        .stroke(egui::Stroke::new(1.0, c.border))
        .corner_radius(theme::RADIUS_CARD)
        .inner_margin(egui::Margin::symmetric(theme::S3 as i8, theme::S2 as i8))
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

    /// Who answers the chat, for labels: the model of your own, another backend, or Claude.
    pub(crate) fn answering(&self) -> String {
        if let Some(d) = self.setup.data.as_ref() {
            let selected = self.chat.model_override.as_deref().unwrap_or(&d.model);
            let key = if matches!(selected, "auto" | "") {
                prism_core::settings::auto_setting(&d.config)
            } else {
                selected.into()
            };
            if let Some(e) = prism_core::discovery::entry(&key) {
                return prism_core::discovery::label(&e.backend).into();
            }
            if self.chat.model_override.is_some() {
                let h = d.config["models"][&key]["backend"]
                    .as_str()
                    .unwrap_or("claude");
                return prism_core::discovery::label(h).into();
            }
        }
        self.setup
            .data
            .as_ref()
            .map(|d| d.answering.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "Claude".to_string())
    }

    /// The active backend is Claude, so Claude's sign-in matters (true until Settings are read).
    pub(crate) fn claude_active(&self) -> bool {
        !self.setup.data.as_ref().is_some_and(|d| d.other_backend)
    }

    /// Claude is the active backend and it is signed out.
    pub(crate) fn claude_signed_out(&self) -> bool {
        !self.is_remote() && self.claude_active() && self.signed_in() == Some(false)
    }

    /// Whether Claude is signed in, once that is known.
    pub(crate) fn signed_in(&self) -> Option<bool> {
        match self.auth {
            Some(auth::Status::SignedIn) => Some(true),
            Some(auth::Status::SignedOut) => Some(false),
            _ => None,
        }
    }
}

impl App {
    pub(crate) fn dialogs(&mut self, ctx: &egui::Context) {
        self.chat_dialogs(ctx);
        self.connect_dialog(ctx);
        self.shell_dialogs(ctx);
        self.path_dialog_ui(ctx);
    }
}

impl App {
    pub(crate) fn refresh_show_models(&mut self) {
        // The workspace says, here or on a host.
        self.refresh_setup();
    }

    pub(crate) fn toggle_show_models(&mut self, on: bool) {
        let Some(api) = self.api() else { return };
        // A display switch only: nothing running needs reloading for it.
        self.writing("config");
        match api.settings_set("show_models", &on.into()) {
            Ok(_) => self.show_models = on,
            Err(e) => self.problem(Problem::new("Your project settings couldn't be saved. Check that you can write to the project folder, then try again.", e)),
        }
    }
}

impl App {
    /// Model choices are shown (Options, "Show model details"); tests read it.
    pub fn models_shown(&self) -> bool {
        self.show_models
    }

    /// What is typed in the chat box now (tests read it).
    pub fn chat_input_text(&self) -> String {
        self.chat.input_text()
    }

    /// A turn of the plan interview is running (tests wait for its end).
    pub fn plan_busy(&self) -> bool {
        self.plan.is_busy()
    }

    /// What is typed in the plan answer box (tests read it).
    pub fn plan_input_text(&self) -> String {
        self.plan.input.clone()
    }

    /// The item the plan answer box is about: its number and whether it is a question.
    pub fn plan_focus(&self) -> Option<(u32, bool)> {
        self.plan.focus_item
    }

    /// A chat turn is running (tests wait for its end).
    pub fn chat_busy(&self) -> bool {
        self.chat.is_busy()
    }

    /// The items the "changed outside Prism" banner is about, when it shows (tests read it).
    pub fn reload_hint(&self) -> Option<Vec<String>> {
        self.chat.reload_hint.clone()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn desktop(root: &Path) -> App {
        let mut cfg = AppConfig::production();
        cfg.cli = None;
        cfg.config_dir = root.join("config");
        cfg.registry = prism_core::registry::Registry::at(root);
        cfg.host_remote = false;
        let mut app = App::new(&egui::Context::default(), cfg);
        app.open_workspace(root);
        app
    }

    #[test]
    fn news_of_a_chat_away_waits_for_a_slow_frame() {
        let dir = tempfile::tempdir().unwrap();
        let app = desktop(dir.path());
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        app.bus
            .ctx
            .set_request_repaint_callback(move |r| seen.lock().unwrap().push(r.delay));
        let delay = |send: &dyn Fn()| {
            let _ = app.bus.ctx.run_ui(Default::default(), |_| {});
            let _ = app.bus.ctx.run_ui(Default::default(), |_| {});
            asked.lock().unwrap().clear();
            send();
            asked.lock().unwrap().iter().min().copied()
        };
        // The chat on screen paints its news now; one away waits for a frame within a second.
        assert_eq!(delay(&|| app.bus.send(Msg::Wake)), Some(Duration::ZERO));
        let away = delay(&|| app.bus.send_quiet(Msg::Wake)).unwrap();
        assert!(
            away > Duration::from_millis(500) && away <= AWAY_FRAME,
            "{away:?}"
        );
    }

    #[test]
    fn switching_folders_drops_the_previous_plan_draft() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let mut app = desktop(a.path());
        app.plan.idea = "import A".into();
        app.plan.input = "answer for A".into();
        app.open_workspace(b.path());
        assert!(app.plan.idea.is_empty() && app.plan.input.is_empty());
    }

    #[test]
    fn switching_folders_ignores_late_chat_and_plan_results() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let mut app = desktop(a.path());
        let old = app.bus.clone();
        app.open_workspace(b.path());
        // Both folders have the same local chat and plan counters.
        old.send(Msg::ChatStarted(0, Err("failed in A".into())));
        old.send(Msg::Plan(0, PlanMsg::Partial("A".into())));
        app.bus.send(Msg::Plan(0, PlanMsg::Partial("B".into())));
        app.pump(&app.bus.ctx.clone());
        assert!(!app.log_lines().iter().any(|l| l.contains("failed in A")));
        assert_eq!(app.plan.partial, "B");
    }

    #[test]
    fn switching_chats_ignores_a_late_planner_reply() {
        let a = tempfile::tempdir().unwrap();
        prism_core::init::init(a.path()).unwrap();
        let mut app = desktop(a.path());
        let ws = app.ws().unwrap();
        let cfg = prism_core::config::Config::load(ws).unwrap();
        let other = prism_core::topics::Topics::open(ws, &cfg.topics, &cfg.backend, None).unwrap();
        let old = app.bus.clone();
        app.open_saved_chat(&other.index.chat);
        old.send(Msg::Chat(
            1,
            prism_core::stream::Event::Mode {
                mode: "plan".into(),
            },
        ));
        app.pump(&app.bus.ctx.clone());
        assert_ne!(app.chat.mode.mode, prism_core::modes::Mode::Plan);
    }
}
