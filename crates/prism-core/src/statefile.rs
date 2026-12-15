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
use std::io::{Read, Seek, SeekFrom, Write};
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
    if let Some(d) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".lock");
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_file_name(name))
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
/// that several processes add at once never merge. When the file ends in a line cut short (a full
/// disk, a crash), the new line starts on a line of its own so it is not glued to the broken one.
pub fn append(path: &Path, line: &str) -> Result<()> {
    let mut buf = String::with_capacity(line.len() + 2);
    buf.push_str(line.trim_end_matches('\n'));
    buf.push('\n');
    if let Some(d) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .read(true)
        .open(path)
        .with_context(|| format!("Prism could not write to {}", path.display()))?;
    if ends_torn(&mut f) {
        buf.insert(0, '\n');
    }
    f.write_all(buf.as_bytes())
        .with_context(|| format!("Prism could not write to {}", path.display()))
}

/// True when the file is not empty and its last byte is not a newline.
fn ends_torn(f: &mut std::fs::File) -> bool {
    let mut last = [0u8; 1];
    f.seek(SeekFrom::End(-1)).is_ok() && f.read_exact(&mut last).is_ok() && last[0] != b'\n'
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
    fn appends_never_glue_a_line_to_a_torn_one() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("log.jsonl");
        append(&p, "{\"a\":1}").unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(&p)
            .unwrap()
            .write_all(b"{\"cut")
            .unwrap();
        append(&p, "{\"b\":2}\n").unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert_eq!(text, "{\"a\":1}\n{\"cut\n{\"b\":2}\n");
    }
}
