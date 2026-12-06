//! One run: the user's words go to one session unchanged; the gates judge the result in code
//! (the check's exit code, the frozen tests); a failed check sends the run to the next rung in a
//! fresh session with a short handoff. The orchestrator is a state machine: it never reads prose,
//! only the exit code and the agent's `SIGNAL:` line.

use crate::agents;
use crate::config::Config;
use crate::dispatch::{dispatch, Call};
use crate::engine::Meta;
use crate::gate::{self as flow, parse_signal, CheckResult, Signal};
use crate::runstate::{RunLock, RunState};
use crate::setup::Setup;
use crate::templates;
use crate::trust;
use crate::workspace::Workspace;
use anyhow::{Context, Result};
use std::time::Duration;

/// One step of the model ladder.
#[derive(Debug, Clone, PartialEq)]
pub struct Rung {
    /// The model setting: a family word or a `[models.<name>]` entry.
    pub model: String,
    pub effort: String,
}

/// The ladder: small at low effort, then medium, then large when `[route] large` names one.
pub fn ladder(cfg: &Config) -> Vec<Rung> {
    let r = &cfg.route;
    let mut v = vec![
        Rung {
            model: r.small.clone(),
            effort: r.effort_small.clone(),
        },
        Rung {
            model: r.medium.clone(),
            effort: r.effort_medium.clone(),
        },
    ];
    if !r.large.is_empty() {
        v.push(Rung {
            model: r.large.clone(),
            effort: r.effort_large.clone(),
        });
    }
    v
}

