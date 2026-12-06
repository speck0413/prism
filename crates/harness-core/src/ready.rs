//! `harness ready`: does the repo hold what the task needs? Deterministic, no model.
//!
//! Three facts decide whether an agent can do well on the user's own words: a file that states
//! what the code cannot show, a command that checks the work and that the agent did not write,
//! and for testbench work a design known to be right. A repo that has them is passed in silence.
//! What is missing is asked for (at most three questions, plain words) and the answers are written
//! into files of the repo: facts into the rules file, the check into `harness.toml`. Nothing
//! is kept anywhere else, and the agent always gets the user's request unchanged.

use crate::config::Config;
use crate::gate::{self as flow, CheckResult};
use crate::templates::message;
use crate::workspace::Workspace;
use anyhow::Result;
use serde::Serialize;
use std::path::Path;
use std::time::Duration;

/// What the job needs beyond the spec and a check.
#[derive(Debug, Clone, Copy, Default)]
pub struct Job {
    /// A bug: the check is run now and must be red.
    pub bug: bool,
    /// Testbench work: a known-good design and designs the testbench must reject.
    pub testbench: bool,
}

/// One thing the repo lacks, as a question.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Need {
    /// `spec`, `check`, `reference` or `negative`.
    pub key: String,
    pub question: String,
}

/// The check run now, for a bug.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Red {
    pub command: String,
    pub failed: bool,
    pub tail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Report {
    /// What the repo already has, in words.
    pub found: Vec<String>,
    pub needs: Vec<Need>,
    pub red: Option<Red>,
}

/// Most questions one `ready` asks.
pub const MAX_QUESTIONS: usize = 3;

fn name_matches(name: &str, pat: &str) -> bool {
    let (name, pat) = (name.to_lowercase(), pat.to_lowercase());
    match pat.split_once('*') {
        Some((a, b)) => name.len() >= a.len() + b.len() && name.starts_with(a) && name.ends_with(b),
        None => name == pat,
    }
}

/// The files of `root` that `pat` (a path whose last part may hold one `*`) names.
pub fn expand(root: &Path, pat: &str) -> Vec<String> {
    let (dir, file) = pat.rsplit_once('/').unwrap_or(("", pat));
    let Ok(rd) = std::fs::read_dir(root.join(dir)) else {
        return Vec::new();
    };
    let mut out: Vec<String> = rd
        .flatten()
        .filter(|e| name_matches(&e.file_name().to_string_lossy(), file))
        .map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            if dir.is_empty() {
                n
            } else {
                format!("{dir}/{n}")
            }
        })
        .collect();
    out.sort();
    out
}

fn has_text(root: &Path, rel: &str) -> bool {
    std::fs::metadata(root.join(rel)).is_ok_and(|m| m.is_file() && m.len() >= 40)
}

/// The file that states the facts: a spec file, a rules file, or a README section about them.
pub fn spec_file(root: &Path, cfg: &Config) -> Option<String> {
    let pats = cfg.ready.spec.iter().chain(&cfg.ready.rules_files);
    for pat in pats {
        if let Some(f) = expand(root, pat).into_iter().find(|f| has_text(root, f)) {
            return Some(f);
        }
    }
    let readme = std::fs::read_to_string(root.join("README.md")).ok()?;
    readme
        .lines()
        .any(|l| {
            let l = l.to_lowercase();
            l.starts_with('#')
                && ["spec", "requirement", "behavio", "usage"]
                    .iter()
                    .any(|w| l.contains(w))
        })
        .then(|| "README.md".to_string())
}

/// The command that checks the work and that the agent did not write: `[checks] test` when the
/// owner changed it, else what the project's own files say.
pub fn check_command(root: &Path, cfg: &Config) -> Option<String> {
    // `harness init` writes `cargo test` as a placeholder: only a changed one is the owner's.
    if let Some(t) = cfg
        .checks
        .get("test")
        .filter(|t| !t.is_empty() && *t != "cargo test")
    {
        return Some(t.clone());
    }
    let has = |f: &str| root.join(f).exists();
    if has("Cargo.toml") {
        return Some("cargo test".into());
    }
    if let Ok(text) = std::fs::read_to_string(root.join("package.json")) {
        let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let t = v["scripts"]["test"].as_str().unwrap_or_default();
        if !t.is_empty() && !t.contains("no test specified") {
            return Some("npm test".into());
        }
    }
    if has("go.mod") {
        return Some("go test ./...".into());
    }
    if has("pytest.ini") || has("conftest.py") || has("tox.ini") {
        return Some("pytest".into());
    }
    if std::fs::read_to_string(root.join("Makefile"))
        .is_ok_and(|m| m.lines().any(|l| l.starts_with("test:")))
    {
        return Some("make test".into());
    }
    None
}

