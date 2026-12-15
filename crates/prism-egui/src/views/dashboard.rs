//! The Dashboard, the app's home tab: one card per known workspace (local or remote), sorted
//! by `prism_core::dashboard` (needs you, failed, running, idle, done; newest first). Search,
//! filter chips with counts, and a source filter. Clicking a card opens the workspace.

use crate::app::{App, Main, Msg};
use crate::icons::{self, Icon};
use crate::status;
use crate::theme::{self, Tokens};
use crate::widgets::*;
use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use prism_core::dashboard::{self, Reason, State, Summary};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Filter {
    #[default]
    All,
    NeedsYou,
    Failed,
    Running,
    Held,
    Idle,
    NotFound,
}

impl Filter {
    const ALL: [Filter; 7] = [
        Filter::All,
        Filter::NeedsYou,
        Filter::Failed,
        Filter::Running,
        Filter::Held,
        Filter::Idle,
        Filter::NotFound,
    ];
    fn name(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::NeedsYou => "Needs you",
            Filter::Failed => "Failed",
            Filter::Running => "Running",
            Filter::Held => "Held",
            Filter::Idle => "Idle",
            Filter::NotFound => "Not found",
        }
    }
    fn matches(self, s: &Summary) -> bool {
        match self {
            Filter::All => true,
            Filter::NeedsYou => s.state == State::NeedsYou,
            Filter::Failed => s.state == State::Failed,
            Filter::Running => s.state == State::Running,
            Filter::Held => s.state == State::Held,
            Filter::Idle => matches!(s.state, State::Idle | State::Unknown),
            Filter::NotFound => s.state == State::Missing,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Source {
    #[default]
    Both,
    Local,
    Remote,
}

/// What a card says besides the status: the model the project's chat last ran on, and how far its
/// build has got. Both are read from files the project already keeps; nothing is kept for this.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CardFacts {
    /// The model in people's words ("Haiku 4.5").
    pub model: Option<String>,
    /// Cards done and cards in the build, once the project has a build list.
    pub cards: Option<(usize, usize)>,
}

/// The facts of each local project, by (host, path).
pub type Facts = std::collections::HashMap<(Option<String>, String), CardFacts>;

/// A card's name, model and cards done of the build.
pub type FactRow = (String, Option<String>, Option<(usize, usize)>);

fn facts_of(path: &str) -> CardFacts {
    use prism_core::workspace::Workspace;
    let ws = Workspace::at(path);
    let model = prism_core::stats::history(&ws, None)
        .ok()
        .and_then(|h| h.records.last().map(|r| r.model.clone()))
        .filter(|m| !m.is_empty())
        .map(|m| prism_core::words::model_version_name(&m));
    let cards = prism_core::plan::Plan::all(&ws)
        .into_iter()
        .next()
        .and_then(|p| {
            let order = p.build_order();
            let done = order
                .iter()
                .filter(|t| p.card(&t.id).status == prism_core::cards::Status::Done)
                .count();
            (!order.is_empty()).then_some((done, order.len()))
        });
    CardFacts { model, cards }
}

#[derive(Default)]
pub struct DashState {
    facts: Facts,
    pub(crate) dirty: bool,
    list: Option<Vec<Summary>>,
    inflight: bool,
    last: Option<Instant>,
    pub(crate) query: String,
    pub(crate) filter: Filter,
    pub(crate) source: Source,
    /// The cards the last frame painted, in order: (name, state word).
    pub(crate) painted: Vec<(String, String)>,
}

impl DashState {
    pub(crate) fn on_list(&mut self, list: Vec<Summary>, facts: Facts) {
        self.list = Some(list);
        self.facts = facts;
        self.inflight = false;
        self.last = Some(Instant::now());
    }
    /// Tests only: drop the list once nothing is in flight, so the next frame lists again.
    #[cfg(test)]
    pub(crate) fn forget_list(&mut self) -> bool {
        if self.inflight {
            return false;
        }
        self.list = None;
        true
    }
    /// Tests only: a list has arrived.
    #[cfg(test)]
    pub(crate) fn has_list(&self) -> bool {
        self.list.is_some()
    }
    /// The projects as last listed (empty until the first answer).
    pub(crate) fn summaries(&self) -> &[Summary] {
        self.list.as_deref().unwrap_or(&[])
    }
    fn visible(&self) -> Vec<&Summary> {
        let q = self.query.to_lowercase();
        self.list
            .iter()
            .flatten()
            .filter(|s| self.filter.matches(s))
            .filter(|s| match self.source {
                Source::Both => true,
                Source::Local => s.host.is_none(),
                Source::Remote => s.host.is_some(),
            })
            .filter(|s| {
                q.is_empty()
                    || s.name.to_lowercase().contains(&q)
                    || s.path.to_lowercase().contains(&q)
            })
            .collect()
    }
    fn count(&self, f: Filter) -> usize {
        self.list.iter().flatten().filter(|s| f.matches(s)).count()
    }
}

/// What a card's "..." menu or click asked for.
enum Pick {
    Open(Summary),
    Runs(Summary),
    CopyPath(Summary),
    Forget(Summary),
    /// A project whose folder is gone: off the list at once, nothing on disk is touched.
    Remove(Summary),
}

impl App {
    /// What the card of each project says besides its state, as last listed: (name, model, cards
    /// done, cards in the build). Tests only.
    pub fn dashboard_facts(&self) -> Vec<FactRow> {
        self.dash
            .summaries()
            .iter()
            .map(|s| {
                let f = self
                    .dash
                    .facts
                    .get(&(s.host.clone(), s.path.clone()))
                    .cloned()
                    .unwrap_or_default();
                (s.name.clone(), f.model, f.cards)
            })
            .collect()
    }

    /// The cards on the Dashboard as last painted: (name, state word), in order.
    pub fn dashboard_cards(&self) -> Vec<(String, String)> {
        self.dash.painted.clone()
    }

    fn refresh_dashboard(&mut self, ctx: &egui::Context) {
        let stale = self
            .dash
            .last
            .is_none_or(|l| l.elapsed() > Duration::from_secs(5));
        if (self.dash.dirty || stale) && !self.dash.inflight {
            self.spawn_dashboard();
        }
        // The cards show relative times and progress from other processes. The
        // welcome screen has neither; input or a workspace event wakes it.
        if self.dash.list.as_ref().is_some_and(|list| !list.is_empty()) {
            ctx.request_repaint_after(Duration::from_secs(5));
        }
    }

    /// The sidebar's other projects need the list once, without the Dashboard's refresh timer.
    pub(crate) fn load_dashboard_once(&mut self) {
        if self.dash.list.is_none() && !self.dash.inflight {
            self.spawn_dashboard();
        }
    }

    fn spawn_dashboard(&mut self) {
        {
            self.dash.dirty = false;
            self.dash.inflight = true;
            let (registry, signed_in, bus) = (
                self.cfg.registry.clone(),
                self.signed_in().filter(|_| self.claude_active()),
                self.bus.clone(),
            );
            // The open remote workspace answers over its own connection; while that is down its
            // card says Reconnect, like any host nobody can ask.
            let open_remote = self
                .api()
                .filter(|a| a.is_remote() && a.link() == prism_core::api::LinkState::Up);
            std::thread::spawn(move || {
                let cx = dashboard::Context {
                    signed_in,
                    ..dashboard::Context::default()
                };
                let mut list = dashboard::list_with(&registry.list(), &cx);
                if let Some(api) = open_remote {
                    if let Ok(mine) = api.status() {
                        if let Some(slot) = list
                            .iter_mut()
                            .find(|s| s.host == mine.host && s.path == mine.path)
                        {
                            let opened = slot.last_opened;
                            *slot = mine;
                            slot.last_opened = opened;
                        }
                        list = dashboard::sort(list);
                    }
                }
                let facts = list
                    .iter()
                    .filter(|s| s.host.is_none() && s.state != State::Missing)
                    .map(|s| ((None, s.path.clone()), facts_of(&s.path)))
                    .collect();
                bus.send(Msg::Dashboard(list, facts));
            });
        }
    }

    pub(crate) fn dashboard_view(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.refresh_dashboard(&ctx);
        let t = *theme::current(&ctx);
        let known = self.dash.list.as_ref().map_or(0, Vec::len);
        // Nothing known yet: the welcome empty state (3.8).
        if self.dash.list.is_some() && known == 0 {
            ui.add_space(ui.available_height() * 0.22);
            let open = empty_state(
                ui,
                Icon::FolderOpen,
                "Open a project",
                "Pick the folder that holds your work. Prism adds a hidden .prism folder and changes nothing else.",
                Some("Open project…"),
            );
            if open {
                self.pick_folder();
            }
            let mut connect = false;
            ui.vertical_centered(|ui| {
                connect = quiet_button(ui, "Connect to a computer…").clicked();
            });
            if connect {
                self.open_connect_dialog();
            }
            self.recent_list(ui, &t);
            self.dash.painted.clear();
            return;
        }
        if self.dash.list.is_none() {
            skeleton_cards(ui, &t);
            self.dash.painted.clear();
            return;
        }
        // Search, the filter chips and where wrap inside the room left of Connect, which keeps
        // the far end of the first line: the two never overlap, however narrow the window.
        let mut connect = false;
        let width_id = egui::Id::new("dash-connect-width");
        let connect_w: f32 = ui.data(|d| d.get_temp(width_id)).unwrap_or(190.0);
        let left_w = (ui.available_width() - connect_w - 6.0).max(160.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.allocate_ui_with_layout(
                egui::vec2(left_w, 0.0),
                egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                |ui| {
                    ui.set_width(left_w);
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut self.dash.query)
                            .hint_text("Search projects")
                            .font(theme::input())
                            .margin(egui::Margin::symmetric(8, 4))
                            .min_size(egui::vec2(0.0, 28.0))
                            .desired_width(220.0),
                    );
                    accessible_name(ui.ctx(), &r, "Search projects");
                    if !self.dash.query.trim().is_empty() {
                        let shown = self.dash.visible().len();
                        let all = self.dash.list.as_ref().map_or(0, Vec::len);
                        ui.label(
                            RichText::new(format!("{shown} of {all}"))
                                .size(12.0)
                                .color(t.text_secondary),
                        );
                    }
                    for f in Filter::ALL {
                        // "Not found" shows only when something is not found (or is the open filter).
                        if matches!(f, Filter::NotFound | Filter::Held) && self.dash.count(f) == 0 {
                            if self.dash.filter == f {
                                self.dash.filter = Filter::All;
                            }
                            continue;
                        }
                        if filter_chip(ui, f, self.dash.count(f), self.dash.filter == f, &t) {
                            self.dash.filter = f;
                        }
                    }
                    // D-04: "where" matters only once a project on another computer is known.
                    let remote = self.dash.list.iter().flatten().any(|s| s.host.is_some());
                    if !remote {
                        self.dash.source = Source::Both;
                    } else {
                        let all = [
                            (Source::Both, "Here and on other computers"),
                            (Source::Local, "On this computer"),
                            (Source::Remote, "On other computers"),
                        ];
                        let label = all
                            .iter()
                            .find(|a| a.0 == self.dash.source)
                            .map_or("", |a| a.1);
                        let r = dropdown(ui, None, label, "Source filter", false);
                        egui::Popup::menu(&r).show(|ui| {
                            for (s, l) in all {
                                let icon = (s == self.dash.source).then_some(Icon::Check);
                                if menu_item(ui, icon, l, true).clicked() {
                                    self.dash.source = s;
                                    ui.close();
                                }
                            }
                        });
                    }
                },
            );
            let room = egui::vec2(ui.available_width(), 28.0);
            ui.allocate_ui_with_layout(
                room,
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    let r = button_compact(ui, "Connect to a computer…", true);
                    if (r.rect.width() - connect_w).abs() > 0.5 {
                        ui.data_mut(|d| d.insert_temp(width_id, r.rect.width()));
                        ui.ctx().request_repaint();
                    }
                    if r.clicked() {
                        connect = true;
                    }
                },
            );
        });
        if connect {
            self.open_connect_dialog();
        }
        ui.add_space(4.0);
        let visible: Vec<Summary> = self.dash.visible().into_iter().cloned().collect();
        self.dash.painted = visible
            .iter()
            .map(|s| (s.name.clone(), status::state_word(s.state).to_string()))
            .collect();
        if visible.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("No projects match. Change the search or the filter.")
                        .size(13.0)
                        .color(t.text_secondary),
                );
            });
            return;
        }
        let now = prism_core::detached::now();
        // The project that is open now, as a card names it (host, path).
        let open_key = self.api().map(|a| (a.host(), a.path()));
        // Names that more than one listed project has: those cards show their folder.
        let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for s in self.dash.list.iter().flatten() {
            *seen.entry(s.name.as_str()).or_default() += 1;
        }
        let clashes: std::collections::HashSet<String> = seen
            .into_iter()
            .filter(|(_, n)| *n > 1)
            .map(|(k, _)| k.to_string())
            .collect();
        let mut pick: Option<Pick> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let w = ui.available_width();
                let cols = (((w + 8.0) / 328.0).floor() as usize).max(1);
                let cw = ((w - 8.0 * (cols as f32 - 1.0)) / cols as f32).floor();
                for chunk in visible.chunks(cols) {
                    // One height per row: the tallest card's (D-03: no dead gap inside).
                    let h = chunk
                        .iter()
                        .map(|s| {
                            let f = self
                                .dash
                                .facts
                                .get(&(s.host.clone(), s.path.clone()))
                                .cloned()
                                .unwrap_or_default();
                            card_height(ui, s, &f, cw, &t)
                        })
                        .fold(0.0, f32::max);
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        for s in chunk {
                            let look = CardLook {
                                facts: self
                                    .dash
                                    .facts
                                    .get(&(s.host.clone(), s.path.clone()))
                                    .cloned()
                                    .unwrap_or_default(),
                                size: egui::vec2(cw, h),
                                now,
                                open_now: open_key == Some((s.host.clone(), s.path.clone())),
                                clash: clashes.contains(&s.name),
                            };
                            if let Some(p) = workspace_card(ui, s, &look, &t) {
                                pick = Some(p);
                            }
                        }
                    });
                    ui.add_space(4.0);
                }
            });
        match pick {
            Some(Pick::Open(s)) => self.open_summary(&s),
            Some(Pick::Runs(s)) => {
                self.open_summary(&s);
                if self.ws.is_some() {
                    self.show_main(Main::Runs);
                }
            }
            Some(Pick::CopyPath(s)) => {
                ctx.copy_text(s.path.clone());
                self.toast("Path copied");
            }
            Some(Pick::Remove(s)) => {
                let _ = self.cfg.registry.forget(&s.path);
                self.dash.dirty = true;
                self.toast("Removed from the list");
            }
            Some(Pick::Forget(s)) => {
                self.forget_confirm = Some(if let Some(h) = &s.host {
                    prism_core::registry::spec(h, &s.path)
                } else {
                    s.path.clone()
                })
            }
            None => {}
        }
    }

    fn recent_list(&mut self, ui: &mut Ui, t: &Tokens) {
        let recent: Vec<_> = self
            .settings
            .recent
            .iter()
            .filter(|p| p.is_dir())
            .cloned()
            .collect();
        if recent.is_empty() {
            return;
        }
        ui.add_space(16.0);
        // W-03: rows, not centred text: a folder icon, the name, where it is (home as ~).
        let w = ui.available_width().min(440.0);
        let x = ui.max_rect().center().x - w / 2.0;
        let caption = ui
            .allocate_exact_size(egui::vec2(ui.available_width(), 20.0), Sense::hover())
            .0;
        ui.painter().text(
            Pos2::new(x + 8.0, caption.center().y),
            Align2::LEFT_CENTER,
            "Recent",
            FontId::new(12.0, egui::FontFamily::Proportional),
            t.text_secondary,
        );
        for p in recent {
            let name = crate::fmt::folder_name(&p);
            let (row, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), Sense::hover());
            let rect = Rect::from_min_size(Pos2::new(x, row.min.y), egui::vec2(w, 28.0));
            let r = ui.interact(rect, ui.id().with(("recent", &p)), Sense::click());
            if r.hovered() {
                ui.painter().rect_filled(rect, 4, t.action_hover);
            }
            icons::paint(
                ui,
                Icon::FolderOpen,
                Rect::from_center_size(
                    Pos2::new(rect.min.x + 16.0, rect.center().y),
                    Vec2::splat(16.0),
                ),
                t.text_secondary,
            );
            let ng = ui.painter().layout_no_wrap(
                name.clone(),
                FontId::new(13.0, egui::FontFamily::Proportional),
                t.text_primary,
            );
            let nw = ng.size().x;
            ui.painter().galley(
                Pos2::new(rect.min.x + 32.0, rect.center().y - ng.size().y / 2.0),
                ng,
                t.text_primary,
            );
            let pg = text_rows(
                ui,
                &crate::fmt::home_path(&p),
                FontId::new(12.0, egui::FontFamily::Proportional),
                t.text_secondary,
                (w - 32.0 - nw - 20.0).max(40.0),
                1,
            );
            ui.painter().galley(
                Pos2::new(
                    rect.min.x + 32.0 + nw + 12.0,
                    rect.center().y - pg.size().y / 2.0,
                ),
                pg,
                t.text_secondary,
            );
            let nm = format!("Open recent project {name}");
            r.widget_info(move || {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, nm.clone())
            });
            if r.clicked() {
                self.open_workspace(&p);
            }
        }
    }

    fn open_summary(&mut self, s: &Summary) {
        if let Some(host) = &s.host {
            let is_open = self
                .api()
                .is_some_and(|a| a.host().as_deref() == Some(host) && a.path() == s.path);
            if is_open {
                self.show_main(Main::Chat);
            } else {
                self.connect = Some(crate::views::connect::ConnectState {
                    host: host.clone(),
                    path: s.path.clone(),
                    ..Default::default()
                });
                self.connect_now();
            }
            return;
        }
        let p = std::path::PathBuf::from(&s.path);
        if p.is_dir() {
            self.open_workspace(&p);
            // A run waiting for a choice is answered on Runs.
            if s.needs_you_reason == Some(prism_core::dashboard::Reason::Choose) {
                self.show_main(Main::Runs);
            } else {
                self.show_main(Main::Chat);
            }
        } else {
            self.toast("Folder not found. Remove it from the list, or plug the drive back in.");
        }
    }
}

