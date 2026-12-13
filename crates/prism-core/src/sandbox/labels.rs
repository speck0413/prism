//! Which paths carry which integrity label while Prism's Windows sandbox is in use, and undoing
//! it. The sandbox runs at low integrity; a label decides what it may do with a path:
//!
//! - the user folder is shut ([`Kind::Shut`]: inside it, nothing can be read or written),
//! - the workspace, Prism's cache, the backend's profile folder and write grants are open
//!   ([`Kind::Writable`]),
//! - toolchain folders inside the user folder and `.prism/` are readable ([`Kind::ReadOnly`]),
//! - a blind run's tests are shut inside the workspace ([`Kind::Hidden`]),
//! - every folder between the user folder and an open one lets tools walk through it (its own
//!   name and list are readable, what it holds stays shut: [`Kind::Shut`] too).
//!
//! Labels persist on disk, so they are set once and recorded in a marker the agent cannot write:
//! one in `.prism/` for the workspace's paths and one in Prism's own folder for the user-wide
//! ones. The next call, or the next start after a crash, takes back what is no longer wanted.
//! The logic is plain code over [`Os`], so it is tested everywhere; only `WinOs` touches real
//! labels.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The marker file's name (in `.prism/`, and in Prism's own folder for the user-wide one).
pub const MARKER: &str = "sandbox-labels.json";

/// What a path is for the sandbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Readable and writable.
    Writable,
    /// Readable, not writable.
    ReadOnly,
    /// Neither, inside a writable folder.
    Hidden,
    /// The folder itself is readable (name, list), everything inside it is shut.
    Shut,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub path: PathBuf,
    pub kind: Kind,
}

