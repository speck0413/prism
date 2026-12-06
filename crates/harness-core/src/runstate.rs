//! What a `flow run` keeps outside its own memory: the one-run-per-workspace lock
//! (`.harness/run.lock`, holding the pid) and the small state of a run-scope flow that a rerun
//! picks up (`.harness/runs/run-state.json`: the round, the session id and the spend so far).

use crate::workspace::Workspace;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

fn lock_path(ws: &Workspace) -> PathBuf {
    ws.dir().join("run.lock")
}

/// Held while a `flow run` works in the workspace; dropping it frees the workspace.
pub struct RunLock {
    path: PathBuf,
}

impl RunLock {
    /// Take the lock, or fail at once naming the pid that holds it. A lock whose process is
    /// gone is taken over.
    pub fn take(ws: &Workspace) -> Result<Self> {
        let path = lock_path(ws);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let me = std::process::id();
        for _ in 0..5 {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut f) => {
                    use std::io::Write;
                    f.write_all(me.to_string().as_bytes())?;
                    crate::stop::hold_lock(path.clone());
                    return Ok(Self { path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let held = crate::text::read(&path).unwrap_or_default();
                    let pid: Option<u32> = held.trim().parse().ok();
                    if let Some(pid) = pid.filter(|p| *p == me || crate::thread::pid_alive(*p)) {
                        return Err(anyhow!(crate::templates::message(
                            Some(ws),
                            "run_locked",
                            &[("pid", &pid.to_string())]
                        )));
                    }
                    // Stale: its process is gone (or the file is empty or garbled). Take over,
                    // but only the file we just read.
                    if crate::text::read(&path).unwrap_or_default() == held {
                        let _ = std::fs::remove_file(&path);
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(anyhow!(crate::templates::message(
            Some(ws),
            "run_locked",
            &[("pid", "unknown")]
        )))
    }
}

impl Drop for RunLock {
    fn drop(&mut self) {
        crate::stop::forget_lock();
        let held = crate::text::read(&self.path).unwrap_or_default();
        if held.trim() == std::process::id().to_string() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// What a run-scope flow keeps so a rerun after a stop or a crash goes on where it was: the
/// rounds already used, the session to resume and the money already spent. Nothing else of the
/// run is saved.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RunState {
    /// The task that carries the run, and the state it is in; a file for another is ignored.
    pub task: u32,
    pub state: String,
    pub attempts: u32,
    #[serde(default)]
    pub session_id: String,
    /// The model the session ran on (a session resumes only on the same one).
    #[serde(default)]
    pub session_model: Option<String>,
    #[serde(default)]
    pub spent_usd: f64,
    /// The run engine's phase (`[flow] engine = "run"`, see `run.rs`); empty for the flow runner.
    #[serde(default)]
    pub phase: String,
    /// The exit codes and output hash of the last failed gates, to spot the same failure twice.
    #[serde(default)]
    pub fail_codes: Vec<i32>,
    #[serde(default)]
    pub fail_hash: String,
    /// What the next round is told about the failed gates.
    #[serde(default)]
    pub feedback: String,
}

fn state_path(ws: &Workspace) -> PathBuf {
    ws.runs_dir().join("run-state.json")
}

impl RunState {
    /// The saved state, when it belongs to `task` in `state`.
    pub fn load(ws: &Workspace, task: u32, state: &str) -> Option<Self> {
        let text = crate::text::read(state_path(ws)).ok()?;
        let saved: Self = serde_json::from_str(&text).ok()?;
        (saved.task == task && saved.state == state).then_some(saved)
    }

    pub fn save(&self, ws: &Workspace) {
        let path = state_path(ws);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(text) = serde_json::to_string_pretty(self) {
            // Written whole and renamed, so a stop in the middle leaves the old file.
            let tmp = path.with_extension("tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn clear(ws: &Workspace) {
        let _ = std::fs::remove_file(state_path(ws));
    }
}
