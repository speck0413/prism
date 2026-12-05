//! The Chat view: a live session (`session.rs`) with streaming text, collapsed tool calls and
//! slash commands. The logic mirrors `harness chat`; only the rendering differs.

use super::app::{App, Msg};
use super::widgets::{trunc, wrap, Input};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use harness_core::auto;
use harness_core::reload::Item;
use harness_core::session::{self, Delivery, SessionControl};
use harness_core::setup::Overrides;
use harness_core::stream::Event;
use harness_core::{catalogue, context, memory};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;
use std::collections::HashSet;

pub(super) struct ToolResult {
    pub preview: String,
    pub chars: usize,
    pub is_error: bool,
}

pub(super) enum Entry {
    User {
        text: String,
        queued: bool,
    },
    Assistant(String),
    Tool {
        id: String,
        name: String,
        input: String,
        result: Option<ToolResult>,
        expanded: bool,
    },
    Note(String),
    Error(String),
    Summary(String),
}

pub(super) struct Chat {
    pub items: Vec<Entry>,
    pub input: Input,
    live: Option<SessionControl>,
    gen: u64,
    sid: String,
    succeeded: bool,
    model: String,
    family: Option<String>,
    model_override: Option<String>,
    limit: Option<u64>,
    ctx_tokens: Option<u64>,
    pub cost: f64,
    enabled: Vec<String>,
    forced: Vec<String>,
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
}

impl Chat {
    pub fn new(routing: bool) -> Chat {
        Chat {
            items: Vec::new(),
            input: Input::default(),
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
        }
    }

    pub fn busy(&self) -> bool {
        self.live.as_ref().is_some_and(|c| c.is_busy())
    }

    /// The status-line model: only "auto" while models are hidden (`[ui] show_models`).
    pub fn model_label(&self, show_models: bool) -> String {
        if !show_models {
            return auto::AUTO.into();
        }
        if self.routing {
            return "auto (router picks)".into();
        }
        let source = if self.model_override.is_some() {
            "set"
        } else if self.family.is_some() {
            "auto"
        } else {
            "pinned"
        };
        format!("{} ({source})", self.model)
    }

