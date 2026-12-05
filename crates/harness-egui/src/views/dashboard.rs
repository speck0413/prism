//! The Dashboard, the app's home tab: one card per known workspace (local or remote), sorted
//! by `harness_core::dashboard` (needs you, failed, running, idle, done; newest first). Search,
//! filter chips with counts, and a source filter. Clicking a card opens the workspace.

use crate::app::{App, Main, Msg};
use crate::icons::{self, Icon};
use crate::status;
use crate::theme::{self, Tokens, Width};
use crate::widgets::*;
use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use harness_core::dashboard::{self, Colour, State, Summary};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Filter {
    #[default]
    All,
    NeedsYou,
    Failed,
    Running,
    Idle,
    Done,
}

impl Filter {
    const ALL: [Filter; 6] = [
        Filter::All,
        Filter::NeedsYou,
        Filter::Failed,
        Filter::Running,
        Filter::Idle,
        Filter::Done,
    ];
    fn name(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::NeedsYou => "Needs you",
            Filter::Failed => "Failed",
            Filter::Running => "Running",
            Filter::Idle => "Idle",
            Filter::Done => "Done",
        }
    }
    fn matches(self, s: &Summary) -> bool {
        match self {
            Filter::All => true,
            Filter::NeedsYou => s.state == State::NeedsYou,
            Filter::Failed => s.state == State::Failed,
            Filter::Running => s.state == State::Running,
            Filter::Idle => matches!(s.state, State::Idle | State::Unknown),
            Filter::Done => s.state == State::Done,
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

#[derive(Default)]
pub struct DashState {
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
    pub(crate) fn on_list(&mut self, list: Vec<Summary>) {
        self.list = Some(list);
        self.inflight = false;
        self.last = Some(Instant::now());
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
    Forget(Summary),
}

impl App {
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
            self.dash.dirty = false;
            self.dash.inflight = true;
            let (registry, signed_in, bus) = (
                self.cfg.registry.clone(),
                self.signed_in(),
                self.bus.clone(),
            );
            // The open remote workspace answers over its own connection; while that is down its
            // card says Reconnect, like any host nobody can ask.
            let open_remote = self
                .api()
                .filter(|a| a.is_remote() && a.link() == harness_core::api::LinkState::Up);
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
                bus.send(Msg::Dashboard(list));
            });
        }
        ctx.request_repaint_after(Duration::from_secs(5));
    }

    pub(crate) fn dashboard_view(&mut self, ui: &mut Ui, class: Width) {
        let ctx = ui.ctx().clone();
        self.refresh_dashboard(&ctx);
        let t = *theme::current(&ctx);
        let phone = class == Width::Phone;
        let have_ws = self.ws.is_some();
        // Header row.
        ui.horizontal(|ui| {
            // One heading per screen: on a phone the app bar already says "Dashboard".
            if !phone {
                heading(ui, "Projects");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if have_ws && !phone && primary_button(ui, "New chat").clicked() {
                    self.run_cmd(crate::commands::Cmd::NewChat);
                }
                if !phone && button(ui, "Connect to a computer…").clicked() {
                    self.open_connect_dialog();
                }
            });
        });
        let known = self.dash.list.as_ref().map_or(0, Vec::len);
        // Nothing known yet: the welcome empty state (3.8).
        if self.dash.list.is_some() && known == 0 {
            ui.add_space(ui.available_height() * 0.25);
            let open = empty_state(
                ui,
                Icon::FolderOpen,
                "Open a project folder",
                "Harness keeps its notes in that folder.",
                Some("Open folder…"),
            );
            if open {
                self.pick_folder();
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
        // Filter row.
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.dash.query)
                    .hint_text("Search projects")
                    .font(theme::input())
                    .margin(egui::Margin::symmetric(8, 6))
                    .min_size(egui::vec2(0.0, 32.0))
                    .desired_width(if phone { ui.available_width() } else { 260.0 }),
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
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let opts: Vec<(String, String)> = Filter::ALL
                .iter()
                .map(|f| {
                    (
                        format!("{} {}", f.name(), self.dash.count(*f)),
                        format!("Filter {}", f.name()),
                    )
                })
                .collect();
            let sel = Filter::ALL
                .iter()
                .position(|f| *f == self.dash.filter)
                .unwrap_or(0);
            let w = if phone {
                ui.available_width()
            } else {
                ui.available_width() - 240.0
            };
            egui::ScrollArea::horizontal()
                .id_salt("chips")
                .max_width(w.max(120.0))
                .auto_shrink([true, true])
                .show(ui, |ui| {
                    if let Some(i) = segmented(ui, &opts, sel) {
                        self.dash.filter = Filter::ALL[i];
                    }
                });
            let label = match self.dash.source {
                Source::Both => "Local and remote",
                Source::Local => "Local only",
                Source::Remote => "Remote only",
            };
            if !phone {
                // A dropdown with a chevron, not a button: it is a filter.
                let cb = egui::ComboBox::from_id_salt("source_filter")
                    .selected_text(format!("Where: {label}"))
                    .show_ui(ui, |ui| {
                        for (s, l) in [
                            (Source::Both, "Local and remote"),
                            (Source::Local, "Local only"),
                            (Source::Remote, "Remote only"),
                        ] {
                            ui.selectable_value(&mut self.dash.source, s, l);
                        }
                    });
                named(cb.response, "Source filter");
            }
        });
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
        let now = harness_core::detached::now();
        let mut pick: Option<Pick> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let w = ui.available_width();
                let cols = (((w + 8.0) / 328.0).floor() as usize).max(1);
                let cw = ((w - 8.0 * (cols as f32 - 1.0)) / cols as f32).floor();
                for chunk in visible.chunks(cols) {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        for s in chunk {
                            if let Some(p) =
                                workspace_card(ui, s, cw, now, &t, self.reduced_motion())
                            {
                                pick = Some(p);
                            }
                        }
                    });
                    ui.add_space(4.0);
                }
            });
        match pick {
            Some(Pick::Open(s)) => self.open_summary(&s),
            Some(Pick::Forget(s)) => {
                self.forget_confirm = Some(if let Some(h) = &s.host {
                    harness_core::registry::spec(h, &s.path)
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
        ui.add_space(12.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("Recent").size(12.0).color(t.text_secondary));
        });
        for p in recent {
            let name = crate::fmt::folder_name(&p);
            let (rect, r) = ui.allocate_exact_size(
                egui::vec2(ui.available_width().min(420.0), 28.0),
                Sense::click(),
            );
            let rect = Rect::from_center_size(
                Pos2::new(ui.max_rect().center().x, rect.center().y),
                rect.size(),
            );
            if r.hovered() {
                ui.painter().rect_filled(rect, 4, t.action_hover);
            }
            ui.painter().text(
                Pos2::new(rect.min.x + 8.0, rect.center().y),
                Align2::LEFT_CENTER,
                format!("{name}   {}", p.display()),
                FontId::new(13.0, egui::FontFamily::Proportional),
                t.text_primary,
            );
            let nm = format!("Open recent folder {name}");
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
            self.show_main(Main::Chat);
        } else {
            self.toast("That folder wasn't found any more.");
        }
    }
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
        State::Unknown => t.waiting,
        _ => status::dash_colors(t, s.colour),
    }
}

