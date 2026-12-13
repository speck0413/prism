//! Chat: a live session. Messages stream in, tool calls are collapsible cards, a message typed
//! while the agent works says it is queued, Stop asks first.

use crate::app::{App, Bus, Msg, Problem};
use crate::fmt;
use crate::icons::{self, Icon};
use crate::theme::{self, Tokens};
use crate::widgets::*;
use egui::{Align, Layout, Pos2, Rect, RichText, Sense, Ui, Vec2};
use prism_core::modes::{self, Kind, SendOpts};
use prism_core::session::{Delivery, SessionControl};
use prism_core::setup::Setup;
use prism_core::stream::Event;
use prism_core::words;
use prism_core::workspace::Workspace;
use std::collections::HashSet;

mod actions;
mod review;

pub(crate) enum Item {
    User {
        text: String,
        queued: bool,
        when: String,
        /// The topic and its turn number (from 0) this message is, when known: what the
        /// message's actions (Edit, Resend, Branch from here) act on.
        turn: Option<(String, usize)>,
    },
    Assistant {
        text: String,
        when: String,
    },
    /// After an answer: the cost, and the token counts for its tooltip.
    Cost {
        cost: String,
        detail: String,
        /// The model that answered, by name; empty when not known (an older chat reopened).
        model: String,
    },
    Tool {
        id: String,
        name: String,
        input: String,
        result: Option<(bool, String, usize)>,
    },
    Notice {
        text: String,
        error: bool,
    },
    /// A thin centred line where the topic changes (C-03: no "[topic: ...]" boxes).
    Divider(String),
    /// What the model thought: open while it comes, folded when the turn is done.
    Thinking {
        id: String,
        text: String,
        done: bool,
    },
    /// A finished turn's thinking, tool calls and in-between text, as one row; only the last
    /// answer stays open.
    Activity {
        id: String,
        summary: String,
        items: Vec<Item>,
        /// The Code turn's checkpoint while it can be undone.
        checkpoint: Option<String>,
        review: Option<review::Review>,
    },
}

pub(crate) struct Started {
    pub(crate) control: SessionControl,
    remote_key: Option<String>,
    model: String,
    limits: std::collections::BTreeMap<String, u64>,
    /// The whole context window of the model the chat was opened on (its own entry's
    /// `context_window`, else the catalogue's).
    window: u64,
    /// The backend the session runs on.
    backend: String,
    /// The session was to fork an earlier one and could not (another backend): the first
    /// message is pointed at the topic's file instead.
    pointer: bool,
}

#[derive(Default)]
enum Conn {
    #[default]
    None,
    Starting,
    Ready(SessionControl),
    Failed,
}

#[derive(Default)]
pub(crate) enum ChatDialog {
    #[default]
    None,
    Stop,
    Remember(String),
    AddContext(Vec<(String, String)>),
}

#[derive(Default)]
pub struct ChatState {
    items: Vec<Item>,
    input: String,
    gen: u64,
    conn: Conn,
    pending: Vec<(String, SendOpts)>,
    /// The message last handed to the session, to send again when the person chooses "Run
    /// without it this once" on the sandbox card.
    last_sent: Option<(String, SendOpts)>,
    /// Why the sandbox could not start: the red Needs-you card shows it until answered.
    sandbox_card: Option<String>,
    busy: bool,
    pub(crate) model: String,
    limit: Option<u64>,
    limits: std::collections::BTreeMap<String, u64>,
    context_tokens: Option<u64>,
    cost: f64,
    session_id: String,
    forced: Vec<(String, String)>,
    pub(crate) dialog: ChatDialog,
    pub(crate) reload_hint: Option<Vec<String>>,
    hints_seen: HashSet<String>,
    focus_input: bool,
    /// Tool calls shown open (by tool id).
    open_tools: HashSet<String>,
    started_once: bool,
    pub(crate) model_override: Option<String>,
    /// The chat's own effort (the chip); `Some("")` is Claude Code's default. `None`: `[chat] effort`.
    pub(crate) effort_override: Option<String>,
    /// The model and effort chip is open.
    pub(crate) chip_open: bool,
    /// What the last message was treated as (the status words).
    pub(crate) last_route: Option<Kind>,
    /// The kind of call the live session was started for, and the model it was given: a message
    /// that needs another restarts the session (and nothing else does).
    profile: Option<(Kind, Option<String>, Option<String>)>,
    /// Topics of this chat (`[topics]`): the router, the selector and the offer in front of it.
    pub(crate) topics: Option<prism_core::topics::Topics>,
    /// What the agent said and the files it touched in the running turn (for the topic file).
    turn_text: String,
    /// The answer so far while it is written (C-13): shown under the conversation, replaced by
    /// the whole answer when it comes.
    partial: String,
    turn_files: Vec<String>,
    /// The files the turn's edit and write tool calls changed.
    turn_changed: Vec<String>,
    /// When this turn's message was sent (unix seconds) and its tool calls, for the topic file.
    turn_asked: u64,
    turn_tools: Vec<(String, String)>,
    /// The backend's id of the turn's last assistant message (Edit, Resend and Branch resume there).
    turn_msg: String,
    /// What to show for the next message (what was typed, without the access line).
    shown: Option<String>,
    /// When the running turn last showed a sign of life (a send or any event).
    last_event: Option<std::time::Instant>,
    /// When the work that is running now began (the status row counts from here).
    busy_from: Option<std::time::Instant>,
    /// The topic card's own state (which line is chosen, the new name, what to bring).
    card: Option<prism_core::topics::CardForm>,
    /// The chosen line of the command popup.
    slash_sel: usize,
    /// The text the command popup was closed on with Esc; it stays closed until the text changes.
    slash_closed: Option<String>,
    /// The topic the conversation shows now (a divider marks a change).
    shown_topic: Option<String>,
    /// Message selection (the Select toggle, or "Select from here"): checkboxes on the topic's
    /// messages and an action bar.
    pub(crate) select: Option<Selection>,
    /// The model Auto switched the chat to (`None`: the small size).
    pub(crate) auto_model: Option<String>,
    /// A message waiting for Auto's router (its number, so a late answer is dropped).
    routing: Option<(u64, Held)>,
    route_gen: u64,
    /// Auto wants another model for a message: the question, until Switch or Keep.
    switch_card: Option<(prism_core::autoroute::Offer, Held)>,
    /// The chat's mode (Ask, Code, Plan), loaded with its first message.
    pub(crate) mode: modes::ChatMode,
    mode_loaded: bool,
    /// The Code turn running now.
    code_turn: Option<prism_core::checkpoint::CodeTurn>,
    remote_key: Option<String>,
    /// Gate files a Code turn changed: the files and the copy that puts them back, until the
    /// person answers on the card.
    gates: Option<(Vec<String>, prism_core::checkpoint::GateCopy)>,
    /// A Plan-mode message is with the planner.
    planning: bool,
    /// Numbers for the rows this window makes (thinking, activity).
    next_row: u64,
    /// The backend the live session runs on (`claude`, `pi`), for the topic file's records.
    backend: String,
    /// The topic and turn number of the message about to be shown (it was just recorded).
    placed: Option<(String, usize)>,
    /// The message actions (Edit, Resend, Branch, the handoff) and what they wait for.
    pub(crate) acts: actions::Acts,
}

/// A message held back while Auto decides its model.
pub(crate) struct Held {
    prompt: String,
    kind: Kind,
    shown: Option<String>,
    placed: Option<(String, usize)>,
}

/// Picked messages, by position among the topic's messages (from 0).
#[derive(Default)]
pub(crate) struct Selection {
    pub(crate) picked: std::collections::BTreeSet<usize>,
    /// Where the last plain click was (Shift+click selects up to here).
    anchor: Option<usize>,
    /// Delete was pressed once: the bar asks before it deletes.
    confirm_delete: bool,
}

/// A turn with nothing back for this long says so in one plain sentence (B-03: a turn sat in
/// Working for 100 s with nothing shown).
pub(crate) const QUIET_SECS: u64 = 45;

impl ChatState {
    pub fn is_ready(&self) -> bool {
        matches!(self.conn, Conn::Ready(_))
    }

    /// The model part of the status line: only while models are shown.
    pub fn model_text(&self, show_models: bool) -> Option<String> {
        show_models.then(|| format!("Model: {}", self.model_label()))
    }

    /// Since when Claude has been working, while it is.
    pub(crate) fn busy_since(&self) -> Option<std::time::Instant> {
        self.busy_from.filter(|_| self.busy)
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// The chat's model is writing a handoff note.
    pub fn writing_note(&self) -> bool {
        self.acts.writing_note()
    }

    /// `/compact` runs.
    pub fn compacting(&self) -> bool {
        self.acts.compacting
    }

    /// The model the session runs: the one chosen for the chat, else the one Auto switched to.
    fn session_model(&self) -> Option<String> {
        self.model_override
            .clone()
            .or_else(|| self.auto_model.clone())
    }

    /// The kind of call the live session runs now (ask when there is none).
    fn kind(&self) -> Kind {
        self.profile.as_ref().map_or(Kind::Ask, |p| p.0)
    }

    /// How full the context is, in percent, when both numbers are known.
    pub fn context_percent(&self) -> Option<f64> {
        match (self.context_tokens, self.limit) {
            (Some(t), Some(l)) if l > 0 => Some(t as f64 / l as f64 * 100.0),
            _ => None,
        }
    }

    /// The model slot's words: its real family name.
    pub fn model_label(&self) -> String {
        if self.model.is_empty() {
            String::new()
        } else {
            words::model_name(&self.model)
        }
    }

    /// The first thing the person said, as the chat's name.
    pub fn first_message(&self) -> Option<String> {
        self.items.iter().find_map(|i| match i {
            Item::User { text, .. } => Some(text.clone()),
            _ => None,
        })
    }

    fn notice(&mut self, text: impl Into<String>, error: bool) {
        self.items.push(Item::Notice {
            text: text.into(),
            error,
        });
    }

    fn row_id(&mut self, what: &str) -> String {
        self.next_row += 1;
        format!("{what}-{}", self.next_row)
    }

    /// The live thinking gets `piece` (or is replaced by `whole`, which ends it).
    fn thinking(&mut self, piece: &str, whole: Option<String>) {
        if !matches!(self.items.last(), Some(Item::Thinking { done: false, .. })) {
            let id = self.row_id("think");
            self.items.push(Item::Thinking {
                id,
                text: String::new(),
                done: false,
            });
        }
        if let Some(Item::Thinking { text, done, .. }) = self.items.last_mut() {
            match whole {
                Some(w) => {
                    *text = w;
                    *done = true;
                }
                None => text.push_str(piece),
            }
        }
    }

    fn activity_summary(inner: &[Item], edited: Option<usize>) -> String {
        let thought = inner.iter().any(|i| matches!(i, Item::Thinking { .. }));
        let names = inner.iter().filter_map(|i| match i {
            Item::Tool { name, .. } => Some(name.as_str()),
            _ => None,
        });
        words::activity_with_edits(names, thought, edited)
    }

    /// The turn is done: its thinking, tool calls and in-between text fold into one row.
    fn fold_turn(&mut self, checkpoint: Option<String>, edited: Option<usize>) {
        let start = self
            .items
            .iter()
            .rposition(|i| matches!(i, Item::User { .. }))
            .map_or(0, |p| p + 1);
        let tail = self.items.split_off(start);
        if !tail
            .iter()
            .any(|i| matches!(i, Item::Tool { .. } | Item::Thinking { .. }))
        {
            self.items.extend(tail);
            return;
        }
        let answer = tail
            .iter()
            .rposition(|i| matches!(i, Item::Assistant { .. }));
        let (mut inner, mut rest) = (Vec::new(), Vec::new());
        for (n, mut i) in tail.into_iter().enumerate() {
            match &mut i {
                Item::Thinking { done, .. } => {
                    *done = true;
                    inner.push(i);
                }
                Item::Tool { .. } => inner.push(i),
                Item::Assistant { .. } if Some(n) != answer => inner.push(i),
                _ => rest.push(i),
            }
        }
        let summary = Self::activity_summary(&inner, edited);
        let id = self.row_id("turn");
        self.items.push(Item::Activity {
            id,
            summary,
            items: inner,
            review: None,
            checkpoint,
        });
        self.items.extend(rest);
    }

    /// The last turn's row gets its checkpoint (a host says it after the turn is done).
    fn mark_checkpoint(&mut self, id: String, edited: usize) {
        if let Some(Item::Activity {
            checkpoint,
            summary,
            items,
            ..
        }) = self
            .items
            .iter_mut()
            .rev()
            .find(|i| matches!(i, Item::Activity { .. }))
        {
            *summary = Self::activity_summary(items, Some(edited));
            *checkpoint = Some(id);
        }
    }

    /// The row of the turn with checkpoint `id` can't be undone any more.
    fn undone(&mut self, id: &str) {
        for i in &mut self.items {
            if let Item::Activity {
                checkpoint, review, ..
            } = i
            {
                if checkpoint.as_deref() == Some(id) {
                    *checkpoint = None;
                    *review = None;
                }
            }
        }
    }
}

impl App {
    /// Start the live session once, when the chat is first needed.
    pub(crate) fn ensure_chat(&mut self) {
        if self.is_remote() {
            // Join the session already running on the other computer, if there is one: its
            // history and what others say show up without anyone typing first.
            if matches!(self.chat.conn, Conn::None) && !self.chat.started_once {
                self.chat.started_once = true;
                self.start_remote_chat(true);
            }
            return;
        }
        if matches!(self.chat.conn, Conn::None) && !self.chat.started_once && self.ws().is_some() {
            self.chat.started_once = true;
            self.preload_reloadable();
            self.start_chat(None, Kind::Ask);
        }
    }

    /// Attach to the chat session on the other computer (`existing_only`: only one that is
    /// already running; otherwise one is started there).
    fn start_remote_chat(&mut self, existing_only: bool) {
        self.start_remote_chat_as(existing_only, false);
    }

    /// `fresh`: a session of its own, the running ones stopped.
    fn start_remote_chat_as(&mut self, existing_only: bool, fresh: bool) {
        let Some(api) = self.api() else { return };
        self.chat.gen += 1;
        self.chat.conn = Conn::Starting;
        let (gen, bus) = (self.chat.gen, self.bus.clone());
        self.log("joining the chat on the other computer");
        std::thread::spawn(move || {
            let attached = if existing_only {
                api.attach_active().map(|a| a.ok_or_else(String::new))
            } else if fresh {
                api.chat_fresh(None).map(Ok)
            } else {
                api.chat(None).map(Ok)
            };
            match attached {
                Ok(Ok(a)) => {
                    bus.send(Msg::ChatStarted(
                        gen,
                        Ok(Started {
                            control: a.control,
                            remote_key: Some(a.id),
                            model: a.model,
                            limits: Default::default(),
                            window: 0,
                            backend: String::new(),
                            pointer: false,
                        }),
                    ));
                    for e in a.events {
                        bus.send(Msg::Chat(gen, e));
                    }
                    bus.send(Msg::ChatEnded(gen));
                }
                // No session is running there: nothing to join until someone types.
                Ok(Err(none)) => bus.send(Msg::ChatStarted(gen, Err(none))),
                Err(e) if prism_core::api::is_link_down(&e) => {
                    bus.send(Msg::ChatStarted(gen, Err(String::new())))
                }
                Err(e) => bus.send(Msg::ChatStarted(gen, Err(format!("{e:#}")))),
            }
        });
    }

