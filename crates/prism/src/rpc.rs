//! `prism rpc`: the one entry point a remote client uses. Newline-delimited JSON-RPC 2.0 on
//! stdin and stdout (see `prism_core::rpc` for the shapes and `docs/REMOTE.md` for the methods).
//! Requests are answered on their own threads, so a streaming `session.attach` or `logs` does not
//! hold up the next request. Nothing here runs a shell; everything arrives as JSON. Nothing but
//! protocol messages may be printed to stdout.

use crate::planrpc;
use crate::projrpc;
use crate::sessions;
use anyhow::Context as _;
use prism_core::claude::cli;
use prism_core::config::Config;
use prism_core::context;
use prism_core::dashboard::{self, Context as DashContext};
use prism_core::detached::{self, Paths};
use prism_core::filesrpc;
use prism_core::registry::Entry;
use prism_core::rpc::{self, ClaudeInfo, ErrorKind, Hello, RpcError, PROTOCOL};
use prism_core::workspace::{check_name, Workspace};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(50);
/// How long `claude auth status` may take before sign-in counts as unknown.
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a sign-in answer is reused (the dashboard asks for many workspaces).
const AUTH_TTL: Duration = Duration::from_secs(60);

type Res = Result<Value, RpcError>;

fn err(kind: ErrorKind, message: impl Into<String>) -> RpcError {
    RpcError::new(kind, message)
}

fn internal(e: impl std::fmt::Display) -> RpcError {
    err(ErrorKind::Internal, format!("{e:#}"))
}

struct Shared {
    out: Mutex<Box<dyn Write + Send>>,
    /// Set when stdin closes or stdout breaks: streams end and the server exits.
    shutdown: AtomicBool,
    /// Open `session.attach` streams by session id, so `session.detach` can end them.
    attaches: Mutex<HashMap<String, Vec<Arc<AtomicBool>>>>,
    auth: Mutex<Option<(Instant, Option<bool>)>>,
    /// One `Reloadable` per workspace of this connection: what `reload` compares against.
    reloaders: Mutex<HashMap<PathBuf, prism_core::reload::Reloadable>>,
    /// Folders a client may browse and add besides the home folder (`prism web --root`).
    roots: Vec<PathBuf>,
    /// When the last `client.note` was written (they are rate-limited).
    note_at: Mutex<Option<Instant>>,
}

impl Shared {
    fn send(&self, msg: &Value) -> bool {
        let mut out = self.out.lock().unwrap();
        let ok = writeln!(out, "{msg}").and_then(|()| out.flush()).is_ok();
        if !ok {
            self.shutdown.store(true, Ordering::SeqCst);
        }
        ok
    }

    fn down(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }

    /// Claude's sign-in, reused for a minute.
    fn signed_in(&self, claude: &ClaudeInfo) -> Option<bool> {
        let mut g = self.auth.lock().unwrap();
        if let Some((at, v)) = *g {
            if at.elapsed() < AUTH_TTL {
                return v;
            }
        }
        let v = claude.path.as_deref().and_then(signed_in);
        *g = Some((Instant::now(), v));
        v
    }
}

/// A request in flight: where to send its notifications.
#[derive(Clone)]
struct Call {
    received: Instant,
    shared: Arc<Shared>,
    id: Value,
    params: Value,
}

impl Call {
    fn starting(&self) {
        self.notify("session.progress", json!({"message": starting()}));
    }

    fn notify(&self, method: &str, mut params: Value) -> bool {
        params["stream"] = self.id.clone();
        self.shared.send(&rpc::notification(method, params))
    }

    fn str(&self, key: &str) -> Result<&str, RpcError> {
        self.params.get(key).and_then(Value::as_str).ok_or_else(|| {
            err(
                ErrorKind::BadParams,
                format!("`{key}` (a string) is required"),
            )
        })
    }

    fn opt_str(&self, key: &str) -> Result<Option<&str>, RpcError> {
        match self.params.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_str()
                .map(Some)
                .ok_or_else(|| err(ErrorKind::BadParams, format!("`{key}` must be a string"))),
        }
    }

    fn opt_u64(&self, key: &str) -> Result<Option<u64>, RpcError> {
        match self.params.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v.as_u64().map(Some).ok_or_else(|| {
                err(
                    ErrorKind::BadParams,
                    format!("`{key}` must be a non-negative number"),
                )
            }),
        }
    }

    fn flag(&self, key: &str, default: bool) -> bool {
        self.params
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(default)
    }

    /// The directory `path` names on this host.
    fn dir(&self) -> Result<PathBuf, RpcError> {
        let dir = rpc::expand_path(self.str("path")?, rpc::home_dir().as_deref())?;
        if !dir.is_dir() {
            return Err(err(
                ErrorKind::BadPath,
                format!("{} is not a directory on this host", dir.display()),
            ));
        }
        Ok(dir)
    }

    /// The workspace at or above `path`. A listed project with no `.prism/` yet is set up here,
    /// the first time it is used; when that fails, the error says why in plain words.
    fn ws(&self) -> Result<Workspace, RpcError> {
        let dir = self.dir()?;
        let ws = projrpc::auto_setup(&dir, &self.shared.roots)
            .map_err(|why| err(ErrorKind::NotInitialised, why))?;
        prism_core::registry::record_local(&ws.root);
        Ok(ws)
    }

    fn session_id(&self) -> Result<&str, RpcError> {
        let id = self.str("id")?;
        check_name(id).map_err(|e| err(ErrorKind::BadParams, format!("{e:#}")))?;
        Ok(id)
    }

    fn session(&self) -> Result<(Workspace, Paths), RpcError> {
        let ws = self.ws()?;
        let id = self.session_id()?;
        let paths = Paths::new(&ws, id).map_err(internal)?;
        if !paths.exists() {
            return Err(err(
                ErrorKind::NotFound,
                format!("no session {id} in {}", detached::live_root(&ws).display()),
            ));
        }
        Ok((ws, paths))
    }
}

/// Run the server on the process's stdin and stdout until the client closes stdin.
pub fn serve() -> anyhow::Result<()> {
    serve_io_in(
        std::io::stdin().lock(),
        Box::new(std::io::stdout()),
        Vec::new(),
    )
}

/// Run the server on any line-oriented byte pipe (stdio, a WebSocket) until the reader ends, with
/// folders besides the home folder that `fs.dirs` and `projects.add` may reach.
pub fn serve_io_in(
    input: impl BufRead,
    out: Box<dyn Write + Send>,
    roots: Vec<PathBuf>,
) -> anyhow::Result<()> {
    let shared = Arc::new(Shared {
        out: Mutex::new(out),
        shutdown: AtomicBool::new(false),
        attaches: Mutex::new(HashMap::new()),
        auth: Mutex::new(None),
        reloaders: Mutex::new(HashMap::new()),
        roots,
        note_at: Mutex::new(None),
    });
    let mut workers = Vec::new();
    // Chain inbox writers in wire order, before scheduling their threads.
    // Independent sessions and streams must never wait on this queue.
    let mut tails: HashMap<(String, String), mpsc::Receiver<bool>> = HashMap::new();
    for line in input.lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                shared.send(&rpc::response_err(
                    &Value::Null,
                    &err(ErrorKind::BadParams, format!("not JSON: {e}")),
                ));
                continue;
            }
        };
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        let Some(method) = msg.get("method").and_then(Value::as_str).map(String::from) else {
            // A response or junk from the client: nothing is waiting for it.
            continue;
        };
        let call = Call {
            received: Instant::now(),
            shared: shared.clone(),
            id,
            params: msg.get("params").cloned().unwrap_or_else(|| json!({})),
        };
        let turn = if matches!(method.as_str(), "session.send" | "session.model") {
            tails.retain(|_, rx| matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
            let key = (
                call.str("path").unwrap_or_default().to_owned(),
                call.str("id").unwrap_or_default().to_owned(),
            );
            let (tx, rx) = mpsc::channel();
            Some((tails.insert(key, rx), tx))
        } else {
            None
        };
        let wants_reply = msg.get("id").is_some();
        workers.retain(|w: &std::thread::JoinHandle<()>| !w.is_finished());
        workers.push(std::thread::spawn(move || {
            let result = if let Some((previous, done)) = turn {
                let left = SEND_LIMIT.saturating_sub(call.received.elapsed());
                let result = if previous.is_some_and(|rx| rx.recv_timeout(left) != Ok(true)) {
                    Err(retry("waiting for earlier input"))
                } else {
                    dispatch(&method, &call)
                };
                let _ = done.send(!matches!(&result, Err(e) if e.kind == ErrorKind::SessionRetry));
                result
            } else {
                dispatch(&method, &call)
            };
            if wants_reply {
                let reply = match result {
                    Ok(v) => rpc::response_ok(&call.id, v),
                    Err(e) => rpc::response_err(&call.id, &e),
                };
                call.shared.send(&reply);
            }
        }));
    }
    shared.shutdown.store(true, Ordering::SeqCst);
    for w in workers {
        let _ = w.join();
    }
    Ok(())
}

fn dispatch(method: &str, c: &Call) -> Res {
    match method {
        "hello" => hello(c),
        "init" => init(c),
        "status" => status(c),
        "sessions" => sessions_list(c),
        "session.start" => session_start(c),
        "session.attach" => session_attach(c),
        "session.detach" => session_detach(c),
        "session.send" => session_send(c),
        "session.control" => session_control(c),
        "session.model" => session_model(c),
        "upload.stage" => upload_stage(c),
        "upload.discard" => upload_discard(c),
        "chats" => chats_list(c),
        "chat.delete" => chat_delete(c),
        "client.note" => client_note(c),
        "chat.info" => chat_info(c),
        "chat.choices" => chat_choices(c),
        "slash.list" => slash_list(c),
        "run" => run(c),
        "logs" => logs(c),
        "context" => context_breakdown(c),
        "runs" => run_records(c),
        "run.state" => run_state(c),
        "run.record" => run_record(c),
        "checkup" => checkup(c),
        "checkup.selftest" => checkup_selftest(c),
        "ws.watch" => ws_watch(c),
        "settings.get" => settings_get(c),
        "settings.set" => settings_set(c),
        "settings.add" => settings_add(c),
        "settings.remove" => settings_remove(c),
        "settings.trust" => settings_trust(c),
        "settings.pin" => settings_pin(c),
        "reload" => reload(c),
        "context.items" => context_items(c),
        "context.item" => context_item(c),
        "files.list" => files_list(c),
        "files.read" => files_read(c),
        "files.search" => files_search(c),
        "git.status" => git_status(c),
        "git.diff" => git_diff(c),
        "git.log" => git_log(c),
        "git.show" => git_show(c),
        "git.uncommitted" => filesrpc::uncommitted(&c.ws()?.root),
        "git.commit_mine" => git_commit_mine(c),
        "plan.list" => plan_list(c),
        "plan.get" => plan_get(c),
        "plan.start" => plan_start(c),
        "plan.send" => plan_send(c),
        "plan.answer" => plan_answer(c),
        "plan.accept" => plan_accept(c),
        "board.get" => board_get(c),
        "cards.act" => cards_act(c),
        "cards.ask" => cards_ask(c),
        "build.start" => build_start(c),
        "build.stop" => build_stop(c),
        "projects.add" => projects_add(c),
        "projects.create" => projects_create(c),
        "projects.kind" => projects_kind(c),
        "projects.remove" => projects_remove(c),
        "fs.dirs" => fs_dirs(c),
        "projects.likely" => projects_likely(c),
        "projects.clone" => projects_clone(c),
        "remote.get" => remote_get(c),
        "remote.set" => remote_set(c),
        "remote.start" => remote_act(c, "start"),
        "remote.stop" => remote_act(c, "stop"),
        "remote.restart" => remote_act(c, "restart"),
        "remote.run" => remote_run(c),
        "remote.code" => remote_code(c),
        "remote.forget" => remote_forget(c),
        "push.get" => push_get(c),
        "push.set" => push_set(c),
        "push.test" => push_test(c),
        "push.forget" => push_forget(c),
        "fallback.get" => fallback_get(c),
        "fallback.set" => fallback_set(c),
        "harnesses.used_set" => harnesses_used_set(c),
        "modelserver.get" => modelserver_get(c),
        "modelserver.test" => modelserver_test(c),
        "modelserver.save" => modelserver_save(c),
        "modelserver.remove" => modelserver_remove(c),
        "updates.check" => updates_check(c),
        "updates.run" => updates_run(c),
        "docmodels.get" => docmodels_get(c),
        "docmodels.set" => docmodels_set(c),
        "docmodels.download" => docmodels_download(c),
        "docmodels.stop" => docmodels_stop(c),
        other => Err(err(
            ErrorKind::UnknownMethod,
            format!("this prism has no method {other:?}"),
        )),
    }
}

