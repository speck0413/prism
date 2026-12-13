//! The prism's temp files. Everything an agent call or a gate creates lives in its own folder
//! `<workspace>/.prism/tmp/<call-id>/` (or under `[temp] dir`), never in the system's temp
//! folder, which is RAM on many hosts. The folder is removed when the call ends, however it ends;
//! what a killed prism leaves is swept at the next start, and `prism clean` removes it on
//! request. Only folders with the marker file written here (and links in the link folder) are
//! ever removed.
//!
//! Claude's sandbox needs `TMPDIR` short (a unix socket path holds at most 107 bytes), so when the
//! folder's path is long the call folder is made in `~/.prism-t` instead (on disk), or in
//! `$XDG_RUNTIME_DIR` when that folder cannot be made. It is a real folder, never a symlink: the
//! sandbox's `bwrap` cannot make a mount point below a path that goes through a link, so every
//! command failed once Claude needed one.

use crate::config::TempConfig;
use crate::workspace::Workspace;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

/// The file that marks a folder as the prism's own; it holds the owning process's id.
pub const MARKER: &str = ".prism-call";
/// Overrides the folder of the short call folders (tests; it defaults to `~/.prism-t`).
pub const LINK_DIR_ENV: &str = "PRISM_LINK_DIR";

/// Longest path (bytes) used as `TMPDIR` as it is.
#[cfg(unix)]
const MAX_TMP_PATH: usize = 40;

static CONF: Mutex<Option<TempConfig>> = Mutex::new(None);
static LIVE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static COUNTER: AtomicU64 = AtomicU64::new(0);

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Use this `[temp]` section from now on (set when the workspace's config is loaded).
pub fn configure(c: &TempConfig) {
    *held(&CONF) = Some(c.clone());
}

fn conf() -> TempConfig {
    held(&CONF).clone().unwrap_or_default()
}

/// The folder all call folders are made in.
pub fn base_dir(ws: &Workspace) -> PathBuf {
    let c = conf();
    if c.dir.trim().is_empty() {
        return ws.dir().join("tmp");
    }
    let p = PathBuf::from(c.dir.trim());
    if p.is_absolute() {
        p
    } else {
        ws.root.join(p)
    }
}

/// The folder of the short call folders.
pub fn link_root() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os(LINK_DIR_ENV) {
        return Some(PathBuf::from(d));
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".prism-t"))
}

/// One call's temp folder. Dropping it removes it.
#[derive(Debug)]
pub struct CallTmp {
    dir: PathBuf,
    owned: bool,
    spool: Option<PathBuf>,
}

impl CallTmp {
    /// Make the folder for one call. When it cannot be made the call uses the base folder as it
    /// is, and nothing is removed afterwards.
    pub fn new(ws: &Workspace) -> Self {
        Self::with_short_root(ws, link_root().as_deref())
    }

    fn with_short_root(ws: &Workspace, links: Option<&Path>) -> Self {
        let base = crate::sandbox::ensure_tmp(ws);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let id = format!(
            "{:08x}",
            fnv(&format!("{}-{n}-{nanos}", std::process::id())) as u32
        );
        let long = base.join(&id);
        let dir = short_dirs(&long, &id, links)
            .into_iter()
            .chain([long])
            .find(|d| make_dir(d));
        let Some(dir) = dir else {
            return Self {
                dir: base,
                owned: false,
                spool: None,
            };
        };
        held(&LIVE).push(dir.clone());
        Self {
            dir,
            owned: true,
            spool: None,
        }
    }

    /// Tool results must be readable inside the workspace even when TMPDIR was shortened.
    pub(crate) fn spool_dir(&mut self, ws: &Workspace) -> Option<&Path> {
        let base = ws.dir().join("tmp");
        if !self.owned || base.is_symlink() || ws.dir().is_symlink() {
            return None;
        }
        if self.dir.parent() == Some(&base) {
            return Some(&self.dir);
        }
        let dir = base.join(self.dir.file_name()?);
        if !make_dir(&dir) {
            return None;
        }
        held(&LIVE).push(dir.clone());
        self.spool = Some(dir);
        self.spool.as_deref()
    }

