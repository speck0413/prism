//! Small helpers the web app's pairing and Web Push share: randomness, hex, SHA-256, a
//! constant-time compare, and private state files (owner-only, written atomically, updated under
//! a lock). Built from `ring`; no cryptography is written here.

use anyhow::{anyhow, Context, Result};
use ring::rand::{SecureRandom, SystemRandom};
use ring::{digest, hmac};
use std::io::Write;
use std::path::Path;

/// Lowercase hex of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// SHA-256 of `data`, lowercase hex.
pub(crate) fn sha256_hex(data: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, data).as_ref())
}

/// Constant-time equality of two strings: both are MACed under a fixed key and the tags compared
/// by ring's constant-time `hmac::verify`.
pub(crate) fn same(a: &str, b: &str) -> bool {
    let key = hmac::Key::new(hmac::HMAC_SHA256, b"prism compare");
    let tag = hmac::sign(&key, b.as_bytes());
    hmac::verify(&key, a.as_bytes(), tag.as_ref()).is_ok()
}

/// `n` bytes from the system's random number generator.
pub fn random(n: usize) -> Result<Vec<u8>> {
    let mut v = vec![0u8; n];
    SystemRandom::new()
        .fill(&mut v)
        .map_err(|_| anyhow!("the system random number generator failed"))?;
    Ok(v)
}

/// Write a file only the owner can read, atomically: a private temp file with a name no other
/// writer uses (created with `create_new`), then a rename.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".tmp{}-{}", std::process::id(), hex(&random(8)?)));
    let tmp = path.with_file_name(name);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts
        .open(&tmp)
        .with_context(|| format!("writing {}", tmp.display()))?;
    let done = f
        .write_all(bytes)
        .and_then(|()| f.sync_all())
        .map_err(anyhow::Error::from);
    drop(f);
    let done = done.and_then(|()| {
        std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

/// Run `f` holding an exclusive lock (`<file>.lock`, an OS file lock: released when the process
/// dies), so that read-modify-write cycles of one state file never interleave, in this process or
/// across processes.
pub(crate) fn locked<T>(path: &Path, f: impl FnOnce() -> Result<T>) -> Result<T> {
    if let Some(d) = path.parent() {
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

/// A JSON state file: absent is empty; present but unreadable or unparseable is an error, never
/// silently replaced.
pub(crate) fn read_state<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T> {
    match std::fs::read_to_string(path) {
        Ok(t) => serde_json::from_str(&t).map_err(|e| {
            anyhow!(
                "{} exists but cannot be parsed ({e}). Refusing to continue, so nothing is overwritten: fix or move the file",
                path.display()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(anyhow!("cannot read {}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_sha_and_compare() {
        assert_eq!(hex(&[0, 1, 254, 255]), "0001feff");
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "abcd"));
        assert_eq!(random(16).unwrap().len(), 16);
        assert_ne!(random(16).unwrap(), random(16).unwrap());
    }

    #[test]
    fn private_files_are_atomic_and_owner_only() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a/state.json");
        assert_eq!(read_state::<Vec<u32>>(&p).unwrap(), Vec::<u32>::new());
        locked(&p, || write_private(&p, b"[1,2]")).unwrap();
        assert_eq!(read_state::<Vec<u32>>(&p).unwrap(), vec![1, 2]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(&p, "not json").unwrap();
        assert!(read_state::<Vec<u32>>(&p).is_err());
    }
}
