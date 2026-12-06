//! Workflows: `.harness/workflows/<name>.toml`, a list of states a task moves through.

use crate::agents;
use crate::config::{Config, FlowConfig};
use crate::workspace::{check_name, Workspace};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;

/// A state that did not set `max_attempts` / `timeout`: replaced by `[flow]` defaults on load.
const UNSET_ATTEMPTS: u32 = u32::MAX;
const UNSET_TIMEOUT: u64 = u64::MAX;

/// What a state does. `Ext` is a kind an extension registered (`h.step`).
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Agent,
    Command,
    Human,
    Ext(String),
}

impl<'de> Deserialize<'de> for Kind {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(d)?.as_str() {
            "agent" => Self::Agent,
            "command" => Self::Command,
            "human" => Self::Human,
            other => Self::Ext(other.to_string()),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Expect {
    Pass,
    Fail,
}

/// Which session a state's agent starts in.
#[derive(Debug, Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Session {
    /// A new session (a retry of the same state still resumes that state's own session).
    #[default]
    Fresh,
    /// Resume the previous state's session instead of starting a new one.
    Continue,
}

/// How often a state runs.
#[derive(Debug, Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Once per task.
    #[default]
    Task,
    /// Once per review group (a milestone, or the tasks sharing a `review_group`), after every
    /// task of the group is done. Such states come last in the file.
    Milestone,
    /// Once for the whole run: one long agent session works through every open task of the
    /// workflow (the orchestrated, lead and single flows). Such a state is the only one.
    Run,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct State {
    pub id: String,
    pub kind: Kind,
    pub agent: Option<String>,
    /// Shell command with `{{checks.x}}` already filled in.
    pub check: Option<String>,
    /// Shell command that must exit 0 before `check` means anything (for example "list the
    /// tests", so a missing runner is not taken for a valid red).
    pub precheck: Option<String>,
    /// Space-separated globs of files to hash once this state passes (the tests written in red).
    pub freeze: Option<String>,
    /// The frozen files must be unchanged after this state's agent ran.
    #[serde(default)]
    pub frozen: bool,
    /// A `changes_needed` signal fails the state even when its check passes (a reviewer's say).
    #[serde(default)]
    pub signal_fails: bool,
    #[serde(default)]
    pub session: Session,
    #[serde(default)]
    pub scope: Scope,
    /// An extra check for tasks marked `ui: true`; it must pass after `check`. With a
    /// `{{checks.x}}` that the workspace does not define, the gate is simply off.
    pub ui_check: Option<String>,
    #[serde(default = "pass")]
    pub expect: Expect,
    pub on_fail: Option<String>,
    #[serde(default = "unset_attempts")]
    pub max_attempts: u32,
    #[serde(default = "unset_timeout")]
    pub timeout: u64,
}

fn pass() -> Expect {
    Expect::Pass
}
fn unset_attempts() -> u32 {
    UNSET_ATTEMPTS
}
fn unset_timeout() -> u64 {
    UNSET_TIMEOUT
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Workflow {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// False for flows that need no planner: `harness plan` makes one task from the request.
    #[serde(default = "yes")]
    pub planner: bool,
    #[serde(rename = "state")]
    pub states: Vec<State>,
}

fn yes() -> bool {
    true
}

impl Workflow {
    pub fn index(&self, id: &str) -> Option<usize> {
        self.states.iter().position(|s| s.id == id)
    }

    /// How many states each task walks (the milestone-scoped ones come after them).
    pub fn task_len(&self) -> usize {
        self.states
            .iter()
            .position(|s| s.scope == Scope::Milestone)
            .unwrap_or(self.states.len())
    }

    /// The state that reviews a group of tasks, when the workflow has one.
    pub fn group_state(&self) -> Option<&State> {
        self.states.iter().find(|s| s.scope == Scope::Milestone)
    }
}

/// Load and validate `<name>.toml` against the workspace's agents and `[checks]`. `ext_kinds`
/// are the state kinds extensions registered.
pub fn load(ws: &Workspace, name: &str, ext_kinds: &[String]) -> Result<Workflow> {
    check_name(name)?;
    let path = ws.workflows_dir().join(format!("{name}.toml"));
    let text = crate::text::read(&path)
        .with_context(|| format!("reading workflow {name} ({})", path.display()))?;
    let config = Config::load(ws)?;
    let known: Vec<String> = agents::list(ws)?.into_iter().map(|a| a.name).collect();
    parse(&text, &config.checks, &config.flow, &known, ext_kinds)
        .with_context(|| path.display().to_string())
}

/// Like [`load`], for readers that only look at the states (the advisor): a state kind an
/// extension would register is accepted without the extension being loaded.
pub fn load_lenient(ws: &Workspace, name: &str) -> Result<Workflow> {
    check_name(name)?;
    let path = ws.workflows_dir().join(format!("{name}.toml"));
    let text = crate::text::read(&path)
        .with_context(|| format!("reading workflow {name} ({})", path.display()))?;
    let kinds: Vec<String> = toml::from_str::<Workflow>(&text)
        .map(|w| {
            w.states
                .into_iter()
                .filter_map(|s| match s.kind {
                    Kind::Ext(k) => Some(k),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    load(ws, name, &kinds)
}

pub fn parse(
    text: &str,
    checks: &BTreeMap<String, String>,
    flow: &FlowConfig,
    agents: &[String],
    ext_kinds: &[String],
) -> Result<Workflow> {
    let mut wf: Workflow = toml::from_str(text).context("invalid workflow")?;
    if wf.states.is_empty() {
        bail!("workflow has no states");
    }
    for i in 0..wf.states.len() {
        let (earlier, rest) = wf.states.split_at_mut(i);
        let s = &mut rest[0];
        if earlier.iter().any(|e| e.id == s.id) {
            bail!("duplicate state {}", s.id);
        }
        if s.max_attempts == UNSET_ATTEMPTS {
            s.max_attempts = flow.default_max_attempts;
        }
        if s.timeout == UNSET_TIMEOUT {
            s.timeout = flow.default_check_timeout_secs;
        }
        if s.max_attempts == 0 {
            bail!("state {}: max_attempts must be at least 1", s.id);
        }
        match (&s.kind, &s.agent, &s.check) {
            (Kind::Ext(k), _, _) if !ext_kinds.contains(k) => bail!(
                "state {}: unknown kind {k:?}; use agent, command, human or a kind an extension registered",
                s.id
            ),
            (Kind::Agent, None, _) => bail!("state {}: agent state needs `agent`", s.id),
            (Kind::Agent, Some(a), _) if !agents.contains(a) => {
                bail!("state {}: unknown agent file {a}", s.id)
            }
            (Kind::Command, _, None) => bail!("state {}: command state needs `check`", s.id),
            _ => {}
        }
        if s.session == Session::Continue {
            let ok = earlier.last().is_some_and(|p| {
                p.kind == Kind::Agent && p.scope == Scope::Task && s.kind == Kind::Agent
            });
            if !ok || s.scope != Scope::Task {
                bail!(
                    "state {}: session = \"continue\" needs an agent state right after another agent state",
                    s.id
                );
            }
        }
        if s.scope == Scope::Run
            && (s.kind != Kind::Agent || s.on_fail.is_some() || !earlier.is_empty())
        {
            bail!(
                "state {}: a run state is an agent state with no on_fail, and the workflow's only state",
                s.id
            );
        }
        if s.scope == Scope::Milestone {
            if !matches!(s.kind, Kind::Agent | Kind::Command)
                || s.on_fail.is_some()
                || s.frozen
                || s.freeze.is_some()
            {
                bail!(
                    "state {}: a milestone state is an agent or command state with no on_fail, freeze or frozen",
                    s.id
                );
            }
        } else if earlier.iter().any(|e| e.scope == Scope::Run) {
            bail!("state {}: a run state is the workflow's only state", s.id);
        } else if earlier.iter().any(|e| e.scope == Scope::Milestone) {
            bail!(
                "state {}: a task state cannot follow a milestone state",
                s.id
            );
        }
        if let Some(target) = &s.on_fail {
            if !earlier.iter().any(|e| &e.id == target) {
                bail!("state {}: on_fail {target} is not an earlier state", s.id);
            }
        }
        if s.ui_check.as_deref().map(str::trim) == Some("{{checks.ui}}")
            && !checks.contains_key("ui")
        {
            s.ui_check = None;
        }
        for field in [
            &mut s.check,
            &mut s.precheck,
            &mut s.freeze,
            &mut s.ui_check,
        ] {
            if let Some(text) = field {
                *field = Some(fill(text, checks).with_context(|| format!("state {}", s.id))?);
            }
        }
    }
    Ok(wf)
}

/// Replace each `{{checks.key}}` with the configured command.
fn fill(text: &str, checks: &BTreeMap<String, String>) -> Result<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let end = rest[start..].find("}}").context("unclosed {{")? + start;
        let key = rest[start + 2..end].trim();
        let name = key
            .strip_prefix("checks.")
            .with_context(|| format!("unknown template {{{{{key}}}}}"))?;
        out.push_str(
            checks
                .get(name)
                .with_context(|| format!("no [checks] entry named {name}"))?,
        );
        rest = &rest[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checks() -> BTreeMap<String, String> {
        BTreeMap::from([("e2e".to_string(), "make e2e".to_string())])
    }
    fn agents() -> Vec<String> {
        vec!["a".into()]
    }
    fn p(text: &str) -> Result<Workflow> {
        parse(
            text,
            &checks(),
            &FlowConfig::default(),
            &agents(),
            &["lint".to_string()],
        )
    }

    #[test]
    fn a_run_state_is_the_only_state_and_a_planner_is_on_unless_turned_off() {
        let run = "name='w'\n[[state]]\nid='x'\nkind='agent'\nagent='a'\nscope='run'\n";
        let wf = p(run).unwrap();
        assert!(wf.planner);
        assert_eq!(wf.states[0].scope, Scope::Run);
        assert!(!p(&format!("planner=false\n{run}")).unwrap().planner);
        let two = format!("{run}[[state]]\nid='y'\nkind='agent'\nagent='a'\n");
        assert!(p(&two).is_err());
        assert!(
            p("name='w'\n[[state]]\nid='x'\nkind='command'\ncheck='c'\nscope='run'\n").is_err()
        );
    }

    #[test]
    fn defaults_and_templates() {
        let wf =
            p("name='w'\n[[state]]\nid='x'\nkind='agent'\nagent='a'\ncheck='{{checks.e2e}} -v'\n")
                .unwrap();
        let s = &wf.states[0];
        assert_eq!(s.check.as_deref(), Some("make e2e -v"));
        assert_eq!(
            (s.expect, s.max_attempts, s.timeout),
            (Expect::Pass, 2, 600)
        );
    }

    #[test]
    fn session_continue_scope_and_ui_check_parse() {
        let wf = p("name='w'\n[[state]]\nid='a'\nkind='agent'\nagent='a'\n\
             [[state]]\nid='b'\nkind='agent'\nagent='a'\nsession='continue'\nui_check='{{checks.ui}}'\n\
             [[state]]\nid='r'\nkind='agent'\nagent='a'\nscope='milestone'\n")
        .unwrap();
        assert_eq!(wf.states[0].session, Session::Fresh);
        assert_eq!(wf.states[1].session, Session::Continue);
        assert_eq!(
            wf.states[1].ui_check, None,
            "no [checks] ui: the gate is off"
        );
        assert_eq!(
            (wf.task_len(), wf.group_state().unwrap().id.as_str()),
            (2, "r")
        );
        let mut c = checks();
        c.insert("ui".into(), "harness ui-check".into());
        let wf = parse(
            "name='w'\n[[state]]\nid='a'\nkind='agent'\nagent='a'\nui_check='{{checks.ui}}'\n",
            &c,
            &FlowConfig::default(),
            &agents(),
            &[],
        )
        .unwrap();
        assert_eq!(wf.states[0].ui_check.as_deref(), Some("harness ui-check"));
    }

    #[test]
    fn extension_kinds_are_valid_only_when_registered() {
        let ok = p("name='w'\n[[state]]\nid='x'\nkind='lint'\n").unwrap();
        assert_eq!(ok.states[0].kind, Kind::Ext("lint".into()));
        assert!(p("name='w'\n[[state]]\nid='x'\nkind='other'\n").is_err());
    }

    #[test]
    fn rejects_bad_workflows() {
        let head = "name='w'\n[[state]]\nid='x'\nkind='agent'\nagent='a'\n";
        for (text, why) in [
            (
                "name='w'\n[[state]]\nid='x'\nkind='robot'\n".to_string(),
                "robot",
            ),
            (
                "name='w'\n[[state]]\nid='x'\nkind='agent'\nagent='zz'\n".into(),
                "unknown agent",
            ),
            (format!("{head}on_fail='x'\n"), "on_fail"),
            (
                format!("{head}[[state]]\nid='y'\nkind='human'\non_fail='z'\n"),
                "on_fail",
            ),
            (format!("{head}check='{{{{checks.nope}}}}'\n"), "[checks]"),
            (
                format!("{head}[[state]]\nid='x'\nkind='human'\n"),
                "duplicate",
            ),
            (
                format!("{head}[[state]]\nid='c'\nkind='command'\n"),
                "check",
            ),
            (
                "name='w'\n[[state]]\nid='x'\nkind='agent'\nagent='a'\nsession='continue'\n".into(),
                "continue",
            ),
            (
                format!("{head}[[state]]\nid='h'\nkind='human'\n[[state]]\nid='y'\nkind='agent'\nagent='a'\nsession='continue'\n"),
                "continue",
            ),
            (
                format!("{head}[[state]]\nid='m'\nkind='agent'\nagent='a'\nscope='milestone'\non_fail='x'\n"),
                "milestone",
            ),
            (
                format!("{head}[[state]]\nid='m'\nkind='agent'\nagent='a'\nscope='milestone'\n[[state]]\nid='z'\nkind='agent'\nagent='a'\n"),
                "follow a milestone",
            ),
        ] {
            let err = format!("{:#}", p(&text).unwrap_err());
            assert!(err.contains(why), "{why}: {err}");
        }
    }
}
