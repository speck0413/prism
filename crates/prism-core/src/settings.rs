//! The workspace's settings as the Settings views show and change them: `prism.toml` as
//! structured data and the lists of MCP servers, subagents, skills, extensions, models
//! and memory. The same functions answer a folder here and the rpc methods `settings.*` of a
//! folder on another computer, so both front ends have one code path for both.

use crate::config::Config;
use crate::reload::{Item, Report};
use crate::workspace::Workspace;
use crate::{agents, backend, catalogue, edit, mcp, memory, models, skills, trust};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// A list row: a name and one line about it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Named {
    pub name: String,
    #[serde(default)]
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentRow {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub subagent: bool,
    /// One Prism itself needs: it has no Remove.
    #[serde(default)]
    pub builtin: bool,
}

/// How an extension stands: `trusted`, `untrusted` (new or changed; review, then trust) or
/// `failed`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtRow {
    pub file: String,
    pub state: String,
    #[serde(default)]
    pub error: Option<String>,
    /// sha-256 of the code, what the person trusts.
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelRow {
    pub family: String,
    pub id: String,
    /// The newest model's name for people.
    #[serde(default)]
    pub name: String,
    /// Some setting says just the family, so it follows the newest model.
    #[serde(default)]
    pub follows_latest: bool,
    pub pinned: bool,
    #[serde(default)]
    pub available: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub harnesses: Vec<String>,
    /// "Harnesses I use": the other harnesses the person said they use (`[harnesses] used`);
    /// only these are checked for sign-in.
    #[serde(default)]
    pub used_harnesses: Vec<String>,
    /// `prism.toml` as it is, as structured data.
    pub config: Value,
    pub show_models: bool,
    pub model: String,
    /// Who answers a chat (the name for people), and whether that is Claude. Empty from an old host.
    #[serde(default)]
    pub answering: String,
    #[serde(default)]
    pub other_backend: bool,
    pub mcp: Vec<Named>,
    pub agents: Vec<AgentRow>,
    pub skills: Vec<Named>,
    pub extensions: Vec<ExtRow>,
    pub memory: Vec<String>,
    /// Plain words when the rules we keep are over the size that is sent.
    #[serde(default)]
    pub memory_warning: Option<String>,
    pub models: Vec<ModelRow>,
    #[serde(default)]
    pub models_error: Option<String>,
    /// Whether claude is signed in on the machine that holds the workspace; only a host fills it
    /// in (sign-in is per host), `None` here.
    #[serde(default)]
    pub host_signed_in: Option<bool>,
    /// The Safety group: the sandbox.
    #[serde(default)]
    pub safety: Safety,
}

/// What the Safety group of Settings shows, computed on the machine that holds the workspace.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Safety {
    /// `[sandbox] enabled`.
    pub sandbox: bool,
    /// The sandbox can run on that machine.
    pub sandbox_available: bool,
    /// The warning chip ("No sandbox"), when commands run freely without a working sandbox.
    #[serde(default)]
    pub warning: Option<String>,
    /// One plain sentence when the sandbox cannot run.
    #[serde(default)]
    pub note: Option<String>,
}

impl Safety {
    pub fn of(config: &Config) -> Self {
        let avail = crate::sandbox::effective(&config.sandbox, &crate::sandbox::detect());
        Safety {
            sandbox: config.sandbox.enabled,
            sandbox_available: avail.is_active(),
            warning: crate::sandbox::warning(&config.sandbox, &avail),
            note: match &avail {
                crate::sandbox::Availability::Unavailable(why) => Some(why.clone()),
                _ => None,
            },
        }
    }
}

/// The list sections `add` and `remove` take.
pub const SECTIONS: [&str; 5] = ["mcp", "agents", "skills", "extensions", "memory"];

