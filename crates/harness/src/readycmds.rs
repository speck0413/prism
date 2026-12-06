//! `harness run`, `ready`, `route`, `gate2`, `debrief` and `new`: the run and the optional
//! checks around it. Questions are plain lines on the terminal; Enter answers.

use anyhow::{bail, Result};
use harness_core::debrief;
use harness_core::flows::{self, Flow};
use harness_core::ready::{self, Job, Report};
use harness_core::route::{self, Facts};
use harness_core::run::{self, Opts, Outcome};
use harness_core::setup::Setup;
use harness_core::templates::message;
use harness_core::workspace::Workspace;
use std::io::{BufRead, Write};

fn line() -> Option<String> {
    let _ = std::io::stdout().flush();
    let mut s = String::new();
    match std::io::stdin().lock().read_line(&mut s) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(s.trim().to_string()),
    }
}

fn show(ws: &Workspace, r: &Report) {
    if let Some(red) = &r.red {
        let key = if red.failed {
            "ready_red"
        } else {
            "ready_not_red"
        };
        println!("{}", message(Some(ws), key, &[("cmd", &red.command)]));
        if red.failed {
            for l in red.tail.lines() {
                println!("  {l}");
            }
        }
    }
}

/// Ask for what the repo lacks, one question at a time, and write each answer into the repo.
/// Returns what is still missing (a question not answered is not asked again).
fn fill(ws: &Workspace, job: Job, ask: bool) -> Result<Vec<String>> {
    let mut skipped: Vec<String> = Vec::new();
    for round in 0..=ready::MAX_QUESTIONS {
        let cfg = Setup::load(ws)?.config;
        let r = ready::inspect(ws, &cfg, job)?;
        if round == 0 {
            show(ws, &r);
            if !ask {
                // Only say what is missing; a repo that has everything is passed in silence.
                for n in &r.needs {
                    println!(
                        "{}",
                        message(Some(ws), "ready_missing", &[("what", &n.question)])
                    );
                }
                return Ok(r.needs.iter().map(|n| n.key.clone()).collect());
            }
        }
        let Some(need) = r.needs.iter().find(|n| !skipped.contains(&n.key)) else {
            return Ok(skipped);
        };
        if round == ready::MAX_QUESTIONS {
            return Ok(skipped);
        }
        println!("{}", need.question);
        let Some(a) = line() else {
            skipped.push(need.key.clone());
            continue;
        };
        if a.is_empty() && need.key != "reference" {
            println!(
                "{}",
                message(Some(ws), "ready_skipped", &[("what", &need.key)])
            );
            skipped.push(need.key.clone());
            continue;
        }
        println!("{}", ready::answer(ws, &cfg, &need.key, &a)?);
        if need.key == "reference" && a.is_empty() {
            skipped.push(need.key.clone());
        }
    }
    Ok(skipped)
}

pub fn ready(bug: bool, testbench: bool, ask: bool, json: bool) -> Result<()> {
    let ws = crate::commands::workspace()?;
    if json {
        let cfg = Setup::load(&ws)?.config;
        let r = ready::inspect(&ws, &cfg, Job { bug, testbench })?;
        println!("{}", serde_json::to_string(&r)?);
        if !r.needs.is_empty() {
            std::process::exit(1);
        }
        return Ok(());
    }
    let left = fill(&ws, Job { bug, testbench }, ask)?;
    if !left.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}

pub fn route(blind: bool, large: bool, audit: bool) -> Result<()> {
    let ws = crate::commands::workspace()?;
    let cfg = Setup::load(&ws)?.config;
    let f = Facts {
        has_check: run::gate_command(&ws.root, &cfg).is_some(),
        has_spec: ready::spec_file(&ws.root, &cfg).is_some(),
        testbench: blind,
        audit,
        large,
    };
    let d = route::decide(&ws, &cfg, f);
    let first = &d.rungs[0];
    // Models are hidden unless asked for: `[ui] show_models`.
    let what = if cfg.ui.show_models {
        format!("{} / {} effort", first.model, first.effort)
    } else {
        d.rungs.len().to_string()
    };
    if cfg.ui.show_models {
        println!(
            "{}",
            message(
                Some(&ws),
                "route_decision",
                &[("what", &what), ("why", &d.why)]
            )
        );
    } else {
        println!("{}", d.why);
    }
    Ok(())
}

pub fn gate2() -> Result<()> {
    let ws = crate::commands::workspace()?;
    let cfg = Setup::load(&ws)?.config;
    let (ok, lines) = ready::gate2(&ws, &cfg)?;
    for l in lines {
        println!("{l}");
    }
    if !ok {
        std::process::exit(1);
    }
    Ok(())
}

