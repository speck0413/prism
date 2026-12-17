//! Small workspace edits a front end's Setup view needs and the CLI has no command for: removing
//! agents, skills, extensions and workflows, and listing and creating workflows.

use crate::workspace::{check_name, Workspace};
use anyhow::{bail, Context, Result};

/// Delete `.prism/agents/<name>.md`.
pub fn remove_agent(ws: &Workspace, name: &str) -> Result<()> {
    remove_file(
        ws.agents_dir().join(format!("{}.md", checked(name)?)),
        "agent",
        name,
    )
}

/// Delete the skill directory `.prism/skills/<name>/`.
pub fn remove_skill(ws: &Workspace, name: &str) -> Result<()> {
    let dir = ws.skills_dir().join(checked(name)?);
    if !dir.join("SKILL.md").is_file() {
        bail!("no skill named {name}");
    }
    std::fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))
}

/// Delete `.prism/extensions/<name>.js`.
pub fn remove_extension(ws: &Workspace, name: &str) -> Result<()> {
    remove_file(
        ws.extensions_dir().join(format!("{}.js", checked(name)?)),
        "extension",
        name,
    )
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

/// Set `[ui] show_models` in `.prism/prism.toml` (the toggle front ends offer in Setup).
pub fn set_show_models(ws: &Workspace, on: bool) -> Result<()> {
    set_toml_value(ws, "ui", "show_models", if on { "true" } else { "false" })
}

/// Set `[sandbox] enabled`.
pub fn set_sandbox(ws: &Workspace, on: bool) -> Result<()> {
    set_toml_value(ws, "sandbox", "enabled", if on { "true" } else { "false" })
}

/// Set the folders the sandbox lets the agent write to for this workspace
/// (`[sandbox] folders`), as one TOML array on one line.
pub fn set_sandbox_folders(ws: &Workspace, folders: &[std::path::PathBuf]) -> Result<()> {
    let items: Vec<String> = folders
        .iter()
        .map(|p| toml::Value::String(p.display().to_string()).to_string())
        .collect();
    if items.iter().any(|i| i.contains('\n') || i.contains('#')) {
        bail!("a folder name with a line break or # cannot be saved");
    }
    set_toml_value(ws, "sandbox", "folders", &format!("[{}]", items.join(", ")))
}

/// Set `[models.<name>] profile`: the folder that model's backend keeps its settings and sign-in
/// in (empty: its own default). The entry must exist; the sandbox lets the backend write there.
/// Saved in the user's settings file, since a project may not set it.
pub fn set_model_profile(ws: &Workspace, name: &str, folder: &str) -> Result<()> {
    let folder = folder.trim();
    checked(name)?;
    if folder.contains(['\n', '\r']) || folder.contains('#') {
        bail!("a folder name with a line break or # cannot be saved");
    }
    let edit = crate::userprefs::UserEdit::begin()?;
    let has_entry = crate::config::Config::load(ws)?
        .models
        .entries
        .contains_key(name);
    if !has_entry {
        bail!("there is no model called {name}");
    }
    let value = toml::Value::String(folder.to_string()).to_string();
    // A sign-in folder is the user's own, so it is saved in the user's settings file.
    let after = with_value(&edit.before, &format!("models.{name}"), "profile", &value);
    after.parse::<toml::Value>()?;
    edit.commit(&after)
}

/// Set the check runs are judged by (`[check] cmd`; the kind stays).
pub fn set_check(ws: &Workspace, cmd: &str) -> Result<()> {
    if cmd.trim().is_empty() || cmd.contains(['"', '\n', '\\']) {
        bail!("{cmd:?} is not a check command");
    }
    set_toml_value(ws, "check", "cmd", &format!("\"{}\"", cmd.trim()))
}

/// Set the top-level `model` (`auto`, a family or an id).
pub fn set_model(ws: &Workspace, model: &str) -> Result<()> {
    if model.trim().is_empty() || model.contains(['"', '\n', '\\']) {
        bail!("{model:?} is not a model setting");
    }
    set_toml_value(ws, "", "model", &format!("\"{}\"", model.trim()))
}

/// What a setting may be set to, for [`set_choice`]: any of `words`, or (when `empty`) nothing.
pub struct Choice<'a> {
    pub table: &'a str,
    pub key: &'a str,
    pub empty: bool,
}

