//! Remote workspaces in the terminal UI: the "Open remote…" prompt, the link to the host
//! (Reconnecting…, Reconnected, "2 viewing"), and chat over a detached session on the host.
//!
//! Everything the views show comes through `App::api` (`harness_core::api::Workspace`), the same
//! calls for a folder here and a folder there; this file only adds what exists for remote ones.

use super::app::{App, Msg};
use super::theme::Tok;
use super::widgets::{centered, pad, trunc, Input};
use crossterm::event::{KeyCode, KeyEvent};
use harness_core::api::{Attached, LinkState};
use harness_core::client;
use harness_core::modes::{Kind, Mode, Route, SendOpts};
use harness_core::remote::{Diagnosis, Fix, OWN};
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

/// The "Open remote…" prompt: `host:folder`, the places opened before, and what went wrong.
pub(super) struct Connect {
    pub input: Input,
    pub recent: Vec<String>,
    pub sel: Option<usize>,
    pub problem: Option<Diagnosis>,
    pub busy: bool,
}

/// What the link looked like last time, so a return is told once.
#[derive(Default)]
pub(super) struct LinkWatch {
    pub was_down: bool,
}

/// `host:path` or `tls://host:port/path` as typed.
pub(super) fn split(text: &str) -> Option<(String, String)> {
    if text.trim().starts_with(harness_core::registry::TLS_SCHEME) {
        return harness_core::registry::parse_tls_url(text.trim());
    }
    let (host, path) = text.trim().split_once(':')?;
    (!host.is_empty() && !path.is_empty()).then(|| (host.to_string(), path.to_string()))
}

impl App {
    pub(super) fn open_connect(&mut self) {
        let mut recent: Vec<String> = self
            .registry
            .list()
            .into_iter()
            .filter(|e| e.is_remote())
            .map(|e| e.key())
            .collect();
        for h in client::hosts::known() {
            if !recent.iter().any(|r| r.starts_with(&format!("{h}:"))) {
                recent.push(format!("{h}:"));
            }
        }
        recent.truncate(6);
        self.palette = None;
        self.connect = Some(Connect {
            input: Input::default(),
            recent,
            sel: None,
            problem: None,
            busy: false,
        });
    }

    pub(super) fn connect_idle(&mut self) {
        if let Some(c) = &mut self.connect {
            c.busy = false;
        }
    }

    pub(super) fn show_connect_problem(&mut self, host: &str, path: &str, d: Diagnosis) {
        let text = harness_core::registry::spec(host, path);
        self.open_connect();
        if let Some(c) = &mut self.connect {
            c.input = Input {
                cursor: text.chars().count(),
                text,
            };
            c.problem = Some(d);
        }
    }

    pub(super) fn connect_key(&mut self, k: KeyEvent) {
        let Some(c) = self.connect.as_mut() else {
            return;
        };
        if c.busy {
            return;
        }
        match k.code {
            KeyCode::Esc => self.connect = None,
            KeyCode::Up => {
                c.sel = match c.sel {
                    Some(0) | None => None,
                    Some(n) => Some(n - 1),
                }
            }
            KeyCode::Down => {
                if !c.recent.is_empty() {
                    c.sel = Some(c.sel.map_or(0, |n| (n + 1).min(c.recent.len() - 1)));
                }
            }
            KeyCode::Enter => {
                if let Some(i) = c.sel.take() {
                    let r = c.recent[i].clone();
                    c.input = Input {
                        cursor: r.chars().count(),
                        text: r,
                    };
                    return;
                }
                match split(&c.input.text) {
                    Some((host, path)) => {
                        c.busy = true;
                        c.problem = None;
                        self.effect = Some(super::app::Effect::OpenRemote { host, path });
                    }
                    None => {
                        self.set_flash("Type it as host:folder, for example devai:~/app.", true)
                    }
                }
            }
            // The fixes offered under a problem.
            KeyCode::Tab => {
                if let Some(p) = &c.problem {
                    if p.can_open {
                        if let Some((host, path)) = split(&c.input.text) {
                            c.busy = true;
                            self.effect = Some(super::app::Effect::OpenRemoteAnyway { host, path });
                        }
                    }
                }
            }
            KeyCode::F(2) => {
                if let Some(Diagnosis {
                    fix: Fix::Install { .. },
                    ..
                }) = &c.problem
                {
                    if let Some((host, _)) = split(&c.input.text) {
                        c.busy = true;
                        self.effect = Some(super::app::Effect::InstallRemote { host });
                    }
                }
            }
            _ => {
                if c.input.edit(k) {
                    c.sel = None;
                    c.problem = None;
                }
            }
        }
    }

