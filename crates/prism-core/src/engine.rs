//! Running a backend process on threads: stream normalized events, keep the transcript, record
//! the dispatch. Backend-agnostic: a backend supplies the command and a line parser.

use crate::backend::{Backend, TurnHandle, TurnRequest};
use crate::ext::Extensions;
use crate::guard::{GuardConfig, Tracker};
use crate::stream::{Done, Event, ModelUsage, Usage};
use crate::workspace::Workspace;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const WAIT_POLL: Duration = Duration::from_millis(5);

/// Calls whose stream is still being read and recorded.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

/// One call in [`ACTIVE`] until dropped (when its record has been written).
struct InFlight;

impl InFlight {
    fn new() -> Self {
        ACTIVE.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Wait (at most `max`) until every call has written its record: a call whose process was just
/// killed records the usage its stream showed, and that must happen before the prism exits.
pub(crate) fn wait_idle(max: Duration) {
    let start = Instant::now();
    while ACTIVE.load(Ordering::SeqCst) > 0 && start.elapsed() < max {
        thread::sleep(WAIT_POLL);
    }
}
/// How long a one-shot turn's process may linger after its result event before the prism kills
/// the process group it started (`[guard] kill_grace_secs`; `$PRISM_KILL_GRACE_MS` overrides,
/// for tests).
fn kill_grace(guard: &GuardConfig) -> Duration {
    std::env::var("PRISM_KILL_GRACE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(
            Duration::from_secs(guard.kill_grace_secs),
            Duration::from_millis,
        )
}

/// Kill the process group the prism started for a call: the backend and anything it left
/// running (a dev server the agent started in the background). Only that group, never other
/// processes. Unix: the backend is spawned as its own group leader and the group gets SIGKILL.
/// Windows: `taskkill /T` on the backend's tree (best effort; no Job Object without a new
/// dependency, so a leftover whose parent already exited is not found there).
pub(crate) fn kill_group(pgid: u32) {
    #[cfg(unix)]
    {
        if !may_signal_group(pgid, own_pgid()) {
            return;
        }
        // SAFETY: the guard above checks the signed range and excludes the
        // special targets and our own group. A negative PID names the group.
        unsafe { libc::kill(-(pgid as libc::pid_t), libc::SIGKILL) };
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pgid.to_string(), "/T", "/F"])
            .output();
    }
}

/// The prism's own process group id.
#[cfg(unix)]
fn own_pgid() -> u32 {
    // SAFETY: getpgrp takes no arguments, cannot fail and touches no memory.
    u32::try_from(unsafe { libc::getpgrp() }).unwrap_or(0)
}

/// A group may be signalled only when it is a real child group: never 0 or 1 (`-0`/`-1` would
/// address the caller's group or every process) and never the prism's own group.
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn may_signal_group(pgid: u32, own: u32) -> bool {
    pgid > 1 && pgid != own && i32::try_from(pgid).is_ok()
}

#[cfg(unix)]
pub(crate) fn own_group(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

#[cfg(not(unix))]
pub(crate) fn own_group(_: &mut Command) {}

/// Ends an agent's processes when the program that started them ends, however it ends (killed
/// with -9 too), so an orphan never goes on editing files or spending with no record. Drop it
/// once the agent has been reaped (its group is killed then anyway), not before.
///
/// Unix: a small watchdog shell in a group of its own reads a pipe that only this program
/// writes to. Dropped here, it is told `done` and ends; when this program is gone the pipe
/// closes with no word and it kills the agent's process group (the agent was started as the
/// leader of its own group, see [`own_group`]). Windows: the agent is put in a job object that
/// kills its processes when its last handle closes, which is when this program ends.
pub(crate) struct ChildGuard {
    #[cfg(unix)]
    watchdog: Child,
}

#[cfg(unix)]
pub(crate) fn guard_child(child: &Child) -> Option<ChildGuard> {
    let pgid = child.id();
    if !may_signal_group(pgid, own_pgid()) {
        return None;
    }
    let script =
        format!("read -r word; [ \"$word\" = done ] || kill -s KILL -- -{pgid} 2>/dev/null");
    let mut c = Command::new("/bin/sh");
    c.args(["-c", &script])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    own_group(&mut c);
    match c.spawn() {
        Ok(watchdog) => Some(ChildGuard { watchdog }),
        Err(e) => {
            eprintln!("prism: no watchdog for process {pgid}: {e}");
            None
        }
    }
}

#[cfg(unix)]
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut w) = self.watchdog.stdin.take() {
            let _ = w.write_all(b"done\n");
        }
        let _ = self.watchdog.wait();
    }
}

#[cfg(windows)]
pub(crate) fn guard_child(child: &Child) -> Option<ChildGuard> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::*;
    // One job for the whole program, its handle never closed: the system closes it when the
    // program ends, and that ends every process in it.
    static JOB: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let job = *JOB.get_or_init(|| {
        // SAFETY: plain Win32 calls on a handle this function owns; `info` outlives the call.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return 0;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(job);
                return 0;
            }
            job as usize
        }
    });
    if job == 0 {
        return None;
    }
    // SAFETY: both handles are valid for the call: the job is never closed, and `child` owns
    // its process handle.
    let ok =
        unsafe { AssignProcessToJobObject(job as HANDLE, child.as_raw_handle() as HANDLE) } != 0;
    ok.then_some(ChildGuard {})
}

/// Optional labels the caller attaches to a dispatch record.
#[derive(Debug, Clone, Default)]
pub struct Meta {
    pub read_only: bool,
    pub limits: crate::guard::TurnLimits,
    /// Workspace context to send with the first user message of a session.
    pub first_input: String,
    /// The context differs from what the resumed session was last given: send it again.
    pub context_changed: bool,
    /// A chat's mode (what this session may do, its tools), sent with the first message of every
    /// session started for it, as the system prompt stays the same across modes.
    pub mode_note: String,
    pub task: Option<String>,
    /// What the call is for, in the person's words (a run's request), for the Runs list.
    pub label: Option<String>,
    pub state: Option<String>,
    pub agent: Option<String>,
    /// Set when auto mode escalated the task: the family it was escalated from.
    pub escalated_from: Option<String>,
    /// The effective tool, skill and MCP set of a task's call (written to the dispatch record).
    pub tools: Vec<String>,
    pub skills: Vec<String>,
    pub mcp: Vec<String>,
    /// The task lists tools, skills or servers: loads outside its lists are logged `unlisted`.
    pub scoped: bool,
    /// `[prompt] mode = "claude-code"`: the role text goes to `--append-system-prompt`, there is
    /// no `--system-prompt`, and (unless `own_tools`) no `--tools`: Claude Code's defaults.
    pub append_system: Option<String>,
    pub own_tools: bool,
    /// Where the call's compaction setting came from (`Effective::source`).
    pub compaction_source: Option<String>,
    /// A live session sends the answer's text as it is written (`Event::TextDelta`).
    pub partial_text: bool,
    /// The `--effort` the call was started with (Claude Code only), for the dispatch record.
    pub effort: Option<String>,
}

/// What a model costs, US dollars per million input and output tokens.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Price {
    pub input: f64,
    pub output: f64,
}

impl Price {
    /// What a call used costs at this price.
    pub fn cost(&self, u: &Usage) -> f64 {
        (u.input_tokens as f64 * self.input + u.output_tokens as f64 * self.output) / 1e6
    }
}

/// A process to run for a backend.
#[derive(Clone)]
pub struct ProcessSpec {
    pub ws: Workspace,
    /// Configured backend name, recorded in dispatch records.
    pub backend: String,
    pub binary: String,
    pub argv: Vec<String>,
    /// Text written to the process's stdin, which is then closed (a one-shot call's prompt).
    pub stdin: Option<String>,
    pub env: Vec<(String, String)>,
    /// Model name to record if the stream never reports one.
    pub model: String,
    pub meta: Meta,
    /// Receives every event and each dispatch record.
    pub ext: Extensions,
    /// Turns one stdout line into normalized events.
    pub parse: fn(&str) -> Vec<Event>,
    /// Turns the stderr of a process that failed into events, sent before the failure's
    /// `Error` (a harness that reports a usage limit only there, as structured text).
    pub stderr_events: Option<fn(&str) -> Vec<Event>>,
    /// Runaway-guard limits for the call.
    pub guard: GuardConfig,
    /// The configured chat trigger, in tokens.
    pub window: Option<u64>,
    /// Set for a model that is not Anthropic's: the cost of a call is worked out from this, never
    /// taken from what the process reports.
    pub price: Option<Price>,
    /// The call's temp folder: removed when the process spec is dropped, at the end of the call.
    pub tmp: Option<std::sync::Arc<crate::tmp::CallTmp>>,
}

