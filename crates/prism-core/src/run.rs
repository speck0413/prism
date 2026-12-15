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
    // `prism init` writes `cargo test` as a placeholder: only a changed one is the owner's.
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

/// How much a run's check must show before the run counts as done. A build asks for more than
/// "the check exited 0": the check must also say that tests ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tests {
    /// The check's exit code is the whole verdict (an ordinary run).
    #[default]
    Off,
    /// The build's first card: the project's check is the script the agent wrote, and at least
    /// one test must run.
    Setup,
    /// A card of the build: the check passes and at least one test ran.
    Card,
    /// The build's last card: the check passes, tests ran, and no acceptance test is skipped.
    Final,
}

/// The check script the build's first card writes, in the project's root.
pub const CHECK_SCRIPT: &str = "prism-check.sh";

/// What the check says about the tests it ran: the check writes this as JSON to the file named
/// by `PRISM_TESTS`, with the counts from its test runner's own report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
pub struct TestReport {
    #[serde(default)]
    pub ran: u64,
    #[serde(default)]
    pub skipped: u64,
}

/// Where a check reports its test counts.
pub fn report_path(ws: &Workspace) -> std::path::PathBuf {
    crate::sandbox::ensure_tmp(ws).join("tests.json")
}

/// The counts the last check reported; none when it wrote nothing readable.
pub fn read_report(ws: &Workspace) -> Option<TestReport> {
    serde_json::from_str(&std::fs::read_to_string(report_path(ws)).ok()?).ok()
}

/// What a check that exited `exit` and reported `report` means for a run that needs `need`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Judged {
    Pass,
    /// The check failed.
    Failed,
    /// It exited 0 but no test ran.
    NoTests,
    /// It exited 0 and tests ran, but acceptance tests are still skipped.
    Skipped,
}

pub fn judge(need: Tests, exited_zero: bool, report: Option<TestReport>) -> Judged {
    if !exited_zero {
        return Judged::Failed;
    }
    if need == Tests::Off {
        return Judged::Pass;
    }
    match report {
        Some(r) if r.ran >= 1 && (need != Tests::Final || r.skipped == 0) => Judged::Pass,
        Some(r) if r.ran >= 1 => Judged::Skipped,
        _ => Judged::NoTests,
    }
}

/// Make the script the first card wrote the project's check; its command, if the script is there.
fn use_check_script(ws: &Workspace) -> Option<String> {
    if !ws.root.join(CHECK_SCRIPT).is_file() {
        return None;
    }
    let cmd = format!("sh {CHECK_SCRIPT}");
    let now = Config::load(ws).map(|c| c.check.cmd).unwrap_or_default();
    if now.trim() != cmd {
        let _ = crate::edit::set_check(ws, &cmd);
    }
    Some(cmd)
}

/// May the agent run the project's check script itself? Every card of a build may: the script is
/// the project's own test command, and a card (or the final one) tries it before it says done.
fn check_script_allowed(tests: Tests) -> bool {
    tests != Tests::Off
}

/// What the caller asks of a run.
#[derive(Debug, Clone, Default)]
pub struct Opts {
    /// What the check must show (a build's cards need tests to have run).
    pub tests: Tests,
    /// Commit before the first card, for FINAL review.
    pub base: String,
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
    /// A build card's id: tests that existed before may not change, except files named for this
    /// id (its own acceptance test). Empty: no such exception.
    pub own: String,
    /// The user's pick for a run that stopped and asked (`prism run --continue`).
    pub choice: Option<Choice>,
    /// A check command for this run only (the window's run box); `None`: the project's.
    pub check: Option<String>,
    /// Nobody is there to answer a question (`prism run --headless`, no terminal): on the last
    /// model of the ladder the agent is asked to make its best guess and say what it assumed.
    pub unattended: bool,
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

/// Start a run of `request` (with `check`, or the project's check) as `prism run` does; for the
/// windows of the app, which run it on a worker thread.
pub fn start(
    ws: &Workspace,
    request: &str,
    check: Option<&str>,
    log: &mut dyn FnMut(&str),
) -> Result<Outcome> {
    let setup = Setup::load(ws)?;
    let _scope = crate::stop::RunScope::enter();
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

/// The existing tests the last run changed and the review accepted as following from the
/// request (empty when none): listed first in every front end's summary of a finished run.
pub fn tests_changed(ws: &Workspace) -> Vec<String> {
    RunState::load(ws, 0, "run").map_or_else(Vec::new, |s| s.tests_changed)
}

/// The words after a finished run's summary that name the changed tests (empty when none).
pub fn tests_changed_words(ws: &Workspace) -> String {
    let files = tests_changed(ws);
    if files.is_empty() {
        return String::new();
    }
    templates::message(
        Some(ws),
        "run_tests_expected",
        &[("files", &files.join(", "))],
    )
}

/// Answer the stopped run with option `id` (`text` for add-fact and split) and run on, as
/// `prism run --continue --option id --text text` does; for the windows of the app.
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
    let _scope = crate::stop::RunScope::enter();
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
    // A fact is one line of the rules file, however the person typed it.
    text.push_str(&fact.split_whitespace().collect::<Vec<_>>().join(" "));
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
    /// The agent signalled that a package it needed would not install: the plain line.
    Install { why: String },
    /// The user chose to stop: nothing more runs, the files stay as they are.
    Left,
    /// The check failed twice: stopped, with ranked options to choose from (also in the
    /// run-state file).
    Choose(Box<Recommendation>),
    /// The check passed, or there was none, but no test ran: Prism cannot tell if it works.
    NoTests { why: String },
    /// The agent edited no file (git's own account of the tree), so the run is not done: the
    /// agent's last reply is kept for the person.
    NothingChanged { reply: String },
    /// A gate file (`.prism/prism.toml`, agents, prompts, extensions, `mcp.json`) changed since
    /// the run's snapshot: nothing was accepted. Why, in plain words; a new run approves them.
    GatesChanged { why: String },
}

/// The check that judges the run, and that the agent did not write: `[checks] e2e` when the owner
/// changed it (the testbench gate), else the project's own test command.
pub fn gate_command(root: &std::path::Path, cfg: &Config) -> Option<String> {
    if !cfg.check.cmd.trim().is_empty() {
        return Some(cfg.check.cmd.trim().to_string());
    }
    // `prism init` writes a Playwright command as a placeholder: only a changed one counts.
    match cfg
        .checks
        .get("e2e")
        .filter(|e| !e.is_empty() && *e != "npx playwright test")
    {
        Some(e) => Some(e.clone()),
        None => check_command(root, cfg),
    }
}

/// Does the file's name carry the card id (`tests/test_T01.py`, not `test_T010.py`)?
pub fn carries_id(path: &str, id: &str) -> bool {
    if id.is_empty() {
        return false;
    }
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let id = id.to_lowercase();
    name.match_indices(&id)
        .any(|(i, _)| !name[i + id.len()..].starts_with(|c: char| c.is_ascii_digit()))
}

/// A test list file: the one place a test is registered (`mod x;`, an import), by its known name.
fn is_list_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let in_tests = path
        .split('/')
        .rev()
        .skip(1)
        .any(|d| matches!(d, "test" | "tests" | "__tests__" | "spec"));
    name == "__init__.py"
        || (in_tests
            && matches!(
                name,
                "mod.rs" | "main.rs" | "lib.rs" | "index.js" | "index.ts"
            ))
}

