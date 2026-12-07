//! Design tokens as `Visuals`/`Style` values, set once per theme (egui.md). No `Color32` literal
//! lives anywhere else in the app: other modules ask this one for tokens and status colours.

use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Shadow, Stroke, TextStyle, Theme};
use std::collections::BTreeMap;

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// The house-style kit's own theme file, the one `harness design kit` writes out. The status
/// colours are read from it, with its names, so this app's copy cannot drift from the kit's
/// (HS-10: needs you and error are red, running is yellow, waiting is grey).
#[path = "../../harness-core/src/defaults/design/egui-theme.rs"]
#[allow(dead_code)]
mod kit;

/// One status in one theme (UI-60 to UI-63).
pub use kit::StatusColors;

const fn kit_status(t: &kit::Tokens, s: kit::Status) -> StatusColors {
    t.statuses[s as usize]
}

/// Every colour of one theme.
#[derive(Clone, Copy, Debug, PartialEq)]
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
    /// The edge of a control (fields, outlined buttons): 3:1 against the surfaces (A-02). The
    /// kit's strong border (1.5:1) stays for lines that only decorate.
    pub border_control: Color32,
    pub primary: Color32,
    pub primary_hover: Color32,
    pub primary_contrast: Color32,
    pub accent_fg: Color32,
    pub accent_soft: Color32,
    pub scrim: Color32,
    pub needs_you: StatusColors,
    pub waiting: StatusColors,
    pub usage: StatusColors,
    pub ok: StatusColors,
    pub error: StatusColors,
    pub running: StatusColors,
    /// Context categories (the stacked bar), in the order of `breakdown`, then free space.
    pub categories: [Color32; 8],
    pub shadow_card: Shadow,
    pub shadow_popup: Shadow,
    pub shadow_dialog: Shadow,
}

const LIGHT: Tokens = Tokens {
    surface_app: rgb(0xF3F4F7),
    surface_paper: rgb(0xFFFFFF),
    surface_raised: rgb(0xFFFFFF),
    surface_sunken: rgb(0xECEEF2),
    action_hover: rgb(0xE9ECF2),
    action_selected: rgb(0xDCE6FB),
    text_primary: rgb(0x1B1F27),
    text_secondary: rgb(0x586172),
    // Dimmer than secondary, still 4.5:1 on the surfaces (the kit's 8D95A3 is 2.7:1): it is
    // read (placeholders, zero counts), not only seen (A-02).
    text_disabled: rgb(0x636B78),
    border_hairline: rgb(0xE1E4EA),
    border_strong: rgb(0xC5CAD3),
    border_control: rgb(0x828A97),
    primary: rgb(0x2458D3),
    primary_hover: rgb(0x1D49B3),
    primary_contrast: rgb(0xFFFFFF),
    accent_fg: rgb(0x1D49B3),
    accent_soft: rgb(0xE4ECFC),
    scrim: Color32::from_rgba_premultiplied(0x0D, 0x0F, 0x15, 107),
    needs_you: kit_status(&kit::LIGHT, kit::Status::NeedsYou),
    waiting: kit_status(&kit::LIGHT, kit::Status::Waiting),
    usage: kit_status(&kit::LIGHT, kit::Status::Usage),
    ok: kit_status(&kit::LIGHT, kit::Status::Ok),
    error: kit_status(&kit::LIGHT, kit::Status::Error),
    running: kit_status(&kit::LIGHT, kit::Status::Running),
    categories: [
        rgb(0x2458D3),
        rgb(0x6B35C2),
        rgb(0xB45309),
        rgb(0x1A7F4B),
        rgb(0x0E7490),
        rgb(0xBE185D),
        rgb(0x4D7C0F),
        rgb(0xC5CAD3),
    ],
    shadow_card: Shadow {
        offset: [0, 1],
        blur: 2,
        spread: 0,
        color: Color32::from_rgba_premultiplied(2, 2, 3, 20),
    },
    shadow_popup: Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_rgba_premultiplied(3, 3, 5, 36),
    },
    shadow_dialog: Shadow {
        offset: [0, 16],
        blur: 48,
        spread: 0,
        color: Color32::from_rgba_premultiplied(5, 6, 8, 61),
    },
};

