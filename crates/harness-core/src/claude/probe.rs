//! The fingerprint probe: one fixed tiny call whose input-token total shows how much a Claude
//! Code version sends before the user's own words.

use super::parse;
use crate::backend::Probe;
use crate::stream::Event;
use std::process::{Command, Stdio};

/// The fixed system prompt of the probe.
pub const SYSTEM: &str = "Reply with ok.";

/// Run the probe with `binary` on `model` from `cwd`.
pub(super) fn run(binary: &str, model: &str, tools: &[String], cwd: &std::path::Path) -> Probe {
    let argv: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--model",
        model,
        "--system-prompt",
        SYSTEM,
        "--tools",
        &tools.join(","),
        "--setting-sources",
        "",
        "--strict-mcp-config",
        "--disable-slash-commands",
    ]
    .map(String::from)
    .to_vec();
    let env = [(
        "CLAUDE_CODE_DISABLE_AUTO_MEMORY".to_string(),
        "1".to_string(),
    )];
    run_argv(binary, &argv, &env, "ok", cwd)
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
    let child = Command::new(binary)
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
