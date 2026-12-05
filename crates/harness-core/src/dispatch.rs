//! One Claude call for a workflow role: the agent file picks model and tools.

use crate::agents::Agent;
use crate::claude::{self, Setup};
use crate::engine::{self, Meta, TurnOutcome, TurnRequest};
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

/// Run the call to completion; the dispatch is recorded by the engine.
pub fn dispatch(ws: &Workspace, setup: &Setup, call: Call) -> Result<TurnOutcome> {
    let agent = call.agent.as_ref();
    let model = call.model.or_else(|| agent.and_then(|a| a.model.clone()));
    let tools = agent.and_then(|a| a.tools.clone());
    let argv = setup.argv_with(
        &call.prompt,
        call.resume.as_deref(),
        model.as_deref(),
        tools.as_deref(),
        &call.extra_allow,
    );
    let req = TurnRequest {
        ws: ws.clone(),
        binary: claude::binary(),
        argv,
        model: setup.model(model.as_deref()),
        meta: call.meta,
    };
    engine::run_turn(req, |_| {})
}