/// A filter chip (D-04): 28 high, its count; a count above zero in the state's colour, zero dim.
fn filter_chip(ui: &mut Ui, f: Filter, n: usize, on: bool, t: &Tokens) -> bool {
    let sc = match f {
        Filter::NeedsYou | Filter::Failed if n > 0 => Some(t.error),
        Filter::Running if n > 0 => Some(t.running),
        Filter::Held if n > 0 => Some(t.usage),
        _ => None,
    };
    let ink = match sc {
        Some(c) => c.fg,
        None if n == 0 && !on => t.text_disabled,
        None => t.text_primary,
    };
    let font = if on {
        crate::fonts::semibold()
    } else {
        egui::FontFamily::Proportional
    };
    let g = ui
        .painter()
        .layout_no_wrap(format!("{} {n}", f.name()), FontId::new(13.0, font), ink);
    let (rect, r) = ui.allocate_exact_size(egui::vec2(g.size().x + 20.0, 28.0), Sense::click());
    let fill = match sc {
        Some(c) => c.bg,
        None if on => t.action_selected,
        None if r.hovered() => t.action_hover,
        None => Color32::TRANSPARENT,
    };
    let edge = if on { t.accent_fg } else { t.border_hairline };
    ui.painter().rect(
        rect,
        14,
        fill,
        Stroke::new(if on { 1.5 } else { 1.0 }, edge),
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(
        Pos2::new(rect.min.x + 10.0, rect.center().y - g.size().y / 2.0),
        g,
        ink,
    );
    let name = format!("Filter {}", f.name());
    r.widget_info(move || {
        egui::WidgetInfo::selected(egui::WidgetType::Button, true, on, name.clone())
    });
    r.clicked()
}

fn skeleton_cards(ui: &mut Ui, t: &Tokens) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        for _ in 0..3 {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(320.0, 150.0), Sense::hover());
            ui.painter().rect_filled(rect, 6, t.surface_sunken);
        }
    });
}

