//! The Runs list keeps every charge. A successful retry folds earlier failures
//! under its row. The dispatch log itself stays an account of what happened.

use super::{load, DispatchRecord, Workspace};
use crate::detached;
use crate::stream::Event;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

#[derive(Default, Serialize, Deserialize)]
pub struct History {
    pub records: Vec<DispatchRecord>,
    /// Successful call index -> the failed attempts at that message. Indices
    /// are local to this response. Two calls can share a session and second.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub earlier: BTreeMap<usize, Earlier>,
}

#[derive(Serialize, Deserialize)]
pub struct Earlier {
    pub calls: Vec<usize>,
    pub label: String,
}

impl History {
    pub fn resolved(&self) -> HashSet<usize> {
        self.earlier
            .values()
            .flat_map(|e| e.calls.iter().copied())
            .collect()
    }

    pub fn failed(&self) -> usize {
        self.records
            .iter()
            .filter(|r| failed(r))
            .count()
            .saturating_sub(self.resolved().len())
    }
}

fn failed(r: &DispatchRecord) -> bool {
    r.is_error || r.guard_tripped.is_some()
}

pub fn history(ws: &Workspace, since: Option<&str>) -> anyhow::Result<History> {
    let records = load(ws, None)?;
    let link = records.iter().any(|r| chat_call(r) && failed(r));
    let mut history = History::default();
    let mut calls = Calls::new();
    for r in records {
        let visible = since.is_none_or(|s| r.ts.as_str() >= s);
        if link && chat_call(&r) {
            // Even a result outside the date range consumes its corresponding
            // event. Otherwise two identical results could trade places.
            let result = match &r.guard_tripped {
                Some(rule) => Outcome::Guard(rule.clone()),
                None => Outcome::Done(r.is_error, r.duration_ms, r.input_tokens, r.output_tokens),
            };
            calls
                .entry(r.session_id.clone())
                .or_default()
                .push_back((result, visible.then_some(history.records.len())));
        }
        if visible {
            history.records.push(r);
        }
    }
    if !calls.is_empty() {
        history.earlier = retries(ws, calls);
    }
    Ok(history)
}

fn chat_call(r: &DispatchRecord) -> bool {
    r.task.is_none() && r.agent.is_none() && !r.session_id.is_empty() && r.session_id != "unknown"
}

// The engine writes a dispatch even when the backend never returned a
// result. The holder sees the guard rule, or the usage before the exit.
#[derive(PartialEq)]
enum Outcome {
    Done(bool, u64, u64, u64), // failure, milliseconds, input and output
    Guard(String),
    Exit(u64, u64),
}

impl Outcome {
    fn matches(&self, record: &Self) -> bool {
        match (self, record) {
            (Self::Exit(i, o), Self::Done(true, _, input, output)) => i == input && o == output,
            _ => self == record,
        }
    }
}

// Break ties in append order within each backend session.
type Calls = HashMap<String, VecDeque<(Outcome, Option<usize>)>>;
type Place = (String, String, usize); // chat, topic, turn number

#[derive(Clone)]
struct Turn {
    place: Place,
    rewind: bool,
    replay: bool,
    message: Option<u64>,
}

#[derive(Default)]
struct Attempts {
    calls: Vec<usize>,
    message: Option<u64>,
}

/// A backend session can answer many questions. Edit can change both the words
/// and the session. Follow the holder's rewind, including across a reopen.
fn retries(ws: &Workspace, mut calls: Calls) -> BTreeMap<usize, Earlier> {
    let mut pending = HashMap::<Place, Attempts>::new();
    let mut earlier = BTreeMap::new();
    let mut labels = HashMap::new();
    for state in detached::list(ws).into_iter().rev() {
        let Ok(paths) = detached::Paths::new(ws, &state.id) else {
            continue;
        };
        let path = paths.events();
        let log = Log::read(&path, &state);
        for (session, outcome, turn) in log.results.iter().chain(&log.exit) {
            let call = calls.get_mut(session).and_then(|queue| {
                let at = queue.iter().position(|(o, _)| outcome.matches(o))?;
                queue.remove(at)?.1
            });
            let Some(turn) = turn else { continue };
            let mut tries = pending.remove(&turn.place).unwrap_or_default();
            // Replay sends the same later messages with no sender id. A new
            // message at a deleted position is a different question.
            let replay = turn.replay && turn.message.is_some() && turn.message == tries.message;
            if !turn.rewind && !replay {
                tries.calls.clear();
            }
            let Some(i) = call else { continue };
            if !matches!(outcome, Outcome::Done(false, ..)) {
                tries.calls.push(i);
                tries.message = turn.message;
                pending.insert(turn.place.clone(), tries);
            } else if !tries.calls.is_empty() && tries.calls.iter().all(|&old| old < i) {
                let n = tries.calls.len();
                let label = labels.entry(n).or_insert_with(|| {
                    let key = if n == 1 {
                        "run_earlier_try"
                    } else {
                        "run_earlier_tries"
                    };
                    crate::templates::message(Some(ws), key, &[("n", &n.to_string())])
                });
                earlier.insert(
                    i,
                    Earlier {
                        calls: tries.calls,
                        label: label.clone(),
                    },
                );
            }
        }
        log.remember(path);
    }
    earlier
}

