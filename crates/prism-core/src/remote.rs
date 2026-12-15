//! A workspace on another machine, over the rpc client: [`RemoteWorkspace`] implements
//! [`api::Workspace`] so a front end opens `host:path` and works in it like a local folder.
//!
//! One connection is kept up by a supervisor thread. It streams `ws.watch` (the host's live
//! workspace events) and, when the connection drops, tries again with a growing pause. Calls made
//! while it is down fail at once with [`api::LinkDown`]; attached chat sessions keep what the
//! person sent and attach again from the last event they saw, so nothing is lost or repeated.

use crate::api::{self, bad_reply, Attached, LinkDown, LinkState, SessionRow};
use crate::breakdown::Breakdown;
use crate::client::{
    self, CallError, Client, HelloOptions, Msg, OpenError, SshTransport, Transport,
};
use crate::dashboard::Summary;
use crate::events::WsEvent;
use crate::rpc::{ErrorKind, Hello};
use crate::session::{self, Cmd};
use crate::settings::{ContextItem, ReloadReport, Settings};
use crate::stats::History;
use crate::stream::Event;
use anyhow::{anyhow, Result};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long one call may take before the connection counts as lost.
const CALL_LIMIT: Duration = Duration::from_secs(20);

/// How the supervisor paces its tries to get the connection back.
#[derive(Debug, Clone, Copy)]
pub struct Retry {
    /// The pause after the first failed try; it doubles each time up to `max`.
    pub first: Duration,
    pub max: Duration,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            first: Duration::from_millis(500),
            max: Duration::from_secs(8),
        }
    }
}

impl Retry {
    fn pause(&self, attempt: u32) -> Duration {
        self.first
            .saturating_mul(1u32 << attempt.saturating_sub(1).min(10))
            .min(self.max)
    }
}

/// What a front end needs to open remote workspaces: how to reach hosts, and how to retry.
#[derive(Clone)]
pub struct Remote {
    pub transport: Arc<dyn Transport>,
    pub retry: Retry,
}

impl Default for Remote {
    /// The system ssh client.
    fn default() -> Self {
        Self {
            transport: Arc::new(SshTransport),
            retry: Retry::default(),
        }
    }
}

impl Remote {
    pub fn open(&self, host: &str, path: &str) -> Result<Arc<RemoteWorkspace>, OpenError> {
        RemoteWorkspace::open(self.transport.clone(), self.retry, host, path)
    }

    /// Ask a host about itself (the connect dialog): protocol, version, claude and sign-in, and
    /// whether the folder is a prism workspace.
    pub fn check(&self, host: &str, path: &str) -> Result<Hello, OpenError> {
        let host = client::parse_host(host).map_err(OpenError::Unreachable)?;
        let c = Client::open(
            self.transport.as_ref(),
            &host,
            &HelloOptions {
                path: Some(path),
                signin: true,
            },
        )?;
        let hello = (*c.hello).clone();
        c.close();
        Ok(hello)
    }
}

/// What to offer when opening a remote workspace hits a problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fix {
    /// Nothing to change here: try again (after fixing it on the host, if the text says so).
    Retry,
    /// prism is missing or too old on the host: this command, run on this machine, puts the
    /// right one there.
    Install { command: String },
}

/// A problem opening `host`, in plain words, with what can be done about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnosis {
    /// One plain sentence.
    pub text: String,
    /// What the connection said, for a closed "Details" (X-01).
    pub details: String,
    pub fix: Fix,
    /// The workspace can still be opened (Board, Runs and Context work); only chat needs it fixed.
    pub can_open: bool,
}

