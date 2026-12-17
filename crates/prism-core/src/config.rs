//! `.prism/prism.toml`: model, permissions, allowlist, tools, checks, council.

use crate::backend::BackendConfig;
use crate::workspace::Workspace;
use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;

/// Parsed `prism.toml`; every missing key takes its default.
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
    pub check: CheckConfig,
    pub council: Option<Council>,
    pub context: ContextConfig,
    pub canary: CanaryConfig,
    pub models: ModelsConfig,
    pub advisor: AdvisorConfig,
    pub compaction: crate::compaction::CompactionConfig,
    pub claude: ClaudeConfig,
    pub guard: crate::guard::GuardConfig,
    pub run: RunConfig,
    pub modes: ModesConfig,
    pub ui: UiConfig,
    pub permissions: PermissionsConfig,
    pub sandbox: SandboxConfig,
    pub design: DesignConfig,
    pub project: ProjectConfig,
    pub detached: DetachedConfig,
    pub temp: TempConfig,
    pub prompt: PromptConfig,
    pub gates: GatesConfig,
    pub budget: BudgetConfig,
    pub build: BuildConfig,
    pub testbench: TestbenchConfig,
    pub route: RouteConfig,
    pub escalate: EscalateConfig,
    pub topics: TopicsConfig,
    pub chat: ChatConfig,
    pub plan: PlanConfig,
    pub review: ReviewConfig,
    pub packs: PacksConfig,
    /// `[attachments]`: a benchmark switch, kept out of the settings screens and the template.
    pub attachments: AttachmentsConfig,
    /// `[fallback]`: where a chat or run goes when its harness is unavailable (user file only).
    pub fallback: crate::fallback::FallbackConfig,
    /// `[harnesses]`: which other harnesses this person says they use (user file only).
    pub harnesses: crate::harnessauth::HarnessesConfig,
}

/// `[topics]`: topics in a long chat (see DESIGN.md, "Topics"). On by default; `enabled = false`
/// turns it all off.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct TopicsConfig {
    pub enabled: bool,
    /// Below this many tokens of context the detector stays quiet: a young thread has nothing worth
    /// separating.
    pub min_tokens: u64,
    /// The one-line offer is made only at or above this much carried context (continuing is cheap
    /// below it, even for an unrelated topic).
    pub offer_tokens: u64,
    /// The prompt cache counts as warm this many seconds after the last turn (Claude Code writes
    /// the one-hour cache).
    pub warm_secs: u64,
    /// After this long idle, a message that shares nothing with the thread is a new topic.
    pub idle_secs: u64,
    /// Price of one million uncached input tokens, in dollars, for the cost figure. A cache read
    /// costs a tenth of it, a cache write twice it (Claude Code writes the one-hour cache).
    pub input_usd_per_mtok: f64,
    /// Tokens a new thread starts with (the system prompt and tools).
    pub base_tokens: u64,
    /// Asked only when the detector is unsure and the thread is big: `auto` (the default) or `claude`
    /// is one minimal Haiku call (no tools, no settings; about $0.0002) that is skipped when Claude
    /// is offline or not signed in; `off` or empty = rules only; anything else is a shell command
    /// that reads the prompt `prompts/topic-judge.md` on stdin and answers SAME or CHANGED.
    pub judge: String,
    /// Writes a topic's label once (prompt `prompts/topic-label.md`): `claude` for the minimal call,
    /// or a shell command. Empty = the label is the first message.
    pub label: String,
    /// Which topic files the agent is told to search: `chat` (this chat's, plus what was imported)
    /// or `all` (every chat of the workspace).
    pub search: String,
    /// Optional command that writes a topic's brief (1-3 lines; prompt `prompts/topic-brief.md` on
    /// stdin). Empty = the topic's top keywords.
    pub brief: String,
    /// The brief is written again after this many new messages.
    pub brief_every: usize,
}

