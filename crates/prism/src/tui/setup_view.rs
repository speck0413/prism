//! The Setup view: MCP servers, subagents, skills, extensions (with trust), models
//! (latest or pinned) and memory, each a list with add and remove, plus reload of everything.

use super::app::{App, Section};
use super::theme::Tok;
use super::widgets::{pad, trunc, Input};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent};
use prism_core::api;
use prism_core::reload::Item;
use prism_core::settings::Settings;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

/// The order of the ribbon and of the desktop app: Memory first.
const SECTIONS: [(Section, &str); 10] = [
    (Section::Checkup, "Check setup"),
    (Section::Memory, "Rules we keep"),
    (Section::Mcp, "MCP servers"),
    (Section::Agents, "Subagents"),
    (Section::Skills, "Skills"),
    (Section::Extensions, "Extensions"),
    (Section::Models, "Models"),
    (Section::Remote, "Remote access"),
    (Section::DocModels, "Document models"),
    (Section::Options, "Options"),
];

/// The one line under a section's title that says what it is.
fn about(s: Section) -> &'static str {
    match s {
        Section::Checkup => "What works on this computer and in this folder.",
        Section::Memory => "Facts Claude should always know about this project.",
        Section::Mcp => "MCP servers give Claude extra tools, such as files or databases.",
        Section::Agents => {
            "Subagents are helpers with their own instructions, for jobs like reviewing."
        }
        Section::Skills => "Written know-how Claude loads only when a task needs it.",
        Section::Extensions => "Extensions are small programs that add commands to Prism.",
        Section::Models => {
            "A family name such as \"haiku\" follows the newest model; pinning fixes one."
        }
        Section::Remote => "This computer's own: the phone web app, and controlling this computer from another one.",
        Section::DocModels => "The models that read scanned pages, layout and tables, on this computer; downloaded only when you press Enter.",
        Section::Options => "How Prism looks and what it shows.",
    }
}

/// The lists shown: the Models list only while `[ui] show_models` is on.
fn visible(show_models: bool) -> Vec<(Section, &'static str)> {
    SECTIONS
        .into_iter()
        .filter(|(s, _)| show_models || *s != Section::Models)
        .collect()
}

pub struct Row {
    pub label: String,
    pub detail: String,
    /// What the actions name: a server, agent, skill, extension, workflow, family or line number.
    pub key: String,
}

pub struct SetupState {
    pub section: Section,
    sel: usize,
    rows: Vec<Row>,
    error: Option<String>,
    prompt: Option<Input>,
    confirm: Option<String>,
    /// What the workspace (here or on the host) said last.
    pub settings: Option<Settings>,
    /// The lines of Check setup (a folder here only).
    pub checkup: Vec<prism_core::checkup::Line>,
    /// Settings > Remote access, as last read.
    pub remote: Option<prism_core::access::Overview>,
    /// Settings > Remote access > Notifications, as last read: the switches and the browsers.
    pub push: Option<prism_core::push::View>,
    /// The prompt is for this Remote access setting (a port), not an add.
    prompt_key: Option<String>,
}

impl Default for SetupState {
    fn default() -> Self {
        SetupState {
            section: Section::Memory,
            sel: 0,
            rows: Vec::new(),
            error: None,
            prompt: None,
            confirm: None,
            settings: None,
            checkup: Vec::new(),
            remote: None,
            push: None,
            prompt_key: None,
        }
    }
}

impl SetupState {
    pub fn modal(&self) -> bool {
        self.prompt.is_some() || self.confirm.is_some()
    }

    /// Read the workspace's settings through the same trait for a folder here and one there.
    pub fn refresh(&mut self, api: &dyn api::Workspace) {
        match api.settings() {
            Ok(s) => {
                self.settings = Some(s);
                self.error = None;
            }
            Err(e) => {
                self.error = Some(format!("{e:#}"));
            }
        }
        self.rebuild();
    }

    pub(super) fn rebuild_rows(&mut self) {
        self.rebuild();
    }

    pub(super) fn selected_key(&self) -> Option<String> {
        self.selected().map(|r| r.key.clone())
    }

