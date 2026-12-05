//! Lazy context: the system prompt carries a manifest of named items (skills, rules files, memory,
//! design guides, MCP servers); the agent loads one with `harness ctx load <name>` when the task
//! needs it. Rules files and memory small enough stay in the prompt.

use crate::config::Config;
use crate::engine::now_iso;
use crate::workspace::{check_name, Workspace};
use anyhow::{bail, Context, Result};
use serde_json::json;
use std::io::Write;

pub use crate::breakdown::{Breakdown, Options as BreakdownOptions};

/// The context panel's numbers for a session (see [`crate::breakdown`]).
pub fn breakdown(
    ws: &Workspace,
    setup: &crate::setup::Setup,
    backend: &dyn crate::backend::Backend,
    opts: &BreakdownOptions,
) -> Result<Breakdown> {
    crate::breakdown::breakdown(ws, setup, backend, opts)
}

/// Files read from the workspace root as `rules:<file>`.
pub const RULES_FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

/// Built-in design guides: `(name, text)`; their manifest lines are `design_<name>` in
/// `prompts/messages.md`.
const DESIGN: [(&str, &str); 4] = [
    ("ui", include_str!("defaults/design/ui.md")),
    ("markdown", include_str!("defaults/design/markdown.md")),
    ("egui", include_str!("defaults/design/egui.md")),
    ("usability", include_str!("defaults/design/usability.md")),
];

/// The design guides and cards `harness init` writes to `.harness/design/`, where they can be
/// edited: `(name, text)`.
pub fn design_defaults() -> Vec<(&'static str, &'static str)> {
    let mut all: Vec<(&str, &str)> = DESIGN.to_vec();
    all.push(("ui-card", UI_CARD));
    all.push(("egui-card", EGUI_CARD));
    all
}

/// The cards sit beside the guides but are not items of their own.
const CARDS: [&str; 2] = ["ui-card", "egui-card"];

/// The condensed UI rules put in front of agents working on a `ui: true` task, and the files
/// `harness design` prints.
pub const UI_CARD: &str = include_str!("defaults/design/ui-card.md");
pub const EGUI_CARD: &str = include_str!("defaults/design/egui-card.md");
pub const UI_TOKENS: &str = include_str!("defaults/design/tokens.css");
pub const UI_BASE: &str = include_str!("defaults/design/base.css");
pub const UI_SHELL: &str = include_str!("defaults/design/shell.html");
pub const UI_SHOTS: &str = include_str!("defaults/design/ui-shots.spec.ts");
/// The screenshot spec for the routes `paths` (a comma list such as `/,/settings`); `/` when empty.
pub fn ui_shots(paths: &str) -> Result<String> {
    let paths = if paths.trim().is_empty() {
        "/"
    } else {
        paths.trim()
    };
    if !paths
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/,_.-:?=&#%~".contains(c))
    {
        bail!("--paths takes routes such as /,/settings");
    }
    Ok(UI_SHOTS.replace("__PATHS__", paths))
}
/// The built-in text of the design guide `name` (`ui`, `markdown`, `egui`, `usability`).
pub fn builtin_design(name: &str) -> Option<&'static str> {
    DESIGN.iter().find(|(n, _)| *n == name).map(|d| d.1)
}

/// The UI card for the project: the egui one when `[design] ui = "egui"`, or, with nothing
/// recorded, when `Cargo.toml` names egui or eframe; else the web one. A
/// `.harness/design/<name>.md` file with the card's name replaces the built-in text.
pub fn ui_card(ws: &Workspace) -> String {
    let egui = match crate::config::Config::load(ws).map(|c| c.design.ui) {
        Ok(ui) if matches!(ui.as_str(), "egui") => true,
        Ok(ui) if matches!(ui.as_str(), "web" | "web-react") => false,
        _ => std::fs::read_to_string(ws.root.join("Cargo.toml"))
            .is_ok_and(|t| t.contains("eframe") || t.contains("egui")),
    };
    let (name, built_in) = if egui {
        ("egui-card", EGUI_CARD)
    } else {
        ("ui-card", UI_CARD)
    };
    std::fs::read_to_string(ws.design_dir().join(format!("{name}.md")))
        .unwrap_or_else(|_| built_in.to_string())
}

/// Environment variable naming the session a `harness` command runs under (set by the backend).
pub const SESSION_ENV: &str = "HARNESS_SESSION";
/// The task a call serves, and (only when the task lists tools, skills or servers) the
/// comma-separated `skill:x`/`mcp:y` items it lists. Set by the backend for task calls.
pub const TASK_ENV: &str = "HARNESS_TASK";
pub const LISTED_ENV: &str = "HARNESS_LISTED";

