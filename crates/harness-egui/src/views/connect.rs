//! "Connect to a computer…": open a workspace that lives on another machine. The dialog asks for
//! the host and the folder, offers the ones opened before, asks the host (`hello`) and says in
//! plain words what is wrong, with what can be done about it.

use crate::app::{App, Msg};
use crate::theme;
use crate::widgets::*;
use egui::{RichText, Ui};
use harness_core::remote::{self, Diagnosis, Fix, RemoteWorkspace};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct ConnectState {
    pub host: String,
    pub path: String,
    /// Places opened before: (host, folder).
    pub recent: Vec<(String, String)>,
    pub busy: bool,
    pub problem: Option<Diagnosis>,
    /// Hosts `hello` has recorded, for the host box.
    pub hosts: Vec<String>,
}

impl App {
    pub(crate) fn open_connect_dialog(&mut self) {
        let recent: Vec<(String, String)> = self
            .cfg
            .registry
            .list()
            .into_iter()
            .filter_map(|e| e.host.clone().map(|h| (h, e.path.clone())))
            .take(5)
            .collect();
        let hosts = harness_core::client::hosts::known();
        self.connect = Some(ConnectState {
            recent,
            hosts,
            ..ConnectState::default()
        });
    }

    /// Connect with what the dialog holds (a dashboard card was clicked).
    pub(crate) fn connect_now(&mut self) {
        self.start_connect(false);
    }

    /// Check the host, then open the workspace. `anyway`: open although the check found claude
    /// missing or signed out there (only chat needs it).
    fn start_connect(&mut self, anyway: bool) {
        let Some(c) = &mut self.connect else { return };
        let Some((host, path)) = address(&c.host, &c.path) else {
            return;
        };
        c.busy = true;
        c.problem = None;
        let (bus, remote) = (self.bus.clone(), self.cfg.remote.clone());
        self.log(format!(
            "connecting to {}",
            harness_core::registry::spec(&host, &path)
        ));
        std::thread::spawn(move || {
            if !anyway {
                let checked = remote.check(&host, &path);
                if let Some(d) = remote::diagnose(&host, &checked) {
                    return bus.send(Msg::ConnectProblem(d));
                }
            }
            match remote.open(&host, &path) {
                Ok(ws) => bus.send(Msg::Connected(Ok(ws))),
                Err(e) => {
                    let d = remote::diagnose(&host, &Err(e)).expect("an open error is a problem");
                    bus.send(Msg::ConnectProblem(d))
                }
            }
        });
    }

    pub(crate) fn on_connected(&mut self, r: Result<Arc<RemoteWorkspace>, Diagnosis>) {
        match r {
            Ok(ws) => {
                self.connect = None;
                self.open_remote_workspace(ws);
            }
            Err(d) => self.on_connect_problem(d),
        }
    }

    pub(crate) fn on_connect_problem(&mut self, d: Diagnosis) {
        self.log(format!("could not open the remote workspace: {}", d.text));
        if let Some(c) = &mut self.connect {
            c.busy = false;
            c.problem = Some(d);
        }
    }

