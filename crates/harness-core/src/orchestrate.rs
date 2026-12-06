//! Run-scope flows (`single`): one long agent session works through every open task of the
//! workflow, and the harness judges the result with its own checks. This module holds what that
//! flow adds to the flow runner: the brief file and the run's prompt. Every word a model reads is
//! in `prompts/orchestrate.md`, `orchestrate-task.md` and the agent file.

use crate::tasks::{self, Task, BLOCKED, DONE};
use crate::workflow::State;
use crate::workspace::Workspace;
use anyhow::Result;

/// The brief file, relative to the workspace: the request `harness plan` saved at plan time.
pub fn brief_path(_ws: &Workspace) -> String {
    ".harness/brief.md".into()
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
