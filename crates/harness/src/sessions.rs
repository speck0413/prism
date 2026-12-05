//! Detached sessions: the holder (`session serve`), and the commands that start, list, attach to
//! and stop it. All traffic goes through the files described in `harness_core::detached`.

use crate::commands::{render_event, summary, workspace};
use anyhow::{bail, Context, Result};
use harness_core::api::PlanInput;
use harness_core::auto;
use harness_core::backend;
use harness_core::detached::{self, EventLog, Paths, State, Status, Tail};
use harness_core::modes::{self, Kind, Mode, Profile, Route, SendOpts};
use harness_core::setup::{Overrides, Setup};
use harness_core::stream::Event;
use harness_core::stream::PlannedTask;
use harness_core::workspace::Workspace;
use harness_core::{context, session};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(50);

#[cfg(unix)]
fn which(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// POSIX single-quote a word for a shell command line (the tmux launch line only).
#[cfg(unix)]
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Start `exe args..` detached from this process and its terminal, output appended to `log`.
/// On Unix, with a `tmux_name` and tmux on PATH (and `HARNESS_NO_TMUX` unset) it runs in that tmux
/// session; otherwise `setsid nohup`. On Windows it is a detached process group, never tmux.
pub fn spawn_detached(
    exe: &Path,
    args: &[OsString],
    cwd: &Path,
    log: &Path,
    tmux_name: Option<&str>,
) -> Result<()> {
    #[cfg(unix)]
    {
        let no_tmux = std::env::var_os("HARNESS_NO_TMUX").is_some_and(|v| !v.is_empty());
        if let (Some(name), Some(tmux), false) = (tmux_name, which("tmux"), no_tmux) {
            if spawn_tmux(&tmux, name, exe, args, cwd, log) {
                return Ok(());
            }
        }
    }
    #[cfg(not(unix))]
    let _ = tmux_name;
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)?;
    let mut cmd = detached_command(exe, args);
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out);
    cmd.spawn().context("starting the detached process")?;
    Ok(())
}

#[cfg(unix)]
fn detached_command(exe: &Path, args: &[OsString]) -> Command {
    let mut parts: Vec<OsString> = Vec::new();
    if which("nohup").is_some() {
        parts.push("nohup".into());
    }
    parts.push(exe.into());
    parts.extend(args.iter().cloned());
    let mut cmd;
    if which("setsid").is_some() {
        cmd = Command::new("setsid");
        cmd.args(&parts);
    } else {
        use std::os::unix::process::CommandExt;
        cmd = Command::new(&parts[0]);
        cmd.args(&parts[1..]).process_group(0);
    }
    cmd
}

#[cfg(windows)]
fn detached_command(exe: &Path, args: &[OsString]) -> Command {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    cmd
}

#[cfg(unix)]
/// The tmux server has its own environment, so the holder gets this process's whole environment
/// (as the other holder does) through a private file that the command sources and deletes. Values
/// never appear on a command line, where `ps` would show them.
fn spawn_tmux(
    tmux: &Path,
    name: &str,
    exe: &Path,
    args: &[OsString],
    cwd: &Path,
    log: &Path,
) -> bool {
    let env_file = log.with_extension("env");
    if write_env_file(&env_file).is_err() {
        let _ = std::fs::remove_file(&env_file);
        return false;
    }
    let file = shell_quote(&env_file.to_string_lossy());
    let mut line = format!(
        ". {file}; rm -f {file}; exec {}",
        shell_quote(&exe.to_string_lossy())
    );
    for a in args {
        line.push_str(&format!(" {}", shell_quote(&a.to_string_lossy())));
    }
    line.push_str(&format!(" >> {} 2>&1", shell_quote(&log.to_string_lossy())));
    let started = Command::new(tmux)
        .args(["new-session", "-d", "-s", name, "-c"])
        .arg(cwd)
        .arg(line)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !started {
        let _ = std::fs::remove_file(&env_file);
    }
    started
}

