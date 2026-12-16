//! The red card of a build or run that did not start because the project has changes nobody
//! committed: which files, "Commit and run" / "Commit and build" (with a message the person can change) or
//! Cancel. Prism never undoes those edits or commits them as its own work.

use crate::app::App;
use crate::theme::{self, Tokens};
use crate::widgets::*;
use egui::{Pos2, Rect, RichText, Ui};

/// What the refused start was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    Run,
    Build,
}

/// The card's state.
#[derive(Debug, Clone)]
pub struct CommitFirst {
    pub start: Start,
    pub files: Vec<String>,
    pub message: String,
    pub error: Option<String>,
}

impl CommitFirst {
    pub fn new(start: Start, files: Vec<String>) -> Self {
        Self {
            start,
            message: prism_core::gitguard::default_message(&files),
            files,
            error: None,
        }
    }
}

/// The person's answer.
enum Answer {
    Commit,
    Cancel,
}

/// The files that stop a start in `root` (none outside git or when git cannot say: the core
/// refuses on its own then).
pub(crate) fn uncommitted(root: &std::path::Path) -> Vec<String> {
    prism_core::gitguard::uncommitted(root).unwrap_or_default()
}

fn card(ui: &mut Ui, t: &Tokens, c: &mut CommitFirst) -> Option<Answer> {
    let s = t.needs_you;
    let mut answer = None;
    let rect = egui::Frame::new()
        .fill(s.bg)
        .stroke(egui::Stroke::new(1.0, s.border))
        .corner_radius(theme::RADIUS_CARD)
        .inner_margin(theme::S3 as i8)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                badge(ui, crate::icons::Icon::Person, "Commit first", &s);
                let what = match c.start {
                    Start::Run => "The run did not start",
                    Start::Build => "The build did not start",
                };
                ui.label(RichText::new(what).text_style(theme::label()).color(s.fg));
            });
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "These files have changes that are not committed yet. Prism only works \
                         on committed files, so it never undoes your edits or mixes them into \
                         its own work.",
                    )
                    .color(t.text_primary),
                )
                .wrap(),
            );
            let n = c.files.len();
            egui::CollapsingHeader::new(format!(
                "{n} file{} not committed",
                if n == 1 { "" } else { "s" }
            ))
            .id_salt("commit-first-files")
            .default_open(n <= 10)
            .show(ui, |ui| {
                for f in &c.files {
                    ui.label(
                        RichText::new(f)
                            .monospace()
                            .size(12.0)
                            .color(t.text_primary),
                    );
                }
            });
            ui.label(
                RichText::new("Commit message")
                    .text_style(theme::dense())
                    .color(t.text_secondary),
            );
            let field = named(
                text_field(ui, &mut c.message, "Commit message"),
                "Commit message",
            );
            let ok = !c.message.trim().is_empty();
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if let Some(e) = &c.error {
                ui.label(RichText::new(e).color(t.error.fg));
            }
            ui.horizontal(|ui| {
                let label = match c.start {
                    Start::Run => "Commit and run",
                    Start::Build => "Commit and build",
                };
                if primary_button_enabled(ui, label, ok).clicked() || (enter && ok) {
                    answer = Some(Answer::Commit);
                }
                if button(ui, "Cancel").clicked() {
                    answer = Some(Answer::Cancel);
                }
            });
        })
        .response
        .rect;
    // A 4 px left edge, an icon and a word: colour is never the only cue.
    ui.painter().rect_filled(
        Rect::from_min_max(rect.min, Pos2::new(rect.min.x + 4.0, rect.max.y)),
        0.0,
        s.solid,
    );
    ui.add_space(8.0);
    answer
}

impl App {
    /// Ask before a run or build starts on uncommitted changes; `true` when it may start now.
    pub(crate) fn clean_to_start(&mut self, start: Start) -> bool {
        let Some(root) = self.ws().map(|w| w.root.clone()) else {
            return true;
        };
        let files = uncommitted(&root);
        if files.is_empty() {
            return true;
        }
        self.commit_first = Some(CommitFirst::new(start, files));
        false
    }

    /// The card, where a `start` of that kind is begun; after a commit the start goes on.
    pub(crate) fn commit_first_card(&mut self, ui: &mut Ui, t: &Tokens, start: Start) {
        let Some(c) = self.commit_first.as_mut().filter(|c| c.start == start) else {
            return;
        };
        match card(ui, t, c) {
            Some(Answer::Cancel) => {
                self.commit_first = None;
                self.toast("Cancelled. Nothing was started.");
            }
            Some(Answer::Commit) => {
                let Some(root) = self.ws().map(|w| w.root.clone()) else {
                    return;
                };
                let Some(c) = self.commit_first.as_mut() else {
                    return;
                };
                match prism_core::gitguard::commit_mine(&root, &c.files, &c.message) {
                    Ok(hash) => {
                        self.commit_first = None;
                        self.toast(format!("Committed your changes as {hash}."));
                        match start {
                            Start::Run => self.start_run(),
                            Start::Build => self.build_start(),
                        }
                    }
                    Err(e) => c.error = Some(format!("The commit did not work: {e:#}")),
                }
            }
            None => {}
        }
    }
}
