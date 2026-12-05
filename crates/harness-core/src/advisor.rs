//! The live advisor: recommendations from hard facts only (dispatch records, `context.jsonl`,
//! transcripts, catalogue prices, file sizes). It only recommends; it never changes anything.
//! Thresholds live in `[advisor]` in `harness.toml`.

use crate::backend::{self, TranscriptParser};
use crate::catalogue;
use crate::config::{AdvisorConfig, Config};
use crate::engine::DispatchRecord;
use crate::fingerprint;
use crate::models::Models;
use crate::stats;
use crate::stream::Event;
use crate::workspace::Workspace;
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

/// How many recent sessions the transcript rules read.
const SCAN_SESSIONS: usize = 50;

/// One recommendation.
#[derive(Debug, Clone, PartialEq)]
pub struct Hint {
    pub rule: &'static str,
    /// The file or setting to change.
    pub target: String,
    pub message: String,
}

impl Hint {
    /// Identity for "at most once per session": the message carries counts that grow.
    pub fn key(&self) -> String {
        format!("{}|{}", self.rule, self.target)
    }

    pub fn line(&self) -> String {
        format!("hint[{}] {}: {}", self.rule, self.target, self.message)
    }
}

fn hint(rule: &'static str, target: impl Into<String>, message: String) -> Hint {
    Hint {
        rule,
        target: target.into(),
        message,
    }
}

/// All recommendations for the workspace; `since` limits dispatch records to a date.
pub fn advise(
    ws: &Workspace,
    config: &Config,
    models: &Models,
    since: Option<&str>,
) -> Result<Vec<Hint>> {
    let a = &config.advisor;
    let records = stats::load(ws, since)?;
    let sessions = recent_sessions(&records, SCAN_SESSIONS);
    let transcripts = read_transcripts(ws, config, &sessions);
    let mut out = Vec::new();
    expensive_for_tiny_turns(config, models, &records, &mut out);
    repeated_retries(ws, config, models, &records, &mut out);
    escalations(config, &records, &mut out);
    skills_never_loaded(ws, a, &records, &mut out);
    skills_without_follow_up(a, &transcripts, &mut out);
    size_limits(ws, config, &mut out);
    mcp_unused(ws, a, &transcripts, &mut out);
    oversized_output(ws, a, &transcripts, &mut out);
    should_delegate(ws, a, &transcripts, &mut out);
    unlisted_loads(ws, a, &mut out);
    cli_drift(a, &mut out);
    Ok(out)
}

fn provider_of(config: &Config, rec: &DispatchRecord) -> Option<&'static str> {
    let name = if rec.backend.is_empty() {
        &config.backend
    } else {
        &rec.backend
    };
    backend::provider_of(config, name)
}

fn agent_target(agent: &Option<String>) -> String {
    match agent {
        Some(a) => format!(".harness/agents/{a}.md (model)"),
        None => ".harness/harness.toml (model)".to_string(),
    }
}

fn expensive_for_tiny_turns(
    config: &Config,
    models: &Models,
    records: &[DispatchRecord],
    out: &mut Vec<Hint>,
) {
    let a = &config.advisor;
    let mut groups: BTreeMap<(Option<String>, String), usize> = BTreeMap::new();
    for r in records {
        let tiny = !r.is_error
            && r.output_tokens < a.tiny_turn_max_output_tokens
            && r.tool_counts.values().sum::<u64>() == 0;
        if tiny {
            *groups
                .entry((r.agent.clone(), r.model.clone()))
                .or_default() += 1;
        }
    }
    let Some(rec) = records.last() else { return };
    let Some(provider) = provider_of(config, rec) else {
        return;
    };
    let Some(cheapest) = models.cheapest_available(provider) else {
        return;
    };
    let cheap_price = cheapest.input.unwrap_or(0.0);
    for ((agent, model), n) in groups {
        let price = models
            .catalogue()
            .find(provider, &model)
            .and_then(|m| m.input);
        let Some(price) = price.filter(|_| cheap_price > 0.0) else {
            continue;
        };
        let ratio = price / cheap_price;
        if n >= a.tiny_turn_min_count && ratio >= a.price_ratio {
            let family = catalogue::family_of(&cheapest.id).unwrap_or_else(|| cheapest.id.clone());
            out.push(hint(
                "expensive-model",
                agent_target(&agent),
                format!(
                    "{n} turns with under {} output tokens and no tool calls ran on {model}, \
                     {ratio:.1}x the input price of {} ({}); consider model = \"{family}\"",
                    a.tiny_turn_max_output_tokens, cheapest.id, family
                ),
            ));
        }
    }
}

