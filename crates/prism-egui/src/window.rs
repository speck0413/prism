//! Keep the window on the screen: the size it opens with (or one the OS restored) must fit the
//! monitor it is on, or the right-hand part of the dashboard is off-screen.

/// The most of the work area the window may take, per side.
const SHARE: f32 = 0.9;

/// Where the taskbar is unknown (not Windows): keep this much of the monitor free, in points.
const SAFE_MARGIN: f32 = 48.0;

/// A rectangle in points: left, top, right, bottom.
pub type Area = [f32; 4];

/// The inner size and outer top-left corner (points) that put a window fully inside `work`, the
/// part of the monitor the taskbar leaves free. `inner` and `outer` are the window's current
/// sizes, so `outer - inner` is the title bar and frame. The outer size may take at most 90% of
/// the work area per side; the window is centred in it. `outer_at` is where the window is now
/// (None when unknown): `None` is returned only when it already lies inside the work area.
pub fn fit_to_work_area(
    inner: [f32; 2],
    outer: [f32; 2],
    outer_at: Option<[f32; 2]>,
    work: Area,
) -> Option<([f32; 2], [f32; 2])> {
    let w = [work[2] - work[0], work[3] - work[1]];
    if w[0] < 1.0 || w[1] < 1.0 {
        return None;
    }
    let cap = [w[0] * SHARE, w[1] * SHARE];
    let inside = outer_at.is_none_or(|p| {
        p[0] >= work[0]
            && p[1] >= work[1]
            && p[0] + outer[0] <= work[2]
            && p[1] + outer[1] <= work[3]
    });
    if inside && outer[0] <= cap[0] && outer[1] <= cap[1] {
        return None;
    }
    let frame = [
        (outer[0] - inner[0]).max(0.0),
        (outer[1] - inner[1]).max(0.0),
    ];
    let new_outer = [outer[0].min(cap[0]), outer[1].min(cap[1])];
    let size = [
        (new_outer[0] - frame[0]).max(1.0),
        (new_outer[1] - frame[1]).max(1.0),
    ];
    let at = [
        work[0] + (w[0] - new_outer[0]) / 2.0,
        work[1] + (w[1] - new_outer[1]) / 2.0,
    ];
    Some((size, at))
}

/// The work area (points) of the monitor the window is on: Windows asks the OS (taskbar
/// excluded, wherever it is docked); elsewhere the monitor minus a safe margin at the bottom.
fn work_area(ctx: &egui::Context, monitor: egui::Vec2) -> (Area, bool) {
    #[cfg(windows)]
    if let Some(a) = windows_work_area(ctx.pixels_per_point()) {
        return (a, true);
    }
    let _ = ctx;
    (
        [0.0, 0.0, monitor.x, (monitor.y - SAFE_MARGIN).max(1.0)],
        false,
    )
}

#[cfg(windows)]
fn windows_work_area(ppp: f32) -> Option<Area> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO,
        MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
    // SAFETY: plain Win32 queries on the UI thread with a correctly sized, zeroed out-struct.
    unsafe {
        let hwnd = GetActiveWindow();
        let mon = if hwnd.is_null() {
            MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
        } else {
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
        };
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut info) == 0 || ppp <= 0.0 {
            return None;
        }
        let r = info.rcWork;
        Some([
            r.left as f32 / ppp,
            r.top as f32 / ppp,
            r.right as f32 / ppp,
            r.bottom as f32 / ppp,
        ])
    }
}

/// Run on every frame until the monitor is known: shrink and centre the window once if its
/// outer size does not fit the work area. Returns true when it has looked (so the caller stops).
pub fn clamp_once(ctx: &egui::Context) -> bool {
    let (monitor, inner, outer) = ctx.input(|i| {
        let v = i.viewport();
        (v.monitor_size, v.inner_rect, v.outer_rect)
    });
    let (Some(monitor), Some(inner)) = (monitor, inner) else {
        return false;
    };
    let (work, positioned) = work_area(ctx, monitor);
    let outer = outer.unwrap_or(inner);
    let at = positioned.then_some([outer.min.x, outer.min.y]);
    if let Some((size, at)) = fit_to_work_area(
        [inner.width(), inner.height()],
        [outer.width(), outer.height()],
        at,
        work,
    ) {
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size.into()));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(at.into()));
    }
    true
}

/// Wraps the app: on the first frames that know the monitor, the window is fitted to it.
pub struct Fitted<A> {
    app: A,
    done: bool,
}

impl<A> Fitted<A> {
    pub fn new(app: A) -> Self {
        Self { app, done: false }
    }
}

impl<A: eframe::App> eframe::App for Fitted<A> {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if !self.done {
            self.done = clamp_once(ui.ctx());
        }
        self.app.ui(ui, frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Area = [0.0, 0.0, 1280.0, 752.0]; // 1280x800 with a 48 px taskbar at the bottom

    #[test]
    fn a_window_inside_the_work_area_is_left_alone() {
        assert_eq!(
            fit_to_work_area([1100.0, 600.0], [1116.0, 639.0], Some([40.0, 20.0]), WORK),
            None
        );
        assert_eq!(
            fit_to_work_area([1100.0, 600.0], [1116.0, 639.0], None, WORK),
            None
        );
    }

    #[test]
    fn the_measured_case_the_outer_size_is_what_counts() {
        // Inner 1100x720 + 16x39 frame = 1116x759 outer: taller than the 752 px work area.
        let (size, at) =
            fit_to_work_area([1100.0, 720.0], [1116.0, 759.0], Some([26.0, 26.0]), WORK).unwrap();
        // Outer is capped at 90% of 752 = 676.8, so inner is 39 less.
        assert!((size[1] - (676.8 - 39.0)).abs() < 0.01);
        assert_eq!(size[0], 1100.0);
        let outer_h = size[1] + 39.0;
        assert!(at[1] >= 0.0 && at[1] + outer_h <= 752.0);
        assert!((at[1] - (752.0 - outer_h) / 2.0).abs() < 0.01);
    }

    #[test]
    fn a_window_that_fits_but_sits_behind_the_taskbar_is_moved() {
        let (size, at) =
            fit_to_work_area([1000.0, 500.0], [1016.0, 539.0], Some([100.0, 400.0]), WORK).unwrap();
        assert_eq!(size, [1000.0, 500.0]);
        assert_eq!(at, [132.0, 106.5]);
    }

    #[test]
    fn a_taskbar_at_the_top_or_left_offsets_the_position() {
        let top: Area = [0.0, 48.0, 1280.0, 800.0];
        let (size, at) = fit_to_work_area([1900.0, 1000.0], [1916.0, 1039.0], None, top).unwrap();
        let outer = [size[0] + 16.0, size[1] + 39.0];
        assert!((outer[0] - 1152.0).abs() < 0.01 && (outer[1] - 676.8).abs() < 0.01);
        assert!(at[1] >= 48.0 && at[1] + outer[1] <= 800.0);
        let left: Area = [48.0, 0.0, 1280.0, 800.0];
        let (size, at) = fit_to_work_area([1900.0, 700.0], [1916.0, 739.0], None, left).unwrap();
        let outer = [size[0] + 16.0, size[1] + 39.0];
        assert!(at[0] >= 48.0 && at[0] + outer[0] <= 1280.0);
        assert!((outer[0] - 1232.0 * 0.9).abs() < 0.01);
    }

    #[test]
    fn an_unknown_work_area_changes_nothing() {
        assert_eq!(
            fit_to_work_area([1920.0, 1080.0], [1936.0, 1119.0], None, [0.0; 4]),
            None
        );
    }
}
