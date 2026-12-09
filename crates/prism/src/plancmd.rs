//! `prism plan`: "Plan it with me" in a terminal. Numbered lines, answers typed by number
//! (`4: ok`, `7: your wording`, `9: your call`), a blank line sends. The same interview, files
//! and saved state as the window; the plan can be left and resumed.

use anyhow::{bail, Result};
use prism_core::plan::{self, Block, Plan, State};
use std::io::{BufRead, Write};

fn chip(l: &plan::Line) -> &'static str {
    match (l.state, l.assumed) {
        (State::Open, true) => "  [assumed]",
        (State::Open, false) => "",
        (State::Confirmed, _) => "  [confirmed]",
        (State::Changed, _) => "  [changed]",
        (State::YourCall, _) => "  [agent's call]",
    }
}

fn show(p: &Plan, blocks: &[Block], out: &mut dyn Write) -> Result<()> {
    for b in blocks {
        match b {
            Block::Stage(_) => {}
            Block::Mission(s) => writeln!(out, "Mission: {s}")?,
            Block::NotDoing(s) => writeln!(out, "Not doing: {s}")?,
            Block::Area { n, of, name } => writeln!(out, "\nArea {n} of {of}: {name}")?,
            Block::Line { id, text, .. } => match p.lines.get(id) {
                Some(l) => writeln!(out, "  {}. {}{}", l.id, l.text, chip(l))?,
                None => writeln!(out, "  {id}. {text}")?,
            },
            Block::Prose(s) => writeln!(out, "{s}")?,
            Block::Done { reason, tickets } => {
                writeln!(out, "\nDONE: {reason}")?;
                if let Some(t) = tickets {
                    writeln!(out, "{} tickets", t.len())?;
                }
            }
        }
    }
    let pr = p.progress();
    let stage = plan::stage_label(&pr.stage);
    writeln!(
        out,
        "\n[{}{}{}]",
        if stage.is_empty() { "" } else { stage },
        if stage.is_empty() { "" } else { " · " },
        pr.text()
    )?;
    Ok(())
}

pub fn run(
    idea: Option<String>,
    mode: &str,
    depth: Option<plan::Depth>,
    resume: Option<String>,
    list: bool,
    model: Option<String>,
) -> Result<()> {
    prism_core::stop::install();
    let ws = prism_core::workspace::Workspace::locate(&std::env::current_dir()?)?;
    if list {
        for p in Plan::all(&ws) {
            println!("{}  {}  {}", p.id, p.progress().text(), p.idea);
        }
        return Ok(());
    }
    let Some(mode) = plan::Mode::parse(mode) else {
        bail!("--mode is new, feature or bug");
    };
    // The flag, else this project's default for the mode ([plan] depth_* in prism.toml).
    let depth = depth.unwrap_or_else(|| {
        prism_core::config::Config::load(&ws)
            .map(|c| c.plan.depth_for(mode))
            .unwrap_or_else(|_| prism_core::config::PlanConfig::default().depth_for(mode))
    });
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut out = std::io::stdout();
    let mut p;
    let mut message;
    if resume.is_none() {
        writeln!(out, "{}", depth.note())?;
    }
    match (resume, idea) {
        (Some(id), _) => {
            let Some(found) = Plan::load(&ws, &id) else {
                bail!("no plan called {id}; `prism plan --list` shows them");
            };
            p = found;
            message = prism_core::templates::text(Some(&ws), "plan-resume", &[]);
        }
        (None, Some(idea)) => {
            p = Plan::with_depth(&idea, mode, depth);
            message = idea;
        }
        (None, None) => {
            write!(out, "What do you want to build? ")?;
            out.flush()?;
            let mut l = String::new();
            input.read_line(&mut l)?;
            if l.trim().is_empty() {
                bail!("say what you want to build, or use --resume");
            }
            p = Plan::with_depth(&l, mode, depth);
            message = l.trim().to_string();
        }
    }
    loop {
        writeln!(out, "\n... waiting for the interviewer")?;
        let turn = plan::turn(&ws, &mut p, &message, model.as_deref(), &mut |_| {})?;
        show(&p, &turn.blocks, &mut out)?;
        if let Some(e) = turn.error {
            eprintln!("{e}");
        }
        if let Some(f) = &p.finished {
            writeln!(
                out,
                "Plan done: {} tickets. Saved: {}.",
                f.tickets,
                f.files.join(", ")
            )?;
            writeln!(out, "{}", f.note)?;
            return Ok(());
        }
        writeln!(
            out,
            "{}",
            prism_core::templates::message(Some(&ws), "plan_cli_help", &[])
        )?;
        let mut typed: Vec<String> = Vec::new();
        loop {
            write!(out, "> ")?;
            out.flush()?;
            let mut l = String::new();
            if input.read_line(&mut l)? == 0 {
                p.apply_typed(&typed.join("\n"));
                p.save(&ws)?;
                return Ok(());
            }
            let l = l.trim_end().to_string();
            if l.trim() == "/leave" {
                p.apply_typed(&typed.join("\n"));
                p.save(&ws)?;
                writeln!(
                    out,
                    "{}",
                    prism_core::templates::message(Some(&ws), "plan_cli_saved", &[("id", &p.id)])
                )?;
                return Ok(());
            }
            if l.trim() == "all" {
                p.confirm_open_in_last();
                continue;
            }
            if l.trim().is_empty() {
                if typed.is_empty() && !p.has_unsent() {
                    continue;
                }
                break;
            }
            typed.push(l);
        }
        message = p.compose(&typed.join("\n"));
    }
}
