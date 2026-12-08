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
pub fn sandbox_settings_dir(profile: &str, env: Option<&str>, home: Option<&Path>) -> Option<String> {
    let named = !profile.trim().is_empty() || env.is_some_and(|e| !e.trim().is_empty());
    if !cfg!(windows) || named {
        return None;
    }
    home.map(|h| h.join(".claude").display().to_string())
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
