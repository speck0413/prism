//! Chat: a live session. Messages stream in, tool calls are collapsible cards, a message typed
//! while the agent works says it is queued, Stop asks first.

use crate::app::{App, Bus, Msg, Problem};
use crate::fmt;
use crate::icons::{self, Icon};
use crate::theme::{self, Tokens, Width};
use crate::widgets::*;
use egui::{Align, Layout, Pos2, Rect, RichText, Sense, Ui, Vec2};
use harness_core::api::PlanInput;
use harness_core::modes::{self, Kind, Mode, Route, SendOpts};
use harness_core::session::{Delivery, SessionControl};
use harness_core::setup::Setup;
use harness_core::stream::Event;
use harness_core::words;
use harness_core::workspace::Workspace;
use std::collections::HashSet;

pub(crate) enum Item {
    User {
        text: String,
        queued: bool,
        when: String,
    },
    Assistant {
        text: String,
        when: String,
    },
    /// After an answer: the cost, and the token counts for its tooltip.
    Cost {
        cost: String,
        detail: String,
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
    /// Auto found a request to build something: offers "Make this a task" or an answer.
    Offer,
    /// What the planner did: `added` tasks (with a link to the Board), or nothing (with the next
    /// actions).
    Planned {
        text: String,
        added: bool,
    },
}

pub(crate) struct Started {
    control: SessionControl,
    model: String,
    limits: std::collections::BTreeMap<String, u64>,
    /// The mode a session on a host was left in.
    mode: Option<Mode>,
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
    busy: bool,
    model: String,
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
    /// Auto mode: the next message goes to the router, which picks the model (once).
    pub(crate) routing: bool,
    router_busy: bool,
    model_override: Option<String>,
    /// Messages typed while the router works; they go out in order once it answers.
    waiting: Vec<String>,
    /// Auto | Chat | Code, for this chat.
    pub(crate) mode: Mode,
    /// What the last message was routed to (the status words).
    pub(crate) last_route: Option<Route>,
    /// The kind of call the live session was started for, and the model it was given: a message
    /// that needs another restarts the session (and nothing else does).
    profile: Option<(Kind, Option<String>)>,
    /// The router picks the model (the config says `auto`).
    auto_model: bool,
    /// The message an offer is about, until it is answered.
    offer: Option<String>,
    /// What the planner was last asked, for "Try again".
    last_plan: Option<PlanInput>,
    /// The workflow for the next Code-mode request only (`None`: the configured one).
    pub(crate) tier: Option<String>,
}

impl ChatState {
    pub fn is_ready(&self) -> bool {
        matches!(self.conn, Conn::Ready(_))
    }

