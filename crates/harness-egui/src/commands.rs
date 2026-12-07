//! One registry of commands. The ribbon draws them in groups and Ctrl+K searches them. A command
//! that cannot run stays visible with the reason as its tooltip.

use crate::app::{App, Drawer, Main, Ribbon};
use crate::icons::Icon;
use crate::views::setup::Section;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cmd {
    OpenFolder,
    Reload,
    NewChat,
    Commands,
    Remember,
    AddContext,
    ShowDashboard,
    ShowChat,
    ShowRuns,
    Panel(Drawer),
    ThemeMenu,
    SetTheme(egui::ThemePreference),
    Smaller,
    Larger,
    ShowModels,
    Go(Section),
}

#[derive(Clone, Debug)]
pub(crate) struct Spec {
    pub cmd: Cmd,
    pub label: String,
    pub icon: Icon,
    pub enabled: bool,
    pub why: &'static str,
    pub pressed: bool,
    pub menu: bool,
    pub badge: u32,
    /// Shown as an icon only in the ribbon (PRISM's Settings "Go to" group).
    pub icon_only: bool,
}

fn spec(cmd: Cmd, label: &str, icon: Icon) -> Spec {
    Spec {
        cmd,
        label: label.to_string(),
        icon,
        enabled: true,
        why: "",
        pressed: false,
        menu: false,
        badge: 0,
        icon_only: false,
    }
}

impl Spec {
    fn when(mut self, ok: bool, why: &'static str) -> Self {
        if !ok {
            self.enabled = false;
            self.why = why;
        }
        self
    }
    fn badge(mut self, n: u32) -> Self {
        self.badge = n;
        self
    }

    fn pressed(mut self, on: bool) -> Self {
        self.pressed = on;
        self
    }
    fn menu(mut self) -> Self {
        self.menu = true;
        self
    }
}

/// The key of a command, shown in the palette and the ribbon's tooltips (F-04).
pub(crate) fn shortcut(cmd: Cmd) -> Option<&'static str> {
    Some(match cmd {
        Cmd::ShowDashboard => "F1",
        Cmd::ShowChat => "F2",
        Cmd::ShowRuns => "F3",
        Cmd::Go(_) => "F4",
        Cmd::Panel(Drawer::Context) => "F6",
        Cmd::Panel(Drawer::Logs) => "F7",
        Cmd::NewChat => "Ctrl+N",
        _ => return None,
    })
}

pub(crate) struct Group {
    pub cmds: Vec<Spec>,
}

impl App {
    /// What needs the person: a missing sign-in, a run that waits for a choice (N-01).
    pub(crate) fn needs_you_count(&self) -> usize {
        usize::from(self.signed_in() == Some(false)) + usize::from(self.runs.pending.is_some())
    }

    fn folder_ready(&self) -> bool {
        self.ws.as_ref().is_some_and(|w| w.initialised)
    }

    pub(crate) fn ribbon_groups(&self, tab: Ribbon) -> Vec<Group> {
        let open = self.folder_ready();
        let first = "Open a folder first";
        match tab {
            Ribbon::Home => vec![
                Group {
                    cmds: vec![
                        spec(Cmd::OpenFolder, "Open folder…", Icon::FolderOpen).menu(),
                        spec(Cmd::Reload, "Reload everything", Icon::Refresh).when(open, first),
                    ],
                },
                Group {
                    cmds: vec![
                        spec(Cmd::NewChat, "New chat", Icon::Add).when(open, first),
                        spec(Cmd::Commands, "Commands…", Icon::List)
                            .menu()
                            .when(open, first),
                        spec(Cmd::AddContext, "Add context…", Icon::NoteAdd).when(open, first),
                    ],
                },
                Group {
                    cmds: vec![
                        spec(Cmd::ShowDashboard, "Dashboard", Icon::Dashboard)
                            .pressed(self.main == Main::Dashboard),
                        spec(Cmd::ShowChat, "Chat", Icon::Chat)
                            .pressed(self.main == Main::Chat)
                            .when(open, first),
                        spec(Cmd::ShowRuns, "Runs", Icon::Runs)
                            .pressed(self.main == Main::Runs)
                            .badge(u32::from(self.runs.pending.is_some()))
                            .when(open, first),
                    ],
                },
            ],
            Ribbon::View => vec![
                Group {
                    cmds: vec![
                        spec(Cmd::Panel(Drawer::Context), "Context use", Icon::Speed)
                            .pressed(self.drawer == Some(Drawer::Context))
                            .when(open, first),
                        spec(Cmd::Panel(Drawer::Logs), "Logs", Icon::Terminal)
                            .pressed(self.drawer == Some(Drawer::Logs)),
                    ],
                },
                Group {
                    cmds: vec![
                        spec(Cmd::ThemeMenu, "Theme", Icon::LightMode).menu(),
                        spec(Cmd::Smaller, "Smaller text", Icon::Minus),
                        spec(Cmd::Larger, "Larger text", Icon::Add),
                    ],
                },
                Group {
                    cmds: vec![spec(Cmd::ShowModels, "Show model choices", Icon::Robot)
                        .pressed(self.show_models)
                        .when(open, first)],
                },
            ],
            // One entry point to Settings (the app-bar tab); its own nav lives on the page.
            Ribbon::Settings => vec![Group {
                cmds: vec![
                    spec(Cmd::Go(Section::Checkup), "Check setup", Icon::CheckCircle),
                    spec(Cmd::Reload, "Reload everything", Icon::Refresh).when(open, first),
                ],
            }],
        }
    }

