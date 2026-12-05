//! The Setup view: MCP servers, subagents, skills, extensions (with trust), workflows, models
//! (latest or pinned) and memory, each a list with add and remove, plus reload of everything.

use super::app::{App, Section};
use super::theme::Tok;
use super::widgets::{pad, trunc, Input};
use anyhow::{bail, Result};
use crossterm::event::{KeyCode, KeyEvent};
use harness_core::config::Config;
use harness_core::ext::Extensions;
use harness_core::reload::{Item, Reloadable};
use harness_core::workspace::Workspace;
use harness_core::{agents, backend, catalogue, edit, mcp, memory, models, skills, trust};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

/// The order of the ribbon and of the desktop app: Memory first.
const SECTIONS: [(Section, &str); 8] = [
    (Section::Memory, "Memory"),
    (Section::Mcp, "MCP servers"),
    (Section::Agents, "Subagents"),
    (Section::Skills, "Skills"),
    (Section::Extensions, "Extensions"),
    (Section::Workflows, "Workflows"),
    (Section::Models, "Models"),
    (Section::Options, "Options"),
];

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
        }
    }
}

impl SetupState {
    pub fn modal(&self) -> bool {
        self.prompt.is_some() || self.confirm.is_some()
    }

    pub fn refresh(&mut self, ws: &Workspace, rl: &Reloadable) {
        match rows(ws, rl, self.section) {
            Ok(r) => {
                self.rows = r;
                self.error = None;
            }
            Err(e) => {
                self.rows.clear();
                self.error = Some(format!("{e:#}"));
            }
        }
        self.sel = self.sel.min(self.rows.len().saturating_sub(1));
    }

