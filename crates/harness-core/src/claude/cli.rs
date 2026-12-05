//! Which `claude` executable to run: `latest` (the one on PATH or `$HARNESS_CLAUDE_BIN`), a
//! version kept in Claude Code's versions directory, or an explicit path.

use anyhow::{bail, Result};
use std::path::PathBuf;

/// Overrides the versions directory (tests; the default is Claude Code's own).
pub const VERSIONS_ENV: &str = "HARNESS_CLAUDE_VERSIONS";

/// `~/.local/share/claude/versions` (or under `$XDG_DATA_HOME`).
pub fn versions_dir() -> PathBuf {
    if let Some(d) = std::env::var_os(VERSIONS_ENV) {
        return PathBuf::from(d);
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."));
    data.join("claude").join("versions")
}

/// Installed versions, oldest first.
pub fn installed() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(versions_dir())
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_version(n))
        .collect();
    v.sort_by_key(|n| key(n));
    v
}

fn key(version: &str) -> Vec<u64> {
    version.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// Looks like `2.1.333`: digits and dots, starting with a digit.
pub fn is_version(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_digit()) && s.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// The executable for a `cli` setting: `latest` (or empty) is `$HARNESS_CLAUDE_BIN` or `claude`;
/// a version names a file in the versions directory (an error listing what is installed when it
/// is missing); anything else is taken as a path or command.
pub fn resolve(setting: &str) -> Result<String> {
    let setting = setting.trim();
    if setting.is_empty() || setting == "latest" {
        return Ok(super::binary());
    }
    if !is_version(setting) {
        return Ok(setting.to_string());
    }
    let path = versions_dir().join(setting);
    if path.is_file() {
        return Ok(path.display().to_string());
    }
    let have = installed();
    bail!(
        "claude CLI version {setting} is not installed in {}; installed: {}",
        versions_dir().display(),
        if have.is_empty() {
            "none".to_string()
        } else {
            have.join(", ")
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_recognised_and_sorted_numerically() {
        assert!(is_version("2.1.333") && !is_version("latest") && !is_version("/x/2.1"));
        let mut v = ["2.1.99", "2.1.333", "2.0.1"].map(String::from).to_vec();
        v.sort_by_key(|n| key(n));
        assert_eq!(v, ["2.0.1", "2.1.99", "2.1.333"]);
    }
}
