//! Workspace state shared by every call: config, rendered system prompt, subagents, MCP.

use crate::agents::{self, Agent};
use crate::backend::{self, Backend, CallSpec, SessionRequest, TurnRequest};
use crate::compaction;
use crate::config::Config;
use crate::context;
use crate::engine::Meta;
use crate::ext::{self, Extensions, Turn};
use crate::mcp;
use crate::models::{Models, Resolved};
use crate::prompt;
use crate::trust::Gates;
use crate::workspace::Workspace;
use anyhow::Result;
use std::sync::Arc;

/// Workspace state needed to build a call.
pub struct Setup {
    pub config: Config,
    pub system_prompt: String,
    pub agents: Vec<Agent>,
    pub ext: Extensions,
    pub models: Models,
    /// The gate files as they were when this setup was loaded (see `trust`).
    pub gates: Gates,
}

/// Per-call overrides on top of the workspace defaults.
#[derive(Default)]
pub struct Overrides<'a> {
    pub model: Option<&'a str>,
    pub tools: Option<&'a [String]>,
    pub extra_allow: &'a [String],
    /// `mcp.json` servers to attach; none are attached by default.
    pub enabled_mcp: &'a [String],
    pub resume: Option<&'a str>,
    pub meta: Meta,
    /// Beats `backend` in `harness.toml`.
    pub backend: Option<&'a str>,
    /// A task's or agent's compaction setting; beats the config.
    pub compaction: Option<compaction::Override>,
}

impl Setup {
    /// Read config, agents, MCP and the rendered system prompt from the workspace.
    pub fn load(ws: &Workspace) -> Result<Self> {
        let gates = Gates::take(ws);
        let config = Config::load(ws)?;
        let agents: Vec<Agent> = agents::list(ws)?
            .into_iter()
            .filter(|a| a.subagent)
            .collect();
        let system_prompt = prompt::render_workspace(ws, &config, !agents.is_empty())?;
        let (ext, errors) = Extensions::load(ws);
        for e in errors {
            eprintln!("warning: {e}; skipped");
        }
        let models = Models::new(&config);
        Ok(Self {
            config,
            system_prompt,
            agents,
            ext,
            models,
            gates,
        })
    }

    /// `agents` with every model setting above the `[auto] ceiling` brought down to it.
    pub fn agents_under_ceiling(&self, backend: &str, mut agents: Vec<Agent>) -> Vec<Agent> {
        for a in &mut agents {
            if let Some(m) = a.model.clone().filter(|m| !m.is_empty() && m != "inherit") {
                let r = self.resolve_model(backend, &m);
                let kept = self.under_ceiling(backend, r.clone());
                if kept != r {
                    a.model = Some(self.config.auto.ceiling.clone());
                }
            }
        }
        agents
    }

    /// `model`, or the `[auto] ceiling` family when it is a family above it (by catalogue price).
    pub fn under_ceiling(&self, backend: &str, model: Resolved) -> Resolved {
        let Some(provider) = backend::provider_of(&self.config, backend) else {
            return model;
        };
        let ceiling = &self.config.auto.ceiling;
        let fams: Vec<String> = self
            .models
            .families(provider)
            .into_iter()
            .map(|(f, _)| f)
            .collect();
        let rank = |f: &str| fams.iter().position(|x| x == f);
        let own = model
            .family
            .clone()
            .or_else(|| crate::catalogue::family_of(&model.id));
        match (own.as_deref().and_then(rank), rank(ceiling)) {
            (Some(m), Some(c)) if m > c => {
                eprintln!(
                    "{}",
                    crate::templates::message(
                        None,
                        "ceiling_clamped",
                        &[("model", &model.id), ("ceiling", ceiling)],
                    )
                );
                self.models.resolve(provider, ceiling)
            }
            _ => model,
        }
    }

    /// The model for a call: the override if given, else the configured one.
    pub fn model(&self, model: Option<&str>) -> String {
        model.unwrap_or(&self.config.model).to_string()
    }

