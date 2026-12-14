//! What a role may run without asking: its core commands, kept in the agent's own file.
//!
//! `allow:` in an agent's frontmatter lists them, comma separated: prism subcommands such as
//! `prism task add`, and `project` for the project's own build and test commands (found from
//! `[checks]`, `package.json` and `Cargo.toml`, never a fixed list). Every call also gets the
//! prism's read-only commands. The user's `allow` list is added to all of it, and the user's
//! `deny` list always wins.

use crate::agents::Agent;
use crate::config::Config;
use crate::workspace::Workspace;

/// What every call may run: looking things up, never changing anything.
pub const COMMON: [&str; 8] = [
    "Bash(prism ctx load:*)",
    "Bash(prism ctx list:*)",
    "Bash(prism * --help)",
    // Attached documents (the chat's library): reading only.
    "Bash(prism docs search:*)",
    "Bash(prism docs read:*)",
    "Bash(prism docs list:*)",
    "Bash(prism docs raw:*)",
    "Bash(prism docs query:*)",
];

/// The same, for a bare `prism --help`.
const COMMON_BARE: &str = "Bash(prism --help)";

/// Whether an allow rule only reads: any non-shell rule, and of the shell only prism's own
/// reading commands ([`COMMON`]). A read-only chat keeps just these.
pub fn reads_only(rule: &str) -> bool {
    !rule.starts_with("Bash(") || rule == COMMON_BARE || COMMON.contains(&rule)
}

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
            // The role runs what the project needs. The deny list and the workspace guard in
            // the pre-tool hook are what keep it safe.
            out.push("Bash(*)".to_string());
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
    let (_, text) = crate::init::AGENTS
        .iter()
        .chain(&crate::init::OWNER_AGENTS)
        .find(|(n, _)| *n == name)?;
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
        // `prism ...` checks are covered by the prism's own rules.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> (tempfile::TempDir, Workspace, Config) {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::at(d.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        (d, ws, Config::default())
    }

    /// The run role as a workspace has it: its file has no `allow:` line of its own, so the
    /// shipped profile of the same name applies.
    fn run_agent() -> Agent {
        Agent {
            name: "run".into(),
            description: String::new(),
            model: None,
            tools: None,
            subagent: false,
            backend: None,
            compaction: None,
            allow: None,
            max_turns: None,
            prompt: String::new(),
        }
    }

    /// The command lines tab-bug-j4 refused ("requires approval") in its setup card, and the
    /// forms agents use to run a project's tests.
    const TEST_COMMANDS: [&str; 12] = [
        "python3 -m pytest --version",
        "command -v pytest",
        "sh /w/repo/prism-check.sh",
        "PRISM_TESTS=\"$TMPDIR/prism-tests.json\" sh prism-check.sh; echo \"EXIT=$?\"",
        "cd x && pytest",
        "python -m pytest -q test",
        ".venv/bin/pytest",
        "PYTHONPATH=. pytest",
        "npm test",
        "cargo test",
        "sh prism-check.sh -q 2>&1 | tail -2",
        "which python3 pytest; python3 -c 'import tabulate'",
    ];

    #[test]
    fn the_run_role_may_run_any_command_so_every_test_command_form_is_allowed() {
        let (_d, ws, cfg) = ws();
        let allow = effective_allow(&ws, &cfg, Some(&run_agent()), &[]);
        assert!(allow.contains(&"Bash(*)".to_string()), "{allow:?}");
        // Bash(*) matches every one of them; none is a deny rule's prefix.
        for c in TEST_COMMANDS {
            for d in &cfg.permissions.deny {
                let Some(prefix) = d.strip_prefix("Bash(").and_then(|r| r.strip_suffix(":*)"))
                else {
                    continue;
                };
                assert!(
                    !c.split([';', '&', '|'])
                        .any(|p| p.trim().starts_with(prefix)),
                    "{c} would be denied by {d}"
                );
            }
        }
    }

    #[test]
    fn the_deny_list_still_beats_open_for_every_form_of_pip_install() {
        let (_d, _ws, cfg) = ws();
        for rule in [
            "Bash(pip install:*)",
            "Bash(pip3 install:*)",
            "Bash(python3 -m pip install:*)",
            "Bash(python -m pip install:*)",
            "Bash(sudo:*)",
            "Bash(git push:*)",
        ] {
            assert!(cfg.permissions.deny.contains(&rule.to_string()), "{rule}");
        }
    }
}
