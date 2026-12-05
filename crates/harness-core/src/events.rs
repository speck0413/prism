//! Live workspace events for front ends: one thread polls file modification times and byte
//! offsets (no dependency) and sends coalesced [`WsEvent`]s.
//!
//! Changes are debounced: events are held until the files have been quiet for [`DEBOUNCE`], or at
//! most [`MAX_HOLD`] when changes never stop (a streaming session), then sent together. Task
//! changes and reload items are deduplicated; thread entries of one task are merged.

use crate::detached::{self, Tail};
use crate::engine::DispatchRecord;
use crate::reload::Item;
use crate::stream::Event;
use crate::thread::{self, Entry};
use crate::workspace::Workspace;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, UNIX_EPOCH};

pub const DEBOUNCE: Duration = Duration::from_millis(150);
pub const MAX_HOLD: Duration = Duration::from_millis(600);
const POLL: Duration = Duration::from_millis(40);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsEvent {
    /// A task file was created, changed or removed.
    TaskChanged { id: u32 },
    /// New lines in a task's thread.
    ThreadAppended { id: u32, entries: Vec<Entry> },
    /// A new line in `runs/dispatches.jsonl`.
    DispatchRecorded { record: Box<DispatchRecord> },
    /// A new event in a live or detached session's `events.jsonl`.
    SessionEvent {
        session: String,
        seq: u64,
        event: Event,
    },
    /// Workspace files a running session may need to reload (config, prompts, skills, agents,
    /// mcp, extensions, workflows, memory, design), by [`Item::name`].
    ReloadNeeded { items: Vec<String> },
    /// The context panel's numbers may have changed: an item was loaded (`runs/context.jsonl`),
    /// a call was recorded, or memory, skills, design guides, prompts or mcp changed.
    ContextChanged,
}

/// Start watching `ws`. The baseline is taken before this returns, so a change made after the
/// call is always reported. The thread ends when the receiver is dropped.
pub fn watch(ws: &Workspace) -> Receiver<WsEvent> {
    watch_with(ws, DEBOUNCE)
}

/// [`watch`] with another debounce (tests).
pub fn watch_with(ws: &Workspace, debounce: Duration) -> Receiver<WsEvent> {
    let (tx, rx) = mpsc::channel();
    let mut w = Watcher::new(ws.clone());
    std::thread::spawn(move || {
        let mut pending: Vec<WsEvent> = Vec::new();
        let (mut first, mut last): (Option<Instant>, Instant) = (None, Instant::now());
        loop {
            std::thread::sleep(POLL);
            let new = w.poll();
            if !new.is_empty() {
                pending.extend(new);
                first.get_or_insert_with(Instant::now);
                last = Instant::now();
            }
            let due = first.is_some_and(|f| last.elapsed() >= debounce || f.elapsed() >= MAX_HOLD);
            if due {
                first = None;
                for e in coalesce(std::mem::take(&mut pending)) {
                    if tx.send(e).is_err() {
                        return;
                    }
                }
            }
        }
    });
    rx
}

/// Merge duplicates: one `TaskChanged` per task, thread entries per task in order, one
/// `ReloadNeeded` with every item, one `ContextChanged`; other events keep their order.
fn coalesce(events: Vec<WsEvent>) -> Vec<WsEvent> {
    let mut out: Vec<WsEvent> = Vec::new();
    for e in events {
        match e {
            WsEvent::TaskChanged { id } => {
                if !out.contains(&WsEvent::TaskChanged { id }) {
                    out.push(WsEvent::TaskChanged { id });
                }
            }
            WsEvent::ThreadAppended { id, entries } => {
                let found = out.iter_mut().find_map(|o| match o {
                    WsEvent::ThreadAppended { id: i, entries: es } if *i == id => Some(es),
                    _ => None,
                });
                match found {
                    Some(es) => es.extend(entries),
                    None => out.push(WsEvent::ThreadAppended { id, entries }),
                }
            }
            WsEvent::ReloadNeeded { items } => {
                let found = out.iter_mut().find_map(|o| match o {
                    WsEvent::ReloadNeeded { items: is } => Some(is),
                    _ => None,
                });
                match found {
                    Some(is) => {
                        for i in items {
                            if !is.contains(&i) {
                                is.push(i);
                            }
                        }
                    }
                    None => out.push(WsEvent::ReloadNeeded { items }),
                }
            }
            WsEvent::ContextChanged => {
                if !out.contains(&WsEvent::ContextChanged) {
                    out.push(WsEvent::ContextChanged);
                }
            }
            other => out.push(other),
        }
    }
    out
}

