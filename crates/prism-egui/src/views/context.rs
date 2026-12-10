//! The context panel, modelled on Claude desktop's: percent used, a stacked bar, categories,
//! the auto-compact setting (with a per-model override written to prism.toml), loaded items,
//! MCP servers and memory. All numbers come from `context::breakdown`.

use crate::app::{App, Msg, Problem};
use crate::fmt;
use crate::theme;
use crate::widgets::*;
use egui::{Color32, RichText, Sense, Ui};
use prism_core::breakdown::{Breakdown, Category};

const PRESETS: [u64; 5] = [50_000, 100_000, 150_000, 200_000, 400_000];

#[derive(Default)]
pub struct ContextState {
    data: Option<Breakdown>,
    /// Plain-English reason there is nothing to show.
    empty: Option<String>,
    pub(crate) dirty: bool,
    loading: bool,
}

impl ContextState {
    /// The measured share of the window in use, from the same breakdown the panel shows.
    pub(crate) fn percent(&self) -> Option<f64> {
        self.data.as_ref().and_then(|b| b.total.percent)
    }
}

fn tokens_text(c: &Category) -> String {
    match c.tokens {
        None => "not measured yet".into(),
        Some(t) if c.exact => fmt::thousands(t),
        Some(t) => format!("≈{}", fmt::thousands(t)),
    }
}

/// A category in plain words (V-01); the core's labels are the machine's.
fn category_name(c: &Category) -> &str {
    match c.key.as_str() {
        "messages" => "Your conversation",
        "system_tools" => "Built-in tools",
        "mcp_tools" => "MCP servers",
        "system_prompt" => "Instructions",
        "skills" => "List of skills and context",
        "memory" => "Remembered facts",
        "loaded_context" => "Things you added",
        _ => &c.label,
    }
}

fn percent_text(c: &Category) -> String {
    match c.percent {
        None => String::new(),
        Some(p) if c.exact => fmt::percent(p),
        Some(p) => format!("≈{}", fmt::percent(p)),
    }
}

impl App {
    pub(crate) fn request_breakdown(&mut self, probe: bool) {
        let Some(api) = self.api() else { return };
        self.context.loading = true;
        self.context.dirty = false;
        if probe {
            self.log("measuring what is loaded: one small call to Claude");
        }
        let bus = self.bus.clone();
        std::thread::spawn(move || {
            let r = api.context(None, probe).map(Box::new);
            bus.send(Msg::Breakdown(r.map_err(|e| format!("{e:#}"))));
        });
    }

    /// Keep the breakdown fresh for the status bar even when the panel is closed.
    pub(crate) fn ensure_context(&mut self) {
        let wanted = self.context.dirty
            || (self.context.data.is_none()
                && self.context.empty.is_none()
                && self.chat.context_percent().is_some());
        if wanted && !self.context.loading && self.ws.as_ref().is_some_and(|w| w.initialised) {
            self.request_breakdown(false);
        }
    }

    /// How full the window is: the measured breakdown first, the live session until then.
    pub(crate) fn context_percent(&self) -> Option<f64> {
        self.context
            .percent()
            .or_else(|| self.chat.context_percent())
    }

    pub(crate) fn on_breakdown(&mut self, r: Result<Box<Breakdown>, String>) {
        self.context.loading = false;
        match r {
            Ok(b) => {
                self.log(format!(
                    "context: auto-compact from {}",
                    b.auto_compact.source
                ));
                self.context.data = Some(*b);
                self.context.empty = None;
            }
            Err(e) => {
                let nothing_yet = e.contains("no sessions yet")
                    || e.contains("no transcript")
                    || e.contains("no assistant message");
                self.context.empty = Some(if nothing_yet {
                    "There's nothing to show yet. Send a message in Chat, then come back.".into()
                } else {
                    "The context numbers couldn't be worked out right now.".into()
                });
                if !nothing_yet {
                    self.log(format!("context panel: {e}"));
                }
                self.context.data = None;
            }
        }
    }

