//! The context panel, modelled on Claude desktop's: percent used, a stacked bar, categories,
//! the auto-compact setting (with a per-model override written to harness.toml), loaded items,
//! MCP servers and memory. All numbers come from `context::breakdown`.

use crate::app::{App, Msg, Problem};
use crate::fmt;
use crate::theme;
use crate::widgets::*;
use egui::{Color32, RichText, Sense, Stroke, Ui};
use harness_core::breakdown::{Breakdown, Category};
use harness_core::context::BreakdownOptions;
use harness_core::setup::Setup;

const PRESETS: [u64; 5] = [50_000, 100_000, 150_000, 200_000, 400_000];

#[derive(Default)]
pub struct ContextState {
    data: Option<Breakdown>,
    /// Plain-English reason there is nothing to show.
    empty: Option<String>,
    pub(crate) dirty: bool,
    loading: bool,
}

fn tokens_text(c: &Category) -> String {
    match c.tokens {
        None => "unknown".into(),
        Some(t) if c.exact => fmt::thousands(t),
        Some(t) => format!("≈{}", fmt::thousands(t)),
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
        let Some(ws) = self.ws().cloned() else { return };
        self.context.loading = true;
        self.context.dirty = false;
        if probe {
            self.log("measuring what is loaded: one small call to Claude");
        }
        let bus = self.bus.clone();
        std::thread::spawn(move || {
            let r = (|| -> anyhow::Result<Box<Breakdown>> {
                let setup = Setup::load(&ws)?;
                let backend = setup.backend(None)?;
                let b = harness_core::context::breakdown(
                    &ws,
                    &setup,
                    backend.as_ref(),
                    &BreakdownOptions {
                        session: None,
                        probe,
                    },
                )?;
                Ok(Box::new(b))
            })();
            bus.send(Msg::Breakdown(r.map_err(|e| format!("{e:#}"))));
        });
    }

    pub(crate) fn on_breakdown(&mut self, r: Result<Box<Breakdown>, String>) {
        self.context.loading = false;
        match r {
            Ok(b) => {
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

    pub(crate) fn context_view(&mut self, ui: &mut Ui) {
        if self.context.dirty && !self.context.loading {
            self.request_breakdown(false);
        }
        let t = *theme::current(ui.ctx());
        heading(ui, "Context window");
        let Some(b) = self.context.data.clone() else {
            if self.context.loading {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Working it out…");
                });
            } else if let Some(m) = &self.context.empty {
                help(ui, m);
            }
            return;
        };
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(theme::READING_WIDTH);
            let pct = b.total.percent.map_or("–".to_string(), fmt::percent);
            ui.label(RichText::new(format!("{pct} used")).text_style(theme::h2()).strong());
            let limit = b.limit.map_or("unknown".to_string(), fmt::thousands);
            ui.label(RichText::new(format!("{} / {limit} tokens", fmt::thousands(b.total.tokens))).color(t.text_secondary));
            if self.show_details {
                let fam = harness_core::catalogue::family_of(&b.model).unwrap_or_else(|| b.model.clone());
                ui.label(RichText::new(format!("Model: Auto (currently {fam})")).text_style(theme::dense()).color(t.text_secondary));
            }
            ui.add_space(theme::S2);
            stacked_bar(ui, &b, &t);
            ui.add_space(theme::S3);

            section(ui, "Auto-compact", |ui| {
                let at = match (b.auto_compact.trigger, b.auto_compact.setting.as_str()) {
                    (Some(tr), _) => format!("{} tokens", fmt::thousands(tr)),
                    (None, "off") => "off".to_string(),
                    _ => "Claude's own default".to_string(),
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Auto-compact at").text_style(theme::label()));
                    ui.label(RichText::new(at).strong());
                });
                help(ui, &format!("From: {}", b.auto_compact.source));
                let model = b.model.clone();
                let mut chosen = None;
                ui.menu_button("Change auto-compact", |ui| {
                    ui.label(RichText::new(format!("For {model}")).text_style(theme::dense()).color(t.text_secondary));
                    for p in PRESETS {
                        if ui.button(format!("{} tokens", fmt::thousands(p))).clicked() {
                            chosen = Some(p);
                            ui.close();
                        }
                    }
                });
                if let Some(tokens) = chosen {
                    self.set_compaction(&model, tokens);
                }
            });
            ui.add_space(theme::S3);

            section(ui, "What fills it", |ui| {
                for (i, c) in b.categories.iter().enumerate() {
                    row(ui, &c.label, &tokens_text(c), &percent_text(c), t.categories[i.min(7)], &t);
                }
                ui.separator();
                row(ui, "Autocompact buffer", &b.auto_compact.buffer.map_or("–".into(), fmt::thousands), "", Color32::TRANSPARENT, &t);
                let last = match &b.last_compaction {
                    None => "never".to_string(),
                    Some(l) => format!("{}  ({} to {} tokens)", if l.ts.is_empty() { "earlier".into() } else { l.ts.replace('T', " ").chars().take(16).collect::<String>() }, fmt::thousands(l.pre_tokens), fmt::thousands(l.post_tokens)),
                };
                row(ui, "Last compaction", &last, "", Color32::TRANSPARENT, &t);
                ui.add_space(theme::S2);
                if b.overhead.measured {
                    help(ui, &format!("Fixed part measured with {} on Claude Code {}.", b.overhead.probe_model, b.overhead.cli_version));
                } else {
                    help(ui, "The fixed part (system prompt and tools) is estimated. Measuring makes one small call to Claude, which costs a fraction of a cent.");
                    if ui.add_enabled(!self.context.loading, egui::Button::new("Measure what is loaded")).clicked() {
                        self.request_breakdown(true);
                    }
                }
            });
            ui.add_space(theme::S3);

            egui::CollapsingHeader::new(format!("Loaded items ({})", b.loaded_context.len())).show(ui, |ui| {
                if b.loaded_context.is_empty() {
                    help(ui, "Nothing has been loaded on request in this session.");
                }
                for l in &b.loaded_context {
                    row(ui, &l.item, &format!("≈{}", fmt::thousands(l.tokens)), "", Color32::TRANSPARENT, &t);
                }
            });
            egui::CollapsingHeader::new(format!("MCP servers ({})", b.mcp_servers.len())).show(ui, |ui| {
                if b.mcp_servers.is_empty() {
                    help(ui, "No MCP servers are connected in this session.");
                }
                for s in &b.mcp_servers {
                    let tools = s.tools.map_or("tools unknown".to_string(), |n| format!("{n} tools"));
                    let tk = s.tokens.map_or("unknown".to_string(), |n| format!("≈{}", fmt::thousands(n)));
                    row(ui, &format!("{} ({tools})", s.name), &tk, "", Color32::TRANSPARENT, &t);
                }
            });
            egui::CollapsingHeader::new(format!("Memory ({} lines)", b.memory_lines)).show(ui, |ui| {
                help(ui, "Remembered facts are added to every new conversation. Edit them in Setup.");
            });
        });
    }

    fn set_compaction(&mut self, model: &str, tokens: u64) {
        let Some(ws) = self.ws().cloned() else { return };
        let path = ws.config_path();
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let new = harness_core::compaction::set_window(&text, model, tokens);
        if let Err(e) = harness_core::config::Config::parse(&new) {
            self.problem(Problem::new(
                "That setting couldn't be saved because it would break harness.toml.",
                format!("{e:#}"),
            ));
            return;
        }
        match std::fs::write(&path, new) {
            Ok(()) => {
                self.toast(format!("Auto-compact for {model} is now {} tokens. It applies to the next conversation.", fmt::thousands(tokens)));
                self.context.dirty = true;
            }
            Err(e) => self.problem(Problem::new(
                "harness.toml couldn't be written.",
                format!("{e}"),
            )),
        }
    }
}

