//! The run engine: a small, explicit state machine for a run-scope flow, behind `[flow] engine =
//! "run"` (the default path stays `flow.rs`). One session builds the whole brief; the harness
//! judges it with its own gates and resumes the same session with what failed.
//!
//! ```text
//! idle -> working -> checking -> done
//!                       | fail
//!                       v
//!                     fixing -> checking          (round cap or the same failure twice: needs_you)
//! working/fixing --SIGNAL blocked--> needs_you --rerun--> fixing
//! session failed, guard or budget --> failed --rerun--> fixing
//! ```
//!
//! Transitions come only from facts: the session's exit, the gates' exit codes (and a hash of
//! their output, compared for equality only), the guard or budget, a stop signal, and the
//! optional `SIGNAL:` line. Prose is never read. The machine ([`Machine`]) is pure; [`drive`]
//! is the thin I/O around it and headless: no views, only log lines and the saved run state.

use crate::agents::Agent;
use crate::dispatch::{dispatch, Call};
use crate::engine::Meta;
use crate::flow::{check_ok, parse_signal, run_check, CheckResult, Outcome, Signal};
use crate::runstate::RunState;
use crate::setup::Setup;
use crate::tasks::{self, Task, BLOCKED, DONE};
use crate::thread::{self, Kind as Tk};
use crate::trust;
use crate::workflow::{Expect, State};
use crate::workspace::Workspace;
use anyhow::{Context, Result};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Working,
    Checking,
    Fixing,
    Done,
    NeedsYou,
    Failed,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Working => "working",
            Phase::Checking => "checking",
            Phase::Fixing => "fixing",
            Phase::Done => "done",
            Phase::NeedsYou => "needs_you",
            Phase::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [
            Phase::Idle,
            Phase::Working,
            Phase::Checking,
            Phase::Fixing,
            Phase::Done,
            Phase::NeedsYou,
            Phase::Failed,
        ]
        .into_iter()
        .find(|p| p.as_str() == s)
    }

    fn session(self) -> bool {
        matches!(self, Phase::Working | Phase::Fixing)
    }

    fn live(self) -> bool {
        matches!(self, Phase::Working | Phase::Fixing | Phase::Checking)
    }
}

/// How a round's gates failed: their exit codes (-1 for a timeout) and a hash of their output.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FailSig {
    pub codes: Vec<i32>,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A fresh run starts.
    Start,
    /// A rerun after `needs_you` or `failed`: the owner has acted.
    Resume,
    /// The session ended; `ok` is false for a failed call.
    SessionEnded { ok: bool },
    /// The session's optional `SIGNAL: blocked <note>` line.
    Blocked(String),
    /// The gates ran: `None` when every one passed.
    Gates(Option<FailSig>),
    /// A `[guard]` rule stopped the call.
    Guard(String),
    /// The run budget is gone.
    Budget,
    /// A stop signal: the process is being ended, the state on disk carries on later.
    Stopped,
}

/// Why the run ended other than `done`; the words are in `prompts/messages.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    Stuck,
    RoundCap,
    Budget,
    Guard(String),
    SessionFailed,
    Blocked(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub phase: Phase,
    /// The session round in progress (or the last one used).
    pub rounds: u32,
    pub cap: u32,
    pub last_fail: Option<FailSig>,
    pub why: Option<Why>,
}

impl Machine {
    pub fn new(cap: u32) -> Self {
        Self {
            phase: Phase::Idle,
            rounds: 0,
            cap,
            last_fail: None,
            why: None,
        }
    }

