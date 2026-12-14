//! Before a turn: can the chosen model be reached at all (D21), and the one-at-a-time lock of a
//! local server with a single slot (D29).
//!
//! The probe is cheap and structured: a TCP connect to a model entry's `base_url`, whether the
//! harness program is installed. It never sends a prompt. A failure is shown to the person as a
//! card (or the fallback list's question); nothing switches by itself.
//!
//! The slot lock is a file lock in the user state folder, one per endpoint (`host:port`), so
//! every chat, front end and process on this computer takes turns on a single-slot server and a
//! waiting chat says the model is busy instead of waiting in silence.

use crate::config::{Config, ModelEntry};
use std::fs::File;
use std::path::PathBuf;
use std::time::Duration;

/// How long the connect may take.
const CONNECT: Duration = Duration::from_millis(1500);

/// `host:port` of an `http(s)://host[:port]/...` URL (the scheme's port when none is given).
pub fn endpoint(url: &str) -> Option<(String, u16)> {
    let (scheme, rest) = url.trim().split_once("://")?;
    let hostport = rest.split(['/', '?', '#']).next()?;
    let hostport = hostport.rsplit('@').next()?;
    let default = if scheme.eq_ignore_ascii_case("https") {
        443
    } else {
        80
    };
    if let Some(v6) = hostport.strip_prefix('[') {
        let (host, after) = v6.split_once(']')?;
        let port = after
            .strip_prefix(':')
            .map_or(Some(default), |p| p.parse().ok())?;
        return Some((host.to_string(), port));
    }
    match hostport.rsplit_once(':') {
        Some((h, p)) => Some((h.to_string(), p.parse().ok()?)),
        None => Some((hostport.to_string(), default)),
    }
    .filter(|(h, _)| !h.is_empty())
}

/// Whether a host is this computer.
fn is_local(host: &str) -> bool {
    matches!(host, "localhost" | "::1") || host.starts_with("127.")
}

/// Whether something answers a TCP connect at `host:port` (within [`CONNECT`]).
pub(crate) fn connects(host: &str, port: u16) -> bool {
    use std::net::ToSocketAddrs;
    let Ok(addrs) = (host, port).to_socket_addrs() else {
        return false;
    };
    addrs
        .into_iter()
        .any(|a| std::net::TcpStream::connect_timeout(&a, CONNECT).is_ok())
}

/// Can the model setting `model` be reached right now? `Err` says why in a few plain words.
pub fn check(cfg: &Config, model: &str) -> Result<(), String> {
    let entry = cfg.model_entry(model);
    if let Some(e) = entry.as_ref().filter(|e| !e.base_url.is_empty()) {
        let Some((host, port)) = endpoint(&e.base_url) else {
            return Err(format!("{} is not a server address", e.base_url));
        };
        if !connects(&host, port) {
            return Err(format!("nothing answers at {host}:{port}"));
        }
    }
    match entry {
        Some(e) if matches!(e.backend.as_str(), "codex" | "opencode") => {}
        Some(e) if e.is_agy() => {
            if !crate::agy::installed() {
                return Err("Antigravity (agy) is not installed".into());
            }
        }
        Some(e) if e.is_pi() => {
            let exts: &[&str] = if cfg!(windows) { &["cmd", "exe"] } else { &[] };
            let bin = crate::pi::binary();
            if crate::shell::find_on_path(&bin, exts).is_none()
                && !std::path::Path::new(&bin).is_file()
            {
                return Err("pi is not installed".into());
            }
        }
        _ => {
            if crate::claude::cli::resolve("latest").is_err() {
                return Err("Claude Code is not installed".into());
            }
        }
    }
    Ok(())
}

// ---- the slot lock -------------------------------------------------------------------------

/// The lock key of an entry whose server takes one call at a time (`slots = 1`, or `0` with a
/// `base_url` on this computer); `None` when calls need not take turns.
pub fn slot_key(entry: &ModelEntry) -> Option<String> {
    let (host, port) = endpoint(&entry.base_url)?;
    let single = match entry.slots {
        0 => is_local(&host),
        n => n == 1,
    };
    single.then(|| {
        format!("{host}_{port}")
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    })
}

