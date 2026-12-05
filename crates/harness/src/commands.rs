//! Subcommand implementations.

use anyhow::{bail, Context, Result};
use harness_core::backend::TurnRequest;
use harness_core::config::Config;
use harness_core::dispatch::{self, dispatch, Call};
use harness_core::engine::Meta;
use harness_core::ext::{self, Extensions, Turn};
use harness_core::setup::{Overrides, Setup};
use harness_core::stats::{self, GroupBy, Row};
use harness_core::stream::{Done, Event};
use harness_core::workspace::Workspace;
use harness_core::{
    agents, backend, context, council, flow, init as core_init, mcp, memory, session, skills,
    tasks, workflow,
};

const ELIDED: &str = "<elided>";
const NOTICE_CHARS: usize = 100;

/// Load extensions, warning on stderr about any that failed.
fn load_extensions(ws: &Workspace) -> Extensions {
    let (ext, errors) = Extensions::load(ws);
    for e in errors {
        eprintln!("warning: {e}; skipped");
    }
    ext
}

/// Load the workspace setup, with `harness` resolving to this binary for the agent's Bash calls
/// (`harness ctx load`, `harness task add`).
fn load_setup(ws: &Workspace) -> Result<Setup> {
    context::expose_binary_on_path()?;
    Setup::load(ws)
}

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
    let setup = load_setup(&ws)?;
    let backend = setup.backend(None)?;
    let name = backend.name();
    println!(
        "backend: {name} ({})",
        backend::kind_of(&setup.config, name)
    );
    let req = TurnRequest {
        spec: setup.spec(&ws, Overrides::default()),
        prompt: ELIDED.into(),
    };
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
    print_list(
        "extensions",
        setup.ext.list().into_iter().map(|e| match e.error {
            Some(err) => format!("{} (FAILED: {err})", e.file),
            None => e.file,
        }),
    );
    if !setup.ext.tools().is_empty() && !backend.capabilities().mcp {
        println!("warning: extensions define tools but backend {name} has no MCP support; they will not be offered");
    }
    if setup.ext.has_pre_tool() && !backend.capabilities().pre_tool_hooks {
        println!("warning: extensions have pre_tool handlers but backend {name} has no pre-tool hooks; they will not run");
    }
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
    let setup = load_setup(&ws)?;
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
    let outcome = dispatch::run_with_mcp(&ws, &setup, backend.as_ref(), &req, print_event)?;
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

/// What the chat's threads tell its main loop.
enum Msg {
    Line(String),
    Eof,
    /// The agent asked for these MCP servers and ended its turn.
    Mcp(Vec<String>),
}

/// A running session plus the thread printing its events.
struct Live {
    control: session::SessionControl,
    printer: std::thread::JoinHandle<()>,
}

/// The id of the session so far, shared with the printer thread.
type SessionId = std::sync::Arc<std::sync::Mutex<String>>;

fn start_live(
    ws: &Workspace,
    setup: &Setup,
    overrides: Overrides,
    tx: std::sync::mpsc::Sender<Msg>,
    sid: SessionId,
) -> Result<(Live, String, Vec<String>)> {
    let backend = setup.backend(None)?;
    let req = setup.session(ws, overrides);
    backend::preflight(backend.as_ref(), &req.spec)?;
    let (model, tools) = (req.spec.model.clone(), req.spec.tools.clone());
    let (control, events) = session::start(&backend, &req)?.into_parts();
    let ws = ws.clone();
    let printer = std::thread::spawn(move || {
        for event in events {
            match &event {
                Event::Init { session_id, .. } => *sid.lock().unwrap() = session_id.clone(),
                Event::Done(d) => {
                    *sid.lock().unwrap() = d.session_id.clone();
                    println!("{}", summary(d));
                    let asked = context::take_mcp_requests(&ws, &d.session_id);
                    if !asked.is_empty() {
                        let _ = tx.send(Msg::Mcp(asked));
                    }
                }
                Event::Error { message } => println!("error: {message}"),
                other => print_event(other),
            }
        }
    });
    Ok((Live { control, printer }, model, tools))
}