    pub(super) fn draw_connect(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let Some(c) = &self.connect else {
            return;
        };
        let mut body: Vec<Line<'static>> = Vec::new();
        body.push(Line::from(vec![
            Span::styled("› ", th.fg(Tok::Accent)),
            Span::styled(c.input.text.clone(), th.text()),
        ]));
        if c.input.is_empty() {
            body[0].spans.push(Span::styled(
                "host:folder, e.g. devai:~/app, or tls://host:port/folder",
                th.dim(),
            ));
        }
        body.push(Line::raw(""));
        if c.busy {
            body.push(Line::styled(" Connecting…", th.fg(Tok::Running)));
        } else if let Some(p) = &c.problem {
            for l in super::widgets::wrap(&p.text, 56) {
                body.push(Line::styled(format!(" {l}"), th.fg(Tok::Error)));
            }
            body.push(Line::raw(""));
            let mut keys = vec![
                Span::styled(" Enter ", th.fg(Tok::Accent)),
                Span::styled("try again", th.dim()),
            ];
            if p.can_open {
                keys.push(Span::styled("   Tab ", th.fg(Tok::Accent)));
                keys.push(Span::styled("open anyway", th.dim()));
            }
            if let Fix::Install { command } = &p.fix {
                keys.push(Span::styled("   F2 ", th.fg(Tok::Accent)));
                keys.push(Span::styled("install it", th.dim()));
                body.push(Line::from(keys));
                body.push(Line::styled(format!(" or run: {command}"), th.dim()));
            } else if let Fix::Pair { command } = &p.fix {
                body.push(Line::from(keys));
                body.push(Line::styled(" Pair once, in a terminal:", th.dim()));
                body.push(Line::styled(format!("   {command}"), th.text()));
            } else {
                body.push(Line::from(keys));
            }
        } else if !c.recent.is_empty() {
            body.push(Line::styled(" Opened before", th.dim()));
            for (i, r) in c.recent.iter().enumerate() {
                let style = if c.sel == Some(i) {
                    th.selected()
                } else {
                    th.text()
                };
                body.push(Line::styled(format!(" {}", pad(&trunc(r, 58), 58)), style));
            }
        }
        let h = (body.len() + 2).min(area.height as usize) as u16;
        let w = area.width.saturating_sub(4).min(64);
        let mut r = centered(area, w, h);
        r.y = area.y + 3.min(area.height.saturating_sub(h));
        f.render_widget(Clear, r);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(th.fg(Tok::Hairline))
            .title(" Open a workspace on another computer ")
            .title_style(th.bold(Tok::Text));
        let inner = block.inner(r);
        f.render_widget(block, r);
        f.set_cursor_position((inner.x + 2 + c.input.cursor as u16, inner.y));
        f.render_widget(Paragraph::new(body), inner);
    }

