//! "Models & effort" in Settings (always shown) and the per-chat chip beside the answer box (shown
//! with Options -> "Show model choices"). Both write what they change through `settings_set`, so
//! a folder on another computer works the same.

use crate::app::App;
use crate::widgets::*;
use egui::{ComboBox, Ui};
use prism_core::settings::{effort_levels, Settings};
use serde_json::Value;

/// One option of a drop-down: the value written to prism.toml and the words shown.
type Choice = (String, String);

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|x| x.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// The effort levels in plain words.
pub(crate) fn effort_words(level: &str) -> String {
    match level {
        "" => "Default".into(),
        "low" => "Low".into(),
        "medium" => "Medium".into(),
        "high" => "High".into(),
        "xhigh" => "Extra high".into(),
        "max" => "Maximum".into(),
        other => other.to_string(),
    }
}

/// The models a person can pick: the families of the catalogue, then the models of their own.
/// `now` is kept in the list when it is something else (an exact id).
fn models_to_pick(d: &Settings, now: &str) -> Vec<Choice> {
    let mut v: Vec<Choice> = d
        .models
        .iter()
        .map(|m| (m.family.clone(), capital(&m.family)))
        .collect();
    if let Some(t) = d.config["models"].as_object() {
        for (name, e) in t {
            if e.is_object() {
                v.push((name.clone(), format!("{name} (your own)")));
            }
        }
    }
    if !now.is_empty() && !matches!(now, "auto") && !v.iter().any(|(k, _)| k == now) {
        v.push((now.to_string(), now.to_string()));
    }
    v
}

fn words_of(list: &[Choice], value: &str) -> String {
    list.iter()
        .find(|(k, _)| k == value)
        .map(|(_, w)| w.clone())
        .unwrap_or_else(|| value.to_string())
}

/// A drop-down named `name`; the picked value, when it changed.
fn pick(ui: &mut Ui, name: &str, now: &str, list: &[Choice]) -> Option<String> {
    let mut next = None;
    ComboBox::from_label(name)
        .selected_text(words_of(list, now))
        .show_ui(ui, |ui| {
            for (value, words) in list {
                if ui.selectable_label(value == now, words).clicked() && value != now {
                    next = Some(value.clone());
                }
            }
        });
    next
}

/// The effort drop-down of a model, or one plain line when the model keeps its own thinking.
fn pick_effort(
    ui: &mut Ui,
    name: &str,
    now: &str,
    config: &Value,
    model: &str,
    empty: &str,
) -> Option<String> {
    let levels = effort_levels(config, model);
    if levels.is_empty() {
        help(
            ui,
            "This model sets its own thinking, in its entry in prism.toml.",
        );
        return None;
    }
    let mut list: Vec<Choice> = vec![(String::new(), empty.to_string())];
    list.extend(levels.iter().map(|l| (l.to_string(), effort_words(l))));
    pick(ui, name, now, &list)
}

fn text<'a>(v: &'a Value, path: &[&str]) -> &'a str {
    let mut v = v;
    for p in path {
        v = &v[*p];
    }
    v.as_str().unwrap_or("")
}

impl App {
    /// Write one setting of this page; the page reads it back at the next frame.
    fn put(&mut self, key: &str, value: Value) {
        let k = key.to_string();
        self.change(
            "Saved",
            |api: &dyn prism_core::api::Workspace| api.settings_set(&k, &value),
            "That setting couldn't be saved.",
        );
    }

    pub(crate) fn models_effort_section(&mut self, ui: &mut Ui) {
        let Some(d) = self.setup.data.clone() else {
            return;
        };
        let cfg = &d.config;
        let chat_model = if d.model.is_empty() { "auto" } else { &d.model };
        let changes: std::cell::RefCell<Vec<(&str, Value)>> = Default::default();
        let set = |k: &'static str, v: Option<String>| {
            if let Some(v) = v {
                changes.borrow_mut().push((k, Value::String(v)));
            }
        };

        section(ui, "Chat", |ui| {
            let mut list = vec![("auto".to_string(), "Auto".to_string())];
            list.extend(models_to_pick(&d, chat_model));
            set("model", pick(ui, "Chat model", chat_model, &list));
            set(
                "chat.effort",
                pick_effort(
                    ui,
                    "Chat effort",
                    text(cfg, &["chat", "effort"]),
                    cfg,
                    chat_model,
                    "Default",
                ),
            );
            help(
                ui,
                "Auto uses the starting model below. More effort means slower, deeper thinking and a higher cost.",
            );
        });