/// Read everything the Settings views show.
pub fn read(ws: &Workspace) -> Result<Settings> {
    let config = Config::load(ws)?;
    // What the views show is what runs: the user's settings under the project's.
    let toml_text = crate::userprefs::layered(ws)?.0;
    let structured = toml::from_str::<toml::Value>(&toml_text)
        .ok()
        .and_then(|v| serde_json::to_value(v).ok())
        .unwrap_or(Value::Null);
    let answering = crate::words::answering(&config);
    let mut s = Settings {
        harnesses: crate::discovery::installed_names(&config),
        used_harnesses: config
            .used_harnesses()
            .into_iter()
            .map(String::from)
            .collect(),
        config: structured,
        show_models: config.show_models(),
        model: config.model.clone(),
        answering: answering.0,
        other_backend: !answering.1,
        safety: Safety::of(&config),
        ..Settings::default()
    };
    s.mcp = mcp::list(ws)?
        .into_iter()
        .map(|(name, detail)| Named { name, detail })
        .collect();
    s.agents = agents::list(ws)?
        .into_iter()
        .map(|a| AgentRow {
            builtin: crate::init::is_builtin_agent(&a.name),
            name: a.name,
            description: a.description,
            model: a.model,
            subagent: a.subagent,
        })
        .collect();
    s.skills = skills::list(ws)?
        .into_iter()
        .map(|k| Named {
            name: k.name,
            detail: k.description,
        })
        .collect();
    let (ext, _) = crate::ext::Extensions::load(ws);
    s.extensions = ext
        .list()
        .into_iter()
        .map(|e| {
            let hash = std::fs::read(ws.extensions_dir().join(&e.file))
                .map(|b| trust::sha256(&b))
                .unwrap_or_default();
            let state = match &e.error {
                Some(err) if err.contains("not trusted") => "untrusted",
                Some(_) => "failed",
                None => "trusted",
            };
            ExtRow {
                state: state.into(),
                error: e.error,
                file: e.file,
                hash,
            }
        })
        .collect();
    s.memory = memory::read(ws)?.lines().map(String::from).collect();
    s.memory_warning = memory::warning(ws);
    match model_rows(ws, &config) {
        Ok(rows) => s.models = rows,
        Err(e) => s.models_error = Some(format!("{e:#}")),
    }
    Ok(s)
}

fn model_rows(ws: &Workspace, config: &Config) -> Result<Vec<ModelRow>> {
    let Some(provider) = backend::provider_of(config, &config.backend) else {
        bail!("backend {} has no model catalogue", config.backend);
    };
    let m = models::Models::new(config);
    let sites = models::sites(ws, config)?;
    Ok(m.families(provider)
        .into_iter()
        .map(|(family, model)| {
            let pinned = sites.iter().any(|s| {
                s.setting == model.id
                    || catalogue::family_of(&s.setting).as_deref() == Some(&family)
                        && m.resolve(provider, &s.setting).pinned
            });
            ModelRow {
                follows_latest: sites.iter().any(|s| s.setting == family),
                name: model.name.clone(),
                available: catalogue::availability(&model.id),
                id: model.id,
                family,
                pinned,
            }
        })
        .collect())
}

/// Change one setting: `show_models` (bool), `sandbox` (bool), `flow.tier` (a tier) or `model` (a setting). The
/// answer is a short sentence for the person.
pub fn set(ws: &Workspace, key: &str, value: &Value) -> Result<String> {
    let text = |v: &Value| {
        v.as_str()
            .map(String::from)
            .ok_or_else(|| anyhow!("{key} takes a word"))
    };
    match key {
        "show_models" => {
            let on = value
                .as_bool()
                .ok_or_else(|| anyhow!("show_models is true or false"))?;
            edit::set_show_models(ws, on)?;
            Ok(format!(
                "Model choices are now {}.",
                if on { "shown" } else { "hidden" }
            ))
        }
        "harnesses_used" => {
            let used: Vec<String> = value
                .as_array()
                .ok_or_else(|| anyhow!("harnesses_used is a list of names"))?
                .iter()
                .map(|v| v.as_str().unwrap_or_default().to_string())
                .collect();
            crate::harnessauth::set_used(&used)?;
            Ok("Saved.".to_string())
        }
        "sandbox" => {
            let on = value
                .as_bool()
                .ok_or_else(|| anyhow!("sandbox is true or false"))?;
            edit::set_sandbox(ws, on)?;
            if !on {
                // Windows: the folders get their usual labels back now, not at the next call.
                crate::sandbox::release(ws).map_err(|e| anyhow!(e))?;
            }
            Ok(format!(
                "Commands now run {}.",
                if on {
                    "in a sandbox"
                } else {
                    "without a sandbox"
                }
            ))
        }
        k if k.starts_with("profile.") => {
            let name = &k["profile.".len()..];
            let folder = text(value)?;
            edit::set_model_profile(ws, name, &folder)?;
            Ok(if folder.trim().is_empty() {
                format!("{name} keeps its sign-in in its usual folder.")
            } else {
                format!("{name} keeps its sign-in in {}.", folder.trim())
            })
        }
        "check" => {
            let c = text(value)?;
            edit::set_check(ws, &c)?;
            Ok(format!("Runs are now checked with: {}", c.trim()))
        }
        "model" => {
            let m = text(value)?;
            edit::set_model(ws, &m)?;
            Ok(format!("The model is now {m}."))
        }
        "route.auto" | "route.pick" | "route.hidden" | "route.above_pick_usd_per_day" => {
            set_route(&k_of(key), value)
        }
        "escalate.auto" => {
            let on = value
                .as_bool()
                .ok_or_else(|| anyhow!("escalate.auto is true or false"))?;
            edit::set_escalate_auto(ws, on)?;
            Ok(format!(
                "A failed check now {}.",
                if on {
                    "steps up a size by itself"
                } else {
                    "stops and asks you"
                }
            ))
        }
        k => {
            let Some((table, key, empty)) = choice_key(k) else {
                bail!("{k:?} is not a setting that can be changed here");
            };
            let w = text(value)?;
            if key.starts_with("effort") && !is_level(w.trim()) && !w.trim().is_empty() {
                bail!("{:?} is not an effort level", w.trim());
            }
            edit::set_choice(ws, &edit::Choice { table, key, empty }, &w)?;
            Ok("Saved.".to_string())
        }
    }
}

