//! `harness init`: write the default `.harness/` tree, never overwriting existing files.

use crate::workspace::Workspace;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

const CONFIG: &str = include_str!("defaults/harness.toml");
const SYSTEM: &str = include_str!("defaults/system.md");
const WORKFLOWS: [(&str, &str); 7] = [
    ("quick", include_str!("defaults/workflows/quick.toml")),
    ("standard", include_str!("defaults/workflows/standard.toml")),
    ("full", include_str!("defaults/workflows/full.toml")),
    ("tdd", include_str!("defaults/workflows/tdd.toml")),
    ("single", include_str!("defaults/workflows/single.toml")),
    ("lead", include_str!("defaults/workflows/lead.toml")),
    (
        "orchestrated",
        include_str!("defaults/workflows/orchestrated.toml"),
    ),
];
pub(crate) const AGENTS: [(&str, &str); 16] = [
    ("planner", include_str!("defaults/agents/planner.md")),
    ("tdd-red", include_str!("defaults/agents/tdd-red.md")),
    (
        "implementer",
        include_str!("defaults/agents/implementer.md"),
    ),
    ("red-team", include_str!("defaults/agents/red-team.md")),
    (
        "milestone-red-team",
        include_str!("defaults/agents/milestone-red-team.md"),
    ),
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
    ("worker", include_str!("defaults/agents/worker.md")),
    ("explorer", include_str!("defaults/agents/explorer.md")),
    ("single", include_str!("defaults/agents/single.md")),
    ("lead", include_str!("defaults/agents/lead.md")),
    (
        "orchestrator",
        include_str!("defaults/agents/orchestrator.md"),
    ),
    ("builder", include_str!("defaults/agents/builder.md")),
    ("e2e-tester", include_str!("defaults/agents/e2e-tester.md")),
    (
        "ui-reviewer",
        include_str!("defaults/agents/ui-reviewer.md"),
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
    write_new(&ws.config_path(), &config_for(root), &mut created)?;
    write_new(&ws.system_prompt_path(), SYSTEM, &mut created)?;
    write_new(&ws.mcp_path(), MCP, &mut created)?;
    write_new(&ws.dir().join(".gitignore"), GITIGNORE, &mut created)?;
    for (name, text) in WORKFLOWS {
        write_new(
            &ws.workflows_dir().join(format!("{name}.toml")),
            text,
            &mut created,
        )?;
    }
    created.extend(crate::templates::write_defaults(&ws)?);
    make_dir(&ws.design_dir(), &mut created)?;
    for (name, text) in crate::context::design_defaults() {
        write_new(
            &ws.design_dir().join(format!("{name}.md")),
            text,
            &mut created,
        )?;
    }
    for (name, text) in AGENTS {
        write_new(
            &ws.agents_dir().join(format!("{name}.md")),
            text,
            &mut created,
        )?;
    }
    Ok(created)
}

/// The default config with `[checks]` that fit the project in `root`. A folder with no sign of a
/// project keeps the Playwright defaults, which the user then edits.
fn config_for(root: &Path) -> String {
    let mut text = checks_for(root);
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&format!(
        "\n[design]                       # what UI the project builds: web | web-react | egui | none (found by init; change it freely)\nui = \"{}\"\n",
        detect_ui(root)
    ));
    text
}

/// The kind of UI the project in `root` builds: `web-react` (package.json names react), `web`
/// (vue or svelte, or `.html` files), `egui` (Cargo.toml names egui or eframe) or `none`.
pub fn detect_ui(root: &Path) -> &'static str {
    let read = |f: &str| std::fs::read_to_string(root.join(f)).unwrap_or_default();
    let pkg = read("package.json");
    let dep =
        |name: &str| pkg.contains(&format!("\"{name}\"")) || pkg.contains(&format!("\"@{name}/"));
    if dep("react") {
        return "web-react";
    }
    if dep("vue") || dep("svelte") {
        return "web";
    }
    let cargo = read("Cargo.toml");
    if cargo.contains("egui") || cargo.contains("eframe") {
        return "egui";
    }
    let has_html = |dir: &Path| {
        std::fs::read_dir(dir).is_ok_and(|d| {
            d.filter_map(|e| e.ok())
                .any(|e| e.path().extension().is_some_and(|x| x == "html"))
        })
    };
    let html = has_html(root)
        || ["public", "src", "static", "web", "app", "ui"]
            .iter()
            .any(|d| has_html(&root.join(d)));
    if html {
        "web"
    } else {
        "none"
    }
}

