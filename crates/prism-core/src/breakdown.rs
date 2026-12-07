//! The context panel's numbers: what fills a session's context window, modelled on Claude
//! desktop's. Exact figures come from the last assistant message's usage; the fixed overhead
//! (system prompt, tool definitions, MCP schemas) is measured once per configuration with a
//! cheap probe and split by estimate. Every estimated figure says so (`exact: false`).

use crate::backend::{Backend, Probe};
use crate::catalogue;
use crate::engine::{safe_file_name, DispatchRecord};
use crate::modes::Kind;
use crate::setup::{Overrides, Setup};
use crate::stream::Event;
use crate::workspace::Workspace;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

/// The probe's user message ("ok") counted in its input, in tokens.
const PROBE_USER_TOKENS: u64 = 1;

/// What to compute.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// The session to look at; `None` is the latest one.
    pub session: Option<String>,
    /// Allow the overhead probe (one cheap call) when none is cached for this configuration.
    pub probe: bool,
    /// The call profile to measure; `None` is the one the session last used (see `modes`), and a
    /// session with none is measured as Code.
    pub profile: Option<crate::modes::Kind>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Total {
    /// Current context size: the last assistant message's input plus cached tokens (exact).
    pub tokens: u64,
    /// The model's context window from the catalogue.
    pub limit: Option<u64>,
    /// `tokens / limit`, one decimal.
    pub percent: Option<f64>,
    pub exact: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoCompact {
    /// `"<tokens>"`, `"off"` or `"default"` (the CLI's own).
    pub setting: String,
    /// The window handed to the backend, when there is one.
    pub window: Option<u64>,
    /// The context size compaction is meant to fire at.
    pub trigger: Option<u64>,
    /// `limit - trigger`: the headroom kept free for compaction.
    pub buffer: Option<u64>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Category {
    pub key: String,
    pub label: String,
    /// `None`: unknown.
    pub tokens: Option<u64>,
    pub percent: Option<f64>,
    pub exact: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Overhead {
    /// System prompt plus tools plus MCP, as measured by the probe (user message removed).
    pub tokens: Option<u64>,
    pub measured: bool,
    /// The measurement came from the cache.
    pub cached: bool,
    pub cli_version: String,
    pub probe_model: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LastCompaction {
    pub ts: String,
    pub pre_tokens: u64,
    pub post_tokens: u64,
    pub trigger: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Loaded {
    pub item: String,
    pub bytes: u64,
    /// Estimated: bytes / 4.
    pub tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServer {
    pub name: String,
    /// `None`: the prism cannot list this server's tools.
    pub tools: Option<u64>,
    /// Estimated: characters of the tool schemas / 4.
    pub tokens: Option<u64>,
}

/// Everything the context panel shows. The serialized shape is what front ends consume; keys are
/// stable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Breakdown {
    pub session_id: String,
    pub model: String,
    pub limit: Option<u64>,
    pub total: Total,
    pub auto_compact: AutoCompact,
    pub categories: Vec<Category>,
    pub overhead: Overhead,
    pub last_compaction: Option<LastCompaction>,
    pub loaded_context: Vec<Loaded>,
    pub mcp_servers: Vec<McpServer>,
    pub memory_lines: u64,
    /// The call profile the overhead is measured for: `ask`, `research` or `build` (Code).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

/// A measured overhead, remembered per configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Measured {
    key: String,
    cli_version: String,
    model: String,
    /// The whole input of the probe call.
    total: u64,
    ts: String,
}

fn cache_path() -> PathBuf {
    catalogue::cache_dir().join("context-overhead.jsonl")
}

fn cached(key: &str) -> Option<Measured> {
    std::fs::read_to_string(cache_path())
        .ok()?
        .lines()
        .filter_map(|l| serde_json::from_str::<Measured>(l).ok())
        .rfind(|m| m.key == key)
}

fn remember(m: &Measured) {
    let _ = std::fs::create_dir_all(catalogue::cache_dir());
    if let (Ok(mut f), Ok(line)) = (
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(cache_path()),
        serde_json::to_string(m),
    ) {
        let _ = writeln!(f, "{line}");
    }
}

/// Characters / 4, rounded up: the estimate used wherever no count is available.
fn estimate(text: &str) -> u64 {
    (text.chars().count() as u64).div_ceil(4)
}

fn percent(tokens: u64, limit: Option<u64>) -> Option<f64> {
    let limit = limit.filter(|l| *l > 0)?;
    Some((tokens as f64 / limit as f64 * 1000.0).round() / 10.0)
}

/// What a session's transcript shows.
#[derive(Default)]
struct Seen {
    model: Option<String>,
    mcp_servers: Vec<String>,
    /// The last main-thread assistant message's context size.
    context: Option<u64>,
    compaction: Option<(u64, u64, String)>,
}

fn read_transcript(ws: &Workspace, backend: &dyn Backend, session: &str) -> Result<Seen> {
    let parse = backend
        .transcript_parser()
        .with_context(|| format!("backend {} has no transcript parser", backend.name()))?;
    let path = ws
        .transcripts_dir()
        .join(format!("{}.jsonl", safe_file_name(session)));
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("no transcript for session {session} ({})", path.display()))?;
    let mut seen = Seen::default();
    for line in text.lines() {
        // A subagent's messages carry their own, smaller context; only the main thread counts.
        let from_subagent =
            serde_json::from_str::<Value>(line).is_ok_and(|v| !v["parent_tool_use_id"].is_null());
        for event in parse(line) {
            match event {
                Event::Init {
                    model, mcp_servers, ..
                } => {
                    if !model.is_empty() {
                        seen.model = Some(model);
                    }
                    seen.mcp_servers = mcp_servers;
                }
                Event::Usage(u) if !from_subagent => {
                    seen.context =
                        Some(u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens);
                }
                Event::Compacted {
                    pre_tokens,
                    post_tokens,
                    trigger,
                    ..
                } => seen.compaction = Some((pre_tokens, post_tokens, trigger)),
                _ => {}
            }
        }
    }
    if seen.context.is_none() {
        bail!("session {session} has no assistant message with usage yet");
    }
    Ok(seen)
}

fn dispatch_records(ws: &Workspace) -> Vec<DispatchRecord> {
    std::fs::read_to_string(ws.dispatches_path())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// The newest session that has a transcript: the last dispatch record's, else the newest file.
fn latest_session(ws: &Workspace) -> Result<String> {
    let has = |id: &str| {
        ws.transcripts_dir()
            .join(format!("{}.jsonl", safe_file_name(id)))
            .is_file()
    };
    if let Some(r) = dispatch_records(ws)
        .into_iter()
        .rfind(|r| !r.session_id.is_empty() && has(&r.session_id))
    {
        return Ok(r.session_id);
    }
    let newest = std::fs::read_dir(ws.transcripts_dir())
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok());
    newest
        .and_then(|e| {
            e.path()
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
        })
        .context("no sessions yet; run `prism ask` or `prism chat` first")
}

fn loaded_items(ws: &Workspace, session: &str) -> Vec<Loaded> {
    std::fs::read_to_string(ws.context_log_path())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["session_id"] == session)
        .map(|v| {
            let bytes = v["bytes"].as_u64().unwrap_or(0);
            Loaded {
                item: v["item"].as_str().unwrap_or_default().to_string(),
                bytes,
                tokens: bytes.div_ceil(4),
            }
        })
        .collect()
}

/// The servers of the session with their tool counts and estimated schema sizes. The prism
/// lists its own extension tools directly and asks stdio servers; anything else is unknown.
fn mcp_servers(ws: &Workspace, setup: &Setup, names: &[String]) -> Vec<McpServer> {
    names
        .iter()
        .map(|name| {
            let tools: Option<Vec<Value>> = if name == "prism" && !setup.ext.tools().is_empty() {
                Some(
                    setup
                        .ext
                        .tools()
                        .into_iter()
                        .map(|t| {
                            serde_json::json!({"name": t.name, "description": t.description,
                                "inputSchema": t.schema})
                        })
                        .collect(),
                )
            } else {
                crate::mcp::list_tools(
                    ws,
                    name,
                    Duration::from_secs(setup.config.context.mcp_list_timeout_secs),
                )
                .ok()
            };
            McpServer {
                name: name.clone(),
                tools: tools.as_ref().map(|t| t.len() as u64),
                tokens: tools.map(|t| estimate(&serde_json::to_string(&t).unwrap_or_default())),
            }
        })
        .collect()
}

/// The overhead probe for `spec`'s configuration: cached, else (when allowed) measured now.
fn overhead(
    backend: &dyn Backend,
    spec: &crate::backend::CallSpec,
    allow_probe: bool,
) -> (Option<u64>, bool, String, String) {
    let version = backend.runtime().map(|r| r.version).unwrap_or_default();
    let key = crate::trust::sha256(
        format!(
            "{version}\n{}\n{}\n{}\n{}",
            spec.tools.join(","),
            spec.enabled_mcp.join(","),
            spec.system_prompt,
            crate::agents::agents_json(&spec.agents),
        )
        .as_bytes(),
    );
    if let Some(m) = cached(&key) {
        return (Some(m.total), true, version, m.model);
    }
    if allow_probe {
        if let Probe::Done { input_total } = backend.overhead_probe(spec) {
            remember(&Measured {
                key,
                cli_version: version.clone(),
                model: spec.model.clone(),
                total: input_total,
                ts: crate::engine::now_iso(),
            });
            return (Some(input_total), false, version, spec.model.clone());
        }
    }
    (None, false, version, spec.model.clone())
}

fn category(
    key: &str,
    label: &str,
    tokens: Option<u64>,
    limit: Option<u64>,
    exact: bool,
) -> Category {
    Category {
        key: key.into(),
        label: label.into(),
        tokens,
        percent: tokens.and_then(|t| percent(t, limit)),
        exact,
    }
}

/// The context size a `[models.<name>]` entry states for `model` (its name or its wire name).
pub fn configured_window(config: &crate::config::Config, model: &str) -> Option<u64> {
    let entries = &config.models.entries;
    entries
        .get(model)
        .or_else(|| {
            entries
                .values()
                .find(|e| !e.model.is_empty() && e.model == model)
        })
        .map(|e| e.context_window)
        .filter(|c| *c > 0)
}

/// The breakdown of a session's context. Fails when there is no such session or it has no
/// assistant message yet.
pub fn breakdown(
    ws: &Workspace,
    setup: &Setup,
    backend: &dyn Backend,
    opts: &Options,
) -> Result<Breakdown> {
    let session = match &opts.session {
        Some(s) => s.clone(),
        None => latest_session(ws)?,
    };
    let seen = read_transcript(ws, backend, &session)?;
    let backend_name = setup.backend_name(None).to_string();
    let model = seen
        .model
        .clone()
        .unwrap_or_else(|| setup.resolve_model(&backend_name, &setup.config.model).id);
    let total_tokens = seen.context.unwrap_or(0);
    // The model's own settings come first; the online list is only a fallback.
    let limit = configured_window(&setup.config, &model).or_else(|| {
        backend
            .provider()
            .and_then(|p| setup.models.catalogue().find(p, &model))
            .map(|m| m.context)
            .filter(|c| *c > 0)
    });

    let eff = setup.compaction_with(&backend_name, &model, None);
    let (setting, window) = match eff.compaction {
        crate::compaction::Compaction::Window(n) => (n.to_string(), Some(n)),
        crate::compaction::Compaction::Off => ("off".to_string(), None),
        crate::compaction::Compaction::Default => ("default".to_string(), None),
    };
    let auto_compact = AutoCompact {
        setting,
        window,
        trigger: eff.trigger,
        buffer: limit.zip(eff.trigger).map(|(l, t)| l.saturating_sub(t)),
        source: eff.source.clone(),
    };

    // The probe runs with the call's real flags, the session's MCP servers attached, on the
    // cheapest family.
    let servers: Vec<String> = seen.mcp_servers.clone();
    let profile = opts
        .profile
        .or_else(|| crate::modes::recall(ws, &session).and_then(|s| s.profile));
    let spec = match profile {
        Some(kind @ (Kind::Ask | Kind::Research)) => {
            // The saved servers include research's own; the profile adds them again itself.
            let (_, req) = setup.chat_session(ws, kind, Some("haiku"), None, &servers)?;
            req.spec
        }
        _ => setup.spec(
            ws,
            Overrides {
                model: Some("haiku"),
                enabled_mcp: &servers,
                ..Overrides::default()
            },
        ),
    };
    let (probed, cached_hit, cli_version, probe_model) = overhead(backend, &spec, opts.probe);
    let measured = probed.map(|p| p.saturating_sub(PROBE_USER_TOKENS));

    // Estimated pieces of the rendered prompt.
    let entries = crate::context::entries(ws).unwrap_or_default();
    let memory_text = crate::memory::read(ws).unwrap_or_default();
    let lean = matches!(profile, Some(Kind::Ask | Kind::Research));
    let inline_max = if lean {
        0
    } else {
        setup.config.context.inline_max_chars
    };
    let memory_inline = entries
        .iter()
        .find(|e| e.name == "memory")
        .and_then(|e| e.inline_text.as_ref())
        .filter(|t| t.chars().count() <= inline_max);
    let memory_est = memory_inline.map_or(0, |t| estimate(&format!("<memory>\n{t}\n</memory>")));
    let manifest_est = if lean {
        estimate(&crate::context::section_inlining(ws, 0).unwrap_or_default())
    } else {
        estimate(&crate::context::manifest(ws, &setup.config).unwrap_or_default())
    };
    let prompt_est = estimate(&spec.system_prompt);

    let mcp = mcp_servers(ws, setup, &servers);
    let mcp_known = mcp.iter().all(|s| s.tokens.is_some());
    let mcp_est: u64 = mcp.iter().filter_map(|s| s.tokens).sum();

    // Split the overhead: our prompt first (by estimate), then MCP schemas (by estimate), and
    // the CLI's own tool definitions get the remainder. Without a measurement only the
    // estimates exist.
    let cap = measured.unwrap_or(u64::MAX);
    let sys_total = prompt_est.min(cap);
    let memory = memory_est.min(sys_total);
    let manifest = manifest_est.min(sys_total - memory);
    let base = sys_total - memory - manifest;
    let rest = measured.map(|o| o - sys_total);
    let mcp_tokens = (mcp_known && !mcp.is_empty())
        .then(|| rest.map_or(mcp_est, |r| mcp_est.min(r)))
        .or_else(|| mcp.is_empty().then_some(0));
    let system_tools = rest.map(|r| r - mcp_tokens.unwrap_or(0));
    let overhead_used = measured.unwrap_or(sys_total + mcp_tokens.unwrap_or(0));

    let loaded = loaded_items(ws, &session);
    let loaded_tokens: u64 = loaded.iter().map(|l| l.tokens).sum();
    let in_messages = total_tokens.saturating_sub(overhead_used);
    let loaded_shown = loaded_tokens.min(in_messages);
    let messages = in_messages - loaded_shown;
    let free = limit.map(|l| l.saturating_sub(total_tokens));

    let categories = vec![
        category("messages", "Messages", Some(messages), limit, false),
        category("system_tools", "System tools", system_tools, limit, false),
        category("mcp_tools", "MCP tools", mcp_tokens, limit, mcp.is_empty()),
        category("system_prompt", "System prompt", Some(base), limit, false),
        category(
            "skills",
            "Skills/context manifest",
            Some(manifest),
            limit,
            false,
        ),
        category("memory", "Memory", Some(memory), limit, false),
        category(
            "loaded_context",
            "Loaded context items",
            Some(loaded_shown),
            limit,
            false,
        ),
        category("free_space", "Free space", free, limit, true),
    ];

    let last_compaction = seen.compaction.map(|(pre, post, trigger)| LastCompaction {
        ts: dispatch_records(ws)
            .into_iter()
            .rfind(|r| r.session_id == session && r.compactions > 0)
            .map(|r| r.ts)
            .unwrap_or_default(),
        pre_tokens: pre,
        post_tokens: post,
        trigger,
    });

    Ok(Breakdown {
        session_id: session,
        model,
        limit,
        total: Total {
            tokens: total_tokens,
            limit,
            percent: percent(total_tokens, limit),
            exact: true,
        },
        auto_compact,
        categories,
        overhead: Overhead {
            tokens: measured,
            measured: measured.is_some(),
            cached: cached_hit,
            cli_version,
            probe_model,
        },
        last_compaction,
        loaded_context: loaded,
        mcp_servers: mcp,
        memory_lines: memory_text.lines().filter(|l| !l.trim().is_empty()).count() as u64,
        profile: profile.map(|k| k.word().to_string()),
    })
}

fn pct(p: Option<f64>) -> String {
    p.map_or(String::new(), |p| format!("{p:.1}%"))
}

/// The text a terminal prints; estimated numbers carry `≈`.
pub fn render(b: &Breakdown) -> String {
    let mut out = format!("session {} on {}\n", b.session_id, b.model);
    match b.limit {
        Some(l) => out.push_str(&format!(
            "context: {} / {l} tokens ({})\n",
            b.total.tokens,
            pct(b.total.percent)
        )),
        None => out.push_str(&format!(
            "context: {} tokens (the catalogue has no limit for {})\n",
            b.total.tokens, b.model
        )),
    }
    let a = &b.auto_compact;
    out.push_str(&format!("Auto-compact: {} ({})", a.setting, a.source));
    match (a.trigger, a.buffer) {
        (Some(t), Some(buf)) => out.push_str(&format!("; fires near {t}, buffer ≈{buf}\n")),
        (Some(t), None) => out.push_str(&format!("; fires near {t}\n")),
        _ => out.push('\n'),
    }
    out.push_str(&match b.overhead.tokens {
        Some(t) => format!(
            "overhead: {t} tokens (system prompt, tools, MCP; measured with {} on {}{})\n",
            if b.overhead.cli_version.is_empty() {
                "the CLI"
            } else {
                &b.overhead.cli_version
            },
            b.overhead.probe_model,
            if b.overhead.cached { ", cached" } else { "" }
        ),
        None => "overhead: not measured; the split below is estimated\n".to_string(),
    });
    if let Some(p) = &b.profile {
        out.push_str(&format!("profile: {p}\n"));
    }
    out.push('\n');
    for c in &b.categories {
        let tokens = match (c.tokens, c.exact) {
            (Some(t), true) => format!("{t}"),
            (Some(t), false) => format!("≈{t}"),
            (None, _) => "unknown".to_string(),
        };
        out.push_str(&format!(
            "  {:<24} {:>10} {:>7}\n",
            c.label,
            tokens,
            pct(c.percent)
        ));
    }
    out.push('\n');
    match &b.last_compaction {
        Some(c) => out.push_str(&format!(
            "last compaction: {} {} -> {} tokens ({})\n",
            c.ts, c.pre_tokens, c.post_tokens, c.trigger
        )),
        None => out.push_str("last compaction: none\n"),
    }
    if !b.loaded_context.is_empty() {
        out.push_str(&format!(
            "loaded context items ({}):\n",
            b.loaded_context.len()
        ));
        for l in &b.loaded_context {
            out.push_str(&format!(
                "  {} {} bytes ≈{} tokens\n",
                l.item, l.bytes, l.tokens
            ));
        }
    }
    if !b.mcp_servers.is_empty() {
        out.push_str("MCP servers:\n");
        for s in &b.mcp_servers {
            match (s.tools, s.tokens) {
                (Some(n), Some(t)) => {
                    out.push_str(&format!("  {} {n} tools ≈{t} tokens\n", s.name))
                }
                _ => out.push_str(&format!("  {} tools unknown\n", s.name)),
            }
        }
    }
    out.push_str(&format!("memory: {} lines\n", b.memory_lines));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_round_up_and_percent_has_one_decimal() {
        assert_eq!(estimate(""), 0);
        assert_eq!(estimate("ok"), 1);
        assert_eq!(estimate("abcdefghi"), 3);
        assert_eq!(percent(6000, Some(200_000)), Some(3.0));
        assert_eq!(percent(1, Some(3)), Some(33.3));
        assert_eq!(percent(1, None), None);
        assert_eq!(percent(1, Some(0)), None);
    }

    #[test]
    fn the_models_own_context_size_beats_the_online_list() {
        let cfg = "[models.qwen4]\nbackend = \"pi\"\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"qwen4-35b\"\ncontext_window = 131072\n\n[models.bare]\nbackend = \"pi\"\nbase_url = \"http://127.0.0.1:2/v1\"\n";
        let setup = crate::config::Config::parse(cfg).unwrap();
        assert_eq!(configured_window(&setup, "qwen4"), Some(131_072));
        assert_eq!(configured_window(&setup, "qwen4-35b"), Some(131_072));
        assert_eq!(configured_window(&setup, "bare"), None);
        assert_eq!(configured_window(&setup, "sonnet"), None);
    }
}
