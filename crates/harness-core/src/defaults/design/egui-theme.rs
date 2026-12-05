//! House style for an egui 0.35 app: the design tokens as `Visuals` and `Style`, light and dark.
//!
//! Copy this file into the app as `src/theme.rs`. It needs only `egui`. Call
//! `theme::apply_house_style(&cc.egui_ctx, dark)` once at start-up and again when the person
//! changes the theme (pass `ctx.system_theme() == Some(egui::Theme::Dark)` to follow the system).
//! Values follow `harness ctx load design:egui` (rule ids UI-nn); change a colour or a size here
//! and nowhere else: no `Color32` literal outside this file (UI-10).
//!
//! Fonts: egui's bundled face is the wrong one (UI-11, UI-17). Embed Noto Sans Regular and Bold
//! and Hack with `include_bytes!` and pass them to [`install_fonts`] after `apply_house_style`.

use egui::{
    style::ScrollStyle, vec2, Color32, CornerRadius, FontFamily, FontId, Margin, Shadow, Stroke,
    TextStyle, Theme,
};
use std::collections::BTreeMap;

/// One colour from a `0xRRGGBB` value.
const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// The five colours of one status (UI-60): text and icon, tinted fill, border, solid bar or
/// strong button, and text on the solid colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StatusColors {
    pub fg: Color32,
    pub bg: Color32,
    pub border: Color32,
    pub solid: Color32,
    pub on_solid: Color32,
}

const fn status(fg: u32, bg: u32, border: u32, solid: u32, on_solid: u32) -> StatusColors {
    StatusColors {
        fg: rgb(fg),
        bg: rgb(bg),
        border: rgb(border),
        solid: rgb(solid),
        on_solid: rgb(on_solid),
    }
}

/// The six statuses. Map the app's states onto these; do not add a seventh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    NeedsYou,
    Waiting,
    Usage,
    Ok,
    Error,
    Running,
}

/// Every colour of one theme.
#[derive(Clone, Copy, Debug)]
pub struct Tokens {
    pub surface_app: Color32,
    pub surface_paper: Color32,
    pub surface_raised: Color32,
    pub surface_sunken: Color32,
    pub action_hover: Color32,
    pub action_selected: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_disabled: Color32,
    pub border_hairline: Color32,
    pub border_strong: Color32,
    pub primary: Color32,
    pub primary_hover: Color32,
    pub primary_contrast: Color32,
    pub accent_fg: Color32,
    pub accent_soft: Color32,
    /// Order of [`Status`]: needs you, waiting, usage, ok, error, running.
    pub statuses: [StatusColors; 6],
}

impl Tokens {
    pub fn status(&self, s: Status) -> StatusColors {
        self.statuses[s as usize]
    }
}

pub const LIGHT: Tokens = Tokens {
    surface_app: rgb(0xF3F4F7),
    surface_paper: rgb(0xFFFFFF),
    surface_raised: rgb(0xFFFFFF),
    surface_sunken: rgb(0xECEEF2),
    action_hover: rgb(0xE9ECF2),
    action_selected: rgb(0xDCE6FB),
    text_primary: rgb(0x1B1F27),
    text_secondary: rgb(0x586172),
    text_disabled: rgb(0x8D95A3),
    border_hairline: rgb(0xE1E4EA),
    border_strong: rgb(0xC5CAD3),
    primary: rgb(0x2458D3),
    primary_hover: rgb(0x1D49B3),
    primary_contrast: rgb(0xFFFFFF),
    accent_fg: rgb(0x1D49B3),
    accent_soft: rgb(0xE4ECFC),
    statuses: [
        status(0x8A4B00, 0xFFF1D6, 0xE9B44C, 0xB45309, 0xFFFFFF),
        status(0x4A5362, 0xECEEF2, 0xC5CAD3, 0x586172, 0xFFFFFF),
        status(0x6B35C2, 0xF1E9FD, 0xC9B1F2, 0x6B35C2, 0xFFFFFF),
        status(0x17693F, 0xE1F4E9, 0x9AD3B3, 0x1A7F4B, 0xFFFFFF),
        status(0xB3261E, 0xFDE7E4, 0xF0A8A0, 0xB3261E, 0xFFFFFF),
        status(0x1D49B3, 0xE4ECFC, 0xA9C0F3, 0x2458D3, 0xFFFFFF),
    ],
};

