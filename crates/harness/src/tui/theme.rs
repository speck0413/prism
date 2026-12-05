//! PRISM's colour tokens for the terminal: truecolor with the token hex exactly, xterm-256 and
//! the 16 named colours as fallbacks. Every colour the TUI draws comes from here, by token.
//!
//! The terminal's own background stays (`Color::Reset`) for surface-app; only bars, selection and
//! chips are painted.

use ratatui::style::{Color, Modifier, Style};

/// How many colours the terminal can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    True,
    Ansi256,
    Ansi16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tok {
    /// Bars: tab row, status bar, input.
    Paper,
    /// Selected row and pressed tab.
    Selected,
    Text,
    Secondary,
    Hairline,
    Accent,
    Primary,
    /// Yellow: running and in progress. Needs you is red (Error) with a marker and a reason.
    NeedsYou,
    ErrorSolid,
    OnError,
    Waiting,
    Usage,
    Ok,
    Error,
}

/// (hex, xterm-256 index, 16-colour name) of a token in one mode.
type Def = (u32, u8, Color);

fn def(t: Tok, m: Mode) -> Def {
    use Color::*;
    let dark = m == Mode::Dark;
    macro_rules! pick {
        ($d:expr, $l:expr) => {
            if dark {
                $d
            } else {
                $l
            }
        };
    }
    match t {
        Tok::Paper => pick!((0x1C1F25, 234, Black), (0xFFFFFF, 231, White)),
        Tok::Selected => pick!((0x26365C, 238, Blue), (0xDCE6FB, 189, Cyan)),
        Tok::Text => pick!((0xE6E9EF, 255, White), (0x1B1F27, 234, Black)),
        Tok::Secondary => pick!((0xA3ACBA, 145, Gray), (0x586172, 241, DarkGray)),
        Tok::Hairline => pick!((0x2E333D, 237, DarkGray), (0xE1E4EA, 254, Gray)),
        Tok::Accent => pick!((0x8FB0FF, 111, LightBlue), (0x1D49B3, 25, Blue)),
        Tok::Primary => pick!((0x3564DB, 62, Blue), (0x2458D3, 26, Blue)),
        Tok::NeedsYou => pick!((0xFFC66B, 221, Yellow), (0x8A4B00, 94, Yellow)),
        Tok::ErrorSolid => pick!((0xE5594B, 167, Red), (0xB3261E, 124, Red)),
        Tok::OnError => pick!((0x1F0503, 233, Black), (0xFFFFFF, 231, White)),
        Tok::Waiting => pick!((0xB4BCC9, 250, Gray), (0x4A5362, 240, DarkGray)),
        Tok::Usage => pick!((0xC9AEFF, 183, Magenta), (0x6B35C2, 61, Magenta)),
        Tok::Ok => pick!((0x6FD9A4, 79, Green), (0x17693F, 23, Green)),
        Tok::Error => pick!((0xFF9A8D, 210, LightRed), (0xB3261E, 124, Red)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub depth: Depth,
    pub mode: Mode,
}

impl Theme {
    #[cfg(test)]
    pub fn new(depth: Depth, mode: Mode) -> Self {
        Self { depth, mode }
    }

    /// From `COLORTERM`/`TERM` (depth) and `HARNESS_THEME` or `COLORFGBG` (mode).
    pub fn detect() -> Self {
        let get = |k: &str| std::env::var(k).ok();
        Self::from_env(
            get("COLORTERM").as_deref(),
            get("TERM").as_deref(),
            get("HARNESS_THEME").as_deref(),
            get("COLORFGBG").as_deref(),
        )
    }

    pub fn from_env(
        colorterm: Option<&str>,
        term: Option<&str>,
        theme: Option<&str>,
        colorfgbg: Option<&str>,
    ) -> Self {
        let depth = if matches!(colorterm, Some("truecolor" | "24bit")) {
            Depth::True
        } else if term.is_some_and(|t| t.contains("256")) {
            Depth::Ansi256
        } else {
            Depth::Ansi16
        };
        let light_bg = colorfgbg
            .and_then(|v| v.rsplit(';').next())
            .and_then(|b| b.parse::<u8>().ok())
            .is_some_and(|b| b == 7 || b == 15);
        let mode = match theme {
            Some("light") => Mode::Light,
            Some("dark") => Mode::Dark,
            _ if light_bg => Mode::Light,
            _ => Mode::Dark,
        };
        Self { depth, mode }
    }

    pub fn toggle_mode(&mut self) {
        self.mode = match self.mode {
            Mode::Dark => Mode::Light,
            Mode::Light => Mode::Dark,
        };
    }

    pub fn c(&self, t: Tok) -> Color {
        let (hex, idx, named) = def(t, self.mode);
        match self.depth {
            Depth::True => Color::Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8),
            Depth::Ansi256 => Color::Indexed(idx),
            Depth::Ansi16 => named,
        }
    }

    pub fn fg(&self, t: Tok) -> Style {
        Style::default().fg(self.c(t))
    }

    pub fn bold(&self, t: Tok) -> Style {
        self.fg(t).add_modifier(Modifier::BOLD)
    }

    pub fn on(&self, fg: Tok, bg: Tok) -> Style {
        Style::default().fg(self.c(fg)).bg(self.c(bg))
    }

    /// Plain text on the terminal's own background.
    pub fn text(&self) -> Style {
        self.fg(Tok::Text)
    }

    pub fn dim(&self) -> Style {
        self.fg(Tok::Secondary)
    }

    pub fn selected(&self) -> Style {
        self.on(Tok::Text, Tok::Selected)
    }

    /// The reverse-video attention chip: on-solid text on the needs-you solid.
    pub fn chip(&self) -> Style {
        self.on(Tok::OnError, Tok::ErrorSolid)
            .add_modifier(Modifier::BOLD)
    }

    pub fn primary_chip(&self) -> Style {
        Style::default()
            .fg(Color::Rgb(255, 255, 255))
            .bg(self.c(Tok::Primary))
            .add_modifier(Modifier::BOLD)
    }
}

/// The status vocabulary: glyph, plain word, token. Glyphs are plain Unicode; the word always
/// goes with them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    NeedsYou,
    Done,
    Running,
    Failed,
    Idle,
}