fn row(ui: &mut Ui, name: &str, tokens: &str, percent: &str, dot: Color32, t: &theme::Tokens) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), Sense::hover());
        if dot != Color32::TRANSPARENT {
            ui.painter().circle_filled(r.center(), 5.0, dot);
        }
        ui.label(name);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(percent)
                    .color(t.text_secondary)
                    .text_style(egui::TextStyle::Monospace),
            );
            ui.label(RichText::new(tokens).text_style(egui::TextStyle::Monospace));
        });
    });
}

fn stacked_bar(ui: &mut Ui, b: &Breakdown, t: &theme::Tokens) {
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 14.0), Sense::hover());
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Context bar by category")
    });
    let p = ui.painter();
    p.rect_filled(rect, 7, t.surface_sunken);
    let whole = b
        .limit
        .unwrap_or_else(|| b.categories.iter().filter_map(|c| c.tokens).sum::<u64>())
        .max(1) as f32;
    let mut x = rect.min.x;
    let last = b.categories.len().saturating_sub(1);
    for (i, c) in b.categories.iter().enumerate() {
        let Some(tk) = c.tokens else { continue };
        let w = (tk as f32 / whole * rect.width()).max(0.0);
        if w < 0.5 {
            continue;
        }
        let colour = if c.key == "free_space" {
            t.surface_sunken
        } else {
            t.categories[i.min(7)]
        };
        let seg = egui::Rect::from_min_size(
            egui::pos2(x, rect.min.y),
            egui::vec2(w.min(rect.max.x - x), rect.height()),
        );
        if i != last {
            p.rect_filled(seg, 0, colour);
        }
        x += w;
    }
    p.rect_stroke(
        rect,
        7,
        Stroke::new(1.0, t.border_strong),
        egui::StrokeKind::Inside,
    );
}
