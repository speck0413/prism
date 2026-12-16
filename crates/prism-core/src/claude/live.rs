//! A long-lived `claude -p --input-format stream-json` process: further user messages written to
//! its stdin are taken at the next step boundary and answered in the same turn.

use super::ClaudeCli;
use crate::backend::SessionRequest;
use crate::engine::{self, Live, Proc};
use crate::sandbox::grants;
use crate::session::{new_session, Cmd, SessionHandle};
use crate::stream::Event;
use anyhow::Result;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;

/// How long a stop waits for the process to answer its interrupt request before killing it.
const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

pub(super) fn start(cli: &ClaudeCli, req: &SessionRequest) -> Result<SessionHandle> {
    let (handle, wiring) = new_session();
    let mut req = req.clone();
    // A session that continues (or forks) another already holds the context in its history,
    // unless it changed since.
    if req.spec.resume.is_some() && !req.spec.meta.context_changed {
        req.spec.meta.first_input.clear();
    }
    let resume = req.spec.resume.clone();
    let mut session = Session {
        cli: ClaudeCli {
            name: cli.name.clone(),
            binary: cli.binary.clone(),
            endpoint: cli.endpoint.clone(),
            sandbox: cli.sandbox.clone(),
            profile: cli.profile.clone(),
        },
        req,
        events: wiring.events,
        busy: wiring.busy,
        session_id: Arc::new(Mutex::new(resume)),
        results: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        proc: None,
        one_turn: false,
        grants: None,
        blocked: None,
    };
    // A sandbox that cannot start is not an error of starting the chat: it is the card that asks
    // "Run without it this once" (the next message starts the process again).
    if let Err(e) = session.start_idle() {
        if e.downcast_ref::<crate::sandbox::Unavailable>().is_none() {
            return Err(e);
        }
        session.fail_with(&e);
    }
    thread::spawn(move || {
        // A second message must wait for a one-turn process to finish. Keep
        // accepting interrupts while it runs, even with messages waiting.
        let mut pending = std::collections::VecDeque::<(String, bool)>::new();
        let mut closing = false;
        loop {
            if !pending.is_empty() && !session.finishing() {
                let (text, card) = pending.pop_front().unwrap();
                session.dismiss();
                session.send(&text, card);
                continue;
            }
            if closing {
                if pending.is_empty() {
                    break;
                }
                session.close();
                continue;
            }
            let cmd = if pending.is_empty() {
                wiring.cmds.recv().unwrap_or(Cmd::Close)
            } else {
                match wiring
                    .cmds
                    .recv_timeout(std::time::Duration::from_millis(20))
                {
                    Ok(cmd) => cmd,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(_) => Cmd::Close,
                }
            };
            match cmd {
                Cmd::Send(text) | Cmd::SendRouted(text, _) => pending.push_back((text, false)),
                Cmd::HolderSend(text) => pending.push_back((text, true)),
                Cmd::SandboxAnswer(id, run) => session.answer(&id, run),
                Cmd::Choose(..) | Cmd::Effort(..) | Cmd::Model(..) => {}
                Cmd::Interrupt => {
                    session.dismiss();
                    pending.clear();
                    session.interrupt();
                }
                Cmd::Close => closing = true,
            }
        }
        session.close();
    });
    Ok(handle)
}

struct Session {
    cli: ClaudeCli,
    req: SessionRequest,
    events: Sender<Event>,
    busy: Arc<std::sync::atomic::AtomicBool>,
    session_id: Arc<Mutex<Option<String>>>,
    /// Results the process reported (see [`Live::results`]).
    results: Arc<std::sync::atomic::AtomicU64>,
    proc: Option<(Proc, Arc<AtomicBool>)>,
    one_turn: bool,
    grants: Option<Vec<grants::Grant>>,
    blocked: Option<(String, String)>,
}

