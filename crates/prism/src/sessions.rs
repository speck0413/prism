//! Detached sessions: the holder (`session serve`), and the commands that start, list, attach to
//! and stop it. All traffic goes through the files described in `prism_core::detached`.

use crate::commands::{render_event, summary, workspace};
use anyhow::{bail, Context, Result};
use prism_core::backend;
use prism_core::detached::{self, EventLog, Paths, State, Status, Tail};
use prism_core::modes::{self, Kind, Profile, SendOpts};
use prism_core::setup::{Overrides, Setup};
use prism_core::stream::Event;
use prism_core::workspace::Workspace;
use prism_core::{context, session};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(50);
/// How often an idle holder looks whether its conversation should be compacted.
const IDLE_TICK: Duration = Duration::from_secs(20);
/// How often an idle holder looks whether its program was replaced by an update.
const HANDOVER_TICK: Duration = Duration::from_secs(2);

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
/// On Unix, with a `tmux_name` and tmux on PATH (and `PRISM_NO_TMUX` unset) it runs in that tmux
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
        let no_tmux = std::env::var_os("PRISM_NO_TMUX").is_some_and(|v| !v.is_empty());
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
    let mut child = cmd.spawn().context("starting the detached process")?;
    // This process stays its parent (a new session does not change that): it waits for the
    // holder's end on a thread of its own, so a long-running server leaves no zombies behind.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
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
    // (the holder's own environment is scrubbed below, after the choice)
    if which("setsid").is_some() {
        cmd = Command::new("setsid");
        cmd.args(&parts);
    } else {
        use std::os::unix::process::CommandExt;
        cmd = Command::new(&parts[0]);
        cmd.args(&parts[1..]).process_group(0);
    }
    prism_core::childenv::scrub(&mut cmd);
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
    prism_core::childenv::scrub(&mut cmd);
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
    let started = prism_core::childenv::command(tmux)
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
        let valid = !prism_core::childenv::is_session_var(&k)
            && !k.is_empty()
            && !k.starts_with(|c: char| c.is_ascii_digit())
            && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if valid {
            writeln!(f, "export {k}={}", shell_quote(&v))?;
        }
    }
    Ok(())
}

/// Start a detached holder and wait until it has written its state. Returns the session id.
pub fn start(model: Option<&str>) -> Result<String> {
    start_in(
        &workspace()?,
        None,
        &StartOpts {
            model,
            ..StartOpts::default()
        },
    )
}

/// How a holder starts.
#[derive(Debug, Default, Clone, Copy)]
pub struct StartOpts<'a> {
    /// A model setting (family, id or a model of your own); `None`: the configured one.
    pub model: Option<&'a str>,
    /// The chat's effort; `None`: `[chat] effort`.
    pub effort: Option<&'a str>,
    /// Run each message on the profile it asks for (a plain chat turn, or `/web` research), the
    /// way a chat on this machine does (see [`Routed`]).
    pub routed: bool,
    /// Run a saved chat (its id), or `new` for a new one: the holder keeps the chat's topics and
    /// runs each line the way the chat windows do (slash commands, topics). Implies `routed`.
    pub chat: Option<&'a str>,
}

pub const START_LIMIT: Duration = Duration::from_secs(30);

pub trait Clock {
    fn elapsed(&self) -> Duration;
    fn pause(&self);
}

impl Clock for Instant {
    fn elapsed(&self) -> Duration {
        Instant::elapsed(self)
    }
    fn pause(&self) {
        std::thread::sleep(TICK);
    }
}

/// RPC includes its preflight in the deadline. The CLI also returns the id
/// of a failed holder so its error event can be attached to.
pub fn start_in(ws: &Workspace, rpc: Option<&dyn Clock>, o: &StartOpts) -> Result<String> {
    let now = Instant::now();
    let clock = rpc.unwrap_or(&now);
    // One holder per saved chat: whoever opens it while a holder runs it (or is being started
    // for it, by another device) gets that holder. The lock is held until the new holder's state
    // is written, so the next one to look finds it.
    let saved = o.chat.filter(|c| *c != "new");
    let _claim = match saved {
        Some(chat) => {
            let path = detached::chat_lock(ws, chat);
            let lock = loop {
                anyhow::ensure!(clock.elapsed() < START_LIMIT, "opening chat timed out");
                if let Some(lock) = detached::lock(&path, Duration::from_millis(1))? {
                    break lock;
                }
                clock.pause();
            };
            if let Some(id) = chat_holder(ws, chat, clock)? {
                return Ok(id);
            }
            Some(lock)
        }
        None => None,
    };
    anyhow::ensure!(clock.elapsed() < START_LIMIT, "opening chat timed out");
    let (id, paths) = detached::create(ws)?;
    let mut args: Vec<OsString> = vec!["session".into(), "serve".into(), id.clone().into()];
    if let Some(m) = o.model {
        args.push("--model".into());
        args.push(m.into());
    }
    if let Some(e) = o.effort {
        args.push("--effort".into());
        args.push(e.into());
    }
    if o.routed || o.chat.is_some() {
        args.push("--routed".into());
    }
    if let Some(c) = o.chat {
        args.push("--chat".into());
        args.push(c.into());
    }
    spawn_detached(
        &detached::running_exe().context("cannot find the prism program")?,
        &args,
        &ws.root,
        &paths.log(),
        Some(&format!("prism-{id}")),
    )?;
    wait_ready(ws, &paths, &id, saved, clock, rpc.is_none())
        .with_context(|| format!("starting {id}, see {}", paths.log().display()))?;
    Ok(id)
}

// Revalidate after the process probe. A pid change or an old Idle snapshot
// is never proof the replacement is ready.
fn wait_ready(
    ws: &Workspace,
    paths: &Paths,
    id: &str,
    chat: Option<&str>,
    clock: &dyn Clock,
    cli: bool,
) -> Result<()> {
    let cfg = detached::settings(ws);
    let mut reason = anyhow::anyhow!("startup timed out");
    while clock.elapsed() < START_LIMIT {
        let check = || -> Result<Option<State>> {
            let before = paths.load_state()?;
            anyhow::ensure!(before.id == id, "wrong session id");
            let alive = before.pid != 0 && prism_core::runstate::probe_pid(before.pid)?;
            let _lock = paths.try_state()?.context("session state is busy")?;
            let current = paths.load_state()?;
            if !current.same_owner(&before) {
                return Ok(None);
            }
            if current.status.is_over() {
                return Ok(Some(current));
            }
            if current.status == Status::Starting
                || current.is_stale(&cfg)
                || !alive
                || stop_requested(paths)?
            {
                return Ok(None);
            }
            Ok(Some(current))
        };
        match check() {
            Ok(Some(s)) if s.status.is_over() => {
                if cli {
                    return Ok(());
                }
                bail!("holder {}", s.status.name());
            }
            Ok(Some(s)) if clock.elapsed() < START_LIMIT => {
                anyhow::ensure!(chat.is_none_or(|id| id == s.chat), "holder changed chats");
                return Ok(());
            }
            Ok(_) => reason = anyhow::anyhow!("startup timed out"),
            Err(e) => reason = e,
        }
        clock.pause();
    }
    Err(reason)
}

fn chat_holder(ws: &Workspace, chat: &str, clock: &dyn Clock) -> Result<Option<String>> {
    loop {
        anyhow::ensure!(clock.elapsed() < START_LIMIT, "opening chat timed out");
        let Some(s) = detached::list(ws).into_iter().find(|s| {
            s.chat == chat
                && !s.status.is_over()
                && if s.pid == 0 {
                    !s.is_stale(&detached::settings(ws))
                } else {
                    prism_core::runstate::pid_alive(s.pid)
                }
        }) else {
            return Ok(None);
        };
        let paths = Paths::new(ws, &s.id)?;
        if stop_requested(&paths)? {
            clock.pause();
            continue;
        }
        wait_ready(ws, &paths, &s.id, Some(chat), clock, false)
            .with_context(|| format!("opening {}, see {}", s.id, paths.log().display()))?;
        return Ok(Some(s.id));
    }
}

// Keep these descriptors for the whole time a driver or its worker can
// run. In particular, expiry of a heartbeat cannot release a frozen process's
// locks. Opening a chat and owning it use different locks.
struct Owner {
    _session: std::fs::File,
    chat: Option<(String, std::fs::File)>,
}

impl Owner {
    fn claim(paths: &Paths) -> Result<Self> {
        let file = detached::lock(&paths.dir.join("owner.lock"), Duration::from_secs(16))?
            .context("session already owned")?;
        Ok(Self {
            _session: file,
            chat: None,
        })
    }

    fn bind(&mut self, ws: &Workspace, chat: &str) -> Result<()> {
        if self.chat.as_ref().is_some_and(|(id, _)| id == chat) {
            return Ok(());
        }
        prism_core::workspace::check_name(chat)?;
        let path = ws.runs_dir().join("owners").join(chat);
        let file = detached::lock(&path, Duration::from_secs(2))?.context("chat already owned")?;
        self.chat = Some((chat.to_owned(), file));
        Ok(())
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
    owner: Arc<Mutex<Option<Owner>>>,
    paths: Paths,
    log: Arc<std::sync::OnceLock<Mutex<EventLog>>>,
    state: Arc<Mutex<State>>,
    ended: Arc<AtomicBool>,
    /// The project's folder, for notifications.
    root: PathBuf,
    /// Where the inbox and control tails are, and whether they are frozen for a handover.
    gate: Arc<Mutex<Gate>>,
}

/// What a handover to a newer program needs fixed while it happens: the holder stops reading its
/// inbox and control files, and the new holder reads on from these offsets.
#[derive(Default)]
struct Gate {
    frozen: bool,
    inbox: u64,
    ctl: u64,
}

impl Ctx {
    fn publish(&self) -> Result<()> {
        let owner = self.owner.lock().unwrap();
        anyhow::ensure!(owner.is_some(), "holder retired");
        let s = self.state.lock().unwrap();
        let lock = self.paths.lock_state()?;
        let current = self.paths.load_state()?;
        anyhow::ensure!(
            current.same_owner(&s) && !current.status.is_over(),
            "holder replaced"
        );
        lock.write(&s)
    }

    fn persist(&self) {
        if let Err(e) = self.publish() {
            eprintln!("{e:#}");
        }
    }

    fn active(&self) -> bool {
        self.owner.lock().unwrap().is_some()
    }

    fn heartbeat(&self) {
        touch(&self.state, |s| s.heartbeat = detached::now());
        self.persist();
    }

    // The gate is frozen and the worker is idle. No publication or event
    // append can cross the point where the lifetime locks change hands.
    fn retire(&self, joining: &Path, clock: &dyn Clock) -> Result<()> {
        while clock.elapsed() < Duration::from_secs(15) {
            if joining.try_exists()? {
                break;
            }
            clock.pause();
        }
        anyhow::ensure!(
            clock.elapsed() < Duration::from_secs(15),
            "handover timed out"
        );
        let mut owner = self.owner.lock().unwrap();
        let s = self.state.lock().unwrap();
        let lock = self.paths.lock_state()?;
        let mut next = self.paths.load_state()?;
        anyhow::ensure!(
            next.same_owner(&s) && next.status == Status::Starting,
            "expired handover"
        );
        next.pid = 0;
        next.heartbeat = detached::now();
        lock.write(&next)?;
        owner.take();
        Ok(())
    }

    fn ready(&self) -> Result<()> {
        let start = Instant::now();
        loop {
            let mut s = self.state.lock().unwrap();
            if let Some(lock) = self.paths.try_state()? {
                anyhow::ensure!(self.paths.load_state()?.same_owner(&s), "holder replaced");
                s.status = Status::Idle;
                s.updated = detached::now();
                return lock.write(&s);
            }
            drop(s);
            anyhow::ensure!(start.elapsed() < START_LIMIT, "session state is busy");
            std::thread::sleep(TICK);
        }
    }

    /// Log an event for every viewer.
    fn emit(&self, event: &Event) -> u64 {
        // Reading a long history can take time. Leave heartbeats free to run.
        let log = self
            .log
            .get_or_init(|| Mutex::new(EventLog::open(&self.paths)));
        let owner = self.owner.lock().unwrap();
        if owner.is_none() {
            return 0;
        }
        let seq = log.lock().unwrap().append(event).unwrap_or_else(|e| {
            eprintln!("{e:#}");
            0
        });
        drop(owner);
        self.tell(event);
        seq
    }

    /// The person's phone hears a question at once, and an answer or an error when nobody is
    /// looking at the chat (Settings > Notifications). Sent on its own thread.
    fn tell(&self, event: &Event) {
        use prism_core::push::{self, Kind};
        let watched = || self.paths.count_viewers() > 0;
        let kind = match event {
            Event::Ask { .. } => Kind::NeedsYou,
            Event::Done(_) if !watched() => Kind::Finished,
            Event::Error { .. } if !watched() => Kind::Failed,
            _ => return,
        };
        if !push::wanted(kind) {
            return;
        }
        let ws = Workspace::at(&self.root);
        let (id, chat) = self
            .state
            .lock()
            .map(|s| (s.id.clone(), s.chat.clone()))
            .unwrap_or_default();
        let title = prism_core::topics::Index::load(&ws, &chat)
            .map(|i| i.name())
            .unwrap_or_else(|| "Chat".to_string());
        let say = |k: &str, v: &[(&str, &str)]| prism_core::templates::message(Some(&ws), k, v);
        let body = match event {
            Event::Ask { text, .. } => text.clone(),
            Event::Error { message } => {
                say("push_chat_failed", &[("chat", &title), ("error", message)])
            }
            _ => say("push_chat_answered", &[("chat", &title)]),
        };
        let url = push::app_url("chat", &self.root, &[("chat", &chat), ("session", &id)]);
        let tag = format!("chat:{}:{id}", self.root.display());
        push::notify_later(push::notice(&ws, kind, body, url, tag));
    }

    fn set_status(&self, status: Status) {
        touch(&self.state, |s| s.status = status);
        self.persist();
    }

    /// Copy a session's events to the log and the state until they end; then `on_end`.
    fn pump(
        &self,
        control: session::SessionControl,
        events: mpsc::Receiver<Event>,
        seen: impl Fn(&Event) + Send + 'static,
        on_end: impl FnOnce() + Send + 'static,
    ) -> std::thread::JoinHandle<()> {
        let cx = self.clone();
        std::thread::spawn(move || {
            for event in events {
                let seq = cx.emit(&event);
                seen(&event);
                touch(&cx.state, |s| match &event {
                    Event::Init {
                        session_id, model, ..
                    } => {
                        s.session_id = session_id.clone();
                        // What the turn runs on, as the CLI reports it.
                        if !model.is_empty() {
                            s.model = model.clone();
                        }
                    }
                    Event::Done(d) => {
                        s.session_id = d.session_id.clone();
                        if s.status != Status::Starting && !control.is_busy() {
                            s.status = Status::Idle;
                        }
                    }
                    Event::Interrupted { .. } if !control.is_busy() => s.status = Status::Idle,
                    Event::Error { .. } if seq == 1 => s.status = Status::Error,
                    // Held until the next message: lists and the dashboard show it.
                    Event::Unavailable { .. } => {
                        if let Some(u) = prism_core::fallback::Unavailable::of(&event)
                            .filter(|u| u.reason == prism_core::fallback::USAGE_LIMIT)
                        {
                            s.limit = Some(prism_core::fallback::limit_words(&u));
                        }
                    }
                    _ => {}
                });
                cx.persist();
            }
            on_end();
        })
    }

    fn session_ended(&self) {
        touch(&self.state, |s| {
            if s.status != Status::Error {
                s.status = Status::Stopped;
            }
        });
        self.persist();
        self.ended.store(true, Ordering::SeqCst);
    }
}

/// What a holder does with what arrives in its files.
trait Driver {
    /// One inbox line, and the byte offset just after it (what names it in the inbox).
    fn line(&mut self, line: &str, end: u64);
    /// One control line (`interrupt`, `stop`, `reload`).
    fn control(&mut self, cmd: &str);
}

/// What a holder was started with (`session serve`).
#[derive(Debug, Default, Clone)]
pub struct Serve {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub routed: bool,
    pub chat: Option<String>,
    /// The Claude session a chat without a record carries on (with `chat` `new`): the record
    /// that is made for it starts from this conversation.
    pub resume: Option<String>,
    /// This holder takes over a session from another one (`inbox,control` byte offsets): same
    /// session files, no replay of what its viewers already saw.
    pub takeover: Option<(u64, u64)>,
    pub generation: Option<u64>,
    /// A line the new holder says at once (what a recovery had to decide for the person).
    pub note: Option<String>,
    /// A rule card the old holder left open (`id` and the rule): the new holder takes the
    /// person's answer to that same card.
    pub rule_asked: Option<(String, String)>,
}

/// The arguments of a holder that takes a session over: the same session files, the chat's
/// record, and the person's model CHOICE as Prism knows it (an entry name, or nothing for Auto;
/// never a backend model id), so the backend follows the entry.
struct HandOver<'a> {
    id: &'a str,
    chat: Option<&'a str>,
    offsets: (u64, u64),
    /// A Claude session a chat without a record carries on.
    resume_sid: Option<&'a str>,
    pin: Option<&'a str>,
    effort: Option<&'a str>,
    note: Option<&'a str>,
    /// An open rule card (`id`, rule) the new holder answers.
    rule_asked: Option<(&'a str, &'a str)>,
}

impl HandOver<'_> {
    fn args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec![
            "session".into(),
            "serve".into(),
            self.id.into(),
            "--routed".into(),
            "--chat".into(),
            self.chat.unwrap_or("new").into(),
            "--takeover".into(),
            format!("{},{}", self.offsets.0, self.offsets.1).into(),
        ];
        if let Some(sid) = self.resume_sid.filter(|s| !s.is_empty()) {
            args.push("--resume-sid".into());
            args.push(sid.into());
        }
        for (flag, v) in [
            ("--model", self.pin.filter(|pin| *pin != "auto")),
            ("--effort", self.effort),
            ("--note", self.note),
        ] {
            if let Some(v) = v.filter(|v| !v.is_empty()) {
                args.push(flag.into());
                args.push(v.into());
            }
        }
        if let Some((id, rule)) = self.rule_asked {
            args.push("--rule-asked".into());
            args.push(format!("{id} {rule}").into());
        }
        args
    }
}

/// The open rule card of a handover's `--rule-asked ID RULE`: its id and the rule.
pub fn rule_asked_arg(arg: &str) -> Option<(String, String)> {
    let (id, rule) = arg.split_once(' ')?;
    (!id.is_empty() && !rule.is_empty()).then(|| (id.to_string(), rule.to_string()))
}

/// The model choice an old holder's state stands for, and a line to say when it had to be
/// guessed. A holder that kept its choice (`pin`) is taken at its word. An older one only has
/// what its last turn ran on, which can be the backend's id of an entry's model: it maps back to
/// the `[models]` entry with that name or that model. Anything else is not told from Auto's pick
/// and the chat goes back to Auto.
fn recovered_pin(cfg: &prism_core::config::Config, s: &State) -> (Option<String>, Option<String>) {
    if let Some(p) = &s.pin {
        return ((!p.is_empty() && p != "auto").then(|| p.clone()), None);
    }
    let m = s.model.trim();
    if m.is_empty() || m == "auto" {
        return (None, None);
    }
    if cfg.model_entry(m).is_some() {
        return (Some(m.to_string()), None);
    }
    if let Some((name, _)) = cfg.models.entries.iter().find(|(_, e)| e.model == m) {
        return (Some(name.clone()), None);
    }
    (
        None,
        Some(prism_core::templates::message(
            None,
            "handover_model_unknown",
            &[],
        )),
    )
}

/// The model choice the latest holder of every saved chat had (`""`: Auto), by chat id; a chat
/// no holder is known for is left out.
pub fn chat_pins(ws: &Workspace) -> std::collections::HashMap<String, String> {
    match prism_core::config::Config::load(ws) {
        Ok(cfg) => pins_with(ws, &cfg),
        Err(_) => Default::default(),
    }
}

fn pins_with(
    ws: &Workspace,
    cfg: &prism_core::config::Config,
) -> std::collections::HashMap<String, String> {
    let mut latest: std::collections::HashMap<String, State> = Default::default();
    for s in detached::list(ws)
        .into_iter()
        .filter(|s| !s.chat.is_empty())
    {
        if latest.get(&s.chat).is_none_or(|o| o.updated < s.updated) {
            latest.insert(s.chat.clone(), s);
        }
    }
    latest
        .into_iter()
        .map(|(c, s)| (c, recovered_pin(cfg, &s).0.unwrap_or_default()))
        .collect()
}

/// The model choice the latest holder of the saved chat `chat` had (`None`: Auto, or none known).
pub fn chat_pin(ws: &Workspace, chat: &str) -> Option<String> {
    chat_pins(ws).remove(chat).filter(|p| !p.is_empty())
}

