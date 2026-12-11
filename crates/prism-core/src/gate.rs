//! The gates: a check command run in the OS sandbox (its exit code is the verdict) and the
//! agent's final `SIGNAL:` line. Nothing here reads prose.

use crate::workspace::Workspace;
use anyhow::{Context, Result};
use std::fs::File;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Signal {
    /// "I finished my step."
    Done,
    /// A reviewer wants changes; the task goes to `on_fail` with the note.
    ChangesNeeded,
    Blocked,
    /// `install_failed <package>`: a package the agent needed would not install.
    InstallFailed,
    /// The final message had no usable signal; the task blocks, with the reason as its note.
    Malformed,
}

/// The signal of an agent's final message: its last `SIGNAL: done|changes_needed|blocked <note>`
/// line. Markdown marks (`**`, backticks) and punctuation after the word are tolerated; the old
/// words stay accepted (`pass` is done, `fail` is changes_needed). A final message with no
/// signal, or a garbled one, is [`Signal::Malformed`] with the reason as its note; only an
/// explicit `blocked` is a block. A `SIGNAL: rule` line is skipped (it only proposes a rule in a chat).
pub fn parse_signal(text: &str) -> (Signal, String) {
    let mut garbled = None;
    for line in text.lines().rev() {
        let line: String = line.chars().filter(|c| !matches!(c, '*' | '`')).collect();
        let line = line.trim();
        let Some(rest) = line.strip_prefix("SIGNAL:") else {
            if line.contains("SIGNAL:") && garbled.is_none() {
                garbled = Some(line.to_string());
            }
            continue;
        };
        let rest = rest.trim();
        let (word, note) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let word = word.trim_end_matches(['.', ',', ';', ':', '!']);
        // A proposed rule is for a person to keep, not a verdict: look at the line above it.
        if word == "rule" {
            continue;
        }
        let signal = match word {
            "done" | "pass" => Signal::Done,
            "changes_needed" | "fail" => Signal::ChangesNeeded,
            "blocked" => Signal::Blocked,
            "install_failed" => Signal::InstallFailed,
            _ => {
                return (
                    Signal::Malformed,
                    format!("malformed signal in the final message: {line}"),
                )
            }
        };
        return (signal, note.trim().to_string());
    }
    match garbled {
        Some(line) => (
            Signal::Malformed,
            format!("malformed signal in the final message: {line}"),
        ),
        None => (
            Signal::Malformed,
            "no SIGNAL line in the final message".into(),
        ),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CheckResult {
    Exit(i32),
    TimedOut,
}

/// Run `sh -c cmd` in the workspace root, all output going to `log`, inside the OS sandbox
/// (`[sandbox] gates`) with the same write rules as the agent's and the agent's environment.
/// Where no sandbox is possible the check still runs bare and with `fail_if_unavailable` it does
/// not run. The warning is never written into the log: the log's tail goes to the agent, and what
/// the agent is told must not depend on this machine's sandbox. The warning is kept in the run
/// record (`sandbox`, `sandbox_warning` on the check entry) and in doctor.
pub fn run_check(
    ws: &Workspace,
    cfg: &crate::config::SandboxConfig,
    cmd: &str,
    log: &Path,
    timeout: Duration,
) -> Result<CheckResult> {
    run_check_env(ws, cfg, cmd, log, timeout, &[])
}

/// [`run_check`] with variables the check can read (the file it reports its test counts to).
pub fn run_check_env(
    ws: &Workspace,
    cfg: &crate::config::SandboxConfig,
    cmd: &str,
    log: &Path,
    timeout: Duration,
    env: &[(&str, String)],
) -> Result<CheckResult> {
    std::fs::create_dir_all(log.parent().context("log path")?)?;
    run_check_in(
        ws,
        cfg,
        &crate::sandbox::gate_mode(cfg),
        cmd,
        log,
        timeout,
        env,
    )
}

/// [`run_check`] with the gate sandbox mode given (tests simulate a machine without one).
fn run_check_in(
    ws: &Workspace,
    cfg: &crate::config::SandboxConfig,
    mode: &crate::sandbox::GateMode,
    cmd: &str,
    log: &Path,
    timeout: Duration,
    env: &[(&str, String)],
) -> Result<CheckResult> {
    let out = File::create(log).with_context(|| format!("creating {}", log.display()))?;
    if let Some(w) = mode.warning() {
        if cfg.fail_if_unavailable {
            anyhow::bail!("{w} fail_if_unavailable is set, so the check was not run.");
        }
    }
    if crate::shell::posix_shell().is_none() {
        anyhow::bail!(
            "{}",
            crate::templates::entry(Some(ws), "messages", "check_needs_bash", &[])
        );
    }
    let bare = crate::sandbox::GateMode::Bare("the sandbox could not start".into());
    let mode = match crate::sandbox::prepare_gate(cfg, ws, mode) {
        Ok(()) => mode,
        Err(e) if cfg.fail_if_unavailable => anyhow::bail!(e),
        Err(e) => {
            eprintln!("warning: the check runs without a sandbox ({})", e.why);
            &bare
        }
    };
    let tmp = crate::tmp::CallTmp::new(ws);
    let mut command = crate::sandbox::gate_command(cfg, ws, tmp.env_path(), mode, cmd);
    // Its own process group, so whatever the check started can be stopped with it.
    crate::engine::own_group(&mut command);
    for (k, v) in env {
        // Git bash on Windows takes forward slashes in a path it is handed.
        let v = if cfg!(windows) {
            crate::shell::posix_path(v)
        } else {
            v.clone()
        };
        command.env(k, v);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out)
        .spawn()
        .context("starting the check")?;
    crate::stop::track(child.id());
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            // A server the check left running would hold its port against the next attempt.
            crate::engine::kill_group(child.id());
            crate::stop::untrack(child.id());
            crate::stop::checkpoint();
            return Ok(CheckResult::Exit(status.code().unwrap_or(-1)));
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            crate::engine::kill_group(child.id());
            let _ = child.wait();
            crate::stop::untrack(child.id());
            crate::stop::checkpoint();
            return Ok(CheckResult::TimedOut);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

// Its one test needs a Unix sandbox stand-in, so the module is Unix only.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A gate on a machine that cannot sandbox it (simulated with the mode, so it runs the same on
    /// every OS): with `fail_if_unavailable` it is refused before it starts, without it it runs.
    #[test]
    fn a_gate_is_refused_when_the_sandbox_cannot_start_and_fail_if_unavailable_is_set() {
        use crate::sandbox::GateMode;
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let log = tmp.path().join("gate.log");
        let marker = tmp.path().join("gate-ran");
        let cmd = format!("touch {}", marker.display());
        let cfg = |strict: bool| crate::config::SandboxConfig {
            fail_if_unavailable: strict,
            ..Default::default()
        };
        let broken = GateMode::Bare("bubblewrap is not installed".into());
        let t = Duration::from_secs(20);
        let err = run_check_in(&ws, &cfg(true), &broken, &cmd, &log, t, &[]).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("bubblewrap is not installed") && msg.contains("fail_if_unavailable"),
            "{msg}"
        );
        assert!(!marker.exists(), "the gate ran without its sandbox");
        let r = run_check_in(&ws, &cfg(false), &broken, &cmd, &log, t, &[]).unwrap();
        assert!(matches!(r, CheckResult::Exit(0)) && marker.exists());
    }

    #[test]
    fn a_check_can_read_the_variables_it_is_given() {
        use crate::sandbox::GateMode;
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let log = tmp.path().join("gate.log");
        let file = tmp.path().join("report");
        let cmd = "echo '{\"ran\":3}' > \"$PRISM_TESTS\"";
        let cfg = crate::config::SandboxConfig::default();
        let t = Duration::from_secs(20);
        let env = [("PRISM_TESTS", file.display().to_string())];
        let r = run_check_in(&ws, &cfg, &GateMode::Off, cmd, &log, t, &env).unwrap();
        assert!(matches!(r, CheckResult::Exit(0)));
        assert!(std::fs::read_to_string(&file)
            .unwrap()
            .contains("\"ran\":3"));
    }
}

/// A real check script run through the same path as a card's check, on every OS: it writes the
/// report to `$PRISM_TESTS`, and the run reads it back.
#[cfg(test)]
mod check_script_tests {
    use super::*;

    #[test]
    fn a_check_script_runs_and_reports_on_every_os() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::write(
            tmp.path().join("prism-check.sh"),
            "echo '{\"ran\": 2, \"skipped\": 0}' > \"$PRISM_TESTS\"\n",
        )
        .unwrap();
        let log = tmp.path().join("gate.log");
        let report = crate::run::report_path(&ws);
        let env = [("PRISM_TESTS", report.display().to_string())];
        let cfg = crate::config::SandboxConfig {
            enabled: false,
            ..Default::default()
        };
        let r = run_check_env(
            &ws,
            &cfg,
            "sh prism-check.sh",
            &log,
            Duration::from_secs(60),
            &env,
        );
        let log_text = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(matches!(r, Ok(CheckResult::Exit(0))), "{r:?} {log_text}");
        assert_eq!(
            crate::run::read_report(&ws).map(|r| r.ran),
            Some(2),
            "{log_text}"
        );
    }
}
