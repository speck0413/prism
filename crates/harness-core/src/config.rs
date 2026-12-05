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
    pub models: ModelsConfig,
    pub advisor: AdvisorConfig,
    pub compaction: crate::compaction::CompactionConfig,
    pub guard: crate::guard::GuardConfig,
    pub flow: FlowConfig,
    pub auto: AutoConfig,
    pub ui: UiConfig,
    pub design: DesignConfig,
}

/// `[flow]`: model overrides for two workflow roles; empty means the agent file decides.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct FlowConfig {
    /// Model for the `tdd-red` role.
    pub red_model: String,
    /// Model for the `red-team` and `milestone-red-team` roles.
    pub redteam_model: String,
    /// Benchmarks only, unsafe for real use: human states pass without a human.
    pub auto_approve: bool,
}

/// `[auto]`: the family words `model = "auto"` works between. Their order comes from catalogue
/// prices, never from this list.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct AutoConfig {
    /// The cheapest family auto mode starts on; a task without a `model:` starts here.
    pub floor: String,
    /// The family escalation never goes past.
    pub ceiling: String,
    /// Used where there is no task to size a model by (the planner role, `ask`, a chat that has
    /// not routed yet).
    pub planner: String,
    /// Review roles run on the higher of the task's model and this family.
    pub review_floor: String,
    /// A task whose implementer runs on the floor model gets at least this review (`none`, `light`
    /// or `full`; `none` turns the rule off).
    pub floor_min_review: String,
}

impl Default for AutoConfig {
    fn default() -> Self {
        Self {
            floor: "haiku".into(),
            ceiling: "opus".into(),
            planner: "sonnet".into(),
            review_floor: "sonnet".into(),
            floor_min_review: "light".into(),
        }
    }
}

/// `[ui]`: what front ends show.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    /// Show model lists, pickers and model columns (default off: auto mode picks the model).
    /// The TUI and egui read it through [`Config::show_models`].
    pub show_models: bool,
}

/// `[design]`: what kind of UI the project builds (written by `harness init`, yours to change).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct DesignConfig {
    /// `web`, `web-react`, `egui` or `none`; empty when never recorded.
    pub ui: String,
}

/// `[models]`: where the model catalogue comes from.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct ModelsConfig {
    /// Overridden by `$HARNESS_CATALOGUE_URL`.
    pub catalogue_url: String,
}

impl Default for ModelsConfig {
    fn default() -> Self {
        Self {
            catalogue_url: crate::catalogue::DEFAULT_URL.into(),
        }
    }
}

/// `[advisor]`: thresholds of the recommend-only rules (conservative defaults).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct AdvisorConfig {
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
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            inline_max_chars: 2000,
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
            models: ModelsConfig::default(),
            advisor: AdvisorConfig::default(),
            compaction: Default::default(),
            guard: Default::default(),
            flow: FlowConfig::default(),
            auto: AutoConfig::default(),
            ui: UiConfig::default(),
            design: DesignConfig::default(),
        }
    }
}

impl Config {
    /// Parse TOML text.
    pub fn parse(text: &str) -> Result<Self> {
        toml::from_str(text).context("invalid harness.toml")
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
        assert_eq!(d.compaction.default, crate::compaction::Window::Auto);
        assert_eq!(d.compaction.tier_margin, 0.15);
        assert_eq!(d.guard.max_turns_per_call, 200);
        let c = Config::parse(
            "[compaction]\ntier_margin = 0.1\n[compaction.haiku]\nwindow = 90000\n[guard]\nrepeat_tool_limit = 3",
        )
        .unwrap();
        assert_eq!(c.compaction.tier_margin, 0.1);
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
