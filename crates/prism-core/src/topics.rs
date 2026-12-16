//! Topics in a long-running chat. Behind `[topics] enabled`; see DESIGN.md, "Topics".
//!
//! Every thread is also a plain text file (`.prism/chats/<chat>/topics/<thread>.md`: its label,
//! the files it touched, then the turns as text), kept up to date as the thread runs. Importing a
//! topic gives the agent access to such files, never their text: one short line says where they
//! are and to search them when the user refers to something not in the current thread. The files
//! sit in `.prism/`, which the agent can read and never write.
//!
//! A chat keeps an index (`.prism/chats/<chat>/index.json`): its threads, each one a session of
//! the backend (Claude Code or pi) with a label, the files it touched, the user's messages, its
//! size and when it was last used. A [`Detector`] says whether the next message carries on the
//! thread's subject; only a changed subject, with enough context behind it to cost something, is
//! offered a new thread. No model writes a summary; the files are the history.
//!
//! The words a person reads are in `prompts/messages.md` (`topic_*`), the words a model reads in
//! `prompts/topic-*.md`. [`Topics`] does no terminal or process work: it takes lines and says what
//! to print and what the chat must do ([`Reply`]).

use crate::config::TopicsConfig;
use crate::templates;
use crate::workspace::Workspace;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Write;
pub(crate) const TURN_MARK: &str = "\n=====\n";
use std::path::PathBuf;

mod merge;

pub(crate) const MAX_MESSAGES: usize = 30;
pub(crate) const MAX_MESSAGE_CHARS: usize = 4000;
const MAX_FILES: usize = 60;
const LABEL_WORDS: usize = 6;
const LABEL_CHARS: usize = 80;
/// The one-line system prompts of the small-model calls (the task is in `prompts/topic-*.md`).
pub(crate) const JUDGE_SYSTEM: &str = "Answer with one word.";
/// The system line of Auto's router call.
pub(crate) const ROUTER_SYSTEM: &str = "Answer with one line.";
const LABEL_SYSTEM: &str = "Answer with the label only.";
const BRIEF_SYSTEM: &str = "Answer with the brief only.";

/// One thread of a chat: a backend session with a subject.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Thread {
    pub id: String,
    /// The backend's session id (empty until its first turn finished).
    pub session: String,
    pub backend: String,
    pub label: String,
    /// The thread this one branched from (`/back` returns to it).
    pub parent: Option<String>,
    /// Topics linked to this one (the one it branched from, and the ones branched from it).
    pub related: Vec<String>,
    /// One to three lines on what the topic is about overall, kept up to date as it grows.
    pub brief: String,
    /// How many messages the topic had when the brief was last written.
    pub brief_at: usize,
    /// Messages the user has sent in this topic, ever.
    pub turns: usize,
    pub files: Vec<String>,
    /// Files the agent changed in this topic (its edit and write tool calls), as the calls named
    /// them, oldest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
    /// The user's messages in this thread, as written (the most recent ones).
    pub messages: Vec<String>,
    /// Unix seconds of the last finished turn.
    pub last_used: u64,
    /// Approximate context of the last turn (input, cache reads and cache writes).
    pub tokens: u64,
    /// Estimate: the last turn is younger than `[topics] warm_secs`.
    pub cache_warm: bool,
    /// Messages were moved into this topic from elsewhere: its session never saw them, so its
    /// own file is named in the access line (they reach the agent by search, not by replay).
    pub moved_in: bool,
    /// Where the topic's next session starts when it has none yet: a fork of this session at
    /// this message (Branch from here, an Edit or a Resend of an earlier message).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fork_from: Option<ForkFrom>,
    /// Text for the agent that rides with the topic's next message (a handoff note), once.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub seed: String,
    /// The handoff was suggested for this session and not taken: not again until the
    /// conversation is compacted (or handed off).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub handoff_offered: bool,
}

/// A session and one of its assistant messages: a new session continues it up to there, under
/// its own id (the old one stays as it was).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ForkFrom {
    pub session: String,
    /// The backend that ran `session` (only that backend can continue it).
    #[serde(default)]
    pub backend: String,
    /// The backend's id of the assistant message to stop at; empty: the whole session.
    #[serde(default)]
    pub at: String,
}

/// A chat's threads. Topics belong to this chat only: a new chat starts a new index.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Index {
    pub chat: String,
    /// What the chat is called: its first topic's label.
    pub name: String,
    pub current: String,
    pub threads: Vec<Thread>,
    /// Topics of other chats the user imported (`<chat>/<thread>`): searchable, like this chat's
    /// own. Nothing of another chat is known without it.
    pub imported: Vec<String>,
    /// The latest messages from a holder's inbox that are in this record, by
    /// [`crate::detached::Paths::inbox_id`]: saved with the message, so a holder killed before it
    /// noted one as taken does not have it shown again.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inbox: Vec<String>,
    /// The inbox message being written into its topic file just now (cleared by the save after
    /// that write): a holder killed in between may or may not have written it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recording: Option<Recording>,
}

/// An inbox message on its way into a topic file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Recording {
    /// Its [`crate::detached::Paths::inbox_id`].
    pub id: String,
    pub topic: String,
    /// The topic file's turns before it: one more means it was written.
    pub before: usize,
}

/// How many of the latest inbox messages a record remembers.
const MAX_INBOX: usize = 64;

/// The file a tool call changes: Claude Code's Edit, MultiEdit, Write and NotebookEdit, and pi's
/// edit and write (as the call names it). `None` for a call that changes no file.
pub fn changed_path(tool: &str, input: &serde_json::Value) -> Option<String> {
    let t = tool.to_ascii_lowercase();
    if !matches!(t.as_str(), "edit" | "multiedit" | "write" | "notebookedit") {
        return None;
    }
    ["file_path", "notebook_path", "path"]
        .iter()
        .find_map(|k| input.get(*k).and_then(|v| v.as_str()))
        .filter(|p| !p.is_empty())
        .map(str::to_string)
}

pub(crate) fn chats_dir(ws: &Workspace) -> PathBuf {
    ws.dir().join("chats")
}

/// A chat id no chat of the workspace has yet (two chats started in the same second differ).
pub(crate) fn new_chat_id(ws: &Workspace) -> String {
    let base = format!("c{}-{}", now(), std::process::id());
    let mut id = base.clone();
    let mut n = 1;
    while chats_dir(ws).join(&id).exists() {
        n += 1;
        id = format!("{base}-{n}");
    }
    id
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Index {
    pub fn path(ws: &Workspace, chat: &str) -> PathBuf {
        chats_dir(ws).join(chat).join("index.json")
    }

    /// A fresh chat with one empty thread.
    pub fn fresh(chat: &str, backend: &str, session: &str) -> Self {
        Self {
            chat: chat.into(),
            name: String::new(),
            current: "t1".into(),
            threads: vec![Thread {
                id: "t1".into(),
                session: session.into(),
                backend: backend.into(),
                ..Thread::default()
            }],
            imported: Vec::new(),
            ..Self::default()
        }
    }

    /// The chat's index. `None` when it has none or it cannot be read just now. One that reads but
    /// does not parse (cut short, edited) is copied aside and made again from the chat's topic
    /// files, with a note in the chat that says so, so the chat never drops out of the lists.
    pub fn load(ws: &Workspace, chat: &str) -> Option<Self> {
        let text = std::fs::read_to_string(Self::path(ws, chat)).ok()?;
        match serde_json::from_str(&text) {
            Ok(i) => Some(i),
            Err(_) => Self::rebuild(ws, chat).ok(),
        }
    }

    fn rebuild(ws: &Workspace, chat: &str) -> Result<Self> {
        let path = Self::path(ws, chat);
        let _held = lock_chats(ws, &[chat])?;
        // Another program may have made it again while this one waited for the lock.
        let text = crate::statefile::read_text(&path)?.unwrap_or_default();
        if let Ok(i) = serde_json::from_str(&text) {
            return Ok(i);
        }
        let copy = crate::statefile::keep_copy(&path)?;
        let dir = chats_dir(ws).join(chat).join("topics");
        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "md"))
            .collect();
        // t1, t2, ..., t10 in the order they were made.
        files.sort_by_key(|p| {
            let s = p
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            (s.len(), s)
        });
        let mut idx = Index::fresh(chat, "", "");
        idx.threads.clear();
        for f in &files {
            let text = crate::statefile::read_text(f)?.unwrap_or_default();
            let (head, body) = text.split_once(TURN_MARK).unwrap_or(("", &text));
            let blocks = crate::topic_edit::parse_blocks(body);
            let mut messages: Vec<String> = blocks
                .iter()
                .filter_map(|b| match b {
                    crate::topic_edit::Block::Turn { user, .. } if !user.is_empty() => {
                        Some(user.chars().take(MAX_MESSAGE_CHARS).collect())
                    }
                    _ => None,
                })
                .collect();
            let turns = blocks
                .iter()
                .filter(|b| matches!(b, crate::topic_edit::Block::Turn { .. }))
                .count();
            let extra = messages.len().saturating_sub(MAX_MESSAGES);
            messages.drain(..extra);
            let last_used = std::fs::metadata(f)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            idx.threads.push(Thread {
                id: f
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                label: head
                    .lines()
                    .next()
                    .and_then(|l| l.strip_prefix("# "))
                    .unwrap_or_default()
                    .to_string(),
                messages,
                turns,
                last_used,
                ..Thread::default()
            });
        }
        if idx.threads.is_empty() {
            idx = Index::fresh(chat, "", "");
        }
        idx.current = idx.threads[0].id.clone();
        idx.name = idx.threads[0].label.clone();
        // The note goes in the first topic, where the person sees it.
        let note = templates::message(
            Some(ws),
            "chat_index_rebuilt",
            &[("copy", &copy.display().to_string())],
        );
        let t = idx.threads[0].clone();
        let file = topic_file(ws, chat, &t.id);
        let old = crate::statefile::read_text(&file)?.unwrap_or_default();
        let body = old.split_once(TURN_MARK).map_or("", |(_, b)| b);
        crate::statefile::write(
            &file,
            format!("{}{body}\n## note\n{note}\n", header(chat, &t)).as_bytes(),
        )?;
        idx.save(ws)?;
        Ok(idx)
    }

    pub fn save(&self, ws: &Workspace) -> Result<()> {
        let path = Self::path(ws, &self.chat);
        std::fs::create_dir_all(path.parent().context("no folder")?)?;
        let _held = lock_chats(ws, &[&self.chat])?;
        crate::statefile::write(&path, serde_json::to_string_pretty(self)?.as_bytes())?;
        Ok(())
    }

    /// Every chat of the workspace, most recently used first.
    pub fn all(ws: &Workspace) -> Vec<Index> {
        let mut out: Vec<Index> = std::fs::read_dir(chats_dir(ws))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Self::load(ws, e.file_name().to_str()?))
            .collect();
        out.sort_by_key(|i| std::cmp::Reverse(i.last_used()));
        out
    }

    /// The chat that has a thread running this session (what `--resume` finds).
    pub fn find_by_session(ws: &Workspace, session: &str) -> Option<Index> {
        Self::all(ws)
            .into_iter()
            .find(|i| i.threads.iter().any(|t| t.session == session))
    }

    pub fn last_used(&self) -> u64 {
        self.threads.iter().map(|t| t.last_used).max().unwrap_or(0)
    }

    pub fn thread(&self, id: &str) -> Option<&Thread> {
        self.threads.iter().find(|t| t.id == id)
    }

    pub fn current(&self) -> &Thread {
        self.thread(&self.current)
            .or(self.threads.first())
            .expect("an index always has a thread")
    }

    fn current_mut(&mut self) -> &mut Thread {
        let at = self
            .threads
            .iter()
            .position(|t| t.id == self.current)
            .unwrap_or(0);
        &mut self.threads[at]
    }

    /// What the chat is called to a person: its first topic.
    pub fn name(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        let first = self.threads.iter().find(|t| !t.label.is_empty());
        first.map_or_else(|| self.chat.clone(), |t| t.label.clone())
    }

    /// Start a thread below the current one and make it current.
    pub fn branch(&mut self, label: &str, backend: &str) -> String {
        let next = self
            .threads
            .iter()
            .filter_map(|t| t.id.strip_prefix('t')?.parse::<usize>().ok())
            .max()
            .unwrap_or(0)
            + 1;
        let id = format!("t{next}");
        let parent = self.current.clone();
        if let Some(p) = self.threads.iter_mut().find(|t| t.id == parent) {
            p.related.push(id.clone());
        }
        self.threads.push(Thread {
            id: id.clone(),
            backend: backend.into(),
            label: label.into(),
            related: vec![parent.clone()],
            parent: Some(parent),
            ..Thread::default()
        });
        self.current = id.clone();
        id
    }

    /// Record the user's message in the current thread; the first one names an unnamed thread.
    fn record_message(&mut self, text: &str, label: impl FnOnce() -> String) {
        let unnamed = self.current().label.is_empty();
        let name = unnamed.then(label);
        let t = self.current_mut();
        if let Some(n) = name {
            t.label = n;
        }
        t.turns += 1;
        t.messages
            .push(text.chars().take(MAX_MESSAGE_CHARS).collect());
        let extra = t.messages.len().saturating_sub(MAX_MESSAGES);
        t.messages.drain(..extra);
    }
}

/// A label with no model: the first sentence of the message, a few words long, never ending on
/// a filler word or a half-number ("Recommend an audio mixer for a" -> "Recommend an audio mixer").
pub fn label_from(message: &str) -> String {
    let line = message.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    // A sentence ends at . ? ! before a space or the end ("src/auth.rs" is not an end).
    let chars: Vec<char> = line.chars().collect();
    let end = (0..chars.len())
        .find(|&i| {
            matches!(chars[i], '.' | '?' | '!')
                && chars.get(i + 1).is_none_or(|c| c.is_whitespace())
        })
        .unwrap_or(chars.len());
    let sentence: String = chars[..end].iter().collect();
    let sentence = sentence.trim_end_matches([',', ':', ';']).trim();
    let mut label: Vec<&str> = sentence.split_whitespace().take(LABEL_WORDS).collect();
    let cut = sentence.split_whitespace().count() > label.len();
    if cut {
        while let Some(w) = label.last() {
            let bare = w
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase();
            let filler = bare.len() <= 1
                || STOP.contains(&bare.as_str())
                || bare.chars().all(|c| c.is_ascii_digit());
            if filler && label.len() > 2 {
                label.pop();
            } else {
                break;
            }
        }
    }
    let label = label
        .join(" ")
        .trim_end_matches([',', ':', ';', '-'])
        .to_string();
    label.chars().take(LABEL_CHARS).collect()
}

// ---- detection ----------------------------------------------------------------------------