/// Read what `hello` or the failure to say it means for the person. `None`: all is well.
pub fn diagnose(host: &str, r: &Result<Hello, OpenError>) -> Option<Diagnosis> {
    let d = |text: String, fix: Fix, can_open: bool| {
        Some(Diagnosis {
            text,
            details: String::new(),
            fix,
            can_open,
        })
    };
    match r {
        Err(OpenError::Unreachable(e)) => d(
            format!("I can't reach {host}."),
            Fix::Retry,
            false,
        )
        .map(|mut x| {
            x.details = client::first_line(e).to_string();
            x
        }),
        Err(OpenError::NotInstalled(_)) => d(
            format!("Prism isn't installed on {host}."),
            Fix::Install {
                command: format!("prism remote install {host}"),
            },
            false,
        ),
        Err(OpenError::TooOld(_)) => d(
            format!("Prism on {host} is too old for this version."),
            Fix::Install {
                command: format!("prism remote install {host}"),
            },
            false,
        ),
        Ok(h) if h.claude.version.is_none() => d(
            format!("Claude isn't installed on {host}. Install it there; chat needs it."),
            Fix::Retry,
            true,
        ),
        Ok(h) if h.logged_in == Some(false) => d(
            format!(
                "Claude isn't signed in on {host}. Sign in there (run `claude auth login`); chat needs it."
            ),
            Fix::Retry,
            true,
        ),
        Ok(_) => None,
    }
}

struct Conn {
    client: Option<Client>,
    attempt: u32,
}

struct Shared {
    host: String,
    path: String,
    transport: Arc<dyn Transport>,
    retry: Retry,
    conn: Mutex<Conn>,
    reconnected: AtomicBool,
    /// Raised each time the connection comes back.
    epoch: AtomicU64,
    closed: AtomicBool,
    viewers: AtomicU32,
    watchers: Mutex<Vec<Sender<WsEvent>>>,
    hello: Mutex<Hello>,
}

/// An open remote workspace. Dropping it closes the connection (sessions keep running there).
pub struct RemoteWorkspace {
    shared: Arc<Shared>,
}

impl Drop for RemoteWorkspace {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        if let Some(c) = self.shared.conn.lock().unwrap().client.take() {
            c.close();
        }
    }
}

impl Shared {
    fn live(&self) -> Option<Client> {
        self.conn
            .lock()
            .unwrap()
            .client
            .clone()
            .filter(Client::alive)
    }

    /// The connection `bad` is gone: forget it (unless it was already replaced).
    fn lost(&self, bad: &Client) {
        let mut g = self.conn.lock().unwrap();
        if g.client
            .as_ref()
            .is_some_and(|c| Arc::ptr_eq(&c.hello, &bad.hello))
        {
            g.client = None;
        }
    }

    fn down(&self) -> anyhow::Error {
        LinkDown {
            host: self.host.clone(),
        }
        .into()
    }

    fn rpc(&self, method: &str, params: Value) -> Result<Value> {
        let c = self.live().ok_or_else(|| self.down())?;
        let params = client::with_path(&self.path, params);
        // A cold start has a 30 second server-side deadline.
        let limit = if method == "session.start" {
            Duration::from_secs(45)
        } else {
            CALL_LIMIT
        };
        match c.call_for(method, params, limit) {
            Ok(v) => Ok(v),
            Err(CallError::Rpc(e)) => Err(anyhow!("{}", client::clean(&e.message))),
            Err(CallError::Lost) => {
                self.lost(&c);
                Err(self.down())
            }
        }
    }

    fn rpc_as<T: DeserializeOwned>(&self, method: &str, params: Value, key: &str) -> Result<T> {
        let v = self.rpc(method, params)?;
        serde_json::from_value(if key.is_empty() { v } else { v[key].clone() })
            .map_err(|e| bad_reply(method, e))
    }

