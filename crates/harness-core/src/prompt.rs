//! Rendering `.harness/prompts/system.md`.

use crate::config::Config;
use crate::skills::Skill;
use crate::workspace::Workspace;
use anyhow::{Context, Result};
use std::path::Path;

/// Files read from the workspace root for `{{project_context}}`.
const CONTEXT_FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

/// Everything the template placeholders are filled from.
pub struct PromptParts<'a> {
    pub tools: &'a [String],
    /// `(relative path, contents)` of each project context file.
    pub project_files: &'a [(String, String)],
    pub skills: &'a [Skill],
    /// Contents of `memory.md`.
    pub memory: &'a str,
    pub cwd: &'a Path,
}

/// Fill the placeholders in `template` and drop the blank lines empty sections leave behind.
pub fn render(template: &str, ctx: &PromptParts) -> String {
    let filled = template
        .replace("{{tools}}", &tools_block(ctx.tools))
        .replace("{{project_context}}", &project_block(ctx.project_files))
        .replace("{{skills}}", &skills_block(ctx.skills))
        .replace("{{memory}}", &memory_block(ctx.memory))
        .replace("{{cwd}}", &ctx.cwd.display().to_string());
    collapse_blank_lines(&filled)
}

/// Load the template and workspace state, then render.
pub fn render_workspace(ws: &Workspace, config: &Config, has_agents: bool) -> Result<String> {
    let path = ws.system_prompt_path();
    let template =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let tools = config.effective_tools(has_agents);
    let project_files = read_project_files(ws)?;
    let skills = crate::skills::list(ws)?;
    let memory = crate::memory::read(ws)?;
    let ctx = PromptParts {
        tools: &tools,
        project_files: &project_files,
        skills: &skills,
        memory: &memory,
        cwd: &ws.root,
    };
    Ok(render(&template, &ctx))
}

fn read_project_files(ws: &Workspace) -> Result<Vec<(String, String)>> {
    let mut files = Vec::new();
    for name in CONTEXT_FILES {
        let path = ws.root.join(name);
        if path.is_file() {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            files.push((name.to_string(), text));
        }
    }
    Ok(files)
}

fn snippet(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "Read" => "Read file contents",
        "Bash" => "Execute bash commands (ls, grep, find, etc.)",
        "Edit" => "Make surgical edits to files (find exact text and replace)",
        "Write" => "Create or overwrite files",
        "Agent" => "Delegate a task to a subagent",
        _ => return None,
    })
}

fn tools_block(tools: &[String]) -> String {
    let line = |t: &String| match snippet(t) {
        Some(s) => format!("- {t}: {s}"),
        None => format!("- {t}"),
    };
    tools.iter().map(line).collect::<Vec<_>>().join("\n")
}

fn project_block(files: &[(String, String)]) -> String {
    if files.is_empty() {
        return String::new();
    }
    let mut out = String::from("<project_context>\n");
    for (path, text) in files {
        out.push_str(&format!(
            "<file path=\"{path}\">\n{}\n</file>\n",
            text.trim_end()
        ));
    }
    out.push_str("</project_context>");
    out
}

fn memory_block(memory: &str) -> String {
    if memory.trim().is_empty() {
        return String::new();
    }
    format!("<memory>\n{}\n</memory>", memory.trim_end())
}

fn skills_block(skills: &[Skill]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "Read a skill's file when the task matches its description.\n<available_skills>\n",
    );
    for s in skills {
        out.push_str(&format!(
            "<skill>\n<name>{}</name>\n<description>{}</description>\n<location>{}</location>\n</skill>\n",
            s.name,
            s.description,
            s.path.display()
        ));
    }
    out.push_str("</available_skills>");
    out
}

fn collapse_blank_lines(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for line in text.lines() {
        let blank = line.trim().is_empty();
        let prev_blank = out.last().is_some_and(|l| l.trim().is_empty());
        if !(blank && prev_blank) {
            out.push(line);
        }
    }
    let mut text = out.join("\n");
    text.truncate(text.trim_end().len());
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const TEMPLATE: &str = include_str!("defaults/system.md");

    fn tools(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    fn ctx<'a>(
        tools: &'a [String],
        files: &'a [(String, String)],
        skills: &'a [Skill],
    ) -> PromptParts<'a> {
        PromptParts {
            tools,
            project_files: files,
            skills,
            memory: "",
            cwd: Path::new("/w"),
        }
    }

    #[test]
    fn minimal_render_has_no_blank_runs_or_placeholders() {
        let t = tools(&["Read", "Bash"]);
        let out = render(TEMPLATE, &ctx(&t, &[], &[]));
        assert!(out.contains("- Read: Read file contents\n- Bash: Execute bash commands"));
        assert!(out.ends_with("<cwd>/w</cwd>"));
        assert!(!out.contains("{{"));
        assert!(!out.contains("\n\n\n"));
        assert!(!out.contains("project_context"));
        assert!(!out.contains("available_skills"));
    }

    #[test]
    fn memory_section_only_when_there_is_memory() {
        let t = tools(&["Read"]);
        let mut c = ctx(&t, &[], &[]);
        c.memory = "- use tabs\n";
        let out = render(TEMPLATE, &c);
        assert!(
            out.contains("<memory>\n- use tabs\n</memory>\n<cwd>"),
            "{out}"
        );
        c.memory = "\n";
        assert!(!render(TEMPLATE, &c).contains("memory"));
    }

    #[test]
    fn project_context_wraps_each_file() {
        let t = tools(&["Read"]);
        let files = vec![("AGENTS.md".to_string(), "be nice\n".to_string())];
        let out = render(TEMPLATE, &ctx(&t, &files, &[]));
        assert!(out.contains(
            "<project_context>\n<file path=\"AGENTS.md\">\nbe nice\n</file>\n</project_context>"
        ));
    }

    #[test]
    fn skills_index_lists_name_description_location() {
        let t = tools(&["Read"]);
        let skills = vec![Skill {
            name: "deploy".into(),
            description: "How to deploy".into(),
            path: PathBuf::from("/w/.harness/skills/deploy/SKILL.md"),
        }];
        let out = render(TEMPLATE, &ctx(&t, &[], &skills));
        assert!(out.contains(
            "Read a skill's file when the task matches its description.\n<available_skills>"
        ));
        assert!(out.contains("<name>deploy</name>"));
        assert!(out.contains("<location>/w/.harness/skills/deploy/SKILL.md</location>"));
    }

    #[test]
    fn workspace_render_reads_root_context_files_only() {
        let tmp = tempfile::tempdir().unwrap();
        crate::init::init(tmp.path()).unwrap();
        std::fs::write(tmp.path().join("CLAUDE.md"), "root rules").unwrap();
        std::fs::create_dir_all(tmp.path().join("sub")).unwrap();
        std::fs::write(tmp.path().join("sub/AGENTS.md"), "nested").unwrap();
        let ws = Workspace::at(tmp.path());
        let out = render_workspace(&ws, &Config::default(), true).unwrap();
        assert!(out.contains("<file path=\"CLAUDE.md\">"));
        assert!(!out.contains("nested"));
        assert!(out.contains("- Agent: Delegate a task to a subagent"));
    }
}