const STOP: &[&str] = &[
    // Two-letter fillers: without them "at" or "or" counted as a subject word.
    "am", "an", "as", "at", "be", "by", "do", "if", "in", "is", "it", "me", "my", "no", "of", "ok",
    "on", "or", "so", "to", "up", "we", "about", "after", "again", "also", "and", "any", "are",
    "because", "before", "being", "but", "can", "could", "did", "does", "doing", "done", "for",
    "from", "get", "got", "had", "has", "have", "her", "here", "him", "his", "how", "into", "its",
    "just", "let", "like", "make", "more", "need", "not", "now", "one", "only", "other", "our",
    "out", "please", "really", "say", "see", "she", "should", "some", "still", "than", "that",
    "the", "their", "them", "then", "there", "these", "they", "this", "those", "too", "very",
    "was", "want", "were", "what", "when", "where", "which", "while", "who", "why", "will", "with",
    "would", "yes", "you", "your", "yours",
];

/// The subject words of a text: lowercase, two letters or more, no filler, a plural `s` dropped,
/// in order of first appearance.
fn ordered_words(text: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .map(str::to_lowercase)
        .filter(|w| {
            w.chars().count() >= 2
                && !STOP.contains(&w.as_str())
                && !w.chars().all(|c| c.is_ascii_digit())
        })
        .map(|w| match w.strip_suffix('s') {
            Some(stem) if w.len() >= 3 && !w.ends_with("ss") && !w.ends_with("us") => {
                stem.to_string()
            }
            _ => w,
        })
        .filter(|w| seen.insert(w.clone()))
        .collect()
}

fn words(text: &str) -> BTreeSet<String> {
    ordered_words(text).into_iter().collect()
}

/// Things in a message that look like file paths.
fn paths(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| "\"'`()[],;:<>".contains(c))
                .trim_start_matches("./")
                .to_string()
        })
        .filter(|w| !w.contains("://") && w.len() > 2)
        .filter(|w| {
            w.contains('/')
                || w.rsplit_once('.').is_some_and(|(stem, ext)| {
                    !stem.is_empty()
                        && (1..=5).contains(&ext.len())
                        && ext.chars().all(|c| c.is_ascii_alphanumeric())
                        && ext.chars().any(|c| c.is_ascii_alphabetic())
                })
        })
        .collect()
}

fn same_file(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim_end_matches('/'), b.trim_end_matches('/'));
    a == b || a.ends_with(&format!("/{b}")) || b.ends_with(&format!("/{a}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The message carries on the thread's subject.
    Same,
    /// It starts a different subject.
    Changed,
    /// The detector cannot tell.
    Unsure,
}

/// What a detector sees: the new message and the thread it would go to.
pub struct Observation<'a> {
    pub message: &'a str,
    pub thread: &'a Thread,
    pub now: u64,
}

/// Decides whether a message is still about the thread's subject. The default is
/// [`Overlap`]; another one (a classifier) can replace it without touching the rest.
pub trait Detector: Send {
    fn detect(&self, o: &Observation) -> Verdict;
}

/// Asked only when the detector is unsure, and only when one is configured. `None` = no answer.
pub trait Judge: Send {
    fn judge(&self, label: &str, recent: &[String], message: &str) -> Option<Verdict>;
}

/// The default detector: no model, no cost. Paths the message names against the files the thread
/// touched, subject words against the label and the last messages, the idle gap and the size.
pub struct Overlap {
    pub min_tokens: u64,
    pub idle_secs: u64,
}

impl Detector for Overlap {
    fn detect(&self, o: &Observation) -> Verdict {
        let t = o.thread;
        if t.tokens < self.min_tokens || t.messages.is_empty() {
            return Verdict::Same;
        }
        let named = paths(o.message);
        if named
            .iter()
            .any(|p| t.files.iter().any(|f| same_file(p, f)))
        {
            return Verdict::Same;
        }
        let subject = words(o.message);
        if subject.len() < 3 && named.is_empty() {
            return Verdict::Same;
        }
        let mut known = words(&t.label);
        for m in t.messages.iter().rev().take(3) {
            known.extend(words(m));
        }
        let shared = subject.intersection(&known).count();
        if !subject.is_empty() && shared * 5 >= subject.len() * 2 {
            return Verdict::Same;
        }
        let idle = o.now.saturating_sub(t.last_used) >= self.idle_secs;
        let new_files = !named.is_empty() && !t.files.is_empty();
        if shared == 0 && (subject.len() >= 4 || new_files || idle) {
            Verdict::Changed
        } else {
            Verdict::Unsure
        }
    }
}

/// The detector's verdict, with the judge asked when it is unsure. Without a judge, unsure
/// means carry on.
pub fn decide(det: &dyn Detector, judge: Option<&dyn Judge>, o: &Observation) -> Verdict {
    match det.detect(o) {
        Verdict::Unsure => {
            let recent: Vec<String> = o.thread.messages.iter().rev().take(3).cloned().collect();
            judge
                .and_then(|j| j.judge(&o.thread.label, &recent, o.message))
                .unwrap_or(Verdict::Unsure)
        }
        v => v,
    }
}

/// How long a helper command may take before it counts as no answer.
const HELPER_SECS: u64 = 20;

/// Run `c` with `input` on stdin; its trimmed stdout when it succeeded in time. Offline, missing
/// or slow means `None`, and the caller falls back to the rules.
fn run_with_input(c: std::process::Command, input: &str, dir: &std::path::Path) -> Option<String> {
    run_timed(c, input, dir, std::time::Duration::from_secs(HELPER_SECS))
}

