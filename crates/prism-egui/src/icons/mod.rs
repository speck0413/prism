//! Icons: Material Icons (Outlined) drawn from SVG paths (`paths.rs`), rasterised with
//! `vello_cpu` the way epaint rasterises glyphs, one white alpha texture per (icon, physical
//! size), tinted when drawn so they follow the theme. `icon` and `icon_button` are the entry points.

mod paths;

use egui::{Color32, Context, Rect, Response, Sense, TextureHandle, TextureOptions, Ui, Vec2};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use vello_cpu::color;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Board,
    Chat,
    Dashboard,
    Runs,
    Memory,
    Settings,
    FolderOpen,
    Add,
    Refresh,
    Send,
    Stop,
    PlayArrow,
    Retry,
    CheckCircle,
    Error,
    Person,
    Schedule,
    Idle,
    Hourglass,
    Bell,
    Search,
    MoreHoriz,
    ExpandMore,
    ExpandLess,
    ChevronRight,
    Close,
    Terminal,
    File,
    Cost,
    NoteAdd,
    History,
    LightMode,
    DarkMode,
    Cloud,
    LinkOff,
    Lock,
    Shield,
    Extension,
    Workflow,
    Robot,
    Dns,
    Lightbulb,
    NewFolder,
    ChatBubble,
    Flag,
    Check,
    Warning,
    Info,
    Block,
    Undo,
    Home,
    List,
    Sidebar,
    /// The one looping mark for "running": three bars (UI-61). Drawn live, not rasterised.
    Running,
    Minus,
    Speed,
    ArrowUp,
    ArrowDown,
    Edit,
    Keyboard,
}

type Cache = Arc<Mutex<HashMap<(Icon, u32), TextureHandle>>>;

fn texture(ctx: &Context, icon: Icon, px: u32) -> TextureHandle {
    let cache: Cache = ctx.data_mut(|d| {
        d.get_temp_mut_or_insert_with(egui::Id::new("icon-cache"), Cache::default)
            .clone()
    });
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    map.entry((icon, px))
        .or_insert_with(|| {
            ctx.load_texture(
                format!("icon-{icon:?}-{px}"),
                raster(icon, px),
                TextureOptions::LINEAR,
            )
        })
        .clone()
}

/// The icon as white pixels with alpha, `px` x `px`.
fn raster(icon: Icon, px: u32) -> egui::ColorImage {
    let px = px.clamp(4, 512);
    let mut path = kurbo::BezPath::new();
    for d in paths::paths(icon) {
        if let Ok(p) = kurbo::BezPath::from_svg(d) {
            path.extend(p);
        }
    }
    let mut ctx = vello_cpu::RenderContext::new(px as u16, px as u16);
    ctx.set_transform(kurbo::Affine::scale(f64::from(px) / 24.0));
    ctx.set_paint(color::OpaqueColor::<color::Srgb>::WHITE);
    ctx.fill_path(&path);
    let mut dest = vello_cpu::Pixmap::new(px as u16, px as u16);
    let mut resources = vello_cpu::Resources::new();
    ctx.render_to_pixmap(&mut resources, &mut dest);
    let bytes = dest.data_as_u8_slice();
    let pixels = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| Color32::from_rgba_premultiplied(c[0], c[1], c[2], c[3]))
        .collect();
    egui::ColorImage::new([px as usize; 2], pixels)
}

/// Paint `icon` into `rect` in `tint`.
pub fn paint(ui: &Ui, icon: Icon, rect: Rect, tint: Color32) {
    if icon == Icon::Running {
        return paint_running(ui, rect, tint);
    }
    let ppp = ui.ctx().pixels_per_point();
    let px = (rect.width().min(rect.height()) * ppp).round().max(4.0) as u32;
    let tex = texture(ui.ctx(), icon, px);
    let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    let side = rect.width().min(rect.height());
    let square = Rect::from_center_size(rect.center(), Vec2::splat(side));
    ui.painter().image(tex.id(), square, uv, tint);
}