/// The collected result of a blocking turn.
#[derive(Debug, Default)]
pub struct TurnOutcome {
    pub session_id: String,
    /// All of the assistant's text, messages separated by a newline.
    pub text: String,
    /// The text of the final assistant message only (what a signal is read from).
    pub last_text: String,
    pub done: Option<Done>,
    /// Spend before an MCP continuation, even if the continuation never settled.
    pub prior_cost_usd: f64,
    pub error: Option<String>,
    /// The `[guard]` rule that stopped the call, if one did.
    pub guard_tripped: Option<String>,
    /// File edits the agent made with its edit tools (`Edit`, `Write`, ...).
    pub edits: u64,
    /// The backend refused the call for a usage limit: `(status, reset time as unix seconds)`.
    pub rate_limit: Option<(String, Option<u64>)>,
    /// The harness said it cannot serve the call now (the first such event of the turn).
    pub unavailable: Option<crate::fallback::Unavailable>,
}

impl TurnOutcome {
    pub fn cost_usd(&self) -> f64 {
        self.prior_cost_usd + self.done.as_ref().map_or(0.0, |d| d.cost_usd)
    }
}

/// One line of `runs/dispatches.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DispatchRecord {
    pub ts: String,
    pub session_id: String,
    /// Name of the backend that ran the call (absent in records from before phase 3).
    #[serde(default)]
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// What the call was for, in the person's words (a run's request).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub model: String,
    pub duration_ms: u64,
    pub num_turns: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub cost_usd: f64,
    /// Per-model breakdown of the totals above (absent in older records).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, ModelUsage>,
    pub tool_counts: BTreeMap<String, u64>,
    pub is_error: bool,
    pub permission_denials: Vec<serde_json::Value>,
    pub transcript: String,
    /// The auto-compaction window the call ran with (tokens); absent: the backend's own default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_window: Option<u64>,
    /// Where that setting came from (config, per-model entry, catalogue, canary, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_source: Option<String>,
    /// The effort the call was asked for (`--effort`); absent: Claude Code's own default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Auto-compactions during the call.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub compactions: u64,
    /// API requests the call made (one per assistant message).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub requests: u64,
    /// The largest context any one request carried (input plus cached tokens).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub peak_context_tokens: u64,
    /// The `[guard]` rule that stopped the call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard_tripped: Option<String>,
    /// The prompt sent, kept only for task calls (the conversation view shows it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Auto mode: the family this task was escalated from before this call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalated_from: Option<String>,
    /// The tools, skills and MCP servers the call ran with (a task call's effective set).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<String>,
    /// The session's running totals as the backend reported them with this result (Claude Code
    /// carries the last process's totals into a resumed one); absent for a call that ended
    /// without a result and in older records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported: Option<Reported>,
}

/// A backend's own running totals for a session, before Prism took off what was already counted.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Reported {
    pub cost_usd: f64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, ModelUsage>,
}

