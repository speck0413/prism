//! `.prism/mcp.json` in Claude's format; unknown fields are preserved on write.

use crate::workspace::Workspace;
use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

const KEY: &str = "mcpServers";

/// Read `mcp.json`; a missing file is an empty config.
pub fn read(ws: &Workspace) -> Result<Value> {
    let path = ws.mcp_path();
    if !path.exists() {
        return Ok(json!({ KEY: {} }));
    }
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

/// `mcp.json` reduced to the servers in `names` (other top-level fields are kept).
pub fn only(ws: &Workspace, names: &[String]) -> Result<Value> {
    let mut value = read(ws)?;
    servers_mut(&mut value)?.retain(|k, _| names.contains(k));
    Ok(value)
}

/// A config file holding just the servers in `names`, under `.prism/runs/`; `None` when empty.
pub fn enabled_config(ws: &Workspace, names: &[String]) -> Result<Option<std::path::PathBuf>> {
    if names.is_empty() {
        return Ok(None);
    }
    let value = only(ws, names)?;
    let path = ws
        .runs_dir()
        .join(format!("mcp-enabled-{}.json", names.join("+")));
    write_if_changed(&path, &value)?;
    Ok(Some(path))
}

/// Write `value` to `path` atomically, unless the file already has exactly that content.
pub fn write_if_changed(path: &std::path::Path, value: &Value) -> Result<()> {
    let text = serde_json::to_string_pretty(value)? + "\n";
    if std::fs::read_to_string(path).ok().as_deref() != Some(text.as_str()) {
        let dir = path.parent().context("config path has no parent")?;
        std::fs::create_dir_all(dir)?;
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)?;
    }
    Ok(())
}

/// Write `mcp.json` pretty-printed.
pub fn write(ws: &Workspace, value: &Value) -> Result<()> {
    let path = ws.mcp_path();
    let mut text = serde_json::to_string_pretty(value)?;
    text.push('\n');
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))
}

fn servers_mut(value: &mut Value) -> Result<&mut Map<String, Value>> {
    let root = value.as_object_mut().context("mcp.json is not an object")?;
    root.entry(KEY)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .with_context(|| format!("{KEY} is not an object"))
}

fn insert(ws: &Workspace, name: &str, entry: Value) -> Result<()> {
    let mut value = read(ws)?;
    let servers = servers_mut(&mut value)?;
    if servers.contains_key(name) {
        bail!("MCP server {name} already exists; remove it first");
    }
    servers.insert(name.to_string(), entry);
    write(ws, &value)
}

/// Add a stdio server.
pub fn add_stdio(
    ws: &Workspace,
    name: &str,
    command: &str,
    args: &[String],
    env: &[(String, String)],
) -> Result<()> {
    let mut entry = json!({ "command": command, "args": args });
    if !env.is_empty() {
        let env: Map<String, Value> = env.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        entry["env"] = Value::Object(env);
    }
    insert(ws, name, entry)
}

/// Add an HTTP server.
pub fn add_http(ws: &Workspace, name: &str, url: &str) -> Result<()> {
    insert(ws, name, json!({ "type": "http", "url": url }))
}

/// Remove a server; errors if it does not exist.
pub fn remove(ws: &Workspace, name: &str) -> Result<()> {
    let mut value = read(ws)?;
    if servers_mut(&mut value)?.remove(name).is_none() {
        bail!("no MCP server named {name}");
    }
    write(ws, &value)
}