fn k_of(key: &str) -> String {
    key.trim_start_matches("route.").to_string()
}

/// What Auto may route to and spend, and which models the picker shows: `[route] auto`, `pick`,
/// `hidden` (lists of model names) and `above_pick_usd_per_day` (dollars), saved in the user's
/// settings file only (a project may not set them).
pub fn set_route(key: &str, value: &Value) -> Result<String> {
    let name_ok = |n: &str| {
        !n.is_empty()
            && n.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    let toml_value = match key {
        "above_pick_usd_per_day" => {
            let v = value
                .as_f64()
                .filter(|v| *v >= 0.0)
                .ok_or_else(|| anyhow!("the daily amount is a number of dollars, 0 or more"))?;
            toml::Value::Float(v)
        }
        "auto" | "pick" | "hidden" => {
            let list = value
                .as_array()
                .ok_or_else(|| anyhow!("route.{key} takes a list of model names"))?;
            let mut names: Vec<toml::Value> = Vec::new();
            for n in list {
                let n = n.as_str().unwrap_or("").trim();
                if !name_ok(n) && crate::discovery::entry(n).is_none() {
                    bail!("{n:?} is not a model name");
                }
                if !names.iter().any(|x| x.as_str() == Some(n)) {
                    names.push(toml::Value::String(n.to_string()));
                }
            }
            toml::Value::Array(names)
        }
        k => bail!("route.{k} is not a setting that can be changed here"),
    };
    let edit = crate::userprefs::UserEdit::begin()?;
    let after = edit::with_value(&edit.before, "route", key, &toml_value.to_string());
    Config::parse(&after).context("the setting could not be saved")?;
    edit.commit(&after)?;
    Ok("Saved in your own settings.".to_string())
}

/// The effort levels Claude Code takes (`claude --effort`).
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// The thinking levels pi takes (`pi --thinking`, from `pi --help`).
pub const PI_THINKING: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// A pi model whose server only switches thinking on or off (`thinking_format =
/// "qwen-chat-template"`: pi sends `enable_thinking` and nothing of the level), so only the two
/// levels that make a difference are offered.
pub const ON_OFF_THINKING: [&str; 2] = ["off", "high"];

/// A pi model on a server that takes a real level (`thinking_format = "qwen-effort"`: pi sends
/// `reasoning_effort`): the four levels it has.
pub const QWEN_EFFORT_THINKING: [&str; 4] = ["off", "low", "high", "xhigh"];

/// An effort or thinking level some model takes.
pub fn is_level(level: &str) -> bool {
    EFFORTS.contains(&level)
        || PI_THINKING.contains(&level)
        || matches!(level, "ultra" | "persistent" | "none")
}

/// The levels a model takes and whether they only switch thinking on or off. Every picker shows
/// these and every call is held to them ([`Levels::to_send`]): one list per harness and model.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Levels {
    pub levels: Vec<String>,
    pub on_off: bool,
}

impl Levels {
    fn of(levels: &[&str], on_off: bool) -> Self {
        Self {
            levels: levels.iter().map(|l| l.to_string()).collect(),
            on_off,
        }
    }

    /// Claude Code's own levels (`claude --effort`).
    pub fn claude() -> Self {
        Self::of(&EFFORTS, false)
    }

    /// The levels of a model entry of your own on `backend`: Claude Code's for an entry Claude
    /// Code runs on Anthropic's own service; none for one on another server (it fixes its own
    /// `effort`); pi's thinking levels, only off and on when its server takes no level
    /// (`thinking_format = "qwen-chat-template"`: pi sends `enable_thinking` and nothing more).
    pub fn of_entry(backend: &str, base_url: &str, thinking_format: &str) -> Self {
        match backend {
            "pi" if thinking_format == "qwen-chat-template" => Self::of(&ON_OFF_THINKING, true),
            "pi" if thinking_format == "qwen-effort" => Self::of(&QWEN_EFFORT_THINKING, false),
            "pi" => Self::of(&PI_THINKING, false),
            "" | "claude" if base_url.is_empty() => Self::claude(),
            _ => Self::default(),
        }
    }

