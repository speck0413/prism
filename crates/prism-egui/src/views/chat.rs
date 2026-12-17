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

use prism_core::stream::Event;
use prism_core::words;

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

mod actions;
mod files;
pub(crate) mod holder;
use serde_json::json;
mod review;
mod rows;

pub(crate) enum Item {
    User {
        files: Vec<String>,
        text: String,
        cid: Option<String>,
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
}

#[derive(Default)]
enum Conn {
    #[default]
    None,
    Starting,
    Ready(SessionControl),
    Local(std::sync::mpsc::Sender<holder::Request>),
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
    markdown: crate::markdown::Cache,
    files: Vec<files::Draft>,
    /// The message was sent while files were still converting: it goes when they are done.
    send_waiting: bool,
    v_handled: bool,
    input: String,
    gen: u64,
    conn: Conn,
    pending: Vec<(String, SendOpts)>,
    busy: bool,
    /// Held by a usage limit: the reset words (empty when unknown); cleared by the next message.
    pub(crate) held_limit: Option<String>,
    pub(crate) model: String,
    limit: Option<u64>,
    context_tokens: Option<u64>,
    cost: f64,
    forced: Vec<(String, String)>,
    pub(crate) dialog: ChatDialog,
    pub(crate) reload_hint: Option<Vec<String>>,
    hints_seen: HashSet<String>,
    pub(super) focus_input: bool,
    pub(crate) jump_latest: bool,
    /// Tool calls shown open (by tool id).
    open_tools: HashSet<String>,
    started_once: bool,
    pub(crate) model_override: Option<String>,
    /// A typed refusal, separate from the transcript and any unsent text.
    pub(crate) missing: Option<&'static str>,
    /// The chat's own effort (the chip); `Some("")` is Claude Code's default. `None`: `[chat] effort`.
    pub(crate) effort_override: Option<String>,
    /// Which control anchors the shared model popover.
    pub(crate) picker: Option<&'static str>,
    /// What the last message was treated as (the status words).
    pub(crate) last_route: Option<Kind>,
    /// Topics of this chat (`[topics]`): the router, the selector and the offer in front of it.
    pub(crate) topics: Option<prism_core::topics::Topics>,
    /// The answer so far while it is written (C-13): shown under the conversation, replaced by
    /// the whole answer when it comes.
    partial: String,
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
    /// Topics pointed to with `@` for the next message: (`<chat>/<thread>`, label).
    refs: Vec<(String, String)>,
    /// The `@` picker: the word it lists for with what it found, the chosen line, and the word
    /// Esc closed it on.
    ref_cache: Option<(String, Vec<prism_core::topics::TopicChoice>)>,
    ref_sel: usize,
    ref_closed: Option<String>,
    /// The topic the conversation shows now (a divider marks a change).
    shown_topic: Option<String>,
    /// Message selection (the Select toggle, or "Select from here"): checkboxes on the topic's
    /// messages and an action bar.
    pub(crate) select: Option<Selection>,
    /// The chat's mode (Ask, Code, Plan), loaded with its first message.
    pub(crate) mode: modes::ChatMode,
    remote_key: Option<String>,
    /// Numbers for the rows this window makes (thinking, activity).
    next_row: u64,

    waiting: Vec<holder::Request>,
    pub(crate) viewers: u32,
    topic_card: Option<Box<prism_core::topics::Card>>,
    offer: Option<Vec<(String, String)>>,
    restore_blocks: bool,
    /// The chat was shown from its saved copy while the holder was still saving the last answer.
    blocks_behind: bool,
    follow_branch: bool,
    branch_notice: Option<String>,
    running: bool,
    /// The message actions (Edit, Resend, Branch, the handoff) and what they wait for.
    pub(crate) acts: actions::Acts,
    /// The chat is away (another one is on screen); its holder client reads this too.
    out_of_sight: Arc<AtomicBool>,
    /// The last turn failed (the tree shows it red until the next message).
    failed: bool,
}

/// How many chats can be away at once; past it the oldest one with nothing going on closes
/// its viewer (its holder keeps running and replays when the chat is opened again).
const MAX_AWAY: usize = 8;

/// Picked messages, by position among the topic's messages (from 0).
#[derive(Default)]
pub(crate) struct Selection {
    pub(crate) picked: std::collections::BTreeSet<usize>,
    /// The selection uses the topic file's turn numbers, including turns
    /// with no question. Keep notes in the list without numbering them.
    blocks: std::cell::OnceCell<Vec<(usize, prism_core::topic_edit::Block)>>,
    /// Where the last plain click was (Shift+click selects up to here).
    anchor: Option<usize>,
    /// Delete was pressed once: the bar asks before it deletes.
    confirm_delete: bool,
}

impl Selection {
    fn blocks(
        &self,
        topics: &prism_core::topics::Topics,
    ) -> &[(usize, prism_core::topic_edit::Block)] {
        self.blocks.get_or_init(|| {
            let mut n = 0;
            topics
                .blocks()
                .into_iter()
                .map(|block| {
                    let index = n;
                    n += usize::from(matches!(block, prism_core::topic_edit::Block::Turn { .. }));
                    (index, block)
                })
                .collect()
        })
    }
}

/// A turn with nothing back for this long says so in one plain sentence (B-03: a turn sat in
/// Working for 100 s with nothing shown).
pub(crate) const QUIET_SECS: u64 = 45;

impl ChatState {
    pub fn is_ready(&self) -> bool {
        matches!(self.conn, Conn::Ready(_) | Conn::Local(_))
    }

