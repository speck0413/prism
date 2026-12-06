//! `.harness/harness.toml`: model, permissions, allowlist, tools, checks, council.

use crate::backend::BackendConfig;
use crate::workspace::Workspace;
use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;

/// Parsed `harness.toml`; every missing key takes its default.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Name of the default backend (a key of `backends`, or the built-in `claude`).
    pub backend: String,
    pub backends: BTreeMap<String, BackendConfig>,
    pub model: String,
    pub permission_mode: String,
    pub allow: Vec<String>,
    pub tools: Vec<String>,
    pub checks: BTreeMap<String, String>,
    pub council: Option<Council>,
    pub context: ContextConfig,
    pub canary: CanaryConfig,
    pub models: ModelsConfig,
    pub advisor: AdvisorConfig,
    pub compaction: crate::compaction::CompactionConfig,
    pub guard: crate::guard::GuardConfig,
    pub flow: FlowConfig,
    pub auto: AutoConfig,
    pub modes: ModesConfig,
    pub ui: UiConfig,
    pub permissions: PermissionsConfig,
    pub sandbox: SandboxConfig,
    pub design: DesignConfig,
    pub detached: DetachedConfig,
    pub prompt: PromptConfig,
    pub gates: GatesConfig,
    pub budget: BudgetConfig,
    pub ready: ReadyConfig,
    pub route: RouteConfig,
}

/// `[flow]`: model overrides for two workflow roles; empty means the agent file decides.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct FlowConfig {
    /// The workflow tier the planner gives new tasks: `auto` (it picks per task), `quick`,
    /// `standard` or `full`.
    pub tier: String,
    /// Model for the `tdd-red` role.
    pub red_model: String,
    /// Model for the `red-team` and `milestone-red-team` roles.
    pub redteam_model: String,
    /// Benchmarks only, unsafe for real use: human states pass without a human.
    pub auto_approve: bool,
    /// How many last lines of a failed check's output the next attempt is shown.
    pub tail_lines: usize,
    /// A workflow state without its own `max_attempts` gets this many.
    pub default_max_attempts: u32,
    /// A command state without its own `timeout` gets this many seconds.
    pub default_check_timeout_secs: u64,
    /// When a failed task moves to a stronger model: `capability` (a capability failure that
    /// repeats after a same-model retry; mechanical failures never escalate), `any` (every
    /// failure) or `never`.
    pub escalation: String,
}

impl Default for FlowConfig {
    fn default() -> Self {
        Self {
            tier: "auto".into(),
            red_model: String::new(),
            redteam_model: String::new(),
            auto_approve: false,
            tail_lines: 40,
            default_max_attempts: 2,
            default_check_timeout_secs: 600,
            escalation: "capability".into(),
        }
    }
}

/// `[modes]`: what a chat message may use, by what it is (see `modes.rs`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct ModesConfig {
    /// Tools of an ask turn: none, or just `Read`.
    pub ask_tools: Vec<String>,
    /// Tools of a research turn: Claude Code's web tools, plus `Read`.
    pub research_tools: Vec<String>,
    /// `mcp.json` servers attached for a research turn only.
    pub research_mcp: Vec<String>,
}

impl Default for ModesConfig {
    fn default() -> Self {
        let strings = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        Self {
            ask_tools: Vec::new(),
            research_tools: strings(&["WebSearch", "WebFetch", "Read"]),
            research_mcp: Vec::new(),
        }
    }
}

/// `[auto]`: the family words `model = "auto"` works between. Their order comes from catalogue
/// prices, never from this list.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct AutoConfig {
    /// The cheapest family auto mode starts on; a task without a `model:` starts here.
    pub floor: String,
    /// The highest family any call uses: escalation, routing and every role stop here. Raising
    /// it (to `opus`) is how a workspace opts in to the heavier model.
    pub ceiling: String,
    /// Used where there is no task to size a model by (the planner role, `ask`, a chat that has
    /// not routed yet).
    pub planner: String,
    /// Review roles run on the higher of the task's model and this family.
    pub review_floor: String,
    /// A task whose implementer runs on the floor model gets at least this review (`none`, `light`
    /// or `full`; `none` turns the rule off).
    pub floor_min_review: String,
    /// A UI task never runs on a family below this one, whoever created it (`""` turns it off).
    pub ui_floor: String,
    /// A call on the floor model that passes this many turns is stopped and the task goes up a
    /// rung (`0` turns it off). The floor model also hands up when it blocks, or ends without
    /// editing a file while its check still fails.
    pub floor_max_turns: u64,
    /// A call on the floor model that makes this many tool calls without editing a file is
    /// stopped and the task goes up a rung (`0` turns it off).
    pub floor_first_edit_calls: u64,
    /// A call on the floor model that runs longer than this many minutes is stopped and the task
    /// goes up a rung (`0` turns it off; `[guard] max_wall_minutes_per_call` still applies).
    pub floor_max_minutes: f64,
    /// The models escalation moves through, cheapest first: built-in family words (`haiku`,
    /// `sonnet`, `opus`) and names of `[models.<name>]` entries. The first is the floor and the
    /// last the ceiling, so it replaces `floor` and `ceiling` when it is not empty.
    pub ladder: Vec<String>,
}

