//! How Prism keeps its own files (settings, lists, chat topics, logs) safe on disk. Every state
//! file goes through here:
//!
//! - read: a missing file is empty; a file that cannot be read for a moment (another program
//!   holds it, a rename is under way) is tried again for about two seconds and is then an error;
//!   a file that reads but does not parse is an error ([`Unreadable`]), never "empty". A caller
//!   that saved what it read would otherwise wipe the file.
//! - write: a temporary file of this writer's own beside the file, synced to disk, then renamed
//!   over it, so a reader never sees half a file and a full disk never cuts the old one short.
//! - update: read, change and write under an exclusive file lock, so processes that update the
//!   same file at once never lose each other's changes.
//! - append: one `write` per line of a `.jsonl` log, the newline included, so lines written at
//!   once by several processes never merge.
//!
//! `secure.rs` (the web app's private files) shares the lock and adds owner-only permissions.

use anyhow::{Context, Result};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// How often, and how long apart, a read or a rename that fails for a moment is tried again
/// (about two seconds in all).
const RETRIES: u32 = 100;
const RETRY_WAIT: std::time::Duration = std::time::Duration::from_millis(20);

/// A state file that exists but is not what Prism wrote (cut short, edited, not text). Nothing
/// is ever written over it until a person decides; [`keep_copy`] sets a copy aside first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreadable {
    pub path: PathBuf,
    pub why: String,
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Prism cannot read {} ({}). It was left as it is: fix the file or move it away",
            self.path.display(),
            self.why
        )
    }
}

impl std::error::Error for Unreadable {}

/// The [`Unreadable`] behind `e`, if that is what went wrong.
pub fn unreadable(e: &anyhow::Error) -> Option<&Unreadable> {
    e.chain().find_map(|c| c.downcast_ref::<Unreadable>())
}

fn bad(path: &Path, why: impl std::fmt::Display) -> anyhow::Error {
    Unreadable {
        path: path.to_path_buf(),
        why: why.to_string(),
    }
    .into()
}

/// The bytes of `path`; `None` when it does not exist. Any other failure is tried again for
/// about two seconds, then is an error.
pub fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    let mut tries = 0;
    loop {
        match std::fs::read(path) {
            Ok(b) => return Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) if tries >= RETRIES => {
                return Err(e).with_context(|| format!("Prism cannot read {}", path.display()))
            }
            Err(_) => {
                tries += 1;
                std::thread::sleep(RETRY_WAIT);
            }
        }
    }
}

/// The text of `path`; `None` when it does not exist. A file that is not UTF-8 text is
/// [`Unreadable`].
pub fn read_text(path: &Path) -> Result<Option<String>> {
    match read(path)? {
        None => Ok(None),
        Some(b) => String::from_utf8(b)
            .map(Some)
            .map_err(|_| bad(path, "it is not UTF-8 text")),
    }
}

/// A JSON file; `None` when it does not exist. One that does not parse is [`Unreadable`].
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match read_text(path)? {
        None => Ok(None),
        Some(t) => serde_json::from_str(&t)
            .map(Some)
            .map_err(|e| bad(path, format_args!("it does not parse: {e}"))),
    }
}

/// A JSON file, or the empty value when it does not exist.
pub fn read_json_or_default<T: DeserializeOwned + Default>(path: &Path) -> Result<T> {
    Ok(read_json(path)?.unwrap_or_default())
}

/// Replace `path` whole: the bytes go to a temporary file of this writer's own in the same
/// folder, are synced to disk, and the file is renamed over `path` (tried again for a moment when
/// another program holds it). The folder is made when missing. On failure `path` is untouched
/// and the temporary file is removed.
pub fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    static N: AtomicU64 = AtomicU64::new(0);
    if let Some(d) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    let name = path
        .file_name()
        .map_or_else(Default::default, |f| f.to_string_lossy().into_owned());
    let tmp = path.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        // The file keeps the permissions it had.
        if let Ok(m) = std::fs::metadata(path) {
            let _ = f.set_permissions(m.permissions());
        }
        Ok(())
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("Prism could not save {}", path.display()));
    }
    let mut tries = 0;
    loop {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(_) if tries < RETRIES => {
                tries += 1;
                std::thread::sleep(RETRY_WAIT);
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e).with_context(|| format!("Prism could not save {}", path.display()));
            }
        }
    }
}

/// Run `f` holding the exclusive lock of `path` (`<file>.lock`, an OS lock released when the
/// process dies), so read-modify-write cycles of one file never interleave, in this process or
/// across processes.
pub fn locked<T>(path: &Path, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".lock");
    locked_with(&path.with_file_name(name), path, f)
}

/// [`locked`] for a file of a project's own `.prism` folder (settings, rules, MCP servers): the
/// lock lives in `.prism/runs/locks/`, which git ignores, so it never shows as a new file.
pub fn locked_in_project<T>(
    ws: &crate::workspace::Workspace,
    path: &Path,
    f: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".lock");
    locked_with(&ws.runs_dir().join("locks").join(name), path, f)
}

