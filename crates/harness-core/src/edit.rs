//! Small workspace edits a front end's Setup view needs and the CLI has no command for: removing
//! agents, skills, extensions and workflows, and listing and creating workflows.

use crate::workspace::{check_name, Workspace};
use anyhow::{bail, Context, Result};

/// Delete `.harness/agents/<name>.md`.
pub fn remove_agent(ws: &Workspace, name: &str) -> Result<()> {
    remove_file(
        ws.agents_dir().join(format!("{}.md", checked(name)?)),
        "agent",
        name,
    )
}

/// Delete the skill directory `.harness/skills/<name>/`.
pub fn remove_skill(ws: &Workspace, name: &str) -> Result<()> {
    let dir = ws.skills_dir().join(checked(name)?);
    if !dir.join("SKILL.md").is_file() {
        bail!("no skill named {name}");
    }
    std::fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))
}

/// Delete `.harness/extensions/<name>.js`.
pub fn remove_extension(ws: &Workspace, name: &str) -> Result<()> {
    remove_file(
        ws.extensions_dir().join(format!("{}.js", checked(name)?)),
        "extension",
        name,
    )
}

/// Delete `.harness/workflows/<name>.toml`.
pub fn remove_workflow(ws: &Workspace, name: &str) -> Result<()> {
    remove_file(
        ws.workflows_dir().join(format!("{}.toml", checked(name)?)),
        "workflow",
        name,
    )
}

/// The workflows of the workspace as `(name, description)`, sorted by name. A file that does not
/// parse is listed with its error as the description.
pub fn list_workflows(ws: &Workspace) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = std::fs::read_dir(ws.workflows_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let name = p.file_stem()?.to_string_lossy().into_owned();
            (p.extension()? == "toml").then_some((name, p))
        })
        .map(|(name, p)| {
            let text = std::fs::read_to_string(&p).unwrap_or_default();
            let desc = match toml::from_str::<crate::workflow::Workflow>(&text) {
                Ok(w) => w.description,
                Err(e) => format!("invalid: {}", e.message()),
            };
            (name, desc)
        })
        .collect();
    out.sort();
    out
}

/// Write a one-state workflow `<name>.toml` (the `worker` agent does the work); never overwrites.
pub fn new_workflow(ws: &Workspace, name: &str, description: &str) -> Result<std::path::PathBuf> {
    check_name(name)?;
    let path = ws.workflows_dir().join(format!("{name}.toml"));
    if path.exists() {
        bail!("workflow {name} already exists at {}", path.display());
    }
    let desc = description.replace('\\', "\\\\").replace('"', "\\\"");
    std::fs::create_dir_all(ws.workflows_dir())?;
    std::fs::write(
        &path,
        format!(
            "name = \"{name}\"\ndescription = \"{desc}\"\n\n[[state]]\nid = \"work\"\nkind = \"agent\"\nagent = \"worker\"\n"
        ),
    )?;
    Ok(path)
}

/// The names of the workflow files, sorted.
pub fn workflow_names(ws: &Workspace) -> Vec<String> {
    list_workflows(ws).into_iter().map(|(n, _)| n).collect()
}

/// Write `workflows/<to>.toml` as a copy of `<from>`; never overwrites.
pub fn copy_workflow(ws: &Workspace, from: &str, to: &str) -> Result<std::path::PathBuf> {
    check_name(from)?;
    check_name(to)?;
    let src = ws.workflows_dir().join(format!("{from}.toml"));
    let dst = ws.workflows_dir().join(format!("{to}.toml"));
    if dst.exists() {
        bail!("workflow {to} already exists");
    }
    let text =
        std::fs::read_to_string(&src).with_context(|| format!("no workflow named {from}"))?;
    std::fs::write(&dst, text)?;
    Ok(dst)
}

fn checked(name: &str) -> Result<&str> {
    check_name(name)?;
    Ok(name)
}