// ---- claude ----

/// How `claude` resolves here, by the claude backend's own rules (`[backends.claude] cli` of the
/// workspace when there is one), and whether it runs.
pub fn claude_info(ws: Option<&Workspace>) -> ClaudeInfo {
    let setting = ws
        .and_then(|w| Config::load(w).ok())
        .and_then(|c| c.backends.get("claude").and_then(|b| b.cli.clone()));
    let path = match cli::resolve(setting.as_deref().unwrap_or("latest")) {
        Ok(p) => p,
        Err(e) => {
            return ClaudeInfo {
                path: None,
                version: None,
                error: Some(format!("{e:#}")),
            }
        }
    };
    let run = prism_core::childenv::command(&path)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output();
    let (version, error) = match run {
        Err(e) => (None, Some(format!("{path} is not runnable: {e}"))),
        Ok(o) if !o.status.success() => (None, Some(format!("{path} --version failed"))),
        Ok(o) => (
            Some(
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string(),
            ),
            None,
        ),
    };
    ClaudeInfo {
        path: Some(path),
        version,
        error,
    }
}

/// `loggedIn` from `claude auth status --json`; `None` when it could not be asked in time.
fn signed_in(claude: &str) -> Option<bool> {
    let mut child = prism_core::childenv::command(claude)
        .args(["auth", "status", "--json"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut text);
        let _ = tx.send(text);
    });
    let text = rx.recv_timeout(AUTH_TIMEOUT).ok();
    if text.is_none() {
        let _ = child.kill();
    }
    let _ = child.wait();
    crate::tui::parse_logged_in(&text?)
}

/// Whether sessions here need `claude`: the configured backend is a claude CLI.
fn needs_claude(ws: &Workspace) -> bool {
    Config::load(ws).is_ok_and(|c| prism_core::backend::kind_of(&c, &c.backend) == "claude-cli")
}

fn check_claude(c: &Call, ws: &Workspace) -> Result<(), RpcError> {
    if !needs_claude(ws) {
        return Ok(());
    }
    check_sign_in(c, ws)
}

fn check_sign_in(c: &Call, ws: &Workspace) -> Result<(), RpcError> {
    let info = claude_info(Some(ws));
    if info.version.is_none() {
        return Err(err(
            ErrorKind::ClaudeMissing,
            info.error
                .unwrap_or_else(|| "claude was not found".to_string()),
        ));
    }
    if c.shared.signed_in(&info) == Some(false) {
        return Err(err(
            ErrorKind::NotSignedIn,
            "claude is not signed in on this host; run `claude auth login` there yourself",
        ));
    }
    Ok(())
}

/// Only refuse a message that has not been admitted. Never switch its route.
fn check_chat(
    c: &Call,
    ws: &Workspace,
    model: Option<&str>,
    opening: bool,
) -> Result<(), RpcError> {
    let cfg = Config::load(ws).map_err(internal)?;
    known_model(ws, &cfg, model)?;
    let Some(tool) = prism_core::checkup::chat_tool(&cfg, model) else {
        return Ok(());
    };
    if !prism_core::discovery::installed_for(&cfg, tool.key) {
        let kind = match tool.key {
            "pi" => ErrorKind::PiMissing,
            "codex" => ErrorKind::CodexMissing,
            "opencode" => ErrorKind::OpenCodeMissing,
            _ => ErrorKind::ClaudeMissing,
        };
        return Err(err(kind, tool.instructions()));
    }
    if opening && tool.key == "claude" {
        check_sign_in(c, ws)?;
    }
    Ok(())
}

/// A model name its backend does not offer is refused here, in plain words, before it reaches
/// the chat (where it would start a new conversation only to fail).
fn known_model(ws: &Workspace, cfg: &Config, model: Option<&str>) -> Result<(), RpcError> {
    match model {
        Some(m) if prism_core::models::chat_model_known(cfg, m) == Some(false) => Err(err(
            ErrorKind::BadParams,
            prism_core::templates::message(Some(ws), "chat_model_unknown", &[("model", m.trim())]),
        )),
        _ => Ok(()),
    }
}

/// [`known_model`] with the workspace's settings.
fn check_model(ws: &Workspace, model: &str) -> Result<(), RpcError> {
    let cfg = Config::load(ws).map_err(internal)?;
    known_model(ws, &cfg, Some(model))
}

// ---- methods ----

fn hello(c: &Call) -> Res {
    if let Some(p) = c.opt_u64("protocol")? {
        if p != u64::from(PROTOCOL) {
            return Err(err(
                ErrorKind::Version,
                format!("this prism speaks protocol {PROTOCOL}, the client asked for {p}"),
            ));
        }
    }
    let ws = c.opt_str("path")?.and_then(|p| {
        let dir = rpc::expand_path(p, rpc::home_dir().as_deref()).ok()?;
        Workspace::find(&dir).ok()
    });
    let claude = claude_info(ws.as_ref());
    let logged_in = if c.flag("signin", true) && claude.version.is_some() {
        c.shared.signed_in(&claude)
    } else {
        None
    };
    serde_json::to_value(Hello {
        protocol: PROTOCOL,
        version: env!("CARGO_PKG_VERSION").to_string(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        prism_path: detached::running_exe().map_or_else(String::new, |p| p.display().to_string()),
        claude,
        logged_in,
    })
    .map_err(internal)
}

fn init(c: &Call) -> Res {
    let dir = c.dir()?;
    let created = prism_core::init::init(&dir).map_err(internal)?;
    prism_core::registry::record_local(&dir);
    Ok(json!({
        "created": created.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "already_initialised": created.is_empty(),
    }))
}

fn status(c: &Call) -> Res {
    let ws = match c.ws() {
        Ok(ws) => ws,
        // Not set up (and it could not be): the folder's summary, saying so and why.
        Err(e) if e.kind == ErrorKind::NotInitialised => {
            let dir = c.dir()?;
            let summary = dashboard::summary_with(
                &Entry::local(dir.display().to_string()),
                &DashContext::default(),
            );
            let mut v = serde_json::to_value(summary).map_err(internal)?;
            v["kind"] = json!("app");
            v["setup"] = json!(false);
            v["setup_error"] = json!(e.message);
            return Ok(v);
        }
        Err(e) => return Err(e),
    };
    let signed_in = if needs_claude(&ws) {
        let info = claude_info(Some(&ws));
        info.version
            .as_ref()
            .and_then(|_| c.shared.signed_in(&info))
    } else {
        None
    };
    let cx = DashContext {
        signed_in,
        ..DashContext::default()
    };
    let summary = dashboard::summary_with(&Entry::local(ws.root.display().to_string()), &cx);
    let mut v = serde_json::to_value(summary).map_err(internal)?;
    let chat = prism_core::config::Config::load(&ws).is_ok_and(|cfg| cfg.project.is_chat());
    v["kind"] = json!(if chat { "chat" } else { "app" });
    v["setup"] = json!(true);
    // A folder of repos that is not one itself: builds, runs and Changes work per repo.
    let inner = prism_core::gitguard::inner_repos(&ws.root);
    if !inner.is_empty() {
        v["inner_repos"] = inner
            .iter()
            .map(|p| {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned());
                json!({ "name": name, "path": p.display().to_string() })
            })
            .collect();
    }
    Ok(v)
}

fn sessions_list(c: &Call) -> Res {
    let ws = c.ws()?;
    Ok(json!({ "sessions": sessions::rows(&ws) }))
}

/// `effort` of a request: one of the levels Claude Code takes, or empty for its default.
fn effort_param(c: &Call) -> Result<Option<&str>, RpcError> {
    let e = c.opt_str("effort")?;
    if let Some(e) = e {
        if !e.is_empty() && !prism_core::settings::is_level(e) {
            return Err(err(
                ErrorKind::BadParams,
                format!(
                    "`effort` is empty, one of {} or a pi thinking level ({})",
                    prism_core::settings::EFFORTS.join(", "),
                    prism_core::settings::PI_THINKING.join(", ")
                ),
            ));
        }
    }
    Ok(e)
}

/// `chat` of a request: `new`, or a saved chat of the workspace.
fn chat_param<'a>(c: &'a Call, ws: &Workspace) -> Result<Option<&'a str>, RpcError> {
    let Some(chat) = c.opt_str("chat")? else {
        return Ok(None);
    };
    if chat != "new" {
        check_name(chat).map_err(|e| err(ErrorKind::BadParams, format!("{e:#}")))?;
        if prism_core::topics::Index::load(ws, chat).is_none() {
            return Err(err(ErrorKind::NotFound, format!("no chat {chat}")));
        }
    }
    Ok(Some(chat))
}

const SEND_LIMIT: Duration = Duration::from_secs(12);
const PROGRESS: Duration = Duration::from_secs(2);

fn retry(reason: impl std::fmt::Display) -> RpcError {
    err(ErrorKind::SessionRetry, format!("{reason:#}"))
}

fn starting() -> String {
    prism_core::templates::message(None, "session_starting", &[])
}

fn ended() -> RpcError {
    err(
        ErrorKind::SessionEnded,
        prism_core::templates::message(None, "session_ended", &[]),
    )
}

fn session_start(c: &Call) -> Res {
    // Preflight and spawning can themselves block. Charge them to the same
    // clock as the opener, even if an external program stops responding.
    let (tx, rx) = mpsc::channel();
    let request = c.clone();
    std::thread::spawn(move || {
        let _ = tx.send(open_session(&request));
    });
    let until = |limit: Duration| rx.recv_timeout(limit.saturating_sub(c.received.elapsed()));
    match until(PROGRESS) {
        Ok(result) => return result,
        Err(mpsc::RecvTimeoutError::Disconnected) => return Err(retry("startup worker stopped")),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            c.starting();
        }
    }
    until(sessions::START_LIMIT).unwrap_or_else(|_| Err(retry("startup timed out, see holder.log")))
}

