//! Extra folders the agent may write to, like Claude Code's `/add-dir`, with one of three
//! scopes. This turn: the next agent call only. This session: until the app closes (kept in
//! memory). This workspace: saved as `[sandbox] folders` in the workspace's `prism.toml`.
//! A revoked grant ends at the next call start: the rules of a running process are fixed.

use crate::workspace::Workspace;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Turn,
    Session,
    Workspace,
}

impl Scope {
    /// Plain words for the scope.
    pub fn words(self) -> &'static str {
        match self {
            Scope::Turn => "this turn",
            Scope::Session => "this session",
            Scope::Workspace => "this project",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Grant {
    pub path: PathBuf,
    pub scope: Scope,
}

/// Why a folder was not granted, in plain words.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    Missing(String),
    /// A folder so broad that granting it would undo the sandbox; the text says what it is.
    /// The caller may grant it anyway after a second confirmation.
    Broad(String),
    Other(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Missing(p) => write!(f, "{p} does not exist or is not a folder."),
            Refusal::Broad(why) => write!(
                f,
                "{why} Granting it lets the agent change almost anything."
            ),
            Refusal::Other(e) => write!(f, "{e}"),
        }
    }
}

/// Why `p` is too broad to grant, if it is: a drive or file-system root, the home folder or a
/// folder that holds it, or a system folder.
pub fn broad(p: &Path, home: Option<&Path>) -> Option<String> {
    if p.parent().is_none() || p.components().count() <= 1 {
        return Some(format!("{} is a whole drive.", p.display()));
    }
    if let Some(h) = home {
        if p == h {
            return Some("That is your whole home folder.".into());
        }
        if h.starts_with(p) {
            return Some(format!("{} holds your home folder.", p.display()));
        }
    }
    let system: Vec<PathBuf> = if cfg!(windows) {
        [
            "SystemRoot",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramData",
        ]
        .iter()
        .filter_map(|v| std::env::var_os(v).map(PathBuf::from))
        .collect()
    } else {
        [
            "/usr", "/etc", "/bin", "/sbin", "/lib", "/opt", "/var", "/boot", "/System", "/Library",
        ]
        .iter()
        .map(PathBuf::from)
        .collect()
    };
    let lower = |q: &Path| q.display().to_string().to_lowercase();
    system
        .iter()
        .find(|s| lower(p).starts_with(&lower(s)))
        .map(|s| format!("{} is a system folder.", s.display()))
}

/// The folder as it will be granted: it must exist and be a folder; links are followed. Broad
/// folders are refused unless `confirmed`.
pub fn check(p: &Path, confirmed: bool) -> Result<PathBuf, Refusal> {
    let c = dunce(
        p.canonicalize()
            .map_err(|_| Refusal::Missing(p.display().to_string()))?,
    );
    if !c.is_dir() {
        return Err(Refusal::Missing(p.display().to_string()));
    }
    let home = crate::rpc::home_dir()
        .and_then(|h| h.canonicalize().ok())
        .map(dunce);
    if let Some(why) = broad(&c, home.as_deref()) {
        if !confirmed {
            return Err(Refusal::Broad(why));
        }
    }
    Ok(c)
}

/// `\\?\C:\x` as `C:\x`: tools and labels take the plain form.
pub fn dunce(p: PathBuf) -> PathBuf {
    let s = p.display().to_string();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => p,
    }
}

struct Held {
    ws: PathBuf,
    path: PathBuf,
    scope: Scope,
    /// A turn grant that one call has already started with: it ends at the next one.
    used: bool,
}

static HELD: Mutex<Vec<Held>> = Mutex::new(Vec::new());

fn held() -> std::sync::MutexGuard<'static, Vec<Held>> {
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

/// Grant `path` for `scope`. Returns the folder as granted.
pub fn add(ws: &Workspace, path: &Path, scope: Scope, confirmed: bool) -> Result<PathBuf, Refusal> {
    let p = check(path, confirmed)?;
    match scope {
        Scope::Workspace => {
            let mut list = workspace_folders(ws);
            if !list.contains(&p) {
                list.push(p.clone());
                crate::edit::set_sandbox_folders(ws, &list)
                    .map_err(|e| Refusal::Other(format!("{e:#}")))?;
            }
        }
        Scope::Turn | Scope::Session => {
            let mut h = held();
            h.retain(|g| !(g.ws == ws.root && g.path == p));
            h.push(Held {
                ws: ws.root.clone(),
                path: p.clone(),
                scope,
                used: false,
            });
        }
    }
    Ok(p)
}

