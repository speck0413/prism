//! The flow runner: walks a task through its workflow, one dispatch or check at a time.

use crate::agents::{self, Agent};
use crate::dispatch::{dispatch, Call};
use crate::engine::Meta;
use crate::ext::{Extensions, StepResult};
use crate::setup::Setup;
use crate::tasks::{self, Task, BLOCKED, DONE, TODO};
use crate::workflow::{self, Expect, Kind, State, Workflow};
use crate::workspace::Workspace;
use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::fs::File;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TAIL_LINES: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Signal {
    /// "I finished my step."
    Done,
    /// A reviewer wants changes; the task goes to `on_fail` with the note.
    ChangesNeeded,
    Blocked,
}

/// The last `SIGNAL: done|changes_needed|blocked <note>` line of the text; none at all counts as
/// blocked. The old words stay accepted: `pass` is done, `fail` is changes_needed.
pub fn parse_signal(text: &str) -> (Signal, String) {
    for line in text.lines().rev() {
        let Some(rest) = line.trim().strip_prefix("SIGNAL:") else {
            continue;
        };
        let rest = rest.trim();
        let (word, note) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let signal = match word {
            "done" | "pass" => Signal::Done,
            "changes_needed" | "fail" => Signal::ChangesNeeded,
            "blocked" => Signal::Blocked,
            _ => continue,
        };
        return (signal, note.trim().to_string());
    }
    (Signal::Blocked, "no SIGNAL line in the reply".into())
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

/// Run `sh -c cmd` in the workspace root, all output going to `log`.
pub fn run_check(ws: &Workspace, cmd: &str, log: &Path, timeout: Duration) -> Result<CheckResult> {
    std::fs::create_dir_all(log.parent().context("log path")?)?;
    let out = File::create(log).with_context(|| format!("creating {}", log.display()))?;
    let mut child = Command::new("sh")
        .args(["-c", cmd])
        .current_dir(&ws.root)
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out)
        .spawn()
        .context("starting sh")?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(CheckResult::Exit(status.code().unwrap_or(-1)));
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(CheckResult::TimedOut);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Done,
    Blocked { state: String, note: String },
    Waiting { state: String },
}

enum Step {
    Pass(String),
    Fail(String),
    Blocked(String),
}

struct Run<'a> {
    ws: &'a Workspace,
    setup: &'a Setup,
    wf: Workflow,
    agents: Vec<Agent>,
    task: Task,
}

/// Run one task from its current state until it is done, blocked or waiting for a human.
pub fn run_task(
    ws: &Workspace,
    setup: &Setup,
    id: u32,
    log: &mut dyn FnMut(&str),
) -> Result<Outcome> {
    let task = tasks::get(ws, id)?;
    let wf = workflow::load(ws, &task.workflow, &setup.ext.step_kinds())?;
    let start = match task.state.as_str() {
        DONE => return Ok(Outcome::Done),
        BLOCKED => {
            bail!("task {id} is blocked; fix the cause, then `harness task move {id} <state>`")
        }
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
    };
    run.walk(start, log)
}

