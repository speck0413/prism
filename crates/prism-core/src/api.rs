//! What a front end asks of a workspace, whether the folder is on this machine or another one.
//!
//! [`Workspace`] is the one trait the TUI and the egui app call for the runs, the context breakdown, live workspace events, sessions
//! and run logs. [`LocalWorkspace`] answers from the folder's files; `remote::RemoteWorkspace`
//! answers over the rpc protocol (`docs/REMOTE.md`). View code holds an `Arc<dyn Workspace>` and
//! never asks where it is.
//!
//! The same functions ([`session_rows`] and [`breakdown`]) answer the rpc server, so a
//! remote call and a local call run the same code on the machine that owns the files.

use crate::breakdown::Breakdown;
use crate::dashboard::Summary;
use crate::detached;
use crate::events::WsEvent;
use crate::reload::Reloadable;
use crate::session::SessionControl;
use crate::settings::{self, ContextItem, ReloadReport, Settings};
use crate::stats::History;
use crate::stream::Event;
use crate::workspace::Workspace as Folder;
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::mpsc::Receiver;
use std::sync::Arc;

/// One session as the rpc `sessions` method and the front ends show it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRow {
    pub id: String,
    pub status: String,
    pub stale: bool,
    /// Seconds since the holder's last heartbeat.
    #[serde(default)]
    pub heartbeat_age: u64,
    /// Unix seconds.
    #[serde(default)]
    pub started: u64,
    #[serde(default)]
    pub model: String,
    /// How many viewers are attached to it now.
    #[serde(default)]
    pub viewers: u32,
    /// The saved chat the session runs (empty: none).
    #[serde(default)]
    pub chat: String,
}

impl SessionRow {
    /// Running: not stopped, failed or stale.
    pub fn is_active(&self) -> bool {
        !self.stale && self.status != "stopped" && self.status != "error"
    }
}

/// The sessions of a workspace, newest first.
pub fn session_rows(ws: &Folder) -> Vec<SessionRow> {
    let cfg = detached::settings(ws);
    detached::list(ws)
        .into_iter()
        .map(|s| SessionRow {
            // Its holder is gone: the heartbeat ran out, or the process is no more.
            stale: s.is_gone(&cfg),
            heartbeat_age: detached::now().saturating_sub(s.heartbeat),
            status: s.status.name().to_string(),
            id: s.id,
            started: s.started,
            model: s.model,
            viewers: s.viewers,
            chat: s.chat,
        })
        .collect()
}

/// The context breakdown of a folder on this machine (`probe`: it may run one small cached call).
pub fn breakdown(ws: &Folder, session: Option<String>, probe: bool) -> Result<Breakdown> {
    let setup = crate::setup::Setup::load(ws)?;
    let backend = setup.backend(None)?;
    crate::context::breakdown(
        ws,
        &setup,
        backend.as_ref(),
        &crate::context::BreakdownOptions {
            session,
            probe,
            profile: None,
        },
    )
}

/// Whether the connection to a workspace's machine is up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Up,
    /// The connection dropped; the n-th try to get it back is under way (or waiting to retry).
    Reconnecting {
        attempt: u32,
    },
}

/// Returned by a call that could not be made because the connection is down. Front ends do not
/// show it as a problem: the status bar says "Reconnecting…" and the call is made again after.
#[derive(Debug)]
pub struct LinkDown {
    pub host: String,
}

impl std::fmt::Display for LinkDown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Reconnecting to {}…", self.host)
    }
}

impl std::error::Error for LinkDown {}

/// Whether an error is "the connection is down" (not worth a banner).
pub fn is_link_down(e: &anyhow::Error) -> bool {
    e.downcast_ref::<LinkDown>().is_some()
}

/// A chat session a front end is attached to: the same control and event stream a local
/// in-process session gives, so the chat views do not care where it runs.
pub struct Attached {
    pub id: String,
    pub control: SessionControl,
    pub events: Receiver<Event>,
    pub model: String,
}

/// A workspace, wherever it is.
pub trait Workspace: Send + Sync {
    /// The folder's name (`ws`).
    fn name(&self) -> String;
    /// The host of a remote workspace.
    fn host(&self) -> Option<String>;
    /// The path: on this machine, or on the host.
    fn path(&self) -> String;

