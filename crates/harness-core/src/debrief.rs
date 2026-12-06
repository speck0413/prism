//! After a run that failed or was rejected, one question for a person: what fact did it miss?
//! The answer is one line in the rules file. (An agent's own list of what it dug for was tried and
//! found only facts already in the repo; see DESIGN.md.)

use crate::config::Config;
use crate::ready;
use crate::workspace::Workspace;
use anyhow::Result;

/// Add `line` to the rules file (or `docs/spec.md`); returns the file's name.
pub fn accept(ws: &Workspace, cfg: &Config, line: &str) -> Result<String> {
    let file = ready::facts_file(&ws.root, cfg);
    let p = ws.root.join(&file);
    std::fs::create_dir_all(p.parent().unwrap_or(&ws.root))?;
    let old = std::fs::read_to_string(&p).unwrap_or_default();
    let mut new = old.trim_end().to_string();
    if !new.is_empty() {
        new.push('\n');
    }
    new.push_str(&format!("- {}\n", line.trim()));
    std::fs::write(&p, new)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_is_appended_to_the_first_rules_file_that_exists() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("AGENTS.md"), "# Rules\n").unwrap();
        let ws = Workspace::at(d.path());
        let f = accept(&ws, &Config::default(), " bump REGMAP_VERSION ").unwrap();
        assert_eq!(f, "AGENTS.md");
        assert_eq!(
            std::fs::read_to_string(d.path().join("AGENTS.md")).unwrap(),
            "# Rules\n- bump REGMAP_VERSION\n"
        );
    }
}