fn repeated_retries(
    ws: &Workspace,
    config: &Config,
    models: &Models,
    records: &[DispatchRecord],
    out: &mut Vec<Hint>,
) {
    let Some(provider) = records.last().and_then(|r| provider_of(config, r)) else {
        return;
    };
    let Some(cheapest) = models.cheapest_available(provider).map(|m| m.id.clone()) else {
        return;
    };
    let Ok(tasks) = crate::tasks::list(ws) else {
        return;
    };
    for task in tasks.iter().filter(|t| t.state == crate::tasks::BLOCKED) {
        let Ok(wf) = crate::workflow::load_lenient(ws, &task.workflow) else {
            continue;
        };
        let id = format!("{:04}", task.id);
        for st in &wf.states {
            let runs: Vec<&DispatchRecord> = records
                .iter()
                .filter(|r| r.task.as_deref() == Some(&id) && r.state.as_deref() == Some(&st.id))
                .collect();
            let all_cheapest = !runs.is_empty() && runs.iter().all(|r| r.model == cheapest);
            if runs.len() as u32 >= st.max_attempts && all_cheapest {
                out.push(hint(
                    "repeated-retries",
                    agent_target(&st.agent),
                    format!(
                        "task {id} state {} used {} attempts on {cheapest}, the cheapest model, \
                         and ended blocked; try a stronger model for this role",
                        st.id,
                        runs.len()
                    ),
                ));
            }
        }
    }
}

/// Per role: the tasks it ran in, the tasks it was escalated in, and the model it escalated to.
type RoleTasks<'a> = (BTreeSet<&'a str>, BTreeSet<&'a str>, Option<String>);

/// A role that auto mode escalated in many of its tasks should start on a higher model.
fn escalations(config: &Config, records: &[DispatchRecord], out: &mut Vec<Hint>) {
    let a = &config.advisor;
    let mut roles: BTreeMap<String, RoleTasks> = BTreeMap::new();
    for r in records {
        let (Some(agent), Some(task)) = (&r.agent, r.task.as_deref()) else {
            continue;
        };
        let e = roles.entry(agent.clone()).or_default();
        e.0.insert(task);
        if r.escalated_from.is_some() {
            e.1.insert(task);
            e.2.get_or_insert_with(|| {
                catalogue::family_of(&r.model).unwrap_or_else(|| r.model.clone())
            });
        }
    }
    for (agent, (all, esc, higher)) in roles {
        let (n, m) = (esc.len(), all.len());
        let (Some(higher), true) = (higher, n >= a.escalation_min_tasks.max(1)) else {
            continue;
        };
        if n as f64 / m as f64 >= a.escalation_ratio {
            out.push(hint(
                "escalation",
                agent_target(&Some(agent.clone())),
                format!(
                    "role {agent} escalated in {n} of {m} tasks: consider starting it on {higher}"
                ),
            ));
        }
    }
}

/// Session ids, oldest first, keeping the last `n`.
fn recent_sessions(records: &[DispatchRecord], n: usize) -> Vec<(String, String)> {
    let mut seen = BTreeSet::new();
    let mut v: Vec<(String, String)> = Vec::new();
    for r in records {
        if seen.insert(r.session_id.clone()) {
            v.push((r.session_id.clone(), r.backend.clone()));
        }
    }
    v.split_off(v.len().saturating_sub(n))
}

fn skills_never_loaded(
    ws: &Workspace,
    a: &AdvisorConfig,
    records: &[DispatchRecord],
    out: &mut Vec<Hint>,
) {
    let window = recent_sessions(records, a.skill_sessions);
    if window.len() < a.skill_sessions || a.skill_sessions == 0 {
        return;
    }
    let first = window[0].0.as_str();
    let Some(start) = records
        .iter()
        .find(|r| r.session_id == first)
        .map(|r| r.ts.clone())
    else {
        return;
    };
    let loaded: BTreeSet<String> = std::fs::read_to_string(ws.context_log_path())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["ts"].as_str().is_some_and(|t| t >= start.as_str()))
        .filter_map(|v| v["item"].as_str().map(String::from))
        .collect();
    for s in crate::skills::list(ws).unwrap_or_default() {
        if !loaded.contains(&format!("skill:{}", s.name)) {
            out.push(hint(
                "skill-unused",
                format!(".harness/skills/{}/SKILL.md", s.name),
                format!(
                    "skill {} was never loaded in the last {} sessions; its manifest line is paid \
                     on every call; remove it or sharpen its description",
                    s.name, a.skill_sessions
                ),
            ));
        }
    }
}