fn locked_with<T>(lock: &Path, path: &Path, f: impl FnOnce() -> Result<T>) -> Result<T> {
    if let Some(d) = lock.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock)
        .with_context(|| format!("locking {}", path.display()))?;
    lock.lock()
        .with_context(|| format!("locking {}", path.display()))?;
    let out = f();
    let _ = lock.unlock();
    out
}

/// Read the JSON file at `path` (empty when missing), let `f` change it, and save it, all under
/// the file's lock. `pretty` picks the layout the file already uses. A file that cannot be read
/// or parsed is an error and is left as it is.
pub fn update_json<T, R>(path: &Path, pretty: bool, f: impl FnOnce(&mut T) -> R) -> Result<R>
where
    T: DeserializeOwned + Serialize + Default,
{
    locked(path, || {
        let mut v: T = read_json_or_default(path)?;
        let out = f(&mut v);
        write(path, &encode(&v, pretty)?)?;
        Ok(out)
    })
}

/// JSON text for a state file: one line, or indented with a final newline.
pub fn encode<T: Serialize>(v: &T, pretty: bool) -> Result<Vec<u8>> {
    Ok(if pretty {
        let mut s = serde_json::to_vec_pretty(v)?;
        s.push(b'\n');
        s
    } else {
        serde_json::to_vec(v)?
    })
}

/// Add one line to a `.jsonl` log in a single `write` (appending, the newline included), so lines
/// that several processes add at once never merge. When the disk fills up part way through the
/// line, the part that was written is taken off again, so the next line is never glued to it.
pub fn append(path: &Path, line: &str) -> Result<()> {
    let mut buf = String::with_capacity(line.len() + 1);
    buf.push_str(line.trim_end_matches('\n'));
    buf.push('\n');
    if let Some(d) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("Prism could not write to {}", path.display()))?;
    let bytes = buf.as_bytes();
    let mut done = 0;
    let failed = loop {
        match f.write(&bytes[done..]) {
            Ok(0) => break std::io::Error::from(std::io::ErrorKind::WriteZero),
            Ok(n) => {
                done += n;
                if done == bytes.len() {
                    return Ok(());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => break e,
        }
    };
    if done > 0 {
        take_back(&mut f, done as u64);
    }
    Err(failed).with_context(|| format!("Prism could not write to {}", path.display()))
}

/// Cut the `n` bytes this handle just appended off the end of the file, when nothing was added
/// after them.
fn take_back(f: &mut std::fs::File, n: u64) {
    if let (Ok(end), Ok(m)) = (f.stream_position(), f.metadata()) {
        if m.len() == end && end >= n {
            let _ = f.set_len(end - n);
        }
    }
}

/// [`append`] to a log only the latest part of which matters: once it passes `max` bytes it is
/// moved to `<name>.1` (replacing the one before) and a new one is started.
pub fn append_rotating(path: &Path, line: &str, max: u64) -> Result<()> {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > max) {
        locked(path, || {
            // Another writer may have moved it while this one waited.
            if std::fs::metadata(path).is_ok_and(|m| m.len() > max) {
                let mut old = path.file_name().unwrap_or_default().to_os_string();
                old.push(".1");
                std::fs::rename(path, path.with_file_name(old))
                    .with_context(|| format!("Prism could not move {}", path.display()))?;
            }
            Ok(())
        })?;
    }
    append(path, line)
}

/// Copy the file at `path` aside as `<name>.unreadable-<unix time>` before a person's fix
/// replaces it, so nothing they had is lost. The copy's path.
pub fn keep_copy(path: &Path) -> Result<PathBuf> {
    let name = path
        .file_name()
        .map_or_else(Default::default, |f| f.to_string_lossy().into_owned());
    let at = crate::detached::now();
    let mut n = 0;
    let copy = loop {
        let c = if n == 0 {
            path.with_file_name(format!("{name}.unreadable-{at}"))
        } else {
            path.with_file_name(format!("{name}.unreadable-{at}-{n}"))
        };
        if !c.exists() {
            break c;
        }
        n += 1;
    };
    std::fs::copy(path, &copy).with_context(|| format!("copying {}", path.display()))?;
    Ok(copy)
}