impl Entry {
    pub fn new(path: &Path, kind: Kind) -> Entry {
        Entry {
            path: path.to_path_buf(),
            kind,
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Marker {
    entries: Vec<Entry>,
    /// The user-wide marker: the workspaces whose sandbox needs the user-wide labels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    workspaces: Vec<PathBuf>,
}

/// The operations on real labels.
pub trait Os {
    /// Give `path` the label of `kind`; `None` takes Prism's label away again.
    fn set(&mut self, path: &Path, kind: Option<Kind>) -> Result<(), String>;
    /// Whether `path` already carries the label of `kind` (a cheap read of one path).
    fn has(&self, path: &Path, kind: Kind) -> bool;
}

// Only an absent marker means there are no labels. Preserve an unreadable
// one for recovery instead of overwriting or deleting the only record.
fn read(marker: &Path) -> Result<Marker, String> {
    match std::fs::read(marker) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", marker.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Marker::default()),
        Err(e) => Err(format!("{}: {e}", marker.display())),
    }
}

fn write(marker: &Path, m: &Marker) -> Result<(), String> {
    if let Some(d) = marker.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let text = serde_json::to_string_pretty(m).map_err(|e| e.to_string())?;
    std::fs::write(marker, text).map_err(|e| format!("could not write the sandbox marker: {e}"))
}

/// The labelled paths a marker records (for Check setup and tests).
pub fn recorded(marker: &Path) -> Vec<Entry> {
    read(marker).unwrap_or_default().entries
}

fn depth(p: &Path) -> usize {
    p.components().count()
}

/// The folders strictly between `top` and `p`, outermost first (empty when `p` is not inside
/// `top`).
pub fn between(top: &Path, p: &Path) -> Vec<PathBuf> {
    if !p.starts_with(top) || p == top {
        return Vec::new();
    }
    let mut out: Vec<PathBuf> = p
        .ancestors()
        .skip(1)
        .take_while(|a| *a != top)
        .map(Path::to_path_buf)
        .collect();
    out.reverse();
    out
}

/// Make the labels on disk what `want` says: first take Prism's label off whatever the marker
/// lists that is no longer wanted (a revoked grant, a call that crashed), the deepest first, then
/// label what is missing, the outermost first. The marker lists everything labelled at every
/// moment, so a crash halfway is undone next time. `optional` paths (toolchain folders) are
/// skipped when they cannot be labelled, since they only make more tools work.
pub fn sync(
    marker: &Path,
    want: &[Entry],
    optional: &[Entry],
    os: &mut dyn Os,
) -> Result<(), String> {
    let mut m = read(marker)?;
    let all: Vec<&Entry> = want.iter().chain(optional).collect();
    let mut stale: Vec<Entry> = m
        .entries
        .iter()
        .filter(|e| !all.contains(e))
        .cloned()
        .collect();
    stale.sort_by_key(|e| std::cmp::Reverse(depth(&e.path)));
    for e in &stale {
        if e.path.exists() {
            os.set(&e.path, None)?;
        }
        m.entries.retain(|x| x != e);
        write(marker, &m)?;
    }
    let mut todo: Vec<(&Entry, bool)> = want
        .iter()
        .map(|e| (e, true))
        .chain(optional.iter().map(|e| (e, false)))
        .collect();
    todo.sort_by_key(|(e, _)| depth(&e.path));
    for (e, needed) in todo {
        let known = m.entries.contains(e);
        if known && os.has(&e.path, e.kind) {
            continue;
        }
        if !known {
            m.entries.push(e.clone());
            write(marker, &m)?;
        }
        if let Err(err) = os.set(&e.path, Some(e.kind)) {
            if needed {
                return Err(err);
            }
            m.entries.retain(|x| x != e);
            write(marker, &m)?;
        }
    }
    Ok(())
}

/// Take every label the marker lists away (the deepest first) and remove the marker.
pub fn release(marker: &Path, os: &mut dyn Os) -> Result<(), String> {
    let mut m = read(marker)?;
    m.entries.sort_by_key(|e| std::cmp::Reverse(depth(&e.path)));
    let mut first_err = None;
    for e in &m.entries {
        if e.path
            .try_exists()
            .map_err(|err| format!("{}: {err}", e.path.display()))?
        {
            if let Err(err) = os.set(&e.path, None) {
                first_err.get_or_insert(err);
            }
        }
    }
    if let Some(e) = first_err {
        return Err(e);
    }
    match std::fs::remove_file(marker) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", marker.display())),
    }
}

/// Uninstall runs outside any project. The user-wide marker knows every
/// workspace, including ones no longer in the dashboard. Keep it until all
/// their labels are gone so that a failed uninstall can safely be retried.
pub fn release_all(global: &Path, os: &mut dyn Os) -> Result<(), String> {
    let mut roots = read(global)?.workspaces;
    roots.sort_by_key(|p| std::cmp::Reverse(depth(p)));
    for root in roots {
        let ws = crate::workspace::Workspace::at(root);
        release(&ws.dir().join(MARKER), os)?;
    }
    release(global, os)
}

/// Record that `ws` uses the user-wide labels of `marker`.
pub fn add_workspace(marker: &Path, ws: &Path) -> Result<(), String> {
    let mut m = read(marker)?;
    // A workspace folder that is gone took its labels with it.
    m.workspaces.retain(|w| w.exists());
    if !m.workspaces.iter().any(|w| w == ws) {
        m.workspaces.push(ws.to_path_buf());
        write(marker, &m)?;
    }
    Ok(())
}

/// `ws` no longer uses them; true when no workspace does any more (the caller then releases the
/// user-wide labels).
pub fn remove_workspace(marker: &Path, ws: &Path) -> Result<bool, String> {
    let mut m = read(marker)?;
    m.workspaces.retain(|w| w != ws && w.exists());
    let none = m.workspaces.is_empty();
    if marker.exists() {
        write(marker, &m)?;
    }
    Ok(none)
}

/// The real labels.
#[cfg(windows)]
pub struct WinOs;

#[cfg(windows)]
fn label_of(kind: Kind) -> super::windows::Label {
    use super::windows::Label;
    match kind {
        Kind::Writable => Label::Low,
        Kind::ReadOnly => Label::Medium {
            no_read: false,
            children_only: false,
        },
        Kind::Hidden => Label::Medium {
            no_read: true,
            children_only: false,
        },
        Kind::Shut => Label::Medium {
            no_read: true,
            children_only: true,
        },
    }
}

#[cfg(windows)]
impl Os for WinOs {
    fn set(&mut self, path: &Path, kind: Option<Kind>) -> Result<(), String> {
        use super::windows::{set_label, Label};
        set_label(path, kind.map_or(Label::Inherit, label_of))
    }