/// Three bars that rise and fall in turn (still when motion is reduced).
fn paint_running(ui: &Ui, rect: Rect, tint: Color32) {
    let side = rect.width().min(rect.height());
    let sq = Rect::from_center_size(rect.center(), Vec2::splat(side));
    let moving = ui.style().animation_time > 0.0;
    let time = if moving {
        ui.ctx().input(|i| i.time)
    } else {
        0.0
    };
    if moving {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(60));
    }
    let w = side * 0.2;
    for k in 0..3 {
        let phase = time * 4.0 + f64::from(k) * 1.4;
        let h = if moving {
            0.35 + 0.55 * ((phase.sin() * 0.5 + 0.5) as f32)
        } else {
            [0.8, 0.55, 0.7][k as usize]
        };
        let x = sq.min.x + side * (0.12 + 0.32 * k as f32);
        let bar = Rect::from_min_max(
            egui::pos2(x, sq.max.y - side * 0.1 - side * 0.8 * h),
            egui::pos2(x + w, sq.max.y - side * 0.1),
        );
        ui.painter().rect_filled(bar, w / 2.0, tint);
    }
}

/// An icon of `size` points in the text colour.
pub fn icon(ui: &mut Ui, icon: Icon, size: f32) -> Response {
    let c = ui.visuals().text_color();
    icon_colored(ui, icon, size, c)
}

pub fn icon_colored(ui: &mut Ui, icon: Icon, size: f32, tint: Color32) -> Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint(ui, icon, rect, tint);
    }
    r
}

/// A quiet 28 x 28 icon button with a tooltip and an accessible name (the tooltip text).
pub fn icon_button(ui: &mut Ui, icon: Icon, name: &str) -> Response {
    icon_button_sized(ui, icon, name, 16.0, 28.0)
}

pub fn icon_button_sized(ui: &mut Ui, icon: Icon, name: &str, glyph: f32, hit: f32) -> Response {
    let hit = if ui.ctx().input(|i| i.has_touch_screen()) {
        hit.max(44.0)
    } else {
        hit
    };
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(hit), Sense::click());
    if ui.is_rect_visible(rect) {
        let v = ui.style().interact(&r);
        if r.hovered() || r.is_pointer_button_down_on() {
            ui.painter().rect_filled(rect, 4, v.weak_bg_fill);
        }
        paint(
            ui,
            icon,
            Rect::from_center_size(rect.center(), Vec2::splat(glyph)),
            ui.visuals().text_color(),
        );
        if r.has_focus() {
            ui.painter().rect_stroke(
                rect,
                4,
                ui.visuals().selection.stroke,
                egui::StrokeKind::Inside,
            );
        }
    }
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), name));
    r.on_hover_text(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_path_parses_and_draws_pixels() {
        let all = [
            Icon::Board,
            Icon::Chat,
            Icon::Dashboard,
            Icon::Runs,
            Icon::Memory,
            Icon::Settings,
            Icon::FolderOpen,
            Icon::Add,
            Icon::Refresh,
            Icon::Send,
            Icon::Stop,
            Icon::PlayArrow,
            Icon::Retry,
            Icon::CheckCircle,
            Icon::Error,
            Icon::Person,
            Icon::Schedule,
            Icon::Idle,
            Icon::Hourglass,
            Icon::Bell,
            Icon::Search,
            Icon::MoreHoriz,
            Icon::ExpandMore,
            Icon::ExpandLess,
            Icon::ChevronRight,
            Icon::Close,
            Icon::Terminal,
            Icon::File,
            Icon::Cost,
            Icon::NoteAdd,
            Icon::History,
            Icon::LightMode,
            Icon::DarkMode,
            Icon::Cloud,
            Icon::LinkOff,
            Icon::Lock,
            Icon::Shield,
            Icon::Extension,
            Icon::Workflow,
            Icon::Robot,
            Icon::Dns,
            Icon::Lightbulb,
            Icon::NewFolder,
            Icon::ChatBubble,
            Icon::Flag,
            Icon::Check,
            Icon::Warning,
            Icon::Info,
            Icon::Block,
            Icon::Undo,
            Icon::Home,
            Icon::List,
            Icon::Sidebar,
            Icon::Running,
            Icon::Minus,
            Icon::Speed,
            Icon::ArrowUp,
            Icon::ArrowDown,
            Icon::Edit,
            Icon::Keyboard,
        ];
        for i in all {
            let img = raster(i, 32);
            assert!(img.pixels.iter().any(|p| p.a() > 200), "{i:?} drew nothing");
            assert!(
                img.pixels.iter().any(|p| p.a() == 0),
                "{i:?} filled the whole square"
            );
        }
    }
}