impl AutoConfig {
    /// With a `ladder`, the floor and ceiling are its two ends.
    fn apply_ladder(&mut self) {
        if let (Some(first), Some(last)) = (self.ladder.first(), self.ladder.last()) {
            (self.floor, self.ceiling) = (first.clone(), last.clone());
        }
    }
}

impl Default for AutoConfig {
    fn default() -> Self {
        Self {
            floor: "haiku".into(),
            ceiling: "sonnet".into(),
            planner: "sonnet".into(),
            review_floor: "sonnet".into(),
            floor_min_review: "light".into(),
            ui_floor: "sonnet".into(),
            floor_max_turns: 80,
            floor_first_edit_calls: 0,
            floor_max_minutes: 0.0,
            ladder: Vec::new(),
        }
    }
}

/// The rules every call refuses, whatever else is allowed (`[permissions] deny`).
pub const DEFAULT_DENY: [&str; 19] = [
    "Bash(sudo:*)",
    "Bash(apt:*)",
    "Bash(apt-get:*)",
    "Bash(brew:*)",
    "Bash(choco:*)",
    "Bash(winget:*)",
    "Bash(npm install -g:*)",
    "Bash(pip install:*)",
    "Bash(pip3 install:*)",
    "Bash(git push:*)",
    "Bash(curl * | sh*)",
    "Bash(curl * | bash*)",
    "Bash(wget * | sh*)",
    "Bash(wget * | bash*)",
    "Bash(cat .env:*)",
    "Read(./.env)",
    "Read(./.env.*)",
    "Read(~/.ssh/**)",
    "Read(~/.aws/**)",
];

/// `[permissions]`: the roles that build and test run any command in the workspace, minus `deny`.
/// (An old `policy = ...` line is ignored, like any unknown key.)
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct PermissionsConfig {
    /// Rules refused outright; they beat every allow, the roles' own and `open` included.
    pub deny: Vec<String>,
}

impl Default for PermissionsConfig {
    fn default() -> Self {
        Self {
            deny: DEFAULT_DENY.map(String::from).to_vec(),
        }
    }
}

/// `[sandbox]`: Claude Code's built-in sandbox around every command of an owned call.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct SandboxConfig {
    /// On by default: commands write only in the workspace (and `allow_write`) and reach only
    /// the listed network domains.
    pub enabled: bool,
    /// Stop a call when the sandbox cannot start (default: stop; sent as false on native Windows, which
    /// has no sandbox and warns). Where the sandbox probe passes, a failed start always stops.
    pub fail_if_unavailable: bool,
    /// Run the harness's own gate commands (checks, ui check) inside the same kind of sandbox
    /// (default true; only has an effect while `enabled`). `false` opts out.
    pub gates: bool,
    /// Let gate commands use the network (default false: none at all; loopback still works, since
    /// a per-domain filter needs Claude's proxy, which the harness does not run).
    pub gates_network: bool,
    /// Network domains besides the registries of the project's own tooling.
    pub allow_network: Vec<String>,
    /// Folders outside the workspace commands may write to (tool caches).
    pub allow_write: Vec<String>,
    /// Paths under `allow_write` that stay read-only.
    pub deny_write: Vec<String>,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            fail_if_unavailable: true,
            gates: true,
            gates_network: false,
            allow_network: Vec::new(),
            allow_write: ["~/.cargo", "~/.npm", "~/.cache"]
                .map(String::from)
                .to_vec(),
            deny_write: vec!["~/.cargo/bin".into()],
        }
    }
}

/// `[ui]`: what front ends show.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    /// Show model lists, pickers and model columns (default off: auto mode picks the model).
    /// The TUI and egui read it through [`Config::show_models`].
    pub show_models: bool,
    /// Characters of a tool result shown in a conversation view.
    pub preview_chars: usize,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            show_models: false,
            preview_chars: 200,
        }
    }
}