/// A task whose agent loaded skills or servers outside the task's `skills:`/`mcp:` lists.
fn unlisted_loads(ws: &Workspace, a: &AdvisorConfig, out: &mut Vec<Hint>) {
    let mut by_task: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for v in std::fs::read_to_string(ws.context_log_path())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["unlisted"] == true)
    {
        if let (Some(task), Some(item)) = (v["task"].as_str(), v["item"].as_str()) {
            by_task
                .entry(task.to_string())
                .or_default()
                .insert(item.to_string());
        }
    }
    for (task, items) in by_task {
        if items.len() >= a.unlisted_load_min.max(1) {
            let names: Vec<&str> = items.iter().map(String::as_str).collect();
            out.push(hint(
                "task-under-scoped",
                format!(".harness/tasks/{task}-*.md (skills, mcp)"),
                format!(
                    "task {task} loaded {} unlisted items ({}): the planner under-scoped it",
                    items.len(),
                    names.join(", ")
                ),
            ));
        }
    }
}

/// A recorded session: its id and parsed events.
struct Transcript {
    session: String,
    events: Vec<Event>,
}

fn read_transcripts(
    ws: &Workspace,
    config: &Config,
    sessions: &[(String, String)],
) -> Vec<Transcript> {
    let mut parsers: HashMap<String, Option<TranscriptParser>> = HashMap::new();
    let mut out = Vec::new();
    for (id, backend_name) in sessions {
        let name = if backend_name.is_empty() {
            config.backend.clone()
        } else {
            backend_name.clone()
        };
        let parser = *parsers.entry(name.clone()).or_insert_with(|| {
            backend::resolve(config, &name)
                .ok()
                .and_then(|b| b.transcript_parser())
        });
        let Some(parse) = parser else { continue };
        let path = ws.transcripts_dir().join(format!("{id}.jsonl"));
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        out.push(Transcript {
            session: id.clone(),
            events: text.lines().flat_map(parse).collect(),
        });
    }
    out
}

fn skills_without_follow_up(a: &AdvisorConfig, ts: &[Transcript], out: &mut Vec<Hint>) {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for t in ts {
        let uses: Vec<&Event> = t
            .events
            .iter()
            .filter(|e| matches!(e, Event::ToolUse { .. }))
            .collect();
        let mut loaded_here = BTreeSet::new();
        for (i, e) in uses.iter().enumerate() {
            let Event::ToolUse { input, .. } = e else {
                continue;
            };
            let cmd = input["command"].as_str().unwrap_or_default();
            let Some(skill) = cmd
                .split("ctx load skill:")
                .nth(1)
                .and_then(|r| r.split_whitespace().next())
            else {
                continue;
            };
            if i + 1 == uses.len() {
                loaded_here.insert(skill.to_string());
            }
        }
        for s in loaded_here {
            *counts.entry(s).or_default() += 1;
        }
    }
    for (skill, n) in counts {
        if n >= a.skill_no_tool_min {
            out.push(hint(
                "skill-no-follow-up",
                format!(".harness/skills/{skill}/SKILL.md"),
                format!(
                    "skill {skill} was loaded in {n} sessions and no tool was used afterwards; \
                     it may not be changing what the agent does; trim it or fold it into the system prompt"
                ),
            ));
        }
    }
}

fn size_limits(ws: &Workspace, config: &Config, out: &mut Vec<Hint>) {
    let a = &config.advisor;
    for s in crate::skills::list(ws).unwrap_or_default() {
        let rel = format!(".harness/skills/{}/SKILL.md", s.name);
        if let Ok(text) = std::fs::read_to_string(&s.path) {
            let (_, body) = crate::frontmatter::parse(&text);
            let n = body.chars().count();
            if n > a.skill_max_chars {
                out.push(hint(
                    "size-limit",
                    &rel,
                    format!(
                        "skill {} body is {n} chars (limit {}); split it or move detail into files the agent reads on demand",
                        s.name, a.skill_max_chars
                    ),
                ));
            }
        }
        let d = s.description.chars().count();
        if d > a.skill_description_max_chars {
            out.push(hint(
                "size-limit",
                &rel,
                format!(
                    "skill {} description is {d} chars (limit {}); the manifest pays it on every call, shorten it",
                    s.name, a.skill_description_max_chars
                ),
            ));
        }
    }
    let limit = a.rules_max_factor * config.context.inline_max_chars;
    for f in crate::context::RULES_FILES {
        let n = std::fs::read_to_string(ws.root.join(f))
            .map(|t| t.chars().count())
            .unwrap_or(0);
        if n > limit {
            out.push(hint(
                "size-limit",
                f,
                format!(
                    "{f} is {n} chars, over {}x [context] inline_max_chars ({limit}); split it or trim it",
                    a.rules_max_factor
                ),
            ));
        }
    }
}

