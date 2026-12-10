//! Plan it with me: an interview that starts from one line and ends in a spec and a ticket list.
//! The agent's messages are read by the small format in `prism_core::plan`; a message without it
//! shows as plain text. Each numbered line has Confirm, Change and Agent's call; a line the agent
//! assumed has its own chip until it is settled.

use crate::app::{theme_frame, App, Bus, Msg};
use crate::theme::{self, Tokens};
use crate::widgets::*;
use egui::{Align, Layout, RichText, Ui};
use prism_core::plan::{self, Block, Plan, State};
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// How long a sent answer waits, with Undo, before it goes to the agent.
pub(crate) const UNDO_SECS: f32 = 4.0;

#[derive(Default)]
pub struct PlanState {
    pub(crate) plan: Option<Plan>,
    /// Earlier plans of this folder, newest first.
    pub(crate) earlier: Vec<Plan>,
    loaded: bool,
    pub(crate) idea: String,
    pub(crate) mode: plan::Mode,
    /// What the person chose on the start screen; none = the project's default for the mode.
    pub(crate) depth: Option<plan::Depth>,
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
    pub(crate) cards: super::cards::CardsState,
    /// The number the person is answering now, and whether it is a question (typed with the Q,
    /// or the agent's message holds questions only).
    pub(crate) focus_item: Option<(u32, bool)>,
    scroll_focus: bool,
    /// The sent answer, until its Undo time has passed.
    pending: Option<(String, Instant)>,
    /// The type-ahead popup at the text cursor.
    popup: super::typeahead::Popup,
    /// The box had the focus at the end of the last frame (egui drops it on Escape first).
    had_focus: bool,
    /// An entry the mouse clicked; taken next frame.
    click_take: Option<usize>,
    /// The number of a line the person chose Manual for: no suggestions until they type.
    manual_for: Option<u32>,
    /// Put the caret at the end of the box next frame.
    caret_end: bool,
    /// The choices of this folder (`plan::choices`), read when the page is shown.
    pub(crate) choices: Vec<plan::Choice>,
    /// An app-sized feature: a whole new app inside this project.
    pub(crate) app: bool,
}