fn tail(log: &Path, lines: usize) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// Look at the repo for what `job` needs. For a bug the check is run (sandboxed, like a gate).
pub fn inspect(ws: &Workspace, cfg: &Config, job: Job) -> Result<Report> {
    let root = &ws.root;
    let mut r = Report::default();
    let say = |k: &str, v: &[(&str, &str)]| message(Some(ws), k, v);
    let spec = spec_file(root, cfg);
    match &spec {
        Some(f) => r.found.push(say("ready_found_spec", &[("file", f)])),
        None => r.needs.push(Need {
            key: "spec".into(),
            question: say("ready_q_spec", &[("file", &facts_file(root, cfg))]),
        }),
    }
    let check = check_command(root, cfg);
    match &check {
        Some(c) => r.found.push(say("ready_found_check", &[("cmd", c)])),
        None => r.needs.push(Need {
            key: "check".into(),
            question: say("ready_q_check", &[]),
        }),
    }
    if let (true, Some(cmd)) = (job.bug, &check) {
        let log = crate::sandbox::ensure_tmp(ws).join("ready-check.log");
        let timeout = Duration::from_secs(cfg.run.default_check_timeout_secs);
        let result = flow::run_check(ws, &cfg.sandbox, cmd, &log, timeout)?;
        let failed = matches!(result, CheckResult::Exit(c) if c != 0);
        let t = tail(&log, 6);
        if !failed {
            // Green (or hung) now: it cannot show the bug, so the check is the missing fact.
            r.needs.retain(|n| n.key != "check");
            r.needs.insert(
                0,
                Need {
                    key: "check".into(),
                    question: say("ready_q_check_green", &[("cmd", cmd)]),
                },
            );
        }
        r.red = Some(Red {
            command: cmd.clone(),
            failed,
            tail: t,
        });
    }
    if job.testbench {
        let reference = &cfg.ready.reference;
        if reference.is_empty() || !root.join(reference).exists() {
            r.needs.push(Need {
                key: "reference".into(),
                question: say("ready_q_reference", &[]),
            });
        } else if negatives(root, cfg).is_empty() {
            r.needs.push(Need {
                key: "negative".into(),
                question: say("ready_q_negative", &[]),
            });
        } else {
            r.found.push(say("ready_found_gate", &[("ref", reference)]));
        }
    }
    r.needs.truncate(MAX_QUESTIONS);
    Ok(r)
}

/// Where facts about the project are written: the first rules file that exists, else
/// `docs/spec.md`.
pub fn facts_file(root: &Path, cfg: &Config) -> String {
    cfg.ready
        .rules_files
        .iter()
        .find(|f| root.join(f).is_file())
        .cloned()
        .unwrap_or_else(|| "docs/spec.md".into())
}

/// Put `key = value` under `[section]` of a TOML text, keeping everything else as it is.
pub fn set_toml(text: &str, section: &str, key: &str, value: &str) -> String {
    let header = format!("[{section}]");
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let Some(start) = lines
        .iter()
        .position(|l| l.trim_end() == header || l.starts_with(&format!("{header} ")))
    else {
        let mut out = text.trim_end().to_string();
        out.push_str(&format!("\n\n{header}\n{key} = {value}\n"));
        return out;
    };
    let end = lines[start + 1..]
        .iter()
        .position(|l| l.starts_with('['))
        .map_or(lines.len(), |i| start + 1 + i);
    let own = (start + 1..end).find(|&i| {
        let l = lines[i].trim_start();
        l.starts_with(&format!("{key} ")) || l.starts_with(&format!("{key}="))
    });
    match own {
        Some(i) => lines[i] = format!("{key} = {value}"),
        None => lines.insert(start + 1, format!("{key} = {value}")),
    }
    lines.join("\n") + "\n"
}

