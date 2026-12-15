//! Settings > Remote access: this computer's own settings (never a project's). Whether it serves
//! the phone web app, how it is reached, Start / Stop / Restart, the commands a recipe needs (Copy,
//! Run through the OS's own password prompt), the pairing code and the paired browsers; and how to
//! control this computer from another one (ssh or Tailscale SSH, with the commands for both).
//!
//! The window hosts the web app through a helper process (`prism web start --owner`) it starts
//! and owns: the server code lives in the command line,
//! and a helper ends when the window does (its standard input closes). The decisions are the
//! shared ones in `prism_core::access::host`.

use crate::app::App;
use crate::theme::{self, StatusColors};
use crate::widgets::*;
use anyhow::{anyhow, bail, Result};
use egui::{RichText, Ui};
use prism_core::access::host::{Host, Place, Shared, Starter};
use prism_core::access::recipe::{Cmd, Ran};
use prism_core::access::{self, Overview, Recipe, RemoteSettings, Service, ServiceView, Status};
use prism_core::push;
use std::collections::HashMap;
use std::io::Read as _;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often the section reads the state again while it shows.
const REFRESH: Duration = Duration::from_secs(3);
/// How long a helper may take to take the lock.
const START_WAIT: Duration = Duration::from_secs(6);

struct Kid {
    child: Child,
    stdin: Option<ChildStdin>,
}

/// The window's starter: one helper process per service.
#[derive(Default)]
pub struct Helpers {
    kids: HashMap<Service, Kid>,
}