impl DispatchRecord {
    /// The result of this attempt. The Runs history also checks for a later retry.
    pub fn failed(&self) -> bool {
        self.is_error || self.guard_tripped.is_some()
    }
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// State shared between a live session's controller thread and its stdout reader.
#[derive(Clone)]
pub struct Live {
    /// End the process with its first result when its permissions expire then.
    pub one_turn: bool,
    /// Cleared when a result (or the end of the process) arrives.
    pub busy: Arc<AtomicBool>,
    /// Set before the process is killed on purpose, so its exit is not an error.
    pub killed: Arc<AtomicBool>,
    /// Last session id seen on the stream.
    pub session_id: Arc<Mutex<Option<String>>>,
    /// Results seen so far: a stop that asked the process to end the turn waits for the next.
    pub results: Arc<std::sync::atomic::AtomicU64>,
}

/// A running process.
pub struct Proc {
    pub child: Arc<Mutex<Child>>,
    pub stdin: Option<ChildStdin>,
    pub reader: thread::JoinHandle<()>,
}

impl Proc {
    /// Kill the process and wait for its reader to drain.
    pub fn kill(self) {
        let _ = self.child.lock().map(|mut c| {
            let id = c.id();
            let _ = c.kill();
            kill_group(id);
        });
        let _ = self.reader.join();
    }
}

/// Start the process; events arrive on the handle and the channel closes after the dispatch
/// record has been written.
pub fn spawn_turn(spec: ProcessSpec) -> Result<TurnHandle> {
    let (tx, rx) = mpsc::channel();
    let input = spec.stdin.clone();
    let mut proc = spawn(spec, tx, None, input.is_some())?;
    if let (Some(text), Some(mut stdin)) = (input, proc.stdin.take()) {
        // On a thread: a prompt larger than the pipe must not block the reader, and a process
        // that never reads it must not block the call.
        thread::spawn(move || {
            let _ = stdin.write_all(text.as_bytes());
        });
    }
    Ok(TurnHandle {
        child: Some(proc.child),
        events: rx,
    })
}

/// Start a long-lived process with stdin open; it may produce many results, one record each.
pub fn spawn_live(spec: ProcessSpec, tx: Sender<Event>, live: Live) -> Result<Proc> {
    spawn(spec, tx, Some(live), true)
}

fn spawn(
    spec: ProcessSpec,
    tx: Sender<Event>,
    live: Option<Live>,
    piped_stdin: bool,
) -> Result<Proc> {
    let mut cmd = Command::new(&spec.binary);
    crate::childenv::scrub(&mut cmd);
    own_group(&mut cmd);
    let mut child = cmd
        .args(&spec.argv)
        .envs(spec.env.iter().map(|(k, v)| (k, v)))
        .current_dir(&spec.ws.root)
        .stdin(if piped_stdin {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting {}", spec.binary))?;
    crate::stop::track(child.id());
    // Disarmed by the reaper once the process has ended (see `reap_group`).
    let guard = guard_child(&child);
    let stdout = child.stdout.take().context("no stdout")?;
    let mut stderr = child.stderr.take().context("no stderr")?;
    let stdin = child.stdin.take();
    let stderr_reader = thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let child = Arc::new(Mutex::new(child));
    let waiter = child.clone();
    let result_at = Arc::new(Mutex::new(None));
    let reaped = Arc::new(AtomicBool::new(false));
    let one_shot = live.is_none();
    // A one-shot call's clock starts now; a live session's starts with the turn's first line.
    let watch = Watch {
        trip: Arc::new(Mutex::new(None)),
        turn_start: Arc::new(Mutex::new(one_shot.then(Instant::now))),
        wall: spec.guard.wall(),
        wall_message: spec.guard.wall_message(),
        grace: kill_grace(&spec.guard),
    };
    let (monitored, seen, flag, w) = (
        child.clone(),
        result_at.clone(),
        reaped.clone(),
        watch.clone(),
    );
    thread::spawn(move || {
        // Held until the agent is reaped (on Windows the job object does the work, and the guard
        // is empty).
        let _guard = guard;
        reap_group(&monitored, &seen, &flag, one_shot, &w);
    });
    let in_flight = InFlight::new();
    let reader = thread::spawn(move || {
        let _in_flight = in_flight;
        let end = Ending {
            result_at: &result_at,
            reaped: &reaped,
            watch: &watch,
        };
        pump(&waiter, stdout, stderr_reader, spec, tx, live, end)
    });
    Ok(Proc {
        child,
        stdin,
        reader,
    })
}

/// Run a turn to completion, passing each event to `on_event`.
pub fn run_turn(
    backend: &dyn Backend,
    req: &TurnRequest,
    mut on_event: impl FnMut(&Event),
) -> Result<TurnOutcome> {
    let mut outcome = TurnOutcome::default();
    // A new assistant message starts at the first text after a usage, tool use or tool result.
    let mut boundary = true;
    for event in backend.start_turn(req)?.events {
        on_event(&event);
        match event {
            Event::Init { session_id, .. } => outcome.session_id = session_id,
            Event::Text { text } => {
                if !outcome.text.is_empty() && !outcome.text.ends_with('\n') {
                    outcome.text.push('\n');
                }
                outcome.text.push_str(&text);
                if boundary {
                    outcome.last_text.clear();
                    boundary = false;
                } else if !outcome.last_text.is_empty() {
                    outcome.last_text.push('\n');
                }
                outcome.last_text.push_str(&text);
            }
            Event::ToolUse { name, .. } => {
                boundary = true;
                if matches!(
                    name.as_str(),
                    "Edit" | "Write" | "MultiEdit" | "NotebookEdit"
                ) {
                    outcome.edits += 1;
                }
            }
            Event::Usage(_) | Event::ToolResult { .. } => boundary = true,
            Event::RateLimit { status, resets_at } => {
                if status != "allowed" && !status.starts_with("allowed_") {
                    outcome.rate_limit = Some((status, resets_at));
                }
            }
            Event::Unavailable { .. } => {
                if outcome.unavailable.is_none() {
                    outcome.unavailable = crate::fallback::Unavailable::of(&event);
                }
            }
            Event::Done(d) => {
                outcome.session_id = d.session_id.clone();
                outcome.done = Some(d);
            }
            Event::Error { message } => outcome.error = Some(message),
            Event::GuardTripped { rule, .. } => outcome.guard_tripped = Some(rule),
            _ => {}
        }
    }
    Ok(outcome)
}

/// Watches one backend process: when it exits, or (one-shot turns only) when the grace period
/// after its result event has passed, kills its process group so a leftover holding the output
/// pipe cannot keep the call waiting. A live session's process stays up between results.
fn reap_group(
    child: &Mutex<Child>,
    result_at: &Mutex<Option<Instant>>,
    reaped: &AtomicBool,
    one_shot: bool,
    watch: &Watch,
) {
    let grace = watch.grace;
    let pgid = match child.lock() {
        Ok(c) => c.id(),
        Err(_) => return,
    };
    loop {
        let exited = child
            .lock()
            .map(|mut c| c.try_wait())
            .ok()
            .and_then(|r| r.ok());
        if exited.is_some_and(|s| s.is_some()) {
            kill_group(pgid);
            crate::stop::untrack(pgid);
            return;
        }
        let started = watch.turn_start.lock().ok().and_then(|g| *g);
        if let (Some(limit), Some(t)) = (watch.wall, started) {
            if t.elapsed() >= limit && watch.trip(crate::guard::MAX_WALL, &watch.wall_message) {
                kill_now(child);
            }
        }
        let seen = result_at.lock().ok().and_then(|g| *g);
        if one_shot && seen.is_some_and(|t| t.elapsed() >= grace) && !reaped.load(Ordering::SeqCst)
        {
            // Kill once, then wait for the exit; killing every few milliseconds is not stronger.
            reaped.store(true, Ordering::SeqCst);
            kill_group(pgid);
        }
        thread::sleep(WAIT_POLL);
    }
}

/// Guard state shared by the reader and the monitor thread.
#[derive(Clone)]
struct Watch {
    /// The rule that stopped the call, with its message; set once.
    trip: Arc<Mutex<Option<(String, String)>>>,
    /// When the current turn's clock started (`None` while a live session is idle).
    turn_start: Arc<Mutex<Option<Instant>>>,
    wall: Option<Duration>,
    wall_message: String,
    grace: Duration,
}

impl Watch {
    /// Record a trip; true for the first one.
    fn trip(&self, rule: &str, message: &str) -> bool {
        match self.trip.lock() {
            Ok(mut t) if t.is_none() => {
                *t = Some((rule.to_string(), message.to_string()));
                true
            }
            _ => false,
        }
    }

    fn tripped(&self) -> Option<(String, String)> {
        self.trip.lock().ok().and_then(|t| t.clone())
    }
}

/// Give the backend a chance to save the conversation before reaping a stuck process.
fn interrupt(child: &Mutex<Child>, grace: Duration) {
    if let Ok(mut c) = child.lock() {
        if !matches!(c.try_wait(), Ok(None)) {
            return;
        }
        #[cfg(unix)]
        if may_signal_group(c.id(), own_pgid()) {
            let _ = Command::new("kill")
                .args(["-INT", "--", &format!("-{}", c.id())])
                .status();
        }
        #[cfg(windows)]
        let _ = Command::new("taskkill")
            .args(["/PID", &c.id().to_string(), "/T"])
            .output();
    }
    let start = Instant::now();
    while start.elapsed() < grace {
        if child
            .lock()
            .is_ok_and(|mut c| matches!(c.try_wait(), Ok(Some(_))))
        {
            return;
        }
        thread::sleep(WAIT_POLL);
    }
    kill_now(child);
}

/// Kill the backend and everything it started, now.
fn kill_now(child: &Mutex<Child>) {
    if let Ok(mut c) = child.lock() {
        let id = c.id();
        let _ = c.kill();
        kill_group(id);
    }
}

/// What the monitor thread tells the reader about how the process ended.
struct Ending<'a> {
    watch: &'a Watch,
    result_at: &'a Mutex<Option<Instant>>,
    /// The prism killed the lingering process after its result: not a failure.
    reaped: &'a AtomicBool,
}

thread_local! {
    static PARSING: std::cell::RefCell<std::path::PathBuf> =
        const { std::cell::RefCell::new(std::path::PathBuf::new()) };
}

/// The project whose output this thread parses: a parser that keeps something between calls
/// keeps it per project.
pub(crate) fn parsing_root() -> std::path::PathBuf {
    PARSING.with_borrow(Clone::clone)
}

/// Say which project's output this thread parses (the pump does, before its first line).
pub(crate) fn set_parsing_root(root: &std::path::Path) {
    PARSING.set(root.to_path_buf());
}

fn pump(
    child: &Mutex<Child>,
    stdout: impl Read,
    stderr_reader: thread::JoinHandle<String>,
    spec: ProcessSpec,
    tx: Sender<Event>,
    live: Option<Live>,
    end: Ending,
) {
    let result_at = end.result_at;
    let name = spec.backend.clone();
    let parse = spec.parse;
    let stderr_events = spec.stderr_events;
    let model = spec.model.clone();
    let price = spec.price;
    let ext = spec.ext.clone();
    let watch = end.watch;
    let tail_lines = spec.guard.stderr_tail_lines;
    let mut tracker = Tracker::new(spec.guard.clone()).with_limits(spec.meta.limits.clone());
    set_parsing_root(&spec.ws.root);
    let ws = spec.ws.clone();
    let mut rec = Recorder::new(spec, live.is_none());
    let mut got_result = false;
    // The last result said the call failed (a model the backend refused): it has told the
    // person already, and the exit that follows says nothing new.
    let mut failed_result = false;
    'lines: for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
        if live.is_some() {
            if let Ok(mut t) = watch.turn_start.lock() {
                t.get_or_insert_with(Instant::now);
            }
        }
        let mut events = parse(&line);
        if events.iter().any(|e| {
            matches!(
                e,
                Event::Text { .. }
                    | Event::Thinking { .. }
                    | Event::ToolUse { .. }
                    | Event::Usage(_)
            )
        }) {
            // Read only the envelope. Blocks of one assistant message share its id.
            #[derive(Deserialize)]
            struct Envelope {
                message: Message,
            }
            #[derive(Deserialize)]
            struct Message {
                id: Option<String>,
            }
            if let Ok(row) = serde_json::from_str::<Envelope>(&line) {
                tracker.assistant(row.message.id);
            }
        }
        // The recorder needs the backend's totals even when the result itself is the
        // first indication of the limit. Consumers must see only the stop.
        let late_stop = events.iter_mut().find_map(|e| {
            let Event::Done(d) = e else { return None };
            let trip = tracker.reported(d.num_turns)?;
            d.is_error = true;
            Some(Event::GuardTripped {
                rule: trip.rule.into(),
                message: trip.message,
            })
        });
        let stopped = late_stop.is_some();
        if let Some(stop) = late_stop {
            events.insert(0, stop);
        }
        // A backend whose stream does not name the model (pi) answers on the one it was started
        // with: the windows tag each answer with it.
        for e in &mut events {
            if let Event::Init { model: m, .. } = e {
                if m.is_empty() {
                    m.clone_from(&model);
                }
            }
        }
        // A harness that reports no duration (Codex, OpenCode) gets the call's measured one.
        let began = watch.turn_start.lock().ok().and_then(|t| *t);
        for e in &mut events {
            if let Event::Done(d) = e {
                if d.duration_ms == 0 {
                    d.duration_ms = began.map_or(0, |t| t.elapsed().as_millis() as u64);
                }
            }
        }
        if let Some(price) = price {
            for e in &mut events {
                if let Event::Done(d) = e {
                    for m in d.models.values_mut() {
                        m.cost_usd = price.cost(&m.usage);
                    }
                    d.cost_usd = price.cost(&d.usage);
                }
            }
        }
        match rec.observe(&line, &events) {
            // A live session reports running totals; the windows show each turn's own (B-04).
            Ok(Some(turn)) if live.is_some() => {
                for e in &mut events {
                    if let Event::Done(d) = e {
                        d.cost_usd = turn.cost_usd;
                        d.usage = turn.usage;
                        d.models = turn.models.clone();
                    }
                }
            }
            // A one-shot call (a resumed session in a new process) also reports the session's
            // running total: everyone downstream gets what this call added, as its log record has.
            Ok(None) => {
                for e in &mut events {
                    if let Event::Done(d) = e {
                        let own = rec.preview(d);
                        d.cost_usd = own.cost_usd;
                        d.usage = own.usage;
                        d.models = own.models;
                    }
                }
            }
            Ok(_) => {}
            Err(e) => {
                let _ = tx.send(Event::Error {
                    message: format!("{e:#}"),
                });
            }
        }
        // A size limit is there to stop a turn that keeps growing: one whose result came on the
        // same line (Codex reports its usage only with it) has already finished, so it stands.
        let finished = events.iter().any(|e| matches!(e, Event::Done(_)));
        for mut event in events {
            // A stop the backend answered says so in the same words as a stop by kill.
            if let Event::Interrupted { text } = &mut event {
                if text.is_empty() {
                    *text = crate::templates::message(Some(&ws), "interrupt_done", &[]);
                }
            }
            if let Some(live) = &live {
                track(live, &event);
                if live.one_turn && matches!(event, Event::Done(_)) {
                    live.killed.store(true, Ordering::SeqCst);
                    kill_now(child);
                }
            }
            if let Event::Done(d) = &event {
                failed_result = d.is_error;
            }
            if matches!(event, Event::Done(_)) {
                got_result = true;
                if let Ok(mut t) = result_at.lock() {
                    t.get_or_insert_with(Instant::now);
                }
                if live.is_some() {
                    if let Ok(mut t) = watch.turn_start.lock() {
                        *t = None;
                    }
                }
                if stopped {
                    continue;
                }
            }
            let trip = tracker
                .observe(&event)
                .filter(|t| !(finished && crate::guard::size_limit(t.rule)));
            ext.fire_event(&event);
            let _ = tx.send(event);
            if let Some(trip) = trip {
                // The call is cut off here; whatever the process still prints is not recorded.
                if watch.trip(trip.rule, &trip.message) {
                    if crate::guard::size_limit(trip.rule) {
                        interrupt(child, watch.grace);
                    } else {
                        kill_now(child);
                    }
                }
                break 'lines;
            }
        }
    }
    let tripped = watch.tripped();
    if let Some((rule, message)) = &tripped {
        // A call whose result already arrived has its record; the guard only reports it.
        if !(got_result && live.is_none()) {
            let started = watch.turn_start.lock().ok().and_then(|t| *t);
            rec.finish_unfinished(Some(rule), tracker.turns(), started);
            let _ = tx.send(Event::GuardTripped {
                rule: rule.clone(),
                message: message.clone(),
            });
        }
    }
    if let Err(e) = rec.flush() {
        let _ = tx.send(Event::Error {
            message: format!("{e:#}"),
        });
    }
    let status = wait(child);
    let stderr = stderr_reader.join().unwrap_or_default();
    let killed = live
        .as_ref()
        .is_some_and(|l| l.killed.load(Ordering::SeqCst));
    let mid_turn = live
        .as_ref()
        .map_or(!got_result, |l| l.busy.load(Ordering::SeqCst));
    let failure = match status {
        _ if killed || tripped.is_some() => None,
        _ if got_result && end.reaped.load(Ordering::SeqCst) => None,
        // Claude Code keeps running after it refused the model and exits with an error only
        // when its input closes, at the next message: no stale error for that one.
        Ok(s) if !s.success() && failed_result && !mid_turn => None,
        Ok(s) if s.success() => mid_turn.then(|| format!("{name} ended without a result")),
        Ok(s) => Some(format!(
            "{name} exited with {s}: {}",
            tail(&stderr, tail_lines)
        )),
        Err(e) => Some(format!("waiting for {name}: {e}")),
    };
    if let Some(live) = &live {
        live.busy.store(false, Ordering::SeqCst);
    }
    if let (Some(_), Some(read)) = (&failure, stderr_events) {
        for e in read(&stderr) {
            let _ = tx.send(e);
        }
    }
    if let Some(message) = failure {
        // No result came for this call; it still cost something, so it still gets a record.
        let unrecorded = live.as_ref().map_or(!got_result, |_| mid_turn);
        if unrecorded && tripped.is_none() {
            let started = watch.turn_start.lock().ok().and_then(|t| *t);
            rec.finish_unfinished(None, tracker.turns(), started);
        }
        let _ = tx.send(Event::Error { message });
    }
}

fn track(live: &Live, event: &Event) {
    let id = match event {
        Event::Init { session_id, .. } => session_id,
        Event::Done(d) => {
            live.busy.store(false, Ordering::SeqCst);
            live.results.fetch_add(1, Ordering::SeqCst);
            &d.session_id
        }
        _ => return,
    };
    if let Ok(mut s) = live.session_id.lock() {
        *s = Some(id.clone());
    }
}

/// Wait for exit without holding the lock, so a kill can happen meanwhile.
fn wait(child: &Mutex<Child>) -> std::io::Result<std::process::ExitStatus> {
    loop {
        match child
            .lock()
            .map_err(|_| std::io::Error::other("lock"))?
            .try_wait()?
        {
            Some(status) => return Ok(status),
            None => thread::sleep(WAIT_POLL),
        }
    }
}

fn tail(stderr: &str, keep: usize) -> String {
    let lines: Vec<&str> = stderr.lines().collect();
    lines[lines.len().saturating_sub(keep)..].join("\n")
}

/// What the dispatch log holds for `session`, per model: the sum of its records, which is the
/// running total a resumed session of that backend carries on from.
fn logged_totals(ws: &Workspace, session: &str, backend: &str) -> BTreeMap<String, ModelUsage> {
    let mut out: BTreeMap<String, ModelUsage> = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(ws.dispatches_path()) else {
        return out;
    };
    for line in text.lines().filter(|l| l.contains(session)) {
        let Ok(r) = serde_json::from_str::<DispatchRecord>(line) else {
            continue;
        };
        if r.session_id != session || r.backend != backend {
            continue;
        }
        for (k, m) in r.models {
            let t = out.entry(k).or_default();
            t.usage.input_tokens += m.usage.input_tokens;
            t.usage.output_tokens += m.usage.output_tokens;
            t.usage.cache_read_tokens += m.usage.cache_read_tokens;
            t.usage.cache_creation_tokens += m.usage.cache_creation_tokens;
            t.cost_usd += m.cost_usd;
        }
    }
    out
}

/// The result's totals minus `previous`, the per-model totals already counted for its session.
/// A total that went down means the session started over, so it is taken as it is.
fn diff_totals(previous: &BTreeMap<String, ModelUsage>, done: &Done) -> Done {
    let reset = done.models.iter().any(|(k, m)| {
        previous.get(k).is_some_and(|p| {
            m.usage.input_tokens < p.usage.input_tokens
                || m.usage.output_tokens < p.usage.output_tokens
                || m.cost_usd < p.cost_usd
        })
    });
    let none = BTreeMap::new();
    let previous = if reset { &none } else { previous };
    let mut out = done.clone();
    out.models = done
        .models
        .iter()
        .map(|(k, m)| {
            let p = previous.get(k).copied().unwrap_or_default();
            let sub = |a: u64, b: u64| a.saturating_sub(b);
            let diff = ModelUsage {
                usage: Usage {
                    input_tokens: sub(m.usage.input_tokens, p.usage.input_tokens),
                    output_tokens: sub(m.usage.output_tokens, p.usage.output_tokens),
                    cache_read_tokens: sub(m.usage.cache_read_tokens, p.usage.cache_read_tokens),
                    cache_creation_tokens: sub(
                        m.usage.cache_creation_tokens,
                        p.usage.cache_creation_tokens,
                    ),
                    ..Usage::default()
                },
                cost_usd: (m.cost_usd - p.cost_usd).max(0.0),
            };
            (k.clone(), diff)
        })
        .collect();
    let mut total = Usage::default();
    for m in out.models.values() {
        total.input_tokens += m.usage.input_tokens;
        total.output_tokens += m.usage.output_tokens;
        total.cache_read_tokens += m.usage.cache_read_tokens;
        total.cache_creation_tokens += m.usage.cache_creation_tokens;
    }
    out.usage = total;
    out.cost_usd = out.models.values().map(|m| m.cost_usd).sum();
    out
}

/// The running totals the backend reported with its last result for this session, if the log
/// has them. A resumed Claude Code process starts from what the last process of the session
/// saved, not from everything the log holds: another chat in the same folder, or a killed
/// process, makes it start again from nothing.
fn last_reported(ws: &Workspace, session: &str, backend: &str) -> Option<Reported> {
    let text = std::fs::read_to_string(ws.dispatches_path()).ok()?;
    text.lines()
        .rev()
        .filter(|l| l.contains(session))
        .filter_map(|l| serde_json::from_str::<DispatchRecord>(l).ok())
        .filter(|r| r.session_id == session && r.backend == backend)
        .find_map(|r| r.reported)
}

/// Whether `now` holds at least `before` for every model and count: a running total that went
/// on from `before`, not one that started again.
fn covers(now: &BTreeMap<String, ModelUsage>, before: &BTreeMap<String, ModelUsage>) -> bool {
    before.iter().all(|(k, p)| {
        now.get(k).is_some_and(|m| {
            m.usage.input_tokens >= p.usage.input_tokens
                && m.usage.output_tokens >= p.usage.output_tokens
                && m.usage.cache_read_tokens >= p.usage.cache_read_tokens
                && m.usage.cache_creation_tokens >= p.usage.cache_creation_tokens
                && m.cost_usd >= p.cost_usd
        })
    })
}

/// What the dispatch log holds as cost for this session on this backend.
fn logged_cost(ws: &Workspace, session: &str, backend: &str) -> f64 {
    let Ok(text) = std::fs::read_to_string(ws.dispatches_path()) else {
        return 0.0;
    };
    text.lines()
        .filter(|l| l.contains(session))
        .filter_map(|l| serde_json::from_str::<DispatchRecord>(l).ok())
        .filter(|r| r.session_id == session && r.backend == backend)
        .map(|r| r.cost_usd)
        .sum()
}

/// Accumulates transcript lines, tool counts and the result of the call in progress; writes one
/// dispatch record per result.
struct Recorder {
    spec: ProcessSpec,
    pending: Vec<String>,
    transcript: Option<std::fs::File>,
    session_id: Option<String>,
    model: Option<String>,
    tool_counts: BTreeMap<String, u64>,
    compactions: u64,
    guard: Option<String>,
    /// Sum of the assistant messages' usage so far: stands in for a result that never came.
    usage: Usage,
    requests: u64,
    peak_context: u64,
    /// The per-model totals the last result reported. A live session reports running totals, so
    /// each record keeps only what came since.
    reported: BTreeMap<String, ModelUsage>,
    /// The log was read for what an earlier call of a resumed session already counted.
    seeded: bool,
    /// One-shot calls: results are held and one record is written when the process ends, because
    /// a call can emit several (a subagent or background task) and each reports the call's
    /// running totals.
    one_shot: bool,
    held: Option<Done>,
}

impl Recorder {
    fn new(spec: ProcessSpec, one_shot: bool) -> Self {
        Self {
            one_shot,
            held: None,
            spec,
            pending: Vec::new(),
            transcript: None,
            session_id: None,
            model: None,
            tool_counts: BTreeMap::new(),
            compactions: 0,
            guard: None,
            usage: Usage::default(),
            requests: 0,
            peak_context: 0,
            reported: BTreeMap::new(),
            seeded: false,
        }
    }

