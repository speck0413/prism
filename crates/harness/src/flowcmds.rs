//! `harness ui-check` and `harness design`: the UI style lint and the files that go with the UI guide.

use anyhow::Result;
use harness_core::{context, kit, uicheck};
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

/// `harness design tokens|base|shell|shots`: print a file of the UI guide's kit; `kit DIR`
/// writes the whole kit into DIR; `set-ui KIND` records `[design] ui`.
pub fn design(
    what: &str,
    dir: Option<PathBuf>,
    force: bool,
    paths: &str,
    out: Option<PathBuf>,
) -> Result<()> {
    // `--out FILE` writes what would be printed, so an agent needs no shell redirect.
    let emit = |text: &str| -> Result<()> {
        let Some(file) = &out else {
            print!("{text}");
            return Ok(());
        };
        if let Some(parent) = file.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(file, text)?;
        println!("wrote {}", file.display());
        Ok(())
    };
    match what {
        "kit" => {
            let Some(dir) = dir else {
                anyhow::bail!("`harness design kit` needs a folder: harness design kit <dir>");
            };
            let written = kit::write(&dir, force)?;
            println!("wrote {} files under {}", written.len(), dir.display());
        }
        "tokens" => emit(context::UI_TOKENS)?,
        "base" => emit(context::UI_BASE)?,
        "shell" => emit(context::UI_SHELL)?,
        "set-ui" => {
            let kind = dir
                .as_ref()
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or_default();
            let ws = harness_core::workspace::Workspace::find(&std::env::current_dir()?)?;
            let from = harness_core::design::set_ui(&ws, &kind)?;
            if let Some(last) = harness_core::tasks::list(&ws)?.last() {
                harness_core::design::record_change(
                    &ws,
                    last.id,
                    &from,
                    &kind,
                    "set by the planner",
                );
            }
            println!("[design] ui = {kind}");
        }
        _ => emit(&context::ui_shots(paths)?)?,
    }
    Ok(())
}
