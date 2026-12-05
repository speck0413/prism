//! The Chat view: a live session (`session.rs`) with streaming text, collapsed tool calls and
//! slash commands. The logic mirrors `harness chat`; only the rendering differs.

use super::app::{App, Cmd, Hit, Msg, View};
use super::theme::Tok;
use super::widgets::wrap;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use harness_core::api::PlanInput;
use harness_core::auto;
use harness_core::lineedit::{Action, Editor, Key};
use harness_core::modes::{self, Kind, Mode, Profile, Route};
use harness_core::reload::Item;
use harness_core::session::{self, Delivery, SessionControl};
use harness_core::setup::Overrides;
use harness_core::stream::Event;
use harness_core::words;
use harness_core::{catalogue, context, memory};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use std::collections::HashSet;

/// A clickable word in the chat: (line, column, width, command).
type ClickWord = (usize, u16, u16, Cmd);

pub(super) struct ToolResult {
    pub preview: String,
    pub chars: usize,
    pub is_error: bool,
}

pub(super) enum Entry {
    User {
        text: String,
        queued: bool,
        at: String,
    },
    Assistant {
        text: String,
        at: String,
    },
    Tool {
        id: String,
        name: String,
        input: String,
        result: Option<ToolResult>,
        expanded: bool,
    },
    Note(String),
    /// Machinery for the Logs panel (router and reload notes, token counts); never in the chat.
    Log(String),
    Error(String),
    Summary(String),
    /// Auto found a request to build something: offers "Make this a task" or an answer.
    Offer,
    /// What the planner did: `added` tasks (with a link to the Board), or nothing.
    Planned {
        text: String,
        added: bool,
    },
}

pub(super) struct Chat {
    pub items: Vec<Entry>,
    pub input: Editor,
    pub(super) live: Option<SessionControl>,
    pub(super) gen: u64,
    sid: String,
    succeeded: bool,
    pub(super) model: String,
    family: Option<String>,
    model_override: Option<String>,
    limit: Option<u64>,
    ctx_tokens: Option<u64>,
    pub cost: f64,
    pub(super) enabled: Vec<String>,
    pub(super) forced: Vec<String>,
    last_prompt: String,
    retried: bool,
    selected_tool: Option<usize>,
    scroll: usize,
    page: usize,
    pub confirm_interrupt: bool,
    hints_seen: HashSet<String>,
    pub hint_count: usize,
    restart_when_idle: bool,
    /// Auto mode: the next message goes to the router, which picks the model (once).
    pub routing: bool,
    /// The router is running; messages typed meanwhile wait here and go out in order.
    router_busy: bool,
    waiting: Vec<String>,
    /// Auto | Chat | Code, for this chat.
    pub mode: Mode,
    /// The profile the live session was started with.
    profile: Option<Profile>,
    /// What the last message was routed to (the status words).
    pub last_route: Option<Route>,
    /// The router picks the model (the config says `auto` and the person has not pinned one).
    auto_model: bool,
    /// The message an offer is about, until it is answered.
    offer: Option<String>,
    /// The newest answer was for a message that looked like a change: it carries "Make this a
    /// task".
    maybe_change: bool,
    /// What the planner was last asked, for "Try again".
    last_plan: Option<PlanInput>,
    /// A remote chat is being attached (so it is not started twice).
    pub attaching: bool,
    /// Messages typed in a remote chat before its session was attached.
    pub held: Vec<(String, harness_core::modes::SendOpts)>,
    /// The workflow tier for the next Code-mode request only (`None`: the configured one).
    pub tier: Option<String>,
}

