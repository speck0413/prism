//! Run-scope flows (`single`, `lead`, `orchestrated`): one long agent session works through every
//! open task of the workflow, and the harness judges the result with its own checks. This module
//! holds what those flows add to the flow runner: the brief file, the run's prompt, the team of
//! subagents a role may spawn, the hook rules that keep a lean role's shell and a blind role's
//! reads inside their limits, and the thread entries that show each dispatch on the board.
//! Every word a model reads is in `prompts/orchestrate.md`, `orchestrate-task.md`, `messages.md`
//! and the agent files.

use crate::agents::Agent;
use crate::config::Config;
use crate::stream::Event;
use crate::tasks::{self, Task, BLOCKED, DONE};
use crate::thread::{self, Kind};
use crate::workflow::State;
use crate::workspace::Workspace;
use anyhow::Result;
use serde_json::Value;
use std::collections::HashMap;

/// The shell commands the lean role's own thread may run, comma separated (the hook reads it).
pub const MAIN_BASH_ENV: &str = "HARNESS_MAIN_BASH";
/// The subagent types that may read only [`BLIND_READ_ENV`] paths, comma separated.
pub const BLIND_ROLES_ENV: &str = "HARNESS_BLIND_ROLES";
/// Space separated globs a blind subagent may read.
pub const BLIND_READ_ENV: &str = "HARNESS_BLIND_READ";

/// Where `harness plan` keeps the request of a run-scope flow, for when no brief file exists.
pub fn request_file(ws: &Workspace) -> std::path::PathBuf {
    ws.dir().join("runs").join("request.md")
}

/// Keep the request, verbatim, after any earlier ones.
pub fn save_request(ws: &Workspace, request: &str) -> Result<()> {
    let path = request_file(ws);
    std::fs::create_dir_all(path.parent().unwrap_or(&ws.root))?;
    let mut text = crate::text::read(&path).unwrap_or_default();
    if !text.is_empty() {
        text.push_str("\n\n---\n\n");
    }
    text.push_str(request.trim());
    text.push('\n');
    std::fs::write(&path, text)?;
    Ok(())
}

/// The brief file, relative to the workspace: `.harness/brief.md` when it exists, else the
/// request file.
pub fn brief_path(ws: &Workspace) -> String {
    if ws.dir().join("brief.md").is_file() {
        ".harness/brief.md".into()
    } else {
        ".harness/runs/request.md".into()
    }
}

