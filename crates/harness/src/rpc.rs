//! `harness rpc`: the one entry point a remote client uses. Newline-delimited JSON-RPC 2.0 on
//! stdin and stdout (see `harness_core::rpc` for the shapes and `docs/REMOTE.md` for the methods).
//! Requests are answered on their own threads, so a streaming `session.attach` or `logs` does not
//! hold up the next request. Nothing here runs a shell; everything arrives as JSON. Nothing but
//! protocol messages may be printed to stdout.

use crate::sessions;
use anyhow::Context as _;
use harness_core::claude::cli;
use harness_core::config::Config;
use harness_core::dashboard::{self, Context as DashContext};
use harness_core::detached::{self, Paths};
use harness_core::registry::Entry;
use harness_core::rpc::{self, ClaudeInfo, ErrorKind, Hello, RpcError, PROTOCOL};
use harness_core::workspace::{check_name, Workspace};
use harness_core::{board, context};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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
    reloaders: Mutex<HashMap<PathBuf, harness_core::reload::Reloadable>>,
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
struct Call {
    shared: Arc<Shared>,
    id: Value,
    params: Value,
}

impl Call {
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

    /// The task `id` parameter.
    fn id_param(&self) -> Result<u32, RpcError> {
        self.opt_u64("id")?
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| err(ErrorKind::BadParams, "`id` (a task number) is required"))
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

