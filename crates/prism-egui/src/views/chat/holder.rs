//! One local viewer. Dropping its command sender closes the RPC pipe, never the holder.
use super::*;
use anyhow::{Context, Result};
use prism_core::client::{CallError, Client, Msg as Reply};
use prism_core::rpc::ErrorKind;
use serde_json::{json, Value};
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

pub(crate) struct Request(pub &'static str, pub Value);

pub(crate) enum Update {
    Ready(Sender<Request>, String, bool, Vec<Event>),
    Viewers(u32),
    Model(String),
    Refused(Request, anyhow::Error),
    Failure(anyhow::Error),
}

impl App {
    pub(super) fn start_local(&mut self) {
        let chat = self.current_chat_id().unwrap_or_else(|| "new".into());
        self.start_viewer(chat);
    }

    pub(super) fn start_viewer(&mut self, chat: String) {
        let Some(ws) = self.ws() else { return };
        let path = ws.root.clone();
        self.chat.started_once = true;
        self.chat.gen = self.next_chat_gen();
        self.chat.conn = Conn::Starting;
        let model = self.chat.model_override.clone();
        let away = self.chat.out_of_sight.clone();
        let (bus, gen, cli) = (self.bus.clone(), self.chat.gen, self.cfg.cli.clone());
        std::thread::spawn(move || {
            let run = || -> Result<()> {
                let client = Client::local(&cli.context("missing prism CLI")?)?;
                let result = watch(
                    &client,
                    path.to_str().context("invalid path")?,
                    &chat,
                    model.as_deref(),
                    &bus,
                    gen,
                    &away,
                );
                client.close();
                result
            };
            if let Err(e) = run() {
                bus.send(Msg::Holder(gen, Update::Failure(e)));
            }
            bus.send(Msg::ChatEnded(gen));
        });
    }

    pub(crate) fn on_holder(&mut self, gen: u64, update: Update) {
        if gen != self.chat.gen {
            return;
        }
        match update {
            Update::Ready(tx, id, busy, history) => {
                self.chat.missing = None;
                self.chat.remote_key = Some(id.clone());
                // Replay as one UI update so a partial history cannot be acted on.
                self.chat.items.clear();
                self.chat.acts = Default::default();
                self.chat.running = false;
                // The last answer the log has, when the log says the turn is over.
                let finished = history.iter().rev().find_map(|e| match e {
                    Event::Text { text } => Some(Some(text.trim().to_string())),
                    Event::User { .. } => Some(None),
                    _ => None,
                });
                let ended = history
                    .iter()
                    .rev()
                    .find_map(|e| match e {
                        Event::Done(_) | Event::Interrupted { .. } => Some(true),
                        Event::User { .. } => Some(false),
                        _ => None,
                    })
                    .unwrap_or(false);
                for event in history {
                    self.on_chat_event(gen, event);
                }
                if self.chat.topics.is_none() {
                    self.remember_chat(&format!("live:{id}"));
                }
                self.chat.conn = Conn::Local(tx);
                self.chat.busy = busy;
                if !busy && self.chat.restore_blocks {
                    self.read_blocks();
                    // A turn's end reaches the log before its answer is saved to the chat. If
                    // the saved chat is behind, it is read again when the holder says it saved.
                    self.chat.blocks_behind = ended
                        && finished.flatten().is_some_and(|answer| {
                            !answer.is_empty()
                                && !self.chat.items.iter().any(|i| {
                                    matches!(i, Item::Assistant { text, .. } if text.contains(&answer))
                                })
                        });
                }
                if let Some(note) = self.chat.branch_notice.take() {
                    self.chat.notice(note, false);
                }
                self.chat.restore_blocks = false;
                for request in std::mem::take(&mut self.chat.waiting) {
                    self.request(request);
                }
            }
            Update::Viewers(n) => self.chat.viewers = n,
            Update::Model(model) => {
                if !self.chat.waiting.iter().any(|q| q.0 == "session.model") {
                    self.chat.model_override = (!model.is_empty()).then_some(model);
                }
            }
            Update::Refused(request, why) => {
                self.chat.waiting.push(request);
                self.on_holder(gen, Update::Failure(why));
            }
            Update::Failure(why) => {
                self.log(format!("{why:#}"));
                self.chat.failed = true;
                // These messages never reached the RPC client. Leave them editable,
                // ahead of anything typed since, without resubmitting on reconnect.
                for request in std::mem::take(&mut self.chat.waiting).into_iter().rev() {
                    if request.0 == "session.send" {
                        if let Some(paths) = request.1["files"].as_array() {
                            for path in paths.iter().rev().filter_map(Value::as_str) {
                                let size = self
                                    .ws()
                                    .and_then(|ws| ws.root.join(path).metadata().ok())
                                    .map_or(0, |m| m.len());
                                let file =
                                    files::Draft::restored(path.into(), size, self.ws().cloned());
                                self.chat.files.insert(0, file);
                            }
                        }
                        if let Some(text) = request.1["text"].as_str() {
                            if !self.chat.input.is_empty() {
                                self.chat.input.insert_str(0, "\n\n");
                            }
                            self.chat.input.insert_str(0, &visible_prompt(text));
                        }
                    }
                }
                self.chat.busy = false;
                self.chat.missing = match why.downcast_ref::<CallError>() {
                    Some(CallError::Rpc(e)) => e.kind.missing_harness(),
                    _ => None,
                };
                if self.chat.missing.is_some() {
                    self.setup.dirty = true;
                } else {
                    let text = prism_core::templates::message(self.ws(), "session_retry", &[]);
                    self.chat.notice(text, true);
                }
            }
        }
    }

    pub(super) fn request(&mut self, request: Request) {
        if request.0 == "session.send"
            && request.1["text"]
                .as_str()
                .is_some_and(|s| !s.starts_with('/'))
        {
            self.chat.working();
        }
        match &self.chat.conn {
            Conn::Local(tx) => {
                if let Err(error) = tx.send(request) {
                    self.chat.waiting.push(error.0);
                    self.on_holder(
                        self.chat.gen,
                        Update::Failure(anyhow::anyhow!("chat pipe closed")),
                    );
                }
            }
            Conn::Starting => self.chat.waiting.push(request),
            Conn::None | Conn::Failed => {
                self.chat.waiting.push(request);
                self.start_local();
            }
            Conn::Ready(_) => unreachable!("remote control"),
        }
    }

    pub(super) fn control(&mut self, params: Value) {
        self.request(Request("session.control", params));
    }

    /// The chat's effort for a session on another computer, from its next message on. Without a
    /// session yet it goes when one is attached.
    pub(crate) fn send_remote_effort(&mut self) {
        let level = self.chat.effort_override.clone().unwrap_or_default();
        if let Conn::Ready(c) = &self.chat.conn {
            c.set_effort(&level);
        }
    }

    pub(crate) fn choose_chat_model(&mut self) {
        if self.is_remote() {
            // Only the effort travels: the host's chat keeps the model it runs.
            self.send_remote_effort();
            return;
        }
        self.chat.missing = None;
        let model = self.chat.model_override.as_deref().unwrap_or("auto");
        self.request(Request(
            "session.model",
            json!({"model":model,"effort":self.chat.effort_override}),
        ));
    }

    pub(crate) fn local_line(&mut self, text: &str) {
        self.local_files(text, vec![]);
    }

    pub(super) fn local_files(&mut self, text: &str, files: Vec<files::Draft>) {
        let mut params = json!({"text":text, "cid":prism_core::remote::new_cid()});
        if !files.is_empty() {
            params["files"] = json!(files
                .into_iter()
                .filter_map(files::Draft::into_path)
                .collect::<Vec<_>>());
        }
        if !text.starts_with('/') && !self.chat.refs.is_empty() {
            params["refs"] = json!(std::mem::take(&mut self.chat.refs)
                .into_iter()
                .map(|r| r.0)
                .collect::<Vec<_>>());
        }
        if let Some(model) = &self.chat.model_override {
            params["model"] = json!(model);
        }
        if let Some(effort) = &self.chat.effort_override {
            params["effort"] = json!(effort);
        }
        self.request(Request("session.send", params));
    }
}

fn watch(
    client: &Client,
    path: &str,
    chat: &str,
    model: Option<&str>,
    bus: &Bus,
    gen: u64,
    away: &AtomicBool,
) -> Result<()> {
    // A chat out of sight takes its news without a frame for each piece.
    let send = |m: Msg| {
        if away.load(Ordering::Relaxed) {
            bus.send_quiet(m)
        } else {
            bus.send(m)
        }
    };
    // As in chats.list, a live conversation without a saved index attaches by session id.
    let result;
    let id = if let Some(id) = chat.strip_prefix("live:") {
        id
    } else {
        result = client.call(
            "session.start",
            json!({"path":path,"chat":chat,"routed":true,"model":model}),
        )?;
        result["id"].as_str().context("missing session id")?
    };
    let stream = client
        .start(
            "session.attach",
            json!({"path":path,"id":id,"from_seq":0,"sync":true}),
        )
        .context("attach failed")?;
    let mut last = 0;
    let mut history = Vec::new();
    let (tx, rx) = mpsc::channel::<Request>();
    let mut tx = Some(tx);
    let update = |u| send(Msg::Holder(gen, u));
    loop {
        match stream.rx.recv_timeout(Duration::from_millis(25)) {
            Ok(Reply::Note { method, params }) => match method.as_str() {
                "session.event" => {
                    let seq = params["seq"].as_u64().context("missing event sequence")?;
                    if seq > last {
                        last = seq;
                        if let Ok(event) = serde_json::from_value(params["event"].clone()) {
                            if tx.is_some() {
                                history.push(event);
                            } else {
                                send(Msg::Chat(gen, event));
                            }
                        }
                    }
                }
                "session.synced" => {
                    if let Some(tx) = tx.take() {
                        update(Update::Ready(
                            tx,
                            id.into(),
                            params["busy"] == true,
                            std::mem::take(&mut history),
                        ));
                    }
                }
                "session.viewers" => update(Update::Viewers(
                    params["viewers"].as_u64().unwrap_or(1) as u32,
                )),
                "session.model" => {
                    if let Some(pin) = params["model"].as_str() {
                        update(Update::Model(pin.into()));
                    }
                }
                _ => {}
            },
            Ok(Reply::Done(Ok(_))) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            _ => anyhow::bail!("session stream lost"),
        }
        match rx.try_recv() {
            Ok(Request(method, mut params)) => {
                params["path"] = json!(path);
                params["id"] = json!(id);
                // Keep the same CID and FIFO position across transient lock contention.
                let mut result = client.call(method, params.clone());
                if matches!(&result,Err(CallError::Rpc(e)) if e.kind==ErrorKind::SessionRetry) {
                    let text = prism_core::templates::message(None, "session_pending", &[]);
                    send(Msg::Chat(gen, Event::Note { text }));
                    std::thread::sleep(Duration::from_millis(200));
                    result = client.call(method, params.clone());
                }
                if let Err(e) = result {
                    update(Update::Refused(Request(method, params), e.into()));
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
}