    pub(super) fn ask_confirm(&mut self, key: &str) {
        self.confirm = Some(key.to_string());
    }

    /// Ask for a line of text for `key` (a Remote access port, a document model).
    pub(super) fn ask_text(&mut self, key: &str) {
        self.prompt_key = Some(key.to_string());
        self.prompt = Some(Input::default());
    }

    pub(super) fn ask_port(&mut self, key: &str) {
        self.prompt_key = Some(key.to_string());
        self.prompt = Some(Input::default());
    }

    /// The rows of the selected list from the last settings.
    fn rebuild(&mut self) {
        if self.section == Section::DocModels {
            self.rows = super::docmodels_view::rows(&prism_core::docmodels::status());
            self.sel = self.sel.min(self.rows.len().saturating_sub(1));
            return;
        }
        if self.section == Section::Remote {
            self.rows = self
                .remote
                .as_ref()
                .map(super::remote_view::rows)
                .unwrap_or_default();
            if let Some((s, b)) = &self.push {
                self.rows.extend(super::remote_view::push_rows(s, b));
            }
            self.sel = self.sel.min(self.rows.len().saturating_sub(1));
            return;
        }
        self.rows = match &self.settings {
            _ if self.section == Section::Checkup => self
                .checkup
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    use prism_core::checkup::Level;
                    let word = match l.level {
                        Level::Problem => "Needs you",
                        Level::Warn => "Note",
                        Level::Ok => "OK",
                    };
                    let detail = match &l.fix {
                        Some((_, label)) => format!("{}  (Enter: {label})", l.text),
                        None => l.text.clone(),
                    };
                    Row {
                        label: word.to_string(),
                        detail,
                        key: i.to_string(),
                    }
                })
                .collect(),
            Some(s) => rows(s, self.section),
            None => Vec::new(),
        };
        self.sel = self.sel.min(self.rows.len().saturating_sub(1));
    }

    fn show_models(&self) -> bool {
        self.settings.as_ref().is_some_and(|s| s.show_models)
    }

    pub(super) fn focus(&mut self, key: &str) {
        if let Some(i) = self.rows.iter().position(|r| r.key == key) {
            self.sel = i;
        }
    }

    fn selected(&self) -> Option<&Row> {
        self.rows.get(self.sel)
    }

    fn index(&self, show_models: bool) -> usize {
        visible(show_models)
            .iter()
            .position(|(s, _)| *s == self.section)
            .unwrap_or(0)
    }
}

