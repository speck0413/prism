//! What a front end asks of a workspace, whether the folder is on this machine or another one.
//!
//! [`Workspace`] is the one trait the TUI and the egui app call for the board, a task's thread and
//! conversation, the runs, the context breakdown, task actions, live workspace events, sessions
//! and run logs. [`LocalWorkspace`] answers from the folder's files; `remote::RemoteWorkspace`
//! answers over the rpc protocol (`docs/REMOTE.md`). View code holds an `Arc<dyn Workspace>` and
//! never asks where it is.
//!
//! The same functions ([`run_action`], [`breakdown`], [`session_rows`]) answer the rpc server, so a
//! remote call and a local call run the same code on the machine that owns the files.

use crate::board::Board;
use crate::breakdown::Breakdown;
use crate::conversation::Turn;
use crate::dashboard::Summary;
use crate::engine::DispatchRecord;
use crate::events::WsEvent;
use crate::ext::Extensions;
use crate::reload::Reloadable;
use crate::session::SessionControl;
use crate::settings::{self, ContextItem, ReloadReport, Settings};
use crate::stream::Event;
use crate::thread::{self, Delivery};
use crate::workspace::Workspace as Folder;
use crate::{actions, board, conversation, detached, tasks};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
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
    #[serde(default)]
    pub task: Option<u32>,
    /// How many viewers are attached to it now.
    #[serde(default)]
    pub viewers: u32,
    /// The chat mode of a session that routes its messages (`auto`, `chat`, `code`).
    #[serde(default)]
    pub mode: String,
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
            stale: s.is_stale(&cfg),
            heartbeat_age: detached::now().saturating_sub(s.heartbeat),
            status: s.status.name().to_string(),
            id: s.id,
            started: s.started,
            model: s.model,
            task: s.task,
            viewers: s.viewers,
            mode: s.mode,
        })
        .collect()
}

/// What the planner is asked: a request as it is, or a chat for the host to frame as the
/// request (the host's own templates say how).
#[derive(Debug, Clone, PartialEq)]
pub enum PlanInput {
    Request(String),
    /// `(from the person, text)` per turn, oldest first.
    Chat(Vec<(bool, String)>),
}

/// What the planner did.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlanOutcome {
    pub added: Vec<TaskRef>,
    #[serde(default)]
    pub text: String,
}

/// Run the planner in a folder on this machine. `tier`: `auto`, `quick`, `standard` or `full`
/// for this request, else `[flow] tier`.
pub fn plan(ws: &Folder, input: &PlanInput, tier: Option<&str>) -> Result<PlanOutcome> {
    let setup = crate::setup::Setup::load(ws)?;
    let request = match input {
        PlanInput::Request(r) => r.clone(),
        PlanInput::Chat(turns) => crate::modes::handoff_request(ws, turns),
    };
    let flow = crate::planner::tier(&setup.config, tier);
    let planned = crate::planner::plan(ws, &setup, &request, &flow)?;
    Ok(PlanOutcome {
        added: planned
            .added
            .into_iter()
            .map(|t| TaskRef {
                id: t.id,
                title: t.title,
                state: t.state,
            })
            .collect(),
        text: planned.text,
    })
}

/// What a person can do to a task.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Approve {
        id: u32,
        note: String,
    },
    Reject {
        id: u32,
        note: String,
    },
    Retry {
        id: u32,
        note: String,
    },
    Move {
        id: u32,
        to: String,
        note: String,
    },
    /// Feedback for the task's agent.
    Note {
        id: u32,
        text: String,
    },
    /// Start `flow run <id>` detached.
    RunNow {
        id: u32,
    },
}

impl Action {
    /// The rpc method that does it.
    pub fn method(&self) -> &'static str {
        match self {
            Self::Approve { .. } => "actions.approve",
            Self::Reject { .. } => "actions.reject",
            Self::Retry { .. } => "actions.retry",
            Self::Move { .. } => "actions.move",
            Self::Note { .. } => "actions.note",
            Self::RunNow { .. } => "actions.run",
        }
    }

    /// The rpc params (without `path`).
    pub fn params(&self) -> Value {
        match self {
            Self::Approve { id, note } | Self::Reject { id, note } | Self::Retry { id, note } => {
                json!({ "id": id, "note": note })
            }
            Self::Move { id, to, note } => json!({ "id": id, "to": to, "note": note }),
            Self::Note { id, text } => json!({ "id": id, "text": text }),
            Self::RunNow { id } => json!({ "id": id }),
        }
    }
}

/// What an action did.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    /// The task's state afterwards (`todo`, a workflow state, `blocked`, `done`).
    #[serde(default)]
    pub state: String,
    /// For a note: where it went.
    #[serde(default)]
    pub delivery: Option<Delivery>,
    /// For a run: the log being written (on the machine that runs it).
    #[serde(default)]
    pub log: Option<String>,
}

