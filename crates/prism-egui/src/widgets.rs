//! Shared widgets, one function each: buttons by role, labelled fields, chips, progress bars,
//! segmented controls, cards, empty states and dialogs. Heights live here (not in
//! `interact_size`): compact 28, default 32, primary 36; touch makes everything 44.

use crate::icons::{self, Icon};
use crate::theme::{self, StatusColors};
use egui::{
    Button, Color32, Frame, Margin, Response, RichText, Sense, Stroke, TextStyle, Ui, Vec2,
    WidgetInfo, WidgetType,
};

pub fn touch(ui: &Ui) -> bool {
    ui.ctx().input(|i| i.has_touch_screen())
}

fn height(ui: &Ui, h: f32) -> f32 {
    if touch(ui) {
        44.0
    } else {
        h
    }
}

/// A button painted with one colour set, text in the contrast colour.
fn solid_button(
    ui: &mut Ui,
    text: &str,
    fill: Color32,
    hover: Color32,
    ink: Color32,
    h: f32,
    enabled: bool,
) -> Response {
    let h = height(ui, h);
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = egui::vec2(12.0, 0.0);
        let w = &mut ui.style_mut().visuals.widgets;
        for s in [&mut w.inactive, &mut w.hovered, &mut w.active] {
            s.fg_stroke.color = ink;
            s.bg_stroke = Stroke::NONE;
        }
        w.inactive.weak_bg_fill = fill;
        w.hovered.weak_bg_fill = hover;
        w.active.weak_bg_fill = hover;
        let btn = Button::new(RichText::new(text).text_style(TextStyle::Button))
            .min_size(egui::vec2(0.0, h));
        ui.add_enabled(enabled, btn)
    })
    .inner
}

/// The one primary action of a screen (36 high).
pub fn primary_button(ui: &mut Ui, text: &str) -> Response {
    primary_button_enabled(ui, text, true)
}

pub fn primary_button_enabled(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let t = theme::current(ui.ctx());
    solid_button(
        ui,
        text,
        t.primary,
        t.primary_hover,
        t.primary_contrast,
        36.0,
        enabled,
    )
}

/// The primary action of a row or a form (28 high, like the controls beside it).
pub fn primary_compact(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let t = theme::current(ui.ctx());
    solid_button(
        ui,
        text,
        t.primary,
        t.primary_hover,
        t.primary_contrast,
        28.0,
        enabled,
    )
}

/// A destructive action: error colour, only on the button that confirms it.
pub fn danger_button(ui: &mut Ui, text: &str) -> Response {
    let t = theme::current(ui.ctx());
    solid_button(
        ui,
        text,
        t.error.solid,
        t.error.solid.gamma_multiply(0.85),
        t.error.on_solid,
        32.0,
        true,
    )
}

/// The outlined default button (32 high, 1 px strong border, 13/600).
pub fn button(ui: &mut Ui, text: &str) -> Response {
    button_enabled(ui, text, true)
}

pub fn button_enabled(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let h = height(ui, 32.0);
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = egui::vec2(12.0, 0.0);
        ui.add_enabled(
            enabled,
            Button::new(RichText::new(text).text_style(TextStyle::Button))
                .min_size(egui::vec2(0.0, h)),
        )
    })
    .inner
}

/// The compact outlined button (28 high), for rows and forms.
pub fn button_compact(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let h = height(ui, 28.0);
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = egui::vec2(8.0, 0.0);
        ui.add_enabled(
            enabled,
            Button::new(RichText::new(text).text_style(TextStyle::Button))
                .min_size(egui::vec2(0.0, h)),
        )
    })
    .inner
}

/// A quiet button: no border, accent text, 13/600 (PRISM's "Cancel", "Open the app").
pub fn quiet_button(ui: &mut Ui, text: &str) -> Response {
    quiet_button_enabled(ui, text, true)
}

pub fn quiet_button_enabled(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let t = theme::current(ui.ctx());
    let h = height(ui, 28.0);
    // Keep the caller's layout, so quiet buttons sit in a wrapped row.
    let layout = *ui.layout();
    ui.scope_builder(egui::UiBuilder::new().layout(layout), |ui| {
        ui.spacing_mut().button_padding = egui::vec2(8.0, 0.0);
        let w = &mut ui.style_mut().visuals.widgets;
        w.inactive.weak_bg_fill = Color32::TRANSPARENT;
        w.inactive.bg_stroke = Stroke::NONE;
        w.hovered.bg_stroke = Stroke::NONE;
        w.active.bg_stroke = Stroke::NONE;
        ui.add_enabled(
            enabled,
            Button::new(
                RichText::new(text)
                    .text_style(TextStyle::Button)
                    .color(t.accent_fg),
            )
            .min_size(egui::vec2(0.0, h)),
        )
    })
    .inner
}