fn remove_file(path: std::path::PathBuf, what: &str, name: &str) -> Result<()> {
    if !path.is_file() {
        bail!("no {what} named {name}");
    }
    std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))
}

/// Set `[ui] show_models` in `.harness/harness.toml` (the toggle front ends offer in Setup).
pub fn set_show_models(ws: &Workspace, on: bool) -> Result<()> {
    set_toml_value(ws, "ui", "show_models", if on { "true" } else { "false" })
}

/// Set `[flow] tier`: the workflow tier the planner gives new tasks (`auto`, `quick`,
/// `standard`, `full`).
pub fn set_flow_tier(ws: &Workspace, tier: &str) -> Result<()> {
    if !crate::planner::TIERS.contains(&tier) {
        bail!(
            "the workflow is one of {}, not {tier:?}",
            crate::planner::TIERS.join(", ")
        );
    }
    set_toml_value(ws, "flow", "tier", &format!("\"{tier}\""))
}

/// Set `[sandbox] enabled`.
pub fn set_sandbox(ws: &Workspace, on: bool) -> Result<()> {
    set_toml_value(ws, "sandbox", "enabled", if on { "true" } else { "false" })
}

/// Set `[permissions] policy` (`open` or `narrow`).
pub fn set_policy(ws: &Workspace, policy: &str) -> Result<()> {
    if !matches!(policy, "open" | "narrow") {
        bail!("the command policy is open or narrow, not {policy:?}");
    }
    set_toml_value(ws, "permissions", "policy", &format!("\"{policy}\""))
}

/// Set the top-level `model` (`auto`, a family or an id).
pub fn set_model(ws: &Workspace, model: &str) -> Result<()> {
    if model.trim().is_empty() || model.contains(['"', '\n', '\\']) {
        bail!("{model:?} is not a model setting");
    }
    set_toml_value(ws, "", "model", &format!("\"{}\"", model.trim()))
}

fn set_toml_value(ws: &Workspace, table: &str, key: &str, value: &str) -> Result<()> {
    let path = ws.config_path();
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    std::fs::write(&path, with_value(&text, table, key, value))
        .with_context(|| format!("writing {}", path.display()))
}

/// `text` with `key = value` set under `[table]` (`""`: the top level): the key's line is
/// rewritten in place (its comment kept), or added at the end of the table, or the table is
/// appended.
fn with_value(text: &str, table: &str, key: &str, value: &str) -> String {
    let header = format!("[{table}]");
    let mut out: Vec<String> = Vec::new();
    let (mut inside, mut done, mut seen) = (table.is_empty(), false, table.is_empty());
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            if inside && !done {
                out.push(format!("{key} = {value}"));
                done = true;
            }
            inside = !table.is_empty() && t.split('#').next().unwrap_or("").trim() == header;
            seen |= inside;
        } else if inside && !done && t.split('=').next().map(str::trim) == Some(key) {
            let comment = line.find('#').map(|i| format!(" {}", &line[i..]));
            out.push(format!("{key} = {value}{}", comment.unwrap_or_default()));
            done = true;
            continue;
        }
        out.push(line.to_string());
    }
    if !done {
        if !seen {
            out.push(String::new());
            out.push(header);
        }
        out.push(format!("{key} = {value}"));
    }
    out.join("\n") + "\n"
}

