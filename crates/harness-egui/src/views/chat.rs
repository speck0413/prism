//! Chat: a live session. Messages stream in, tool calls are collapsible cards, a message typed
//! while the agent works says it is queued, Stop asks first.

use crate::app::{App, Bus, Msg, Problem};
use crate::fmt;
use crate::theme;
use crate::widgets::*;
use egui::{Align, Layout, RichText, Ui};
use harness_core::session::{Delivery, SessionControl};
use harness_core::setup::{Overrides, Setup};
use harness_core::stream::Event;
use harness_core::workspace::Workspace;
use std::collections::HashSet;

pub(crate) enum Item {
    User {
        text: String,
        queued: bool,
    },
    Assistant(String),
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

    pub fn status_text(&self, tips: usize, show_models: bool) -> String {
        let mut parts = vec![if !show_models {
            "Model: Auto".to_string()
        } else if self.routing {
            "Model: Auto (the router picks)".to_string()
        } else if self.model.is_empty() {
            "Model: not started yet".to_string()
        } else {
            format!("Model: {}", self.model)
        }];
        parts.push(match (self.context_tokens, self.limit) {
            (Some(t), Some(l)) if l > 0 => format!(
                "Context {} ({} / {})",
                fmt::percent(t as f64 / l as f64 * 100.0),
                fmt::thousands(t),
                fmt::thousands(l)
            ),
            (Some(t), _) => format!("Context {} tokens", fmt::thousands(t)),
            _ => "Context: –".to_string(),
        });
        parts.push(format!("Session cost {}", fmt::usd(self.cost)));
        if tips > 0 {
            parts.push(format!("{tips} tip{}", if tips == 1 { "" } else { "s" }));
        }
        parts.join(" · ")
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
                self.chat.notice("The assistant couldn't start. Check that you're signed in (Setup shows the details), then send your message again.", true);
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
            Event::Text { text } => c.items.push(Item::Assistant(text)),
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
                    c.notice("Your account can't use this model. Pick another one in Setup under Models.", true);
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
        for n in notes {
            self.chat.notice(n, false);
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
                });
                self.send_now(prompt);
            }
            Conn::Starting => {
                self.chat.items.push(Item::User {
                    text: shown,
                    queued: false,
                });
                self.chat.pending.push(prompt.to_string());
            }
            Conn::None | Conn::Failed => {
                self.chat.items.push(Item::User {
                    text: shown,
                    queued: false,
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

    // ---- drawing ----

    pub(crate) fn chat_view(&mut self, ui: &mut Ui) {
        self.ensure_chat();
        let t = *theme::current(ui.ctx());
        if let Some(items) = self.chat.reload_hint.clone() {
            theme_banner(
                ui,
                &t,
                &format!("Your settings changed on disk ({}).", items.join(", ")),
                |ui| {
                    if ui.button("Reload everything").clicked() {
                        self.chat.reload_hint = None;
                        self.reload_everything();
                    }
                    if ui.button("Dismiss").clicked() {
                        self.chat.reload_hint = None;
                    }
                },
            );
        }
        egui::Panel::bottom("chat_input")
            .frame(egui::Frame::new().inner_margin(egui::Margin {
                top: theme::S2 as i8,
                ..Default::default()
            }))
            .show_separator_line(false)
            .show(ui, |ui| self.chat_input(ui));
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(theme::READING_WIDTH);
                if self.chat.items.is_empty() {
                    help(
                        ui,
                        "Ask Claude about this project. Type below and press Enter.",
                    );
                }
                for (i, item) in self.chat.items.iter().enumerate() {
                    chat_item(ui, i, item, &t);
                    ui.add_space(theme::S2);
                }
                if self.chat.busy {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Working…");
                    });
                }
            });
    }

    fn chat_input(&mut self, ui: &mut Ui) {
        let t = *theme::current(ui.ctx());
        if !self.chat.forced.is_empty() {
            let names: Vec<&str> = self.chat.forced.iter().map(|(n, _)| n.as_str()).collect();
            help(
                ui,
                &format!("Will be added to your next message: {}", names.join(", ")),
            );
        }
        let l = ui.label(RichText::new("Message").text_style(theme::label()));
        ui.horizontal(|ui| {
            let busy = self.chat.busy;
            // Stop sits at the far left, Send at the far right: never next to each other.
            if busy && danger_button(ui, "Stop").clicked() {
                self.chat.dialog = ChatDialog::Stop;
            }
            let width = (ui.available_width() - 190.0).max(120.0);
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.chat.input)
                    .hint_text("Ask something, or type / for commands")
                    .font(theme::input())
                    .desired_width(width),
            );
            let r = r.labelled_by(l.id);
            if self.chat.focus_input {
                r.request_focus();
                self.chat.focus_input = false;
            }
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.menu_button("Commands", |ui| {
                if ui.button("Remember…").clicked() {
                    self.chat.dialog = ChatDialog::Remember(String::new());
                    ui.close();
                }
                if ui.button("Reload").clicked() {
                    self.reload_everything();
                    ui.close();
                }
                if ui.button("Add context…").clicked() {
                    if let Some(ws) = self.ws() {
                        let list = harness_core::context::entries(ws)
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|e| !e.name.starts_with("mcp:"))
                            .map(|e| (e.name, e.description))
                            .collect();
                        self.chat.dialog = ChatDialog::AddContext(list);
                    }
                    ui.close();
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary_button(ui, "Send").clicked() || enter {
                    self.submit_chat();
                }
            });
        });
        if self.chat.busy {
            help(
                ui,
                "You can keep typing. A message sent now is read at the next step.",
            );
        }
        let _ = t;
    }

    pub(crate) fn chat_dialogs(&mut self, ctx: &egui::Context) {
        let t = *theme::current(ctx);
        match &mut self.chat.dialog {
            ChatDialog::None => {}
            ChatDialog::Stop => {
                let mut choice = None;
                let m = egui::Modal::new(egui::Id::new("stop_dialog")).backdrop_color(t.scrim).show(ctx, |ui| {
                    ui.set_width(360.0);
                    subheading(ui, "Stop the assistant?");
                    help(ui, "It will stop what it is doing now. Anything it already changed stays as it is.");
                    ui.add_space(theme::S4);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if danger_button(ui, "Yes, stop").clicked() {
                            choice = Some(true);
                        }
                        if ui.button("Keep going").clicked() {
                            choice = Some(false);
                        }
                    });
                });
                if m.should_close() {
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
                let m = egui::Modal::new(egui::Id::new("remember_dialog")).backdrop_color(t.scrim).show(ctx, |ui| {
                    ui.set_width(380.0);
                    subheading(ui, "Remember something");
                    help(ui, "A short fact about your project. It is added to every new conversation.");
                    let r = field(ui, "What to remember", text, "For example: we use tabs, not spaces");
                    r.request_focus();
                    ui.add_space(theme::S4);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if primary_button_enabled(ui, "Remember", !text.trim().is_empty()).clicked() {
                            choice = Some(true);
                        }
                        if ui.button("Cancel").clicked() {
                            choice = Some(false);
                        }
                    });
                });
                if m.should_close() {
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
                let m = egui::Modal::new(egui::Id::new("context_dialog"))
                    .backdrop_color(t.scrim)
                    .show(ctx, |ui| {
                        ui.set_width(420.0);
                        subheading(ui, "Add context to your next message");
                        help(
                            ui,
                            "Pick something for Claude to read along with your next message.",
                        );
                        egui::ScrollArea::vertical()
                            .max_height(260.0)
                            .show(ui, |ui| {
                                for (name, desc) in list.iter() {
                                    if ui
                                        .button(name.as_str())
                                        .on_hover_text(desc.as_str())
                                        .clicked()
                                    {
                                        pick = Some(Some(name.clone()));
                                    }
                                    help(ui, desc);
                                }
                            });
                        ui.add_space(theme::S3);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Cancel").clicked() {
                                pick = Some(None);
                            }
                        });
                    });
                if m.should_close() {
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

fn theme_banner(ui: &mut Ui, t: &theme::Tokens, text: &str, buttons: impl FnOnce(&mut Ui)) {
    crate::app::theme_frame(&t.needs_you).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(text).color(t.needs_you.fg));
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

fn chat_item(ui: &mut Ui, i: usize, item: &Item, t: &theme::Tokens) {
    match item {
        Item::User { text, queued } => {
            egui::Frame::new()
                .fill(t.accent_soft)
                .corner_radius(theme::RADIUS_CARD)
                .inner_margin(theme::S3 as i8)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("You")
                            .text_style(theme::label())
                            .color(t.accent_fg),
                    );
                    ui.add(egui::Label::new(text.as_str()).wrap());
                    if *queued {
                        ui.label(
                            RichText::new("Queued – will be read at the next step")
                                .text_style(theme::dense())
                                .color(t.text_secondary),
                        );
                    }
                });
        }
        Item::Assistant(text) => {
            ui.label(
                RichText::new("Claude")
                    .text_style(theme::label())
                    .color(t.text_secondary),
            );
            ui.add(egui::Label::new(text.as_str()).wrap());
        }
        Item::Tool {
            id,
            name,
            input,
            result,
        } => {
            let header = format!("Tool: {name}");
            egui::Frame::new()
                .fill(t.surface_sunken)
                .corner_radius(theme::RADIUS_CARD)
                .inner_margin(theme::S2 as i8)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::CollapsingHeader::new(RichText::new(header).text_style(theme::dense()))
                        .id_salt(("tool", i, id.as_str()))
                        .default_open(false)
                        .show(ui, |ui| {
                            ui.label(RichText::new("Asked").text_style(theme::label()));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(fmt::clip(input, 600))
                                        .text_style(egui::TextStyle::Monospace),
                                )
                                .wrap(),
                            );
                            match result {
                                Some((err, preview, chars)) => {
                                    ui.label(
                                        RichText::new(if *err { "It failed" } else { "Result" })
                                            .text_style(theme::label()),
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
        Item::Notice { text, error } => {
            let c = if *error { &t.error } else { &t.waiting };
            crate::app::theme_frame(c).show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(text.as_str()).color(c.fg)).wrap());
            });
        }
    }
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
