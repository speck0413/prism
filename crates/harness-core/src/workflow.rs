//! Workflows: `.harness/workflows/<name>.toml`, a list of states a task moves through.

use crate::agents;
use crate::config::Config;
use crate::workspace::{check_name, Workspace};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;

pub const DEFAULT_MAX_ATTEMPTS: u32 = 2;
pub const DEFAULT_CHECK_TIMEOUT_SECS: u64 = 600;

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
    #[serde(default = "pass")]
    pub expect: Expect,
    pub on_fail: Option<String>,
    #[serde(default = "two")]
    pub max_attempts: u32,
    #[serde(default = "ten_minutes")]
    pub timeout: u64,
}

fn pass() -> Expect {
    Expect::Pass
}
fn two() -> u32 {
    DEFAULT_MAX_ATTEMPTS
}
fn ten_minutes() -> u64 {
    DEFAULT_CHECK_TIMEOUT_SECS
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Workflow {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(rename = "state")]
    pub states: Vec<State>,
}

impl Workflow {
    pub fn index(&self, id: &str) -> Option<usize> {
        self.states.iter().position(|s| s.id == id)
    }
}

/// Load and validate `<name>.toml` against the workspace's agents and `[checks]`. `ext_kinds`
/// are the state kinds extensions registered.
pub fn load(ws: &Workspace, name: &str, ext_kinds: &[String]) -> Result<Workflow> {
    check_name(name)?;
    let path = ws.workflows_dir().join(format!("{name}.toml"));
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("reading workflow {name} ({})", path.display()))?;
    let config = Config::load(ws)?;
    let known: Vec<String> = agents::list(ws)?.into_iter().map(|a| a.name).collect();
    parse(&text, &config.checks, &known, ext_kinds).with_context(|| path.display().to_string())
}

/// Like [`load`], for readers that only look at the states (the advisor): a state kind an
/// extension would register is accepted without the extension being loaded.
pub fn load_lenient(ws: &Workspace, name: &str) -> Result<Workflow> {
    check_name(name)?;
    let path = ws.workflows_dir().join(format!("{name}.toml"));
    let text = std::fs::read_to_string(&path)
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
        if let Some(target) = &s.on_fail {
            if !earlier.iter().any(|e| &e.id == target) {
                bail!("state {}: on_fail {target} is not an earlier state", s.id);
            }
        }
        for field in [&mut s.check, &mut s.precheck, &mut s.freeze] {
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
        parse(text, &checks(), &agents(), &["lint".to_string()])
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
        ] {
            let err = format!("{:#}", p(&text).unwrap_err());
            assert!(err.contains(why), "{why}: {err}");
        }
    }
}
