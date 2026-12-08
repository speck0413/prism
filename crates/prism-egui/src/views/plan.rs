//! Plan it with me: an interview that starts from one line and ends in a spec and a ticket list.
//! The agent's messages are read by the small format in `prism_core::plan`; a message without it
//! shows as plain text. Each numbered line has Confirm, Change and Your call; a line the agent
//! assumed has its own chip until it is settled.

use crate::app::{theme_frame, App, Bus, Msg};
use crate::theme::{self, Tokens};
use crate::widgets::*;
use egui::{Align, Layout, RichText, Ui};
use prism_core::plan::{self, Block, Plan, State};
use std::collections::HashSet;

#[derive(Default)]
pub struct PlanState {
    pub(crate) plan: Option<Plan>,
    /// Earlier plans of this folder, newest first.
    pub(crate) earlier: Vec<Plan>,
    loaded: bool,
    pub(crate) idea: String,
    pub(crate) mode: plan::Mode,
    pub(crate) input: String,
    focus: bool,
    focus_change: bool,
    pub(crate) busy_since: Option<std::time::Instant>,
    pub(crate) partial: String,
    pub(crate) error: Option<String>,
    /// The line whose Change box is open, and what is typed in it.
    changing: Option<(u32, String)>,
    /// Areas shown open in the list of all lines.
    open_areas: HashSet<u32>,
    pub(crate) gen: u64,
}

pub(crate) enum PlanMsg {
    Partial(String),
    Done(Result<Box<Plan>, String>),
}

impl PlanState {
    pub(crate) fn is_busy(&self) -> bool {
        self.busy_since.is_some()
    }
}

impl App {
    pub(crate) fn plan_shown(&mut self) {
        if let Some(ws) = self.ws().cloned() {
            self.plan.earlier = Plan::all(&ws);
            self.plan.loaded = true;
        }
        self.plan.focus = true;
    }

    pub(crate) fn on_plan_msg(&mut self, gen: u64, m: PlanMsg) {
        if gen != self.plan.gen {
            return;
        }
        match m {
            PlanMsg::Partial(s) => self.plan.partial.push_str(&s),
            PlanMsg::Done(r) => {
                self.plan.busy_since = None;
                self.plan.partial.clear();
                self.plan.focus = true;
                match r {
                    Ok(p) => {
                        self.plan.plan = Some(*p);
                        self.plan.error = None;
                    }
                    Err(e) => {
                        // The turn saved what it had: show that, not the copy from before it.
                        let id = self.plan.plan.as_ref().map(|p| p.id.clone());
                        if let (Some(ws), Some(id)) = (self.ws().cloned(), id) {
                            if let Some(p) = Plan::load(&ws, &id) {
                                self.plan.plan = Some(p);
                            }
                        }
                        self.plan.error = Some(e);
                    }
                }
                if let Some(ws) = self.ws().cloned() {
                    self.plan.earlier = Plan::all(&ws);
                }
            }
        }
    }

    /// Send `message` (the idea, for a new plan) on a thread; the answer comes back as a message.
    fn plan_send(&mut self, mut p: Plan, message: String) {
        let Some(ws) = self.ws().cloned() else { return };
        self.plan.gen += 1;
        let (gen, bus): (u64, Bus) = (self.plan.gen, self.bus.clone());
        self.plan.busy_since = Some(std::time::Instant::now());
        self.plan.partial.clear();
        self.plan.error = None;
        // What the person just said shows at once.
        p.user_said(&message);
        self.plan.plan = Some(p.clone());
        p.messages.pop();
        std::thread::spawn(move || {
            let bus2 = bus.clone();
            let r = plan::turn(&ws, &mut p, &message, None, &mut |s| {
                bus2.send(Msg::Plan(gen, PlanMsg::Partial(s.to_string())));
            });
            let r = match r {
                Ok(t) => {
                    if let Some(e) = t.error {
                        p.save(&ws).ok();
                        Err(e)
                    } else {
                        Ok(Box::new(p))
                    }
                }
                Err(e) => {
                    let _ = p.save(&ws);
                    Err(format!("{e:#}"))
                }
            };
            bus.send(Msg::Plan(gen, PlanMsg::Done(r)));
        });
    }

