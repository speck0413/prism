//! Resolve chat compaction targets in tokens. Claude accepts whole percentages of a 100k window.

use crate::catalogue;
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;

pub const CLI_WINDOW: u64 = 100_000;
const DEFAULT_TRIGGER: u64 = 60_000;

/// Round down so the requested point is never delayed by rounding.
pub fn percent(tokens: u64) -> u64 {
    (tokens / (CLI_WINDOW / 100)).clamp(1, 99)
}

/// The context size the dashboard measures a session's peak context against.
pub const DEFAULT_WINDOW: u64 = 200_000;

/// What the backend is asked to do for one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Compaction {
    /// Leave the backend's own default.
    #[default]
    Default,
    /// Auto-compact with this window (tokens).
    Window(u64),
    /// Never auto-compact.
    Off,
}

/// A `window` value in `prism.toml`: tokens or `"off"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Window {
    /// The prism sets no window: the CLI uses its own default, as stock does.
    #[default]
    Off,
    Tokens(u64),
}

impl<'de> Deserialize<'de> for Window {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Tokens(u64),
            Word(String),
        }
        match Raw::deserialize(d)? {
            Raw::Tokens(n) => Ok(Self::Tokens(n)),
            Raw::Word(w) => match w.trim().to_ascii_lowercase().as_str() {
                // The removed `auto` mode reads as off: the CLI's own window.
                "auto" | "off" => Ok(Self::Off),
                other => Err(serde::de::Error::custom(format!(
                    "compaction window {other:?}: expected a token count or \"off\""
                ))),
            },
        }
    }
}

impl Window {
    /// A frontmatter value: tokens or `off` (`auto`, removed, reads as off).
    pub fn parse(text: &str) -> Result<Self, String> {
        let t = text.trim();
        if let Ok(n) = t.parse::<u64>() {
            return Ok(Self::Tokens(n));
        }
        match t.to_ascii_lowercase().as_str() {
            "auto" | "off" => Ok(Self::Off),
            _ => Err(format!(
                "compaction {t:?}: expected a token count or \"off\""
            )),
        }
    }
}

/// A per-task or per-agent setting that beats the config, and where it was written.
#[derive(Debug, Clone, PartialEq)]
pub struct Override {
    pub window: Window,
    /// `task 0001 frontmatter` or `agent tdd-red frontmatter`.
    pub source: String,
}

impl Override {
    pub fn parse(text: &str, source: String) -> anyhow::Result<Self> {
        let window = Window::parse(text).map_err(|e| anyhow::anyhow!("{source}: {e}"))?;
        Ok(Self { window, source })
    }
}

/// `[compaction.<family-or-id>]`.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Default)]
#[serde(default)]
pub struct Entry {
    pub window: Window,
}

/// `[compaction]`: the default and per-model entries.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct CompactionConfig {
    pub default: Window,
    #[serde(flatten)]
    pub models: BTreeMap<String, Entry>,
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            default: Window::Tokens(DEFAULT_TRIGGER),
            models: BTreeMap::new(),
        }
    }
}

/// The compaction asked of one model and where that came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Effective {
    pub compaction: Compaction,
    pub source: String,
    /// Requested trigger in tokens, after rounding to whole percentages.
    pub trigger: Option<u64>,
}

impl Effective {
    /// `compaction: 52307 (tier ...)`, as `models` and `doctor` print it.
    pub fn describe(&self) -> String {
        let what = match self.compaction {
            Compaction::Default => "default".to_string(),
            Compaction::Window(n) => n.to_string(),
            Compaction::Off => "off".to_string(),
        };
        format!("compaction: {what} ({})", self.source)
    }
}

/// The entry for `model`: its exact id, else a family word of the id (`haiku`).
fn entry<'a>(cfg: &'a CompactionConfig, model: &str) -> Option<(&'a str, Entry)> {
    cfg.models
        .get_key_value(model)
        .or_else(|| {
            cfg.models
                .iter()
                .find(|(k, _)| catalogue::in_family(model, k))
        })
        .map(|(k, e)| (k.as_str(), *e))
}

