//! Your own model servers: an open-weights model Prism reaches through Claude Code (a server that
//! speaks Anthropic's /v1/messages) or through pi (an OpenAI-style /v1 server). One `[models.<name>]`
//! entry in the user settings file, written and listed here for the web app and `prism setup model`.
//!
//! Only the user file is written (a server address is the person's own and never travels with a
//! project, see [`crate::userprefs::PROTECTED`]); comments and other tables stay as they were. An API
//! key is set-only: it goes into `<prefs>/keys/` (read by its owner only) and the entry
//! names that file in `api_key_file`. It is never shown back, put in `prism.toml`, or logged.
//!
//! Antigravity (`agy`) is not offered: it has no setting for another server and only talks to
//! Google's own models.

use crate::config::{Config, ModelEntry};
use crate::userprefs::read_user;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Why `agy` is not on the list of harnesses a server can be given to.
pub const AGY_NOTE: &str =
    "Antigravity (agy) can't use your own server: it only talks to Google's models.";

/// Names an entry may not take: they already mean something.
const RESERVED: [&str; 6] = ["claude", "agy", "auto", "haiku", "sonnet", "opus"];

/// A harness that can be pointed at a server of your own.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HarnessOption {
    /// The entry's `backend`.
    pub key: &'static str,
    pub label: &'static str,
    /// What the server has to speak, in words.
    pub api: &'static str,
    /// Where the address points: the part after the server's address that Prism adds itself.
    pub example: &'static str,
    pub installed: bool,
}

/// The harnesses Prism has a backend for that take a custom server.
pub fn harnesses() -> Vec<HarnessOption> {
    vec![
        HarnessOption {
            key: "claude",
            label: "Claude Code",
            api: "an Anthropic-style server (/v1/messages)",
            example: "https://models.example.ts.net:8000",
            installed: crate::discovery::installed("claude"),
        },
        HarnessOption {
            key: "pi",
            label: "pi",
            api: "an OpenAI-style server (/v1/chat/completions)",
            example: "https://models.example.ts.net:8000/v1",
            installed: crate::discovery::installed("pi"),
        },
    ]
}

fn harness(key: &str) -> Result<HarnessOption> {
    harnesses()
        .into_iter()
        .find(|h| h.key == key)
        .with_context(|| format!("{key:?} is not a harness that takes a server of your own (use claude or pi). {AGY_NOTE}"))
}

/// The address as the entry keeps it: no spaces or trailing slash; pi's address ends in `/v1`,
/// Claude Code's does not (it adds the path itself).
pub fn normalize(harness_key: &str, address: &str) -> Result<String> {
    let a = address.trim().trim_end_matches('/');
    if !(a.starts_with("http://") || a.starts_with("https://"))
        || crate::reach::endpoint(a).is_none()
        || a.contains(char::is_whitespace)
        || a.contains(['"', '\\', '#'])
    {
        bail!("{address:?} is not a server address (it starts with http:// or https://)");
    }
    Ok(match harness_key {
        "pi" if !a.ends_with("/v1") => format!("{a}/v1"),
        "claude" => a.strip_suffix("/v1").unwrap_or(a).to_string(),
        _ => a.to_string(),
    })
}

// ---- testing a server ---------------------------------------------------------------------

/// What testing a server found.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Probe {
    /// Everything that was checked passed.
    pub ok: bool,
    pub reachable: bool,
    /// The model ids the server lists (empty when it does not).
    pub models: Vec<String>,
    /// The context size the server reports for the model, when it does.
    pub context_window: Option<u64>,
    /// Claude Code: did a one-token /v1/messages call work (`None`: not tried).
    pub messages: Option<bool>,
    /// What it found, in plain words, one line each.
    pub lines: Vec<String>,
}