pub const DARK: Tokens = Tokens {
    surface_app: rgb(0x14161A),
    surface_paper: rgb(0x1C1F25),
    surface_raised: rgb(0x23272F),
    surface_sunken: rgb(0x171A1F),
    action_hover: rgb(0x2A2F39),
    action_selected: rgb(0x26365C),
    text_primary: rgb(0xE6E9EF),
    text_secondary: rgb(0xA3ACBA),
    text_disabled: rgb(0x6B7482),
    border_hairline: rgb(0x2E333D),
    border_strong: rgb(0x434A57),
    primary: rgb(0x3564DB),
    primary_hover: rgb(0x3F6DE3),
    primary_contrast: rgb(0xFFFFFF),
    accent_fg: rgb(0x8FB0FF),
    accent_soft: rgb(0x1B2747),
    statuses: [
        status(0xFFC66B, 0x3A2A0C, 0x7A5718, 0xF2A93B, 0x1B1300),
        status(0xB4BCC9, 0x262A32, 0x434A57, 0x8791A1, 0x14161A),
        status(0xC9AEFF, 0x2B2142, 0x5B4691, 0xA583F5, 0x160B33),
        status(0x6FD9A4, 0x12301F, 0x256B45, 0x3BB67A, 0x05210F),
        status(0xFF9A8D, 0x3B1714, 0x8A3129, 0xE5594B, 0x1F0503),
        status(0x8FB0FF, 0x1B2747, 0x34509A, 0x3564DB, 0xFFFFFF),
    ],
};

/// The tokens of a theme.
pub fn tokens(dark: bool) -> &'static Tokens {
    if dark {
        &DARK
    } else {
        &LIGHT
    }
}

/// Radii in px (UI-13): control 4, card 6, menu and board column 10, dialog 12.
pub const RADIUS_CONTROL: u8 = 4;
pub const RADIUS_CARD: u8 = 6;
pub const RADIUS_PANEL: u8 = 10;
pub const RADIUS_DIALOG: u8 = 12;

/// Names of the custom text styles; use them with `RichText::text_style` or `ui.style_mut()`.
pub fn dense() -> TextStyle {
    TextStyle::Name("dense".into())
}
pub fn label() -> TextStyle {
    TextStyle::Name("label".into())
}
pub fn title() -> TextStyle {
    TextStyle::Name("title".into())
}
pub fn page() -> TextStyle {
    TextStyle::Name("page".into())
}
pub fn h2() -> TextStyle {
    TextStyle::Name("h2".into())
}
pub fn h3() -> TextStyle {
    TextStyle::Name("h3".into())
}

/// The family that carries weight 600 once [`install_fonts`] ran.
fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

fn text_styles(touch: bool, semibold_installed: bool) -> BTreeMap<TextStyle, FontId> {
    let p = FontFamily::Proportional;
    let sb = if semibold_installed {
        semibold()
    } else {
        p.clone()
    };
    // Touch adds 2 px to body, dense, label and button; nothing is under 12 (UI-11).
    let s = |desktop: f32, phone: f32| if touch { phone } else { desktop };
    BTreeMap::from([
        (h2(), FontId::new(20.0, sb.clone())),
        (page(), FontId::new(18.0, sb.clone())),
        (h3(), FontId::new(16.0, sb.clone())),
        (title(), FontId::new(14.0, sb.clone())),
        (TextStyle::Body, FontId::new(s(14.0, 16.0), p.clone())),
        (dense(), FontId::new(s(13.0, 14.0), p.clone())),
        (label(), FontId::new(s(13.0, 14.0), sb.clone())),
        (TextStyle::Button, FontId::new(s(13.0, 15.0), sb.clone())),
        (TextStyle::Small, FontId::new(12.0, p)),
        (
            TextStyle::Monospace,
            FontId::new(s(12.0, 13.0), FontFamily::Monospace),
        ),
        (TextStyle::Heading, FontId::new(18.0, sb)),
    ])
}

fn alpha(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

fn visuals(dark: bool) -> egui::Visuals {
    let t = tokens(dark);
    let mut v = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.panel_fill = t.surface_app;
    v.window_fill = t.surface_paper;
    v.extreme_bg_color = t.surface_sunken;
    v.text_edit_bg_color = Some(t.surface_sunken);
    v.faint_bg_color = t.surface_sunken;
    v.code_bg_color = t.surface_sunken;
    v.override_text_color = None;
    v.weak_text_color = Some(t.text_secondary);
    v.hyperlink_color = t.accent_fg;
    v.warn_fg_color = t.status(Status::NeedsYou).fg;
    v.error_fg_color = t.status(Status::Error).fg;
    v.window_stroke = Stroke::new(1.0, t.border_hairline);
    v.window_corner_radius = CornerRadius::same(RADIUS_DIALOG);
    v.menu_corner_radius = CornerRadius::same(RADIUS_PANEL);
    v.window_shadow = if dark {
        Shadow {
            offset: [0, 18],
            blur: 56,
            spread: 0,
            color: alpha(0, 0, 0, 166),
        }
    } else {
        Shadow {
            offset: [0, 16],
            blur: 48,
            spread: 0,
            color: alpha(20, 24, 33, 61),
        }
    };
    v.popup_shadow = if dark {
        Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: alpha(0, 0, 0, 128),
        }
    } else {
        Shadow {
            offset: [0, 4],
            blur: 14,
            spread: 0,
            color: alpha(20, 24, 33, 36),
        }
    };
    // The focus ring is the selection stroke: 2 px accent, never removed (UI-72).
    v.selection.bg_fill = t.action_selected;
    v.selection.stroke = Stroke::new(2.0, t.accent_fg);
    let r = CornerRadius::same(RADIUS_CONTROL);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = t.surface_paper;
    w.noninteractive.weak_bg_fill = t.surface_paper;
    w.noninteractive.bg_stroke = Stroke::new(1.0, t.border_hairline);
    w.inactive.bg_fill = t.surface_paper;
    w.inactive.weak_bg_fill = t.surface_paper;
    w.inactive.bg_stroke = Stroke::new(1.0, t.border_strong);
    w.hovered.bg_fill = t.action_hover;
    w.hovered.weak_bg_fill = t.action_hover;
    w.hovered.bg_stroke = Stroke::new(1.0, t.border_strong);
    w.active.bg_fill = t.action_selected;
    w.active.weak_bg_fill = t.action_selected;
    w.active.bg_stroke = Stroke::new(1.0, t.border_strong);
    w.open.bg_fill = t.action_hover;
    w.open.weak_bg_fill = t.action_hover;
    for ws in [
        &mut w.noninteractive,
        &mut w.inactive,
        &mut w.hovered,
        &mut w.active,
        &mut w.open,
    ] {
        ws.fg_stroke.color = t.text_primary;
        ws.corner_radius = r;
    }
    v
}