/// `[gates]`: the harness's own checks after a run-scope session.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct GatesConfig {
    /// False: a run-scope flow runs its session once and never runs the e2e and ui checks or
    /// the resume rounds (the signal alone ends it).
    pub enabled: bool,
}

impl Default for GatesConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// `[budget]`: what a whole run may spend, over all its rounds.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct BudgetConfig {
    /// Dollars a run may spend over all its rounds together (0 turns the cap off). The run stops
    /// as needs-you once it has spent this much, and a round is capped at what is left. 10 is
    /// about three times the dearest run measured (a few dollars, in the brownfield reports) and
    /// still below three rounds at the per-call cap of 5.
    pub run_usd: f64,
}

impl Default for BudgetConfig {
    fn default() -> Self {
        Self { run_usd: 10.0 }
    }
}

/// `[ready]`: the optional check that a task has the facts it needs, and the two-sided gate for
/// testbench work. Deterministic: no model is called.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct ReadyConfig {
    /// `harness flow run` runs the readiness check first (and `route` sizes the model).
    pub enabled: bool,
    /// With `enabled`, ask for what is missing (off: only say what is missing). Measured: a small
    /// model told to ask asks nothing, and a person rarely gains from being asked; see DESIGN.md.
    pub ask: bool,
    /// Files that hold the facts the code does not show; `*` stands for any text in the last part.
    pub spec: Vec<String>,
    /// The rules files; answers about the project are written to the first one that exists.
    pub rules_files: Vec<String>,
    /// Folders a blind task (testbench author) cannot read.
    pub blind: Vec<String>,
    /// A design known to be right, for the positive side of the testbench gate.
    pub reference: String,
    /// Designs a good testbench must fail: a stub and planted bugs (a folder is every file in it).
    pub negative: Vec<String>,
}

impl Default for ReadyConfig {
    fn default() -> Self {
        let strings = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        Self {
            enabled: false,
            ask: false,
            spec: strings(&[
                "spec.md",
                "SPEC.md",
                "docs/spec*",
                "docs/SPEC*",
                "docs/requirements*",
                "specs/*",
            ]),
            rules_files: strings(&["CLAUDE.md", "AGENTS.md"]),
            blind: strings(&["rtl", "src"]),
            reference: String::new(),
            negative: Vec::new(),
        }
    }
}

/// `[route]`: which model a task starts on when `[ready] enabled`; rules in code, no model call.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct RouteConfig {
    /// The everyday model.
    pub small: String,
    /// For work with nothing to check it against, and testbench authoring; where a failed check
    /// sends the run.
    pub medium: String,
    /// Only when asked for, and for the audit before an expensive run; empty means never.
    pub large: String,
    /// A model of your own (a `[models.<name>]` entry): when set, every task runs on it, because
    /// the project's data must not leave the machine. Empty means not needed.
    pub private: String,
    pub effort_small: String,
    pub effort_medium: String,
    pub effort_large: String,
}

impl Default for RouteConfig {
    fn default() -> Self {
        Self {
            small: "haiku".into(),
            medium: "sonnet".into(),
            large: String::new(),
            private: String::new(),
            effort_small: "low".into(),
            effort_medium: "medium".into(),
            effort_large: "high".into(),
        }
    }
}

/// `[prompt]`: which system prompt a workflow call runs under.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct PromptConfig {
    /// `own`: the harness's minimal prompt and tools. `claude-code`: Claude Code's own system
    /// prompt and default tools, with the role text appended; gates, sandbox and isolation stay.
    pub mode: String,
}

impl Default for PromptConfig {
    fn default() -> Self {
        Self { mode: "own".into() }
    }
}

impl PromptConfig {
    pub fn claude_code(&self) -> bool {
        self.mode.trim() == "claude-code"
    }
}

/// `[detached]`: how background sessions show they are alive.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct DetachedConfig {
    /// A session refreshes its heartbeat this often (seconds).
    pub heartbeat_secs: u64,
    /// A session whose heartbeat is older than this is stale (seconds).
    pub stale_secs: u64,
}

impl Default for DetachedConfig {
    fn default() -> Self {
        Self {
            heartbeat_secs: 2,
            stale_secs: 10,
        }
    }
}

/// `[design]`: what kind of UI the project builds (written by `harness init`, yours to change).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct DesignConfig {
    /// `web`, `web-react`, `egui` or `none`; empty when never recorded.
    pub ui: String,
}