    /// Resolve a model setting (family word or pinned id) for the named backend; warns once about
    /// a pinned id the catalogue does not list.
    pub fn resolve_model(&self, backend: &str, setting: &str) -> Resolved {
        if let Some(e) = self.config.model_entry(setting) {
            return Resolved {
                id: if e.model.is_empty() {
                    setting
                } else {
                    &e.model
                }
                .to_string(),
                family: None,
                pinned: true,
                known: true,
            };
        }
        let Some(provider) = backend::provider_of(&self.config, backend) else {
            return Resolved {
                id: setting.to_string(),
                family: None,
                pinned: true,
                known: true,
            };
        };
        let r = self.models.resolve(provider, setting);
        if let Some(w) = self.models.pin_warning(&r) {
            eprintln!("warning: {w}");
        }
        r
    }

    /// The request to retry with after the backend refused `req`'s model: marks the model
    /// unavailable and picks the fallback (family settings only). `None` when there is none.
    pub fn fallback(&self, backend: &dyn Backend, req: &TurnRequest) -> Option<TurnRequest> {
        crate::catalogue::mark(&req.spec.model, false);
        let family = req.spec.family.as_deref()?;
        let next = self
            .models
            .fallback(backend.provider()?, &req.spec.model, family)?;
        let next = self.under_ceiling(&req.spec.backend, next);
        if next.id == req.spec.model {
            return None;
        }
        println!(
            "model {} is not available to this account; retrying once with {}",
            req.spec.model, next.id
        );
        let mut retry = req.clone();
        retry.spec.model = next.id;
        retry.spec.family = next.family;
        let eff = self.compaction_with(
            &retry.spec.backend,
            &retry.spec.model,
            retry.spec.compaction_over.as_ref(),
        );
        retry.spec.compaction = eff.compaction;
        retry.spec.meta.compaction_source = Some(eff.source);
        Some(retry)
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
        let allow = crate::profile::effective_allow(ws, &self.config, None, o.extra_allow);
        // `auto` without a task to size it by (ask, the planner, an unrouted chat) is the
        // planner family.
        let setting = self.model(o.model);
        let setting = if crate::auto::is_auto(&setting) {
            self.config.auto.planner.clone()
        } else {
            setting
        };
        // A model of your own (`[models.<name>]`) brings its backend with it.
        let backend = backend::name_for(&self.config, Some(&setting), o.backend).to_string();
        let mut model = self.resolve_model(&backend, &setting);
        // The council measures the system and keeps its own models.
        if !o
            .meta
            .agent
            .as_deref()
            .is_some_and(|a| a.starts_with("council"))
        {
            model = self.under_ceiling(&backend, model);
        }
        let agents = self.agents_under_ceiling(&backend, self.agents.clone());
        let mut spec = CallSpec {
            ws: ws.clone(),
            backend,
            model: model.id,
            family: model.family,
            system_prompt: self.system_prompt.clone(),
            tools: o.tools.map_or_else(
                || self.config.effective_tools(has_agents),
                <[String]>::to_vec,
            ),
            allow,
            deny: self.config.permissions.deny.clone(),
            permission_mode: self.config.permission_mode.clone(),
            mcp_config: None,
            enabled_mcp: Vec::new(),
            agents,
            resume: o.resume.map(String::from),
            session_id: None,
            meta: o.meta,
            ext: self.ext.clone(),
            hook_exe: None,
            repin_exe: None,
            sandbox: None,
            compaction: Default::default(),
            compaction_over: o.compaction,
            guard: self.config.guard.clone(),
            hide: Vec::new(),
            effort: String::new(),
        };
        let eff = self.compaction_of(&spec);
        spec.compaction = eff.compaction;
        spec.meta.compaction_source = Some(eff.source);
        if backend::kind_of(&self.config, &spec.backend) == "claude-cli" {
            spec.sandbox =
                crate::sandbox::Plan::resolve(&self.config.sandbox, ws, &crate::sandbox::detect());
            spec.repin_exe = std::env::current_exe().ok();
        }
        self.attach_mcp(ws, &mut spec, o.enabled_mcp);
        spec
    }

