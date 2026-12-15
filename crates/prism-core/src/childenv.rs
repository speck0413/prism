//! The environment a child process gets: the parent's own session variables are removed.
//!
//! When Prism itself runs inside another Claude Code session (a terminal tool, an agent, a
//! bridge), that session's variables ride along into every child. A Claude child then thinks it
//! is a sub-session: it makes an extra classifier call each turn, adds the account's email and a
//! commit-trailer reminder to the first message, and holds the parent's messaging socket.
//!
//! Every program Prism starts goes through [`scrub`] (agent CLIs, holders, routers, probes).
//! Removed, by name prefix:
//!   `CLAUDECODE`, `CLAUDE_CODE_*`, `CLAUDE_EFFORT`, `CLAUDE_PID`, `BRIDGE_*`.
//! Kept even though they match: the `CLAUDE_CODE_*` settings a person sets on purpose to sign in
//! or pick a provider (`CLAUDE_CODE_OAUTH_TOKEN`, `CLAUDE_CODE_USE_*`, `CLAUDE_CODE_SKIP_*_AUTH`).
//! Everything else is untouched (`ANTHROPIC_*`, `PATH`, `HOME`, proxies, each backend's config
//! dirs). Call [`scrub`] first and set Prism's own variables after it: those win.

use std::process::Command;

/// Prefixes (or whole names) of the parent session's variables.
const SESSION_PREFIXES: [&str; 5] = [
    "CLAUDECODE",
    "CLAUDE_CODE_",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
    "BRIDGE_",
];

/// Matching names a person may set deliberately; they stay.
fn deliberate(name: &str) -> bool {
    name == "CLAUDE_CODE_OAUTH_TOKEN"
        || name.starts_with("CLAUDE_CODE_USE_")
        || (name.starts_with("CLAUDE_CODE_SKIP_") && name.ends_with("_AUTH"))
}

/// Is `name` one of the parent session's variables?
pub fn is_session_var(name: &str) -> bool {
    SESSION_PREFIXES.iter().any(|p| name.starts_with(p)) && !deliberate(name)
}

/// Remove the parent's session variables from what `cmd` will inherit. Values are never read.
pub fn scrub(cmd: &mut Command) -> &mut Command {
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(is_session_var) {
            cmd.env_remove(name);
        }
    }
    cmd
}

/// A new command with the parent's session variables already removed.
pub fn command<S: AsRef<std::ffi::OsStr>>(program: S) -> Command {
    let mut cmd = Command::new(program);
    scrub(&mut cmd);
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for n in [
            "CLAUDECODE",
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_CODE_MESSAGING_SOCKET",
            "CLAUDE_CODE_BRIDGE_X",
            "BRIDGE_TOKEN",
            "CLAUDE_EFFORT",
            "CLAUDE_PID",
        ] {
            assert!(is_session_var(n), "{n}");
        }
        for n in [
            "PATH",
            "HOME",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_BASE_URL",
            "CLAUDE_CONFIG_DIR",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_USE_BEDROCK",
            "HTTPS_PROXY",
        ] {
            assert!(!is_session_var(n), "{n}");
        }
    }
}
