//! Moving, merging, extracting and deleting topics and messages (the sidebar's right-click menus,
//! message selection, and the `/topic:*` and `/msg:*` commands).
//!
//! A backend session's history cannot be edited, so every edit works on the prism's own files:
//! the topic files (`.prism/chats/<chat>/topics/<thread>.md`) and the chat indexes. Messages that
//! leave a topic leave a one-line note behind ("3 messages moved to ..."), and the place they go to
//! gets them appended after a note ("3 messages moved here from ..."). A session never replays
//! them: the topic that received them is marked `moved_in`, so the access line names its own file
//! and the agent finds them by search, as with imported topics. Briefs are written again after
//! every edit. A message here is one turn: what the person wrote and the answer to it.

use crate::config::TopicsConfig;
use crate::templates;
use crate::topics::{
    chats_dir, header, make_brief, now, topic_file, topic_file_rel, ForkFrom, Index, Thread,
    MAX_MESSAGES, MAX_MESSAGE_CHARS, TURN_MARK,
};
use crate::workspace::Workspace;
use anyhow::{bail, Context, Result};

/// A piece of a topic file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// One message of the person and the answer to it (either may be empty), and the turn's
    /// times, cost and tool calls as a window saw them (`meta`: raw JSON, empty when unknown).
    Turn {
        user: String,
        answer: String,
        meta: String,
    },
    /// A one-line marker: messages moved here, moved away or deleted.
    Note(String),
}

/// Where selected messages go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// An existing topic (of this chat or another).
    Topic { chat: String, topic: String },
    /// A new topic of `chat` called `label`.
    NewTopic { chat: String, label: String },
    /// A new chat (one topic called `label`): the wall between chats keeps it apart.
    NewChat { label: String },
    /// Gone: removed from the topic file, a note left in their place.
    Delete,
}

/// What [`Editor::rewind`] took out of a topic: the turns, oldest first (what the person wrote
/// and the turn's meta), whether anything was said before them, and where the next session
/// continues from (`None`: a fresh one).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cut {
    pub dropped: Vec<(String, Option<TurnMeta>)>,
    pub had_history: bool,
    pub from: Option<ForkFrom>,
}

/// Where an edit put things: the chat and topic (empty for a delete) and how many messages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Done {
    pub count: usize,
    pub chat: String,
    pub topic: String,
}

/// The line after an answer that keeps what a window showed with it: when it was asked and
/// answered, the cost and token counts, and the tool calls. An HTML comment, so a reader of the
/// topic file (the agent, a person) skips it; it moves with its turn.
const META_OPEN: &str = "<!-- prism-turn ";
/// The marker written before the rename; still read.
const META_OPEN_OLD: &str = "<!-- harness-turn ";
const META_CLOSE: &str = " -->";

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TurnMeta {
    /// Unix seconds the message was sent and the answer ended.
    #[serde(default)]
    pub asked: u64,
    #[serde(default)]
    pub at: u64,
    #[serde(default)]
    pub cost_usd: f64,
    /// Everything the turn sent the model: its new input, cache reads and cache writes (the
    /// measure the context bar uses).
    #[serde(default)]
    pub input_tokens: u64,
    /// Of `input_tokens`, the part that was neither read from nor written to a cache.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub uncached_input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    /// (tool name, one line about the call).
    #[serde(default)]
    pub tools: Vec<(String, String)>,
    /// The checkpoint taken before a Code turn that changed files (see `checkpoint.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<String>,
    /// The backend session that answered, and the backend that ran it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub backend: String,
    /// The backend's id of the turn's last assistant message (Claude only): a session can be
    /// continued up to here (Edit, Resend and Branch from here).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub msg: String,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl TurnMeta {
    /// The comment line for the topic file.
    pub fn line(&self) -> String {
        let json = serde_json::to_string(self).unwrap_or_default();
        // `-->` can only sit inside a JSON string; `\u003e` keeps the comment whole.
        format!(
            "{META_OPEN}{}{META_CLOSE}",
            json.replace("-->", "--\\u003e")
        )
    }

    /// A block's `meta` read back (`None`: none, or not readable).
    pub fn parse(meta: &str) -> Option<Self> {
        serde_json::from_str(meta).ok()
    }
}

/// The blocks of a topic file, oldest first. Headings are lines of their own (`## user`,
/// `## assistant`, `## note`); an answer joins the message before it.
/// For showing: a file that cannot be read shows as empty. Code that writes the topic back uses
/// [`try_read_blocks`].
pub fn read_blocks(ws: &Workspace, chat: &str, topic: &str) -> Vec<Block> {
    try_read_blocks(ws, chat, topic).unwrap_or_default()
}

/// The blocks of a topic file; a missing file has none. A file that exists and cannot be read is
/// an error, so an edit never writes the topic back without what it could not read.
pub fn try_read_blocks(ws: &Workspace, chat: &str, topic: &str) -> Result<Vec<Block>> {
    let text = crate::statefile::read_text(&topic_file(ws, chat, topic))?.unwrap_or_default();
    Ok(parse_blocks(
        text.split_once(TURN_MARK).map_or("", |(_, b)| b),
    ))
}

/// The latest answered turns of a topic, oldest first, as `User:` / `Assistant:` lines, that fit
/// in `budget` chars (the newest one cut to fit when it alone does not), and whether older turns
/// were left out. A last message without an answer (the one being sent) is not taken.
pub fn recent_turns(ws: &Workspace, chat: &str, topic: &str, budget: usize) -> (String, bool) {
    let mut turns: Vec<(String, String)> = read_blocks(ws, chat, topic)
        .into_iter()
        .filter_map(|b| match b {
            Block::Turn { user, answer, .. } => Some((crate::modes::split_device(&user), answer)),
            Block::Note(_) => None,
        })
        .collect();
    if turns.last().is_some_and(|(_, a)| a.is_empty()) {
        turns.pop();
    }
    let render = |(u, a): &(String, String)| format!("User: {u}\n\nAssistant: {a}");
    let mut kept: Vec<String> = Vec::new();
    let mut used = 0;
    let mut older = false;
    for t in turns.iter().rev() {
        let text = render(t);
        let len = text.chars().count() + 2;
        if used + len > budget {
            if kept.is_empty() && budget > 0 {
                let cut: String = text.chars().take(budget.saturating_sub(2)).collect();
                kept.push(format!("{cut} …"));
            }
            older = true;
            break;
        }
        used += len;
        kept.push(text);
    }
    kept.reverse();
    (kept.join("\n\n"), older)
}

pub(crate) fn parse_blocks(body: &str) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    let mut who: Option<&str> = None;
    let mut buf: Vec<&str> = Vec::new();
    let flush = |out: &mut Vec<Block>, who: Option<&str>, buf: &mut Vec<&str>| {
        let mut meta = String::new();
        if who == Some("assistant") {
            buf.retain(|l| {
                match l
                    .strip_prefix(META_OPEN)
                    .or_else(|| l.strip_prefix(META_OPEN_OLD))
                    .and_then(|r| r.strip_suffix(META_CLOSE))
                {
                    Some(m) => {
                        meta = m.to_string();
                        false
                    }
                    None => true,
                }
            });
        }
        let text = buf.join("\n").trim().to_string();
        buf.clear();
        match who {
            Some("user") => out.push(Block::Turn {
                user: text,
                answer: String::new(),
                meta: String::new(),
            }),
            Some("assistant") if text.is_empty() && meta.is_empty() => {}
            Some("assistant") => match out.last_mut() {
                Some(Block::Turn {
                    answer, meta: m, ..
                }) => {
                    if !answer.is_empty() && !text.is_empty() {
                        answer.push_str("\n\n");
                    }
                    answer.push_str(&text);
                    if !meta.is_empty() {
                        *m = meta;
                    }
                }
                _ => out.push(Block::Turn {
                    user: String::new(),
                    answer: text,
                    meta,
                }),
            },
            Some("note") if !text.is_empty() => out.push(Block::Note(text)),
            _ => {}
        }
    };
    for line in body.lines() {
        let head = match line {
            "## user" => Some("user"),
            "## assistant" => Some("assistant"),
            "## note" => Some("note"),
            _ => None,
        };
        match head {
            Some(h) => {
                flush(&mut out, who, &mut buf);
                who = Some(h);
            }
            None => buf.push(line),
        }
    }
    flush(&mut out, who, &mut buf);
    out
}

