//! Review groups: the tasks a milestone-scoped state reviews together, and what the harness
//! remembers about each group between runs (`.harness/runs/milestones/<group>.json`).
//!
//! A task's group is its `review_group`, else its `milestone`, else none. The group's review
//! level is the highest `review` among its tasks (`none` < `light` < `full`; unset is `light`).

use crate::tasks::{Task, DONE};
use crate::workspace::Workspace;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub enum Review {
    None,
    Light,
    Full,
}

impl Review {
    pub fn of(task: &Task) -> Self {
        match task.review.as_deref() {
            Some("none") => Self::None,
            Some("full") => Self::Full,
            _ => Self::Light,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Light => "light",
            Self::Full => "full",
        }
    }
}

/// What the harness remembers about one group.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// HEAD when the group's first task started (what `git diff <base>` is taken against).
    #[serde(default)]
    pub base: Option<String>,
    /// Review rounds that asked for changes so far.
    #[serde(default)]
    pub rounds: u32,
    #[serde(default)]
    pub reviewed: bool,
    /// Why the review stopped; delete the file (or this field) to try again.
    #[serde(default)]
    pub blocked: Option<String>,
}

/// The group a task belongs to.
pub fn key(t: &Task) -> Option<&str> {
    t.review_group.as_deref().or(t.milestone.as_deref())
}

/// One group of tasks.
#[derive(Debug, Clone)]
pub struct Group {
    pub key: String,
    pub tasks: Vec<Task>,
}

impl Group {
    pub fn level(&self) -> Review {
        self.tasks
            .iter()
            .map(Review::of)
            .fold(Review::None, |a, b| if a > b { a } else { b })
    }

    pub fn done(&self) -> bool {
        self.tasks.iter().all(|t| t.state == DONE)
    }

    pub fn ui(&self) -> bool {
        self.tasks.iter().any(|t| t.ui)
    }

    /// The task whose thread and call records carry the review (the highest id).
    pub fn carrier(&self) -> &Task {
        self.tasks
            .iter()
            .max_by_key(|t| t.id)
            .expect("a group has tasks")
    }
}

/// The groups of `tasks`, in order of their first task.
pub fn groups(tasks: &[Task]) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    for t in tasks {
        let Some(k) = key(t) else { continue };
        match out.iter_mut().find(|g| g.key == k) {
            Some(g) => g.tasks.push(t.clone()),
            None => out.push(Group {
                key: k.to_string(),
                tasks: vec![t.clone()],
            }),
        }
    }
    out
}

fn path(ws: &Workspace, key: &str) -> PathBuf {
    ws.runs_dir().join("milestones").join(format!("{key}.json"))
}

pub fn load(ws: &Workspace, key: &str) -> Record {
    std::fs::read_to_string(path(ws, key))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save(ws: &Workspace, key: &str, record: &Record) -> Result<()> {
    let p = path(ws, key);
    std::fs::create_dir_all(p.parent().context("path")?)?;
    std::fs::write(&p, serde_json::to_string(record)?)
        .with_context(|| format!("writing {}", p.display()))
}

/// HEAD of the project's git repository, when it has one.
fn head(ws: &Workspace) -> Option<String> {
    let out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&ws.root)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Record the base commit when the first task of a group starts.
pub fn start(ws: &Workspace, task: &Task) -> Result<()> {
    let Some(k) = key(task) else { return Ok(()) };
    let mut record = load(ws, k);
    if record.base.is_none() {
        record.base = head(ws);
        if record.base.is_some() {
            save(ws, k, &record)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: u32, milestone: Option<&str>, group: Option<&str>, review: Option<&str>) -> Task {
        Task {
            id,
            title: format!("t{id}"),
            state: DONE.into(),
            workflow: "w".into(),
            created: String::new(),
            updated: String::new(),
            compaction: None,
            milestone: milestone.map(Into::into),
            review_group: group.map(Into::into),
            review: review.map(Into::into),
            ui: false,
            model: None,
            tools: vec![],
            skills: vec![],
            mcp: vec![],
            body: String::new(),
            history: vec![],
        }
    }

    #[test]
    fn a_review_group_beats_the_milestone_and_the_highest_review_wins() {
        let tasks = [
            task(1, Some("m"), Some("a"), None),
            task(2, Some("m"), Some("a"), Some("full")),
            task(3, Some("m"), None, Some("none")),
            task(4, None, None, None),
        ];
        let gs = groups(&tasks);
        assert_eq!(gs.len(), 2);
        assert_eq!(
            (gs[0].key.as_str(), gs[0].level(), gs[0].carrier().id),
            ("a", Review::Full, 2)
        );
        assert_eq!((gs[1].key.as_str(), gs[1].level()), ("m", Review::None));
        assert_eq!(groups(&tasks[..1])[0].level(), Review::Light);
    }
}
