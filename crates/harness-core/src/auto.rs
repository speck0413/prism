//! Auto mode: `model = "auto"` sizes the model per task. The planner sets a family in each task's
//! `model:`; implementer roles use it, review roles use the higher of it and `[auto] review_floor`,
//! and a failed attempt escalates the task one rung up. The rungs are the catalogue's families
//! between `[auto] floor` and `ceiling`, ordered by price ([`catalogue::rank_by_price`]); no order
//! is written down anywhere else.

use crate::backend::{self, TurnRequest};
use crate::catalogue;
use crate::dispatch::run_with_mcp;
use crate::engine::Meta;
use crate::modes::Kind;
use crate::setup::{Overrides, Setup};
use crate::workspace::Workspace;
use anyhow::Result;

/// The model setting that turns auto mode on.
pub const AUTO: &str = "auto";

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
        // A ladder written in the config is used as written: the owner picked the order.
        if !setup.config.auto.ladder.is_empty() {
            return Self {
                rungs: setup.config.auto.ladder.clone(),
            };
        }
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
    /// What the message is; `ask` when the router named none.
    pub kind: Kind,
    /// Set when the router's reply was unusable and `[auto] planner` was used instead.
    pub note: Option<String>,
}

/// The router's prompt text: the workspace file, else the built-in.
pub fn router_prompt(ws: &Workspace) -> String {
    crate::templates::raw(Some(ws), "router")
}

/// What the router's reply says: the family on the ladder and the kind of request.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answer {
    pub family: Option<String>,
    /// `None` when the reply has no `KIND:` line.
    pub kind: Option<Kind>,
}

/// The text after `key` (`MODEL:`, `KIND:`) on a line, ignoring emphasis marks.
fn after<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.trim().strip_prefix(key).map(str::trim)
}

fn clean(line: &str) -> String {
    line.chars().filter(|c| !matches!(c, '*' | '`')).collect()
}

/// The last lines of `text`: `MODEL: <family>` then `KIND: <ask|research|build>`. A reply that
/// ends on the `MODEL:` line alone has no kind (it means ask); one that ends on anything else
/// names neither. A family must be on the ladder.
pub fn parse_answer(text: &str, ladder: &Ladder) -> Answer {
    let mut lines = text.lines().map(clean).filter(|l| !l.trim().is_empty());
    let mut rev: Vec<String> = Vec::new();
    // Only the last two non-empty lines can matter.
    let all: Vec<String> = lines.by_ref().collect();
    rev.extend(all.into_iter().rev().take(2));
    let family_of = |line: &str| {
        let word = after(line, "MODEL:")?;
        let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
        ladder.rung(word).map(|i| ladder.rungs()[i].clone())
    };
    match rev.first() {
        Some(last) if after(last, "KIND:").is_some() => Answer {
            family: rev.get(1).and_then(|l| family_of(l)),
            kind: Some(
                after(last, "KIND:")
                    .map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric()))
                    .and_then(Kind::parse)
                    .unwrap_or_default(),
            ),
        },
        Some(last) => Answer {
            family: family_of(last),
            kind: None,
        },
        None => Answer::default(),
    }
}

/// The family in the router's reply that is on the ladder.
pub fn parse_choice(text: &str, ladder: &Ladder) -> Option<String> {
    parse_answer(text, ladder).family
}

/// One cheap call that picks a family for `message`: the floor model with no tools, a system
/// prompt that is the router file and nothing else.
pub fn route(ws: &Workspace, setup: &Setup, message: &str) -> Result<Routed> {
    let ladder = Ladder::build(setup, setup.backend_name(None));
    let mut spec = setup.spec(
        ws,
        Overrides {
            model: Some(&setup.config.router_model()),
            tools: Some(&[]),
            meta: Meta {
                agent: Some("router".into()),
                ..Meta::default()
            },
            ..Overrides::default()
        },
    );
    let backend = setup.backend(Some(&spec.backend))?;
    spec.system_prompt = router_prompt(ws);
    spec.allow.clear();
    let req = TurnRequest {
        spec,
        prompt: crate::templates::text(Some(ws), "router-request", &[("message", message)]),
    };
    let out = run_with_mcp(ws, setup, backend.as_ref(), &req, |_| {})?;
    let reply = if out.last_text.is_empty() {
        out.done.as_ref().map_or("", |d| d.result.as_str())
    } else {
        &out.last_text
    };
    let answer = parse_answer(reply, &ladder);
    let kind = answer.kind.unwrap_or_default();
    Ok(match answer.family {
        Some(family) => Routed {
            family,
            kind,
            note: None,
        },
        None => Routed {
            family: setup.config.auto.planner.clone(),
            kind,
            note: Some(format!(
                "the router named no model on the ladder; using {}",
                setup.config.auto.planner
            )),
        },
    })
}

