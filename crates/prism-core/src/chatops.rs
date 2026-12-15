//! The actions a chat's messages offer (the long-press / right-click menu and its slash
//! commands): Edit, Resend, Branch from here, Summarize and fork, Summarize and clear, Hand off
//! and Compact. Front-end neutral: the commands as typed, what an edit leaves to replay, the
//! handoff note's call and when the handoff is suggested. The topic files are changed by
//! [`crate::topic_edit::Editor`]; each front end runs the turns.

use crate::backend::{Backend, CallSpec, TurnRequest};
use crate::stream::Event;
use crate::workspace::Workspace;
use anyhow::{bail, Result};
use std::sync::Arc;

/// One action on a message or on the chat, as its slash command names it. Message numbers are
/// from 0 here; people type them from 1, as `/msg:list` shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `/msg:edit N words`: message N says `text` now and runs again from there.
    Edit {
        n: usize,
        text: String,
        later: Option<Later>,
    },
    /// `/msg:resend N`: message N runs again as it is.
    Resend { n: usize, later: Option<Later> },
    /// `/msg:branch N`: a new chat with the conversation up to message N and its answer.
    Branch { n: usize },
    /// `/chat:handoff`: the choice of Compact, Hand off here and Hand off to a new chat.
    Handoff,
    /// `/chat:compact`: the backend shortens the conversation in place.
    Compact,
    /// `/chat:summarize-fork` (= Hand off to a new chat).
    SummarizeFork,
    /// `/chat:summarize-clear` (= Hand off here).
    SummarizeClear,
}

/// What happens to the person's later messages when an earlier one is edited or resent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Later {
    /// Send them again, in order, each after the answer before it (else they are deleted).
    pub replay: bool,
    /// Undo the file changes of the Code turns that are cut.
    pub undo: bool,
}

impl Later {
    /// A card's answer (`delete`, `replay`, with `-undo` when the box was ticked); `None` for
    /// `cancel` or anything else.
    pub fn from_key(key: &str) -> Option<Self> {
        let (word, undo) = match key.strip_suffix("-undo") {
            Some(w) => (w, true),
            None => (key, false),
        };
        match word {
            "delete" => Some(Self {
                replay: false,
                undo,
            }),
            "replay" => Some(Self { replay: true, undo }),
            _ => None,
        }
    }

    /// The word a command carries (`delete`, `replay-undo`, ...).
    pub fn key(&self) -> String {
        let word = if self.replay { "replay" } else { "delete" };
        if self.undo {
            format!("{word}-undo")
        } else {
            word.to_string()
        }
    }
}

/// A message number as typed: `last`, or a number from 1 (`None`: not a number of a message).
fn number(word: &str, last: Option<usize>) -> Option<usize> {
    if word == "last" {
        return last;
    }
    word.parse::<usize>()
        .ok()
        .filter(|n| *n >= 1)
        .map(|n| n - 1)
}

/// The action a typed line names (`None`: not one of these commands). `last` is the number (from
/// 0) of the topic's last message. `Err` carries the `messages.md` key of what was wrong.
pub fn parse(line: &str, last: Option<usize>) -> Option<Result<Action, &'static str>> {
    let line = line.trim();
    let (name, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let rest = rest.trim_start();
    let message = |rest: &str| -> Result<(usize, Option<Later>, String), &'static str> {
        let (word, more) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let n = number(word, last).ok_or("rewind_no_message")?;
        let more = more.trim_start();
        // A choice made on the card rides in front of the words: `later=replay-undo`.
        let (later, text) = match more.strip_prefix("later=") {
            Some(r) => {
                let (k, t) = r.split_once(char::is_whitespace).unwrap_or((r, ""));
                (Later::from_key(k), t.trim_start())
            }
            None => (None, more),
        };
        Ok((n, later, text.to_string()))
    };
    Some(match name {
        "/msg:edit" => message(rest).and_then(|(n, later, text)| {
            if text.trim().is_empty() {
                Err("rewind_no_text")
            } else {
                Ok(Action::Edit { n, text, later })
            }
        }),
        "/msg:resend" => message(rest).map(|(n, later, _)| Action::Resend { n, later }),
        "/msg:branch" => message(rest).map(|(n, _, _)| Action::Branch { n }),
        "/chat:handoff" => Ok(Action::Handoff),
        "/chat:compact" => Ok(Action::Compact),
        "/chat:summarize-fork" => Ok(Action::SummarizeFork),
        "/chat:summarize-clear" => Ok(Action::SummarizeClear),
        _ => return None,
    })
}

