//! A saved selection carries its route. Running it never depends on a warm list cache.
use crate::config::ModelEntry;
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub value: String,
    pub id: String,
    pub name: String,
    pub efforts: Vec<String>,
    pub context: u64,
    pub images: Option<bool>,
}

pub fn label(h: &str) -> &'static str {
    match h {
        "pi" => "pi",
        "agy" => "agy",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        _ => "Claude",
    }
}

pub fn binary(h: &str) -> String {
    match h {
        "pi" => crate::pi::binary(),
        "agy" => crate::agy::binary(),
        _ => std::env::var(format!("PRISM_{}_BIN", h.to_uppercase())).unwrap_or_else(|_| h.into()),
    }
}

pub fn installed(h: &str) -> bool {
    if h == "claude" {
        return crate::claude::cli::available("latest");
    }
    let b = binary(h);
    std::path::Path::new(&b).is_file()
        || crate::shell::find_on_path(&b, if cfg!(windows) { &["cmd", "exe"] } else { &[] })
            .is_some()
}

pub fn check(h: &str, provider: &str, id: &str) -> Result<()> {
    if matches!(h, "" | "claude" | "opencode") {
        return Ok(());
    }
    let anthropic = |s: &str| {
        let s = s.to_ascii_lowercase();
        s.contains("anthropic")
            || s.contains("claude")
            || s.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|w| matches!(w, "opus" | "sonnet" | "haiku" | "fable"))
    };
    if anthropic(provider) || anthropic(id) {
        bail!(
            "{}",
            crate::templates::message(None, "anthropic_route", &[])
        )
    }
    Ok(())
}

pub fn entry(value: &str) -> Option<ModelEntry> {
    let (h, rest) = value.split_once(':')?;
    let (provider, id) = match h {
        "pi" => rest.split_once('/')?,
        "opencode" | "codex" | "agy" => ("", rest),
        _ => return None,
    };
    Some(ModelEntry {
        backend: h.into(),
        model: id.into(),
        provider: provider.into(),
        ..Default::default()
    })
}

type Cache = HashMap<String, (Instant, Vec<Model>)>;
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);
/// Whether this process has read `h`'s model list (and so can tell a name it does not offer).
pub fn has_list(h: &str) -> bool {
    CACHE.lock().is_ok_and(|c| c.contains_key(h))
}

pub fn cached(value: &str) -> Option<Model> {
    let (h, _) = value.split_once(':')?;
    CACHE
        .lock()
        .ok()?
        .get(h)?
        .1
        .iter()
        .find(|m| m.value == value)
        .cloned()
}

/// Claude uses the existing catalogue in settings. Other lists come from the local CLI.
pub fn list(h: &str, refresh: bool) -> Result<Vec<Model>> {
    if !refresh {
        if let Some((at, rows)) = CACHE.lock().unwrap().get(h) {
            if at.elapsed() < Duration::from_secs(300) {
                return Ok(rows.clone());
            }
        }
    }
    // A listing that fails or comes back empty is tried once more: the CLI can be busy with
    // another of its own processes. An empty list is never kept.
    let rows = match fetch(h) {
        Ok(rows) if !rows.is_empty() => rows,
        _ => {
            std::thread::sleep(Duration::from_millis(400));
            let rows = fetch(h)?;
            if rows.is_empty() {
                bail!(
                    "{} listed no models. It may not be signed in; sign in, then press Refresh.",
                    label(h)
                )
            }
            rows
        }
    };
    CACHE
        .lock()
        .unwrap()
        .insert(h.into(), (Instant::now(), rows.clone()));
    Ok(rows)
}

fn fetch(h: &str) -> Result<Vec<Model>> {
    let args: &[&str] = match h {
        "codex" => &["debug", "models"],
        "opencode" | "agy" => &["models"],
        "pi" => &["--list-models"],
        _ => bail!("unknown harness {h}"),
    };
    let b = binary(h);
    let (program, prefix) = if h == "pi" {
        crate::pi::program_of(&b)
    } else {
        (b, vec![])
    };
    let out = crate::shell::background_command(program)
        .args(prefix)
        .args(args)
        .output()
        .with_context(|| format!("{h} {}", args.join(" ")))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        let why = why.trim();
        bail!(
            "{} could not list its models: {}",
            label(h),
            if why.is_empty() {
                format!("it exited with {}", out.status)
            } else {
                why.to_string()
            }
        )
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut rows = match h {
        "codex" => codex(&text)?,
        "pi" => text.lines().filter_map(pi).collect(),
        "opencode" => text
            .lines()
            .map(str::trim)
            .filter(|s| {
                s.split_once('/')
                    .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
                    && !s.contains(char::is_whitespace)
            })
            .map(|id| model(h, id))
            .collect(),
        _ => crate::agy::parse_models(&text)
            .iter()
            .map(|id| model(h, id))
            .collect(),
    };
    rows.retain(|m| check(h, "", &m.value).is_ok());
    Ok(rows)
}

fn model(h: &str, id: &str) -> Model {
    Model {
        value: format!("{h}:{id}"),
        id: id.into(),
        name: id.into(),
        efforts: vec![],
        context: 0,
        images: None,
    }
}

fn codex(text: &str) -> Result<Vec<Model>> {
    let v: Value = serde_json::from_str(text)?;
    Ok(v["models"]
        .as_array()
        .context("missing models")?
        .iter()
        .filter_map(|r| {
            if r["visibility"] == "hide" {
                return None;
            }
            let id = r["slug"].as_str()?;
            check("codex", r["provider"].as_str().unwrap_or_default(), id).ok()?;
            let mut m = model("codex", id);
            m.name = r["display_name"].as_str().unwrap_or(id).into();
            m.efforts = r["supported_reasoning_levels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| e.as_str().or_else(|| e["effort"].as_str()))
                .map(String::from)
                .collect();
            m.context = r["context_window"].as_u64().unwrap_or_default();
            m.images = r["input_modalities"]
                .as_array()
                .map(|a| a.iter().any(|x| x == "image"));
            Some(m)
        })
        .collect())
}

fn pi(line: &str) -> Option<Model> {
    let fields: Vec<_> = line.split_whitespace().collect();
    let [provider, id, context, _, thinking, images, ..] = fields.as_slice() else {
        return None;
    };
    if !matches!(*thinking, "yes" | "no") {
        return None;
    }
    let mut m = model("pi", id);
    m.value = format!("pi:{provider}/{id}");
    let scale = if context.ends_with('K') {
        1000.
    } else if context.ends_with('M') {
        1e6
    } else {
        1.
    };
    m.context = (context
        .trim_end_matches(['K', 'M'])
        .parse::<f64>()
        .unwrap_or_default()
        * scale)
        .round() as u64;
    m.images = match *images {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    };
    if *thinking == "yes" {
        m.efforts = crate::settings::PI_THINKING.map(String::from).to_vec()
    }
    Some(m)
}

pub fn installed_for(config: &crate::config::Config, h: &str) -> bool {
    if h == "claude" {
        if let Some(cli) = config.backends.get("claude").and_then(|b| b.cli.as_deref()) {
            return crate::claude::cli::available(cli);
        }
    }
    installed(h)
}

pub fn installed_names(config: &crate::config::Config) -> Vec<String> {
    ["claude", "opencode", "codex", "pi", "agy"]
        .into_iter()
        .filter(|h| installed_for(config, h))
        .map(String::from)
        .collect()
}
