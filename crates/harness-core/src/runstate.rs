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
        let held = crate::text::read(&self.path).unwrap_or_default();
        if held.trim() == std::process::id().to_string() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}
