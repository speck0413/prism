//! The host functions extensions may call: workspace-confined file access and shell-free exec.

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Largest amount of stdout (and of stderr) `exec` returns; the rest is discarded.
const MAX_OUTPUT: u64 = 1 << 20;
/// Default and largest `exec` timeout.
pub(super) const DEFAULT_EXEC_MS: u64 = 30_000;
pub(super) const MAX_EXEC_MS: u64 = 600_000;

/// Resolve `path` (relative to `root`, or absolute inside it) to a real path inside `root`.
/// Rejects `..`, absolute paths elsewhere and symlinks that lead outside.
pub(super) fn confine(root: &Path, path: &str) -> Result<PathBuf, String> {
    let given = Path::new(path);
    if given.components().any(|c| c == Component::ParentDir) {
        return Err(format!("path {path:?} may not contain .."));
    }
    let real_root = root
        .canonicalize()
        .map_err(|e| format!("workspace root: {e}"))?;
    let full = if given.is_absolute() {
        given.to_path_buf()
    } else {
        root.join(given)
    };
    // The deepest ancestor that exists decides where the path really lives.
    let mut existing = full.as_path();
    while std::fs::symlink_metadata(existing).is_err() {
        existing = existing.parent().ok_or("path has no existing parent")?;
    }
    let real = existing
        .canonicalize()
        .map_err(|e| format!("{path:?}: {e}"))?;
    if !real.starts_with(&real_root) {
        return Err(format!("path {path:?} is outside the workspace"));
    }
    let rest = full.strip_prefix(existing).unwrap_or(Path::new(""));
    Ok(if rest.as_os_str().is_empty() {
        real
    } else {
        real.join(rest)
    })
}

pub(super) fn read(root: &Path, path: &str) -> Result<String, String> {
    let p = confine(root, path)?;
    std::fs::read_to_string(&p).map_err(|e| format!("reading {path}: {e}"))
}

pub(super) fn write(root: &Path, path: &str, text: &str) -> Result<(), String> {
    // A symlink as the final component resolves in `confine` (a dangling one is an error).
    let p = confine(root, path)?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("writing {path}: {e}"))?;
    }
    std::fs::write(&p, text).map_err(|e| format!("writing {path}: {e}"))
}

pub(super) struct ExecOut {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

fn drain(mut r: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let _ = (&mut r).take(MAX_OUTPUT).read_to_end(&mut kept);
        let _ = std::io::copy(&mut r, &mut std::io::sink());
        String::from_utf8_lossy(&kept).into_owned()
    })
}

/// Run `cmd args` (no shell) in `root`. A timeout kills the process and reports code -1.
pub(super) fn exec(
    root: &Path,
    cmd: &str,
    args: &[String],
    timeout: Duration,
) -> Result<ExecOut, String> {
    let mut command = Command::new(cmd);
    crate::childenv::scrub(&mut command);
    crate::engine::own_group(&mut command);
    let mut child = command
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("starting {cmd}: {e}"))?;
    let out = drain(child.stdout.take().ok_or("no stdout")?);
    let err = drain(child.stderr.take().ok_or("no stderr")?);
    let start = Instant::now();
    let (code, timed_out) = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => {
                // Anything it left running would hold the pipes open.
                crate::engine::kill_group(child.id());
                break (s.code().unwrap_or(-1), false);
            }
            None if start.elapsed() >= timeout => {
                let _ = child.kill();
                crate::engine::kill_group(child.id());
                let _ = child.wait();
                break (-1, true);
            }
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    let mut stderr = err.join().unwrap_or_default();
    if timed_out {
        stderr.push_str(&format!("\nprism: timed out after {timeout:?}"));
    }
    Ok(ExecOut {
        code,
        stdout: out.join().unwrap_or_default(),
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn relative_paths_stay_inside() {
        let t = root();
        write(t.path(), "a/b.txt", "hi").unwrap();
        assert_eq!(read(t.path(), "a/b.txt").unwrap(), "hi");
        let abs = t.path().join("a/b.txt");
        assert_eq!(read(t.path(), abs.to_str().unwrap()).unwrap(), "hi");
    }

    #[test]
    fn dotdot_and_foreign_absolute_paths_are_rejected() {
        let t = root();
        assert!(confine(t.path(), "../x").is_err());
        assert!(confine(t.path(), "a/../../x").is_err());
        assert!(confine(t.path(), "/etc/passwd").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_pointing_out_are_rejected() {
        let t = root();
        let outside = root();
        std::fs::write(outside.path().join("s"), "secret").unwrap();
        std::os::unix::fs::symlink(outside.path(), t.path().join("dir")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("s"), t.path().join("file")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("new"), t.path().join("dangling")).unwrap();
        assert!(read(t.path(), "dir/s").is_err());
        assert!(read(t.path(), "file").is_err());
        assert!(write(t.path(), "dir/new", "x").is_err());
        assert!(write(t.path(), "dangling", "x").is_err());
        assert!(!outside.path().join("new").exists());
    }

    #[cfg(unix)]
    #[test]
    fn exec_captures_output_and_times_out() {
        let t = root();
        let args = [
            "-c".to_string(),
            "echo out; echo err >&2; exit 3".to_string(),
        ];
        let r = exec(t.path(), "sh", &args, Duration::from_secs(10)).unwrap();
        assert_eq!(
            (r.code, r.stdout.as_str(), r.stderr.as_str()),
            (3, "out\n", "err\n")
        );
        let r = exec(
            t.path(),
            "sleep",
            &["5".to_string()],
            Duration::from_millis(50),
        )
        .unwrap();
        assert_eq!(r.code, -1);
        assert!(r.stderr.contains("timed out"));
        assert!(exec(
            t.path(),
            "definitely-not-a-command",
            &[],
            Duration::from_secs(1)
        )
        .is_err());
    }
}
