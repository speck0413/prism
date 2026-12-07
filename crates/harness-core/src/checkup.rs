//! "Check setup": `harness doctor` in plain words for the windows. Each line says one thing that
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
    InstallClaude,
    SignIn,
    SetUpFolder,
    TurnSandboxOn,
    SetCheck,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub level: Level,
    pub text: String,
    /// The action and its button label.
    pub fix: Option<(Fix, String)>,
}

/// Where to read how to install Claude Code.
pub const INSTALL_URL: &str = "https://docs.claude.com/en/docs/claude-code/setup";

/// The lines for `ws`. `installed` and `signed_in` come from the caller (the window already asks
/// `claude auth status`; `None` = not known yet).
pub fn run(ws: &Workspace, installed: bool, signed_in: Option<bool>) -> Vec<Line> {
    let say = |k: &str, v: &[(&str, &str)]| templates::message(Some(ws), k, v);
    let line = |level, text: String, fix: Option<(Fix, &str)>| Line {
        level,
        text,
        fix: fix.map(|(f, k)| (f, say(k, &[]))),
    };
    let mut out = Vec::new();
    if installed {
        out.push(line(Level::Ok, say("check_claude_ok", &[]), None));
    } else {
        out.push(line(
            Level::Problem,
            say("check_claude_missing", &[]),
            Some((Fix::InstallClaude, "check_fix_install")),
        ));
    }
    match signed_in {
        Some(true) => out.push(line(Level::Ok, say("check_signed_in", &[]), None)),
        Some(false) => out.push(line(
            Level::Problem,
            say("check_signed_out", &[]),
            Some((Fix::SignIn, "check_fix_sign_in")),
        )),
        None => {}
    }
    if !ws.dir().is_dir() {
        out.push(line(
            Level::Problem,
            say("check_folder_missing", &[]),
            Some((Fix::SetUpFolder, "check_fix_set_up")),
        ));
        return out;
    }
    out.push(line(Level::Ok, say("check_folder_ok", &[]), None));
    let cfg = Config::load(ws).unwrap_or_default();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_folder_needs_setting_up_and_a_signed_out_one_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let lines = run(&ws, false, Some(false));
        let fixes: Vec<Fix> = lines
            .iter()
            .filter_map(|l| l.fix.as_ref().map(|f| f.0))
            .collect();
        assert_eq!(fixes, [Fix::InstallClaude, Fix::SignIn, Fix::SetUpFolder]);
        assert!(lines.iter().all(|l| l.level == Level::Problem));
    }

    #[test]
    fn a_set_up_folder_reports_its_check() {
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
}
