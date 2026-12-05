//! Settings: friendly forms to add and remove MCP servers, subagents, skills, extensions,
//! workflows and memory, choose latest or pinned models, reload everything, and the look.

use crate::app::{App, Msg, Problem};
use crate::fmt;
use crate::icons::Icon;
use crate::theme::{self, Tokens, Width};
use crate::widgets::*;
use egui::{RichText, Ui};
use harness_core::agents::{self, Agent};
use harness_core::config::Config;
use harness_core::models::{self, Models};
use harness_core::reload::{Item, Reloadable};
use harness_core::skills::{self, Skill};
use harness_core::workspace::Workspace;
use harness_core::{edit, ext, mcp, memory, trust};
use std::sync::{Arc, Mutex};

/// The sections of Settings, in the nav.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Section {
    #[default]
    Memory,
    Mcp,
    Subagents,
    Skills,
    Extensions,
    Workflows,
    Models,
    Options,
}

impl Section {
    pub fn all(show_models: bool) -> Vec<Section> {
        let mut v = vec![
            Section::Memory,
            Section::Mcp,
            Section::Subagents,
            Section::Skills,
            Section::Extensions,
            Section::Workflows,
        ];
        if show_models {
            v.push(Section::Models);
        }
        v.push(Section::Options);
        v
    }
    pub fn name(self) -> &'static str {
        match self {
            Section::Memory => "Memory",
            Section::Mcp => "MCP servers",
            Section::Subagents => "Subagents",
            Section::Skills => "Skills",
            Section::Extensions => "Extensions",
            Section::Workflows => "Workflows",
            Section::Models => "Models",
            Section::Options => "Options",
        }
    }
    pub fn icon(self) -> Icon {
        match self {
            Section::Memory => Icon::File,
            Section::Mcp => Icon::Dns,
            Section::Subagents => Icon::Robot,
            Section::Skills => Icon::Lightbulb,
            Section::Extensions => Icon::Extension,
            Section::Workflows => Icon::Workflow,
            Section::Models => Icon::Memory,
            Section::Options => Icon::Settings,
        }
    }
    fn about(self) -> &'static str {
        match self {
            Section::Memory => "Facts Claude should always know about this project. Nothing is remembered unless you add it here.",
            Section::Mcp => "Extra tools Claude can use, such as files or databases. Each one is a program or a web address.",
            Section::Subagents => "Helpers with their own instructions and model, for jobs like reviewing or exploring.",
            Section::Skills => "Written know-how Claude loads only when a task needs it.",
            Section::Extensions => "Small programs that add commands or steps to Harness.",
            Section::Workflows => "The steps a task goes through, for example write tests, then the code, then a review by you.",
            Section::Models => "A family name such as \"haiku\" always follows the newest model of that family. Pinning fixes it to one exact model.",
            Section::Options => "How Harness looks and what it shows.",
        }
    }
}

/// A table row inside a card: a name, a short detail and one quiet action at the end.
fn list_row(ui: &mut Ui, name: &str, detail: &str, action: &str, action_name: &str) -> bool {
    let t = *theme::current(ui.ctx());
    let mut clicked = false;
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 34.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.add(egui::Label::new(RichText::new(name).text_style(theme::label())).truncate());
            if !detail.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(detail)
                            .text_style(theme::dense())
                            .color(t.text_secondary),
                    )
                    .truncate(),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !action.is_empty() {
                    clicked = named(quiet_button(ui, action), action_name).clicked();
                }
            });
        },
    );
    hairline(ui);
    clicked
}

/// One model family, with its newest model and how this folder uses it.
#[derive(Clone, Debug)]
pub struct FamilyRow {
    pub family: String,
    pub latest_id: String,
    pub latest_name: String,
    /// Some setting says just the family (it follows the newest model).
    pub follows_latest: bool,
    /// Some setting is pinned to this newest model's id.
    pub pinned: bool,
}

struct SetupData {
    memory: Vec<String>,
    mcp: Vec<(String, String)>,
    agents: Vec<Agent>,
    skills: Vec<Skill>,
    workflows: Vec<String>,
    /// File name, trusted.
    exts: Vec<(String, bool)>,
    default_model: String,
}