fn join_blocks(blocks: &[Block]) -> String {
    let mut out = String::new();
    for b in blocks {
        match b {
            Block::Turn { user, answer, meta } => {
                if !user.is_empty() {
                    out.push_str(&format!("\n## user\n{user}\n"));
                }
                let meta = if meta.is_empty() {
                    String::new()
                } else {
                    format!("{META_OPEN}{meta}{META_CLOSE}\n")
                };
                if !answer.is_empty() || !meta.is_empty() {
                    out.push_str(&format!("\n## assistant\n{answer}\n{meta}"));
                }
            }
            Block::Note(n) => out.push_str(&format!("\n## note\n{n}\n")),
        }
    }
    out
}

fn turns(blocks: &[Block]) -> impl Iterator<Item = &Block> {
    blocks.iter().filter(|b| matches!(b, Block::Turn { .. }))
}

/// The topic edits of one workspace.
pub struct Editor<'a> {
    pub ws: &'a Workspace,
    pub cfg: &'a TopicsConfig,
}

/// Loaded chat indexes, saved together at the end of an edit.
struct Open {
    list: Vec<Index>,
}

impl Open {
    fn get(&mut self, ws: &Workspace, chat: &str) -> Result<&mut Index> {
        if let Some(i) = self.list.iter().position(|i| i.chat == chat) {
            return Ok(&mut self.list[i]);
        }
        let idx = Index::load(ws, chat).context("no such chat")?;
        self.list.push(idx);
        Ok(self.list.last_mut().expect("just pushed"))
    }

    fn save(&self, ws: &Workspace) -> Result<()> {
        for i in &self.list {
            i.save(ws)?;
        }
        Ok(())
    }
}

impl<'a> Editor<'a> {
    pub fn new(ws: &'a Workspace, cfg: &'a TopicsConfig) -> Self {
        Self { ws, cfg }
    }

    fn msg(&self, key: &str, vars: &[(&str, &str)]) -> String {
        templates::message(Some(self.ws), key, vars)
    }

    /// `"Chat / Topic"` as a person reads it (the topic alone when the chat has its name).
    fn place(&self, idx: &Index, topic: &str) -> String {
        let label = idx.thread(topic).map_or("", |t| t.label.as_str());
        let chat = idx.name();
        if chat == label || label.is_empty() {
            chat
        } else {
            format!("{chat} / {label}")
        }
    }

    fn note(&self, key: &str, count: usize, place: &str) -> Block {
        let what = if count == 1 { "message" } else { "messages" };
        Block::Note(self.msg(
            key,
            &[
                ("count", &count.to_string()),
                ("what", what),
                ("place", place),
            ],
        ))
    }

    /// Write `blocks` as the topic's file and bring the index in step: the person's messages,
    /// the count, and a brief written again.
    fn write(&self, idx: &mut Index, topic: &str, blocks: &[Block]) -> Result<()> {
        let Some(t) = idx.threads.iter_mut().find(|t| t.id == topic) else {
            return Ok(());
        };
        let mut msgs: Vec<String> = turns(blocks)
            .filter_map(|b| match b {
                Block::Turn { user, .. } if !user.is_empty() => {
                    Some(user.chars().take(MAX_MESSAGE_CHARS).collect())
                }
                _ => None,
            })
            .collect();
        let extra = msgs.len().saturating_sub(MAX_MESSAGES);
        msgs.drain(..extra);
        t.messages = msgs;
        t.turns = turns(blocks).count();
        t.brief = if t.messages.is_empty() {
            String::new()
        } else {
            make_brief(self.ws, self.cfg, t)
        };
        t.brief_at = t.turns;
        let path = topic_file(self.ws, &idx.chat, topic);
        let t = t.clone();
        crate::statefile::write(
            &path,
            format!("{}{}", header(&idx.chat, &t), join_blocks(blocks)).as_bytes(),
        )
    }

    fn blocks(&self, chat: &str, topic: &str) -> Result<Vec<Block>> {
        try_read_blocks(self.ws, chat, topic)
    }

    fn new_chat_id(&self) -> String {
        crate::topics::new_chat_id(self.ws)
    }

    pub fn rename_topic(&self, chat: &str, topic: &str, label: &str) -> Result<()> {
        let _held = crate::topics::lock_chats(self.ws, &[chat])?;
        let label = label.trim();
        if label.is_empty() {
            bail!("a topic needs a name");
        }
        let mut idx = Index::load(self.ws, chat).context("no such chat")?;
        let first = idx
            .threads
            .iter()
            .find(|t| !t.label.is_empty())
            .map(|t| t.id.clone());
        let t = idx
            .threads
            .iter_mut()
            .find(|t| t.id == topic)
            .context("no such topic")?;
        t.label = label.to_string();
        // A chat named after its first topic (never renamed itself) follows it.
        if first.as_deref() == Some(topic) && idx.name.is_empty() {
            idx.name = label.to_string();
        }
        let blocks = self.blocks(chat, topic)?;
        self.write(&mut idx, topic, &blocks)?;
        idx.save(self.ws)
    }

    pub fn rename_chat(&self, chat: &str, name: &str) -> Result<()> {
        let _held = crate::topics::lock_chats(self.ws, &[chat])?;
        let name = name.trim();
        if name.is_empty() {
            bail!("a chat needs a name");
        }
        let mut idx = Index::load(self.ws, chat).context("no such chat")?;
        idx.name = name.to_string();
        idx.save(self.ws)
    }

    /// The chat's folder goes, and any other chat's import of its topics.
    pub fn delete_chat(&self, chat: &str) -> Result<()> {
        let _held = crate::topics::lock_chats(self.ws, &[chat])?;
        let dir = chats_dir(self.ws).join(chat);
        if !dir.join("index.json").exists() {
            bail!("no such chat");
        }
        std::fs::remove_dir_all(&dir)?;
        self.forget_imports(|r| r.split_once('/').is_some_and(|(c, _)| c == chat))
    }

    fn forget_imports(&self, gone: impl Fn(&str) -> bool) -> Result<()> {
        for mut idx in Index::all(self.ws) {
            let before = idx.imported.len();
            idx.imported.retain(|r| !gone(r));
            if idx.imported.len() != before {
                idx.save(self.ws)?;
            }
        }
        Ok(())
    }

    /// A new, empty topic in `chat` (the chat's current topic stays). Its id.
    pub fn new_topic(&self, chat: &str, label: &str) -> Result<String> {
        let _held = crate::topics::lock_chats(self.ws, &[chat])?;
        let mut idx = Index::load(self.ws, chat).context("no such chat")?;
        let backend = backend_of(&idx);
        let id = add_thread(&mut idx, label.trim(), &backend);
        let blocks: Vec<Block> = Vec::new();
        self.write(&mut idx, &id, &blocks)?;
        idx.save(self.ws)?;
        Ok(id)
    }

    /// Let `into` search the topic `topic` of `from` (access only, as `/topic:import`).
    pub fn import_topic(&self, into: &str, from: &str, topic: &str) -> Result<()> {
        let _held = crate::topics::lock_chats(self.ws, &[into])?;
        if into == from {
            bail!("that topic is in this chat already");
        }
        let mut idx = Index::load(self.ws, into).context("no such chat")?;
        let r = format!("{from}/{topic}");
        if !idx.imported.contains(&r) {
            idx.imported.push(r);
        }
        idx.save(self.ws)
    }