fn state_colors(t: &Tokens, s: &Summary) -> crate::theme::StatusColors {
    match s.state {
        State::Unknown | State::Missing => t.waiting,
        _ => status::dash_colors(t, s.colour),
    }
}

/// What a card needs besides its project.
struct CardLook {
    facts: CardFacts,
    size: Vec2,
    now: u64,
    /// This project is the one open in the window.
    open_now: bool,
    /// Another listed project has the same name: show the folder to tell them apart.
    clash: bool,
}

/// Where a project lives, as a person writes it: the folder with `~` for home.
fn folder_words(s: &Summary) -> String {
    let dir = crate::fmt::home_path(std::path::Path::new(&s.path));
    match &s.host {
        Some(h) => format!("{h}: {dir}"),
        None => dir,
    }
}

/// The sentence under a card's state, when there is one to say (N-02: no backticks).
fn card_text(s: &Summary) -> String {
    match s.state {
        State::Missing => String::new(),
        State::Unknown | State::NeedsYou | State::Running if s.detail.is_some() => {
            s.detail.as_deref().unwrap_or("").replace('`', "")
        }
        State::NeedsYou if s.needs_you_reason == Some(Reason::SignIn) => {
            "Claude needs you to sign in".to_string()
        }
        _ => String::new(),
    }
}