/// Set a word in `prism.toml` (`[route] medium`, `[chat] effort`, ...): the line is rewritten in
/// place with its comment kept. A setting that leaves `prism.toml` unreadable (a model that does
/// not exist) is taken back and refused, so a mistake here never breaks the app.
pub fn set_choice(ws: &Workspace, c: &Choice, word: &str) -> Result<()> {
    let word = word.trim();
    if word.contains(['"', '\n', '\r', '\\', '#']) || (word.is_empty() && !c.empty) {
        bail!("{word:?} is not a choice for {}", c.key);
    }
    // A model size is yours across projects: it goes to your settings file, unless this
    // project's prism.toml sets it (then the project's value is the one to change).
    let project = ws.config_path();
    if c.table == "route"
        && !has_value(
            &crate::statefile::read_text(&project)?.unwrap_or_default(),
            c.table,
            c.key,
        )
    {
        let edit = crate::userprefs::UserEdit::begin()?;
        let after = with_value(&edit.before, c.table, c.key, &format!("\"{word}\""));
        return edit.commit_checked(&after, |temp| {
            let (text, _) = crate::userprefs::layered_at(Some(ws), temp, &project)?;
            crate::config::Config::parse(&text)
                .with_context(|| format!("{word:?} is not a choice for {}", c.key))?;
            Ok(())
        });
    }
    edit_project(ws, true, |before| {
        Ok(with_value(before, c.table, c.key, &format!("\"{word}\"")))
    })
    .map_err(|e| {
        if crate::statefile::unreadable(&e).is_some() {
            e
        } else {
            e.context(format!("{word:?} is not a choice for {}", c.key))
        }
    })
}

/// Change the project's `prism.toml` under its lock: `change` gets the text and gives the new
/// text, which is written whole (a full disk never cuts the file short). A file that cannot be
/// read, or is not UTF-8 text, is an error and is never replaced. With `check`, a change that
/// leaves the settings unreadable is taken back and is an error.
fn edit_project(
    ws: &Workspace,
    check: bool,
    change: impl FnOnce(&str) -> Result<String>,
) -> Result<()> {
    use crate::statefile;
    let path = ws.config_path();
    statefile::locked_in_project(ws, &path, || {
        let before = statefile::read_text(&path)?.unwrap_or_default();
        let after = change(&before)?;
        statefile::write(&path, after.as_bytes())?;
        if check {
            if let Err(e) = crate::config::Config::load(ws) {
                statefile::write(&path, before.as_bytes())?;
                return Err(e);
            }
        }
        Ok(())
    })
}

/// Set `[escalate] auto`.
pub fn set_escalate_auto(ws: &Workspace, on: bool) -> Result<()> {
    set_toml_value(ws, "escalate", "auto", if on { "true" } else { "false" })
}

fn set_toml_value(ws: &Workspace, table: &str, key: &str, value: &str) -> Result<()> {
    edit_project(ws, false, |text| Ok(with_value(text, table, key, value)))
}

/// `text` with `key = value` set under `[table]` (`""`: the top level): the key's line is
/// rewritten in place (its comment kept), or added at the end of the table, or the table is
/// appended.
/// Whether `text` sets `key` under `[table]`.
fn has_value(text: &str, table: &str, key: &str) -> bool {
    let header = format!("[{table}]");
    let mut inside = table.is_empty();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            inside = t.split('#').next().unwrap_or("").trim() == header;
        } else if inside && t.split('=').next().map(str::trim) == Some(key) {
            return true;
        }
    }
    false
}

