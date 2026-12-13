//! Settings and the chat model picker share the same catalogue and effort choices.
use crate::app::App;
use crate::widgets::*;
use egui::{ComboBox, Ui};
use prism_core::settings::{effort_levels, Settings};
use serde_json::Value;

/// One option of a drop-down: the value written to prism.toml and the words shown.
type Choice = (String, String);

pub(super) fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|x| x.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// The effort levels in plain words.
pub(crate) fn effort_words(level: &str) -> String {
    prism_core::words::effort(level)
}

/// The models a person can pick: the families of the catalogue, then the models of their own.
/// `now` is kept in the list when it is something else (an exact id).
fn models_to_pick(d: &Settings, now: &str) -> Vec<Choice> {
    let mut v: Vec<Choice> = d
        .models
        .iter()
        .map(|m| (m.family.clone(), family_words(m)))
        .collect();
    if let Some(t) = d.config["models"].as_object() {
        for (name, e) in t {
            if e.is_object() {
                v.push((name.clone(), name.clone()));
            }
        }
    }
    if !now.is_empty() && !matches!(now, "auto") && !v.iter().any(|(k, _)| k == now) {
        v.push((now.to_string(), model_words(Some(d), now)));
    }
    v
}

/// A family for people: the newest model's name ("Sonnet 5.5"), else the family word.
fn family_words(m: &prism_core::settings::ModelRow) -> String {
    if m.name.is_empty() {
        capital(&m.family)
    } else {
        m.name.clone()
    }
}

/// Auto, the one meta choice: it picks a size of `[route]` for each message.
fn auto_choice(_d: &Settings) -> Choice {
    ("auto".to_string(), "Auto".to_string())
}

fn words_of(list: &[Choice], value: &str) -> String {
    list.iter()
        .find(|(k, _)| k == value)
        .map(|(_, w)| w.clone())
        .unwrap_or_else(|| value.to_string())
}

