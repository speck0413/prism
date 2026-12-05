//! Design tokens as `Visuals`/`Style` values, set once per theme (egui.md). No `Color32` literal
//! lives anywhere else in the app: other modules ask this one for tokens and status colours.

use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Shadow, Stroke, TextStyle, Theme};
use std::collections::BTreeMap;

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// One status in one theme (UI-60 to UI-63).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// Every colour of one theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    text_disabled: rgb(0x8D95A3),
    border_hairline: rgb(0xE1E4EA),
    border_strong: rgb(0xC5CAD3),
    primary: rgb(0x2458D3),
    primary_hover: rgb(0x1D49B3),
    primary_contrast: rgb(0xFFFFFF),
    accent_fg: rgb(0x1D49B3),
    accent_soft: rgb(0xE4ECFC),
    scrim: Color32::from_rgba_premultiplied(0x0D, 0x0F, 0x15, 107),
    needs_you: status(0x8A4B00, 0xFFF1D6, 0xE9B44C, 0xB45309, 0xFFFFFF),
    waiting: status(0x4A5362, 0xECEEF2, 0xC5CAD3, 0x586172, 0xFFFFFF),
    usage: status(0x6B35C2, 0xF1E9FD, 0xC9B1F2, 0x6B35C2, 0xFFFFFF),
    ok: status(0x17693F, 0xE1F4E9, 0x9AD3B3, 0x1A7F4B, 0xFFFFFF),
    error: status(0xB3261E, 0xFDE7E4, 0xF0A8A0, 0xB3261E, 0xFFFFFF),
    running: status(0x1D49B3, 0xE4ECFC, 0xA9C0F3, 0x2458D3, 0xFFFFFF),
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
    text_disabled: rgb(0x6B7482),
    border_hairline: rgb(0x2E333D),
    border_strong: rgb(0x434A57),
    primary: rgb(0x3564DB),
    primary_hover: rgb(0x3F6DE3),
    primary_contrast: rgb(0xFFFFFF),
    accent_fg: rgb(0x8FB0FF),
    accent_soft: rgb(0x1B2747),
    scrim: Color32::from_rgba_premultiplied(0, 0, 0, 153),
    needs_you: status(0xFFC66B, 0x3A2A0C, 0x7A5718, 0xF2A93B, 0x1B1300),
    waiting: status(0xB4BCC9, 0x262A32, 0x434A57, 0x8791A1, 0x14161A),
    usage: status(0xC9AEFF, 0x2B2142, 0x5B4691, 0xA583F5, 0x160B33),
    ok: status(0x6FD9A4, 0x12301F, 0x256B45, 0x3BB67A, 0x05210F),
    error: status(0xFF9A8D, 0x3B1714, 0x8A3129, 0xE5594B, 0x1F0503),
    running: status(0x8FB0FF, 0x1B2747, 0x34509A, 0x3564DB, 0xFFFFFF),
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

/// Width classes (UI-08): phone below 600, medium to 1023, wide from 1024.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Width {
    Phone,
    Medium,
    Wide,
}

pub fn width_class(ctx: &egui::Context) -> Width {
    let w = ctx.content_rect().width();
    if w < 600.0 {
        Width::Phone
    } else if w < 1024.0 {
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
pub const DETAIL_PANEL: f32 = 340.0;
pub const STATUS_BAR: f32 = 22.0;
pub const TAB_ROW: f32 = 40.0;
pub const COMMAND_ROW: f32 = 60.0;
pub const COMMAND_ROW_SHORT: f32 = 42.0;
pub const FILE_TABS: f32 = 30.0;
pub const STATUS_HEADER: f32 = 64.0;
pub const DRAWER_TABS: f32 = 34.0;
pub const DRAWER: f32 = 260.0;
pub const SETTINGS_NAV: f32 = 216.0;
pub const READING_WIDTH: f32 = 760.0;
pub const PHONE_BAR_TOP: f32 = 48.0;
pub const PHONE_BAR_BOTTOM: f32 = 56.0;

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
    // Touch and phone: every size +2 (the floor stays 12).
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
    v.weak_text_color = Some(t.text_secondary);
    v.hyperlink_color = t.accent_fg;
    v.warn_fg_color = t.needs_you.fg;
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
    w.inactive.bg_stroke = Stroke::new(1.0, t.border_strong);
    w.hovered.bg_fill = t.action_hover;
    w.hovered.weak_bg_fill = t.action_hover;
    w.hovered.bg_stroke = Stroke::new(1.0, t.text_secondary);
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