    /// What `TMPDIR` is set to.
    pub fn env_path(&self) -> &Path {
        &self.dir
    }

    /// The folder itself (the same as [`CallTmp::env_path`]).
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for CallTmp {
    fn drop(&mut self) {
        if !self.owned {
            return;
        }
        for dir in std::iter::once(&self.dir).chain(&self.spool) {
            let _ = std::fs::remove_dir_all(dir);
            held(&LIVE).retain(|d| d != dir);
        }
    }
}

/// Remove every call folder of this process (the run is being stopped by a signal, where drops
/// do not run).
pub fn remove_live() {
    for d in held(&LIVE).clone() {
        let _ = std::fs::remove_dir_all(d);
    }
}

fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x100000001b3);
    }
    h
}

/// Folders for a call where the path is short enough for `TMPDIR`, best first; none when `long` is
/// short enough already.
#[cfg(unix)]
fn short_dirs(long: &Path, id: &str, links: Option<&Path>) -> Vec<PathBuf> {
    if long.as_os_str().len() <= MAX_TMP_PATH {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(r) = links {
        out.push(r.join(id));
    }
    if let Some(x) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
        out.push(x.join(format!("hx{id}")));
    }
    out.retain(|d| d.as_os_str().len() <= MAX_TMP_PATH);
    out
}

#[cfg(not(unix))]
fn short_dirs(_long: &Path, _id: &str, _links: Option<&Path>) -> Vec<PathBuf> {
    Vec::new()
}

/// Make the call folder (and its parents) with its marker. A folder that is already there is not
/// ours, so it is refused and left alone.
fn make_dir(dir: &Path) -> bool {
    let made = dir
        .parent()
        .is_some_and(|p| std::fs::create_dir_all(p).is_ok())
        && std::fs::create_dir(dir).is_ok();
    if made && std::fs::write(dir.join(MARKER), std::process::id().to_string()).is_err() {
        let _ = std::fs::remove_dir_all(dir);
        return false;
    }
    made
}

/// One stale thing the prism made.
#[derive(Debug, Clone, PartialEq)]
pub struct Stale {
    pub path: PathBuf,
    pub bytes: u64,
    /// A short link (its folder goes with it), else a call folder.
    pub is_link: bool,
}

fn owner_pid(dir: &Path) -> Option<u32> {
    std::fs::read_to_string(dir.join(MARKER))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// A marked folder whose owner is gone and which is older than `max_age`.
fn stale_dir(dir: &Path, max_age: Duration) -> bool {
    let Some(pid) = owner_pid(dir) else {
        return false;
    };
    if pid == std::process::id() || crate::runstate::pid_alive(pid) {
        return false;
    }
    let age = std::fs::metadata(dir.join(MARKER))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .unwrap_or_default();
    age >= max_age
}

pub fn dir_size(p: &Path) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(p) else {
        return 0;
    };
    if m.is_dir() {
        std::fs::read_dir(p)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| dir_size(&e.path()))
            .sum()
    } else {
        m.len()
    }
}

/// What is stale in `bases` (call-folder parents) and in the short-folder root.
pub fn find_stale(bases: &[PathBuf], links: Option<&Path>, max_age: Duration) -> Vec<Stale> {
    let mut out: Vec<Stale> = Vec::new();
    if let Some(root) = links {
        for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
            let p = e.path();
            let ft = e.file_type();
            // A call folder made here (a stale one is swept like any other); anything else in
            // that folder, but the links an older prism left, is not ours.
            if ft.as_ref().is_ok_and(|t| t.is_dir()) {
                if stale_dir(&p, max_age) {
                    out.push(Stale {
                        bytes: dir_size(&p),
                        path: p,
                        is_link: false,
                    });
                }
                continue;
            }
            if !ft.is_ok_and(|t| t.is_symlink()) {
                continue;
            }
            let target = std::fs::read_link(&p).unwrap_or_default();
            let stale = if target.exists() {
                stale_dir(&target, max_age)
            } else {
                true
            };
            if stale {
                let bytes = dir_size(&target);
                out.push(Stale {
                    path: p,
                    bytes,
                    is_link: true,
                });
            }
        }
    }
    for base in bases {
        for e in std::fs::read_dir(base).into_iter().flatten().flatten() {
            let p = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir())
                && stale_dir(&p, max_age)
                && !out.iter().any(|s| s.is_link && link_target(s) == p)
            {
                let bytes = dir_size(&p);
                out.push(Stale {
                    path: p,
                    bytes,
                    is_link: false,
                });
            }
        }
    }
    out
}