fn style(dark: bool, touch: bool, reduced_motion: bool, semibold_installed: bool) -> egui::Style {
    let mut s = egui::Style {
        visuals: visuals(dark),
        text_styles: text_styles(touch, semibold_installed),
        ..egui::Style::default()
    };
    // The density lives here: heights come from helpers with `min_size`, never from
    // `interact_size`, which is only the smallest target.
    s.spacing.item_spacing = if touch {
        vec2(8.0, 8.0)
    } else {
        vec2(8.0, 4.0)
    };
    s.spacing.button_padding = if touch {
        vec2(12.0, 12.0)
    } else {
        vec2(8.0, 4.0)
    };
    s.spacing.interact_size = if touch {
        vec2(44.0, 44.0)
    } else {
        vec2(24.0, 24.0)
    };
    s.spacing.indent = 12.0;
    s.spacing.icon_width = 14.0;
    s.spacing.icon_spacing = 6.0;
    s.spacing.window_margin = Margin::ZERO;
    s.spacing.menu_margin = Margin::same(6);
    s.spacing.scroll = ScrollStyle::thin();
    s.interaction.tooltip_delay = 0.4;
    s.animation_time = if reduced_motion { 0.0 } else { 0.12 };
    s
}

fn semibold_flag() -> egui::Id {
    egui::Id::new("house_style_semibold")
}

/// Set the house style for both themes and switch to the one asked for. Call it once at start-up
/// and whenever the theme changes.
pub fn apply_house_style(ctx: &egui::Context, dark: bool) {
    apply_house_style_with(ctx, dark, false, false);
}

/// [`apply_house_style`] with the two switches the app owns: `touch` (phone width or a touch
/// screen: 44 px targets and 2 px larger text; decide it from `ctx.content_rect().width() < 600`)
/// and `reduced_motion` (egui cannot read the system setting, so offer one in Settings).
pub fn apply_house_style_with(ctx: &egui::Context, dark: bool, touch: bool, reduced_motion: bool) {
    let sb = ctx
        .data(|d| d.get_temp::<bool>(semibold_flag()))
        .unwrap_or(false);
    for (theme, is_dark) in [(Theme::Light, false), (Theme::Dark, true)] {
        ctx.set_style_of(theme, style(is_dark, touch, reduced_motion, sb));
    }
    ctx.set_theme(if dark { Theme::Dark } else { Theme::Light });
}

/// Register the embedded faces: `regular` and `bold` are Noto Sans Regular and Bold, `mono` is
/// Hack. Weight 600 is the `semibold` family. Call it once, then [`apply_house_style`] again.
pub fn install_fonts(
    ctx: &egui::Context,
    regular: &'static [u8],
    bold: &'static [u8],
    mono: &'static [u8],
) {
    let mut fonts = egui::FontDefinitions::default();
    for (name, bytes) in [("regular", regular), ("bold", bold), ("mono", mono)] {
        fonts.font_data.insert(
            name.to_owned(),
            std::sync::Arc::new(egui::FontData::from_static(bytes)),
        );
    }
    let fam = |f: &mut egui::FontDefinitions, family: FontFamily, names: &[&str]| {
        let list = f.families.entry(family).or_default();
        for (i, n) in names.iter().enumerate() {
            list.insert(i, (*n).to_owned());
        }
    };
    fam(&mut fonts, FontFamily::Proportional, &["regular"]);
    fam(&mut fonts, FontFamily::Monospace, &["mono"]);
    fonts
        .families
        .insert(semibold(), vec!["bold".to_owned(), "regular".to_owned()]);
    ctx.set_fonts(fonts);
    ctx.data_mut(|d| d.insert_temp(semibold_flag(), true));
}