    /// Update state from the events of one line, write the line, and record any result.
    /// The turn's own totals come back for a result of a live session.
    fn observe(&mut self, line: &str, events: &[Event]) -> Result<Option<Done>> {
        let mut done = None;
        for event in events {
            match event {
                Event::Init {
                    session_id, model, ..
                } => {
                    self.session_id.get_or_insert_with(|| session_id.clone());
                    if !model.is_empty() {
                        self.model = Some(model.clone());
                    }
                }
                Event::ToolUse { name, .. } => {
                    *self.tool_counts.entry(name.clone()).or_insert(0) += 1
                }
                Event::Usage(u) => {
                    self.usage.input_tokens += u.input_tokens;
                    self.usage.output_tokens += u.output_tokens;
                    self.usage.cache_read_tokens += u.cache_read_tokens;
                    self.usage.cache_creation_tokens += u.cache_creation_tokens;
                    self.requests += 1;
                    self.peak_context = self
                        .peak_context
                        .max(u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens);
                }
                Event::GuardTripped { rule, .. } => self.guard = Some(rule.clone()),
                Event::Compacted { .. } => self.compactions += 1,
                Event::Done(d) => {
                    self.session_id.get_or_insert_with(|| d.session_id.clone());
                    done = Some(d);
                }
                _ => {}
            }
        }
        // The pieces of an answer (`--include-partial-messages`) stay out of the transcript:
        // the whole answer follows.
        let piece = line.contains("\"stream_event\"")
            && serde_json::from_str::<serde_json::Value>(line)
                .is_ok_and(|v| v["type"] == "stream_event");
        // What the model thought is shown live, never kept: its pieces stay out, and thinking
        // blocks are cut from any line that carries them (pi repeats them in its updates).
        let thinking = line.contains("\"thinking\"");
        let delta = events
            .iter()
            .any(|e| matches!(e, Event::ThinkingDelta { .. }));
        if !piece && !delta {
            if thinking {
                self.write_line(&without_thinking(line))?;
            } else {
                self.write_line(line)?;
            }
        }
        match done {
            Some(d) if self.one_shot => {
                self.hold(d);
                Ok(None)
            }
            Some(d) => self.finish(d).map(Some),
            None => Ok(None),
        }
    }