    /// The level a call sends for `chosen`: the level itself when the model takes it; for an
    /// on/off model, off or on; else the nearest level it takes. `None`: nothing chosen, a word
    /// no model takes, or a model without levels (it keeps its own setting).
    pub fn to_send(&self, chosen: &str) -> Option<String> {
        let chosen = chosen.trim();
        if chosen.is_empty() || self.levels.is_empty() {
            return None;
        }
        if self.levels.iter().any(|l| l == chosen) {
            return Some(chosen.to_string());
        }
        if self.on_off && is_level(chosen) {
            let off = matches!(chosen, "off" | "none");
            return self
                .levels
                .iter()
                .find(|l| (l.as_str() == "off") == off)
                .cloned();
        }
        let at = PI_THINKING.iter().position(|l| *l == chosen)?;
        self.levels
            .iter()
            .filter_map(|l| Some((PI_THINKING.iter().position(|x| x == l)?, l)))
            .min_by_key(|(i, _)| i.abs_diff(at))
            .map(|(_, l)| l.clone())
    }
}

/// Whether a model entry of your own (`[models.<name>]`) only turns thinking on or off.
pub fn thinking_on_off(entry: &Value) -> bool {
    entry_levels(entry).on_off
}

/// [`Levels::of_entry`] of a model entry given as structured data.
fn entry_levels(entry: &Value) -> Levels {
    let word = |k: &str| entry[k].as_str().unwrap_or_default();
    Levels::of_entry(word("backend"), word("base_url"), word("thinking_format"))
}

/// The word settings of Models & effort: key to `(table, key, may be empty)`.
fn choice_key(k: &str) -> Option<(&'static str, &'static str, bool)> {
    Some(match k {
        "chat.effort" => ("chat", "effort", true),
        "route.small" => ("route", "small", false),
        "route.medium" => ("route", "medium", false),
        "route.large" => ("route", "large", true),
        "route.effort_small" => ("route", "effort_small", true),
        "route.effort_medium" => ("route", "effort_medium", true),
        "route.effort_large" => ("route", "effort_large", true),
        "plan.model" => ("plan", "model", true),
        "plan.effort" => ("plan", "effort", true),
        _ => return None,
    })
}

/// Resolve Auto for views that receive only the structured settings.
pub fn auto_setting(config: &Value) -> String {
    let cfg = Config {
        route: serde_json::from_value(config["route"].clone()).unwrap_or_default(),
        ..Config::default()
    };
    crate::autoroute::current(&cfg, None)
}

/// The effort levels a model setting can take, from `prism.toml` as structured data: the
/// levels of Claude Code for a Claude model; pi's thinking levels for a model of your own that
/// pi runs (only off and on when its server takes no level); none for a Claude Code entry on
/// another server (it fixes its own `effort`) and for a backend that is not Claude Code. `auto`
/// and an empty setting use the first visible Auto entry.
pub fn effort_levels(config: &Value, model: &str) -> Vec<String> {
    let auto;
    let model = if matches!(model, "" | "auto") {
        auto = auto_setting(config);
        if auto.is_empty() {
            return vec![];
        }
        &auto
    } else {
        model
    };
    if crate::discovery::entry(model).is_some() {
        return crate::discovery::cached(model)
            .map(|m| m.efforts)
            .unwrap_or_default();
    }
    let entry = &config["models"][model];
    if entry.is_object() {
        return entry_levels(entry).levels;
    }
    let backend = config["backend"].as_str().unwrap_or("claude");
    let kind = config["backends"][backend]["kind"].as_str().unwrap_or("");
    if backend != "claude" && !kind.is_empty() && kind != "claude-cli" {
        return vec![];
    }
    EFFORTS.map(String::from).to_vec()
}

