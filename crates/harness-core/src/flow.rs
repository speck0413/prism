//! The flow runner: walks a task through its workflow, one dispatch or check at a time.

use crate::agents::{self, Agent};
use crate::auto::{self, Ladder};
use crate::dispatch::{dispatch, Call};
use crate::engine::Meta;
use crate::ext::{Extensions, StepResult};
use crate::milestone::{self, Group, Review};
use crate::runstate::RunState;
use crate::setup::Setup;
use crate::tasks::{self, Task, BLOCKED, DONE, TODO};
use crate::thread::{self, Kind as Tk};
use crate::trust;
use crate::workflow::{self, Expect, Kind, Scope, Session, State, Workflow};
use crate::workspace::Workspace;
use anyhow::{bail, Context, Result};
use std::collections::HashMap;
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
    /// The final message had no usable signal; the task blocks, with the reason as its note.
    Malformed,
}

/// The signal of an agent's final message: its last `SIGNAL: done|changes_needed|blocked <note>`
/// line. Markdown marks (`**`, backticks) and punctuation after the word are tolerated; the old
/// words stay accepted (`pass` is done, `fail` is changes_needed). A final message with no
/// signal, or a garbled one, is [`Signal::Malformed`] with the reason as its note; only an
/// explicit `blocked` is a block.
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
        let signal = match word {
            "done" | "pass" => Signal::Done,
            "changes_needed" | "fail" => Signal::ChangesNeeded,
            "blocked" => Signal::Blocked,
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

/// A check passes when its exit code matches `expect`; a timeout never passes.
pub fn check_ok(expect: Expect, result: CheckResult) -> bool {
    match result {
        CheckResult::Exit(code) => (code == 0) == (expect == Expect::Pass),
        CheckResult::TimedOut => false,
    }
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
    std::fs::create_dir_all(log.parent().context("log path")?)?;
    run_check_in(ws, cfg, &crate::sandbox::gate_mode(cfg), cmd, log, timeout)
}

/// [`run_check`] with the gate sandbox mode given (tests simulate a machine without one).
fn run_check_in(
    ws: &Workspace,
    cfg: &crate::config::SandboxConfig,
    mode: &crate::sandbox::GateMode,
    cmd: &str,
    log: &Path,
    timeout: Duration,
) -> Result<CheckResult> {
    let out = File::create(log).with_context(|| format!("creating {}", log.display()))?;
    if let Some(w) = mode.warning() {
        if cfg.fail_if_unavailable {
            anyhow::bail!("{w} fail_if_unavailable is set, so the check was not run.");
        }
    }
    let mut command = crate::sandbox::gate_command(cfg, ws, mode, cmd);
    // Its own process group, so whatever the check started can be stopped with it.
    crate::engine::own_group(&mut command);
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

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Done,
    /// The backend's usage limit was hit; the task stays in `state` and can run again after
    /// `resets_at` (unix seconds, when the backend said).
    RateLimited {
        state: String,
        resets_at: Option<u64>,
    },
    Blocked {
        state: String,
        note: String,
    },
    Waiting {
        state: String,
    },
}

enum Step {
    RateLimited(Option<u64>),
    Pass(String),
    /// The feedback for the next attempt, a short reason for the thread, and what kind of
    /// failure it was.
    Fail(String, String, Cause),
    Blocked(String),
}

/// Why an attempt failed, for the escalation policy. A capability failure means the model could
/// not do the work; a mechanical one is a lint finding, a frozen-test edit, a permission denial,
/// or a timeout, which the same model fixes when it is told the exact error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    Capability,
    /// The floor model could not carry the task (it ran out of turns, gave up, or edited
    /// nothing): the task goes up a rung at once, without a same-model retry.
    Stalled,
    /// The word names the kind (`ui check`, `frozen tests`, `permission denial`, `timeout`).
    Mechanical(&'static str),
}

/// The cause of a failed check, from facts only: a timeout, a permission denial during the
/// attempt, or else the model's own work. The check's output is never read.
fn cause_of_check(result: CheckResult, denied: bool) -> Cause {
    if result == CheckResult::TimedOut {
        return Cause::Mechanical("timeout");
    }
    if denied {
        return Cause::Mechanical("permission denial");
    }
    Cause::Capability
}

struct Run<'a> {
    ws: &'a Workspace,
    setup: &'a Setup,
    wf: Workflow,
    agents: Vec<Agent>,
    task: Task,
    /// Hashes of the files a `freeze` state recorded (the tests red wrote).
    frozen: std::cell::RefCell<std::collections::BTreeMap<String, String>>,
    /// The glob the freeze used, so a review's added tests can be frozen too.
    freeze_glob: std::cell::RefCell<String>,
    /// The files red wrote: a reviewer that finds nothing wrong may not touch these.
    red_files: std::cell::RefCell<std::collections::BTreeSet<String>>,
    /// Set when the run is a group review rather than one task's walk.
    group: Option<GroupCtx>,
    /// Auto mode's model for the task, once a role needed it.
    auto: std::cell::RefCell<Option<AutoRun>>,
    /// The model each state's session ran on: a session resumes only on the same model.
    session_models: std::cell::RefCell<HashMap<String, Option<String>>>,
    /// The open tasks of a run-scope workflow, which one session works through together.
    run_tasks: Vec<Task>,
    /// What the run's calls have cost so far, across rounds (and, for a run-scope flow, across
    /// a stop and a rerun).
    spent: std::cell::Cell<f64>,
}

/// The auto-mode model of a task and what escalation did to it.
struct AutoRun {
    ladder: Ladder,
    /// The task's current family; escalation moves it up.
    cur: String,
    /// The family it was escalated from, once it was.
    from: Option<String>,
}

/// What a group review's prompt is built from.
struct GroupCtx {
    group: Group,
    base: Option<String>,
}

/// Run one task from its current state until it is done, blocked or waiting for a human.
pub fn run_task(
    ws: &Workspace,
    setup: &Setup,
    id: u32,
    log: &mut dyn FnMut(&str),
) -> Result<Outcome> {
    let _lock = crate::runstate::RunLock::take(ws)?;
    run_task_locked(ws, setup, id, log)
}

/// [`run_task`] for a caller that already holds the workspace's run lock.
fn run_task_locked(
    ws: &Workspace,
    setup: &Setup,
    id: u32,
    log: &mut dyn FnMut(&str),
) -> Result<Outcome> {
    let task = tasks::get(ws, id)?;
    if task.state == DONE {
        return Ok(Outcome::Done);
    }
    if task.state == BLOCKED {
        bail!("task {id} is blocked; fix the cause, then `harness task move {id} <state>`")
    }
    // Workflows and `[checks]` are read only while they still match the start of the run.
    if let Err(note) = setup.gates.verify(ws) {
        move_task(ws, &setup.ext, id, BLOCKED, &note)?;
        log(&format!("task {id}: blocked: {note}"));
        return Ok(Outcome::Blocked {
            state: task.state,
            note,
        });
    }
    let mut wf = workflow::load(ws, &task.workflow, &setup.ext.step_kinds())?;
    // `[gates] enabled = false`: the run's session runs once, with no check to judge it.
    if !setup.config.gates.enabled && wf.states.first().is_some_and(|s| s.scope == Scope::Run) {
        let s = &mut wf.states[0];
        (s.check, s.precheck, s.ui_check, s.frozen) = (None, None, None, false);
        s.max_attempts = 1;
    }
    // A run-scope workflow works through every open task of the workflow at once.
    let mut task = task;
    let mut run_tasks = Vec::new();
    if wf.states.first().is_some_and(|s| s.scope == Scope::Run) {
        run_tasks = crate::orchestrate::open_tasks(ws, &wf.name)?;
        if run_tasks.is_empty() {
            return Ok(Outcome::Done);
        }
        let state = wf.states[0].id.clone();
        for t in &mut run_tasks {
            if t.state != state {
                *t = move_task(ws, &setup.ext, t.id, &state, "")?;
            }
        }
        task = crate::orchestrate::carrier(&run_tasks).clone();
    }
    let start = match task.state.as_str() {
        TODO => 0,
        s => wf.index(s).with_context(|| {
            format!(
                "task {id} is in state {s}, not a state of workflow {}",
                wf.name
            )
        })?,
    };
    let mut run = Run {
        ws,
        setup,
        wf,
        agents: agents::list(ws)?,
        task,
        frozen: Default::default(),
        freeze_glob: Default::default(),
        red_files: Default::default(),
        group: None,
        auto: Default::default(),
        session_models: Default::default(),
        run_tasks,
        spent: Default::default(),
    };
    milestone::start(ws, &run.task)?;
    run.walk(start, log)
}

