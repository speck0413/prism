//! One registry of commands. The ribbon draws them in groups, Ctrl+K searches them, and the card
//! menu and the contextual Task tab reuse the same ids. A command that cannot run stays visible
//! with the reason as its tooltip.

use crate::app::{App, Drawer, Main, Ribbon};
use crate::icons::Icon;
use crate::views::setup::Section;
use harness_core::board::Card;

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
    ShowBoard,
    ShowRuns,
    Requests,
    AddTask,
    RunNow,
    Retry,
    Approve,
    Reject,
    Feedback,
    History,
    Conversation,
    Move,
    Details,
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
    fn pressed(mut self, on: bool) -> Self {
        self.pressed = on;
        self
    }
    fn menu(mut self) -> Self {
        self.menu = true;
        self
    }
}

pub(crate) struct Group {
    pub name: &'static str,
    pub cmds: Vec<Spec>,
}

impl App {
    pub(crate) fn selected_card(&self) -> Option<Card> {
        let id = self.board.selected?;
        self.board
            .data()
            .and_then(|b| b.cards.iter().find(|c| c.id == id).cloned())
    }

    pub(crate) fn needs_you_count(&self) -> usize {
        self.board.data().map_or(0, |b| {
            b.cards.iter().filter(|c| c.waiting_for_human).count()
        })
    }

    fn folder_ready(&self) -> bool {
        self.ws.as_ref().is_some_and(|w| w.initialised)
    }

    pub(crate) fn ribbon_groups(&self, tab: Ribbon) -> Vec<Group> {
        let open = self.folder_ready();
        let first = "Open a folder first";
        let card = self.selected_card();
        let picked = card.is_some();
        let pick = "Select a task first";
        match tab {
            Ribbon::Home => vec![
                Group {
                    name: "Folder",
                    cmds: vec![
                        spec(Cmd::OpenFolder, "Open folder…", Icon::FolderOpen).menu(),
                        spec(Cmd::Reload, "Reload everything", Icon::Refresh).when(open, first),
                    ],
                },
                Group {
                    name: "Chat",
                    cmds: vec![
                        spec(Cmd::NewChat, "New chat", Icon::Add).when(open, first),
                        spec(Cmd::Commands, "Commands…", Icon::List)
                            .menu()
                            .when(open, first),
                        spec(Cmd::AddContext, "Add context…", Icon::NoteAdd).when(open, first),
                    ],
                },
                Group {
                    name: "Views",
                    cmds: vec![
                        spec(Cmd::ShowDashboard, "Dashboard", Icon::Dashboard)
                            .pressed(self.main == Main::Dashboard),
                        spec(Cmd::ShowChat, "Chat", Icon::Chat)
                            .pressed(self.main == Main::Chat)
                            .when(open, first),
                        spec(Cmd::ShowBoard, "Board", Icon::Board)
                            .pressed(self.main == Main::Board)
                            .when(open, first),
                        spec(Cmd::ShowRuns, "Runs", Icon::Runs)
                            .pressed(self.main == Main::Runs)
                            .when(open, first),
                    ],
                },
                Group {
                    name: "Needs you",
                    cmds: vec![{
                        let mut s = spec(Cmd::Requests, "Requests", Icon::Person).when(open, first);
                        s.badge = self.needs_you_count() as u32;
                        s
                    }],
                },
            ],
            Ribbon::Tasks => vec![
                Group {
                    name: "Task",
                    cmds: vec![
                        spec(Cmd::AddTask, "Add task…", Icon::Add).when(open, first),
                        spec(Cmd::RunNow, "Run now", Icon::PlayArrow).when(
                            card.as_ref().is_some_and(|c| c.state != "done"),
                            if picked { "This task is done" } else { pick },
                        ),
                        spec(Cmd::Retry, "Retry", Icon::Retry).when(
                            card.as_ref().is_some_and(|c| c.state == "blocked"),
                            if picked {
                                "Only a blocked task can try again"
                            } else {
                                pick
                            },
                        ),
                    ],
                },
                Group {
                    name: "Decide",
                    cmds: vec![
                        spec(Cmd::Approve, "Approve", Icon::CheckCircle).when(
                            card.as_ref().is_some_and(|c| c.waiting_for_human),
                            if picked {
                                "Only a task waiting for you can be approved"
                            } else {
                                pick
                            },
                        ),
                        spec(Cmd::Reject, "Reject…", Icon::Block).when(
                            card.as_ref().is_some_and(|c| c.waiting_for_human),
                            if picked {
                                "Only a task waiting for you can be sent back"
                            } else {
                                pick
                            },
                        ),
                    ],
                },
                Group {
                    name: "Notes",
                    cmds: vec![
                        spec(Cmd::Feedback, "Give feedback…", Icon::NoteAdd).when(picked, pick),
                        spec(Cmd::History, "Status and history", Icon::History).when(picked, pick),
                    ],
                },
            ],
            Ribbon::View => vec![
                Group {
                    name: "Panels",
                    cmds: vec![
                        spec(Cmd::Panel(Drawer::Context), "Context use", Icon::Memory)
                            .pressed(self.drawer == Some(Drawer::Context))
                            .when(open, first),
                        spec(Cmd::Panel(Drawer::Logs), "Logs", Icon::Terminal)
                            .pressed(self.drawer == Some(Drawer::Logs)),
                        spec(Cmd::Panel(Drawer::History), "History", Icon::History)
                            .pressed(self.drawer == Some(Drawer::History)),
                    ],
                },
                Group {
                    name: "Look",
                    cmds: vec![
                        spec(Cmd::ThemeMenu, "Theme", Icon::LightMode).menu(),
                        spec(Cmd::Smaller, "Smaller text", Icon::Close),
                        spec(Cmd::Larger, "Larger text", Icon::Add),
                    ],
                },
                Group {
                    name: "Advanced",
                    cmds: vec![spec(Cmd::ShowModels, "Show model choices", Icon::Robot)
                        .pressed(self.show_models)
                        .when(open, first)],
                },
            ],
            Ribbon::Settings => {
                let mut goto: Vec<Spec> = Section::all(self.show_models)
                    .into_iter()
                    .map(|s| {
                        let mut c = spec(Cmd::Go(s), s.name(), s.icon())
                            .pressed(self.setup.section == s && self.main == Main::Settings)
                            .when(open, first);
                        c.icon_only = true;
                        c
                    })
                    .collect();
                if let Some(f) = goto.first_mut() {
                    f.icon_only = false;
                }
                vec![
                    Group {
                        name: "Go to",
                        cmds: goto,
                    },
                    Group {
                        name: "Check",
                        cmds: vec![
                            spec(Cmd::Reload, "Reload everything", Icon::Refresh).when(open, first)
                        ],
                    },
                ]
            }
            Ribbon::Task => {
                let Some(c) = card else { return Vec::new() };
                let mut v = vec![
                    spec(Cmd::Details, "Open details", Icon::Info),
                    spec(Cmd::Conversation, "Open conversation", Icon::Chat),
                    spec(Cmd::Feedback, "Give feedback…", Icon::NoteAdd),
                    spec(Cmd::History, "Status and history", Icon::History),
                    spec(Cmd::Move, "Move to…", Icon::ChevronRight),
                ];
                if c.waiting_for_human {
                    v.push(spec(Cmd::Approve, "Approve", Icon::CheckCircle));
                    v.push(spec(Cmd::Reject, "Reject…", Icon::Block));
                }
                if c.state == "blocked" {
                    v.push(spec(Cmd::Retry, "Retry", Icon::Retry));
                }
                if c.state != "done" {
                    v.push(spec(Cmd::RunNow, "Run now", Icon::PlayArrow));
                }
                vec![Group {
                    name: "Task",
                    cmds: v,
                }]
            }
        }
    }