    /// Since when Claude has been working, while it is.
    pub(crate) fn busy_since(&self) -> Option<std::time::Instant> {
        self.busy_from.filter(|_| self.busy)
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// A sent message waits for its files' conversions.
    pub fn is_waiting(&self) -> bool {
        self.send_waiting
    }

    /// The chat's model is writing a handoff note.
    pub fn writing_note(&self) -> bool {
        self.acts.writing
    }

    /// `/compact` runs.
    pub fn compacting(&self) -> bool {
        self.acts.compacting
    }

    fn working(&mut self) {
        self.held_limit = None;
        self.failed = false;
        if !self.busy {
            self.busy_from = Some(std::time::Instant::now());
        }
        self.busy = true;
        self.last_event = Some(std::time::Instant::now());
    }
    /// The saved chat this is, once it has one.
    pub(crate) fn key(&self) -> Option<&str> {
        self.topics.as_ref().map(|t| t.index.chat.as_str())
    }

    /// The last turn failed.
    pub(crate) fn has_failed(&self) -> bool {
        self.failed
    }

    fn is_away(&self) -> bool {
        self.out_of_sight.load(Ordering::Relaxed)
    }

    /// Something in it is going on or waits: it is not closed to make room.
    fn needs_keeping(&self) -> bool {
        self.busy
            || self.failed
            || self.open_cards() > 0
            || self.held_limit.is_some()
            || !self.waiting.is_empty()
            || !self.files.is_empty()
            || matches!(self.conn, Conn::Starting)
    }

    /// How full the context is, in percent, when both numbers are known.
    pub fn context_percent(&self) -> Option<f64> {
        match (self.context_tokens, self.limit) {
            (Some(t), Some(l)) if l > 0 => Some(t as f64 / l as f64 * 100.0),
            _ => None,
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

    /// How many cards wait for the person in this chat: every open ask (size stop, switch,
    /// probe, topic question), the topic card and an unsent handoff note.
    pub(crate) fn open_cards(&self) -> usize {
        self.acts.asks.len()
            + usize::from(self.topic_card.is_some())
            + usize::from(self.acts.note.is_some())
    }

    /// Why the first waiting card waits, in plain words.
    pub(crate) fn guard_reason(&self) -> Option<&str> {
        if let Some(ask) = self.acts.asks.first() {
            return Some(ask.text.as_str());
        }
        if self.topic_card.is_some() {
            return Some("Choose a topic for this message");
        }
        self.acts
            .note
            .as_ref()
            .map(|_| "A handoff note waits for your choice")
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

    // Fold before the holder's checkpoint arrives so Undo belongs to this turn.
    fn finish_stopped_turn(&mut self) {
        self.fold_turn(None, None);
        self.open_tools.clear();
        self.acts.compacting = false;
        self.busy = false;
        self.running = false;
        self.partial.clear();
        for it in &mut self.items {
            if let Item::User { queued, .. } = it {
                *queued = false;
            }
        }
    }

    /// The turn is done: its thinking, tool calls and in-between text fold into one row.
    fn fold_turn(&mut self, checkpoint: Option<String>, edited: Option<usize>) {
        let start = self
            .items
            .iter()
            .rposition(|i| matches!(i, Item::User { queued: false, .. }))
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
            if let Some(chat) = self.ws().and_then(|ws| {
                self.settings
                    .chats
                    .get(&ws.root.display().to_string())
                    .cloned()
            }) {
                if let Some(id) = chat.strip_prefix("live:") {
                    use prism_core::detached;
                    let ws = self.ws().unwrap();
                    if detached::Paths::new(ws, id)
                        .ok()
                        .and_then(|p| p.read_state())
                        .is_some_and(|s| {
                            s.chat.is_empty()
                                && !s.status.is_over()
                                && !s.is_gone(&detached::settings(ws))
                        })
                    {
                        self.start_viewer(chat);
                    }
                } else {
                    self.open_saved_chat(&chat);
                }
            }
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
        self.chat.gen = self.next_chat_gen();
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

    fn cancel_pending(&mut self) {
        self.chat.waiting.clear();
        self.chat.pending.clear();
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
                self.chat.model = s.model;
                self.chat.remote_key = s.remote_key;
                self.chat.conn = Conn::Ready(s.control);
                self.log("the assistant is ready");
                if self.is_remote() && self.chat.effort_override.is_some() {
                    self.send_remote_effort();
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
            Err(e) => {
                self.cancel_pending();
                self.chat.conn = Conn::Failed;
                self.log(format!("could not start the assistant: {e}"));
                let host = self.api().and_then(|a| a.host()).unwrap_or_default();
                self.chat.notice(
                    format!(
                        "The chat on {host} couldn't start. Send your message again to try once more. If it keeps failing, check that the computer is still on."
                    ),
                    true,
                );
            }
        }
    }

    pub(crate) fn on_chat_ended(&mut self, gen: u64) {
        if gen == self.chat.gen {
            self.cancel_pending();
            self.chat.viewers = 0;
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

        let remote = self.is_remote();
        let c = &mut self.chat;
        c.last_event = Some(std::time::Instant::now());

        match e {
            Event::Init { model, .. } => {
                if !model.is_empty() {
                    c.model = model;
                }
            }
            Event::User { text, cid, files } => {
                c.held_limit = None;
                if !remote && text.starts_with('/') {
                    return;
                }
                if cid.as_deref() != Some(prism_core::remote::OWN) {
                    c.items.push(Item::User {
                        files,
                        text: visible_prompt(&text),
                        cid,
                        queued: c.running,
                        when: clock(),
                        turn: None,
                    });
                }
                c.working();
            }
            Event::TextDelta { text } => c.partial.push_str(&text),
            Event::ThinkingDelta { text } => c.thinking(&text, None),
            Event::Thinking { text } => c.thinking("", Some(text)),
            Event::Text { text } => {
                let text = prism_core::memory::without_proposal(&text);
                c.partial.clear();
                c.items.push(Item::Assistant {
                    text,
                    when: clock(),
                })
            }
            Event::ToolUse { id, name, input } => {
                let input = match &input {
                    serde_json::Value::String(s) => s.clone(),
                    v => v.to_string(),
                };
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
                c.running = false;
                c.acts.compacting = false;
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
                c.fold_turn(None, None);
                for it in &mut c.items {
                    if let Item::User { queued, .. } = it {
                        *queued = false;
                    }
                }
                // Each Done carries its own turn's cost (a live session's running total is split).
                c.cost += d.cost_usd;

                let live = c.is_ready();
                c.failed = d.model_rejected || d.is_error;
                if d.model_rejected {
                    c.notice("Your account can't use this model. Pick another one in Settings under Models.", true);
                } else if d.is_error {
                    c.notice("That didn't work. Try sending it again.", true);
                    self.log(format!("turn failed: {}", fmt::clip(&d.result, 300)));
                }

                if live {
                    self.refresh_hints();
                }
                self.context.dirty = true;
            }
            Event::RateLimit { status, .. }
                if status != "allowed" && status != "allowed_warning" =>
            {
                c.notice(
                    "You've reached a usage limit for now. Try again a little later.",
                    true,
                );
            }
            Event::Unavailable {
                reason,
                resets_at,
                resets,
                detail,
            } if reason == prism_core::fallback::USAGE_LIMIT => {
                c.held_limit = Some(prism_core::fallback::limit_words(
                    &prism_core::fallback::Unavailable {
                        reason,
                        resets_at,
                        resets,
                        detail,
                    },
                ));
            }
            // A holder says what it does about these in its own notes and questions.
            Event::RateLimit { .. }
            | Event::Unavailable { .. }
            | Event::Fallback { .. }
            | Event::Routing { .. } => {}
            Event::Compacted {
                pre_tokens,
                post_tokens,
                ..
            } => {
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

                c.running = true;
                c.working();
                c.acts.compacting = route == "compact";
            }
            Event::GuardTripped { rule, .. } if prism_core::guard::size_limit(&rule) => {
                // The following Ask carries the reason and the available actions.
                c.finish_stopped_turn();
            }
            Event::GuardTripped { message, .. } => {
                c.notice(format!("Stopped to be safe: {message}"), true)
            }
            // What a host's chat holder says (topics, help); its topic list is the host's.
            Event::Note { text } => c.notice(text, false),

            Event::Topics {
                chat,
                choices,
                card,
                offer,
                ..
            } => {
                if chat.is_empty() {
                    return;
                }
                c.remote_key = Some(chat.clone());
                if !remote {
                    if offer.is_some() {
                        c.busy = false;
                    }
                    c.topic_card = card;
                    c.offer = offer;
                    self.update_topics(&chat, choices);
                    if std::mem::take(&mut self.chat.blocks_behind) {
                        self.read_blocks();
                    }
                }
            }
            Event::Interrupted { text } => {
                c.finish_stopped_turn();
                c.notice(text, false);
            }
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

            Event::Ask {
                id,
                text,
                choices,
                option,
            } => {
                c.busy = false;
                c.running = false;
                // A host's question with choices is a card to answer here; without any it is a note.
                // The topic offer of a chat of this window: its question as a note, its answers
                // in the topic bar.
                if !remote && id.starts_with("topic-") {
                    c.notice(text, false);
                    return;
                }
                if remote && !id.starts_with("guard-") && choices.is_empty() {
                    c.notice(text, false);
                } else {
                    c.acts.asks.push(actions::Ask {
                        id,
                        text,
                        choices,
                        option,
                    });
                }
            }
            Event::Answered { id, key } => {
                c.acts.asks.retain(|q| q.id != id);
                if key == "bare-once" || (id.starts_with("guard-") && key == "continue") {
                    c.working();
                }
            }
            Event::MessageId { .. } => {}
            Event::Status { status } => c.acts.writing = status.as_deref() == Some("writing"),
            Event::Handoff {
                id,
                action,
                note,
                model,
            } => {
                if remote {
                    c.notice(note, false);
                } else {
                    c.acts.note = Some(actions::Note {
                        id,
                        action,
                        model: super::models::model_words(self.setup.data.as_ref(), &model),
                        text: note,
                    });
                }
            }
            Event::HandoffDone { id, .. } => {
                if c.acts.note.as_ref().is_some_and(|n| n.id == id) {
                    c.acts.note = None;
                }
            }
            Event::Branched { chat, name } => {
                // A chat away stays away: its branch opens when the person goes back to it.
                if !remote && !c.is_away() && c.is_ready() && std::mem::take(&mut c.follow_branch) {
                    let note = c.items.last().and_then(|i| {
                        if let Item::Notice { text, .. } = i {
                            Some(text.clone())
                        } else {
                            None
                        }
                    });
                    self.open_saved_chat(&chat);
                    self.chat.branch_notice = Some(note.unwrap_or(name));
                }
            }
            // A host's chat: which message of its topic the last one shown is.
            Event::Turn { topic, n, cid } => {
                c.acts
                    .turn_seen(&mut c.items, topic, n, if remote { None } else { cid })
            }
            Event::Rewound { topic, n } => {
                c.rewound(&topic, n);
            }
            Event::Window { tokens } => {
                if tokens > 0 {
                    c.limit = Some(tokens);
                }
            }
            Event::SandboxUnavailable { why } => {
                c.failed = true;
                c.running = false;
                c.busy = false;
                c.partial.clear();
                if remote {
                    c.notice(prism_core::sandbox::unavailable_text(&why), true);
                }
                self.log(format!(
                    "the sandbox could not start: {}",
                    fmt::clip(&why, 300)
                ));
            }
            Event::Error { message } => {
                c.failed = true;
                c.running = false;
                c.busy = false;
                c.partial.clear();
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

    fn line(&mut self, text: &str) {
        if self.is_remote() {
            return self.remote_line(text);
        }
        if text.starts_with("/msg:branch ") {
            self.chat.follow_branch = true;
        }
        self.local_line(text);
    }

    pub(crate) fn submit_chat(&mut self) {
        let text = self.chat.input.trim().to_string();
        let asked = self.chat.offer.is_some();
        if !text.starts_with('/') && !self.files_ready() {
            return;
        }
        if text.is_empty() && !asked && self.chat.files.is_empty() {
            return;
        }
        // An edited message waits (in the box, still being edited) until the answer is done.
        if self.chat.acts.editing.is_some() && self.chat.busy && !text.starts_with('/') {
            return self.say("rewind_wait", &[]);
        }
        self.chat.input.clear();
        self.chat.focus_input = true;
        // An edit is a holder command, not a new user message.
        if let Some(n) = self.chat.acts.editing.take() {
            if !text.starts_with('/') {
                return self.line(&format!("/msg:edit {} {text}", n + 1));
            }
        }
        let original = text;
        let r = prism_core::slash::resolve(self.ws(), &original);
        let text = r.line;
        if self.front_end_command(&text) {
            return;
        }

        if let Some(cmd) = text.strip_prefix('/') {
            return self.slash(cmd, &original, r.hint);
        }
        self.chat.jump_latest = true;
        let mut parts: Vec<_> = std::mem::take(&mut self.chat.forced)
            .into_iter()
            .map(|(_, w)| w)
            .collect();
        parts.push(text.clone());
        let prompt = parts.join("\n\n");
        if self.is_remote() {
            self.remote_message(&text, prompt, false, None);
        } else {
            let files = std::mem::take(&mut self.chat.files);
            self.local_files(&prompt, files);
        }
    }
    fn send_opts(&mut self, web: bool, profile: Option<Kind>) -> SendOpts {
        SendOpts {
            profile,
            web,
            mcp: Vec::new(),
            refs: std::mem::take(&mut self.chat.refs)
                .into_iter()
                .map(|r| r.0)
                .collect(),
            files: std::mem::take(&mut self.chat.files)
                .into_iter()
                .filter_map(files::Draft::into_path)
                .collect(),
            device: None,
        }
    }

    /// A message for a chat on another computer: shown, then sent for the host to run; kept
    /// and sent in order while the session there is attached.
    fn remote_message(&mut self, shown: &str, prompt: String, web: bool, profile: Option<Kind>) {
        let opts = self.send_opts(web, profile);
        self.chat.last_route = None;
        self.chat.items.push(Item::User {
            files: opts.files.clone(),
            text: shown.to_string(),
            cid: None,
            queued: false,
            when: clock(),
            turn: None,
        });
        match self.chat.conn {
            Conn::Local(_) => unreachable!(),
            Conn::Ready(_) => self.send_now_with(&prompt, opts),
            Conn::Starting => self.chat.pending.push((prompt, opts)),
            Conn::None | Conn::Failed => {
                self.chat.pending.push((prompt, opts));
                self.start_remote_chat(false);
            }
        }
    }

    pub(crate) fn set_mode(&mut self, word: &str) {
        self.line(&format!("/{}", word.trim()));
    }

    pub(crate) fn undo_turn(&mut self, turn: Option<&str>) {
        if let Some(id) = turn.filter(|_| !self.is_remote()) {
            self.control(json!({"cmd":"undo","checkpoint":id}));
        } else {
            self.line(format!("/undo {}", turn.unwrap_or("")).trim());
        }
    }
    fn chat_hint(&self) -> String {
        match self.chat.mode.mode {
            modes::Mode::Ask => prism_core::templates::message(None, "chat_ask_hint", &[]),
            modes::Mode::Code => prism_core::templates::message(None, "chat_code_hint", &[]),
            modes::Mode::Plan => prism_core::templates::message(None, "chat_plan_hint", &[]),
        }
    }

    fn mode_chip(&mut self, ui: &mut Ui) {
        let now = self.chat.mode.mode;
        let mut next = None;
        ui.horizontal(|ui| {
            // The composer lays out its controls from Send back to the field.
            for (index, m) in modes::Mode::ALL.into_iter().enumerate().rev() {
                let r = ui
                    .selectable_label(now == m, words::mode(m))
                    .on_hover_text(format!("{}  Ctrl+{}", words::mode_about(m), index + 1));
                if r.clicked() && now != m {
                    next = Some(m);
                }
            }
        });
        if let Some(m) = next {
            self.set_mode(m.word());
        }
    }

    fn send_now_with(&mut self, prompt: &str, opts: SendOpts) {
        let Conn::Ready(c) = &self.chat.conn else {
            return;
        };
        let sent = if opts.routed() || !opts.refs.is_empty() || !opts.files.is_empty() {
            c.send_routed(prompt, opts.clone())
        } else {
            c.send(prompt)
        };
        match sent {
            Ok(d) => {
                if !self.chat.busy {
                    self.chat.busy_from = Some(std::time::Instant::now());
                }
                self.chat.busy = true;
                self.chat.held_limit = None;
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
                self.start_remote_chat(false);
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

    fn slash(&mut self, cmd: &str, original: &str, hint: Option<String>) {
        let (name, arg) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));

        match name {
            "interrupt" => self.chat.dialog = ChatDialog::Stop,
            "ask" | "code" | "plan" => self.set_mode(&format!("{name} {arg}")),
            "import" => self.set_mode("plan import"),
            "board" => self.show_main(crate::app::Main::Board),
            "undo" => {
                let a = arg.trim();
                self.undo_turn((!a.is_empty()).then_some(a));
            }
            "model" if arg.trim().is_empty() => {
                let m = self.chat_label();
                self.chat.notice(format!("Model: {m}"), false);
            }
            "remember" => self.remember(arg),
            "reload" => self.reload_everything(),
            "model" if arg.trim() == "auto" => {
                self.chat.model_override = None;

                self.choose_chat_model();
                self.chat
                    .notice("Back to Auto: Prism picks the model.", false);
            }
            "memory" => self.add_context("memory"),
            n if n.starts_with("skill:") || n.starts_with("rules:") || n.starts_with("design:") => {
                self.add_context(n)
            }

            // The holder resolves commands and reports old spellings itself.
            // Forward the original spelling so a modern command stays modern.
            _ if !self.is_remote() => return self.line(original),
            _ => self.line(&format!("/{cmd}")),
        }
        if let Some(h) = hint {
            self.chat.notice(h, false);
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
        if self.stop_waiting() {
            return;
        }
        match &self.chat.conn {
            Conn::Starting => {
                self.cancel_pending();
                self.chat.busy = false;
            }
            Conn::Ready(c) => c.interrupt(),
            Conn::Local(_) => self.control(json!({"cmd":"interrupt","ordered":true})),
            _ => self.say("session_ended", &[]),
        }
    }
    fn reset_chat(&mut self) {
        self.bus.chat_gen += 1;
        if let Conn::Ready(c) = &self.chat.conn {
            c.close();
        }
        // Words being typed stay in the box when a chat is opened or started.
        let input = std::mem::take(&mut self.chat.input);
        self.park_chat();
        self.chat = ChatState {
            gen: self.next_chat_gen(),
            input,
            ..ChatState::default()
        };
    }

    /// Close the local viewer of the chat on screen (its holder keeps running).
    fn let_go(&mut self) {
        if matches!(self.chat.conn, Conn::Local(_) | Conn::Starting) {
            self.chat.conn = Conn::None;
        }
    }

    /// A new connection number, unique in this window.
    pub(crate) fn next_chat_gen(&mut self) -> u64 {
        self.chat_gens += 1;
        self.chat_gens
    }

    /// The chat on screen goes away when it is live here: it keeps its state and its holder
    /// client, and keeps taking events out of sight. Otherwise it is dropped, as before.
    fn park_chat(&mut self) {
        if self.is_remote() || !matches!(self.chat.conn, Conn::Local(_) | Conn::Starting) {
            return;
        }
        let c = std::mem::take(&mut self.chat);
        c.out_of_sight.store(true, Ordering::Relaxed);
        self.away.push(c);
        while self.away.len() > MAX_AWAY {
            let Some(i) = self.away.iter().position(|c| !c.needs_keeping()) else {
                break;
            };
            self.away.remove(i);
        }
    }

    /// Run `f` on the chat whose connection is `gen`: the one on screen, or one away, which is
    /// on screen for the call only (nothing is drawn meanwhile). News of a connection no chat
    /// has any more is dropped.
    pub(crate) fn for_chat(&mut self, gen: u64, f: impl FnOnce(&mut App)) {
        if gen == self.chat.gen {
            return f(self);
        }
        let Some(i) = self.away.iter().position(|c| c.gen == gen) else {
            return;
        };
        let mut c = self.away.remove(i);
        std::mem::swap(&mut self.chat, &mut c);
        f(self);
        std::mem::swap(&mut self.chat, &mut c);
        self.away.insert(i, c);
    }

    /// Put the chat away at `i` back on screen as it is now: what it took while away shows
    /// once, as it came. `topic`: open it on that topic (when nothing runs in it).
    fn show_away(&mut self, i: usize, topic: Option<&str>) {
        let mut c = self.away.remove(i);
        self.bus.chat_gen += 1;
        let input = std::mem::take(&mut self.chat.input);
        self.park_chat();
        c.out_of_sight.store(false, Ordering::Relaxed);
        if !input.is_empty() {
            if !c.input.is_empty() {
                c.input.push_str("\n\n");
            }
            c.input.push_str(&input);
        }
        self.chat = c;
        if let Some(chat) = self.current_chat_id() {
            self.remember_chat(&chat);
        }
        let pick = topic.filter(|id| {
            self.chat.topics.as_mut().is_some_and(|t| {
                t.reload() && t.index.thread(id).is_some() && t.pinned() != Some(*id)
            })
        });
        if let Some(id) = pick {
            if self.chat.is_busy() {
                self.toast("Wait until the answer is finished, then switch topics.");
            } else {
                if let Some(t) = self.chat.topics.as_mut() {
                    t.index.current = id.to_string();
                    t.pin(Some(id));
                }
                self.read_blocks();
                self.control(json!({"cmd":"refresh_topics","pin":id}));
            }
        }
        self.show_main(crate::app::Main::Chat);
    }

    pub(crate) fn new_chat(&mut self) {
        self.reset_chat();
        if self.is_remote() {
            // A session of its own there, not the one already running.
            self.chat.started_once = true;
            self.start_remote_chat_as(false, true);
            return;
        }

        if let Some(ws) = self.ws() {
            let key = ws.root.display().to_string();
            self.settings.chats.remove(&key);
            self.settings.save(&self.cfg.config_dir);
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
        // A chat that is away comes back as it is, still live.
        if self.current_chat_id().as_deref() != Some(chat) {
            if let Some(i) = self.away.iter().position(|c| c.key() == Some(chat)) {
                return self.show_away(i, topic);
            }
        }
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

        let select = topic.and_then(|id| topics.index.threads.iter().position(|t| t.id == id));
        if let Some(id) = topic.filter(|_| select.is_some()) {
            topics.index.current = id.to_string();
            topics.pin(Some(id));
        }
        let auto = self
            .chat
            .topics
            .as_ref()
            .is_some_and(|t| t.pinned().is_some() && t.index.chat == chat);
        if self.current_chat_id().as_deref() == Some(chat) {
            // The same chat again (another topic): its viewer starts over, no copy goes away.
            self.let_go();
        }
        self.reset_chat();
        self.chat.topics = Some(topics);
        self.chat.restore_blocks = true;
        self.start_local();
        if select.is_some() || auto {
            self.control(json!({"cmd":"refresh_topics","pin":topic.unwrap_or("")}));
        }
        self.show_main(crate::app::Main::Chat);
    }

    /// Everything typed and not yet with the holder, in order: messages still waiting for the
    /// chat to start, then the message box.
    fn unsent_text(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        for (text, _) in &self.chat.pending {
            parts.push(visible_prompt(text));
        }
        for request in &self.chat.waiting {
            if request.0 == "session.send" {
                if let Some(text) = request.1["text"].as_str() {
                    parts.push(visible_prompt(text));
                }
            }
        }
        parts.push(self.chat.input.clone());
        parts.retain(|p| !p.is_empty());
        parts.join("\n\n")
    }

    /// Keep the unsent text of this folder on disk (so closing the window during a slow start
    /// loses nothing) and put it back when the folder opens with an empty message box.
    pub(crate) fn sync_draft(&mut self) {
        let Some(key) = self
            .ws()
            .filter(|_| !self.is_remote())
            .map(|w| w.root.display().to_string())
        else {
            return;
        };
        if self.draft_for.as_deref() != Some(&key) {
            self.draft_for = Some(key.clone());
            if let Some(saved) = self.settings.drafts.get(&key) {
                if self.chat.input.is_empty() {
                    self.chat.input = saved.clone();
                }
            }
            return;
        }
        let now = self.unsent_text();
        let saved = self.settings.drafts.get(&key).cloned().unwrap_or_default();
        if now != saved {
            if now.is_empty() {
                self.settings.drafts.remove(&key);
            } else {
                self.settings.drafts.insert(key, now);
            }
            self.settings.save(&self.cfg.config_dir);
        }
    }

    fn remember_chat(&mut self, chat: &str) {
        // The window reopens on the chat on screen, not one taking events away.
        if self.chat.is_away() {
            return;
        }
        let Some(ws) = self.ws() else { return };
        let key = ws.root.display().to_string();
        if self.settings.chats.get(&key).map(String::as_str) != Some(chat) {
            self.settings.chats.insert(key, chat.to_string());
            self.settings.save(&self.cfg.config_dir);
        }
    }

    fn update_topics(&mut self, chat: &str, choices: Vec<prism_core::stream::TopicChoice>) {
        self.remember_chat(chat);
        let Some(ws) = self.ws().cloned() else { return };
        if self.chat.topics.is_none() {
            let Ok(cfg) = prism_core::config::Config::load(&ws) else {
                return;
            };
            self.chat.topics =
                prism_core::topics::Topics::open_chat(&ws, &cfg.topics, &cfg.backend, chat);
        }
        if self.chat.restore_blocks && matches!(self.chat.conn, Conn::Starting) {
            return;
        }
        if let Some(t) = self.chat.topics.as_mut() {
            if !t.reload() {
                return;
            }
            // Another viewer can add messages while the picker is open.
            if let Some(sel) = &mut self.chat.select {
                sel.blocks.take();
            }
            let pin = choices
                .iter()
                .find(|c| c.on)
                .and_then(|c| c.key.parse::<usize>().ok())
                .and_then(|n| t.index.threads.get(n.checked_sub(1)?))
                .map(|t| t.id.clone());
            t.pin(pin.as_deref());
            if let Some(pin) = pin {
                t.index.current = pin;
            }
            let label = t.index.current().label.clone();
            if self
                .chat
                .shown_topic
                .as_ref()
                .is_some_and(|s| s != &label && !s.is_empty())
            {
                self.chat
                    .items
                    .push(Item::Divider(format!("Topic: {label}")));
            }
            self.chat.shown_topic = Some(label);
        }
    }

    pub(crate) fn chat_after_edit(&mut self) {
        let Some(t) = self.chat.topics.as_mut() else {
            return;
        };
        if !t.reload() {
            // The chat on screen was deleted: nothing of it goes away.
            self.let_go();
            return self.new_chat();
        }
        if let Some(pin) = t.pinned() {
            t.index.current = pin.to_string();
        }
        self.read_blocks();
        self.control(json!({"cmd":"refresh_topics"}));
    }

    fn read_blocks(&mut self) {
        let Some(t) = self.chat.topics.as_ref() else {
            return;
        };
        let topic = t.index.current.clone();
        let blocks = t.blocks();
        let key = t.index.chat.clone();
        let label = t.index.current().label.clone();
        let root = self.ws().map(|w| w.root.clone());
        self.chat.items = items_from_blocks(self.ws(), blocks, &topic, |id| {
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
        let who = prism_core::templates::message(None, "chat_author", &[]);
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
                // egui follows growth only while the handle is at the end.
                // A new chat gets its own handle even when we left the old one scrolled up.
                let scroll = egui::ScrollArea::vertical()
                    .id_salt(("chat", self.chat.gen))
                    .animated(false)
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // C-06: the conversation spans the view; only running text wraps at
                        // the reading width (in `chat_item` and `markdown`).
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let needs_tool = !self.is_remote()
                            && (self.chat.missing.is_some()
                                || (self.chat.items.is_empty() && self.no_harness()));
                        if self.chat.items.is_empty() && !needs_tool {
                            ui.add_space(ui.available_height() * 0.25);
                            empty_state(
                                ui,
                                Icon::Chat,
                                &self.chat_hint(),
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
                        let items = &self.chat.items;
                        let count = items.len() + usize::from(!self.chat.partial.is_empty());
                        rows::show(ui, ("messages", self.chat.gen), count, 56., |ui, n| {
                            let Some(item) = items.get(n) else {
                                answer(
                                    ui,
                                    self.chat.markdown.streaming(&self.chat.partial),
                                    &clock(),
                                    &t,
                                    &mut link,
                                    &who,
                                );
                                return;
                            };
                            let top = ui.cursor().min.y;
                            if let Some(id) = chat_item(
                                &mut self.chat.markdown,
                                ui,
                                item,
                                &t,
                                &self.chat.open_tools,
                                &mut link,
                                &who,
                            ) {
                                toggle = Some(id);
                            }
                            // Right-click (a long press on touch) on a message: its actions. The
                            // click area sits on the person's message (no links there) and on an
                            // answer's header line; a right-click anywhere on an answer opens the
                            // same menu, without taking its links' clicks.
                            let (mine, text, turn) = match item {
                                Item::User { text, turn, .. } => (true, text, turn.clone()),
                                Item::Assistant { text, .. } => (
                                    false,
                                    text,
                                    items[..n]
                                        .iter()
                                        .rev()
                                        .find_map(|row| match row {
                                            Item::User { turn, .. } => Some(turn.clone()),
                                            _ => None,
                                        })
                                        .flatten(),
                                ),
                                _ => return,
                            };
                            let x = ui.min_rect().x_range();
                            let whole = Rect::from_x_y_ranges(x, top..=ui.cursor().min.y);
                            let rect = if mine
                                && !matches!(item,Item::User{files,..} if !files.is_empty())
                            {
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
                            let side = if touch(ui) { 44. } else { 28. };
                            let dots = Rect::from_min_size(
                                Pos2::new(ui.max_rect().right() - side, top + 2.),
                                Vec2::splat(side),
                            );
                            let more = ui.interact(dots, r.id.with("more"), Sense::click());
                            if more.hovered() {
                                ui.painter().rect_filled(dots, 4, t.action_hover);
                            }
                            icons::paint(
                                ui,
                                Icon::MoreHoriz,
                                Rect::from_center_size(dots.center(), Vec2::splat(16.)),
                                t.text_secondary,
                            );
                            let more = named(more, &format!("More actions for {name}"));
                            let open = if r.secondary_clicked() || body || more.secondary_clicked()
                            {
                                Some(egui::SetOpenCommand::Bool(true))
                            } else {
                                more.clicked().then_some(egui::SetOpenCommand::Toggle)
                            };
                            egui::Popup::menu(&more).open_memory(open).show(|ui| {
                                actions::message_menu(ui, mine, text, turn.as_ref(), &cx, &mut menu)
                            });
                        });
                        if needs_tool {
                            self.harness_card(ui);
                        }
                        if std::mem::take(&mut self.chat.jump_latest) {
                            ui.scroll_to_cursor(Some(Align::BOTTOM));
                        }
                        if let Some(a) = menu {
                            self.menu_act(a);
                        }
                        if let Some(url) = link {
                            self.open_target(&url, prism_core::attachments::stored(&url));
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
                if self.chat.select.is_none()
                    && scroll.state.offset.y + scroll.inner_rect.height()
                        < scroll.content_size.y - 0.5
                {
                    let mut corner = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(scroll.inner_rect.shrink(8.))
                            .layout(Layout::bottom_up(Align::RIGHT)),
                    );
                    static JUMP: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
                        prism_core::templates::message(None, "chat_jump_latest", &[])
                    });
                    if button_compact(&mut corner, &JUMP, true)
                        .on_hover_text("Ctrl+End")
                        .clicked()
                    {
                        self.chat.jump_latest = true;
                        ui.ctx().request_repaint();
                    }
                }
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
        let who = prism_core::templates::message(None, "chat_author", &[]);
        use prism_core::topic_edit::Block;
        let (Some(tp), Some(sel)) = (&self.chat.topics, &self.chat.select) else {
            return;
        };
        let shift = ui.input(|i| i.modifiers.shift);
        let mut clicked: Option<usize> = None;
        let mut link: Option<String> = None;
        let none = HashSet::new();
        let blocks = sel.blocks(tp);
        rows::show(
            ui,
            ("selection", self.chat.gen),
            blocks.len(),
            112.,
            |ui, index| {
                let (n, ref b) = blocks[index];
                match b {
                    Block::Turn { user, answer, .. } => {
                        let on = sel.picked.contains(&n);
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
                                        let (files, user) = modes::split_attachments(None, user);
                                        let item = Item::User {
                                            files,
                                            text: modes::split_device(&user),
                                            cid: None,
                                            queued: false,
                                            when: String::new(),
                                            turn: None,
                                        };
                                        chat_item(
                                            &mut self.chat.markdown,
                                            ui,
                                            &item,
                                            t,
                                            &none,
                                            &mut link,
                                            &who,
                                        );
                                    }
                                    if !answer.is_empty() {
                                        let item = Item::Assistant {
                                            text: answer.clone(),
                                            when: String::new(),
                                        };
                                        chat_item(
                                            &mut self.chat.markdown,
                                            ui,
                                            &item,
                                            t,
                                            &none,
                                            &mut link,
                                            &who,
                                        );
                                    }
                                });
                            });
                        });
                    }
                    Block::Note(text) => {
                        chat_item(
                            &mut self.chat.markdown,
                            ui,
                            &Item::Notice {
                                text: text.clone(),
                                error: false,
                            },
                            t,
                            &none,
                            &mut link,
                            &who,
                        );
                    }
                }
            },
        );
        if let Some(url) = link {
            self.open_target(&url, prism_core::attachments::stored(&url));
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
        let chat_names: Vec<String> = all.iter().map(crate::tree::chat_name).collect();
        let topic_names: Vec<String> = tp.index.threads.iter().map(|th| th.label.clone()).collect();
        let chats: Vec<(String, String)> = all
            .into_iter()
            .filter(|i| i.chat != chat && i.threads.iter().any(|th| !th.messages.is_empty()))
            .map(|i| (i.chat.clone(), crate::tree::chat_name(&i)))
            .collect();
        // A name for a new topic or chat: the first ticked message's first words, unless a
        // chat or topic has that name already (the demo video showed two chats called "Let us
        // research TVs"); then the next ticked message's, else the name with a number.
        let users: Vec<_> = sel
            .blocks(tp)
            .iter()
            .filter_map(|(_, b)| match b {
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

        if let Some(card) = self.chat.topic_card.take() {
            self.control(json!({"cmd":"topic","choice":c,"message":card.message}));
        }
    }
    /// The topic card: a small framed multiple choice above the message box while an offer
    /// waits. Numbers or arrows pick a line, Space ticks, Enter goes on, Esc keeps it here; the
    /// keys are the card's only while the message box is empty (typing is never blocked, and a
    /// new message keeps the waiting one in the current topic).
    fn topic_card(&mut self, ui: &mut Ui) {
        use prism_core::topics::{CardChoice, CardForm, CardRow};

        let Some(card) = self.chat.topic_card.clone() else {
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

        let choices = self
            .chat
            .offer
            .clone()
            .filter(|_| self.chat.topic_card.is_none());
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
            let can = !self.chat.busy && !t.index.current().messages.is_empty();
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
                    self.line(answer);
                }
                None => {
                    self.line(&l);
                }
            }
        }
    }

    // While a turn runs, an empty draft offers Stop. A new message queues instead.
    fn send_button(&mut self, ui: &mut Ui, t: &Tokens, who: &str) -> bool {
        let waiting = self.chat.send_waiting;
        let can = !waiting && (!self.chat.input.trim().is_empty() || !self.chat.files.is_empty());
        let stop = waiting || (self.chat.busy && !can);
        let side = if touch(ui) { 44. } else { 28. };
        let (btn, br) = ui.allocate_exact_size(
            Vec2::splat(side),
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
        let name = if waiting {
            prism_core::attachments::words("attach_stop")
        } else if stop {
            format!("Stop {who}")
        } else {
            "Send".to_string()
        };
        br.widget_info(move || {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, can || stop, name.clone())
        });
        let br = br.on_hover_text(if waiting {
            format!(
                "{}  (Ctrl+.)",
                prism_core::attachments::words("attach_stop")
            )
        } else if stop {
            format!("Stop {who}… (Ctrl+.)")
        } else {
            "Send (Enter)".to_string()
        });
        if br.clicked() {
            if waiting {
                self.stop_waiting();
            } else if stop {
                self.chat.dialog = ChatDialog::Stop;
            } else {
                return true;
            }
        }
        false
    }

    fn chat_input(&mut self, ui: &mut Ui) {
        let who = self.answering();
        let t = *theme::current(ui.ctx());

        self.action_cards(ui);
        self.topic_card(ui);
        if self.chat.select.is_some() {
            self.select_bar(ui, &t);
        }
        self.topic_bar(ui);
        self.edit_bar(ui);
        self.ref_bar(ui);
        let id = ui.id().with("chat_input_field");
        let ctx = ui.ctx().clone();
        let focused = ctx.memory(|m| m.has_focus(id));
        self.file_input(ui, focused);
        self.send_when_converted();
        let mut send = false;
        let popup = self.slash_popup(ui, id, focused);
        let popup = self.ref_popup(ui, id, focused) || popup;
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
        let hint = self.chat_hint();
        let r = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let side = if touch(ui) { 44. } else { 28. };
                    send |= self.send_button(ui, &t, &who);
                    self.model_chip(ui, "Model and effort");
                    self.mode_chip(ui);
                    ui.horizontal(|ui| self.file_buttons(ui));
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), side),
                        Layout::top_down(Align::Min),
                        |ui| {
                            egui::ScrollArea::vertical()
                                .max_height(160.)
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::TextEdit::multiline(&mut self.chat.input)
                                            .id(id)
                                            .lock_focus(popup)
                                            .hint_text(hint)
                                            .font(theme::input())
                                            .margin(egui::Margin::symmetric(8, 5))
                                            .desired_width(f32::INFINITY)
                                            .desired_rows(1)
                                            .return_key(Some(egui::KeyboardShortcut::new(
                                                egui::Modifiers::SHIFT,
                                                egui::Key::Enter,
                                            ))),
                                    )
                                })
                                .inner
                        },
                    )
                    .inner
                })
                .inner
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
            r.on_hover_text("Enter sends. Shift+Enter or Ctrl+J adds a line.");
        }
    }