impl Run<'_> {
    /// Walk the task; a run-scope flow that ended (done or blocked) leaves no run state behind.
    fn walk(&mut self, idx: usize, log: &mut dyn FnMut(&str)) -> Result<Outcome> {
        let outcome = self.walk_states(idx, log)?;
        if matches!(outcome, Outcome::Done | Outcome::Blocked { .. }) {
            RunState::clear(self.ws);
        }
        Ok(outcome)
    }

    /// The run state to save: the round, the state's session and the spend so far.
    fn save_run_state(&self, st: &State, attempts: u32, sessions: &HashMap<String, String>) {
        if st.scope != Scope::Run {
            return;
        }
        RunState {
            task: self.task.id,
            state: st.id.clone(),
            attempts,
            session_id: sessions.get(&st.id).cloned().unwrap_or_default(),
            session_model: self.session_models.borrow().get(&st.id).cloned().flatten(),
            spent_usd: self.spent.get(),
        }
        .save(self.ws);
    }

    fn walk_states(&mut self, mut idx: usize, log: &mut dyn FnMut(&str)) -> Result<Outcome> {
        let mut attempts: HashMap<String, u32> = HashMap::new();
        let mut sessions: HashMap<String, String> = HashMap::new();
        // A run-scope flow that was stopped goes on with its rounds, session and spend.
        let first = self.wf.states[idx].clone();
        if first.scope == Scope::Run {
            // The tests that exist before the session starts stay as they are; the ones it
            // writes itself stay editable by it.
            if let Some(patterns) = &first.freeze {
                *self.frozen.borrow_mut() = trust::hash_matching(&self.ws.root, patterns);
                *self.freeze_glob.borrow_mut() = patterns.clone();
            }
            if let Some(saved) = RunState::load(self.ws, self.task.id, &first.id) {
                attempts.insert(first.id.clone(), saved.attempts);
                if !saved.session_id.is_empty() {
                    sessions.insert(first.id.clone(), saved.session_id);
                    self.session_models
                        .borrow_mut()
                        .insert(first.id.clone(), saved.session_model);
                }
                self.spent.set(saved.spent_usd);
            }
        }
        let mut feedback = String::new();
        let mut note = String::new();
        // Capability failures on the task's current model since it was last escalated.
        let mut strikes = 0u32;
        loop {
            let st = self.wf.states[idx].clone();
            self.enter(&st.id, &note)?;
            if st.kind == Kind::Human && self.setup.config.flow.auto_approve {
                thread::record(
                    self.ws,
                    self.task.id,
                    Tk::Handoff,
                    "flow",
                    &self.say("auto_approved", &[]),
                    serde_json::json!({ "from": st.id, "to": st.id, "auto_approve": true }),
                );
                log(&format!("task {}: {} auto-approved", self.task.id, st.id));
                note = self.say("auto_approved", &[]);
                if idx + 1 == self.wf.task_len() {
                    move_task(self.ws, &self.setup.ext, self.task.id, DONE, &note)?;
                    return Ok(Outcome::Done);
                }
                idx += 1;
                continue;
            }
            if st.kind == Kind::Human {
                log(&format!(
                    "task {}: waiting for approval in {}",
                    self.task.id, st.id
                ));
                return Ok(Outcome::Waiting { state: st.id });
            }
            let n = attempts.entry(st.id.clone()).or_insert(0);
            *n += 1;
            let attempt = *n;
            // The rounds used before a stop count: a rerun cannot get more than the cap.
            if attempt > st.max_attempts {
                let why = format!("{} failed {} times", st.id, st.max_attempts);
                return self.block(&st.id, why, log);
            }
            log(&format!(
                "task {}: {} attempt {attempt}",
                self.task.id, st.id
            ));
            self.save_run_state(&st, attempt, &sessions);
            self.enforce_floor_review(&st);
            let model = self
                .agent_of(&st)
                .and_then(|a| self.model_for(&st, a).0.or_else(|| a.model.clone()));
            thread::record(
                self.ws,
                self.task.id,
                Tk::AttemptStarted,
                "flow",
                &self.say(
                    "attempt_started",
                    &[("state", &st.id), ("attempt", &attempt.to_string())],
                ),
                serde_json::json!({
                    "state": st.id, "attempt": attempt, "agent": st.agent, "model": model,
                }),
            );
            let step = self.attempt(&st, attempt, &feedback, &mut sessions)?;
            // An interrupted round is not a round used.
            let used = if matches!(step, Step::RateLimited(_)) {
                attempt - 1
            } else {
                attempt
            };
            self.save_run_state(&st, used, &sessions);
            match step {
                Step::Pass(n) => {
                    log(&format!("task {}: {} passed", self.task.id, st.id));
                    feedback.clear();
                    note = n;
                    if let Some(patterns) = &st.freeze {
                        *self.frozen.borrow_mut() = trust::hash_matching(&self.ws.root, patterns);
                        *self.red_files.borrow_mut() =
                            self.frozen.borrow().keys().cloned().collect();
                        *self.freeze_glob.borrow_mut() = patterns.clone();
                    }
                    if idx + 1 == self.wf.task_len() {
                        move_task(self.ws, &self.setup.ext, self.task.id, DONE, &note)?;
                        self.settle_run(DONE, &note);
                        return Ok(Outcome::Done);
                    }
                    idx += 1;
                }
                Step::Blocked(n) => return self.block(&st.id, n, log),
                Step::RateLimited(resets_at) => {
                    let when = resets_at.map_or(self.say("rate_limit_unknown", &[]), |t| {
                        self.say(
                            "rate_limit_at",
                            &[("time", &crate::engine::iso_from_unix(t))],
                        )
                    });
                    log(&format!(
                        "task {}: rate limited in {}; try again after the limit resets {when}",
                        self.task.id, st.id
                    ));
                    thread::record(
                        self.ws,
                        self.task.id,
                        Tk::Error,
                        "flow",
                        &self.say("rate_limited", &[("when", &when)]),
                        serde_json::json!({ "rate_limited": true, "resets_at": resets_at }),
                    );
                    return Ok(Outcome::RateLimited {
                        state: st.id,
                        resets_at,
                    });
                }
                Step::Fail(text, reason, cause) => {
                    log(&format!("task {}: {} failed", self.task.id, st.id));
                    thread::record(
                        self.ws,
                        self.task.id,
                        Tk::Handoff,
                        "flow",
                        &text,
                        serde_json::json!({
                            "from": st.id,
                            "to": st.on_fail.as_deref().unwrap_or(&st.id),
                            "attempt": attempt,
                        }),
                    );
                    if self.budget_left().is_some_and(|left| left <= 0.0) {
                        let why = self.budget_spent();
                        return self.block(&st.id, why, log);
                    }
                    if attempt >= st.max_attempts {
                        let why = format!("{} failed {attempt} times", st.id);
                        return self.block(&st.id, why, log);
                    }
                    if st.scope == Scope::Run {
                        self.reopen_run(&st.id);
                    }
                    self.maybe_escalate(&st, &reason, cause, &mut strikes, log);
                    if let Some(target) = &st.on_fail {
                        idx = self.wf.index(target).context("on_fail")?;
                    }
                    note = format!("{} failed", st.id);
                    feedback = text;
                }
            }
        }
    }

    /// A run-scope flow ends for every task of the run at once: the ones the agent has not
    /// already finished go to `to`.
    fn settle_run(&self, to: &str, note: &str) {
        for t in &self.run_tasks {
            let now = tasks::get(self.ws, t.id)
                .map(|t| t.state)
                .unwrap_or_default();
            if t.id != self.task.id && now != DONE && now != BLOCKED {
                let _ = move_task(self.ws, &self.setup.ext, t.id, to, note);
            }
        }
    }

    /// A failed round of a run-scope flow: tasks the agent marked done go back to the state.
    fn reopen_run(&self, state: &str) {
        for t in &self.run_tasks {
            if tasks::get(self.ws, t.id).is_ok_and(|t| t.state == DONE) {
                let _ = move_task(self.ws, &self.setup.ext, t.id, state, "");
            }
        }
    }

    /// What is left of the run's budget; `None` when the cap is off.
    fn budget_left(&self) -> Option<f64> {
        let limit = self.setup.config.budget.run_usd;
        (limit > 0.0).then(|| limit - self.spent.get())
    }

    /// The reason the run stops when its budget is gone.
    fn budget_spent(&self) -> String {
        self.say(
            "budget_spent",
            &[
                ("spent", &format!("{:.2}", self.spent.get())),
                ("limit", &format!("{:.2}", self.setup.config.budget.run_usd)),
            ],
        )
    }

    fn enter(&mut self, state: &str, note: &str) -> Result<()> {
        if self.task.state != state {
            self.task = move_task(self.ws, &self.setup.ext, self.task.id, state, note)?;
        }
        Ok(())
    }

    fn block(&mut self, state: &str, note: String, log: &mut dyn FnMut(&str)) -> Result<Outcome> {
        move_task(self.ws, &self.setup.ext, self.task.id, BLOCKED, &note)?;
        self.settle_run(BLOCKED, &note);
        log(&format!(
            "task {}: blocked in {state}: {note}",
            self.task.id
        ));
        Ok(Outcome::Blocked {
            state: state.into(),
            note,
        })
    }

    fn attempt(
        &self,
        st: &State,
        attempt: u32,
        feedback: &str,
        sessions: &mut HashMap<String, String>,
    ) -> Result<Step> {
        let mut note = self.say("note_check_passed", &[]);
        let mut flagged = None;
        let mut denied = false;
        // The floor model's name and last words, when it ran and edited no file.
        let mut idle: Option<(String, String)> = None;
        if let Kind::Ext(kind) = &st.kind {
            if let Err(why) = self.setup.gates.verify(self.ws) {
                return Ok(Step::Blocked(why));
            }
            match self.setup.ext.run_step(kind, &self.task) {
                Ok(StepResult::Pass) => note = self.say("note_step_passed", &[("kind", kind)]),
                Ok(StepResult::Fail) => {
                    return Ok(Step::Fail(
                        self.say("step_failed", &[("kind", kind)]),
                        self.say("reason_step_failed", &[("kind", kind)]),
                        Cause::Capability,
                    ))
                }
                Ok(StepResult::Blocked) => return Ok(Step::Blocked(format!("{kind} blocked"))),
                Err(e) => return Ok(Step::Blocked(format!("step {kind}: {e:#}"))),
            }
        }
        if st.kind == Kind::Agent {
            if let Err(why) = self.setup.gates.verify(self.ws) {
                return Ok(Step::Blocked(why));
            }
            let name = st.agent.as_deref().unwrap_or_default();
            let agent = self
                .agents
                .iter()
                .find(|a| a.name == name)
                .with_context(|| format!("unknown agent {name}"))?;
            let (model, escalated_from) = self.model_for(st, agent);
            let cap = self.setup.config.auto.floor_max_turns;
            let first_edit_cap = self.setup.config.auto.floor_first_edit_calls;
            let wall_cap = self.setup.config.auto.floor_max_minutes;
            let on_floor = !st.signal_fails && self.on_floor_with_room(st, model.as_deref());
            // A retry resumes the state's own session; `session = "continue"` starts from the
            // previous state's. A session resumes only on the model it ran on, so an escalated
            // attempt starts a fresh one.
            let usable = |state: &str| {
                sessions
                    .get(state)
                    .filter(|_| self.session_models.borrow().get(state) == Some(&model))
                    .cloned()
            };
            let resume = usable(&st.id).or_else(|| {
                let prev = self.wf.index(&st.id)?.checked_sub(1)?;
                (st.session == Session::Continue)
                    .then(|| usable(&self.wf.states[prev].id))
                    .flatten()
            });
            // A round may spend what is left of the run's budget, no more.
            let left = self.budget_left();
            if left.is_some_and(|l| l <= 0.0) {
                return Ok(Step::Blocked(self.budget_spent()));
            }
            let per_call = self.setup.config.guard.max_budget_usd_per_call;
            let max_budget_usd = left
                .map(|l| (l * 1e6).round() / 1e6)
                .filter(|l| per_call <= 0.0 || *l < per_call);
            let ui_cmd = st.ui_check.as_ref().filter(|_| self.task.ui);
            let mut extra_allow: Vec<String> = [&st.check, &st.precheck, &ui_cmd.cloned()]
                .into_iter()
                .flatten()
                // The agent may run exactly the commands that judge it, nothing broader.
                .map(|c| format!("Bash({c}:*)"))
                .collect();
            let run = st.scope == Scope::Run;
            if self.group.is_some() {
                extra_allow.extend(
                    ["harness task add", "harness task move", "harness design"]
                        .map(|c| format!("Bash({c}:*)")),
                );
            }
            // A review group covers several tasks: it runs with the role's own set.
            let own = self.group.is_none();
            let pick = |l: &[String]| if own { l.to_vec() } else { Vec::new() };
            let scope = TaskScope {
                tools: pick(&self.task.tools),
                skills: pick(&self.task.skills),
                mcp: pick(&self.task.mcp),
            };
            #[allow(clippy::needless_update)] // keeps compiling when `Call` grows a field
            let call = Call {
                prompt: if run {
                    crate::orchestrate::prompt(self.ws, &self.run_tasks, st, feedback, attempt)
                } else {
                    self.prompt(st, feedback, attempt)
                },
                extra_allow,
                no_subagents: run,
                run_tasks: self.run_tasks.iter().map(|t| t.id).collect(),
                agent: Some(agent.clone()),
                model: model.clone(),
                resume,
                meta: Meta {
                    task: Some(format!("{:04}", self.task.id)),
                    state: Some(st.id.clone()),
                    agent: Some(agent.name.clone()),
                    escalated_from,
                    ..Meta::default()
                },
                task_tools: scope.tools,
                task_skills: scope.skills,
                task_mcp: scope.mcp,
                max_turns: (on_floor && cap > 0).then_some(cap),
                first_edit_tool_calls: Some(first_edit_cap).filter(|n| on_floor && *n > 0),
                max_wall_minutes: Some(wall_cap).filter(|m| on_floor && *m > 0.0),
                max_budget_usd,
                compaction: self
                    .task
                    .compaction
                    .as_deref()
                    .map(|c| {
                        crate::compaction::Override::parse(
                            c,
                            format!("task {:04} frontmatter", self.task.id),
                        )
                    })
                    .transpose()?,
                ..Call::default()
            };
            let out = dispatch(self.ws, self.setup, call)?;
            self.spent
                .set(self.spent.get() + out.done.as_ref().map_or(0.0, |d| d.cost_usd));
            // A backend that cannot resume (pi) starts every attempt afresh.
            let resumable = self
                .setup
                .backend(Some(crate::backend::name_for(
                    &self.setup.config,
                    model.as_deref(),
                    agent.backend.as_deref(),
                )))
                .map_or(true, |b| b.capabilities().resume);
            if !out.session_id.is_empty() && resumable {
                sessions.insert(st.id.clone(), out.session_id.clone());
                self.session_models
                    .borrow_mut()
                    .insert(st.id.clone(), model.clone());
            }
            denied = out
                .done
                .as_ref()
                .is_some_and(|d| !d.permission_denials.is_empty());
            let tail = |o: &crate::engine::TurnOutcome| -> String {
                let t = o.text.trim();
                let from = t.char_indices().rev().nth(799).map_or(0, |(i, _)| i);
                t[from..].to_string()
            };
            let model_name = model.clone().unwrap_or_default();
            if let Some(rule) = out.guard_tripped.clone() {
                if on_floor && cap > 0 && rule == crate::guard::MAX_TURNS {
                    return Ok(Step::Fail(
                        self.say(
                            "stalled_turns",
                            &[
                                ("model", &model_name),
                                ("turns", &cap.to_string()),
                                ("tried", &tail(&out)),
                            ],
                        ),
                        self.say(
                            "reason_stalled",
                            &[("model", &model_name), ("what", "turn cap")],
                        ),
                        Cause::Stalled,
                    ));
                }
                // The floor model that only looked, or took too long, is replaced the same way.
                let (stuck, what) = match rule.as_str() {
                    crate::guard::FIRST_EDIT if on_floor && first_edit_cap > 0 => (true, "no edit"),
                    crate::guard::MAX_WALL if on_floor && wall_cap > 0.0 => (true, "time cap"),
                    _ => (false, ""),
                };
                if stuck {
                    return Ok(Step::Fail(
                        self.say(
                            "stalled_slow",
                            &[("model", &model_name), ("tried", &tail(&out))],
                        ),
                        self.say("reason_stalled", &[("model", &model_name), ("what", what)]),
                        Cause::Stalled,
                    ));
                }
                // The cap of this call was what was left of the run's budget: say that.
                if rule == crate::guard::MAX_BUDGET && max_budget_usd.is_some() {
                    return Ok(Step::Blocked(self.budget_spent()));
                }
                return Ok(Step::Blocked(format!("guard tripped: {rule}")));
            }
            // A model of your own that cannot be reached or fails on its floor rung hands the task
            // up the ladder instead of stopping it.
            let own_floor = on_floor && self.setup.config.model_entry(&model_name).is_some();
            let failed_call = |why: &str| {
                Step::Fail(
                    self.say("stalled_error", &[("model", &model_name), ("note", why)]),
                    self.say(
                        "reason_stalled",
                        &[("model", &model_name), ("what", "call failed")],
                    ),
                    Cause::Stalled,
                )
            };
            if let Some(e) = &out.error {
                if own_floor {
                    return Ok(failed_call(e));
                }
                return Ok(Step::Blocked(format!("claude call failed: {e}")));
            }
            if let Some(d) = out.done.as_ref().filter(|d| d.is_error) {
                if let Some((_, resets_at)) = out.rate_limit {
                    return Ok(Step::RateLimited(resets_at));
                }
                if own_floor {
                    return Ok(failed_call(&d.result));
                }
                thread::record(
                    self.ws,
                    self.task.id,
                    Tk::Error,
                    &agent.name,
                    &format!("backend error: {}", d.result),
                    serde_json::json!({ "state": st.id }),
                );
                return Ok(Step::Blocked(format!("backend error: {}", d.result)));
            }
            let final_text = if out.last_text.is_empty() {
                out.done.as_ref().map_or("", |d| d.result.as_str())
            } else {
                &out.last_text
            };
            let (signal, n) = parse_signal(final_text);
            thread::record(
                self.ws,
                self.task.id,
                Tk::Signal,
                &agent.name,
                &n,
                serde_json::json!({
                    "state": st.id,
                    "attempt": attempt,
                    "signal": match signal {
                        Signal::Done => "done",
                        Signal::ChangesNeeded => "changes_needed",
                        Signal::Blocked => "blocked",
                        Signal::Malformed => "malformed",
                    },
                }),
            );
            if on_floor && out.edits == 0 {
                idle = Some((model_name.clone(), tail(&out)));
            }
            match signal {
                // The floor model giving up is a capability limit: a stronger one takes over.
                Signal::Blocked if on_floor => {
                    return Ok(Step::Fail(
                        self.say("stalled_blocked", &[("model", &model_name), ("note", &n)]),
                        self.say(
                            "reason_stalled",
                            &[("model", &model_name), ("what", "gave up")],
                        ),
                        Cause::Stalled,
                    ))
                }
                // Outside a run-scope flow (or with no gate to judge the work) an unusable
                // signal blocks the task.
                Signal::Blocked => return Ok(Step::Blocked(n)),
                Signal::Malformed if st.check.is_none() || st.scope != Scope::Run => {
                    return Ok(Step::Blocked(n))
                }
                // A run's gates decide by their exit codes; the thread says the signal was missing.
                Signal::Malformed => thread::record(
                    self.ws,
                    self.task.id,
                    Tk::Signal,
                    &agent.name,
                    &self.say("signal_missing", &[]),
                    serde_json::json!({
                        "state": st.id,
                        "attempt": attempt,
                        "signal": "missing",
                        "gates_decided": true,
                    }),
                ),
                Signal::ChangesNeeded if st.check.is_none() => {
                    return Ok(Step::Fail(
                        self.say("agent_reported", &[("note", &n)]),
                        self.say("reason_changes_needed", &[("note", &n)]),
                        Cause::Capability,
                    ))
                }
                // With a check, the exit code decides; the signal only carries the note.
                Signal::ChangesNeeded => {
                    flagged = Some(n.clone());
                    note = n;
                }
                Signal::Done => note = n,
            }
            if st.frozen {
                let changed = self.changed_frozen();
                // A reviewer that sends the task back may add tests: they join the frozen set.
                let reviewing = st.signal_fails && flagged.is_some();
                if reviewing {
                    self.refreeze(&st.id);
                }
                // A reviewer that finds nothing wrong may still have added tests (the
                // review asks for them), or grown ones it added before; red's own stay frozen.
                let changed: Vec<String> = if st.signal_fails && !reviewing {
                    let red = self.red_files.borrow().clone();
                    let own: Vec<String> = changed
                        .iter()
                        .filter(|f| !red.contains(*f))
                        .cloned()
                        .collect();
                    self.refreeze_files(&st.id, &own);
                    changed.into_iter().filter(|f| red.contains(f)).collect()
                } else if reviewing {
                    Vec::new()
                } else {
                    changed
                };
                if !changed.is_empty() {
                    return Ok(Step::Fail(
                        crate::templates::text(
                            Some(self.ws),
                            "frozen-tests",
                            &[
                                ("files", &changed.join(", ")),
                                ("run", if st.scope == Scope::Run { "yes" } else { "" }),
                            ],
                        ),
                        self.say("reason_frozen", &[]),
                        Cause::Mechanical("frozen tests"),
                    ));
                }
            }
        }
        let Some(cmd) = &st.check else {
            return Ok(self
                .ui_gate(st, attempt, &note)?
                .unwrap_or(Step::Pass(note)));
        };
        // The agent may have changed `[checks]` or the workflow while it worked.
        if let Err(why) = self.setup.gates.verify(self.ws) {
            return Ok(Step::Blocked(why));
        }
        let log = self
            .ws
            .checks_dir()
            .join(format!("{:04}-{}-{attempt}.log", self.task.id, st.id));
        let timeout = Duration::from_secs(st.timeout);
        if let Some(pre) = &st.precheck {
            let plog = self.ws.checks_dir().join(format!(
                "{:04}-{}-{attempt}-precheck.log",
                self.task.id, st.id
            ));
            let result = run_check(self.ws, &self.setup.config.sandbox, pre, &plog, timeout)?;
            self.record_check(st, attempt, "precheck", pre, Expect::Pass, result, &plog);
            if !check_ok(Expect::Pass, result) {
                return Ok(Step::Fail(
                    self.feedback("precheck", pre, Expect::Pass, result, &plog, &note),
                    self.say("reason_precheck_failed", &[]),
                    self.cause_of(result, denied),
                ));
            }
        }
        let result = run_check(self.ws, &self.setup.config.sandbox, cmd, &log, timeout)?;
        self.record_check(st, attempt, "check", cmd, st.expect, result, &log);
        // A run's gates both run every round, so one round's feedback has every failure.
        let ui = if check_ok(st.expect, result) || st.scope == Scope::Run {
            self.ui_gate(st, attempt, &note)?
        } else {
            None
        };
        if check_ok(st.expect, result) {
            if let Some(fail) = ui {
                return Ok(fail);
            }
            return match flagged {
                Some(n) if st.signal_fails => Ok(Step::Fail(
                    self.say("agent_reported", &[("note", &n)]),
                    self.say("reason_changes_needed", &[("note", &n)]),
                    Cause::Capability,
                )),
                _ => Ok(Step::Pass(note)),
            };
        }
        let mut text = self.feedback("check", cmd, st.expect, result, &log, &note);
        if let Some(Step::Fail(ui_text, _, _)) = ui {
            text = format!("{text}\n\n{ui_text}");
        }
        // The floor model that edited nothing and still fails the check hands the task up.
        if let (Some((model, tried)), Cause::Capability) = (idle, self.cause_of(result, denied)) {
            let idle_note = self.say("stalled_noedits", &[("model", &model), ("tried", &tried)]);
            return Ok(Step::Fail(
                format!("{idle_note}\n\n{text}"),
                self.say("reason_stalled", &[("model", &model), ("what", "no edits")]),
                Cause::Stalled,
            ));
        }
        Ok(Step::Fail(
            text,
            self.say("reason_check_failed", &[]),
            self.cause_of(result, denied),
        ))
    }

    fn cause_of(&self, result: CheckResult, denied: bool) -> Cause {
        cause_of_check(result, denied)
    }

    fn agent_of(&self, st: &State) -> Option<&Agent> {
        let name = st.agent.as_deref()?;
        self.agents.iter().find(|a| a.name == name)
    }

    /// Whether the role's model setting is `auto` (an explicit `[flow]` override beats it).
    fn role_is_auto(&self, st: &State) -> bool {
        self.agent_of(st).is_some_and(|a| {
            self.model_override(&a.name).is_none()
                && auto::is_auto(a.model.as_deref().unwrap_or(&self.setup.config.model))
        })
    }

    /// The model setting for a call, and the family it was escalated from. `None` leaves the
    /// choice to the agent file and `harness.toml`; a role with `auto` gets the task's model, or
    /// for a review role the higher of that and `[auto] review_floor`.
    fn model_for(&self, st: &State, agent: &Agent) -> (Option<String>, Option<String>) {
        if let Some(m) = self.model_override(&agent.name) {
            return (Some(m), None);
        }
        if !self.role_is_auto(st) {
            return (None, None);
        }
        let cfg = &self.setup.config.auto;
        let mut slot = self.auto.borrow_mut();
        let a = slot.get_or_insert_with(|| {
            let ladder = Ladder::build(
                self.setup,
                self.setup.backend_name(agent.backend.as_deref()),
            );
            let models: Vec<&str> = match &self.group {
                Some(g) => g
                    .group
                    .tasks
                    .iter()
                    .filter_map(|t| t.model.as_deref())
                    .collect(),
                None => self.task.model.as_deref().into_iter().collect(),
            };
            let mut cur = models
                .into_iter()
                .fold(None, |best: Option<&str>, m| {
                    Some(best.map_or(m, |b| ladder.higher(b, m)))
                })
                .unwrap_or(&cfg.floor)
                .to_string();
            // A UI task never runs below `[auto] ui_floor`, whoever created it.
            if self.group.is_none() && self.task.ui && !cfg.ui_floor.is_empty() {
                let to = ladder.higher(&cur, &cfg.ui_floor).to_string();
                if to != cur {
                    thread::record(
                        self.ws,
                        self.task.id,
                        Tk::Handoff,
                        "flow",
                        &self.say("ui_floor_raised", &[("from", &cur), ("to", &to)]),
                        serde_json::json!({ "ui_floor": true, "from": cur, "to": to }),
                    );
                    cur = to;
                }
            }
            AutoRun {
                ladder,
                cur,
                from: None,
            }
        });
        let review = self.group.is_some() || st.signal_fails;
        let model = if review {
            a.ladder.higher(&a.cur, &cfg.review_floor).to_string()
        } else {
            a.cur.clone()
        };
        (Some(model), a.from.clone())
    }

    /// Whether `model` is the floor family of an auto task that has a rung above it, so that a
    /// stalled call can be handed up. Review groups never are.
    fn on_floor_with_room(&self, st: &State, model: Option<&str>) -> bool {
        let (Some(model), true) = (model, self.group.is_none() && self.role_is_auto(st)) else {
            return false;
        };
        let cfg = &self.setup.config.auto;
        self.auto.borrow().as_ref().is_some_and(|a| {
            a.ladder.rung(model).is_some()
                && a.ladder.rung(model) == a.ladder.rung(&cfg.floor)
                && a.ladder.next(&a.cur).is_some()
        })
    }

    /// A task whose implementer runs on the floor model gets at least `[auto] floor_min_review`:
    /// the cheapest model misses things, so its work is always audited. The raise is written to
    /// the task and noted in its thread.
    fn enforce_floor_review(&mut self, st: &State) {
        let cfg = &self.setup.config.auto;
        let min = match cfg.floor_min_review.as_str() {
            "light" => Review::Light,
            "full" => Review::Full,
            _ => return,
        };
        let Some(agent) = self.agent_of(st) else {
            return;
        };
        if self.group.is_some() || st.signal_fails || !self.role_is_auto(st) {
            return;
        }
        let (Some(model), _) = self.model_for(st, agent) else {
            return;
        };
        let on_floor = self.auto.borrow().as_ref().is_some_and(|a| {
            a.ladder
                .rung(&model)
                .is_some_and(|r| Some(r) == a.ladder.rung(&cfg.floor))
                || model == cfg.floor
        });
        let had = Review::of(&self.task);
        if !on_floor || had >= min {
            return;
        }
        let (from, to) = (had.word(), min.word());
        if let Ok(t) = tasks::set_review(self.ws, self.task.id, to) {
            self.task = t;
        }
        thread::record(
            self.ws,
            self.task.id,
            Tk::Handoff,
            "flow",
            &self.say(
                "review_raised",
                &[("from", from), ("to", to), ("model", &model)],
            ),
            serde_json::json!({ "review_raised": true, "from": from, "to": to }),
        );
    }

    /// The escalation policy (`[flow] escalation`). `capability` (the default) moves the model up
    /// only when a capability failure repeats on the same model after a retry with the feedback;
    /// mechanical failures (see [`Cause`]) are retried on the same model and never escalate.
    /// `any` escalates after every failure; `never` keeps the model. The reasoning is recorded.
    fn maybe_escalate(
        &self,
        st: &State,
        reason: &str,
        cause: Cause,
        strikes: &mut u32,
        log: &mut dyn FnMut(&str),
    ) {
        if !self.escalation_applies(st) {
            return;
        }
        let policy = self.setup.config.flow.escalation.as_str();
        let held = |key: &str, vars: &[(&str, &str)]| {
            let text = self.say(key, vars);
            log_note(self, &text);
        };
        match (policy, cause) {
            ("any", _) => self.escalate(st, reason, log),
            ("never", _) => held("escalation_off", &[]),
            (_, Cause::Stalled) => {
                *strikes = 0;
                self.escalate(st, reason, log)
            }
            (_, Cause::Mechanical(kind)) => held("escalation_mechanical", &[("kind", kind)]),
            (_, Cause::Capability) => {
                *strikes += 1;
                if *strikes >= 2 {
                    *strikes = 0;
                    self.escalate(st, reason, log);
                } else {
                    held("escalation_retry", &[("reason", reason)]);
                }
            }
        }
    }

    fn escalation_applies(&self, st: &State) -> bool {
        let back = st
            .on_fail
            .as_deref()
            .and_then(|t| self.wf.index(t))
            .map(|i| &self.wf.states[i]);
        self.group.is_none()
            && (self.role_is_auto(st) || back.is_some_and(|b| self.role_is_auto(b)))
            && self.auto.borrow().is_some()
    }

    /// After a failed attempt that a next attempt follows: move the task's model one rung up
    /// (never past the ceiling), once, and note it in the thread. Only when the failed state, or
    /// the state it sends the task back to, runs on the task's auto model.
    fn escalate(&self, st: &State, reason: &str, log: &mut dyn FnMut(&str)) {
        if !self.escalation_applies(st) {
            return;
        }
        let mut slot = self.auto.borrow_mut();
        let Some(a) = slot.as_mut() else { return };
        let Some(next) = a.ladder.next(&a.cur).map(String::from) else {
            if a.ladder.rung(&a.cur).is_some() {
                let text = self.say("escalation_refused", &[("from", &a.cur)]);
                log(&format!("task {}: {text}", self.task.id));
                thread::record(
                    self.ws,
                    self.task.id,
                    Tk::Error,
                    "flow",
                    &text,
                    serde_json::json!({ "escalation_refused": true, "ceiling": a.cur }),
                );
            }
            return;
        };
        let text = self.say(
            "escalated",
            &[("from", &a.cur), ("to", &next), ("reason", reason)],
        );
        log(&format!("task {}: {text}", self.task.id));
        thread::record(
            self.ws,
            self.task.id,
            Tk::Handoff,
            "flow",
            &text,
            serde_json::json!({
                "escalated": true, "from": a.cur, "to": next, "state": st.id,
            }),
        );
        a.from = Some(std::mem::replace(&mut a.cur, next));
    }

    /// `[flow] red_model` / `redteam_model` for the roles they name.
    fn model_override(&self, agent: &str) -> Option<String> {
        let f = &self.setup.config.flow;
        let m = match agent {
            "tdd-red" => &f.red_model,
            "red-team" | "milestone-red-team" => &f.redteam_model,
            _ => return None,
        };
        (!m.is_empty()).then(|| m.clone())
    }

    /// The ui check, for a task marked `ui: true`; `Some(Step::Fail)` when it fails.
    fn ui_gate(&self, st: &State, attempt: u32, note: &str) -> Result<Option<Step>> {
        let (true, Some(cmd)) = (self.task.ui, &st.ui_check) else {
            return Ok(None);
        };
        let log = self
            .ws
            .checks_dir()
            .join(format!("{:04}-{}-{attempt}-ui.log", self.task.id, st.id));
        let timeout = Duration::from_secs(st.timeout);
        let result = run_check(self.ws, &self.setup.config.sandbox, cmd, &log, timeout)?;
        self.record_check(st, attempt, "ui check", cmd, Expect::Pass, result, &log);
        if check_ok(Expect::Pass, result) {
            return Ok(None);
        }
        Ok(Some(Step::Fail(
            self.feedback("ui check", cmd, Expect::Pass, result, &log, note),
            self.say("reason_ui_check_failed", &[]),
            Cause::Mechanical("ui check"),
        )))
    }

    /// A `check` thread entry: the exit code, the log's path and its last lines.
    #[allow(clippy::too_many_arguments)]
    fn record_check(
        &self,
        st: &State,
        attempt: u32,
        what: &str,
        cmd: &str,
        expect: Expect,
        result: CheckResult,
        log: &Path,
    ) {
        let text = crate::text::read(log).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        let tail = lines[lines
            .len()
            .saturating_sub(self.setup.config.flow.tail_lines)..]
            .join("\n");
        let shown = log.strip_prefix(&self.ws.root).unwrap_or(log).display();
        thread::record(
            self.ws,
            self.task.id,
            Tk::Check,
            "flow",
            &tail,
            serde_json::json!({
                "state": st.id,
                "attempt": attempt,
                "check": what,
                "cmd": cmd,
                "sandbox": crate::sandbox::gate_mode(&self.setup.config.sandbox).label(),
                "sandbox_warning": crate::sandbox::gate_mode(&self.setup.config.sandbox).warning(),
                "exit_code": match result { CheckResult::Exit(c) => Some(c), CheckResult::TimedOut => None },
                "timed_out": result == CheckResult::TimedOut,
                "log": shown.to_string(),
                "passed": check_ok(expect, result),
            }),
        );
    }

    /// Take a new snapshot of the test files after a reviewer's turn; record it when it differs.
    fn refreeze(&self, state: &str) {
        let glob = self.freeze_glob.borrow().clone();
        let now = trust::hash_matching(&self.ws.root, &glob);
        let n = {
            let old = self.frozen.borrow();
            now.iter().filter(|(k, v)| old.get(*k) != Some(*v)).count()
        };
        if n > 0 {
            *self.frozen.borrow_mut() = now;
            thread::record(
                self.ws,
                self.task.id,
                Tk::Handoff,
                "flow",
                &self.say("refrozen", &[("n", &n.to_string())]),
                serde_json::json!({ "from": state, "to": state, "refrozen": n }),
            );
        }
    }

    /// Take a new snapshot of just `files` (tests a reviewer added); record it when they differ.
    fn refreeze_files(&self, state: &str, files: &[String]) {
        if files.is_empty() {
            return;
        }
        let now = trust::hash_matching(&self.ws.root, &self.freeze_glob.borrow());
        let mut frozen = self.frozen.borrow_mut();
        for f in files {
            match now.get(f) {
                Some(h) => frozen.insert(f.clone(), h.clone()),
                None => frozen.remove(f),
            };
        }
        drop(frozen);
        thread::record(
            self.ws,
            self.task.id,
            Tk::Handoff,
            "flow",
            &self.say("refrozen", &[("n", &files.len().to_string())]),
            serde_json::json!({ "from": state, "to": state, "refrozen": files.len() }),
        );
    }

    /// Files the red step froze that changed or vanished since.
    fn changed_frozen(&self) -> Vec<String> {
        let frozen = self.frozen.borrow();
        if frozen.is_empty() {
            return Vec::new();
        }
        frozen
            .iter()
            .filter(|(k, v)| {
                std::fs::read(self.ws.root.join(k))
                    .ok()
                    .map(|b| trust::sha256(&b))
                    != Some((*v).clone())
            })
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// One line of `prompts/messages.md`.
    fn say(&self, key: &str, vars: &[(&str, &str)]) -> String {
        crate::templates::message(Some(self.ws), key, vars)
    }

    /// What the next attempt is told about a failed check (`prompts/check-failed.md`).
    fn feedback(
        &self,
        what: &str,
        cmd: &str,
        expect: Expect,
        result: CheckResult,
        log: &Path,
        note: &str,
    ) -> String {
        check_feedback(
            self.ws,
            self.setup.config.flow.tail_lines,
            what,
            cmd,
            expect,
            result,
            log,
            note,
        )
    }

    /// The call's prompt (`prompts/state.md`): the task or group block, the check, and what the
    /// last attempt got wrong.
    fn prompt(&self, st: &State, feedback: &str, attempt: u32) -> String {
        let t = &self.task;
        let ui_card = self.task.ui.then(|| crate::context::ui_card(self.ws));
        let block = match &self.group {
            Some(g) => self.group_prompt(g, st, attempt),
            None => crate::templates::text(
                Some(self.ws),
                "task",
                &[
                    ("id", &format!("{:04}", t.id)),
                    ("title", &t.title),
                    ("body", &t.body),
                    ("state", &st.id),
                    ("ui_card", ui_card.as_deref().unwrap_or_default().trim_end()),
                ],
            ),
        };
        crate::templates::text(
            Some(self.ws),
            "state",
            &[
                ("task_block", &block),
                (
                    "brief",
                    if self.ws.brief_path().is_file() {
                        ".harness/brief.md"
                    } else {
                        ""
                    },
                ),
                ("check", st.check.as_deref().unwrap_or_default()),
                ("feedback", feedback),
            ],
        )
    }

    /// The review block of a group (`prompts/review-group.md`): its tasks, the base commit, the
    /// level and the flags for fix tasks. The state's own check line is added by the caller.
    fn group_prompt(&self, g: &GroupCtx, st: &State, attempt: u32) -> String {
        let group = &g.group;
        let first = &group.tasks[0];
        let mut flags = if group.tasks.iter().any(|t| t.review_group.is_some()) {
            match &first.milestone {
                Some(m) => format!("--milestone {m} --review-group {}", group.key),
                None => format!("--review-group {}", group.key),
            }
        } else {
            format!("--milestone {}", group.key)
        };
        // A fix task for a UI group is a UI task: it gets the card and the ui check.
        if group.ui() {
            flags.push_str(" --ui");
        }
        let tasks: Vec<String> = group
            .tasks
            .iter()
            .map(|t| {
                crate::templates::text(
                    Some(self.ws),
                    "review-task",
                    &[
                        ("id", &format!("{:04}", t.id)),
                        ("title", &t.title),
                        ("workflow", &t.workflow),
                        ("body", &t.body),
                    ],
                )
            })
            .collect();
        let ui_card = group.ui().then(|| crate::context::ui_card(self.ws));
        crate::templates::text(
            Some(self.ws),
            "review-group",
            &[
                ("key", &group.key),
                ("count", &group.tasks.len().to_string()),
                ("level", group.level().word()),
                ("ui", if group.ui() { "yes" } else { "" }),
                ("state", &st.id),
                ("round", &attempt.to_string()),
                ("rounds", &st.max_attempts.to_string()),
                ("base", g.base.as_deref().unwrap_or_default()),
                ("flags", &flags),
                ("tasks", &tasks.join("\n")),
                ("ui_card", ui_card.as_deref().unwrap_or_default().trim_end()),
            ],
        )
    }
}

