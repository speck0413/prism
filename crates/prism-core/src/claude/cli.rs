//! Which `claude` executable to run: `latest` (the one on PATH or `$PRISM_CLAUDE_BIN`), a
//! version kept in Claude Code's versions directory, or an explicit path.

use anyhow::{bail, Result};
use std::path::PathBuf;

/// Overrides the versions directory (tests; the default is Claude Code's own).
pub const VERSIONS_ENV: &str = "PRISM_CLAUDE_VERSIONS";

/// `~/.local/share/claude/versions` (or under `$XDG_DATA_HOME`).
pub fn versions_dir() -> PathBuf {
    if let Some(d) = std::env::var_os(VERSIONS_ENV) {
        return PathBuf::from(d);
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::rpc::home_dir().map(|h| h.join(".local").join("share")))
        .unwrap_or_else(|| PathBuf::from("."));
    data.join("claude").join("versions")
}

/// The file names an executable can have: with `.exe` and `.cmd` as well on Windows.
fn exe_names(name: &str) -> Vec<String> {
    if cfg!(windows) {
        vec![
            format!("{name}.exe"),
            format!("{name}.cmd"),
            name.to_string(),
        ]
    } else {
        vec![name.to_string()]
    }
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| {
        std::env::split_paths(&p).any(|d| exe_names(name).iter().any(|n| d.join(n).is_file()))
    })
}

/// `~/.local/bin/claude` (`claude.exe` on Windows), where Claude Code installs itself.
fn bin_under(home: PathBuf) -> PathBuf {
    let name = if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    };
    home.join(".local").join("bin").join(name)
}

fn local_bin() -> Option<PathBuf> {
    crate::rpc::home_dir().map(bin_under)
}

/// Where `claude` is found when it is not on PATH (a non-interactive SSH login has no
/// `~/.local/bin`): `~/.local/bin/claude`, then the newest file in the versions directory.
fn fallback() -> Option<PathBuf> {
    local_bin()
        .filter(|p| p.is_file())
        .or_else(|| installed().pop().map(|v| versions_dir().join(v)))
}

/// `latest`: `$PRISM_CLAUDE_BIN`, else `claude` on PATH, else the fallback; an error naming what
/// was searched when none exists.
fn latest() -> Result<String> {
    if std::env::var_os(super::BIN_ENV).is_some() || on_path("claude") {
        return Ok(super::binary());
    }
    if let Some(p) = fallback() {
        return Ok(p.display().to_string());
    }
    let bin = local_bin().unwrap_or_else(|| bin_under("~".into()));
    bail!(crate::templates::message(
        None,
        "cli_claude_missing",
        &[
            ("bin", &bin.to_string_lossy()),
            ("versions", &versions_dir().to_string_lossy()),
            ("url", crate::checkup::INSTALL_URL),
        ]
    ))
}

/// For `doctor`: which fallback `binary` came from, when it is one.
pub fn fallback_note(binary: &str) -> Option<String> {
    if std::env::var_os(super::BIN_ENV).is_some() || binary == "claude" {
        return None;
    }
    let p = std::path::Path::new(binary);
    if local_bin().is_some_and(|l| l == p) {
        Some(crate::templates::message(
            None,
            "cli_claude_local",
            &[("bin", &bin_under("~".into()).to_string_lossy())],
        ))
    } else if p.starts_with(versions_dir()) {
        Some("claude is not on PATH; using the newest installed version".into())
    } else {
        None
    }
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

/// The executable for a `cli` setting: `latest` (or empty) is `$PRISM_CLAUDE_BIN` or `claude`;
/// a version names a file in the versions directory (an error listing what is installed when it
/// is missing); anything else is taken as a path or command.
pub fn resolve(setting: &str) -> Result<String> {
    let setting = setting.trim();
    if setting.is_empty() || setting == "latest" {
        return latest();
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

/// An explicit command or environment override resolves even when its file is gone.
pub fn available(setting: &str) -> bool {
    resolve(setting).is_ok_and(|cmd| std::path::Path::new(&cmd).is_file() || on_path(&cmd))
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