#[cfg(unix)]
/// Write `export NAME='value'` for every variable of this process to `path`, readable by the
/// owner only.
fn write_env_file(path: &Path) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    for (k, v) in std::env::vars() {
        let valid = !k.is_empty()
            && !k.starts_with(|c: char| c.is_ascii_digit())
            && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if valid {
            writeln!(f, "export {k}={}", shell_quote(&v))?;
        }
    }
    Ok(())
}

/// Start a detached holder and wait until it has written its state. Returns the session id.
pub fn start(model: Option<&str>, task: Option<u32>, mode: Option<Mode>) -> Result<String> {
    start_in(&workspace()?, model, task, mode)
}

/// [`start`] in a given workspace. With a `mode` the holder routes each message the way a chat
/// on this machine does (see [`Routed`]).
pub fn start_in(
    ws: &Workspace,
    model: Option<&str>,
    task: Option<u32>,
    mode: Option<Mode>,
) -> Result<String> {
    let (id, paths) = detached::create(ws)?;
    let mut args: Vec<OsString> = vec!["session".into(), "serve".into(), id.clone().into()];
    if let Some(m) = model {
        args.push("--model".into());
        args.push(m.into());
    }
    if let Some(t) = task {
        args.push("--task".into());
        args.push(t.to_string().into());
    }
    if let Some(m) = mode {
        args.push("--mode".into());
        args.push(m.label().to_ascii_lowercase().into());
    }
    spawn_detached(
        &std::env::current_exe()?,
        &args,
        &ws.root,
        &paths.log(),
        Some(&format!("harness-{id}")),
    )?;
    let end = Instant::now() + Duration::from_secs(15);
    while paths.read_state().is_none() {
        if Instant::now() > end {
            bail!(
                "the session holder did not start; see {}",
                paths.log().display()
            );
        }
        std::thread::sleep(TICK);
    }
    Ok(id)
}

fn persist(paths: &Paths, state: &Mutex<State>) {
    if let Ok(s) = state.lock() {
        let _ = paths.write_state(&s);
    }
}

fn touch(state: &Mutex<State>, f: impl FnOnce(&mut State)) {
    if let Ok(mut s) = state.lock() {
        f(&mut s);
        s.updated = detached::now();
    }
}

/// Everything a holder's pieces share.
#[derive(Clone)]
struct Ctx {
    paths: Paths,
    log: Arc<Mutex<EventLog>>,
    state: Arc<Mutex<State>>,
    ended: Arc<AtomicBool>,
}

impl Ctx {
    /// Log an event for every viewer.
    fn emit(&self, event: &Event) -> u64 {
        self.log.lock().unwrap().append(event).unwrap_or(0)
    }

    fn set_status(&self, status: Status) {
        touch(&self.state, |s| s.status = status);
        persist(&self.paths, &self.state);
    }

    /// Copy a session's events to the log and the state until they end; then `on_end`.
    fn pump(
        &self,
        control: session::SessionControl,
        events: mpsc::Receiver<Event>,
        seen: impl Fn(&Event) + Send + 'static,
        on_end: impl FnOnce() + Send + 'static,
    ) {
        let cx = self.clone();
        std::thread::spawn(move || {
            for event in events {
                let seq = cx.emit(&event);
                seen(&event);
                touch(&cx.state, |s| match &event {
                    Event::Init { session_id, .. } => s.session_id = session_id.clone(),
                    Event::Done(d) => {
                        s.session_id = d.session_id.clone();
                        if !control.is_busy() {
                            s.status = Status::Idle;
                        }
                    }
                    Event::Error { .. } if seq == 1 => s.status = Status::Error,
                    _ => {}
                });
                persist(&cx.paths, &cx.state);
            }
            on_end();
        });
    }

    fn session_ended(&self) {
        touch(&self.state, |s| {
            if s.status != Status::Error {
                s.status = Status::Stopped;
            }
        });
        persist(&self.paths, &self.state);
        self.ended.store(true, Ordering::SeqCst);
    }
}

/// What a holder does with what arrives in its files.
trait Driver {
    /// One inbox line.
    fn line(&mut self, line: &str);
    /// One control line (`interrupt`, `stop`, `reload`).
    fn control(&mut self, cmd: &str);
}