/// Dashboard and Runs refresh often. Tail append-only logs, retaining only
/// positions and small comparison keys, never message text or tool output.
#[derive(Default)]
struct Log {
    tail: detached::Tail,
    modified: Option<std::time::SystemTime>,
    chat: String,
    message: Option<u64>,
    turn: Option<Turn>,
    rewind: Option<(String, usize)>,
    session: String,
    input: u64,
    output: u64,
    exit: Option<(String, Outcome, Option<Turn>)>,
    results: Vec<(String, Outcome, Option<Turn>)>,
}

static LOGS: LazyLock<Mutex<HashMap<PathBuf, Log>>> = LazyLock::new(Default::default);

impl Log {
    fn read(path: &Path, state: &detached::State) -> Self {
        // Leave the lock free during I/O, including a project's first read.
        let mut log = LOGS.lock().unwrap().remove(path).unwrap_or_default();
        let Ok(meta) = path.metadata() else {
            return Self::default();
        };
        let modified = meta.modified().ok();
        if meta.len() < log.tail.offset()
            || meta.len() == log.tail.offset() && modified != log.modified
        {
            log = Self::default();
        }
        log.modified = modified;
        if log.chat.is_empty() {
            log.chat = if state.chat.is_empty() {
                &state.id
            } else {
                &state.chat
            }
            .clone();
        }
        while log.tail.offset() < meta.len() {
            let lines = log.tail.read_batch(path);
            if lines.is_empty() {
                break;
            }
            for line in lines {
                if let Some((_, event)) = detached::parse_event_line(&line) {
                    log.observe(event);
                }
            }
        }
        log
    }

    fn remember(self, path: PathBuf) {
        let mut logs = LOGS.lock().unwrap();
        // Bound the cache and favour the files that cost most to reread.
        if logs.len() >= 256 {
            let (smallest, log) = logs.iter().min_by_key(|(_, l)| l.tail.offset()).unwrap();
            if log.tail.offset() >= self.tail.offset() {
                return;
            }
            let discard = smallest.clone();
            logs.remove(&discard);
        }
        logs.insert(path, self);
    }

    fn observe(&mut self, event: Event) {
        match event {
            Event::Topics { chat, .. } if !chat.is_empty() => self.chat = chat,
            Event::User { text, files, .. } => {
                let mut hash = DefaultHasher::new();
                (text, files).hash(&mut hash);
                self.message = Some(hash.finish());
            }
            Event::Rewound { topic, n } => self.rewind = Some((topic, n)),
            Event::Turn { topic, n, cid } => {
                if let Some(exit) = self.exit.take() {
                    self.results.push(exit);
                }
                self.input = 0;
                self.output = 0;
                self.turn = Some(Turn {
                    rewind: self
                        .rewind
                        .take()
                        .is_some_and(|(t, at)| t == topic && at == n),
                    place: (self.chat.clone(), topic, n),
                    replay: cid.is_none(),
                    message: self.message.take(),
                });
            }
            Event::Init { session_id, .. } => self.session = session_id,
            Event::Usage(u) => {
                self.input = self.input.saturating_add(u.input_tokens);
                self.output = self.output.saturating_add(u.output_tokens);
            }
            Event::Interrupted { .. } => {
                self.exit = None;
                self.turn = None;
            }
            Event::Error { .. } if self.turn.is_some() => {
                // An error may be a notice. A result or interruption for
                // this turn takes precedence, even on a later refresh.
                self.exit = Some((
                    self.session.clone(),
                    Outcome::Exit(self.input, self.output),
                    self.turn.clone(),
                ));
            }
            Event::GuardTripped { rule, .. } => {
                self.exit = None;
                self.results
                    .push((self.session.clone(), Outcome::Guard(rule), self.turn.take()));
            }
            Event::Done(d) => {
                self.exit = None;
                self.session.clone_from(&d.session_id);
                let outcome = Outcome::Done(
                    d.is_error,
                    d.duration_ms,
                    d.usage.input_tokens,
                    d.usage.output_tokens,
                );
                self.results.push((d.session_id, outcome, self.turn.take()));
            }
            _ => {}
        }
    }
}
