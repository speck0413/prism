//! A saved turn's patch, loaded only while its review is open.
use super::*;
use prism_core::templates;
use std::sync::{Arc, LazyLock, OnceLock};

static WORDS: LazyLock<templates::Template> = LazyLock::new(|| templates::load(None, "messages"));

pub(super) fn controls(
    ui: &mut Ui,
    row: &egui::Response,
    cp: &str,
    open: bool,
    out: &mut Option<String>,
) {
    let toggle = if open { "review_hide" } else { "review_show" };
    let undo = WORDS.setting("review_undo");
    if button_compact(ui, WORDS.setting(toggle), true).clicked() {
        *out = Some(format!("review:{cp}"));
    }
    if button_compact(ui, undo, true).clicked() {
        *out = Some(format!("undo:{cp}"));
    }
    let more = button_compact(ui, "…", true);
    let mut menu = |ui: &mut Ui| {
        if menu_item(
            ui,
            Some(Icon::File),
            WORDS.setting(if open { toggle } else { "review_menu" }),
            true,
        )
        .clicked()
        {
            *out = Some(format!("review:{cp}"));
            ui.close();
        }
        if menu_item(ui, None, undo, true).clicked() {
            *out = Some(format!("undo:{cp}"));
            ui.close();
        }
    };
    egui::Popup::context_menu(row).show(&mut menu);
    egui::Popup::menu(&more).show(&mut menu);
}

pub(crate) struct Review(Arc<OnceLock<Option<prism_core::checkpoint::TurnDiff>>>);

impl App {
    pub(super) fn toggle_review(&mut self, ctx: &egui::Context, cp: &str) {
        let Some(api) = self.api() else { return };
        let key = self
            .chat
            .remote_key
            .clone()
            .unwrap_or_else(|| mode_key(&self.chat));
        for item in &mut self.chat.items {
            let Item::Activity {
                checkpoint: Some(id),
                review,
                ..
            } = item
            else {
                continue;
            };
            if id != cp {
                continue;
            }
            if review.take().is_some() {
                return;
            }
            // The row owns its result. Switching chats or closing the row drops
            // it without delivering a late reply to another turn.
            let result = Arc::new(OnceLock::new());
            *review = Some(Review(result.clone()));
            let ctx = ctx.clone();
            let id = id.clone();
            std::thread::spawn(move || {
                let _ = result.set(api.turn_diff(&key, &id).ok());
                ctx.request_repaint();
            });
            return;
        }
    }
}

impl Review {
    pub(super) fn show(&self, ui: &mut Ui, t: &Tokens) {
        let view = match self.0.get() {
            None => {
                ui.colored_label(t.running.fg, WORDS.setting("review_loading"));
                return;
            }
            Some(None) => {
                ui.colored_label(t.error.fg, WORDS.setting("review_failed"));
                return;
            }
            Some(Some(view)) => view,
        };
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                for (path, patch) in view.files.iter().zip(view.diff.split("\ndiff --git ")) {
                    let lines = patch.lines().skip_while(|line| !line.starts_with("@@ "));
                    let count = |sign| lines.clone().filter(|l| l.starts_with(sign)).count();
                    let title = format!("{path}  +{}  −{}", count('+'), count('-'));
                    egui::CollapsingHeader::new(title)
                        .id_salt(path)
                        .default_open(true)
                        .show(ui, |ui| {
                            for line in lines.skip(1) {
                                if line.starts_with("@@ ") {
                                    ui.separator();
                                    continue;
                                }
                                let color = match line.as_bytes().first() {
                                    Some(b'+') => t.ok.fg,
                                    Some(b'-') => t.error.fg,
                                    _ => t.text_secondary,
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(line).monospace().size(12.0).color(color),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                }
                if view.cut {
                    ui.label(WORDS.setting("review_cut"));
                }
            });
    }
}
