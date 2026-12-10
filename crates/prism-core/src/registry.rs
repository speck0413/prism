//! The workspaces this user has opened, local paths and remote `host:path`, with when each was
//! last opened. Stored per user (never inside a project) in `workspaces.json` in the state
//! directory: `$PRISM_STATE_DIR`, `<prefs folder>/state` when a settings pointer names one, `$XDG_STATE_HOME/prism`, `%LOCALAPPDATA%\prism` or
//! `~/.local/state/prism`. Every UI and CLI command that opens a workspace records it here;
//! the dashboard reads it.

use crate::detached::now;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const FILE: &str = "workspaces.json";

/// One known workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// `None` for a workspace on this machine; else the ssh host (`[user@]host`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// An absolute path for a local workspace; the path on the host for a remote one.
    pub path: String,
    /// Unix seconds.
    pub last_opened: u64,
}

impl Entry {
    pub fn local(path: impl Into<String>) -> Self {
        Self {
            host: None,
            path: plain_path(&path.into()),
            last_opened: 0,
        }
    }

    pub fn remote(host: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            host: Some(host.into()),
            path: path.into(),
            last_opened: 0,
        }
    }

    /// `host:path` for a remote workspace, else a path. A string that starts with `/`, `.`, `~`
    /// or a drive letter (`C:\`, `C:/`) or has no colon is a local path.
    pub fn parse(spec: &str) -> Self {
        if let Some((host, path)) = parse_tls_url(spec) {
            return Self::remote(host, path);
        }
        let drive = spec.len() >= 3
            && spec.as_bytes()[0].is_ascii_alphabetic()
            && &spec[1..2] == ":"
            && matches!(spec.as_bytes()[2], b'\\' | b'/');
        let local = drive || spec.starts_with(['/', '.', '~']);
        match spec.split_once(':') {
            Some((host, path)) if !local && !host.is_empty() && !path.is_empty() => {
                Self::remote(host, path)
            }
            _ => Self::local(spec),
        }
    }

    /// The identity of the entry: the path, or `host:path`.
    pub fn key(&self) -> String {
        match &self.host {
            Some(h) => spec(h, &self.path),
            None => self.path.clone(),
        }
    }

    pub fn is_remote(&self) -> bool {
        self.host.is_some()
    }

    /// The last path component: what a card is called.
    pub fn name(&self) -> String {
        let p = self.path.trim_end_matches(['/', '\\']);
        p.rsplit(['/', '\\'])
            .find(|s| !s.is_empty())
            .unwrap_or(p)
            .to_string()
    }
}

/// A Windows path without the `\\?\` prefix a canonical path carries (`\\?\C:\app` is `C:\app`):
/// people read the short one, and it is the same folder. Other paths are returned as they are.
pub fn plain_path(path: &str) -> String {
    match path.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_string(),
        _ => path.to_string(),
    }
}

/// The scheme of a workspace reached over the direct TLS transport: `tls://host:port/path`.
pub const TLS_SCHEME: &str = "tls://";

/// Split `tls://host:port/path` into the host (`tls://host:port`, which is what a remote entry
/// keeps as its host) and the path on that host (`/srv/app`, or `~/app` written as `/~/app`).
/// `None` when it is not a TLS address with a port and a path.
pub fn parse_tls_url(s: &str) -> Option<(String, String)> {
    let rest = s.strip_prefix(TLS_SCHEME)?;
    let (authority, path) = rest.split_once('/')?;
    let (host, port) = authority.rsplit_once(':')?;
    if host.is_empty()
        || host.chars().any(char::is_whitespace)
        || host.starts_with('-')
        || port.parse::<u16>().is_err()
    {
        return None;
    }
    let path = if path.starts_with('~') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    (path != "/").then(|| (format!("{TLS_SCHEME}{authority}"), path))
}

/// How a remote workspace is written: `host:path` for ssh, `tls://host:port/path` for TLS.
pub fn spec(host: &str, path: &str) -> String {
    if host.starts_with(TLS_SCHEME) {
        let sep = if path.starts_with('~') { "/" } else { "" };
        format!("{host}{sep}{path}")
    } else {
        format!("{host}:{path}")
    }
}

/// The state folder under a preferences folder that a pointer (or `$PRISM_PREFS_DIR`) names.
pub(crate) fn prefs_state() -> Option<PathBuf> {
    crate::userprefs::pointed_dir().map(|d| d.join("state"))
}

/// The per-user state directory (also holds the remote sequence numbers).
pub fn state_dir() -> PathBuf {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(d) = env("PRISM_STATE_DIR") {
        return d;
    }
    // A preferences folder chosen by the settings pointer keeps the state with it.
    if let Some(d) = prefs_state() {
        return d;
    }
    let base = if let Some(d) = env("XDG_STATE_HOME") {
        d
    } else if let Some(d) = cfg!(windows).then(|| env("LOCALAPPDATA")).flatten() {
        d
    } else {
        crate::rpc::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".local/state")
    };
    crate::compat::adopt_dir(&base.join("harness"), &base.join("prism"));
    base.join("prism")
}