    /// The connection came back: join the session again if the chat is not attached.
    pub(crate) fn chat_link_back(&mut self) {
        if self.is_remote() && matches!(self.chat.conn, Conn::None | Conn::Failed) {
            self.chat.started_once = true;
            self.start_remote_chat(true);
        }
    }

    pub(crate) fn restart_chat(&mut self) {
        let kind = self.chat.kind();
        self.restart_chat_as(kind);
    }

    fn restart_chat_as(&mut self, kind: Kind) {
        if let Conn::Ready(c) = &self.chat.conn {
            c.close();
        }
        let resume = (!self.chat.session_id.is_empty()).then(|| self.chat.session_id.clone());
        self.chat.conn = Conn::None;
        self.chat.busy = false;
        self.start_chat(resume, kind);
    }

    /// Make sure the live session runs the profile of `kind`: start one, or restart it with
    /// `--resume` when (and only when) the profile differs. The restart is in the Logs only.
    fn ensure_profile(&mut self, kind: Kind) {
        let wanted = (
            kind,
            self.chat.session_model(),
            self.chat.effort_override.clone(),
        );
        match self.chat.conn {
            Conn::None | Conn::Failed => self.restart_chat_as(kind),
            _ if self.chat.profile.as_ref() != Some(&wanted) => {
                self.log(format!(
                    "the chat now needs the {} profile: the session restarts with --resume, which costs one uncached turn",
                    kind.word()
                ));
                self.restart_chat_as(kind);
            }
            _ => {}
        }
    }

    fn start_chat(&mut self, resume: Option<String>, kind: Kind) {
        if self.is_remote() {
            return self.start_remote_chat(false);
        }
        let Some(ws) = self.ws().cloned() else { return };
        self.chat.gen += 1;
        self.chat.conn = Conn::Starting;
        self.chat.profile = Some((
            kind,
            self.chat.session_model(),
            self.chat.effort_override.clone(),
        ));
        let (gen, bus) = (self.chat.gen, self.bus.clone());
        self.log("starting the assistant (live session)");
        let model = self.chat.session_model();
        let effort = self.chat.effort_override.clone();
        let hide = self
            .chat
            .topics
            .as_ref()
            .map(|t| t.hide_paths())
            .unwrap_or_default();
        // A branch, an Edit or a Resend: the new session forks the one it came from.
        let from = self
            .chat
            .acts
            .start_from
            .take()
            .filter(|_| resume.is_none());
        std::thread::spawn(move || {
            match open(
                &ws,
                resume.as_deref(),
                model.as_deref(),
                effort.as_deref(),
                kind,
                &hide,
                from,
            ) {
                Ok((started, events)) => {
                    bus.send(Msg::ChatStarted(gen, Ok(started)));
                    for e in events {
                        bus.send(Msg::Chat(gen, e));
                    }
                    bus.send(Msg::ChatEnded(gen));
                }
                Err(e) => bus.send(Msg::ChatStarted(gen, Err(format!("{e:#}")))),
            }
        });
    }

    // A retry is a new send. Keep the visible messages, not their queued copies
    // or the checkpoint taken before an unsent Code turn.
    fn cancel_pending(&mut self) {
        if !self.chat.pending.is_empty() {
            self.chat.pending.clear();
            self.chat.code_turn = None;
            self.chat.acts.pause_replay();
        }
    }

    pub(crate) fn on_chat_started(&mut self, gen: u64, r: Result<Started, String>) {
        if gen != self.chat.gen {
            if let Ok(s) = r {
                s.control.close();
            }
            return;
        }
        match r {
            Ok(s) => {
                self.chat.limit = (s.window > 0)
                    .then_some(s.window)
                    .or_else(|| s.limits.get(&s.model).copied());
                self.chat.model = s.model;
                self.chat.remote_key = s.remote_key;
                self.chat.limits = s.limits;
                if !s.backend.is_empty() {
                    self.chat.backend = s.backend;
                }
                self.chat.conn = Conn::Ready(s.control);
                self.log("the assistant is ready");
                // A session that starts fresh after an Edit or a Resend (or a fork another
                // backend can't continue): what was said before is in the topic's file.
                if std::mem::take(&mut self.chat.acts.pointer) | s.pointer {
                    self.point_to_topic_file();
                }
                for (text, opts) in std::mem::take(&mut self.chat.pending) {
                    self.send_now_with(&text, opts);
                }
            }
            // Nothing to join on the other computer: the chat starts there with the first message.
            Err(e) if e.is_empty() => {
                self.chat.conn = Conn::None;
                if !self.chat.pending.is_empty() {
                    self.start_remote_chat(false);
                }
            }
            Err(e) if self.is_remote() => {
                self.cancel_pending();
                self.chat.conn = Conn::Failed;
                self.log(format!("could not start the assistant: {e}"));
                let host = self.api().and_then(|a| a.host()).unwrap_or_default();
                self.chat.notice(
                    format!(
                        "The chat on {host} couldn't start. {e} Send your message again to retry."
                    ),
                    true,
                );
            }
            Err(e) => {
                self.cancel_pending();
                self.chat.conn = Conn::Failed;
                self.log(format!("could not start the assistant: {e}"));
                self.chat.notice("The assistant couldn't start. Check that you're signed in (Settings shows the details), then send your message again.", true);
            }
        }
    }

    pub(crate) fn on_chat_ended(&mut self, gen: u64) {
        if gen == self.chat.gen && matches!(self.chat.conn, Conn::Ready(_)) {
            self.chat.conn = Conn::None;
            self.chat.busy = false;
            self.log("the assistant session ended");
        }
    }

    pub(crate) fn on_chat_event(&mut self, gen: u64, e: Event) {
        if gen != self.chat.gen {
            return;
        }
        let who = self.answering();
        // The model that answered, by its name, for the line under the answer.
        let answered_by = self.model_display(&self.chat.model);
        let c = &mut self.chat;
        c.last_event = Some(std::time::Instant::now());
        if let Some(turn) = &mut c.code_turn {
            turn.observe(&e);
        }
        match e {
            Event::Init {
                session_id, model, ..
            } => {
                c.session_id = session_id;
                if !model.is_empty() {
                    // The window the session was opened with is the model's own; the catalogue
                    // is only asked when there is none.
                    if c.limit.is_none() {
                        c.limit = c.limits.get(&model).copied();
                    }
                    c.model = model;
                }
                if !self.is_remote() {
                    self.save_profile();
                }
            }
            Event::User { text, cid, .. } => {
                // What this window sent is on screen already; what others send is added.
                if cid.as_deref() != Some(prism_core::remote::OWN) {
                    c.items.push(Item::User {
                        text,
                        queued: false,
                        when: clock(),
                        turn: None,
                    });
                }
                if !c.busy {
                    c.busy_from = Some(std::time::Instant::now());
                    c.turn_asked = prism_core::topics::now();
                }
                c.busy = true;
            }
            Event::TextDelta { text } => c.partial.push_str(&text),
            Event::ThinkingDelta { text } => c.thinking(&text, None),
            Event::Thinking { text } => c.thinking("", Some(text)),
            Event::Text { text } => {
                let text = prism_core::memory::without_proposal(&text);
                c.partial.clear();
                c.turn_text.push_str(&text);
                c.turn_text.push('\n');
                c.items.push(Item::Assistant {
                    text,
                    when: clock(),
                })
            }
            Event::ToolUse { id, name, input } => {
                for k in ["file_path", "path"] {
                    if let Some(p) = input.get(k).and_then(|v| v.as_str()) {
                        c.turn_files.push(p.to_string());
                    }
                }
                if let Some(p) = prism_core::topics::changed_path(&name, &input) {
                    c.turn_changed.push(p);
                }
                let input = match &input {
                    serde_json::Value::String(s) => s.clone(),
                    v => v.to_string(),
                };
                c.turn_tools
                    .push((name.clone(), tool_summary(&name, &input)));
                c.items.push(Item::Tool {
                    id,
                    name,
                    input,
                    result: None,
                });
            }
            Event::ToolResult {
                id,
                is_error,
                preview,
                chars,
            } => {
                for it in c.items.iter_mut().rev() {
                    if let Item::Tool {
                        id: tid, result, ..
                    } = it
                    {
                        if *tid == id {
                            *result = Some((is_error, preview, chars));
                            // A finished tool row closes.
                            c.open_tools.remove(&id);
                            break;
                        }
                    }
                }
            }
            Event::Usage(u) => {
                c.context_tokens =
                    Some(u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens)
            }
            Event::Done(d) => {
                // A Code turn's end: what it changed (Undo on its row) and a card when it changed
                // gate files.
                let mut edited = None;
                let checkpoint = match (
                    c.code_turn.take(),
                    self.ws.as_ref().and_then(|w| w.ws.as_ref()),
                ) {
                    (Some(turn), Some(ws)) => {
                        let key = mode_key(c);
                        let end = turn.end(ws, &key);
                        let kept = end.undoable();
                        edited = end
                            .checkpoint
                            .as_ref()
                            .map(|(_, files)| files.len())
                            .filter(|n| *n > 0);
                        if let Some(warning) = end.warning {
                            c.notice(warning, true);
                        }
                        if !end.gates_changed.is_empty() {
                            c.gates = Some((end.gates_changed, end.gates));
                        }
                        kept
                    }
                    _ => None,
                };
                c.busy = false;
                c.partial.clear();
                // A tool call still open when the turn ends is finished.
                for it in &mut c.items {
                    if let Item::Tool { result, .. } = it {
                        result.get_or_insert((false, String::new(), 0));
                    }
                }
                c.open_tools.clear();
                if d.usage.input_tokens + d.usage.output_tokens > 0 {
                    c.items.push(Item::Cost {
                        cost: fmt::usd(d.cost_usd),
                        model: answered_by.clone(),
                        detail: format!(
                            "{} in · {} out tokens",
                            fmt::thousands(d.usage.input_tokens),
                            fmt::thousands(d.usage.output_tokens)
                        ),
                    });
                }
                for it in &mut c.items {
                    if let Item::User { queued, .. } = it {
                        *queued = false;
                    }
                }
                // Each Done carries its own turn's cost (a live session's running total is split).
                c.cost += d.cost_usd;
                if !d.session_id.is_empty() {
                    c.session_id = d.session_id.clone();
                }
                let tools = std::mem::take(&mut c.turn_tools);
                // The end of `/compact` is no turn of the topic.
                let compacting = std::mem::take(&mut c.acts.compacting);
                if compacting {
                    c.turn_text.clear();
                    c.turn_files.clear();
                    c.turn_changed.clear();
                    c.turn_msg.clear();
                } else if let Some(t) = c.topics.as_mut() {
                    let u = &d.usage;
                    let ctx = c
                        .context_tokens
                        .unwrap_or(u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens);
                    let (text, files) = (
                        std::mem::take(&mut c.turn_text),
                        std::mem::take(&mut c.turn_files),
                    );
                    let at = prism_core::topics::now();
                    let meta = prism_core::topic_edit::TurnMeta {
                        asked: if c.turn_asked > 0 { c.turn_asked } else { at },
                        at,
                        cost_usd: d.cost_usd,
                        input_tokens: d.usage.input_tokens,
                        output_tokens: d.usage.output_tokens,
                        tools,
                        checkpoint: checkpoint.clone(),
                        session: d.session_id.clone(),
                        backend: c.backend.clone(),
                        msg: std::mem::take(&mut c.turn_msg),
                    };
                    t.turn_done_with(&d.session_id, ctx, &files, &text, &meta);
                    t.record_turn(
                        &d.session_id,
                        &meta.backend,
                        &std::mem::take(&mut c.turn_changed),
                    );
                }
                c.fold_turn(checkpoint, edited);
                if d.model_rejected {
                    c.notice("Your account can't use this model. Pick another one in Settings under Models.", true);
                } else if d.is_error {
                    c.notice("That didn't work. Try sending it again.", true);
                    self.log(format!("turn failed: {}", fmt::clip(&d.result, 300)));
                }
                self.refresh_hints();
                self.context.dirty = true;
                if !compacting && !self.is_remote() {
                    self.after_turn(d.is_error);
                }
            }
            Event::RateLimit { status, .. }
                if status != "allowed" && status != "allowed_warning" =>
            {
                c.notice(
                    "You've reached a usage limit for now. Try again a little later.",
                    true,
                );
            }
            // A holder says what it does about these in its own notes and questions.
            Event::RateLimit { .. }
            | Event::Status { .. }
            | Event::Unavailable { .. }
            | Event::Fallback { .. }
            | Event::Routing { .. } => {}
            Event::Compacted {
                pre_tokens,
                post_tokens,
                ..
            } => {
                // Compacted: the handoff may be suggested again when the context climbs back.
                if let Some(t) = c.topics.as_mut() {
                    t.set_handoff_offered(false);
                }
                c.notice(
                    format!(
                        "The conversation was shortened to keep going ({} to {} tokens).",
                        fmt::thousands(pre_tokens),
                        fmt::thousands(post_tokens)
                    ),
                    false,
                );
            }
            Event::Routed { route } => {
                // What the host decided for the message it just took.
                c.last_route = Kind::parse(&route);
                for it in &mut c.items {
                    if let Item::User { queued, .. } = it {
                        *queued = false;
                    }
                }
            }
            Event::GuardTripped { message, .. } => {
                c.notice(format!("Stopped to be safe: {message}"), true)
            }
            // What a host's chat holder says (topics, help); its topic list is the host's.
            Event::Note { text } => c.notice(text, false),
            Event::Topics { chat, .. } if !chat.is_empty() => c.remote_key = Some(chat),
            Event::Interrupted | Event::Topics { .. } | Event::Answered { .. } => {}
            // A host's chat: its mode, its checkpoints, and its past turns as rows.
            Event::Mode { mode } => {
                if let Some(m) = modes::Mode::parse(&mode) {
                    c.mode.mode = m;
                }
            }
            Event::Checkpoint { id, files } => {
                if !files.is_empty() {
                    c.mark_checkpoint(id, files.len());
                }
            }
            Event::Undone { id, .. } => c.undone(&id),
            Event::Activity { tools, checkpoint } => {
                let row = activity_row(c, &tools, checkpoint);
                c.items.push(row);
            }
            // A host's holder asks before Auto changes the model; the next message keeps it.
            Event::Ask { text, .. } => c.notice(text, false),
            Event::MessageId { id } => c.turn_msg = id,
            // A host's holder: the note its model wrote (it is answered where it was asked).
            Event::Handoff { note, .. } => c.notice(note, false),
            // A host's holder says the branch's name in a note of its own.
            Event::Branched { .. } | Event::HandoffDone { .. } => {}
            // A host's chat: which message of its topic the last one shown is.
            Event::Turn { topic, n, .. } => c.acts.turn_seen(&mut c.items, topic, n),
            Event::Rewound { topic, n } => {
                c.rewound(&topic, n);
            }
            Event::Window { tokens } => {
                if tokens > 0 {
                    c.limit = Some(tokens);
                }
            }
            Event::SandboxUnavailable { why } => {
                c.busy = false;
                c.partial.clear();
                c.sandbox_card = Some(why.clone());
                c.acts.pause_replay();
                self.log(format!(
                    "the sandbox could not start: {}",
                    fmt::clip(&why, 300)
                ));
            }
            Event::Error { message } => {
                c.busy = false;
                c.partial.clear();
                c.acts.pause_replay();
                c.notice(
                    format!(
                        "Something went wrong while talking to {who}. It may help to try again."
                    ),
                    true,
                );
                self.log(format!("assistant error: {}", fmt::clip(&message, 300)));
            }
        }
    }

