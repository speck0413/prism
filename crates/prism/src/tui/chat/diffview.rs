//! `/diff`: the files the last Code turn changed, and a scrollable coloured patch for each, like
//! the review on the desktop and the web. The patch comes from the turn's saved checkpoint pair,
//! split by file in prism-core.

use super::*;
use prism_core::checkpoint::FileDiff;

/// The review while it is open.
pub(in crate::tui) struct DiffView {
    id: String,
    files: Vec<FileDiff>,
    /// The patch was cut at the size limit.
    cut: bool,
    /// The file chosen in the list, and the first patch line shown.
    sel: usize,
    scroll: usize,
    /// A file's patch is open (else the list).
    open: bool,
    /// Lines the patch area shows, as last drawn (what a page key moves by).
    page: usize,
}

impl App {
    /// `/diff [turn]`: open the review of the last turn that changed files, or of `turn`.
    pub(super) fn chat_diff(&mut self, arg: &str) {
        if self.api.is_remote() {
            return self.chat_note(
                "The review of a turn on a host opens in the web or desktop app.".into(),
            );
        }
        let arg = arg.trim();
        let id = if arg.is_empty() {
            self.chat.items.iter().rev().find_map(|i| match i {
                Entry::Activity { checkpoint, .. } => checkpoint.clone(),
                _ => None,
            })
        } else {
            Some(arg.to_string())
        };
        let Some(id) = id else {
            return self.chat_note(prism_core::templates::message(
                Some(&self.ws),
                "undo_none",
                &[],
            ));
        };
        let key = self.chat_mode_key();
        match self.api.turn_diff(&key, &id) {
            Ok(view) => {
                let files = view.by_file();
                if files.is_empty() {
                    return self.chat_note("That turn changed no files.".into());
                }
                self.chat.diff = Some(DiffView {
                    id,
                    files,
                    cut: view.cut,
                    sel: 0,
                    scroll: 0,
                    open: false,
                    page: 10,
                });
            }
            Err(e) => self.chat_error(format!("{e:#}")),
        }
    }

    /// Keys while the review is open: it takes them all.
    pub(super) fn diff_key(&mut self, k: KeyEvent) -> bool {
        let Some(v) = self.chat.diff.as_mut() else {
            return false;
        };
        let last = v.files.len().saturating_sub(1);
        let max = v.files[v.sel].lines.len().saturating_sub(1);
        match (v.open, k.code) {
            (false, KeyCode::Esc | KeyCode::Char('q')) => self.chat.diff = None,
            (true, KeyCode::Esc | KeyCode::Char('q') | KeyCode::Left) => v.open = false,
            (false, KeyCode::Up) => v.sel = v.sel.saturating_sub(1),
            (false, KeyCode::Down) => v.sel = (v.sel + 1).min(last),
            (false, KeyCode::Enter | KeyCode::Right) => {
                v.open = true;
                v.scroll = 0;
            }
            (true, KeyCode::Up) => v.scroll = v.scroll.saturating_sub(1),
            (true, KeyCode::Down) => v.scroll = (v.scroll + 1).min(max),
            (true, KeyCode::PageUp) => v.scroll = v.scroll.saturating_sub(v.page),
            (true, KeyCode::PageDown | KeyCode::Char(' ')) => {
                v.scroll = (v.scroll + v.page).min(max)
            }
            (true, KeyCode::Home) => v.scroll = 0,
            (true, KeyCode::End) => v.scroll = max,
            (true, KeyCode::Char('n')) => {
                v.sel = (v.sel + 1).min(last);
                v.scroll = 0;
            }
            (true, KeyCode::Char('p')) => {
                v.sel = v.sel.saturating_sub(1);
                v.scroll = 0;
            }
            _ => {}
        }
        true
    }

    /// The review, filling the chat's area.
    pub(super) fn diff_lines(&mut self, height: usize, width: usize) -> Vec<Line<'static>> {
        let th = self.theme;
        let Some(v) = self.chat.diff.as_mut() else {
            return Vec::new();
        };
        let fit = |s: &str| super::super::widgets::trunc(s, width.max(8));
        let mut out = Vec::new();
        let cut = if v.cut {
            " · the patch is cut at the size limit"
        } else {
            ""
        };
        if !v.open {
            out.push(Line::styled(
                fit(&format!(
                    "┌ Turn {} changed {} file{} · ↑↓ choose · Enter opens · Esc closes{cut}",
                    v.id,
                    v.files.len(),
                    if v.files.len() == 1 { "" } else { "s" }
                )),
                th.fg(Tok::Accent),
            ));
            let start = v.sel.saturating_sub(height.saturating_sub(2));
            for (i, f) in v.files.iter().enumerate().skip(start).take(height.max(1)) {
                let pointer = if i == v.sel { "›" } else { " " };
                out.push(Line::from(vec![
                    Span::styled(
                        fit(&format!("{pointer} {}", f.path)),
                        if i == v.sel {
                            th.bold(Tok::Accent)
                        } else {
                            th.text()
                        },
                    ),
                    Span::styled(format!("  +{}", f.added), th.fg(Tok::Ok)),
                    Span::styled(format!("  -{}", f.removed), th.fg(Tok::Error)),
                ]));
            }
            return out;
        }
        let f = &v.files[v.sel];
        out.push(Line::styled(
            fit(&format!(
                "┌ {}  +{} -{} · ↑↓ PgUp PgDn scroll · n p next or previous file · Esc back{cut}",
                f.path, f.added, f.removed
            )),
            th.fg(Tok::Accent),
        ));
        v.page = height.saturating_sub(1).max(1);
        if f.lines.is_empty() {
            out.push(Line::styled(
                "  No lines to show (a binary file, or only its mode changed).",
                th.dim(),
            ));
        }
        for l in f.lines.iter().skip(v.scroll).take(v.page) {
            let style = match l.chars().next() {
                Some('+') => th.fg(Tok::Ok),
                Some('-') => th.fg(Tok::Error),
                Some('@') => th.fg(Tok::Accent),
                _ => th.text(),
            };
            out.push(Line::styled(fit(l), style));
        }
        out
    }
}