/// A 13/600 label.
pub fn label_text(ui: &mut Ui, text: &str) -> Response {
    ui.label(RichText::new(text).text_style(theme::label()))
}

/// A 12 px caption in the secondary colour that wraps.
pub fn help(ui: &mut Ui, text: &str) {
    let t = theme::current(ui.ctx());
    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(t.text_secondary)).wrap());
}

/// A label above a single-line field (32 high, sunken), linked for screen readers.
pub fn field(ui: &mut Ui, label: &str, value: &mut String, hint: &str) -> Response {
    let l = ui.label(RichText::new(label).text_style(theme::label()));
    ui.add_space(-2.0);
    text_field(ui, value, hint).labelled_by(l.id)
}

/// A bare 32 px field.
pub fn text_field(ui: &mut Ui, value: &mut String, hint: &str) -> Response {
    let h = height(ui, 32.0);
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .font(theme::input())
            .margin(Margin::symmetric(8, 6))
            .min_size(egui::vec2(0.0, h))
            .desired_width(f32::INFINITY),
    )
}

/// A name for a widget that only shows an icon or a few dots.
pub fn named(r: Response, name: &str) -> Response {
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, name));
    r
}

/// A card: raised surface, hairline border, radius 6, elevation 1, padding 12.
pub fn card_frame(ui: &Ui) -> Frame {
    let t = theme::current(ui.ctx());
    Frame::new()
        .fill(t.surface_raised)
        .stroke(Stroke::new(1.0, t.border_hairline))
        .corner_radius(theme::RADIUS_CARD)
        .shadow(t.shadow_card)
        .inner_margin(theme::S3 as i8)
}

/// A group of a page: a titled card (13/600 title).
pub fn section<R>(ui: &mut Ui, title: &str, body: impl FnOnce(&mut Ui) -> R) -> R {
    card_frame(ui)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            label_text(ui, title);
            body(ui)
        })
        .inner
}

pub fn chip_icon(ui: &mut Ui, icon: Option<Icon>, text: &str, c: &StatusColors) {
    let font = egui::FontId::new(12.0, egui::FontFamily::Proportional);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, c.fg);
    let icon_w = if icon.is_some() { 13.0 + 4.0 } else { 0.0 };
    let size = egui::vec2(8.0 + icon_w + galley.size().x + 8.0, 22.0);
    let (rect, r) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect(
            rect,
            255,
            c.bg,
            Stroke::new(1.0, c.border),
            egui::StrokeKind::Inside,
        );
        let mut x = rect.min.x + 8.0;
        if let Some(i) = icon {
            icons::paint(
                ui,
                i,
                egui::Rect::from_center_size(
                    egui::pos2(x + 6.5, rect.center().y),
                    Vec2::splat(13.0),
                ),
                c.fg,
            );
            x += 17.0;
        }
        ui.painter().galley(
            egui::pos2(x, rect.center().y - galley.size().y / 2.0),
            galley,
            c.fg,
        );
    }
    let name = text.to_string();
    r.widget_info(move || WidgetInfo::labeled(WidgetType::Label, true, name.clone()));
}

/// A solid badge (HS: "needs you" is a solid badge that names the reason): icon and words on
/// the status colour.
pub fn badge(ui: &mut Ui, icon: Icon, text: &str, c: &StatusColors) {
    let font = egui::FontId::new(12.0, crate::fonts::semibold());
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font, c.on_solid);
    let size = egui::vec2(8.0 + 14.0 + 4.0 + galley.size().x + 8.0, 22.0);
    let (rect, r) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, 255, c.solid);
        icons::paint(
            ui,
            icon,
            egui::Rect::from_center_size(
                egui::pos2(rect.min.x + 15.0, rect.center().y),
                Vec2::splat(14.0),
            ),
            c.on_solid,
        );
        ui.painter().galley(
            egui::pos2(rect.min.x + 26.0, rect.center().y - galley.size().y / 2.0),
            galley,
            c.on_solid,
        );
    }
    let name = text.to_string();
    r.widget_info(move || WidgetInfo::labeled(WidgetType::Label, true, name.clone()));
}

