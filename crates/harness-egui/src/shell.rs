//! The window shell, PRISM's frame: a tab row (mark, folder switcher, ribbon tabs, command
//! search, bell, theme), the ribbon's command row, the main-area tab strip, the status header,
//! the sidebar, the main area, the detail panel, the bottom panel and the icon-first status bar.
//! On a phone it is an app bar and a bottom bar instead.

use crate::app::{App, Drawer, Main, Palette, Ribbon, Stage};
use crate::commands::{Cmd, Spec};
use crate::icons::{self, Icon};
use crate::status;
use crate::theme::{self, Tokens, Width};
use crate::widgets::*;
use egui::{
    Align, Align2, Color32, Context, FontId, Frame, Layout, Margin, Panel, Pos2, Rect, Response,
    RichText, Sense, Stroke, Ui, Vec2,
};
use harness_core::board::Status;

fn bar(fill: Color32, margin: Margin) -> Frame {
    Frame::new().fill(fill).inner_margin(margin)
}

impl App {
    pub(crate) fn bus_ctx(&self) -> Context {
        self.bus.ctx.clone()
    }

    pub(crate) fn shell(&mut self, ui: &mut Ui, class: Width) {
        let ctx = ui.ctx().clone();
        let t = *theme::current(&ctx);
        self.ensure_board();
        self.ensure_runs();
        self.ensure_context();
        self.shortcuts(&ctx);
        let stage = self.stage();
        self.toast_lift = 0.0;
        let phone = class == Width::Phone;
        if phone {
            self.phone_bars(ui, &t);
        } else {
            Panel::top("tab_row")
                .exact_size(theme::TAB_ROW)
                .frame(bar(t.surface_paper, Margin::symmetric(12, 0)))
                .show(ui, |ui| self.tab_row(ui, &t, class));
            if !self.ribbon_collapsed {
                let short = ctx.content_rect().width() < 820.0;
                Panel::top("command_row")
                    .exact_size(theme::COMMAND_ROW)
                    .frame(bar(t.surface_app, Margin::symmetric(8, 0)))
                    .show(ui, |ui| self.command_row(ui, &t, short));
            }
            // A tab strip only for opened documents (a task's conversation), never for views.
            if self.ws.is_some() && !self.open_tabs.is_empty() {
                Panel::top("main_tabs")
                    .exact_size(theme::FILE_TABS)
                    .frame(bar(t.surface_paper, Margin::symmetric(8, 0)))
                    .show(ui, |ui| self.main_tabs(ui, &t));
            }
            Panel::bottom("status_bar")
                .exact_size(theme::STATUS_BAR)
                .frame(bar(t.surface_paper, Margin::symmetric(12, 0)))
                .show(ui, |ui| self.status_bar(ui, &t));
        }
        if self.header_needed() {
            Panel::top("status_header")
                .exact_size(theme::STATUS_HEADER)
                .frame(bar(
                    if self.needs_you_count() > 0 {
                        t.error.bg
                    } else {
                        t.surface_paper
                    },
                    Margin::symmetric(16, 0),
                ))
                .show(ui, |ui| self.status_header(ui, &t));
        }
        if self.drawer.is_some() && !phone && self.ws.is_some() {
            Panel::bottom("drawer")
                .default_size(theme::DRAWER)
                .min_size(120.0)
                .max_size(600.0)
                .resizable(true)
                .frame(bar(t.surface_paper, Margin::ZERO))
                .show(ui, |ui| self.drawer_ui(ui, &t));
        }
        if self.ws.is_none() && !phone {
            // The frame is always whole (HS-02): with nothing open the sidebar says so.
            Panel::left("sidebar")
                .exact_size(if class == Width::Wide {
                    theme::SIDE_PANEL
                } else {
                    theme::SIDE_PANEL_NARROW
                })
                .frame(bar(t.surface_paper, Margin::symmetric(8, 8)))
                .show(ui, |ui| {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        icons::icon_colored(ui, Icon::FolderOpen, 24.0, t.text_secondary);
                        ui.label(
                            RichText::new("No project open")
                                .text_style(theme::dense())
                                .color(t.text_secondary),
                        );
                        if button(ui, "Open folder…").clicked() {
                            self.pick_folder();
                        }
                    });
                });
        }
        if self.ws.is_some() && !phone {
            Panel::left("sidebar")
                .exact_size(if class == Width::Wide {
                    theme::SIDE_PANEL
                } else {
                    theme::SIDE_PANEL_NARROW
                })
                .frame(bar(t.surface_paper, Margin::symmetric(8, 8)))
                .show(ui, |ui| self.sidebar(ui, &t));
        }
        if self.ws.is_some() && self.detail_visible(class) {
            self.detail_panel(ui, class);
        }
        let main_fill = t.surface_app;
        egui::CentralPanel::default()
            .frame(Frame::new().fill(main_fill))
            .show(ui, |ui| {
                self.main_rect = ui.max_rect();
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 4.0);
                self.main_area(ui, class, stage);
            });
        self.dialogs(&ctx);
        self.shell_overlays(&ctx);
    }

    fn shortcuts(&mut self, ctx: &Context) {
        let open = ctx.input_mut(|i| {
            i.consume_key(egui::Modifiers::COMMAND, egui::Key::K)
                || i.consume_key(egui::Modifiers::CTRL, egui::Key::K)
        });
        if open {
            self.palette = Some(Palette::default());
        }
    }

    // ---- tab row ----

    fn tab_row(&mut self, ui: &mut Ui, t: &Tokens, class: Width) {
        let mut run: Option<Cmd> = None;
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            // The app mark.
            let (rect, r) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
            ui.painter().rect_filled(rect, 5, t.primary);
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                "H",
                FontId::new(13.0, crate::fonts::semibold()),
                t.primary_contrast,
            );
            r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, "Harness"));
            ui.add_space(2.0);
            self.folder_switcher(ui, t);
            ui.add_space(6.0);
            let tabs: &[(Ribbon, &str)] = &[
                (Ribbon::Home, "Home"),
                (Ribbon::Tasks, "Tasks"),
                (Ribbon::View, "View"),
                (Ribbon::Settings, "Settings"),
            ];
            ui.spacing_mut().item_spacing.x = 2.0;
            for (tab, label) in tabs {
                if ribbon_tab(ui, label, self.ribbon == *tab, false, t).clicked() {
                    self.ribbon = *tab;
                    self.ribbon_collapsed = false;
                    if *tab == Ribbon::Settings && self.ws.is_some() {
                        self.show_main(Main::Settings);
                    }
                    if *tab != Ribbon::Settings && self.main == Main::Settings {
                        // Leaving the Settings tab leaves the Settings page.
                        let back = self.last_view;
                        self.show_main(back);
                    }
                }
            }
            if let Some(c) = self.selected_card() {
                ui.add_space(8.0);
                let label = format!("Task · #{}", c.id);
                if ribbon_tab(ui, &label, self.ribbon == Ribbon::Task, true, t).clicked() {
                    self.ribbon = Ribbon::Task;
                    self.ribbon_collapsed = false;
                }
            } else if self.ribbon == Ribbon::Task {
                self.ribbon = Ribbon::Home;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let collapse_icon = if self.ribbon_collapsed {
                    Icon::ExpandMore
                } else {
                    Icon::ExpandLess
                };
                let name = if self.ribbon_collapsed {
                    "Show the ribbon"
                } else {
                    "Hide the ribbon"
                };
                if icons::icon_button_sized(ui, collapse_icon, name, 18.0, 28.0).clicked() {
                    self.ribbon_collapsed = !self.ribbon_collapsed;
                }
                let dark = ui.ctx().theme() == egui::Theme::Dark;
                let (ic, nm) = if dark {
                    (Icon::LightMode, "Switch to the light theme")
                } else {
                    (Icon::DarkMode, "Switch to the dark theme")
                };
                if icons::icon_button_sized(ui, ic, nm, 18.0, 28.0).clicked() {
                    let p = if dark {
                        egui::ThemePreference::Light
                    } else {
                        egui::ThemePreference::Dark
                    };
                    run = Some(Cmd::SetTheme(p));
                }
                // The bell: needs-you count.
                let n = self.needs_you_count();
                let r =
                    icons::icon_button_sized(ui, Icon::Bell, "Requests that need you", 18.0, 28.0);
                if n > 0 {
                    let c = r.rect.right_top() + egui::vec2(-4.0, 6.0);
                    ui.painter().circle_filled(c, 7.0, t.error.solid);
                    ui.painter().text(
                        c,
                        Align2::CENTER_CENTER,
                        n.min(9).to_string(),
                        FontId::new(10.0, crate::fonts::semibold()),
                        t.error.on_solid,
                    );
                }
                if r.clicked() {
                    run = Some(Cmd::Requests);
                }
                // Ctrl+K search box.
                let w = (ui.available_width() - 8.0).clamp(0.0, 300.0);
                if class != Width::Phone && w > 120.0 {
                    let (rect, r) = ui.allocate_exact_size(egui::vec2(w, 28.0), Sense::click());
                    let hover = r.hovered();
                    ui.painter().rect(
                        rect,
                        4,
                        t.surface_sunken,
                        Stroke::new(
                            1.0,
                            if hover {
                                t.text_secondary
                            } else {
                                t.border_strong
                            },
                        ),
                        egui::StrokeKind::Inside,
                    );
                    icons::paint(
                        ui,
                        Icon::Search,
                        Rect::from_center_size(
                            Pos2::new(rect.min.x + 16.0, rect.center().y),
                            Vec2::splat(16.0),
                        ),
                        t.text_secondary,
                    );
                    ui.painter().text(
                        Pos2::new(rect.min.x + 30.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        "Search commands",
                        FontId::new(13.0, egui::FontFamily::Proportional),
                        t.text_secondary,
                    );
                    ui.painter().text(
                        Pos2::new(rect.max.x - 8.0, rect.center().y),
                        Align2::RIGHT_CENTER,
                        "Ctrl+K",
                        FontId::new(12.0, egui::FontFamily::Proportional),
                        t.text_secondary,
                    );
                    r.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Search commands")
                    });
                    if r.clicked() {
                        self.palette = Some(Palette::default());
                    }
                }
            });
        });
        if let Some(c) = run {
            self.run_cmd(c);
        }
    }

    /// The workspace switcher: the folder name, the recent list, Open folder.
    fn folder_switcher(&mut self, ui: &mut Ui, t: &Tokens) {
        let name = self
            .workspace_title()
            .unwrap_or_else(|| "No project".to_string());
        let font = FontId::new(13.0, crate::fonts::semibold());
        let galley = ui
            .painter()
            .layout_no_wrap(name.clone(), font, t.text_primary);
        let w = (galley.size().x + 8.0 + 16.0 + 6.0 + 14.0 + 8.0).min(220.0);
        let (rect, r) = ui.allocate_exact_size(egui::vec2(w, 28.0), Sense::click());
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
        ui.painter()
            .with_clip_rect(rect.shrink2(egui::vec2(0.0, 0.0)))
            .galley(
                Pos2::new(rect.min.x + 30.0, rect.center().y - galley.size().y / 2.0),
                galley,
                t.text_primary,
            );
        icons::paint(
            ui,
            Icon::ExpandMore,
            Rect::from_center_size(
                Pos2::new(rect.max.x - 12.0, rect.center().y),
                Vec2::splat(14.0),
            ),
            t.text_secondary,
        );
        r.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Folder switcher")
        });
        let r = r.on_hover_text("Switch folder");
        self.folder_menu(&r);
    }

    fn folder_menu(&mut self, r: &Response) {
        let mut open: Option<std::path::PathBuf> = None;
        let mut pick = false;
        let mut connect = false;
        let recent: Vec<std::path::PathBuf> = self
            .settings
            .recent
            .iter()
            .filter(|p| p.is_dir())
            .cloned()
            .collect();
        egui::Popup::menu(r).show(|ui| {
            ui.set_min_width(260.0);
            if menu_item(ui, Some(Icon::FolderOpen), "Open folder…", true).clicked() {
                pick = true;
                ui.close();
            }
            if menu_item(ui, Some(Icon::Cloud), "Connect to a computer…", true).clicked() {
                connect = true;
                ui.close();
            }
            if !recent.is_empty() {
                ui.add_space(4.0);
                hairline(ui);
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Recent")
                        .size(12.0)
                        .color(ui.visuals().weak_text_color()),
                );
            }
            for p in &recent {
                let name = crate::fmt::folder_name(p);
                if menu_item(
                    ui,
                    Some(Icon::Home),
                    &format!("Open recent folder {name}"),
                    true,
                )
                .clicked()
                {
                    open = Some(p.clone());
                    ui.close();
                }
            }
        });
        if pick {
            self.pick_folder();
        }
        if connect {
            self.open_connect_dialog();
        }
        if let Some(p) = open {
            self.open_workspace(&p);
        }
    }

    // ---- ribbon ----

    fn command_row(&mut self, ui: &mut Ui, t: &Tokens, short: bool) {
        let tab = self.ribbon;
        let groups = self.ribbon_groups(tab);
        let mut run: Option<Cmd> = None;
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(2.0, 0.0);
            ui.add_space(2.0);
            let avail = ui.available_width() - 40.0;
            let mut used = 0.0f32;
            let mut overflow: Vec<Spec> = Vec::new();
            let n_groups = groups.len();
            for (gi, g) in groups.iter().enumerate() {
                let mut shown: Vec<&Spec> = Vec::new();
                for c in &g.cmds {
                    let w = command_width(ui, c, !short && !c.icon_only);
                    if used + w <= avail {
                        used += w + 2.0;
                        shown.push(c);
                    } else {
                        overflow.push(c.clone());
                    }
                }
                if shown.is_empty() {
                    continue;
                }
                for c in &shown {
                    let labelled = !short && !c.icon_only;
                    if let Some(cmd) = self.ribbon_command(ui, c, labelled, t) {
                        run = Some(cmd);
                    }
                }
                if gi + 1 < n_groups {
                    ui.add_space(6.0);
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(1.0, 44.0), Sense::hover());
                    ui.painter().rect_filled(
                        Rect::from_center_size(rect.center(), egui::vec2(1.0, 24.0)),
                        0,
                        t.border_hairline,
                    );
                    ui.add_space(6.0);
                }
            }
            if !overflow.is_empty() {
                let r = icons::icon_button_sized(ui, Icon::MoreHoriz, "More commands", 18.0, 28.0);
                egui::Popup::menu(&r).show(|ui| {
                    for c in &overflow {
                        if menu_item(ui, Some(c.icon), &c.label, c.enabled).clicked() {
                            run = Some(c.cmd);
                            ui.close();
                        }
                    }
                });
            }
        });
        if let Some(c) = run {
            self.run_cmd(c);
        }
    }

    /// One ribbon command. Returns the command when it should run now (menu commands run their
    /// items themselves).
    fn ribbon_command(&mut self, ui: &mut Ui, c: &Spec, labelled: bool, t: &Tokens) -> Option<Cmd> {
        let w = command_width(ui, c, labelled);
        let sense = if c.enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, r) = ui.allocate_exact_size(egui::vec2(w, 30.0), sense);
        if ui.is_rect_visible(rect) {
            if c.pressed {
                ui.painter().rect(
                    rect,
                    4,
                    t.action_selected,
                    Stroke::new(1.0, t.border_strong),
                    egui::StrokeKind::Inside,
                );
            } else if c.enabled && r.hovered() {
                ui.painter().rect_filled(rect, 4, t.action_hover);
            }
            let ink = if c.enabled {
                t.text_primary
            } else {
                t.text_disabled
            };
            let mut x = rect.min.x + 8.0;
            icons::paint(
                ui,
                c.icon,
                Rect::from_center_size(Pos2::new(x + 8.0, rect.center().y), Vec2::splat(16.0)),
                ink,
            );
            x += 16.0;
            if labelled {
                x += 6.0;
                let g = ui.painter().layout_no_wrap(
                    c.label.clone(),
                    FontId::new(13.0, egui::FontFamily::Proportional),
                    ink,
                );
                let gh = g.size().y;
                let gw = g.size().x;
                ui.painter()
                    .galley(Pos2::new(x, rect.center().y - gh / 2.0), g, ink);
                x += gw;
            }
            if c.menu {
                icons::paint(
                    ui,
                    Icon::ExpandMore,
                    Rect::from_center_size(
                        Pos2::new(x + 7.0 + 2.0, rect.center().y),
                        Vec2::splat(14.0),
                    ),
                    ink.gamma_multiply(0.7),
                );
            }
            if c.badge > 0 {
                let center = Pos2::new(x + 6.0 + 9.0, rect.center().y);
                ui.painter().circle_filled(center, 9.0, t.error.solid);
                ui.painter().text(
                    center,
                    Align2::CENTER_CENTER,
                    c.badge.min(99).to_string(),
                    FontId::new(12.0, crate::fonts::semibold()),
                    t.error.on_solid,
                );
            }
        }
        let name = if c.menu {
            format!("{} menu", c.label.trim_end_matches('…'))
        } else {
            c.label.clone()
        };
        let (enabled, pressed) = (c.enabled, c.pressed);
        r.widget_info(move || {
            if pressed {
                egui::WidgetInfo::selected(egui::WidgetType::Button, enabled, true, name.clone())
            } else {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, name.clone())
            }
        });
        let r = if c.enabled {
            if labelled {
                r
            } else {
                r.on_hover_text(c.label.as_str())
            }
        } else {
            r.on_hover_text(c.why)
        };
        if !c.enabled {
            return None;
        }
        if c.menu {
            self.ribbon_menu(c.cmd, &r);
            None
        } else if r.clicked() {
            Some(c.cmd)
        } else {
            None
        }
    }

    fn ribbon_menu(&mut self, cmd: Cmd, r: &Response) {
        let mut run: Option<Cmd> = None;
        let recent: Vec<std::path::PathBuf> = self
            .settings
            .recent
            .iter()
            .filter(|p| p.is_dir())
            .cloned()
            .collect();
        let mut open: Option<std::path::PathBuf> = None;
        egui::Popup::menu(r).show(|ui| match cmd {
            Cmd::OpenFolder => {
                if menu_item(ui, Some(Icon::FolderOpen), "Open folder…", true).clicked() {
                    run = Some(Cmd::OpenFolder);
                    ui.close();
                }
                for p in &recent {
                    let name = crate::fmt::folder_name(p);
                    if menu_item(
                        ui,
                        Some(Icon::Home),
                        &format!("Open recent folder {name}"),
                        true,
                    )
                    .clicked()
                    {
                        open = Some(p.clone());
                        ui.close();
                    }
                }
            }
            Cmd::Commands => {
                if menu_item(ui, Some(Icon::Lightbulb), "Remember…", true).clicked() {
                    run = Some(Cmd::Remember);
                    ui.close();
                }
                if menu_item(ui, Some(Icon::Refresh), "Reload", true).clicked() {
                    run = Some(Cmd::Reload);
                    ui.close();
                }
                if menu_item(ui, Some(Icon::NoteAdd), "Add context…", true).clicked() {
                    run = Some(Cmd::AddContext);
                    ui.close();
                }
            }
            Cmd::ThemeMenu => {
                for (label, p) in [
                    ("Light", egui::ThemePreference::Light),
                    ("Dark", egui::ThemePreference::Dark),
                    ("Match my computer", egui::ThemePreference::System),
                ] {
                    if menu_item(ui, None, label, true).clicked() {
                        run = Some(Cmd::SetTheme(p));
                        ui.close();
                    }
                }
            }
            _ => {}
        });
        if let Some(p) = open {
            self.open_workspace(&p);
        }
        if let Some(c) = run {
            self.run_cmd(c);
        }
    }

    // ---- main-area tabs ----

    fn main_tabs(&mut self, ui: &mut Ui, t: &Tokens) {
        // Only opened documents: the views are switched by the ribbon and Ctrl+1 to 4.
        let mut tabs: Vec<(Main, String, bool)> = Vec::new();
        for m in &self.open_tabs {
            if let Main::Task(id) = m {
                tabs.push((*m, format!("Task #{id} conversation"), true));
            }
        }
        let mut go: Option<Main> = None;
        let mut close: Option<Main> = None;
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (m, label, closable) in tabs {
                let sel = self.main == m;
                let font = FontId::new(
                    13.0,
                    if sel {
                        crate::fonts::semibold()
                    } else {
                        egui::FontFamily::Proportional
                    },
                );
                let g = ui.painter().layout_no_wrap(
                    label.clone(),
                    font,
                    if sel {
                        t.text_primary
                    } else {
                        t.text_secondary
                    },
                );
                let w = g.size().x + 24.0 + if closable { 22.0 } else { 0.0 };
                let (rect, r) =
                    ui.allocate_exact_size(egui::vec2(w, theme::FILE_TABS), Sense::click());
                if sel {
                    ui.painter().rect_filled(rect, 0, t.surface_app);
                    ui.painter().rect_filled(
                        Rect::from_min_size(
                            Pos2::new(rect.min.x + 6.0, rect.max.y - 2.0),
                            egui::vec2(rect.width() - 12.0, 2.0),
                        ),
                        0,
                        t.accent_fg,
                    );
                } else if r.hovered() {
                    ui.painter().rect_filled(rect, 0, t.action_hover);
                }
                ui.painter().galley(
                    Pos2::new(rect.min.x + 12.0, rect.center().y - g.size().y / 2.0),
                    g,
                    if sel {
                        t.text_primary
                    } else {
                        t.text_secondary
                    },
                );
                let name = format!("{label} tab");
                r.widget_info(move || {
                    egui::WidgetInfo::selected(egui::WidgetType::Button, true, sel, name.clone())
                });
                if r.clicked() {
                    go = Some(m);
                }
                if closable {
                    let cr = Rect::from_center_size(
                        Pos2::new(rect.max.x - 14.0, rect.center().y),
                        Vec2::splat(18.0),
                    );
                    let cid = ui.id().with(("close", label.as_str()));
                    let cresp = ui.interact(cr, cid, Sense::click());
                    if cresp.hovered() {
                        ui.painter().rect_filled(cr, 4, t.action_hover);
                    }
                    icons::paint(
                        ui,
                        Icon::Close,
                        Rect::from_center_size(cr.center(), Vec2::splat(14.0)),
                        t.text_secondary,
                    );
                    let cn = format!("Close {label}");
                    cresp.widget_info(move || {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, cn.clone())
                    });
                    if cresp.clicked() {
                        close = Some(m);
                    }
                }
            }
        });
        if let Some(m) = close {
            self.close_main(m);
        } else if let Some(m) = go {
            self.show_main(m);
        }
    }

    // ---- sidebar ----

    fn sidebar(&mut self, ui: &mut Ui, t: &Tokens) {
        let opts = [
            ("Tasks".to_string(), "Show tasks".to_string()),
            ("Chats".to_string(), "Show chats".to_string()),
        ];
        if let Some(i) = segmented(ui, &opts, usize::from(self.sidebar_chats)) {
            self.sidebar_chats = i == 1;
        }
        ui.add_space(6.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if self.sidebar_chats {
                    self.sidebar_chats_list(ui, t);
                } else {
                    self.sidebar_tasks(ui, t);
                }
            });
    }

    fn sidebar_tasks(&mut self, ui: &mut Ui, t: &Tokens) {
        let Some(board) = self.board.data().cloned() else {
            return;
        };
        if board.cards.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                icons::icon_colored(ui, Icon::Board, 24.0, t.text_secondary);
                ui.label(
                    RichText::new("No tasks yet")
                        .text_style(theme::dense())
                        .color(t.text_secondary),
                );
                if button(ui, "Add task…").clicked() {
                    self.add_task = Some(String::new());
                }
            });
            return;
        }
        let titles = status::board_titles(&board);
        let mut pick: Option<u32> = None;
        // Needs you first, then blocked, running, queued and done (HS-11).
        for (col, title) in board
            .sidebar_order()
            .into_iter()
            .map(|i| (&board.columns[i], titles[i].clone()))
        {
            let cards: Vec<_> = board.cards.iter().filter(|c| c.state == col.id).collect();
            if cards.is_empty() {
                continue;
            }
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), Sense::hover());
            icons::paint(
                ui,
                Icon::Flag,
                Rect::from_center_size(
                    Pos2::new(rect.min.x + 14.0, rect.center().y),
                    Vec2::splat(14.0),
                ),
                t.text_secondary,
            );
            ui.painter().text(
                Pos2::new(rect.min.x + 28.0, rect.center().y),
                Align2::LEFT_CENTER,
                &title,
                FontId::new(12.0, crate::fonts::semibold()),
                t.text_secondary,
            );
            ui.painter().text(
                Pos2::new(rect.max.x - 8.0, rect.center().y),
                Align2::RIGHT_CENTER,
                cards.len().to_string(),
                FontId::new(12.0, egui::FontFamily::Proportional),
                t.text_secondary,
            );
            for c in cards {
                let sc = status::card_colors(t, c);
                let (rect, r) =
                    ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), Sense::click());
                let sel = self.board.selected == Some(c.id);
                if sel {
                    ui.painter().rect_filled(rect, 4, t.action_selected);
                } else if r.hovered() {
                    ui.painter().rect_filled(rect, 4, t.action_hover);
                }
                icons::paint(
                    ui,
                    status::status_icon(c.status, c.waiting_for_human),
                    Rect::from_center_size(
                        Pos2::new(rect.min.x + 18.0, rect.center().y),
                        Vec2::splat(14.0),
                    ),
                    sc.fg,
                );
                let idg = ui.painter().layout_no_wrap(
                    format!("#{}", c.id),
                    FontId::new(13.0, crate::fonts::semibold()),
                    t.text_primary,
                );
                let idw = idg.size().x;
                ui.painter().galley(
                    Pos2::new(rect.min.x + 32.0, rect.center().y - idg.size().y / 2.0),
                    idg,
                    t.text_primary,
                );
                let tx = rect.min.x + 32.0 + idw + 6.0;
                let clip = Rect::from_min_max(
                    Pos2::new(tx, rect.min.y),
                    Pos2::new(rect.max.x - 4.0, rect.max.y),
                );
                let tg = ui.painter().layout_no_wrap(
                    c.title.clone(),
                    FontId::new(13.0, egui::FontFamily::Proportional),
                    t.text_primary,
                );
                ui.painter().with_clip_rect(clip).galley(
                    Pos2::new(tx, rect.center().y - tg.size().y / 2.0),
                    tg,
                    t.text_primary,
                );
                let name = format!("Select task #{}: {}", c.id, c.title);
                r.widget_info(move || {
                    egui::WidgetInfo::selected(egui::WidgetType::Button, true, sel, name.clone())
                });
                if r.clicked() {
                    pick = Some(c.id);
                }
            }
        }
        if let Some(id) = pick {
            self.select_card(id);
        }
    }

    fn sidebar_chats_list(&mut self, ui: &mut Ui, t: &Tokens) {
        let title = self
            .chat
            .first_message()
            .unwrap_or_else(|| "New chat".into());
        let (rect, r) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), Sense::click());
        if r.hovered() || self.main == Main::Chat {
            ui.painter().rect_filled(
                rect,
                4,
                if self.main == Main::Chat {
                    t.action_selected
                } else {
                    t.action_hover
                },
            );
        }
        icons::paint(
            ui,
            Icon::ChatBubble,
            Rect::from_center_size(
                Pos2::new(rect.min.x + 14.0, rect.center().y),
                Vec2::splat(14.0),
            ),
            t.text_secondary,
        );
        let g = ui.painter().layout_no_wrap(
            crate::fmt::clip(&title, 28),
            FontId::new(13.0, egui::FontFamily::Proportional),
            t.text_primary,
        );
        ui.painter().galley(
            Pos2::new(rect.min.x + 28.0, rect.center().y - g.size().y / 2.0),
            g,
            t.text_primary,
        );
        ui.painter().text(
            Pos2::new(rect.max.x - 6.0, rect.center().y),
            Align2::RIGHT_CENTER,
            "now",
            FontId::new(12.0, egui::FontFamily::Proportional),
            t.text_secondary,
        );
        r.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Open this chat")
        });
        if r.clicked() {
            self.show_main(Main::Chat);
        }
    }

    // ---- status header ----

    fn header_needed(&self) -> bool {
        self.ws.is_some()
            && self.stage() == Stage::Main
            && (self.chat.is_busy()
                || self.needs_you_count() > 0
                || self.all_done()
                || self
                    .board
                    .data()
                    .is_some_and(|b| b.cards.iter().any(|c| c.status == Status::InProgress)))
    }

    /// Every task is done (there is at least one).
    fn all_done(&self) -> bool {
        self.board
            .data()
            .is_some_and(|b| !b.cards.is_empty() && b.cards.iter().all(|c| c.state == "done"))
    }

    fn status_header(&mut self, ui: &mut Ui, t: &Tokens) {
        let needs = self.needs_you_count();
        let (total, done, spent, active) = match self.board.data() {
            Some(b) => (
                b.cards.len(),
                b.cards.iter().filter(|c| c.state == "done").count(),
                b.cards.iter().map(|c| c.cost_usd).sum::<f64>(),
                b.cards
                    .iter()
                    .find(|c| c.status == Status::InProgress && !c.waiting_for_human)
                    .cloned(),
            ),
            None => (0, 0, 0.0, None),
        };
        // One source for money: the Runs list, the same data the Runs panel totals.
        let _ = spent;
        let spent = self.spent();
        let busy = self.chat.is_busy();
        let finished = self.all_done() && needs == 0 && !busy && active.is_none();
        let (sc, icon, word, sub) = if needs > 0 {
            (
                t.error,
                Icon::Person,
                "Needs you",
                format!(
                    "{needs} request{} to review",
                    if needs == 1 { "" } else { "s" }
                ),
            )
        } else if busy {
            (
                t.running,
                Icon::Running,
                "Working",
                "Claude is answering your message".to_string(),
            )
        } else if finished {
            (
                t.ok,
                Icon::CheckCircle,
                "Finished",
                format!("All {total} tasks are done"),
            )
        } else if let Some(c) = &active {
            (
                t.running,
                Icon::Running,
                "Working",
                format!("#{} {} · {}", c.id, c.title, status::card_word(c)),
            )
        } else {
            (t.waiting, Icon::Pause, "Idle", String::new())
        };
        let mut run: Option<Cmd> = None;
        let mut stop = false;
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            // The state circle (needs you: solid, pulsing).
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
            let (fill, ink) = if needs > 0 {
                (sc.solid, sc.on_solid)
            } else {
                (sc.bg, sc.fg)
            };
            let mut radius = 18.0;
            if needs > 0 && !self.reduced_motion() {
                let time = ui.ctx().input(|i| i.time);
                let k = ((time * std::f64::consts::PI).sin() * 0.5 + 0.5) as f32;
                ui.painter().circle_filled(
                    rect.center(),
                    18.0 + 3.0 * k,
                    sc.solid.gamma_multiply(0.25 * (1.0 - k)),
                );
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(60));
                radius = 18.0;
            }
            ui.painter().circle_filled(rect.center(), radius, fill);
            icons::paint(
                ui,
                icon,
                Rect::from_center_size(rect.center(), Vec2::splat(20.0)),
                ink,
            );
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(12.0);
                ui.label(RichText::new(word).text_style(theme::h3()).color(sc.fg));
                if !sub.is_empty() {
                    ui.add(
                        egui::Label::new(
                            RichText::new(crate::fmt::clip(&sub, 70))
                                .size(12.0)
                                .color(t.text_secondary),
                        )
                        .truncate(),
                    );
                }
            });
            ui.add_space(12.0);
            if total > 0 {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.add_space(14.0);
                    ui.label(
                        RichText::new(format!("{done} of {total} tasks done"))
                            .size(12.0)
                            .color(t.text_secondary),
                    );
                    let frac = done as f32 / total as f32;
                    progress_bar(
                        ui,
                        frac,
                        6.0,
                        t.ok.solid,
                        160.0f32.min(ui.available_width()),
                    );
                });
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(12.0);
                ui.label(
                    RichText::new("Spent so far")
                        .size(12.0)
                        .color(t.text_secondary),
                );
                ui.label(
                    RichText::new(crate::fmt::usd(spent))
                        .size(14.0)
                        .family(crate::fonts::semibold()),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let r = icons::icon_button_sized(ui, Icon::MoreHoriz, "More actions", 18.0, 28.0);
                egui::Popup::menu(&r).show(|ui| {
                    if menu_item(ui, Some(Icon::Terminal), "Open the logs", true).clicked() {
                        run = Some(Cmd::Panel(Drawer::Logs));
                        ui.close();
                    }
                    if menu_item(ui, Some(Icon::Board), "Open the board", true).clicked() {
                        run = Some(Cmd::ShowBoard);
                        ui.close();
                    }
                });
                if needs > 0
                    && primary_button(
                        ui,
                        &format!(
                            "Review {needs} request{}",
                            if needs == 1 { "" } else { "s" }
                        ),
                    )
                    .clicked()
                {
                    run = Some(Cmd::Requests);
                }
                if busy && button(ui, "Stop").clicked() {
                    stop = true;
                }
                if finished && primary_button(ui, "Add task…").clicked() {
                    run = Some(Cmd::AddTask);
                }
            });
        });
        if stop {
            self.chat.dialog = crate::views::chat::ChatDialog::Stop;
        }
        if let Some(c) = run {
            self.run_cmd(c);
        }
    }

    // ---- bottom panel ----

    fn drawer_ui(&mut self, ui: &mut Ui, t: &Tokens) {
        let mut close = false;
        let mut refresh = false;
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        let (tabs_rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), theme::DRAWER_TABS),
            Sense::hover(),
        );
        let mut tabs_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(tabs_rect.shrink2(egui::vec2(8.0, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        {
            let ui = &mut tabs_ui;
            for (d, label, icon) in [
                (Drawer::Context, "Context use", Icon::Speed),
                (Drawer::Logs, "Logs", Icon::Terminal),
                (Drawer::History, "History", Icon::History),
            ] {
                let sel = self.drawer == Some(d);
                let font = FontId::new(
                    13.0,
                    if sel {
                        crate::fonts::semibold()
                    } else {
                        egui::FontFamily::Proportional
                    },
                );
                let ink = if sel {
                    t.text_primary
                } else {
                    t.text_secondary
                };
                let g = ui.painter().layout_no_wrap(label.to_string(), font, ink);
                let w = 8.0 + 16.0 + 6.0 + g.size().x + 8.0;
                let (rect, r) =
                    ui.allocate_exact_size(egui::vec2(w, theme::DRAWER_TABS), Sense::click());
                if r.hovered() && !sel {
                    ui.painter().rect_filled(rect, 0, t.action_hover);
                }
                icons::paint(
                    ui,
                    icon,
                    Rect::from_center_size(
                        Pos2::new(rect.min.x + 16.0, rect.center().y),
                        Vec2::splat(16.0),
                    ),
                    ink,
                );
                ui.painter().galley(
                    Pos2::new(rect.min.x + 30.0, rect.center().y - g.size().y / 2.0),
                    g,
                    ink,
                );
                if sel {
                    ui.painter().rect_filled(
                        Rect::from_min_size(
                            Pos2::new(rect.min.x, rect.max.y - 2.0),
                            egui::vec2(rect.width(), 2.0),
                        ),
                        0,
                        t.accent_fg,
                    );
                }
                let name = format!("{label} panel tab");
                r.widget_info(move || {
                    egui::WidgetInfo::selected(egui::WidgetType::Button, true, sel, name.clone())
                });
                if r.clicked() {
                    self.drawer = Some(d);
                    if d == Drawer::Context {
                        self.context.dirty = true;
                    }
                    if d == Drawer::History {
                        self.board.detail_dirty = true;
                    }
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icons::icon_button(ui, Icon::Close, "Close the panel").clicked() {
                    close = true;
                }
                if icons::icon_button(ui, Icon::Refresh, "Refresh the panel").clicked() {
                    refresh = true;
                }
            });
        }
        hairline(ui);
        if refresh {
            self.context.dirty = true;
            self.board.detail_dirty = true;
        }
        let d = self.drawer;
        let body = ui.available_rect_before_wrap();
        ui.allocate_rect(body, Sense::hover());
        let mut body_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(body.shrink(6.0))
                .layout(Layout::top_down(Align::Min)),
        );
        match d {
            Some(Drawer::Context) => self.context_panel(&mut body_ui),
            Some(Drawer::Logs) => self.logs_panel(&mut body_ui, t),
            Some(Drawer::History) => self.history_panel(&mut body_ui, t),
            None => {}
        }
        if close {
            self.drawer = None;
        }
    }

    fn logs_panel(&mut self, ui: &mut Ui, t: &Tokens) {
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if self.log.is_empty() {
                    ui.label(
                        RichText::new("Nothing has happened yet.")
                            .size(12.0)
                            .color(t.text_secondary),
                    );
                }
                for (time, line) in self.log_times.iter().zip(self.log.iter()) {
                    let (word, colour) = if line.starts_with("problem") || line.contains("failed") {
                        ("error", t.error.fg)
                    } else if line.starts_with("warning") || line.starts_with("could not") {
                        ("warn", t.running.fg)
                    } else {
                        ("info", t.text_secondary)
                    };
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(
                            RichText::new(time)
                                .text_style(egui::TextStyle::Monospace)
                                .color(t.text_secondary),
                        );
                        ui.label(
                            RichText::new(word)
                                .text_style(egui::TextStyle::Monospace)
                                .color(colour),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(line).text_style(egui::TextStyle::Monospace),
                            )
                            .wrap(),
                        );
                    });
                }
            });
    }

    // ---- status bar ----

    fn status_bar(&mut self, ui: &mut Ui, t: &Tokens) {
        let mut run: Option<Cmd> = None;
        let mut tips = false;
        let summary = self.status_text();
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            // Not a button: the whole bar's facts as one accessible line.
            let (r0, _) = ui.allocate_exact_size(Vec2::splat(0.0), Sense::hover());
            let _ = r0;
            if self.link_down {
                let host = self.api().and_then(|a| a.host()).unwrap_or_default();
                bar_item(ui, Icon::Refresh, "Reconnecting…", t.running.fg, t, false)
                    .on_hover_text(format!("The connection to {host} was lost. Trying again."));
            }
            if let Some(n) = self.viewing() {
                bar_item(
                    ui,
                    Icon::Person,
                    &format!("{n} viewing"),
                    t.text_secondary,
                    t,
                    false,
                )
                .on_hover_text("People looking at this chat now");
            }
            if let Some(ok) = self.signed_in().filter(|_| !self.is_remote()) {
                let (ic, col, txt) = if ok {
                    (Icon::CheckCircle, t.ok.fg, "Signed in")
                } else {
                    (Icon::Person, t.error.fg, "Not signed in")
                };
                let r = bar_item(ui, ic, if ok { "" } else { "Sign in" }, col, t, false);
                if !ok && r.clicked() {
                    self.sign_in_open = true;
                }
                let _ = r.on_hover_text(txt);
            }
            // Sign-in is per computer: a remote workspace shows the host's state, and asks for
            // nothing here.
            if let (Some(host), Some(ok)) = (
                self.api().and_then(|a| a.host()),
                self.setup.data.as_ref().and_then(|d| d.host_signed_in),
            ) {
                let (ic, col, txt) = if ok {
                    (Icon::CheckCircle, t.ok.fg, format!("Signed in on {host}"))
                } else {
                    (
                        Icon::Person,
                        t.error.fg,
                        format!("Not signed in on {host}. Sign in there."),
                    )
                };
                let _ = bar_item(ui, ic, if ok { "" } else { "Not signed in" }, col, t, false)
                    .on_hover_text(txt);
            }
            if let Some(w) = self
                .setup
                .data
                .as_ref()
                .and_then(|d| d.safety.warning.clone())
            {
                bar_item(ui, Icon::Warning, &w, t.error.fg, t, false).on_hover_text(
                    "Commands run without a sandbox. Turn it on in Settings, under Options.",
                );
            }
            if !self.hints.is_empty() {
                let n = self.hints.len();
                if bar_item(
                    ui,
                    Icon::Lightbulb,
                    &n.to_string(),
                    t.text_secondary,
                    t,
                    false,
                )
                .on_hover_text("Tips")
                .clicked()
                {
                    tips = true;
                }
            }
            let n = self.needs_you_count();
            if n > 0
                && bar_item(ui, Icon::Person, &n.to_string(), t.error.fg, t, false)
                    .on_hover_text("Needs you")
                    .clicked()
            {
                run = Some(Cmd::Requests);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let logs = self.drawer == Some(Drawer::Logs);
                if bar_item(ui, Icon::Terminal, "", t.text_secondary, t, logs)
                    .on_hover_text("Logs")
                    .clicked()
                {
                    run = Some(Cmd::Panel(Drawer::Logs));
                }
                // The same numbers as the Runs and Context panels, from the same data.
                let cost = crate::fmt::usd(self.spent());
                bar_item(ui, Icon::Cost, &cost, t.text_secondary, t, false)
                    .on_hover_text("Spent in this project");
                let ctx_text = self
                    .context_percent()
                    .map_or("–".to_string(), |p| format!("{p:.0}%"));
                let pressed = self.drawer == Some(Drawer::Context);
                if bar_item(ui, Icon::Speed, &ctx_text, t.text_secondary, t, pressed)
                    .on_hover_text("How full Claude's memory is")
                    .clicked()
                {
                    run = Some(Cmd::Panel(Drawer::Context));
                }
                // The model slot only while models are shown: a chip icon and its real name.
                if self.show_models {
                    let name = self.chat.model_label();
                    bar_item(ui, Icon::Memory, &name, t.text_secondary, t, false)
                        .on_hover_text("Model");
                }
                // The mode: an icon, the word, and what Auto picked for the last message.
                // (This row runs right to left, so the parts go in last first.)
                let text = self.chat.mode_text();
                let tip = harness_core::words::mode_tip(self.chat.mode, self.chat.last_route);
                let picked = self
                    .chat
                    .last_route
                    .map(harness_core::words::route)
                    .unwrap_or(harness_core::words::mode(self.chat.mode));
                let parts: Vec<&str> = text.split(harness_core::words::MODE_SEP).collect();
                for (i, part) in parts.iter().enumerate().rev() {
                    ui.label(RichText::new(*part).size(12.0).color(t.text_secondary))
                        .on_hover_text(&tip);
                    if i > 0 {
                        icons::icon_colored(ui, Icon::ChevronRight, 12.0, t.text_secondary);
                    }
                }
                icons::icon_colored(ui, mode_icon(picked), 14.0, t.text_secondary);
            });
        });
        let r = ui.interact(
            ui.min_rect(),
            ui.id().with("status-summary"),
            Sense::hover(),
        );
        r.widget_info(move || {
            egui::WidgetInfo::labeled(egui::WidgetType::Label, true, summary.clone())
        });
        if tips {
            self.show_hints = true;
        }
        if let Some(c) = run {
            self.run_cmd(c);
        }
    }

    // ---- phone ----

    fn phone_bars(&mut self, ui: &mut Ui, t: &Tokens) {
        let title = match self.main {
            Main::Dashboard => "Dashboard".to_string(),
            Main::Chat => "Chat".into(),
            Main::Board => "Board".into(),
            Main::Runs => "Runs".into(),
            Main::Task(id) => format!("Task #{id}"),
            Main::Settings => "Settings".into(),
        };
        Panel::top("phone_bar")
            .exact_size(theme::PHONE_BAR_TOP)
            .frame(bar(t.surface_paper, Margin::symmetric(12, 0)))
            .show(ui, |ui| {
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.label(RichText::new(title).text_style(theme::h3()));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icons::icon_button_sized(ui, Icon::Search, "Search commands", 22.0, 44.0)
                            .clicked()
                        {
                            self.palette = Some(Palette::default());
                        }
                    });
                });
            });
        Panel::bottom("phone_bottom")
            .exact_size(theme::PHONE_BAR_BOTTOM)
            .frame(bar(t.surface_paper, Margin::symmetric(4, 0)))
            .show(ui, |ui| {
                let items: [(&str, Icon, Option<Main>); 5] = [
                    ("Dashboard", Icon::Dashboard, Some(Main::Dashboard)),
                    ("Chat", Icon::Chat, Some(Main::Chat)),
                    ("Board", Icon::Board, Some(Main::Board)),
                    ("Runs", Icon::Runs, Some(Main::Runs)),
                    ("More", Icon::MoreHoriz, None),
                ];
                ui.columns(5, |cols| {
                    for (col, (label, icon, main)) in cols.iter_mut().zip(items) {
                        let sel = main == Some(self.main);
                        let (rect, r) = col.allocate_exact_size(
                            egui::vec2(col.available_width(), theme::PHONE_BAR_BOTTOM),
                            Sense::click(),
                        );
                        let ink = if sel { t.accent_fg } else { t.text_secondary };
                        icons::paint(
                            col,
                            icon,
                            Rect::from_center_size(
                                Pos2::new(rect.center().x, rect.min.y + 18.0),
                                Vec2::splat(22.0),
                            ),
                            ink,
                        );
                        col.painter().text(
                            Pos2::new(rect.center().x, rect.min.y + 40.0),
                            Align2::CENTER_CENTER,
                            label,
                            FontId::new(12.0, egui::FontFamily::Proportional),
                            ink,
                        );
                        let name = format!("{label} phone tab");
                        r.widget_info(move || {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::Button,
                                true,
                                sel,
                                name.clone(),
                            )
                        });
                        if r.clicked() {
                            match main {
                                Some(m) if self.ws.is_some() || m == Main::Dashboard => {
                                    self.show_main(m)
                                }
                                Some(_) => {}
                                None => self.palette = Some(Palette::default()),
                            }
                        }
                    }
                });
            });
    }

    // ---- main area ----

    fn main_area(&mut self, ui: &mut Ui, class: Width, stage: Stage) {
        let t = *theme::current(ui.ctx());
        let pad = 16;
        if self.ws.is_none() {
            Frame::new()
                .inner_margin(Margin::symmetric(pad, 12))
                .show(ui, |ui| {
                    self.banner_ui(ui);
                    self.dashboard_view(ui, class);
                });
            return;
        }
        match stage {
            Stage::Checking => {
                ui.add_space(ui.available_height() * 0.3);
                ui.vertical_centered(|ui| {
                    ui.horizontal(|ui| {
                        ui.add_space((ui.available_width() / 2.0 - 140.0).max(0.0));
                        ui.spinner();
                        ui.label("Checking that you're signed in…");
                    });
                });
                return;
            }
            Stage::SetUp => {
                self.not_set_up(ui);
                return;
            }
            _ => {}
        }
        let fill_for_chat = t.surface_app;
        let _ = fill_for_chat;
        match self.main {
            Main::Dashboard => {
                Frame::new()
                    .inner_margin(Margin::symmetric(pad, 12))
                    .show(ui, |ui| {
                        self.banner_ui(ui);
                        self.dashboard_view(ui, class);
                    });
            }
            Main::Chat => {
                self.chat_view(ui, class);
            }
            Main::Board => {
                Frame::new()
                    .inner_margin(Margin::same(if class == Width::Phone { 16 } else { 12 }))
                    .show(ui, |ui| {
                        self.banner_ui(ui);
                        self.board_view(ui, class);
                    });
            }
            Main::Runs => {
                Frame::new()
                    .inner_margin(Margin::symmetric(pad, 12))
                    .show(ui, |ui| {
                        self.banner_ui(ui);
                        self.runs_view(ui, class);
                    });
            }
            Main::Task(id) => {
                Frame::new()
                    .inner_margin(Margin::symmetric(pad, 12))
                    .show(ui, |ui| self.task_view(ui, id));
            }
            Main::Settings => {
                self.settings_view(ui, class);
            }
        }
    }

    // ---- dialogs and overlays ----

    pub(crate) fn shell_dialogs(&mut self, ctx: &Context) {
        if self.show_hints {
            let hints = self.hints.clone();
            let t = *theme::current(ctx);
            let out = dialog(
                ctx,
                "tips_dialog",
                420.0,
                "Tips",
                |ui| {
                    for h in &hints {
                        ui.add(
                            egui::Label::new(RichText::new(&h.message).text_style(theme::dense()))
                                .wrap(),
                        );
                        ui.label(RichText::new(&h.target).size(12.0).color(t.text_secondary));
                        ui.add_space(6.0);
                    }
                },
                |_| {},
            );
            if out.closed {
                self.show_hints = false;
            }
        }
        if let Some(title) = self.add_task.clone() {
            let mut title = title;
            let mut result: Option<bool> = None;
            let out = dialog_with(ctx, "add_task_dialog", 420.0, "Add task", |ui, part| {
                if part == Part::Body {
                    let r = field(
                        ui,
                        "What should be done?",
                        &mut title,
                        "For example: A login page",
                    );
                    r.request_focus();
                    if r.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                        && !title.trim().is_empty()
                    {
                        result = Some(true);
                    }
                } else {
                    if primary_button_enabled(ui, "Add task", !title.trim().is_empty()).clicked() {
                        result = Some(true);
                    }
                    if button(ui, "Cancel").clicked() {
                        result = Some(false);
                    }
                }
            });
            if out.closed {
                result = Some(false);
            }
            match result {
                Some(true) => {
                    self.board.new_title = title;
                    self.add_task = None;
                    self.add_task_now();
                }
                Some(false) => self.add_task = None,
                None => self.add_task = Some(title),
            }
        }
        if self.sign_in_visible() {
            self.sign_in_dialog(ctx);
        }
        if let Some(key) = self.forget_confirm.clone() {
            let mut result: Option<bool> = None;
            let out = dialog(
                ctx,
                "forget_dialog",
                420.0,
                "Forget this project?",
                |ui| {
                    help(
                        ui,
                        "It is only removed from this list. Nothing on disk is deleted.",
                    );
                },
                |ui| {
                    if danger_button(ui, "Forget").clicked() {
                        result = Some(true);
                    }
                    if button(ui, "Cancel").clicked() {
                        result = Some(false);
                    }
                },
            );
            if out.closed {
                result = Some(false);
            }
            if let Some(ok) = result {
                self.forget_confirm = None;
                if ok {
                    let _ = self.cfg.registry.forget(&key);
                    self.dash.dirty = true;
                }
            }
        }
    }

    pub(crate) fn sign_in_visible(&self) -> bool {
        self.ws.is_some() && (self.stage() == Stage::SignIn || self.sign_in_open)
    }

    fn shell_overlays(&mut self, ctx: &Context) {
        if self.palette.is_some() {
            self.palette_ui(ctx);
        }
    }

    fn palette_ui(&mut self, ctx: &Context) {
        let t = *theme::current(ctx);
        let all = self.palette_commands();
        let Some(p) = self.palette.as_mut() else {
            return;
        };
        let q = p.query.to_lowercase();
        let rows: Vec<Spec> = all
            .into_iter()
            .filter(|c| q.is_empty() || c.label.to_lowercase().contains(&q))
            .collect();
        let (down, up, enter) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::Enter),
            )
        });
        if down && p.selected + 1 < rows.len() {
            p.selected += 1;
        }
        if up {
            p.selected = p.selected.saturating_sub(1);
        }
        p.selected = p.selected.min(rows.len().saturating_sub(1));
        let mut run: Option<Cmd> = None;
        let frame = Frame::new()
            .fill(t.surface_raised)
            .stroke(Stroke::new(1.0, t.border_hairline))
            .corner_radius(theme::RADIUS_PANEL)
            .shadow(t.shadow_dialog);
        let m = egui::Modal::new(egui::Id::new("palette"))
            .backdrop_color(t.scrim)
            .frame(frame)
            .show(ctx, |ui| {
                let w = 520.0f32.min(ctx.content_rect().width() - 24.0);
                ui.set_width(w);
                ui.spacing_mut().item_spacing.y = 0.0;
                Frame::new().inner_margin(Margin::same(8)).show(ui, |ui| {
                    ui.set_width(w - 16.0);
                    let r = text_field(ui, &mut p.query, "Type a command");
                    accessible_name(ui.ctx(), &r, "Command search");
                    r.request_focus();
                });
                hairline(ui);
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| {
                        ui.set_width(w);
                        ui.add_space(4.0);
                        if rows.is_empty() {
                            ui.label(
                                RichText::new("   Nothing matches")
                                    .size(12.0)
                                    .color(t.text_secondary),
                            );
                        }
                        for (i, c) in rows.iter().enumerate() {
                            let (rect, r) =
                                ui.allocate_exact_size(egui::vec2(w, 26.0), Sense::click());
                            if i == p.selected || r.hovered() {
                                ui.painter().rect_filled(
                                    rect.shrink2(egui::vec2(4.0, 0.0)),
                                    4,
                                    t.action_selected,
                                );
                            }
                            icons::paint(
                                ui,
                                c.icon,
                                Rect::from_center_size(
                                    Pos2::new(rect.min.x + 20.0, rect.center().y),
                                    Vec2::splat(16.0),
                                ),
                                t.text_secondary,
                            );
                            ui.painter().text(
                                Pos2::new(rect.min.x + 36.0, rect.center().y),
                                Align2::LEFT_CENTER,
                                &c.label,
                                FontId::new(13.0, egui::FontFamily::Proportional),
                                t.text_primary,
                            );
                            let name = format!("Run command {}", c.label);
                            r.widget_info(move || {
                                egui::WidgetInfo::labeled(
                                    egui::WidgetType::Button,
                                    true,
                                    name.clone(),
                                )
                            });
                            if r.clicked() {
                                run = Some(c.cmd);
                            }
                        }
                        ui.add_space(4.0);
                    });
            });
        if enter && run.is_none() {
            if let Some(c) = rows.get(self.palette.as_ref().map_or(0, |p| p.selected)) {
                run = Some(c.cmd);
            }
        }
        if m.should_close() {
            self.palette = None;
        } else if let Some(c) = run {
            self.palette = None;
            self.run_cmd(c);
        }
    }
}