impl Default for TopicsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min_tokens: 2000,
            offer_tokens: 40_000,
            warm_secs: 3600,
            idle_secs: 3600,
            input_usd_per_mtok: 3.0,
            base_tokens: 4000,
            judge: "auto".into(),
            label: String::new(),
            search: "chat".into(),
            brief: String::new(),
            brief_every: 5,
        }
    }
}

/// `[chat]`: how hard the chat's model thinks, and how Auto picks a size. The chat's model is the
/// top-level `model`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct ChatConfig {
    /// Claude Code's effort for a chat (`low`, `medium`, `high`, `xhigh`, `max`); empty leaves it
    /// to Claude Code.
    pub effort: String,
    /// What rates each message when the chat is on Auto: `auto` (one minimal Haiku call), `off`
    /// (Auto stays on the first model of `[route] auto`), or a shell command that reads the prompt on
    /// stdin and answers its `TRAITS:` line.
    pub router: String,
    /// A Claude chat idle this many minutes is compacted in the background while its cache is
    /// still warm, so the next message does not read the whole history again (0 = off).
    pub idle_compact_minutes: u64,
    /// ... but only when it carries at least this many tokens.
    pub idle_compact_tokens: u64,
}

impl Default for ChatConfig {
    fn default() -> Self {
        Self {
            effort: String::new(),
            router: "auto".into(),
            idle_compact_minutes: 45,
            idle_compact_tokens: 20_000,
        }
    }
}

/// `[plan]`: the interviewer of "Plan it with me".
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct PlanConfig {
    /// The interviewer's model (a family word, an id or a `[models.<name>]` entry); empty uses
    /// the chat's `model`.
    pub model: String,
    /// The interviewer's effort; empty leaves it to the chat's `[chat] effort`.
    pub effort: String,
    /// How deep the interview goes for a new app: `thorough` or `quick`; empty or anything else
    /// takes the built-in default (thorough).
    pub depth_new_app: String,
    /// The same for "Add a feature" (built-in default: quick).
    pub depth_feature: String,
    /// The same for "Fix a bug" (built-in default: quick).
    pub depth_bugfix: String,
    /// What an import leaves out of the file list it gives the agent: a word ending in `/` is a
    /// folder anywhere in the path, `*.ext` a file ending, anything else a file name.
    pub import_skip: Vec<String>,
}

impl Default for PlanConfig {
    fn default() -> Self {
        Self {
            model: String::new(),
            effort: String::new(),
            depth_new_app: "thorough".into(),
            depth_feature: "quick".into(),
            depth_bugfix: "quick".into(),
            import_skip: [
                "node_modules/",
                "vendor/",
                "target/",
                "dist/",
                "build/",
                ".venv/",
                "__pycache__/",
                "*.lock",
                "package-lock.json",
                "*.min.js",
                "*.map",
                "*.png",
                "*.jpg",
                "*.jpeg",
                "*.gif",
                "*.webp",
                "*.ico",
                "*.pdf",
                "*.zip",
                "*.gz",
                "*.tar",
                "*.jar",
                "*.woff",
                "*.woff2",
                "*.ttf",
                "*.otf",
                "*.mp4",
                "*.mp3",
                "*.wav",
                "*.bin",
                "*.exe",
                "*.dll",
                "*.so",
                "*.dylib",
            ]
            .map(String::from)
            .to_vec(),
        }
    }
}

impl PlanConfig {
    /// The depth a new plan of `mode` starts with: this config's word, else the built-in one.
    pub fn depth_for(&self, mode: crate::plan::Mode) -> crate::plan::Depth {
        use crate::plan::{Depth, Mode};
        let (word, builtin) = match mode {
            Mode::New => (&self.depth_new_app, Depth::Thorough),
            Mode::Feature => (&self.depth_feature, Depth::Quick),
            Mode::Bug => (&self.depth_bugfix, Depth::Quick),
            // An import drafts once and the person checks it; it has no rounds of questions.
            Mode::Import => return Depth::Quick,
        };
        Depth::parse(word).unwrap_or(builtin)
    }
}

