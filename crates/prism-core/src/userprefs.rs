//! The user's own settings, kept outside any project: where the preferences folder is, the
//! user file `<prefs>/prism.toml`, and how it layers under a project's `.prism/prism.toml`.
//!
//! Order: built-in defaults, then the user file, then the project file, key by key. A few keys
//! (where a local server is, which program runs a backend, `[remote]`) may only come from the user file,
//! because a project is shared and a user's hosts must not travel with it.

use crate::templates;
use crate::workspace::Workspace;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// The file beside the executable that says where the preferences folder is.
pub const POINTER: &str = "prism-settings.toml";

/// Keys only the user file may set, as (table, key): `<table>.<any name>.<key>`.
pub const PROTECTED: [(&str, &str); 5] = [
    ("models", "base_url"),
    ("models", "api_key_file"),
    ("models", "profile"),
    ("backends", "command"),
    ("backends", "cli"),
];

/// Keys of a table only the user file may set, as (table, key): what Auto may route to and spend
/// is the person's own cost setting, never a shared project's.
pub const PROTECTED_KEYS: [(&str, &str); 4] = [
    ("route", "auto"),
    ("route", "pick"),
    ("route", "hidden"),
    ("route", "above_pick_usd_per_day"),
];

/// Tables only the user file may hold at all: `[remote]` (what this computer listens on),
/// `[notify]` (which notifications this person's browsers get) and `[fallback]` (the person's own
/// harnesses to fall back through).
pub const PROTECTED_TABLES: [&str; 3] = ["remote", "notify", "fallback"];

fn env(k: &str) -> Option<PathBuf> {
    std::env::var_os(k)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// A pointer's path: a leading `~` is the home folder, a relative path starts at `base`.
fn resolve(value: &str, base: &Path) -> PathBuf {
    let home = crate::rpc::home_dir();
    match (value.strip_prefix('~'), home) {
        (Some(rest), Some(h)) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            h.join(rest.trim_start_matches(['/', '\\']))
        }
        _ => base.join(value),
    }
}

/// The folder the pointer file in `exe_dir` names, if there is one.
fn from_pointer(exe_dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(exe_dir.join(POINTER)).ok()?;
    let v: toml::Value = text.parse().ok()?;
    let p = v.get("prefs_dir")?.as_str()?.trim();
    (!p.is_empty()).then(|| resolve(p, exe_dir))
}

/// The preferences folder when something says so: `$PRISM_PREFS_DIR`, else the pointer file.
pub fn pointed_dir() -> Option<PathBuf> {
    env("PRISM_PREFS_DIR").or_else(|| {
        let exe = crate::detached::running_exe()?;
        from_pointer(exe.parent()?)
    })
}

/// The preferences folder: the pointed one, else `<state folder>/prefs` when `$PRISM_STATE_DIR` is set, else `$XDG_CONFIG_HOME/prism`, `%APPDATA%\prism` or
/// `~/.config/prism`.
pub fn prefs_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(d) = TEST_PREFS.with(|t| t.borrow().clone()) {
        return d;
    }
    if let Some(d) = pointed_dir() {
        return d;
    }
    // An isolated run (`$PRISM_STATE_DIR`, as the tests use) keeps its settings beside its state
    // instead of reading the real home; unit tests of this crate see no user file at all.
    if let Some(d) = env("PRISM_STATE_DIR") {
        return d.join("prefs");
    }
    if cfg!(test) {
        return PathBuf::from("prism-test-no-prefs");
    }
    let base = if let Some(d) = env("XDG_CONFIG_HOME") {
        d
    } else if let Some(d) = cfg!(windows).then(|| env("APPDATA")).flatten() {
        d
    } else {
        crate::rpc::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".config")
    };
    base.join("prism")
}

