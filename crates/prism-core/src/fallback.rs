//! Tiered fallback: when the harness a chat or a run is on says it cannot serve the call (out of
//! tokens, a usage limit, or its server unreachable), the next entry of the person's own list
//! `[fallback] order` takes over. The list is the user's (user settings file only) and empty by
//! default, so nothing changes until a person sets one up. A chat asks first; an unattended run
//! follows the list and logs it. Every move is counted in `.prism/runs/fallbacks.jsonl` and never
//! happens silently.
//!
//! "Unavailable" comes only from a backend's structured output ([`Event::Unavailable`], see
//! docs/BACKENDS.md); nothing here reads prose.

use crate::config::Config;
use crate::setup::Setup;
use crate::stream::Event;
use crate::workspace::Workspace;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// [`Event::Unavailable`] `reason`: out of tokens, a usage or rate limit.
pub const USAGE_LIMIT: &str = "usage_limit";
/// [`Event::Unavailable`] `reason`: the harness's server did not answer.
pub const UNREACHABLE: &str = "unreachable";
/// The list key of Claude Code (with the chat's Claude model).
pub const CLAUDE: &str = "claude";

/// `[fallback]` in the user's settings file.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct FallbackConfig {
    /// Harness or model names in the order to try: `claude`, `agy`, or a `[models.<name>]`
    /// entry (e.g. `qwen4`). Empty: no fallback (the default).
    pub order: Vec<String>,
}

/// What a backend said about why it cannot serve the call.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Unavailable {
    pub reason: String,
    pub resets_at: Option<u64>,
    pub resets: String,
    pub detail: String,
}

impl Unavailable {
    pub fn of(e: &Event) -> Option<Self> {
        match e {
            Event::Unavailable {
                reason,
                resets_at,
                resets,
                detail,
            } => Some(Self {
                reason: reason.clone(),
                resets_at: *resets_at,
                resets: resets.clone(),
                detail: detail.clone(),
            }),
            _ => None,
        }
    }
}

/// Where a fallback goes: the list key, the model setting a call is made with, the real model's
/// name for people and the harness that runs it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub key: String,
    pub setting: String,
    pub model: String,
    pub harness: String,
}

/// The list key of the harness a model setting runs on: `claude` for Claude Code on Anthropic's
/// servers (a family, an id, or an entry without `base_url`), else the entry's own name.
pub fn key_of(config: &Config, setting: &str) -> String {
    match config.model_entry(setting) {
        Some(e) if !e.is_other_harness() && e.base_url.is_empty() => CLAUDE.into(),
        Some(_) => setting.to_string(),
        None => CLAUDE.into(),
    }
}

