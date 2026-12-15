//! The Chat view: a live session (`session.rs`) with streaming text, collapsed tool calls and
//! slash commands. The logic mirrors `prism chat`; only the rendering differs.

use super::app::{App, Cmd, Hit, Msg};
use super::theme::Tok;
use super::widgets::wrap;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use prism_core::lineedit::{Action, Editor, Key};
use prism_core::modes::{self, Kind, Profile};
use prism_core::reload::Item;
use prism_core::session::{self, Delivery, SessionControl};
use prism_core::setup::Overrides;
use prism_core::stream::Event;
use prism_core::topics::{self, Topics};
use prism_core::words;
use prism_core::{catalogue, context, memory};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use std::collections::HashSet;

mod diffview;
mod files;
mod modelpick;
mod msgactions;
mod upkeep;

/// A clickable word in the chat: (line, column, width, command).
type ClickWord = (usize, u16, u16, Cmd);

pub(super) struct ToolResult {
    pub preview: String,
    pub chars: usize,
    pub is_error: bool,
}

pub(super) enum Entry {
    /// `turn`: the message's number in its topic (from 0), what its actions act on.
    User {
        text: String,
        queued: bool,
        at: String,
        turn: Option<usize>,
        /// The names of the files that went with the message.
        files: Vec<String>,
    },
    Assistant {
        text: String,
        at: String,
        turn: Option<usize>,
    },
    Tool {
        id: String,
        name: String,
        input: String,
        result: Option<ToolResult>,
        expanded: bool,
    },
    /// What the model thought: live while it comes, folded when the turn is done.
    Thinking {
        text: String,
        done: bool,
        expanded: bool,
    },
    /// A finished turn's thinking, tool calls and in-between text, as one row.
    Activity {
        summary: String,
        items: Vec<Entry>,
        expanded: bool,
        /// The Code turn's checkpoint while it can be undone.
        checkpoint: Option<String>,
    },
    Note(String),
    /// Machinery for the Logs panel (router and reload notes, token counts); never in the chat.
    Log(String),
    Error(String),
    Summary(String),
}

impl Entry {
    /// A past turn's row, from its tool lines (name, what it did).
    pub(super) fn activity_row(tools: &[(String, String)], checkpoint: Option<String>) -> Entry {
        let items = tools
            .iter()
            .map(|(name, what)| Entry::Tool {
                id: String::new(),
                name: name.clone(),
                input: serde_json::json!({ "description": what }).to_string(),
                result: Some(ToolResult {
                    preview: String::new(),
                    chars: 0,
                    is_error: false,
                }),
                expanded: false,
            })
            .collect();
        Entry::Activity {
            summary: words::activity(tools.iter().map(|(n, _)| n.as_str()), false),
            items,
            expanded: false,
            checkpoint,
        }
    }
}

struct SizeCard {
    reason: String,
    can_continue: bool,
    source: SizeSource,
}

/// A question the host's holder put to the person, with its choices and the box that goes with them.
pub(super) struct AskCard {
    pub(super) id: String,
    pub(super) text: String,
    pub(super) choices: Vec<prism_core::stream::TopicChoice>,
    pub(super) option: Option<prism_core::stream::TopicChoice>,
    pub(super) ticked: bool,
}

#[derive(PartialEq)]
enum SizeSource {
    Local(String),
    Holder(String),
}

impl Chat {
    /// How many cards wait for the person: size, sandbox and switch questions, the topic card,
    /// a pick (replay, handoff question) and a handoff note.
    pub(super) fn open_cards(&self) -> usize {
        usize::from(self.size_card.is_some())
            + usize::from(self.sandbox_card.is_some())
            + usize::from(self.switch_card.is_some())
            + usize::from(self.ask_card.is_some())
            + usize::from(self.probe_card.is_some())
            + usize::from(self.topics.as_ref().is_some_and(|t| t.card().is_some()))
            + usize::from(self.acts.pick.is_some())
            + usize::from(self.acts.note.is_some())
    }
}

pub(super) struct Chat {
    pub items: Vec<Entry>,
    pub input: Editor,
    pub(super) live: Option<SessionControl>,
    pub(super) gen: u64,
    sid: String,
    succeeded: bool,
    /// The workspace context the session was last given: a resumed one gets it again only
    /// when it differs (empty: not known, so it is sent).
    context: String,
    pub(super) model: String,
    /// The model's name for people ("Haiku 5.5"), from the catalogue; empty when unknown.
    name: String,
    /// The effort the next call asks for; empty is the model's default.
    effort: String,
    /// The effort the person chose (`/effort`); `None`: the setting's.
    pub(super) effort_override: Option<String>,
    family: Option<String>,
    pub(super) model_override: Option<String>,
    limit: Option<u64>,
    ctx_tokens: Option<u64>,
    pub cost: f64,
    pub(super) enabled: Vec<String>,
    pub(super) forced: Vec<String>,
    last_prompt: String,
    /// Why the sandbox could not start: the red Needs-you card shows it until answered.
    pub(super) sandbox_card: Option<String>,
    size_card: Option<SizeCard>,
    limits: prism_core::guard::TurnLimits,
    retried: bool,
    selected_tool: Option<usize>,
    scroll: usize,
    page: usize,
    pub confirm_interrupt: bool,
    hints_seen: HashSet<String>,
    pub hint_count: usize,
    restart_when_idle: bool,
    /// The profile the live session was started with.
    profile: Option<Profile>,
    /// What the last message was treated as (the status words).
    pub last_route: Option<Kind>,
    /// A remote chat is being attached (so it is not started twice).
    pub attaching: bool,
    /// Messages typed in a remote chat before its session was attached.
    pub held: Vec<(String, prism_core::modes::SendOpts)>,
    /// Held by a usage limit: the reset words (empty when unknown). Cleared by the next message.
    pub held_limit: Option<String>,
    /// Topics of this chat (`[topics]`): the router, the selector and the offer in front of it.
    pub(super) topics: Option<Topics>,
    /// What the agent said and the files it touched in the turn that is running (for the topic file).
    turn_text: String,
    /// The backend's id of the turn's last assistant message (Edit, Resend and Branch resume there).
    turn_msg: String,
    turn_files: Vec<String>,
    /// The words to show for the next message (what the user typed, without the access line).
    shown: Option<String>,
    /// When the running turn last showed a sign of life (a send or any event).
    pub(super) last_event: Option<std::time::Instant>,
    /// The topic card's form while an offer waits, and whether its name is being typed.
    pub(super) card: Option<topics::CardForm>,
    pub(super) card_naming: bool,
    /// The chosen line of the command popup.
    pub(super) slash_sel: usize,
    /// Topics pointed to with `@` for the next message: (`<chat>/<thread>`, label).
    pub(super) refs: Vec<(String, String)>,
    /// The references of the message being sent to a remote chat (`SendOpts.refs`).
    pub(super) sent_refs: Vec<String>,
    /// Files attached to the next message, saving and converting (`/attach`, a pasted path).
    pub(super) files: Vec<crate::attach::Draft>,
    /// A message that waits for its files to finish converting; it goes when they do.
    pub(super) send_waiting: Option<String>,
    /// The names of the files of the message being sent (shown with it).
    sent_names: Vec<String>,
    /// The saved paths of the files of the message being sent to a remote chat
    /// (`SendOpts.files`).
    pub(super) sent_files: Vec<String>,
    /// The chat's model cannot be reached: the question, until R (retry) or S (stop).
    pub(super) probe_card: Option<upkeep::ProbeCard>,
    /// The fallback entries a chain of unreachable models has tried.
    pub(super) probe_tried: Vec<String>,
    /// The model picker of a chat on a host: the host's choices (what is sent, what is shown).
    pub(super) diff: Option<diffview::DiffView>,
    pub(super) model_card: Option<Vec<(String, String)>>,
    /// When the last turn ended (seconds, `topics::now`), and the cache tier it wrote: when the
    /// chat has been quiet long enough it is compacted in the background.
    pub(super) last_done: u64,
    pub(super) ttl_1h: Option<bool>,
    pub(super) idle_done: bool,
    pub(super) idle_checked: Option<std::time::Instant>,
    /// The `@` word the topic picker lists for (what follows the `@`), its list and chosen line.
    ref_query: Option<String>,
    ref_list: Vec<topics::TopicChoice>,
    ref_sel: usize,
    /// The topic the conversation shows now (a divider marks a change).
    pub(super) shown_topic: Option<String>,
    /// The chat list (Ctrl+L) while it is open.
    pub(super) list: Option<super::chats::ChatList>,
    /// The model Auto switched the chat to (`None`: the small size).
    auto_model: Option<String>,
    /// A message waiting for Auto's router (its number, so a late answer is dropped).
    routing: Option<(u64, Held)>,
    route_gen: u64,
    /// Auto wants another model for a message: the question, until S or K.
    pub(super) switch_card: Option<(prism_core::autoroute::Offer, Held)>,
    /// A question a host's chat holder asks (Auto's model switch, a fallback): its choices as
    /// numbered keys, until answered.
    pub(super) ask_card: Option<AskCard>,
    /// The chat's mode (Ask, Code, Plan), loaded with its first message.
    pub(super) mode: modes::ChatMode,
    pub(super) mode_loaded: bool,
    /// The Code turn running now.
    code_turn: Option<prism_core::checkpoint::CodeTurn>,
    /// Gate files a Code turn changed, until the person answers.
    gates: Option<prism_core::checkpoint::GateCopy>,
    /// A Plan-mode message is with the planner.
    planning: bool,
    /// The messages' actions (Edit, Resend, Branch, the handoff) and what they wait for.
    pub(super) acts: msgactions::Acts,
}

/// A message held back while Auto decides its model.
pub(super) struct Held {
    text: String,
    kind: Kind,
    shown: Option<String>,
}

/// A turn with nothing back for this long says so in one plain sentence.
pub(super) const QUIET_SECS: u64 = 45;

impl Chat {
    pub fn new() -> Chat {
        Chat {
            items: Vec::new(),
            input: Editor::new(),
            live: None,
            gen: 0,
            sid: String::new(),
            succeeded: false,
            context: String::new(),
            model: String::new(),
            name: String::new(),
            effort: String::new(),
            effort_override: None,
            family: None,
            model_override: None,
            limit: None,
            ctx_tokens: None,
            cost: 0.0,
            enabled: Vec::new(),
            forced: Vec::new(),
            last_prompt: String::new(),
            sandbox_card: None,
            size_card: None,
            limits: Default::default(),
            retried: false,
            selected_tool: None,
            scroll: 0,
            page: 10,
            confirm_interrupt: false,
            hints_seen: HashSet::new(),
            hint_count: 0,
            restart_when_idle: false,
            profile: None,
            last_route: None,
            attaching: false,
            held: Vec::new(),
            held_limit: None,
            topics: None,
            turn_text: String::new(),
            turn_msg: String::new(),
            turn_files: Vec::new(),
            shown: None,
            last_event: None,
            card: None,
            card_naming: false,
            slash_sel: 0,
            refs: Vec::new(),
            sent_refs: Vec::new(),
            files: Vec::new(),
            send_waiting: None,
            sent_names: Vec::new(),
            sent_files: Vec::new(),
            probe_card: None,
            probe_tried: Vec::new(),
            diff: None,
            model_card: None,
            last_done: 0,
            ttl_1h: None,
            idle_done: false,
            idle_checked: None,
            ref_query: None,
            ref_list: Vec::new(),
            ref_sel: 0,
            shown_topic: None,
            list: None,
            auto_model: None,
            routing: None,
            route_gen: 0,
            switch_card: None,
            ask_card: None,
            mode: modes::ChatMode::default(),
            mode_loaded: false,
            code_turn: None,
            gates: None,
            planning: false,
            acts: Default::default(),
        }
    }

    /// A reopened chat: the next message resumes `session` (empty: a fresh session).
    pub(super) fn resume_with(&mut self, session: String) {
        self.succeeded = !session.is_empty();
        self.sid = session;
        self.context.clear();
        self.ctx_tokens = None;
        self.scroll = 0;
        self.selected_tool = None;
    }

    /// Auto and the planner can still have a message before a live turn starts.
    pub(super) fn waiting_to_switch(&self) -> bool {
        self.routing.is_some() || self.planning || self.acts.writing
    }

    pub fn busy(&self) -> bool {
        self.live.as_ref().is_some_and(|c| c.is_busy())
    }

    /// The model slot's words: the real model and the effort ("Haiku 5.5 · Default"); under
    /// Auto, "Auto · " and the model it picked.
    pub fn model_label(&self, auto: bool) -> String {
        let auto = auto && self.model_override.is_none();
        if auto {
            return format!("Auto · {}", words::effort(&self.effort));
        }
        if self.model.is_empty() {
            return String::new();
        }
        let name = if self.name.is_empty() {
            words::model_name(&self.model)
        } else {
            self.name.clone()
        };
        format!("{name} · {}", words::effort(&self.effort))
    }

    /// How full the chat's window is, from the session's last call; `None` before the first.
    pub fn context_pct(&self) -> Option<f64> {
        match (self.ctx_tokens, self.limit) {
            (Some(t), Some(l)) if l > 0 => Some(t as f64 * 100.0 / l as f64),
            _ => None,
        }
    }

    fn tools(&self) -> Vec<usize> {
        self.items
            .iter()
            .enumerate()
            .filter(|(_, i)| {
                matches!(
                    i,
                    Entry::Tool { .. } | Entry::Thinking { .. } | Entry::Activity { .. }
                )
            })
            .map(|(n, _)| n)
            .collect()
    }