    /// The compaction setting for `model` on `backend` and where it came from. `Default` when the
    /// backend cannot set a window.
    pub fn compaction_for(&self, backend: &str, model: &str) -> compaction::Effective {
        self.compaction_with(backend, model, None)
    }

    /// [`Self::compaction_for`] for a call, with its own override.
    pub fn compaction_of(&self, spec: &CallSpec) -> compaction::Effective {
        self.compaction_with(&spec.backend, &spec.model, spec.compaction_over.as_ref())
    }

    /// The compaction setting with an optional task or agent override.
    pub fn compaction_with(
        &self,
        backend: &str,
        model: &str,
        over: Option<&compaction::Override>,
    ) -> compaction::Effective {
        let can = self
            .backend(Some(backend))
            .is_ok_and(|b| b.capabilities().compaction_window);
        if !can {
            return compaction::Effective {
                compaction: compaction::Compaction::Default,
                source: format!("backend {backend} has no compaction window"),
                trigger: None,
            };
        }
        compaction::effective(
            &self.config.compaction,
            model,
            &compaction::Inputs {
                points: &compaction::points(model),
                over,
            },
        )
    }

    /// Attach the `mcp.json` servers in `names` (and the extension tools server, when extensions
    /// define tools) to `spec`, and arrange the pre-tool hook.
    pub fn attach_mcp(&self, ws: &Workspace, spec: &mut CallSpec, names: &[String]) {
        for n in names {
            if !spec.enabled_mcp.contains(n) {
                spec.enabled_mcp.push(n.clone());
            }
        }
        spec.enabled_mcp.sort();
        let caps = self
            .backend(Some(&spec.backend))
            .map(|b| b.capabilities())
            .unwrap_or_default();
        let exe = std::env::current_exe().ok();
        let enabled = spec.enabled_mcp.clone();
        spec.allow.retain(|a| a != "mcp__harness");
        spec.mcp_config = match mcp::enabled_config(ws, &enabled) {
            Ok(path) => path,
            Err(e) => {
                eprintln!("warning: MCP servers unavailable: {e:#}");
                None
            }
        };
        if let (Some(exe), true, true) = (&exe, caps.mcp, !self.ext.tools().is_empty()) {
            match ext::merged_mcp(ws, exe, &enabled) {
                Ok(path) => {
                    spec.mcp_config = Some(path);
                    spec.allow.push("mcp__harness".into());
                }
                Err(e) => eprintln!("warning: extension tools unavailable: {e:#}"),
            }
        }
        spec.hook_exe = exe.filter(|_| caps.pre_tool_hooks);
    }

    /// The request that continues `outcome`'s session after the MCP servers the agent asked for
    /// were attached; `None` when it asked for none or the backend cannot resume.
    pub fn mcp_resume(
        &self,
        ws: &Workspace,
        req: &TurnRequest,
        session_id: &str,
    ) -> Option<TurnRequest> {
        let can_resume = self
            .backend(Some(&req.spec.backend))
            .is_ok_and(|b| b.capabilities().resume);
        let names = context::take_mcp_requests(ws, session_id);
        if names.is_empty() || !can_resume || session_id.is_empty() {
            return None;
        }
        let mut spec = req.spec.clone();
        spec.resume = Some(session_id.to_string());
        self.attach_mcp(ws, &mut spec, &names);
        Some(TurnRequest {
            spec,
            prompt: context::mcp_continuation(ws, &names),
        })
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
        if turn.model != spec.model {
            let r = self.resolve_model(&spec.backend, &turn.model);
            (spec.model, spec.family) = (r.id, r.family);
            let eff = self.compaction_of(&spec);
            spec.compaction = eff.compaction;
            spec.meta.compaction_source = Some(eff.source);
        }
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
