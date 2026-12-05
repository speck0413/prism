//! `harness init`: write the default `.harness/` tree, never overwriting existing files.

use crate::workspace::Workspace;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

const CONFIG: &str = include_str!("defaults/harness.toml");
const SYSTEM: &str = include_str!("defaults/system.md");
const TDD: &str = include_str!("defaults/workflows/tdd.toml");
const AGENTS: [(&str, &str); 7] = [
    ("planner", include_str!("defaults/agents/planner.md")),
    ("tdd-red", include_str!("defaults/agents/tdd-red.md")),
    (
        "implementer",
        include_str!("defaults/agents/implementer.md"),
    ),
    ("red-team", include_str!("defaults/agents/red-team.md")),
    (
        "council-economist",
        include_str!("defaults/agents/council-economist.md"),
    ),
    (
        "council-skeptic",
        include_str!("defaults/agents/council-skeptic.md"),
    ),
    (
        "council-chair",
        include_str!("defaults/agents/council-chair.md"),
    ),
];
const MCP: &str = "{\"mcpServers\":{}}\n";
const GITIGNORE: &str = "runs/\n";
const EMPTY_DIRS: [&str; 5] = ["skills", "agents", "workflows", "tasks", "retros"];

/// Create the `.harness/` tree under `root`; returns the paths that were newly created.
pub fn init(root: &Path) -> Result<Vec<PathBuf>> {
    let ws = Workspace::at(root);
    let mut created = Vec::new();
    for dir in EMPTY_DIRS {
        make_dir(&ws.dir().join(dir), &mut created)?;
    }
    make_dir(&ws.dir().join("prompts"), &mut created)?;
    write_new(&ws.config_path(), CONFIG, &mut created)?;
    write_new(&ws.system_prompt_path(), SYSTEM, &mut created)?;
    write_new(&ws.mcp_path(), MCP, &mut created)?;
    write_new(&ws.dir().join(".gitignore"), GITIGNORE, &mut created)?;
    write_new(&ws.workflows_dir().join("tdd.toml"), TDD, &mut created)?;
    for (name, text) in AGENTS {
        write_new(
            &ws.agents_dir().join(format!("{name}.md")),
            text,
            &mut created,
        )?;
    }
    Ok(created)
}

fn make_dir(path: &Path, created: &mut Vec<PathBuf>) -> Result<()> {
    if !path.exists() {
        std::fs::create_dir_all(path).with_context(|| format!("creating {}", path.display()))?;
        created.push(path.to_path_buf());
    }
    Ok(())
}

fn write_new(path: &Path, text: &str, created: &mut Vec<PathBuf>) -> Result<()> {
    if !path.exists() {
        std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))?;
        created.push(path.to_path_buf());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_the_tree() {
        let tmp = tempfile::tempdir().unwrap();
        init(tmp.path()).unwrap();
        let h = tmp.path().join(".harness");
        for d in [
            "skills",
            "agents",
            "workflows",
            "tasks",
            "retros",
            "prompts",
        ] {
            assert!(h.join(d).is_dir(), "{d}");
        }
        assert_eq!(
            std::fs::read_to_string(h.join(".gitignore")).unwrap(),
            "runs/\n"
        );
        assert_eq!(
            std::fs::read_to_string(h.join("mcp.json")).unwrap().trim(),
            "{\"mcpServers\":{}}"
        );
        let system = std::fs::read_to_string(h.join("prompts/system.md")).unwrap();
        assert!(system.contains("{{project_context}}"));
        assert!(std::fs::read_to_string(h.join("harness.toml"))
            .unwrap()
            .contains("permission_mode"));
    }

    #[test]
    fn never_overwrites_existing_files() {
        let tmp = tempfile::tempdir().unwrap();
        init(tmp.path()).unwrap();
        let cfg = tmp.path().join(".harness/harness.toml");
        std::fs::write(&cfg, "model = \"opus\"\n").unwrap();
        let created = init(tmp.path()).unwrap();
        assert!(created.is_empty());
        assert_eq!(std::fs::read_to_string(cfg).unwrap(), "model = \"opus\"\n");
    }
}
