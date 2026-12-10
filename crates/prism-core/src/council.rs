//! Council retrospective: evidence file, each member's read, then the chair's merged list.

use crate::agents::{self, Agent};
use crate::config::Member;
use crate::dispatch::{dispatch, Call};
use crate::engine::{iso_from_unix, now_iso, DispatchRecord, Meta};
use crate::setup::Setup;
use crate::stats::{self, GroupBy, Row};
use crate::templates;
use crate::workspace::Workspace;
use anyhow::{bail, Context, Result};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::UNIX_EPOCH;

const APPENDIX_LINES: usize = 12;

fn table(ws: &Workspace, records: &[DispatchRecord], by: GroupBy, title: &str) -> String {
    let (rows, total) = stats::aggregate(records, by);
    let mut body = String::new();
    for r in rows.iter().chain([&total]) {
        body.push_str(&row(r));
    }
    templates::text(
        Some(ws),
        "council-table",
        &[("title", title), ("rows", &body)],
    )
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
        .map(|e| format!(".prism/runs/checks/{}", e.file_name().to_string_lossy()))
        .collect();
    logs.sort();
    logs
}

/// The evidence file's text (`prompts/council-evidence.md`): stats by model, agent, state and
/// tool, then paths to the raw material.
pub fn evidence(ws: &Workspace, since: Option<&str>) -> Result<String> {
    let records = stats::load(ws, since)?;
    let tables: Vec<String> = [
        (GroupBy::Model, "model"),
        (GroupBy::Agent, "agent"),
        (GroupBy::State, "state"),
        (GroupBy::Tool, "tool"),
    ]
    .into_iter()
    .map(|(by, title)| table(ws, &records, by, title))
    .collect();
    let transcripts: BTreeSet<&str> = records.iter().map(|r| r.transcript.as_str()).collect();
    let list = |items: Vec<&str>| items.iter().map(|i| format!("- {i}\n")).collect::<String>();
    let logs = check_logs(ws, since);
    let beginning = templates::message(Some(ws), "evidence_beginning", &[]);
    Ok(templates::text(
        Some(ws),
        "council-evidence",
        &[
            ("since", since.unwrap_or(&beginning)),
            ("tables", &tables.join("\n")),
            ("transcripts", &list(transcripts.into_iter().collect())),
            (
                "check_logs",
                &list(logs.iter().map(String::as_str).collect()),
            ),
        ],
    ))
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

/// The evidence pointer followed by each earlier member's reply (`prompts/council-member.md`
/// for the members, `council-chair.md` for the chair).
fn with_replies(
    ws: &Workspace,
    template: &str,
    shown: &str,
    replies: &[(String, String, String)],
) -> String {
    let replies: Vec<String> = replies
        .iter()
        .map(|(name, _, text)| {
            templates::text(Some(ws), "council-reply", &[("name", name), ("text", text)])
        })
        .collect();
    templates::text(
        Some(ws),
        template,
        &[("evidence", shown), ("replies", &replies.join("\n\n"))],
    )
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
    if !setup.config.packs.owner {
        bail!(templates::message(Some(ws), "retro_needs_pack", &[]));
    }
    let council = setup
        .config
        .council
        .as_ref()
        .context("no [council] in prism.toml")?;
    let date = now_iso()[..10].to_string();
    std::fs::create_dir_all(ws.retros_dir())?;
    let evidence_path = ws.retros_dir().join(format!("{date}-evidence.md"));
    std::fs::write(&evidence_path, evidence(ws, since)?)?;
    let shown = format!(".prism/retros/{date}-evidence.md");
    let mut replies = Vec::new();
    for m in &council.members {
        let name = if m.name.is_empty() { &m.agent } else { &m.name };
        log(&format!("council: {name}"));
        // Members run in order, each seeing the replies before it.
        let text = ask(
            ws,
            setup,
            m,
            with_replies(ws, "council-member", &shown, &replies),
        )?;
        replies.push((name.clone(), m.model.clone(), text));
    }
    let prompt = with_replies(ws, "council-chair", &shown, &replies);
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