fn run_timed(
    mut c: std::process::Command,
    input: &str,
    dir: &std::path::Path,
    timeout: std::time::Duration,
) -> Option<String> {
    let mut child = c
        .current_dir(dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let input = input.to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    let pid = child.id();
    std::thread::spawn(move || {
        // A full pipe can block just as long as waiting for an answer.
        let sent = stdin.write_all(input.as_bytes());
        drop(stdin);
        let output = child.wait_with_output();
        let _ = tx.send(sent.and(output));
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(out)) if out.status.success() => {
            Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
        }
        Ok(_) => None,
        Err(_) => {
            kill_pid(pid);
            None
        }
    }
}

#[cfg(unix)]
fn kill_pid(pid: u32) {
    let _ = std::process::Command::new("kill")
        .arg(pid.to_string())
        .output();
}

#[cfg(not(unix))]
fn kill_pid(pid: u32) {
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .output();
}

fn helper_command(
    bin: &str,
    system: &str,
    dir: &std::path::Path,
    format: &str,
) -> std::process::Command {
    let mut c = std::process::Command::new(bin);
    crate::childenv::scrub(&mut c);
    c.args([
        "-p",
        "--model",
        "haiku",
        "--tools",
        "",
        "--system-prompt",
        system,
    ])
    .args(["--setting-sources", "", "--disable-slash-commands"])
    .args(["--strict-mcp-config", "--no-session-persistence"])
    .args(["--output-format", format])
    .envs(crate::claude::helper_env(dir));
    c
}

/// One small-model call with the fewest flags that work (measured: about $0.0002 cold, $0.00003
/// cached, 1-2 s; plain `claude -p` costs 23 times as much): no tools, no settings, no slash
/// commands, no MCP, nothing saved. `None` when there is no Claude, no login or no network.
fn claude_oneshot(system: &str, input: &str, dir: &std::path::Path) -> Option<String> {
    let bin = crate::claude::cli::resolve("latest").ok()?;
    let c = helper_command(&bin, system, dir, "text");
    run_with_input(c, input, dir)
}

/// [`claude_oneshot`] that also says what the call cost: its JSON result's `result` and
/// `total_cost_usd` (a plain-text answer counts as free).
fn claude_oneshot_priced(
    system: &str,
    input: &str,
    dir: &std::path::Path,
) -> Option<(String, f64)> {
    let bin = crate::claude::cli::resolve("latest").ok()?;
    let c = helper_command(&bin, system, dir, "json");
    let out = run_with_input(c, input, dir)?;
    match serde_json::from_str::<serde_json::Value>(&out) {
        Ok(v) if v["result"].is_string() => Some((
            v["result"].as_str().unwrap_or_default().to_string(),
            v["total_cost_usd"].as_f64().unwrap_or(0.0),
        )),
        _ => Some((out, 0.0)),
    }
}

/// [`run_command`] with what the call cost (a shell command counts as free).
pub(crate) fn run_command_priced(
    cmd: &str,
    system: &str,
    input: &str,
    dir: &std::path::Path,
) -> Option<(String, f64)> {
    if cmd == "claude" || cmd == "auto" {
        return claude_oneshot_priced(system, input, dir);
    }
    run_command(cmd, system, input, dir).map(|s| (s, 0.0))
}

/// Run what `[topics] judge|brief|label` names: `claude` (or `auto`) is the minimal one-shot call,
/// anything else a shell command that reads the prompt on stdin.
pub(crate) fn run_command(
    cmd: &str,
    system: &str,
    input: &str,
    dir: &std::path::Path,
) -> Option<String> {
    if cmd == "claude" || cmd == "auto" {
        return claude_oneshot(system, input, dir);
    }
    #[cfg(unix)]
    let mut c = std::process::Command::new("sh");
    #[cfg(unix)]
    c.arg("-c").arg(cmd);
    #[cfg(not(unix))]
    let mut c = std::process::Command::new("cmd");
    #[cfg(not(unix))]
    c.arg("/C").arg(cmd);
    crate::childenv::scrub(&mut c);
    run_with_input(c, input, dir)
}

/// A judge whose answer was given already (Auto's router rated `changed`).
struct Preset(bool);

impl Judge for Preset {
    fn judge(&self, _: &str, _: &[String], _: &str) -> Option<Verdict> {
        Some(if self.0 {
            Verdict::Changed
        } else {
            Verdict::Same
        })
    }
}

/// A judge that asks the configured command (`[topics] judge`).
pub struct CommandJudge {
    pub ws: Workspace,
    pub cmd: String,
}

impl Judge for CommandJudge {
    fn judge(&self, label: &str, recent: &[String], message: &str) -> Option<Verdict> {
        let prompt = templates::text(
            Some(&self.ws),
            "topic-judge",
            &[
                ("label", label),
                ("recent", &recent.join("\n")),
                ("message", message),
            ],
        );
        let said = run_command(&self.cmd, JUDGE_SYSTEM, &prompt, &self.ws.root)?
            .lines()
            .last()?
            .to_uppercase();
        if said.contains("CHANGED") {
            Some(Verdict::Changed)
        } else if said.contains("SAME") {
            Some(Verdict::Same)
        } else {
            None
        }
    }
}

// ---- cost ---------------------------------------------------------------------------------

/// Dollars to send one more turn on a thread of `tokens`: a warm cache reads at a tenth of the
/// input price, a cold one writes at twice it (Claude Code writes the one-hour cache).
pub fn carry_cost(cfg: &TopicsConfig, tokens: u64, warm: bool) -> f64 {
    tokens_cost(tokens, cfg.input_usd_per_mtok, warm)
}

/// Dollars to send `tokens` of context at `usd_per_mtok` of input: a warm cache reads at a tenth
/// of the price, a cold one (a new model, a new session) writes at the one-hour tier, twice it.
pub fn tokens_cost(tokens: u64, usd_per_mtok: f64, warm: bool) -> f64 {
    tokens as f64 / 1e6
        * usd_per_mtok
        * if warm {
            0.1
        } else {
            crate::autoroute::WRITE_1H
        }
}

/// Dollars to send the first turn of a new thread.
pub fn fresh_cost(cfg: &TopicsConfig) -> f64 {
    cfg.base_tokens as f64 / 1e6 * cfg.input_usd_per_mtok * crate::autoroute::WRITE_1H
}

// ---- topic files ----------------------------------------------------------------------------

/// The workspace-relative path of a thread's transcript file (what the agent is told).
/// The backend session the chat's last holder that no longer runs had (from its state, where the
/// holder keeps it from the start of each turn), when no thread of the chat has it already.
fn held_session(ws: &Workspace, index: &Index) -> Option<String> {
    let cfg = crate::detached::settings(ws);
    crate::detached::list(ws)
        .into_iter()
        .filter(|s| s.chat == index.chat && !s.session_id.is_empty())
        .filter(|s| s.status.is_over() || s.is_gone(&cfg))
        .max_by_key(|s| s.updated)
        .map(|s| s.session_id)
        .filter(|sid| !index.threads.iter().any(|t| &t.session == sid))
}

pub fn topic_file_rel(chat: &str, thread: &str) -> String {
    format!(".prism/chats/{chat}/topics/{thread}.md")
}

thread_local! {
    static HELD: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The per-chat locks of a read-modify-write of chat indexes, released when dropped.
pub(crate) struct ChatLocks(Vec<(PathBuf, std::fs::File)>);

impl Drop for ChatLocks {
    fn drop(&mut self) {
        for (path, file) in self.0.drain(..) {
            let _ = file.unlock();
            HELD.with_borrow_mut(|h| h.retain(|p| *p != path));
        }
    }
}

/// Take the exclusive lock of each of `chats` (an OS file lock beside the chat's index, released
/// when its process dies), so that a window's topic edit and a running holder's save never
/// interleave their read-modify-write of one index, in this process or across processes. Chats
/// are taken in name order, so two callers cannot wait on each other; one this thread already
/// holds is skipped, so an edit may call another. A chat with no folder yet has nothing to lock.
pub(crate) fn lock_chats(ws: &Workspace, chats: &[&str]) -> Result<ChatLocks> {
    let mut names: Vec<&str> = chats.to_vec();
    names.sort_unstable();
    names.dedup();
    let mut held = ChatLocks(Vec::new());
    for chat in names {
        let dir = chats_dir(ws).join(chat);
        let path = dir.join("index.json.lock");
        if !dir.is_dir() || HELD.with_borrow(|h| h.contains(&path)) {
            continue;
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .with_context(|| format!("locking chat {chat}"))?;
        file.lock()
            .with_context(|| format!("locking chat {chat}"))?;
        HELD.with_borrow_mut(|h| h.push(path.clone()));
        held.0.push((path, file));
    }
    Ok(held)
}

pub(crate) fn topic_file(ws: &Workspace, chat: &str, thread: &str) -> PathBuf {
    chats_dir(ws)
        .join(chat)
        .join("topics")
        .join(format!("{thread}.md"))
}

pub(crate) fn header(chat: &str, t: &Thread) -> String {
    let files = if t.files.is_empty() {
        "none yet".to_string()
    } else {
        t.files.join(", ")
    };
    let brief = if t.brief.is_empty() {
        String::new()
    } else {
        format!("brief: {}\n", t.brief.replace('\n', " / "))
    };
    format!(
        "# {}\nchat: {chat}\n{brief}files touched: {files}{TURN_MARK}",
        t.label
    )
}

/// Add turns (`who` is `user` or `assistant`, then the text) to the thread's file and refresh its
/// header (label, files). Plain text only: no tool calls or results. A file that exists but cannot
/// be read is an error and is left as it is: writing the turn alone would replace the whole
/// conversation.
fn write_turns(ws: &Workspace, chat: &str, t: &Thread, turns: &[(String, String)]) -> Result<()> {
    let path = topic_file(ws, chat, &t.id);
    // The read and the write of the file under the chat's lock, as every edit of it is. A file
    // that cannot be read is never rewritten as if it were empty.
    let _held = lock_chats(ws, &[chat])?;
    let old = crate::statefile::read_text(&path)?.unwrap_or_default();
    let body = old.split_once(TURN_MARK).map_or("", |(_, b)| b);
    let mut out = format!("{}{body}", header(chat, t));
    for (who, text) in turns {
        if !text.trim().is_empty() {
            out.push_str(&format!("\n## {who}\n{}\n", text.trim_end()));
        }
    }
    crate::statefile::write(&path, out.as_bytes())
}

/// Replace the file at `path` whole (see [`crate::statefile::write`]: a temp file of this
/// writer's own, synced, then renamed over it).
#[allow(dead_code)]
pub(crate) fn write_whole(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    crate::statefile::write(path, bytes).map_err(|e| std::io::Error::other(format!("{e:#}")))
}

/// A topic's brief: the `[topics] brief` command's answer when one is set and answers, else the
/// topic's top keywords.
pub(crate) fn make_brief(ws: &Workspace, cfg: &TopicsConfig, t: &Thread) -> String {
    let mut brief = String::new();
    if !cfg.brief.is_empty() {
        let recent: Vec<String> = t.messages.iter().rev().take(8).rev().cloned().collect();
        let prompt = templates::text(
            Some(ws),
            "topic-brief",
            &[
                ("label", &t.label),
                ("previous", &t.brief),
                ("messages", &recent.join("\n")),
            ],
        );
        if let Some(out) = run_command(&cfg.brief, BRIEF_SYSTEM, &prompt, &ws.root) {
            let lines: Vec<&str> = out
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .take(3)
                .collect();
            brief = lines.join("\n");
        }
    }
    if brief.is_empty() {
        brief = keyword_brief(t);
    }
    brief
}

/// The most frequent subject words of a topic, as a brief when no model writes one.
fn keyword_brief(t: &Thread) -> String {
    let mut count: std::collections::BTreeMap<String, usize> = Default::default();
    for text in std::iter::once(&t.label).chain(t.messages.iter()) {
        for w in ordered_words(text) {
            *count.entry(w).or_default() += 1;
        }
    }
    let mut by: Vec<(String, usize)> = count.into_iter().collect();
    by.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let top: Vec<String> = by.into_iter().take(6).map(|(w, _)| w).collect();
    let line = format!("{}: {}", t.label, top.join(", "));
    line.chars().take(160).collect()
}

// ---- the chat's side ------------------------------------------------------------------------

/// What the chat does besides printing.
#[derive(Debug, Clone, PartialEq)]
pub enum Switch {
    /// A new session, no resume.
    Fresh,
    /// Resume this session.
    Resume(String),
}

#[derive(Debug, Default, PartialEq)]
pub struct Reply {
    /// Lines to show.
    pub say: Vec<String>,
    pub switch: Option<Switch>,
    /// A message to send (after the switch).
    pub send: Option<String>,
    /// A line for the agent that rides with the user's next message.
    pub attach: Option<String>,
    /// A line that was not an answer; handle it as a new input.
    pub again: Option<String>,
    /// What the user typed, for a front end that shows the message (`send` may carry a line for the
    /// agent in front of it).
    pub shown: Option<String>,
    /// The live session must restart (resuming) so its sandbox sees the new set of readable chats.
    pub restart: bool,
    /// The offer as one line of text, for a front end without a card (`prism chat`); a window
    /// shows [`Topics::card`] instead.
    pub ask: Option<String>,
    /// The offer's question without the keys that answer it, for a front end with buttons (the
    /// answers are [`Topics::offer_choices`]).
    pub question: Option<String>,
    /// Lines a line-mode chat prints and a window leaves out ("[topic: ...]", "This chat is
    /// called ..."): the window shows the topic in its selector and its chat list (C-03).
    pub quiet: Vec<String>,
    /// The topic the message went to, when one was sent (a window draws a divider on a change).
    pub topic: Option<String>,
}

/// The offer as a small multiple-choice card: what the windows show while a message waits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Card {
    /// One plain line of why ("This looks like a different subject from ...").
    pub why: String,
    /// The message that waits (not sent yet).
    pub message: String,
    /// The current topic's label.
    pub current: String,
    /// The existing topic the message seems to belong to: `(id, label)`.
    pub matched: Option<(String, String)>,
    /// A name for a new topic, from the message.
    pub suggested: String,
    /// This chat's topics a new one can bring along, related ones ticked; also the "Other
    /// topic..." list.
    pub topics: Vec<CardTopic>,
    /// The cost difference, as a small hint.
    pub hint: String,
    /// The suggestion Enter takes: move to `matched` when there is one, else keep.
    pub default_move: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CardTopic {
    pub id: String,
    pub label: String,
    pub brief: String,
    pub related: bool,
}

/// What the person picked on the card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CardChoice {
    /// Keep the message in the current topic.
    Keep,
    /// Send it to this existing topic (by id).
    Move(String),
    /// Start a topic with this name, bringing these topics' briefs along (ids).
    New { name: String, bring: Vec<String> },
}

/// The card as a form: which line is chosen, the new name, what to bring. Front ends keep one
/// while the card waits and draw [`CardForm::rows`].
#[derive(Debug, Clone)]
pub struct CardForm {
    /// Which card this is (a new offer starts afresh).
    pub key: String,
    pub sel: usize,
    pub name: String,
    pub bring: std::collections::BTreeSet<String>,
    /// The "Other topic..." pick (a topic id).
    pub other: Option<String>,
}

/// One line of the card, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum CardRow {
    Keep,
    Move(String, String),
    New,
    BringAll,
    Bring(String, String, String),
    Other,
}

impl CardForm {
    pub fn new(c: &Card) -> Self {
        Self {
            key: format!("{}|{}", c.why, c.suggested),
            sel: if c.default_move { 1 } else { 0 },
            name: c.suggested.clone(),
            bring: c
                .topics
                .iter()
                .filter(|t| t.related)
                .map(|t| t.id.clone())
                .collect(),
            other: None,
        }
    }

    /// The lines: keep, move (when a topic matched), new with its bring-along checklist, other
    /// topic.
    pub fn rows(&self, c: &Card) -> Vec<CardRow> {
        let mut v = vec![CardRow::Keep];
        if let Some((id, label)) = &c.matched {
            v.push(CardRow::Move(id.clone(), label.clone()));
        }
        v.push(CardRow::New);
        // The checklist goes with the new topic: ticking a line chooses it.
        if !c.topics.is_empty() {
            v.push(CardRow::BringAll);
            for t in &c.topics {
                v.push(CardRow::Bring(
                    t.id.clone(),
                    t.label.clone(),
                    t.brief.clone(),
                ));
            }
        }
        if Self::others(c).next().is_some() {
            v.push(CardRow::Other);
        }
        v
    }

    /// Topics "Other topic..." offers: not the current one, not the matched one.
    pub fn others(c: &Card) -> impl Iterator<Item = &CardTopic> {
        c.topics.iter().filter(move |t| {
            t.label != c.current && c.matched.as_ref().is_none_or(|(id, _)| *id != t.id)
        })
    }

    /// The choice the chosen line means.
    pub fn choice(&self, row: &CardRow) -> Option<CardChoice> {
        Some(match row {
            CardRow::Keep => CardChoice::Keep,
            CardRow::Move(id, _) => CardChoice::Move(id.clone()),
            CardRow::New | CardRow::BringAll | CardRow::Bring(..) => CardChoice::New {
                name: self.name.trim().to_string(),
                bring: self.bring.iter().cloned().collect(),
            },
            CardRow::Other => CardChoice::Move(self.other.clone()?),
        })
    }
}

impl CardForm {
    /// The card's key: a new offer starts a new form.
    pub fn key_of(c: &Card) -> String {
        format!("{}|{}", c.why, c.suggested)
    }

    /// Row positions of the numbered lines (keep, move, new, other), in order.
    pub fn numbered(rows: &[CardRow]) -> Vec<usize> {
        rows.iter()
            .enumerate()
            .filter(|(_, r)| !matches!(r, CardRow::Bring(..) | CardRow::BringAll))
            .map(|(i, _)| i)
            .collect()
    }

    /// Space on the chosen line: tick a topic, or all / none.
    pub fn toggle(&mut self, c: &Card) {
        let rows = self.rows(c);
        match rows.get(self.sel) {
            Some(CardRow::Bring(id, ..)) => {
                if !self.bring.remove(id) {
                    self.bring.insert(id.clone());
                }
            }
            Some(CardRow::BringAll) => {
                if self.bring.len() == c.topics.len() {
                    self.bring.clear();
                } else {
                    self.bring = c.topics.iter().map(|t| t.id.clone()).collect();
                }
            }
            _ => {}
        }
    }

    /// The choice of the chosen line.
    pub fn chosen(&self, c: &Card) -> Option<CardChoice> {
        let rows = self.rows(c);
        self.choice(rows.get(self.sel.min(rows.len().saturating_sub(1)))?)
    }
}

/// A topic that can be made searchable: `<chat>/<thread>`.
type Ref = String;

#[derive(Debug)]
enum Then {
    NewThread(String),
    Attach,
}

#[derive(Debug)]
enum Pending {
    /// The message looks like a new subject.
    Offer(String),
    /// The message looks like it belongs to this other, existing topic.
    Route {
        text: String,
        target: String,
    },
    Pick {
        entries: Vec<Ref>,
        then: Then,
    },
}

pub struct Topics {
    ws: Workspace,
    cfg: TopicsConfig,
    backend: String,
    pub index: Index,
    /// The index as it was last read or written here: what another program changed on disk
    /// since is kept when this one saves (see `merge.rs`).
    base: Index,
    pending: Option<Pending>,
    /// Lines the next reply starts with (the chat got its name).
    notes: Vec<String>,
    offered: bool,
    /// The topic the user chose in the selector; `None` is Auto (the router decides).
    pinned: Option<String>,
    detector: Box<dyn Detector>,
    judge: Option<Box<dyn Judge>>,
    /// The judge's answer for the next message, already given by Auto's router.
    preset: Option<bool>,
    /// The access line each thread's session last got: a changed one rides again, so the agent
    /// always knows the topics it may search ("we talked about ..." needs no `@`).
    told: std::collections::BTreeMap<String, String>,
    /// Turns that could not be written to their topic's file yet (thread id, who, text): the next
    /// write of that topic adds them first, so a file that is held for a moment loses nothing.
    unsaved: Vec<(String, String, String)>,
    /// The inbox message being handled (see [`Self::set_inbox`]), and the one of the message that
    /// waits for the person's answer to an offer.
    inbox: Option<String>,
    inbox_held: Option<String>,
}

fn k(tokens: u64) -> String {
    ((tokens + 500) / 1000).to_string()
}

/// Dollars without the sign (the message has it): the shared formatter's precision.
fn usd(v: f64) -> String {
    crate::text::usd(v).replace('$', "")
}

impl Topics {
    /// Open the chat's index: the chat that holds `resume`'s session, or a new chat (and a new
    /// index) when there is none.
    pub fn open(
        ws: &Workspace,
        cfg: &TopicsConfig,
        backend: &str,
        resume: Option<&str>,
    ) -> Result<Self> {
        let index = match resume.and_then(|s| Index::find_by_session(ws, s)) {
            Some(i) => i,
            None => {
                let chat = new_chat_id(ws);
                Index::fresh(&chat, backend, resume.unwrap_or(""))
            }
        };
        index.save(ws)?;
        Ok(Self::from_index(ws, cfg, backend, index))
    }

    /// A chat record made for a conversation that has no messages here yet (a chat recovered
    /// after an update) gets that conversation's turns, so its messages are numbered and can be
    /// edited, sent again and branched. Each turn can be continued from its last message of the
    /// session. Does nothing when the thread already has messages.
    pub fn seed(&mut self, turns: &[(String, String, String)], at: u64) {
        if turns.is_empty() || !self.index.current().messages.is_empty() {
            return;
        }
        let session = self.index.current().session.clone();
        let backend = self.backend.clone();
        // No small-model call for each turn of an old conversation.
        let brief = std::mem::take(&mut self.cfg.brief);
        for (user, answer, msg) in turns {
            self.record(user);
            let meta = crate::topic_edit::TurnMeta {
                asked: at,
                at,
                session: session.clone(),
                backend: backend.clone(),
                msg: msg.clone(),
                ..Default::default()
            };
            self.turn_done_with(&session, 0, &[], answer, &meta);
        }
        self.cfg.brief = brief;
        self.notes.clear();
        self.record_turn(&session, &backend, &[]);
    }

    /// Fill a saved chat whose record has no messages (its holder died before the record filled)
    /// from Claude's transcript of the thread's session. A thread whose first turn never finished
    /// has no session in the record yet (it is kept when a turn ends), but its holder knew it from
    /// the start of that turn: the session of the chat's last holder that is no longer running is
    /// taken then, and the messages recorded before the holder died come back from the transcript
    /// with their answers. True when it got messages.
    pub fn seed_from_transcript(ws: &Workspace, cfg: &TopicsConfig, chat: &str) -> bool {
        let Some(mut index) = Index::load(ws, chat) else {
            return false;
        };
        let t = index.current();
        // A branch starts from a fork of another session: not a first turn of its own.
        let first_turn = t.session.is_empty() && t.fork_from.is_none();
        if !first_turn && (!t.messages.is_empty() || t.session.is_empty()) {
            return false;
        }
        let session = if first_turn {
            match held_session(ws, &index) {
                Some(s) => s,
                None => return false,
            }
        } else {
            t.session.clone()
        };
        let backend = t.backend.clone();
        let (turns, at) =
            crate::claude::transcript::load(&crate::claude::transcript::config_dirs(), &session);
        let turns: Vec<_> = turns
            .into_iter()
            .map(|x| (x.user, x.answer, x.msg))
            .collect();
        if turns.is_empty() {
            return false;
        }
        if first_turn {
            // What was recorded of the unfinished turn is in the transcript too: taken from there.
            let th = index.current_mut();
            th.session = session;
            th.messages.clear();
            th.turns = 0;
            let _ = std::fs::remove_file(topic_file(ws, chat, &th.id));
        }
        let mut topics = Self::from_index(ws, cfg, &backend, index);
        topics.seed(&turns, at);
        !topics.index.current().messages.is_empty()
    }

    fn from_index(ws: &Workspace, cfg: &TopicsConfig, backend: &str, index: Index) -> Self {
        let judge: Option<Box<dyn Judge>> =
            (!cfg.judge.is_empty() && cfg.judge != "off").then(|| {
                Box::new(CommandJudge {
                    ws: ws.clone(),
                    cmd: cfg.judge.clone(),
                }) as Box<dyn Judge>
            });
        Self {
            ws: ws.clone(),
            cfg: cfg.clone(),
            backend: backend.into(),
            // What is on disk: `index` may carry changes not saved yet (a seeded record).
            base: Index::load(ws, &index.chat).unwrap_or_else(|| index.clone()),
            index,
            pending: None,
            notes: Vec::new(),
            offered: false,
            pinned: None,
            detector: Box::new(Overlap {
                min_tokens: cfg.min_tokens,
                idle_secs: cfg.idle_secs,
            }),
            judge,
            preset: None,
            told: Default::default(),
            unsaved: Vec::new(),
            inbox: None,
            inbox_held: None,
        }
    }

    /// Open the saved chat `chat` (the chat list of a window); `None` when it has no index.
    pub fn open_chat(
        ws: &Workspace,
        cfg: &TopicsConfig,
        backend: &str,
        chat: &str,
    ) -> Option<Self> {
        Some(Self::from_index(ws, cfg, backend, Index::load(ws, chat)?))
    }

    /// The turns of the current thread's file, oldest first: `(true, text)` for the person,
    /// `(false, text)` for the answer. For showing a reopened chat.
    pub fn transcript(&self) -> Vec<(bool, String)> {
        self.blocks()
            .into_iter()
            .flat_map(|b| match b {
                crate::topic_edit::Block::Turn { user, answer, .. } => {
                    vec![(true, user), (false, answer)]
                }
                crate::topic_edit::Block::Note(_) => Vec::new(),
            })
            .filter(|(_, t)| !t.is_empty())
            .collect()
    }

    /// The current topic's file as blocks: each message with its answer, and the one-line notes
    /// where messages were moved in, moved away or deleted.
    pub fn blocks(&self) -> Vec<crate::topic_edit::Block> {
        crate::topic_edit::read_blocks(&self.ws, &self.index.chat, &self.index.current)
    }

    /// Read the index again after an edit made on disk (a move, merge, rename or delete). A chosen
    /// topic that is gone means Auto again. False when the chat itself is gone.
    pub fn reload(&mut self) -> bool {
        let Some(index) = Index::load(&self.ws, &self.index.chat) else {
            return false;
        };
        self.base = index.clone();
        self.index = index;
        if let Some(p) = &self.pinned {
            if self.index.thread(p).is_none() {
                self.pinned = None;
            }
        }
        if self.index.thread(&self.index.current.clone()).is_none() {
            self.index.current = self.index.threads[0].id.clone();
        }
        true
    }

    /// The topic chosen in the selector (`None`: Auto).
    pub fn pinned(&self) -> Option<&str> {
        self.pinned.as_deref()
    }

    /// Replace the detector (a classifier chosen by the benchmark).
    pub fn with_detector(mut self, d: Box<dyn Detector>) -> Self {
        self.detector = d;
        self
    }

    /// The next message's judge answer (`true`: the subject changed), from Auto's router, so the
    /// judge is not asked again.
    pub fn preset_judge(&mut self, changed: Option<bool>) {
        self.preset = changed;
    }

    pub fn with_judge(mut self, j: Option<Box<dyn Judge>>) -> Self {
        self.judge = j;
        self
    }

    pub fn waiting(&self) -> bool {
        self.pending.is_some()
    }

    fn msg(&self, key: &str, vars: &[(&str, &str)]) -> String {
        templates::message(Some(&self.ws), key, vars)
    }

    /// Save the chat's index; a failed save becomes a note the next reply carries.
    fn save(&mut self) {
        if self.save_merged().is_err() {
            self.save_failed();
        }
    }

    fn save_failed(&mut self) {
        let note = self.msg("topic_save_failed", &[]);
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }

    /// Whether the file has it now.
    fn write_turn(&mut self, t: &Thread, who: &str, text: &str) -> bool {
        self.unsaved.push((t.id.clone(), who.into(), text.into()));
        let turns: Vec<(String, String)> = self
            .unsaved
            .iter()
            .filter(|(id, ..)| *id == t.id)
            .map(|(_, w, x)| (w.clone(), x.clone()))
            .collect();
        match write_turns(&self.ws, &self.index.chat, t, &turns) {
            Ok(()) => {
                self.unsaved.retain(|(id, ..)| *id != t.id);
                true
            }
            Err(_) => {
                self.save_failed();
                false
            }
        }
    }

    fn label_for(&self, message: &str) -> String {
        if !self.cfg.label.is_empty() {
            let prompt = templates::text(Some(&self.ws), "topic-label", &[("message", message)]);
            if let Some(l) = run_command(&self.cfg.label, LABEL_SYSTEM, &prompt, &self.ws.root) {
                let l: String = l.lines().next().unwrap_or("").trim().to_string();
                if !l.is_empty() {
                    return l.chars().take(LABEL_CHARS).collect();
                }
            }
        }
        label_from(message)
    }

    /// A finished turn of `session` with `tokens` of context that touched `files` and answered
    /// `reply` (text only).
    pub fn turn_done(
        &mut self,
        session: &str,
        tokens: u64,
        files: &[String],
        reply: &str,
        at: u64,
    ) {
        let pos = self.thread_at(session);
        let warm_secs = self.cfg.warm_secs;
        let t = &mut self.index.threads[pos];
        if !session.is_empty() {
            t.session = session.into();
            t.fork_from = None;
        }
        t.tokens = tokens;
        t.last_used = at;
        t.cache_warm = warm_secs > 0;
        for f in files {
            if !t.files.contains(f) {
                t.files.push(f.clone());
            }
        }
        let extra = t.files.len().saturating_sub(MAX_FILES);
        t.files.drain(..extra);
        self.refresh_brief(pos);
        let t = self.index.threads[pos].clone();
        self.write_turn(&t, "assistant", reply);
        self.save();
    }

    /// The thread of `session`, else the current one.
    fn thread_at(&self, session: &str) -> usize {
        let at_session = (!session.is_empty())
            .then(|| self.index.threads.iter().position(|t| t.session == session))
            .flatten();
        at_session.unwrap_or_else(|| {
            self.index
                .threads
                .iter()
                .position(|t| t.id == self.index.current)
                .unwrap_or(0)
        })
    }

    /// What a finished turn of `session` leaves with its topic besides the text: the backend
    /// that ran it (its session can only be resumed there) and the files its edit and write tool
    /// calls changed (so the chat lists them when it is opened again).
    pub fn record_turn(&mut self, session: &str, backend: &str, files: &[String]) {
        let pos = self.thread_at(session);
        let t = &mut self.index.threads[pos];
        if (backend.is_empty() || t.backend == backend) && files.is_empty() {
            return;
        }
        if !backend.is_empty() {
            t.backend = backend.to_string();
        }
        for f in files {
            t.changed.retain(|x| x != f);
            t.changed.push(f.clone());
        }
        let extra = t.changed.len().saturating_sub(MAX_FILES);
        t.changed.drain(..extra);
        self.save();
    }

    /// `turn_done`, with what the window showed with the answer (times, cost, tool calls) kept
    /// in the topic file, so the turn reads the same when its topic is opened on its own.
    pub fn turn_done_with(
        &mut self,
        session: &str,
        tokens: u64,
        files: &[String],
        reply: &str,
        meta: &crate::topic_edit::TurnMeta,
    ) {
        let text = format!("{}\n{}", reply.trim_end(), meta.line());
        self.turn_done(session, tokens, files, &text, meta.at);
    }

    /// Write the topic's brief again when it has none or has grown by `brief_every` messages: a
    /// small-model command when `[topics] brief` names one, else the topic's top keywords.
    fn refresh_brief(&mut self, i: usize) {
        let t = self.index.threads[i].clone();
        if t.messages.is_empty() {
            return;
        }
        let due = t.brief.is_empty() || t.turns >= t.brief_at + self.cfg.brief_every.max(1);
        if !due {
            return;
        }
        let brief = make_brief(&self.ws, &self.cfg, &t);
        let t = &mut self.index.threads[i];
        t.brief = brief;
        t.brief_at = t.turns;
    }

    /// The holder's inbox message the next [`Self::message`] is (`None` once it was handled): the
    /// record keeps it with the message.
    pub fn set_inbox(&mut self, id: Option<String>) {
        self.inbox = id;
    }

    /// Record the user's message in the current thread (the first one names it), in its file
    /// too, and save. A message from the inbox is saved as on its way first, and with the
    /// message, as in the record.
    fn record(&mut self, text: &str) {
        let id = self.inbox.take();
        if let Some(id) = &id {
            let topic = self.index.current.clone();
            let before = crate::topic_edit::try_read_blocks(&self.ws, &self.index.chat, &topic)
                .map(|b| {
                    b.iter()
                        .filter(|b| matches!(b, crate::topic_edit::Block::Turn { .. }))
                        .count()
                });
            if let Ok(before) = before {
                self.index.recording = Some(Recording {
                    id: id.clone(),
                    topic,
                    before,
                });
                self.save();
            }
        }
        let label = if self.index.current().label.is_empty() {
            let shown = crate::modes::split_device(text);
            let (files, words) = crate::modes::split_attachments(Some(&self.ws), &shown);
            if words.is_empty() && !files.is_empty() {
                label_from(files[0].rsplit('/').next().unwrap_or_default())
            } else {
                self.label_for(&words)
            }
        } else {
            String::new()
        };
        self.index.record_message(text, || label);
        if self.index.name.is_empty() && !self.index.current().label.is_empty() {
            self.index.name = self.index.current().label.clone();
            self.notes
                .push(self.msg("topic_chat_named", &[("name", &self.index.name)]));
        }
        let at = self
            .index
            .threads
            .iter()
            .position(|t| t.id == self.index.current)
            .unwrap_or(0);
        self.refresh_brief(at);
        let t = self.index.current().clone();
        let written = self.write_turn(&t, "user", text);
        if let Some(id) = id.filter(|_| written) {
            self.index.recording = None;
            self.index.inbox.push(id);
            let extra = self.index.inbox.len().saturating_sub(MAX_INBOX);
            self.index.inbox.drain(..extra);
        }
        self.save();
    }

    /// The topics the agent is told about, as `(label, workspace-relative file)`: every other topic
    /// of this chat, the topics imported from other chats, and (`search = "all"`) every topic of
    /// every chat. Other chats are unknown without an import.
    fn known(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut add = |idx: &Index, only: Option<&str>, skip: Option<&str>| {
            for t in &idx.threads {
                let wanted = only.is_none_or(|o| o == t.id) && skip != Some(t.id.as_str());
                if wanted && !t.messages.is_empty() {
                    out.push((t.label.clone(), topic_file_rel(&idx.chat, &t.id)));
                }
            }
        };
        if self.cfg.search == "all" {
            for idx in Index::all(&self.ws) {
                if idx.chat == self.index.chat {
                    add(&self.index, None, Some(&self.index.current));
                } else {
                    add(&idx, None, None);
                }
            }
            return out;
        }
        add(&self.index, None, Some(&self.index.current));
        for r in &self.index.imported {
            if let Some((chat, id)) = r.split_once('/') {
                if let Some(idx) = Index::load(&self.ws, chat) {
                    add(&idx, Some(id), None);
                }
            }
        }
        let cur = self.index.current();
        if cur.moved_in {
            out.push((
                self.msg("topic_access_self", &[("label", &cur.label)]),
                topic_file_rel(&self.index.chat, &cur.id),
            ));
        }
        out
    }

    /// The one line that tells the agent which earlier topics exist (names and files, no
    /// content), or empty when there are none.
    fn access_line(&self) -> String {
        let known = self.known();
        if known.is_empty() {
            return String::new();
        }
        // Full paths: Claude Code's Read takes absolute paths only.
        let list: Vec<String> = known
            .iter()
            .map(|(l, p)| format!("{l} = {}", self.ws.root.join(p).display()))
            .collect();
        templates::text(
            Some(&self.ws),
            "topic-access",
            &[("topics", &list.join("; "))],
        )
    }

    /// `text` with the access line in front when it is a thread's first message, names an `@`, or
    /// the known topics changed since the thread's session was last told.
    fn with_access(&mut self, text: &str, first_of_thread: bool) -> String {
        let line = self.access_line();
        let cur = self.index.current.clone();
        let changed = self.told.get(&cur) != Some(&line);
        if line.is_empty() || !(first_of_thread || has_at_ref(text) || changed) {
            return text.to_string();
        }
        self.told.insert(cur, line.clone());
        format!("{line}\n\n{text}")
    }

    /// A message that goes to the current topic whatever its subject (an Edit, a Resend, a
    /// replayed message): recorded, and the text to send (with the access line when due).
    pub fn message_here(&mut self, text: &str) -> String {
        let first = self.index.current().messages.is_empty();
        self.record(text);
        self.with_access(text, first)
    }

    /// The current topic's session starts again: the next message tells it the topics again.
    pub fn forget_told(&mut self) {
        let cur = self.index.current.clone();
        self.told.remove(&cur);
    }

    /// The text that rides with the current topic's next message (a handoff note), taken once.
    pub fn take_seed(&mut self) -> Option<String> {
        let t = self.index.current_mut();
        if t.seed.is_empty() {
            return None;
        }
        let seed = std::mem::take(&mut t.seed);
        self.save();
        Some(seed)
    }

    /// Mark the handoff as suggested (`true`) for the current topic, or allow it again.
    pub fn set_handoff_offered(&mut self, on: bool) {
        let t = self.index.current_mut();
        if t.handoff_offered != on {
            t.handoff_offered = on;
            self.save();
        }
    }

    /// The number (from 0) of the current topic's last message, as its file has it.
    pub fn last_turn(&self) -> Option<usize> {
        let n = self
            .blocks()
            .iter()
            .filter(|b| matches!(b, crate::topic_edit::Block::Turn { .. }))
            .count();
        n.checked_sub(1)
    }

    /// The offer's question: alone for buttons, with the keys that answer it (`keys`) for a
    /// line-mode chat.
    fn asking(&self, reply: &mut Reply, question: String, keys: &str) {
        let keys = self.msg(keys, &[]);
        reply.ask = Some(
            format!("{} {}", question.trim_end(), keys)
                .trim()
                .to_string(),
        );
        reply.question = Some(question);
    }

    /// A message the user typed (not a command).
    pub fn message(&mut self, text: &str, at: u64) -> Reply {
        let mut r = self.message_inner(text, at);
        // A message that waits for the person's answer is recorded with that answer.
        if self.pending.is_some() {
            self.inbox_held = self.inbox.take();
        }
        r.shown = r.send.as_ref().map(|_| text.to_string());
        self.with_notes(r)
    }

    fn with_notes(&mut self, mut r: Reply) -> Reply {
        r.quiet.append(&mut self.notes);
        // Every message says which topic it goes to.
        if r.send.is_some() {
            let key = if self.pinned.is_some() {
                "topic_now_chosen"
            } else {
                "topic_now"
            };
            let label = self.index.current().label.clone();
            r.quiet.push(self.msg(key, &[("label", &label)]));
            r.topic = Some(label);
        }
        r
    }

    fn message_inner(&mut self, text: &str, at: u64) -> Reply {
        // A message that points at an earlier topic (`@...`) stays where it is: the agent
        // searches the topic files for what it points at.
        if let Some(id) = self.pinned.clone() {
            if self.index.thread(&id).is_some() {
                if id != self.index.current {
                    return self.go_to(&id, text);
                }
                let first = self.index.current().messages.is_empty();
                self.record(text);
                return Reply {
                    send: Some(self.with_access(text, first)),
                    ..Reply::default()
                };
            }
            self.pinned = None;
        }
        if has_at_ref(text) {
            let first = self.index.current().messages.is_empty();
            self.record(text);
            return Reply {
                send: Some(self.with_access(text, first)),
                ..Reply::default()
            };
        }
        let thread = self.index.current().clone();
        // The small model is asked only where a clean start could pay (a big thread).
        // Auto's router already rated this message: its `changed` answers for the judge (one
        // call for both).
        let preset = self.preset.take().map(Preset);
        let judge = if thread.tokens < self.cfg.offer_tokens {
            None
        } else if let Some(p) = preset.as_ref() {
            Some(p as &dyn Judge)
        } else {
            self.judge.as_deref()
        };
        let verdict = decide(
            self.detector.as_ref(),
            judge,
            &Observation {
                message: text,
                thread: &thread,
                now: at,
            },
        );
        let mut reply = Reply::default();
        if let Some(target) = self.route_existing(text, &thread) {
            let warm =
                target.cache_warm && at.saturating_sub(target.last_used) < self.cfg.warm_secs;
            let cache = self.msg(
                if warm {
                    "topic_cache_warm"
                } else {
                    "topic_cache_cold"
                },
                &[],
            );
            let question = self.msg(
                "topic_route",
                &[
                    ("label", &target.label),
                    ("tokens", &k(target.tokens)),
                    ("cache", &cache),
                    ("carry", &usd(carry_cost(&self.cfg, target.tokens, warm))),
                ],
            );
            self.asking(&mut reply, question, "topic_route_keys");
            self.pending = Some(Pending::Route {
                text: text.to_string(),
                target: target.id,
            });
            return reply;
        }
        if verdict == Verdict::Changed {
            if thread.tokens >= self.cfg.offer_tokens && !self.offered {
                self.offered = true;
                let warm =
                    thread.cache_warm && at.saturating_sub(thread.last_used) < self.cfg.warm_secs;
                let cache = self.msg(
                    if warm {
                        "topic_cache_warm"
                    } else {
                        "topic_cache_cold"
                    },
                    &[],
                );
                let question = self.msg(
                    "topic_offer",
                    &[
                        ("tokens", &k(thread.tokens)),
                        ("cache", &cache),
                        ("carry", &usd(carry_cost(&self.cfg, thread.tokens, warm))),
                        ("fresh", &usd(fresh_cost(&self.cfg))),
                    ],
                );
                self.asking(&mut reply, question, "topic_offer_keys");
                self.pending = Some(Pending::Offer(text.to_string()));
                return reply;
            }
            reply.say.extend(self.carry_on(text));
        } else {
            self.record(text);
        }
        reply.send = Some(self.with_access(text, thread.messages.is_empty()));
        reply
    }

    /// The existing topic (not the current one) this message belongs to, when one shares clearly
    /// more with it than the current topic does. No model.
    fn route_existing(&self, text: &str, cur: &Thread) -> Option<Thread> {
        if cur.tokens < self.cfg.min_tokens || cur.messages.is_empty() {
            return None;
        }
        let subject = words(text);
        let named = paths(text);
        let affinity = |t: &Thread| -> usize {
            let mut known = words(&t.label);
            for m in t.messages.iter().rev().take(3) {
                known.extend(words(m));
            }
            let hits = named
                .iter()
                .filter(|p| t.files.iter().any(|f| same_file(p, f)))
                .count();
            subject.intersection(&known).count() + 2 * hits
        };
        let here = affinity(cur);
        let best = self
            .index
            .threads
            .iter()
            .filter(|t| t.id != cur.id && !t.messages.is_empty())
            .map(|t| (affinity(t), t))
            .max_by_key(|(a, _)| *a)?;
        let (score, t) = best;
        (score > here && score >= 1 && score * 2 >= subject.len().max(1)).then(|| t.clone())
    }

    /// Stay on the thread: record the message and widen the label with its subject.
    fn carry_on(&mut self, text: &str) -> Vec<String> {
        // T-01: the label stays as it was named (it used to grow with keywords).
        self.record(text);
        self.save();
        Vec::new()
    }

    /// Branch to a new thread whose first message is `text`.
    fn branch(&mut self, text: &str) -> Reply {
        let parent = self.index.current().label.clone();
        self.index.branch("", &self.backend);
        self.record(text);
        let label = self.index.current().label.clone();
        Reply {
            say: vec![self.msg("topic_started", &[("label", &label), ("parent", &parent)])],
            switch: Some(Switch::Fresh),
            send: Some(self.with_access(text, true)),
            ..Reply::default()
        }
    }

    /// The user's answer to the offer or the picker. `None` when nothing is waiting.
    pub fn answer(&mut self, line: &str) -> Option<Reply> {
        let held = match &self.pending {
            Some(Pending::Offer(t)) | Some(Pending::Route { text: t, .. }) => Some(t.clone()),
            _ => None,
        };
        let mut r = self.with_held_inbox(|t| t.answer_inner(line))?;
        r.shown = r.send.as_ref().and(held);
        Some(self.with_notes(r))
    }

    fn answer_inner(&mut self, line: &str) -> Option<Reply> {
        let pending = self.pending.take()?;
        let word = line.trim().to_lowercase();
        Some(match pending {
            Pending::Offer(text) => match word.as_str() {
                "" => self.carry_reply(text, None),
                "n" => self.branch(&text),
                "p" => self.pick_for_new(text),
                _ => self.carry_reply(text, Some(line.to_string())),
            },
            Pending::Route { text, target } => match word.as_str() {
                "" => self.go_to(&target, &text),
                "c" => self.carry_reply(text, None),
                "n" => self.branch(&text),
                "p" => self.pick_for_new(text),
                _ => self.carry_reply(text, Some(line.to_string())),
            },
            Pending::Pick { entries, then } => {
                let chosen = if word.is_empty() {
                    None
                } else {
                    match parse_pick(&word, entries.len()) {
                        Some(c) => Some(c),
                        None => {
                            let said = self.msg("topic_pick_unknown", &[("word", line.trim())]);
                            self.pending = Some(Pending::Pick { entries, then });
                            return Some(Reply {
                                say: vec![said],
                                ..Reply::default()
                            });
                        }
                    }
                };
                if let Some(c) = &chosen {
                    let picked: Vec<Ref> = c.iter().map(|i| entries[*i].clone()).collect();
                    self.import_refs(picked);
                }
                match then {
                    Then::NewThread(text) => self.branch(&text),
                    Then::Attach => {
                        let line = self.access_line();
                        if chosen.as_ref().is_none_or(Vec::is_empty) || line.is_empty() {
                            Reply {
                                say: vec![self.msg("topic_import_none", &[])],
                                ..Reply::default()
                            }
                        } else {
                            Reply {
                                say: vec![self.msg(
                                    "topic_searchable",
                                    &[
                                        (
                                            "topics",
                                            &crate::text::plural(
                                                chosen.as_ref().map_or(0, Vec::len),
                                                "topic",
                                                "topics",
                                            ),
                                        ),
                                        ("count", &chosen.as_ref().map_or(0, Vec::len).to_string()),
                                    ],
                                )],
                                attach: Some(line),
                                restart: true,
                                ..Reply::default()
                            }
                        }
                    }
                }
            }
        })
    }

    fn carry_reply(&mut self, text: String, again: Option<String>) -> Reply {
        let first = self.index.current().messages.is_empty();
        let say = self.carry_on(&text);
        Reply {
            say,
            send: Some(self.with_access(&text, first)),
            again,
            ..Reply::default()
        }
    }

    /// What the agent's sandbox must not let it read: every other chat's folder, except the topic
    /// files imported here (then the folder's other files are hidden one by one). Nothing with
    /// `search = "all"` except attachments, which stay private. Absolute paths.
    pub fn hide_paths(&self) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(chats_dir(&self.ws)) else {
            return out;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name == self.index.chat || !e.path().is_dir() {
                continue;
            }
            let keep: Vec<&str> = self
                .index
                .imported
                .iter()
                .filter_map(|r| r.split_once('/'))
                .filter(|(c, _)| *c == name)
                .map(|(_, t)| t)
                .collect();
            if self.cfg.search == "all" || !keep.is_empty() {
                let files = e.path().join("uploads");
                if files.exists() {
                    out.push(files);
                }
                if self.cfg.search == "all" {
                    continue;
                }
            }
            if keep.is_empty() {
                out.push(e.path());
                continue;
            }
            out.push(e.path().join("index.json"));
            if let Ok(files) = std::fs::read_dir(e.path().join("topics")) {
                for f in files.flatten() {
                    let stem = f
                        .path()
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned());
                    if !stem.is_some_and(|s| keep.contains(&s.as_str())) {
                        out.push(f.path());
                    }
                }
            }
        }
        out.sort();
        out
    }

    /// The topics of this project a message may point to with `@`, newest chat first (what the
    /// web app lists): those with something said in them, matched by `query` against the topic's
    /// and its chat's name. `here` is the open chat, shown as "This chat".
    pub fn pickable(ws: &Workspace, here: &str, query: &str) -> Vec<TopicChoice> {
        let q = query.to_lowercase();
        let mut out = Vec::new();
        for i in Index::all(ws) {
            let chat = if i.chat == here {
                "This chat".to_string()
            } else {
                i.name()
            };
            for t in i.threads.iter().filter(|t| !t.messages.is_empty()) {
                let label = if t.label.is_empty() {
                    i.name()
                } else {
                    t.label.clone()
                };
                if q.is_empty()
                    || label.to_lowercase().contains(&q)
                    || chat.to_lowercase().contains(&q)
                {
                    out.push(TopicChoice {
                        reference: format!("{}/{}", i.chat, t.id),
                        label,
                        chat: chat.clone(),
                    });
                }
            }
        }
        out.truncate(30);
        out
    }

    /// An `@` reference to the topic `<chat>/<thread>`: one line that names the topic and the file
    /// it can be read from (never its text), and whether the session must restart because the
    /// file of another chat was opened to the agent just now. `None` for an unknown topic.
    pub fn reference(&mut self, r: &str) -> Option<(String, bool)> {
        let (chat, thread) = r.split_once('/')?;
        let idx = Index::load(&self.ws, chat)?;
        let t = idx.threads.iter().find(|t| t.id == thread)?;
        let other = chat != self.index.chat;
        let opened = other && !self.index.imported.iter().any(|x| x == r);
        if opened {
            self.import_refs(vec![r.to_string()]);
        }
        let path = topic_file_rel(chat, thread);
        let line = self.msg(
            "topic_reference",
            &[("label", t.label.as_str()), ("path", path.as_str())],
        );
        Some((line, opened && self.cfg.search != "all"))
    }

    /// Make topics of other chats searchable in this one.
    fn import_refs(&mut self, picked: Vec<Ref>) {
        for p in picked {
            if !self.index.imported.contains(&p) {
                self.index.imported.push(p);
            }
        }
        self.save();
    }

    /// `p` on an offer: pick topics of other chats to bring (access only), then start the thread.
    fn pick_for_new(&mut self, text: String) -> Reply {
        let entries = self.entries(Scope::OtherChats);
        if entries.is_empty() {
            let mut r = self.branch(&text);
            r.say.insert(0, self.msg("topic_import_empty", &[]));
            return r;
        }
        self.pick(entries, Then::NewThread(text))
    }

    /// Route `text` to the existing topic `target`: switch to its session and send it there.
    fn go_to(&mut self, target: &str, text: &str) -> Reply {
        self.index.current = target.to_string();
        self.record(text);
        let t = self.index.current().clone();
        Reply {
            say: vec![self.msg("topic_goto", &[("label", &t.label)])],
            switch: Some(resume_or_fresh(&t)),
            send: Some(self.with_access(text, false)),
            ..Reply::default()
        }
    }

    /// Slash commands of topics; `None` for any other line.
    pub fn command(&mut self, line: &str) -> Option<Reply> {
        let (cmd, arg) = match line.split_once(char::is_whitespace) {
            Some((c, a)) => (c, a.trim()),
            None => (line, ""),
        };
        let say = |s: Vec<String>| Reply {
            say: s,
            ..Reply::default()
        };
        Some(match cmd {
            "/topics" if arg.is_empty() => say(self.list()),
            "/topics" => self.goto(arg),
            "/topic" => self.select(arg),
            "/new-topic" => {
                let parent = self.index.current().label.clone();
                self.index.branch(arg, &self.backend);
                self.save();
                let said = if arg.is_empty() {
                    self.msg("topic_started_bare", &[])
                } else {
                    self.msg("topic_started", &[("label", arg), ("parent", &parent)])
                };
                Reply {
                    say: vec![said],
                    switch: Some(Switch::Fresh),
                    ..Reply::default()
                }
            }
            "/back" => {
                let parent = self
                    .index
                    .current()
                    .parent
                    .as_deref()
                    .and_then(|p| self.index.thread(p))
                    .cloned();
                match parent {
                    Some(p) => {
                        self.index.current = p.id.clone();
                        self.save();
                        Reply {
                            say: vec![self.msg("topic_back", &[("label", &p.label)])],
                            switch: Some(resume_or_fresh(&p)),
                            ..Reply::default()
                        }
                    }
                    None => say(vec![self.msg("topic_back_none", &[])]),
                }
            }
            "/import-topic" => self.import(arg),
            "/topic:rename" | "/topic:merge" | "/topic:move" | "/topic:extract"
            | "/topic:delete" | "/msg:list" | "/msg:move" | "/msg:delete" => {
                self.edit_command(cmd, arg)
            }
            // Removed (owner, 2026-12-07): one plain line instead.
            "/rename-topic" | "/merge-topic" | "/move-topic" | "/split-topic" | "/remove-topic" => {
                self.say("topic_surgery_removed", &[])
            }
            _ => return None,
        })
    }

    // ---- topic and message edits (`/topic:*`, `/msg:*`; the window's menus call topic_edit) --

    /// After an edit on disk: read the index again and switch the session when the current
    /// topic is another one now (or has another session).
    pub fn after_edit(&mut self, mut r: Reply) -> Reply {
        let before = (
            self.index.current.clone(),
            self.index.current().session.clone(),
        );
        self.reload();
        let now_on = self.index.current().clone();
        if before != (now_on.id.clone(), now_on.session.clone()) {
            r.switch = Some(resume_or_fresh(&now_on));
        }
        r
    }

    /// This topic's number in `/topics` when `arg` is empty, else `arg`'s.
    fn nth_or_current(&self, arg: &str) -> Option<usize> {
        if arg.is_empty() {
            self.index
                .threads
                .iter()
                .position(|t| t.id == self.index.current)
        } else {
            self.nth(arg)
        }
    }

    /// A chat of this workspace (not this one) by its name: exact, else the only one that
    /// starts with or holds the words.
    fn chat_named(&self, name: &str) -> Option<Index> {
        let want = name.trim().trim_matches('"').to_lowercase();
        if want.is_empty() {
            return None;
        }
        let others: Vec<Index> = Index::all(&self.ws)
            .into_iter()
            .filter(|i| i.chat != self.index.chat)
            .collect();
        let by = |f: &dyn Fn(&str) -> bool| -> Vec<Index> {
            others
                .iter()
                .filter(|i| f(&i.name().to_lowercase()) || f(&i.chat.to_lowercase()))
                .cloned()
                .collect()
        };
        for found in [
            by(&|n| n == want),
            by(&|n| n.starts_with(&want)),
            by(&|n| n.contains(&want)),
        ] {
            if found.len() == 1 {
                return found.into_iter().next();
            }
        }
        None
    }

    fn edit_failed(&self, e: anyhow::Error) -> Reply {
        self.say("topic_edit_failed", &[("why", &format!("{e:#}"))])
    }

    fn edit_command(&mut self, cmd: &str, arg: &str) -> Reply {
        let cfg = self.cfg.clone();
        let ws = self.ws.clone();
        let ed = crate::topic_edit::Editor::new(&ws, &cfg);
        let chat = self.index.chat.clone();
        let words: Vec<&str> = arg.split_whitespace().collect();
        let label_of = |i: usize, s: &Self| s.index.threads[i].label.clone();
        let id_of = |i: usize, s: &Self| s.index.threads[i].id.clone();
        let result: anyhow::Result<Reply> = match cmd {
            "/topic:rename" => {
                let (n, label) = match arg.split_once(char::is_whitespace) {
                    Some((n, rest)) if n.parse::<usize>().is_ok() => (n, rest.trim()),
                    _ => ("", arg),
                };
                let Some(i) = self.nth_or_current(n).filter(|_| !label.is_empty()) else {
                    return self.say("topic_usage_rename", &[]);
                };
                ed.rename_topic(&chat, &id_of(i, self), label)
                    .map(|_| self.say("topic_renamed", &[("label", label)]))
            }
            "/topic:merge" => {
                let nums: Vec<&str> = words.iter().copied().filter(|w| *w != "into").collect();
                let (Some(a), Some(b)) = (
                    nums.first().and_then(|n| self.nth(n)),
                    nums.get(1).and_then(|n| self.nth(n)),
                ) else {
                    return self.say("topic_usage_merge", &[]);
                };
                if a == b || nums.len() != 2 {
                    return self.say("topic_usage_merge", &[]);
                }
                let (from, into) = (label_of(a, self), label_of(b, self));
                ed.merge_topic(&chat, &id_of(a, self), &id_of(b, self))
                    .map(|_| self.say("topic_merged", &[("from", &from), ("into", &into)]))
            }
            "/topic:move" => {
                let (n, rest) = match words.first() {
                    Some(w) if self.nth(w).is_some() => (*w, &words[1..]),
                    _ => ("", &words[..]),
                };
                let rest: Vec<&str> = rest.iter().copied().filter(|w| *w != "to").collect();
                let (Some(i), Some(to)) =
                    (self.nth_or_current(n), self.chat_named(&rest.join(" ")))
                else {
                    return self.say("topic_usage_move", &[]);
                };
                let label = label_of(i, self);
                ed.move_topic(&chat, &id_of(i, self), &to.chat).map(|_| {
                    self.say(
                        "topic_moved_chat",
                        &[("label", &label), ("chat", &to.name())],
                    )
                })
            }
            "/topic:extract" => {
                let Some(i) = self.nth_or_current(arg) else {
                    return self.say("topic_usage_extract", &[]);
                };
                let label = label_of(i, self);
                ed.extract_topic(&chat, &id_of(i, self))
                    .map(|_| self.say("topic_extracted", &[("label", &label)]))
            }
            "/topic:delete" => {
                let yes = words.last() == Some(&"yes");
                let n = words.first().copied().filter(|w| *w != "yes").unwrap_or("");
                let Some(i) = self.nth_or_current(n) else {
                    return self.say("topic_usage_delete", &[]);
                };
                let label = label_of(i, self);
                if !yes {
                    let count = crate::topic_edit::read_blocks(&ws, &chat, &id_of(i, self))
                        .iter()
                        .filter(|b| matches!(b, crate::topic_edit::Block::Turn { .. }))
                        .count();
                    let again = format!("/topic:delete {} yes", i + 1);
                    return self.say(
                        "topic_delete_confirm",
                        &[
                            ("label", &label),
                            ("count", &count.to_string()),
                            ("cmd", &again),
                        ],
                    );
                }
                ed.delete_topic(&chat, &id_of(i, self))
                    .map(|_| self.say("topic_deleted", &[("label", &label)]))
            }
            "/msg:list" => return self.say_all(self.message_lines()),
            "/msg:move" | "/msg:delete" => {
                let len = self
                    .blocks()
                    .iter()
                    .filter(|b| matches!(b, crate::topic_edit::Block::Turn { .. }))
                    .count();
                let range = words.first().copied().unwrap_or("last");
                let Some(picked) = crate::topic_edit::parse_range(range, len) else {
                    return self.say("msg_none", &[]);
                };
                // `count` too, for a messages.md written before `messages` was there.
                let (count, n) = (
                    crate::text::plural(picked.len(), "message", "messages"),
                    picked.len().to_string(),
                );
                let cur = self.index.current.clone();
                if cmd == "/msg:delete" {
                    if words.get(1) != Some(&"yes") {
                        let again = format!("/msg:delete {range} yes");
                        return self.say(
                            "msg_delete_confirm",
                            &[("messages", &count), ("count", &n), ("cmd", &again)],
                        );
                    }
                    ed.move_messages(&chat, &cur, &picked, crate::topic_edit::Target::Delete)
                        .map(|_| self.say("msg_deleted", &[("messages", &count), ("count", &n)]))
                } else {
                    let rest: Vec<&str> = words
                        .iter()
                        .skip(1)
                        .copied()
                        .filter(|w| *w != "to")
                        .collect();
                    use crate::topic_edit::Target;
                    let target = match rest.first().copied() {
                        Some("new") => Some(Target::NewTopic {
                            chat: chat.clone(),
                            label: rest[1..].join(" "),
                        }),
                        Some("newchat") => Some(Target::NewChat {
                            label: rest[1..].join(" "),
                        }),
                        // Their own topic there, named as this one.
                        Some("chat") => {
                            self.chat_named(&rest[1..].join(" "))
                                .map(|i| Target::NewTopic {
                                    chat: i.chat,
                                    label: self.index.current().label.clone(),
                                })
                        }
                        Some(n) => self.nth(n).map(|i| Target::Topic {
                            chat: chat.clone(),
                            topic: id_of(i, self),
                        }),
                        None => None,
                    };
                    let Some(target) = target else {
                        return self.say("msg_usage_move", &[]);
                    };
                    ed.move_messages(&chat, &cur, &picked, target).map(|d| {
                        let place = Index::load(&ws, &d.chat)
                            .map(|i| {
                                let t = i.thread(&d.topic).map(|t| t.label.clone());
                                t.filter(|l| !l.is_empty()).unwrap_or_else(|| i.name())
                            })
                            .unwrap_or_default();
                        self.say(
                            "msg_moved",
                            &[("messages", &count), ("count", &n), ("place", &place)],
                        )
                    })
                }
            }
            _ => return self.say("topic_usage_rename", &[]),
        };
        match result {
            Ok(r) => self.after_edit(r),
            Err(e) => self.edit_failed(e),
        }
    }

    /// The current topic's messages, numbered for `/msg:move` and `/msg:delete`.
    fn message_lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut n = 0;
        for b in self.blocks() {
            if let crate::topic_edit::Block::Turn { user, answer, .. } = b {
                n += 1;
                let first = if user.is_empty() { answer } else { user };
                let first = first.lines().next().unwrap_or("").to_string();
                out.push(format!(
                    "{n}. {}",
                    first.chars().take(80).collect::<String>()
                ));
            }
        }
        if out.is_empty() {
            out.push(self.msg("msg_none", &[]));
        }
        out
    }

    /// A topic of this chat by its number in `/topics`.
    fn nth(&self, n: &str) -> Option<usize> {
        let i = n.trim().parse::<usize>().ok()?.checked_sub(1)?;
        (i < self.index.threads.len()).then_some(i)
    }

    fn say(&self, key: &str, vars: &[(&str, &str)]) -> Reply {
        Reply {
            say: vec![self.msg(key, vars)],
            ..Reply::default()
        }
    }

    /// `/topic [auto|N]`: the selector. Auto lets the router decide; a number sends the next
    /// messages against that topic until Auto is chosen again.
    fn select(&mut self, arg: &str) -> Reply {
        if arg.is_empty() {
            return self.say_all(self.selector_lines());
        }
        if arg == "auto" {
            self.pinned = None;
            return self.say("topic_auto", &[]);
        }
        let Some(i) = self.nth(arg) else {
            return self.say("topic_goto_none", &[("n", arg)]);
        };
        self.pinned = Some(self.index.threads[i].id.clone());
        let mut r = self.goto(arg);
        r.say = vec![self.msg(
            "topic_chosen",
            &[("label", &self.index.threads[i].label.clone())],
        )];
        r
    }

    fn say_all(&self, say: Vec<String>) -> Reply {
        Reply {
            say,
            ..Reply::default()
        }
    }

    /// The selector as rows `(key, label, brief, selected)`: Auto first, then every topic of the
    /// chat. Front ends draw it; the line chat prints it for `/topic`.
    pub fn selector(&self) -> Vec<(String, String, String, bool)> {
        let mut rows = vec![(
            "auto".to_string(),
            self.msg("topic_auto_label", &[]),
            self.msg("topic_auto_brief", &[]),
            self.pinned.is_none(),
        )];
        for (n, t) in self.index.threads.iter().enumerate() {
            if t.label.is_empty() {
                continue;
            }
            rows.push((
                (n + 1).to_string(),
                t.label.clone(),
                t.brief.clone(),
                self.pinned.as_deref() == Some(t.id.as_str()),
            ));
        }
        rows
    }

    /// The offer waiting for an answer, as a card; `None` when nothing is asked.
    pub fn card(&self) -> Option<Card> {
        let (text, target) = match self.pending.as_ref()? {
            Pending::Offer(t) => (t.clone(), None),
            Pending::Route { text, target } => (text.clone(), Some(target.clone())),
            Pending::Pick { .. } => return None,
        };
        let cur = self.index.current();
        let matched = target
            .as_deref()
            .and_then(|id| self.index.thread(id))
            .map(|t| (t.id.clone(), t.label.clone()));
        let want = words(&text);
        let topics = self
            .index
            .threads
            .iter()
            .filter(|t| !t.label.is_empty() && !t.messages.is_empty())
            .map(|t| {
                let mut known = words(&t.label);
                for m in &t.messages {
                    known.extend(words(m));
                }
                // A keyword brief starts with the label; the card shows the label already.
                let brief = t
                    .brief
                    .strip_prefix(&format!("{}: ", t.label))
                    .unwrap_or(&t.brief)
                    .to_string();
                CardTopic {
                    id: t.id.clone(),
                    label: t.label.clone(),
                    brief,
                    related: t.id == cur.id || !known.is_disjoint(&want),
                }
            })
            .collect();
        let now = now();
        let warm =
            |t: &Thread| t.cache_warm && now.saturating_sub(t.last_used) < self.cfg.warm_secs;
        let hint = match &matched {
            Some((id, label)) => {
                let t = self.index.thread(id).cloned().unwrap_or_default();
                self.msg(
                    "topic_card_hint_move",
                    &[
                        ("label", label),
                        ("carry", &usd(carry_cost(&self.cfg, t.tokens, warm(&t)))),
                        ("fresh", &usd(fresh_cost(&self.cfg))),
                    ],
                )
            }
            None => self.msg(
                "topic_card_hint",
                &[
                    ("tokens", &k(cur.tokens)),
                    ("carry", &usd(carry_cost(&self.cfg, cur.tokens, warm(cur)))),
                    ("fresh", &usd(fresh_cost(&self.cfg))),
                ],
            ),
        };
        let why = match &matched {
            Some((_, label)) => self.msg("topic_card_why_match", &[("label", label)]),
            None => self.msg("topic_card_why", &[("label", &cur.label)]),
        };
        Some(Card {
            message: text.clone(),
            why,
            current: cur.label.clone(),
            default_move: matched.is_some(),
            matched,
            suggested: label_from(&text),
            topics,
            hint,
        })
    }

    /// Answer the card. `None` when nothing is asked.
    pub fn choose(&mut self, c: CardChoice) -> Option<Reply> {
        self.with_held_inbox(|t| t.choose_inner(c))
    }

    /// `f` answers the waiting offer: the waiting message's inbox message goes with it (the
    /// answering line's own comes back after).
    fn with_held_inbox<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let own = std::mem::replace(&mut self.inbox, self.inbox_held.take());
        let r = f(self);
        if self.pending.is_some() {
            self.inbox_held = self.inbox.take();
        }
        self.inbox = own;
        r
    }

    fn choose_inner(&mut self, c: CardChoice) -> Option<Reply> {
        let text = match self.pending.take()? {
            Pending::Offer(t) | Pending::Route { text: t, .. } => t,
            p @ Pending::Pick { .. } => {
                self.pending = Some(p);
                return None;
            }
        };
        let mut r = match c {
            CardChoice::Keep => self.carry_reply(text.clone(), None),
            CardChoice::Move(id) if self.index.thread(&id).is_some() => self.go_to(&id, &text),
            CardChoice::Move(_) => self.carry_reply(text.clone(), None),
            CardChoice::New { name, bring } => self.branch_named(&name, &bring, &text),
        };
        r.shown = r.send.as_ref().map(|_| text.clone());
        Some(self.with_notes(r))
    }

    /// A new thread named `name` (the message names it when empty) whose first message is
    /// `text`, with the briefs of `bring` (thread ids of this chat) in front for the agent.
    fn branch_named(&mut self, name: &str, bring: &[String], text: &str) -> Reply {
        let brought: Vec<String> = bring
            .iter()
            .filter_map(|id| self.index.thread(id))
            .map(|t| {
                let brief = if t.brief.is_empty() {
                    keyword_brief(t)
                } else {
                    t.brief.clone()
                };
                format!("- {}: {}", t.label, brief.replace('\n', " / "))
            })
            .collect();
        let parent = self.index.current().label.clone();
        self.index.branch(name.trim(), &self.backend);
        self.record(text);
        let label = self.index.current().label.clone();
        let mut send = self.with_access(text, true);
        if !brought.is_empty() {
            let head = templates::text(
                Some(&self.ws),
                "topic-bring",
                &[("topics", &brought.join("\n"))],
            );
            send = format!("{}\n\n{send}", head.trim_end());
        }
        Reply {
            say: vec![self.msg("topic_started", &[("label", &label), ("parent", &parent)])],
            switch: Some(Switch::Fresh),
            send: Some(send),
            ..Reply::default()
        }
    }

    /// The choices of the offer being asked, as `(answer, label)`; `None` when nothing is asked.
    /// For front ends with buttons: the answer is what to pass to [`Self::answer`].
    pub fn offer_choices(&self) -> Option<Vec<(String, String)>> {
        let m = |k: &str| self.msg(k, &[]);
        match self.pending.as_ref()? {
            Pending::Offer(_) => Some(vec![
                (String::new(), m("topic_btn_carry")),
                ("n".into(), m("topic_btn_new")),
                ("p".into(), m("topic_btn_bring")),
            ]),
            Pending::Route { .. } => Some(vec![
                (String::new(), m("topic_btn_go")),
                ("c".into(), m("topic_btn_here")),
                ("n".into(), m("topic_btn_new")),
                ("p".into(), m("topic_btn_bring")),
            ]),
            Pending::Pick { .. } => Some(Vec::new()),
        }
    }

    /// Choose the topic the next messages go to (`None` = Auto). For front ends.
    pub fn pin(&mut self, id: Option<&str>) {
        self.pinned = id.map(String::from);
    }

    fn selector_lines(&self) -> Vec<String> {
        let mut out = vec![self.msg("topic_selector_header", &[])];
        for (key, label, brief, on) in self.selector() {
            let mark = if on { "*" } else { " " };
            out.push(format!("{mark} {key}. {label}"));
            if key != "auto" && !brief.is_empty() {
                out.push(self.msg("topic_brief_line", &[("brief", &brief)]));
            }
        }
        out
    }

    fn list(&self) -> Vec<String> {
        if self.index.threads.iter().all(|t| t.label.is_empty()) {
            return vec![self.msg("topic_none", &[])];
        }
        let mut out = vec![self.msg("topic_header", &[])];
        for (n, t) in self.index.threads.iter().enumerate() {
            if t.label.is_empty() {
                continue;
            }
            out.push(self.row(&(n + 1).to_string(), &self.index.chat, t));
            if !t.brief.is_empty() {
                out.push(self.msg("topic_brief_line", &[("brief", &t.brief)]));
            }
        }
        out.push(self.msg("topic_more", &[]));
        out
    }

    fn row(&self, n: &str, chat: &str, t: &Thread) -> String {
        let (key, chat_name) = if chat == self.index.chat {
            ("topic_row", String::new())
        } else {
            let name = Index::load(&self.ws, chat).map_or_else(|| chat.to_string(), |i| i.name());
            ("topic_row_other", name)
        };
        let related: Vec<String> = t
            .related
            .iter()
            .filter(|_| chat == self.index.chat)
            .filter_map(|r| self.index.thread(r))
            .map(|r| r.label.clone())
            .collect();
        let related = if related.is_empty() {
            String::new()
        } else {
            self.msg("topic_related", &[("labels", &related.join(", "))])
        };
        let here = if chat == self.index.chat && t.id == self.index.current {
            self.msg("topic_here", &[])
        } else {
            String::new()
        };
        self.msg(
            key,
            &[
                ("n", n),
                ("label", &t.label),
                ("chat", &chat_name),
                ("messages", &t.messages.len().to_string()),
                ("files", &t.files.len().to_string()),
                ("related", &related),
                ("here", &here),
            ],
        )
    }

    fn goto(&mut self, arg: &str) -> Reply {
        let at = arg.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
        let Some(t) = at.and_then(|i| self.index.threads.get(i)).cloned() else {
            return Reply {
                say: vec![self.msg("topic_goto_none", &[("n", arg)])],
                ..Reply::default()
            };
        };
        self.index.current = t.id.clone();
        self.save();
        Reply {
            say: vec![self.msg("topic_goto", &[("label", &t.label)])],
            switch: Some(resume_or_fresh(&t)),
            ..Reply::default()
        }
    }

    /// `/import-topic [other|<chat>]`: make topics of other chats searchable.
    fn import(&mut self, arg: &str) -> Reply {
        let scope = match arg {
            "" | "other" | "others" => Scope::OtherChats,
            chat => Scope::Chat(chat.to_string()),
        };
        let entries = self.entries(scope.clone());
        if entries.is_empty() {
            let key = match scope {
                Scope::Chat(_) => "topic_import_chat_none",
                _ => "topic_import_empty",
            };
            return Reply {
                say: vec![self.msg(key, &[("chat", arg)])],
                ..Reply::default()
            };
        }
        self.pick(entries, Then::Attach)
    }

    /// The topics (as `<chat>/<thread>`) in `scope` that have said something.
    fn entries(&self, scope: Scope) -> Vec<Ref> {
        let mut out = Vec::new();
        let mut add = |idx: &Index| {
            for t in &idx.threads {
                if !t.messages.is_empty() {
                    out.push(format!("{}/{}", idx.chat, t.id));
                }
            }
        };
        match &scope {
            Scope::OtherChats => {
                for idx in Index::all(&self.ws) {
                    if idx.chat != self.index.chat {
                        add(&idx);
                    }
                }
            }
            Scope::Chat(name) => {
                if let Some(idx) = Index::load(&self.ws, name) {
                    add(&idx);
                }
            }
        }
        out
    }

    fn thread_of(&self, r: &str) -> Option<(String, Thread)> {
        let (chat, id) = r.split_once('/')?;
        let idx = if chat == self.index.chat {
            self.index.clone()
        } else {
            Index::load(&self.ws, chat)?
        };
        Some((chat.to_string(), idx.thread(id)?.clone()))
    }

    /// Show the numbered list and wait for the pick.
    fn pick(&mut self, entries: Vec<Ref>, then: Then) -> Reply {
        let mut say = Vec::new();
        for (i, e) in entries.iter().enumerate() {
            if let Some((chat, t)) = self.thread_of(e) {
                say.push(self.row(&(i + 1).to_string(), &chat, &t));
            }
        }
        say.push(self.msg("topic_pick", &[]));
        self.pending = Some(Pending::Pick { entries, then });
        Reply {
            say,
            ..Reply::default()
        }
    }
}