    pub fn context_label(&self) -> String {
        match (self.ctx_tokens, self.limit) {
            (Some(t), Some(l)) if l > 0 => format!("ctx {:.1}%", t as f64 * 100.0 / l as f64),
            (Some(t), _) => format!("ctx {t} tok"),
            _ => "ctx -".into(),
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

    fn chat_error(&mut self, text: String) {
        self.chat.items.push(Entry::Error(text));
    }

    // ------------------------------------------------------------ the session

    /// Start (or restart) the session with the current settings.
    fn chat_start(&mut self) -> anyhow::Result<()> {
        let setup = &self.rl.setup;
        let backend = setup.backend(None)?;
        let resume = if self.chat.succeeded && !self.chat.sid.is_empty() {
            Some(self.chat.sid.clone())
        } else {
            None
        };
        let req = setup.session(
            &self.ws,
            Overrides {
                model: self.chat.model_override.as_deref(),
                resume: resume.as_deref(),
                enabled_mcp: &self.chat.enabled,
                ..Overrides::default()
            },
        );
        self.chat.model = req.spec.model.clone();
        self.chat.family = req.spec.family.clone();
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

    /// End the running session and start one that resumes it.
    fn chat_restart(&mut self) {
        if let Some(c) = self.chat.live.take() {
            c.close();
        }
        self.chat.restart_when_idle = false;
        if let Err(e) = self.chat_start() {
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
            self.chat_note("the session ended".into());
        }
    }

    pub(super) fn chat_hints(&mut self, hints: Vec<(String, String)>) {
        self.chat.hint_count = hints.len();
        for (key, line) in hints {
            if self.chat.hints_seen.insert(key) {
                self.chat_note(line);
            }
        }
    }

    pub(super) fn chat_event(&mut self, gen: u64, event: Event) {
        if gen != self.chat.gen {
            return;
        }
        match event {
            Event::Init { session_id, .. } => self.chat.sid = session_id,
            Event::Text { text } => {
                self.chat.clear_queued();
                self.chat.items.push(Entry::Assistant(text));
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
            } => self.chat_note(format!("[compacted] {pre_tokens} -> {post_tokens} tokens")),
            Event::GuardTripped { message, .. } => {
                self.chat_note(format!("guard tripped: {message}"))
            }
            Event::Error { message } => self.chat_error(message),
            Event::RateLimit { .. } | Event::Status { .. } => {}
            Event::Done(d) => self.chat_done(d),
        }
    }

    fn chat_done(&mut self, d: harness_core::stream::Done) {
        self.chat.cost += d.cost_usd;
        if !d.session_id.is_empty() {
            self.chat.sid = d.session_id.clone();
        }
        self.chat.clear_queued();
        if d.model_rejected {
            self.chat_rejected();
            return;
        }
        self.chat.succeeded = true;
        let model = self.chat.model.clone();
        if catalogue::availability(&model) != Some(true) {
            catalogue::mark(&model, true);
        }
        self.chat.items.push(Entry::Summary(format!(
            "{} in / {} out tokens · ${:.2}",
            d.usage.input_tokens, d.usage.output_tokens, d.cost_usd
        )));
        self.refresh_hints();
        let asked = context::take_mcp_requests(&self.ws, &d.session_id);
        if !asked.is_empty() {
            for n in &asked {
                if !self.chat.enabled.contains(n) {
                    self.chat.enabled.push(n.clone());
                }
            }
            self.chat_note(format!(
                "attaching {}: the session restarts, which costs one uncached turn",
                self.chat.enabled.join(", ")
            ));
            self.chat_restart();
            if let Some(c) = &self.chat.live {
                let _ = c.send(&context::mcp_continuation(&asked));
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
            self.chat_error(format!(
                "model {model} was refused and no substitute is chosen (it is pinned, or no other model is available); change it in harness.toml"
            ));
            return;
        };
        self.chat_note(format!(
            "model {model} is not available to this account; retrying once with {}",
            next.id
        ));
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
        match k.code {
            // Esc never interrupts the agent.
            KeyCode::Esc => self.chat.scroll = 0,
            KeyCode::Enter if empty => self.chat_toggle_tool(),
            KeyCode::Enter => {
                let line = self.chat.input.take();
                self.chat_submit(line.trim());
            }
            KeyCode::Up if empty => self.chat_move_tool(-1),
            KeyCode::Down if empty => self.chat_move_tool(1),
            KeyCode::PageUp => self.chat.scroll += self.chat.page,
            KeyCode::PageDown => self.chat.scroll = self.chat.scroll.saturating_sub(self.chat.page),
            _ => {
                self.chat.input.edit(k);
            }
        }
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
        self.chat_note("[interrupted]".into());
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
            self.chat_send(line);
        }
    }

    fn chat_send(&mut self, text: &str) {
        if self.chat.routing {
            self.chat_route(text);
            return;
        }
        self.chat_deliver(text);
    }

    /// Auto mode: one cheap call picks the model for the message; the session then starts (or
    /// restarts, resuming) on it and keeps it until the user asks `/model auto` again. The call
    /// runs off the UI thread; messages typed meanwhile wait and go out in order.
    fn chat_route(&mut self, text: &str) {
        self.chat.items.push(Entry::User {
            text: text.to_string(),
            queued: true,
        });
        self.chat.waiting.push(text.to_string());
        if self.chat.router_busy {
            return;
        }
        self.chat.router_busy = true;
        let (tx, ws, message) = (self.tx.clone(), self.ws.clone(), text.to_string());
        std::thread::spawn(move || {
            let routed = harness_core::setup::Setup::load(&ws)
                .and_then(|setup| auto::route(&ws, &setup, &message))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::Routed(routed));
        });
    }

    pub(super) fn chat_routed(&mut self, routed: Result<auto::Routed, String>) {
        self.chat.router_busy = false;
        let show = self.rl.setup.config.show_models();
        let family = match routed {
            Ok(r) => {
                if let Some(note) = r.note {
                    self.chat_note(note);
                }
                r.family
            }
            Err(e) => {
                let f = self.rl.setup.config.auto.planner.clone();
                self.chat_note(if show {
                    format!("router failed ({e}); using {f}")
                } else {
                    format!("router failed ({e}); using the default model")
                });
                f
            }
        };
        if show {
            self.chat_note(format!("router: {family}"));
        }
        self.chat.model_override = Some(family);
        self.chat.routing = false;
        self.refresh_model();
        self.chat_restart();
        for text in std::mem::take(&mut self.chat.waiting) {
            self.chat.clear_queued();
            self.chat
                .items
                .retain(|i| !matches!(i, Entry::User { text: t, .. } if *t == text));
            self.chat_deliver(&text);
        }
    }

    fn chat_deliver(&mut self, text: &str) {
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
        if self.chat.live.is_none() {
            if let Err(e) = self.chat_start() {
                self.chat_error(format!("{e:#}"));
                return;
            }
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
                });
            }
            Some(Err(e)) => self.chat_error(format!("{e:#}")),
            None => {}
        }
    }

    fn chat_command(&mut self, line: &str) {
        let rest = &line[1..];
        let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let args = args.trim();
        match name {
            "quit" => self.quit = true,
            "interrupt" => self.chat_interrupt(),
            "remember" => match memory::add(&self.ws, args) {
                Ok(()) => self.chat_note("remembered".into()),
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
            "model" if auto::is_auto(args) => {
                self.chat.routing = true;
                self.chat.model_override = None;
                self.chat_note("the router picks the model for your next message".into());
            }
            "model" => {
                self.chat.routing = false;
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
                        self.chat_note(format!(
                            "attaching {server}: the session restarts, which costs one uncached turn"
                        ));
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
    fn chat_force(&mut self, item: &str) {
        match context::load(&self.ws, item) {
            Ok(text) => {
                let _ = context::record_load(&self.ws, item, text.len());
                self.chat_note(format!("{item} will be added to your next message"));
                self.chat.forced.push(context::wrap(item, &text));
            }
            Err(e) => self.chat_error(format!("{e:#}")),
        }
    }

    // ------------------------------------------------------------ drawing

    fn chat_lines(&self, width: usize) -> Vec<Line<'static>> {
        let mut out: Vec<Line<'static>> = Vec::new();
        let dim = Style::default().fg(Color::DarkGray);
        for (n, item) in self.chat.items.iter().enumerate() {
            match item {
                Entry::User { text, queued } => {
                    let lines = wrap(text, width.saturating_sub(5));
                    for (i, l) in lines.iter().enumerate() {
                        let mut spans = vec![Span::styled(
                            if i == 0 { "you> " } else { "     " },
                            Style::default()
                                .fg(Color::Cyan)
                                .add_modifier(Modifier::BOLD),
                        )];
                        spans.push(Span::raw(l.clone()));
                        if *queued && i == lines.len() - 1 {
                            spans.push(Span::styled(
                                " [queued]",
                                Style::default().fg(Color::Yellow),
                            ));
                        }
                        out.push(Line::from(spans));
                    }
                }
                Entry::Assistant(text) => {
                    for l in wrap(text, width.saturating_sub(2)) {
                        out.push(Line::from(format!("  {l}")));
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
                    let mark = if selected { "›" } else { " " };
                    let arrow = if *expanded { "▾" } else { "▸" };
                    let style = if selected {
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::Yellow)
                    };
                    let tail = match result {
                        Some(r) if r.is_error => " (error)",
                        Some(_) => " (done)",
                        None => " (running)",
                    };
                    out.push(Line::from(Span::styled(
                        format!("{mark}{arrow} {name}{tail}"),
                        style,
                    )));
                    if *expanded {
                        for l in wrap(&format!("input: {input}"), width.saturating_sub(6)) {
                            out.push(Line::from(Span::styled(format!("      {l}"), dim)));
                        }
                        if let Some(r) = result {
                            let text = format!("result ({} chars): {}", r.chars, r.preview);
                            let color = if r.is_error { Color::Red } else { Color::Gray };
                            for l in wrap(&text, width.saturating_sub(6)) {
                                out.push(Line::from(Span::styled(
                                    format!("      {l}"),
                                    Style::default().fg(color),
                                )));
                            }
                        }
                    }
                }
                Entry::Note(t) => {
                    for l in wrap(t, width.saturating_sub(2)) {
                        out.push(Line::from(Span::styled(format!("· {l}"), dim)));
                    }
                }
                Entry::Error(t) => {
                    for l in wrap(&format!("error: {t}"), width.saturating_sub(2)) {
                        out.push(Line::from(Span::styled(
                            format!("! {l}"),
                            Style::default().fg(Color::Red),
                        )));
                    }
                }
                Entry::Summary(t) => out.push(Line::from(Span::styled(format!("  — {t}"), dim))),
            }
        }
        out
    }

    pub(super) fn draw_chat(&mut self, f: &mut Frame, area: Rect) {
        let rows = Layout::vertical([Constraint::Min(2), Constraint::Length(3)]).split(area);
        let height = rows[0].height as usize;
        self.chat.page = height.saturating_sub(2).max(1);
        let lines = self.chat_lines(rows[0].width as usize);
        let max_scroll = lines.len().saturating_sub(height);
        self.chat.scroll = self.chat.scroll.min(max_scroll);
        let end = lines.len() - self.chat.scroll;
        let start = end.saturating_sub(height);
        let mut shown: Vec<Line> = lines[start..end].to_vec();
        if self.chat.items.is_empty() {
            shown.push(Line::from(Span::styled(
                "Type a message and press Enter. /help lists the commands. Esc never interrupts; Ctrl+C asks first.",
                Style::default().fg(Color::DarkGray),
            )));
        }
        f.render_widget(Paragraph::new(shown), rows[0]);
        let title = if self.chat.busy() {
            " message · the agent is working; Enter queues your message "
        } else {
            " message "
        };
        let block = Block::default().borders(Borders::ALL).title(title);
        let inner = block.inner(rows[1]);
        f.render_widget(block, rows[1]);
        let w = inner.width as usize;
        let cursor = self.chat.input.cursor;
        let skip = (cursor + 1).saturating_sub(w);
        let text: String = self.chat.input.text.chars().skip(skip).take(w).collect();
        f.render_widget(Paragraph::new(trunc(&text, w + 1)), inner);
        if !self.chat.confirm_interrupt {
            f.set_cursor_position((inner.x + (cursor - skip) as u16, inner.y));
        }
    }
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