/// `[escalate]`: what happens when the check fails. By default the run steps up a size by itself;
/// with `auto = false` it stops after two failures on one size and recommends what to do.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct EscalateConfig {
    /// The option Enter takes: `add-fact`, `size-up` or `stop`.
    pub default: String,
    /// True (the default): step up a size on the first failed check without asking. False: the
    /// recommend mode: stop after two failed checks on one size and show the options.
    pub auto: bool,
    /// A chat on Auto is offered the next model up `[route] auto` after this many troubled turns
    /// in a row (a turn that failed, or had tool errors, or a message sent again); 0 = never.
    pub chat_after: u32,
}

impl Default for EscalateConfig {
    fn default() -> Self {
        Self {
            default: "add-fact".into(),
            auto: true,
            chat_after: 2,
        }
    }
}

/// `[check]`: the command a run is judged by and its kind (see `check.rs`). Empty `cmd`: the
/// older `[checks]` keys, else what the project's files say.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct CheckConfig {
    pub cmd: String,
    /// `run` (run it once at the end) or `e2e` (a change gets an end-to-end test).
    pub kind: String,
}

impl Default for CheckConfig {
    fn default() -> Self {
        Self {
            cmd: String::new(),
            kind: "run".into(),
        }
    }
}

/// `[run]`: what one `prism run` shows and waits for.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct RunConfig {
    /// How many last lines of a failed check's output the next attempt is shown.
    pub tail_lines: usize,
    /// A check without its own timeout gets this many seconds.
    pub default_check_timeout_secs: u64,
}

impl Default for RunConfig {
    fn default() -> Self {
        Self {
            tail_lines: 40,
            default_check_timeout_secs: 600,
        }
    }
}

/// `[modes]`: what a chat message may use, by what it is (see `modes.rs`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct ModesConfig {
    /// Tools of an ask turn: the read-only ones (Read, Grep, Glob) by default; `[]` for none.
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
            ask_tools: strings(&["Read", "Grep", "Glob"]),
            research_tools: strings(&["WebSearch", "WebFetch", "Read"]),
            research_mcp: Vec::new(),
        }
    }
}

/// Sections of old versions of `prism.toml` that nothing reads any more.
const OLD_SECTIONS: [&str; 3] = ["auto", "flow", "ready"];

/// Keys that were removed from sections that still exist.
const OLD_KEYS: [(&str, &str); 1] = [("route", "private")];

/// Say once per process which old settings a `prism.toml` still has.
fn warn_ignored(text: &str) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let Ok(toml::Value::Table(t)) = text.parse::<toml::Value>() else {
        return;
    };
    let mut old: Vec<String> = OLD_SECTIONS
        .iter()
        .filter(|s| t.contains_key(**s))
        .map(|s| format!("[{s}]"))
        .collect();
    for (section, key) in OLD_KEYS {
        if t.get(section).and_then(|v| v.get(key)).is_some() {
            old.push(format!("[{section}] {key}"));
        }
    }
    if !old.is_empty() {
        // `[ready]` once held the folders and designs of the testbench gate: they moved.
        let moved = if t.contains_key("ready") {
            " (blind, reference and negative are now under [testbench])"
        } else {
            ""
        };
        ONCE.call_once(|| eprintln!("ignored old settings: {}{moved}", old.join(", ")));
    }
}