impl Session {
    // Preserve early startup errors, but never spend a one-use permission
    // opening an idle chat or restarting after an interrupt.
    fn start_idle(&mut self) -> Result<()> {
        let ws = &self.req.spec.ws;
        if self.cli.sandbox.as_ref().is_some_and(|c| c.enabled)
            && (cfg!(windows) || std::env::var_os(crate::sandbox::FORCE_UNAVAILABLE_ENV).is_some())
            && (crate::sandbox::bare_once_pending(ws)
                || grants::next(ws)
                    .iter()
                    .any(|g| g.scope == grants::Scope::Turn))
        {
            return Ok(());
        }
        self.spawn()
    }

    /// Start a process, resuming the session seen so far.
    fn spawn(&mut self) -> Result<()> {
        let mut spec = self.req.spec.clone();
        spec.resume = self.session_id.lock().ok().and_then(|s| s.clone());
        let spec = super::with_session_id(&spec);
        let killed = Arc::new(AtomicBool::new(false));
        if let Some(cfg) = self.cli.sandbox.as_mut().filter(|c| {
            c.enabled
                && (cfg!(windows)
                    || std::env::var_os(crate::sandbox::FORCE_UNAVAILABLE_ENV).is_some())
        }) {
            let current = grants::next(&spec.ws);
            cfg.folders = current
                .iter()
                .filter(|g| g.scope == grants::Scope::Workspace)
                .map(|g| g.path.display().to_string())
                .collect();
            self.grants = Some(current);
        }
        let (process, one_turn) =
            self.cli
                .process_with_lifetime(&spec, self.cli.argv(&spec, true), true)?;
        let live = Live {
            one_turn,
            busy: self.busy.clone(),
            killed: killed.clone(),
            session_id: self.session_id.clone(),
            results: self.results.clone(),
        };
        self.one_turn = one_turn;
        let proc = engine::spawn_live(process, self.events.clone(), live)?;
        self.proc = Some((proc, killed));
        // A fork (or a resume at an earlier message) happens once: a restart after it resumes
        // the new session as it is.
        if self.req.spec.fork_session || self.req.spec.resume_at.is_some() {
            self.req.spec.fork_session = false;
            self.req.spec.resume_at = None;
            if let (Some(new), Ok(mut id)) = (spec.session_id.clone(), self.session_id.lock()) {
                *id = Some(new);
            }
        }
        Ok(())
    }

    fn fail(&self, message: String) {
        self.busy.store(false, Ordering::SeqCst);
        let _ = self.events.send(Event::Error { message });
    }

    /// [`Self::fail`] for an error that may be the sandbox's.
    fn fail_with(&self, e: &anyhow::Error) {
        self.busy.store(false, Ordering::SeqCst);
        let _ = self.events.send(crate::sandbox::failure_event(e));
    }

    fn finishing(&mut self) -> bool {
        let Some((proc, killed)) = &mut self.proc else {
            return false;
        };
        // A running process cannot change its writable folders. Close its input
        // and let any work already sent finish before resuming with new rules.
        if proc.stdin.is_some()
            && self
                .grants
                .as_ref()
                .is_some_and(|old| *old != grants::next(&self.req.spec.ws))
        {
            killed.store(true, Ordering::SeqCst);
            drop(proc.stdin.take());
        }
        proc.stdin.is_none() && !proc.reader.is_finished()
    }

    fn write(&mut self, line: &str) -> bool {
        let Some((proc, _)) = &mut self.proc else {
            return false;
        };
        let Some(stdin) = &mut proc.stdin else {
            return false;
        };
        let sent = writeln!(stdin, "{line}")
            .and_then(|()| stdin.flush())
            .is_ok();
        if sent && self.one_turn {
            drop(proc.stdin.take());
        }
        sent
    }

    fn dismiss(&mut self) {
        if let Some((id, _)) = self.blocked.take() {
            let _ = self.events.send(Event::Answered {
                id,
                key: "cancel".into(),
            });
        }
    }

    fn answer(&mut self, id: &str, run: bool) {
        if self.blocked.as_ref().is_none_or(|(active, _)| active != id) {
            return;
        }
        if !run {
            return self.dismiss();
        }
        let (id, text) = self.blocked.take().unwrap();
        self.busy.store(true, Ordering::SeqCst);
        let _ = self.events.send(Event::Answered {
            id,
            key: "bare-once".into(),
        });
        crate::sandbox::retry_once(|| self.send(&text, true));
    }

