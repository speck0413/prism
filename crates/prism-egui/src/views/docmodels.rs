//! Settings > Document models: the models that read scanned pages, page layout and tables on this
//! computer. Each role shows default or custom, present or missing, and its size; Download fetches
//! a missing one only when pressed, with progress; a custom file or Hugging Face model is used as
//! given (no checksum).
use crate::app::App;
use crate::theme;
use crate::widgets::*;
use egui::{RichText, Ui};
use prism_core::docmodels::{self, Origin, Role};

/// Bytes as people read them.
pub(crate) fn mb(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.1} GB", n as f64 / 1e9)
    } else {
        format!("{} MB", (n as f64 / 1e6).round().max(1.0))
    }
}

/// What a press asks for, done after the section is drawn.
enum Act {
    Set(Role, String),
    Download(Vec<Role>),
    Edit(Role, String),
    Cancel,
}

impl App {
    pub(crate) fn doc_models_section(&mut self, ui: &mut Ui) {
        let t = *theme::current(ui.ctx());
        let s = docmodels::status();
        let dl = s.download.clone();
        if dl.running {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(500));
        }
        let mut act: Option<Act> = None;
        section(ui, "Models for attached documents", |ui| {
            if dl.running {
                let who = dl.role.map_or("models", |r| r.name());
                let mut text = format!("Downloading {who}: {}", mb(dl.done));
                if dl.total > 0 {
                    text.push_str(&format!(" of {}", mb(dl.total)));
                }
                ui.label(RichText::new(text).color(t.running.fg));
                if dl.total > 0 {
                    ui.add(egui::ProgressBar::new(dl.done as f32 / dl.total as f32));
                }
                if button(ui, "Stop").clicked() {
                    docmodels::stop_download();
                }
            } else if let Some(e) = &dl.error {
                ui.add(egui::Label::new(RichText::new(e).color(t.error.fg)).wrap());
            }
            for r in &s.roles {
                ui.separator();
                let (word, colour) = match r.from {
                    Origin::Custom => ("Your model", t.ok.fg),
                    Origin::Bundled => ("Installed with Prism", t.ok.fg),
                    Origin::Downloaded => ("Downloaded", t.ok.fg),
                    Origin::Missing => ("Missing", t.error.fg),
                };
                ui.horizontal_wrapped(|ui| {
                    label_text(ui, &r.name);
                    ui.label(RichText::new(word).color(colour));
                    if r.size > 0 {
                        ui.label(RichText::new(mb(r.size)).color(t.text_secondary));
                    }
                });
                let what = match &r.custom {
                    Some(c) => format!("Custom: {c}"),
                    None => format!("Default: {}", r.default),
                };
                help(ui, &format!("{} {what}", r.purpose));
                if let Some(n) = &r.note {
                    help(ui, n);
                }
                if let Some(p) = &r.path {
                    ui.collapsing("Details", |ui| help(ui, p));
                }
                let role = r.role;
                if self.setup.docm_edit == Some(role) {
                    let f = field(
                        ui,
                        "A model file on this computer, or a Hugging Face model",
                        &mut self.setup.docm_draft,
                        "hf:owner/name/model.safetensors or /path/to/file",
                    );
                    accessible_name(ui.ctx(), &f, &format!("Custom model for {}", r.name));
                    help(ui, "A custom model is used as given, with no checksum.");
                    let enter = f.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        if button(ui, "Save").clicked() || enter {
                            let text = self.setup.docm_draft.clone();
                            act = Some(Act::Set(role, text));
                        }
                        if quiet_button(ui, "Cancel").clicked() {
                            act = Some(Act::Cancel);
                        }
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    if r.downloadable {
                        let label = if r.size > 0 {
                            format!("Download ({})", mb(r.size))
                        } else {
                            "Download".to_string()
                        };
                        if named(
                            button_enabled(ui, &label, !dl.running),
                            &format!("Download {}", r.name),
                        )
                        .clicked()
                        {
                            act = Some(Act::Download(vec![role]));
                        }
                    }
                    if self.setup.docm_edit != Some(role)
                        && named(
                            quiet_button(ui, "Use my own model…"),
                            &format!("Use my own model for {}", r.name),
                        )
                        .clicked()
                    {
                        let draft = r.custom.clone().unwrap_or_default();
                        act = Some(Act::Edit(role, draft));
                    }
                    if r.custom.is_some()
                        && named(
                            quiet_button(ui, "Use the default"),
                            &format!("Use the default for {}", r.name),
                        )
                        .clicked()
                    {
                        act = Some(Act::Set(role, String::new()));
                    }
                });
            }
            if s.missing_bytes > 0 && !dl.running {
                ui.separator();
                if button(
                    ui,
                    &format!("Download the missing models ({})", mb(s.missing_bytes)),
                )
                .clicked()
                {
                    act = Some(Act::Download(Vec::new()));
                }
            }
        });
        match act {
            Some(Act::Set(role, text)) => self.set_doc_model(role, &text),
            Some(Act::Download(roles)) => self.download_doc_models(&roles),
            Some(Act::Edit(role, draft)) => {
                self.setup.docm_edit = Some(role);
                self.setup.docm_draft = draft;
            }
            Some(Act::Cancel) => self.setup.docm_edit = None,
            None => {}
        }
    }

    fn set_doc_model(&mut self, role: Role, text: &str) {
        self.writing("config");
        match docmodels::set_custom(role, text) {
            Ok(m) => {
                self.setup.docm_edit = None;
                self.toast(m);
            }
            Err(e) => self.toast(format!("{e}")),
        }
    }

    fn download_doc_models(&mut self, roles: &[Role]) {
        match docmodels::start_download(roles) {
            Ok(m) => self.toast(m),
            Err(e) => {
                self.log(format!("starting a model download: {e:#}"));
                self.toast("The download couldn't start.");
            }
        }
    }
}