/// "1 message" / "3 messages", for the lines of `messages.md`.
pub fn messages_word(n: usize) -> (&'static str, &'static str) {
    if n == 1 {
        ("message", "it")
    } else {
        ("messages", "them")
    }
}

/// The handoff is due: the context passed 60% of the window and it was not offered since the
/// last compaction. The share of the window used, in percent.
pub fn handoff_due(tokens: u64, window: u64, offered: bool) -> Option<u64> {
    if offered || window == 0 {
        return None;
    }
    let pct = tokens * 100 / window;
    (pct >= crate::compaction::CHAT_HANDOFF_PERCENT).then_some(pct)
}

/// "200k", "1M": a window as people read it.
pub fn window_words(tokens: u64) -> String {
    if tokens >= 1_000_000 && tokens.is_multiple_of(1_000_000) {
        format!("{}M", tokens / 1_000_000)
    } else if tokens >= 1000 {
        format!("{}k", (tokens + 500) / 1000)
    } else {
        tokens.to_string()
    }
}

/// An undone Code turn: its id and the files that went back.
pub type Undone = (String, Vec<String>);

/// What an Edit or a Resend of message `n` finds before it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewind {
    /// The words to run (an Edit keeps the files the old message had).
    pub text: String,
    /// The person's messages after it (`last` is the topic's last message).
    pub mine_after: usize,
    /// Code turns among the ones cut whose files can still be put back.
    pub undoable: usize,
}

/// Look at message `n` of `chat`'s `topic` for an Edit (`new` words) or a Resend (`None`).
/// `None` when there is no such message.
pub fn rewind_plan(
    ws: &Workspace,
    ed: &crate::topic_edit::Editor,
    chat: &str,
    topic: &str,
    n: usize,
    last: usize,
    new: Option<&str>,
) -> Option<Rewind> {
    let (old, _) = ed.turn(chat, topic, n)?;
    let text = match new {
        Some(new) => {
            let (files, _) = crate::modes::split_attachments(Some(ws), &old);
            crate::modes::with_attachments(Some(ws), &files, new)
        }
        None => old,
    };
    let mine_after = (n + 1..=last)
        .filter(|i| {
            ed.turn(chat, topic, *i)
                .is_some_and(|(u, _)| !u.trim().is_empty())
        })
        .count();
    let undoable = (n..=last)
        .filter_map(|i| ed.turn(chat, topic, i)?.1?.checkpoint)
        .filter(|c| crate::checkpoint::can_undo(&ws.root, chat, c))
        .count();
    Some(Rewind {
        text,
        mine_after,
        undoable,
    })
}

/// The person's messages a Replay sends again, in order (the cut's first one is the one rerun).
pub fn replay_list(cut: &crate::topic_edit::Cut) -> std::collections::VecDeque<String> {
    cut.dropped
        .iter()
        .skip(1)
        .map(|(u, _)| u.clone())
        .filter(|u| !u.trim().is_empty())
        .collect()
}

/// Undo the Code turns a cut removed, newest first (each turn's files go back to how the one
/// before left them). What each undo says, and the turn and its files when it was undone.
pub fn undo_cut(
    ws: &Workspace,
    mode_key: &str,
    chat: &str,
    cut: &crate::topic_edit::Cut,
) -> Vec<(String, Option<Undone>)> {
    cut.dropped
        .iter()
        .rev()
        .filter_map(|(_, meta)| meta.as_ref()?.checkpoint.clone())
        .filter(|cp| crate::checkpoint::can_undo(&ws.root, chat, cp))
        .map(|cp| crate::modes::undo_turn(ws, mode_key, Some(&cp)))
        .collect()
}

/// The session a chat starts after a rewind or a branch: continue `from` up to its message
/// (Claude: `--resume --resume-session-at --fork-session`) when it ran on `backend`; `None`
/// when it starts fresh (another backend, no message id, or a harness that cannot fork: pi has
/// no session, agy can only continue a conversation in place).
pub fn fork_spec(spec: &mut CallSpec, from: &crate::topics::ForkFrom, backend: &str) -> bool {
    if (!from.backend.is_empty() && from.backend != backend)
        || from.session.is_empty()
        || backend != "claude"
    {
        return false;
    }
    spec.resume = Some(from.session.clone());
    spec.resume_at = (!from.at.is_empty()).then(|| from.at.clone());
    spec.fork_session = true;
    true
}