    fn plan_start(&mut self) {
        let idea = self.plan.idea.trim().to_string();
        if idea.is_empty() {
            return;
        }
        self.plan.idea.clear();
        let p = Plan::with_mode(&idea, self.plan.mode);
        self.plan_send(p, idea);
    }

    fn plan_submit(&mut self) {
        let Some(mut p) = self.plan.plan.clone() else {
            return;
        };
        if self.plan.is_busy() {
            return;
        }
        let typed = std::mem::take(&mut self.plan.input);
        if typed.trim().is_empty() && !p.has_unsent() {
            return;
        }
        let message = p.compose(&typed);
        self.plan_send(p, message);
    }

    pub(crate) fn plan_view(&mut self, ui: &mut Ui) {
        let t = *theme::current(ui.ctx());
        if !self.plan.loaded {
            self.plan_shown();
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("Plan it with me").text_style(theme::page()));
            if self.plan.plan.is_some() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if button_compact(ui, "Save and leave", !self.plan.is_busy()).clicked() {
                        self.plan.plan = None;
                        self.plan_shown();
                    }
                });
            }
        });
        if self.plan.plan.is_none() {
            self.plan_home(ui, &t);
            return;
        }
        self.plan_header(ui, &t);
        egui::Panel::right("plan_lines")
            .resizable(false)
            .exact_size(340.0)
            .show(ui, |ui| self.plan_all_lines(ui, &t));
        egui::Panel::bottom("plan_input").show(ui, |ui| self.plan_input(ui, &t));
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("plan_messages")
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| self.plan_messages(ui, &t));
        });
    }

    fn plan_home(&mut self, ui: &mut Ui, t: &Tokens) {
        ui.add_space(8.0);
        help(
            ui,
            "Say what you want to build in one line. Prism asks about it area by area, shows a numbered draft of each, and ends with a spec and a list of tickets.",
        );
        ui.add_space(8.0);
        let modes: Vec<(String, String)> = plan::Mode::ALL
            .iter()
            .map(|m| (m.label().to_string(), format!("Plan mode: {}", m.label())))
            .collect();
        let sel = plan::Mode::ALL
            .iter()
            .position(|m| *m == self.plan.mode)
            .unwrap_or(0);
        if let Some(i) = segmented(ui, &modes, sel) {
            self.plan.mode = plan::Mode::ALL[i];
        }
        ui.add_space(6.0);
        let hint = match self.plan.mode {
            plan::Mode::New => "What do you want to build?",
            plan::Mode::Feature => "Which feature should it get?",
            plan::Mode::Bug => "What goes wrong?",
        };
        let id = ui.id().with("plan_idea");
        let r = text_field(ui, &mut self.plan.idea, hint);
        let r = r.interact(egui::Sense::click());
        accessible_name(ui.ctx(), &r, hint.trim_end_matches('?'));
        let _ = id;
        if self.plan.focus {
            r.request_focus();
            self.plan.focus = false;
        }
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(6.0);
        let go = primary_button_enabled(ui, "Start planning", !self.plan.idea.trim().is_empty());
        if go.clicked() || enter {
            self.plan_start();
            return;
        }
        if let Some(e) = &self.plan.error {
            error_text(ui, e);
        }
        if !self.plan.earlier.is_empty() {
            ui.add_space(16.0);
            label_text(ui, "Earlier plans");
            let mut resume = None;
            for p in &self.plan.earlier {
                ui.horizontal(|ui| {
                    let pr = p.progress();
                    let state = if p.finished.is_some() {
                        "done".to_string()
                    } else {
                        pr.text()
                    };
                    ui.label(
                        RichText::new(format!("{}  ·  {}", short(&p.idea, 60), state))
                            .text_style(theme::dense())
                            .color(t.text_secondary),
                    );
                    let b = button_compact(ui, "Resume", true);
                    if named(b.clone(), &format!("Resume {}", short(&p.idea, 30))).clicked() {
                        resume = Some(p.clone());
                    }
                });
            }
            if let Some(p) = resume {
                self.plan.plan = Some(p);
                self.plan.focus = true;
            }
        }
    }

    fn plan_header(&mut self, ui: &mut Ui, t: &Tokens) {
        let Some(p) = &self.plan.plan else { return };
        let pr = p.progress();
        let busy = self.plan.is_busy();
        ui.horizontal(|ui| {
            let words = if pr.done {
                ""
            } else {
                plan::stage_label(&pr.stage)
            };
            if !words.is_empty() {
                chip_icon(ui, None, words, &t.waiting);
            }
            ui.label(RichText::new(pr.text()).text_style(theme::label()));
            if pr.unsettled_assumed > 0 {
                chip_icon(
                    ui,
                    None,
                    &format!("{} assumed, not settled", pr.unsettled_assumed),
                    &t.waiting,
                );
            }
            if busy {
                chip_icon(
                    ui,
                    Some(crate::icons::Icon::Running),
                    "Waiting for the interviewer",
                    &t.running,
                );
            }
        });
        if let Some(f) = &p.finished {
            theme_frame(&t.ok).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Plan done").text_style(theme::label()));
                ui.label(format!(
                    "{} tickets. Saved: {}.",
                    f.tickets,
                    f.files.join(", ")
                ));
                help(ui, &f.note);
                if !f.reason.is_empty() {
                    help(ui, &format!("Why it is done: {}", f.reason));
                }
            });
        }
        if let Some(e) = self.plan.error.clone() {
            theme_frame(&t.error).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(e).color(t.error.fg));
            });
        }
        ui.add_space(4.0);
    }

    fn plan_messages(&mut self, ui: &mut Ui, t: &Tokens) {
        let Some(p) = self.plan.plan.clone() else {
            return;
        };
        let last_agent = p.messages.iter().rposition(|m| m.agent);
        let mut action: Option<(u32, State, String)> = None;
        for (i, m) in p.messages.iter().enumerate() {
            if !m.agent {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "{}: {}",
                        if m.note { "Prism asked" } else { "You" },
                        if m.note {
                            short(&m.text, 160)
                        } else {
                            m.text.clone()
                        }
                    ))
                    .text_style(theme::dense())
                    .color(t.text_secondary),
                );
                continue;
            }
            let live = Some(i) == last_agent && !self.plan.is_busy() && p.finished.is_none();
            ui.add_space(6.0);
            for b in plan::parse(&m.text) {
                match b {
                    Block::Stage(_) => {}
                    Block::Area { n, of, name } => {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!("Area {n} of {of}: {name}"))
                                .text_style(theme::title()),
                        );
                    }
                    Block::Line { id, .. } => {
                        if let Some(l) = p.lines.get(&id) {
                            if let Some(a) = self.line_row(ui, t, l, live) {
                                action = Some(a);
                            }
                        }
                    }
                    Block::Prose(s) => {
                        ui.add(
                            egui::Label::new(RichText::new(s).text_style(theme::dense())).wrap(),
                        );
                    }
                    Block::Done { reason, tickets } => {
                        ui.label(RichText::new("DONE").text_style(theme::label()));
                        if !reason.is_empty() {
                            ui.label(format!("Reason: {reason}"));
                        }
                        if let Some(t) = tickets {
                            ui.label(format!("{} tickets", t.len()));
                        }
                    }
                }
            }
        }
        if self.plan.is_busy() && !self.plan.partial.is_empty() {
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(
                    RichText::new(&self.plan.partial)
                        .text_style(theme::dense())
                        .color(t.text_secondary),
                )
                .wrap(),
            );
        }
        if let Some((id, state, text)) = action {
            if let Some(p) = &mut self.plan.plan {
                p.answer_line(id, state, &text);
                let _ = p.save(self.ws.as_ref().and_then(|w| w.ws.as_ref()).unwrap());
            }
        }
    }

    /// One numbered line: its number, its words, its state and, when `controls`, the three
    /// buttons. Returns the answer given.
    fn line_row(
        &mut self,
        ui: &mut Ui,
        t: &Tokens,
        l: &plan::Line,
        controls: bool,
    ) -> Option<(u32, State, String)> {
        let mut out = None;
        let busy = self.plan.is_busy();
        let tint = match (l.state, l.assumed) {
            (State::Open, true) => Some(&t.waiting),
            (State::Confirmed | State::Changed, _) => Some(&t.ok),
            _ => None,
        };
        let frame = match tint {
            Some(c) => egui::Frame::new()
                .fill(c.bg)
                .stroke(egui::Stroke::new(1.0, c.border))
                .corner_radius(4)
                .inner_margin(egui::Margin::symmetric(8, 4)),
            None => egui::Frame::new()
                .stroke(egui::Stroke::new(1.0, t.border_hairline))
                .corner_radius(4)
                .inner_margin(egui::Margin::symmetric(8, 4)),
        };
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("{}.", l.id)).monospace().strong());
                ui.add(egui::Label::new(RichText::new(&l.text).text_style(theme::dense())).wrap());
                match (l.state, l.assumed) {
                    (State::Open, true) => chip_icon(ui, None, "assumed", &t.waiting),
                    (State::Confirmed, _) => {
                        chip_icon(ui, Some(crate::icons::Icon::Check), "confirmed", &t.ok)
                    }
                    (State::Changed, _) => {
                        chip_icon(ui, Some(crate::icons::Icon::Edit), "changed", &t.ok)
                    }
                    (State::YourCall, _) => chip_icon(ui, None, "your call", &t.waiting),
                    _ => {}
                }
            });
            if l.state == State::Changed && !l.answer.is_empty() {
                help(ui, &format!("You: {}", l.answer));
            }
            if controls {
                ui.horizontal(|ui| {
                    let on = !busy;
                    let c = button_compact(ui, "Confirm", on);
                    if named(c, &format!("Confirm line {}", l.id)).clicked() {
                        out = Some((l.id, State::Confirmed, String::new()));
                    }
                    let c = button_compact(ui, "Change", on);
                    if named(c, &format!("Change line {}", l.id)).clicked() {
                        self.plan.changing = Some((l.id, l.answer.clone()));
                        self.plan.focus_change = true;
                    }
                    let c = button_compact(ui, "Your call", on);
                    if named(c, &format!("Your call line {}", l.id)).clicked() {
                        out = Some((l.id, State::YourCall, String::new()));
                    }
                });
                if self.plan.changing.as_ref().is_some_and(|(i, _)| *i == l.id) {
                    ui.horizontal(|ui| {
                        let mut done = false;
                        if let Some((_, s)) = &mut self.plan.changing {
                            let fid = ui.id().with(("plan_change", l.id));
                            let enter = ui.memory(|m| m.has_focus(fid))
                                && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            let r = ui.add(
                                egui::TextEdit::singleline(s)
                                    .id(fid)
                                    .hint_text("What it should say")
                                    .font(theme::input())
                                    .margin(egui::Margin::symmetric(8, 6))
                                    .desired_width((ui.available_width() - 110.0).max(120.0)),
                            );
                            accessible_name(ui.ctx(), &r, &format!("New text for line {}", l.id));
                            if self.plan.focus_change {
                                r.request_focus();
                                self.plan.focus_change = false;
                            }
                            if enter {
                                done = true;
                            }
                            if button_compact(ui, "Use this", !s.trim().is_empty()).clicked() {
                                done = true;
                            }
                        }
                        if done {
                            if let Some((id, s)) = self.plan.changing.take() {
                                if !s.trim().is_empty() {
                                    out = Some((id, State::Changed, s));
                                }
                            }
                        }
                    });
                }
            }
        });
        out
    }

    /// Every line so far, by area, each area collapsible.
    fn plan_all_lines(&mut self, ui: &mut Ui, t: &Tokens) {
        let Some(p) = self.plan.plan.clone() else {
            return;
        };
        let total = p.lines.len();
        ui.add_space(4.0);
        label_text(ui, &format!("All lines ({total})"));
        if total == 0 {
            help(ui, "Numbered lines will list here, by area.");
            return;
        }
        let mut areas: Vec<(u32, String)> = Vec::new();
        for l in p.lines.values() {
            if !areas.iter().any(|(n, _)| *n == l.area) {
                areas.push((l.area, l.area_name.clone()));
            }
        }
        areas.sort();
        egui::ScrollArea::vertical()
            .id_salt("plan_all")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width());
                for (n, name) in areas {
                    let lines: Vec<&plan::Line> =
                        p.lines.values().filter(|l| l.area == n).collect();
                    let done = lines.iter().filter(|l| l.settled()).count();
                    let title = format!(
                        "{}: {} ({}/{})",
                        n,
                        short(if name.is_empty() { "Other" } else { &name }, 22),
                        done,
                        lines.len()
                    );
                    let id = ui.id().with(("plan_area", n, &name));
                    egui::CollapsingHeader::new(RichText::new(title).text_style(theme::dense()))
                        .id_salt(id)
                        .default_open(self.plan.open_areas.contains(&n))
                        .show(ui, |ui| {
                            for l in lines {
                                let chip = match (l.state, l.assumed) {
                                    (State::Open, true) => "assumed",
                                    (State::Open, false) => "open",
                                    (State::Confirmed, _) => "confirmed",
                                    (State::Changed, _) => "changed",
                                    (State::YourCall, _) => "your call",
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("{}. {} [{}]", l.id, l.text, chip))
                                            .text_style(theme::dense())
                                            .color(if l.settled() {
                                                t.text_secondary
                                            } else {
                                                t.text_primary
                                            }),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                }
            });
    }

    fn plan_input(&mut self, ui: &mut Ui, t: &Tokens) {
        let busy = self.plan.is_busy();
        let unsent = self.plan.plan.as_ref().is_some_and(|p| p.has_unsent());
        let done = self
            .plan
            .plan
            .as_ref()
            .is_some_and(|p| p.finished.is_some());
        if done {
            return;
        }
        let open = self.plan.plan.as_ref().is_some_and(|p| {
            p.last_message_lines()
                .iter()
                .any(|i| p.lines.get(i).is_some_and(|l| l.state == State::Open))
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if open && button_compact(ui, "Confirm all open lines", !busy).clicked() {
                if let Some(p) = &mut self.plan.plan {
                    p.confirm_open_in_last();
                }
            }
            if unsent {
                let n = self
                    .plan
                    .plan
                    .as_ref()
                    .map_or(0, |p| p.lines.values().filter(|l| l.unsent).count());
                ui.label(
                    RichText::new(if n == 1 {
                        "1 answer ready to send".to_string()
                    } else {
                        format!("{n} answers ready to send")
                    })
                    .text_style(theme::dense())
                    .color(t.text_secondary),
                );
            }
        });
        let id = ui.id().with("plan_input_field");
        let ctx = ui.ctx().clone();
        let focused = ctx.memory(|m| m.has_focus(id));
        let mut send = false;
        if focused {
            let plain_enter = ctx.input(|i| {
                i.events.iter().any(|e| {
                    matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. }
                        if !modifiers.shift && !modifiers.ctrl && !modifiers.alt && !modifiers.command)
                })
            });
            if plain_enter
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
            {
                send = true;
            }
        }
        let rows = self.plan.input.lines().count().clamp(2, 8);
        let r = ui.add_sized(
            [ui.available_width(), rows as f32 * 18.0 + 16.0],
            egui::TextEdit::multiline(&mut self.plan.input)
                .id(id)
                .interactive(!busy)
                .hint_text(
                    "Type your answer. To answer a line, start with its number: 4: your wording",
                )
                .font(theme::input())
                .margin(egui::Margin::same(8))
                .desired_rows(2)
                .return_key(Some(egui::KeyboardShortcut::new(
                    egui::Modifiers::SHIFT,
                    egui::Key::Enter,
                ))),
        );
        accessible_name(&ctx, &r, "Your answer");
        if self.plan.focus && !busy {
            r.request_focus();
            self.plan.focus = false;
        }
        ui.horizontal(|ui| {
            let can = !busy && (!self.plan.input.trim().is_empty() || unsent);
            if primary_button_enabled(ui, "Send", can).clicked() {
                send = true;
            }
        });
        if send && !busy {
            self.plan_submit();
        }
    }
}

fn short(s: &str, n: usize) -> String {
    let s = s.replace('\n', " ");
    if s.chars().count() <= n {
        s
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}
