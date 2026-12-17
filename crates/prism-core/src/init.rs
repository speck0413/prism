//! `prism init`: write the default `.prism/` tree, never overwriting existing files.

use crate::workspace::Workspace;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

const CONFIG: &str = include_str!("defaults/prism.toml");
pub(crate) const SYSTEM: &str = include_str!("defaults/system.md");
/// Whether `name` is one of the helpers `prism init` writes (they keep runs and the council
/// working, so the windows offer no Remove for them).
pub fn is_builtin_agent(name: &str) -> bool {
    AGENTS.iter().chain(&OWNER_AGENTS).any(|(n, _)| *n == name)
}

/// The council's agents: written only while the owner pack is on.
pub(crate) const OWNER_AGENTS: [(&str, &str); 3] = [
    (
        "council-economist",
        include_str!("defaults/owner/agents/council-economist.md"),
    ),
    (
        "council-skeptic",
        include_str!("defaults/owner/agents/council-skeptic.md"),
    ),
    (
        "council-chair",
        include_str!("defaults/owner/agents/council-chair.md"),
    ),
];

pub(crate) const AGENTS: [(&str, &str); 3] = [
    ("run", include_str!("defaults/agents/run.md")),
    ("worker", include_str!("defaults/agents/worker.md")),
    ("explorer", include_str!("defaults/agents/explorer.md")),
];
const MCP: &str = "{\"mcpServers\":{}}\n";
/// `.prism/.gitignore`: nothing of Prism's folder goes to git but this file itself. Chats,
/// uploads, runs, memory, prompts and settings all stay on this computer (owner, 2026-12-17: "as
/// much as possible out of GitHub"). No Prism feature reads `.prism/` from git: checkpoints keep
/// the gate files in memory and builds never commit `.prism/`.
pub const GITIGNORE: &str = "# Prism's own folder stays out of git: chats, uploads, runs, memory and settings.\n*\n!.gitignore\n";
const EMPTY_DIRS: [&str; 3] = ["skills", "agents", "retros"];

/// Create the `.prism/` tree under `root`; returns the paths that were newly created.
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
    created.extend(crate::templates::write_defaults(&ws)?);
    let owner = crate::templates::owner_pack(&ws);
    make_dir(&ws.design_dir(), &mut created)?;
    if owner {
        for (name, text) in crate::context::design_defaults() {
            write_new(
                &ws.design_dir().join(format!("{name}.md")),
                text,
                &mut created,
            )?;
        }
    }
    let owner_agents: &[(&str, &str)] = if owner { &OWNER_AGENTS } else { &[] };
    for (name, text) in AGENTS.iter().chain(owner_agents) {
        write_new(
            &ws.agents_dir().join(format!("{name}.md")),
            text,
            &mut created,
        )?;
    }
    Ok(created)
}

/// Give a set-up folder that has no `.prism/.gitignore` the default one (once, quietly). A
/// `.gitignore` already there is the person's and is never changed; nor is anything done when
/// git already tracks files under `.prism/` (Prism never touches the person's index). True when
/// the file was written.
pub fn ensure_gitignore(ws: &Workspace) -> Result<bool> {
    let file = ws.dir().join(".gitignore");
    if !ws.dir().is_dir() || file.symlink_metadata().is_ok() || prism_tracked(&ws.root) {
        return Ok(false);
    }
    std::fs::write(&file, GITIGNORE).with_context(|| format!("writing {}", file.display()))?;
    Ok(true)
}

/// Whether git tracks anything under `root/.prism` (false when `root` is not in a repository or
/// git is missing). Asked once per folder per process.
fn prism_tracked(root: &Path) -> bool {
    use std::sync::Mutex;
    static SEEN: Mutex<Vec<(PathBuf, bool)>> = Mutex::new(Vec::new());
    if let Some((_, t)) = SEEN.lock().unwrap().iter().find(|(p, _)| p == root) {
        return *t;
    }
    let tracked = std::process::Command::new("git")
        .args(["ls-files", "-z", "--", ".prism"])
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success() && !o.stdout.is_empty());
    SEEN.lock().unwrap().push((root.to_path_buf(), tracked));
    tracked
}