    fn refresh_hints(&mut self) {
        let Some(ws) = self.ws().cloned() else { return };
        let bus = self.bus.clone();
        std::thread::spawn(move || {
            let Ok(config) = prism_core::config::Config::load(&ws) else {
                return;
            };
            let models = prism_core::models::Models::new(&config);
            if let Ok(h) = prism_core::advisor::advise(&ws, &config, &models, None) {
                bus.send(Msg::Hints(h));
            }
        });
    }

    pub(crate) fn on_hints(&mut self, hints: Vec<prism_core::advisor::Hint>) {
        for h in hints {
            if self.chat.hints_seen.insert(h.key()) {
                self.hints.push(h);
            }
        }
    }

    // ---- sending ----

    /// Open this chat's topic index the first time it is needed (`[topics] enabled`, local only).
    fn open_topics(&mut self) {
        if self.chat.topics.is_some() || self.is_remote() {
            return;
        }
        let Some(ws) = self.ws().cloned() else { return };
        if let Ok(cfg) = prism_core::config::Config::load(&ws) {
            if cfg.topics.enabled {
                self.chat.topics =
                    prism_core::topics::Topics::open(&ws, &cfg.topics, &cfg.backend, None).ok();
            }
        }
    }

    /// A line for topics: the answer to an offer, or one of its commands. False when it is neither.
    fn topics_line(&mut self, line: &str) -> bool {
        if prism_core::topics::is_edit_command(line) && self.chat.busy {
            self.chat
                .notice("Wait until the answer is finished, then try again.", false);
            return true;
        }
        let Some(t) = self.chat.topics.as_mut() else {
            return false;
        };
        let reply = if t.waiting() {
            t.answer(line)
        } else if line.starts_with('/') {
            t.command(line)
        } else {
            None
        };
        match reply {
            Some(r) => {
                let edited = prism_core::topics::is_edit_command(line);
                self.topics_apply(r);
                if edited {
                    // Moved and deleted messages show as their one-line notes.
                    let said = self.chat.items.pop();
                    self.chat_after_edit();
                    self.chat.items.extend(said);
                }
                true
            }
            None => false,
        }
    }

    /// Do what topics asked for: its lines as notices, the switch of thread, a restart that takes
    /// new readable folders, text for the next message, and the message itself.
    fn topics_apply(&mut self, reply: prism_core::topics::Reply) {
        use prism_core::topics::Switch;
        // C-03: one block for what topics says; the topic itself as a divider when it changes.
        if !reply.say.is_empty() {
            self.chat.notice(reply.say.join("\n"), false);
        }
        if let Some(label) = &reply.topic {
            if self.chat.shown_topic.as_ref() != Some(label) {
                if self.chat.shown_topic.is_some() {
                    self.chat
                        .items
                        .push(Item::Divider(format!("Topic: {label}")));
                }
                self.chat.shown_topic = Some(label.clone());
            }
        }
        if let Some(sw) = &reply.switch {
            if let Conn::Ready(c) = &self.chat.conn {
                c.close();
            }
            self.chat.conn = Conn::None;
            self.chat.busy = false;
            self.chat.session_id = match sw {
                Switch::Resume(s) => s.clone(),
                Switch::Fresh => String::new(),
            };
        }
        if reply.restart {
            self.restart_chat();
        }
        if let Some(text) = reply.attach {
            self.chat.forced.push(("topics".into(), text));
        }
        if let Some(text) = reply.send {
            self.chat.shown = reply.shown;
            self.place();
            self.message(text, false);
        }
        if let Some(again) = reply.again {
            self.chat.input = again;
            self.submit_chat();
        }
    }

    pub(crate) fn submit_chat(&mut self) {
        self.open_topics();
        let text = self.chat.input.trim().to_string();
        let asked = self.chat.topics.as_ref().is_some_and(|t| t.waiting());
        if text.is_empty() && !asked {
            return;
        }
        // An edited message waits (in the box, still being edited) until the answer is done.
        if self.chat.acts.editing.is_some() && self.chat.busy && !text.starts_with('/') {
            return self.say("rewind_wait", &[]);
        }
        self.chat.input.clear();
        self.chat.focus_input = true;
        // `category:command` names run as the old lines; an old name says its new one.
        let r = prism_core::slash::resolve(self.ws(), &text);
        if let Some(h) = &r.hint {
            self.chat.notice(h.clone(), false);
        }
        let mut text = r.line;
        // Enter on an edited message runs it again from there: `/msg:edit N words`.
        if let Some(n) = self.chat.acts.editing.take() {
            if !text.starts_with('/') {
                text = format!("/msg:edit {} {text}", n + 1);
            }
        }
        if self.action_line(&text) {
            return;
        }
        if self.front_end_command(&text) {
            return;
        }
        if let Some(q) = modes::web_question(&text) {
            if q.is_empty() {
                self.chat.notice("Type your question after /web.", false);
            } else {
                let q = q.to_string();
                self.message(q, true);
            }
            return;
        }
        if self.topics_line(&text) {
            return;
        }
        if let Some(cmd) = text.strip_prefix('/') {
            self.slash(cmd);
            return;
        }
        if let Some(r) = self
            .chat
            .topics
            .as_mut()
            .map(|t| t.message(&text, prism_core::topics::now()))
        {
            self.topics_apply(r);
            return;
        }
        self.message(text, false);
    }

    /// One message: `/web` is research, anything else a plain chat turn (a message sent while a
    /// turn runs joins it, on the profile it has).
    fn message(&mut self, text: String, web: bool) {
        self.message_as(text, web, true)
    }

    /// [`Self::message`]; `route` false runs it on the chosen model without Auto's question (an
    /// Edit, a Resend or a replayed message: choosing it was the consent).
    fn message_as(&mut self, text: String, web: bool, route: bool) {
        // Changed gate files not answered for: put back before anything else runs.
        if self.chat.gates.is_some() {
            self.answer_gates(false);
        }
        let mut text = text;
        // A handoff note rides with the first message of the fresh session.
        if let Some(seed) = self.chat.topics.as_mut().and_then(|t| t.take_seed()) {
            if self.chat.shown.is_none() {
                self.chat.shown = Some(text.clone());
            }
            text = format!("{seed}\n\n{text}");
        }
        let mut prompt = text.clone();
        if !self.chat.forced.is_empty() {
            let mut parts: Vec<String> = std::mem::take(&mut self.chat.forced)
                .into_iter()
                .map(|(_, w)| w)
                .collect();
            parts.push(text);
            prompt = parts.join("\n\n");
        }
        if self.is_remote() {
            // The host runs it: its catalogue, its auth, its profiles.
            return self.remote_message(&text_for_router(&prompt), prompt, web, None);
        }
        // A message that waits for Auto goes on as it is when another one comes.
        let mine = self.chat.shown.take();
        self.release_held();
        self.chat.shown = mine;
        self.load_mode();
        if !web && self.chat.mode.mode == modes::Mode::Plan {
            return self.plan_message(&prompt);
        }
        let kind = if web {
            Kind::Research
        } else if self.chat.busy {
            self.chat.kind()
        } else {
            self.chat.mode.mode.kind()
        };
        self.chat.last_route = Some(kind);
        if route && kind != Kind::Research && !self.chat.busy && self.auto_route(&prompt, kind) {
            return;
        }
        self.send_as(kind, &prompt);
        self.save_profile();
    }

    /// On Auto, ask the router (off the drawing thread) which size fits the message; it is held
    /// until the answer. False: not on Auto, the message goes now.
    fn auto_route(&mut self, prompt: &str, kind: Kind) -> bool {
        let Some(ws) = self.ws().cloned() else {
            return false;
        };
        let Ok(cfg) = prism_core::config::Config::load(&ws) else {
            return false;
        };
        if !prism_core::autoroute::is_auto(&cfg, self.chat.model_override.as_deref())
            || cfg.chat.router.trim() == "off"
        {
            return false;
        }
        let topic = self.chat.topics.as_ref().map(|t| t.index.current().clone());
        let text = text_for_router(prompt);
        let recent = topic
            .as_ref()
            .map(|t| prism_core::autoroute::recent(&t.messages, &text))
            .unwrap_or_default();
        let tokens = self
            .chat
            .context_tokens
            .filter(|t| *t > 0)
            .or_else(|| topic.as_ref().map(|t| t.tokens))
            .unwrap_or(0);
        let current = prism_core::autoroute::current(&cfg, self.chat.auto_model.as_deref());
        // What this window knows: the model, the tokens and when the topic was last used.
        let facts = prism_core::autoroute::Facts {
            model: current,
            tokens,
            cache_age_secs: topic
                .as_ref()
                .filter(|t| t.last_used > 0)
                .map(|t| prism_core::topics::now().saturating_sub(t.last_used)),
            ..Default::default()
        };
        self.chat.route_gen += 1;
        let gen = self.chat.route_gen;
        self.chat.routing = Some((
            gen,
            Held {
                prompt: prompt.to_string(),
                kind,
                shown: self.chat.shown.take(),
                placed: self.chat.placed.take(),
            },
        ));
        let bus = self.bus.clone();
        std::thread::spawn(move || {
            let d = prism_core::autoroute::route(&ws, &cfg, &text, &recent, &facts);
            bus.send(Msg::Routed(gen, d));
        });
        true
    }

    /// The router's answer for the held message `gen`.
    pub(crate) fn on_routed(&mut self, gen: u64, d: Option<prism_core::autoroute::Decision>) {
        use prism_core::autoroute::Decision;
        if self.chat.routing.as_ref().is_none_or(|(g, _)| *g != gen) {
            return;
        }
        let Some((_, held)) = self.chat.routing.take() else {
            return;
        };
        match d {
            Some(Decision::Ask(offer)) => self.chat.switch_card = Some((offer, held)),
            Some(Decision::Switch(to)) => {
                self.chat.auto_model = Some(to);
                self.send_held(held);
            }
            Some(Decision::Stay) | None => self.send_held(held),
        }
    }

    fn send_held(&mut self, held: Held) {
        self.chat.shown = held.shown;
        self.chat.placed = held.placed;
        self.send_as(held.kind, &held.prompt);
        self.save_profile();
    }

    /// Send what waits for Auto (the router or the switch card) as it is.
    fn release_held(&mut self) {
        if let Some((_, held)) = self.chat.routing.take() {
            self.send_held(held);
        }
        if self.chat.switch_card.is_some() {
            self.answer_switch(false);
        }
    }

    /// The person's answer to the switch card.
    fn answer_switch(&mut self, switch: bool) {
        let Some((offer, held)) = self.chat.switch_card.take() else {
            return;
        };
        if switch {
            self.chat.auto_model = Some(offer.to.clone());
        }
        let note = prism_core::autoroute::answered(self.ws(), &offer, switch);
        self.chat.notice(note, false);
        self.send_held(held);
    }

