//! Attach files to the next message: `/attach PATH` (Tab completes the path), a path pasted into
//! the message line, a chip for each file with its conversion progress, Backspace on an empty
//! line (or `/detach`) to take one off. The saving and converting is `prism_core::attachments`,
//! the same as the desktop and the web app; a chat on another computer sends the bytes to its host.

use super::*;
use crate::attach::{self, Draft, Target};
use ratatui::text::{Line, Span};
use std::path::PathBuf;

/// The commands only the terminal has (the other apps attach with a button).
pub(super) fn local_commands() -> Vec<prism_core::slash::Command> {
    let mk = |name: &str, args: &str, about: &str| prism_core::slash::Command {
        name: name.into(),
        old: Vec::new(),
        args: args.into(),
        about: about.into(),
    };
    vec![
        mk(
            "attach",
            "path",
            "Attach a file to your next message (PDF, Office, picture or text)",
        ),
        mk(
            "effort",
            "[level or default]",
            "Choose how hard the model thinks from your next message",
        ),
        mk(
            "detach",
            "[number]",
            "Take an attached file off your next message (the last one)",
        ),
    ]
}

impl App {
    fn attach_target(&self) -> Target {
        if self.api.is_remote() {
            Target::Remote(self.api.clone())
        } else {
            Target::Local(self.ws.clone())
        }
    }

    /// Where a relative path typed here starts: the terminal's own folder.
    fn attach_base(&self) -> PathBuf {
        std::env::current_dir().unwrap_or_else(|_| self.ws.root.clone())
    }

    /// Start saving `path` for the next message.
    pub(in crate::tui) fn chat_attach(&mut self, path: PathBuf) {
        let draft = Draft::start(self.attach_target(), path);
        self.chat.files.push(draft);
    }

    /// `/attach PATH`.
    pub(super) fn attach_command(&mut self, args: &str) {
        let args = args.trim();
        if args.is_empty() {
            return self.chat_note(
                "Give the file after /attach, for example /attach report.pdf. Tab completes the path. \
                 PDF, Office, pictures and text, up to 20 MB each."
                    .into(),
            );
        }
        match attach::existing_file(args, &self.attach_base()) {
            Some(path) => {
                self.chat_attach(path);
                self.chat_note(
                    "Attached. It goes with your next message; Backspace on an empty line takes it off."
                        .into(),
                );
            }
            None => self.chat_error(format!("{args} is not a file I can read.")),
        }
    }

    /// `/detach [number]`.
    pub(super) fn detach_command(&mut self, args: &str) {
        let n = self.chat.files.len();
        if n == 0 {
            return self.chat_note("No file is attached.".into());
        }
        let at = match args.trim() {
            "" => n,
            a => match a.parse::<usize>() {
                Ok(i) if (1..=n).contains(&i) => i,
                _ => return self.chat_error(format!("Choose 1 to {n}.")),
            },
        };
        let gone = self.chat.files.remove(at - 1);
        self.chat_note(format!("Took {} off.", gone.name()));
    }

    /// A file path pasted on its own is attached instead of typed. True: it was one.
    pub(super) fn chat_paste_path(&mut self, text: &str) -> bool {
        match attach::pasted_path(text, &self.attach_base()) {
            Some(path) => {
                self.chat_attach(path);
                true
            }
            None => false,
        }
    }

    /// Backspace on an empty line takes the last attached file off. True: it did.
    pub(super) fn file_key(&mut self, k: KeyEvent) -> bool {
        if k.code == KeyCode::Esc && self.chat.send_waiting.is_some() {
            // Stop waiting: the message is back in the line, the files stay.
            if let Some(text) = self.chat.send_waiting.take() {
                self.chat.input.set_text(&text);
            }
            return true;
        }
        if k.code == KeyCode::Backspace
            && k.modifiers.is_empty()
            && self.chat.input.is_empty()
            && self.chat.send_waiting.is_none()
        {
            return self.chat.files.pop().is_some();
        }
        if k.code == KeyCode::Tab && k.modifiers.is_empty() {
            return self.attach_complete();
        }
        false
    }

    /// Tab after `/attach `: the path as far as the folder's entries agree.
    fn attach_complete(&mut self) -> bool {
        let typed = self.chat.input.text();
        let Some(rest) = typed.strip_prefix("/attach ") else {
            return false;
        };
        let (names, full) = attach::complete(rest, &self.attach_base());
        if names.is_empty() {
            return true;
        }
        self.chat.input.set_text(&format!("/attach {full}"));
        true
    }