/// A line-mode chat: type while the agent works; lines sent mid-turn are queued.
/// `/remember <fact>` saves a memory without sending it, `/interrupt` aborts the running turn,
/// `/skill:NAME`, `/rules:FILE`, `/design:NAME` and `/memory` put that item into the next message,
/// `/mcp:NAME` attaches an MCP server (the session restarts and resumes),
/// `/quit` (or end of input) finishes outstanding work and exits.
pub fn chat(resume: Option<String>, model: Option<String>) -> Result<()> {
    let ws = workspace()?;
    let setup = load_setup(&ws)?;
    let (tx, rx) = std::sync::mpsc::channel();
    let sid: SessionId =
        std::sync::Arc::new(std::sync::Mutex::new(resume.clone().unwrap_or_default()));
    let mut enabled: Vec<String> = Vec::new();
    let (mut live, model, tools) = start_live(
        &ws,
        &setup,
        Overrides {
            model: model.as_deref(),
            resume: resume.as_deref(),
            ..Overrides::default()
        },
        tx.clone(),
        sid.clone(),
    )?;
    let lines = tx.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if lines.send(Msg::Line(line)).is_err() {
                return;
            }
        }
        let _ = lines.send(Msg::Eof);
    });
    // Items the user forced with /skill:, /rules:, /design:, /memory, for the next message.
    let mut forced: Vec<String> = Vec::new();
    // Servers enabled so far restart the session; `continue_with` is sent to the new one.
    let restart =
        |live: Live, enabled: &[String], tx: std::sync::mpsc::Sender<Msg>| -> Result<Live> {
            live.control.close();
            let _ = live.printer.join();
            let id = sid.lock().unwrap().clone();
            let resume = (!id.is_empty()).then_some(id);
            println!(
                "attaching {}: the session restarts, which costs one uncached turn",
                enabled.join(", ")
            );
            let (live, _, _) = start_live(
                &ws,
                &setup,
                Overrides {
                    model: Some(&model),
                    resume: resume.as_deref(),
                    enabled_mcp: enabled,
                    ..Overrides::default()
                },
                tx,
                sid.clone(),
            )?;
            Ok(live)
        };
    for msg in rx {
        let line = match msg {
            Msg::Eof => break,
            Msg::Mcp(names) => {
                add_all(&mut enabled, &names);
                live = restart(live, &enabled, tx.clone())?;
                live.control.send(&context::mcp_continuation(&names))?;
                continue;
            }
            Msg::Line(line) => line,
        };
        let line = line.trim();
        if line == "/quit" {
            break;
        } else if line == "/interrupt" {
            live.control.interrupt();
            println!("[interrupted]");
        } else if let Some(fact) = line.strip_prefix("/remember ") {
            match memory::add(&ws, fact) {
                Ok(()) => println!("remembered"),
                Err(e) => println!("error: {e:#}"),
            }
        } else if line == "/reload" {
            for e in setup.ext.reload(&ws) {
                println!("warning: {e}; skipped");
            }
            println!("reloaded {} extension file(s)", setup.ext.list().len());
        } else if let Some(name) = line.strip_prefix("/mcp:") {
            match context::server_exists(&ws, name) {
                Ok(()) => {
                    add_all(&mut enabled, &[name.to_string()]);
                    live = restart(live, &enabled, tx.clone())?;
                }
                Err(e) => println!("error: {e:#}"),
            }
        } else if let Some(item) = forced_item(line) {
            match context::load(&ws, &item) {
                Ok(text) => {
                    let _ = context::record_load(&ws, &item, text.len());
                    println!("{item} will be added to your next message");
                    forced.push(context::wrap(&item, &text));
                }
                Err(e) => println!("error: {e:#}"),
            }
        } else if let Some((name, args)) = extension_command(&setup.ext, line) {
            match setup.ext.run_command(name, args) {
                Ok(text) if text.is_empty() => {}
                Ok(text) => println!("{text}"),
                Err(e) => println!("error: {e:#}"),
            }
        } else if !line.is_empty() {
            // Model and tools of a running session cannot change; only the prompt is edited.
            let mut turn = Turn {
                prompt: line.to_string(),
                model: model.clone(),
                tools: tools.clone(),
            };
            setup.ext.fire_before_turn(&mut turn);
            if !forced.is_empty() {
                forced.push(std::mem::take(&mut turn.prompt));
                turn.prompt = std::mem::take(&mut forced).join("\n\n");
            }
            if live.control.send(&turn.prompt)? == session::Delivery::Queued {
                println!("[queued]");
            }
        }
    }
    live.control.close();
    let _ = live.printer.join();
    Ok(())
}