fn mcp_unused(ws: &Workspace, a: &AdvisorConfig, ts: &[Transcript], out: &mut Vec<Hint>) {
    let servers: Vec<String> = crate::mcp::list(ws)
        .unwrap_or_default()
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    for server in servers {
        let prefix = format!("mcp__{server}__");
        let mut unused = 0;
        for t in ts {
            let enabled = t.events.iter().any(
                |e| matches!(e, Event::Init { mcp_servers, .. } if mcp_servers.contains(&server)),
            );
            let used = t
                .events
                .iter()
                .any(|e| matches!(e, Event::ToolUse { name, .. } if name.starts_with(&prefix)));
            if enabled && !used {
                unused += 1;
            }
        }
        if unused >= a.mcp_unused_min_sessions {
            out.push(hint(
                "mcp-unused",
                ".harness/mcp.json",
                format!(
                    "MCP server {server} was enabled in {unused} sessions without a single {prefix}* call; \
                     stop enabling it or remove it"
                ),
            ));
        }
    }
}

fn oversized_output(ws: &Workspace, a: &AdvisorConfig, ts: &[Transcript], out: &mut Vec<Hint>) {
    // tool name -> (count over the limit, largest size, session of the largest)
    let mut worst: BTreeMap<String, (usize, usize, String)> = BTreeMap::new();
    for t in ts {
        let names: HashMap<&str, &str> = t
            .events
            .iter()
            .filter_map(|e| match e {
                Event::ToolUse { id, name, .. } => Some((id.as_str(), name.as_str())),
                _ => None,
            })
            .collect();
        for e in &t.events {
            let Event::ToolResult { id, chars, .. } = e else {
                continue;
            };
            if *chars > a.tool_output_max_chars {
                let name = names.get(id.as_str()).copied().unwrap_or("?").to_string();
                let w = worst.entry(name).or_insert((0, 0, String::new()));
                w.0 += 1;
                if *chars > w.1 {
                    (w.1, w.2) = (*chars, t.session.clone());
                }
            }
        }
    }
    for (tool, (n, max, session)) in worst {
        let transcript = Path::new(".harness/runs/transcripts").join(format!("{session}.jsonl"));
        let _ = ws;
        out.push(hint(
            "tool-output",
            format!("tool {tool}"),
            format!(
                "{n} results over {} chars, the largest {max} ({}); cut the output at the source \
                 (head/tail, rg -m, a narrower query) so it does not stay in context",
                a.tool_output_max_chars,
                transcript.display()
            ),
        ));
    }
}

/// Sessions that did long work in their own context: more than `delegate_min_tool_calls` tool
/// calls, a Read result over `delegate_read_max_chars`, and no subagent use. Only when the
/// workspace has a subagent to delegate to.
fn should_delegate(ws: &Workspace, a: &AdvisorConfig, ts: &[Transcript], out: &mut Vec<Hint>) {
    let has_subagent = crate::agents::list(ws).is_ok_and(|l| l.iter().any(|x| x.subagent));
    if !has_subagent {
        return;
    }
    let n = ts.iter().filter(|t| delegable(a, t)).count();
    if n > 0 {
        let s = if n == 1 { "" } else { "s" };
        out.push(hint(
            "delegate",
            ".harness/agents",
            format!(
                "{n} recent session{s} made more than {} tool calls, read a result over {} chars and \
                 used no subagent; consider delegating the reading and the pieces of work to subagents \
                 so the main context stays small",
                a.delegate_min_tool_calls, a.delegate_read_max_chars
            ),
        ));
    }
}

fn delegable(a: &AdvisorConfig, t: &Transcript) -> bool {
    let mut calls = 0;
    let mut reads = HashSet::new();
    let mut big_read = false;
    for e in &t.events {
        match e {
            Event::ToolUse { name, id, .. } => {
                // `Task` is the older name of the Agent tool.
                if name == "Agent" || name == "Task" {
                    return false;
                }
                calls += 1;
                if name == "Read" {
                    reads.insert(id.as_str());
                }
            }
            Event::ToolResult { id, chars, .. } => {
                big_read |= reads.contains(id.as_str()) && *chars > a.delegate_read_max_chars;
            }
            _ => {}
        }
    }
    calls > a.delegate_min_tool_calls && big_read
}

fn cli_drift(a: &AdvisorConfig, out: &mut Vec<Hint>) {
    let records = fingerprint::read();
    let label = records
        .last()
        .map(|r| r.label.clone())
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| "the CLI".into());
    if let Some(d) = fingerprint::drift(&records, &label) {
        if d.delta.unsigned_abs() > a.fingerprint_drift_tokens {
            out.push(hint(
                "cli-drift",
                format!("[backends.claude] cli (now {})", d.to),
                format!(
                    "{}; pin the older version with cli = \"{}\" if the extra input is not worth it",
                    d.message(),
                    d.from
                ),
            ));
        }
    }
}
