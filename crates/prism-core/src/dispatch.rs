//! One call for an agent role: the agent file picks model, tools and backend.

use crate::agents::Agent;
use crate::backend::{preflight, Backend, TurnRequest};
use crate::engine::{self, Meta, TurnOutcome};
use crate::setup::{Overrides, Setup};
use crate::stream::Event;
use crate::workspace::Workspace;
use anyhow::{bail, Result};

#[derive(Default)]
pub struct Call {
    pub prompt: String,
    pub agent: Option<Agent>,
    /// Beats the agent's model.
    pub model: Option<String>,
    pub resume: Option<String>,
    pub extra_allow: Vec<String>,
    pub meta: Meta,
    /// A run offers no subagents: the workspace's are not offered to it.
    pub no_subagents: bool,
    /// A lower turn limit for this call than `[guard] max_turns_per_call`.
    pub max_turns: Option<u64>,
    /// Tool calls the call may make before its first file edit.
    pub first_edit_tool_calls: Option<u64>,
    /// A lower wall-clock limit (minutes) for this call than `[guard] max_wall_minutes_per_call`.
    pub max_wall_minutes: Option<f64>,
    /// The remaining run or daily budget shared by the call and its MCP continuation.
    pub max_budget_usd: Option<f64>,
    /// Folders (relative to the workspace) the call may not read: a blind run's.
    pub hide: Vec<String>,
    /// The routed effort (`low`, `medium`, `high`).
    pub effort: Option<String>,
}

/// Run the call to completion; the dispatch is recorded by the engine. A backend that lacks a
/// feature the workspace uses gets a warning on stderr; resuming on one that cannot is an error.
pub fn dispatch(ws: &Workspace, setup: &Setup, call: Call) -> Result<TurnOutcome> {
    let agent = call.agent.as_ref();
    let model = call.model.or_else(|| agent.and_then(|a| a.model.clone()));
    let tools = agent.and_then(|a| a.tools.clone());
    // A model of your own (`[models.<name>]`) brings its backend with it.
    let backend_name = agent.and_then(|a| a.backend.clone());
    let model = crate::autoroute::checked_chat_setting(&setup.config, model.as_deref())?;
    let compaction = match agent {
        Some(a) => a
            .compaction
            .as_deref()
            .map(|c| crate::compaction::Override::parse(c, format!("agent {} frontmatter", a.name)))
            .transpose()?,
        None => None,
    };
    // The role's text is added here and nowhere else.
    let role_text = agent.map(|a| a.prompt.as_str()).unwrap_or_default();
    // Claude Code's own prompt: the role text rides in `--append-system-prompt` instead.
    let claude_code = setup.config.prompt.claude_code();
    // A resumed session already holds the role text: the prompt carries only what is new.
    let resumed = call.resume.is_some();
    let role = if claude_code || resumed {
        ""
    } else {
        role_text
    };
    let prompt = crate::templates::text(
        Some(ws),
        "dispatch",
        &[("role", role), ("prompt", &call.prompt)],
    );
    // The role's core commands come first.
    let mut extra_allow = crate::profile::role_rules(ws, &setup.config, agent);
    extra_allow.extend(call.extra_allow.iter().cloned());
    let mut req = setup.turn(
        ws,
        &prompt,
        Overrides {
            model: Some(&model),
            tools: tools.as_deref(),
            extra_allow: &extra_allow,
            resume: call.resume.as_deref(),
            meta: call.meta,
            backend: backend_name.as_deref(),
            compaction,
            ..Overrides::default()
        },
    );
    if claude_code {
        // The role text first, then the context the turn already carries (rules, manifest, cwd).
        let context = req.spec.meta.append_system.take().unwrap_or_default();
        let both: Vec<&str> = [role_text.trim(), context.trim()]
            .into_iter()
            .filter(|t| !t.is_empty())
            .collect();
        req.spec.meta.append_system = Some(both.join("\n\n"));
    }
    if call.no_subagents {
        req.spec.agents.clear();
        // The system prompt was rendered with the workspace's subagents: render it again
        // without their rules and the Agent tool line, which this call cannot use.
        if !setup.agents.is_empty() {
            req.spec.system_prompt = crate::prompt::render_workspace(ws, &setup.config, false)?;
        }
    }
    if let Some(n) = call.max_turns {
        req.spec.guard.max_turns_per_call = n;
    }
    if let Some(n) = call.first_edit_tool_calls {
        req.spec.guard.first_edit_tool_calls = n;
    }
    if let Some(m) = call.max_wall_minutes {
        let g = &mut req.spec.guard;
        g.max_wall_minutes_per_call = if g.max_wall_minutes_per_call > 0.0 {
            g.max_wall_minutes_per_call.min(m)
        } else {
            m
        };
    }
    if let Some(usd) = call.max_budget_usd {
        limit_budget(&mut req, usd);
    }
    req.spec.effort = call.effort.clone().unwrap_or_default();
    if !call.hide.is_empty() {
        // Blindness is the sandbox's: without one there is nothing to keep the folder shut.
        if !setup.config.sandbox.enabled {
            bail!("a blind run needs the sandbox: set [sandbox] enabled = true");
        }
        for h in &call.hide {
            let abs = ws.root.join(h);
            req.spec.hide.push(abs.display().to_string());
            req.spec.deny.push(format!("Read(./{h}/**)"));
        }
    }
    // The dispatch record gets what the call really runs with.
    req.spec.meta.tools = req.spec.tools.clone();
    let backend = setup.backend(Some(&req.spec.backend))?;
    preflight(backend.as_ref(), &req.spec)?;
    let result = run_budgeted(
        ws,
        setup,
        backend.as_ref(),
        &req,
        call.max_budget_usd,
        // A build card tells its own writes from the person's by the agent's tool calls.
        |e| crate::gitguard::observe(&ws.root, e),
    );
    crate::gitguard::settle(&ws.root);
    // A run that was asked to stop does not record the killed call as a failure.
    crate::stop::checkpoint();
    result
}