    /// The "Context use" tab of the bottom panel.
    pub(crate) fn context_panel(&mut self, ui: &mut Ui) {
        if self.context.dirty && !self.context.loading {
            self.request_breakdown(false);
        }
        let t = *theme::current(ui.ctx());
        let Some(b) = self.context.data.clone() else {
            if self.context.loading {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Working it out…").text_style(theme::dense()));
                });
            } else if let Some(m) = &self.context.empty {
                ui.label(
                    RichText::new(m)
                        .text_style(theme::dense())
                        .color(t.text_secondary),
                );
            }
            return;
        };
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(720.0);
            ui.spacing_mut().item_spacing.y = 5.0;
            ui.label(
                RichText::new(format!("How full {}'s memory is", self.answering()))
                    .size(12.0)
                    .family(crate::fonts::semibold())
                    .color(t.text_secondary),
            );
            let pct = b.total.percent;
            let limit = b.limit.map_or("an unknown size".to_string(), fmt::thousands);
            let who = if self.show_models {
                let name = self
                    .setup
                    .data
                    .as_ref()
                    .and_then(|d| d.models.iter().find(|r| r.id == b.model && !r.name.is_empty()))
                    .map(|r| r.name.clone())
                    .unwrap_or_else(|| prism_core::words::model_name(&b.model));
                format!("This chat ({name})")
            } else {
                "This chat".to_string()
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(who).size(12.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "Space used: {} of {limit} ({})",
                            fmt::thousands(b.total.tokens),
                            pct.map_or("–".to_string(), |p| format!("{p:.0}%"))
                        ))
                        .size(12.0)
                        .color(t.text_secondary),
                    );
                });
            });
            let w = ui.available_width();
            progress_bar(
                ui,
                (pct.unwrap_or(0.0) / 100.0) as f32,
                6.0,
                context_colour(&t, pct.unwrap_or(0.0)),
                w,
            );
            ui.add_space(2.0);
            // One bar and one line by default; the category table, the auto-compact rule and
            // the loaded items sit behind a closed "Details" (HS-21).
            egui::CollapsingHeader::new(RichText::new("Details").text_style(theme::label()))
                .id_salt("context_details")
                .default_open(false)
                .show(ui, |ui| {
            let mut estimated = false;
            for (i, c) in b.categories.iter().enumerate() {
                estimated |= !c.exact && c.tokens.is_some();
                row(
                    ui,
                    category_name(c),
                    &tokens_text(c),
                    &percent_text(c),
                    if c.key == "free_space" { t.border_strong } else { t.categories[i.min(7)] },
                    &t,
                );
            }
            if estimated {
                ui.label(RichText::new("≈ marks an estimate").size(12.0).color(t.text_secondary));
            }
            ui.add_space(4.0);
            let at = match (b.auto_compact.trigger, b.auto_compact.setting.as_str()) {
                (Some(tr), _) => fmt::thousands(tr),
                (None, "off") => "off".to_string(),
                _ => "Claude's own default".to_string(),
            };
            let model = b.model.clone();
            let mut chosen = None;
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Auto-compact at {at}")).size(12.0));
                let r = quiet_button(ui, "Change…");
                let r = named(r, "Change auto-compact");
                egui::Popup::menu(&r).show(|ui| {
                    ui.label(RichText::new(format!("For {}", if self.show_models { model.clone() } else { "this chat".into() })).size(12.0).color(t.text_secondary));
                    for p in PRESETS {
                        if menu_item(ui, None, &fmt::thousands(p), true).clicked() {
                            chosen = Some(p);
                            ui.close();
                        }
                    }
                });
            });
            if let Some(tokens) = chosen {
                self.set_compaction(&model, tokens);
            }
            if !b.overhead.measured {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("The built-in part (instructions and tools) is estimated.")
                            .size(12.0)
                            .color(t.text_secondary),
                    );
                    if button_compact(ui, "Measure what is loaded", !self.context.loading).clicked() {
                        self.request_breakdown(true);
                    }
                });
            }
            ui.add_space(4.0);
            let group = |ui: &mut Ui, title: String, body: &mut dyn FnMut(&mut Ui)| {
                egui::CollapsingHeader::new(RichText::new(title).size(12.0).family(crate::fonts::semibold()))
                    .show(ui, |ui| body(ui));
            };
            group(ui, format!("Things you added ({})", b.loaded_context.len()), &mut |ui| {
                if b.loaded_context.is_empty() {
                    help(ui, "Nothing was added to this chat.");
                }
                for l in &b.loaded_context {
                    row(ui, &l.item, &format!("≈{}", fmt::thousands(l.tokens)), "", Color32::TRANSPARENT, &t);
                }
            });
            group(ui, format!("MCP servers ({})", b.mcp_servers.len()), &mut |ui| {
                if b.mcp_servers.is_empty() {
                    help(ui, "No MCP servers are connected in this chat.");
                }
                for s in &b.mcp_servers {
                    let tools = s.tools.map_or("not counted".to_string(), |n| format!("{n} tools"));
                    let tk = s.tokens.map_or("not measured yet".to_string(), |n| format!("≈{}", fmt::thousands(n)));
                    row(ui, &format!("{} ({tools})", s.name), &tk, "", Color32::TRANSPARENT, &t);
                }
            });
            group(ui, format!("Remembered facts ({})", b.memory_lines), &mut |ui| {
                help(ui, "Remembered facts are added to every new conversation. Edit them in Settings.");
            });
                });
        });
    }

    fn set_compaction(&mut self, model: &str, tokens: u64) {
        let Some(ws) = self.ws().cloned() else { return };
        let path = ws.config_path();
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let new = prism_core::compaction::set_window(&text, model, tokens);
        if let Err(e) = prism_core::config::Config::parse(&new) {
            self.problem(Problem::new(
                "That setting couldn't be saved because it would break prism.toml.",
                format!("{e:#}"),
            ));
            return;
        }
        match std::fs::write(&path, new) {
            Ok(()) => {
                self.toast(format!(
                    "Auto-compact is now at {}. It applies to the next chat.",
                    fmt::thousands(tokens)
                ));
                self.context.dirty = true;
            }
            Err(e) => self.problem(Problem::new(
                "prism.toml couldn't be written.",
                format!("{e}"),
            )),
        }
    }
}

fn row(ui: &mut Ui, name: &str, tokens: &str, percent: &str, dot: Color32, t: &theme::Tokens) {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 24.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
            if dot != Color32::TRANSPARENT {
                ui.painter().circle_filled(r.center(), 4.0, dot);
            }
            ui.label(RichText::new(name).size(12.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(44.0, 16.0), Sense::hover());
                ui.put(
                    r,
                    egui::Label::new(RichText::new(percent).size(12.0).color(t.text_secondary)),
                );
                ui.label(RichText::new(tokens).size(12.0));
            });
        },
    );
}