/// One row of a chat's model picker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelChoice {
    #[serde(default)]
    pub harness: String,
    #[serde(default)]
    pub images: Option<bool>,
    /// What the chat is set to: `auto`, a family, or a model of your own.
    pub value: String,
    /// Its words: "Auto", "Sonnet", or the name of a model of your own.
    pub label: String,
    /// The model id it runs now (what run records name), empty when unknown.
    #[serde(default)]
    pub id: String,
    /// The model it runs now, for people ("Haiku 4.5"); for a model of your own its real model
    /// id ("qwen4-35b-a3b"), so you see exactly what runs; empty when the catalogue does not say.
    pub name: String,
    /// A model of your own (`[models.<name>]` in a settings file).
    pub own: bool,
    /// The effort levels it takes (none: it has no effort of its own). For a model pi runs,
    /// pi's thinking levels.
    pub efforts: Vec<String>,
    /// Its thinking is only on or off (`off` and one level that means on).
    #[serde(default)]
    pub on_off: bool,
    /// Its whole context window in tokens ([`model_window`]): what the chat's context bar and
    /// the handoff suggestion measure against.
    #[serde(default)]
    pub window: u64,
    /// The picker offers it (not switched off, and on `[route] pick` when that names models).
    /// A model above the picker is reached only through Auto's cost card.
    #[serde(default = "yes")]
    pub pick: bool,
    /// Its place on `[route] auto` (0 = the first Auto uses); `None` when Auto never routes to it.
    #[serde(default)]
    pub auto: Option<usize>,
}

fn yes() -> bool {
    true
}

/// The whole context window of a model setting (`auto` is the small size, a family, an id or a
/// model of your own): its entry's `context_window` when set, else the model catalogue's, else
/// 200k.
pub fn model_window(config: &Config, setting: &str) -> u64 {
    match own_window(config, setting) {
        Ok(w) => w,
        Err(id) => {
            let m = models::Models::new(config);
            let r = m.resolve(crate::claude::PROVIDER, &id);
            m.catalogue()
                .find(crate::claude::PROVIDER, &r.id)
                .map(|x| x.context)
                .filter(|c| *c > 0)
                .unwrap_or(crate::compaction::DEFAULT_WINDOW)
        }
    }
}

/// The window of a chat on `setting` whose CLI reported `answered` as the model that answers.
/// What the user set on their entry (or a server reported for it) comes first; the catalogue's
/// size for the reported id only when the setting has none, then the setting's own.
pub fn answered_window(config: &Config, setting: &str, answered: Option<&str>) -> u64 {
    if own_window(config, setting).is_err() {
        if let Some(w) = answered.and_then(|id| catalogue_window(config, id)) {
            return w;
        }
    }
    model_window(config, setting)
}

/// A setting's window when it does not come from the catalogue: `Err` holds the id to look up.
fn own_window(config: &Config, setting: &str) -> Result<u64, String> {
    let auto;
    let setting = if setting.is_empty() || setting == "auto" {
        auto = crate::autoroute::current(config, None);
        if auto.is_empty() {
            return Ok(0);
        }
        auto.as_str()
    } else {
        setting
    };
    if let Some(m) = crate::discovery::cached(setting).filter(|m| m.context > 0) {
        return Ok(m.context);
    }
    let mut id = setting.to_string();
    if let Some(e) = config.model_entry(setting) {
        if e.context_window > 0 {
            return Ok(e.context_window);
        }
        if e.is_other_harness() || !e.base_url.is_empty() {
            return Ok(crate::compaction::DEFAULT_WINDOW);
        }
        if !e.model.is_empty() {
            id = e.model.clone();
        }
    }
    Err(id)
}

/// The context window the model catalogue gives a model id a Claude CLI reported, when it lists
/// exactly that id.
fn catalogue_window(config: &Config, id: &str) -> Option<u64> {
    models::Models::new(config)
        .catalogue()
        .find(crate::claude::PROVIDER, id)
        .map(|m| m.context)
        .filter(|c| *c > 0)
}

fn route(config: &Config, key: &str) -> String {
    config
        .model_entry(key)
        .map(|e| e.backend)
        .filter(|x| !x.is_empty())
        .unwrap_or_else(|| "claude".into())
}

/// What a chat's Model and effort picker offers, and the defaults a chat starts on.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatChoices {
    #[serde(default)]
    pub harnesses: Vec<String>,
    /// `[ui] show_models`: whether the picker shows.
    pub show: bool,
    /// The chat's model setting (`model` at the top of prism.toml).
    pub model: String,
    /// `[chat] effort` (empty: the backend's own default).
    pub effort: String,
    /// Auto first, then the families, then the models of your own.
    pub models: Vec<ModelChoice>,
    /// `[route] auto`, as Auto uses it (cheapest first).
    #[serde(default)]
    pub auto: Vec<String>,
    /// `[route] pick` and `hidden` as written (empty pick: every model).
    #[serde(default)]
    pub pick: Vec<String>,
    #[serde(default)]
    pub hidden: Vec<String>,
    /// The daily cap on Auto's spend above the picker, and what was spent today.
    #[serde(default)]
    pub above_pick_usd_per_day: f64,
    #[serde(default)]
    pub spent_above_pick_today: f64,
}

