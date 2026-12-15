//! "Check setup": `prism doctor` in plain words for the windows. Each line says one thing that
//! is fine or not, and a problem carries the one action that fixes it. No model is asked; the
//! words are `check_*` lines of `prompts/messages.md`.

use crate::config::Config;
use crate::templates;
use crate::workspace::Workspace;

/// How a line reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    /// Works, but worth knowing.
    Warn,
    /// Stops chats or runs until fixed.
    Problem,
}

/// The one action a line offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    Install(Installer),
    SignIn,
    SetUpFolder,
    TurnSandboxOn,
    SetCheck,
    /// Run [`crate::sandbox::self_test`] and show its lines.
    SandboxSelfTest,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub level: Level,
    pub text: String,
    /// The action and its button label.
    pub fix: Option<(Fix, String)>,
}

/// Where to read how to install Claude Code.
pub const INSTALL_URL: &str = "https://claude.com/claude-code";

/// Links come from Prism, never from a project file or an agent's reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Installer {
    pub key: &'static str,
    pub name: &'static str,
    pub url: &'static str,
}

pub const INSTALLERS: [Installer; 4] = [
    Installer {
        key: "claude",
        name: "Claude Code",
        url: INSTALL_URL,
    },
    Installer {
        key: "pi",
        name: "pi",
        url: "https://pi.dev/",
    },
    Installer {
        key: "codex",
        name: "Codex",
        url: "https://developers.openai.com/codex/cli/",
    },
    Installer {
        key: "opencode",
        name: "OpenCode",
        url: "https://opencode.ai/download",
    },
];

pub fn installer(key: &str) -> Option<Installer> {
    INSTALLERS.into_iter().find(|i| i.key == key)
}

/// The saved model, a picker override, or Auto's first visible choice can
/// each use a different program than the workspace's default backend.
pub fn chat_tool(cfg: &Config, model: Option<&str>) -> Option<Installer> {
    let choice = crate::autoroute::chat_setting(cfg, model.filter(|m| !matches!(*m, "" | "auto")));
    let name = crate::backend::name_for(cfg, Some(&choice), None);
    match crate::backend::kind_of(cfg, name).as_str() {
        "claude-cli" => installer("claude"),
        kind => installer(kind),
    }
}

impl Installer {
    pub fn missing(self) -> String {
        templates::message(None, "harness_missing", &[("name", self.name)])
    }

    pub fn unavailable(self) -> String {
        templates::message(None, "harness_unavailable", &[("name", self.name)])
    }

    pub fn instructions(self) -> String {
        templates::message(
            None,
            "harness_install",
            &[
                ("missing", &self.missing()),
                ("name", self.name),
                ("url", self.url),
            ],
        )
    }
}

/// The same built-in instructions and official links in both windows.
#[derive(serde::Serialize)]
pub struct InstallGuide {
    pub start: String,
    pub choose: String,
    pub other: String,
    pub check: String,
    /// The needs-you badge of the card that asks for a harness.
    pub need: String,
    pub again: String,
    pub restart: String,
    pub tools: [Download; 4],
}

#[derive(serde::Serialize)]
pub struct Download {
    #[serde(flatten)]
    pub tool: Installer,
    pub about: String,
    pub get: String,
    pub missing: String,
    pub unavailable: String,
}

pub static INSTALL_GUIDE: std::sync::LazyLock<InstallGuide> = std::sync::LazyLock::new(|| {
    let say = |key| templates::message(None, key, &[]);
    InstallGuide {
        start: say("harness_start"),
        choose: say("harness_choose"),
        other: say("harness_other"),
        check: say("harness_check"),
        need: say("harness_need"),
        again: say("harness_again"),
        restart: say("harness_restart"),
        tools: INSTALLERS.map(|tool| Download {
            tool,
            get: templates::message(None, "harness_get", &[("name", tool.name)]),
            missing: tool.missing(),
            unavailable: tool.unavailable(),
            about: say(match tool.key {
                "pi" => "harness_pi",
                "codex" => "harness_codex",
                "opencode" => "harness_opencode",
                _ => "harness_claude",
            }),
        }),
    }
});

/// The lines for `ws`. `installed` and `signed_in` come from the caller (the window already asks
/// `claude auth status`; `None` = not known yet).
pub fn run(ws: &Workspace, installed: bool, signed_in: Option<bool>) -> Vec<Line> {
    run_for(ws, None, installed, signed_in)
}