/// The tool definitions of the stdio server `name` in `mcp.json`, asked with `initialize` and
/// `tools/list` (newline-delimited JSON-RPC) and then stopped. An error for an HTTP server, one
/// that does not answer within `timeout`, or one that fails.
pub fn list_tools(ws: &Workspace, name: &str, timeout: std::time::Duration) -> Result<Vec<Value>> {
    use std::io::{BufRead, Write};
    use std::process::{Command, Stdio};
    use std::time::Instant;
    let value = read(ws)?;
    let entry = value
        .get(KEY)
        .and_then(|s| s.get(name))
        .with_context(|| format!("no MCP server named {name}"))?;
    let command = entry
        .get("command")
        .and_then(Value::as_str)
        .with_context(|| format!("MCP server {name} is not a stdio server"))?;
    let args: Vec<&str> = entry
        .get("args")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut cmd = Command::new(command);
    crate::childenv::scrub(&mut cmd);
    cmd.args(args)
        .current_dir(&ws.root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(env) = entry.get("env").and_then(Value::as_object) {
        cmd.envs(env.iter().filter_map(|(k, v)| Some((k, v.as_str()?))));
    }
    let mut child = cmd.spawn().with_context(|| format!("starting {command}"))?;
    let mut stdin = child.stdin.take().context("no stdin")?;
    let stdout = child.stdout.take().context("no stdout")?;
    let (tx, lines) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout)
            .lines()
            .map_while(|l| l.ok())
        {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + timeout;
    let mut ask = |req: Value, id: Option<u64>| -> Result<Value> {
        writeln!(stdin, "{req}")?;
        stdin.flush()?;
        let Some(id) = id else { return Ok(Value::Null) };
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = lines
                .recv_timeout(left)
                .map_err(|_| anyhow::anyhow!("MCP server {name} did not answer in time"))?;
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                if v["id"] == json!(id) {
                    return Ok(v);
                }
            }
        }
    };
    let result = (|| {
        ask(
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": {"name": "prism", "version": env!("CARGO_PKG_VERSION")}}}),
            Some(1),
        )?;
        ask(
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            None,
        )?;
        let reply = ask(
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
            Some(2),
        )?;
        reply["result"]["tools"]
            .as_array()
            .cloned()
            .with_context(|| format!("MCP server {name} returned no tool list"))
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}

/// `(name, one-line summary)` per server, sorted by name.
pub fn list(ws: &Workspace) -> Result<Vec<(String, String)>> {
    let mut value = read(ws)?;
    let servers = servers_mut(&mut value)?;
    Ok(servers
        .iter()
        .map(|(n, e)| (n.clone(), summary(e)))
        .collect())
}

fn summary(entry: &Value) -> String {
    if let Some(url) = entry.get("url").and_then(Value::as_str) {
        return format!("http {url}");
    }
    let command = entry.get("command").and_then(Value::as_str).unwrap_or("?");
    let args = entry
        .get("args")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    format!("stdio {command} {args}").trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> (tempfile::TempDir, Workspace) {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join(".prism")).unwrap();
        let ws = Workspace::at(tmp.path());
        (tmp, ws)
    }

    #[test]
    fn missing_file_is_empty() {
        let (_t, ws) = ws();
        assert!(list(&ws).unwrap().is_empty());
    }

    #[test]
    fn add_stdio_with_env_then_list_and_remove() {
        let (_t, ws) = ws();
        let env = vec![("K".to_string(), "V".to_string())];
        add_stdio(&ws, "fs", "npx", &["-y".into(), "srv".into()], &env).unwrap();
        let v = read(&ws).unwrap();
        assert_eq!(v["mcpServers"]["fs"]["command"], "npx");
        assert_eq!(v["mcpServers"]["fs"]["env"]["K"], "V");
        assert_eq!(
            list(&ws).unwrap(),
            vec![("fs".to_string(), "stdio npx -y srv".to_string())]
        );
        remove(&ws, "fs").unwrap();
        assert!(list(&ws).unwrap().is_empty());
        assert!(remove(&ws, "fs").is_err());
    }

    #[test]
    fn stdio_without_env_omits_the_key() {
        let (_t, ws) = ws();
        add_stdio(&ws, "a", "cmd", &[], &[]).unwrap();
        assert!(read(&ws).unwrap()["mcpServers"]["a"].get("env").is_none());
    }

    #[test]
    fn add_http_sets_type_and_url() {
        let (_t, ws) = ws();
        add_http(&ws, "web", "https://x/mcp").unwrap();
        let v = read(&ws).unwrap();
        assert_eq!(
            v["mcpServers"]["web"],
            json!({"type": "http", "url": "https://x/mcp"})
        );
        assert_eq!(list(&ws).unwrap()[0].1, "http https://x/mcp");
    }

    #[test]
    fn unknown_fields_survive_and_duplicates_are_rejected() {
        let (_t, ws) = ws();
        std::fs::write(ws.mcp_path(), r#"{"extra":{"a":1},"mcpServers":{}}"#).unwrap();
        add_http(&ws, "w", "u").unwrap();
        assert_eq!(read(&ws).unwrap()["extra"]["a"], 1);
        assert!(add_http(&ws, "w", "u").is_err());
    }
}
