//! The normalized events every backend produces. Front ends, the engine and the flow runner see
//! only these; backend-specific wire formats are parsed inside the backend.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Token counts for one message or a whole call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    /// Of `cache_creation_tokens`, those written to the one-hour cache (Claude's
    /// `cache_creation.ephemeral_1h_input_tokens`); the rest went to the five-minute one.
    #[serde(skip_serializing_if = "is_zero")]
    pub cache_write_1h_tokens: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Usage and cost of one model within a call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelUsage {
    #[serde(flatten)]
    pub usage: Usage,
    pub cost_usd: f64,
}

/// [`Done::stop_reason`] of a turn the person stopped: what it said so far and what it cost are
/// its own, and it did not fail.
pub const STOPPED: &str = "stopped";

/// Final result of a call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Done {
    pub session_id: String,
    pub is_error: bool,
    pub num_turns: u64,
    pub duration_ms: u64,
    pub cost_usd: f64,
    /// Whole-call totals: the sum over `models` when the backend reports them, else its `usage`.
    pub usage: Usage,
    /// Per-model breakdown (empty when the backend reports none).
    pub models: std::collections::BTreeMap<String, ModelUsage>,
    pub permission_denials: Vec<Value>,
    pub result: String,
    /// The backend refused the model for free (unknown or not available to this account).
    pub model_rejected: bool,
    /// Why the model's last message stopped, as the harness reports it (pi: `stop`, `length`,
    /// `toolUse`, `error`); empty when it does not say.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub stop_reason: String,
}

impl Default for Done {
    fn default() -> Self {
        Self {
            session_id: String::new(),
            is_error: false,
            num_turns: 0,
            duration_ms: 0,
            cost_usd: 0.0,
            usage: Usage::default(),
            models: Default::default(),
            permission_denials: Vec::new(),
            result: String::new(),
            model_rejected: false,
            stop_reason: String::new(),
        }
    }
}