fn open_session(c: &Call) -> Res {
    let ws = c.ws()?;
    let model = c.opt_str("model")?;
    let effort = effort_param(c)?;
    let chat = chat_param(c, &ws)?;
    // Check the same choice the holder will start with, including a reopened chat's pin.
    let pinned = match (model, chat) {
        (None, Some(id)) if id != "new" => sessions::chat_pin(&ws, id),
        _ => None,
    };
    let model = model.or(pinned.as_deref());
    check_chat(c, &ws, model, true)?;
    let id = sessions::start_in(
        &ws,
        Some(&c.received),
        &sessions::StartOpts {
            model,
            effort,
            routed: c.flag("routed", false),
            chat,
        },
    )
    .map_err(retry)?;
    Ok(json!({ "id": id }))
}

/// The chat's model and effort from its next message on (a routed holder restarts its session
/// with `--resume` when they differ from what it runs).
fn session_model(c: &Call) -> Res {
    let (ws, paths) = c.session()?;
    sessions::update_old_holder(&ws, &paths);
    let model = c.opt_str("model")?.unwrap_or("auto");
    let effort = effort_param(c)?;
    check_model(&ws, model)?;
    let (_lock, state) = accepting_input(&ws, &paths, &c.received, || c.starting())?;
    // In the inbox, in order with the messages: a choice sent before a message applies to it,
    // one sent after it applies from the next one.
    require_choices(&state)?;
    paths.set_model(model, effort).map_err(retry)?;
    Ok(json!({ "ok": true }))
}

/// The saved chats of the workspace that have a message, most recently used first: a title (the
/// chat's first topic), when it was last used, what it cost, and the live session running it.
/// The first thing the person said in a holder's event log (not a slash command).
fn first_message(ws: &Workspace, id: &str) -> Option<String> {
    let file = std::fs::File::open(Paths::new(ws, id).ok()?.events()).ok()?;
    std::io::BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .take(400)
        .find_map(|l| {
            let v: Value = serde_json::from_str(&l).ok()?;
            let e = v.get("event")?;
            (e.get("type")? == "user")
                .then(|| e.get("text")?.as_str().map(str::to_string))
                .flatten()
        })
        .filter(|t| !t.trim().is_empty() && !t.starts_with('/'))
}

/// A chat title from its first message: the first line, cut at 40 characters.
fn title_of(t: &str) -> String {
    let line = t.lines().next().unwrap_or("").trim();
    if line.chars().count() > 40 {
        format!("{}…", line.chars().take(40).collect::<String>())
    } else {
        line.to_string()
    }
}

fn chats_list(c: &Call) -> Res {
    let ws = c.ws()?;
    let records = prism_core::stats::load(&ws, None).unwrap_or_default();
    let cfg = detached::settings(&ws);
    // A chat runs in at most one holder; several chats of a folder may be live at once.
    let live: HashMap<String, (String, &'static str, Option<String>)> = detached::list(&ws)
        .into_iter()
        .filter(|s| !s.chat.is_empty() && !s.status.is_over() && !s.is_gone(&cfg))
        .map(|s| {
            (
                s.chat.clone(),
                (s.id.clone(), s.status.name(), s.limit.clone()),
            )
        })
        .collect();
    // A chat whose holder died before its record filled has no messages: they come back from
    // Claude's transcript of its session; where there is none, a holder's first message is the title.
    let topics_cfg = prism_core::config::Config::load(&ws).ok().map(|c| c.topics);
    let all = prism_core::topics::Index::all(&ws);
    let mut orphans: HashMap<String, String> = HashMap::new();
    let all = if all
        .iter()
        .any(|i| i.threads.iter().all(|t| t.messages.is_empty()))
    {
        let held = detached::list(&ws);
        let mut seeded = false;
        for i in all
            .iter()
            .filter(|i| i.threads.iter().all(|t| t.messages.is_empty()))
        {
            if let Some(cfg) = &topics_cfg {
                if prism_core::topics::Topics::seed_from_transcript(&ws, cfg, &i.chat) {
                    seeded = true;
                    continue;
                }
            }
            let first = held
                .iter()
                .filter(|s| s.chat == i.chat)
                .find_map(|s| first_message(&ws, &s.id));
            if let Some(t) = first {
                orphans.insert(i.chat.clone(), title_of(&t));
            }
        }
        if seeded {
            prism_core::topics::Index::all(&ws)
        } else {
            all
        }
    } else {
        all
    };
    // The model choice each chat's latest holder had: what will answer when it opens.
    let pins = sessions::chat_pins(&ws);
    let chats: Vec<Value> = all
        .into_iter()
        .filter(|i| {
            orphans.contains_key(&i.chat) || i.threads.iter().any(|t| !t.messages.is_empty())
        })
        .map(|i| {
            let sessions: Vec<&str> = i
                .threads
                .iter()
                .map(|t| t.session.as_str())
                .filter(|s| !s.is_empty())
                .collect();
            let cost: f64 = records
                .iter()
                .filter(|r| sessions.contains(&r.session_id.as_str()))
                .map(|r| r.cost_usd)
                .sum();
            let topics = i.threads.iter().filter(|t| !t.messages.is_empty()).count();
            json!({
                "id": i.chat,
                "title": orphans.get(&i.chat).cloned().unwrap_or_else(|| i.name()),
                "last_used": i.last_used(),
                "cost_usd": cost,
                "topics": topics,
                // Its topics with something said, for `@` references (`<chat>/<id>`).
                "threads": i.threads.iter().filter(|t| !t.messages.is_empty())
                    .map(|t| json!({ "id": t.id, "label": t.label }))
                    .collect::<Vec<_>>(),
                "session": live.get(&i.chat).map(|l| &l.0),
                // The chat's model choice (`""`: Auto); absent when no holder of it is known.
                "model": pins.get(&i.chat),
                // running: answering now; idle: open and waiting; none: not open anywhere.
                // held: idle, and its harness said it is out of tokens (`limit` has the reset words).
                "state": match live.get(&i.chat).map(|l| (l.1, l.2.is_some())) {
                    Some(("working", _)) | Some(("starting", _)) => "running",
                    Some((_, true)) => "held",
                    Some(_) => "idle",
                    None => "none",
                },
                "limit": live.get(&i.chat).and_then(|l| l.2.as_ref()),
            })
        })
        .collect();
    let mut chats = chats;
    // A live session started without a saved chat still is a conversation: listed as a chat
    // of its own (`live:<session>`), titled by its first message, and opened by attaching.
    for s in detached::list(&ws)
        .into_iter()
        .filter(|s| s.chat.is_empty() && !s.status.is_over() && !s.is_gone(&cfg))
    {
        let title = match first_message(&ws, &s.id) {
            Some(t) => title_of(&t),
            None => format!(
                "Chat started {}",
                prism_core::text::local_iso(s.started)
                    .get(11..16)
                    .unwrap_or("")
            ),
        };
        chats.push(json!({
            "id": format!("live:{}", s.id),
            "title": title,
            "last_used": s.updated,
            "cost_usd": 0.0,
            "topics": 1,
            "threads": [],
            "session": s.id,
            "unsaved": true,
            "state": match s.status.name() {
                "working" | "starting" => "running",
                _ if s.limit.is_some() => "held",
                _ => "idle",
            },
            "limit": s.limit,
        }));
    }
    Ok(json!({ "chats": chats }))
}

/// Delete a saved chat and its topic files; a session running it is stopped first.
fn chat_delete(c: &Call) -> Res {
    let ws = c.ws()?;
    let chat = c.str("chat")?;
    check_name(chat).map_err(|e| err(ErrorKind::BadParams, format!("{e:#}")))?;
    if prism_core::topics::Index::load(&ws, chat).is_none() {
        return Err(err(ErrorKind::NotFound, format!("no chat {chat}")));
    }
    for s in detached::list(&ws)
        .into_iter()
        .filter(|s| s.chat == chat && !s.status.is_over())
    {
        sessions::stop_in(&ws, &s.id).map_err(internal)?;
    }
    let cfg = Config::load(&ws).map_err(internal)?;
    prism_core::topic_edit::Editor::new(&ws, &cfg.topics)
        .delete_chat(chat)
        .map_err(internal)?;
    Ok(json!({ "ok": true }))
}

/// What a saved chat has to do with files and other topics, across all its topics: the files
/// its edit and write tool calls changed (project-relative; ones outside the project are left
/// out), the files sent with its messages, and the topics of other chats it points to. A chat
/// that is not saved (`new`, `live:<session>`) has none yet.
/// The most the client-note log keeps; past it notes are dropped.
const NOTE_LOG_MAX: u64 = 256 * 1024;

/// One short line from a web page that hit a stall (a call that timed out, a link that did not
/// answer): only the kind of event, its method, and ages and states as numbers, never text. Kept
/// in `web-client.log` of the state folder, at most one a second and 256 KiB in all.
fn client_note(c: &Call) -> Res {
    // A liveness check from a page that is waking up: answered, not logged.
    if c.opt_str("kind")? == Some("ping") {
        return Ok(json!({ "ok": true }));
    }
    {
        let mut at = c.shared.note_at.lock().unwrap();
        if at.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return Ok(json!({ "ok": false }));
        }
        *at = Some(Instant::now());
    }
    let word = |v: &str| -> String {
        v.chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
            .take(32)
            .collect()
    };
    let mut line = format!(
        "{} kind={}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        word(c.opt_str("kind")?.unwrap_or("?"))
    );
    if let Some(m) = c.opt_str("method")? {
        line.push_str(&format!(" method={}", word(m)));
    }
    for key in ["age_ms", "idle_ms", "ready", "outbox"] {
        if let Some(n) = c.params.get(key).and_then(Value::as_u64) {
            line.push_str(&format!(" {key}={}", n.min(1_000_000_000)));
        }
    }
    for key in ["visible", "standalone", "up"] {
        if let Some(b) = c.params.get(key).and_then(Value::as_bool) {
            line.push_str(&format!(" {key}={b}"));
        }
    }
    let file = prism_core::registry::state_dir().join("web-client.log");
    if std::fs::metadata(&file).is_ok_and(|m| m.len() > NOTE_LOG_MAX) {
        return Ok(json!({ "ok": false }));
    }
    prism_core::statefile::append(&file, &line).map_err(internal)?;
    Ok(json!({ "ok": true }))
}

