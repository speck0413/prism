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
        "worker" | "builder" | "single" | "lead" => "Builder",
        "orchestrator" => "Orchestrator",
        "e2e-tester" => "Tester",
        "ui-reviewer" => "UI reviewer",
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
        "signal" => "reported",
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
        "auto" => "Auto",
        "quick" => "Quick",
        "standard" => "Standard",
        "full" => "Full review",
        "tdd" => "Tests first",
        "single" => "One session",
        "lead" => "Lead builder",
        "orchestrated" => "Orchestrated",
        other => other,
    }
}

/// One line on what a workflow tier does, for the Settings row and the Code-mode override.
pub fn workflow_hint(tier: &str) -> &'static str {
    match tier {
        "quick" => "Quick: small changes.",
        "standard" => "Standard: tests first.",
        "full" => "Full review: tests, review, approval.",
        "single" => "One session: one agent builds the brief, checks run in code.",
        "lead" => "Lead builder: one agent builds, subagents check.",
        "orchestrated" => {
            "Orchestrated: a planner, then an orchestrator sends subagents to build and check."
        }
        _ => "Auto: the planner picks per task.",
    }
}

/// The tier after `tier` (Auto, Quick, Standard, Full, then Auto again).
pub fn next_workflow(tier: &str) -> &'static str {
    let all = crate::planner::TIERS;
    let i = all.iter().position(|t| *t == tier).unwrap_or(0);
    all[(i + 1) % all.len()]
}

/// The button that turns a conversation into planner input.
pub const MAKE_TASK: &str = "Make this a task";

/// The other answer to an offer to make a task.
pub const JUST_ANSWER: &str = "Just answer";

/// What the chat says when Auto finds a request to build something.
pub const OFFER: &str = "This looks like a change to your project.";

/// The chat's mode on the control and everywhere else: Auto, Chat or Code. One word each, in
/// every front end, log line and message (UI-84).
pub fn mode(m: crate::modes::Mode) -> &'static str {
    use crate::modes::Mode;
    match m {
        Mode::Auto => "Auto",
        Mode::Chat => "Chat",
        Mode::Code => "Code",
    }
}

/// What one message was treated as: Chat, Web search or Code.
pub fn kind(k: crate::modes::Kind) -> &'static str {
    use crate::modes::Kind;
    match k {
        Kind::Ask => "Chat",
        Kind::Research => "Web search",
        Kind::Build => "Code",
    }
}

/// What a route did with a message, in the same three words.
pub fn route(r: crate::modes::Route) -> &'static str {
    use crate::modes::Route;
    match r {
        Route::Chat(k) => kind(k),
        Route::Plan | Route::Suggest => "Code",
    }
}

/// What a chat mode means, in one line.
pub fn mode_hint(m: crate::modes::Mode) -> &'static str {
    use crate::modes::Mode;
    match m {
        Mode::Auto => "Auto picks Chat, Web search or Code for each message.",
        Mode::Chat => "Chat answers questions and searches the web; it never adds tasks.",
        Mode::Code => "Code turns each message into tasks on the Board.",
    }
}

/// The tooltip of the mode slot: the message type, and what Auto picked when it did.
pub fn mode_tip(m: crate::modes::Mode, last: Option<crate::modes::Route>) -> String {
    match (m, last) {
        (crate::modes::Mode::Auto, Some(r)) => format!("Message type: Auto picked {}", route(r)),
        (m, _) => format!("Message type: {}", mode(m)),
    }
}

/// Between a mode and what it did with the last message.
pub const MODE_SEP: &str = " › ";

/// The status line's words for the chat's mode and what it last did with a message: "Auto › Chat",
/// "Auto › Web search", "Code".
pub fn mode_status(m: crate::modes::Mode, last: Option<crate::modes::Route>) -> String {
    use crate::modes::{Kind, Mode, Route};
    let routed = last.map(route).unwrap_or("");
    match (m, last) {
        (Mode::Auto, Some(_)) => format!("{}{MODE_SEP}{routed}", mode(m)),
        (Mode::Chat, Some(Route::Chat(Kind::Research))) => {
            format!("{}{MODE_SEP}{routed}", mode(m))
        }
        (m, _) => mode(m).into(),
    }
}