/// One thing that happened during a call. Serialized as JSON with a snake_case `type` tag (the
/// jsonl-adapter wire format, see docs/BACKENDS.md).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Init {
        session_id: String,
        #[serde(default)]
        model: String,
        #[serde(default)]
        tools: Vec<String>,
        #[serde(default)]
        mcp_servers: Vec<String>,
    },
    Text {
        text: String,
    },
    /// A piece of the answer while it is written, before its `Text` (only when the caller asked
    /// for them with `Meta::partial_text`; the `Text` that follows carries the whole of it).
    TextDelta {
        text: String,
    },
    /// A piece of the model's thinking while it is written (only with `Meta::partial_text`); the
    /// `Thinking` that follows carries the whole block. Shown to people, never kept in a topic.
    ThinkingDelta {
        text: String,
    },
    /// One whole block of the model's thinking, as the backend exposes it (Claude's summarized
    /// thinking, pi's thinking content). Empty blocks are never sent.
    Thinking {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        #[serde(default)]
        input: Value,
    },
    /// Token usage of one assistant message.
    Usage(Usage),
    ToolResult {
        id: String,
        #[serde(default)]
        is_error: bool,
        #[serde(default)]
        preview: String,
        /// Full size of the result text in characters (the preview is cut).
        #[serde(default)]
        chars: usize,
    },
    RateLimit {
        status: String,
        #[serde(default)]
        resets_at: Option<u64>,
    },
    /// The harness cannot serve the call now, read only from its structured output (see
    /// docs/BACKENDS.md): `reason` is `usage_limit` (out of tokens, a usage or rate limit) or
    /// `unreachable` (its server did not answer). `resets_at` (unix seconds) when the harness gave
    /// a machine-readable reset time; `resets` is its reset words as given, when it gave only
    /// those; `detail` is the structured error itself, for the log.
    Unavailable {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resets_at: Option<u64>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        resets: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        detail: String,
    },
    /// Prism moved a chat or a run to the next entry of the fallback list (`[fallback] order`)
    /// after `from` was unavailable; `n` counts the fallbacks so far in this workspace and `asked`
    /// says whether a person chose it (a chat) or the list was followed (a run).
    Fallback {
        from: String,
        to: String,
        model: String,
        reason: String,
        #[serde(default)]
        asked: bool,
        #[serde(default)]
        n: u64,
    },
    /// Auto's routing decision for a message (`autoroute::Record`), or the person's answer to
    /// its card (`autoroute::Answer`): the D05 record, kept in the chat's events.
    Routing {
        #[serde(default)]
        record: Value,
    },
    Done(Done),
    /// The backend's state changed, e.g. `compacting`; `None` when the state was cleared.
    Status {
        #[serde(default)]
        status: Option<String>,
    },
    /// The conversation was compacted to stay under the context window.
    Compacted {
        pre_tokens: u64,
        post_tokens: u64,
        #[serde(default)]
        duration_ms: u64,
        /// `auto` or `manual`.
        #[serde(default)]
        trigger: String,
    },
    /// A runaway-guard rule stopped the call (raised by the engine, or by the backend when its own
    /// limit was hit). `rule` is the `[guard]` key; `message` is the line to show.
    GuardTripped {
        rule: String,
        message: String,
    },
    /// Raised by the engine, never parsed from the stream (e.g. non-zero exit).
    Error {
        message: String,
    },
    /// The sandbox could not start, so the call was not run (never run without it silently).
    /// `why` is one plain reason. Front ends show a red Needs-you card: "Run without it this
    /// once" ([`crate::sandbox::allow_bare_once`], then send the message again) or "Cancel".
    SandboxUnavailable {
        why: String,
    },
    /// A message a person sent to a detached session, logged by the holder when it takes the
    /// message from the inbox, so every viewer sees every sender's messages. `cid` is the
    /// sender's own id for it (a viewer skips its own).
    User {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cid: Option<String>,
        /// Files the person attached (paths in the project); `text` is then only their own words.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
    },
    /// What the holder decided for the message it just took (`ask` or `research`).
    Routed {
        route: String,
    },
    /// Prism's own words in a chat a holder runs (a topic line, `/help`, a renamed command), from
    /// `prompts/messages.md` or the commands file; never sent by a backend.
    Note {
        text: String,
    },
    /// A holder asks the person before it goes on (Auto wants another model for the message it
    /// holds): the question and its choices as buttons. The answer comes back as `choose <id>
    /// <key>` on the holder's control; [`Event::Answered`] closes it for every viewer.
    Ask {
        id: String,
        text: String,
        #[serde(default)]
        choices: Vec<TopicChoice>,
        /// A box to tick that goes with whichever choice is made (`key` gets `-<option key>` added
        /// when it is ticked), e.g. "Also undo their file changes". `on`: ticked at first.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        option: Option<TopicChoice>,
    },
    /// The question `id` was answered with `key`.
    Answered {
        id: String,
        key: String,
    },
    /// The chat's mode now (`ask`, `code` or `plan`), after it opened or the person switched it.
    Mode {
        mode: String,
    },
    /// A Code turn ended: `id` names the checkpoint taken before it (undo restores it) and `files`
    /// the project files the turn changed (empty: nothing to undo).
    Checkpoint {
        id: String,
        #[serde(default)]
        files: Vec<String>,
    },
    /// The holder processed an interrupt and the session is no longer busy.
    Interrupted {
        #[serde(default)]
        text: String,
    },
    /// The turn of checkpoint `id` was undone: `files` were put back as they were before it.
    Undone {
        id: String,
        #[serde(default)]
        files: Vec<String>,
    },
    /// A finished turn's activity read back from the topic file when a chat opens: its tool calls
    /// as (tool name, one line about the call), and its checkpoint when it was a Code turn that
    /// can still be undone.
    Activity {
        #[serde(default)]
        tools: Vec<(String, String)>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkpoint: Option<String>,
    },
    /// The id the backend gave the assistant message that just ended (Claude's `uuid`): the point
    /// a later Edit, Resend or Branch can resume the session at. Never sent by pi.
    MessageId {
        id: String,
    },
    /// A message the holder took is turn `n` (from 0) of the chat's topic `topic`: `cid` names the
    /// sender's message (none for a message the holder sent itself, or one shown again when the
    /// chat opened: then it is the last message shown). What the actions menu acts on.
    Turn {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cid: Option<String>,
        topic: String,
        n: usize,
    },
    /// Turn `n` of topic `topic` and everything after it are gone from the chat (an Edit or a
    /// Resend runs again from there): viewers remove them.
    Rewound {
        topic: String,
        n: usize,
    },
    /// A handoff note the chat's model wrote, waiting for the person: "Use this" (maybe edited) or
    /// "Cancel". `action` is `here` (a fresh session in this chat) or `new` (a new chat);
    /// `model` is the model that wrote it, as people read it.
    Handoff {
        id: String,
        action: String,
        note: String,
        #[serde(default)]
        model: String,
    },
    /// The handoff note `id` was used or cancelled (`key`: `use` or `cancel`).
    HandoffDone {
        id: String,
        key: String,
    },
    /// A new chat was made from this one (Branch from here, Hand off to a new chat): viewers
    /// list it and may open it.
    Branched {
        chat: String,
        #[serde(default)]
        name: String,
    },
    /// The whole context window of the model the chat runs on (what its context bar measures
    /// against), sent by a holder after each answer.
    Window {
        tokens: u64,
    },
    /// The topics of the chat a holder runs, as its selector shows them, after every line it
    /// handled: the chat (id and name), the topic messages go to now, and the choices (Auto first).
    Topics {
        chat: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        current: String,
        #[serde(default)]
        choices: Vec<TopicChoice>,
        /// A pending move or split, including the suggested name and related topics.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        card: Option<Box<crate::topics::Card>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offer: Option<Vec<(String, String)>>,
        /// How many messages the current topic holds: a window that numbers messages itself
        /// (a chat opened without turn events) must not offer actions past it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        count: Option<usize>,
    },
}

/// One row of a chat's topic selector: `auto` or a topic's number, its words, and whether it is
/// the one chosen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TopicChoice {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub on: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_serialize_with_a_type_tag() {
        let e = Event::Text { text: "hi".into() };
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"type":"text","text":"hi"}"#
        );
        let e = Event::Error {
            message: "x".into(),
        };
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"type":"error","message":"x"}"#
        );
    }

    #[test]
    fn adapter_lines_round_trip() {
        let lines = [
            r#"{"type":"init","session_id":"s"}"#,
            r#"{"type":"tool_use","id":"1","name":"Read","input":{"a":1}}"#,
            r#"{"type":"usage","input_tokens":1,"output_tokens":2}"#,
            r#"{"type":"done","session_id":"s","cost_usd":0.5,"usage":{"input_tokens":3}}"#,
        ];
        for l in lines {
            let e: Event = serde_json::from_str(l).unwrap();
            let again: Event = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
            assert_eq!(e, again);
        }
        let Event::Done(d) = serde_json::from_str::<Event>(lines[3]).unwrap() else {
            panic!()
        };
        assert_eq!(d.usage.input_tokens, 3);
    }
}
