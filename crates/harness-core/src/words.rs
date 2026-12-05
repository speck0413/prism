//! Plain words for the machinery behind a screen: step ids, agent roles, thread events and
//! workflow names. Front ends call these instead of showing an internal id (HS-20, UI-83);
//! the raw id lives behind a "Details" toggle only. An id this table does not know comes back
//! unchanged, so nothing is ever hidden by mistake. UI text only; nothing here reaches a model.

/// A task's step (a workflow state id) in plain words, short and matching the column titles.
/// Builds on `board::stage_word`.
pub fn step(state: &str) -> &str {
    match state {
        "todo" => "To do",
        "red" => "Writing tests",
        "green" => "Making it pass",
        "review" | "redteam" => "Reviewing",
        "implement" => "Building",
        "approve" => "Waiting for you",
        "blocked" => "Blocked",
        "done" => "Done",
        other => other,
    }
}

/// Who did something: an agent, a role, the person or the harness itself.
pub fn actor(agent_or_role: &str) -> &str {
    match agent_or_role {
        "tdd-red" => "Test writer",
        "implementer" => "Builder",
        "red-team" | "milestone-red-team" => "Reviewer",
        "planner" => "Planner",
        "worker" => "Builder",
        "explorer" => "Explorer",
        "council-chair" | "council-economist" | "council-skeptic" => "Council",
        "owner" | "human" | "user" => "You",
        "harness" | "flow" => "Harness",
        other => other,
    }
}

/// A thread event kind (`human_note`, `transition`, ...) as a short verb phrase that follows
/// the actor: "You left a note".
pub fn event(kind: &str) -> &str {
    match kind {
        "attempt_started" => "started",
        "signal" => "finished",
        "check" => "checked",
        "transition" => "moved",
        "human_note" => "left a note",
        "handoff" => "handed over",
        "guard" => "was stopped",
        "error" => "hit a problem",
        "compaction" => "tidied the context",
        other => other,
    }
}

/// A workflow's name for people.
pub fn workflow(name: &str) -> &str {
    match name {
        "quick" => "Quick",
        "standard" => "Standard",
        "full" => "Full review",
        "tdd" => "Tests first",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_agree_with_the_board_and_cover_the_rest() {
        for id in ["red", "green", "review", "redteam"] {
            assert_eq!(step(id), crate::board::stage_word(id));
        }
        assert_eq!(step("todo"), "To do");
        assert_eq!(step("approve"), "Waiting for you");
        assert_eq!(step("blocked"), "Blocked");
        assert_eq!(step("custom-step"), "custom-step");
    }

    #[test]
    fn actors_events_and_workflows_read_plainly() {
        assert_eq!(actor("tdd-red"), "Test writer");
        assert_eq!(actor("implementer"), "Builder");
        assert_eq!(actor("worker"), "Builder");
        assert_eq!(actor("red-team"), "Reviewer");
        assert_eq!(actor("planner"), "Planner");
        assert_eq!(actor("owner"), "You");
        assert_eq!(actor("flow"), "Harness");
        assert_eq!(actor("my-agent"), "my-agent");
        assert_eq!(event("human_note"), "left a note");
        assert_eq!(event("transition"), "moved");
        assert_eq!(event("nope"), "nope");
        assert_eq!(workflow("quick"), "Quick");
        assert_eq!(workflow("standard"), "Standard");
        assert_eq!(workflow("full"), "Full review");
        assert_eq!(workflow("tdd"), "Tests first");
    }
}