fn chat_info(c: &Call) -> Res {
    let ws = c.ws()?;
    let chat = c.str("chat")?;
    let empty = || Ok(json!({ "changed": [], "shared": [], "refs": [] }));
    if check_name(chat).is_err() {
        return empty();
    }
    let Some(idx) = prism_core::topics::Index::load(&ws, chat) else {
        return empty();
    };
    let rel = |p: &str| -> Option<String> {
        let path = Path::new(p);
        let r = if path.is_absolute() {
            path.strip_prefix(&ws.root).ok()?.to_path_buf()
        } else {
            path.to_path_buf()
        };
        let r = r.display().to_string().replace('\\', "/");
        let r = r.strip_prefix("./").unwrap_or(&r).to_string();
        (!r.is_empty() && !r.split('/').any(|s| s == "..")).then_some(r)
    };
    let push = |list: &mut Vec<String>, f: String| {
        list.retain(|x| x != &f);
        list.push(f);
    };
    let (mut changed, mut shared) = (Vec::new(), Vec::new());
    for t in &idx.threads {
        for f in t.changed.iter().filter_map(|f| rel(f)) {
            push(&mut changed, f);
        }
        for b in prism_core::topic_edit::read_blocks(&ws, chat, &t.id) {
            if let prism_core::topic_edit::Block::Turn { user, .. } = b {
                // Each line that names an attached file (`@` reference lines may come first).
                for line in user.lines() {
                    let (files, _) = prism_core::modes::split_attachments(Some(&ws), line);
                    for f in files.iter().filter_map(|f| rel(f)) {
                        push(&mut shared, f);
                    }
                }
            }
        }
    }
    let refs: Vec<Value> = idx
        .imported
        .iter()
        .filter_map(|r| {
            let (other, thread) = r.split_once('/')?;
            let o = prism_core::topics::Index::load(&ws, other)?;
            let t = o.threads.iter().find(|t| t.id == thread)?;
            Some(json!({ "ref": r, "label": t.label, "chat": o.name() }))
        })
        .collect();
    Ok(json!({ "changed": changed, "shared": shared, "refs": refs }))
}

/// What a chat's Model and effort picker offers.
fn chat_choices(c: &Call) -> Res {
    let ws = c.ws()?;
    let choices =
        prism_core::settings::choices_for(&ws, c.opt_str("harness")?, c.flag("refresh", false))
            .map_err(internal)?;
    serde_json::to_value(choices).map_err(internal)
}

/// The slash commands of `prompts/commands.md` that match what is typed after `/` (all for an
/// empty query), best first, the way the chat windows' popup lists them.
fn slash_list(c: &Call) -> Res {
    let ws = c.ws()?;
    let cmds = prism_core::slash::all(Some(&ws));
    let query = c.opt_str("query")?.unwrap_or("");
    let list: Vec<Value> = prism_core::slash::matching(&cmds, query)
        .into_iter()
        .map(|k| {
            json!({
                "name": k.name,
                "category": k.category(),
                "args": k.args,
                "about": k.about,
                "completion": prism_core::slash::completion(k),
            })
        })
        .collect();
    Ok(json!({ "commands": list }))
}

fn session_attach(c: &Call) -> Res {
    let (_, paths) = c.session()?;
    if let Ok(ws) = c.ws() {
        sessions::update_old_holder(&ws, &paths);
    }
    let sid = c.session_id()?.to_string();
    let from = c.opt_u64("from_seq")?.unwrap_or(0);
    let detach = Arc::new(AtomicBool::new(false));
    c.shared
        .attaches
        .lock()
        .unwrap()
        .entry(sid.clone())
        .or_default()
        .push(detach.clone());
    let mut tail = paths.event_tail(from);
    // Count as a viewer while attached, and tell this client how many there are.
    let viewer = paths.watch();
    let (mut beat, mut shown) = (Instant::now(), None);
    // The model choice the holder keeps (`""`: Auto), told on attaching and whenever it changes,
    // so every viewer's picker shows what will answer.
    let mut shown_pin: Option<String> = None;
    let ws = c.ws().ok();
    let mut looked = Instant::now();
    let mut sync = c.flag("sync", false);
    // The holder ended after `over` was read: its last events go out first.
    let mut ended = false;
    // Whether the last turn event sent says the turn is over. A turn's end is logged before the
    // state file says Idle, so a viewer syncing in between must not be told it is still busy.
    let mut turn_over = false;
    let end = loop {
        if beat.elapsed() >= Duration::from_secs(2) {
            beat = Instant::now();
            viewer.beat();
        }
        let now = paths.read_state().map_or(1, |s| s.viewers.max(1));
        if shown != Some(now) {
            shown = Some(now);
            if !c.notify("session.viewers", json!({ "id": sid, "viewers": now })) {
                return Ok(json!({ "end": "closed" }));
            }
        }
        if let Some(pin) = paths.read_state().and_then(|s| s.pin) {
            let pin = if pin == "auto" { String::new() } else { pin };
            if shown_pin.as_deref() != Some(pin.as_str()) {
                if !c.notify("session.model", json!({ "id": sid, "model": pin })) {
                    return Ok(json!({ "end": "closed" }));
                }
                shown_pin = Some(pin);
            }
        }
        if c.shared.down() {
            break "closed";
        }
        if detach.load(Ordering::SeqCst) {
            break "detached";
        }
        let over = ended || paths.read_state().is_some_and(|s| s.status.is_over());
        let lines = tail.read_batch(&paths.events());
        let quiet = lines.is_empty();
        for line in lines {
            let Ok(rec) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let (Some(seq), Some(event)) =
                (rec.get("seq").and_then(Value::as_u64), rec.get("event"))
            else {
                continue;
            };
            if seq <= from {
                continue;
            }
            match event.get("type").and_then(Value::as_str) {
                Some("done" | "interrupted") => turn_over = true,
                Some("user") => turn_over = false,
                _ => {}
            }
            if !c.notify(
                "session.event",
                json!({ "id": sid, "seq": seq, "event": event }),
            ) {
                return Ok(json!({ "end": "closed" }));
            }
        }
        if !quiet {
            continue;
        }
        // History is out (it may take several batches): a viewer can now separate it from live
        // actions (e.g. opening a branch).
        if std::mem::take(&mut sync) {
            let busy = paths
                .read_state()
                .is_some_and(|s| s.status == detached::Status::Working)
                && !turn_over;
            if !c.notify("session.synced", json!({"id":sid,"busy":busy})) {
                return Ok(json!({"end":"closed"}));
            }
        }
        if over {
            break "stopped";
        }
        // A holder that died says nothing more: the viewer is told, once its last events are out.
        // One that stopped since `over` was read ended as it should.
        if looked.elapsed() >= Duration::from_secs(1) {
            looked = Instant::now();
            match ws.as_ref().and_then(|ws| holder_ended(ws, &paths)) {
                Some(Ended::Died) => break "gone",
                Some(Ended::Stopped) => {
                    ended = true;
                    continue;
                }
                None => {}
            }
        }
        std::thread::sleep(TICK);
    };
    if let Some(v) = c.shared.attaches.lock().unwrap().get_mut(&sid) {
        v.retain(|f| !Arc::ptr_eq(f, &detach));
    }
    Ok(json!({ "end": end }))
}

#[derive(Debug, PartialEq)]
enum Ended {
    /// Its holder stopped (or was found dead before): the session's last events say how.
    Stopped,
    /// This look found its holder dead.
    Died,
}

/// Whether the session an attached viewer watches has ended; `None`: it runs, or cannot be told.
fn holder_ended(ws: &Workspace, paths: &Paths) -> Option<Ended> {
    match observe(ws, paths) {
        Holder::Died => Some(Ended::Died),
        Holder::Terminal => Some(Ended::Stopped),
        Holder::Starting | Holder::Live(..) | Holder::Unknown(_) => None,
    }
}

fn session_detach(c: &Call) -> Res {
    let id = c.session_id()?;
    let mut n = 0;
    if let Some(v) = c.shared.attaches.lock().unwrap().get(id) {
        for f in v {
            f.store(true, Ordering::SeqCst);
            n += 1;
        }
    }
    Ok(json!({ "detached": n }))
}

fn require_choices(state: &detached::State) -> Result<(), RpcError> {
    if !state.message_choices {
        return Err(err(
            ErrorKind::Version,
            "This session cannot switch models.",
        ));
    }
    Ok(())
}

/// A file for the next message, as bytes in `data` (base64): staged exactly as the web's upload
/// does, and the path to send with the message comes back.
fn upload_stage(c: &Call) -> Res {
    let ws = c.ws()?;
    let name = c.str("name")?;
    let data = prism_core::rpc::b64_decode(c.str("data")?)
        .ok_or_else(|| err(ErrorKind::BadParams, "`data` is not base64"))?;
    let path = prism_core::attachments::stage(&ws, name, &data)
        .map_err(|e| err(ErrorKind::BadParams, prism_core::attachments::failure(&e)))?;
    Ok(
        json!({ "path": path, "name": path.rsplit('/').next().unwrap_or_default(), "size": data.len() }),
    )
}

fn upload_discard(c: &Call) -> Res {
    let ws = c.ws()?;
    prism_core::attachments::discard(&ws, c.str("file")?).map_err(|_| {
        err(
            ErrorKind::NotFound,
            prism_core::attachments::words("attach_failed"),
        )
    })?;
    Ok(json!({ "ok": true }))
}

fn session_send(c: &Call) -> Res {
    let mut opts: prism_core::modes::SendOpts =
        serde_json::from_value(c.params.clone()).map_err(|e| {
            err(
                ErrorKind::BadParams,
                format!("profile, web, mcp, refs or files: {e}"),
            )
        })?;
    // A staged upload needs the admitted holder's chat id. Keep the ordinary
    // fast path (including large messages) outside the publication lock.
    let managed =
        |f: &str| f.starts_with(".prism/uploads/draft-") || prism_core::attachments::stored(f);
    let root = c.ws()?.root;
    for f in opts.files.iter().filter(|f| !managed(f)) {
        let path = filesrpc::confine(&root, f)?;
        let base = root.canonicalize().map_err(retry)?;
        if !path.is_file()
            || path.starts_with(base.join(".prism/chats"))
            || path
                .strip_prefix(base.join(".prism/uploads"))
                .ok()
                .and_then(|p| p.iter().next())
                .is_some_and(|id| id.to_string_lossy().starts_with("draft-"))
        {
            return Err(err(
                ErrorKind::BadPath,
                prism_core::attachments::words("attach_failed"),
            ));
        }
    }
    let (ws, paths) = c.session()?;
    sessions::update_old_holder(&ws, &paths);
    // Attached files may go alone, without words.
    let text = c.opt_str("text")?.unwrap_or("");
    if text.trim().is_empty() && opts.files.is_empty() {
        return Err(err(ErrorKind::BadParams, "`text` is empty"));
    }
    let requested = (c.opt_str("model")?, effort_param(c)?);
    if requested.0.is_some() && !text.starts_with('/') {
        // A viewer may have switched the picker since this chat started.
        // Check before claiming any staged uploads or taking the inbox lock.
        check_chat(c, &ws, requested.0, false)?;
    }
    let cid = c.opt_str("cid")?;
    let pending = if opts.files.iter().any(|f| managed(f)) {
        None
    } else {
        Some(paths.prepare_send(text, cid, &opts).map_err(retry)?)
    };
    let (lock, state) = accepting_input(&ws, &paths, &c.received, || c.starting())?;
    let choice = match requested {
        (None, None) => None,
        // The browser repeats its picker on every send. Older holders can
        // keep their current choice, but cannot apply a different one.
        (model, _) if !state.message_choices && matches!(model, None | Some("" | "auto")) => None,
        (Some(model), _)
            if !state.message_choices && model == state.pin.as_deref().unwrap_or(&state.model) =>
        {
            None
        }
        (model, effort) => {
            require_choices(&state)?;
            Some((model.unwrap_or("auto"), effort))
        }
    };
    let pending = match pending {
        Some(p) => p,
        None => {
            let owner = if state.chat.is_empty() {
                &state.id
            } else {
                &state.chat
            };
            for f in opts.files.iter_mut().filter(|f| managed(f)) {
                *f = prism_core::attachments::claim(&ws, owner, f).map_err(|_| {
                    err(
                        ErrorKind::BadPath,
                        prism_core::attachments::words("attach_failed"),
                    )
                })?;
            }
            paths.prepare_send(text, cid, &opts).map_err(retry)?
        }
    };
    pending.append(choice).map_err(retry)?;
    drop(lock);
    Ok(json!({ "ok": true }))
}