/// Take a grant back, whatever its scope.
pub fn remove(ws: &Workspace, path: &Path) -> anyhow::Result<()> {
    held().retain(|g| !(g.ws == ws.root && g.path == path));
    let list = workspace_folders(ws);
    if list.iter().any(|p| p == path) {
        let rest: Vec<PathBuf> = list.into_iter().filter(|p| p != path).collect();
        crate::edit::set_sandbox_folders(ws, &rest)?;
    }
    Ok(())
}

/// The workspace grants, from `prism.toml`.
pub fn workspace_folders(ws: &Workspace) -> Vec<PathBuf> {
    crate::config::Config::load(ws)
        .map(|c| c.sandbox.folders.iter().map(PathBuf::from).collect())
        .unwrap_or_default()
}

/// Every grant of the workspace, for the Folders list.
pub fn list(ws: &Workspace) -> Vec<Grant> {
    snapshot(ws, true)
}

/// A live process compares the next call's grants, excluding spent turn grants
/// that the folder list still shows for the running call.
pub(crate) fn next(ws: &Workspace) -> Vec<Grant> {
    snapshot(ws, false)
}

fn snapshot(ws: &Workspace, include_used: bool) -> Vec<Grant> {
    let mut out: Vec<Grant> = held()
        .iter()
        .filter(|g| g.ws == ws.root && (include_used || !g.used))
        .map(|g| Grant {
            path: g.path.clone(),
            scope: g.scope,
        })
        .collect();
    for p in workspace_folders(ws) {
        if !out.iter().any(|g| g.path == p) {
            out.push(Grant {
                path: p,
                scope: Scope::Workspace,
            });
        }
    }
    out
}

/// The session and turn grants now, without using a turn grant up (the checks' labels must
/// match the agent's, so they keep them).
pub fn peek(ws: &Workspace) -> Vec<PathBuf> {
    held()
        .iter()
        .filter(|g| g.ws == ws.root && !(g.scope == Scope::Turn && g.used))
        .map(|g| g.path.clone())
        .collect()
}

/// The session and turn grants a call that starts now gets. A turn grant counts for one call:
/// the call after it no longer has it.
pub fn for_call(ws: &Workspace) -> Vec<PathBuf> {
    take_for_call(ws).0
}

/// Return the lifetime together with the grants, under the same lock.
pub(super) fn take_for_call(ws: &Workspace) -> (Vec<PathBuf>, bool) {
    let mut h = held();
    h.retain(|g| !(g.ws == ws.root && g.scope == Scope::Turn && g.used));
    let mut out = Vec::new();
    let mut once = false;
    for g in h.iter_mut().filter(|g| g.ws == ws.root) {
        if g.scope == Scope::Turn {
            once = true;
            g.used = true;
        }
        out.push(g.path.clone());
    }
    (out, once)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broad_folders_are_named() {
        let home = Path::new("/home/me");
        assert!(broad(Path::new("/"), Some(home)).is_some());
        assert!(broad(Path::new("/home/me"), Some(home))
            .unwrap()
            .contains("home folder"));
        assert!(broad(Path::new("/home"), Some(home))
            .unwrap()
            .contains("holds your home"));
        assert_eq!(broad(Path::new("/home/me/data"), Some(home)), None);
        if !cfg!(windows) {
            assert!(broad(Path::new("/usr/local"), Some(home))
                .unwrap()
                .contains("system"));
        }
    }

    #[test]
    fn turn_grants_last_one_call_and_session_grants_stay() {
        let t = tempfile::tempdir().unwrap();
        let ws = Workspace::at(t.path());
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let a = add(&ws, &a, Scope::Turn, false).unwrap();
        let b = add(&ws, &b, Scope::Session, false).unwrap();
        assert_eq!(for_call(&ws), [a.clone(), b.clone()]);
        assert_eq!(for_call(&ws), std::slice::from_ref(&b));
        remove(&ws, &b).unwrap();
        assert!(for_call(&ws).is_empty());
        assert!(matches!(
            add(&ws, &t.path().join("nope"), Scope::Session, false),
            Err(Refusal::Missing(_))
        ));
    }

    #[test]
    fn workspace_grants_are_saved_in_prism_toml() {
        let t = tempfile::tempdir().unwrap();
        crate::init::init(t.path()).unwrap();
        let ws = Workspace::at(t.path());
        let g = t.path().join("out dir");
        std::fs::create_dir_all(&g).unwrap();
        let g = add(&ws, &g, Scope::Workspace, false).unwrap();
        assert_eq!(workspace_folders(&ws), std::slice::from_ref(&g));
        assert_eq!(list(&ws)[0].scope, Scope::Workspace);
        remove(&ws, &g).unwrap();
        assert!(workspace_folders(&ws).is_empty());
    }
}