/// The rules every call refuses, whatever else is allowed (`[permissions] deny`).
pub const DEFAULT_DENY: [&str; 21] = [
    "Bash(sudo:*)",
    "Bash(apt:*)",
    "Bash(apt-get:*)",
    "Bash(brew:*)",
    "Bash(choco:*)",
    "Bash(winget:*)",
    "Bash(npm install -g:*)",
    "Bash(pip install:*)",
    "Bash(pip3 install:*)",
    "Bash(python3 -m pip install:*)",
    "Bash(python -m pip install:*)",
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
    /// Run the prism's own gate commands (checks, ui check) inside the same kind of sandbox
    /// (default true; only has an effect while `enabled`). `false` opts out.
    pub gates: bool,
    /// Let gate commands use the network (default false: none at all; loopback still works, since
    /// a per-domain filter needs Claude's proxy, which the prism does not run).
    pub gates_network: bool,
    /// Network domains besides the registries of the project's own tooling.
    pub allow_network: Vec<String>,
    /// Folders outside the workspace commands may write to (tool caches).
    pub allow_write: Vec<String>,
    /// Paths under `allow_write` that stay read-only.
    pub deny_write: Vec<String>,
    /// Folders the user granted the agent for this workspace (the Folders list, "this
    /// workspace"). Writable for agents and checks on every OS. On Windows, Prism's own sandbox
    /// uses these instead of `allow_write`/`deny_write`, since temp and tool caches are
    /// redirected into Prism's cache folder there.
    pub folders: Vec<String>,
    /// Windows: folders inside your user folder the sandbox may read (not write) besides the
    /// built-in toolchain folders; everything else in the user folder is shut to it.
    pub read_folders: Vec<String>,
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
            folders: Vec::new(),
            read_folders: Vec::new(),
        }
    }
}

/// `[ui]`: what front ends show.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    /// Show the model and effort where you chat and run, with their pickers, model lists and
    /// model columns (default on; off hides them).
    /// The TUI and egui read it through [`Config::show_models`].
    pub show_models: bool,
    /// Characters of a tool result shown in a conversation view.
    pub preview_chars: usize,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            show_models: true,
            preview_chars: 200,
        }
    }
}

/// `[gates]`: the prism's own checks after a run-scope session.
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

/// `[build]`: building a finished plan card by card.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct BuildConfig {
    /// A card whose change is over this many lines is split before it is committed.
    pub split_over: u64,
}

impl Default for BuildConfig {
    fn default() -> Self {
        Self { split_over: 300 }
    }
}

/// `[review]`: the fresh, read-only look at a finished change that a run's passing check (and a
/// build's final card) is followed by.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct ReviewConfig {
    /// False turns the review off.
    pub enabled: bool,
    /// The reviewer's model (a family word, an id or a `[models.<name>]` entry); empty uses the
    /// small model of `[route]`.
    pub model: String,
}

impl Default for ReviewConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            model: String::new(),
        }
    }
}

/// `[attachments]`: how attached files reach the agent (docs/DESIGN.md, "Attachment arms").
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct AttachmentsConfig {
    pub mode: crate::attachments::Mode,
}

/// `[packs]`: optional bundles of prompts, off by default.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PacksConfig {
    /// The owner pack: the narrated-video and end-to-end rules for Plan and Build, the design
    /// guides and the council retro prompts. Set it in the user settings file.
    pub owner: bool,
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

/// `[testbench]`: the folders a blind run (`prism run --blind`, a testbench author) cannot
/// read; the sandbox hides them.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct TestbenchConfig {
    pub blind: Vec<String>,
}

impl Default for TestbenchConfig {
    fn default() -> Self {
        Self {
            blind: ["rtl", "src"].iter().map(|s| s.to_string()).collect(),
        }
    }
}