/// The width of one ribbon command.
fn command_width(ui: &Ui, c: &Spec, labelled: bool) -> f32 {
    let mut w = 8.0 + 16.0 + 8.0;
    if labelled {
        let g = ui.painter().layout_no_wrap(
            c.label.clone(),
            FontId::new(13.0, egui::FontFamily::Proportional),
            Color32::WHITE,
        );
        w += 6.0 + g.size().x;
    }
    if c.menu {
        w += 18.0;
    }
    if c.badge > 0 {
        w += 24.0;
    }
    w
}

/// A ribbon tab: 34 high, bottom-aligned in the 40 row.
fn ribbon_tab(ui: &mut Ui, label: &str, selected: bool, contextual: bool, t: &Tokens) -> Response {
    let g = ui.painter().layout_no_wrap(
        label.to_string(),
        FontId::new(13.0, crate::fonts::semibold()),
        t.text_primary,
    );
    let w = g.size().x + 24.0;
    let (rect, r) = ui.allocate_exact_size(egui::vec2(w, theme::TAB_ROW), Sense::click());
    let tab = Rect::from_min_max(Pos2::new(rect.min.x, rect.min.y + 6.0), rect.max);
    let round = egui::CornerRadius {
        nw: 6,
        ne: 6,
        sw: 0,
        se: 0,
    };
    let (fill, ink, underline) = if contextual {
        (t.usage.bg, t.usage.fg, t.usage.solid)
    } else if selected {
        (t.surface_app, t.text_primary, t.accent_fg)
    } else {
        (Color32::TRANSPARENT, t.text_secondary, t.accent_fg)
    };
    if selected || contextual {
        ui.painter().rect_filled(tab, round, fill);
        ui.painter().rect_filled(
            Rect::from_min_size(
                Pos2::new(tab.min.x + 10.0, tab.max.y - 6.0),
                egui::vec2(tab.width() - 20.0, 2.0),
            ),
            0,
            underline,
        );
    } else if r.hovered() {
        ui.painter().rect_filled(tab, round, t.action_hover);
    }
    let font = if selected {
        FontId::new(13.0, crate::fonts::semibold())
    } else {
        FontId::new(13.0, egui::FontFamily::Proportional)
    };
    ui.painter().text(
        Pos2::new(tab.center().x, tab.center().y - 1.0),
        Align2::CENTER_CENTER,
        label,
        font,
        ink,
    );
    let name = label.to_string();
    r.widget_info(move || {
        egui::WidgetInfo::selected(egui::WidgetType::Button, true, selected, name.clone())
    });
    r
}

