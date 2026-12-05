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

    /// Value of `--ui-status-<role>-<part>` in the n-th scope (0 light, 1 dark media, 2 dark attribute).
    fn css(role: &str, part: &str, n: usize) -> String {
        let key = format!("--ui-status-{role}-{part}: ");
        let at = context::UI_TOKENS.match_indices(&key).nth(n).expect(&key).0 + key.len();
        context::UI_TOKENS[at..]
            .split(';')
            .next()
            .unwrap()
            .to_uppercase()
    }

    #[test]
    fn the_status_tokens_follow_the_owners_colours() {
        for n in 0..3 {
            for part in ["fg", "bg", "border", "solid", "on-solid"] {
                // needs-you is red, exactly like error; running is the yellow (amber in dark).
                assert_eq!(
                    css("needs-you", part, n),
                    css("error", part, n),
                    "{part} {n}"
                );
                if part != "on-solid" {
                    assert_ne!(
                        css("running", part, n),
                        css("needs-you", part, n),
                        "{part} {n}"
                    )
                }
            }
        }
        // The yellow: light amber-brown on cream, dark amber on brown; never blue.
        assert_eq!(css("running", "fg", 0), "#8A4B00");
        assert_eq!(css("running", "fg", 1), "#FFC66B");
        assert_eq!(css("running", "fg", 2), "#FFC66B");
        assert_eq!(css("needs-you", "fg", 0), "#B3261E");
        for n in 0..3 {
            for part in ["fg", "bg", "border", "solid"] {
                let v = css("running", part, n);
                let (r, b) = (
                    u8::from_str_radix(&v[1..3], 16).unwrap(),
                    u8::from_str_radix(&v[5..7], 16).unwrap(),
                );
                assert!(r > b, "running {part} {n} {v} is not warm");
            }
        }
        // tokens.ts and theme.rs carry the same mapping.
        assert!(TOKENS_TS.contains("needsYou: { fg: '#B3261E'"));
        assert!(TOKENS_TS.contains("running: { fg: '#8A4B00'"));
        assert!(TOKENS_TS.contains("running: { fg: '#FFC66B'"));
        assert!(!TOKENS_TS
            .to_uppercase()
            .contains("#1D49B3, '#E4ECFC', '#A9C0F3'"));
        assert!(EGUI_THEME.contains("Status::Running).fg"));
        let rows: Vec<&str> = EGUI_THEME
            .lines()
            .filter(|l| l.trim().starts_with("status(0x"))
            .collect();
        assert_eq!(rows.len(), 12);
        for base in [0, 6] {
            assert_eq!(rows[base], rows[base + 4], "needs_you row = error row");
        }
        assert!(rows[5].contains("0x8A4B00") && rows[11].contains("0xFFC66B"));
    }
}
