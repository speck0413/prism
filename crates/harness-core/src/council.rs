//! Council retrospective: evidence file, each member's read, then the chair's merged list.

use crate::agents::{self, Agent};
use crate::config::Member;
use crate::dispatch::{dispatch, Call};
use crate::engine::{iso_from_unix, now_iso, DispatchRecord, Meta};
use crate::setup::Setup;
use crate::stats::{self, GroupBy, Row};
use crate::workspace::Workspace;
use anyhow::{bail, Context, Result};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::UNIX_EPOCH;

const APPENDIX_LINES: usize = 12;

fn table(records: &[DispatchRecord], by: GroupBy, title: &str) -> String {
    let (rows, total) = stats::aggregate(records, by);
    let mut out = format!(
        "## By {title}\n\n| key | calls | input | output | cache read | cache write | cost usd |\n|---|---|---|---|---|---|---|\n"
    );
    for r in rows.iter().chain([&total]) {
        out.push_str(&row(r));
    }
    out.push('\n');
    out
}

fn row(r: &Row) -> String {
    format!(
        "| {} | {} | {} | {} | {} | {} | {:.4} |\n",
        r.key,
        r.calls,
        r.input_tokens,
        r.output_tokens,
        r.cache_read_tokens,
        r.cache_creation_tokens,
        r.cost_usd
    )
}

/// Check logs whose last change is on or after `since`.
fn check_logs(ws: &Workspace, since: Option<&str>) -> Vec<String> {
    let Ok(dir) = std::fs::read_dir(ws.checks_dir()) else {
        return Vec::new();
    };
    let mut logs: Vec<String> = dir
        .filter_map(|e| e.ok())
        .filter(|e| {
            let secs = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            since.is_none_or(|s| iso_from_unix(secs).as_str() >= s)
        })
        .map(|e| format!(".harness/runs/checks/{}", e.file_name().to_string_lossy()))
        .collect();
    logs.sort();
    logs
}

/// The evidence file's text: stats by model, agent, state and tool, then paths to the raw material.
pub fn evidence(ws: &Workspace, since: Option<&str>) -> Result<String> {
    let records = stats::load(ws, since)?;
    let mut text = format!("# Evidence since {}\n\n", since.unwrap_or("the beginning"));
    for (by, title) in [
        (GroupBy::Model, "model"),
        (GroupBy::Agent, "agent"),
        (GroupBy::State, "state"),
        (GroupBy::Tool, "tool"),
    ] {
        text.push_str(&table(&records, by, title));
    }
    let transcripts: BTreeSet<&str> = records.iter().map(|r| r.transcript.as_str()).collect();
    text.push_str("## Transcripts\n\n");
    for t in transcripts {
        text.push_str(&format!("- {t}\n"));
    }
    text.push_str("\n## Check logs\n\n");
    for l in check_logs(ws, since) {
        text.push_str(&format!("- {l}\n"));
    }
    Ok(text)
}

fn role(ws: &Workspace, m: &Member) -> Result<Agent> {
    agents::list(ws)?
        .into_iter()
        .find(|a| a.name == m.agent)
        .with_context(|| format!("council agent file {} not found", m.agent))
}

fn ask(ws: &Workspace, setup: &Setup, m: &Member, prompt: String) -> Result<String> {
    let agent = role(ws, m)?;
    let call = Call {
        prompt,
        model: Some(m.model.clone()),
        meta: Meta {
            agent: Some(agent.name.clone()),
            ..Meta::default()
        },
        agent: Some(agent),
        ..Call::default()
    };
    let out = dispatch(ws, setup, call)?;
    if let Some(e) = out.error {
        bail!("council call failed: {e}");
    }
    Ok(out.text.trim().to_string())
}

/// The evidence pointer followed by each earlier member's reply.
fn with_replies(shown: &str, replies: &[(String, String, String)]) -> String {
    let mut prompt = format!("Evidence file: {shown}\n");
    for (name, _, text) in replies {
        prompt.push_str(&format!("\nReply from {name}:\n{text}\n"));
    }
    prompt
}

fn first_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = lines[..lines.len().min(APPENDIX_LINES)].join("\n");
    if lines.len() > APPENDIX_LINES {
        out.push_str("\n[...]");
    }
    out
}

/// Run the retrospective and return the path of the report.
pub fn retro(
    ws: &Workspace,
    setup: &Setup,
    since: Option<&str>,
    log: &mut dyn FnMut(&str),
) -> Result<PathBuf> {
    let council = setup
        .config
        .council
        .as_ref()
        .context("no [council] in harness.toml")?;
    let date = now_iso()[..10].to_string();
    std::fs::create_dir_all(ws.retros_dir())?;
    let evidence_path = ws.retros_dir().join(format!("{date}-evidence.md"));
    std::fs::write(&evidence_path, evidence(ws, since)?)?;
    let shown = format!(".harness/retros/{date}-evidence.md");
    let mut replies = Vec::new();
    for m in &council.members {
        let name = if m.name.is_empty() { &m.agent } else { &m.name };
        log(&format!("council: {name}"));
        // Members run in order, each seeing the replies before it.
        let text = ask(ws, setup, m, with_replies(&shown, &replies))?;
        replies.push((name.clone(), m.model.clone(), text));
    }
    let prompt = with_replies(&shown, &replies);
    log("council: chair");
    let merged = ask(ws, setup, &council.chair, prompt)?;
    let mut report = format!("{merged}\n\n## Members\n");
    for (name, model, text) in &replies {
        report.push_str(&format!(
            "\n### {name} ({model})\n\n{}\n",
            first_lines(text)
        ));
    }
    let path = ws.retros_dir().join(format!("{date}.md"));
    std::fs::write(&path, report)?;
    Ok(path)
}