    /// The supervisor: keep a connection up, stream the host's workspace events from it, and
    /// reconnect when it drops.
    fn supervise(self: Arc<Self>) {
        let mut attempt = 0u32;
        loop {
            if self.closed.load(Ordering::SeqCst) {
                return;
            }
            let client = match self.live() {
                Some(c) => c,
                None => {
                    attempt += 1;
                    self.conn.lock().unwrap().attempt = attempt;
                    match Client::open(
                        self.transport.as_ref(),
                        &self.host,
                        &HelloOptions {
                            path: Some(&self.path),
                            signin: false,
                        },
                    ) {
                        Ok(c) => {
                            *self.hello.lock().unwrap() = (*c.hello).clone();
                            {
                                let mut g = self.conn.lock().unwrap();
                                g.client = Some(c.clone());
                                g.attempt = 0;
                            }
                            attempt = 0;
                            self.epoch.fetch_add(1, Ordering::SeqCst);
                            self.reconnected.store(true, Ordering::SeqCst);
                            c
                        }
                        Err(_) => {
                            self.sleep(self.retry.pause(attempt));
                            continue;
                        }
                    }
                }
            };
            self.stream_events(&client);
            if self.closed.load(Ordering::SeqCst) {
                return;
            }
            if client.alive() {
                // The host cannot stream events (an older prism): just watch the connection.
                while client.alive() && !self.closed.load(Ordering::SeqCst) {
                    self.sleep(Duration::from_millis(250));
                }
            }
            self.lost(&client);
        }
    }

