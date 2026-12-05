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
}

/// Run the call to completion; the dispatch is recorded by the engine. A backend that lacks a
/// feature the workspace uses gets a warning on stderr; resuming on one that cannot is an error.
pub fn dispatch(ws: &Workspace, setup: &Setup, call: Call) -> Result<TurnOutcome> {
    let agent = call.agent.as_ref();
    let call_agent = agent.map(|a| a.name.clone());
    let model = call.model.or_else(|| agent.and_then(|a| a.model.clone()));
    let tools = agent.and_then(|a| a.tools.clone());
    let backend_name = agent.and_then(|a| a.backend.clone());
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
    let mut prompt = match agent {
        Some(a) if !a.prompt.is_empty() => format!("{}\n\n{}", a.prompt, call.prompt),
        _ => call.prompt.clone(),
    };
    // A task's call: owner notes not yet delivered ride in the prompt, and its thread is offered
    // as a lazy context item while the call lasts.
    let task_id = call
        .meta
        .task
        .as_deref()
        .and_then(|t| t.parse::<u32>().ok());
    let _dispatching = task_id.map(|id| {
        for n in thread::take_pending(ws, id) {
            prompt.push_str(&format!("\n\nOwner feedback: {}", n.text));
        }
        prompt.push_str(&format!(
            "\n\nThe task's thread (checks, signals, owner notes): `harness ctx load thread:{id:04}`\n"
        ));
        thread::dispatching(ws, id)
    });
    let req = setup.turn(
        ws,
        &prompt,
        Overrides {
            model: model.as_deref(),
            tools: tools.as_deref(),
            extra_allow: &call.extra_allow,
            enabled_mcp: &[],
            resume: call.resume.as_deref(),
            meta: call.meta,
            backend: backend_name.as_deref(),
            compaction,
        },
    );
    preflight(backend.as_ref(), &req.spec)?;
    let result = run_with_mcp(ws, setup, backend.as_ref(), &req, |e| {
        if let Some(id) = task_id {
            thread_event(ws, id, call_agent.as_deref(), e);
        }
    });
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
            &format!("context compacted: {pre_tokens} -> {post_tokens} tokens ({trigger})"),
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
