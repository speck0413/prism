//! `harness ui-check` and `harness design`: the UI style lint and the files that go with the UI guide.

use anyhow::Result;
use harness_core::{context, uicheck};
use std::path::PathBuf;

pub fn ui_check(paths: Vec<PathBuf>, theme: Option<PathBuf>, floor: f64) -> Result<()> {
    let root = std::env::current_dir()?;
    let report = uicheck::run(
        &root,
        &uicheck::Options {
            paths,
            theme,
            floor,
        },
    )?;
    if report.lines.is_empty() {
        if report.files == 0 {
            println!("ui style check passed: no UI files found (pass paths to name them)");
        } else {
            println!("ui style check passed ({} files)", report.files);
        }
        return Ok(());
    }
    for line in &report.lines {
        eprintln!("{line}");
    }
    eprintln!(
        "ui style check failed: {} finding(s). The rule ids are explained by `harness ctx load design:ui`.",
        report.lines.len()
    );
    std::process::exit(1);
}

/// `harness design tokens|base|shell|shots`: print a file of the UI guide's kit.
pub fn design(what: &str) {
    match what {
        "tokens" => print!("{}", context::UI_TOKENS),
        "base" => print!("{}", context::UI_BASE),
        "shell" => print!("{}", context::UI_SHELL),
        _ => print!("{}", context::UI_SHOTS),
    }
}