    fn is_remote(&self) -> bool {
        self.host().is_some()
    }

    /// What a tab or title bar calls it: `ws`, or `ws · devai` for a remote one.
    fn title(&self) -> String {
        match self.host() {
            Some(h) => format!("{} · {h}", self.name()),
            None => self.name(),
        }
    }

    /// The dispatch records, oldest first (`since`: `YYYY-MM-DD`).
    fn runs(&self, since: Option<&str>) -> Result<History>;
    /// What fills the context window; `session` picks one (default: the latest).
    fn context(&self, session: Option<&str>, probe: bool) -> Result<Breakdown>;
    /// The workspace's own summary (what its dashboard card shows).
    fn status(&self) -> Result<Summary>;
    /// Live changes. The stream ends when the receiver is dropped.
    fn watch(&self) -> Receiver<WsEvent>;

    fn sessions(&self) -> Result<Vec<SessionRow>>;
    fn turn_diff(&self, chat: &str, id: &str) -> Result<crate::checkpoint::TurnDiff>;

    /// One of the read-only `files.*` / `git.*` methods (the Files screen), as the rpc server
    /// answers it: the tree, a file, a name search, what changed in git.
    fn project_files(&self, _method: &str, _params: &Value) -> Result<Value> {
        bail!("this workspace has no files to browse")
    }

    /// The settings views' data and the changes they make; the same on both kinds of workspace.
    fn settings(&self) -> Result<Settings>;
    fn choices(&self, harness: &str, refresh: bool) -> Result<crate::settings::ChatChoices>;
    fn settings_set(&self, key: &str, value: &Value) -> Result<String>;
    fn settings_add(&self, section: &str, text: &str) -> Result<String>;
    fn settings_remove(&self, section: &str, key: &str) -> Result<String>;
    /// Trust the extensions; `seen` is the code the person looked at (name to hash).
    fn settings_trust(&self, seen: Option<&BTreeMap<String, String>>) -> Result<String>;
    fn settings_pin(&self, family: &str, pin: bool) -> Result<String>;
    /// Re-read workspace items (names; none: all) and say what changed.
    fn reload(&self, items: &[String]) -> Result<ReloadReport>;
    /// Take what later reloads compare against (a reload then says what changed since now).
    fn prepare_reload(&self) {}
    /// What can be added to a message, and one item's text ready to add.
    fn context_items(&self) -> Result<Vec<ContextItem>>;
    fn context_item(&self, name: &str) -> Result<String>;

    /// Attach to the newest running detached session, or start one, replaying its events from the
    /// start. Only a remote workspace chats this way; a local one runs its chat in-process.
    fn chat(&self, _model: Option<&str>) -> Result<Attached> {
        bail!("this workspace chats in-process")
    }
    /// Attach to the newest running detached session if there is one (never starts one).
    fn attach_active(&self) -> Result<Option<Attached>> {
        Ok(None)
    }
    /// Start a session of its own: the ones running are stopped first (remote workspaces).
    fn chat_fresh(&self, _model: Option<&str>) -> Result<Attached> {
        bail!("this workspace chats in-process")
    }
    /// Stage a file for a message to this workspace's chat on its own computer; the path to send
    /// with the message (`SendOpts::files`). A local workspace stages with `attachments::stage`.
    fn stage_upload(&self, _name: &str, _data: &[u8]) -> Result<String> {
        bail!("this workspace stages files itself")
    }
    /// Remove a staged file that will not be sent.
    fn discard_upload(&self, _path: &str) -> Result<()> {
        Ok(())
    }
    /// End a detached session.
    fn stop_session(&self, _id: &str) -> Result<String> {
        bail!("this workspace has no detached sessions to stop here")
    }
    /// Text of a run log (`log_id`: default the newest), called with each chunk; the exit code
    /// when the run has ended.
    fn logs(
        &self,
        _log_id: Option<&str>,
        _follow: bool,
        _on_text: &mut dyn FnMut(&str),
    ) -> Result<Option<i64>> {
        bail!("this workspace has no remote logs")
    }

