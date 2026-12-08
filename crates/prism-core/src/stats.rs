//! Aggregating `runs/dispatches.jsonl`.

use crate::engine::DispatchRecord;
use crate::workspace::Workspace;
use anyhow::{Context, Result};
use std::collections::BTreeMap;

/// What to group rows by.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GroupBy {
    Model,
    Agent,
    State,
    Tool,
    /// By the family a task was escalated from (`none` when it was not).
    Escalation,
}

/// Totals for one group. For `Tool` grouping only `calls` (tool uses) is filled.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub key: String,
    pub calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub cost_usd: f64,
    pub compactions: u64,
}

impl Row {
    fn add(&mut self, other: &Row) {
        self.calls += other.calls;
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_creation_tokens += other.cache_creation_tokens;
        self.cost_usd += other.cost_usd;
        self.compactions += other.compactions;
    }
}

/// Read the dispatch log, keeping records whose date is on or after `since` (`YYYY-MM-DD`).
/// A missing log is empty; unparseable lines are skipped.
pub fn load(ws: &Workspace, since: Option<&str>) -> Result<Vec<DispatchRecord>> {
    let path = ws.dispatches_path();
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    Ok(text
        .lines()
        .filter_map(|l| serde_json::from_str::<DispatchRecord>(l).ok())
        .filter(|r| since.is_none_or(|s| r.ts.as_str() >= s))
        .collect())
}

/// Group records and return the rows sorted by key, plus a totals row keyed `total`.
pub fn aggregate(records: &[DispatchRecord], by: GroupBy) -> (Vec<Row>, Row) {
    let mut groups: BTreeMap<String, Row> = BTreeMap::new();
    for r in records {
        for (key, row) in rows_for(r, by) {
            groups
                .entry(key.clone())
                .or_insert_with(|| Row {
                    key,
                    ..Row::default()
                })
                .add(&row);
        }
    }
    let mut total = Row {
        key: "total".into(),
        ..Row::default()
    };
    for r in records {
        total.add(&record_row(r));
    }
    (groups.into_values().collect(), total)
}

fn record_row(r: &DispatchRecord) -> Row {
    Row {
        key: String::new(),
        calls: 1,
        input_tokens: r.input_tokens,
        output_tokens: r.output_tokens,
        cache_read_tokens: r.cache_read_tokens,
        cache_creation_tokens: r.cache_creation_tokens,
        cost_usd: r.cost_usd,
        compactions: r.compactions,
    }
}

fn rows_for(r: &DispatchRecord, by: GroupBy) -> Vec<(String, Row)> {
    let label = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".into());
    match by {
        GroupBy::Model => vec![(r.model.clone(), record_row(r))],
        GroupBy::Agent => vec![(label(&r.agent), record_row(r))],
        GroupBy::State => vec![(label(&r.state), record_row(r))],
        GroupBy::Escalation => vec![(
            r.escalated_from
                .as_ref()
                .map_or_else(|| "none".to_string(), |f| format!("from {f}")),
            record_row(r),
        )],
        GroupBy::Tool => r
            .tool_counts
            .iter()
            .map(|(name, n)| {
                (
                    name.clone(),
                    Row {
                        calls: *n,
                        ..Row::default()
                    },
                )
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(
        ts: &str,
        model: &str,
        agent: Option<&str>,
        cost: f64,
        tools: &[(&str, u64)],
    ) -> DispatchRecord {
        DispatchRecord {
            ts: ts.into(),
            session_id: "s".into(),
            backend: "claude".into(),
            task: None,
            label: None,
            state: Some("green".into()),
            agent: agent.map(String::from),
            model: model.into(),
            duration_ms: 1,
            num_turns: 1,
            input_tokens: 10,
            output_tokens: 20,
            cache_read_tokens: 30,
            cache_creation_tokens: 40,
            cost_usd: cost,
            models: Default::default(),
            tool_counts: tools.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
            is_error: false,
            permission_denials: vec![],
            transcript: String::new(),
            compaction_window: None,
            compaction_source: None,
            effort: None,
            compactions: 0,
            requests: 0,
            peak_context_tokens: 0,
            guard_tripped: None,
            prompt: None,
            escalated_from: None,
            tools: vec![],
            skills: vec![],
            mcp: vec![],
        }
    }

    fn sample() -> Vec<DispatchRecord> {
        vec![
            rec("2026-12-01T00:00:00Z", "haiku", None, 0.5, &[("Read", 2)]),
            rec(
                "2026-12-05T00:00:00Z",
                "haiku",
                Some("a"),
                0.25,
                &[("Read", 1), ("Bash", 3)],
            ),
            rec("2026-12-06T00:00:00Z", "opus", Some("a"), 1.0, &[]),
        ]
    }

    #[test]
    fn groups_by_model_with_totals() {
        let (rows, total) = aggregate(&sample(), GroupBy::Model);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].key, "haiku");
        assert_eq!(rows[0].calls, 2);
        assert_eq!(rows[0].cache_creation_tokens, 80);
        assert_eq!(rows[0].compactions, 0);
        assert_eq!(total.calls, 3);
        assert_eq!(total.input_tokens, 30);
        assert_eq!(total.output_tokens, 60);
        assert_eq!(total.cache_read_tokens, 90);
        assert!((total.cost_usd - 1.75).abs() < 1e-9);
    }

    #[test]
    fn groups_by_agent_and_state() {
        let (rows, _) = aggregate(&sample(), GroupBy::Agent);
        assert_eq!(
            rows.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(),
            ["-", "a"]
        );
        let (rows, _) = aggregate(&sample(), GroupBy::State);
        assert_eq!(rows[0].calls, 3);
    }

    #[test]
    fn groups_by_escalation() {
        let mut v = sample();
        v[1].escalated_from = Some("haiku".into());
        let (rows, total) = aggregate(&v, GroupBy::Escalation);
        let keys: Vec<_> = rows.iter().map(|r| (r.key.as_str(), r.calls)).collect();
        assert_eq!(keys, [("from haiku", 1), ("none", 2)]);
        assert_eq!(total.calls, 3);
    }

    #[test]
    fn groups_by_tool_counting_uses() {
        let (rows, total) = aggregate(&sample(), GroupBy::Tool);
        assert_eq!(rows[0].key, "Bash");
        assert_eq!(rows[0].calls, 3);
        assert_eq!(rows[1].calls, 3);
        assert_eq!(total.calls, 3);
    }

    #[test]
    fn load_filters_by_since_and_skips_bad_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.runs_dir()).unwrap();
        let mut text = String::from("garbage\n");
        for r in sample() {
            text.push_str(&serde_json::to_string(&r).unwrap());
            text.push('\n');
        }
        std::fs::write(ws.dispatches_path(), text).unwrap();
        assert_eq!(load(&ws, None).unwrap().len(), 3);
        assert_eq!(load(&ws, Some("2026-12-05")).unwrap().len(), 2);
        assert_eq!(load(&ws, Some("2027-01-01")).unwrap().len(), 0);
    }

    #[test]
    fn missing_log_is_empty() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(load(&Workspace::at(tmp.path()), None).unwrap().is_empty());
    }
}