fn brief_text(ws: &Workspace) -> String {
    crate::text::read(ws.root.join(brief_path(ws)))
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// The tasks of workflow `name` that are neither done nor blocked.
pub fn open_tasks(ws: &Workspace, name: &str) -> Result<Vec<Task>> {
    Ok(tasks::list(ws)?
        .into_iter()
        .filter(|t| t.workflow == name && t.state != DONE && t.state != BLOCKED)
        .collect())
}

/// The task that carries the run (its thread, its dispatch records, its ui flag): the first UI
/// task, else the first.
pub fn carrier(tasks: &[Task]) -> &Task {
    tasks.iter().find(|t| t.ui).unwrap_or(&tasks[0])
}

/// The subagents `role` may spawn: its `team:`, in that order, from the workspace's agents.
pub fn team(agents: &[Agent], role: &Agent) -> Vec<Agent> {
    role.team
        .iter()
        .filter_map(|n| agents.iter().find(|a| &a.name == n).cloned())
        .collect()
}

/// What the whole session may run: the core commands of each team member.
pub fn team_allow(ws: &Workspace, config: &Config, team: &[Agent]) -> Vec<String> {
    team.iter()
        .flat_map(|a| crate::profile::role_rules(ws, config, Some(a)))
        .collect()
}

/// The commands a lean role's own shell may run: the harness's read-only commands and the
/// `harness ...` entries of its `allow:` line.
pub fn main_bash(role: &Agent) -> Vec<String> {
    if !role.lean {
        return Vec::new();
    }
    let mut out: Vec<String> = crate::profile::COMMON
        .iter()
        .filter_map(|c| c.strip_prefix("Bash(")?.strip_suffix(":*)"))
        .map(String::from)
        .collect();
    out.extend(
        role.allow
            .iter()
            .flatten()
            .filter(|a| a.starts_with("harness "))
            .cloned(),
    );
    out
}

/// What a blind subagent may read: `.harness/`, the test files, and the files that say how to run
/// the project.
pub fn blind_globs(config: &Config) -> Vec<String> {
    let mut g = vec![".harness/**".to_string()];
    g.extend(
        config
            .checks
            .get("test_glob")
            .map(|t| t.split_whitespace().map(String::from).collect::<Vec<_>>())
            .unwrap_or_default(),
    );
    g.extend(
        [
            "package.json",
            "*.config.*",
            "README*",
            "requirements.txt",
            "pyproject.toml",
        ]
        .map(String::from),
    );
    g
}

/// The run's prompt (`prompts/orchestrate.md`): the brief, the tasks, the UI card, the checks and
/// the last round's feedback. Later rounds resume the session, so they leave out what it holds.
pub fn prompt(ws: &Workspace, tasks: &[Task], st: &State, feedback: &str, attempt: u32) -> String {
    let ui = tasks.iter().any(|t| t.ui);
    let first = attempt == 1;
    let list: Vec<String> = tasks
        .iter()
        .map(|t| {
            crate::templates::text(
                Some(ws),
                "orchestrate-task",
                &[
                    ("id", &format!("{:04}", t.id)),
                    ("title", &t.title),
                    ("body", &t.body),
                    ("ui", if t.ui { "yes" } else { "" }),
                ],
            )
        })
        .collect();
    let brief = if first { brief_text(ws) } else { String::new() };
    let ui_card = (ui && first).then(|| crate::context::ui_card(ws));
    crate::templates::text(
        Some(ws),
        "orchestrate",
        &[
            ("brief_path", &brief_path(ws)),
            ("brief", &brief),
            (
                "tasks",
                &if first {
                    list.join("\n")
                } else {
                    String::new()
                },
            ),
            ("ui_card", ui_card.as_deref().unwrap_or_default().trim_end()),
            ("check", st.check.as_deref().unwrap_or_default()),
            (
                "ui_check",
                st.ui_check.as_deref().filter(|_| ui).unwrap_or_default(),
            ),
            ("round", &attempt.to_string()),
            ("rounds", &st.max_attempts.to_string()),
            ("feedback", feedback),
        ],
    )
}

/// Whether a lean role's own shell command may run: it starts with an allowed command and has no
/// shell plumbing (separators, redirects, substitution) outside quotes.
pub fn main_bash_ok(command: &str, allowed: &[&str]) -> bool {
    let c = command.trim();
    if !allowed
        .iter()
        .any(|p| c == *p || c.strip_prefix(*p).is_some_and(|r| r.starts_with(' ')))
    {
        return false;
    }
    let (mut single, mut double) = (false, false);
    for ch in c.chars() {
        match ch {
            '\n' => return false,
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '$' | '`' if !single => return false,
            ';' | '&' | '|' | '>' | '<' if !single && !double => return false,
            _ => {}
        }
    }
    true
}

/// The reason a tool call of a lean role or a blind subagent may not run, from the hook input
/// (Claude Code adds `agent_id` and `agent_type` to a subagent's calls, not to the main thread's).
pub fn hook_denial(input: &Value) -> Option<String> {
    let tool = input["tool_name"].as_str().unwrap_or_default();
    let ws = std::env::current_dir()
        .ok()
        .and_then(|d| Workspace::find(&d).ok());
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    if input.get("agent_id").is_none() {
        let allowed = env(MAIN_BASH_ENV)?;
        let list: Vec<&str> = allowed.split(',').collect();
        let command = input["tool_input"]["command"].as_str().unwrap_or_default();
        if tool == "Bash" && !main_bash_ok(command, &list) {
            return Some(crate::templates::message(
                ws.as_ref(),
                "lean_bash_denied",
                &[("allowed", &list.join(", "))],
            ));
        }
        return None;
    }
    let roles = env(BLIND_ROLES_ENV)?;
    let agent = input["agent_type"].as_str().unwrap_or_default();
    if !roles.split(',').any(|r| r == agent) || !["Read", "Glob", "Grep"].contains(&tool) {
        return None;
    }
    let globs = env(BLIND_READ_ENV).unwrap_or_default();
    let given = input["tool_input"]["file_path"]
        .as_str()
        .or_else(|| input["tool_input"]["path"].as_str())
        .unwrap_or_default();
    let rel = match &ws {
        Some(w) => std::path::Path::new(given)
            .strip_prefix(&w.root)
            .map_or(given.to_string(), |p| p.to_string_lossy().into_owned()),
        None => given.to_string(),
    };
    let rel = rel.trim_start_matches("./").replace('\\', "/");
    let ok = tool == "Read"
        && !rel.is_empty()
        && globs
            .split_whitespace()
            .any(|g| crate::trust::glob_match(g, &rel));
    (!ok).then(|| {
        crate::templates::message(
            ws.as_ref(),
            "blind_read_denied",
            &[("path", if rel.is_empty() { tool } else { &rel })],
        )
    })
}

/// Turns the run's stream events into thread entries: a subagent dispatch is shown on the task it
/// names (a leading task id in its description) or on the carrier, and its return with the size
/// of the summary.
pub struct Tracker {
    ws: Workspace,
    from: String,
    ids: Vec<u32>,
    open: HashMap<String, (String, u32)>,
}

impl Tracker {
    pub fn new(ws: &Workspace, from: &str, ids: Vec<u32>) -> Self {
        Self {
            ws: ws.clone(),
            from: from.into(),
            ids,
            open: HashMap::new(),
        }
    }

    pub fn event(&mut self, e: &Event) {
        match e {
            Event::ToolUse { id, name, input } if name == "Agent" || name == "Task" => {
                let agent = input["subagent_type"].as_str().unwrap_or_default();
                let desc = input["description"].as_str().unwrap_or_default();
                let digits: String = desc.chars().take_while(|c| c.is_ascii_digit()).collect();
                let task = digits
                    .parse::<u32>()
                    .ok()
                    .filter(|n| self.ids.contains(n))
                    .or_else(|| self.ids.first().copied());
                let Some(task) = task else { return };
                self.open.insert(id.clone(), (agent.to_string(), task));
                thread::record(
                    &self.ws,
                    task,
                    Kind::Handoff,
                    &self.from,
                    &crate::templates::message(
                        Some(&self.ws),
                        "subagent_dispatched",
                        &[("agent", agent), ("description", desc)],
                    ),
                    serde_json::json!({ "subagent": agent, "dispatched": true, "tool_use_id": id }),
                );
            }
            Event::ToolResult { id, chars, .. } => {
                if let Some((agent, task)) = self.open.remove(id) {
                    thread::record(
                        &self.ws,
                        task,
                        Kind::Handoff,
                        &self.from,
                        &crate::templates::message(
                            Some(&self.ws),
                            "subagent_returned",
                            &[("agent", &agent), ("chars", &chars.to_string())],
                        ),
                        serde_json::json!({ "subagent": agent, "returned": true, "summary_chars": chars }),
                    );
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lean_shell_runs_only_its_commands_without_plumbing() {
        let ok = ["harness task done", "harness task list"];
        assert!(main_bash_ok("harness task done 3", &ok));
        assert!(main_bash_ok("harness task list", &ok));
        assert!(main_bash_ok("harness task done 3 --note 'a; b | c'", &ok));
        assert!(!main_bash_ok("ls", &ok));
        assert!(!main_bash_ok("harness task donex 3", &ok));
        assert!(!main_bash_ok("harness task done 3; rm -rf x", &ok));
        assert!(!main_bash_ok("harness task done 3 && ls", &ok));
        assert!(!main_bash_ok("harness task done $(ls)", &ok));
        assert!(!main_bash_ok("harness task done \"$(ls)\"", &ok));
        assert!(!main_bash_ok("harness task done 3 > f", &ok));
        assert!(!main_bash_ok("harness task done 3\nls", &ok));
    }
}
