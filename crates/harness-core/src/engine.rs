//! Running one Claude call on a thread: stream events, keep the transcript, record the dispatch.

use crate::stream::{parse_line, Done, Event};
use crate::workspace::Workspace;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

const STDERR_TAIL_LINES: usize = 20;

/// Optional labels the caller attaches to a dispatch record.
#[derive(Debug, Clone, Default)]
pub struct Meta {
    pub task: Option<String>,
    pub state: Option<String>,
    pub agent: Option<String>,
}

/// Everything needed to run one call.
pub struct TurnRequest {
    pub ws: Workspace,
    pub binary: String,
    pub argv: Vec<String>,
    /// Model name to record if the stream never reports one.
    pub model: String,
    pub meta: Meta,
}

/// The collected result of a blocking turn.
#[derive(Debug, Default)]
pub struct TurnOutcome {
    pub session_id: String,
    pub text: String,
    pub done: Option<Done>,
    pub error: Option<String>,
}

/// One line of `runs/dispatches.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DispatchRecord {
    pub ts: String,
    pub session_id: String,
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
    pub tool_counts: BTreeMap<String, u64>,
    pub is_error: bool,
    pub permission_denials: Vec<serde_json::Value>,
    pub transcript: String,
}

/// Start the process and return the channel its events arrive on.
/// The channel closes after the dispatch record has been written.
pub fn spawn(req: TurnRequest) -> Result<Receiver<Event>> {
    let mut child = Command::new(&req.binary)
        .args(&req.argv)
        .current_dir(&req.ws.root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting {}", req.binary))?;
    let stdout = child.stdout.take().context("no stdout")?;
    let mut stderr = child.stderr.take().context("no stderr")?;
    let stderr_reader = thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || pump(child, stdout, stderr_reader, req, tx));
    Ok(rx)
}

/// Run a call to completion, passing each event to `on_event`.
pub fn run_turn(req: TurnRequest, mut on_event: impl FnMut(&Event)) -> Result<TurnOutcome> {
    let mut outcome = TurnOutcome::default();
    for event in spawn(req)? {
        on_event(&event);
        match event {
            Event::Init { session_id, .. } => outcome.session_id = session_id,
            Event::Text(t) => outcome.text.push_str(&t),
            Event::Done(d) => {
                outcome.session_id = d.session_id.clone();
                outcome.done = Some(d);
            }
            Event::Error(e) => outcome.error = Some(e),
            _ => {}
        }
    }
    Ok(outcome)
}

fn pump(
    mut child: Child,
    stdout: impl Read,
    stderr_reader: thread::JoinHandle<String>,
    req: TurnRequest,
    tx: Sender<Event>,
) {
    let mut rec = Recorder::new(req);
    for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
        let events = parse_line(&line);
        if let Err(e) = rec.observe(&line, &events) {
            let _ = tx.send(Event::Error(format!("{e:#}")));
        }
        for event in events {
            let _ = tx.send(event);
        }
    }
    let status = child.wait();
    let stderr = stderr_reader.join().unwrap_or_default();
    let failure = match status {
        Ok(s) if s.success() => rec
            .done
            .is_none()
            .then(|| "claude ended without a result".to_string()),
        Ok(s) => Some(format!("claude exited with {s}: {}", tail(&stderr))),
        Err(e) => Some(format!("waiting for claude: {e}")),
    };
    if let Some(msg) = failure {
        let _ = tx.send(Event::Error(msg));
    }
    if let Err(e) = rec.finish() {
        let _ = tx.send(Event::Error(format!("{e:#}")));
    }
}

fn tail(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.lines().collect();
    lines[lines.len().saturating_sub(STDERR_TAIL_LINES)..].join("\n")
}

/// Accumulates transcript lines, tool counts and the final result for one call.
struct Recorder {
    req: TurnRequest,
    pending: Vec<String>,
    transcript: Option<File>,
    session_id: Option<String>,
    model: Option<String>,
    tool_counts: BTreeMap<String, u64>,
    done: Option<Done>,
}

impl Recorder {
    fn new(req: TurnRequest) -> Self {
        Self {
            req,
            pending: Vec::new(),
            transcript: None,
            session_id: None,
            model: None,
            tool_counts: BTreeMap::new(),
            done: None,
        }
    }

