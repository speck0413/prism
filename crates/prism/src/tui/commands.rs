//! The one list of commands: the command row under the tab row shows the selected ribbon tab's
//! commands, Ctrl+K searches all of them, and the mouse clicks both.

use super::app::{Cmd, Panel, Ribbon, Section, View};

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
    d(Cmd::Go(View::Runs), Ribbon::Home, 0, "Runs", "F3"),
    d(Cmd::ReloadAll, Ribbon::Home, 1, "Reload everything", ""),
    d(
        Cmd::ShowPanel(Panel::Context),
        Ribbon::View,
        0,
        "Context use",
        "F6",
    ),
    d(Cmd::ShowPanel(Panel::Logs), Ribbon::View, 0, "Logs", "F7"),
    d(
        Cmd::TogglePanel,
        Ribbon::View,
        0,
        "Show or hide panel",
        "F12",
    ),
    d(
        Cmd::ToggleTheme,
        Ribbon::View,
        1,
        "Light or dark theme",
        "Ctrl+T",
    ),
    d(Cmd::ToggleDetails, Ribbon::View, 2, "Details", "Ctrl+D"),
    d(Cmd::ToggleModels, Ribbon::View, 2, "Show models", ""),
    d(
        Cmd::Section(Section::Memory),
        Ribbon::Settings,
        0,
        "Rules we keep",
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
        Cmd::Section(Section::Models),
        Ribbon::Settings,
        0,
        "Models",
        "",
    ),
    d(
        Cmd::Section(Section::Remote),
        Ribbon::Settings,
        0,
        "Remote access",
        "",
    ),
    d(
        Cmd::Section(Section::DocModels),
        Ribbon::Settings,
        0,
        "Document models",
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