    /// Called every tick: tell the person when the connection drops and when it is back, and
    /// refresh everything after an outage.
    pub(super) fn poll_link(&mut self) {
        if !self.api.is_remote() {
            return;
        }
        let down = self.api.link() != LinkState::Up;
        if down {
            self.link.was_down = true;
        }
        if !down && self.api.take_reconnected() && self.link.was_down {
            self.link.was_down = false;
            self.set_flash("Reconnected", false);
            self.board.refresh(&*self.api);
            self.runs.refresh(&*self.api);
            self.dash
                .refresh(&self.registry, &*self.api, self.signed_in);
            self.context.stale = true;
            self.chat_reattach_if_needed();
        }
    }

    /// The words for the status bar about the link, when there is something to say.
    pub(super) fn link_status(&self) -> Option<(&'static str, Tok)> {
        if !self.api.is_remote() {
            return None;
        }
        (self.api.link() != LinkState::Up).then_some(("⟳ Reconnecting…", Tok::Running))
    }

    /// "2 viewing", when more than one person looks at the session.
    pub(super) fn viewing(&self) -> Option<String> {
        let n = self.api.viewers();
        (self.api.is_remote() && n > 1).then(|| format!("{n} viewing"))
    }

    // ------------------------------------------------------------ chat on the host

    /// Attach to the host's running session (if there is one) in the background, so its history
    /// and what others say show up without anyone typing first.
    pub(super) fn chat_attach_existing(&mut self) {
        if !self.api.is_remote() || self.chat.live.is_some() || self.chat.attaching {
            return;
        }
        self.chat.attaching = true;
        let (tx, api) = (self.tx.clone(), self.api.clone());
        let gen = self.chat.gen;
        std::thread::spawn(move || {
            let r = api
                .attach_active()
                .map_err(|e| format!("{e:#}"))
                .and_then(|a| a.ok_or_else(String::new));
            let _ = tx.send(Msg::Attached(gen, r));
        });
    }

    fn chat_reattach_if_needed(&mut self) {
        if self.chat.live.is_none() {
            self.chat_attach_existing();
        }
    }

    /// What this chat says about a message the host routes: the mode, a profile it already
    /// knows, `/web`, the servers turned on, and the workflow of a Code-mode request.
    fn send_opts(&mut self, web: bool, profile: Option<Kind>) -> SendOpts {
        let code = self.chat.mode == Mode::Code;
        SendOpts {
            mode: Some(self.chat.mode),
            profile,
            web,
            mcp: self.chat.enabled.clone(),
            tier: if code {
                self.chat.tier.take().unwrap_or_default()
            } else {
                String::new()
            },
        }
    }

    /// A message typed in a remote workspace: it goes to the session on the host, which is
    /// started the first time, and the host routes it by the mode. Messages typed meanwhile are
    /// kept and go out in order.
    pub(super) fn remote_send(&mut self, text: &str, web: bool, profile: Option<Kind>) {
        let opts = self.send_opts(web, profile);
        self.chat.last_route = None;
        let mut sent = text.to_string();
        if !self.chat.forced.is_empty() {
            let mut parts = std::mem::take(&mut self.chat.forced);
            parts.push(sent);
            sent = parts.join("\n\n");
        }
        self.chat.items.push(super::chat::Entry::User {
            text: text.to_string(),
            queued: self.chat.busy() || opts.mode == Some(Mode::Auto),
            at: super::words::clock_now(),
        });
        match &self.chat.live {
            Some(c) => {
                let _ = c.send_routed(&sent, opts);
            }
            None => {
                self.chat.held.push((sent, opts));
                self.start_remote_chat();
            }
        }
    }

