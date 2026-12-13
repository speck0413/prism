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

pub(crate) struct Review(Arc<OnceLock<Option<Patch>>>);

struct Patch {
    files: Vec<FilePatch>,
    cut: bool,
}

struct FilePatch {
    path: String,
    title: String,
    lines: Vec<String>,
}

impl From<prism_core::checkpoint::TurnDiff> for Patch {
    fn from(view: prism_core::checkpoint::TurnDiff) -> Self {
        let files = view
            .files
            .into_iter()
            .zip(view.diff.split("\ndiff --git "))
            .map(|(path, patch)| {
                let lines = patch.lines().skip_while(|line| !line.starts_with("@@ "));
                let count = |sign| lines.clone().filter(|l| l.starts_with(sign)).count();
                let title = format!("{path}  +{}  −{}", count('+'), count('-'));
                FilePatch {
                    path,
                    title,
                    lines: lines.skip(1).map(str::to_owned).collect(),
                }
            })
            .collect();
        Self {
            files,
            cut: view.cut,
        }
    }
}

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
                let _ = result.set(api.turn_diff(&key, &id).ok().map(Patch::from));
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
                rows::show(ui, "files", view.files.len(), 48., |ui, n| {
                    let FilePatch { path, title, lines } = &view.files[n];
                    egui::CollapsingHeader::new(title)
                        .id_salt(path)
                        .default_open(true)
                        .show(ui, |ui| {
                            rows::show(ui, path, lines.len(), 16., |ui, n| {
                                let line = &lines[n];
                                if line.starts_with("@@ ") {
                                    ui.separator();
                                    return;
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
                            });
                        });
                });
                if view.cut {
                    ui.label(WORDS.setting("review_cut"));
                }
            });
    }
}

#[cfg(test)]
#[test]
fn long_patch_only_draws_visible_lines() {
    use egui_kittest::{kittest::Queryable, Harness};
    let view = prism_core::checkpoint::TurnDiff {
        files: vec!["example.txt".into()],
        diff: format!(
            "@@ changes @@\n{}",
            (0..500).map(|i| format!("+line {i}\n")).collect::<String>()
        ),
        cut: false,
    };
    let review = Review(Arc::new(OnceLock::from(Some(view.into()))));
    let mut h = Harness::new_ui(|ui| review.show(ui, theme::current(ui.ctx())));
    h.run_ok();
    assert!(h.query_all_by_label("+line 0").next().is_some());
    assert!(h.query_all_by_label("+line 499").next().is_none());
}

#[cfg(test)]
#[test]
fn long_review_only_builds_visible_files() {
    use egui_kittest::{kittest::Queryable, Harness};
    let view = prism_core::checkpoint::TurnDiff {
        files: (0..100).map(|n| format!("example{n}.txt")).collect(),
        diff: "@@ changes @@\n+line\ndiff --git ".repeat(100),
        cut: false,
    };
    let review = Review(Arc::new(OnceLock::from(Some(view.into()))));
    let mut h = Harness::new_ui(|ui| review.show(ui, theme::current(ui.ctx())));
    h.run_ok();
    assert!(h.query_by_label_contains("example0.txt").is_some());
    assert!(h.query_by_label_contains("example99.txt").is_none());
}
