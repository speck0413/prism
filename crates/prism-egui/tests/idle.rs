//! Idle windows should let the renderer sleep, including with normal animations enabled.
#![cfg(unix)]

mod common;
use common::*;
use egui_kittest::Harness;
use prism_egui::App;
use std::time::Duration;

fn idle_frames(h: &mut Harness<'static, App>) -> usize {
    // Let transitions settle, then follow egui's actual repaint deadlines for ten
    // simulated seconds. Even an immediate repaint waits until the next 60 Hz frame.
    h.run_steps(45);
    let mut elapsed = Duration::ZERO;
    let mut frames = 0;
    loop {
        let delay = h.output().viewport_output[&egui::ViewportId::ROOT]
            .repaint_delay
            .max(Duration::from_secs_f64(1. / 60.));
        elapsed = elapsed.saturating_add(delay);
        if elapsed >= Duration::from_secs(10) {
            return frames;
        }
        h.input_mut().time = Some(h.ctx.input(|i| i.time) + delay.as_secs_f64());
        h.step();
        frames += 1;
    }
}

#[test]
fn an_idle_dashboard_lets_the_renderer_sleep() {
    let env = Env::new();
    std::fs::remove_file(env.path("config/settings.json")).unwrap();
    env.init_workspace();
    let cfg = env.config(false);
    let mut h = Harness::builder()
        .with_size(egui::vec2(1100., 720.))
        .with_step_dt(1. / 60.)
        .build_eframe(move |cc| App::new(&cc.egui_ctx, cfg));
    wait_until(&mut h, "welcome", |h| has(h, "Open a project"));
    let welcome = idle_frames(&mut h);
    *env.pick.lock().unwrap() = Some(env.ws_root());
    click(&mut h, "Open project…");
    wait_until(&mut h, "sign in", |h| has(h, "Not now"));
    click(&mut h, "Not now");
    wait_until(&mut h, "chat", |h| has(h, "Message"));
    h.key_press(egui::Key::F1);
    wait_until(&mut h, "dashboard", |h| {
        h.state().dashboard_cards().len() == 1
    });
    assert_eq!(h.state().dashboard_cards()[0].1, "Needs you");
    let dashboard = idle_frames(&mut h);
    // Only the populated dashboard has a clock (last activity) and live progress.
    assert!(
        welcome == 0 && dashboard <= 3,
        "idle frames: welcome {welcome}, dashboard {dashboard}, {:?}",
        h.ctx.repaint_causes()
    );
    // Input must still wake the window.
    h.key_press(egui::Key::F2);
    h.run_ok();
    assert!(has(&h, "Message"));
}
