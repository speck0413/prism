//! The runaway guard: generous per-call limits that catch loops, not work. Backend-agnostic; the
//! engine feeds every event through a [`Tracker`] and kills the call when a rule trips.

use crate::stream::Event;
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

/// Rule names are the config keys, so a trip points at the setting to change.
pub const MAX_BUDGET: &str = "max_budget_usd_per_call";
pub const MAX_TURNS: &str = "max_turns_per_call";
pub const MAX_WALL: &str = "max_wall_minutes_per_call";
pub const REPEAT_TOOL: &str = "repeat_tool_limit";
pub const FIRST_EDIT: &str = "first_edit_tool_calls";

/// `[guard]` in `harness.toml`. `0` turns a rule off.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct GuardConfig {
    /// Passed to the backend as its own spend limit (`--max-budget-usd` on claude).
    pub max_budget_usd_per_call: f64,
    /// Round trips (an assistant message and its tool results) in one call.
    pub max_turns_per_call: u64,
    /// Wall-clock minutes of one call (fractions allowed).
    pub max_wall_minutes_per_call: f64,
    /// The same tool with identical input this many times in a row.
    pub repeat_tool_limit: usize,
    /// Tool calls a call may make before its first file edit (an agent that only reads is
    /// stuck). Off by default; `[auto] floor_first_edit_calls` sets it for the floor model.
    pub first_edit_tool_calls: u64,
    /// Seconds a one-shot call's process may linger after its result before its process group
    /// is killed (`$HARNESS_KILL_GRACE_MS` overrides, for tests).
    pub kill_grace_secs: u64,
    /// How many last lines of a failed process's stderr an error message shows.
    pub stderr_tail_lines: usize,
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            max_budget_usd_per_call: 5.0,
            max_turns_per_call: 200,
            max_wall_minutes_per_call: 60.0,
            repeat_tool_limit: 8,
            first_edit_tool_calls: 0,
            kill_grace_secs: 10,
            stderr_tail_lines: 20,
        }
    }
}

impl GuardConfig {
    /// The wall-clock limit as a duration (`None` when off).
    pub fn wall(&self) -> Option<Duration> {
        (self.max_wall_minutes_per_call > 0.0)
            .then(|| Duration::from_secs_f64(self.max_wall_minutes_per_call * 60.0))
    }

    pub fn wall_message(&self) -> String {
        format!(
            "{MAX_WALL}: the call ran longer than {} minutes",
            self.max_wall_minutes_per_call
        )
    }
}

/// A rule that tripped, with the line to show.
#[derive(Debug, Clone, PartialEq)]
pub struct Trip {
    pub rule: &'static str,
    pub message: String,
}

/// Counts round trips and repeated tool calls of the call in progress.
pub struct Tracker {
    cfg: GuardConfig,
    turns: u64,
    /// No assistant usage seen since the last tool result: the next one starts a new round trip.
    fresh: bool,
    last: Option<(String, Value)>,
    repeats: usize,
    /// Tool calls made so far; `None` once the call has edited a file.
    before_edit: Option<u64>,
}

impl Tracker {
    pub fn new(cfg: GuardConfig) -> Self {
        Self {
            cfg,
            turns: 0,
            fresh: true,
            last: None,
            repeats: 0,
            before_edit: Some(0),
        }
    }

    /// Round trips so far.
    pub fn turns(&self) -> u64 {
        self.turns
    }

    /// Start counting afresh (after a result of a live session).
    pub fn reset(&mut self) {
        *self = Self::new(self.cfg.clone());
    }

