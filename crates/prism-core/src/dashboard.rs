//! The home dashboard as data: one [`Summary`] per known workspace (local or remote), sorted so
//! what needs the person comes first. Front ends only render this.
//!
//! Local workspaces are read from their files: dispatch records, the run lock and detached
//! session state. Whether Claude is signed in comes from the caller (`Context`), because
//! asking means running `claude`. A remote workspace is asked through a [`RemoteProbe`]; with no
//! probe it is `unknown` with a reason. The CLI's probe calls the host's `prism rpc` `status`
//! method, which returns the host's own [`Summary`] as [`RemoteStatus::Summary`].

use crate::detached::{self, now};
use crate::engine::iso_from_unix;
use crate::registry::Entry;
use crate::workspace::Workspace;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    NeedsYou,
    Failed,
    Running,
    /// Nothing runs and a chat is held by a usage limit (`detail` has its reset words).
    Held,
    Idle,
    /// A remote workspace nobody could ask (see `detail`), or a folder that is not set up.
    Unknown,
    /// A local project whose folder is gone (deleted, moved, or a drive that is off). Kept in
    /// the list until the person removes it.
    Missing,
}

impl State {
    /// Sort rank: needs you, failed, running, idle; unknown last.
    fn rank(self) -> u8 {
        match self {
            Self::NeedsYou => 0,
            Self::Failed => 1,
            Self::Running => 2,
            Self::Held => 3,
            Self::Idle => 4,
            Self::Unknown => 5,
            Self::Missing => 6,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    SignIn,
    ConnectionLost,
    /// A run failed its check twice and waits for the user to choose.
    Choose,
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
    /// Held by a usage limit.
    Purple,
    NeedsYou,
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
            State::Held => Colour::Purple,
            State::Idle | State::Unknown | State::Missing => Colour::Grey,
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
    /// This host cannot say (an old prism, say): `unknown` with this reason.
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
    if !std::path::Path::new(&entry.path).is_dir() {
        s.detail = Some("this folder was not found".into());
        s.set(State::Missing, None);
        return s;
    }
    if !ws.dir().is_dir() {
        s.detail = Some("this folder is not set up yet".into());
        return s;
    }
    let history = crate::stats::history(&ws, None).unwrap_or_default();
    let records = &history.records;
    // "Today" on this machine's clock (F-03: it rolled over at UTC midnight).
    let today = crate::text::local_iso(cx.now)[..10].to_string();
    s.cost_today_usd = records
        .iter()
        .filter(|r| {
            crate::text::unix_from_iso(&r.ts)
                .is_some_and(|u| crate::text::local_iso(u).starts_with(&today))
        })
        .map(|r| r.cost_usd)
        .sum::<f64>()
        // An empty f64 sum is -0.0, which prints as "$-0.00"; adding 0.0 makes it +0.0.
        + 0.0;
    let window = crate::compaction::DEFAULT_WINDOW;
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
    let live = crate::runstate::RunLock::held(&ws)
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
        .chain(sessions.iter().map(|d| iso_from_unix(d.updated)))
        .max();

    let waiting = crate::runstate::RunState::load(&ws, 0, "run").and_then(|r| r.needs_you);
    if cx.signed_in == Some(false) {
        s.set(State::NeedsYou, Some(Reason::SignIn));
    } else if let Some(n) = waiting.filter(|_| !live) {
        s.detail = Some(n.why);
        s.set(State::NeedsYou, Some(Reason::Choose));
    } else if live {
        // What the run is working on (B-09: a Running card said "Nothing running").
        let request = crate::runstate::RunState::load(&ws, 0, "run")
            .map(|r| r.request)
            .filter(|r| crate::runstate::RunLock::held(&ws) && !r.trim().is_empty());
        s.detail = request.map(|r| {
            crate::templates::message(Some(&ws), "dash_run_now", &[("request", r.trim())])
        });
        s.set(State::Running, None);
    } else if let Some(until) = sessions.iter().find_map(|d| d.limit.clone()) {
        s.detail = Some(crate::fallback::held_text(&until));
        s.set(State::Held, None);
    } else if history.failed() > 0 {
        s.set(State::Failed, None);
    } else {
        s.set(State::Idle, None);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn an_empty_project_is_idle() {
        let (_d, _ws, e) = project();
        let s = sum(&e);
        assert_eq!((s.state, s.colour), (State::Idle, Colour::Grey));
        assert!(s.needs_you_reason.is_none());
        assert_eq!(s.host, None);
    }

    #[test]
    fn a_held_run_lock_is_running() {
        let (_d, ws, e) = project();
        let lock = crate::runstate::RunLock::take(&ws).unwrap();
        assert_eq!(sum(&e).state, State::Running);
        drop(lock);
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
    fn a_chat_held_by_a_usage_limit_is_held_and_purple_with_its_reset_words() {
        let (_d, ws, e) = project();
        let (_id, paths) = detached::create(&ws).unwrap();
        let mut st = detached::State::new("x", "m");
        st.status = detached::Status::Idle;
        st.limit = Some("until 6:50".into());
        paths.write_state(&st).unwrap();
        let s = sum(&e);
        assert_eq!((s.state, s.colour), (State::Held, Colour::Purple));
        assert_eq!(
            s.detail.as_deref(),
            Some("Held by a usage limit, until 6:50")
        );
        assert_eq!(serde_json::to_value(&s).unwrap()["state"], "held");
        // Working beats held; cleared, the project is idle again.
        st.status = detached::Status::Working;
        paths.write_state(&st).unwrap();
        assert_eq!(sum(&e).state, State::Running);
        st.status = detached::Status::Idle;
        st.limit = None;
        paths.write_state(&st).unwrap();
        assert_eq!(sum(&e).state, State::Idle);
    }

    #[test]
    fn signing_out_needs_you_before_anything_else() {
        let (_d, _ws, e) = project();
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
    fn a_missing_folder_is_missing_and_an_unset_one_is_unknown() {
        let s = sum(&Entry::local("/definitely/not/here"));
        assert_eq!((s.state, s.colour), (State::Missing, Colour::Grey));
        assert!(s.detail.unwrap().contains("not found"));
        let d = tempfile::tempdir().unwrap();
        let s = sum(&Entry::local(d.path().display().to_string()));
        assert!(s.detail.unwrap().contains("not set up"));
    }

    #[test]
    fn missing_projects_sort_last() {
        let (_d, _ws, e) = project();
        let all = list_with(&[Entry::local("/definitely/not/here"), e], &cx());
        assert_eq!(all[0].state, State::Idle);
        assert_eq!(all[1].state, State::Missing);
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
        let no = remote_with(Err(RemoteError::Unsupported("old prism".into())));
        assert_eq!(no.state, State::Unknown);
    }

    #[test]
    fn a_future_rpc_summary_is_taken_whole_but_keeps_the_entry_identity() {
        let mut theirs = Summary::base(&Entry::local("/x/other"));
        theirs.set(State::Running, None);
        theirs.cost_today_usd = 4.0;
        let s = remote_with(Ok(RemoteStatus::Summary(Box::new(theirs))));
        assert_eq!((s.state, s.cost_today_usd), (State::Running, 4.0));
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
            ["need-new", "need-old", "fail", "run", "idle-new", "idle-old", "unk"]
        );
    }

    #[test]
    fn list_summarises_every_entry_and_the_json_has_stable_keys() {
        let (_d, _ws, e) = project();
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
            "cost_today_usd",
            "last_activity",
            "context_pct",
            "colour",
            "last_opened",
        ] {
            assert!(j.get(k).is_some(), "missing {k}");
        }
        assert_eq!(j["state"], "needs_you");
        assert_eq!(j["needs_you_reason"], "connection_lost");
        assert_eq!(j["colour"], "needs_you");
    }
}