/// The registry file in one state directory.
#[derive(Debug, Clone)]
pub struct Registry {
    file: PathBuf,
}

impl Registry {
    pub fn at(dir: &Path) -> Self {
        Self {
            file: dir.join(FILE),
        }
    }

    /// The registry in the user's state directory.
    pub fn user() -> Self {
        Self::at(&state_dir())
    }

    /// Every entry, newest opened first. A missing or unreadable file is empty.
    pub fn list(&self) -> Vec<Entry> {
        let mut v: Vec<Entry> = std::fs::read_to_string(&self.file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        // Entries saved with the long form of a Windows path read as the short one.
        for e in v.iter_mut().filter(|e| e.host.is_none()) {
            e.path = plain_path(&e.path);
        }
        let mut seen = std::collections::HashSet::new();
        v.retain(|e| seen.insert(e.key()));
        v.sort_by(|a, b| {
            b.last_opened
                .cmp(&a.last_opened)
                .then(a.key().cmp(&b.key()))
        });
        v
    }

    fn save(&self, entries: &[Entry]) -> Result<()> {
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let tmp = self.file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(entries)? + "\n")?;
        std::fs::rename(&tmp, &self.file)
            .with_context(|| format!("writing {}", self.file.display()))
    }

    /// Record that `entry` was opened at `at` (unix seconds): added, or its time moved up.
    pub fn touch_at(&self, entry: &Entry, at: u64) -> Result<()> {
        let mut all = self.list();
        let key = entry.key();
        match all.iter_mut().find(|e| e.key() == key) {
            Some(e) => e.last_opened = at,
            None => all.push(Entry {
                last_opened: at,
                ..entry.clone()
            }),
        }
        self.save(&all)
    }

    pub fn touch(&self, entry: &Entry) -> Result<()> {
        self.touch_at(entry, now())
    }

    /// Remove an entry by key; true when it was there. A local workspace gets back the file
    /// labels Prism's Windows sandbox gave it.
    pub fn forget(&self, key: &str) -> Result<bool> {
        let mut all = self.list();
        let before = all.len();
        for e in all.iter().filter(|e| e.key() == key && e.host.is_none()) {
            let ws = crate::workspace::Workspace::at(std::path::Path::new(&e.path));
            if let Err(why) = crate::sandbox::release(&ws) {
                eprintln!("warning: {why}");
            }
        }
        all.retain(|e| e.key() != key);
        self.save(&all)?;
        Ok(all.len() != before)
    }

    /// Forget the local entry for `path` (as typed: a trailing slash or a different spelling of
    /// an existing folder is fine). Nothing on disk is touched. None when it is not listed.
    pub fn forget_path(&self, path: &str) -> Result<Option<Entry>> {
        let trimmed = path.trim_end_matches(['/', '\\']);
        let canon = std::fs::canonicalize(path)
            .ok()
            .map(|c| c.display().to_string());
        let found = self.list().into_iter().find(|e| {
            e.host.is_none()
                && (e.path == path
                    || e.path.trim_end_matches(['/', '\\']) == trimmed
                    || canon.as_deref() == Some(e.path.as_str()))
        });
        if let Some(e) = &found {
            self.forget(&e.key())?;
        }
        Ok(found)
    }

    /// Forget every local entry whose folder is gone. Returns what was removed.
    pub fn forget_missing(&self) -> Result<Vec<Entry>> {
        let gone: Vec<Entry> = self
            .list()
            .into_iter()
            .filter(|e| e.host.is_none() && !std::path::Path::new(&e.path).is_dir())
            .collect();
        for e in &gone {
            self.forget(&e.key())?;
        }
        Ok(gone)
    }
}

/// Record a local workspace root in the user's registry. Never fails the caller: a state
/// directory that cannot be written just means the dashboard will not know the workspace.
pub fn record_local(root: &Path) {
    let abs = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let _ = Registry::user().touch(&Entry::local(abs.display().to_string()));
}