    /// The model part of the status line: only while models are shown.
    pub fn model_text(&self, show_models: bool) -> Option<String> {
        show_models.then(|| format!("Model: {}", self.model_label()))
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub(crate) fn set_auto_model(&mut self, on: bool) {
        self.auto_model = on;
    }

    /// "Auto → Chat", "Auto → Research (web)", "Code": the mode, and what it last did.
    pub fn mode_text(&self) -> String {
        words::mode_status(self.mode, self.last_route)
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

    /// The model slot's words: its real family name, or that it is picked per message.
    pub fn model_label(&self) -> String {
        if self.routing || self.model.is_empty() {
            words::MODEL_PICKED_PER_MESSAGE.into()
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
        if matches!(self.chat.conn, Conn::None)
            && !self.chat.started_once
            && !self.chat.routing
            && self.ws().is_some()
        {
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
                            model: a.model,
                            limits: Default::default(),
                            mode: a.mode,
                        }),
                    ));
                    for e in a.events {
                        bus.send(Msg::Chat(gen, e));
                    }
                    bus.send(Msg::ChatEnded(gen));
                }
                // No session is running there: nothing to join until someone types.
                Ok(Err(none)) => bus.send(Msg::ChatStarted(gen, Err(none))),
                Err(e) if harness_core::api::is_link_down(&e) => {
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
        let wanted = (kind, self.chat.model_override.clone());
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
        self.chat.profile = Some((kind, self.chat.model_override.clone()));
        let (gen, bus) = (self.chat.gen, self.bus.clone());
        self.log("starting the assistant (live session)");
        let model = self.chat.model_override.clone();
        std::thread::spawn(
            move || match open(&ws, resume.as_deref(), model.as_deref(), kind) {
                Ok((started, events)) => {
                    bus.send(Msg::ChatStarted(gen, Ok(started)));
                    for e in events {
                        bus.send(Msg::Chat(gen, e));
                    }
                    bus.send(Msg::ChatEnded(gen));
                }
                Err(e) => bus.send(Msg::ChatStarted(gen, Err(format!("{e:#}")))),
            },
        );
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
                if let Some(m) = s.mode {
                    self.chat.mode = m;
                }
                self.chat.limit = s.limits.get(&s.model).copied();
                self.chat.model = s.model;
                self.chat.limits = s.limits;
                self.chat.conn = Conn::Ready(s.control);
                self.log("the assistant is ready");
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
        let c = &mut self.chat;
        match e {
            Event::Init {
                session_id, model, ..
            } => {
                let resumed = session_id != c.session_id;
                c.session_id = session_id;
                if !model.is_empty() {
                    c.limit = c.limits.get(&model).copied();
                    c.model = model;
                }
                // A resumed session comes back in the mode it was left in; a new one keeps the
                // mode on screen.
                if !self.is_remote() {
                    let saved = self
                        .ws()
                        .and_then(|ws| modes::recall(ws, &self.chat.session_id));
                    match saved {
                        Some(saved) if resumed => self.chat.mode = saved.mode,
                        _ => self.save_mode(),
                    }
                }
            }
            Event::User { text, cid } => {
                // What this window sent is on screen already; what others send is added.
                if cid.as_deref() != Some(harness_core::remote::OWN) {
                    c.items.push(Item::User {
                        text,
                        queued: false,
                        when: clock(),
                    });
                }
                c.busy = true;
            }
            Event::Text { text } => c.items.push(Item::Assistant {
                text,
                when: clock(),
            }),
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
                c.busy = false;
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
                c.cost = c.cost.max(d.cost_usd);
                if !d.session_id.is_empty() {
                    c.session_id = d.session_id.clone();
                }
                if d.model_rejected {
                    c.notice("Your account can't use this model. Pick another one in Settings under Models.", true);
                } else if d.is_error {
                    c.notice("That didn't work. Try sending it again.", true);
                    self.log(format!("turn failed: {}", fmt::clip(&d.result, 300)));
                }
                self.refresh_hints();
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
            Event::RateLimit { .. } | Event::Status { .. } => {}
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
            Event::Routed { route, text } => {
                // What the host decided for the message it just took.
                if let Some(route) = Route::from_wire(&route) {
                    c.last_route = Some(route);
                    for it in &mut c.items {
                        if let Item::User { queued, .. } = it {
                            *queued = false;
                        }
                    }
                    match route {
                        Route::Chat(_) => {}
                        Route::Plan => c.notice("Planning: turning this into tasks…", false),
                        Route::Suggest => {
                            c.offer = Some(text);
                            c.items.push(Item::Offer);
                        }
                    }
                }
            }
            Event::Planned { added, error } => {
                let r = match error {
                    Some(e) => Err(e),
                    None => Ok(added.into_iter().map(|t| (t.id, t.title)).collect()),
                };
                self.on_planned(r);
            }
            Event::GuardTripped { message, .. } => {
                c.notice(format!("Stopped to be safe: {message}"), true)
            }
            Event::Error { message } => {
                c.busy = false;
                c.notice(
                    "Something went wrong while talking to Claude. It may help to try again.",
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
            let Ok(config) = harness_core::config::Config::load(&ws) else {
                return;
            };
            let models = harness_core::models::Models::new(&config);
            if let Ok(h) = harness_core::advisor::advise(&ws, &config, &models, None) {
                bus.send(Msg::Hints(h));
            }
        });
    }

    pub(crate) fn on_hints(&mut self, hints: Vec<harness_core::advisor::Hint>) {
        for h in hints {
            if self.chat.hints_seen.insert(h.key()) {
                self.hints.push(h);
            }
        }
    }

    // ---- sending ----

    pub(crate) fn submit_chat(&mut self) {
        let text = self.chat.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.chat.input.clear();
        self.chat.focus_input = true;
        if let Some(q) = modes::web_question(&text) {
            if q.is_empty() {
                self.chat.notice("Type your question after /web.", false);
            } else {
                let q = q.to_string();
                self.message(q, true);
            }
            return;
        }
        if let Some(cmd) = text.strip_prefix('/') {
            self.slash(cmd);
            return;
        }
        self.message(text, false);
    }

    /// One message, by the chat's mode: Code goes to the planner, `/web` is research, and the
    /// others ask the router what the message is (not while a turn runs: a message sent
    /// mid-turn joins it, on the profile it has).
    fn message(&mut self, text: String, web: bool) {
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
            // The host routes it: its catalogue, its auth, its profiles.
            return self.remote_message(&text_for_router(&prompt), prompt, web, None);
        }
        let mode = self.chat.mode;
        if !modes::needs_router(mode, web) {
            let route = modes::decide(mode, None, web);
            self.apply_route(route, prompt, false);
        } else if self.chat.busy {
            let kind = self.chat.kind();
            self.send_as(kind, &prompt);
        } else {
            self.route_chat(&text_for_router(&prompt), prompt);
        }
    }