impl Starter for Helpers {
    fn start(&mut self, svc: Service, _s: &RemoteSettings) -> Result<()> {
        if self.hosting(svc) {
            return Ok(());
        }
        let exe = prism_core::setup::cli_exe()
            .ok_or_else(|| anyhow!("Prism's command line is not next to this window."))?;
        let sub = match svc {
            Service::Web => "web",
        };
        let mut child = prism_core::shell::background_command(exe)
            .args([sub, "start", "--owner"])
            .env("PRISM_HOST_OWNER", std::process::id().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| {
                anyhow!(
                    "Sharing couldn't start. Close Prism and open it again, then try once more."
                )
            })?;
        let stdin = child.stdin.take();
        // Keep the last thing it said, without ever letting its pipe fill up.
        let said = Arc::new(Mutex::new(String::new()));
        if let Some(mut err) = child.stderr.take() {
            let said = said.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n) = err.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                    if let Some(l) = text.lines().rev().find(|l| !l.trim().is_empty()) {
                        *said.lock().unwrap_or_else(|e| e.into_inner()) = l.to_string();
                    }
                }
            });
        }
        let pid = child.id();
        let place = Place::state();
        let until = Instant::now() + START_WAIT;
        loop {
            if place.holder(svc).is_some_and(|h| h.pid == pid) {
                self.kids.insert(svc, Kid { child, stdin });
                return Ok(());
            }
            if child.try_wait().ok().flatten().is_some() {
                std::thread::sleep(Duration::from_millis(50));
                let why = said.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let why = why.trim_start_matches("Error: ").trim().to_string();
                if why.is_empty() {
                    bail!("{} could not start here.", svc.title());
                }
                bail!("{why}");
            }
            if Instant::now() > until {
                let _ = child.kill();
                let _ = child.wait();
                bail!("{} did not start in time.", svc.title());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn stop(&mut self, svc: Service) -> bool {
        let Some(mut k) = self.kids.remove(&svc) else {
            return false;
        };
        let alive = k.child.try_wait().ok().flatten().is_none();
        // Closing its input is the helper's sign to stop (and take Tailscale serve off).
        drop(k.stdin.take());
        let until = Instant::now() + Duration::from_secs(4);
        while Instant::now() < until && k.child.try_wait().ok().flatten().is_none() {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = k.child.kill();
        let _ = k.child.wait();
        alive
    }

    fn hosting(&mut self, svc: Service) -> bool {
        let alive = self
            .kids
            .get_mut(&svc)
            .is_some_and(|k| k.child.try_wait().ok().flatten().is_none());
        if !alive {
            self.kids.remove(&svc);
        }
        alive
    }

    fn pids(&self) -> Vec<u32> {
        let mut v = vec![std::process::id()];
        v.extend(self.kids.values().map(|k| k.child.id()));
        v
    }
}

/// A fresh starter for a window.
pub fn starter() -> Shared {
    Arc::new(Mutex::new(Box::new(Helpers::default())))
}

/// What the section keeps between frames.
pub struct RemoteState {
    pub(crate) starter: Shared,
    overview: Arc<Mutex<Option<Overview>>>,
    loading: Arc<Mutex<bool>>,
    last: Option<Instant>,
    /// Messages from work done on threads, shown as toasts.
    said: Arc<Mutex<Vec<String>>>,
    busy: Arc<Mutex<Option<String>>>,
    web_port: String,
    /// The open project's folder, filled into the commands for the other computer.
    project: Option<String>,
    confirm_run: Option<Cmd>,
    confirm_remove: Option<(String, String)>,
    ran: Arc<Mutex<HashMap<String, Ran>>>,
    /// Settings > Notifications as last read: the switches and the browsers that turned them on.
    push: Arc<Mutex<Option<push::View>>>,
}

impl Default for RemoteState {
    fn default() -> Self {
        RemoteState {
            starter: starter(),
            overview: Default::default(),
            loading: Default::default(),
            last: None,
            said: Default::default(),
            busy: Default::default(),
            web_port: String::new(),
            project: None,
            confirm_run: None,
            confirm_remove: None,
            ran: Default::default(),
            push: Default::default(),
        }
    }
}

impl RemoteState {
    /// Read the state again on a thread (Tailscale is asked through a program).
    pub(crate) fn refresh(&mut self, ctx: &egui::Context) {
        {
            let mut l = self.loading.lock().unwrap_or_else(|e| e.into_inner());
            if *l {
                return;
            }
            *l = true;
        }
        self.last = Some(Instant::now());
        let pids = self
            .starter
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pids();
        let (out, loading, ctx) = (self.overview.clone(), self.loading.clone(), ctx.clone());
        let pushed = self.push.clone();
        let project = self.project.clone();
        std::thread::spawn(move || {
            let o = access::overview(&pids, project.as_deref());
            *pushed.lock().unwrap_or_else(|e| e.into_inner()) = Some(push::view());
            *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(o);
            *loading.lock().unwrap_or_else(|e| e.into_inner()) = false;
            ctx.request_repaint();
        });
    }

    /// The last overview read (for tests and the view).
    pub fn overview(&self) -> Option<Overview> {
        self.overview
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Do `f` with the starter on a thread; its sentence becomes a toast, then a refresh.
    fn act(
        &mut self,
        ctx: &egui::Context,
        what: &str,
        f: impl FnOnce(&mut Host) -> Result<String> + Send + 'static,
    ) {
        {
            let mut b = self.busy.lock().unwrap_or_else(|e| e.into_inner());
            if b.is_some() {
                return;
            }
            *b = Some(what.to_string());
        }
        let (starter, said, busy, ctx) = (
            self.starter.clone(),
            self.said.clone(),
            self.busy.clone(),
            ctx.clone(),
        );
        let last = &mut self.last;
        *last = None;
        std::thread::spawn(move || {
            let r = {
                let mut g = starter.lock().unwrap_or_else(|e| e.into_inner());
                let mut h = Host::new(g.as_mut());
                f(&mut h)
            };
            let text = match r {
                Ok(t) => t,
                Err(e) => e.to_string(),
            };
            said.lock().unwrap_or_else(|e| e.into_inner()).push(text);
            *busy.lock().unwrap_or_else(|e| e.into_inner()) = None;
            ctx.request_repaint();
        });
    }

    fn busy(&self) -> Option<String> {
        self.busy.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

fn colours(t: &theme::Tokens, s: &Status) -> (&'static str, StatusColors) {
    match s {
        Status::RunningHere | Status::RunningElsewhere { .. } => ("running", t.running),
        Status::PortBusy => ("error", t.error),
        _ => ("waiting", t.waiting),
    }
}

impl App {
    /// Start the hourly check (and the one at start) that hosts what is switched on.
    pub(crate) fn start_remote_ticker(&self) {
        prism_core::access::host::spawn_ticker(
            self.hosting.starter.clone(),
            prism_core::access::host::EVERY,
            |_, _| {},
        );
    }

    /// The whole Remote access page (it needs no project).
    pub(crate) fn remote_page(&mut self, ui: &mut Ui) {
        let t = *theme::current(ui.ctx());
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 8.0;
                        ui.add(
                            egui::Label::new(
                                RichText::new(super::setup::Section::Remote.about())
                                    .text_style(theme::dense())
                                    .color(t.text_secondary),
                            )
                            .wrap(),
                        );
                        ui.add_space(4.0);
                        self.remote_section(ui);
                    });
            });
    }

    pub(crate) fn remote_section(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let said: Vec<String> =
            std::mem::take(&mut *self.hosting.said.lock().unwrap_or_else(|e| e.into_inner()));
        for s in said {
            self.toast(s);
        }
        if self.hosting.last.is_none_or(|l| l.elapsed() > REFRESH) {
            self.hosting.project = self.ws().map(|w| w.root.to_string_lossy().into_owned());
            self.hosting.refresh(&ctx);
        }
        ctx.request_repaint_after(REFRESH);
        self.remote_dialogs(&ctx);
        let Some(o) = self.hosting.overview() else {
            section(ui, "Web app", |ui| help(ui, "Reading…"));
            return;
        };
        let s = o.settings.clone();
        if self.hosting.web_port.is_empty() {
            self.hosting.web_port = s.web_port.to_string();
        }
        let busy = self.hosting.busy();
        let t = *theme::current(ui.ctx());

        section(ui, "Web app", |ui| {
            let mut on = s.web;
            if ui
                .checkbox(&mut on, "Serve the web app")
                .on_hover_text("This app for your phone and other browsers.")
                .changed()
            {
                self.writing("config");
                self.hosting
                    .act(&ctx, "web", move |h| h.switch(Service::Web, on));
            }
            help(ui, "Prism's app for your phone and other browsers.");
            if !(s.web || o.web.status.running()) {
                return;
            }
            ui.add_space(4.0);
            label_text(ui, "How it is reached");
            let opts: Vec<(String, String)> = Recipe::ALL
                .iter()
                .map(|r| (r.title().to_string(), format!("Reached {}", r.title())))
                .collect();
            let sel = Recipe::ALL
                .iter()
                .position(|r| *r == s.web_recipe)
                .unwrap_or(2);
            if let Some(i) = segmented(ui, &opts, sel) {
                if i != sel {
                    self.set_remote("web_recipe", Recipe::ALL[i].word().into());
                }
            }
            help(ui, s.web_recipe.about());
            ui.horizontal_wrapped(|ui| {
                if s.web_recipe != Recipe::Tailscale {
                    let ifs: Vec<_> = o
                        .interfaces
                        .iter()
                        .filter(|i| i.kind != "loopback" || i.ip == s.web_address)
                        .cloned()
                        .collect();
                    let cur = if s.web_address.is_empty() {
                        ifs.iter()
                            .find(|i| !i.ip.contains(':'))
                            .map(|i| i.ip.clone())
                            .unwrap_or_default()
                    } else {
                        s.web_address.clone()
                    };
                    ui.vertical(|ui| {
                        label_text(ui, "Address");
                        let mut pick = None;
                        egui::ComboBox::from_id_salt("remote-address")
                            .width(260.0)
                            .selected_text(cur.clone())
                            .show_ui(ui, |ui| {
                                for i in &ifs {
                                    let kind = match i.kind.as_str() {
                                        "tailscale" => "Tailscale",
                                        "private" => "home or office network",
                                        "public" => "public",
                                        _ => "this computer only",
                                    };
                                    if ui
                                        .selectable_label(
                                            i.ip == cur,
                                            format!("{} · {} ({kind})", i.ip, i.name),
                                        )
                                        .clicked()
                                    {
                                        pick = Some(i.ip.clone());
                                    }
                                }
                            });
                        if let Some(p) = pick {
                            self.set_remote("web_address", p.into());
                        }
                    });
                }
                if s.web_recipe == Recipe::Hostname {
                    let mut names = o.hostnames.clone();
                    if !s.web_hostname.is_empty() && !names.contains(&s.web_hostname) {
                        names.push(s.web_hostname.clone());
                    }
                    let cur = if s.web_hostname.is_empty() {
                        names.first().cloned().unwrap_or_default()
                    } else {
                        s.web_hostname.clone()
                    };
                    ui.vertical(|ui| {
                        label_text(ui, "Name");
                        let mut pick = None;
                        egui::ComboBox::from_id_salt("remote-name")
                            .width(180.0)
                            .selected_text(cur.clone())
                            .show_ui(ui, |ui| {
                                for n in &names {
                                    if ui.selectable_label(*n == cur, n).clicked() {
                                        pick = Some(n.clone());
                                    }
                                }
                            });
                        if let Some(p) = pick {
                            self.set_remote("web_hostname", p.into());
                        }
                    });
                }
                ui.vertical(|ui| {
                    label_text(ui, "Port");
                    self.port_field(ui, "web_port", s.web_port);
                });
            });
            if s.web_recipe == Recipe::Tailscale {
                if let Some(p) = &o.tailscale_problem {
                    self.remote_note(ui, p, true);
                }
            }
            address_row(ui, "Address to open", &o.web.address);
            self.remote_status(ui, &t, Service::Web, &o.web);
            self.remote_buttons(ui, &ctx, Service::Web, &o.web, busy.as_deref());
            if o.pairing {
                ui.add_space(4.0);
                label_text(ui, "Pairing");
                match &o.code {
                    Some(code) => {
                        ui.label(
                            RichText::new(code)
                                .size(24.0)
                                .family(egui::FontFamily::Monospace)
                                .strong(),
                        );
                        help(
                            ui,
                            &format!(
                                "Type it on the phone's \"Pair this browser\" page. Good for {} more min, one browser, 5 tries.",
                                o.code_left.div_ceil(60).max(1)
                            ),
                        );
                    }
                    None => help(
                        ui,
                        "No code is showing. A browser that is not paired yet needs one.",
                    ),
                }
                let label = if o.code.is_some() {
                    "New code"
                } else {
                    "Show a code"
                };
                if button(ui, label).clicked() {
                    match access::pairing::issue() {
                        Ok(c) => self.toast(format!("New code {}", access::pairing::show(&c))),
                        Err(e) => {
                            self.log(format!("pairing code: {e}"));
                            self.toast("A code couldn't be made.");
                        }
                    }
                    self.hosting.last = None;
                }
                ui.add_space(4.0);
                label_text(ui, &format!("Paired browsers ({})", o.browsers.len()));
                if o.browsers.is_empty() {
                    help(ui, "None yet.");
                }
                for b in &o.browsers {
                    let detail = format!(
                        "first seen {} · last seen {}",
                        when(b.first_seen),
                        when(b.last_seen)
                    );
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&b.name).text_style(theme::label()));
                        ui.label(
                            RichText::new(detail)
                                .text_style(theme::dense())
                                .color(t.text_secondary),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if named(quiet_button(ui, "Remove"), &format!("Remove {}", b.name))
                                .clicked()
                            {
                                self.hosting.confirm_remove = Some((b.id.clone(), b.name.clone()));
                            }
                        });
                    });
                    hairline(ui);
                }
            }
        });

        section(ui, "Control this computer from another one", |ui| {
            help(
                ui,
                "Prism on your other computer reaches this one over ssh and runs its projects here. Prism listens on nothing for this: turn on ssh or Tailscale SSH once, then type the commands below on the other computer.",
            );
            for w in &o.control {
                ui.add_space(4.0);
                ui.label(RichText::new(&w.title).text_style(theme::label()).strong());
                help(ui, &w.about);
                if !w.target.is_empty() {
                    address_row(ui, "The other computer logs in as", &w.target);
                }
                if let Some(p) = &w.problem {
                    self.remote_note(ui, p, true);
                }
                if !w.here.is_empty() {
                    label_text(ui, "On this computer, once");
                    self.command_rows(ui, &w.here, true, busy.as_deref());
                }
                if !w.there.is_empty() {
                    label_text(ui, "On the other computer");
                    self.command_rows(ui, &w.there, false, busy.as_deref());
                }
                hairline(ui);
            }
        });

        self.notify_section(ui, &ctx);

        if !o.commands.is_empty() {
            section(ui, "What this computer needs", |ui| {
                self.command_rows(ui, &o.commands, true, busy.as_deref());
                help(
                    ui,
                    "Run asks for this computer's password in the system's own window. Prism never sees it.",
                );
            });
        }
    }

    /// Commands with Copy, and Run (through the OS's own password prompt) when `run`: steps for
    /// this computer; the other computer's are Copy only.
    fn command_rows(&mut self, ui: &mut Ui, cmds: &[Cmd], run: bool, busy: Option<&str>) {
        let t = *theme::current(ui.ctx());
        let ran = self
            .hosting
            .ran
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for c in cmds {
            ui.label(RichText::new(&c.title).text_style(theme::label()));
            if let Some(n) = &c.note {
                help(ui, n);
            }
            if !c.command.is_empty() {
                ui.label(
                    RichText::new(&c.command)
                        .family(egui::FontFamily::Monospace)
                        .size(12.0),
                );
                ui.horizontal(|ui| {
                    if named(quiet_button(ui, "Copy"), &format!("Copy: {}", c.command)).clicked() {
                        ui.ctx().copy_text(c.command.clone());
                        self.toast("Copied");
                    }
                    if !run {
                        return;
                    }
                    let running = busy == Some(c.id.as_str());
                    let word = if running { "Running…" } else { "Run" };
                    if named(
                        button_enabled(ui, word, busy.is_none()),
                        &format!("Run: {}", c.command),
                    )
                    .clicked()
                    {
                        self.hosting.confirm_run = Some(c.clone());
                    }
                });
            }
            if let Some(r) = ran.get(&c.id) {
                let (word, col) = if r.ok {
                    ("Done", t.ok)
                } else {
                    ("Did not work", t.error)
                };
                let icon = if r.ok {
                    crate::icons::Icon::CheckCircle
                } else {
                    crate::icons::Icon::Error
                };
                chip_icon(ui, Some(icon), word, &col);
                ui.add(
                    egui::Label::new(
                        RichText::new(&r.output)
                            .family(egui::FontFamily::Monospace)
                            .size(12.0),
                    )
                    .wrap(),
                );
            }
            hairline(ui);
        }
    }

    /// Settings > Notifications: a switch per kind, Send test, and the browsers that turned
    /// notifications on (a browser turns them on itself, in the web app's Settings).
    fn notify_section(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let Some((s, browsers)) = self
            .hosting
            .push
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            return;
        };
        let busy = self.hosting.busy();
        section(ui, "Notifications", |ui| {
            help(
                ui,
                "A notification on your phone when Prism needs you, finishes or fails. Turn them on in the web app on the phone (Settings > Notifications); it needs the Over Tailscale (HTTPS) address.",
            );
            for k in push::Kind::ALL {
                let mut on = s.on(k);
                if ui
                    .checkbox(&mut on, k.label())
                    .on_hover_text(k.about())
                    .changed()
                {
                    self.writing("config");
                    match push::set(k.word(), on) {
                        Ok(m) => self.toast(m),
                        Err(e) => {
                            self.log(format!("saving a notification choice: {e}"));
                            self.toast("That couldn't be saved.");
                        }
                    }
                    self.hosting.last = None;
                }
                help(ui, k.about());
            }
            let word = if busy.as_deref() == Some("push-test") {
                "Sending…"
            } else {
                "Send test"
            };
            if button_enabled(ui, word, busy.is_none() && !browsers.is_empty()).clicked() {
                self.hosting
                    .act(ctx, "push-test", |_| Ok(push::send_test().1));
            }
            label_text(
                ui,
                &format!("Browsers with notifications ({})", browsers.len()),
            );
            if browsers.is_empty() {
                help(ui, "None yet.");
            }
            for b in &browsers {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&b.name).text_style(theme::label()));
                        help(ui, &format!("On since {}", when(b.created)));
                        if !b.last_error.is_empty() {
                            help(ui, &format!("Last one did not arrive: {}", b.last_error));
                        }
                    });
                    if named(
                        quiet_button(ui, "Remove"),
                        &format!("Remove {} from notifications", b.name),
                    )
                    .clicked()
                    {
                        match push::Store::user().remove(&b.id) {
                            Ok(_) => self.toast(format!("{} gets no more notifications.", b.name)),
                            Err(e) => {
                                self.log(format!("removing a notification browser: {e}"));
                                self.toast("That browser couldn't be removed.");
                            }
                        }
                        self.hosting.last = None;
                    }
                });
            }
        });
    }

    fn set_remote(&mut self, key: &str, value: serde_json::Value) {
        self.writing("config");
        match access::set(key, &value) {
            Ok(m) => self.toast(m),
            Err(e) => {
                self.log(format!("saving {key}: {e}"));
                self.toast("That couldn't be saved.");
            }
        }
        self.hosting.last = None;
    }

    fn port_field(&mut self, ui: &mut Ui, key: &'static str, now: u16) {
        let draft = &mut self.hosting.web_port;
        let r = ui.add(
            egui::TextEdit::singleline(draft)
                .desired_width(90.0)
                .font(theme::input())
                .margin(egui::Margin::symmetric(8, 6)),
        );
        accessible_name(ui.ctx(), &r, "Web app port");
        let done =
            r.lost_focus() || (r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
        let typed = draft.trim().to_string();
        if done && typed != now.to_string() && !typed.is_empty() {
            self.set_remote(key, typed.into());
            self.hosting.web_port.clear();
        }
    }

    fn remote_note(&mut self, ui: &mut Ui, text: &str, bad: bool) {
        let t = *theme::current(ui.ctx());
        let c = if bad { t.error.fg } else { t.text_secondary };
        ui.add(egui::Label::new(RichText::new(text).size(12.0).color(c)).wrap());
    }

    fn remote_status(&mut self, ui: &mut Ui, t: &theme::Tokens, svc: Service, v: &ServiceView) {
        let (_, col) = colours(t, &v.status);
        let icon = match v.status {
            Status::RunningHere | Status::RunningElsewhere { .. } => crate::icons::Icon::Running,
            Status::PortBusy => crate::icons::Icon::Error,
            _ => crate::icons::Icon::Idle,
        };
        ui.horizontal(|ui| {
            chip_icon(ui, Some(icon), &v.words, &col);
        });
        let _ = svc;
        if v.needs_restart {
            self.remote_note(
                ui,
                "The settings changed since it started. Restart to use them.",
                false,
            );
        }
        if let Some(p) = &v.problem {
            self.remote_note(ui, p, true);
        }
    }

    fn remote_buttons(
        &mut self,
        ui: &mut Ui,
        ctx: &egui::Context,
        svc: Service,
        v: &ServiceView,
        busy: Option<&str>,
    ) {
        let running = v.status.running();
        let free = busy.is_none();
        let title = svc.title();
        ui.horizontal(|ui| {
            if named(
                button_enabled(ui, "Start", free && !running),
                &format!("Start {title}"),
            )
            .clicked()
            {
                self.hosting.act(ctx, "start", move |h| {
                    let s = access::load();
                    Ok(h.start(svc, &s)?.words(svc))
                });
            }
            if named(
                button_enabled(ui, "Stop", free && running),
                &format!("Stop {title}"),
            )
            .clicked()
            {
                self.hosting
                    .act(ctx, "stop", move |h| Ok(h.stop(svc, true)?.words(svc)));
            }
            if named(
                button_enabled(ui, "Restart", free),
                &format!("Restart {title}"),
            )
            .clicked()
            {
                self.hosting.act(ctx, "restart", move |h| {
                    let s = access::load();
                    Ok(h.restart(svc, &s)?.words(svc))
                });
            }
            if let Some(b) = busy {
                if matches!(b, "start" | "stop" | "restart" | "web") {
                    ui.add(egui::Spinner::new());
                }
            }
        });
    }

    fn remote_dialogs(&mut self, ctx: &egui::Context) {
        if let Some(c) = self.hosting.confirm_run.clone() {
            let mut answer: Option<bool> = None;
            let out = dialog(
                ctx,
                "remote_run_dialog",
                460.0,
                "Run this command?",
                |ui| {
                    ui.label(
                        RichText::new(&c.command)
                            .family(egui::FontFamily::Monospace)
                            .size(12.0),
                    );
                    if c.admin {
                        help(
                            ui,
                            "This computer asks for its password in its own window. Prism never sees it.",
                        );
                    }
                },
                |ui| {
                    if primary_button(ui, "Run").clicked() {
                        answer = Some(true);
                    }
                    if dialog_default(button(ui, "Cancel")).clicked() {
                        answer = Some(false);
                    }
                },
            );
            if out.closed && answer.is_none() {
                answer = Some(false);
            }
            if let Some(go) = answer {
                self.hosting.confirm_run = None;
                if go {
                    self.run_remote_command(ctx, c);
                }
            }
        }
        if let Some((id, name)) = self.hosting.confirm_remove.clone() {
            let mut answer: Option<bool> = None;
            let out = dialog(
                ctx,
                "remote_remove_dialog",
                420.0,
                &format!("Remove {name}?"),
                |ui| help(ui, "That browser has to pair again with a new code."),
                |ui| {
                    if danger_button(ui, "Remove").clicked() {
                        answer = Some(true);
                    }
                    if dialog_default(button(ui, "Keep it")).clicked() {
                        answer = Some(false);
                    }
                },
            );
            if out.closed && answer.is_none() {
                answer = Some(false);
            }
            if let Some(go) = answer {
                self.hosting.confirm_remove = None;
                if go {
                    match access::pairing::forget(&id) {
                        Ok(_) => self.toast(format!("{name} removed")),
                        Err(e) => {
                            self.log(format!("removing a paired browser: {e}"));
                            self.toast("That browser couldn't be removed.");
                        }
                    }
                    self.hosting.last = None;
                }
            }
        }
    }

    fn run_remote_command(&mut self, ctx: &egui::Context, c: Cmd) {
        {
            let mut b = self.hosting.busy.lock().unwrap_or_else(|e| e.into_inner());
            if b.is_some() {
                return;
            }
            *b = Some(c.id.clone());
        }
        let (ran, busy, ctx) = (
            self.hosting.ran.clone(),
            self.hosting.busy.clone(),
            ctx.clone(),
        );
        std::thread::spawn(move || {
            let r =
                access::recipe::run_command(&c.id, &access::recipe::OsRunner).unwrap_or_else(|e| {
                    Ran {
                        ok: false,
                        command: c.command.clone(),
                        output: e.to_string(),
                    }
                });
            ran.lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(c.id.clone(), r);
            *busy.lock().unwrap_or_else(|e| e.into_inner()) = None;
            ctx.request_repaint();
        });
    }
}

/// "Address to open" and its Copy button.
fn address_row(ui: &mut Ui, label: &str, text: &str) {
    if text.is_empty() {
        return;
    }
    label_text(ui, label);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(text)
                .family(egui::FontFamily::Monospace)
                .size(13.0),
        );
        if named(
            quiet_button(ui, "Copy"),
            &format!("Copy {}", label.to_lowercase()),
        )
        .clicked()
        {
            ui.ctx().copy_text(text.to_string());
        }
    });
}

/// A unix time as a short local time.
fn when(secs: u64) -> String {
    let iso = prism_core::text::local_iso(secs);
    iso.get(..16).unwrap_or(&iso).replace('T', " ")
}
