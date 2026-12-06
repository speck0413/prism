//! `harness plan`: the planner agent splits a request into tasks. The command line and both
//! front ends (Code mode, "Make this a task") call this one function.

use crate::agents;
use crate::dispatch::{dispatch, Call};
use crate::engine::Meta;
use crate::setup::Setup;
use crate::tasks::{self, Task};
use crate::workspace::Workspace;
use anyhow::{bail, Context, Result};

/// What a planning call left behind.
#[derive(Debug, Clone)]
pub struct Planned {
    /// The planner's closing message.
    pub text: String,
    /// The tasks it added.
    pub added: Vec<Task>,
}

/// The tiers the planner can force, besides `auto`.
pub const TIERS: [&str; 4] = ["auto", "quick", "standard", "full"];

/// The tier a plan uses: an explicit choice (a flag, one request's override) wins over `[flow]
/// tier`; anything unknown counts as `auto`.
pub fn tier(config: &crate::config::Config, chosen: Option<&str>) -> String {
    let t = chosen
        .unwrap_or(&config.flow.tier)
        .trim()
        .to_ascii_lowercase();
    if TIERS.contains(&t.as_str()) {
        t
    } else {
        "auto".into()
    }
}

/// Keep the request in `.harness/brief.md` so every role can read it by path (the tasks only
/// carry what the planner chose to write). A later plan adds its request below the earlier ones.
fn save_brief(ws: &Workspace, request: &str) -> Result<()> {
    let path = ws.brief_path();
    let old = crate::text::read(&path).unwrap_or_default();
    if old.contains(request.trim()) {
        return Ok(());
    }
    let text = if old.trim().is_empty() {
        format!("{}\n", request.trim())
    } else {
        format!("{}\n\n---\n\n{}\n", old.trim_end(), request.trim())
    };
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))
}

/// Run the planner on `request`. `flow` is `auto` (the planner picks each task's tier) or a
/// workflow name that is forced on every task it adds.
pub fn plan(ws: &Workspace, setup: &Setup, request: &str, flow: &str) -> Result<Planned> {
    if flow != "auto" && !ws.workflows_dir().join(format!("{flow}.toml")).is_file() {
        bail!("no workflow {flow}: run `harness init` to add the tiers");
    }
    save_brief(ws, request)?;
    let before = tasks::list(ws)?.last().map_or(0, |t| t.id);
    // `init` may have run in a folder with nothing in it: look again while the UI kind is none.
    let detected = crate::design::redetect(ws, request)?;
    let planner = agents::list(ws)?
        .into_iter()
        .find(|a| a.name == "planner")
        .context("no .harness/agents/planner.md; run `harness init`")?;
    let call = Call {
        prompt: crate::templates::text(
            Some(ws),
            "plan-request",
            &[
                ("request", request),
                ("flow", if flow == "auto" { "" } else { flow }),
            ],
        ),
        meta: Meta {
            agent: Some(planner.name.clone()),
            ..Meta::default()
        },
        agent: Some(planner),
        ..Call::default()
    };
    let out = dispatch(ws, setup, call)?;
    if let Some(e) = out.error {
        bail!(e);
    }
    let added: Vec<Task> = tasks::list(ws)?
        .into_iter()
        .filter(|t| t.id > before)
        .collect();
    if let (Some((from, to)), Some(first)) = (&detected, added.first()) {
        crate::design::record_change(ws, first.id, from, to, "detected at plan time");
    }
    if flow != "auto" {
        for t in &added {
            tasks::set_workflow(ws, t.id, flow)?;
        }
    }
    Ok(Planned {
        text: out.text,
        added,
    })
}