/// One HTTP call through `curl` (the key goes in through stdin, never on a command line): the
/// status and the body.
fn http(url: &str, key: Option<&str>, body: Option<&str>, secs: u32) -> Result<(u16, String)> {
    let mut cmd = crate::shell::background_command("curl");
    cmd.args([
        "-sS",
        "-m",
        &secs.to_string(),
        "-w",
        "\n%{http_code}",
        "-K",
        "-",
    ]);
    if let Some(b) = body {
        cmd.args([
            "-H",
            "content-type: application/json",
            "-H",
            "anthropic-version: 2023-06-01",
            "--data-raw",
            b,
        ]);
    }
    cmd.arg(url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().context("running curl")?;
    if let Some(mut stdin) = child.stdin.take() {
        if let Some(k) = key {
            // curl's own config syntax: the value is quoted, so it is escaped.
            let k = k.replace('\\', "\\\\").replace('"', "\\\"");
            let _ = writeln!(stdin, "header = \"Authorization: Bearer {k}\"");
            let _ = writeln!(stdin, "header = \"x-api-key: {k}\"");
        }
    }
    let out = child.wait_with_output().context("running curl")?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let (body, code) = text.rsplit_once('\n').unwrap_or(("", &text));
    match code.trim().parse::<u16>() {
        Ok(c) if c > 0 => Ok((c, body.to_string())),
        _ => bail!("{}", String::from_utf8_lossy(&out.stderr).trim()),
    }
}

/// The model ids and, when the server says it, the context size of `want` (or of the only model),
/// from a /v1/models answer (OpenAI's list; servers add the context size under their own names).
fn read_models(json: &str, want: &str) -> (Vec<String>, Option<u64>) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return (Vec::new(), None);
    };
    let items = v
        .get("data")
        .or_else(|| v.get("models"))
        .and_then(|d| d.as_array())
        .cloned()
        .unwrap_or_default();
    let id_of = |m: &serde_json::Value| {
        m.get("id")
            .or_else(|| m.get("model"))
            .or_else(|| m.get("name"))
            .and_then(|i| i.as_str())
            .map(str::to_string)
    };
    let ids: Vec<String> = items.iter().filter_map(id_of).collect();
    let chosen = items
        .iter()
        .find(|m| id_of(m).as_deref() == Some(want))
        .or_else(|| (items.len() == 1).then(|| &items[0]));
    let window = chosen.and_then(|m| {
        let at = |path: &[&str]| {
            let mut v = m;
            for k in path {
                v = v.get(k)?;
            }
            v.as_u64().filter(|n| *n > 0)
        };
        at(&["max_model_len"])
            .or_else(|| at(&["context_length"]))
            .or_else(|| at(&["context_window"]))
            .or_else(|| at(&["max_context_length"]))
            .or_else(|| at(&["meta", "n_ctx_train"]))
    });
    (ids, window)
}

/// Test a server: it answers, what models it lists (and their context size), the harness is
/// installed, and for Claude Code a one-token /v1/messages call on `model` works. Sends no
/// prompt beyond that one word.
pub fn probe(harness_key: &str, address: &str, model: &str, key: Option<&str>) -> Probe {
    let mut p = Probe::default();
    let h = match harness(harness_key) {
        Ok(h) => h,
        Err(e) => {
            p.lines.push(e.to_string());
            return p;
        }
    };
    let base = match normalize(harness_key, address) {
        Ok(b) => b,
        Err(e) => {
            p.lines.push(e.to_string());
            return p;
        }
    };
    let Some((host, port)) = crate::reach::endpoint(&base) else {
        p.lines.push(format!("{base} is not a server address."));
        return p;
    };
    if !crate::reach::connects(&host, port) {
        p.lines.push(format!(
            "Nothing answers at {host}:{port}. Is the server running, and is the address right?"
        ));
        return p;
    }
    p.reachable = true;
    p.lines.push(format!("{host}:{port} answers."));
    let mut ok = true;
    if !h.installed {
        ok = false;
        p.lines
            .push(format!("{} is not installed on this computer.", h.label));
    }
    let models_url = if harness_key == "pi" {
        format!("{base}/models")
    } else {
        format!("{base}/v1/models")
    };
    ok &= model_list(&mut p, harness_key, model, http(&models_url, key, None, 10));
    if harness_key == "claude" {
        if model.trim().is_empty() {
            p.lines
                .push("Pick a model to check that it answers.".into());
        } else {
            let body = serde_json::json!({
                "model": model,
                "max_tokens": 1,
                "messages": [{"role": "user", "content": "Hi"}],
            })
            .to_string();
            match http(&format!("{base}/v1/messages"), key, Some(&body), 90) {
                Ok((200, text)) if text.contains("\"content\"") => {
                    p.messages = Some(true);
                    p.lines.push(format!("{model} answers on /v1/messages."));
                }
                Ok((c, _)) => {
                    ok = false;
                    p.messages = Some(false);
                    p.lines.push(format!("/v1/messages answered {c}: Claude Code needs a server that speaks Anthropic's /v1/messages (pi can use an OpenAI-style server instead)."));
                }
                Err(e) => {
                    ok = false;
                    p.messages = Some(false);
                    p.lines.push(format!("/v1/messages didn't answer: {e}"));
                }
            }
        }
    }
    p.ok = ok;
    p
}