const DARK: Tokens = Tokens {
    surface_app: rgb(0x14161A),
    surface_paper: rgb(0x1C1F25),
    surface_raised: rgb(0x23272F),
    surface_sunken: rgb(0x171A1F),
    action_hover: rgb(0x2A2F39),
    action_selected: rgb(0x26365C),
    text_primary: rgb(0xE6E9EF),
    text_secondary: rgb(0xA3ACBA),
    text_disabled: rgb(0x8A93A1),
    border_hairline: rgb(0x2E333D),
    border_strong: rgb(0x434A57),
    border_control: rgb(0x6F7786),
    primary: rgb(0x3564DB),
    primary_hover: rgb(0x3F6DE3),
    primary_contrast: rgb(0xFFFFFF),
    accent_fg: rgb(0x8FB0FF),
    accent_soft: rgb(0x1B2747),
    scrim: Color32::from_rgba_premultiplied(0, 0, 0, 153),
    needs_you: kit_status(&kit::DARK, kit::Status::NeedsYou),
    waiting: kit_status(&kit::DARK, kit::Status::Waiting),
    usage: kit_status(&kit::DARK, kit::Status::Usage),
    ok: kit_status(&kit::DARK, kit::Status::Ok),
    error: kit_status(&kit::DARK, kit::Status::Error),
    running: kit_status(&kit::DARK, kit::Status::Running),
    categories: [
        rgb(0x6C93F5),
        rgb(0xA583F5),
        rgb(0xF2A93B),
        rgb(0x3BB67A),
        rgb(0x38BDF8),
        rgb(0xF472B6),
        rgb(0xA3E635),
        rgb(0x434A57),
    ],
    shadow_card: Shadow {
        offset: [0, 1],
        blur: 2,
        spread: 0,
        color: Color32::from_rgba_premultiplied(0, 0, 0, 102),
    },
    shadow_popup: Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_rgba_premultiplied(0, 0, 0, 128),
    },
    shadow_dialog: Shadow {
        offset: [0, 18],
        blur: 56,
        spread: 0,
        color: Color32::from_rgba_premultiplied(0, 0, 0, 166),
    },
};

pub fn tokens(theme: Theme) -> &'static Tokens {
    match theme {
        Theme::Light => &LIGHT,
        Theme::Dark => &DARK,
    }
}

/// The tokens of the theme the context is showing now.
pub fn current(ctx: &egui::Context) -> &'static Tokens {
    tokens(ctx.theme())
}

/// Width classes: medium below 1024, wide from 1024. (A desktop app: no phone layout.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Width {
    Medium,
    Wide,
}

pub fn width_class(ctx: &egui::Context) -> Width {
    let w = ctx.content_rect().width();
    if w < 1024.0 {
        Width::Medium
    } else {
        Width::Wide
    }
}

/// Space steps (UI-12): 4, 8, 12, 16, 24, 32.
pub const S1: f32 = 4.0;
pub const S2: f32 = 8.0;
pub const S3: f32 = 12.0;
pub const S4: f32 = 16.0;
pub const S6: f32 = 24.0;
pub const S8: f32 = 32.0;

pub const RADIUS_CONTROL: u8 = 4;
pub const RADIUS_CARD: u8 = 6;
pub const RADIUS_PANEL: u8 = 10;
pub const RADIUS_DIALOG: u8 = 12;

pub const SIDE_PANEL: f32 = 240.0;
pub const SIDE_PANEL_NARROW: f32 = 200.0;
pub const STATUS_BAR: f32 = 22.0;
pub const TAB_ROW: f32 = 40.0;
/// App bar 40 + command row 44 = 84 (UI-02).
pub const COMMAND_ROW: f32 = 44.0;
pub const STATUS_HEADER: f32 = 32.0;
pub const DRAWER_TABS: f32 = 34.0;
pub const DRAWER: f32 = 260.0;
pub const READING_WIDTH: f32 = 720.0;

fn h(name: &str) -> TextStyle {
    TextStyle::Name(name.into())
}
pub fn h1() -> TextStyle {
    h("h1")
}
pub fn h2() -> TextStyle {
    h("h2")
}
pub fn page() -> TextStyle {
    h("page")
}
pub fn h3() -> TextStyle {
    h("h3")
}
pub fn title() -> TextStyle {
    h("title")
}
pub fn dense() -> TextStyle {
    h("dense")
}
pub fn label() -> TextStyle {
    h("label")
}
pub fn input() -> TextStyle {
    h("input")
}

fn text_styles(touch: bool) -> BTreeMap<TextStyle, FontId> {
    let p = FontFamily::Proportional;
    let b = crate::fonts::semibold();
    // Touch: every size +2 (the floor stays 12).
    let s = |size: f32| if touch { size + 2.0 } else { size };
    BTreeMap::from([
        (h1(), FontId::new(s(24.0), b.clone())),
        (h2(), FontId::new(s(20.0), b.clone())),
        (page(), FontId::new(s(18.0), b.clone())),
        (h3(), FontId::new(s(16.0), b.clone())),
        (title(), FontId::new(s(14.0), b.clone())),
        (TextStyle::Body, FontId::new(s(14.0), p.clone())),
        (dense(), FontId::new(s(13.0), p.clone())),
        (label(), FontId::new(s(13.0), b.clone())),
        (TextStyle::Small, FontId::new(12.0, p.clone())),
        (TextStyle::Button, FontId::new(s(13.0), b)),
        (
            TextStyle::Monospace,
            FontId::new(12.0, FontFamily::Monospace),
        ),
        (input(), FontId::new(s(13.0), p)),
    ])
}

