//! Live workspace events for front ends: one thread polls file modification times and byte
//! offsets (no dependency) and sends coalesced [`WsEvent`]s.
//!
//! Changes are debounced: events are held until the files have been quiet for [`DEBOUNCE`], or at
//! most [`MAX_HOLD`] when changes never stop (a streaming session), then sent together. Reload
//! items are deduplicated.

use crate::detached::{self, Tail};
use crate::engine::DispatchRecord;
use crate::reload::Item;
use crate::stream::Event;
use crate::workspace::Workspace;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

pub const DEBOUNCE: Duration = Duration::from_millis(150);
pub const MAX_HOLD: Duration = Duration::from_millis(600);
const POLL: Duration = Duration::from_millis(40);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsEvent {
    /// A new line in `runs/dispatches.jsonl`.
    DispatchRecorded { record: Box<DispatchRecord> },
    /// A new event in a live or detached session's `events.jsonl`.
    SessionEvent {
        session: String,
        seq: u64,
        event: Event,
    },
    /// Workspace files a running session may need to reload (config, prompts, skills, agents,
    /// mcp, extensions, memory, design), by [`Item::name`].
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

/// Merge duplicates: one `ReloadNeeded` with every item, one `ContextChanged`; other events keep their order.
fn coalesce(events: Vec<WsEvent>) -> Vec<WsEvent> {
    let mut out: Vec<WsEvent> = Vec::new();
    for e in events {
        match e {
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

struct Watcher {
    ws: Workspace,
    sessions: BTreeMap<String, Tail>,
    dispatches: Tail,
    context: Tail,
    items: BTreeMap<Item, Vec<(String, u128, u64)>>,
}

impl Watcher {
    fn new(ws: Workspace) -> Self {
        let mut w = Self {
            sessions: BTreeMap::new(),
            dispatches: Tail::from_end(&ws.dispatches_path()),
            context: Tail::from_end(&ws.context_log_path()),
            items: crate::watch::signatures(&ws),
            ws,
        };
        for id in w.session_ids() {
            let p = detached::Paths::new(&w.ws, &id).map(|p| p.events());
            if let Ok(p) = p {
                w.sessions.insert(id, Tail::from_end(&p));
            }
        }
        w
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
    fn dispatches_are_reported() {
        let (_d, ws) = setup();
        let rx = watch(&ws);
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
    fn events_serialize_with_a_type_tag() {
        let e = WsEvent::ContextChanged;
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"type":"context_changed"}"#
        );
    }
}