    /// Take one event; an event that does not fit the phase changes nothing.
    pub fn apply(&mut self, ev: Event) -> Phase {
        use Phase::*;
        let p = self.phase;
        match (p, ev) {
            (Idle, Event::Start) => {
                self.phase = Working;
                self.rounds = 1;
            }
            (NeedsYou | Failed, Event::Resume) => {
                self.phase = Fixing;
                self.rounds = 1;
                self.last_fail = None;
                self.why = None;
            }
            (Working | Fixing, Event::SessionEnded { ok: true }) => self.phase = Checking,
            (Working | Fixing, Event::SessionEnded { ok: false }) => {
                self.end(Failed, Why::SessionFailed)
            }
            (Working | Fixing, Event::Blocked(note)) => self.end(NeedsYou, Why::Blocked(note)),
            (Checking, Event::Gates(None)) => self.phase = Done,
            (Checking, Event::Gates(Some(sig))) => {
                if self.last_fail.as_ref() == Some(&sig) {
                    self.end(NeedsYou, Why::Stuck);
                } else if self.rounds >= self.cap {
                    self.last_fail = Some(sig);
                    self.end(NeedsYou, Why::RoundCap);
                } else {
                    self.last_fail = Some(sig);
                    self.phase = Fixing;
                    self.rounds += 1;
                }
            }
            (p, Event::Guard(rule)) if p.live() => self.end(Failed, Why::Guard(rule)),
            (p, Event::Budget) if p.live() => self.end(Failed, Why::Budget),
            _ => {}
        }
        self.phase
    }

    fn end(&mut self, to: Phase, why: Why) {
        self.phase = to;
        self.why = Some(why);
    }
}

/// What the driver runs: the workflow's state, its role, and the tasks one session works through.
pub struct Job<'a> {
    pub ws: &'a Workspace,
    pub setup: &'a Setup,
    pub st: &'a State,
    pub agent: &'a Agent,
    pub agents: &'a [Agent],
    pub tasks: &'a [Task],
    pub carrier: &'a Task,
}

struct GateReport {
    fail: Option<FailSig>,
    feedback: String,
}

fn say(ws: &Workspace, key: &str, vars: &[(&str, &str)]) -> String {
    crate::templates::message(Some(ws), key, vars)
}

fn reason(job: &Job, why: &Why, spent: f64) -> String {
    let ws = job.ws;
    match why {
        Why::Stuck => say(ws, "run_stuck", &[]),
        Why::RoundCap => say(
            ws,
            "run_round_cap",
            &[("rounds", &job.st.max_attempts.to_string())],
        ),
        Why::Budget => say(
            ws,
            "budget_spent",
            &[
                ("spent", &format!("{spent:.2}")),
                ("limit", &format!("{:.2}", job.setup.config.budget.run_usd)),
            ],
        ),
        Why::Guard(rule) => say(ws, "run_guard", &[("rule", rule)]),
        Why::SessionFailed => say(ws, "run_session_failed", &[]),
        Why::Blocked(note) => say(ws, "run_blocked", &[("note", note)]),
    }
}

/// The frozen files that changed, else the gates in order (precheck, check, ui check); a failed
/// precheck skips the rest. A run's two gates both run every round, so one round's feedback
/// has every failure.
fn run_gates(
    job: &Job,
    round: u32,
    frozen: &std::collections::BTreeMap<String, String>,
) -> Result<GateReport> {
    let (ws, st) = (job.ws, job.st);
    let changed: Vec<String> = frozen
        .iter()
        .filter(|(k, v)| {
            std::fs::read(ws.root.join(k))
                .ok()
                .map(|b| trust::sha256(&b))
                != Some((*v).clone())
        })
        .map(|(k, _)| k.clone())
        .collect();
    if !changed.is_empty() {
        let list = changed.join(", ");
        return Ok(GateReport {
            fail: Some(FailSig {
                codes: vec![-2],
                hash: trust::sha256(list.as_bytes()),
            }),
            feedback: crate::templates::text(
                Some(ws),
                "frozen-tests",
                &[("files", &list), ("run", "yes")],
            ),
        });
    }
    let timeout = Duration::from_secs(st.timeout);
    let id = job.carrier.id;
    let tail = job.setup.config.flow.tail_lines;
    let mut gates: Vec<(&str, &str, Expect, &str)> = Vec::new();
    if let Some(c) = &st.precheck {
        gates.push(("precheck", c, Expect::Pass, "precheck"));
    }
    if let Some(c) = &st.check {
        gates.push(("check", c, st.expect, "check"));
    }
    if let (true, Some(c)) = (job.carrier.ui, &st.ui_check) {
        gates.push(("ui check", c, Expect::Pass, "ui"));
    }
    let (mut codes, mut hashed, mut feedback) = (Vec::new(), Vec::new(), Vec::new());
    for (what, cmd, expect, tag) in gates {
        let log = ws
            .checks_dir()
            .join(format!("{id:04}-{}-{round}-{tag}.log", st.id));
        let result = run_check(ws, cmd, &log, timeout)?;
        let code = match result {
            CheckResult::Exit(c) => Some(c),
            CheckResult::TimedOut => None,
        };
        let shown = log.strip_prefix(&ws.root).unwrap_or(&log).display();
        thread::record(
            ws,
            id,
            Tk::Check,
            "run",
            what,
            serde_json::json!({
                "state": st.id, "attempt": round, "check": what, "cmd": cmd,
                "exit_code": code, "timed_out": code.is_none(), "log": shown.to_string(),
            }),
        );
        if check_ok(expect, result) {
            continue;
        }
        codes.push(code.unwrap_or(-1));
        hashed.extend(std::fs::read(&log).unwrap_or_default());
        feedback.push(crate::flow::check_feedback(
            ws, tail, what, cmd, expect, result, &log, "",
        ));
        if what == "precheck" {
            break;
        }
    }
    Ok(GateReport {
        fail: (!codes.is_empty()).then(|| FailSig {
            codes,
            hash: trust::sha256(&hashed),
        }),
        feedback: feedback.join("\n\n"),
    })
}