#[cfg(test)]
fn with_show_models(text: &str, on: bool) -> String {
    with_value(text, "ui", "show_models", if on { "true" } else { "false" })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> (tempfile::TempDir, Workspace) {
        let d = tempfile::tempdir().unwrap();
        crate::init::init(d.path()).unwrap();
        let ws = Workspace::find(d.path()).unwrap();
        (d, ws)
    }

    #[test]
    fn the_sandbox_and_the_policy_are_set_in_place() {
        let (_d, ws) = ws();
        set_sandbox(&ws, false).unwrap();
        set_policy(&ws, "narrow").unwrap();
        let c = crate::config::Config::load(&ws).unwrap();
        assert!(!c.sandbox.enabled);
        assert_eq!(c.permissions.policy, "narrow");
        assert!(c.permissions.deny.len() > 5, "the deny list is kept");
        assert!(set_policy(&ws, "wide").is_err());
        set_sandbox(&ws, true).unwrap();
        assert!(crate::config::Config::load(&ws).unwrap().sandbox.enabled);
    }

    #[test]
    fn removes_agents_skills_and_extensions_and_refuses_unknown_or_unsafe_names() {
        let (_d, ws) = ws();
        crate::agents::new_agent(&ws, "scout", "looks", None, &[]).unwrap();
        crate::skills::new_skill(&ws, "review", "reviews").unwrap();
        crate::ext::new_extension(&ws, "hello").unwrap();
        remove_agent(&ws, "scout").unwrap();
        remove_skill(&ws, "review").unwrap();
        remove_extension(&ws, "hello").unwrap();
        assert!(crate::agents::list(&ws)
            .unwrap()
            .iter()
            .all(|a| a.name != "scout"));
        assert!(crate::skills::list(&ws).unwrap().is_empty());
        assert!(!ws.extensions_dir().join("hello.js").exists());
        assert!(remove_agent(&ws, "scout").is_err());
        assert!(remove_skill(&ws, "../x").is_err());
    }

    #[test]
    fn workflows_are_copied_and_named() {
        let (_d, ws) = ws();
        assert!(workflow_names(&ws).contains(&"standard".to_string()));
        copy_workflow(&ws, "standard", "mine").unwrap();
        assert!(workflow_names(&ws).contains(&"mine".to_string()));
        assert!(copy_workflow(&ws, "standard", "mine").is_err());
        assert!(copy_workflow(&ws, "nope", "x").is_err());
        assert!(copy_workflow(&ws, "standard", "../evil").is_err());
    }

    #[test]
    fn workflows_are_listed_created_and_removed() {
        let (_d, ws) = ws();
        assert!(list_workflows(&ws).iter().any(|(n, _)| n == "standard"));
        new_workflow(&ws, "mine", "one step \"only\"").unwrap();
        assert!(new_workflow(&ws, "mine", "").is_err());
        let all = list_workflows(&ws);
        assert!(all.contains(&("mine".to_string(), "one step \"only\"".to_string())));
        assert!(crate::workflow::load(&ws, "mine", &[]).is_ok());
        remove_workflow(&ws, "mine").unwrap();
        assert!(list_workflows(&ws).iter().all(|(n, _)| n != "mine"));
    }
}

#[cfg(test)]
mod show_models_tests {
    use super::with_show_models;

    #[test]
    fn rewrites_adds_and_appends() {
        let a = "[ui]\nshow_models = false   # hide\n\n[council]\nx = 1\n";
        assert_eq!(
            with_show_models(a, true),
            "[ui]\nshow_models = true # hide\n\n[council]\nx = 1\n"
        );
        let b = "[ui]\n\n[council]\nx = 1\n";
        assert!(with_show_models(b, true).contains("show_models = true\n[council]"));
        let c = "model = \"auto\"\n";
        assert_eq!(
            with_show_models(c, true),
            "model = \"auto\"\n\n[ui]\nshow_models = true\n"
        );
        let d = "[ui]\n";
        assert_eq!(with_show_models(d, false), "[ui]\nshow_models = false\n");
        let e = "model = \"auto\" # picks\n\n[ui]\n";
        assert_eq!(
            super::with_value(e, "", "model", "\"sonnet\""),
            "model = \"sonnet\" # picks\n\n[ui]\n"
        );
        assert_eq!(
            super::with_value("[ui]\n", "flow", "tier", "\"full\""),
            "[ui]\n\n[flow]\ntier = \"full\"\n"
        );
        assert_eq!(
            super::with_value(
                "a = 1\n[flow]\ntier = \"auto\"\n[x]\n",
                "flow",
                "tier",
                "\"quick\""
            ),
            "a = 1\n[flow]\ntier = \"quick\"\n[x]\n"
        );
    }
}