    /// Everything Ctrl+K can run: every ribbon command that works now, plus the items of the
    /// menus (remember, themes).
    pub(crate) fn palette_commands(&self) -> Vec<Spec> {
        let mut out: Vec<Spec> = Vec::new();
        for tab in [Ribbon::Home, Ribbon::View, Ribbon::Settings] {
            for g in self.ribbon_groups(tab) {
                for c in g.cmds {
                    if c.enabled && !matches!(c.cmd, Cmd::Commands | Cmd::ThemeMenu) {
                        out.push(c);
                    }
                }
            }
        }
        if self.folder_ready() {
            for s in Section::all(self.show_models) {
                out.push(spec(
                    Cmd::Go(s),
                    &format!("Open settings: {}", s.name()),
                    s.icon(),
                ));
            }
            out.push(spec(Cmd::Remember, "Remember something…", Icon::Lightbulb));
        }
        for (label, p) in [
            ("Light theme", egui::ThemePreference::Light),
            ("Dark theme", egui::ThemePreference::Dark),
            ("Match my computer", egui::ThemePreference::System),
        ] {
            out.push(spec(Cmd::SetTheme(p), label, Icon::LightMode));
        }
        out.dedup_by(|a, b| a.cmd == b.cmd);
        out
    }

    pub(crate) fn run_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::OpenFolder => self.pick_folder(),
            Cmd::Reload => self.reload_everything(),
            Cmd::NewChat => {
                self.new_chat();
                self.show_main(Main::Chat);
            }
            Cmd::Commands | Cmd::ThemeMenu => {}
            Cmd::Remember => {
                self.chat.dialog = crate::views::chat::ChatDialog::Remember(String::new())
            }
            Cmd::AddContext => self.open_add_context(),
            Cmd::ShowDashboard => self.show_main(Main::Dashboard),
            Cmd::ShowChat => self.show_main(Main::Chat),
            Cmd::ShowRuns => self.show_main(Main::Runs),
            Cmd::Panel(d) => {
                self.drawer = if self.drawer == Some(d) {
                    None
                } else {
                    Some(d)
                };
                if self.drawer == Some(Drawer::Context) {
                    self.context.dirty = true;
                }
            }
            Cmd::SetTheme(p) => {
                let ctx = self.bus_ctx();
                self.set_look(&ctx, |l| l.preference = p);
            }
            Cmd::Smaller => self.set_zoom(-0.1),
            Cmd::Larger => self.set_zoom(0.1),
            Cmd::ShowModels => {
                let on = !self.show_models;
                self.toggle_show_models(on);
                self.setup.dirty = true;
            }
            Cmd::Go(s) => {
                self.setup.section = s;
                self.setup.query.clear();
                self.show_main(Main::Settings);
            }
        }
    }

    fn set_zoom(&mut self, delta: f32) {
        let z = (self.settings.zoom + delta).clamp(0.7, 2.0);
        if (z - self.settings.zoom).abs() > f32::EPSILON {
            self.settings.zoom = z;
            self.bus_ctx().set_zoom_factor(z);
            self.settings.save(&self.cfg.config_dir);
        }
    }
}