/// A fresh random (version 4) UUID for a new session.
pub fn new_session_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let local = 0u8;
    let seed = format!(
        "{nanos}-{}-{}-{:p}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst),
        &local
    );
    let mut b: Vec<u8> = crate::trust::sha256(seed.as_bytes())
        .as_bytes()
        .chunks(2)
        .take(16)
        .map(|h| u8::from_str_radix(std::str::from_utf8(h).unwrap_or("0"), 16).unwrap_or(0))
        .collect();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: Vec<String> = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        hex[0..4].concat(),
        hex[4..6].concat(),
        hex[6..8].concat(),
        hex[8..10].concat(),
        hex[10..16].concat()
    )
}

/// One context item as listed in the manifest.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub description: String,
    /// Rules files and memory carry their text: they stay in the prompt when short enough.
    pub inline_text: Option<String>,
}

impl Entry {
    fn plain(name: String, description: String) -> Self {
        Self {
            name,
            description,
            inline_text: None,
        }
    }
}

/// Every item the workspace offers, in manifest order.
pub fn entries(ws: &Workspace) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    for file in RULES_FILES {
        let path = ws.root.join(file);
        if !path.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        if text.trim().is_empty() {
            continue;
        }
        out.push(Entry {
            name: format!("rules:{file}"),
            description: msg(
                ws,
                "ctx_rules_desc",
                &[("chars", &text.chars().count().to_string())],
            ),
            inline_text: Some(text),
        });
    }
    let memory = crate::memory::read(ws)?;
    if !memory.trim().is_empty() {
        out.push(Entry {
            name: "memory".into(),
            description: msg(
                ws,
                "ctx_memory_desc",
                &[("lines", &memory.lines().count().to_string())],
            ),
            inline_text: Some(memory),
        });
    }
    for s in crate::skills::list(ws)? {
        out.push(Entry::plain(format!("skill:{}", s.name), s.description));
    }
    for (name, _) in DESIGN {
        out.push(Entry::plain(
            format!("design:{name}"),
            msg(ws, &format!("design_{name}"), &[]),
        ));
    }
    for name in workspace_designs(ws) {
        if !DESIGN.iter().any(|(n, _)| *n == name) && !CARDS.contains(&name.as_str()) {
            out.push(Entry::plain(
                format!("design:{name}"),
                msg(ws, "ctx_design_workspace", &[]),
            ));
        }
    }
    for (name, summary) in crate::mcp::list(ws)? {
        out.push(Entry::plain(
            format!("mcp:{name}"),
            msg(ws, "ctx_mcp_desc", &[("summary", &summary)]),
        ));
    }
    Ok(out)
}

/// Names of `.harness/design/*.md`.
fn workspace_designs(ws: &Workspace) -> Vec<String> {
    let Ok(dir) = std::fs::read_dir(ws.design_dir()) else {
        return Vec::new();
    };
    let mut names: Vec<String> = dir
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let p = e.path();
            (p.extension()? == "md")
                .then(|| p.file_stem()?.to_str().map(String::from))
                .flatten()
        })
        .filter(|n| check_name(n).is_ok())
        .collect();
    names.sort();
    names
}

/// The prompt's `{{context}}` section: short rules and memory inline, everything else as manifest
/// lines. Empty when there is nothing to show.
pub fn render(entries: &[Entry], inline_max_chars: usize, preface: &str) -> String {
    let inline = |e: &&Entry| {
        e.inline_text
            .as_ref()
            .is_some_and(|t| t.chars().count() <= inline_max_chars)
    };
    let rules: Vec<&Entry> = entries
        .iter()
        .filter(|e| e.name.starts_with("rules:"))
        .filter(inline)
        .collect();
    let memory: Vec<&Entry> = entries
        .iter()
        .filter(|e| e.name == "memory")
        .filter(inline)
        .collect();
    let mut blocks: Vec<String> = Vec::new();
    if !rules.is_empty() {
        let mut b = String::from("<project_context>\n");
        for e in &rules {
            let file = e.name.trim_start_matches("rules:");
            let text = e.inline_text.as_deref().unwrap_or_default();
            b.push_str(&format!(
                "<file path=\"{file}\">\n{}\n</file>\n",
                text.trim_end()
            ));
        }
        b.push_str("</project_context>");
        blocks.push(b);
    }
    for e in &memory {
        let text = e.inline_text.as_deref().unwrap_or_default();
        blocks.push(format!("<memory>\n{}\n</memory>", text.trim_end()));
    }
    let listed = manifest_lines(entries, inline_max_chars);
    if !listed.is_empty() {
        blocks.push(format!("{preface}\n{listed}"));
    }
    blocks.join("\n")
}