/// The holder: owns one live backend session and serves it through the session files. A
/// `routed` holder runs every message on the profile it asks for; with a `chat` it also keeps
/// that chat's topics and runs slash commands.
pub fn serve(id: &str, mut o: Serve) -> Result<()> {
    let ws = workspace()?;
    let paths = Paths::existing(&ws, id)?;
    if let Some(generation) = o.generation {
        // Tell the frozen worker we reached serve before it gives up its locks.
        let prior = paths.load_state()?;
        anyhow::ensure!(
            o.takeover.is_some()
                && prior.generation + 1 == generation
                && prior.status == Status::Starting,
            "expired handover"
        );
        std::fs::write(paths.dir.join(format!("joining-{generation}")), [])?;
    }
    let mut owner = Owner::claim(&paths)?;
    if let Some(chat) = o.chat.as_deref().filter(|c| *c != "new") {
        owner.bind(&ws, chat)?;
    }
    let lock = paths.lock_state()?;
    let mut initial = if o.takeover.is_some() {
        let prior = paths.load_state()?;
        // An older binary did not reserve a generation before launching us.
        if let Some(generation) = o.generation {
            anyhow::ensure!(
                prior.generation + 1 == generation
                    && prior.pid == 0
                    && prior.status == Status::Starting,
                "expired handover"
            );
        } else {
            anyhow::ensure!(
                prior.generation == 0 && !prior.status.is_over(),
                "expired handover"
            );
        }
        prior
    } else {
        anyhow::ensure!(!paths.state().try_exists()?, "session already started");
        State::new(id, o.model.as_deref().unwrap_or(""))
    };
    initial.generation = o.generation.unwrap_or(1);
    initial.status = Status::Starting;
    initial.pid = std::process::id();
    initial.heartbeat = detached::now();
    initial.updated = initial.heartbeat;
    initial.message_choices = o.routed || o.chat.is_some();
    if let Some(exe) = detached::running_exe() {
        initial.build = detached::binary_stamp(&exe);
        initial.exe = exe.to_string_lossy().into_owned();
    }
    // Every chat on a routed holder has a record, so its messages can be edited and branched.
    if o.routed && o.chat.is_none() {
        o.chat = Some("new".into());
    }
    if o.routed || o.chat.is_some() {
        // The chat's choice, as given: a handover carries it (never a backend model id), and
        // none means Auto, also after a handover. Set before the first write of the state, so
        // whoever sees the new holder sees it.
        let pin = o
            .model
            .clone()
            .filter(|m| !m.is_empty() && m != "auto")
            .unwrap_or_default();
        initial.model = pin.clone();
        initial.pin = Some(pin);
    }
    // Other devices can find this holder while it loads the saved chat.
    if let Some(chat) = o.chat.as_deref().filter(|c| *c != "new") {
        initial.chat = chat.to_string();
    }
    lock.write(&initial)?;
    drop(lock);
    // Says this holder records the messages it takes (see `Paths::untaken`).
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.taken())?;
    let cx = Ctx {
        owner: Arc::new(Mutex::new(Some(owner))),
        paths: paths.clone(),
        log: Arc::default(),
        state: Arc::new(Mutex::new(initial)),
        ended: Arc::new(AtomicBool::new(false)),
        root: ws.root.clone(),
        gate: Arc::new(Mutex::new(Gate::default())),
    };
    // Independent of config loading, backend startup and the frozen poll loop.
    std::thread::scope(|scope| {
        let (done, stop) = mpsc::channel::<u64>();
        let holder = &cx;
        scope.spawn(move || {
            let mut secs = 2;
            loop {
                match stop.recv_timeout(Duration::from_secs(secs)) {
                    Ok(configured) => {
                        secs = configured.clamp(1, 5);
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                if !holder.active() || !holder.paths.dir.exists() {
                    break;
                }
                holder.heartbeat();
            }
        });
        let _ = done.send(detached::settings(&ws).heartbeat_secs);
        let result = run_holder(&cx, ws, o).inspect_err(|e| {
            cx.emit(&Event::Error {
                message: format!("{e:#}"),
            });
            cx.set_status(Status::Error);
        });
        drop(done);
        result
    })
}

fn run_holder(cx: &Ctx, ws: Workspace, o: Serve) -> Result<()> {
    if o.routed || o.chat.is_some() {
        context::expose_binary_on_path()?;
        Setup::load(&ws)?;
        let start = o.takeover;
        let (driver, worker) = Routed::new(cx.clone(), ws, o)?;
        cx.ready()?;
        hold(cx, driver, start)?;
        // A deleted workspace can also end the poll loop, without a backend EOF.
        if cx.ended.load(Ordering::SeqCst) {
            let _ = worker.join();
        }
        return Ok(());
    }
    let (control, events, model_name) = open_session(&ws, o.model.as_deref())?;
    touch(&cx.state, |s| s.model = model_name);
    cx.ready()?;
    let end = cx.clone();
    cx.pump(control.clone(), events, |_| {}, move || end.session_ended());
    hold(
        cx,
        Plain {
            cx: cx.clone(),
            control,
            stopping: false,
        },
        None,
    )
}

fn open_session(
    ws: &Workspace,
    model: Option<&str>,
) -> Result<(session::SessionControl, mpsc::Receiver<Event>, String)> {
    context::expose_binary_on_path()?;
    let setup = Setup::load(ws)?;
    let setting = prism_core::autoroute::checked_chat_setting(&setup.config, model)?;
    let req = setup.session(
        ws,
        Overrides {
            model: Some(&setting),
            ..Overrides::default()
        },
    );
    // The model brings its backend: a model of your own (`[models.<name>]`) may run on pi.
    let backend = setup.backend(Some(&req.spec.backend))?;
    backend::preflight(backend.as_ref(), &req.spec)?;
    let name = req.spec.model.clone();
    let (control, events) = session::start(&backend, &req)?.into_parts();
    Ok((control, events, name))
}

fn hold(cx: &Ctx, mut driver: impl Driver, start: Option<(u64, u64)>) -> Result<()> {
    let (mut inbox, mut ctl) = match start {
        Some((i, c)) => (Tail::at(i), Tail::at(c)),
        None => (Tail::new(), Tail::new()),
    };
    let mut counted = Instant::now();
    while !cx.ended.load(Ordering::SeqCst) {
        {
            // Frozen: a handover to a newer program is under way and reads on from here.
            let mut g = cx.gate.lock().unwrap();
            if g.frozen {
                drop(g);
                std::thread::sleep(TICK);
                continue;
            }
            // Commands first. A model or effort chosen (`session.model`) comes in the inbox, so
            // it applies between the messages sent before and after it; a `model` command here
            // is from an older server and applies before the messages of this tick.
            // Stop closes admission under the state lock. Drain messages
            // already acknowledged before closing either kind of session.
            let mut stop = false;
            for line in ctl.read(&cx.paths.control()) {
                if line.trim() == "stop" {
                    stop = true;
                } else {
                    driver.control(line.trim());
                }
            }
            for (line, end) in inbox.read_ends(&cx.paths.inbox()) {
                driver.line(&line, end);
            }
            if stop {
                driver.control("stop");
            }
            g.inbox = inbox.offset();
            g.ctl = ctl.offset();
        }
        if counted.elapsed() >= Duration::from_secs(1) {
            counted = Instant::now();
            // The project folder or the holder's own folder is gone (a deleted project, a
            // finished test): nothing can reach this holder any more, so it ends.
            if !cx.root.exists() || !cx.paths.dir.exists() {
                break;
            }
            let viewers = cx.paths.count_viewers();
            if cx.state.lock().is_ok_and(|s| s.viewers != viewers) {
                touch(&cx.state, |s| s.viewers = viewers);
                cx.persist();
            }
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
    fn line(&mut self, line: &str, _: u64) {
        if !self.cx.active() {
            return;
        }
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
            files: Vec::new(),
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
    /// The effort the live session runs with.
    effort: String,
    /// Bumped for every session started, so the end of a replaced one is not the end of the holder.
    gen: u64,
    sid: String,
    succeeded: bool,
    model_override: Option<String>,
    /// The chat's own effort (`session.model`); `None`: `[chat] effort`.
    effort_override: Option<String>,
    enabled: Vec<String>,
    /// `reload` was asked: the next message restarts the session.
    stale: bool,
    /// The rules we keep as the live session's prompt carries them: a change restarts it, so a
    /// rule kept mid-chat applies to the next turn.
    rules: String,
    /// The workspace context the chat's session was last given: a resumed one gets it again
    /// only when it differs (empty: not known, so it is sent).
    context: String,
    stopping: bool,
    /// The model Auto switched the chat to (`None`: the small size).
    auto_model: Option<String>,
    /// The context the live session carries (its last message's input, cache reads and writes).
    ctx_tokens: u64,
    /// The backend that runs `sid`: a session resumes only on its own backend.
    backend: String,
    /// Where the next session starts: a fork of an earlier session at one of its messages
    /// (Branch from here, Edit and Resend), taken by the next start.
    start_from: Option<prism_core::topics::ForkFrom>,
    /// When the last turn ended (seconds since 1970; 0: none yet), for the cache's age.
    last_done: u64,
    /// The cache tier the last turn wrote (`Some(true)`: one hour), from its usage fields.
    ttl_1h: Option<bool>,
    /// The conversation was compacted since Auto last routed a message (a free point).
    compacted: bool,
    /// The model that answers, as the live session's CLI reports it (a family word resolved).
    answered: Option<String>,
    /// The live session runs one call per turn (no live input): a message sent while it runs
    /// waits in the holder and goes after the turn, as its own turn.
    queued: bool,
    /// The session (backend, id) that answered before a switch to another backend: kept when the
    /// new one fails before it answered anything (a model name the harness refuses).
    kept: Option<(String, String)>,
    /// A session id the running turn reported in place of the one that answered: it counts once
    /// the model answers in it.
    pending_sid: Option<String>,
    /// The model answered in the running turn (text, thinking or a tool call).
    turn_answered: bool,
}

/// What the holder's worker gets: a line from the inbox, or an event of the live session (a
/// chat's topics record each finished turn).
enum Work {
    RefreshTopics(Option<String>),
    Topic(prism_core::topics::CardChoice, String),
    Interrupt,
    Stop,
    /// Queued by the pump after the final event of this session generation.
    End(u64),
    /// A message: its text, sender's id, options, model choice and where its inbox line ends.
    Line(String, Option<String>, SendOpts, Option<String>, u64),
    Seen(Event),
    /// The person answered the question `id` with `key`.
    Choose(String, String),
    /// The person picked the chat's mode (`ask`, `code`, `plan`).
    Mode(String),
    /// The person picked the chat's model and effort (`model {..}`), in order with the messages.
    Model(String),
    /// "Undo this turn": the Code turn of checkpoint `id`.
    Undo(String),
    /// The live session's harness said it cannot serve the turn (out of tokens, unreachable).
    Unavailable(prism_core::fallback::Unavailable),
    /// The handoff note `id` for `action` (`here`, `new`) was written, or why not.
    NoteReady(String, String, Result<String, String>),
    /// The person's answer to the handoff note `id`: `use` (with the note as edited) or `cancel`.
    Handoff(String, String, String),
}

/// A holder that does what a chat on this machine does with each message: a question or a web
/// lookup (`/web`); a turn runs on the profile of its kind, restarting the session with `--resume`
/// only when the profile (or the chosen model or effort) differs. With a chat it also runs slash
/// commands and keeps the chat's topics, the way the chat windows do. Every wire of it goes
/// through the session's events, so every viewer sees the route.
struct Routed {
    cx: Ctx,
    live: Arc<Mutex<Live>>,
    work: mpsc::Sender<Work>,
}

impl Routed {
    fn prepare(cx: Ctx, ws: Workspace, o: Serve) -> Result<(Self, Worker, mpsc::Receiver<Work>)> {
        let live = Arc::new(Mutex::new(Live {
            model_override: o.model.filter(|m| !m.is_empty() && m != "auto"),
            effort_override: o.effort,
            ..Live::default()
        }));
        let (work, rx) = mpsc::channel::<Work>();
        let mut worker = Worker {
            cx: cx.clone(),
            ws,
            live: live.clone(),
            work: work.clone(),
            chat: None,
            pending: None,
            fallback: None,
            last_turn: None,
            turn_unavailable: false,
            unavailable_keys: Vec::new(),
            asked: 0,
            mode: modes::ChatMode::default(),
            mode_key: String::new(),
            code_turn: None,
            gates_asked: None,
            rule_asked: None,
            offer_asked: None,
            cid: None,
            replay: std::collections::VecDeque::new(),
            replay_asked: None,
            rewind_asked: None,
            handoff_asked: None,
            note: None,
            pointer: false,
            rated: None,
            troubled: 0,
            turn_errors: 0,
            route_asked: None,
            after_note: None,
            probe_asked: None,
            size_asked: None,
            limits: Default::default(),
            room_retry: None,
            idle_done: false,
            handover_failed: false,
            untaken: Vec::new(),
            held: Default::default(),
            turn_open: false,
        };
        if let Some(chat) = o.chat {
            worker.open_chat(&chat, o.resume.as_deref(), o.takeover.is_some())?;
            worker.carry_rule_card(o.rule_asked);
            if let Some(n) = o.note.as_deref().filter(|n| !n.is_empty()) {
                worker.note(n);
            }
        } else {
            // A holder without a chat keeps its mode under its own id.
            worker.mode_key = cx.state.lock().map(|s| s.id.clone()).unwrap_or_default();
            worker.mode = modes::chat_mode(&worker.ws, &worker.mode_key);
            worker.mode_event();
        }
        Ok((Self { cx, live, work }, worker, rx))
    }

    fn new(cx: Ctx, ws: Workspace, o: Serve) -> Result<(Self, std::thread::JoinHandle<()>)> {
        let (driver, worker, rx) = Self::prepare(cx, ws, o)?;
        let thread = std::thread::spawn(move || {
            let mut w = worker;
            let mut compacted = Instant::now();
            while !w.cx.ended.load(Ordering::SeqCst) {
                // A tick while nothing comes: a program replaced by an update takes the session
                // over, and an idle conversation is compacted in the background.
                let item = match rx.recv_timeout(HANDOVER_TICK) {
                    Ok(i) => i,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if w.live.lock().unwrap().stopping {
                            continue;
                        }
                        w.heal_status();
                        if w.hand_over(&rx) {
                            break;
                        }
                        w.release_held();
                        w.mark_taken();
                        if compacted.elapsed() >= IDLE_TICK {
                            compacted = Instant::now();
                            w.idle_tick();
                        }
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                w.run(item);
                w.mark_taken();
            }
        });
        Ok((driver, thread))
    }
}

impl Driver for Routed {
    fn line(&mut self, line: &str, end: u64) {
        if !self.cx.active() {
            return;
        }
        let choice = detached::inbox_model(line);
        let text = detached::inbox_text(line);
        let opts = detached::inbox_opts(line);
        if text.trim().is_empty() && opts.files.is_empty() {
            if let Some(cmd) = choice {
                let _ = self.work.send(Work::Model(cmd));
            } else if let Ok(record) = serde_json::from_str::<serde_json::Value>(line) {
                match record["control"].as_str() {
                    Some("interrupt") => {
                        let _ = self.work.send(Work::Interrupt);
                    }
                    Some("refresh_topics") => {
                        let _ = self.work.send(Work::RefreshTopics(
                            record["value"].as_str().map(String::from),
                        ));
                    }
                    Some("topic") => {
                        let value = &record["value"];
                        if let (Ok(choice), Some(message)) = (
                            serde_json::from_value(value["choice"].clone()),
                            value["message"].as_str(),
                        ) {
                            let _ = self.work.send(Work::Topic(choice, message.into()));
                        }
                    }
                    _ => {}
                }
            }
            return;
        }
        if self.live.lock().unwrap().stopping {
            return;
        }
        self.cx.set_status(Status::Working);
        self.cx.emit(&Event::User {
            text: text.clone(),
            cid: detached::inbox_cid(line),
            files: opts.files.clone(),
        });
        let _ = self.work.send(Work::Line(
            text,
            detached::inbox_cid(line),
            opts,
            choice,
            end,
        ));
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
            c if c.starts_with("mode ") => {
                let _ = self.work.send(Work::Mode(c[5..].trim().to_string()));
            }
            c if c.starts_with("undo ") => {
                let _ = self.work.send(Work::Undo(c[5..].trim().to_string()));
            }
            c if c.starts_with("handoff ") => {
                // `handoff {"id": .., "key": "use" | "cancel", "note": ..}`.
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&c[8..]) {
                    let word = |k: &str| v[k].as_str().unwrap_or("").to_string();
                    let _ = self
                        .work
                        .send(Work::Handoff(word("id"), word("key"), word("note")));
                }
            }
            c if c.starts_with("choose ") => {
                // `choose <id> <key>`: the answer to a question the holder asked (`Event::Ask`).
                let mut w = c.split_whitespace().skip(1);
                if let (Some(id), Some(key)) = (w.next(), w.next()) {
                    let _ = self.work.send(Work::Choose(id.into(), key.into()));
                }
            }
            "stop" if !l.stopping => {
                l.stopping = true;
                // The worker may still be opening the session for the last line.
                let _ = self.work.send(Work::Stop);
            }
            _ => set_model(&mut l, &self.cx, cmd),
        }
    }
}

/// `model {"model": .., "effort": ..}`: the chat's model and effort from the next message on
/// (`session.model`).
fn set_model(l: &mut Live, cx: &Ctx, cmd: &str) {
    if let Some(v) = cmd
        .strip_prefix("model ")
        .and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok())
    {
        let model = v["model"].as_str().unwrap_or("");
        let next = (!model.is_empty() && model != "auto").then(|| model.into());
        if l.model_override != next {
            l.auto_model = None;
        }
        l.model_override = next;
        l.effort_override = v["effort"].as_str().map(String::from);
        let pin = l.model_override.clone().unwrap_or_default();
        touch(&cx.state, |s| {
            s.model = model.to_string();
            s.pin = Some(pin);
        });
        cx.persist();
    }
}

/// A chat the holder runs: its topics (when `[topics] enabled`), what rides with the next message,
/// and what the running turn said and did (for the topic file).
#[derive(Default)]
struct Chat {
    topics: Option<prism_core::topics::Topics>,
    /// Lines for the agent that ride with the next message (topics, added context).
    forced: Vec<String>,
    turn_text: String,
    /// The streamed pieces of the answer not yet in `turn_text`: what a stop by kill keeps.
    turn_partial: String,
    turn_files: Vec<String>,
    /// The files the turn's edit and write tool calls changed.
    turn_changed: Vec<String>,
    turn_tools: Vec<(String, String)>,
    turn_tokens: Option<u64>,
    turn_asked: u64,
    /// The backend's id of the turn's last assistant message so far.
    turn_msg: String,
    /// What the settings were when the chat opened, for `/reload`.
    reloadable: Option<prism_core::reload::Reloadable>,
}

/// A message waiting for the running turn to end: text, client id, options, card choice and
/// where its inbox line ends.
type Held = (String, Option<String>, SendOpts, Option<String>, u64);

struct Worker {
    cx: Ctx,
    ws: Workspace,
    live: Arc<Mutex<Live>>,
    work: mpsc::Sender<Work>,
    chat: Option<Chat>,
    /// A message held while the person is asked whether Auto may switch the model for it.
    pending: Option<Pending>,
    /// The question whether to go on with the next harness of the fallback list.
    fallback: Option<FallbackAsk>,
    /// The last message sent to the live session and its kind (what a fallback sends again).
    last_turn: Option<(String, Kind)>,
    /// The running turn already said it is unavailable (one question per turn).
    turn_unavailable: bool,
    /// The list keys of the harnesses that said so since the person's last message.
    unavailable_keys: Vec<String>,
    /// Questions asked so far (their ids).
    asked: u64,
    /// The chat's mode (Ask, Code or Plan) and the plan its Plan mode is on, kept per chat.
    mode: modes::ChatMode,
    /// What the mode is kept under: the chat's id (or the holder's when it has no chat).
    mode_key: String,
    /// The Code turn running now: its checkpoint (none outside git) and the gate files before it.
    code_turn: Option<prism_core::checkpoint::CodeTurn>,
    /// The question about changed gate files, while it waits: its id and the files as they were.
    gates_asked: Option<(String, prism_core::checkpoint::GateCopy)>,
    /// The card that asks to keep a rule the agent proposed: its id and the rule.
    rule_asked: Option<(String, String)>,
    /// The card of the topic offer (its id) while a message waits for its answer.
    offer_asked: Option<String>,
    /// The sender's id of the message being handled.
    cid: Option<String>,
    /// The person's later messages an Edit or Resend sends again, oldest first.
    replay: std::collections::VecDeque<String>,
    /// The question "go on with the replay?", while it waits.
    replay_asked: Option<String>,
    /// The question about the later messages of an Edit or Resend: its id, the message's
    /// number and the text to run.
    rewind_asked: Option<(String, usize, String)>,
    /// The question "compact or hand off?", while it waits.
    handoff_asked: Option<String>,
    /// The handoff note being written or waiting for the person: id, action and the note.
    note: Option<(String, String, String)>,
    /// The next message carries a line that says where what was said before it is (a session
    /// that starts fresh after an Edit or Resend).
    pointer: bool,
    /// Auto's router already rated this message (with the topic judge's `changed`).
    rated: Option<(String, prism_core::autoroute::Rated)>,
    /// Troubled turns in a row (failed, tool errors, a message sent again): Auto's counters.
    troubled: u32,
    /// Tool calls of the running turn that failed.
    turn_errors: u32,
    /// The routing record of the card that waits, and when it was asked.
    route_asked: Option<(prism_core::autoroute::Record, u64)>,
    /// A bigger model the person accepted that starts fresh from a handoff note: the message
    /// waits for the note.
    after_note: Option<Pending>,
    /// The question "can't reach the model: try again?", while it waits: id, message, kind.
    probe_asked: Option<(String, String, Kind)>,
    /// The open size question and the limits already extended for this turn.
    size_asked: Option<(String, String)>,
    limits: prism_core::guard::TurnLimits,
    /// A handover to a newer program failed once: it is not tried again.
    handover_failed: bool,
    /// A pi turn ran out of room thinking and is tried once more with thinking off: the chat's
    /// own effort to put back after it.
    room_retry: Option<Option<String>>,
    /// The idle conversation was compacted already (until the next turn).
    idle_done: bool,
    /// Messages handled but not yet recorded as taken (their inbox line ends): a message that
    /// waits for the topic card is not in the chat's record yet.
    untaken: Vec<u64>,
    /// Messages sent while a turn of a one-call-per-turn session ran, oldest first: each goes
    /// after the running turn ends (so its answer is filed under it), Stop drops them. A held
    /// message is taken only when it goes: one dropped, or left by a holder that stopped, is
    /// shown as unanswered when the chat opens again.
    held: std::collections::VecDeque<Held>,
    /// A sent turn's ending has not reached the worker yet: the session can say it is free
    /// before its last event is saved, and a held message must not go ahead of it.
    turn_open: bool,
}

/// The fallback question waiting for the person's answer: where it goes, what was unavailable.
struct FallbackAsk {
    id: String,
    from: String,
    to: prism_core::fallback::Target,
    why: prism_core::fallback::Unavailable,
    text: String,
    kind: Kind,
}

/// A message Auto wants another model for, waiting for the person's answer.
struct Pending {
    id: String,
    offer: prism_core::autoroute::Offer,
    prompt: String,
    kind: Kind,
}

/// Tests only: while `$PRISM_TEST_DIR/pause.taken` exists, a holder about to note messages as
/// taken waits there (and says so in `paused.taken`), so a test can kill it in that window.
fn pause_before_taken() {
    let Some(dir) = std::env::var_os("PRISM_TEST_DIR").map(PathBuf::from) else {
        return;
    };
    let gate = dir.join("pause.taken");
    if !gate.exists() {
        return;
    }
    let _ = std::fs::write(dir.join("paused.taken"), b"");
    while gate.exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// One line about a tool call, for the topic file.
fn tool_line(name: &str, input: &serde_json::Value) -> String {
    let pick = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| input.get(k).and_then(|x| x.as_str()))
            .map(str::to_string)
    };
    let s = match name {
        "Bash" => pick(&["command"]),
        "Grep" | "Glob" => pick(&["pattern"]),
        _ => pick(&["file_path", "path", "command", "pattern", "url"]),
    };
    let s = s.unwrap_or_else(|| input.to_string());
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > 120 {
        s.chars().take(119).collect::<String>() + "…"
    } else {
        s
    }
}

/// The key of the offer's card for what Enter does in a line-mode chat (its answer is an empty
/// line).
const OFFER_ENTER: &str = "enter";

/// The files an Undo put back, as the project names them; a long list is cut with a count.
fn undone_list(ws: &Workspace, files: &[String]) -> String {
    const SHOWN: usize = 8;
    let names: Vec<String> = files
        .iter()
        .take(SHOWN)
        .map(|f| {
            std::path::Path::new(f)
                .strip_prefix(&ws.root)
                .map_or_else(|_| f.clone(), |p| p.display().to_string())
        })
        .collect();
    let mut list = names.join(", ");
    if files.len() > SHOWN {
        list.push_str(&format!(" and {} more", files.len() - SHOWN));
    }
    list
}

impl Worker {
    fn run(&mut self, item: Work) {
        if !self.cx.active() {
            return;
        }
        let item = match item {
            Work::Line(text, cid, opts, choice, end) if self.holds(&text) => {
                self.held.push_back((text, cid, opts, choice, end));
                return;
            }
            Work::Interrupt | Work::Stop => {
                self.held.clear();
                item
            }
            Work::Seen(e) => {
                let ended = match &e {
                    Event::Done(_) | Event::Interrupted { .. } => true,
                    Event::GuardTripped { rule, .. } => prism_core::guard::size_limit(rule),
                    _ => false,
                };
                if matches!(
                    e,
                    Event::Done(_)
                        | Event::Interrupted { .. }
                        | Event::GuardTripped { .. }
                        | Event::Error { .. }
                ) {
                    self.turn_open = false;
                }
                self.seen(e);
                if ended {
                    self.release_held();
                }
                return;
            }
            item => item,
        };
        match item {
            Work::RefreshTopics(pin) => {
                // A tree edit may have landed since the viewer opened. Never save
                // a stale copy of the index just to select a topic.
                if !self.busy() {
                    self.after_edit();
                    if let (Some(id), Some(t)) =
                        (pin, self.chat.as_mut().and_then(|c| c.topics.as_mut()))
                    {
                        t.pin((!id.is_empty()).then_some(id.as_str()));
                    }
                }
                self.topics_event();
            }
            Work::Topic(choice, message) => {
                // A second viewer may already have answered this card.
                let reply = self
                    .chat
                    .as_mut()
                    .and_then(|c| c.topics.as_mut())
                    .filter(|t| t.card().is_some_and(|card| card.message == message))
                    .and_then(|t| t.choose(choice));
                if let Some(reply) = reply {
                    self.topics_apply(reply);
                }
                self.topics_event();
                self.idle_if_quiet();
            }
            Work::Interrupt => {
                let control = self.live.lock().unwrap().control.clone();
                if let Some(c) = control.filter(|c| c.is_busy()) {
                    c.interrupt();
                    // The backend confirms on the same stream as its last tool results.
                } else {
                    self.cx.emit(&Event::Interrupted {
                        text: self.words("interrupt_done", &[]),
                    });
                    self.idle_if_quiet();
                }
            }
            Work::Stop => {
                let control = self.live.lock().unwrap().control.clone();
                match control {
                    Some(c) => c.close(),
                    None => self.cx.session_ended(),
                }
            }
            Work::End(gen) => {
                // A replaced session can finish after its successor starts.
                if self.live.lock().unwrap().gen == gen {
                    self.turn_open = false;
                    self.cx.session_ended();
                }
            }
            Work::Line(text, cid, opts, choice, end) => self.take(&text, cid, opts, choice, end),
            Work::Seen(e) => self.seen(e),
            Work::Choose(id, key) => self.choose(&id, &key),
            Work::Mode(word) => self.set_mode(&word),
            Work::Model(cmd) => set_model(&mut self.live.lock().unwrap(), &self.cx, &cmd),
            Work::Undo(id) => self.undo(Some(&id)),
            Work::Unavailable(u) => self.unavailable(u),
            Work::NoteReady(id, action, r) => self.note_ready(id, action, r),
            Work::Handoff(id, key, note) => self.handoff_answer(&id, &key, &note),
        }
    }

    /// Nothing is going on and nothing waits for an answer (an open rule card goes along with
    /// the session): a good moment to change programs.
    fn at_rest(&self) -> bool {
        self.quiet_but_rule() && self.cx.state.lock().is_ok_and(|s| s.status == Status::Idle)
    }

    /// A finished turn of a harness whose process ends a moment after its last event (pi) can
    /// leave the status on working for good: nothing is going on, so it says so.
    fn heal_status(&self) {
        if self.quiet() {
            let stale = self
                .cx
                .state
                .lock()
                .is_ok_and(|s| s.status == Status::Working);
            if stale {
                self.cx.set_status(Status::Idle);
            }
        }
    }

    /// A message waits in the holder while a turn of a one-call-per-turn session runs (a command
    /// does not wait).
    fn holds(&self, text: &str) -> bool {
        if text.trim_start().starts_with('/') {
            return false;
        }
        let l = self.live.lock().unwrap();
        l.queued && l.control.as_ref().is_some_and(|c| c.is_busy())
    }

    /// After a turn ended: the oldest waiting message goes, as a message of its own (the next one
    /// waits for its turn to end). The session says it is free just after its last event.
    fn release_held(&mut self) {
        if self.held.is_empty() || self.turn_open {
            return;
        }
        let end = Instant::now() + Duration::from_millis(500);
        while self.busy() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        if self.busy() {
            // The tick tries again.
            return;
        }
        if let Some((text, cid, opts, choice, end)) = self.held.pop_front() {
            self.take(&text, cid, opts, choice, end);
        }
    }

    /// Handle the inbox message whose line ends at `end`: the chat's record keeps which one it
    /// is with the message, and it is noted as taken after (see `mark_taken`).
    fn take(
        &mut self,
        text: &str,
        cid: Option<String>,
        opts: SendOpts,
        choice: Option<String>,
        end: u64,
    ) {
        self.untaken.push(end);
        let id = self.cx.paths.inbox_id(end);
        self.set_inbox(Some(id));
        self.handle(text, cid, opts, choice);
        self.set_inbox(None);
    }

    fn set_inbox(&mut self, id: Option<String>) {
        if let Some(t) = self.chat.as_mut().and_then(|c| c.topics.as_mut()) {
            t.set_inbox(id);
        }
    }

    /// Nothing is running, asked or waiting (whatever the status says).
    fn quiet(&self) -> bool {
        self.rule_asked.is_none() && self.quiet_but_rule()
    }

    /// Like `quiet`, but an open rule card does not count: it is only an offer, and a newer
    /// program's holder takes its answer (see `hand_over`).
    fn quiet_but_rule(&self) -> bool {
        !self.busy()
            && self.pending.is_none()
            && self.fallback.is_none()
            && self.gates_asked.is_none()
            && self.replay_asked.is_none()
            && self.replay.is_empty()
            && self.rewind_asked.is_none()
            && self.handoff_asked.is_none()
            && self.note.is_none()
            && self.route_asked.is_none()
            && self.after_note.is_none()
            && self.probe_asked.is_none()
            && self.size_asked.is_none()
            && self.room_retry.is_none()
            && self.held.is_empty()
    }

    /// The program file this holder started from was replaced (an update): at rest, the session
    /// goes to a holder of the new program, which resumes the same conversation in the same
    /// session files, so every viewer carries on. Returns whether this holder is done.
    fn hand_over(&mut self, rx: &mpsc::Receiver<Work>) -> bool {
        if self.handover_failed || !self.at_rest() {
            return false;
        }
        let Some(state) = self.cx.state.lock().ok().map(|s| s.clone()) else {
            return false;
        };
        if !detached::binary_replaced(&state) {
            return false;
        }
        // Stop reading the inbox, then see that nothing came in that the worker has not run.
        let (inbox, ctl) = {
            let mut g = self.cx.gate.lock().unwrap();
            g.frozen = true;
            (g.inbox, g.ctl)
        };
        if let Ok(item) = rx.try_recv() {
            self.cx.gate.lock().unwrap().frozen = false;
            self.run(item);
            return false;
        }
        let (chat, sid, model, effort) = {
            let l = self.live.lock().unwrap();
            let chat = self
                .chat
                .as_ref()
                .and_then(|c| c.topics.as_ref())
                .map(|t| t.index.chat.clone());
            (
                chat,
                l.sid.clone(),
                l.model_override.clone(),
                l.effort_override.clone(),
            )
        };
        let mut args = HandOver {
            id: &state.id,
            chat: Some(chat.as_deref().unwrap_or("new")),
            offsets: (inbox, ctl),
            resume_sid: if chat.is_none() { Some(&sid) } else { None },
            pin: model.as_deref(),
            effort: effort.as_deref(),
            note: None,
            rule_asked: self
                .rule_asked
                .as_ref()
                .map(|(id, rule)| (id.as_str(), rule.as_str())),
        }
        .args();
        // The old conversation's process is closed; the new holder resumes it at the next message.
        self.switch(None);
        {
            // `switch(None)` forgets the session to resume: keep it for a holder that fails.
            let mut l = self.live.lock().unwrap();
            if let Some(c) = self.chat.as_ref().and_then(|c| c.topics.as_ref()) {
                l.sid = c.index.current().session.clone();
                l.succeeded = !l.sid.is_empty();
            }
        }
        let exe = PathBuf::from(&state.exe);
        let generation = state.generation + 1;
        args.extend(["--generation".into(), generation.to_string().into()]);
        let paths = &self.cx.paths;
        let joining = paths.dir.join(format!("joining-{generation}"));
        let transfer = || -> Result<()> {
            touch(&self.cx.state, |s| s.status = Status::Starting);
            self.cx.publish()?;
            spawn_detached(&exe, &args, &self.ws.root, &paths.log(), None)?;
            self.cx.retire(&joining, &Instant::now())
        };
        let result = transfer();
        let _ = std::fs::remove_file(joining);
        match result {
            Ok(()) => {
                self.cx.ended.store(true, Ordering::SeqCst);
                true
            }
            Err(e) => {
                eprintln!("{e:#}");
                self.cx.set_status(Status::Idle);
                self.handover_failed = true;
                self.cx.gate.lock().unwrap().frozen = false;
                false
            }
        }
    }

    /// Open the chat (`new`, or a saved chat's id): its topics, the conversation so far of its
    /// topic (as events, so every viewer sees it), and the topic selector. `resume`: the session
    /// a new chat's record starts from; `quiet`: its viewers have the conversation already.
    fn open_chat(&mut self, chat: &str, resume: Option<&str>, quiet: bool) -> Result<()> {
        let mut c = Chat {
            reloadable: prism_core::reload::Reloadable::load(&self.ws).ok(),
            ..Chat::default()
        };
        let cfg = prism_core::config::Config::load(&self.ws)?;
        if cfg.topics.enabled {
            c.topics = Some(if chat == "new" {
                let mut t =
                    prism_core::topics::Topics::open(&self.ws, &cfg.topics, &cfg.backend, resume)?;
                // A conversation carried over from a holder without a record: its
                // messages come from Claude's own transcript (a backend that keeps
                // none leaves the record empty).
                if let Some(sid) = resume.filter(|s| !s.is_empty()) {
                    if prism_core::backend::kind_of(&cfg, &cfg.backend) == "claude-cli" {
                        let dirs = prism_core::claude::transcript::config_dirs();
                        let (turns, at) = prism_core::claude::transcript::load(&dirs, sid);
                        let turns: Vec<_> = turns
                            .into_iter()
                            .map(|x| (x.user, x.answer, x.msg))
                            .collect();
                        t.seed(&turns, at);
                    }
                }
                t
            } else {
                // A record its holder died before filling gets its messages back.
                prism_core::topics::Topics::seed_from_transcript(&self.ws, &cfg.topics, chat);
                if !quiet {
                    self.recover_unanswered(&cfg, chat);
                }
                prism_core::topics::Topics::open_chat(&self.ws, &cfg.topics, &cfg.backend, chat)
                    .context("cannot open saved chat")?
            });
        }
        if let Some(t) = &c.topics {
            let (id, session) = (t.index.chat.clone(), t.index.current().session.clone());
            anyhow::ensure!(chat == "new" || id == chat, "wrong saved chat");
            self.cx
                .owner
                .lock()
                .unwrap()
                .as_mut()
                .context("holder retired")?
                .bind(&self.ws, &id)?;
            touch(&self.cx.state, |s| s.chat = id);
            self.cx.persist();
            let backend = t.index.current().backend.clone();
            let fork = t.index.current().fork_from.clone();
            {
                let mut l = self.live.lock().unwrap();
                l.succeeded = !session.is_empty();
                // A branch (or a topic an Edit cut) starts by forking the session it came from.
                if session.is_empty() {
                    l.start_from = fork;
                }
                l.sid = session;
                l.backend = backend;
            }
            if !quiet {
                self.replay(t);
            }
        }
        self.mode_key = c
            .topics
            .as_ref()
            .map(|t| t.index.chat.clone())
            .unwrap_or_else(|| {
                self.cx
                    .state
                    .lock()
                    .map(|s| s.id.clone())
                    .unwrap_or_default()
            });
        self.mode = modes::chat_mode(&self.ws, &self.mode_key);
        self.chat = Some(c);
        self.topics_event();
        self.mode_event();
        Ok(())
    }

    /// A saved chat opened again after its holder stopped (killed, or the machine went down):
    /// what that holder left unanswered is shown as such in the chat's record, with a note each
    /// time, so the person can send it again (Resend). That is the message whose answer was cut
    /// off, and messages it acknowledged but never took. Nothing runs again by itself. Only
    /// earlier holders are looked at: this one holds the chat (see [`Owner::bind`]).
    fn recover_unanswered(&self, cfg: &prism_core::config::Config, chat: &str) {
        let mut earlier: Vec<Paths> = detached::list(&self.ws)
            .into_iter()
            .filter(|s| s.chat == chat)
            .filter_map(|s| Paths::new(&self.ws, &s.id).ok())
            .filter(|p| p.dir != self.cx.paths.dir)
            .collect();
        // Oldest first, as they were sent.
        earlier.reverse();
        let mut unsent = Vec::new();
        for p in &earlier {
            for (id, line) in p.untaken().unwrap_or_default() {
                let text = detached::inbox_text(&line);
                let opts = detached::inbox_opts(&line);
                let files: &[String] = if text.trim_start().starts_with('/') {
                    &[]
                } else {
                    &opts.files
                };
                unsent.push((id, modes::with_attachments(Some(&self.ws), files, &text)));
            }
        }
        let note = prism_core::templates::message(Some(&self.ws), "turn_cut_off", &[]);
        let editor = prism_core::topic_edit::Editor::new(&self.ws, &cfg.topics);
        if let Err(e) = editor.mark_unanswered(chat, &unsent, &note) {
            // Left for the next opening to try again.
            eprintln!("{e:#}");
            return;
        }
        for p in earlier.iter().filter(|p| p.taken().exists()) {
            let _ = std::fs::write(p.recovered(), b"");
        }
    }

    /// Record the messages handled since the last call as taken, unless one waits for the
    /// person's answer on the topic card: it is not in the chat's record until then.
    fn mark_taken(&mut self) {
        if self.untaken.is_empty()
            || self
                .chat
                .as_ref()
                .and_then(|c| c.topics.as_ref())
                .is_some_and(|t| t.waiting())
        {
            return;
        }
        pause_before_taken();
        if let Err(e) = self.cx.paths.take(&self.untaken) {
            eprintln!("{e:#}");
        }
        self.untaken.clear();
    }

    /// The chat's mode, for every viewer.
    fn mode_event(&self) {
        self.cx.emit(&Event::Mode {
            mode: self.mode.mode.word().to_string(),
        });
    }

    fn say(&self, key: &str, vars: &[(&str, &str)]) {
        self.note(prism_core::templates::message(Some(&self.ws), key, vars));
    }

    /// Switch the chat to the mode `word` (an argument after `plan` says what kind of plan the
    /// next one is). The chip shows the mode, but not the kind of plan.
    fn set_mode(&mut self, word: &str) {
        match modes::switch(&self.ws, &self.mode_key, &mut self.mode, word) {
            Ok(note) => {
                self.mode_event();
                if word.contains(char::is_whitespace) {
                    self.say(note, &[]);
                }
            }
            Err(key) => self.say(key, &[]),
        }
    }

    /// "Undo this turn" for the Code turn of checkpoint `id` (`None`: the last one).
    fn undo(&mut self, id: Option<&str>) {
        if self.busy() {
            return self.say("undo_wait", &[]);
        }
        let (text, undone) = modes::undo_turn(&self.ws, &self.mode_key, id);
        if let Some((id, files)) = undone {
            self.record_undo(&id, &files);
            self.cx.emit(&Event::Undone { id, files });
        }
        self.note(text);
    }

    /// The model is told with the next message that the person undid a turn's changes, and the
    /// topic file says so after that turn: neither should go on as if the edit were there.
    fn record_undo(&mut self, id: &str, files: &[String]) {
        let list = undone_list(&self.ws, files);
        let told = self.words("undo_told", &[("files", &list)]);
        let record = self.words("undo_record", &[("files", &list)]);
        if let Some(c) = self.chat.as_mut() {
            c.forced.push(told);
        }
        if let Ok(cfg) = prism_core::config::Config::load(&self.ws) {
            let editor = prism_core::topic_edit::Editor::new(&self.ws, &cfg.topics);
            if let Err(e) = editor.mark_undone(&self.mode_key, id, &record) {
                eprintln!("{e:#}");
            }
        }
    }

    /// The current topic's conversation so far, as the events a viewer shows.
    fn replay(&self, t: &prism_core::topics::Topics) {
        use prism_core::topic_edit::Block;
        let topic = t.index.current.clone();
        let mut n = 0;
        for b in t.blocks() {
            match b {
                Block::Turn { user, answer, meta } => {
                    if !user.trim().is_empty() {
                        // The lines that named attached files show as the files again.
                        let (files, text) = modes::split_attachments(Some(&self.ws), &user);
                        let text = modes::split_device(&text);
                        self.cx.emit(&Event::User {
                            text,
                            cid: None,
                            files,
                        });
                    }
                    self.cx.emit(&Event::Turn {
                        cid: None,
                        topic: topic.clone(),
                        n,
                    });
                    n += 1;
                    // What the turn did, as its one-line row (with Undo while it can be undone).
                    if let Some(m) = prism_core::topic_edit::TurnMeta::parse(&meta) {
                        let chat = t.index.chat.clone();
                        let checkpoint = m
                            .checkpoint
                            .filter(|c| prism_core::checkpoint::can_undo(&self.ws.root, &chat, c));
                        if !m.tools.is_empty() || checkpoint.is_some() {
                            self.cx.emit(&Event::Activity {
                                tools: m.tools,
                                checkpoint,
                            });
                        }
                    }
                    if !answer.trim().is_empty() {
                        self.cx.emit(&Event::Text { text: answer });
                    }
                }
                Block::Note(n) => {
                    self.cx.emit(&Event::Note { text: n });
                }
            }
        }
    }

    /// The topic selector, for every viewer.
    fn topics_event(&self) {
        let Some(t) = self.chat.as_ref().and_then(|c| c.topics.as_ref()) else {
            return;
        };
        let name = t.index.name();
        self.cx.emit(&Event::Topics {
            chat: t.index.chat.clone(),
            name: if name == t.index.chat {
                String::new()
            } else {
                name
            },
            current: t.index.current().label.clone(),
            choices: t
                .selector()
                .into_iter()
                .map(|(key, label, _, on)| prism_core::stream::TopicChoice { key, label, on })
                .collect(),
            card: t.card().map(Box::new),
            offer: t.offer_choices(),
            count: Some(t.index.current().messages.len()),
        });
    }

    fn note(&self, text: impl Into<String>) {
        self.cx.emit(&Event::Note { text: text.into() });
    }

    fn busy(&self) -> bool {
        self.live
            .lock()
            .unwrap()
            .control
            .as_ref()
            .is_some_and(|c| c.is_busy())
    }

    fn handle(&mut self, text: &str, cid: Option<String>, opts: SendOpts, choice: Option<String>) {
        self.cid = cid;
        // A new message while a question waits: the held message goes on as it is.
        if let Some(id) = self.pending.as_ref().map(|p| p.id.clone()) {
            self.choose(&id, "keep");
        }
        if let Some((id, _)) = self.size_asked.clone() {
            self.choose(&id, "stop");
        }
        // ... so is the question about a model that could not be reached.
        if let Some((id, _, _)) = self.probe_asked.take() {
            self.cx.emit(&Event::Answered {
                id,
                key: "stop".into(),
            });
        }
        // ... and a fallback question is closed: the new message goes to the chat's model.
        if let Some(id) = self.fallback.as_ref().map(|f| f.id.clone()) {
            self.choose(&id, "stop");
        }
        self.unavailable_keys.clear();
        {
            let mut l = self.live.lock().unwrap();
            if let Some(cmd) = choice {
                set_model(&mut l, &self.cx, &cmd);
            }
            for m in &opts.mcp {
                if !l.enabled.contains(m) {
                    l.enabled.push(m.clone());
                }
            }
        }
        // Attached files: a line each that names the file's path, before the text (or a line
        // that says there is no text).
        let files: &[String] = if text.trim_start().starts_with('/') {
            &[]
        } else {
            &opts.files
        };
        let text = modes::with_attachments(Some(&self.ws), files, text);
        // Where the person is looking (the web app): a short block after the message.
        let text = if text.trim_start().starts_with('/') {
            text
        } else {
            modes::with_device(Some(&self.ws), opts.device.as_ref(), &text)
        };
        let text = text.as_str();
        let mut lines: Vec<String> = Vec::new();
        if self.chat.is_none() || opts.routed() {
            let kind = if opts.web {
                Kind::Research
            } else {
                opts.profile.unwrap_or(Kind::Ask)
            };
            return self.turn(text, kind);
        }
        // `@` references: a line each that says where the topic can be read, before the text.
        if let Some(c) = self
            .chat
            .as_mut()
            .filter(|_| !text.trim_start().starts_with('/'))
        {
            for r in &opts.refs {
                if let Some((line, restart)) = c.topics.as_mut().and_then(|t| t.reference(r)) {
                    lines.push(line);
                    if restart {
                        self.live.lock().unwrap().stale = true;
                    }
                }
            }
        }
        if lines.is_empty() {
            self.chat_line(text);
        } else {
            lines.push(text.to_string());
            self.chat_line(&lines.join("\n"));
        }
        self.topics_event();
        self.idle_if_quiet();
    }

    /// A typed line of a chat, the way the chat windows take it: a renamed command says its new
    /// name, `/help` lists the commands, `/web` asks with a search, topics take their commands and
    /// answers, the other slash commands run here, and a message goes to its topic.
    fn chat_line(&mut self, text: &str) {
        let r = prism_core::slash::resolve(Some(&self.ws), text.trim());
        if let Some(h) = r.hint {
            self.note(h);
        }
        let line = r.line.trim().to_string();
        let name = line.split_whitespace().next().unwrap_or("");
        match name {
            "/help" => {
                return self.note(prism_core::slash::help_lines(Some(&self.ws)).join("\n"));
            }
            "/run:start" | "/run:answer" => {
                return self.note("Runs start and wait for you on the Runs screen.");
            }
            // The Board as a compact column list (the web app also opens its Board screen).
            "/board" => {
                let b = prism_core::board::board(&self.ws, &|_| false);
                return self.note(prism_core::board::text(&self.ws, &b));
            }
            "/open" => {
                return self.note("Pages open in the app: the web app shows them over the window, the desktop and terminal apps in your browser.");
            }
            n if n.starts_with("/test:") => {
                return self
                    .note("Put it in front of a run: /run:start /test:none tidy the readme");
            }
            _ => {}
        }
        if let Some((mode, arg)) = modes::mode_command(&line) {
            let word = format!("{} {arg}", mode.word());
            return self.set_mode(word.trim());
        }
        if let Some(turn) = modes::undo_command(&line) {
            return self.undo(turn);
        }
        let last = self
            .chat
            .as_ref()
            .and_then(|c| c.topics.as_ref())
            .and_then(|t| t.last_turn());
        if let Some(action) = prism_core::chatops::parse(&line, last) {
            return match action {
                Ok(a) => self.action(a),
                Err(key) => {
                    let n = line.split_whitespace().nth(1).unwrap_or("").to_string();
                    self.say(key, &[("n", &n)])
                }
            };
        }
        if let Some(q) = modes::web_question(&line) {
            if q.is_empty() {
                self.note("Type your question after /web.");
            } else {
                self.message(q, true);
            }
            return;
        }
        if self.topics_line(&line) {
            return;
        }
        let is_command = line.strip_prefix('/').is_some_and(|rest| {
            let word = rest.split_whitespace().next().unwrap_or("");
            !word.is_empty() && !word.contains('/')
        });
        if is_command {
            return self.slash(&line[1..]);
        }
        // On Auto one router call rates the message, and its `changed` answers for the topic
        // judge, so the topics ask no second call.
        self.rated = None;
        if let Some(r) = self.rate(&line) {
            if let Some(t) = self.chat.as_mut().and_then(|c| c.topics.as_mut()) {
                t.preset_judge(Some(r.traits.changed()));
            }
            self.rated = Some((line.clone(), r));
        }
        let reply = self
            .chat
            .as_mut()
            .and_then(|c| c.topics.as_mut())
            .map(|t| t.message(&line, prism_core::topics::now()));
        match reply {
            Some(r) => self.topics_apply(r),
            None => self.message(&line, false),
        }
    }

    /// A line for topics: the answer to an offer, or one of its commands. False when it is neither.
    fn topics_line(&mut self, line: &str) -> bool {
        use prism_core::topics::is_edit_command;
        let busy = self.busy();
        let Some(t) = self.chat.as_mut().and_then(|c| c.topics.as_mut()) else {
            return false;
        };
        if is_edit_command(line) && busy {
            self.note("Wait until the answer is finished, then try again.");
            return true;
        }
        let waiting = t.waiting();
        let reply = if waiting {
            t.answer(line)
        } else if line.starts_with('/') {
            t.command(line)
        } else {
            None
        };
        let Some(r) = reply else {
            return false;
        };
        // Typed instead of a button: the card is answered.
        if let Some(id) = self.offer_asked.take().filter(|_| waiting) {
            let key = if line.trim().is_empty() {
                OFFER_ENTER
            } else {
                line.trim()
            };
            self.cx.emit(&Event::Answered {
                id,
                key: key.to_string(),
            });
        }
        let edited = is_edit_command(line);
        self.topics_apply(r);
        if edited {
            self.after_edit();
        }
        true
    }

    /// After a topic edit on disk: read the index again; a deleted chat becomes a new one, and the
    /// session follows the topic when it is another one now.
    fn after_edit(&mut self) {
        let Some(c) = self.chat.as_mut() else { return };
        let Some(t) = c.topics.as_mut() else { return };
        let before = t.index.current().session.clone();
        if !t.reload() {
            c.topics = None;
            self.switch(None);
            if let Err(e) = self.open_chat("new", None, false) {
                self.say_error(&format!("{e:#}"));
                self.cx.session_ended();
            }
            return;
        }
        let now_on = t.index.current().session.clone();
        if before != now_on {
            self.switch(Some(now_on).filter(|s| !s.is_empty()));
        }
    }

    /// Close the live session; the next message starts one that resumes `session` (or a fresh one).
    fn switch(&self, session: Option<String>) {
        let mut l = self.live.lock().unwrap();
        l.gen += 1;
        if let Some(c) = l.control.take() {
            c.close();
        }
        l.profile = None;
        l.ctx_tokens = 0;
        l.context.clear();
        l.succeeded = session.is_some();
        l.sid = session.unwrap_or_default();
    }

    /// Do what topics asked for: its lines as notes, the switch of thread, a restart that takes
    /// new readable folders, text for the next message, and the message itself.
    fn topics_apply(&mut self, reply: prism_core::topics::Reply) {
        use prism_core::topics::Switch;
        if !reply.say.is_empty() {
            self.note(reply.say.join("\n"));
        }
        if let Some(ask) = &reply.ask {
            self.offer_card(ask, reply.question.as_deref());
        }
        if let Some(sw) = &reply.switch {
            self.switch(match sw {
                Switch::Resume(s) => Some(s.clone()),
                Switch::Fresh => None,
            });
        }
        if reply.restart {
            self.live.lock().unwrap().stale = true;
        }
        if reply.topic.is_some() {
            self.topics_event();
        }
        if let Some(text) = reply.attach {
            if let Some(c) = self.chat.as_mut() {
                c.forced.push(text);
            }
        }
        if let Some(text) = reply.send {
            self.placed(self.cid.clone());
            self.message(&text, false);
        }
        if let Some(again) = reply.again {
            self.chat_line(&again);
        }
    }

    /// The topic offer as a card with a button for each answer (what Enter, n and p do in a
    /// line-mode chat); a note when it has no choices.
    fn offer_card(&mut self, ask: &str, question: Option<&str>) {
        let choices = self
            .chat
            .as_ref()
            .and_then(|c| c.topics.as_ref())
            .and_then(|t| t.offer_choices())
            .filter(|c| !c.is_empty());
        let Some(choices) = choices else {
            return self.note(ask.to_string());
        };
        let choices: Vec<(&str, String)> = choices
            .iter()
            .map(|(k, label)| {
                (
                    if k.is_empty() {
                        OFFER_ENTER
                    } else {
                        k.as_str()
                    },
                    label.clone(),
                )
            })
            .collect();
        let text = question.unwrap_or(ask).to_string();
        let id = self.ask_card("topic", text, &choices, None);
        self.offer_asked = Some(id);
    }

    /// The topic offer's card was answered (`key` as the card has it).
    fn offer_answer(&mut self, key: &str) {
        let Some(id) = self.offer_asked.take() else {
            return;
        };
        self.cx.emit(&Event::Answered {
            id,
            key: key.to_string(),
        });
        let line = if key == OFFER_ENTER { "" } else { key };
        let reply = self
            .chat
            .as_mut()
            .and_then(|c| c.topics.as_mut())
            .filter(|t| t.waiting())
            .and_then(|t| t.answer(line));
        if let Some(r) = reply {
            self.topics_apply(r);
        }
    }

    /// The slash commands a chat runs itself (the topic ones are taken by topics before).
    fn slash(&mut self, cmd: &str) {
        let (name, arg) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
        let arg = arg.trim();
        match name {
            "interrupt" => self.run(Work::Interrupt),
            "model" if arg.is_empty() => {
                let model = self
                    .cx
                    .state
                    .lock()
                    .map(|s| s.model.clone())
                    .unwrap_or_default();
                let words = if model.is_empty() || model == "auto" {
                    "Auto".to_string()
                } else {
                    prism_core::words::model_name(&model)
                };
                self.note(format!("Model: {words}"));
            }
            "model" if arg == "auto" => {
                self.live.lock().unwrap().model_override = None;
                touch(&self.cx.state, |s| s.pin = Some(String::new()));
                self.cx.persist();
                self.note("Back to Auto: Prism picks the model.");
            }
            "remember" => match prism_core::settings::add(&self.ws, "memory", arg) {
                Ok(_) => self.note("Kept as a rule"),
                Err(e) => self.say("rule_failed", &[("why", &format!("{e:#}"))]),
            },
            "reload" => self.reload(arg),
            n if n == "memory"
                || n.starts_with("skill:")
                || n.starts_with("rules:")
                || n.starts_with("design:") =>
            {
                match prism_core::settings::context_item(&self.ws, n) {
                    Ok(wrapped) => {
                        if let Some(c) = self.chat.as_mut() {
                            c.forced.push(wrapped);
                        }
                        self.note(format!(
                            "Claude will also read {} with your next message",
                            context_words(n)
                        ));
                    }
                    Err(_) => self.note("That couldn't be added."),
                }
            }
            _ => self.note(format!("I don't know /{name}. Type / to see the commands.")),
        }
    }

    /// `/reload [items]`: read the settings again against what the chat last saw; a change the
    /// session must restart for restarts it (resuming) at the next message.
    fn reload(&mut self, arg: &str) {
        let names: Vec<String> = arg.split_whitespace().map(String::from).collect();
        let items = match prism_core::settings::parse_items(&names) {
            Ok(i) => i,
            Err(_) => return self.note("Use /reload alone, or name what to read again."),
        };
        let Some(rl) = self.chat.as_mut().and_then(|c| c.reloadable.as_mut()) else {
            return;
        };
        match rl.reload(&items) {
            Ok(rep) if !rep.warnings.is_empty() => {
                self.note("Some settings couldn't be reloaded. The old ones are still in use.")
            }
            Ok(rep) => {
                if rep.restart {
                    self.live.lock().unwrap().stale = true;
                }
                self.note(match rep.changes.len() {
                    0 => "Everything is up to date".to_string(),
                    1 => "Reloaded: 1 thing changed".to_string(),
                    n => format!("Reloaded: {n} things changed"),
                });
            }
            Err(_) => {
                self.note("Some settings couldn't be reloaded. The old ones are still in use.")
            }
        }
    }

    /// One message: `/web` is research, anything else a plain chat turn (a message sent while a
    /// turn runs joins it, on the profile it has). What waits to ride along goes in front.
    fn message(&mut self, text: &str, web: bool) {
        self.message_as(text, web, true)
    }

    /// [`Self::message`]; `route` false runs it on the chosen model without Auto's question (an
    /// Edit, a Resend or a replayed message: choosing it was the consent).
    fn message_as(&mut self, text: &str, web: bool, route: bool) {
        // Changed gate files not answered for: put back before anything else runs.
        if let Some((id, copy)) = self.gates_asked.take() {
            let _ = copy.restore(&self.ws);
            self.cx.emit(&Event::Answered {
                id,
                key: "restore".into(),
            });
            self.say("gates_put_back", &[]);
        }
        if self.mode.mode == modes::Mode::Plan && !web {
            return self.plan_message(text);
        }
        let mut prompt = text.to_string();
        let busy = self.busy();
        if let Some(c) = self.chat.as_mut() {
            // A handoff note rides with the first message of the fresh session.
            if let Some(seed) = c.topics.as_mut().and_then(|t| t.take_seed()) {
                c.forced.push(seed);
            }
            if !c.forced.is_empty() {
                let mut parts = std::mem::take(&mut c.forced);
                parts.push(prompt);
                prompt = parts.join("\n\n");
            }
            if !busy {
                c.turn_asked = prism_core::topics::now();
            }
        }
        let kind = if web {
            Kind::Research
        } else if busy {
            self.live
                .lock()
                .unwrap()
                .profile
                .as_ref()
                .map_or(Kind::Ask, |p| p.kind)
        } else {
            self.mode.mode.kind()
        };
        if route && !busy && self.auto_route(text, &prompt, kind) {
            return;
        }
        self.turn(&prompt, kind);
    }

    /// What Prism knows of the chat now (hard facts for Auto).
    fn facts(&self, cfg: &prism_core::config::Config) -> prism_core::autoroute::Facts {
        let topic = self
            .chat
            .as_ref()
            .and_then(|c| c.topics.as_ref())
            .map(|t| t.index.current().clone());
        let l = self.live.lock().unwrap();
        let tokens = match &topic {
            Some(t) if l.ctx_tokens == 0 => t.tokens,
            _ => l.ctx_tokens,
        };
        let last = if l.last_done > 0 {
            l.last_done
        } else {
            topic.as_ref().map_or(0, |t| t.last_used)
        };
        prism_core::autoroute::Facts {
            model: prism_core::autoroute::current(cfg, l.auto_model.as_deref()),
            tokens,
            cache_age_secs: (last > 0).then(|| prism_core::topics::now().saturating_sub(last)),
            ttl_1h: l.ttl_1h,
            compacted: l.compacted,
            troubled: self.troubled,
        }
    }

    /// On Auto (and not while a turn runs): the router's traits for `text`, `None` off Auto or
    /// without an answer.
    fn rate(&self, text: &str) -> Option<prism_core::autoroute::Rated> {
        use prism_core::autoroute;
        let cfg = prism_core::config::Config::load(&self.ws).ok()?;
        let override_ = self.live.lock().unwrap().model_override.clone();
        if !autoroute::is_auto(&cfg, override_.as_deref()) || self.busy() {
            return None;
        }
        let recent = self
            .chat
            .as_ref()
            .and_then(|c| c.topics.as_ref())
            .map(|t| autoroute::recent(&t.index.current().messages, text))
            .unwrap_or_default();
        autoroute::rate(&self.ws, &cfg, text, &recent, &self.facts(&cfg))
    }

    /// Keep a routing record: in `.prism/runs/routing.jsonl` and as an event of the chat.
    fn record(&self, rec: prism_core::autoroute::Record) -> prism_core::autoroute::Record {
        let rec = rec.append(&self.ws);
        if let Ok(v) = serde_json::to_value(&rec) {
            self.cx.emit(&Event::Routing { record: v });
        }
        rec
    }

    /// On Auto: the router's traits (or the behaviour counters) and Prism's table pick the
    /// model; at a free point a switch with nothing carried happens at once, else the person is
    /// asked first with what staying and switching cost (true: the message waits for the
    /// answer). Every decision is recorded.
    fn auto_route(&mut self, text: &str, prompt: &str, kind: Kind) -> bool {
        use prism_core::autoroute::{self, Decision};
        let Ok(cfg) = prism_core::config::Config::load(&self.ws) else {
            return false;
        };
        let override_ = self.live.lock().unwrap().model_override.clone();
        if !autoroute::is_auto(&cfg, override_.as_deref()) {
            return false;
        }
        let rated = match self.rated.take() {
            // The topics may put lines in front of the message; the words are the same.
            Some((t, r)) if text.contains(t.as_str()) => Some(r),
            _ => self.rate(text),
        };
        let facts = self.facts(&cfg);
        let escalate = cfg.escalate.chat_after > 0 && self.troubled >= cfg.escalate.chat_after;
        if rated.is_none() && !escalate {
            return false;
        }
        let traits = rated.as_ref().map(|r| r.traits.clone()).unwrap_or_default();
        let d = autoroute::decide(
            Some(&self.ws),
            &cfg,
            &facts,
            &traits,
            escalate,
            autoroute::spent_above_pick_checked(),
        );
        self.live.lock().unwrap().compacted = false;
        let (chat, topic) = self
            .chat
            .as_ref()
            .and_then(|c| c.topics.as_ref())
            .map(|t| (t.index.chat.clone(), t.index.current().label.clone()))
            .unwrap_or_default();
        let mut rec = autoroute::Record::of(&cfg, &chat, &topic, &facts, rated.as_ref(), &d);
        match d.decision {
            Decision::Stay => {
                self.record(rec);
                false
            }
            Decision::Switch(to) => {
                self.record(rec);
                self.live.lock().unwrap().auto_model = Some(to);
                false
            }
            Decision::Ask(offer) => {
                self.asked += 1;
                let id = format!("switch-{}", self.asked);
                rec.id = id.clone();
                let rec = self.record(rec);
                self.route_asked = Some((rec, prism_core::topics::now()));
                self.cx.emit(&Event::Ask {
                    id: id.clone(),
                    text: offer.text.clone(),
                    choices: vec![
                        prism_core::stream::TopicChoice {
                            key: "switch".into(),
                            label: offer.switch.clone(),
                            on: false,
                        },
                        prism_core::stream::TopicChoice {
                            key: "keep".into(),
                            label: offer.keep.clone(),
                            on: true,
                        },
                    ],
                    option: None,
                });
                self.pending = Some(Pending {
                    id,
                    offer,
                    prompt: prompt.to_string(),
                    kind,
                });
                self.cx.set_status(Status::Idle);
                true
            }
        }
    }

    /// The rule card an older holder left open (handed over with the session): its answer is
    /// taken here, and later cards are numbered past it so no id is reused.
    fn carry_rule_card(&mut self, open: Option<(String, String)>) {
        let Some((id, rule)) = open.filter(|(id, rule)| !id.is_empty() && !rule.is_empty()) else {
            return;
        };
        if let Some(n) = id.rsplit('-').next().and_then(|n| n.parse::<u64>().ok()) {
            self.asked = self.asked.max(n);
        }
        self.rule_asked = Some((id, rule));
    }

    /// A rule the agent proposed (`SIGNAL: rule <text>` ends its reply) becomes a one-tap card;
    /// nothing is kept until the person says so.
    fn rule_card(&mut self, reply: &str) {
        let Some(rule) = prism_core::memory::proposed(reply) else {
            return;
        };
        let choices = [
            ("keep", self.words("rule_keep", &[])),
            ("no", self.words("rule_no", &[])),
        ];
        let text = self.words("rule_card", &[("rule", &rule)]);
        let id = self.ask_card("rule", text, &choices, None);
        self.rule_asked = Some((id, rule));
    }

    /// The answer to the question `id`: `switch` moves the chat to the offered model, anything
    /// else keeps it; the held message goes on either way.
    fn choose(&mut self, id: &str, key: &str) {
        if id.starts_with("sandbox-") {
            if let Some(control) = &self.live.lock().unwrap().control {
                control.answer_sandbox(id, key == "bare-once");
            }
            return;
        }
        if self.size_asked.as_ref().is_some_and(|(q, _)| q == id) {
            let Some((id, rule)) = self.size_asked.take() else {
                return;
            };
            let resume = key == "continue" && self.limits.extend(&rule);
            self.cx.emit(&Event::Answered {
                id,
                key: if resume { "continue" } else { "stop" }.into(),
            });
            if !resume {
                self.reset_limits();
                return;
            }
            let (request, kind) = self
                .last_turn
                .clone()
                .unwrap_or_else(|| (String::new(), Kind::Ask));
            // Not a bare "Continue.": the request goes again, with what to do about it (a turn
            // continued already carries the words once).
            let lead = self.words("guard_request", &[("request", "")]);
            let request = request
                .strip_prefix(lead.trim_end())
                .map_or(request.as_str(), str::trim_start)
                .to_string();
            let text = if request.trim().is_empty() {
                self.words("guard_resume", &[])
            } else {
                self.words("guard_request", &[("request", &request)])
            };
            if let Some(t) = self.chat.as_mut().and_then(|c| c.topics.as_mut()) {
                t.message_here(&text);
            }
            self.cx.set_status(Status::Working);
            return self.turn(&text, kind);
        }
        if self.gates_asked.as_ref().is_some_and(|(g, _)| g == id) {
            let Some((id, copy)) = self.gates_asked.take() else {
                return;
            };
            let keep = key == "keep";
            if !keep {
                if let Err(e) = copy.restore(&self.ws) {
                    self.say("undo_failed", &[("why", &format!("{e:#}"))]);
                }
            }
            self.cx.emit(&Event::Answered {
                id,
                key: if keep { "keep" } else { "restore" }.into(),
            });
            return self.say(if keep { "gates_kept" } else { "gates_put_back" }, &[]);
        }
        if self.rule_asked.as_ref().is_some_and(|(r, _)| r == id) {
            let Some((id, rule)) = self.rule_asked.take() else {
                return;
            };
            self.cx.emit(&Event::Answered {
                id,
                key: key.to_string(),
            });
            if key != "keep" {
                return self.say("rule_not_kept", &[]);
            }
            return match prism_core::memory::add(&self.ws, &rule) {
                Ok(()) => self.say("rule_kept", &[("rule", &rule)]),
                Err(e) => self.say("rule_failed", &[("why", &format!("{e:#}"))]),
            };
        }
        if self.fallback.as_ref().is_some_and(|f| f.id == id) {
            return self.fallback_answer(key);
        }
        if self.offer_asked.as_deref() == Some(id) {
            return self.offer_answer(key);
        }
        if self.rewind_asked.as_ref().is_some_and(|(r, _, _)| r == id) {
            let Some((id, n, text)) = self.rewind_asked.take() else {
                return;
            };
            self.cx.emit(&Event::Answered {
                id,
                key: key.to_string(),
            });
            return match prism_core::chatops::Later::from_key(key) {
                Some(later) => self.rewind_run(n, &text, later),
                None => self.say("rewind_cancelled", &[]),
            };
        }
        if self.replay_asked.as_deref() == Some(id) {
            self.replay_asked = None;
            self.cx.emit(&Event::Answered {
                id: id.to_string(),
                key: key.to_string(),
            });
            if key == "go" {
                return self.replay_next();
            }
            return self.stop_replay();
        }
        if self.handoff_asked.as_deref() == Some(id) {
            self.handoff_asked = None;
            self.cx.emit(&Event::Answered {
                id: id.to_string(),
                key: key.to_string(),
            });
            return match key {
                "compact" => self.compact(),
                "here" => self.start_note("here"),
                "new" => self.start_note("new"),
                _ => {}
            };
        }
        if self.probe_asked.as_ref().is_some_and(|(p, _, _)| p == id) {
            let Some((id, text, kind)) = self.probe_asked.take() else {
                return;
            };
            let again = key == "retry";
            self.cx.emit(&Event::Answered {
                id,
                key: if again { "retry" } else { "stop" }.into(),
            });
            if !again {
                let model = prism_core::words::model_name(&self.chat_model());
                return self.say("probe_stopped", &[("model", &model)]);
            }
            self.cx.set_status(Status::Working);
            return self.turn(&text, kind);
        }
        if self.pending.as_ref().is_none_or(|p| p.id != id) {
            return;
        }
        let Some(p) = self.pending.take() else { return };
        let switch = key == "switch";
        self.cx.emit(&Event::Answered {
            id: p.id.clone(),
            key: if switch { "switch" } else { "keep" }.into(),
        });
        if !switch || !p.offer.quote.handoff {
            self.note(prism_core::autoroute::answered(
                Some(&self.ws),
                &p.offer,
                switch,
            ));
        }
        if let Some((rec, at)) = self.route_asked.take() {
            let a = prism_core::autoroute::Answer {
                ts: prism_core::topics::now(),
                id: rec.id,
                answer: if switch { "switch" } else { "keep" }.into(),
                answer_secs: prism_core::topics::now().saturating_sub(at),
            };
            a.append(&self.ws);
            if let Ok(v) = serde_json::to_value(&a) {
                self.cx.emit(&Event::Routing { record: v });
            }
        }
        if !switch {
            // Kept: the counters start again, so the offer is not made on the next message.
            self.troubled = 0;
        } else if p.offer.quote.handoff {
            // Too much to reload: the chat's model writes a handoff note and the bigger model
            // starts fresh from it; the message waits for the note.
            self.after_note = Some(p);
            return self.start_note("here");
        } else {
            self.troubled = 0;
            self.live.lock().unwrap().auto_model = Some(p.offer.to.clone());
        }
        self.cx.set_status(Status::Working);
        self.turn(&p.prompt, p.kind);
    }

    /// Run `text` as a turn of `kind`, and say so.
    fn turn(&mut self, text: &str, kind: Kind) {
        let setup = match Setup::load(&self.ws) {
            Ok(s) => s,
            Err(e) => return self.say_error(&format!("{e:#}")),
        };
        self.cx.emit(&Event::Routed {
            route: kind.word().to_string(),
        });
        if kind == Kind::Code && self.code_turn.is_none() {
            self.begin_code_turn();
        }
        self.deliver(&setup, text, kind);
        self.save_profile();
    }

    /// Before a Code turn: a checkpoint of the project (when it uses git) and a copy of the gate
    /// files.
    fn begin_code_turn(&mut self) {
        let (turn, note) =
            prism_core::checkpoint::CodeTurn::begin(&self.ws, &self.mode_key, &mut self.mode);
        if let Some(n) = note {
            self.note(n);
        }
        self.code_turn = Some(turn);
    }

    /// After a Code turn: the files it changed (with Undo), and a question when it changed a
    /// gate file. Returns the checkpoint when the turn changed files.
    fn end_code_turn(&mut self) -> Option<String> {
        let end = self.code_turn.take()?.end(&self.ws, &self.mode_key);
        let kept = end.undoable();
        if let Some((id, files)) = &end.checkpoint {
            self.cx.emit(&Event::Checkpoint {
                id: id.clone(),
                files: files.clone(),
            });
        }
        // A Code turn that left every file as it was says so (git's account, not the reply's).
        if let Some(warning) = end.warning {
            self.note(warning);
        } else if end.checkpoint.as_ref().is_some_and(|(_, f)| f.is_empty()) {
            self.say("code_turn_nothing", &[]);
        }
        if !end.gates_changed.is_empty() {
            self.asked += 1;
            let id = format!("gates-{}", self.asked);
            let text = prism_core::templates::message(
                None,
                "gates_changed_chat",
                &[("files", &end.gates_changed.join(", "))],
            );
            let label = |k: &str| prism_core::templates::message(None, k, &[]);
            self.cx.emit(&Event::Ask {
                id: id.clone(),
                text,
                choices: vec![
                    prism_core::stream::TopicChoice {
                        key: "restore".into(),
                        label: label("gates_restore"),
                        on: true,
                    },
                    prism_core::stream::TopicChoice {
                        key: "keep".into(),
                        label: label("gates_keep"),
                        on: false,
                    },
                ],
                option: None,
            });
            self.gates_asked = Some((id, end.gates));
        }
        kept
    }

    /// A message of a chat in Plan mode: the interview of "Plan it with me", on the chat's plan.
    fn plan_message(&mut self, text: &str) {
        if let Some(c) = self.chat.as_mut() {
            c.turn_asked = prism_core::topics::now();
        }
        self.cx.set_status(Status::Working);
        self.cx.emit(&Event::Routed {
            route: "plan".into(),
        });
        let kind = self.mode.plan_kind(&self.ws);
        let model = {
            let l = self.live.lock().unwrap();
            l.model_override.clone()
        };
        let cx = self.cx.clone();
        let reply = prism_core::plan::chat_message(
            &self.ws,
            self.mode.plan.as_deref(),
            kind,
            text,
            model.as_deref(),
            &mut |piece| {
                cx.emit(&Event::TextDelta {
                    text: piece.to_string(),
                });
            },
        );
        match reply {
            Ok(r) => {
                self.mode.planned(&self.ws, &self.mode_key, &r);
                self.cx.emit(&Event::Text {
                    text: r.text.clone(),
                });
                if let Some(e) = &r.error {
                    self.note(e.clone());
                }
                if let Some(c) = self.chat.as_mut() {
                    let asked = std::mem::take(&mut c.turn_asked);
                    if let Some(t) = c.topics.as_mut() {
                        let at = prism_core::topics::now();
                        let meta = prism_core::topic_edit::TurnMeta {
                            asked: if asked > 0 { asked } else { at },
                            at,
                            cost_usd: r.cost,
                            ..Default::default()
                        };
                        let tokens = t.index.current().tokens;
                        t.turn_done_with("", tokens, &[], &r.text, &meta);
                    }
                }
                self.cx.emit(&Event::Done(prism_core::stream::Done {
                    cost_usd: r.cost,
                    ..Default::default()
                }));
            }
            Err(e) => self.say_error(&format!("{e:#}")),
        }
        self.topics_event();
        self.idle_if_quiet();
    }

    /// An event of the live session: what a chat's topics keep of the turn, recorded when it ends.
    /// After a turn: Auto's counters, the spend on models above the picker, and the one retry
    /// with thinking off of a pi turn that ran out of room. True: the turn is tried again.
    fn after_turn(&mut self, d: &prism_core::stream::Done) -> bool {
        self.idle_done = false;
        let troubled = d.is_error || self.turn_errors > 0;
        self.turn_errors = 0;
        if !d.is_error {
            self.rule_card(&d.result);
        }
        self.troubled = if troubled { self.troubled + 1 } else { 0 };
        let Ok(cfg) = prism_core::config::Config::load(&self.ws) else {
            return false;
        };
        let model = self.chat_model();
        if prism_core::autoroute::above_pick(&cfg, &model) {
            prism_core::autoroute::spend_above_pick(&model, d.cost_usd);
        }
        if let Some(effort) = self.room_retry.take() {
            // The retry is over: the chat's own effort again.
            self.live.lock().unwrap().effort_override = effort;
            return false;
        }
        if self.live.lock().unwrap().stopping {
            return false;
        }
        // pi says the model stopped at its length limit (`stopReason` = length) with no answer:
        // the thinking used all the room. Once more with thinking off, said in plain words.
        if self.chat_on_pi() && d.stop_reason == "length" && d.result.trim().is_empty() {
            let Some((text, kind)) = self.last_turn.clone() else {
                return false;
            };
            let name = prism_core::words::model_name(&model);
            self.say("room_retry", &[("model", &name)]);
            let before = {
                let mut l = self.live.lock().unwrap();
                l.effort_override.replace("off".into())
            };
            self.room_retry = Some(before);
            if let Some(c) = self.chat.as_mut() {
                c.turn_text.clear();
                c.turn_tools.clear();
                c.turn_msg.clear();
                c.turn_tokens = None;
            }
            self.cx.set_status(Status::Working);
            self.turn(&text, kind);
            return true;
        }
        false
    }

    /// While nothing happens: a conversation idle `[chat] idle_compact_minutes` (inside its
    /// cache window, so the summary reads cached tokens) is compacted in the background, so the
    /// next message does not read the whole history again.
    fn idle_tick(&mut self) {
        if self.idle_done
            || self.chat.is_none()
            || self.busy()
            || self.pending.is_some()
            || self.note.is_some()
            || self.handoff_asked.is_some()
        {
            return;
        }
        let Ok(cfg) = prism_core::config::Config::load(&self.ws) else {
            return;
        };
        let (last, tokens, live, ttl_1h) = {
            let l = self.live.lock().unwrap();
            (l.last_done, l.ctx_tokens, l.control.is_some(), l.ttl_1h)
        };
        if !live
            || !prism_core::compaction::idle_due(
                &cfg,
                prism_core::topics::now(),
                last,
                tokens,
                ttl_1h,
            )
        {
            return;
        }
        self.idle_done = true;
        self.say("idle_compacted", &[]);
        self.compact();
    }

    fn reset_limits(&mut self) {
        self.limits = Default::default();
        self.live.lock().unwrap().stale = true;
    }

    fn size_card(&mut self, rule: String, message: String) {
        let sid = {
            let mut l = self.live.lock().unwrap();
            l.stale = true;
            l.succeeded = !l.sid.is_empty();
            l.sid.clone()
        };
        // Keep what was done before the stop without broadcasting a successful result.
        self.save_turn(&prism_core::stream::Done {
            session_id: sid,
            is_error: true,
            ..Default::default()
        });
        if !self.replay.is_empty() {
            self.pause_replay();
        }
        let mut choices = Vec::new();
        if self.limits.can_extend(&rule) {
            choices.push(("continue", self.words("guard_continue", &[])));
        }
        choices.push(("stop", self.words("probe_stop", &[])));
        let id = self.ask_card("guard", message, &choices, None);
        self.size_asked = Some((id, rule));
    }

    fn seen(&mut self, e: Event) {
        if let Some(turn) = &mut self.code_turn {
            turn.observe(&e);
        }
        match &e {
            Event::ToolResult { is_error: true, .. } => self.turn_errors += 1,
            Event::Done(d) if self.after_turn(d) => return,
            _ => {}
        }
        let Some(c) = self.chat.as_mut() else { return };
        match e {
            Event::GuardTripped { rule, message } if prism_core::guard::size_limit(&rule) => {
                self.size_card(rule, message);
            }
            Event::ToolResult { .. } => {}
            Event::Text { text } => {
                c.turn_partial.clear();
                c.turn_text.push_str(&text);
                c.turn_text.push('\n');
            }
            Event::TextDelta { text } => c.turn_partial.push_str(&text),
            Event::ToolUse { name, input, .. } => {
                for k in ["file_path", "path"] {
                    if let Some(p) = input.get(k).and_then(|v| v.as_str()) {
                        c.turn_files.push(p.to_string());
                    }
                }
                if let Some(p) = prism_core::topics::changed_path(&name, &input) {
                    c.turn_changed.push(p);
                }
                c.turn_tools.push((name.clone(), tool_line(&name, &input)));
            }
            Event::Usage(u) => {
                c.turn_tokens = Some(u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens)
            }
            Event::MessageId { id } => c.turn_msg = id,
            Event::Compacted { .. } => {
                // Compacted: the handoff may be suggested again when the context climbs back.
                if let Some(t) = c.topics.as_mut() {
                    t.set_handoff_offered(false);
                }
            }
            Event::Error { .. } if !self.replay.is_empty() => self.pause_replay(),
            Event::Interrupted { .. } => {
                // A result that beat Stop already closed the turn.
                if c.turn_asked == 0 && self.code_turn.is_none() {
                    return;
                }
                self.stop_replay();
                self.turn_errors = 0;
                // What the person saw of the answer stays, even without its whole message.
                if let Some(c) = self.chat.as_mut() {
                    let partial = std::mem::take(&mut c.turn_partial);
                    if !partial.trim().is_empty() {
                        c.turn_text.push_str(&partial);
                        c.turn_text.push('\n');
                    }
                }
                let session_id = self.live.lock().unwrap().sid.clone();
                self.save_turn(&prism_core::stream::Done {
                    session_id,
                    stop_reason: prism_core::stream::STOPPED.into(),
                    ..Default::default()
                });
            }
            Event::Done(d) => {
                self.save_turn(&d);
                if self.live.lock().unwrap().stopping {
                    return;
                }
                if !self.replay.is_empty() {
                    if d.is_error || self.gates_asked.is_some() {
                        self.pause_replay();
                    } else {
                        self.replay_next();
                    }
                } else {
                    self.suggest_handoff();
                }
            }
            _ => {}
        }
    }

    fn save_turn(&mut self, d: &prism_core::stream::Done) {
        let checkpoint = self.end_code_turn();
        let Some(c) = self.chat.as_mut() else { return };
        let msg = std::mem::take(&mut c.turn_msg);
        let mut text = std::mem::take(&mut c.turn_text);
        c.turn_partial.clear();
        // A stopped turn says so where the next model and a replay read it.
        if d.stop_reason == prism_core::stream::STOPPED {
            let mark = prism_core::templates::message(Some(&self.ws), "turn_stopped", &[]);
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&mark);
        }
        let files = std::mem::take(&mut c.turn_files);
        let changed = std::mem::take(&mut c.turn_changed);
        let tools = std::mem::take(&mut c.turn_tools);
        let asked = std::mem::take(&mut c.turn_asked);
        let tokens = c.turn_tokens.take();
        // A turn that failed before the model answered leaves the topic's session (and backend)
        // as they were: the chat goes on with the session that answered.
        let unanswered = d.is_error && text.trim().is_empty() && tools.is_empty();
        let session = if unanswered {
            String::new()
        } else {
            d.session_id.clone()
        };
        if let Some(t) = c.topics.as_mut() {
            let u = &d.usage;
            let ctx =
                tokens.unwrap_or(u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens);
            let at = prism_core::topics::now();
            let meta = prism_core::topic_edit::TurnMeta {
                asked: if asked > 0 { asked } else { at },
                at,
                cost_usd: d.cost_usd,
                input_tokens: u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens,
                uncached_input_tokens: u.input_tokens,
                output_tokens: d.usage.output_tokens,
                tools,
                checkpoint,
                session: session.clone(),
                backend: if unanswered {
                    String::new()
                } else {
                    self.live.lock().unwrap().backend.clone()
                },
                msg,
            };
            t.turn_done_with(&session, ctx, &files, &text, &meta);
            t.record_turn(&session, &meta.backend, &changed);
            self.topics_event();
        }
    }

    /// The harness of the running turn cannot serve it. With a fallback list the person is asked
    /// whether to go on with the next entry (naming its real model); without one nothing changes.
    fn unavailable(&mut self, u: prism_core::fallback::Unavailable) {
        use prism_core::fallback;
        if std::mem::replace(&mut self.turn_unavailable, true) || self.fallback.is_some() {
            return;
        }
        let Some((text, kind)) = self.last_turn.clone() else {
            return;
        };
        let Ok(setup) = Setup::load(&self.ws) else {
            return;
        };
        let current = {
            let backend = self.live.lock().unwrap().backend.clone();
            fallback::key_of(&setup.config, &backend)
        };
        self.unavailable_keys.push(current.clone());
        let from = fallback::display_name(&setup.config, &current);
        let Some(to) = fallback::next(&setup, &current, &self.unavailable_keys) else {
            if !setup.config.fallback.order.is_empty() {
                let why = fallback::why_words(Some(&self.ws), &from, &u);
                self.say("fallback_none_left", &[("why", &why)]);
            }
            return;
        };
        self.asked += 1;
        let id = format!("fallback-{}", self.asked);
        let msg = |key: &str| {
            prism_core::templates::message(Some(&self.ws), key, &[("model", &to.model)])
        };
        self.cx.emit(&Event::Ask {
            id: id.clone(),
            text: fallback::ask_text(Some(&self.ws), &from, &u, &to),
            choices: vec![
                prism_core::stream::TopicChoice {
                    key: "continue".into(),
                    label: msg("fallback_yes"),
                    on: true,
                },
                prism_core::stream::TopicChoice {
                    key: "stop".into(),
                    label: msg("fallback_no"),
                    on: false,
                },
            ],
            option: None,
        });
        self.fallback = Some(FallbackAsk {
            id,
            from: current,
            to,
            why: u,
            text,
            kind,
        });
    }

    /// The answer to the fallback question: `continue` moves the chat to the next harness (a new
    /// session there, handed the topic's latest messages) and sends the message again; anything else
    /// stops here.
    fn fallback_answer(&mut self, key: &str) {
        use prism_core::fallback;
        let Some(f) = self.fallback.take() else {
            return;
        };
        let go = key == "continue";
        self.cx.emit(&Event::Answered {
            id: f.id.clone(),
            key: if go { "continue" } else { "stop" }.into(),
        });
        let from = prism_core::config::Config::load(&self.ws)
            .map(|c| fallback::display_name(&c, &f.from))
            .unwrap_or_else(|_| f.from.clone());
        let why = fallback::why_words(Some(&self.ws), &from, &f.why);
        if !go {
            return self.say("fallback_stopped", &[("why", &why)]);
        }
        let event = fallback::record(&self.ws, "chat", &f.from, &f.to, &f.why, true);
        let n = match &event {
            Event::Fallback { n, .. } => *n,
            _ => 0,
        };
        self.cx.emit(&event);
        self.say(
            "fallback_moved",
            &[
                ("n", &n.to_string()),
                ("why", &why),
                ("model", &f.to.model),
                ("harness", &f.to.harness),
            ],
        );
        {
            let mut l = self.live.lock().unwrap();
            l.model_override = Some(f.to.setting.clone());
            l.auto_model = None;
        }
        touch(&self.cx.state, |s| {
            s.model = f.to.setting.clone();
            s.pin = Some(f.to.setting.clone());
        });
        self.cx.persist();
        self.cx.set_status(Status::Working);
        self.turn(&f.text, f.kind);
    }

    /// The current topic's file, as the agent is told it (absolute: Claude's Read wants that).
    /// What a new session in the current topic is handed of the earlier turns (see
    /// [`prism_core::chatops::earlier_messages`]), sized to the chat's model.
    fn earlier_messages(&self, setup: &Setup, switched: bool) -> Option<String> {
        let t = self.chat.as_ref()?.topics.as_ref()?;
        let setting = {
            let l = self.live.lock().unwrap();
            l.model_override.clone().or_else(|| l.auto_model.clone())
        };
        let setting = prism_core::autoroute::chat_setting(&setup.config, setting.as_deref());
        let window = prism_core::settings::model_window(&setup.config, &setting);
        prism_core::chatops::earlier_messages(
            &self.ws,
            &t.index.chat,
            &t.index.current,
            window,
            switched,
        )
    }

    fn topic_path(&self) -> Option<String> {
        let t = self.chat.as_ref()?.topics.as_ref()?;
        let rel = prism_core::topics::topic_file_rel(&t.index.chat, &t.index.current);
        Some(self.ws.root.join(rel).display().to_string())
    }

    /// The message just recorded is the current topic's last turn: say so, for the actions menu.
    fn placed(&self, cid: Option<String>) {
        let Some(t) = self.chat.as_ref().and_then(|c| c.topics.as_ref()) else {
            return;
        };
        if let Some(n) = t.last_turn() {
            self.cx.emit(&Event::Turn {
                cid,
                topic: t.index.current.clone(),
                n,
            });
        }
    }

    /// Ask the person: a card with `choices` (`(key, messages.md key)`, the first is the
    /// default) and maybe a box to tick. Its id.
    fn ask_card(
        &mut self,
        kind: &str,
        text: String,
        choices: &[(&str, String)],
        option: Option<prism_core::stream::TopicChoice>,
    ) -> String {
        self.asked += 1;
        let id = format!("{kind}-{}", self.asked);
        self.cx.emit(&Event::Ask {
            id: id.clone(),
            text,
            choices: choices
                .iter()
                .enumerate()
                .map(|(i, (key, label))| prism_core::stream::TopicChoice {
                    key: key.to_string(),
                    label: label.clone(),
                    on: i == 0,
                })
                .collect(),
            option,
        });
        self.cx.set_status(Status::Idle);
        id
    }

    fn words(&self, key: &str, vars: &[(&str, &str)]) -> String {
        prism_core::templates::message(Some(&self.ws), key, vars)
    }

    /// The model the chat's next message runs on, as a setting (`auto`'s current pick for Auto).
    fn chat_model(&self) -> String {
        let l = self.live.lock().unwrap();
        if let Some(m) = l.model_override.clone().or_else(|| l.auto_model.clone()) {
            return m;
        }
        drop(l);
        prism_core::config::Config::load(&self.ws)
            .map(|c| prism_core::autoroute::chat_setting(&c, None))
            .unwrap_or_default()
    }

    /// Whether the chat's model runs outside Claude Code (pi, agy): no session Prism can fork
    /// or compact.
    fn chat_on_pi(&self) -> bool {
        let m = self.chat_model();
        prism_core::config::Config::load(&self.ws)
            .ok()
            .and_then(|c| c.model_entry(&m).map(|e| e.is_other_harness()))
            .unwrap_or(false)
    }

    /// One of the actions of the messages menu (and its slash command).
    fn action(&mut self, a: prism_core::chatops::Action) {
        use prism_core::chatops::Action;
        if self.chat.as_ref().and_then(|c| c.topics.as_ref()).is_none() {
            return self.say("actions_no_topics", &[]);
        }
        if self.busy() || self.note.is_some() || !self.replay.is_empty() {
            return self.say("rewind_wait", &[]);
        }
        match a {
            Action::Edit { n, text, later } => {
                // A message sent again counts as trouble for Auto's counters.
                self.troubled += 1;
                self.rewind(n, Some(text), later)
            }
            Action::Resend { n, later } => {
                self.troubled += 1;
                self.rewind(n, None, later)
            }
            Action::Branch { n } => self.branch(n),
            Action::Handoff => {
                let model = prism_core::words::model_name(&self.chat_model());
                let text = self.words("handoff_ask", &[("model", &model)]);
                self.handoff_card(text);
            }
            Action::Compact => self.compact(),
            Action::SummarizeFork => self.start_note("new"),
            Action::SummarizeClear => self.start_note("here"),
        }
    }

    /// Edit (`text`) or Resend message `n`: with later messages of the person's after it, they
    /// choose (unless `later` says) what happens to them first.
    fn rewind(
        &mut self,
        n: usize,
        text: Option<String>,
        later: Option<prism_core::chatops::Later>,
    ) {
        let Some(t) = self.chat.as_ref().and_then(|c| c.topics.as_ref()) else {
            return;
        };
        let (chat, topic) = (t.index.chat.clone(), t.index.current.clone());
        let Ok(cfg) = prism_core::config::Config::load(&self.ws) else {
            return;
        };
        let ed = prism_core::topic_edit::Editor::new(&self.ws, &cfg.topics);
        let last = t.last_turn().unwrap_or(n);
        let Some(plan) = prism_core::chatops::rewind_plan(
            &self.ws,
            &ed,
            &chat,
            &topic,
            n,
            last,
            text.as_deref(),
        ) else {
            return self.say("rewind_no_message", &[("n", &(n + 1).to_string())]);
        };
        let prism_core::chatops::Rewind {
            text,
            mine_after,
            undoable,
        } = plan;
        if let Some(later) = later {
            return self.rewind_run(n, &text, later);
        }
        if mine_after == 0 {
            return self.rewind_run(
                n,
                &text,
                prism_core::chatops::Later {
                    replay: false,
                    undo: false,
                },
            );
        }
        let (what, them) = prism_core::chatops::messages_word(mine_after);
        let text_q = self.words(
            "rewind_ask",
            &[
                ("count", &mine_after.to_string()),
                ("what", what),
                ("them", them),
            ],
        );
        let option = (undoable > 0).then(|| prism_core::stream::TopicChoice {
            key: "undo".into(),
            label: self.words(
                "rewind_undo",
                &[
                    ("n", &undoable.to_string()),
                    ("turns", if undoable == 1 { "turn" } else { "turns" }),
                ],
            ),
            on: true,
        });
        let choices = [
            ("delete", self.words("rewind_delete", &[])),
            ("replay", self.words("rewind_replay", &[])),
            ("cancel", self.words("rewind_cancel", &[])),
        ];
        let id = self.ask_card("rewind", text_q, &choices, option);
        self.rewind_asked = Some((id, n, text));
    }

    /// Cut message `n` and everything after it from the topic, then run `text` in its place on
    /// the chosen model; the later messages of the person are sent again after it when `later`
    /// says so.
    fn rewind_run(&mut self, n: usize, text: &str, later: prism_core::chatops::Later) {
        let Some(t) = self.chat.as_ref().and_then(|c| c.topics.as_ref()) else {
            return;
        };
        let (chat, topic) = (t.index.chat.clone(), t.index.current.clone());
        let Ok(cfg) = prism_core::config::Config::load(&self.ws) else {
            return;
        };
        let cut = match prism_core::topic_edit::Editor::new(&self.ws, &cfg.topics)
            .rewind(&chat, &topic, n)
        {
            Ok(c) => c,
            Err(e) => return self.say_error(&format!("{e:#}")),
        };
        self.cx.emit(&Event::Rewound {
            topic: topic.clone(),
            n,
        });
        if later.undo {
            for (words, undone) in
                prism_core::chatops::undo_cut(&self.ws, &self.mode_key, &chat, &cut)
            {
                if let Some((id, files)) = undone {
                    self.cx.emit(&Event::Undone { id, files });
                }
                self.note(words);
            }
        }
        self.replay = if later.replay {
            prism_core::chatops::replay_list(&cut)
        } else {
            Default::default()
        };
        if let Some(t) = self.chat.as_mut().and_then(|c| c.topics.as_mut()) {
            t.reload();
            t.forget_told();
        }
        // The next session continues the old one up to the turn before (or starts fresh, told
        // where the earlier messages are).
        self.switch(None);
        self.live.lock().unwrap().start_from = cut.from.clone();
        self.pointer = cut.had_history && cut.from.is_none();
        self.topics_event();
        self.rerun(text);
    }

    /// Run one of the person's messages again in the current topic, shown as theirs.
    fn rerun(&mut self, text: &str) {
        let (files, shown) = modes::split_attachments(Some(&self.ws), text);
        self.cx.emit(&Event::User {
            text: modes::split_device(&shown),
            cid: None,
            files,
        });
        self.cx.set_status(Status::Working);
        let sent = self
            .chat
            .as_mut()
            .and_then(|c| c.topics.as_mut())
            .map(|t| t.message_here(text))
            .unwrap_or_else(|| text.to_string());
        self.placed(None);
        self.message_as(&sent, false, false);
        self.topics_event();
        self.idle_if_quiet();
    }

    /// Send the next replayed message.
    fn replay_next(&mut self) {
        if let Some(text) = self.replay.pop_front() {
            self.rerun(&text);
        }
    }

    /// A question, an approval or an error stops the replay until the person says go on.
    fn pause_replay(&mut self) {
        if self.replay_asked.is_some() || self.replay.is_empty() {
            return;
        }
        let n = self.replay.len();
        let (what, _) = prism_core::chatops::messages_word(n);
        let text = self.words(
            "replay_paused",
            &[("count", &n.to_string()), ("what", what)],
        );
        let choices = [
            ("go", self.words("replay_go", &[])),
            ("stop", self.words("replay_stop", &[])),
        ];
        let id = self.ask_card("replay", text, &choices, None);
        self.replay_asked = Some(id);
    }

    fn stop_replay(&mut self) {
        let n = std::mem::take(&mut self.replay).len();
        if n > 0 {
            let (what, _) = prism_core::chatops::messages_word(n);
            self.say(
                "replay_stopped",
                &[("count", &n.to_string()), ("what", what)],
            );
        }
    }

    /// Branch from message `n`: a new chat with the conversation up to it.
    fn branch(&mut self, n: usize) {
        let Some(t) = self.chat.as_ref().and_then(|c| c.topics.as_ref()) else {
            return;
        };
        let (chat, topic) = (t.index.chat.clone(), t.index.current.clone());
        let Ok(cfg) = prism_core::config::Config::load(&self.ws) else {
            return;
        };
        match prism_core::topic_edit::Editor::new(&self.ws, &cfg.topics)
            .branch_chat(&chat, &topic, n)
        {
            Ok(done) => {
                let name = prism_core::topics::Index::load(&self.ws, &done.chat)
                    .map(|i| i.name())
                    .unwrap_or_default();
                self.say("branched", &[("name", &name)]);
                self.cx.emit(&Event::Branched {
                    chat: done.chat,
                    name,
                });
            }
            Err(_) => self.say("rewind_no_message", &[("n", &(n + 1).to_string())]),
        }
    }

    /// The card that offers Compact (where the model can), Hand off here, Hand off to a new
    /// chat and Not now.
    fn handoff_card(&mut self, text: String) {
        let choices = vec![
            ("compact", self.words("handoff_compact", &[])),
            ("here", self.words("handoff_here", &[])),
            ("new", self.words("handoff_new", &[])),
            ("later", self.words("handoff_later", &[])),
        ];
        let id = self.ask_card("handoff", text, &choices, None);
        self.handoff_asked = Some(id);
    }

    /// After a turn: past 60% of the model's window, the handoff is suggested once (again only
    /// after the conversation was compacted).
    fn suggest_handoff(&mut self) {
        let Some(t) = self.chat.as_ref().and_then(|c| c.topics.as_ref()) else {
            return;
        };
        let cur = t.index.current();
        let (tokens, mut offered) = (cur.tokens, cur.handoff_offered);
        // Once per stretch: not while another question waits.
        offered |=
            self.handoff_asked.is_some() || self.pending.is_some() || self.gates_asked.is_some();
        let model = self.chat_model();
        let Ok(cfg) = prism_core::config::Config::load(&self.ws) else {
            return;
        };
        // The window the user set on their entry, else that of the model that answered.
        let answered = self.live.lock().unwrap().answered.clone();
        let window = prism_core::settings::answered_window(&cfg, &model, answered.as_deref());
        self.cx.emit(&Event::Window { tokens: window });
        let Some(pct) = prism_core::chatops::handoff_due(tokens, window, offered) else {
            return;
        };
        if let Some(t) = self.chat.as_mut().and_then(|c| c.topics.as_mut()) {
            t.set_handoff_offered(true);
        }
        let text = self.words(
            "handoff_suggest",
            &[
                ("pct", &pct.to_string()),
                ("model", &prism_core::words::model_name(&model)),
                ("window", &prism_core::chatops::window_words(window)),
            ],
        );
        self.handoff_card(text);
    }

    /// Compact, done by Prism on every backend (Claude Code's own `/compact` is off with its
    /// slash commands, which keep a typed `/x` from running a CLI command): the chat's model
    /// writes a summary in a fork of its session, and the next message starts a fresh session
    /// from it and the topic's latest messages.
    fn compact(&mut self) {
        if self.busy() || self.note.is_some() {
            return self.say("compact_wait", &[]);
        }
        let has = {
            let l = self.live.lock().unwrap();
            l.succeeded && !l.sid.is_empty()
        };
        if !has {
            let model = prism_core::words::model_name(&self.chat_model());
            return self.say("compact_none", &[("model", &model)]);
        }
        self.start_note("compact");
    }

    /// Ask the chat's own model for a handoff note (`action`: `here` or `new`), on its own
    /// thread; the note comes back as [`Work::NoteReady`].
    fn start_note(&mut self, action: &str) {
        if self.busy() || self.note.is_some() {
            return self.say("rewind_wait", &[]);
        }
        let Some(path) = self.topic_path() else {
            return;
        };
        let setup = match Setup::load(&self.ws) {
            Ok(s) => s,
            Err(e) => return self.say_error(&format!("{e:#}")),
        };
        let (override_, enabled, sid, succeeded, backend_now, effort) = {
            let l = self.live.lock().unwrap();
            (
                l.model_override.clone().or_else(|| l.auto_model.clone()),
                l.enabled.clone(),
                l.sid.clone(),
                l.succeeded,
                l.backend.clone(),
                l.effort_override
                    .clone()
                    .unwrap_or_else(|| l.effort.clone()),
            )
        };
        let kind = self.mode.mode.kind();
        let mut spec =
            match setup.chat_session(&self.ws, kind, override_.as_deref(), None, &enabled) {
                Ok((_, req)) => req.spec,
                Err(e) => return self.say_error(&format!("{e:#}")),
            };
        // The chat's own effort (it does not change what the cache holds).
        if !effort.is_empty() {
            spec.effort = effort;
        }
        let backend = match setup.backend(Some(&spec.backend)) {
            Ok(b) => b,
            Err(e) => return self.say_error(&format!("{e:#}")),
        };
        // The session carries the conversation when it runs on the same backend and can still
        // be continued (pi forks its session file); else the model reads the topic's file.
        let carries = succeeded
            && !sid.is_empty()
            && backend_now == spec.backend
            && backend.can_continue(&sid, None);
        let spec = prism_core::chatops::note_spec(spec, carries.then_some(sid.as_str()));
        let prompt =
            prism_core::chatops::note_prompt(&self.ws, (!carries).then_some(path.as_str()));
        self.asked += 1;
        let id = format!("note-{}", self.asked);
        let compact = action == "compact";
        if !compact {
            let model = prism_core::words::model_name(&self.chat_model());
            self.say("handoff_writing", &[("model", &model)]);
        }
        self.note = Some((id.clone(), action.to_string(), String::new()));
        self.cx.set_status(Status::Working);
        self.cx.emit(&Event::Status {
            status: Some(if compact { "compacting" } else { "writing" }.into()),
        });
        let work = self.work.clone();
        let action = action.to_string();
        std::thread::spawn(move || {
            let r = prism_core::chatops::write_note(&backend, spec, prompt)
                .map_err(|e| format!("{e:#}"));
            let _ = work.send(Work::NoteReady(id, action, r));
        });
    }

    /// The note is written: shown for the person to check (unattended, nobody looking: used as
    /// written).
    fn note_ready(&mut self, id: String, action: String, r: Result<String, String>) {
        self.cx.emit(&Event::Status { status: None });
        self.cx.set_status(Status::Idle);
        match r {
            Ok(note) => {
                // A compaction (or nobody looking): the note is used as written.
                if action == "compact" || self.cx.paths.count_viewers() == 0 {
                    self.note = Some((id.clone(), action, note.clone()));
                    return self.handoff_answer(&id, "use", &note);
                }
                let model = prism_core::words::model_name(&self.chat_model());
                self.cx.emit(&Event::Handoff {
                    id: id.clone(),
                    action: action.clone(),
                    note: note.clone(),
                    model,
                });
                self.note = Some((id, action, note));
            }
            Err(why) => {
                self.note = None;
                let key = if action == "compact" {
                    "compact_failed"
                } else {
                    "handoff_failed"
                };
                self.say(key, &[("why", &why)]);
                if let Some(p) = self.after_note.take() {
                    self.cx.set_status(Status::Working);
                    self.turn(&p.prompt, p.kind);
                }
            }
        }
    }

    /// "Use this" (with the note as the person left it) or "Cancel" on the handoff note.
    fn handoff_answer(&mut self, id: &str, key: &str, note: &str) {
        if self.note.as_ref().is_none_or(|(n, _, _)| n != id) {
            return;
        }
        let Some((id, action, written)) = self.note.take() else {
            return;
        };
        self.cx.emit(&Event::HandoffDone {
            id,
            key: key.to_string(),
        });
        let note = if note.trim().is_empty() {
            written
        } else {
            note.trim().to_string()
        };
        if key != "use" {
            self.say("handoff_cancelled", &[]);
            // An escalation waited for this note: its message goes on the current model.
            if let Some(p) = self.after_note.take() {
                self.cx.set_status(Status::Working);
                self.turn(&p.prompt, p.kind);
            }
            return;
        }
        let Some(t) = self.chat.as_ref().and_then(|c| c.topics.as_ref()) else {
            return;
        };
        let (chat, topic) = (t.index.chat.clone(), t.index.current.clone());
        let Ok(cfg) = prism_core::config::Config::load(&self.ws) else {
            return;
        };
        let ed = prism_core::topic_edit::Editor::new(&self.ws, &cfg.topics);
        if action == "here" || action == "compact" {
            let compact = action == "compact";
            let done = if compact {
                ed.compact_here(&chat, &topic, &note)
            } else {
                ed.hand_off_here(&chat, &topic, &note)
            };
            if let Err(e) = done {
                return self.say_error(&format!("{e:#}"));
            }
            if let Some(t) = self.chat.as_mut().and_then(|c| c.topics.as_mut()) {
                t.reload();
                t.forget_told();
            }
            self.switch(None);
            {
                let mut l = self.live.lock().unwrap();
                l.start_from = None;
                // A free point for Auto to change the model.
                l.compacted |= compact;
            }
            // The fresh session is handed the topic's latest messages too, not only the note.
            self.pointer |= compact;
            let line = if compact {
                "compact_note"
            } else {
                "handoff_note_here"
            };
            self.note(self.words(line, &[("note", &note), ("note_break", "\n\n")]));
            // A fresh session: nothing carried yet.
            self.cx
                .emit(&Event::Usage(prism_core::stream::Usage::default()));
            self.topics_event();
            // An escalation waited for this note: the bigger model starts fresh from it.
            if let Some(p) = self.after_note.take() {
                self.troubled = 0;
                self.live.lock().unwrap().auto_model = Some(p.offer.to.clone());
                self.cx.set_status(Status::Working);
                self.turn(&p.prompt, p.kind);
            }
        } else {
            match ed.hand_off_new(&chat, &topic, &note) {
                Ok(done) => {
                    let name = prism_core::topics::Index::load(&self.ws, &done.chat)
                        .map(|i| i.name())
                        .unwrap_or_default();
                    self.say("handoff_new_done", &[("name", &name)]);
                    self.cx.emit(&Event::Branched {
                        chat: done.chat,
                        name,
                    });
                }
                Err(e) => self.say_error(&format!("{e:#}")),
            }
        }
    }

    fn say_error(&self, message: &str) {
        self.cx.emit(&Event::Error {
            message: message.to_string(),
        });
        self.idle_if_quiet();
    }

    fn idle_if_quiet(&self) {
        if !self.busy() {
            self.cx.set_status(Status::Idle);
        }
    }

    fn save_profile(&self) {
        let l = self.live.lock().unwrap();
        modes::save(
            &self.ws,
            &l.sid,
            &modes::Saved {
                profile: l.profile.as_ref().map(|p| p.kind),
            },
        );
    }

    /// Run `text` as a turn of `kind`: start the session, or restart it with `--resume` when
    /// (and only when) the profile differs.
    fn deliver(&mut self, setup: &Setup, text: &str, kind: Kind) {
        self.last_turn = Some((text.to_string(), kind));
        self.turn_unavailable = false;
        touch(&self.cx.state, |s| s.limit = None);
        // Before the turn: can the model be reached at all? Never a silent switch: the fallback
        // list's question when there is a list, else a card.
        let model = self.chat_model();
        if let Err(why) = prism_core::reach::check(&setup.config, &model) {
            let u = prism_core::fallback::Unavailable {
                reason: prism_core::fallback::UNREACHABLE.into(),
                detail: why.clone(),
                ..Default::default()
            };
            if !setup.config.fallback.order.is_empty() {
                self.turn_unavailable = false;
                self.unavailable(u);
                if self.fallback.is_some() {
                    return self.cx.set_status(Status::Idle);
                }
            }
            return self.probe_card(&model, &why, text, kind);
        }
        let (control, crossed) = match self.ensure(setup, kind) {
            Ok(c) => c,
            Err(e) => return self.say_error(&format!("{e:#}")),
        };
        let mut text = text.to_string();
        let pointer = std::mem::take(&mut self.pointer);
        if pointer && crossed.is_none() {
            // A session that starts fresh after an Edit or Resend is handed what was said before.
            if let Some(earlier) = self.earlier_messages(setup, false) {
                text = format!("{earlier}\n{text}");
            }
        }
        if let Some((from, to)) = crossed {
            let msg = |key: &str, vars: &[(&str, &str)]| {
                prism_core::templates::message(Some(&self.ws), key, vars)
            };
            // A holder restarted on the same model (named by its entry, then by its id) starts a
            // new conversation too, but it is not a model change.
            let key = if same_model(&setup.config, &from, &to) {
                "session_fresh"
            } else {
                "model_switch_fresh"
            };
            self.note(msg(key, &[("from", &from), ("to", &to)]));
            // The new session is handed the topic's latest messages (and told where the rest is).
            if let Some(earlier) = self.earlier_messages(setup, key == "model_switch_fresh") {
                text = format!("{earlier}\n{text}");
            }
        }
        match control.send_for_holder(&text) {
            Ok(_) => self.turn_open = true,
            Err(e) => self.say_error(&format!("{e:#}")),
        }
    }

    /// The card when the chat's model can't be reached: Try again / Stop here.
    fn probe_card(&mut self, model: &str, why: &str, text: &str, kind: Kind) {
        let name = prism_core::words::model_name(model);
        let msg = self.words("probe_unreachable", &[("model", &name), ("why", why)]);
        let choices = [
            ("retry", self.words("probe_retry", &[])),
            ("stop", self.words("probe_stop", &[])),
        ];
        let id = self.ask_card("probe", msg, &choices, None);
        self.probe_asked = Some((id, text.to_string(), kind));
        self.cx.set_status(Status::Idle);
    }

    /// The live session for a turn of `kind`, and `(from, to)` when it had to start anew on
    /// another backend.
    fn ensure(
        &mut self,
        setup: &Setup,
        kind: Kind,
    ) -> Result<(session::SessionControl, Option<(String, String)>)> {
        let hide = self
            .chat
            .as_ref()
            .and_then(|c| c.topics.as_ref())
            .map(|t| t.hide_paths())
            .unwrap_or_default();
        let mut l = self.live.lock().unwrap();
        let (override_, enabled) = (
            l.model_override.clone().or_else(|| l.auto_model.clone()),
            l.enabled.clone(),
        );
        // A saved discovered choice has no entry of its own to hold its default.
        // A different harness must not inherit the previous model's level.
        let chat_model = prism_core::autoroute::chat_setting(&setup.config, override_.as_deref());
        let effort = l.effort_override.clone().unwrap_or_else(|| {
            let discovered = prism_core::discovery::entry(&chat_model).is_some();
            if discovered && chat_model != prism_core::autoroute::chat_setting(&setup.config, None)
                || !discovered
                    && setup
                        .config
                        .model_entry(&chat_model)
                        .is_some_and(|e| e.is_other_harness())
            {
                String::new()
            } else {
                setup.config.chat.effort.clone()
            }
        });
        let (wanted, _) =
            setup.chat_session(&self.ws, kind, override_.as_deref(), None, &enabled)?;
        let rules = prism_core::memory::sent(
            &prism_core::memory::read(&self.ws).unwrap_or_default(),
            prism_core::memory::cap(&self.ws),
        );
        // A turn of a one-call-per-turn session runs: the message joins it, never a second call
        // beside it (two calls on one conversation conflict, and the answer of the replaced one
        // would come late, after Stop or under the next message).
        if let Some(c) = l.control.as_ref().filter(|c| l.queued && c.is_busy()) {
            return Ok((c.clone(), None));
        }
        if let (Some(c), false) = (&l.control, l.stale) {
            if l.profile.as_ref() == Some(&wanted) && l.effort == effort && l.rules == rules {
                return Ok((c.clone(), None));
            }
        }
        let resume = (l.succeeded && !l.sid.is_empty()).then(|| l.sid.clone());
        let (profile, mut req) = setup.chat_session(
            &self.ws,
            kind,
            override_.as_deref(),
            resume.as_deref(),
            &enabled,
        )?;
        // Another backend (Claude Code to pi, or back) cannot resume this session: a new one
        // starts there, and the message hands it the topic's latest messages.
        let mut crossed =
            req.spec.resume.is_some() && !l.backend.is_empty() && l.backend != req.spec.backend;
        // The session that answered, kept in case the new backend fails before it answers.
        let mut before = crossed.then(|| (l.backend.clone(), l.sid.clone()));
        // A fork of an earlier session (a branch, an Edit or a Resend): only its own backend
        // can continue it; another starts fresh, handed the topic's latest messages.
        if let Some(f) = l.start_from.take() {
            let backend = req.spec.backend.clone();
            before = None;
            if !prism_core::chatops::fork_spec(&mut req.spec, &f, &backend) {
                req.spec.resume = None;
                l.backend = f.backend;
                crossed = true;
            }
        }
        let from = l
            .profile
            .as_ref()
            .map(|p| p.model.clone())
            .unwrap_or_else(|| prism_core::words::model_name(&l.backend));
        if crossed {
            req.spec.resume = None;
        }
        req.spec.effort = effort.clone();
        // The answer shows while it is written.
        req.spec.meta.partial_text = true;
        req.spec.meta.limits = self.limits.clone();
        // The wall between chats: other chats' topic folders are hidden from the agent.
        for p in hide {
            let rel = p
                .strip_prefix(&self.ws.root)
                .unwrap_or(&p)
                .display()
                .to_string();
            let rel = rel.replace('\\', "/");
            req.spec.hide.push(p.display().to_string());
            req.spec.deny.push(format!("Read(./{rel})"));
            req.spec.deny.push(format!("Read(./{rel}/**)"));
        }
        // The model chosen for the chat brings its own backend (a model of your own runs on pi).
        let backend = setup.backend(Some(&req.spec.backend))?;
        // A session the backend cannot continue (pi's file is gone, or it must stop at a
        // message) goes on as a new conversation handed the topic's latest messages, wherever
        // the old session id came from (a handover included).
        if backend::drop_unresumable(backend.as_ref(), &mut req.spec) {
            crossed = true;
            before = None;
        }
        if l.control.is_none() {
            backend::preflight(backend.as_ref(), &req.spec)?;
        }
        l.gen += 1;
        let gen = l.gen;
        if let Some(old) = l.control.take() {
            old.close();
        }
        l.stale = false;
        l.rules = rules;
        req.spec.meta.context_changed =
            req.spec.resume.is_some() && req.spec.meta.first_input != l.context;
        l.context.clone_from(&req.spec.meta.first_input);
        let (control, events) = session::start(&backend, &req)?.into_parts();
        l.profile = Some(profile);
        l.effort = effort;
        l.backend = req.spec.backend.clone();
        if crossed {
            l.succeeded = false;
            l.sid.clear();
            l.kept = before;
        }
        l.queued = !backend.capabilities().live_input;
        l.answered = None;
        touch(&self.cx.state, |s| s.model = req.spec.model.clone());
        let on_claude = setup
            .config
            .model_entry(&chat_model)
            .is_none_or(|e| !e.is_other_harness());
        self.watch_session(control.clone(), events, gen, on_claude);
        l.control = Some(control.clone());
        Ok((control, crossed.then_some((from, req.spec.model.clone()))))
    }

    fn watch_session(
        &self,
        control: session::SessionControl,
        events: mpsc::Receiver<Event>,
        gen: u64,
        on_claude: bool,
    ) -> std::thread::JoinHandle<()> {
        let seen = self.live.clone();
        let end = self.work.clone();
        let work = self.work.clone();
        let chat = self.chat.is_some();
        self.cx.pump(
            control,
            events,
            move |e| {
                match e {
                    Event::Init {
                        session_id, model, ..
                    } => {
                        let mut l = seen.lock().unwrap();
                        // A turn that fails before the model answers (a model name the harness
                        // refuses) must not replace the session that answered.
                        if l.succeeded && !l.sid.is_empty() && *session_id != l.sid {
                            l.pending_sid = Some(session_id.clone());
                        } else {
                            l.sid = session_id.clone();
                        }
                        if !model.is_empty() {
                            l.answered = Some(model.clone());
                        }
                    }
                    Event::Text { .. }
                    | Event::TextDelta { .. }
                    | Event::Thinking { .. }
                    | Event::ToolUse { .. } => {
                        let mut l = seen.lock().unwrap();
                        l.turn_answered = true;
                        if let Some(id) = l.pending_sid.take() {
                            l.sid = id;
                        }
                    }
                    Event::Usage(u) => {
                        let mut l = seen.lock().unwrap();
                        l.ctx_tokens =
                            u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens;
                        // Which cache tier the turn wrote, from Claude's own usage fields.
                        if u.cache_write_1h_tokens > 0 {
                            l.ttl_1h = Some(true);
                        } else if u.cache_creation_tokens > 0 && on_claude {
                            l.ttl_1h = Some(false);
                        }
                    }
                    Event::Compacted { .. } => seen.lock().unwrap().compacted = true,
                    Event::Interrupted { .. } => {
                        let mut l = seen.lock().unwrap();
                        l.turn_answered = false;
                        l.pending_sid = None;
                    }
                    Event::Done(d) => {
                        let mut l = seen.lock().unwrap();
                        l.last_done = prism_core::topics::now();
                        if l.ctx_tokens == 0 {
                            let u = &d.usage;
                            l.ctx_tokens =
                                u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens;
                        }
                        let answered = std::mem::take(&mut l.turn_answered) || !d.is_error;
                        let pending = l.pending_sid.take();
                        if answered {
                            if !d.session_id.is_empty() {
                                l.sid = d.session_id.clone();
                            } else if let Some(id) = pending {
                                l.sid = id;
                            }
                            l.succeeded |= !d.is_error;
                            if !d.is_error {
                                l.kept = None;
                            }
                        } else if let Some((backend, sid)) = l.kept.take() {
                            // Another backend failed before it ever answered (a model name it
                            // refuses): the chat goes on with the session that answered last.
                            l.backend = backend;
                            l.sid = sid;
                            l.succeeded = true;
                            l.stale = true;
                        }
                    }
                    _ => {}
                }
                if let Some(u) = prism_core::fallback::Unavailable::of(e) {
                    let _ = work.send(Work::Unavailable(u));
                }
                if chat
                    && matches!(
                        e,
                        Event::Text { .. }
                            | Event::TextDelta { .. }
                            | Event::ToolUse { .. }
                            | Event::ToolResult { .. }
                            | Event::Usage(_)
                            | Event::GuardTripped { .. }
                            | Event::Done(_)
                            | Event::Interrupted { .. }
                            | Event::MessageId { .. }
                            | Event::Compacted { .. }
                            | Event::Error { .. }
                    )
                {
                    let _ = work.send(Work::Seen(e.clone()));
                }
            },
            move || {
                // Done still has to finish its checkpoint and save the topic.
                let _ = end.send(Work::End(gen));
            },
        )
    }
}