/// A flow note in the task's thread.
fn log_note(run: &Run, text: &str) {
    thread::record(
        run.ws,
        run.task.id,
        Tk::Handoff,
        "flow",
        text,
        serde_json::json!({ "escalation_held": true }),
    );
}

/// What an agent sees after a failed check: exit code, log path and the last lines. Nothing else.
struct TaskScope {
    tools: Vec<String>,
    skills: Vec<String>,
    mcp: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn check_feedback(
    ws: &Workspace,
    tail_lines: usize,
    what: &str,
    cmd: &str,
    expect: Expect,
    result: CheckResult,
    log: &Path,
    note: &str,
) -> String {
    let (timed_out, code) = match result {
        CheckResult::Exit(c) => ("", c.to_string()),
        CheckResult::TimedOut => ("yes", String::new()),
    };
    let text = crate::text::read(log).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines[lines.len().saturating_sub(tail_lines)..].join("\n");
    let shown = log
        .strip_prefix(&ws.root)
        .unwrap_or(log)
        .to_string_lossy()
        .replace('\\', "/");
    crate::templates::text(
        Some(ws),
        "check-failed",
        &[
            ("note", note),
            ("what", what),
            ("cmd", cmd),
            ("timed_out", timed_out),
            ("code", &code),
            (
                "expect_pass",
                if expect == Expect::Pass { "yes" } else { "" },
            ),
            ("log", &shown),
            ("lines", &tail_lines.to_string()),
            ("tail", &tail),
        ],
    )
}

/// What a group's review decided.
#[derive(Debug, Clone, PartialEq)]
pub enum ReviewOutcome {
    Reviewed,
    /// The review asked for changes and the group has tasks to do again.
    Reopened,
    Blocked(String),
    RateLimited,
}

/// The next group whose review is due, or a group whose review is stuck.
enum Next {
    Review(Group, String),
    Stuck(String, String),
}

/// A group is due when all its tasks are done, its level is not `none`, one of its tasks'
/// workflows has a milestone-scoped state, and it has not passed review yet.
fn next_review(ws: &Workspace, setup: &Setup) -> Result<Option<Next>> {
    let kinds = setup.ext.step_kinds();
    for group in milestone::groups(&tasks::list(ws)?) {
        if !group.done() || group.level() == Review::None {
            continue;
        }
        let record = milestone::load(ws, &group.key);
        if record.reviewed {
            continue;
        }
        let mut wf_name = None;
        for t in &group.tasks {
            if workflow::load(ws, &t.workflow, &kinds)?
                .group_state()
                .is_some()
            {
                wf_name = Some(t.workflow.clone());
                break;
            }
        }
        let Some(wf_name) = wf_name else { continue };
        if let Some(note) = record.blocked {
            return Ok(Some(Next::Stuck(group.key, note)));
        }
        return Ok(Some(Next::Review(group, wf_name)));
    }
    Ok(None)
}

/// Run one review of a group (the milestone-scoped state of `wf_name`): one agent call that sees
/// the group's tasks and the diff since its first task started. A `changes_needed` reply with
/// tasks created or reopened by the agent sends the group back to work; the review runs again
/// when they are done, up to the state's `max_attempts` rounds.
pub fn run_review(
    ws: &Workspace,
    setup: &Setup,
    group: &Group,
    wf_name: &str,
    log: &mut dyn FnMut(&str),
) -> Result<ReviewOutcome> {
    let wf = workflow::load(ws, wf_name, &setup.ext.step_kinds())?;
    let st = wf
        .group_state()
        .cloned()
        .with_context(|| format!("workflow {wf_name} has no milestone state"))?;
    let mut record = milestone::load(ws, &group.key);
    let attempt = record.rounds + 1;
    let blocked = |record: &mut milestone::Record, note: String| -> Result<ReviewOutcome> {
        record.blocked = Some(note.clone());
        milestone::save(ws, &group.key, record)?;
        Ok(ReviewOutcome::Blocked(note))
    };
    if attempt > st.max_attempts {
        let note = format!("the review asked for changes {} times", record.rounds);
        return blocked(&mut record, note);
    }
    let run = Run {
        ws,
        setup,
        wf,
        agents: agents::list(ws)?,
        task: group.carrier().clone(),
        frozen: Default::default(),
        freeze_glob: Default::default(),
        red_files: Default::default(),
        group: Some(GroupCtx {
            group: group.clone(),
            base: record.base.clone(),
        }),
        auto: Default::default(),
        session_models: Default::default(),
        run_tasks: Vec::new(),
        spent: Default::default(),
    };
    log(&format!("review of {}: attempt {attempt}", group.key));
    match run.attempt(&st, attempt, "", &mut HashMap::new())? {
        Step::Pass(_) => {
            record.reviewed = true;
            milestone::save(ws, &group.key, &record)?;
            log(&format!("review of {} passed", group.key));
            Ok(ReviewOutcome::Reviewed)
        }
        Step::Fail(text, _, _) => {
            record.rounds += 1;
            let open = milestone::groups(&tasks::list(ws)?)
                .into_iter()
                .find(|g| g.key == group.key)
                .map_or(0, |g| g.tasks.iter().filter(|t| t.state != DONE).count());
            if open == 0 {
                let first = text.lines().next().unwrap_or_default();
                let note = format!("changes needed but no fix task was created ({first})");
                return blocked(&mut record, note);
            }
            milestone::save(ws, &group.key, &record)?;
            log(&format!(
                "review of {}: changes needed; {open} task(s) to do",
                group.key
            ));
            Ok(ReviewOutcome::Reopened)
        }
        Step::Blocked(note) => blocked(&mut record, note),
        Step::RateLimited(_) => Ok(ReviewOutcome::RateLimited),
    }
}

/// Run every unfinished task in id order. A blocked task is left for the owner and the others go
/// on; stop at the first human-gated or rate-limited one, or when only blocked tasks remain. When the
/// last task of a review group is done, its review runs before the next task.
pub fn run_all(ws: &Workspace, setup: &Setup, log: &mut dyn FnMut(&str)) -> Result<()> {
    let _lock = crate::runstate::RunLock::take(ws)?;
    loop {
        match next_review(ws, setup)? {
            Some(Next::Stuck(key, note)) => {
                log(&format!("stopped: review of {key} is blocked: {note}"));
                return Ok(());
            }
            Some(Next::Review(group, wf)) => match run_review(ws, setup, &group, &wf, log)? {
                ReviewOutcome::Reviewed | ReviewOutcome::Reopened => continue,
                ReviewOutcome::Blocked(note) => {
                    log(&format!(
                        "stopped: review of {} is blocked: {note}",
                        group.key
                    ));
                    return Ok(());
                }
                ReviewOutcome::RateLimited => {
                    log(&format!(
                        "stopped: rate limited in the review of {}",
                        group.key
                    ));
                    return Ok(());
                }
            },
            None => {}
        }
        let all = tasks::list(ws)?;
        let Some(t) = all.iter().find(|t| t.state != DONE && t.state != BLOCKED) else {
            let blocked: Vec<&Task> = all.iter().filter(|t| t.state == BLOCKED).collect();
            if blocked.is_empty() {
                log("all tasks done");
            } else {
                for t in &blocked {
                    log(&format!("task {} is blocked", t.id));
                }
                log("stopped: nothing left to run; the rest is blocked");
            }
            return Ok(());
        };
        // Tasks have no dependency field: a blocked task needs you, and the others go on.
        match run_task_locked(ws, setup, t.id, log)? {
            Outcome::Done => {}
            Outcome::Blocked { note, .. } => {
                // Changed gate files block every task, not just this one: stop the run.
                if let Err(why) = setup.gates.verify(ws) {
                    log(&format!("stopped: {why}"));
                    return Ok(());
                }
                log(&format!(
                    "task {} needs you: {note}; going on with the tasks that do not wait on it",
                    t.id
                ));
            }
            _ => {
                log(&format!("stopped at task {}", t.id));
                return Ok(());
            }
        }
    }
}

fn human_state(ws: &Workspace, ext: &Extensions, id: u32) -> Result<(Task, Workflow, usize)> {
    let task = tasks::get(ws, id)?;
    let wf = workflow::load(ws, &task.workflow, &ext.step_kinds())?;
    match wf.index(&task.state) {
        Some(i) if wf.states[i].kind == Kind::Human => Ok((task, wf, i)),
        _ => bail!("task {id} is in {}, not waiting for a human", task.state),
    }
}

/// Move a task waiting in a human state on to the next state, or to done.
pub fn approve(ws: &Workspace, ext: &Extensions, id: u32, note: &str) -> Result<Task> {
    let (_, wf, i) = human_state(ws, ext, id)?;
    let to = wf
        .states
        .get(i + 1)
        .filter(|s| s.scope == Scope::Task)
        .map_or(DONE, |s| s.id.as_str());
    move_task(ws, ext, id, to, note)
}

/// Send a task waiting in a human state back to its `on_fail` state, or block it without one.
pub fn reject(ws: &Workspace, ext: &Extensions, id: u32, note: &str) -> Result<Task> {
    let (_, wf, i) = human_state(ws, ext, id)?;
    let to = wf.states[i].on_fail.as_deref().unwrap_or(BLOCKED);
    move_task(ws, ext, id, to, note)
}

/// Move a task to `to` and tell the extensions' `transition` handlers.
pub fn move_task(ws: &Workspace, ext: &Extensions, id: u32, to: &str, note: &str) -> Result<Task> {
    let before = tasks::get(ws, id)?;
    let after = tasks::set_state(ws, id, to, note)?;
    ext.fire_transition(&after, &before.state, to);
    Ok(after)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A gate on a machine that cannot sandbox it (simulated with the mode, so it runs the same on
    /// every OS): with `fail_if_unavailable` it is refused before it starts, without it it runs.
    #[cfg(unix)]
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
        let err = run_check_in(&ws, &cfg(true), &broken, &cmd, &log, t).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("bubblewrap is not installed") && msg.contains("fail_if_unavailable"),
            "{msg}"
        );
        assert!(!marker.exists(), "the gate ran without its sandbox");
        let r = run_check_in(&ws, &cfg(false), &broken, &cmd, &log, t).unwrap();
        assert!(matches!(r, CheckResult::Exit(0)) && marker.exists());
    }