/// `- <name>: <description>` per item that is not inlined.
fn manifest_lines(entries: &[Entry], inline_max_chars: usize) -> String {
    entries
        .iter()
        .filter(|e| {
            e.inline_text
                .as_ref()
                .is_none_or(|t| t.chars().count() > inline_max_chars)
        })
        .map(|e| format!("- {}: {}", e.name, e.description))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The system prompt section for a workspace.
pub fn section(ws: &Workspace, config: &Config) -> Result<String> {
    section_inlining(ws, config.context.inline_max_chars)
}

/// The section with at most `inline_max_chars` characters of rules and memory inlined; `0` keeps
/// everything in the manifest (a chat turn that has no use for the project's rules).
pub fn section_inlining(ws: &Workspace, inline_max_chars: usize) -> Result<String> {
    Ok(render(
        &entries(ws)?,
        inline_max_chars,
        &msg(ws, "ctx_preface", &[]),
    ))
}

/// What `harness ctx list` prints: the manifest (items kept out of the prompt's inline part).
pub fn manifest(ws: &Workspace, config: &Config) -> Result<String> {
    let mut all = entries(ws)?;
    // A task's thread is offered only while the task is being dispatched.
    for id in crate::thread::dispatching_now(ws) {
        all.push(Entry::plain(
            format!("thread:{id:04}"),
            msg(ws, "ctx_thread_desc", &[("id", &format!("{id:04}"))]),
        ));
    }
    let lines = manifest_lines(&all, config.context.inline_max_chars);
    Ok(if lines.is_empty() {
        lines
    } else {
        format!("{}\n{lines}", msg(ws, "ctx_preface", &[]))
    })
}

/// A design guide: `.harness/design/<name>.md` if present, else the built-in one.
fn design(ws: &Workspace, name: &str) -> Result<String> {
    check_name(name)?;
    let path = ws.design_dir().join(format!("{name}.md"));
    if path.is_file() {
        return std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()));
    }
    match DESIGN.iter().find(|(n, _)| *n == name) {
        Some((_, text)) => Ok((*text).to_string()),
        None => bail!("no design guide {name:?}"),
    }
}

/// The content of an item. MCP servers have no content (see [`request_mcp`]).
pub fn load(ws: &Workspace, name: &str) -> Result<String> {
    let known = || {
        entries(ws)
            .map(|e| e.into_iter().map(|e| e.name).collect::<Vec<_>>().join(", "))
            .unwrap_or_default()
    };
    let (kind, rest) = name.split_once(':').unwrap_or((name, ""));
    let text = match kind {
        "memory" if rest.is_empty() => Some(crate::memory::read(ws)?),
        "rules" if RULES_FILES.contains(&rest) => {
            let path = ws.root.join(rest);
            path.is_file()
                .then(|| std::fs::read_to_string(&path))
                .transpose()
                .with_context(|| format!("reading {}", path.display()))?
        }
        "skill" => crate::skills::list(ws)?
            .into_iter()
            .find(|s| s.name == rest)
            .map(|s| std::fs::read_to_string(&s.path))
            .transpose()?,
        "design" => design(ws, rest).ok(),
        "rubric" if rest == "flow" => Some(crate::templates::raw(Some(ws), "flow-rubric")),
        "thread" => {
            let id = crate::tasks::parse_id(rest)?;
            crate::tasks::get(ws, id)?;
            let entries = crate::thread::read(ws, id);
            Some(if entries.is_empty() {
                msg(ws, "ctx_thread_empty", &[])
            } else {
                crate::thread::render(&entries)
            })
        }
        _ => None,
    };
    match text {
        Some(t) => Ok(t),
        None => bail!("no context item {name:?}; available: {}", known()),
    }
}

/// `<context name="...">` wrapper used when the user forces an item into a message.
pub fn wrap(name: &str, content: &str) -> String {
    format!(
        "<context name=\"{name}\">\n{}\n</context>",
        content.trim_end()
    )
}

/// Append a record of a load to `runs/context.jsonl`.
pub fn record_load(ws: &Workspace, item: &str, bytes: usize) -> Result<()> {
    std::fs::create_dir_all(ws.runs_dir())?;
    let mut record = json!({
        "ts": now_iso(),
        "session_id": std::env::var(SESSION_ENV).unwrap_or_default(),
        "item": item,
        "bytes": bytes,
    });
    if let Ok(task) = std::env::var(TASK_ENV) {
        record["task"] = json!(task);
        // Only skills and servers are scoped; other items (design guides, rules) are not.
        let scoped_kind = item.starts_with("skill:") || item.starts_with("mcp:");
        if let (true, Ok(listed)) = (scoped_kind, std::env::var(LISTED_ENV)) {
            if !listed.split(',').any(|l| l == item) {
                record["unlisted"] = json!(true);
            }
        }
    }
    let path = ws.context_log_path();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    writeln!(file, "{record}").with_context(|| format!("writing {}", path.display()))
}