type Sig = (u128, u64);

fn sig(path: &PathBuf) -> Option<Sig> {
    let m = std::fs::metadata(path).ok()?;
    let t = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((t.as_nanos(), m.len()))
}

struct Watcher {
    ws: Workspace,
    tasks: BTreeMap<u32, Sig>,
    threads: BTreeMap<u32, Tail>,
    sessions: BTreeMap<String, Tail>,
    dispatches: Tail,
    context: Tail,
    items: BTreeMap<Item, Vec<(String, u128, u64)>>,
}

impl Watcher {
    fn new(ws: Workspace) -> Self {
        let mut w = Self {
            tasks: BTreeMap::new(),
            threads: BTreeMap::new(),
            sessions: BTreeMap::new(),
            dispatches: Tail::from_end(&ws.dispatches_path()),
            context: Tail::from_end(&ws.context_log_path()),
            items: crate::watch::signatures(&ws),
            ws,
        };
        w.tasks = w.task_sigs();
        for id in w.thread_ids() {
            w.threads
                .insert(id, Tail::from_end(&thread::path(&w.ws, id)));
        }
        for id in w.session_ids() {
            let p = detached::Paths::new(&w.ws, &id).map(|p| p.events());
            if let Ok(p) = p {
                w.sessions.insert(id, Tail::from_end(&p));
            }
        }
        w
    }