    fn has(&self, path: &Path, kind: Kind) -> bool {
        use super::windows::{label_parts, own_label};
        let mut want = label_parts(label_of(kind));
        if !path.is_dir() {
            // A file's label does not pass anything on.
            want = want.map(|(r, m, _)| (r, m, false));
        }
        own_label(path).ok().flatten() == want
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Labels in memory; `calls` lists the writes.
    #[derive(Default)]
    struct Fake {
        labels: BTreeMap<PathBuf, Kind>,
        calls: Vec<(PathBuf, Option<Kind>)>,
        fail: Vec<PathBuf>,
    }
    impl Os for Fake {
        fn set(&mut self, path: &Path, kind: Option<Kind>) -> Result<(), String> {
            if self.fail.iter().any(|f| f == path) {
                return Err(format!("cannot label {}", path.display()));
            }
            self.calls.push((path.to_path_buf(), kind));
            match kind {
                Some(k) => self.labels.insert(path.to_path_buf(), k),
                None => self.labels.remove(path),
            };
            Ok(())
        }
        fn has(&self, path: &Path, kind: Kind) -> bool {
            self.labels.get(path) == Some(&kind)
        }
    }

    #[test]
    fn labels_are_set_once_outermost_first_and_the_marker_lists_them() {
        let t = tempfile::tempdir().unwrap();
        let (home, ws) = (t.path().to_path_buf(), t.path().join("p/app"));
        let prism = ws.join(".prism");
        std::fs::create_dir_all(prism.join("tmp")).unwrap();
        let marker = prism.join(MARKER);
        let want = [
            Entry::new(&prism, Kind::ReadOnly),
            Entry::new(&ws, Kind::Writable),
            Entry::new(&home, Kind::Shut),
            Entry::new(&prism.join("tmp"), Kind::Writable),
        ];
        let mut os = Fake::default();
        sync(&marker, &want, &[], &mut os).unwrap();
        let order: Vec<_> = os.calls.iter().map(|c| c.0.clone()).collect();
        assert_eq!(
            order,
            [home.clone(), ws.clone(), prism.clone(), prism.join("tmp")]
        );
        assert_eq!(recorded(&marker).len(), 4);
        os.calls.clear();
        sync(&marker, &want, &[], &mut os).unwrap();
        assert!(os.calls.is_empty(), "nothing to do the second time");
        // Someone took the workspace label away: only it is set again.
        os.labels.remove(&ws);
        sync(&marker, &want, &[], &mut os).unwrap();
        assert_eq!(os.calls, [(ws.clone(), Some(Kind::Writable))]);
    }

    #[test]
    fn a_revoked_grant_and_a_crash_are_undone_at_the_next_sync() {
        let t = tempfile::tempdir().unwrap();
        let (ws, grant) = (t.path().join("ws"), t.path().join("g"));
        let prism = ws.join(".prism");
        std::fs::create_dir_all(&prism).unwrap();
        std::fs::create_dir_all(&grant).unwrap();
        let marker = prism.join(MARKER);
        let mut os = Fake::default();
        let base = vec![
            Entry::new(&ws, Kind::Writable),
            Entry::new(&prism, Kind::ReadOnly),
        ];
        let mut with = base.clone();
        with.push(Entry::new(&grant, Kind::Writable));
        sync(&marker, &with, &[], &mut os).unwrap();
        assert!(os.has(&grant, Kind::Writable));
        // The app dies here; the next start knows only the marker.
        let mut os2 = Fake {
            labels: os.labels.clone(),
            ..Fake::default()
        };
        sync(&marker, &base, &[], &mut os2).unwrap();
        assert!(
            !os2.labels.contains_key(&grant),
            "the grant's label is gone"
        );
        assert_eq!(os2.calls, [(grant.clone(), None)]);
        assert_eq!(recorded(&marker), base);
        release(&marker, &mut os2).unwrap();
        assert!(os2.labels.is_empty());
        assert!(!marker.exists());
        release(&marker, &mut os2).unwrap();
    }

    #[test]
    fn a_toolchain_folder_that_cannot_be_labelled_is_skipped_but_a_needed_one_stops() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let marker = t.path().join(MARKER);
        let mut os = Fake {
            fail: vec![b.clone()],
            ..Fake::default()
        };
        let opt = [Entry::new(&b, Kind::ReadOnly)];
        sync(&marker, &[Entry::new(&a, Kind::Writable)], &opt, &mut os).unwrap();
        assert_eq!(recorded(&marker), [Entry::new(&a, Kind::Writable)]);
        assert!(sync(&marker, &[Entry::new(&b, Kind::Writable)], &[], &mut os).is_err());
    }

    #[test]
    fn the_user_wide_labels_end_with_the_last_workspace() {
        let t = tempfile::tempdir().unwrap();
        let marker = t.path().join(MARKER);
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        add_workspace(&marker, &a).unwrap();
        add_workspace(&marker, &b).unwrap();
        add_workspace(&marker, &a).unwrap();
        assert!(!remove_workspace(&marker, &a).unwrap());
        // A workspace that was deleted no longer holds the user-wide labels.
        std::fs::remove_dir_all(&b).unwrap();
        assert!(remove_workspace(&marker, Path::new("/elsewhere")).unwrap());
    }

