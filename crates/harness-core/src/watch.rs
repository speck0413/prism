//! A polling file watcher over `.harness/` (no dependency): every interval it compares the
//! modification times and sizes of each reloadable item and sends the items that changed.
//! The TUI and egui front ends use the same receiver.

use crate::reload::{collect_files, Item};
use crate::workspace::Workspace;
use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, UNIX_EPOCH};

/// How often the files are checked.
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(2);
/// Overrides the interval, in milliseconds (tests).
pub const INTERVAL_ENV: &str = "HARNESS_WATCH_MS";

/// The interval to use: the environment override, else [`DEFAULT_INTERVAL`].
pub fn interval() -> Duration {
    std::env::var(INTERVAL_ENV)
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(DEFAULT_INTERVAL, Duration::from_millis)
}

/// A running watcher; dropping it stops the thread.
pub struct Watch {
    /// The items that changed in each poll that saw a change.
    pub events: Receiver<Vec<Item>>,
    _stop: Sender<()>,
}

impl Watch {
    pub fn spawn(ws: &Workspace, interval: Duration) -> Self {
        let (tx, events) = mpsc::channel();
        let (stop, stop_rx) = mpsc::channel::<()>();
        let ws = ws.clone();
        let mut last = signatures(&ws);
        std::thread::spawn(move || {
            // A message or a dropped sender means stop; a timeout means poll again.
            while let Err(mpsc::RecvTimeoutError::Timeout) = stop_rx.recv_timeout(interval) {
                let now = signatures(&ws);
                let changed: Vec<Item> = Item::ALL
                    .iter()
                    .copied()
                    .filter(|i| last.get(i) != now.get(i))
                    .collect();
                last = now;
                if !changed.is_empty() && tx.send(changed).is_err() {
                    return;
                }
            }
        });
        Self {
            events,
            _stop: stop,
        }
    }
}

/// Per item: every file's modification time and size.
pub(crate) fn signatures(ws: &Workspace) -> BTreeMap<Item, Vec<(String, u128, u64)>> {
    Item::ALL
        .iter()
        .map(|&item| {
            let mut files = Vec::new();
            for p in item.paths(ws) {
                collect_files(&p, &mut files);
            }
            let sig = files
                .into_iter()
                .filter_map(|f| {
                    let m = std::fs::metadata(&f).ok()?;
                    let t = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
                    Some((f.display().to_string(), t.as_nanos(), m.len()))
                })
                .collect();
            (item, sig)
        })
        .collect()
}
