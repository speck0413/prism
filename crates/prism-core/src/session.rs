//! Live chat sessions: send text at any time, including mid-turn, and read normalized events.
//!
//! Backends with `live_input` run one long-lived process (see `claude/live.rs`). For the others
//! [`queued_session`] provides a fallback: messages sent while a turn runs are queued and
//! delivered together as the next turn.

use crate::backend::{Backend, SessionRequest, TurnRequest};
use crate::stream::Event;
use anyhow::{anyhow, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;

/// A command for the thread that owns the session.
#[derive(Debug)]
pub enum Cmd {
    Send(String),
    /// A holder can present a sandbox question and return its answer by id.
    HolderSend(String),
    SandboxAnswer(String, bool),
    /// A choice on a remote holder's question.
    Choose(String, String),
    /// The chat's effort level from its next message on (empty: the model's default), for a
    /// session whose holder runs on another machine.
    Effort(String),
    /// The chat's model (`auto`, a family or a model of the host's own) and effort from its
    /// next message on, for a session whose holder runs on another machine.
    Model(String, Option<String>),
    /// A message with routing options for a session that routes on another machine; sessions
    /// that run here treat it as a plain `Send`.
    SendRouted(String, crate::modes::SendOpts),
    Interrupt,
    Close,
}

/// Whether a sent message started work or joined a running turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Started,
    Queued,
}

/// The cloneable, thread-safe half of a session: what a stdin reader or key handler holds.
#[derive(Clone)]
pub struct SessionControl {
    tx: Sender<Cmd>,
    busy: Arc<AtomicBool>,
}

impl SessionControl {
    /// Hand `text` to the session. Never blocks; fine to call mid-turn.
    pub fn send(&self, text: &str) -> Result<Delivery> {
        self.submit(Cmd::Send(text.into()))
    }

    pub fn send_for_holder(&self, text: &str) -> Result<Delivery> {
        self.submit(Cmd::HolderSend(text.into()))
    }

    pub fn answer_sandbox(&self, id: &str, run: bool) {
        let _ = self.tx.send(Cmd::SandboxAnswer(id.into(), run));
    }

    pub fn choose(&self, ask: &str, key: &str) -> bool {
        self.tx.send(Cmd::Choose(ask.into(), key.into())).is_ok()
    }

    /// The effort of a chat that runs on another machine, from its next message on.
    pub fn set_effort(&self, level: &str) -> bool {
        self.tx.send(Cmd::Effort(level.into())).is_ok()
    }

    /// The model (and effort) of a chat that runs on another machine, from its next message on.
    pub fn set_model(&self, model: &str, effort: Option<&str>) -> bool {
        self.tx
            .send(Cmd::Model(model.into(), effort.map(String::from)))
            .is_ok()
    }

    /// A message with routing options for a remote session.
    pub fn send_routed(&self, text: &str, opts: crate::modes::SendOpts) -> Result<Delivery> {
        self.submit(Cmd::SendRouted(text.into(), opts))
    }

    fn submit(&self, cmd: Cmd) -> Result<Delivery> {
        let was_busy = self.busy.swap(true, Ordering::SeqCst);
        if self.tx.send(cmd).is_err() {
            self.busy.store(false, Ordering::SeqCst);
            return Err(anyhow!("session is closed"));
        }
        Ok(if was_busy {
            Delivery::Queued
        } else {
            Delivery::Started
        })
    }

    /// Abort the running turn (kill and restart with `--resume` where supported).
    pub fn interrupt(&self) {
        let _ = self.tx.send(Cmd::Interrupt);
    }

    /// Finish outstanding work, then end the session; the events channel then closes.
    pub fn close(&self) {
        let _ = self.tx.send(Cmd::Close);
    }

    /// True between a send and the result that answers it.
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }
}

/// A live session: control plus the event stream.
pub struct SessionHandle {
    control: SessionControl,
    events: Receiver<Event>,
}

