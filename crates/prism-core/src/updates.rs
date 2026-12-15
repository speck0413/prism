//! Is a harness (Claude Code, pi, Antigravity) out of date, and its own update command.
//!
//! The installed version comes from the harness's own `--version`; the newest from where the
//! harness itself looks, read as data: Claude Code's release channel (a bare version) and pi's
//! version API (JSON). Antigravity has no such signal (its CLI only checks while it updates), so
//! for it Prism only offers its own update command. Nothing updates unless the person presses the
//! button; the command runs as the person, with no elevation of its own.

use serde::{Deserialize, Serialize};
use std::process::Command;

/// Claude Code's release channel (what its native installer reads).
const CLAUDE_LATEST: &str = "https://downloads.claude.ai/claude-code-releases/latest";
/// pi's own version check (`{"version": ...}`).
const PI_LATEST: &str = "https://pi.dev/api/latest-version";

/// One harness: what is installed, what is newest, and how it updates itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Harness {
    /// `claude`, `pi` or `agy`.
    pub key: String,
    /// "Claude Code", "pi", "Antigravity".
    pub name: String,
    /// Empty when it is not installed.
    pub installed: String,
    /// Empty when the newest version is not known (offline, or no signal).
    pub latest: String,
    /// The newest is known and differs from the installed one.
    pub outdated: bool,
    /// Where the newest version came from; empty when the harness gives no signal.
    pub source: String,
    /// The harness's own update command.
    pub command: Vec<String>,
}

/// The program of each harness.
fn program(key: &str) -> String {
    match key {
        "claude" => crate::claude::cli::resolve("latest").unwrap_or_else(|_| "claude".into()),
        "pi" => crate::pi::binary(),
        _ => crate::agy::binary(),
    }
}

/// The first word of `<program> --version` that looks like a version.
fn installed(key: &str) -> String {
    let (bin, pre) = crate::pi::program_of(&program(key));
    let Ok(out) = crate::childenv::command(bin)
        .args(pre)
        .arg("--version")
        .output()
    else {
        return String::new();
    };
    if !out.status.success() {
        return String::new();
    }
    version_in(&String::from_utf8_lossy(&out.stdout))
}

/// The first word of `text` made of digits and dots (`2.1.341 (Claude Code)` -> `2.1.341`).
pub fn version_in(text: &str) -> String {
    text.split_whitespace()
        .map(|w| w.trim_start_matches('v'))
        .find(|w| w.contains('.') && w.chars().all(|c| c.is_ascii_digit() || c == '.'))
        .unwrap_or_default()
        .to_string()
}

/// Whether version `a` is older than `b` (numbers compared part by part).
pub fn older(a: &str, b: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> { v.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    let (a, b) = (parts(a), parts(b));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        if x != y {
            return x < y;
        }
    }
    false
}

/// The newest version where the harness looks itself; empty when unknown.
fn latest(key: &str) -> (String, String) {
    let fetch = |url: &str| {
        Command::new("curl")
            .args([
                "-fsS",
                "--max-time",
                "10",
                "-H",
                "accept: application/json",
                url,
            ])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default()
    };
    match key {
        "claude" => (version_in(&fetch(CLAUDE_LATEST)), "release channel".into()),
        "pi" => {
            let v = serde_json::from_str::<serde_json::Value>(&fetch(PI_LATEST))
                .ok()
                .and_then(|v| v["version"].as_str().map(String::from))
                .unwrap_or_default();
            (v, "pi version API".into())
        }
        _ => (String::new(), String::new()),
    }
}

/// The installed harnesses and whether each is out of date (asks the network; seconds).
pub fn check() -> Vec<Harness> {
    let rows = [
        ("claude", "Claude Code", vec!["claude", "update"]),
        ("pi", "pi", vec!["pi", "update"]),
        ("agy", "Antigravity", vec!["agy", "update"]),
    ];
    let handles: Vec<_> = rows
        .into_iter()
        .map(|(key, name, cmd)| {
            std::thread::spawn(move || {
                let installed = installed(key);
                let (latest, source) = if installed.is_empty() {
                    (String::new(), String::new())
                } else {
                    latest(key)
                };
                Harness {
                    key: key.into(),
                    name: name.into(),
                    outdated: !latest.is_empty() && older(&installed, &latest),
                    installed,
                    latest,
                    source,
                    command: cmd.into_iter().map(String::from).collect(),
                }
            })
        })
        .collect();
    handles.into_iter().filter_map(|h| h.join().ok()).collect()
}

/// Run `key`'s own update command (the person pressed Update). The output's last lines on
/// failure.
pub fn run(key: &str) -> Result<String, String> {
    if !matches!(key, "claude" | "pi" | "agy") {
        return Err(format!("{key} is not a harness"));
    }
    let (bin, pre) = crate::pi::program_of(&program(key));
    let out = crate::childenv::command(bin)
        .args(pre)
        .arg("update")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let tail: Vec<&str> = text.lines().rev().take(12).collect();
    let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
    if out.status.success() {
        Ok(tail)
    } else {
        Err(tail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_from_the_harness_words_and_compared_by_number() {
        assert_eq!(version_in("2.1.341 (Claude Code)"), "2.1.341");
        assert_eq!(version_in("agy v1.5.28\n"), "1.5.28");
        assert_eq!(version_in("no version"), "");
        assert!(older("1.6.0", "1.9.0"));
        assert!(older("2.1.99", "2.1.341"));
        assert!(!older("2.1.341", "2.1.341"));
        assert!(!older("1.10.0", "1.9.0"));
    }
}