    /// The command popup: while the message starts with `/` and has no space yet, the commands
    /// filtered by what is typed. Up and Down choose, Tab or Enter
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
                        for (i, c) in list.iter().enumerate() {
                            let on = i == self.chat.slash_sel;
                            let r = ui.selectable_label(on, &c.about);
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

    /// The topic picker over the box while the message ends in an `@` word: this project's
    /// topics filtered by what follows it. Up and Down choose, Tab or Enter takes one (it
    /// becomes a chip above the box), a click takes it. True when it shows.
    fn ref_popup(&mut self, ui: &mut Ui, id: egui::Id, focused: bool) -> bool {
        let typed = self.chat.input.clone();
        let Some((at, word)) = prism_core::topics::at_query(&typed) else {
            self.chat.ref_closed = None;
            self.chat.ref_cache = None;
            self.chat.ref_sel = 0;
            return false;
        };
        let (at, word) = (at, word.to_string());
        if self.chat.ref_closed.as_ref() == Some(&typed) {
            return false;
        }
        self.chat.ref_closed = None;
        if focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.chat.ref_closed = Some(typed);
            return false;
        }
        if self.chat.ref_cache.as_ref().map(|c| &c.0) != Some(&word) {
            let here = self.current_chat_id().unwrap_or_default();
            let list = self
                .ws()
                .map(|ws| prism_core::topics::Topics::pickable(ws, &here, &word))
                .unwrap_or_default();
            self.chat.ref_cache = Some((word.clone(), list));
            self.chat.ref_sel = 0;
        }
        let list = self
            .chat
            .ref_cache
            .as_ref()
            .map(|c| c.1.clone())
            .unwrap_or_default();
        let n = list.len();
        let mut pick: Option<usize> = None;
        if n > 0 {
            self.chat.ref_sel = self.chat.ref_sel.min(n - 1);
            if focused {
                ui.input_mut(|i| {
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                        self.chat.ref_sel = (self.chat.ref_sel + 1).min(n - 1);
                    }
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                        self.chat.ref_sel = self.chat.ref_sel.saturating_sub(1);
                    }
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::Tab)
                        || i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                    {
                        pick = Some(self.chat.ref_sel);
                    }
                });
            }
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
                if list.is_empty() {
                    help(ui, "No topic matches");
                }
                egui::ScrollArea::vertical()
                    .max_height(220.0)
                    .show(ui, |ui| {
                        for (i, c) in list.iter().enumerate() {
                            let on = i == self.chat.ref_sel;
                            let r = ui.selectable_label(on, format!("@{}  ·  {}", c.label, c.chat));
                            if on {
                                r.scroll_to_me(None);
                            }
                            if r.clicked() {
                                pick = Some(i);
                            }
                        }
                    });
                if !list.is_empty() {
                    ui.label(
                        RichText::new(
                            "Point to a topic · Up and Down choose · Tab or Enter takes it",
                        )
                        .size(12.0)
                        .color(t.text_secondary),
                    );
                }
            });
        if let Some(i) = pick {
            let c = list[i].clone();
            self.chat.input.truncate(at);
            self.chat.refs.retain(|r| r.0 != c.reference);
            self.chat.refs.push((c.reference, c.label));
            self.chat.ref_cache = None;
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            let end = egui::text::CCursor::new(self.chat.input.chars().count());
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(end)));
            state.store(ui.ctx(), id);
            self.chat.focus_input = true;
        }
        true
    }

    /// The topics pointed to for the next message, as chips above the box; × takes one off.
    fn ref_bar(&mut self, ui: &mut Ui) {
        if self.chat.refs.is_empty() {
            return;
        }
        let mut drop = None;
        ui.horizontal_wrapped(|ui| {
            for (n, (_, label)) in self.chat.refs.iter().enumerate() {
                ui.label(RichText::new(format!("@{label}")).size(12.0));
                let x = crate::widgets::named(
                    crate::widgets::quiet_button(ui, "×"),
                    &format!("Remove reference {label}"),
                );
                if x.clicked() {
                    drop = Some(n);
                }
            }
        });
        if let Some(n) = drop {
            self.chat.refs.remove(n);
        }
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
pub(super) fn insert_newline(ctx: &egui::Context, id: egui::Id, text: &mut String) {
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

fn visible_prompt(prompt: &str) -> String {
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
    ws: Option<&prism_core::workspace::Workspace>,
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
                    let (files, user) = modes::split_attachments(ws, &user);
                    out.push(Item::User {
                        files,
                        text: modes::split_device(&user),
                        cid: None,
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

fn answer(
    ui: &mut Ui,
    blocks: &[crate::markdown::Block],
    when: &str,
    t: &Tokens,
    link: &mut Option<String>,
    who: &str,
) {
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
            if let Some(url) = crate::markdown::show(ui, blocks, t) {
                *link = Some(url);
            }
        });
    });
    ui.add_space(6.0);
}

fn chat_item(
    markdown: &mut crate::markdown::Cache,
    ui: &mut Ui,
    item: &Item,
    t: &Tokens,
    open: &HashSet<String>,
    link: &mut Option<String>,
    who: &str,
) -> Option<String> {
    match item {
        Item::User {
            text,
            queued,
            when,
            files,
            ..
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
                            .selectable(true)
                            .wrap(),
                    );
                });
            });
            if !files.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for path in files {
                        let name = path.rsplit('/').next().unwrap_or_default();
                        let r = button(ui, name);
                        accessible_name(ui.ctx(), &r, &files::label("attach_open", name));
                        if r.clicked() {
                            *link = Some(path.clone());
                        }
                    }
                });
            }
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
            answer(ui, markdown.answer(text), when, t, link, who);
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
                                let full = tool_input_text(name, input);
                                if copy_button(ui, "Copy input", &format!("Copy the {name} input"))
                                {
                                    ui.ctx().copy_text(full.clone());
                                }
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
                                        ui.horizontal(|ui| {
                                            if copy_button(
                                                ui,
                                                "Copy output",
                                                &format!("Copy the {name} output"),
                                            ) {
                                                ui.ctx().copy_text(preview.clone());
                                            }
                                            if copy_button(
                                                ui,
                                                "Copy both",
                                                &format!("Copy the {name} input and output"),
                                            ) {
                                                ui.ctx().copy_text(format!("{full}\n\n{preview}"));
                                            }
                                        });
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
                        rows::show(ui, id, items.len(), 24., |ui, n| {
                            if let Some(t_id) =
                                chat_item(markdown, ui, &items[n], t, open, link, who)
                            {
                                out = Some(t_id);
                            }
                        });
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
/// A small quiet button named for screen readers; true when clicked.
fn copy_button(ui: &mut Ui, text: &str, name: &str) -> bool {
    crate::widgets::named(crate::widgets::quiet_button(ui, text), name).clicked()
}