/// `/skill:NAME`, `/rules:FILE`, `/design:NAME` and `/memory` name the item to force.
fn forced_item(line: &str) -> Option<String> {
    let rest = line.strip_prefix('/')?;
    let forced = rest == "memory"
        || ["skill:", "rules:", "design:"]
            .iter()
            .any(|p| rest.starts_with(p));
    forced.then(|| rest.to_string())
}

fn add_all(enabled: &mut Vec<String>, names: &[String]) {
    for n in names {
        if !enabled.contains(n) {
            enabled.push(n.clone());
        }
    }
}

/// `/name args` where `name` is a command an extension registered.
fn extension_command<'a>(ext: &Extensions, line: &'a str) -> Option<(&'a str, &'a str)> {
    let rest = line.strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    ext.has_command(name).then_some((name, args.trim()))
}

pub fn ctx_list() -> Result<()> {
    let ws = workspace()?;
    let text = context::manifest(&ws, &Config::load(&ws)?)?;
    if !text.is_empty() {
        println!("{text}");
    }
    Ok(())
}

pub fn ctx_load(name: &str) -> Result<()> {
    let ws = workspace()?;
    let text = match name.strip_prefix("mcp:") {
        Some(server) => context::request_mcp(&ws, server)? + "\n",
        None => context::load(&ws, name)?,
    };
    context::record_load(&ws, name, text.len())?;
    print!("{text}");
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

pub fn ext_new(name: &str) -> Result<()> {
    let path = ext::new_extension(&workspace()?, name)?;
    println!("created {}", path.display());
    Ok(())
}

pub fn ext_list() -> Result<()> {
    // Failures are part of the list, so the errors are not printed twice.
    let (ext, _) = Extensions::load(&workspace()?);
    for e in ext.list() {
        match e.error {
            Some(err) => println!("{}\tFAILED\t{err}", e.file),
            None => println!("{}\tok\t{}", e.file, e.registered.join(" ")),
        }
    }
    Ok(())
}

pub fn ext_status() -> Result<()> {
    for segment in load_extensions(&workspace()?).status_segments() {
        println!("{segment}");
    }
    Ok(())
}

/// MCP stdio server for extension tools; started by Claude from the merged MCP config.
pub fn mcp_serve() -> Result<()> {
    let ws = Workspace::locate(&std::env::current_dir()?)?;
    let ext = load_extensions(&ws);
    ext::serve::serve(&ext, std::io::stdin().lock(), std::io::stdout().lock())
}

/// PreToolUse hook command: hook JSON on stdin, deny decision (if any) on stdout.
pub fn hook_pre_tool() -> Result<()> {
    let mut input = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut input)?;
    let ws = Workspace::locate(&std::env::current_dir()?)?;
    let ext = load_extensions(&ws);
    print!("{}", ext::hook::pre_tool(&ext, &input));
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
    let ext = load_extensions(&ws);
    if let Ok(wf) = workflow::load(&ws, &task.workflow, &ext.step_kinds()) {
        valid.extend(wf.states.into_iter().map(|s| s.id));
    }
    if !valid.iter().any(|v| v == state) {
        bail!("unknown state {state:?}; use one of: {}", valid.join(", "));
    }
    flow::move_task(&ws, &ext, id, state, note)?;
    println!("task {id:04}: {} -> {state}", task.state);
    Ok(())
}

pub fn task_rm(id: &str) -> Result<()> {
    tasks::remove(&workspace()?, tasks::parse_id(id)?)?;
    println!("removed task {id}");
    Ok(())
}

pub fn task_approve(id: &str, note: &str) -> Result<()> {
    let ws = workspace()?;
    let t = flow::approve(&ws, &load_extensions(&ws), tasks::parse_id(id)?, note)?;
    println!("task {:04} is now {}", t.id, t.state);
    Ok(())
}

pub fn task_reject(id: &str, note: &str) -> Result<()> {
    let ws = workspace()?;
    let t = flow::reject(&ws, &load_extensions(&ws), tasks::parse_id(id)?, note)?;
    println!("task {:04} is now {}", t.id, t.state);
    Ok(())
}

pub fn flow_run(id: Option<&str>, all: bool) -> Result<()> {
    let ws = workspace()?;
    let setup = load_setup(&ws)?;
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
    let setup = load_setup(&ws)?;
    let planner = agents::list(&ws)?
        .into_iter()
        .find(|a| a.name == "planner")
        .context("no .harness/agents/planner.md; run `harness init`")?;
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
    let setup = load_setup(&ws)?;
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