#[derive(Default)]
pub struct SetupState {
    pub(crate) dirty: bool,
    pub(crate) section: Section,
    /// The Settings search box (UX-08).
    pub(crate) query: String,
    pub(crate) saved_at: Option<std::time::Instant>,
    data: Option<SetupData>,
    families: Vec<FamilyRow>,
    models_loaded: bool,
    models_error: Option<String>,
    reloadable: Arc<Mutex<Option<Reloadable>>>,
    preloading: bool,
    memory_new: String,
    mcp_name: String,
    mcp_cmd: String,
    agent_name: String,
    agent_desc: String,
    agent_model: String,
    skill_name: String,
    skill_desc: String,
    ext_name: String,
    wf_name: String,
    wf_from: String,
}

fn load_data(ws: &Workspace) -> SetupData {
    let memory = memory::read(ws)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(String::from)
        .collect();
    let exts = std::fs::read_dir(ws.extensions_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension()? != "js" {
                return None;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let src = std::fs::read_to_string(&p).unwrap_or_default();
            Some((name.clone(), trust::is_trusted(ws, &name, &src)))
        })
        .collect::<Vec<_>>();
    let mut exts = exts;
    exts.sort();
    SetupData {
        memory,
        mcp: mcp::list(ws).unwrap_or_default(),
        agents: agents::list(ws).unwrap_or_default(),
        skills: skills::list(ws).unwrap_or_default(),
        workflows: edit::workflow_names(ws),
        exts,
        default_model: Config::load(ws).map(|c| c.model).unwrap_or_default(),
    }
}

fn load_families(ws: &Workspace) -> anyhow::Result<Vec<FamilyRow>> {
    let config = Config::load(ws)?;
    let models = Models::new(&config);
    let Some(provider) = harness_core::backend::provider_of(&config, &config.backend) else {
        return Ok(Vec::new());
    };
    let sites = models::sites(ws, &config)?;
    Ok(models
        .families(provider)
        .into_iter()
        .map(|(family, m)| FamilyRow {
            follows_latest: sites.iter().any(|s| s.setting == family),
            pinned: sites.iter().any(|s| s.setting == m.id),
            latest_name: m.name.clone(),
            latest_id: m.id,
            family,
        })
        .collect())
}

impl App {
    pub(crate) fn on_models(&mut self, r: Result<Vec<FamilyRow>, String>) {
        self.setup.models_loaded = true;
        match r {
            Ok(f) => {
                self.setup.families = f;
                self.setup.models_error = None;
            }
            Err(e) => {
                self.log(format!("models: {e}"));
                self.setup.models_error = Some("The list of models couldn't be read.".into());
            }
        }
    }

    fn refresh_setup(&mut self) {
        let Some(ws) = self.ws().cloned() else { return };
        self.setup.data = Some(load_data(&ws));
        self.setup.dirty = false;
        let bus = self.bus.clone();
        std::thread::spawn(move || {
            bus.send(Msg::Models(
                load_families(&ws).map_err(|e| format!("{e:#}")),
            ))
        });
    }

    /// Load the reloadable setup in the background so a later reload can say what changed.
    pub(crate) fn preload_reloadable(&mut self) {
        if self.setup.preloading {
            return;
        }
        let Some(ws) = self.ws().cloned() else { return };
        self.setup.preloading = true;
        let slot = self.setup.reloadable.clone();
        std::thread::spawn(move || {
            if let Ok(rl) = Reloadable::load(&ws) {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(rl);
            }
        });
    }