    /// Keep the result that carries the call's full totals: a later one replaces an earlier one
    /// unless it costs less (a result without totals); denials are the union.
    fn hold(&mut self, d: &Done) {
        let mut next = d.clone();
        if let Some(prev) = self.held.take() {
            let mut denials = prev.permission_denials.clone();
            for x in &next.permission_denials {
                if !denials.contains(x) {
                    denials.push(x.clone());
                }
            }
            if next.cost_usd < prev.cost_usd {
                next = Done {
                    duration_ms: prev.duration_ms.max(next.duration_ms),
                    ..prev
                };
            }
            next.permission_denials = denials;
        }
        self.held = Some(next);
    }

    /// Write the held result of a one-shot call, if any.
    fn flush(&mut self) -> Result<()> {
        match self.held.take() {
            Some(d) => self.finish(&d).map(|_| ()),
            None => Ok(()),
        }
    }

    /// Buffer the line until the session id is known, then write straight through.
    fn write_line(&mut self, line: &str) -> Result<()> {
        self.pending.push(line.to_string());
        let Some(id) = self.session_id.as_deref().map(safe_file_name) else {
            return Ok(());
        };
        if self.transcript.is_none() {
            let dir = self.spec.ws.transcripts_dir();
            std::fs::create_dir_all(&dir)?;
            let path = dir.join(format!("{id}.jsonl"));
            self.transcript = Some(
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .with_context(|| format!("opening {}", path.display()))?,
            );
        }
        let file = self.transcript.as_mut().context("no transcript")?;
        for l in self.pending.drain(..) {
            file.write_all(format!("{l}\n").as_bytes())?;
        }
        Ok(())
    }

