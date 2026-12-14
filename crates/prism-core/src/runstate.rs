//! What a `flow run` keeps outside its own memory: the one-run-per-workspace lock
//! (`.prism/run.lock`, holding the pid) and the small state of a run-scope flow that a rerun
//! picks up (`.prism/runs/run-state.json`: the round, the session id and the spend so far).

use crate::workspace::Workspace;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Whether a process with this id is running (an ended one not yet reaped is not).
pub fn pid_alive(pid: u32) -> bool {
    // An unavailable process table is not evidence of death.
    probe_pid(pid).unwrap_or(true)
}

pub fn probe_pid(pid: u32) -> std::io::Result<bool> {
    #[cfg(windows)]
    {
        windows_probe(pid)
    }
    #[cfg(unix)]
    unix_probe(pid)
}

/// Asks the process table directly. The `tasklist` filter it replaces did not report an id that
/// no process has as gone, so a dead owner's temp folders were never swept.
#[cfg(windows)]
fn windows_probe(pid: u32) -> std::io::Result<bool> {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if h.is_null() {
        return match unsafe { GetLastError() } {
            // No process has this id.
            ERROR_INVALID_PARAMETER => Ok(false),
            // It exists, but belongs to someone this process may not watch.
            ERROR_ACCESS_DENIED => Ok(true),
            e => Err(std::io::Error::from_raw_os_error(e as i32)),
        };
    }
    // An ended process stays openable while a handle to it is open; it is signalled then.
    let waited = unsafe { WaitForSingleObject(h, 0) };
    unsafe { CloseHandle(h) };
    match waited {
        WAIT_TIMEOUT => Ok(true),
        WAIT_OBJECT_0 => Ok(false),
        _ => Err(std::io::Error::last_os_error()),
    }
}

#[cfg(unix)]
fn unix_probe(pid: u32) -> std::io::Result<bool> {
    if std::path::Path::new("/proc/self").exists() {
        let stat = match std::fs::read(format!("/proc/{pid}/stat")) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        let text = String::from_utf8_lossy(&stat);
        let state = text
            .rsplit_once(')')
            .map_or("", |(_, rest)| rest.trim_start());
        return Ok(!(state.starts_with('Z') || state.starts_with('X')));
    }
    // No /proc (macOS, the BSDs): ask the kernel. The `kill -0` command this replaces did not
    // report an id that no process has as gone, and took an ended, unreaped process for running.
    let Ok(id) = libc::pid_t::try_from(pid) else {
        return Ok(false);
    };
    if id <= 0 {
        // 0 and negative ids name process groups, never one process.
        return Ok(false);
    }
    if unsafe { libc::kill(id, 0) } != 0 {
        let e = std::io::Error::last_os_error();
        return match e.raw_os_error() {
            Some(libc::ESRCH) => Ok(false),
            // It exists, but belongs to someone this process may not signal.
            Some(libc::EPERM) => Ok(true),
            _ => Err(e),
        };
    }
    // An ended process its parent has not reaped yet still takes signals. `ps` names its state
    // (Z) on macOS and the BSDs.
    match std::process::Command::new("ps")
        .env("LC_ALL", "C")
        .args(["-o", "stat=", "-p", &id.to_string()])
        .output()
    {
        Ok(out) => {
            let stat = String::from_utf8_lossy(&out.stdout);
            let stat = stat.trim();
            if stat.is_empty() || stat.starts_with('Z') {
                return Ok(false);
            }
        }
        // Without ps the signal check above is the best answer there is.
        Err(_) => return Ok(true),
    }
    Ok(true)
}

fn lock_path(ws: &Workspace) -> PathBuf {
    ws.dir().join("run.lock")
}

/// Held while a `flow run` works in the workspace; dropping it frees the workspace.
pub struct RunLock {
    guard: std::fs::File,
    path: PathBuf,
}

