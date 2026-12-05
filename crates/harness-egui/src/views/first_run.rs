//! The first-run screens, inside the frame: "this folder is not set up yet" is an empty state;
//! sign-in is a dialog over the shell. (Welcome is the Dashboard's empty state.)

use crate::app::{App, SignIn};
use crate::auth::{self, Status};
use crate::icons::Icon;
use crate::theme;
use crate::widgets::*;
use egui::{RichText, Ui};

impl App {
    pub(crate) fn not_set_up(&mut self, ui: &mut Ui) {
        let name = self
            .ws()
            .map(|w| crate::fmt::folder_name(&w.root))
            .unwrap_or_default();
        ui.add_space(ui.available_height() * 0.25);
        ui.vertical_centered(|ui| {
            ui.set_max_width(460.0);
            self.banner_ui(ui);
            if empty_state(
                ui,
                Icon::NewFolder,
                "This folder isn't set up yet",
                &format!("Harness will keep its notes and settings in a hidden folder called .harness inside \"{name}\". Nothing else in the folder is changed."),
                Some("Set up this folder"),
            ) {
                self.set_up_folder();
            }
            ui.add_space(4.0);
            if button(ui, "Choose another folder…").clicked() {
                self.ws = None;
            }
        });
    }

    /// The sign-in dialog (560 wide): one primary, quiet "Not now", a waiting state.
    pub(crate) fn sign_in_dialog(&mut self, ctx: &egui::Context) {
        let t = *theme::current(ctx);
        let not_installed = matches!(self.auth_status(), Some(Status::NotInstalled));
        let mut start = false;
        let mut not_now = false;
        let mut check_again = false;
        let mut cont = false;
        let mut open_page = false;
        let mut send_code = false;
        let mut copy_link = false;
        let mut cancel = false;
        let mut again = false;
        let url_wait = self.cfg.url_wait;
        let idle = matches!(self.sign_in, SignIn::Idle);
        let done = matches!(self.sign_in, SignIn::Done);
        let mut code = String::new();
        let mut waiting: Option<(bool, Option<String>, std::time::Duration)> = None;
        if let SignIn::Waiting(w) = &mut self.sign_in {
            code = std::mem::take(&mut w.code);
            let has_url = w.login.as_ref().is_some_and(auth::Login::has_url);
            waiting = Some((has_url, w.notice.clone(), w.started.elapsed()));
        }
        let out = dialog(
            ctx,
            "sign_in_dialog",
            560.0,
            "Sign in to Claude",
            |ui| {
                if not_installed && idle {
                    error_text(ui, "Claude Code isn't installed on this computer yet.");
                    help(
                        ui,
                        "Install it from claude.com/claude-code, then come back and check again.",
                    );
                } else if done {
                    ui.horizontal(|ui| {
                        crate::icons::icon_colored(
                            ui,
                            crate::icons::Icon::CheckCircle,
                            22.0,
                            t.ok.fg,
                        );
                        ui.label(
                            RichText::new("You're signed in")
                                .text_style(theme::h3())
                                .color(t.ok.fg),
                        );
                    });
                } else if let Some((has_url, notice, elapsed)) = &waiting {
                    // The page never came, or the sign-in failed: nothing is still working.
                    let failed = (!*has_url && *elapsed >= url_wait) || notice.is_some();
                    ui.horizontal(|ui| {
                        if !failed {
                            ui.spinner();
                        }
                        ui.label(
                            RichText::new(
                                "Finish signing in in your browser, then come back here.",
                            )
                            .text_style(theme::dense()),
                        );
                    });
                    {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if button_enabled(ui, "Open the sign-in page again", *has_url).clicked()
                            {
                                open_page = true;
                            }
                            if button_enabled(ui, "Copy the sign-in link", *has_url).clicked() {
                                copy_link = true;
                            }
                        });
                        if !*has_url && !failed {
                            help(ui, "The sign-in page isn't ready yet.");
                        }
                        ui.add_space(4.0);
                        egui::CollapsingHeader::new(
                            RichText::new("Paste a code instead").text_style(theme::label()),
                        )
                        .default_open(false)
                        .show(ui, |ui| {
                            help(
                                ui,
                                "Only needed if the browser shows you a code to copy back.",
                            );
                            // The code is a secret: masked, with a show toggle.
                            let show_id = ui.id().with("show_code");
                            let mut show =
                                ui.data(|d| d.get_temp::<bool>(show_id)).unwrap_or(false);
                            let l = label_text(ui, "Sign-in code");
                            let r = ui
                                .horizontal(|ui| {
                                    let r = ui.add(
                                        egui::TextEdit::singleline(&mut code)
                                            .password(!show)
                                            .font(theme::input())
                                            .margin(egui::Margin::symmetric(8, 6)),
                                    );
                                    ui.checkbox(&mut show, "Show");
                                    r
                                })
                                .inner
                                .labelled_by(l.id);
                            ui.data_mut(|d| d.insert_temp(show_id, show));
                            let enter =
                                r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if (button_compact(ui, "Send code", !code.trim().is_empty()).clicked()
                                || enter)
                                && !code.trim().is_empty()
                            {
                                send_code = true;
                            }
                        });
                        if !*has_url && *elapsed >= url_wait {
                            ui.add_space(6.0);
                            help(ui, "The sign-in page didn't appear. Try again in a moment.");
                            if button(ui, "Try again").clicked() {
                                again = true;
                            }
                        } else if !*has_url {
                            ui.ctx()
                                .request_repaint_after(url_wait.saturating_sub(*elapsed));
                        }
                    }
                    if let Some(n) = notice {
                        ui.add_space(6.0);
                        error_text(ui, n);
                        if button(ui, "Try again").clicked() {
                            again = true;
                        }
                    }
                } else {
                    ui.add(
                        egui::Label::new(
                            RichText::new("Harness uses your Claude account. A page will open in your browser where you approve it.")
                                .text_style(theme::dense()),
                        )
                        .wrap(),
                    );
                }
            },
            |ui| {
                if not_installed && idle {
                    if primary_button(ui, "Check again").clicked() {
                        check_again = true;
                    }
                    if quiet_button(ui, "Not now").clicked() {
                        not_now = true;
                    }
                } else if done {
                    if primary_button(ui, "Continue").clicked() {
                        cont = true;
                    }
                } else if waiting.is_some() {
                    if quiet_button(ui, "Cancel").clicked() {
                        cancel = true;
                    }
                } else {
                    if primary_button(ui, "Sign in with your Claude account").clicked() {
                        start = true;
                    }
                    if quiet_button(ui, "Not now").clicked() {
                        not_now = true;
                    }
                }
            },
        );
        if let SignIn::Waiting(w) = &mut self.sign_in {
            w.code = code;
        }
        if out.closed && !done && waiting.is_none() {
            not_now = true;
        }
        if start {
            self.start_sign_in();
        }
        if check_again {
            self.check_auth();
        }
        if not_now {
            self.log("skipped signing in for now");
            self.skip_sign_in_flag();
            self.sign_in_open = false;
        }
        if cont {
            self.sign_in = SignIn::Idle;
            self.sign_in_open = false;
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
        if copy_link {
            // The link goes to the clipboard only; it is never logged.
            if let SignIn::Waiting(w) = &self.sign_in {
                if let Some(url) = w.login.as_ref().and_then(auth::Login::url) {
                    ctx.copy_text(url);
                    self.log("copied the sign-in link");
                }
            }
        }
        if cancel {
            self.sign_in = SignIn::Idle;
        }
        if again {
            self.sign_in = SignIn::Idle;
            self.start_sign_in();
        }
    }
}