/// The plain sentence that tells a person where the unreadable file went.
pub fn kept_note(original: &Path, copy: &Path) -> String {
    format!(
        "Prism could not read {}, so it kept a copy at {} and started it again.",
        original.display(),
        copy.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_is_empty_and_unparseable_is_an_error_that_names_the_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        assert_eq!(
            read_json_or_default::<Vec<u32>>(&p).unwrap(),
            Vec::<u32>::new()
        );
        std::fs::write(&p, "[1,2").unwrap();
        let e = read_json_or_default::<Vec<u32>>(&p).unwrap_err();
        assert_eq!(unreadable(&e).unwrap().path, p);
        assert!(e.to_string().contains("s.json"));
        std::fs::write(&p, b"\xe9").unwrap();
        assert!(unreadable(&read_text(&p).unwrap_err()).is_some());
        // An update refuses too, and leaves the file.
        assert!(update_json::<Vec<u32>, _>(&p, false, |v| v.push(3)).is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"\xe9");
        let copy = keep_copy(&p).unwrap();
        assert!(copy
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("s.json.unreadable-"));
        assert_eq!(std::fs::read(&copy).unwrap(), b"\xe9");
        assert_ne!(
            keep_copy(&p).unwrap(),
            copy,
            "a second copy never replaces the first"
        );
    }

    #[test]
    fn writes_replace_whole_and_leave_no_temporary_files() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/b.json");
        write(&p, b"one").unwrap();
        write(&p, b"two").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        let names: Vec<_> = std::fs::read_dir(p.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names, ["b.json"]);
    }

    #[test]
    fn concurrent_updates_keep_every_change() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("n.json");
        let hs: Vec<_> = (0..8)
            .map(|t| {
                let p = p.clone();
                std::thread::spawn(move || {
                    for i in 0..25 {
                        update_json::<Vec<String>, _>(&p, true, |v| v.push(format!("{t}-{i}")))
                            .unwrap();
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(read_json_or_default::<Vec<String>>(&p).unwrap().len(), 200);
    }

    #[test]
    fn a_rotating_log_keeps_one_older_part() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("r.jsonl");
        for i in 0..30 {
            append_rotating(&p, &format!("{{\"n\":{i}}}"), 50).unwrap();
        }
        let now = std::fs::read_to_string(&p).unwrap();
        let old = std::fs::read_to_string(d.path().join("r.jsonl.1")).unwrap();
        assert!(now.len() <= 60 && old.len() <= 60, "{now}{old}");
        assert!(now.ends_with("{\"n\":29}\n"));
        assert_eq!(
            std::fs::read_dir(d.path()).unwrap().count(),
            3,
            "the log, .1 and the lock"
        );
    }

    /// Eight processes adding lines at once never merge two lines into one.
    #[test]
    fn lines_appended_at_once_never_merge() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("log.jsonl");
        let children: Vec<_> = (0..8)
            .map(|_| {
                std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "statefile::tests::append_many",
                        "--ignored",
                        "--test-threads=1",
                    ])
                    .env(MANY, &p)
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for mut c in children {
            assert!(c.wait().unwrap().success());
        }
        let text = std::fs::read_to_string(&p).unwrap();
        assert_eq!(text.lines().count(), 8 * 500);
        assert!(text.lines().all(|l| l == many_line()));
    }

    const MANY: &str = "PRISM_TEST_APPEND_MANY";

    fn many_line() -> String {
        format!("{{\"pad\":\"{}\"}}", "x".repeat(300))
    }

    /// Run by the test above, in each of its processes.
    #[test]
    #[ignore = "run by lines_appended_at_once_never_merge"]
    fn append_many() {
        if let Some(p) = std::env::var_os(MANY) {
            for _ in 0..500 {
                append(Path::new(&p), &many_line()).unwrap();
            }
        }
    }

    /// A disk that fills up part way through a line (a file-size limit in a child process stands
    /// in for it): the part is taken off, and the next line starts where the last whole one ended.
    #[cfg(unix)]
    #[test]
    fn a_line_cut_short_by_a_full_disk_is_taken_back() {
        use std::os::unix::process::CommandExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("log.jsonl");
        let first = "a".repeat(100);
        append(&p, &first).unwrap();
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "statefile::tests::append_past_the_limit",
            "--ignored",
            "--test-threads=1",
        ])
        .env(HELPER, &p);
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
                let lim = libc::rlimit {
                    rlim_cur: 150,
                    rlim_max: 150,
                };
                libc::setrlimit(libc::RLIMIT_FSIZE, &lim);
                Ok(())
            });
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert_eq!(std::fs::read_to_string(&p).unwrap(), format!("{first}\n"));
        append(&p, "{\"b\":2}").unwrap();
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            format!("{first}\n{{\"b\":2}}\n")
        );
    }

    #[cfg(unix)]
    const HELPER: &str = "PRISM_TEST_APPEND_PAST";

    /// Run by the test above in a process whose files may not pass 150 bytes.
    #[cfg(unix)]
    #[test]
    #[ignore = "run by a_line_cut_short_by_a_full_disk_is_taken_back"]
    fn append_past_the_limit() {
        if let Some(p) = std::env::var_os(HELPER) {
            assert!(append(Path::new(&p), &"b".repeat(200)).is_err());
        }
    }
}