fn card_text_galley(ui: &Ui, s: &Summary, width: f32, t: &Tokens) -> std::sync::Arc<egui::Galley> {
    text_rows(
        ui,
        &card_text(s),
        FontId::new(13.0, egui::FontFamily::Proportional),
        t.text_primary,
        width - 30.0,
        3,
    )
}

/// As tall as its content: name, where, state, the sentence (if any), context (if measured),
/// footer.
fn card_height(ui: &Ui, s: &Summary, f: &CardFacts, width: f32, t: &Tokens) -> f32 {
    let text = if card_text(s).is_empty() {
        0.0
    } else {
        card_text_galley(ui, s, width, t).size().y + 4.0
    };
    let context = if s.context_pct.is_some() { 26.0 } else { 0.0 };
    let model = if f.model.is_some() { 18.0 } else { 0.0 };
    let cards = if f.cards.is_some() { 26.0 } else { 0.0 };
    12.0 + 20.0 + 18.0 + 22.0 + text + model + cards + context + 6.0 + 24.0 + 10.0
}

/// One project card (D-02, D-03, D-05): a 3 px edge in the state colour, name, where it is in
/// plain words, state, the reason when it needs someone, context once measured, and a footer
/// with cost today, last activity and the one action. A click opens the project; the "…" button
/// and a right-click open the same menu.
fn workspace_card(ui: &mut Ui, s: &Summary, look: &CardLook, t: &Tokens) -> Option<Pick> {
    let needs = s.state == State::NeedsYou;
    let sc = state_colors(t, s);
    let (rect, resp) = ui.allocate_exact_size(look.size, Sense::click());
    let hover = resp.hovered();
    let p = ui.painter();
    let fill = if needs { t.error.bg } else { t.surface_raised };
    let stroke = if needs {
        Stroke::new(1.0, t.error.border)
    } else {
        Stroke::new(
            1.0,
            if hover {
                t.border_strong
            } else {
                t.border_hairline
            },
        )
    };
    p.add(
        (if hover { t.shadow_popup } else { t.shadow_card })
            .as_shape(rect, egui::CornerRadius::same(theme::RADIUS_CARD)),
    );
    p.rect(
        rect,
        theme::RADIUS_CARD,
        fill,
        stroke,
        egui::StrokeKind::Inside,
    );
    let edge = if needs { t.error.solid } else { sc.solid };
    p.rect_filled(
        Rect::from_min_max(rect.min, Pos2::new(rect.min.x + 3.0, rect.max.y)),
        egui::CornerRadius {
            nw: theme::RADIUS_CARD,
            sw: theme::RADIUS_CARD,
            ne: 0,
            se: 0,
        },
        edge,
    );
    let left = rect.min.x + 12.0 + 3.0;
    let right = rect.max.x - 12.0;
    let mut y = rect.min.y + 12.0;
    // The "…" button (28 px to hit) and the attention badge sit top right.
    let more = Rect::from_min_size(
        Pos2::new(rect.max.x - 6.0 - 28.0, rect.min.y + 6.0),
        Vec2::splat(28.0),
    );
    let mut badge_w = 0.0;
    if needs {
        if let Some(r) = s.needs_you_reason {
            let word = status::reason_word(r);
            let g = ui.painter().layout_no_wrap(
                word.to_string(),
                FontId::new(12.0, crate::fonts::semibold()),
                t.error.on_solid,
            );
            badge_w = 8.0 + 14.0 + 4.0 + g.size().x + 8.0;
            let brect = Rect::from_min_size(
                Pos2::new(more.min.x - 4.0 - badge_w, rect.min.y + 9.0),
                egui::vec2(badge_w, 22.0),
            );
            ui.painter().rect_filled(brect, 255, t.error.solid);
            icons::paint(
                ui,
                status::reason_icon(r),
                Rect::from_center_size(
                    Pos2::new(brect.min.x + 15.0, brect.center().y),
                    Vec2::splat(14.0),
                ),
                t.error.on_solid,
            );
            ui.painter().galley(
                Pos2::new(
                    brect.min.x + 8.0 + 14.0 + 4.0,
                    brect.center().y - g.size().y / 2.0,
                ),
                g,
                t.error.on_solid,
            );
            badge_w += 4.0;
        }
    }
    // Name, then where it lives in plain words (the path is in the tooltip and the menu).
    let name_w = (right - left - 28.0 - badge_w).max(40.0);
    let name = text_rows(
        ui,
        &s.name,
        FontId::new(14.0, crate::fonts::semibold()),
        t.text_primary,
        name_w,
        1,
    );
    ui.painter()
        .galley(Pos2::new(left, y), name, t.text_primary);
    y += 20.0;
    let place = match &s.host {
        _ if look.clash => folder_words(s),
        Some(h) => format!("On {h}"),
        None => "On this computer".to_string(),
    };
    ui.painter().text(
        Pos2::new(left, y),
        Align2::LEFT_TOP,
        place,
        FontId::new(12.0, egui::FontFamily::Proportional),
        t.text_secondary,
    );
    y += 18.0;
    // State line.
    let word = status::state_word(s.state);
    let word = if s.state == State::Unknown
        && s.detail
            .as_deref()
            .is_some_and(|d| d.contains("not set up"))
    {
        "Not set up"
    } else {
        word
    };
    let ic_c = if needs { t.error.fg } else { sc.fg };
    icons::paint(
        ui,
        status::state_icon(s.state),
        Rect::from_min_size(Pos2::new(left, y), Vec2::splat(16.0)),
        ic_c,
    );
    ui.painter().text(
        Pos2::new(left + 22.0, y + 8.0),
        Align2::LEFT_CENTER,
        word,
        FontId::new(13.0, crate::fonts::semibold()),
        ic_c,
    );
    y += 22.0;
    if !card_text(s).is_empty() {
        let ng = card_text_galley(ui, s, look.size.x, t);
        let nh = ng.size().y;
        ui.painter().galley(Pos2::new(left, y), ng, t.text_primary);
        y += nh + 4.0;
    }
    // The model the chat last ran on, and how far the build has got (HS-32).
    if let Some(m) = &look.facts.model {
        ui.painter().text(
            Pos2::new(left, y),
            Align2::LEFT_TOP,
            format!("Model {m}"),
            FontId::new(12.0, egui::FontFamily::Proportional),
            t.text_secondary,
        );
        y += 18.0;
    }
    if let Some((done, of)) = look.facts.cards {
        ui.painter().text(
            Pos2::new(left, y),
            Align2::LEFT_TOP,
            format!("Cards {done} of {of} done"),
            FontId::new(12.0, egui::FontFamily::Proportional),
            t.text_secondary,
        );
        bar_at(
            ui,
            Rect::from_min_size(Pos2::new(left, y + 17.0), egui::vec2(right - left, 4.0)),
            done as f32 / of as f32,
            sc.solid,
            t,
        );
        y += 26.0;
    }
    // Context, only once it has been measured.
    if let Some(p) = s.context_pct {
        ui.painter().text(
            Pos2::new(left, y),
            Align2::LEFT_TOP,
            format!("Context {p}%"),
            FontId::new(12.0, egui::FontFamily::Proportional),
            t.text_secondary,
        );
        bar_at(
            ui,
            Rect::from_min_size(Pos2::new(left, y + 17.0), egui::vec2(right - left, 4.0)),
            f32::from(p) / 100.0,
            context_colour(t, f64::from(p)),
            t,
        );
    }
    // Footer: cost today and last activity on the left, the one action on the right.
    let fy = rect.max.y - 10.0;
    let when = s
        .last_activity
        .as_deref()
        .and_then(crate::fmt::unix_from_iso)
        .map_or_else(
            || {
                if crate::fmt::is_real_time(s.last_opened) {
                    format!("opened {}", crate::fmt::ago(look.now, s.last_opened))
                } else {
                    "not opened yet".to_string()
                }
            },
            |u| crate::fmt::ago(look.now, u),
        );
    ui.painter().text(
        Pos2::new(left, fy - 12.0),
        Align2::LEFT_CENTER,
        format!("{} today · {when}", crate::fmt::usd(s.cost_today_usd)),
        FontId::new(12.0, egui::FontFamily::Proportional),
        t.text_secondary,
    );
    // The button says what it does (N-02); the project already on screen says so instead.
    let missing = s.state == State::Missing;
    let (action, tag) = match s.needs_you_reason {
        _ if missing => ("Remove", false),
        Some(Reason::Choose) => ("Choose next step", false),
        Some(Reason::SignIn) => ("Sign in", false),
        Some(Reason::ConnectionLost) => ("Reconnect", false),
        None if look.open_now => ("Open now", true),
        None => ("Open", false),
    };
    let ink = if tag { t.text_secondary } else { t.accent_fg };
    let og = ui.painter().layout_no_wrap(
        action.to_string(),
        FontId::new(12.0, crate::fonts::semibold()),
        ink,
    );
    let open_rect = Rect::from_min_size(
        Pos2::new(right - og.size().x - 16.0, fy - 24.0),
        egui::vec2(og.size().x + 16.0, 24.0),
    );
    if !tag {
        ui.painter().rect(
            open_rect,
            4,
            Color32::TRANSPARENT,
            Stroke::new(1.0, t.border_control),
            egui::StrokeKind::Inside,
        );
    }
    ui.painter().galley(
        Pos2::new(
            open_rect.min.x + 8.0,
            open_rect.center().y - og.size().y / 2.0,
        ),
        og,
        ink,
    );
    // The "…" button.
    let mid = ui.id().with(("card-more", &s.path, &s.host));
    let mr = ui.interact(more, mid, Sense::click());
    if mr.hovered() {
        ui.painter().rect_filled(more, 4, t.action_hover);
    }
    icons::paint(
        ui,
        Icon::MoreHoriz,
        Rect::from_center_size(more.center(), Vec2::splat(16.0)),
        t.text_secondary,
    );
    let mname = format!("More actions for {}", s.name);
    mr.widget_info(move || {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, mname.clone())
    });
    let mut pick = None;
    if missing {
        let rr = ui.interact(
            open_rect,
            ui.id().with(("card-remove", &s.path)),
            Sense::click(),
        );
        let rname = format!("Remove {} from the list", s.name);
        rr.widget_info(move || {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, rname.clone())
        });
        if rr.clicked() {
            pick = Some(Pick::Remove(s.clone()));
        }
    }
    let mut menu = |ui: &mut Ui| {
        for (icon, label, p) in [
            (
                Icon::Close,
                "Remove from the list".to_string(),
                Pick::Remove(s.clone()),
            ),
            (
                Icon::FolderOpen,
                format!("Open {}", s.name),
                Pick::Open(s.clone()),
            ),
            (
                Icon::Runs,
                "Open its runs".to_string(),
                Pick::Runs(s.clone()),
            ),
            (
                Icon::File,
                "Copy path".to_string(),
                Pick::CopyPath(s.clone()),
            ),
            (
                Icon::Close,
                format!("Forget {}", s.name),
                Pick::Forget(s.clone()),
            ),
        ] {
            // Runs are read from a folder on this computer.
            if matches!(p, Pick::Runs(_)) && s.host.is_some() {
                continue;
            }
            // A missing folder can be neither opened nor read: only copy its path or remove it.
            let remove = matches!(p, Pick::Remove(_));
            if missing != remove && !matches!(p, Pick::CopyPath(_)) {
                continue;
            }
            if menu_item(ui, Some(icon), &label, true).clicked() {
                pick = Some(p);
                ui.close();
            }
        }
    };
    egui::Popup::menu(&mr).show(&mut menu);
    egui::Popup::context_menu(&resp).show(&mut menu);
    let who = if look.clash {
        format!("{} ({})", s.name, folder_words(s))
    } else {
        s.name.clone()
    };
    let mut cname = match s.needs_you_reason.filter(|_| needs) {
        Some(r) => format!("Open project {}, {}, {}", who, word, status::reason_word(r)),
        None => format!("Open project {}, {}", who, word),
    };
    if let Some(m) = &look.facts.model {
        cname.push_str(&format!(", Model {m}"));
    }
    if let Some((done, of)) = look.facts.cards {
        cname.push_str(&format!(", Cards {done} of {of} done"));
    }
    resp.widget_info(move || {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, cname.clone())
    });
    if pick.is_none() && resp.clicked() && !mr.hovered() && !ui.rect_contains_pointer(open_rect) {
        pick = Some(Pick::Open(s.clone()));
    }
    // Where it is, in full, on hover.
    let _ = resp.on_hover_text(match &s.host {
        Some(h) => prism_core::registry::spec(h, &s.path),
        None => s.path.clone(),
    });
    pick
}

fn bar_at(ui: &Ui, rect: Rect, frac: f32, fill: Color32, t: &Tokens) {
    let r = (rect.height() / 2.0) as u8;
    ui.painter().rect_filled(rect, r, t.surface_sunken);
    if frac > 0.0 {
        let w = (rect.width() * frac.clamp(0.0, 1.0)).max(rect.height());
        ui.painter().rect_filled(
            Rect::from_min_size(rect.min, egui::vec2(w, rect.height())),
            r,
            fill,
        );
    }
}