/// The holder: owns one live backend session and serves it through the session files. With a
/// `mode` it routes every message like a chat on this machine does.
pub fn serve(id: &str, model: Option<String>, task: Option<u32>, mode: Option<Mode>) -> Result<()> {
    let ws = workspace()?;
    let paths = Paths::existing(&ws, id)?;
    let log = Arc::new(Mutex::new(EventLog::open(&paths)));
    let mut initial = State::new(id, model.as_deref().unwrap_or(""));
    initial.task = task;
    if let Some(m) = mode {
        initial.mode = m.label().to_ascii_lowercase();
    }
    let state = Arc::new(Mutex::new(initial));
    persist(&paths, &state);
    let cx = Ctx {
        paths: paths.clone(),
        log,
        state: state.clone(),
        ended: Arc::new(AtomicBool::new(false)),
    };
    let beat = detached::settings(&ws).heartbeat_secs;
    if let Some(mode) = mode {
        let start = context::expose_binary_on_path().and_then(|()| Setup::load(&ws).map(drop));
        return match start {
            Ok(_) => {
                touch(&state, |s| s.model = model.clone().unwrap_or_default());
                cx.set_status(Status::Idle);
                let driver = Routed::new(cx.clone(), ws, mode, model);
                hold(&cx, beat, driver)
            }
            Err(e) => fail(&cx, &e),
        };
    }
    match open_session(&ws, model.as_deref()) {
        Ok((control, events, model_name)) => {
            touch(&state, |s| s.model = model_name);
            persist(&paths, &state);
            cx.set_status(Status::Idle);
            let end = cx.clone();
            cx.pump(control.clone(), events, |_| {}, move || end.session_ended());
            hold(
                &cx,
                beat,
                Plain {
                    cx: cx.clone(),
                    control,
                    stopping: false,
                },
            )
        }
        Err(e) => fail(&cx, &e),
    }
}

fn fail(cx: &Ctx, e: &anyhow::Error) -> Result<()> {
    cx.emit(&Event::Error {
        message: format!("{e:#}"),
    });
    cx.set_status(Status::Error);
    Ok(())
}

fn open_session(
    ws: &Workspace,
    model: Option<&str>,
) -> Result<(session::SessionControl, mpsc::Receiver<Event>, String)> {
    context::expose_binary_on_path()?;
    let setup = Setup::load(ws)?;
    let backend = setup.backend(None)?;
    let req = setup.session(
        ws,
        Overrides {
            model,
            ..Overrides::default()
        },
    );
    backend::preflight(backend.as_ref(), &req.spec)?;
    let name = req.spec.model.clone();
    let (control, events) = session::start(&backend, &req)?.into_parts();
    Ok((control, events, name))
}

fn hold(cx: &Ctx, heartbeat_secs: u64, mut driver: impl Driver) -> Result<()> {
    let (mut inbox, mut ctl) = (Tail::new(), Tail::new());
    let mut beat = Instant::now();
    let mut counted = Instant::now();
    while !cx.ended.load(Ordering::SeqCst) {
        for line in inbox.read(&cx.paths.inbox()) {
            driver.line(&line);
        }
        for line in ctl.read(&cx.paths.control()) {
            driver.control(line.trim());
        }
        if counted.elapsed() >= Duration::from_secs(1) {
            counted = Instant::now();
            let viewers = cx.paths.count_viewers();
            if cx.state.lock().is_ok_and(|s| s.viewers != viewers) {
                touch(&cx.state, |s| s.viewers = viewers);
                persist(&cx.paths, &cx.state);
            }
        }
        if beat.elapsed() >= Duration::from_secs(heartbeat_secs) {
            beat = Instant::now();
            touch(&cx.state, |s| s.heartbeat = detached::now());
            persist(&cx.paths, &cx.state);
        }
        std::thread::sleep(TICK);
    }
    Ok(())
}

/// A holder with one backend session that gets every message as it comes.
struct Plain {
    cx: Ctx,
    control: session::SessionControl,
    stopping: bool,
}

impl Driver for Plain {
    fn line(&mut self, line: &str) {
        if self.stopping {
            return;
        }
        let text = detached::inbox_text(line);
        if text.trim().is_empty() {
            return;
        }
        self.cx.set_status(Status::Working);
        // Everyone attached sees what was sent, by whom ever it came.
        self.cx.emit(&Event::User {
            text: text.clone(),
            cid: detached::inbox_cid(line),
        });
        let _ = self.control.send(&text);
    }

