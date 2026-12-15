//! The input line of `prism chat` on a terminal: a small raw-mode editor over crossterm.
//! Enter sends; Shift+Enter, Alt+Enter or Ctrl+J inserts a line break; pasted text keeps its
//! newlines. The editing itself is `prism_core::lineedit` (no terminal in it); this module maps
//! terminal events to its keys and draws one row.
//!
//! The buffer is shown on a single row (a line break appears as `↵`, long text scrolls
//! sideways) so the editor never moves the cursor over what the agent printed meanwhile.
//! Without a terminal on stdin and stdout, the caller reads plain lines instead.

use crossterm::cursor::MoveToColumn;
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{self, Clear, ClearType};
use crossterm::{execute, queue};
use prism_core::lineedit::{Action, Editor, Key};
use std::io::{IsTerminal, Write};

const PROMPT: &str = "> ";
const BREAK: char = '↵';

/// Whether input is a terminal we can edit in (stdin and stdout both).
pub fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// A terminal key as an editing key. Key releases and keys the editor has no use for are `None`.
pub fn key_from_event(e: &KeyEvent) -> Option<Key> {
    if e.kind == KeyEventKind::Release {
        return None;
    }
    let ctrl = e.modifiers.contains(KeyModifiers::CONTROL);
    let alt = e.modifiers.contains(KeyModifiers::ALT);
    let shift = e.modifiers.contains(KeyModifiers::SHIFT);
    Some(match e.code {
        KeyCode::Char(c) if ctrl => match c.to_ascii_lowercase() {
            'j' => Key::Newline,
            'c' => Key::Interrupt,
            'd' => Key::Eof,
            'a' => Key::Home,
            'e' => Key::End,
            _ => return None,
        },
        KeyCode::Char(_) if alt => return None,
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Enter if shift || alt => Key::Newline,
        KeyCode::Enter => Key::Enter,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        KeyCode::Tab => Key::Char('\t'),
        _ => return None,
    })
}

/// What to print and where to put the cursor for `editor`, in a row `width` columns wide:
/// the visible text (after the prompt) and the cursor's column in it.
pub fn row_view(editor: &Editor, width: usize) -> (String, usize) {
    let room = width.saturating_sub(PROMPT.len() + 1).max(1);
    let (crow, ccol) = editor.cursor();
    let lines = editor.lines();
    let mut flat: Vec<char> = Vec::new();
    let mut cursor = 0;
    for (i, l) in lines.iter().enumerate() {
        if i > 0 {
            flat.push(BREAK);
        }
        if i == crow {
            cursor = flat.len() + ccol;
        }
        flat.extend(l.chars());
    }
    let start = (cursor + 1).saturating_sub(room);
    let end = (start + room).min(flat.len());
    let shown: String = flat[start..end]
        .iter()
        .map(|c| if *c == '\t' { ' ' } else { *c })
        .collect();
    (shown, cursor - start)
}

/// Tab after `/attach `: the line with its path completed as far as the folder's entries agree,
/// and the entries to show when there is more than one. `None`: not an `/attach` line.
pub fn complete_attach(typed: &str, base: &std::path::Path) -> Option<(String, Vec<String>)> {
    let rest = typed.strip_prefix("/attach ")?;
    let (names, full) = crate::attach::complete(rest, base);
    let shown = if names.len() > 1 { names } else { Vec::new() };
    Some((format!("/attach {full}"), shown))
}

/// Terminal state while a line is being read: raw mode, bracketed paste and, where the terminal
/// supports it, key disambiguation (needed to tell Shift+Enter from Enter).
struct RawGuard {
    enhanced: bool,
}

impl RawGuard {
    fn enter(enhanced: bool) -> std::io::Result<Self> {
        terminal::enable_raw_mode()?;
        keep_output_processing();
        let mut out = std::io::stdout();
        if enhanced {
            execute!(
                out,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )?;
        }
        execute!(out, EnableBracketedPaste)?;
        Ok(Self { enhanced })
    }
}

impl Drop for RawGuard {
    fn drop(&mut self) {
        let mut out = std::io::stdout();
        let _ = execute!(out, DisableBracketedPaste);
        if self.enhanced {
            let _ = execute!(out, PopKeyboardEnhancementFlags);
        }
        let _ = terminal::disable_raw_mode();
    }
}

/// Raw mode switches off the terminal's `\n` -> `\r\n` translation; the agent's output is printed
/// with plain newlines while a line is being edited, so turn it back on.
#[cfg(unix)]
fn keep_output_processing() {
    // SAFETY: tcgetattr/tcsetattr on stdin's own descriptor with a zeroed termios they fill in.
    unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(0, &mut t) == 0 {
            t.c_oflag |= libc::OPOST | libc::ONLCR;
            libc::tcsetattr(0, libc::TCSANOW, &t);
        }
    }
}

#[cfg(not(unix))]
fn keep_output_processing() {}

/// Puts the terminal back however `chat` ends (the reader thread may be mid-line).
pub struct RestoreOnExit;

impl Drop for RestoreOnExit {
    fn drop(&mut self) {
        let mut out = std::io::stdout();
        let _ = execute!(out, DisableBracketedPaste, PopKeyboardEnhancementFlags);
        let _ = terminal::disable_raw_mode();
    }
}

/// Reads sent messages from the terminal, keeping the history between them.
pub struct Reader {
    editor: Editor,
    enhanced: bool,
}

impl Reader {
    pub fn new() -> Self {
        Self {
            editor: Editor::new(),
            enhanced: terminal::supports_keyboard_enhancement().unwrap_or(false),
        }
    }

