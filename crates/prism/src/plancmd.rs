//! `prism plan` and `prism import`: "Plan it with me" in a terminal. Numbered lines, answers typed by number
//! (`4: ok`, `7: your wording`, `9: your call`), a blank line sends. The same interview, files
//! and saved state as the window; the plan can be left and resumed.

use anyhow::{bail, Result};
use prism_core::plan::{self, Plan};
use std::io::{BufRead, Write};

fn show(p: &Plan, blocks: &[plan::Block], out: &mut dyn Write) -> Result<()> {
    writeln!(out, "{}", plan::text_of(p, blocks, false))?;
    Ok(())
}

/// What `prism plan` / `prism import` were asked for, beside the idea.
#[derive(Default)]
pub struct Opts {
    pub app: bool,
    pub import: prism_core::import::Options,
}

pub fn run(
    idea: Option<String>,
    mode: &str,
    depth: Option<plan::Depth>,
    resume: Option<String>,
    list: bool,
    model: Option<String>,
    opts: Opts,
) -> Result<()> {
    prism_core::stop::install();
    let ws = prism_core::workspace::Workspace::locate(&std::env::current_dir()?)?;
    if list {
        for p in Plan::all(&ws) {
            println!("{}  {}  {}", p.id, p.progress().text(), p.idea);
        }
        return Ok(());
    }
    // No mode: the folder's first choice (a new app, an import, or a feature).
    let mode = if mode.trim().is_empty() {
        plan::chat_kind(&ws)
    } else {
        match plan::Mode::parse(mode) {
            Some(m) => m,
            None => bail!("--mode is new, feature, bug or import"),
        }
    };
    let mut out = std::io::stdout();
    if resume.is_none() {
        // The same choices as the Plan screen: a greyed-out one says why.
        if let Some(c) = plan::choices(&ws)
            .into_iter()
            .find(|c| c.mode == mode && !c.enabled)
        {
            bail!("{}", c.why);
        }
        let (m, _) = plan::start_mode(&ws, mode, opts.app)?;
        if matches!(m, plan::Mode::Feature | plan::Mode::Bug)
            && plan::folder(&ws) == plan::Folder::Unplanned
        {
            writeln!(
                out,
                "{}",
                prism_core::templates::message(Some(&ws), "plan_note_quick_import", &[])
            )?;
            plan::quick_import(&ws, model.as_deref(), &mut |_| {})?;
        }
    }
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut p;
    let mut message;
    // An import's draft that was left to accept: resuming shows it as it was, with no turn (a turn
    // costs a call and the draft needs no answer to be accepted).
    let mut show_draft = false;
    match (resume, idea) {
        (Some(id), _) => {
            let Some(found) = Plan::load(&ws, &id) else {
                bail!("no plan called {id}; `prism plan --list` shows them");
            };
            p = found;
            show_draft = p.draft.is_some() && p.finished.is_none();
            message = prism_core::templates::text(Some(&ws), "plan-resume", &[]);
        }
        (None, idea) => {
            let idea = match idea {
                Some(i) => i,
                None if mode == plan::Mode::Import => String::new(),
                None => {
                    write!(out, "What do you want to build? ")?;
                    out.flush()?;
                    let mut l = String::new();
                    input.read_line(&mut l)?;
                    if l.trim().is_empty() {
                        bail!("say what you want to build, or use --resume");
                    }
                    l
                }
            };
            p = plan::new_plan(&ws, &idea, mode, depth, opts.app, &opts.import)?;
            if p.mode != plan::Mode::Import {
                writeln!(out, "{}", p.depth.note())?;
            } else if let Some(g) = &p.import {
                writeln!(
                    out,
                    "Listed {} files for the agent; left out: {}.{}",
                    g.listed,
                    g.skipped,
                    if g.no_issues.is_empty() {
                        String::new()
                    } else {
                        format!(" Issues not read: {}.", g.no_issues)
                    }
                )?;
            }
            message = p.idea.clone();
        }
    }
    loop {
        if std::mem::take(&mut show_draft) {
            let blocks: Vec<plan::Block> = p
                .lines
                .values()
                .map(|l| plan::Block::Line {
                    id: l.id,
                    text: l.text.clone(),
                    assumed: false,
                })
                .collect();
            show(&p, &blocks, &mut out)?;
        } else {
            writeln!(out, "\n... waiting for the interviewer")?;
            let turn = plan::turn(&ws, &mut p, &message, model.as_deref(), &mut |_| {})?;
            show(&p, &turn.blocks, &mut out)?;
            if let Some(e) = turn.error {
                eprintln!("{e}");
            }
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
        let help = match &p.draft {
            Some(d) => {
                let built = d.tickets.iter().filter(|t| t.done).count();
                prism_core::templates::message(
                    Some(&ws),
                    "import_cli_help",
                    &[
                        ("built", &built.to_string()),
                        ("todo", &(d.tickets.len() - built).to_string()),
                    ],
                )
            }
            None => prism_core::templates::message(Some(&ws), "plan_cli_help", &[]),
        };
        writeln!(out, "{help}")?;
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
            if l.trim() == "accept" && p.draft.is_some() {
                p.apply_typed(&typed.join("\n"));
                match plan::accept_draft(&ws, &mut p) {
                    Ok(()) => {
                        let f = p.finished.clone().unwrap_or_default();
                        writeln!(
                            out,
                            "Plan done: {} cards. Saved: {}.",
                            f.tickets,
                            f.files.join(", ")
                        )?;
                        let b = prism_core::board::board(&ws, &|_| false);
                        writeln!(out, "\n{}", prism_core::board::text(&ws, &b))?;
                        return Ok(());
                    }
                    Err(e) => {
                        eprintln!("{e:#}");
                        continue;
                    }
                }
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

/// `prism import`: set the folder up when it is not, then the import interview.
pub fn import(
    path: Option<std::path::PathBuf>,
    docs: Vec<std::path::PathBuf>,
    issues: bool,
    note: Option<String>,
    model: Option<String>,
) -> Result<()> {
    if let Some(p) = &path {
        std::env::set_current_dir(p)?;
    }
    let here = std::env::current_dir()?;
    // A folder without Prism's settings (none, or an older `.prism/`) is set up first; setting up
    // only adds what is missing.
    if !here.join(".prism/prism.toml").is_file() {
        prism_core::init::init(&here)?;
        println!("Set up Prism in {}.", here.display());
    }
    let mut docs_abs = Vec::new();
    for d in docs {
        let d = if d.is_absolute() { d } else { here.join(d) };
        if !d.is_file() {
            bail!("{} is not a file", d.display());
        }
        docs_abs.push(d);
    }
    run(
        Some(note.unwrap_or_default()),
        "import",
        None,
        None,
        false,
        model,
        Opts {
            app: false,
            import: prism_core::import::Options {
                docs: docs_abs,
                issues,
            },
        },
    )
}

/// `prism board`: the board as a compact column list.
pub fn board() -> Result<()> {
    let ws = prism_core::workspace::Workspace::locate(&std::env::current_dir()?)?;
    let b = prism_core::board::board(&ws, &|_| false);
    println!("{}", prism_core::board::text(&ws, &b));
    Ok(())
}
