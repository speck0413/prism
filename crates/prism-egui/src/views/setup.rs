//! Settings: friendly forms to add and remove MCP servers, subagents, skills, extensions,
//! workflows and memory, choose latest or pinned models, reload everything, and the look.

use crate::app::{App, Msg, Problem};
use crate::fmt;
use crate::icons::Icon;
use crate::theme::{self, Tokens};
use crate::widgets::*;
use egui::{RichText, Ui};
use prism_core::api;
use prism_core::checkup::INSTALL_GUIDE;
use prism_core::settings::{ExtRow, ModelRow, ReloadReport, Settings};

/// The sections of Settings, in the nav.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Section {
    /// "Check setup": what works, what does not, one action each.
    Checkup,
    #[default]
    Memory,
    Mcp,
    Subagents,
    Skills,
    Extensions,
    /// Chat, run and interviewer models and their effort; always shown.
    ModelsEffort,
    /// The newest-or-pinned versions of the families; only with model choices on.
    Models,
    /// Folders outside the project the agent may change (the sandbox's grants).
    Folders,
    /// This computer's web app and remote control (needs no project).
    Remote,
    /// The models that read attached documents on this computer (needs no project).
    DocModels,
    Options,
}

impl Section {
    pub fn all(show_models: bool) -> Vec<Section> {
        let mut v = vec![
            Section::Checkup,
            Section::Memory,
            Section::Mcp,
            Section::Subagents,
            Section::Skills,
            Section::Extensions,
            Section::ModelsEffort,
        ];
        if show_models {
            v.push(Section::Models);
        }
        v.push(Section::Folders);
        v.push(Section::Remote);
        v.push(Section::DocModels);
        v.push(Section::Options);
        v
    }
    pub fn name(self) -> &'static str {
        match self {
            Section::Checkup => "Check setup",
            Section::Memory => "Rules we keep",
            Section::Mcp => "MCP servers",
            Section::Subagents => "Subagents",
            Section::Skills => "Skills",
            Section::Extensions => "Extensions",
            Section::ModelsEffort => "Models & effort",
            Section::Models => "Model versions",
            Section::Folders => "Folders",
            Section::Remote => "Remote access",
            Section::DocModels => "Document models",
            Section::Options => "Options",
        }
    }
    pub fn icon(self) -> Icon {
        match self {
            Section::Checkup => Icon::CheckCircle,
            Section::Memory => Icon::File,
            Section::Mcp => Icon::Dns,
            Section::Subagents => Icon::Robot,
            Section::Skills => Icon::Lightbulb,
            Section::Extensions => Icon::Extension,
            Section::ModelsEffort => Icon::Speed,
            Section::Models => Icon::Memory,
            Section::Folders => Icon::FolderOpen,
            Section::Remote => Icon::Cloud,
            Section::DocModels => Icon::File,
            Section::Options => Icon::Settings,
        }
    }
    pub(crate) fn about(self) -> &'static str {
        match self {
            Section::Checkup => "What works on this computer and in this folder, and the one thing to do about each problem.",
            Section::Memory => "Short rules Claude gets with every chat and run in this project. Nothing is added unless you say so.",
            Section::Mcp => "MCP servers give Claude extra tools, such as files or databases. Each one is a program or a web address.",
            Section::Subagents => "Subagents are helpers with their own instructions, for jobs like reviewing or exploring.",
            Section::Skills => "Written know-how Claude loads only when a task needs it.",
            Section::Extensions => "Extensions are small programs that add commands to Prism.",
            Section::ModelsEffort => "Which model answers the chat, does runs and builds, and asks the questions in Plan it with me, and how hard each thinks.",
            Section::Models => "A family name such as \"haiku\" always follows the newest model of that family. Pinning fixes it to one exact model.",
            Section::Folders => "The sandbox lets the agent change files only in this project. Here you can let it change another folder too, for one turn, this session, or always for this project.",
            Section::Remote => "This computer's own settings: whether it serves the web app for your phone and remote control, and how they are reached.",
            Section::DocModels => "The models that read scanned pages, page layout and tables in attached documents, on this computer. Prism downloads them only when you press Download.",
            Section::Options => "How Prism looks and what it shows.",
        }
    }
}

/// A table row inside a card: a name, a short detail and one quiet action at the end.
fn list_row(ui: &mut Ui, name: &str, detail: &str, action: &str, action_name: &str) -> bool {
    let t = *theme::current(ui.ctx());
    let mut clicked = false;
    // Rows touch: 31 px and a hairline (S-07: they were 51 px apart).
    ui.add_space(-ui.spacing().item_spacing.y);
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 31.0),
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
    ui.add_space(-ui.spacing().item_spacing.y);
    hairline(ui);
    clicked
}

/// The sandbox self-test running on its own thread (the first one labels the user folder,
/// which takes a while).
pub(crate) type SelfTest = std::sync::Arc<std::sync::Mutex<Option<Vec<prism_core::checkup::Line>>>>;

#[derive(Default)]
pub struct SetupState {
    pub(super) lists: super::models::Lists,
    pub(crate) dirty: bool,
    pub(crate) section: Section,
    /// The Settings search box (UX-08).
    pub(crate) query: String,
    /// The sections the search leaves, for the side panel.
    pub(crate) shown: Vec<Section>,
    /// The check command typed on Check setup.
    pub(crate) check_new: String,
    /// Give the restart hint only after an explicit recheck.
    pub(crate) rechecked: bool,
    /// "Turn the sandbox off?" is asked.
    pub(crate) confirm_sandbox_off: bool,
    /// "Try the sandbox": `None` inside while it runs, then its lines.
    pub(crate) selftest: Option<SelfTest>,
    /// Folders: the scope picked for the next folder (0 this turn, 1 this session, 2 this
    /// project), and a broad folder waiting for its second confirmation.
    folder_scope: usize,
    folder_confirm: Option<std::path::PathBuf>,
    /// Folders: the sign-in folder typed for each of your own models (by name), not yet saved.
    profile_draft: std::collections::BTreeMap<String, String>,
    /// What the workspace (here or on the host) said last, through the one trait.
    pub(crate) data: Option<Settings>,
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
    /// Document models: the role whose custom model is being typed, and the text.
    pub(crate) docm_edit: Option<prism_core::docmodels::Role>,
    pub(crate) docm_draft: String,
}

