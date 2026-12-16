//! `prism build`: "Build the plan" in a terminal. The same build as the window's button: the
//! plan's cards run one at a time on a branch of the project, each checked, and the saved plan
//! holds every card's state, so it can be stopped and run again.

use anyhow::{bail, Result};
use prism_core::build::{self, End};
use prism_core::cards::Status;
use prism_core::plan::Plan;

pub fn run(plan: Option<String>) -> Result<()> {
    prism_core::stop::install();
    let ws = prism_core::workspace::Workspace::locate(&std::env::current_dir()?)?;
    let id = match plan {
        Some(id) => id,
        // The newest plan that has its tickets.
        None => match Plan::all(&ws).into_iter().find(|p| p.finished.is_some()) {
            Some(p) => p.id,
            None => bail!("no finished plan to build; `prism plan --list` shows them"),
        },
    };
    if Plan::load(&ws, &id).is_none() {
        bail!("no plan called {id}; `prism plan --list` shows them");
    }
    let ctl = build::Ctl::new();
    let over = prism_core::setup::Setup::load(&ws).map_or(300, |s| s.config.build.split_over);
    let end = loop {
        let mut runner = build::make_runner(&ws)?;
        match build::build(&ws, &id, &mut *runner, &ctl, over) {
            Ok(end) => break end,
            // Uncommitted changes: the person commits them first, or nothing starts.
            Err(e) => match crate::commitfirst::on_terminal(&ws.root, &e, false, "build") {
                Some(Ok(true)) => continue,
                Some(Ok(false)) => std::process::exit(2),
                Some(Err(c)) => return Err(c),
                None => return Err(e),
            },
        }
    };
    let p = Plan::load(&ws, &id).ok_or_else(|| anyhow::anyhow!("the plan is gone"))?;
    for t in p.build_order() {
        let c = p.card(&t.id);
        let mark = match c.status {
            Status::Done => "done",
            Status::NeedsAttention => "needs you",
            Status::InProgress => "running",
            Status::NotStarted => "not started",
        };
        let why = if c.reason.is_empty() {
            String::new()
        } else {
            format!(": {}", c.reason)
        };
        println!("{}  {}  {}{}", t.id, mark, t.title, why);
    }
    println!(
        "Branch {}. Build cost ${:.2}.",
        p.build_branch, p.build_cost
    );
    match end {
        End::Finished => println!("Every card is done."),
        End::Stopped => println!("Stopped; run `prism build` again to carry on"),
        End::NeedsYou => {
            println!("Some cards need you.");
            std::process::exit(3);
        }
    }
    Ok(())
}