    /// The live thinking gets `piece` (or is replaced by `whole`, which ends it).
    fn thinking(&mut self, piece: &str, whole: Option<String>) {
        let live = matches!(self.items.last(), Some(Entry::Thinking { done: false, .. }));
        if !live {
            self.items.push(Entry::Thinking {
                text: String::new(),
                done: false,
                expanded: false,
            });
        }
        if let Some(Entry::Thinking { text, done, .. }) = self.items.last_mut() {
            match whole {
                Some(w) => {
                    *text = w;
                    *done = true;
                }
                None => text.push_str(piece),
            }
        }
    }

    /// The turn is done: its thinking, tool calls and in-between text fold into one row; only
    /// the last answer stays open. A turn with neither thinking nor tools keeps its answer only.
    fn fold_turn(&mut self, checkpoint: Option<String>) {
        let start = self
            .items
            .iter()
            .rposition(|i| matches!(i, Entry::User { .. }))
            .map_or(0, |p| p + 1);
        let tail = self.items.split_off(start);
        let busy = |i: &Entry| matches!(i, Entry::Tool { .. } | Entry::Thinking { .. });
        if !tail.iter().any(busy) {
            self.items.extend(tail);
            return;
        }
        let answer = tail
            .iter()
            .rposition(|i| matches!(i, Entry::Assistant { .. }));
        let (mut inner, mut rest) = (Vec::new(), Vec::new());
        for (n, mut i) in tail.into_iter().enumerate() {
            match &mut i {
                Entry::Thinking { done, expanded, .. } => {
                    *done = true;
                    *expanded = false;
                    inner.push(i);
                }
                Entry::Tool { .. } => inner.push(i),
                Entry::Assistant { .. } if Some(n) != answer => inner.push(i),
                _ => rest.push(i),
            }
        }
        let thought = inner.iter().any(|i| matches!(i, Entry::Thinking { .. }));
        let names: Vec<&str> = inner
            .iter()
            .filter_map(|i| match i {
                Entry::Tool { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        let summary = words::activity(names, thought);
        self.items.push(Entry::Activity {
            summary,
            items: inner,
            expanded: false,
            checkpoint,
        });
        self.items.extend(rest);
        self.selected_tool = None;
    }

    /// The row of the turn with checkpoint `id` can't be undone any more.
    fn undone(&mut self, id: &str) {
        for i in &mut self.items {
            if let Entry::Activity { checkpoint, .. } = i {
                if checkpoint.as_deref() == Some(id) {
                    *checkpoint = None;
                }
            }
        }
    }

    fn clear_queued(&mut self) {
        for i in &mut self.items {
            if let Entry::User { queued, .. } = i {
                *queued = false;
            }
        }
    }
}

impl App {
    /// A model id for people: its catalogue name ("Haiku 5.5"), else its family word.
    pub(super) fn model_display(&self, id: &str) -> String {
        let setup = &self.rl.setup;
        setup
            .backend(None)
            .ok()
            .and_then(|b| {
                let m = setup.models.catalogue().find(b.provider()?, id)?;
                Some(m.name.clone())
            })
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| words::model_name(id))
    }

    /// Work out the model the next session will use (and the context limit) without starting it.
    pub(super) fn refresh_model(&mut self) {
        let setup = &self.rl.setup;
        let spec = setup.spec(
            &self.ws,
            Overrides {
                model: self.chat.model_override.as_deref(),
                ..Overrides::default()
            },
        );
        self.chat.model = spec.model.clone();
        self.chat.family = spec.family.clone();
        self.chat.effort = spec.effort.clone();
        self.chat.name = setup
            .catalogue_entry(&spec.backend, &spec.model)
            .map(|m| m.name.clone())
            .unwrap_or_default();
        // The model's own window: its entry's `context_window`, else the catalogue's.
        let setting = self
            .chat
            .model_override
            .clone()
            .or_else(|| self.chat.auto_model.clone())
            .unwrap_or_else(|| setup.config.model.clone());
        self.chat.limit =
            Some(prism_core::settings::model_window(&setup.config, &setting)).filter(|w| *w > 0);
    }

    pub(super) fn chat_note(&mut self, text: String) {
        self.chat.items.push(Entry::Note(text));
    }

    /// A line for the Logs panel only.
    pub(super) fn chat_log(&mut self, text: String) {
        self.chat.items.push(Entry::Log(text));
    }

    /// Close the tool rows still running: the turn is over, so none of them is.
    fn chat_close_tools(&mut self, failed: bool) {
        for i in &mut self.chat.items {
            if let Entry::Tool { result, .. } = i {
                if result.is_none() {
                    *result = Some(ToolResult {
                        preview: String::new(),
                        chars: 0,
                        is_error: failed,
                    });
                }
            }
        }
    }

    pub(super) fn chat_error(&mut self, text: String) {
        self.chat.items.push(Entry::Error(text));
    }

    // ------------------------------------------------------------ the session

    /// Start (or restart) the session on the call profile of `kind`.
    fn chat_start(&mut self, kind: Kind) -> anyhow::Result<()> {
        self.chat_open_topics();
        let setup = &self.rl.setup;
        let resume = if self.chat.succeeded && !self.chat.sid.is_empty() {
            Some(self.chat.sid.clone())
        } else {
            None
        };
        let model = self.chat_model();
        let (profile, mut req) = setup.chat_session(
            &self.ws,
            kind,
            model.as_deref(),
            resume.as_deref(),
            &self.chat.enabled,
        )?;
        if let Some(e) = &self.chat.effort_override {
            req.spec.effort = e.clone();
        }
        // The thinking comes in pieces; the answer's pieces are dropped (the whole one follows).
        req.spec.meta.partial_text = true;
        req.spec.meta.limits = self.chat.limits.clone();
        // After an Edit, a Resend or on a branch: fork the session it came from (its own backend
        // only; another starts fresh, told where the earlier messages are).
        if let Some(f) = self.chat.acts.start_from.take() {
            let backend = req.spec.backend.clone();
            if !prism_core::chatops::fork_spec(&mut req.spec, &f, &backend) {
                req.spec.resume = None;
                self.chat.acts.pointer = true;
                self.chat.acts.switched = !f.backend.is_empty() && f.backend != backend;
            }
        } else if let Some(id) = req.spec.resume.as_deref() {
            // A reopened topic owns its saved id. For a live model change
            // without topics, the previous session supplies the backend.
            let source = self
                .chat
                .topics
                .as_ref()
                .map(|t| t.index.current())
                .filter(|t| t.session == id && !t.backend.is_empty())
                .map_or(self.chat.acts.backend.as_str(), |t| t.backend.as_str());
            if !source.is_empty() && source != req.spec.backend {
                req.spec.resume = None;
                self.chat.acts.pointer = true;
                self.chat.acts.switched = true;
            }
        }
        if let Some(t) = &self.chat.topics {
            // The wall between chats: other chats' topic folders are hidden from the agent.
            for p in t.hide_paths() {
                let rel = p
                    .strip_prefix(&self.ws.root)
                    .unwrap_or(&p)
                    .display()
                    .to_string();
                let rel = rel.replace('\\', "/");
                req.spec.hide.push(p.display().to_string());
                req.spec.deny.push(format!("Read(./{rel})"));
                req.spec.deny.push(format!("Read(./{rel}/**)"));
            }
        }
        // The model chosen for the chat brings its own backend.
        let backend = setup.backend(Some(&req.spec.backend))?;
        // A session it cannot continue (pi's is gone) goes on as a new conversation handed the
        // topic's latest messages, the way its holder does.
        if prism_core::backend::drop_unresumable(backend.as_ref(), &mut req.spec) {
            self.chat.acts.pointer = true;
        }
        self.chat.model = req.spec.model.clone();
        self.chat.family = req.spec.family.clone();
        self.chat.effort = req.spec.effort.clone();
        self.chat.name = setup
            .catalogue_entry(&req.spec.backend, &req.spec.model)
            .map(|m| m.name.clone())
            .unwrap_or_default();
        self.chat.profile = Some(profile);
        req.spec.meta.context_changed =
            req.spec.resume.is_some() && req.spec.meta.first_input != self.chat.context;
        self.chat.context.clone_from(&req.spec.meta.first_input);
        let (control, events) = session::start(&backend, &req)?.into_parts();
        self.chat.acts.backend = req.spec.backend;
        if req.spec.resume.is_none() {
            self.chat.sid.clear();
            self.chat.succeeded = false;
        }
        self.chat.gen += 1;
        let gen = self.chat.gen;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            for event in events {
                if tx.send(Msg::Session { gen, event }).is_err() {
                    return;
                }
            }
            let _ = tx.send(Msg::SessionEnded { gen });
        });
        self.chat.live = Some(control);
        Ok(())
    }

    /// Open this chat's topic index the first time a local session starts (`[topics] enabled`).
    fn chat_open_topics(&mut self) {
        let cfg = &self.rl.setup.config;
        if self.chat.topics.is_some() || self.api.is_remote() || !cfg.topics.enabled {
            return;
        }
        match Topics::open(&self.ws, &cfg.topics, &cfg.backend, None) {
            Ok(t) => self.chat.topics = Some(t),
            Err(e) => self.chat_log(format!("topics are off for this chat: {e:#}")),
        }
    }

    /// What the selector shows in the message line: the topic the next message goes to.
    pub(super) fn topic_chip(&self) -> Option<String> {
        let t = self.chat.topics.as_ref()?;
        let rows = t.selector();
        let auto = rows.first().is_some_and(|r| r.3);
        let label = t.index.current().label.clone();
        // Cut with "…" before the frame's edge cuts it without (U-04).
        let label = if label.is_empty() {
            "new".to_string()
        } else {
            super::widgets::trunc(&label, 32)
        };
        Some(if t.card().is_some() {
            "Topic card: Enter goes on · Esc keeps it here".to_string()
        } else if t.waiting() {
            "Enter = suggested · type n, Enter = new topic · type p, Enter = bring topics"
                .to_string()
        } else if auto {
            format!("Topic: Auto ({label}) · Ctrl+O · Ctrl+L chats")
        } else {
            format!("Topic: {label} (chosen) · Ctrl+O · Ctrl+L chats")
        })
    }

    /// Ctrl+O: Auto, then each topic in turn.
    fn topic_cycle(&mut self) {
        let Some(t) = self.chat.topics.as_mut() else {
            return;
        };
        let rows = t.selector();
        let at = rows.iter().position(|r| r.3).unwrap_or(0);
        let next = &rows[(at + 1) % rows.len()].0;
        let line = if next == "auto" {
            "/topic auto".to_string()
        } else {
            format!("/topic {next}")
        };
        self.chat_submit(&line);
    }

    /// Do what topics asked for: its lines as notes, the thread switch, a restart that takes new
    /// readable folders, text for the next message, and the message itself.
    fn topics_apply(&mut self, reply: topics::Reply) {
        for l in &reply.say {
            self.chat_note(l.clone());
        }
        // The topic shows on the message line; a change gets one divider line.
        if let Some(label) = &reply.topic {
            if self.chat.shown_topic.as_ref() != Some(label) {
                if self.chat.shown_topic.is_some() {
                    self.chat_note(format!("── Topic: {label} ──"));
                }
                self.chat.shown_topic = Some(label.clone());
            }
        }
        let switch = match reply.switch {
            Some(topics::Switch::Fresh) => Some(None),
            Some(topics::Switch::Resume(s)) => Some(Some(s)),
            None => None,
        };
        if let Some(session) = switch {
            if let Some(c) = self.chat.live.take() {
                c.close();
            }
            self.chat.succeeded = session.is_some();
            self.chat.sid = session.unwrap_or_default();
            self.chat.context.clear();
        }
        if reply.restart {
            self.chat_restart();
        }
        if let Some(text) = reply.attach {
            self.chat.forced.push(text);
        }
        if let Some(text) = reply.send {
            self.chat.shown = reply.shown;
            self.chat_message(&text, false);
        }
        if let Some(again) = reply.again {
            self.chat_submit(&again);
        }
    }

    /// The model the chat's session runs: the one chosen, else the one Auto switched to.
    fn chat_model(&self) -> Option<String> {
        self.chat
            .model_override
            .clone()
            .or_else(|| self.chat.auto_model.clone())
    }

    /// The kind of call the live session runs now (ask when there is none).
    fn chat_kind(&self) -> Kind {
        self.chat.profile.as_ref().map_or(Kind::Ask, |p| p.kind)
    }

    /// Make sure the live session runs the profile of `kind`: start one, or restart it with
    /// `--resume` when (and only when) the profile differs. The restart is in the Logs, not here.
    fn chat_ensure(&mut self, kind: Kind) -> anyhow::Result<()> {
        if self.chat.live.is_none() {
            return self.chat_start(kind);
        }
        let model = self.chat_model();
        let (wanted, _) = self.rl.setup.chat_session(
            &self.ws,
            kind,
            model.as_deref(),
            None,
            &self.chat.enabled,
        )?;
        if self.chat.profile.as_ref() != Some(&wanted) {
            self.chat_log(format!(
                "the chat now needs the {} profile: the session restarts with --resume, which costs one uncached turn",
                kind.word()
            ));
            self.chat_restart_as(kind);
        }
        Ok(())
    }

    /// End the running session and start one that resumes it, on the same profile.
    pub(super) fn chat_restart(&mut self) {
        let kind = self.chat_kind();
        self.chat_restart_as(kind);
    }