    fn control(&mut self, cmd: &str) {
        match cmd {
            "interrupt" => self.control.interrupt(),
            "stop" if !self.stopping => {
                self.stopping = true;
                self.control.close();
            }
            _ => {}
        }
    }
}

/// What the router-aware holder keeps between messages: the live session, the profile it runs
/// and what it needs to resume.
#[derive(Default)]
struct Live {
    control: Option<session::SessionControl>,
    profile: Option<Profile>,
    /// Bumped for every session started, so the end of a replaced one is not the end of the holder.
    gen: u64,
    sid: String,
    succeeded: bool,
    model_override: Option<String>,
    enabled: Vec<String>,
    /// `reload` was asked: the next message restarts the session.
    stale: bool,
    stopping: bool,
}

/// A holder that does what a chat on this machine does with each message: the mode and the
/// router decide whether it is a question, a web lookup, a request for the planner or an offer to
/// make a task; a turn runs on the profile of its kind, restarting the session with `--resume`
/// only when the profile differs. Every wire of it goes through the session's events, so every
/// viewer sees the route and the planner's result.
struct Routed {
    cx: Ctx,
    live: Arc<Mutex<Live>>,
    work: mpsc::Sender<(String, Option<String>, SendOpts)>,
}

impl Routed {
    fn new(cx: Ctx, ws: Workspace, mode: Mode, model: Option<String>) -> Self {
        let auto_model = model.is_none();
        let live = Arc::new(Mutex::new(Live {
            model_override: model,
            ..Live::default()
        }));
        let (work, rx) = mpsc::channel::<(String, Option<String>, SendOpts)>();
        let worker = Worker {
            cx: cx.clone(),
            ws,
            live: live.clone(),
            mode,
            auto_model,
        };
        std::thread::spawn(move || {
            let mut w = worker;
            for (text, cid, opts) in rx {
                w.handle(&text, cid, opts);
            }
        });
        Self { cx, live, work }
    }
}

impl Driver for Routed {
    fn line(&mut self, line: &str) {
        let text = detached::inbox_text(line);
        if text.trim().is_empty() || self.live.lock().unwrap().stopping {
            return;
        }
        self.cx.set_status(Status::Working);
        self.cx.emit(&Event::User {
            text: text.clone(),
            cid: detached::inbox_cid(line),
        });
        let _ = self
            .work
            .send((text, detached::inbox_cid(line), detached::inbox_opts(line)));
    }

    fn control(&mut self, cmd: &str) {
        let mut l = self.live.lock().unwrap();
        match cmd {
            "interrupt" => {
                if let Some(c) = &l.control {
                    c.interrupt();
                }
            }
            "reload" => l.stale = true,
            "stop" if !l.stopping => {
                l.stopping = true;
                // The session's own end marks the holder stopped, once it is told.
                match l.control.take() {
                    Some(c) => c.close(),
                    None => self.cx.session_ended(),
                }
            }
            _ => {}
        }
    }
}

struct Worker {
    cx: Ctx,
    ws: Workspace,
    live: Arc<Mutex<Live>>,
    mode: Mode,
    /// The router picks the model while the config says `auto` and nothing was pinned.
    auto_model: bool,
}