/// The picker of a chat: Auto (named by its initial model), the families of the catalogue, and the models
/// of your own from the effective settings, each with the effort levels it takes.
pub fn chat_choices(ws: &Workspace) -> Result<ChatChoices> {
    choices_for(ws, None, false)
}

/// Only query a list after a harness is selected or saved.
pub fn choices_for(ws: &Workspace, harness: Option<&str>, refresh: bool) -> Result<ChatChoices> {
    let config = Config::load(ws)?;
    let toml_text = crate::userprefs::layered(ws)?.0;
    let structured = toml::from_str::<toml::Value>(&toml_text)
        .ok()
        .and_then(|v| serde_json::to_value(v).ok())
        .unwrap_or(Value::Null);
    let harnesses = crate::discovery::installed_names(&config);
    let mut extra = Vec::new();
    if let Some(h) = harness {
        if !harnesses.iter().any(|x| x == h) {
            bail!("unknown harness {h}")
        }
        if h != "claude" {
            extra = crate::discovery::list(h, refresh)?
        } else if refresh {
            models::Models::refreshed(&config);
        }
    } else {
        for setting in [
            &config.model,
            &config.route.small,
            &config.route.medium,
            &config.route.large,
            &config.plan.model,
        ] {
            if let Some(e) = crate::discovery::entry(setting) {
                if !extra
                    .iter()
                    .any(|m| m.value.starts_with(&format!("{}:", e.backend)))
                {
                    extra.extend(crate::discovery::list(&e.backend, false).unwrap_or_default());
                }
            }
        }
    }
    let catalogue = harness.is_none_or(|h| h == "claude");
    let rows = if catalogue {
        model_rows(ws, &config).unwrap_or_default()
    } else {
        vec![]
    };
    let named = |family: &str| {
        rows.iter()
            .find(|r| r.family == family)
            .map(|r| r.name.clone())
            .unwrap_or_default()
    };
    let capital = |s: &str| {
        let mut c = s.chars();
        c.next()
            .map(|x| x.to_uppercase().collect::<String>() + c.as_str())
            .unwrap_or_default()
    };
    let efforts = |m: &str| effort_levels(&structured, m);
    let initial = crate::autoroute::current(&config, None);
    // A model of your own is named by the model id its entry runs.
    let own_id = |name: &str| -> Option<String> {
        let e = &structured["models"][name];
        e.is_object().then(|| {
            e["model"]
                .as_str()
                .filter(|m| !m.is_empty())
                .unwrap_or(name)
                .to_string()
        })
    };
    let initial_own = own_id(&initial);
    let mut models = vec![ModelChoice {
        harness: route(&config, &initial),
        images: None,
        value: "auto".into(),
        label: "Auto".into(),
        id: initial_own.clone().unwrap_or_else(|| {
            rows.iter()
                .find(|r| r.family == initial)
                .map(|r| r.id.clone())
                .unwrap_or_else(|| initial.clone())
        }),
        name: initial_own.unwrap_or_else(|| {
            if initial.is_empty() {
                return crate::templates::message(None, "auto_unavailable", &[]);
            }
            let n = named(&initial);
            if n.is_empty() {
                capital(&crate::words::model_name(&initial))
            } else {
                n
            }
        }),
        own: false,
        efforts: efforts(&initial),
        on_off: thinking_on_off(&structured["models"][&initial]),
        window: if catalogue {
            model_window(&config, &initial)
        } else {
            0
        },
        pick: true,
        auto: None,
    }];
    for r in &rows {
        models.push(ModelChoice {
            harness: "claude".into(),
            images: None,
            value: r.family.clone(),
            label: capital(&r.family),
            id: r.id.clone(),
            name: r.name.clone(),
            own: false,
            efforts: efforts(&r.family),
            on_off: false,
            window: model_window(&config, &r.family),
            pick: true,
            auto: None,
        });
    }
    if let Some(own) = structured["models"].as_object() {
        for (name, e) in own {
            if e.is_object() && harness.is_none_or(|h| route(&config, name) == h) {
                let id = own_id(name).unwrap_or_else(|| name.clone());
                models.push(ModelChoice {
                    harness: route(&config, name),
                    images: None,
                    value: name.clone(),
                    label: name.clone(),
                    id: id.clone(),
                    name: id,
                    own: true,
                    efforts: efforts(name),
                    on_off: thinking_on_off(e),
                    window: model_window(&config, name),
                    pick: true,
                    auto: None,
                });
            }
        }
    }
    // The harnesses this computer reaches: Antigravity's own model when agy is installed and
    // no entry names it.
    if !models.iter().any(|m| m.value == crate::agy::NAME) && crate::agy::installed() {
        models.push(ModelChoice {
            harness: "agy".into(),
            images: None,
            value: crate::agy::NAME.into(),
            label: crate::agy::NAME.into(),
            id: crate::agy::DEFAULT_MODEL.into(),
            name: crate::agy::DEFAULT_MODEL.into(),
            own: true,
            efforts: Vec::new(),
            on_off: false,
            window: model_window(&config, crate::agy::NAME),
            pick: true,
            auto: None,
        });
    }
    for m in extra {
        if config.models.entries.contains_key(&m.value) {
            continue;
        }
        let h = route(&config, &m.value);
        let label = if h == "pi" {
            format!(
                "{} · {}",
                m.name,
                m.value[3..].split('/').next().unwrap_or_default()
            )
        } else {
            m.name.clone()
        };
        if m.value == initial {
            models[0].name = m.name.clone();
            models[0].id = m.id.clone();
        }
        models.push(ModelChoice {
            harness: h,
            images: m.images,
            value: m.value,
            id: m.id,
            name: m.name,
            label,
            own: true,
            efforts: m.efforts,
            on_off: false,
            window: if m.context == 0 {
                crate::compaction::DEFAULT_WINDOW
            } else {
                m.context
            },
            pick: true,
            auto: None,
        });
    }
    let auto = crate::autoroute::auto_list(&config);
    for m in models.iter_mut().filter(|m| m.value != "auto") {
        m.pick = !crate::autoroute::above_pick(&config, &m.value);
        m.auto = auto.iter().position(|a| a == &m.value);
    }
    Ok(ChatChoices {
        harnesses,
        show: config.show_models(),
        model: config.model.clone(),
        effort: config.chat.effort.clone(),
        models,
        auto,
        pick: config.route.pick.clone(),
        hidden: config.route.hidden.clone(),
        above_pick_usd_per_day: config.route.above_pick_usd_per_day,
        spent_above_pick_today: crate::autoroute::spent_above_pick_today(),
    })
}