    fn draw(&self) -> std::io::Result<()> {
        let width = terminal::size().map_or(80, |(w, _)| w as usize);
        let (text, col) = row_view(&self.editor, width);
        let mut out = std::io::stdout();
        queue!(out, MoveToColumn(0), Clear(ClearType::CurrentLine))?;
        write!(out, "{PROMPT}{text}")?;
        queue!(out, MoveToColumn((PROMPT.len() + col) as u16))?;
        out.flush()
    }

    /// The next message, or `None` when the person quit (Ctrl+D or Ctrl+C on an empty line) or
    /// the terminal went away.
    pub fn read(&mut self) -> Option<String> {
        let _raw = RawGuard::enter(self.enhanced).ok()?;
        self.draw().ok()?;
        loop {
            let key = match event::read().ok()? {
                Event::Key(k) => key_from_event(&k),
                Event::Paste(s) => Some(Key::Paste(s)),
                Event::Resize(..) => {
                    self.draw().ok()?;
                    None
                }
                _ => None,
            };
            let Some(key) = key else { continue };
            if key == Key::Char('\t') {
                let base = std::env::current_dir().unwrap_or_default();
                if let Some((line, shown)) = complete_attach(&self.editor.text(), &base) {
                    if !shown.is_empty() {
                        let mut out = std::io::stdout();
                        let _ = write!(out, "\r\n{}\r\n", shown.join("  "));
                        let _ = out.flush();
                    }
                    self.editor.set_text(&line);
                    self.draw().ok()?;
                    continue;
                }
            }
            match self.editor.apply(key) {
                Action::Edit => self.draw().ok()?,
                Action::Submit(text) => {
                    let mut out = std::io::stdout();
                    let _ = write!(out, "\r\n");
                    let _ = out.flush();
                    return Some(text);
                }
                Action::Quit => {
                    let mut out = std::io::stdout();
                    let _ = write!(out, "\r\n");
                    let _ = out.flush();
                    return None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(code: KeyCode, m: KeyModifiers) -> Option<Key> {
        key_from_event(&KeyEvent::new(code, m))
    }

    #[test]
    fn enter_sends_and_shift_alt_enter_and_ctrl_j_add_a_line() {
        assert_eq!(k(KeyCode::Enter, KeyModifiers::NONE), Some(Key::Enter));
        assert_eq!(k(KeyCode::Enter, KeyModifiers::SHIFT), Some(Key::Newline));
        assert_eq!(k(KeyCode::Enter, KeyModifiers::ALT), Some(Key::Newline));
        assert_eq!(
            k(KeyCode::Char('j'), KeyModifiers::CONTROL),
            Some(Key::Newline)
        );
        assert_eq!(
            k(KeyCode::Char('J'), KeyModifiers::CONTROL),
            Some(Key::Newline)
        );
    }

    #[test]
    fn editing_keys_map_and_releases_and_unknown_keys_are_ignored() {
        assert_eq!(k(KeyCode::Left, KeyModifiers::NONE), Some(Key::Left));
        assert_eq!(
            k(KeyCode::Backspace, KeyModifiers::NONE),
            Some(Key::Backspace)
        );
        assert_eq!(k(KeyCode::Delete, KeyModifiers::NONE), Some(Key::Delete));
        assert_eq!(
            k(KeyCode::Char('A'), KeyModifiers::SHIFT),
            Some(Key::Char('A'))
        );
        assert_eq!(
            k(KeyCode::Char('c'), KeyModifiers::CONTROL),
            Some(Key::Interrupt)
        );
        assert_eq!(k(KeyCode::Char('d'), KeyModifiers::CONTROL), Some(Key::Eof));
        assert_eq!(k(KeyCode::Char('x'), KeyModifiers::ALT), None);
        assert_eq!(k(KeyCode::Char('x'), KeyModifiers::CONTROL), None);
        assert_eq!(k(KeyCode::F(5), KeyModifiers::NONE), None);
        let mut rel = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        rel.kind = KeyEventKind::Release;
        assert_eq!(key_from_event(&rel), None);
    }

    #[test]
    fn a_key_sequence_through_the_mapping_builds_the_expected_buffer() {
        let mut e = Editor::new();
        let keys = [
            KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
        ];
        for ev in &keys {
            e.apply(key_from_event(ev).unwrap());
        }
        assert_eq!(e.lines(), ["hi", "x", "y"]);
        let sent =
            e.apply(key_from_event(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)).unwrap());
        assert_eq!(sent, Action::Submit("hi\nx\ny".into()));
    }

    #[test]
    fn the_row_shows_line_breaks_and_scrolls_to_keep_the_cursor_visible() {
        let mut e = Editor::new();
        e.apply(Key::Paste("ab\ncd".into()));
        assert_eq!(row_view(&e, 40), ("ab↵cd".to_string(), 5));
        e.apply(Key::Up);
        assert_eq!(row_view(&e, 40).1, 2);
        let mut long = Editor::new();
        long.apply(Key::Paste("0123456789abcdef".into()));
        let (shown, col) = row_view(&long, 10); // room for 7 columns
        assert_eq!(shown, "abcdef".to_string());
        assert_eq!(col, 6);
    }

    #[test]
    fn tab_completes_an_attach_path_and_lists_the_choices() {
        let dir = tempfile::tempdir().unwrap();
        for n in ["spec-a.pdf", "spec-b.pdf"] {
            std::fs::write(dir.path().join(n), b"x").unwrap();
        }
        let (line, shown) = complete_attach("/attach sp", dir.path()).unwrap();
        assert_eq!(line, "/attach spec-");
        assert_eq!(shown, ["spec-a.pdf", "spec-b.pdf"]);
        let (line, shown) = complete_attach("/attach spec-a", dir.path()).unwrap();
        assert_eq!(
            (line.as_str(), shown.is_empty()),
            ("/attach spec-a.pdf", true)
        );
        assert!(complete_attach("hello", dir.path()).is_none());
    }
}