fn q(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

fn edit_config(ws: &Workspace, section: &str, key: &str, value: &str) -> Result<()> {
    let path = ws.config_path();
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    std::fs::write(&path, set_toml(&text, section, key, value))?;
    Ok(())
}

/// Write the answer to question `key` into the repo; returns one line saying what was written.
pub fn answer(ws: &Workspace, cfg: &Config, key: &str, text: &str) -> Result<String> {
    let text = text.trim();
    let say = |k: &str, v: &[(&str, &str)]| message(Some(ws), k, v);
    match key {
        "spec" => {
            let file = facts_file(&ws.root, cfg);
            let path = ws.root.join(&file);
            std::fs::create_dir_all(path.parent().unwrap_or(&ws.root))?;
            let old = std::fs::read_to_string(&path).unwrap_or_default();
            let head = say("ready_facts_heading", &[]);
            let mut new = old.trim_end().to_string();
            if !old.contains(&head) {
                new.push_str(&format!("\n\n{head}\n"));
            }
            new.push_str(&format!("\n- {text}\n"));
            std::fs::write(&path, new.trim_start())?;
            Ok(say("ready_wrote", &[("what", "the fact"), ("file", &file)]))
        }
        "check" => {
            edit_config(ws, "checks", "test", &q(text))?;
            Ok(say(
                "ready_wrote",
                &[("what", "the check"), ("file", ".harness/harness.toml")],
            ))
        }
        "reference" if text.is_empty() => {
            let path = ws.root.join("docs/assumptions.md");
            if !path.exists() {
                std::fs::create_dir_all(path.parent().unwrap_or(&ws.root))?;
                std::fs::write(&path, say("ready_unfrozen_file", &[]) + "\n")?;
            }
            Ok(say("ready_unfrozen", &[("file", "docs/assumptions.md")]))
        }
        "reference" => {
            edit_config(ws, "ready", "reference", &q(text))?;
            // The task's own check is the gate: the testbench runs against the known-good design
            // and against each design it must reject.
            edit_config(ws, "checks", "e2e", &q("harness gate2"))?;
            edit_config(ws, "checks", "e2e_list", &q("true"))?;
            Ok(say(
                "ready_wrote",
                &[("what", "the reference"), ("file", ".harness/harness.toml")],
            ))
        }
        "negative" => {
            let list: Vec<String> = text
                .split(',')
                .map(|s| q(s.trim()))
                .filter(|s| s != "\"\"")
                .collect();
            edit_config(ws, "ready", "negative", &format!("[{}]", list.join(", ")))?;
            Ok(say(
                "ready_wrote",
                &[
                    ("what", "the designs to reject"),
                    ("file", ".harness/harness.toml"),
                ],
            ))
        }
        other => anyhow::bail!("no question called {other}"),
    }
}

/// The designs a testbench must fail: every file of each `negative` path (a folder is its files).
pub fn negatives(root: &Path, cfg: &Config) -> Vec<String> {
    let mut out = Vec::new();
    for n in &cfg.ready.negative {
        let p = root.join(n);
        if p.is_dir() {
            out.extend(
                expand(root, &format!("{}/*", n.trim_end_matches('/')))
                    .into_iter()
                    .filter(|f| root.join(f).is_file()),
            );
        } else if p.exists() {
            out.push(n.clone());
        }
    }
    out
}

/// Whether the testbench work has no known-good design and is waiting for a person's approval.
pub fn unfrozen(root: &Path, cfg: &Config) -> bool {
    cfg.ready.reference.is_empty() && root.join("docs/assumptions.md").is_file()
}

/// Run the check once per design: with `DUT` set to it, in the gate sandbox. `Ok(true)` when the
/// check passed (exit 0).
fn run_on(ws: &Workspace, cfg: &Config, design: &str) -> Result<bool> {
    let cmd = cfg.checks.get("test").cloned().unwrap_or_default();
    let line = format!("DUT={}; export DUT; {cmd}", shell_quote(design));
    let log = crate::sandbox::ensure_tmp(ws).join("gate2.log");
    let timeout = Duration::from_secs(cfg.run.default_check_timeout_secs);
    Ok(matches!(
        flow::run_check(ws, &cfg.sandbox, &line, &log, timeout)?,
        CheckResult::Exit(0)
    ))
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The two-sided gate: the testbench (`[checks] test`, run with `DUT=<design>`) must pass the
/// known-good design and fail every design it must reject. Returns the verdict lines and whether
/// it holds. A testbench with no known-good design is UNFROZEN: it never passes.
pub fn gate2(ws: &Workspace, cfg: &Config) -> Result<(bool, Vec<String>)> {
    let say = |k: &str, v: &[(&str, &str)]| message(Some(ws), k, v);
    let reference = &cfg.ready.reference;
    if reference.is_empty() {
        return Ok((false, vec![say("gate2_unfrozen", &[])]));
    }
    let mut lines = Vec::new();
    let mut ok = true;
    if run_on(ws, cfg, reference)? {
        lines.push(say("gate2_positive_ok", &[("design", reference)]));
    } else {
        ok = false;
        lines.push(say("gate2_positive_fail", &[("design", reference)]));
    }
    let bad = negatives(&ws.root, cfg);
    if bad.is_empty() {
        ok = false;
        lines.push(say("gate2_no_negative", &[]));
    }
    for d in &bad {
        if run_on(ws, cfg, d)? {
            ok = false;
            lines.push(say("gate2_negative_fail", &[("design", d)]));
        } else {
            lines.push(say("gate2_negative_ok", &[("design", d)]));
        }
    }
    Ok((ok, lines))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_keys_are_set_in_place_and_sections_added() {
        let t = "a = 1\n\n[checks]\ntest = \"x\"   # c\ne2e = \"y\"\n\n[other]\nk = 2\n";
        let n = set_toml(t, "checks", "test", "\"z\"");
        assert!(n.contains("test = \"z\"\ne2e = \"y\""), "{n}");
        assert!(n.contains("[other]\nk = 2"), "{n}");
        let n = set_toml(t, "ready", "reference", "\"r\"");
        assert!(n.ends_with("[ready]\nreference = \"r\"\n"), "{n}");
        let n = set_toml(t, "other", "j", "1");
        assert!(n.contains("[other]\nj = 1\nk = 2"), "{n}");
    }

    #[test]
    fn a_star_stands_for_any_text_in_the_last_part() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("docs")).unwrap();
        std::fs::write(d.path().join("docs/Spec-v2.md"), "x").unwrap();
        assert_eq!(expand(d.path(), "docs/spec*"), ["docs/Spec-v2.md"]);
        assert!(expand(d.path(), "docs/nope*").is_empty());
    }
}