/// `[models]`: where the model catalogue comes from, and the named models of `[models.<name>]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct ModelsConfig {
    /// Overridden by `$HARNESS_CATALOGUE_URL`.
    pub catalogue_url: String,
    /// Hours a cached catalogue is used before it is fetched again.
    pub catalogue_ttl_hours: u64,
    /// `[models.<name>]`: models of your own, which `[auto] ladder` and `model:` can name.
    #[serde(flatten)]
    pub entries: BTreeMap<String, ModelEntry>,
}

/// `[models.<name>]`: a model the harness reaches in its own way. `haiku`, `sonnet` and `opus`
/// need no entry. A `claude` entry with a `base_url` runs the same Claude Code CLI against another
/// server; a `pi` entry runs the `pi` agent (inside the sandbox, since pi has no hooks).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct ModelEntry {
    /// `claude` (default) or `pi`.
    pub backend: String,
    /// The model name on the wire; the entry's own name when empty.
    pub model: String,
    /// claude: a server that speaks Anthropic's /v1/messages. pi: an OpenAI-compatible server
    /// (the harness writes pi's provider file for it).
    pub base_url: String,
    /// pi: a provider of the user's own pi configuration, used instead of `base_url`.
    pub provider: String,
    /// claude: more environment variables for the call (e.g. an auth token).
    pub env: BTreeMap<String, String>,
    /// claude: Claude Code's reasoning effort (`low`, `medium`, `high`, ...).
    pub effort: String,
    /// pi: thinking level (`off`, `low`, `high`, `xhigh`, ...).
    pub thinking: String,
    /// pi: the most tokens one answer may have (thinking counts).
    pub max_tokens: u64,
    /// pi: the context size of the model.
    pub context_window: u64,
    /// pi: request fields such as `temperature`, `top_p`, `top_k`, `min_p`.
    pub sampling: BTreeMap<String, toml::Value>,
    /// pi: how the server wants the thinking switch sent (`qwen-chat-template`, `qwen`, ...).
    pub thinking_format: String,
    /// US dollars per million input and output tokens. Without them a call costs nothing.
    pub price_in: f64,
    pub price_out: f64,
}

impl ModelEntry {
    pub fn is_pi(&self) -> bool {
        self.backend == "pi"
    }
}

impl Default for ModelsConfig {
    fn default() -> Self {
        Self {
            catalogue_url: crate::catalogue::DEFAULT_URL.into(),
            catalogue_ttl_hours: 24,
            entries: BTreeMap::new(),
        }
    }
}

/// `[advisor]`: thresholds of the recommend-only rules (conservative defaults).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct AdvisorConfig {
    /// How many recent sessions `harness advise` reads transcripts of.
    pub scan_sessions: usize,
    /// Tiny turns on one model before the price rule fires.
    pub tiny_turn_min_count: usize,
    /// A turn is tiny below this many output tokens (and with no tool calls).
    pub tiny_turn_max_output_tokens: u64,
    /// The model must cost at least this many times the cheapest available one.
    pub price_ratio: f64,
    /// How many recent sessions the skill rules look at.
    pub skill_sessions: usize,
    /// Skill loaded but followed by no tool use, in this many sessions.
    pub skill_no_tool_min: usize,
    pub skill_max_chars: usize,
    pub skill_description_max_chars: usize,
    /// A rules file over this many times `[context] inline_max_chars`.
    pub rules_max_factor: usize,
    /// MCP server enabled but unused in this many sessions.
    pub mcp_unused_min_sessions: usize,
    pub tool_output_max_chars: usize,
    /// Delegation hint: a session with more tool calls than this, no subagent use...
    pub delegate_min_tool_calls: usize,
    /// ...and a Read result over this many characters.
    pub delegate_read_max_chars: usize,
    /// A Claude CLI update that adds or removes more input tokens per call than this.
    pub fingerprint_drift_tokens: u64,
    /// A role escalated in at least this many tasks...
    pub escalation_min_tasks: usize,
    /// ...and in at least this share of the tasks it ran in.
    pub escalation_ratio: f64,
    /// A task that loaded at least this many skills or servers it did not list was under-scoped.
    pub unlisted_load_min: usize,
}

