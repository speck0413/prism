//! What Claude Code needs inside Prism's Windows sandbox, besides the workspace. Claude Code has
//! no sandbox of its own on native Windows, so Prism wraps it like the pi agent. Two things of
//! Claude's would otherwise be shut by the user-folder label:
//!
//! - its own settings and sign-in: `~/.claude/` (or the profile folder, which Prism hands to
//!   Claude as `CLAUDE_CONFIG_DIR`) and the single file `~/.claude.json`, labelled Low and nothing
//!   else beside them,
//! - what its hooks write in the workspace: `.prism/` is read-only to the sandbox, so only the
//!   two places a hook writes are opened (`runs/mcp-requests/` and `runs/context.jsonl`); the
//!   files Prism judges by (`prism.toml`, the prompts, the run records) stay protected.
//!
//! The list is plain code over paths, so it is tested on every system.

use crate::workspace::Workspace;
use std::path::{Path, PathBuf};

/// The paths Claude Code's sandbox needs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Grants {
    /// Readable and writable (labelled Low), folders and single files.
    pub writable: Vec<PathBuf>,
    /// Readable only: where Claude is installed.
    pub readable: Vec<PathBuf>,
    /// Folders to make when missing (the settings folder).
    pub make: Vec<PathBuf>,
}

/// The folder Claude keeps its settings and sign-in in: the entry's profile, else
/// `$CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub fn config_dir(profile: &str, env: Option<&str>, home: Option<&Path>) -> Option<PathBuf> {
    [profile, env.unwrap_or("")]
        .into_iter()
        .find(|p| !p.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".claude")))
}

/// The settings folder Prism hands Claude on Windows when the sandbox is on and nothing names one
/// (no profile, no `$CLAUDE_CONFIG_DIR`): the usual `~/.claude`. Claude then keeps `.claude.json`
/// inside it instead of beside it in the shut user folder, where its temporary file is refused and
/// a changed setting is lost. `None` elsewhere, and when a folder is named.
pub fn sandbox_settings_dir(
    profile: &str,
    env: Option<&str>,
    home: Option<&Path>,
) -> Option<String> {
    let named = !profile.trim().is_empty() || env.is_some_and(|e| !e.trim().is_empty());
    if !cfg!(windows) || named {
        return None;
    }
    home.map(|h| h.join(".claude").display().to_string())
}

/// Per-project keys copied from the user's `.claude.json`: the folder is trusted, its onboarding
/// is done, and which of its `.mcp.json` servers were approved.
const PROJECT_KEYS: &[&str] = &[
    "hasTrustDialogAccepted",
    "hasCompletedProjectOnboarding",
    "projectOnboardingSeenCount",
    "hasClaudeMdExternalIncludesApproved",
    "enableAllProjectMcpServers",
    "enabledMcpjsonServers",
    "disabledMcpjsonServers",
];