fn link_target(s: &Stale) -> PathBuf {
    std::fs::read_link(&s.path).unwrap_or_default()
}

/// Remove one stale thing.
pub fn remove(s: &Stale) {
    if s.is_link {
        let target = link_target(s);
        // The folder is removed only when it still carries the marker.
        if owner_pid(&target).is_some() {
            let _ = std::fs::remove_dir_all(&target);
        }
        let _ = std::fs::remove_file(&s.path);
    } else {
        let _ = std::fs::remove_dir_all(&s.path);
    }
}

/// At startup: remove this workspace's stale temp and the stale links, once per process.
pub fn sweep(ws: &Workspace) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let age = Duration::from_secs(conf().max_age_hours.saturating_mul(3600));
        let links = link_root();
        let mut bases = vec![base_dir(ws)];
        let local = ws.dir().join("tmp");
        if bases[0] != local {
            bases.push(local);
        }
        for s in find_stale(&bases, links.as_deref(), age) {
            remove(&s);
        }
    });
}

/// Remove what is stale now (tests drive the sweep without its once-per-process guard).
#[cfg(test)]
fn sweep_now(ws: &Workspace, links: &Path, age: Duration) {
    for s in find_stale(&[base_dir(ws)], Some(links), age) {
        remove(&s);
    }
}

/// The `[temp]` folders of the workspaces the user has opened on this machine.
pub fn known_bases() -> Vec<PathBuf> {
    crate::registry::Registry::user()
        .list()
        .into_iter()
        .filter(|e| e.host.is_none())
        .map(|e| {
            PathBuf::from(e.path)
                .join(crate::workspace::DIR)
                .join("tmp")
        })
        .collect()
}

/// `prism doctor`: a warning, in plain words, when the system's temp folder is RAM and large.
pub fn ram_warning(mounts: &str, dir: &Path, used: u64, ram: u64, warn_mb: u64) -> Option<String> {
    let dir = dir.to_string_lossy();
    let fstype = mounts
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (f.len() > 2).then(|| (f[1].to_string(), f[2].to_string()))
        })
        .filter(|(mp, _)| dir == *mp || dir.starts_with(&format!("{}/", mp.trim_end_matches('/'))))
        .max_by_key(|(mp, _)| mp.len())?
        .1;
    if fstype != "tmpfs" {
        return None;
    }
    let big = used > warn_mb.saturating_mul(1 << 20) || (ram > 0 && used > ram / 10);
    big.then(|| {
        format!(
            "warning: {} is kept in memory and holds {:.1} GB, which can starve this machine. \
             Run `prism clean`, and delete what other programs left there.",
            dir,
            used as f64 / (1u64 << 30) as f64
        )
    })
}

