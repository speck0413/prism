//! Subcommand implementations.

use anyhow::{bail, Context, Result};
use harness_core::dispatch::{dispatch, Call};
use harness_core::engine::{self, Meta};
use harness_core::setup::{Overrides, Setup};
use harness_core::stats::{self, GroupBy, Row};
use harness_core::stream::{Done, Event};
use harness_core::workspace::Workspace;
use harness_core::{
    agents, backend, council, flow, init as core_init, mcp, memory, session, skills, tasks,
    workflow,
};

const ELIDED: &str = "<elided>";
const NOTICE_CHARS: usize = 100;

fn workspace() -> Result<Workspace> {
    Workspace::find(&std::env::current_dir()?)
}

pub fn init() -> Result<()> {
    let created = core_init::init(&std::env::current_dir()?)?;
    if created.is_empty() {
        println!("already initialised");
    }
    for path in created {
        println!("created {}", path.display());
    }
    Ok(())
}

pub fn doctor() -> Result<()> {
    let ws = workspace()?;
    let setup = Setup::load(&ws)?;
    let backend = setup.backend(None)?;
    let name = backend.name();
    println!(
        "backend: {name} ({})",
        backend::kind_of(&setup.config, name)
    );
    let req = setup.turn(&ws, ELIDED, Overrides::default());
    for line in backend.doctor(&req) {
        println!("{line}");
    }
    println!("workspace: {}", ws.root.display());
    println!(
        "system prompt: {} chars",
        setup.system_prompt.chars().count()
    );
    for w in backend::capability_warnings(&req.spec, name, &backend.capabilities()) {
        println!("warning: {w}");
    }
    print_list(
        "mcp servers",
        mcp::list(&ws)?
            .into_iter()
            .map(|(n, s)| format!("{n}: {s}")),
    );
    print_list("skills", skills::list(&ws)?.into_iter().map(|s| s.name));
    print_list("agents", setup.agents.iter().map(|a| a.name.clone()));
    Ok(())
}

fn print_list(title: &str, items: impl Iterator<Item = String>) {
    let items: Vec<String> = items.collect();
    if items.is_empty() {
        println!("{title}: none");
    } else {
        println!("{title}: {}", items.join(", "));
    }
}

pub fn ask(prompt: &str, resume: Option<String>, model: Option<String>) -> Result<()> {
    let ws = workspace()?;
    let setup = Setup::load(&ws)?;
    let backend = setup.backend(None)?;
    let req = setup.turn(
        &ws,
        prompt,
        Overrides {
            model: model.as_deref(),
            resume: resume.as_deref(),
            ..Overrides::default()
        },
    );
    backend::preflight(backend.as_ref(), &req.spec)?;
    let outcome = engine::run_turn(backend.as_ref(), &req, print_event)?;
    if let Some(done) = &outcome.done {
        println!("{}", summary(done));
    }
    match outcome.error {
        Some(e) => bail!(e),
        None => Ok(()),
    }
}

fn summary(done: &Done) -> String {
    let u = &done.usage;
    format!(
        "session {} | tokens in {} out {} cache read {} cache write {} | cost ${:.6}",
        done.session_id,
        u.input_tokens,
        u.output_tokens,
        u.cache_read_tokens,
        u.cache_creation_tokens,
        done.cost_usd
    )
}

fn print_event(event: &Event) {
    match event {
        Event::Text { text } => println!("{text}"),
        Event::ToolUse { name, input, .. } => {
            let args: String = input.to_string().chars().take(NOTICE_CHARS).collect();
            println!("[{name}] {args}");
        }
        _ => {}
    }
}