/// Record a remote workspace (`host`, `path` on it) in the user's registry, never failing.
pub fn record_remote(host: &str, path: &str) {
    let _ = Registry::user().touch(&Entry::remote(host, path));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forgetting_by_path_and_forgetting_the_missing_touch_only_the_list() {
        let dir = std::env::temp_dir().join(format!("prism-reg-forget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let here = dir.join("here");
        std::fs::create_dir_all(&here).unwrap();
        let gone = dir.join("gone").display().to_string();
        let reg = Registry::at(&dir);
        reg.touch_at(&Entry::local(here.display().to_string()), 1)
            .unwrap();
        reg.touch_at(&Entry::local(gone.clone()), 2).unwrap();
        reg.touch_at(&Entry::remote("box", "/srv/app"), 3).unwrap();
        let removed = reg.forget_missing().unwrap();
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].path, gone);
        assert_eq!(
            reg.list().len(),
            2,
            "the remote one is kept: it cannot be checked here"
        );
        assert!(reg.forget_missing().unwrap().is_empty());
        let typed = format!("{}/", here.display());
        assert_eq!(reg.forget_path(&typed).unwrap().unwrap().name(), "here");
        assert!(reg.forget_path("/nope/never").unwrap().is_none());
        assert!(here.is_dir(), "the folder itself is never touched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_windows_long_path_reads_as_the_short_one() {
        assert_eq!(plain_path(r"\\?\C:\Users\a\app"), r"C:\Users\a\app");
        assert_eq!(plain_path(r"\\?\UNC\host\share"), r"\\?\UNC\host\share");
        assert_eq!(plain_path("/home/a/app"), "/home/a/app");
        assert_eq!(Entry::local(r"\\?\D:\x").path, r"D:\x");
    }

    #[test]
    fn tls_addresses_are_remote_entries_and_round_trip() {
        let e = Entry::parse("tls://100.64.0.1:7443/srv/app");
        assert_eq!(e, Entry::remote("tls://100.64.0.1:7443", "/srv/app"));
        assert_eq!(e.key(), "tls://100.64.0.1:7443/srv/app");
        let h = Entry::parse("tls://box:7443/~/app");
        assert_eq!(h.path, "~/app");
        assert_eq!(h.key(), "tls://box:7443/~/app");
        assert_eq!(Entry::parse(&h.key()), h);
        // No port or no path: not a TLS address.
        assert_eq!(parse_tls_url("tls://box:7443"), None);
        assert_eq!(parse_tls_url("tls://box:x/srv"), None);
        assert_eq!(Entry::parse("box:/srv").key(), "box:/srv");
    }

    #[test]
    fn specs_split_into_host_and_path_unless_they_look_local() {
        assert_eq!(
            Entry::parse("box:/srv/app"),
            Entry::remote("box", "/srv/app")
        );
        assert_eq!(
            Entry::parse("me@box:~/app"),
            Entry::remote("me@box", "~/app")
        );
        assert_eq!(Entry::parse("/home/x/app"), Entry::local("/home/x/app"));
        assert_eq!(Entry::parse("./a:b"), Entry::local("./a:b"));
        assert_eq!(Entry::parse("C:\\work\\app"), Entry::local("C:\\work\\app"));
        assert_eq!(Entry::parse("C:/work"), Entry::local("C:/work"));
        assert_eq!(Entry::parse("plain"), Entry::local("plain"));
    }

    #[test]
    fn names_are_the_last_path_component() {
        assert_eq!(Entry::local("/a/web-shop/").name(), "web-shop");
        assert_eq!(Entry::remote("h", "~/x/api").name(), "api");
        assert_eq!(Entry::local("C:\\w\\app").name(), "app");
    }

    #[test]
    fn touch_adds_moves_up_and_survives_a_reload() {
        let d = tempfile::tempdir().unwrap();
        let r = Registry::at(d.path());
        assert!(r.list().is_empty());
        r.touch_at(&Entry::local("/a"), 10).unwrap();
        r.touch_at(&Entry::remote("h", "/b"), 20).unwrap();
        r.touch_at(&Entry::local("/a"), 30).unwrap();
        let again = Registry::at(d.path()).list();
        assert_eq!(
            again.iter().map(Entry::key).collect::<Vec<_>>(),
            ["/a", "h:/b"]
        );
        assert_eq!(again[0].last_opened, 30);
        assert!(!r.forget("nope").unwrap());
        assert!(r.forget("h:/b").unwrap());
        assert_eq!(r.list().len(), 1);
    }

    #[test]
    fn a_project_whose_folder_is_gone_can_be_removed() {
        let d = tempfile::tempdir().unwrap();
        let r = Registry::at(d.path());
        let gone = d.path().join("gone").display().to_string();
        r.touch_at(&Entry::local(gone.clone()), 1).unwrap();
        assert_eq!(r.list().len(), 1);
        assert!(r.forget(&gone).unwrap());
        assert!(r.list().is_empty());
    }

    #[test]
    fn a_corrupt_file_reads_as_empty_and_is_replaced_by_the_next_write() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(FILE), "not json").unwrap();
        let r = Registry::at(d.path());
        assert!(r.list().is_empty());
        r.touch_at(&Entry::local("/a"), 1).unwrap();
        assert_eq!(r.list().len(), 1);
    }
}