/// `[route]`: the sizes of a run. It starts on `small` at low effort; a failed check steps up
/// by itself (or, with `[escalate] auto = false`, is the user's choice after two failures), in a new session with a handoff.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct RouteConfig {
    /// Where every run starts.
    pub small: String,
    /// Where a failed check sends the run.
    pub medium: String,
    /// Where a failed check on `medium` sends the run; empty means the ladder stops at `medium`.
    pub large: String,
    pub effort_small: String,
    pub effort_medium: String,
    pub effort_large: String,
    /// The models Auto may route a chat to, cheapest first (any model, e.g. `opus` or `fable`).
    /// Empty: the sizes above, small to large. User settings only (protected).
    pub auto: Vec<String>,
    /// The models the chat's picker offers by hand. Empty: every model the harnesses on this
    /// computer reach (the newest of each family). Auto may still propose a model above it, always
    /// with a cost card. User settings only (protected).
    pub pick: Vec<String>,
    /// Models switched off in the picker (Settings > Models). User settings only (protected).
    pub hidden: Vec<String>,
    /// What Auto may spend in a day on models the picker does not offer (0 = never proposes
    /// them). User settings only (protected).
    pub above_pick_usd_per_day: f64,
    /// Below this much history a bigger model reloads the conversation; at or above it a
    /// written handoff note starts it fresh.
    pub handoff_tokens: u64,
    /// Mid-conversation (the cache warm), Auto offers a switch only when the traits call for a
    /// model at least this many steps up `auto`; smaller changes wait for a free point.
    pub jump: usize,
    /// Which model each trait the router rates calls for: a size word (`small`, `medium`,
    /// `large`), a model, or `next` (one step up `auto` from the chat's model). No trait: the
    /// first of `auto`. The most expensive call wins.
    pub traits: BTreeMap<String, String>,
}

impl Default for RouteConfig {
    fn default() -> Self {
        Self {
            small: "haiku".into(),
            medium: "sonnet".into(),
            large: String::new(),
            effort_small: "low".into(),
            effort_medium: "medium".into(),
            effort_large: "high".into(),
            auto: Vec::new(),
            pick: Vec::new(),
            hidden: Vec::new(),
            above_pick_usd_per_day: 2.0,
            handoff_tokens: 45_000,
            jump: 2,
            traits: [
                ("cross_file", "medium"),
                ("multi_defect", "large"),
                ("concurrency", "large"),
                ("design", "medium"),
                ("repeated_failure", "next"),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        }
    }
}

/// `[prompt]`: which system prompt a workflow call runs under.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct PromptConfig {
    /// `own`: the prism's minimal prompt and tools. `claude-code`: Claude Code's own system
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

/// `[temp]`: where the prism keeps the temp files of calls and gates, and when it clears them.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct TempConfig {
    /// A folder for them; empty means `.prism/tmp` in the workspace.
    pub dir: String,
    /// Leftovers of a stopped prism are cleared at start once they are this old (hours).
    pub max_age_hours: u64,
    /// `prism doctor` warns when the system's temp folder is in memory and holds more (MB).
    pub warn_mb: u64,
}

impl Default for TempConfig {
    fn default() -> Self {
        Self {
            dir: String::new(),
            max_age_hours: 24,
            warn_mb: 5120,
        }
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
            stale_secs: 20,
        }
    }
}

/// `[project]`: what the project is for. `kind = "chat"` is a folder to talk things over in;
/// absent (or anything else) is an app, so every existing project stays one.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ProjectConfig {
    pub kind: String,
}

impl ProjectConfig {
    pub fn is_chat(&self) -> bool {
        self.kind == "chat"
    }
}

/// Make the project a chat project (`[project] kind = "chat"`) or an app again (the key is removed).
pub fn set_project_kind(ws: &Workspace, chat: bool) -> Result<()> {
    let path = ws.config_path();
    let text = crate::text::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let mut doc: toml_edit::DocumentMut = text.parse().context("invalid prism.toml")?;
    if chat {
        if !doc.get("project").is_some_and(|t| t.is_table()) {
            doc["project"] = toml_edit::table();
        }
        doc["project"]["kind"] = toml_edit::value("chat");
    } else if let Some(t) = doc.get_mut("project").and_then(|t| t.as_table_mut()) {
        t.remove("kind");
        if t.is_empty() {
            doc.remove("project");
        }
    }
    std::fs::write(&path, doc.to_string())?;
    Ok(())
}

/// `[design]`: what kind of UI the project builds (written by `prism init`, yours to change).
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
    /// Overridden by `$PRISM_CATALOGUE_URL`.
    pub catalogue_url: String,
    /// Hours a cached catalogue is used before it is fetched again.
    pub catalogue_ttl_hours: u64,
    /// `[models.<name>]`: models of your own, which `model` and `[route]` can name.
    #[serde(flatten)]
    pub entries: BTreeMap<String, ModelEntry>,
}

