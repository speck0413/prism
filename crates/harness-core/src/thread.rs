//! The task thread: `.harness/tasks/<0007>.thread.jsonl`, one JSON entry per line, appended by the
//! flow runner, dispatch and the owner. It lives under `tasks/`, which is not a trust gate path
//! (agents cannot write `.harness/**` anyway), so appending to it never trips the gate check.
//!
//! Owner notes (`human_note`) are always delivered: into the inbox of a live or detached session
//! bound to the task, else into the task's next dispatch prompt. A delivery is recorded in the
//! thread as a `handoff` entry whose `refs.delivered` names the note.

use crate::detached::{self, append_line};
use crate::workspace::Workspace;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    AttemptStarted,
    Signal,
    Check,
    Transition,
    HumanNote,
    Handoff,
    Guard,
    Error,
    Compaction,
}

/// One line of a thread file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// UTC with milliseconds: `2026-12-05T10:00:00.123Z`.
    pub ts: String,
    pub kind: Kind,
    /// Who: an agent name, `flow`, `harness` or `owner`.
    pub from: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub refs: BTreeMap<String, Value>,
}

impl Entry {
    /// A string ref, if present.
    pub fn ref_str(&self, key: &str) -> Option<&str> {
        self.refs.get(key).and_then(Value::as_str)
    }
}

/// What happened to an owner note when it was added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "delivery", content = "session", rename_all = "snake_case")]
pub enum Delivery {
    /// Queued into the inbox of this live or detached session.
    Session(String),
    /// Waits for the task's next dispatch prompt.
    Pending,
}

pub fn path(ws: &Workspace, id: u32) -> PathBuf {
    ws.tasks_dir().join(format!("{id:04}.thread.jsonl"))
}

fn now_ms() -> String {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let iso = crate::engine::iso_from_unix(d.as_secs());
    format!("{}.{:03}Z", iso.trim_end_matches('Z'), d.subsec_millis())
}

fn refs_of(v: Value) -> BTreeMap<String, Value> {
    match v {
        Value::Object(m) => m.into_iter().collect(),
        _ => BTreeMap::new(),
    }
}

/// Append one entry. `refs` is a JSON object (anything else means none).
pub fn append(
    ws: &Workspace,
    id: u32,
    kind: Kind,
    from: &str,
    text: &str,
    refs: Value,
) -> Result<Entry> {
    let entry = Entry {
        ts: now_ms(),
        kind,
        from: from.into(),
        text: text.into(),
        refs: refs_of(refs),
    };
    std::fs::create_dir_all(ws.tasks_dir())?;
    append_line(&path(ws, id), &serde_json::to_string(&entry)?)
        .with_context(|| format!("appending to {}", path(ws, id).display()))?;
    Ok(entry)
}

/// [`append`] where a failure must not stop the run: the thread is a record, not a gate.
pub fn record(ws: &Workspace, id: u32, kind: Kind, from: &str, text: &str, refs: Value) {
    if let Err(e) = append(ws, id, kind, from, text, refs) {
        eprintln!("warning: task {id:04} thread: {e:#}");
    }
}

