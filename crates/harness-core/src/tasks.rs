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
    /// `milestone:` frontmatter: the slice of work this task belongs to (set by the planner).
    pub milestone: Option<String>,
    /// `review_group:` frontmatter: tasks sharing a name are reviewed together; without one the
    /// milestone is the group.
    pub review_group: Option<String>,
    /// `review:` frontmatter, `none|light|full`; unset means light.
    pub review: Option<String>,
    /// `ui: true`: the task changes something a user sees (it gets the UI card and the ui check).
    pub ui: bool,
    /// `model:` frontmatter: the family auto mode starts this task on (set by the planner).
    pub model: Option<String>,
    /// `tools:` frontmatter: the tools this task needs (the call gets these within the role's).
    pub tools: Vec<String>,
    /// `skills:` frontmatter: skills inlined into the task's prompt.
    pub skills: Vec<String>,
    /// `mcp:` frontmatter: servers attached from the start of the call.
    pub mcp: Vec<String>,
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
        let mut extra = String::new();
        for (key, value) in [
            ("compaction", self.compaction.as_deref()),
            ("milestone", self.milestone.as_deref()),
            ("review_group", self.review_group.as_deref()),
            ("review", self.review.as_deref()),
            ("ui", self.ui.then_some("true")),
            ("model", self.model.as_deref()),
            (
                "tools",
                Some(self.tools.join(","))
                    .filter(|l| !l.is_empty())
                    .as_deref(),
            ),
            (
                "skills",
                Some(self.skills.join(","))
                    .filter(|l| !l.is_empty())
                    .as_deref(),
            ),
            (
                "mcp",
                Some(self.mcp.join(","))
                    .filter(|l| !l.is_empty())
                    .as_deref(),
            ),
        ] {
            if let Some(v) = value {
                extra.push_str(&format!("\n{key}: {v}"));
            }
        }
        if !extra.is_empty() {
            text = text.replacen("\n---\n", &format!("{extra}\n---\n"), 1);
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
            milestone: f.get("milestone").filter(|c| !c.is_empty()).cloned(),
            review_group: f.get("review_group").filter(|c| !c.is_empty()).cloned(),
            review: f.get("review").filter(|c| !c.is_empty()).cloned(),
            ui: f.get("ui").is_some_and(|v| v == "true"),
            model: f.get("model").filter(|c| !c.is_empty()).cloned(),
            tools: list_of(f.get("tools")),
            skills: list_of(f.get("skills")),
            mcp: list_of(f.get("mcp")),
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

/// A comma list from frontmatter.
fn list_of(value: Option<&String>) -> Vec<String> {
    value
        .into_iter()
        .flat_map(|v| v.split(','))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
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

/// The optional fields of a new task.
#[derive(Debug, Clone, Default)]
pub struct Extras {
    pub milestone: Option<String>,
    pub review_group: Option<String>,
    pub review: Option<String>,
    pub ui: bool,
    pub model: Option<String>,
    pub tools: Vec<String>,
    pub skills: Vec<String>,
    pub mcp: Vec<String>,
}

pub fn add(ws: &Workspace, title: &str, body: &str, workflow: &str) -> Result<Task> {
    add_with(ws, title, body, workflow, &Extras::default())
}

pub fn add_with(
    ws: &Workspace,
    title: &str,
    body: &str,
    workflow: &str,
    extras: &Extras,
) -> Result<Task> {
    for name in [&extras.milestone, &extras.review_group, &extras.model]
        .into_iter()
        .flatten()
    {
        check_name(name)?;
    }
    for name in extras.tools.iter().chain(&extras.skills).chain(&extras.mcp) {
        check_name(name)?;
    }
    if let Some(r) = &extras.review {
        if !["none", "light", "full"].contains(&r.as_str()) {
            bail!("review must be none, light or full, not {r:?}");
        }
    }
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
        milestone: extras.milestone.clone(),
        review_group: extras.review_group.clone(),
        review: extras.review.clone(),
        ui: extras.ui,
        model: extras.model.clone(),
        tools: extras.tools.clone(),
        skills: extras.skills.clone(),
        mcp: extras.mcp.clone(),
        body: body.trim().to_string(),
        history: Vec::new(),
    };
    save(ws, &task)?;
    Ok(task)
}

/// Change a task's workflow (the planner's `--flow` forces one).
pub fn set_workflow(ws: &Workspace, id: u32, workflow: &str) -> Result<Task> {
    check_name(workflow)?;
    let mut t = get(ws, id)?;
    t.workflow = workflow.into();
    save(ws, &t)?;
    Ok(t)
}

/// Set a task's `review:` level.
pub fn set_review(ws: &Workspace, id: u32, review: &str) -> Result<Task> {
    let mut t = get(ws, id)?;
    t.review = Some(review.into());
    save(ws, &t)?;
    Ok(t)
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
            milestone: Some("m1".into()),
            review_group: Some("g".into()),
            review: Some("full".into()),
            ui: true,
            model: Some("haiku".into()),
            tools: vec!["Read".into(), "Edit".into()],
            skills: vec!["s1".into()],
            mcp: vec!["fs".into()],
            body: "line one\n\nline two".into(),
            history: vec!["- t todo -> red: x".into()],
        };
        assert_eq!(Task::parse(&t.render()).unwrap(), t);
    }
}