fn rows(st: &Settings, section: Section) -> Vec<Row> {
    let row = |label: &str, detail: String, key: &str| Row {
        label: label.to_string(),
        detail,
        key: key.to_string(),
    };
    match section {
        // Built from prism_core::checkup by the app (it needs the folder); Remote access from
        // the overview.
        Section::Checkup | Section::Remote | Section::DocModels => Vec::new(),
        Section::Mcp => st
            .mcp
            .iter()
            .map(|m| {
                let what = if m.detail.starts_with("http") {
                    "connects to a web address"
                } else {
                    "runs a program"
                };
                row(&m.name, what.to_string(), &m.name)
            })
            .collect(),
        Section::Options => {
            let mut v = vec![
                row("Theme", String::new(), "theme"),
                row(
                    &format!("Show models: {}", if st.show_models { "on" } else { "off" }),
                    String::new(),
                    "show_models",
                ),
                row(
                    &format!(
                        "Sandbox commands (recommended): {}",
                        if st.safety.sandbox { "on" } else { "off" }
                    ),
                    st.safety.note.clone().unwrap_or_else(|| {
                        "Commands can only change files in this project.".to_string()
                    }),
                    "sandbox",
                ),
            ];
            for k in prism_core::harnessauth::OTHERS {
                let on = st.used_harnesses.iter().any(|u| u == k);
                v.push(row(
                    &format!(
                        "I use {}: {}",
                        prism_core::discovery::label(k),
                        if on { "yes" } else { "no" }
                    ),
                    "Prism then checks that it is installed and signed in. Claude is always on."
                        .to_string(),
                    &format!("use:{k}"),
                ));
            }
            if st.show_models {
                let auto = st.model == "auto";
                // The real model: the newest of a family, a model of your own, or the id.
                let name = |m: &str| {
                    st.models
                        .iter()
                        .find(|r| r.family == m && !r.name.is_empty())
                        .map(|r| r.name.clone())
                        .unwrap_or_else(|| {
                            if st.config["models"][m].is_object() {
                                m.to_string()
                            } else {
                                prism_core::words::model_name(m)
                            }
                        })
                };
                v.push(row(
                    &format!(
                        "Model: {}",
                        if auto {
                            "Auto".to_string()
                        } else {
                            name(&st.model)
                        }
                    ),
                    if auto {
                        "Auto: Prism picks the model for each step.".to_string()
                    } else {
                        "One model for every call. Enter switches to Auto.".to_string()
                    },
                    "model",
                ));
            }
            v
        }
        Section::Agents => st
            .agents
            .iter()
            .map(|a| {
                let model = a
                    .model
                    .as_ref()
                    .filter(|_| st.show_models)
                    .map(|m| format!(" [{m}]"))
                    .unwrap_or_default();
                let sub = if a.subagent {
                    ""
                } else {
                    " (used in task steps)"
                };
                row(&a.name, format!("{}{model}{sub}", a.description), &a.name)
            })
            .collect(),
        Section::Skills => st
            .skills
            .iter()
            .map(|s| row(&s.name, s.detail.clone(), &s.name))
            .collect(),
        Section::Extensions => st
            .extensions
            .iter()
            .map(|e| {
                let stem = e.file.strip_suffix(".js").unwrap_or(&e.file).to_string();
                let detail = match e.state.as_str() {
                    "untrusted" => "Not trusted. Read it, then press t to trust it".to_string(),
                    "failed" => format!("Failed: {}", e.error.clone().unwrap_or_default()),
                    _ => "Trusted".to_string(),
                };
                row(&e.file, detail, &stem)
            })
            .collect(),
        Section::Models => st
            .models
            .iter()
            .map(|m| {
                let state = if m.pinned {
                    "Pinned"
                } else {
                    "Follows the latest"
                };
                let avail = match m.available {
                    Some(false) => " · Not available to you",
                    _ => "",
                };
                row(&m.family, format!("{} · {state}{avail}", m.id), &m.family)
            })
            .collect(),
        Section::Memory => st
            .memory
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let fact = l.trim_start_matches("- ").to_string();
                row(&format!("{}", i + 1), fact, &format!("{}", i + 1))
            })
            .collect(),
    }
}

/// The name the settings methods know a list by.
fn section_name(s: Section) -> &'static str {
    match s {
        Section::Checkup => "checkup",
        Section::Mcp => "mcp",
        Section::Agents => "agents",
        Section::Skills => "skills",
        Section::Extensions => "extensions",
        Section::Memory => "memory",
        Section::Models => "models",
        Section::Options => "options",
        Section::Remote => "remote",
        Section::DocModels => "docmodels",
    }
}

/// What `a` asks for in each list.
fn add_hint(s: Section) -> Option<&'static str> {
    Some(match s {
        Section::Mcp => "Add MCP server: NAME COMMAND [ARGS]  or  NAME URL",
        Section::Agents => "Add subagent: NAME | description",
        Section::Skills => "Add skill: NAME | description",
        Section::Extensions => "Add extension: NAME (it stays untrusted until you press t)",
        Section::Memory => "Remember: a one-line fact",
        Section::Checkup => "Check command (for example: npm test)",
        Section::Remote => "Port (a number from 1024 to 65535), Enter saves, Esc cancels",
        Section::DocModels => super::docmodels_view::HINT,
        Section::Models | Section::Options => return None,
    })
}