    /// The entries `/attach ` can continue with, as the popup under the line.
    pub(super) fn attach_lines(&self, width: usize) -> Vec<Line<'static>> {
        let typed = self.chat.input.text();
        let Some(rest) = typed.strip_prefix("/attach ") else {
            return Vec::new();
        };
        let (names, _) = attach::complete(rest, &self.attach_base());
        let th = self.theme;
        if names.is_empty() {
            return Vec::new();
        }
        let mut out = vec![Line::styled(
            "┌ Files here · Tab completes the path",
            th.fg(Tok::Accent),
        )];
        for n in names.iter().take(8) {
            out.push(Line::from(vec![
                Span::styled("│ ", th.fg(Tok::Accent)),
                Span::styled(
                    super::super::widgets::trunc(n, width.saturating_sub(3)),
                    th.text(),
                ),
            ]));
        }
        if names.len() > 8 {
            out.push(Line::styled(
                format!("│ … {} more", names.len() - 8),
                th.dim(),
            ));
        }
        out
    }

    /// One chip row for each attached file (at most three), with what is happening to it.
    pub(super) fn file_chip_lines(&mut self, width: usize) -> Vec<Line<'static>> {
        let th = self.theme;
        let waiting = self.chat.send_waiting.is_some();
        let n = self.chat.files.len();
        let mut out = Vec::new();
        for (i, d) in self.chat.files.iter_mut().enumerate().take(3) {
            let text = d.chip(waiting);
            let tok = if d.failed() {
                Tok::Error
            } else if d.busy() {
                Tok::Running
            } else {
                Tok::Ok
            };
            let tail = if i == n.min(3) - 1 {
                "  · Backspace takes the last off"
            } else {
                ""
            };
            out.push(Line::from(vec![
                Span::styled("▣ ", th.fg(tok)),
                Span::styled(
                    super::super::widgets::trunc(&format!("{text}{tail}"), width.saturating_sub(3)),
                    th.text(),
                ),
            ]));
        }
        if n > 3 {
            out.push(Line::styled(format!("  … {} more files", n - 3), th.dim()));
        }
        out
    }

    /// The names and words of a message as the conversation shows it: the lines that named
    /// attached files become the files.
    pub(super) fn user_words(&self, text: String) -> (Vec<String>, String) {
        let (paths, plain) = modes::split_attachments(Some(&self.ws), &text);
        let files = paths
            .iter()
            .map(|f| f.rsplit('/').next().unwrap_or(f).to_string())
            .collect();
        (files, plain)
    }

    /// The names of the files of the message just sent to a remote chat.
    pub(in crate::tui) fn chat_take_sent_names(&mut self) -> Vec<String> {
        std::mem::take(&mut self.chat.sent_names)
    }

    /// Can the message go now? A failed file stops it (the words come back to the line); a file
    /// still converting holds it until it is done.
    pub(super) fn files_ready(&mut self, line: &str) -> bool {
        if self.chat.files.iter_mut().any(|d| d.failed()) {
            self.chat.input.set_text(line);
            self.chat_note(prism_core::attachments::words("attach_fix"));
            return false;
        }
        if self.chat.files.iter_mut().any(|d| d.busy()) {
            self.chat.send_waiting = Some(line.to_string());
            return false;
        }
        true
    }

    /// Take the attached files into the message: on this computer they join the chat's library
    /// and the message names them; for a chat on another computer their saved paths go with it.
    /// `None`: they could not be put in the chat (the words are back in the line).
    pub(super) fn files_attach(&mut self, line: &str) -> Option<String> {
        let drafts = std::mem::take(&mut self.chat.files);
        let names: Vec<String> = drafts.iter().map(Draft::name).collect();
        let paths: Vec<String> = drafts.into_iter().filter_map(Draft::into_path).collect();
        if self.api.is_remote() {
            self.chat.sent_names = names;
            self.chat.sent_files = paths;
            return Some(line.to_string());
        }
        let chat = self.chat_mode_key();
        match attach::claim_all(&self.ws, &chat, &paths) {
            Ok(claimed) => Some(modes::with_attachments(Some(&self.ws), &claimed, line)),
            Err(e) => {
                self.chat.input.set_text(line);
                self.chat_error(format!("{e:#}"));
                None
            }
        }
    }

    /// While a message waits for its files: send it when they are done, or give it back when one
    /// failed.
    pub(in crate::tui) fn files_tick(&mut self) {
        self.chat.files.iter_mut().for_each(Draft::poll);
        if self.chat.send_waiting.is_none() {
            return;
        }
        let failed = self.chat.files.iter_mut().any(|d| d.failed());
        let busy = self.chat.files.iter_mut().any(|d| d.busy());
        if failed {
            if let Some(text) = self.chat.send_waiting.take() {
                self.chat.input.set_text(&text);
            }
            self.chat_note(prism_core::attachments::words("attach_fix"));
        } else if !busy {
            if let Some(text) = self.chat.send_waiting.take() {
                self.chat_submit(&text);
            }
        }
    }
}