/// A model for people: its family word in capitals ("Haiku"), else the id as it is.
pub fn model_name(id: &str) -> String {
    match crate::catalogue::family_of(id) {
        Some(f) => {
            let mut c = f.chars();
            c.next()
                .map(|x| x.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        }
        None => id.to_string(),
    }
}

/// What the model slot says before a model is chosen.
pub const MODEL_PICKED_PER_MESSAGE: &str = "Picked per message";

/// "1 task", "3 tasks".
pub fn tasks(n: usize) -> String {
    format!("{n} task{}", if n == 1 { "" } else { "s" })
}

/// What the person is told when the planner has finished and added `added` (id, title) tasks.
/// The front ends add a link, "Open on the Board", after it.
pub fn planned(added: &[(u32, String)]) -> String {
    match added {
        [] => NOT_PLANNED.into(),
        [(id, _)] => format!("Added task #{id}"),
        many => {
            let ids: Vec<String> = many.iter().map(|(i, _)| format!("#{i}")).collect();
            format!("Added {}: {}", tasks(many.len()), ids.join(", "))
        }
    }
}

/// The link after "Added task #N".
pub const OPEN_ON_BOARD: &str = "Open on the Board";

/// When the planner added nothing.
pub const NOT_PLANNED: &str = "Claude couldn't turn this into a task.";

/// Where to go from there.
pub const ADD_TASK: &str = "Add task…";
pub const TRY_AGAIN: &str = "Try again";

/// A message that waits for the next step.
pub const QUEUED_NOTE: &str = "Queued – read at the next step";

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
        assert_eq!(workflow("auto"), "Auto");
        assert_eq!(next_workflow("full"), "single");
        assert_eq!(next_workflow("orchestrated"), "auto");
        assert!(workflow_hint("standard").contains("tests first"));
        assert_eq!(workflow("quick"), "Quick");
        assert_eq!(workflow("standard"), "Standard");
        assert_eq!(workflow("full"), "Full review");
        assert_eq!(workflow("tdd"), "Tests first");
    }

    #[test]
    fn the_status_line_names_the_mode_and_what_it_did() {
        use crate::modes::{Kind, Mode, Route};
        assert_eq!(mode_status(Mode::Auto, None), "Auto");
        assert_eq!(
            mode_status(Mode::Auto, Some(Route::Chat(Kind::Ask))),
            "Auto › Chat"
        );
        assert_eq!(
            mode_status(Mode::Auto, Some(Route::Chat(Kind::Research))),
            "Auto › Web search"
        );
        assert_eq!(mode_status(Mode::Code, Some(Route::Plan)), "Code");
        assert_eq!(
            mode_status(Mode::Chat, Some(Route::Chat(Kind::Ask))),
            "Chat"
        );
        assert_eq!(
            mode_status(Mode::Chat, Some(Route::Chat(Kind::Research))),
            "Chat › Web search"
        );
    }

    #[test]
    fn one_set_of_words_for_modes_and_no_planner() {
        use crate::modes::{Kind, Mode, Route};
        assert_eq!(kind(Kind::Research), "Web search");
        assert_eq!(route(Route::Suggest), "Code");
        assert_eq!(
            mode_hint(Mode::Auto),
            "Auto picks Chat, Web search or Code for each message."
        );
        assert_eq!(
            mode_tip(Mode::Auto, Some(Route::Chat(Kind::Ask))),
            "Message type: Auto picked Chat"
        );
        for m in Mode::ALL {
            assert!(!mode_hint(m).to_lowercase().contains("planner"));
            assert_eq!(mode(m), m.label());
        }
        assert_eq!(model_name("claude-haiku-9-1"), "Haiku");
        assert_eq!(model_name("gpt5"), "gpt5");
    }

    #[test]
    fn the_planned_message_names_ids_and_never_the_planner() {
        assert_eq!(planned(&[]), "Claude couldn't turn this into a task.");
        assert_eq!(planned(&[(3, "A".into())]), "Added task #3");
        assert_eq!(
            planned(&[(3, "A".into()), (4, "B".into())]),
            "Added 2 tasks: #3, #4"
        );
        assert_eq!(tasks(1), "1 task");
    }
}
