//! Keep the window on the screen: the size it opens with (or one the OS restored) must fit the
//! monitor it is on, or the right-hand part of the dashboard is off-screen.

/// The most of the monitor the window may take, per side.
const SHARE: f32 = 0.9;

/// The size and top-left corner (all in points) that put a window of `size` fully on a monitor
/// of `monitor` points, centred, at most 90% of it per side. `None` when it already fits.
pub fn fit_to_monitor(size: [f32; 2], monitor: [f32; 2]) -> Option<([f32; 2], [f32; 2])> {
    if monitor[0] < 1.0 || monitor[1] < 1.0 {
        return None;
    }
    let cap = [monitor[0] * SHARE, monitor[1] * SHARE];
    if size[0] <= cap[0] && size[1] <= cap[1] {
        return None;
    }
    let fit = [size[0].min(cap[0]), size[1].min(cap[1])];
    let at = [(monitor[0] - fit[0]) / 2.0, (monitor[1] - fit[1]) / 2.0];
    Some((fit, at))
}

/// Run on every frame until the monitor is known: shrink and centre the window once if it is
/// bigger than the monitor allows. Returns true when it has looked (so the caller stops).
pub fn clamp_once(ctx: &egui::Context) -> bool {
    let (monitor, inner) = ctx.input(|i| {
        let v = i.viewport();
        (v.monitor_size, v.inner_rect.map(|r| r.size()))
    });
    let (Some(monitor), Some(inner)) = (monitor, inner) else {
        return false;
    };
    if let Some((size, at)) = fit_to_monitor([inner.x, inner.y], [monitor.x, monitor.y]) {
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

    #[test]
    fn a_window_that_fits_is_left_alone() {
        assert_eq!(fit_to_monitor([1100.0, 720.0], [1920.0, 1080.0]), None);
        assert_eq!(fit_to_monitor([1152.0, 720.0], [1280.0, 800.0]), None);
    }

    #[test]
    fn a_window_bigger_than_the_screen_shrinks_to_90_percent_and_centres() {
        let (size, at) = fit_to_monitor([1920.0, 1080.0], [1280.0, 800.0]).unwrap();
        assert_eq!(size, [1152.0, 720.0]);
        assert_eq!(at, [64.0, 40.0]);
        // Only the side that is too big shrinks.
        let (size, _) = fit_to_monitor([1000.0, 900.0], [1280.0, 800.0]).unwrap();
        assert_eq!(size, [1000.0, 720.0]);
    }

    #[test]
    fn an_unknown_monitor_changes_nothing() {
        assert_eq!(fit_to_monitor([1920.0, 1080.0], [0.0, 0.0]), None);
    }
}
