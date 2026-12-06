//! What a role may run without asking: its core commands, kept in the agent's own file.
//!
//! `allow:` in an agent's frontmatter lists them, comma separated: harness subcommands such as
//! `harness task add`, and `project` for the project's own build and test commands (found from
//! `[checks]`, `package.json` and `Cargo.toml`, never a fixed list). Every call also gets the
//! harness's read-only commands. The user's `allow` list is added to all of it, and the user's
//! `deny` list always wins.

use crate::agents::Agent;
use crate::config::Config;
use crate::workspace::Workspace;

/// What every call may run: looking things up, never changing anything.
pub const COMMON: [&str; 5] = [
    "Bash(harness ctx load:*)",
    "Bash(harness ctx list:*)",
    "Bash(harness task list:*)",
    "Bash(harness task show:*)",
    "Bash(harness * --help)",
];

/// The same, for a bare `harness --help`.
const COMMON_BARE: &str = "Bash(harness --help)";

/// The rules a role's frontmatter grants. A file without `allow:` gets the shipped profile of
/// the role of the same name (workspaces made before profiles existed keep working); an `allow:`
/// line, even an empty one, is used as written.
pub fn role_rules(ws: &Workspace, config: &Config, agent: Option<&Agent>) -> Vec<String> {
    let Some(agent) = agent else {
        return Vec::new();
    };
    let items = agent.allow.clone().or_else(|| shipped(&agent.name));
    let mut out = Vec::new();
    for item in items.unwrap_or_default() {
        if item == "project" {
            out.extend(project_commands(ws, config));
        } else if item == "open" {
            // The open default: the role runs what the project needs. The deny list and the
            // workspace guard in the pre-tool hook are what keep it safe.
            if config.permissions.is_open() {
                out.push("Bash(*)".to_string());
            }
        } else {
            out.push(format!("Bash({item}:*)"));
        }
    }
    out
}

/// The allow rules of a call: the user's list, the common read-only commands, the role's core,
/// then `extra`; without duplicates, and without anything the user denies.
pub fn effective_allow(
    ws: &Workspace,
    config: &Config,
    agent: Option<&Agent>,
    extra: &[String],
) -> Vec<String> {
    let mut all = config.allow.clone();
    all.extend(COMMON.map(String::from));
    all.push(COMMON_BARE.to_string());
    all.extend(role_rules(ws, config, agent));
    all.extend(extra.iter().cloned());
    let mut seen = std::collections::HashSet::new();
    let deny = &config.permissions.deny;
    all.retain(|a| !deny.contains(a) && seen.insert(a.clone()));
    all
}

fn shipped(name: &str) -> Option<Vec<String>> {
    let (_, text) = crate::init::AGENTS.iter().find(|(n, _)| *n == name)?;
    let (fields, _) = crate::frontmatter::parse(text);
    fields.get("allow").map(|a| {
        a.split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    })
}

/// The project's own build, test and run commands as allow rules: the `[checks]` commands, the
/// scripts of `package.json`, and the runtime its files name (node, python, go, make, cargo).
pub fn project_commands(ws: &Workspace, config: &Config) -> Vec<String> {
    let mut out = Vec::new();
    for (key, cmd) in &config.checks {
        if !["test", "e2e", "e2e_list", "ui"].contains(&key.as_str()) {
            continue;
        }
        // `harness ...` checks are covered by the harness's own rules.
        let cmd = cmd.trim();
        if !cmd.is_empty() && !cmd.contains(['&', ';', '|', '>', '<', '$', '`']) {
            out.push(format!("Bash({cmd}:*)"));
        }
    }
    if let Ok(text) = crate::text::read(ws.root.join("package.json")) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(scripts) = v.get("scripts").and_then(|s| s.as_object()) {
                for name in scripts.keys().filter(|n| n.chars().all(is_word)) {
                    out.push(if name == "test" {
                        "Bash(npm test:*)".to_string()
                    } else {
                        format!("Bash(npm run {name}:*)")
                    });
                }
            }
        }
    }
    // The runtime the project's own files say it uses: running the app, its tests and scripts.
    let has = |f: &str| ws.root.join(f).is_file();
    if has("package.json") {
        out.push("Bash(node:*)".to_string());
    }
    if has("pyproject.toml") || has("requirements.txt") || has("setup.py") {
        out.extend(["python3", "python", "pytest"].map(|c| format!("Bash({c}:*)")));
    }
    if has("go.mod") {
        out.push("Bash(go:*)".to_string());
    }
    if has("Makefile") {
        out.push("Bash(make:*)".to_string());
    }
    if ws.root.join("Cargo.toml").is_file() {
        out.extend(
            ["build", "test", "check", "clippy", "fmt"].map(|c| format!("Bash(cargo {c}:*)")),
        );
    }
    out
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ':'
}
