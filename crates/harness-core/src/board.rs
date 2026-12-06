//! The kanban board as data: one column per workflow state (plus todo, blocked, done) and one
//! card per task, with the status and colour a front end paints. Front ends only render this.

use crate::tasks::{self, Task, BLOCKED, DONE, TODO};
use crate::thread::{self, Kind as Tk};
use crate::workflow::{self, Kind as StateKind};
use crate::workspace::Workspace;
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Done,
    InProgress,
    Failed,
    Queued,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Color {
    Green,
    Yellow,
    Red,
    Grey,
}

impl Status {
    /// done = green, in progress = yellow, failed = red, queued = grey.
    pub fn color(self) -> Color {
        match self {
            Self::Done => Color::Green,
            Self::InProgress => Color::Yellow,
            Self::Failed => Color::Red,
            Self::Queued => Color::Grey,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Column {
    pub id: String,
    /// `todo`, `agent`, `command`, `human`, an extension's kind, `blocked` or `done`.
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub id: u32,
    pub title: String,
    pub workflow: String,
    pub state: String,
    pub status: Status,
    pub color: Color,
    pub agent: Option<String>,
    pub model: Option<String>,
    /// The current state's attempt number (0 before the first attempt).
    pub attempt: u32,
    pub cost_usd: f64,
    /// The note of the task's latest `signal` thread entry.
    pub last_signal: Option<String>,
    pub waiting_for_human: bool,
    /// The family auto mode last escalated the task to (a failed attempt moved it up).
    pub escalated_to: Option<String>,
    /// The review the floor audit raised the task to (`light` or `full`).
    pub review_raised_to: Option<String>,
    /// What the task lists (`tools:`, `skills:`, `mcp:`); empty when it lists none. For the
    /// Details view; the dispatch record has what a call actually ran with.
    pub tools: Vec<String>,
    pub skills: Vec<String>,
    pub mcp: Vec<String>,
    pub updated: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Board {
    pub columns: Vec<Column>,
    pub cards: Vec<Card>,
}

/// The board as it is now.
pub fn snapshot(ws: &Workspace) -> Result<Board> {
    let tasks = tasks::list(ws)?;
    let records = crate::stats::load(ws, None).unwrap_or_default();
    let agents = crate::agents::list(ws).unwrap_or_default();
    let mut columns = vec![Column {
        id: TODO.into(),
        kind: TODO.into(),
    }];
    let mut workflows: Vec<(String, Option<workflow::Workflow>)> = Vec::new();
    let mut names: Vec<String> = tasks.iter().map(|t| t.workflow.clone()).collect();
    if names.is_empty() {
        names.push("standard".into());
    }
    for name in names {
        if workflows.iter().any(|(n, _)| *n == name) {
            continue;
        }
        let wf = workflow::load_lenient(ws, &name).ok();
        for s in wf
            .iter()
            .flat_map(|w| &w.states)
            .filter(|s| s.scope != workflow::Scope::Milestone)
        {
            if !columns.iter().any(|c| c.id == s.id) {
                columns.push(Column {
                    id: s.id.clone(),
                    kind: match &s.kind {
                        StateKind::Agent => "agent".into(),
                        StateKind::Command => "command".into(),
                        StateKind::Human => "human".into(),
                        StateKind::Ext(k) => k.clone(),
                    },
                });
            }
        }
        workflows.push((name, wf));
    }
    // A task in a state its workflow does not know still gets a column.
    for t in &tasks {
        if ![TODO, BLOCKED, DONE].contains(&t.state.as_str())
            && !columns.iter().any(|c| c.id == t.state)
        {
            columns.push(Column {
                id: t.state.clone(),
                kind: "unknown".into(),
            });
        }
    }
    for id in [BLOCKED, DONE] {
        columns.push(Column {
            id: id.into(),
            kind: id.into(),
        });
    }
    let cards = tasks
        .iter()
        .map(|t| {
            let wf = workflows
                .iter()
                .find(|(n, _)| *n == t.workflow)
                .and_then(|(_, w)| w.as_ref());
            let state = wf.and_then(|w| w.index(&t.state).map(|i| &w.states[i]));
            let human = state.is_some_and(|s| s.kind == StateKind::Human);
            let agent = state
                .filter(|s| s.kind == StateKind::Agent)
                .and_then(|s| s.agent.clone());
            let mine: Vec<&crate::engine::DispatchRecord> = records
                .iter()
                .filter(|r| r.task.as_deref().and_then(|x| x.parse().ok()) == Some(t.id))
                .collect();
            let model = mine
                .iter()
                .rev()
                .find(|r| r.state.as_deref() == Some(t.state.as_str()))
                .map(|r| r.model.clone())
                .or_else(|| {
                    agents
                        .iter()
                        .find(|a| Some(&a.name) == agent.as_ref())
                        .and_then(|a| a.model.clone())
                });
            let entries = thread::read(ws, t.id);
            let status = status_of(t, human, &entries);
            Card {
                id: t.id,
                title: t.title.clone(),
                workflow: t.workflow.clone(),
                state: t.state.clone(),
                status,
                color: status.color(),
                agent,
                model,
                attempt: entries
                    .iter()
                    .rev()
                    .find(|e| e.kind == Tk::AttemptStarted && e.ref_str("state") == Some(&t.state))
                    .and_then(|e| e.refs.get("attempt")?.as_u64())
                    .unwrap_or(0) as u32,
                cost_usd: mine.iter().map(|r| r.cost_usd).sum(),
                last_signal: entries
                    .iter()
                    .rev()
                    .find(|e| e.kind == Tk::Signal)
                    .map(|e| e.text.clone()),
                waiting_for_human: human,
                escalated_to: entries
                    .iter()
                    .rev()
                    .find(|e| e.kind == Tk::Handoff && e.refs.contains_key("escalated"))
                    .and_then(|e| e.ref_str("to").map(String::from)),
                review_raised_to: entries
                    .iter()
                    .rev()
                    .find(|e| e.kind == Tk::Handoff && e.refs.contains_key("review_raised"))
                    .and_then(|e| e.ref_str("to").map(String::from)),
                tools: t.tools.clone(),
                skills: t.skills.clone(),
                mcp: t.mcp.clone(),
                updated: t.updated.clone(),
            }
        })
        .collect();
    Ok(Board { columns, cards })
}

impl Board {
    /// The column indices in the order the sidebar lists them (HS-11): needs you first, then
    /// blocked, then running, then queued, then done. Board order keeps ties apart.
    pub fn sidebar_order(&self) -> Vec<usize> {
        let rank = |c: &Column| match (c.kind.as_str(), c.id.as_str()) {
            ("human", _) => 0,
            (_, BLOCKED) => 1,
            (_, TODO) => 3,
            (_, DONE) => 4,
            _ => 2,
        };
        let mut v: Vec<usize> = (0..self.columns.len()).collect();
        v.sort_by_key(|&i| rank(&self.columns[i]));
        v
    }
}

/// A task's stage in plain words; the state id when there is no plain word for it. Both front ends
/// and the dashboard use this one mapping.
pub fn stage_word(state: &str) -> String {
    match state {
        "red" => "Writing tests",
        "green" => "Making it pass",
        "review" | "redteam" => "Reviewing",
        other => other,
    }
    .to_string()
}

fn status_of(t: &Task, human: bool, entries: &[thread::Entry]) -> Status {
    match t.state.as_str() {
        DONE => return Status::Done,
        BLOCKED => return Status::Failed,
        TODO => return Status::Queued,
        _ => {}
    }
    if human {
        // Waiting for approval counts as in progress.
        return Status::InProgress;
    }
    let last = entries.iter().rev().find(|e| {
        matches!(
            e.kind,
            Tk::AttemptStarted | Tk::Signal | Tk::Check | Tk::Transition | Tk::Error | Tk::Guard
        )
    });
    let Some(e) = last else {
        return Status::Queued;
    };
    match e.kind {
        Tk::AttemptStarted => Status::InProgress,
        Tk::Signal => match e.ref_str("signal") {
            Some("done") => Status::InProgress,
            _ => Status::Failed,
        },
        Tk::Check => match e.refs.get("passed").and_then(|p| p.as_bool()) {
            Some(true) => Status::InProgress,
            _ => Status::Failed,
        },
        Tk::Error if e.refs.contains_key("rate_limited") => Status::Queued,
        Tk::Error | Tk::Guard => Status::Failed,
        _ => Status::Queued,
    }
}

/// The board as text: one block per column.
pub fn render_text(b: &Board) -> String {
    let mut out = String::new();
    for c in &b.columns {
        out.push_str(&format!("== {} ==\n", c.id));
        for card in b.cards.iter().filter(|k| k.state == c.id) {
            let color = serde_json::to_value(card.color)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default();
            out.push_str(&format!("{:04} [{color}] {}", card.id, card.title));
            if let Some(a) = &card.agent {
                out.push_str(&format!(" | {a}"));
                if let Some(m) = &card.model {
                    out.push_str(&format!("/{m}"));
                }
            }
            if card.attempt > 0 {
                out.push_str(&format!(" | attempt {}", card.attempt));
            }
            if card.cost_usd > 0.0 {
                out.push_str(&format!(" | ${:.4}", card.cost_usd));
            }
            if card.waiting_for_human {
                out.push_str(" | waiting for you");
            }
            if let Some(s) = card.last_signal.as_ref().filter(|s| !s.is_empty()) {
                out.push_str(&format!(" | {s}"));
            }
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thread::{append, Kind};

    fn ws() -> (tempfile::TempDir, Workspace) {
        let d = tempfile::tempdir().unwrap();
        crate::init::init(d.path()).unwrap();
        let ws = Workspace::at(d.path());
        (d, ws)
    }

    fn card(ws: &Workspace, id: u32) -> Card {
        snapshot(ws)
            .unwrap()
            .cards
            .into_iter()
            .find(|c| c.id == id)
            .unwrap()
    }

    #[test]
    fn the_sidebar_lists_needs_you_first_then_blocked_running_queued_done() {
        let col = |id: &str, kind: &str| Column {
            id: id.into(),
            kind: kind.into(),
        };
        let b = Board {
            columns: vec![
                col("todo", "todo"),
                col("red", "agent"),
                col("approve", "human"),
                col("blocked", "blocked"),
                col("done", "done"),
            ],
            cards: vec![],
        };
        let ids: Vec<&str> = b
            .sidebar_order()
            .into_iter()
            .map(|i| b.columns[i].id.as_str())
            .collect();
        assert_eq!(ids, ["approve", "blocked", "red", "todo", "done"]);
    }

    #[test]
    fn columns_are_todo_the_workflow_states_blocked_and_done() {
        let (_d, ws) = ws();
        let ids: Vec<String> = snapshot(&ws)
            .unwrap()
            .columns
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, ["todo", "red", "green", "blocked", "done"]);
    }

    #[test]
    fn status_and_colour_follow_the_state_and_the_last_thread_entry() {
        let (_d, ws) = ws();
        for t in ["a", "b", "c", "d", "e", "f"] {
            tasks::add(&ws, t, "", "tdd").unwrap();
        }
        assert_eq!(card(&ws, 1).status, Status::Queued);
        assert_eq!(card(&ws, 1).color, Color::Grey);

        tasks::set_state(&ws, 2, "green", "x").unwrap();
        // Moved into a state, nothing started yet: queued.
        assert_eq!(card(&ws, 2).status, Status::Queued);
        append(
            &ws,
            2,
            Kind::AttemptStarted,
            "flow",
            "",
            serde_json::json!({"state":"green","attempt":2}),
        )
        .unwrap();
        let c = card(&ws, 2);
        assert_eq!(
            (c.status, c.color, c.attempt),
            (Status::InProgress, Color::Yellow, 2)
        );
        append(
            &ws,
            2,
            Kind::Check,
            "flow",
            "boom",
            serde_json::json!({"passed": false, "exit_code": 3}),
        )
        .unwrap();
        assert_eq!(card(&ws, 2).status, Status::Failed);
        assert_eq!(card(&ws, 2).color, Color::Red);
        append(
            &ws,
            2,
            Kind::Signal,
            "implementer",
            "all green",
            serde_json::json!({"signal":"done"}),
        )
        .unwrap();
        let c = card(&ws, 2);
        assert_eq!(
            (c.status, c.last_signal.as_deref()),
            (Status::InProgress, Some("all green"))
        );

        tasks::set_state(&ws, 3, "approve", "x").unwrap();
        let c = card(&ws, 3);
        assert_eq!(
            (c.status, c.color, c.waiting_for_human),
            (Status::InProgress, Color::Yellow, true)
        );

        tasks::set_state(&ws, 4, "blocked", "x").unwrap();
        assert_eq!(
            (card(&ws, 4).status, card(&ws, 4).color),
            (Status::Failed, Color::Red)
        );

        tasks::set_state(&ws, 5, "done", "x").unwrap();
        assert_eq!(
            (card(&ws, 5).status, card(&ws, 5).color),
            (Status::Done, Color::Green)
        );

        tasks::set_state(&ws, 6, "red", "x").unwrap();
        append(
            &ws,
            6,
            Kind::Error,
            "flow",
            "rate limited",
            serde_json::json!({"rate_limited": true}),
        )
        .unwrap();
        assert_eq!(card(&ws, 6).status, Status::Queued);
    }

    #[test]
    fn a_card_carries_its_agent_model_and_cost() {
        let (_d, ws) = ws();
        tasks::add(&ws, "a", "", "tdd").unwrap();
        tasks::set_state(&ws, 1, "green", "x").unwrap();
        let c = card(&ws, 1);
        assert_eq!(c.agent.as_deref(), Some("implementer"));
        let rec = serde_json::json!({
            "ts":"t","session_id":"s","model":"claude-x","duration_ms":1,"num_turns":1,
            "input_tokens":1,"output_tokens":1,"cache_read_tokens":0,"cache_creation_tokens":0,
            "cost_usd":0.25,"tool_counts":{},"is_error":false,"permission_denials":[],
            "transcript":"","task":"0001","state":"green","agent":"implementer"
        });
        std::fs::create_dir_all(ws.runs_dir()).unwrap();
        std::fs::write(ws.dispatches_path(), format!("{rec}\n{rec}\n")).unwrap();
        let c = card(&ws, 1);
        assert_eq!((c.model.as_deref(), c.cost_usd), (Some("claude-x"), 0.5));
    }

    #[test]
    fn thread_files_are_not_trust_gate_files() {
        let (_d, ws) = ws();
        let gates = crate::trust::Gates::take(&ws);
        tasks::add(&ws, "a", "", "tdd").unwrap();
        tasks::set_state(&ws, 1, "red", "x").unwrap();
        append(
            &ws,
            1,
            Kind::HumanNote,
            "owner",
            "hi",
            serde_json::json!({}),
        )
        .unwrap();
        assert!(gates.changed(&ws).is_empty());
        assert!(gates.verify(&ws).is_ok());
    }
}