    pub(crate) fn connect_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut c) = self.connect.take() else {
            return;
        };
        let t = *theme::current(ctx);
        #[derive(PartialEq)]
        enum Do {
            Connect,
            Anyway,
            Copy(String),
            Cancel,
            Pick(usize),
        }
        let mut act: Option<Do> = None;
        let out = dialog_with(
            ctx,
            "connect_dialog",
            460.0,
            "Connect to a computer",
            |ui, part| {
                if part == Part::Body {
                    help(
                    ui,
                    "Open a project that lives on another computer. It works here like any other project: chat, runs and context.",
                );
                    ui.add_space(8.0);
                    let r = field(
                        ui,
                        "Computer",
                        &mut c.host,
                        "devai, me@devai, or tls://host:port",
                    );
                    if r.changed() {
                        c.problem = None;
                    }
                    ui.add_space(6.0);
                    let r = field(ui, "Folder on that computer", &mut c.path, "~/app");
                    if r.changed() {
                        c.problem = None;
                    }
                    if c.host.is_empty() && !c.hosts.is_empty() {
                        ui.add_space(4.0);
                        help(ui, &format!("Known computers: {}", c.hosts.join(", ")));
                    }
                    if !c.recent.is_empty() && c.problem.is_none() {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("Opened before")
                                .size(12.0)
                                .color(t.text_secondary),
                        );
                        for (i, (h, p)) in c.recent.iter().enumerate() {
                            if link_row(ui, &format!("{h} · {p}")).clicked() {
                                act = Some(Do::Pick(i));
                            }
                        }
                    }
                    if c.busy {
                        ui.add_space(8.0);
                        help(ui, "Connecting…");
                    }
                    if let Some(p) = &c.problem {
                        ui.add_space(8.0);
                        ui.label(RichText::new(&p.text).color(t.error.fg));
                        if !p.details.is_empty() {
                            egui::CollapsingHeader::new("Details")
                                .id_salt("connect_details")
                                .default_open(false)
                                .show(ui, |ui| {
                                    ui.label(RichText::new(&p.details).monospace().size(12.0));
                                });
                        }
                        if let Fix::Install { command } | Fix::Pair { command } = &p.fix {
                            ui.add_space(4.0);
                            help(ui, "Run this in a terminal on this computer:");
                            ui.label(RichText::new(command).monospace().size(12.0));
                        }
                    }
                } else {
                    // Buttons, right to left: the main one first.
                    let ready = !c.busy && address(&c.host, &c.path).is_some();
                    let label = if c.problem.is_some() {
                        "Try again"
                    } else {
                        "Connect"
                    };
                    if primary_button_enabled(ui, label, ready).clicked() {
                        act = Some(Do::Connect);
                    }
                    if button(ui, "Cancel").clicked() {
                        act = Some(Do::Cancel);
                    }
                    if let Some(p) = &c.problem {
                        if p.can_open && button(ui, "Open anyway").clicked() {
                            act = Some(Do::Anyway);
                        }
                        if let Fix::Install { command } | Fix::Pair { command } = &p.fix {
                            if button(ui, "Copy the command").clicked() {
                                act = Some(Do::Copy(command.clone()));
                            }
                        }
                    }
                }
            },
        );
        if out.closed {
            act = Some(Do::Cancel);
        }
        match act {
            Some(Do::Cancel) => {}
            Some(Do::Pick(i)) => {
                if let Some((h, p)) = c.recent.get(i).cloned() {
                    c.host = h;
                    c.path = p;
                }
                self.connect = Some(c);
            }
            Some(Do::Copy(cmd)) => {
                ctx.copy_text(cmd);
                self.connect = Some(c);
                self.toast("Copied");
            }
            Some(Do::Connect) | Some(Do::Anyway) => {
                let anyway = act == Some(Do::Anyway);
                self.connect = Some(c);
                self.start_connect(anyway);
            }
            None => self.connect = Some(c),
        }
    }
}

/// A line that acts as a link.
fn link_row(ui: &mut Ui, text: &str) -> egui::Response {
    let t = *theme::current(ui.ctx());
    ui.add(
        egui::Label::new(RichText::new(text).size(13.0).color(t.accent_fg))
            .sense(egui::Sense::click()),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The host and folder the dialog holds. A whole `tls://host:port/folder` pasted into the computer
/// box is split; otherwise both boxes must be filled.
fn address(host: &str, path: &str) -> Option<(String, String)> {
    let (host, path) = (host.trim(), path.trim());
    if path.is_empty() && host.starts_with(harness_core::registry::TLS_SCHEME) {
        return harness_core::registry::parse_tls_url(host);
    }
    (!host.is_empty() && !path.is_empty()).then(|| (host.to_string(), path.to_string()))
}