/// [`run`] for the harness of `model` (a chat's own pick; `None` or Auto: the project's), so
/// Check setup names the program that chat needs. `installed` and `signed_in` are Claude Code's.
pub fn run_for(
    ws: &Workspace,
    model: Option<&str>,
    installed: bool,
    signed_in: Option<bool>,
) -> Vec<Line> {
    let say = |k: &str, v: &[(&str, &str)]| templates::message(Some(ws), k, v);
    let line = |level, text: String, fix: Option<(Fix, &str)>| Line {
        level,
        text,
        fix: fix.map(|(f, k)| (f, say(k, &[]))),
    };
    let mut out = Vec::new();
    let cfg = Config::load(ws).unwrap_or_default();
    let tool = chat_tool(&cfg, model);
    if let Some(tool) = tool {
        let found = if tool.key == "claude" {
            installed
        } else {
            crate::discovery::installed_for(&cfg, tool.key)
        };
        if found {
            out.push(line(
                Level::Ok,
                say("harness_installed", &[("name", tool.name)]),
                None,
            ));
        } else {
            out.push(line(
                Level::Problem,
                tool.missing(),
                Some((Fix::Install(tool), "check_fix_install")),
            ));
        }
    }
    match signed_in.filter(|_| installed && tool.is_some_and(|i| i.key == "claude")) {
        Some(true) => out.push(line(Level::Ok, say("check_signed_in", &[]), None)),
        Some(false) => out.push(line(
            Level::Problem,
            say("check_signed_out", &[]),
            Some((Fix::SignIn, "check_fix_sign_in")),
        )),
        None => {}
    }
    out.extend(used_harness_lines(ws, &cfg, tool));
    if !ws.dir().is_dir() {
        out.push(line(
            Level::Problem,
            say("check_folder_missing", &[]),
            Some((Fix::SetUpFolder, "check_fix_set_up")),
        ));
        return out;
    }
    out.push(line(Level::Ok, say("check_folder_ok", &[]), None));
    if let Ok((_, warnings)) = crate::userprefs::layered(ws) {
        out.extend(warnings.into_iter().map(|w| line(Level::Warn, w, None)));
    }
    let on_claude = tool.is_some_and(|t| t.key == "claude");
    out.extend(sandbox_lines(ws, &cfg, on_claude));
    match crate::run::gate_command(&ws.root, &cfg) {
        Some(cmd) => out.push(line(
            Level::Ok,
            say("check_check_ok", &[("cmd", &cmd)]),
            None,
        )),
        None => out.push(line(
            Level::Warn,
            say("check_check_missing", &[]),
            Some((Fix::SetCheck, "check_fix_check")),
        )),
    }
    out
}

/// One installed line and one sign-in line for each other harness the person said they use
/// (`[harnesses] used`). A Claude-only setup gets none and runs no other program. `shown`: the
/// harness whose installed line is already in the list.
fn used_harness_lines(ws: &Workspace, cfg: &Config, shown: Option<Installer>) -> Vec<Line> {
    use crate::harnessauth::{sign_in_command, status, Auth};
    let say = |k: &str, v: &[(&str, &str)]| templates::message(Some(ws), k, v);
    let mut out = Vec::new();
    for key in cfg.used_harnesses() {
        let Some(tool) = installer(key).or(match key {
            "agy" => Some(Installer {
                key: "agy",
                name: crate::agy::LABEL,
                url: "",
            }),
            _ => None,
        }) else {
            continue;
        };
        let found = crate::discovery::installed_for(cfg, key);
        if !found {
            out.push(Line {
                level: Level::Problem,
                text: tool.missing(),
                fix: (!tool.url.is_empty())
                    .then(|| (Fix::Install(tool), say("check_fix_install", &[]))),
            });
            continue;
        }
        if shown.is_none_or(|s| s.key != key) {
            out.push(Line {
                level: Level::Ok,
                text: say("harness_installed", &[("name", tool.name)]),
                fix: None,
            });
        }
        let vars = [("name", tool.name), ("cmd", sign_in_command(key))];
        let (level, key_text) = match status(cfg, key) {
            Auth::SignedIn => (Level::Ok, "harness_signed_in"),
            Auth::SignedOut => (Level::Problem, "harness_signed_out"),
            Auth::Unknown => (Level::Warn, "harness_auth_unknown"),
        };
        out.push(Line {
            level,
            text: say(key_text, &vars),
            fix: None,
        });
    }
    out
}

