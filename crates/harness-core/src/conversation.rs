//! The conversation view's data: every dispatch of a task as a [`Turn`], built from the dispatch
//! records and their transcripts. Tool results are previews; the full output is in the transcript
//! file a turn names.

use crate::claude::parse::parse_line;
use crate::engine::DispatchRecord;
use crate::stream::Event;
use crate::workspace::Workspace;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

const INPUT_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// The input in a short form: the command, path or pattern, else the JSON, cut.
    pub input: String,
    pub result_preview: Option<String>,
    /// Full size of the result in characters.
    pub result_chars: Option<usize>,
    pub is_error: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    pub ts: String,
    pub state: Option<String>,
    /// 1, 2, ... per state, in the order of the task's dispatches.
    pub attempt: u32,
    pub agent: Option<String>,
    pub model: String,
    pub session_id: String,
    /// The prompt sent (kept for task dispatches).
    pub user: String,
    pub assistant: String,
    pub tools: Vec<ToolCall>,
    pub cost_usd: f64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub is_error: bool,
    pub compactions: u64,
    pub guard_tripped: Option<String>,
    /// Workspace-relative transcript file.
    pub transcript: String,
}

/// The turns of a task, tool results cut to `[ui] preview_chars`.
pub fn for_task(ws: &Workspace, id: u32) -> Result<Vec<Turn>> {
    let preview = crate::config::Config::load(ws)?.ui.preview_chars;
    for_task_with(ws, id, preview)
}

/// Like [`for_task`] with another preview length (`usize::MAX` keeps what the transcript parser
/// kept, 400 characters).
pub fn for_task_with(ws: &Workspace, id: u32, preview_chars: usize) -> Result<Vec<Turn>> {
    let all = crate::stats::load(ws, None)?;
    // Records sharing a transcript (a resumed session id) take its processes in order.
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut transcripts: HashMap<String, Vec<Vec<Event>>> = HashMap::new();
    let mut attempts: HashMap<Option<String>, u32> = HashMap::new();
    let mut turns = Vec::new();
    for (i, r) in all.iter().enumerate() {
        let nth = {
            let n = seen.entry(r.transcript.clone()).or_insert(0);
            *n += 1;
            *n - 1
        };
        if r.task.as_deref().and_then(|t| t.parse::<u32>().ok()) != Some(id) {
            continue;
        }
        let total = all[i..]
            .iter()
            .chain(all[..i].iter())
            .filter(|o| o.transcript == r.transcript)
            .count();
        let segments = transcripts
            .entry(r.transcript.clone())
            .or_insert_with(|| segments(ws, &r.transcript));
        let events: Vec<Event> = if segments.len() == total {
            segments.get(nth).cloned().unwrap_or_default()
        } else if nth == 0 {
            segments.iter().flatten().cloned().collect()
        } else {
            Vec::new()
        };
        let attempt = attempts.entry(r.state.clone()).or_insert(0);
        *attempt += 1;
        turns.push(turn(r, *attempt, &events, preview_chars));
    }
    Ok(turns)
}

/// The transcript's events, one list per backend process (split at each `init`).
fn segments(ws: &Workspace, rel: &str) -> Vec<Vec<Event>> {
    let text = std::fs::read_to_string(ws.root.join(rel)).unwrap_or_default();
    let mut out: Vec<Vec<Event>> = Vec::new();
    for line in text.lines() {
        let mut events = parse_line(line);
        if events.is_empty() {
            // Backends that already write normalized events.
            if let Ok(e) = serde_json::from_str::<Event>(line) {
                events.push(e);
            }
        }
        for e in events {
            if matches!(e, Event::Init { .. }) || out.is_empty() {
                out.push(Vec::new());
            }
            if let Some(last) = out.last_mut() {
                last.push(e);
            }
        }
    }
    out
}

fn turn(r: &DispatchRecord, attempt: u32, events: &[Event], preview: usize) -> Turn {
    let mut assistant = String::new();
    let mut tools: Vec<ToolCall> = Vec::new();
    for e in events {
        match e {
            Event::Text { text } => {
                if !assistant.is_empty() {
                    assistant.push('\n');
                }
                assistant.push_str(text);
            }
            Event::ToolUse { id, name, input } => tools.push(ToolCall {
                id: id.clone(),
                name: name.clone(),
                input: short_input(input),
                result_preview: None,
                result_chars: None,
                is_error: false,
            }),
            Event::ToolResult {
                id,
                is_error,
                preview: p,
                chars,
            } => {
                if let Some(t) = tools.iter_mut().find(|t| t.id == *id) {
                    t.result_preview = Some(cut(p, preview));
                    t.result_chars = Some(*chars);
                    t.is_error = *is_error;
                }
            }
            _ => {}
        }
    }
    Turn {
        ts: r.ts.clone(),
        state: r.state.clone(),
        attempt,
        agent: r.agent.clone(),
        model: r.model.clone(),
        session_id: r.session_id.clone(),
        user: r.prompt.clone().unwrap_or_default(),
        assistant,
        tools,
        cost_usd: r.cost_usd,
        input_tokens: r.input_tokens,
        output_tokens: r.output_tokens,
        cache_read_tokens: r.cache_read_tokens,
        cache_creation_tokens: r.cache_creation_tokens,
        is_error: r.is_error,
        compactions: r.compactions,
        guard_tripped: r.guard_tripped.clone(),
        transcript: r.transcript.clone(),
    }
}

fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max).collect();
    format!("{head}...")
}

fn short_input(input: &Value) -> String {
    for key in [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "description",
    ] {
        if let Some(s) = input.get(key).and_then(Value::as_str) {
            return cut(s, INPUT_CHARS);
        }
    }
    cut(&input.to_string(), INPUT_CHARS)
}
