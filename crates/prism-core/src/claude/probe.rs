//! The fingerprint probe: one fixed tiny call whose input-token total shows how much a Claude
//! Code version sends before the user's own words.

use super::parse;
use crate::backend::Probe;
use crate::stream::Event;
use std::process::{Command, Stdio};

/// The probe's two fixed texts (`prompts/probe.md`): the system prompt, and the one message sent
/// as `prompt` in its frontmatter. It reads the workspace the process runs in, else the built-in.
pub(super) fn texts() -> (String, String) {
    let ws = std::env::current_dir()
        .ok()
        .and_then(|d| crate::workspace::Workspace::find(&d).ok());
    let t = crate::templates::load(ws.as_ref(), "probe");
    (t.body.clone(), t.setting("prompt").to_string())
}

/// Run the probe with `binary` on `model` from `cwd`.
pub(super) fn run(binary: &str, model: &str, tools: &[String], cwd: &std::path::Path) -> Probe {
    let (system, prompt) = texts();
    let argv: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--model",
        model,
        "--system-prompt",
        &system,
        "--tools",
        &tools.join(","),
        "--setting-sources",
        "",
        "--strict-mcp-config",
        "--disable-slash-commands",
    ]
    .map(String::from)
    .to_vec();
    let env = super::helper_env(&std::env::current_dir().unwrap_or_default());
    run_argv(binary, &argv, &env, &prompt, cwd)
}

/// Run one call with exactly `argv` and `env`, `prompt` on stdin, from `cwd`, and report the
/// input tokens of its result.
pub(super) fn run_argv(
    binary: &str,
    argv: &[String],
    env: &[(String, String)],
    prompt: &str,
    cwd: &std::path::Path,
) -> Probe {
    let _ = std::fs::create_dir_all(cwd);
    let mut cmd = Command::new(binary);
    crate::childenv::scrub(&mut cmd);
    let child = cmd
        .args(argv)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let out = child.and_then(|mut c| {
        if let Some(mut stdin) = c.stdin.take() {
            let _ = std::io::Write::write_all(&mut stdin, prompt.as_bytes());
        }
        c.wait_with_output()
    });
    let out = match out {
        Ok(o) => o,
        Err(e) => return Probe::Failed(format!("starting {binary}: {e}")),
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    for event in stdout.lines().flat_map(parse::parse_line) {
        if let Event::Done(d) = event {
            if d.model_rejected {
                return Probe::ModelRejected;
            }
            if d.is_error {
                return Probe::Failed(d.result);
            }
            let u = d.usage;
            return Probe::Done {
                input_total: u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens,
            };
        }
    }
    if stderr.contains(parse::UNRECOGNIZED_MODEL) {
        return Probe::ModelRejected;
    }
    Probe::Failed(format!(
        "no result from {binary} ({}): {}",
        out.status,
        stderr.lines().last().unwrap_or("")
    ))
}

// The recorder is a shell script, so the probe's golden test is Unix only.
#[cfg(all(test, unix))]
pub(crate) mod golden_tests {
    use super::*;

    /// A script that logs its argv and stdin, standing in for the CLI.
    pub(crate) fn recorder(dir: &std::path::Path) -> String {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("fake");
        std::fs::write(
            &script,
            "#!/bin/sh\necho \"$CLAUDE_CODE_PROMPT_CACHE_TTL $DISABLE_AUTO_COMPACT\" > \"$0.env\"\nprintf '%s\\n' \"$@\" > \"$0.argv\"\ncat > \"$0.stdin\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script.display().to_string()
    }

    #[test]
    fn golden_fingerprint_probe_call() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = recorder(tmp.path());
        // A script just written can fail to start (ETXTBSY while another test forks): retry.
        for _ in 0..5 {
            let _ = run(&bin, "m1", &["Read".to_string()], &tmp.path().join("cwd"));
            if std::path::Path::new(&format!("{bin}.argv")).exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(
            std::fs::read_to_string(format!("{bin}.env"))
                .unwrap()
                .trim(),
            "5m 1"
        );
        let argv = std::fs::read_to_string(format!("{bin}.argv")).unwrap();
        let stdin = std::fs::read_to_string(format!("{bin}.stdin")).unwrap();
        crate::golden::check("probe", &format!("{argv}=== stdin ===\n{stdin}\n"));
    }
}