/// The sandbox's lines of Check setup; `claude`: the chat runs on Claude Code, so the lines
/// about what Claude Code may change apply.
pub fn sandbox_lines(ws: &Workspace, cfg: &Config, claude: bool) -> Vec<Line> {
    let say = |k: &str, v: &[(&str, &str)]| templates::message(Some(ws), k, v);
    let line = |level, text: String, fix: Option<(Fix, &str)>| Line {
        level,
        text,
        fix: fix.map(|(f, k)| (f, say(k, &[]))),
    };
    let mut out = Vec::new();
    if cfg!(windows) && cfg.sandbox.enabled {
        windows_sandbox(ws, cfg, claude, &mut out);
    } else {
        match (cfg.sandbox.enabled, crate::sandbox::detect()) {
            (false, _) => out.push(line(
                Level::Warn,
                say("check_sandbox_off", &[]),
                Some((Fix::TurnSandboxOn, "check_fix_sandbox")),
            )),
            (true, crate::sandbox::Availability::Unavailable(why)) => out.push(line(
                Level::Warn,
                say(
                    "check_sandbox_unavailable",
                    &[("why", why.trim_end_matches('.'))],
                ),
                None,
            )),
            (true, _) => out.push(line(Level::Ok, say("check_sandbox_ok", &[]), None)),
        }
    }
    out
}

/// Windows: Prism's own sandbox, what it lets the agent read, and that Claude is not in it.
fn windows_sandbox(ws: &Workspace, cfg: &Config, claude: bool, out: &mut Vec<Line>) {
    let say = |k: &str, v: &[(&str, &str)]| templates::message(Some(ws), k, v);
    match crate::sandbox::gate_mode(&cfg.sandbox) {
        crate::sandbox::GateMode::LowIl => {
            out.push(Line {
                level: Level::Ok,
                text: say("check_sandbox_windows_on", &[]),
                fix: Some((Fix::SandboxSelfTest, say("check_fix_selftest", &[]))),
            });
            if let Some(home) = crate::sandbox::user_folder() {
                let list: Vec<String> = crate::sandbox::read_folders(&cfg.sandbox, &home)
                    .iter()
                    .map(|p| p.strip_prefix(&home).unwrap_or(p).display().to_string())
                    .collect();
                if !list.is_empty() {
                    out.push(Line {
                        level: Level::Ok,
                        text: say("check_sandbox_readable", &[("list", &list.join(", "))]),
                        fix: None,
                    });
                }
            }
        }
        mode => out.push(Line {
            level: Level::Warn,
            text: say(
                "check_sandbox_windows_unavailable",
                &[(
                    "why",
                    match &mode {
                        crate::sandbox::GateMode::Bare(why) => why.trim_end_matches('.'),
                        _ => "it is switched off",
                    },
                )],
            ),
            fix: None,
        }),
    }
    if !claude {
        // A chat on another harness: Check setup never names a program the chat is not on.
        return;
    }
    if matches!(
        crate::sandbox::gate_mode(&cfg.sandbox),
        crate::sandbox::GateMode::LowIl
    ) {
        let home = crate::sandbox::user_folder();
        // The same folder the call hands Claude, so the line says what really is open.
        let set = std::env::var("CLAUDE_CONFIG_DIR").ok();
        let settings =
            crate::sandbox::claude::sandbox_settings_dir("", set.as_deref(), home.as_deref());
        let claude = crate::sandbox::claude::grants(
            ws,
            "",
            settings.as_deref().or(set.as_deref()),
            home.as_deref(),
            &[],
        );
        let list: Vec<String> = claude
            .writable
            .iter()
            .filter(|p| !p.starts_with(ws.dir()))
            .map(|p| {
                home.as_deref()
                    .and_then(|h| p.strip_prefix(h).ok())
                    .map_or_else(
                        || p.display().to_string(),
                        |r| format!("~\\{}", r.display()),
                    )
            })
            .collect();
        out.push(Line {
            level: Level::Ok,
            text: say(
                "check_sandbox_windows_claude",
                &[("list", &list.join(", "))],
            ),
            fix: None,
        });
    } else {
        out.push(Line {
            level: Level::Warn,
            text: say("check_sandbox_windows_claude_off", &[]),
            fix: None,
        });
    }
}

/// The message of one self-test try.
pub fn selftest_key(what: &str, ok: bool) -> &'static str {
    match (what, ok) {
        ("write_inside", true) => "selftest_write_inside_ok",
        ("write_inside", false) => "selftest_write_inside_bad",
        ("write_documents", true) => "selftest_write_documents_ok",
        ("write_documents", false) => "selftest_write_documents_bad",
        ("read_documents", true) => "selftest_read_documents_ok",
        _ => "selftest_read_documents_bad",
    }
}