impl Chat {
    pub fn new(routing: bool) -> Chat {
        Chat {
            items: Vec::new(),
            input: Editor::new(),
            live: None,
            gen: 0,
            sid: String::new(),
            succeeded: false,
            model: String::new(),
            family: None,
            model_override: None,
            limit: None,
            ctx_tokens: None,
            cost: 0.0,
            enabled: Vec::new(),
            forced: Vec::new(),
            last_prompt: String::new(),
            retried: false,
            selected_tool: None,
            scroll: 0,
            page: 10,
            confirm_interrupt: false,
            hints_seen: HashSet::new(),
            hint_count: 0,
            restart_when_idle: false,
            routing,
            router_busy: false,
            waiting: Vec::new(),
            mode: Mode::default(),
            profile: None,
            last_route: None,
            auto_model: routing,
            offer: None,
            maybe_change: false,
            last_plan: None,
            attaching: false,
            held: Vec::new(),
            tier: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.live.as_ref().is_some_and(|c| c.is_busy())
    }

    /// Whether there is an answer to turn into a task.
    pub fn has_reply(&self) -> bool {
        self.items
            .iter()
            .any(|i| matches!(i, Entry::Assistant { .. }))
    }

    /// The model slot's words: its real family name, or that it is picked per message.
    pub fn model_label(&self, _show_models: bool) -> String {
        if self.routing || self.model.is_empty() {
            return words::MODEL_PICKED_PER_MESSAGE.into();
        }
        words::model_name(&self.model)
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
            .filter(|(_, i)| matches!(i, Entry::Tool { .. }))
            .map(|(n, _)| n)
            .collect()
    }

    pub(super) fn clear_queued_pub(&mut self) {
        self.clear_queued();
    }

    pub(super) fn set_offer(&mut self, text: String) {
        self.offer = Some(text);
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
        self.chat.limit = setup.backend(None).ok().and_then(|b| {
            let p = b.provider()?;
            setup
                .models
                .catalogue()
                .find(p, &spec.model)
                .map(|m| m.context)
                .filter(|c| *c > 0)
        });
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
        let setup = &self.rl.setup;
        let backend = setup.backend(None)?;
        let resume = if self.chat.succeeded && !self.chat.sid.is_empty() {
            Some(self.chat.sid.clone())
        } else {
            None
        };
        let (profile, req) = setup.chat_session(
            &self.ws,
            kind,
            self.chat.model_override.as_deref(),
            resume.as_deref(),
            &self.chat.enabled,
        )?;
        self.chat.model = req.spec.model.clone();
        self.chat.family = req.spec.family.clone();
        self.chat.profile = Some(profile);
        let (control, events) = session::start(&backend, &req)?.into_parts();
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
        let (wanted, _) = self.rl.setup.chat_session(
            &self.ws,
            kind,
            self.chat.model_override.as_deref(),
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
    fn chat_restart(&mut self) {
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
        match event {
            Event::Init { session_id, .. } => {
                // A resumed session comes back in the mode it was left in; a new one keeps the
                // mode on screen.
                let resumed = session_id != self.chat.sid;
                self.chat.sid = session_id;
                if !self.api.is_remote() {
                    match modes::recall(&self.ws, &self.chat.sid) {
                        Some(saved) if resumed => self.chat.mode = saved.mode,
                        _ => self.chat_save_mode(),
                    }
                }
            }
            Event::Text { text } => {
                self.chat.clear_queued();
                self.chat.items.push(Entry::Assistant {
                    text,
                    at: super::words::clock_now(),
                });
            }
            Event::ToolUse { id, name, input } => {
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
            }
            Event::Compacted {
                pre_tokens,
                post_tokens,
                ..
            } => {
                self.chat_log(format!("compacted {pre_tokens} -> {post_tokens} tokens"));
                self.chat_note("Older messages were summarised to make room.".into());
            }
            Event::GuardTripped { message, .. } => {
                self.chat_close_tools(true);
                self.chat_note(format!("Stopped by a safety limit: {message}"))
            }
            Event::Error { message } => {
                self.chat_close_tools(true);
                self.chat_error(message)
            }
            Event::RateLimit { .. } | Event::Status { .. } => {}
            Event::Done(d) => self.chat_done(d),
            Event::User { text, cid } => self.remote_user_event(text, cid),
            Event::Routed { route, text } => self.remote_routed(&route, text),
            Event::Planned { added, error } => {
                let r = match error {
                    Some(e) => Err(e),
                    None => Ok(added.into_iter().map(|t| (t.id, t.title)).collect()),
                };
                self.chat_planned(r);
            }
        }
    }

    fn chat_done(&mut self, d: harness_core::stream::Done) {
        if self.api.is_remote() {
            // The host owns the session: only what the person sees is kept here.
            self.chat.cost += d.cost_usd;
            self.chat.clear_queued();
            self.chat_close_tools(d.is_error);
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
        let empty = self.chat.input.is_empty();
        let has_tools = !self.chat.tools().is_empty();
        match k.code {
            // Esc never interrupts the agent.
            KeyCode::Enter if empty && k.modifiers.is_empty() && self.chat.offer.is_some() => {
                self.chat_make_task()
            }
            KeyCode::Esc if self.chat.offer.is_some() => self.chat_answer_anyway(),
            KeyCode::Esc => self.chat.scroll = 0,
            KeyCode::Enter if empty && k.modifiers.is_empty() => self.chat_toggle_tool(),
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
                            self.chat_submit(text.trim());
                        }
                    }
                }
            }
        }
    }

