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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const STDERR_TAIL_LINES: usize = 20;
const WAIT_POLL: Duration = Duration::from_millis(5);
/// How long a one-shot turn's process may linger after its result event before the harness kills
/// the process group it started (`$HARNESS_KILL_GRACE_MS` overrides, for tests).
const KILL_GRACE: Duration = Duration::from_secs(10);

fn kill_grace() -> Duration {
    std::env::var("HARNESS_KILL_GRACE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(KILL_GRACE, Duration::from_millis)
}

/// Kill the process group the harness started for a call: the backend and anything it left
/// running (a dev server the agent started in the background). Only that group, never other
/// processes. Unix: the backend is spawned as its own group leader and the group gets SIGKILL.
/// Windows: `taskkill /T` on the backend's tree (best effort; no Job Object without a new
/// dependency, so a leftover whose parent already exited is not found there).
fn kill_group(pgid: u32) {
    #[cfg(unix)]
    {
        let _ = Command::new("sh")
            .args(["-c", "kill -s KILL -- -$0 2>/dev/null", &pgid.to_string()])
            .status();
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pgid.to_string(), "/T", "/F"])
            .output();
    }
}

#[cfg(unix)]
fn own_group(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

#[cfg(not(unix))]
fn own_group(_: &mut Command) {}

/// Optional labels the caller attaches to a dispatch record.
#[derive(Debug, Clone, Default)]
pub struct Meta {
    pub task: Option<String>,
    pub state: Option<String>,
    pub agent: Option<String>,
}

/// A process to run for a backend.
#[derive(Clone)]
pub struct ProcessSpec {
    pub ws: Workspace,
    /// Configured backend name, recorded in dispatch records.
    pub backend: String,
    pub binary: String,
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Model name to record if the stream never reports one.
    pub model: String,
    pub meta: Meta,
    /// Receives every event and each dispatch record.
    pub ext: Extensions,
    /// Turns one stdout line into normalized events.
    pub parse: fn(&str) -> Vec<Event>,
    /// Runaway-guard limits for the call.
    pub guard: GuardConfig,
    /// The auto-compaction window the process was started with, for calibration.
    pub window: Option<u64>,
}

/// The collected result of a blocking turn.
#[derive(Debug, Default)]
pub struct TurnOutcome {
    pub session_id: String,
    pub text: String,
    pub done: Option<Done>,
    pub error: Option<String>,
    /// The `[guard]` rule that stopped the call, if one did.
    pub guard_tripped: Option<String>,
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
    /// Auto-compactions during the call.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub compactions: u64,
    /// The `[guard]` rule that stopped the call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard_tripped: Option<String>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// State shared between a live session's controller thread and its stdout reader.
#[derive(Clone)]
pub struct Live {
    /// Cleared when a result (or the end of the process) arrives.
    pub busy: Arc<AtomicBool>,
    /// Set before the process is killed on purpose, so its exit is not an error.
    pub killed: Arc<AtomicBool>,
    /// Last session id seen on the stream.
    pub session_id: Arc<Mutex<Option<String>>>,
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
    let proc = spawn(spec, tx, None, false)?;
    drop(proc.stdin);
    Ok(TurnHandle { events: rx })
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
    };
    let (monitored, seen, flag, w) = (
        child.clone(),
        result_at.clone(),
        reaped.clone(),
        watch.clone(),
    );
    thread::spawn(move || reap_group(&monitored, &seen, &flag, one_shot, &w));
    let reader = thread::spawn(move || {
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
    for event in backend.start_turn(req)?.events {
        on_event(&event);
        match event {
            Event::Init { session_id, .. } => outcome.session_id = session_id,
            Event::Text { text } => outcome.text.push_str(&text),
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
    let grace = kill_grace();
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
            return;
        }
        let started = watch.turn_start.lock().ok().and_then(|g| *g);
        if let (Some(limit), Some(t)) = (watch.wall, started) {
            if t.elapsed() >= limit && watch.trip(crate::guard::MAX_WALL, &watch.wall_message) {
                kill_now(child);
            }
        }
        let seen = result_at.lock().ok().and_then(|g| *g);
        if one_shot && seen.is_some_and(|t| t.elapsed() >= grace) {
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
    /// The harness killed the lingering process after its result: not a failure.
    reaped: &'a AtomicBool,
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
    let ext = spec.ext.clone();
    let watch = end.watch;
    let mut tracker = Tracker::new(spec.guard.clone());
    let mut rec = Recorder::new(spec);
    let mut got_result = false;
    'lines: for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
        if live.is_some() {
            if let Ok(mut t) = watch.turn_start.lock() {
                t.get_or_insert_with(Instant::now);
            }
        }
        let events = parse(&line);
        if let Err(e) = rec.observe(&line, &events) {
            let _ = tx.send(Event::Error {
                message: format!("{e:#}"),
            });
        }
        for event in events {
            if let Some(live) = &live {
                track(live, &event);
            }
            if matches!(event, Event::Done(_)) {
                got_result = true;
                if let Ok(mut t) = result_at.lock() {
                    t.get_or_insert_with(Instant::now);
                }
            }
            let trip = tracker.observe(&event);
            if matches!(event, Event::Done(_)) && live.is_some() {
                if let Ok(mut t) = watch.turn_start.lock() {
                    *t = None;
                }
            }
            ext.fire_event(&event);
            let _ = tx.send(event);
            if let Some(trip) = trip {
                // The call is cut off here; whatever the process still prints is not recorded.
                if watch.trip(trip.rule, &trip.message) {
                    kill_now(child);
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
            rec.finish_tripped(rule, tracker.turns(), started);
            let _ = tx.send(Event::GuardTripped {
                rule: rule.clone(),
                message: message.clone(),
            });
        }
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
        Ok(s) if s.success() => mid_turn.then(|| format!("{name} ended without a result")),
        Ok(s) => Some(format!("{name} exited with {s}: {}", tail(&stderr))),
        Err(e) => Some(format!("waiting for {name}: {e}")),
    };
    if let Some(live) = &live {
        live.busy.store(false, Ordering::SeqCst);
    }
    if let Some(message) = failure {
        let _ = tx.send(Event::Error { message });
    }
}

fn track(live: &Live, event: &Event) {
    let id = match event {
        Event::Init { session_id, .. } => session_id,
        Event::Done(d) => {
            live.busy.store(false, Ordering::SeqCst);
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

fn tail(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.lines().collect();
    lines[lines.len().saturating_sub(STDERR_TAIL_LINES)..].join("\n")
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
}

impl Recorder {
    fn new(spec: ProcessSpec) -> Self {
        Self {
            spec,
            pending: Vec::new(),
            transcript: None,
            session_id: None,
            model: None,
            tool_counts: BTreeMap::new(),
            compactions: 0,
            guard: None,
            usage: Usage::default(),
        }
    }

    /// Update state from the events of one line, write the line, and record any result.
    fn observe(&mut self, line: &str, events: &[Event]) -> Result<()> {
        let mut done = None;
        for event in events {
            match event {
                Event::Init {
                    session_id, model, ..
                } => {
                    self.session_id.get_or_insert_with(|| session_id.clone());
                    self.model = Some(model.clone());
                }
                Event::ToolUse { name, .. } => {
                    *self.tool_counts.entry(name.clone()).or_insert(0) += 1
                }
                Event::Usage(u) => {
                    self.usage.input_tokens += u.input_tokens;
                    self.usage.output_tokens += u.output_tokens;
                    self.usage.cache_read_tokens += u.cache_read_tokens;
                    self.usage.cache_creation_tokens += u.cache_creation_tokens;
                }
                Event::GuardTripped { rule, .. } => self.guard = Some(rule.clone()),
                Event::Compacted {
                    pre_tokens,
                    trigger,
                    ..
                } => {
                    self.compactions += 1;
                    if let (Some(window), "auto") = (self.spec.window, trigger.as_str()) {
                        let model = self.model.as_deref().unwrap_or(&self.spec.model);
                        crate::compaction::record(model, window, *pre_tokens);
                    }
                }
                Event::Done(d) => {
                    self.session_id.get_or_insert_with(|| d.session_id.clone());
                    done = Some(d);
                }
                _ => {}
            }
        }
        self.write_line(line)?;
        match done {
            Some(d) => self.finish(d),
            None => Ok(()),
        }
    }

    /// Buffer the line until the session id is known, then write straight through.
    fn write_line(&mut self, line: &str) -> Result<()> {
        self.pending.push(line.to_string());
        let Some(id) = self.session_id.clone() else {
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
            writeln!(file, "{l}")?;
        }
        Ok(())
    }

    /// Write the record of a call the guard cut off: no result arrived, so the totals are what the
    /// stream showed (token usage summed over its messages, cost unknown and recorded as 0).
    fn finish_tripped(&mut self, rule: &str, turns: u64, started: Option<Instant>) {
        self.guard = Some(rule.to_string());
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
        let _ = self.finish(&done);
    }

    /// Write the record for a result and start counting afresh.
    fn finish(&mut self, done: &Done) -> Result<()> {
        let id = &done.session_id;
        let record = DispatchRecord {
            ts: now_iso(),
            session_id: id.clone(),
            backend: self.spec.backend.clone(),
            task: self.spec.meta.task.clone(),
            state: self.spec.meta.state.clone(),
            agent: self.spec.meta.agent.clone(),
            model: self
                .model
                .clone()
                .unwrap_or_else(|| self.spec.model.clone()),
            duration_ms: done.duration_ms,
            num_turns: done.num_turns,
            compactions: std::mem::take(&mut self.compactions),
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
            transcript: format!(".harness/runs/transcripts/{id}.jsonl"),
        };
        self.usage = Usage::default();
        append_record(&self.spec.ws, &record)?;
        self.spec.ext.fire_after_turn(&record);
        Ok(())
    }
}

fn append_record(ws: &Workspace, record: &DispatchRecord) -> Result<()> {
    std::fs::create_dir_all(ws.runs_dir())?;
    let path = ws.dispatches_path();
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    writeln!(file, "{}", serde_json::to_string(record)?)?;
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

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
            env: vec![],
            model: "sonnet".into(),
            meta,
            ext: Extensions::none(),
            parse: crate::claude::parse::parse_line,
            guard: GuardConfig::default(),
            window: None,
        }
    }

    struct Collected {
        events: usize,
        outcome: TurnOutcome,
    }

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

    fn cat_fixture(dir: &Path) -> String {
        let f = dir.join("fixture.jsonl");
        std::fs::write(&f, FIXTURE).unwrap();
        format!("cat {}\n", f.display())
    }

    #[test]
    fn run_turn_streams_records_and_saves_transcript() {
        let tmp = tempfile::tempdir().unwrap();
        let meta = Meta {
            task: Some("001".into()),
            state: Some("green".into()),
            agent: None,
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

    #[test]
    fn nonzero_exit_surfaces_stderr_tail_as_error_event() {
        let tmp = tempfile::tempdir().unwrap();
        let req = request(tmp.path(), "echo boom >&2\nexit 3\n", Meta::default());
        let ws = req.ws.clone();
        let err = collect(req).outcome.error.unwrap();
        assert!(err.contains("boom"), "{err}");
        assert!(!ws.dispatches_path().exists());
    }

    #[test]
    fn missing_binary_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let mut req = request(tmp.path(), "", Meta::default());
        req.binary = "/nonexistent/claude".into();
        assert!(spawn_turn(req).is_err());
    }

    #[test]
    fn iso_timestamps_are_correct() {
        assert_eq!(iso_from_unix(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_from_unix(1_796_900_400), "2026-12-10T11:00:00Z");
        assert_eq!(iso_from_unix(951_782_400), "2000-02-29T00:00:00Z");
    }
}