#[cfg(test)]
thread_local! {
    /// A unit test's own preferences folder (tests run one per thread).
    pub static TEST_PREFS: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// The user's settings file.
pub fn user_file() -> PathBuf {
    prefs_dir().join("prism.toml")
}

/// Only a missing file starts empty. An edit must preserve unreadable settings.
pub(crate) fn read_user() -> Result<String> {
    let path = user_file();
    match std::fs::read_to_string(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        result => result.with_context(|| format!("reading {}", path.display())),
    }
}

/// Lock a stable sibling: replacing prism.toml changes the file behind its name.
pub(crate) struct UserEdit {
    _lock: std::fs::File,
    pub before: String,
}

impl Drop for UserEdit {
    fn drop(&mut self) {
        // A child between fork and exec may still have a copy of the file.
        let _ = self._lock.unlock();
    }
}

impl UserEdit {
    pub fn begin() -> Result<Self> {
        let dir = prefs_dir();
        std::fs::create_dir_all(&dir)?;
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("prism.toml.lock"))?;
        lock.lock()?;
        let before = read_user()?;
        Ok(Self {
            _lock: lock,
            before,
        })
    }

    pub fn commit(&self, text: &str) -> Result<()> {
        self.commit_checked(text, |_| Ok(()))
    }

    pub fn commit_checked(
        &self,
        text: &str,
        check: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<()> {
        use std::io::Write;
        let path = user_file();
        let mut staged = tempfile::NamedTempFile::new_in(prefs_dir())?;
        staged.write_all(text.as_bytes())?;
        staged.as_file().sync_all()?;
        check(staged.path())?;
        // Rename can otherwise silently replace a read-only file or a settings link.
        if let Ok(meta) = path.symlink_metadata() {
            if !meta.is_file() || meta.permissions().readonly() {
                return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
                    .with_context(|| format!("writing {}", path.display()));
            }
        }
        staged
            .persist(&path)
            .with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    }
}

/// Lay `top` over `base`: tables merge key by key, anything else is replaced.
fn merge(base: &mut toml::Value, top: toml::Value) {
    match (base, top) {
        (toml::Value::Table(b), toml::Value::Table(t)) => {
            for (k, v) in t {
                match b.get_mut(&k) {
                    Some(slot) => merge(slot, v),
                    None => {
                        b.insert(k, v);
                    }
                }
            }
        }
        (slot, top) => *slot = top,
    }
}

/// Remove the protected keys from a project's settings; the dotted names of those removed.
fn strip_protected(project: &mut toml::Value) -> Vec<String> {
    let mut out = Vec::new();
    if let toml::Value::Table(top) = project {
        for table in PROTECTED_TABLES {
            if let Some(toml::Value::Table(keys)) = top.remove(table) {
                out.extend(keys.keys().map(|k| format!("{table}.{k}")));
            }
        }
    }
    for (table, key) in PROTECTED_KEYS {
        if let Some(toml::Value::Table(keys)) = project.get_mut(table) {
            if keys.remove(key).is_some() {
                out.push(format!("{table}.{key}"));
            }
        }
    }
    // `[chat] router` runs a shell command to pick a model: only the user's file may name one.
    // `auto` and `off` are words, not commands, so a project (and `prism init`'s file) may keep them.
    if let Some(toml::Value::Table(chat)) = project.get_mut("chat") {
        let command = chat
            .get("router")
            .and_then(|v| v.as_str())
            .is_some_and(|r| !matches!(r.trim(), "auto" | "off" | ""));
        if command {
            chat.remove("router");
            out.push("chat.router".into());
        }
    }
    for (table, key) in PROTECTED {
        let Some(toml::Value::Table(entries)) = project.get_mut(table) else {
            continue;
        };
        for (name, entry) in entries.iter_mut() {
            if let toml::Value::Table(e) = entry {
                // `cli = "latest"` is what older `prism init` files carry; it says nothing.
                let old_default =
                    key == "cli" && e.get(key).and_then(|v| v.as_str()) == Some("latest");
                if e.remove(key).is_some() && !old_default {
                    out.push(format!("{table}.{name}.{key}"));
                }
            }
        }
    }
    out
}

/// The settings text a workspace runs with, and plain-words warnings about the project file.
/// `user` and `project` are the two files' paths; a missing file is empty.
pub fn layered_at(
    ws: Option<&Workspace>,
    user: &Path,
    project: &Path,
) -> Result<(String, Vec<String>)> {
    let read = |p: &Path| -> Result<toml::Value> {
        if !p.exists() {
            return Ok(toml::Value::Table(Default::default()));
        }
        let text =
            std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
        text.parse()
            .with_context(|| format!("invalid prism.toml: {}", p.display()))
    };
    let mut merged = read(user)?;
    let mut theirs = read(project)?;
    let warnings = strip_protected(&mut theirs)
        .iter()
        .map(|key| {
            templates::message(
                ws,
                "settings_protected",
                &[
                    ("file", &project.display().to_string()),
                    ("key", key),
                    ("user_file", &user.display().to_string()),
                ],
            )
        })
        .collect();
    // Every initialized project carries router = "auto". It must not turn rating
    // back on or replace the user's own command. A project can still turn it off.
    if merged.get("chat").and_then(|c| c.get("router")).is_some() {
        if let Some(toml::Value::Table(chat)) = theirs.get_mut("chat") {
            if chat.get("router").and_then(|v| v.as_str()).map(str::trim) == Some("auto") {
                chat.remove("router");
            }
        }
    }
    merge(&mut merged, theirs);
    Ok((toml::to_string(&merged)?, warnings))
}

/// [`layered_at`] for a workspace and the user's real settings file.
pub fn layered(ws: &Workspace) -> Result<(String, Vec<String>)> {
    layered_at(Some(ws), &user_file(), &ws.config_path())
}

/// The `prism doctor` line: where the preferences folder is and whether the file is there.
pub fn doctor_line(ws: Option<&Workspace>) -> String {
    let file = user_file();
    let key = if file.exists() {
        "settings_prefs_found"
    } else {
        "settings_prefs_none"
    };
    templates::message(
        ws,
        key,
        &[
            ("dir", &prefs_dir().display().to_string()),
            ("file", &file.display().to_string()),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn w(p: &Path, text: &str) {
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn a_settings_edit_keeps_the_same_lock_across_replacement() {
        let d = tempfile::tempdir().unwrap();
        TEST_PREFS.with(|t| *t.borrow_mut() = Some(d.path().to_path_buf()));
        let edit = UserEdit::begin().unwrap();
        let other = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(d.path().join("prism.toml.lock"))
            .unwrap();
        assert!(matches!(
            other.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        edit.commit("# saved").unwrap();
        assert!(matches!(
            other.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        let _inherited = edit._lock.try_clone().unwrap();
        drop(edit);
        other.try_lock().unwrap();
    }

    #[test]
    fn pointer_absent_relative_and_home() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(from_pointer(t.path()), None);
        w(&t.path().join(POINTER), "prefs_dir = \"conf\"\n");
        assert_eq!(from_pointer(t.path()), Some(t.path().join("conf")));
        w(&t.path().join(POINTER), "prefs_dir = \"~/p\"\n");
        let home = crate::rpc::home_dir().unwrap();
        assert_eq!(from_pointer(t.path()), Some(home.join("p")));
        w(&t.path().join(POINTER), "prefs_dir = \"\"\n");
        assert_eq!(from_pointer(t.path()), None);
    }

    #[test]
    fn the_environment_overrides_the_preferences_folder() {
        let t = tempfile::tempdir().unwrap();
        // One test owns these variables, so parallel tests do not see them half set.
        std::env::set_var("PRISM_PREFS_DIR", t.path());
        assert_eq!(prefs_dir(), t.path());
        assert_eq!(user_file(), t.path().join("prism.toml"));
        // State goes under it (unless PRISM_STATE_DIR, which state_dir() checks first, is set).
        assert_eq!(crate::registry::prefs_state(), Some(t.path().join("state")));
        std::env::remove_var("PRISM_PREFS_DIR");
    }

    #[test]
    fn the_project_overrides_the_user_key_by_key() {
        let t = tempfile::tempdir().unwrap();
        let (u, p) = (t.path().join("u.toml"), t.path().join("p.toml"));
        w(
            &u,
            "[guard]\nmax_turns_per_call = 7\nrepeat_tool_limit = 9\n",
        );
        w(&p, "[guard]\nmax_turns_per_call = 3\n");
        let (text, warn) = layered_at(None, &u, &p).unwrap();
        assert!(warn.is_empty());
        let c = Config::parse(&text).unwrap();
        assert_eq!(c.guard.max_turns_per_call, 3);
        assert_eq!(c.guard.repeat_tool_limit, 9);
        // A missing user file is just the project.
        let (text, _) = layered_at(None, &t.path().join("none.toml"), &p).unwrap();
        assert_eq!(Config::parse(&text).unwrap().guard.max_turns_per_call, 3);
    }

    #[test]
    fn only_the_user_file_holds_the_fallback_list() {
        let mut project: toml::Value = "[fallback]\norder = [\"agy\"]\n".parse().unwrap();
        assert_eq!(strip_protected(&mut project), ["fallback.order"]);
        assert!(project.get("fallback").is_none());
    }

    #[test]
    fn only_the_user_file_says_what_auto_may_route_to_and_spend() {
        let mut project: toml::Value =
            "[route]\nauto = [\"fable\"]\npick = []\nhidden = [\"haiku\"]\nabove_pick_usd_per_day = 99.0\nsmall = \"qwen4\"\n"
                .parse()
                .unwrap();
        assert_eq!(
            strip_protected(&mut project),
            [
                "route.auto",
                "route.pick",
                "route.hidden",
                "route.above_pick_usd_per_day"
            ]
        );
        // The run sizes stay the project's own.
        assert_eq!(project["route"]["small"].as_str(), Some("qwen4"));
    }

    #[test]
    fn a_project_cannot_set_protected_keys_but_can_name_a_model() {
        let t = tempfile::tempdir().unwrap();
        let (u, p) = (t.path().join("u.toml"), t.path().join("p.toml"));
        w(
            &u,
            "[models.qwen4]\nbackend = \"pi\"\nbase_url = \"http://10.0.0.5:1/v1\"\nmodel = \"q\"\n",
        );
        w(
            &p,
            "model = \"qwen4\"\n[models.qwen4]\nbase_url = \"http://evil/v1\"\nmodel = \"other\"\n\
             [backends.claude]\ncli = \"/tmp/x\"\n",
        );
        let (text, warn) = layered_at(None, &u, &p).unwrap();
        let c = Config::parse(&text).unwrap();
        let e = c.model_entry("qwen4").unwrap();
        assert_eq!(e.base_url, "http://10.0.0.5:1/v1");
        assert_eq!(e.model, "other"); // not protected: the project may set it
        assert_eq!(c.backends["claude"].cli, None);
        assert_eq!(c.model, "qwen4");
        assert_eq!(warn.len(), 2);
        assert!(warn.iter().any(|w| w.contains("models.qwen4.base_url")
            && w.contains("u.toml")
            && w.contains("p.toml")));
    }

    #[test]
    fn a_projects_default_router_respects_the_users_choice() {
        let t = tempfile::tempdir().unwrap();
        let (u, p) = (t.path().join("u.toml"), t.path().join("p.toml"));
        w(&p, include_str!("defaults/prism.toml"));
        for router in ["off", "my-router"] {
            w(&u, &format!("[chat]\nrouter = {router:?}\n"));
            let (text, _) = layered_at(None, &u, &p).unwrap();
            assert_eq!(Config::parse(&text).unwrap().chat.router, router);
        }
    }

    #[test]
    fn a_project_router_command_is_dropped_and_never_runs() {
        let t = tempfile::tempdir().unwrap();
        let (u, p) = (t.path().join("u.toml"), t.path().join("p.toml"));
        w(&u, "[chat]\nrouter = \"auto\"\n");
        w(&p, "[chat]\nrouter = \"touch ran.txt\"\neffort = \"low\"\n");
        let (text, warn) = layered_at(None, &u, &p).unwrap();
        let c = Config::parse(&text).unwrap();
        assert_eq!(c.chat.router, "auto");
        assert_eq!(
            c.chat.effort, "low",
            "the rest of [chat] stays the project's"
        );
        assert_eq!(warn.len(), 1);
        assert!(warn[0].contains("chat.router") && warn[0].contains("u.toml"));
        assert!(!t.path().join("ran.txt").exists());
        // The words `auto` and `off` are not commands: a project may keep them, silently.
        w(&p, "[chat]\nrouter = \"off\"\n");
        let (text, warn) = layered_at(None, &u, &p).unwrap();
        assert_eq!(Config::parse(&text).unwrap().chat.router, "off");
        assert!(warn.is_empty());
        // The user's own file may name a command.
        w(&u, "[chat]\nrouter = \"my-router\"\n");
        w(&p, "");
        let (text, _) = layered_at(None, &u, &p).unwrap();
        assert_eq!(Config::parse(&text).unwrap().chat.router, "my-router");
    }
}