impl Run<'_> {
    fn walk(&mut self, mut idx: usize, log: &mut dyn FnMut(&str)) -> Result<Outcome> {
        let mut attempts: HashMap<String, u32> = HashMap::new();
        let mut sessions: HashMap<String, String> = HashMap::new();
        let mut feedback = String::new();
        let mut note = String::new();
        loop {
            let st = self.wf.states[idx].clone();
            self.enter(&st.id, &note)?;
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
            log(&format!(
                "task {}: {} attempt {attempt}",
                self.task.id, st.id
            ));
            let step = self.attempt(&st, attempt, &feedback, &mut sessions)?;
            match step {
                Step::Pass(n) => {
                    log(&format!("task {}: {} passed", self.task.id, st.id));
                    feedback.clear();
                    note = n;
                    if idx + 1 == self.wf.states.len() {
                        move_task(self.ws, &self.setup.ext, self.task.id, DONE, &note)?;
                        return Ok(Outcome::Done);
                    }
                    idx += 1;
                }
                Step::Blocked(n) => return self.block(&st.id, n, log),
                Step::Fail(text) => {
                    log(&format!("task {}: {} failed", self.task.id, st.id));
                    if attempt >= st.max_attempts {
                        let why = format!("{} failed {attempt} times", st.id);
                        return self.block(&st.id, why, log);
                    }
                    if let Some(target) = &st.on_fail {
                        idx = self.wf.index(target).context("on_fail")?;
                    }
                    note = format!("{} failed", st.id);
                    feedback = text;
                }
            }
        }
    }

    fn enter(&mut self, state: &str, note: &str) -> Result<()> {
        if self.task.state != state {
            self.task = move_task(self.ws, &self.setup.ext, self.task.id, state, note)?;
        }
        Ok(())
    }

    fn block(&mut self, state: &str, note: String, log: &mut dyn FnMut(&str)) -> Result<Outcome> {
        move_task(self.ws, &self.setup.ext, self.task.id, BLOCKED, &note)?;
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
        let mut note = String::from("check passed");
        if let Kind::Ext(kind) = &st.kind {
            match self.setup.ext.run_step(kind, &self.task) {
                Ok(StepResult::Pass) => note = format!("{kind} passed"),
                Ok(StepResult::Fail) => return Ok(Step::Fail(format!("Step {kind} failed."))),
                Ok(StepResult::Blocked) => return Ok(Step::Blocked(format!("{kind} blocked"))),
                Err(e) => return Ok(Step::Blocked(format!("step {kind}: {e:#}"))),
            }
        }
        if st.kind == Kind::Agent {
            let name = st.agent.as_deref().unwrap_or_default();
            let agent = self
                .agents
                .iter()
                .find(|a| a.name == name)
                .with_context(|| format!("unknown agent {name}"))?;
            let call = Call {
                prompt: self.prompt(agent, st, feedback),
                agent: Some(agent.clone()),
                resume: sessions.get(&st.id).cloned(),
                meta: Meta {
                    task: Some(format!("{:04}", self.task.id)),
                    state: Some(st.id.clone()),
                    agent: Some(agent.name.clone()),
                },
                ..Call::default()
            };
            let out = dispatch(self.ws, self.setup, call)?;
            if !out.session_id.is_empty() {
                sessions.insert(st.id.clone(), out.session_id.clone());
            }
            if let Some(rule) = out.guard_tripped {
                return Ok(Step::Blocked(format!("guard tripped: {rule}")));
            }
            if let Some(e) = out.error {
                return Ok(Step::Blocked(format!("claude call failed: {e}")));
            }
            let (signal, n) = parse_signal(&out.text);
            match signal {
                Signal::Blocked => return Ok(Step::Blocked(n)),
                Signal::ChangesNeeded if st.check.is_none() => {
                    return Ok(Step::Fail(format!("The agent reported: {n}")))
                }
                // With a check, the exit code decides; the signal only carries the note.
                Signal::ChangesNeeded | Signal::Done => note = n,
            }
        }
        let Some(cmd) = &st.check else {
            return Ok(Step::Pass(note));
        };
        let log = self
            .ws
            .checks_dir()
            .join(format!("{:04}-{}-{attempt}.log", self.task.id, st.id));
        let result = run_check(self.ws, cmd, &log, Duration::from_secs(st.timeout))?;
        if check_ok(st.expect, result) {
            return Ok(Step::Pass(note));
        }
        Ok(Step::Fail(check_feedback(
            self.ws, cmd, st.expect, result, &log, &note,
        )))
    }

    fn prompt(&self, agent: &Agent, st: &State, feedback: &str) -> String {
        let t = &self.task;
        let mut p = format!(
            "{}\n\nTask {:04}: {}\n{}\n\nState: {}\n",
            agent.prompt, t.id, t.title, t.body, st.id
        );
        if !feedback.is_empty() {
            p.push_str(&format!("\nFeedback from the last attempt:\n{feedback}\n"));
        }
        p
    }
}

/// What an agent sees after a failed check: exit code, log path and the last lines. Nothing else.
fn check_feedback(
    ws: &Workspace,
    cmd: &str,
    expect: Expect,
    result: CheckResult,
    log: &Path,
    note: &str,
) -> String {
    let wanted = if expect == Expect::Pass {
        "0"
    } else {
        "non-zero"
    };
    let got = match result {
        CheckResult::Exit(c) => format!("exited {c}"),
        CheckResult::TimedOut => "timed out".to_string(),
    };
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n");
    let shown = log.strip_prefix(&ws.root).unwrap_or(log).display();
    format!(
        "Your note was: {note}\nCheck `{cmd}` {got} (expected exit {wanted}).\nFull output: {shown}\nLast {TAIL_LINES} lines:\n{tail}"
    )
}

/// Run every unfinished task in id order; stop at the first blocked or human-gated one.
pub fn run_all(ws: &Workspace, setup: &Setup, log: &mut dyn FnMut(&str)) -> Result<()> {
    for t in tasks::list(ws)? {
        if t.state == DONE {
            continue;
        }
        if t.state == BLOCKED {
            log(&format!("stopped: task {} is blocked", t.id));
            return Ok(());
        }
        if run_task(ws, setup, t.id, log)? != Outcome::Done {
            log(&format!("stopped at task {}", t.id));
            return Ok(());
        }
    }
    log("all tasks done");
    Ok(())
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
    let to = wf.states.get(i + 1).map_or(DONE, |s| s.id.as_str());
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

    #[test]
    fn signal_is_the_last_matching_line() {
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
    fn missing_or_malformed_signal_is_blocked() {
        assert_eq!(parse_signal("done").0, Signal::Blocked);
        assert_eq!(parse_signal("SIGNAL: maybe ok").0, Signal::Blocked);
        assert_eq!(parse_signal("").0, Signal::Blocked);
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