    /// Auto's switch card: the question with its cost, the message that waits, and Switch or
    /// Keep. Needs-you colours: nothing goes on until the person answers (or sends another
    /// message, which keeps the model).
    fn switch_card(&mut self, ui: &mut Ui) {
        let Some((offer, held)) = &self.chat.switch_card else {
            return;
        };
        let (text, yes, keep) = (offer.text.clone(), offer.switch.clone(), offer.keep.clone());
        let shown = held
            .shown
            .clone()
            .unwrap_or_else(|| text_for_router(&held.prompt));
        let t = *theme::current(ui.ctx());
        let mut answer = None;
        egui::Frame::new()
            .fill(t.needs_you.bg)
            .stroke(egui::Stroke::new(1.0, t.needs_you.border))
            .corner_radius(theme::RADIUS_CARD)
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.horizontal(|ui| {
                    chip_icon(ui, Some(Icon::Error), "Needs you", &t.needs_you);
                    ui.add(egui::Label::new(RichText::new(&text).color(t.text_primary)).wrap());
                });
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("Your message: {}", fmt::clip(&shown, 120)))
                            .text_style(theme::dense())
                            .color(t.text_secondary),
                    )
                    .truncate(),
                );
                ui.horizontal(|ui| {
                    if primary_button(ui, &yes).clicked() {
                        answer = Some(true);
                    }
                    if button(ui, &keep).clicked() {
                        answer = Some(false);
                    }
                });
            });
        if let Some(a) = answer {
            self.answer_switch(a);
        }
    }

    /// What this chat says about a message the host runs: a profile it already knows and `/web`.
    fn send_opts(&mut self, web: bool, profile: Option<Kind>) -> SendOpts {
        SendOpts {
            profile,
            web,
            mcp: Vec::new(),
            refs: Vec::new(),
            files: Vec::new(),
            device: None,
        }
    }

    /// A message for a chat on another computer: shown, then sent for the host to run; kept
    /// and sent in order while the session there is attached.
    fn remote_message(&mut self, shown: &str, prompt: String, web: bool, profile: Option<Kind>) {
        let opts = self.send_opts(web, profile);
        self.chat.last_route = None;
        self.chat.items.push(Item::User {
            text: shown.to_string(),
            queued: false,
            when: clock(),
            turn: None,
        });
        match self.chat.conn {
            Conn::Ready(_) => self.send_now_with(&prompt, opts),
            Conn::Starting => self.chat.pending.push((prompt, opts)),
            Conn::None | Conn::Failed => {
                self.chat.pending.push((prompt, opts));
                self.start_remote_chat(false);
            }
        }
    }

    /// Keep the profile in use with the chat's session id.
    fn save_profile(&self) {
        // A chat on another computer keeps its profile there.
        if self.is_remote() {
            return;
        }
        if let Some(ws) = self.ws() {
            modes::save(
                ws,
                &self.chat.session_id,
                &modes::Saved {
                    profile: self.chat.profile.as_ref().map(|p| p.0),
                },
            );
        }
    }

    /// Send `prompt` on the profile of `kind`, restarting the session first only when it differs.
    fn send_as(&mut self, kind: Kind, prompt: &str) {
        self.ensure_profile(kind);
        if kind == Kind::Code && self.chat.code_turn.is_none() {
            if let Some(ws) = self.ws().cloned() {
                let key = mode_key(&self.chat);
                let (turn, note) =
                    prism_core::checkpoint::CodeTurn::begin(&ws, &key, &mut self.chat.mode);
                if let Some(n) = note {
                    self.chat.notice(n, false);
                }
                self.chat.code_turn = Some(turn);
            }
        }
        self.send_text(prompt);
    }

    /// The chat's kept mode, the first time it is needed.
    fn load_mode(&mut self) {
        if self.chat.mode_loaded || self.is_remote() {
            return;
        }
        let Some(ws) = self.ws().cloned() else { return };
        self.chat.mode_loaded = true;
        self.chat.mode = modes::chat_mode(&ws, &mode_key(&self.chat));
    }

    /// Switch the chat to the mode `word` (`ask`, `code`, `plan [kind]`). A chat on another
    /// computer is switched there.
    pub(crate) fn set_mode(&mut self, word: &str) {
        if self.is_remote() {
            // The host's chat reads `/code` and the like itself.
            if let Conn::Ready(c) = &self.chat.conn {
                let _ = c.send(&format!("/{}", word.trim()));
            } else {
                self.chat
                    .notice("Send your first message, then switch the mode.", false);
            }
            return;
        }
        self.load_mode();
        let Some(ws) = self.ws().cloned() else { return };
        let key = mode_key(&self.chat);
        let msg = match modes::switch(&ws, &key, &mut self.chat.mode, word) {
            Ok((note, _)) => note,
            Err(e) => e,
        };
        let text = prism_core::templates::message(Some(&ws), msg, &[]);
        self.chat.notice(text, false);
    }

    /// Undo a Code turn (`None`: the last one that can be).
    pub(crate) fn undo_turn(&mut self, turn: Option<&str>) {
        if self.is_remote() {
            if let Conn::Ready(c) = &self.chat.conn {
                let line = format!("/undo {}", turn.unwrap_or("")).trim().to_string();
                let _ = c.send(&line);
            }
            return;
        }
        let Some(ws) = self.ws().cloned() else { return };
        if self.chat.busy || self.chat.code_turn.is_some() {
            let text = prism_core::templates::message(Some(&ws), "undo_wait", &[]);
            return self.chat.notice(text, false);
        }
        let key = mode_key(&self.chat);
        let (text, undone) = modes::undo_turn(&ws, &key, turn);
        let failed = undone.is_none();
        if let Some((id, _)) = undone {
            self.chat.undone(&id);
            self.context.dirty = true;
        }
        self.chat.notice(text, failed);
    }

    /// A Plan-mode message: the planner answers it off the drawing thread.
    fn plan_message(&mut self, prompt: &str) {
        let Some(ws) = self.ws().cloned() else { return };
        if self.chat.planning {
            let text = prism_core::templates::message(Some(&ws), "plan_wait", &[]);
            return self.chat.notice(text, false);
        }
        let shown = self
            .chat
            .shown
            .take()
            .unwrap_or_else(|| text_for_router(prompt));
        let turn = self.chat.placed.take();
        self.chat.items.push(Item::User {
            text: shown,
            queued: false,
            when: clock(),
            turn,
        });
        self.chat.planning = true;
        self.chat.busy = true;
        self.chat.busy_from = Some(std::time::Instant::now());
        self.chat.last_route = None;
        let (bus, typed) = (self.bus.clone(), prompt.to_string());
        let (plan, kind, model) = (
            self.chat.mode.plan.clone(),
            self.chat.mode.plan_kind(&ws),
            self.chat.session_model(),
        );
        std::thread::spawn(move || {
            let r = prism_core::plan::chat_message(
                &ws,
                plan.as_deref(),
                kind,
                &typed,
                model.as_deref(),
                &mut |_| {},
            )
            .map_err(|e| format!("{e:#}"));
            bus.send(Msg::Planned(r));
        });
    }

    /// The planner's answer.
    pub(crate) fn on_planned(&mut self, r: Result<prism_core::plan::ChatReply, String>) {
        self.chat.planning = false;
        self.chat.busy = false;
        match r {
            Ok(reply) => {
                if let Some(ws) = self.ws().cloned() {
                    let key = mode_key(&self.chat);
                    self.chat.mode.planned(&ws, &key, &reply);
                }
                self.chat.cost += reply.cost;
                self.chat.items.push(Item::Assistant {
                    text: reply.text.clone(),
                    when: clock(),
                });
                if let Some(e) = reply.error {
                    self.chat.notice(e, true);
                }
            }
            Err(e) => {
                self.log(format!("the planner failed: {}", fmt::clip(&e, 300)));
                self.chat.notice(e, true);
            }
        }
    }

    /// A Code turn changed Prism's own settings files: put them back (the default) or keep.
    fn gates_card(&mut self, ui: &mut Ui) {
        let Some((files, _)) = &self.chat.gates else {
            return;
        };
        let text = prism_core::templates::message(
            None,
            "gates_changed_chat",
            &[("files", &files.join(", "))],
        );
        let label = |k: &str| prism_core::templates::message(None, k, &[]);
        let (restore, keep) = (label("gates_restore"), label("gates_keep"));
        let t = *theme::current(ui.ctx());
        let mut answer = None;
        egui::Frame::new()
            .fill(t.needs_you.bg)
            .stroke(egui::Stroke::new(1.0, t.needs_you.border))
            .corner_radius(theme::RADIUS_CARD)
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.horizontal(|ui| {
                    chip_icon(ui, Some(Icon::Error), "Needs you", &t.needs_you);
                    ui.add(egui::Label::new(RichText::new(&text).color(t.text_primary)).wrap());
                });
                ui.horizontal(|ui| {
                    if primary_button(ui, &restore).clicked() {
                        answer = Some(false);
                    }
                    if button(ui, &keep).clicked() {
                        answer = Some(true);
                    }
                });
            });
        if let Some(keep) = answer {
            self.answer_gates(keep);
        }
    }

    fn answer_gates(&mut self, keep: bool) {
        let Some((_, copy)) = self.chat.gates.take() else {
            return;
        };
        let Some(ws) = self.ws().cloned() else { return };
        if !keep {
            if let Err(e) = copy.restore(&ws) {
                let text = prism_core::templates::message(
                    Some(&ws),
                    "undo_failed",
                    &[("why", &format!("{e:#}"))],
                );
                self.chat.notice(text, true);
            }
        }
        let key = if keep { "gates_kept" } else { "gates_put_back" };
        let text = prism_core::templates::message(Some(&ws), key, &[]);
        self.chat.notice(text, false);
    }

    /// The mode switch beside the model chip: Ask, Code, Plan.
    fn mode_chip(&mut self, ui: &mut Ui) {
        self.load_mode();
        let now = self.chat.mode.mode;
        let mut next = None;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Mode")
                    .size(12.0)
                    .color(theme::current(ui.ctx()).text_secondary),
            );
            for m in modes::Mode::ALL {
                let r = ui
                    .selectable_label(now == m, words::mode(m))
                    .on_hover_text(words::mode_about(m));
                if r.clicked() && now != m {
                    next = Some(m);
                }
            }
        });
        if let Some(m) = next {
            self.set_mode(m.word());
        }
    }

    fn send_text(&mut self, prompt: &str) {
        let shown = self.chat.shown.take().unwrap_or_else(|| {
            prompt
                .rsplit("</context>\n\n")
                .next()
                .unwrap_or(prompt)
                .to_string()
        });
        let turn = self.chat.placed.take();
        self.chat.items.push(Item::User {
            text: shown,
            queued: false,
            when: clock(),
            turn,
        });
        match &self.chat.conn {
            Conn::Ready(_) => self.send_now(prompt),
            Conn::Starting => {
                self.chat
                    .pending
                    .push((prompt.to_string(), SendOpts::default()));
            }
            Conn::None | Conn::Failed => {
                self.chat
                    .pending
                    .push((prompt.to_string(), SendOpts::default()));
                self.restart_chat();
            }
        }
    }

    fn send_now(&mut self, prompt: &str) {
        self.send_now_with(prompt, SendOpts::default());
    }

    fn send_now_with(&mut self, prompt: &str, opts: SendOpts) {
        let Conn::Ready(c) = &self.chat.conn else {
            return;
        };
        let sent = if opts.routed() {
            c.send_routed(prompt, opts.clone())
        } else {
            c.send(prompt)
        };
        match sent {
            Ok(d) => {
                self.chat.last_sent = Some((prompt.to_string(), opts.clone()));
                self.chat.sandbox_card = None;
                if !self.chat.busy {
                    self.chat.busy_from = Some(std::time::Instant::now());
                }
                self.chat.busy = true;
                self.chat.last_event = Some(std::time::Instant::now());
                if d == Delivery::Queued {
                    if let Some(Item::User { queued, .. }) = self
                        .chat
                        .items
                        .iter_mut()
                        .rev()
                        .find(|i| matches!(i, Item::User { .. }))
                    {
                        *queued = true;
                    }
                }
            }
            Err(e) => {
                self.chat.conn = Conn::None;
                self.log(format!("send failed: {e:#}"));
                self.chat.pending.push((prompt.to_string(), opts));
                self.restart_chat();
            }
        }
    }

    /// Open a web page or a file of the project (`/open`, a link in an answer) in the system
    /// browser: this window has no web view (winit and a GTK web view do not share a window on
    /// Linux). `say`: tell what went wrong in the chat; a link that is neither is left alone.
    fn open_target(&mut self, text: &str, say: bool) {
        if text.starts_with("mailto:") {
            (self.cfg.open_url)(text);
            return;
        }
        let root = self.ws().map(|w| w.root.clone()).unwrap_or_default();
        match prism_core::viewer::resolve(&root, text) {
            Ok(prism_core::viewer::Target::Url(u)) => (self.cfg.open_url)(&u),
            Ok(prism_core::viewer::Target::File { abs, .. }) => (self.cfg.open_path)(&abs),
            Err(e) if say => self.chat.notice(e.to_string(), true),
            Err(_) => {}
        }
    }

    /// The commands the window runs itself: runs, help, test prefixes alone. False: not one.
    fn front_end_command(&mut self, text: &str) -> bool {
        let (name, arg) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        match name {
            "/open" => self.open_target(arg.trim(), true),
            "/run:start" => {
                if arg.trim().is_empty() {
                    self.chat
                        .notice("Type what the run should do after /run:start.", false);
                } else {
                    self.runs.request = arg.trim().to_string();
                    self.show_main(crate::app::Main::Runs);
                    self.start_run();
                }
            }
            "/run:answer" => self.show_main(crate::app::Main::Runs),
            "/help" => {
                let lines = prism_core::slash::help_lines(self.ws());
                self.chat.notice(lines.join("\n"), false);
            }
            n if n.starts_with("/test:") => self.chat.notice(
                "Put it in front of a run: /run:start /test:none tidy the readme",
                false,
            ),
            _ => return false,
        }
        true
    }

    fn slash(&mut self, cmd: &str) {
        let (name, arg) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
        match name {
            "interrupt" => self.stop_chat(),
            "ask" | "code" | "plan" => self.set_mode(&format!("{name} {arg}")),
            "import" => self.set_mode("plan import"),
            "board" => self.show_main(crate::app::Main::Board),
            "undo" => {
                let a = arg.trim();
                self.undo_turn((!a.is_empty()).then_some(a));
            }
            "model" if arg.trim().is_empty() => {
                let m = if self.show_models {
                    self.chat.model_label()
                } else {
                    "Auto".to_string()
                };
                self.chat.notice(format!("Model: {m}"), false);
            }
            "remember" => self.remember(arg),
            "reload" => self.reload_everything(),
            "model" if arg.trim() == "auto" => {
                self.chat.model_override = None;
                self.chat.auto_model = None;
                self.chat
                    .notice("Back to Auto: Prism picks the model.", false);
            }
            "memory" => self.add_context("memory"),
            n if n.starts_with("skill:") || n.starts_with("rules:") || n.starts_with("design:") => {
                self.add_context(n)
            }
            _ => self.chat.notice(
                format!("I don't know /{name}. Type / to see the commands."),
                false,
            ),
        }
    }

    pub(crate) fn remember(&mut self, fact: &str) {
        let Some(api) = self.api() else { return };
        self.writing_memory();
        match api.settings_add("memory", fact) {
            Ok(_) => {
                self.toast("Remembered");
                self.setup.dirty = true;
            }
            Err(e) => self.problem(Problem::new(
                "That couldn't be saved as a memory. A memory is one line of text.",
                format!("{e:#}"),
            )),
        }
    }

    pub(crate) fn add_context(&mut self, item: &str) {
        let Some(api) = self.api() else { return };
        // The item comes from the workspace's own machine, wrapped for a message.
        match api.context_item(item) {
            Ok(wrapped) => {
                self.chat.forced.push((item.to_string(), wrapped));
                self.toast(format!(
                    "Claude will also read {} with your next message",
                    context_name(item)
                ));
            }
            Err(e) => self.problem(Problem::new("That couldn't be added.", format!("{e:#}"))),
        }
    }

    pub(crate) fn stop_chat(&mut self) {
        self.cancel_pending();
        if let Conn::Ready(c) = &self.chat.conn {
            c.interrupt();
        }
        self.chat.busy = false;
        for it in &mut self.chat.items {
            if let Item::User { queued, .. } = it {
                *queued = false;
            }
        }
        self.chat
            .notice("Stopped. You can send a new message.", false);
        self.log("interrupted the running turn");
    }

    fn reset_chat(&mut self) {
        self.bus.chat_gen += 1;
        if let Conn::Ready(c) = &self.chat.conn {
            c.close();
        }
        self.chat.gen += 1;
        self.chat = ChatState {
            gen: self.chat.gen,
            ..ChatState::default()
        };
    }

    pub(crate) fn new_chat(&mut self) {
        self.reset_chat();
        if self.is_remote() {
            // A session of its own there, not the one already running.
            self.chat.started_once = true;
            self.start_remote_chat_as(false, true);
            return;
        }
        self.ensure_chat();
    }

    /// Reopen a saved chat (C-01): its topics, its conversation so far from the topic file, and
    /// its session, resumed with the next message.
    pub(crate) fn open_saved_chat(&mut self, chat: &str) {
        self.open_saved_chat_at(chat, None);
    }

    /// Reopen a saved chat on one topic (`None`: as it was, on Auto). A topic is chosen for the
    /// next messages, and the conversation shown is that topic's.
    pub(crate) fn open_saved_chat_at(&mut self, chat: &str, topic: Option<&str>) {
        let Some(ws) = self.ws().cloned() else { return };
        let Ok(cfg) = prism_core::config::Config::load(&ws) else {
            return;
        };
        let Some(mut topics) =
            prism_core::topics::Topics::open_chat(&ws, &cfg.topics, &cfg.backend, chat)
        else {
            self.toast("That chat could not be opened.");
            return;
        };
        if let Some(id) = topic.filter(|id| topics.index.thread(id).is_some()) {
            topics.index.current = id.to_string();
            topics.pin(Some(id));
            let _ = topics.index.save(&ws);
        }
        self.reset_chat();
        let key = topics.index.chat.clone();
        let topic = topics.index.current.clone();
        self.chat.items = items_from_blocks(topics.blocks(), &topic, |id| {
            prism_core::checkpoint::can_undo(&ws.root, &key, id)
        });
        self.chat.session_id = topics.index.current().session.clone();
        // A branch (or a topic an Edit cut) starts by forking the session it came from.
        if self.chat.session_id.is_empty() {
            self.chat.acts.start_from = topics.index.current().fork_from.clone();
        }
        self.chat.backend = topics.index.current().backend.clone();
        self.chat.shown_topic = Some(topics.index.current().label.clone());
        self.chat.topics = Some(topics);
        // The session resumes with the next message.
        self.chat.started_once = true;
        self.log(format!("reopened chat {chat}"));
        self.show_main(crate::app::Main::Chat);
    }

    /// After a topic edit on disk: the open chat reads its index again; when its topic is
    /// another one now the session switches; the conversation is shown again from the file.
    /// A deleted open chat becomes a new chat.
    pub(crate) fn chat_after_edit(&mut self) {
        let Some(t) = self.chat.topics.as_mut() else {
            return;
        };
        let before = (t.index.current.clone(), t.index.current().session.clone());
        if !t.reload() {
            self.new_chat();
            return;
        }
        let now_on = (t.index.current.clone(), t.index.current().session.clone());
        let blocks = t.blocks();
        let key = t.index.chat.clone();
        let label = t.index.current().label.clone();
        if before != now_on {
            if let Conn::Ready(c) = &self.chat.conn {
                c.close();
            }
            self.chat.conn = Conn::None;
            self.chat.busy = false;
            self.chat.session_id = now_on.1;
        }
        let root = self.ws().map(|w| w.root.clone());
        let topic = now_on.0.clone();
        self.chat.items = items_from_blocks(blocks, &topic, |id| {
            root.as_ref()
                .is_some_and(|r| prism_core::checkpoint::can_undo(r, &key, id))
        });
        self.chat.shown_topic = Some(label);
        self.chat.select = None;
    }

    /// The chat on screen, as the chat list knows it (`None`: not saved yet).
    pub(crate) fn current_chat_id(&self) -> Option<String> {
        self.chat.topics.as_ref().map(|t| t.index.chat.clone())
    }

    /// Put the keyboard in the message box.
    pub(crate) fn chat_focus(&mut self) {
        self.chat.focus_input = true;
    }

    pub(crate) fn open_add_context(&mut self) {
        if let Some(api) = self.api() {
            let list = api
                .context_items()
                .unwrap_or_default()
                .into_iter()
                .filter(|e| !e.name.starts_with("mcp:"))
                .map(|e| (e.name, e.description))
                .collect();
            self.chat.dialog = ChatDialog::AddContext(list);
        }
    }

    // ---- drawing ----

    pub(crate) fn chat_view(&mut self, ui: &mut Ui) {
        let who = self.answering();
        self.ensure_chat();
        if self.chat.select.is_some()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.chat.select = None;
        }
        let t = *theme::current(ui.ctx());
        let composer = egui::Panel::bottom("chat_input")
            .frame(
                egui::Frame::new()
                    .fill(t.surface_paper)
                    .inner_margin(egui::Margin::symmetric(16, 8)),
            )
            .show_separator_line(true)
            .show(ui, |ui| self.chat_input(ui));
        self.toast_lift = composer.response.rect.height();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(16, 12)))
            .show(ui, |ui| {
                self.banner_ui(ui);
                if self.chat.reload_hint.is_some() {
                    theme_banner(ui, &t, "Your settings were changed outside Prism.", |ui| {
                        if button_compact(ui, "Reload everything", true).clicked() {
                            self.chat.reload_hint = None;
                            self.reload_everything();
                        }
                        if button_compact(ui, "Dismiss", true).clicked() {
                            self.chat.reload_hint = None;
                        }
                    });
                }
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // C-06: the conversation spans the view; only running text wraps at
                        // the reading width (in `chat_item` and `markdown`).
                        ui.spacing_mut().item_spacing.y = 0.0;
                        if self.chat.items.is_empty() {
                            ui.add_space(ui.available_height() * 0.25);
                            empty_state(
                                ui,
                                Icon::Chat,
                                &format!("Ask {who} about this project"),
                                "Type below and press Enter.",
                                None,
                            );
                        }
                        if self.chat.select.is_some() {
                            self.select_view(ui, &t);
                            return;
                        }
                        let mut toggle: Option<String> = None;
                        let mut link: Option<String> = None;
                        let mut menu: Option<actions::MenuAct> = None;
                        let cx = self.chat.menu_ctx(self.is_remote());
                        // The message the answers that follow belong to.
                        let mut cur: Option<(String, usize)> = None;
                        for (n, item) in self.chat.items.iter().enumerate() {
                            let top = ui.cursor().min.y;
                            if let Some(id) =
                                chat_item(ui, item, &t, &self.chat.open_tools, &mut link, &who)
                            {
                                toggle = Some(id);
                            }
                            // Right-click (a long press on touch) on a message: its actions. The
                            // click area sits on the person's message (no links there) and on an
                            // answer's header line; a right-click anywhere on an answer opens the
                            // same menu, without taking its links' clicks.
                            let (mine, text, turn) = match item {
                                Item::User { text, turn, .. } => {
                                    cur = turn.clone();
                                    (true, text, turn.clone())
                                }
                                Item::Assistant { text, .. } => (false, text, cur.clone()),
                                _ => continue,
                            };
                            let x = ui.min_rect().x_range();
                            let whole = Rect::from_x_y_ranges(x, top..=ui.cursor().min.y);
                            let rect = if mine {
                                whole
                            } else {
                                Rect::from_x_y_ranges(x, top..=top + 30.0)
                            };
                            let r = ui.interact(rect, ui.id().with(("msg", n)), Sense::click());
                            let num = turn
                                .as_ref()
                                .map_or(String::new(), |(_, n)| format!(" {}", n + 1));
                            let name = if mine {
                                format!("Your message{num}")
                            } else {
                                format!("Answer{num}")
                            };
                            accessible_name(ui.ctx(), &r, &name);
                            let body = !mine
                                && ui.rect_contains_pointer(whole)
                                && ui.input(|i| i.pointer.secondary_clicked());
                            let open = if r.secondary_clicked() || body {
                                Some(egui::SetOpenCommand::Bool(true))
                            } else if r.clicked() {
                                Some(egui::SetOpenCommand::Bool(false))
                            } else {
                                None
                            };
                            egui::Popup::menu(&r)
                                .open_memory(open)
                                .at_pointer_fixed()
                                .show(|ui| {
                                    actions::message_menu(
                                        ui,
                                        mine,
                                        text,
                                        turn.as_ref(),
                                        &cx,
                                        &mut menu,
                                    )
                                });
                        }
                        if !self.chat.partial.is_empty() {
                            let item = Item::Assistant {
                                text: self.chat.partial.clone(),
                                when: clock(),
                            };
                            chat_item(ui, &item, &t, &self.chat.open_tools, &mut link, &who);
                        }
                        if let Some(a) = menu {
                            self.menu_act(a);
                        }
                        if let Some(url) = link {
                            self.open_target(&url, false);
                        }
                        if let Some(id) = toggle {
                            if let Some(cp) = id.strip_prefix("undo:") {
                                let cp = cp.to_string();
                                self.undo_turn(Some(&cp));
                            } else if let Some(cp) = id.strip_prefix("review:") {
                                self.toggle_review(ui.ctx(), cp);
                            } else if !self.chat.open_tools.remove(&id) {
                                self.chat.open_tools.insert(id);
                            }
                        }
                    });
            });
    }

    /// Start selecting at the message whose text this is (the last one that matches), through
    /// the end of the topic.
    fn select_from(&mut self, mine: bool, text: &str) {
        use prism_core::topic_edit::Block;
        let Some(t) = self.chat.topics.as_ref() else {
            return;
        };
        let turns: Vec<Block> = t
            .blocks()
            .into_iter()
            .filter(|b| matches!(b, Block::Turn { .. }))
            .collect();
        let at = turns.iter().rposition(|b| match b {
            Block::Turn { user, answer, .. } => {
                if mine {
                    user.trim() == text.trim()
                } else {
                    answer.contains(text.trim())
                }
            }
            Block::Note(_) => false,
        });
        let mut sel = Selection::default();
        if let Some(at) = at {
            sel.picked = (at..turns.len()).collect();
            sel.anchor = Some(at);
        }
        self.chat.select = Some(sel);
    }

    /// The topic's messages with a checkbox each (Shift+click ticks a range).
    fn select_view(&mut self, ui: &mut Ui, t: &Tokens) {
        let who = self.answering();
        use prism_core::topic_edit::Block;
        let Some(blocks) = self.chat.topics.as_ref().map(|tp| tp.blocks()) else {
            return;
        };
        let shift = ui.input(|i| i.modifiers.shift);
        let mut clicked: Option<usize> = None;
        let mut link: Option<String> = None;
        let none = HashSet::new();
        let mut n = 0;
        for b in blocks {
            match b {
                Block::Turn { user, answer, .. } => {
                    let on = self
                        .chat
                        .select
                        .as_ref()
                        .is_some_and(|s| s.picked.contains(&n));
                    let frame = egui::Frame::new()
                        .fill(if on {
                            t.action_selected
                        } else {
                            egui::Color32::TRANSPARENT
                        })
                        .corner_radius(4)
                        .inner_margin(egui::Margin::symmetric(4, 2));
                    frame.show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal_top(|ui| {
                            let mut v = on;
                            let r = ui.checkbox(&mut v, "");
                            accessible_name(ui.ctx(), &r, &format!("Select message {}", n + 1));
                            if r.clicked() {
                                clicked = Some(n);
                            }
                            ui.vertical(|ui| {
                                if !user.is_empty() {
                                    let item = Item::User {
                                        text: user,
                                        queued: false,
                                        when: String::new(),
                                        turn: None,
                                    };
                                    chat_item(ui, &item, t, &none, &mut link, &who);
                                }
                                if !answer.is_empty() {
                                    let item = Item::Assistant {
                                        text: answer,
                                        when: String::new(),
                                    };
                                    chat_item(ui, &item, t, &none, &mut link, &who);
                                }
                            });
                        });
                    });
                    n += 1;
                }
                Block::Note(text) => {
                    chat_item(
                        ui,
                        &Item::Notice { text, error: false },
                        t,
                        &none,
                        &mut link,
                        &who,
                    );
                }
            }
        }
        if let Some(url) = link {
            self.open_target(&url, false);
        }
        if let (Some(c), Some(sel)) = (clicked, self.chat.select.as_mut()) {
            sel.confirm_delete = false;
            match sel.anchor.filter(|_| shift) {
                Some(a) => {
                    for i in a.min(c)..=a.max(c) {
                        sel.picked.insert(i);
                    }
                }
                None => {
                    if !sel.picked.remove(&c) {
                        sel.picked.insert(c);
                    }
                }
            }
            sel.anchor = Some(c);
        }
    }

    /// Above the message box while selecting: how many are ticked and what to do with them.
    fn select_bar(&mut self, ui: &mut Ui, t: &Tokens) {
        use crate::tree::Edit;
        use prism_core::topic_edit::{Block, Target};
        let Some(tp) = self.chat.topics.as_ref() else {
            self.chat.select = None;
            return;
        };
        let Some(sel) = self.chat.select.as_ref() else {
            return;
        };
        let picked: Vec<usize> = sel.picked.iter().copied().collect();
        let confirm = sel.confirm_delete;
        let chat = tp.index.chat.clone();
        let topic = tp.index.current.clone();
        let here = tp.index.current().label.clone();
        let topics: Vec<(String, String)> = tp
            .index
            .threads
            .iter()
            .filter(|th| th.id != topic && !th.label.is_empty())
            .map(|th| (th.id.clone(), th.label.clone()))
            .collect();
        let all = self
            .ws()
            .map(prism_core::topics::Index::all)
            .unwrap_or_default();
        let chat_names: Vec<String> = all.iter().map(|i| i.name()).collect();
        let topic_names: Vec<String> = tp.index.threads.iter().map(|th| th.label.clone()).collect();
        let chats: Vec<(String, String)> = all
            .into_iter()
            .filter(|i| i.chat != chat && i.threads.iter().any(|th| !th.messages.is_empty()))
            .map(|i| (i.chat.clone(), i.name()))
            .collect();
        // A name for a new topic or chat: the first ticked message's first words, unless a
        // chat or topic has that name already (the demo video showed two chats called "Let us
        // research TVs"); then the next ticked message's, else the name with a number.
        let users: Vec<String> = tp
            .blocks()
            .into_iter()
            .filter_map(|b| match b {
                Block::Turn { user, .. } => Some(user),
                Block::Note(_) => None,
            })
            .collect();
        let labels: Vec<String> = picked
            .iter()
            .filter_map(|&i| users.get(i))
            .map(|u| prism_core::topics::label_from(u))
            .filter(|l| !l.is_empty())
            .collect();
        let topic_name = fresh_name(&labels, &topic_names);
        let chat_name = fresh_name(&labels, &chat_names);
        let mut edit: Option<Target> = None;
        let mut ask_delete: Option<bool> = None;
        let n = picked.len();
        let what = if n == 1 { "message" } else { "messages" };
        egui::Frame::new()
            .fill(t.surface_app)
            .corner_radius(4)
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if n == 0 {
                        ui.label(
                            RichText::new("Tick messages to move or delete them. Shift+click ticks a range. Esc or Done selecting ends.")
                                .size(12.0)
                                .color(t.text_secondary),
                        );
                    } else if confirm {
                        ui.label(
                            RichText::new(format!("Delete {n} {what}? They leave this topic's file."))
                                .text_style(theme::dense())
                                .color(t.text_primary),
                        );
                        if danger_button(ui, "Delete messages").clicked() {
                            edit = Some(Target::Delete);
                        }
                        if button_compact(ui, "Keep them", true).clicked() {
                            ask_delete = Some(false);
                        }
                    } else {
                        ui.label(
                            RichText::new(format!("{n} {what} selected"))
                                .text_style(theme::dense())
                                .family(crate::fonts::semibold()),
                        );
                        let r = button_compact(ui, "Move to topic…", !topics.is_empty());
                        egui::Popup::menu(&r).show(|ui| {
                            for (id, label) in &topics {
                                if menu_item(ui, None, label, true).clicked() {
                                    edit = Some(Target::Topic {
                                        chat: chat.clone(),
                                        topic: id.clone(),
                                    });
                                    ui.close();
                                }
                            }
                        });
                        let r = button_compact(ui, "Move to chat…", !chats.is_empty());
                        egui::Popup::menu(&r).show(|ui| {
                            for (id, label) in &chats {
                                if menu_item(ui, None, label, true).clicked() {
                                    edit = Some(Target::NewTopic {
                                        chat: id.clone(),
                                        label: here.clone(),
                                    });
                                    ui.close();
                                }
                            }
                        });
                        if button_compact(ui, "New topic from these", true).clicked() {
                            edit = Some(Target::NewTopic {
                                chat: chat.clone(),
                                label: topic_name.clone(),
                            });
                        }
                        if button_compact(ui, "New chat from these", true).clicked() {
                            edit = Some(Target::NewChat {
                                label: chat_name.clone(),
                            });
                        }
                        if button_compact(ui, "Delete", true).clicked() {
                            ask_delete = Some(true);
                        }
                    }
                });
            });
        ui.add_space(4.0);
        if let (Some(a), Some(sel)) = (ask_delete, self.chat.select.as_mut()) {
            sel.confirm_delete = a;
        }
        if let Some(to) = edit {
            self.chat.select = None;
            self.topic_edit(Edit::Messages {
                chat,
                topic,
                picked,
                to,
            });
        }
    }

    /// Apply the card's answer.
    fn card_choose(&mut self, c: prism_core::topics::CardChoice) {
        self.chat.card = None;
        if let Some(r) = self.chat.topics.as_mut().and_then(|t| t.choose(c)) {
            self.topics_apply(r);
        }
    }

    /// The red Needs-you card of a sandbox that could not start (W11): the message was not run.
    /// "Run without it this once" lets the next call of this project go without it and sends the
    /// message again; "Cancel" leaves it unsent. Never run unsandboxed silently.
    fn sandbox_card(&mut self, ui: &mut Ui) {
        let Some(why) = self.chat.sandbox_card.clone() else {
            return;
        };
        let t = *theme::current(ui.ctx());
        let mut run = false;
        let mut cancel = false;
        egui::Frame::new()
            .fill(t.needs_you.bg)
            .stroke(egui::Stroke::new(1.0, t.needs_you.border))
            .corner_radius(theme::RADIUS_CARD)
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.horizontal(|ui| {
                    chip_icon(ui, Some(Icon::Error), "Needs you", &t.needs_you);
                    ui.add(
                        egui::Label::new(
                            RichText::new(prism_core::sandbox::unavailable_text(&why))
                                .color(t.text_primary),
                        )
                        .wrap(),
                    );
                });
                ui.label(
                    RichText::new("Your message was not run. Nothing runs without the sandbox unless you say so.")
                        .text_style(theme::dense())
                        .color(t.text_secondary),
                );
                ui.horizontal(|ui| {
                    if danger_button(ui, "Run without it this once").clicked() {
                        run = true;
                    }
                    if button(ui, "Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
        if run {
            self.chat.sandbox_card = None;
            if let Some(ws) = self.ws().cloned() {
                prism_core::sandbox::allow_bare_once(&ws);
            }
            match self.chat.last_sent.clone() {
                Some((prompt, opts)) => {
                    self.chat
                        .notice("Running this message without the sandbox, once.", true);
                    self.send_now_with(&prompt, opts);
                }
                None => self.chat.notice(
                    "Send your message again to run it without the sandbox.",
                    false,
                ),
            }
        }
        if cancel {
            self.chat.sandbox_card = None;
            self.chat
                .notice("Cancelled. The message was not run.", false);
        }
    }

    /// The topic card: a small framed multiple choice above the message box while an offer
    /// waits. Numbers or arrows pick a line, Space ticks, Enter goes on, Esc keeps it here; the
    /// keys are the card's only while the message box is empty (typing is never blocked, and a
    /// new message keeps the waiting one in the current topic).
    fn topic_card(&mut self, ui: &mut Ui) {
        use prism_core::topics::{CardChoice, CardForm, CardRow};
        let Some(card) = self.chat.topics.as_ref().and_then(|t| t.card()) else {
            self.chat.card = None;
            return;
        };
        let t = *theme::current(ui.ctx());
        let key = format!("{}|{}", card.why, card.suggested);
        if self.chat.card.as_ref().is_none_or(|c| c.key != key) {
            self.chat.card = Some(CardForm::new(&card));
        }
        let name_id = egui::Id::new("topic_card_name");
        let name_focus = ui.memory(|m| m.has_focus(name_id));
        let mut go: Option<CardChoice> = None;
        {
            let ui_state = self.chat.card.as_mut().unwrap();
            let rows = ui_state.rows(&card);
            ui_state.sel = ui_state.sel.min(rows.len() - 1);
            if self.chat.input.trim().is_empty() && !name_focus {
                let numbered: Vec<usize> = rows
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| !matches!(r, CardRow::Bring(..) | CardRow::BringAll))
                    .map(|(i, _)| i)
                    .collect();
                ui.input_mut(|i| {
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                        ui_state.sel = (ui_state.sel + 1).min(rows.len() - 1);
                    }
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                        ui_state.sel = ui_state.sel.saturating_sub(1);
                    }
                    let digits = [
                        egui::Key::Num1,
                        egui::Key::Num2,
                        egui::Key::Num3,
                        egui::Key::Num4,
                        egui::Key::Num5,
                    ];
                    for (n, k) in digits.iter().enumerate() {
                        if i.consume_key(egui::Modifiers::NONE, *k) {
                            if let Some(at) = numbered.get(n) {
                                ui_state.sel = *at;
                            }
                        }
                    }
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::Space) {
                        match &rows[ui_state.sel] {
                            CardRow::Bring(id, ..) => {
                                if !ui_state.bring.remove(id) {
                                    ui_state.bring.insert(id.clone());
                                }
                            }
                            CardRow::BringAll => {
                                if ui_state.bring.len() == card.topics.len() {
                                    ui_state.bring.clear();
                                } else {
                                    ui_state.bring =
                                        card.topics.iter().map(|t| t.id.clone()).collect();
                                }
                            }
                            _ => {}
                        }
                    }
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                        go = Some(CardChoice::Keep);
                    }
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::Enter) {
                        go = ui_state.choice(&rows[ui_state.sel]);
                    }
                });
                // The input must not see the digits or the space just taken.
                ui.input_mut(|i| {
                    i.events.retain(|e| {
                        !matches!(e, egui::Event::Text(t) if t == " " || (t.len() == 1 && t.chars().all(|c| ('1'..='5').contains(&c))))
                    })
                });
            }
        }
        let ui_state = self.chat.card.as_mut().unwrap();
        let rows = ui_state.rows(&card);
        let resp = egui::Frame::new()
            .fill(t.surface_raised)
            .stroke(egui::Stroke::new(1.0, t.border_strong))
            .corner_radius(theme::RADIUS_CARD)
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(RichText::new(&card.why).text_style(theme::label()));
                ui.label(
                    RichText::new(format!("Your message: {}", crate::fmt::clip(&card.message, 120)))
                        .color(t.text_secondary),
                );
                let mut n = 0;
                for (i, row) in rows.iter().enumerate() {
                    let on = ui_state.sel == i;
                    let numbered = !matches!(row, CardRow::Bring(..) | CardRow::BringAll);
                    if numbered {
                        n += 1;
                    }
                    let r = match row {
                        CardRow::Keep => ui.selectable_label(
                            on,
                            format!("{n}. Keep it in \"{}\"", card.current),
                        ),
                        CardRow::Move(_, label) => ui.selectable_label(
                            on,
                            format!("{n}. Move it to \"{label}\""),
                        ),
                        CardRow::New => {
                            ui.horizontal(|ui| {
                                let r = ui.selectable_label(
                                    on,
                                    format!("{n}. Start a new topic:"),
                                );
                                let f = ui.add(
                                    egui::TextEdit::singleline(&mut ui_state.name)
                                        .id(name_id)
                                        .desired_width(260.0)
                                        .hint_text("Topic name"),
                                );
                                accessible_name(ui.ctx(), &f, "New topic name");
                                if f.gained_focus() || f.changed() {
                                    ui_state.sel = i;
                                }
                                if f.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                    go = ui_state.choice(&CardRow::New);
                                }
                                r
                            })
                            .inner
                        }
                        CardRow::BringAll => {
                            let all = ui_state.bring.len() == card.topics.len();
                            let mut v = all;
                            let r = ui
                                .horizontal(|ui| {
                                    ui.add_space(24.0);
                                    let r = ui.checkbox(&mut v, "Bring along (with the new topic): all / none");
                                    if on {
                                        ui.label(RichText::new("(Space ticks)").size(12.0).color(t.accent_fg));
                                    }
                                    r
                                })
                                .inner;
                            if r.changed() {
                                if v {
                                    ui_state.bring =
                                        card.topics.iter().map(|t| t.id.clone()).collect();
                                } else {
                                    ui_state.bring.clear();
                                }
                                ui_state.sel = i;
                            }
                            r
                        }
                        CardRow::Bring(id, label, brief) => {
                            let mut v = ui_state.bring.contains(id);
                            let r = ui
                                .horizontal(|ui| {
                                    ui.add_space(40.0);
                                    let r = ui.checkbox(&mut v, label.as_str());
                                    if !brief.is_empty() {
                                        ui.label(
                                            RichText::new(crate::fmt::clip(brief, 70))
                                                .size(12.0)
                                                .color(t.text_secondary),
                                        );
                                    }
                                    if on {
                                        ui.label(RichText::new("(Space ticks)").size(12.0).color(t.accent_fg));
                                    }
                                    r
                                })
                                .inner;
                            if r.changed() {
                                if v {
                                    ui_state.bring.insert(id.clone());
                                } else {
                                    ui_state.bring.remove(id);
                                }
                                ui_state.sel = i;
                            }
                            r
                        }
                        CardRow::Other => {
                            ui.horizontal(|ui| {
                                let r = ui.selectable_label(on, format!("{n}. Other topic:"));
                                let shown = ui_state
                                    .other
                                    .as_ref()
                                    .and_then(|id| card.topics.iter().find(|t| &t.id == id))
                                    .map_or("Choose…".to_string(), |t| t.label.clone());
                                let cb = dropdown(ui, None, &shown, "Other topic", false);
                                egui::Popup::menu(&cb).show(|ui| {
                                    for o in CardForm::others(&card) {
                                        let is = ui_state.other.as_deref() == Some(&o.id);
                                        let r = menu_item(ui, is.then_some(Icon::Check), &o.label, true);
                                        let name = format!("Pick topic {}", o.label);
                                        r.widget_info(move || {
                                            egui::WidgetInfo::labeled(
                                                egui::WidgetType::Button,
                                                true,
                                                name.clone(),
                                            )
                                        });
                                        if r.clicked() {
                                            ui_state.other = Some(o.id.clone());
                                            ui_state.sel = i;
                                            ui.close();
                                        }
                                    }
                                });
                                r
                            })
                            .inner
                        }
                    };
                    if r.clicked() {
                        ui_state.sel = i;
                    }
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let ok = ui_state.choice(&rows[ui_state.sel.min(rows.len() - 1)]);
                    if primary_button_enabled(ui, "Go on", ok.is_some()).clicked() {
                        go = ok;
                    }
                    if quiet_button(ui, "Keep it here").clicked() {
                        go = Some(CardChoice::Keep);
                    }
                    ui.label(
                        RichText::new(format!(
                            "1-{} or the arrow keys choose · Space ticks · Enter goes on · Esc keeps it here",
                            rows.iter()
                                .filter(|r| !matches!(r, CardRow::Bring(..) | CardRow::BringAll))
                                .count()
                        ))
                        .size(12.0)
                        .color(t.text_secondary),
                    );
                });
                ui.label(RichText::new(&card.hint).size(12.0).color(t.text_secondary));
            });
        accessible_name(ui.ctx(), &resp.response, "Topic card");
        if let Some(c) = go {
            self.card_choose(c);
        }
    }

    /// The topic selector (Auto first, then each topic).
    fn topic_bar(&mut self, ui: &mut Ui) {
        let Some(t) = self.chat.topics.as_ref() else {
            return;
        };
        let rows = t.selector();
        let choices = t.offer_choices().filter(|_| t.card().is_none());
        let now = t.index.current().label.clone();
        let mut line: Option<String> = None;
        let mut select_toggle = false;
        // What each topic holds, for the rows: "4 messages · 2 h ago".
        let now_s = prism_core::detached::now();
        let details: Vec<String> = t
            .index
            .threads
            .iter()
            .map(|th| {
                let n = th.turns.max(th.messages.len());
                format!(
                    "{n} message{} · {}",
                    if n == 1 { "" } else { "s" },
                    crate::fmt::ago(now_s, th.last_used)
                )
            })
            .collect();
        let also: Vec<String> = self
            .chat
            .forced
            .iter()
            .map(|(n, _)| context_name(n))
            .collect();
        ui.horizontal_wrapped(|ui| {
            let auto = rows.first().is_some_and(|r| r.3);
            let shown = rows
                .iter()
                .find(|r| r.3)
                .map(|r| r.1.clone())
                .unwrap_or_default();
            let text = if !auto {
                format!("Topic: {shown}")
            } else if now.is_empty() {
                "Topic: Auto".to_string()
            } else {
                format!("Topic: Auto ({now})")
            };
            // T-05: a chosen topic is a mode, so it looks like one (lock, accent) and has its
            // way back next to it; the list opens upward, clear of the status bar.
            let r = dropdown(
                ui,
                (!auto).then_some(Icon::Lock),
                &text,
                "Topic selector",
                !auto,
            );
            egui::Popup::menu(&r)
                .align(egui::RectAlign::TOP_START)
                .width(320.0)
                .show(|ui| {
                    ui.set_min_width(320.0);
                    for (key, label, _, on) in &rows {
                        let detail = key
                            .parse::<usize>()
                            .ok()
                            .and_then(|n| details.get(n - 1))
                            .map_or("", String::as_str);
                        let icon = on.then_some(Icon::Check);
                        if menu_item_key(ui, icon, label, detail, true).clicked() {
                            line = Some(format!("/topic {key}"));
                            ui.close();
                        }
                    }
                });
            if !auto
                && icons::icon_button_sized(ui, Icon::Close, "Back to Auto", 14.0, 28.0)
                    .on_hover_text("Back to Auto: Prism picks the topic for each message")
                    .clicked()
            {
                line = Some("/topic auto".to_string());
            }
            let selecting = self.chat.select.is_some();
            let can = !self.chat.busy
                && t.blocks()
                    .iter()
                    .any(|b| matches!(b, prism_core::topic_edit::Block::Turn { .. }));
            let label = if selecting {
                "Done selecting"
            } else {
                "Select"
            };
            let r = button_compact(ui, label, can || selecting).on_hover_text(
                "Tick messages to move them to another topic or chat, or delete them",
            );
            if r.clicked() {
                select_toggle = true;
            }
            match &choices {
                Some(c) if !c.is_empty() => {
                    for (answer, label) in c {
                        if button_compact(ui, label, true).clicked() {
                            line = Some(format!("\u{1}{answer}"));
                        }
                    }
                }
                Some(_) => help(ui, "Type the numbers (1,3), all or none."),
                None => {}
            }
            // In the row, so the message box does not jump when something is added (C-07).
            if !also.is_empty() {
                ui.label(
                    RichText::new(format!("Claude will also read: {}", also.join(", ")))
                        .size(12.0)
                        .color(theme::current(ui.ctx()).text_secondary),
                );
            }
        });
        if select_toggle {
            self.chat.select = match self.chat.select {
                Some(_) => None,
                None => Some(Selection::default()),
            };
        }
        if let Some(l) = line {
            // A leading marker means an answer to the offer (it may be empty).
            match l.strip_prefix('\u{1}') {
                Some(answer) => {
                    self.topics_line(answer);
                }
                None => {
                    self.topics_line(&l);
                }
            }
        }
    }

    fn chat_input(&mut self, ui: &mut Ui) {
        let who = self.answering();
        let t = *theme::current(ui.ctx());
        self.switch_card(ui);
        self.gates_card(ui);
        self.sandbox_card(ui);
        self.action_cards(ui);
        self.topic_card(ui);
        if self.chat.select.is_some() {
            self.select_bar(ui, &t);
        }
        self.topic_bar(ui);
        self.edit_bar(ui);
        let id = ui.id().with("chat_input_field");
        let ctx = ui.ctx().clone();
        let focused = ctx.memory(|m| m.has_focus(id));
        let mut send = false;
        let popup = self.slash_popup(ui, id, focused);
        if focused {
            // Enter sends; Shift+Enter (the field's own return key) and Ctrl+J add a line.
            let plain_enter = ctx.input(|i| {
                i.events.iter().any(|e| {
                    matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. }
                        if !modifiers.shift && !modifiers.ctrl && !modifiers.alt && !modifiers.command)
                })
            });
            if plain_enter
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
            {
                send = true;
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::J)) {
                insert_newline(&ctx, id, &mut self.chat.input);
            }
        }
        let rows = self.chat.input.lines().count().clamp(2, 8);
        let frame_h = (rows as f32) * 18.0 + 16.0;
        let w = ui.available_width();
        let r = ui
            .allocate_ui_with_layout(egui::vec2(w, frame_h), Layout::top_down(Align::Min), |ui| {
                ui.add_sized(
                    [w, frame_h],
                    egui::TextEdit::multiline(&mut self.chat.input)
                        .id(id)
                        // While the command popup is open, Tab completes instead of moving on.
                        .lock_focus(popup)
                        .hint_text(format!("Ask {who}, or type / for commands"))
                        .font(theme::input())
                        .margin(egui::Margin {
                            left: 8,
                            right: 48,
                            top: 8,
                            bottom: 8,
                        })
                        .desired_rows(2)
                        .return_key(Some(egui::KeyboardShortcut::new(
                            egui::Modifiers::SHIFT,
                            egui::Key::Enter,
                        ))),
                )
            })
            .inner;
        accessible_name(&ctx, &r, "Message");
        if popup && r.has_focus() {
            // Esc closes the popup and the box keeps the keyboard (egui would let go of it).
            ctx.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                )
            });
        }
        if self.chat.focus_input {
            r.request_focus();
            self.chat.focus_input = false;
        }
        // The Send button lives inside the field's right end.
        let btn = Rect::from_min_size(
            Pos2::new(r.rect.max.x - 40.0, r.rect.max.y - 40.0),
            Vec2::splat(32.0),
        );
        // C-07: while Claude works and nothing is typed, the button is Stop (the same question
        // as the status row's Stop); with text it sends, and the message is queued.
        let can = !self.chat.input.trim().is_empty();
        let stop = self.chat.busy && !can;
        let br = ui.interact(
            btn,
            id.with("send"),
            if can || stop {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        if can {
            let fill = if br.hovered() {
                t.primary_hover
            } else {
                t.primary
            };
            ui.painter().rect_filled(btn, 4, fill);
        } else {
            let fill = if stop && br.hovered() {
                t.action_hover
            } else {
                t.surface_paper
            };
            ui.painter().rect(
                btn,
                4,
                fill,
                egui::Stroke::new(1.0, t.border_control),
                egui::StrokeKind::Inside,
            );
        }
        icons::paint(
            ui,
            if stop { Icon::Stop } else { Icon::Send },
            Rect::from_center_size(btn.center(), Vec2::splat(18.0)),
            if can {
                t.primary_contrast
            } else if stop {
                t.text_primary
            } else {
                t.text_disabled
            },
        );
        let name = if stop {
            format!("Stop {who}")
        } else {
            "Send".to_string()
        };
        br.widget_info(move || {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, can || stop, name.clone())
        });
        let br = br.on_hover_text(if stop {
            format!("Stop {who}…")
        } else {
            "Send (Enter)".to_string()
        });
        if br.clicked() {
            if stop {
                self.chat.dialog = ChatDialog::Stop;
            } else {
                send = true;
            }
        }
        if send {
            self.submit_chat();
        }
        if self.chat.busy {
            let quiet = self.chat.last_event.map_or(0, |t| t.elapsed().as_secs());
            if quiet >= QUIET_SECS {
                help(
                    ui,
                    &format!("Nothing back for {quiet} seconds. {who} may still be thinking; Stop ends this answer."),
                );
            } else {
                help(
                    ui,
                    &format!("{who} is working. What you send is read at the next step."),
                );
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
        } else {
            help(ui, "Enter sends. Shift+Enter or Ctrl+J adds a line.");
        }
        ui.horizontal(|ui| {
            self.mode_chip(ui);
        });
        self.model_chip(ui);
    }

    /// The command popup: while the message starts with `/` and has no space yet, the commands
    /// grouped by category and filtered by what is typed. Up and Down choose, Tab or Enter
    /// completes (Enter sends a complete command that takes nothing), a click completes.
    /// The command popup over the box while a `/name` is typed. True when it shows.
    fn slash_popup(&mut self, ui: &mut Ui, id: egui::Id, focused: bool) -> bool {
        let typed = self.chat.input.clone();
        if !typed.starts_with('/') || typed.contains(char::is_whitespace) {
            self.chat.slash_sel = 0;
            self.chat.slash_closed = None;
            return false;
        }
        if self.chat.slash_closed.as_ref() == Some(&typed) {
            return false;
        }
        self.chat.slash_closed = None;
        if focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.chat.slash_closed = Some(typed);
            return false;
        }
        let cmds = prism_core::slash::all(self.ws());
        let list: Vec<prism_core::slash::Command> = prism_core::slash::matching(&cmds, &typed)
            .into_iter()
            .cloned()
            .collect();
        if list.is_empty() {
            return false;
        }
        let n = list.len();
        self.chat.slash_sel = self.chat.slash_sel.min(n - 1);
        let mut pick: Option<usize> = None;
        if focused {
            let exact = list
                .iter()
                // A command whose arguments are all optional (`[turn]`) goes as it is too.
                .any(|c| {
                    typed == format!("/{}", c.name)
                        && (c.args.is_empty() || c.args.starts_with('['))
                })
            // An old name typed in full is sent as it is.
            || prism_core::slash::all(None)
                .iter()
                .any(|c| c.old.contains(&typed));
            ui.input_mut(|i| {
                if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                    self.chat.slash_sel = (self.chat.slash_sel + 1).min(n - 1);
                }
                if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                    self.chat.slash_sel = self.chat.slash_sel.saturating_sub(1);
                }
                if i.consume_key(egui::Modifiers::NONE, egui::Key::Tab)
                    || (!exact && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
                {
                    pick = Some(self.chat.slash_sel);
                }
            });
        }
        let t = *theme::current(ui.ctx());
        egui::Frame::new()
            .fill(t.surface_raised)
            .stroke(egui::Stroke::new(1.0, t.border_strong))
            .corner_radius(theme::RADIUS_CARD)
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.0;
                egui::ScrollArea::vertical()
                    .max_height(220.0)
                    .show(ui, |ui| {
                        let mut last = String::new();
                        for (i, c) in list.iter().enumerate() {
                            let cat = c.category().to_string();
                            if cat != last && !cat.is_empty() {
                                ui.label(RichText::new(&cat).size(12.0).color(t.text_secondary));
                                last = cat;
                            }
                            let args = if c.args.is_empty() {
                                String::new()
                            } else {
                                format!(" {}", c.args)
                            };
                            let on = i == self.chat.slash_sel;
                            let r =
                                ui.selectable_label(on, format!("/{}{args}   {}", c.name, c.about));
                            accessible_name(ui.ctx(), &r, &format!("Command /{}", c.name));
                            if on {
                                r.scroll_to_me(None);
                            }
                            if r.clicked() {
                                pick = Some(i);
                            }
                        }
                    });
                ui.label(
                    RichText::new("Up and Down choose · Tab or Enter completes")
                        .size(12.0)
                        .color(t.text_secondary),
                );
            });
        if let Some(i) = pick {
            self.chat.input = prism_core::slash::completion(&list[i]);
            self.chat.slash_sel = 0;
            // The caret goes to the end of the completed name.
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            let end = egui::text::CCursor::new(self.chat.input.chars().count());
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(end)));
            state.store(ui.ctx(), id);
            // After the field is drawn (Tab would move the focus on otherwise).
            self.chat.focus_input = true;
        }
        true
    }

    pub(crate) fn chat_dialogs(&mut self, ctx: &egui::Context) {
        match &mut self.chat.dialog {
            ChatDialog::None => {}
            ChatDialog::Stop => {
                let mut choice = None;
                let out = dialog(
                    ctx,
                    "stop_dialog",
                    420.0,
                    "Stop Claude?",
                    |ui| {
                        help(ui, "It will stop what it is doing now. Anything it already changed stays as it is.");
                    },
                    |ui| {
                        if danger_button(ui, "Stop").clicked() {
                            choice = Some(true);
                        }
                        if dialog_default(button(ui, "Keep going")).clicked() {
                            choice = Some(false);
                        }
                    },
                );
                if out.closed {
                    choice = Some(false);
                }
                match choice {
                    Some(true) => {
                        self.chat.dialog = ChatDialog::None;
                        self.stop_chat();
                    }
                    Some(false) => self.chat.dialog = ChatDialog::None,
                    None => {}
                }
            }
            ChatDialog::Remember(text) => {
                let mut choice = None;
                let out = dialog_with(
                    ctx,
                    "remember_dialog",
                    420.0,
                    "Remember something",
                    |ui, part| {
                        if part == Part::Body {
                            help(ui, "A short fact about your project. It is added to every new conversation.");
                            ui.add_space(4.0);
                            let r = field(
                                ui,
                                "What to remember",
                                text,
                                "For example: we use tabs, not spaces",
                            );
                            // Enter saves (B-06), as the button does.
                            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if enter && (r.lost_focus() || r.has_focus()) && !text.trim().is_empty()
                            {
                                choice = Some(true);
                            }
                            r.request_focus();
                        } else {
                            if primary_button_enabled(ui, "Remember", !text.trim().is_empty())
                                .clicked()
                            {
                                choice = Some(true);
                            }
                            if button(ui, "Cancel").clicked() {
                                choice = Some(false);
                            }
                        }
                    },
                );
                // A stray click behind the dialog keeps what was typed; Esc and Cancel close it.
                let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
                if out.closed && choice.is_none() && (esc || text.trim().is_empty()) {
                    choice = Some(false);
                }
                if let Some(ok) = choice {
                    let fact = std::mem::take(text);
                    self.chat.dialog = ChatDialog::None;
                    if ok {
                        self.remember(&fact);
                    }
                }
            }
            ChatDialog::AddContext(list) => {
                let mut pick: Option<Option<String>> = None;
                let t = *theme::current(ctx);
                let out = dialog_with(
                    ctx,
                    "context_dialog",
                    420.0,
                    "Add context to your next message",
                    |ui, part| {
                        if part == Part::Body {
                            help(
                                ui,
                                "Pick something for Claude to read along with your next message.",
                            );
                            egui::ScrollArea::vertical()
                                .max_height(260.0)
                                .show(ui, |ui| {
                                    for (name, desc) in list.iter() {
                                        if named(
                                            quiet_button(ui, &context_name(name)),
                                            name.as_str(),
                                        )
                                        .on_hover_text(desc.as_str())
                                        .clicked()
                                        {
                                            pick = Some(Some(name.clone()));
                                        }
                                        ui.label(
                                            RichText::new(crate::fmt::clip(desc, 70))
                                                .size(12.0)
                                                .color(t.text_secondary),
                                        );
                                    }
                                });
                        } else if button(ui, "Cancel").clicked() {
                            pick = Some(None);
                        }
                    },
                );
                if out.closed {
                    pick = Some(None);
                }
                if let Some(p) = pick {
                    self.chat.dialog = ChatDialog::None;
                    if let Some(name) = p {
                        self.add_context(&name);
                    }
                }
            }
        }
    }
}

