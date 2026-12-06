//! One call for a workflow role: the agent file picks model, tools and backend.

use crate::agents::Agent;
use crate::backend::{preflight, Backend, TurnRequest};
use crate::engine::{self, Meta, TurnOutcome};
use crate::setup::{Overrides, Setup};
use crate::stream::Event;
use crate::thread::{self, Kind};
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
    /// A task's compaction setting (`compaction:` frontmatter, with the task named in the
    /// source); beats the agent's.
    pub compaction: Option<crate::compaction::Override>,
    /// What a task lists (`tools:`, `skills:`, `mcp:`); empty lists leave the call as the role
    /// has it. Tools narrow the role's tools, skills are inlined and servers attached up front.
    pub task_tools: Vec<String>,
    pub task_skills: Vec<String>,
    pub task_mcp: Vec<String>,
    /// A run-scope call offers no subagents: the workspace's are not offered to it.
    pub no_subagents: bool,
    /// The tasks a run-scope call works through: dispatches show on them.
    pub run_tasks: Vec<u32>,
    /// A lower turn limit for this call than `[guard] max_turns_per_call`.
    pub max_turns: Option<u64>,
    /// Tool calls the call may make before its first file edit.
    pub first_edit_tool_calls: Option<u64>,
    /// A lower wall-clock limit (minutes) for this call than `[guard] max_wall_minutes_per_call`.
    pub max_wall_minutes: Option<f64>,
    /// A lower spend limit for this call than `[guard] max_budget_usd_per_call`: what is left of
    /// the run's budget.
    pub max_budget_usd: Option<f64>,
    /// Folders (relative to the workspace) the call may not read: a blind task's.
    pub hide: Vec<String>,
    /// The routed effort (`low`, `medium`, `high`).
    pub effort: Option<String>,
}

/// The tools of a call: the role's, narrowed to the task's list. Never wider than the role's; an
/// empty result is an error.
pub fn narrow_tools(role: &[String], task: &[String]) -> Result<Vec<String>> {
    if task.is_empty() {
        return Ok(role.to_vec());
    }
    let tools: Vec<String> = role.iter().filter(|t| task.contains(t)).cloned().collect();
    if tools.is_empty() {
        bail!(
            "the task's tools ({}) share nothing with the role's ({}); a task can only narrow \
             the role's tools",
            task.join(","),
            role.join(",")
        );
    }
    Ok(tools)
}

/// Run the call to completion; the dispatch is recorded by the engine. A backend that lacks a
/// feature the workspace uses gets a warning on stderr; resuming on one that cannot is an error.
pub fn dispatch(ws: &Workspace, setup: &Setup, call: Call) -> Result<TurnOutcome> {
    let agent = call.agent.as_ref();
    let call_agent = agent.map(|a| a.name.clone());
    let model = call.model.or_else(|| agent.and_then(|a| a.model.clone()));
    let mut tools = agent.and_then(|a| a.tools.clone());
    if !call.task_tools.is_empty() {
        let role = tools
            .clone()
            .unwrap_or_else(|| setup.config.effective_tools(!setup.agents.is_empty()));
        tools = Some(narrow_tools(&role, &call.task_tools)?);
    }
    let scoped =
        !(call.task_tools.is_empty() && call.task_skills.is_empty() && call.task_mcp.is_empty());
    for server in &call.task_mcp {
        crate::context::server_exists(ws, server)?;
    }
    // A model of your own (`[models.<name>]`) brings its backend with it.
    let backend_name = agent.and_then(|a| a.backend.clone());
    let backend_name = Some(
        crate::backend::name_for(&setup.config, model.as_deref(), backend_name.as_deref())
            .to_string(),
    );
    let backend = setup.backend(backend_name.as_deref())?;
    let compaction = match (call.compaction, agent) {
        (Some(o), _) => Some(o),
        (None, Some(a)) => a
            .compaction
            .as_deref()
            .map(|c| crate::compaction::Override::parse(c, format!("agent {} frontmatter", a.name)))
            .transpose()?,
        (None, None) => None,
    };
    // The role's text is added here and nowhere else.
    let role_text = agent.map(|a| a.prompt.as_str()).unwrap_or_default();
    // Claude Code's own prompt: the role text rides in `--append-system-prompt` instead.
    let claude_code = setup.config.prompt.claude_code();
    // A resumed session already holds the role text, the skills and the thread hint: the prompt
    // carries only what is new.
    let resumed = call.resume.is_some();
    let role = if claude_code || resumed {
        ""
    } else {
        role_text
    };
    // The skills a task lists ride in the prompt, not left lazy.
    let mut skills = Vec::new();
    for skill in call.task_skills.iter().filter(|_| !resumed) {
        let name = format!("skill:{skill}");
        let text = crate::context::load(ws, &name)?;
        skills.push(crate::context::wrap(&name, &text));
    }
    // A task's call: owner notes not yet delivered ride in the prompt, and its thread is offered
    // as a lazy context item while the call lasts.
    let task_id = call
        .meta
        .task
        .as_deref()
        .and_then(|t| t.parse::<u32>().ok());
    let notes: Vec<String> = task_id
        .map(|id| thread::take_pending(ws, id))
        .unwrap_or_default()
        .iter()
        .map(|n| thread::owner_feedback(ws, &n.text))
        .collect();
    let hint = task_id.filter(|_| !resumed).map_or(String::new(), |id| {
        crate::templates::text(Some(ws), "thread-hint", &[("id", &format!("{id:04}"))])
    });
    let run_tasks = call.run_tasks.clone();
    let _dispatching: Vec<_> = if run_tasks.is_empty() {
        task_id
            .map(|id| thread::dispatching(ws, id))
            .into_iter()
            .collect()
    } else {
        run_tasks
            .iter()
            .map(|id| thread::dispatching(ws, *id))
            .collect()
    };
    let prompt = crate::templates::text(
        Some(ws),
        "dispatch",
        &[
            ("role", role),
            ("prompt", &call.prompt),
            ("skills", &skills.join("\n\n")),
            ("owner_notes", &notes.join("\n\n")),
            ("thread_hint", &hint),
        ],
    );
    // The role's core commands come first, then what the workflow state adds.
    let mut extra_allow = crate::profile::role_rules(ws, &setup.config, agent);
    extra_allow.extend(call.extra_allow.iter().cloned());
    let mut req = setup.turn(
        ws,
        &prompt,
        Overrides {
            model: model.as_deref(),
            tools: tools.as_deref(),
            extra_allow: &extra_allow,
            enabled_mcp: &call.task_mcp,
            resume: call.resume.as_deref(),
            meta: call.meta,
            backend: backend_name.as_deref(),
            compaction,
        },
    );
    // The dispatch record gets what the call really runs with.
    // Subagent definitions are dead weight for a task that did not keep the Agent tool.
    if !call.task_tools.is_empty() && !req.spec.tools.iter().any(|t| t == "Agent") {
        req.spec.agents.clear();
    }
    if claude_code {
        req.spec.meta.append_system = Some(role_text.to_string());
        // A task that lists tools keeps its own small tool set; the others get Claude Code's.
        req.spec.meta.own_tools = !call.task_tools.is_empty();
    }
    if call.no_subagents {
        req.spec.agents.clear();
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
        req.spec.guard.max_budget_usd_per_call = usd;
    }
    req.spec.effort = call.effort.clone().unwrap_or_default();
    if !call.hide.is_empty() {
        // Blindness is the sandbox's: without one there is nothing to keep the folder shut.
        if !setup.config.sandbox.enabled {
            bail!("a blind task needs the sandbox: set [sandbox] enabled = true");
        }
        for h in &call.hide {
            let abs = ws.root.join(h);
            req.spec.hide.push(abs.display().to_string());
            req.spec.deny.push(format!("Read(./{h}/**)"));
        }
    }
    req.spec.meta.tools = req.spec.tools.clone();
    req.spec.meta.skills = call.task_skills.clone();
    req.spec.meta.mcp = call.task_mcp.clone();
    req.spec.meta.scoped = scoped;
    preflight(backend.as_ref(), &req.spec)?;
    let result = run_with_mcp(ws, setup, backend.as_ref(), &req, |e| {
        if let Some(id) = task_id {
            thread_event(ws, id, call_agent.as_deref(), e);
        }
    });
    // A run that was asked to stop does not record the killed call as a failure.
    crate::stop::checkpoint();
    if let (Err(e), Some(id)) = (&result, task_id) {
        thread::record(
            ws,
            id,
            Kind::Error,
            call_agent.as_deref().unwrap_or("harness"),
            &format!("{e:#}"),
            serde_json::json!({}),
        );
    }
    result
}

