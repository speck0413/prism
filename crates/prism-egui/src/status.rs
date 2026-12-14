//! The owner's colour rule, in one place: done is green, in progress is yellow (amber in dark),
//! failed is red, idle is grey. "Needs you" is its own solid badge, never just a colour (HS-10,
//! HS-11). Every status also has an icon and a word.

use crate::icons::Icon;
use crate::theme::{StatusColors, Tokens};
use prism_core::dashboard::{Colour, Reason, State};

pub fn dash_colors(t: &Tokens, c: Colour) -> StatusColors {
    match c {
        Colour::Green => t.ok,
        Colour::Yellow => t.running,
        Colour::NeedsYou => t.error,
        Colour::Red => t.error,
        Colour::Grey => t.waiting,
        // Held by a usage limit: the kit's purple.
        Colour::Purple => t.usage,
    }
}

pub fn state_word(s: State) -> &'static str {
    match s {
        State::NeedsYou => "Needs you",
        State::Failed => "Failed",
        State::Running => "Running",
        State::Held => "Held by a usage limit",
        State::Idle => "Idle",
        State::Unknown => "Unknown",
        State::Missing => "Folder not found",
    }
}

pub fn state_icon(s: State) -> Icon {
    match s {
        State::NeedsYou => Icon::Person,
        State::Failed => Icon::Error,
        State::Running => Icon::Running,
        State::Held => Icon::Hourglass,
        State::Idle => Icon::Idle,
        State::Unknown => Icon::Info,
        State::Missing => Icon::Warning,
    }
}

/// What the badge says for a Needs-you reason: what happened. The card's button says what to do
/// ("Sign in", "Reconnect", "Choose next step"), so the two never repeat each other.
pub fn reason_word(r: Reason) -> &'static str {
    match r {
        Reason::SignIn => "Signed out",
        Reason::ConnectionLost => "Connection lost",
        Reason::Choose => "Run stopped",
    }
}

pub fn reason_icon(r: Reason) -> Icon {
    match r {
        Reason::SignIn => Icon::Lock,
        Reason::ConnectionLost => Icon::LinkOff,
        Reason::Choose => Icon::Person,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_by_a_usage_limit_is_the_kits_purple_with_a_word_and_an_icon() {
        let t = crate::theme::tokens(egui::Theme::Light);
        assert_eq!(dash_colors(t, Colour::Purple), t.usage);
        assert_eq!(state_word(State::Held), "Held by a usage limit");
        assert_eq!(state_icon(State::Held), Icon::Hourglass);
        assert_ne!(t.usage.fg, t.error.fg);
        assert_ne!(t.usage.fg, t.running.fg);
    }
}