    /// Write the record of a call that ended without a result (cut off by the guard, or the
    /// process died): the totals are what the stream showed (token usage summed over its
    /// messages, cost unknown and recorded as 0).
    fn finish_unfinished(&mut self, rule: Option<&str>, turns: u64, started: Option<Instant>) {
        self.guard = rule.map(String::from).or(self.guard.take());
        let done = Done {
            session_id: self
                .session_id
                .clone()
                .unwrap_or_else(|| "unknown".to_string()),
            is_error: true,
            num_turns: turns,
            duration_ms: started.map_or(0, |t| t.elapsed().as_millis() as u64),
            usage: self.usage,
            ..Done::default()
        };
        let _ = self.record(&done, false);
    }

    /// What came before in this session, read once from the log: a resumed session reports a
    /// running total in a new process. With the backend's last reported totals in the log, the
    /// new process went on from them if its totals cover them, and started from nothing if not;
    /// an older log without them is summed.
    fn seed(&mut self, done: &Done) {
        if !self.seeded && self.reported.is_empty() {
            self.seeded = true;
            if self.spec.price.is_none() {
                let session = &done.session_id;
                self.reported = match last_reported(&self.spec.ws, session, &self.spec.backend) {
                    Some(r) if covers(&done.models, &r.models) => r.models,
                    Some(_) => BTreeMap::new(),
                    None => logged_totals(&self.spec.ws, session, &self.spec.backend),
                };
            }
        }
    }

    /// The result's own part of its session's running total, without counting it as seen.
    fn preview(&mut self, done: &Done) -> Done {
        if done.models.is_empty() {
            return self.cost_only(done);
        }
        self.seed(done);
        diff_totals(&self.reported, done)
    }

    /// A result with no per-model totals: only the cost can be taken down, by what came before.
    fn cost_only(&self, done: &Done) -> Done {
        let mut out = done.clone();
        if self.spec.price.is_none() {
            let before = match last_reported(&self.spec.ws, &done.session_id, &self.spec.backend) {
                Some(r) => r.cost_usd,
                None => logged_cost(&self.spec.ws, &done.session_id, &self.spec.backend),
            };
            if done.cost_usd >= before {
                out.cost_usd = done.cost_usd - before;
            }
        }
        out
    }

    /// The reported per-model totals minus what the previous result already counted. A total
    /// that went down means the process started over, so it is taken as it is.
    fn since_last(&mut self, done: &Done) -> Done {
        if done.models.is_empty() {
            return self.cost_only(done);
        }
        self.seed(done);
        let out = diff_totals(&self.reported, done);
        self.reported = done.models.clone();
        out
    }

    /// Write the record for a result and start counting afresh; the record's own totals.
    fn finish(&mut self, done: &Done) -> Result<Done> {
        self.record(done, true)
    }

    /// [`Self::finish`]; `result`: the totals are the backend's own report, kept as the next
    /// process's starting point.
    fn record(&mut self, done: &Done, result: bool) -> Result<Done> {
        let reported = (result && self.spec.price.is_none()).then(|| Reported {
            cost_usd: done.cost_usd,
            models: done.models.clone(),
        });
        let turn = self.since_last(done);
        let done = &turn;
        let id = &done.session_id;
        let record = DispatchRecord {
            ts: now_iso(),
            session_id: id.clone(),
            backend: self.spec.backend.clone(),
            task: self.spec.meta.task.clone(),
            label: self.spec.meta.label.clone(),
            state: self.spec.meta.state.clone(),
            agent: self.spec.meta.agent.clone(),
            escalated_from: self.spec.meta.escalated_from.clone(),
            tools: self.spec.meta.tools.clone(),
            skills: self.spec.meta.skills.clone(),
            mcp: self.spec.meta.mcp.clone(),
            reported,
            model: self
                .model
                .clone()
                .unwrap_or_else(|| self.spec.model.clone()),
            duration_ms: done.duration_ms,
            num_turns: done.num_turns,
            compaction_window: self.spec.window,
            compaction_source: self.spec.meta.compaction_source.clone(),
            effort: self.spec.meta.effort.clone(),
            compactions: std::mem::take(&mut self.compactions),
            requests: std::mem::take(&mut self.requests),
            peak_context_tokens: std::mem::take(&mut self.peak_context),
            guard_tripped: self.guard.take(),
            input_tokens: done.usage.input_tokens,
            output_tokens: done.usage.output_tokens,
            cache_read_tokens: done.usage.cache_read_tokens,
            cache_creation_tokens: done.usage.cache_creation_tokens,
            cost_usd: done.cost_usd,
            models: done.models.clone(),
            tool_counts: std::mem::take(&mut self.tool_counts),
            is_error: done.is_error,
            permission_denials: done.permission_denials.clone(),
            transcript: format!(".prism/runs/transcripts/{}.jsonl", safe_file_name(id)),
            prompt: self
                .spec
                .meta
                .task
                .as_ref()
                .and_then(|_| self.spec.stdin.clone()),
        };
        self.usage = Usage::default();
        append_record(&self.spec.ws, &record)?;
        self.spec.ext.fire_after_turn(&record);
        Ok(turn)
    }
}

/// One write per record: holders that end turns at once never merge two spend records.
fn append_record(ws: &Workspace, record: &DispatchRecord) -> Result<()> {
    crate::statefile::append(&ws.dispatches_path(), &serde_json::to_string(record)?)
}

/// A session id as a file name: ids are UUIDs, but they come from the backend's output, so
/// anything that is not letters, digits, `-` or `_` is replaced by a hash of it.
pub(crate) fn safe_file_name(id: &str) -> String {
    let plain = !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if plain {
        id.to_string()
    } else {
        format!("session-{}", &crate::trust::sha256(id.as_bytes())[..16])
    }
}

/// Current UTC time as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn now_iso() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    iso_from_unix(secs)
}

