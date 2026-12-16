//! Resolving model settings against the catalogue: a family word stands for the newest model of
//! that family (the Claude CLI takes the word itself and picks it); a full id is pinned and passed
//! as-is. Also pinning, unpinning and fallbacks.

use crate::agents;
use crate::catalogue::{self, Catalogue, Loaded, Model};
use crate::config::Config;
use crate::workspace::Workspace;
use anyhow::{bail, Context, Result};
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// A model setting after resolution.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    /// What is passed to the backend.
    pub id: String,
    /// Set when the setting was a family word (so a rejected model may fall back).
    pub family: Option<String>,
    pub pinned: bool,
    /// The catalogue lists this model (or, for a family, some model of it).
    pub known: bool,
}

/// `[models] catalogue_ttl_hours` as a duration.
fn ttl_of(config: &Config) -> Duration {
    Duration::from_secs(config.models.catalogue_ttl_hours.saturating_mul(3600))
}

/// The catalogue plus the lazily learned availability, loaded on first use.
pub struct Models {
    url: String,
    ttl: Duration,
    loaded: OnceLock<Loaded>,
    warned: Mutex<HashSet<String>>,
}

impl Models {
    /// Catalogue fetched (or read from the cache) on first use.
    pub fn new(config: &Config) -> Self {
        Self {
            url: config.models.catalogue_url.clone(),
            ttl: ttl_of(config),
            loaded: OnceLock::new(),
            warned: Mutex::new(HashSet::new()),
        }
    }

    /// A fixed catalogue (no fetching).
    pub fn with_catalogue(catalogue: Catalogue) -> Self {
        let m = Self {
            url: String::new(),
            ttl: ttl_of(&Config::default()),
            loaded: OnceLock::new(),
            warned: Mutex::new(HashSet::new()),
        };
        let _ = m.loaded.set(Loaded {
            catalogue,
            warning: None,
        });
        m
    }

    fn loaded(&self) -> &Loaded {
        self.loaded.get_or_init(|| {
            let l = catalogue::load(&self.url, self.ttl, false);
            if let Some(w) = &l.warning {
                eprintln!("warning: {w}");
            }
            l
        })
    }

    /// Fetch the catalogue again now, ignoring the cache age. Returns a warning if it failed.
    pub fn refreshed(config: &Config) -> (Self, Option<String>) {
        let l = catalogue::load(&config.models.catalogue_url, ttl_of(config), true);
        let warning = l.warning.clone();
        let m = Self::with_catalogue(l.catalogue);
        (m, warning)
    }

    pub fn catalogue(&self) -> &Catalogue {
        &self.loaded().catalogue
    }

    /// A pinned id or a family word? Full ids carry digits or are listed in the catalogue.
    fn is_pinned(&self, provider: &str, setting: &str) -> bool {
        self.catalogue().find(provider, setting).is_some()
            || setting.chars().any(|c| c.is_ascii_digit())
    }

    /// Models of `family` not known to be unavailable, newest first.
    fn family_models(&self, provider: &str, family: &str) -> Vec<&Model> {
        let mut v: Vec<&Model> = self
            .catalogue()
            .models(provider)
            .iter()
            .filter(|m| catalogue::in_family(&m.id, family))
            .filter(|m| catalogue::availability(&m.id) != Some(false))
            .collect();
        v.sort_by(|a, b| {
            b.release_date
                .cmp(&a.release_date)
                .then_with(|| b.id.cmp(&a.id))
        });
        v
    }

    /// Resolve a model setting for `provider`.
    pub fn resolve(&self, provider: &str, setting: &str) -> Resolved {
        let setting = setting.trim();
        if self.is_pinned(provider, setting) {
            return Resolved {
                id: setting.to_string(),
                family: None,
                pinned: true,
                known: self.catalogue().find(provider, setting).is_some(),
            };
        }
        let newest = self
            .family_models(provider, setting)
            .first()
            .map(|m| m.id.clone());
        Resolved {
            known: newest.is_some(),
            id: newest.unwrap_or_else(|| setting.to_string()),
            family: Some(setting.to_string()),
            pinned: false,
        }
    }

    /// A one-line warning (once per id) when a pinned id is missing from the catalogue.
    pub fn pin_warning(&self, r: &Resolved) -> Option<String> {
        if !r.pinned || r.known || self.catalogue().is_empty() {
            return None;
        }
        let first = self.warned.lock().ok()?.insert(r.id.clone());
        first.then(|| {
            format!(
                "pinned model {} is not in the model catalogue; still using it (check `prism models`)",
                r.id
            )
        })
    }