/// True when `new` is `old` with lines added: every old line is still there, in order.
fn only_added_lines(old: &str, new: &str) -> bool {
    let mut now = new.lines();
    old.lines().all(|o| now.any(|n| n == o))
}

/// The text of the test list files among the frozen ones, taken before a call.
fn list_texts(
    root: &std::path::Path,
    frozen: &std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    frozen
        .keys()
        .filter(|k| is_list_file(k))
        .filter_map(|k| Some((k.clone(), std::fs::read_to_string(root.join(k)).ok()?)))
        .collect()
}

fn changed(
    old: &std::collections::BTreeMap<String, String>,
    now: &std::collections::BTreeMap<String, String>,
    own: &str,
    lists: &std::collections::BTreeMap<String, String>,
    root: &std::path::Path,
) -> Vec<String> {
    old.iter()
        .filter(|(k, h)| now.get(*k) != Some(*h) && !carries_id(k, own))
        .filter(|(k, _)| {
            let added = lists.get(*k).is_some_and(|before| {
                std::fs::read_to_string(root.join(k))
                    .is_ok_and(|text| only_added_lines(before, &text))
            });
            !added
        })
        .map(|(k, _)| k.clone())
        .collect()
}

/// The run ended because the person pressed Stop: nothing waits for an answer, the files stay.
fn stopped_by_person(ws: &Workspace) -> Outcome {
    RunState::clear(ws);
    Outcome::Left
}

/// Run `opts.request`. `log` gets one plain line per step.
pub fn run(
    ws: &Workspace,
    setup: &Setup,
    opts: &Opts,
    log: &mut dyn FnMut(&str),
) -> Result<Outcome> {
    // A new run edits the project: the person's own changes are committed first. A run that
    // carries on (an answer, `--continue`) goes on with the files it already changed.
    if !opts.cont && opts.choice.is_none() {
        crate::gitguard::require_clean(&ws.root)?;
    }
    let lock = RunLock::take(ws)?;
    // What the run writes is told from the person's edits made meanwhile (outside git: nothing).
    let watch = crate::gitguard::is_repo(&ws.root)
        .then(|| crate::gitguard::Watch::start(&ws.root).ok())
        .flatten();
    // An answer carries on the saved request (its state is cleared once the run is done).
    let mut title = opts.request.trim().to_string();
    if title.is_empty() {
        title = RunState::load(ws, 0, "run")
            .map(|s| s.request)
            .unwrap_or_default();
    }
    let out = run_under_lock(ws, setup, opts, log, &lock);
    if let Some(w) = watch {
        commit_run(ws, &title, &w, &out, log);
    }
    out
}

/// However a run ended, what it changed is one commit of only its own files, so no edit of
/// Prism's is left uncommitted (the next run would take it for the person's). A run that is not
/// done keeps its work too (its card says the files stay as they are): `git revert` takes it
/// back. The person's edits made meanwhile stay out, uncommitted.
fn commit_run(
    ws: &Workspace,
    title: &str,
    w: &crate::gitguard::Watch,
    out: &Result<Outcome>,
    log: &mut dyn FnMut(&str),
) {
    let title: String = title
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .take(72)
        .collect();
    let key = if matches!(out, Ok(Outcome::Done)) {
        "run_commit_done"
    } else {
        "run_commit_partial"
    };
    let message = templates::message(Some(ws), key, &[("title", &title)]);
    if let Err(e) = w.commit(&message) {
        log(&templates::message(
            Some(ws),
            "run_commit_failed",
            &[("why", &format!("{e:#}"))],
        ));
    }
}

/// A plan build already holds the workspace lock for the whole sequence of cards.
pub(crate) fn run_under_lock(
    ws: &Workspace,
    setup: &Setup,
    opts: &Opts,
    log: &mut dyn FnMut(&str),
    lock: &RunLock,
) -> Result<Outcome> {
    lock.check_workspace(ws)?;
    let mut gates = setup.gates.clone();
    crate::runstate::set_step(ws, "build");
    let out = match run_locked(ws, setup, opts, &mut gates, log) {
        // However the run ended, an outcome reached after a gate file changed is not used.
        Ok(o) if !matches!(o, Outcome::GatesChanged { .. }) => {
            Ok(refuse_changed_gates(ws, &gates).unwrap_or(o))
        }
        other => other,
    };
    crate::runstate::clear_step(ws);
    // The person's phone hears how it ended (Settings > Notifications).
    #[cfg(feature = "web")]
    crate::push::run_ended(ws, &opts.request, &out);
    out
}