/// A line-mode chat: type while the agent works; lines sent mid-turn are queued.
/// `/remember <fact>` saves a memory without sending it, `/interrupt` aborts the running turn,
/// `/quit` (or end of input) finishes outstanding work and exits.
pub fn chat(resume: Option<String>, model: Option<String>) -> Result<()> {
    let ws = workspace()?;
    let setup = Setup::load(&ws)?;
    let backend = setup.backend(None)?;
    let req = setup.session(
        &ws,
        Overrides {
            model: model.as_deref(),
            resume: resume.as_deref(),
            ..Overrides::default()
        },
    );
    backend::preflight(backend.as_ref(), &req.spec)?;
    let (control, events) = session::start(&backend, &req)?.into_parts();
    let printer = std::thread::spawn(move || {
        for event in events {
            match &event {
                Event::Done(d) => println!("{}", summary(d)),
                Event::Error { message } => println!("error: {message}"),
                other => print_event(other),
            }
        }
    });
    for line in std::io::stdin().lines() {
        let line = line?;
        let line = line.trim();
        if line == "/quit" {
            break;
        } else if line == "/interrupt" {
            control.interrupt();
            println!("[interrupted]");
        } else if let Some(fact) = line.strip_prefix("/remember ") {
            match memory::add(&ws, fact) {
                Ok(()) => println!("remembered"),
                Err(e) => println!("error: {e:#}"),
            }
        } else if !line.is_empty() && control.send(line)? == session::Delivery::Queued {
            println!("[queued]");
        }
    }
    control.close();
    let _ = printer.join();
    Ok(())
}

pub fn remember(fact: &str) -> Result<()> {
    memory::add(&workspace()?, fact)?;
    println!("remembered");
    Ok(())
}

pub fn memory_show(numbered: bool) -> Result<()> {
    let text = memory::read(&workspace()?)?;
    if numbered {
        for (i, l) in text.lines().enumerate() {
            println!("{}: {l}", i + 1);
        }
    } else {
        print!("{text}");
    }
    Ok(())
}

pub fn forget(n: usize) -> Result<()> {
    let removed = memory::forget(&workspace()?, n)?;
    println!("forgot {removed}");
    Ok(())
}

pub fn mcp_add(name: &str, env: &[String], command: &[String]) -> Result<()> {
    let env = env
        .iter()
        .map(|e| parse_env(e))
        .collect::<Result<Vec<_>>>()?;
    let (cmd, args) = command.split_first().context("missing command")?;
    mcp::add_stdio(&workspace()?, name, cmd, args, &env)?;
    println!("added {name}");
    Ok(())
}

fn parse_env(pair: &str) -> Result<(String, String)> {
    match pair.split_once('=') {
        Some((k, v)) if !k.is_empty() => Ok((k.to_string(), v.to_string())),
        _ => bail!("--env expects K=V, got {pair:?}"),
    }
}

pub fn mcp_add_http(name: &str, url: &str) -> Result<()> {
    mcp::add_http(&workspace()?, name, url)?;
    println!("added {name}");
    Ok(())
}

pub fn mcp_list() -> Result<()> {
    for (name, summary) in mcp::list(&workspace()?)? {
        println!("{name}\t{summary}");
    }
    Ok(())
}

pub fn mcp_rm(name: &str) -> Result<()> {
    mcp::remove(&workspace()?, name)?;
    println!("removed {name}");
    Ok(())
}

pub fn agent_new(
    name: &str,
    description: &str,
    model: Option<&str>,
    tools: &[String],
) -> Result<()> {
    let path = agents::new_agent(&workspace()?, name, description, model, tools)?;
    println!("created {}", path.display());
    Ok(())
}

pub fn agent_list() -> Result<()> {
    for a in agents::list(&workspace()?)? {
        println!("{}\t{}", a.name, a.description);
    }
    Ok(())
}

pub fn skill_new(name: &str, description: &str) -> Result<()> {
    let path = skills::new_skill(&workspace()?, name, description)?;
    println!("created {}", path.display());
    Ok(())
}

pub fn skill_list() -> Result<()> {
    for s in skills::list(&workspace()?)? {
        println!("{}\t{}", s.name, s.description);
    }
    Ok(())
}

pub fn task_add(title: &str, body: &str, workflow: &str) -> Result<()> {
    let t = tasks::add(&workspace()?, title, body, workflow)?;
    println!("added task {:04}: {}", t.id, t.title);
    Ok(())
}

pub fn task_list(state: Option<&str>) -> Result<()> {
    for t in tasks::list(&workspace()?)? {
        if state.is_none_or(|s| s == t.state) {
            println!("{:04}\t{}\t{}", t.id, t.state, t.title);
        }
    }
    Ok(())
}

pub fn task_show(id: &str) -> Result<()> {
    print!(
        "{}",
        tasks::get(&workspace()?, tasks::parse_id(id)?)?.render()
    );
    Ok(())
}