    fn link(&self) -> LinkState {
        LinkState::Up
    }
    /// True once after a lost connection came back (the front end then refreshes everything and
    /// says "Reconnected").
    fn take_reconnected(&self) -> bool {
        false
    }
    /// How many people look at the attached session (this one included); 0 when none.
    fn viewers(&self) -> u32 {
        0
    }
}

/// A workspace folder on this machine.
#[derive(Clone)]
pub struct LocalWorkspace {
    pub ws: Folder,
    /// What `reload` compares against; loaded by the first reload.
    reloader: Arc<std::sync::Mutex<Option<Reloadable>>>,
}

impl LocalWorkspace {
    /// The folder as a shareable `Workspace`.
    pub fn shared(ws: Folder) -> Arc<dyn Workspace> {
        Arc::new(Self {
            ws,
            reloader: Arc::default(),
        })
    }
}

impl Workspace for LocalWorkspace {
    fn name(&self) -> String {
        self.ws.root.file_name().map_or_else(
            || self.ws.root.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        )
    }

    fn host(&self) -> Option<String> {
        None
    }

    fn path(&self) -> String {
        self.ws.root.display().to_string()
    }

    fn turn_diff(&self, chat: &str, id: &str) -> Result<crate::checkpoint::TurnDiff> {
        crate::checkpoint::review(&self.ws.root, chat, id)
    }

    fn project_files(&self, method: &str, params: &Value) -> Result<Value> {
        crate::filesrpc::call(&self.ws.root, method, params).map_err(|e| anyhow!("{e}"))
    }

    fn runs(&self, since: Option<&str>) -> Result<History> {
        crate::stats::history(&self.ws, since)
    }

    fn context(&self, session: Option<&str>, probe: bool) -> Result<Breakdown> {
        breakdown(&self.ws, session.map(String::from), probe)
    }

    fn status(&self) -> Result<Summary> {
        Ok(crate::dashboard::summary(&crate::registry::Entry::local(
            self.path(),
        )))
    }

    fn watch(&self) -> Receiver<WsEvent> {
        crate::events::watch(&self.ws)
    }

    fn sessions(&self) -> Result<Vec<SessionRow>> {
        Ok(session_rows(&self.ws))
    }

    fn choices(&self, harness: &str, refresh: bool) -> Result<crate::settings::ChatChoices> {
        settings::choices_for(&self.ws, Some(harness), refresh)
    }
    fn settings(&self) -> Result<Settings> {
        settings::read(&self.ws)
    }

    fn settings_set(&self, key: &str, value: &Value) -> Result<String> {
        settings::set(&self.ws, key, value)
    }

    fn settings_add(&self, section: &str, text: &str) -> Result<String> {
        settings::add(&self.ws, section, text)
    }

    fn settings_remove(&self, section: &str, key: &str) -> Result<String> {
        settings::remove(&self.ws, section, key)
    }

    fn settings_trust(&self, seen: Option<&BTreeMap<String, String>>) -> Result<String> {
        settings::trust(&self.ws, seen)
    }

    fn settings_pin(&self, family: &str, pin: bool) -> Result<String> {
        settings::pin(&self.ws, family, pin)
    }

    fn reload(&self, items: &[String]) -> Result<ReloadReport> {
        let items = settings::parse_items(items)?;
        let mut rl = self.reloader.lock().unwrap_or_else(|e| e.into_inner());
        if rl.is_none() {
            *rl = Some(Reloadable::load(&self.ws)?);
        }
        let r = rl.as_mut().expect("loaded above").reload(&items)?;
        Ok((&r).into())
    }

    fn prepare_reload(&self) {
        let mut rl = self.reloader.lock().unwrap_or_else(|e| e.into_inner());
        if rl.is_none() {
            *rl = Reloadable::load(&self.ws).ok();
        }
    }

    fn context_items(&self) -> Result<Vec<ContextItem>> {
        settings::context_items(&self.ws)
    }

    fn context_item(&self, name: &str) -> Result<String> {
        settings::context_item(&self.ws, name)
    }
}

/// `Err` for a value the server sent that is not what was asked for.
pub fn bad_reply(what: &str, e: impl std::fmt::Display) -> anyhow::Error {
    anyhow!("the host's {what} was not understood ({e})")
}
