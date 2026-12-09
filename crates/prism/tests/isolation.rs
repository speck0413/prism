//! Guard: no test touches the user's own Prism state (their list of projects, remote hosts,
//! certificates). Every test file that runs Prism's binaries, opens the app or registers a
//! workspace must say where its own state folder is (`PRISM_STATE_DIR`, or a `Registry::at` of a
//! temp folder), so a smoke run can never fill the owner's dashboard with "Folder not found".

use std::path::{Path, PathBuf};

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn every_test_that_runs_prism_names_its_own_state_folder() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = vec![];
    for c in ["prism", "prism-core", "prism-egui"] {
        rs_files(&crates.join(c).join("tests"), &mut files);
    }
    assert!(files.len() > 10, "found only {files:?}");
    // What makes a file a user of the real state: it starts a binary or the app, or it writes
    // to the registry.
    let runs_prism = [
        "CARGO_BIN_EXE_prism",
        "PRISM_SANDBOX_EXE",
        "AppConfig::production",
        "registry::record_",
        "Registry::user",
    ];
    let isolated = ["PRISM_STATE_DIR", "Registry::at"];
    let mut bad = vec![];
    for f in &files {
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        if name == "isolation.rs" {
            continue;
        }
        let text = std::fs::read_to_string(f).unwrap();
        if runs_prism.iter().any(|k| text.contains(k)) && !isolated.iter().any(|k| text.contains(k))
        {
            bad.push(f.display().to_string());
        }
    }
    // Files that use a helper module of the same folder (`mod common;`) get their isolation there.
    bad.retain(|f| {
        let text = std::fs::read_to_string(f).unwrap();
        !text.contains("mod common;")
    });
    assert!(
        bad.is_empty(),
        "these tests run Prism without their own state folder: {bad:?}"
    );
}

#[test]
fn the_windows_smoke_suite_checks_its_registry_path() {
    let src =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/winsandbox.rs"))
            .unwrap();
    assert!(src.contains("PRISM_STATE_DIR"));
    assert!(src.contains("would use the real Prism state folder"));
}