/// A progress bar: `frac` 0..1 in `fill` over the sunken colour.
pub fn progress_bar(ui: &mut Ui, frac: f32, h: f32, fill: Color32, width: f32) {
    let t = theme::current(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, h), Sense::hover());
    let r = (h / 2.0).round() as u8;
    // The track is the strong border so it shows on a tinted band too (UI-73).
    ui.painter().rect_filled(rect, r, t.border_strong);
    let w = (rect.width() * frac.clamp(0.0, 1.0)).max(if frac > 0.0 { h } else { 0.0 });
    if w > 0.0 {
        ui.painter().rect_filled(
            egui::Rect::from_min_size(rect.min, egui::vec2(w.min(rect.width()), h)),
            r,
            fill,
        );
    }
}

/// Colour of a context-use bar: ok below 65, needs-you 65 to 84, error from 85.
pub fn context_colour(t: &theme::Tokens, pct: f64) -> Color32 {
    if pct >= 85.0 {
        t.error.solid
    } else if pct >= 65.0 {
        t.running.solid
    } else {
        t.ok.solid
    }
}

/// A segmented control: a sunken well with the chosen option raised. Returns the clicked index.
/// Each option is `(text, accessible name)`.
pub fn segmented(ui: &mut Ui, options: &[(String, String)], selected: usize) -> Option<usize> {
    let t = *theme::current(ui.ctx());
    let h = height(ui, 28.0);
    let mut clicked = None;
    Frame::new()
        .fill(t.surface_sunken)
        .corner_radius(6)
        .inner_margin(2)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (i, (text, name)) in options.iter().enumerate() {
                    let on = i == selected;
                    let font = if on {
                        egui::FontId::new(13.0, crate::fonts::semibold())
                    } else {
                        egui::FontId::new(13.0, egui::FontFamily::Proportional)
                    };
                    let ink = if on { t.text_primary } else { t.text_secondary };
                    let galley = ui.painter().layout_no_wrap(text.clone(), font, ink);
                    let size = egui::vec2(galley.size().x + 20.0, h);
                    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
                    if on {
                        ui.painter().rect(
                            rect,
                            4,
                            t.surface_raised,
                            Stroke::new(1.0, t.border_hairline),
                            egui::StrokeKind::Inside,
                        );
                    } else if r.hovered() {
                        ui.painter().rect_filled(rect, 4, t.action_hover);
                    }
                    ui.painter().galley(
                        egui::pos2(rect.min.x + 10.0, rect.center().y - galley.size().y / 2.0),
                        galley,
                        ink,
                    );
                    let name = name.clone();
                    r.widget_info(move || {
                        WidgetInfo::selected(WidgetType::Button, true, on, name.clone())
                    });
                    if r.clicked() {
                        clicked = Some(i);
                    }
                }
            });
        });
    clicked
}

/// An empty state: a round sunken well with an icon, one heading, one line and one button.
/// Returns true when the button was clicked.
pub fn empty_state(
    ui: &mut Ui,
    icon: Icon,
    heading: &str,
    line: &str,
    button_text: Option<&str>,
) -> bool {
    let t = *theme::current(ui.ctx());
    let mut clicked = false;
    ui.vertical_centered(|ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
        ui.painter()
            .circle_filled(rect.center(), 28.0, t.surface_sunken);
        icons::paint(
            ui,
            icon,
            egui::Rect::from_center_size(rect.center(), Vec2::splat(24.0)),
            t.text_secondary,
        );
        ui.label(RichText::new(heading).text_style(theme::title()));
        ui.add(egui::Label::new(RichText::new(line).size(13.0).color(t.text_secondary)).wrap());
        if let Some(b) = button_text {
            ui.add_space(4.0);
            clicked = primary_button(ui, b).clicked();
        }
    });
    clicked
}

/// An inline problem next to what failed: error colours, plain words.
pub fn error_text(ui: &mut Ui, text: &str) {
    let t = theme::current(ui.ctx());
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .color(t.error.fg)
                .text_style(theme::dense()),
        )
        .wrap(),
    );
}