    #[test]
    fn removing_a_project_whose_folder_is_gone_still_drops_it() {
        let t = tempfile::tempdir().unwrap();
        let marker = t.path().join(MARKER);
        let a = t.path().join("a");
        std::fs::create_dir_all(&a).unwrap();
        add_workspace(&marker, &a).unwrap();
        std::fs::remove_dir_all(&a).unwrap();
        assert!(remove_workspace(&marker, &a).unwrap());
        assert!(read(&marker).unwrap().workspaces.is_empty());
    }

    #[test]
    fn uninstall_undoes_every_workspace_before_the_user_folder_and_keeps_project_files() {
        let dir = tempfile::tempdir().unwrap();
        let global = dir.path().join("local").join(MARKER);
        let mut os = Fake::default();
        sync(&global, &[Entry::new(dir.path(), Kind::Shut)], &[], &mut os).unwrap();
        let roots = [dir.path().join("a"), dir.path().join("a/b")];
        for root in &roots {
            let prism = root.join(".prism");
            std::fs::create_dir_all(&prism).unwrap();
            std::fs::write(prism.join("prism.toml"), "my settings").unwrap();
            std::fs::write(root.join("work"), "mine").unwrap();
            add_workspace(&global, root).unwrap();
            let labels = [
                Entry::new(root, Kind::Writable),
                Entry::new(&prism, Kind::ReadOnly),
            ];
            sync(&prism.join(MARKER), &labels, &[], &mut os).unwrap();
        }
        // The list of recently opened projects need not exist. A deleted
        // workspace may still be in the sandbox's own list.
        add_workspace(&global, &dir.path().join("gone")).unwrap();
        os.calls.clear();
        release_all(&global, &mut os).unwrap();
        assert!(os.labels.is_empty(), "{:?}", os.labels);
        assert_eq!(os.calls.first().unwrap().0, roots[1].join(".prism"));
        assert_eq!(os.calls.last().unwrap().0, dir.path());
        assert!(!global.exists());
        for root in roots {
            assert!(!root.join(".prism").join(MARKER).exists());
            assert_eq!(std::fs::read_to_string(root.join("work")).unwrap(), "mine");
            assert_eq!(
                std::fs::read_to_string(root.join(".prism/prism.toml")).unwrap(),
                "my settings"
            );
        }
        os.calls.clear();
        release_all(&global, &mut os).unwrap();
        assert!(os.calls.is_empty());
    }

    #[test]
    fn uninstall_keeps_the_markers_when_a_label_cannot_be_removed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("app");
        let global = dir.path().join(MARKER);
        let project = root.join(".prism").join(MARKER);
        let mut os = Fake::default();
        sync(&global, &[Entry::new(dir.path(), Kind::Shut)], &[], &mut os).unwrap();
        sync(&project, &[Entry::new(&root, Kind::Writable)], &[], &mut os).unwrap();
        add_workspace(&global, &root).unwrap();
        os.fail.push(root.clone());
        assert!(release_all(&global, &mut os).is_err());
        assert!(global.exists() && project.exists());
        assert!(os.has(dir.path(), Kind::Shut));
        os.fail.clear();
        release_all(&global, &mut os).unwrap();
        assert!(os.labels.is_empty());
        assert!(!global.exists() && !project.exists());
    }

    #[test]
    fn undo_does_not_discard_an_unreadable_or_invalid_marker() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join(MARKER);
        let mut os = Fake::default();
        std::fs::write(&marker, "{").unwrap();
        assert!(release(&marker, &mut os).is_err());
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "{");
        std::fs::remove_file(&marker).unwrap();
        std::fs::create_dir(&marker).unwrap();
        assert!(release_all(&marker, &mut os).is_err());
        assert!(marker.is_dir());
    }

    #[test]
    fn between_lists_the_folders_to_walk_through() {
        let b = between(Path::new("/h"), Path::new("/h/x/y/ws"));
        assert_eq!(b, [PathBuf::from("/h/x"), PathBuf::from("/h/x/y")]);
        assert!(between(Path::new("/h"), Path::new("/other/ws")).is_empty());
        assert!(between(Path::new("/h"), Path::new("/h")).is_empty());
    }
}