/// A context item in words (X-02): "memory" is "Rules we keep", "design:ui" is "Design guide:
/// ui", and so on; the slug never shows.
pub(crate) fn context_name(item: &str) -> String {
    match item.split_once(':') {
        None if item == "memory" => "Rules we keep".into(),
        None if item == "topics" => "Topics of other chats".into(),
        Some(("design", n)) => format!("Design guide: {n}"),
        Some(("skill", n)) => format!("Skill: {n}"),
        Some(("rules", n)) => format!("Project rules ({n})"),
        Some(("mcp", n)) => format!("Extra tool: {n}"),
        _ => item.to_string(),
    }
}

/// The first of `labels` that is not `taken`; else the first with the lowest free number
/// ("Garden 2").
fn fresh_name(labels: &[String], taken: &[String]) -> String {
    if let Some(l) = labels.iter().find(|l| !taken.contains(l)) {
        return l.clone();
    }
    let Some(base) = labels.first().cloned() else {
        return String::new();
    };
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|l| !taken.contains(l))
        .unwrap_or(base)
}

fn clock() -> String {
    prism_core::text::local_clock_now()
}

/// Insert a line break at the caret (Ctrl+J).
fn insert_newline(ctx: &egui::Context, id: egui::Id, text: &mut String) {
    let chars = text.chars().count();
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    let at = state
        .cursor
        .char_range()
        .map_or(chars, |r| usize::from(r.primary.index).min(chars));
    let byte = text.char_indices().nth(at).map_or(text.len(), |(b, _)| b);
    text.insert(byte, '\n');
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(at + 1),
        )));
    state.store(ctx, id);
}

