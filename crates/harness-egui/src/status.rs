//! The owner's colour rule, in one place: done is green, in progress is yellow (amber in dark),
//! failed or blocked is red, queued or idle is grey. "Needs you" is its own solid badge, never
//! just a colour (HS-10, HS-11). Every status also has an icon and a word.

use crate::icons::Icon;
use crate::theme::{StatusColors, Tokens};
use harness_core::board::{Card, Color, Status};
use harness_core::dashboard::{Colour, Reason, State};

pub fn colors(t: &Tokens, c: Color) -> StatusColors {
    match c {
        Color::Green => t.ok,
        Color::Yellow => t.running,
        Color::Red => t.error,
        Color::Grey => t.waiting,
    }
}

/// A card's colours: waiting for approval is Needs you, so red; otherwise the board colour.
pub fn card_colors(t: &Tokens, c: &Card) -> StatusColors {
    if c.waiting_for_human {
        t.error
    } else {
        colors(t, c.color)
    }
}

pub fn dash_colors(t: &Tokens, c: Colour) -> StatusColors {
    match c {
        Colour::Green => t.ok,
        Colour::Yellow => t.running,
        Colour::NeedsYou => t.error,
        Colour::Red => t.error,
        Colour::Grey => t.waiting,
    }
}

pub fn status_icon(s: Status, waiting_for_human: bool) -> Icon {
    match s {
        Status::Done => Icon::CheckCircle,
        Status::Failed => Icon::Error,
        Status::Queued => Icon::Pause,
        Status::InProgress if waiting_for_human => Icon::Person,
        Status::InProgress => Icon::Running,
    }
}

/// The word on a card: what the task is doing, in plain words.
pub fn card_word(c: &Card) -> String {
    match c.status {
        Status::Done => "Done".into(),
        Status::InProgress if c.waiting_for_human => "Waiting for you".into(),
        Status::InProgress => harness_core::words::step(&c.state).to_string(),
        Status::Failed if c.state == "blocked" => "Blocked".into(),
        Status::Failed => "Failed".into(),
        Status::Queued => "Not started".into(),
    }
}

pub fn state_word(s: State) -> &'static str {
    match s {
        State::NeedsYou => "Needs you",
        State::Failed => "Failed",
        State::Running => "Running",
        State::Idle => "Idle",
        State::Done => "Done",
        State::Unknown => "Unknown",
    }
}

pub fn state_icon(s: State) -> Icon {
    match s {
        State::NeedsYou => Icon::Person,
        State::Failed => Icon::Error,
        State::Running => Icon::Running,
        State::Idle => Icon::Pause,
        State::Done => Icon::CheckCircle,
        State::Unknown => Icon::Info,
    }
}

/// What the badge says for a Needs-you reason.
pub fn reason_word(r: Reason) -> &'static str {
    match r {
        Reason::Approval => "Approval",
        Reason::SignIn => "Sign in",
        Reason::ConnectionLost => "Reconnect",
        Reason::Guard => "Guard stopped it",
        Reason::BlockedQuestion => "Answer",
    }
}

pub fn reason_icon(r: Reason) -> Icon {
    match r {
        Reason::Approval => Icon::Person,
        Reason::SignIn => Icon::Lock,
        Reason::ConnectionLost => Icon::LinkOff,
        Reason::Guard => Icon::Shield,
        Reason::BlockedQuestion => Icon::ChatBubble,
    }
}

/// The headings of a board's columns, in its column order.
pub fn board_titles(b: &harness_core::board::Board) -> Vec<String> {
    let ids: Vec<String> = b.columns.iter().map(|c| c.id.clone()).collect();
    let kinds: Vec<String> = b.columns.iter().map(|c| c.kind.clone()).collect();
    column_titles(&ids, &kinds)
}

/// Column headings in sentence case: the plain step word, or the id made readable. Two columns
/// that would read the same fall back to the readable id so every heading is unique.
pub fn column_titles(ids: &[String], kinds: &[String]) -> Vec<String> {
    let readable = |id: &str| {
        let spaced = id.replace(['-', '_'], " ");
        let mut c = spaced.chars();
        c.next()
            .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
            .unwrap_or_default()
    };
    let plain: Vec<String> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| match id.as_str() {
            "todo" => "To do".to_string(),
            "blocked" => "Blocked".to_string(),
            "done" => "Done".to_string(),
            // The column where the person decides is named for the person (HS-20).
            _ if kinds.get(i).is_some_and(|k| k == "human") => "Waiting for you".to_string(),
            other => {
                let w = harness_core::words::step(other);
                if w == other {
                    readable(other)
                } else {
                    w.to_string()
                }
            }
        })
        .collect();
    plain
        .iter()
        .enumerate()
        .map(|(i, w)| {
            if plain.iter().filter(|o| *o == w).count() > 1 {
                readable(&ids[i])
            } else {
                w.clone()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_titles_are_plain_and_unique() {
        let ids: Vec<String> = [
            "todo", "red", "green", "review", "redteam", "approve", "done",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let kinds: Vec<String> = ids
            .iter()
            .map(|i| if i == "approve" { "human" } else { "agent" }.to_string())
            .collect();
        let t = column_titles(&ids, &kinds);
        assert_eq!(t[0], "To do");
        assert_eq!(t[1], "Writing tests");
        assert_eq!(t[2], "Making it pass");
        // "review" and "redteam" are both "Reviewing": the ids keep them apart.
        assert_eq!(t[3], "Review");
        assert_eq!(t[4], "Redteam");
        assert_eq!(t[5], "Waiting for you");
    }
}