    pub(super) fn chat_paste(&mut self, text: &str) {
        self.chat.input.apply(Key::Paste(text.to_string()));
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
        if let Some(Entry::Tool { expanded, .. }) = self
            .chat
            .selected_tool
            .and_then(|i| self.chat.items.get_mut(i))
        {
            *expanded = !*expanded;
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

    fn chat_submit(&mut self, line: &str) {
        if line.is_empty() {
            return;
        }
        let is_command = line.strip_prefix('/').is_some_and(|rest| {
            let word = rest.split_whitespace().next().unwrap_or("");
            !word.is_empty() && !word.contains('/')
        });
        if is_command {
            self.chat_command(line);
        } else {
            self.chat_message(line, false);
        }
    }

    /// One message, by the chat's mode: Code goes to the planner, `/web` is research, and the
    /// others ask the router what the message is (not while a turn runs: a message sent
    /// mid-turn joins it, on the profile it has).
    fn chat_message(&mut self, text: &str, web: bool) {
        if self.api.is_remote() {
            // The host routes it: its catalogue, its auth, its profiles.
            return self.remote_send(text, web, None);
        }
        let mode = self.chat.mode;
        if !modes::needs_router(mode, web) {
            let route = modes::decide(mode, None, web);
            self.chat_apply(route, text, false);
            return;
        }
        if self.chat.busy() {
            let kind = self.chat_kind();
            self.chat_deliver(text, kind);
            return;
        }
        self.chat_route(text);
    }

    /// One cheap call says what the message is and which model it needs. It runs off the UI
    /// thread; messages typed meanwhile wait and go out in order.
    fn chat_route(&mut self, text: &str) {
        self.chat.items.push(Entry::User {
            text: text.to_string(),
            queued: true,
            at: super::words::clock_now(),
        });
        self.chat.waiting.push(text.to_string());
        if self.chat.router_busy {
            return;
        }
        self.chat.router_busy = true;
        let (tx, ws, message) = (self.tx.clone(), self.ws.clone(), text.to_string());
        std::thread::spawn(move || {
            let routed = harness_core::setup::Setup::load(&ws)
                .map(|setup| auto::route_message(&ws, &setup, &message, setup.config.show_models()))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::Routed(routed));
        });
    }

    pub(super) fn chat_routed(&mut self, routed: Result<auto::Decision, String>) {
        self.chat.router_busy = false;
        let decision = routed.unwrap_or_else(|e| auto::Decision {
            family: self.rl.setup.config.auto.planner.clone(),
            kind: Kind::Ask,
            notes: vec![format!("router failed ({e}); using the default model")],
        });
        for note in decision.notes {
            self.chat_log(note);
        }
        if self.chat.auto_model {
            let family = auto::keep_higher(
                &self.rl.setup,
                self.chat.model_override.as_deref(),
                &decision.family,
            );
            self.chat.model_override = Some(family);
            self.refresh_model();
        }
        self.chat.routing = false;
        let route = modes::decide(self.chat.mode, Some(decision.kind), false);
        for text in std::mem::take(&mut self.chat.waiting) {
            self.chat.clear_queued();
            self.chat_apply(route, &text, true);
        }
    }

    /// Do what `route` says with `text`. `pending`: the message waited for the router and is in
    /// the conversation already, marked queued.
    fn chat_apply(&mut self, route: Route, text: &str, pending: bool) {
        self.chat.last_route = Some(route);
        self.chat.maybe_change = false;
        match route {
            Route::Chat(kind) => {
                if pending {
                    self.chat
                        .items
                        .retain(|i| !matches!(i, Entry::User { text: t, .. } if t == text));
                }
                self.chat_deliver(text, kind);
            }
            Route::Plan => {
                if !pending {
                    self.chat.items.push(Entry::User {
                        text: text.to_string(),
                        queued: false,
                        at: super::words::clock_now(),
                    });
                }
                self.chat_plan(PlanInput::Request(text.to_string()));
            }
            Route::Suggest => {
                self.chat.offer = Some(text.to_string());
                self.chat.items.push(Entry::Offer);
            }
        }
        self.chat_save_mode();
    }

    /// Send the planner a request (in Code mode the message itself, from "Make this a task" the
    /// conversation as the handoff frames it). The answer arrives as `Msg::Planned`. It runs on
    /// the workspace's own machine whichever it is, through the same trait call.
    fn chat_plan(&mut self, input: PlanInput) {
        self.chat.last_plan = Some(input.clone());
        self.chat_note("Planning: turning this into tasks…".into());
        let tier = self.chat.tier.take();
        let (tx, api) = (self.tx.clone(), self.api.clone());
        std::thread::spawn(move || {
            let r = api
                .plan(&input, tier.as_deref())
                .map(|p| {
                    p.added
                        .into_iter()
                        .map(|t| (t.id, t.title))
                        .collect::<Vec<_>>()
                })
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::Planned(r));
        });
    }

