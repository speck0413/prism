//! Setup: friendly forms to add and remove MCP servers, subagents, skills, extensions,
//! workflows and memory, choose latest or pinned models, reload everything, and the look.

use crate::app::{App, Msg, Problem};
use crate::fmt;
use crate::theme::{self, Width};
use crate::widgets::*;
use egui::{RichText, Ui};
use harness_core::agents::{self, Agent};
use harness_core::config::Config;
use harness_core::models::{self, Models};
use harness_core::reload::{Item, Reloadable};
use harness_core::skills::{self, Skill};
use harness_core::workspace::Workspace;
use harness_core::{ext, manage, mcp, memory, trust};
use std::sync::{Arc, Mutex};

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
        workflows: manage::workflow_names(ws),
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
                self.toast(match n {
                    0 => "Everything is up to date".to_string(),
                    1 => "Reloaded: 1 thing changed".to_string(),
                    n => format!("Reloaded: {n} things changed"),
                });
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
                true
            }
            Err(e) => {
                self.problem(Problem::new(problem, format!("{e:#}")));
                false
            }
        }
    }

    pub(crate) fn setup_view(&mut self, ui: &mut Ui, class: Width) {
        if self.setup.dirty || self.setup.data.is_none() {
            self.refresh_setup();
        }
        let t = *theme::current(ui.ctx());
        ui.horizontal_wrapped(|ui| {
            heading(ui, "Set up your workspace");
        });
        ui.horizontal_wrapped(|ui| {
            if primary_button(ui, "Reload everything").clicked() {
                self.reload_everything();
            }
            help(
                ui,
                "Re-reads every setting from disk. Use it after you change files by hand.",
            );
        });
        ui.add_space(theme::S2);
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
        let _ = class;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(theme::READING_WIDTH);
                self.memory_section(ui, &memory);
                ui.add_space(theme::S3);
                self.mcp_section(ui, &mcp_list);
                ui.add_space(theme::S3);
                self.agents_section(ui, &agent_list);
                ui.add_space(theme::S3);
                self.skills_section(ui, &skill_list);
                ui.add_space(theme::S3);
                self.extensions_section(ui, &exts, &t);
                ui.add_space(theme::S3);
                self.workflows_section(ui, &workflows);
                ui.add_space(theme::S3);
                if self.show_models {
                    self.models_section(ui, &default_model);
                    ui.add_space(theme::S3);
                }
                self.appearance_section(ui);
            });
    }

    fn memory_section(&mut self, ui: &mut Ui, memory: &[String]) {
        section(ui, "Memory", |ui| {
            help(ui, "Facts Claude should always know about this project. Nothing is remembered unless you add it here.");
            for (i, line) in memory.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(line.trim_start_matches("- ")).wrap());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if named(ui.button("Forget"), &format!("Forget memory {}", i + 1)).clicked()
                        {
                            self.change(
                                "Forgotten",
                                |ws| memory::forget(ws, i + 1).map(|_| ()),
                                "That memory couldn't be removed.",
                            );
                        }
                    });
                });
            }
            field(
                ui,
                "New memory",
                &mut self.setup.memory_new,
                "For example: we use tabs, not spaces",
            );
            if ui
                .add_enabled(
                    !self.setup.memory_new.trim().is_empty(),
                    egui::Button::new("Remember this"),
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
        section(ui, "MCP servers", |ui| {
            help(ui, "Extra tools Claude can use, such as files or databases. Each one is a program or a web address.");
            for (name, summary) in list {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(name).strong());
                    ui.label(RichText::new(fmt::clip(summary, 60)).text_style(theme::dense()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if named(ui.button("Remove"), &format!("Remove MCP server {name}"))
                            .clicked()
                        {
                            let n = name.clone();
                            self.change(
                                "Removed",
                                |ws| mcp::remove(ws, &n),
                                "That server couldn't be removed.",
                            );
                        }
                    });
                });
            }
            field(ui, "MCP server name", &mut self.setup.mcp_name, "files");
            field(
                ui,
                "MCP server command",
                &mut self.setup.mcp_cmd,
                "A command to run, or a web address starting with https://",
            );
            let ok =
                !self.setup.mcp_name.trim().is_empty() && !self.setup.mcp_cmd.trim().is_empty();
            if ui
                .add_enabled(ok, egui::Button::new("Add MCP server"))
                .clicked()
            {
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
        section(ui, "Subagents", |ui| {
            help(ui, "Helpers with their own instructions and model, for jobs like reviewing or exploring.");
            for (name, desc) in list {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(name).strong());
                    ui.label(RichText::new(fmt::clip(desc, 60)).text_style(theme::dense()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if named(ui.button("Remove"), &format!("Remove subagent {name}")).clicked()
                        {
                            let n = name.clone();
                            self.change(
                                "Removed",
                                |ws| manage::remove_agent(ws, &n),
                                "That subagent couldn't be removed.",
                            );
                        }
                    });
                });
            }
            field(ui, "Subagent name", &mut self.setup.agent_name, "reviewer");
            field(
                ui,
                "What it is for",
                &mut self.setup.agent_desc,
                "Reviews changes for mistakes",
            );
            if self.show_models {
                ui.label(RichText::new("Model").text_style(theme::label()));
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
            if ui
                .add_enabled(ok, egui::Button::new("Add subagent"))
                .clicked()
            {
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
        section(ui, "Skills", |ui| {
            help(
                ui,
                "Written know-how Claude loads only when a task needs it.",
            );
            for (name, desc) in list {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(name).strong());
                    ui.label(RichText::new(fmt::clip(desc, 60)).text_style(theme::dense()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if named(ui.button("Remove"), &format!("Remove skill {name}")).clicked() {
                            let n = name.clone();
                            self.change(
                                "Removed",
                                |ws| manage::remove_skill(ws, &n),
                                "That skill couldn't be removed.",
                            );
                        }
                    });
                });
            }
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
            if ui.add_enabled(ok, egui::Button::new("Add skill")).clicked() {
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

    fn extensions_section(&mut self, ui: &mut Ui, exts: &[(String, bool)], t: &theme::Tokens) {
        section(ui, "Extensions", |ui| {
            help(ui, "Small programs that add commands or steps to Harness.");
            if !exts.is_empty() {
                crate::app::theme_frame(&t.needs_you).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new("Extensions are code that runs with your rights on this computer. Only trust ones you wrote or have read.").color(t.needs_you.fg)).wrap());
                });
            }
            for (file, trusted) in exts {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(file).strong());
                    if *trusted {
                        chip(ui, "Trusted", &t.ok);
                    } else {
                        chip(ui, "Not trusted yet", &t.needs_you);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if named(ui.button("Remove"), &format!("Remove extension {file}")).clicked()
                        {
                            let n = file.trim_end_matches(".js").to_string();
                            self.change(
                                "Removed",
                                |ws| manage::remove_extension(ws, &n),
                                "That extension couldn't be removed.",
                            );
                        }
                    });
                });
            }
            if exts.iter().any(|(_, t)| !t) {
                if ui
                    .button("Trust extensions")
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
                ui.label(RichText::new("Extensions are trusted").color(t.ok.fg));
            }
            field(
                ui,
                "Extension name",
                &mut self.setup.ext_name,
                "my-extension",
            );
            if ui
                .add_enabled(
                    !self.setup.ext_name.trim().is_empty(),
                    egui::Button::new("Add extension"),
                )
                .clicked()
            {
                let n = self.setup.ext_name.trim().to_string();
                if self.change("Added a starter extension. Read it, then trust it.", |ws| ext::new_extension(ws, &n).map(|_| ()), "That extension couldn't be added. Use letters, numbers, - and _ in the name, and pick one that isn't taken.") {
                    self.setup.ext_name.clear();
                }
            }
        });
    }

    fn workflows_section(&mut self, ui: &mut Ui, list: &[String]) {
        section(ui, "Workflows", |ui| {
            help(ui, "The steps a task goes through, for example write tests, then the code, then a review by you.");
            for name in list {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(name).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if named(ui.button("Remove"), &format!("Remove workflow {name}")).clicked()
                        {
                            let n = name.clone();
                            self.change(
                                "Removed",
                                |ws| manage::remove_workflow(ws, &n),
                                "That workflow couldn't be removed.",
                            );
                        }
                    });
                });
            }
            if self.setup.wf_from.is_empty() {
                self.setup.wf_from = list.first().cloned().unwrap_or_default();
            }
            field(ui, "New workflow name", &mut self.setup.wf_name, "my-flow");
            ui.label(RichText::new("Start from a copy of").text_style(theme::label()));
            egui::ComboBox::from_id_salt("wf_from")
                .selected_text(self.setup.wf_from.clone())
                .show_ui(ui, |ui| {
                    for n in list {
                        ui.selectable_value(&mut self.setup.wf_from, n.clone(), n);
                    }
                });
            let ok = !self.setup.wf_name.trim().is_empty() && !list.is_empty();
            if ui
                .add_enabled(ok, egui::Button::new("Add workflow"))
                .clicked()
            {
                let (to, from) = (
                    self.setup.wf_name.trim().to_string(),
                    self.setup.wf_from.clone(),
                );
                if self.change("Added. Open the file in .harness/workflows to edit the steps.", |ws| manage::copy_workflow(ws, &from, &to).map(|_| ()), "That workflow couldn't be added. Use letters, numbers, - and _ in the name, and pick one that isn't taken.") {
                    self.setup.wf_name.clear();
                }
            }
        });
    }

    fn models_section(&mut self, ui: &mut Ui, default_model: &str) {
        section(ui, "Models", |ui| {
            ui.label(format!("Default model: {default_model}"));
            help(ui, "A family name such as \"haiku\" always follows the newest model of that family. Pinning fixes it to one exact model, so nothing changes under you.");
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
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Role {role}")).strong());
                    ui.label(
                        RichText::new(if pinned {
                            format!("pinned: {setting}")
                        } else {
                            format!("{setting} (latest)")
                        })
                        .text_style(theme::dense()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = if pinned {
                            format!("Use newest for {role}")
                        } else {
                            format!("Pin {role}")
                        };
                        if ui.button(label).clicked() {
                            self.role_model_change(role.clone(), !pinned);
                        }
                    });
                });
            }
            for r in rows {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&r.family).strong());
                    ui.label(
                        RichText::new(format!("newest: {}", r.latest_name))
                            .text_style(theme::dense()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if r.pinned {
                            if ui.button(format!("Use newest {}", r.family)).clicked() {
                                self.models_change(
                                    format!("{} follows the newest model again", r.family),
                                    r.family.clone(),
                                    false,
                                );
                            }
                        } else if r.follows_latest
                            && ui.button(format!("Pin {}", r.family)).clicked()
                        {
                            self.models_change(
                                format!("{} is pinned to {}", r.family, r.latest_id),
                                r.family.clone(),
                                true,
                            );
                        }
                    });
                });
            }
        });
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
        section(ui, "Settings", |ui| {
            let mut on = self.show_models;
            if ui
                .checkbox(&mut on, "Show model choices (advanced)")
                .on_hover_text("Harness picks models for you. Turn this on to see and change them.")
                .changed()
            {
                self.toggle_show_models(on);
                self.setup.dirty = true;
            }
            let pref = self.theme_preference();
            let ctx = ui.ctx().clone();
            ui.horizontal(|ui| {
                for (label, name, value) in [
                    ("Light", "Light theme", egui::ThemePreference::Light),
                    ("Dark", "Dark theme", egui::ThemePreference::Dark),
                    (
                        "Match my computer",
                        "System theme",
                        egui::ThemePreference::System,
                    ),
                ] {
                    let r = ui.add(egui::Button::new(label).selected(pref == value));
                    if named(r, name).clicked() {
                        self.set_look(&ctx, |l| l.preference = value);
                    }
                }
            });
            let mut reduce = self.reduced_motion();
            if ui.checkbox(&mut reduce, "Reduce motion").changed() {
                self.set_look(&ctx, |l| l.reduced_motion = reduce);
            }
            ui.horizontal(|ui| {
                ui.label("Size");
                let mut z = self.settings.zoom;
                if named(ui.button("Smaller"), "Make everything smaller").clicked() {
                    z = (z - 0.1).max(0.7);
                }
                ui.label(format!("{:.0}%", z * 100.0));
                if named(ui.button("Larger"), "Make everything larger").clicked() {
                    z = (z + 0.1).min(2.0);
                }
                if (z - self.settings.zoom).abs() > f32::EPSILON {
                    self.settings.zoom = z;
                    ctx.set_zoom_factor(z);
                    self.settings.save(&self.cfg.config_dir);
                }
            });
        });
    }
}