/// The list is pi's only HTTP check. The other harness also tests messages.
fn model_list(p: &mut Probe, harness: &str, model: &str, response: Result<(u16, String)>) -> bool {
    let mut ok = harness != "pi" || matches!(response, Ok((200, _)));
    match response {
        Ok((200, body)) => {
            let (ids, window) = read_models(&body, model);
            if ids.is_empty() {
                p.lines
                    .push("The server doesn't list its models; type the model id yourself.".into());
            } else {
                p.lines.push(format!(
                    "It lists {} model{}: {}.",
                    ids.len(),
                    if ids.len() == 1 { "" } else { "s" },
                    ids.join(", ")
                ));
            }
            if let Some(w) = window {
                p.lines
                    .push(format!("It reports a context window of {w} tokens."));
            }
            p.models = ids;
            p.context_window = window;
        }
        Ok((401 | 403, _)) => {
            ok = false;
            p.lines
                .push("The server wants an API key (or the key was refused).".into());
        }
        Ok((c, _)) if harness == "pi" => p.lines.push(crate::templates::message(
            None,
            "model_list_failed",
            &[("status", &c.to_string())],
        )),
        Ok((c, _)) => p.lines.push(format!(
            "The server doesn't list its models (it answered {c}); type the model id yourself."
        )),
        Err(e) => p
            .lines
            .push(format!("The server didn't answer the model list: {e}")),
    }
    ok
}

// ---- the entries ----------------------------------------------------------------------------

/// A server as the person describes it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Spec {
    pub name: String,
    pub harness: String,
    pub address: String,
    pub model: String,
    pub context_window: u64,
    pub one_at_a_time: bool,
    /// A new key (set-only). Empty: keep the one saved.
    pub key: String,
    /// Forget the saved key.
    pub clear_key: bool,
}

/// A saved server, as listed (never the key).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Row {
    pub name: String,
    pub harness: String,
    pub address: String,
    pub model: String,
    pub context_window: u64,
    pub one_at_a_time: bool,
    pub has_key: bool,
}

/// Where a server's key is kept.
pub fn key_path(name: &str) -> PathBuf {
    crate::userprefs::prefs_dir()
        .join("keys")
        .join(format!("{name}.key"))
}

/// Publish complete bytes at a fresh path. Until settings point there, the old
/// entry still reads the old secret. Dropping the guard rolls back a failed save.
fn stage_key(name: &str, key: &str, first: bool) -> Result<tempfile::TempPath> {
    let path = key_path(name);
    let dir = path.parent().unwrap();
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::Builder::new()
        .prefix(".prism-")
        .tempfile_in(dir)?;
    writeln!(file, "{key}")?;
    file.as_file().sync_all()?;
    let dest = if first && !path.try_exists()? {
        path
    } else {
        let suffix = file.path().file_name().unwrap().to_string_lossy();
        dir.join(format!("{name}{suffix}.key"))
    };
    file.persist_noclobber(&dest)?;
    Ok(tempfile::TempPath::try_from_path(dest)?)
}

