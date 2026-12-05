//! The home dashboard as data: one [`Summary`] per known workspace (local or remote), sorted so
//! what needs the person comes first. Front ends only render this.
//!
//! Local workspaces are read from their files: the board, task threads, dispatch records and
//! detached session state. Whether Claude is signed in comes from the caller (`Context`), because
//! asking means running `claude`. A remote workspace is asked through a [`RemoteProbe`]; with no
//! probe it is `unknown` with a reason. The CLI's probe calls the host's `harness rpc` `status`
//! method, which returns the host's own [`Summary`] as [`RemoteStatus::Summary`].

use crate::board::{self, Card, Color, Status};
use crate::detached::{self, now};
use crate::engine::iso_from_unix;
use crate::registry::Entry;
use crate::thread::{self, Kind as Tk};
use crate::workspace::Workspace;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    NeedsYou,
    Failed,
    Running,
    Idle,
    Done,
    /// A remote workspace nobody could ask (see `detail`), or a folder that is not set up.
    Unknown,
}

impl State {
    /// Sort rank: needs you, failed, running, idle, done; unknown last.
    fn rank(self) -> u8 {
        match self {
            Self::NeedsYou => 0,
            Self::Failed => 1,
            Self::Running => 2,
            Self::Idle => 3,
            Self::Done => 4,
            Self::Unknown => 5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Approval,
    SignIn,
    ConnectionLost,
    Guard,
    BlockedQuestion,
}

/// The owner's colours: done green, running yellow, failed red, idle grey. Needs you is its own
/// marker, never one of the four.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Colour {
    Green,
    Yellow,
    Red,
    Grey,
    NeedsYou,
}

impl From<Color> for Colour {
    fn from(c: Color) -> Self {
        match c {
            Color::Green => Self::Green,
            Color::Yellow => Self::Yellow,
            Color::Red => Self::Red,
            Color::Grey => Self::Grey,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: u32,
    pub title: String,
    /// The task's stage in plain words (`board::stage_word`), or `Blocked`.
    pub step: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub name: String,
    /// `null` for a workspace on this machine.
    pub host: Option<String>,
    pub path: String,
    pub state: State,
    pub needs_you_reason: Option<Reason>,
    /// Why the state is what it is, when it is not obvious (the error of an unreachable host).
    pub detail: Option<String>,
    pub task: Option<Task>,
    pub tasks_done: u32,
    pub tasks_total: u32,
    pub cost_today_usd: f64,
    /// UTC, `2026-12-05T10:00:00Z`.
    pub last_activity: Option<String>,
    /// How full the newest call's context window was, 0 to 100.
    pub context_pct: Option<u8>,
    pub colour: Colour,
    /// Unix seconds the workspace was last opened from a front end or the CLI.
    pub last_opened: u64,
}

impl Summary {
    fn base(entry: &Entry) -> Self {
        Self {
            name: entry.name(),
            host: entry.host.clone(),
            path: entry.path.clone(),
            state: State::Unknown,
            needs_you_reason: None,
            detail: None,
            task: None,
            tasks_done: 0,
            tasks_total: 0,
            cost_today_usd: 0.0,
            last_activity: None,
            context_pct: None,
            colour: Colour::Grey,
            last_opened: entry.last_opened,
        }
    }

    fn set(&mut self, state: State, reason: Option<Reason>) {
        self.state = state;
        self.needs_you_reason = reason;
        self.colour = match state {
            State::NeedsYou => Colour::NeedsYou,
            State::Failed => Colour::Red,
            State::Running => Colour::Yellow,
            State::Done => Colour::Green,
            State::Idle | State::Unknown => Colour::Grey,
        };
    }
}

/// What a remote host reported.
#[derive(Debug, Clone, PartialEq)]
pub enum RemoteStatus {
    /// Just the host's sessions (a probe that cannot get a full summary).
    Sessions(Vec<RemoteSession>),
    /// The `status` rpc method: the host's own summary. Name, host and path are
    /// replaced by the registry entry's.
    Summary(Box<Summary>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteSession {
    pub id: String,
    /// `starting`, `idle`, `working`, `stopped` or `error`.
    pub status: String,
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RemoteError {
    /// The host could not be reached or refused (needs the person: reconnect).
    ConnectionLost(String),
    /// This host cannot say (an old harness, say): `unknown` with this reason.
    Unsupported(String),
}

/// Asks a remote host about one workspace. The CLI implements it over ssh.
pub trait RemoteProbe {
    fn status(&self, host: &str, path: &str) -> Result<RemoteStatus, RemoteError>;
}

/// Everything a summary needs that is not in the workspace's files.
pub struct Context<'a> {
    /// Unix seconds, "now" for "cost today" and for staleness.
    pub now: u64,
    /// Claude's sign-in, when the caller knows it. `Some(false)` makes every local workspace
    /// need you (`sign_in`).
    pub signed_in: Option<bool>,
    pub remote: Option<&'a dyn RemoteProbe>,
}

impl Default for Context<'_> {
    fn default() -> Self {
        Self {
            now: now(),
            signed_in: None,
            remote: None,
        }
    }
}

/// The summary of one workspace with nothing known beyond its files.
pub fn summary(entry: &Entry) -> Summary {
    summary_with(entry, &Context::default())
}

pub fn summary_with(entry: &Entry, cx: &Context) -> Summary {
    match &entry.host {
        Some(host) => remote_summary(entry, host, cx),
        None => local_summary(entry, cx),
    }
}

/// Summaries of all entries, sorted: needs you, failed, running, idle, done; newest activity
/// first inside a group.
pub fn list(entries: &[Entry]) -> Vec<Summary> {
    list_with(entries, &Context::default())
}

pub fn list_with(entries: &[Entry], cx: &Context) -> Vec<Summary> {
    sort(entries.iter().map(|e| summary_with(e, cx)).collect())
}

pub fn sort(mut v: Vec<Summary>) -> Vec<Summary> {
    let when = |s: &Summary| {
        s.last_activity
            .clone()
            .unwrap_or_else(|| iso_from_unix(s.last_opened))
    };
    v.sort_by(|a, b| {
        a.state
            .rank()
            .cmp(&b.state.rank())
            .then_with(|| when(b).cmp(&when(a)))
            .then_with(|| a.name.cmp(&b.name))
    });
    v
}

// ---- remote ----

fn remote_summary(entry: &Entry, host: &str, cx: &Context) -> Summary {
    let mut s = Summary::base(entry);
    let Some(probe) = cx.remote else {
        // No way to ask this host from here: the person has to reconnect (HS-11).
        s.detail = Some(format!("Can't reach {host}"));
        s.set(State::NeedsYou, Some(Reason::ConnectionLost));
        return s;
    };
    match probe.status(host, &entry.path) {
        Err(RemoteError::ConnectionLost(why)) => {
            s.detail = Some(why);
            s.set(State::NeedsYou, Some(Reason::ConnectionLost));
        }
        Err(RemoteError::Unsupported(why)) => s.detail = Some(why),
        Ok(RemoteStatus::Summary(theirs)) => {
            let mut t = *theirs;
            t.name = s.name;
            t.host = s.host;
            t.path = s.path;
            t.last_opened = s.last_opened;
            return t;
        }
        Ok(RemoteStatus::Sessions(rows)) => {
            let live: Vec<&RemoteSession> = rows
                .iter()
                .filter(|r| !r.stale && r.status != "stopped" && r.status != "error")
                .collect();
            if live
                .iter()
                .any(|r| r.status == "working" || r.status == "starting")
            {
                s.set(State::Running, None);
            } else {
                s.set(State::Idle, None);
            }
        }
    }
    s
}

// ---- local ----

fn local_summary(entry: &Entry, cx: &Context) -> Summary {
    let mut s = Summary::base(entry);
    let ws = Workspace::at(&entry.path);
    if !ws.dir().is_dir() {
        s.detail = Some(if std::path::Path::new(&entry.path).is_dir() {
            "this folder is not set up yet".into()
        } else {
            "this folder was not found".into()
        });
        return s;
    }
    let board = match board::snapshot(&ws) {
        Ok(b) => b,
        Err(e) => {
            s.detail = Some(format!("{e:#}"));
            return s;
        }
    };
    let records = crate::stats::load(&ws, None).unwrap_or_default();
    let today = iso_from_unix(cx.now)[..10].to_string();
    s.cost_today_usd = records
        .iter()
        .filter(|r| r.ts.starts_with(&today))
        .map(|r| r.cost_usd)
        .sum::<f64>()
        // An empty f64 sum is -0.0, which prints as "$-0.00"; adding 0.0 makes it +0.0.
        + 0.0;
    let window = crate::config::Config::load(&ws)
        .map(|c| c.compaction.default_window)
        .unwrap_or(0)
        .max(1);
    s.context_pct = records
        .iter()
        .rev()
        .find(|r| r.peak_context_tokens > 0)
        .map(|r| (r.peak_context_tokens * 100 / window).min(100) as u8);

    let detached_cfg = detached::settings(&ws);
    let sessions: Vec<detached::State> = detached::list(&ws)
        .into_iter()
        .filter(|d| !d.status.is_over() && !d.is_stale(&detached_cfg))
        .collect();
    let dispatching = thread::dispatching_now(&ws);
    let live = !dispatching.is_empty()
        || sessions.iter().any(|d| {
            matches!(
                d.status,
                detached::Status::Working | detached::Status::Starting
            )
        });

    s.last_activity = records
        .last()
        .map(|r| r.ts.clone())
        .into_iter()
        .chain(board.cards.iter().map(|c| c.updated.clone()))
        .chain(sessions.iter().map(|d| iso_from_unix(d.updated)))
        .max();
    s.tasks_total = board.cards.len() as u32;
    s.tasks_done = board
        .cards
        .iter()
        .filter(|c| c.status == Status::Done)
        .count() as u32;

    // What needs the person, strongest first.
    let blocked: Vec<(&Card, Option<Reason>)> = board
        .cards
        .iter()
        .filter(|c| c.status == Status::Failed && (c.state == "blocked" || !live))
        .map(|c| (c, blocked_reason(&ws, c)))
        .collect();
    let waiting = board.cards.iter().find(|c| {
        c.waiting_for_human && c.status != Status::Done && !c.state.eq_ignore_ascii_case("done")
    });
    let pick = |r: Reason| blocked.iter().find(|(_, x)| *x == Some(r)).map(|(c, _)| *c);
    let attention: Option<(Reason, Option<&Card>)> = if cx.signed_in == Some(false) {
        Some((Reason::SignIn, None))
    } else if let Some(c) = waiting {
        Some((Reason::Approval, Some(c)))
    } else if let Some(c) = pick(Reason::BlockedQuestion) {
        Some((Reason::BlockedQuestion, Some(c)))
    } else {
        pick(Reason::Guard).map(|c| (Reason::Guard, Some(c)))
    };
    let failing = blocked.iter().find(|(_, r)| r.is_none()).map(|(c, _)| *c);

    let running_card = || {
        dispatching
            .iter()
            .find_map(|id| board.cards.iter().find(|c| c.id == *id))
            .or_else(|| {
                sessions
                    .iter()
                    .filter_map(|d| d.task)
                    .find_map(|id| board.cards.iter().find(|c| c.id == id))
            })
            .or_else(|| {
                board
                    .cards
                    .iter()
                    .find(|c| c.status == Status::InProgress && !c.waiting_for_human)
            })
    };

    let shown: Option<&Card>;
    if let Some((reason, card)) = attention {
        s.set(State::NeedsYou, Some(reason));
        shown = card.or_else(running_card);
    } else if let Some(c) = failing {
        s.set(State::Failed, None);
        shown = Some(c);
    } else if live {
        s.set(State::Running, None);
        shown = running_card();
    } else if s.tasks_total > 0 && s.tasks_done == s.tasks_total {
        s.set(State::Done, None);
        shown = None;
    } else {
        s.set(State::Idle, None);
        shown = None;
    }
    s.task = shown.map(|c| Task {
        id: c.id,
        title: c.title.clone(),
        step: if c.state == "blocked" {
            "Blocked".into()
        } else {
            board::stage_word(&c.state)
        },
    });
    s
}

/// Why a failed task needs the person: its newest guard or signal says (`None`: it simply failed).
fn blocked_reason(ws: &Workspace, c: &Card) -> Option<Reason> {
    let entries = thread::read(ws, c.id);
    let last = entries
        .iter()
        .rev()
        .find(|e| matches!(e.kind, Tk::Guard | Tk::Check | Tk::Error | Tk::Signal))?;
    match last.kind {
        Tk::Guard => Some(Reason::Guard),
        Tk::Signal if last.ref_str("signal") == Some("blocked") => Some(Reason::BlockedQuestion),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks;
    use serde_json::json;

    const NOW: u64 = 1_796_464_800; // 2026-12-05T10:00:00Z

    fn cx() -> Context<'static> {
        Context {
            now: NOW,
            signed_in: None,
            remote: None,
        }
    }

    fn project() -> (tempfile::TempDir, Workspace, Entry) {
        let d = tempfile::tempdir().unwrap();
        crate::init::init(d.path()).unwrap();
        let e = Entry::local(d.path().display().to_string());
        let ws = Workspace::at(d.path());
        (d, ws, e)
    }

    fn rec(ws: &Workspace, ts: &str, cost: f64, peak: u64) {
        let line = json!({
            "ts": ts, "session_id": "s", "model": "m", "duration_ms": 1, "num_turns": 1,
            "input_tokens": 1, "output_tokens": 1, "cache_read_tokens": 0, "cache_creation_tokens": 0,
            "cost_usd": cost, "tool_counts": {}, "is_error": false, "permission_denials": [],
            "transcript": "", "peak_context_tokens": peak
        });
        std::fs::create_dir_all(ws.runs_dir()).unwrap();
        detached::append_line(&ws.dispatches_path(), &line.to_string()).unwrap();
    }

    fn sum(e: &Entry) -> Summary {
        summary_with(e, &cx())
    }

    #[test]
    fn an_empty_project_is_idle_with_no_task() {
        let (_d, _ws, e) = project();
        let s = sum(&e);
        assert_eq!((s.state, s.colour), (State::Idle, Colour::Grey));
        assert_eq!((s.tasks_done, s.tasks_total), (0, 0));
        assert!(s.task.is_none() && s.needs_you_reason.is_none());
        assert_eq!(s.host, None);
    }

    #[test]
    fn all_tasks_done_is_done_and_green() {
        let (_d, ws, e) = project();
        for t in ["a", "b"] {
            let t = tasks::add(&ws, t, "", "tdd").unwrap();
            tasks::set_state(&ws, t.id, "done", "").unwrap();
        }
        let s = sum(&e);
        assert_eq!((s.state, s.colour), (State::Done, Colour::Green));
        assert_eq!((s.tasks_done, s.tasks_total), (2, 2));
    }

    #[test]
    fn a_task_waiting_for_approval_needs_you() {
        let (_d, ws, e) = project();
        let t = tasks::add(&ws, "Login page", "", "tdd").unwrap();
        tasks::set_state(&ws, t.id, "approve", "").unwrap();
        let s = sum(&e);
        assert_eq!(s.state, State::NeedsYou);
        assert_eq!(s.needs_you_reason, Some(Reason::Approval));
        assert_eq!(s.colour, Colour::NeedsYou);
        assert_eq!(s.task.unwrap().title, "Login page");
    }

    #[test]
    fn a_blocked_task_is_failed_a_blocked_signal_is_a_question_a_guard_is_a_guard() {
        let (_d, ws, e) = project();
        let t = tasks::add(&ws, "a", "", "tdd").unwrap();
        tasks::set_state(&ws, t.id, "blocked", "").unwrap();
        thread::record(
            &ws,
            t.id,
            Tk::Check,
            "flow",
            "failed",
            json!({"passed": false}),
        );
        let s = sum(&e);
        assert_eq!(
            (s.state, s.colour, s.needs_you_reason),
            (State::Failed, Colour::Red, None)
        );
        assert_eq!(s.task.as_ref().unwrap().step, "Blocked");

        thread::record(
            &ws,
            t.id,
            Tk::Signal,
            "tdd-red",
            "which database?",
            json!({"signal": "blocked"}),
        );
        let s = sum(&e);
        assert_eq!(s.needs_you_reason, Some(Reason::BlockedQuestion));

        thread::record(
            &ws,
            t.id,
            Tk::Guard,
            "tdd-red",
            "too many turns",
            json!({"rule": "turns"}),
        );
        let s = sum(&e);
        assert_eq!(
            (s.state, s.needs_you_reason),
            (State::NeedsYou, Some(Reason::Guard))
        );
    }

    #[test]
    fn a_running_dispatch_is_running_yellow_with_the_step_in_plain_words() {
        let (_d, ws, e) = project();
        let t = tasks::add(&ws, "Login page", "", "tdd").unwrap();
        tasks::set_state(&ws, t.id, "red", "").unwrap();
        thread::record(
            &ws,
            t.id,
            Tk::AttemptStarted,
            "flow",
            "",
            json!({"state": "red", "attempt": 1}),
        );
        let _marker = thread::dispatching(&ws, t.id);
        let s = sum(&e);
        assert_eq!((s.state, s.colour), (State::Running, Colour::Yellow));
        let task = s.task.unwrap();
        assert_eq!((task.id, task.step.as_str()), (t.id, "Writing tests"));
        drop(_marker);
        // Nobody works on it any more: idle, not running forever.
        assert_eq!(sum(&e).state, State::Idle);
    }

    #[test]
    fn a_live_detached_session_counts_as_running_and_a_stale_one_does_not() {
        let (_d, ws, e) = project();
        let (_id, paths) = detached::create(&ws).unwrap();
        let mut st = detached::State::new("x", "m");
        st.status = detached::Status::Working;
        paths.write_state(&st).unwrap();
        assert_eq!(sum(&e).state, State::Running);
        st.heartbeat -= 100;
        paths.write_state(&st).unwrap();
        assert_eq!(sum(&e).state, State::Idle);
    }

    #[test]
    fn signing_out_needs_you_before_anything_else() {
        let (_d, ws, e) = project();
        tasks::add(&ws, "a", "", "tdd").unwrap();
        let s = summary_with(
            &e,
            &Context {
                signed_in: Some(false),
                ..cx()
            },
        );
        assert_eq!(
            (s.state, s.needs_you_reason),
            (State::NeedsYou, Some(Reason::SignIn))
        );
        let s = summary_with(
            &e,
            &Context {
                signed_in: Some(true),
                ..cx()
            },
        );
        assert_eq!(s.state, State::Idle);
    }

    #[test]
    fn cost_today_context_and_last_activity_come_from_the_dispatch_records() {
        let (_d, ws, e) = project();
        rec(&ws, "2026-12-04T23:59:00.000Z", 1.0, 0);
        rec(&ws, "2026-12-05T08:00:00.000Z", 0.5, 20_000);
        rec(&ws, "2026-12-05T09:00:00.000Z", 0.25, 100_000);
        let s = sum(&e);
        assert!((s.cost_today_usd - 0.75).abs() < 1e-9);
        assert_eq!(s.context_pct, Some(50));
        assert_eq!(s.last_activity.as_deref(), Some("2026-12-05T09:00:00.000Z"));
    }

    #[test]
    fn a_fresh_workspace_costs_positive_zero_today() {
        let (_d, _ws, e) = project();
        let s = sum(&e);
        assert_eq!(s.cost_today_usd, 0.0);
        assert!(s.cost_today_usd.is_sign_positive(), "no \"$-0.00\"");
    }

    #[test]
    fn a_missing_or_unset_folder_is_unknown_with_a_reason() {
        let s = sum(&Entry::local("/definitely/not/here"));
        assert_eq!(s.state, State::Unknown);
        assert!(s.detail.unwrap().contains("not found"));
        let d = tempfile::tempdir().unwrap();
        let s = sum(&Entry::local(d.path().display().to_string()));
        assert!(s.detail.unwrap().contains("not set up"));
    }

    struct Fake(Result<RemoteStatus, RemoteError>);
    impl RemoteProbe for Fake {
        fn status(&self, _: &str, _: &str) -> Result<RemoteStatus, RemoteError> {
            self.0.clone()
        }
    }

    fn remote_with(r: Result<RemoteStatus, RemoteError>) -> Summary {
        let f = Fake(r);
        let cx = Context {
            remote: Some(&f),
            ..cx()
        };
        summary_with(&Entry::remote("box", "~/shop"), &cx)
    }

    #[test]
    fn remote_entries_use_the_probe_or_need_a_reconnect() {
        // No way to ask the host: it reads "Reconnect", needs you, and sorts with needs-you.
        let s = summary_with(&Entry::remote("box", "~/shop"), &cx());
        assert_eq!(
            (
                s.state,
                s.needs_you_reason,
                s.name.as_str(),
                s.host.as_deref()
            ),
            (
                State::NeedsYou,
                Some(Reason::ConnectionLost),
                "shop",
                Some("box")
            )
        );
        assert_eq!(s.detail.as_deref(), Some("Can't reach box"));
        assert_eq!(s.colour, Colour::NeedsYou);

        let row = |status: &str, stale| RemoteSession {
            id: "a".into(),
            status: status.into(),
            stale,
        };
        assert_eq!(
            remote_with(Ok(RemoteStatus::Sessions(vec![row("working", false)]))).state,
            State::Running
        );
        assert_eq!(
            remote_with(Ok(RemoteStatus::Sessions(vec![row("working", true)]))).state,
            State::Idle
        );
        assert_eq!(
            remote_with(Ok(RemoteStatus::Sessions(vec![row("idle", false)]))).state,
            State::Idle
        );
        assert_eq!(
            remote_with(Ok(RemoteStatus::Sessions(vec![]))).state,
            State::Idle
        );

        let lost = remote_with(Err(RemoteError::ConnectionLost("ssh failed".into())));
        assert_eq!(
            (lost.state, lost.needs_you_reason),
            (State::NeedsYou, Some(Reason::ConnectionLost))
        );
        assert_eq!(lost.detail.as_deref(), Some("ssh failed"));
        let no = remote_with(Err(RemoteError::Unsupported("old harness".into())));
        assert_eq!(no.state, State::Unknown);
    }

    #[test]
    fn a_future_rpc_summary_is_taken_whole_but_keeps_the_entry_identity() {
        let mut theirs = Summary::base(&Entry::local("/x/other"));
        theirs.set(State::Done, None);
        theirs.tasks_total = 4;
        let s = remote_with(Ok(RemoteStatus::Summary(Box::new(theirs))));
        assert_eq!((s.state, s.tasks_total), (State::Done, 4));
        assert_eq!(
            (s.name.as_str(), s.host.as_deref(), s.path.as_str()),
            ("shop", Some("box"), "~/shop")
        );
    }

    fn fake(name: &str, state: State, act: Option<&str>) -> Summary {
        let mut s = Summary::base(&Entry::local(format!("/w/{name}")));
        s.set(state, None);
        s.last_activity = act.map(String::from);
        s
    }

    #[test]
    fn the_list_sorts_by_group_then_newest_first() {
        let v = sort(vec![
            fake("done1", State::Done, Some("2026-12-05T09:00:00Z")),
            fake("idle-old", State::Idle, Some("2026-12-01T00:00:00Z")),
            fake("run", State::Running, Some("2026-12-05T01:00:00Z")),
            fake("fail", State::Failed, Some("2026-12-02T00:00:00Z")),
            fake("need-old", State::NeedsYou, Some("2026-12-03T00:00:00Z")),
            fake("need-new", State::NeedsYou, Some("2026-12-04T00:00:00Z")),
            fake("idle-new", State::Idle, Some("2026-12-04T00:00:00Z")),
            fake("unk", State::Unknown, None),
        ]);
        let names: Vec<&str> = v.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            ["need-new", "need-old", "fail", "run", "idle-new", "idle-old", "done1", "unk"]
        );
    }

    #[test]
    fn list_summarises_every_entry_and_the_json_has_stable_keys() {
        let (_d, ws, e) = project();
        let t = tasks::add(&ws, "Login", "", "tdd").unwrap();
        tasks::set_state(&ws, t.id, "approve", "").unwrap();
        let v = list_with(&[Entry::remote("box", "/p"), e], &cx());
        assert_eq!(v[0].state, State::NeedsYou);
        let j = serde_json::to_value(&v[0]).unwrap();
        for k in [
            "name",
            "host",
            "path",
            "state",
            "needs_you_reason",
            "detail",
            "task",
            "tasks_done",
            "tasks_total",
            "cost_today_usd",
            "last_activity",
            "context_pct",
            "colour",
            "last_opened",
        ] {
            assert!(j.get(k).is_some(), "missing {k}");
        }
        assert_eq!(j["state"], "needs_you");
        assert_eq!(j["needs_you_reason"], "approval");
        assert_eq!(j["colour"], "needs_you");
        assert_eq!(j["task"]["step"], "approve");
    }
}
