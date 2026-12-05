//! Chat: a live session. Messages stream in, tool calls are collapsible cards, a message typed
//! while the agent works says it is queued, Stop asks first.

use crate::app::{App, Bus, Msg, Problem};
use crate::fmt;
use crate::icons::{self, Icon};
use crate::theme::{self, Tokens, Width};
use crate::widgets::*;
use egui::{Align, Layout, Pos2, Rect, RichText, Sense, Ui, Vec2};
use harness_core::session::{Delivery, SessionControl};
use harness_core::setup::{Overrides, Setup};
use harness_core::stream::Event;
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
}

pub(crate) struct Started {
    control: SessionControl,
    model: String,
    limits: std::collections::BTreeMap<String, u64>,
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
    pending: Vec<String>,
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
}

impl ChatState {
    pub fn is_ready(&self) -> bool {
        matches!(self.conn, Conn::Ready(_))
    }

    /// The model part of the status line.
    pub fn model_text(&self, show_models: bool) -> String {
        if !show_models {
            "Model: Auto".to_string()
        } else if self.routing {
            "Model: Auto (the router picks)".to_string()
        } else if self.model.is_empty() {
            "Model: not started yet".to_string()
        } else {
            format!("Model: {}", self.model)
        }
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// How full the context is, in percent, when both numbers are known.
    pub fn context_percent(&self) -> Option<f64> {
        match (self.context_tokens, self.limit) {
            (Some(t), Some(l)) if l > 0 => Some(t as f64 / l as f64 * 100.0),
            _ => None,
        }
    }

    pub fn model_label(&self) -> String {
        if self.routing || self.model.is_empty() {
            "Auto".into()
        } else {
            self.model.clone()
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
        if matches!(self.chat.conn, Conn::None)
            && !self.chat.started_once
            && !self.chat.routing
            && self.ws().is_some()
        {
            self.chat.started_once = true;
            self.preload_reloadable();
            self.start_chat(None);
        }
    }

    pub(crate) fn restart_chat(&mut self) {
        if let Conn::Ready(c) = &self.chat.conn {
            c.close();
        }
        let resume = (!self.chat.session_id.is_empty()).then(|| self.chat.session_id.clone());
        self.chat.conn = Conn::None;
        self.chat.busy = false;
        self.start_chat(resume);
    }

    fn start_chat(&mut self, resume: Option<String>) {
        let Some(ws) = self.ws().cloned() else { return };
        self.chat.gen += 1;
        self.chat.conn = Conn::Starting;
        let (gen, bus) = (self.chat.gen, self.bus.clone());
        self.log("starting the assistant (live session)");
        let model = self.chat.model_override.clone();
        std::thread::spawn(
            move || match open(&ws, resume.as_deref(), model.as_deref()) {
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
                self.chat.limit = s.limits.get(&s.model).copied();
                self.chat.model = s.model;
                self.chat.limits = s.limits;
                self.chat.conn = Conn::Ready(s.control);
                self.log("the assistant is ready");
                for text in std::mem::take(&mut self.chat.pending) {
                    self.send_now(&text);
                }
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
                c.session_id = session_id;
                if !model.is_empty() {
                    c.limit = c.limits.get(&model).copied();
                    c.model = model;
                }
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
        if let Some(cmd) = text.strip_prefix('/') {
            self.slash(cmd);
            return;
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
        if self.chat.routing {
            self.route_chat(&text_for_router(&prompt), prompt);
            return;
        }
        self.send_text(&prompt);
    }

    /// Auto mode: one cheap call picks the model for the message; the session then starts (or
    /// restarts, resuming) on it and keeps it until the user types `/model auto` again. The call
    /// runs off the UI thread; messages typed meanwhile wait and go out in order.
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
        std::thread::spawn(move || {
            let routed = Setup::load(&ws)
                .map(|setup| {
                    harness_core::auto::route_or_planner(
                        &ws,
                        &setup,
                        &message,
                        setup.config.show_models(),
                    )
                })
                .map_err(|e| format!("{e:#}"));
            bus.send(Msg::Routed(routed));
        });
    }

    pub(crate) fn on_routed(&mut self, routed: Result<(String, Vec<String>), String>) {
        self.chat.router_busy = false;
        let (family, notes) = routed.unwrap_or_else(|e| {
            self.log(format!("the router couldn't start: {e}"));
            let planner = harness_core::config::Config::load(self.ws().expect("workspace"))
                .map(|c| c.auto.planner)
                .unwrap_or_else(|_| "sonnet".into());
            (planner, Vec::new())
        });
        // The router's notes are machinery: they go to the Logs panel, never into the chat.
        for n in notes {
            self.log(format!("router: {n}"));
        }
        self.chat.model_override = Some(family);
        self.chat.routing = false;
        for it in &mut self.chat.items {
            if let Item::User { queued, .. } = it {
                *queued = false;
            }
        }
        self.chat
            .pending
            .extend(std::mem::take(&mut self.chat.waiting));
        self.restart_chat();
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
                self.chat.pending.push(prompt.to_string());
            }
            Conn::None | Conn::Failed => {
                self.chat.items.push(Item::User {
                    text: shown,
                    queued: false,
                    when: clock(),
                });
                self.chat.pending.push(prompt.to_string());
                self.restart_chat();
            }
        }
    }

    fn send_now(&mut self, prompt: &str) {
        let Conn::Ready(c) = &self.chat.conn else {
            return;
        };
        match c.send(prompt) {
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
                self.chat.pending.push(prompt.to_string());
                self.restart_chat();
            }
        }
    }

    fn slash(&mut self, cmd: &str) {
        let (name, arg) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
        match name {
            "remember" => self.remember(arg),
            "reload" => self.reload_everything(),
            "model" if arg.trim() == harness_core::auto::AUTO => {
                self.chat.routing = true;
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
        let Some(ws) = self.ws().cloned() else { return };
        match harness_core::memory::add(&ws, fact) {
            Ok(()) => {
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
        let Some(ws) = self.ws().cloned() else { return };
        match harness_core::context::load(&ws, item) {
            Ok(text) => {
                let _ = harness_core::context::record_load(&ws, item, text.len());
                self.chat
                    .forced
                    .push((item.to_string(), harness_core::context::wrap(item, &text)));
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
        let routing = harness_core::config::Config::load(self.ws().expect("workspace"))
            .is_ok_and(|c| harness_core::auto::is_auto(&c.model));
        self.chat.gen += 1;
        self.chat = ChatState {
            gen: self.chat.gen,
            routing,
            ..ChatState::default()
        };
        self.ensure_chat();
    }

    pub(crate) fn open_add_context(&mut self) {
        if let Some(ws) = self.ws() {
            let list = harness_core::context::entries(ws)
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
                        for (i, item) in self.chat.items.iter().enumerate() {
                            if let Some(id) =
                                chat_item(ui, i, item, &t, &self.chat.open_tools, &mut link)
                            {
                                toggle = Some(id);
                            }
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
        if send {
            self.submit_chat();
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

/// One row of the transcript. Returns a tool id when its row was clicked (open/close).
fn chat_item(
    ui: &mut Ui,
    i: usize,
    item: &Item,
    t: &Tokens,
    open: &HashSet<String>,
    link: &mut Option<String>,
) -> Option<String> {
    let _ = i;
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
            ui.add_space(6.0);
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
) -> anyhow::Result<(Started, std::sync::mpsc::Receiver<Event>)> {
    let setup = Setup::load(ws)?;
    let backend = setup.backend(None)?;
    let req = setup.session(
        ws,
        Overrides {
            model,
            resume,
            ..Overrides::default()
        },
    );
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
