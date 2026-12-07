//! Fonts: Noto Sans Regular and Bold (SIL OFL 1.1, bundled with the licence in `assets/fonts`)
//! are what PRISM's own stack renders as on Linux. egui has no font weights, so semibold text is
//! a second family, `semibold`, that starts with the Bold face. Hack stays the monospace face.
//! On Windows, Segoe UI and Segoe UI Semibold are used when present.

use egui::{FontData, FontDefinitions, FontFamily};
use std::sync::Arc;

static REGULAR: &[u8] = include_bytes!("../assets/fonts/NotoSans-Regular.ttf");
static BOLD: &[u8] = include_bytes!("../assets/fonts/NotoSans-Bold.ttf");

pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

fn system(files: &[&str]) -> Option<Vec<u8>> {
    if !cfg!(windows) {
        return None;
    }
    files
        .iter()
        .find_map(|f| std::fs::read(format!("C:\\Windows\\Fonts\\{f}")).ok())
}

/// The definitions: bundled Noto Sans first, egui's own faces after as fallback for symbols.
pub fn definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let regular = system(&["segoeui.ttf"]).unwrap_or_else(|| REGULAR.to_vec());
    let bold = system(&["seguisb.ttf", "segoeuib.ttf"]).unwrap_or_else(|| BOLD.to_vec());
    fonts
        .font_data
        .insert("ui-regular".into(), Arc::new(FontData::from_owned(regular)));
    fonts
        .font_data
        .insert("ui-bold".into(), Arc::new(FontData::from_owned(bold)));
    let fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    prop.insert(0, "ui-regular".into());
    // Last resort for symbols none of the above has: arrows such as "→" (agents write them in
    // the needs-you reason) came out as boxes. Hack, the monospace face, has them.
    prop.push("Hack".into());
    let mut semi = vec!["ui-bold".to_string(), "ui-regular".to_string()];
    semi.extend(fallback);
    semi.push("Hack".into());
    fonts.families.insert(semibold(), semi);
    fonts
}

pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(definitions());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_faces_are_real_fonts_and_semibold_is_its_own_family() {
        let d = definitions();
        assert!(REGULAR.len() > 100_000 && BOLD.len() > 100_000);
        assert_eq!(d.families[&semibold()][0], "ui-bold");
        assert_eq!(d.families[&FontFamily::Proportional][0], "ui-regular");
        assert!(d.families[&FontFamily::Monospace]
            .iter()
            .any(|n| n.to_lowercase().contains("hack")));
    }

    #[test]
    fn arrows_have_a_glyph_in_every_family() {
        // Found by the demo video: "100→90" in a needs-you reason drew boxes for the arrows.
        let ctx = egui::Context::default();
        install(&ctx);
        let _ = ctx.run_ui(Default::default(), |_| {});
        for family in [FontFamily::Proportional, semibold()] {
            let id = egui::FontId::new(14.0, family.clone());
            assert!(
                ctx.fonts_mut(|f| f.has_glyphs(&id, "→←↑↓")),
                "{family:?} has no arrows"
            );
        }
    }
}