/// Human size: `1.5 MB`.
pub fn size_text(b: u64) -> String {
    const U: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < 3 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The "short" side must fit even when the runner's TMPDIR alone exceeds MAX_TMP_PATH.
    fn short_root() -> tempfile::TempDir {
        if cfg!(unix) {
            tempfile::tempdir_in("/tmp").unwrap()
        } else {
            tempfile::tempdir().unwrap()
        }
    }

    fn deep_ws(d: &Path) -> Workspace {
        let ws = Workspace::at(d.join("a-long-workspace-folder-name-for-a-long-path"));
        std::fs::create_dir_all(ws.dir()).unwrap();
        ws
    }

    #[test]
    fn a_long_path_gets_a_short_real_call_folder_never_a_link() {
        let d = tempfile::tempdir().unwrap();
        let ws = deep_ws(d.path());
        let short = short_root();
        let t = CallTmp::with_short_root(&ws, Some(short.path()));
        let dir = t.dir().to_path_buf();
        assert_eq!(t.env_path(), dir);
        #[cfg(unix)]
        {
            assert_eq!(dir.parent(), Some(short.path()));
            assert!(dir.as_os_str().len() <= MAX_TMP_PATH);
        }
        #[cfg(not(unix))]
        assert_eq!(dir.parent(), Some(base_dir(&ws).as_path()));
        assert!(dir.join(MARKER).exists());
        let m = std::fs::symlink_metadata(&dir).unwrap();
        assert!(m.is_dir() && !m.file_type().is_symlink(), "{m:?}");
        drop(t);
        assert!(!dir.exists());
    }

    #[test]
    fn a_short_path_keeps_the_call_folder_in_the_workspace() {
        let d = short_root();
        let ws = Workspace::at(d.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        let t = CallTmp::new(&ws);
        let dir = t.dir().to_path_buf();
        assert!(dir.starts_with(base_dir(&ws)) && dir.join(MARKER).exists());
        drop(t);
        assert!(!dir.exists());
    }

    #[test]
    fn many_calls_at_once_each_keep_a_working_folder_while_others_start_and_end() {
        let d = tempfile::tempdir().unwrap();
        let ws = std::sync::Arc::new(deep_ws(d.path()));
        let short = short_root();
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let ws = ws.clone();
                let links = short.path().to_owned();
                std::thread::spawn(move || {
                    for _ in 0..40 {
                        let t = CallTmp::with_short_root(&ws, Some(&links));
                        // A sweep by another start must never take a live call's folder.
                        sweep_now(&ws, &links, Duration::ZERO);
                        assert!(t.dir().join(MARKER).exists(), "{:?}", t.dir());
                        std::fs::write(t.env_path().join("f"), "x").unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
    }

    #[test]
    fn a_stale_short_folder_and_an_old_link_are_both_swept_but_a_live_one_is_not() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("s");
        std::fs::create_dir_all(root.join("dead")).unwrap();
        std::fs::write(root.join("dead").join(MARKER), "4294967290").unwrap();
        std::fs::create_dir_all(root.join("live")).unwrap();
        std::fs::write(
            root.join("live").join(MARKER),
            std::process::id().to_string(),
        )
        .unwrap();
        std::fs::create_dir_all(root.join("other")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(d.path().join("gone"), root.join("old")).unwrap();
        let mut found: Vec<String> = find_stale(&[], Some(&root), Duration::ZERO)
            .iter()
            .map(|s| s.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        found.sort();
        #[cfg(unix)]
        assert_eq!(found, ["dead", "old"]);
        #[cfg(not(unix))]
        assert_eq!(found, ["dead"]);
    }

    #[test]
    fn stale_means_marked_dead_owner_and_old_enough() {
        let d = tempfile::tempdir().unwrap();
        let base = d.path().join("b");
        let mk = |n: &str, pid: &str| {
            std::fs::create_dir_all(base.join(n)).unwrap();
            std::fs::write(base.join(n).join(MARKER), pid).unwrap();
            std::fs::write(base.join(n).join("f"), "xxxx").unwrap();
        };
        mk("dead", "4294967290");
        mk("mine", &std::process::id().to_string());
        std::fs::create_dir_all(base.join("decoy")).unwrap();
        let found = find_stale(std::slice::from_ref(&base), None, Duration::ZERO);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].path.ends_with("dead") && found[0].bytes >= 4);
        assert!(find_stale(&[base], None, Duration::from_secs(3600)).is_empty());
    }

    #[test]
    fn doctor_warns_only_for_a_big_tmpfs() {
        let m = "tmpfs /tmp tmpfs rw 0 0\n/dev/sda1 / ext4 rw 0 0\n";
        let gb = 1u64 << 30;
        let w = ram_warning(m, Path::new("/tmp"), 6 * gb, 64 * gb, 5120);
        assert!(w.unwrap().contains("kept in memory"));
        assert!(ram_warning(m, Path::new("/tmp"), gb, 64 * gb, 5120).is_none());
        assert!(ram_warning(m, Path::new("/var/tmp"), 60 * gb, 64 * gb, 5120).is_none());
        assert!(ram_warning(m, Path::new("/tmp/x"), 7 * gb, 64 * gb, 5120).is_some());
    }
}