/// Add to a list: `text` is `NAME | description` (`NAME COMMAND [ARGS]` or `NAME URL` for MCP,
/// one line of fact for memory).
pub fn add(ws: &Workspace, section: &str, text: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() {
        bail!("there is nothing to add");
    }
    // `NAME | description | extra`: an agent's model.
    let mut fields = text.splitn(3, '|').map(str::trim);
    let name = fields.next().unwrap_or("");
    let desc = fields.next().unwrap_or("");
    let extra = fields.next().unwrap_or("");
    let added = |n: &str| format!("Added {n}.");
    match section {
        "mcp" => {
            if let Some(first) = text.split_whitespace().next() {
                crate::workspace::check_name(first)?;
            }
            let parts: Vec<&str> = text.split_whitespace().collect();
            match parts.as_slice() {
                [name, url] if url.starts_with("http://") || url.starts_with("https://") => {
                    mcp::add_http(ws, name, url)?;
                    Ok(added(name))
                }
                [name, cmd, args @ ..] => {
                    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
                    mcp::add_stdio(ws, name, cmd, &args, &[])?;
                    Ok(added(name))
                }
                _ => bail!("give NAME COMMAND [ARGS] or NAME URL"),
            }
        }
        "agents" => agents::new_agent(ws, name, desc, (!extra.is_empty()).then_some(extra), &[])
            .map(|_| added(name)),
        "skills" => skills::new_skill(ws, name, desc).map(|_| added(name)),
        "extensions" => crate::ext::new_extension(ws, name)
            .map(|_| format!("Added {name}. It is not trusted yet: read it, then trust it.")),
        "memory" => memory::add(ws, text).map(|_| "Kept as a rule.".to_string()),
        other => bail!("{other:?} is not a list"),
    }
}

/// Remove an item of a list (`key` is a name, or a line number for memory).
pub fn remove(ws: &Workspace, section: &str, key: &str) -> Result<String> {
    match section {
        "mcp" => mcp::remove(ws, key)?,
        "agents" => edit::remove_agent(ws, key)?,
        "skills" => edit::remove_skill(ws, key)?,
        "extensions" => edit::remove_extension(ws, key)?,
        "memory" => {
            memory::forget(ws, key.parse::<usize>()?)?;
        }
        other => bail!("{other:?} is not a list"),
    }
    Ok(format!("Removed {key}."))
}

/// Trust the extensions as they are. `seen` is what the person read: file name to code hash. When
/// given, the code must still be exactly that, so nothing changed after it was looked at is
/// trusted; trusting is always an explicit act, never a side effect of anything else.
pub fn trust(ws: &Workspace, seen: Option<&BTreeMap<String, String>>) -> Result<String> {
    if let Some(seen) = seen {
        for e in read(ws)?.extensions {
            if seen.get(&e.file).is_none_or(|h| *h != e.hash) {
                bail!(
                    "{} is not the code that was shown (it changed, or was not shown); look at it again",
                    e.file
                );
            }
        }
    }
    let names = trust::trust_extensions(ws)?;
    Ok(if names.is_empty() {
        "There is no extension to trust.".to_string()
    } else {
        format!("Trusted {}.", names.join(", "))
    })
}