/// Names of the servers in `mcp.json`.
fn server_names(ws: &Workspace) -> Result<Vec<String>> {
    Ok(crate::mcp::list(ws)?.into_iter().map(|(n, _)| n).collect())
}

/// Fails unless `mcp.json` has a server called `name`.
pub fn server_exists(ws: &Workspace, name: &str) -> Result<()> {
    if server_names(ws)?.iter().any(|n| n == name) {
        Ok(())
    } else {
        bail!("no MCP server {name:?} in .harness/mcp.json")
    }
}

/// Record that the agent wants MCP server `name` and return the line it should read. The session
/// watcher picks the request up when the turn ends.
pub fn request_mcp(ws: &Workspace, name: &str) -> Result<String> {
    server_exists(ws, name)?;
    let dir = ws.mcp_requests_dir();
    std::fs::create_dir_all(&dir)?;
    let record = json!({
        "name": name,
        "session_id": std::env::var(SESSION_ENV).unwrap_or_default(),
        "ts": now_iso(),
    });
    let path = dir.join(format!("{name}.json"));
    std::fs::write(&path, record.to_string())
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(msg(ws, "ctx_mcp_requested", &[("name", name)]))
}

/// Take the pending MCP requests that belong to `session_id`. Returns the server names, sorted.
pub fn take_mcp_requests(ws: &Workspace, session_id: &str) -> Vec<String> {
    let Ok(dir) = std::fs::read_dir(ws.mcp_requests_dir()) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for entry in dir.filter_map(|e| e.ok()) {
        let path = entry.path();
        let Some(rec) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        else {
            continue;
        };
        let sid = rec["session_id"].as_str().unwrap_or_default();
        if sid == session_id {
            if let Some(name) = rec["name"].as_str() {
                names.push(name.to_string());
            }
            let _ = std::fs::remove_file(&path);
        }
    }
    names.sort();
    names
}

/// The message that continues a session after the servers in `names` were attached
/// (`prompts/mcp-continue.md`).
pub fn mcp_continuation(ws: &Workspace, names: &[String]) -> String {
    let enabled: Vec<String> = names
        .iter()
        .map(|n| msg(ws, "mcp_enabled", &[("name", n)]))
        .collect();
    crate::templates::text(
        Some(ws),
        "mcp-continue",
        &[("enabled", &enabled.join("; "))],
    )
}

/// One line of `prompts/messages.md`.
fn msg(ws: &Workspace, key: &str, vars: &[(&str, &str)]) -> String {
    crate::templates::message(Some(ws), key, vars)
}

/// Make `harness` resolve to this binary for the processes started from here on.
pub fn expose_binary_on_path() -> Result<()> {
    if let Some(dir) = std::env::current_exe()?.parent() {
        // Once is enough: a long-lived `harness serve` calls this for every request.
        let current = std::env::var_os("PATH").unwrap_or_default();
        if std::env::split_paths(&current)
            .next()
            .is_some_and(|first| first == dir)
        {
            return Ok(());
        }
        let mut paths = vec![dir.to_path_buf()];
        paths.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        std::env::set_var("PATH", std::env::join_paths(paths)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(text: &str) -> Entry {
        Entry {
            name: "rules:AGENTS.md".into(),
            description: "project rules".into(),
            inline_text: Some(text.into()),
        }
    }

    #[test]
    fn short_rules_inline_and_long_ones_go_to_the_manifest() {
        let e = vec![rules("be nice")];
        let out = render(&e, 10, PREFACE);
        assert_eq!(
            out,
            "<project_context>\n<file path=\"AGENTS.md\">\nbe nice\n</file>\n</project_context>"
        );
        let out = render(&e, 3, PREFACE);
        assert_eq!(out, format!("{PREFACE}\n- rules:AGENTS.md: project rules"));
    }

    #[test]
    fn no_entries_render_nothing() {
        assert_eq!(render(&[], 2000, PREFACE), "");
    }

    const PREFACE: &str = "Load an item with `harness ctx load <name>` when the task needs it.";

    #[test]
    fn continuation_names_every_server() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        assert_eq!(
            mcp_continuation(&ws, &["fs".into()]),
            "mcp:fs is now enabled; continue."
        );
        assert_eq!(
            mcp_continuation(&ws, &["a".into(), "b".into()]),
            "mcp:a is now enabled; mcp:b is now enabled; continue."
        );
    }

    #[test]
    fn wrap_prefixes_the_name() {
        assert_eq!(
            wrap("memory", "- a\n"),
            "<context name=\"memory\">\n- a\n</context>"
        );
    }
}
