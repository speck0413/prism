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
        .env("PRISM_STATE_DIR", dir.join("state"))
        .env("PRISM_PREFS_DIR", dir.join("prefs"))
        .args(args)
        .output()
        .unwrap()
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