impl Worker {
    fn handle(&mut self, text: &str, _cid: Option<String>, opts: SendOpts) {
        if let Some(m) = opts.mode {
            if m != self.mode {
                self.mode = m;
            }
            touch(&self.cx.state, |s| s.mode = m.label().to_ascii_lowercase());
        }
        {
            let mut l = self.live.lock().unwrap();
            for m in &opts.mcp {
                if !l.enabled.contains(m) {
                    l.enabled.push(m.clone());
                }
            }
        }
        let setup = match Setup::load(&self.ws) {
            Ok(s) => s,
            Err(e) => return self.say_error(&format!("{e:#}")),
        };
        let route = self.route(&setup, text, &opts);
        self.cx.emit(&Event::Routed {
            route: route.wire().to_string(),
            text: if route == Route::Suggest {
                text.to_string()
            } else {
                String::new()
            },
        });
        match route {
            Route::Chat(kind) => self.deliver(&setup, text, kind),
            Route::Plan => {
                let tier = (!opts.tier.is_empty()).then_some(opts.tier.as_str());
                let r =
                    harness_core::api::plan(&self.ws, &PlanInput::Request(text.to_string()), tier);
                self.cx.emit(&match r {
                    Ok(o) => Event::Planned {
                        added: o
                            .added
                            .into_iter()
                            .map(|t| PlannedTask {
                                id: t.id,
                                title: t.title,
                            })
                            .collect(),
                        error: None,
                    },
                    Err(e) => Event::Planned {
                        added: Vec::new(),
                        error: Some(format!("{e:#}")),
                    },
                });
                self.idle_if_quiet();
            }
            Route::Suggest => self.idle_if_quiet(),
        }
        self.save_mode();
    }

    fn route(&mut self, setup: &Setup, text: &str, opts: &SendOpts) -> Route {
        if let Some(k) = opts.profile {
            return Route::Chat(k);
        }
        if !modes::needs_router(self.mode, opts.web) {
            return modes::decide(self.mode, None, opts.web);
        }
        // A message sent mid-turn joins the turn, on the profile it has.
        {
            let l = self.live.lock().unwrap();
            if l.control.as_ref().is_some_and(|c| c.is_busy()) {
                return Route::Chat(l.profile.as_ref().map_or(Kind::Ask, |p| p.kind));
            }
        }
        let decision = auto::route_message(&self.ws, setup, text, setup.config.show_models());
        if self.auto_model && auto::is_auto(&setup.config.model) {
            let mut l = self.live.lock().unwrap();
            let family = auto::keep_higher(setup, l.model_override.as_deref(), &decision.family);
            l.model_override = Some(family);
        }
        modes::decide(self.mode, Some(decision.kind), false)
    }

    fn say_error(&self, message: &str) {
        self.cx.emit(&Event::Error {
            message: message.to_string(),
        });
        self.idle_if_quiet();
    }

    fn idle_if_quiet(&self) {
        let busy = self
            .live
            .lock()
            .unwrap()
            .control
            .as_ref()
            .is_some_and(|c| c.is_busy());
        if !busy {
            self.cx.set_status(Status::Idle);
        }
    }

    fn save_mode(&self) {
        let l = self.live.lock().unwrap();
        modes::save(
            &self.ws,
            &l.sid,
            &modes::Saved {
                mode: self.mode,
                profile: l.profile.as_ref().map(|p| p.kind),
            },
        );
    }

    /// Run `text` as a turn of `kind`: start the session, or restart it with `--resume` when
    /// (and only when) the profile differs.
    fn deliver(&mut self, setup: &Setup, text: &str, kind: Kind) {
        let control = match self.ensure(setup, kind) {
            Ok(c) => c,
            Err(e) => return self.say_error(&format!("{e:#}")),
        };
        if let Err(e) = control.send(text) {
            self.say_error(&format!("{e:#}"));
        }
    }

    fn ensure(&mut self, setup: &Setup, kind: Kind) -> Result<session::SessionControl> {
        let mut l = self.live.lock().unwrap();
        let (override_, enabled) = (l.model_override.clone(), l.enabled.clone());
        let (wanted, _) =
            setup.chat_session(&self.ws, kind, override_.as_deref(), None, &enabled)?;
        if let (Some(c), false) = (&l.control, l.stale) {
            if l.profile.as_ref() == Some(&wanted) {
                return Ok(c.clone());
            }
        }
        let backend = setup.backend(None)?;
        let resume = (l.succeeded && !l.sid.is_empty()).then(|| l.sid.clone());
        let (profile, req) = setup.chat_session(
            &self.ws,
            kind,
            override_.as_deref(),
            resume.as_deref(),
            &enabled,
        )?;
        if l.control.is_none() {
            backend::preflight(backend.as_ref(), &req.spec)?;
        }
        l.gen += 1;
        let gen = l.gen;
        if let Some(old) = l.control.take() {
            old.close();
        }
        l.stale = false;
        let (control, events) = session::start(&backend, &req)?.into_parts();
        l.profile = Some(profile);
        touch(&self.cx.state, |s| s.model = req.spec.model.clone());
        let (seen, end_live, end_cx) = (self.live.clone(), self.live.clone(), self.cx.clone());
        self.cx.pump(
            control.clone(),
            events,
            move |e| match e {
                Event::Init { session_id, .. } => seen.lock().unwrap().sid = session_id.clone(),
                Event::Done(d) => {
                    let mut l = seen.lock().unwrap();
                    if !d.session_id.is_empty() {
                        l.sid = d.session_id.clone();
                    }
                    l.succeeded |= !d.is_error;
                }
                _ => {}
            },
            move || {
                // Only the newest session's end ends the holder.
                if end_live.lock().unwrap().gen == gen {
                    end_cx.session_ended();
                }
            },
        );
        l.control = Some(control.clone());
        Ok(control)
    }
}

