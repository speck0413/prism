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
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The `prism` command-line binary that hooks and the extension tools server run as
/// (`prism hook pre_tool`, `prism mcp-serve`, the re-pin hook). In the desktop window this
/// process is `prism-gui`, which takes no such arguments and would open another window for every
/// tool call: there it is the `prism` beside the window (as `cargo build`, the packages and
/// Prism.app place it), or none, and the call runs without the hook. Elsewhere this process.
pub fn cli_exe() -> Option<PathBuf> {
    cli_exe_for(&crate::detached::running_exe()?)
}

fn cli_exe_for(me: &Path) -> Option<PathBuf> {
    let stem = me.file_stem()?.to_string_lossy();
    if !stem.starts_with("prism-gui") {
        return Some(me.to_path_buf());
    }
    let cli = me
        .parent()?
        .join(format!("prism{}", std::env::consts::EXE_SUFFIX));
    cli.is_file().then_some(cli)
}

/// Workspace state needed to build a call.
pub struct Setup {
    pub config: Config,
    pub system_prompt: String,
    pub first_input: String,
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
    /// Beats `backend` in `prism.toml`.
    pub backend: Option<&'a str>,
    /// A task's or agent's compaction setting; beats the config.
    pub compaction: Option<compaction::Override>,
}

impl Setup {
    /// Read config, agents, MCP and the rendered system prompt from the workspace.
    pub fn load(ws: &Workspace) -> Result<Self> {
        let gates = Gates::take(ws);
        let config = Config::load(ws)?;
        crate::tmp::configure(&config.temp);
        crate::tmp::sweep(ws);
        if let Ok(r) = crate::templates::refresh_defaults(ws) {
            for (key, names) in [
                ("prompts_updated", &r.updated),
                ("prompts_newer", &r.edited),
            ] {
                if !names.is_empty() {
                    eprintln!(
                        "{}",
                        crate::templates::message(Some(ws), key, &[("names", &names.join(", "))])
                    );
                }
            }
        }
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
            first_input: prompt::workspace_context(ws, &config, false)?,
            config,
            system_prompt,
            agents,
            ext,
            models,
            gates,
        })
    }

    /// A setup made from `config` alone (no system prompt, agents or extensions): what knows
    /// models and harnesses outside a project (`prism setup`), and tests.
    pub fn from_config(config: Config) -> Self {
        let models = Models::new(&config);
        Self {
            config,
            system_prompt: String::new(),
            first_input: String::new(),
            agents: Vec::new(),
            ext: Extensions::none(),
            models,
            gates: Gates::default(),
        }
    }

    /// The model for a call: the override if given, else the configured one.
    pub fn model(&self, model: Option<&str>) -> String {
        model.unwrap_or(&self.config.model).to_string()
    }

    /// A model setting as people read it: the model it runs now by the catalogue's name ("Haiku
    /// 5.5"), a model of your own by its name ("qwen4"). `auto` (and empty) uses the first
    /// visible Auto entry. Falls back to the family word when the catalogue has no name.
    pub fn model_words(&self, setting: &str) -> String {
        let choice = crate::autoroute::chat_setting(&self.config, Some(setting));
        let setting = choice.as_str();
        if let Some(entry) = crate::discovery::entry(setting) {
            let name = crate::discovery::cached(setting)
                .map(|m| m.name)
                .unwrap_or(entry.model);
            return format!("{name} · {}", crate::discovery::label(&entry.backend));
        }
        if self.config.model_entry(setting).is_some() {
            return setting.to_string();
        }
        let backend = backend::name_for(&self.config, Some(setting), None).to_string();
        let resolved = self.resolve_model(&backend, setting);
        let named = self
            .catalogue_entry(&backend, &resolved.id)
            .map(|m| m.name.clone())
            .filter(|n| !n.is_empty());
        named.unwrap_or_else(|| {
            let w = crate::words::model_name(&resolved.id);
            let mut c = w.chars();
            c.next()
                .map(|x| x.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        })
    }

    /// The catalogue entry of a model on the named backend: the model with exactly this id (what
    /// the CLI reported, or a pinned id), else for a family word the newest model of that family
    /// (what the CLI is expected to pick). Names, prices and context come from it.
    pub fn catalogue_entry(&self, backend: &str, model: &str) -> Option<&crate::catalogue::Model> {
        let provider = backend::provider_of(&self.config, backend)?;
        let cat = self.models.catalogue();
        cat.find(provider, model)
            .or_else(|| cat.find(provider, &self.models.resolve(provider, model).id))
    }

    /// Resolve a model setting (family word or pinned id) for the named backend; warns once about
    /// a pinned id the catalogue does not list. A family word on the Claude CLI stays a family
    /// word: the CLI resolves it to the newest model of the family itself.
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
        if r.pinned {
            return r;
        }
        Resolved {
            id: setting.trim().to_string(),
            ..r
        }
    }

    /// The request to retry with after the backend refused `req`'s model: marks the model
    /// unavailable and picks the fallback (family settings only). `None` when there is none.
    pub fn fallback(&self, backend: &dyn Backend, req: &TurnRequest) -> Option<TurnRequest> {
        crate::catalogue::mark(&req.spec.model, false);
        let family = req.spec.family.as_deref()?;
        let next = self
            .models
            .fallback(backend.provider()?, &req.spec.model, family)?;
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
        let setting = crate::autoroute::chat_setting(&self.config, o.model);
        // A model of your own (`[models.<name>]`) brings its backend with it.
        let backend = backend::name_for(&self.config, Some(&setting), o.backend).to_string();
        let model = self.resolve_model(&backend, &setting);
        let agents = self.agents.clone();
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
            resume_at: None,
            fork_session: false,
            session_id: None,
            meta: o.meta,
            ext: self.ext.clone(),
            hook_exe: None,
            repin_exe: None,
            claude: self.config.claude.clone(),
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
            spec.repin_exe = cli_exe();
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
        compaction::effective(&self.config.compaction, model, over)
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
        let exe = cli_exe();
        let enabled = spec.enabled_mcp.clone();
        spec.allow.retain(|a| a != "mcp__prism");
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
                    spec.allow.push("mcp__prism".into());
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
        self.claude_code_context(ws, &mut spec, false);
        spec.meta.limits.across_calls();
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
        if spec.resume.is_none()
            && spec.meta.append_system.is_none()
            && !self.first_input.is_empty()
        {
            turn.prompt = format!("{}\n\n{}", self.first_input, turn.prompt);
        }
        TurnRequest {
            spec,
            prompt: turn.prompt,
        }
    }

    pub fn session(&self, ws: &Workspace, o: Overrides) -> SessionRequest {
        let mut spec = self.spec(ws, o);
        self.claude_code_context(ws, &mut spec, false);
        if spec.meta.append_system.is_none() {
            spec.meta.first_input.clone_from(&self.first_input);
        }
        SessionRequest { spec }
    }

    /// `[prompt] mode = "claude-code"`: system.md is not sent, so what it carried (the rules we
    /// keep, the context manifest, the working folder) rides in `--append-system-prompt`, from
    /// the same context section and caps as own mode. A caller with a prompt of its own
    /// (canary, interviewer) clears `meta.append_system` again.
    pub fn claude_code_context(&self, ws: &Workspace, spec: &mut CallSpec, lean: bool) {
        if !self.config.prompt.claude_code()
            || backend::kind_of(&self.config, &spec.backend) != "claude-cli"
        {
            return;
        }
        match prompt::workspace_context(ws, &self.config, lean) {
            Ok(text) => spec.meta.append_system = Some(text),
            Err(e) => {
                eprintln!("warning: context not sent in claude-code mode: {e:#}");
                spec.meta.append_system = Some(String::new());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::cli_exe_for;

    #[test]
    fn the_window_hands_hooks_to_the_prism_beside_it_never_to_itself() {
        let dir = tempfile::tempdir().unwrap();
        let exe = std::env::consts::EXE_SUFFIX;
        let gui = dir.path().join(format!("prism-gui{exe}"));
        let cli = dir.path().join(format!("prism{exe}"));
        std::fs::write(&gui, "").unwrap();
        // no `prism` beside the window: no hook, rather than a second window per tool call
        assert_eq!(cli_exe_for(&gui), None);
        std::fs::write(&cli, "").unwrap();
        assert_eq!(cli_exe_for(&gui), Some(cli.clone()));
        // the command line itself (and any other binary, such as a test) stays as it is
        assert_eq!(cli_exe_for(&cli), Some(cli));
        let other = dir.path().join("setup-1234");
        assert_eq!(cli_exe_for(&other), Some(other.clone()));
    }
}