    pub(crate) fn reload_everything(&mut self) {
        let Some(ws) = self.ws().cloned() else { return };
        self.log("reloading everything: config, prompts, skills, agents, mcp, extensions, workflows, memory, design, models");
        let (slot, bus) = (self.setup.reloadable.clone(), self.bus.clone());
        std::thread::spawn(move || {
            let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                match Reloadable::load(&ws) {
                    Ok(rl) => *guard = Some(rl),
                    Err(e) => return bus.send(Msg::Reloaded(Err(format!("{e:#}")))),
                }
            }
            let r = guard
                .as_mut()
                .map(|rl| rl.reload(&Item::ALL))
                .unwrap_or_else(|| Ok(Default::default()));
            bus.send(Msg::Reloaded(r.map_err(|e| format!("{e:#}"))));
        });
        self.setup.dirty = true;
    }

    pub(crate) fn on_reloaded(&mut self, r: Result<harness_core::reload::Report, String>) {
        match r {
            Ok(rep) => {
                for c in &rep.changes {
                    self.log(format!("reloaded {}: {}", c.item.name(), c.summary));
                }
                for w in &rep.warnings {
                    self.log(format!("warning: {w}"));
                }
                if let Some(w) = rep.warnings.first() {
                    self.problem(Problem::new(
                        "Some settings couldn't be reloaded. The old ones are still in use.",
                        w,
                    ));
                }
                let n = rep.changes.len();
                // Never a success toast beside an error for the same action (UX-30).
                if rep.warnings.is_empty() {
                    self.toast(match n {
                        0 => "Everything is up to date".to_string(),
                        1 => "Reloaded: 1 thing changed".to_string(),
                        n => format!("Reloaded: {n} things changed"),
                    });
                }
                if rep.restart {
                    self.log(format!(
                        "restarting the assistant: {} changed",
                        rep.reasons.join(", ")
                    ));
                    self.toast("Restarting the assistant with the new settings. The next reply may be a little slower.");
                    self.restart_chat();
                }
                self.setup.dirty = true;
            }
            Err(e) => self.problem(Problem::new("Reloading didn't work.", e)),
        }
    }

    /// Run a change to the workspace; on success refresh, on failure show the plain message.
    fn change(
        &mut self,
        ok: &str,
        f: impl FnOnce(&Workspace) -> anyhow::Result<()>,
        problem: &str,
    ) -> bool {
        let Some(ws) = self.ws().cloned() else {
            return false;
        };
        match f(&ws) {
            Ok(()) => {
                self.toast(ok.to_string());
                self.setup.dirty = true;
                self.setup.saved_at = Some(std::time::Instant::now());
                true
            }
            Err(e) => {
                self.problem(Problem::new(problem, format!("{e:#}")));
                false
            }
        }
    }

    /// Settings: a section nav on the left and the section's cards on the right.
    pub(crate) fn settings_view(&mut self, ui: &mut Ui, class: Width) {
        if self.setup.dirty || self.setup.data.is_none() {
            self.refresh_setup();
        }
        let t = *theme::current(ui.ctx());
        let phone = class == Width::Phone;
        let sections = Section::all(self.show_models);
        if !Section::all(self.show_models).contains(&self.setup.section) {
            self.setup.section = Section::Options;
        }
        let mut close = false;
        // Page header, 40 high.
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(16, 0))
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 40.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        // One caption-sized title row: no big heading over the page (HS-01).
                        ui.label(
                            RichText::new(format!("Settings · {}", self.setup.section.name()))
                                .text_style(theme::title()),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if button_compact(ui, "Close", true).clicked() {
                                close = true;
                            }
                            if self
                                .setup
                                .saved_at
                                .is_some_and(|s| s.elapsed() < std::time::Duration::from_secs(4))
                            {
                                ui.label(
                                    RichText::new("Settings saved")
                                        .text_style(theme::label())
                                        .color(t.ok.fg),
                                );
                                ui.ctx()
                                    .request_repaint_after(std::time::Duration::from_secs(4));
                            }
                        });
                    },
                );
            });
        hairline(ui);
        if close {
            self.close_main(crate::app::Main::Settings);
            return;
        }
        let Some(d) = self.setup.data.as_ref() else {
            return;
        };
        // Copy what the forms need so the forms can borrow `self` mutably.
        let memory = d.memory.clone();
        let mcp_list = d.mcp.clone();
        let agent_list: Vec<(String, String)> = d
            .agents
            .iter()
            .map(|a| (a.name.clone(), a.description.clone()))
            .collect();
        let skill_list: Vec<(String, String)> = d
            .skills
            .iter()
            .map(|s| (s.name.clone(), s.description.clone()))
            .collect();
        let workflows = d.workflows.clone();
        let exts = d.exts.clone();
        let default_model = d.default_model.clone();
        // The search box filters categories and rows live (UX-08).
        let q = self.setup.query.trim().to_lowercase();
        let has = |s: &str| s.to_lowercase().contains(&q);
        let (memory, mcp_list, agent_list, skill_list, workflows, exts) = if q.is_empty() {
            (memory, mcp_list, agent_list, skill_list, workflows, exts)
        } else {
            let all = |s: Section| has(s.name()) || has(s.about());
            let keep2 = |v: Vec<(String, String)>, s: Section| -> Vec<(String, String)> {
                if all(s) {
                    v
                } else {
                    v.into_iter().filter(|(a, b)| has(a) || has(b)).collect()
                }
            };
            (
                if all(Section::Memory) {
                    memory
                } else {
                    memory.into_iter().filter(|m| has(m)).collect()
                },
                keep2(mcp_list, Section::Mcp),
                keep2(agent_list, Section::Subagents),
                keep2(skill_list, Section::Skills),
                if all(Section::Workflows) {
                    workflows
                } else {
                    workflows.into_iter().filter(|w| has(w)).collect()
                },
                if all(Section::Extensions) {
                    exts
                } else {
                    exts.into_iter().filter(|(n, _)| has(n)).collect()
                },
            )
        };
        let sections: Vec<Section> = sections
            .into_iter()
            .filter(|s| {
                q.is_empty()
                    || has(s.name())
                    || has(s.about())
                    || match s {
                        Section::Memory => !memory.is_empty(),
                        Section::Mcp => !mcp_list.is_empty(),
                        Section::Subagents => !agent_list.is_empty(),
                        Section::Skills => !skill_list.is_empty(),
                        Section::Extensions => !exts.is_empty(),
                        Section::Workflows => !workflows.is_empty(),
                        Section::Models => {
                            has("model") || has("haiku") || has("sonnet") || has("opus")
                        }
                        Section::Options => [
                            "theme",
                            "dark",
                            "light",
                            "text size",
                            "zoom",
                            "motion",
                            "advanced",
                        ]
                        .iter()
                        .any(|k| k.contains(q.as_str())),
                    }
            })
            .collect();
        if !sections.is_empty() && !sections.contains(&self.setup.section) {
            self.setup.section = sections[0];
        }
        if phone {
            ui.add_space(6.0);
            let r = text_field(ui, &mut self.setup.query, "Search settings");
            accessible_name(ui.ctx(), &r, "Search settings");
            egui::ScrollArea::horizontal().show(ui, |ui| {
                ui.horizontal(|ui| {
                    for s in &sections {
                        let on = self.setup.section == *s;
                        if ui.add(egui::Button::new(s.name()).selected(on)).clicked() {
                            self.setup.section = *s;
                        }
                    }
                });
            });
        } else {
            egui::Panel::left("settings_nav")
                .exact_size(theme::SETTINGS_NAV)
                .frame(
                    egui::Frame::new()
                        .fill(t.surface_paper)
                        .inner_margin(egui::Margin::symmetric(8, 8)),
                )
                .show(ui, |ui| {
                    let r = text_field(ui, &mut self.setup.query, "Search settings");
                    accessible_name(ui.ctx(), &r, "Search settings");
                    ui.add_space(4.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    if sections.is_empty() {
                        help(ui, "No setting matches.");
                    }
                    for s in &sections {
                        let on = self.setup.section == *s;
                        if nav_row(ui, *s, on, &t).clicked() {
                            self.setup.section = *s;
                        }
                    }
                });
        }
        let cur = self.setup.section;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        ui.set_max_width(720.0);
                        ui.spacing_mut().item_spacing.y = 8.0;
                        self.banner_ui(ui);
                        ui.add(
                            egui::Label::new(
                                RichText::new(cur.about())
                                    .text_style(theme::dense())
                                    .color(t.text_secondary),
                            )
                            .wrap(),
                        );
                        ui.add_space(4.0);
                        match cur {
                            Section::Memory => self.memory_section(ui, &memory),
                            Section::Mcp => self.mcp_section(ui, &mcp_list),
                            Section::Subagents => self.agents_section(ui, &agent_list),
                            Section::Skills => self.skills_section(ui, &skill_list),
                            Section::Extensions => self.extensions_section(ui, &exts, &t),
                            Section::Workflows => self.workflows_section(ui, &workflows),
                            Section::Models => self.models_section(ui, &default_model),
                            Section::Options => self.appearance_section(ui),
                        }
                    });
            });
    }

    fn memory_section(&mut self, ui: &mut Ui, memory: &[String]) {
        section(ui, "What Claude remembers", |ui| {
            if memory.is_empty() {
                help(ui, "Nothing is remembered yet.");
            }
            for (i, line) in memory.iter().enumerate() {
                if list_row(
                    ui,
                    line.trim_start_matches("- "),
                    "",
                    "Forget",
                    &format!("Forget memory {}", i + 1),
                ) {
                    self.change(
                        "Forgotten",
                        |ws| memory::forget(ws, i + 1).map(|_| ()),
                        "That memory couldn't be removed.",
                    );
                }
            }
        });
        section(ui, "Add a memory", |ui| {
            field(
                ui,
                "New memory",
                &mut self.setup.memory_new,
                "For example: we use tabs, not spaces",
            );
            if button_compact(
                ui,
                "Remember this",
                !self.setup.memory_new.trim().is_empty(),
            )
            .clicked()
            {
                let fact = std::mem::take(&mut self.setup.memory_new);
                self.change(
                    "Remembered",
                    |ws| memory::add(ws, &fact),
                    "That couldn't be saved as a memory. A memory is one line of text.",
                );
            }
        });
    }

    fn mcp_section(&mut self, ui: &mut Ui, list: &[(String, String)]) {
        section(ui, "Connected servers", |ui| {
            if list.is_empty() {
                help(ui, "No servers yet.");
            }
            for (name, summary) in list {
                if list_row(
                    ui,
                    name,
                    &fmt::clip(summary, 60),
                    "Remove",
                    &format!("Remove MCP server {name}"),
                ) {
                    let n = name.clone();
                    self.change(
                        "Removed",
                        |ws| mcp::remove(ws, &n),
                        "That server couldn't be removed.",
                    );
                }
            }
        });
        section(ui, "Add a server", |ui| {
            field(ui, "MCP server name", &mut self.setup.mcp_name, "files");
            field(
                ui,
                "MCP server command",
                &mut self.setup.mcp_cmd,
                "A command to run, or a web address starting with https://",
            );
            let ok =
                !self.setup.mcp_name.trim().is_empty() && !self.setup.mcp_cmd.trim().is_empty();
            if button_compact(ui, "Add MCP server", ok).clicked() {
                let (name, cmd) = (
                    self.setup.mcp_name.trim().to_string(),
                    self.setup.mcp_cmd.trim().to_string(),
                );
                let added = self.change(
                    "Added",
                    |ws| {
                        harness_core::workspace::check_name(&name)?;
                        if cmd.starts_with("http://") || cmd.starts_with("https://") {
                            mcp::add_http(ws, &name, &cmd)
                        } else {
                            let mut parts = cmd.split_whitespace().map(String::from);
                            let program = parts.next().ok_or_else(|| anyhow::anyhow!("empty command"))?;
                            let args: Vec<String> = parts.collect();
                            mcp::add_stdio(ws, &name, &program, &args, &[])
                        }
                    },
                    "That server couldn't be added. Use letters, numbers, - and _ in the name, and pick one that isn't taken.",
                );
                if added {
                    self.setup.mcp_name.clear();
                    self.setup.mcp_cmd.clear();
                }
            }
        });
    }

    fn agents_section(&mut self, ui: &mut Ui, list: &[(String, String)]) {
        section(ui, "Your subagents", |ui| {
            if list.is_empty() {
                help(ui, "No subagents yet.");
            }
            for (name, desc) in list {
                if list_row(
                    ui,
                    name,
                    &fmt::clip(desc, 60),
                    "Remove",
                    &format!("Remove subagent {name}"),
                ) {
                    let n = name.clone();
                    self.change(
                        "Removed",
                        |ws| edit::remove_agent(ws, &n),
                        "That subagent couldn't be removed.",
                    );
                }
            }
        });
        section(ui, "Add a subagent", |ui| {
            field(ui, "Subagent name", &mut self.setup.agent_name, "reviewer");
            field(
                ui,
                "What it is for",
                &mut self.setup.agent_desc,
                "Reviews changes for mistakes",
            );
            if self.show_models {
                label_text(ui, "Model");
                let current = if self.setup.agent_model.is_empty() {
                    "Same as the default".to_string()
                } else {
                    self.setup.agent_model.clone()
                };
                egui::ComboBox::from_id_salt("agent_model")
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.setup.agent_model,
                            String::new(),
                            "Same as the default",
                        );
                        for f in &self.setup.families {
                            ui.selectable_value(
                                &mut self.setup.agent_model,
                                f.family.clone(),
                                format!("{} (latest: {})", f.family, f.latest_name),
                            );
                        }
                    });
            }
            let ok = !self.setup.agent_name.trim().is_empty()
                && !self.setup.agent_desc.trim().is_empty();
            if button_compact(ui, "Add subagent", ok).clicked() {
                let (n, d, m) = (
                    self.setup.agent_name.trim().to_string(),
                    self.setup.agent_desc.trim().to_string(),
                    self.setup.agent_model.clone(),
                );
                let added = self.change("Added", |ws| agents::new_agent(ws, &n, &d, (!m.is_empty()).then_some(m.as_str()), &[]).map(|_| ()), "That subagent couldn't be added. Use letters, numbers, - and _ in the name, and pick one that isn't taken.");
                if added {
                    self.setup.agent_name.clear();
                    self.setup.agent_desc.clear();
                }
            }
        });
    }

    fn skills_section(&mut self, ui: &mut Ui, list: &[(String, String)]) {
        section(ui, "Your skills", |ui| {
            if list.is_empty() {
                help(ui, "No skills yet.");
            }
            for (name, desc) in list {
                if list_row(
                    ui,
                    name,
                    &fmt::clip(desc, 60),
                    "Remove",
                    &format!("Remove skill {name}"),
                ) {
                    let n = name.clone();
                    self.change(
                        "Removed",
                        |ws| edit::remove_skill(ws, &n),
                        "That skill couldn't be removed.",
                    );
                }
            }
        });
        section(ui, "Add a skill", |ui| {
            field(
                ui,
                "Skill name",
                &mut self.setup.skill_name,
                "release-checklist",
            );
            field(
                ui,
                "When to use it",
                &mut self.setup.skill_desc,
                "Use when preparing a release",
            );
            let ok = !self.setup.skill_name.trim().is_empty()
                && !self.setup.skill_desc.trim().is_empty();
            if button_compact(ui, "Add skill", ok).clicked() {
                let (n, d) = (
                    self.setup.skill_name.trim().to_string(),
                    self.setup.skill_desc.trim().to_string(),
                );
                if self.change("Added", |ws| skills::new_skill(ws, &n, &d).map(|_| ()), "That skill couldn't be added. Use letters, numbers, - and _ in the name, and pick one that isn't taken.") {
                    self.setup.skill_name.clear();
                    self.setup.skill_desc.clear();
                }
            }
        });
    }

    fn extensions_section(&mut self, ui: &mut Ui, exts: &[(String, bool)], t: &Tokens) {
        section(ui, "Your extensions", |ui| {
            if !exts.is_empty() {
                crate::app::theme_frame(&t.running).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new("Extensions are code that runs with your rights on this computer. Only trust ones you wrote or have read.").text_style(theme::dense()).color(t.running.fg)).wrap());
                });
            } else {
                help(ui, "No extensions yet.");
            }
            for (file, trusted) in exts {
                let mut remove = false;
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 34.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(RichText::new(file).text_style(theme::label()));
                        if *trusted {
                            chip(ui, "Trusted", &t.ok);
                        } else {
                            chip(ui, "Not trusted yet", &t.running);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            remove = named(
                                quiet_button(ui, "Remove"),
                                &format!("Remove extension {file}"),
                            )
                            .clicked();
                        });
                    },
                );
                hairline(ui);
                if remove {
                    let n = file.trim_end_matches(".js").to_string();
                    self.change(
                        "Removed",
                        |ws| edit::remove_extension(ws, &n),
                        "That extension couldn't be removed.",
                    );
                }
            }
            if exts.iter().any(|(_, t)| !t) {
                if button_compact(ui, "Trust extensions", true)
                    .on_hover_text("Marks every extension file as it is now as trusted")
                    .clicked()
                {
                    self.change(
                        "Extensions are now trusted. Reload to use them.",
                        |ws| trust::trust_extensions(ws).map(|_| ()),
                        "The extensions couldn't be trusted.",
                    );
                }
            } else if !exts.is_empty() {
                ui.label(
                    RichText::new("Extensions are trusted")
                        .text_style(theme::label())
                        .color(t.ok.fg),
                );
            }
        });
        section(ui, "Add an extension", |ui| {
            field(
                ui,
                "Extension name",
                &mut self.setup.ext_name,
                "my-extension",
            );
            if button_compact(ui, "Add extension", !self.setup.ext_name.trim().is_empty()).clicked()
            {
                let n = self.setup.ext_name.trim().to_string();
                if self.change("Added a starter extension. Read it, then trust it.", |ws| ext::new_extension(ws, &n).map(|_| ()), "That extension couldn't be added. Use letters, numbers, - and _ in the name, and pick one that isn't taken.") {
                    self.setup.ext_name.clear();
                }
            }
        });
    }

    fn workflows_section(&mut self, ui: &mut Ui, list: &[String]) {
        section(ui, "Your workflows", |ui| {
            for name in list {
                if list_row(ui, name, "", "Remove", &format!("Remove workflow {name}")) {
                    let n = name.clone();
                    self.change(
                        "Removed",
                        |ws| edit::remove_workflow(ws, &n),
                        "That workflow couldn't be removed.",
                    );
                }
            }
        });
        section(ui, "Add a workflow", |ui| {
            if self.setup.wf_from.is_empty() {
                self.setup.wf_from = list.first().cloned().unwrap_or_default();
            }
            field(ui, "New workflow name", &mut self.setup.wf_name, "my-flow");
            label_text(ui, "Start from a copy of");
            egui::ComboBox::from_id_salt("wf_from")
                .selected_text(self.setup.wf_from.clone())
                .show_ui(ui, |ui| {
                    for n in list {
                        ui.selectable_value(&mut self.setup.wf_from, n.clone(), n);
                    }
                });
            let ok = !self.setup.wf_name.trim().is_empty() && !list.is_empty();
            if button_compact(ui, "Add workflow", ok).clicked() {
                let (to, from) = (
                    self.setup.wf_name.trim().to_string(),
                    self.setup.wf_from.clone(),
                );
                if self.change("Added. Open the file in .harness/workflows to edit the steps.", |ws| edit::copy_workflow(ws, &from, &to).map(|_| ()), "That workflow couldn't be added. Use letters, numbers, - and _ in the name, and pick one that isn't taken.") {
                    self.setup.wf_name.clear();
                }
            }
        });
    }

    fn models_section(&mut self, ui: &mut Ui, default_model: &str) {
        let t = *theme::current(ui.ctx());
        section(ui, "Models", |ui| {
            ui.label(
                RichText::new(format!("Default model: {default_model}")).text_style(theme::dense()),
            );
            if let Some(e) = &self.setup.models_error {
                error_text(ui, e);
            }
            let rows = self.setup.families.clone();
            if rows.is_empty() && self.setup.models_loaded {
                help(ui, "No model list is available right now.");
            }
            let roles: Vec<(String, String)> = self
                .setup
                .data
                .as_ref()
                .map(|d| {
                    d.agents
                        .iter()
                        .filter_map(|a| Some((a.name.clone(), a.model.clone()?)))
                        .collect()
                })
                .unwrap_or_default();
            for (role, setting) in roles {
                let pinned = rows.iter().any(|r| r.latest_id == setting)
                    || setting.chars().any(|c| c.is_ascii_digit());
                let detail = if pinned {
                    format!("pinned: {setting}")
                } else {
                    format!("{setting} (latest)")
                };
                let label = if pinned {
                    format!("Use newest for {role}")
                } else {
                    format!("Pin {role}")
                };
                if list_row(ui, &format!("Role {role}"), &detail, &label, &label) {
                    self.role_model_change(role.clone(), !pinned);
                }
            }
            for r in rows {
                let detail = format!("newest: {}", r.latest_name);
                if r.pinned {
                    let l = format!("Use newest {}", r.family);
                    if list_row(ui, &r.family, &detail, &l, &l) {
                        self.models_change(
                            format!("{} follows the newest model again", r.family),
                            r.family.clone(),
                            false,
                        );
                    }
                } else if r.follows_latest {
                    let l = format!("Pin {}", r.family);
                    if list_row(ui, &r.family, &detail, &l, &l) {
                        self.models_change(
                            format!("{} is pinned to {}", r.family, r.latest_id),
                            r.family.clone(),
                            true,
                        );
                    }
                } else {
                    list_row(ui, &r.family, &detail, "", "");
                }
            }
        });
        let _ = t;
    }

    fn role_model_change(&mut self, role: String, pin: bool) {
        let Some(ws) = self.ws().cloned() else { return };
        self.background("change a role's model", move || {
            let run = || -> anyhow::Result<()> {
                let config = Config::load(&ws)?;
                let models = Models::new(&config);
                let provider = harness_core::backend::provider_of(&config, &config.backend)
                    .ok_or_else(|| anyhow::anyhow!("no model provider"))?;
                if pin {
                    let family = agents::list(&ws)?
                        .into_iter()
                        .find(|a| a.name == role)
                        .and_then(|a| a.model)
                        .unwrap_or_default();
                    models::pin(&ws, &models, provider, &family, Some(&role)).map(|_| ())
                } else {
                    models::unpin(&ws, &models, provider, None, Some(&role)).map(|_| ())
                }
            };
            run().map(|()| "Updated".to_string()).map_err(|e| {
                Problem::new("That model setting couldn't be changed.", format!("{e:#}"))
            })
        });
        self.setup.dirty = true;
    }

    fn models_change(&mut self, ok: String, family: String, pin: bool) {
        let Some(ws) = self.ws().cloned() else { return };
        self.background("change a model setting", move || {
            let run = || -> anyhow::Result<()> {
                let config = Config::load(&ws)?;
                let models = Models::new(&config);
                let provider = harness_core::backend::provider_of(&config, &config.backend)
                    .ok_or_else(|| anyhow::anyhow!("no model provider"))?;
                if pin {
                    models::pin(&ws, &models, provider, &family, None).map(|_| ())
                } else {
                    models::unpin(&ws, &models, provider, Some(&family), None).map(|_| ())
                }
            };
            run().map(|()| ok).map_err(|e| {
                Problem::new("That model setting couldn't be changed.", format!("{e:#}"))
            })
        });
        self.setup.dirty = true;
    }

    fn appearance_section(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        section(ui, "Look", |ui| {
            label_text(ui, "Theme");
            let pref = self.theme_preference();
            let opts: Vec<(String, String)> = [
                ("Light", "Light theme"),
                ("Dark", "Dark theme"),
                ("Match my computer", "System theme"),
            ]
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
            let values = [
                egui::ThemePreference::Light,
                egui::ThemePreference::Dark,
                egui::ThemePreference::System,
            ];
            let sel = values.iter().position(|v| *v == pref).unwrap_or(2);
            if let Some(i) = segmented(ui, &opts, sel) {
                self.set_look(&ctx, |l| l.preference = values[i]);
            }
            ui.add_space(4.0);
            label_text(ui, "Text size");
            let z = self.settings.zoom;
            let cur = if (z - 1.0).abs() < 0.05 {
                1
            } else if z < 1.0 {
                0
            } else {
                2
            };
            let opts: Vec<(String, String)> = [
                ("Smaller", "Make everything smaller"),
                (&*format!("{:.0}%", z * 100.0), "Text size now"),
                ("Larger", "Make everything larger"),
            ]
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
            if let Some(i) = segmented(ui, &opts, cur) {
                let nz = match i {
                    0 => (z - 0.1).max(0.7),
                    2 => (z + 0.1).min(2.0),
                    _ => 1.0,
                };
                if (nz - z).abs() > f32::EPSILON {
                    self.settings.zoom = nz;
                    ctx.set_zoom_factor(nz);
                    self.settings.save(&self.cfg.config_dir);
                }
            }
            ui.add_space(4.0);
            let mut reduce = self.reduced_motion();
            if ui.checkbox(&mut reduce, "Reduce motion").changed() {
                self.set_look(&ctx, |l| l.reduced_motion = reduce);
            }
        });
        section(ui, "What is shown", |ui| {
            let mut on = self.show_models;
            if ui
                .checkbox(&mut on, "Show model choices (advanced)")
                .on_hover_text("Harness picks models for you. Turn this on to see and change them.")
                .changed()
            {
                self.toggle_show_models(on);
                self.setup.dirty = true;
            }
            help(
                ui,
                "Off by default: Harness picks the model for each step, and the app says Auto.",
            );
        });
    }
}

fn nav_row(ui: &mut Ui, s: Section, on: bool, t: &Tokens) -> egui::Response {
    let (rect, r) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 37.0), egui::Sense::click());
    if on {
        ui.painter().rect_filled(rect, 4, t.action_selected);
    } else if r.hovered() {
        ui.painter().rect_filled(rect, 4, t.action_hover);
    }
    crate::icons::paint(
        ui,
        s.icon(),
        egui::Rect::from_center_size(
            egui::pos2(rect.min.x + 20.0, rect.center().y),
            egui::Vec2::splat(16.0),
        ),
        if on { t.text_primary } else { t.text_secondary },
    );
    ui.painter().text(
        egui::pos2(rect.min.x + 36.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        s.name(),
        egui::FontId::new(
            13.0,
            if on {
                crate::fonts::semibold()
            } else {
                egui::FontFamily::Proportional
            },
        ),
        t.text_primary,
    );
    let name = format!("{} section", s.name());
    r.widget_info(move || {
        egui::WidgetInfo::selected(egui::WidgetType::Button, true, on, name.clone())
    });
    r
}
