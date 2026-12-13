//! The first-run screens, inside the frame: "this folder is not set up yet" is an empty state;
//! sign-in is a dialog over the shell. (Welcome is the Dashboard's empty state.)

use crate::app::{App, SignIn};
use crate::auth::{self, Status};
use crate::icons::Icon;
use crate::theme;
use crate::widgets::*;
use egui::{RichText, Ui};
use prism_core::checkup::{Download, INSTALL_GUIDE, INSTALL_URL};

/// The first-run step "Fallback order": the harnesses found on this computer and the order the
/// person builds from them (empty: no fallback, the default). Saved in the user's settings.
pub(crate) struct FallbackStep {
    pub harnesses: Vec<prism_core::fallback::Harness>,
    pub order: Vec<String>,
    pub error: Option<String>,
}

fn fallback_name(h: &prism_core::fallback::Harness) -> &str {
    if matches!(h.key.as_str(), "claude" | "agy") {
        &h.harness
    } else {
        &h.key
    }
}

impl App {
    pub(crate) fn has_harness(&self, key: &str) -> bool {
        self.setup
            .data
            .as_ref()
            .is_some_and(|s| s.harnesses.iter().any(|h| h == key))
    }

    pub(crate) fn no_harness(&self) -> bool {
        self.setup
            .data
            .as_ref()
            .is_some_and(|s| s.harnesses.is_empty())
    }

    fn install_link(&self, ui: &mut Ui, label: &str, url: &str) {
        let link = egui::Link::new(RichText::new(label).text_style(theme::dense()));
        if ui.add(link).on_hover_text(url).clicked() {
            (self.cfg.open_url)(url);
        }
    }

    fn check_setup_button(&mut self, ui: &mut Ui) {
        if button_compact(ui, &INSTALL_GUIDE.check, true).clicked() {
            self.run_cmd(crate::commands::Cmd::Go(super::setup::Section::Checkup));
        }
    }

