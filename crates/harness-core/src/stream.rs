//! Parsing Claude's stream-json lines into [`Event`]s.

use serde_json::Value;

const PREVIEW_CHARS: usize = 400;

/// Token counts for one message or a whole call.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
}

/// Final result of a call.
#[derive(Debug, Clone, PartialEq)]
pub struct Done {
    pub session_id: String,
    pub is_error: bool,
    pub num_turns: u64,
    pub duration_ms: u64,
    pub cost_usd: f64,
    pub usage: Usage,
    pub permission_denials: Vec<Value>,
    pub result: String,
}

/// One thing that happened during a call.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Init {
        session_id: String,
        model: String,
        tools: Vec<String>,
        mcp_servers: Vec<String>,
    },
    Text(String),
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    /// Token usage of one assistant message.
    Usage(Usage),
    ToolResult {
        id: String,
        is_error: bool,
        preview: String,
    },
    RateLimit {
        status: String,
        resets_at: Option<u64>,
    },
    Done(Done),
    /// Raised by the engine, never parsed from the stream (e.g. non-zero exit).
    Error(String),
}

/// Parse one line; unknown or malformed lines yield no events.
pub fn parse_line(line: &str) -> Vec<Event> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    match v["type"].as_str() {
        Some("system") if v["subtype"] == "init" => vec![init(&v)],
        Some("assistant") => assistant(&v),
        Some("user") => tool_results(&v),
        Some("rate_limit_event") => vec![rate_limit(&v)],
        Some("result") => vec![Event::Done(done(&v))],
        _ => Vec::new(),
    }
}

fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn init(v: &Value) -> Event {
    let list = |key: &str, field: Option<&str>| -> Vec<String> {
        v[key]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|x| match field {
                        Some(f) if x.is_object() => str_of(&x[f]),
                        _ => str_of(x),
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    Event::Init {
        session_id: str_of(&v["session_id"]),
        model: str_of(&v["model"]),
        tools: list("tools", None),
        mcp_servers: list("mcp_servers", Some("name")),
    }
}

fn usage(v: &Value) -> Usage {
    let n = |k: &str| v[k].as_u64().unwrap_or(0);
    Usage {
        input_tokens: n("input_tokens"),
        output_tokens: n("output_tokens"),
        cache_read_tokens: n("cache_read_input_tokens"),
        cache_creation_tokens: n("cache_creation_input_tokens"),
    }
}

fn assistant(v: &Value) -> Vec<Event> {
    let msg = &v["message"];
    let mut events: Vec<Event> = msg["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| match b["type"].as_str() {
            Some("text") => Some(Event::Text(str_of(&b["text"]))),
            Some("tool_use") => Some(Event::ToolUse {
                id: str_of(&b["id"]),
                name: str_of(&b["name"]),
                input: b["input"].clone(),
            }),
            _ => None,
        })
        .collect();
    if msg["usage"].is_object() {
        events.push(Event::Usage(usage(&msg["usage"])));
    }
    events
}

fn tool_results(v: &Value) -> Vec<Event> {
    v["message"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["type"] == "tool_result")
        .map(|b| Event::ToolResult {
            id: str_of(&b["tool_use_id"]),
            is_error: b["is_error"].as_bool().unwrap_or(false),
            preview: preview(&b["content"]),
        })
        .collect()
}

fn preview(content: &Value) -> String {
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    text.chars().take(PREVIEW_CHARS).collect()
}

fn rate_limit(v: &Value) -> Event {
    let info = &v["rate_limit_info"];
    Event::RateLimit {
        status: str_of(&info["status"]),
        resets_at: info["resetsAt"].as_u64(),
    }
}

fn done(v: &Value) -> Done {
    Done {
        session_id: str_of(&v["session_id"]),
        is_error: v["is_error"].as_bool().unwrap_or(false),
        num_turns: v["num_turns"].as_u64().unwrap_or(0),
        duration_ms: v["duration_ms"].as_u64().unwrap_or(0),
        cost_usd: v["total_cost_usd"].as_f64().unwrap_or(0.0),
        usage: usage(&v["usage"]),
        permission_denials: v["permission_denials"]
            .as_array()
            .cloned()
            .unwrap_or_default(),
        result: str_of(&v["result"]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_events() -> Vec<Event> {
        let text = include_str!("../tests/fixtures/read_turn.jsonl");
        text.lines().flat_map(parse_line).collect()
    }

    #[test]
    fn fixture_parses_into_the_expected_events() {
        let events = fixture_events();
        let Event::Init {
            session_id,
            tools,
            mcp_servers,
            ..
        } = &events[0]
        else {
            panic!("first event is not Init: {:?}", events[0]);
        };
        assert_eq!(tools, &vec!["Read".to_string()]);
        assert!(mcp_servers.is_empty());

        let uses: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, Event::ToolUse { .. }))
            .collect();
        assert_eq!(uses.len(), 1);
        let Event::ToolUse { name, input, .. } = uses[0] else {
            unreachable!()
        };
        assert_eq!(name, "Read");
        assert_eq!(input["file_path"], "/work/a.txt");

        let results: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, Event::ToolResult { .. }))
            .collect();
        assert_eq!(results.len(), 1);
        let Event::ToolResult {
            is_error, preview, ..
        } = results[0]
        else {
            unreachable!()
        };
        assert!(!is_error);
        assert!(preview.contains("hello"));

        assert!(events.contains(&Event::Text("hello".into())));
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::RateLimit { status, .. } if status == "allowed")));

        let Some(Event::Done(d)) = events.last() else {
            panic!("last is not Done")
        };
        assert_eq!(d.cost_usd, 0.00046187);
        assert_eq!(d.num_turns, 2);
        assert_eq!(&d.session_id, session_id);
        assert_eq!(d.usage.output_tokens, 126);
        assert_eq!(d.usage.cache_read_tokens, 1747);
        assert_eq!(d.result, "hello");
    }

    #[test]
    fn garbage_and_unknown_lines_are_ignored() {
        assert!(parse_line("not json").is_empty());
        assert!(parse_line(r#"{"type":"stream_event"}"#).is_empty());
        assert!(parse_line(r#"{"type":"system","subtype":"other"}"#).is_empty());
    }

    #[test]
    fn preview_is_truncated_and_joins_text_blocks() {
        let long = "x".repeat(1000);
        let line = serde_json::json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"t","is_error":true,"content":[{"type":"text","text":long}]}]}});
        let events = parse_line(&line.to_string());
        let Event::ToolResult {
            is_error, preview, ..
        } = &events[0]
        else {
            panic!()
        };
        assert!(is_error);
        assert_eq!(preview.len(), PREVIEW_CHARS);
    }

    #[test]
    fn mcp_servers_may_be_objects() {
        let line = r#"{"type":"system","subtype":"init","session_id":"s","mcp_servers":[{"name":"fs","status":"connected"}]}"#;
        let Event::Init { mcp_servers, .. } = &parse_line(line)[0] else {
            panic!()
        };
        assert_eq!(mcp_servers, &vec!["fs".to_string()]);
    }
}