/// The one dropdown button (F-09): 28 high, outlined, regular weight, a thin chevron. `pinned`
/// draws it as a mode that is on (accent border and text). Hang a `Popup::menu` on the response.
pub fn dropdown(ui: &mut Ui, icon: Option<Icon>, text: &str, name: &str, pinned: bool) -> Response {
    let t = *theme::current(ui.ctx());
    let ink = if pinned { t.accent_fg } else { t.text_primary };
    let room = (ui.available_width() - 60.0).max(80.0);
    let g = text_rows(ui, text, theme::dense().resolve(ui.style()), ink, room, 1);
    let icon_w = if icon.is_some() { 20.0 } else { 0.0 };
    let w = 8.0 + icon_w + g.size().x + 6.0 + 14.0 + 6.0;
    let (rect, r) = ui.allocate_exact_size(egui::vec2(w, height(ui, 28.0)), Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if r.hovered() {
            t.action_hover
        } else if pinned {
            t.accent_soft
        } else {
            t.surface_paper
        };
        let edge = if pinned {
            t.accent_fg
        } else {
            t.border_control
        };
        ui.painter().rect(
            rect,
            4,
            fill,
            Stroke::new(1.0, edge),
            egui::StrokeKind::Inside,
        );
        let mut x = rect.min.x + 8.0;
        if let Some(i) = icon {
            icons::paint(
                ui,
                i,
                egui::Rect::from_center_size(
                    egui::pos2(x + 8.0, rect.center().y),
                    Vec2::splat(16.0),
                ),
                ink,
            );
            x += icon_w;
        }
        let gw = g.size().x;
        ui.painter()
            .galley(egui::pos2(x, rect.center().y - g.size().y / 2.0), g, ink);
        icons::paint(
            ui,
            Icon::ExpandMore,
            egui::Rect::from_center_size(
                egui::pos2(x + gw + 6.0 + 7.0, rect.center().y),
                Vec2::splat(14.0),
            ),
            t.text_secondary,
        );
    }
    let name = name.to_string();
    r.widget_info(move || WidgetInfo::labeled(WidgetType::Button, true, name.clone()));
    r
}

/// The fill of a selected row: the selected colour plus a 2 px accent edge on the left, so the
/// row does not differ from a hovered one by a faint tint alone (A-02).
pub fn selected_row(ui: &Ui, rect: egui::Rect, t: &theme::Tokens) {
    ui.painter().rect_filled(rect, 4, t.action_selected);
    ui.painter().rect_filled(
        egui::Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height()))
            .shrink2(egui::vec2(0.0, 4.0)),
        1,
        t.accent_fg,
    );
}

/// A hairline across the available width.
pub fn hairline(ui: &mut Ui) {
    let t = theme::current(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0, t.border_hairline);
}

/// What a dialog's footer decided.
pub struct DialogOut {
    pub closed: bool,
}

/// PRISM's dialog: width `width`, title 20/600 padded 16 x 24 with a hairline under it, body
/// padded 16 x 24, footer 12 x 24 with a hairline above, buttons on the right.
pub fn dialog(
    ctx: &egui::Context,
    id: &str,
    width: f32,
    title: &str,
    body: impl FnOnce(&mut Ui),
    footer: impl FnOnce(&mut Ui),
) -> DialogOut {
    let (mut body, mut footer) = (Some(body), Some(footer));
    dialog_with(ctx, id, width, title, |ui, part| match part {
        Part::Body => {
            if let Some(b) = body.take() {
                b(ui)
            }
        }
        Part::Footer => {
            if let Some(f) = footer.take() {
                f(ui)
            }
        }
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Body,
    Footer,
}

/// The button a dialog starts on (X-05): it takes the keyboard when nothing in the dialog has
/// it, so Enter and Space press it. For a question that loses something this is the safe
/// answer, never the red one. Esc closes every dialog the same way.
pub fn dialog_default(r: Response) -> Response {
    if r.ctx.memory(|m| m.focused().is_none()) {
        r.request_focus();
    }
    r
}

/// A dialog whose body and footer share state: one closure told which part to draw.
pub fn dialog_with(
    ctx: &egui::Context,
    id: &str,
    width: f32,
    title: &str,
    mut content: impl FnMut(&mut Ui, Part),
) -> DialogOut {
    let t = *theme::current(ctx);
    let width = width.min(ctx.content_rect().width() - 24.0);
    let frame = Frame::new()
        .fill(t.surface_paper)
        .stroke(Stroke::new(1.0, t.border_hairline))
        .corner_radius(theme::RADIUS_DIALOG)
        .shadow(t.shadow_dialog);
    let m = egui::Modal::new(egui::Id::new(id))
        .backdrop_color(t.scrim)
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 0.0;
            Frame::new()
                .inner_margin(Margin::symmetric(24, 16))
                .show(ui, |ui| {
                    ui.set_width(width - 48.0);
                    ui.label(RichText::new(title).text_style(theme::h2()));
                });
            hairline(ui);
            Frame::new()
                .inner_margin(Margin::symmetric(24, 16))
                .show(ui, |ui| {
                    ui.set_width(width - 48.0);
                    ui.spacing_mut().item_spacing.y = 4.0;
                    content(ui, Part::Body);
                });
            hairline(ui);
            Frame::new()
                .inner_margin(Margin::symmetric(24, 12))
                .show(ui, |ui| {
                    ui.set_width(width - 48.0);
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        content(ui, Part::Footer)
                    });
                });
        });
    DialogOut {
        closed: m.should_close(),
    }
}

