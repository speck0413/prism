//! One run: the user's words go to one session unchanged; the gates judge the result in code
//! (the check's exit code, the frozen tests). A failed check gets one more try at the same size in
//! a fresh session with a short handoff; a second failure stops the run and RECOMMENDS what to do
//! next, and the user chooses (a bigger size only by choice, or `[escalate] auto`). The
//! orchestrator is a state machine: it never reads prose, only the exit code and the agent's
//! `SIGNAL:` line.

use crate::agents;
use crate::config::Config;
use crate::dispatch::{dispatch, Call};
use crate::engine::Meta;
use crate::gate::{self as flow, parse_signal, CheckResult, Signal};
use crate::runstate::{EscalateOption, Recommendation, RunLock, RunState};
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
    crate::check::detect(root).map(|f| f.cmd)
}

/// The kind of the check runs use: `[check] kind` when `[check] cmd` is set, else what the
/// project's files say, else `run`.
pub fn check_kind(root: &std::path::Path, cfg: &Config) -> crate::check::Kind {
    if !cfg.check.cmd.trim().is_empty() {
        return crate::check::Kind::parse(&cfg.check.kind);
    }
    crate::check::detect(root).map_or(crate::check::Kind::Run, |f| f.kind)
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
    /// The user's pick for a run that stopped and asked (`harness run --continue`).
    pub choice: Option<Choice>,
    /// A check command for this run only (the window's run box); `None`: the project's.
    pub check: Option<String>,
}

/// What the user picked when a run stopped after two failed checks.
#[derive(Debug, Clone, PartialEq)]
pub enum Choice {
    /// One line for the rules file, then retry at the same size.
    AddFact(String),
    /// A fresh session one size up, with a handoff.
    SizeUp,
    /// The user's smaller first step becomes the request.
    Split(String),
    /// Leave the files as they are.
    Stop,
}

impl Choice {
    /// The choice for an option id; `text` is the user's line where the option takes one.
    pub fn from_id(id: &str, text: Option<&str>) -> Option<Self> {
        let t = text.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        match id {
            "add-fact" => t.map(Self::AddFact),
            "split" => t.map(Self::Split),
            "size-up" => Some(Self::SizeUp),
            "stop" => Some(Self::Stop),
            _ => None,
        }
    }
}

/// Start a run of `request` (with `check`, or the project's check) as `harness run` does; for the
/// windows of the app, which run it on a worker thread.
pub fn start(
    ws: &Workspace,
    request: &str,
    check: Option<&str>,
    log: &mut dyn FnMut(&str),
) -> Result<Outcome> {
    let setup = Setup::load(ws)?;
    let opts = Opts {
        request: request.to_string(),
        check: check.map(str::to_string),
        ..Opts::default()
    };
    run(ws, &setup, &opts, log)
}

/// The run that stopped for the user, with the options to answer it; `None` when nothing waits.
pub fn pending(ws: &Workspace) -> Option<Recommendation> {
    RunState::load(ws, 0, "run").and_then(|s| s.needs_you)
}

/// Answer the stopped run with option `id` (`text` for add-fact and split) and run on, as
/// `harness run --continue --option id --text text` does; for the windows of the app.
pub fn answer(
    ws: &Workspace,
    id: &str,
    text: Option<&str>,
    log: &mut dyn FnMut(&str),
) -> Result<Outcome> {
    let choice = Choice::from_id(id, text).with_context(|| {
        templates::message(
            Some(ws),
            if matches!(id, "add-fact" | "split") {
                "esc_need_text"
            } else {
                "esc_bad_option"
            },
            &[],
        )
    })?;
    let setup = Setup::load(ws)?;
    let opts = Opts {
        cont: true,
        choice: Some(choice),
        ..Opts::default()
    };
    run(ws, &setup, &opts, log)
}

/// The option id a typed answer means: empty takes the default; a number, a letter (a, b, ...) or
/// an id picks that option.
pub fn pick(rec: &Recommendation, line: &str) -> Option<String> {
    let l = line.trim().to_lowercase();
    if l.is_empty() {
        return Some(rec.default.clone());
    }
    let by_index = |i: usize| rec.options.get(i).map(|o| o.id.clone());
    if let Ok(n) = l.parse::<usize>() {
        return by_index(n.checked_sub(1)?);
    }
    if l.len() == 1 && l.as_bytes()[0].is_ascii_lowercase() {
        return by_index((l.as_bytes()[0] - b'a') as usize);
    }
    rec.options.iter().find(|o| o.id == l).map(|o| o.id.clone())
}

