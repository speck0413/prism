//! Locating the workspace root and the files under `.harness/`.

use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

/// Name of the per-workspace directory.
pub const DIR: &str = ".harness";

/// A workspace: the nearest ancestor directory that contains `.harness/`.
#[derive(Debug, Clone, PartialEq)]
pub struct Workspace {
    pub root: PathBuf,
}

impl Workspace {
    /// Use `root` as the workspace root without checking it.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Find the workspace by walking up from `start`.
    pub fn find(start: &Path) -> Result<Self> {
        match start.ancestors().find(|p| p.join(DIR).is_dir()) {
            Some(root) => Ok(Self::at(root)),
            None => bail!(
                "no {DIR}/ found in {} or any parent; run `harness init`",
                start.display()
            ),
        }
    }

    /// The workspace named by `$HARNESS_WORKSPACE` if set (the servers Claude starts), else the
    /// one found from `start`.
    pub fn locate(start: &Path) -> Result<Self> {
        match std::env::var_os("HARNESS_WORKSPACE") {
            Some(root) => Ok(Self::at(PathBuf::from(root))),
            None => Self::find(start),
        }
    }

    pub fn dir(&self) -> PathBuf {
        self.root.join(DIR)
    }
    pub fn config_path(&self) -> PathBuf {
        self.dir().join("harness.toml")
    }
    pub fn system_prompt_path(&self) -> PathBuf {
        self.dir().join("prompts").join("system.md")
    }
    pub fn memory_path(&self) -> PathBuf {
        self.dir().join("memory.md")
    }
    pub fn mcp_path(&self) -> PathBuf {
        self.dir().join("mcp.json")
    }
    pub fn design_dir(&self) -> PathBuf {
        self.dir().join("design")
    }
    pub fn context_log_path(&self) -> PathBuf {
        self.runs_dir().join("context.jsonl")
    }
    pub fn mcp_requests_dir(&self) -> PathBuf {
        self.runs_dir().join("mcp-requests")
    }
    pub fn extensions_dir(&self) -> PathBuf {
        self.dir().join("extensions")
    }
    pub fn skills_dir(&self) -> PathBuf {
        self.dir().join("skills")
    }
    pub fn agents_dir(&self) -> PathBuf {
        self.dir().join("agents")
    }
    /// The request the plan was made from, saved at plan time for every role to read.
    pub fn brief_path(&self) -> PathBuf {
        self.dir().join("brief.md")
    }
    pub fn tasks_dir(&self) -> PathBuf {
        self.dir().join("tasks")
    }
    pub fn workflows_dir(&self) -> PathBuf {
        self.dir().join("workflows")
    }
    pub fn retros_dir(&self) -> PathBuf {
        self.dir().join("retros")
    }
    pub fn checks_dir(&self) -> PathBuf {
        self.runs_dir().join("checks")
    }
    pub fn runs_dir(&self) -> PathBuf {
        self.dir().join("runs")
    }
    pub fn transcripts_dir(&self) -> PathBuf {
        self.runs_dir().join("transcripts")
    }
    pub fn dispatches_path(&self) -> PathBuf {
        self.runs_dir().join("dispatches.jsonl")
    }
}

/// Reject names that are not safe as a file or directory name.
pub fn check_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !ok {
        bail!("invalid name {name:?}: use letters, digits, '-' and '_'");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_nearest_ancestor_with_harness_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let nested = tmp.path().join("a/b");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(tmp.path().join("a").join(DIR)).unwrap();
        let ws = Workspace::find(&nested).unwrap();
        assert_eq!(ws.root, tmp.path().join("a"));
    }

    #[test]
    fn find_fails_without_harness_dir() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(Workspace::find(tmp.path()).is_err());
    }

    #[test]
    fn paths_live_under_dot_harness() {
        let ws = Workspace::at("/w");
        assert_eq!(ws.mcp_path(), Path::new("/w/.harness/mcp.json"));
        assert_eq!(
            ws.dispatches_path(),
            Path::new("/w/.harness/runs/dispatches.jsonl")
        );
    }

    #[test]
    fn names_are_validated() {
        assert!(check_name("tdd-red_2").is_ok());
        assert!(check_name("").is_err());
        assert!(check_name("../x").is_err());
    }
}