    fn sleep(&self, d: Duration) {
        let end = Instant::now() + d;
        while Instant::now() < end && !self.closed.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(20).min(d));
        }
    }

    /// Forward `ws.event` notifications to the watchers until the stream or the connection ends.
    fn stream_events(&self, c: &Client) {
        let Some(stream) = c.start("ws.watch", json!({ "path": self.path })) else {
            return;
        };
        loop {
            if self.closed.load(Ordering::SeqCst) {
                return;
            }
            match stream.rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Msg::Note { method, params }) if method == "ws.event" => {
                    if let Ok(e) = serde_json::from_value::<WsEvent>(params["event"].clone()) {
                        self.watchers
                            .lock()
                            .unwrap()
                            .retain(|w| w.send(e.clone()).is_ok());
                    }
                }
                Ok(Msg::Note { .. }) => {}
                Ok(Msg::Done(_)) | Ok(Msg::Lost) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

impl RemoteWorkspace {
    /// Connect to `host` and open `path` on it. Fails with the reason in words when the host
    /// cannot be reached, has no prism or an old one. Once open, the connection is kept up.
    pub fn open(
        transport: Arc<dyn Transport>,
        retry: Retry,
        host: &str,
        path: &str,
    ) -> Result<Arc<Self>, OpenError> {
        let host = client::parse_host(host).map_err(OpenError::Unreachable)?;
        let c = Client::open(
            transport.as_ref(),
            &host,
            &HelloOptions {
                path: Some(path),
                signin: false,
            },
        )?;
        crate::registry::record_remote(&host, path);
        let shared = Arc::new(Shared {
            host,
            path: path.to_string(),
            transport,
            retry,
            hello: Mutex::new((*c.hello).clone()),
            conn: Mutex::new(Conn {
                client: Some(c),
                attempt: 0,
            }),
            reconnected: AtomicBool::new(false),
            epoch: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            viewers: AtomicU32::new(0),
            watchers: Mutex::new(Vec::new()),
        });
        let s = shared.clone();
        std::thread::spawn(move || s.supervise());
        Ok(Arc::new(Self { shared }))
    }

    /// What the host said in `hello` (prism version, claude).
    pub fn hello(&self) -> Hello {
        self.shared.hello.lock().unwrap().clone()
    }

    /// How many times the connection has been (re)made.
    pub fn epoch(&self) -> u64 {
        self.shared.epoch.load(Ordering::SeqCst)
    }

    /// Run a prism command on the host, detached; returns its log id.
    pub fn run(&self, args: &[String]) -> Result<String> {
        let r = self.shared.rpc("run", json!({ "args": args }))?;
        Ok(r["log_id"].as_str().unwrap_or("").to_string())
    }
}

impl api::Workspace for RemoteWorkspace {
    fn name(&self) -> String {
        let p = self.shared.path.trim_end_matches(['/', '\\']);
        p.rsplit(['/', '\\'])
            .find(|s| !s.is_empty())
            .unwrap_or(p)
            .to_string()
    }

    fn host(&self) -> Option<String> {
        Some(self.shared.host.clone())
    }

    fn path(&self) -> String {
        self.shared.path.clone()
    }

    fn turn_diff(&self, chat: &str, id: &str) -> Result<crate::checkpoint::TurnDiff> {
        self.shared
            .rpc_as("git.diff", json!({"chat":chat, "checkpoint":id}), "")
    }

    fn project_files(&self, method: &str, params: &Value) -> Result<Value> {
        self.shared.rpc(method, params.clone())
    }

    fn runs(&self, since: Option<&str>) -> Result<History> {
        self.shared.rpc_as("runs", json!({ "since": since }), "")
    }

    fn context(&self, session: Option<&str>, probe: bool) -> Result<Breakdown> {
        self.shared
            .rpc_as("context", json!({ "session": session, "probe": probe }), "")
    }

    fn status(&self) -> Result<Summary> {
        let mut s: Summary = self.shared.rpc_as("status", json!({}), "")?;
        s.host = Some(self.shared.host.clone());
        s.path = self.shared.path.clone();
        s.name = api::Workspace::name(self);
        Ok(s)
    }

    fn watch(&self) -> Receiver<WsEvent> {
        let (tx, rx) = mpsc::channel();
        self.shared.watchers.lock().unwrap().push(tx);
        rx
    }

    fn sessions(&self) -> Result<Vec<SessionRow>> {
        self.shared.rpc_as("sessions", json!({}), "sessions")
    }

    fn choices(&self, harness: &str, refresh: bool) -> Result<crate::settings::ChatChoices> {
        self.shared.rpc_as(
            "chat.choices",
            json!({"harness":harness,"refresh":refresh}),
            "",
        )
    }
    fn settings(&self) -> Result<Settings> {
        self.shared.rpc_as("settings.get", json!({}), "")
    }

    fn settings_set(&self, key: &str, value: &Value) -> Result<String> {
        self.shared.rpc_as(
            "settings.set",
            json!({ "key": key, "value": value }),
            "message",
        )
    }

    fn settings_add(&self, section: &str, text: &str) -> Result<String> {
        self.shared.rpc_as(
            "settings.add",
            json!({ "section": section, "text": text }),
            "message",
        )
    }

    fn settings_remove(&self, section: &str, key: &str) -> Result<String> {
        self.shared.rpc_as(
            "settings.remove",
            json!({ "section": section, "key": key }),
            "message",
        )
    }

    fn settings_trust(&self, seen: Option<&BTreeMap<String, String>>) -> Result<String> {
        self.shared
            .rpc_as("settings.trust", json!({ "seen": seen }), "message")
    }

    fn settings_pin(&self, family: &str, pin: bool) -> Result<String> {
        self.shared.rpc_as(
            "settings.pin",
            json!({ "family": family, "pin": pin }),
            "message",
        )
    }

    fn reload(&self, items: &[String]) -> Result<ReloadReport> {
        self.shared.rpc_as("reload", json!({ "items": items }), "")
    }

    fn prepare_reload(&self) {
        // The host takes its snapshot of everything when it first reloads anything; a cheap item
        // does that, so a later reload says what changed since now.
        let _ = self.shared.rpc("reload", json!({ "items": ["agents"] }));
    }

    fn context_items(&self) -> Result<Vec<ContextItem>> {
        self.shared.rpc_as("context.items", json!({}), "items")
    }

    fn context_item(&self, name: &str) -> Result<String> {
        self.shared
            .rpc_as("context.item", json!({ "name": name }), "text")
    }

    fn attach_active(&self) -> Result<Option<Attached>> {
        let rows = self.sessions()?;
        Ok(rows
            .iter()
            .find(|r| r.is_active())
            .map(|r| self.attach(&r.id, r.model.clone(), 0)))
    }

    fn chat(&self, model: Option<&str>) -> Result<Attached> {
        if let Some(a) = self.attach_active()? {
            return Ok(a);
        }
        let mut params = json!({ "routed": true });
        if let Some(m) = model {
            params["model"] = json!(m);
        }
        let r = self.shared.rpc("session.start", params)?;
        let id = r["id"]
            .as_str()
            .ok_or_else(|| anyhow!("the host did not return a session id"))?;
        Ok(self.attach(id, model.unwrap_or("").to_string(), 0))
    }

    fn chat_fresh(&self, model: Option<&str>) -> Result<Attached> {
        for r in self.sessions()?.iter().filter(|r| r.is_active()) {
            self.stop_session(&r.id)?;
        }
        self.chat(model)
    }

    fn stop_session(&self, id: &str) -> Result<String> {
        let r = self
            .shared
            .rpc("session.control", json!({ "id": id, "cmd": "stop" }))?;
        Ok(r["message"].as_str().unwrap_or("").to_string())
    }

    fn logs(
        &self,
        log_id: Option<&str>,
        follow: bool,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Option<i64>> {
        let c = self.shared.live().ok_or_else(|| self.shared.down())?;
        let params = json!({ "path": self.shared.path, "log_id": log_id, "follow": follow });
        let r = c.call_with("logs", params, |m, p| {
            if m == "log" {
                on_text(&client::clean(p["text"].as_str().unwrap_or("")));
            }
        });
        match r {
            Ok(v) => Ok(v["exit_code"].as_i64()),
            Err(CallError::Rpc(e)) => Err(anyhow!("{}", client::clean(&e.message))),
            Err(CallError::Lost) => {
                self.shared.lost(&c);
                Err(self.shared.down())
            }
        }
    }

    fn link(&self) -> LinkState {
        let g = self.shared.conn.lock().unwrap();
        match &g.client {
            Some(c) if c.alive() => LinkState::Up,
            _ => LinkState::Reconnecting {
                attempt: g.attempt.max(1),
            },
        }
    }

    fn stage_upload(&self, name: &str, data: &[u8]) -> Result<String> {
        let r = self.shared.rpc(
            "upload.stage",
            json!({ "name": name, "data": crate::rpc::b64_encode(data) }),
        )?;
        r["path"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| anyhow!("the host did not say where it saved the file"))
    }

    fn discard_upload(&self, path: &str) -> Result<()> {
        self.shared.rpc("upload.discard", json!({ "file": path }))?;
        Ok(())
    }

    fn take_reconnected(&self) -> bool {
        self.shared.reconnected.swap(false, Ordering::SeqCst)
    }

    fn viewers(&self) -> u32 {
        self.shared.viewers.load(Ordering::SeqCst)
    }
}

impl RemoteWorkspace {
    /// Attach to session `id`, replaying its events after `from_seq`, and keep it attached
    /// through lost connections.
    pub fn attach(&self, id: &str, model: String, from_seq: u64) -> Attached {
        let (handle, wiring) = session::new_session();
        let (control, events) = handle.into_parts();
        let shared = self.shared.clone();
        let sid = id.to_string();
        std::thread::spawn(move || attach_loop(&shared, &sid, from_seq, wiring));
        Attached {
            id: id.to_string(),
            control,
            events,
            model,
        }
    }
}

/// A message the person sent that the inbox has not accepted yet.
struct Queued {
    cid: String,
    text: String,
    opts: crate::modes::SendOpts,
}

/// Unique across windows and processes, stable through retries of a send.
pub fn new_cid() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "c{}-{ns}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    )
}

/// What the person's session control asks, until it is closed or dropped.
enum Gone {
    No,
    /// Leave the session running and stop watching.
    Detach,
}

fn attach_loop(shared: &Shared, id: &str, from_seq: u64, w: session::SessionWiring) {
    let mut last = from_seq;
    let mut outbox: VecDeque<Queued> = VecDeque::new();
    let mut retry_at = None;
    // Own messages by cid, so the holder's record of them is not shown a second time.
    let mut own: Vec<String> = Vec::new();
    let mut control = None;
    loop {
        // Wait for a connection, taking in what the person types meanwhile.
        let client = loop {
            if shared.closed.load(Ordering::SeqCst) {
                return;
            }
            if let Gone::Detach = take_cmds(&w, &mut outbox, &mut own, &mut control) {
                return;
            }
            if let Some(c) = shared.live() {
                break c;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let Some(stream) = client.start(
            "session.attach",
            json!({ "path": shared.path, "id": id, "from_seq": last }),
        ) else {
            shared.lost(&client);
            continue;
        };
        loop {
            if shared.closed.load(Ordering::SeqCst) {
                return;
            }
            if let Gone::Detach = take_cmds(&w, &mut outbox, &mut own, &mut control) {
                let _ = client.call_for(
                    "session.detach",
                    json!({ "id": id }),
                    Duration::from_secs(2),
                );
                return;
            }
            // Hand the inbox what it has not accepted; a lost connection keeps it for later.
            let mut lost = false;
            while let Some(q) = outbox.front() {
                if retry_at.is_some_and(|at| Instant::now() < at) {
                    break;
                }
                let mut params =
                    json!({ "path": shared.path, "id": id, "text": q.text, "cid": q.cid });
                if let (Value::Object(m), Ok(Value::Object(o))) =
                    (&mut params, serde_json::to_value(&q.opts))
                {
                    m.extend(o);
                }
                let r = client.call_for("session.send", params, CALL_LIMIT);
                match r {
                    Ok(_) => {
                        retry_at = None;
                        outbox.pop_front();
                    }
                    Err(CallError::Lost) => {
                        lost = true;
                        break;
                    }
                    Err(CallError::Rpc(e)) if e.kind == ErrorKind::SessionRetry => {
                        // Leave the head and its cid in place. Poll the stream
                        // between attempts and report the delay only once.
                        if retry_at.is_none() {
                            let text = crate::templates::message(None, "session_pending", &[]);
                            if w.events.send(Event::Note { text }).is_err() {
                                return;
                            }
                        }
                        retry_at = Some(Instant::now() + Duration::from_secs(2));
                        break;
                    }
                    Err(CallError::Rpc(e)) => {
                        retry_at = None;
                        outbox.pop_front();
                        w.busy.store(false, Ordering::SeqCst);
                        let message = if e.kind == ErrorKind::SessionEnded {
                            "the session has ended".to_string()
                        } else {
                            client::clean(&e.message)
                        };
                        if w.events.send(Event::Error { message }).is_err() {
                            return;
                        }
                    }
                }
            }
            if outbox.is_empty() {
                if let Some(mut params) = control.take() {
                    params["path"] = json!(shared.path);
                    params["id"] = json!(id);
                    match client.call_for("session.control", params.clone(), CALL_LIMIT) {
                        // A choice is tied to one question. Never retry an interrupt
                        // that might have reached the host and stopped its turn.
                        Err(CallError::Lost)
                            if matches!(
                                params["cmd"].as_str(),
                                Some("choose" | "effort" | "model")
                            ) =>
                        {
                            control = Some(params);
                            lost = true;
                        }
                        Err(CallError::Rpc(e))
                            if matches!(
                                params["cmd"].as_str(),
                                Some("choose" | "effort" | "model")
                            ) =>
                        {
                            let _ = w.events.send(Event::Error {
                                message: client::clean(&e.message),
                            });
                        }
                        _ => {}
                    }
                }
            }
            if lost {
                shared.lost(&client);
                break;
            }
            match stream.rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Msg::Note { method, params }) => match method.as_str() {
                    "session.event" => {
                        let seq = params["seq"].as_u64().unwrap_or(0);
                        if seq <= last {
                            continue;
                        }
                        last = seq;
                        let Ok(mut event) =
                            serde_json::from_value::<Event>(params["event"].clone())
                        else {
                            continue;
                        };
                        match &mut event {
                            Event::User { cid, .. } => {
                                // Someone is sending: the session is working.
                                w.busy.store(true, Ordering::SeqCst);
                                if cid.as_ref().is_some_and(|c| own.contains(c)) {
                                    *cid = Some(OWN.to_string());
                                }
                            }
                            Event::Ask { id, .. } if id.starts_with("guard-") => {
                                w.busy.store(false, Ordering::SeqCst);
                            }
                            Event::Answered { id, key } if id.starts_with("guard-") => {
                                w.busy.store(key == "continue", Ordering::SeqCst);
                            }
                            Event::Done(_) | Event::Interrupted { .. } | Event::Error { .. } => {
                                w.busy.store(false, Ordering::SeqCst)
                            }
                            _ => {}
                        }
                        if w.events.send(event).is_err() {
                            return;
                        }
                    }
                    "session.viewers" => {
                        let n = params["viewers"].as_u64().unwrap_or(0);
                        shared
                            .viewers
                            .store(u32::try_from(n).unwrap_or(u32::MAX), Ordering::SeqCst);
                    }
                    _ => {}
                },
                Ok(Msg::Done(Ok(v))) => {
                    // `stopped`: the session is over and everything was sent. `detached` and
                    // `closed` mean this stream ended without the session ending.
                    if v["end"] == "stopped" {
                        return;
                    }
                    break;
                }
                Ok(Msg::Done(Err(e))) => {
                    let _ = w.events.send(Event::Error {
                        message: client::clean(&e.message),
                    });
                    return;
                }
                Ok(Msg::Lost) | Err(RecvTimeoutError::Disconnected) => {
                    shared.lost(&client);
                    break;
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

/// The `cid` the events of this client's own messages carry (the holder's record of a message
/// the person sent from this window).
pub const OWN: &str = "self";

fn take_cmds(
    w: &session::SessionWiring,
    outbox: &mut VecDeque<Queued>,
    own: &mut Vec<String>,
    control: &mut Option<Value>,
) -> Gone {
    if control.is_some() {
        return Gone::No;
    }
    loop {
        match w.cmds.try_recv() {
            Ok(Cmd::SandboxAnswer(..)) => {}
            Ok(Cmd::Send(text) | Cmd::HolderSend(text)) => {
                let cid = new_cid();
                own.push(cid.clone());
                outbox.push_back(Queued {
                    cid,
                    text,
                    opts: Default::default(),
                });
            }
            Ok(Cmd::SendRouted(text, opts)) => {
                let cid = new_cid();
                own.push(cid.clone());
                outbox.push_back(Queued { cid, text, opts });
            }
            Ok(Cmd::Interrupt) => {
                *control = Some(json!({"cmd":"interrupt", "ordered":true}));
                return Gone::No;
            }
            Ok(Cmd::Choose(ask, key)) => {
                *control = Some(json!({"cmd":"choose", "ask":ask, "key":key}));
                return Gone::No;
            }
            Ok(Cmd::Effort(level)) => {
                *control = Some(json!({"cmd":"effort", "level":level}));
                return Gone::No;
            }
            Ok(Cmd::Model(model, effort)) => {
                *control = Some(json!({"cmd":"model", "model":model, "effort":effort}));
                return Gone::No;
            }
            Ok(Cmd::Close) => return Gone::Detach,
            Err(mpsc::TryRecvError::Empty) => return Gone::No,
            // The control was dropped: nobody is left to send; still hand over what was queued.
            Err(mpsc::TryRecvError::Disconnected) => {
                return if outbox.is_empty() {
                    Gone::Detach
                } else {
                    Gone::No
                };
            }
        }
    }
}
