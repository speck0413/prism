//! A small multi-line line editor with no terminal in it: keys go in, a buffer and an action come
//! out. The `harness chat` raw-mode reader maps terminal events to [`Key`] and draws the buffer;
//! the TUI can reuse the same editing later.
//!
//! Enter sends. A newline is `Key::Newline` (Shift+Enter, Alt+Enter or Ctrl+J in the terminal
//! mapping). Pasted text keeps its newlines.

/// One editing key, already independent of any terminal library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    Char(char),
    /// Enter: send the buffer.
    Enter,
    /// Shift+Enter, Alt+Enter or Ctrl+J: insert a line break.
    Newline,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Backspace,
    Delete,
    /// Pasted text (newlines kept; `\r\n` and `\r` become `\n`).
    Paste(String),
    /// Ctrl+C: clear the buffer, or quit when it is empty.
    Interrupt,
    /// Ctrl+D: quit when the buffer is empty, else delete forward.
    Eof,
}

/// What the caller does after a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Redraw the buffer (or nothing changed).
    Edit,
    /// Send this text (never blank); the buffer is cleared and the text is in the history.
    Submit(String),
    /// Leave the input (Ctrl+D or Ctrl+C on an empty buffer).
    Quit,
}

#[derive(Debug, Clone, Default)]
pub struct Editor {
    lines: Vec<Vec<char>>,
    row: usize,
    col: usize,
    /// The column Up/Down try to keep across shorter lines.
    want: usize,
    history: Vec<String>,
    /// Position in `history` while browsing it; `None` while editing a fresh buffer.
    browsing: Option<usize>,
    /// The unsent buffer set aside while browsing the history.
    draft: Option<String>,
}

impl Editor {
    pub fn new() -> Self {
        Self {
            lines: vec![Vec::new()],
            ..Self::default()
        }
    }

    /// An editor that already knows earlier submitted texts (oldest first).
    pub fn with_history(history: Vec<String>) -> Self {
        Self {
            history,
            ..Self::new()
        }
    }

    pub fn history(&self) -> &[String] {
        &self.history
    }

    /// The buffer's lines.
    pub fn lines(&self) -> Vec<String> {
        self.lines.iter().map(|l| l.iter().collect()).collect()
    }

    /// The whole buffer with `\n` between lines.
    pub fn text(&self) -> String {
        self.lines().join("\n")
    }

    /// Cursor as (line, column in characters).
    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    pub fn is_empty(&self) -> bool {
        self.lines.len() == 1 && self.lines[0].is_empty()
    }

    /// Replace the buffer; the cursor goes to its end.
    pub fn set_text(&mut self, text: &str) {
        self.lines = text.split('\n').map(|l| l.chars().collect()).collect();
        self.row = self.lines.len() - 1;
        self.col = self.lines[self.row].len();
        self.want = self.col;
    }

    fn clear(&mut self) {
        self.set_text("");
    }

    fn insert_text(&mut self, text: &str) {
        for c in text.replace("\r\n", "\n").replace('\r', "\n").chars() {
            if c == '\n' {
                self.break_line();
            } else if !c.is_control() || c == '\t' {
                self.lines[self.row].insert(self.col, c);
                self.col += 1;
            }
        }
        self.want = self.col;
    }

    fn break_line(&mut self) {
        let rest = self.lines[self.row].split_off(self.col);
        self.row += 1;
        self.lines.insert(self.row, rest);
        self.col = 0;
        self.want = 0;
    }

