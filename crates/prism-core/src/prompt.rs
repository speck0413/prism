//! Rendering `.prism/prompts/system.md`.

use crate::config::Config;
use crate::workspace::Workspace;
use anyhow::{Context, Result};
use std::path::Path;

/// Placeholders of earlier templates; they now share the one `{{context}}` section.
const LEGACY: [&str; 3] = ["{{project_context}}", "{{skills}}", "{{memory}}"];

/// Everything the template placeholders are filled from.
pub struct PromptParts<'a> {
    pub tools: &'a [String],
    /// A line of wording per tool, from `prompts/messages.md` (see [`tool_notes`]).
    pub tool_notes: &'a std::collections::BTreeMap<String, String>,
    /// The rendered context section (inline rules and memory, then the manifest).
    pub context: &'a str,
    pub cwd: &'a Path,
    /// The workspace offers subagents: `{{#subagents}}...{{/subagents}}` blocks are kept.
    pub subagents: bool,
}

/// Fill the placeholders in `template` and drop the blank lines empty sections leave behind.
pub fn render(template: &str, ctx: &PromptParts) -> String {
    let template = &crate::text::lf(template);
    let has = |names: &[&str]| ctx.tools.iter().any(|t| names.contains(&t.as_str()));
    let mut filled = conditional(template, "subagents", ctx.subagents);
    filled = conditional(&filled, "tools", !ctx.tools.is_empty());
    filled = conditional(&filled, "bash", has(&["Bash"]));
    filled = filled
        .replace("{{tools}}", &tools_block(ctx.tools, ctx.tool_notes))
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
    let tools = config.effective_tools(has_agents);
    render_with(ws, &tools, has_agents)
}

/// Workspace-specific input. Own mode sends it on the first message, native mode appends it.
pub fn workspace_context(ws: &Workspace, config: &Config, lean: bool) -> Result<String> {
    let context = if lean {
        crate::context::section_inlining(ws, 0)?
    } else {
        crate::context::section(ws, config)?
    };
    let cwd = ws.root.display().to_string();
    let text = crate::templates::text(
        Some(ws),
        "claude-code-context",
        &[("context", &context), ("cwd", &cwd)],
    );
    Ok(text.trim().to_string())
}

/// The prompt of a chat turn: no subagents, and rules and memory left in the manifest instead of
/// inlined. It names no tools: a chat's tools change with its mode while a resumed session keeps
/// its first system prompt, so the mode's note says what the tools are (see `modes`).
pub fn render_lean(ws: &Workspace) -> Result<String> {
    render_with(ws, &[], false)
}

fn render_with(ws: &Workspace, tools: &[String], has_agents: bool) -> Result<String> {
    let path = ws.system_prompt_path();
    let template =
        crate::text::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let notes = tool_notes(Some(ws), tools);
    let ctx = PromptParts {
        tools,
        tool_notes: &notes,
        context: "",
        cwd: &ws.root,
        subagents: has_agents,
    };
    // Projects keep their installed templates across upgrades.
    let template = template
        .replace("<cwd>{{cwd}}</cwd>", "")
        .replace("{{cwd}}", "");
    Ok(render(&template, &ctx))
}

