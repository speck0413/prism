//! The runaway guard: generous per-call limits that catch loops, not work. Backend-agnostic; the
//! engine feeds every event through a [`Tracker`] and stops the call when a rule trips.

use crate::stream::Event;
use serde::Deserialize;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Rule names are the config keys, so a trip points at the setting to change.
pub const PROMPT: &str = "max_prompt_tokens";
pub const STEPS: &str = "max_turns";

pub fn size_limit(rule: &str) -> bool {
    matches!(rule, PROMPT | STEPS)
}

pub const MAX_BUDGET: &str = "max_budget_usd_per_call";
pub const MAX_TURNS: &str = "max_turns_per_call";
pub const MAX_WALL: &str = "max_wall_minutes_per_call";
pub const REPEAT_TOOL: &str = "repeat_tool_limit";
pub const FIRST_EDIT: &str = "first_edit_tool_calls";

/// `[guard]` in `prism.toml`. `0` turns a rule off.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct GuardConfig {
    pub max_prompt_tokens: u64,
    pub max_turns: u64,
    /// Passed to the backend as its own spend limit (`--max-budget-usd` on claude).
    pub max_budget_usd_per_call: f64,
    /// Round trips (an assistant message and its tool results) in one call.
    pub max_turns_per_call: u64,
    /// Wall-clock minutes of one call (fractions allowed).
    pub max_wall_minutes_per_call: f64,
    /// The same tool with identical input this many times in a row.
    pub repeat_tool_limit: usize,
    /// Tool calls a call may make before its first file edit (an agent that only reads is
    /// stuck). Off by default.
    pub first_edit_tool_calls: u64,
    /// Seconds a one-shot call's process may linger after its result before its process group
    /// is killed (`$PRISM_KILL_GRACE_MS` overrides, for tests).
    pub kill_grace_secs: u64,
    /// How many last lines of a failed process's stderr an error message shows.
    pub stderr_tail_lines: usize,
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            max_prompt_tokens: 100_000,
            max_turns: 40,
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

/// Shared by the calls of a run or a chat turn, including a resumed process.
/// Clear grants at the result boundary, before the backend can start queued input.
#[derive(Clone, Debug, Default)]
pub struct TurnLimits {
    progress: Arc<Mutex<Progress>>,
    across_calls: bool,
}

#[derive(Debug, Default)]
struct Progress {
    steps: u64,
    extra_prompt: bool,
    extra_steps: bool,
}

impl TurnLimits {
    /// A one-shot dispatch can resume for tools, retry or go on to review.
    pub(crate) fn across_calls(&mut self) {
        self.across_calls = true;
    }

    pub(crate) fn finish_turn(&self) {
        if !self.across_calls {
            *self.progress.lock().unwrap() = Progress::default();
        }
    }

    pub fn can_extend(&self, rule: &str) -> bool {
        let p = self.progress.lock().unwrap();
        match rule {
            PROMPT => !p.extra_prompt,
            STEPS => !p.extra_steps,
            _ => false,
        }
    }

    pub fn extend(&self, rule: &str) -> bool {
        let mut p = self.progress.lock().unwrap();
        let flag = match rule {
            PROMPT => &mut p.extra_prompt,
            STEPS => &mut p.extra_steps,
            _ => return false,
        };
        !std::mem::replace(flag, true)
    }
}

