//! Per-model auto-compaction settings: what to ask the backend for, where the number came from,
//! and the calibration that corrects it. The backend applies the result (claude: an environment
//! variable); this module only decides.

use crate::catalogue;
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

/// Measured with claude 2.1.333: a window of 40000 compacted at 65000 tokens. Used to estimate where
/// an explicit window fires until the model has calibration points of its own.
pub const PROBE_SETTING: u64 = 40_000;
pub const PROBE_TRIGGER: u64 = 65_000;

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
            default: Window::Off,
            models: BTreeMap::new(),
        }
    }
}

/// One measured fact: with `setting` on `model`, compaction fired at `observed_pre_tokens`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, Deserialize)]
pub struct Point {
    pub model: String,
    pub setting: u64,
    pub observed_pre_tokens: u64,
    #[serde(default)]
    pub ts: String,
}

pub fn calibration_path() -> PathBuf {
    catalogue::cache_dir().join("compaction-calibration.jsonl")
}

/// The calibration points of `model`, oldest first.
pub fn points(model: &str) -> Vec<Point> {
    std::fs::read_to_string(calibration_path())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Point>(l).ok())
        .filter(|p| p.model == model)
        .collect()
}

/// Remember that compaction under `setting` fired at `observed_pre_tokens`.
pub fn record(model: &str, setting: u64, observed_pre_tokens: u64) {
    let point = Point {
        model: model.to_string(),
        setting,
        observed_pre_tokens,
        ts: crate::engine::now_iso(),
    };
    let path = calibration_path();
    let _ = std::fs::create_dir_all(catalogue::cache_dir());
    if let (Ok(mut f), Ok(line)) = (
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path),
        serde_json::to_string(&point),
    ) {
        let _ = writeln!(f, "{line}");
    }
}

/// The compaction asked of one model and where that came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Effective {
    pub compaction: Compaction,
    pub source: String,
    /// The context size compaction is meant to fire at (the observed or estimated trigger of an
    /// explicit window); `None` when it never fires or is the CLI's own.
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

/// Everything `effective` weighs besides the config.
#[derive(Debug, Clone, Default)]
pub struct Inputs<'a> {
    pub points: &'a [Point],
    /// A task's or agent's own setting.
    pub over: Option<&'a Override>,
}

/// What an explicit window of `n` tokens is expected to fire at: the observed trigger of that
/// setting, else scaled by the best observed ratio (or the probe's 65000/40000).
fn expected_trigger(n: u64, points: &[Point]) -> u64 {
    if let Some(p) = points.iter().rev().find(|p| p.setting == n) {
        return p.observed_pre_tokens;
    }
    let (set, trig) = points
        .iter()
        .min_by_key(|p| p.observed_pre_tokens)
        .map_or((PROBE_SETTING, PROBE_TRIGGER), |p| {
            (p.setting, p.observed_pre_tokens)
        });
    (u128::from(n) * u128::from(trig) / u128::from(set.max(1))) as u64
}

/// Where a chat's conversation shortens itself, as a share of the model's whole window (owner,
/// 2026-12-10: compaction at 70%, the handoff suggested at 60%).
pub const CHAT_COMPACT_PERCENT: u64 = 70;
/// The share of the window at which a handoff is suggested.
pub const CHAT_HANDOFF_PERCENT: u64 = 60;
/// Below this many tokens a chat's 70% point is left to the backend's own window (a model with a
/// tiny window would compact on every message).
pub const CHAT_MIN_TRIGGER: u64 = 20_000;

/// The window setting expected to fire at `trigger` tokens: the inverse of
/// [`expected_trigger`] (the best observed ratio, else the probe's 40000/65000).
pub fn setting_for_trigger(trigger: u64, points: &[Point]) -> u64 {
    let (set, trig) = points
        .iter()
        .min_by_key(|p| p.observed_pre_tokens)
        .map_or((PROBE_SETTING, PROBE_TRIGGER), |p| {
            (p.setting, p.observed_pre_tokens)
        });
    (u128::from(trigger) * u128::from(set) / u128::from(trig.max(1))) as u64
}