    /// The advisor and fingerprint baseline: the cheapest of the newest available model of each
    /// family (so a retired old model never sets the price).
    pub fn cheapest_available(&self, provider: &str) -> Option<&Model> {
        self.ranked_available(provider).into_iter().next()
    }

    /// The newest available model of each family, priced ones only, cheapest first (see
    /// [`catalogue::rank_by_price`]). Models marked unavailable are skipped, so the next newest of
    /// their family takes their place.
    pub fn ranked_available(&self, provider: &str) -> Vec<&Model> {
        let mut fams: Vec<String> = self
            .catalogue()
            .models(provider)
            .iter()
            .filter_map(|m| catalogue::family_of(&m.id))
            .collect();
        fams.sort();
        fams.dedup();
        catalogue::rank_by_price(
            fams.iter()
                .filter_map(|f| self.family_models(provider, f).into_iter().next()),
        )
    }

    /// After `rejected` was refused: the next-cheapest available model of the same family, else the
    /// newest model of the next family up by input price. Pinned models never fall back.
    pub fn fallback(&self, provider: &str, rejected: &str, family: &str) -> Option<Resolved> {
        let cat = self.catalogue();
        // A family word the CLI resolved itself stands for the newest model of the family.
        let newest = self.family_models(provider, family).first().copied();
        let rejected = match newest {
            Some(m) if rejected == family => m.id.as_str(),
            _ => rejected,
        };
        let price = |id: &str| cat.find(provider, id).and_then(|m| m.input);
        let same: Vec<&Model> = self
            .family_models(provider, family)
            .into_iter()
            .filter(|m| m.id != rejected)
            .collect();
        if let Some(m) = catalogue::rank_by_price(same.iter().copied()).first() {
            return Some(self.of_model(m, family));
        }
        let floor = price(rejected)?;
        let next = self
            .families(provider)
            .into_iter()
            .filter(|(f, m)| f != family && m.input.is_some_and(|p| p > floor))
            .min_by(|a, b| {
                a.1.input
                    .partial_cmp(&b.1.input)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.0.cmp(&b.0))
            })?;
        Some(self.of_model(&next.1, &next.0))
    }

    fn of_model(&self, m: &Model, family: &str) -> Resolved {
        Resolved {
            id: m.id.clone(),
            family: Some(family.to_string()),
            pinned: false,
            known: true,
        }
    }

    /// Families of the provider, each with its newest available model, cheapest family first.
    pub fn families(&self, provider: &str) -> Vec<(String, Model)> {
        let mut fams: Vec<String> = self
            .catalogue()
            .models(provider)
            .iter()
            .filter_map(|m| catalogue::family_of(&m.id))
            .collect();
        fams.sort();
        fams.dedup();
        let mut rows: Vec<(String, Model)> = fams
            .into_iter()
            .filter_map(|f| {
                let m = self.family_models(provider, &f).first().copied()?.clone();
                Some((f, m))
            })
            .collect();
        rows.sort_by(|a, b| {
            a.1.input
                .partial_cmp(&b.1.input)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        rows
    }
}

// ---- where models are set in the workspace ----

/// One place a model is set: where, and the setting.
#[derive(Debug, Clone, PartialEq)]
pub struct Site {
    pub place: String,
    pub setting: String,
}

/// Every model setting in `prism.toml` (default, council) and agent frontmatter.
pub fn sites(ws: &Workspace, config: &Config) -> Result<Vec<Site>> {
    let mut out = vec![Site {
        place: "prism.toml: model".into(),
        setting: config.model.clone(),
    }];
    if let Some(c) = &config.council {
        for m in c.members.iter().chain(std::iter::once(&c.chair)) {
            let who = if m.name.is_empty() { &m.agent } else { &m.name };
            out.push(Site {
                place: format!("prism.toml: council {who}"),
                setting: m.model.clone(),
            });
        }
    }
    for a in agents::list(ws)? {
        if let Some(m) = a.model {
            out.push(Site {
                place: format!("agents/{}.md", a.name),
                setting: m,
            });
        }
    }
    Ok(out)
}

/// Replace every `model = "<from>"` in TOML text with `<to>`; returns the new text and the count.
pub fn replace_toml_model(text: &str, from: &str, to: &str) -> (String, usize) {
    let mut out = String::new();
    let mut n = 0;
    for line in text.split_inclusive('\n') {
        let mut rest = line;
        while let Some(i) = find_model_key(rest) {
            let after = &rest[i + "model".len()..];
            let trimmed = after.trim_start();
            let value = trimmed
                .strip_prefix('=')
                .map(str::trim_start)
                .and_then(|v| v.strip_prefix('"'))
                .and_then(|v| v.strip_prefix(from))
                .filter(|v| v.starts_with('"'));
            match value {
                Some(tail) => {
                    out.push_str(&rest[..i]);
                    out.push_str(&format!("model = \"{to}\""));
                    rest = &tail[1..];
                    n += 1;
                }
                None => {
                    out.push_str(&rest[..i + "model".len()]);
                    rest = after;
                }
            }
        }
        out.push_str(rest);
    }
    (out, n)
}

/// Byte index of the next `model` that is a whole key (not part of `submodel`).
fn find_model_key(s: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = s[from..].find("model") {
        let at = from + i;
        let before_ok = s[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'));
        if before_ok {
            return Some(at);
        }
        from = at + "model".len();
    }
    None
}

/// Set (or with `None`, keep) the `model:` frontmatter line of an agent file.
fn set_agent_model(ws: &Workspace, agent: &str, from: Option<&str>, to: &str) -> Result<bool> {
    crate::workspace::check_name(agent)?;
    let path = ws.agents_dir().join(format!("{agent}.md"));
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("agent {agent}: reading {}", path.display()))?;
    let mut changed = false;
    let mut in_front = false;
    let mut seen_model = false;
    let mut out = String::new();
    for (i, line) in text.split_inclusive('\n').enumerate() {
        if line.trim_end() == "---" {
            if i == 0 {
                in_front = true;
            } else if in_front {
                if !seen_model && from.is_none() {
                    out.push_str(&format!("model: {to}\n"));
                    changed = true;
                }
                in_front = false;
            }
        } else if in_front && line.trim_start().starts_with("model:") {
            seen_model = true;
            let current = line
                .split_once(':')
                .map_or("", |(_, v)| v.trim().trim_matches(['"', '\'']));
            if from.is_none_or(|f| f == current) && current != to {
                out.push_str(&format!("model: {to}\n"));
                changed = true;
                continue;
            }
        }
        out.push_str(line);
    }
    if changed {
        std::fs::write(&path, out)?;
    }
    Ok(changed)
}

/// Write the currently resolved id of `family` into `prism.toml` (every `model = "<family>"`),
/// or, with `role`, into that agent's frontmatter. Returns the pinned id.
pub fn pin(
    ws: &Workspace,
    models: &Models,
    provider: &str,
    family: &str,
    role: Option<&str>,
) -> Result<String> {
    let r = models.resolve(provider, family);
    if r.pinned || !r.known {
        bail!(
            "{family:?} is not a model family the catalogue knows; run `prism models` for the list"
        );
    }
    match role {
        Some(agent) => {
            if !set_agent_model(ws, agent, None, &r.id)? {
                bail!("agent {agent} already has model {}", r.id);
            }
        }
        None => {
            let path = ws.config_path();
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            let (new, n) = replace_toml_model(&text, family, &r.id);
            if n == 0 {
                bail!("prism.toml has no `model = \"{family}\"` to pin");
            }
            std::fs::write(&path, new)?;
        }
    }
    Ok(r.id)
}

/// Revert pinned ids the catalogue knows back to their family word, in `prism.toml` and agent
/// files (or only `role`'s file, or only ids of `family`). Returns what was reverted.
pub fn unpin(
    ws: &Workspace,
    models: &Models,
    provider: &str,
    family: Option<&str>,
    role: Option<&str>,
) -> Result<Vec<String>> {
    let config = Config::load(ws)?;
    let mut done = Vec::new();
    for site in sites(ws, &config)? {
        let id = site.setting.as_str();
        let Some(fam) = models
            .catalogue()
            .find(provider, id)
            .and_then(|_| catalogue::family_of(id))
        else {
            continue;
        };
        if family.is_some_and(|f| f != fam) {
            continue;
        }
        let agent = site
            .place
            .strip_prefix("agents/")
            .and_then(|a| a.strip_suffix(".md"));
        match (agent, role) {
            (Some(a), r) if r.is_none_or(|r| r == a) => {
                if set_agent_model(ws, a, Some(id), &fam)? {
                    done.push(format!("agents/{a}.md: {id} -> {fam}"));
                }
            }
            (None, None) => {
                let path = ws.config_path();
                let text = std::fs::read_to_string(&path)?;
                let (new, n) = replace_toml_model(&text, id, &fam);
                if n > 0 {
                    std::fs::write(&path, new)?;
                    done.push(format!("prism.toml: {id} -> {fam}"));
                }
            }
            _ => {}
        }
    }
    done.dedup();
    Ok(done)
}

/// Whether a chat's model setting names a model its backend offers, from what Prism already
/// holds (no fetching): its `[models]` entry, the harness's list as this process last read it,
/// or the cached catalogue for Claude. `Some(false)` only when such a list says no; `None` when
/// nothing can tell (no list read yet, a word Claude Code may know as its own alias).
pub fn chat_model_known(cfg: &Config, setting: &str) -> Option<bool> {
    known_with(cfg, setting, || {
        catalogue::cached(&cfg.models.catalogue_url)
    })
}

fn known_with(
    cfg: &Config,
    setting: &str,
    cached: impl FnOnce() -> Option<Catalogue>,
) -> Option<bool> {
    let setting = setting.trim();
    if matches!(setting, "" | "auto") || cfg.models.entries.contains_key(setting) {
        return Some(true);
    }
    if cfg.model_entry(setting).is_some() {
        // `pi:`, `codex:`, `opencode:` or `agy:` (or the built-in agy): the harness's list, if
        // one was read.
        return match setting.split_once(':') {
            Some((h, _)) if crate::discovery::has_list(h) => {
                Some(crate::discovery::cached(setting).is_some())
            }
            _ => None,
        };
    }
    let provider = crate::backend::provider_of(cfg, &cfg.backend)?;
    let catalogue = cached()?;
    // `opus[1m]`: the context-size suffix is Claude Code's.
    let id = setting.split('[').next().unwrap_or(setting);
    let listed = catalogue.find(provider, id).is_some()
        || catalogue
            .models(provider)
            .iter()
            .any(|m| catalogue::in_family(&m.id, id));
    if listed {
        Some(true)
    } else if id.chars().any(|c| c.is_ascii_digit()) {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models() -> Models {
        Models::with_catalogue(
            Catalogue::parse(
                r#"{"p":{"models":{
              "v-small-2":{"release_date":"2026-02-01","cost":{"input":1.0}},
              "v-small-1":{"release_date":"2025-01-01","cost":{"input":1.5}},
              "v-big-1":{"release_date":"2026-01-01","cost":{"input":5.0}}}}}"#,
            )
            .unwrap(),
        )
    }

    #[test]
    fn a_refused_family_word_falls_back_past_its_newest_model() {
        let m = models();
        // The word stood for the newest model of its family: the older one is tried next.
        let next = m.fallback("p", "small", "small").unwrap();
        assert_eq!(next.id, "v-small-1");
        // With no other model of the family, the next family up by price.
        let only = Models::with_catalogue(
            Catalogue::parse(
                r#"{"p":{"models":{"v-small-2":{"cost":{"input":1.0}},"v-big-1":{"cost":{"input":5.0}}}}}"#,
            )
            .unwrap(),
        );
        assert_eq!(only.fallback("p", "small", "small").unwrap().id, "v-big-1");
    }

    #[test]
    fn replaces_whole_model_keys_only() {
        let t = "model = \"sonnet\"\nsubmodel = \"sonnet\"\n{ name = \"a\", model = \"sonnet\", agent = \"x\" }\n# model = \"opus\"\n";
        let (out, n) = replace_toml_model(t, "sonnet", "ID-1");
        assert_eq!(n, 2);
        assert!(out.starts_with("model = \"ID-1\"\nsubmodel = \"sonnet\""));
        assert!(out.contains("{ name = \"a\", model = \"ID-1\", agent"));
        assert!(out.contains("# model = \"opus\""));
    }

    /// F11: a name its backend does not offer is refused from what Prism holds; what cannot be
    /// told passes.
    #[test]
    fn chat_model_names_are_checked_against_what_prism_holds() {
        let cat = Catalogue::parse(
            r#"{"anthropic":{"models":{"claude-haiku-5-5":{"name":"Haiku 5.5"},"claude-sonnet-5-5":{"name":"Sonnet 5.5"}}}}"#,
        )
        .unwrap();
        let mut cfg = Config::default();
        cfg.models.entries.insert(
            "qwen4-35b-a3b".into(),
            crate::config::ModelEntry {
                base_url: "http://127.0.0.1:1/v1".into(),
                ..Default::default()
            },
        );
        let known = |m: &str| known_with(&cfg, m, || Some(cat.clone()));
        for ok in [
            "auto",
            "",
            "haiku",
            "sonnet[1m]",
            "claude-haiku-5-5",
            "qwen4-35b-a3b",
        ] {
            assert_eq!(known(ok), Some(true), "{ok}");
        }
        for bad in ["claude-haiku-9-9", "qwen5"] {
            assert_eq!(known(bad), Some(false), "{bad}");
        }
        // A word Claude Code may know itself, and anything without a catalogue, passes.
        assert_eq!(known("opusplan"), None);
        assert_eq!(known_with(&cfg, "qwen5", || None), None);
        // A harness's name passes until its list has been read.
        assert_eq!(known("codex:gpt-9-nope-unread"), None);
    }
}