/// The backend's side of a session.
pub struct SessionWiring {
    pub cmds: Receiver<Cmd>,
    pub events: Sender<Event>,
    pub busy: Arc<AtomicBool>,
}

/// Create a handle and the wiring a backend's session thread uses.
pub fn new_session() -> (SessionHandle, SessionWiring) {
    let (cmd_tx, cmds) = mpsc::channel();
    let (events_tx, events) = mpsc::channel();
    let busy = Arc::new(AtomicBool::new(false));
    (
        SessionHandle {
            control: SessionControl {
                tx: cmd_tx,
                busy: busy.clone(),
            },
            events,
        },
        SessionWiring {
            cmds,
            events: events_tx,
            busy,
        },
    )
}

impl SessionHandle {
    pub fn send(&self, text: &str) -> Result<Delivery> {
        self.control.send(text)
    }

    pub fn events(&self) -> &Receiver<Event> {
        &self.events
    }

    pub fn interrupt(&self) {
        self.control.interrupt();
    }

    pub fn close(&self) {
        self.control.close();
    }

    pub fn control(&self) -> SessionControl {
        self.control.clone()
    }

    /// Split into the control (for a reader thread) and the events (for a printer thread).
    pub fn into_parts(self) -> (SessionControl, Receiver<Event>) {
        (self.control, self.events)
    }
}

/// Start a session on `backend`: live when it supports live input, queued turns otherwise.
pub fn start(backend: &Arc<dyn Backend>, req: &SessionRequest) -> Result<SessionHandle> {
    if backend.capabilities().live_input {
        backend.start_session(req)
    } else {
        Ok(queued_session(backend.clone(), req))
    }
}

enum Msg {
    Cmd(Cmd),
    Event(Event),
    TurnEnded,
}