/// One session as `list` and the rpc `sessions` method show it.
pub type Row = harness_core::api::SessionRow;

pub fn rows(ws: &Workspace) -> Vec<Row> {
    harness_core::api::session_rows(ws)
}

/// One line per session: id, status, live|stale, heartbeat age in seconds, start time.
pub fn list() -> Result<()> {
    for r in rows(&workspace()?) {
        println!(
            "{}\t{}\t{}\t{}s\t{}",
            r.id,
            r.status,
            if r.stale { "stale" } else { "live" },
            r.heartbeat_age,
            r.started
        );
    }
    Ok(())
}

/// Ask the session to stop and wait for it; a stale holder is simply marked stopped.
pub fn stop(id: &str) -> Result<()> {
    println!("{}", stop_in(&workspace()?, id)?);
    Ok(())
}

/// [`stop`] in a given workspace; returns what happened as one line.
pub fn stop_in(ws: &Workspace, id: &str) -> Result<String> {
    let paths = Paths::existing(ws, id)?;
    let Some(mut st) = paths.read_state() else {
        bail!("session {id} has no state.json");
    };
    if st.status.is_over() {
        return Ok(format!("session {id} is already {}", st.status.name()));
    }
    if st.is_stale(&detached::settings(ws)) {
        st.status = Status::Stopped;
        st.updated = detached::now();
        paths.write_state(&st)?;
        return Ok(format!(
            "session {id} had no heartbeat (holder gone); marked stopped"
        ));
    }
    paths.command("stop")?;
    let end = Instant::now() + Duration::from_secs(30);
    while Instant::now() < end {
        if paths.read_state().is_some_and(|s| s.status.is_over()) {
            return Ok(format!("session {id} stopped"));
        }
        std::thread::sleep(TICK);
    }
    Ok(format!(
        "stop requested for session {id}; it is finishing its work"
    ))
}

/// What the user typed while attached.
enum In {
    Line(String),
    Eof,
}

/// Print events after `from`, then follow. Stdin lines go to the inbox; `/interrupt` and `/stop`
/// go to the control file; `/detach` or end of input leaves the session running. With `json` the
/// stored `{"seq","event"}` lines are printed as they are, ending with `{"end":"<why>"}`.
pub fn attach(id: &str, from: u64, json: bool) -> Result<()> {
    let ws = workspace()?;
    let paths = Paths::existing(&ws, id)?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if tx.send(In::Line(line)).is_err() {
                return;
            }
        }
        let _ = tx.send(In::Eof);
    });
    let mut out = std::io::stdout().lock();
    let mut emit =
        |text: &str| -> bool { writeln!(out, "{text}").and_then(|()| out.flush()).is_ok() };
    let mut tail = Tail::new();
    let end;
    'follow: loop {
        let over = paths.read_state().is_some_and(|s| s.status.is_over());
        let lines = tail.read(&paths.events());
        let quiet = lines.is_empty();
        for line in lines {
            let Some((seq, event)) = detached::parse_event_line(&line) else {
                continue;
            };
            if seq <= from {
                continue;
            }
            let shown = if json {
                Some(line)
            } else {
                match &event {
                    Event::Done(d) => Some(summary(d)),
                    Event::Error { message } => Some(format!("error: {message}")),
                    other => render_event(other),
                }
            };
            if let Some(text) = shown {
                if !emit(&text) {
                    return Ok(());
                }
            }
        }
        while let Ok(input) = rx.try_recv() {
            match input {
                In::Eof => {
                    end = "detached";
                    break 'follow;
                }
                In::Line(l) => match l.trim() {
                    "/detach" => {
                        end = "detached";
                        break 'follow;
                    }
                    "/interrupt" => paths.command("interrupt")?,
                    "/stop" => paths.command("stop")?,
                    "" => {}
                    text => paths.send(text)?,
                },
            }
        }
        if over && quiet {
            end = "stopped";
            break;
        }
        std::thread::sleep(TICK);
    }
    let _ = if json {
        emit(&serde_json::json!({ "end": end }).to_string())
    } else {
        emit(&format!("[{end}]"))
    };
    Ok(())
}

