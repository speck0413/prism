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

/// How often, and how long apart, a read or a rename that a concurrent save made fail is tried
/// again (about two seconds in all).
const RETRIES: u32 = 100;
const RETRY_WAIT: std::time::Duration = std::time::Duration::from_millis(20);

/// The text of a state file. `None` when it is missing or is not text. Any other failure is an
/// error, never "empty": a caller that saves what it read would otherwise wipe the file. On
/// Windows a read can fail for a moment while another process renames a new file over it, so it
/// is tried again for about two seconds first.
pub fn read_retrying(file: &Path) -> Result<Option<String>> {
    let mut tries = 0;
    loop {
        match std::fs::read_to_string(file) {
            Ok(t) => return Ok(Some(t)),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidData
                ) =>
            {
                return Ok(None)
            }
            Err(e) if tries >= RETRIES => {
                return Err(e).with_context(|| format!("reading {}", file.display()))
            }
            Err(_) => {
                tries += 1;
                std::thread::sleep(RETRY_WAIT);
            }
        }
    }
}

/// Rename `tmp` over `dest`. On Windows that fails for a moment (sharing violation, access
/// denied) while someone else reads or renames `dest`, so it is tried again first. A temporary
/// file that could not be moved is removed.
pub fn rename_retrying(tmp: &Path, dest: &Path) -> Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(tmp, dest) {
            Ok(()) => return Ok(()),
            Err(_) if tries < RETRIES => {
                tries += 1;
                std::thread::sleep(RETRY_WAIT);
            }
            Err(e) => {
                let _ = std::fs::remove_file(tmp);
                return Err(e).with_context(|| format!("writing {}", dest.display()));
            }
        }
    }
}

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

/// How a remote workspace is written: `host:path`.
pub fn spec(host: &str, path: &str) -> String {
    format!("{host}:{path}")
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

    /// Every entry, newest opened first, for showing. A missing file or one that is not a
    /// registry is empty, and so is one that stays unreadable: code that goes on to save must
    /// use `load`, which says so instead.
    pub fn list(&self) -> Vec<Entry> {
        self.load().unwrap_or_default()
    }

    /// Like `list`, but a file that exists and cannot be read is an error, never an empty list:
    /// saving that empty list back would wipe the registry. On Windows a read can fail for a
    /// moment while another process renames a new registry over the file, so it is retried.
    pub fn load(&self) -> Result<Vec<Entry>> {
        let text = read_retrying(&self.file)?.unwrap_or_default();
        let mut v: Vec<Entry> = serde_json::from_str(&text).unwrap_or_default();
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
        Ok(v)
    }

    fn save(&self, entries: &[Entry]) -> Result<()> {
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        // One temporary file per writer: processes saving at once must not write the same one.
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let tmp = self.file.with_extension(format!(
            "json.{}.{}.tmp",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::write(&tmp, serde_json::to_string_pretty(entries)? + "\n")?;
        rename_retrying(&tmp, &self.file)
    }

    /// Record that `entry` was opened at `at` (unix seconds): added, or its time moved up.
    pub fn touch_at(&self, entry: &Entry, at: u64) -> Result<()> {
        let mut all = self.load()?;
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
        let mut all = self.load()?;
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
    fn saving_at_once_never_leaves_a_half_written_registry() {
        let d = tempfile::tempdir().unwrap();
        let r = Registry::at(d.path());
        let entries: Vec<Entry> = (0..40)
            .map(|i| Entry::local(format!("/some/long/project/path/number/{i}")))
            .collect();
        r.save(&entries).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = {
            let (r, stop) = (r.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    assert_eq!(r.list().len(), 40, "a reader saw a broken registry");
                }
            })
        };
        let writers: Vec<_> = (0..6)
            .map(|_| {
                let (r, e) = (r.clone(), entries.clone());
                std::thread::spawn(move || {
                    for _ in 0..150 {
                        r.save(&e).unwrap();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        reader.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_registry_that_cannot_be_read_is_never_saved_over_as_empty() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let r = Registry::at(d.path());
        r.touch_at(&Entry::local("/a"), 1).unwrap();
        let file = d.path().join(FILE);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_to_string(&file).is_ok() {
            return; // running as a user that ignores permissions: nothing to show
        }
        assert!(r.touch_at(&Entry::local("/b"), 2).is_err());
        assert!(r.forget("/a").is_err());
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(r.list().len(), 1, "the saved entry is still there");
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