/// A notice across the view (X-04): neutral, since yellow means "running"; it takes its own
/// height, so nothing sits under it.
fn theme_banner(ui: &mut Ui, t: &theme::Tokens, text: &str, buttons: impl FnOnce(&mut Ui)) {
    crate::app::theme_frame(&t.waiting).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            icons::icon_colored(ui, Icon::Info, 16.0, t.text_secondary);
            ui.label(
                RichText::new(text)
                    .text_style(theme::dense())
                    .color(t.text_primary),
            );
            buttons(ui);
        });
    });
    ui.add_space(theme::S2);
}

fn text_for_router(prompt: &str) -> String {
    prompt
        .rsplit("</context>\n\n")
        .next()
        .unwrap_or(prompt)
        .to_string()
}

/// One row of the transcript. Returns a tool id when its row was clicked (open/close).
/// A topic file's blocks as the conversation shows them: messages, answers, and the one-line
/// notes where messages moved or were deleted.
/// The key the chat's mode and checkpoints are kept under: its topics' chat, else the window's.
fn mode_key(c: &ChatState) -> String {
    c.topics
        .as_ref()
        .map(|t| t.index.chat.clone())
        .filter(|k| !k.is_empty())
        .unwrap_or_else(|| "window".into())
}

/// A past turn's row, from its tool lines (name, what it did).
fn saved_row(id: &str, tools: &[(String, String)], checkpoint: Option<String>) -> Item {
    let items = tools
        .iter()
        .enumerate()
        .map(|(i, (name, what))| Item::Tool {
            id: format!("{id}-{i}"),
            name: name.clone(),
            input: what.clone(),
            result: Some((false, String::new(), 0)),
        })
        .collect();
    Item::Activity {
        id: id.to_string(),
        summary: words::activity(tools.iter().map(|(n, _)| n.as_str()), false),
        items,
        review: None,
        checkpoint,
    }
}