        section(ui, "Runs and builds", |ui| {
            let small = text(cfg, &["route", "small"]);
            let medium = text(cfg, &["route", "medium"]);
            let large = text(cfg, &["route", "large"]);
            let mut start = models_to_pick(&d, small);
            let mut step = models_to_pick(&d, medium);
            let mut more = vec![(String::new(), "Nothing more".to_string())];
            more.extend(models_to_pick(&d, large));
            start.retain(|(k, _)| k != "auto");
            step.retain(|(k, _)| k != "auto");
            help(
                ui,
                "A run starts small and cheap. If its check fails, it steps up.",
            );
            set("route.small", pick(ui, "Run starts on", small, &start));
            set(
                "route.effort_small",
                pick_effort(
                    ui,
                    "Run starts effort",
                    text(cfg, &["route", "effort_small"]),
                    cfg,
                    small,
                    "Default",
                ),
            );
            set("route.medium", pick(ui, "Then steps up to", medium, &step));
            set(
                "route.effort_medium",
                pick_effort(
                    ui,
                    "Step up effort",
                    text(cfg, &["route", "effort_medium"]),
                    cfg,
                    medium,
                    "Default",
                ),
            );
            set("route.large", pick(ui, "And then to", large, &more));
            if !large.is_empty() {
                set(
                    "route.effort_large",
                    pick_effort(
                        ui,
                        "Last step effort",
                        text(cfg, &["route", "effort_large"]),
                        cfg,
                        large,
                        "Default",
                    ),
                );
            }
            let mut auto = cfg["escalate"]["auto"].as_bool().unwrap_or(true);
            if ui
                .checkbox(&mut auto, "A failed check steps up by itself")
                .changed()
            {
                changes
                    .borrow_mut()
                    .push(("escalate.auto", Value::Bool(auto)));
            }
            help(
                ui,
                if auto {
                    "When the check fails, the run moves up a size without asking."
                } else {
                    "After two failed checks on one size, the run stops and asks you what to do."
                },
            );
        });

        section(ui, "Plan it with me", |ui| {
            let now = text(cfg, &["plan", "model"]);
            let mut list = vec![(String::new(), "Same as chat".to_string())];
            list.extend(models_to_pick(&d, now));
            set("plan.model", pick(ui, "Interviewer model", now, &list));
            let eff_model = if now.is_empty() { chat_model } else { now };
            set(
                "plan.effort",
                pick_effort(
                    ui,
                    "Interviewer effort",
                    text(cfg, &["plan", "effort"]),
                    cfg,
                    eff_model,
                    "Same as chat",
                ),
            );
            help(
                ui,
                "The model that asks you questions and writes the plan. A stronger one asks better questions.",
            );
        });
        help(
            ui,
            "Changes are saved to prism.toml as soon as you pick them, with your comments kept.",
        );
        for (k, v) in changes.into_inner() {
            self.put(k, v);
        }
    }

    /// The chip under the answer box: this chat's model and effort. Only with "Show model
    /// choices" on, and only for a project on this computer.
    pub(crate) fn model_chip(&mut self, ui: &mut Ui) {
        if !self.show_models || self.is_remote() {
            return;
        }
        if self.setup.dirty || self.setup.data.is_none() {
            self.refresh_setup();
        }
        let Some(d) = self.setup.data.clone() else {
            return;
        };
        let model = self.chat.model_override.clone().unwrap_or_else(|| {
            if d.model.is_empty() {
                "auto".into()
            } else {
                d.model.clone()
            }
        });
        let effort = self
            .chat
            .effort_override
            .clone()
            .unwrap_or_else(|| text(&d.config, &["chat", "effort"]).to_string());
        let mut list = vec![("auto".to_string(), "Auto".to_string())];
        list.extend(models_to_pick(&d, &model));
        let chip = format!("{} · {}", words_of(&list, &model), effort_words(&effort));
        if quiet_button(ui, &format!("Model and effort: {chip}")).clicked() {
            self.chat.chip_open = !self.chat.chip_open;
        }
        if !self.chat.chip_open {
            return;
        }
        let mut next_model = None;
        let mut next_effort = None;
        let mut make_default = false;
        let mut back = false;
        ui.horizontal_wrapped(|ui| {
            next_model = pick(ui, "This chat's model", &model, &list);
            let levels = effort_levels(&d.config, &model);
            if !levels.is_empty() {
                let mut l: Vec<Choice> = vec![(String::new(), "Default".to_string())];
                l.extend(levels.iter().map(|x| (x.to_string(), effort_words(x))));
                next_effort = pick(ui, "This chat's effort", &effort, &l);
            }
        });
        ui.horizontal(|ui| {
            make_default = quiet_button(ui, "Make this the default").clicked();
            back = quiet_button(ui, "Back to the defaults").clicked();
        });
        help(
            ui,
            "Applies from your next message. Your defaults in Settings stay as they are unless you choose \"Make this the default\".",
        );
        if let Some(m) = next_model {
            // A model with its own thinking settings has no effort of its own to carry over.
            if effort_levels(&d.config, &m).is_empty() {
                self.chat.effort_override = Some(String::new());
            }
            self.chat.model_override = Some(m);
        }
        if let Some(e) = next_effort {
            self.chat.effort_override = Some(e);
        }
        if back {
            self.chat.model_override = None;
            self.chat.effort_override = None;
        }
        if make_default {
            self.put("model", Value::String(model.clone()));
            if !effort_levels(&d.config, &model).is_empty() {
                self.put("chat.effort", Value::String(effort.clone()));
            }
        }
    }
}