impl App {
    pub(crate) fn recheck_install(&mut self) {
        self.setup.rechecked = true;
        self.check_auth();
        self.refresh_setup();
    }

    pub(crate) fn refresh_setup(&mut self) {
        let Some(api) = self.api() else { return };
        self.setup.dirty = false;
        match api.settings() {
            Ok(st) => {
                // A program that was present but failed to start can still
                // appear in the list. Only a new installation resolves that
                // refusal automatically.
                if self.chat.missing.is_some_and(|key| {
                    st.harnesses.iter().any(|h| h == key) && !self.has_harness(key)
                }) {
                    self.chat.missing = None;
                }
                self.show_models = st.show_models;
                self.setup.data = Some(st);
            }
            Err(e) if api::is_link_down(&e) => self.setup.dirty = true,
            Err(e) => self.log(format!("settings: {e:#}")),
        }
    }

    /// Take what a later reload compares against, in the background.
    pub(crate) fn preload_reloadable(&mut self) {
        if self.setup.preloading {
            return;
        }
        let Some(api) = self.api() else { return };
        self.setup.preloading = true;
        std::thread::spawn(move || api.prepare_reload());
    }

    pub(crate) fn reload_everything(&mut self) {
        let Some(api) = self.api() else { return };
        self.log("reloading everything: config, prompts, skills, agents, mcp, extensions, memory, design, models");
        let bus = self.bus.clone();
        std::thread::spawn(move || {
            bus.send(Msg::Reloaded(api.reload(&[]).map_err(|e| format!("{e:#}"))));
        });
        self.setup.dirty = true;
    }

    pub(crate) fn on_reloaded(&mut self, r: Result<ReloadReport, String>) {
        match r {
            Ok(rep) => {
                for (item, summary) in &rep.changes {
                    self.log(format!("reloaded {item}: {summary}"));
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
                    // A chat on a host restarts there, at its next message.
                    if !self.is_remote() && self.chat.is_ready() {
                        self.local_line("/reload");
                    }
                }
                self.setup.dirty = true;
            }
            Err(e) => self.problem(Problem::new("Your settings couldn't be reloaded. The old ones are still in use. Close and reopen the project to try again.", e)),
        }
    }

    /// Run a change to the workspace (here or on the host); on success refresh, on failure show
    /// the plain message.
    pub(crate) fn change(
        &mut self,
        ok: &str,
        f: impl FnOnce(&dyn api::Workspace) -> anyhow::Result<String>,
        problem: &str,
    ) -> bool {
        let Some(api) = self.api() else {
            return false;
        };
        // What Settings writes is the app's own write, not a change made outside (R5).
        for item in [
            "config",
            "models",
            "agents",
            "mcp",
            "skills",
            "extensions",
            "memory",
        ] {
            self.writing(item);
        }
        match f(&*api) {
            Ok(_) => {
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

    /// Check setup: the lines of `prism_core::checkup`, problems first, one button each.
    fn checkup_section(&mut self, ui: &mut Ui, t: &Tokens) {
        use prism_core::checkup::{Fix, Level};
        let Some(ws) = self.ws().cloned() else {
            help(ui, "Check setup looks at a folder on this computer.");
            return;
        };
        let installed = !matches!(self.auth, Some(crate::auth::Status::NotInstalled))
            && self.chat.missing != Some("claude");
        let mut lines = prism_core::checkup::run(
            &ws,
            installed,
            self.signed_in().filter(|_| self.claude_active()),
        );
        lines.sort_by_key(|l| match l.level {
            Level::Problem => 0,
            Level::Warn => 1,
            Level::Ok => 2,
        });
        let mut fix: Option<Fix> = None;
        section(ui, "Check setup", |ui| {
            let mut needs_install = false;
            for l in &mut lines {
                if let Some((Fix::Install(tool), _)) = l.fix.as_ref() {
                    needs_install = true;
                    if self.has_harness(tool.key) {
                        l.text = tool.unavailable();
                    }
                }
                if let Some(f) = check_row(ui, t, l) {
                    fix = Some(f);
                }
                if l.fix.as_ref().is_some_and(|f| f.0 == Fix::SandboxSelfTest) {
                    if let Some(st) = &self.setup.selftest {
                        let got = st.lock().map(|g| g.clone()).unwrap_or_default();
                        match got {
                            None => {
                                ui.horizontal(|ui| {
                                    ui.add_space(28.0);
                                    chip_icon(ui, Some(Icon::Running), "Running", &t.running);
                                    ui.label(
                                        RichText::new(
                                            "Trying the sandbox (the first time takes up to a minute)",
                                        )
                                        .color(t.text_primary),
                                    );
                                });
                                ui.ctx()
                                    .request_repaint_after(std::time::Duration::from_millis(250));
                            }
                            Some(rows) => {
                                for r in rows {
                                    let (c, word, icon) = match r.level {
                                        Level::Ok => (t.ok, "OK", Icon::CheckCircle),
                                        _ => (t.error, "Failed", Icon::Error),
                                    };
                                    ui.horizontal(|ui| {
                                        ui.add_space(28.0);
                                        chip_icon(ui, Some(icon), word, &c);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&r.text).color(t.text_primary),
                                            )
                                            .wrap(),
                                        );
                                    });
                                }
                            }
                        }
                    }
                }
                if l.fix.as_ref().is_some_and(|f| f.0 == Fix::SetCheck) {
                    ui.horizontal(|ui| {
                        ui.add_space(28.0);
                        let r = text_field(ui, &mut self.setup.check_new, "For example: npm test");
                        accessible_name(ui.ctx(), &r, "Check command");
                        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if enter && !self.setup.check_new.trim().is_empty() {
                            fix = Some(Fix::SetCheck);
                        }
                    });
                }
            }
            if needs_install {
                if button_compact(ui, &INSTALL_GUIDE.again, !self.auth_inflight).clicked() {
                    self.recheck_install();
                }
                if self.setup.rechecked && !self.auth_inflight {
                    help(ui, &INSTALL_GUIDE.restart);
                }
            }
        });
        match fix {
            Some(Fix::Install(tool)) => (self.cfg.open_url)(tool.url),
            Some(Fix::SignIn) => self.sign_in_open = true,
            Some(Fix::SetUpFolder) => self.set_up_folder(),
            Some(Fix::TurnSandboxOn) => {
                self.change(
                    "Commands now run in a sandbox",
                    |api| api.settings_set("sandbox", &true.into()),
                    "The sandbox setting couldn't be saved.",
                );
            }
            Some(Fix::SandboxSelfTest) => {
                let st: SelfTest = Default::default();
                self.setup.selftest = Some(st.clone());
                let ws = ws.clone();
                std::thread::spawn(move || {
                    let lines = prism_core::checkup::self_test_lines(&ws);
                    if let Ok(mut g) = st.lock() {
                        *g = Some(lines);
                    }
                });
            }
            Some(Fix::SetCheck) => {
                let cmd = self.setup.check_new.trim().to_string();
                if cmd.is_empty() {
                    self.toast("Type the command that checks your project, then Set a check.");
                } else if self.change(
                    "Check saved",
                    |api| api.settings_set("check", &cmd.clone().into()),
                    "That check couldn't be saved.",
                ) {
                    self.setup.check_new.clear();
                }
            }
            None => {}
        }
    }

