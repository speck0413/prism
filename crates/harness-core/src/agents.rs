//! Subagents: `.harness/agents/<name>.md` (frontmatter + prompt body).

use crate::frontmatter;
use crate::workspace::{check_name, Workspace};
use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// One agent definition.
#[derive(Debug, Clone, PartialEq)]
pub struct Agent {
    pub name: String,
    pub description: String,
    pub model: Option<String>,
    pub tools: Option<Vec<String>>,
    /// False for workflow roles that must not be offered to Claude as subagents.
    pub subagent: bool,
    /// Run this role on a named backend instead of the configured default.
    pub backend: Option<String>,
    /// `compaction:` frontmatter, as written (`<tokens>`, `auto` or `off`).
    pub compaction: Option<String>,
    /// `allow:` frontmatter: the role's core commands (`harness task add, project`), always
    /// allowed for the role. `None` when the file has no `allow:` line.
    pub allow: Option<Vec<String>>,
    /// `team:` frontmatter: the agents a run-scope role may spawn as subagents (none when absent).
    pub team: Vec<String>,
    /// `lean: true`: the role's own shell may only run its `allow:` harness commands; the
    /// subagents it spawns keep the session's allow list.
    pub lean: bool,
    /// `blind: true`: the role may read only the brief, the tests, `.harness/` and the project's
    /// run files, never the source.
    pub blind: bool,
    /// `max_turns:` frontmatter: the turn cap of a subagent (`maxTurns` in `--agents`).
    pub max_turns: Option<u32>,
    pub prompt: String,
}

/// All agents in the workspace, sorted by name.
pub fn list(ws: &Workspace) -> Result<Vec<Agent>> {
    let dir = ws.agents_dir();
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut agents = Vec::new();
    for entry in std::fs::read_dir(&dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "md") {
            agents.push(load(&path)?);
        }
    }
    agents.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(agents)
}

fn load(path: &Path) -> Result<Agent> {
    let text = crate::text::read(path).with_context(|| format!("reading {}", path.display()))?;
    let (fields, body) = frontmatter::parse(&text);
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    Ok(Agent {
        name: fields
            .get("name")
            .cloned()
            .unwrap_or_else(|| stem.into_owned()),
        description: fields.get("description").cloned().unwrap_or_default(),
        model: fields.get("model").filter(|m| !m.is_empty()).cloned(),
        tools: fields
            .get("tools")
            .filter(|t| !t.is_empty())
            .map(|t| t.split(',').map(|s| s.trim().to_string()).collect()),
        subagent: fields.get("subagent").is_none_or(|v| v != "false"),
        backend: fields.get("backend").filter(|b| !b.is_empty()).cloned(),
        compaction: fields.get("compaction").filter(|c| !c.is_empty()).cloned(),
        allow: fields.get("allow").map(|a| {
            a.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        }),
        team: list_of(fields.get("team")),
        lean: fields.get("lean").is_some_and(|v| v == "true"),
        blind: fields.get("blind").is_some_and(|v| v == "true"),
        max_turns: fields.get("max_turns").and_then(|v| v.trim().parse().ok()),
        prompt: body.trim().to_string(),
    })
}

fn list_of(v: Option<&String>) -> Vec<String> {
    v.map(|a| {
        a.split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    })
    .unwrap_or_default()
}

/// The `--agents` JSON object for these agents.
pub fn agents_json(agents: &[Agent]) -> Value {
    let mut map = Map::new();
    for a in agents {
        let mut def = Map::new();
        def.insert("description".into(), json!(a.description));
        def.insert("prompt".into(), json!(a.prompt));
        if let Some(t) = &a.tools {
            def.insert("tools".into(), json!(t));
        }
        if let Some(m) = &a.model {
            def.insert("model".into(), json!(m));
        }
        if let Some(n) = a.max_turns {
            def.insert("maxTurns".into(), json!(n));
        }
        map.insert(a.name.clone(), Value::Object(def));
    }
    Value::Object(map)
}

/// Write a stub agent file; fails if it already exists.
pub fn new_agent(
    ws: &Workspace,
    name: &str,
    description: &str,
    model: Option<&str>,
    tools: &[String],
) -> Result<PathBuf> {
    check_name(name)?;
    let path = ws.agents_dir().join(format!("{name}.md"));
    if path.exists() {
        bail!("agent {name} already exists at {}", path.display());
    }
    let mut text = format!("---\nname: {name}\ndescription: {description}\n");
    if let Some(m) = model {
        text.push_str(&format!("model: {m}\n"));
    }
    if !tools.is_empty() {
        text.push_str(&format!("tools: {}\n", tools.join(", ")));
    }
    let body = crate::templates::text(Some(ws), "scaffold-agent", &[("name", name)]);
    text.push_str(&format!("---\n\n{body}\n"));
    std::fs::create_dir_all(ws.agents_dir())?;
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> (tempfile::TempDir, Workspace) {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        (tmp, ws)
    }

    #[test]
    fn new_agent_roundtrips_through_list() {
        let (_t, ws) = ws();
        new_agent(
            &ws,
            "reviewer",
            "Reviews code",
            Some("opus"),
            &["Read".into(), "Bash".into()],
        )
        .unwrap();
        let agents = list(&ws).unwrap();
        assert_eq!(agents.len(), 1);
        let a = &agents[0];
        assert_eq!(a.name, "reviewer");
        assert_eq!(a.model.as_deref(), Some("opus"));
        assert_eq!(
            a.tools.as_deref(),
            Some(&["Read".to_string(), "Bash".to_string()][..])
        );
        assert_eq!(a.prompt, "You are the reviewer agent.");
    }

    #[test]
    fn json_has_only_present_fields() {
        let (_t, ws) = ws();
        new_agent(&ws, "a", "d", None, &[]).unwrap();
        let v = agents_json(&list(&ws).unwrap());
        assert_eq!(
            v,
            json!({"a": {"description": "d", "prompt": "You are the a agent."}})
        );
    }

    #[test]
    fn json_includes_model_and_tools() {
        let agents = vec![Agent {
            name: "x".into(),
            description: "d".into(),
            model: Some("haiku".into()),
            tools: Some(vec!["Read".into()]),
            subagent: true,
            backend: None,
            compaction: None,
            allow: None,
            team: Vec::new(),
            lean: false,
            blind: false,
            max_turns: None,
            prompt: "p".into(),
        }];
        let v = agents_json(&agents);
        assert_eq!(v["x"]["model"], "haiku");
        assert_eq!(v["x"]["tools"], json!(["Read"]));
    }

    #[test]
    fn refuses_overwrite_and_bad_names() {
        let (_t, ws) = ws();
        new_agent(&ws, "a", "d", None, &[]).unwrap();
        assert!(new_agent(&ws, "a", "d", None, &[]).is_err());
        assert!(new_agent(&ws, "a/b", "d", None, &[]).is_err());
    }
}
