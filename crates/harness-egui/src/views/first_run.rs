//! The first-run screens: welcome (open a folder), sign in, set up the folder.

use crate::app::{App, SignIn};
use crate::auth::{self, Status};
use crate::theme;
use crate::widgets::*;
use egui::{RichText, Ui};

fn column(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.vertical_centered(|ui| {
        ui.add_space(theme::S8);
        ui.allocate_ui(
            egui::vec2(ui.available_width().min(520.0), ui.available_height()),
            |ui| {
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), add);
            },
        );
    });
}

impl App {
    pub(crate) fn welcome(&mut self, ui: &mut Ui) {
        column(ui, |ui| {
            heading(ui, "Welcome to Harness");
            help(ui, "Pick the folder your project lives in. Harness helps you work on it with Claude, and keeps its notes in that folder.");
            ui.add_space(theme::S4);
            self.banner_ui(ui);
            if primary_button(ui, "Open folder").clicked() {
                self.pick_folder();
            }
            let recent = self.settings.recent.clone();
            if !recent.is_empty() {
                ui.add_space(theme::S6);
                subheading(ui, "Recent folders");
                for p in recent.into_iter().filter(|p| p.is_dir()) {
                    let name = crate::fmt::folder_name(&p);
                    let r = ui.add(
                        egui::Button::new(format!("{name}   {}", p.display()))
                            .min_size(egui::vec2(ui.available_width(), 36.0)),
                    );
                    if named(r, &format!("Open recent folder {name}")).clicked() {
                        self.open_workspace(&p);
                    }
                }
            }
        });
    }

    pub(crate) fn checking(&mut self, ui: &mut Ui) {
        column(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Checking that you're signed in…");
            });
        });
    }

    pub(crate) fn set_up_screen(&mut self, ui: &mut Ui) {
        let name = self
            .ws()
            .map(|w| crate::fmt::folder_name(&w.root))
            .unwrap_or_default();
        column(ui, |ui| {
            heading(ui, "This folder isn't set up yet");
            help(ui, &format!("Harness will keep its notes and settings in a hidden folder called .harness inside \"{name}\". Nothing else in the folder is changed."));
            ui.add_space(theme::S4);
            self.banner_ui(ui);
            ui.horizontal(|ui| {
                if primary_button(ui, "Set up this folder").clicked() {
                    self.set_up_folder();
                }
                if ui.button("Choose a different folder").clicked() {
                    self.ws = None;
                }
            });
        });
    }

    pub(crate) fn sign_in_screen(&mut self, ui: &mut Ui) {
        let t = theme::current(ui.ctx());
        let not_installed = matches!(self.auth_status(), Some(Status::NotInstalled));
        column(ui, |ui| {
            heading(ui, "Sign in");
            ui.add_space(theme::S3);
            if not_installed && matches!(self.sign_in, SignIn::Idle) {
                error_text(ui, "Claude Code isn't installed on this computer yet.");
                help(
                    ui,
                    "Install it from claude.com/claude-code, then come back and check again.",
                );
                ui.horizontal(|ui| {
                    if primary_button(ui, "Check again").clicked() {
                        self.check_auth();
                    }
                    if ui.button("Not now").clicked() {
                        self.skip_sign_in();
                    }
                });
                return;
            }
            match &self.sign_in {
                SignIn::Idle => {
                    help(ui, "Harness uses your Claude account. A page will open in your browser where you approve it.");
                    ui.add_space(theme::S3);
                    ui.horizontal(|ui| {
                        if primary_button(ui, "Sign in with your Claude account").clicked() {
                            self.start_sign_in();
                        }
                        if ui.button("Not now").clicked() {
                            self.skip_sign_in();
                        }
                    });
                }
                SignIn::Done => {
                    ui.label(
                        RichText::new("You're signed in")
                            .text_style(theme::h3())
                            .color(t.ok.fg),
                    );
                    ui.add_space(theme::S3);
                    if primary_button(ui, "Continue").clicked() {
                        self.sign_in = SignIn::Idle;
                    }
                }
                SignIn::Waiting(_) => self.waiting_ui(ui),
            }
        });
    }

    fn waiting_ui(&mut self, ui: &mut Ui) {
        let url_wait = self.cfg.url_wait;
        let mut open_page = false;
        let mut send_code = false;
        let mut terminal = false;
        let mut cancel = false;
        let mut again = false;
        {
            let SignIn::Waiting(w) = &mut self.sign_in else {
                return;
            };
            let has_url = w.login.as_ref().is_some_and(auth::Login::has_url);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(if w.terminal {
                    "Finish signing in in the terminal window, then come back here."
                } else {
                    "Finish signing in in your browser, then come back here."
                });
            });
            ui.add_space(theme::S3);
            if !w.terminal {
                if ui
                    .add_enabled(has_url, egui::Button::new("Open sign-in page"))
                    .clicked()
                {
                    open_page = true;
                }
                ui.add_space(theme::S4);
                ui.label(RichText::new("Paste the code").text_style(theme::label()));
                help(
                    ui,
                    "Only needed if the browser shows you a code to copy back.",
                );
                let r = field(ui, "Sign-in code", &mut w.code, "");
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui
                    .add_enabled(!w.code.trim().is_empty(), egui::Button::new("Send code"))
                    .clicked()
                    || enter)
                    && !w.code.trim().is_empty()
                {
                    send_code = true;
                }
                // No URL in time: offer the terminal instead.
                if !has_url && w.started.elapsed() >= url_wait {
                    ui.add_space(theme::S3);
                    help(ui, "The sign-in page didn't appear. You can sign in using a terminal window instead.");
                    if ui.button("Sign in using the terminal").clicked() {
                        terminal = true;
                    }
                } else if !has_url {
                    ui.ctx()
                        .request_repaint_after(url_wait.saturating_sub(w.started.elapsed()));
                }
            }
            if let Some(n) = &w.notice {
                ui.add_space(theme::S3);
                error_text(ui, n);
                if ui.button("Try again").clicked() {
                    again = true;
                }
            }
            ui.add_space(theme::S4);
            if ui.button("Cancel").clicked() {
                cancel = true;
            }
        }
        if open_page {
            // The URL stays in memory and goes straight to the browser; it is never logged.
            if let SignIn::Waiting(w) = &self.sign_in {
                if let Some(url) = w.login.as_ref().and_then(auth::Login::url) {
                    (self.cfg.open_url)(&url);
                    self.log("opened the sign-in page in the browser");
                }
            }
        }
        if send_code {
            let mut failed = false;
            if let SignIn::Waiting(w) = &mut self.sign_in {
                let code = std::mem::take(&mut w.code);
                match w.login.as_mut().map(|l| l.send_code(&code)) {
                    Some(Ok(())) => {}
                    _ => failed = true,
                }
            }
            if failed {
                self.log("could not send the code to the sign-in program");
                if let SignIn::Waiting(w) = &mut self.sign_in {
                    w.notice = Some("The code could not be sent. Try signing in again.".into());
                }
            } else {
                self.log("sent the pasted code to the sign-in program (not logged)");
            }
        }
        if terminal {
            self.sign_in_in_terminal();
        }
        if cancel {
            self.sign_in = SignIn::Idle;
        }
        if again {
            self.sign_in = SignIn::Idle;
            self.start_sign_in();
        }
    }

    fn skip_sign_in(&mut self) {
        self.log("skipped signing in for now");
        self.skip_sign_in_flag();
    }
}