/// What a tool was asked, in full (what the web app copies): the command, an edit as its removed
/// and added lines, a written file's contents, or the input as it came.
pub(crate) fn tool_input_text(name: &str, input: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(input).unwrap_or(serde_json::Value::Null);
    let text = |k: &str| v.get(k).and_then(|x| x.as_str());
    if let Some(c) = text("command") {
        return c.to_string();
    }
    let lines = |s: &str, mark: &str| {
        s.split('\n')
            .map(|l| format!("{mark}{l}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    if text("file_path").is_some() {
        if name == "Edit" {
            return format!(
                "{}\n{}",
                lines(text("old_string").unwrap_or_default(), "- "),
                lines(text("new_string").unwrap_or_default(), "+ ")
            );
        }
        if name == "Write" {
            return text("content").unwrap_or_default().to_string();
        }
    }
    match serde_json::from_str::<serde_json::Value>(input) {
        Ok(v @ serde_json::Value::Object(_)) => {
            serde_json::to_string_pretty(&v).unwrap_or_else(|_| input.to_string())
        }
        _ => input.to_string(),
    }
}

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
        app.local_files(
            "first",
            vec![files::Draft::restored("x.png".into(), 5, None)],
        );
        app.local_line("second");
        app.chat.input = "draft".into();
        app.on_holder(
            0,
            holder::Update::Failure(anyhow::anyhow!("failed to start")),
        );
        app.on_chat_ended(0);
        assert_eq!(app.chat.files[0].path(), Some("x.png"));
        assert_eq!(app.chat.input, "first\n\nsecond\n\ndraft");
        app.chat.conn = Conn::Starting;
        app.local_line("first");
        assert_eq!(app.chat.waiting.len(), 1);
        assert_eq!(app.chat.waiting[0].1["text"], "first");
    }

    #[test]
    fn a_usage_limit_holds_the_chat_with_its_reset_words_until_the_next_message() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = crate::app::tests::desktop(dir.path());
        let limit = |reason: &str| Event::Unavailable {
            reason: reason.into(),
            resets_at: None,
            resets: "Resets tomorrow at noon".into(),
            detail: String::new(),
        };
        app.on_chat_event(0, limit("unreachable"));
        assert_eq!(
            app.chat.held_limit, None,
            "an unreachable server is not a limit"
        );
        app.on_chat_event(0, limit("usage_limit"));
        assert_eq!(
            app.chat.held_limit.as_deref(),
            Some("Resets tomorrow at noon")
        );
        assert_eq!(
            prism_core::fallback::held_text(app.chat.held_limit.as_deref().unwrap()),
            "Held by a usage limit, Resets tomorrow at noon"
        );
        app.on_chat_event(
            0,
            Event::User {
                text: "again".into(),
                cid: None,
                files: Vec::new(),
            },
        );
        assert_eq!(app.chat.held_limit, None);
    }

    #[test]
    fn stop_waits_for_the_holder() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = crate::app::tests::desktop(dir.path());
        let (tx, _rx) = std::sync::mpsc::channel();
        app.chat.conn = Conn::Local(tx);
        app.chat.busy = true;
        app.stop_chat();
        assert!(app.chat.is_busy());
        app.on_chat_event(
            0,
            Event::Interrupted {
                text: String::new(),
            },
        );
        assert!(!app.chat.is_busy());
    }

    #[test]
    fn stopping_during_start_cancels_waiting_messages() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = crate::app::tests::desktop(dir.path());
        app.chat.conn = Conn::Starting;
        app.local_line("cancel this");
        app.on_chat_started(1, Err("stale".into()));
        assert_eq!(
            app.chat.waiting.len(),
            1,
            "an unrelated failure must not cancel it"
        );
        app.stop_chat();
        assert!(app.chat.waiting.is_empty());
    }
}

#[cfg(test)]
#[path = "../../tests/chat/long.rs"]
mod long_chat;