/// `[models.<name>]`: a model the prism reaches in its own way. `haiku`, `sonnet` and `opus`
/// need no entry. A `claude` entry with a `base_url` runs the same Claude Code CLI against another
/// server; a `pi` entry runs the `pi` agent (inside the sandbox, since pi has no hooks).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct ModelEntry {
    /// `claude` (default), `opencode`, `codex`, `pi` or `agy` (Google Antigravity's CLI).
    pub backend: String,
    /// The model name on the wire; the entry's own name when empty.
    pub model: String,
    /// claude: a server that speaks Anthropic's /v1/messages. pi: an OpenAI-compatible server
    /// (the prism writes pi's provider file for it).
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
    /// The folder the backend keeps its own settings, sign-in and sessions in (claude:
    /// `CLAUDE_CONFIG_DIR`; pi: `PI_CODING_AGENT_DIR`). Empty: the backend's default. Several
    /// entries with different folders give several profiles on one machine; the sandbox lets the
    /// backend write here.
    pub profile: String,
    /// US dollars per million input and output tokens. Without them a call costs nothing.
    pub price_in: f64,
    pub price_out: f64,
    /// How many calls its server takes at once. 0: one when `base_url` is on this computer
    /// (a local server with a single slot), else no limit. With N, at most N calls run at once
    /// across every chat and front end; the others wait their turn and say the model is busy.
    pub slots: u32,
    /// A file holding the server's API key (one line, kept beside the user settings with only the
    /// owner allowed to read it). Only the user file may set it; the key is never in `prism.toml`.
    pub api_key_file: String,
}

impl ModelEntry {
    /// The API key in `api_key_file`, if the entry has one and it can be read.
    pub fn api_key(&self) -> Option<String> {
        if self.api_key_file.is_empty() {
            return None;
        }
        let key = std::fs::read_to_string(&self.api_key_file).ok()?;
        let key = key.trim();
        (!key.is_empty()).then(|| key.to_string())
    }

    pub fn is_pi(&self) -> bool {
        self.backend == "pi"
    }

    /// Run by Google Antigravity's CLI (`agy`).
    pub fn is_agy(&self) -> bool {
        self.backend == "agy"
    }

    /// Run by a harness other than Claude Code.
    pub fn is_other_harness(&self) -> bool {
        self.is_pi() || self.is_agy() || matches!(self.backend.as_str(), "codex" | "opencode")
    }
}

/// The model `agy` names when `prism.toml` has no `[models.agy]`: Antigravity with its
/// [`crate::agy::DEFAULT_MODEL`].
fn builtin_agy() -> &'static ModelEntry {
    static E: std::sync::OnceLock<ModelEntry> = std::sync::OnceLock::new();
    E.get_or_init(|| ModelEntry {
        backend: "agy".into(),
        model: crate::agy::DEFAULT_MODEL.into(),
        ..ModelEntry::default()
    })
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
    /// How many recent sessions `prism advise` reads transcripts of.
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
        }
    }
}

/// `[context]`: what stays in the system prompt and what is loaded on demand.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct ContextConfig {
    /// Rules files and memory up to this many characters stay in the prompt.
    pub inline_max_chars: usize,
    /// The rules we keep (`.prism/memory.md`) are always sent, up to this many characters.
    pub rules_max_chars: usize,
    /// Seconds `prism breakdown` waits for an MCP server to list its tools.
    pub mcp_list_timeout_secs: u64,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            inline_max_chars: 2000,
            rules_max_chars: 1500,
            mcp_list_timeout_secs: 5,
        }
    }
}

/// `[canary]`: limits for `prism canary`.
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

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct ClaudeConfig {
    pub headless_ttl: String,
    pub chat_ttl: String,
    pub bash_max_output_length: u64,
    pub file_read_max_output_tokens: u64,
    pub max_turns: u64,
    pub disable_auto_compact: bool,
    pub disable_builtin_agents: bool,
    pub offload_chars: usize,
    pub preview_chars: usize,
}