/// Share of the context window used for Pi chats.
pub const CHAT_COMPACT_PERCENT: u64 = 70;
/// The lowest point a model entry's own window may move a Claude chat's compaction to: below
/// it Claude Code compacts on every turn (its own base context is about 9k tokens), so a smaller
/// window leaves the setting alone.
pub const ENTRY_COMPACT_FLOOR: u64 = 30_000;
/// The share of the window at which a handoff is suggested.
pub const CHAT_HANDOFF_PERCENT: u64 = 60;

/// Resolve the setting for `model` (a resolved id). Precedence: the task's or agent's own
/// setting (`over`), then `[compaction.<family-or-id>]`, then `[compaction] default`.
pub fn effective(cfg: &CompactionConfig, model: &str, over: Option<&Override>) -> Effective {
    let (window, place) = match (over, entry(cfg, model)) {
        (Some(o), _) => (o.window, o.source.clone()),
        (None, Some((key, e))) => (e.window, format!("config [compaction.{key}]")),
        // Earlier init templates wrote "off" as the default. Keep those chats below 100k too.
        (None, None) if cfg.default == Window::Off => {
            (Window::Tokens(DEFAULT_TRIGGER), "chat default".to_string())
        }
        (None, None) => (cfg.default, "config [compaction] default".to_string()),
    };
    match window {
        // "off" asks the backend for nothing: the CLI's own window, exactly like stock.
        Window::Off => Effective {
            compaction: Compaction::Default,
            source: format!("{place}: off, the CLI's own window"),
            trigger: None,
        },
        Window::Tokens(n) => Effective {
            compaction: Compaction::Window(n),
            source: place,
            trigger: Some(percent(n) * (CLI_WINDOW / 100)),
        },
    }
}

