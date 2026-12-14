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

use prism_core::{discovery, settings::ModelChoice};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

type Reply = Arc<Mutex<Option<Result<Vec<ModelChoice>, String>>>>;
#[derive(Default)]
pub(super) struct Lists(HashMap<String, (Instant, Reply)>);

fn route(d: &Settings, key: &str) -> String {
    if let Some(e) = discovery::entry(key) {
        return e.backend;
    }
    d.config["models"][key]["backend"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(if key == "agy" { "agy" } else { "claude" })
        .into()
}

impl Lists {
    fn find(&self, key: &str) -> Option<ModelChoice> {
        let h = discovery::entry(key)?.backend;
        let reply = self.0.get(&h)?.1.lock().ok()?;
        reply
            .as_ref()?
            .as_ref()
            .ok()?
            .iter()
            .find(|m| m.value == key)
            .cloned()
    }
    fn levels(&self, cfg: &Value, model: &str) -> Vec<String> {
        let auto;
        let key = if matches!(model, "" | "auto") {
            auto = prism_core::settings::auto_setting(cfg);
            &auto
        } else {
            model
        };
        if discovery::entry(key).is_some() {
            return self.find(key).map(|m| m.efforts).unwrap_or_default();
        }
        effort_levels(cfg, model)
    }
}

impl App {
    /// Keep the route being browsed separate from the model in use until a model is picked.
    fn models_to_pick(&mut self, ui: &mut Ui, d: &Settings, field: &str, now: &str) -> Vec<Choice> {
        let current = if now == "auto" {
            route(d, &prism_core::settings::auto_setting(&d.config))
        } else {
            route(d, now)
        };
        let id = ui.make_persistent_id((field, self.api().map(|a| a.path()), now));
        let mut h = ui
            .data(|data| data.get_temp::<String>(id))
            .unwrap_or(current.clone());
        if !d.harnesses.contains(&h) {
            h = d.harnesses.first().cloned().unwrap_or_default()
        }
        let harnesses = d
            .harnesses
            .iter()
            .map(|v| (v.clone(), discovery::label(v).into()))
            .collect::<Vec<_>>();
        let mut refresh = false;
        ui.horizontal(|ui| {
            if let Some(next) = pick(ui, &format!("{field} harness"), &h, &harnesses) {
                h = next;
                ui.data_mut(|data| data.insert_temp(id, h.clone()));
            }
            refresh = quiet_button(ui, "Refresh").clicked();
        });
        let mut options = Vec::new();
        let mut families = d
            .models
            .iter()
            .map(|m| (m.family.clone(), family_words(m)))
            .collect::<Vec<_>>();
        let lists = &self.setup.lists.0;
        if refresh
            || (h != "claude"
                && lists
                    .get(&h)
                    .is_none_or(|(t, _)| t.elapsed() > Duration::from_secs(300)))
        {
            if let Some(api) = self.api() {
                let reply: Reply = Default::default();
                self.setup
                    .lists
                    .0
                    .insert(h.clone(), (Instant::now(), reply.clone()));
                let (ctx, name) = (ui.ctx().clone(), h.clone());
                std::thread::spawn(move || {
                    let result = api
                        .choices(&name, refresh)
                        .map(|c| c.models)
                        .map_err(|e| e.to_string());
                    *reply.lock().unwrap() = Some(result);
                    ctx.request_repaint();
                });
            }
        }
        if let Some((_, reply)) = self.setup.lists.0.get(&h) {
            match reply.lock().unwrap().as_ref() {
                Some(Ok(rows)) => {
                    if h == "claude" {
                        families.clear()
                    }
                    for m in rows.iter().filter(|m| {
                        m.harness == h
                            && m.value != "auto"
                            && (!m.own || discovery::entry(&m.value).is_some())
                    }) {
                        if field == "This chat's" && !m.pick && m.value != now {
                            continue;
                        }
                        let mut name = m.name.clone();
                        if h == "pi" && rows.iter().any(|x| x.value != m.value && x.id == m.id) {
                            name = m.label.clone()
                        }
                        options.push((m.value.clone(), name));
                    }
                }
                Some(Err(message)) => {
                    ui.colored_label(ui.visuals().error_fg_color, message);
                }
                None => {
                    ui.spinner();
                }
            }
        }
        if h == "claude" {
            options.extend(families)
        }
        if let Some(t) = d.config["models"].as_object() {
            for (name, e) in t {
                if e.is_object() && route(d, name) == h {
                    options.push((name.clone(), name.clone()))
                }
            }
        }
        if current == h && !matches!(now, "" | "auto") && !options.iter().any(|(v, _)| v == now) {
            options.push((
                now.into(),
                discovery::entry(now)
                    .map(|e| e.model)
                    .unwrap_or_else(|| model_words(Some(d), now)),
            ));
        }
        for (_, words) in &mut options {
            *words = format!("{words} · {}", discovery::label(&h))
        }
        options
    }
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
    if list.is_empty() {
        return None;
    }
    let Some(at) = list.iter().position(|(value, _)| value == now) else {
        return Some(list[0].0.clone());
    };
    let delta = if previous { list.len() - 1 } else { 1 };
    Some(list[(at + delta) % list.len()].0.clone())
}

/// A drop-down named `name`; the picked value, when it changed.
fn pick(ui: &mut Ui, name: &str, now: &str, list: &[Choice]) -> Option<String> {
    if list.is_empty() {
        ui.label("No models available");
        return None;
    }
    let mut next = None;
    ComboBox::from_label(name)
        .selected_text(if list.iter().any(|(k, _)| k == now) {
            words_of(list, now)
        } else {
            if name.ends_with("effort") {
                "Default"
            } else {
                "Choose a model"
            }
            .into()
        })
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
    lists: &Lists,
    ui: &mut Ui,
    name: &str,
    now: &str,
    config: &Value,
    model: &str,
    empty: &str,
) -> Option<String> {
    let levels = lists.levels(config, model);
    if levels.is_empty() {
        help(ui, "This model sets its own thinking.");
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
    // A model the CLI reported that the lists do not name ("Sonnet 4.6").
    prism_core::catalogue::family_of(id)
        .map(|_| prism_core::words::model_version_name(id))
        .unwrap_or_else(|| "Other model".into())
}

impl App {
    /// A model id for people: its catalogue name ("Sonnet 5.5"), else its family word; empty
    /// when there is no id yet.
    pub(crate) fn model_display(&self, id: &str) -> String {
        if let Some(e) = discovery::entry(id) {
            let name = self.setup.lists.find(id).map(|m| m.name).unwrap_or(e.model);
            return format!("{name} · {}", discovery::label(&e.backend));
        }
        let Some(d) = self.setup.data.as_ref() else {
            return model_words(None, id);
        };
        let name = model_words(Some(d), id);
        if matches!(id, "" | "auto") {
            return name;
        }
        let selected = self.chat_choice().0;
        if let Some(e) = discovery::entry(selected).filter(|e| e.model == id) {
            let label = self
                .setup
                .lists
                .find(selected)
                .map(|m| m.name)
                .unwrap_or(e.model);
            return format!("{label} · {}", discovery::label(&e.backend));
        }
        if let Some(key) = d.config["models"].as_object().and_then(|t| {
            t.iter()
                .find(|(k, v)| *k == id || v["model"].as_str() == Some(id))
                .map(|(k, _)| k)
        }) {
            return format!("{name} · {}", discovery::label(&route(d, key)));
        }
        if id.starts_with("claude-") || d.models.iter().any(|r| r.family == id || r.id == id) {
            return format!("{name} · Claude");
        }
        name
    }

    pub(crate) fn run_model_display(&self, key: &str, id: &str) -> String {
        if discovery::entry(key).is_some() {
            return self.model_display(key);
        }
        if matches!(key, "codex" | "opencode" | "pi" | "agy") {
            return format!("{id} · {}", discovery::label(key));
        }
        self.model_display(id)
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
        if d.harnesses.is_empty() {
            return self.harness_choices(ui);
        }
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
            list.extend(self.models_to_pick(ui, &d, "Chat", chat_model));
            set("model", pick(ui, "Chat model", chat_model, &list));
            set(
                "chat.effort",
                pick_effort(
                    &self.setup.lists,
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
            let mut start = self.models_to_pick(ui, &d, "Small", small);

            start.retain(|(k, _)| k != "auto");

            help(
                ui,
                "Auto and runs start on the smallest size that fits. A failed check moves a run up one size.",
            );
            set("route.small", pick(ui, "Small model", small, &start));
            set(
                "route.effort_small",
                pick_effort(
                    &self.setup.lists,
                    ui,
                    "Small effort",
                    text(cfg, &["route", "effort_small"]),
                    cfg,
                    small,
                    "Default",
                ),
            );
            let step = self.models_to_pick(ui, &d, "Medium", medium);
            set("route.medium", pick(ui, "Medium model", medium, &step));
            set(
                "route.effort_medium",
                pick_effort(
                    &self.setup.lists,
                    ui,
                    "Medium effort",
                    text(cfg, &["route", "effort_medium"]),
                    cfg,
                    medium,
                    "Default",
                ),
            );
            let mut more = vec![(String::new(), "Nothing more".into())];
            more.extend(self.models_to_pick(ui, &d, "Large", large));
            set("route.large", pick(ui, "Large model", large, &more));
            if !large.is_empty() {
                set(
                    "route.effort_large",
                    pick_effort(
                        &self.setup.lists,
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
            list.extend(self.models_to_pick(ui, &d, "Interviewer", now));
            set("plan.model", pick(ui, "Interviewer model", now, &list));
            let eff_model = if now.is_empty() { chat_model } else { now };
            set(
                "plan.effort",
                pick_effort(
                    &self.setup.lists,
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
            let effort = match k {
                "model" => Some(("chat", "effort")),
                "route.small" => Some(("route", "effort_small")),
                "route.medium" => Some(("route", "effort_medium")),
                "route.large" => Some(("route", "effort_large")),
                "plan.model" => Some(("plan", "effort")),
                _ => None,
            };
            let model = v.as_str().unwrap_or_default();
            self.put(k, v.clone());
            if let Some((table, key)) = effort {
                let level = text(cfg, &[table, key]);
                if !level.is_empty()
                    && !self
                        .setup
                        .lists
                        .levels(cfg, model)
                        .iter()
                        .any(|l| l == level)
                {
                    self.put(&format!("{table}.{key}"), Value::String(String::new()));
                }
            }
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
        let name = self.model_display(model);
        format!("{name} · {}", effort_words(effort))
    }

    pub(crate) fn model_chip(&mut self, ui: &mut Ui, place: &'static str) {
        let label = self.chat_label();
        let r = quiet_button(ui, &label).on_hover_text("Ctrl+M");
        self.model_popup(r, place, &label);
    }

    pub(crate) fn model_popup(&mut self, r: egui::Response, place: &'static str, label: &str) {
        accessible_name(&r.ctx, &r, &format!("{place}: {label}"));
        if r.clicked() {
            if self.setup.data.is_none() || self.no_harness() {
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
        let Some(d) = self.setup.data.clone() else {
            return;
        };
        let (model, effort) = self.chat_choice();
        let (model, effort) = (model.to_owned(), effort.to_owned());
        // A chat on another computer keeps the model it runs there; only its effort is yours.
        let remote = self.is_remote();
        let mut list = vec![auto_choice(&d)];
        let mut next_model = None;
        if remote {
            ui.label(egui::RichText::new(self.model_display(&model)).strong());
        } else {
            list.extend(self.models_to_pick(ui, &d, "This chat's", &model));
            next_model = pick(ui, "This chat's model", &model, &list);
        }
        let mut next_effort = None;
        let mut make_default = false;
        let mut back = false;

        let arrows = !egui::Popup::is_any_open(ui.ctx());
        let ctx = ui.ctx().clone();
        let key = |k| ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
        if arrows {
            if remote {
                if key(egui::Key::Enter) {
                    ui.close();
                    self.chat.focus_input = true;
                }
            } else if key(egui::Key::ArrowDown) {
                next_model = adjacent(&list, &model, false);
            } else if key(egui::Key::ArrowUp) {
                next_model = adjacent(&list, &model, true);
            } else if key(egui::Key::Enter) {
                ui.close();
                self.chat.focus_input = true;
            }
        }
        let levels = self.setup.lists.levels(&d.config, &model);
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
            if !remote {
                make_default = quiet_button(ui, "Make this the default").clicked();
            }
            back = quiet_button(ui, "Back to the defaults").clicked();
        });
        help(
            ui,
            if remote {
                "Applies from your next message, in this chat on the other computer. Its model and its defaults are changed in Settings."
            } else {
                "Applies from your next message. Your defaults in Settings stay as they are unless you choose \"Make this the default\"."
            },
        );
        let has_effort = !levels.is_empty();
        let changed = next_model.is_some() || next_effort.is_some() || back;
        if let Some(m) = next_model {
            // Keep the chosen level, or the nearest one the new model takes; a model with its
            // own thinking settings has none to carry over.
            let next = self.setup.lists.levels(&d.config, &m);
            if !next.contains(&effort) {
                self.chat.effort_override = Some(nearest_effort(&next, &effort));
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

/// The level a model takes closest to `chosen` (core's rule, so every surface agrees); empty
/// (the model's default) when it takes none or nothing was chosen.
fn nearest_effort(levels: &[String], chosen: &str) -> String {
    prism_core::settings::Levels {
        levels: levels.to_vec(),
        on_off: levels.len() == 2 && levels.iter().any(|l| l == "off"),
    }
    .to_send(chosen)
    .unwrap_or_default()
}

#[cfg(test)]
mod nearest_tests {
    use super::nearest_effort;

    fn lv(l: &[&str]) -> Vec<String> {
        l.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn a_model_switch_keeps_the_nearest_level() {
        // pi's levels: "max" is missing on a model that tops out at "high".
        assert_eq!(
            nearest_effort(&lv(&["off", "low", "medium", "high"]), "xhigh"),
            "high"
        );
        assert_eq!(
            nearest_effort(&lv(&["off", "low", "high"]), "medium"),
            "low"
        );
        assert_eq!(nearest_effort(&lv(&["off", "high"]), "low"), "high");
        assert_eq!(nearest_effort(&lv(&["low", "high"]), ""), "");
        assert_eq!(nearest_effort(&[], "high"), "");
    }
}
