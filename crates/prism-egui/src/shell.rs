//! The window shell, PRISM's frame: a tab row (mark, folder switcher, ribbon tabs, command
//! search, bell, theme), the ribbon's command row, the main-area tab strip, the status header,
//! the sidebar, the main area, the detail panel, the bottom panel and the icon-first status bar.

use crate::app::{App, Drawer, Main, Palette, Ribbon, Stage};
use crate::commands::{Cmd, Spec};
use crate::icons::{self, Icon};
use crate::theme::{self, Tokens, Width};
use crate::widgets::*;
use egui::{
    Align, Align2, Color32, Context, FontId, Frame, Layout, Margin, Panel, Pos2, Rect, Response,
    RichText, Sense, Stroke, Ui, Vec2,
};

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
        self.ensure_runs();
        self.ensure_context();
        self.shortcuts(&ctx);
        let stage = self.stage();
        if stage == Stage::Main
            && self.ws.is_some()
            && (self.setup.dirty || self.setup.data.is_none())
        {
            self.refresh_setup();
        }
        self.toast_lift = 0.0;
        {
            Panel::top("tab_row")
                .exact_size(theme::TAB_ROW)
                .frame(bar(t.surface_paper, Margin::symmetric(12, 0)))
                .show(ui, |ui| self.tab_row(ui, &t));
            if !self.ribbon_collapsed {
                let short = ctx.content_rect().width() < 820.0;
                Panel::top("command_row")
                    .exact_size(theme::COMMAND_ROW)
                    .frame(bar(t.surface_app, Margin::symmetric(8, 0)))
                    .show(ui, |ui| self.command_row(ui, &t, short));
            }
            Panel::bottom("status_bar")
                .exact_size(theme::STATUS_BAR)
                .frame(bar(t.surface_paper, Margin::symmetric(12, 0)))
                .show(ui, |ui| self.status_bar(ui, &t));
        }
        if self.drawer.is_some() && self.ws.is_some() {
            Panel::bottom("drawer")
                .default_size(theme::DRAWER)
                .min_size(120.0)
                .max_size(600.0)
                .resizable(true)
                .frame(bar(t.surface_paper, Margin::ZERO))
                .show(ui, |ui| self.drawer_ui(ui, &t));
        }
        if self.ws.is_none() {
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
                    });
                });
        }
        if self.ws.is_some() {
            Panel::left("sidebar")
                .exact_size(if class == Width::Wide {
                    theme::SIDE_PANEL
                } else {
                    theme::SIDE_PANEL_NARROW
                })
                .frame(bar(t.surface_paper, Margin::symmetric(8, 8)))
                .show(ui, |ui| {
                    if self.main == Main::Settings && stage == Stage::Main {
                        self.settings_nav(ui, &t);
                    } else {
                        self.sidebar(ui, &t);
                    }
                });
        }
        let main_fill = t.surface_app;
        egui::CentralPanel::default()
            .frame(Frame::new().fill(main_fill))
            .show(ui, |ui| {
                self.main_rect = ui.max_rect();
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 4.0);
                // F-02: one permanent 32 px status row over the main area only, so nothing
                // jumps when a turn starts or ends.
                if self.header_needed() {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.;
                        let tabs = self.view_tabs();
                        let labelled = tabs
                            .iter()
                            .map(|c| command_width(ui, c, true) + 4.)
                            .sum::<f32>()
                            <= ui.available_width();
                        for tab in tabs {
                            if let Some(cmd) = ribbon_command(ui, &tab, labelled, &t) {
                                self.run_cmd(cmd);
                            }
                        }
                    });
                    let fill = if self.claude_signed_out() || self.pending_choice_count() > 0 {
                        t.error.bg
                    } else {
                        t.surface_paper
                    };
                    Frame::new()
                        .fill(fill)
                        .inner_margin(Margin::symmetric(16, 0))
                        .show(ui, |ui| {
                            ui.set_height(theme::STATUS_HEADER);
                            ui.set_width(ui.available_width());
                            self.status_header(ui, &t);
                        });
                }
                self.main_area(ui, stage);
            });
        self.dialogs(&ctx);
        self.shell_overlays(&ctx);
    }

    /// The window's keys (F-04, the terminal app's where they fit): Ctrl+K command search, F1
    /// Dashboard, F2 Chat, F3 Runs, F4 Settings, F6 Context use, F7 Logs, F12 the bottom panel,
    /// Ctrl+N new chat, Ctrl+L the message box.
    fn shortcuts(&mut self, ctx: &Context) {
        if ctx.memory(|m| m.top_modal_layer().is_some()) {
            return;
        }
        let open = ctx.input_mut(|i| {
            i.consume_key(egui::Modifiers::COMMAND, egui::Key::K)
                || i.consume_key(egui::Modifiers::CTRL, egui::Key::K)
        });
        if open {
            self.palette = Some(Palette::default());
        }
        if self.palette.is_some() || self.ws.is_none() {
            return;
        }
        let key = |k: egui::Key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
        let ctrl = |k: egui::Key| {
            ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::COMMAND, k)
                    || i.consume_key(egui::Modifiers::CTRL, k)
            })
        };
        if self.stage() == Stage::Main && self.main == Main::Chat {
            use egui::Key;
            if ctrl(Key::PageDown) {
                self.switch_chat(false);
            } else if ctrl(Key::PageUp) {
                self.switch_chat(true);
            } else if ctrl(Key::End) {
                self.chat.jump_latest = true;
                self.chat_focus();
            } else if ctrl(Key::O) {
                self.pick_attachments();
            } else if self.chat.is_waiting() && ctrl(Key::Period) {
                self.stop_waiting();
            } else if ctrl(Key::Period) && self.chat.is_busy() {
                self.chat.dialog = crate::views::chat::ChatDialog::Stop;
            } else if ctrl(Key::M) {
                if self.is_remote() {
                    self.run_cmd(Cmd::Go(crate::views::setup::Section::ModelsEffort));
                } else {
                    self.chat.picker = Some("Header model");
                }
            } else {
                for (key, mode) in [Key::Num1, Key::Num2, Key::Num3]
                    .into_iter()
                    .zip(prism_core::modes::Mode::ALL)
                {
                    if ctrl(key) && self.chat.mode.mode != mode {
                        self.set_mode(mode.word());
                    }
                }
            }
        }
        let run = if key(egui::Key::F1) {
            Some(Cmd::ShowDashboard)
        } else if key(egui::Key::F2) {
            Some(Cmd::ShowChat)
        } else if key(egui::Key::F3) {
            Some(Cmd::ShowRuns)
        } else if key(egui::Key::F4) {
            self.show_main(Main::Settings);
            None
        } else if key(egui::Key::F6) {
            Some(Cmd::Panel(Drawer::Context))
        } else if key(egui::Key::F7) {
            Some(Cmd::Panel(Drawer::Logs))
        } else if key(egui::Key::F12) {
            self.drawer = if self.drawer.is_some() {
                None
            } else {
                Some(Drawer::Context)
            };
            None
        } else if ctrl(egui::Key::N) {
            Some(Cmd::NewChat)
        } else if ctrl(egui::Key::L) {
            self.show_main(Main::Chat);
            self.chat_focus();
            None
        } else {
            None
        };
        if let Some(c) = run {
            self.run_cmd(c);
        }
    }

    // ---- tab row ----

    fn tab_row(&mut self, ui: &mut Ui, t: &Tokens) {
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
            r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, "Prism"));
            ui.add_space(2.0);
            self.folder_switcher(ui, t);
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.x = 2.0;
            // The tab is the page's owner (F-01); Settings needs a project (W-05).
            let on = self.ribbon();
            if ribbon_tab(ui, "Home", on == Ribbon::Home, t).clicked() {
                self.ribbon_collapsed = false;
                if on != Ribbon::Home {
                    let back = self.last_view;
                    self.show_main(back);
                }
            }
            if self.ws.is_some() && ribbon_tab(ui, "Settings", on == Ribbon::Settings, t).clicked()
            {
                self.ribbon_collapsed = false;
                self.show_main(Main::Settings);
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
                // Ctrl+K search box.
                let w = (ui.available_width() - 8.0).clamp(0.0, 300.0);
                if w > 120.0 {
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
                                t.border_control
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
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Project switcher")
        });
        let r = r.on_hover_text("Switch project");
        self.folder_menu(&r, t);
    }

    fn folder_menu(&mut self, r: &Response, t: &Tokens) {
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
        let mut path = false;
        egui::Popup::menu(r).width(280.0).show(|ui| {
            if menu_item(ui, Some(Icon::FolderOpen), "Open project…", true).clicked() {
                pick = true;
                ui.close();
            }
            if menu_item(ui, Some(Icon::Keyboard), "Type a folder path…", true).clicked() {
                path = true;
                ui.close();
            }
            if menu_item(ui, Some(Icon::Cloud), "Connect to a computer…", true).clicked() {
                connect = true;
                ui.close();
            }
            if !recent.is_empty() {
                ui.add_space(4.0);
                let (line, _) = ui.allocate_exact_size(egui::vec2(280.0, 1.0), Sense::hover());
                ui.painter().rect_filled(line, 0, t.border_hairline);
                ui.add_space(4.0);
                ui.label(RichText::new("  Recent").size(12.0).color(t.text_secondary));
            }
            for p in &recent {
                let name = crate::fmt::folder_name(p);
                let r = menu_item(ui, Some(Icon::FolderOpen), &name, true);
                let label = format!("Open recent project {name}");
                r.widget_info(move || {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label.clone())
                });
                if r.on_hover_text(crate::fmt::home_path(p)).clicked() {
                    open = Some(p.clone());
                    ui.close();
                }
            }
        });
        if path {
            self.type_folder_path();
        }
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
        let groups = self.ribbon_groups(self.ribbon());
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
                for c in g {
                    let w = command_width(ui, c, !short);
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
                    if let Some(cmd) = ribbon_command(ui, c, !short, t) {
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
                        if menu_item(ui, Some(c.icon), &c.label, true).clicked() {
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

    // ---- sidebar ----

    fn sidebar(&mut self, ui: &mut Ui, t: &Tokens) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                self.sidebar_chats_list(ui, t);
            });
    }

    fn saved_chats(&self) -> Vec<prism_core::topics::Index> {
        self.ws()
            .map(prism_core::topics::Index::all)
            .unwrap_or_default()
            .into_iter()
            .filter(|i| i.threads.iter().any(|t| !t.messages.is_empty()))
            .collect()
    }

    fn switch_chat(&mut self, backwards: bool) {
        let saved = self.saved_chats();
        let n = saved.len();
        if n == 0 {
            return;
        }
        let current = self.current_chat_id();
        let at = saved.iter().position(|i| Some(&i.chat) == current.as_ref());
        let next = if backwards {
            (at.unwrap_or(0) + n - 1) % n
        } else {
            (at.unwrap_or(n - 1) + 1) % n
        };
        if at != Some(next) {
            self.open_saved_chat(&saved[next].chat);
            self.chat_focus();
        }
    }

    /// The chats of this project, newest first (C-01): the one on screen, then every saved chat
    /// as a tree with its topics (`tree.rs`); chats older than a week sit under a closed
    /// "Earlier". A click reopens a chat, a topic opens the chat on that topic.
    fn sidebar_chats_list(&mut self, ui: &mut Ui, t: &Tokens) {
        let open = self.tree_project_row(ui, t);
        if open {
            ui.indent("project_chats", |ui| self.sidebar_chats_of_project(ui, t));
        }
        self.tree_other_projects(ui, t);
    }

    fn sidebar_chats_of_project(&mut self, ui: &mut Ui, t: &Tokens) {
        let current = self.current_chat_id();
        let saved = self.saved_chats();
        // The chat on screen first when it is not saved yet (a new chat).
        if current
            .as_ref()
            .is_none_or(|c| !saved.iter().any(|i| &i.chat == c))
        {
            let title = self
                .chat
                .first_message()
                .unwrap_or_else(|| "New chat".into());
            let row = crate::tree::tree_row(
                ui,
                t,
                &crate::tree::RowLook {
                    title: &title,
                    when: "now",
                    on: self.main == Main::Chat,
                    indent: 0.0,
                    arrow: None,
                    icon: Icon::ChatBubble,
                    name: format!("Open chat {title}"),
                    menu: false,
                    state: Some(self.chat_row_state("", true)),
                },
            );
            if row.r.clicked() || row.more.clicked() {
                self.show_main(Main::Chat);
            }
        }
        self.chat_tree(ui, t, &saved);
    }

    // ---- status header ----

    fn header_needed(&self) -> bool {
        // Permanent while a project is open (F-02: it used to come and go with each turn).
        self.ws.is_some() && self.stage() == Stage::Main
    }

    /// What waits for the person first: a run, the chat on screen, then a chat away (with its
    /// saved chat, which a click opens).
    pub(crate) fn pending_choice(&self) -> Option<(Main, String, Option<String>)> {
        if self.runs.pending.is_some() {
            return Some((
                Main::Runs,
                "A run stopped and waits for your choice".into(),
                None,
            ));
        }
        if let Some(reason) = self.chat.guard_reason() {
            return Some((Main::Chat, reason.into(), None));
        }
        self.away.iter().find_map(|c| {
            let reason = c.guard_reason()?;
            let topics = c.topics.as_ref()?;
            let name = crate::tree::chat_name(&topics.index);
            Some((
                Main::Chat,
                format!("{name}: {reason}"),
                Some(topics.index.chat.clone()),
            ))
        })
    }

    /// Go where the choice waits: its page, or the chat away that asks.
    pub(crate) fn go_to_choice(&mut self, page: Main, chat: Option<String>) {
        match chat {
            Some(chat) => self.open_saved_chat(&chat),
            None => self.show_main(page),
        }
    }

    /// The status row: Needs you (red, the reason and its one action), Working (yellow, Stop), or
    /// Idle (grey). The money shows only while a turn runs.
    fn status_header(&mut self, ui: &mut Ui, t: &Tokens) {
        let signed_out = self.claude_signed_out();
        let who = self.answering();
        let pending = self.pending_choice();
        let busy = self.chat.is_busy();
        let run_busy = self.runs.started.is_some() || self.runs.answering;
        let (sc, icon, word, sub) = if signed_out {
            (
                t.error,
                Icon::Person,
                "Needs you",
                "Claude needs you to sign in".to_string(),
            )
        } else if let Some((page, reason, away)) = &pending {
            // The chat card already shows the reason on its own page.
            let sub = if *page == Main::Chat && self.main == *page && away.is_none() {
                String::new()
            } else {
                reason.clone()
            };
            (t.error, Icon::Person, "Needs you", sub)
        } else if busy && self.chat.compacting() {
            (
                t.running,
                Icon::Running,
                "Working",
                "Shortening the conversation".to_string(),
            )
        } else if busy {
            (
                t.running,
                Icon::Running,
                "Working",
                format!("{who} is answering your message"),
            )
        } else if self.chat.writing_note() {
            (
                t.running,
                Icon::Running,
                "Working",
                format!("{who} is writing the handoff note"),
            )
        } else if run_busy {
            (
                t.running,
                Icon::Running,
                "Working",
                "A run is working".to_string(),
            )
        } else if self.plan.is_busy() {
            (
                t.running,
                Icon::Running,
                "Working",
                format!("{who} is writing the next part of your plan"),
            )
        } else {
            (t.waiting, Icon::Idle, "Idle", String::new())
        };
        let edge = Rect::from_min_size(
            ui.max_rect().left_top() - egui::vec2(16., 0.),
            egui::vec2(3., theme::STATUS_HEADER),
        );
        ui.painter().rect_filled(edge, 0, sc.solid);
        let pending = pending.map(|(page, _, away)| (page, away));
        let mut sign_in = false;
        let mut choose = None;
        let mut stop = false;
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if signed_out || pending.is_some() {
                badge(ui, icon, word, &sc);
            } else {
                icons::icon_colored(ui, icon, 16.0, sc.fg);
                ui.label(
                    RichText::new(word)
                        .size(13.0)
                        .family(crate::fonts::semibold())
                        .color(sc.fg),
                );
            }
            if !sub.is_empty() {
                ui.label(RichText::new(sub).size(13.0).color(t.text_primary));
            }
            // C-08: how long this answer has taken, from the first second (a long turn is not
            // a hang). The cost shows when the turn ends, under the answer.
            if let Some(since) = self
                .chat
                .busy_since()
                .or(self.runs.started)
                .or(self.plan.busy_since)
                .filter(|_| !signed_out && pending.is_none())
            {
                ui.label(
                    RichText::new(crate::fmt::elapsed(since.elapsed().as_secs()))
                        .size(12.0)
                        .color(t.text_secondary),
                );
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs(1));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if signed_out {
                    sign_in = primary_compact(ui, "Sign in", true).clicked();
                } else if let Some((page, away)) = pending
                    .clone()
                    .filter(|(page, away)| *page != self.main || away.is_some())
                {
                    if primary_compact(ui, "Choose", true).clicked() {
                        choose = Some((page, away));
                    }
                }
                if busy && button_compact(ui, "Stop", true).clicked() {
                    stop = true;
                }
                self.model_chip(ui, "Header model");
            });
        });
        if sign_in {
            self.sign_in_open = true;
        }
        if let Some((page, away)) = choose {
            self.go_to_choice(page, away);
        }
        if stop {
            self.chat.dialog = crate::views::chat::ChatDialog::Stop;
        }
    }

    // ---- bottom panel ----

    fn drawer_ui(&mut self, ui: &mut Ui, t: &Tokens) {
        let mut close = false;
        let mut refresh = false;
        let mut copied = false;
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
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icons::icon_button(ui, Icon::Close, "Close the panel").clicked() {
                    close = true;
                }
                if self.drawer == Some(Drawer::Context)
                    && icons::icon_button(ui, Icon::Refresh, "Refresh the panel").clicked()
                {
                    refresh = true;
                }
                // V-02: reporting a problem means copying the log.
                if self.drawer == Some(Drawer::Logs)
                    && button_compact(ui, "Copy all", !self.log.is_empty()).clicked()
                {
                    let text: Vec<String> = self
                        .log_times
                        .iter()
                        .zip(&self.log)
                        .map(|(time, line)| format!("{time} {line}"))
                        .collect();
                    ui.ctx().copy_text(text.join("\n"));
                    copied = true;
                }
            });
        }
        hairline(ui);
        if refresh {
            self.context.dirty = true;
        }
        if copied {
            self.toast("Logs copied");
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
            if let Some(ok) = self
                .signed_in()
                .filter(|_| !self.is_remote() && self.claude_active())
            {
                let (ic, col, txt) = if ok {
                    (Icon::CheckCircle, t.ok.fg, "Signed in")
                } else {
                    (Icon::Person, t.error.fg, "Not signed in")
                };
                // F-07: a word with the icon.
                let r = bar_item(
                    ui,
                    ic,
                    if ok { "Signed in" } else { "Sign in" },
                    col,
                    t,
                    false,
                );
                if !ok && r.clicked() {
                    self.sign_in_open = true;
                }
                let _ = r.on_hover_text(txt);
            }
            // Needs you or working, from every page.
            if let Some((page, reason, away)) = self.pending_choice() {
                let label = format!("Needs you {}", self.pending_choice_count());
                let r = bar_item(ui, Icon::Person, &label, t.error.fg, t, false);
                accessible_name(ui.ctx(), &r, &label);
                if r.on_hover_text(reason).clicked() {
                    self.go_to_choice(page, away);
                }
            } else if self.chat.is_busy() {
                bar_item(ui, Icon::Running, "Working", t.running.fg, t, false);
            } else if let Some(until) = &self.chat.held_limit {
                // Held by a usage limit: the kit's purple, a word and the reset when known.
                let label = prism_core::fallback::held_text(until);
                let r = bar_item(ui, Icon::Hourglass, &label, t.usage.fg, t, false);
                accessible_name(ui.ctx(), &r, &label);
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
                    .on_hover_text(format!("How full {}'s memory is", self.answering()))
                    .clicked()
                {
                    run = Some(Cmd::Panel(Drawer::Context));
                }
                if self.header_needed() {
                    let label = self.chat_label();
                    let r = bar_item(ui, Icon::Memory, &label, t.text_secondary, t, false);
                    self.model_popup(r, "Status model", &label);
                }
                // What the last message was treated as: an icon and the word.
                if let Some(k) = self.chat.last_route {
                    let word = prism_core::words::kind(k);
                    bar_item(ui, mode_icon(word), word, t.text_secondary, t, false)
                        .on_hover_text("What your last message was treated as");
                }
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

    // ---- main area ----

    fn main_area(&mut self, ui: &mut Ui, stage: Stage) {
        let t = *theme::current(ui.ctx());
        let pad = 16;
        if self.ws.is_none() {
            Frame::new()
                .inner_margin(Margin::symmetric(pad, 12))
                .show(ui, |ui| {
                    self.banner_ui(ui);
                    self.dashboard_view(ui);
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
                        self.dashboard_view(ui);
                    });
            }
            Main::Chat => {
                self.chat_view(ui);
            }
            Main::Runs => {
                Frame::new()
                    .inner_margin(Margin::symmetric(pad, 12))
                    .show(ui, |ui| {
                        self.banner_ui(ui);
                        self.runs_view(ui);
                    });
            }
            Main::Plan => {
                Frame::new()
                    .inner_margin(Margin::symmetric(pad, 12))
                    .show(ui, |ui| {
                        self.banner_ui(ui);
                        self.plan_view(ui);
                    });
            }
            Main::Board => {
                Frame::new()
                    .inner_margin(Margin::symmetric(pad, 12))
                    .show(ui, |ui| {
                        self.banner_ui(ui);
                        self.board_view(ui);
                    });
            }
            Main::Files => {
                Frame::new()
                    .inner_margin(Margin::symmetric(pad, 12))
                    .show(ui, |ui| {
                        self.banner_ui(ui);
                        self.files_view(ui);
                    });
            }
            Main::Settings => {
                self.settings_view(ui);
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
        if self.sign_in_visible() {
            self.sign_in_dialog(ctx);
        } else if self.fallback_step.is_some() {
            self.fallback_dialog(ctx);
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
                    if dialog_default(button(ui, "Cancel")).clicked() {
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
        // W-01: the dialog opens on the welcome screen too.
        self.stage() == Stage::SignIn || self.sign_in_open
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
        let rows: Vec<Spec> = all.into_iter().filter(|c| c.matches(&q)).collect();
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
        // F-05: it drops from the search field, top right, not into the middle of the page.
        let m = egui::Modal::new(egui::Id::new("palette"))
            .area(
                egui::Modal::default_area(egui::Id::new("palette"))
                    .anchor(Align2::RIGHT_TOP, egui::vec2(-12.0, 5.0)),
            )
            .backdrop_color(Color32::TRANSPARENT)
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
                    .max_height((ctx.content_rect().height() - 120.0).min(520.0))
                    .min_scrolled_height(520.0)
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
                            if i == p.selected {
                                r.scroll_to_me(None);
                            }
                            if i == p.selected {
                                selected_row(ui, rect.shrink2(egui::vec2(4.0, 0.0)), &t);
                            } else if r.hovered() {
                                ui.painter().rect_filled(
                                    rect.shrink2(egui::vec2(4.0, 0.0)),
                                    4,
                                    t.action_hover,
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
                            if let Some(k) = crate::commands::shortcut(c.cmd) {
                                ui.painter().text(
                                    Pos2::new(rect.max.x - 12.0, rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    k,
                                    FontId::new(12.0, egui::FontFamily::Proportional),
                                    t.text_secondary,
                                );
                            }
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

/// One ribbon command: icon, label, a pressed state for the page shown, a red count when
/// something there needs the person. Returns the command when clicked.
fn ribbon_command(ui: &mut Ui, c: &Spec, labelled: bool, t: &Tokens) -> Option<Cmd> {
    let w = command_width(ui, c, labelled);
    let (rect, r) = ui.allocate_exact_size(egui::vec2(w, 30.0), Sense::click());
    if ui.is_rect_visible(rect) {
        if c.pressed {
            ui.painter().rect_filled(rect, 4, t.surface_paper);
            ui.painter().hline(
                rect.x_range().shrink(4.),
                rect.bottom() - 1.,
                Stroke::new(2., t.accent_fg),
            );
        } else if r.hovered() {
            ui.painter().rect_filled(rect, 4, t.action_hover);
        }
        let mut x = rect.min.x + 8.0;
        icons::paint(
            ui,
            c.icon,
            Rect::from_center_size(Pos2::new(x + 8.0, rect.center().y), Vec2::splat(16.0)),
            t.text_primary,
        );
        x += 16.0;
        if labelled {
            x += 6.0;
            let g = ui.painter().layout_no_wrap(
                c.label.clone(),
                FontId::new(13.0, egui::FontFamily::Proportional),
                t.text_primary,
            );
            let (gw, gh) = (g.size().x, g.size().y);
            ui.painter()
                .galley(Pos2::new(x, rect.center().y - gh / 2.0), g, t.text_primary);
            x += gw;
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
    let (name, pressed) = (c.label.clone(), c.pressed);
    r.widget_info(move || {
        if pressed {
            egui::WidgetInfo::selected(egui::WidgetType::Button, true, true, name.clone())
        } else {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name.clone())
        }
    });
    let r = match (labelled, crate::commands::shortcut(c.cmd)) {
        (_, Some(k)) => r.on_hover_text(format!("{} ({k})", c.label)),
        (true, None) => r,
        (false, None) => r.on_hover_text(c.label.as_str()),
    };
    r.clicked().then_some(c.cmd)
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
    if c.badge > 0 {
        w += 24.0;
    }
    w
}

/// A ribbon tab: 34 high, bottom-aligned in the 40 row.
fn ribbon_tab(ui: &mut Ui, label: &str, selected: bool, t: &Tokens) -> Response {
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
    let ink = if selected {
        t.text_primary
    } else {
        t.text_secondary
    };
    if selected {
        ui.painter().rect_filled(tab, round, t.surface_app);
        ui.painter().rect_filled(
            Rect::from_min_size(
                Pos2::new(tab.min.x + 10.0, tab.max.y - 6.0),
                egui::vec2(tab.width() - 20.0, 2.0),
            ),
            0,
            t.accent_fg,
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
        _ => Icon::Lightbulb,
    }
}
