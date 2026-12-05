//! Skills: `.harness/skills/<name>/SKILL.md` with `name` and `description` frontmatter.

use crate::frontmatter;
use crate::workspace::{check_name, Workspace};
use anyhow::{bail, Context, Result};
use std::path::PathBuf;

/// One skill as shown in the prompt index.
#[derive(Debug, Clone, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

/// All skills in the workspace, sorted by directory name. Skills without a description are skipped.
pub fn list(ws: &Workspace) -> Result<Vec<Skill>> {
    let dir = ws.skills_dir();
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut skills = Vec::new();
    for entry in std::fs::read_dir(&dir)? {
        let path = entry?.path().join("SKILL.md");
        if path.is_file() {
            skills.extend(load(&path)?);
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(skills)
}

fn load(path: &std::path::Path) -> Result<Option<Skill>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let (fields, _) = frontmatter::parse(&text);
    let dir_name = path
        .parent()
        .and_then(|p| p.file_name())
        .unwrap_or_default();
    let name = fields
        .get("name")
        .cloned()
        .unwrap_or_else(|| dir_name.to_string_lossy().into_owned());
    Ok(fields.get("description").map(|d| Skill {
        name,
        description: d.clone(),
        path: path.to_path_buf(),
    }))
}

/// Write a stub skill file; fails if it already exists.
pub fn new_skill(ws: &Workspace, name: &str, description: &str) -> Result<PathBuf> {
    check_name(name)?;
    let dir = ws.skills_dir().join(name);
    let path = dir.join("SKILL.md");
    if path.exists() {
        bail!("skill {name} already exists at {}", path.display());
    }
    std::fs::create_dir_all(&dir)?;
    let body = crate::templates::text(Some(ws), "scaffold-skill", &[("name", name)]);
    let text = format!("---\nname: {name}\ndescription: {description}\n---\n\n{body}\n");
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_skill_roundtrips_through_list() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        new_skill(&ws, "deploy", "How to deploy").unwrap();
        let skills = list(&ws).unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "deploy");
        assert_eq!(skills[0].description, "How to deploy");
        assert!(skills[0].path.ends_with("skills/deploy/SKILL.md"));
    }

    #[test]
    fn new_skill_refuses_to_overwrite() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        new_skill(&ws, "a", "d").unwrap();
        assert!(new_skill(&ws, "a", "d").is_err());
    }

    #[test]
    fn no_skills_dir_is_empty() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(list(&Workspace::at(tmp.path())).unwrap().is_empty());
    }

    #[test]
    fn skill_without_description_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let dir = ws.skills_dir().join("x");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "---\nname: x\n---\nbody").unwrap();
        assert!(list(&ws).unwrap().is_empty());
    }
}