/// The lock file of `key` (`<state>/slots/<host>_<port>.lock`).
pub fn slot_path(key: &str) -> PathBuf {
    crate::registry::state_dir()
        .join("slots")
        .join(format!("{key}.lock"))
}

/// A held slot: released when dropped (or when the process ends).
pub struct Slot {
    _file: File,
}

/// Take the slot of `key` if it is free; `Ok(None)` when another call holds it.
pub fn try_take(key: &str, holder: &str) -> std::io::Result<Option<Slot>> {
    take_at(&slot_path(key), holder)
}

fn take_at(path: &std::path::Path, holder: &str) -> std::io::Result<Option<Slot>> {
    use std::io::Write;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    match f.try_lock() {
        Ok(()) => {
            let _ = f.set_len(0);
            let _ = writeln!(f, "{} {holder}", std::process::id());
            Ok(Some(Slot { _file: f }))
        }
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_endpoint_is_the_host_and_port_of_the_url() {
        assert_eq!(
            endpoint("http://127.0.0.1:18766/v1"),
            Some(("127.0.0.1".into(), 18766))
        );
        assert_eq!(
            endpoint("https://api.example.com/v1"),
            Some(("api.example.com".into(), 443))
        );
        assert_eq!(endpoint("http://[::1]:9/x"), Some(("::1".into(), 9)));
        assert_eq!(endpoint("not a url"), None);
    }

    #[test]
    fn a_local_server_takes_one_call_at_a_time_unless_told_otherwise() {
        let e = |url: &str, slots: u32| ModelEntry {
            backend: "pi".into(),
            base_url: url.into(),
            slots,
            ..ModelEntry::default()
        };
        assert_eq!(
            slot_key(&e("http://127.0.0.1:18766/v1", 0)).as_deref(),
            Some("127.0.0.1_18766")
        );
        assert_eq!(slot_key(&e("http://127.0.0.1:18766/v1", 4)), None);
        assert_eq!(slot_key(&e("http://gpu.lan:8000/v1", 0)), None);
        assert!(slot_key(&e("http://gpu.lan:8000/v1", 1)).is_some());
    }

    #[test]
    fn a_held_slot_is_busy_until_it_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("slots").join("x.lock");
        let a = take_at(&path, "chat a").unwrap();
        assert!(a.is_some());
        assert!(take_at(&path, "chat b").unwrap().is_none());
        drop(a);
        assert!(free_soon(&path));
    }

    /// The lock file is opened close-on-exec, so a long-lived child (an agent, a model server)
    /// started while a slot is held does not keep the slot busy after it is dropped.
    #[test]
    fn a_child_started_while_a_slot_is_held_does_not_keep_it_busy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("slots").join("y.lock");
        let a = take_at(&path, "chat a").unwrap();
        assert!(a.is_some());
        // A long-lived child on any system: Windows has no `sleep` of its own, but has `ping`.
        let mut command = if cfg!(windows) {
            let mut c = std::process::Command::new("ping");
            c.args(["-n", "60", "127.0.0.1"]);
            c
        } else {
            let mut c = std::process::Command::new("sleep");
            c.arg("60");
            c
        };
        let mut child = command.stdout(std::process::Stdio::null()).spawn().unwrap();
        drop(a);
        let free = free_soon(&path);
        let _ = child.kill();
        let _ = child.wait();
        assert!(free, "a running child kept the slot busy");
    }

    /// A slot counts as free once it can be taken. The lock is released when the last copy of
    /// the descriptor closes, and another test thread forking at this very moment can hold a copy
    /// for the instant between fork and exec, so look again for a moment before giving up.
    fn free_soon(path: &std::path::Path) -> bool {
        for _ in 0..200 {
            if take_at(path, "chat b").unwrap().is_some() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn a_dead_port_is_reported_and_nothing_is_sent() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let mut c = Config::default();
        c.models.entries.insert(
            "dead".into(),
            ModelEntry {
                backend: "pi".into(),
                base_url: format!("http://127.0.0.1:{port}/v1"),
                ..ModelEntry::default()
            },
        );
        let why = check(&c, "dead").unwrap_err();
        assert_eq!(why, format!("nothing answers at 127.0.0.1:{port}"));
    }
}
