//! Parsing Claude's stream-json lines into normalized [`Event`]s.

use crate::stream::{Done, Event, ModelUsage, Usage};
use serde_json::Value;
use std::collections::BTreeMap;

/// How much of a tool's result the event carries: enough for a person to read all of an ordinary
/// result in the chat; `chars` says when it was cut.
pub const PREVIEW_CHARS: usize = 64_000;

/// Parse one line; unknown or malformed lines yield no events.
pub fn parse_line(line: &str) -> Vec<Event> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    match v["type"].as_str() {
        Some("system") if v["subtype"] == "init" => vec![init(&v)],
        Some("system") if v["subtype"] == "status" => vec![Event::Status {
            status: v["status"].as_str().map(String::from),
        }],
        Some("system") if v["subtype"] == "compact_boundary" => vec![compacted(&v)],
        Some("assistant") => assistant(&v),
        Some("user") => tool_results(&v),
        Some("rate_limit_event") => rate_limit(&v),
        Some("result") => result(&v),
        Some("stream_event") => delta(&v).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// A piece of the answer's text or of the thinking (`--include-partial-messages`); other stream
/// events are not used.
fn delta(v: &Value) -> Option<Event> {
    let e = &v["event"];
    if e["type"] != "content_block_delta" {
        return None;
    }
    let d = &e["delta"];
    match d["type"].as_str()? {
        "text_delta" => {
            let text = d["text"].as_str()?;
            (!text.is_empty()).then(|| Event::TextDelta {
                text: text.to_string(),
            })
        }
        "thinking_delta" => {
            let text = d["thinking"].as_str()?;
            (!text.is_empty()).then(|| Event::ThinkingDelta {
                text: text.to_string(),
            })
        }
        _ => None,
    }
}

/// The result of a call: Claude's own spend or turn limit also raises a guard event first.
fn result(v: &Value) -> Vec<Event> {
    let rule = match v["subtype"].as_str() {
        Some("error_max_budget_usd") => Some(crate::guard::MAX_BUDGET),
        Some("error_max_turns") => Some(crate::guard::MAX_TURNS),
        _ => None,
    };
    let mut events: Vec<Event> = rule
        .map(|r| Event::GuardTripped {
            rule: r.to_string(),
            message: format!("{r}: the backend stopped the call at its own limit"),
        })
        .into_iter()
        .collect();
    events.extend(limited_result(v));
    let d = done(v);
    let stopped = d.stop_reason == crate::stream::STOPPED;
    events.push(Event::Done(d));
    // The answer to Prism's interrupt request: the turn is over, as after a kill (the reader
    // fills in the words).
    if stopped {
        events.push(Event::Interrupted {
            text: String::new(),
        });
    }
    events
}

/// A result that ends a turn the person stopped (Claude Code's `aborted_streaming`,
/// `aborted_tools`): not a failure.
fn stopped(v: &Value) -> bool {
    v["terminal_reason"]
        .as_str()
        .is_some_and(|r| r.starts_with("aborted"))
}

fn compacted(v: &Value) -> Event {
    let m = &v["compact_metadata"];
    Event::Compacted {
        pre_tokens: m["pre_tokens"].as_u64().unwrap_or(0),
        post_tokens: m["post_tokens"].as_u64().unwrap_or(0),
        duration_ms: m["duration_ms"].as_u64().unwrap_or(0),
        trigger: str_of(&m["trigger"]),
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
        cache_write_1h_tokens: v["cache_creation"]["ephemeral_1h_input_tokens"]
            .as_u64()
            .unwrap_or(0),
    }
}

fn assistant(v: &Value) -> Vec<Event> {
    // Claude Code's own text for a refused model ("Run --model to pick ...") is CLI wording: the
    // result says the model was refused, and Prism says it in its own words.
    if v["is_api_error_message"].as_bool() == Some(true) && v["error"] == "model_not_found" {
        return Vec::new();
    }
    let msg = &v["message"];
    let mut events: Vec<Event> = msg["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| match b["type"].as_str() {
            Some("text") => Some(Event::Text {
                text: str_of(&b["text"]),
            }),
            // Thinking the backend left empty (not shown, only signed) is not an event.
            Some("thinking") => b["thinking"]
                .as_str()
                .filter(|t| !t.trim().is_empty())
                .map(|t| Event::Thinking {
                    text: t.to_string(),
                }),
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
    if let Some(id) = v["uuid"].as_str().filter(|u| !u.is_empty()) {
        events.push(Event::MessageId { id: id.to_string() });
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
            chars: content_text(&b["content"]).chars().count(),
        })
        .collect()
}

fn preview(content: &Value) -> String {
    content_text(content).chars().take(PREVIEW_CHARS).collect()
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Claude Code's rate-limit report; status `rejected` is its usage limit (the call was refused),
/// which is also an [`Event::Unavailable`] with the reset time it gives (`resetsAt`, unix seconds).
fn rate_limit(v: &Value) -> Vec<Event> {
    let info = &v["rate_limit_info"];
    let status = str_of(&info["status"]);
    let resets_at = info["resetsAt"].as_u64();
    let mut out = vec![Event::RateLimit {
        status: status.clone(),
        resets_at,
    }];
    if status == "rejected" {
        out.push(Event::Unavailable {
            reason: crate::fallback::USAGE_LIMIT.into(),
            resets_at,
            resets: String::new(),
            detail: info.to_string(),
        });
    }
    out
}

/// A failed result whose API status is 429 (`api_error_status`): Claude's usage or rate limit.
fn limited_result(v: &Value) -> Option<Event> {
    (v["is_error"].as_bool() == Some(true) && v["api_error_status"].as_u64() == Some(429)).then(
        || Event::Unavailable {
            reason: crate::fallback::USAGE_LIMIT.into(),
            resets_at: None,
            resets: String::new(),
            detail: serde_json::json!({
                "subtype": v["subtype"],
                "api_error_status": v["api_error_status"],
            })
            .to_string(),
        },
    )
}

/// The rejection of an unknown or unavailable model: a failed result whose API error is 404
/// (`not_found_error`, reason `api_error`) or whose text names `unrecognized_model`, and whose
/// own request used nothing. Its `total_cost_usd` is not a test: a resumed session carries the
/// cost of its earlier calls in it.
pub fn model_rejected(v: &Value) -> bool {
    let failed = v["is_error"].as_bool() == Some(true);
    let not_found = v["api_error_status"].as_u64() == Some(404)
        && (v["terminal_reason"].as_str() == Some("api_error")
            || v["api_error_type"].as_str() == Some("not_found_error"));
    let u = usage(&v["usage"]);
    let nothing_used =
        u.input_tokens + u.output_tokens + u.cache_read_tokens + u.cache_creation_tokens == 0;
    failed && nothing_used && (not_found || str_of(&v["result"]).contains(UNRECOGNIZED_MODEL))
}

/// The marker Claude Code prints for a model it does not recognise.
pub const UNRECOGNIZED_MODEL: &str = "unrecognized_model";

/// The result event's `modelUsage` (camelCase keys) per model; `usage` there covers only the last
/// API request, so the totals are summed from this map.
fn model_usage(v: &Value) -> BTreeMap<String, ModelUsage> {
    let n = |m: &Value, k: &str| m[k].as_u64().unwrap_or(0);
    v["modelUsage"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, m)| {
            let u = ModelUsage {
                usage: Usage {
                    input_tokens: n(m, "inputTokens"),
                    output_tokens: n(m, "outputTokens"),
                    cache_read_tokens: n(m, "cacheReadInputTokens"),
                    cache_creation_tokens: n(m, "cacheCreationInputTokens"),
                    ..Usage::default()
                },
                cost_usd: m["costUSD"].as_f64().unwrap_or(0.0),
            };
            (name.clone(), u)
        })
        .collect()
}

fn done(v: &Value) -> Done {
    let models = model_usage(v);
    let (usage, cost_usd) = if models.is_empty() {
        (
            usage(&v["usage"]),
            v["total_cost_usd"].as_f64().unwrap_or(0.0),
        )
    } else {
        let mut t = Usage::default();
        for m in models.values() {
            t.input_tokens += m.usage.input_tokens;
            t.output_tokens += m.usage.output_tokens;
            t.cache_read_tokens += m.usage.cache_read_tokens;
            t.cache_creation_tokens += m.usage.cache_creation_tokens;
        }
        // The per-model map has no cache tier; the call's own usage does.
        t.cache_write_1h_tokens = usage(&v["usage"]).cache_write_1h_tokens;
        (t, models.values().map(|m| m.cost_usd).sum())
    };
    Done {
        models,
        model_rejected: model_rejected(v),
        stop_reason: if stopped(v) {
            crate::stream::STOPPED.into()
        } else {
            String::new()
        },
        session_id: str_of(&v["session_id"]),
        is_error: v["is_error"].as_bool().unwrap_or(false) && !stopped(v),
        num_turns: v["num_turns"].as_u64().unwrap_or(0),
        duration_ms: v["duration_ms"].as_u64().unwrap_or(0),
        cost_usd,
        usage,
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
        let text = include_str!("../../tests/fixtures/read_turn.jsonl");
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

        assert!(events.contains(&Event::Text {
            text: "hello".into()
        }));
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
    fn compaction_events_are_normalized() {
        let start = parse_line(r#"{"type":"system","subtype":"status","status":"compacting"}"#);
        assert_eq!(
            start,
            [Event::Status {
                status: Some("compacting".into())
            }]
        );
        let end = parse_line(
            r#"{"type":"system","subtype":"status","status":null,"compact_result":"success"}"#,
        );
        assert_eq!(end, [Event::Status { status: None }]);
        let boundary = parse_line(
            r#"{"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"auto","pre_tokens":65000,"post_tokens":9000,"cumulative_dropped_tokens":56000,"duration_ms":11600}}"#,
        );
        assert_eq!(
            boundary,
            [Event::Compacted {
                pre_tokens: 65000,
                post_tokens: 9000,
                duration_ms: 11600,
                trigger: "auto".into()
            }]
        );
    }

    #[test]
    fn the_backends_own_budget_stop_raises_a_guard_event_before_the_result() {
        let line = r#"{"type":"result","subtype":"error_max_budget_usd","session_id":"s","is_error":true,"total_cost_usd":0.3}"#;
        let events = parse_line(line);
        assert!(
            matches!(&events[0], Event::GuardTripped { rule, .. } if rule == "max_budget_usd_per_call")
        );
        assert!(matches!(events[1], Event::Done(_)));
        let ok = parse_line(r#"{"type":"result","subtype":"success","session_id":"s"}"#);
        assert_eq!(ok.len(), 1);
    }

    #[test]
    fn garbage_and_unknown_lines_are_ignored() {
        assert!(parse_line("not json").is_empty());
        assert!(parse_line(r#"{"type":"stream_event"}"#).is_empty());
        let start = r#"{"type":"stream_event","event":{"type":"content_block_start","index":0}}"#;
        assert!(parse_line(start).is_empty());
        let piece = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hal"}}}"#;
        assert_eq!(parse_line(piece), [Event::TextDelta { text: "Hal".into() }]);
        assert!(parse_line(r#"{"type":"system","subtype":"other"}"#).is_empty());
    }

    #[test]
    fn thinking_comes_from_its_structured_fields_only() {
        // Pieces while it is written (Claude Code's summarized thinking).
        let piece = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Working out"}}}"#;
        assert_eq!(
            parse_line(piece),
            [Event::ThinkingDelta {
                text: "Working out".into()
            }]
        );
        // An empty piece (thinking not shown, only counted) is nothing.
        let empty = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"","estimated_tokens":50}}}"#;
        assert!(parse_line(empty).is_empty());
        let sig = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"abc"}}}"#;
        assert!(parse_line(sig).is_empty());
        // The whole block in the assistant message; a signed empty block is not an event.
        let whole = r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"17 times 23 is 391.","signature":"x"},{"type":"text","text":"391"}]}}"#;
        assert_eq!(
            parse_line(whole),
            [
                Event::Thinking {
                    text: "17 times 23 is 391.".into()
                },
                Event::Text { text: "391".into() }
            ]
        );
        let hidden = r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"","signature":"x"}]}}"#;
        assert!(parse_line(hidden).is_empty());
    }

    #[test]
    fn preview_is_truncated_and_joins_text_blocks() {
        let long = "x".repeat(PREVIEW_CHARS + 100);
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

    /// Claude Code 2.1.326's own record of a usage limit (a session transcript, 2026-11-19):
    /// `rate_limit_info.status` `rejected` with `resetsAt`, `apiErrorStatus` 429. In stream-json
    /// the same facts arrive as a `rate_limit_event` and a failed result with
    /// `api_error_status` 429.
    #[test]
    fn claudes_usage_limit_is_unavailable_with_its_reset() {
        let ev = parse_line(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1795086000,"rateLimitType":"seven_day","overageStatus":"rejected","isUsingOverage":false}}"#,
        );
        assert!(ev
            .iter()
            .any(|e| matches!(e, Event::RateLimit { status, .. } if status == "rejected")));
        assert!(ev.iter().any(|e| matches!(e, Event::Unavailable { reason, resets_at: Some(1795086000), .. } if reason == "usage_limit")));
        let ev = parse_line(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1795086000}}"#,
        );
        assert!(!ev.iter().any(|e| matches!(e, Event::Unavailable { .. })));
        let ev = parse_line(
            r#"{"type":"result","subtype":"success","is_error":true,"api_error_status":429,"result":"You've hit your weekly limit · resets 5am (America/Chicago)","session_id":"s","total_cost_usd":0}"#,
        );
        assert!(
            matches!(&ev[0], Event::Unavailable { reason, resets_at: None, .. } if reason == "usage_limit")
        );
        assert!(matches!(ev.last(), Some(Event::Done(d)) if d.is_error));
        // Another failure is not a usage limit, whatever its words say.
        let ev = parse_line(
            r#"{"type":"result","subtype":"success","is_error":true,"api_error_status":500,"result":"usage limit","session_id":"s"}"#,
        );
        assert!(!ev.iter().any(|e| matches!(e, Event::Unavailable { .. })));
    }

    /// Claude Code 2.1.345 on `--model claude-haiku-9-9` in a resumed session: the result
    /// carries the session's earlier cost, and the model is still the one it refused (F8).
    #[test]
    fn a_refused_model_is_recognised_in_a_session_that_already_cost_something() {
        let line = r#"{"type":"result","subtype":"success","is_error":true,"api_error_status":404,"api_error_type":"not_found_error","terminal_reason":"api_error","session_id":"s","total_cost_usd":0.00861915,"usage":{"input_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":0},"modelUsage":{"claude-haiku-5-5":{"inputTokens":6,"outputTokens":243,"cacheReadInputTokens":60525,"cacheCreationInputTokens":39459,"costUSD":0.00861915}},"num_turns":1,"result":"There's an issue with the selected model (claude-haiku-9-9). It may not exist or you may not have access to it. Run --model to pick a different model."}"#;
        let Some(Event::Done(d)) = parse_line(line).pop() else {
            panic!()
        };
        assert!(d.model_rejected);
        // A call that did work before its 404 is not a refused model.
        let worked = line.replace(r#""input_tokens":0,"#, r#""input_tokens":9,"#);
        let Some(Event::Done(d)) = parse_line(&worked).pop() else {
            panic!()
        };
        assert!(!d.model_rejected);
        // Nor is another failure that used nothing.
        let other = line
            .replace("404", "500")
            .replace("not_found_error", "api_error")
            .replace(
                r#""terminal_reason":"api_error""#,
                r#""terminal_reason":"x""#,
            );
        let Some(Event::Done(d)) = parse_line(&other).pop() else {
            panic!()
        };
        assert!(!d.model_rejected);
    }

    /// Claude Code 2.1.345's answer to a stream-json interrupt request: the partial answer as
    /// an assistant message, then a result with the turn's cost (F15).
    #[test]
    fn a_stopped_turn_ends_with_its_own_result_and_then_the_stop() {
        let lines = [
            r#"{"type":"assistant","message":{"model":"claude-haiku-5-5","id":"msg_1","type":"message","role":"assistant","content":[{"type":"text","text":"The Fox Who Kept the Lantern\n\nEvery autumn, the f"}],"stop_reason":null,"usage":{"input_tokens":2,"cache_creation_input_tokens":13444,"cache_read_input_tokens":14699,"output_tokens":2}},"session_id":"s","uuid":"u1"}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user]"}]},"session_id":"s","uuid":"u2"}"#,
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_streaming","session_id":"s","total_cost_usd":0.00285249,"usage":{"input_tokens":0,"output_tokens":0},"modelUsage":{"claude-haiku-5-5":{"inputTokens":2,"outputTokens":33,"cacheReadInputTokens":14699,"cacheCreationInputTokens":13444,"costUSD":0.00285249}},"num_turns":1}"#,
        ];
        let events: Vec<Event> = lines.iter().flat_map(|l| parse_line(l)).collect();
        assert!(events.contains(&Event::Text {
            text: "The Fox Who Kept the Lantern\n\nEvery autumn, the f".into()
        }));
        let n = events.len();
        let Event::Done(d) = &events[n - 2] else {
            panic!("{events:?}")
        };
        assert_eq!(d.stop_reason, crate::stream::STOPPED);
        assert!(!d.is_error);
        assert!((d.cost_usd - 0.00285249).abs() < 1e-12);
        assert!(matches!(&events[n - 1], Event::Interrupted { .. }));
        // An ordinary failure is still one, and is not a stop.
        let failed = parse_line(
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"session_id":"s"}"#,
        );
        assert!(matches!(&failed[..], [Event::Done(d)] if d.is_error && d.stop_reason.is_empty()));
    }

    /// F11: the CLI's message for a refused model is not shown as the answer.
    #[test]
    fn the_clis_words_for_a_refused_model_are_not_the_answer() {
        let line = r#"{"type":"assistant","message":{"id":"x","model":"<synthetic>","role":"assistant","content":[{"type":"text","text":"There's an issue with the selected model (claude-haiku-9-9). It may not exist or you may not have access to it. Run --model to pick a different model."}],"usage":{"input_tokens":0,"output_tokens":0}},"session_id":"s","uuid":"u","error":"model_not_found","is_api_error_message":true,"api_error_status":404}"#;
        assert!(parse_line(line).is_empty());
        // Another API error's words still show.
        let other = line.replace("model_not_found", "rate_limit");
        assert!(parse_line(&other)
            .iter()
            .any(|e| matches!(e, Event::Text { .. })));
    }

    #[test]
    fn result_usage_is_summed_from_model_usage_with_a_fallback() {
        let text = include_str!("../../tests/fixtures/two_iterations.jsonl");
        let events: Vec<Event> = text.lines().flat_map(parse_line).collect();
        let Some(Event::Done(d)) = events.last() else {
            panic!()
        };
        // `usage` (last request only) says 3 input tokens; the models sum to 53.
        assert_eq!(d.usage.input_tokens, 53);
        assert_eq!(d.usage.output_tokens, 37);
        assert_eq!(d.usage.cache_read_tokens, 700);
        assert_eq!(d.usage.cache_creation_tokens, 550);
        assert_eq!(d.models.len(), 2);
        assert!((d.cost_usd - 0.0175).abs() < 1e-9);

        let line = r#"{"type":"result","session_id":"s","total_cost_usd":0.5,"usage":{"input_tokens":3,"output_tokens":4}}"#;
        let Some(Event::Done(d)) = parse_line(line).pop() else {
            panic!()
        };
        assert_eq!((d.usage.input_tokens, d.usage.output_tokens), (3, 4));
        assert!(d.models.is_empty());
        assert_eq!(d.cost_usd, 0.5);
    }
}