#[derive(Clone)]
enum Scope {
    OtherChats,
    Chat(String),
}

/// A line that edits topics or messages on disk (`/topic:rename`, `/msg:move`, ...): a front end
/// holds it while an answer runs.
pub fn is_edit_command(line: &str) -> bool {
    let word = line.split_whitespace().next().unwrap_or("");
    matches!(
        word,
        "/topic:rename"
            | "/topic:merge"
            | "/topic:move"
            | "/topic:extract"
            | "/topic:delete"
            | "/msg:move"
            | "/msg:delete"
    )
}

/// The message has an `@word` in it.
/// A topic the `@` picker offers: `reference` is `<chat>/<thread>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicChoice {
    pub reference: String,
    pub label: String,
    pub chat: String,
}

/// The `@` word being typed at the end of `text` (after nothing or a space): where it starts
/// and what follows the `@`.
pub fn at_query(text: &str) -> Option<(usize, &str)> {
    let at = text.rfind('@')?;
    let word = &text[at + 1..];
    let before_ok = at == 0 || text[..at].ends_with(char::is_whitespace);
    (before_ok && !word.contains(char::is_whitespace)).then_some((at, word))
}

fn has_at_ref(text: &str) -> bool {
    text.split_whitespace()
        .any(|w| w.starts_with('@') && w.len() > 1)
}