/// Leave manually configured files and keys shared by another entry alone.
fn retire_key(name: &str, old: &ModelEntry, after: &Config) {
    let path = Path::new(&old.api_key_file);
    let default = key_path(name);
    let generated = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with(&format!("{name}.prism-")) && n.ends_with(".key"));
    if path.parent() == default.parent()
        && (path == default || generated)
        && !after
            .models
            .entries
            .values()
            .any(|e| e.api_key_file == old.api_key_file)
    {
        let _ = std::fs::remove_file(path);
    }
}

/// The servers in the user settings file: entries with a `base_url`.
pub fn list() -> Vec<Row> {
    let Ok(cfg) = read_user().and_then(|text| Config::parse(&text)) else {
        return Vec::new();
    };
    cfg.models
        .entries
        .iter()
        .filter(|(_, e)| !e.base_url.is_empty() && !e.is_agy())
        .map(|(name, e)| Row {
            name: name.clone(),
            harness: if e.is_pi() { "pi" } else { "claude" }.into(),
            address: e.base_url.clone(),
            model: e.model.clone(),
            context_window: e.context_window,
            one_at_a_time: e.slots == 1,
            has_key: !e.api_key_file.is_empty() && Path::new(&e.api_key_file).is_file(),
        })
        .collect()
}

/// A name alone does not identify the server allowed to receive a saved key.
fn check_destination(entry: &ModelEntry, harness: &str, base: &str) -> Result<()> {
    let backend = if entry.backend.is_empty() {
        "claude"
    } else {
        &entry.backend
    };
    if !entry.api_key_file.is_empty() && (backend != harness || entry.base_url != base) {
        bail!(
            "{}",
            crate::templates::message(None, "model_key_destination", &[])
        );
    }
    Ok(())
}

/// Check before reading the key for a probe, including when the edit is not saved.
pub fn saved_key(name: &str, harness: &str, address: &str) -> Result<Option<String>> {
    let cfg = Config::parse(&read_user()?)?;
    let Some(entry) = cfg.models.entries.get(name) else {
        return Ok(None);
    };
    check_destination(entry, harness, &normalize(harness, address)?)?;
    Ok(entry.api_key())
}

/// Add a server (`replace` false: the name must be free) or change one (`replace` true: it must
/// exist), in the user settings file only. Nothing else in the file changes.
pub fn save(spec: &Spec, replace: bool) -> Result<String> {
    let name = spec.name.trim();
    crate::workspace::check_name(name)?;
    if RESERVED.contains(&name) {
        bail!("{name} already means something in Prism; choose another name");
    }
    let h = harness(spec.harness.trim())?;
    let base = normalize(h.key, &spec.address)?;
    let model = spec.model.trim();
    if model.is_empty() || model.contains(['"', '\\', '\n', '\r', '#']) {
        bail!("give the model id the server knows");
    }
    let edit = crate::userprefs::UserEdit::begin()?;
    let existing = Config::parse(&edit.before)
        .context("your settings file can't be read as it is; fix it first")?
        .models
        .entries
        .get(name)
        .cloned();
    match (&existing, replace) {
        (Some(_), false) => bail!("there is already a model called {name}"),
        (None, true) => bail!("there is no model called {name}"),
        (Some(entry), true) if spec.key.trim().is_empty() && !spec.clear_key => {
            check_destination(entry, h.key, &base)?;
        }
        _ => {}
    }
    let mut doc = edit.before.parse::<toml_edit::DocumentMut>()?;
    if !doc.contains_key("models") {
        let mut models = toml_edit::Table::new();
        models.set_implicit(true);
        doc["models"] = toml_edit::Item::Table(models);
    }
    if existing.is_none() {
        doc["models"][name] = if doc["models"].is_inline_table() {
            toml_edit::value(toml_edit::InlineTable::new())
        } else {
            toml_edit::Item::Table(toml_edit::Table::new())
        };
    }
    let entry = doc["models"][name]
        .as_table_like_mut()
        .context("invalid model entry")?;
    entry.insert("backend", toml_edit::value(h.key));
    entry.insert("base_url", toml_edit::value(base));
    entry.insert("model", toml_edit::value(model));
    if spec.context_window > 0 {
        entry.insert(
            "context_window",
            toml_edit::value(i64::try_from(spec.context_window)?),
        );
    } else {
        entry.remove("context_window");
    }
    if spec.one_at_a_time {
        entry.insert("slots", toml_edit::value(1));
    } else if !entry
        .get("slots")
        .and_then(|v| v.as_integer())
        .is_some_and(|n| n > 1)
    {
        // A hand-set limit above one is not this switch's to remove.
        entry.remove("slots");
    }
    let new_key = spec.key.trim();
    if new_key.contains(['\n', '\r']) {
        bail!("an API key is one line");
    }
    let staged = if !new_key.is_empty() {
        let path = stage_key(name, new_key, existing.is_none())?;
        entry.insert("api_key_file", toml_edit::value(path.display().to_string()));
        Some(path)
    } else {
        if spec.clear_key {
            entry.remove("api_key_file");
        }
        None
    };
    let text = doc.to_string();
    let after = Config::parse(&text).context("the model could not be saved")?;
    anyhow::ensure!(
        after.models.entries.contains_key(name),
        "invalid model entry"
    );
    edit.commit(&text)?;
    if let Some(mut path) = staged {
        path.disable_cleanup(true);
    }
    if let Some(old) = existing {
        retire_key(name, &old, &after);
    }
    Ok(format!("{name} is saved: {model} through {}.", h.label))
}