    fn chat_restart_as(&mut self, kind: Kind) {
        if let Some(c) = self.chat.live.take() {
            c.close();
        }
        self.chat.restart_when_idle = false;
        if let Err(e) = self.chat_start(kind) {
            self.chat_error(format!("{e:#}"));
        }
    }

    pub(super) fn chat_restart_when_idle(&mut self) {
        if self.chat.live.is_none() {
            return;
        }
        if self.chat.busy() {
            self.chat.restart_when_idle = true;
        } else {
            self.chat_restart();
        }
    }

    pub(super) fn chat_ended(&mut self, gen: u64) {
        if gen == self.chat.gen && self.chat.live.is_some() {
            self.chat.live = None;
            self.chat_close_tools(true);
            self.chat_note("The session ended.".into());
        }
    }

    pub(super) fn chat_hints(&mut self, hints: Vec<(String, String)>) {
        self.chat.hint_count = hints.len();
        for (key, line) in hints {
            if self.chat.hints_seen.insert(key) {
                self.chat_log(line);
            }
        }
    }

    pub(super) fn chat_event(&mut self, gen: u64, event: Event) {
        if gen != self.chat.gen {
            return;
        }
        self.chat.last_event = Some(std::time::Instant::now());
        self.act_seen(&event);
        if let Some(turn) = &mut self.chat.code_turn {
            turn.observe(&event);
        }
        match event {
            // The TUI shows whole answers; the pieces are only asked for the thinking.
            Event::TextDelta { .. } => {}
            Event::ThinkingDelta { text } => self.chat.thinking(&text, None),
            Event::Thinking { text } => self.chat.thinking("", Some(text)),
            Event::Init {
                session_id, model, ..
            } => {
                // The model that answers, as the CLI reports it (a family word resolves there).
                if let Some(m) = self
                    .rl
                    .setup
                    .catalogue_entry(&self.chat.acts.backend, &model)
                    .filter(|m| m.id == model && !m.name.is_empty())
                {
                    self.chat.name = m.name.clone();
                }
                // The window the user set on their entry comes first.
                let setting = self
                    .chat
                    .model_override
                    .clone()
                    .or_else(|| self.chat.auto_model.clone())
                    .unwrap_or_else(|| self.rl.setup.config.model.clone());
                let w = prism_core::settings::answered_window(
                    &self.rl.setup.config,
                    &setting,
                    Some(&model).filter(|m| !m.is_empty()).map(|m| m.as_str()),
                );
                if w > 0 {
                    self.chat.limit = Some(w);
                }
                self.chat.sid = session_id;
                if !self.api.is_remote() {
                    self.chat_save_profile();
                }
            }
            Event::Text { text } => {
                let text = prism_core::memory::without_proposal(&text);
                self.chat.turn_text.push_str(&text);
                self.chat.turn_text.push('\n');
                self.chat.clear_queued();
                self.chat.items.push(Entry::Assistant {
                    text,
                    at: super::words::clock_now(),
                    turn: self.chat.acts.cur_turn,
                });
            }
            Event::ToolUse { id, name, input } => {
                for k in ["file_path", "path"] {
                    if let Some(p) = input.get(k).and_then(|v| v.as_str()) {
                        self.chat.turn_files.push(p.to_string());
                    }
                }
                self.chat.items.push(Entry::Tool {
                    id,
                    name,
                    input: input.to_string(),
                    result: None,
                    expanded: false,
                });
                self.chat.selected_tool = Some(self.chat.items.len() - 1);
            }
            Event::ToolResult {
                id,
                is_error,
                preview,
                chars,
            } => {
                for i in &mut self.chat.items {
                    if let Entry::Tool {
                        id: tid, result, ..
                    } = i
                    {
                        if *tid == id {
                            *result = Some(ToolResult {
                                preview: preview.clone(),
                                chars,
                                is_error,
                            });
                        }
                    }
                }
            }
            Event::Usage(u) => {
                self.chat.ctx_tokens =
                    Some(u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens);
                // Which cache tier the turn wrote, from Claude's own usage fields.
                if u.cache_write_1h_tokens > 0 {
                    self.chat.ttl_1h = Some(true);
                } else if u.cache_creation_tokens > 0 && self.chat.acts.backend == "claude" {
                    self.chat.ttl_1h = Some(false);
                }
            }
            Event::Compacted {
                pre_tokens,
                post_tokens,
                ..
            } => {
                self.chat_log(format!("compacted {pre_tokens} -> {post_tokens} tokens"));
                self.chat_note("Older messages were summarised to make room.".into());
            }
            Event::GuardTripped { rule, message } if prism_core::guard::size_limit(&rule) => {
                self.chat_close_tools(true);
                self.chat.clear_queued();
                if self.api.is_remote() {
                    // The holder supplies the available choices in Ask.
                    return;
                }
                self.chat.succeeded = !self.chat.sid.is_empty();
                self.chat_save_answer(&prism_core::stream::Done {
                    session_id: self.chat.sid.clone(),
                    is_error: true,
                    ..Default::default()
                });
                self.chat.size_card = Some(SizeCard {
                    reason: message,
                    can_continue: self.chat.limits.can_extend(&rule),
                    source: SizeSource::Local(rule),
                });
                if let Some(c) = self.chat.live.take() {
                    c.close();
                }
            }
            Event::Ask {
                id, text, choices, ..
            } if id.starts_with("guard-") => {
                self.chat.size_card = Some(SizeCard {
                    reason: text,
                    can_continue: choices.iter().any(|c| c.key == "continue"),
                    source: SizeSource::Holder(id),
                });
            }
            Event::Ask {
                id,
                text,
                choices,
                option,
            } if !choices.is_empty() && self.api.is_remote() => {
                let ticked = option.as_ref().is_some_and(|o| o.on);
                self.chat.ask_card = Some(AskCard {
                    id,
                    text,
                    choices,
                    option,
                    ticked,
                });
            }
            Event::Answered { id, .. } => {
                if self.chat.ask_card.as_ref().is_some_and(|c| c.id == id) {
                    self.chat.ask_card = None;
                }
                if self
                    .chat
                    .size_card
                    .as_ref()
                    .is_some_and(|card| card.source == SizeSource::Holder(id))
                {
                    self.chat.size_card = None;
                }
            }
            Event::GuardTripped { message, .. } => {
                self.chat_close_tools(true);
                self.chat_note(format!("Stopped by a safety limit: {message}"))
            }
            Event::SandboxUnavailable { why } => {
                self.chat_close_tools(true);
                self.chat_log(format!("the sandbox could not start: {why}"));
                self.chat.sandbox_card = Some(why);
            }
            Event::Error { message } => {
                self.chat_close_tools(true);
                self.chat_error(message)
            }
            // A holder says what it does about these in its own notes and questions.
            Event::Unavailable {
                reason,
                resets_at,
                resets,
                detail,
            } if reason == prism_core::fallback::USAGE_LIMIT => {
                self.chat.held_limit = Some(prism_core::fallback::limit_words(
                    &prism_core::fallback::Unavailable {
                        reason,
                        resets_at,
                        resets,
                        detail,
                    },
                ));
            }
            Event::RateLimit { .. }
            | Event::Status { .. }
            | Event::Unavailable { .. }
            | Event::Fallback { .. }
            | Event::Routing { .. } => {}
            Event::Done(d) => self.chat_done(d),
            Event::User { text, cid, files } => self.remote_user_event(text, cid, files),
            Event::Routed { route } => self.remote_routed(&route),
            // What a host's chat holder says (topics, help); its topic list is the host's.
            Event::Note { text } => self.chat_note(text),
            Event::Interrupted { .. } | Event::Topics { .. } => {}
            // A host's chat: its mode, its checkpoints, and its past turns as rows.
            Event::Mode { mode } => {
                if let Some(m) = modes::Mode::parse(&mode) {
                    self.chat.mode.mode = m;
                }
            }
            Event::Checkpoint { id, files } => {
                if !files.is_empty() {
                    let undo = format!("/undo {id}");
                    self.chat_note(
                        prism_core::templates::message(
                            None,
                            "code_turn_changed",
                            &[
                                ("n", &files.len().to_string()),
                                ("files", &files.join(", ")),
                            ],
                        )
                        .replace("/undo", &undo),
                    );
                    if let Some(Entry::Activity { checkpoint, .. }) = self
                        .chat
                        .items
                        .iter_mut()
                        .rev()
                        .find(|i| matches!(i, Entry::Activity { .. }))
                    {
                        *checkpoint = Some(id);
                    }
                }
            }
            Event::Undone { id, .. } => self.chat.undone(&id),
            Event::Activity { tools, checkpoint } => {
                self.chat
                    .items
                    .push(Entry::activity_row(&tools, checkpoint));
            }
            // A host's holder asks before Auto changes the model; the next message keeps it.
            Event::Ask { text, .. } => self.chat_note(text),
            Event::MessageId { id } => self.chat.turn_msg = id,
            Event::Handoff { note, .. } => self.chat_note(note),
            Event::Branched { name, .. } => self.chat_note(name),
            Event::Turn { .. }
            | Event::Rewound { .. }
            | Event::HandoffDone { .. }
            | Event::Window { .. } => {}
        }
    }

    fn chat_save_answer(&mut self, d: &prism_core::stream::Done) {
        let checkpoint = self.chat_end_code_turn();
        self.chat.fold_turn(checkpoint.clone());
        let msg = std::mem::take(&mut self.chat.acts.msg);
        let backend = self.chat.acts.backend.clone();
        if let Some(t) = self.chat.topics.as_mut() {
            let u = &d.usage;
            let ctx = self
                .chat
                .ctx_tokens
                .unwrap_or(u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens);
            let (text, files) = (
                std::mem::take(&mut self.chat.turn_text),
                std::mem::take(&mut self.chat.turn_files),
            );
            // The turn's session and its last message id: where an Edit or a Branch forks.
            let at = topics::now();
            let meta = prism_core::topic_edit::TurnMeta {
                asked: at,
                at,
                cost_usd: d.cost_usd,
                input_tokens: u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens,
                uncached_input_tokens: u.input_tokens,
                output_tokens: d.usage.output_tokens,
                checkpoint,
                session: d.session_id.clone(),
                backend: backend.clone(),
                msg,
                ..Default::default()
            };
            t.turn_done_with(&d.session_id, ctx, &files, &text, &meta);
            t.record_turn(&d.session_id, &backend, &[]);
        }
    }

    fn chat_done(&mut self, d: prism_core::stream::Done) {
        if self.api.is_remote() {
            // The host owns the session: only what the person sees is kept here.
            self.chat.cost += d.cost_usd;
            self.chat.clear_queued();
            self.chat_close_tools(d.is_error);
            self.chat.fold_turn(None);
            self.chat.items.push(Entry::Summary(format!(
                "Cost {}",
                super::words::money(d.cost_usd)
            )));
            return;
        }
        self.chat.cost += d.cost_usd;
        if !d.session_id.is_empty() {
            self.chat.sid = d.session_id.clone();
        }
        self.chat.clear_queued();
        self.chat_close_tools(d.is_error);
        if d.model_rejected {
            self.chat_rejected();
            return;
        }
        self.chat.succeeded = true;
        self.upkeep_turn_done();
        self.chat_save_answer(&d);
        let model = self.chat.model.clone();
        if catalogue::availability(&model) != Some(true) {
            catalogue::mark(&model, true);
        }
        self.chat_log(format!(
            "{} in / {} out tokens · ${:.4}",
            d.usage.input_tokens, d.usage.output_tokens, d.cost_usd
        ));
        self.chat.items.push(Entry::Summary(format!(
            "Cost {}",
            super::words::money(d.cost_usd)
        )));
        self.refresh_hints();
        let asked = context::take_mcp_requests(&self.ws, &d.session_id);
        if !asked.is_empty() {
            for n in &asked {
                if !self.chat.enabled.contains(n) {
                    self.chat.enabled.push(n.clone());
                }
            }
            self.chat_log(format!(
                "attaching {}: the session restarts, which costs one uncached turn",
                self.chat.enabled.join(", ")
            ));
            self.chat_note(format!("Connecting {}…", self.chat.enabled.join(", ")));
            self.chat_restart();
            if let Some(c) = &self.chat.live {
                let _ = c.send(&context::mcp_continuation(&self.ws, &asked));
            }
        } else if self.chat.restart_when_idle {
            self.chat_restart();
        }
        self.act_after_turn(d.is_error);
    }

    /// The backend refused the model for free: mark it, then retry once with the fallback when
    /// the setting was a family.
    fn chat_rejected(&mut self) {
        let model = self.chat.model.clone();
        catalogue::mark(&model, false);
        let provider = self
            .rl
            .setup
            .backend(None)
            .ok()
            .and_then(|b| b.provider().map(str::to_string));
        let next = match (&self.chat.family, &provider, self.chat.retried) {
            (Some(family), Some(p), false) => self.rl.setup.models.fallback(p, &model, family),
            _ => None,
        };
        let Some(next) = next else {
            self.chat_log(format!(
                "model {model} was refused and no substitute is chosen"
            ));
            self.chat_error(
                "Claude refused the chosen model and no other is available. Pick another one in Settings."
                    .into(),
            );
            return;
        };
        self.chat_log(format!(
            "model {model} is not available to this account; retrying once with {}",
            next.id
        ));
        self.chat_note("That model is not available to your account. Trying another one.".into());
        self.chat.retried = true;
        self.chat.model_override = Some(next.id);
        self.chat_restart();
        let prompt = self.chat.last_prompt.clone();
        if let Some(c) = &self.chat.live {
            let _ = c.send(&prompt);
        }
        self.refresh_model();
    }

