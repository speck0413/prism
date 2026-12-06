//! Per-model auto-compaction settings: what to ask the backend for, where the number came from,
//! and the calibration that corrects it. The backend applies the result (claude: an environment
//! variable); this module only decides.

use crate::catalogue::{self, Model};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

/// KNOWN STALE: the auto calibration (this probe ratio, `choose`, the calibration file) was
/// measured on an older CLI. With it, Sonnet got a window of 123076 and real runs compacted at
/// 89-107k where stock Claude Code never compacted; `choose` also reinforces itself. Hence
/// `[compaction] default = "off"` (no window env var). Recalibrate or remove: the owner's call.
///
/// Measured with claude 2.1.333: a window of 40000 compacted at 65000 tokens. Used to scale a
/// target down to a setting until the model has calibration points of its own.
pub const PROBE_SETTING: u64 = 40_000;
pub const PROBE_TRIGGER: u64 = 65_000;

/// The default for `[compaction] default_window`.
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

/// A `window` value in `harness.toml`: tokens, `"auto"` or `"off"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Window {
    Auto,
    /// The harness sets no window: the CLI uses its own default, as stock does.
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
                "auto" => Ok(Self::Auto),
                "off" => Ok(Self::Off),
                other => Err(serde::de::Error::custom(format!(
                    "compaction window {other:?}: expected a token count, \"auto\" or \"off\""
                ))),
            },
        }
    }
}

