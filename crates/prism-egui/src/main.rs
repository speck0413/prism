//! `prism-gui`: the desktop app. No flags: it opens, asks for a folder and walks you through
//! signing in.

fn run(renderer: eframe::Renderer) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Prism")
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([360.0, 520.0]),
        renderer,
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

fn main() -> eframe::Result {
    // `__sandbox-run`: this process is the Windows sandbox launcher; it exits here.
    prism_core::sandbox::launch::run_if_asked();
    prism_core::compat::adopt_legacy_env();
    let first = run(eframe::Renderer::default());
    // No OpenGL 2 (a VM, a remote desktop): try the other renderer when this build has it.
    #[cfg(feature = "wgpu")]
    if first.is_err() {
        eprintln!("prism-gui: the default renderer did not start; trying wgpu");
        return run(eframe::Renderer::Wgpu);
    }
    first
}