/// What an added context item is called in a note.
fn context_words(item: &str) -> String {
    match item.split_once(':') {
        None if item == "memory" => "the rules we keep".into(),
        Some(("design", n)) => format!("the design guide {n}"),
        Some(("skill", n)) => format!("the skill {n}"),
        Some(("rules", n)) => format!("the project rules ({n})"),
        _ => item.to_string(),
    }
}

/// One session as `list` and the rpc `sessions` method show it.
pub type Row = prism_core::api::SessionRow;

pub fn rows(ws: &Workspace) -> Vec<Row> {
    prism_core::api::session_rows(ws)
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

pub fn stop_requested(paths: &Paths) -> std::io::Result<bool> {
    match std::fs::read_to_string(paths.control()) {
        Ok(t) => Ok(t.lines().any(|l| l.trim() == "stop")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// [`stop`] in a given workspace; returns what happened as one line.
pub fn stop_in(ws: &Workspace, id: &str) -> Result<String> {
    let paths = Paths::existing(ws, id)?;
    let lock = paths.lock_state()?;
    let mut st = paths.load_state()?;
    if st.status.is_over() {
        return Ok(format!("session {id} is already {}", st.status.name()));
    }
    if st.is_stale(&detached::settings(ws))
        && (st.pid == 0 || !prism_core::runstate::probe_pid(st.pid)?)
    {
        st.status = Status::Stopped;
        st.updated = detached::now();
        lock.write(&st)?;
        return Ok(format!(
            "session {id} had no heartbeat (holder gone); marked stopped"
        ));
    }
    paths.command("stop")?;
    drop(lock);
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
    let mut tail = paths.event_tail(from);
    // Finish the initial replay before stdin EOF can detach a piped viewer.
    let replay_end = std::fs::metadata(paths.events()).map_or(0, |m| m.len());
    let end;
    'follow: loop {
        let over = paths.read_state().is_some_and(|s| s.status.is_over());
        let lines = tail.read_batch(&paths.events());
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
        if !quiet && tail.offset() < replay_end {
            continue;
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
                    "/stop" => {
                        let _lock = paths.lock_state()?;
                        paths.command("stop")?;
                    }
                    "" => {}
                    text => paths.send(text)?,
                },
            }
        }
        if !quiet {
            continue;
        }
        if over {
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

/// `prism detach -- ARGS`: run this binary with ARGS detached, logging to
/// `.prism/runs/remote-<ts>.log`; print the log path.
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
    spawn_detached(
        &detached::running_exe().context("cannot find the prism program")?,
        &wrapped,
        cwd,
        &log,
        None,
    )?;
    Ok(log)
}

/// Whether two model settings (a `[models.<name>]` entry name or a model id) name one model.
fn same_model(config: &prism_core::config::Config, a: &str, b: &str) -> bool {
    let id = |m: &str| match config.model_entry(m) {
        Some(e) if !e.model.is_empty() => e.model.clone(),
        _ => m.to_string(),
    };
    id(a) == id(b)
}

/// The file next to a run log that holds the run's exit code once it has finished.
pub fn exit_file(log: &Path) -> PathBuf {
    log.with_extension("exit")
}

/// `detach-exec FILE -- ARGS`: run this binary with ARGS (output goes where ours does) and write
/// its exit code to FILE atomically when it ends. That file is the end marker `remote logs
/// --follow` waits for.
pub fn detach_exec(file: &str, args: &[String]) -> Result<()> {
    let code = prism_core::childenv::command(
        detached::running_exe().context("cannot find the prism program")?,
    )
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
    fn a_twelve_second_handover_does_not_expire() {
        let mut s = State::new("s1", "");
        s.heartbeat -= 12;
        let cfg = prism_core::config::DetachedConfig {
            stale_secs: 1,
            ..Default::default()
        };
        assert!(!s.is_stale(&cfg));
    }

    #[test]
    fn a_retired_holder_cannot_publish_or_deliver() {
        let dir = tempfile::tempdir().unwrap();
        let (mut a, _worker, rx) = paused_chat(dir.path());
        let paths = &a.cx.paths.clone();
        let mut b = paths.read_state().unwrap();
        let joining = paths.dir.join("joining-1");
        let clock = TestClock(Default::default(), |second| {
            if second % 2 == 0 {
                a.cx.heartbeat();
            }
            assert_eq!(paths.load_state().unwrap().status, Status::Starting);
            if second == 12 {
                let path = dir.path().join(".prism/runs/owners").join(&b.chat);
                assert!(detached::lock(&path, Duration::ZERO).unwrap().is_none());
                std::fs::write(&joining, []).unwrap();
            }
        });
        a.cx.retire(&joining, &clock).unwrap();
        assert_eq!(clock.elapsed().as_secs(), 12);
        let mut replacement = Owner::claim(paths).unwrap();
        replacement
            .bind(&Workspace::at(dir.path()), &b.chat)
            .unwrap();
        b.generation += 1;
        b.status = Status::Idle;
        paths.write_state(&b).unwrap();
        let before = std::fs::read(paths.events()).unwrap_or_default();
        a.cx.heartbeat();
        a.cx.emit(&Event::Text {
            text: "late".into(),
        });
        a.line("late", 0);
        assert_eq!(paths.read_state().unwrap(), b);
        assert_eq!(std::fs::read(paths.events()).unwrap_or_default(), before);
        assert!(rx.try_recv().is_err());
        let (session, wire) = session::new_session();
        let mut plain = Plain {
            cx: a.cx,
            control: session.control(),
            stopping: false,
        };
        plain.line("late", 0);
        assert!(wire.cmds.try_recv().is_err());
    }

    #[test]
    fn a_missing_saved_chat_cannot_open_as_an_empty_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut worker, _) = paused_chat(dir.path());
        assert!(worker.open_chat("gone", None, false).is_err());
    }

    #[test]
    fn a_different_chat_cannot_signal_readiness_for_the_one_being_opened() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::at(dir.path());
        let (id, paths) = detached::create(&ws).unwrap();
        let mut s = State::new(&id, "");
        s.chat = "saved".into();
        paths.write_state(&s).unwrap();
        let clock = TestClock(Default::default(), |_| {
            let mut other = s.clone();
            other.chat = "different".into();
            other.status = Status::Idle;
            paths.write_state(&other).unwrap();
        });
        assert!(chat_holder(&ws, "saved", &clock).is_err());
    }

    #[test]
    fn reuse_waits_for_a_ready_owner() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::at(dir.path());
        let (id, paths) = detached::create(&ws).unwrap();
        let mut s = State::new(&id, "");
        s.chat = "saved".into();
        paths.write_state(&s).unwrap();
        let clock = TestClock(Default::default(), |second| {
            if second == 3 {
                let mut ready = s.clone();
                ready.status = Status::Idle;
                paths.write_state(&ready).unwrap();
            }
        });
        assert_eq!(chat_holder(&ws, "saved", &clock).unwrap(), Some(id.clone()));
        assert_eq!(clock.elapsed().as_secs(), 3);

        // Preflight and spawning have already spent 28 seconds. A locked
        // state cannot buy another budget or report the prior Idle as ready.
        let _lock = paths.lock_state().unwrap();
        let clock = TestClock(28.into(), |_| {});
        let err = wait_ready(&ws, &paths, &id, Some("saved"), &clock, false).unwrap_err();
        assert!(err.to_string().contains("busy"));
        assert_eq!(clock.elapsed(), START_LIMIT);
    }

    struct Nothing;
    impl Driver for Nothing {
        fn line(&mut self, _: &str, _: u64) {}
        fn control(&mut self, _: &str) {}
    }

    fn paused_chat(root: &Path) -> (Routed, Worker, mpsc::Receiver<Work>) {
        prism_core::init::init(root).unwrap();
        let ws = Workspace::at(root);
        let (id, paths) = detached::create(&ws).unwrap();
        let cx = Ctx {
            owner: Arc::new(Mutex::new(Some(Owner::claim(&paths).unwrap()))),
            paths: paths.clone(),
            log: Arc::default(),
            state: Arc::new(Mutex::new(State::new(&id, ""))),
            ended: Arc::new(AtomicBool::new(false)),
            root: root.to_owned(),
            gate: Arc::new(Mutex::new(Gate::default())),
        };
        paths.write_state(&cx.state.lock().unwrap()).unwrap();
        Routed::prepare(
            cx,
            ws,
            Serve {
                chat: Some("new".into()),
                ..Serve::default()
            },
        )
        .unwrap()
    }

    /// A saved pi chat reopened with a session id pi no longer has: the chat goes on as a new
    /// conversation handed its topic's messages instead of failing to start.
    #[test]
    fn a_saved_pi_chat_reopens_without_resuming() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::at(dir.path().join("p"));
        std::fs::create_dir_all(&ws.root).unwrap();
        let (_, mut worker, _rx) = paused_chat(&ws.root);
        let cfg = std::fs::read_to_string(ws.config_path()).unwrap();
        std::fs::write(
            ws.config_path(),
            cfg + "\n[models.desktoptest4]\nbackend = \"pi\"\nprovider = \"lab\"\nmodel = \"desktoptest4-35b-a3b\"\n",
        )
        .unwrap();
        {
            let mut live = worker.live.lock().unwrap();
            live.model_override = Some("desktoptest4".into());
            live.sid = "pi-session-1".into();
            live.backend = "pi".into();
            live.succeeded = true;
        }
        let setup = Setup::load(&ws).unwrap();
        let (control, pointer) = worker.ensure(&setup, Kind::Ask).unwrap();
        assert!(
            pointer.is_some(),
            "point the first message at the topic file"
        );
        assert!(worker.live.lock().unwrap().sid.is_empty());
        control.close();
    }

    #[test]
    fn mode_switches_update_the_chat_without_transcript_notes() {
        let dir = tempfile::tempdir().unwrap();
        let (holder, mut worker, _rx) = paused_chat(dir.path());
        worker.handle("/code", None, SendOpts::default(), None);
        worker.run(Work::Mode("plan".into()));
        worker.handle("/ask", None, SendOpts::default(), None);
        let events = std::fs::read_to_string(holder.cx.paths.events()).unwrap();
        let updates: Vec<_> = events
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["event"].clone())
            .collect();
        assert!(!updates.iter().any(|e| e["type"] == "note"), "{events}");
        let modes: Vec<_> = updates.iter().filter_map(|e| e["mode"].as_str()).collect();
        assert!(modes.ends_with(&["code", "plan", "ask"]), "{events}");
    }

    #[test]
    fn holder_shares_the_pending_topic_card_with_viewers() {
        let dir = tempfile::tempdir().unwrap();
        let (holder, mut worker, _) = paused_chat(dir.path());
        let t = worker.chat.as_mut().unwrap().topics.as_mut().unwrap();
        t.message("let us research TVs", 1);
        t.turn_done("one", 50000, &[], "answer", 2);
        t.message("which audio mixer works with surround sound", 3);
        assert!(t.card().is_some());
        worker.topics_event();
        let events = std::fs::read_to_string(holder.cx.paths.events()).unwrap();
        let last: serde_json::Value = serde_json::from_str(events.lines().last().unwrap()).unwrap();
        assert_eq!(last["event"]["card"]["current"], "let us research TVs");
    }

    /// F9: the topic offer reaches every viewer as a card with a button per answer (what Enter, n
    /// and p do in a line-mode chat), and a button answers it.
    #[test]
    fn the_topic_offer_is_a_card_with_buttons_that_answer_it() {
        let dir = tempfile::tempdir().unwrap();
        let (holder, mut worker, _) = paused_chat(dir.path());
        let t = worker.chat.as_mut().unwrap().topics.as_mut().unwrap();
        t.message("let us research TVs", 1);
        t.turn_done("one", 50000, &[], "answer", 2);
        let reply = t.message("which audio mixer works with surround sound", 3);
        assert!(reply.ask.as_deref().is_some_and(|a| a.contains("Enter =")));
        worker.topics_apply(reply);
        let events = || -> Vec<serde_json::Value> {
            std::fs::read_to_string(holder.cx.paths.events())
                .unwrap()
                .lines()
                .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["event"].clone())
                .collect()
        };
        let all = events();
        let ask = all
            .iter()
            .find(|e| e["type"] == "ask")
            .unwrap_or_else(|| panic!("{all:?}"));
        let keys: Vec<&str> = ask["choices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["key"].as_str().unwrap())
            .collect();
        assert_eq!(keys, ["enter", "n", "p"]);
        let text = ask["text"].as_str().unwrap();
        assert!(
            !text.contains("Enter =") && text.contains("carried"),
            "{text}"
        );
        assert!(!all
            .iter()
            .any(|e| e["type"] == "note" && e["text"].as_str().unwrap_or("").contains("Enter =")));
        let id = ask["id"].as_str().unwrap().to_string();
        worker.choose(&id, "p");
        let all = events();
        assert!(
            all.iter()
                .any(|e| e["type"] == "answered" && e["id"] == id.as_str() && e["key"] == "p"),
            "{all:?}"
        );
        // `p` went to the offer (no other chat to bring: a new topic straight away).
        let t = worker.chat.as_ref().unwrap().topics.as_ref().unwrap();
        assert!(t.offer_choices().is_none_or(|c| c.is_empty()));
        assert_eq!(t.index.threads.len(), 2);
        assert!(worker.offer_asked.is_none());
    }

    #[test]
    fn interrupt_keeps_the_next_code_turn_separate() {
        let dir = tempfile::tempdir().unwrap();
        let (driver, mut worker, _rx) = paused_chat(dir.path());
        let (handle, wire) = session::new_session();
        driver.live.lock().unwrap().control = Some(handle.control());
        worker
            .chat
            .as_mut()
            .unwrap()
            .topics
            .as_mut()
            .unwrap()
            .message_here("begin");
        worker.begin_code_turn();
        worker.seen(Event::Text {
            text: "before stop".into(),
        });
        wire.busy.store(true, Ordering::SeqCst);
        let backend = std::thread::spawn(move || {
            assert!(matches!(wire.cmds.recv(), Ok(session::Cmd::Interrupt)));
            wire.busy.store(false, Ordering::SeqCst);
        });
        worker.run(Work::Interrupt);
        backend.join().unwrap();
        worker.run(Work::Seen(Event::Interrupted {
            text: String::new(),
        }));
        assert!(worker.code_turn.is_none());
        assert!(worker.chat.unwrap().turn_text.is_empty());
    }

    /// F15: a stopped turn keeps what the person saw of its answer, marked as stopped, and its
    /// own cost: from the result the backend sent for the stop, or from the streamed pieces
    /// when the process was killed.
    #[test]
    fn a_stopped_turn_keeps_its_partial_answer_and_its_cost() {
        use prism_core::topic_edit::{read_blocks, Block, TurnMeta};
        let mark = prism_core::templates::message(None, "turn_stopped", &[]);
        assert!(!mark.is_empty());
        let dir = tempfile::tempdir().unwrap();
        let (_driver, mut worker, _rx) = paused_chat(dir.path());
        let topics = worker.chat.as_mut().unwrap().topics.as_mut().unwrap();
        topics.message_here("tell a long story");
        let topic = topics.index.current.clone();
        let last = |worker: &Worker| {
            let Some(Block::Turn { answer, meta, .. }) =
                read_blocks(&worker.ws, &worker.mode_key, &topic).pop()
            else {
                panic!()
            };
            (answer, TurnMeta::parse(&meta).unwrap())
        };
        // Answered stop: the partial message, then a result that carries the turn's cost.
        worker.seen(Event::TextDelta {
            text: "Once upon".into(),
        });
        worker.seen(Event::Text {
            text: "Once upon a time".into(),
        });
        worker.seen(Event::Done(prism_core::stream::Done {
            session_id: "sid".into(),
            cost_usd: 0.003,
            stop_reason: prism_core::stream::STOPPED.into(),
            ..Default::default()
        }));
        worker.seen(Event::Interrupted {
            text: String::new(),
        });
        let (answer, meta) = last(&worker);
        assert!(answer.contains("Once upon a time"), "{answer}");
        assert!(answer.trim_end().ends_with(mark.trim()), "{answer}");
        assert!((meta.cost_usd - 0.003).abs() < 1e-12);

        // Stop by kill: only the streamed pieces were seen.
        worker
            .chat
            .as_mut()
            .unwrap()
            .topics
            .as_mut()
            .unwrap()
            .message_here("another one");
        worker.seen(Event::TextDelta {
            text: "There was ".into(),
        });
        worker.seen(Event::TextDelta {
            text: "a fox".into(),
        });
        worker.chat.as_mut().unwrap().turn_asked = 1;
        worker.seen(Event::Interrupted {
            text: String::new(),
        });
        let (answer, _) = last(&worker);
        assert!(answer.contains("There was a fox"), "{answer}");
        assert!(answer.trim_end().ends_with(mark.trim()), "{answer}");
    }

    #[test]
    fn ordered_interrupt_is_confirmed_by_the_worker_after_the_line() {
        let dir = tempfile::tempdir().unwrap();
        let (mut holder, mut worker, rx) = paused_chat(dir.path());
        holder.line("hello", 0);
        holder.line(r#"{"text":"","control":"interrupt"}"#, 0);
        assert!(matches!(rx.try_recv(), Ok(Work::Line(..))));
        worker.run(rx.try_recv().expect("interrupt queued after send"));
        let events = std::fs::read_to_string(holder.cx.paths.events()).unwrap();
        assert!(events.contains("interrupted"), "{events}");
    }

    #[test]
    fn stop_waits_for_history_and_undo_after_the_stream_closes() {
        use prism_core::topic_edit::{read_blocks, Block, TurnMeta};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        let (mut driver, mut worker, rx) = paused_chat(root);
        let topics = worker.chat.as_mut().unwrap().topics.as_mut().unwrap();
        topics.message_here("make a file");
        let topic = topics.index.current.clone();
        worker.begin_code_turn();
        worker.seen(Event::ToolUse {
            id: "w".into(),
            name: "Write".into(),
            input: serde_json::json!({"file_path":"added","content":"new"}),
        });
        worker.seen(Event::ToolResult {
            id: "w".into(),
            is_error: false,
            preview: String::new(),
            chars: 0,
        });
        std::fs::write(root.join("added"), "new").unwrap();

        let (handle, wire) = session::new_session();
        let (control, events) = handle.into_parts();
        driver.live.lock().unwrap().control = Some(control.clone());
        let pump = worker.watch_session(control, events, 0, true);
        driver.control("stop");
        worker.run(rx.try_recv().unwrap());
        assert!(matches!(wire.cmds.try_recv(), Ok(session::Cmd::Close)));
        wire.events
            .send(Event::Text {
                text: "made it".into(),
            })
            .unwrap();
        wire.events
            .send(Event::Done(prism_core::stream::Done {
                session_id: "sid".into(),
                ..Default::default()
            }))
            .unwrap();
        drop(wire.events);

        // Hold the worker queue until the pump has observed EOF. No sleep or live backend.
        pump.join().unwrap();
        assert!(!driver.cx.ended.load(Ordering::SeqCst));
        assert!(!driver.cx.paths.read_state().unwrap().status.is_over());
        worker.run(rx.try_recv().unwrap()); // text
        worker.run(rx.try_recv().unwrap()); // Done
        assert!(!driver.cx.ended.load(Ordering::SeqCst));
        let blocks = read_blocks(&worker.ws, &worker.mode_key, &topic);
        let Block::Turn { answer, meta, .. } = blocks.last().unwrap() else {
            panic!()
        };
        assert_eq!(answer.trim(), "made it");
        let id = TurnMeta::parse(meta).unwrap().checkpoint.unwrap();
        assert!(prism_core::checkpoint::can_undo(
            root,
            &worker.mode_key,
            &id
        ));
        worker.run(rx.try_recv().unwrap()); // EOF
        assert!(driver.cx.ended.load(Ordering::SeqCst));
        assert_eq!(
            driver.cx.paths.read_state().unwrap().status,
            Status::Stopped
        );
        prism_core::checkpoint::undo(root, &worker.mode_key, &id).unwrap();
        assert!(!root.join("added").exists());
    }

    /// F5: after Undo, the next message tells the model, and the topic file says so after the
    /// undone turn.
    #[test]
    fn undo_is_told_to_the_model_and_kept_in_the_topic() {
        use prism_core::topic_edit::{read_blocks, Block};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        let (_driver, mut worker, _rx) = paused_chat(root);
        let topics = worker.chat.as_mut().unwrap().topics.as_mut().unwrap();
        topics.message_here("make a file");
        let topic = topics.index.current.clone();
        worker.begin_code_turn();
        worker.seen(Event::ToolUse {
            id: "w".into(),
            name: "Write".into(),
            input: serde_json::json!({"file_path":"added.txt","content":"new"}),
        });
        worker.seen(Event::ToolResult {
            id: "w".into(),
            is_error: false,
            preview: String::new(),
            chars: 0,
        });
        std::fs::write(root.join("added.txt"), "new").unwrap();
        worker.seen(Event::Text {
            text: "I made added.txt".into(),
        });
        worker.seen(Event::Done(prism_core::stream::Done {
            session_id: "sid".into(),
            ..Default::default()
        }));
        worker.undo(None);
        assert!(!root.join("added.txt").exists());
        let forced = worker.chat.as_ref().unwrap().forced.join("\n");
        assert!(
            forced.contains("undid") && forced.contains("added.txt"),
            "{forced}"
        );
        let blocks = read_blocks(&worker.ws, &worker.mode_key, &topic);
        let n = blocks.len();
        assert!(
            matches!(&blocks[n - 2], Block::Turn { answer, .. } if answer.contains("I made added.txt")),
            "{blocks:?}"
        );
        assert!(
            matches!(&blocks[n - 1], Block::Note(note) if note.contains("undid") && note.contains("added.txt")),
            "{blocks:?}"
        );
    }

    #[test]
    fn a_replaced_stream_cannot_end_the_new_session() {
        let dir = tempfile::tempdir().unwrap();
        let (driver, mut worker, rx) = paused_chat(dir.path());
        let (handle, wire) = session::new_session();
        let (control, events) = handle.into_parts();
        let pump = worker.watch_session(control, events, 0, true);
        drop(wire.events);
        pump.join().unwrap();
        driver.live.lock().unwrap().gen += 1;
        worker.run(rx.try_recv().unwrap());
        assert!(!driver.cx.ended.load(Ordering::SeqCst));
    }

    #[test]
    fn interrupt_still_reaches_a_session_draining_after_stop() {
        let dir = tempfile::tempdir().unwrap();
        let (mut driver, mut worker, rx) = paused_chat(dir.path());
        let (handle, wire) = session::new_session();
        driver.live.lock().unwrap().control = Some(handle.control());
        driver.control("stop");
        worker.run(rx.try_recv().unwrap());
        driver.control("interrupt");
        assert!(matches!(wire.cmds.try_recv(), Ok(session::Cmd::Close)));
        assert!(matches!(wire.cmds.try_recv(), Ok(session::Cmd::Interrupt)));
    }

    #[test]
    fn a_holder_ends_when_its_folder_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        let live = root.join("live");
        std::fs::create_dir_all(&live).unwrap();
        let paths = Paths { dir: live };
        let cx = Ctx {
            owner: Arc::new(Mutex::new(Some(Owner::claim(&paths).unwrap()))),
            paths: paths.clone(),
            log: Arc::default(),
            state: Arc::new(Mutex::new(State::new("x", ""))),
            ended: Arc::new(AtomicBool::new(false)),
            root: root.clone(),
            gate: Arc::new(Mutex::new(Gate::default())),
        };
        let gone = root.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            std::fs::remove_dir_all(gone).unwrap();
        });
        let start = Instant::now();
        hold(&cx, Nothing, None).unwrap();
        t.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(10));
    }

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
            Path::new("/bin/prism"),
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
    #[cfg(target_os = "linux")]
    #[test]
    fn a_detached_process_that_ends_is_reaped() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        let script = format!("echo $$ > '{}'", pidfile.display());
        spawn_detached(
            Path::new("/bin/sh"),
            &["-c".into(), script.into()],
            dir.path(),
            &dir.path().join("log"),
            None,
        )
        .unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        let pid = loop {
            if let Some(p) = std::fs::read_to_string(&pidfile)
                .ok()
                .and_then(|t| t.trim().parse::<u32>().ok())
            {
                break p;
            }
            assert!(Instant::now() < end, "the detached process did not start");
            std::thread::sleep(TICK);
        };
        // Ended and waited for: no zombie stays behind (`/proc/<pid>` goes away).
        while Path::new(&format!("/proc/{pid}")).exists() && Instant::now() < end {
            std::thread::sleep(TICK);
        }
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        assert!(stat.is_empty(), "the ended process was not reaped: {stat}");
    }

    fn cfg_with_qwen() -> prism_core::config::Config {
        prism_core::config::Config::parse(
            "[models.qwen4]\nbackend = \"pi\"\nprovider = \"lab\"\nmodel = \"qwen4-35b-a3b\"\n",
        )
        .unwrap()
    }

    #[test]
    fn a_model_under_its_entry_name_and_its_id_is_one_model() {
        let c = cfg_with_qwen();
        assert!(same_model(&c, "qwen4", "qwen4-35b-a3b"));
        assert!(same_model(&c, "qwen4", "qwen4"));
        assert!(!same_model(&c, "qwen4", "opus"));
    }

    fn has(args: &[OsString], flag: &str, value: &str) -> bool {
        args.windows(2).any(|w| w[0] == flag && w[1] == value)
    }

    #[test]
    fn a_handover_carries_the_entry_and_no_pin_for_auto() {
        let h = |pin| HandOver {
            id: "s1",
            chat: Some("c1"),
            offsets: (3, 4),
            resume_sid: None,
            pin,
            effort: None,
            note: None,
            rule_asked: None,
        };
        let pi = h(Some("qwen4")).args();
        assert!(has(&pi, "--model", "qwen4"), "{pi:?}");
        assert!(has(&pi, "--routed", "--chat") || pi.iter().any(|a| a == "--routed"));
        let auto = h(None).args();
        assert!(auto.iter().any(|a| a == "--routed"));
        assert!(!auto.iter().any(|a| a == "--model"), "{auto:?}");
        let said_auto = h(Some("auto")).args();
        assert!(!said_auto.iter().any(|a| a == "--model"), "{said_auto:?}");
    }

    #[test]
    fn a_handover_carries_an_open_rule_card() {
        let args = HandOver {
            id: "s1",
            chat: Some("c1"),
            offsets: (3, 4),
            resume_sid: None,
            pin: None,
            effort: None,
            note: None,
            rule_asked: Some(("rule-2", "Answer in two decimals.")),
        }
        .args();
        assert!(
            has(&args, "--rule-asked", "rule-2 Answer in two decimals."),
            "{args:?}"
        );
        assert_eq!(
            rule_asked_arg("rule-2 Answer in two decimals."),
            Some(("rule-2".into(), "Answer in two decimals.".into()))
        );
        assert_eq!(rule_asked_arg("rule-2"), None);
    }

    /// An unanswered "Keep this as a rule?" card must not keep a holder on a replaced program:
    /// it is at rest for a handover (still not quiet for anything else), and the new holder takes
    /// the answer to the same card.
    #[test]
    fn an_open_rule_card_does_not_hold_back_an_update() {
        let dir = tempfile::tempdir().unwrap();
        let (_driver, mut w, _rx) = paused_chat(&dir.path().join("p"));
        w.rule_card("noted\n\nSIGNAL: rule Answer in two decimals.");
        let (id, rule) = w.rule_asked.clone().expect("a rule card");
        assert!(!w.quiet());
        assert!(w.at_rest(), "an open rule card blocked the handover");

        let dir2 = tempfile::tempdir().unwrap();
        let (_driver2, mut next, _rx2) = paused_chat(&dir2.path().join("p"));
        next.carry_rule_card(rule_asked_arg(&format!("{id} {rule}")));
        assert_eq!(next.rule_asked, Some((id.clone(), rule.clone())));
        assert!(next.ask_card("rule", String::new(), &[], None) != id);
        next.choose(&id, "keep");
        assert!(next.rule_asked.is_none());
        let kept = prism_core::memory::read(&next.ws).unwrap();
        assert!(kept.contains("Answer in two decimals."), "{kept}");
    }

    #[test]
    fn a_saved_chat_lists_the_model_its_latest_holder_kept() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::at(dir.path());
        let put = |chat: &str, pin: Option<&str>, updated: u64| {
            let (id, paths) = detached::create(&ws).unwrap();
            let mut s = State::new(&id, "qwen4-35b-a3b");
            s.chat = chat.into();
            s.pin = pin.map(String::from);
            s.updated = updated;
            paths.write_state(&s).unwrap();
        };
        put("pinned", Some("qwen4"), 5);
        put("older", Some("qwen4"), 1);
        put("older", Some(""), 9);
        let pins = pins_with(&ws, &cfg_with_qwen());
        assert_eq!(pins.get("pinned").map(String::as_str), Some("qwen4"));
        assert_eq!(pins.get("older").map(String::as_str), Some(""));
        assert!(!pins.contains_key("none"));
    }

    #[test]
    fn recovery_maps_a_resolved_model_id_back_to_its_entry() {
        let cfg = cfg_with_qwen();
        let mut s = State::new("s1", "qwen4-35b-a3b");
        let (pin, note) = recovered_pin(&cfg, &s);
        assert_eq!(pin.as_deref(), Some("qwen4"));
        assert!(note.is_none());
        // The entry's own name is kept as it is.
        s.model = "qwen4".into();
        assert_eq!(recovered_pin(&cfg, &s).0.as_deref(), Some("qwen4"));
        // An id no entry has is not guessed: Auto, with a line saying so.
        s.model = "claude-haiku-4-5".into();
        let (pin, note) = recovered_pin(&cfg, &s);
        assert!(pin.is_none());
        assert!(note.is_some_and(|n| n.contains("Auto")));
        // Auto stays Auto.
        s.model = String::new();
        assert_eq!(recovered_pin(&cfg, &s), (None, None));
        // A holder that kept the choice is taken at its word, whatever its last turn ran on.
        s.model = "qwen4-35b-a3b".into();
        s.pin = Some(String::new());
        assert_eq!(recovered_pin(&cfg, &s), (None, None));
        s.pin = Some("qwen4".into());
        assert_eq!(recovered_pin(&cfg, &s).0.as_deref(), Some("qwen4"));
    }

    #[test]
    fn a_recovered_pi_chat_is_started_with_the_entry_not_the_id() {
        let cfg = cfg_with_qwen();
        let s = State::new("s1", "qwen4-35b-a3b");
        let (pin, note) = recovered_pin(&cfg, &s);
        let args = HandOver {
            id: "s1",
            chat: Some("new"),
            offsets: (1, 2),
            resume_sid: Some("claude-sid"),
            pin: pin.as_deref(),
            effort: None,
            note: note.as_deref(),
            rule_asked: None,
        }
        .args();
        assert!(has(&args, "--model", "qwen4"), "{args:?}");
        assert!(!args.iter().any(|a| a == "qwen4-35b-a3b"), "{args:?}");
        assert!(args.iter().any(|a| a == "--routed"));
    }
}