/// Run a turn; when the agent asked for MCP servers (`prism ctx load mcp:<name>`) and ended its
/// turn, run one more turn that resumes the session with those servers attached. The returned
/// outcome has both turns' text and the last turn's result. A model the backend refuses for free
/// is marked unavailable; a family setting retries once with the fallback, a pinned one fails.
pub fn run_with_mcp(
    ws: &Workspace,
    setup: &Setup,
    backend: &dyn Backend,
    req: &TurnRequest,
    on_event: impl FnMut(&Event),
) -> Result<TurnOutcome> {
    run_budgeted(ws, setup, backend, req, None, on_event)
}

fn limit_budget(req: &mut TurnRequest, left: f64) {
    let limit = &mut req.spec.guard.max_budget_usd_per_call;
    if *limit <= 0.0 || left < *limit {
        *limit = left;
    }
}

fn run_budgeted(
    ws: &Workspace,
    setup: &Setup,
    backend: &dyn Backend,
    req: &TurnRequest,
    budget: Option<f64>,
    mut on_event: impl FnMut(&Event),
) -> Result<TurnOutcome> {
    let (req, mut first) = run_learning(setup, backend, req, &mut on_event)?;
    if first.guard_tripped.is_some() {
        return Ok(first);
    }
    let Some(mut next) = setup.mcp_resume(ws, &req, &first.session_id) else {
        return Ok(first);
    };
    if let Some(total) = budget {
        let left = total - first.cost_usd();
        // Zero disables the backend guard, so stop here instead.
        if left <= 0.0 {
            first.guard_tripped = Some(crate::guard::MAX_BUDGET.into());
            return Ok(first);
        }
        limit_budget(&mut next, left);
    }
    let mut second = match run_learning(setup, backend, &next, &mut on_event) {
        Ok((_, out)) => out,
        Err(e) => TurnOutcome {
            error: Some(format!("{e:#}")),
            ..TurnOutcome::default()
        },
    };
    second.prior_cost_usd = first.cost_usd();
    second.text = format!("{}\n{}", first.text, second.text);
    if second.rate_limit.is_none() {
        second.rate_limit = first.rate_limit;
    }
    Ok(second)
}

/// One turn plus what it teaches about the model's availability; returns the request that
/// finally ran (the fallback when the model was refused).
fn run_learning(
    setup: &Setup,
    backend: &dyn Backend,
    req: &TurnRequest,
    on_event: &mut impl FnMut(&Event),
) -> Result<(TurnRequest, TurnOutcome)> {
    let out = engine::run_turn(backend, req, &mut *on_event)?;
    if !backend.model_rejected(&out) {
        note_available(&req.spec.model, &out);
        return Ok((req.clone(), out));
    }
    let Some(retry) = setup.fallback(backend, req) else {
        bail!(
            "model {} was refused (unrecognized or not available to this account) and is {}; \
             no substitute is chosen",
            req.spec.model,
            if req.spec.family.is_some() {
                "a family with no other available model"
            } else {
                "pinned"
            }
        );
    };
    let again = engine::run_turn(backend, &retry, &mut *on_event)?;
    if backend.model_rejected(&again) {
        crate::catalogue::mark(&retry.spec.model, false);
        bail!("model {} was refused too; giving up", retry.spec.model);
    }
    note_available(&retry.spec.model, &again);
    Ok((retry, again))
}

fn note_available(model: &str, out: &TurnOutcome) {
    if out.done.is_some() && crate::catalogue::availability(model) != Some(true) {
        crate::catalogue::mark(model, true);
    }
}