/// Counts round trips and repeated tool calls of the call in progress.
pub struct Tracker {
    cfg: GuardConfig,
    turns: u64,
    limits: TurnLimits,
    /// No assistant block seen since the last tool result: the next one starts a new round trip.
    fresh: bool,
    message: Option<String>,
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
            limits: TurnLimits::default(),
            fresh: true,
            message: None,
            last: None,
            repeats: 0,
            before_edit: Some(0),
        }
    }

    pub fn with_limits(mut self, limits: TurnLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Round trips so far.
    pub fn turns(&self) -> u64 {
        self.turns
    }

    /// Start counting afresh (after a result of a live session).
    pub fn reset(&mut self) {
        self.limits.finish_turn();
        *self = Self::new(self.cfg.clone()).with_limits(self.limits.clone());
    }

    /// Some streams split a message into several blocks with the same id.
    pub(crate) fn assistant(&mut self, id: Option<String>) {
        self.fresh |= id.is_none() || self.message != id;
        self.message = id;
    }

    /// A backend without intermediate steps can still give a final turn count.
    pub(crate) fn reported(&mut self, total: u64) -> Option<Trip> {
        // A live backend may report the whole session. Prefer the streamed steps.
        if self.turns == 0 && total > 0 {
            return self.count_steps(total);
        }
        None
    }

    fn count_steps(&mut self, added: u64) -> Option<Trip> {
        self.turns += added;
        let (n, extra) = {
            let mut p = self.limits.progress.lock().unwrap();
            p.steps = p.steps.saturating_add(added);
            (p.steps, p.extra_steps)
        };
        let max = self.cfg.max_turns.saturating_mul(if extra { 2 } else { 1 });
        if max > 0 && n >= max {
            return Some(Trip {
                rule: STEPS,
                message: crate::templates::message(None, "guard_steps", &[("n", &n.to_string())]),
            });
        }
        None
    }

    /// Feed one event; `Some` when it trips a rule.
    pub fn observe(&mut self, event: &Event) -> Option<Trip> {
        // Count the first complete assistant block even on a backend without token usage.
        // Multiple parallel tool calls and usage updates can belong to that same step.
        if self.fresh
            && matches!(
                event,
                Event::Usage(_)
                    | Event::ToolUse { .. }
                    | Event::Text { .. }
                    | Event::Thinking { .. }
            )
        {
            self.fresh = false;
            if let Some(trip) = self.count_steps(1) {
                return Some(trip);
            }
            let max = self.cfg.max_turns_per_call;
            if max > 0 && self.turns > max {
                return Some(Trip {
                    rule: MAX_TURNS,
                    message: format!(
                        "{MAX_TURNS}: {} turns exceeded the limit of {max}",
                        self.turns
                    ),
                });
            }
        }
        match event {
            Event::Usage(u) => {
                let tokens = u
                    .input_tokens
                    .saturating_add(u.cache_read_tokens)
                    .saturating_add(u.cache_creation_tokens);
                let extra = self.limits.progress.lock().unwrap().extra_prompt;
                let max = self
                    .cfg
                    .max_prompt_tokens
                    .saturating_mul(if extra { 2 } else { 1 });
                (max > 0 && tokens >= max).then(|| Trip {
                    rule: PROMPT,
                    message: crate::templates::message(None, "guard_large", &[]),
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
    fn size_limits_use_each_prompt_and_can_be_disabled() {
        let usage = |n| {
            Event::Usage(Usage {
                input_tokens: n,
                cache_read_tokens: 90000,
                cache_creation_tokens: 5000,
                output_tokens: 6000,
                ..Default::default()
            })
        };
        let mut t = Tracker::new(GuardConfig::default());
        assert!(t.observe(&usage(4000)).is_none());
        assert_eq!(t.observe(&usage(5001)).unwrap().rule, "max_prompt_tokens");
        let c =
            crate::config::Config::parse("[guard]\nmax_turns = 0\nmax_prompt_tokens = 0").unwrap();
        let mut t = Tracker::new(c.guard);
        for _ in 0..50 {
            assert!(t.observe(&usage(6000)).is_none());
            t.observe(&result());
        }
    }

    #[test]
    fn continuing_grants_one_more_block_and_expires_at_the_result() {
        let limits = TurnLimits::default();
        let tracker = || Tracker::new(GuardConfig::default()).with_limits(limits.clone());
        let mut t = tracker();
        for n in 1..=80 {
            let trip = t.observe(&Event::Usage(Usage::default()));
            assert_eq!(trip.is_some(), n == 40 || n == 80);
            if let Some(trip) = trip {
                assert_eq!(trip.rule, STEPS);
                assert_eq!(limits.extend(STEPS), n == 40);
                t = tracker();
            }
            t.observe(&result());
        }
        t.observe(&Event::Done(Default::default()));
        let usage = |input_tokens| {
            Event::Usage(Usage {
                input_tokens,
                ..Default::default()
            })
        };
        assert!(t.observe(&usage(92_000)).is_none());
        assert_eq!(t.observe(&usage(100_000)).unwrap().rule, PROMPT);
        assert!(limits.extend(PROMPT));
        let mut t = tracker();
        assert!(t.observe(&usage(199_999)).is_none());
        assert_eq!(t.observe(&usage(200_000)).unwrap().rule, PROMPT);
        assert!(!limits.extend(PROMPT));
        t.observe(&Event::Done(Default::default()));
        assert!(t.observe(&usage(100_000)).is_some());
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
            max_turns: 0,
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