    fn task_sigs(&self) -> BTreeMap<u32, Sig> {
        let mut out = BTreeMap::new();
        for e in std::fs::read_dir(self.ws.tasks_dir())
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(stem) = name.strip_suffix(".md") else {
                continue;
            };
            let Some(id) = stem.split('-').next().and_then(|n| n.parse().ok()) else {
                continue;
            };
            if let Some(s) = sig(&e.path()) {
                out.insert(id, s);
            }
        }
        out
    }

    fn thread_ids(&self) -> Vec<u32> {
        std::fs::read_dir(self.ws.tasks_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.strip_suffix(".thread.jsonl")?.parse().ok()
            })
            .collect()
    }

    fn session_ids(&self) -> Vec<String> {
        std::fs::read_dir(detached::live_root(&self.ws))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect()
    }

    fn poll(&mut self) -> Vec<WsEvent> {
        let mut out = Vec::new();
        // Tasks.
        let now = self.task_sigs();
        let mut changed: Vec<u32> = now
            .iter()
            .filter(|(k, v)| self.tasks.get(k) != Some(v))
            .map(|(k, _)| *k)
            .collect();
        changed.extend(self.tasks.keys().filter(|k| !now.contains_key(k)));
        changed.sort();
        self.tasks = now;
        out.extend(changed.into_iter().map(|id| WsEvent::TaskChanged { id }));
        // Threads.
        for id in self.thread_ids() {
            let p = thread::path(&self.ws, id);
            let tail = self.threads.entry(id).or_default();
            let entries: Vec<Entry> = tail
                .read(&p)
                .iter()
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect();
            if !entries.is_empty() {
                out.push(WsEvent::ThreadAppended { id, entries });
            }
        }
        // Dispatch records.
        let mut recorded = false;
        for l in self.dispatches.read(&self.ws.dispatches_path()) {
            if let Ok(record) = serde_json::from_str::<DispatchRecord>(&l) {
                out.push(WsEvent::DispatchRecorded {
                    record: Box::new(record),
                });
                recorded = true;
            }
        }
        // Session events.
        for id in self.session_ids() {
            let Ok(paths) = detached::Paths::new(&self.ws, &id) else {
                continue;
            };
            let events = paths.events();
            let tail = self.sessions.entry(id.clone()).or_default();
            for l in tail.read(&events) {
                if let Some((seq, event)) = detached::parse_event_line(&l) {
                    out.push(WsEvent::SessionEvent {
                        session: id.clone(),
                        seq,
                        event,
                    });
                }
            }
        }
        // Reloadable files and the context log.
        let items = crate::watch::signatures(&self.ws);
        let changed: Vec<Item> = Item::ALL
            .iter()
            .copied()
            .filter(|i| self.items.get(i) != items.get(i))
            .collect();
        self.items = items;
        let loads = !self.context.read(&self.ws.context_log_path()).is_empty();
        let context_item = changed.iter().any(|i| {
            matches!(
                i,
                Item::Memory | Item::Skills | Item::Design | Item::Prompts | Item::Mcp
            )
        });
        if !changed.is_empty() {
            out.push(WsEvent::ReloadNeeded {
                items: changed.iter().map(|i| i.name().to_string()).collect(),
            });
        }
        if loads || recorded || context_item {
            out.push(WsEvent::ContextChanged);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thread::{append, Kind};

    const WAIT: Duration = Duration::from_secs(5);

    fn setup() -> (tempfile::TempDir, Workspace) {
        let d = tempfile::tempdir().unwrap();
        crate::init::init(d.path()).unwrap();
        let ws = Workspace::at(d.path());
        (d, ws)
    }

    /// Receive until `pick` accepts an event.
    fn expect<T>(rx: &Receiver<WsEvent>, pick: impl Fn(&WsEvent) -> Option<T>) -> T {
        let end = Instant::now() + WAIT;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let e = rx.recv_timeout(left).expect("event not seen in time");
            if let Some(t) = pick(&e) {
                return t;
            }
        }
    }

    #[test]
    fn tasks_threads_and_dispatches_are_reported() {
        let (_d, ws) = setup();
        let rx = watch(&ws);
        crate::tasks::add(&ws, "t", "", "tdd").unwrap();
        expect(&rx, |e| {
            matches!(e, WsEvent::TaskChanged { id: 1 }).then_some(())
        });
        for n in 0..3 {
            append(
                &ws,
                1,
                Kind::Signal,
                "a",
                &format!("n{n}"),
                serde_json::json!({}),
            )
            .unwrap();
        }
        // The three quick appends arrive as one event.
        let entries = expect(&rx, |e| match e {
            WsEvent::ThreadAppended { id: 1, entries } => Some(entries.clone()),
            _ => None,
        });
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[2].text, "n2");

        let rec = serde_json::json!({
            "ts":"t","session_id":"s","model":"m","duration_ms":1,"num_turns":1,
            "input_tokens":1,"output_tokens":1,"cache_read_tokens":0,"cache_creation_tokens":0,
            "cost_usd":0.1,"tool_counts":{},"is_error":false,"permission_denials":[],"transcript":""
        });
        std::fs::create_dir_all(ws.runs_dir()).unwrap();
        crate::detached::append_line(&ws.dispatches_path(), &rec.to_string()).unwrap();
        expect(&rx, |e| {
            matches!(e, WsEvent::DispatchRecorded { .. }).then_some(())
        });
        expect(&rx, |e| matches!(e, WsEvent::ContextChanged).then_some(()));
    }

    #[test]
    fn session_events_reload_and_context_changes_are_reported() {
        let (_d, ws) = setup();
        let (id, paths) = crate::detached::create(&ws).unwrap();
        let rx = watch(&ws);
        let mut log = crate::detached::EventLog::open(&paths);
        log.append(&Event::Text {
            text: "hello".into(),
        })
        .unwrap();
        let (session, seq) = expect(&rx, |e| match e {
            WsEvent::SessionEvent {
                session,
                seq,
                event: Event::Text { text },
            } if text == "hello" => Some((session.clone(), *seq)),
            _ => None,
        });
        assert_eq!((session, seq), (id, 1));

        std::fs::write(ws.memory_path(), "a fact\n").unwrap();
        let items = expect(&rx, |e| match e {
            WsEvent::ReloadNeeded { items } => Some(items.clone()),
            _ => None,
        });
        assert!(items.contains(&"memory".to_string()), "{items:?}");
        expect(&rx, |e| matches!(e, WsEvent::ContextChanged).then_some(()));

        crate::context::record_load(&ws, "skill:x", 3).unwrap();
        expect(&rx, |e| matches!(e, WsEvent::ContextChanged).then_some(()));
    }

    #[test]
    fn nothing_is_sent_for_what_existed_before_the_watch() {
        let (_d, ws) = setup();
        crate::tasks::add(&ws, "t", "", "tdd").unwrap();
        append(&ws, 1, Kind::Signal, "a", "old", serde_json::json!({})).unwrap();
        let rx = watch_with(&ws, Duration::from_millis(20));
        append(&ws, 1, Kind::Signal, "a", "new", serde_json::json!({})).unwrap();
        let entries = expect(&rx, |e| match e {
            WsEvent::ThreadAppended { entries, .. } => Some(entries.clone()),
            _ => None,
        });
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].text, "new");
    }

    #[test]
    fn events_serialize_with_a_type_tag() {
        let e = WsEvent::TaskChanged { id: 4 };
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"type":"task_changed","id":4}"#
        );
    }
}