impl Default for AdvisorConfig {
    fn default() -> Self {
        Self {
            scan_sessions: 50,
            tiny_turn_min_count: 3,
            tiny_turn_max_output_tokens: 300,
            price_ratio: 4.0,
            skill_sessions: 20,
            skill_no_tool_min: 3,
            skill_max_chars: 8000,
            skill_description_max_chars: 200,
            rules_max_factor: 3,
            mcp_unused_min_sessions: 3,
            tool_output_max_chars: 20_000,
            delegate_min_tool_calls: 8,
            delegate_read_max_chars: 20_000,
            fingerprint_drift_tokens: 100,
            escalation_min_tasks: 2,
            escalation_ratio: 0.5,
            unlisted_load_min: 2,
        }
    }
}

/// `[context]`: what stays in the system prompt and what is loaded on demand.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct ContextConfig {
    /// Rules files and memory up to this many characters stay in the prompt.
    pub inline_max_chars: usize,
    /// Seconds `harness breakdown` waits for an MCP server to list its tools.
    pub mcp_list_timeout_secs: u64,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            inline_max_chars: 2000,
            mcp_list_timeout_secs: 5,
        }
    }
}

/// `[canary]`: limits for `harness canary`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct CanaryConfig {
    /// `--max` is capped at the model's catalogue context limit minus this many tokens (room for
    /// the question and the reply).
    pub headroom_tokens: u64,
}

impl Default for CanaryConfig {
    fn default() -> Self {
        Self {
            headroom_tokens: 20_000,
        }
    }
}

/// Council members plus the chair that merges their answers.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Council {
    pub members: Vec<Member>,
    pub chair: Member,
}

/// One council role: an agent file run on a model.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Member {
    #[serde(default)]
    pub name: String,
    pub model: String,
    pub agent: String,
}

impl Default for Config {
    fn default() -> Self {
        let strings = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        Self {
            backend: "claude".into(),
            backends: BTreeMap::new(),
            model: "auto".into(),
            permission_mode: "acceptEdits".into(),
            allow: strings(&[
                "Bash(cargo:*)",
                "Bash(git status:*)",
                "Bash(git diff:*)",
                "Bash(ls:*)",
                "Bash(rg:*)",
                "Bash(cd:*)",
                // read-only search and inspection, so subagents can look around
                "Bash(grep:*)",
                "Bash(find:*)",
                "Bash(cat:*)",
                "Bash(head:*)",
                "Bash(tail:*)",
                "Bash(wc:*)",
                "Bash(pwd:*)",
                "Bash(echo:*)",
                "Bash(sed -n:*)",
                // small writes agents need: folders and git bookkeeping (no interpreters)
                "Bash(mkdir:*)",
                "Bash(git add:*)",
                "Bash(git commit:*)",
                "Bash(git log:*)",
            ]),
            tools: strings(&["Read", "Edit", "Write", "Bash"]),
            checks: BTreeMap::new(),
            council: None,
            context: ContextConfig::default(),
            canary: CanaryConfig::default(),
            models: ModelsConfig::default(),
            advisor: AdvisorConfig::default(),
            compaction: Default::default(),
            guard: Default::default(),
            flow: FlowConfig::default(),
            auto: AutoConfig::default(),
            modes: ModesConfig::default(),
            ui: UiConfig::default(),
            permissions: PermissionsConfig::default(),
            sandbox: SandboxConfig::default(),
            design: DesignConfig::default(),
            detached: DetachedConfig::default(),
            prompt: PromptConfig::default(),
            gates: GatesConfig::default(),
            budget: BudgetConfig::default(),
            ready: ReadyConfig::default(),
            route: RouteConfig::default(),
        }
    }
}

impl Config {
    /// Parse TOML text.
    pub fn parse(text: &str) -> Result<Self> {
        let mut c: Self = toml::from_str(text).context("invalid harness.toml")?;
        c.auto.apply_ladder();
        c.check_models()?;
        Ok(c)
    }

    /// The `[models.<name>]` entry a model setting names.
    pub fn model_entry(&self, name: &str) -> Option<&ModelEntry> {
        self.models.entries.get(name)
    }

    /// Entries must say how to reach their model; the ladder may only name models that exist.
    fn check_models(&self) -> Result<()> {
        for (name, e) in &self.models.entries {
            match e.backend.as_str() {
                "claude" | "" if e.base_url.is_empty() && !e.env.is_empty() => {
                    anyhow::bail!("[models.{name}]: `env` needs a `base_url`")
                }
                "claude" | "" => {}
                "pi" if e.base_url.is_empty() == e.provider.is_empty() => anyhow::bail!(
                    "[models.{name}]: a pi model needs exactly one of `base_url` and `provider`"
                ),
                "pi" => {}
                other => anyhow::bail!(
                    "[models.{name}]: unknown backend {other:?}; use \"claude\" or \"pi\""
                ),
            }
        }
        if self.auto.ladder.iter().any(|m| m.trim().is_empty()) {
            anyhow::bail!("[auto] ladder has an empty name");
        }
        Ok(())
    }