pub(crate) enum PlanMsg {
    Card(Result<(prism_core::cards::Proposal, f64), String>),
    Partial(String),
    BuildEnded(Result<prism_core::build::End, String>),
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
            self.plan.choices = plan::choices(&ws);
            // The folder's first choice that can be made, unless the person's still can.
            if !self
                .plan
                .choices
                .iter()
                .any(|c| c.mode == self.plan.mode && c.enabled)
            {
                if let Some(c) = self.plan.choices.iter().find(|c| c.enabled) {
                    self.plan.mode = c.mode;
                }
            }
            self.plan.loaded = true;
        }
        self.plan.focus = true;
    }

    pub(crate) fn on_plan_msg(&mut self, gen: u64, m: PlanMsg) {
        if let PlanMsg::Card(r) = m {
            if gen == self.plan.gen {
                self.on_card_answer(r);
            }
            return;
        }
        if let PlanMsg::BuildEnded(r) = m {
            self.on_build_ended(r);
            return;
        }
        if gen != self.plan.gen {
            return;
        }
        match m {
            PlanMsg::Card(_) | PlanMsg::BuildEnded(_) => {}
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
    fn plan_send(&mut self, p: Plan, message: String) {
        self.plan_send_with(p, message, false);
    }

    /// Send a message of the plan; `quick`: a quick import of the project runs first (a feature
    /// or a fix in a folder with no plan yet).
    fn plan_send_with(&mut self, mut p: Plan, message: String, quick: bool) {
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
            let mut on_text = |s: &str| {
                bus2.send(Msg::Plan(gen, PlanMsg::Partial(s.to_string())));
            };
            let r = match quick {
                true => plan::quick_import(&ws, None, &mut on_text).map(|_| ()),
                false => Ok(()),
            };
            let r = r.and_then(|()| plan::turn(&ws, &mut p, &message, None, &mut on_text));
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

    /// The depth shown and used: the person's pick, else `[plan] depth_*` for the mode.
    pub(crate) fn plan_depth(&self) -> plan::Depth {
        self.plan.depth.unwrap_or_else(|| {
            let cfg = self
                .ws()
                .and_then(|ws| prism_core::config::Config::load(ws).ok())
                .map(|c| c.plan)
                .unwrap_or_default();
            cfg.depth_for(self.plan.mode)
        })
    }

    fn plan_start(&mut self) {
        let idea = self.plan.idea.trim().to_string();
        let mode = self.plan.mode;
        if idea.is_empty() && mode != plan::Mode::Import {
            return;
        }
        let Some(ws) = self.ws().cloned() else { return };
        let quick = matches!(mode, plan::Mode::Feature | plan::Mode::Bug)
            && plan::folder(&ws) == plan::Folder::Unplanned;
        let opts = prism_core::import::Options {
            issues: true,
            ..Default::default()
        };
        match plan::new_plan(&ws, &idea, mode, self.plan.depth, self.plan.app, &opts) {
            Ok(p) => {
                self.plan.idea.clear();
                self.plan.depth = None;
                self.plan.app = false;
                let first = p.idea.clone();
                self.plan_send_with(p, first, quick);
            }
            Err(e) => self.plan.error = Some(format!("{e:#}")),
        }
    }

    /// Accept an import's draft: its cards are saved, the built ones done.
    pub(crate) fn plan_accept(&mut self) {
        let Some(ws) = self.ws().cloned() else { return };
        let Some(mut p) = self.plan.plan.clone() else {
            return;
        };
        let _g = prism_core::build::lock();
        match plan::accept_draft(&ws, &mut p) {
            Ok(()) => {
                self.plan.plan = Some(p);
                self.plan.error = None;
                self.plan.choices = plan::choices(&ws);
            }
            Err(e) => self.plan.error = Some(format!("{e:#}")),
        }
    }

    /// Enter: the answer waits for its Undo time, then goes.
    fn plan_submit(&mut self) {
        let Some(p) = self.plan.plan.as_ref() else {
            return;
        };
        if self.plan.is_busy() || self.plan.pending.is_some() {
            return;
        }
        let typed = std::mem::take(&mut self.plan.input);
        if typed.trim().is_empty() && !p.has_unsent() {
            return;
        }
        self.plan.pending = Some((typed, Instant::now()));
        self.plan.manual_for = None;
        self.plan.focus_item = None;
    }

    /// The Undo time has passed: send what was typed.
    fn plan_send_pending(&mut self) {
        let Some((typed, _)) = self.plan.pending.take() else {
            return;
        };
        let Some(mut p) = self.plan.plan.clone() else {
            return;
        };
        let message = p.compose(&typed);
        self.plan_send(p, message);
    }

    /// Undo: the text is back in the box, nothing was sent.
    fn plan_undo(&mut self) {
        if let Some((typed, _)) = self.plan.pending.take() {
            self.plan.input = typed;
            self.plan.focus = true;
            self.plan.caret_end = true;
        }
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
        let finished = self
            .plan
            .plan
            .as_ref()
            .is_some_and(|p| p.finished.is_some());
        if finished {
            ui.add_space(2.0);
            if !self.plan.cards.conversation {
                egui::CentralPanel::default().show(ui, |ui| self.plan_cards_view(ui, &t));
                return;
            }
        }
        let draft = self.plan.plan.as_ref().and_then(|p| p.draft.clone());
        if let (Some(d), false) = (draft, finished) {
            let built = d.tickets.iter().filter(|t| t.done).count();
            ui.horizontal(|ui| {
                help(
                    ui,
                    &format!(
                        "Draft: {built} cards built, {} to do. Check the numbered lines, then accept. Nothing is saved before that.",
                        d.tickets.len() - built
                    ),
                );
                if primary_button_enabled(ui, "Accept the draft", !self.plan.is_busy()).clicked() {
                    self.plan_accept();
                }
            });
        }
        if !finished {
            egui::Panel::right("plan_lines")
                .resizable(false)
                .exact_size(340.0)
                .show(ui, |ui| self.plan_all_lines(ui, &t));
        }
        egui::Panel::bottom("plan_input").show(ui, |ui| self.plan_input(ui, &t));
        egui::CentralPanel::default().show(ui, |ui| {
            if finished {
                self.plan_tabs_only(ui);
            }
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
        let choices = self.plan.choices.clone();
        let modes: Vec<(String, String)> = choices
            .iter()
            .map(|c| (c.label.clone(), format!("Plan mode: {}", c.label)))
            .collect();
        let sel = choices
            .iter()
            .position(|c| c.mode == self.plan.mode)
            .unwrap_or(0);
        let depths: Vec<(String, String)> = plan::Depth::ALL
            .iter()
            .map(|d| (d.label().to_string(), format!("Plan depth: {}", d.label())))
            .collect();
        let shown = self.plan_depth();
        let dsel = plan::Depth::ALL
            .iter()
            .position(|d| *d == shown)
            .unwrap_or(0);
        ui.horizontal(|ui| {
            if let Some(i) = segmented(ui, &modes, sel) {
                // A greyed-out choice says why instead.
                if choices[i].enabled {
                    self.plan.mode = choices[i].mode;
                    self.plan.error = None;
                } else {
                    self.plan.error = Some(choices[i].why.clone());
                }
                // Each mode starts with its own default again.
                self.plan.depth = None;
            }
            ui.add_space(12.0);
            if let Some(i) = segmented(ui, &depths, dsel) {
                self.plan.depth = Some(plan::Depth::ALL[i]);
            }
        });
        ui.add_space(2.0);
        for c in choices.iter().filter(|c| !c.enabled) {
            help(ui, &format!("{} is greyed out: {}", c.label, c.why));
        }
        if let Some(c) = choices.iter().find(|c| c.mode == self.plan.mode) {
            if !c.note.is_empty() {
                help(ui, &c.note);
            }
        }
        if self.plan.mode == plan::Mode::Feature
            && self
                .ws()
                .is_some_and(|ws| plan::folder(ws) == plan::Folder::Planned)
        {
            ui.checkbox(
                &mut self.plan.app,
                "App-sized: a whole new app in this project (more areas, its own group on the Board)",
            );
        }
        if self.plan.mode != plan::Mode::Import {
            help(ui, &self.plan_depth().note());
        }
        ui.add_space(6.0);
        let hint = match self.plan.mode {
            plan::Mode::New => "What do you want to build?",
            plan::Mode::Feature => "Which feature should it get?",
            plan::Mode::Bug => "What goes wrong?",
            plan::Mode::Import => "A note for the agent (optional)",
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
        let import = self.plan.mode == plan::Mode::Import;
        let go = primary_button_enabled(
            ui,
            if import { "Import" } else { "Start planning" },
            import || !self.plan.idea.trim().is_empty(),
        );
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
            let cost = p.cost_line();
            if !cost.is_empty() {
                ui.label(
                    RichText::new(cost)
                        .text_style(theme::dense())
                        .color(t.text_secondary),
                );
            }
        });
        if let Some(f) = &p.finished {
            // Once cards have started, the panel is one line (the list needs the room).
            let started = p
                .cards
                .values()
                .any(|c| c.status != prism_core::cards::Status::NotStarted);
            theme_frame(&t.ok).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let body = |ui: &mut Ui| {
                    ui.label(format!(
                        "{} tickets. Saved: {}.",
                        f.tickets,
                        f.files.join(", ")
                    ));
                    help(ui, &plan::shown(&f.note));
                    if !f.reason.is_empty() {
                        help(ui, &plan::shown(&format!("Why it is done: {}", f.reason)));
                    }
                };
                if started {
                    egui::CollapsingHeader::new(
                        RichText::new(format!("Plan done · {} tickets", f.tickets))
                            .text_style(theme::label()),
                    )
                    .id_salt("plan_done_panel")
                    .default_open(false)
                    .show(ui, body);
                } else {
                    ui.label(RichText::new("Plan done").text_style(theme::label()));
                    body(ui);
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
        // The item being answered, as the chat above shows it.
        let focus = self
            .plan
            .focus_item
            .map(|(n, q)| (n, q || p.phase() == plan::Phase::Questions));
        let mut scrolled = false;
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
                            let on = Some(i) == last_agent
                                && matches!(focus, Some((n, false)) if n == id);
                            let (a, rect) = self.line_row(ui, t, l, live, on);
                            if on && self.plan.scroll_focus && !scrolled {
                                ui.scroll_to_rect(rect, Some(Align::Center));
                                scrolled = true;
                            }
                            if let Some(a) = a {
                                action = Some(a);
                            }
                        }
                    }
                    Block::Prose(s) => {
                        let f = if Some(i) == last_agent {
                            focus.filter(|(_, q)| *q).map(|(n, _)| n)
                        } else {
                            None
                        };
                        for l in s.lines() {
                            let hit =
                                f.is_some() && plan::questions_in(l).first().map(|q| q.n) == f;
                            if hit {
                                let r = egui::Frame::new()
                                    .fill(t.action_selected)
                                    .stroke(egui::Stroke::new(1.0, t.primary))
                                    .corner_radius(4)
                                    .inner_margin(egui::Margin::symmetric(6, 2))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(l).text_style(theme::dense()),
                                            )
                                            .wrap(),
                                        );
                                    })
                                    .response;
                                if self.plan.scroll_focus && !scrolled {
                                    ui.scroll_to_rect(r.rect, Some(Align::Center));
                                    scrolled = true;
                                }
                            } else {
                                ui.add(
                                    egui::Label::new(RichText::new(l).text_style(theme::dense()))
                                        .wrap(),
                                );
                            }
                        }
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
        if scrolled {
            self.plan.scroll_focus = false;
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
        focused: bool,
    ) -> (Option<(u32, State, String)>, egui::Rect) {
        let mut out = None;
        let busy = self.plan.is_busy();
        let tint = match (l.state, l.assumed) {
            (State::Open, true) => Some(&t.waiting),
            (State::Confirmed | State::Changed, _) => Some(&t.ok),
            _ => None,
        };
        let frame = match tint {
            _ if focused => egui::Frame::new()
                .fill(t.action_selected)
                .stroke(egui::Stroke::new(2.0, t.primary))
                .corner_radius(4)
                .inner_margin(egui::Margin::symmetric(8, 4)),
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
        let shown = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("{}.", l.id)).monospace().strong());
                ui.add(
                    egui::Label::new(
                        RichText::new(plan::shown(&l.text)).text_style(theme::dense()),
                    )
                    .wrap(),
                );
                match (l.state, l.assumed) {
                    (State::Open, true) => chip_icon(ui, None, "assumed", &t.waiting),
                    (State::Confirmed, _) => {
                        chip_icon(ui, Some(crate::icons::Icon::Check), "confirmed", &t.ok)
                    }
                    (State::Changed, _) => {
                        chip_icon(ui, Some(crate::icons::Icon::Edit), "changed", &t.ok)
                    }
                    (State::YourCall, _) => chip_icon(ui, None, "agent's call", &t.waiting),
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
                    let c = button_compact(ui, "Agent's call", on);
                    if named(c, &format!("Agent's call line {}", l.id)).clicked() {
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
        (out, shown.response.rect)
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
                                    (State::YourCall, _) => "agent's call",
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!(
                                            "{}. {} [{}]",
                                            l.id,
                                            plan::shown(&l.text),
                                            chip
                                        ))
                                        .text_style(theme::dense())
                                        .color(
                                            if l.settled() {
                                                t.text_secondary
                                            } else {
                                                t.text_primary
                                            },
                                        ),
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
        let ctx = ui.ctx().clone();
        let waiting = self.plan.pending.is_some();
        // Undo: the answer waits a few seconds before it goes.
        if let Some((text, at)) = self.plan.pending.clone() {
            let left = UNDO_SECS - at.elapsed().as_secs_f32();
            let mut undo = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                chip_icon(
                    ui,
                    Some(crate::icons::Icon::Running),
                    &format!("Sending in {} s", left.ceil().max(0.0) as u32),
                    &t.running,
                );
                undo |= button_compact(ui, "Undo", true).clicked();
                ui.label(
                    RichText::new("Undo puts your text back in the box (or press Ctrl+Z).")
                        .text_style(theme::dense())
                        .color(t.text_secondary),
                );
            });
            if undo {
                self.plan_undo();
            } else if left <= 0.0 {
                self.plan_send_pending();
                return;
            } else {
                ctx.request_repaint_after(Duration::from_millis(100));
                let _ = text;
            }
        }
        let open = self.plan.plan.as_ref().is_some_and(|p| {
            p.last_message_lines()
                .iter()
                .any(|i| p.lines.get(i).is_some_and(|l| l.state == State::Open))
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if open && button_compact(ui, "Confirm all open lines", !busy && !waiting).clicked() {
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
        let focused = ctx.memory(|m| m.has_focus(id)) && !busy && !waiting;
        // What the box says now: the number being answered, and what Tab would take.
        let (items, phase) = self
            .plan
            .plan
            .as_ref()
            .map_or((Vec::new(), plan::Phase::Questions), |p| {
                (p.items(), p.phase())
            });
        let line_open = |n: u32| {
            self.plan
                .plan
                .as_ref()
                .and_then(|p| p.lines.get(&n))
                .is_none_or(|l| l.state == State::Open)
        };
        let typed: HashSet<u32> = self
            .plan
            .input
            .lines()
            .filter_map(|l| {
                plan::typed_item(l)
                    .filter(|(_, q, _)| !*q)
                    .map(|(n, _, _)| n)
            })
            .collect();
        let next_open = |extra: Option<u32>| {
            items
                .iter()
                .find(|i| {
                    !typed.contains(&i.n) && Some(i.n) != extra && (!i.line || line_open(i.n))
                })
                .map(|i| i.n)
        };
        let cur: String = self
            .plan
            .input
            .rsplit('\n')
            .next()
            .unwrap_or("")
            .to_string();
        let cur_item = plan::typed_item(&cur);
        if let Some((n, q, _)) = cur_item {
            let now = Some((n, q));
            if self.plan.focus_item != now {
                self.plan.focus_item = now;
                self.plan.scroll_focus = true;
            }
        }
        if self.plan.manual_for.is_some() && cur_item.map(|(n, _, _)| n) != self.plan.manual_for {
            self.plan.manual_for = None;
        }
        use super::typeahead::{Key, Kind, Out};
        let sugg = if busy || waiting {
            None
        } else if cur.trim().is_empty() {
            next_open(None).map(Kind::Next)
        } else if matches!(cur_item, Some((n, _, "")) if self.plan.manual_for != Some(n)) {
            Some(Kind::Respond)
        } else {
            None
        };
        const CHOICES: [&str; 3] = ["Confirm", "Agent's call", "Manual"];
        self.plan
            .popup
            .sync(sugg.map(|k| (self.plan.input.len() - cur.len(), k)));
        // The item being answered, named beside the box.
        if let Some((n, q)) = self.plan.focus_item {
            let question = q || phase == plan::Phase::Questions;
            let found = items.iter().find(|i| i.n == n && i.line != question);
            ui.horizontal(|ui| match found {
                Some(i) => {
                    ui.label(
                        RichText::new(format!(
                            "Answering {} {n}",
                            if question { "question" } else { "line" }
                        ))
                        .text_style(theme::label())
                        .color(t.accent_fg),
                    );
                    ui.label(
                        RichText::new(short(&i.text, 90))
                            .text_style(theme::dense())
                            .color(t.text_secondary),
                    );
                }
                None => {
                    ui.label(
                        RichText::new(format!(
                            "There is no {} {n} in the last message",
                            if question { "question" } else { "line" }
                        ))
                        .text_style(theme::dense())
                        .color(t.text_secondary),
                    );
                }
            });
        }
        // The keys of the popup (drawn at the cursor, below the box).
        let mut take: Option<usize> = self.plan.click_take.take();
        let mut send = false;
        if self.plan.had_focus
            && !focused
            && !busy
            && !waiting
            && self.plan.popup.open()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            // egui drops the focus on Escape before anything else sees it: close the popup and
            // give the box its focus back.
            self.plan.popup.key(Key::Escape, false);
            self.plan.focus = true;
        }
        if focused {
            let shown = self.plan.popup.open();
            let eat = |k: egui::Key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
            if shown && eat(egui::Key::ArrowDown) {
                self.plan.popup.key(Key::Down, false);
            }
            if shown && eat(egui::Key::ArrowUp) {
                self.plan.popup.key(Key::Up, false);
            }
            // The box keeps Tab (lock_focus) so a suggestion can take it; with nothing to take,
            // Tab moves on as everywhere else.
            if eat(egui::Key::Tab) {
                match self.plan.popup.key(Key::Tab, false) {
                    Out::Accept(i) => take = Some(i),
                    _ => ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::Next)),
                }
            }
            let plain_enter = ctx.input(|i| {
                i.events.iter().any(|e| {
                    matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. }
                        if !modifiers.shift && !modifiers.ctrl && !modifiers.alt && !modifiers.command)
                })
            });
            if plain_enter && eat(egui::Key::Enter) {
                let empty = self.plan.input.trim().is_empty() && unsent;
                match self.plan.popup.key(Key::Enter, empty) {
                    Out::Accept(i) => take = Some(i),
                    Out::Send => send = true,
                    _ => {}
                }
            }
        }
        if let (Some(k), Some(sg)) = (take, sugg) {
            let head = &self.plan.input[..self.plan.input.len() - cur.len()];
            match sg {
                Kind::Next(n) => {
                    self.plan.input = format!("{head}{n}. ");
                }
                Kind::Respond => {
                    let n = cur_item.map_or(0, |(n, _, _)| n);
                    let q = cur_item.is_some_and(|(_, q, _)| q);
                    let prefix = if q { format!("Q{n}") } else { n.to_string() };
                    match k {
                        2 => {
                            self.plan.input = format!("{head}{prefix}. ");
                            self.plan.manual_for = Some(n);
                        }
                        _ => {
                            let mut line = format!("{head}{prefix}. {}", CHOICES[k]);
                            if let Some(m) = next_open(Some(n)) {
                                line.push_str(&format!("\n{m}. "));
                            }
                            self.plan.input = line;
                        }
                    }
                }
            }
            self.plan.popup.taken();
            self.plan.caret_end = true;
            self.plan.focus = true;
        }
        if focused {
            // Ctrl+Enter is a new line, like Shift+Enter.
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)) {
                let at = egui::TextEdit::load_state(&ctx, id)
                    .and_then(|s| s.cursor.char_range())
                    .map_or(self.plan.input.chars().count(), |r| r.primary.index.into());
                let byte = self
                    .plan
                    .input
                    .char_indices()
                    .nth(at)
                    .map_or(self.plan.input.len(), |(b, _)| b);
                self.plan.input.insert(byte, '\n');
                if let Some(mut st) = egui::TextEdit::load_state(&ctx, id) {
                    st.cursor.set_char_range(Some(egui::text::CCursorRange::one(
                        egui::text::CCursor::new(at + 1),
                    )));
                    st.store(&ctx, id);
                }
            }
        }
        // The box has a most height; longer text scrolls inside it.
        let mut shown = match &self.plan.pending {
            Some((t, _)) => t.clone(),
            None => String::new(),
        };
        let editing = self.plan.pending.is_none();
        let r = egui::ScrollArea::vertical()
            .id_salt("plan_input_scroll")
            .max_height(112.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let text: &mut String = if editing {
                    &mut self.plan.input
                } else {
                    &mut shown
                };
                egui::TextEdit::multiline(text)
                    .id(id)
                    .interactive(!busy && editing)
                    .hint_text(
                        "Type your answer. To answer one, start with its number: 4. your wording",
                    )
                    .font(theme::input())
                    .margin(egui::Margin::same(8))
                    .desired_rows(2)
                    .desired_width(f32::INFINITY)
                    .lock_focus(true)
                    .return_key(Some(egui::KeyboardShortcut::new(
                        egui::Modifiers::SHIFT,
                        egui::Key::Enter,
                    )))
                    .show(ui)
            })
            .inner;
        accessible_name(&ctx, &r.response, "Your answer");
        if r.response.changed() {
            // The suggestions and the focus read the new text next frame.
            ctx.request_repaint();
        }
        if std::mem::take(&mut self.plan.caret_end) {
            let mut st = r.state.clone();
            let n = self.plan.input.chars().count();
            st.cursor.set_char_range(Some(egui::text::CCursorRange::one(
                egui::text::CCursor::new(n),
            )));
            st.store(&ctx, id);
        }
        if self.plan.popup.open()
            && editing
            && !busy
            && (r.response.has_focus()
                || ctx.input(|i| i.pointer.any_down() || i.pointer.any_released()))
        {
            let at = r
                .cursor_range
                .map_or(egui::text::CCursor::new(0), |c| c.primary);
            let c = r
                .galley
                .pos_from_cursor(at)
                .translate(r.galley_pos.to_vec2());
            let labels: Vec<String> = match (sugg, self.plan.popup.len()) {
                (Some(Kind::Next(n)), _) => vec![format!("{n}.")],
                _ => CHOICES.iter().map(|c| c.to_string()).collect(),
            };
            let hint = if matches!(sugg, Some(Kind::Next(_))) {
                "next number"
            } else {
                ""
            };
            if let Some(i) = self.popup_list(&ctx, t, c, &labels, hint) {
                self.plan.click_take = Some(i);
                self.plan.focus = true;
                ctx.request_repaint();
            }
        }
        self.plan.had_focus = r.response.has_focus();
        if self.plan.focus && !busy && editing {
            r.response.request_focus();
            self.plan.focus = false;
        }
        ui.horizontal(|ui| {
            let can = !busy && editing && (!self.plan.input.trim().is_empty() || unsent);
            if primary_button_enabled(ui, "Send", can).clicked() {
                send = true;
            }
            ui.label(
                RichText::new(
                    "Enter sends. Shift+Enter or Ctrl+Enter adds a line. Tab takes the marked suggestion.",
                )
                .text_style(theme::dense())
                .color(t.text_secondary),
            );
        });
        if send && !busy {
            self.plan_submit();
        }
    }
}