    /// The workspace at or above `path`.
    fn ws(&self) -> Result<Workspace, RpcError> {
        let dir = self.dir()?;
        let ws = Workspace::find(&dir).map_err(|_| {
            err(
                ErrorKind::NotInitialised,
                format!(
                    "{} has no .harness/ yet; run init for it first",
                    dir.display()
                ),
            )
        })?;
        harness_core::registry::record_local(&ws.root);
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
    serve_io(std::io::stdin().lock(), Box::new(std::io::stdout()))
}

/// Run the server on any line-oriented byte pipe (the TLS transport uses this) until the reader
/// ends. The wire protocol is identical whatever carries it.
pub fn serve_io(input: impl BufRead, out: Box<dyn Write + Send>) -> anyhow::Result<()> {
    let shared = Arc::new(Shared {
        out: Mutex::new(out),
        shutdown: AtomicBool::new(false),
        attaches: Mutex::new(HashMap::new()),
        auth: Mutex::new(None),
        reloaders: Mutex::new(HashMap::new()),
    });
    let mut workers = Vec::new();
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
            shared: shared.clone(),
            id,
            params: msg.get("params").cloned().unwrap_or_else(|| json!({})),
        };
        let wants_reply = msg.get("id").is_some();
        workers.retain(|w: &std::thread::JoinHandle<()>| !w.is_finished());
        workers.push(std::thread::spawn(move || {
            let result = dispatch(&method, &call);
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
        "run" => run(c),
        "logs" => logs(c),
        "board" => board_snapshot(c),
        "context" => context_breakdown(c),
        "thread" => thread_entries(c),
        "conversation" => conversation_turns(c),
        "runs" => run_records(c),
        "workflows" => workflow_names(c),
        "tasks.add" => task_add(c),
        "actions.approve" => action(c, "approve"),
        "actions.reject" => action(c, "reject"),
        "actions.retry" => action(c, "retry"),
        "actions.move" => action(c, "move"),
        "actions.note" => action(c, "note"),
        "actions.run" => action(c, "run"),
        "check_log" => check_log(c),
        "ws.watch" => ws_watch(c),
        "plan" => plan(c),
        "settings.get" => settings_get(c),
        "settings.set" => settings_set(c),
        "settings.add" => settings_add(c),
        "settings.remove" => settings_remove(c),
        "settings.trust" => settings_trust(c),
        "settings.pin" => settings_pin(c),
        "reload" => reload(c),
        "context.items" => context_items(c),
        "context.item" => context_item(c),
        other => Err(err(
            ErrorKind::UnknownMethod,
            format!("this harness has no method {other:?}"),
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
    let run = std::process::Command::new(&path)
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
    let mut child = std::process::Command::new(claude)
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
    Config::load(ws).is_ok_and(|c| harness_core::backend::kind_of(&c, &c.backend) == "claude-cli")
}

fn check_claude(c: &Call, ws: &Workspace) -> Result<(), RpcError> {
    if !needs_claude(ws) {
        return Ok(());
    }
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

// ---- methods ----

fn hello(c: &Call) -> Res {
    if let Some(p) = c.opt_u64("protocol")? {
        if p != u64::from(PROTOCOL) {
            return Err(err(
                ErrorKind::Version,
                format!("this harness speaks protocol {PROTOCOL}, the client asked for {p}"),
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
        harness_path: std::env::current_exe()
            .map_or_else(|_| String::new(), |p| p.display().to_string()),
        claude,
        logged_in,
    })
    .map_err(internal)
}

fn init(c: &Call) -> Res {
    let dir = c.dir()?;
    let created = harness_core::init::init(&dir).map_err(internal)?;
    harness_core::registry::record_local(&dir);
    Ok(json!({
        "created": created.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "already_initialised": created.is_empty(),
    }))
}

fn status(c: &Call) -> Res {
    let ws = c.ws()?;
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
    serde_json::to_value(summary).map_err(internal)
}

fn sessions_list(c: &Call) -> Res {
    let ws = c.ws()?;
    Ok(json!({ "sessions": sessions::rows(&ws) }))
}

fn session_start(c: &Call) -> Res {
    let ws = c.ws()?;
    let model = c.opt_str("model")?;
    let task = c
        .opt_u64("task")?
        .map(|t| u32::try_from(t).map_err(|_| err(ErrorKind::BadParams, "`task` is too large")))
        .transpose()?;
    check_claude(c, &ws)?;
    let mode = c
        .opt_str("mode")?
        .map(|m| {
            harness_core::modes::Mode::parse(m)
                .ok_or_else(|| err(ErrorKind::BadParams, "`mode` is auto, chat or code"))
        })
        .transpose()?;
    let id = sessions::start_in(&ws, model, task, mode).map_err(internal)?;
    Ok(json!({ "id": id }))
}

fn session_attach(c: &Call) -> Res {
    let (_, paths) = c.session()?;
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
    let mut tail = detached::Tail::new();
    // Count as a viewer while attached, and tell this client how many there are.
    let viewer = paths.watch();
    let (mut beat, mut shown) = (Instant::now(), None);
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
        if c.shared.down() {
            break "closed";
        }
        if detach.load(Ordering::SeqCst) {
            break "detached";
        }
        let over = paths.read_state().is_some_and(|s| s.status.is_over());
        let lines = tail.read(&paths.events());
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
            if !c.notify(
                "session.event",
                json!({ "id": sid, "seq": seq, "event": event }),
            ) {
                return Ok(json!({ "end": "closed" }));
            }
        }
        if over && quiet {
            break "stopped";
        }
        std::thread::sleep(TICK);
    };
    if let Some(v) = c.shared.attaches.lock().unwrap().get_mut(&sid) {
        v.retain(|f| !Arc::ptr_eq(f, &detach));
    }
    Ok(json!({ "end": end }))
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

fn session_send(c: &Call) -> Res {
    let (_, paths) = c.session()?;
    let text = c.str("text")?;
    if text.trim().is_empty() {
        return Err(err(ErrorKind::BadParams, "`text` is empty"));
    }
    if paths.read_state().is_some_and(|s| s.status.is_over()) {
        return Err(err(
            ErrorKind::SessionEnded,
            format!("session {} has ended", c.session_id()?),
        ));
    }
    let opts: harness_core::modes::SendOpts =
        serde_json::from_value(c.params.clone()).map_err(|e| {
            err(
                ErrorKind::BadParams,
                format!("mode, profile, web or mcp: {e}"),
            )
        })?;
    paths
        .send_routed(text, c.opt_str("cid")?, &opts)
        .map_err(internal)?;
    Ok(json!({ "ok": true }))
}

fn session_control(c: &Call) -> Res {
    let (ws, paths) = c.session()?;
    match c.str("cmd")? {
        "interrupt" => {
            paths.command("interrupt").map_err(internal)?;
            Ok(json!({ "ok": true }))
        }
        "stop" => {
            let message = sessions::stop_in(&ws, c.session_id()?).map_err(internal)?;
            Ok(json!({ "ok": true, "message": message }))
        }
        other => Err(err(
            ErrorKind::BadParams,
            format!("`cmd` must be interrupt or stop, not {other:?}"),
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
                "no remote run logs here; start one with: harness remote run",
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

fn board_snapshot(c: &Call) -> Res {
    let ws = c.ws()?;
    serde_json::to_value(board::snapshot(&ws).map_err(internal)?).map_err(internal)
}

fn context_breakdown(c: &Call) -> Res {
    let ws = c.ws()?;
    context::expose_binary_on_path().map_err(internal)?;
    let b = harness_core::api::breakdown(
        &ws,
        c.opt_str("session")?.map(String::from),
        c.flag("probe", true),
    )
    .context("measuring the context")
    .map_err(internal)?;
    serde_json::to_value(b).map_err(internal)
}

fn thread_entries(c: &Call) -> Res {
    let ws = c.ws()?;
    let id = c.id_param()?;
    Ok(json!({ "entries": harness_core::thread::read(&ws, id) }))
}

fn conversation_turns(c: &Call) -> Res {
    let ws = c.ws()?;
    let id = c.id_param()?;
    let turns = harness_core::conversation::for_task(&ws, id).map_err(internal)?;
    Ok(json!({ "turns": turns }))
}

fn run_records(c: &Call) -> Res {
    let ws = c.ws()?;
    let records = harness_core::stats::load(&ws, c.opt_str("since")?).map_err(internal)?;
    Ok(json!({ "records": records }))
}

fn workflow_names(c: &Call) -> Res {
    let ws = c.ws()?;
    Ok(json!({ "names": harness_core::edit::workflow_names(&ws) }))
}

fn task_add(c: &Call) -> Res {
    let ws = c.ws()?;
    let title = c.str("title")?;
    if title.trim().is_empty() {
        return Err(err(ErrorKind::BadParams, "`title` is empty"));
    }
    let t = harness_core::tasks::add(
        &ws,
        title.trim(),
        "",
        c.opt_str("workflow")?.unwrap_or("standard"),
    )
    .map_err(internal)?;
    Ok(json!({ "id": t.id, "title": t.title, "state": t.state }))
}

fn action(c: &Call, what: &str) -> Res {
    use harness_core::api::Action;
    let ws = c.ws()?;
    let id = c.id_param()?;
    let note = c.opt_str("note")?.unwrap_or("").to_string();
    let a = match what {
        "approve" => Action::Approve { id, note },
        "reject" => Action::Reject { id, note },
        "retry" => Action::Retry { id, note },
        "move" => Action::Move {
            id,
            to: c.str("to")?.to_string(),
            note,
        },
        "note" => Action::Note {
            id,
            text: c.str("text")?.to_string(),
        },
        _ => Action::RunNow { id },
    };
    let out = harness_core::api::run_action(&ws, &a).map_err(internal)?;
    serde_json::to_value(out).map_err(internal)
}

fn check_log(c: &Call) -> Res {
    let ws = c.ws()?;
    let id = c.id_param()?;
    Ok(json!({ "log": harness_core::api::check_log(&ws, id) }))
}

/// Stream the workspace's live events (`ws.event`) until the client goes away.
fn ws_watch(c: &Call) -> Res {
    let ws = c.ws()?;
    let rx = harness_core::events::watch(&ws);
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

// ---- planning, settings, reload and context: the same functions a local folder uses ----

fn plan(c: &Call) -> Res {
    use harness_core::api::PlanInput;
    let ws = c.ws()?;
    let input = if let Some(turns) = c.params.get("turns").and_then(Value::as_array) {
        PlanInput::Chat(
            turns
                .iter()
                .map(|t| {
                    (
                        t["user"].as_bool().unwrap_or(false),
                        t["text"].as_str().unwrap_or("").to_string(),
                    )
                })
                .collect(),
        )
    } else {
        PlanInput::Request(c.str("request")?.to_string())
    };
    if matches!(&input, PlanInput::Request(r) if r.trim().is_empty())
        || matches!(&input, PlanInput::Chat(t) if t.is_empty())
    {
        return Err(err(ErrorKind::BadParams, "there is nothing to plan"));
    }
    check_claude(c, &ws)?;
    context::expose_binary_on_path().map_err(internal)?;
    let out = harness_core::api::plan(&ws, &input, c.opt_str("tier")?).map_err(internal)?;
    serde_json::to_value(out).map_err(internal)
}

fn settings_get(c: &Call) -> Res {
    let ws = c.ws()?;
    let mut s = harness_core::settings::read(&ws).map_err(internal)?;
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
    let message = harness_core::settings::set(&ws, c.str("key")?, &value).map_err(internal)?;
    Ok(json!({ "message": message }))
}

fn settings_add(c: &Call) -> Res {
    let ws = c.ws()?;
    let message =
        harness_core::settings::add(&ws, c.str("section")?, c.str("text")?).map_err(internal)?;
    Ok(json!({ "message": message }))
}

fn settings_remove(c: &Call) -> Res {
    let ws = c.ws()?;
    let message =
        harness_core::settings::remove(&ws, c.str("section")?, c.str("key")?).map_err(internal)?;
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
    let message = harness_core::settings::trust(&ws, seen.as_ref()).map_err(internal)?;
    Ok(json!({ "message": message }))
}

fn settings_pin(c: &Call) -> Res {
    let ws = c.ws()?;
    let message = harness_core::settings::pin(&ws, c.str("family")?, c.flag("pin", true))
        .map_err(internal)?;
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
    let items = harness_core::settings::parse_items(&names)
        .map_err(|e| err(ErrorKind::BadParams, format!("{e:#}")))?;
    let report = {
        let mut all = c.shared.reloaders.lock().unwrap();
        if !all.contains_key(&ws.root) {
            let rl = harness_core::reload::Reloadable::load(&ws).map_err(internal)?;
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
    serde_json::to_value(harness_core::settings::ReloadReport::from(&report)).map_err(internal)
}

fn context_items(c: &Call) -> Res {
    let ws = c.ws()?;
    let items = harness_core::settings::context_items(&ws).map_err(internal)?;
    Ok(json!({ "items": items }))
}

fn context_item(c: &Call) -> Res {
    let ws = c.ws()?;
    let text = harness_core::settings::context_item(&ws, c.str("name")?).map_err(internal)?;
    Ok(json!({ "text": text }))
}