    /// Apply one key.
    pub fn apply(&mut self, key: Key) -> Action {
        match key {
            Key::Char(c) => {
                self.leave_history();
                self.insert_text(&c.to_string());
            }
            Key::Paste(text) => {
                self.leave_history();
                self.insert_text(&text);
            }
            Key::Newline => {
                self.leave_history();
                self.break_line();
            }
            Key::Enter => {
                let text = self.text();
                if text.trim().is_empty() {
                    self.clear();
                    self.browsing = None;
                    self.draft = None;
                    return Action::Edit;
                }
                if self.history.last() != Some(&text) {
                    self.history.push(text.clone());
                }
                self.clear();
                self.browsing = None;
                self.draft = None;
                return Action::Submit(text);
            }
            Key::Left => {
                if self.col > 0 {
                    self.col -= 1;
                } else if self.row > 0 {
                    self.row -= 1;
                    self.col = self.lines[self.row].len();
                }
                self.want = self.col;
            }
            Key::Right => {
                if self.col < self.lines[self.row].len() {
                    self.col += 1;
                } else if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.col = 0;
                }
                self.want = self.col;
            }
            Key::Home => {
                self.col = 0;
                self.want = 0;
            }
            Key::End => {
                self.col = self.lines[self.row].len();
                self.want = self.col;
            }
            Key::Backspace => {
                self.leave_history();
                if self.col > 0 {
                    self.col -= 1;
                    self.lines[self.row].remove(self.col);
                } else if self.row > 0 {
                    let line = self.lines.remove(self.row);
                    self.row -= 1;
                    self.col = self.lines[self.row].len();
                    self.lines[self.row].extend(line);
                }
                self.want = self.col;
            }
            Key::Delete => {
                self.leave_history();
                self.delete_forward();
            }
            Key::Up => {
                if self.row > 0 {
                    self.row -= 1;
                    self.col = self.want.min(self.lines[self.row].len());
                } else {
                    self.history_older();
                }
            }
            Key::Down => {
                if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.col = self.want.min(self.lines[self.row].len());
                } else {
                    self.history_newer();
                }
            }
            Key::Interrupt => {
                if self.is_empty() {
                    return Action::Quit;
                }
                self.clear();
                self.browsing = None;
                self.draft = None;
            }
            Key::Eof => {
                if self.is_empty() {
                    return Action::Quit;
                }
                self.delete_forward();
            }
        }
        Action::Edit
    }

    fn delete_forward(&mut self) {
        if self.col < self.lines[self.row].len() {
            self.lines[self.row].remove(self.col);
        } else if self.row + 1 < self.lines.len() {
            let next = self.lines.remove(self.row + 1);
            self.lines[self.row].extend(next);
        }
        self.want = self.col;
    }

    /// Editing a recalled entry makes it the buffer; the saved draft is dropped.
    fn leave_history(&mut self) {
        self.browsing = None;
        self.draft = None;
    }

    fn history_older(&mut self) {
        let next = match self.browsing {
            None if self.history.is_empty() => return,
            None => {
                self.draft = Some(self.text());
                self.history.len() - 1
            }
            Some(0) => return,
            Some(i) => i - 1,
        };
        self.browsing = Some(next);
        let text = self.history[next].clone();
        self.set_text(&text);
        // Land on the first line so repeated Up keeps walking back through the history.
        self.row = 0;
        self.col = self.col.min(self.lines[0].len());
    }

    fn history_newer(&mut self) {
        let Some(i) = self.browsing else { return };
        if i + 1 < self.history.len() {
            self.browsing = Some(i + 1);
            let text = self.history[i + 1].clone();
            self.set_text(&text);
        } else {
            self.browsing = None;
            let draft = self.draft.take().unwrap_or_default();
            self.set_text(&draft);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_text(e: &mut Editor, s: &str) {
        for c in s.chars() {
            e.apply(Key::Char(c));
        }
    }

    #[test]
    fn enter_submits_and_clears() {
        let mut e = Editor::new();
        type_text(&mut e, "hello");
        assert_eq!(e.apply(Key::Enter), Action::Submit("hello".into()));
        assert!(e.is_empty());
    }

    #[test]
    fn newline_key_keeps_both_lines_in_one_message() {
        let mut e = Editor::new();
        type_text(&mut e, "one");
        e.apply(Key::Newline);
        type_text(&mut e, "two");
        assert_eq!(e.lines(), ["one", "two"]);
        assert_eq!(e.apply(Key::Enter), Action::Submit("one\ntwo".into()));
    }

    #[test]
    fn blank_enter_sends_nothing() {
        let mut e = Editor::new();
        assert_eq!(e.apply(Key::Enter), Action::Edit);
        e.apply(Key::Newline);
        assert_eq!(e.apply(Key::Enter), Action::Edit);
        assert!(e.is_empty());
    }

    #[test]
    fn cursor_keys_edit_in_the_middle() {
        let mut e = Editor::new();
        type_text(&mut e, "helo");
        e.apply(Key::Left);
        e.apply(Key::Char('l'));
        assert_eq!(e.text(), "hello");
        e.apply(Key::Home);
        e.apply(Key::Delete);
        assert_eq!(e.text(), "ello");
        e.apply(Key::End);
        e.apply(Key::Backspace);
        assert_eq!(e.text(), "ell");
        assert_eq!(e.cursor(), (0, 3));
    }

    #[test]
    fn backspace_and_delete_join_lines() {
        let mut e = Editor::new();
        type_text(&mut e, "ab");
        e.apply(Key::Newline);
        type_text(&mut e, "cd");
        e.apply(Key::Home);
        e.apply(Key::Backspace);
        assert_eq!(e.lines(), ["abcd"]);
        assert_eq!(e.cursor(), (0, 2));
        e.apply(Key::Newline);
        e.apply(Key::Left);
        e.apply(Key::Delete);
        assert_eq!(e.lines(), ["abcd"]);
    }

    #[test]
    fn left_and_right_cross_line_breaks() {
        let mut e = Editor::new();
        type_text(&mut e, "ab");
        e.apply(Key::Newline);
        type_text(&mut e, "c");
        e.apply(Key::Home);
        e.apply(Key::Left);
        assert_eq!(e.cursor(), (0, 2));
        e.apply(Key::Right);
        assert_eq!(e.cursor(), (1, 0));
    }

    #[test]
    fn up_and_down_move_between_lines_and_keep_the_column() {
        let mut e = Editor::new();
        type_text(&mut e, "abcdef");
        e.apply(Key::Newline);
        type_text(&mut e, "xy");
        e.apply(Key::Newline);
        type_text(&mut e, "123456");
        e.apply(Key::Up);
        assert_eq!(e.cursor(), (1, 2));
        e.apply(Key::Up);
        assert_eq!(
            e.cursor(),
            (0, 6),
            "the wanted column comes back on the longer line"
        );
        e.apply(Key::Left);
        e.apply(Key::Left);
        e.apply(Key::Left);
        e.apply(Key::Left);
        assert_eq!(e.cursor(), (0, 2));
        e.apply(Key::End);
        e.apply(Key::Down);
        assert_eq!(e.cursor(), (1, 2));
        e.apply(Key::End);
        e.apply(Key::Down);
        e.apply(Key::Up);
        assert_eq!(e.cursor().0, 1);
    }

    #[test]
    fn paste_keeps_newlines_and_normalises_line_endings() {
        let mut e = Editor::new();
        e.apply(Key::Paste("a\r\nb\rc\nd".into()));
        assert_eq!(e.lines(), ["a", "b", "c", "d"]);
        assert_eq!(e.cursor(), (3, 1));
        // The paste does not send by itself.
        assert_eq!(e.apply(Key::Enter), Action::Submit("a\nb\nc\nd".into()));
    }

    #[test]
    fn history_walks_back_and_forth_and_restores_the_draft() {
        let mut e = Editor::new();
        for s in ["first", "second"] {
            type_text(&mut e, s);
            e.apply(Key::Enter);
        }
        type_text(&mut e, "draft");
        e.apply(Key::Up);
        assert_eq!(e.text(), "second");
        e.apply(Key::Up);
        assert_eq!(e.text(), "first");
        e.apply(Key::Up);
        assert_eq!(e.text(), "first");
        e.apply(Key::Down);
        assert_eq!(e.text(), "second");
        e.apply(Key::Down);
        assert_eq!(e.text(), "draft");
    }

    #[test]
    fn a_multi_line_history_entry_is_recalled_whole() {
        let mut e = Editor::new();
        e.apply(Key::Paste("a\nb".into()));
        e.apply(Key::Enter);
        e.apply(Key::Up);
        assert_eq!(e.lines(), ["a", "b"]);
        assert_eq!(e.apply(Key::Enter), Action::Submit("a\nb".into()));
        assert_eq!(e.history(), ["a\nb"]);
    }

    #[test]
    fn interrupt_clears_then_quits_and_eof_quits_only_when_empty() {
        let mut e = Editor::new();
        type_text(&mut e, "abc");
        assert_eq!(e.apply(Key::Interrupt), Action::Edit);
        assert!(e.is_empty());
        assert_eq!(e.apply(Key::Interrupt), Action::Quit);
        type_text(&mut e, "ab");
        e.apply(Key::Home);
        assert_eq!(e.apply(Key::Eof), Action::Edit);
        assert_eq!(e.text(), "b");
        e.apply(Key::Backspace);
        e.apply(Key::Delete);
        assert_eq!(e.apply(Key::Eof), Action::Quit);
    }

    #[test]
    fn control_characters_in_typed_text_are_dropped() {
        let mut e = Editor::new();
        e.apply(Key::Paste("a\u{1b}[31mb\tc".into()));
        assert_eq!(e.text(), "a[31mb\tc");
    }
}
