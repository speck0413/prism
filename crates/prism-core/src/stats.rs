//! Aggregating `runs/dispatches.jsonl`.

use crate::engine::DispatchRecord;
use crate::workspace::Workspace;
use anyhow::{Context, Result};
use std::collections::BTreeMap;

mod history;
pub use history::{history, History};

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

/// The records of one saved chat: the calls of the backend sessions its threads ran.
pub fn chat_turns(ws: &Workspace, chat: &str) -> Result<Vec<DispatchRecord>> {
    let index = crate::topics::chats_dir(ws).join(chat).join("index.json");
    let text = std::fs::read_to_string(&index)
        .with_context(|| format!("no chat {chat} in this project"))?;
    let index: serde_json::Value = serde_json::from_str(&text)?;
    let sessions: Vec<&str> = index["threads"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t["session"].as_str())
        .filter(|s| !s.is_empty())
        .collect();
    Ok(load(ws, None)?
        .into_iter()
        .filter(|r| sessions.contains(&r.session_id.as_str()))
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
            reported: None,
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
    fn earlier_tries_follow_the_chat_topic_and_turn_across_sessions() {
        use crate::detached::{self, EventLog, State, Status};
        use crate::stream::{Done, Event, Usage};

        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::at(d.path());
        let holder = |chat: &str, start| {
            let (id, paths) = detached::create(&ws).unwrap();
            let mut state = State::new(&id, "m");
            state.started = start;
            state.chat = chat.into();
            state.status = Status::Stopped;
            paths.write_state(&state).unwrap();
            EventLog::open(&paths)
        };
        let turn = |log: &mut EventLog, topic: &str, n, sid: &str, failed, rewind| {
            if rewind {
                log.append(&Event::Rewound {
                    topic: topic.into(),
                    n,
                })
                .unwrap();
            }
            log.append(&Event::Turn {
                cid: None,
                topic: topic.into(),
                n,
            })
            .unwrap();
            // Calls can share a timestamp and a session id. Only the holder knows their places.
            let mut r = rec("2026-12-01T00:00:00Z", "m", None, 0.25, &[]);
            r.session_id = sid.into();
            r.is_error = failed;
            r.state = None;
            detached::append_line(&ws.dispatches_path(), &serde_json::to_string(&r).unwrap())
                .unwrap();
            log.append(&Event::Done(Done {
                session_id: sid.into(),
                is_error: failed,
                cost_usd: r.cost_usd,
                duration_ms: r.duration_ms,
                num_turns: r.num_turns,
                usage: Usage {
                    input_tokens: r.input_tokens,
                    output_tokens: r.output_tokens,
                    ..Default::default()
                },
                ..Default::default()
            }))
            .unwrap();
        };
        let mut first = holder("first", 1);
        turn(&mut first, "t1", 0, "a", true, false);
        first
            .append(&Event::Text {
                text: "x".repeat(256 * 1024),
            })
            .unwrap();
        turn(&mut first, "t1", 1, "a", true, false);
        turn(&mut first, "t1", 2, "a", false, false);
        turn(&mut first, "t2", 0, "b", false, true);
        turn(&mut holder("branch", 2), "t1", 0, "c", false, true);
        // A reopened chat retries the first message, deleting the later ones.
        let mut last = holder("first", 3);
        turn(&mut last, "t1", 0, "d", true, true);
        turn(&mut last, "t1", 0, "e", false, true);
        turn(&mut last, "t1", 1, "e", false, false);

        let api = crate::api::LocalWorkspace::shared(ws.clone());
        let runs = api.runs(None).unwrap();
        assert_eq!(runs.earlier[&6].calls, [0, 5]);
        assert_eq!(runs.earlier.len(), 1);
        assert_eq!(runs.failed(), 1);
        let wire = serde_json::to_value(&runs).unwrap();
        let remote: History = serde_json::from_value(wire).unwrap();
        assert_eq!(remote.earlier[&6].calls, [0, 5]);
        assert_eq!(remote.failed(), 1);
        let raw = load(&ws, None).unwrap();
        assert_eq!(raw.iter().filter(|r| r.is_error).count(), 3);
        let total = aggregate(&raw, GroupBy::Model).1;
        assert_eq!((total.calls, total.cost_usd), (8, 2.0));

        // The same backend sent two identical results either side of midnight.
        // Filtering first would assign the earlier failure to the wrong question.
        let mut dates = std::fs::read_to_string(ws.dispatches_path()).unwrap();
        dates = dates.replacen("2026-12-01", "2026-11-30", 1);
        std::fs::write(ws.dispatches_path(), dates).unwrap();
        let recent = api.runs(Some("2026-12-01")).unwrap();
        assert_eq!(recent.records.len(), 7);
        assert_eq!(recent.earlier[&5].calls, [4]);
        assert_eq!(recent.failed(), 1);

        // A dashboard refresh after a new message reads only the new events.
        turn(&mut last, "t1", 2, "e", true, false);
        detached::BYTES.set(0);
        assert_eq!(api.runs(None).unwrap().failed(), 2);
        assert!(
            detached::BYTES.get() < 8192,
            "read {} bytes",
            detached::BYTES.get()
        );
    }

    #[test]
    fn an_exit_without_a_result_can_be_retried_but_an_unrelated_error_cannot() {
        use crate::detached::{self, EventLog, State};
        use crate::stream::Event;

        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::at(d.path());
        let (id, paths) = detached::create(&ws).unwrap();
        paths.write_state(&State::new(&id, "m")).unwrap();
        let mut log = EventLog::open(&paths);
        let mut record = rec("2026-12-01T00:00:00Z", "m", None, 0., &[]);
        record.input_tokens = 0;
        record.output_tokens = 0;
        let mut call = |sid: &str, failed| {
            record.session_id = sid.into();
            record.is_error = failed;
            detached::append_line(
                &ws.dispatches_path(),
                &serde_json::to_string(&record).unwrap(),
            )
            .unwrap();
        };
        let turn = |n| Event::Turn {
            topic: "t1".into(),
            n,
            cid: None,
        };
        let init = |sid: &str| Event::Init {
            session_id: sid.into(),
            model: "m".into(),
            tools: vec![],
            mcp_servers: vec![],
        };
        let error = Event::Error {
            message: "process exited".into(),
        };
        // A different process also failed, with identical numbers.
        call("other", true);
        log.append(&turn(0)).unwrap();
        log.append(&init("exited")).unwrap();
        log.append(&error).unwrap();
        call("exited", true);
        assert_eq!(history(&ws, None).unwrap().failed(), 2);

        log.append(&Event::Rewound {
            topic: "t1".into(),
            n: 0,
        })
        .unwrap();
        log.append(&turn(0)).unwrap();
        log.append(&init("worked")).unwrap();
        // A notice before a result doesn't end the call.
        log.append(&error).unwrap();
        log.append(&Event::Done(crate::stream::Done {
            session_id: "worked".into(),
            duration_ms: 1,
            ..Default::default()
        }))
        .unwrap();
        call("worked", false);
        let runs = history(&ws, None).unwrap();
        assert_eq!(runs.failed(), 1);
        assert_eq!(runs.earlier[&2].calls, [1]);
    }

    #[test]
    fn missing_log_is_empty() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(load(&Workspace::at(tmp.path()), None).unwrap().is_empty());
    }
}