    fn send(&mut self, text: &str, card: bool) {
        let body = crate::attachments::for_backend(&self.req.spec.ws, text, true);
        let meta = &self.req.spec.meta;
        // The mode's note follows the message, as the device's facts do.
        let input = [
            meta.first_input.as_str(),
            body.as_str(),
            meta.mode_note.as_str(),
        ]
        .iter()
        .filter(|p| !p.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("\n\n");
        let line = serde_json::json!({
            "type": "user",
            "message": {"role": "user", "content": input},
        })
        .to_string();
        if self.write(&line) {
            self.req.spec.meta.first_input.clear();
            self.req.spec.meta.mode_note.clear();
            return;
        }
        // The process died: start another, resuming the session, and try once more.
        self.stop();
        self.busy.store(true, Ordering::SeqCst);
        if let Err(e) = self.spawn() {
            if card {
                if let Some(why) = e.downcast_ref::<crate::sandbox::Unavailable>() {
                    self.busy.store(false, Ordering::SeqCst);
                    let id = format!("sandbox-{}", crate::remote::new_cid());
                    self.blocked = Some((id.clone(), text.into()));
                    let choice = |key: &str, label: &str, on| crate::stream::TopicChoice {
                        key: key.into(),
                        label: crate::templates::message(Some(&self.req.spec.ws), label, &[]),
                        on,
                    };
                    let _ = self.events.send(Event::Ask {
                        id,
                        text: why.to_string(),
                        option: None,
                        choices: vec![
                            choice("bare-once", "sandbox_retry_once", false),
                            choice("cancel", "sandbox_cancel", true),
                        ],
                    });
                    return;
                }
            }
            return self.fail_with(&e);
        }
        if !self.write(&line) {
            self.fail("could not write to the claude process".into());
        } else {
            self.req.spec.meta.first_input.clear();
            self.req.spec.meta.mode_note.clear();
        }
    }

    fn interrupt(&mut self) {
        // No Done on an interrupted turn. Its reader has drained, so it
        // cannot charge another step against the next message.
        self.req.spec.meta.limits.finish_turn();
        if self.stop_turn() {
            return;
        }
        self.stop();
        self.busy.store(false, Ordering::SeqCst);
        let _ = self.events.send(Event::Interrupted {
            text: crate::templates::message(Some(&self.req.spec.ws), "interrupt_done", &[]),
        });
        if let Err(e) = self.start_idle() {
            self.fail_with(&e);
        }
    }

    /// Ask the process to stop the turn (stream-json's interrupt request) rather than kill it:
    /// it ends the turn with a result that keeps the answer so far and the turn's own cost,
    /// then the stop, and keeps running. False when it cannot be asked or does not answer in
    /// time.
    fn stop_turn(&mut self) -> bool {
        if self.one_turn || !self.busy.load(Ordering::SeqCst) {
            return false;
        }
        let line = serde_json::json!({
            "type": "control_request",
            "request_id": format!("stop-{}", crate::remote::new_cid()),
            "request": {"subtype": "interrupt"},
        })
        .to_string();
        // Not `busy`: a message sent meanwhile sets it again before the result comes.
        let seen = self.results.load(Ordering::SeqCst);
        if !self.write(&line) {
            return false;
        }
        let until = std::time::Instant::now() + STOP_WAIT;
        while std::time::Instant::now() < until {
            if self.results.load(Ordering::SeqCst) > seen {
                return true;
            }
            if self
                .proc
                .as_ref()
                .is_none_or(|(p, _)| p.reader.is_finished())
            {
                return false;
            }
            thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    }

    /// Kill the process (not an error) and wait for its output to drain.
    fn stop(&mut self) {
        if let Some((proc, killed)) = self.proc.take() {
            killed.store(true, Ordering::SeqCst);
            proc.kill();
        }
    }

    /// Close stdin so claude finishes its work and exits, then wait for the reader.
    fn close(&mut self) {
        if let Some((mut proc, _)) = self.proc.take() {
            drop(proc.stdin.take());
            let _ = proc.reader.join();
        }
    }
}