/// Put the user's fact into the rules file: the first of `AGENTS.md` and `CLAUDE.md` that
/// exists, else a new `CLAUDE.md`.
fn add_fact(ws: &Workspace, fact: &str) -> Result<()> {
    let name = crate::context::RULES_FILES
        .iter()
        .find(|f| ws.root.join(f).exists())
        .unwrap_or(&"CLAUDE.md");
    let path = ws.root.join(name);
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(fact.trim());
    text.push('\n');
    std::fs::write(&path, text)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The check passed (or there was none and the agent said done).
    Done,
    /// Needs a person: why.
    NeedsYou { why: String },
    /// The user chose to stop: nothing more runs, the files stay as they are.
    Left,
    /// The check failed twice: stopped, with ranked options to choose from (also in the
    /// run-state file).
    Choose(Box<Recommendation>),
}

/// The check that judges the run, and that the agent did not write: `[checks] e2e` when the owner
/// changed it (the testbench gate), else the project's own test command.
pub fn gate_command(root: &std::path::Path, cfg: &Config) -> Option<String> {
    if !cfg.check.cmd.trim().is_empty() {
        return Some(cfg.check.cmd.trim().to_string());
    }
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
    // A leading `/test:...` says how this request is checked (see check.rs).
    let (ov, words) = crate::check::split_override(&opts.request);
    let gate = match &ov {
        crate::check::Override::None => None,
        crate::check::Override::Run(c) => Some(c.clone()),
        _ => opts
            .check
            .clone()
            .filter(|c| !c.trim().is_empty())
            .or_else(|| gate_command(&ws.root, cfg)),
    };
    let check_line = {
        use crate::check::{Kind, Override};
        let cmd = gate.clone().unwrap_or_default();
        let name = match (&ov, &gate) {
            (_, None) => "check-none",
            (Override::Write, _) => "check-write",
            (Override::E2e, _) => "check-e2e",
            (Override::Run(_), _) => "check-run",
            _ if check_kind(&ws.root, cfg) == Kind::E2e => "check-e2e",
            _ => "check-run",
        };
        templates::text(Some(ws), name, &[("cmd", &cmd)])
            .trim()
            .to_string()
    };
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
            log(&say(
                if cfg.escalate.auto {
                    "route_start"
                } else {
                    "route_start_ask"
                },
                &[],
            ));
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
    let mut request = words;
    let mut prompt = if check_line.is_empty() {
        request.clone()
    } else {
        format!("{request}\n\n{check_line}")
    };
    let mut resume = None;
    let mut ri = 0usize;
    let mut strikes = 0u32;
    if let Some(choice) = &opts.choice {
        let Some(l) = last.as_ref().filter(|l| l.needs_you.is_some()) else {
            return Ok(Outcome::NeedsYou {
                why: say("esc_no_pending", &[]),
            });
        };
        let rec = l.needs_you.clone().unwrap_or_default();
        request = l.request.clone();
        ri = l.rung.min(rungs.len() - 1);
        state.spent_usd = l.spent_usd;
        state.request = request.clone();
        let again = |ws: &Workspace, req: &str| handoff(ws, req, &rec.cmd, &rec.tried, &rec.tail);
        match choice {
            Choice::Stop => {
                RunState::clear(ws);
                return Ok(Outcome::Left);
            }
            Choice::AddFact(fact) => {
                add_fact(ws, fact)?;
                prompt = again(ws, &request);
            }
            Choice::SizeUp => {
                if ri + 1 >= rungs.len() {
                    return Ok(Outcome::NeedsYou {
                        why: say("esc_bad_option", &[]),
                    });
                }
                ri += 1;
                log(&say("run_escalated", &[("model", &rungs[ri].model)]));
                prompt = again(ws, &request);
            }
            Choice::Split(step) => {
                request = step.clone();
                state.request = request.clone();
                prompt = request.clone();
            }
        }
    } else if opts.cont {
        if let Some(l) = &last {
            resume = Some((l.session_id.clone(), l.session_model.clone()));
            state.spent_usd = 0.0;
        }
    }
    state.request = request.clone();
    loop {
        let rung = &rungs[ri];
        let last_rung = ri + 1 >= rungs.len();
        state.rung = ri;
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
                label: Some(request.chars().take(120).collect()),
                ..Meta::default()
            },
            ..Call::default()
        };
        // Saved before the call too, so the dashboard can say what is running.
        state.needs_you = None;
        state.save(ws);
        let out = dispatch(ws, setup, call)?;
        state.spent_usd += out.done.as_ref().map_or(0.0, |d| d.cost_usd);
        state.session_id = out.session_id.clone();
        state.session_model = Some(rung.model.clone());
        state.needs_you = None;
        state.save(ws);
        if let Some((_, resets)) = &out.rate_limit {
            return Ok(Outcome::NeedsYou {
                why: format!(
                    "usage limit{}",
                    resets.map_or(String::new(), |r| format!(", resets at {r}"))
                ),
            });
        }
        // A stop after a call keeps the options in the run-state file, so every front end shows
        // it as needs-you and can answer it (`harness run --continue --option ...`).
        let mut held = |why: String, tried: &str| -> Result<Outcome> {
            let mut rec = recommend(
                ws,
                setup,
                ri,
                rungs.len(),
                gate.as_deref().unwrap_or(""),
                "",
                tried,
            );
            rec.why = why.clone();
            state.needs_you = Some(rec);
            state.save(ws);
            Ok(Outcome::NeedsYou { why })
        };
        if let Some(rule) = &out.guard_tripped {
            return held(format!("guard tripped: {rule}"), "");
        }
        if let Some(e) =
            out.error
                .as_ref()
                .or(out.done.as_ref().filter(|d| d.is_error).map(|d| &d.result))
        {
            if cfg.escalate.auto && !last_rung {
                prompt = handoff(ws, &request, gate.as_deref().unwrap_or(""), "", e);
                ri += 1;
                log(&say("run_escalated", &[("model", &rungs[ri].model)]));
                continue;
            }
            return held(format!("the call failed: {e}"), "");
        }
        let (signal, note) = parse_signal(&out.last_text);
        if !opts.unfrozen {
            let bad = changed(&before, &trust::hash_matching(&ws.root, &freeze));
            if !bad.is_empty() {
                return held(say("run_tests_changed", &[("files", &bad.join(", "))]), "");
            }
        }
        if signal == Signal::Blocked {
            return held(
                say(
                    "stalled_blocked",
                    &[("model", &rung.model), ("note", &note)],
                ),
                &note,
            );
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
        strikes += 1;
        let tried = if signal == Signal::Malformed {
            String::new()
        } else {
            note
        };
        prompt = handoff(ws, &request, cmd, &tried, &tail);
        if cfg.escalate.auto && !last_rung {
            log(&say(
                "run_check_failed",
                &[("cmd", cmd), ("model", &rung.model)],
            ));
            ri += 1;
            strikes = 0;
            log(&say("run_escalated", &[("model", &rungs[ri].model)]));
            continue;
        }
        if strikes < 2 && !last_rung_final(cfg.escalate.auto, last_rung) {
            log(&say("run_retry", &[("cmd", cmd)]));
            continue;
        }
        let shown = lines[lines.len().saturating_sub(15)..].join("\n");
        let rec = recommend(ws, setup, ri, rungs.len(), cmd, &shown, &tried);
        state.needs_you = Some(rec.clone());
        state.save(ws);
        return Ok(Outcome::Choose(Box::new(rec)));
    }
}