pub fn iso_from_unix(secs: u64) -> String {
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Civil-from-days (Howard Hinnant's algorithm), days since 1970-01-01.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// `line` without its thinking blocks (Claude's and pi's `{"type": "thinking", ...}` in any list).
fn without_thinking(line: &str) -> String {
    fn cut(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Array(items) => {
                items.retain(|i| {
                    !matches!(i["type"].as_str(), Some("thinking" | "redacted_thinking"))
                });
                items.iter_mut().for_each(cut);
            }
            serde_json::Value::Object(m) => m.values_mut().for_each(cut),
            _ => {}
        }
    }
    match serde_json::from_str::<serde_json::Value>(line) {
        Ok(mut v) => {
            cut(&mut v);
            v.to_string()
        }
        Err(_) => line.to_string(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_foreign_or_own_process_group_is_never_signalled() {
        assert!(!super::may_signal_group(0, 500));
        assert!(!super::may_signal_group(1, 500));
        assert!(!super::may_signal_group(500, 500));
        assert!(super::may_signal_group(501, 500));
        assert!(!super::may_signal_group(u32::MAX, 500));
    }

    #[cfg(unix)]
    #[test]
    fn kill_group_refuses_the_prism_own_group() {
        // If the guard failed this would SIGKILL the test process.
        super::kill_group(super::own_pgid());
        super::kill_group(0);
        super::kill_group(1);
    }

    // Audit B, problem 7: an agent outlived its holder. The watchdog's pipe closing without a
    // word is what the holder's end (however it ends) looks like to it.
    #[cfg(unix)]
    #[test]
    fn an_agent_and_what_it_started_end_when_its_program_does_and_not_otherwise() {
        let start = || {
            let mut c = Command::new("/bin/sh");
            c.args(["-c", "sleep 300 & sleep 300; wait"]);
            super::own_group(&mut c);
            c.spawn().unwrap()
        };
        let alive = |pid: u32| {
            // SAFETY: signal 0 only asks whether the group has a process.
            unsafe { libc::kill(-(pid as libc::pid_t), 0) == 0 }
        };
        // On macOS a pipe is made close-on-exec only after it is made, so a child another test
        // starts in that moment can hold the watchdog's pipe open until it ends; the watchdog
        // then acts late. The agent sleeps far longer than the wait, so only the watchdog ends it.
        let reaped_or_gone = |c: &mut Child| {
            let end = Instant::now() + Duration::from_secs(90);
            while Instant::now() < end {
                if c.try_wait().unwrap().is_some() && !alive(c.id()) {
                    return true;
                }
                thread::sleep(Duration::from_millis(10));
            }
            false
        };
        // The program ends: the pipe closes, the whole group goes.
        let mut agent = start();
        let mut guard = super::guard_child(&agent).unwrap();
        drop(guard.watchdog.stdin.take());
        let pgid = agent.id().to_string();
        let gone = reaped_or_gone(&mut agent);
        let left = || {
            // `ps -A -o pid,pgid,stat,command` reads the same on Linux and macOS.
            let all = Command::new("ps")
                .args(["-A", "-o", "pid,pgid,stat,command"])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default();
            all.lines()
                .filter(|l| l.split_whitespace().nth(1) == Some(pgid.as_str()))
                .collect::<Vec<_>>()
                .join("\n")
        };
        if !gone {
            let held = left();
            super::kill_group(agent.id());
            panic!("the agent outlived its program; its group still holds:\n{held}");
        }
        let _ = guard.watchdog.wait();
        // Disarmed (the agent ended and was reaped): nothing is killed.
        let mut agent = start();
        drop(super::guard_child(&agent).unwrap());
        thread::sleep(Duration::from_millis(200));
        assert!(agent.try_wait().unwrap().is_none() && alive(agent.id()));
        super::kill_group(agent.id());
        assert!(reaped_or_gone(&mut agent));
    }
    use super::*;

    #[test]
    fn thinking_is_cut_from_what_is_kept() {
        let claude = r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"secret plan","signature":"x"},{"type":"text","text":"hi"}]}}"#;
        let kept = without_thinking(claude);
        assert!(
            !kept.contains("secret plan") && kept.contains("\"hi\""),
            "{kept}"
        );
        let pi = r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"ok"}]}}"#;
        assert!(!without_thinking(pi).contains("hmm"));
        assert_eq!(without_thinking("not json"), "not json");
    }
    use std::path::Path;

    #[cfg(unix)]
    const FIXTURE: &str = include_str!("../tests/fixtures/read_turn.jsonl");

    fn request(dir: &Path, script: &str, meta: Meta) -> ProcessSpec {
        let ws = Workspace::at(dir);
        std::fs::create_dir_all(ws.dir()).unwrap();
        let script_path = dir.join("fake.sh");
        std::fs::write(&script_path, script).unwrap();
        ProcessSpec {
            ws,
            backend: "claude".into(),
            binary: "sh".into(),
            argv: vec![script_path.display().to_string()],
            stdin: None,
            env: vec![],
            model: "sonnet".into(),
            meta,
            ext: Extensions::none(),
            parse: crate::claude::parse::parse_line,
            stderr_events: None,
            guard: GuardConfig::default(),
            window: None,
            price: None,
            tmp: None,
        }
    }

    #[cfg(unix)]
    struct Collected {
        events: usize,
        outcome: TurnOutcome,
    }

    #[cfg(unix)]
    fn collect(req: ProcessSpec) -> Collected {
        let mut outcome = TurnOutcome::default();
        let mut events = 0;
        for e in spawn_turn(req).unwrap().events {
            events += 1;
            match e {
                Event::Init { session_id, .. } => outcome.session_id = session_id,
                Event::Text { text } => outcome.text.push_str(&text),
                Event::Error { message } => outcome.error = Some(message),
                _ => {}
            }
        }
        Collected { events, outcome }
    }

    #[cfg(unix)]
    fn cat_fixture(dir: &Path) -> String {
        let f = dir.join("fixture.jsonl");
        std::fs::write(&f, FIXTURE).unwrap();
        format!("cat {}\n", f.display())
    }

    #[cfg(unix)]
    #[test]
    fn size_limit_counts_distinct_messages_without_tool_results() {
        let dir = tempfile::tempdir().unwrap();
        let script = r#"for id in a a b c; do
echo '{"type":"assistant","message":{"id":"'$id'","content":[{"type":"text","text":"'$id'"}],"usage":{}}}'
done
echo '{"type":"result","session_id":"s","num_turns":3}'"#;
        let mut spec = request(dir.path(), script, Meta::default());
        spec.guard.max_turns = 2;
        let events: Vec<_> = spawn_turn(spec).unwrap().events.into_iter().collect();
        assert!(
            matches!(events.last(),Some(Event::GuardTripped {rule,..}) if rule=="max_turns"),
            "{events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Text { .. }))
                .count(),
            3
        );
    }

    #[cfg(unix)]
    #[test]
    fn size_limit_honours_a_backend_that_only_reports_the_final_turn_count() {
        let dir = tempfile::tempdir().unwrap();
        let spec = request(
            dir.path(),
            r#"echo '{"type":"result","session_id":"s","num_turns":40,"result":"ok"}'"#,
            Meta::default(),
        );
        let events: Vec<_> = spawn_turn(spec).unwrap().events.into_iter().collect();
        assert!(
            matches!(events.as_slice(),[Event::GuardTripped {rule,..}] if rule=="max_turns"),
            "{events:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_turn_streams_records_and_saves_transcript() {
        let tmp = tempfile::tempdir().unwrap();
        let meta = Meta {
            task: Some("001".into()),
            state: Some("green".into()),
            agent: None,
            escalated_from: None,
            ..Meta::default()
        };
        let req = request(tmp.path(), &cat_fixture(tmp.path()), meta);
        let ws = req.ws.clone();
        let out = collect(req);
        assert!(out.events >= 6);
        let out = out.outcome;
        assert_eq!(out.text, "hello");
        assert_eq!(out.session_id, "86be7a81-fcf7-4666-8abb-75b53ebba21a");
        assert!(out.error.is_none());

        let transcript = ws
            .transcripts_dir()
            .join(format!("{}.jsonl", out.session_id));
        assert_eq!(std::fs::read_to_string(transcript).unwrap(), FIXTURE);

        let text = std::fs::read_to_string(ws.dispatches_path()).unwrap();
        assert_eq!(text.lines().count(), 1);
        let rec: DispatchRecord = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(rec.tool_counts["Read"], 1);
        assert_eq!(rec.task.as_deref(), Some("001"));
        assert_eq!(rec.state.as_deref(), Some("green"));
        assert!(rec.agent.is_none());
        assert_eq!(rec.model, "claude-haiku-5-5");
        assert_eq!(rec.backend, "claude");
        assert_eq!(rec.cache_creation_tokens, 1905);
        assert_eq!(rec.num_turns, 2);
        assert!(rec.transcript.ends_with(".jsonl"));
    }

    #[cfg(unix)]
    #[test]
    fn two_result_events_make_one_record_holding_the_larger_totals() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("two.jsonl");
        std::fs::write(&f, include_str!("../tests/fixtures/two_results.jsonl")).unwrap();
        let req = request(
            tmp.path(),
            &format!("cat {}\n", f.display()),
            Meta::default(),
        );
        let ws = req.ws.clone();
        collect(req);
        let text = std::fs::read_to_string(ws.dispatches_path()).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        let rec: DispatchRecord = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(rec.cost_usd, 0.0027);
        assert_eq!(rec.input_tokens, 18);
        assert_eq!(rec.tool_counts["Bash"], 3);
        assert_eq!(rec.permission_denials.len(), 1);
        // The second result repeated the first's totals and came 50 ms later.
        assert_eq!(rec.duration_ms, 1250);
    }

    #[test]
    fn a_resumed_session_in_a_new_process_counts_only_what_it_added() {
        let tmp = tempfile::tempdir().unwrap();
        let req = request(tmp.path(), "", Meta::default());
        let ws = req.ws.clone();
        let at = |cost: f64, out: u64| {
            let m = ModelUsage {
                usage: Usage {
                    output_tokens: out,
                    ..Usage::default()
                },
                cost_usd: cost,
            };
            Done {
                session_id: "S1".into(),
                cost_usd: cost,
                models: BTreeMap::from([("m".to_string(), m)]),
                ..Done::default()
            }
        };
        let mut costs = Vec::new();
        // Three calls, each its own process, each reporting the session's running total.
        for total in [(0.10, 100), (0.25, 250), (0.60, 600)] {
            let mut rec = Recorder::new(request(tmp.path(), "", Meta::default()), true);
            rec.spec.ws = ws.clone();
            costs.push(rec.finish(&at(total.0, total.1)).unwrap().cost_usd);
        }
        let want = [0.10, 0.15, 0.35];
        for (c, w) in costs.iter().zip(want) {
            assert!((c - w).abs() < 1e-9, "{costs:?}");
        }
        // The log adds up to the session's real total, the same as the plan header's.
        let text = std::fs::read_to_string(ws.dispatches_path()).unwrap();
        let sum: f64 = text
            .lines()
            .map(|l| serde_json::from_str::<DispatchRecord>(l).unwrap().cost_usd)
            .sum();
        assert!((sum - 0.60).abs() < 1e-9, "{sum}");
    }

    /// Claude Code carries only the last process's saved totals into a resumed one. Another
    /// chat in the same folder (or a killed process) breaks that chain, so the new process starts
    /// from nothing; the one after it starts from what that one saved (F8: a failed call on an
    /// unknown model reported the last process's four turns as its own, and the next turn again).
    #[test]
    fn a_resumed_process_counts_from_what_the_last_process_saved() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = request(tmp.path(), "", Meta::default()).ws.clone();
        let at = |cost: f64, out: u64| {
            let m = ModelUsage {
                usage: Usage {
                    output_tokens: out,
                    ..Usage::default()
                },
                cost_usd: cost,
            };
            Done {
                session_id: "S1".into(),
                cost_usd: cost,
                models: BTreeMap::from([("m".to_string(), m)]),
                ..Done::default()
            }
        };
        // Processes, each with its results' running totals:
        // 1: from nothing, two turns; 2: the chain broke, from nothing, two turns;
        // 3: the failed call (nothing added); 4: one more turn.
        let processes: [&[(f64, u64)]; 4] = [
            &[(0.10, 100), (0.25, 250)],
            &[(0.04, 40), (0.09, 90)],
            &[(0.09, 90)],
            &[(0.11, 110)],
        ];
        let mut costs = Vec::new();
        for results in processes {
            let mut rec = Recorder::new(request(tmp.path(), "", Meta::default()), false);
            rec.spec.ws = ws.clone();
            for (cost, out) in results {
                costs.push(rec.finish(&at(*cost, *out)).unwrap().cost_usd);
            }
        }
        let want = [0.10, 0.15, 0.04, 0.05, 0.0, 0.02];
        for (c, w) in costs.iter().zip(want) {
            assert!((c - w).abs() < 1e-9, "{costs:?}");
        }
        let text = std::fs::read_to_string(ws.dispatches_path()).unwrap();
        let sum: f64 = text
            .lines()
            .map(|l| serde_json::from_str::<DispatchRecord>(l).unwrap().cost_usd)
            .sum();
        assert!((sum - 0.36).abs() < 1e-9, "{sum}");
    }

    /// Run `totals` as separate one-shot processes of one resumed session, each reporting the
    /// session's running total; what each call's `Done` event says it cost, then the log's sum.
    #[cfg(unix)]
    fn resumed_calls(dir: &Path, totals: &[f64], model_usage: bool) -> (Vec<f64>, f64) {
        let mut seen = Vec::new();
        for (i, total) in totals.iter().enumerate() {
            let mu = if model_usage {
                format!(
                    r#","modelUsage":{{"m":{{"inputTokens":1,"outputTokens":{},"costUSD":{total}}}}}"#,
                    (i + 1) * 10
                )
            } else {
                String::new()
            };
            let script = format!(
                r#"echo '{{"type":"result","session_id":"S1","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":{total},"usage":{{"input_tokens":1,"output_tokens":{}}}{mu},"result":"x"}}'
"#,
                (i + 1) * 10
            );
            let req = request(dir, &script, Meta::default());
            for e in spawn_turn(req).unwrap().events {
                if let Event::Done(d) = e {
                    seen.push(d.cost_usd);
                }
            }
        }
        let ws = Workspace::at(dir);
        let text = std::fs::read_to_string(ws.dispatches_path()).unwrap();
        let logged = text
            .lines()
            .map(|l| serde_json::from_str::<DispatchRecord>(l).unwrap().cost_usd)
            .sum();
        (seen, logged)
    }

    #[cfg(unix)]
    #[test]
    fn a_resumed_one_shot_session_reports_each_call_its_own_cost_everywhere() {
        for model_usage in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            // Four calls, each its own process; the session's running total is 0.10 .. 1.07.
            let (seen, logged) = resumed_calls(tmp.path(), &[0.10, 0.25, 0.60, 1.07], model_usage);
            let want = [0.10, 0.15, 0.35, 0.47];
            assert_eq!(seen.len(), 4);
            for (c, w) in seen.iter().zip(want) {
                assert!((c - w).abs() < 1e-9, "{model_usage}: {seen:?}");
            }
            // What the plan header, the build cost and the chat bar add up is the log's sum.
            assert!((seen.iter().sum::<f64>() - 1.07).abs() < 1e-9, "{seen:?}");
            assert!((logged - 1.07).abs() < 1e-9, "{model_usage}: {logged}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_later_result_without_totals_does_not_replace_the_full_ones() {
        let mut rec = Recorder::new(
            request(tempfile::tempdir().unwrap().path(), "", Meta::default()),
            true,
        );
        let full = Done {
            cost_usd: 0.5,
            duration_ms: 10,
            ..Done::default()
        };
        let empty = Done {
            duration_ms: 20,
            ..Done::default()
        };
        rec.hold(&full);
        rec.hold(&empty);
        let held = rec.held.unwrap();
        assert_eq!((held.cost_usd, held.duration_ms), (0.5, 20));
    }

    #[cfg(unix)]
    #[test]
    fn nonzero_exit_surfaces_stderr_tail_as_error_event() {
        let tmp = tempfile::tempdir().unwrap();
        let req = request(tmp.path(), "echo boom >&2\nexit 3\n", Meta::default());
        let ws = req.ws.clone();
        let err = collect(req).outcome.error.unwrap();
        assert!(err.contains("boom"), "{err}");
        // The call produced no result, but it still leaves an error record.
        let text = std::fs::read_to_string(ws.dispatches_path()).unwrap();
        let rec: DispatchRecord = serde_json::from_str(text.trim()).unwrap();
        assert!(rec.is_error);
    }

    #[test]
    fn missing_binary_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let mut req = request(tmp.path(), "", Meta::default());
        req.binary = "/nonexistent/claude".into();
        assert!(spawn_turn(req).is_err());
    }

    #[test]
    fn a_session_id_cannot_leave_the_transcripts_folder() {
        assert_eq!(safe_file_name("86be7a81-fcf7"), "86be7a81-fcf7");
        for bad in ["../../etc/x", "a/b", "", "a b", "..", "x\0y"] {
            let name = safe_file_name(bad);
            assert!(name.starts_with("session-"), "{bad:?} -> {name}");
            assert!(!name.contains(['/', '.', '\\']), "{name}");
        }
    }

    #[test]
    fn iso_timestamps_are_correct() {
        assert_eq!(iso_from_unix(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_from_unix(1_796_900_400), "2026-12-10T11:00:00Z");
        assert_eq!(iso_from_unix(951_782_400), "2000-02-29T00:00:00Z");
    }
}
