//! What a front end's task menu does: thin wrappers over `flow` and `tasks`, so the TUI and the
//! egui app call the same functions as the CLI.

use crate::ext::Extensions;
use crate::flow;
use crate::tasks::{self, Task, BLOCKED, DONE, TODO};
use crate::thread::{self, Delivery};
use crate::workflow;
use crate::workspace::Workspace;
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Move a task to `to`: `todo`, `blocked`, `done` or a state of its workflow.
pub fn move_to(ws: &Workspace, ext: &Extensions, id: u32, to: &str, note: &str) -> Result<Task> {
    let task = tasks::get(ws, id)?;
    let mut valid = vec![TODO.to_string(), BLOCKED.into(), DONE.into()];
    if let Ok(wf) = workflow::load(ws, &task.workflow, &ext.step_kinds()) {
        valid.extend(wf.states.into_iter().map(|s| s.id));
    }
    if !valid.iter().any(|v| v == to) {
        bail!("unknown state {to:?}; use one of: {}", valid.join(", "));
    }
    flow::move_task(ws, ext, id, to, note)
}

/// Approve a task waiting in a human state.
pub fn approve(ws: &Workspace, ext: &Extensions, id: u32, note: &str) -> Result<Task> {
    flow::approve(ws, ext, id, note)
}

/// Send a task waiting in a human state back (to its `on_fail` state, or blocked).
pub fn reject(ws: &Workspace, ext: &Extensions, id: u32, note: &str) -> Result<Task> {
    flow::reject(ws, ext, id, note)
}

/// Unblock a blocked task: back to the state it was blocked in (todo when that is unknown).
pub fn retry(ws: &Workspace, ext: &Extensions, id: u32, note: &str) -> Result<Task> {
    let task = tasks::get(ws, id)?;
    if task.state != BLOCKED {
        bail!("task {id} is {}, not blocked", task.state);
    }
    // History lines read `- <ts> <from> -> <to>: <note>`; take the `from` of the last move into
    // blocked.
    let before = task.history.iter().rev().find_map(|l| {
        let (left, right) = l.split_once(" -> ")?;
        let to = right.split(':').next()?;
        (to == BLOCKED)
            .then(|| left.rsplit(' ').next().map(String::from))
            .flatten()
    });
    let to = match before {
        Some(s)
            if workflow::load(ws, &task.workflow, &ext.step_kinds())
                .is_ok_and(|w| w.index(&s).is_some()) =>
        {
            s
        }
        _ => TODO.to_string(),
    };
    flow::move_task(ws, ext, id, &to, note)
}

/// Add an owner note to the task's thread and deliver it (see [`thread::note`]).
pub fn note(ws: &Workspace, id: u32, text: &str) -> Result<Delivery> {
    thread::note(ws, id, text)
}

/// The harness binary to start flow runs with: this process when it is `harness`, else the
/// `harness` next to it, else the one on `PATH`.
pub fn harness_exe() -> PathBuf {
    let name = format!("harness{}", std::env::consts::EXE_SUFFIX);
    if let Ok(me) = std::env::current_exe() {
        if me.file_stem().is_some_and(|s| s == "harness") {
            return me;
        }
        if let Some(next) = me.parent().map(|d| d.join(&name)).filter(|p| p.is_file()) {
            return next;
        }
    }
    PathBuf::from(name)
}

/// Start `flow run <id>` detached and return at once with the path of its log
/// (`.harness/runs/flow-<id>.log`).
pub fn run_now(ws: &Workspace, exe: &Path, id: u32) -> Result<PathBuf> {
    let task = tasks::get(ws, id)?;
    if task.state == DONE {
        bail!("task {id} is done");
    }
    std::fs::create_dir_all(ws.runs_dir())?;
    let log = ws.runs_dir().join(format!("flow-{id:04}.log"));
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)?;
    let mut cmd = Command::new(exe);
    crate::engine::own_group(&mut cmd);
    let mut child = cmd
        .args(["flow", "run", &id.to_string()])
        .current_dir(&ws.root)
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out)
        .spawn()
        .with_context(|| format!("starting {}", exe.display()))?;
    // Reap it when it ends, so a long-lived front end leaves no zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(log)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> (tempfile::TempDir, Workspace) {
        let d = tempfile::tempdir().unwrap();
        crate::init::init(d.path()).unwrap();
        let ws = Workspace::at(d.path());
        (d, ws)
    }

    #[test]
    fn move_checks_the_state_and_records_the_transition() {
        let (_d, ws) = ws();
        let ext = Extensions::none();
        tasks::add(&ws, "a", "", "tdd").unwrap();
        assert!(move_to(&ws, &ext, 1, "nowhere", "").is_err());
        move_to(&ws, &ext, 1, "green", "by hand").unwrap();
        let t = &thread::read(&ws, 1)[0];
        assert_eq!(t.ref_str("to"), Some("green"));
        assert_eq!(t.text, "by hand");
    }

    #[test]
    fn retry_returns_a_blocked_task_to_the_state_it_was_blocked_in() {
        let (_d, ws) = ws();
        let ext = Extensions::none();
        tasks::add(&ws, "a", "", "tdd").unwrap();
        assert!(retry(&ws, &ext, 1, "").is_err(), "not blocked");
        move_to(&ws, &ext, 1, "green", "").unwrap();
        move_to(&ws, &ext, 1, "blocked", "stuck").unwrap();
        assert_eq!(retry(&ws, &ext, 1, "again").unwrap().state, "green");
        move_to(&ws, &ext, 1, "blocked", "").unwrap();
        move_to(&ws, &ext, 1, "todo", "").unwrap();
        move_to(&ws, &ext, 1, "blocked", "").unwrap();
        assert_eq!(retry(&ws, &ext, 1, "").unwrap().state, "todo");
    }

    #[test]
    fn approve_and_reject_wrap_the_flow() {
        let (_d, ws) = ws();
        let ext = Extensions::none();
        tasks::add(&ws, "a", "", "tdd").unwrap();
        tasks::add(&ws, "b", "", "tdd").unwrap();
        assert!(approve(&ws, &ext, 1, "").is_err());
        move_to(&ws, &ext, 1, "approve", "").unwrap();
        assert_eq!(approve(&ws, &ext, 1, "ok").unwrap().state, "done");
        move_to(&ws, &ext, 2, "approve", "").unwrap();
        assert_eq!(reject(&ws, &ext, 2, "no").unwrap().state, "green");
    }

    #[test]
    fn a_note_goes_to_a_session_bound_to_the_task_else_stays_pending() {
        let (_d, ws) = ws();
        tasks::add(&ws, "a", "", "tdd").unwrap();
        assert_eq!(note(&ws, 1, "first").unwrap(), Delivery::Pending);
        assert_eq!(thread::pending_notes(&ws, 1).len(), 1);

        let (id, paths) = crate::detached::create(&ws).unwrap();
        let mut s = crate::detached::State::new(&id, "m");
        s.status = crate::detached::Status::Working;
        s.task = Some(1);
        paths.write_state(&s).unwrap();
        assert_eq!(
            note(&ws, 1, "second").unwrap(),
            Delivery::Session(id.clone())
        );
        let inbox = std::fs::read_to_string(paths.inbox()).unwrap();
        assert!(inbox.contains("Owner feedback: second"), "{inbox}");
        // Only the first is still waiting for a prompt.
        let pending = thread::pending_notes(&ws, 1);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].text, "first");

        // A stopped session is not working on it any more.
        s.status = crate::detached::Status::Stopped;
        paths.write_state(&s).unwrap();
        assert_eq!(note(&ws, 1, "third").unwrap(), Delivery::Pending);
    }
}