/// Fallback for backends without live input: one turn per delivery, queued input joined into the
/// next turn, `resume` set to the last session id when the backend supports it. `interrupt` drops
/// queued input and stops the current process when available.
pub fn queued_session(backend: Arc<dyn Backend>, req: &SessionRequest) -> SessionHandle {
    let (handle, wiring) = new_session();
    let spec = req.spec.clone();
    thread::spawn(move || {
        let (mtx, mrx) = mpsc::channel();
        let cmd_mtx = mtx.clone();
        thread::spawn(move || {
            // A dropped handle counts as close.
            while let Ok(c) = wiring.cmds.recv() {
                if cmd_mtx.send(Msg::Cmd(c)).is_err() {
                    return;
                }
            }
            let _ = cmd_mtx.send(Msg::Cmd(Cmd::Close));
        });
        let can_resume = backend.capabilities().resume;
        let mut session_id = spec.resume.clone();
        let mut first = true;
        let mut queue: Vec<String> = Vec::new();
        let (mut running, mut closing) = (false, false);
        let mut child = None;
        let mut interrupted = false;
        loop {
            if !running && !queue.is_empty() {
                let mut call = spec.clone();
                call.resume = if can_resume { session_id.clone() } else { None };
                // Only a new session is given the context: one it continues already holds it,
                // unless it changed since.
                let changed = first && call.meta.context_changed;
                if (call.resume.is_none() || changed) && !call.meta.first_input.is_empty() {
                    queue.insert(0, call.meta.first_input.clone());
                }
                // The mode's note follows the first message of this session handle (a mode
                // change starts another), as the device's facts do.
                if (first || call.resume.is_none()) && !call.meta.mode_note.is_empty() {
                    queue.push(call.meta.mode_note.clone());
                }
                first = false;
                let turn = TurnRequest {
                    spec: call,
                    prompt: queue.join("\n\n"),
                };
                queue.clear();
                match backend.start_turn(&turn) {
                    Ok(t) => {
                        running = true;
                        child = t.child;
                        let tx = mtx.clone();
                        thread::spawn(move || {
                            for e in t.events {
                                if tx.send(Msg::Event(e)).is_err() {
                                    return;
                                }
                            }
                            let _ = tx.send(Msg::TurnEnded);
                        });
                    }
                    Err(e) => {
                        let _ = wiring.events.send(crate::sandbox::failure_event(&e));
                        wiring.busy.store(false, Ordering::SeqCst);
                    }
                }
            }
            if !running && closing && queue.is_empty() {
                return;
            }
            match mrx.recv() {
                Ok(Msg::Cmd(
                    Cmd::SandboxAnswer(..) | Cmd::Choose(..) | Cmd::Effort(..) | Cmd::Model(..),
                )) => {}
                Ok(Msg::Cmd(Cmd::Send(t) | Cmd::HolderSend(t) | Cmd::SendRouted(t, _))) => {
                    queue.push(t)
                }
                Ok(Msg::Cmd(Cmd::Interrupt)) => {
                    queue.clear();
                    if let Some(c) = &child {
                        if let Ok(mut c) = c.lock() {
                            if matches!(c.try_wait(), Ok(None)) {
                                interrupted = true;
                                let _ = c.kill();
                                crate::engine::kill_group(c.id());
                            }
                        }
                    } else if running {
                        let text = crate::templates::message(Some(&spec.ws), "interrupt_wait", &[]);
                        let _ = wiring.events.send(Event::Note { text });
                    }
                }
                Ok(Msg::Cmd(Cmd::Close)) => closing = true,
                Ok(Msg::Event(e)) => {
                    if interrupted {
                        continue;
                    }
                    match &e {
                        Event::Init { session_id: id, .. } => session_id = Some(id.clone()),
                        Event::Done(d) => session_id = Some(d.session_id.clone()),
                        Event::GuardTripped { .. } => queue.clear(),
                        _ => {}
                    }
                    let _ = wiring.events.send(e);
                }
                Ok(Msg::TurnEnded) => {
                    child = None;
                    if interrupted {
                        interrupted = false;
                        wiring.busy.store(!queue.is_empty(), Ordering::SeqCst);
                        let _ = wiring.events.send(Event::Interrupted {
                            text: crate::templates::message(Some(&spec.ws), "interrupt_done", &[]),
                        });
                    }
                    running = false;
                    if queue.is_empty() {
                        wiring.busy.store(false, Ordering::SeqCst);
                    }
                }
                Err(_) => return,
            }
        }
    });
    handle
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{CallSpec, Capabilities, TurnHandle};
    use crate::engine::Meta;
    use crate::stream::Done;
    use crate::workspace::Workspace;
    use std::sync::Mutex;

    /// A backend without live input whose turns finish only when the test releases them.
    struct Mock {
        prompts: Mutex<Vec<(String, Option<String>)>>,
        gates: Mutex<Vec<Receiver<()>>>,
        resume: bool,
    }

    impl Backend for Mock {
        fn name(&self) -> &str {
            "mock"
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                resume: self.resume,
                ..Capabilities::default()
            }
        }
        fn start_turn(&self, req: &TurnRequest) -> Result<TurnHandle> {
            let n = {
                let mut p = self.prompts.lock().unwrap();
                p.push((req.prompt.clone(), req.spec.resume.clone()));
                p.len()
            };
            let gate = self.gates.lock().unwrap().remove(0);
            let (tx, rx) = mpsc::channel();
            let text = req.prompt.clone();
            thread::spawn(move || {
                let _ = gate.recv();
                let _ = tx.send(Event::Text { text });
                let _ = tx.send(Event::Done(Done {
                    session_id: format!("s{n}"),
                    ..Done::default()
                }));
            });
            Ok(TurnHandle {
                child: None,
                events: rx,
            })
        }
    }

    fn request() -> SessionRequest {
        SessionRequest {
            spec: CallSpec {
                ws: Workspace::at("/w"),
                backend: "mock".into(),
                model: "m".into(),
                family: None,
                system_prompt: String::new(),
                tools: vec![],
                allow: vec![],
                deny: vec![],
                permission_mode: "p".into(),
                mcp_config: None,
                enabled_mcp: vec![],
                agents: vec![],
                resume: None,
                resume_at: None,
                fork_session: false,
                session_id: None,
                meta: Meta::default(),
                ext: crate::ext::Extensions::none(),
                hook_exe: None,
                repin_exe: None,
                claude: Default::default(),
                sandbox: None,
                compaction: Default::default(),
                compaction_over: None,
                guard: Default::default(),
                hide: vec![],
                effort: String::new(),
            },
        }
    }

    fn run(resume: bool) -> (Vec<(String, Option<String>)>, Vec<Delivery>) {
        run_with(resume, request())
    }

    fn run_with(
        resume: bool,
        req: SessionRequest,
    ) -> (Vec<(String, Option<String>)>, Vec<Delivery>) {
        let (g1_tx, g1) = mpsc::channel();
        let (g2_tx, g2) = mpsc::channel();
        let mock = Arc::new(Mock {
            prompts: Mutex::new(vec![]),
            gates: Mutex::new(vec![g1, g2]),
            resume,
        });
        let backend: Arc<dyn Backend> = mock.clone();
        let h = start(&backend, &req).unwrap();
        let mut deliveries = vec![h.send("a").unwrap()];
        // Wait until turn 1 has started, then queue two more while it runs.
        while mock.prompts.lock().unwrap().is_empty() {
            thread::yield_now();
        }
        deliveries.push(h.send("b").unwrap());
        deliveries.push(h.send("c").unwrap());
        // Let the command forwarder hand both lines to the session thread before turn 1 ends.
        thread::sleep(std::time::Duration::from_millis(100));
        g1_tx.send(()).unwrap();
        while mock.prompts.lock().unwrap().len() < 2 {
            thread::yield_now();
        }
        g2_tx.send(()).unwrap();
        h.close();
        let dones = h
            .events()
            .iter()
            .filter(|e| matches!(e, Event::Done(_)))
            .count();
        assert_eq!(dones, 2);
        let prompts = mock.prompts.lock().unwrap().clone();
        (prompts, deliveries)
    }

    #[test]
    fn mid_turn_messages_are_joined_into_the_next_turn() {
        let (prompts, deliveries) = run(true);
        assert_eq!(
            deliveries,
            [Delivery::Started, Delivery::Queued, Delivery::Queued]
        );
        assert_eq!(prompts[0], ("a".to_string(), None));
        assert_eq!(prompts[1], ("b\n\nc".to_string(), Some("s1".to_string())));
    }

    #[test]
    fn no_resume_when_the_backend_cannot() {
        let (prompts, _) = run(false);
        assert_eq!(prompts[1].1, None);
    }

    #[test]
    fn the_context_goes_only_with_a_new_sessions_first_message() {
        let mut req = request();
        req.spec.meta.first_input = "CTX".into();
        let (prompts, _) = run_with(true, req.clone());
        assert_eq!(prompts[0].0, "CTX\n\na");
        assert_eq!(prompts[1].0, "b\n\nc");
        // A session that continues one already has the context: a restart sends no second copy.
        req.spec.resume = Some("old".into());
        let (prompts, _) = run_with(true, req.clone());
        assert_eq!(prompts[0], ("a".to_string(), Some("old".to_string())));
        // Unless the context changed since (a rule kept, memory reloaded): then its first
        // message carries the new one, and only that message.
        let mut changed = req.clone();
        changed.spec.meta.context_changed = true;
        let (prompts, _) = run_with(true, changed);
        assert_eq!(
            prompts[0],
            ("CTX\n\na".to_string(), Some("old".to_string()))
        );
        assert_eq!(prompts[1].0, "b\n\nc");
        // A backend that cannot continue a session starts a new one every turn.
        let (prompts, _) = run_with(false, req);
        assert_eq!(prompts[1].0, "CTX\n\nb\n\nc");
    }
}