/// Keep the lines between `{{#name}}` and `{{/name}}` when `on`, else drop them; the marker lines
/// always go.
fn conditional(template: &str, name: &str, on: bool) -> String {
    let (open, close) = (format!("{{{{#{name}}}}}"), format!("{{{{/{name}}}}}"));
    let mut inside = false;
    let mut out = Vec::new();
    for line in template.lines() {
        match line.trim() {
            t if t == open => inside = true,
            t if t == close => inside = false,
            _ if inside && !on => {}
            _ => out.push(line),
        }
    }
    let mut text = out.join("\n");
    if template.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// What each tool is for, in the prompt's words: the `tool_<name>` lines of
/// `prompts/messages.md`. A tool with no line is listed by name alone.
pub fn tool_notes(
    ws: Option<&Workspace>,
    tools: &[String],
) -> std::collections::BTreeMap<String, String> {
    tools
        .iter()
        .map(|t| {
            (
                t.clone(),
                crate::templates::message(ws, &format!("tool_{t}"), &[]),
            )
        })
        .filter(|(_, note)| !note.is_empty())
        .collect()
}

fn tools_block(tools: &[String], notes: &std::collections::BTreeMap<String, String>) -> String {
    let line = |t: &String| match notes.get(t) {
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
        let notes: &'static _ = Box::leak(Box::new(tool_notes(None, tools)));
        PromptParts {
            tools,
            tool_notes: notes,
            context,
            cwd: Path::new("/w"),
            subagents: false,
        }
    }

    #[test]
    fn minimal_render_has_no_blank_runs_or_placeholders() {
        let t = tools(&["Read", "Bash"]);
        let out = render(TEMPLATE, &parts(&t, ""));
        assert!(out.contains("- Read: Read file contents\n- Bash: Execute bash commands"));
        assert!(out.ends_with("</rules>"), "{out}");
        assert!(!out.contains("{{"));
        assert!(!out.contains("\n\n\n"));
    }

    #[test]
    fn no_tools_drops_the_tools_section_and_tool_rules() {
        let none: Vec<String> = Vec::new();
        let out = render(TEMPLATE, &parts(&none, ""));
        assert!(
            !out.contains("<tools>") && !out.contains("</tools>"),
            "{out}"
        );
        assert!(!out.contains("bash") && !out.contains("$TMPDIR"), "{out}");
        assert!(out.contains("- Be concise"), "{out}");
        assert!(!out.contains("{{") && !out.contains("\n\n\n"), "{out}");
        let read = tools(&["Read"]);
        let out = render(TEMPLATE, &parts(&read, ""));
        assert!(out.contains("<tools>") && !out.contains("bash"), "{out}");
    }

    #[test]
    fn the_rules_name_the_scratch_dir_and_do_not_forbid_shell_redirects() {
        let t = tools(&["Read", "Bash"]);
        let out = render(TEMPLATE, &parts(&t, ""));
        assert!(out.contains("$TMPDIR"), "{out}");
        // $TMPDIR is often a short folder outside the project (see `tmp.rs`).
        assert!(!out.contains("inside the project"), "{out}");
        for word in ["heredoc", "redirect", "echo $?"] {
            assert!(!out.contains(word), "{word}: {out}");
        }
        let read = tools(&["Read"]);
        assert!(!render(TEMPLATE, &parts(&read, "")).contains("$TMPDIR"));
    }

    #[test]
    fn rules_carry_the_anti_sycophancy_lines() {
        let t = tools(&["Read"]);
        let out = render(TEMPLATE, &parts(&t, ""));
        for line in [
            "- Question the user's assumptions and say plainly when you disagree or know a better way.",
            "- Do not guess at unclear requirements: ask. If you made a choice nobody stated, add one line to your reply: `Assumed: <the choice>`.",
            "- Never claim something works unless you checked it.",
        ] {
            assert!(out.contains(line), "{line}");
        }
    }

    #[test]
    fn delegation_rules_render_only_with_subagents() {
        let t = tools(&["Read"]);
        let with = render(
            TEMPLATE,
            &PromptParts {
                subagents: true,
                ..parts(&t, "")
            },
        );
        let without = render(TEMPLATE, &parts(&t, ""));
        for line in [
            "- For larger work, split it into independent pieces and give each to a subagent with a self-contained brief (goal, files, checks to run).",
            "- Keep your own context for planning, coordinating and checking; do not read whole files a subagent can summarise.",
            "- Trust a subagent's report only after verifying the key claims.",
        ] {
            assert!(with.contains(&format!("{line}\n")), "{line}");
            assert!(!without.contains(line), "{line}");
        }
        assert!(with.contains("summarise.\n- Trust"));
        assert!(
            !without.contains("subagent") && !without.contains("{{"),
            "{without}"
        );
        assert!(!without.contains("\n\n\n"));
        assert!(with.find("- Trust").unwrap() < with.find("</rules>").unwrap());
    }

    #[test]
    fn default_system_omits_workspace_context() {
        let t = tools(&["Read"]);
        let out = render(TEMPLATE, &parts(&t, "<memory>\nx\n</memory>"));
        assert!(out.ends_with("</rules>"), "{out}");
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
        assert!(out.contains("- Agent: Delegate a task to a subagent"));
        let out = workspace_context(&ws, &Config::default(), false).unwrap();
        assert!(out.contains("<file path=\"CLAUDE.md\">\nroot rules"));
        assert!(!out.contains("nested"));
        assert!(
            !out.contains("design:ui"),
            "the guides are the owner pack's"
        );
    }
}