    /// The slash commands of a chat on a host. `true`: handled here.
    pub(super) fn remote_command(&mut self, name: &str, args: &str) -> bool {
        match name {
            "interrupt" => {
                if let Some(c) = &self.chat.live {
                    c.interrupt();
                }
            }
            "model" => self.chat_note(
                "The host picks the model by its own settings; see Settings there.".into(),
            ),
            _ if self.api.is_remote() && name.starts_with("mcp:") => {
                let server = name.trim_start_matches("mcp:");
                if self
                    .api
                    .settings()
                    .is_ok_and(|s| s.mcp.iter().any(|m| m.name == server))
                {
                    if !self.chat.enabled.iter().any(|e| e == server) {
                        self.chat.enabled.push(server.to_string());
                    }
                    self.chat_note(format!("{server} is attached from your next message."));
                } else {
                    self.chat_error(format!("no MCP server {server} on the host"));
                }
            }
            "remember" => match self.api.settings_add("memory", args) {
                Ok(_) => self.chat_note("Remembered.".into()),
                Err(e) => self.chat_error(format!("{e:#}")),
            },
            // Commands that ask for nothing from this machine (modes, /task, /web, /reload, the
            // context items) are the same ones a local chat has.
            "quit" | "web" | "task" | "mode" | "reload" | "memory" | "help" => return false,
            _ if ["skill:", "rules:", "design:"]
                .iter()
                .any(|p| name.starts_with(p)) =>
            {
                return false
            }
            _ => self.chat_error(format!(
                "unknown command /{name} here (extension commands run on the host's own machine)"
            )),
        }
        true
    }

    /// Attach to the host's session, starting one if none runs, unless that is under way.
    fn start_remote_chat(&mut self) {
        if self.chat.attaching {
            return;
        }
        self.chat.attaching = true;
        let (tx, api) = (self.tx.clone(), self.api.clone());
        let gen = self.chat.gen;
        std::thread::spawn(move || {
            let r = api.chat(None).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::Attached(gen, r));
        });
    }

    pub(super) fn on_attached(&mut self, gen: u64, r: Result<Attached, String>) {
        self.chat.attaching = false;
        if gen != self.chat.gen {
            return;
        }
        match r {
            Ok(a) => {
                self.chat.gen += 1;
                let gen = self.chat.gen;
                if !a.model.is_empty() {
                    self.chat.model = a.model.clone();
                }
                let tx = self.tx.clone();
                let events = a.events;
                std::thread::spawn(move || {
                    for event in events {
                        if tx.send(Msg::Session { gen, event }).is_err() {
                            return;
                        }
                    }
                    let _ = tx.send(Msg::SessionEnded { gen });
                });
                for (text, opts) in std::mem::take(&mut self.chat.held) {
                    let _ = a.control.send_routed(&text, opts);
                }
                if let Some(m) = a.mode {
                    self.chat.mode = m;
                }
                self.chat.live = Some(a.control);
            }
            // No running session to look at: nothing to say until someone types.
            Err(e) if e.is_empty() => {
                if !self.chat.held.is_empty() {
                    self.start_remote_chat();
                }
            }
            Err(e) => {
                self.chat.held.clear();
                self.chat.items.push(super::chat::Entry::Error(format!(
                    "The chat on {} couldn't start. {e}",
                    self.api.host().unwrap_or_default()
                )));
            }
        }
    }

    /// An event that came from the host's session.
    pub(super) fn remote_user_event(&mut self, text: String, cid: Option<String>) {
        // What this window sent is on screen already.
        if cid.as_deref() == Some(OWN) {
            return;
        }
        self.chat.items.push(super::chat::Entry::User {
            text,
            queued: false,
            at: super::words::clock_now(),
        });
    }
}

impl App {
    /// What the host decided for a message: the status words, an offer to make a task, or that
    /// the planner is at work (its result is a `Planned` event).
    pub(super) fn remote_routed(&mut self, route: &str, text: String) {
        use super::chat::Entry;
        let Some(route) = Route::from_wire(route) else {
            return;
        };
        self.chat.last_route = Some(route);
        match route {
            Route::Chat(_) => {}
            Route::Plan => {
                self.chat.clear_queued_pub();
                self.chat_note("Planning: turning this into tasks…".into());
            }
            Route::Suggest => {
                self.chat.clear_queued_pub();
                self.chat.set_offer(text);
                self.chat.items.push(Entry::Offer);
            }
        }
    }
}