    // ------------------------------------------------------------ keys

    pub(super) fn chat_key(&mut self, k: KeyEvent) {
        self.chat_key_inner(k);
        self.refs_refresh();
    }

    fn chat_key_inner(&mut self, k: KeyEvent) {
        if self.chat.confirm_interrupt {
            self.chat.confirm_interrupt = false;
            if matches!(k.code, KeyCode::Char('y' | 'Y')) {
                self.chat_interrupt();
            }
            return;
        }
        if k.modifiers == KeyModifiers::CONTROL && k.code == KeyCode::Char('c') {
            if self.chat.busy() {
                self.chat.confirm_interrupt = true;
            } else {
                self.set_flash("Nothing is running. Ctrl+Q quits.", false);
            }
            return;
        }
        if k.modifiers == KeyModifiers::CONTROL && k.code == KeyCode::Char('o') {
            self.topic_cycle();
            return;
        }
        if self.diff_key(k) {
            return;
        }
        if self.chat_list_key(k) {
            return;
        }
        if k.modifiers == KeyModifiers::CONTROL
            && k.code == KeyCode::Char('l')
            && !self.api.is_remote()
        {
            self.chat_list_open();
            return;
        }
        if self.ref_key(k)
            || self.slash_key(k)
            || self.switch_card_key(k)
            || self.probe_card_key(k)
            || self.model_card_key(k)
            || self.file_key(k)
            || self.ask_card_key(k)
            || self.size_card_key(k)
            || self.sandbox_card_key(k)
            || self.topic_card_key(k)
            || self.act_key(k)
        {
            return;
        }
        let empty = self.chat.input.is_empty();
        let offered = self.chat.topics.as_ref().is_some_and(|t| t.waiting());
        if empty && offered && k.code == KeyCode::Enter && k.modifiers.is_empty() {
            self.chat_submit_topics("");
            return;
        }
        let has_tools = !self.chat.tools().is_empty();
        match k.code {
            // Esc never interrupts the agent.
            KeyCode::Esc => self.chat.scroll = 0,
            // Files with no words go as they are.
            KeyCode::Enter if empty && k.modifiers.is_empty() && !self.chat.files.is_empty() => {
                self.chat_submit("")
            }
            KeyCode::Enter if empty && k.modifiers.is_empty() => self.chat_toggle_tool(),
            KeyCode::Char(c @ ('y' | 'r' | 'b')) if k.modifiers == KeyModifiers::CONTROL => {
                self.chat_copy_tool(c)
            }
            KeyCode::Char('g') if k.modifiers == KeyModifiers::CONTROL => self.chat_open_tool(),
            KeyCode::Up if empty && has_tools => self.chat_move_tool(-1),
            KeyCode::Down if empty && has_tools => self.chat_move_tool(1),
            KeyCode::PageUp => self.chat.scroll += self.chat.page,
            KeyCode::PageDown => self.chat.scroll = self.chat.scroll.saturating_sub(self.chat.page),
            _ => {
                // Enter sends; Shift+Enter, Alt+Enter and Ctrl+J add a line (lineedit).
                match crate::chatinput::key_from_event(&k) {
                    None | Some(Key::Interrupt | Key::Eof) => {}
                    Some(key) => {
                        if let Action::Submit(text) = self.chat.input.apply(key) {
                            if !self.act_submit(text.trim()) {
                                self.chat_submit(text.trim());
                            }
                        }
                    }
                }
            }
        }
    }

    pub(super) fn chat_paste(&mut self, text: &str) {
        // A file path pasted on its own is attached, not typed.
        if self.chat.input.is_empty() && self.chat_paste_path(text) {
            return;
        }
        self.chat.input.apply(Key::Paste(text.to_string()));
        self.refs_refresh();
    }

    pub(super) fn chat_mouse(&mut self, m: MouseEvent) {
        match m.kind {
            MouseEventKind::ScrollUp => self.chat.scroll += 3,
            MouseEventKind::ScrollDown => self.chat.scroll = self.chat.scroll.saturating_sub(3),
            _ => {}
        }
    }

    fn chat_interrupt(&mut self) {
        if let Some(c) = &self.chat.live {
            c.interrupt();
        }
        self.chat_close_tools(true);
        self.chat_note("Stopped. Changes made so far stay.".into());
    }

    fn chat_toggle_tool(&mut self) {
        if let Some(
            Entry::Tool { expanded, .. }
            | Entry::Thinking { expanded, .. }
            | Entry::Activity { expanded, .. },
        ) = self
            .chat
            .selected_tool
            .and_then(|i| self.chat.items.get_mut(i))
        {
            *expanded = !*expanded;
        }
    }

    /// Ctrl+Y, Ctrl+R, Ctrl+B on the selected tool row: copy its input, its output, or both
    /// (the whole text, as the web app does).
    fn chat_copy_tool(&mut self, key: char) {
        let Some(Entry::Tool {
            name,
            input,
            result,
            ..
        }) = self.chat.selected_tool.and_then(|i| self.chat.items.get(i))
        else {
            self.set_flash("Select a tool row with Up and Down first.", true);
            return;
        };
        let input = tool_input_text(name, input);
        let output = result
            .as_ref()
            .map(|r| r.preview.clone())
            .unwrap_or_default();
        let (text, what) = match key {
            'y' => (input, "input"),
            'r' => (output, "output"),
            _ => (format!("{input}\n\n{output}"), "input and output"),
        };
        if text.trim().is_empty() {
            self.set_flash("There is nothing to copy here.", true);
            return;
        }
        super::remote_view::copy(&text);
        self.set_flash(format!("Copied the {what}."), false);
    }

    /// Ctrl+G on the selected tool row: open its web address or file in the system's own program
    /// (a page in the browser, an HTML file as a page).
    fn chat_open_tool(&mut self) {
        let Some(Entry::Tool { name, input, .. }) =
            self.chat.selected_tool.and_then(|i| self.chat.items.get(i))
        else {
            self.set_flash("Select a tool row with Up and Down first.", true);
            return;
        };
        let Some(target) = tool_target(name, input) else {
            self.set_flash("This row has no link or file to open.", true);
            return;
        };
        match prism_core::viewer::resolve(&self.ws.root, &target) {
            Ok(prism_core::viewer::Target::Url(u)) => {
                let said = open_outside(&u, &u);
                self.set_flash(said, false);
            }
            Ok(prism_core::viewer::Target::File { rel, abs }) => {
                let said = open_outside(&abs.to_string_lossy(), &rel);
                self.set_flash(said, false);
            }
            Err(e) => self.set_flash(e.to_string(), true),
        }
    }

    fn chat_move_tool(&mut self, d: i32) {
        let tools = self.chat.tools();
        if tools.is_empty() {
            return;
        }
        let at = self
            .chat
            .selected_tool
            .and_then(|s| tools.iter().position(|t| *t == s))
            .unwrap_or(tools.len() - 1) as i32;
        let n = (at + d).clamp(0, tools.len() as i32 - 1) as usize;
        self.chat.selected_tool = Some(tools[n]);
    }

    // ------------------------------------------------------------ sending and commands

    /// Keep the `@` picker's list in step with what is typed: it lists this project's topics
    /// while the message ends in an `@` word.
    fn refs_refresh(&mut self) {
        let typed = self.chat.input.text();
        let q = topics::at_query(&typed).map(|(_, q)| q.to_string());
        if q == self.chat.ref_query {
            return;
        }
        self.chat.ref_sel = 0;
        self.chat.ref_list = match &q {
            Some(q) => {
                let here = self
                    .chat
                    .topics
                    .as_ref()
                    .map(|t| t.index.chat.clone())
                    .unwrap_or_default();
                topics::Topics::pickable(&self.ws, &here, q)
            }
            None => Vec::new(),
        };
        self.chat.ref_query = q;
    }

    /// Keys of the `@` picker: Up and Down choose, Tab or Enter takes the topic (it becomes a
    /// chip on the message line), Backspace on an empty line takes the last chip off.
    fn ref_key(&mut self, k: KeyEvent) -> bool {
        let plain = k.modifiers.is_empty();
        if self.chat.ref_query.is_none() {
            if k.code == KeyCode::Backspace && plain && self.chat.input.is_empty() {
                return self.chat.refs.pop().is_some();
            }
            return false;
        }
        let n = self.chat.ref_list.len();
        if n == 0 {
            return false;
        }
        match k.code {
            KeyCode::Down if plain => self.chat.ref_sel = (self.chat.ref_sel + 1).min(n - 1),
            KeyCode::Up if plain => self.chat.ref_sel = self.chat.ref_sel.saturating_sub(1),
            KeyCode::Tab | KeyCode::Enter if plain || k.code == KeyCode::Tab => {
                let c = self.chat.ref_list[self.chat.ref_sel.min(n - 1)].clone();
                let typed = self.chat.input.text();
                if let Some((at, _)) = topics::at_query(&typed) {
                    self.chat.input.set_text(&typed[..at]);
                }
                self.chat.refs.retain(|r| r.0 != c.reference);
                self.chat.refs.push((c.reference, c.label));
            }
            _ => return false,
        }
        true
    }