enum Holder<'a> {
    Starting,
    Live(detached::StateLock<'a>, Box<detached::State>),
    /// The session ended (its holder stopped, or one found it dead before).
    Terminal,
    /// This look found its holder dead and closed the session.
    Died,
    Unknown(anyhow::Error),
}

// A process probe may itself start another program. Do it outside the
// publication lock and validate the snapshot again before acting on it.
fn inspect<'a>(
    paths: &'a Paths,
    cfg: &prism_core::config::DetachedConfig,
    confirm: bool,
) -> anyhow::Result<Holder<'a>> {
    let first = paths.try_state()?.context("session state is busy")?;
    let before = paths.load_state()?;
    anyhow::ensure!(
        paths.dir.file_name() == Some(before.id.as_ref()),
        "wrong session id"
    );
    drop(first);
    let dead = !before.status.is_over()
        && before.pid != 0
        && !prism_core::runstate::probe_pid(before.pid).context("checking holder process")?;
    let lock = paths.try_state()?.context("session state is busy")?;
    let mut s = paths.load_state()?;
    if s.status.is_over() {
        return Ok(Holder::Terminal);
    }
    if !s.same_owner(&before) {
        return Ok(Holder::Starting);
    }
    // A zero pid is a handover reservation, never a live owner. Only an
    // expired reservation can be closed after the observation grace period.
    if dead || (s.pid == 0 && s.status == detached::Status::Starting && s.is_stale(cfg)) {
        if !confirm {
            return Ok(Holder::Starting);
        }
        s.status = detached::Status::Stopped;
        s.updated = detached::now();
        lock.write(&s)?;
        return Ok(Holder::Died);
    }
    if s.is_stale(cfg) {
        anyhow::bail!("stale heartbeat from process {}", s.pid);
    }
    if s.status == detached::Status::Starting {
        return Ok(Holder::Starting);
    }
    anyhow::ensure!(s.pid != 0, "missing holder pid");
    Ok(Holder::Live(lock, Box::new(s)))
}

fn observe<'a>(ws: &Workspace, paths: &'a Paths) -> Holder<'a> {
    let cfg = detached::settings(ws);
    observe_until(paths, &cfg, &Instant::now(), PROGRESS)
}

fn observe_until<'a>(
    paths: &'a Paths,
    cfg: &prism_core::config::DetachedConfig,
    clock: &dyn sessions::Clock,
    limit: Duration,
) -> Holder<'a> {
    loop {
        let last = clock.elapsed() >= limit;
        let holder =
            inspect(paths, cfg, clock.elapsed() >= PROGRESS).unwrap_or_else(Holder::Unknown);
        if last || matches!(holder, Holder::Live(..) | Holder::Terminal | Holder::Died) {
            return holder;
        }
        clock.pause();
    }
}

fn accepting<'a>(
    ws: &Workspace,
    paths: &'a Paths,
) -> Result<(detached::StateLock<'a>, detached::State), RpcError> {
    admission(observe(ws, paths))
}

fn admission(holder: Holder<'_>) -> Result<(detached::StateLock<'_>, detached::State), RpcError> {
    match holder {
        Holder::Live(lock, state) => Ok((lock, *state)),
        Holder::Terminal | Holder::Died => Err(ended()),
        Holder::Starting => Err(retry(starting())),
        Holder::Unknown(e) => Err(retry(e)),
    }
}

// Stop takes the same lock. Leave interrupts available while work finishes.
fn accepting_input<'a>(
    ws: &Workspace,
    paths: &'a Paths,
    clock: &dyn sessions::Clock,
    progress: impl FnOnce(),
) -> Result<(detached::StateLock<'a>, detached::State), RpcError> {
    let cfg = detached::settings(ws);
    let first = observe_until(paths, &cfg, clock, PROGRESS);
    let holder = match first {
        Holder::Starting | Holder::Unknown(_) => {
            // An atomic snapshot is enough for a progress hint. Only the
            // locked observation below can admit input.
            if paths
                .read_state()
                .is_some_and(|s| s.status == detached::Status::Starting)
            {
                progress();
            }
            admission(observe_until(paths, &cfg, clock, SEND_LIMIT))?
        }
        other => admission(other)?,
    };
    if clock.elapsed() >= SEND_LIMIT {
        return Err(retry("input wait timed out"));
    }
    if sessions::stop_requested(paths).map_err(retry)? {
        return Err(ended());
    }
    Ok(holder)
}

fn session_control(c: &Call) -> Res {
    let (ws, paths) = c.session()?;
    match c.str("cmd")? {
        "topic" | "refresh_topics" => {
            let cmd = c.str("cmd")?;
            let value = if cmd == "topic" {
                let choice: prism_core::topics::CardChoice =
                    serde_json::from_value(c.params["choice"].clone())
                        .map_err(|e| err(ErrorKind::BadParams, e.to_string()))?;
                json!({"choice":choice, "message":c.str("message")?})
            } else {
                json!(c.opt_str("pin")?)
            };
            let _holder = accepting_input(&ws, &paths, &c.received, || c.starting())?;
            paths.ordered_control(cmd, value).map_err(internal)?;
            Ok(json!({"ok":true}))
        }
        "interrupt" => {
            let (_lock, state) = accepting(&ws, &paths)?;
            if state.message_choices && c.flag("ordered", false) {
                paths
                    .ordered_control("interrupt", Value::Null)
                    .map_err(internal)?;
            } else {
                paths.command("interrupt").map_err(internal)?;
            }
            Ok(json!({ "ok": true }))
        }
        // The chat's effort from its next message on, in order with the messages (as
        // `session.model`, keeping the model the chat is pinned to): `level` is one of the
        // levels, or empty for the model's default.
        "effort" => {
            let level = c.str("level")?;
            if !level.is_empty() && !prism_core::settings::is_level(level) {
                return Err(err(
                    ErrorKind::BadParams,
                    format!(
                        "`level` is empty, one of {} or a pi thinking level ({})",
                        prism_core::settings::EFFORTS.join(", "),
                        prism_core::settings::PI_THINKING.join(", ")
                    ),
                ));
            }
            sessions::update_old_holder(&ws, &paths);
            let (_lock, state) = accepting_input(&ws, &paths, &c.received, || c.starting())?;
            require_choices(&state)?;
            let model = state.pin.clone().filter(|m| !m.is_empty());
            paths
                .set_model(model.as_deref().unwrap_or("auto"), Some(level))
                .map_err(retry)?;
            Ok(json!({ "ok": true }))
        }
        // The chat's model (and effort) from its next message on, in order with the messages:
        // the same as `session.model`, for a connection that sends its choices as controls.
        "model" => {
            let model = c.opt_str("model")?.unwrap_or("auto");
            let effort = effort_param(c)?;
            check_model(&ws, model)?;
            sessions::update_old_holder(&ws, &paths);
            let (_lock, state) = accepting_input(&ws, &paths, &c.received, || c.starting())?;
            require_choices(&state)?;
            paths.set_model(model, effort).map_err(retry)?;
            Ok(json!({ "ok": true }))
        }
        "stop" => {
            let message = sessions::stop_in(&ws, c.session_id()?).map_err(internal)?;
            Ok(json!({ "ok": true, "message": message }))
        }
        // The answer to a question the session asked (`ask` event): `ask` is its id, `key` the
        // choice (`switch` or `keep`).
        "choose" => {
            let ask = c.str("ask")?;
            let key = c.str("key")?;
            let word = |w: &str| {
                !w.is_empty() && w.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
            };
            // The keys of the holder's cards: Auto's switch, gate files, an Edit's later
            // messages (with `-undo` when the box was ticked), the replay, the handoff and the
            // fallback.
            const KEYS: [&str; 17] = [
                "switch",
                "keep",
                "restore",
                "delete",
                "replay",
                "cancel",
                "go",
                "stop",
                "compact",
                "here",
                "new",
                "later",
                "use",
                "continue",
                "no",
                "retry",
                "bare-once",
            ];
            let base = key.strip_suffix("-undo").unwrap_or(key);
            if !word(ask) || !KEYS.contains(&base) {
                return Err(err(
                    ErrorKind::BadParams,
                    format!(
                        "`ask` is the question's id and `key` one of {}",
                        KEYS.join(", ")
                    ),
                ));
            }
            let _holder = accepting(&ws, &paths)?;
            paths
                .command(&format!("choose {ask} {key}"))
                .map_err(internal)?;
            Ok(json!({ "ok": true }))
        }
        // The person's answer to a handoff note: `key` use (with `note` as they left it) or
        // cancel, for the note `ask`.
        "handoff" => {
            let ask = c.str("ask")?;
            let key = c.str("key")?;
            if !matches!(key, "use" | "cancel") {
                return Err(err(ErrorKind::BadParams, "`key` is use or cancel"));
            }
            let _holder = accepting(&ws, &paths)?;
            let note = c.opt_str("note")?.unwrap_or("");
            let line = json!({ "id": ask, "key": key, "note": note });
            paths
                .command(&format!("handoff {line}"))
                .map_err(internal)?;
            Ok(json!({ "ok": true }))
        }
        // The chat's mode (`mode`: ask, code or plan, and for plan maybe `kind`: new, feature or
        // bug), from the next message on; every viewer gets a `mode` event.
        "mode" => {
            let mode = c.str("mode")?;
            if prism_core::modes::Mode::parse(mode).is_none() {
                return Err(err(ErrorKind::BadParams, "`mode` is ask, code or plan"));
            }
            let kind = c.opt_str("kind")?.unwrap_or("");
            if !kind.is_empty() && prism_core::plan::Mode::parse(kind).is_none() {
                return Err(err(
                    ErrorKind::BadParams,
                    "`kind` is new, feature, bug or import",
                ));
            }
            let _holder = accepting(&ws, &paths)?;
            paths
                .command(format!("mode {mode} {kind}").trim_end())
                .map_err(internal)?;
            Ok(json!({ "ok": true }))
        }
        // "Undo this turn": `checkpoint` is the id of a Code turn's checkpoint.
        "undo" => {
            let id = c.str("checkpoint")?;
            if id.is_empty() || !id.chars().all(|ch| ch.is_ascii_digit()) {
                return Err(err(ErrorKind::BadParams, "`checkpoint` is a turn's number"));
            }
            let _holder = accepting(&ws, &paths)?;
            paths.command(&format!("undo {id}")).map_err(internal)?;
            Ok(json!({ "ok": true }))
        }
        other => Err(err(
            ErrorKind::BadParams,
            format!("`cmd` must be interrupt, stop, choose, mode or undo, not {other:?}"),
        )),
    }
}