/// Pin a model family to its current id, or stop pinning it. `target` is a family, or
/// `role:NAME` for one agent's own model setting.
pub fn pin(ws: &Workspace, target: &str, pin: bool) -> Result<String> {
    let config = Config::load(ws)?;
    let Some(provider) = backend::provider_of(&config, &config.backend) else {
        bail!("This backend has no model list.");
    };
    let m = models::Models::new(&config);
    if let Some(role) = target.strip_prefix("role:") {
        return if pin {
            let family = agents::list(ws)?
                .into_iter()
                .find(|a| a.name == role)
                .and_then(|a| a.model)
                .unwrap_or_default();
            models::pin(ws, &m, provider, &family, Some(role))
                .map(|id| format!("Pinned {role} to {id}."))
        } else {
            models::unpin(ws, &m, provider, None, Some(role))
                .map(|_| format!("{role} follows the newest model again."))
        };
    }
    let family = target;
    if pin {
        models::pin(ws, &m, provider, family, None).map(|id| format!("Pinned {family} to {id}."))
    } else {
        models::unpin(ws, &m, provider, Some(family), None).map(|done| {
            if done.is_empty() {
                "Nothing was pinned.".to_string()
            } else {
                format!("Stopped pinning {}.", done.join(", "))
            }
        })
    }
}

/// What a reload found, as it crosses the wire.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReloadReport {
    /// `(item, what changed)`.
    pub changes: Vec<(String, String)>,
    pub unchanged: Vec<String>,
    /// A live session must restart (with resume) to use the change.
    pub restart: bool,
    pub reasons: Vec<String>,
    pub warnings: Vec<String>,
}

impl From<&Report> for ReloadReport {
    fn from(r: &Report) -> Self {
        Self {
            changes: r
                .changes
                .iter()
                .map(|c| (c.item.name().to_string(), c.summary.clone()))
                .collect(),
            unchanged: r.unchanged.iter().map(|i| i.name().to_string()).collect(),
            restart: r.restart,
            reasons: r.reasons.clone(),
            warnings: r.warnings.clone(),
        }
    }
}

/// `items` as names (`all` or none: every item).
pub fn parse_items(names: &[String]) -> Result<Vec<Item>> {
    if names.is_empty() {
        return Ok(Item::ALL.to_vec());
    }
    let mut out = Vec::new();
    for n in names {
        out.extend(Item::parse_list(n).ok_or_else(|| anyhow!("unknown item {n:?}"))?);
    }
    out.dedup();
    Ok(out)
}

/// One item the person can add to a message: `skill:NAME`, `design:NAME`, `memory`, ...
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextItem {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

pub fn context_items(ws: &Workspace) -> Result<Vec<ContextItem>> {
    Ok(crate::context::entries(ws)?
        .into_iter()
        .map(|e| ContextItem {
            name: e.name,
            description: e.description,
        })
        .collect())
}

/// The item's text wrapped for a message, and its load recorded.
pub fn context_item(ws: &Workspace, name: &str) -> Result<String> {
    let text = crate::context::load(ws, name)?;
    let _ = crate::context::record_load(ws, name, text.len());
    Ok(crate::context::wrap(name, &text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_picker_and_sign_in_follow_the_actual_chat_destination() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::at(d.path());
        crate::init::init(d.path()).unwrap();
        let prefs = d.path().join("prefs");
        std::fs::create_dir(&prefs).unwrap();
        crate::userprefs::TEST_PREFS.with(|t| *t.borrow_mut() = Some(prefs.clone()));
        std::fs::write(
            prefs.join("prism.toml"),
            r#"
[route]
auto = ["lab"]
[models.lab]
backend = "pi"
provider = "local"
model = "local-7b"
context_window = 45678
"#,
        )
        .unwrap();
        let choices = chat_choices(&ws).unwrap();
        let row = &choices.models[0];
        assert_eq!(row.id, "local-7b");
        assert_eq!(row.name, "local-7b");
        assert_eq!(row.window, 45678);
        assert_eq!(row.efforts, PI_THINKING);
        let setup = read(&ws).unwrap();
        assert_eq!(setup.answering, "Lab");
        assert!(setup.other_backend);
        assert_eq!(effort_levels(&setup.config, "auto"), PI_THINKING);
    }
}