impl Look {
    pub fn glyph(self) -> &'static str {
        match self {
            Look::NeedsYou => "!",
            Look::Done => "✓",
            Look::Running => "◐",
            Look::Failed => "✕",
            Look::Idle => "○",
        }
    }

    pub fn tok(self) -> Tok {
        match self {
            Look::Running => Tok::NeedsYou,
            Look::Done => Tok::Ok,
            Look::Failed | Look::NeedsYou => Tok::Error,
            Look::Idle => Tok::Waiting,
        }
    }

    /// The solid colour for the left edge `▌`.
    pub fn edge(self) -> Tok {
        match self {
            Look::NeedsYou | Look::Failed => Tok::ErrorSolid,
            other => other.tok(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_and_mode_come_from_the_environment() {
        let t = Theme::from_env(Some("truecolor"), Some("xterm"), None, None);
        assert_eq!(t, Theme::new(Depth::True, Mode::Dark));
        let t = Theme::from_env(None, Some("xterm-256color"), None, Some("0;15"));
        assert_eq!(t, Theme::new(Depth::Ansi256, Mode::Light));
        let t = Theme::from_env(Some("24bit"), None, Some("dark"), Some("0;15"));
        assert_eq!(t, Theme::new(Depth::True, Mode::Dark));
        let t = Theme::from_env(None, Some("linux"), Some("light"), None);
        assert_eq!(t, Theme::new(Depth::Ansi16, Mode::Light));
    }

    #[test]
    fn a_token_has_the_exact_hex_then_the_256_index_then_a_named_colour() {
        let dark = |d| Theme::new(d, Mode::Dark);
        assert_eq!(
            dark(Depth::True).c(Tok::NeedsYou),
            Color::Rgb(0xFF, 0xC6, 0x6B)
        );
        assert_eq!(dark(Depth::Ansi256).c(Tok::NeedsYou), Color::Indexed(221));
        assert_eq!(dark(Depth::Ansi16).c(Tok::Ok), Color::Green);
        let light = Theme::new(Depth::True, Mode::Light);
        assert_eq!(light.c(Tok::Error), Color::Rgb(0xB3, 0x26, 0x1E));
    }
}