impl App {
    /// The popup list at the text cursor: below its line, above it when there is no room below.
    /// Returns the entry the mouse clicked.
    fn popup_list(
        &self,
        ctx: &egui::Context,
        t: &Tokens,
        cursor: egui::Rect,
        labels: &[String],
        hint: &str,
    ) -> Option<usize> {
        const ROW: f32 = 24.0;
        // The height it had last frame (a guess for the first one).
        let hid = egui::Id::new("plan_type_ahead_h");
        let h = ctx
            .data(|d| d.get_temp::<f32>(hid))
            .unwrap_or(labels.len() as f32 * (ROW + 6.0) + 12.0);
        let screen = ctx.content_rect();
        let below = cursor.bottom() + 2.0 + h <= screen.bottom();
        let (pos, pivot) = if below {
            (
                egui::pos2(cursor.left(), cursor.bottom() + 2.0),
                egui::Align2::LEFT_TOP,
            )
        } else {
            (
                egui::pos2(cursor.left(), cursor.top() - 2.0),
                egui::Align2::LEFT_BOTTOM,
            )
        };
        let mut clicked = None;
        let shown = egui::Area::new(egui::Id::new("plan_type_ahead"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .pivot(pivot)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .inner_margin(egui::Margin::same(4))
                    .show(ui, |ui| {
                        ui.set_min_width(150.0);
                        for (i, l) in labels.iter().enumerate() {
                            let on = i == self.plan.popup.sel;
                            let text = if hint.is_empty() || i > 0 {
                                RichText::new(l).text_style(theme::label())
                            } else {
                                RichText::new(format!("{l}  {hint}")).text_style(theme::label())
                            };
                            let r = ui.add_sized(
                                [ui.available_width(), ROW],
                                egui::Button::selectable(on, text),
                            );
                            if named(r, &format!("Suggestion {l}")).clicked() {
                                clicked = Some(i);
                            }
                        }
                    });
            });
        ctx.data_mut(|d| d.insert_temp(hid, shown.response.rect.height()));
        let _ = t;
        clicked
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