/// The family a running chat should use after the router said `routed`: a chat only moves up a
/// model (moving down would restart it for a saving smaller than the uncached turn), and one with
/// no model yet (or one off the ladder) takes the router's.
pub fn keep_higher(setup: &Setup, current: Option<&str>, routed: &str) -> String {
    let ladder = Ladder::build(setup, setup.backend_name(None));
    match current {
        Some(c) if ladder.rung(c).is_some() => ladder.higher(c, routed).to_string(),
        _ => routed.to_string(),
    }
}

/// What a chat front end gets back from the router for one message.
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub family: String,
    pub kind: Kind,
    /// Machinery notes for the Logs panel.
    pub notes: Vec<String>,
}

/// [`route_or_planner`] plus the kind: a router that fails means `ask` on the planner family.
pub fn route_message(ws: &Workspace, setup: &Setup, message: &str, show_models: bool) -> Decision {
    match route(ws, setup, message) {
        Ok(r) => {
            let mut notes = Vec::new();
            if let Some(n) = r.note {
                notes.push(if show_models {
                    n
                } else {
                    "the router named no model on the ladder; using the default model".into()
                });
            }
            if show_models {
                notes.push(format!("router: {} ({})", r.family, r.kind.word()));
            } else {
                notes.push(format!("router: {}", r.kind.word()));
            }
            Decision {
                family: r.family,
                kind: r.kind,
                notes,
            }
        }
        Err(e) => {
            let f = setup.config.auto.planner.clone();
            Decision {
                notes: vec![format!("router failed ({e:#}); using the default model")],
                family: f,
                kind: Kind::Ask,
            }
        }
    }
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
    fn the_answer_has_a_model_line_then_a_kind_line() {
        let l = ladder();
        let a = parse_answer("MODEL: sonnet\nKIND: research", &l);
        assert_eq!(a.family.as_deref(), Some("sonnet"));
        assert_eq!(a.kind, Some(Kind::Research));
        let a = parse_answer("thinking...\n**MODEL: opus**\n**KIND: build.**\n", &l);
        assert_eq!(a.family.as_deref(), Some("opus"));
        assert_eq!(a.kind, Some(Kind::Build));
        // No KIND line means ask.
        let a = parse_answer("MODEL: haiku", &l);
        assert_eq!((a.family.as_deref(), a.kind), (Some("haiku"), None));
        assert_eq!(a.kind.unwrap_or_default(), Kind::Ask);
        // A word that is no kind is an ask too; a model off the ladder is no model.
        let a = parse_answer("MODEL: gizmo\nKIND: sing", &l);
        assert_eq!((a.family, a.kind), (None, Some(Kind::Ask)));
        // A KIND line alone still gives the kind.
        let a = parse_answer("KIND: research", &l);
        assert_eq!((a.family, a.kind), (None, Some(Kind::Research)));
        assert_eq!(parse_answer("", &l), Answer::default());
        // Anything after the lines spoils them, as before.
        assert_eq!(
            parse_answer("MODEL: haiku\nKIND: ask\nthanks", &l),
            Answer::default()
        );
    }

    #[test]
    fn the_router_prompt_is_short() {
        let router = crate::templates::default_text("router").unwrap();
        assert!(router.lines().count() <= 8, "{router}");
        let tail: Vec<&str> = router.lines().rev().take(2).collect();
        assert_eq!(tail, ["KIND: <ask|research|build>", "MODEL: <family>"]);
    }
}