    pub(super) fn chat_planned(&mut self, r: Result<Vec<(u32, String)>, String>) {
        // The outcome replaces "Planning…".
        if let Some(i) = self
            .chat
            .items
            .iter()
            .rposition(|i| matches!(i, Entry::Note(t) if t.starts_with("Planning")))
        {
            self.chat.items.remove(i);
        }
        self.chat.maybe_change = false;
        match r {
            Ok(added) => {
                // The new tasks show in the sidebar and on the Board at once.
                self.board.refresh(&*self.api);
                self.chat.items.push(Entry::Planned {
                    text: words::planned(&added),
                    added: !added.is_empty(),
                });
            }
            Err(e) => {
                self.chat_log(format!("planning failed: {e}"));
                self.chat.items.push(Entry::Planned {
                    text: words::NOT_PLANNED.into(),
                    added: false,
                });
            }
        }
    }

    /// "Make this a task": the conversation so far becomes the planner's request.
    pub(super) fn chat_make_task(&mut self) {
        let turns: Vec<(bool, String)> = self
            .chat
            .items
            .iter()
            .filter_map(|i| match i {
                Entry::User { text, .. } => Some((true, text.clone())),
                Entry::Assistant { text, .. } => Some((false, text.clone())),
                _ => None,
            })
            .collect();
        if turns.is_empty() {
            self.set_flash("Pick a chat answer first.", true);
            return;
        }
        self.chat_resolve_offer();
        // The words that frame the chat for the planner are the workspace's own templates, on the
        // machine the planner runs on.
        self.chat_plan(PlanInput::Chat(turns));
    }

    /// "Just answer": the offered message goes to the chat as a question.
    pub(super) fn chat_answer_anyway(&mut self) {
        if let Some(text) = self.chat.offer.take() {
            self.chat.items.retain(|i| !matches!(i, Entry::Offer));
            if self.api.is_remote() {
                self.chat
                    .items
                    .retain(|i| !matches!(i, Entry::User { text: t, .. } if *t == text));
                self.remote_send(&text, false, Some(Kind::Ask));
                self.chat.maybe_change = true;
                return;
            }
            self.chat_deliver_shown(&text, Kind::Ask);
            self.chat.maybe_change = true;
        }
    }

    fn chat_resolve_offer(&mut self) {
        self.chat.offer = None;
        self.chat.items.retain(|i| !matches!(i, Entry::Offer));
    }

