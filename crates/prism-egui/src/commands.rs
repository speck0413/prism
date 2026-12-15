//! One registry of commands. The ribbon draws them in groups and Ctrl+K searches them all. A
//! command that cannot run now is not listed.

use crate::app::{App, Drawer, Main, Ribbon};
use crate::icons::Icon;
use crate::views::setup::Section;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cmd {
    OpenFolder,
    TypePath,
    Connect,
    SignIn,
    Reload,
    NewChat,
    Remember,
    AddContext,
    ShowDashboard,
    ShowChat,
    ShowRuns,
    ShowPlan,
    ShowBoard,
    ShowFiles,
    Panel(Drawer),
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
    pub pressed: bool,
    pub badge: u32,
}

fn spec(cmd: Cmd, label: &str, icon: Icon) -> Spec {
    Spec {
        cmd,
        label: label.to_string(),
        icon,
        pressed: false,
        badge: 0,
    }
}

impl Spec {
    pub(crate) fn matches(&self, query: &str) -> bool {
        self.label.to_lowercase().contains(query)
            || (self.cmd == Cmd::Go(Section::ModelsEffort) && "harness".contains(query))
    }

    fn badge(mut self, n: u32) -> Self {
        self.badge = n;
        self
    }

    fn pressed(mut self, on: bool) -> Self {
        self.pressed = on;
        self
    }
}

/// The key of a command, shown in the palette and the ribbon's tooltips (F-04).
pub(crate) fn shortcut(cmd: Cmd) -> Option<&'static str> {
    Some(match cmd {
        Cmd::ShowDashboard => "F1",
        Cmd::ShowChat => "F2",
        Cmd::ShowRuns => "F3",
        Cmd::Go(Section::Checkup) => "F4",
        Cmd::Panel(Drawer::Context) => "F6",
        Cmd::Panel(Drawer::Logs) => "F7",
        Cmd::NewChat => "Ctrl+N",
        _ => return None,
    })
}

impl App {
    /// A run or chat waiting for a choice (N-01).
    pub(crate) fn pending_choice_count(&self) -> usize {
        usize::from(self.runs.pending.is_some())
            + self.chat.open_cards()
            + self.away.iter().map(|c| c.open_cards()).sum::<usize>()
    }

    fn folder_ready(&self) -> bool {
        self.ws.as_ref().is_some_and(|w| w.initialised)
    }

    pub(crate) fn view_tabs(&self) -> Vec<Spec> {
        let mut pages = vec![spec(Cmd::ShowDashboard, "Dashboard", Icon::Dashboard)
            .pressed(self.main == Main::Dashboard)];
        if self.folder_ready() {
            pages.push(spec(Cmd::ShowChat, "Chat", Icon::Chat).pressed(self.main == Main::Chat));
            pages.push(
                spec(Cmd::ShowPlan, "Plan it with me", Icon::List).pressed(self.main == Main::Plan),
            );
            pages
                .push(spec(Cmd::ShowBoard, "Board", Icon::Board).pressed(self.main == Main::Board));
            pages.push(
                spec(Cmd::ShowRuns, "Runs", Icon::Runs)
                    .pressed(self.main == Main::Runs)
                    .badge(u32::from(self.runs.pending.is_some())),
            );
        }
        pages
    }

    /// The ribbon of a tab, in groups. Only what can run now is listed (W-05): with no project
    /// open the row is short instead of grey.
    pub(crate) fn ribbon_groups(&self, tab: Ribbon) -> Vec<Vec<Spec>> {
        let open = self.folder_ready();
        let reload = spec(Cmd::Reload, "Reload everything", Icon::Refresh);
        let mut groups = match tab {
            Ribbon::Home => {
                let mut first = vec![spec(Cmd::OpenFolder, "Open project…", Icon::FolderOpen)];
                let mut chat = Vec::new();
                if open {
                    first.push(reload);
                    chat = vec![
                        spec(Cmd::NewChat, "New chat", Icon::Add),
                        spec(Cmd::Remember, "Remember…", Icon::Lightbulb),
                        spec(Cmd::AddContext, "Add context…", Icon::NoteAdd),
                        // A ribbon command, not a tab: the tab row is full in a narrow window.
                        spec(Cmd::ShowFiles, "Files", Icon::File).pressed(self.main == Main::Files),
                    ];
                } else {
                    first.extend(self.view_tabs());
                }
                vec![first, chat]
            }
            Ribbon::Settings => {
                let mut v = vec![spec(
                    Cmd::Go(Section::Checkup),
                    "Check setup",
                    Icon::CheckCircle,
                )];
                if open {
                    v.push(reload);
                }
                vec![v]
            }
        };
        groups.retain(|g| !g.is_empty());
        groups
    }

