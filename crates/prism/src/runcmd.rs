//! `prism run`: one session with the user's words unchanged, judged by a check the agent did
//! not write. A check that fails twice stops the run and asks the user what next.

use anyhow::{bail, Result};
use prism_core::run::{self, Choice, Opts, Outcome};
use prism_core::runstate::Recommendation;
use prism_core::setup::Setup;
use prism_core::templates;
use std::io::{BufRead, IsTerminal, Write};

pub struct Args {
    pub request: Option<String>,
    pub model: Option<String>,
    pub blind: bool,
    pub cont: bool,
    pub unfrozen: bool,
    pub headless: bool,
    pub option: Option<String>,
    pub text: Option<String>,
    pub check: Option<String>,
}

/// Red on a terminal: this needs you.
fn red(s: &str) -> String {
    if std::io::stdout().is_terminal() {
        format!("\x1b[31m{s}\x1b[0m")
    } else {
        s.to_string()
    }
}

/// The card of a stopped run: what failed, what the agent said, the ranked options.
fn show(ws: &prism_core::workspace::Workspace, rec: &Recommendation) {
    let say = |k: &str, v: &[(&str, &str)]| templates::message(Some(ws), k, v);
    println!("{}", red(&format!("needs you: {}", rec.why)));
    if !rec.tried.is_empty() {
        println!("{}", say("esc_tried", &[("tried", &rec.tried)]));
    }
    println!("{}", say("esc_tail_head", &[]));
    for l in rec.tail.lines() {
        println!("  {l}");
    }
    for (i, o) in rec.options.iter().enumerate() {
        let letter = (b'a' + i as u8) as char;
        let star = if o.id == rec.default {
            " (default)"
        } else {
            ""
        };
        println!(
            "{letter}) {}{star}\n     {} Cost: {}.",
            o.title, o.reason, o.cost
        );
    }
}

pub fn run(a: Args) -> Result<()> {
    let ws = crate::commands::workspace()?;
    let setup = Setup::load(&ws)?;
    prism_core::context::expose_binary_on_path()?;
    prism_core::stop::install();
    let say = |k: &str, v: &[(&str, &str)]| templates::message(Some(&ws), k, v);
    let interactive =
        !a.headless && std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let mut choice = None;
    if let Some(id) = &a.option {
        if !a.cont {
            bail!("--option and --size answer a run that stopped: add --continue");
        }
        choice = Some(match Choice::from_id(id, a.text.as_deref()) {
            Some(c) => c,
            None => bail!(say(
                if matches!(id.as_str(), "add-fact" | "split") {
                    "esc_need_text"
                } else {
                    "esc_bad_option"
                },
                &[]
            )),
        });
    }
    // `--continue` with no words and no option: answer the stopped run (ask here, or say how).
    let pending = a.cont && a.request.is_none() && choice.is_none();
    let mut opts = Opts {
        request: a.request.clone().unwrap_or_default(),
        model: a.model,
        blind: a.blind,
        cont: a.cont,
        unfrozen: a.unfrozen,
        own: String::new(),
        base: String::new(),
        choice,
        check: a.check.clone().filter(|c| !c.trim().is_empty()),
        tests: Default::default(),
        unattended: !interactive,
    };
    if pending {
        let rec = prism_core::runstate::RunState::load(&ws, 0, "run").and_then(|s| s.needs_you);
        let Some(rec) = rec else {
            println!("{}", say("esc_no_pending", &[]));
            std::process::exit(2);
        };
        if !interactive {
            show(&ws, &rec);
            println!("{}", say("esc_headless", &[]));
            std::process::exit(3);
        }
        opts.choice = Some(ask(&ws, &rec)?);
    } else if opts.request.is_empty() && opts.choice.is_none() {
        bail!("give your words: prism run \"...\"");
    }
    let mut log = |l: &str| println!("{l}");
    loop {
        let out = match run::run(&ws, &setup, &opts, &mut log) {
            Ok(o) => o,
            // Uncommitted changes: the person commits them first, or nothing starts.
            Err(e) => match crate::commitfirst::on_terminal(&ws.root, &e, a.headless, "run") {
                Some(Ok(true)) => continue,
                Some(Ok(false)) => std::process::exit(2),
                Some(Err(c)) => return Err(c),
                None => return Err(e),
            },
        };
        match out {
            Outcome::Done => {
                println!("done");
                return Ok(());
            }
            Outcome::Left => {
                println!("{}", say("esc_left", &[]));
                return Ok(());
            }
            // Not done, and not a question for the person: the exit code says so (4).
            Outcome::NothingChanged { reply } => {
                println!("nothing changed");
                println!("{}", say("run_nothing_changed", &[]));
                println!("{}", reply.trim());
                std::process::exit(4);
            }
            Outcome::NeedsYou { why }
            | Outcome::NoTests { why }
            | Outcome::Install { why }
            | Outcome::GatesChanged { why } => {
                println!("needs you: {why}");
                std::process::exit(2);
            }
            Outcome::Choose(rec) => {
                show(&ws, &rec);
                if !interactive {
                    println!("{}", say("esc_headless", &[]));
                    std::process::exit(3);
                }
                opts.choice = Some(ask(&ws, &rec)?);
                opts.cont = false;
            }
        }
    }
}

/// Ask on the terminal; Enter takes the default.
fn ask(ws: &prism_core::workspace::Workspace, rec: &Recommendation) -> Result<Choice> {
    let say = |k: &str, v: &[(&str, &str)]| templates::message(Some(ws), k, v);
    let stdin = std::io::stdin();
    let line = |prompt: &str| -> Result<String> {
        print!("{prompt} ");
        std::io::stdout().flush()?;
        let mut s = String::new();
        if stdin.lock().read_line(&mut s)? == 0 {
            bail!("no answer given");
        }
        Ok(s)
    };
    loop {
        let title = rec
            .options
            .iter()
            .find(|o| o.id == rec.default)
            .map_or("", |o| o.title.as_str());
        let answer = line(&say("esc_pick", &[("default", title)]))?;
        let Some(id) = run::pick(rec, &answer) else {
            println!("{}", say("esc_bad_option", &[]));
            continue;
        };
        let text = match id.as_str() {
            "add-fact" | "split" => {
                let key = format!("esc_ask_text_{}", id.replace('-', "_"));
                Some(line(&say(&key, &[]))?)
            }
            _ => None,
        };
        match Choice::from_id(&id, text.as_deref()) {
            Some(c) => return Ok(c),
            None => println!("{}", say("esc_need_text", &[])),
        }
    }
}
