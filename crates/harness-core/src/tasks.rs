//! Tasks: `.harness/tasks/<0001>-<slug>.md` (frontmatter + body + `## History`).

use crate::engine::now_iso;
use crate::frontmatter;
use crate::workspace::{check_name, Workspace};
use anyhow::{bail, Context, Result};
use std::path::PathBuf;

pub const TODO: &str = "todo";
pub const BLOCKED: &str = "blocked";
pub const DONE: &str = "done";
const HISTORY: &str = "## History";

#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub id: u32,
    pub title: String,
    pub state: String,
    pub workflow: String,
    pub created: String,
    pub updated: String,
    /// `compaction:` frontmatter, as written (`<tokens>`, `auto` or `off`).
    pub compaction: Option<String>,
    /// Text above `## History`.
    pub body: String,
    /// Lines under `## History`.
    pub history: Vec<String>,
}

impl Task {
    pub fn render(&self) -> String {
        let mut text = format!(
            "---\nid: {:04}\ntitle: {}\nstate: {}\nworkflow: {}\ncreated: {}\nupdated: {}\n---\n\n",
            self.id, self.title, self.state, self.workflow, self.created, self.updated
        );
        if let Some(c) = &self.compaction {
            text = text.replacen("\n---\n", &format!("\ncompaction: {c}\n---\n"), 1);
        }
        if !self.body.is_empty() {
            text.push_str(&format!("{}\n\n", self.body));
        }
        if !self.history.is_empty() {
            text.push_str(&format!("{HISTORY}\n\n{}\n", self.history.join("\n")));
        }
        text
    }

    fn parse(text: &str) -> Result<Self> {
        let (f, rest) = frontmatter::parse(text);
        let get = |k: &str| f.get(k).cloned().with_context(|| format!("missing {k}"));
        let (body, history) = match rest.split_once(HISTORY) {
            Some((b, h)) => (b, h),
            None => (rest, ""),
        };
        Ok(Self {
            id: get("id")?.parse().context("bad id")?,
            title: get("title")?,
            state: get("state")?,
            workflow: get("workflow")?,
            created: get("created")?,
            updated: get("updated")?,
            compaction: f.get("compaction").filter(|c| !c.is_empty()).cloned(),
            body: body.trim().to_string(),
            history: history
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(String::from)
                .collect(),
        })
    }

    pub fn file_name(&self) -> String {
        format!("{:04}-{}.md", self.id, slug(&self.title))
    }
}

fn slug(title: &str) -> String {
    let words: Vec<String> = title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    let slug = words.join("-");
    slug.chars()
        .take(40)
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

fn path_of(ws: &Workspace, t: &Task) -> PathBuf {
    ws.tasks_dir().join(t.file_name())
}

fn save(ws: &Workspace, t: &Task) -> Result<()> {
    std::fs::create_dir_all(ws.tasks_dir())?;
    let path = path_of(ws, t);
    std::fs::write(&path, t.render()).with_context(|| format!("writing {}", path.display()))
}

/// All tasks in id order.
pub fn list(ws: &Workspace) -> Result<Vec<Task>> {
    let dir = ws.tasks_dir();
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut tasks = Vec::new();
    for entry in std::fs::read_dir(&dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "md") {
            let text = std::fs::read_to_string(&path)?;
            tasks.push(Task::parse(&text).with_context(|| path.display().to_string())?);
        }
    }
    tasks.sort_by_key(|t| t.id);
    Ok(tasks)
}

pub fn get(ws: &Workspace, id: u32) -> Result<Task> {
    list(ws)?
        .into_iter()
        .find(|t| t.id == id)
        .with_context(|| format!("no task {id}"))
}

pub fn add(ws: &Workspace, title: &str, body: &str, workflow: &str) -> Result<Task> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        bail!("task title is empty");
    }
    check_name(workflow)?;
    let now = now_iso();
    let task = Task {
        id: list(ws)?.last().map_or(1, |t| t.id + 1),
        title,
        state: TODO.into(),
        workflow: workflow.into(),
        created: now.clone(),
        updated: now,
        compaction: None,
        body: body.trim().to_string(),
        history: Vec::new(),
    };
    save(ws, &task)?;
    Ok(task)
}

/// Set the state, stamp `updated` and append a history line.
pub fn set_state(ws: &Workspace, id: u32, to: &str, note: &str) -> Result<Task> {
    let mut t = get(ws, id)?;
    let from = t.state.clone();
    let now = now_iso();
    t.history
        .push(format!("- {now} {} -> {to}: {note}", t.state));
    t.state = to.into();
    t.updated = now;
    save(ws, &t)?;
    crate::thread::record(
        ws,
        id,
        crate::thread::Kind::Transition,
        "harness",
        note,
        serde_json::json!({ "from": from, "to": to }),
    );
    Ok(t)
}

pub fn remove(ws: &Workspace, id: u32) -> Result<()> {
    let t = get(ws, id)?;
    std::fs::remove_file(path_of(ws, &t))?;
    let _ = std::fs::remove_file(crate::thread::path(ws, id));
    Ok(())
}

/// Accept `7` or `0007`.
pub fn parse_id(s: &str) -> Result<u32> {
    s.trim()
        .parse()
        .with_context(|| format!("bad task id {s:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_short_and_plain() {
        assert_eq!(slug("Add a login form!"), "add-a-login-form");
        assert_eq!(slug("!!!"), "");
    }

    #[test]
    fn render_parse_roundtrip_keeps_colons_and_history() {
        let t = Task {
            id: 7,
            title: "Fix: the thing".into(),
            state: "red".into(),
            workflow: "tdd".into(),
            created: "c".into(),
            updated: "u".into(),
            compaction: Some("off".into()),
            body: "line one\n\nline two".into(),
            history: vec!["- t todo -> red: x".into()],
        };
        assert_eq!(Task::parse(&t.render()).unwrap(), t);
    }
}
