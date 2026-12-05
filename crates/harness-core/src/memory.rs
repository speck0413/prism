//! `.harness/memory.md`: facts the user asked to remember, one `- fact` per line.
//! Nothing is ever added automatically.

use crate::workspace::Workspace;
use anyhow::{bail, Context, Result};

/// The file's text; empty when it does not exist.
pub fn read(ws: &Workspace) -> Result<String> {
    let path = ws.memory_path();
    if !path.exists() {
        return Ok(String::new());
    }
    std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))
}

/// Append `- <fact>`.
pub fn add(ws: &Workspace, fact: &str) -> Result<()> {
    let fact = fact.trim();
    if fact.is_empty() || fact.contains('\n') {
        bail!("a memory is one non-empty line");
    }
    let mut text = read(ws)?;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&format!("- {fact}\n"));
    write(ws, &text)
}

/// Remove line `n` (1-based) and return it.
pub fn forget(ws: &Workspace, n: usize) -> Result<String> {
    let text = read(ws)?;
    let mut lines: Vec<&str> = text.lines().collect();
    if n == 0 || n > lines.len() {
        bail!("no memory line {n} ({} lines)", lines.len());
    }
    let removed = lines.remove(n - 1).to_string();
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    write(ws, &out)?;
    Ok(removed)
}

fn write(ws: &Workspace, text: &str) -> Result<()> {
    std::fs::create_dir_all(ws.dir())?;
    let path = ws.memory_path();
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))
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
    fn add_and_forget_keep_one_fact_per_line() {
        let (_t, ws) = ws();
        assert_eq!(read(&ws).unwrap(), "");
        add(&ws, "a").unwrap();
        add(&ws, "b").unwrap();
        add(&ws, "c").unwrap();
        assert_eq!(forget(&ws, 2).unwrap(), "- b");
        assert_eq!(read(&ws).unwrap(), "- a\n- c\n");
        assert!(forget(&ws, 3).is_err());
        assert!(forget(&ws, 0).is_err());
        forget(&ws, 1).unwrap();
        forget(&ws, 1).unwrap();
        assert_eq!(read(&ws).unwrap(), "");
    }

    #[test]
    fn multi_line_or_empty_facts_are_refused() {
        let (_t, ws) = ws();
        assert!(add(&ws, "  ").is_err());
        assert!(add(&ws, "a\nb").is_err());
    }
}