    /// Ask the planner again with the request it had.
    pub(super) fn chat_try_plan_again(&mut self) {
        if let Some(r) = self.chat.last_plan.clone() {
            self.chat_plan(r);
        }
    }

    /// Step to the next mode (Alt+M).
    pub(super) fn chat_cycle_mode(&mut self) {
        let next = self.chat.mode.next();
        self.chat_set_mode(next);
    }

    pub(super) fn chat_set_mode(&mut self, mode: Mode) {
        self.chat.mode = mode;
        self.chat.last_route = None;
        self.chat_save_mode();
    }

    /// Step the workflow for the next Code-mode request: the configured tier, then the others.
    pub(super) fn chat_cycle_tier(&mut self) {
        let current = self.chat.tier.clone().unwrap_or_else(|| self.flow_tier());
        let next = words::next_workflow(&current).to_string();
        self.chat.tier = (next != self.flow_tier()).then_some(next);
    }

    /// The tier the next Code-mode request uses, in words.
    pub(super) fn tier_label(&self) -> String {
        words::workflow(&self.chat.tier.clone().unwrap_or_else(|| self.flow_tier())).to_string()
    }

    /// Keep the mode (and the profile in use) with the chat's session id.
    fn chat_save_mode(&self) {
        // A session on another computer keeps its own mode there.
        if self.api.is_remote() {
            return;
        }
        modes::save(
            &self.ws,
            &self.chat.sid,
            &modes::Saved {
                mode: self.chat.mode,
                profile: self.chat.profile.as_ref().map(|p| p.kind),
            },
        );
    }

    /// Deliver a message that is already in the conversation (an answered offer).
    fn chat_deliver_shown(&mut self, text: &str, kind: Kind) {
        self.chat.last_route = Some(Route::Chat(kind));
        self.chat
            .items
            .retain(|i| !matches!(i, Entry::User { text: t, .. } if t == text));
        self.chat_deliver(text, kind);
    }