fn resume_or_fresh(t: &Thread) -> Switch {
    if t.session.is_empty() {
        Switch::Fresh
    } else {
        Switch::Resume(t.session.clone())
    }
}

/// "1,3", "1 3", "all", "none": the chosen entries, zero-based; `None` for anything else.
fn parse_pick(word: &str, count: usize) -> Option<Vec<usize>> {
    match word {
        "none" | "no" => return Some(Vec::new()),
        "all" => return Some((0..count).collect()),
        _ => {}
    }
    let mut out = Vec::new();
    for part in word
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|p| !p.is_empty())
    {
        let n: usize = part.parse().ok()?;
        if n == 0 || n > count {
            return None;
        }
        if !out.contains(&(n - 1)) {
            out.push(n - 1);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_topic_helpers_use_the_workspace_headless_settings() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".prism")).unwrap();
        std::fs::write(
            dir.path().join(".prism/prism.toml"),
            "[claude]\nmax_turns = 345\nbash_max_output_length = 1234",
        )
        .unwrap();
        for format in ["text", "json"] {
            let cmd = helper_command("fake", "sys", dir.path(), format);
            assert_eq!(cmd.get_args().last().unwrap(), format);
            let env: std::collections::HashMap<_, _> = cmd
                .get_envs()
                .filter_map(|(k, v)| Some((k.to_str().unwrap(), v?)))
                .collect();
            assert_eq!(env["CLAUDE_CODE_MAX_TURNS"], "345");
            assert_eq!(env["BASH_MAX_OUTPUT_LENGTH"], "1234");
            assert_eq!(env["DISABLE_AUTO_COMPACT"], "1");
            assert_eq!(env["CLAUDE_CODE_PROMPT_CACHE_TTL"], "5m");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_helper_that_never_reads_input_times_out() {
        use std::time::{Duration, Instant};
        let mut cmd = std::process::Command::new("sleep");
        cmd.arg("3");
        let start = Instant::now();
        let text = "x".repeat(4 * 1024 * 1024);
        let timeout = Duration::from_millis(100);
        assert_eq!(
            run_timed(cmd, &text, std::path::Path::new("."), timeout),
            None
        );
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    fn thread(label: &str, msgs: &[&str], files: &[&str], tokens: u64) -> Thread {
        Thread {
            id: "t1".into(),
            label: label.into(),
            messages: msgs.iter().map(|m| m.to_string()).collect(),
            files: files.iter().map(|f| f.to_string()).collect(),
            tokens,
            last_used: 1000,
            ..Thread::default()
        }
    }

    fn det(t: &Thread, msg: &str, now: u64) -> Verdict {
        Overlap {
            min_tokens: 2000,
            idle_secs: 3600,
        }
        .detect(&Observation {
            message: msg,
            thread: t,
            now,
        })
    }

    #[test]
    fn the_detector_uses_paths_words_idle_gap_and_size() {
        let t = thread(
            "fix login validation",
            &["fix the login validation in src/auth.rs"],
            &["/w/src/auth.rs"],
            50_000,
        );
        assert_eq!(
            det(&t, "now look at src/auth.rs again", 1100),
            Verdict::Same
        );
        assert_eq!(
            det(&t, "does the login validation reject empty passwords", 1100),
            Verdict::Same
        );
        assert_eq!(det(&t, "ok do that", 1100), Verdict::Same);
        assert_eq!(
            det(&t, "write the quarterly billing report spreadsheet", 1100),
            Verdict::Changed
        );
        assert_eq!(det(&t, "open docs/guide.md", 1100), Verdict::Changed);
        // One shared word out of five is not enough to call it the same, nor different.
        assert_eq!(
            det(&t, "login page colours fonts spacing layout", 1100),
            Verdict::Unsure
        );
        // A young thread has nothing to separate.
        let young = thread("x", &["y"], &[], 500);
        assert_eq!(
            det(
                &young,
                "write the quarterly billing report spreadsheet",
                1100
            ),
            Verdict::Same
        );
        // Idle for hours and sharing nothing: a new subject even for a short message.
        assert_eq!(
            det(&t, "weekend plans friends", 1000 + 7200),
            Verdict::Changed
        );
    }

    struct Always(Option<Verdict>);
    impl Judge for Always {
        fn judge(&self, _: &str, _: &[String], _: &str) -> Option<Verdict> {
            self.0
        }
    }

    #[test]
    fn the_judge_is_asked_only_when_the_detector_is_unsure() {
        let t = thread(
            "fix login validation",
            &["fix the login validation"],
            &[],
            50_000,
        );
        let o = |m| Observation {
            message: m,
            thread: &t,
            now: 1100,
        };
        let d = Overlap {
            min_tokens: 2000,
            idle_secs: 3600,
        };
        let j = Always(Some(Verdict::Changed));
        assert_eq!(
            decide(&d, Some(&j), &o("login page colours fonts spacing layout")),
            Verdict::Changed
        );
        assert_eq!(
            decide(&d, None, &o("login page colours fonts spacing layout")),
            Verdict::Unsure
        );
        assert_eq!(
            decide(
                &d,
                Some(&j),
                &o("does the login validation reject empty passwords")
            ),
            Verdict::Same
        );
        assert_eq!(
            decide(
                &d,
                Some(&Always(None)),
                &o("login page colours fonts spacing layout")
            ),
            Verdict::Unsure
        );
    }

    #[test]
    fn a_cold_cache_costs_more_to_carry_at_the_one_hour_write_and_a_new_thread_is_cheap() {
        let cfg = TopicsConfig::default();
        let warm = carry_cost(&cfg, 100_000, true);
        let cold = carry_cost(&cfg, 100_000, false);
        assert!((warm - 0.03).abs() < 1e-9 && (cold - 0.6).abs() < 1e-9);
        assert!(fresh_cost(&cfg) < warm);
    }

    #[test]
    fn picks_parse_numbers_all_and_none() {
        assert_eq!(parse_pick("1,3", 3), Some(vec![0, 2]));
        assert_eq!(parse_pick("2 2", 3), Some(vec![1]));
        assert_eq!(parse_pick("all", 2), Some(vec![0, 1]));
        assert_eq!(parse_pick("none", 2), Some(vec![]));
        assert_eq!(parse_pick("4", 3), None);
        assert_eq!(parse_pick("x", 3), None);
    }

    #[test]
    fn the_label_is_a_short_first_sentence_that_never_ends_on_a_filler() {
        assert_eq!(
            label_from("\n  fix the login validation in src/auth.rs please"),
            "fix the login validation in src/auth.rs"
        );
        // T-01: these read as broken before.
        assert_eq!(
            label_from("Recommend an audio mixer for a home recording studio."),
            "Recommend an audio mixer"
        );
        assert_eq!(
            label_from("Which TV size suits a 3 metre viewing distance? One sentence."),
            "Which TV size suits"
        );
        assert_eq!(label_from("Say hello. Then more."), "Say hello");
    }

    #[test]
    fn a_turn_keeps_its_backend_and_the_files_its_edits_changed() {
        use serde_json::json;
        assert_eq!(
            changed_path("Edit", &json!({"file_path": "/w/a.rs"})).as_deref(),
            Some("/w/a.rs")
        );
        assert_eq!(
            changed_path("write", &json!({"path": "b.md"})).as_deref(),
            Some("b.md")
        );
        assert_eq!(changed_path("Read", &json!({"file_path": "a.rs"})), None);
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let mut t = Topics::open(&ws, &TopicsConfig::default(), "claude", None).unwrap();
        t.message("first question here", 10);
        t.turn_done("s1", 500, &[], "ok", 11);
        t.record_turn("s1", "pi", &["a.rs".into(), "b.rs".into()]);
        t.record_turn("s1", "", &["a.rs".into()]);
        let again = Index::load(&ws, &t.index.chat).unwrap();
        let th = again.threads.iter().find(|x| x.session == "s1").unwrap();
        assert_eq!(th.backend, "pi");
        assert_eq!(th.changed, ["b.rs", "a.rs"], "deduped, latest last");
    }

    #[test]
    fn a_failed_chat_save_reaches_the_user_as_a_note() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let mut t = Topics::open(&ws, &TopicsConfig::default(), "claude", None).unwrap();
        let ok = t.message("first question here", 10);
        assert!(!ok.quiet.iter().any(|n| n.contains("could not save")));
        // The topic folder cannot be written: a file stands where it should be.
        let dir = topic_file(&ws, &t.index.chat, "x")
            .parent()
            .unwrap()
            .to_path_buf();
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::write(&dir, "in the way").unwrap();
        t.turn_done("s1", 500, &[], "ok", 11);
        let r = t.message("second question here", 12);
        assert!(
            r.quiet
                .iter()
                .any(|n| n.contains("could not save this chat")),
            "{:?}",
            r.quiet
        );
        // The index cannot be written either.
        let index = Index::path(&ws, &t.index.chat);
        std::fs::remove_file(&index).unwrap();
        std::fs::create_dir(&index).unwrap();
        t.turn_done("s1", 500, &[], "again", 13);
        let r = t.message("third question here", 14);
        assert!(r
            .quiet
            .iter()
            .any(|n| n.contains("could not save this chat")));
    }

    /// A topic file that cannot be read for a moment (an antivirus or sync program holding it)
    /// is never replaced by the turn alone: the turn waits and is written with the next one.
    #[cfg(unix)]
    #[test]
    fn a_topic_file_that_cannot_be_read_keeps_its_history() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let mut t = Topics::open(&ws, &TopicsConfig::default(), "claude", None).unwrap();
        for (i, m) in ["alpha question", "beta question", "gamma question"]
            .iter()
            .enumerate()
        {
            t.message(m, 10 + i as u64);
            t.turn_done("s1", 500, &[], &format!("echo {m}"), 11 + i as u64);
        }
        let f = topic_file(&ws, &t.index.chat, "t1");
        let before = std::fs::read_to_string(&f).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&f).is_ok() {
            return; // a user that ignores permissions: nothing to show
        }
        t.message("delta question", 20);
        let r = t.message("epsilon question", 22);
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            before,
            "left as it was"
        );
        assert!(
            r.quiet
                .iter()
                .any(|n| n.contains("could not save this chat")),
            "{:?}",
            r.quiet
        );
        // Readable again: the held turns are written, after the history.
        t.turn_done("s1", 500, &[], "echo epsilon", 23);
        let after = std::fs::read_to_string(&f).unwrap();
        for m in ["alpha", "beta", "gamma", "delta", "epsilon"] {
            assert!(
                after.contains(&format!("## user\n{m} question\n")),
                "{m}: {after}"
            );
        }
        assert!(after.find("gamma").unwrap() < after.find("delta").unwrap());
        assert!(after.ends_with("## assistant\necho epsilon\n"), "{after}");

        // An edit (rewind, move, delete) stops with an error and changes nothing.
        let before = std::fs::read_to_string(&f).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o000)).unwrap();
        let ed = crate::topic_edit::Editor::new(&ws, &t.cfg);
        assert!(ed.rewind(&t.index.chat, "t1", 0).is_err());
        assert!(ed
            .move_messages(&t.index.chat, "t1", &[0], crate::topic_edit::Target::Delete)
            .is_err());
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), before);
    }

    /// An index that is cut short never makes the chat drop out of the lists: it is copied aside
    /// and made again from the topics, and the chat says so.
    #[test]
    fn a_chat_whose_index_does_not_parse_is_made_again_from_its_topics() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let mut t = Topics::open(&ws, &TopicsConfig::default(), "claude", None).unwrap();
        t.message("alpha question here", 10);
        t.turn_done("s1", 500, &[], "echo alpha", 11);
        t.message("beta question here", 12);
        t.turn_done("s1", 500, &[], "echo beta", 13);
        let chat = t.index.chat.clone();
        let label = t.index.threads[0].label.clone();
        let path = Index::path(&ws, &chat);
        std::fs::write(&path, "{\"chat\":\"x\",\"thr").unwrap();
        let all = Index::all(&ws);
        assert_eq!(all.len(), 1, "the chat is still listed");
        let idx = &all[0];
        assert_eq!(idx.chat, chat);
        assert_eq!(idx.threads[0].label, label);
        assert_eq!(
            idx.threads[0].messages,
            ["alpha question here", "beta question here"]
        );
        assert_eq!(idx.threads[0].turns, 2);
        let kept: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("index.json.unreadable-")
            })
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(
            std::fs::read_to_string(kept[0].path()).unwrap(),
            "{\"chat\":\"x\",\"thr"
        );
        let topic = std::fs::read_to_string(topic_file(&ws, &chat, "t1")).unwrap();
        assert!(topic.contains("## user\nalpha question here\n"), "{topic}");
        assert!(
            topic.contains("## note\nPrism could not read this chat's list of topics"),
            "{topic}"
        );
        // Once made again it parses: no second copy.
        assert!(Index::load(&ws, &chat).is_some());
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap())
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().contains(".unreadable-"))
                .count(),
            1
        );
    }

    #[test]
    fn a_recovered_chat_is_seeded_with_the_turns_of_its_session() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let mut t = Topics::open(&ws, &TopicsConfig::default(), "claude", Some("old-sid")).unwrap();
        let turns = vec![
            (
                "one".to_string(),
                "answer one".to_string(),
                "m1".to_string(),
            ),
            (
                "two".to_string(),
                "answer two".to_string(),
                "m2".to_string(),
            ),
        ];
        t.seed(&turns, 5);
        assert_eq!(t.index.current().messages.len(), 2);
        assert_eq!(t.index.current().session, "old-sid");
        let crate::topic_edit::Block::Turn { meta, .. } = t.blocks().remove(1) else {
            panic!("not a turn")
        };
        let meta = crate::topic_edit::TurnMeta::parse(&meta).expect("meta");
        assert_eq!(meta.msg, "m2");
        assert_eq!(meta.session, "old-sid");
        // A thread that has messages is left alone.
        t.seed(&turns, 5);
        assert_eq!(t.index.current().messages.len(), 2);
    }

    #[test]
    fn a_topic_is_a_plain_file_with_a_brief() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let mut t = Topics::open(&ws, &TopicsConfig::default(), "claude", None).unwrap();
        let r = t.message("first question here", 10);
        assert_eq!(r.send.as_deref(), Some("first question here"));
        t.turn_done("s1", 5000, &["a.rs".into()], "the answer", 11);
        let file =
            std::fs::read_to_string(tmp.path().join(topic_file_rel(&t.index.chat, "t1"))).unwrap();
        assert_eq!(
            file,
            format!("# first question here\nchat: {}\nbrief: first question here: first, question\nfiles touched: a.rs\n=====\n\n## user\nfirst question here\n\n## assistant\nthe answer\n", t.index.chat)
        );
    }

    #[test]
    fn the_agent_is_told_the_topics_by_full_path_again_when_they_change() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let mut t = Topics::open(&ws, &TopicsConfig::default(), "claude", None).unwrap();
        t.message("which audio mixer should I buy", 10);
        t.turn_done("s1", 500, &[], "The MG10.", 11);
        t.command("/new-topic soup");
        let first = t.message("tomato soup", 12).send.unwrap();
        let file = tmp.path().join(topic_file_rel(&t.index.chat, "t1"));
        assert!(first.contains(&file.display().to_string()), "{first}");
        assert!(first.contains("search them with grep"), "{first}");
        t.turn_done("s2", 500, &[], "ok", 13);
        // Nothing new: the session has the line already.
        assert_eq!(t.message("more salt?", 14).send.unwrap(), "more salt?");
        t.turn_done("s2", 500, &[], "ok", 15);
        // "we talked about" needs no @: the line is in the session; an @ brings it again.
        let at = t.message("@mixer what did we say?", 16).send.unwrap();
        assert!(at.contains("which audio mixer"), "{at}");
    }

    /// A chat with a big TV topic and a mixer topic; now on the mixer topic.
    fn two_topics(tmp: &std::path::Path) -> Topics {
        let ws = Workspace::at(tmp);
        std::fs::create_dir_all(ws.dir()).unwrap();
        let cfg = TopicsConfig {
            judge: "off".into(),
            ..TopicsConfig::default()
        };
        let mut t = Topics::open(&ws, &cfg, "claude", None).unwrap();
        t.message("let us research TVs", 10);
        t.turn_done("s1", 60_000, &[], "ok", 11);
        t.command("/new-topic");
        t.message("which audio mixer for surround", 12);
        t.turn_done("s2", 60_000, &[], "ok", 13);
        t
    }

    #[test]
    fn the_card_names_the_topics_and_ticks_the_related_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let mut t = two_topics(tmp.path());
        let r = t.message("I bought the TV", 14);
        assert!(r.send.is_none() && r.ask.is_some(), "{r:?}");
        let c = t.card().unwrap();
        assert_eq!(
            c.why,
            "This looks like your earlier topic \"let us research TVs\"."
        );
        assert_eq!(c.current, "which audio mixer for surround");
        assert_eq!(c.matched.as_ref().unwrap().1, "let us research TVs");
        assert!(c.default_move);
        let ticked: Vec<&str> = c
            .topics
            .iter()
            .filter(|x| x.related)
            .map(|x| x.label.as_str())
            .collect();
        // The TV topic shares "tv"; the current topic is always offered ticked.
        assert_eq!(
            ticked,
            ["let us research TVs", "which audio mixer for surround"]
        );
        assert!(c.hint.contains("Moving resumes"), "{}", c.hint);
        let r = t.choose(CardChoice::Move(c.matched.unwrap().0)).unwrap();
        assert_eq!(r.switch, Some(Switch::Resume("s1".into())));
        assert_eq!(r.shown.as_deref(), Some("I bought the TV"));
        assert!(t.card().is_none());
    }

    #[test]
    fn a_message_about_an_earlier_topic_offers_to_move_there() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let cfg = TopicsConfig {
            judge: "off".into(),
            min_tokens: 100,
            offer_tokens: 100,
            ..TopicsConfig::default()
        };
        let mut t = Topics::open(&ws, &cfg, "claude", None).unwrap();
        t.message(
            "Which TV size suits a 3 metre viewing distance? One sentence.",
            10,
        );
        t.turn_done("s1", 3684, &[], "ok", 11);
        t.message("Recommend an audio mixer for a home recording studio.", 12);
        let c = t.card().expect("offer");
        let r = t
            .choose(CardChoice::New {
                name: c.suggested,
                bring: vec![],
            })
            .unwrap();
        assert!(r.send.is_some());
        t.turn_done("s2", 3880, &[], "ok", 13);
        t.message("For the TV at that 3 metre distance: OLED or LED?", 14);
        let c = t.card().expect("a move card");
        assert!(c.default_move, "{c:?}");
    }

    #[test]
    fn keep_and_new_on_the_card() {
        let tmp = tempfile::tempdir().unwrap();
        let mut t = two_topics(tmp.path());
        t.message("I bought the TV", 14);
        let r = t.choose(CardChoice::Keep).unwrap();
        assert!(r.switch.is_none());
        assert!(r.send.unwrap().ends_with("I bought the TV"));
        assert!(t
            .index
            .current()
            .label
            .starts_with("which audio mixer for surround"));
        let tmp = tempfile::tempdir().unwrap();
        let mut t = two_topics(tmp.path());
        t.message("I bought the TV", 16);
        let tv = t.index.threads[0].id.clone();
        let r = t
            .choose(CardChoice::New {
                name: "purchases".into(),
                bring: vec![tv],
            })
            .unwrap();
        assert_eq!(r.switch, Some(Switch::Fresh));
        let send = r.send.unwrap();
        assert!(
            send.starts_with("Brought along from earlier topics"),
            "{send}"
        );
        assert!(send.contains("- let us research TVs: "), "{send}");
        assert_eq!(t.index.current().label, "purchases");
    }

    #[test]
    fn other_chats_are_hidden_whole_and_an_import_opens_one_topic_file() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        for chat in ["old", "older"] {
            let dir = ws.dir().join("chats").join(chat).join("topics");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("t1.md"), "a").unwrap();
            std::fs::write(dir.join("t2.md"), "b").unwrap();
            std::fs::write(ws.dir().join("chats").join(chat).join("index.json"), "{}").unwrap();
        }
        let mut t = Topics::open(&ws, &TopicsConfig::default(), "claude", None).unwrap();
        let names = |t: &Topics| -> Vec<String> {
            t.hide_paths()
                .iter()
                .map(|p| {
                    p.strip_prefix(ws.dir().join("chats"))
                        .unwrap()
                        .display()
                        .to_string()
                        .replace('\\', "/")
                })
                .collect()
        };
        assert_eq!(names(&t), ["old", "older"]);
        std::fs::create_dir_all(ws.dir().join("chats/old/uploads")).unwrap();
        t.index.imported.push("old/t2".into());
        assert_eq!(
            names(&t),
            ["old/index.json", "old/topics/t1.md", "old/uploads", "older"]
        );
        let all = TopicsConfig {
            search: "all".into(),
            ..TopicsConfig::default()
        };
        let t = Topics::open(&ws, &all, "claude", None).unwrap();
        assert_eq!(names(&t), ["old/uploads"]);
    }

    #[test]
    fn an_at_reference_names_the_topic_file_and_opens_it_once() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let old = Index {
            chat: "old".into(),
            threads: vec![Thread {
                id: "t2".into(),
                label: "tax forms".into(),
                messages: vec!["help with the forms".into()],
                ..Thread::default()
            }],
            ..Index::default()
        };
        old.save(&ws).unwrap();
        let mut t = Topics::open(&ws, &TopicsConfig::default(), "claude", None).unwrap();
        let (line, restart) = t.reference("old/t2").unwrap();
        assert!(
            line.contains("topic tax forms") && line.contains(".prism/chats/old/topics/t2.md"),
            "{line}"
        );
        assert!(
            !line.contains("help with the forms"),
            "a pointer, not the text: {line}"
        );
        assert!(
            restart,
            "the other chat's file was just opened to the agent"
        );
        assert!(t.index.imported.contains(&"old/t2".to_string()));
        let (_, again) = t.reference("old/t2").unwrap();
        assert!(!again, "already open");
        assert!(t.reference("old/nope").is_none());
        assert!(t.reference("nochat/t1").is_none());
    }

    #[test]
    fn the_at_picker_lists_topics_with_words_and_filters_by_what_is_typed() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let mk = |chat: &str, id: &str, label: &str, msgs: &[&str]| Index {
            chat: chat.into(),
            threads: vec![Thread {
                id: id.into(),
                label: label.into(),
                messages: msgs.iter().map(|m| m.to_string()).collect(),
                ..Thread::default()
            }],
            ..Index::default()
        };
        mk("a", "t1", "tax forms", &["help"]).save(&ws).unwrap();
        mk("b", "t1", "garden plan", &["hi"]).save(&ws).unwrap();
        mk("c", "t1", "empty one", &[]).save(&ws).unwrap();
        let all = Topics::pickable(&ws, "a", "");
        let refs: Vec<_> = all.iter().map(|c| c.reference.as_str()).collect();
        assert!(refs.contains(&"a/t1") && refs.contains(&"b/t1"), "{refs:?}");
        assert!(
            !refs.contains(&"c/t1"),
            "a topic nobody wrote in is not offered"
        );
        let here = all.iter().find(|c| c.reference == "a/t1").unwrap();
        assert_eq!(
            (here.label.as_str(), here.chat.as_str()),
            ("tax forms", "This chat")
        );
        let some = Topics::pickable(&ws, "a", "GARD");
        assert_eq!(some.len(), 1);
        assert_eq!(some[0].reference, "b/t1");
    }

    #[test]
    fn at_query_is_the_at_word_at_the_end() {
        assert_eq!(at_query("see @ta"), Some((4, "ta")));
        assert_eq!(at_query("@"), Some((0, "")));
        assert_eq!(at_query("mail me@x"), None);
        assert_eq!(at_query("@done and more"), None);
        assert_eq!(at_query("plain"), None);
    }
}