    /// The model for the small router call: the floor, unless it is a pi model (the router sends
    /// no tools), then the first Claude model of the ladder, else the planner's.
    pub fn router_model(&self) -> String {
        let pi = |m: &String| self.model_entry(m).is_some_and(ModelEntry::is_pi);
        if !pi(&self.auto.floor) {
            return self.auto.floor.clone();
        }
        let next = self.auto.ladder.iter().find(|m| !pi(m));
        next.unwrap_or(&self.auto.planner).clone()
    }

    /// Load the workspace config; a missing file means all defaults.
    pub fn load(ws: &Workspace) -> Result<Self> {
        let path = ws.config_path();
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        Self::parse(&text).with_context(|| path.display().to_string())
    }

    /// Whether front ends show models (`[ui] show_models`, default false).
    pub fn show_models(&self) -> bool {
        self.ui.show_models
    }

    /// Enabled tools, plus `Agent` when the workspace has subagents.
    pub fn effective_tools(&self, has_agents: bool) -> Vec<String> {
        let mut tools = self.tools.clone();
        if has_agents && !tools.iter().any(|t| t == "Agent") {
            tools.push("Agent".into());
        }
        tools
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names of a struct's fields, from its `Debug` text.
    fn field_names(debug: &str) -> Vec<String> {
        let mut names = Vec::new();
        let (mut depth, mut word, mut quoted) = (0i32, String::new(), false);
        for c in debug.chars() {
            if c == '"' {
                quoted = !quoted;
            }
            if quoted || c == '"' {
                continue;
            }
            match c {
                '{' | '[' | '(' => depth += 1,
                '}' | ']' | ')' => depth -= 1,
                ':' if depth == 1 && !word.trim().is_empty() => {
                    names.push(word.trim().to_string());
                    word.clear();
                }
                ',' if depth == 1 => word.clear(),
                c if depth == 1 => word.push(c),
                _ => {}
            }
        }
        names
    }

    #[test]
    fn the_flow_tier_defaults_to_auto_and_is_read_from_the_config() {
        assert_eq!(Config::default().flow.tier, "auto");
        let c = Config::parse("[flow]\ntier = \"standard\"\n").unwrap();
        assert_eq!(c.flow.tier, "standard");
        // The explicit choice beats the config; an unknown word is auto.
        assert_eq!(crate::planner::tier(&c, None), "standard");
        assert_eq!(crate::planner::tier(&c, Some("quick")), "quick");
        assert_eq!(crate::planner::tier(&c, Some("HUGE")), "auto");
        let bad = Config::parse("[flow]\ntier = \"sometimes\"\n").unwrap();
        assert_eq!(crate::planner::tier(&bad, None), "auto");
        let template = include_str!("defaults/harness.toml");
        assert!(template.contains("tier = \"auto\""));
    }

    #[test]
    fn every_tunable_is_in_the_init_template_with_its_default() {
        let template = include_str!("defaults/harness.toml");
        let parsed = Config::parse(template).unwrap();
        let d = Config::default();
        // What the template says is what the code defaults to.
        assert_eq!(parsed.context, d.context);
        assert_eq!(parsed.advisor, d.advisor);
        assert_eq!(parsed.compaction, d.compaction);
        assert_eq!(parsed.guard, d.guard);
        assert_eq!(parsed.flow, d.flow);
        assert_eq!(parsed.auto, d.auto);
        assert_eq!(parsed.modes, d.modes);
        assert_eq!(parsed.ui, d.ui);
        assert_eq!(parsed.models, d.models);
        assert_eq!(parsed.detached, d.detached);
        assert_eq!(parsed.prompt, d.prompt);
        assert_eq!(parsed.gates, d.gates);
        assert_eq!(parsed.budget, d.budget);
        // Nothing else in the template differs from the code's defaults either.
        let mut whole = parsed.clone();
        whole.council = None;
        whole.checks.clear();
        whole.backends.clear(); // the template spells out the built-in claude entry
        assert_eq!(whole, d);
        assert_eq!(parsed.backend, d.backend);
        assert_eq!(parsed.model, d.model);
        assert_eq!(parsed.permission_mode, d.permission_mode);
        assert_eq!(parsed.tools, d.tools);
        // Every field of those sections has a line of its own.
        let sections = [
            ("context", format!("{:?}", d.context)),
            ("advisor", format!("{:?}", d.advisor)),
            ("compaction", format!("{:?}", d.compaction)),
            ("guard", format!("{:?}", d.guard)),
            ("flow", format!("{:?}", d.flow)),
            ("auto", format!("{:?}", d.auto)),
            ("modes", format!("{:?}", d.modes)),
            ("ui", format!("{:?}", d.ui)),
            ("models", format!("{:?}", d.models)),
            ("detached", format!("{:?}", d.detached)),
            ("prompt", format!("{:?}", d.prompt)),
            ("gates", format!("{:?}", d.gates)),
            ("budget", format!("{:?}", d.budget)),
            ("ready", format!("{:?}", d.ready)),
            ("route", format!("{:?}", d.route)),
        ];
        for (section, debug) in sections {
            let body = template
                .split(&format!("\n[{section}]"))
                .nth(1)
                .unwrap_or_else(|| panic!("no [{section}] in the template"));
            let body = body.split("\n[").next().unwrap();
            for name in field_names(&debug) {
                if (section == "compaction" && name == "models")
                    || (section == "models" && name == "entries")
                {
                    continue; // the per-model tables, not a key
                }
                assert!(
                    body.lines()
                        .any(|l| l.trim_start().starts_with(&format!("{name} ="))),
                    "[{section}] lacks `{name} =` in defaults/harness.toml"
                );
            }
        }
        for name in ["backend", "model", "permission_mode", "allow", "tools"] {
            assert!(
                template
                    .lines()
                    .any(|l| l.starts_with(&format!("{name} ="))),
                "{name}"
            );
        }
    }

    #[test]
    fn a_ladder_sets_the_floor_and_ceiling_and_the_old_keys_work_without_it() {
        let c =
            Config::parse("[auto]\nladder = [\"qwen4\", \"haiku\", \"sonnet\"]\nfloor = \"opus\"")
                .unwrap();
        assert_eq!(
            (c.auto.floor.as_str(), c.auto.ceiling.as_str()),
            ("qwen4", "sonnet")
        );
        let old = Config::parse("[auto]\nfloor = \"sonnet\"\nceiling = \"opus\"").unwrap();
        assert!(old.auto.ladder.is_empty());
        assert_eq!(
            (old.auto.floor.as_str(), old.auto.ceiling.as_str()),
            ("sonnet", "opus")
        );
        assert!(Config::parse("[auto]\nladder = [\"\"]").is_err());
    }

    #[test]
    fn models_tables_parse_and_are_checked() {
        let c = Config::parse(
            "[models]\ncatalogue_ttl_hours = 3\n[models.q]\nbackend = \"pi\"\nbase_url = \"http://x/v1\"\n\
             thinking = \"high\"\nsampling = { top_k = 20, temperature = 1.0 }\n\
             [models.c]\nbase_url = \"http://y\"\nenv = { A = \"b\" }\n",
        )
        .unwrap();
        assert_eq!(c.models.catalogue_ttl_hours, 3);
        let q = c.model_entry("q").unwrap();
        assert!(q.is_pi() && q.sampling["top_k"].as_integer() == Some(20));
        assert_eq!(c.model_entry("c").unwrap().env["A"], "b");
        assert!(c.model_entry("haiku").is_none());
        for bad in [
            "[models.q]\nbackend = \"pi\"",
            "[models.q]\nbackend = \"pi\"\nbase_url = \"u\"\nprovider = \"p\"",
            "[models.q]\nbackend = \"gpt\"",
            "[models.q]\nenv = { A = \"b\" }",
        ] {
            assert!(Config::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_router_never_runs_on_a_pi_floor() {
        let c = Config::parse(
            "[models.q]\nbackend = \"pi\"\nprovider = \"p\"\n[auto]\nladder = [\"q\", \"haiku\"]",
        )
        .unwrap();
        assert_eq!(c.router_model(), "haiku");
        assert_eq!(Config::default().router_model(), "haiku");
    }

    #[test]
    fn empty_file_gives_defaults() {
        assert_eq!(Config::parse("").unwrap(), Config::default());
    }

    #[test]
    fn partial_file_overrides_only_given_keys() {
        let c = Config::parse("model = \"opus\"\nallow = []\n[checks]\ntest = \"make\"").unwrap();
        assert_eq!(c.model, "opus");
        assert!(c.allow.is_empty());
        assert_eq!(c.permission_mode, "acceptEdits");
        assert_eq!(c.checks["test"], "make");
        assert!(c.council.is_none());
    }

    #[test]
    fn shipped_default_file_parses_with_council() {
        let c = Config::parse(include_str!("defaults/harness.toml")).unwrap();
        let council = c.council.clone().unwrap();
        assert_eq!(council.members.len(), 2);
        assert_eq!(council.members[1].name, "skeptic");
        assert_eq!(council.chair.agent, "council-chair");
        assert_eq!(c.model, "auto");
        assert!(!c.show_models());
        assert_eq!(c.auto, AutoConfig::default());
        assert_eq!(c.auto.floor_min_review, "light");
    }

    #[test]
    fn ui_show_models_and_floor_min_review_parse() {
        assert!(!Config::default().show_models());
        let c = Config::parse("[ui]\nshow_models = true\n[auto]\nfloor_min_review = \"none\"\n")
            .unwrap();
        assert!(c.show_models());
        assert_eq!(c.auto.floor_min_review, "none");
        assert_eq!(c.auto.floor, "haiku", "other keys keep their defaults");
    }

    #[test]
    fn backends_parse_with_a_default_of_claude() {
        assert_eq!(Config::default().backend, "claude");
        let c = Config::parse(
            "backend = \"x\"\n[backends.x]\nkind = \"jsonl-adapter\"\ncommand = [\"a\", \"b\"]",
        )
        .unwrap();
        assert_eq!(c.backend, "x");
        assert_eq!(c.backends["x"].command, ["a", "b"]);
    }

    #[test]
    fn context_defaults_and_overrides() {
        assert_eq!(Config::default().context.inline_max_chars, 2000);
        let c = Config::parse("[context]\ninline_max_chars = 5").unwrap();
        assert_eq!(c.context.inline_max_chars, 5);
        let shipped = Config::parse(include_str!("defaults/harness.toml")).unwrap();
        assert_eq!(shipped.context, ContextConfig::default());
        assert_eq!(shipped.canary, CanaryConfig::default());
        assert_eq!(
            Config::parse("[canary]\nheadroom_tokens = 5")
                .unwrap()
                .canary
                .headroom_tokens,
            5
        );
        assert_eq!(shipped.advisor, AdvisorConfig::default());
        assert_eq!(shipped.models, ModelsConfig::default());
        assert_eq!(shipped.backends["claude"].cli.as_deref(), Some("latest"));
    }

    #[test]
    fn models_and_advisor_defaults_and_overrides() {
        let d = Config::default();
        assert_eq!(d.models.catalogue_url, "https://models.dev/api.json");
        assert_eq!(d.advisor.price_ratio, 4.0);
        assert_eq!(d.advisor.tool_output_max_chars, 20_000);
        assert_eq!(d.advisor.delegate_min_tool_calls, 8);
        assert_eq!(d.advisor.delegate_read_max_chars, 20_000);
        let c = Config::parse("[advisor]\nskill_sessions = 5\n[models]\ncatalogue_url = \"u\"")
            .unwrap();
        assert_eq!(
            (c.advisor.skill_sessions, c.advisor.skill_max_chars),
            (5, 8000)
        );
        assert_eq!(c.models.catalogue_url, "u");
    }

    #[test]
    fn compaction_and_guard_defaults_and_overrides() {
        let d = Config::default();
        assert_eq!(d.compaction.default, crate::compaction::Window::Off);
        assert_eq!(d.guard.max_turns_per_call, 200);
        let c = Config::parse("[compaction.haiku]\nwindow = 90000\n[guard]\nrepeat_tool_limit = 3")
            .unwrap();
        assert_eq!(
            c.compaction.models["haiku"].window,
            crate::compaction::Window::Tokens(90000)
        );
        assert_eq!(c.guard.repeat_tool_limit, 3);
        assert_eq!(c.guard.max_budget_usd_per_call, 5.0);
    }

    #[test]
    fn agent_tool_added_once() {
        let c = Config::default();
        assert_eq!(c.effective_tools(false).len(), 4);
        assert_eq!(c.effective_tools(true).last().unwrap(), "Agent");
    }

    #[test]
    fn missing_file_loads_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Config::load(&Workspace::at(tmp.path())).unwrap();
        assert_eq!(c, Config::default());
    }

    #[test]
    fn invalid_toml_is_an_error() {
        assert!(Config::parse("model = ").is_err());
    }
}
