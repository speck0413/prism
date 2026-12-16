//! The model catalogue (models.dev by default): fetched with `curl`, cached for a day in the user
//! cache dir, parsed into per-provider model lists. No model id or version is known to the code.

use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Public catalogue of models, prices and limits.
pub const DEFAULT_URL: &str = "https://models.dev/api.json";
/// Overrides `[models] catalogue_url` (tests point it at a `file://` fixture).
pub const URL_ENV: &str = "PRISM_CATALOGUE_URL";
const FETCH_TIMEOUT_SECS: &str = "30";

/// One model of a provider. Prices are USD per million tokens.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// `YYYY-MM-DD` (sorts as text).
    pub release_date: String,
    pub context: u64,
    pub output_limit: u64,
    pub input: Option<f64>,
    pub output: Option<f64>,
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
    /// Prices that apply once a request's prompt passes a size (the catalogue's `cost.tiers`
    /// of type `context`), smallest size first.
    pub tiers: Vec<Tier>,
}

/// A price tier: from `above` prompt tokens on, these prices (USD per million tokens).
#[derive(Debug, Clone, PartialEq)]
pub struct Tier {
    pub above: u64,
    pub input: Option<f64>,
    pub cache_read: Option<f64>,
}

impl Model {
    /// The input and cache-read prices of a request whose prompt holds `tokens`: the highest
    /// tier it passes, else the base prices.
    pub fn prices_at(&self, tokens: u64) -> (Option<f64>, Option<f64>) {
        self.tiers
            .iter()
            .rev()
            .find(|t| tokens > t.above)
            .map(|t| (t.input.or(self.input), t.cache_read.or(self.cache_read)))
            .unwrap_or((self.input, self.cache_read))
    }
}

/// All providers' models.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Catalogue {
    providers: BTreeMap<String, Vec<Model>>,
}

impl Catalogue {
    /// Parse the catalogue JSON: provider id -> `{models: {id: {...}}}`.
    pub fn parse(text: &str) -> Result<Self> {
        let v: Value = serde_json::from_str(text).context("catalogue is not JSON")?;
        let Some(top) = v.as_object() else {
            bail!("catalogue is not a JSON object");
        };
        let mut providers = BTreeMap::new();
        for (pid, p) in top {
            let Some(models) = p["models"].as_object() else {
                continue;
            };
            let mut list: Vec<Model> = models
                .iter()
                .map(|(id, m)| Model {
                    id: m["id"].as_str().unwrap_or(id).to_string(),
                    name: m["name"].as_str().unwrap_or(id).to_string(),
                    release_date: m["release_date"].as_str().unwrap_or("").to_string(),
                    context: m["limit"]["context"].as_u64().unwrap_or(0),
                    output_limit: m["limit"]["output"].as_u64().unwrap_or(0),
                    input: m["cost"]["input"].as_f64(),
                    output: m["cost"]["output"].as_f64(),
                    cache_read: m["cost"]["cache_read"].as_f64(),
                    cache_write: m["cost"]["cache_write"].as_f64(),
                    tiers: tiers(&m["cost"]["tiers"]),
                })
                .collect();
            list.sort_by(|a, b| a.id.cmp(&b.id));
            providers.insert(pid.clone(), list);
        }
        Ok(Self { providers })
    }

    /// The provider's models (empty when unknown).
    pub fn models(&self, provider: &str) -> &[Model] {
        self.providers.get(provider).map_or(&[], Vec::as_slice)
    }

    /// The model with exactly this id.
    pub fn find(&self, provider: &str, id: &str) -> Option<&Model> {
        self.models(provider).iter().find(|m| m.id == id)
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }
}

/// The context-size tiers of a model's `cost.tiers`, smallest first.
fn tiers(v: &Value) -> Vec<Tier> {
    let mut out: Vec<Tier> = v
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["tier"]["type"].as_str() == Some("context"))
        .filter_map(|t| {
            Some(Tier {
                above: t["tier"]["size"].as_u64()?,
                input: t["input"].as_f64(),
                cache_read: t["cache_read"].as_f64(),
            })
        })
        .collect();
    out.sort_by_key(|t| t.above);
    out
}

/// The family word of a model id: the first purely alphabetic segment after the vendor segment
/// (`<vendor>-haiku-1-2` and `<vendor>-1-haiku-20240101` are both `haiku`).
pub fn family_of(id: &str) -> Option<String> {
    id.split('-')
        .skip(1)
        .find(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphabetic()))
        .map(str::to_string)
}

/// Whether `id` belongs to `family` (the family word is one of its segments after the vendor).
pub fn in_family(id: &str, family: &str) -> bool {
    id.split('-').skip(1).any(|s| s == family)
}

