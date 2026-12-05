//! Auto mode: `model = "auto"` sizes the model per task. The planner sets a family in each task's
//! `model:`; implementer roles use it, review roles use the higher of it and `[auto] review_floor`,
//! and a failed attempt escalates the task one rung up. The rungs are the catalogue's families
//! between `[auto] floor` and `ceiling`, ordered by price ([`catalogue::rank_by_price`]); no order
//! is written down anywhere else.

use crate::backend::{self, TurnRequest};
use crate::catalogue;
use crate::dispatch::run_with_mcp;
use crate::engine::Meta;
use crate::setup::{Overrides, Setup};
use crate::workspace::Workspace;
use anyhow::Result;

/// The model setting that turns auto mode on.
pub const AUTO: &str = "auto";

/// The router's prompt; `.harness/prompts/router.md` wins.
pub const ROUTER: &str = include_str!("defaults/prompts/router.md");

pub fn is_auto(setting: &str) -> bool {
    setting.trim() == AUTO
}

/// The families escalation can move through, cheapest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ladder {
    rungs: Vec<String>,
}

impl Ladder {
    /// The catalogue's families for `backend`'s provider, by price, from `[auto] floor` to
    /// `ceiling` (a bound the catalogue does not know leaves that end open). Empty without a
    /// priced catalogue: then nothing escalates.
    pub fn build(setup: &Setup, backend: &str) -> Self {
        let Some(provider) = backend::provider_of(&setup.config, backend) else {
            return Self::default();
        };
        let mut fams: Vec<String> = Vec::new();
        for m in setup.models.ranked_available(provider) {
            if let Some(f) = catalogue::family_of(&m.id) {
                if !fams.contains(&f) {
                    fams.push(f);
                }
            }
        }
        let a = &setup.config.auto;
        let lo = fams.iter().position(|f| *f == a.floor).unwrap_or(0);
        let hi = fams
            .iter()
            .position(|f| *f == a.ceiling)
            .unwrap_or(fams.len().saturating_sub(1));
        if fams.is_empty() || lo > hi {
            return Self::default();
        }
        Self {
            rungs: fams[lo..=hi].to_vec(),
        }
    }

    pub fn rungs(&self) -> &[String] {
        &self.rungs
    }

    /// The rung a setting sits on: the family word itself, or the family of a full id.
    pub fn rung(&self, setting: &str) -> Option<usize> {
        let fam = catalogue::family_of(setting);
        self.rungs
            .iter()
            .position(|r| r == setting || fam.as_deref() == Some(r))
    }

    /// The next rung up from `setting`; `None` at the ceiling or off the ladder.
    pub fn next(&self, setting: &str) -> Option<&str> {
        self.rungs.get(self.rung(setting)? + 1).map(String::as_str)
    }

    /// The higher of two settings; one that is off the ladder loses.
    pub fn higher<'a>(&self, a: &'a str, b: &'a str) -> &'a str {
        match (self.rung(a), self.rung(b)) {
            (Some(x), Some(y)) if y > x => b,
            (None, Some(_)) => b,
            _ => a,
        }
    }
}

/// Where the router's answer came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Routed {
    pub family: String,
    /// Set when the router's reply was unusable and `[auto] planner` was used instead.
    pub note: Option<String>,
}

/// The router's prompt text: the workspace file, else the built-in.
pub fn router_prompt(ws: &Workspace) -> String {
    std::fs::read_to_string(ws.dir().join("prompts/router.md"))
        .unwrap_or_else(|_| ROUTER.to_string())
}

/// The family in the last `MODEL: <family>` line of `text` that is on the ladder.
pub fn parse_choice(text: &str, ladder: &Ladder) -> Option<String> {
    let line = text.lines().rev().find(|l| !l.trim().is_empty())?;
    let line: String = line.chars().filter(|c| !matches!(c, '*' | '`')).collect();
    let word = line.trim().strip_prefix("MODEL:")?.trim();
    let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
    ladder.rung(word).map(|i| ladder.rungs()[i].clone())
}