/// The compaction a chat asks of a backend that can set it, for a model whose whole window is
/// `window` tokens: an explicit setting stays as it is; otherwise the window that fires at 70%
/// (none for a model too small for that to make sense).
pub fn for_chat(current: Compaction, window: u64, points: &[Point]) -> Compaction {
    if current != Compaction::Default {
        return current;
    }
    let trigger = window * CHAT_COMPACT_PERCENT / 100;
    if trigger < CHAT_MIN_TRIGGER {
        return Compaction::Default;
    }
    Compaction::Window(setting_for_trigger(trigger, points))
}

/// Resolve the setting for `model` (a resolved id). Precedence: the task's or agent's own
/// setting (`inputs.over`), then `[compaction.<family-or-id>]`, then `[compaction] default`.
pub fn effective(cfg: &CompactionConfig, model: &str, inputs: &Inputs) -> Effective {
    let (window, place) = match (inputs.over, entry(cfg, model)) {
        (Some(o), _) => (o.window, o.source.clone()),
        (None, Some((key, e))) => (e.window, format!("config [compaction.{key}]")),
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
            trigger: Some(expected_trigger(n, inputs.points)),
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
        assert_eq!(CompactionConfig::default().default, Window::Off);
        assert_eq!(Window::parse(" 5000 "), Ok(Window::Tokens(5000)));
        assert!(Override::parse("sometimes", "t".into()).is_err());
    }

    #[test]
    fn explicit_config_beats_the_default_and_a_model_id_beats_its_family() {
        let cfg: CompactionConfig =
            toml::from_str("[haiku]\nwindow = 1000\n[v-haiku-9]\nwindow = 2000").unwrap();
        let e = effective(&cfg, "v-haiku-9", &Inputs::default());
        assert_eq!(e.compaction, Compaction::Window(2000));
        assert!(e.source.contains("[compaction.v-haiku-9]"));
        assert_eq!(e.trigger, Some(65_000 * 2000 / 40_000));
        let e = effective(&cfg, "v-haiku-8", &Inputs::default());
        assert_eq!(e.compaction, Compaction::Window(1000));
        let off: CompactionConfig = toml::from_str("default = \"off\"").unwrap();
        let e = effective(&off, "m", &Inputs::default());
        assert_eq!(e.compaction, Compaction::Default);
        assert!(e.describe().contains("off"), "{e:?}");
        assert_eq!(
            effective(&CompactionConfig::default(), "m", &Inputs::default()).compaction,
            Compaction::Default
        );
    }

    #[test]
    fn overrides_beat_config() {
        let cfg: CompactionConfig = toml::from_str("[haiku]\nwindow = 1000").unwrap();
        let o = Override::parse("off", "task 0001 frontmatter".into()).unwrap();
        let e = effective(
            &cfg,
            "v-haiku-9",
            &Inputs {
                over: Some(&o),
                ..Inputs::default()
            },
        );
        assert_eq!(e.compaction, Compaction::Default);
        assert!(e.source.starts_with("task 0001 frontmatter: off"));
    }

    #[test]
    fn a_chat_compacts_at_seventy_percent_unless_set_or_too_small() {
        // The probe: a setting of 40000 fires at 65000, so 140000 (70% of 200k) needs 86153.
        assert_eq!(
            for_chat(Compaction::Default, 200_000, &[]),
            Compaction::Window(86_153)
        );
        assert_eq!(
            expected_trigger(setting_for_trigger(140_000, &[]), &[]),
            139_998
        );
        assert_eq!(
            for_chat(Compaction::Window(90_000), 200_000, &[]),
            Compaction::Window(90_000)
        );
        assert_eq!(
            for_chat(Compaction::Default, 4_000, &[]),
            Compaction::Default
        );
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
}
