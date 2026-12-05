//! `harness-gui`: the desktop app. No flags: it opens, asks for a folder and walks you through
//! signing in.

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Harness")
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([360.0, 520.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Harness",
        options,
        Box::new(|cc| {
            Ok(Box::new(harness_egui::App::new(
                &cc.egui_ctx,
                harness_egui::AppConfig::production(),
            )))
        }),
    )
}
