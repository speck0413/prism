//! Plain words for what the screens show, one mapping for every front end. Internal ids
//! (`tdd-red`, `redteam`, `human_note`, `full`) never reach a person; an id this mapping does not
//! know comes back unchanged.

/// A workflow step as a person says it. Builds on [`crate::board::stage_word`].
pub fn step(state_id: &str) -> &str {
    match state_id {
        "todo" => "To do",
        "red" => "Writing tests",
        "green" => "Making it pass",
        "review" | "redteam" => "Reviewing",
        "approve" => "Waiting for you",
        "blocked" => "Blocked",
        "done" => "Done",
        other => other,
    }
}

/// Who did something: an agent name, a role, `owner`, `flow` or `harness`.
pub fn actor(agent_or_role: &str) -> &str {
    match agent_or_role {
        "tdd-red" => "Test writer",
        "implementer" | "worker" => "Builder",
        "red-team" | "milestone-red-team" => "Reviewer",
        "planner" => "Planner",
        "explorer" => "Explorer",
        "council-chair" | "council-economist" | "council-skeptic" => "Council",
        "owner" | "user" => "You",
        "flow" | "harness" => "Harness",
        other => other,
    }
}

/// A thread entry kind (`human_note`, `attempt_started`, ...) as a short phrase.
pub fn event(kind: &str) -> &str {
    match kind {
        "attempt_started" => "Started",
        "signal" => "Finished",
        "check" => "Checked",
        "transition" => "Moved",
        "human_note" => "Note from you",
        "handoff" => "Handed over",
        "guard" => "Stopped by a safety limit",
        "error" => "Problem",
        "compaction" => "Tidied the context",
        other => other,
    }
}

/// A workflow by name.
pub fn workflow(name: &str) -> &str {
    match name {
        "quick" => "Quick",
        "standard" => "Standard",
        "full" => "Full review",
        "tdd" => "Test first",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_agree_with_the_board_and_name_the_human_step() {
        for id in ["red", "green", "review", "redteam"] {
            assert_eq!(step(id), crate::board::stage_word(id));
        }
        assert_eq!(step("todo"), "To do");
        assert_eq!(step("approve"), "Waiting for you");
        assert_eq!(step("custom"), "custom");
    }

    #[test]
    fn actors_events_and_workflows_are_plain() {
        assert_eq!(actor("tdd-red"), "Test writer");
        assert_eq!(actor("implementer"), "Builder");
        assert_eq!(actor("red-team"), "Reviewer");
        assert_eq!(actor("planner"), "Planner");
        assert_eq!(actor("owner"), "You");
        assert_eq!(actor("flow"), "Harness");
        assert_eq!(actor("mine"), "mine");
        assert_eq!(event("human_note"), "Note from you");
        assert_eq!(event("nope"), "nope");
        assert_eq!(workflow("quick"), "Quick");
        assert_eq!(workflow("standard"), "Standard");
        assert_eq!(workflow("full"), "Full review");
    }
}