    /// One cheap call says what the message is and which model it needs. It runs off the UI
    /// thread; messages typed meanwhile wait and go out in order.
    fn route_chat(&mut self, shown: &str, prompt: String) {
        self.chat.items.push(Item::User {
            text: shown.to_string(),
            queued: true,
            when: clock(),
        });
        self.chat.waiting.push(prompt);
        if self.chat.router_busy {
            return;
        }
        let Some(ws) = self.ws().cloned() else { return };
        self.chat.router_busy = true;
        let (bus, message) = (self.bus.clone(), shown.to_string());
        let current = self.chat.model_override.clone();
        let auto_model = self.chat.auto_model;
        std::thread::spawn(move || {
            let routed = Setup::load(&ws)
                .map(|setup| {
                    let mut d = harness_core::auto::route_message(
                        &ws,
                        &setup,
                        &message,
                        setup.config.show_models(),
                    );
                    // A running chat only moves up a model.
                    if auto_model {
                        d.family =
                            harness_core::auto::keep_higher(&setup, current.as_deref(), &d.family);
                    }
                    d
                })
                .map_err(|e| format!("{e:#}"));
            bus.send(Msg::Routed(routed));
        });
    }

    pub(crate) fn on_routed(&mut self, routed: Result<harness_core::auto::Decision, String>) {
        self.chat.router_busy = false;
        let decision = routed.unwrap_or_else(|e| {
            self.log(format!("the router couldn't start: {e}"));
            let planner = harness_core::config::Config::load(self.ws().expect("workspace"))
                .map(|c| c.auto.planner)
                .unwrap_or_else(|_| "sonnet".into());
            harness_core::auto::Decision {
                family: planner,
                kind: Kind::Ask,
                notes: Vec::new(),
            }
        });
        // The router's notes are machinery: they go to the Logs panel, never into the chat.
        for n in decision.notes {
            self.log(format!("router: {n}"));
        }
        if self.chat.auto_model {
            self.chat.model_override = Some(decision.family);
        }
        self.chat.routing = false;
        for it in &mut self.chat.items {
            if let Item::User { queued, .. } = it {
                *queued = false;
            }
        }
        let route = modes::decide(self.chat.mode, Some(decision.kind), false);
        for prompt in std::mem::take(&mut self.chat.waiting) {
            self.apply_route(route, prompt, true);
        }
    }

    /// Do what `route` says with `prompt`. `pending`: the message waited for the router and is in
    /// the conversation already.
    fn apply_route(&mut self, route: Route, prompt: String, pending: bool) {
        self.chat.last_route = Some(route);
        match route {
            Route::Chat(kind) => {
                if pending {
                    self.ensure_profile(kind);
                    self.chat.pending.push((prompt, SendOpts::default()));
                    if let Conn::Ready(_) = self.chat.conn {
                        for (text, opts) in std::mem::take(&mut self.chat.pending) {
                            self.send_now_with(&text, opts);
                        }
                    }
                } else {
                    self.send_as(kind, &prompt);
                }
            }
            Route::Plan => {
                if !pending {
                    self.chat.items.push(Item::User {
                        text: text_for_router(&prompt),
                        queued: false,
                        when: clock(),
                    });
                }
                self.plan(PlanInput::Request(prompt));
            }
            Route::Suggest => {
                self.chat.offer = Some(prompt);
                self.chat.items.push(Item::Offer);
            }
        }
        self.save_mode();
    }