/// Merge what the sandbox's own `.claude.json` needs from the user's: the user-level MCP server
/// list (`mcpServers`) and, per project folder, [`PROJECT_KEYS`]. Nothing else is read out of
/// `src` (no account, sign-in or other keys). One way: an entry or key already in `dst` stays as
/// it is (changes made inside stay inside). `Ok(true)` when `dst` was written; `Ok(false)` when
/// nothing was to be added. `Err` (the reason) when `src` is missing or not JSON, or `dst` is
/// not JSON; the caller logs it and carries on.
pub fn copy_user_settings(src: &Path, dst: &Path) -> Result<bool, String> {
    use serde_json::{Map, Value};
    let text = std::fs::read_to_string(src).map_err(|e| format!("{}: {e}", src.display()))?;
    let from: Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: not JSON ({e})", src.display()))?;
    let mut to: Value = match std::fs::read_to_string(dst) {
        Ok(t) if t.trim().is_empty() => Value::Object(Map::new()),
        Ok(t) => {
            serde_json::from_str(&t).map_err(|e| format!("{}: not JSON ({e})", dst.display()))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::Object(Map::new()),
        Err(e) => return Err(format!("{}: {e}", dst.display())),
    };
    let Some(to_obj) = to.as_object_mut() else {
        return Err(format!("{}: not a JSON object", dst.display()));
    };
    let mut changed = false;
    let mut add = |into: &mut Map<String, Value>, key: &str, v: &Value| {
        if !into.contains_key(key) {
            into.insert(key.to_string(), v.clone());
            changed = true;
        }
    };
    if let Some(servers) = from.get("mcpServers").and_then(Value::as_object) {
        let slot = to_obj
            .entry("mcpServers")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(slot) = slot.as_object_mut() {
            for (name, v) in servers {
                add(slot, name, v);
            }
        }
    }
    if let Some(projects) = from.get("projects").and_then(Value::as_object) {
        for (dir, entry) in projects {
            let wanted: Vec<(&str, &Value)> = PROJECT_KEYS
                .iter()
                .filter_map(|k| entry.get(*k).map(|v| (*k, v)))
                .collect();
            if wanted.is_empty() {
                continue;
            }
            let all = to_obj
                .entry("projects")
                .or_insert_with(|| Value::Object(Map::new()));
            let Some(all) = all.as_object_mut() else {
                continue;
            };
            let slot = all
                .entry(dir.clone())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(slot) = slot.as_object_mut() {
                for (k, v) in wanted {
                    add(slot, k, v);
                }
            }
        }
    }
    if !changed {
        return Ok(false);
    }
    let out = serde_json::to_string_pretty(&to).map_err(|e| e.to_string())?;
    if let Some(dir) = dst.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = dst.with_extension("json.prism-tmp");
    std::fs::write(&tmp, out).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, dst).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", dst.display())
    })?;
    Ok(true)
}

/// The places a hook or an extension tool writes in the workspace's `.prism/`: the context log and
/// the MCP requests. Folder and file are made when missing, since a sandboxed call cannot make
/// them in a read-only folder.
pub fn hook_outputs(ws: &Workspace) -> Vec<PathBuf> {
    vec![ws.mcp_requests_dir(), ws.context_log_path()]
}

/// Make what [`grants`] lists exist: Claude's settings folder, and the hook outputs (a folder and
/// an empty file), since a sandboxed call cannot make them in a read-only folder.
pub fn ensure(ws: &Workspace, g: &Grants) {
    for p in &g.make {
        let _ = std::fs::create_dir_all(p);
    }
    let _ = std::fs::create_dir_all(ws.mcp_requests_dir());
    let log = ws.context_log_path();
    if !log.exists() {
        let _ = std::fs::write(&log, "");
    }
}