impl App {
    pub(super) fn setup_key(&mut self, k: KeyEvent) {
        if let Some(input) = &mut self.setup.prompt {
            match k.code {
                KeyCode::Esc => {
                    self.setup.prompt = None;
                    self.setup.prompt_key = None;
                }
                KeyCode::Enter => {
                    let text = input.take();
                    self.setup.prompt = None;
                    match self.setup.prompt_key.take() {
                        Some(key) if key.starts_with("docm:") => self.docmodels_set(&key, &text),
                        Some(key) => self.remote_port(&key, &text),
                        None => self.setup_add(text.trim()),
                    }
                }
                _ => {
                    input.edit(k);
                }
            }
            return;
        }
        if self.setup.confirm.is_some() {
            let key = self.setup.confirm.take().unwrap_or_default();
            if matches!(k.code, KeyCode::Char('y' | 'Y')) {
                if self.setup.section == Section::Remote {
                    self.remote_remove(&key);
                } else {
                    self.setup_remove(&key);
                }
            }
            return;
        }
        if self.setup.section == Section::Remote && self.remote_key(k.code) {
            return;
        }
        if self.setup.section == Section::DocModels && self.docmodels_key(k.code) {
            return;
        }
        let s = &mut self.setup;
        match k.code {
            KeyCode::Left | KeyCode::Char('h') => self.setup_move_section(-1),
            KeyCode::Right | KeyCode::Char('l') => self.setup_move_section(1),
            KeyCode::Up | KeyCode::Char('k') => s.sel = s.sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                s.sel = (s.sel + 1).min(s.rows.len().saturating_sub(1))
            }
            KeyCode::Char('a') => {
                if add_hint(s.section).is_some() {
                    s.prompt = Some(Input::default());
                } else {
                    self.set_flash("Models are not added. Pin (p) or unpin (u) one.", true);
                }
            }
            KeyCode::Char('d') => match s.selected() {
                Some(r) if !matches!(s.section, Section::Models | Section::Options) => {
                    s.confirm = Some(r.key.clone());
                }
                _ => self.set_flash("There is nothing to remove here.", true),
            },
            KeyCode::Char('t') if s.section == Section::Extensions => self.setup_trust(),
            KeyCode::Char('p') if s.section == Section::Models => self.setup_pin(true),
            KeyCode::Char('u') if s.section == Section::Models => self.setup_pin(false),
            KeyCode::Char('R') => self.reload(&Item::ALL),
            KeyCode::Enter if s.section == Section::Checkup => self.checkup_fix(),
            KeyCode::Enter | KeyCode::Char(' ') if s.section == Section::Options => {
                match s.selected().map(|r| r.key.clone()).as_deref() {
                    Some("theme") => self.run_cmd(super::app::Cmd::ToggleTheme),
                    Some("sandbox") => self.setup_toggle_sandbox(),
                    Some("model") => self.setup_toggle_model_auto(),
                    Some(k) if k.starts_with("use:") => self.setup_toggle_used(&k[4..]),
                    _ => self.setup_toggle_models(),
                }
            }
            _ => {}
        }
    }

    fn setup_move_section(&mut self, d: i32) {
        let show = self.setup.show_models();
        let list = visible(show);
        let n = list.len() as i32;
        let i = (self.setup.index(show) as i32 + d).clamp(0, n - 1) as usize;
        self.select_section(list[i].0);
    }

    /// Change one setting on the workspace (here or on the host), then read it back.
    fn setup_set(&mut self, key: &str, value: serde_json::Value) {
        let r = self.api.settings_set(key, &value);
        // A folder here keeps its own copy of the config for the chat; it is re-read.
        if r.is_ok() && !self.api.is_remote() {
            self.reload(&[Item::Config]);
        }
        self.setup_done(r);
    }

    /// Flip `[ui] show_models` in prism.toml (on the host for a remote workspace).
    pub(super) fn setup_toggle_models(&mut self) {
        let on = !self.setup.show_models();
        self.setup_set("show_models", on.into());
    }

    /// Add or drop one harness in "Harnesses I use".
    fn setup_toggle_used(&mut self, key: &str) {
        let mut used: Vec<String> = self
            .setup
            .settings
            .as_ref()
            .map(|s| s.used_harnesses.clone())
            .unwrap_or_default();
        if used.iter().any(|u| u == key) {
            used.retain(|u| u != key);
        } else {
            used.push(key.to_string());
        }
        self.setup_set("harnesses_used", used.into());
    }

    /// Sandbox commands on or off.
    fn setup_toggle_sandbox(&mut self) {
        let on = !self.safety().sandbox;
        self.setup_set("sandbox", on.into());
    }

    /// The sandbox of the workspace on screen.
    pub(super) fn safety(&self) -> prism_core::settings::Safety {
        match &self.setup.settings {
            Some(s) => s.safety.clone(),
            None => prism_core::settings::Safety::of(&self.rl.setup.config),
        }
    }

    /// Model: Auto (the first visible entry), or the one named in the config.
    fn setup_toggle_model_auto(&mut self) {
        let Some(st) = self.setup.settings.clone() else {
            return;
        };
        let next = if st.model == "auto" {
            prism_core::settings::auto_setting(&st.config)
        } else {
            "auto".to_string()
        };
        self.setup_set("model", next.into());
    }

    /// Whether model choices are shown, for the workspace on screen.
    pub(super) fn show_models(&self) -> bool {
        if self.api.is_remote() {
            self.setup.show_models()
        } else {
            self.rl.setup.config.show_models()
        }
    }

    fn setup_done(&mut self, r: Result<String>) {
        match r {
            Ok(m) => self.set_flash(m, false),
            Err(e) => self.set_flash(format!("{e:#}"), true),
        }
        self.setup.refresh(&*self.api);
    }

    fn setup_add(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let name = text.split('|').next().unwrap_or(text).trim().to_string();
        let section = self.setup.section;
        if section == Section::Checkup {
            self.setup_set("check", text.into());
            self.checkup_refresh();
            self.setup.refresh(&*self.api);
            return;
        }
        if section == Section::Memory {
            self.writing_memory();
        }
        let r = self.api.settings_add(section_name(section), text);
        let added = r.is_ok();
        self.setup_done(r);
        if added {
            let key = if section == Section::Mcp {
                text.split_whitespace().next().unwrap_or("")
            } else {
                &name
            };
            self.setup.focus(key);
        }
    }

    fn setup_remove(&mut self, key: &str) {
        if self.setup.section == Section::Memory {
            self.writing_memory();
        }
        let r = self
            .api
            .settings_remove(section_name(self.setup.section), key);
        self.setup_done(r);
    }

    /// Trust the extensions as shown: the hashes on screen go with the request, so only the code
    /// that was displayed is trusted.
    fn setup_trust(&mut self) {
        let seen: std::collections::BTreeMap<String, String> = self
            .setup
            .settings
            .as_ref()
            .map(|s| {
                s.extensions
                    .iter()
                    .map(|e| (e.file.clone(), e.hash.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let r = self.api.settings_trust(Some(&seen));
        if r.is_ok() && !self.api.is_remote() {
            self.reload(&[Item::Extensions]);
        }
        self.setup_done(r);
    }

    fn setup_pin(&mut self, pin: bool) {
        let Some(family) = self.setup.selected().map(|r| r.key.clone()) else {
            return;
        };
        let r = self.api.settings_pin(&family, pin);
        self.setup_done(r);
    }

    pub(super) fn draw_setup(&mut self, f: &mut Frame, area: Rect) {
        // A download moves on its own: its rows are read at every frame.
        if self.setup.section == Section::DocModels && self.setup.prompt.is_none() {
            self.setup.rebuild_rows();
        }
        let th = self.theme;
        let show_models = self.setup.show_models();
        let s = &self.setup;
        let foot_h = if s.prompt.is_some() { 2 } else { 1 };
        let rows = Layout::vertical([Constraint::Min(3), Constraint::Length(foot_h)]).split(area);
        let cols = Layout::horizontal([
            Constraint::Length(20),
            Constraint::Length(1),
            Constraint::Min(10),
        ])
        .split(rows[0]);
        let mut names: Vec<Line> = vec![Line::styled(" Settings", th.bold(Tok::Text))];
        for (sec, name) in visible(show_models) {
            let style = if sec == s.section {
                th.selected().add_modifier(Modifier::BOLD)
            } else {
                th.text()
            };
            names.push(Line::from(Span::styled(
                pad(&format!(" {name}"), cols[0].width as usize),
                style,
            )));
        }
        f.render_widget(Paragraph::new(names), cols[0]);
        for y in 0..cols[1].height {
            f.render_widget(
                Paragraph::new("│").style(th.fg(Tok::Hairline)),
                Rect::new(cols[1].x, cols[1].y + y, 1, 1),
            );
        }
        let title = SECTIONS
            .iter()
            .find(|(x, _)| *x == s.section)
            .map_or("", |x| x.1);
        let inner = cols[2];
        f.render_widget(
            Paragraph::new(format!(" {title} · {}", s.rows.len())).style(th.bold(Tok::Text)),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );
        // The code that trusting would trust, by its hash, for the selected file.
        let code = (s.section == Section::Extensions)
            .then(|| {
                let key = s.selected()?.key.clone();
                s.settings
                    .as_ref()?
                    .extensions
                    .iter()
                    .find(|e| e.file.strip_suffix(".js").unwrap_or(&e.file) == key)
                    .map(|e| e.hash.clone())
            })
            .flatten();
        let warn = if s.section == Section::Extensions {
            1 + 2 * u16::from(code.is_some())
        } else {
            f.render_widget(
                Paragraph::new(trunc(
                    &format!(" {}", about(s.section)),
                    inner.width as usize,
                ))
                .style(th.dim()),
                Rect::new(inner.x, inner.y + 1, inner.width, 1),
            );
            1
        };
        if let Some(h) = &code {
            // The whole hash, on a line of its own: it is what trusting would trust.
            f.render_widget(
                Paragraph::new(" Code of the selected file (sha-256):").style(th.dim()),
                Rect::new(inner.x, inner.y + 2, inner.width, 1),
            );
            f.render_widget(
                Paragraph::new(format!(" {h}")).style(th.dim()),
                Rect::new(inner.x, inner.y + 3, inner.width, 1),
            );
        }
        if s.section == Section::Extensions {
            let where_ = self.api.host().map_or_else(
                || "your rights".to_string(),
                |h| format!("your rights on {h}"),
            );
            f.render_widget(
                Paragraph::new(trunc(
                    &format!(" Extensions are code that runs with {where_}."),
                    inner.width as usize,
                ))
                .style(th.fg(Tok::Running)),
                Rect::new(inner.x, inner.y + 1, inner.width, 1),
            );
        }
        let list = Rect::new(
            inner.x,
            inner.y + 1 + warn,
            inner.width,
            inner.height.saturating_sub(1 + warn),
        );
        let h = list.height as usize;
        let skip = s.sel.saturating_sub(h.saturating_sub(1));
        let mut lines: Vec<Line> = Vec::new();
        if let Some(e) = &s.error {
            lines.push(Line::styled(format!(" {e}"), th.fg(Tok::Error)));
        }
        if s.rows.is_empty() && s.error.is_none() {
            lines.push(Line::styled(" Nothing here yet.", th.dim()));
        }
        let w = list.width as usize;
        let remote_w = s
            .rows
            .iter()
            .filter(|r| !r.detail.is_empty())
            .map(|r| r.label.chars().count())
            .max()
            .unwrap_or(18)
            .clamp(18, 40.min((w / 2).max(18)));
        for (i, r) in s.rows.iter().enumerate().skip(skip).take(h) {
            let style = if i == s.sel { th.selected() } else { th.text() };
            let text = if r.key == "theme" {
                format!(
                    " Theme: {} (Enter switches)",
                    if self.theme.mode == super::theme::Mode::Dark {
                        "Dark"
                    } else {
                        "Light"
                    }
                )
            } else if r.detail.is_empty() {
                format!(" {}", r.label)
            } else {
                // The options are sentences ("Workflow: Full review"), not names: they keep it all.
                let lw = if s.section == Section::Options {
                    r.label.chars().count().max(18)
                } else if matches!(s.section, Section::Remote | Section::DocModels) {
                    // Addresses and codes are values to read in full; the help column lines up after them.
                    remote_w
                } else {
                    18
                };
                // U-01: a value and its help are two columns, not one run-on line.
                let sep = if s.section == Section::Options {
                    " — "
                } else {
                    " "
                };
                format!(" {:<lw$}{sep}{}", trunc(&r.label, lw), r.detail)
            };
            lines.push(Line::styled(pad(&trunc(&text, w), w), style));
        }
        f.render_widget(Paragraph::new(lines), list);

        let keys = match s.section {
            Section::Extensions => "↑↓ item  a add  d remove  t trust  R reload all",
            Section::Models => "↑↓ item  p pin  u unpin  R reload all",
            Section::Options => "↑↓ item  Enter or Space toggle  R reload all",
            Section::Remote => super::remote_view::KEYS,
            Section::DocModels => super::docmodels_view::KEYS,
            _ => "↑↓ item  a add  d remove  R reload all",
        };
        let foot = rows[1];
        let one = Rect::new(foot.x, foot.y + foot.height - 1, foot.width, 1);
        if let Some(key) = &s.confirm {
            let what = if key.starts_with("browser:") {
                "this browser (it has to pair again)"
            } else if key.starts_with("pushb:") {
                "this browser's notifications"
            } else {
                key.as_str()
            };
            f.render_widget(
                Paragraph::new(format!(" Remove {what}? (y/n)")).style(th.bold(Tok::Error)),
                one,
            );
        } else if s.prompt.is_none() {
            // U-01: the key hints give way to the input while it is open.
            f.render_widget(
                Paragraph::new(format!(" ←→ list  {keys}")).style(th.dim()),
                one,
            );
        }
        if let (Some(input), Some(hint)) = (&s.prompt, add_hint(s.section)) {
            let hint_row = Rect::new(foot.x, foot.y, foot.width, 1);
            f.render_widget(Paragraph::new(format!(" {hint}")).style(th.dim()), hint_row);
            // The input replaces the key hints while it is open.
            let at = Rect::new(foot.x, foot.y + 1, foot.width, 1);
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(" › ", th.fg(Tok::Accent)),
                    Span::styled(input.text.clone(), th.text()),
                ]))
                .style(th.on(Tok::Text, Tok::Paper)),
                at,
            );
            f.set_cursor_position((at.x + 3 + input.cursor as u16, at.y));
        }
    }

    pub(super) fn setup_select(&mut self, s: Section) {
        self.setup.section = s;
        self.setup.sel = 0;
        self.checkup_refresh();
        if s == Section::Remote {
            self.remote_refresh();
            return;
        }
        self.setup.refresh(&*self.api);
    }

    /// Check setup's lines, problems first (a folder on this machine only).
    fn checkup_refresh(&mut self) {
        use prism_core::checkup::Level;
        if self.setup.section != Section::Checkup || self.api.is_remote() {
            self.setup.checkup.clear();
            return;
        }
        let installed = prism_core::discovery::installed("claude");
        let mut lines = prism_core::checkup::run(&self.ws, installed, self.signed_in);
        lines.sort_by_key(|l| match l.level {
            Level::Problem => 0,
            Level::Warn => 1,
            Level::Ok => 2,
        });
        self.setup.checkup = lines;
    }

    /// Enter on a Check setup line: its one action.
    fn checkup_fix(&mut self) {
        use prism_core::checkup::Fix;
        let fix = self
            .setup
            .checkup
            .get(self.setup.sel)
            .and_then(|l| l.fix.as_ref().map(|f| f.0));
        match fix {
            Some(Fix::Install(tool)) => self.set_flash(tool.instructions(), false),
            Some(Fix::SignIn) => self.effect = Some(super::app::Effect::SignIn),
            Some(Fix::SetUpFolder) => match prism_core::init::init(&self.ws.root) {
                Ok(_) => self.set_flash("This folder is ready", false),
                Err(e) => self.set_flash(format!("The folder could not be set up: {e:#}"), true),
            },
            Some(Fix::TurnSandboxOn) => self.setup_set("sandbox", true.into()),
            Some(Fix::SetCheck) => self.setup.prompt = Some(Input::default()),
            Some(Fix::SandboxSelfTest) => {
                let lines = prism_core::checkup::self_test_lines(&self.ws);
                let bad = lines
                    .iter()
                    .any(|l| l.level != prism_core::checkup::Level::Ok);
                let text: Vec<String> = lines.into_iter().map(|l| l.text).collect();
                self.set_flash(text.join(" "), bad);
            }
            None => {}
        }
        self.checkup_refresh();
        self.setup.refresh(&*self.api);
    }
}