    /// Feed one event; `Some` when it trips a rule.
    pub fn observe(&mut self, event: &Event) -> Option<Trip> {
        match event {
            Event::Usage(_) if self.fresh => {
                self.fresh = false;
                self.turns += 1;
                let max = self.cfg.max_turns_per_call;
                (max > 0 && self.turns > max).then(|| Trip {
                    rule: MAX_TURNS,
                    message: format!(
                        "{MAX_TURNS}: {} turns exceeded the limit of {max}",
                        self.turns
                    ),
                })
            }
            Event::ToolResult { .. } => {
                self.fresh = true;
                None
            }
            Event::ToolUse { name, input, .. } => {
                if let Some(n) = self.before_edit.as_mut() {
                    if matches!(
                        name.as_str(),
                        "Edit" | "Write" | "MultiEdit" | "NotebookEdit"
                    ) {
                        self.before_edit = None;
                    } else {
                        *n += 1;
                        let max = self.cfg.first_edit_tool_calls;
                        if max > 0 && *n >= max {
                            return Some(Trip {
                                rule: FIRST_EDIT,
                                message: format!(
                                    "{FIRST_EDIT}: {n} tool calls without editing a file"
                                ),
                            });
                        }
                    }
                }
                if self
                    .last
                    .as_ref()
                    .is_some_and(|(n, i)| n == name && i == input)
                {
                    self.repeats += 1;
                } else {
                    self.last = Some((name.clone(), input.clone()));
                    self.repeats = 1;
                }
                let max = self.cfg.repeat_tool_limit;
                (max > 0 && self.repeats >= max).then(|| Trip {
                    rule: REPEAT_TOOL,
                    message: format!(
                        "{REPEAT_TOOL}: {name} called {max} times in a row with the same input"
                    ),
                })
            }
            Event::Done(_) => {
                self.reset();
                None
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::Usage;

    fn tool(name: &str, input: Value) -> Event {
        Event::ToolUse {
            id: "t".into(),
            name: name.into(),
            input,
        }
    }

    #[test]
    fn rate_limit_events_never_count_as_a_runaway() {
        let mut t = Tracker::new(GuardConfig {
            max_turns_per_call: 1,
            repeat_tool_limit: 1,
            ..GuardConfig::default()
        });
        for _ in 0..20 {
            let ev = Event::RateLimit {
                status: "rejected".into(),
                resets_at: Some(1),
            };
            assert_eq!(t.observe(&ev), None);
        }
        assert_eq!(t.turns(), 0);
    }

    fn result() -> Event {
        Event::ToolResult {
            id: "t".into(),
            is_error: false,
            preview: String::new(),
            chars: 0,
        }
    }

    #[test]
    fn defaults_are_generous() {
        let c = GuardConfig::default();
        assert_eq!(
            (
                c.max_budget_usd_per_call,
                c.max_turns_per_call,
                c.repeat_tool_limit
            ),
            (5.0, 200, 8)
        );
        assert_eq!(c.wall(), Some(Duration::from_secs(3600)));
    }

    #[test]
    fn identical_calls_in_a_row_trip_on_the_nth() {
        let mut t = Tracker::new(GuardConfig {
            repeat_tool_limit: 3,
            ..GuardConfig::default()
        });
        let same = serde_json::json!({"file_path": "a"});
        assert!(t.observe(&tool("Read", same.clone())).is_none());
        assert!(t.observe(&tool("Read", same.clone())).is_none());
        let trip = t.observe(&tool("Read", same)).unwrap();
        assert_eq!(trip.rule, REPEAT_TOOL);
    }

    #[test]
    fn a_different_input_or_tool_breaks_the_run() {
        let mut t = Tracker::new(GuardConfig {
            repeat_tool_limit: 3,
            ..GuardConfig::default()
        });
        for i in 0..10 {
            let name = if i % 3 == 2 { "Bash" } else { "Read" };
            assert!(t
                .observe(&tool(name, serde_json::json!({"n": i % 2})))
                .is_none());
        }
    }

    #[test]
    fn turns_count_round_trips_not_message_blocks() {
        let mut t = Tracker::new(GuardConfig {
            max_turns_per_call: 2,
            ..GuardConfig::default()
        });
        let u = Event::Usage(Usage::default());
        // Three blocks of one message are one turn.
        for _ in 0..3 {
            assert!(t.observe(&u).is_none());
        }
        assert_eq!(t.turns(), 1);
        t.observe(&result());
        assert!(t.observe(&u).is_none());
        t.observe(&result());
        let trip = t.observe(&u).unwrap();
        assert_eq!(trip.rule, MAX_TURNS);
    }

    #[test]
    fn zero_turns_a_rule_off_and_a_result_resets() {
        let mut t = Tracker::new(GuardConfig {
            max_turns_per_call: 0,
            repeat_tool_limit: 0,
            ..GuardConfig::default()
        });
        for _ in 0..500 {
            assert!(t.observe(&tool("Read", Value::Null)).is_none());
            t.observe(&Event::Usage(Usage::default()));
            t.observe(&result());
        }
        t.observe(&Event::Done(Default::default()));
        assert_eq!(t.turns(), 0);
    }
}