/// What a new conversation in a topic is handed first, when it cannot continue the earlier
/// session (another model, a session that is gone, a rewind): the topic's latest turns, as many
/// as fit in a tenth of the model's context `window` (1,000 to 8,000 tokens), and where the older
/// ones are. `None` when nothing was answered yet.
pub fn earlier_messages(
    ws: &Workspace,
    chat: &str,
    topic: &str,
    window: u64,
    switched: bool,
) -> Option<String> {
    let tokens = if window == 0 {
        4_000
    } else {
        (window / 10).clamp(1_000, 8_000)
    };
    let (recent, older) = crate::topic_edit::recent_turns(ws, chat, topic, (tokens * 4) as usize);
    if recent.is_empty() {
        return None;
    }
    let path = crate::topics::topic_file_rel(chat, topic);
    Some(crate::templates::text(
        Some(ws),
        "earlier-messages",
        &[
            ("recent", recent.as_str()),
            ("path", if older { path.as_str() } else { "" }),
            ("switched", if switched { "yes" } else { "" }),
        ],
    ))
}

/// The prompt that asks the chat's model for a handoff note. `history` is the topic file to read
/// for a model whose session does not carry the conversation (pi); `None` when it does.
pub fn note_prompt(ws: &Workspace, history: Option<&str>) -> String {
    crate::templates::text(
        Some(ws),
        "handoff-note",
        &[("history", history.unwrap_or(""))],
    )
}

/// The call that writes the note: the chat session's own spec (same model, tools and system
/// prompt, so a warm cache is read), continuing `session` under a new id (the chat's own session
/// stays as it was) when there is one.
pub fn note_spec(mut spec: CallSpec, session: Option<&str>) -> CallSpec {
    spec.resume = session.map(String::from);
    spec.resume_at = None;
    spec.fork_session = session.is_some();
    spec.meta.partial_text = false;
    spec.meta.label = Some("handoff note".into());
    spec
}

/// Run the note's call and return the note (the answer's text).
pub fn write_note(backend: &Arc<dyn Backend>, spec: CallSpec, prompt: String) -> Result<String> {
    let turn = backend.start_turn(&TurnRequest { spec, prompt })?;
    let mut texts: Vec<String> = Vec::new();
    let mut failed: Option<String> = None;
    for e in turn.events {
        match e {
            Event::Text { text } if !text.trim().is_empty() => texts.push(text),
            Event::Error { message } => failed = Some(message),
            Event::Done(d) if d.is_error => {
                failed.get_or_insert_with(|| {
                    if d.result.is_empty() {
                        "the model answered with an error".into()
                    } else {
                        d.result.clone()
                    }
                });
            }
            _ => {}
        }
    }
    // The last text is the note (a model may say something before it reads a file).
    match texts.pop() {
        Some(note) => Ok(note.trim().to_string()),
        None => bail!(failed.unwrap_or_else(|| "the model wrote nothing".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_commands_read_numbers_from_one_and_the_card_choice() {
        assert_eq!(
            parse("/msg:edit 2 new words", Some(4)),
            Some(Ok(Action::Edit {
                n: 1,
                text: "new words".into(),
                later: None
            }))
        );
        assert_eq!(
            parse("/msg:resend last", Some(4)),
            Some(Ok(Action::Resend { n: 4, later: None }))
        );
        assert_eq!(
            parse("/msg:resend 1 later=replay-undo", Some(4)),
            Some(Ok(Action::Resend {
                n: 0,
                later: Some(Later {
                    replay: true,
                    undo: true
                })
            }))
        );
        assert_eq!(
            parse("/msg:edit 1 later=delete hi there", Some(2)),
            Some(Ok(Action::Edit {
                n: 0,
                text: "hi there".into(),
                later: Some(Later {
                    replay: false,
                    undo: false
                })
            }))
        );
        assert_eq!(parse("/msg:edit 2", Some(4)), Some(Err("rewind_no_text")));
        assert_eq!(
            parse("/msg:branch zero", Some(4)),
            Some(Err("rewind_no_message"))
        );
        assert_eq!(parse("/chat:handoff", None), Some(Ok(Action::Handoff)));
        assert_eq!(parse("/msg:list", None), None);
        assert_eq!(Later::from_key("cancel"), None);
    }

    #[test]
    fn the_handoff_is_due_once_past_sixty_percent() {
        assert_eq!(handoff_due(119_000, 200_000, false), None);
        assert_eq!(handoff_due(120_000, 200_000, false), Some(60));
        assert_eq!(handoff_due(150_000, 200_000, true), None);
        assert_eq!(window_words(200_000), "200k");
        assert_eq!(window_words(1_000_000), "1M");
        assert_eq!(window_words(131_072), "131k");
    }
}