fn adjacent(list: &[Choice], now: &str, previous: bool) -> Option<String> {
    let at = list.iter().position(|(value, _)| value == now)?;
    let delta = if previous { list.len() - 1 } else { 1 };
    Some(list[(at + delta) % list.len()].0.clone())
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

pub(super) fn model_words(data: Option<&Settings>, id: &str) -> String {
    match id {
        "" => return String::new(),
        "auto" => return "Auto".into(),
        _ => {}
    }
    if let Some(d) = data {
        if let Some(row) = d.models.iter().find(|m| m.id == id || m.family == id) {
            return family_words(row);
        }
        if let Some(models) = d.config["models"].as_object() {
            if let Some((alias, _)) = models
                .iter()
                .find(|(name, entry)| *name == id || entry["model"].as_str() == Some(id))
            {
                return alias.clone();
            }
        }
    }
    prism_core::catalogue::family_of(id)
        .map(|family| capital(&family))
        .unwrap_or_else(|| "Other model".into())
}

impl App {
    /// A model id for people: its catalogue name ("Sonnet 5.5"), else its family word; empty
    /// when there is no id yet.
    pub(crate) fn model_display(&self, id: &str) -> String {
        model_words(self.setup.data.as_ref(), id)
    }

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
            let mut list = vec![auto_choice(&d)];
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

        section(ui, "Model sizes", |ui| {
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
                "Auto and runs start on the smallest size that fits. A failed check moves a run up one size.",
            );
            set("route.small", pick(ui, "Small model", small, &start));
            set(
                "route.effort_small",
                pick_effort(
                    ui,
                    "Small effort",
                    text(cfg, &["route", "effort_small"]),
                    cfg,
                    small,
                    "Default",
                ),
            );
            set("route.medium", pick(ui, "Medium model", medium, &step));
            set(
                "route.effort_medium",
                pick_effort(
                    ui,
                    "Medium effort",
                    text(cfg, &["route", "effort_medium"]),
                    cfg,
                    medium,
                    "Default",
                ),
            );
            set("route.large", pick(ui, "Large model", large, &more));
            if !large.is_empty() {
                set(
                    "route.effort_large",
                    pick_effort(
                        ui,
                        "Large effort",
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

    // The selection applies to the next send. Init events describe past answers,
    // including the particular model Auto chose, and must not replace this selection.
    fn chat_choice(&self) -> (&str, &str) {
        let data = self.setup.data.as_ref();
        let model = self
            .chat
            .model_override
            .as_deref()
            .or_else(|| data.map(|d| d.model.as_str()))
            .filter(|m| !m.is_empty())
            .unwrap_or("auto");
        let effort = self
            .chat
            .effort_override
            .as_deref()
            .or_else(|| data.map(|d| text(&d.config, &["chat", "effort"])))
            .unwrap_or_default();
        (model, effort)
    }

    pub(crate) fn chat_label(&self) -> String {
        let (model, effort) = self.chat_choice();
        format!("{} · {}", self.model_display(model), effort_words(effort))
    }

    pub(crate) fn model_chip(&mut self, ui: &mut Ui, place: &'static str) {
        let label = self.chat_label();
        let r = quiet_button(ui, &label).on_hover_text("Ctrl+M");
        self.model_popup(r, place, &label);
    }

    pub(crate) fn model_popup(&mut self, r: egui::Response, place: &'static str, label: &str) {
        accessible_name(&r.ctx, &r, &format!("{place}: {label}"));
        if r.clicked() {
            if self.is_remote() || self.setup.data.is_none() {
                self.run_cmd(crate::commands::Cmd::Go(
                    super::setup::Section::ModelsEffort,
                ));
                return;
            }
            self.chat.picker = (self.chat.picker != Some(place)).then_some(place);
        }
        if self.chat.picker != Some(place) {
            return;
        }
        let mut open = true;
        // The drop-downs are separate popup layers. Choosing a value there
        // shouldn't dismiss the parent before effort can be chosen.
        let close = if egui::Popup::is_any_open(&r.ctx) {
            egui::PopupCloseBehavior::IgnoreClicks
        } else {
            egui::PopupCloseBehavior::CloseOnClickOutside
        };
        // Starting the holder can insert the topic bar above the composer. That
        // changes the button's auto ID and shifts it for a frame while the panel
        // resizes. Keep the open menu and its click targets where they started.
        let id = egui::Id::new(("chat_model_popup", place));
        let opening = r.clicked() || r.ctx.read_response(id).is_none();
        let anchor = r.ctx.data_mut(|data| {
            if opening {
                data.insert_temp(id, r.rect);
            }
            data.get_temp::<egui::Rect>(id).unwrap_or(r.rect)
        });
        egui::Popup::from_response(&r)
            .id(id)
            .anchor(anchor)
            .width(340.)
            .open_bool(&mut open)
            .close_behavior(close)
            .show(|ui| self.model_options(ui));
        if !open {
            self.chat.picker = None;
        }
    }

    fn model_options(&mut self, ui: &mut Ui) {
        let Some(d) = self.setup.data.as_ref() else {
            return;
        };
        let (model, effort) = self.chat_choice();
        let (model, effort) = (model.to_owned(), effort.to_owned());
        let mut list = vec![auto_choice(d)];
        list.extend(models_to_pick(d, &model));
        let mut next_model = pick(ui, "This chat's model", &model, &list);
        let mut next_effort = None;
        let mut make_default = false;
        let mut back = false;

        let arrows = !egui::Popup::is_any_open(ui.ctx());
        let ctx = ui.ctx().clone();
        let key = |k| ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
        if arrows {
            if key(egui::Key::ArrowDown) {
                next_model = adjacent(&list, &model, false);
            } else if key(egui::Key::ArrowUp) {
                next_model = adjacent(&list, &model, true);
            } else if key(egui::Key::Enter) {
                ui.close();
                self.chat.focus_input = true;
            }
        }
        let levels = effort_levels(&d.config, &model);
        if !levels.is_empty() {
            let mut l: Vec<Choice> = vec![(String::new(), "Default".to_string())];
            l.extend(levels.iter().map(|x| (x.to_string(), effort_words(x))));
            next_effort = pick(ui, "This chat's effort", &effort, &l);
            if arrows && key(egui::Key::ArrowRight) {
                next_effort = adjacent(&l, &effort, false);
            } else if arrows && key(egui::Key::ArrowLeft) {
                next_effort = adjacent(&l, &effort, true);
            }
        }
        ui.horizontal(|ui| {
            make_default = quiet_button(ui, "Make this the default").clicked();
            back = quiet_button(ui, "Back to the defaults").clicked();
        });
        help(
            ui,
            "Applies from your next message. Your defaults in Settings stay as they are unless you choose \"Make this the default\".",
        );
        let has_effort = !levels.is_empty();
        let changed = next_model.is_some() || next_effort.is_some() || back;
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
        if changed {
            self.choose_chat_model();
        }
        if make_default {
            self.put("model", Value::String(model.clone()));
            if has_effort {
                self.put("chat.effort", Value::String(effort.clone()));
            }
        }
    }
}
