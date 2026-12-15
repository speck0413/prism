//! Adding and removing projects from a client, and the folder browser it picks them with. The
//! browser lists folders only, and only inside the user's home and the roots the server was
//! started with (`prism web --root`). Removing a project takes it off the list, never off disk.
//!
//! The web page lists the projects under its root by itself; `web-projects.json` in the state
//! folder holds the ones added from outside the root and the ones taken off the list.

use prism_core::registry::{self, Entry, Registry};
use prism_core::rpc::{self as wire, ErrorKind, RpcError};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

type Res = Result<Value, RpcError>;

fn err(kind: ErrorKind, message: impl Into<String>) -> RpcError {
    RpcError::new(kind, message)
}

/// The most folders one listing returns.
const MAX_DIRS: usize = 2000;

/// What the web page adds to and takes off its list of projects.
#[derive(Debug, Default)]
pub struct Listed {
    pub added: Vec<String>,
    pub hidden: Vec<String>,
}

fn listed_file() -> PathBuf {
    registry::state_dir().join("web-projects.json")
}

impl Listed {
    /// For showing: a list that cannot be read is empty.
    pub fn load() -> Self {
        Self::read().unwrap_or_default()
    }

    /// For changing and saving: a list that exists and cannot be read is an error, so saving
    /// never writes an empty list over it.
    pub fn read() -> anyhow::Result<Self> {
        Self::read_from(&listed_file())
    }

    fn read_from(file: &Path) -> anyhow::Result<Self> {
        let v: Value = registry::read_retrying(file)?
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(Value::Null);
        let list = |k: &str| -> Vec<String> {
            v[k].as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        };
        Ok(Self {
            added: list("added"),
            hidden: list("hidden"),
        })
    }

