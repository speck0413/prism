//! Workspace state shared by every call: config, rendered system prompt, subagents, MCP.

use crate::agents::{self, Agent};
use crate::backend::{self, Backend, CallSpec, SessionRequest, TurnRequest};
use crate::config::Config;
use crate::engine::Meta;
use crate::ext::{self, Extensions, Turn};
use crate::mcp;
use crate::prompt;
use crate::workspace::Workspace;
use anyhow::Result;
use std::path::PathBuf;
use std::sync::Arc;

/// Workspace state needed to build a call.
pub struct Setup {
    pub config: Config,
    pub system_prompt: String,
    pub agents: Vec<Agent>,
    /// Set only when `mcp.json` has at least one server.
    pub mcp_config: Option<PathBuf>,
    pub ext: Extensions,
}

/// Per-call overrides on top of the workspace defaults.
#[derive(Default)]
pub struct Overrides<'a> {
    pub model: Option<&'a str>,
    pub tools: Option<&'a [String]>,
    pub extra_allow: &'a [String],
    pub resume: Option<&'a str>,
    pub meta: Meta,
    /// Beats `backend` in `harness.toml`.
    pub backend: Option<&'a str>,
}

impl Setup {
    /// Read config, agents, MCP and the rendered system prompt from the workspace.
    pub fn load(ws: &Workspace) -> Result<Self> {
        let config = Config::load(ws)?;
        let agents: Vec<Agent> = agents::list(ws)?
            .into_iter()
            .filter(|a| a.subagent)
            .collect();
        let system_prompt = prompt::render_workspace(ws, &config, !agents.is_empty())?;
        let mcp_config = (!mcp::list(ws)?.is_empty()).then(|| ws.mcp_path());
        let (ext, errors) = Extensions::load(ws);
        for e in errors {
            eprintln!("warning: {e}; skipped");
        }
        Ok(Self {
            config,
            system_prompt,
            agents,
            mcp_config,
            ext,
        })
    }

    /// The model for a call: the override if given, else the configured one.
    pub fn model(&self, model: Option<&str>) -> String {
        model.unwrap_or(&self.config.model).to_string()
    }

    /// The backend name for a call: the override, else `backend` in the config.
    pub fn backend_name<'a>(&'a self, over: Option<&'a str>) -> &'a str {
        over.unwrap_or(&self.config.backend)
    }

    /// The backend for a call.
    pub fn backend(&self, name: Option<&str>) -> Result<Arc<dyn Backend>> {
        backend::resolve(&self.config, self.backend_name(name))
    }

    /// Everything a backend needs for one call.
    pub fn spec(&self, ws: &Workspace, o: Overrides) -> CallSpec {
        let has_agents = !self.agents.is_empty();
        let mut allow = self.config.allow.clone();
        allow.extend(o.extra_allow.iter().cloned());
        let caps = self
            .backend(o.backend)
            .map(|b| b.capabilities())
            .unwrap_or_default();
        let exe = std::env::current_exe().ok();
        let mut mcp_config = self.mcp_config.clone();
        if let (Some(exe), true, true) = (&exe, caps.mcp, !self.ext.tools().is_empty()) {
            match ext::merged_mcp(ws, exe) {
                Ok(path) => {
                    mcp_config = Some(path);
                    allow.push("mcp__harness".into());
                }
                Err(e) => eprintln!("warning: extension tools unavailable: {e:#}"),
            }
        }
        let hook_exe = exe.filter(|_| caps.pre_tool_hooks && self.ext.has_pre_tool());
        CallSpec {
            ws: ws.clone(),
            backend: self.backend_name(o.backend).to_string(),
            model: self.model(o.model),
            system_prompt: self.system_prompt.clone(),
            tools: o.tools.map_or_else(
                || self.config.effective_tools(has_agents),
                <[String]>::to_vec,
            ),
            allow,
            permission_mode: self.config.permission_mode.clone(),
            mcp_config,
            agents: self.agents.clone(),
            resume: o.resume.map(String::from),
            meta: o.meta,
            ext: self.ext.clone(),
            hook_exe,
        }
    }

    /// A one-shot call; `before_turn` handlers may edit its prompt, model and tools.
    pub fn turn(&self, ws: &Workspace, prompt: &str, o: Overrides) -> TurnRequest {
        let mut spec = self.spec(ws, o);
        let mut turn = Turn {
            prompt: prompt.to_string(),
            model: spec.model.clone(),
            tools: spec.tools.clone(),
        };
        self.ext.fire_before_turn(&mut turn);
        spec.model = turn.model;
        spec.tools = turn.tools;
        TurnRequest {
            spec,
            prompt: turn.prompt,
        }
    }

    pub fn session(&self, ws: &Workspace, o: Overrides) -> SessionRequest {
        SessionRequest {
            spec: self.spec(ws, o),
        }
    }
}