impl Default for ClaudeConfig {
    fn default() -> Self {
        Self {
            headless_ttl: "5m".into(),
            chat_ttl: "1h".into(),
            bash_max_output_length: 20000,
            file_read_max_output_tokens: 12000,
            max_turns: 60,
            disable_auto_compact: true,
            disable_builtin_agents: true,
            offload_chars: 8000,
            preview_chars: 1000,
        }
    }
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
            check: CheckConfig::default(),
            council: None,
            context: ContextConfig::default(),
            canary: CanaryConfig::default(),
            models: ModelsConfig::default(),
            advisor: AdvisorConfig::default(),
            compaction: Default::default(),
            claude: Default::default(),
            guard: Default::default(),
            run: RunConfig::default(),
            modes: ModesConfig::default(),
            ui: UiConfig::default(),
            permissions: PermissionsConfig::default(),
            sandbox: SandboxConfig::default(),
            design: DesignConfig::default(),
            project: ProjectConfig::default(),
            detached: DetachedConfig::default(),
            temp: TempConfig::default(),
            prompt: PromptConfig::default(),
            gates: GatesConfig::default(),
            budget: BudgetConfig::default(),
            build: BuildConfig::default(),
            testbench: TestbenchConfig::default(),
            route: RouteConfig::default(),
            escalate: EscalateConfig::default(),
            topics: TopicsConfig::default(),
            chat: ChatConfig::default(),
            plan: PlanConfig::default(),
            review: ReviewConfig::default(),
            packs: PacksConfig::default(),
            attachments: AttachmentsConfig::default(),
            fallback: Default::default(),
            harnesses: Default::default(),
        }
    }
}

impl Config {
    /// Parse TOML text. Sections of settings that no longer exist are ignored, with one warning
    /// line on stderr for the whole process.
    pub fn parse(text: &str) -> Result<Self> {
        let c: Self = toml::from_str(text).context("invalid prism.toml")?;
        c.check_models()?;
        warn_ignored(text);
        Ok(c)
    }

    /// The `[models.<name>]` entry a model setting names.
    pub fn model_entry(&self, name: &str) -> Option<ModelEntry> {
        self.models
            .entries
            .get(name)
            .or_else(|| (name == crate::agy::NAME).then(builtin_agy))
            .cloned()
            .or_else(|| crate::discovery::entry(name))
    }

    /// Entries must say how to reach their model; the ladder may only name models that exist.
    fn check_models(&self) -> Result<()> {
        for (name, e) in &self.models.entries {
            crate::discovery::check(
                &e.backend,
                &e.provider,
                if e.model.is_empty() { name } else { &e.model },
            )?;
            match e.backend.as_str() {
                "claude" | "" if e.base_url.is_empty() && !e.env.is_empty() => {
                    anyhow::bail!("[models.{name}]: `env` needs a `base_url`")
                }
                "claude" | "" => {}
                "pi" if e.base_url.is_empty() == e.provider.is_empty() => anyhow::bail!(
                    "[models.{name}]: a pi model needs exactly one of `base_url` and `provider`"
                ),
                "pi" => {}
                "agy" if !e.base_url.is_empty() || !e.provider.is_empty() => anyhow::bail!(
                    "[models.{name}]: an agy model takes no `base_url` or `provider`; agy reaches its own models"
                ),
                "agy" | "codex" | "opencode" => {}
                other => anyhow::bail!(
                    "[models.{name}]: unknown backend {other:?}; use claude, codex, opencode, pi or agy"
                ),
            }
        }
        Ok(())
    }

