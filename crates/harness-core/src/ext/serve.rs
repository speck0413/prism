//! A minimal MCP server over stdio (newline-delimited JSON-RPC 2.0) exposing extension tools.

use super::Extensions;
use anyhow::Result;
use serde_json::{json, Value};
use std::io::{BufRead, Write};

/// Newest MCP protocol revision this server speaks; older ones are echoed when the client asks.
pub const LATEST_PROTOCOL: &str = "2025-11-25";
const SUPPORTED: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// Answer requests from `input` on `out` until end of input.
pub fn serve(ext: &Extensions, input: impl BufRead, mut out: impl Write) -> Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(req) => handle(ext, &req),
            Err(e) => Some(error(
                Value::Null,
                PARSE_ERROR,
                &format!("parse error: {e}"),
            )),
        };
        if let Some(r) = reply {
            writeln!(out, "{r}")?;
            out.flush()?;
        }
    }
    Ok(())
}

fn ok(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// One request; notifications (no `id`) get no answer.
fn handle(ext: &Extensions, req: &Value) -> Option<Value> {
    let id = req.get("id").cloned();
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        return id.map(|id| error(id, INVALID_REQUEST, "missing method"));
    };
    let id = id?;
    let params = &req["params"];
    Some(match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or_default();
            let version = SUPPORTED
                .iter()
                .find(|v| **v == asked)
                .unwrap_or(&LATEST_PROTOCOL);
            ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "harness", "version": env!("CARGO_PKG_VERSION")},
                }),
            )
        }
        "ping" => ok(id, json!({})),
        "tools/list" => {
            let tools: Vec<Value> = ext
                .tools()
                .into_iter()
                .map(|t| {
                    json!({"name": t.name, "description": t.description, "inputSchema": t.schema})
                })
                .collect();
            ok(id, json!({"tools": tools}))
        }
        "tools/call" => {
            let Some(name) = params["name"].as_str() else {
                return Some(error(id, INVALID_PARAMS, "tools/call needs a name"));
            };
            if !ext.tools().iter().any(|t| t.name == name) {
                return Some(error(id, INVALID_PARAMS, &format!("unknown tool {name}")));
            }
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let (text, is_error) = match ext.call_tool(name, &args) {
                Ok(t) => (t, false),
                Err(e) => (format!("{e:#}"), true),
            };
            ok(
                id,
                json!({"content": [{"type": "text", "text": text}], "isError": is_error}),
            )
        }
        other => error(id, METHOD_NOT_FOUND, &format!("unknown method {other}")),
    })
}