/// The harness's name in a sentence: "Claude", "Antigravity", or the entry's first word
/// ("Qwen" for `qwen4`).
pub fn display_name(config: &Config, key: &str) -> String {
    if key == CLAUDE {
        return "Claude".into();
    }
    match config.model_entry(key) {
        Some(e) if e.is_agy() => crate::agy::LABEL.into(),
        _ => {
            let w: String = key.chars().take_while(|c| c.is_alphabetic()).collect();
            let mut c = w.chars();
            c.next()
                .map(|x| x.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_else(|| key.to_string())
        }
    }
}

/// The harness that runs a list entry, for people: "Claude Code", "Antigravity", "pi".
fn harness_label(config: &Config, key: &str) -> String {
    match config.model_entry(key) {
        Some(e) if e.is_agy() => crate::agy::LABEL.into(),
        Some(e) if e.is_other_harness() => crate::discovery::label(&e.backend).into(),
        _ => "Claude Code".into(),
    }
}

/// The Claude model a fallback to `claude` runs: the first of `model`, `[route] medium`,
/// `small`, `large` that is Claude's, else Sonnet.
fn claude_setting(config: &Config) -> String {
    [
        config.model.as_str(),
        config.route.medium.as_str(),
        config.route.small.as_str(),
        config.route.large.as_str(),
    ]
    .into_iter()
    .find(|m| !m.is_empty() && *m != "auto" && key_of(config, m) == CLAUDE)
    .unwrap_or("sonnet")
    .to_string()
}

/// Where the list entry `key` takes a call; `None` for a name that is neither `claude` nor a
/// model entry (it is skipped).
pub fn target(setup: &Setup, key: &str) -> Option<Target> {
    let config = &setup.config;
    let (setting, model) = if key == CLAUDE && !config.models.entries.contains_key(CLAUDE) {
        let s = claude_setting(config);
        let words = setup.model_words(&s);
        (s, words)
    } else {
        let e = config.model_entry(key)?;
        let model = if e.model.is_empty() {
            key.to_string()
        } else {
            e.model.clone()
        };
        (key.to_string(), model)
    };
    Some(Target {
        key: key.to_string(),
        setting,
        model,
        harness: harness_label(config, key),
    })
}

/// The next entry after `current` (the list key of the harness that is unavailable), skipping
/// what was tried already; from the top when `current` is not in the list. `None` when the list
/// is empty or has nothing left.
pub fn next(setup: &Setup, current: &str, tried: &[String]) -> Option<Target> {
    let order = &setup.config.fallback.order;
    let start = order.iter().position(|k| k == current).map_or(0, |i| i + 1);
    order[start..]
        .iter()
        .filter(|k| *k != current && !tried.contains(k))
        .find_map(|k| target(setup, k))
}

/// " until 6:50" (local time; the date too when it is not within a day), " (Resets ...)" with
/// the harness's own words, or nothing.
pub fn until_words(u: &Unavailable) -> String {
    if let Some(at) = u.resets_at {
        let iso = crate::text::local_iso(at);
        let now = crate::detached::now();
        let clock = iso.get(11..16).unwrap_or("").trim_start_matches('0');
        if at <= now + 20 * 3600 {
            return format!(" until {clock}");
        }
        return format!(" until {} {clock}", iso.get(..10).unwrap_or(""));
    }
    if !u.resets.is_empty() {
        return format!(" ({})", u.resets.trim_end_matches('.'));
    }
    String::new()
}

/// The reset words of a held chat for a header or a list: "until 6:50", "Resets tomorrow at noon",
/// or empty when the harness gave none.
pub fn limit_words(u: &Unavailable) -> String {
    let w = until_words(u);
    let w = w.trim().trim_start_matches('(').trim_end_matches(')');
    w.to_string()
}

/// What a surface says for a chat held by a usage limit, with its reset words when known.
pub fn held_text(until: &str) -> String {
    if until.is_empty() {
        "Held by a usage limit".into()
    } else {
        format!("Held by a usage limit, {until}")
    }
}

/// "Claude is out of tokens until 6:50" / "Qwen can't be reached".
pub fn why_words(ws: Option<&Workspace>, from: &str, u: &Unavailable) -> String {
    let key = if u.reason == UNREACHABLE {
        "fallback_unreachable"
    } else {
        "fallback_out_of_tokens"
    };
    crate::templates::message(ws, key, &[("from", from), ("until", &until_words(u))])
}

/// The question a chat asks before it moves: "Claude is out of tokens until 6:50. Continue on
/// gemini-4-neon-medium via Antigravity?"
pub fn ask_text(ws: Option<&Workspace>, from: &str, u: &Unavailable, to: &Target) -> String {
    crate::templates::message(
        ws,
        "fallback_ask",
        &[
            ("why", &why_words(ws, from, u)),
            ("model", &to.model),
            ("harness", &to.harness),
        ],
    )
}

/// One line of `.prism/runs/fallbacks.jsonl`: a move to the next entry of the list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub ts: String,
    /// `chat` or `run`.
    pub place: String,
    pub from: String,
    pub to: String,
    pub model: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<u64>,
    /// A person chose it (a chat), or the list was followed (a run).
    pub asked: bool,
}

fn log_path(ws: &Workspace) -> std::path::PathBuf {
    ws.runs_dir().join("fallbacks.jsonl")
}

/// Fallbacks so far in this workspace (the D22 counter).
pub fn count(ws: &Workspace) -> u64 {
    std::fs::read_to_string(log_path(ws))
        .map(|t| t.lines().filter(|l| !l.trim().is_empty()).count() as u64)
        .unwrap_or(0)
}