    /// Load the workspace config: defaults, then the user's settings file, then the project's
    /// `.prism/prism.toml`. A project's protected keys are ignored with a warning on stderr.
    pub fn load(ws: &Workspace) -> Result<Self> {
        let (text, warnings) = crate::userprefs::layered(ws)?;
        static ONCE: std::sync::Once = std::sync::Once::new();
        if !warnings.is_empty() {
            ONCE.call_once(|| warnings.iter().for_each(|w| eprintln!("{w}")));
        }
        Self::parse(&text).with_context(|| ws.config_path().display().to_string())
    }

    /// Whether front ends show models (`[ui] show_models`, default true).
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
    fn every_tunable_is_in_the_init_template_with_its_default() {
        let template = include_str!("defaults/prism.toml");
        let parsed = Config::parse(template).unwrap();
        let d = Config::default();
        // What the template says is what the code defaults to.
        assert_eq!(parsed.context, d.context);
        assert_eq!(parsed.advisor, d.advisor);
        assert_eq!(parsed.compaction, d.compaction);
        assert_eq!(parsed.guard, d.guard);
        assert_eq!(parsed.run, d.run);
        assert_eq!(parsed.modes, d.modes);
        assert_eq!(parsed.ui, d.ui);
        assert_eq!(parsed.models, d.models);
        assert_eq!(parsed.detached, d.detached);
        assert_eq!(parsed.temp, d.temp);
        assert_eq!(parsed.prompt, d.prompt);
        assert_eq!(parsed.gates, d.gates);
        assert_eq!(parsed.budget, d.budget);
        assert_eq!(parsed.build, d.build);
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
            ("claude", format!("{:?}", d.claude)),
            ("guard", format!("{:?}", d.guard)),
            ("run", format!("{:?}", d.run)),
            ("modes", format!("{:?}", d.modes)),
            ("ui", format!("{:?}", d.ui)),
            ("models", format!("{:?}", d.models)),
            ("detached", format!("{:?}", d.detached)),
            ("temp", format!("{:?}", d.temp)),
            ("prompt", format!("{:?}", d.prompt)),
            ("gates", format!("{:?}", d.gates)),
            ("budget", format!("{:?}", d.budget)),
            ("build", format!("{:?}", d.build)),
            ("testbench", format!("{:?}", d.testbench)),
            ("route", format!("{:?}", d.route)),
            ("chat", format!("{:?}", d.chat)),
            ("plan", format!("{:?}", d.plan)),
            ("review", format!("{:?}", d.review)),
            ("packs", format!("{:?}", d.packs)),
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
                    // A user-only key is shown commented out, so a project file does not set it.
                    body.lines().any(|l| {
                        let l = l.trim_start();
                        l.starts_with(&format!("{name} =")) || l.starts_with(&format!("# {name} ="))
                    }),
                    "[{section}] lacks `{name} =` in defaults/prism.toml"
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
    fn old_sections_are_ignored_and_the_rest_still_applies() {
        let c = Config::parse(
            "[auto]\nfloor = \"opus\"\n[flow]\ntier = \"full\"\ntail_lines = 7\n[run]\ntail_lines = 9\n",
        )
        .unwrap();
        assert_eq!(c.run.tail_lines, 9);
        assert_eq!(c.route, Config::default().route);
        // The removed readiness settings parse and change nothing.
        let c =
            Config::parse("[ready]\nenabled = true\nblind = [\"x\"]\n[route]\nprivate = \"q\"\n")
                .unwrap();
        assert_eq!(c.testbench, Config::default().testbench);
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
        let c = Config::parse(include_str!("defaults/prism.toml")).unwrap();
        let council = c.council.clone().unwrap();
        assert_eq!(council.members.len(), 2);
        assert_eq!(council.members[1].name, "skeptic");
        assert_eq!(council.chair.agent, "council-chair");
        assert_eq!(c.model, "auto");
        assert!(c.show_models());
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
        let shipped = Config::parse(include_str!("defaults/prism.toml")).unwrap();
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
        assert_eq!(shipped.backends["claude"].cli, None); // `latest` is the built-in default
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
        assert_eq!(
            d.compaction.default,
            crate::compaction::Window::Tokens(60000)
        );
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