    /// Everything Ctrl+K can run now (F-05): the ribbon's commands, the panels, every settings
    /// page, the look, and the things that otherwise sit in a menu.
    pub(crate) fn palette_commands(&self) -> Vec<Spec> {
        let mut out: Vec<Spec> = self
            .ribbon_groups(Ribbon::Home)
            .into_iter()
            .flatten()
            .collect();
        if self.folder_ready() {
            out.extend(self.view_tabs());
        }
        out.push(spec(Cmd::TypePath, "Type a folder path…", Icon::Keyboard));
        out.push(spec(Cmd::Connect, "Connect to a computer…", Icon::Cloud));
        if self.claude_signed_out()
            || (!self.is_remote() && matches!(self.auth, Some(crate::auth::Status::NotInstalled)))
        {
            out.push(spec(Cmd::SignIn, "Sign in", Icon::Person));
        }
        if self.ws.is_some() {
            out.push(spec(
                Cmd::Panel(Drawer::Context),
                "Context use",
                Icon::Speed,
            ));
            out.push(spec(Cmd::Panel(Drawer::Logs), "Logs", Icon::Terminal));
        }
        if self.folder_ready() {
            for s in Section::all(self.show_models) {
                out.push(spec(
                    Cmd::Go(s),
                    &format!("Settings: {}", s.name()),
                    s.icon(),
                ));
            }
            out.push(spec(
                Cmd::ShowModels,
                if self.show_models {
                    "Hide model details"
                } else {
                    "Show model details"
                },
                Icon::Robot,
            ));
        }
        for (label, p) in [
            ("Light theme", egui::ThemePreference::Light),
            ("Dark theme", egui::ThemePreference::Dark),
            ("Theme: match my computer", egui::ThemePreference::System),
        ] {
            out.push(spec(Cmd::SetTheme(p), label, Icon::LightMode));
        }
        out.push(spec(Cmd::Smaller, "Smaller text", Icon::Minus));
        out.push(spec(Cmd::Larger, "Larger text", Icon::Add));
        out
    }

    pub(crate) fn run_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::OpenFolder => self.pick_folder(),
            Cmd::TypePath => self.type_folder_path(),
            Cmd::Connect => self.open_connect_dialog(),
            Cmd::SignIn => self.sign_in_open = true,
            Cmd::Reload => self.reload_everything(),
            Cmd::NewChat => {
                self.new_chat();
                self.show_main(Main::Chat);
            }
            Cmd::Remember => {
                self.chat.dialog = crate::views::chat::ChatDialog::Remember(String::new())
            }
            Cmd::AddContext => self.open_add_context(),
            Cmd::ShowDashboard => self.show_main(Main::Dashboard),
            Cmd::ShowChat => self.show_main(Main::Chat),
            Cmd::ShowRuns => self.show_main(Main::Runs),
            Cmd::ShowPlan => self.show_main(Main::Plan),
            Cmd::ShowBoard => self.show_main(Main::Board),
            Cmd::ShowFiles => self.show_main(Main::Files),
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
                if s == Section::Checkup && !self.is_remote() {
                    self.check_auth();
                }
                self.setup.section = s;
                self.setup.query.clear();
                self.show_main(Main::Settings);
            }
        }
    }

    pub(crate) fn set_zoom(&mut self, delta: f32) {
        let z = (self.settings.zoom + delta).clamp(0.7, 2.0);
        if (z - self.settings.zoom).abs() > f32::EPSILON {
            self.settings.zoom = z;
            self.bus_ctx().set_zoom_factor(z);
            self.settings.save(&self.cfg.config_dir);
        }
    }
}