fn visuals(theme: Theme) -> egui::Visuals {
    let t = tokens(theme);
    let mut v = match theme {
        Theme::Light => egui::Visuals::light(),
        Theme::Dark => egui::Visuals::dark(),
    };
    v.panel_fill = t.surface_app;
    v.window_fill = t.surface_paper;
    v.extreme_bg_color = t.surface_sunken;
    v.text_edit_bg_color = Some(t.surface_sunken);
    v.faint_bg_color = t.surface_sunken;
    v.code_bg_color = t.surface_sunken;
    v.override_text_color = None;
    // Placeholders: dimmer than typed text in both themes, so an empty form looks empty (S-07).
    v.weak_text_color = Some(t.text_disabled);
    v.hyperlink_color = t.accent_fg;
    v.warn_fg_color = t.running.fg;
    v.error_fg_color = t.error.fg;
    v.window_stroke = Stroke::new(1.0, t.border_hairline);
    v.window_corner_radius = CornerRadius::same(RADIUS_DIALOG);
    v.menu_corner_radius = CornerRadius::same(RADIUS_PANEL);
    v.window_shadow = t.shadow_dialog;
    v.popup_shadow = t.shadow_popup;
    v.striped = false;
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
    w.inactive.bg_stroke = Stroke::new(1.0, t.border_control);
    w.hovered.bg_fill = t.action_hover;
    w.hovered.weak_bg_fill = t.action_hover;
    w.hovered.bg_stroke = Stroke::new(1.0, t.text_secondary);
    w.active.bg_fill = t.action_selected;
    w.active.weak_bg_fill = t.action_selected;
    w.active.bg_stroke = Stroke::new(1.0, t.border_control);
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
        ws.expansion = 0.0;
    }
    v
}

fn style(theme: Theme, touch: bool, reduced_motion: bool) -> egui::Style {
    let mut s = egui::Style {
        visuals: visuals(theme),
        text_styles: text_styles(touch),
        ..egui::Style::default()
    };
    s.spacing.item_spacing = egui::vec2(S2, if touch { S2 } else { S1 });
    s.spacing.button_padding = egui::vec2(S2, if touch { S2 } else { S1 });
    s.spacing.interact_size = egui::vec2(
        if touch { 44.0 } else { 24.0 },
        if touch { 44.0 } else { 24.0 },
    );
    s.spacing.indent = 12.0;
    s.spacing.icon_spacing = 6.0;
    s.spacing.icon_width = 14.0;
    s.spacing.window_margin = Margin::ZERO;
    s.spacing.menu_margin = Margin::same(6);
    s.spacing.scroll = egui::style::ScrollStyle::thin();
    s.animation_time = if reduced_motion { 0.0 } else { 0.12 };
    s.interaction.tooltip_delay = 0.4;
    s
}

/// Everything the user can change that affects the whole look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub preference: egui::ThemePreference,
    pub reduced_motion: bool,
    pub touch: bool,
}

/// Set both themes' visuals and styles on the context.
pub fn apply(ctx: &egui::Context, look: Look) {
    ctx.set_theme(look.preference);
    for theme in [Theme::Light, Theme::Dark] {
        ctx.set_style_of(theme, style(theme, look.touch, look.reduced_motion));
    }
}

/// A fill with `bg`, a 1 px `border` and the status colour's text, for chips and banners.
pub fn chip_frame(c: &StatusColors) -> egui::Frame {
    egui::Frame::new()
        .fill(c.bg)
        .stroke(Stroke::new(1.0, c.border))
        .corner_radius(CornerRadius::same(255))
        .inner_margin(Margin::symmetric(S2 as i8, S1 as i8 / 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_colours_are_the_kits_with_the_kits_names() {
        for (dark, t) in [(false, tokens(Theme::Light)), (true, tokens(Theme::Dark))] {
            let k = kit::tokens(dark);
            assert_eq!(t.needs_you, k.status(kit::Status::NeedsYou));
            assert_eq!(t.waiting, k.status(kit::Status::Waiting));
            assert_eq!(t.usage, k.status(kit::Status::Usage));
            assert_eq!(t.ok, k.status(kit::Status::Ok));
            assert_eq!(t.error, k.status(kit::Status::Error));
            assert_eq!(t.running, k.status(kit::Status::Running));
            // HS-10: needs you is red like error; running is the yellow (amber in dark).
            assert_eq!(t.needs_you.solid, t.error.solid);
            assert_ne!(t.running.solid, t.error.solid);
            assert_eq!(t.surface_app, k.surface_app);
            assert_eq!(t.primary, k.primary);
        }
    }

    #[test]
    fn displayed_status_colours_did_not_change() {
        // The values the app showed before the kit became the source (hex of the solid colours).
        let l = tokens(Theme::Light);
        assert_eq!(l.running.solid, rgb(0xB45309));
        assert_eq!(l.error.solid, rgb(0xB3261E));
        assert_eq!(l.ok.solid, rgb(0x1A7F4B));
        let d = tokens(Theme::Dark);
        assert_eq!(d.running.fg, rgb(0xFFC66B));
        assert_eq!(d.error.solid, rgb(0xE5594B));
    }
}