/// Every entry of the thread (lines that do not parse are skipped).
pub fn read(ws: &Workspace, id: u32) -> Vec<Entry> {
    crate::text::read(path(ws, id))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// One entry as text: `ts [kind] from: text`, extra lines indented, then the refs.
pub fn render_entry(e: &Entry) -> String {
    let kind = serde_json::to_value(e.kind)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default();
    let mut out = format!("{} [{kind}] {}:", e.ts, e.from);
    let mut lines = e.text.lines();
    if let Some(first) = lines.next() {
        out.push(' ');
        out.push_str(first);
    }
    for l in lines {
        out.push_str("\n    ");
        out.push_str(l);
    }
    if !e.refs.is_empty() {
        let refs: Vec<String> = e
            .refs
            .iter()
            .map(|(k, v)| match v {
                Value::String(s) => format!("{k}={s}"),
                other => format!("{k}={other}"),
            })
            .collect();
        out.push_str(&format!("\n    ({})", refs.join(", ")));
    }
    out
}

/// The whole thread as text, one entry per paragraph.
pub fn render(entries: &[Entry]) -> String {
    entries
        .iter()
        .map(render_entry)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Add an owner note to the thread without delivering it.
pub fn add_note(ws: &Workspace, id: u32, text: &str) -> Result<Entry> {
    let n = read(ws, id).len() + 1;
    append(
        ws,
        id,
        Kind::HumanNote,
        "owner",
        text,
        serde_json::json!({ "id": format!("n{n}") }),
    )
}

fn mark_delivered(ws: &Workspace, id: u32, note: &Entry, via: &str) {
    record(
        ws,
        id,
        Kind::Handoff,
        "harness",
        &crate::templates::message(Some(ws), "owner_delivered", &[("via", via)]),
        serde_json::json!({
            "delivered": note.ref_str("id").unwrap_or_default(),
            "via": via,
        }),
    );
}

/// Owner notes no delivery has been recorded for.
pub fn pending_notes(ws: &Workspace, id: u32) -> Vec<Entry> {
    let entries = read(ws, id);
    let delivered: Vec<&str> = entries
        .iter()
        .filter(|e| e.kind == Kind::Handoff)
        .filter_map(|e| e.ref_str("delivered"))
        .collect();
    entries
        .iter()
        .filter(|e| e.kind == Kind::HumanNote)
        .filter(|e| e.ref_str("id").is_some_and(|i| !delivered.contains(&i)))
        .cloned()
        .collect()
}

/// The pending owner notes, marked delivered into a dispatch prompt.
pub fn take_pending(ws: &Workspace, id: u32) -> Vec<Entry> {
    let notes = pending_notes(ws, id);
    for n in &notes {
        mark_delivered(ws, id, n, "prompt");
    }
    notes
}

/// A live or detached session working on the task: bound with `session start --task`, not over
/// and not stale.
pub fn active_session(ws: &Workspace, id: u32) -> Option<detached::State> {
    let cfg = detached::settings(ws);
    detached::list(ws)
        .into_iter()
        .find(|s| s.task == Some(id) && !s.status.is_over() && !s.is_stale(&cfg))
}

/// An owner note as the model reads it (`prompts/owner-feedback.md`).
pub fn owner_feedback(ws: &Workspace, text: &str) -> String {
    crate::templates::text(Some(ws), "owner-feedback", &[("text", text)])
}

/// Add an owner note and deliver it: into the inbox of a session working on the task, else it
/// stays pending for the next dispatch prompt.
pub fn note(ws: &Workspace, id: u32, text: &str) -> Result<Delivery> {
    crate::tasks::get(ws, id)?;
    let entry = add_note(ws, id, text)?;
    let Some(session) = active_session(ws, id) else {
        return Ok(Delivery::Pending);
    };
    detached::Paths::new(ws, &session.id)?.send(&owner_feedback(ws, text))?;
    mark_delivered(ws, id, &entry, &format!("session:{}", session.id));
    Ok(Delivery::Session(session.id))
}

/// Marks a task as being dispatched while alive (`runs/dispatching/<id>` holds the pid).
pub struct Dispatching {
    file: PathBuf,
}

fn dispatching_dir(ws: &Workspace) -> PathBuf {
    ws.runs_dir().join("dispatching")
}

pub fn dispatching(ws: &Workspace, id: u32) -> Dispatching {
    let dir = dispatching_dir(ws);
    let file = dir.join(format!("{id:04}"));
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(&file, std::process::id().to_string());
    }
    Dispatching { file }
}

impl Drop for Dispatching {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

pub(crate) fn pid_alive(pid: u32) -> bool {
    if cfg!(windows) {
        // No /proc and no `kill` here; `tasklist` prints the process's row when it exists.
        return std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .is_ok_and(|o| {
                o.status.success()
                    && String::from_utf8_lossy(&o.stdout).contains(&format!("\"{pid}\""))
            });
    }
    if std::path::Path::new("/proc/self").exists() {
        return std::path::Path::new(&format!("/proc/{pid}")).exists();
    }
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Tasks being dispatched right now (their marker's process is alive).
pub fn dispatching_now(ws: &Workspace) -> Vec<u32> {
    let mut ids: Vec<u32> = std::fs::read_dir(dispatching_dir(ws))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let id: u32 = e.file_name().to_string_lossy().parse().ok()?;
            let pid: u32 = crate::text::read(e.path()).ok()?.trim().parse().ok()?;
            pid_alive(pid).then_some(id)
        })
        .collect();
    ids.sort();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> (tempfile::TempDir, Workspace) {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::at(d.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        (d, ws)
    }

    #[test]
    fn entries_round_trip_with_the_documented_shape() {
        let (_d, ws) = ws();
        append(
            &ws,
            7,
            Kind::Check,
            "flow",
            "tail",
            serde_json::json!({"exit_code": 3}),
        )
        .unwrap();
        let line = crate::text::read(path(&ws, 7)).unwrap();
        let v: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(v["kind"], "check");
        assert_eq!(v["from"], "flow");
        assert_eq!(v["text"], "tail");
        assert_eq!(v["refs"]["exit_code"], 3);
        assert!(v["ts"].as_str().unwrap().ends_with('Z'));
        assert_eq!(read(&ws, 7).len(), 1);
    }

    #[test]
    fn a_note_is_pending_until_marked_delivered_once() {
        let (_d, ws) = ws();
        add_note(&ws, 1, "use sqlite").unwrap();
        assert_eq!(pending_notes(&ws, 1).len(), 1);
        let taken = take_pending(&ws, 1);
        assert_eq!(taken[0].text, "use sqlite");
        assert!(pending_notes(&ws, 1).is_empty());
        assert!(take_pending(&ws, 1).is_empty());
    }

    #[test]
    fn dispatching_marker_lists_the_task_until_dropped() {
        let (_d, ws) = ws();
        let g = dispatching(&ws, 3);
        assert_eq!(dispatching_now(&ws), [3]);
        drop(g);
        assert!(dispatching_now(&ws).is_empty());
    }
}