/// `Some` refusal when a gate file changed since `gates` was taken (see `trust::Gates`). The run
/// state keeps no options: the person looks at the change, and a new run (or `--continue`)
/// takes a new snapshot, which is how the files are approved again.
fn refuse_changed_gates(ws: &Workspace, gates: &trust::Gates) -> Option<Outcome> {
    let why = gates.verify(ws).err()?;
    if let Some(mut s) = RunState::load(ws, 0, "run") {
        s.needs_you = None;
        s.save(ws);
    }
    Some(Outcome::GatesChanged { why })
}

fn run_locked(
    ws: &Workspace,
    setup: &Setup,
    opts: &Opts,
    gates: &mut trust::Gates,
    log: &mut dyn FnMut(&str),
) -> Result<Outcome> {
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
    let mut rungs: Vec<Rung> = match opts
        .model
        .as_deref()
        .or(Some(cfg.model.as_str()).filter(|m| *m != "auto"))
    {
        Some(m) => vec![Rung {
            model: m.into(),
            effort: String::new(),
        }],
        None => {
            let rungs = ladder(cfg);
            let first = rungs
                .first()
                .map(|r| setup.model_words(&r.model))
                .unwrap_or_default();
            log(&say(
                if cfg.escalate.auto {
                    "route_start"
                } else {
                    "route_start_ask"
                },
                &[("model", &first)],
            ));
            rungs
        }
    };
    let agent = agents::list(ws)?
        .into_iter()
        .find(|a| a.name == "run")
        .context("no run agent: run `prism init`")?;
    let freeze = cfg.checks.get("test_glob").cloned().unwrap_or_default();
    let before = if opts.unfrozen {
        Default::default()
    } else {
        trust::frozen_hashes(&ws.root, &freeze, gate.as_deref().unwrap_or(""))
    };
    let lists = list_texts(&ws.root, &before);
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
    let mut fixing_review = false;
    // The review reads a passing change once; its findings go to the agent once.
    let needs_review = cfg.review.enabled
        && matches!(opts.tests, Tests::Off | Tests::Final)
        && !opts.unfrozen
        && !opts.blind;
    let mut reviewed = !needs_review;
    // An ordinary run may change an existing test when the request needs it: the review decides
    // from the diff (`TESTS:` line). Not for a build (its cards' tests are the spec), a blind
    // run, `--unfrozen` (nothing to judge) or with the review off (nobody to judge).
    let judge_tests = review_judges_tests(opts, cfg.review.enabled);
    // Changed tests waiting for that verdict, and those the review accepted (name -> hash).
    let mut pending_tests: Vec<String> = Vec::new();
    let mut accepted: std::collections::BTreeMap<String, String> = Default::default();
    // The list keys of the harnesses that said they are unavailable during this run.
    let mut unavailable: Vec<String> = Vec::new();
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
                log(&say(
                    "run_escalated",
                    &[("model", &setup.model_words(&rungs[ri].model))],
                ));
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
    // The tree as it is now: an ordinary run that leaves it as it was changed nothing. Not for a
    // run that carries on another (its files are already partly changed) or a build's card.
    let start_tree = (opts.tests == Tests::Off && opts.choice.is_none() && !opts.cont)
        .then(|| crate::checkpoint::mark(&ws.root))
        .flatten();
    let steps = crate::guard::TurnLimits::default();
    let mut stepped = false;
    loop {
        if crate::stop::cancelled() {
            return Ok(stopped_by_person(ws));
        }
        let rung = &rungs[ri];
        let last_rung = ri + 1 >= rungs.len();
        state.rung = ri;
        let max_budget_usd = match dispatch_budget(ws, setup, &rung.model, state.spent_usd) {
            Ok(limit) => limit,
            Err(stop) => return Ok(stop),
        };
        // Nothing is sent to an agent after a gate file changed (by the last call, its check, or
        // anything else since the run's snapshot).
        if let Some(refused) = refuse_changed_gates(ws, gates) {
            return Ok(refused);
        }
        // A session continues only on the model it ran on.
        let resume_id = resume
            .take()
            .filter(|(_, m)| m.as_deref().is_none_or(|m| m == rung.model))
            .map(|(id, _)| id);
        // A fresh review retry (including a fallback) has no conversation to refer to.
        let mut call_prompt = if fixing_review && resume_id.is_none() {
            format!("{request}\n\n{check_line}\n\n{prompt}")
        } else {
            prompt.clone()
        };
        // No one to ask and no bigger model to hand over to: the best guess, said out loud.
        if opts.unattended && last_rung && opts.tests == Tests::Off {
            call_prompt.push_str("\n\n");
            call_prompt.push_str(templates::text(Some(ws), "run-assume", &[]).trim());
        }
        let call = Call {
            prompt: call_prompt,
            agent: Some(agent.clone()),
            model: Some(rung.model.clone()),
            effort: Some(rung.effort.clone()).filter(|e| !e.is_empty()),
            resume: resume_id,
            hide: hide.clone(),
            no_subagents: true,
            max_budget_usd,
            extra_allow: gate
                .iter()
                .cloned()
                .chain(check_script_allowed(opts.tests).then(|| format!("sh {CHECK_SCRIPT}")))
                .map(|c| format!("Bash({c}:*)"))
                .collect(),
            meta: Meta {
                limits: steps.clone(),
                agent: Some("run".into()),
                label: Some(request.chars().take(120).collect()),
                ..Meta::default()
            },
            ..Call::default()
        };
        // Saved before the call too, so the dashboard can say what is running.
        state.needs_you = None;
        state.save(ws);
        let out = match dispatch(ws, setup, call) {
            // The call was ended by the Stop button: that is not a failure.
            Err(_) if crate::stop::cancelled() => return Ok(stopped_by_person(ws)),
            r => r?,
        };
        if crate::stop::cancelled() {
            return Ok(stopped_by_person(ws));
        }
        let cost = out.cost_usd();
        state.spent_usd += cost;
        let spent_now = format!("{:.2}", state.spent_usd);
        if crate::autoroute::above_pick(cfg, &rung.model) {
            crate::autoroute::spend_above_pick(&rung.model, cost);
        }
        state.session_id = out.session_id.clone();
        state.session_model = Some(rung.model.clone());
        state.needs_you = None;
        state.save(ws);
        // The harness is out of tokens or unreachable: an unattended run follows the person's
        // fallback list (`[fallback] order`), says so in its log and counts it; a fresh session
        // starts on the next entry with the same request. No list: as before.
        if let Some(u) = &out.unavailable {
            let current = crate::fallback::key_of(cfg, &rungs[ri].model);
            unavailable.push(current.clone());
            let from = crate::fallback::display_name(cfg, &current);
            let why = crate::fallback::why_words(Some(ws), &from, u);
            if let Some(to) = crate::fallback::next(setup, &current, &unavailable) {
                let n = match crate::fallback::record(ws, "run", &current, &to, u, false) {
                    crate::stream::Event::Fallback { n, .. } => n,
                    _ => 0,
                };
                log(&say(
                    "fallback_moved",
                    &[
                        ("n", &n.to_string()),
                        ("why", &why),
                        ("model", &to.model),
                        ("harness", &to.harness),
                    ],
                ));
                // The rest of the ladder was on the harness that is out: the fallback is the
                // last rung.
                rungs.truncate(ri);
                rungs.push(Rung {
                    model: to.setting.clone(),
                    effort: String::new(),
                });
                continue;
            }
            if !cfg.fallback.order.is_empty() {
                return Ok(Outcome::NeedsYou {
                    why: say("fallback_none_left", &[("why", &why)]),
                });
            }
        }
        if let Some((_, resets)) = &out.rate_limit {
            return Ok(Outcome::NeedsYou {
                why: format!(
                    "usage limit{}",
                    resets.map_or(String::new(), |r| format!(", resets at {r}"))
                ),
            });
        }
        fixing_review = false;
        // A stop after a call keeps the options in the run-state file, so every front end shows
        // it as needs-you and can answer it (`prism run --continue --option ...`).
        let mut held = |why: String, tried: &str| -> Result<Outcome> {
            Ok(hold(
                ws,
                setup,
                &mut state,
                (ri, &rungs),
                gate.as_deref().unwrap_or(""),
                why,
                tried,
            ))
        };
        if let Some(rule) = &out.guard_tripped {
            if crate::guard::size_limit(rule) {
                return held(say("guard_run", &[]), "");
            }
            if rule == crate::guard::MAX_BUDGET {
                return held(say("run_call_budget", &[]), "");
            }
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
                log(&say(
                    "run_escalated",
                    &[("model", &setup.model_words(&rungs[ri].model))],
                ));
                continue;
            }
            return held(format!("the call failed: {e}"), "");
        }
        // The agent may have rewritten what judges it (Bash can reach `.prism/`): no precheck,
        // check or verdict runs on changed gate files.
        if let Some(refused) = refuse_changed_gates(ws, gates) {
            return Ok(refused);
        }
        let (signal, note) = parse_signal(&out.last_text);
        if !opts.unfrozen {
            let now_hashes = trust::frozen_hashes(&ws.root, &freeze, gate.as_deref().unwrap_or(""));
            let mut bad = changed(&before, &now_hashes, &opts.own, &lists, &ws.root);
            // What the review accepted stays accepted only while it is byte for byte as reviewed.
            bad.retain(|f| {
                accepted.get(f).map(String::as_str)
                    != Some(now_hashes.get(f).map_or("", String::as_str))
            });
            if !bad.is_empty() {
                if !judge_tests || reviewed {
                    return held(say("run_tests_changed", &[("files", &bad.join(", "))]), "");
                }
                pending_tests = bad;
            } else {
                pending_tests.clear();
            }
        }
        // A package that would not install is red only when the check cannot pass without it: the
        // check below decides, and the report counts only acceptance skips.
        let missing = (signal == Signal::InstallFailed).then(|| note.clone());
        // No file changed, or the agent gave up: one more try a size up before anything stops.
        // Git's account of the tree decides "no file changed"; the signal decides "gave up".
        let empty = missing.is_none()
            && start_tree.as_deref().is_some_and(|m| {
                crate::checkpoint::changed_since(&ws.root, m).is_some_and(|f| f.is_empty())
            });
        if (empty || signal == Signal::Blocked) && !stepped && cfg.escalate.auto && !last_rung {
            stepped = true;
            let from = setup.model_words(&rung.model);
            let spent = spent_now.clone();
            ri += 1;
            let to = setup.model_words(&rungs[ri].model);
            let (line, what) = if empty {
                ("run_up_empty", "run_what_empty")
            } else {
                ("run_up_gaveup", "run_what_gaveup")
            };
            log(&say(
                line,
                &[("from", &from), ("spent", &spent), ("model", &to)],
            ));
            let tried = if signal == Signal::Malformed {
                String::new()
            } else {
                note.clone()
            };
            prompt = templates::text(
                Some(ws),
                "run-again",
                &[
                    ("request", &request),
                    ("what", &say(what, &[])),
                    ("note", &tried),
                ],
            );
            strikes = 0;
            continue;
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
        if empty {
            return Ok(Outcome::NothingChanged {
                reply: out.last_text.clone(),
            });
        }
        let need = opts.tests;
        let now = if need == Tests::Setup {
            let cmd = use_check_script(ws);
            // Prism's own write of `[check] cmd` is not a change behind the person's back.
            *gates = trust::Gates::take(ws);
            cmd
        } else {
            gate.clone()
        };
        let cmd = match now {
            Some(c) => c,
            // Nothing the agent did not write to judge by: the agent's word stands, and says so.
            None if need == Tests::Off && missing.is_none() && pending_tests.is_empty() => {
                if signal == Signal::Done {
                    return Ok(Outcome::Done);
                }
                if signal == Signal::ChangesNeeded {
                    return held(
                        say(
                            "stalled_blocked",
                            &[("model", &rung.model), ("note", &note)],
                        ),
                        &note,
                    );
                }
                return held(say("run_no_verdict", &[]), "");
            }
            None if !pending_tests.is_empty() => {
                // Nothing ran, so there is nothing to review: today's stop.
                let files = pending_tests.join(", ");
                return held(say("run_tests_changed", &[("files", &files)]), "");
            }
            None => String::new(),
        };
        let cmd = &cmd;
        let mut lacking: Option<(&str, &str)> = None;
        let mut tail = String::new();
        if cmd.is_empty() {
            lacking = Some(("build_no_tests", "run_no_check_tail"));
        } else {
            let logp = crate::sandbox::ensure_tmp(ws).join("gate.log");
            let timeout = Duration::from_secs(cfg.run.default_check_timeout_secs);
            let _ = std::fs::remove_file(report_path(ws));
            let env = [("PRISM_TESTS", report_path(ws).display().to_string())];
            crate::runstate::set_step(ws, "check");
            let result = crate::gitguard::busy(&ws.root, || {
                flow::run_check_env(ws, &cfg.sandbox, cmd, &logp, timeout, &env)
            });
            crate::runstate::set_step(ws, "build");
            let result = result?;
            if crate::stop::cancelled() {
                return Ok(stopped_by_person(ws));
            }
            let zero = matches!(result, CheckResult::Exit(0));
            match judge(need, zero, read_report(ws)) {
                Judged::Pass if !reviewed => {
                    reviewed = true;
                    let model = match cfg.review.model.trim() {
                        "" => &cfg.route.small,
                        m => m,
                    };
                    let limit = match dispatch_budget(ws, setup, model, state.spent_usd) {
                        Ok(limit) => limit,
                        Err(stop) => return Ok(stop),
                    };
                    let seen = review(
                        ws,
                        setup,
                        opts,
                        &request,
                        &pending_tests,
                        &steps,
                        model,
                        limit,
                        &mut state,
                        log,
                    );
                    if crate::stop::cancelled() {
                        return Ok(stopped_by_person(ws));
                    }
                    if seen.size_limit {
                        return Ok(hold(
                            ws,
                            setup,
                            &mut state,
                            (ri, &rungs),
                            cmd,
                            say("guard_run", &[]),
                            "",
                        ));
                    }
                    if !pending_tests.is_empty() {
                        // Only an explicit `TESTS: expected` lets the changed tests through.
                        if seen.tests != Some(true) {
                            let files = pending_tests.join(", ");
                            return Ok(hold(
                                ws,
                                setup,
                                &mut state,
                                (ri, &rungs),
                                gate.as_deref().unwrap_or(""),
                                say("run_tests_changed", &[("files", &files)]),
                                "",
                            ));
                        }
                        let now_hashes =
                            trust::frozen_hashes(&ws.root, &freeze, gate.as_deref().unwrap_or(""));
                        for f in &pending_tests {
                            // A deleted test is accepted as deleted (empty hash).
                            let h = now_hashes.get(f).cloned().unwrap_or_default();
                            accepted.insert(f.clone(), h);
                        }
                        state.tests_changed = pending_tests.clone();
                        state.save(ws);
                        log(&say(
                            "run_tests_expected",
                            &[("files", &pending_tests.join(", "))],
                        ));
                        pending_tests.clear();
                    }
                    let Some(findings) = seen.findings else {
                        return Ok(Outcome::Done);
                    };
                    prompt = templates::text(Some(ws), "review-fix", &[("findings", &findings)]);
                    fixing_review = true;
                    let backend =
                        crate::backend::name_for(cfg, Some(&rung.model), agent.backend.as_deref());
                    let backend = setup.backend(Some(backend))?;
                    // One it cannot continue (pi's session is gone) starts fresh with the task.
                    if !state.session_id.is_empty()
                        && backend.capabilities().resume
                        && backend.can_continue(&state.session_id, None)
                    {
                        resume = Some((state.session_id.clone(), state.session_model.clone()));
                    }
                    continue;
                }
                Judged::Pass => return Ok(Outcome::Done),
                Judged::NoTests => lacking = Some(("build_no_tests", "run_no_tests_tail")),
                Judged::Skipped => {
                    lacking = Some(("build_skipped_tests", "run_skipped_tests_tail"))
                }
                Judged::Failed => {
                    let text = std::fs::read_to_string(&logp).unwrap_or_default();
                    let lines: Vec<&str> = text.lines().collect();
                    tail = lines[lines.len().saturating_sub(cfg.run.tail_lines)..].join("\n");
                }
            }
        }
        if let Some(name) = &missing {
            let why = say("run_install_failed", &[("name", name)]);
            return held(why.clone(), name).map(|_| Outcome::Install { why });
        }
        if let Some((_, agent_line)) = lacking {
            tail = say(agent_line, &[]);
        }
        let lines: Vec<&str> = tail.lines().collect();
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
            log(&say(
                "run_escalated",
                &[("model", &setup.model_words(&rungs[ri].model))],
            ));
            continue;
        }
        if strikes < 2 && !last_rung_final(cfg.escalate.auto, last_rung) {
            log(&say("run_retry", &[("cmd", cmd)]));
            continue;
        }
        if let Some((why, _)) = lacking {
            return Ok(Outcome::NoTests { why: say(why, &[]) });
        }
        let shown = lines[lines.len().saturating_sub(15)..].join("\n");
        let rec = recommend(ws, setup, ri, &rungs, cmd, &shown, &tried);
        state.needs_you = Some(rec.clone());
        state.save(ws);
        return Ok(Outcome::Choose(Box::new(rec)));
    }
}