/// The command that checks the work and that the agent did not write: `[checks] test` when the
/// owner changed it, else what the project's own files say.
pub fn check_command(root: &std::path::Path, cfg: &Config) -> Option<String> {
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

/// What the caller asks of a run.
#[derive(Debug, Clone, Default)]
pub struct Opts {
    /// The user's words; the agent gets them as they are.
    pub request: String,
    /// A model setting (or `[models.<name>]`) that beats the routing.
    pub model: Option<String>,
    /// Testbench authoring: the agent cannot read the `[testbench] blind` folders.
    pub blind: bool,
    /// Carry on the last run's session (related follow-up) instead of a fresh one.
    pub cont: bool,
    /// Tests may change (test authoring): the frozen-test check is off.
    pub unfrozen: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The check passed (or there was none and the agent said done).
    Done,
    /// Needs a person: why.
    NeedsYou { why: String },
}

/// The check that judges the run, and that the agent did not write: `[checks] e2e` when the owner
/// changed it (the testbench gate), else the project's own test command.
pub fn gate_command(root: &std::path::Path, cfg: &Config) -> Option<String> {
    // `harness init` writes a Playwright command as a placeholder: only a changed one counts.
    match cfg
        .checks
        .get("e2e")
        .filter(|e| !e.is_empty() && *e != "npx playwright test")
    {
        Some(e) => Some(e.clone()),
        None => check_command(root, cfg),
    }
}

fn changed(
    old: &std::collections::BTreeMap<String, String>,
    now: &std::collections::BTreeMap<String, String>,
) -> Vec<String> {
    old.iter()
        .filter(|(k, h)| now.get(*k) != Some(*h))
        .map(|(k, _)| k.clone())
        .collect()
}

/// Run `opts.request`. `log` gets one plain line per step.
pub fn run(
    ws: &Workspace,
    setup: &Setup,
    opts: &Opts,
    log: &mut dyn FnMut(&str),
) -> Result<Outcome> {
    let _lock = RunLock::take(ws)?;
    let cfg = &setup.config;
    let say = |k: &str, v: &[(&str, &str)]| templates::message(Some(ws), k, v);
    let gate = gate_command(&ws.root, cfg);
    let rungs: Vec<Rung> = match opts
        .model
        .as_deref()
        .or(Some(cfg.model.as_str()).filter(|m| *m != "auto"))
    {
        Some(m) => vec![Rung {
            model: m.into(),
            effort: String::new(),
        }],
        None => {
            log(&say("route_start", &[]));
            ladder(cfg)
        }
    };
    let agent = agents::list(ws)?
        .into_iter()
        .find(|a| a.name == "run")
        .context("no run agent: run `harness init`")?;
    let freeze = cfg.checks.get("test_glob").cloned().unwrap_or_default();
    let before = if opts.unfrozen {
        Default::default()
    } else {
        trust::hash_matching(&ws.root, &freeze)
    };
    let hide = if opts.blind {
        cfg.testbench.blind.clone()
    } else {
        Vec::new()
    };
    let mut state = RunState {
        state: "run".into(),
        ..RunState::default()
    };
    let last = RunState::load(ws, 0, "run");
    let mut prompt = opts.request.clone();
    let mut resume = None;
    if opts.cont {
        if let Some(l) = &last {
            resume = Some((l.session_id.clone(), l.session_model.clone()));
            state.spent_usd = 0.0;
        }
    }
    for (i, rung) in rungs.iter().enumerate() {
        if i > 0 {
            log(&say("run_escalated", &[("model", &rung.model)]));
        }
        let left = (cfg.budget.run_usd > 0.0).then_some(cfg.budget.run_usd - state.spent_usd);
        if left.is_some_and(|l| l <= 0.0) {
            return Ok(Outcome::NeedsYou {
                why: say(
                    "budget_spent",
                    &[
                        ("spent", &format!("{:.2}", state.spent_usd)),
                        ("limit", &cfg.budget.run_usd.to_string()),
                    ],
                ),
            });
        }
        let per_call = cfg.guard.max_budget_usd_per_call;
        let max_budget_usd = left.filter(|l| per_call <= 0.0 || *l < per_call);
        // A session continues only on the model it ran on.
        let resume_id = resume
            .take()
            .filter(|(_, m)| m.as_deref().is_none_or(|m| m == rung.model))
            .map(|(id, _)| id);
        let call = Call {
            prompt: prompt.clone(),
            agent: Some(agent.clone()),
            model: Some(rung.model.clone()),
            effort: Some(rung.effort.clone()).filter(|e| !e.is_empty()),
            resume: resume_id,
            hide: hide.clone(),
            no_subagents: true,
            max_budget_usd,
            extra_allow: gate.iter().map(|c| format!("Bash({c}:*)")).collect(),
            meta: Meta {
                agent: Some("run".into()),
                ..Meta::default()
            },
            ..Call::default()
        };
        let out = dispatch(ws, setup, call)?;
        state.spent_usd += out.done.as_ref().map_or(0.0, |d| d.cost_usd);
        state.session_id = out.session_id.clone();
        state.session_model = Some(rung.model.clone());
        state.save(ws);
        if let Some((_, resets)) = &out.rate_limit {
            return Ok(Outcome::NeedsYou {
                why: format!(
                    "usage limit{}",
                    resets.map_or(String::new(), |r| format!(", resets at {r}"))
                ),
            });
        }
        if let Some(rule) = &out.guard_tripped {
            return Ok(Outcome::NeedsYou {
                why: format!("guard tripped: {rule}"),
            });
        }
        if let Some(e) =
            out.error
                .as_ref()
                .or(out.done.as_ref().filter(|d| d.is_error).map(|d| &d.result))
        {
            if i + 1 < rungs.len() {
                prompt = handoff(ws, opts, gate.as_deref().unwrap_or(""), "", e);
                continue;
            }
            return Ok(Outcome::NeedsYou {
                why: format!("the call failed: {e}"),
            });
        }
        let (signal, note) = parse_signal(&out.last_text);
        if !opts.unfrozen {
            let bad = changed(&before, &trust::hash_matching(&ws.root, &freeze));
            if !bad.is_empty() {
                return Ok(Outcome::NeedsYou {
                    why: say("run_tests_changed", &[("files", &bad.join(", "))]),
                });
            }
        }
        if signal == Signal::Blocked {
            return Ok(Outcome::NeedsYou {
                why: say(
                    "stalled_blocked",
                    &[("model", &rung.model), ("note", &note)],
                ),
            });
        }
        let Some(cmd) = &gate else {
            // Nothing the agent did not write to judge by: the agent's word stands, and says so.
            return Ok(Outcome::Done);
        };
        let logp = crate::sandbox::ensure_tmp(ws).join("gate.log");
        let timeout = Duration::from_secs(cfg.run.default_check_timeout_secs);
        let result = flow::run_check(ws, &cfg.sandbox, cmd, &logp, timeout)?;
        if matches!(result, CheckResult::Exit(0)) {
            return Ok(Outcome::Done);
        }
        let tail = std::fs::read_to_string(&logp).unwrap_or_default();
        let lines: Vec<&str> = tail.lines().collect();
        let tail = lines[lines.len().saturating_sub(cfg.run.tail_lines)..].join("\n");
        log(&say(
            "run_check_failed",
            &[("cmd", cmd), ("model", &rung.model)],
        ));
        prompt = handoff(ws, opts, cmd, &out.last_text, &tail);
        if matches!(result, CheckResult::TimedOut) && i + 1 >= rungs.len() {
            break;
        }
    }
    Ok(Outcome::NeedsYou {
        why: say("run_gave_up", &[("cmd", gate.as_deref().unwrap_or(""))]),
    })
}

fn handoff(ws: &Workspace, opts: &Opts, cmd: &str, ruled_out: &str, log_tail: &str) -> String {
    let t = |s: &str| {
        s.chars()
            .rev()
            .take(800)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<String>()
    };
    templates::text(
        Some(ws),
        "run-handoff",
        &[
            ("request", &opts.request),
            ("cmd", cmd),
            ("ruled_out", &t(ruled_out)),
            ("log_tail", &t(log_tail)),
        ],
    )
}