/// One cheap call that picks a family for `message`: the floor model with no tools, a system
/// prompt that is the router file and nothing else.
pub fn route(ws: &Workspace, setup: &Setup, message: &str) -> Result<Routed> {
    let backend = setup.backend(None)?;
    let ladder = Ladder::build(setup, setup.backend_name(None));
    let mut spec = setup.spec(
        ws,
        Overrides {
            model: Some(&setup.config.auto.floor),
            tools: Some(&[]),
            meta: Meta {
                agent: Some("router".into()),
                ..Meta::default()
            },
            ..Overrides::default()
        },
    );
    spec.system_prompt = router_prompt(ws);
    spec.allow.clear();
    let req = TurnRequest {
        spec,
        prompt: format!("Task:\n{message}"),
    };
    let out = run_with_mcp(ws, setup, backend.as_ref(), &req, |_| {})?;
    let reply = if out.last_text.is_empty() {
        out.done.as_ref().map_or("", |d| d.result.as_str())
    } else {
        &out.last_text
    };
    Ok(match parse_choice(reply, &ladder) {
        Some(family) => Routed { family, note: None },
        None => Routed {
            family: setup.config.auto.planner.clone(),
            note: Some(format!(
                "the router named no model on the ladder; using {}",
                setup.config.auto.planner
            )),
        },
    })
}

/// What a chat front end does with the router: the family to use and the notes to show. A router
/// that fails falls back to `[auto] planner`; the note names the family only when `show_models`.
pub fn route_or_planner(
    ws: &Workspace,
    setup: &Setup,
    message: &str,
    show_models: bool,
) -> (String, Vec<String>) {
    let mut notes = Vec::new();
    let family = match route(ws, setup, message) {
        Ok(r) => {
            if let Some(n) = r.note {
                notes.push(if show_models {
                    n
                } else {
                    "the router named no model on the ladder; using the default model".into()
                });
            }
            r.family
        }
        Err(e) => {
            let f = setup.config.auto.planner.clone();
            notes.push(if show_models {
                format!("router failed ({e:#}); using {f}")
            } else {
                format!("router failed ({e:#}); using the default model")
            });
            f
        }
    };
    if show_models {
        notes.push(format!("router: {family}"));
    }
    (family, notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ladder() -> Ladder {
        Ladder {
            rungs: ["haiku", "sonnet", "opus"].map(String::from).to_vec(),
        }
    }

    #[test]
    fn next_goes_up_one_rung_and_stops_at_the_ceiling() {
        let l = ladder();
        assert_eq!(l.next("haiku"), Some("sonnet"));
        assert_eq!(l.next("claude-sonnet-9-1"), Some("opus"));
        assert_eq!(l.next("opus"), None);
        assert_eq!(l.next("gizmo"), None);
    }

    #[test]
    fn higher_prefers_the_rung_on_the_ladder() {
        let l = ladder();
        assert_eq!(l.higher("haiku", "sonnet"), "sonnet");
        assert_eq!(l.higher("opus", "sonnet"), "opus");
        assert_eq!(l.higher("gizmo", "sonnet"), "sonnet");
        assert_eq!(l.higher("haiku", "gizmo"), "haiku");
    }

    #[test]
    fn the_choice_is_the_last_model_line_and_must_be_on_the_ladder() {
        let l = ladder();
        assert_eq!(
            parse_choice("thinking\nMODEL: haiku\n", &l).as_deref(),
            Some("haiku")
        );
        assert_eq!(
            parse_choice("**MODEL: sonnet.**", &l).as_deref(),
            Some("sonnet")
        );
        assert_eq!(parse_choice("MODEL: gizmo", &l), None);
        assert_eq!(parse_choice("MODEL: haiku\nand more", &l), None);
        assert_eq!(parse_choice("", &l), None);
    }

    #[test]
    fn the_router_prompt_is_short() {
        assert!(ROUTER.lines().count() <= 6, "{ROUTER}");
        assert!(ROUTER.contains("MODEL:"));
    }
}