    /// Everything Ctrl+K can run: every ribbon command that works now, plus the items of the
    /// menus (remember, themes).
    pub(crate) fn palette_commands(&self) -> Vec<Spec> {
        let mut out: Vec<Spec> = Vec::new();
        for tab in [Ribbon::Home, Ribbon::Tasks, Ribbon::View, Ribbon::Settings] {
            for g in self.ribbon_groups(tab) {
                for c in g.cmds {
                    if c.enabled && !matches!(c.cmd, Cmd::Commands | Cmd::ThemeMenu) {
                        out.push(c);
                    }
                }
            }
        }
        if self.folder_ready() {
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
            Cmd::ShowBoard => self.show_main(Main::Board),
            Cmd::ShowRuns => self.show_main(Main::Runs),
            Cmd::Requests => {
                self.show_main(Main::Board);
                if let Some(c) = self
                    .board
                    .data()
                    .and_then(|b| b.cards.iter().find(|c| c.waiting_for_human).cloned())
                {
                    self.select_card(c.id);
                }
                self.requests_open = true;
            }
            Cmd::AddTask => self.add_task = Some(String::new()),
            Cmd::RunNow => self.card_act(crate::views::board::Act::RunNow),
            Cmd::Retry => self.card_act(crate::views::board::Act::Retry),
            Cmd::Approve => self.card_act(crate::views::board::Act::Approve),
            Cmd::Reject => self.card_act(crate::views::board::Act::Reject),
            Cmd::Feedback => self.card_act(crate::views::board::Act::Feedback),
            Cmd::Move => self.card_act(crate::views::board::Act::Move),
            Cmd::Conversation => self.card_act(crate::views::board::Act::Conversation),
            Cmd::History => {
                self.drawer = Some(Drawer::History);
                self.board.detail_dirty = true;
            }
            Cmd::Details => self.requests_open = true,
            Cmd::Panel(d) => {
                self.drawer = if self.drawer == Some(d) {
                    None
                } else {
                    Some(d)
                };
                if self.drawer == Some(Drawer::Context) {
                    self.context.dirty = true;
                }
                if self.drawer == Some(Drawer::History) {
                    self.board.detail_dirty = true;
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