/// The events of a task's call that belong in its thread.
fn thread_event(ws: &Workspace, id: u32, agent: Option<&str>, e: &Event) {
    let from = agent.unwrap_or("harness");
    match e {
        Event::Compacted {
            pre_tokens,
            post_tokens,
            trigger,
            ..
        } => thread::record(
            ws,
            id,
            Kind::Compaction,
            from,
            &crate::templates::message(
                Some(ws),
                "compacted",
                &[
                    ("pre", &pre_tokens.to_string()),
                    ("post", &post_tokens.to_string()),
                    ("trigger", &trigger.to_string()),
                ],
            ),
            serde_json::json!({ "pre_tokens": pre_tokens, "post_tokens": post_tokens }),
        ),
        Event::GuardTripped { rule, message } => thread::record(
            ws,
            id,
            Kind::Guard,
            from,
            message,
            serde_json::json!({ "rule": rule }),
        ),
        Event::Error { message } => {
            thread::record(ws, id, Kind::Error, from, message, serde_json::json!({}))
        }
        _ => {}
    }
}

/// Run a turn; when the agent asked for MCP servers (`harness ctx load mcp:<name>`) and ended its
/// turn, run one more turn that resumes the session with those servers attached. The returned
/// outcome has both turns' text and the last turn's result. A model the backend refuses for free
/// is marked unavailable; a family setting retries once with the fallback, a pinned one fails.
pub fn run_with_mcp(
    ws: &Workspace,
    setup: &Setup,
    backend: &dyn Backend,
    req: &TurnRequest,
    mut on_event: impl FnMut(&Event),
) -> Result<TurnOutcome> {
    let (req, first) = run_learning(setup, backend, req, &mut on_event)?;
    let Some(next) = setup.mcp_resume(ws, &req, &first.session_id) else {
        return Ok(first);
    };
    let (_, mut second) = run_learning(setup, backend, &next, &mut on_event)?;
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

#[cfg(test)]
mod tests {
    use super::narrow_tools;

    fn v(s: &str) -> Vec<String> {
        s.split(',')
            .filter(|x| !x.is_empty())
            .map(String::from)
            .collect()
    }

    #[test]
    fn narrowing_keeps_the_role_order_and_never_widens() {
        let role = v("Read,Edit,Write,Bash");
        assert_eq!(narrow_tools(&role, &v("")).unwrap(), role);
        assert_eq!(
            narrow_tools(&role, &v("Edit,Read,Glob")).unwrap(),
            v("Read,Edit")
        );
        assert!(narrow_tools(&role, &v("Glob")).is_err());
        assert!(narrow_tools(&[], &v("Read")).is_err());
    }
}