    /// "Turn the sandbox off?": one sentence, a red Turn off, and Keep it on.
    fn sandbox_off_dialog(&mut self, ctx: &egui::Context) {
        if !self.setup.confirm_sandbox_off {
            return;
        }
        let mut answer: Option<bool> = None;
        let out = dialog(
            ctx,
            "sandbox_off_dialog",
            420.0,
            "Turn the sandbox off?",
            |ui| {
                help(
                    ui,
                    "Commands could then change files outside this project and reach any site.",
                );
            },
            |ui| {
                if danger_button(ui, "Turn off").clicked() {
                    answer = Some(true);
                }
                if dialog_default(button(ui, "Keep it on")).clicked() {
                    answer = Some(false);
                }
            },
        );
        if out.closed && answer.is_none() {
            answer = Some(false);
        }
        if let Some(off) = answer {
            self.setup.confirm_sandbox_off = false;
            if off {
                self.change(
                    "Sandbox turned off",
                    |api| api.settings_set("sandbox", &false.into()),
                    "The sandbox setting couldn't be saved.",
                );
            }
        }
    }

    /// The side panel while Settings shows (S-03): the search box and the sections, in the
    /// place of the chat list.
    pub(crate) fn settings_nav(&mut self, ui: &mut Ui, t: &Tokens) {
        let r = text_field(ui, &mut self.setup.query, "Search settings");
        accessible_name(ui.ctx(), &r, "Search settings");
        ui.add_space(4.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        if self.setup.shown.is_empty() {
            help(ui, "No setting matches.");
        }
        for s in self.setup.shown.clone() {
            if nav_row(ui, s, self.setup.section == s, t).clicked() {
                self.setup.section = s;
            }
        }
    }

    /// Settings: the section's cards. The sections are in the side panel (`settings_nav`).
    pub(crate) fn settings_view(&mut self, ui: &mut Ui) {
        if self.setup.dirty || self.setup.data.is_none() {
            self.refresh_setup();
        }
        let ctx = ui.ctx().clone();
        self.sandbox_off_dialog(&ctx);
        let t = *theme::current(ui.ctx());
        let sections = Section::all(self.show_models);
        self.setup.shown.clone_from(&sections);
        if !Section::all(self.show_models).contains(&self.setup.section) {
            self.setup.section = Section::Options;
        }
        let Some(d) = self.setup.data.as_ref() else {
            if self.setup.section == Section::Remote {
                self.remote_page(ui);
            }
            if self.setup.section == Section::DocModels {
                self.doc_models_section(ui);
            }
            return;
        };
        // Copy what the forms need so the forms can borrow `self` mutably.
        let memory = d.memory.clone();
        let mcp_list: Vec<(String, String)> = d
            .mcp
            .iter()
            .map(|m| (m.name.clone(), m.detail.clone()))
            .collect();
        let agent_list: Vec<(String, String)> = d
            .agents
            .iter()
            .map(|a| (a.name.clone(), a.description.clone()))
            .collect();
        let skill_list: Vec<(String, String)> = d
            .skills
            .iter()
            .map(|s| (s.name.clone(), s.detail.clone()))
            .collect();
        let exts = d.extensions.clone();
        let default_model = self.model_display(&d.model);
        // The search box filters categories and rows live (UX-08).
        let q = self.setup.query.trim().to_lowercase();
        let has = |s: &str| s.to_lowercase().contains(&q);
        let (memory, mcp_list, agent_list, skill_list, exts) = if q.is_empty() {
            (memory, mcp_list, agent_list, skill_list, exts)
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
                if all(Section::Extensions) {
                    exts
                } else {
                    exts.into_iter().filter(|e| has(&e.file)).collect()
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
                        Section::Checkup => has("check") || has("setup") || has("doctor"),
                        Section::Memory => !memory.is_empty(),
                        Section::Mcp => !mcp_list.is_empty(),
                        Section::Subagents => !agent_list.is_empty(),
                        Section::Skills => !skill_list.is_empty(),
                        Section::Extensions => !exts.is_empty(),
                        Section::ModelsEffort => {
                            has("harness")
                                || has("model")
                                || has("effort")
                                || has("escalate")
                                || has("plan")
                        }
                        Section::Models => {
                            has("model") || has("haiku") || has("sonnet") || has("opus")
                        }
                        Section::Folders => has("folder") || has("sandbox") || has("grant"),
                        Section::Remote => [
                            "remote",
                            "web",
                            "tailscale",
                            "pairing",
                            "phone",
                            "browser",
                            "code",
                            "port",
                            "address",
                        ]
                        .iter()
                        .any(|k| k.contains(q.as_str())),
                        Section::DocModels => [
                            "document", "ocr", "scan", "layout", "table", "model", "download",
                            "hugging",
                        ]
                        .iter()
                        .any(|k| k.contains(q.as_str()) || q.contains(k)),
                        Section::Options => [
                            "theme",
                            "dark",
                            "light",
                            "text size",
                            "zoom",
                            "motion",
                            "advanced",
                            "safety",
                            "sandbox",
                            "commands",
                        ]
                        .iter()
                        .any(|k| k.contains(q.as_str())),
                    }
            })
            .collect();
        if !sections.is_empty() && !sections.contains(&self.setup.section) {
            self.setup.section = sections[0];
        }
        self.setup.shown = sections;
        let cur = self.setup.section;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 8.0;
                        self.banner_ui(ui);
                        if cur != Section::ModelsEffort || !self.no_harness() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(cur.about())
                                        .text_style(theme::dense())
                                        .color(t.text_secondary),
                                )
                                .wrap(),
                            );
                            ui.add_space(4.0);
                        }
                        match cur {
                            Section::Checkup => self.checkup_section(ui, &t),
                            Section::Memory => self.memory_section(ui, &memory),
                            Section::Mcp => self.mcp_section(ui, &mcp_list),
                            Section::Subagents => self.agents_section(ui, &agent_list),
                            Section::Skills => self.skills_section(ui, &skill_list),
                            Section::Extensions => self.extensions_section(ui, &exts, &t),
                            Section::ModelsEffort => self.models_effort_section(ui),
                            Section::Models => self.models_section(ui, &default_model),
                            Section::Folders => self.folders_section(ui),
                            Section::Remote => self.remote_section(ui),
                            Section::DocModels => self.doc_models_section(ui),
                            Section::Options => self.appearance_section(ui),
                        }
                    });
            });
    }

    fn folders_section(&mut self, ui: &mut Ui) {
        use prism_core::sandbox::grants::{self, Refusal, Scope};
        let Some(ws) = self.ws().cloned() else {
            help(ui, "Folders work for a project on this computer.");
            return;
        };
        let scopes = [Scope::Turn, Scope::Session, Scope::Workspace];
        let list = grants::list(&ws);
        let mut remove: Option<std::path::PathBuf> = None;
        section(ui, "Folders the agent may change", |ui| {
            if list.is_empty() {
                help(ui, "None. The agent can change files only in this project.");
            }
            long_list(ui, "folders", list.len(), |ui, i| {
                let g = &list[i];
                let shown = g.path.display().to_string();
                if list_row(
                    ui,
                    &shown,
                    &format!("for {}", g.scope.words()),
                    "Remove",
                    &format!("Remove folder {shown}"),
                ) {
                    remove = Some(g.path.clone());
                }
            });
            if !list.is_empty() {
                help(
                    ui,
                    "A removed folder is closed again from the agent's next step.",
                );
            }
        });
        if let Some(p) = remove {
            match grants::remove(&ws, &p) {
                Ok(()) => self.toast("Folder removed"),
                Err(_) => self.toast("That folder couldn't be removed."),
            }
        }
        let mut add: Option<(std::path::PathBuf, bool)> = None;
        section(ui, "Add a folder", |ui| {
            let opts: Vec<(String, String)> =
                ["This turn", "This session", "Always for this project"]
                    .iter()
                    .map(|w| (w.to_string(), format!("Allow for {}", w.to_lowercase())))
                    .collect();
            if let Some(i) = segmented(ui, &opts, self.setup.folder_scope) {
                self.setup.folder_scope = i;
            }
            if primary_compact(ui, "Choose a folder…", true).clicked() {
                if let Some(p) = crate::os::pick_folder() {
                    add = Some((p, false));
                }
            }
        });
        if let Some(p) = self.setup.folder_confirm.clone() {
            let mut answer: Option<bool> = None;
            let out = dialog(
                ui.ctx(),
                "folder_broad_dialog",
                420.0,
                "Let the agent change this whole folder?",
                |ui| {
                    let why = match grants::check(&p, false) {
                        Err(Refusal::Broad(why)) => why,
                        _ => String::new(),
                    };
                    help(
                        ui,
                        &format!("{why} Granting it lets the agent change almost anything."),
                    );
                },
                |ui| {
                    if danger_button(ui, "Allow anyway").clicked() {
                        answer = Some(true);
                    }
                    if dialog_default(button(ui, "Cancel")).clicked() {
                        answer = Some(false);
                    }
                },
            );
            if out.closed && answer.is_none() {
                answer = Some(false);
            }
            if let Some(yes) = answer {
                self.setup.folder_confirm = None;
                if yes {
                    add = Some((p, true));
                }
            }
        }
        self.profiles_section(ui);
        if let Some((p, confirmed)) = add {
            let scope = scopes[self.setup.folder_scope.min(2)];
            match grants::add(&ws, &p, scope, confirmed) {
                Ok(_) => self.toast(format!(
                    "The agent may change that folder for {}",
                    scope.words()
                )),
                Err(Refusal::Broad(_)) => self.setup.folder_confirm = Some(p),
                Err(Refusal::Other(e)) => {
                    self.log(format!("adding a folder: {e}"));
                    self.toast("That folder couldn't be added.");
                }
                Err(Refusal::Missing(_)) => {
                    self.toast("That folder isn't there any more. Pick another one.")
                }
            }
        }
    }

    /// Where each of your own models keeps its sign-in and settings (`[models.<name>] profile`).
    /// The sandbox lets the assistant change files there, wherever it is.
    fn profiles_section(&mut self, ui: &mut Ui) {
        let entries: Vec<(String, String)> = self
            .setup
            .data
            .as_ref()
            .and_then(|d| d.config["models"].as_object())
            .map(|m| {
                m.iter()
                    .filter(|(_, v)| v.is_object())
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            v["profile"].as_str().unwrap_or_default().to_string(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        if entries.is_empty() {
            return;
        }
        let mut save: Option<(String, String)> = None;
        section(ui, "Where each assistant keeps its sign-in", |ui| {
            help(
                ui,
                "Leave a line empty to use the assistant's usual folder. The agent may change files in the folder you give here, and nowhere else outside this project.",
            );
            for (name, saved) in &entries {
                let draft = self
                    .setup
                    .profile_draft
                    .entry(name.clone())
                    .or_insert_with(|| saved.clone());
                ui.label(RichText::new(name).text_style(theme::dense()));
                ui.horizontal(|ui| {
                    // Leave room for Choose and Save even on a full-width page.
                    ui.scope(|ui| {
                        ui.set_max_width((ui.available_width() - 160.0).max(80.0));
                        let r = text_field(ui, draft, "The assistant's usual folder");
                        accessible_name(ui.ctx(), &r, &format!("Sign-in folder for {name}"));
                    });
                    if button_compact(ui, "Choose…", true).clicked() {
                        if let Some(p) = crate::os::pick_folder() {
                            *draft = p.display().to_string();
                        }
                    }
                    let changed = draft.trim() != saved.trim();
                    let b = button_compact(ui, "Save", changed);
                    accessible_name(ui.ctx(), &b, &format!("Save sign-in folder for {name}"));
                    if b.clicked() {
                        save = Some((name.clone(), draft.trim().to_string()));
                    }
                });
            }
        });
        if let Some((name, folder)) = save {
            let key = format!("profile.{name}");
            let ok = if folder.is_empty() {
                format!("{name} uses its usual folder")
            } else {
                format!("{name} keeps its sign-in in that folder")
            };
            if self.change(
                &ok,
                |api| api.settings_set(&key, &folder.clone().into()),
                "That folder couldn't be saved.",
            ) {
                self.setup.profile_draft.remove(&name);
            }
        }
    }

    fn memory_section(&mut self, ui: &mut Ui, memory: &[String]) {
        section(ui, "Rules", |ui| {
            if memory.is_empty() {
                help(ui, "No rules yet.");
            }
            long_list(ui, "rules", memory.len(), |ui, i| {
                let line = &memory[i];
                if list_row(
                    ui,
                    line.trim_start_matches("- "),
                    "",
                    "Forget",
                    &format!("Delete rule {}", i + 1),
                ) {
                    self.writing_memory();
                    self.change(
                        "Forgotten",
                        |api| api.settings_remove("memory", &(i + 1).to_string()),
                        "That rule couldn't be deleted.",
                    );
                }
            });
        });
        section(ui, "Add a rule", |ui| {
            field(
                ui,
                "New rule",
                &mut self.setup.memory_new,
                "For example: we use tabs, not spaces",
            );
            if primary_compact(
                ui,
                "Keep this rule",
                !self.setup.memory_new.trim().is_empty(),
            )
            .clicked()
            {
                let fact = std::mem::take(&mut self.setup.memory_new);
                self.writing_memory();
                self.change(
                    "Kept as a rule",
                    |api| api.settings_add("memory", &fact),
                    "That couldn't be kept as a rule. A rule is one line, and all of them must fit in the size that is sent.",
                );
            }
        });
    }

    fn mcp_section(&mut self, ui: &mut Ui, list: &[(String, String)]) {
        section(ui, "MCP servers", |ui| {
            if list.is_empty() {
                help(ui, "No MCP servers yet.");
            }
            long_list(ui, "mcp", list.len(), |ui, i| {
                let (name, summary) = &list[i];
                if list_row(
                    ui,
                    name,
                    &fmt::clip(summary, 60),
                    "Remove",
                    &format!("Remove tool {name}"),
                ) {
                    let n = name.clone();
                    self.change(
                        &format!("Tool {n} removed"),
                        |api| api.settings_remove("mcp", &n),
                        "That tool couldn't be removed.",
                    );
                }
            });
        });
        section(ui, "Add an MCP server", |ui| {
            field(ui, "Name", &mut self.setup.mcp_name, "files");
            field(
                ui,
                "Command or web address",
                &mut self.setup.mcp_cmd,
                "A command to run, or a web address starting with https://",
            );
            let ok =
                !self.setup.mcp_name.trim().is_empty() && !self.setup.mcp_cmd.trim().is_empty();
            if primary_compact(ui, "Add tool", ok).clicked() {
                let (name, cmd) = (
                    self.setup.mcp_name.trim().to_string(),
                    self.setup.mcp_cmd.trim().to_string(),
                );
                let added = self.change(
                    &format!("Tool {name} added"),
                    |api| api.settings_add("mcp", &format!("{name} {cmd}")),
                    "That tool couldn't be added. Use letters, numbers, - and _ in the name, and pick one that isn't taken.",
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
            if list.is_empty() {
                help(ui, "No subagents yet.");
            }
            long_list(ui, "agents", list.len(), |ui, i| {
                let (name, desc) = &list[i];
                // S-01: the helpers Prism itself needs carry a tag and no Remove.
                let builtin = prism_core::init::is_builtin_agent(name);
                let detail = if builtin {
                    format!("Built in · {}", fmt::clip(desc, 52))
                } else {
                    fmt::clip(desc, 60)
                };
                if list_row(
                    ui,
                    name,
                    &detail,
                    if builtin { "" } else { "Remove" },
                    &format!("Remove subagent {name}"),
                ) {
                    let n = name.clone();
                    self.change(
                        &format!("Subagent {n} removed"),
                        |api| api.settings_remove("agents", &n),
                        "That subagent couldn't be removed.",
                    );
                }
            });
        });
        section(ui, "Add a subagent", |ui| {
            field(ui, "Name", &mut self.setup.agent_name, "reviewer");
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
                    self.model_display(&self.setup.agent_model)
                };
                egui::ComboBox::from_id_salt("agent_model")
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.setup.agent_model,
                            String::new(),
                            "Same as the default",
                        );
                        for f in self
                            .setup
                            .data
                            .as_ref()
                            .map(|d| d.models.as_slice())
                            .unwrap_or_default()
                        {
                            ui.selectable_value(
                                &mut self.setup.agent_model,
                                f.family.clone(),
                                format!("{} (latest: {})", f.family, f.name),
                            );
                        }
                    });
            }
            let ok = !self.setup.agent_name.trim().is_empty()
                && !self.setup.agent_desc.trim().is_empty();
            if primary_compact(ui, "Add subagent", ok).clicked() {
                let (n, d, m) = (
                    self.setup.agent_name.trim().to_string(),
                    self.setup.agent_desc.trim().to_string(),
                    self.setup.agent_model.clone(),
                );
                let added = self.change(&format!("Subagent {n} added"), |api| api.settings_add("agents", &format!("{n} | {d} | {m}")), "That subagent couldn't be added. Use letters, numbers, - and _ in the name, and pick one that isn't taken.");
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
            long_list(ui, "skills", list.len(), |ui, i| {
                let (name, desc) = &list[i];
                if list_row(
                    ui,
                    name,
                    &fmt::clip(desc, 60),
                    "Remove",
                    &format!("Remove skill {name}"),
                ) {
                    let n = name.clone();
                    self.change(
                        &format!("Skill {n} removed"),
                        |api| api.settings_remove("skills", &n),
                        "That skill couldn't be removed.",
                    );
                }
            });
        });
        section(ui, "Add a skill", |ui| {
            field(ui, "Name", &mut self.setup.skill_name, "release-checklist");
            field(
                ui,
                "When to use it",
                &mut self.setup.skill_desc,
                "Use when preparing a release",
            );
            let ok = !self.setup.skill_name.trim().is_empty()
                && !self.setup.skill_desc.trim().is_empty();
            if primary_compact(ui, "Add skill", ok).clicked() {
                let (n, d) = (
                    self.setup.skill_name.trim().to_string(),
                    self.setup.skill_desc.trim().to_string(),
                );
                if self.change(&format!("Skill {n} added"), |api| api.settings_add("skills", &format!("{n} | {d}")), "That skill couldn't be added. Use letters, numbers, - and _ in the name, and pick one that isn't taken.") {
                    self.setup.skill_name.clear();
                    self.setup.skill_desc.clear();
                }
            }
        });
    }

    fn extensions_section(&mut self, ui: &mut Ui, exts: &[ExtRow], t: &Tokens) {
        section(ui, "Extensions", |ui| {
            if !exts.is_empty() {
                let where_ = self
                    .api()
                    .and_then(|a| a.host())
                    .unwrap_or_else(|| "this computer".to_string());
                // S-08: a caution, not a status: neutral with a warning sign (yellow is "running").
                crate::app::theme_frame(&t.waiting).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        crate::icons::icon_colored(ui, Icon::Warning, 16.0, t.text_secondary);
                        ui.add(egui::Label::new(RichText::new(format!("Extensions are code that runs with your rights on {where_}. Only trust ones you wrote or have read.")).text_style(theme::dense()).color(t.text_primary)).wrap());
                    });
                });
            } else {
                help(ui, "No extensions yet.");
            }
            for e in exts {
                let (file, trusted) = (&e.file, e.state == "trusted");
                let mut remove = false;
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 34.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        // What is trusted is this exact code: its fingerprint is sent back with
                        // the trust click, and shown on hover (S-04: not a code in the row).
                        ui.label(
                            RichText::new(file.trim_end_matches(".js")).text_style(theme::label()),
                        )
                        .on_hover_text(format!(
                            "{file} · fingerprint of the code (sha-256): {}",
                            e.hash
                        ));
                        if trusted {
                            chip_icon(ui, Some(Icon::CheckCircle), "Trusted", &t.ok);
                        } else if e.state == "failed" {
                            chip_icon(ui, Some(Icon::Error), "Failed to load", &t.error);
                        } else {
                            chip_icon(ui, Some(Icon::Lock), "Not trusted yet", &t.waiting);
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
                        &format!("Extension {n} removed"),
                        |api| api.settings_remove("extensions", &n),
                        "That extension couldn't be removed.",
                    );
                }
            }
            if exts.iter().any(|e| e.state != "trusted") {
                if primary_compact(ui, "Trust extensions", true)
                    .on_hover_text("Trusts the extension code listed here, exactly as it is now")
                    .clicked()
                {
                    let seen: std::collections::BTreeMap<String, String> = exts
                        .iter()
                        .map(|e| (e.file.clone(), e.hash.clone()))
                        .collect();
                    self.change(
                        "Extensions are now trusted. Reload to use them.",
                        |api| api.settings_trust(Some(&seen)),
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
        section(ui, "New extension", |ui| {
            field(ui, "Name", &mut self.setup.ext_name, "my-extension");
            if primary_compact(
                ui,
                "Create extension",
                !self.setup.ext_name.trim().is_empty(),
            )
            .clicked()
            {
                let n = self.setup.ext_name.trim().to_string();
                if self.change(&format!("Starter extension {n} created. Read it, then trust it."), |api| api.settings_add("extensions", &n), "That extension couldn't be created. Use letters, numbers, - and _ in the name, and pick one that isn't taken.") {
                    self.setup.ext_name.clear();
                }
            }
        });
    }

    fn models_section(&mut self, ui: &mut Ui, default_model: &str) {
        section(ui, "Models", |ui| {
            ui.label(
                RichText::new(format!("Default model: {default_model}")).text_style(theme::dense()),
            );
            let (rows, error): (Vec<ModelRow>, Option<String>) = self
                .setup
                .data
                .as_ref()
                .map(|d| (d.models.clone(), d.models_error.clone()))
                .unwrap_or_default();
            if let Some(e) = &error {
                error_text(ui, "The list of models couldn't be read.");
                self.log(format!("models: {e}"));
            }
            if rows.is_empty() && error.is_none() {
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
                let pinned = rows.iter().any(|r| r.id == setting)
                    || setting.chars().any(|c| c.is_ascii_digit());
                let setting = self.model_display(&setting);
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
                    self.models_change("Updated".to_string(), format!("role:{role}"), !pinned);
                }
            }
            for r in rows {
                let detail = format!("newest: {}", r.name);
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
                            format!("{} is pinned to {}", r.family, r.name),
                            r.family.clone(),
                            true,
                        );
                    }
                } else {
                    list_row(ui, &r.family, &detail, "", "");
                }
            }
        });
    }

    fn models_change(&mut self, ok: String, target: String, pin: bool) {
        self.change(
            &ok,
            |api| api.settings_pin(&target, pin),
            "That model setting couldn't be changed.",
        );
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
            // "- 100% +": two actions and the value between them (S-06).
            let mut step = 0.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if crate::icons::icon_button(ui, Icon::Minus, "Make everything smaller").clicked() {
                    step = -0.1;
                }
                let (rect, r) =
                    ui.allocate_exact_size(egui::vec2(44.0, 28.0), egui::Sense::hover());
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    format!("{:.0}%", z * 100.0),
                    theme::dense().resolve(ui.style()),
                    ui.visuals().text_color(),
                );
                r.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Label,
                        true,
                        format!("Text size {:.0}%", z * 100.0),
                    )
                });
                if crate::icons::icon_button(ui, Icon::Add, "Make everything larger").clicked() {
                    step = 0.1;
                }
                if (z - 1.0).abs() > 0.05 && quiet_button(ui, "Back to 100%").clicked() {
                    step = 1.0 - z;
                }
            });
            if step != 0.0 {
                self.set_zoom(step);
            }
            ui.add_space(4.0);
            let mut reduce = self.reduced_motion();
            if ui.checkbox(&mut reduce, "Reduce motion").changed() {
                self.set_look(&ctx, |l| l.reduced_motion = reduce);
            }
        });
        section(ui, "What is shown", |ui| {
            let mut on = self.show_models;
            if ui.checkbox(&mut on, "Show model details").changed() {
                self.toggle_show_models(on);
                self.setup.dirty = true;
            }
            help(
                ui,
                &prism_core::templates::message(None, "model_details_help", &[]),
            );
        });
        let used: Vec<String> = self
            .setup
            .data
            .as_ref()
            .map(|d| d.used_harnesses.clone())
            .unwrap_or_default();
        section(ui, "Harnesses I use", |ui| {
            help(
                ui,
                "Claude is always on. Tick another harness and Prism also checks that it is installed and signed in. Left unticked, Prism never checks it.",
            );
            for key in prism_core::harnessauth::OTHERS {
                let mut on = used.iter().any(|u| u == key);
                let name = prism_core::discovery::label(key);
                if ui.checkbox(&mut on, name).changed() {
                    let mut next: Vec<String> =
                        used.iter().filter(|u| *u != key).cloned().collect();
                    if on {
                        next.push(key.to_string());
                    }
                    self.change(
                        "Saved",
                        move |api| api.settings_set("harnesses_used", &next.into()),
                        "The list of harnesses you use couldn't be saved.",
                    );
                }
            }
        });
        let safety = self
            .setup
            .data
            .as_ref()
            .map(|d| d.safety.clone())
            .unwrap_or_default();
        section(ui, "Safety", |ui| {
            let mut on = safety.sandbox;
            if ui
                .checkbox(&mut on, "Sandbox commands (recommended)")
                .on_hover_text("Commands can only change files in this project and reach only the sites it needs.")
                .changed()
            {
                if on {
                    self.change(
                        "Commands now run in a sandbox",
                        |api| api.settings_set("sandbox", &true.into()),
                        "The sandbox setting couldn't be saved.",
                    );
                } else {
                    // S-02: a safety switch asks first.
                    self.setup.confirm_sandbox_off = true;
                }
            }
            help(
                ui,
                safety.note.as_deref().unwrap_or(
                    "Commands can only change files in this project. Turn it off only if a command needs more.",
                ),
            );
        });
        let (model, initial) = self
            .setup
            .data
            .as_ref()
            .map(|d| {
                (
                    d.model.clone(),
                    prism_core::settings::auto_setting(&d.config),
                )
            })
            .unwrap_or_else(|| (String::new(), "haiku".into()));
        if self.show_models {
            section(ui, "Model", |ui| {
                let auto = model == "auto";
                let opts = vec![
                    ("Auto".to_string(), "Model: Auto".to_string()),
                    ("One model".to_string(), "Model: one model".to_string()),
                ];
                if let Some(i) = segmented(ui, &opts, usize::from(!auto)) {
                    let next = if i == 0 {
                        "auto".to_string()
                    } else {
                        initial.clone()
                    };
                    if next != model {
                        self.change(
                            "Model saved",
                            |api| api.settings_set("model", &next.clone().into()),
                            "The model couldn't be saved.",
                        );
                    }
                }
                help(
                    ui,
                    if auto {
                        "Auto: Prism picks the model for each step."
                    } else {
                        "One model answers every message."
                    },
                );
            });
        }
    }
}