fn run(c: &Call) -> Res {
    let ws = c.ws()?;
    let args: Vec<String> = c
        .params
        .get("args")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            err(
                ErrorKind::BadParams,
                "`args` (an array of strings) is required",
            )
        })?
        .iter()
        .map(|v| v.as_str().map(String::from))
        .collect::<Option<_>>()
        .ok_or_else(|| err(ErrorKind::BadParams, "`args` must all be strings"))?;
    if args.is_empty() {
        return Err(err(ErrorKind::BadParams, "`args` is empty"));
    }
    let log = sessions::detach_in(&ws, &ws.root, &args).map_err(internal)?;
    let log_id = log
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(json!({ "log_id": log_id, "log": log.display().to_string() }))
}

/// The newest `remote-*.log` of the workspace.
fn newest_log(ws: &Workspace) -> Option<PathBuf> {
    std::fs::read_dir(ws.runs_dir())
        .ok()?
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("remote-") && n.ends_with(".log")
        })
        .max_by_key(|e| (e.metadata().and_then(|m| m.modified()).ok(), e.file_name()))
        .map(|e| e.path())
}

fn exit_code(log: &Path) -> Option<i64> {
    std::fs::read_to_string(sessions::exit_file(log))
        .ok()?
        .trim()
        .parse()
        .ok()
}