    /// Send the planner a request (in Code mode the message itself, from "Make this a task" the
    /// conversation as the handoff frames it). The answer arrives as `Msg::Planned`. It runs on
    /// the workspace's own machine, through the same trait call for a folder here or there.
    fn plan(&mut self, input: PlanInput) {
        let Some(api) = self.api() else { return };
        self.chat.last_plan = Some(input.clone());
        self.chat
            .notice("Planning: turning this into tasks…", false);
        self.log("asking Claude to split the request into tasks");
        let tier = self.chat.tier.take();
        let bus = self.bus.clone();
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
            bus.send(Msg::Planned(r));
        });
    }

    pub(crate) fn on_planned(&mut self, r: Result<Vec<(u32, String)>, String>) {
        // The outcome replaces "Planning…".
        if let Some(i) =
            self.chat.items.iter().rposition(
                |i| matches!(i, Item::Notice { text, .. } if text.starts_with("Planning")),
            )
        {
            self.chat.items.remove(i);
        }
        match r {
            Ok(added) => {
                // The new tasks show in the sidebar and on the Board at once.
                self.board.dirty = true;
                self.dash.dirty = true;
                self.ensure_board();
                self.chat.items.push(Item::Planned {
                    text: words::planned(&added),
                    added: !added.is_empty(),
                });
            }
            Err(e) => {
                self.log(format!("planning failed: {e}"));
                self.chat.items.push(Item::Planned {
                    text: words::NOT_PLANNED.into(),
                    added: false,
                });
            }
        }
    }

    /// "Make this a task": the conversation so far becomes the planner's request.
    pub(crate) fn make_task(&mut self) {
        let turns: Vec<(bool, String)> = self
            .chat
            .items
            .iter()
            .filter_map(|i| match i {
                Item::User { text, .. } => Some((true, text.clone())),
                Item::Assistant { text, .. } => Some((false, text.clone())),
                _ => None,
            })
            .collect();
        if turns.is_empty() {
            self.toast("There is nothing to make a task from yet");
            return;
        }
        self.chat.offer = None;
        self.chat.items.retain(|i| !matches!(i, Item::Offer));
        // The words that frame the chat for the planner are the templates of the machine the
        // planner runs on.
        self.plan(PlanInput::Chat(turns));
    }

    /// "Just answer": the offered message goes to the chat as a question.
    fn answer_anyway(&mut self) {
        if let Some(prompt) = self.chat.offer.take() {
            self.chat.items.retain(|i| !matches!(i, Item::Offer));
            self.chat.last_route = Some(Route::Chat(Kind::Ask));
            let shown = text_for_router(&prompt);
            // The message is in the conversation already; it is not shown twice.
            if let Some(i) = self
                .chat
                .items
                .iter()
                .rposition(|i| matches!(i, Item::User { text, .. } if *text == shown))
            {
                self.chat.items.remove(i);
            }
            if self.is_remote() {
                self.remote_message(&shown, prompt, false, Some(Kind::Ask));
            } else {
                self.send_as(Kind::Ask, &prompt);
            }
        }
    }

    /// What this chat says about a message the host routes: the mode, a profile it already
    /// knows, `/web`, and the workflow of a Code-mode request.
    fn send_opts(&mut self, web: bool, profile: Option<Kind>) -> SendOpts {
        SendOpts {
            mode: Some(self.chat.mode),
            profile,
            web,
            mcp: Vec::new(),
            tier: if self.chat.mode == Mode::Code {
                self.chat.tier.take().unwrap_or_default()
            } else {
                String::new()
            },
        }
    }

    /// A message for a chat on another computer: shown, then sent for the host to route; kept
    /// and sent in order while the session there is attached.
    fn remote_message(&mut self, shown: &str, prompt: String, web: bool, profile: Option<Kind>) {
        let opts = self.send_opts(web, profile);
        self.chat.last_route = None;
        self.chat.items.push(Item::User {
            text: shown.to_string(),
            queued: opts.mode == Some(Mode::Auto) && !self.chat.busy,
            when: clock(),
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

    /// Step the workflow of the next Code-mode request; it goes back to the configured one after.
    pub(crate) fn set_request_tier(&mut self, tier: &str) {
        let configured = self
            .setup
            .data
            .as_ref()
            .map_or_else(|| "auto".to_string(), |d| d.flow_tier.clone());
        self.chat.tier = (tier != configured).then(|| tier.to_string());
    }

    pub(crate) fn set_mode(&mut self, mode: Mode) {
        self.chat.mode = mode;
        self.chat.last_route = None;
        self.save_mode();
    }

    /// Keep the mode (and the profile in use) with the chat's session id.
    fn save_mode(&self) {
        // A chat on another computer keeps its mode there.
        if self.is_remote() {
            return;
        }
        if let Some(ws) = self.ws() {
            modes::save(
                ws,
                &self.chat.session_id,
                &modes::Saved {
                    mode: self.chat.mode,
                    profile: self.chat.profile.as_ref().map(|p| p.0),
                },
            );
        }
    }

    /// Send `prompt` on the profile of `kind`, restarting the session first only when it differs.
    fn send_as(&mut self, kind: Kind, prompt: &str) {
        self.ensure_profile(kind);
        self.send_text(prompt);
    }

    fn send_text(&mut self, prompt: &str) {
        let shown = prompt
            .rsplit("</context>\n\n")
            .next()
            .unwrap_or(prompt)
            .to_string();
        match &self.chat.conn {
            Conn::Ready(_) => {
                self.chat.items.push(Item::User {
                    text: shown,
                    queued: false,
                    when: clock(),
                });
                self.send_now(prompt);
            }
            Conn::Starting => {
                self.chat.items.push(Item::User {
                    text: shown,
                    queued: false,
                    when: clock(),
                });
                self.chat
                    .pending
                    .push((prompt.to_string(), SendOpts::default()));
            }
            Conn::None | Conn::Failed => {
                self.chat.items.push(Item::User {
                    text: shown,
                    queued: false,
                    when: clock(),
                });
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
                self.chat.busy = true;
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

    fn slash(&mut self, cmd: &str) {
        let (name, arg) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
        match name {
            "remember" => self.remember(arg),
            "reload" => self.reload_everything(),
            "task" => self.make_task(),
            "mode" if arg.trim().is_empty() => {
                let text = format!(
                    "Mode: {}. {}",
                    words::mode(self.chat.mode),
                    words::mode_hint(self.chat.mode)
                );
                self.chat.notice(text, false);
            }
            "mode" => match Mode::parse(arg) {
                Some(m) => self.set_mode(m),
                None => self
                    .chat
                    .notice("Use /mode auto, /mode chat or /mode code.", true),
            },
            "model" if arg.trim() == harness_core::auto::AUTO => {
                self.chat.routing = true;
                self.chat.auto_model = true;
                self.chat
                    .notice("The next message picks the model for you.", false);
            }
            "memory" => self.add_context("memory"),
            n if n.starts_with("skill:") || n.starts_with("rules:") || n.starts_with("design:") => {
                self.add_context(n)
            }
            _ => self.chat.notice(
                "I don't know that command. The Commands menu lists what is available.",
                false,
            ),
        }
    }

    pub(crate) fn remember(&mut self, fact: &str) {
        let Some(api) = self.api() else { return };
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
                self.toast(format!("{item} will be added to your next message"));
            }
            Err(e) => self.problem(Problem::new("That couldn't be added.", format!("{e:#}"))),
        }
    }

    pub(crate) fn stop_chat(&mut self) {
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

    pub(crate) fn new_chat(&mut self) {
        if let Conn::Ready(c) = &self.chat.conn {
            c.close();
        }
        let routing = self.setup.data.as_ref().map_or_else(
            || {
                self.ws()
                    .and_then(|w| harness_core::config::Config::load(w).ok())
                    .is_some_and(|c| harness_core::auto::is_auto(&c.model))
            },
            |d| harness_core::auto::is_auto(&d.model),
        ) && !self.is_remote();
        self.chat.gen += 1;
        self.chat = ChatState {
            gen: self.chat.gen,
            routing,
            auto_model: routing,
            ..ChatState::default()
        };
        if self.is_remote() {
            // A session of its own there, not the one already running.
            self.chat.started_once = true;
            self.start_remote_chat_as(false, true);
            return;
        }
        self.ensure_chat();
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

    pub(crate) fn chat_view(&mut self, ui: &mut Ui, class: Width) {
        self.ensure_chat();
        let t = *theme::current(ui.ctx());
        let composer = egui::Panel::bottom("chat_input")
            .frame(
                egui::Frame::new()
                    .fill(t.surface_paper)
                    .inner_margin(egui::Margin::symmetric(16, 8)),
            )
            .show_separator_line(true)
            .show(ui, |ui| self.chat_input(ui, class));
        self.toast_lift = composer.response.rect.height();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(16, 12)))
            .show(ui, |ui| {
                self.banner_ui(ui);
                if self.chat.reload_hint.is_some() {
                    theme_banner(
                        ui,
                        &t,
                        "Your settings were changed outside Harness.",
                        |ui| {
                            if button_compact(ui, "Reload everything", true).clicked() {
                                self.chat.reload_hint = None;
                                self.reload_everything();
                            }
                            if button_compact(ui, "Dismiss", true).clicked() {
                                self.chat.reload_hint = None;
                            }
                        },
                    );
                }
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_max_width(theme::READING_WIDTH);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        if self.chat.items.is_empty() {
                            ui.add_space(ui.available_height() * 0.25);
                            empty_state(
                                ui,
                                Icon::Chat,
                                "Ask Claude about this project",
                                "Type below and press Enter.",
                                None,
                            );
                        }
                        let mut toggle: Option<String> = None;
                        let mut link: Option<String> = None;
                        let mut ask: Option<Ask> = None;
                        // The newest reply gets the "Make this a task" button once the turn is over.
                        let newest = self
                            .chat
                            .items
                            .iter()
                            .rposition(|i| matches!(i, Item::Assistant { .. }))
                            .filter(|_| !self.chat.busy)
                            // Once it is used, the result line stands in for it.
                            .filter(|n| {
                                !self.chat.items[*n..]
                                    .iter()
                                    .any(|i| matches!(i, Item::Planned { .. }))
                            });
                        for (i, item) in self.chat.items.iter().enumerate() {
                            if let Some(id) = chat_item(
                                ui,
                                item,
                                &t,
                                &self.chat.open_tools,
                                &mut link,
                                newest == Some(i),
                                &mut ask,
                            ) {
                                toggle = Some(id);
                            }
                        }
                        match ask {
                            Some(Ask::MakeTask) => self.make_task(),
                            Some(Ask::AnswerAnyway) => self.answer_anyway(),
                            Some(Ask::OpenBoard) => self.show_main(crate::app::Main::Board),
                            Some(Ask::AddTask) => self.add_task = Some(String::new()),
                            Some(Ask::TryAgain) => {
                                if let Some(r) = self.chat.last_plan.clone() {
                                    self.plan(r);
                                }
                            }
                            None => {}
                        }
                        if let Some(url) = link {
                            (self.cfg.open_url)(&url);
                        }
                        if let Some(id) = toggle {
                            if !self.chat.open_tools.remove(&id) {
                                self.chat.open_tools.insert(id);
                            }
                        }
                    });
            });
    }

    fn chat_input(&mut self, ui: &mut Ui, class: Width) {
        let t = *theme::current(ui.ctx());
        if !self.chat.forced.is_empty() {
            let names: Vec<&str> = self.chat.forced.iter().map(|(n, _)| n.as_str()).collect();
            help(
                ui,
                &format!("Will be added to your next message: {}", names.join(", ")),
            );
        }
        let id = ui.id().with("chat_input_field");
        let ctx = ui.ctx().clone();
        let focused = ctx.memory(|m| m.has_focus(id));
        let mut send = false;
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
        let phone = class == Width::Phone;
        let rows = self.chat.input.lines().count().clamp(2, 8);
        let frame_h = (rows as f32) * 18.0 + 16.0;
        let w = ui.available_width();
        let r = ui
            .allocate_ui_with_layout(egui::vec2(w, frame_h), Layout::top_down(Align::Min), |ui| {
                ui.add_sized(
                    [w, frame_h],
                    egui::TextEdit::multiline(&mut self.chat.input)
                        .id(id)
                        .hint_text("Ask something, or type / for commands")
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
        if self.chat.focus_input {
            r.request_focus();
            self.chat.focus_input = false;
        }
        // The Send button lives inside the field's right end.
        let btn = Rect::from_min_size(
            Pos2::new(r.rect.max.x - 40.0, r.rect.max.y - 40.0),
            Vec2::splat(32.0),
        );
        let can = !self.chat.input.trim().is_empty();
        let br = ui.interact(
            btn,
            id.with("send"),
            if can { Sense::click() } else { Sense::hover() },
        );
        let fill = if !can {
            t.border_strong
        } else if br.hovered() {
            t.primary_hover
        } else {
            t.primary
        };
        ui.painter().rect_filled(btn, 4, fill);
        icons::paint(
            ui,
            Icon::Send,
            Rect::from_center_size(btn.center(), Vec2::splat(18.0)),
            if can {
                t.primary_contrast
            } else {
                t.text_secondary
            },
        );
        br.widget_info(move || egui::WidgetInfo::labeled(egui::WidgetType::Button, can, "Send"));
        let br = br.on_hover_text("Send (Enter)");
        if br.clicked() {
            send = true;
        }
        // With an offer on screen, Enter on an empty field takes it ("Make this a task").
        if send && self.chat.input.trim().is_empty() && self.chat.offer.is_some() {
            send = false;
            self.make_task();
        }
        if send {
            self.submit_chat();
        }
        // The mode control and the one-line hint share a row under the field. The host of a
        // remote chat routes by the same mode.
        ui.horizontal(|ui| {
            let opts: Vec<(String, String)> = Mode::ALL
                .iter()
                .map(|m| {
                    (
                        words::mode(*m).to_string(),
                        format!("{} mode", words::mode(*m)),
                    )
                })
                .collect();
            let cur = Mode::ALL
                .iter()
                .position(|m| *m == self.chat.mode)
                .unwrap_or(0);
            let tip = words::mode_hint(self.chat.mode);
            let picked = ui.scope(|ui| segmented(ui, &opts, cur)).inner;
            if let Some(i) = picked {
                self.set_mode(Mode::ALL[i]);
            }
            ui.label(RichText::new(tip).size(12.0).color(t.text_secondary));
        });
        // In Code mode, the workflow of the next request: the configured one unless picked here.
        if self.chat.mode == Mode::Code {
            let configured = self
                .setup
                .data
                .as_ref()
                .map_or_else(|| "auto".to_string(), |d| d.flow_tier.clone());
            let shown = self.chat.tier.clone().unwrap_or(configured);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Workflow for this request")
                        .size(12.0)
                        .color(t.text_secondary),
                );
                let opts: Vec<(String, String)> = harness_core::planner::TIERS
                    .iter()
                    .map(|n| {
                        (
                            words::workflow(n).to_string(),
                            format!("Workflow for this request: {}", words::workflow(n)),
                        )
                    })
                    .collect();
                let cur = harness_core::planner::TIERS
                    .iter()
                    .position(|n| *n == shown)
                    .unwrap_or(0);
                if let Some(i) = ui.scope(|ui| segmented(ui, &opts, cur)).inner {
                    self.set_request_tier(harness_core::planner::TIERS[i]);
                }
                ui.label(
                    RichText::new(words::workflow_hint(&shown))
                        .size(12.0)
                        .color(t.text_secondary),
                );
            });
        }
        if self.chat.busy {
            help(
                ui,
                "Claude is working. What you send is read at the next step.",
            );
        } else if !phone {
            help(ui, "Enter sends. Shift+Enter or Ctrl+J adds a line.");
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
                        if button(ui, "Keep going").clicked() {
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
                if out.closed {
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
                                        if quiet_button(ui, name.as_str())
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

fn clock() -> String {
    harness_core::engine::now_iso()
        .get(11..16)
        .unwrap_or("")
        .to_string()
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

fn theme_banner(ui: &mut Ui, t: &theme::Tokens, text: &str, buttons: impl FnOnce(&mut Ui)) {
    crate::app::theme_frame(&t.running).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(text).color(t.running.fg));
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

/// What a click on a transcript row asks for.
#[derive(Clone, Copy, PartialEq)]
enum Ask {
    MakeTask,
    AnswerAnyway,
    OpenBoard,
    AddTask,
    TryAgain,
}

/// One row of the transcript. Returns a tool id when its row was clicked (open/close).
/// `task_button`: this reply is the newest, so it carries "Make this a task".
fn chat_item(
    ui: &mut Ui,
    item: &Item,
    t: &Tokens,
    open: &HashSet<String>,
    link: &mut Option<String>,
    task_button: bool,
    ask: &mut Option<Ask>,
) -> Option<String> {
    match item {
        Item::User { text, queued, when } => {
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
                ui.add(
                    egui::Label::new(RichText::new(text.as_str()).text_style(theme::dense()))
                        .wrap(),
                );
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
                    RichText::new("Claude")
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
            if task_button {
                // Quiet but always there on the newest reply, so touch and keyboard users see it
                // (UI-01). The Tasks commands and /task do the same from the command line.
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    if quiet_button(ui, words::MAKE_TASK)
                        .on_hover_text("Turn this conversation into tasks on the Board")
                        .clicked()
                    {
                        *ask = Some(Ask::MakeTask);
                    }
                });
            }
            ui.add_space(6.0);
            None
        }
        Item::Offer => {
            ui.add_space(4.0);
            crate::app::theme_frame(&t.waiting).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(words::OFFER)
                        .text_style(theme::dense())
                        .color(t.waiting.fg),
                );
                ui.horizontal(|ui| {
                    if primary_button_compact(ui, words::MAKE_TASK)
                        .on_hover_text("Enter")
                        .clicked()
                    {
                        *ask = Some(Ask::MakeTask);
                    }
                    if button_compact(ui, words::JUST_ANSWER, true).clicked() {
                        *ask = Some(Ask::AnswerAnyway);
                    }
                });
            });
            ui.add_space(4.0);
            None
        }
        Item::Planned { text, added } => {
            ui.add_space(4.0);
            let c = if *added { &t.waiting } else { &t.error };
            crate::app::theme_frame(c).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::Label::new(
                        RichText::new(text.as_str())
                            .text_style(theme::dense())
                            .color(c.fg),
                    ));
                    if *added {
                        ui.label(RichText::new("·").color(c.fg));
                        if ui
                            .link(RichText::new(words::OPEN_ON_BOARD).text_style(theme::dense()))
                            .clicked()
                        {
                            *ask = Some(Ask::OpenBoard);
                        }
                    }
                });
                if !*added {
                    ui.horizontal(|ui| {
                        if primary_button_compact(ui, words::ADD_TASK).clicked() {
                            *ask = Some(Ask::AddTask);
                        }
                        if button_compact(ui, words::TRY_AGAIN, true).clicked() {
                            *ask = Some(Ask::TryAgain);
                        }
                    });
                }
            });
            ui.add_space(4.0);
            None
        }
        Item::Cost { cost, detail } => {
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), 18.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.label(RichText::new(cost).size(12.0).color(t.text_secondary))
                        .on_hover_text(detail.as_str());
                },
            );
            ui.add_space(4.0);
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

/// What a tool call is called for people ("Bash" is a machine word).
fn tool_label(name: &str) -> &str {
    match name {
        "Bash" => "Ran a command",
        "Read" => "Read a file",
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => "Changed a file",
        "Grep" | "Glob" => "Searched the project",
        "WebSearch" | "WebFetch" => "Looked something up",
        "Task" | "Agent" => "Asked a helper",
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
fn tool_summary(name: &str, input: &str) -> String {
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
    kind: Kind,
) -> anyhow::Result<(Started, std::sync::mpsc::Receiver<Event>)> {
    let setup = Setup::load(ws)?;
    let backend = setup.backend(None)?;
    let (_, req) = setup.chat_session(ws, kind, model, resume, &[])?;
    harness_core::backend::preflight(backend.as_ref(), &req.spec)?;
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
    let (control, events) = harness_core::session::start(&backend, &req)?.into_parts();
    Ok((
        Started {
            control,
            model,
            limits,
            mode: None,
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