    /// Move the messages `picked` (positions among the topic's messages, from 0) of `topic` in
    /// `chat` to `to`. The source keeps a one-line note where they were.
    pub fn move_messages(
        &self,
        chat: &str,
        topic: &str,
        picked: &[usize],
        to: Target,
    ) -> Result<Done> {
        let target = match &to {
            Target::Topic { chat, .. } | Target::NewTopic { chat, .. } => Some(chat.as_str()),
            _ => None,
        };
        let _held = crate::topics::lock_chats(self.ws, &[chat, target.unwrap_or(chat)])?;
        let mut open = Open { list: Vec::new() };
        let src = open.get(self.ws, chat)?.clone();
        if src.thread(topic).is_none() {
            bail!("no such topic");
        }
        let blocks = self.blocks(chat, topic)?;
        let mut taken = Vec::new();
        let mut kept = Vec::new();
        let mut at = None;
        let mut n = 0;
        for b in blocks {
            if matches!(b, Block::Turn { .. }) {
                if picked.contains(&n) {
                    at.get_or_insert(kept.len());
                    taken.push(b);
                } else {
                    kept.push(b);
                }
                n += 1;
            } else {
                kept.push(b);
            }
        }
        let Some(at) = at else {
            bail!("no such message");
        };
        let count = taken.len();
        let from_place = self.place(&src, topic);
        let backend = src
            .thread(topic)
            .map(|t| t.backend.clone())
            .unwrap_or_default();
        // Where they go.
        let (dchat, dtopic) = match &to {
            Target::Delete => (String::new(), String::new()),
            Target::Topic { chat: c, topic: t } => {
                if c == chat && t == topic {
                    bail!("that is the same topic");
                }
                let idx = open.get(self.ws, c)?;
                if idx.thread(t).is_none() {
                    bail!("no such topic");
                }
                (c.clone(), t.clone())
            }
            Target::NewTopic { chat: c, label } => {
                let idx = open.get(self.ws, c)?;
                let id = add_thread(idx, label.trim(), &backend);
                (c.clone(), id)
            }
            Target::NewChat { label } => {
                let id = self.new_chat_id();
                let mut idx = Index::fresh(&id, &backend, "");
                idx.threads[0].label = label.trim().to_string();
                idx.name = label.trim().to_string();
                open.list.push(idx);
                (id, "t1".to_string())
            }
        };
        let note = if dchat.is_empty() {
            self.note("topic_note_deleted", count, "")
        } else {
            let didx = open.get(self.ws, &dchat)?.clone();
            self.note("topic_note_moved_out", count, &self.place(&didx, &dtopic))
        };
        kept.insert(at, note);
        // Read where they go before the source changes, so a file that cannot be read stops the
        // move with nothing changed.
        let mut dest = if dchat.is_empty() {
            Vec::new()
        } else {
            self.blocks(&dchat, &dtopic)?
        };
        self.write(open.get(self.ws, chat)?, topic, &kept)?;
        if !dchat.is_empty() {
            dest.push(self.note("topic_note_moved_in", count, &from_place));
            dest.extend(taken);
            let idx = open.get(self.ws, &dchat)?;
            if let Some(t) = idx.threads.iter_mut().find(|t| t.id == dtopic) {
                t.moved_in = true;
                t.last_used = t.last_used.max(now());
            }
            self.write(idx, &dtopic, &dest)?;
        }
        open.save(self.ws)?;
        Ok(Done {
            count,
            chat: dchat,
            topic: dtopic,
        })
    }

    /// Every message of `from` goes to `into` (same chat), `into`'s brief is written again, and
    /// `from` is gone (links and `/topic:back` follow to `into`).
    pub fn merge_topic(&self, chat: &str, from: &str, into: &str) -> Result<Done> {
        let _held = crate::topics::lock_chats(self.ws, &[chat])?;
        if from == into {
            bail!("that is the same topic");
        }
        let mut idx = Index::load(self.ws, chat).context("no such chat")?;
        let a = idx.thread(from).cloned().context("no such topic")?;
        idx.thread(into).context("no such topic")?;
        let mut dest = self.blocks(chat, into)?;
        let src: Vec<Block> = self
            .blocks(chat, from)?
            .into_iter()
            .filter(|b| matches!(b, Block::Turn { .. }))
            .collect();
        let count = src.len();
        if count > 0 {
            dest.push(self.note("topic_note_moved_in", count, &self.place(&idx, from)));
            dest.extend(src);
        }
        if let Some(b) = idx.threads.iter_mut().find(|t| t.id == into) {
            for f in &a.files {
                if !b.files.contains(f) {
                    b.files.push(f.clone());
                }
            }
            b.moved_in |= count > 0;
            b.last_used = b.last_used.max(a.last_used);
        }
        self.write(&mut idx, into, &dest)?;
        remove_thread(&mut idx, from, Some(into));
        let _ = std::fs::remove_file(topic_file(self.ws, chat, from));
        idx.save(self.ws)?;
        self.forget_imports(|r| r == format!("{chat}/{from}"))?;
        Ok(Done {
            count,
            chat: chat.into(),
            topic: into.into(),
        })
    }

    /// The whole topic goes to chat `to` as a new topic there (same name and brief, a fresh
    /// session: the moved messages reach the agent by search).
    pub fn move_topic(&self, chat: &str, topic: &str, to: &str) -> Result<Done> {
        let _held = crate::topics::lock_chats(self.ws, &[chat, to])?;
        if chat == to {
            bail!("that topic is in this chat already");
        }
        let label = Index::load(self.ws, chat)
            .and_then(|i| i.thread(topic).map(|t| t.label.clone()))
            .context("no such topic")?;
        self.take_topic(
            chat,
            topic,
            Target::NewTopic {
                chat: to.into(),
                label,
            },
        )
    }

    /// The topic becomes a chat of its own (walled off like any chat: it sees only what was in
    /// the topic). Where it went.
    pub fn extract_topic(&self, chat: &str, topic: &str) -> Result<Done> {
        let _held = crate::topics::lock_chats(self.ws, &[chat])?;
        let label = Index::load(self.ws, chat)
            .and_then(|i| i.thread(topic).map(|t| t.label.clone()))
            .context("no such topic")?;
        self.take_topic(chat, topic, Target::NewChat { label })
    }

    fn take_topic(&self, chat: &str, topic: &str, to: Target) -> Result<Done> {
        let _held = crate::topics::lock_chats(self.ws, &[chat])?;
        let all: Vec<usize> = (0..turns(&self.blocks(chat, topic)?).count()).collect();
        let files = Index::load(self.ws, chat)
            .and_then(|i| i.thread(topic).map(|t| t.files.clone()))
            .unwrap_or_default();
        let done = if all.is_empty() {
            // Nothing said yet: an empty topic there.
            match to {
                Target::NewTopic { chat: c, label } => Done {
                    count: 0,
                    topic: self.new_topic(&c, &label)?,
                    chat: c,
                },
                Target::NewChat { label } => {
                    let id = self.new_chat_id();
                    let mut idx = Index::fresh(&id, "", "");
                    idx.threads[0].label = label.clone();
                    idx.name = label;
                    idx.save(self.ws)?;
                    Done {
                        count: 0,
                        chat: id,
                        topic: "t1".into(),
                    }
                }
                _ => bail!("not a place for a topic"),
            }
        } else {
            self.move_messages(chat, topic, &all, to)?
        };
        if let Some(mut idx) = Index::load(self.ws, &done.chat) {
            if let Some(t) = idx.threads.iter_mut().find(|t| t.id == done.topic) {
                t.files = files;
            }
            let blocks = self.blocks(&done.chat, &done.topic)?;
            self.write(&mut idx, &done.topic, &blocks)?;
            idx.save(self.ws)?;
        }
        self.delete_topic(chat, topic)?;
        Ok(done)
    }