fn activity_row(c: &mut ChatState, tools: &[(String, String)], checkpoint: Option<String>) -> Item {
    let id = c.row_id("turn");
    saved_row(&id, tools, checkpoint)
}

fn items_from_blocks(
    blocks: Vec<prism_core::topic_edit::Block>,
    topic: &str,
    can_undo: impl Fn(&str) -> bool,
) -> Vec<Item> {
    use prism_core::topic_edit::Block;
    let mut out = Vec::new();
    let mut n = 0;
    for b in blocks {
        match b {
            Block::Turn { user, answer, meta } => {
                let turn = Some((topic.to_string(), n));
                n += 1;
                // Times, cost and tool rows when a window kept them (C-12).
                let meta = prism_core::topic_edit::TurnMeta::parse(&meta);
                let clock_at = |secs: u64| {
                    prism_core::text::local_iso(secs)
                        .get(11..16)
                        .unwrap_or("")
                        .to_string()
                };
                let (asked, at) = meta.as_ref().map_or((String::new(), String::new()), |m| {
                    (clock_at(m.asked), clock_at(m.at))
                });
                if !user.is_empty() {
                    out.push(Item::User {
                        text: user,
                        queued: false,
                        when: asked,
                        turn,
                    });
                }
                // What the turn did, as its one row (Undo while it can be undone).
                if let Some(m) = meta.as_ref().filter(|m| !m.tools.is_empty()) {
                    let n = out.len();
                    let checkpoint = m.checkpoint.clone().filter(|id| can_undo(id));
                    out.push(saved_row(&format!("saved-{n}"), &m.tools, checkpoint));
                }
                if !answer.is_empty() {
                    out.push(Item::Assistant {
                        text: answer,
                        when: at,
                    });
                }
                if let Some(m) = meta.filter(|m| m.input_tokens + m.output_tokens > 0) {
                    out.push(Item::Cost {
                        model: String::new(),
                        cost: fmt::usd(m.cost_usd),
                        detail: format!(
                            "{} in · {} out tokens",
                            fmt::thousands(m.input_tokens),
                            fmt::thousands(m.output_tokens)
                        ),
                    });
                }
            }
            Block::Note(text) => out.push(Item::Notice { text, error: false }),
        }
    }
    out
}