/// Do an action in a folder on this machine.
pub fn run_action(ws: &Folder, a: &Action) -> Result<Outcome> {
    let (ext, _) = Extensions::load(ws);
    let state = |t: tasks::Task| Outcome {
        state: t.state,
        ..Outcome::default()
    };
    Ok(match a {
        Action::Approve { id, note } => state(actions::approve(ws, &ext, *id, note)?),
        Action::Reject { id, note } => state(actions::reject(ws, &ext, *id, note)?),
        Action::Retry { id, note } => state(actions::retry(ws, &ext, *id, note)?),
        Action::Move { id, to, note } => state(actions::move_to(ws, &ext, *id, to, note)?),
        Action::Note { id, text } => Outcome {
            delivery: Some(actions::note(ws, *id, text)?),
            ..Outcome::default()
        },
        Action::RunNow { id } => Outcome {
            log: Some(
                actions::run_now(ws, &actions::harness_exe(), *id)?
                    .display()
                    .to_string(),
            ),
            ..Outcome::default()
        },
    })
}

/// A task as the front ends need it after adding one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskRef {
    pub id: u32,
    pub title: String,
    pub state: String,
}

/// The newest check log of a task and its text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckLog {
    /// Where it is (on the machine that owns the workspace).
    pub path: String,
    pub text: String,
}

/// The newest check log of a task: the one its last check entry names, else the newest file in
/// `runs/checks` for it.
pub fn check_log(ws: &Folder, id: u32) -> Option<CheckLog> {
    let named = thread::read(ws, id)
        .into_iter()
        .rev()
        .find(|e| e.kind == thread::Kind::Check)
        .and_then(|e| e.ref_str("log").map(|p| ws.root.join(p)))
        .filter(|p| p.is_file());
    let path = named.or_else(|| {
        let prefix = format!("{id:04}-");
        std::fs::read_dir(ws.checks_dir())
            .ok()?
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
            .map(|e| e.path())
    })?;
    let text = std::fs::read_to_string(&path).ok()?;
    Some(CheckLog {
        path: path.display().to_string(),
        text,
    })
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
    /// The mode the session was left in, when it routes its messages.
    pub mode: Option<crate::modes::Mode>,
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

    fn board(&self) -> Result<Board>;
    fn thread(&self, id: u32) -> Result<Vec<thread::Entry>>;
    fn conversation(&self, id: u32) -> Result<Vec<Turn>>;
    /// The dispatch records, oldest first (`since`: `YYYY-MM-DD`).
    fn runs(&self, since: Option<&str>) -> Result<Vec<DispatchRecord>>;
    /// What fills the context window; `session` picks one (default: the latest).
    fn context(&self, session: Option<&str>, probe: bool) -> Result<Breakdown>;
    fn workflow_names(&self) -> Result<Vec<String>>;
    fn add_task(&self, title: &str, workflow: &str) -> Result<TaskRef>;
    fn act(&self, action: &Action) -> Result<Outcome>;
    fn check_log(&self, id: u32) -> Result<Option<CheckLog>>;
    /// The workspace's own summary (what its dashboard card shows).
    fn status(&self) -> Result<Summary>;
    /// Live changes. The stream ends when the receiver is dropped.
    fn watch(&self) -> Receiver<WsEvent>;

    fn sessions(&self) -> Result<Vec<SessionRow>>;

    /// Ask the planner to split a request (or a chat) into tasks. The tasks also show up through
    /// [`watch`](Self::watch). `tier` is the workflow for this request only.
    fn plan(&self, input: &PlanInput, tier: Option<&str>) -> Result<PlanOutcome>;
    /// The settings views' data and the changes they make; the same on both kinds of workspace.
    fn settings(&self) -> Result<Settings>;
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

    fn board(&self) -> Result<Board> {
        board::snapshot(&self.ws)
    }

    fn thread(&self, id: u32) -> Result<Vec<thread::Entry>> {
        Ok(thread::read(&self.ws, id))
    }

    fn conversation(&self, id: u32) -> Result<Vec<Turn>> {
        conversation::for_task(&self.ws, id)
    }

    fn runs(&self, since: Option<&str>) -> Result<Vec<DispatchRecord>> {
        crate::stats::load(&self.ws, since)
    }

    fn context(&self, session: Option<&str>, probe: bool) -> Result<Breakdown> {
        breakdown(&self.ws, session.map(String::from), probe)
    }

    fn workflow_names(&self) -> Result<Vec<String>> {
        Ok(crate::edit::workflow_names(&self.ws))
    }

    fn add_task(&self, title: &str, workflow: &str) -> Result<TaskRef> {
        let t = tasks::add(&self.ws, title, "", workflow)?;
        Ok(TaskRef {
            id: t.id,
            title: t.title,
            state: t.state,
        })
    }

    fn act(&self, action: &Action) -> Result<Outcome> {
        run_action(&self.ws, action)
    }

    fn check_log(&self, id: u32) -> Result<Option<CheckLog>> {
        Ok(check_log(&self.ws, id))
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

    fn plan(&self, input: &PlanInput, tier: Option<&str>) -> Result<PlanOutcome> {
        plan(&self.ws, input, tier)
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