/// Count a move: append its record and return the event that says so (with the new count).
pub fn record(
    ws: &Workspace,
    place: &str,
    from: &str,
    to: &Target,
    u: &Unavailable,
    asked: bool,
) -> Event {
    let rec = Record {
        ts: crate::engine::now_iso(),
        place: place.into(),
        from: from.into(),
        to: to.key.clone(),
        model: to.model.clone(),
        reason: u.reason.clone(),
        resets_at: u.resets_at,
        asked,
    };
    let path = log_path(ws);
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(line) = serde_json::to_string(&rec) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(f, "{line}");
        }
    }
    Event::Fallback {
        from: from.into(),
        to: to.key.clone(),
        model: to.model.clone(),
        reason: u.reason.clone(),
        asked,
        n: count(ws),
    }
}

/// A harness this computer can run, for the setup helpers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Harness {
    /// The list key.
    pub key: String,
    /// "Claude Code", "Antigravity", "pi".
    pub harness: String,
    /// The model it runs, for people.
    pub model: String,
    pub installed: bool,
}

/// The harnesses a fallback list can name: Claude Code, Antigravity and every model entry of
/// the settings, each with whether it can run here.
pub fn harnesses(setup: &Setup) -> Vec<Harness> {
    let config = &setup.config;
    let mut keys = vec![CLAUDE.to_string(), crate::agy::NAME.to_string()];
    for name in config.models.entries.keys() {
        if !keys.contains(name) && key_of(config, name) != CLAUDE {
            keys.push(name.clone());
        }
    }
    keys.into_iter()
        .filter_map(|k| {
            let t = target(setup, &k)?;
            let installed = match config.model_entry(&k) {
                Some(e) if e.is_other_harness() => crate::discovery::installed(&e.backend),
                _ => crate::discovery::installed_for(config, "claude"),
            };
            Some(Harness {
                key: k,
                harness: t.harness,
                model: t.model,
                installed,
            })
        })
        .collect()
}

/// A list as the person typed it: names split on commas or spaces, blanks and repeats dropped.
pub fn parse_list(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in text
        .split([',', ' ', '\n', '>'])
        .map(|w| w.trim().trim_matches('-'))
    {
        if !w.is_empty() && !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
    }
    out
}

