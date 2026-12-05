//! Small workspace edits a front end's Setup view needs and the CLI has no command for: removing
//! agents, skills, extensions and workflows, and listing and creating workflows.

use crate::workspace::{check_name, Workspace};
use anyhow::{bail, Context, Result};

/// Delete `.harness/agents/<name>.md`.
pub fn remove_agent(ws: &Workspace, name: &str) -> Result<()> {
    remove_file(
        ws.agents_dir().join(format!("{}.md", checked(name)?)),
        "agent",
        name,
    )
}

/// Delete the skill directory `.harness/skills/<name>/`.
pub fn remove_skill(ws: &Workspace, name: &str) -> Result<()> {
    let dir = ws.skills_dir().join(checked(name)?);
    if !dir.join("SKILL.md").is_file() {
        bail!("no skill named {name}");
    }
    std::fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))
}

/// Delete `.harness/extensions/<name>.js`.
pub fn remove_extension(ws: &Workspace, name: &str) -> Result<()> {
    remove_file(
        ws.extensions_dir().join(format!("{}.js", checked(name)?)),
        "extension",
        name,
    )
}

/// Delete `.harness/workflows/<name>.toml`.
pub fn remove_workflow(ws: &Workspace, name: &str) -> Result<()> {
    remove_file(
        ws.workflows_dir().join(format!("{}.toml", checked(name)?)),
        "workflow",
        name,
    )
}

/// The workflows of the workspace as `(name, description)`, sorted by name. A file that does not
/// parse is listed with its error as the description.
pub fn list_workflows(ws: &Workspace) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = std::fs::read_dir(ws.workflows_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let name = p.file_stem()?.to_string_lossy().into_owned();
            (p.extension()? == "toml").then_some((name, p))
        })
        .map(|(name, p)| {
            let text = std::fs::read_to_string(&p).unwrap_or_default();
            let desc = match toml::from_str::<crate::workflow::Workflow>(&text) {
                Ok(w) => w.description,
                Err(e) => format!("invalid: {}", e.message()),
            };
            (name, desc)
        })
        .collect();
    out.sort();
    out
}

/// Write a one-state workflow `<name>.toml` (the `worker` agent does the work); never overwrites.
pub fn new_workflow(ws: &Workspace, name: &str, description: &str) -> Result<std::path::PathBuf> {
    check_name(name)?;
    let path = ws.workflows_dir().join(format!("{name}.toml"));
    if path.exists() {
        bail!("workflow {name} already exists at {}", path.display());
    }
    let desc = description.replace('\\', "\\\\").replace('"', "\\\"");
    std::fs::create_dir_all(ws.workflows_dir())?;
    std::fs::write(
        &path,
        format!(
            "name = \"{name}\"\ndescription = \"{desc}\"\n\n[[state]]\nid = \"work\"\nkind = \"agent\"\nagent = \"worker\"\n"
        ),
    )?;
    Ok(path)
}

fn checked(name: &str) -> Result<&str> {
    check_name(name)?;
    Ok(name)
}

fn remove_file(path: std::path::PathBuf, what: &str, name: &str) -> Result<()> {
    if !path.is_file() {
        bail!("no {what} named {name}");
    }
    std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> (tempfile::TempDir, Workspace) {
        let d = tempfile::tempdir().unwrap();
        crate::init::init(d.path()).unwrap();
        let ws = Workspace::find(d.path()).unwrap();
        (d, ws)
    }

    #[test]
    fn removes_agents_skills_and_extensions_and_refuses_unknown_or_unsafe_names() {
        let (_d, ws) = ws();
        crate::agents::new_agent(&ws, "scout", "looks", None, &[]).unwrap();
        crate::skills::new_skill(&ws, "review", "reviews").unwrap();
        crate::ext::new_extension(&ws, "hello").unwrap();
        remove_agent(&ws, "scout").unwrap();
        remove_skill(&ws, "review").unwrap();
        remove_extension(&ws, "hello").unwrap();
        assert!(crate::agents::list(&ws)
            .unwrap()
            .iter()
            .all(|a| a.name != "scout"));
        assert!(crate::skills::list(&ws).unwrap().is_empty());
        assert!(!ws.extensions_dir().join("hello.js").exists());
        assert!(remove_agent(&ws, "scout").is_err());
        assert!(remove_skill(&ws, "../x").is_err());
    }

    #[test]
    fn workflows_are_listed_created_and_removed() {
        let (_d, ws) = ws();
        assert_eq!(list_workflows(&ws)[0].0, "tdd");
        new_workflow(&ws, "quick", "one step \"only\"").unwrap();
        assert!(new_workflow(&ws, "quick", "").is_err());
        let all = list_workflows(&ws);
        assert!(all.contains(&("quick".to_string(), "one step \"only\"".to_string())));
        assert!(crate::workflow::load(&ws, "quick", &[]).is_ok());
        remove_workflow(&ws, "quick").unwrap();
        assert!(list_workflows(&ws).iter().all(|(n, _)| n != "quick"));
    }
}