    fn observe(&mut self, line: &str, events: &[Event]) -> Result<()> {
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
                Event::Done(d) => {
                    self.session_id.get_or_insert_with(|| d.session_id.clone());
                    self.done = Some(d.clone());
                }
                _ => {}
            }
        }
        self.write_line(line)
    }

    /// Buffer the line until the session id is known, then write straight through.
    fn write_line(&mut self, line: &str) -> Result<()> {
        self.pending.push(line.to_string());
        let Some(id) = self.session_id.clone() else {
            return Ok(());
        };
        if self.transcript.is_none() {
            let dir = self.req.ws.transcripts_dir();
            std::fs::create_dir_all(&dir)?;
            let path = dir.join(format!("{id}.jsonl"));
            self.transcript =
                Some(File::create(&path).with_context(|| format!("creating {}", path.display()))?);
        }
        let file = self.transcript.as_mut().context("no transcript")?;
        for l in self.pending.drain(..) {
            writeln!(file, "{l}")?;
        }
        Ok(())
    }

    fn finish(&self) -> Result<()> {
        let Some(done) = &self.done else {
            return Ok(());
        };
        let id = &done.session_id;
        let record = DispatchRecord {
            ts: now_iso(),
            session_id: id.clone(),
            task: self.req.meta.task.clone(),
            state: self.req.meta.state.clone(),
            agent: self.req.meta.agent.clone(),
            model: self.model.clone().unwrap_or_else(|| self.req.model.clone()),
            duration_ms: done.duration_ms,
            num_turns: done.num_turns,
            input_tokens: done.usage.input_tokens,
            output_tokens: done.usage.output_tokens,
            cache_read_tokens: done.usage.cache_read_tokens,
            cache_creation_tokens: done.usage.cache_creation_tokens,
            cost_usd: done.cost_usd,
            tool_counts: self.tool_counts.clone(),
            is_error: done.is_error,
            permission_denials: done.permission_denials.clone(),
            transcript: format!(".harness/runs/transcripts/{id}.jsonl"),
        };
        append_record(&self.req.ws, &record)
    }
}

fn append_record(ws: &Workspace, record: &DispatchRecord) -> Result<()> {
    std::fs::create_dir_all(ws.runs_dir())?;
    let path = ws.dispatches_path();
    let mut file = std::fs::OpenOptions::new()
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

    fn request(dir: &Path, script: &str, meta: Meta) -> TurnRequest {
        let ws = Workspace::at(dir);
        std::fs::create_dir_all(ws.dir()).unwrap();
        let script_path = dir.join("fake.sh");
        std::fs::write(&script_path, script).unwrap();
        TurnRequest {
            ws,
            binary: "sh".into(),
            argv: vec![script_path.display().to_string()],
            model: "sonnet".into(),
            meta,
        }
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
        let mut seen = 0;
        let out = run_turn(req, |_| seen += 1).unwrap();
        assert!(seen >= 6);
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
        assert_eq!(rec.cache_creation_tokens, 1905);
        assert_eq!(rec.num_turns, 2);
        assert!(rec.transcript.ends_with(".jsonl"));
    }

    #[test]
    fn nonzero_exit_surfaces_stderr_tail_as_error_event() {
        let tmp = tempfile::tempdir().unwrap();
        let req = request(tmp.path(), "echo boom >&2\nexit 3\n", Meta::default());
        let ws = req.ws.clone();
        let out = run_turn(req, |_| {}).unwrap();
        let err = out.error.unwrap();
        assert!(err.contains("boom"), "{err}");
        assert!(!ws.dispatches_path().exists());
    }

    #[test]
    fn missing_binary_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let mut req = request(tmp.path(), "", Meta::default());
        req.binary = "/nonexistent/claude".into();
        assert!(spawn(req).is_err());
    }

    #[test]
    fn iso_timestamps_are_correct() {
        assert_eq!(iso_from_unix(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_from_unix(1_796_900_400), "2026-12-10T11:00:00Z");
        assert_eq!(iso_from_unix(951_782_400), "2000-02-29T00:00:00Z");
    }
}