    /// The topic and its file are gone; links to it are dropped. A chat left with no topic gets
    /// one empty topic (it no longer shows in the chat list).
    /// The turn `n` (from 0) of a topic: what the person wrote and its meta (when known).
    pub fn turn(&self, chat: &str, topic: &str, n: usize) -> Option<(String, Option<TurnMeta>)> {
        turns(&self.blocks(chat, topic).ok()?)
            .nth(n)
            .and_then(|b| match b {
                Block::Turn { user, meta, .. } => Some((user.clone(), TurnMeta::parse(meta))),
                Block::Note(_) => None,
            })
    }

    /// Turn `n` (from 0) of the topic and every turn after it leave its file (no note is left:
    /// an Edit or a Resend runs again from there). The topic's next session continues the old
    /// one up to the turn before (`fork_from`) when that turn's message id is known, else it
    /// starts fresh. What was cut: the turns, oldest first.
    pub fn rewind(&self, chat: &str, topic: &str, n: usize) -> Result<Cut> {
        let _held = crate::topics::lock_chats(self.ws, &[chat])?;
        let mut idx = Index::load(self.ws, chat).context("no such chat")?;
        let backend = idx.thread(topic).context("no such topic")?.backend.clone();
        let blocks = self.blocks(chat, topic)?;
        let pos = blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| matches!(b, Block::Turn { .. }))
            .nth(n)
            .map(|(i, _)| i)
            .context("no such message")?;
        let kept = blocks[..pos].to_vec();
        let dropped: Vec<(String, Option<TurnMeta>)> = turns(&blocks[pos..])
            .filter_map(|b| match b {
                Block::Turn { user, meta, .. } => Some((user.clone(), TurnMeta::parse(meta))),
                Block::Note(_) => None,
            })
            .collect();
        let before = turns(&kept).last().and_then(|b| match b {
            Block::Turn { meta, .. } => TurnMeta::parse(meta),
            Block::Note(_) => None,
        });
        let from = before
            .as_ref()
            .filter(|m| !m.session.is_empty() && !m.msg.is_empty())
            .map(|m| ForkFrom {
                session: m.session.clone(),
                backend: if m.backend.is_empty() {
                    backend.clone()
                } else {
                    m.backend.clone()
                },
                at: m.msg.clone(),
            });
        self.write(&mut idx, topic, &kept)?;
        if let Some(t) = idx.threads.iter_mut().find(|t| t.id == topic) {
            t.session.clear();
            t.tokens = 0;
            t.fork_from = from.clone();
        }
        idx.save(self.ws)?;
        Ok(Cut {
            dropped,
            had_history: turns(&kept).count() > 0,
            from,
        })
    }

    /// A new chat with the topic's conversation up to and including turn `n` (from 0); the
    /// original stays as it is. Its session forks the original's at that turn's message when
    /// the id is known; otherwise it is pointed at its own copy of the messages.
    pub fn branch_chat(&self, chat: &str, topic: &str, n: usize) -> Result<Done> {
        let _held = crate::topics::lock_chats(self.ws, &[chat])?;
        let src = Index::load(self.ws, chat).context("no such chat")?;
        let thread = src.thread(topic).context("no such topic")?.clone();
        let blocks = self.blocks(chat, topic)?;
        let end = blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| matches!(b, Block::Turn { .. }))
            .nth(n)
            .map(|(i, _)| i)
            .context("no such message")?;
        let mut kept = blocks[..=end].to_vec();
        let meta = match &blocks[end] {
            Block::Turn { meta, .. } => TurnMeta::parse(meta),
            Block::Note(_) => None,
        };
        let id = self.new_chat_id();
        let mut idx = Index::fresh(&id, &thread.backend, "");
        idx.name = self.msg("branch_name", &[("name", &src.name())]);
        idx.imported = src.imported.clone();
        {
            let t = &mut idx.threads[0];
            t.label = thread.label.clone();
            t.files = thread.files.clone();
            t.last_used = now();
            t.fork_from = meta
                .as_ref()
                .filter(|m| !m.session.is_empty() && !m.msg.is_empty())
                .map(|m| ForkFrom {
                    session: m.session.clone(),
                    backend: if m.backend.is_empty() {
                        thread.backend.clone()
                    } else {
                        m.backend.clone()
                    },
                    at: m.msg.clone(),
                });
            // No session to fork: the agent finds what was said in the topic's own file.
            t.moved_in = t.fork_from.is_none();
        }
        let place = self.place(&src, topic);
        kept.push(Block::Note(self.msg(
            "branch_note",
            &[("place", &place), ("n", &(n + 1).to_string())],
        )));
        self.write(&mut idx, "t1", &kept)?;
        idx.save(self.ws)?;
        Ok(Done {
            count: n + 1,
            chat: id,
            topic: "t1".into(),
        })
    }

    /// Hand the topic off in place: a note in its file, and its next session starts fresh from
    /// the note (`seed`); what was said stays in the file.
    pub fn hand_off_here(&self, chat: &str, topic: &str, note: &str) -> Result<()> {
        self.start_over(chat, topic, note, "handoff_note_here")
    }

    /// Compact the topic: as [`Self::hand_off_here`], with the compaction's own line in the file
    /// (the next session is also handed the latest messages, see `chatops::earlier_messages`).
    pub fn compact_here(&self, chat: &str, topic: &str, note: &str) -> Result<()> {
        self.start_over(chat, topic, note, "compact_note")
    }

    fn start_over(&self, chat: &str, topic: &str, note: &str, line: &str) -> Result<()> {
        let _held = crate::topics::lock_chats(self.ws, &[chat])?;
        let mut idx = Index::load(self.ws, chat).context("no such chat")?;
        idx.thread(topic).context("no such topic")?;
        let note = &safe_note(note);
        let mut blocks = self.blocks(chat, topic)?;
        blocks.push(Block::Note(
            self.msg(line, &[("note", note), ("note_break", "\n\n")]),
        ));
        let path = self.ws.root.join(topic_file_rel(chat, topic));
        let seed = templates::text(
            Some(self.ws),
            "handoff-start",
            &[("note", note), ("path", &path.display().to_string())],
        );
        self.write(&mut idx, topic, &blocks)?;
        if let Some(t) = idx.threads.iter_mut().find(|t| t.id == topic) {
            t.session.clear();
            t.tokens = 0;
            t.fork_from = None;
            t.handoff_offered = false;
            t.seed = seed;
        }
        idx.save(self.ws)
    }

    /// A new chat that starts from the topic's handoff note: the note rides with its first
    /// message, and the old topic is imported (readable, never pasted). The original is kept.
    pub fn hand_off_new(&self, chat: &str, topic: &str, note: &str) -> Result<Done> {
        let _held = crate::topics::lock_chats(self.ws, &[chat])?;
        let src = Index::load(self.ws, chat).context("no such chat")?;
        let thread = src.thread(topic).context("no such topic")?.clone();
        let note = &safe_note(note);
        let id = self.new_chat_id();
        let mut idx = Index::fresh(&id, &thread.backend, "");
        idx.name = self.msg("handoff_name", &[("name", &src.name())]);
        idx.imported = vec![format!("{chat}/{topic}")];
        let path = self.ws.root.join(topic_file_rel(chat, topic));
        {
            let t = &mut idx.threads[0];
            t.label = thread.label.clone();
            t.last_used = now();
            t.seed = templates::text(
                Some(self.ws),
                "handoff-start",
                &[("note", note), ("path", &path.display().to_string())],
            );
        }
        let place = self.place(&src, topic);
        let blocks = vec![Block::Note(self.msg(
            "handoff_note_new",
            &[("place", &place), ("note", note), ("note_break", "\n\n")],
        ))];
        self.write(&mut idx, "t1", &blocks)?;
        idx.save(self.ws)?;
        Ok(Done {
            count: 0,
            chat: id,
            topic: "t1".into(),
        })
    }

    /// After the chat's holder stopped: the current topic's last message, when it has no answer,
    /// and `unsent` (messages the holder acknowledged but never took, as their inbox id and text)
    /// each get `note` after them, so the person sees they were not answered and can send them
    /// again. A message the record has already (the holder stopped after it wrote the message and
    /// before it noted it as taken) is not added again: the record names it by its inbox id. The
    /// brief is left as it is (no model call while a chat opens). True when anything was added.
    pub fn mark_unanswered(
        &self,
        chat: &str,
        unsent: &[(String, String)],
        note: &str,
    ) -> Result<bool> {
        let _held = crate::topics::lock_chats(self.ws, &[chat])?;
        let mut idx = Index::load(self.ws, chat).context("no such chat")?;
        // A message the holder was writing into a topic file when it stopped: written when the
        // file has a turn more than before, though the save after it was not made.
        let recording = idx.recording.take();
        let changed = recording.is_some();
        if let Some(r) = recording {
            let blocks = self.blocks(chat, &r.topic)?;
            let written = turns(&blocks).count() > r.before;
            let last = turns(&blocks).last().and_then(|b| match b {
                Block::Turn { user, .. } => Some(user.clone()),
                Block::Note(_) => None,
            });
            if let (true, Some(t), Some(user)) = (
                written,
                idx.threads.iter_mut().find(|t| t.id == r.topic),
                last,
            ) {
                if t.label.is_empty() {
                    t.label = crate::topics::label_from(&user);
                }
                t.messages
                    .push(user.chars().take(MAX_MESSAGE_CHARS).collect());
                let extra = t.messages.len().saturating_sub(MAX_MESSAGES);
                t.messages.drain(..extra);
                t.turns = turns(&blocks).count();
                if idx.name.is_empty() {
                    idx.name = t.label.clone();
                }
                idx.inbox.push(r.id);
            }
        }
        let unsent: Vec<&str> = unsent
            .iter()
            .filter(|(id, _)| !idx.inbox.contains(id))
            .map(|(_, u)| u.trim())
            .filter(|u| !u.is_empty())
            .collect();
        let topic = idx.current.clone();
        let old = self.blocks(chat, &topic)?;
        let unanswered = |b: &Block| {
            matches!(b, Block::Turn { user, answer, meta }
                if !user.trim().is_empty() && answer.is_empty() && meta.is_empty())
        };
        // The messages at the end that have no answer (the one that was running, and any sent
        // after it that waited).
        let cut = old.iter().rev().take_while(|b| unanswered(b)).count();
        if cut == 0 && unsent.is_empty() {
            if changed {
                idx.save(self.ws)?;
            }
            return Ok(false);
        }
        let first_cut = old.len() - cut;
        let mut blocks: Vec<Block> = Vec::new();
        for (i, b) in old.into_iter().enumerate() {
            blocks.push(b);
            if i >= first_cut {
                blocks.push(Block::Note(note.to_string()));
            }
        }
        let t = idx
            .threads
            .iter_mut()
            .find(|t| t.id == topic)
            .context("no such topic")?;
        for u in unsent {
            blocks.push(Block::Turn {
                user: u.to_string(),
                answer: String::new(),
                meta: String::new(),
            });
            blocks.push(Block::Note(note.to_string()));
            t.messages.push(u.chars().take(MAX_MESSAGE_CHARS).collect());
            t.turns += 1;
        }
        let extra = t.messages.len().saturating_sub(MAX_MESSAGES);
        t.messages.drain(..extra);
        let t = t.clone();
        let path = topic_file(self.ws, chat, &topic);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        crate::topics::write_whole(
            &path,
            format!("{}{}", header(chat, &t), join_blocks(&blocks)).as_bytes(),
        )?;
        idx.save(self.ws)?;
        Ok(true)
    }

    /// After Undo: `note` goes in the topic file right after the turn of checkpoint `id`, so
    /// the next model reading the file (and a replay) sees that its changes are gone. False when
    /// no turn of the chat has that checkpoint.
    pub fn mark_undone(&self, chat: &str, id: &str, note: &str) -> Result<bool> {
        let _held = crate::topics::lock_chats(self.ws, &[chat])?;
        let idx = Index::load(self.ws, chat).context("no such chat")?;
        for t in &idx.threads {
            let mut blocks = self.blocks(chat, &t.id)?;
            let of_turn = |b: &Block| match b {
                Block::Turn { meta, .. } => {
                    TurnMeta::parse(meta).and_then(|m| m.checkpoint).as_deref() == Some(id)
                }
                Block::Note(_) => false,
            };
            let Some(at) = blocks.iter().position(of_turn) else {
                continue;
            };
            blocks.insert(at + 1, Block::Note(note.to_string()));
            crate::topics::write_whole(
                &topic_file(self.ws, chat, &t.id),
                format!("{}{}", header(chat, t), join_blocks(&blocks)).as_bytes(),
            )?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn delete_topic(&self, chat: &str, topic: &str) -> Result<()> {
        let _held = crate::topics::lock_chats(self.ws, &[chat])?;
        let mut idx = Index::load(self.ws, chat).context("no such chat")?;
        idx.thread(topic).context("no such topic")?;
        remove_thread(&mut idx, topic, None);
        let _ = std::fs::remove_file(topic_file(self.ws, chat, topic));
        idx.save(self.ws)?;
        self.forget_imports(|r| r == format!("{chat}/{topic}"))
    }
}

/// A note's lines that would read as a heading of the topic file get a space in front.
fn safe_note(note: &str) -> String {
    note.trim()
        .lines()
        .map(|l| match l.trim_end() {
            "## user" | "## assistant" | "## note" => format!(" {l}"),
            _ => l.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn backend_of(idx: &Index) -> String {
    idx.threads
        .first()
        .map(|t| t.backend.clone())
        .unwrap_or_default()
}

/// A new thread in `idx` (not made current), linked to nothing. Its id.
fn add_thread(idx: &mut Index, label: &str, backend: &str) -> String {
    let next = idx
        .threads
        .iter()
        .filter_map(|t| t.id.strip_prefix('t')?.parse::<usize>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    let id = format!("t{next}");
    idx.threads.push(Thread {
        id: id.clone(),
        backend: backend.into(),
        label: label.into(),
        last_used: now(),
        ..Thread::default()
    });
    id
}

/// Take `id` out of the index; links and the current topic move to `heir` (or the parent, or the
/// first topic left).
fn remove_thread(idx: &mut Index, id: &str, heir: Option<&str>) {
    let Some(pos) = idx.threads.iter().position(|t| t.id == id) else {
        return;
    };
    let gone = idx.threads.remove(pos);
    let heir: Option<String> = heir
        .map(String::from)
        .or_else(|| gone.parent.clone().filter(|p| idx.thread(p).is_some()));
    for t in &mut idx.threads {
        if t.parent.as_deref() == Some(id) {
            t.parent = heir.clone().filter(|h| *h != t.id);
        }
        t.related.retain(|r| r != id);
        if let Some(h) = &heir {
            if *h != t.id && gone.related.contains(&t.id) && !t.related.contains(h) {
                t.related.push(h.clone());
            }
        }
    }
    if idx.threads.is_empty() {
        let backend = gone.backend.clone();
        let mut fresh = Index::fresh(&idx.chat, &backend, "");
        let next = id
            .strip_prefix('t')
            .and_then(|n| n.parse::<usize>().ok())
            .unwrap_or(0)
            + 1;
        fresh.threads[0].id = format!("t{next}");
        idx.threads = fresh.threads;
    }
    if idx.current == id || idx.thread(&idx.current.clone()).is_none() {
        idx.current = heir
            .filter(|h| idx.thread(h).is_some())
            .unwrap_or_else(|| idx.threads[0].id.clone());
    }
}

/// `"last"`, `"3"`, `"2-4"` or `"1,3"` as positions (from 0) among `len` messages, numbered from
/// 1 as `/msg:list` shows them.
pub fn parse_range(word: &str, len: usize) -> Option<Vec<usize>> {
    if len == 0 {
        return None;
    }
    if word == "last" {
        return Some(vec![len - 1]);
    }
    if word == "all" {
        return Some((0..len).collect());
    }
    let mut out = Vec::new();
    for part in word.split(',').filter(|p| !p.is_empty()) {
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let (a, b): (usize, usize) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
        if a < 1 || a > b || b > len {
            return None;
        }
        out.extend(a - 1..b);
    }
    out.sort_unstable();
    out.dedup();
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::topics::{topic_file_rel, Topics};

    #[test]
    fn both_turn_markers_are_read_and_new_is_written() {
        let body = "\n## user\nhi\n\n## assistant\nA\n<!-- harness-turn {\"at\":7} -->\n\n## user\nq\n\n## assistant\nB\n<!-- prism-turn {\"at\":9} -->\n";
        let metas: Vec<String> = parse_blocks(body)
            .into_iter()
            .filter_map(|b| match b {
                Block::Turn { meta, .. } => Some(meta),
                _ => None,
            })
            .collect();
        assert_eq!(metas, ["{\"at\":7}", "{\"at\":9}"]);
        assert!(TurnMeta::default().line().starts_with("<!-- prism-turn "));
    }

    fn setup() -> (tempfile::TempDir, Workspace, TopicsConfig) {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::at(dir.path().to_path_buf());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let cfg = TopicsConfig {
            enabled: true,
            judge: "off".into(),
            ..TopicsConfig::default()
        };
        (dir, ws, cfg)
    }

    /// A chat with topics, each a list of (message, answer).
    fn chat(ws: &Workspace, cfg: &TopicsConfig, topics: &[(&str, &[(&str, &str)])]) -> String {
        let mut t = Topics::open(ws, cfg, "claude", None).unwrap();
        for (n, (label, turns)) in topics.iter().enumerate() {
            if n > 0 {
                t.command(&format!("/new-topic {label}")).unwrap();
            }
            // Chosen, so the router never offers a move while the test builds the chat.
            let cur = t.index.current.clone();
            t.pin(Some(&cur));
            for (m, a) in turns.iter() {
                t.message(m, now());
                t.turn_done(&format!("s-{n}"), 100, &[], a, now());
            }
        }
        t.index.chat.clone()
    }

    #[test]
    fn recent_turns_takes_the_latest_answered_ones_that_fit() {
        let (_d, ws, cfg) = setup();
        let c = chat(
            &ws,
            &cfg,
            &[("a", &[("one", "A1"), ("two", "A2"), ("three", "A3")])],
        );
        let mut t = Topics::open(&ws, &cfg, "claude", Some(&c)).unwrap();
        t.message("four, not answered yet", now());
        let all = recent_turns(&ws, &c, "t1", 10_000);
        assert_eq!(
            all,
            (
                "User: one\n\nAssistant: A1\n\nUser: two\n\nAssistant: A2\n\nUser: three\n\nAssistant: A3"
                    .to_string(),
                false
            )
        );
        // Room for two: the oldest is left out, and that is said.
        let two = recent_turns(&ws, &c, "t1", 60);
        assert_eq!(
            two,
            (
                "User: two\n\nAssistant: A2\n\nUser: three\n\nAssistant: A3".to_string(),
                true
            )
        );
        // Not even room for the newest: it is cut.
        let (cut, older) = recent_turns(&ws, &c, "t1", 12);
        assert_eq!((cut.as_str(), older), ("User: thre …", true));
    }

    #[test]
    fn recent_turns_leave_out_the_device_block_of_a_message() {
        let (_d, ws, cfg) = setup();
        let sent = crate::modes::with_device(
            None,
            Some(&crate::modes::Device {
                width: 390,
                height: 664,
                ..Default::default()
            }),
            "one",
        );
        assert_ne!(sent, "one");
        let c = chat(&ws, &cfg, &[("a", &[(sent.as_str(), "A1")])]);
        let (recent, _) = recent_turns(&ws, &c, "t1", 10_000);
        assert_eq!(recent, "User: one\n\nAssistant: A1");
    }

    fn file(ws: &Workspace, chat: &str, topic: &str) -> String {
        std::fs::read_to_string(ws.root.join(topic_file_rel(chat, topic))).unwrap_or_default()
    }

    #[test]
    fn blocks_round_trip_and_headings_inside_answers_stay_put() {
        let body = "\n## user\nhi\n\n## assistant\n# Title\n### small\ntext\n\n## note\n2 messages moved away\n\n## assistant\nlone\n";
        let b = parse_blocks(body);
        assert_eq!(
            b,
            vec![
                Block::Turn {
                    user: "hi".into(),
                    answer: "# Title\n### small\ntext".into(),
                    meta: String::new(),
                },
                Block::Note("2 messages moved away".into()),
                Block::Turn {
                    user: String::new(),
                    answer: "lone".into(),
                    meta: String::new(),
                },
            ]
        );
        assert_eq!(parse_blocks(&join_blocks(&b)), b);
    }

    #[test]
    fn a_turns_times_cost_and_tools_ride_along_hidden_from_its_text() {
        let m = TurnMeta {
            asked: 10,
            at: 20,
            cost_usd: 0.012,
            tools: vec![("Bash".into(), "echo a-->b".into())],
            ..TurnMeta::default()
        };
        let body = format!("\n## user\nhi\n\n## assistant\nhello\n{}\n", m.line());
        let b = parse_blocks(&body);
        let Block::Turn { answer, meta, .. } = &b[0] else {
            panic!("{b:?}")
        };
        assert_eq!(answer, "hello");
        assert_eq!(TurnMeta::parse(meta), Some(m));
        assert_eq!(parse_blocks(&join_blocks(&b)), b);
    }

    #[test]
    fn ranges_read_last_single_spans_and_lists() {
        assert_eq!(parse_range("last", 4), Some(vec![3]));
        assert_eq!(parse_range("2-3", 4), Some(vec![1, 2]));
        assert_eq!(parse_range("1,3", 4), Some(vec![0, 2]));
        assert_eq!(parse_range("5", 4), None);
        assert_eq!(parse_range("x", 4), None);
        assert_eq!(parse_range("1", 0), None);
    }

    #[test]
    fn moved_messages_leave_a_note_and_arrive_marked_in_the_other_topic() {
        let (_d, ws, cfg) = setup();
        let c = chat(
            &ws,
            &cfg,
            &[
                (
                    "TVs",
                    &[
                        ("tell me about TVs", "OLED is nice"),
                        ("the mixer for surround", "Get a Yamaha"),
                    ],
                ),
                ("Mixers", &[("which mixer", "A small one")]),
            ],
        );
        let ed = Editor::new(&ws, &cfg);
        let done = ed
            .move_messages(
                &c,
                "t1",
                &[1],
                Target::Topic {
                    chat: c.clone(),
                    topic: "t2".into(),
                },
            )
            .unwrap();
        assert_eq!(done.count, 1);
        let src = read_blocks(&ws, &c, "t1");
        assert_eq!(src.len(), 2);
        assert!(
            matches!(&src[1], Block::Note(n) if n.contains("1 message moved to") && n.contains("Mixers")),
            "{src:?}"
        );
        let t1 = file(&ws, &c, "t1");
        assert!(!t1.contains("Yamaha"), "{t1}");
        let t2 = file(&ws, &c, "t2");
        assert!(
            t2.contains("moved here from") && t2.contains("Get a Yamaha"),
            "{t2}"
        );
        let idx = Index::load(&ws, &c).unwrap();
        let (a, b) = (idx.thread("t1").unwrap(), idx.thread("t2").unwrap());
        assert_eq!(a.messages, ["tell me about TVs"]);
        assert_eq!(b.messages, ["which mixer", "the mixer for surround"]);
        assert!(b.moved_in && !a.moved_in);
        assert!(b.brief.contains("mixer"), "{}", b.brief);
        // The session that never saw them is told where they are (its own file).
        let mut t = Topics::open_chat(&ws, &cfg, "claude", &c).unwrap();
        t.command("/topics 2").unwrap();
        let r = t.message("@mixer what did we pick", now());
        let sent = r.send.unwrap();
        assert!(sent.contains(&format!("{c}/topics/t2.md")), "{sent}");
    }

    #[test]
    fn deleted_messages_go_from_the_file_and_leave_a_note() {
        let (_d, ws, cfg) = setup();
        let c = chat(
            &ws,
            &cfg,
            &[(
                "Garden",
                &[
                    ("plant tulips", "In autumn"),
                    ("secret code 42", "noted"),
                    ("roses", "June"),
                ],
            )],
        );
        let ed = Editor::new(&ws, &cfg);
        let done = ed.move_messages(&c, "t1", &[1], Target::Delete).unwrap();
        assert_eq!(
            done,
            Done {
                count: 1,
                chat: String::new(),
                topic: String::new()
            }
        );
        let f = file(&ws, &c, "t1");
        assert!(
            !f.contains("secret code") && f.contains("1 message deleted"),
            "{f}"
        );
        let b = read_blocks(&ws, &c, "t1");
        assert!(matches!(&b[1], Block::Note(_)));
        assert_eq!(
            Index::load(&ws, &c).unwrap().threads[0].messages,
            ["plant tulips", "roses"]
        );
        assert!(ed.move_messages(&c, "t1", &[7], Target::Delete).is_err());
    }

    #[test]
    fn merge_moves_everything_and_removes_the_topic() {
        let (_d, ws, cfg) = setup();
        let c = chat(
            &ws,
            &cfg,
            &[
                ("TVs", &[("tvs please", "ok")]),
                ("Mixers", &[("mixer a", "x"), ("mixer b", "y")]),
            ],
        );
        let ed = Editor::new(&ws, &cfg);
        let done = ed.merge_topic(&c, "t2", "t1").unwrap();
        assert_eq!(done.count, 2);
        let idx = Index::load(&ws, &c).unwrap();
        assert_eq!(idx.threads.len(), 1);
        assert_eq!(idx.current, "t1");
        assert!(idx.threads[0].related.is_empty());
        assert_eq!(
            idx.threads[0].messages,
            ["tvs please", "mixer a", "mixer b"]
        );
        assert!(!ws.root.join(topic_file_rel(&c, "t2")).exists());
        assert!(file(&ws, &c, "t1").contains("2 messages moved here from"));
        assert!(ed.merge_topic(&c, "t1", "t1").is_err());
    }

    #[test]
    fn extract_makes_a_walled_off_chat_with_only_that_topic() {
        let (_d, ws, cfg) = setup();
        let c = chat(
            &ws,
            &cfg,
            &[
                ("TVs", &[("tvs please", "ok")]),
                ("Lights", &[("christmas lights", "warm white")]),
            ],
        );
        // An import into the old chat must not follow the topic.
        let other = chat(&ws, &cfg, &[("Other", &[("other thing", "x")])]);
        let ed = Editor::new(&ws, &cfg);
        ed.import_topic(&c, &other, "t1").unwrap();
        let done = ed.extract_topic(&c, "t2").unwrap();
        assert_ne!(done.chat, c);
        let new = Index::load(&ws, &done.chat).unwrap();
        assert_eq!(new.name(), "Lights");
        assert_eq!(new.threads.len(), 1);
        assert!(new.imported.is_empty());
        assert_eq!(new.threads[0].messages, ["christmas lights"]);
        assert!(
            new.threads[0].session.is_empty(),
            "a fresh session, not the old chat's"
        );
        let old = Index::load(&ws, &c).unwrap();
        assert_eq!(old.threads.len(), 1);
        // The new chat's agent cannot read the old chat.
        let t = Topics::open_chat(&ws, &cfg, "claude", &done.chat).unwrap();
        let hidden = t.hide_paths();
        assert!(hidden.iter().any(|p| p.ends_with(&c)), "{hidden:?}");
        assert!(hidden.iter().any(|p| p.ends_with(&other)), "{hidden:?}");
    }

    #[test]
    fn a_topic_moves_to_another_chat_and_new_messages_can_start_a_chat() {
        let (_d, ws, cfg) = setup();
        let a = chat(
            &ws,
            &cfg,
            &[
                ("TVs", &[("tvs please", "ok")]),
                ("Mixers", &[("mixer", "y")]),
            ],
        );
        let b = chat(&ws, &cfg, &[("Audio", &[("audio stuff", "z")])]);
        let ed = Editor::new(&ws, &cfg);
        let done = ed.move_topic(&a, "t2", &b).unwrap();
        assert_eq!(done.chat, b);
        let bi = Index::load(&ws, &b).unwrap();
        let moved = bi.thread(&done.topic).unwrap();
        assert_eq!(moved.label, "Mixers");
        assert_eq!(moved.messages, ["mixer"]);
        assert_eq!(Index::load(&ws, &a).unwrap().threads.len(), 1);
        // Messages to a new chat and to a new topic.
        let n = ed
            .move_messages(
                &b,
                "t1",
                &[0],
                Target::NewChat {
                    label: "Fresh".into(),
                },
            )
            .unwrap();
        assert_eq!(
            Index::load(&ws, &n.chat).unwrap().threads[0].messages,
            ["audio stuff"]
        );
        let n = ed
            .move_messages(
                &n.chat,
                "t1",
                &[0],
                Target::NewTopic {
                    chat: n.chat.clone(),
                    label: "Side".into(),
                },
            )
            .unwrap();
        assert_eq!(n.topic, "t2");
    }

    #[test]
    fn deleting_the_current_or_last_topic_and_a_chat_keeps_the_indexes_whole() {
        let (_d, ws, cfg) = setup();
        let c = chat(
            &ws,
            &cfg,
            &[
                ("TVs", &[("tvs please", "ok")]),
                ("Mixers", &[("mixer", "y")]),
            ],
        );
        let ed = Editor::new(&ws, &cfg);
        ed.delete_topic(&c, "t2").unwrap();
        let idx = Index::load(&ws, &c).unwrap();
        assert_eq!(idx.current, "t1", "the parent takes over");
        ed.delete_topic(&c, "t1").unwrap();
        let idx = Index::load(&ws, &c).unwrap();
        assert_eq!(idx.threads.len(), 1);
        assert!(idx.threads[0].messages.is_empty());
        ed.rename_chat(&c, "Renamed").unwrap();
        assert_eq!(Index::load(&ws, &c).unwrap().name(), "Renamed");
        ed.delete_chat(&c).unwrap();
        assert!(Index::load(&ws, &c).is_none());
    }

    #[test]
    fn rename_topic_rewrites_the_file_header_and_names_an_unnamed_chat() {
        let (_d, ws, cfg) = setup();
        let c = chat(&ws, &cfg, &[("TVs", &[("tvs please", "ok")])]);
        let ed = Editor::new(&ws, &cfg);
        ed.rename_topic(&c, "t1", "Televisions").unwrap();
        assert!(file(&ws, &c, "t1").starts_with("# Televisions\n"));
        assert!(file(&ws, &c, "t1").contains("tvs please"));
        assert!(ed.rename_topic(&c, "t1", " ").is_err());
    }

    #[test]
    fn the_slash_commands_list_move_merge_and_ask_before_deleting() {
        let (_d, ws, cfg) = setup();
        let c = chat(
            &ws,
            &cfg,
            &[
                ("TVs", &[("tvs please", "ok"), ("mixer question", "y")]),
                ("Mixers", &[("mixer", "y")]),
            ],
        );
        let mut t = Topics::open_chat(&ws, &cfg, "claude", &c).unwrap();
        t.command("/topics 1").unwrap();
        let r = t.command("/msg:list").unwrap();
        assert_eq!(r.say, ["1. tvs please", "2. mixer question"]);
        let r = t.command("/msg:move 2 to 2").unwrap();
        assert!(
            r.say[0].starts_with("Moved 1 message to \"Mixers\""),
            "{:?}",
            r.say
        );
        assert_eq!(t.index.thread("t2").unwrap().messages.len(), 2, "reloaded");
        let r = t.command("/topic:delete 2").unwrap();
        assert!(r.say[0].contains("/topic:delete 2 yes"), "{:?}", r.say);
        assert_eq!(t.index.threads.len(), 2);
        let r = t.command("/topic:merge 2 into 1").unwrap();
        assert!(r.say[0].contains("is now part of"), "{:?}", r.say);
        assert_eq!(t.index.threads.len(), 1);
        let r = t.command("/topic:extract").unwrap();
        assert!(r.say[0].contains("a chat of its own"), "{:?}", r.say);
        // The chat's only topic left: the chat is on a fresh, empty topic now.
        assert!(matches!(r.switch, Some(crate::topics::Switch::Fresh)));
        assert!(t.command("/msg:move 9 to 1").unwrap().say[0].contains("No such message"));
    }

    #[test]
    fn two_writers_editing_one_chat_lose_no_update() {
        let (_d, ws, cfg) = setup();
        let c = chat(&ws, &cfg, &[("alpha", &[("one", "1")])]);
        let ws = std::sync::Arc::new(ws);
        let cfg = std::sync::Arc::new(cfg);
        let writers: Vec<_> = (0..2)
            .map(|w| {
                let (ws, cfg, c) = (ws.clone(), cfg.clone(), c.clone());
                std::thread::spawn(move || {
                    for i in 0..25 {
                        Editor::new(&ws, &cfg)
                            .new_topic(&c, &format!("w{w}-{i}"))
                            .unwrap();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        assert_eq!(Index::load(&ws, &c).unwrap().threads.len(), 1 + 50);
    }

    #[test]
    fn messages_left_without_an_answer_are_noted_once_and_lost_ones_come_back() {
        let (_d, ws, cfg) = setup();
        let c = chat(
            &ws,
            &cfg,
            &[("Main", &[("one", "answer one"), ("two", ""), ("three", "")])],
        );
        let ed = Editor::new(&ws, &cfg);
        assert!(ed
            .mark_unanswered(&c, &[("h:9".into(), "four".into())], "cut off")
            .unwrap());
        let cut = || Block::Note("cut off".into());
        let turn = |u: &str| Block::Turn {
            user: u.into(),
            answer: String::new(),
            meta: String::new(),
        };
        let b = read_blocks(&ws, &c, "t1");
        assert_eq!(b.len(), 7, "{b:?}");
        assert!(matches!(&b[0], Block::Turn { answer, .. } if answer == "answer one"));
        assert_eq!(
            b[1..],
            [
                turn("two"),
                cut(),
                turn("three"),
                cut(),
                turn("four"),
                cut()
            ]
        );
        let idx = Index::load(&ws, &c).unwrap();
        assert_eq!(idx.threads[0].messages.last().unwrap(), "four");
        assert_eq!(idx.threads[0].turns, 4);
        // Opened again: nothing more to say.
        assert!(!ed.mark_unanswered(&c, &[], "cut off").unwrap());
        assert_eq!(read_blocks(&ws, &c, "t1").len(), 7);
    }

    fn users(ws: &Workspace, c: &str) -> Vec<String> {
        read_blocks(ws, c, "t1")
            .into_iter()
            .filter_map(|b| match b {
                Block::Turn { user, .. } => Some(user),
                Block::Note(_) => None,
            })
            .collect()
    }

    /// A chat whose messages came from a holder's inbox (`h:<n>`, n from 1), each answered when
    /// its answer is not empty.
    fn inbox_chat(ws: &Workspace, cfg: &TopicsConfig, turns: &[(&str, &str)]) -> String {
        let mut t = Topics::open(ws, cfg, "claude", None).unwrap();
        let cur = t.index.current.clone();
        t.pin(Some(&cur));
        for (n, (m, a)) in turns.iter().enumerate() {
            t.set_inbox(Some(format!("h:{}", n + 1)));
            t.message(m, now());
            t.set_inbox(None);
            if !a.is_empty() {
                t.turn_done("s", 100, &[], a, now());
            }
        }
        t.index.chat.clone()
    }

    /// A holder stopped after it wrote a message into the record but before it noted the
    /// message as taken: the message is shown once, not twice; a later message with the same
    /// words that it never took is not lost.
    #[test]
    fn a_message_already_in_the_record_is_not_added_again() {
        let yes = |n: u32| (format!("h:{n}"), "yes".to_string());
        let lost = ("h:4".to_string(), "lost".to_string());
        // The cut-off "yes" not noted as taken; a second "yes" it took but never ran.
        let cases = [
            (vec![yes(2), lost.clone()], vec!["one", "yes", "lost"]),
            (
                vec![yes(3), lost.clone()],
                vec!["one", "yes", "yes", "lost"],
            ),
        ];
        for (unsent, want) in cases {
            let (_d, ws, cfg) = setup();
            let c = inbox_chat(&ws, &cfg, &[("one", "answer one"), ("yes", "")]);
            assert_eq!(Index::load(&ws, &c).unwrap().inbox, ["h:1", "h:2"]);
            let ed = Editor::new(&ws, &cfg);
            assert!(ed.mark_unanswered(&c, &unsent, "cut off").unwrap());
            assert_eq!(users(&ws, &c), want);
            let idx = Index::load(&ws, &c).unwrap();
            assert_eq!(idx.threads[0].messages, want);
            assert_eq!(idx.threads[0].turns, want.len());
        }
    }

    /// The record already has the message answered (a first turn taken back from the session's
    /// transcript): it is not added again as unanswered.
    #[test]
    fn an_answered_message_the_holder_never_noted_taken_is_not_added_again() {
        let (_d, ws, cfg) = setup();
        let c = inbox_chat(&ws, &cfg, &[("hang", "Looking into it.")]);
        let ed = Editor::new(&ws, &cfg);
        assert!(!ed
            .mark_unanswered(&c, &[("h:1".into(), "hang".into())], "cut off")
            .unwrap());
        assert_eq!(users(&ws, &c), ["hang"]);
        assert_eq!(Index::load(&ws, &c).unwrap().threads[0].messages, ["hang"]);
    }

    /// A holder stopped between writing the topic file and saving the index after it: the
    /// message on its way is in the record when the file has its turn, and comes back when not.
    #[test]
    fn a_message_on_its_way_into_the_file_is_shown_once_whether_or_not_it_got_there() {
        for written in [true, false] {
            let (_d, ws, cfg) = setup();
            let c = inbox_chat(&ws, &cfg, &[("one", "answer one"), ("two", "")]);
            let mut idx = Index::load(&ws, &c).unwrap();
            // The index as it was saved before the write of "two". Not written: the file had
            // two turns before it (its last one an earlier "two" of the same words).
            idx.inbox.pop();
            idx.threads[0].messages.pop();
            idx.threads[0].turns -= 1;
            idx.recording = Some(crate::topics::Recording {
                id: "h:2".into(),
                topic: "t1".into(),
                before: if written { 1 } else { 2 },
            });
            idx.save(&ws).unwrap();
            let ed = Editor::new(&ws, &cfg);
            assert!(ed
                .mark_unanswered(&c, &[("h:2".into(), "two".into())], "cut off")
                .unwrap());
            let want: &[&str] = if written {
                &["one", "two"]
            } else {
                &["one", "two", "two"]
            };
            assert_eq!(users(&ws, &c), want, "written: {written}");
            let idx = Index::load(&ws, &c).unwrap();
            assert_eq!(idx.recording, None);
            if written {
                assert_eq!(idx.threads[0].messages, ["one", "two"]);
                assert_eq!(idx.threads[0].turns, 2);
                assert_eq!(idx.inbox, ["h:1", "h:2"]);
            }
        }
    }
}