/// Remove a server: its entry, its key file, and its name from the Auto, picker and fallback
/// lists of the user settings file.
pub fn remove(name: &str) -> Result<String> {
    crate::workspace::check_name(name)?;
    let edit = crate::userprefs::UserEdit::begin()?;
    let cfg = Config::parse(&edit.before).context("your settings file can't be read as it is")?;
    let Some(old) = cfg.models.entries.get(name) else {
        bail!("there is no model called {name}");
    };
    let mut doc = edit.before.parse::<toml_edit::DocumentMut>()?;
    doc["models"]
        .as_table_like_mut()
        .context("invalid models table")?
        .remove(name);
    for (table, key) in [
        ("route", "auto"),
        ("route", "pick"),
        ("route", "hidden"),
        ("fallback", "order"),
    ] {
        if let Some(list) = doc
            .get_mut(table)
            .and_then(|t| t.get_mut(key))
            .and_then(|v| v.as_array_mut())
        {
            list.retain(|v| v.as_str() != Some(name));
        }
    }
    let text = doc.to_string();
    let after = Config::parse(&text).context("the model could not be removed")?;
    edit.commit(&text)?;
    retire_key(name, old, &after);
    Ok(format!("{name} is removed."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefs() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        crate::userprefs::TEST_PREFS.with(|t| *t.borrow_mut() = Some(d.path().to_path_buf()));
        d
    }

    fn spec(name: &str) -> Spec {
        Spec {
            name: name.into(),
            harness: "claude".into(),
            address: "https://models.example.ts.net:8000/".into(),
            model: "qwen-big".into(),
            context_window: 131072,
            one_at_a_time: true,
            ..Spec::default()
        }
    }

    #[test]
    fn the_address_is_kept_the_way_each_harness_wants_it() {
        assert_eq!(
            normalize("claude", " https://h:1/v1/ ").unwrap(),
            "https://h:1"
        );
        assert_eq!(normalize("pi", "http://h:1").unwrap(), "http://h:1/v1");
        assert_eq!(normalize("pi", "http://h:1/v1").unwrap(), "http://h:1/v1");
        assert!(normalize("pi", "h:1").is_err());
        assert!(normalize("pi", "http://h 1").is_err());
    }

    #[test]
    fn agy_cannot_take_a_server() {
        let e = harness("agy").unwrap_err().to_string();
        assert!(e.contains("Google's models"));
        assert_eq!(
            harnesses().iter().map(|h| h.key).collect::<Vec<_>>(),
            ["claude", "pi"]
        );
    }

    #[test]
    fn removing_a_quoted_name_also_cleans_multiline_lists() {
        let d = prefs();
        let file = d.path().join("prism.toml");
        std::fs::write(&file, "[models.\"lab\"]\nmodel = 'large'\n[models.other]\nmodel = 'small'\n[route]\nauto = [\n'lab', 'other',\n]\n").unwrap();
        remove("lab").unwrap();
        let cfg = Config::parse(&read_user().unwrap()).unwrap();
        assert!(!cfg.models.entries.contains_key("lab"));
        assert!(cfg.models.entries.contains_key("other"));
        assert_eq!(cfg.route.auto, ["other"]);
    }

    #[test]
    fn a_failed_settings_commit_preserves_the_old_key() {
        let _d = prefs();
        let mut s = spec("lab");
        s.key = "old".into();
        save(&s, false).unwrap();
        let path = crate::userprefs::user_file();
        let mut permissions = path.metadata().unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).unwrap();
        s.key = "new".into();
        assert!(save(&s, true).is_err());
        assert_eq!(std::fs::read_to_string(key_path("lab")).unwrap(), "old\n");
        assert_eq!(
            key_path("lab")
                .parent()
                .unwrap()
                .read_dir()
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn replacing_a_key_keeps_old_settings_and_secret_handles_isolated() {
        let d = prefs();
        let mut s = spec("lab");
        s.key = "old".into();
        save(&s, false).unwrap();
        let before = read_user().unwrap();
        std::fs::hard_link(crate::userprefs::user_file(), d.path().join("snapshot")).unwrap();
        std::fs::hard_link(key_path("lab"), d.path().join("secret")).unwrap();
        s.key = "new".into();
        s.model = "different".into();
        save(&s, true).unwrap();
        assert_eq!(
            std::fs::read_to_string(d.path().join("snapshot")).unwrap(),
            before
        );
        assert_eq!(
            std::fs::read_to_string(d.path().join("secret")).unwrap(),
            "old\n"
        );
        assert_eq!(
            saved_key("lab", &s.harness, &s.address).unwrap().as_deref(),
            Some("new")
        );
        remove("lab").unwrap();
        assert_eq!(d.path().join("keys").read_dir().unwrap().count(), 0);
    }

    #[test]
    fn model_setup_does_not_replace_unreadable_preferences() {
        let d = prefs();
        let file = d.path().join("prism.toml");
        std::fs::write(&file, [0xff]).unwrap();
        let mut s = spec("lab");
        s.key = "private-test-value".into();
        assert!(save(&s, false).is_err());
        assert_eq!(std::fs::read(file).unwrap(), [0xff]);
        assert!(!key_path("lab").exists());
    }

    #[test]
    fn a_saved_server_key_stays_with_its_original_destination() {
        let _d = prefs();
        let mut s = spec("lab");
        s.key = "private-test-value".into();
        save(&s, false).unwrap();
        s.key.clear();
        s.address.push_str("v1/");
        save(&s, true).unwrap();
        let original = list();
        s.harness = "pi".into();
        assert!(save(&s, true).is_err());
        s.harness = "claude".into();
        s.address = "https://other.example.org".into();
        assert!(save(&s, true).is_err());
        assert_eq!(list(), original);
        s.clear_key = true;
        save(&s, true).unwrap();
        assert!(!list()[0].has_key);
    }

    #[test]
    fn saving_keeps_comments_and_other_tables_and_lists_the_entry() {
        let d = prefs();
        let file = d.path().join("prism.toml");
        std::fs::write(&file, "# mine\n[route]\nauto = [\"haiku\"] # cheap\n\n[models.old]\nbackend = \"pi\"\nbase_url = \"http://127.0.0.1:1/v1\"\n").unwrap();
        save(&spec("qwen-cc"), false).unwrap();
        let t = std::fs::read_to_string(&file).unwrap();
        assert!(
            t.contains("# mine")
                && t.contains("auto = [\"haiku\"] # cheap")
                && t.contains("[models.old]")
        );
        let rows = list();
        let r = rows.iter().find(|r| r.name == "qwen-cc").unwrap();
        assert_eq!(
            (
                r.harness.as_str(),
                r.address.as_str(),
                r.model.as_str(),
                r.context_window,
                r.one_at_a_time,
                r.has_key
            ),
            (
                "claude",
                "https://models.example.ts.net:8000",
                "qwen-big",
                131072,
                true,
                false
            )
        );
        assert!(
            save(&spec("qwen-cc"), false).is_err(),
            "adding twice is refused"
        );
        let mut again = spec("qwen-cc");
        again.model = "other".into();
        again.one_at_a_time = false;
        save(&again, true).unwrap();
        let t = std::fs::read_to_string(&file).unwrap();
        assert!(t.contains("model = \"other\"") && !t.contains("slots"));
        // A hand-set limit above one survives an edit that leaves the switch off.
        let kept = std::fs::read_to_string(&file)
            .unwrap()
            .replace("model = \"other\"", "model = \"other\"\nslots = 3");
        std::fs::write(&file, kept).unwrap();
        save(&again, true).unwrap();
        assert!(std::fs::read_to_string(&file)
            .unwrap()
            .contains("slots = 3"));
        assert!(save(&spec("nope"), true).is_err());
        assert!(save(&spec("claude"), false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_key_is_kept_in_its_own_private_file_and_never_in_the_settings() {
        use std::os::unix::fs::PermissionsExt;
        let d = prefs();
        let mut s = spec("keyed");
        s.key = "sk-secret-123".into();
        save(&s, false).unwrap();
        let file = std::fs::read_to_string(d.path().join("prism.toml")).unwrap();
        assert!(!file.contains("sk-secret-123") && file.contains("api_key_file"));
        let kp = key_path("keyed");
        assert_eq!(
            std::fs::read_to_string(&kp).unwrap().trim(),
            "sk-secret-123"
        );
        assert_eq!(
            std::fs::metadata(&kp).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let cfg = Config::parse(&file).unwrap();
        assert_eq!(
            cfg.models.entries["keyed"].api_key().as_deref(),
            Some("sk-secret-123")
        );
        assert!(list()[0].has_key);
        // An edit that gives no key keeps it; clearing removes the file and the line.
        save(&spec("keyed"), true).unwrap();
        assert!(kp.is_file());
        let mut c = spec("keyed");
        c.clear_key = true;
        save(&c, true).unwrap();
        assert!(!kp.exists() && !list()[0].has_key);
    }

    #[test]
    fn removing_takes_the_entry_its_key_and_its_name_from_the_lists() {
        let d = prefs();
        let file = d.path().join("prism.toml");
        std::fs::write(
            &file,
            "# keep\n[fallback]\norder = [\"claude\", \"qwen-cc\"]\n",
        )
        .unwrap();
        let mut s = spec("qwen-cc");
        s.key = "k".into();
        save(&s, false).unwrap();
        remove("qwen-cc").unwrap();
        let t = std::fs::read_to_string(&file).unwrap();
        assert!(
            t.contains("# keep") && t.contains("order = [\"claude\"]") && !t.contains("qwen-cc")
        );
        assert!(!key_path("qwen-cc").exists());
        assert!(remove("qwen-cc").is_err());
    }

    #[test]
    fn a_listening_pi_server_with_a_failed_request_does_not_pass() {
        let mut p = Probe {
            reachable: true,
            ..Probe::default()
        };
        assert!(!model_list(&mut p, "pi", "lab", Ok((500, "{}".into()))));
        assert!(p.lines.iter().any(|line| line.contains("500")));
        assert!(!model_list(
            &mut p,
            "pi",
            "lab",
            Err(anyhow::anyhow!("timeout"))
        ));
        assert!(model_list(&mut p, "pi", "lab", Ok((200, "{}".into()))));
        assert!(model_list(&mut p, "claude", "lab", Ok((404, "{}".into()))));
    }

    #[test]
    fn models_and_their_context_size_are_read_from_the_servers_list() {
        let (ids, w) = read_models(
            r#"{"data":[{"id":"a","max_model_len":8192},{"id":"b","meta":{"n_ctx_train":4096}}]}"#,
            "b",
        );
        assert_eq!(
            (ids, w),
            (vec!["a".to_string(), "b".to_string()], Some(4096))
        );
        let (_, w) = read_models(r#"{"data":[{"id":"only","context_length":32000}]}"#, "");
        assert_eq!(w, Some(32000));
        assert_eq!(read_models("not json", "x"), (vec![], None));
    }
}
