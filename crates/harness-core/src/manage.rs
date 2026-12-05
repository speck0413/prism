//! What a front end's Setup page needs and the other modules do not have: remove a subagent,
//! skill, extension or workflow, and add a workflow as a copy of another. Names are checked
//! like everywhere else, and a path never leaves the workspace's own folder for that kind.

use crate::workspace::{check_name, Workspace};
use anyhow::{bail, Context, Result};
use std::path::PathBuf;

fn remove_file(path: PathBuf, what: &str, name: &str) -> Result<()> {
    if !path.is_file() {
        bail!("no {what} named {name}");
    }
    std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))
}

/// Delete `agents/<name>.md`.
pub fn remove_agent(ws: &Workspace, name: &str) -> Result<()> {
    check_name(name)?;
    remove_file(ws.agents_dir().join(format!("{name}.md")), "subagent", name)
}

/// Delete the skill's folder `skills/<name>/`.
pub fn remove_skill(ws: &Workspace, name: &str) -> Result<()> {
    check_name(name)?;
    let dir = ws.skills_dir().join(name);
    if !dir.join("SKILL.md").is_file() {
        bail!("no skill named {name}");
    }
    std::fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))
}

/// Delete `extensions/<name>.js` (its trust entry stays in the user's store and goes stale).
pub fn remove_extension(ws: &Workspace, name: &str) -> Result<()> {
    check_name(name)?;
    remove_file(
        ws.extensions_dir().join(format!("{name}.js")),
        "extension",
        name,
    )
}

/// The names of the workflow files, sorted.
pub fn workflow_names(ws: &Workspace) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(ws.workflows_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            (p.extension()? == "toml").then(|| p.file_stem()?.to_str().map(String::from))?
        })
        .collect();
    names.sort();
    names
}

/// Write `workflows/<to>.toml` as a copy of `<from>`; never overwrites.
pub fn copy_workflow(ws: &Workspace, from: &str, to: &str) -> Result<PathBuf> {
    check_name(from)?;
    check_name(to)?;
    let src = ws.workflows_dir().join(format!("{from}.toml"));
    let dst = ws.workflows_dir().join(format!("{to}.toml"));
    if dst.exists() {
        bail!("workflow {to} already exists");
    }
    let text =
        std::fs::read_to_string(&src).with_context(|| format!("no workflow named {from}"))?;
    std::fs::write(&dst, text)?;
    Ok(dst)
}

/// Delete `workflows/<name>.toml`.
pub fn remove_workflow(ws: &Workspace, name: &str) -> Result<()> {
    check_name(name)?;
    remove_file(
        ws.workflows_dir().join(format!("{name}.toml")),
        "workflow",
        name,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> (tempfile::TempDir, Workspace) {
        let d = tempfile::tempdir().unwrap();
        crate::init::init(d.path()).unwrap();
        let ws = Workspace::at(d.path());
        (d, ws)
    }

    #[test]
    fn workflows_are_listed_copied_and_removed() {
        let (_d, ws) = ws();
        assert_eq!(workflow_names(&ws), ["tdd"]);
        copy_workflow(&ws, "tdd", "mine").unwrap();
        assert_eq!(workflow_names(&ws), ["mine", "tdd"]);
        assert!(
            copy_workflow(&ws, "tdd", "mine").is_err(),
            "never overwrites"
        );
        assert!(copy_workflow(&ws, "nope", "x").is_err());
        assert!(copy_workflow(&ws, "tdd", "../evil").is_err());
        remove_workflow(&ws, "mine").unwrap();
        assert!(remove_workflow(&ws, "mine").is_err());
        assert_eq!(workflow_names(&ws), ["tdd"]);
    }

    #[test]
    fn agents_skills_and_extensions_are_removed_by_name() {
        let (_d, ws) = ws();
        crate::agents::new_agent(&ws, "helper", "helps", None, &[]).unwrap();
        crate::skills::new_skill(&ws, "review", "reviews").unwrap();
        crate::ext::new_extension(&ws, "hello").unwrap();
        remove_agent(&ws, "helper").unwrap();
        remove_skill(&ws, "review").unwrap();
        remove_extension(&ws, "hello").unwrap();
        assert!(!ws.agents_dir().join("helper.md").exists());
        assert!(!ws.skills_dir().join("review").exists());
        assert!(!ws.extensions_dir().join("hello.js").exists());
        for r in [
            remove_agent(&ws, "helper"),
            remove_skill(&ws, "review"),
            remove_extension(&ws, "hello"),
            remove_skill(&ws, "../x"),
        ] {
            assert!(r.is_err());
        }
    }
}