/// Make sure `.prism/.gitignore` of an existing workspace ignores `entry` (a line such as
/// `uploads/`); an older workspace gets it the first time it is needed. A file that ignores
/// everything (`*`) already does.
pub fn ensure_ignored(ws: &Workspace, entry: &str) -> Result<()> {
    let file = ws.dir().join(".gitignore");
    ensure_gitignore(ws)?;
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    if text.lines().any(|l| l.trim() == entry || l.trim() == "*") {
        return Ok(());
    }
    let mut text = text;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(entry);
    text.push('\n');
    std::fs::write(&file, text)?;
    Ok(())
}

/// The default config with `[checks]` that fit the project in `root`. A folder with no sign of a
/// project keeps the Playwright defaults, which the user then edits.
fn config_for(root: &Path) -> String {
    let mut text = checks_for(root);
    // The check runs are judged by, found from the files (no model); the person confirms it in
    // Check setup or edits it here.
    if let Some(f) = crate::check::detect(root) {
        text = text
            .lines()
            .map(|l| {
                if l.starts_with("cmd = \"\"") {
                    l.replacen("cmd = \"\"", &format!("cmd = \"{}\"", f.cmd), 1)
                } else if l.starts_with("kind = \"run\"") {
                    l.replacen(
                        "kind = \"run\"",
                        &format!("kind = \"{}\"", f.kind.word()),
                        1,
                    )
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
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
            "test/** tests/** **/*.test.* **/*.spec.*",
        ])
    } else if has("pyproject.toml")
        || has("pytest.ini")
        || has("requirements.txt")
        || has("setup.py")
    {
        Some([
            "pytest",
            "pytest --collect-only -q",
            "tests/** test/** **/test_*.py **/*_test.py",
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

    #[test]
    fn init_saves_the_check_it_found_and_its_kind() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("Makefile"), "sim:\n\tiverilog top.sv\n").unwrap();
        init(d.path()).unwrap();
        let cfg = crate::config::Config::load(&Workspace::at(d.path())).unwrap();
        assert_eq!(
            (cfg.check.cmd.as_str(), cfg.check.kind.as_str()),
            ("make sim", "run")
        );
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("playwright.config.ts"), "").unwrap();
        init(d.path()).unwrap();
        let cfg = crate::config::Config::load(&Workspace::at(d.path())).unwrap();
        assert_eq!(cfg.check.kind, "e2e");
    }

    use super::*;

    #[test]
    fn an_existing_projects_own_test_folders_are_frozen_for_a_build() {
        // The tests a project already has may not change while a plan is built (a card adds its
        // own files): `test/` and `tests/` are named for each language's usual layouts.
        for (file, text, path, frozen) in [
            (
                "pyproject.toml",
                "[tool.pytest]\n",
                "test/test_output.py",
                true,
            ),
            ("setup.py", "", "tests/test_a.py", true),
            (
                "package.json",
                "{\"scripts\":{\"test\":\"mocha\"}}",
                "test/slugify.js",
                true,
            ),
            (
                "package.json",
                "{\"scripts\":{\"test\":\"mocha\"}}",
                "src/a.spec.js",
                true,
            ),
            ("Cargo.toml", "[package]\n", "tests/all/counts.rs", true),
            ("Cargo.toml", "[package]\n", "src/table.rs", false),
        ] {
            let d = tempfile::tempdir().unwrap();
            std::fs::write(d.path().join(file), text).unwrap();
            init(d.path()).unwrap();
            let cfg = crate::config::Config::load(&Workspace::at(d.path())).unwrap();
            let glob = cfg.checks.get("test_glob").cloned().unwrap_or_default();
            let hit = glob
                .split_whitespace()
                .any(|g| crate::trust::glob_match(g, path));
            assert_eq!(hit, frozen, "{file} {path}: {glob}");
        }
    }

    fn git(root: &Path, args: &[&str]) -> String {
        let o = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}: {o:?}");
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    #[test]
    fn nothing_of_prism_reaches_git_but_its_own_gitignore() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        git(root, &["init", "-q"]);
        init(root).unwrap();
        for f in [
            "chats/c1/index.json",
            "uploads/a/b.png",
            "memory.md",
            "runs/x.log",
            "tmp/t",
        ] {
            let p = root.join(".prism").join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        }
        let status = git(root, &["status", "--porcelain", "--untracked-files=all"]);
        assert_eq!(status.trim(), "?? .prism/.gitignore", "{status}");
    }

    #[test]
    fn an_older_prism_folder_gets_the_gitignore_once_and_a_persons_own_is_kept() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::at(d.path());
        assert!(!ensure_gitignore(&ws).unwrap(), "no .prism/: nothing");
        std::fs::create_dir(ws.dir()).unwrap();
        assert!(ensure_gitignore(&ws).unwrap());
        assert_eq!(
            std::fs::read_to_string(ws.dir().join(".gitignore")).unwrap(),
            GITIGNORE
        );
        std::fs::write(ws.dir().join(".gitignore"), "mine/\n").unwrap();
        assert!(!ensure_gitignore(&ws).unwrap());
        assert_eq!(
            std::fs::read_to_string(ws.dir().join(".gitignore")).unwrap(),
            "mine/\n"
        );
        // Files under .prism/ that git already tracks: nothing is done automatically.
        let t = tempfile::tempdir().unwrap();
        git(t.path(), &["init", "-q"]);
        std::fs::create_dir(t.path().join(".prism")).unwrap();
        std::fs::write(t.path().join(".prism/prism.toml"), "").unwrap();
        git(t.path(), &["add", ".prism/prism.toml"]);
        let tws = Workspace::at(t.path());
        assert!(!ensure_gitignore(&tws).unwrap());
        assert!(!tws.dir().join(".gitignore").exists());
    }

    #[test]
    fn creates_the_tree() {
        let tmp = tempfile::tempdir().unwrap();
        init(tmp.path()).unwrap();
        let h = tmp.path().join(".prism");
        for d in ["skills", "agents", "retros", "prompts"] {
            assert!(h.join(d).is_dir(), "{d}");
        }
        assert_eq!(
            std::fs::read_to_string(h.join(".gitignore")).unwrap(),
            GITIGNORE
        );
        assert_eq!(
            std::fs::read_to_string(h.join("mcp.json")).unwrap().trim(),
            "{\"mcpServers\":{}}"
        );
        let system = std::fs::read_to_string(h.join("prompts/system.md")).unwrap();
        assert!(!system.contains("{{context}}") && !system.contains("{{cwd}}"));
        assert!(std::fs::read_to_string(h.join("prism.toml"))
            .unwrap()
            .contains("permission_mode"));
    }

    #[test]
    fn the_owner_pack_is_written_only_when_it_is_on_and_the_dead_prompts_are_gone() {
        let off = tempfile::tempdir().unwrap();
        init(off.path()).unwrap();
        let h = off.path().join(".prism");
        for f in [
            "design/ui.md",
            "design/ui-card.md",
            "prompts/council-chair.md",
            "prompts/owner-rules.md",
            "agents/council-chair.md",
            "prompts/company/README.md",
        ] {
            assert!(!h.join(f).exists(), "{f}");
        }
        assert!(h.join("prompts/review.md").exists());
        let on = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(on.path().join(".prism")).unwrap();
        std::fs::write(
            on.path().join(".prism/prism.toml"),
            "[packs]\nowner = true\n",
        )
        .unwrap();
        init(on.path()).unwrap();
        let h = on.path().join(".prism");
        for f in [
            "design/ui.md",
            "prompts/council-chair.md",
            "prompts/owner-rules.md",
            "agents/council-chair.md",
        ] {
            assert!(h.join(f).exists(), "{f}");
        }
        assert!(!h.join("design/ui-card.md").exists());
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
            let cfg = std::fs::read_to_string(tmp.path().join(".prism/prism.toml")).unwrap();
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
        let cfg = std::fs::read_to_string(tmp.path().join(".prism/prism.toml")).unwrap();
        assert!(cfg.contains("e2e = \"npx playwright test\""), "{cfg}");
    }

    #[test]
    fn never_overwrites_existing_files() {
        let tmp = tempfile::tempdir().unwrap();
        init(tmp.path()).unwrap();
        let cfg = tmp.path().join(".prism/prism.toml");
        std::fs::write(&cfg, "model = \"opus\"\n").unwrap();
        let created = init(tmp.path()).unwrap();
        assert!(created.is_empty());
        assert_eq!(std::fs::read_to_string(cfg).unwrap(), "model = \"opus\"\n");
    }
}
