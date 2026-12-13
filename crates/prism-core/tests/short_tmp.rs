//! A deep workspace gets a short `TMPDIR`; the sandbox's `bwrap` must be able to make a mount
//! point below it (it cannot below a symlink, which made every command fail mid-run).
#![cfg(target_os = "linux")]

use prism_core::tmp::{CallTmp, LINK_DIR_ENV};
use prism_core::workspace::Workspace;
use std::process::Command;

#[test]
fn bwrap_can_mount_below_a_deep_workspaces_tmpdir() {
    if !Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "true"])
        .output()
        .is_ok_and(|o| o.status.success())
    {
        eprintln!("bwrap cannot run here; nothing to check");
        return;
    }
    // The short root must fit the socket budget independently of the runner's TMPDIR.
    let d = tempfile::tempdir_in("/tmp").unwrap();
    let root = d
        .path()
        .join("a-long-workspace-folder-name-for-a-long-path");
    std::fs::create_dir_all(root.join(".prism")).unwrap();
    std::env::set_var(LINK_DIR_ENV, d.path().join("short"));
    let ws = Workspace::at(&root);
    let t = CallTmp::new(&ws);
    let tmp = t.env_path();
    assert!(tmp.as_os_str().len() <= 40, "{tmp:?}");
    let empty = d.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let dest = tmp.join("claude-empty-x");
    let out = Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "--bind"])
        .args([tmp, tmp])
        .args(["--ro-bind"])
        .args([&empty, &dest])
        .arg("true")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