/// One workspace card: a 3 px edge in the state colour, name, state, now line, progress,
/// context and footer. The whole card opens the workspace; "..." has Open and Forget.
fn workspace_card(
    ui: &mut Ui,
    s: &Summary,
    width: f32,
    now: u64,
    t: &Tokens,
    reduced_motion: bool,
) -> Option<Pick> {
    let needs = s.state == State::NeedsYou;
    let sc = state_colors(t, s);
    // The context row appears once it has been measured (an empty bar says nothing).
    let height = if s.context_pct.is_some() {
        200.0
    } else {
        178.0
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), Sense::click());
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
    // The "..." button and the attention badge sit top right.
    let more = Rect::from_min_size(
        Pos2::new(right - 24.0 + 4.0, rect.min.y + 8.0),
        Vec2::splat(24.0),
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
    // Name and where it lives.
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
    let host = match &s.host {
        Some(h) => harness_core::registry::spec(h, &s.path),
        None => {
            if s.path.is_empty() {
                "local".to_string()
            } else {
                format!("local · {}", s.path)
            }
        }
    };
    let hg = middle_ellipsis(ui, &host, right - left - 8.0);
    ui.painter()
        .galley(Pos2::new(left, y), hg, t.text_secondary);
    y += 20.0;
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
    let ic = if s.state == State::Unknown {
        Icon::Info
    } else {
        status::state_icon(s.state)
    };
    let ic_c = if needs { t.error.fg } else { sc.fg };
    if needs && !reduced_motion {
        let time = ui.ctx().input(|i| i.time);
        let k = ((time * std::f64::consts::PI).sin() * 0.5 + 0.5) as f32;
        ui.painter().circle_filled(
            Pos2::new(left + 8.0, y + 8.0),
            8.0 + 3.0 * k,
            t.error.solid.gamma_multiply(0.25 * (1.0 - k)),
        );
        ui.ctx().request_repaint_after(Duration::from_millis(60));
    }
    icons::paint(
        ui,
        ic,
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
    // Now line.
    let now_text = match (&s.task, s.state) {
        (Some(task), _) => format!(
            "#{} {} · {}",
            task.id,
            task.title,
            harness_core::words::step(&task.step).to_lowercase()
        ),
        (None, State::Unknown | State::NeedsYou) if s.detail.is_some() => {
            crate::fmt::clip(s.detail.as_deref().unwrap_or(""), 80)
        }
        _ => "Nothing running".to_string(),
    };
    let ng = text_rows(
        ui,
        &now_text,
        FontId::new(13.0, egui::FontFamily::Proportional),
        t.text_primary,
        right - left,
        2,
    );
    let nh = ng.size().y;
    ui.painter().galley(Pos2::new(left, y), ng, t.text_primary);
    y += 38.0f32.max(nh) + 2.0;
    // Progress.
    let prog = format!("{} of {} tasks done", s.tasks_done, s.tasks_total);
    ui.painter().text(
        Pos2::new(left, y),
        Align2::LEFT_TOP,
        prog,
        FontId::new(12.0, egui::FontFamily::Proportional),
        t.text_secondary,
    );
    y += 17.0;
    let frac = if s.tasks_total > 0 {
        s.tasks_done as f32 / s.tasks_total as f32
    } else {
        0.0
    };
    bar_at(
        ui,
        Rect::from_min_size(Pos2::new(left, y), egui::vec2(right - left, 6.0)),
        frac,
        edge,
        t,
    );
    y += 14.0;
    // Context, only once it has been measured.
    if let Some(p) = s.context_pct {
        ui.painter().text(
            Pos2::new(left, y),
            Align2::LEFT_TOP,
            format!("Context {p}%"),
            FontId::new(12.0, egui::FontFamily::Proportional),
            t.text_secondary,
        );
        y += 17.0;
        bar_at(
            ui,
            Rect::from_min_size(Pos2::new(left, y), egui::vec2(right - left, 4.0)),
            f32::from(p) / 100.0,
            context_colour(t, f64::from(p)),
            t,
        );
    }
    // Footer.
    let fy = rect.max.y - 12.0;
    ui.painter().text(
        Pos2::new(left, fy),
        Align2::LEFT_BOTTOM,
        format!("{} today", crate::fmt::usd(s.cost_today_usd)),
        FontId::new(12.0, egui::FontFamily::Proportional),
        t.text_secondary,
    );
    let when = s
        .last_activity
        .as_deref()
        .and_then(crate::fmt::unix_from_iso)
        .map_or_else(
            || {
                if crate::fmt::is_real_time(s.last_opened) {
                    format!("opened {}", crate::fmt::ago(now, s.last_opened))
                } else {
                    "—".to_string()
                }
            },
            |u| crate::fmt::ago(now, u),
        );
    // A quiet "Open" at the bottom right; the whole card opens too.
    let og = ui.painter().layout_no_wrap(
        "Open".to_string(),
        FontId::new(12.0, crate::fonts::semibold()),
        t.accent_fg,
    );
    let open_rect = Rect::from_min_size(
        Pos2::new(right - og.size().x - 16.0, fy - 22.0),
        egui::vec2(og.size().x + 16.0, 22.0),
    );
    ui.painter().rect(
        open_rect,
        4,
        Color32::TRANSPARENT,
        Stroke::new(1.0, t.border_strong),
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(
        Pos2::new(
            open_rect.min.x + 8.0,
            open_rect.center().y - og.size().y / 2.0,
        ),
        og,
        t.accent_fg,
    );
    ui.painter().text(
        Pos2::new(left + 78.0, fy),
        Align2::LEFT_BOTTOM,
        when,
        FontId::new(12.0, egui::FontFamily::Proportional),
        t.text_secondary,
    );
    // The "..." button.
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
    egui::Popup::menu(&mr).show(|ui| {
        if menu_item(
            ui,
            Some(Icon::FolderOpen),
            &format!("Open {}", s.name),
            true,
        )
        .clicked()
        {
            pick = Some(Pick::Open(s.clone()));
            ui.close();
        }
        if menu_item(ui, Some(Icon::Close), &format!("Forget {}", s.name), true).clicked() {
            pick = Some(Pick::Forget(s.clone()));
            ui.close();
        }
    });
    let cname = format!("Open project {}, {}", s.name, word);
    resp.widget_info(move || {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, cname.clone())
    });
    if pick.is_none() && resp.clicked() && !mr.hovered() {
        pick = Some(Pick::Open(s.clone()));
    }
    // The full path on hover; the card shows it cut in the middle.
    let _ = resp.on_hover_text(if s.path.is_empty() {
        s.name.as_str()
    } else {
        s.path.as_str()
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

/// `host:/very/long/…/path` cut in the middle so both ends show.
fn middle_ellipsis(ui: &Ui, text: &str, width: f32) -> std::sync::Arc<egui::Galley> {
    let font = FontId::new(12.0, egui::FontFamily::Proportional);
    let col = theme::current(ui.ctx()).text_secondary;
    let fits = |s: &str| {
        ui.painter()
            .layout_no_wrap(s.to_string(), font.clone(), col)
            .size()
            .x
            <= width
    };
    if fits(text) {
        return ui.painter().layout_no_wrap(text.to_string(), font, col);
    }
    let chars: Vec<char> = text.chars().collect();
    for keep in (4..chars.len()).rev() {
        let head = keep / 2;
        let tail = keep - head;
        let s: String = chars[..head]
            .iter()
            .chain(['…'].iter())
            .chain(chars[chars.len() - tail..].iter())
            .collect();
        if fits(&s) {
            return ui.painter().layout_no_wrap(s, font, col);
        }
    }
    ui.painter().layout_no_wrap("…".to_string(), font, col)
}

#[allow(dead_code)]
fn _unused(_: Colour) {}