/// After a failure: one question, one line into the rules file.
pub fn debrief() -> Result<()> {
    let ws = crate::commands::workspace()?;
    let cfg = Setup::load(&ws)?.config;
    println!(
        "{}",
        message(
            Some(&ws),
            "debrief_ask",
            &[("file", &ready::facts_file(&ws.root, &cfg))]
        )
    );
    if let Some(l) = line().filter(|l| !l.is_empty()) {
        let f = debrief::accept(&ws, &cfg, &l)?;
        println!("{}", message(Some(&ws), "debrief_added", &[("file", &f)]));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    request: &str,
    model: Option<String>,
    blind: bool,
    audit: bool,
    large: bool,
    cont: bool,
    unfrozen: bool,
    bug: bool,
) -> Result<()> {
    let ws = crate::commands::workspace()?;
    let setup = Setup::load(&ws)?;
    harness_core::context::expose_binary_on_path()?;
    if setup.config.ready.enabled {
        fill(
            &ws,
            Job {
                bug,
                testbench: blind,
            },
            true,
        )?;
    }
    let setup = Setup::load(&ws)?;
    harness_core::stop::install();
    let opts = Opts {
        request: request.into(),
        model,
        blind,
        audit,
        large,
        cont,
        unfrozen,
    };
    let mut log = |l: &str| println!("{l}");
    match run::run(&ws, &setup, &opts, &mut log)? {
        Outcome::Done => {
            println!("done");
            Ok(())
        }
        Outcome::NeedsYou { why } => {
            println!("needs you: {why}");
            // A person says what it missed; one line goes to the rules file.
            if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                debrief()?;
            } else {
                println!("{}", message(Some(&ws), "debrief_hint", &[]));
            }
            std::process::exit(2);
        }
    }
}

/// The wizard: pick a job, say it in your own words, see the prompt that will be sent, start.
pub fn new() -> Result<()> {
    let ws = crate::commands::workspace()?;
    println!("{}", message(Some(&ws), "wizard_title", &[]));
    let mut flows_list = Vec::new();
    for j in flows::JOBS {
        if let Some(f) = Flow::load(&ws, j) {
            flows_list.push(f);
        }
    }
    for (i, f) in flows_list.iter().enumerate() {
        println!("  {}  {}", i + 1, f.title);
    }
    println!("  0  {}", message(Some(&ws), "wizard_free", &[]));
    let pick = line().unwrap_or_default();
    let flow = pick
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_sub(1))
        .and_then(|i| flows_list.get(i));
    let (ask, what) = match flow {
        Some(f) => (f.ask.clone(), f.name.clone()),
        None => (
            message(Some(&ws), "wizard_free_ask", &[]),
            "free".to_string(),
        ),
    };
    println!("{ask}");
    let Some(request) = line().filter(|r| !r.is_empty()) else {
        bail!("{}", message(Some(&ws), "wizard_nothing", &[]));
    };
    flows::count(&ws, &what, if flow.is_some() { "used" } else { "skipped" });
    let (prompt, job) = match flow {
        Some(f) => (
            f.prompt(&request),
            Job {
                bug: f.bug,
                testbench: f.testbench,
            },
        ),
        None => (request.clone(), Job::default()),
    };
    // Only what the repo lacks is asked; a good repo passes in silence.
    let left = fill(&ws, job, true)?;
    println!(
        "{}\n{}",
        message(Some(&ws), "wizard_send", &[]),
        indent(&prompt)
    );
    let cfg = Setup::load(&ws)?.config;
    let f = Facts {
        has_check: run::gate_command(&ws.root, &cfg).is_some(),
        has_spec: ready::spec_file(&ws.root, &cfg).is_some(),
        testbench: flow.is_some_and(|f| f.testbench),
        audit: flow.is_some_and(|f| f.audit),
        large: false,
    };
    println!(
        "{}",
        message(
            Some(&ws),
            "wizard_plan",
            &[("why", &route::decide(&ws, &cfg, f).why)]
        )
    );
    if !left.is_empty() {
        println!(
            "{}",
            message(Some(&ws), "wizard_missing", &[("what", &left.join(", "))])
        );
    }
    println!("{}", message(Some(&ws), "wizard_start", &[]));
    if line().is_none_or(|a| a == "n") {
        return Ok(());
    }
    run(
        &prompt,
        None,
        job.testbench,
        flow.is_some_and(|f| f.audit),
        false,
        false,
        flow.is_some_and(|f| f.unfrozen),
        job.bug,
    )
}

fn indent(s: &str) -> String {
    s.lines()
        .map(|l| format!("  {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}