/// `text` with `[table] key = value` set: the line rewritten in place (its comment kept), else
/// added to the table, else the table added at the end.
pub fn with_value(text: &str, table: &str, key: &str, value: &str) -> String {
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

    /// Two models of the user's own, in a user settings file inside `dir`.
    fn user_models(dir: &std::path::Path) {
        let prefs = dir.join("prefs");
        std::fs::create_dir_all(&prefs).unwrap();
        std::fs::write(
            prefs.join("prism.toml"),
            "[models.qwen4]\nbackend = \"pi\"\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"qwen4-35b-a3b\"\n[models.qwen3]\nbackend = \"pi\"\nbase_url = \"http://127.0.0.1:1/v1\"\nthinking = \"high\"\nthinking_format = \"qwen-chat-template\"\n[models.qwen5]\nbackend = \"pi\"\nbase_url = \"http://127.0.0.1:1/v1\"\nthinking_format = \"qwen-effort\"\n[models.work]\nbackend = \"claude\"\nbase_url = \"http://127.0.0.1:2\"\n",
        )
        .unwrap();
        crate::userprefs::TEST_PREFS.with(|t| *t.borrow_mut() = Some(prefs));
    }

    fn ws() -> (tempfile::TempDir, Workspace) {
        let d = tempfile::tempdir().unwrap();
        crate::init::init(d.path()).unwrap();
        let ws = Workspace::find(d.path()).unwrap();
        (d, ws)
    }

    #[test]
    fn a_model_size_the_project_does_not_set_is_saved_in_your_settings_file() {
        use crate::settings::set;
        use serde_json::json;
        let (d, ws) = ws();
        user_models(d.path());
        let text = std::fs::read_to_string(ws.config_path()).unwrap();
        let text: String = text
            .lines()
            .filter(|l| !l.starts_with("small =") && !l.starts_with("effort_small ="))
            .map(|l| format!("{l}\n"))
            .collect();
        std::fs::write(ws.config_path(), &text).unwrap();
        set(&ws, "route.small", &json!("qwen4")).unwrap();
        set(&ws, "route.medium", &json!("opus")).unwrap();
        let user = std::fs::read_to_string(d.path().join("prefs/prism.toml")).unwrap();
        assert!(user.contains("[route]\nsmall = \"qwen4\""), "{user}");
        let project = std::fs::read_to_string(ws.config_path()).unwrap();
        assert!(!project.contains("small = \"qwen4\""), "{project}");
        assert!(
            project.contains("medium = \"opus\""),
            "the project's own value: {project}"
        );
        let c = crate::config::Config::load(&ws).unwrap();
        assert_eq!(
            (c.route.small.as_str(), c.route.medium.as_str()),
            ("qwen4", "opus")
        );
    }

    #[test]
    fn models_and_effort_are_written_in_place_and_read_back() {
        use crate::settings::set;
        use serde_json::json;
        let (_d, ws) = ws();
        let before = std::fs::read_to_string(ws.config_path()).unwrap();
        for (k, v) in [
            ("model", json!("sonnet")),
            ("chat.effort", json!("high")),
            ("route.small", json!("sonnet")),
            ("route.medium", json!("opus")),
            ("route.large", json!("opus")),
            ("route.effort_small", json!("medium")),
            ("route.effort_medium", json!("high")),
            ("route.effort_large", json!("max")),
            ("plan.model", json!("opus")),
            ("plan.effort", json!("xhigh")),
            ("escalate.auto", json!(false)),
        ] {
            set(&ws, k, &v).unwrap();
        }
        let c = crate::config::Config::load(&ws).unwrap();
        assert_eq!(c.model, "sonnet");
        assert_eq!(c.chat.effort, "high");
        assert_eq!(c.route.small, "sonnet");
        assert_eq!(
            (c.route.medium.as_str(), c.route.large.as_str()),
            ("opus", "opus")
        );
        assert_eq!(
            (
                c.route.effort_small.as_str(),
                c.route.effort_medium.as_str(),
                c.route.effort_large.as_str()
            ),
            ("medium", "high", "max")
        );
        assert_eq!(
            (c.plan.model.as_str(), c.plan.effort.as_str()),
            ("opus", "xhigh")
        );
        assert!(!c.escalate.auto);
        // Comments and other lines stay; each key has one line.
        let after = std::fs::read_to_string(ws.config_path()).unwrap();
        assert!(
            after.contains("# where a failed check sends the run"),
            "{after}"
        );
        assert_eq!(after.matches("\nlarge =").count(), 1, "{after}");
        assert_eq!(after.matches("[plan]").count(), 1);
        assert_eq!(
            after.lines().count(),
            before.lines().count(),
            "no line added or lost"
        );
        // Empty puts the usual behaviour back.
        set(&ws, "route.large", &json!("")).unwrap();
        set(&ws, "plan.model", &json!("")).unwrap();
        let c = crate::config::Config::load(&ws).unwrap();
        assert_eq!((c.route.large.as_str(), c.plan.model.as_str()), ("", ""));
    }

    #[test]
    fn a_bad_choice_is_refused_and_leaves_prism_toml_as_it_was() {
        use crate::settings::set;
        use serde_json::json;
        let (_d, ws) = ws();
        let before = std::fs::read_to_string(ws.config_path()).unwrap();
        assert!(
            set(&ws, "route.small", &json!("")).is_err(),
            "small is never empty"
        );
        assert!(set(&ws, "chat.effort", &json!("loud")).is_err());
        assert!(set(&ws, "route.medium", &json!("a\"b")).is_err());
        assert!(set(&ws, "escalate.auto", &json!("yes")).is_err());
        assert!(set(&ws, "route.nope", &json!("x")).is_err());
        assert_eq!(std::fs::read_to_string(ws.config_path()).unwrap(), before);
    }

    #[test]
    fn effort_options_follow_the_backend_of_the_model() {
        use crate::settings::{effort_levels, read};
        let (d, ws) = ws();
        user_models(d.path());
        let cfg = read(&ws).unwrap().config;
        assert_eq!(
            effort_levels(&cfg, "auto"),
            ["low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(effort_levels(&cfg, "opus").len(), 5);
        assert_eq!(
            effort_levels(&cfg, "qwen4"),
            ["off", "minimal", "low", "medium", "high", "xhigh", "max"],
            "a model pi runs offers pi's thinking levels"
        );
        assert_eq!(
            effort_levels(&cfg, "qwen3"),
            ["off", "high"],
            "a server that only switches thinking on or off"
        );
        assert_eq!(
            effort_levels(&cfg, "qwen5"),
            ["off", "low", "high", "xhigh"],
            "a server that takes a real level"
        );
        assert!(
            effort_levels(&cfg, "work").is_empty(),
            "that entry fixes its own effort"
        );
        let other = serde_json::json!({"backend": "pi1", "backends": {"pi1": {"kind": "pi"}}});
        assert!(effort_levels(&other, "haiku").is_empty());
    }

    #[test]
    fn the_sandbox_is_set_in_place() {
        let (_d, ws) = ws();
        set_sandbox(&ws, false).unwrap();
        let c = crate::config::Config::load(&ws).unwrap();
        assert!(!c.sandbox.enabled);
        assert!(c.permissions.deny.len() > 5, "the deny list is kept");
        set_sandbox(&ws, true).unwrap();
        assert!(crate::config::Config::load(&ws).unwrap().sandbox.enabled);
    }

    #[test]
    fn a_models_profile_folder_is_set_in_its_own_table_and_the_sandbox_follows_it() {
        let (d, ws) = ws();
        user_models(d.path());
        let folder = d.path().join("profiles").join("a b");
        set_model_profile(&ws, "work", &folder.display().to_string()).unwrap();
        let c = crate::config::Config::load(&ws).unwrap();
        assert_eq!(
            c.models.entries["work"].profile,
            folder.display().to_string()
        );
        assert_eq!(
            c.models.entries["qwen4"].profile, "",
            "the other entry is untouched"
        );
        // Changing it again rewrites the one line; empty puts the usual folder back.
        set_model_profile(&ws, "work", "").unwrap();
        let t = std::fs::read_to_string(crate::userprefs::user_file()).unwrap();
        assert_eq!(
            t.lines().filter(|l| l.starts_with("profile =")).count(),
            1,
            "{t}"
        );
        // Claude's sandbox grant follows the folder (the first writable path).
        set_model_profile(&ws, "work", &folder.display().to_string()).unwrap();
        let c = crate::config::Config::load(&ws).unwrap();
        let g =
            crate::sandbox::claude::grants(&ws, &c.models.entries["work"].profile, None, None, &[]);
        assert_eq!(g.writable[0], folder);
        assert!(set_model_profile(&ws, "nope", "x").is_err());
        assert!(set_model_profile(&ws, "../x", "x").is_err());
        // pi's follows it too.
        set_model_profile(&ws, "qwen4", &folder.display().to_string()).unwrap();
        let c = crate::config::Config::load(&ws).unwrap();
        let pi = crate::pi::PiCli::new("qwen4", &c.models.entries["qwen4"], &c.sandbox);
        assert!(pi.profile_dirs().iter().any(|p| p.ends_with("a b")));
        // The setting key does the same through Settings.
        crate::settings::set(&ws, "profile.work", &serde_json::json!("")).unwrap();
        assert_eq!(
            crate::config::Config::load(&ws).unwrap().models.entries["work"].profile,
            ""
        );
    }

    #[test]
    fn removing_a_misnamed_item_leaves_its_namesake_alone() {
        let (_dir, ws) = ws();
        for section in ["agents", "skills"] {
            let create = |name| {
                if section == "agents" {
                    crate::agents::new_agent(&ws, name, "test", None, &[]).unwrap()
                } else {
                    crate::skills::new_skill(&ws, name, "test").unwrap()
                }
            };
            let a = create("first");
            let b = create("second");
            std::fs::write(&a, "---\nname: second\ndescription: mine\n---\n").unwrap();
            let s = crate::settings::read(&ws).unwrap();
            let key = if section == "agents" {
                s.agents
                    .iter()
                    .find(|a| a.description == "mine")
                    .unwrap()
                    .name
                    .clone()
            } else {
                s.skills
                    .iter()
                    .find(|a| a.detail == "mine")
                    .unwrap()
                    .name
                    .clone()
            };
            crate::settings::remove(&ws, section, &key).unwrap();
            assert!(b.is_file() && !a.exists(), "{section}");
        }
    }

    #[test]
    fn a_route_change_preserves_unreadable_preferences() {
        let d = tempfile::tempdir().unwrap();
        user_models(d.path());
        let path = crate::userprefs::user_file();
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        let result = crate::settings::set_route("auto", &serde_json::json!(["a"]));
        assert!(result.is_err());
        assert_eq!(std::fs::read(path).unwrap(), [0xff, 0xfe]);
    }

    /// A prism.toml saved in another encoding (an accented letter from Notepad) is never
    /// replaced by the one setting being changed: the change is refused and says why.
    #[test]
    fn a_prism_toml_that_is_not_text_is_never_replaced_by_a_settings_change() {
        use serde_json::json;
        let (d, ws) = ws();
        user_models(d.path());
        let body = b"# saved by Notepad: caf\xe9\n[route]\nsmall = \"haiku\"\n\n[sandbox]\nenabled = true\n[memory]\nrules_max_chars = 999\n";
        std::fs::write(ws.config_path(), body).unwrap();
        let e = crate::settings::set(&ws, "model", &json!("sonnet")).unwrap_err();
        assert!(format!("{e:#}").contains("prism.toml"), "{e:#}");
        assert!(crate::statefile::unreadable(&e).is_some(), "{e:#}");
        assert!(set_sandbox(&ws, false).is_err());
        assert!(set_choice(
            &ws,
            &Choice {
                table: "chat",
                key: "effort",
                empty: true
            },
            "high"
        )
        .is_err());
        assert_eq!(std::fs::read(ws.config_path()).unwrap(), body);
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
