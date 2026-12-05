//! Claude Code's built-in subagent types (`general-purpose`, `Explore`, ...). The harness offers
//! only the workspace's subagents, so it denies every built-in type it did not define itself:
//! `--disallowedTools "Agent(<type>)"` (verified on claude 2.1.333: the model then lists only
//! the `--agents` types). The built-ins are not hardcoded: the `init` event of a call with no
//! `--agents` lists them, once per CLI version, and the list is cached next to the fingerprints.

use crate::catalogue;
use serde_json::{json, Map, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Set on the probe process so a test double can tell it from a real call.
pub const PROBE_ENV: (&str, &str) = ("HARNESS_PROBE", "builtin-agents");

fn cache_path() -> PathBuf {
    catalogue::cache_dir().join("builtin-agents.json")
}

fn read_cache() -> Map<String, Value> {
    std::fs::read_to_string(cache_path())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// The built-in agent types of CLI `version`: from the cache, else from a probe (cached).
/// `None` when the probe fails; nothing is excluded then, and the call goes ahead.
pub fn builtins(binary: &str, version: &str, model: &str) -> Option<Vec<String>> {
    let mut cache = read_cache();
    if let Some(list) = cache.get(version).and_then(|v| v.as_array()) {
        return Some(
            list.iter()
                .filter_map(|n| n.as_str().map(String::from))
                .collect(),
        );
    }
    let list = probe(binary, model)?;
    cache.insert(version.to_string(), json!(list));
    let _ = std::fs::create_dir_all(catalogue::cache_dir());
    let _ = std::fs::write(cache_path(), Value::Object(cache).to_string());
    Some(list)
}

/// Start `claude` with no `--agents`, read its `init` event (sent before any model request) and
/// stop it. The names in the event's `agents` list are the built-in types.
fn probe(binary: &str, model: &str) -> Option<Vec<String>> {
    let (system, prompt) = super::probe::texts();
    let mut child = Command::new(binary)
        .args([
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--model",
            model,
        ])
        .args(["--system-prompt", &system, "--tools", "Agent"])
        .args([
            "--setting-sources",
            "",
            "--strict-mcp-config",
            "--disable-slash-commands",
        ])
        .env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")
        .env(PROBE_ENV.0, PROBE_ENV.1)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(prompt.as_bytes());
    }
    let stdout = child.stdout.take()?;
    let mut found = None;
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if v["type"] == "system" && v["subtype"] == "init" {
            found = v["agents"].as_array().map(|a| {
                a.iter()
                    .filter_map(|n| n.as_str().map(String::from))
                    .collect()
            });
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    found
}

/// The `Agent(<type>)` deny rules for every built-in type not defined by the workspace.
pub fn deny_rules(builtins: &[String], defined: &[String]) -> Vec<String> {
    builtins
        .iter()
        .filter(|b| !defined.contains(b))
        .map(|b| format!("Agent({b})"))
        .collect()
}

// Uses the probe's shell-script recorder, so Unix only.
#[cfg(all(test, unix))]
mod golden_tests {
    #[test]
    fn golden_builtin_agents_probe_call() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = super::super::probe::golden_tests::recorder(tmp.path());
        let _ = super::probe(&bin, "m1");
        let argv = std::fs::read_to_string(format!("{bin}.argv")).unwrap();
        let stdin = std::fs::read_to_string(format!("{bin}.stdin")).unwrap();
        crate::golden::check("probe-builtin", &format!("{argv}=== stdin ===\n{stdin}\n"));
    }
}