/// A menu item: 32 high, 16 px icon column, 13 px label, radius-4 hover. Disabled items keep
/// their reason as the tooltip.
pub fn menu_item(ui: &mut Ui, icon: Option<Icon>, label: &str, enabled: bool) -> Response {
    menu_item_key(ui, icon, label, "", enabled)
}

/// A menu item with its shortcut right-aligned in caption grey. Menus are 220 to 320 wide.
pub fn menu_item_key(
    ui: &mut Ui,
    icon: Option<Icon>,
    label: &str,
    key: &str,
    enabled: bool,
) -> Response {
    let t = *theme::current(ui.ctx());
    let h = height(ui, 32.0);
    let w = ui.available_width().clamp(220.0, 320.0);
    ui.set_min_width(220.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, r) = ui.allocate_exact_size(egui::vec2(w, h), sense);
    if ui.is_rect_visible(rect) {
        if enabled && r.hovered() {
            ui.painter().rect_filled(rect, 4, t.action_hover);
        }
        let ink = if enabled {
            t.text_primary
        } else {
            t.text_disabled
        };
        if let Some(i) = icon {
            icons::paint(
                ui,
                i,
                egui::Rect::from_center_size(
                    egui::pos2(rect.min.x + 16.0, rect.center().y),
                    Vec2::splat(16.0),
                ),
                ink,
            );
        }
        // The key first, so a long label is cut before it instead of running under it.
        let mut room = rect.width() - 32.0 - 10.0;
        if !key.is_empty() {
            let k = ui.painter().text(
                egui::pos2(rect.max.x - 10.0, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                key,
                egui::FontId::new(12.0, egui::FontFamily::Proportional),
                t.text_secondary,
            );
            room -= k.width() + 12.0;
        }
        let g = text_rows(ui, label, theme::dense().resolve(ui.style()), ink, room, 1);
        ui.painter().galley(
            egui::pos2(rect.min.x + 32.0, rect.center().y - g.size().y / 2.0),
            g,
            ink,
        );
    }
    let name = label.to_string();
    r.widget_info(move || WidgetInfo::labeled(WidgetType::Button, enabled, name.clone()));
    r
}

/// Text laid out in at most `rows` rows of `width`, cut with an ellipsis.
pub fn text_rows(
    ui: &Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
    rows: usize,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_string(), font, color, width.max(1.0));
    job.wrap.max_rows = rows;
    job.wrap.break_anywhere = rows == 1;
    job.wrap.overflow_character = Some('…');
    ui.painter().layout_job(job)
}

/// Give a widget without a visible label its accessible name (a text field with only a hint).
pub fn accessible_name(ctx: &egui::Context, r: &Response, name: &str) {
    let name = name.to_string();
    ctx.accesskit_node_builder(r.id, |b| b.set_label(name));
}

/// How many rows of a list that can grow show before the rest fold away.
pub const LIST_SHOWN: usize = 8;

/// A list that can grow (house style: everything that can grow collapses): the first rows, then
/// the rest behind a closed "N more" header.
pub fn long_list(ui: &mut Ui, id: &str, len: usize, mut row: impl FnMut(&mut Ui, usize)) {
    for i in 0..len.min(LIST_SHOWN) {
        row(ui, i);
    }
    if len > LIST_SHOWN {
        egui::CollapsingHeader::new(format!("{} more", len - LIST_SHOWN))
            .id_salt(("long_list", id))
            .default_open(false)
            .show(ui, |ui| {
                for i in LIST_SHOWN..len {
                    row(ui, i);
                }
            });
    }
}