/// Save `[fallback] order` in the user's settings file (empty: no fallback). Names must be
/// `claude` or model names (letters, digits, `-`, `_`, `.`).
pub fn set_order(order: &[String]) -> Result<()> {
    for k in order {
        if k.is_empty()
            || !k
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            bail!("{k:?} is not a harness or model name");
        }
    }
    let edit = crate::userprefs::UserEdit::begin()?;
    let value = toml::Value::Array(order.iter().cloned().map(toml::Value::String).collect());
    let after = crate::edit::with_value(&edit.before, "fallback", "order", &value.to_string());
    Config::parse(&after).context("the fallback list could not be saved")?;
    edit.commit(&after)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(text: &str) -> Setup {
        Setup::from_config(Config::parse(text).unwrap())
    }

    const OWNER: &str = "[fallback]\norder = [\"claude\", \"agy\", \"qwen4\"]\n[models.qwen4]\nbackend = \"pi\"\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"qwen4-35b-a3b\"\n";

    #[test]
    fn the_list_is_followed_in_order_and_skips_what_was_tried() {
        let s = setup(OWNER);
        let t = next(&s, "claude", &[]).unwrap();
        assert_eq!(
            (t.key.as_str(), t.model.as_str(), t.harness.as_str()),
            ("agy", crate::agy::DEFAULT_MODEL, "Antigravity")
        );
        let t = next(&s, "agy", &[]).unwrap();
        assert_eq!(
            (t.key.as_str(), t.model.as_str()),
            ("qwen4", "qwen4-35b-a3b")
        );
        assert_eq!(t.harness, "pi");
        assert!(next(&s, "qwen4", &[]).is_none());
        // A harness not in the list starts from the top; tried ones are skipped.
        let t = next(&s, "other", &["claude".into()]).unwrap();
        assert_eq!(t.key, "agy");
    }

    #[test]
    fn no_list_means_no_fallback() {
        let s = setup("");
        assert!(s.config.fallback.order.is_empty());
        assert!(next(&s, "claude", &[]).is_none());
    }

    #[test]
    fn a_name_that_is_neither_claude_nor_a_model_is_skipped() {
        let s = setup("[fallback]\norder = [\"claude\", \"nope\", \"agy\"]\n");
        assert_eq!(next(&s, "claude", &[]).unwrap().key, "agy");
    }

    #[test]
    fn keys_and_names() {
        let s = setup(OWNER);
        let c = &s.config;
        assert_eq!(key_of(c, "sonnet"), "claude");
        assert_eq!(key_of(c, "claude-haiku-5-5"), "claude");
        assert_eq!(key_of(c, "qwen4"), "qwen4");
        assert_eq!(key_of(c, "agy"), "agy");
        assert_eq!(display_name(c, "claude"), "Claude");
        assert_eq!(display_name(c, "agy"), "Antigravity");
        assert_eq!(display_name(c, "qwen4"), "Qwen");
    }

    #[test]
    fn the_card_names_the_real_model_and_the_reset() {
        let s = setup(OWNER);
        let to = next(&s, "claude", &[]).unwrap();
        let u = Unavailable {
            reason: USAGE_LIMIT.into(),
            resets_at: Some(crate::detached::now() + 3600),
            ..Default::default()
        };
        let text = ask_text(None, "Claude", &u, &to);
        assert!(text.starts_with("Claude is out of tokens until "), "{text}");
        assert!(
            text.ends_with(&format!(
                "Continue on {} via Antigravity?",
                crate::agy::DEFAULT_MODEL
            )),
            "{text}"
        );
        let raw = Unavailable {
            reason: USAGE_LIMIT.into(),
            resets: "Resets tomorrow.".into(),
            ..Default::default()
        };
        assert_eq!(until_words(&raw), " (Resets tomorrow)");
        let down = Unavailable {
            reason: UNREACHABLE.into(),
            ..Default::default()
        };
        assert!(ask_text(None, "Qwen", &down, &to).starts_with("Qwen can't be reached."));
    }

    #[test]
    fn every_move_is_counted() {
        let d = tempfile_dir();
        let ws = Workspace::at(&d);
        let s = setup(OWNER);
        let to = next(&s, "claude", &[]).unwrap();
        let u = Unavailable {
            reason: USAGE_LIMIT.into(),
            ..Default::default()
        };
        assert_eq!(count(&ws), 0);
        let e = record(&ws, "run", "claude", &to, &u, false);
        assert!(matches!(
            e,
            Event::Fallback {
                n: 1,
                asked: false,
                ..
            }
        ));
        let e = record(&ws, "chat", "agy", &to, &u, true);
        assert!(matches!(
            e,
            Event::Fallback {
                n: 2,
                asked: true,
                ..
            }
        ));
        let text = std::fs::read_to_string(ws.runs_dir().join("fallbacks.jsonl")).unwrap();
        let r: Record = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!((r.place.as_str(), r.to.as_str()), ("run", "agy"));
        let _ = std::fs::remove_dir_all(&d);
    }

    fn tempfile_dir() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "prism-fallback-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn fallback_does_not_replace_unreadable_preferences() {
        let d = tempfile::tempdir().unwrap();
        crate::userprefs::TEST_PREFS.with(|p| *p.borrow_mut() = Some(d.path().to_path_buf()));
        let file = d.path().join("prism.toml");
        std::fs::write(&file, [0xff]).unwrap();
        assert!(set_order(&["claude".into()]).is_err());
        assert_eq!(std::fs::read(file).unwrap(), [0xff]);
    }

    #[test]
    fn lists_parse_and_save_only_names() {
        assert_eq!(
            parse_list("claude, agy -> qwen4 agy"),
            ["claude", "agy", "qwen4"]
        );
        assert!(set_order(&["bad name\"".into()]).is_err());
    }
}