/// A status-bar item: icon 14 and 12 px text, quiet, pressed state for toggles.
fn bar_item(
    ui: &mut Ui,
    icon: Icon,
    text: &str,
    ink: Color32,
    t: &Tokens,
    pressed: bool,
) -> Response {
    let g = ui.painter().layout_no_wrap(
        text.to_string(),
        FontId::new(12.0, egui::FontFamily::Proportional),
        ink,
    );
    let w = 6.0
        + 14.0
        + if text.is_empty() {
            0.0
        } else {
            4.0 + g.size().x
        }
        + 6.0;
    let (rect, r) = ui.allocate_exact_size(egui::vec2(w, theme::STATUS_BAR), Sense::click());
    if pressed {
        ui.painter()
            .rect_filled(rect.shrink2(egui::vec2(0.0, 2.0)), 4, t.action_selected);
    } else if r.hovered() {
        ui.painter()
            .rect_filled(rect.shrink2(egui::vec2(0.0, 2.0)), 4, t.action_hover);
    }
    icons::paint(
        ui,
        icon,
        Rect::from_center_size(
            Pos2::new(rect.min.x + 13.0, rect.center().y),
            Vec2::splat(14.0),
        ),
        ink,
    );
    if !text.is_empty() {
        ui.painter().galley(
            Pos2::new(
                rect.min.x + 6.0 + 14.0 + 4.0,
                rect.center().y - g.size().y / 2.0,
            ),
            g,
            ink,
        );
    }
    r
}

/// The icon of a mode or of what a message was treated as.
fn mode_icon(word: &str) -> Icon {
    match word {
        "Chat" => Icon::ChatBubble,
        "Web search" => Icon::Search,
        "Code" => Icon::Terminal,
        _ => Icon::Lightbulb,
    }
}