fn logs(c: &Call) -> Res {
    let ws = c.ws()?;
    let log = match c.opt_str("log_id")? {
        Some(id) => {
            check_name(id).map_err(|e| err(ErrorKind::BadParams, format!("{e:#}")))?;
            ws.runs_dir().join(format!("{id}.log"))
        }
        None => newest_log(&ws).ok_or_else(|| {
            err(
                ErrorKind::NotFound,
                "no remote run logs here; start one with: prism remote run",
            )
        })?,
    };
    if !log.is_file() {
        return Err(err(
            ErrorKind::NotFound,
            format!(
                "no log {}",
                log.file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
            ),
        ));
    }
    let log_id = log
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let follow = c.flag("follow", false);
    let mut sent = 0usize;
    loop {
        // The exit file is looked for before the last read, so nothing written before it is missed.
        let done = !follow || exit_code(&log).is_some() || c.shared.down();
        let bytes = std::fs::read(&log).map_err(internal)?;
        if bytes.len() > sent {
            let fresh = &bytes[sent..];
            // Whole lines only, so a chunk never ends inside a character; the rest goes at the end.
            let take = if done {
                fresh.len()
            } else {
                fresh.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1)
            };
            if take > 0 {
                let text = String::from_utf8_lossy(&fresh[..take]).into_owned();
                sent += take;
                if !c.notify("log", json!({ "log_id": log_id, "text": text })) {
                    return Ok(json!({ "log_id": log_id, "exit_code": null }));
                }
            }
        }
        if done {
            return Ok(json!({ "log_id": log_id, "exit_code": exit_code(&log) }));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn context_breakdown(c: &Call) -> Res {
    let ws = c.ws()?;
    context::expose_binary_on_path().map_err(internal)?;
    let b = prism_core::api::breakdown(
        &ws,
        c.opt_str("session")?.map(String::from),
        c.flag("probe", true),
    )
    .context("measuring the context")
    .map_err(internal)?;
    serde_json::to_value(b).map_err(internal)
}

fn run_records(c: &Call) -> Res {
    let ws = c.ws()?;
    let history = prism_core::stats::history(&ws, c.opt_str("since")?).map_err(internal)?;
    serde_json::to_value(history).map_err(internal)
}

/// Whether a run is going, what it was asked, and the choices of a run that stopped for the person.
fn run_state(c: &Call) -> Res {
    use prism_core::runstate::{RunLock, RunState};
    let ws = c.ws()?;
    let running = RunLock::held(&ws);
    let state = RunState::load(&ws, 0, "run");
    let check = Config::load(&ws)
        .ok()
        .and_then(|cfg| prism_core::run::gate_command(&ws.root, &cfg));
    let tests_changed = state
        .as_ref()
        .map_or(Vec::new(), |s| s.tests_changed.clone());
    Ok(json!({
        "running": running,
        "request": state.as_ref().map_or("", |s| s.request.as_str()),
        // A run that goes on has taken its question back.
        "needs_you": if running { None } else { state.and_then(|s| s.needs_you) },
        "check": check,
        // Existing tests the last run changed as its request needed (listed first when it ended).
        "tests_changed": tests_changed,
    }))
}

/// How much of a call's record `run.record` returns (bytes).
const RECORD_MAX: u64 = 2_000_000;

/// The text of one call's record: the call is named by its time and session, never by a path.
fn run_record(c: &Call) -> Res {
    use std::io::Read;
    let ws = c.ws()?;
    let (ts, session) = (c.str("ts")?, c.str("session_id")?);
    let records = prism_core::stats::load(&ws, None).map_err(internal)?;
    let rec = records
        .iter()
        .find(|r| r.ts == ts && r.session_id == session && !r.transcript.is_empty())
        .ok_or_else(|| err(ErrorKind::NotFound, "no record of that call"))?;
    let file = std::fs::File::open(ws.root.join(&rec.transcript))
        .map_err(|_| err(ErrorKind::NotFound, "the record of that call is gone"))?;
    let mut buf = Vec::new();
    file.take(RECORD_MAX + 1)
        .read_to_end(&mut buf)
        .map_err(internal)?;
    let cut = buf.len() as u64 > RECORD_MAX;
    buf.truncate(RECORD_MAX as usize);
    if cut {
        // Whole lines only.
        if let Some(i) = buf.iter().rposition(|b| *b == b'\n') {
            buf.truncate(i);
        }
    }
    Ok(json!({ "text": String::from_utf8_lossy(&buf), "cut": cut }))
}

/// "Check setup": the lines in plain words, each problem with the one action that fixes it.
fn checkup_lines(lines: Vec<prism_core::checkup::Line>) -> Value {
    use prism_core::checkup::{Fix, Level};
    let lines: Vec<Value> = lines
        .into_iter()
        .map(|l| {
            json!({
                "level": match l.level { Level::Ok => "ok", Level::Warn => "warn", Level::Problem => "problem" },
                "text": l.text,
                "fix": l.fix.map(|(f, label)| json!({
                    "id": match f {
                        Fix::Install(tool) => format!("install_{}", tool.key),
                        Fix::SignIn => "sign_in".to_string(),
                        Fix::SetUpFolder => "set_up_folder".to_string(),
                        Fix::TurnSandboxOn => "sandbox_on".to_string(),
                        Fix::SetCheck => "set_check".to_string(),
                        Fix::SandboxSelfTest => "sandbox_test".to_string(),
                    },
                    "label": label,
                })),
            })
        })
        .collect();
    json!({ "lines": lines })
}

/// `model`: the chat's own pick, so the lines name the harness that chat runs on.
fn checkup(c: &Call) -> Res {
    let ws = c.ws()?;
    let model = c.opt_str("model")?;
    let claude = Config::load(&ws)
        .ok()
        .and_then(|cfg| prism_core::checkup::chat_tool(&cfg, model))
        .filter(|tool| tool.key == "claude")
        .map(|_| claude_info(Some(&ws)));
    let installed = claude.as_ref().is_none_or(|i| i.version.is_some());
    let signed_in = claude
        .as_ref()
        .filter(|i| i.version.is_some())
        .and_then(|i| c.shared.signed_in(i));
    Ok(checkup_lines(prism_core::checkup::run_for(
        &ws, model, installed, signed_in,
    )))
}

/// Try the sandbox (a write and a read outside the folder must be blocked); the first time takes
/// up to a minute.
fn checkup_selftest(c: &Call) -> Res {
    let ws = c.ws()?;
    Ok(checkup_lines(prism_core::checkup::self_test_lines(&ws)))
}

/// Stream the workspace's live events (`ws.event`) until the client goes away.
fn ws_watch(c: &Call) -> Res {
    let ws = c.ws()?;
    let rx = prism_core::events::watch(&ws);
    loop {
        if c.shared.down() {
            return Ok(json!({ "end": "closed" }));
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(event) => {
                if !c.notify("ws.event", json!({ "event": event })) {
                    return Ok(json!({ "end": "closed" }));
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return Ok(json!({ "end": "closed" })),
        }
    }
}

// ---- settings, reload and context: the same functions a local folder uses ----

fn settings_get(c: &Call) -> Res {
    let ws = c.ws()?;
    let mut s = prism_core::settings::read(&ws).map_err(internal)?;
    s.host_signed_in = if needs_claude(&ws) {
        let info = claude_info(Some(&ws));
        info.version
            .as_ref()
            .and_then(|_| c.shared.signed_in(&info))
    } else {
        None
    };
    serde_json::to_value(s).map_err(internal)
}

fn settings_set(c: &Call) -> Res {
    let ws = c.ws()?;
    let value = c.params.get("value").cloned().unwrap_or(Value::Null);
    let message = prism_core::settings::set(&ws, c.str("key")?, &value).map_err(internal)?;
    Ok(json!({ "message": message }))
}

// ---- remote access (this computer's own: the user settings, never a project's) ----

fn service(c: &Call) -> Result<prism_core::access::Service, RpcError> {
    prism_core::access::Service::parse(c.opt_str("service")?.unwrap_or("web"))
        .map_err(|e| err(ErrorKind::BadParams, format!("{e:#}")))
}

/// What a failed remote-access action says: one plain sentence.
fn plain(e: anyhow::Error) -> RpcError {
    err(ErrorKind::Internal, format!("{e}"))
}

fn remote_get(c: &Call) -> Res {
    let o = prism_core::access::overview(&[std::process::id()], c.opt_str("path")?);
    serde_json::to_value(o).map_err(internal)
}

fn remote_set(c: &Call) -> Res {
    let key = c.str("key")?;
    let value = c.params.get("value").cloned().unwrap_or(Value::Null);
    let message = match key {
        "web" => {
            let on = value
                .as_bool()
                .ok_or_else(|| err(ErrorKind::BadParams, format!("{key} is true or false")))?;
            let svc = prism_core::access::Service::parse(key).map_err(plain)?;
            crate::hosting::switch(svc, on).map_err(plain)?
        }
        _ => prism_core::access::set(key, &value).map_err(plain)?,
    };
    Ok(json!({ "message": message }))
}

fn remote_act(c: &Call, what: &str) -> Res {
    let message = crate::hosting::act(service(c)?, what).map_err(plain)?;
    Ok(json!({ "message": message }))
}

fn remote_run(c: &Call) -> Res {
    let ran = prism_core::access::recipe::run_command(
        c.str("id")?,
        &prism_core::access::recipe::OsRunner,
    )
    .map_err(plain)?;
    serde_json::to_value(ran).map_err(internal)
}

fn remote_code(c: &Call) -> Res {
    match service(c)? {
        prism_core::access::Service::Web => {
            let code = prism_core::access::pairing::issue().map_err(plain)?;
            Ok(json!({ "code": prism_core::access::pairing::show(&code) }))
        }
    }
}

fn remote_forget(c: &Call) -> Res {
    let gone = prism_core::access::pairing::forget(c.str("id")?).map_err(plain)?;
    Ok(json!({ "removed": gone }))
}

// ---- notifications (the user's own, like remote access) ----

/// Settings > Notifications: the key browsers subscribe with, a switch per kind, and the
/// browsers that turned notifications on.
fn push_get(_c: &Call) -> Res {
    use prism_core::push;
    let s = push::settings();
    let kinds: Vec<Value> = push::Kind::ALL
        .iter()
        .map(|k| json!({ "key": k.word(), "label": k.label(), "about": k.about(), "on": s.on(*k) }))
        .collect();
    Ok(json!({
        "key": push::public_key().map_err(plain)?,
        "kinds": kinds,
        "browsers": push::browsers(),
    }))
}

fn push_set(c: &Call) -> Res {
    let on = c
        .params
        .get("on")
        .and_then(Value::as_bool)
        .ok_or_else(|| err(ErrorKind::BadParams, "on is true or false".to_string()))?;
    let message = prism_core::push::set(c.str("kind")?, on).map_err(plain)?;
    Ok(json!({ "message": message }))
}

/// "Send test": one notification to every browser that turned them on, whatever the switches say.
fn push_test(_c: &Call) -> Res {
    let (sent, message) = prism_core::push::send_test();
    Ok(json!({ "sent": sent.sent, "failed": sent.failed, "error": sent.error, "message": message }))
}

fn push_forget(c: &Call) -> Res {
    let gone = prism_core::push::Store::user()
        .remove(c.str("id")?)
        .map_err(plain)?;
    Ok(json!({ "removed": gone }))
}

/// The setup Settings > Harnesses reads the fallback list with: the project's when the call names
/// one, else the user's own settings alone.
fn fallback_setup(c: &Call) -> Result<(Option<Workspace>, prism_core::setup::Setup), RpcError> {
    use prism_core::setup::Setup;
    let ws = c.params.get("path").and_then(|_| c.ws().ok());
    let setup = match &ws {
        Some(w) => Setup::load(w).map_err(plain)?,
        None => {
            let here = Workspace::at(prism_core::userprefs::prefs_dir());
            Setup::from_config(prism_core::config::Config::load(&here).map_err(plain)?)
        }
    };
    Ok((ws, setup))
}

/// Settings > Harnesses > Fallback order: the user's list, the harnesses this computer can run,
/// and how many fallbacks the project had.
/// The harnesses on this computer and whether each is out of date (asks the network).
fn updates_check(_c: &Call) -> Res {
    Ok(json!({ "harnesses": prism_core::updates::check() }))
}

/// Run a harness's own update command: the person pressed Update. Never on its own.
fn updates_run(c: &Call) -> Res {
    let key = c.str("key")?;
    match prism_core::updates::run(key) {
        Ok(out) => Ok(json!({"ok": true, "output": out})),
        Err(out) => Ok(json!({"ok": false, "output": out})),
    }
}

// ---- document models (this computer's own: the user settings and model cache) ----

fn docmodels_get(_c: &Call) -> Res {
    serde_json::to_value(prism_core::docmodels::status()).map_err(internal)
}

fn doc_role(c: &Call) -> Result<prism_core::docmodels::Role, RpcError> {
    let key = c.str("role")?;
    prism_core::docmodels::Role::parse(key)
        .ok_or_else(|| err(ErrorKind::BadParams, format!("{key:?} is not a model role")))
}

/// A custom model for a role: a file path or `hf:owner/name[@revision]/file`; empty for the
/// default.
fn docmodels_set(c: &Call) -> Res {
    let role = doc_role(c)?;
    let value = c.opt_str("value")?.unwrap_or("");
    let message = prism_core::docmodels::set_custom(role, value).map_err(plain)?;
    Ok(json!({ "message": message }))
}

/// Download what a role needs (every role without `role`): only when the person asks.
fn docmodels_download(c: &Call) -> Res {
    let roles = match c.opt_str("role")? {
        Some(_) => vec![doc_role(c)?],
        None => Vec::new(),
    };
    let message = prism_core::docmodels::start_download(&roles).map_err(plain)?;
    Ok(json!({ "message": message }))
}

fn docmodels_stop(_c: &Call) -> Res {
    prism_core::docmodels::stop_download();
    Ok(json!({ "message": "Stopping the download." }))
}

fn fallback_get(c: &Call) -> Res {
    use prism_core::fallback;
    let (ws, setup) = fallback_setup(c)?;
    Ok(json!({
        "order": setup.config.fallback.order,
        "used": setup.config.harnesses.used,
        "others": prism_core::harnessauth::OTHERS.map(|k| json!({
            "key": k,
            "name": prism_core::discovery::label(k),
            "installed": prism_core::discovery::installed_for(&setup.config, k),
        })),
        "harnesses": fallback::harnesses(&setup),
        "count": ws.as_ref().map(fallback::count),
    }))
}

/// Save the fallback list (the user's own settings; empty: no fallback). Only names the
/// harness list knows are taken.
fn fallback_set(c: &Call) -> Res {
    use prism_core::fallback;
    let order: Vec<String> = c
        .params
        .get("order")
        .and_then(Value::as_array)
        .ok_or_else(|| err(ErrorKind::BadParams, "order is a list of names".to_string()))?
        .iter()
        .map(|v| v.as_str().unwrap_or_default().to_string())
        .collect();
    let (_, setup) = fallback_setup(c)?;
    let known: Vec<String> = fallback::harnesses(&setup)
        .into_iter()
        .map(|h| h.key)
        .collect();
    if let Some(bad) = order.iter().find(|k| !known.contains(k)) {
        return Err(err(
            ErrorKind::BadParams,
            format!("{bad} is not a harness this computer knows"),
        ));
    }
    fallback::set_order(&order).map_err(plain)?;
    Ok(json!({
        "order": order,
        "message": if order.is_empty() { "No fallback list.".to_string() } else { format!("Fallback order: {}", order.join(" → ")) },
    }))
}

/// Save "Harnesses I use" (the user's own settings; empty: Claude only, nothing else checked).
fn harnesses_used_set(c: &Call) -> Res {
    let used: Vec<String> = c
        .params
        .get("used")
        .and_then(Value::as_array)
        .ok_or_else(|| err(ErrorKind::BadParams, "used is a list of names".to_string()))?
        .iter()
        .map(|v| v.as_str().unwrap_or_default().to_string())
        .collect();
    prism_core::harnessauth::set_used(&used)
        .map_err(|e| err(ErrorKind::BadParams, format!("{e:#}")))?;
    Ok(json!({ "used": used }))
}

/// Settings > Models > Model servers: the harnesses a server of your own can be given to (and why
/// Antigravity is not one), and the servers saved in your own settings file. Never a key.
fn modelserver_get(_c: &Call) -> Res {
    use prism_core::modelserver as ms;
    Ok(json!({ "harnesses": ms::harnesses(), "servers": ms::list(), "agy_note": ms::AGY_NOTE }))
}

/// The key the person typed, else (for a server already saved) the one on file.
fn modelserver_key(c: &Call) -> Result<Option<String>, RpcError> {
    Ok(
        match c.opt_str("key")?.map(str::trim).filter(|k| !k.is_empty()) {
            Some(k) => Some(k.to_string()),
            None if c.flag("clear_key", false) => None,
            None => match c.opt_str("name")? {
                Some(name) => {
                    prism_core::modelserver::saved_key(name, c.str("harness")?, c.str("address")?)
                        .map_err(plain)?
                }
                None => None,
            },
        },
    )
}

/// Test a server: it answers, what it lists, and (Claude Code) a one-token /v1/messages call.
fn modelserver_test(c: &Call) -> Res {
    let key = modelserver_key(c)?;
    let probe = prism_core::modelserver::probe(
        c.str("harness")?,
        c.str("address")?,
        c.opt_str("model")?.unwrap_or_default(),
        key.as_deref(),
    );
    serde_json::to_value(probe).map_err(internal)
}

/// Save a server in the user's settings file. It is tested first; a server that fails the test is
/// not saved unless `force` (the person pressed Save anyway).
fn modelserver_save(c: &Call) -> Res {
    use prism_core::modelserver as ms;
    let spec: ms::Spec = serde_json::from_value(c.params.clone())
        .map_err(|e| err(ErrorKind::BadParams, format!("not a model server: {e}")))?;
    let replace = c.flag("replace", false);
    if !c.flag("force", false) {
        let key = modelserver_key(c)?;
        let probe = ms::probe(&spec.harness, &spec.address, &spec.model, key.as_deref());
        if !probe.ok {
            return Ok(json!({ "saved": false, "probe": probe }));
        }
    }
    let message = ms::save(&spec, replace).map_err(plain)?;
    Ok(json!({ "saved": true, "message": message }))
}

fn modelserver_remove(c: &Call) -> Res {
    let message = prism_core::modelserver::remove(c.str("name")?).map_err(plain)?;
    Ok(json!({ "message": message }))
}

fn settings_add(c: &Call) -> Res {
    let ws = c.ws()?;
    let message =
        prism_core::settings::add(&ws, c.str("section")?, c.str("text")?).map_err(internal)?;
    Ok(json!({ "message": message }))
}

fn settings_remove(c: &Call) -> Res {
    let ws = c.ws()?;
    let message =
        prism_core::settings::remove(&ws, c.str("section")?, c.str("key")?).map_err(internal)?;
    Ok(json!({ "message": message }))
}

fn settings_trust(c: &Call) -> Res {
    let ws = c.ws()?;
    let seen: Option<std::collections::BTreeMap<String, String>> = match c.params.get("seen") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            serde_json::from_value(v.clone())
                .map_err(|_| err(ErrorKind::BadParams, "`seen` maps file names to hashes"))?,
        ),
    };
    let message = prism_core::settings::trust(&ws, seen.as_ref()).map_err(internal)?;
    Ok(json!({ "message": message }))
}

fn settings_pin(c: &Call) -> Res {
    let ws = c.ws()?;
    let message =
        prism_core::settings::pin(&ws, c.str("family")?, c.flag("pin", true)).map_err(internal)?;
    Ok(json!({ "message": message }))
}

/// Re-read the items against what this connection last saw; sessions that must restart to use a
/// change are told so (the host's holder restarts with `--resume` at its next message).
fn reload(c: &Call) -> Res {
    let ws = c.ws()?;
    let names: Vec<String> = c
        .params
        .get("items")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let items = prism_core::settings::parse_items(&names)
        .map_err(|e| err(ErrorKind::BadParams, format!("{e:#}")))?;
    let report = {
        let mut all = c.shared.reloaders.lock().unwrap();
        if !all.contains_key(&ws.root) {
            let rl = prism_core::reload::Reloadable::load(&ws).map_err(internal)?;
            all.insert(ws.root.clone(), rl);
        }
        all.get_mut(&ws.root)
            .expect("inserted above")
            .reload(&items)
            .map_err(internal)?
    };
    if report.restart {
        for st in detached::list(&ws)
            .into_iter()
            .filter(|s| !s.status.is_over())
        {
            if let Ok(p) = Paths::new(&ws, &st.id) {
                let _ = p.command("reload");
            }
        }
    }
    serde_json::to_value(prism_core::settings::ReloadReport::from(&report)).map_err(internal)
}

fn context_items(c: &Call) -> Res {
    let ws = c.ws()?;
    let items = prism_core::settings::context_items(&ws).map_err(internal)?;
    Ok(json!({ "items": items }))
}

fn context_item(c: &Call) -> Res {
    let ws = c.ws()?;
    let text = prism_core::settings::context_item(&ws, c.str("name")?).map_err(internal)?;
    Ok(json!({ "text": text }))
}

// ---- files and git: read-only, confined to the workspace ----

fn files_list(c: &Call) -> Res {
    let ws = c.ws()?;
    filesrpc::list(
        &ws.root,
        c.opt_str("dir")?.unwrap_or(""),
        c.flag("ignored", false),
    )
}

fn files_read(c: &Call) -> Res {
    filesrpc::read(&c.ws()?.root, c.str("file")?)
}

fn files_search(c: &Call) -> Res {
    filesrpc::search(&c.ws()?.root, c.str("query")?, c.flag("ignored", false))
}

fn git_status(c: &Call) -> Res {
    filesrpc::git_status(&c.ws()?.root)
}

fn git_diff(c: &Call) -> Res {
    if let Some(id) = c.opt_str("checkpoint")? {
        return filesrpc::turn_diff(&c.ws()?.root, c.str("chat")?, id);
    }
    filesrpc::git_diff(&c.ws()?.root, c.opt_str("file")?, c.flag("full", false))
}

fn git_log(c: &Call) -> Res {
    filesrpc::git_log(&c.ws()?.root)
}

fn git_commit_mine(c: &Call) -> Res {
    filesrpc::commit_mine(&c.ws()?.root, c.params.get("files"), c.str("message")?)
}

fn git_show(c: &Call) -> Res {
    filesrpc::git_show(&c.ws()?.root, c.str("commit")?)
}

// ---- Plan it with me, its cards and its build: the window's own core functions ----

fn plan_param(c: &Call, ws: &Workspace) -> Result<String, RpcError> {
    planrpc::plan_id(c.str("plan")?, ws)
}

fn plan_list(c: &Call) -> Res {
    planrpc::list(&c.ws()?)
}

fn plan_get(c: &Call) -> Res {
    let ws = c.ws()?;
    let id = plan_param(c, &ws)?;
    planrpc::get(&ws, &id)
}

/// The agent's words as they come, while a turn runs.
fn plan_text(c: &Call) -> impl FnMut(&str) + '_ {
    move |s: &str| {
        c.notify("plan.text", json!({ "text": s }));
    }
}

fn plan_start(c: &Call) -> Res {
    let ws = c.ws()?;
    let (idea, mode, depth) = (
        c.opt_str("idea")?.unwrap_or(""),
        c.str("mode")?,
        c.opt_str("depth")?,
    );
    check_claude(c, &ws)?;
    // An import's planning document: a file of the project (`doc`, project-relative).
    let mut docs = Vec::new();
    if let Some(doc) = c.opt_str("doc")?.map(str::trim).filter(|d| !d.is_empty()) {
        let full = prism_core::filesrpc::confine(&ws.root, doc)?;
        if !full.is_file() {
            return Err(RpcError::new(
                ErrorKind::BadPath,
                format!("{doc:?} is not a file"),
            ));
        }
        docs.push(full);
    }
    planrpc::start(
        &ws,
        idea,
        mode,
        depth,
        c.flag("app", false),
        prism_core::import::Options {
            docs,
            issues: c.flag("issues", true),
        },
        &mut plan_text(c),
    )
}

fn plan_accept(c: &Call) -> Res {
    let ws = c.ws()?;
    let id = plan_param(c, &ws)?;
    planrpc::accept(&ws, &id)
}

fn board_get(c: &Call) -> Res {
    planrpc::board(&c.ws()?)
}

fn plan_send(c: &Call) -> Res {
    let ws = c.ws()?;
    let id = plan_param(c, &ws)?;
    let text = c.opt_str("text")?.unwrap_or("");
    check_claude(c, &ws)?;
    planrpc::send(&ws, &id, text, &mut plan_text(c))
}

fn plan_answer(c: &Call) -> Res {
    let ws = c.ws()?;
    let id = plan_param(c, &ws)?;
    planrpc::answer(
        &ws,
        &id,
        c.opt_u64("line")?,
        c.str("state")?,
        c.opt_str("text")?.unwrap_or(""),
    )
}

fn cards_act(c: &Call) -> Res {
    let ws = c.ws()?;
    let id = plan_param(c, &ws)?;
    c.str("act")?;
    planrpc::act(&ws, &id, &c.params)
}

fn cards_ask(c: &Call) -> Res {
    let ws = c.ws()?;
    let id = plan_param(c, &ws)?;
    check_claude(c, &ws)?;
    let area = c.opt_u64("area")?.unwrap_or(0) as u32;
    planrpc::ask(
        &ws,
        &id,
        c.str("kind")?,
        c.opt_str("card")?,
        area,
        c.opt_str("text")?.unwrap_or(""),
    )
}

fn build_start(c: &Call) -> Res {
    let ws = c.ws()?;
    let id = plan_param(c, &ws)?;
    check_claude(c, &ws)?;
    planrpc::build_start(&ws, &id)
}

fn build_stop(c: &Call) -> Res {
    let ws = c.ws()?;
    let id = plan_param(c, &ws)?;
    planrpc::build_stop(&ws, &id, c.flag("now", false))
}

// ---- projects and the folder browser: the home folder and the server's roots only ----

fn projects_add(c: &Call) -> Res {
    projrpc::add(c.str("path")?, &c.shared.roots)
}

fn projects_create(c: &Call) -> Res {
    projrpc::create(
        c.str("parent")?,
        c.str("name")?,
        c.opt_str("kind")?.unwrap_or("app"),
        &c.shared.roots,
    )
}

fn projects_kind(c: &Call) -> Res {
    projrpc::set_kind(c.str("path")?, c.str("kind")?, &c.shared.roots)
}

fn projects_remove(c: &Call) -> Res {
    let folder = projrpc::Folder::parse(c.opt_str("folder")?)?;
    projrpc::remove(c.str("path")?, folder, &c.shared.roots, |dir| {
        // The project's chats end first, so nothing writes into a folder going away.
        if let Some(ws) = Workspace::find(dir).ok().filter(|w| w.root == dir) {
            for st in detached::list(&ws) {
                if !st.status.is_over() {
                    let _ = sessions::stop_in(&ws, &st.id);
                }
            }
        }
    })
}

fn projects_likely(c: &Call) -> Res {
    projrpc::likely(&c.shared.roots)
}

fn projects_clone(c: &Call) -> Res {
    projrpc::clone(c.str("url")?, &c.shared.roots)
}

fn fs_dirs(c: &Call) -> Res {
    projrpc::dirs(c.opt_str("path")?, &c.shared.roots)
}

#[cfg(test)]
mod admission_tests {
    use super::*;

    #[test]
    fn three_seconds_of_startup_keeps_cids_until_admission() {
        use sessions::{Clock, TestClock};
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::at(dir.path());
        let (id, p) = detached::create(&ws).unwrap();
        let mut s = detached::State::new(&id, "");
        p.write_state(&s).unwrap();
        let viewer = p.watch();
        let lock = std::cell::RefCell::new(Some(p.lock_state().unwrap()));
        let clock = TestClock(Default::default(), |second| {
            assert!(!p.inbox().exists());
            viewer.beat();
            if second == 2 {
                lock.borrow_mut().take();
            }
            if second == 3 {
                let mut ready = s.clone();
                ready.status = detached::Status::Idle;
                p.write_state(&ready).unwrap();
            }
        });
        let mut progress = Vec::new();
        for cid in ["first", "second", "first"] {
            let _admitted =
                accepting_input(&ws, &p, &clock, || progress.push(clock.elapsed())).unwrap();
            assert_eq!(clock.elapsed().as_secs(), 3);
            p.send_as(cid, Some(cid)).unwrap();
        }
        assert_eq!(progress, [PROGRESS]);
        assert_eq!(p.count_viewers(), 1);
        let mut tail = detached::Tail::new();
        let lines = tail.read(&p.inbox());
        assert_eq!(
            lines
                .iter()
                .map(|l| detached::inbox_text(l))
                .collect::<Vec<_>>(),
            ["first", "second"]
        );
        assert!(tail.read(&p.inbox()).is_empty());
        s.status = detached::Status::Starting;
        p.write_state(&s).unwrap();
        let clock = TestClock(Default::default(), |_| {});
        let err = accepting_input(&ws, &p, &clock, || {}).err().unwrap();
        assert_eq!(err.kind, ErrorKind::SessionRetry);
        assert_eq!(clock.elapsed(), SEND_LIMIT);
        assert_eq!(p.count_viewers(), 1);
        assert!(tail.read(&p.inbox()).is_empty());
    }

    /// A holder that stopped after the attach loop last read the state is not told as gone; one
    /// whose process is dead while its state says it runs is (and the session is closed).
    #[test]
    fn an_attached_viewer_tells_a_stopped_holder_from_a_dead_one() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::at(dir.path());
        let (id, p) = detached::create(&ws).unwrap();
        let mut s = detached::State::new(&id, "");
        s.pid = 999_999_999;
        s.status = detached::Status::Stopped;
        p.write_state(&s).unwrap();
        assert_eq!(holder_ended(&ws, &p), Some(Ended::Stopped));
        s.status = detached::Status::Idle;
        p.write_state(&s).unwrap();
        assert_eq!(holder_ended(&ws, &p), Some(Ended::Died));
        assert_eq!(p.load_state().unwrap().status, detached::Status::Stopped);
    }

    #[test]
    fn a_failed_state_write_is_not_a_dead_process() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::at(dir.path());
        let (id, p) = detached::create(&ws).unwrap();
        let mut s = detached::State::new(&id, "");
        s.pid = 999_999_999;
        s.status = detached::Status::Idle;
        p.write_state(&s).unwrap();
        std::fs::create_dir(p.dir.join("state.json.tmp")).unwrap();
        let error = admission(observe_until(
            &p,
            &Default::default(),
            &sessions::TestClock(Default::default(), |_| {}),
            PROGRESS,
        ))
        .err()
        .unwrap();
        assert_ne!(error.kind, ErrorKind::SessionEnded);
        assert!(error.message.contains("state.json.tmp"), "{error}");
    }

    #[test]
    fn observation_distinguishes_busy_invalid_and_missing_state() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::at(dir.path());
        let (_, p) = detached::create(&ws).unwrap();
        let reason = || {
            admission(observe_until(
                &p,
                &Default::default(),
                &sessions::TestClock(Default::default(), |_| {}),
                PROGRESS,
            ))
            .err()
            .unwrap()
            .message
        };
        let missing = reason();
        std::fs::write(p.state(), "{").unwrap();
        let invalid = reason();
        let _lock = p.lock_state().unwrap();
        let busy = reason();
        assert!(missing.contains("state.json"), "{missing}");
        assert!(invalid.contains("line 1"), "{invalid}");
        assert!(busy.contains("busy"), "{busy}");
    }
}