/// The default config with `[checks]` that fit the project.
fn checks_for(root: &Path) -> String {
    let has = |f: &str| root.join(f).exists();
    let playwright = has("playwright.config.ts")
        || has("playwright.config.js")
        || std::fs::read_to_string(root.join("package.json"))
            .is_ok_and(|t| t.contains("playwright"));
    let fit: Option<[&str; 3]> = if playwright {
        None
    } else if has("Cargo.toml") {
        Some(["cargo test", "cargo test -- --list", "tests/**"])
    } else if has("package.json") {
        Some([
            "npm test",
            "npm test -- --listTests",
            "test/** tests/** **/*.test.*",
        ])
    } else if has("pyproject.toml") || has("pytest.ini") || has("requirements.txt") {
        Some([
            "pytest",
            "pytest --collect-only -q",
            "tests/** **/test_*.py",
        ])
    } else {
        None
    };
    let web = fit.is_none() || has("package.json");
    let Some([e2e, list, glob]) = fit else {
        return CONFIG.to_string();
    };
    CONFIG
        .lines()
        .filter(|l| web || !l.starts_with("ui = "))
        .map(|l| {
            if l.starts_with("e2e = ") {
                format!("e2e = \"{e2e}\"")
            } else if l.starts_with("e2e_list = ") {
                format!("e2e_list = \"{list}\"")
            } else if l.starts_with("test_glob = ") {
                format!("test_glob = \"{glob}\"")
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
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
        assert!(system.contains("{{context}}"));
        assert!(std::fs::read_to_string(h.join("harness.toml"))
            .unwrap()
            .contains("permission_mode"));
    }

    #[test]
    fn default_subagents_are_offered_and_short() {
        let tmp = tempfile::tempdir().unwrap();
        init(tmp.path()).unwrap();
        let ws = Workspace::at(tmp.path());
        let agents = crate::agents::list(&ws).unwrap();
        let subs: Vec<_> = agents.iter().filter(|a| a.subagent).collect();
        let names: Vec<&str> = subs.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["explorer", "worker"]);
        let worker = subs.iter().find(|a| a.name == "worker").unwrap();
        assert_eq!(worker.model.as_deref(), Some("sonnet"));
        assert_eq!(
            worker.tools.as_ref().unwrap().join(","),
            "Read,Edit,Write,Bash"
        );
        let explorer = subs.iter().find(|a| a.name == "explorer").unwrap();
        assert_eq!(explorer.model.as_deref(), Some("haiku"));
        assert_eq!(explorer.tools.as_ref().unwrap().join(","), "Read,Bash");
        for a in subs {
            assert!(!a.description.is_empty());
            assert!(a.prompt.lines().count() <= 5, "{}", a.name);
            assert!(!a.prompt.contains("SIGNAL"), "{}", a.name);
        }
    }

    #[test]
    fn checks_follow_the_project_found() {
        for (file, e2e) in [
            ("Cargo.toml", "cargo test"),
            ("package.json", "npm test"),
            ("pyproject.toml", "pytest"),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            std::fs::write(tmp.path().join(file), "").unwrap();
            init(tmp.path()).unwrap();
            let cfg = std::fs::read_to_string(tmp.path().join(".harness/harness.toml")).unwrap();
            assert!(cfg.contains(&format!("e2e = \"{e2e}\"")), "{file}: {cfg}");
            crate::config::Config::parse(&cfg).unwrap();
        }
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("package.json"),
            "{\"devDependencies\":{\"@playwright/test\":\"1\"}}",
        )
        .unwrap();
        init(tmp.path()).unwrap();
        let cfg = std::fs::read_to_string(tmp.path().join(".harness/harness.toml")).unwrap();
        assert!(cfg.contains("e2e = \"npx playwright test\""), "{cfg}");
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