/// `harness detach -- ARGS`: run this binary with ARGS detached, logging to
/// `.harness/runs/remote-<ts>.log`; print the log path.
pub fn detach_run(args: &[String]) -> Result<()> {
    let ws = workspace()?;
    println!(
        "{}",
        detach_in(&ws, &std::env::current_dir()?, args)?.display()
    );
    Ok(())
}

/// [`detach_run`] in a given workspace and directory; returns the log path.
pub fn detach_in(ws: &Workspace, cwd: &Path, args: &[String]) -> Result<PathBuf> {
    std::fs::create_dir_all(ws.runs_dir())?;
    let ts = detached::now();
    let mut log = ws.runs_dir().join(format!("remote-{ts}.log"));
    let mut n = 1;
    while log.exists() {
        log = ws.runs_dir().join(format!("remote-{ts}-{n}.log"));
        n += 1;
    }
    std::fs::write(&log, "")?;
    let mut wrapped: Vec<OsString> =
        vec!["detach-exec".into(), exit_file(&log).into(), "--".into()];
    wrapped.extend(args.iter().map(OsString::from));
    spawn_detached(&std::env::current_exe()?, &wrapped, cwd, &log, None)?;
    Ok(log)
}

/// The file next to a run log that holds the run's exit code once it has finished.
pub fn exit_file(log: &Path) -> PathBuf {
    log.with_extension("exit")
}

/// `detach-exec FILE -- ARGS`: run this binary with ARGS (output goes where ours does) and write
/// its exit code to FILE atomically when it ends. That file is the end marker `remote logs
/// --follow` waits for.
pub fn detach_exec(file: &str, args: &[String]) -> Result<()> {
    let code = Command::new(std::env::current_exe()?)
        .args(args)
        .status()
        .map_or(127, |s| s.code().unwrap_or(137));
    let tmp = format!("{file}.tmp");
    std::fs::write(&tmp, format!("{code}\n"))?;
    std::fs::rename(&tmp, file)?;
    std::process::exit(code);
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn tmux_holder_gets_the_whole_environment_through_a_private_file_not_the_command_line() {
        let dir = tempfile::tempdir().unwrap();
        let record = dir.path().join("tmux-args");
        let fake = dir.path().join("tmux");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n",
                record.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("ZZ_TMUX_TEST_SECRET", "hun'ter2");
        let log = dir.path().join("run.log");
        let ok = spawn_tmux(
            &fake,
            "n",
            Path::new("/bin/harness"),
            &["session".into(), "serve".into()],
            dir.path(),
            &log,
        );
        assert!(ok);
        let args = std::fs::read_to_string(&record).unwrap();
        assert!(
            !args.contains("hun"),
            "a value reached the command line: {args}"
        );
        let env_file = log.with_extension("env");
        let text = std::fs::read_to_string(&env_file).unwrap();
        assert!(
            text.contains("export ZZ_TMUX_TEST_SECRET='hun'\\''ter2'"),
            "{text}"
        );
        let mode = std::fs::metadata(&env_file).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "the env file must be private: {mode:o}");
        assert!(
            args.contains(&format!("rm -f '{}'", env_file.display())),
            "{args}"
        );
    }
}