fn nav_row(ui: &mut Ui, s: Section, on: bool, t: &Tokens) -> egui::Response {
    let (rect, r) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::click());
    if on {
        selected_row(ui, rect, t);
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

/// One line of Check setup: its state, its words (wrapped, leaving the room its button needs) and
/// its button. The button the person clicked, if any.
pub(crate) fn check_row(
    ui: &mut Ui,
    t: &Tokens,
    l: &prism_core::checkup::Line,
) -> Option<prism_core::checkup::Fix> {
    use prism_core::checkup::Level;
    let (c, word, icon) = match l.level {
        Level::Problem => (t.error, "Needs you", Icon::Error),
        // A note is not "running": neutral, with its icon and word (S-08).
        Level::Warn => (t.waiting, "Note", Icon::Info),
        Level::Ok => (t.ok, "OK", Icon::CheckCircle),
    };
    let mut fix = None;
    // Keep the action in reach even when the status, 160 px of text and
    // the button cannot fit side by side.
    let room = if l.fix.is_some() { 190.0 } else { 0.0 };
    let stacked = ui.available_width() < 100.0 + 160.0 + room;
    let row = |ui: &mut Ui| {
        chip_icon(ui, Some(icon), word, &c);
        ui.scope(|ui| {
            if !stacked {
                ui.set_max_width(ui.available_width() - room);
            }
            ui.add(egui::Label::new(RichText::new(&l.text).color(t.text_primary)).wrap());
        });
        if let Some((f, label)) = &l.fix {
            if button_compact(ui, label, true).clicked() {
                fix = Some(*f);
            }
        }
    };
    if stacked {
        ui.vertical(row);
    } else {
        ui.horizontal(row);
    }
    fix
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;
    use prism_core::checkup::{Fix, Level, Line};

    /// What the Windows sandbox line and its list of readable folders really say.
    fn long_line() -> Line {
        let list =
            "Documents, Downloads, Desktop, Pictures, Music, Videos, source, projects, tools";
        let on = prism_core::templates::message(None, "check_sandbox_windows_on", &[]);
        let readable =
            prism_core::templates::message(None, "check_sandbox_readable", &[("list", list)]);
        Line {
            level: Level::Ok,
            text: format!("{on} {readable} {readable}"),
            fix: Some((Fix::SandboxSelfTest, "Try the sandbox".into())),
        }
    }

    #[test]
    fn a_long_check_line_wraps_and_keeps_its_button_inside_a_1280_px_window() {
        let line = long_line();
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 300.0))
            .build_ui(move |ui| {
                crate::fonts::install(ui.ctx());
                crate::theme::apply(
                    ui.ctx(),
                    crate::theme::Look {
                        preference: egui::ThemePreference::Light,
                        reduced_motion: true,
                        touch: false,
                    },
                );
                let t = *crate::theme::current(ui.ctx());
                check_row(ui, &t, &line);
            });
        h.run();
        let r = h.get_by_label("Try the sandbox").rect();
        assert!(
            r.max.x <= 1280.0 && r.min.x >= 0.0 && r.height() > 0.0,
            "the button is at {r:?}"
        );
        // The same on a narrow window: the text gives way, the button stays whole.
        let line = long_line();
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(640.0, 400.0))
            .build_ui(move |ui| {
                crate::fonts::install(ui.ctx());
                crate::theme::apply(
                    ui.ctx(),
                    crate::theme::Look {
                        preference: egui::ThemePreference::Light,
                        reduced_motion: true,
                        touch: false,
                    },
                );
                let t = *crate::theme::current(ui.ctx());
                check_row(ui, &t, &line);
            });
        h.run();
        assert!(h.get_by_label("Try the sandbox").rect().max.x <= 640.0);
    }

    #[test]
    fn the_button_of_a_check_line_reports_its_fix() {
        let line = long_line();
        let got = std::rc::Rc::new(std::cell::Cell::new(None));
        let seen = got.clone();
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 300.0))
            .build_ui(move |ui| {
                crate::fonts::install(ui.ctx());
                crate::theme::apply(
                    ui.ctx(),
                    crate::theme::Look {
                        preference: egui::ThemePreference::Light,
                        reduced_motion: true,
                        touch: false,
                    },
                );
                let t = *crate::theme::current(ui.ctx());
                if let Some(f) = check_row(ui, &t, &line) {
                    seen.set(Some(f));
                }
            });
        h.run();
        h.get_by_label("Try the sandbox").click();
        h.run();
        assert_eq!(got.get(), Some(Fix::SandboxSelfTest));
    }
}