    /// The `@` picker's popup.
    fn ref_lines(&self, width: usize) -> Vec<Line<'static>> {
        let th = self.theme;
        if self.chat.ref_query.is_none() {
            return Vec::new();
        }
        let list = &self.chat.ref_list;
        let head = if list.is_empty() {
            "┌ No topic matches"
        } else {
            "┌ Point to a topic · ↑↓ choose · Tab or Enter takes it"
        };
        let mut out = vec![Line::styled(head, th.fg(Tok::Accent))];
        let sel = self.chat.ref_sel.min(list.len().saturating_sub(1));
        let start = sel.saturating_sub(9);
        for (i, c) in list.iter().enumerate().skip(start).take(10) {
            let text = super::widgets::trunc(
                &format!(
                    "{} @{}  {}",
                    if i == sel { "›" } else { " " },
                    c.label,
                    c.chat
                ),
                width.saturating_sub(3),
            );
            let style = if i == sel {
                th.bold(Tok::Accent)
            } else {
                th.text()
            };
            out.push(Line::from(vec![
                Span::styled("│", th.fg(Tok::Accent)),
                Span::styled(text, style),
            ]));
        }
        out
    }

    /// The topics pointed to for this message, taken from the box. On this computer each is a
    /// line that tells the agent where the topic can be read (put before the message); the host
    /// of a remote chat does that from the references in the send options.
    fn chat_take_refs(&mut self) -> Vec<String> {
        let refs = std::mem::take(&mut self.chat.refs);
        if self.api.is_remote() {
            return refs.into_iter().map(|r| r.0).collect();
        }
        let mut restart = false;
        for (r, _) in &refs {
            if let Some((line, again)) = self.chat.topics.as_mut().and_then(|t| t.reference(r)) {
                self.chat.forced.push(line);
                restart |= again;
            }
        }
        if restart {
            self.chat_restart_when_idle();
        }
        Vec::new()
    }

    /// The commands the popup shows for what is typed: the line starts with `/` and has no space.
    fn slash_list(&self) -> Vec<prism_core::slash::Command> {
        let typed = self.chat.input.text();
        if !typed.starts_with('/') || typed.contains(char::is_whitespace) {
            return Vec::new();
        }
        let mut cmds = prism_core::slash::all(Some(&self.ws));
        cmds.extend(files::local_commands());
        prism_core::slash::matching(&cmds, &typed)
            .into_iter()
            .cloned()
            .collect()
    }

    /// Keys of the command popup: Up and Down choose, Tab completes, Enter completes (or sends
    /// a complete command that needs nothing more). False: not a key of the popup.
    fn slash_key(&mut self, k: KeyEvent) -> bool {
        let list = self.slash_list();
        if list.is_empty() {
            self.chat.slash_sel = 0;
            return false;
        }
        let n = list.len();
        let typed = self.chat.input.text();
        let exact = list
            .iter()
            // A command whose arguments are all optional (`[turn]`) goes as it is too.
            .any(|c| typed == format!("/{}", c.name) && (c.args.is_empty() || c.args.starts_with('[')))
            // An old name typed in full is sent as it is.
            || prism_core::slash::all(None)
                .iter()
                .any(|c| c.old.contains(&typed));
        let plain = k.modifiers.is_empty();
        match k.code {
            KeyCode::Down if plain => self.chat.slash_sel = (self.chat.slash_sel + 1).min(n - 1),
            KeyCode::Up if plain => self.chat.slash_sel = self.chat.slash_sel.saturating_sub(1),
            KeyCode::Tab => self.slash_complete(&list),
            KeyCode::Enter if plain && !exact => self.slash_complete(&list),
            _ => return false,
        }
        true
    }

    fn slash_complete(&mut self, list: &[prism_core::slash::Command]) {
        if let Some(c) = list.get(self.chat.slash_sel.min(list.len() - 1)) {
            self.chat.input.set_text(&prism_core::slash::completion(c));
        }
        self.chat.slash_sel = 0;
    }

    /// The popup's lines, grouped by category, the chosen one marked.
    fn slash_lines(&self, width: usize) -> Vec<Line<'static>> {
        let th = self.theme;
        let list = self.slash_list();
        if list.is_empty() {
            return Vec::new();
        }
        let sel = self.chat.slash_sel.min(list.len() - 1);
        // At most 10 lines, scrolled so the chosen one shows.
        let start = sel.saturating_sub(9);
        let mut out = vec![Line::styled(
            "┌ Commands · ↑↓ choose · Tab or Enter completes",
            th.fg(Tok::Accent),
        )];
        let mut last = String::new();
        for (i, c) in list.iter().enumerate().skip(start).take(10) {
            let cat = c.category().to_string();
            if cat != last && !cat.is_empty() {
                out.push(Line::styled(format!("│ {cat}"), th.dim()));
                last = cat;
            }
            let args = if c.args.is_empty() {
                String::new()
            } else {
                format!(" {}", c.args)
            };
            let text = super::widgets::trunc(
                &format!(
                    "{} /{}{args}  {}",
                    if i == sel { "›" } else { " " },
                    c.name,
                    c.about
                ),
                width.saturating_sub(3),
            );
            let style = if i == sel {
                th.bold(Tok::Accent)
            } else {
                th.text()
            };
            out.push(Line::from(vec![
                Span::styled("│", th.fg(Tok::Accent)),
                Span::styled(text, style),
            ]));
        }
        out
    }

    /// The card's form for the waiting offer (a new offer starts a new form).
    fn card_form(&mut self) -> Option<topics::Card> {
        let card = self.chat.topics.as_ref().and_then(|t| t.card());
        match &card {
            Some(c) => {
                let key = topics::CardForm::key_of(c);
                if self.chat.card.as_ref().is_none_or(|f| f.key != key) {
                    self.chat.card = Some(topics::CardForm::new(c));
                    self.chat.card_naming = false;
                }
            }
            None => {
                self.chat.card = None;
                self.chat.card_naming = false;
            }
        }
        card
    }

    /// Keys of the topic card. They are the card's only while the message line is empty (typing is
    /// never blocked; a new message keeps the waiting one here). Numbers or arrows choose, Space
    /// ticks, Right names a new topic or changes the other topic, Enter goes on, Esc keeps it here.
    fn topic_card_key(&mut self, k: KeyEvent) -> bool {
        use topics::{CardChoice, CardRow};
        let Some(card) = self.card_form() else {
            return false;
        };
        let plain = k.modifiers.is_empty() || k.modifiers == KeyModifiers::SHIFT;
        let mut go: Option<CardChoice> = None;
        {
            let form = self.chat.card.as_mut().unwrap();
            if self.chat.card_naming {
                match k.code {
                    KeyCode::Enter => {
                        self.chat.card_naming = false;
                        go = form.choice(&CardRow::New);
                    }
                    KeyCode::Esc => self.chat.card_naming = false,
                    KeyCode::Backspace => {
                        form.name.pop();
                    }
                    KeyCode::Char(c) if plain => form.name.push(c),
                    _ => {}
                }
            } else {
                if !self.chat.input.is_empty() || !plain {
                    return false;
                }
                let rows = form.rows(&card);
                let numbered = topics::CardForm::numbered(&rows);
                match k.code {
                    KeyCode::Up => form.sel = form.sel.saturating_sub(1),
                    KeyCode::Down => form.sel = (form.sel + 1).min(rows.len() - 1),
                    KeyCode::Char(c @ '1'..='9') => {
                        if let Some(at) = numbered.get(c as usize - '1' as usize) {
                            form.sel = *at;
                        }
                    }
                    KeyCode::Char(' ') => form.toggle(&card),
                    KeyCode::Right | KeyCode::Left => match rows.get(form.sel) {
                        Some(CardRow::New) => self.chat.card_naming = true,
                        Some(CardRow::Other) => {
                            let others: Vec<String> = topics::CardForm::others(&card)
                                .map(|t| t.id.clone())
                                .collect();
                            let at = form
                                .other
                                .as_ref()
                                .and_then(|o| others.iter().position(|x| x == o));
                            let n = others.len();
                            let next = match (at, k.code == KeyCode::Right) {
                                (None, _) => 0,
                                (Some(i), true) => (i + 1) % n,
                                (Some(i), false) => (i + n - 1) % n,
                            };
                            form.other = others.get(next).cloned();
                        }
                        _ => return true,
                    },
                    KeyCode::Enter => go = form.chosen(&card),
                    KeyCode::Esc => go = Some(CardChoice::Keep),
                    _ => return false,
                }
            }
        }
        if let Some(c) = go {
            self.chat.card = None;
            if let Some(r) = self.chat.topics.as_mut().and_then(|t| t.choose(c)) {
                self.topics_apply(r);
            }
        }
        true
    }

    /// Only an explicit choice can restart a paused turn.
    fn size_card_key(&mut self, k: KeyEvent) -> bool {
        let Some(card) = &self.chat.size_card else {
            return false;
        };
        if !k.modifiers.is_empty() {
            return false;
        }
        let resume = match k.code {
            KeyCode::Char('c' | 'C') if card.can_continue => true,
            KeyCode::Char('s' | 'S') | KeyCode::Esc => false,
            _ => return true,
        };
        match &card.source {
            SizeSource::Holder(id) => {
                let key = if resume { "continue" } else { "stop" };
                if !self.chat.live.as_ref().is_some_and(|c| c.choose(id, key)) {
                    self.chat_error(prism_core::templates::message(None, "session_ended", &[]));
                }
            }
            SizeSource::Local(rule) if resume && self.chat.limits.extend(rule) => {
                self.chat.size_card = None;
                let text = prism_core::templates::message(Some(&self.ws), "guard_resume", &[]);
                if let Some(t) = &mut self.chat.topics {
                    t.message_here(&text);
                }
                self.chat_deliver(&text, self.chat_kind());
            }
            SizeSource::Local(_) => {
                self.chat.size_card = None;
                self.chat.limits = Default::default();
            }
        }
        true
    }

    /// R runs the message without the sandbox once, C or Esc cancels.
    fn sandbox_card_key(&mut self, k: KeyEvent) -> bool {
        if self.chat.sandbox_card.is_none() || !self.chat.input.is_empty() {
            return false;
        }
        match k.code {
            KeyCode::Char('r' | 'R') if k.modifiers.is_empty() => {
                self.chat.sandbox_card = None;
                prism_core::sandbox::allow_bare_once(&self.ws);
                self.chat_note("Running this message without the sandbox, once.".into());
                let prompt = self.chat.last_prompt.clone();
                if let Some(c) = &self.chat.live {
                    let _ = c.send(&prompt);
                }
                true
            }
            KeyCode::Char('c' | 'C') | KeyCode::Esc if k.modifiers.is_empty() => {
                self.chat.sandbox_card = None;
                self.chat_note("Cancelled. The message was not run.".into());
                true
            }
            _ => false,
        }
    }

    /// Keys of Auto's switch card: S switches, K (or Esc) keeps the model. They are the card's
    /// only while the message line is empty.
    fn switch_card_key(&mut self, k: KeyEvent) -> bool {
        if self.chat.switch_card.is_none() || !self.chat.input.is_empty() {
            return false;
        }
        match k.code {
            KeyCode::Char('s' | 'S') if k.modifiers.is_empty() => {
                self.chat_answer_switch(true);
                true
            }
            KeyCode::Char('k' | 'K') | KeyCode::Esc if k.modifiers.is_empty() => {
                self.chat_answer_switch(false);
                true
            }
            _ => false,
        }
    }

    /// Keys of a holder's question: 1, 2, … pick a choice, O ticks the box that goes with it.
    /// They are the card's only while the message line is empty.
    fn ask_card_key(&mut self, k: KeyEvent) -> bool {
        let Some(card) = self.chat.ask_card.as_mut() else {
            return false;
        };
        if !self.chat.input.is_empty() || !k.modifiers.is_empty() {
            return false;
        }
        let KeyCode::Char(c) = k.code else {
            return false;
        };
        if matches!(c, 'o' | 'O') && card.option.is_some() {
            card.ticked = !card.ticked;
            return true;
        }
        let Some(choice) = c
            .to_digit(10)
            .and_then(|n| n.checked_sub(1))
            .and_then(|n| card.choices.get(n as usize))
        else {
            return false;
        };
        let key = match (&card.option, card.ticked) {
            (Some(o), true) => format!("{}-{}", choice.key, o.key),
            _ => choice.key.clone(),
        };
        let id = card.id.clone();
        if let Some(live) = &self.chat.live {
            live.choose(&id, &key);
        }
        // The host's `Answered` closes the card for everyone; until then it cannot be pressed twice.
        self.chat.ask_card = None;
        true
    }

    /// The holder question's lines: the text, then the numbered choices.
    fn ask_card_lines(&self, width: usize) -> Vec<Line<'static>> {
        let Some(card) = &self.chat.ask_card else {
            return Vec::new();
        };
        let th = self.theme;
        let w = width.saturating_sub(4).max(20);
        let bar = |text: String, style| {
            Line::from(vec![
                Span::styled("│ ", th.fg(Tok::Error)),
                Span::styled(text, style),
            ])
        };
        let mut out = vec![Line::styled("┌ Needs you ──", th.fg(Tok::Error))];
        for l in wrap(&card.text, w) {
            out.push(bar(l, th.text()));
        }
        let keys: Vec<String> = card
            .choices
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{} {}", i + 1, c.label))
            .collect();
        out.push(bar(keys.join("   "), th.fg(Tok::Accent)));
        if let Some(o) = &card.option {
            let mark = if card.ticked { "[x]" } else { "[ ]" };
            out.push(bar(format!("O {mark} {}", o.label), th.dim()));
        }
        out
    }

    /// The switch card's lines: the question, the message that waits, and the two keys.
    fn switch_card_lines(&self, width: usize) -> Vec<Line<'static>> {
        let Some((offer, held)) = &self.chat.switch_card else {
            return Vec::new();
        };
        let th = self.theme;
        let w = width.saturating_sub(4).max(20);
        let bar = |text: String, style| {
            Line::from(vec![
                Span::styled("│ ", th.fg(Tok::Error)),
                Span::styled(text, style),
            ])
        };
        let mut out = vec![Line::styled("┌ Needs you ──", th.fg(Tok::Error))];
        for l in wrap(&offer.text, w) {
            out.push(bar(l, th.text()));
        }
        let shown = held.shown.clone().unwrap_or_else(|| held.text.clone());
        out.push(bar(
            super::widgets::trunc(&format!("Your message: {shown}"), w),
            th.dim(),
        ));
        out.push(bar(offer.keys.clone(), th.fg(Tok::Accent)));
        out
    }

    /// The sandbox card's lines: red, with the reason, what happened to the message and the two keys.
    fn sandbox_card_lines(&self, width: usize) -> Vec<Line<'static>> {
        let Some(why) = &self.chat.sandbox_card else {
            return Vec::new();
        };
        let th = self.theme;
        let w = width.saturating_sub(4).max(20);
        let mut out = vec![Line::styled("┌ Needs you ──", th.fg(Tok::Error))];
        let text = prism_core::sandbox::unavailable_text(why);
        for l in wrap(&text, w) {
            out.push(Line::from(vec![
                Span::styled("│ ", th.fg(Tok::Error)),
                Span::styled(l, th.text()),
            ]));
        }
        out.push(Line::from(vec![
            Span::styled("│ ", th.fg(Tok::Error)),
            Span::styled("Your message was not run.", th.dim()),
        ]));
        out.push(Line::from(vec![
            Span::styled("│ ", th.fg(Tok::Error)),
            Span::styled("R", th.fg(Tok::Error)),
            Span::styled(" Run without it this once   ", th.text()),
            Span::styled("C", th.fg(Tok::Accent)),
            Span::styled(" Cancel", th.text()),
        ]));
        out
    }

    fn card_lines(&mut self, width: usize) -> Vec<Line<'static>> {
        use topics::CardRow;
        let th = self.theme;
        if self.chat.switch_card.is_some() {
            return self.switch_card_lines(width);
        }
        if self.chat.probe_card.is_some() {
            return self.probe_card_lines(width);
        }
        if self.chat.model_card.is_some() {
            return self.model_card_lines(width);
        }
        if self.chat.ask_card.is_some() {
            return self.ask_card_lines(width);
        }
        if let Some(card) = &self.chat.size_card {
            let mut out = vec![Line::styled("┌ Needs you ──", th.fg(Tok::Error))];
            for line in wrap(&card.reason, width.saturating_sub(4).max(20)) {
                out.push(Line::styled(format!("│ {line}"), th.fg(Tok::Error)));
            }
            let key = if card.can_continue {
                "guard_keys"
            } else {
                "guard_stop_key"
            };
            out.push(Line::styled(
                prism_core::templates::message(Some(&self.ws), key, &[]),
                th.fg(Tok::Accent),
            ));
            return out;
        }
        if self.chat.sandbox_card.is_some() {
            return self.sandbox_card_lines(width);
        }
        let Some(card) = self.card_form() else {
            return Vec::new();
        };
        let form = self.chat.card.clone().unwrap();
        let w = width.saturating_sub(4).max(20);
        let fit = |s: String| super::widgets::trunc(&s, w);
        let mut out = Vec::new();
        let top = format!("┌ {} ", fit(card.why.clone()));
        let pad = width.saturating_sub(top.chars().count() + 1);
        out.push(Line::styled(
            format!("{top}{}┐", "─".repeat(pad)),
            th.fg(Tok::Accent),
        ));
        out.push(Line::from(vec![
            Span::styled("│ ", th.fg(Tok::Accent)),
            Span::styled(fit(format!("Your message: {}", card.message)), th.dim()),
        ]));
        let rows = form.rows(&card);
        let mut n = 0;
        for (i, row) in rows.iter().enumerate() {
            let on = form.sel == i;
            let pointer = if on { "›" } else { " " };
            let text = match row {
                CardRow::Keep => {
                    n += 1;
                    format!("{pointer} {n}. Keep it in \"{}\"", card.current)
                }
                CardRow::Move(_, label) => {
                    n += 1;
                    format!("{pointer} {n}. Move it to \"{label}\"")
                }
                CardRow::New => {
                    n += 1;
                    let caret = if self.chat.card_naming { "▏" } else { "" };
                    let how = if self.chat.card_naming {
                        "Enter starts it"
                    } else {
                        "→ to rename"
                    };
                    format!(
                        "{pointer} {n}. Start a new topic: [{}{caret}]  ({how})",
                        form.name
                    )
                }
                CardRow::BringAll => {
                    let all = form.bring.len() == card.topics.len();
                    format!(
                        "{pointer}      [{}] Bring along (with the new topic): all / none",
                        if all { "x" } else { " " }
                    )
                }
                CardRow::Bring(id, label, brief) => {
                    let x = if form.bring.contains(id) { "x" } else { " " };
                    if brief.is_empty() {
                        format!("{pointer}        [{x}] {label}")
                    } else {
                        format!("{pointer}        [{x}] {label} — {brief}")
                    }
                }
                CardRow::Other => {
                    n += 1;
                    let name = form
                        .other
                        .as_ref()
                        .and_then(|o| card.topics.iter().find(|t| &t.id == o))
                        .map_or("choose with ← →".to_string(), |t| t.label.clone());
                    format!("{pointer} {n}. Other topic: < {name} >")
                }
            };
            let style = if on { th.bold(Tok::Accent) } else { th.text() };
            out.push(Line::from(vec![
                Span::styled("│ ", th.fg(Tok::Accent)),
                Span::styled(fit(text), style),
            ]));
        }
        out.push(Line::from(vec![
            Span::styled("│ ", th.fg(Tok::Accent)),
            Span::styled(
                fit(
                    "Number or ↑↓ chooses · Space ticks · Enter goes on · Esc keeps it here".into(),
                ),
                th.dim(),
            ),
        ]));
        out.push(Line::from(vec![
            Span::styled("│ ", th.fg(Tok::Accent)),
            Span::styled(fit(card.hint.clone()), th.dim()),
        ]));
        out.push(Line::styled(
            format!("└{}┘", "─".repeat(width.saturating_sub(2))),
            th.fg(Tok::Accent),
        ));
        out
    }

    /// A line for topics: the answer to an offer, or one of its commands. False when it is neither.
    fn chat_submit_topics(&mut self, line: &str) -> bool {
        if topics::is_edit_command(line) && self.chat.busy() {
            self.chat_note("Wait until the answer is finished, then try again.".into());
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
                self.topics_apply(r);
                true
            }
            None => false,
        }
    }

    fn chat_submit(&mut self, line: &str) {
        // `category:command` names run as the old lines; an old name says its new one.
        let r = prism_core::slash::resolve(Some(&self.ws), line);
        if let Some(h) = r.hint {
            self.chat_note(h);
        }
        let line = r.line.as_str();
        let (name, arg) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        match name {
            "/run:start" if arg.trim().is_empty() => {
                return self.chat_note("Type what the run should do after /run:start.".into())
            }
            "/run:start" => {
                self.switch(super::app::View::Runs);
                return self.start_run(arg.trim().to_string(), String::new());
            }
            "/run:answer" => return self.switch(super::app::View::Runs),
            "/attach" => return self.attach_command(arg),
            "/detach" => return self.detach_command(arg),
            "/open" => {
                // A terminal shows no web page: the system browser does.
                let said = match prism_core::viewer::resolve(&self.ws.root, arg) {
                    Ok(prism_core::viewer::Target::Url(u)) => open_outside(&u, &u),
                    Ok(prism_core::viewer::Target::File { rel, abs }) => {
                        open_outside(&abs.to_string_lossy(), &rel)
                    }
                    Err(e) => e.to_string(),
                };
                return self.chat_note(said);
            }
            n if n.starts_with("/test:") => {
                return self.chat_note(
                    "Put it in front of a run: /run:start /test:none tidy the readme".into(),
                )
            }
            _ => {}
        }
        self.chat_open_topics();
        self.chat_load_mode();
        if self.chat_answer_gates(line.trim()) {
            return;
        }
        if self.act_command(line) {
            return;
        }
        // Files with no words go as they are ("Look at these").
        let only_files = line.is_empty() && !self.chat.files.is_empty();
        if line.is_empty() && !only_files && !self.chat.topics.as_ref().is_some_and(|t| t.waiting())
        {
            return;
        }
        if self.chat_submit_topics(line) {
            return;
        }
        if line.is_empty() && !only_files {
            return;
        }
        let is_command = line.strip_prefix('/').is_some_and(|rest| {
            let word = rest.split_whitespace().next().unwrap_or("");
            !word.is_empty() && !word.contains('/')
        });
        // Attached files go with this message once they are saved and converted.
        let with_files;
        let line = if !is_command && !self.chat.files.is_empty() {
            if !self.files_ready(line) {
                return;
            }
            let Some(text) = self.files_attach(line) else {
                return;
            };
            with_files = text;
            with_files.as_str()
        } else {
            line
        };
        if !is_command {
            self.chat.sent_refs = self.chat_take_refs();
        }
        if is_command {
            self.chat_command(line);
        } else if let Some(r) = self
            .chat
            .topics
            .as_mut()
            .map(|t| t.message(line, topics::now()))
        {
            self.topics_apply(r);
        } else {
            self.chat_message(line, false);
        }
    }

    /// One message: `/web` is research, anything else a plain chat turn (a message sent while a
    /// turn runs joins it, on the profile it has).
    fn chat_message(&mut self, text: &str, web: bool) {
        if self.api.is_remote() {
            // The host runs it: its catalogue, its auth, its profiles.
            return self.remote_send(text, web, None);
        }
        // A message that waits for Auto goes on as it is when another one comes.
        let mine = self.chat.shown.take();
        self.chat_release_held();
        self.chat.shown = mine;
        if !web && self.chat.mode.mode == modes::Mode::Plan {
            return self.chat_plan(text);
        }
        let kind = if web {
            Kind::Research
        } else if self.chat.busy() {
            self.chat_kind()
        } else {
            self.chat.mode.mode.kind()
        };
        self.chat.last_route = Some(kind);
        if kind != Kind::Research && !self.chat.busy() && self.chat_auto_route(text, kind) {
            return;
        }
        self.chat_deliver(text, kind);
    }

    /// On Auto, ask the router (off this thread) which size fits the message; it is held until
    /// the answer. False: not on Auto, the message goes now.
    fn chat_auto_route(&mut self, text: &str, kind: Kind) -> bool {
        let cfg = self.rl.setup.config.clone();
        if !prism_core::autoroute::is_auto(&cfg, self.chat.model_override.as_deref())
            || cfg.chat.router.trim() == "off"
        {
            return false;
        }
        let topic = self.chat.topics.as_ref().map(|t| t.index.current().clone());
        let recent = topic
            .as_ref()
            .map(|t| prism_core::autoroute::recent(&t.messages, text))
            .unwrap_or_default();
        let tokens = self
            .chat
            .ctx_tokens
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
                text: text.to_string(),
                kind,
                shown: self.chat.shown.take(),
            },
        ));
        let (tx, ws, message) = (self.tx.clone(), self.ws.clone(), text.to_string());
        std::thread::spawn(move || {
            let d = prism_core::autoroute::route(&ws, &cfg, &message, &recent, &facts);
            let _ = tx.send(Msg::Routed(gen, d));
        });
        true
    }

    /// The router's answer for the held message `gen`.
    pub(super) fn chat_routed(&mut self, gen: u64, d: Option<prism_core::autoroute::Decision>) {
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
                self.chat_send_held(held);
            }
            Some(Decision::Stay) | None => self.chat_send_held(held),
        }
    }

    fn chat_send_held(&mut self, held: Held) {
        self.chat.shown = held.shown;
        self.chat_deliver(&held.text, held.kind);
    }

    /// Send what waits for Auto (the router or the switch card) as it is.
    fn chat_release_held(&mut self) {
        if let Some((_, held)) = self.chat.routing.take() {
            self.chat_send_held(held);
        }
        if self.chat.switch_card.is_some() {
            self.chat_answer_switch(false);
        }
    }

    /// The person's answer to the switch card.
    fn chat_answer_switch(&mut self, switch: bool) {
        let Some((offer, held)) = self.chat.switch_card.take() else {
            return;
        };
        if switch {
            self.chat.auto_model = Some(offer.to.clone());
        }
        self.chat_note(prism_core::autoroute::answered(
            Some(&self.ws),
            &offer,
            switch,
        ));
        self.chat_send_held(held);
    }

    /// Keep the profile in use with the chat's session id.
    fn chat_save_profile(&self) {
        // A session on another computer keeps its own profile there.
        if self.api.is_remote() {
            return;
        }
        modes::save(
            &self.ws,
            &self.chat.sid,
            &modes::Saved {
                profile: self.chat.profile.as_ref().map(|p| p.kind),
            },
        );
    }

    fn chat_deliver(&mut self, text: &str, kind: Kind) {
        self.chat.held_limit = None;
        // The model cannot be reached: a card asks instead of the turn failing.
        if self.probe_blocks(text, kind) {
            return;
        }
        if let Err(e) = self.chat_ensure(kind) {
            self.chat_error(format!("{e:#}"));
            return;
        }
        let mut turn = prism_core::ext::Turn {
            prompt: text.to_string(),
            model: self.chat.model.clone(),
            tools: Vec::new(),
        };
        self.rl.setup.ext.fire_before_turn(&mut turn);
        // A handoff note rides with the first message of the fresh session; after a rewind
        // that could not fork, the session is told where the earlier messages are.
        if let Some(seed) = self.chat.topics.as_mut().and_then(|t| t.take_seed()) {
            self.chat.forced.push(seed);
        }
        let switched = std::mem::take(&mut self.chat.acts.switched);
        if std::mem::take(&mut self.chat.acts.pointer) {
            if let Some(t) = &self.chat.topics {
                let cfg = &self.rl.setup.config;
                let setting =
                    prism_core::autoroute::chat_setting(cfg, self.chat_model().as_deref());
                let window = prism_core::settings::model_window(cfg, &setting);
                let (chat, topic) = (&t.index.chat, &t.index.current);
                if let Some(earlier) =
                    prism_core::chatops::earlier_messages(&self.ws, chat, topic, window, switched)
                {
                    self.chat.forced.push(earlier);
                }
            }
        }
        if !self.chat.forced.is_empty() {
            let mut parts = std::mem::take(&mut self.chat.forced);
            parts.push(std::mem::take(&mut turn.prompt));
            turn.prompt = parts.join("\n\n");
        }
        if kind == Kind::Code && self.chat.code_turn.is_none() {
            let key = self.chat_mode_key();
            let (turn, note) =
                prism_core::checkpoint::CodeTurn::begin(&self.ws, &key, &mut self.chat.mode);
            if let Some(n) = note {
                self.chat_note(n);
            }
            self.chat.code_turn = Some(turn);
        }
        self.chat.retried = false;
        self.chat.last_prompt = turn.prompt.clone();
        let sent = self.chat.live.as_ref().map(|c| c.send(&turn.prompt));
        self.chat.last_event = Some(std::time::Instant::now());
        match sent {
            Some(Ok(d)) => {
                self.chat.scroll = 0;
                let shown = self.chat.shown.take();
                // The number the topic gave the message (its last one now).
                let turn = self.chat.topics.as_ref().and_then(|t| t.last_turn());
                self.chat.acts.cur_turn = turn;
                let (files, plain) = self.user_words(shown.unwrap_or_else(|| text.to_string()));
                self.chat.items.push(Entry::User {
                    text: plain,
                    queued: d == Delivery::Queued,
                    at: super::words::clock_now(),
                    turn,
                    files,
                });
            }
            Some(Err(e)) => self.chat_error(format!("{e:#}")),
            None => {}
        }
        self.chat_save_profile();
    }

    /// The key the chat's mode and checkpoints are kept under: its topics' chat, else the
    /// terminal's own.
    fn chat_mode_key(&self) -> String {
        self.chat
            .topics
            .as_ref()
            .map(|t| t.index.chat.clone())
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| "tui".into())
    }

    /// The chat's kept mode, the first time it is needed.
    fn chat_load_mode(&mut self) {
        if self.chat.mode_loaded || self.api.is_remote() {
            return;
        }
        self.chat.mode_loaded = true;
        self.chat.mode = modes::chat_mode(&self.ws, &self.chat_mode_key());
    }

    /// `/ask`, `/code`, `/plan`: the next message runs in that mode (the session restarts on
    /// its profile when the tools change).
    fn chat_set_mode(&mut self, word: &str) {
        // An import needs a folder that has no plan yet.
        let kind = word
            .split_whitespace()
            .nth(1)
            .and_then(prism_core::plan::Mode::parse);
        if kind == Some(prism_core::plan::Mode::Import)
            && prism_core::plan::folder(&self.ws) == prism_core::plan::Folder::Planned
        {
            return self.chat_note(prism_core::templates::message(
                Some(&self.ws),
                "import_has_plan",
                &[],
            ));
        }
        self.chat_load_mode();
        let key = self.chat_mode_key();
        let msg = match modes::switch(&self.ws, &key, &mut self.chat.mode, word) {
            Ok(note) => note,
            Err(e) => e,
        };
        self.chat_note(prism_core::templates::message(Some(&self.ws), msg, &[]));
    }

    /// `/undo [turn]`: put back what a Code turn changed.
    fn chat_undo(&mut self, turn: Option<&str>) {
        if self.chat.busy() || self.chat.code_turn.is_some() {
            return self.chat_note(prism_core::templates::message(
                Some(&self.ws),
                "undo_wait",
                &[],
            ));
        }
        let key = self.chat_mode_key();
        let (text, undone) = modes::undo_turn(&self.ws, &key, turn);
        if let Some((id, _)) = undone {
            self.chat.undone(&id);
        }
        self.chat_note(text);
    }

    /// After a Code turn: what it changed, and the question when it changed gate files. The
    /// checkpoint when the turn can be undone.
    fn chat_end_code_turn(&mut self) -> Option<String> {
        let turn = self.chat.code_turn.take()?;
        let key = self.chat_mode_key();
        let end = turn.end(&self.ws, &key);
        let msg = |k: &str, vars: &[(&str, &str)]| {
            prism_core::templates::message(Some(&self.ws), k, vars)
        };
        let mut notes = Vec::new();
        let kept = end.undoable();
        if let Some((_, files)) = end.checkpoint.as_ref().filter(|(_, f)| !f.is_empty()) {
            let n = files.len().to_string();
            notes.push(msg(
                "code_turn_changed",
                &[("n", &n), ("files", &files.join(", "))],
            ));
        }
        if let Some(warning) = end.warning {
            notes.push(warning);
        } else if end.checkpoint.as_ref().is_some_and(|(_, f)| f.is_empty()) {
            notes.push(msg("code_turn_nothing", &[]));
        }
        if !end.gates_changed.is_empty() {
            let files = end.gates_changed.join(", ");
            notes.push(msg("gates_changed_chat", &[("files", &files)]));
            notes.push(msg("gates_line", &[]));
            self.chat.gates = Some(end.gates);
        }
        for n in notes {
            self.chat_note(n);
        }
        kept
    }

    /// The answer to changed gate files: `keep` keeps them, anything else puts them back.
    /// True: the line was the answer.
    fn chat_answer_gates(&mut self, line: &str) -> bool {
        let Some(copy) = self.chat.gates.take() else {
            return false;
        };
        let ws = self.ws.clone();
        let msg =
            |k: &str, vars: &[(&str, &str)]| prism_core::templates::message(Some(&ws), k, vars);
        if line == "keep" {
            let m = msg("gates_kept", &[]);
            self.chat_note(m);
            return true;
        }
        if let Err(e) = copy.restore(&self.ws) {
            let m = msg("undo_failed", &[("why", &format!("{e:#}"))]);
            self.chat_error(m);
        }
        let m = msg("gates_put_back", &[]);
        self.chat_note(m);
        line == "restore"
    }

    /// A Plan-mode message: the planner answers it off this thread.
    fn chat_plan(&mut self, text: &str) {
        if self.chat.planning {
            return self.chat_note(prism_core::templates::message(
                Some(&self.ws),
                "plan_wait",
                &[],
            ));
        }
        self.chat.planning = true;
        self.chat.last_route = None;
        let base = self.chat.shown.take().unwrap_or_else(|| text.to_string());
        let (files, plain) = self.user_words(base);
        self.chat.items.push(Entry::User {
            text: plain,
            queued: false,
            at: super::words::clock_now(),
            turn: None,
            files,
        });
        let (tx, ws, typed) = (self.tx.clone(), self.ws.clone(), text.to_string());
        let (plan, kind, model) = (
            self.chat.mode.plan.clone(),
            self.chat.mode.plan_kind(&self.ws),
            self.chat_model(),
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
            let _ = tx.send(Msg::Planned(r));
        });
    }

    /// The planner's answer.
    pub(super) fn chat_planned(&mut self, r: Result<prism_core::plan::ChatReply, String>) {
        self.chat.planning = false;
        match r {
            Ok(reply) => {
                let key = self.chat_mode_key();
                self.chat.mode.planned(&self.ws, &key, &reply);
                self.chat.cost += reply.cost;
                self.chat.items.push(Entry::Assistant {
                    text: reply.text.clone(),
                    at: super::words::clock_now(),
                    turn: None,
                });
                if let Some(e) = reply.error {
                    self.chat_error(e);
                }
            }
            Err(e) => self.chat_error(e),
        }
    }

    fn chat_command(&mut self, line: &str) {
        let rest = &line[1..];
        let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let args = args.trim();
        if self.api.is_remote() && self.remote_command(name, args) {
            return;
        }
        match name {
            "quit" => self.quit = true,
            "interrupt" => self.chat_interrupt(),
            "ask" | "code" | "plan" => self.chat_set_mode(&format!("{name} {args}")),
            "import" => self.chat_set_mode("plan import"),
            // The Board as a compact column list.
            "board" => {
                let b = prism_core::board::board(&self.ws, &|_| false);
                self.chat_note(prism_core::board::text(&self.ws, &b));
            }
            "undo" => self.chat_undo((!args.is_empty()).then_some(args)),
            "remember" => {
                self.writing_memory();
                match memory::add(&self.ws, args) {
                    Ok(()) => self.chat_note("Remembered.".into()),
                    Err(e) => self.chat_error(format!("{e:#}")),
                }
            }
            "reload" => match Item::parse_list(args) {
                Some(items) => self.reload(&items),
                None => self.chat_error(format!(
                    "unknown item {args:?}; use all or one of: {}",
                    Item::ALL.map(Item::name).join(", ")
                )),
            },
            "model" if args.is_empty() => {
                let label = self.chat.model_label(self.rl.setup.config.model == "auto");
                self.chat_note(format!("model: {label}"));
            }
            "effort" => self.chat_effort(args),
            "diff" => self.chat_diff(args),
            "web" if args.is_empty() => {
                self.chat_note("Type your question after /web.".into());
            }
            "web" => self.chat_message(args, true),
            "model" if args == "auto" => {
                self.chat.model_override = None;
                self.chat.auto_model = None;
                self.refresh_model();
                self.chat_note("Back to Auto: Prism picks the model.".into());
                self.chat_restart_when_idle();
            }
            "model" => {
                self.chat.model_override = Some(args.to_string());
                self.chat.auto_model = None;
                self.refresh_model();
                let label = self.chat.model_label(self.rl.setup.config.model == "auto");
                self.chat_note(format!("model: {label}"));
                self.chat_restart_when_idle();
            }
            "memory" => self.chat_force("memory"),
            "help" => {
                for l in prism_core::slash::help_lines(Some(&self.ws)) {
                    self.chat_note(l);
                }
                let ext: Vec<String> = self
                    .rl
                    .setup
                    .ext
                    .commands()
                    .into_iter()
                    .map(|c| format!("/{}", c.name))
                    .collect();
                if !ext.is_empty() {
                    self.chat_note(format!("Extensions: {}", ext.join("  ")));
                }
                self.chat_note("Context: /skill:NAME  /rules:FILE  /design:NAME  /mcp:NAME".into());
                self.chat_note(
                    "Review: /diff [turn] shows what a Code turn changed.  Effort: /effort [level]"
                        .into(),
                );
            }
            _ if name.starts_with("mcp:") => {
                let server = name.trim_start_matches("mcp:");
                match context::server_exists(&self.ws, server) {
                    Ok(()) => {
                        if !self.chat.enabled.iter().any(|e| e == server) {
                            self.chat.enabled.push(server.to_string());
                        }
                        self.chat_log(format!(
                            "attaching {server}: the session restarts, which costs one uncached turn"
                        ));
                        self.chat_note(format!("Connecting {server}…"));
                        self.chat_restart_when_idle();
                    }
                    Err(e) => self.chat_error(format!("{e:#}")),
                }
            }
            _ if ["skill:", "rules:", "design:"]
                .iter()
                .any(|p| name.starts_with(p)) =>
            {
                self.chat_force(name)
            }
            _ if self.rl.setup.ext.has_command(name) => {
                match self.rl.setup.ext.run_command(name, args) {
                    Ok(t) if t.is_empty() => {}
                    Ok(t) => self.chat_note(t),
                    Err(e) => self.chat_error(format!("{e:#}")),
                }
            }
            _ => self.chat_error(format!("unknown command /{name} (try /help)")),
        }
    }

    /// Put a context item into the next message.
    pub(super) fn chat_force(&mut self, item: &str) {
        // The workspace's own context items, from the machine it is on.
        match self.api.context_item(item) {
            Ok(wrapped) => {
                self.chat_note(format!("{item} will be added to your next message"));
                self.chat.forced.push(wrapped);
            }
            Err(e) => self.chat_error(format!("{e:#}")),
        }
    }

    // ------------------------------------------------------------ drawing

    /// The chat as lines, and the clickable words among them: (line, column, width, command).
    fn chat_lines(&self, width: usize) -> (Vec<Line<'static>>, Vec<ClickWord>) {
        let th = &self.theme;
        let mut out: Vec<Line<'static>> = Vec::new();
        let acts: Vec<ClickWord> = Vec::new();
        let dim = th.dim();
        // Who spoke last, so a run of answer paragraphs and tool rows gets one "Claude" label.
        let mut claude_spoke = false;
        for (n, item) in self.chat.items.iter().enumerate() {
            match item {
                Entry::User {
                    text,
                    queued,
                    at,
                    files,
                    ..
                } => {
                    claude_spoke = false;
                    if self.chat.acts.sel == Some(n) {
                        out.push(Line::styled(
                            format!("› You {at} · Enter: actions"),
                            th.bold(Tok::Accent),
                        ));
                    } else {
                        out.push(Line::styled(format!("  You {at}"), dim));
                    }
                    for f in files {
                        out.push(Line::styled(
                            format!("  ▣ {}", super::widgets::trunc(f, width.saturating_sub(5))),
                            th.fg(Tok::Accent),
                        ));
                    }
                    let lines = wrap(text, width.saturating_sub(3));
                    for (i, l) in lines.iter().enumerate() {
                        let mut spans = vec![Span::styled(
                            if i == 0 { "› " } else { "  " },
                            th.bold(Tok::Accent),
                        )];
                        spans.push(Span::styled(l.clone(), th.bold(Tok::Text)));
                        out.push(Line::from(spans));
                    }
                    if *queued {
                        out.push(Line::styled(format!("  {}", words::QUEUED_NOTE), th.dim()));
                    }
                }
                Entry::Assistant { text, at, .. } => {
                    if self.chat.acts.sel == Some(n) {
                        out.push(Line::styled(
                            format!("› Claude {at} · Enter: actions"),
                            th.bold(Tok::Accent),
                        ));
                        claude_spoke = true;
                    } else if !claude_spoke {
                        out.push(Line::styled(format!("  Claude {at}"), dim));
                        claude_spoke = true;
                    }
                    for l in wrap(text, width.saturating_sub(2)) {
                        out.push(Line::styled(format!("  {l}"), th.text()));
                    }
                }
                Entry::Tool {
                    name,
                    input,
                    result,
                    expanded,
                    ..
                } => {
                    let selected = self.chat.selected_tool == Some(n);
                    let arrow = if *expanded { "▾" } else { "▸" };
                    let (glyph, tok, word) = match result {
                        Some(r) if r.is_error => ("✗", Tok::Error, "Failed"),
                        Some(_) => ("✓", Tok::Ok, "Done"),
                        None => ("◐", Tok::Running, "Running"),
                    };
                    let mut name_style = th.fg(Tok::Text);
                    if selected {
                        name_style = name_style.add_modifier(Modifier::BOLD);
                    }
                    out.push(Line::from(vec![
                        Span::styled(if selected { "› " } else { "  " }, th.fg(Tok::Accent)),
                        Span::styled(format!("{arrow} "), dim),
                        Span::styled(format!("{glyph} "), th.fg(tok)),
                        Span::styled(tool_title(name), name_style),
                        Span::styled(format!("  {word}"), dim),
                    ]));
                    if *expanded {
                        if let Some((label, what)) = tool_what(name, input) {
                            for l in wrap(&format!("{label}: {what}"), width.saturating_sub(6)) {
                                out.push(Line::styled(format!("      {l}"), dim));
                            }
                        }
                        if let Some(r) = result.as_ref().filter(|r| !r.preview.is_empty()) {
                            // The terminal shows the start; the whole result is in the record.
                            let start: String = r.preview.chars().take(400).collect();
                            let text = if self.details {
                                format!("Result ({} characters): {start}", r.chars)
                            } else {
                                format!("Result: {start}")
                            };
                            let style = if r.is_error {
                                th.fg(Tok::Error)
                            } else {
                                th.text()
                            };
                            for l in wrap(&text, width.saturating_sub(6)) {
                                out.push(Line::styled(format!("      {l}"), style));
                            }
                        }
                        if selected {
                            let open = if tool_target(name, input).is_some() {
                                " · Ctrl+G opens it"
                            } else {
                                ""
                            };
                            out.push(Line::styled(
                                format!(
                                    "      Ctrl+Y copies the input · Ctrl+R the output · Ctrl+B both{open}"
                                ),
                                dim,
                            ));
                        }
                        if self.details {
                            for l in wrap(&format!("Raw input: {input}"), width.saturating_sub(6)) {
                                out.push(Line::styled(format!("      {l}"), dim));
                            }
                        }
                    }
                }
                Entry::Thinking {
                    text,
                    done,
                    expanded,
                } => {
                    let selected = self.chat.selected_tool == Some(n);
                    let (glyph, tok, word) = if *done {
                        (if *expanded { "▾" } else { "▸" }, Tok::Ok, "Thought")
                    } else {
                        ("◐", Tok::Running, "Thinking")
                    };
                    out.push(Line::from(vec![
                        Span::styled(if selected { "› " } else { "  " }, th.fg(Tok::Accent)),
                        Span::styled(format!("{glyph} "), th.fg(tok)),
                        Span::styled(word, dim),
                    ]));
                    // Live: the last lines as they come; done: all of it when opened.
                    let lines = wrap(text, width.saturating_sub(6));
                    let show = if !*done {
                        &lines[lines.len().saturating_sub(3)..]
                    } else if *expanded {
                        &lines[..]
                    } else {
                        &[][..]
                    };
                    for l in show {
                        out.push(Line::styled(format!("      {l}"), dim));
                    }
                }
                Entry::Activity {
                    summary,
                    items,
                    expanded,
                    checkpoint,
                } => {
                    let selected = self.chat.selected_tool == Some(n);
                    let mut spans = vec![
                        Span::styled(if selected { "› " } else { "  " }, th.fg(Tok::Accent)),
                        Span::styled(if *expanded { "▾ " } else { "▸ " }, dim),
                        Span::styled("✓ ", th.fg(Tok::Ok)),
                        Span::styled(summary.clone(), th.fg(Tok::Text)),
                    ];
                    if let Some(id) = checkpoint {
                        spans.push(Span::styled(format!("  · /undo {id} puts it back"), dim));
                    }
                    out.push(Line::from(spans));
                    if *expanded {
                        for i in items {
                            match i {
                                Entry::Tool { name, input, .. } => {
                                    // A past turn's tools carry only their one-line "what".
                                    let what = tool_what(name, input)
                                        .map(|(_, w)| w)
                                        .or_else(|| {
                                            let v: serde_json::Value =
                                                serde_json::from_str(input).ok()?;
                                            Some(v.get("description")?.as_str()?.to_string())
                                        })
                                        .map(|w| format!(": {w}"))
                                        .unwrap_or_default();
                                    let line = format!("{}{what}", tool_title(name));
                                    for l in wrap(&line, width.saturating_sub(6)) {
                                        out.push(Line::styled(format!("      {l}"), dim));
                                    }
                                }
                                Entry::Thinking { text, .. } | Entry::Assistant { text, .. } => {
                                    for l in wrap(text, width.saturating_sub(6)) {
                                        out.push(Line::styled(format!("      {l}"), dim));
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                Entry::Note(t) => {
                    for l in wrap(t, width.saturating_sub(2)) {
                        out.push(Line::styled(format!("· {l}"), dim));
                    }
                }
                Entry::Log(t) => {
                    if self.details {
                        for l in wrap(t, width.saturating_sub(2)) {
                            out.push(Line::styled(format!("· {l}"), dim));
                        }
                    }
                }
                Entry::Error(t) => {
                    for l in wrap(t, width.saturating_sub(2)) {
                        out.push(Line::styled(format!("✗ {l}"), th.fg(Tok::Error)));
                    }
                }
                Entry::Summary(t) => out.push(Line::styled(format!("  — {t}"), dim)),
            }
        }
        (out, acts)
    }

    pub(super) fn draw_chat(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let width = area.width as usize;
        let text_w = width.saturating_sub(2).max(1);
        let (rows_all, (crow, ccol)) = input_rows(&self.chat.input, text_w);
        let input_h = rows_all.len().min(INPUT_MAX) as u16;
        if self.chat.diff.is_some() {
            let lines = self.diff_lines(area.height as usize, width);
            f.render_widget(Paragraph::new(lines), area);
            return;
        }
        let mut card = self.chat_list_lines(width);
        if card.is_empty() {
            card = self.attach_lines(width);
        }
        if card.is_empty() {
            card = self.ref_lines(width);
        }
        if card.is_empty() {
            card = self.slash_lines(width);
        }
        if card.is_empty() {
            card = self.card_lines(width);
        }
        if card.is_empty() {
            card = self.act_card_lines(width);
        }
        let card_h = (card.len() as u16).min(area.height / 2);
        let split = Layout::vertical([Constraint::Min(2), Constraint::Length(card_h)]).split(area);
        if card_h > 0 {
            f.render_widget(Paragraph::new(card), split[1]);
        }
        let area = Rect {
            height: split[0].height + if card_h > 0 { 0 } else { split[1].height },
            ..area
        };
        let chips = self.file_chip_lines(width);
        let chips_h = (chips.len() as u16).min(area.height / 4);
        let rows = Layout::vertical([
            Constraint::Min(2),
            Constraint::Length(chips_h),
            Constraint::Length(1),
            Constraint::Length(input_h),
        ])
        .split(area);
        if chips_h > 0 {
            f.render_widget(Paragraph::new(chips), rows[1]);
        }
        let height = rows[0].height as usize;
        self.chat.page = height.saturating_sub(2).max(1);
        let (lines, acts) = self.chat_lines(rows[0].width as usize);
        let max_scroll = lines.len().saturating_sub(height);
        self.chat.scroll = self.chat.scroll.min(max_scroll);
        let end = lines.len() - self.chat.scroll;
        let start = end.saturating_sub(height);
        let mut shown: Vec<Line> = lines[start..end].to_vec();
        for (line, x, w, cmd) in acts {
            if (start..end).contains(&line) {
                let r = Rect::new(
                    rows[0].x + x,
                    rows[0].y + (line - start) as u16,
                    w.min(rows[0].width.saturating_sub(x)),
                    1,
                );
                self.hits.push((r, Hit::Cmd(cmd)));
            }
        }
        if self.chat.items.is_empty() {
            shown.push(Line::styled(
                "  Type a message and press Enter. Shift+Enter adds a line. /help lists the commands.",
                th.dim(),
            ));
            shown.push(Line::styled(
                "  /web QUESTION searches the web; /attach PATH adds a file. Esc never interrupts; Ctrl+C asks first.",
                th.dim(),
            ));
        }
        f.render_widget(Paragraph::new(shown), rows[0]);
        // A hairline, then the input on the paper colour: it grows with what is typed.
        let first_row = (crow + 1)
            .saturating_sub(input_h as usize)
            .min(rows_all.len().saturating_sub(input_h as usize));
        let quiet = self.chat.last_event.map_or(0, |t| t.elapsed().as_secs());
        let mut title = if self.chat.busy() && quiet >= QUIET_SECS {
            // B-03: a turn sat silent for 100 s; say so in one sentence, with the way out.
            format!(" Message · Nothing back for {quiet} s; Ctrl+C stops this answer")
        } else if self.chat.busy() {
            " Message · Claude is working; Enter queues your message".to_string()
        } else {
            " Message".to_string()
        };
        for (_, label) in &self.chat.refs {
            title.push_str(&format!(" · @{label}"));
        }
        if first_row > 0 {
            title.push_str(&format!(
                " · ↑ {first_row} more line{}",
                if first_row == 1 { "" } else { "s" }
            ));
        }
        // What the last message was treated as sits at the right end of the hairline: quiet.
        let route = self
            .chat
            .last_route
            .map_or(String::new(), |k| format!(" {} ", words::kind(k)));
        let chip = match self.topic_chip() {
            Some(t) => format!(" {t} ·{route}"),
            None => route,
        };
        let chip_w = chip.chars().count();
        let fill = width.saturating_sub(title.chars().count() + chip_w + 3);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("─", th.fg(Tok::Hairline)),
                Span::styled(title.clone(), th.dim()),
                Span::styled(format!(" {}", "─".repeat(fill)), th.fg(Tok::Hairline)),
                Span::styled(chip, th.fg(Tok::Accent)),
                Span::styled("─", th.fg(Tok::Hairline)),
            ])),
            rows[2],
        );
        let h = input_h as usize;
        let first = first_row;
        let mut lines: Vec<Line> = Vec::new();
        for (i, r) in rows_all.iter().enumerate().skip(first).take(h) {
            let prefix = if i == 0 { "› " } else { "  " };
            let mut spans = vec![Span::styled(prefix, th.fg(Tok::Accent))];
            if self.chat.input.is_empty() {
                let hint = if self.chat.busy() {
                    "Type while Claude works; Enter queues the message"
                } else {
                    "Enter sends · Shift+Enter or Ctrl+J adds a line"
                };
                spans.push(Span::styled(hint, th.dim()));
            } else {
                spans.push(Span::styled(r.clone(), th.text()));
            }
            lines.push(Line::from(spans));
        }
        f.render_widget(
            Paragraph::new(lines).style(th.on(Tok::Text, Tok::Paper)),
            rows[3],
        );
        if !self.chat.confirm_interrupt {
            f.set_cursor_position((
                rows[3].x + 2 + ccol as u16,
                rows[3].y + (crow - first) as u16,
            ));
        }
    }
}

/// The input grows up to this many rows.
pub(super) const INPUT_MAX: usize = 6;

/// The editor's text as screen rows of `width` columns (long lines wrap), and where the cursor
/// is among them: (row, column).
pub(super) fn input_rows(ed: &Editor, width: usize) -> (Vec<String>, (usize, usize)) {
    let width = width.max(1);
    let (crow, ccol) = ed.cursor();
    let mut rows: Vec<String> = Vec::new();
    let mut cursor = (0, 0);
    for (i, line) in ed.lines().iter().enumerate() {
        let chars: Vec<char> = line.chars().collect();
        let chunks = chars.len() / width + 1;
        if i == crow {
            cursor = (rows.len() + ccol / width, ccol % width);
        }
        for c in 0..chunks {
            rows.push(chars.iter().skip(c * width).take(width).collect());
        }
    }
    (rows, cursor)
}

impl App {
    /// The chat's session id when it has a transcript the context view can read.
    pub(super) fn chat_session_id(&self) -> Option<String> {
        let sid = &self.chat.sid;
        (!sid.is_empty()
            && self
                .ws
                .transcripts_dir()
                .join(format!("{sid}.jsonl"))
                .is_file())
        .then(|| sid.clone())
    }
}

/// What a tool row is called: the job, not the tool's id.
fn tool_title(name: &str) -> String {
    match name {
        "Bash" => "Command".into(),
        "Read" => "Read file".into(),
        "Edit" | "MultiEdit" | "NotebookEdit" => "Edit file".into(),
        "Write" => "Write file".into(),
        "Grep" | "Glob" => "Search".into(),
        "WebFetch" | "WebSearch" => "Web lookup".into(),
        "Task" | "Agent" => "Subagent".into(),
        other => other.to_string(),
    }
}

/// The one fact about a tool call a person wants: `Command: sleep 5`, `File: src/lib.rs`.
/// What a tool was asked, in full: the command, an edit as its removed and added lines, a
/// written file's contents, or the input as it came.
/// The web address or file a tool call is about, when it has one.
fn tool_target(name: &str, input: &str) -> Option<String> {
    match tool_what(name, input)? {
        ("Address" | "File", target) => Some(target),
        _ => None,
    }
}

fn tool_input_text(name: &str, input: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(input).unwrap_or_default();
    let text = |k: &str| v.get(k).and_then(|x| x.as_str());
    if let Some(c) = text("command") {
        return c.to_string();
    }
    let marked = |s: &str, mark: &str| {
        s.split('\n')
            .map(|l| format!("{mark}{l}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    if text("file_path").is_some() {
        match name {
            "Edit" => {
                return format!(
                    "{}\n{}",
                    marked(text("old_string").unwrap_or_default(), "- "),
                    marked(text("new_string").unwrap_or_default(), "+ ")
                )
            }
            "Write" => return text("content").unwrap_or_default().to_string(),
            _ => {}
        }
    }
    if v.is_object() {
        serde_json::to_string_pretty(&v).unwrap_or_else(|_| input.to_string())
    } else {
        input.to_string()
    }
}

fn tool_what(name: &str, input: &str) -> Option<(&'static str, String)> {
    let v: serde_json::Value = serde_json::from_str(input).unwrap_or_default();
    let get = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    let (label, found) = match name {
        "Bash" => ("Command", get("command")),
        "Read" | "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => ("File", get("file_path")),
        "Grep" | "Glob" => ("Looking for", get("pattern")),
        "WebFetch" => ("Address", get("url")),
        "WebSearch" => ("Search", get("query")),
        _ => return None,
    };
    found.map(|f| (label, f))
}

/// The system's opener, ready to be given `target`: `xdg-open` (Linux), `open` (macOS) or
/// `cmd /C start` (Windows).
pub(super) fn opener(target: &str) -> std::process::Command {
    let mut cmd = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else if cfg!(windows) {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", ""]);
        c
    } else {
        std::process::Command::new("xdg-open")
    };
    cmd.arg(target);
    cmd
}

/// Open `target` (an address or a file) in the system's browser; what to tell the person. Tests
/// (`PRISM_TEST_DIR`) never start one.
fn open_outside(target: &str, shown: &str) -> String {
    if cfg!(test) || std::env::var_os("PRISM_TEST_DIR").is_some() {
        return format!("Opening {shown} in your browser.");
    }
    let mut cmd = opener(target);
    let started = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    match started {
        Ok(mut c) => {
            std::thread::spawn(move || {
                let _ = c.wait();
            });
            format!("Opening {shown} in your browser.")
        }
        Err(_) => format!("No browser could be started here. Open it yourself: {target}"),
    }
}