/// The lines of the sandbox self-test, for the windows' "Try the sandbox" button.
pub fn self_test_lines(ws: &Workspace) -> Vec<Line> {
    let cfg = Config::load(ws).unwrap_or_default();
    match crate::sandbox::self_test(&cfg.sandbox, ws) {
        Err(e) => vec![Line {
            level: Level::Problem,
            text: e.to_string(),
            fix: None,
        }],
        Ok(tries) => tries
            .into_iter()
            .map(|t| Line {
                level: if t.ok { Level::Ok } else { Level::Problem },
                text: templates::message(Some(ws), selftest_key(t.what, t.ok), &[]),
                fix: None,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_folder_needs_setting_up_and_a_signed_out_one_says_so() {
        // The Windows sandbox tests point the user folder at a synthetic one while they hold this.
        let _g = crate::sandbox::FORCE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let lines = run(&ws, false, Some(false));
        let fixes: Vec<Fix> = lines
            .iter()
            .filter_map(|l| l.fix.as_ref().map(|f| f.0))
            .collect();
        assert_eq!(
            fixes,
            [Fix::Install(installer("claude").unwrap()), Fix::SetUpFolder]
        );
        assert!(lines.iter().all(|l| l.level == Level::Problem));
        let signed_out = run(&ws, true, Some(false));
        assert!(signed_out
            .iter()
            .any(|l| matches!(l.fix, Some((Fix::SignIn, _)))));
    }

    #[test]
    fn a_set_up_folder_reports_its_check() {
        // The Windows sandbox tests point the user folder at a synthetic one while they hold this.
        let _g = crate::sandbox::FORCE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        crate::init::init(tmp.path()).unwrap();
        std::fs::write(tmp.path().join("Cargo.toml"), "[package]\nname='x'\n").unwrap();
        let ws = Workspace::at(tmp.path());
        let lines = run(&ws, true, Some(true));
        let check = lines
            .iter()
            .find(|l| l.text.contains("cargo test"))
            .unwrap();
        assert_eq!(check.level, Level::Ok);
        assert!(lines.iter().any(|l| l.text.contains("sandbox")));
    }

    #[test]
    fn a_chat_on_another_harness_is_checked_for_that_harness() {
        // The Windows sandbox tests point the user folder at a synthetic one while they hold this.
        let _g = crate::sandbox::FORCE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        crate::init::init(tmp.path()).unwrap();
        let ws = Workspace::at(tmp.path());
        // Claude Code is fine; the chat runs on OpenCode, so that is what the first line names.
        let lines = run_for(&ws, Some("opencode:opencode/free"), true, Some(true));
        assert!(lines[0].text.contains("OpenCode"), "{lines:?}");
        assert!(
            !lines.iter().any(|l| l.text.contains("Claude")),
            "{lines:?}"
        );
        if lines[0].level == Level::Problem {
            assert_eq!(
                lines[0].fix.as_ref().map(|f| f.0),
                Some(Fix::Install(installer("opencode").unwrap()))
            );
        }
        // Auto is the project's own harness.
        let auto = run_for(&ws, Some("auto"), true, Some(true));
        assert_eq!(auto, run(&ws, true, Some(true)));
    }

    /// One test owns the harness program variables, so parallel tests never see them half set.
    #[cfg(unix)]
    #[test]
    fn only_the_harnesses_the_person_uses_are_checked() {
        use crate::harnessauth::tests::fake;
        let _g = crate::sandbox::FORCE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let d = tempfile::tempdir().unwrap();
        let mark = d.path().join("ran");
        let spy = fake(
            d.path(),
            "codex",
            &format!(
                "touch {}; echo 'Logged in as me@example.com'; exit 0",
                mark.display()
            ),
        );
        std::env::set_var("PRISM_CODEX_BIN", &spy);
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let some = |cfg: &str| Config::parse(cfg).unwrap();
        // Claude only: nothing else is run or mentioned.
        let lines = used_harness_lines(&ws, &some(""), None);
        assert!(lines.is_empty() && !mark.exists());
        // Signed in.
        let cfg = some("[harnesses]\nused = [\"codex\"]\n");
        let lines = used_harness_lines(&ws, &cfg, None);
        assert!(mark.exists());
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|l| l.level == Level::Ok));
        assert!(lines.iter().all(|l| !l.text.contains("example.com")));
        // Signed out: red, with the CLI's own sign-in command.
        let out = fake(d.path(), "codex", "echo 'Not logged in'; exit 1");
        std::env::set_var("PRISM_CODEX_BIN", &out);
        let lines = used_harness_lines(&ws, &cfg, installer("codex"));
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].level, Level::Problem);
        assert!(lines[0].text.contains("codex login"));
        // Unknown: a warning that says it cannot check.
        let weird = fake(d.path(), "codex", "exit 7");
        std::env::set_var("PRISM_CODEX_BIN", &weird);
        let lines = used_harness_lines(&ws, &cfg, None);
        assert_eq!(lines[1].level, Level::Warn);
        assert!(lines[1].text.contains("can't check"));
        // Missing: needs installing, and nothing is run.
        std::env::set_var("PRISM_CODEX_BIN", d.path().join("absent"));
        let lines = used_harness_lines(&ws, &cfg, None);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].level, Level::Problem);
        assert!(matches!(lines[0].fix, Some((Fix::Install(_), _))));
        std::env::remove_var("PRISM_CODEX_BIN");
    }
}