pub fn task_move(id: &str, state: &str, note: &str) -> Result<()> {
    let ws = workspace()?;
    let id = tasks::parse_id(id)?;
    let task = tasks::get(&ws, id)?;
    let mut valid = vec![
        tasks::TODO.to_string(),
        tasks::BLOCKED.into(),
        tasks::DONE.into(),
    ];
    if let Ok(wf) = workflow::load(&ws, &task.workflow) {
        valid.extend(wf.states.into_iter().map(|s| s.id));
    }
    if !valid.iter().any(|v| v == state) {
        bail!("unknown state {state:?}; use one of: {}", valid.join(", "));
    }
    tasks::set_state(&ws, id, state, note)?;
    println!("task {id:04}: {} -> {state}", task.state);
    Ok(())
}

pub fn task_rm(id: &str) -> Result<()> {
    tasks::remove(&workspace()?, tasks::parse_id(id)?)?;
    println!("removed task {id}");
    Ok(())
}

pub fn task_approve(id: &str, note: &str) -> Result<()> {
    let t = flow::approve(&workspace()?, tasks::parse_id(id)?, note)?;
    println!("task {:04} is now {}", t.id, t.state);
    Ok(())
}

pub fn task_reject(id: &str, note: &str) -> Result<()> {
    let t = flow::reject(&workspace()?, tasks::parse_id(id)?, note)?;
    println!("task {:04} is now {}", t.id, t.state);
    Ok(())
}

pub fn flow_run(id: Option<&str>, all: bool) -> Result<()> {
    let ws = workspace()?;
    let setup = Setup::load(&ws)?;
    let mut log = |line: &str| println!("{line}");
    match (id, all) {
        (Some(id), false) => {
            flow::run_task(&ws, &setup, tasks::parse_id(id)?, &mut log)?;
            Ok(())
        }
        (None, true) => flow::run_all(&ws, &setup, &mut log),
        _ => bail!("give a task id or --all"),
    }
}

pub fn plan(request: &str) -> Result<()> {
    let ws = workspace()?;
    let setup = Setup::load(&ws)?;
    let planner = agents::list(&ws)?
        .into_iter()
        .find(|a| a.name == "planner")
        .context("no .harness/agents/planner.md; run `harness init`")?;
    // The planner calls `harness task add`; make sure that resolves to this binary.
    if let Some(dir) = std::env::current_exe()?.parent() {
        let mut paths = vec![dir.to_path_buf()];
        paths.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        std::env::set_var("PATH", std::env::join_paths(paths)?);
    }
    let call = Call {
        prompt: format!("{}\n\nRequest: {request}\n", planner.prompt),
        meta: Meta {
            agent: Some(planner.name.clone()),
            ..Meta::default()
        },
        agent: Some(planner),
        extra_allow: vec!["Bash(harness task add:*)".into()],
        ..Call::default()
    };
    let out = dispatch(&ws, &setup, call)?;
    if let Some(e) = out.error {
        bail!(e);
    }
    println!("{}", out.text.trim());
    task_list(Some(tasks::TODO))
}

pub fn retro(since: Option<&str>) -> Result<()> {
    let ws = workspace()?;
    let setup = Setup::load(&ws)?;
    let path = council::retro(&ws, &setup, since, &mut |l| println!("{l}"))?;
    println!("wrote {}", path.display());
    Ok(())
}

pub fn stats(by: GroupBy, since: Option<&str>) -> Result<()> {
    let records = stats::load(&workspace()?, since)?;
    let (rows, total) = stats::aggregate(&records, by);
    println!(
        "{:<24} {:>6} {:>10} {:>10} {:>11} {:>11} {:>10}",
        "key", "calls", "input", "output", "cache read", "cache write", "cost usd"
    );
    for row in rows.iter().chain([&total]) {
        print_row(row);
    }
    Ok(())
}

fn print_row(r: &Row) {
    println!(
        "{:<24} {:>6} {:>10} {:>10} {:>11} {:>11} {:>10.4}",
        r.key,
        r.calls,
        r.input_tokens,
        r.output_tokens,
        r.cache_read_tokens,
        r.cache_creation_tokens,
        r.cost_usd
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_pairs_parse() {
        assert_eq!(parse_env("A=b=c").unwrap(), ("A".into(), "b=c".into()));
        assert!(parse_env("nope").is_err());
        assert!(parse_env("=x").is_err());
    }
}
