//! A new user with no harness or existing settings. These tests also run on Windows.
use std::path::{Path, MAIN_SEPARATOR};
use std::process::{Command, Output};

fn prism(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_prism"))
        .current_dir(dir)
        .env_clear()
        .env("PATH", dir.join("empty"))
        .env("HOME", dir)
        .env("USERPROFILE", dir)
        .env("LOCALAPPDATA", dir.join("local"))
        .env("PRISM_STATE_DIR", dir.join("state"))
        .env("PRISM_PREFS_DIR", dir.join("prefs"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn uninstall_can_undo_labels_from_outside_a_project_and_repeat_it() {
    let dir = tempfile::tempdir().unwrap();
    for _ in 0..2 {
        let out = prism(dir.path(), &["sandbox", "--undo", "--all-workspaces"]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stdout).contains("all projects"));
    }
    assert!(!dir.path().join(".prism").exists());
    assert!(!dir.path().join("state/workspaces.json").exists());
    let no_undo = prism(dir.path(), &["sandbox", "--all-workspaces"]);
    assert!(!no_undo.status.success());
    assert!(String::from_utf8_lossy(&no_undo.stderr).contains("--undo"));
}

// The native side of the shared labels tests. All paths, including the
// stand-in user folder and LOCALAPPDATA, are under one temporary directory.
#[cfg(windows)]
#[test]
fn uninstall_restores_real_windows_labels_and_keeps_both_projects() {
    use prism_core::sandbox::labels::{self, Entry, Kind, Os, WinOs, MARKER};
    use prism_core::sandbox::windows::own_label;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("test user");
    std::fs::create_dir(&home).unwrap();
    let global = dir.path().join("local").join("Prism").join(MARKER);
    labels::sync(&global, &[Entry::new(&home, Kind::Shut)], &[], &mut WinOs).unwrap();
    let projects = [home.join("first project"), home.join("second")];
    for root in &projects {
        let prism = root.join(".prism");
        std::fs::create_dir_all(&prism).unwrap();
        std::fs::write(root.join("work"), "keep").unwrap();
        labels::add_workspace(&global, root).unwrap();
        let want = [
            Entry::new(root, Kind::Writable),
            Entry::new(&prism, Kind::ReadOnly),
        ];
        labels::sync(&prism.join(MARKER), &want, &[], &mut WinOs).unwrap();
        assert!(WinOs.has(root, Kind::Writable));
        assert!(WinOs.has(&prism, Kind::ReadOnly));
    }
    assert!(WinOs.has(&home, Kind::Shut));
    let out = prism(dir.path(), &["sandbox", "--undo", "--all-workspaces"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(own_label(&home).unwrap(), None);
    assert!(!global.exists());
    for root in projects {
        let prism = root.join(".prism");
        assert_eq!(own_label(&root).unwrap(), None);
        assert_eq!(own_label(&prism).unwrap(), None);
        assert!(!prism.join(MARKER).exists());
        assert_eq!(std::fs::read_to_string(root.join("work")).unwrap(), "keep");
    }
}

fn init(dir: &Path, args: &[&str]) -> String {
    let out = prism(dir, args);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn init_summarises_the_project_and_its_check() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("Cargo.toml"), "[package]\n").unwrap();
    let out = init(root, &["init"]);
    assert!(
        out.contains(".prism") && out.contains("cargo test"),
        "{out}"
    );
    assert!(
        out.lines().count() <= 3 && !out.contains("prompts"),
        "{out}"
    );
    let again = init(root, &["init"]);
    assert!(
        again.contains("already") && again.lines().count() == 1,
        "{again}"
    );
}

#[test]
fn verbose_init_includes_nested_paths_in_the_native_spelling() {
    let dir = tempfile::tempdir().unwrap();
    let out = init(dir.path(), &["init", "--verbose"]);
    let path = Path::new(".prism")
        .join("prompts")
        .join("canary")
        .join("system.md");
    assert!(out.contains(&*path.to_string_lossy()), "{out}");
    assert!(out.contains("Check setup"), "{out}");
    assert!(
        !out.contains(if MAIN_SEPARATOR == '/' { '\\' } else { '/' }),
        "{out}"
    );
}

#[test]
fn missing_program_names_the_two_places_prism_looked() {
    let dir = tempfile::tempdir().unwrap();
    let out = prism(dir.path(), &["which-claude"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    let local = dir.path().join(".local");
    let bin = local.join("bin").join(if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    });
    let versions = local.join("share").join("claude").join("versions");
    for path in [bin, versions] {
        assert!(err.contains(&*path.to_string_lossy()), "{err}");
    }
    assert!(err.contains("https://claude.com/claude-code"), "{err}");
}

#[test]
fn setup_model_names_the_missing_tool_and_its_download_page_before_testing_a_server() {
    for (harness, name, url) in [
        ("pi", "pi", "https://pi.dev/"),
        ("claude", "Claude Code", "https://claude.com/claude-code"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let out = prism(
            dir.path(),
            &[
                "setup",
                "model",
                "local",
                "--harness",
                harness,
                "--address",
                "http://127.0.0.1:1",
                "--model",
                "sample",
            ],
        );
        assert!(!out.status.success());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains(&format!("{name} is not installed")) && err.contains(url),
            "{err}"
        );
        assert!(err.contains("Nothing was saved"), "{err}");
        assert!(!dir.path().join("prefs/prism.toml").exists());
        assert!(!String::from_utf8_lossy(&out.stdout).contains("127.0.0.1"));
    }
}