    #[test]
    fn golden_check_feedback_in_every_shape() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let log = ws.checks_dir().join("0001-red-1.log");
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        let body: Vec<String> = (1..=45).map(|n| format!("line {n}")).collect();
        std::fs::write(&log, body.join("\n")).unwrap();
        let mut out = String::new();
        for (what, expect, result) in [
            ("check", Expect::Pass, CheckResult::Exit(3)),
            ("precheck", Expect::Pass, CheckResult::Exit(1)),
            ("check", Expect::Fail, CheckResult::Exit(0)),
            ("ui check", Expect::Pass, CheckResult::TimedOut),
        ] {
            out.push_str(&check_feedback(
                &ws,
                40,
                what,
                "make e2e",
                expect,
                result,
                &log,
                "all green",
            ));
            out.push_str("\n=====\n");
        }
        crate::golden::check("check-feedback", &out);
    }

    #[test]
    fn signal_is_the_last_signal_line_of_the_text() {
        let text = "SIGNAL: changes_needed early\nwork\nSIGNAL: done all green\n";
        assert_eq!(parse_signal(text), (Signal::Done, "all green".into()));
        assert_eq!(parse_signal("SIGNAL: pass ok").0, Signal::Done);
        assert_eq!(parse_signal("SIGNAL: fail no").0, Signal::ChangesNeeded);
        assert_eq!(
            parse_signal("SIGNAL: changes_needed x").0,
            Signal::ChangesNeeded
        );
        assert_eq!(
            parse_signal("SIGNAL: blocked"),
            (Signal::Blocked, "".into())
        );
    }

    #[test]
    fn markdown_and_punctuation_around_the_signal_are_tolerated() {
        for t in [
            "**SIGNAL: done**",
            "SIGNAL: done.",
            "`SIGNAL: done`",
            "**SIGNAL:** done!",
        ] {
            assert_eq!(parse_signal(t).0, Signal::Done, "{t}");
        }
        assert_eq!(
            parse_signal("**SIGNAL: changes_needed** login breaks"),
            (Signal::ChangesNeeded, "login breaks".into())
        );
    }

    #[test]
    fn missing_or_malformed_signal_is_its_own_reason() {
        let (s, why) = parse_signal("done");
        assert_eq!(
            (s, why.as_str()),
            (Signal::Malformed, "no SIGNAL line in the final message")
        );
        assert_eq!(parse_signal("").0, Signal::Malformed);
        for t in [
            "SIGNAL: maybe ok",
            "> SIGNAL: done",
            "I wrote SIGNAL: done above",
        ] {
            let (s, why) = parse_signal(t);
            assert_eq!(s, Signal::Malformed, "{t}");
            assert!(why.starts_with("malformed signal"), "{why}");
        }
    }

    #[test]
    fn a_failure_is_mechanical_for_timeouts_and_denials_else_capability() {
        let fail = CheckResult::Exit(1);
        assert_eq!(
            cause_of_check(CheckResult::TimedOut, false),
            Cause::Mechanical("timeout")
        );
        assert_eq!(cause_of_check(fail, false), Cause::Capability);
        assert_eq!(
            cause_of_check(fail, true),
            Cause::Mechanical("permission denial")
        );
    }

    #[test]
    fn verdict_is_exit_code_against_expect() {
        use CheckResult::*;
        assert!(check_ok(Expect::Pass, Exit(0)));
        assert!(!check_ok(Expect::Pass, Exit(1)));
        assert!(check_ok(Expect::Fail, Exit(1)));
        assert!(!check_ok(Expect::Fail, Exit(0)));
        assert!(!check_ok(Expect::Fail, TimedOut));
    }
}