fn chat_item(
    ui: &mut Ui,
    item: &Item,
    t: &Tokens,
    open: &HashSet<String>,
    link: &mut Option<String>,
    who: &str,
) -> Option<String> {
    match item {
        Item::User {
            text, queued, when, ..
        } => {
            let rule_x = ui.cursor().min.x;
            let top = ui.cursor().min.y;
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.add_space(8.0);
                icons::icon_colored(ui, Icon::Person, 14.0, t.text_secondary);
                ui.label(
                    RichText::new("You")
                        .size(12.0)
                        .family(crate::fonts::semibold())
                        .color(t.text_secondary),
                );
                ui.label(RichText::new(when).size(12.0).color(t.text_secondary));
            });
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.set_max_width(theme::READING_WIDTH);
                    ui.add(
                        egui::Label::new(RichText::new(text.as_str()).text_style(theme::dense()))
                            .wrap(),
                    );
                });
            });
            if *queued {
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Queued – read at the next step")
                            .size(12.0)
                            .color(t.text_secondary),
                    );
                });
            }
            let bottom = ui.cursor().min.y;
            ui.painter().rect_filled(
                Rect::from_min_max(
                    Pos2::new(rule_x, top + 6.0),
                    Pos2::new(rule_x + 2.0, bottom),
                ),
                0,
                t.accent_fg,
            );
            ui.add_space(8.0);
            None
        }
        Item::Assistant { text, when } => {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.add_space(8.0);
                icons::icon_colored(ui, Icon::Robot, 14.0, t.text_secondary);
                ui.label(
                    RichText::new(who)
                        .size(12.0)
                        .family(crate::fonts::semibold())
                        .color(t.text_secondary),
                );
                ui.label(RichText::new(when).size(12.0).color(t.text_secondary));
            });
            ui.horizontal_top(|ui| {
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    if let Some(url) = crate::markdown::show(ui, text, t) {
                        *link = Some(url);
                    }
                });
            });
            ui.add_space(6.0);
            None
        }
        Item::Cost {
            cost,
            detail,
            model,
        } => {
            // Under the answer it belongs to, not at the far edge of a wide window.
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                if !model.is_empty() {
                    ui.label(RichText::new(model).size(12.0).color(t.text_secondary));
                }
                ui.label(RichText::new(cost).size(12.0).color(t.text_secondary))
                    .on_hover_text(detail.as_str());
            });
            ui.add_space(6.0);
            None
        }
        Item::Tool {
            id,
            name,
            input,
            result,
        } => {
            let summary = tool_summary(name, input);
            let is_open = open.contains(id);
            let (rect, r) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), Sense::click());
            if r.hovered() {
                ui.painter().rect_filled(rect, 4, t.action_hover);
            }
            let mut x = rect.min.x + 4.0;
            icons::paint(
                ui,
                if is_open {
                    Icon::ExpandMore
                } else {
                    Icon::ChevronRight
                },
                Rect::from_center_size(Pos2::new(x + 8.0, rect.center().y), Vec2::splat(16.0)),
                t.text_secondary,
            );
            x += 20.0;
            icons::paint(
                ui,
                tool_icon(name),
                Rect::from_center_size(Pos2::new(x + 8.0, rect.center().y), Vec2::splat(16.0)),
                t.text_primary,
            );
            x += 22.0;
            let g = ui.painter().layout_no_wrap(
                tool_label(name).to_string(),
                egui::FontId::new(12.0, crate::fonts::semibold()),
                t.text_primary,
            );
            let gw = g.size().x;
            ui.painter().galley(
                Pos2::new(x, rect.center().y - g.size().y / 2.0),
                g,
                t.text_primary,
            );
            x += gw + 8.0;
            // Status at the right.
            let (word, col, icon) = match result {
                None => ("Running", t.running.fg, Icon::Running),
                Some((true, ..)) => ("Failed", t.error.fg, Icon::Error),
                Some(_) => ("Done", t.ok.fg, Icon::CheckCircle),
            };
            let sg = ui.painter().layout_no_wrap(
                word.to_string(),
                egui::FontId::new(12.0, egui::FontFamily::Proportional),
                col,
            );
            let sw = sg.size().x;
            ui.painter().galley(
                Pos2::new(rect.max.x - 8.0 - sw, rect.center().y - sg.size().y / 2.0),
                sg,
                col,
            );
            icons::paint(
                ui,
                icon,
                Rect::from_center_size(
                    Pos2::new(rect.max.x - 8.0 - sw - 10.0, rect.center().y),
                    Vec2::splat(14.0),
                ),
                col,
            );
            let _ = x;
            let label = format!("{}: {summary}", tool_label(name));
            r.widget_info(move || {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label.clone())
            });
            if is_open {
                egui::Frame::new()
                    .fill(t.surface_sunken)
                    .corner_radius(4)
                    .inner_margin(8)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .max_height(240.0)
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("Command")
                                        .size(12.0)
                                        .family(crate::fonts::semibold())
                                        .color(t.text_secondary),
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&summary)
                                            .text_style(egui::TextStyle::Monospace),
                                    )
                                    .wrap(),
                                );
                                match result {
                                    Some((err, preview, chars)) => {
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new(if *err {
                                                "It failed"
                                            } else {
                                                "Result"
                                            })
                                            .size(12.0)
                                            .family(crate::fonts::semibold())
                                            .color(t.text_secondary),
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(fmt::clip(preview, 600))
                                                    .text_style(egui::TextStyle::Monospace),
                                            )
                                            .wrap(),
                                        );
                                        if *chars > preview.chars().count() {
                                            help(
                                                ui,
                                                &format!(
                                                    "{} characters in all",
                                                    fmt::thousands(*chars as u64)
                                                ),
                                            );
                                        }
                                    }
                                    None => help(ui, "Still running…"),
                                }
                            });
                    });
            }
            r.clicked().then(|| id.clone())
        }
        Item::Thinking { id, text, done } => {
            // Live: open with the newest lines; done: one row that opens.
            let is_open = !*done || open.contains(id);
            let title = if *done { "Thought" } else { "Thinking" };
            let r = fold_row(ui, t, is_open, Icon::Lightbulb, title, !*done);
            if is_open && !text.is_empty() {
                egui::Frame::new()
                    .fill(t.surface_sunken)
                    .corner_radius(4)
                    .inner_margin(8)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt(("think", id.as_str()))
                            .max_height(200.0)
                            .stick_to_bottom(!*done)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(text.as_str())
                                            .text_style(theme::dense())
                                            .color(t.text_secondary),
                                    )
                                    .wrap(),
                                );
                            });
                    });
            }
            (*done && r.clicked()).then(|| id.clone())
        }
        Item::Activity {
            id,
            summary,
            items,
            checkpoint,
            review,
        } => {
            let is_open = open.contains(id);
            let mut out = None;
            ui.horizontal_wrapped(|ui| {
                let reserve = if checkpoint.is_some() { 280.0 } else { 0.0 };
                let w = ui.available_width() - reserve;
                let r = ui
                    .allocate_ui(egui::vec2(w.max(152.0), 28.0), |ui| {
                        ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
                        fold_row(ui, t, is_open, Icon::CheckCircle, summary, false)
                    })
                    .inner;
                if r.clicked() {
                    out = Some(id.clone());
                }
                if let Some(cp) = checkpoint {
                    review::controls(ui, &r, cp, review.is_some(), &mut out);
                }
            });
            if let Some(view) = review {
                ui.push_id(id, |ui| view.show(ui, t));
            }
            if is_open {
                ui.horizontal(|ui| {
                    ui.add_space(16.0);
                    ui.vertical(|ui| {
                        for i in items {
                            if let Some(t_id) = chat_item(ui, i, t, open, link, who) {
                                out = Some(t_id);
                            }
                        }
                    });
                });
            }
            out
        }
        Item::Divider(text) => {
            ui.add_space(6.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(text.as_str())
                        .size(12.0)
                        .color(t.text_secondary),
                );
            });
            ui.add_space(6.0);
            None
        }
        Item::Notice { text, error } => {
            ui.add_space(4.0);
            let c = if *error { &t.error } else { &t.waiting };
            crate::app::theme_frame(c).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(
                    egui::Label::new(
                        RichText::new(text.as_str())
                            .text_style(theme::dense())
                            .color(c.fg),
                    )
                    .wrap(),
                );
            });
            ui.add_space(4.0);
            None
        }
    }
}

/// A row that opens and closes: chevron, icon, words; yellow while it runs.
fn fold_row(
    ui: &mut Ui,
    t: &Tokens,
    open: bool,
    icon: Icon,
    text: &str,
    running: bool,
) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), Sense::click());
    if r.hovered() {
        ui.painter().rect_filled(rect, 4, t.action_hover);
    }
    let x = rect.min.x + 4.0;
    icons::paint(
        ui,
        if open {
            Icon::ExpandMore
        } else {
            Icon::ChevronRight
        },
        Rect::from_center_size(Pos2::new(x + 8.0, rect.center().y), Vec2::splat(16.0)),
        t.text_secondary,
    );
    let col = if running { t.running.fg } else { t.ok.fg };
    icons::paint(
        ui,
        if running { Icon::Running } else { icon },
        Rect::from_center_size(Pos2::new(x + 28.0, rect.center().y), Vec2::splat(16.0)),
        col,
    );
    let g = ui.painter().layout_no_wrap(
        text.to_string(),
        egui::FontId::new(12.0, crate::fonts::semibold()),
        t.text_primary,
    );
    ui.painter().galley(
        Pos2::new(x + 44.0, rect.center().y - g.size().y / 2.0),
        g,
        t.text_primary,
    );
    let label = text.to_string();
    r.widget_info(move || egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label.clone()));
    r
}

/// What a tool call is called for people ("Bash" is a machine word).
pub(crate) fn tool_label(name: &str) -> &str {
    match name {
        "Bash" => "Ran a command",
        "Read" => "Read a file",
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => "Changed a file",
        "Grep" | "Glob" => "Searched the project",
        "WebSearch" | "WebFetch" => "Looked something up",
        "Task" | "Agent" => "Asked a subagent",
        other => other,
    }
}

fn tool_icon(name: &str) -> Icon {
    match name {
        "Bash" => Icon::Terminal,
        "Grep" | "Glob" | "WebSearch" => Icon::Search,
        _ => Icon::File,
    }
}

/// One line about what a tool call does: the command, or the file.
pub(crate) fn tool_summary(name: &str, input: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(input).unwrap_or(serde_json::Value::Null);
    let pick = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| v.get(k).and_then(|x| x.as_str()))
            .map(str::to_string)
    };
    let s = match name {
        "Bash" => pick(&["command"]),
        "Grep" | "Glob" => pick(&["pattern"]),
        _ => pick(&["file_path", "path", "command", "pattern", "url"]),
    };
    fmt::clip(&s.unwrap_or_else(|| input.to_string()), 120)
}

/// Load the setup and start a live session (on a worker thread).
fn open(
    ws: &Workspace,
    resume: Option<&str>,
    model: Option<&str>,
    effort: Option<&str>,
    kind: Kind,
    hide: &[std::path::PathBuf],
    from: Option<prism_core::topics::ForkFrom>,
) -> anyhow::Result<(Started, std::sync::mpsc::Receiver<Event>)> {
    let setup = Setup::load(ws)?;
    let model_setting = model;
    let (_, mut req) = setup.chat_session(ws, kind, model, resume, &[])?;
    // Only the backend that ran the session can continue it; another starts fresh.
    let mut pointer = false;
    if let Some(f) = from {
        let backend = req.spec.backend.clone();
        if !prism_core::chatops::fork_spec(&mut req.spec, &f, &backend) {
            req.spec.resume = None;
            pointer = true;
        }
    }
    if let Some(e) = effort {
        req.spec.effort = e.to_string();
    }
    // The model chosen for the chat brings its own backend (a model of your own runs on pi).
    let backend = setup.backend(Some(&req.spec.backend))?;
    // The answer shows while it is written.
    req.spec.meta.partial_text = true;
    // The wall between chats: other chats' topic folders are hidden from the agent.
    for p in hide {
        let rel = p.strip_prefix(&ws.root).unwrap_or(p).display().to_string();
        let rel = rel.replace('\\', "/");
        req.spec.hide.push(p.display().to_string());
        req.spec.deny.push(format!("Read(./{rel})"));
        req.spec.deny.push(format!("Read(./{rel}/**)"));
    }
    // A saved chat of a backend that keeps no session (pi) goes on as a new conversation,
    // pointed at the topic's file, the way its holder does.
    if prism_core::backend::drop_unresumable(backend.as_ref(), &mut req.spec) {
        pointer = true;
    }
    prism_core::backend::preflight(backend.as_ref(), &req.spec)?;
    let model = req.spec.model.clone();
    let limits = backend
        .provider()
        .map(|p| {
            setup
                .models
                .catalogue()
                .models(p)
                .iter()
                .filter(|m| m.context > 0)
                .map(|m| (m.id.clone(), m.context))
                .collect()
        })
        .unwrap_or_default();
    let window = prism_core::settings::model_window(
        &setup.config,
        model_setting.unwrap_or(&setup.config.model),
    );
    let (control, events) = prism_core::session::start(&backend, &req)?.into_parts();
    Ok((
        Started {
            control,
            remote_key: None,
            model,
            limits,
            window,
            backend: req.spec.backend.clone(),
            pointer,
        },
        events,
    ))
}

#[allow(dead_code)]
fn _bus_is_send(_: Bus) {}

impl ChatState {
    pub fn input_text(&self) -> String {
        self.input.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_start_does_not_send_the_old_copy_on_retry() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = crate::app::tests::desktop(dir.path());
        app.chat.conn = Conn::Starting;
        app.send_text("first");
        app.send_text("second");
        app.on_chat_started(0, Err("failed".into()));
        app.chat.conn = Conn::Starting;
        app.send_text("first");
        assert_eq!(app.chat.pending.len(), 1);
        assert_eq!(app.chat.pending[0].0, "first");
    }

    #[test]
    fn stopping_during_start_cancels_waiting_messages() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = crate::app::tests::desktop(dir.path());
        app.chat.conn = Conn::Starting;
        app.send_text("cancel this");
        app.on_chat_started(1, Err("stale".into()));
        assert_eq!(
            app.chat.pending.len(),
            1,
            "an unrelated failure must not cancel it"
        );
        app.stop_chat();
        assert!(app.chat.pending.is_empty());
    }

    /// A saved pi chat reopened with the session id it kept: pi keeps no session, so the chat
    /// goes on as a new conversation pointed at its topic's file instead of failing to start.
    #[test]
    fn a_saved_pi_chat_reopens_without_resuming() {
        let dir = tempfile::tempdir().unwrap();
        // Never the person's own settings: an isolated state folder (its own empty preferences).
        std::env::set_var("PRISM_STATE_DIR", dir.path().join("state"));
        let ws = Workspace::at(dir.path().join("p"));
        std::fs::create_dir_all(&ws.root).unwrap();
        prism_core::init::init(&ws.root).unwrap();
        let cfg = std::fs::read_to_string(ws.config_path()).unwrap();
        std::fs::write(
            ws.config_path(),
            cfg + "\n[models.qwen4]\nbackend = \"pi\"\nprovider = \"lab\"\nmodel = \"qwen4-35b-a3b\"\n",
        )
        .unwrap();
        let (started, _events) = open(
            &ws,
            Some("pi-session-1"),
            Some("qwen4"),
            None,
            Kind::Ask,
            &[],
            None,
        )
        .expect("a saved pi chat opens");
        assert!(
            started.pointer,
            "the first message is pointed at the topic's file"
        );
        started.control.close();
    }
}
