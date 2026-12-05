//! Shared widgets, one function each (UI-18): buttons by role, labelled fields, banners, chips.

use crate::theme::{self, StatusColors};
use egui::{Button, Color32, Frame, Response, RichText, Stroke, Ui, WidgetInfo, WidgetType};

/// A button painted with one status or primary colour set, text in the contrast colour.
fn solid_button(
    ui: &mut Ui,
    text: &str,
    fill: Color32,
    hover: Color32,
    ink: Color32,
    height: f32,
    enabled: bool,
) -> Response {
    ui.scope(|ui| {
        let w = &mut ui.style_mut().visuals.widgets;
        for s in [&mut w.inactive, &mut w.hovered, &mut w.active] {
            s.fg_stroke.color = ink;
            s.bg_stroke = Stroke::NONE;
        }
        w.inactive.weak_bg_fill = fill;
        w.hovered.weak_bg_fill = hover;
        w.active.weak_bg_fill = hover;
        let btn = Button::new(RichText::new(text).text_style(egui::TextStyle::Button))
            .min_size(egui::vec2(0.0, height));
        ui.add_enabled(enabled, btn)
    })
    .inner
}

/// The one primary action of a screen (UI-40).
pub fn primary_button(ui: &mut Ui, text: &str) -> Response {
    let t = theme::current(ui.ctx());
    let h = if ui.ctx().input(|i| i.has_touch_screen()) {
        44.0
    } else {
        36.0
    };
    solid_button(
        ui,
        text,
        t.primary,
        t.primary_hover,
        t.primary_contrast,
        h,
        true,
    )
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

/// A destructive action: error colour, never the only way to an outcome.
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

pub fn heading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).text_style(theme::h1()).strong());
}

pub fn subheading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).text_style(theme::h3()).strong());
}

pub fn help(ui: &mut Ui, text: &str) {
    let t = theme::current(ui.ctx());
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .text_style(theme::dense())
                .color(t.text_secondary),
        )
        .wrap(),
    );
}

/// A label above a single-line field, linked for screen readers (UI-43).
pub fn field(ui: &mut Ui, label: &str, value: &mut String, hint: &str) -> Response {
    let l = ui.label(RichText::new(label).text_style(theme::label()));
    let r = ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .font(theme::input())
            .desired_width(f32::INFINITY),
    );
    r.labelled_by(l.id)
}

/// A name for a widget that only shows an icon or a few dots.
pub fn named(r: Response, name: &str) -> Response {
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, name));
    r
}

/// A card: raised surface, hairline border, small shadow (elevation-1).
pub fn card_frame(ui: &Ui) -> Frame {
    let t = theme::current(ui.ctx());
    Frame::new()
        .fill(t.surface_raised)
        .stroke(Stroke::new(1.0, t.border_hairline))
        .corner_radius(theme::RADIUS_CARD)
        .shadow(t.shadow_card)
        .inner_margin(theme::S3 as i8)
}

/// A section of a page: a titled card.
pub fn section<R>(ui: &mut Ui, title: &str, body: impl FnOnce(&mut Ui) -> R) -> R {
    card_frame(ui)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            subheading(ui, title);
            ui.add_space(theme::S1);
            body(ui)
        })
        .inner
}

/// A small pill with a status word: colour is never the only cue (UI-60).
pub fn chip(ui: &mut Ui, text: &str, c: &StatusColors) {
    theme::chip_frame(c).show(ui, |ui| {
        ui.label(RichText::new(text).text_style(theme::dense()).color(c.fg));
    });
}

/// An inline problem next to what failed (UI-50): error colours, plain words.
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
