//! `prism-gui`: the desktop app. No flags: it opens, asks for a folder and walks you through
//! signing in.

fn main() -> eframe::Result {
    // `__sandbox-run`: this process is the Windows sandbox launcher; it exits here.
    prism_core::sandbox::launch::run_if_asked();
    prism_core::compat::adopt_legacy_env();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Prism")
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([360.0, 520.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Prism",
        options,
        Box::new(|cc| {
            Ok(Box::new(prism_egui::App::new(
                &cc.egui_ctx,
                prism_egui::AppConfig::production(),
            )))
        }),
    )
}