/// All implementation and review calls share the run limit and daily picker allowance.
/// None leaves the configured per-call guard in force.
fn dispatch_budget(
    ws: &Workspace,
    setup: &Setup,
    model: &str,
    spent: f64,
) -> Result<Option<f64>, Outcome> {
    let cfg = &setup.config;
    let mut left = (cfg.budget.run_usd > 0.0).then_some(cfg.budget.run_usd - spent);
    if left.is_some_and(|l| l <= 0.0) {
        return Err(Outcome::NeedsYou {
            why: templates::message(
                Some(ws),
                "budget_spent",
                &[
                    ("spent", &format!("{spent:.2}")),
                    ("limit", &cfg.budget.run_usd.to_string()),
                ],
            ),
        });
    }
    if crate::autoroute::above_pick(cfg, model) {
        let cap = cfg.route.above_pick_usd_per_day;
        // A ledger that cannot be read counts as spent up to the cap.
        let today = crate::autoroute::spent_above_pick_checked().min(cap.max(0.0));
        if !room_for(cfg, model, today) {
            return Err(Outcome::NeedsYou {
                why: templates::message(
                    Some(ws),
                    "run_up_capped",
                    &[
                        ("model", &setup.model_words(model)),
                        ("spent", &format!("{today:.2}")),
                        ("cap", &format!("{cap:.2}")),
                    ],
                ),
            });
        }
        let daily = cap - today;
        left = Some(left.map_or(daily, |l| l.min(daily)));
    }
    Ok(left)
}