/// `prism.toml` text with `[compaction.<key>] window = <tokens>` set; other text is untouched.
pub fn set_window(text: &str, key: &str, tokens: u64) -> String {
    let bare = key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let name = if bare {
        key.to_string()
    } else {
        format!("\"{}\"", key.replace('"', "\\\""))
    };
    let header = format!("[compaction.{name}]");
    let line = format!("window = {tokens}");
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let Some(start) = lines.iter().position(|l| l.trim() == header) else {
        let mut out = text.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.is_empty() {
            out.push('\n');
        }
        return format!("{out}{header}\n{line}\n");
    };
    let end = lines[start + 1..]
        .iter()
        .position(|l| l.trim_start().starts_with('['))
        .map_or(lines.len(), |i| start + 1 + i);
    let existing = (start + 1..end).find(|&i| {
        let t = lines[i].trim_start();
        t.strip_prefix("window")
            .is_some_and(|r| r.trim_start().starts_with('='))
    });
    match existing {
        Some(i) => lines[i] = line,
        None => lines.insert(start + 1, line),
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Whether a chat that has been quiet since `last_done` (seconds, as `topics::now`) should be
/// compacted now in the background: it is long enough (`[chat] idle_compact_tokens`), has been
/// idle `[chat] idle_compact_minutes`, and is still inside the prompt cache's window (so the
/// compaction reads cached tokens). `ttl_1h` is the cache tier the last turn wrote: a short
/// (five minute) cache is never warm for that long. One rule for every front end.
pub fn idle_due(
    cfg: &crate::config::Config,
    now: u64,
    last_done: u64,
    tokens: u64,
    ttl_1h: Option<bool>,
) -> bool {
    let mins = cfg.chat.idle_compact_minutes;
    let warm = if ttl_1h == Some(false) {
        300
    } else {
        cfg.topics.warm_secs
    };
    let idle = now.saturating_sub(last_done);
    !(mins == 0
        || last_done == 0
        || tokens < cfg.chat.idle_compact_tokens
        || idle < mins * 60
        || idle >= warm)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_parses_tokens_and_off_and_rejects_other_words() {
        let c: CompactionConfig =
            toml::from_str("default = \"off\"\n[haiku]\nwindow = 90000\n[x-1]\nwindow = \"auto\"")
                .unwrap();
        assert_eq!(c.default, Window::Off);
        assert_eq!(c.models["haiku"].window, Window::Tokens(90000));
        // The removed auto mode reads as off.
        assert_eq!(c.models["x-1"].window, Window::Off);
        assert!(toml::from_str::<CompactionConfig>("default = \"sometimes\"").is_err());
        assert_eq!(CompactionConfig::default().default, Window::Tokens(60000));
        assert_eq!(Window::parse(" 5000 "), Ok(Window::Tokens(5000)));
        assert!(Override::parse("sometimes", "t".into()).is_err());
    }

    #[test]
    fn explicit_config_beats_the_default_and_a_model_id_beats_its_family() {
        let cfg: CompactionConfig =
            toml::from_str("[haiku]\nwindow = 1000\n[v-haiku-9]\nwindow = 2000").unwrap();
        let e = effective(&cfg, "v-haiku-9", None);
        assert_eq!(e.compaction, Compaction::Window(2000));
        assert!(e.source.contains("[compaction.v-haiku-9]"));
        assert_eq!(e.trigger, Some(2000));
        let e = effective(&cfg, "v-haiku-8", None);
        assert_eq!(e.compaction, Compaction::Window(1000));
        let off: CompactionConfig = toml::from_str("default = \"off\"").unwrap();
        let e = effective(&off, "m", None);
        assert_eq!(e.compaction, Compaction::Window(60000));
        assert_eq!(
            effective(&CompactionConfig::default(), "m", None).trigger,
            Some(60000)
        );
    }

    #[test]
    fn overrides_beat_config() {
        let cfg: CompactionConfig = toml::from_str("[haiku]\nwindow = 1000").unwrap();
        let o = Override::parse("off", "task 0001 frontmatter".into()).unwrap();
        let e = effective(&cfg, "v-haiku-9", Some(&o));
        assert_eq!(e.compaction, Compaction::Default);
        assert!(e.source.starts_with("task 0001 frontmatter: off"));
    }

    #[test]
    fn chat_targets_use_whole_percentages_below_the_price_step() {
        for (tokens, pct) in [
            (0, 1),
            (40000, 40),
            (61999, 61),
            (100000, 99),
            (u64::MAX, 99),
        ] {
            assert_eq!(percent(tokens), pct);
        }
    }

    #[test]
    fn set_window_replaces_inserts_and_appends() {
        let base = "model = \"x\"\n[checks]\ntest = \"t\"\n";
        let added = set_window(base, "haiku", 90_000);
        assert!(
            added.ends_with("\n[compaction.haiku]\nwindow = 90000\n"),
            "{added}"
        );
        let again = set_window(&added, "haiku", 50_000);
        assert_eq!(again.matches("[compaction.haiku]").count(), 1);
        assert!(again.contains("window = 50000") && !again.contains("90000"));
        let bare = "[compaction.haiku]\nnote = 1\n[other]\na = 1\n";
        let inserted = set_window(bare, "haiku", 7);
        assert!(
            inserted.starts_with("[compaction.haiku]\nwindow = 7\nnote = 1\n"),
            "{inserted}"
        );
        let quoted = set_window("", "gpt-4.1", 5);
        assert!(quoted.contains("[compaction.\"gpt-4.1\"]"));
        crate::config::Config::parse(&quoted).unwrap();
        crate::config::Config::parse(&again).unwrap();
    }

    #[test]
    fn idle_compaction_needs_length_quiet_and_a_warm_cache() {
        let cfg = crate::config::Config::default();
        let (mins, tokens) = (cfg.chat.idle_compact_minutes, cfg.chat.idle_compact_tokens);
        let at = |idle_min: u64, t: u64, ttl| {
            idle_due(&cfg, 1_000_000 + idle_min * 60, 1_000_000, t, ttl)
        };
        assert!(at(mins, tokens, None));
        assert!(!at(mins - 1, tokens, None), "not quiet long enough");
        assert!(!at(mins, tokens - 1, None), "too short to be worth it");
        assert!(!at(mins + 600, tokens, None), "the cache has gone cold");
        // A five minute cache is cold long before the quiet time.
        assert!(!at(mins, tokens, Some(false)));
        assert!(
            !idle_due(&cfg, 5, 0, tokens, None),
            "nothing has been said yet"
        );
    }
}
