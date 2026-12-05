//! The one list of commands: the command row under the tab row shows the selected ribbon tab's
//! commands, Ctrl+K searches all of them, and the mouse clicks both.

use super::app::{Cmd, Panel, Ribbon, Section, View};
use super::board::Act;

pub struct CmdDef {
    pub cmd: Cmd,
    pub ribbon: Ribbon,
    /// Commands of one group sit together; groups are separated by a bar.
    pub group: u8,
    pub label: &'static str,
    /// The key that does it; empty when there is none.
    pub key: &'static str,
}

const fn d(cmd: Cmd, ribbon: Ribbon, group: u8, label: &'static str, key: &'static str) -> CmdDef {
    CmdDef {
        cmd,
        ribbon,
        group,
        label,
        key,
    }
}

pub const CMDS: &[CmdDef] = &[
    d(Cmd::Go(View::Dashboard), Ribbon::Home, 0, "Dashboard", "F1"),
    d(Cmd::Go(View::Chat), Ribbon::Home, 0, "Chat", "F2"),
    d(Cmd::Go(View::Board), Ribbon::Home, 0, "Board", "F3"),
    d(Cmd::Go(View::Runs), Ribbon::Home, 0, "Runs", "F4"),
    d(Cmd::ReloadAll, Ribbon::Home, 1, "Reload everything", ""),
    d(Cmd::AddTask, Ribbon::Tasks, 0, "Add task…", ""),
    d(Cmd::Task(Act::RunNow), Ribbon::Tasks, 0, "Run now", ""),
    d(Cmd::Task(Act::Retry), Ribbon::Tasks, 0, "Retry", ""),
    d(
        Cmd::Review,
        Ribbon::Tasks,
        1,
        "Review what is waiting",
        "F9",
    ),
    d(Cmd::MakeTask, Ribbon::Tasks, 3, "Make this a task", ""),
    d(Cmd::Task(Act::Approve), Ribbon::Tasks, 1, "Approve", ""),
    d(Cmd::Task(Act::Reject), Ribbon::Tasks, 1, "Reject…", ""),
    d(
        Cmd::Task(Act::Feedback),
        Ribbon::Tasks,
        2,
        "Give feedback…",
        "",
    ),
    d(
        Cmd::Task(Act::History),
        Ribbon::Tasks,
        2,
        "Status and history",
        "",
    ),
    d(
        Cmd::Task(Act::Conversation),
        Ribbon::Tasks,
        2,
        "View conversation",
        "",
    ),
    d(
        Cmd::ShowPanel(Panel::Context),
        Ribbon::View,
        0,
        "Context use",
        "F6",
    ),
    d(Cmd::ShowPanel(Panel::Logs), Ribbon::View, 0, "Logs", "F7"),
    d(
        Cmd::ShowPanel(Panel::History),
        Ribbon::View,
        0,
        "History",
        "F8",
    ),
    d(
        Cmd::TogglePanel,
        Ribbon::View,
        0,
        "Show or hide panel",
        "F12",
    ),
    d(Cmd::ToggleSidebar, Ribbon::View, 1, "Sidebar", "Ctrl+B"),
    d(
        Cmd::ToggleTheme,
        Ribbon::View,
        1,
        "Light or dark theme",
        "Ctrl+T",
    ),
    d(Cmd::ToggleDetails, Ribbon::View, 2, "Details", "Ctrl+D"),
    d(Cmd::CycleMode, Ribbon::View, 3, "Next chat mode", "Alt+M"),
    d(
        Cmd::CycleTier,
        Ribbon::View,
        3,
        "Workflow for the next Code request",
        "Alt+W",
    ),
    d(Cmd::ToggleModels, Ribbon::View, 2, "Show model choices", ""),
    d(
        Cmd::Section(Section::Memory),
        Ribbon::Settings,
        0,
        "Memory",
        "",
    ),
    d(
        Cmd::Section(Section::Mcp),
        Ribbon::Settings,
        0,
        "MCP servers",
        "",
    ),
    d(
        Cmd::Section(Section::Agents),
        Ribbon::Settings,
        0,
        "Subagents",
        "",
    ),
    d(
        Cmd::Section(Section::Skills),
        Ribbon::Settings,
        0,
        "Skills",
        "",
    ),
    d(
        Cmd::Section(Section::Extensions),
        Ribbon::Settings,
        0,
        "Extensions",
        "",
    ),
    d(
        Cmd::Section(Section::Workflows),
        Ribbon::Settings,
        0,
        "Workflows",
        "",
    ),
    d(
        Cmd::Section(Section::Models),
        Ribbon::Settings,
        0,
        "Models",
        "",
    ),
    d(
        Cmd::Section(Section::Options),
        Ribbon::Settings,
        0,
        "Options",
        "",
    ),
    d(
        Cmd::ReloadAll,
        Ribbon::Settings,
        1,
        "Reload everything",
        "R",
    ),
    d(Cmd::OpenRemote, Ribbon::Home, 1, "Open remote…", ""),
    d(Cmd::Quit, Ribbon::Home, 2, "Quit", "Ctrl+Q"),
];