fn save(job: &Job, m: &Machine, session: &str, model: &Option<String>, spent: f64, fb: &str) {
    let sig = m.last_fail.clone().unwrap_or_default();
    RunState {
        task: job.carrier.id,
        state: job.st.id.clone(),
        attempts: m.rounds,
        session_id: session.into(),
        session_model: model.clone(),
        spent_usd: spent,
        phase: m.phase.as_str().into(),
        fail_codes: sig.codes,
        fail_hash: sig.hash,
        feedback: fb.into(),
    }
    .save(job.ws);
}

/// What the session of one round is asked and how it ends.
struct Session {
    ended: Event,
    id: String,
    cost: f64,
    rate_limit: Option<Option<u64>>,
    note: String,
}

fn run_session(
    job: &Job,
    m: &Machine,
    resume: Option<String>,
    feedback: &str,
    left: Option<f64>,
    model: Option<String>,
) -> Result<Session> {
    let (ws, st, setup) = (job.ws, job.st, job.setup);
    let per_call = setup.config.guard.max_budget_usd_per_call;
    let max_budget_usd = left
        .map(|l| (l * 1e6).round() / 1e6)
        .filter(|l| per_call <= 0.0 || *l < per_call);
    let ui_cmd = st.ui_check.as_ref().filter(|_| job.carrier.ui);
    let mut extra_allow: Vec<String> = [&st.check, &st.precheck, &ui_cmd.cloned()]
        .into_iter()
        .flatten()
        .map(|c| format!("Bash({c}:*)"))
        .collect();
    let team = crate::orchestrate::team(job.agents, job.agent);
    extra_allow.extend(crate::orchestrate::team_allow(ws, &setup.config, &team));
    let first = resume.is_none();
    let carrier = job.carrier;
    let call = Call {
        prompt: crate::orchestrate::prompt(
            ws,
            job.tasks,
            st,
            feedback,
            if first { 1 } else { m.rounds },
        ),
        extra_allow,
        subagents: Some(team.clone()),
        run_tasks: job.tasks.iter().map(|t| t.id).collect(),
        agent: Some(job.agent.clone()),
        model,
        resume,
        meta: Meta {
            task: Some(format!("{:04}", carrier.id)),
            state: Some(st.id.clone()),
            agent: Some(job.agent.name.clone()),
            main_bash: crate::orchestrate::main_bash(job.agent),
            blind_roles: team
                .iter()
                .filter(|a| a.blind)
                .map(|a| a.name.clone())
                .collect(),
            blind_read: if team.iter().any(|a| a.blind) {
                crate::orchestrate::blind_globs(&setup.config)
            } else {
                Vec::new()
            },
            ..Meta::default()
        },
        task_tools: carrier.tools.clone(),
        task_skills: carrier.skills.clone(),
        task_mcp: carrier.mcp.clone(),
        max_budget_usd,
        compaction: carrier
            .compaction
            .as_deref()
            .map(|c| {
                crate::compaction::Override::parse(c, format!("task {:04} frontmatter", carrier.id))
            })
            .transpose()?,
        ..Call::default()
    };
    let out = dispatch(ws, setup, call)?;
    // A stop signal ends the process while the call returns: wait for it, record nothing.
    crate::stop::checkpoint();
    let mut s = Session {
        ended: Event::SessionEnded { ok: true },
        id: out.session_id.clone(),
        cost: out.done.as_ref().map_or(0.0, |d| d.cost_usd),
        rate_limit: None,
        note: String::new(),
    };
    if let Some(rule) = out.guard_tripped.clone() {
        s.ended = if rule == crate::guard::MAX_BUDGET && max_budget_usd.is_some() {
            Event::Budget
        } else {
            Event::Guard(rule)
        };
        return Ok(s);
    }
    if out.error.is_some() {
        s.ended = Event::SessionEnded { ok: false };
        return Ok(s);
    }
    if out.done.as_ref().is_some_and(|d| d.is_error) {
        match out.rate_limit {
            Some((_, resets_at)) => s.rate_limit = Some(resets_at),
            None => s.ended = Event::SessionEnded { ok: false },
        }
        return Ok(s);
    }
    let text = if out.last_text.is_empty() {
        out.done.as_ref().map_or("", |d| d.result.as_str())
    } else {
        &out.last_text
    };
    // The SIGNAL line is optional: only an explicit `blocked` moves the run.
    let (signal, note) = parse_signal(text);
    if signal == Signal::Blocked {
        s.ended = Event::Blocked(note.clone());
    }
    s.note = note;
    Ok(s)
}

