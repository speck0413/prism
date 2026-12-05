//! One call for a workflow role: the agent file picks model, tools and backend.

use crate::agents::Agent;
use crate::backend::{preflight, Backend, TurnRequest};
use crate::engine::{self, Meta, TurnOutcome};
use crate::setup::{Overrides, Setup};
use crate::stream::Event;
use crate::workspace::Workspace;
use anyhow::Result;

#[derive(Default)]
pub struct Call {
    pub prompt: String,
    pub agent: Option<Agent>,
    /// Beats the agent's model.
    pub model: Option<String>,
    pub resume: Option<String>,
    pub extra_allow: Vec<String>,
    pub meta: Meta,
}

/// Run the call to completion; the dispatch is recorded by the engine. A backend that lacks a
/// feature the workspace uses gets a warning on stderr; resuming on one that cannot is an error.
pub fn dispatch(ws: &Workspace, setup: &Setup, call: Call) -> Result<TurnOutcome> {
    let agent = call.agent.as_ref();
    let model = call.model.or_else(|| agent.and_then(|a| a.model.clone()));
    let tools = agent.and_then(|a| a.tools.clone());
    let backend_name = agent.and_then(|a| a.backend.clone());
    let backend = setup.backend(backend_name.as_deref())?;
    let req = setup.turn(
        ws,
        &call.prompt,
        Overrides {
            model: model.as_deref(),
            tools: tools.as_deref(),
            extra_allow: &call.extra_allow,
            enabled_mcp: &[],
            resume: call.resume.as_deref(),
            meta: call.meta,
            backend: backend_name.as_deref(),
        },
    );
    preflight(backend.as_ref(), &req.spec)?;
    run_with_mcp(ws, setup, backend.as_ref(), &req, |_| {})
}

/// Run a turn; when the agent asked for MCP servers (`harness ctx load mcp:<name>`) and ended its
/// turn, run one more turn that resumes the session with those servers attached. The returned
/// outcome has both turns' text and the last turn's result.
pub fn run_with_mcp(
    ws: &Workspace,
    setup: &Setup,
    backend: &dyn Backend,
    req: &TurnRequest,
    mut on_event: impl FnMut(&Event),
) -> Result<TurnOutcome> {
    let first = engine::run_turn(backend, req, &mut on_event)?;
    let Some(next) = setup.mcp_resume(ws, req, &first.session_id) else {
        return Ok(first);
    };
    let mut second = engine::run_turn(backend, &next, on_event)?;
    second.text = format!("{}\n{}", first.text, second.text);
    Ok(second)
}