/// Models with a known input price, cheapest first (ties: output price, then id). A future router
/// and escalation use this; no tier order is hardcoded anywhere.
pub fn rank_by_price<'a>(models: impl IntoIterator<Item = &'a Model>) -> Vec<&'a Model> {
    let mut v: Vec<&Model> = models.into_iter().filter(|m| m.input.is_some()).collect();
    v.sort_by(|a, b| {
        let key = |m: &Model| (m.input.unwrap_or(0.0), m.output.unwrap_or(0.0));
        key(a)
            .partial_cmp(&key(b))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.id.cmp(&b.id))
    });
    v
}

// ---- cache directory, fetching ----

/// `$XDG_CACHE_HOME/prism`, else `~/.cache/prism` (`~` is `$HOME`, on Windows `%USERPROFILE%`:
/// without one the cache used to land in the folder the program ran in, i.e. the project).
pub fn cache_dir() -> PathBuf {
    let base = match std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        Some(x) => PathBuf::from(x),
        None => crate::rpc::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".cache"),
    };
    crate::compat::adopt_dir(&base.join("harness"), &base.join("prism"));
    base.join("prism")
}

/// The URL to fetch: the environment override, else the configured one.
pub fn url(configured: &str) -> String {
    std::env::var(URL_ENV)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| configured.to_string())
}

/// The cached copy of the catalogue from `configured` (any age), without fetching: `None` when
/// there is none.
pub fn cached(configured: &str) -> Option<Catalogue> {
    let dir = cache_dir();
    let stamp = std::fs::read_to_string(dir.join("catalogue.url")).ok()?;
    if stamp.trim() != url(configured) {
        return None;
    }
    let text = std::fs::read_to_string(dir.join("catalogue.json")).ok()?;
    Catalogue::parse(&text).ok().filter(|c| !c.is_empty())
}