    fn focus(&mut self, key: &str) {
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

fn rows(ws: &Workspace, rl: &Reloadable, section: Section) -> Result<Vec<Row>> {
    let row = |label: &str, detail: String, key: &str| Row {
        label: label.to_string(),
        detail,
        key: key.to_string(),
    };
    Ok(match section {
        Section::Mcp => mcp::list(ws)?
            .into_iter()
            .map(|(n, s)| {
                let what = if s.starts_with("http") {
                    "connects to a web address"
                } else {
                    "runs a program"
                };
                row(&n, what.to_string(), &n)
            })
            .collect(),
        Section::Options => vec![
            row("Theme", String::new(), "theme"),
            row(
                &format!(
                    "Show model choices (advanced): {}",
                    if rl.setup.config.show_models() {
                        "on"
                    } else {
                        "off"
                    }
                ),
                String::new(),
                "show_models",
            ),
        ],
        Section::Agents => agents::list(ws)?
            .into_iter()
            .map(|a| {
                let model = a
                    .model
                    .filter(|_| rl.setup.config.show_models())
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
        Section::Skills => skills::list(ws)?
            .into_iter()
            .map(|s| row(&s.name, s.description, &s.name))
            .collect(),
        Section::Extensions => {
            let (ext, _) = Extensions::load(ws);
            ext.list()
                .into_iter()
                .map(|e| {
                    let stem = e.file.strip_suffix(".js").unwrap_or(&e.file).to_string();
                    let detail = match &e.error {
                        Some(err) if err.contains("not trusted") => {
                            "Not trusted. Read it, then press t to trust it".to_string()
                        }
                        Some(err) => format!("Failed: {err}"),
                        None => "Trusted".to_string(),
                    };
                    row(&e.file, detail, &stem)
                })
                .collect()
        }
        Section::Workflows => edit::list_workflows(ws)
            .into_iter()
            .map(|(n, d)| row(&n, d, &n))
            .collect(),
        Section::Models => {
            let config = &rl.setup.config;
            let Some(provider) = backend::provider_of(config, &config.backend) else {
                bail!("backend {} has no model catalogue", config.backend);
            };
            let fresh = Config::load(ws)?;
            let sites = models::sites(ws, &fresh)?;
            rl.setup
                .models
                .families(provider)
                .into_iter()
                .map(|(family, m)| {
                    let pinned: Vec<&str> = sites
                        .iter()
                        .filter(|s| {
                            s.setting == m.id
                                || catalogue::family_of(&s.setting).as_deref() == Some(&family)
                                    && rl.setup.models.resolve(provider, &s.setting).pinned
                        })
                        .map(|s| s.place.as_str())
                        .collect();
                    let state = if pinned.is_empty() {
                        "Follows the latest"
                    } else {
                        "Pinned"
                    };
                    let avail = match catalogue::availability(&m.id) {
                        Some(false) => " · Not available to you",
                        _ => "",
                    };
                    row(&family, format!("{} · {state}{avail}", m.id), &family)
                })
                .collect()
        }
        Section::Memory => memory::read(ws)?
            .lines()
            .enumerate()
            .map(|(i, l)| row(&format!("{}", i + 1), l.to_string(), &format!("{}", i + 1)))
            .collect(),
    })
}

/// What `a` asks for in each list.
fn add_hint(s: Section) -> Option<&'static str> {
    Some(match s {
        Section::Mcp => "Add MCP server: NAME COMMAND [ARGS]  or  NAME URL",
        Section::Agents => "Add subagent: NAME | description",
        Section::Skills => "Add skill: NAME | description",
        Section::Extensions => "Add extension: NAME (it stays untrusted until you press t)",
        Section::Workflows => "Add workflow: NAME | description",
        Section::Memory => "Remember: a one-line fact",
        Section::Models | Section::Options => return None,
    })
}

impl App {
    pub(super) fn setup_key(&mut self, k: KeyEvent) {
        if let Some(input) = &mut self.setup.prompt {
            match k.code {
                KeyCode::Esc => self.setup.prompt = None,
                KeyCode::Enter => {
                    let text = input.take();
                    self.setup.prompt = None;
                    self.setup_add(text.trim());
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
                self.setup_remove(&key);
            }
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
            KeyCode::Enter | KeyCode::Char(' ') if s.section == Section::Options => {
                if s.selected().is_some_and(|r| r.key == "theme") {
                    self.run_cmd(super::app::Cmd::ToggleTheme);
                } else {
                    self.setup_toggle_models();
                }
            }
            _ => {}
        }
    }

    fn setup_move_section(&mut self, d: i32) {
        let show = self.rl.setup.config.show_models();
        let list = visible(show);
        let n = list.len() as i32;
        let i = (self.setup.index(show) as i32 + d).clamp(0, n - 1) as usize;
        self.select_section(list[i].0);
    }

    /// Flip `[ui] show_models` in harness.toml (through core) and re-read the config.
    pub(super) fn setup_toggle_models(&mut self) {
        let on = !self.rl.setup.config.show_models();
        if let Err(e) = edit::set_show_models(&self.ws, on) {
            return self.set_flash(format!("{e:#}"), true);
        }
        self.reload(&[Item::Config]);
        self.setup.refresh(&self.ws, &self.rl);
        self.set_flash(
            format!(
                "Model choices are now {}.",
                if on { "shown" } else { "hidden" }
            ),
            false,
        );
    }

    fn setup_done(&mut self, r: Result<String>) {
        match r {
            Ok(m) => self.set_flash(m, false),
            Err(e) => self.set_flash(format!("{e:#}"), true),
        }
        self.setup.refresh(&self.ws, &self.rl);
    }

    fn setup_add(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let ws = self.ws.clone();
        let (name, desc) = match text.split_once('|') {
            Some((n, d)) => (n.trim(), d.trim()),
            None => (text, ""),
        };
        let r: Result<String> = match self.setup.section {
            Section::Mcp => {
                let parts: Vec<&str> = text.split_whitespace().collect();
                match parts.as_slice() {
                    [name, url] if url.starts_with("http://") || url.starts_with("https://") => {
                        mcp::add_http(&ws, name, url).map(|_| format!("Added {name}."))
                    }
                    [name, cmd, args @ ..] => {
                        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
                        mcp::add_stdio(&ws, name, cmd, &args, &[]).map(|_| format!("Added {name}."))
                    }
                    _ => Err(anyhow::anyhow!("give NAME COMMAND [ARGS] or NAME URL")),
                }
            }
            Section::Agents => {
                agents::new_agent(&ws, name, desc, None, &[]).map(|_| format!("Added {name}."))
            }
            Section::Skills => skills::new_skill(&ws, name, desc).map(|_| format!("Added {name}.")),
            Section::Extensions => harness_core::ext::new_extension(&ws, name)
                .map(|_| format!("Added {name}. It is not trusted yet: read it, then press t.")),
            Section::Workflows => {
                edit::new_workflow(&ws, name, desc).map(|_| format!("Added {name}."))
            }
            Section::Memory => memory::add(&ws, text).map(|_| "Remembered.".to_string()),
            Section::Models | Section::Options => Err(anyhow::anyhow!("nothing to add here")),
        };
        let added = r.is_ok();
        self.setup_done(r);
        if added {
            let key = if self.setup.section == Section::Mcp {
                text.split_whitespace().next().unwrap_or("")
            } else {
                name
            };
            self.setup.focus(key);
        }
    }

    fn setup_remove(&mut self, key: &str) {
        let ws = self.ws.clone();
        let r: Result<String> = match self.setup.section {
            Section::Mcp => mcp::remove(&ws, key),
            Section::Agents => edit::remove_agent(&ws, key),
            Section::Skills => edit::remove_skill(&ws, key),
            Section::Extensions => edit::remove_extension(&ws, key),
            Section::Workflows => edit::remove_workflow(&ws, key),
            Section::Memory => key
                .parse::<usize>()
                .map_err(Into::into)
                .and_then(|n| memory::forget(&ws, n))
                .map(|_| ()),
            Section::Models | Section::Options => Ok(()),
        }
        .map(|_| format!("Removed {key}."));
        self.setup_done(r);
    }

    fn setup_trust(&mut self) {
        let r = trust::trust_extensions(&self.ws).map(|names| {
            if names.is_empty() {
                "There is no extension to trust.".to_string()
            } else {
                format!("Trusted {}.", names.join(", "))
            }
        });
        self.setup_done(r);
    }

    fn setup_pin(&mut self, pin: bool) {
        let Some(family) = self.setup.selected().map(|r| r.key.clone()) else {
            return;
        };
        let config = &self.rl.setup.config;
        let Some(provider) = backend::provider_of(config, &config.backend) else {
            return self.set_flash("This backend has no model list.", true);
        };
        let m = &self.rl.setup.models;
        let r = if pin {
            models::pin(&self.ws, m, provider, &family, None)
                .map(|id| format!("Pinned {family} to {id}."))
        } else {
            models::unpin(&self.ws, m, provider, Some(&family), None).map(|done| {
                if done.is_empty() {
                    "Nothing was pinned.".to_string()
                } else {
                    format!("Stopped pinning {}.", done.join(", "))
                }
            })
        };
        self.setup_done(r);
    }

    pub(super) fn draw_setup(&mut self, f: &mut Frame, area: Rect) {
        let th = self.theme;
        let show_models = self.rl.setup.config.show_models();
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
        let warn = u16::from(s.section == Section::Extensions);
        if warn == 1 {
            f.render_widget(
                Paragraph::new(trunc(
                    " Extensions are code that runs with your rights.",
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
                format!(" {:<18} {}", trunc(&r.label, 18), r.detail)
            };
            lines.push(Line::styled(pad(&trunc(&text, w), w), style));
        }
        f.render_widget(Paragraph::new(lines), list);

        let keys = match s.section {
            Section::Extensions => "↑↓ item  a add  d remove  t trust  R reload all",
            Section::Models => "↑↓ item  p pin  u unpin  R reload all",
            Section::Options => "↑↓ item  Enter or Space toggle  R reload all",
            _ => "↑↓ item  a add  d remove  R reload all",
        };
        let foot = rows[1];
        let one = Rect::new(foot.x, foot.y + foot.height - 1, foot.width, 1);
        if let Some(key) = &s.confirm {
            f.render_widget(
                Paragraph::new(format!(" Remove {key}? (y/n)")).style(th.bold(Tok::Error)),
                one,
            );
        } else {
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
        self.setup.refresh(&self.ws, &self.rl);
    }
}
