//! `prism-gui`: the desktop app.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn desktop(
    ctx: &egui::Context,
    config: prism_egui::AppConfig,
    renderer: eframe::Renderer,
) -> prism_egui::App {
    let mut app = prism_egui::App::new(ctx, config);
    if renderer == eframe::Renderer::Wgpu {
        app.log(prism_core::templates::message(
            None,
            "renderer_fallback",
            &[],
        ));
    }
    app
}

fn options(renderer: eframe::Renderer) -> eframe::NativeOptions {
    let icon =
        eframe::icon_data::from_png_bytes(include_bytes!("../../prism/src/web/icon-180.png"))
            .expect("Prism icon");
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Prism")
            .with_icon(icon)
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([360.0, 520.0]),
        renderer,
        ..Default::default()
    }
}

fn run(renderer: eframe::Renderer) -> eframe::Result {
    eframe::run_native(
        "Prism",
        options(renderer),
        Box::new(move |cc| {
            Ok(Box::new(prism_egui::window::Fitted::new(desktop(
                &cc.egui_ctx,
                prism_egui::AppConfig::production(),
                renderer,
            ))))
        }),
    )
}

fn main() -> eframe::Result {
    // `__sandbox-run`: this process is the Windows sandbox launcher; it exits here.
    prism_core::sandbox::launch::run_if_asked();
    prism_core::pi::search::run_if_asked();
    prism_core::compat::adopt_legacy_env();
    prism_core::attachments::library::init_ocr();
    // Both renderers are built in and eframe's own default would pick wgpu: name glow first.
    let first = run(eframe::Renderer::Glow);
    // No OpenGL 2 (a VM, a remote desktop): try the other renderer.
    if first.is_err() {
        return run(eframe::Renderer::Wgpu);
    }
    first
}

#[test]
fn the_renderer_fallback_appears_in_the_apps_log() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = prism_egui::AppConfig::production();
    config.host_remote = false;
    config.config_dir = dir.path().to_path_buf();
    config.registry = prism_core::registry::Registry::at(dir.path());
    for renderer in [eframe::Renderer::Glow, eframe::Renderer::Wgpu] {
        let h =
            egui_kittest::Harness::new_eframe(|cc| desktop(&cc.egui_ctx, config.clone(), renderer));
        assert_eq!(
            h.state()
                .log_lines()
                .iter()
                .any(|line| line.contains("OpenGL did not start")),
            renderer == eframe::Renderer::Wgpu
        );
    }
}

#[test]
fn both_renderers_set_the_prism_window_icon() {
    let mark =
        eframe::icon_data::from_png_bytes(include_bytes!("../../prism/src/web/icon-180.png"))
            .unwrap();
    for renderer in [eframe::Renderer::Glow, eframe::Renderer::Wgpu] {
        assert_eq!(options(renderer).viewport.icon.as_deref(), Some(&mark));
    }
}