/// Run the run-scope flow of `job` to its end (done, needs you, failed) or until a stop or a
/// usage limit; the saved run state lets a rerun carry on.
pub fn drive(job: &Job, log: &mut dyn FnMut(&str)) -> Result<Outcome> {
    let (ws, st) = (job.ws, job.st);
    let id = job.carrier.id;
    let mut m = Machine::new(st.max_attempts);
    let (mut session, mut model, mut spent, mut feedback) =
        (String::new(), None::<String>, 0.0, String::new());
    let frozen = match (&st.freeze, st.frozen) {
        (Some(p), true) => trust::hash_matching(&ws.root, p),
        _ => Default::default(),
    };
    if let Some(saved) = RunState::load(ws, id, &st.id).filter(|s| !s.phase.is_empty()) {
        m.phase = Phase::parse(&saved.phase).unwrap_or(Phase::Idle);
        m.rounds = saved.attempts.max(1);
        m.last_fail = (!saved.fail_hash.is_empty()).then_some(FailSig {
            codes: saved.fail_codes,
            hash: saved.fail_hash,
        });
        (session, model, spent, feedback) = (
            saved.session_id,
            saved.session_model,
            saved.spent_usd,
            saved.feedback,
        );
    }
    match m.phase {
        Phase::Idle => {
            m.apply(Event::Start);
        }
        Phase::NeedsYou | Phase::Failed => {
            m.apply(Event::Resume);
        }
        _ => {}
    }
    let agent_model = job
        .agent
        .model
        .as_deref()
        .unwrap_or(&job.setup.config.model);
    let model_call =
        crate::auto::is_auto(agent_model).then(|| job.setup.config.auto.ceiling.clone());
    while !matches!(m.phase, Phase::Done | Phase::NeedsYou | Phase::Failed) {
        save(job, &m, &session, &model, spent, &feedback);
        let limit = job.setup.config.budget.run_usd;
        let left = (limit > 0.0).then_some(limit - spent);
        if m.phase.session() && left.is_some_and(|l| l <= 0.0) {
            m.apply(Event::Budget);
            continue;
        }
        if m.phase.session() {
            log(&format!("task {id}: {} round {}", st.id, m.rounds));
            thread::record(
                ws,
                id,
                Tk::AttemptStarted,
                "run",
                &say(
                    ws,
                    "attempt_started",
                    &[("state", &st.id), ("attempt", &m.rounds.to_string())],
                ),
                serde_json::json!({ "state": st.id, "attempt": m.rounds, "phase": m.phase.as_str() }),
            );
            // A session resumes only on the model it ran on.
            let resume = Some(session.clone()).filter(|s| !s.is_empty() && model == model_call);
            let s = run_session(job, &m, resume, &feedback, left, model_call.clone())?;
            spent += s.cost;
            if let Some(resets_at) = s.rate_limit {
                // Not a round used; the run waits for the limit to reset.
                m.rounds = m.rounds.saturating_sub(1).max(1);
                save(job, &m, &session, &model, spent, &feedback);
                return Ok(Outcome::RateLimited {
                    state: st.id.clone(),
                    resets_at,
                });
            }
            if !s.id.is_empty() {
                session = s.id;
                model = model_call.clone();
            }
            if !s.note.is_empty() {
                thread::record(
                    ws,
                    id,
                    Tk::Signal,
                    &job.agent.name,
                    &s.note,
                    serde_json::json!({ "state": st.id, "attempt": m.rounds }),
                );
            }
            m.apply(s.ended);
        } else {
            // Checking: the gates' exit codes decide.
            let report = run_gates(job, m.rounds, &frozen)?;
            feedback = report.feedback;
            if report.fail.is_none() {
                feedback.clear();
            }
            log(&format!(
                "task {id}: {} {}",
                st.id,
                if report.fail.is_none() {
                    "passed"
                } else {
                    "failed"
                }
            ));
            m.apply(Event::Gates(report.fail));
        }
    }
    save(job, &m, &session, &model, spent, &feedback);
    if m.phase == Phase::Done {
        RunState::clear(ws);
        for t in job.tasks {
            if tasks::get(ws, t.id).is_ok_and(|t| t.state != DONE) {
                crate::flow::move_task(ws, &job.setup.ext, t.id, DONE, "")?;
            }
        }
        return Ok(Outcome::Done);
    }
    let why = m.why.clone().context("run ended without a reason")?;
    let note = reason(job, &why, spent);
    for t in job.tasks {
        if tasks::get(ws, t.id).is_ok_and(|t| t.state != BLOCKED) {
            crate::flow::move_task(ws, &job.setup.ext, t.id, BLOCKED, &note)?;
        }
    }
    log(&format!(
        "task {id}: blocked in {} ({}): {note}",
        st.id,
        m.phase.as_str()
    ));
    Ok(Outcome::Blocked {
        state: st.id.clone(),
        note,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sig(code: i32, hash: &str) -> FailSig {
        FailSig {
            codes: vec![code],
            hash: hash.into(),
        }
    }

    fn at(phase: Phase, rounds: u32, cap: u32) -> Machine {
        Machine {
            phase,
            rounds,
            ..Machine::new(cap)
        }
    }

    #[test]
    fn idle_starts_working_in_round_one() {
        let mut m = Machine::new(3);
        assert_eq!(m.apply(Event::Start), Phase::Working);
        assert_eq!(m.rounds, 1);
    }

    #[test]
    fn a_finished_session_goes_to_checking_from_working_and_from_fixing() {
        for p in [Phase::Working, Phase::Fixing] {
            let mut m = at(p, 1, 3);
            assert_eq!(m.apply(Event::SessionEnded { ok: true }), Phase::Checking);
        }
    }

    #[test]
    fn a_failed_session_fails_the_run() {
        for p in [Phase::Working, Phase::Fixing] {
            let mut m = at(p, 1, 3);
            assert_eq!(m.apply(Event::SessionEnded { ok: false }), Phase::Failed);
            assert_eq!(m.why, Some(Why::SessionFailed));
        }
    }

    #[test]
    fn a_blocked_signal_needs_you() {
        for p in [Phase::Working, Phase::Fixing] {
            let mut m = at(p, 1, 3);
            assert_eq!(m.apply(Event::Blocked("x".into())), Phase::NeedsYou);
            assert_eq!(m.why, Some(Why::Blocked("x".into())));
        }
    }

    #[test]
    fn passing_gates_finish_the_run() {
        let mut m = at(Phase::Checking, 1, 3);
        assert_eq!(m.apply(Event::Gates(None)), Phase::Done);
    }

    #[test]
    fn failing_gates_go_to_fixing_in_the_next_round() {
        let mut m = at(Phase::Checking, 1, 3);
        assert_eq!(m.apply(Event::Gates(Some(sig(3, "a")))), Phase::Fixing);
        assert_eq!(m.rounds, 2);
        assert_eq!(m.last_fail, Some(sig(3, "a")));
        m.apply(Event::SessionEnded { ok: true });
        assert_eq!(m.apply(Event::Gates(Some(sig(3, "b")))), Phase::Fixing);
        assert_eq!(m.rounds, 3);
    }

    #[test]
    fn the_round_cap_needs_you() {
        let mut m = at(Phase::Checking, 3, 3);
        assert_eq!(m.apply(Event::Gates(Some(sig(3, "a")))), Phase::NeedsYou);
        assert_eq!(m.why, Some(Why::RoundCap));
    }

    #[test]
    fn the_same_failure_twice_needs_you_but_a_different_one_does_not() {
        let mut m = at(Phase::Checking, 1, 5);
        m.apply(Event::Gates(Some(sig(3, "a"))));
        m.apply(Event::SessionEnded { ok: true });
        assert_eq!(
            m.clone().apply(Event::Gates(Some(sig(4, "a")))),
            Phase::Fixing
        );
        assert_eq!(
            m.clone().apply(Event::Gates(Some(sig(3, "b")))),
            Phase::Fixing
        );
        assert_eq!(m.apply(Event::Gates(Some(sig(3, "a")))), Phase::NeedsYou);
        assert_eq!(m.why, Some(Why::Stuck));
    }

    #[test]
    fn the_guard_and_the_budget_fail_a_live_run() {
        for p in [Phase::Working, Phase::Checking, Phase::Fixing] {
            let mut m = at(p, 1, 3);
            assert_eq!(m.apply(Event::Guard("max_turns".into())), Phase::Failed);
            assert_eq!(m.why, Some(Why::Guard("max_turns".into())));
            let mut m = at(p, 1, 3);
            assert_eq!(m.apply(Event::Budget), Phase::Failed);
            assert_eq!(m.why, Some(Why::Budget));
        }
    }

    #[test]
    fn a_rerun_after_needs_you_or_failed_fixes_in_fresh_rounds() {
        for p in [Phase::NeedsYou, Phase::Failed] {
            let mut m = at(p, 3, 3);
            m.last_fail = Some(sig(3, "a"));
            m.why = Some(Why::Stuck);
            assert_eq!(m.apply(Event::Resume), Phase::Fixing);
            assert_eq!(
                (m.rounds, m.last_fail.clone(), m.why.clone()),
                (1, None, None)
            );
        }
    }

    #[test]
    fn a_stop_changes_nothing() {
        for p in [Phase::Working, Phase::Checking, Phase::Fixing] {
            let mut m = at(p, 2, 3);
            let before = m.clone();
            assert_eq!(m.apply(Event::Stopped), p);
            assert_eq!(m, before);
        }
    }

    #[test]
    fn events_that_do_not_fit_the_phase_change_nothing() {
        let cases = [
            (Phase::Idle, Event::SessionEnded { ok: true }),
            (Phase::Idle, Event::Gates(None)),
            (Phase::Working, Event::Gates(None)),
            (Phase::Checking, Event::SessionEnded { ok: true }),
            (Phase::Checking, Event::Blocked("x".into())),
            (Phase::Working, Event::Start),
            (Phase::Done, Event::Budget),
            (Phase::Done, Event::Resume),
            (Phase::NeedsYou, Event::Gates(None)),
            (Phase::Failed, Event::Guard("g".into())),
        ];
        for (p, ev) in cases {
            let mut m = at(p, 1, 3);
            let before = m.clone();
            assert_eq!(m.apply(ev.clone()), p, "{p:?} {ev:?}");
            assert_eq!(m, before);
        }
    }

    #[test]
    fn phases_round_trip_through_their_names() {
        for p in [
            Phase::Idle,
            Phase::Working,
            Phase::Checking,
            Phase::Fixing,
            Phase::Done,
            Phase::NeedsYou,
            Phase::Failed,
        ] {
            assert_eq!(Phase::parse(p.as_str()), Some(p));
        }
        assert_eq!(Phase::parse("nope"), None);
    }
}