/// A holder of a Prism from before holders handed over to an updated program cannot do it
/// itself: the first time someone looks at it (here: the server of the web app or any rpc client)
/// and it is idle, it is replaced by a holder of the program file that is there now, which
/// resumes the same conversation in the same session files. Linux only (where a replaced program
/// shows as deleted); elsewhere, and for a busy holder, nothing happens.
///
/// One takeover at a time (the session's takeover lock; the chat's lock too, so nobody starts
/// another holder for the chat meanwhile). The old holder must be gone before the new one starts
/// (one that is still there after being asked to stop is left as it is), the new one reads on
/// from the first message the old one did not take. Admission waits for
/// readiness under its own deadline, just as for a normal handover.
pub fn update_old_holder(ws: &Workspace, paths: &Paths) {
    #[cfg(target_os = "linux")]
    {
        let old = |s: &State| {
            s.build.is_empty()
                && s.status == Status::Idle
                && !s.is_stale(&detached::settings(ws))
                && s.pid != 0
        };
        if !paths.read_state().is_some_and(|s| old(&s)) {
            return;
        }
        let Ok(Some(_lock)) = detached::lock(&paths.takeover_lock(), Duration::ZERO) else {
            return;
        };
        // Another caller may have done it while this one waited for the lock.
        let Some(s) = paths.read_state().filter(|s| old(s)) else {
            return;
        };
        let _chat_lock = if s.chat.is_empty() {
            None
        } else {
            match detached::lock(&detached::chat_lock(ws, &s.chat), Duration::ZERO) {
                Ok(Some(l)) => Some(l),
                _ => return,
            }
        };
        let Ok(link) = std::fs::read_link(format!("/proc/{}/exe", s.pid)) else {
            return;
        };
        let Some(path) = link
            .to_string_lossy()
            .strip_suffix(" (deleted)")
            .map(PathBuf::from)
        else {
            return;
        };
        if !path.is_file() {
            return;
        }
        // Close admission across the last idle check and process exit. A
        // second caller may have lost the takeover lock and be sending.
        let Ok(Some(guard)) = paths.try_state() else {
            return;
        };
        if !paths
            .read_state()
            .is_some_and(|current| current.same_owner(&s) && old(&current))
            || stop_requested(paths).unwrap_or(true)
        {
            return;
        }
        let _ = Command::new("kill")
            .args(["-TERM", &s.pid.to_string()])
            .status();
        let end = Instant::now() + Duration::from_secs(5);
        while prism_core::runstate::pid_alive(s.pid) && Instant::now() < end {
            std::thread::sleep(TICK);
        }
        if prism_core::runstate::pid_alive(s.pid) {
            // Still there: two holders must never read the same inbox. It keeps the session.
            return;
        }
        let mut s = s;
        s.pid = 0;
        s.status = Status::Starting;
        s.heartbeat = detached::now();
        if let Err(e) = guard.write(&s) {
            eprintln!("{e:#}");
            return;
        }
        let ctl = Tail::from_end(&paths.control()).offset();
        drop(guard);
        let inbox = unread_from(paths);
        let (pin, note) = prism_core::config::Config::load(ws)
            .map(|c| recovered_pin(&c, &s))
            .unwrap_or((None, None));
        let args = HandOver {
            id: &s.id,
            chat: Some(if s.chat.is_empty() { "new" } else { &s.chat }),
            offsets: (inbox, ctl),
            resume_sid: if s.chat.is_empty() {
                Some(&s.session_id)
            } else {
                None
            },
            pin: pin.as_deref(),
            effort: None,
            note: note.as_deref(),
            rule_asked: None,
        }
        .args();
        if let Err(error) = spawn_detached(&path, &args, &ws.root, &paths.log(), None) {
            eprintln!("{error:#}");
            // No holder runs the session now: it is stopped, so every viewer and list sees it
            // ended and the chat is opened again (its conversation resumes by id).
            s.status = Status::Stopped;
            s.updated = detached::now();
            if let Ok(lock) = paths.lock_state() {
                if paths
                    .read_state()
                    .is_some_and(|current| current.same_owner(&s))
                {
                    if let Err(e) = lock.write(&s) {
                        eprintln!("{e:#}");
                    }
                }
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (ws, paths);
}

/// Where a holder that takes over from an old one reads the inbox on: after the last message the
/// old holder took (every message it takes shows as a `user` event with the sender's `cid`). The
/// messages after it, sent with a `cid` it never showed, were not taken and are read again (so are
/// model choices among them, which an old holder does not know). A message without a `cid` cannot
/// be told apart and counts as taken, as before.
#[cfg(target_os = "linux")]
fn unread_from(paths: &Paths) -> u64 {
    let end = Tail::from_end(&paths.inbox()).offset();
    let Ok(inbox) = std::fs::read_to_string(paths.inbox()) else {
        return end;
    };
    let taken: std::collections::HashSet<String> = std::fs::read_to_string(paths.events())
        .unwrap_or_default()
        .lines()
        .filter_map(detached::parse_event_line)
        .filter_map(|(_, e)| match e {
            Event::User { cid: Some(c), .. } => Some(c),
            _ => None,
        })
        .collect();
    let mut at = end;
    let mut start = 0u64;
    let mut lines = Vec::new();
    for l in inbox[..end as usize].split_inclusive('\n') {
        lines.push((start, l));
        start += l.len() as u64;
    }
    for (start, l) in lines.into_iter().rev() {
        // A model choice: an old holder does not know the line, so the new one applies it.
        if detached::inbox_model(l.trim_end()).is_some() {
            at = start;
            continue;
        }
        match detached::inbox_cid(l.trim_end()) {
            Some(c) if !taken.contains(&c) => at = start,
            _ => break,
        }
    }
    at
}

#[cfg(test)]
pub struct TestClock<F>(pub std::cell::Cell<u64>, pub F);

#[cfg(test)]
impl<F: Fn(u64)> Clock for TestClock<F> {
    fn elapsed(&self) -> Duration {
        Duration::from_secs(self.0.get())
    }
    fn pause(&self) {
        self.0.set(self.0.get() + 1);
        (self.1)(self.0.get());
    }
}