impl Window {
    /// A frontmatter value: tokens, `auto` or `off`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let t = text.trim();
        if let Ok(n) = t.parse::<u64>() {
            return Ok(Self::Tokens(n));
        }
        match t.to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "off" => Ok(Self::Off),
            _ => Err(format!(
                "compaction {t:?}: expected a token count, \"auto\" or \"off\""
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
    /// "auto" targets the context price tier minus this fraction.
    pub tier_margin: f64,
    /// "auto" without a price tier (and without a lower canary result) compacts at this many
    /// tokens: it keeps the context clean and the per-turn cost bounded.
    pub default_window: u64,
    #[serde(flatten)]
    pub models: BTreeMap<String, Entry>,
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            default: Window::Off,
            tier_margin: 0.15,
            default_window: DEFAULT_WINDOW,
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

/// How an `auto` target became a setting.
#[derive(Debug, Clone, PartialEq)]
pub enum Basis {
    /// The largest setting whose observed trigger is at most the target.
    Point { setting: u64, observed: u64 },
    /// No point at or below the target: the target scaled by the best observed ratio.
    Ratio { setting: u64, observed: u64 },
    /// No calibration: the target scaled by the probe's 40000/65000.
    Uncalibrated,
}

/// The setting that makes compaction fire near `target` tokens. KNOWN STALE (see
/// `PROBE_SETTING`): calibrated on an older CLI, and it reinforces its own past settings.
pub fn choose(target: u64, points: &[Point]) -> (u64, Basis) {
    let scale =
        |num: u64, den: u64| (u128::from(target) * u128::from(num) / u128::from(den.max(1))) as u64;
    if let Some(p) = points
        .iter()
        .filter(|p| p.observed_pre_tokens <= target)
        .max_by_key(|p| p.setting)
    {
        return (
            p.setting,
            Basis::Point {
                setting: p.setting,
                observed: p.observed_pre_tokens,
            },
        );
    }
    if let Some(p) = points.iter().min_by_key(|p| p.observed_pre_tokens) {
        return (
            scale(p.setting, p.observed_pre_tokens),
            Basis::Ratio {
                setting: p.setting,
                observed: p.observed_pre_tokens,
            },
        );
    }
    (scale(PROBE_SETTING, PROBE_TRIGGER), Basis::Uncalibrated)
}

/// The compaction asked of one model and where that came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Effective {
    pub compaction: Compaction,
    pub source: String,
    /// The context size compaction is meant to fire at (the target "auto" aimed for, else the
    /// observed or estimated trigger of an explicit window); `None` when it never fires or is
    /// the CLI's own.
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

/// The context size below which the canary measured every session passing: the largest
/// all-pass size under the first measured failure, rounded down to the report's step. `None`
/// without a measured failure or without such a size.
pub fn canary_limit(report: &crate::canary::Report) -> Option<u64> {
    let first_fail = report
        .rows
        .iter()
        .filter(|r| r.passed < r.tries_run)
        .map(|r| r.size)
        .min()?;
    let best = report
        .rows
        .iter()
        .filter(|r| r.size < first_fail && r.all_pass(report.tries))
        .map(|r| r.size)
        .max()?;
    let step = report.step.max(1);
    let rounded = best / step * step;
    (rounded > 0).then_some(rounded)
}

/// Everything `effective` weighs besides the config.
#[derive(Debug, Clone, Default)]
pub struct Inputs<'a> {
    /// The model's catalogue record.
    pub entry: Option<&'a Model>,
    pub points: &'a [Point],
    /// A task's or agent's own setting.
    pub over: Option<&'a Override>,
    /// See [`canary_limit`].
    pub canary: Option<u64>,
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

/// Resolve the setting for `model` (a resolved id). Precedence: the task's or agent's own
/// setting (`inputs.over`), then `[compaction.<family-or-id>]`, then `[compaction] default`.
pub fn effective(cfg: &CompactionConfig, model: &str, inputs: &Inputs) -> Effective {
    let (window, place) = match (inputs.over, entry(cfg, model)) {
        (Some(o), _) => (o.window, o.source.clone()),
        (None, Some((key, e))) => (e.window, format!("config [compaction.{key}]")),
        (None, None) => (cfg.default, "config [compaction] default".to_string()),
    };
    let explicit = place != "config [compaction] default" || cfg.default != Window::Auto;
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
        Window::Auto => {
            let (mut target, mut basis) = match inputs.entry.and_then(|m| m.context_tier) {
                Some(size) => {
                    let target = (size as f64 * (1.0 - cfg.tier_margin)).round() as u64;
                    (
                        target,
                        format!(
                            "tier {size} - {}% = {target}",
                            (cfg.tier_margin * 100.0).round()
                        ),
                    )
                }
                None => (
                    cfg.default_window,
                    format!(
                        "default_window {} (no context price tier)",
                        cfg.default_window
                    ),
                ),
            };
            if let Some(limit) = inputs.canary.filter(|l| *l < target) {
                target = limit;
                basis = format!("canary: every session passed up to {limit}, then one failed");
            }
            let (setting, how) = choose(target, inputs.points);
            let how = match how {
                Basis::Point { setting, observed } => {
                    format!("calibrated: setting {setting} fired at {observed}")
                }
                Basis::Ratio { setting, observed } => {
                    format!("calibrated by ratio {setting}/{observed}")
                }
                Basis::Uncalibrated => {
                    format!("uncalibrated, scaled by {PROBE_SETTING}/{PROBE_TRIGGER}")
                }
            };
            let lead = if explicit {
                format!("{place}: auto, ")
            } else {
                "auto: ".to_string()
            };
            Effective {
                compaction: Compaction::Window(setting),
                source: format!("{lead}{basis}, {how}"),
                trigger: Some(target),
            }
        }
    }
}

/// `harness.toml` text with `[compaction.<key>] window = <tokens>` set; other text is untouched.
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

/// The tier size in a catalogue cost object: the smallest `tiers[].tier` of type `context`.
pub fn context_tier(cost: &Value) -> Option<u64> {
    cost["tiers"]
        .as_array()?
        .iter()
        .filter(|t| t["tier"]["type"] == "context")
        .filter_map(|t| t["tier"]["size"].as_u64())
        .filter(|s| *s > 0)
        .min()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(setting: u64, observed: u64) -> Point {
        Point {
            model: "m".into(),
            setting,
            observed_pre_tokens: observed,
            ts: String::new(),
        }
    }

    fn model(tier: Option<u64>) -> Model {
        Model {
            id: "v-haiku-9".into(),
            name: String::new(),
            release_date: String::new(),
            context: 200_000,
            output_limit: 0,
            input: Some(1.0),
            output: None,
            cache_read: None,
            cache_write: None,
            context_tier: tier,
        }
    }

    #[test]
    fn window_parses_tokens_auto_and_off_and_rejects_other_words() {
        let c: CompactionConfig = toml::from_str(
            "default = \"off\"\ntier_margin = 0.2\n[haiku]\nwindow = 90000\n[x-1]\nwindow = \"auto\"",
        )
        .unwrap();
        assert_eq!(c.default, Window::Off);
        assert_eq!(c.tier_margin, 0.2);
        assert_eq!(c.models["haiku"].window, Window::Tokens(90000));
        assert_eq!(c.models["x-1"].window, Window::Auto);
        assert!(toml::from_str::<CompactionConfig>("default = \"sometimes\"").is_err());
        assert_eq!(CompactionConfig::default().default, Window::Off);
    }

    #[test]
    fn choose_prefers_the_largest_setting_at_or_below_the_target() {
        let pts = [pt(30_000, 50_000), pt(60_000, 80_000), pt(70_000, 90_000)];
        assert_eq!(choose(85_000, &pts).0, 60_000);
        assert_eq!(choose(80_000, &pts).0, 60_000);
        // Nothing at or below 45000: the best ratio (30000/50000) scales the target.
        assert_eq!(choose(45_000, &pts).0, 27_000);
        assert_eq!(choose(85_000, &[]), (52_307, Basis::Uncalibrated));
    }

    #[test]
    fn explicit_config_beats_auto_and_a_model_id_beats_its_family() {
        let cfg: CompactionConfig =
            toml::from_str("[haiku]\nwindow = 1000\n[v-haiku-9]\nwindow = 2000").unwrap();
        let m = model(Some(100_000));
        let with = |entry| Inputs {
            entry,
            ..Inputs::default()
        };
        let e = effective(&cfg, "v-haiku-9", &with(Some(&m)));
        assert_eq!(e.compaction, Compaction::Window(2000));
        assert!(e.source.contains("[compaction.v-haiku-9]"));
        let e = effective(&cfg, "v-haiku-8", &with(None));
        assert_eq!(e.compaction, Compaction::Window(1000));
    }

    #[test]
    fn auto_uses_the_tier_or_leaves_the_default() {
        let cfg: CompactionConfig = toml::from_str("default = \"auto\"").unwrap();
        let tiered = model(Some(100_000));
        let plain = model(None);
        let with = |entry| Inputs {
            entry,
            ..Inputs::default()
        };
        let e = effective(&cfg, "v-haiku-9", &with(Some(&tiered)));
        assert_eq!(e.compaction, Compaction::Window(52_307));
        assert_eq!(e.trigger, Some(85_000));
        assert!(
            e.source.contains("tier 100000 - 15% = 85000") && e.source.contains("uncalibrated")
        );
        let e = effective(&cfg, "v-haiku-9", &with(Some(&plain)));
        assert_eq!(e.compaction, Compaction::Window(123_076));
        assert_eq!(e.trigger, Some(200_000));
        assert!(e.describe().contains("default_window 200000"), "{e:?}");
        let off: CompactionConfig = toml::from_str("default = \"off\"").unwrap();
        let e = effective(&off, "m", &with(None));
        assert_eq!(e.compaction, Compaction::Default);
        assert!(e.describe().contains("off"), "{e:?}");
        assert_eq!(
            effective(&CompactionConfig::default(), "m", &with(None)).compaction,
            Compaction::Default
        );
    }

    #[test]
    fn overrides_beat_config_and_a_canary_limit_only_lowers() {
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
        let auto = Override::parse("auto", "agent x frontmatter".into()).unwrap();
        let plain = model(None);
        let low = Inputs {
            entry: Some(&plain),
            over: Some(&auto),
            canary: Some(75_000),
            ..Inputs::default()
        };
        let e = effective(&cfg, "v-haiku-9", &low);
        assert_eq!(e.compaction, Compaction::Window(46_153));
        assert_eq!(e.trigger, Some(75_000));
        assert!(e.source.starts_with("agent x frontmatter: auto, canary"));
        let high = Inputs {
            canary: Some(300_000),
            ..low
        };
        assert_eq!(effective(&cfg, "v-haiku-9", &high).trigger, Some(200_000));
        assert!(Override::parse("sometimes", "t".into()).is_err());
        assert_eq!(Window::parse(" 5000 "), Ok(Window::Tokens(5000)));
    }

    #[test]
    fn canary_limit_is_the_largest_pass_below_the_first_failure_rounded_to_the_step() {
        let row = |size, run, passed| crate::canary::Row {
            size,
            tries_run: run,
            passed,
            ..Default::default()
        };
        let mut r = crate::canary::Report {
            step: 25_000,
            tries: 2,
            rows: vec![
                row(50_000, 2, 2),
                row(77_000, 2, 2),
                row(90_000, 2, 1),
                row(120_000, 2, 2),
            ],
            ..Default::default()
        };
        assert_eq!(canary_limit(&r), Some(75_000));
        r.rows.retain(|x| x.size != 90_000);
        assert_eq!(canary_limit(&r), None, "no failure measured");
        r.rows = vec![row(25_000, 2, 0)];
        assert_eq!(canary_limit(&r), None, "nothing passed below the failure");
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
    fn tier_is_the_smallest_context_tier() {
        let cost = serde_json::json!({"tiers": [
            {"tier": {"type": "context", "size": 200000}},
            {"tier": {"type": "context", "size": 100000}},
            {"tier": {"type": "other", "size": 5}}]});
        assert_eq!(context_tier(&cost), Some(100_000));
        assert_eq!(context_tier(&serde_json::json!({})), None);
    }
}