    fn chat_deliver(&mut self, text: &str, kind: Kind) {
        let mut turn = harness_core::ext::Turn {
            prompt: text.to_string(),
            model: self.chat.model.clone(),
            tools: Vec::new(),
        };
        self.rl.setup.ext.fire_before_turn(&mut turn);
        if !self.chat.forced.is_empty() {
            let mut parts = std::mem::take(&mut self.chat.forced);
            parts.push(std::mem::take(&mut turn.prompt));
            turn.prompt = parts.join("\n\n");
        }
        if let Err(e) = self.chat_ensure(kind) {
            self.chat_error(format!("{e:#}"));
            return;
        }
        self.chat.retried = false;
        self.chat.last_prompt = turn.prompt.clone();
        let sent = self.chat.live.as_ref().map(|c| c.send(&turn.prompt));
        match sent {
            Some(Ok(d)) => {
                self.chat.scroll = 0;
                self.chat.items.push(Entry::User {
                    text: text.to_string(),
                    queued: d == Delivery::Queued,
                    at: super::words::clock_now(),
                });
            }
            Some(Err(e)) => self.chat_error(format!("{e:#}")),
            None => {}
        }
        self.chat_save_mode();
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
            "remember" => match memory::add(&self.ws, args) {
                Ok(()) => self.chat_note("Remembered.".into()),
                Err(e) => self.chat_error(format!("{e:#}")),
            },
            "reload" => match Item::parse_list(args) {
                Some(items) => self.reload(&items),
                None => self.chat_error(format!(
                    "unknown item {args:?}; use all or one of: {}",
                    Item::ALL.map(Item::name).join(", ")
                )),
            },
            "model" if args.is_empty() => {
                let label = self.chat.model_label(self.rl.setup.config.show_models());
                self.chat_note(format!("model: {label}"));
            }
            "web" if args.is_empty() => {
                self.chat_note("Type your question after /web.".into());
            }
            "web" => self.chat_message(args, true),
            "task" => self.chat_make_task(),
            "mode" if args.is_empty() => {
                let hint = words::mode_hint(self.chat.mode);
                self.chat_note(format!("mode: {}. {hint}", words::mode(self.chat.mode)));
            }
            "mode" => match Mode::parse(args) {
                Some(m) => self.chat_set_mode(m),
                None => self.chat_error("use /mode auto, /mode chat or /mode code".into()),
            },
            "model" if auto::is_auto(args) => {
                self.chat.routing = true;
                self.chat.auto_model = true;
                self.chat.model_override = None;
                self.chat_note("Auto: the next message picks its own model.".into());
            }
            "model" => {
                self.chat.routing = false;
                self.chat.auto_model = false;
                self.chat.model_override = Some(args.to_string());
                self.refresh_model();
                let label = self.chat.model_label(self.rl.setup.config.show_models());
                self.chat_note(format!("model: {label}"));
                self.chat_restart_when_idle();
            }
            "memory" => self.chat_force("memory"),
            "help" => {
                let mut cmds: Vec<String> = [
                    "/remember FACT",
                    "/reload [item|all]",
                    "/skill:NAME",
                    "/rules:FILE",
                    "/design:NAME",
                    "/memory",
                    "/mcp:NAME",
                    "/model [NAME|auto]",
                    "/web QUESTION",
                    "/mode [auto|chat|code]",
                    "/task",
                    "/interrupt",
                    "/quit",
                ]
                .map(String::from)
                .to_vec();
                cmds.extend(
                    self.rl
                        .setup
                        .ext
                        .commands()
                        .into_iter()
                        .map(|c| format!("/{} (extension)", c.name)),
                );
                self.chat_note(format!("commands: {}", cmds.join("  ")));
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
        let mut acts: Vec<ClickWord> = Vec::new();
        // The newest reply gets the "Make this a task" button once the turn is over.
        let last_reply = self
            .chat
            .items
            .iter()
            .rposition(|i| matches!(i, Entry::Assistant { .. }))
            .filter(|_| !self.chat.busy());
        let dim = th.dim();
        // Who spoke last, so a run of answer paragraphs and tool rows gets one "Claude" label.
        let mut claude_spoke = false;
        for (n, item) in self.chat.items.iter().enumerate() {
            match item {
                Entry::User { text, queued, at } => {
                    claude_spoke = false;
                    out.push(Line::styled(format!("  You {at}"), dim));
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
                Entry::Assistant { text, at } => {
                    if !claude_spoke {
                        out.push(Line::styled(format!("  Claude {at}"), dim));
                        claude_spoke = true;
                    }
                    for l in wrap(text, width.saturating_sub(2)) {
                        out.push(Line::styled(format!("  {l}"), th.text()));
                    }
                    if last_reply == Some(n) && self.chat.maybe_change {
                        let label = format!("[{}]", words::MAKE_TASK);
                        acts.push((out.len(), 2, label.chars().count() as u16, Cmd::MakeTask));
                        out.push(Line::styled(format!("  {label}"), th.fg(Tok::Accent)));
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
                            let text = if self.details {
                                format!("Result ({} characters): {}", r.chars, r.preview)
                            } else {
                                format!("Result: {}", r.preview)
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
                        if self.details {
                            for l in wrap(&format!("Raw input: {input}"), width.saturating_sub(6)) {
                                out.push(Line::styled(format!("      {l}"), dim));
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
                Entry::Planned { text, added } => {
                    claude_spoke = false;
                    if *added {
                        let link = format!("[{}]", words::OPEN_ON_BOARD);
                        let head = format!("· {text} · ");
                        let x = head.chars().count() as u16;
                        acts.push((
                            out.len(),
                            x,
                            link.chars().count() as u16,
                            Cmd::Go(View::Board),
                        ));
                        out.push(Line::from(vec![
                            Span::styled(head, dim),
                            Span::styled(link, th.fg(Tok::Accent)),
                        ]));
                    } else {
                        out.push(Line::styled(format!("✗ {text}"), th.fg(Tok::Error)));
                        let (add, again) = (
                            format!("[{}]", words::ADD_TASK),
                            format!("[{}]", words::TRY_AGAIN),
                        );
                        let (aw, tw) = (add.chars().count() as u16, again.chars().count() as u16);
                        acts.push((out.len(), 2, aw, Cmd::AddTask));
                        acts.push((out.len(), 4 + aw, tw, Cmd::TryPlan));
                        out.push(Line::from(vec![
                            Span::raw("  "),
                            Span::styled(add, th.bold(Tok::Accent)),
                            Span::raw("  "),
                            Span::styled(again, th.fg(Tok::Accent)),
                        ]));
                    }
                }
                Entry::Offer => {
                    claude_spoke = false;
                    out.push(Line::styled(format!("· {}", words::OFFER), dim));
                    let (make, answer) = (
                        format!("[{}]", words::MAKE_TASK),
                        format!("[{}]", words::JUST_ANSWER),
                    );
                    let (mw, aw) = (make.chars().count() as u16, answer.chars().count() as u16);
                    acts.push((out.len(), 2, mw, Cmd::MakeTask));
                    acts.push((out.len(), 4 + mw, aw, Cmd::AnswerAnyway));
                    out.push(Line::from(vec![
                        Span::raw("  "),
                        Span::styled(make, th.bold(Tok::Accent)),
                        Span::raw("  "),
                        Span::styled(answer, th.fg(Tok::Accent)),
                    ]));
                    out.push(Line::styled("  Enter make a task · Esc just answer", dim));
                }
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
        let rows = Layout::vertical([
            Constraint::Min(2),
            Constraint::Length(1),
            Constraint::Length(input_h),
        ])
        .split(area);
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
                format!("  {} Alt+M changes it.", words::mode_hint(self.chat.mode)),
                th.dim(),
            ));
            shown.push(Line::styled(
                "  Esc never interrupts; Ctrl+C asks first.",
                th.dim(),
            ));
        }
        f.render_widget(Paragraph::new(shown), rows[0]);
        // A hairline, then the input on the paper colour: it grows with what is typed.
        let first_row = (crow + 1)
            .saturating_sub(input_h as usize)
            .min(rows_all.len().saturating_sub(input_h as usize));
        let mut title = if self.chat.busy() {
            " Message · Claude is working; Enter queues your message".to_string()
        } else {
            " Message".to_string()
        };
        if first_row > 0 {
            title.push_str(&format!(
                " · ↑ {first_row} more line{}",
                if first_row == 1 { "" } else { "s" }
            ));
        }
        // The mode chip sits at the right end of the hairline: quiet, and a click steps it.
        // Code mode also says which workflow the next request gets; Alt+W changes that one only.
        let mode_chip = format!(
            " {} · Alt+M ",
            words::mode_status(self.chat.mode, self.chat.last_route)
        );
        let tier_chip = if self.chat.mode == Mode::Code {
            format!(" Workflow: {} · Alt+W │", self.tier_label())
        } else {
            String::new()
        };
        let (mode_w, tier_w) = (mode_chip.chars().count(), tier_chip.chars().count());
        let chip = format!("{tier_chip}{mode_chip}");
        let chip_w = mode_w + tier_w;
        let fill = width.saturating_sub(title.chars().count() + chip_w + 3);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("─", th.fg(Tok::Hairline)),
                Span::styled(title.clone(), th.dim()),
                Span::styled(format!(" {}", "─".repeat(fill)), th.fg(Tok::Hairline)),
                Span::styled(chip, th.fg(Tok::Accent)),
                Span::styled("─", th.fg(Tok::Hairline)),
            ])),
            rows[1],
        );
        let chip_x = rows[1].x + width.saturating_sub(chip_w + 1) as u16;
        if tier_w > 0 {
            self.hits.push((
                Rect::new(chip_x, rows[1].y, tier_w as u16, 1),
                Hit::Cmd(Cmd::CycleTier),
            ));
        }
        self.hits.push((
            Rect::new(chip_x + tier_w as u16, rows[1].y, mode_w as u16, 1),
            Hit::Cmd(Cmd::CycleMode),
        ));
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
            rows[2],
        );
        if !self.chat.confirm_interrupt {
            f.set_cursor_position((
                rows[2].x + 2 + ccol as u16,
                rows[2].y + (crow - first) as u16,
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
        "Task" | "Agent" => "Helper".into(),
        other => other.to_string(),
    }
}

/// The one fact about a tool call a person wants: `Command: sleep 5`, `File: src/lib.rs`.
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
