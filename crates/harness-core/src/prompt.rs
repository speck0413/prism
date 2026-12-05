//! Rendering `.harness/prompts/system.md`.

use crate::config::Config;
use crate::workspace::Workspace;
use anyhow::{Context, Result};
use std::path::Path;

/// Placeholders of earlier templates; they now share the one `{{context}}` section.
const LEGACY: [&str; 3] = ["{{project_context}}", "{{skills}}", "{{memory}}"];

/// Everything the template placeholders are filled from.
pub struct PromptParts<'a> {
    pub tools: &'a [String],
    /// The rendered context section (inline rules and memory, then the manifest).
    pub context: &'a str,
    pub cwd: &'a Path,
}

/// Fill the placeholders in `template` and drop the blank lines empty sections leave behind.
pub fn render(template: &str, ctx: &PromptParts) -> String {
    let mut filled = template
        .replace("{{tools}}", &tools_block(ctx.tools))
        .replace("{{cwd}}", &ctx.cwd.display().to_string());
    // A template from before `{{context}}` still gets its context, at its first old placeholder.
    if !filled.contains("{{context}}") {
        if let Some(old) = LEGACY.iter().find(|p| filled.contains(**p)) {
            filled = filled.replacen(old, "{{context}}", 1);
        }
    }
    // A placeholder with nothing to show takes its whole line with it.
    let empty = |text: String, ph: &str| text.replace(&format!("{ph}\n"), "").replace(ph, "");
    for old in LEGACY {
        filled = empty(filled, old);
    }
    if ctx.context.is_empty() {
        filled = empty(filled, "{{context}}");
    }
    collapse_blank_lines(&filled.replace("{{context}}", ctx.context))
}

/// Load the template and workspace state, then render.
pub fn render_workspace(ws: &Workspace, config: &Config, has_agents: bool) -> Result<String> {
    let path = ws.system_prompt_path();
    let template =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let tools = config.effective_tools(has_agents);
    let context = crate::context::section(ws, config)?;
    let ctx = PromptParts {
        tools: &tools,
        context: &context,
        cwd: &ws.root,
    };
    Ok(render(&template, &ctx))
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

    const TEMPLATE: &str = include_str!("defaults/system.md");

    fn tools(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    fn parts<'a>(tools: &'a [String], context: &'a str) -> PromptParts<'a> {
        PromptParts {
            tools,
            context,
            cwd: Path::new("/w"),
        }
    }

    #[test]
    fn minimal_render_has_no_blank_runs_or_placeholders() {
        let t = tools(&["Read", "Bash"]);
        let out = render(TEMPLATE, &parts(&t, ""));
        assert!(out.contains("- Read: Read file contents\n- Bash: Execute bash commands"));
        assert!(out.ends_with("</rules>\n<cwd>/w</cwd>"), "{out}");
        assert!(!out.contains("{{"));
        assert!(!out.contains("\n\n\n"));
    }

    #[test]
    fn rules_carry_the_anti_sycophancy_lines() {
        let t = tools(&["Read"]);
        let out = render(TEMPLATE, &parts(&t, ""));
        for line in [
            "- Question the user's assumptions and say plainly when you disagree or know a better way.",
            "- Do not guess at unclear requirements: ask. When nobody can answer (unattended run), state the assumption you made.",
            "- Never claim something works unless you checked it.",
        ] {
            assert!(out.contains(line), "{line}");
        }
    }

    #[test]
    fn context_section_sits_between_rules_and_cwd() {
        let t = tools(&["Read"]);
        let out = render(TEMPLATE, &parts(&t, "<memory>\nx\n</memory>"));
        assert!(
            out.contains("</rules>\n<memory>\nx\n</memory>\n<cwd>/w</cwd>"),
            "{out}"
        );
    }

    #[test]
    fn an_old_template_still_gets_its_context_once() {
        let t = tools(&["Read"]);
        let old = "{{tools}}\n{{project_context}}\n{{skills}}\n{{memory}}\n{{cwd}}";
        let out = render(old, &parts(&t, "CTX"));
        assert_eq!(out.matches("CTX").count(), 1, "{out}");
        assert!(!out.contains("{{"));
    }

    #[test]
    fn workspace_render_inlines_small_rules_and_lists_the_rest() {
        let tmp = tempfile::tempdir().unwrap();
        crate::init::init(tmp.path()).unwrap();
        std::fs::write(tmp.path().join("CLAUDE.md"), "root rules").unwrap();
        std::fs::create_dir_all(tmp.path().join("sub")).unwrap();
        std::fs::write(tmp.path().join("sub/AGENTS.md"), "nested").unwrap();
        let ws = Workspace::at(tmp.path());
        let out = render_workspace(&ws, &Config::default(), true).unwrap();
        assert!(out.contains("<file path=\"CLAUDE.md\">\nroot rules"));
        assert!(!out.contains("nested"));
        assert!(out.contains("- Agent: Delegate a task to a subagent"));
        assert!(out.contains("- design:ui: "));
    }
}
