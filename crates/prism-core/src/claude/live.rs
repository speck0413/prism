//! A long-lived `claude -p --input-format stream-json` process: further user messages written to
//! its stdin are taken at the next step boundary and answered in the same turn.

use super::ClaudeCli;
use crate::backend::SessionRequest;
use crate::engine::{self, Live, Proc};
use crate::session::{new_session, Cmd, SessionHandle};
use crate::stream::Event;
use anyhow::Result;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;

pub(super) fn start(cli: &ClaudeCli, req: &SessionRequest) -> Result<SessionHandle> {
    let (handle, wiring) = new_session();
    let mut session = Session {
        cli: ClaudeCli {
            name: cli.name.clone(),
            binary: cli.binary.clone(),
            endpoint: cli.endpoint.clone(),
            sandbox: cli.sandbox.clone(),
            profile: cli.profile.clone(),
        },
        req: req.clone(),
        events: wiring.events,
        busy: wiring.busy,
        session_id: Arc::new(Mutex::new(req.spec.resume.clone())),
        proc: None,
    };
    // A sandbox that cannot start is not an error of starting the chat: it is the card that asks
    // "Run without it this once" (the next message starts the process again).
    if let Err(e) = session.spawn() {
        if e.downcast_ref::<crate::sandbox::Unavailable>().is_none() {
            return Err(e);
        }
        session.fail_with(&e);
    }
    thread::spawn(move || {
        // A dropped handle ends the channel, which counts as close.
        while let Ok(cmd) = wiring.cmds.recv() {
            match cmd {
                Cmd::Send(text) | Cmd::SendRouted(text, _) => session.send(&text),
                Cmd::Interrupt => session.interrupt(),
                Cmd::Close => break,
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
    proc: Option<(Proc, Arc<AtomicBool>)>,
}

impl Session {
    /// Start a process, resuming the session seen so far.
    fn spawn(&mut self) -> Result<()> {
        let mut spec = self.req.spec.clone();
        spec.resume = self.session_id.lock().ok().and_then(|s| s.clone());
        let spec = super::with_session_id(&spec);
        let killed = Arc::new(AtomicBool::new(false));
        let live = Live {
            busy: self.busy.clone(),
            killed: killed.clone(),
            session_id: self.session_id.clone(),
        };
        let process = self.cli.process(&spec, self.cli.argv(&spec, true))?;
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

    fn write(&mut self, line: &str) -> bool {
        let Some((proc, _)) = &mut self.proc else {
            return false;
        };
        let Some(stdin) = &mut proc.stdin else {
            return false;
        };
        writeln!(stdin, "{line}")
            .and_then(|()| stdin.flush())
            .is_ok()
    }

    fn send(&mut self, text: &str) {
        let line = serde_json::json!({
            "type": "user",
            "message": {"role": "user", "content": text},
        })
        .to_string();
        if self.write(&line) {
            return;
        }
        // The process died: start another, resuming the session, and try once more.
        self.stop();
        if let Err(e) = self.spawn() {
            return self.fail_with(&e);
        }
        if !self.write(&line) {
            self.fail("could not write to the claude process".into());
        }
    }

    fn interrupt(&mut self) {
        self.stop();
        self.busy.store(false, Ordering::SeqCst);
        if let Err(e) = self.spawn() {
            self.fail_with(&e);
        }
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