/// With `auto` on the last size there is no retry: the first failure stops.
fn last_rung_final(auto: bool, last_rung: bool) -> bool {
    auto && last_rung
}

/// The size in plain words.
fn size_word(i: usize, n: usize) -> &'static str {
    match (n, i) {
        (1, _) => "chosen",
        (_, 0) => "small",
        (_, 1) => "medium",
        _ => "large",
    }
}

/// The ranked options for a run that failed twice, the default first.
fn recommend(
    ws: &Workspace,
    setup: &Setup,
    ri: usize,
    n: usize,
    cmd: &str,
    tail: &str,
    tried: &str,
) -> Recommendation {
    let say = |k: &str, v: &[(&str, &str)]| templates::message(Some(ws), k, v);
    let size = size_word(ri, n);
    let next = size_word(ri + 1, n);
    let mult = say(
        if ri == 0 {
            "esc_mult_first"
        } else {
            "esc_mult_later"
        },
        &[],
    );
    let opt = |id: &str, key: &str, text: bool| EscalateOption {
        id: id.into(),
        title: say(&format!("esc_{key}_title"), &[("next", next)]),
        reason: say(&format!("esc_{key}_reason"), &[]),
        cost: say(&format!("esc_{key}_cost"), &[("mult", &mult)]),
        needs_text: text,
    };
    let mut options = vec![opt("add-fact", "add_fact", true)];
    if ri + 1 < n {
        options.push(opt("size-up", "size_up", false));
    }
    options.push(opt("split", "split", true));
    options.push(opt("stop", "stop", false));
    let want = setup.config.escalate.default.as_str();
    let default = options
        .iter()
        .find(|o| o.id == want)
        .map_or("add-fact", |o| o.id.as_str())
        .to_string();
    // The default goes first.
    if let Some(i) = options.iter().position(|o| o.id == default) {
        let o = options.remove(i);
        options.insert(0, o);
    }
    Recommendation {
        why: say("esc_stopped", &[("cmd", cmd), ("size", size)]),
        cmd: cmd.into(),
        tail: tail.into(),
        tried: tried.into(),
        size: size.into(),
        options,
        default,
    }
}

fn handoff(ws: &Workspace, request: &str, cmd: &str, ruled_out: &str, log_tail: &str) -> String {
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
            ("request", request),
            ("cmd", cmd),
            ("ruled_out", &t(ruled_out)),
            ("log_tail", &t(log_tail)),
        ],
    )
}