/// What Claude needs in the sandbox. `profile`: the model entry's `profile` (may be empty);
/// `env`: `$CLAUDE_CONFIG_DIR`; `home`: the user folder; `install`: the folders Claude runs from.
/// Only what exists is listed, except the settings folder and the hook outputs, which [`ensure`] makes.
/// Nothing is created here.
pub fn grants(
    ws: &Workspace,
    profile: &str,
    env: Option<&str>,
    home: Option<&Path>,
    install: &[PathBuf],
) -> Grants {
    let mut g = Grants::default();
    let dir = config_dir(profile, env, home);
    if let Some(d) = &dir {
        g.writable.push(d.clone());
        g.make.push(d.clone());
    }
    // Claude keeps `.claude.json` in the user folder, beside `.claude/`; with its own settings
    // folder it keeps it inside that folder (already open).
    let own = !profile.trim().is_empty() || env.is_some_and(|e| !e.trim().is_empty());
    if let (false, Some(h)) = (own, home) {
        let file = h.join(".claude.json");
        if file.is_file() {
            g.writable.push(file);
        }
    }
    g.writable.extend(hook_outputs(ws));
    g.readable.extend(
        install
            .iter()
            .filter(|p| p.exists())
            .cloned()
            .chain(home.map(|h| h.join(".local").join("share").join("claude")))
            .filter(|p| p.exists()),
    );
    g
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> (tempfile::TempDir, Workspace) {
        let t = tempfile::tempdir().unwrap();
        let w = Workspace::at(t.path().join("app"));
        std::fs::create_dir_all(w.dir()).unwrap();
        (t, w)
    }

    fn jw(p: &Path, v: serde_json::Value) {
        std::fs::write(p, v.to_string()).unwrap();
    }
    fn jr(p: &Path) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn user_settings_copy_only_servers_and_trust_and_keep_what_is_inside() {
        use serde_json::json;
        let t = tempfile::tempdir().unwrap();
        let (src, dst) = (t.path().join("a.json"), t.path().join("in").join("b.json"));
        jw(
            &src,
            json!({
                "oauthAccount": {"emailAddress": "x"}, "userID": "u", "primaryApiKey": "k",
                "mcpServers": {"one": {"command": "a"}, "two": {"command": "b"}},
                "projects": {
                    "/p": {"hasTrustDialogAccepted": true, "hasCompletedProjectOnboarding": true,
                           "enabledMcpjsonServers": ["s"], "history": [1], "mcpServers": {"local": {}},
                           "allowedTools": ["x"]},
                    "/q": {"history": []}
                }
            }),
        );
        assert_eq!(copy_user_settings(&src, &dst), Ok(true));
        let got = jr(&dst);
        assert_eq!(got["mcpServers"]["one"]["command"], "a");
        assert_eq!(got["mcpServers"]["two"]["command"], "b");
        assert_eq!(got["projects"]["/p"]["hasTrustDialogAccepted"], true);
        assert_eq!(got["projects"]["/p"]["enabledMcpjsonServers"][0], "s");
        // Nothing else comes across, at any level.
        let keys: Vec<_> = got.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["mcpServers", "projects"]);
        let p: Vec<_> = got["projects"]["/p"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert!(!p.contains(&"history".into()) && !p.contains(&"mcpServers".into()));
        assert!(!p.contains(&"allowedTools".into()));
        assert!(got["projects"].get("/q").is_none());
        assert!(!std::fs::read_to_string(&dst).unwrap().contains("oauth"));
        // A second copy has nothing to add.
        assert_eq!(copy_user_settings(&src, &dst), Ok(false));
    }

    #[test]
    fn user_settings_merge_keeps_the_inside_entries_and_other_keys() {
        use serde_json::json;
        let t = tempfile::tempdir().unwrap();
        let (src, dst) = (t.path().join("a.json"), t.path().join("b.json"));
        jw(
            &src,
            json!({"mcpServers": {"one": {"command": "outer"}, "new": {"command": "n"}},
                   "projects": {"/p": {"hasTrustDialogAccepted": true, "projectOnboardingSeenCount": 3}}}),
        );
        jw(
            &dst,
            json!({"theme": "dark", "mcpServers": {"one": {"command": "inner"}, "mine": {}},
                   "projects": {"/p": {"hasTrustDialogAccepted": false, "history": [9]}}}),
        );
        assert_eq!(copy_user_settings(&src, &dst), Ok(true));
        let got = jr(&dst);
        assert_eq!(got["theme"], "dark");
        assert_eq!(got["mcpServers"]["one"]["command"], "inner");
        assert!(got["mcpServers"].get("mine").is_some());
        assert_eq!(got["mcpServers"]["new"]["command"], "n");
        assert_eq!(got["projects"]["/p"]["hasTrustDialogAccepted"], false);
        assert_eq!(got["projects"]["/p"]["projectOnboardingSeenCount"], 3);
        assert_eq!(got["projects"]["/p"]["history"][0], 9);
    }

    #[test]
    fn user_settings_missing_or_bad_files_are_an_error_and_change_nothing() {
        let t = tempfile::tempdir().unwrap();
        let (src, dst) = (t.path().join("a.json"), t.path().join("b.json"));
        assert!(copy_user_settings(&src, &dst).is_err());
        assert!(!dst.exists());
        std::fs::write(&src, "{ not json").unwrap();
        assert!(copy_user_settings(&src, &dst).is_err());
        assert!(!dst.exists());
        jw(&src, serde_json::json!({"mcpServers": {"a": {}}}));
        std::fs::write(&dst, "garbage").unwrap();
        assert!(copy_user_settings(&src, &dst).is_err());
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "garbage");
    }

    #[test]
    fn on_windows_the_sandbox_hands_claude_its_usual_settings_folder_unless_one_is_named() {
        let h = Path::new("/u");
        // A named folder (profile or environment) is never replaced, on any system.
        assert_eq!(sandbox_settings_dir("/p", None, Some(h)), None);
        assert_eq!(sandbox_settings_dir("", Some("/e"), Some(h)), None);
        let own = sandbox_settings_dir("", None, Some(h));
        if cfg!(windows) {
            assert_eq!(own, Some(h.join(".claude").display().to_string()));
        } else {
            assert_eq!(own, None, "outside Windows Claude keeps its own place");
        }
        assert_eq!(sandbox_settings_dir("", None, None), None);
    }

    #[test]
    fn the_settings_folder_is_the_profile_then_the_environment_then_the_user_folder() {
        let h = Path::new("/u");
        assert_eq!(config_dir("/p", Some("/e"), Some(h)), Some("/p".into()));
        assert_eq!(config_dir("", Some("/e"), Some(h)), Some("/e".into()));
        assert_eq!(config_dir(" ", None, Some(h)), Some("/u/.claude".into()));
        assert_eq!(config_dir("", None, None), None);
    }

    #[test]
    fn the_default_grants_are_claudes_folder_its_json_file_and_the_hooks_two_outputs() {
        let (t, w) = ws();
        let home = t.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".claude.json"), "{}").unwrap();
        let g = grants(&w, "", None, Some(&home), &[]);
        assert_eq!(
            g.writable,
            [
                home.join(".claude"),
                home.join(".claude.json"),
                w.mcp_requests_dir(),
                w.context_log_path(),
            ]
        );
        assert!(!w.mcp_requests_dir().exists(), "listing makes nothing");
        ensure(&w, &g);
        assert!(w.mcp_requests_dir().is_dir() && w.context_log_path().is_file());
        assert!(home.join(".claude").is_dir());
        // Nothing else of the user folder, and none of Prism's own state files.
        assert!(!g.writable.iter().any(|p| p == &home));
        for kept in [w.config_path(), w.dispatches_path(), w.runs_dir(), w.dir()] {
            assert!(!g.writable.contains(&kept));
        }
    }

    #[test]
    fn a_profile_folder_replaces_the_user_folders_pair() {
        let (t, w) = ws();
        let home = t.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".claude.json"), "{}").unwrap();
        let prof = t.path().join("profiles").join("work");
        let g = grants(&w, &prof.display().to_string(), None, Some(&home), &[]);
        assert_eq!(g.writable[0], prof);
        ensure(&w, &g);
        assert!(prof.is_dir());
        assert!(!g.writable.contains(&home.join(".claude")));
        assert!(!g.writable.contains(&home.join(".claude.json")));
    }

    #[test]
    fn a_missing_json_file_is_not_made_and_install_folders_are_readable() {
        let (t, w) = ws();
        let home = t.path().join("home");
        let bin = home.join(".local").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let g = grants(&w, "", None, Some(&home), &[bin.clone(), home.join("nope")]);
        assert!(!home.join(".claude.json").exists());
        assert!(!g.writable.contains(&home.join(".claude.json")));
        assert_eq!(g.readable, [bin]);
    }
}