    /// A rejected send replaces the first-run heading in the same quiet card.
    pub(crate) fn harness_card(&mut self, ui: &mut Ui) {
        let guide = &*INSTALL_GUIDE;
        let missing = guide
            .tools
            .iter()
            .find(|d| Some(d.tool.key) == self.chat.missing);
        let all = missing.is_none()
            || self.setup.data.as_ref().is_none_or(|s| {
                s.harnesses
                    .iter()
                    .all(|key| Some(key.as_str()) == self.chat.missing)
            });
        let title = match missing {
            Some(d) if self.has_harness(d.tool.key) => &d.unavailable,
            Some(d) => &d.missing,
            None => &guide.start,
        };
        section(ui, title, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            help(ui, if all { &guide.choose } else { &guide.other });
            ui.horizontal_wrapped(|ui| {
                // Wrap between links, keeping each whole link clickable.
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                ui.spacing_mut().item_spacing.x = 12.0;
                for d in &guide.tools {
                    if all || Some(d.tool.key) == self.chat.missing {
                        self.install_link(ui, &d.get, d.tool.url);
                    }
                }
                if ui.available_size_before_wrap().x < 112.0 {
                    ui.end_row();
                }
                self.check_setup_button(ui);
            });
        });
    }

    pub(crate) fn harness_choices(&mut self, ui: &mut Ui) {
        label_text(ui, &INSTALL_GUIDE.start);
        for Download {
            tool, get, about, ..
        } in &INSTALL_GUIDE.tools
        {
            card_frame(ui).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    self.install_link(ui, get, tool.url);
                    help(ui, about);
                });
            });
        }
        self.check_setup_button(ui);
    }

    /// After a folder is set up: offer the fallback step, unless the person already has a list.
    pub(crate) fn offer_fallback_step(&mut self, root: &std::path::Path) {
        let ws = prism_core::workspace::Workspace::at(root);
        let Ok(config) = prism_core::config::Config::load(&ws) else {
            return;
        };
        if !config.fallback.order.is_empty() {
            return;
        }
        let setup = prism_core::setup::Setup::from_config(config);
        let harnesses = prism_core::fallback::harnesses(&setup);
        if !harnesses.iter().any(|h| h.installed) {
            return;
        }
        self.fallback_step = Some(FallbackStep {
            harnesses,
            order: Vec::new(),
            error: None,
        });
    }

    /// The fallback step's dialog: add harnesses in order, remove one, save or skip.
    pub(crate) fn fallback_dialog(&mut self, ctx: &egui::Context) {
        let Some(step) = self.fallback_step.as_mut() else {
            return;
        };
        let (mut save, mut skip) = (false, false);
        let has_order = !step.order.is_empty();
        let out = dialog(
            ctx,
            "fallback_dialog",
            560.0,
            "Fallback order",
            |ui| {
                help(
                    ui,
                    "When a harness is out of tokens or can't be reached, Prism can move to the next one on your list. A chat asks you first; a run follows the list and logs it. You can skip this and set it later in Settings.",
                );
                ui.add_space(6.0);
                if step.order.is_empty() {
                    help(
                        ui,
                        "No fallback list yet: add harnesses in the order to try them.",
                    );
                }
                let mut remove = None;
                for (i, key) in step.order.iter().enumerate() {
                    let words = step
                        .harnesses
                        .iter()
                        .find(|h| &h.key == key)
                        .map(fallback_name)
                        .unwrap_or_default();
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{}. {words}", i + 1)).text_style(theme::dense()),
                        );
                        if button_compact(ui, &format!("Remove {words}"), true).clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    step.order.remove(i);
                }
                ui.add_space(6.0);
                let mut add = None;
                for h in step
                    .harnesses
                    .iter()
                    .filter(|h| !step.order.contains(&h.key))
                {
                    ui.horizontal(|ui| {
                        if button_compact(ui, &format!("Add {}", fallback_name(h)), true).clicked()
                        {
                            add = Some(h.key.clone());
                        }
                        ui.label(
                            RichText::new(format!(
                                "{}{}",
                                if fallback_name(h) == h.harness {
                                    ""
                                } else {
                                    &h.harness
                                },
                                if h.installed { "" } else { " (not installed)" }
                            ))
                            .text_style(theme::dense()),
                        );
                    });
                }
                if let Some(k) = add {
                    step.order.push(k);
                }
                if let Some(e) = &step.error {
                    error_text(ui, e);
                }
            },
            |ui| {
                if primary_button_enabled(ui, "Save the order", has_order).clicked() {
                    save = true;
                }
                if quiet_button(ui, "Skip").clicked() {
                    skip = true;
                }
            },
        );
        if out.closed {
            skip = true;
        }
        if save {
            let order = step.order.clone();
            match prism_core::fallback::set_order(&order) {
                Ok(()) => {
                    self.log(format!("fallback order saved: {}", order.join(" -> ")));
                    self.toast("Fallback order saved");
                    self.fallback_step = None;
                }
                Err(e) => {
                    if let Some(s) = self.fallback_step.as_mut() {
                        s.error = Some(format!("The fallback order couldn't be saved: {e:#}"));
                    }
                }
            }
        } else if skip {
            self.log("skipped the fallback order");
            self.fallback_step = None;
        }
    }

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
                &format!("Prism will keep its notes and settings in a hidden folder called .prism inside \"{name}\". Nothing else in the folder is changed."),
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
                    label_text(ui, &INSTALL_GUIDE.tools[0].missing);
                    help(
                        ui,
                        &prism_core::templates::message(None, "harness_sign_in", &[]),
                    );
                    self.install_link(ui, INSTALL_URL.trim_start_matches("https://"), INSTALL_URL);
                    if self.setup.rechecked && !self.auth_inflight {
                        help(ui, &INSTALL_GUIDE.restart);
                    }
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
                            RichText::new("Prism uses your Claude account. A page will open in your browser where you approve it.")
                                .text_style(theme::dense()),
                        )
                        .wrap(),
                    );
                }
            },
            |ui| {
                if not_installed && idle {
                    if primary_button_enabled(ui, &INSTALL_GUIDE.again, !self.auth_inflight)
                        .clicked()
                    {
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
            self.recheck_install();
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