impl RunLock {
    pub(crate) fn check_workspace(&self, ws: &Workspace) -> Result<()> {
        anyhow::ensure!(self.path == lock_path(ws), "wrong workspace for run lock");
        Ok(())
    }

    /// Whether a live process holds the lock now.
    pub fn held(ws: &Workspace) -> bool {
        crate::text::read(lock_path(ws))
            .ok()
            .and_then(|t| t.trim().parse::<u32>().ok())
            .is_some_and(pid_alive)
    }

    /// Take the lock, or fail at once if another run or build holds it. A lock whose process is
    /// gone is taken over.
    pub fn take(ws: &Workspace) -> Result<Self> {
        let path = lock_path(ws);
        // A second process must not mistake a newly created, still empty PID file
        // for a stale one. Keep the OS lock on a stable file across PID file removal.
        let guard = crate::detached::lock(&ws.dir().join("run.guard"), std::time::Duration::ZERO)?
            .ok_or_else(|| anyhow!(crate::templates::message(Some(ws), "run_busy", &[])))?;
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
                    return Ok(Self { path, guard });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let held = crate::text::read(&path).unwrap_or_default();
                    let pid: Option<u32> = held.trim().parse().ok();
                    if let Some(pid) = pid.filter(|p| *p == me || pid_alive(*p)) {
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
        // A concurrent fork can keep a copy of the descriptor until exec.
        // Release explicitly so the next run can start immediately.
        let _ = self.guard.unlock();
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
    /// The user's words of the run that stopped for a choice, and the rung it stopped on.
    #[serde(default)]
    pub request: String,
    #[serde(default)]
    pub rung: usize,
    /// Set while the run waits for the user: what failed and the options to pick from.
    #[serde(default)]
    pub needs_you: Option<Recommendation>,
    /// Existing tests this run changed and the review judged to follow from the request: the run
    /// ended done with them in the diff, and every front end lists them first.
    #[serde(default)]
    pub tests_changed: Vec<String>,
}

/// What a run that failed its check twice shows the user, and keeps in the run-state file so a
/// script or a remote client can pick without a terminal.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Recommendation {
    /// The sentence that says what happened.
    pub why: String,
    pub cmd: String,
    /// The last lines of the check's output.
    pub tail: String,
    /// The agent's own note from its final `SIGNAL:` line.
    pub tried: String,
    /// Plain-word size the run stopped on (small, medium, large).
    pub size: String,
    pub options: Vec<EscalateOption>,
    /// The id of the option Enter takes.
    pub default: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EscalateOption {
    /// `add-fact`, `size-up`, `split` or `stop`.
    pub id: String,
    pub title: String,
    pub reason: String,
    pub cost: String,
    /// Whether the option needs a line of text from the user.
    pub needs_text: bool,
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

/// What a run is doing now, for the Board: `build` while the agent works, `check` while the
/// check runs. Written by the run itself (a fact of its state machine), gone when it ends.
fn step_path(ws: &Workspace) -> PathBuf {
    ws.runs_dir().join("run-step")
}

pub fn set_step(ws: &Workspace, step: &str) {
    let p = step_path(ws);
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(p, step);
}

pub fn step(ws: &Workspace) -> Option<String> {
    let s = std::fs::read_to_string(step_path(ws)).ok()?;
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

pub fn clear_step(ws: &Workspace) {
    let _ = std::fs::remove_file(step_path(ws));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_process_is_alive_and_an_ended_one_is_not() {
        assert!(probe_pid(std::process::id()).unwrap());
        let mut child = if cfg!(windows) {
            std::process::Command::new("cmd")
                .args(["/C", "exit"])
                .spawn()
        } else {
            std::process::Command::new("true").spawn()
        }
        .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        // The child's handle is closed with it: its id now names no process.
        drop(child);
        assert!(!probe_pid(pid).unwrap());
        assert!(!probe_pid(4_294_967_290).unwrap());
    }
}