    fn save(&self) -> anyhow::Result<()> {
        let f = listed_file();
        if let Some(d) = f.parent() {
            std::fs::create_dir_all(d)?;
        }
        // One temporary file per writer, so saving at once never writes the same one.
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let tmp = f.with_extension(format!(
            "json.{}.{}.tmp",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::write(
            &tmp,
            serde_json::to_string_pretty(&json!({ "added": self.added, "hidden": self.hidden }))?
                + "\n",
        )?;
        registry::rename_retrying(&tmp, &f)
    }
}

/// The folders a client may browse and add: the home folder and the server's roots, as real
/// paths.
fn allowed(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = wire::home_dir().into_iter().collect();
    v.extend(roots.iter().cloned());
    let mut out: Vec<PathBuf> = Vec::new();
    for p in v {
        if let Ok(c) = p.canonicalize() {
            if !out.contains(&c) {
                out.push(c);
            }
        }
    }
    out
}

/// `raw` as a real folder inside one of `allowed`.
fn inside(raw: &str, allowed: &[PathBuf]) -> Result<PathBuf, RpcError> {
    let p = wire::expand_path(raw, wire::home_dir().as_deref())?;
    let c = p
        .canonicalize()
        .map_err(|_| err(ErrorKind::BadPath, format!("{} was not found", p.display())))?;
    if !c.is_dir() {
        return Err(err(
            ErrorKind::BadPath,
            format!("{} is not a folder", c.display()),
        ));
    }
    if !allowed.iter().any(|a| c.starts_with(a)) {
        return Err(err(
            ErrorKind::BadPath,
            format!(
                "{} is outside the folders this computer shares (your home folder{})",
                c.display(),
                if allowed.len() > 1 {
                    " and the server's root"
                } else {
                    ""
                }
            ),
        ));
    }
    Ok(c)
}

fn name_of(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// The folders in `path` (the home folder when none), hidden ones left out, with where you can go
/// up to and the places to start from.
pub fn dirs(path: Option<&str>, roots: &[PathBuf]) -> Res {
    let ok = allowed(roots);
    if ok.is_empty() {
        return Err(err(ErrorKind::BadPath, "no home folder is known here"));
    }
    let here = match path {
        Some(p) if !p.trim().is_empty() => inside(p, &ok)?,
        _ => ok[0].clone(),
    };
    let mut list: Vec<(String, PathBuf)> = std::fs::read_dir(&here)
        .map_err(|e| {
            err(
                ErrorKind::BadPath,
                format!("{} cannot be read: {e}", here.display()),
            )
        })?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(n, _)| !n.starts_with('.'))
        .collect();
    list.sort_by_key(|(n, _)| n.to_lowercase());
    let cut = list.len() > MAX_DIRS;
    list.truncate(MAX_DIRS);
    let parent = here
        .parent()
        .filter(|p| ok.iter().any(|a| p.starts_with(a)))
        .map(|p| p.display().to_string());
    Ok(json!({
        "path": here.display().to_string(),
        "name": name_of(&here),
        "parent": parent,
        "prism": here.join(".prism").is_dir(),
        "dirs": list.iter().map(|(n, p)| json!({
            "name": n,
            "path": p.display().to_string(),
            "prism": p.join(".prism").is_dir(),
        })).collect::<Vec<_>>(),
        "cut": cut,
        "roots": ok.iter().enumerate().map(|(i, p)| json!({
            "name": if i == 0 && wire::home_dir().is_some() { "Home".to_string() } else { name_of(p) },
            "path": p.display().to_string(),
        })).collect::<Vec<_>>(),
    }))
}

/// Put a folder on the list of projects (it need not be set up yet; `init` does that).
pub fn add(path: &str, roots: &[PathBuf]) -> Res {
    let p = inside(path, &allowed(roots))?;
    let shown = p.display().to_string();
    registry::record_local(&p);
    let mut l = Listed::read().map_err(|e| err(ErrorKind::Internal, format!("{e:#}")))?;
    l.hidden.retain(|h| *h != shown);
    if !l.added.contains(&shown) {
        l.added.push(shown.clone());
    }
    l.save()
        .map_err(|e| err(ErrorKind::Internal, format!("{e:#}")))?;
    Ok(json!({
        "path": shown,
        "name": Entry::local(shown.clone()).name(),
        "initialised": p.join(".prism/prism.toml").is_file(),
    }))
}

/// Take a project off the list; nothing on disk changes.
pub fn remove(path: &str) -> Res {
    let p = wire::expand_path(path, wire::home_dir().as_deref())?;
    let shown = p
        .canonicalize()
        .unwrap_or_else(|_| p.clone())
        .display()
        .to_string();
    let was = Registry::user()
        .forget_path(&p.display().to_string())
        .map_err(|e| err(ErrorKind::Internal, format!("{e:#}")))?
        .is_some();
    let mut l = Listed::read().map_err(|e| err(ErrorKind::Internal, format!("{e:#}")))?;
    let added = l.added.len();
    l.added
        .retain(|a| *a != shown && *a != p.display().to_string());
    if !l.hidden.contains(&shown) {
        l.hidden.push(shown);
    }
    let was = was || l.added.len() != added;
    l.save()
        .map_err(|e| err(ErrorKind::Internal, format!("{e:#}")))?;
    Ok(json!({ "removed": was }))
}

/// Where likely projects are looked for and a clone goes: the server's roots, else the usual
/// project folders of the home folder (`~/projects`, `~/Documents/projects`, `~/src`, `~/code`)
/// and the home folder itself.
fn project_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    let ok = allowed(roots);
    let home = wire::home_dir().and_then(|h| h.canonicalize().ok());
    let mut v: Vec<PathBuf> = ok
        .iter()
        .filter(|p| Some(*p) != home.as_ref())
        .cloned()
        .collect();
    if v.is_empty() {
        if let Some(h) = &home {
            for sub in ["projects", "Documents/projects", "src", "code"] {
                if let Ok(c) = h.join(sub).canonicalize() {
                    if c.is_dir() && !v.contains(&c) {
                        v.push(c);
                    }
                }
            }
            v.push(h.clone());
        }
    }
    v
}

/// The most likely projects one listing returns.
const MAX_LIKELY: usize = 300;

/// Likely projects: the folders right under the project roots that hold `.git` or `.prism`.
pub fn likely(roots: &[PathBuf]) -> Res {
    let mut out: Vec<Value> = Vec::new();
    for r in project_roots(roots) {
        let Ok(rd) = std::fs::read_dir(&r) else {
            continue;
        };
        let mut found: Vec<(String, PathBuf)> = rd
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
            .filter(|(n, p)| {
                !n.starts_with('.') && (p.join(".git").exists() || p.join(".prism").is_dir())
            })
            .collect();
        found.sort_by_key(|(n, _)| n.to_lowercase());
        for (n, p) in found {
            if out.len() >= MAX_LIKELY {
                break;
            }
            out.push(json!({
                "name": n,
                "path": p.display().to_string(),
                "git": p.join(".git").exists(),
                "prism": p.join(".prism").is_dir(),
                "plan": p.join(".prism").join("plans").is_dir(),
            }));
        }
    }
    Ok(json!({
        "projects": out,
        "root": project_roots(roots).first().map(|p| p.display().to_string()),
    }))
}

/// A git address this computer can clone: https, ssh or `git@host:path`; never an option.
fn clone_url_ok(url: &str) -> bool {
    let u = url.trim();
    !u.starts_with('-')
        && !u.chars().any(char::is_whitespace)
        && (u.starts_with("https://")
            || u.starts_with("ssh://")
            || (u.starts_with("git@") && u.contains(':')))
}

/// The folder name a clone of `url` gets: its last part without `.git`.
pub fn clone_name(url: &str) -> Option<String> {
    let last = url
        .trim()
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()?
        .trim_end_matches(".git")
        .to_string();
    let ok = !last.is_empty()
        && !last.starts_with('.')
        && last
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    ok.then_some(last)
}

/// Clone a git repository into the first project root and put it on the list.
pub fn clone(url: &str, roots: &[PathBuf]) -> Res {
    if !clone_url_ok(url) {
        return Err(err(
            ErrorKind::BadParams,
            "that is not a git address (https://..., ssh://... or git@host:path)",
        ));
    }
    let Some(name) = clone_name(url) else {
        return Err(err(
            ErrorKind::BadParams,
            "a folder name could not be made from that address",
        ));
    };
    let Some(root) = project_roots(roots).into_iter().next() else {
        return Err(err(ErrorKind::BadPath, "no projects folder is known here"));
    };
    let to = root.join(&name);
    if to.exists() {
        return Err(err(
            ErrorKind::BadPath,
            format!("{} already exists", to.display()),
        ));
    }
    let out = std::process::Command::new("git")
        .args(["clone", "--", url.trim()])
        .arg(&to)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| err(ErrorKind::Internal, format!("git could not start: {e}")))?;
    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr);
        let line = e
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim();
        return Err(err(
            ErrorKind::BadParams,
            format!("git could not clone it: {line}"),
        ));
    }
    add(&to.display().to_string(), roots)
}

#[cfg(test)]
mod clone_tests {
    use super::*;

    #[test]
    fn clone_addresses_are_checked_and_named() {
        assert!(clone_url_ok("https://github.com/a/b.git"));
        assert!(clone_url_ok("git@github.com:a/b.git"));
        assert!(!clone_url_ok("--upload-pack=x"));
        assert!(!clone_url_ok("file:///etc"));
        assert!(!clone_url_ok("https://x/a b"));
        assert_eq!(
            clone_name("https://github.com/a/shop.git").as_deref(),
            Some("shop")
        );
        assert_eq!(
            clone_name("git@github.com:a/my_app").as_deref(),
            Some("my_app")
        );
        assert_eq!(clone_name("https://github.com/a/../").as_deref(), None);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_list_that_cannot_be_read_is_an_error_not_an_empty_list() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("web-projects.json");
        assert!(
            Listed::read_from(&f).unwrap().added.is_empty(),
            "missing is empty"
        );
        std::fs::write(&f, r#"{"added":["/a"],"hidden":[]}"#).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_to_string(&f).is_ok() {
            return; // a user that ignores permissions: nothing to show
        }
        assert!(Listed::read_from(&f).is_err());
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(Listed::read_from(&f).unwrap().added, ["/a"]);
    }
}
