//! `harness design kit <dir>`: the complete house-style kit (guides, cards, tokens, base styles,
//! app shell, MUI theme options, egui theme) written into a folder.

use crate::context;
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

const TOKENS_TS: &str = include_str!("defaults/design/tokens.ts");
const EGUI_THEME: &str = include_str!("defaults/design/egui-theme.rs");
const README: &str = include_str!("defaults/design/kit-readme.md");
const NOTICE: &str = include_str!("defaults/design/kit-notice.txt");

/// Every file of the kit as `(path under the folder, text)`.
pub fn files() -> Vec<(&'static str, &'static str)> {
    let design = |n: &str| context::builtin_design(n).unwrap_or_default();
    vec![
        ("guide/ui-guide.md", design("ui")),
        ("guide/markdown-guide.md", design("markdown")),
        ("guide/usability.md", design("usability")),
        ("guide/egui.md", design("egui")),
        ("cards/ui-card.md", context::UI_CARD),
        ("cards/egui-card.md", context::EGUI_CARD),
        ("web/tokens.css", context::UI_TOKENS),
        ("web/base.css", context::UI_BASE),
        ("web/shell.html", context::UI_SHELL),
        ("web/tokens.ts", TOKENS_TS),
        ("egui/theme.rs", EGUI_THEME),
        ("README.md", README),
        ("NOTICE", NOTICE),
    ]
}

/// Write the kit under `dir`. Without `force`, nothing is written when any of its files exists.
/// Returns the paths written.
pub fn write(dir: &Path, force: bool) -> Result<Vec<PathBuf>> {
    let files = files();
    if !force {
        let existing: Vec<&str> = files
            .iter()
            .map(|(p, _)| *p)
            .filter(|p| dir.join(p).exists())
            .collect();
        if !existing.is_empty() {
            bail!(
                "{} already has {}; nothing written. Pass --force to overwrite the kit's files.",
                dir.display(),
                existing.join(", ")
            );
        }
    }
    let mut written = Vec::new();
    for (rel, text) in files {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        written.push(path);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_rs_parses_as_rust_and_stands_alone() {
        let file = syn::parse_file(EGUI_THEME).expect("theme.rs is valid Rust");
        let has_fn = file.items.iter().any(|i| {
            matches!(i, syn::Item::Fn(f) if f.sig.ident == "apply_house_style"
                && f.sig.inputs.len() == 2
                && matches!(f.vis, syn::Visibility::Public(_)))
        });
        assert!(has_fn, "pub fn apply_house_style(ctx, dark)");
        // egui is its only crate import: no harness crate, no other `use` root.
        for item in &file.items {
            if let syn::Item::Use(u) = item {
                let text = quote_use(&u.tree);
                assert!(
                    ["egui", "std"].contains(&text.as_str()),
                    "unexpected import {text}"
                );
            }
        }
        assert!(!EGUI_THEME.contains("harness_"));
    }

    fn quote_use(t: &syn::UseTree) -> String {
        match t {
            syn::UseTree::Path(p) => p.ident.to_string(),
            syn::UseTree::Name(n) => n.ident.to_string(),
            _ => "?".into(),
        }
    }

    #[test]
    fn writing_twice_needs_force_and_leaves_files_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("kit");
        let written = write(&dir, false).unwrap();
        assert_eq!(written.len(), files().len());
        std::fs::write(dir.join("NOTICE"), "mine").unwrap();
        let err = write(&dir, false).unwrap_err().to_string();
        assert!(err.contains("--force") && err.contains("NOTICE"), "{err}");
        assert_eq!(std::fs::read_to_string(dir.join("NOTICE")).unwrap(), "mine");
        write(&dir, true).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("NOTICE")).unwrap(), NOTICE);
    }
}