/// Whether a call on `model` fits: a model of the picker always does; one outside it only while
/// today's spend on such models (`spent`) is under `[route] above_pick_usd_per_day`.
fn room_for(cfg: &Config, model: &str, spent: f64) -> bool {
    !crate::autoroute::above_pick(cfg, model)
        || (cfg.route.above_pick_usd_per_day > 0.0 && spent < cfg.route.above_pick_usd_per_day)
}

/// A stop after a call keeps the options in the run-state file, so every front end shows it as
/// needs-you and can answer it (`prism run --continue --option ...`).
fn hold(
    ws: &Workspace,
    setup: &Setup,
    state: &mut RunState,
    (ri, rungs): (usize, &[Rung]),
    cmd: &str,
    why: String,
    tried: &str,
) -> Outcome {
    let mut rec = recommend(ws, setup, ri, rungs, cmd, "", tried);
    rec.why = why.clone();
    state.needs_you = Some(rec);
    state.save(ws);
    Outcome::NeedsYou { why }
}

/// What the review said: the findings when it signalled `changes_needed` (else `None`, also when
/// the review itself could not run: it only ever adds, it never blocks), and, when changed tests
/// were put to it, its `TESTS:` verdict (`Some(true)` only for an explicit `expected`).
struct Seen {
    size_limit: bool,
    findings: Option<String>,
    tests: Option<bool>,
}