/// Fetch `url` as text: `file://` paths are read directly, anything else goes through the `curl`
/// binary (no TLS dependency in prism itself).
pub fn fetch(url: &str) -> Result<String> {
    if let Some(path) = url.strip_prefix("file://") {
        return std::fs::read_to_string(path).with_context(|| format!("reading {path}"));
    }
    let out = crate::shell::background_command("curl")
        .args(["-fsSL", "--max-time", FETCH_TIMEOUT_SECS, url])
        .output()
        .context("running curl")?;
    if !out.status.success() {
        bail!(
            "curl {url} failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A loaded catalogue and a one-line warning when it is not fresh or missing.
#[derive(Debug, Clone, Default)]
pub struct Loaded {
    pub catalogue: Catalogue,
    pub warning: Option<String>,
}

/// Load the catalogue: the cached copy while it is under a day old and from the same URL;
/// otherwise fetch (a `file://` URL is always re-read) and cache. On any error the last copy is
/// used with a warning; with no copy the catalogue is empty (model families then pass through).
pub fn load(configured_url: &str, ttl: Duration, force: bool) -> Loaded {
    load_in(&cache_dir(), &url(configured_url), ttl, force)
}

fn load_in(dir: &Path, url: &str, ttl: Duration, force: bool) -> Loaded {
    let (data, stamp) = (dir.join("catalogue.json"), dir.join("catalogue.url"));
    let cached = || -> Option<Catalogue> {
        std::fs::read_to_string(&data)
            .ok()
            .and_then(|t| Catalogue::parse(&t).ok())
    };
    let same_url = std::fs::read_to_string(&stamp).is_ok_and(|u| u.trim() == url);
    let age = std::fs::metadata(&data)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok());
    let fresh = same_url && age.is_some_and(|a| a < ttl) && !url.starts_with("file://") && !force;
    if fresh {
        if let Some(catalogue) = cached() {
            return Loaded {
                catalogue,
                warning: None,
            };
        }
    }
    let fetched = fetch(url).and_then(|text| {
        let c = Catalogue::parse(&text)?;
        Ok((c, text))
    });
    match fetched {
        Ok((catalogue, text)) => {
            let _ = std::fs::create_dir_all(dir)
                .and_then(|()| std::fs::write(&data, text))
                .and_then(|()| std::fs::write(&stamp, url));
            Loaded {
                catalogue,
                warning: None,
            }
        }
        Err(e) => match cached() {
            Some(catalogue) => Loaded {
                catalogue,
                warning: Some(format!(
                    "model catalogue not refreshed ({e:#}); using the last copy"
                )),
            },
            None => Loaded {
                catalogue: Catalogue::default(),
                warning: Some(format!(
                    "model catalogue unavailable ({e:#}); model names are passed through as written"
                )),
            },
        },
    }
}

// ---- availability, learned lazily ----

/// `{model_id: {status, ts}}` in `<cache>/availability.json`.
fn availability_path() -> PathBuf {
    cache_dir().join("availability.json")
}

fn read_availability() -> serde_json::Map<String, Value> {
    std::fs::read_to_string(availability_path())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// What the last call learned about a model: `Some(true)` available, `Some(false)` unavailable,
/// `None` never tried.
pub fn availability(id: &str) -> Option<bool> {
    read_availability()
        .get(id)
        .and_then(|v| v["status"].as_str())
        .map(|s| s == "available")
}

/// All models marked unavailable.
pub fn unavailable() -> Vec<String> {
    read_availability()
        .into_iter()
        .filter(|(_, v)| v["status"] == "unavailable")
        .map(|(k, _)| k)
        .collect()
}

/// Record the outcome of a call on `id`.
pub fn mark(id: &str, available: bool) {
    let entry = serde_json::json!({
        "status": if available { "available" } else { "unavailable" },
        "ts": crate::engine::now_iso(),
    });
    // A cache: one that does not parse starts again (nothing a person wrote is in it).
    let path = availability_path();
    let _ = crate::statefile::locked(&path, || {
        let mut map = read_availability();
        map.insert(id.to_string(), entry);
        crate::statefile::write(&path, Value::Object(map).to_string().as_bytes())
    });
}

#[cfg(test)]
mod tests {
    /// The default `[models] catalogue_ttl_hours`.
    const TTL: Duration = Duration::from_secs(24 * 60 * 60);
    use super::*;

    const SAMPLE: &str = r#"{"p":{"models":{
      "x-small-2":{"name":"S2","release_date":"2026-02-01","limit":{"context":100,"output":10},"cost":{"input":1.0,"output":5.0}},
      "x-small-1":{"name":"S1","release_date":"2025-01-01","limit":{"context":100,"output":10},"cost":{"input":0.5,"output":2.0}},
      "x-nocost":{"name":"N"}}},"q":{"name":"no models"}}"#;

    #[test]
    fn a_long_prompt_takes_the_price_of_its_tier() {
        let c = Catalogue::parse(
            r#"{"a":{"models":{"a-haiku-5":{"cost":{"input":0.1,"cache_read":0.01,
            "tiers":[{"input":0.5,"cache_read":0.05,"tier":{"type":"context","size":100000}}]}}}}}"#,
        )
        .unwrap();
        let m = c.find("a", "a-haiku-5").unwrap();
        assert_eq!(m.prices_at(100_000), (Some(0.1), Some(0.01)));
        assert_eq!(m.prices_at(100_001), (Some(0.5), Some(0.05)));
    }

    #[test]
    fn parses_models_and_skips_providers_without_them() {
        let c = Catalogue::parse(SAMPLE).unwrap();
        assert_eq!(c.models("p").len(), 3);
        assert!(c.models("q").is_empty());
        let m = c.find("p", "x-small-2").unwrap();
        assert_eq!((m.context, m.input, m.output), (100, Some(1.0), Some(5.0)));
        assert!(Catalogue::parse("[]").is_err());
    }

    #[test]
    fn families_come_from_the_id_segments() {
        assert_eq!(family_of("v-haiku-5-5").as_deref(), Some("haiku"));
        assert_eq!(family_of("v-3-5-haiku-20241022").as_deref(), Some("haiku"));
        assert_eq!(family_of("v-1-2"), None);
        assert!(in_family("v-3-5-haiku-20241022", "haiku"));
        assert!(!in_family("v-sonnet-4", "haiku"));
        assert!(
            !in_family("haiku-1", "haiku"),
            "the vendor segment is skipped"
        );
    }

    #[test]
    fn rank_by_price_orders_cheapest_first_and_drops_unpriced() {
        let c = Catalogue::parse(SAMPLE).unwrap();
        let ids: Vec<&str> = rank_by_price(c.models("p"))
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(ids, ["x-small-1", "x-small-2"]);
    }

    #[test]
    fn stale_copy_is_used_with_a_warning_when_the_fetch_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let good = tmp.path().join("c.json");
        std::fs::write(&good, SAMPLE).unwrap();
        let cache = tmp.path().join("cache");
        let url = format!("file://{}", good.display());
        let first = load_in(&cache, &url, TTL, false);
        assert!(first.warning.is_none());
        assert_eq!(first.catalogue.models("p").len(), 3);
        let second = load_in(&cache, "file:///nonexistent/c.json", TTL, false);
        assert_eq!(second.catalogue.models("p").len(), 3);
        assert!(second.warning.unwrap().contains("last copy"));
        let none = load_in(&tmp.path().join("empty"), "file:///nonexistent", TTL, false);
        assert!(none.catalogue.is_empty() && none.warning.is_some());
    }
}
