//! Which model a run starts on, and where it goes when the check fails: rules in code, no model
//! call. The rungs are `[route] small`, `medium` and `large`; everything else is a plain rule over
//! facts the repo shows (see DESIGN.md, "Routing").

use crate::config::Config;
use crate::templates::message;
use crate::workspace::Workspace;

/// What the rules look at.
#[derive(Debug, Clone, Copy, Default)]
pub struct Facts {
    /// A check command exists that the agent did not write.
    pub has_check: bool,
    /// A facts file exists.
    pub has_spec: bool,
    /// Testbench authoring (blind work).
    pub testbench: bool,
    /// The audit before an expensive run.
    pub audit: bool,
    /// The owner asked for the large model.
    pub large: bool,
}

/// The choice: the models to try in order (the first is where the run starts), and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub rungs: Vec<Rung>,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rung {
    /// The model setting: a family word or a `[models.<name>]` entry.
    pub model: String,
    pub effort: String,
}

fn rung(model: &str, effort: &str) -> Rung {
    Rung {
        model: model.into(),
        effort: effort.into(),
    }
}

/// Decide. Small with low effort for work that has a check or facts to lean on; medium when it
/// has neither, and for testbench authoring; large only on request or for the audit, and only when
/// `[route] large` names a model. A model of your own in `[route] private` is the only rung when
/// the data must not leave the machine.
pub fn decide(ws: &Workspace, cfg: &Config, f: Facts) -> Decision {
    let r = &cfg.route;
    let why = |k: &str, v: &[(&str, &str)]| message(Some(ws), k, v);
    if !r.private.is_empty() {
        return Decision {
            rungs: vec![rung(&r.private, "")],
            why: why("route_private", &[("model", &r.private)]),
        };
    }
    let small = rung(&r.small, &r.effort_small);
    let medium = rung(&r.medium, &r.effort_medium);
    let large = rung(&r.large, &r.effort_large);
    let big = !r.large.is_empty();
    let (start, reason) = if (f.large || f.audit) && big {
        (
            2,
            if f.audit {
                "route_audit"
            } else {
                "route_large"
            },
        )
    } else if f.testbench {
        (1, "route_blind")
    } else if !f.has_check && !f.has_spec {
        (1, "route_unchecked")
    } else {
        (0, "route_small")
    };
    let mut rungs: Vec<Rung> = [small, medium, large].into_iter().skip(start).collect();
    if !big {
        rungs.retain(|x| x.model != r.large);
    }
    Decision {
        rungs,
        why: why(reason, &[]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(f: Facts, set: impl Fn(&mut Config)) -> Vec<String> {
        let mut c = Config::default();
        set(&mut c);
        let ws = Workspace::at("/w");
        decide(&ws, &c, f)
            .rungs
            .into_iter()
            .map(|r| r.model)
            .collect()
    }

    #[test]
    fn small_first_when_there_is_something_to_check_against() {
        let f = Facts {
            has_check: true,
            ..Facts::default()
        };
        assert_eq!(d(f, |_| {}), ["haiku", "sonnet"]);
        let spec = Facts {
            has_spec: true,
            ..Facts::default()
        };
        assert_eq!(d(spec, |_| {})[0], "haiku");
    }

    #[test]
    fn medium_with_nothing_to_lean_on_and_for_testbenches() {
        assert_eq!(d(Facts::default(), |_| {})[0], "sonnet");
        let tb = Facts {
            has_check: true,
            testbench: true,
            ..Facts::default()
        };
        assert_eq!(d(tb, |_| {})[0], "sonnet");
    }

    #[test]
    fn large_only_when_asked_and_named() {
        let f = Facts {
            has_check: true,
            large: true,
            ..Facts::default()
        };
        assert_eq!(d(f, |_| {})[0], "haiku");
        assert_eq!(d(f, |c| c.route.large = "opus".into()), ["opus"]);
        let audit = Facts {
            audit: true,
            ..Facts::default()
        };
        assert_eq!(d(audit, |c| c.route.large = "opus".into()), ["opus"]);
    }

    #[test]
    fn a_private_model_is_the_only_rung() {
        let f = Facts {
            has_check: true,
            ..Facts::default()
        };
        assert_eq!(d(f, |c| c.route.private = "qwen4".into()), ["qwen4"]);
    }
}