/// The reviewer's `TESTS:` line: `expected` (the changes follow from the request) or
/// `weakened <files>`. Anything else, or no line, is no verdict.
fn parse_tests(text: &str) -> Option<bool> {
    let line = text.lines().rev().find_map(|l| {
        let l: String = l.chars().filter(|c| !matches!(c, '*' | '`')).collect();
        l.trim()
            .strip_prefix("TESTS:")
            .map(|r| r.trim().to_string())
    })?;
    let word = line
        .split_whitespace()
        .next()?
        .trim_end_matches(['.', ',', ';']);
    match word {
        "expected" => Some(true),
        "weakened" => Some(false),
        _ => None,
    }
}

/// The fresh, read-only look at a change whose check passed. Prism reads the signals; the
/// findings are passed on as written. `tests` names the existing tests the run changed, for the
/// reviewer to judge against the request.
#[allow(clippy::too_many_arguments)]
fn review(
    ws: &Workspace,
    setup: &Setup,
    opts: &Opts,
    request: &str,
    tests: &[String],
    steps: &crate::guard::TurnLimits,
    model: &str,
    max_budget_usd: Option<f64>,
    state: &mut RunState,
    log: &mut dyn FnMut(&str),
) -> Seen {
    let none = Seen {
        size_limit: false,
        findings: None,
        tests: None,
    };
    let cfg = &setup.config;
    log(&templates::message(
        Some(ws),
        "run_review",
        &[("model", &setup.model_words(model))],
    ));
    let agent = agents::Agent {
        name: "review".into(),
        description: String::new(),
        model: Some(model.into()),
        tools: Some(["Read", "Grep", "Glob", "Bash"].map(String::from).to_vec()),
        subagent: false,
        backend: None,
        compaction: None,
        allow: Some(Vec::new()),
        max_turns: None,
        prompt: String::new(),
    };
    let spec_file = if opts.tests == Tests::Final {
        crate::build::BUILD_SPEC
    } else {
        ""
    };
    let call = Call {
        prompt: templates::text(
            Some(ws),
            "review",
            &[
                ("request", request),
                ("spec_file", spec_file),
                ("base", &opts.base),
                ("test_files", &tests.join(", ")),
            ],
        ),
        agent: Some(agent),
        model: Some(model.into()),
        effort: Some(cfg.route.effort_small.clone()).filter(|e| !e.is_empty()),
        no_subagents: true,
        max_budget_usd,
        meta: Meta {
            limits: steps.clone(),
            agent: Some("review".into()),
            label: Some(request.chars().take(120).collect()),
            ..Meta::default()
        },
        ..Call::default()
    };
    let Ok(out) = dispatch(ws, setup, call) else {
        return none;
    };
    let cost = out.cost_usd();
    state.spent_usd += cost;
    if crate::autoroute::above_pick(cfg, model) {
        crate::autoroute::spend_above_pick(model, cost);
    }
    state.save(ws);
    if out
        .guard_tripped
        .as_deref()
        .is_some_and(crate::guard::size_limit)
    {
        return Seen {
            size_limit: true,
            ..none
        };
    }
    // Partial text can include a verdict even when the reviewer failed to finish.
    if out.done.as_ref().is_none_or(|d| d.is_error)
        || out.error.is_some()
        || out.unavailable.is_some()
        || out.guard_tripped.is_some()
    {
        return none;
    }
    let tests = (!tests.is_empty())
        .then(|| parse_tests(&out.last_text))
        .flatten();
    let (signal, note) = parse_signal(&out.last_text);
    if signal != Signal::ChangesNeeded || tests == Some(false) {
        return Seen {
            size_limit: false,
            findings: None,
            tests,
        };
    }
    log(&templates::message(
        Some(ws),
        "run_review_found",
        &[("lines", &note)],
    ));
    Seen {
        size_limit: false,
        findings: Some(out.last_text.trim().to_string()),
        tests,
    }
}

/// Whether the review may judge a changed existing test: only an ordinary run with the review on.
/// A build's cards, a blind run and `--unfrozen` keep their rules.
fn review_judges_tests(opts: &Opts, review_on: bool) -> bool {
    review_on && opts.tests == Tests::Off && !opts.unfrozen && !opts.blind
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
    rungs: &[Rung],
    cmd: &str,
    tail: &str,
    tried: &str,
) -> Recommendation {
    let say = |k: &str, v: &[(&str, &str)]| templates::message(Some(ws), k, v);
    let n = rungs.len();
    let size = size_word(ri, n);
    let next = size_word(ri + 1, n);
    // The real models, beside the size words of `[route]`.
    let model_of = |i: usize| {
        rungs
            .get(i)
            .map(|r| setup.model_words(&r.model))
            .unwrap_or_default()
    };
    let (model, next_model) = (model_of(ri), model_of(ri + 1));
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
        title: say(
            &format!("esc_{key}_title"),
            &[("next", next), ("next_model", &next_model)],
        ),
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
        why: say(
            "esc_stopped",
            &[("cmd", cmd), ("size", size), ("model", &model)],
        ),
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

#[cfg(test)]
mod tests {
    #[test]
    fn a_step_up_to_a_model_outside_the_picker_stops_at_the_daily_cap() {
        use super::*;
        let mut cfg = Config::default();
        assert!(
            room_for(&cfg, "sonnet", 99.0),
            "no picker list: every model is in it"
        );
        cfg.route.pick = vec!["haiku".into()];
        cfg.route.above_pick_usd_per_day = 2.0;
        assert!(room_for(&cfg, "haiku", 99.0));
        assert!(room_for(&cfg, "sonnet", 1.99));
        assert!(!room_for(&cfg, "sonnet", 2.0));
        cfg.route.above_pick_usd_per_day = 0.0;
        assert!(!room_for(&cfg, "sonnet", 0.0), "0 = never");
    }

    #[test]
    fn only_an_ordinary_run_lets_the_review_judge_changed_tests() {
        use super::*;
        let run = Opts::default();
        assert!(review_judges_tests(&run, true));
        assert!(!review_judges_tests(&run, false), "no review, no judge");
        for t in [Tests::Setup, Tests::Card, Tests::Final] {
            let build = Opts {
                tests: t,
                ..Opts::default()
            };
            assert!(!review_judges_tests(&build, true), "{t:?} stays frozen");
        }
        let blind = Opts {
            blind: true,
            ..Opts::default()
        };
        assert!(!review_judges_tests(&blind, true));
    }

    #[test]
    fn the_tests_line_is_a_verdict_only_when_explicit() {
        use super::parse_tests;
        assert_eq!(parse_tests("x\nTESTS: expected\nSIGNAL: done"), Some(true));
        assert_eq!(
            parse_tests("**TESTS: weakened a.js**\nSIGNAL: done"),
            Some(false)
        );
        assert_eq!(parse_tests("TESTS: unsure\nSIGNAL: done"), None);
        assert_eq!(parse_tests("SIGNAL: done"), None);
    }
    #[test]
    fn every_card_of_a_build_may_run_the_check_script_and_an_ordinary_run_may_not() {
        for t in [Tests::Setup, Tests::Card, Tests::Final] {
            assert!(check_script_allowed(t), "{t:?}");
        }
        assert!(!check_script_allowed(Tests::Off));
    }

    use super::*;

    fn rep(ran: u64, skipped: u64) -> Option<TestReport> {
        Some(TestReport { ran, skipped })
    }

    #[test]
    fn a_check_that_ran_no_test_does_not_pass_a_build_card() {
        // An ordinary run goes by the exit code alone.
        assert_eq!(judge(Tests::Off, true, None), Judged::Pass);
        assert_eq!(judge(Tests::Off, false, rep(5, 0)), Judged::Failed);
        for need in [Tests::Setup, Tests::Card, Tests::Final] {
            assert_eq!(
                judge(need, true, None),
                Judged::NoTests,
                "{need:?}: nothing reported"
            );
            assert_eq!(
                judge(need, true, rep(0, 0)),
                Judged::NoTests,
                "{need:?}: zero tests"
            );
            assert_eq!(judge(need, true, rep(3, 0)), Judged::Pass, "{need:?}");
            assert_eq!(
                judge(need, false, rep(3, 0)),
                Judged::Failed,
                "{need:?}: tests failed"
            );
        }
        // Skipped acceptance tests are fine on the way, not at the end.
        assert_eq!(judge(Tests::Card, true, rep(3, 2)), Judged::Pass);
        assert_eq!(judge(Tests::Final, true, rep(3, 2)), Judged::Skipped);
    }

    #[test]
    fn a_card_may_change_only_its_own_test_file() {
        assert!(carries_id("tests/test_T01.py", "T01"));
        assert!(carries_id("tests/t01_test.go", "T01"));
        assert!(!carries_id("tests/test_T02.py", "T01"));
        assert!(!carries_id("tests/test_T010.py", "T01"));
        assert!(
            !carries_id("tests/T01/test_other.py", "T01"),
            "the folder does not count"
        );
        assert!(!carries_id("tests/test_T01.py", ""));
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::create_dir_all(r.join("tests/__pycache__")).unwrap();
        std::fs::write(r.join(".gitignore"), "ignored_test.py\n").unwrap();
        std::fs::write(r.join("tests/test_T01.py"), "a").unwrap();
        std::fs::write(r.join("tests/test_T02.py"), "a").unwrap();
        let before = trust::hash_matching(r, "tests/**");
        let none = Default::default();
        assert_eq!(before.len(), 2, "pycache is never a test");
        std::fs::write(r.join("tests/test_T01.py"), "b").unwrap();
        std::fs::write(r.join("tests/test_new.py"), "b").unwrap();
        std::fs::write(r.join("tests/__pycache__/x.pyc"), "b").unwrap();
        let now = trust::hash_matching(r, "tests/**");
        assert!(
            changed(&before, &now, "T01", &none, r).is_empty(),
            "own file and a new file are fine"
        );
        std::fs::write(r.join("tests/test_T02.py"), "b").unwrap();
        let now = trust::hash_matching(r, "tests/**");
        assert_eq!(
            changed(&before, &now, "T01", &none, r),
            ["tests/test_T02.py"]
        );
        assert_eq!(
            changed(&before, &now, "", &none, r),
            ["tests/test_T01.py", "tests/test_T02.py"],
            "no id: all frozen"
        );
    }

    #[test]
    fn a_test_list_file_may_gain_lines_but_nothing_else_under_tests_may_change() {
        assert!(is_list_file("tests/all/mod.rs"));
        assert!(is_list_file("tests/__init__.py"));
        assert!(is_list_file("pkg/__init__.py"));
        assert!(is_list_file("test/index.ts"));
        assert!(!is_list_file("src/mod.rs"));
        assert!(!is_list_file("tests/all/table.rs"));
        assert!(only_added_lines(
            "mod a;\nmod b;\n",
            "mod a;\nmod b;\nmod c;\n"
        ));
        assert!(only_added_lines(
            "mod a;\nmod b;\n",
            "mod z;\nmod a;\nmod b;\n"
        ));
        assert!(!only_added_lines("mod a;\nmod b;\n", "mod a;\n"), "deleted");
        assert!(
            !only_added_lines("mod a;\nmod b;\n", "mod a;\nmod bb;\n"),
            "changed"
        );
        assert!(
            !only_added_lines("mod a;\nmod b;\n", "mod b;\nmod a;\n"),
            "moved"
        );
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::create_dir_all(r.join("tests/all")).unwrap();
        std::fs::write(r.join("tests/all/mod.rs"), "mod a;\n").unwrap();
        std::fs::write(r.join("tests/all/a.rs"), "a").unwrap();
        let before = trust::hash_matching(r, "tests/**");
        let lists = list_texts(r, &before);
        assert_eq!(lists.keys().collect::<Vec<_>>(), ["tests/all/mod.rs"]);
        std::fs::write(r.join("tests/all/mod.rs"), "mod a;\nmod counts;\n").unwrap();
        let now = trust::hash_matching(r, "tests/**");
        assert!(
            changed(&before, &now, "", &lists, r).is_empty(),
            "an added line is fine"
        );
        std::fs::write(r.join("tests/all/mod.rs"), "mod counts;\n").unwrap();
        let now = trust::hash_matching(r, "tests/**");
        assert_eq!(changed(&before, &now, "", &lists, r), ["tests/all/mod.rs"]);
        std::fs::write(r.join("tests/all/mod.rs"), "mod a;\nmod counts;\n").unwrap();
        std::fs::write(r.join("tests/all/a.rs"), "edited").unwrap();
        let now = trust::hash_matching(r, "tests/**");
        assert_eq!(changed(&before, &now, "", &lists, r), ["tests/all/a.rs"]);
    }

    #[test]
    fn an_install_failure_is_an_explicit_signal() {
        let (s, n) = parse_signal("done thinking\nSIGNAL: install_failed numpy");
        assert_eq!((s, n.as_str()), (Signal::InstallFailed, "numpy"));
    }

    #[test]
    fn an_install_failure_cannot_explain_an_unrelated_acceptance_skip() {
        let (signal, _) = parse_signal("SIGNAL: install_failed numpy");
        assert_eq!(signal, Signal::InstallFailed);
        assert_eq!(judge(Tests::Final, true, rep(1, 1)), Judged::Skipped);
        assert_eq!(judge(Tests::Final, true, rep(1, 0)), Judged::Pass);
    }

    #[test]
    fn the_report_is_read_from_the_file_the_check_writes() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::at(d.path());
        assert_eq!(read_report(&ws), None);
        std::fs::write(report_path(&ws), r#"{"ran": 12, "skipped": 1}"#).unwrap();
        assert_eq!(read_report(&ws), rep(12, 1));
        std::fs::write(report_path(&ws), "No tests are set up yet").unwrap();
        assert_eq!(read_report(&ws), None, "prose is never read");
    }

    #[test]
    fn the_script_of_the_first_card_becomes_the_project_check() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::at(d.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        std::fs::write(ws.config_path(), "model = \"auto\"\n").unwrap();
        assert_eq!(use_check_script(&ws), None);
        std::fs::write(d.path().join(CHECK_SCRIPT), "exit 0\n").unwrap();
        assert_eq!(use_check_script(&ws).as_deref(), Some("sh prism-check.sh"));
        let cfg = Config::load(&ws).unwrap();
        assert_eq!(
            gate_command(&ws.root, &cfg).as_deref(),
            Some("sh prism-check.sh")
        );
    }

    /// The check as a project would write it, run the way a build runs it: a script that finds no
    /// tests exits 0 and says so in words, which counts for nothing; one that reports its counts
    /// is believed.
    #[cfg(unix)]
    #[test]
    fn only_a_reported_count_makes_a_check_green() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::at(d.path());
        std::fs::create_dir_all(ws.dir()).unwrap();
        // Run the reporting script even where a gate sandbox cannot start.
        let cfg = crate::config::SandboxConfig {
            fail_if_unavailable: false,
            ..Default::default()
        };
        let run = |cmd: &str, need: Tests| {
            let _ = std::fs::remove_file(report_path(&ws));
            let env = [("PRISM_TESTS", report_path(&ws).display().to_string())];
            let log = d.path().join("g.log");
            let r =
                flow::run_check_env(&ws, &cfg, cmd, &log, Duration::from_secs(20), &env).unwrap();
            judge(need, matches!(r, CheckResult::Exit(0)), read_report(&ws))
        };
        assert_eq!(
            run("echo No tests are set up yet", Tests::Card),
            Judged::NoTests
        );
        assert_eq!(
            run("echo '{\"ran\": 0}' > \"$PRISM_TESTS\"", Tests::Card),
            Judged::NoTests
        );
        assert_eq!(
            run(
                "echo '{\"ran\": 4, \"skipped\": 0}' > \"$PRISM_TESTS\"",
                Tests::Card
            ),
            Judged::Pass
        );
        assert_eq!(
            run(
                "echo '{\"ran\": 4}' > \"$PRISM_TESTS\"; exit 1",
                Tests::Card
            ),
            Judged::Failed
        );
    }
}
