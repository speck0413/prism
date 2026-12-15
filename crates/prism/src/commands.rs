//! Subcommand implementations.

use anyhow::{bail, Context, Result};
use prism_core::backend::{self, TurnRequest};
use prism_core::checkpoint::{CodeTurn, GateCopy};
use prism_core::config::Config;
use prism_core::dispatch;
use prism_core::ext::{self, Extensions, Turn};
use prism_core::modes::{self, ChatMode, Mode};
use prism_core::reload::{Item, Reloadable};
use prism_core::setup::{Overrides, Setup};
use prism_core::stats::{self, GroupBy, Row};
use prism_core::stream::{Done, Event};
use prism_core::topics::{self, Topics};
use prism_core::workspace::Workspace;
use prism_core::{
    advisor, agents, catalogue, context, council, fingerprint, init as core_init, mcp, memory,
    models, session, skills,
};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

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

/// Load the workspace setup, with `prism` resolving to this binary for the agent's Bash calls
/// (`prism ctx load`).
fn load_setup(ws: &Workspace) -> Result<Setup> {
    context::expose_binary_on_path()?;
    Setup::load(ws)
}

/// The tools the fingerprint probe gives the model: the ones agents get.
fn probe_tools(setup: &Setup) -> Vec<String> {
    setup.config.effective_tools(!setup.agents.is_empty())
}

/// The workspace of the current directory; it is remembered for the dashboard.
pub(crate) fn workspace() -> Result<Workspace> {
    let ws = Workspace::find(&std::env::current_dir()?)?;
    prism_core::registry::record_local(&ws.root);
    Ok(ws)
}

pub fn init(verbose: bool) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let created = core_init::init(&cwd)?;
    prism_core::registry::record_local(&cwd);
    let ws = Workspace::at(&cwd);
    let say = |k: &str, v: &[(&str, &str)]| prism_core::templates::message(Some(&ws), k, v);
    if created.is_empty() {
        println!("{}", say("init_already", &[]));
        return Ok(());
    }
    if verbose {
        for path in &created {
            println!(
                "{}",
                say("init_created", &[("path", &path.to_string_lossy())])
            );
        }
    }
    println!(
        "{}",
        say("init_ready", &[("dir", &ws.dir().to_string_lossy())])
    );
    match prism_core::check::detect(&cwd) {
        Some(f) => println!(
            "{}",
            say(
                "init_check_found",
                &[("cmd", &f.cmd), ("from", &f.from), ("kind", f.kind.word())]
            )
        ),
        None => println!("{}", say("init_check_none", &[])),
    }
    Ok(())
}

/// `which-claude`: the executable the claude backend resolves to (same rules as the backend) and
/// its version, as `claude.path=` / `claude.version=` lines; non-zero with the reason when none.
pub fn which_claude(workspace: Option<&str>) -> Result<()> {
    let dir = match workspace {
        Some(w) => PathBuf::from(w),
        None => std::env::current_dir()?,
    };
    let ws = Workspace::find(&dir).ok();
    if let Some(ws) = &ws {
        prism_core::config::Config::load(ws)?;
    }
    let info = crate::rpc::claude_info(ws.as_ref());
    if let Some(path) = &info.path {
        println!("claude.path={path}");
    }
    if let Some(error) = info.error {
        anyhow::bail!("{error}");
    }
    println!("claude.version={}", info.version.unwrap_or_default());
    Ok(())
}

/// `prism tools [ROLE]`: the tools and permission rules a call of that role gets, one per line
/// (`tools ...`, `allow RULE`, `deny RULE`). Starts nothing, so it costs nothing.
pub fn tools(role: Option<&str>) -> Result<()> {
    let ws = workspace()?;
    let setup = load_setup(&ws)?;
    let agent = match role {
        None => None,
        Some(name) => Some(
            prism_core::agents::list(&ws)?
                .into_iter()
                .find(|a| a.name == name)
                .with_context(|| format!("no agent {name} in .prism/agents"))?,
        ),
    };
    let tools = agent
        .as_ref()
        .and_then(|a| a.tools.clone())
        .unwrap_or_else(|| setup.config.effective_tools(!setup.agents.is_empty()));
    println!("tools {}", tools.join(","));
    let extra = Vec::new();
    for rule in prism_core::profile::effective_allow(&ws, &setup.config, agent.as_ref(), &extra) {
        println!("allow {rule}");
    }
    for rule in prism_core::claude::deny_edit(&ws)
        .into_iter()
        .chain(setup.config.permissions.deny.iter().cloned())
    {
        println!("deny {rule}");
    }
    Ok(())
}

/// `prism clean`: remove the temp the prism made and left behind (marker files decide what
/// is its own; a call that is still running is never touched).
pub fn clean(dry_run: bool, all_workspaces: bool) -> Result<()> {
    use prism_core::tmp;
    let ws = workspace()?;
    if let Ok(setup) = load_setup(&ws) {
        tmp::configure(&setup.config.temp);
    }
    let mut bases = vec![tmp::base_dir(&ws)];
    if all_workspaces {
        for b in tmp::known_bases() {
            if !bases.contains(&b) {
                bases.push(b);
            }
        }
    }
    let links = tmp::link_root();
    let found = tmp::find_stale(&bases, links.as_deref(), std::time::Duration::ZERO);
    if found.is_empty() {
        println!("Nothing to clean: the prism has no leftover temp files.");
        return Ok(());
    }
    let total: u64 = found.iter().map(|s| s.bytes).sum();
    for s in &found {
        let what = if s.is_link {
            "short link"
        } else {
            "call folder"
        };
        println!(
            "{} {what} {} ({})",
            if dry_run { "would remove" } else { "removing" },
            s.path.display(),
            tmp::size_text(s.bytes)
        );
        if !dry_run {
            tmp::remove(s);
        }
    }
    if dry_run {
        println!(
            "{} leftover, {} in all. Run `prism clean` to remove them.",
            prism_core::text::plural(found.len(), "item", "items"),
            tmp::size_text(total)
        );
    } else {
        println!(
            "Removed {}, freeing {}.",
            prism_core::text::plural(found.len(), "item", "items"),
            tmp::size_text(total)
        );
    }
    Ok(())
}

/// The system temp folder's used bytes and the machine's memory, where they can be read.
#[cfg(unix)]
fn temp_usage(dir: &std::path::Path) -> Option<(String, u64, u64)> {
    let mounts = std::fs::read_to_string("/proc/self/mounts").ok()?;
    let out = std::process::Command::new("df")
        .args(["-Pk"])
        .arg(dir)
        .output()
        .ok()?;
    let used_kb: u64 = String::from_utf8_lossy(&out.stdout)
        .lines()
        .nth(1)?
        .split_whitespace()
        .nth(2)?
        .parse()
        .ok()?;
    let ram_kb: u64 = std::fs::read_to_string("/proc/meminfo")
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    Some((mounts, used_kb * 1024, ram_kb * 1024))
}

fn temp_warning(warn_mb: u64) -> Option<String> {
    #[cfg(unix)]
    {
        let dir = std::env::temp_dir();
        let (mounts, used, ram) = temp_usage(&dir)?;
        prism_core::tmp::ram_warning(&mounts, &dir, used, ram, warn_mb)
    }
    #[cfg(not(unix))]
    {
        let _ = warn_mb;
        None
    }
}

/// `prism sandbox [--undo [--all-workspaces]]`.
pub fn sandbox(undo: bool, all_workspaces: bool) -> Result<()> {
    if all_workspaces {
        prism_core::sandbox::release_all().map_err(|e| anyhow::anyhow!(e))?;
        println!(
            "{}",
            prism_core::templates::message(None, "sandbox_undone_all", &[])
        );
        return Ok(());
    }
    if undo {
        // Cleanup of a folder, often of one that is about to go: it never adds the folder to the
        // user's list of projects.
        let ws = Workspace::find(&std::env::current_dir()?)?;
        prism_core::sandbox::release(&ws).map_err(|e| anyhow::anyhow!(e))?;
        println!("The sandbox's file labels are undone for this folder.");
        return Ok(());
    }
    let ws = workspace()?;
    let cfg = prism_core::config::Config::load(&ws)?;
    // What Check setup says about the sandbox, then the try itself.
    let claude = prism_core::checkup::chat_tool(&cfg, None).is_some_and(|t| t.key == "claude");
    for l in prism_core::checkup::sandbox_lines(&ws, &cfg, claude) {
        println!("{}", l.text);
    }
    match prism_core::sandbox::self_test(&cfg.sandbox, &ws) {
        Err(e) => anyhow::bail!("{e}"),
        Ok(tries) => {
            let mut bad = false;
            for t in tries {
                let key = prism_core::checkup::selftest_key(t.what, t.ok);
                println!("{}", prism_core::templates::message(Some(&ws), key, &[]));
                bad |= !t.ok;
            }
            if bad {
                anyhow::bail!("the sandbox did not hold");
            }
        }
    }
    Ok(())
}

pub fn doctor() -> Result<()> {
    let ws = workspace()?;
    let setup = load_setup(&ws)?;
    let setting = prism_core::autoroute::checked_chat_setting(&setup.config, None)?;
    // Report pin warnings on stdout before resolving the request consumes them.
    let provider = backend::provider_of(
        &setup.config,
        backend::name_for(&setup.config, Some(&setting), None),
    );
    for site in models::sites(&ws, &setup.config)? {
        let Some(p) = provider else { break };
        let r = setup.models.resolve(p, &site.setting);
        if let Some(w) = setup.models.pin_warning(&r) {
            println!("warning: {w}");
        }
    }
    let req = TurnRequest {
        spec: setup.spec(
            &ws,
            Overrides {
                model: Some(&setting),
                ..Overrides::default()
            },
        ),
        prompt: ELIDED.into(),
    };
    let backend = setup.backend(Some(&req.spec.backend))?;
    let name = backend.name();
    println!(
        "backend: {name} ({})",
        backend::kind_of(&setup.config, name)
    );
    println!("{}", prism_core::userprefs::doctor_line(Some(&ws)));
    if let Ok((_, warnings)) = prism_core::userprefs::layered(&ws) {
        for w in warnings {
            println!("warning: {w}");
        }
    }
    // A family word goes to the CLI as written; the catalogue says which model that is now.
    let newest = setup
        .catalogue_entry(&req.spec.backend, &req.spec.model)
        .filter(|m| m.id != req.spec.model)
        .map(|m| format!(", now {}", m.id))
        .unwrap_or_default();
    if setup.config.model == "auto" && !setup.config.show_models() {
        println!("model: auto (resolved: {}{newest})", req.spec.model);
    } else {
        println!(
            "model: {} -> {}{}",
            setup.config.model,
            req.spec.model,
            if req.spec.family.is_some() {
                format!(" (family, the CLI takes its newest model{newest})")
            } else {
                " (pinned)".to_string()
            }
        );
    }
    println!(
        "{} [{}]",
        setup
            .compaction_for(&req.spec.backend, &req.spec.model)
            .describe(),
        req.spec.model
    );
    for agent in agents::list(&ws)? {
        if let Some(c) = &agent.compaction {
            println!(
                "compaction override: agent {} = {c} (agent frontmatter)",
                agent.name
            );
        }
    }
    let g = &setup.config.guard;
    println!(
        "guard: budget ${} turns {} wall {} min repeat {} (0 = off)",
        g.max_budget_usd_per_call,
        g.max_turns_per_call,
        g.max_wall_minutes_per_call,
        g.repeat_tool_limit
    );
    println!(
        "catalogue: {}",
        catalogue::url(&setup.config.models.catalogue_url)
    );
    println!("allow: {}", req.spec.allow.join(" "));
    println!(
        "{}",
        prism_core::sandbox::doctor_line(
            &setup.config.sandbox,
            &prism_core::sandbox::effective(&setup.config.sandbox, &prism_core::sandbox::detect()),
        )
    );
    {
        let mode = prism_core::sandbox::gate_mode(&setup.config.sandbox);
        let (line, red) = prism_core::sandbox::gates_doctor_line(&setup.config.sandbox, &mode);
        if red && std::io::IsTerminal::is_terminal(&std::io::stdout()) {
            println!("\x1b[31m{line}\x1b[0m");
        } else {
            println!("{line}");
        }
    }
    for line in backend.doctor(&req) {
        println!("{line}");
    }
    fingerprint::ensure(backend.as_ref(), &setup.models, &probe_tools(&setup));
    if let Some(r) = fingerprint::read().last() {
        println!(
            "fingerprint: {} input tokens per probe call on {} ({} {})",
            r.input_total, r.model, r.label, r.cli_version
        );
    }
    if let Some(w) = temp_warning(setup.config.temp.warn_mb) {
        println!("{w}");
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
    // Ctrl+C or a termination signal stops the call and removes its temp folder.
    prism_core::stop::install();
    let ws = workspace()?;
    let setup = load_setup(&ws)?;
    let model = prism_core::autoroute::checked_chat_setting(&setup.config, model.as_deref())?;
    let req = setup.turn(
        &ws,
        prompt,
        Overrides {
            model: Some(&model),
            resume: resume.as_deref(),
            ..Overrides::default()
        },
    );
    // The model brings its backend: a model of your own (`[models.<name>]`) may run on pi.
    let backend = setup.backend(Some(&req.spec.backend))?;
    fingerprint::ensure(backend.as_ref(), &setup.models, &probe_tools(&setup));
    backend::preflight(backend.as_ref(), &req.spec)?;
    let outcome = dispatch::run_with_mcp(&ws, &setup, backend.as_ref(), &req, print_event)?;
    if let Some(done) = &outcome.done {
        println!("{}", summary(done));
    }
    if let Some(rule) = outcome.guard_tripped {
        bail!("guard tripped: {rule}");
    }
    match outcome.error {
        Some(e) => bail!(e),
        None => Ok(()),
    }
}

pub(crate) fn summary(done: &Done) -> String {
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

/// The line a text or tool-use event shows.
pub(crate) fn render_event(event: &Event) -> Option<String> {
    match event {
        Event::Text { text } => Some(text.clone()),
        Event::ToolUse { name, input, .. } => {
            let args: String = input.to_string().chars().take(NOTICE_CHARS).collect();
            Some(format!("[{name}] {args}"))
        }
        Event::GuardTripped { message, .. } => Some(format!("guard tripped: {message}")),
        Event::SandboxUnavailable { why } => Some(prism_core::sandbox::unavailable_text(why)),
        Event::Compacted {
            pre_tokens,
            post_tokens,
            duration_ms,
            ..
        } => Some(format!(
            "[compacted] {pre_tokens} -> {post_tokens} tokens in {duration_ms} ms"
        )),
        _ => None,
    }
}

fn print_event(event: &Event) {
    if let Some(line) = render_event(event) {
        println!("{line}");
    }
}

/// What the chat's threads tell its main loop.
enum Msg {
    Line(String),
    SizeLimit(String, String),
    Eof,
    /// The agent asked for these MCP servers and ended its turn.
    Mcp(Vec<String>),
    /// The backend refused this model for free (unknown or unavailable).
    Rejected(String),
    /// These workspace items changed on disk (`--watch`).
    Watch(Vec<Item>),
    /// A turn finished (topics only): its session, the context it ended with and the files it
    /// touched, and what the agent said in text.
    Turn(String, u64, Vec<String>, String),
}

/// A running session plus the thread printing its events.
struct Live {
    control: session::SessionControl,
    printer: std::thread::JoinHandle<()>,
}

/// The id of the session so far, shared with the printer thread.
type SessionId = Arc<Mutex<String>>;

/// The chat session and everything needed to restart it with new settings.
struct Chat {
    limits: prism_core::guard::TurnLimits,
    ws: Workspace,
    rl: Reloadable,
    tx: Sender<Msg>,
    sid: SessionId,
    live: Option<Live>,
    enabled: Vec<String>,
    /// `--model`, or the model a fallback chose.
    model_override: Option<String>,
    /// The effort the person chose (`/effort`); `None`: the setting's.
    effort_override: Option<String>,
    /// The session id given with `--resume`.
    resume: Option<String>,
    /// A turn of this session has completed (so `--resume` has something to resume).
    succeeded: Arc<AtomicBool>,
    model: String,
    family: Option<String>,
    tools: Vec<String>,
    last_prompt: String,
    /// A fallback model was already tried for the last message.
    retried: bool,
    hints_seen: Arc<Mutex<HashSet<String>>>,
    /// `[topics] enabled`: the chat's index and the offer in front of it.
    topics: Option<Topics>,
    /// The backend the running session is on (empty before the first start).
    backend: String,
    /// The mode the person chose (`/ask`, `/code`, `/plan`), kept under [`LINE_CHAT`]; `None`:
    /// never chosen, the chat runs as it always did.
    mode: Option<ChatMode>,
    /// The Code turn running now; the printer ends it.
    code: CodeSlot,
    /// Gate files a Code turn changed, until the person answers.
    gates: Arc<Mutex<Option<GateCopy>>>,
    /// Files attached to the next message (`/attach`, a pasted path).
    files: Vec<crate::attach::Draft>,
    /// The model Auto switched the chat to (`None`: the one the settings give).
    auto_model: Option<String>,
    /// Auto asked whether to switch for this message; S or K answers.
    switch_card: Option<(prism_core::autoroute::Offer, String)>,
    /// Set when the session started anew without the conversation (another model, or a session
    /// that is gone): the next message is handed the topic's earlier messages (`true`: the
    /// conversation was on another model).
    earlier: Option<bool>,
    /// The workspace context the session was last given: a resumed one gets it again only
    /// when it differs (empty: not known, so it is sent).
    context: String,
}

type CodeSlot = Arc<Mutex<Option<CodeTurn>>>;

/// The line-mode chat's key for its mode and checkpoints.
const LINE_CHAT: &str = "line";

fn say(ws: &Workspace, key: &str, vars: &[(&str, &str)]) {
    println!("{}", prism_core::templates::message(Some(ws), key, vars));
}

impl Chat {
    /// Start (or restart) the session with the current settings.
    fn start(&mut self) -> Result<()> {
        let setup = &self.rl.setup;
        let id = self.sid.lock().unwrap().clone();
        let resume = if self.succeeded.load(Ordering::SeqCst) && !id.is_empty() {
            Some(id)
        } else {
            self.resume.clone()
        };
        let mut req = match &self.mode {
            // A chosen mode runs on its profile.
            Some(m) => {
                setup
                    .chat_session(
                        &self.ws,
                        m.mode.kind(),
                        self.picked(),
                        resume.as_deref(),
                        &self.enabled,
                    )?
                    .1
            }
            None => setup.session(
                &self.ws,
                Overrides {
                    model: Some(&prism_core::autoroute::checked_chat_setting(
                        &setup.config,
                        self.picked(),
                    )?),
                    resume: resume.as_deref(),
                    enabled_mcp: &self.enabled,
                    ..Overrides::default()
                },
            ),
        };
        if let Some(e) = &self.effort_override {
            req.spec.effort = e.clone();
        }
        // The wall between chats is the sandbox's: other chats' topic folders are hidden from the
        // agent (and from its Read tool) unless imported.
        if let Some(t) = &self.topics {
            hide_other_chats(&mut req.spec, &self.ws, t, setup.config.sandbox.enabled);
        }
        // A conversation can't move to another backend (Claude's session ids mean nothing to
        // pi): the new model starts fresh, and says so.
        let switched = req.spec.resume.is_some()
            && !self.backend.is_empty()
            && self.backend != req.spec.backend;
        if switched {
            req.spec.resume = None;
            println!(
                "{}",
                prism_core::templates::message(
                    Some(&self.ws),
                    "model_switch_fresh",
                    &[("from", &self.model), ("to", &req.spec.model)]
                )
            );
        }
        // The model brings its backend: a model of your own (`[models.<name>]`) may run on pi.
        let backend = setup.backend(Some(&req.spec.backend))?;
        // A session the backend cannot continue (it is gone) starts anew as well.
        if switched || backend::drop_unresumable(backend.as_ref(), &mut req.spec) {
            self.succeeded.store(false, Ordering::SeqCst);
            *self.sid.lock().unwrap() = String::new();
            // The new session is handed the topic's latest messages with the next message.
            self.earlier = Some(switched);
        }
        if self.backend.is_empty() {
            fingerprint::ensure(backend.as_ref(), &setup.models, &probe_tools(setup));
        }
        backend::preflight(backend.as_ref(), &req.spec)?;
        self.backend = req.spec.backend.clone();
        self.model = req.spec.model.clone();
        self.family = req.spec.family.clone();
        self.tools = req.spec.tools.clone();
        req.spec.meta.limits = self.limits.clone();
        req.spec.meta.context_changed =
            req.spec.resume.is_some() && req.spec.meta.first_input != self.context;
        self.context.clone_from(&req.spec.meta.first_input);
        let (control, events) = session::start(&backend, &req)?.into_parts();
        let printer = Printer {
            ws: self.ws.clone(),
            config: setup.config.clone(),
            model: self.model.clone(),
            tx: self.tx.clone(),
            sid: self.sid.clone(),
            succeeded: self.succeeded.clone(),
            hints_seen: self.hints_seen.clone(),
            topics: self.topics.is_some(),
            code: self.code.clone(),
            gates: self.gates.clone(),
        };
        let printer = std::thread::spawn(move || printer.run(events));
        self.live = Some(Live { control, printer });
        Ok(())
    }

    /// Send one message: the extensions may edit it, and what the user forced (`/skill:` ...)
    /// goes in front. Model and tools of a running session cannot change; only the prompt is.
    fn send_message(&mut self, line: &str, forced: &mut Vec<String>) -> Result<()> {
        // On Auto the router may ask first; the message waits for the answer.
        if self.auto_hold(line)? {
            return Ok(());
        }
        self.deliver(line, forced)
    }

    /// The topic's latest messages for a session that starts without them, sized to the model
    /// (see [`prism_core::chatops::earlier_messages`]).
    fn earlier_messages(&self, switched: bool) -> Option<String> {
        let t = self.topics.as_ref()?;
        let config = &self.rl.setup.config;
        let setting = prism_core::autoroute::chat_setting(config, self.picked());
        prism_core::chatops::earlier_messages(
            &self.ws,
            &t.index.chat,
            &t.index.current,
            prism_core::settings::model_window(config, &setting),
            switched,
        )
    }

    /// The model the chat runs on by hand: the one chosen, else the one Auto switched to.
    fn picked(&self) -> Option<&str> {
        self.model_override
            .as_deref()
            .or(self.auto_model.as_deref())
    }

    /// On Auto, ask the router which size fits the message (what the terminal window and the
    /// other apps do): switch without asking when nothing is carried yet, ask when something is,
    /// or stay. True: a question is up and the message waits for S or K.
    fn auto_hold(&mut self, text: &str) -> Result<bool> {
        use prism_core::autoroute::{self, Decision};
        let cfg = self.rl.setup.config.clone();
        if !autoroute::is_auto(&cfg, self.model_override.as_deref())
            || cfg.chat.router.trim() == "off"
            || self.live.as_ref().is_some_and(|l| l.control.is_busy())
            || self.mode.as_ref().map(|m| m.mode) == Some(Mode::Plan)
        {
            return Ok(false);
        }
        let topic = self.topics.as_ref().map(|t| t.index.current().clone());
        let recent = topic
            .as_ref()
            .map(|t| autoroute::recent(&t.messages, text))
            .unwrap_or_default();
        let facts = autoroute::Facts {
            model: autoroute::current(&cfg, self.auto_model.as_deref()),
            tokens: topic.as_ref().map_or(0, |t| t.tokens),
            cache_age_secs: topic
                .as_ref()
                .filter(|t| t.last_used > 0)
                .map(|t| topics::now().saturating_sub(t.last_used)),
            ..Default::default()
        };
        match autoroute::route(&self.ws, &cfg, text, &recent, &facts) {
            Some(Decision::Switch(to)) => {
                self.auto_model = Some(to);
                self.restart()?;
                Ok(false)
            }
            Some(Decision::Ask(offer)) => {
                println!("{}", offer.text);
                println!("{}", offer.keys);
                self.switch_card = Some((offer, text.to_string()));
                Ok(true)
            }
            Some(Decision::Stay) | None => Ok(false),
        }
    }

    /// The answer to Auto's question (`s` switch, anything else keeps): the held message goes.
    fn answer_switch(&mut self, switch: bool, forced: &mut Vec<String>) -> Result<()> {
        let Some((offer, text)) = self.switch_card.take() else {
            return Ok(());
        };
        if switch {
            self.auto_model = Some(offer.to.clone());
            self.restart()?;
        }
        println!(
            "{}",
            prism_core::autoroute::answered(Some(&self.ws), &offer, switch)
        );
        self.deliver(&text, forced)
    }

    /// The key the chat's saved files and mode go under.
    fn chat_key(&self) -> String {
        self.topics
            .as_ref()
            .map(|t| t.index.chat.clone())
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| LINE_CHAT.into())
    }

    /// `/effort [level]`: how hard the model thinks, from the next message. The levels are the
    /// ones the chat's model takes (the same list the other apps' picker shows).
    fn effort(&mut self, arg: &str) -> Result<()> {
        let cfg = &self.rl.setup.config;
        let model = prism_core::autoroute::chat_setting(cfg, self.picked());
        let levels = prism_core::settings::read(&self.ws)
            .map(|s| prism_core::settings::effort_levels(&s.config, &model))
            .unwrap_or_default();
        let arg = arg.trim().to_lowercase();
        if arg.is_empty() {
            let now = prism_core::words::effort(
                self.effort_override.as_deref().unwrap_or(&cfg.chat.effort),
            );
            println!(
                "{}",
                if levels.is_empty() {
                    format!("Effort: {now}. This model takes no effort level.")
                } else {
                    format!(
                        "Effort: {now}. Choose with /effort {} or /effort default.",
                        levels.join(", ")
                    )
                }
            );
            return Ok(());
        }
        let level = if arg == "default" { String::new() } else { arg };
        if !level.is_empty() && !levels.contains(&level) {
            println!(
                "error: {}",
                if levels.is_empty() {
                    "this model takes no effort level".to_string()
                } else {
                    format!("effort is one of {} or default", levels.join(", "))
                }
            );
            return Ok(());
        }
        if self.live.as_ref().is_some_and(|l| l.control.is_busy()) {
            println!("error: wait until the answer is finished, then change the effort");
            return Ok(());
        }
        self.effort_override = Some(level.clone());
        if self.live.is_some() {
            self.restart()?;
        }
        println!(
            "Effort: {} from your next message.",
            prism_core::words::effort(&level)
        );
        Ok(())
    }

    /// `/attach PATH`: start saving the file for the next message.
    fn attach(&mut self, arg: &str) {
        let base = std::env::current_dir().unwrap_or_else(|_| self.ws.root.clone());
        match crate::attach::existing_file(arg, &base) {
            Some(path) => self.attach_path(path),
            None if arg.trim().is_empty() => println!(
                "give the file after /attach (Tab completes the path): PDF, Office, pictures and text, up to 20 MB each"
            ),
            None => println!("error: {} is not a file I can read", arg.trim()),
        }
    }

    fn attach_path(&mut self, path: std::path::PathBuf) {
        let target = crate::attach::Target::Local(self.ws.clone());
        let name = path
            .file_name()
            .map_or(String::new(), |n| n.to_string_lossy().into_owned());
        self.files.push(crate::attach::Draft::start(target, path));
        println!("attaching {name}: it goes with your next message (an empty line sends it alone; /detach takes it off)");
    }

    /// `/detach [number]`.
    fn detach(&mut self, arg: &str) {
        let n = self.files.len();
        let at = match arg.trim() {
            _ if n == 0 => return println!("no file is attached"),
            "" => n,
            a => match a.parse::<usize>() {
                Ok(i) if (1..=n).contains(&i) => i,
                _ => return println!("error: choose 1 to {n}"),
            },
        };
        let gone = self.files.remove(at - 1);
        println!("took {} off", gone.name());
    }

    /// The message with the attached files named in front of it (they join this chat's library
    /// first). Waits for the files to be saved and converted, saying how far it is. `None`: a
    /// file failed, nothing was sent, and the files stay so one can be taken off.
    fn with_files(&mut self, line: &str) -> Option<String> {
        if self.files.is_empty() {
            return Some(line.to_string());
        }
        let mut last = String::new();
        loop {
            let mut busy = false;
            let mut chips = Vec::new();
            for d in self.files.iter_mut() {
                if d.failed() {
                    println!("{}", d.chip(false));
                    println!("{}", prism_core::attachments::words("attach_fix"));
                    return None;
                }
                busy |= d.busy();
                chips.push(d.chip(false));
            }
            let now = chips.join("\n");
            if now != last && busy {
                println!("{now}");
                last = now;
            }
            if !busy {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let drafts = std::mem::take(&mut self.files);
        let names: Vec<String> = drafts.iter().map(crate::attach::Draft::name).collect();
        let paths: Vec<String> = drafts
            .into_iter()
            .filter_map(crate::attach::Draft::into_path)
            .collect();
        match crate::attach::claim_all(&self.ws, &self.chat_key(), &paths) {
            Ok(claimed) => {
                println!("[attached {}]", names.join(", "));
                Some(modes::with_attachments(Some(&self.ws), &claimed, line))
            }
            Err(e) => {
                println!("error: {e:#}");
                None
            }
        }
    }

    /// One turn's message, as it is: the extensions may edit it, `forced` goes in front.
    fn deliver(&mut self, line: &str, forced: &mut Vec<String>) -> Result<()> {
        let mut turn = Turn {
            prompt: line.to_string(),
            model: self.model.clone(),
            tools: self.tools.clone(),
        };
        self.rl.setup.ext.fire_before_turn(&mut turn);
        if let Some(switched) = self.earlier.take() {
            if let Some(earlier) = self.earlier_messages(switched) {
                forced.insert(0, earlier);
            }
        }
        if !forced.is_empty() {
            forced.push(std::mem::take(&mut turn.prompt));
            turn.prompt = std::mem::take(forced).join("\n\n");
        }
        self.retried = false;
        self.last_prompt = turn.prompt.clone();
        match self.mode.as_ref().map(|m| m.mode) {
            Some(Mode::Plan) => return self.plan_message(&turn.prompt),
            Some(Mode::Code) => self.begin_code_turn(),
            _ => {}
        }
        if self.control()?.send(&turn.prompt)? == session::Delivery::Queued {
            println!("[queued]");
        }
        Ok(())
    }

    /// Before a Code turn (unless one is running): a checkpoint and a copy of the gate files.
    fn begin_code_turn(&mut self) {
        let mut slot = self.code.lock().unwrap();
        if slot.is_some() {
            return;
        }
        let Some(mode) = self.mode.as_mut() else {
            return;
        };
        let (turn, note) = CodeTurn::begin(&self.ws, LINE_CHAT, mode);
        if let Some(n) = note {
            println!("{n}");
        }
        *slot = Some(turn);
    }

    /// A message in Plan mode: the planner's interview, on the chat's plan.
    fn plan_message(&mut self, text: &str) -> Result<()> {
        let Some(mode) = self.mode.as_mut() else {
            return Ok(());
        };
        let kind = mode.plan_kind(&self.ws);
        let reply = prism_core::plan::chat_message(
            &self.ws,
            mode.plan.as_deref(),
            kind,
            text,
            self.model_override.as_deref(),
            &mut |_| {},
        );
        match reply {
            Ok(r) => {
                mode.planned(&self.ws, LINE_CHAT, &r);
                println!("{}", r.text);
                if let Some(e) = &r.error {
                    println!("error: {e}");
                }
            }
            Err(e) => println!("error: {e:#}"),
        }
        Ok(())
    }

    /// `/ask`, `/code`, `/plan`: switch, keep it, and restart the session on the new profile
    /// when its tools change.
    fn switch_mode(&mut self, word: &str) -> Result<()> {
        let before = self.mode.as_ref().map(|m| m.mode.kind());
        let mut mode = self.mode.clone().unwrap_or_default();
        match modes::switch(&self.ws, LINE_CHAT, &mut mode, word) {
            Ok(note) => {
                let after = Some(mode.mode.kind());
                self.mode = Some(mode);
                say(&self.ws, note, &[]);
                if before != after {
                    self.restart()?;
                }
            }
            Err(key) => say(&self.ws, key, &[]),
        }
        Ok(())
    }

    /// `/undo [turn]`.
    fn undo(&mut self, turn: Option<&str>) {
        if self.code.lock().unwrap().is_some() {
            return say(&self.ws, "undo_wait", &[]);
        }
        println!("{}", modes::undo_turn(&self.ws, LINE_CHAT, turn).0);
    }

    /// Do what topics asked: show its lines, change thread, keep text for the next message, send.
    fn apply(&mut self, reply: topics::Reply, forced: &mut Vec<String>) -> Result<()> {
        for l in reply.quiet.iter().chain(&reply.say).chain(&reply.ask) {
            println!("{l}");
        }
        match reply.switch {
            Some(topics::Switch::Fresh) => self.switch_to(None)?,
            Some(topics::Switch::Resume(s)) => self.switch_to(Some(s))?,
            None => {}
        }
        if reply.restart {
            println!("restarting the session so the agent can read the topics you imported: it resumes, which costs one uncached turn");
            self.restart()?;
        }
        if let Some(text) = reply.attach {
            forced.push(text);
        }
        if let Some(text) = reply.send {
            self.send_message(&text, forced)?;
        }
        Ok(())
    }

    /// End this thread's session and start another: a new one, or `session` resumed.
    fn switch_to(&mut self, session: Option<String>) -> Result<()> {
        if let Some(live) = self.live.take() {
            live.control.close();
            let _ = live.printer.join();
        }
        self.succeeded.store(false, Ordering::SeqCst);
        *self.sid.lock().unwrap() = String::new();
        self.resume = session;
        self.context.clear();
        self.start()
    }

    /// End the running session and start a new one that resumes it.
    fn restart(&mut self) -> Result<()> {
        if let Some(live) = self.live.take() {
            live.control.close();
            let _ = live.printer.join();
        }
        self.start()
    }

    fn control(&self) -> Result<&session::SessionControl> {
        Ok(&self.live.as_ref().context("no session")?.control)
    }

    /// Re-read `items`, say what changed, and restart the session when it must.
    fn reload(&mut self, items: &[Item], watched: bool) -> Result<()> {
        let report = self.rl.reload(items)?;
        let how = if watched { "files changed: " } else { "" };
        if items.contains(&Item::Extensions) {
            println!(
                "{how}reloaded {}",
                prism_core::text::plural(
                    self.rl.setup.ext.list().len(),
                    "extension file",
                    "extension files"
                )
            );
        }
        for c in &report.changes {
            println!("{how}reloaded {}: {}", c.item.name(), c.summary);
        }
        for w in &report.warnings {
            println!("warning: {w}");
        }
        if report.changes.is_empty() {
            println!("{how}nothing changed");
        }
        if report.restart {
            println!(
                "restarting the session ({} changed): it resumes with the new settings, which costs one uncached turn",
                report.reasons.join(", ")
            );
            self.restart()?;
        }
        Ok(())
    }

    /// The backend refused `model`: mark it, then retry once with the fallback when the setting
    /// was a family.
    fn rejected(&mut self, model: &str) -> Result<()> {
        catalogue::mark(model, false);
        let provider = self
            .rl
            .setup
            .backend(Some(&self.backend))?
            .provider()
            .map(str::to_string);
        let next = match (&self.family, &provider, self.retried) {
            (Some(family), Some(p), false) => self.rl.setup.models.fallback(p, model, family),
            _ => None,
        };
        let Some(next) = next else {
            println!(
                "error: model {model} was refused and no substitute is chosen (it is pinned, or no other model is available); change it in prism.toml"
            );
            return Ok(());
        };
        println!(
            "model {model} is not available to this account; retrying once with {}",
            next.id
        );
        self.retried = true;
        self.model_override = Some(next.id);
        self.restart()?;
        let prompt = self.last_prompt.clone();
        self.control()?.send(&prompt)?;
        Ok(())
    }
}

/// Hide `t.hide_paths()` from the session being started: the sandbox mounts them empty (bwrap,
/// seatbelt, Claude's `denyRead`) and the Read tool is denied by rule.
fn hide_other_chats(
    spec: &mut prism_core::backend::CallSpec,
    ws: &Workspace,
    t: &Topics,
    sandbox_on: bool,
) {
    for p in t.hide_paths() {
        let rel = p.strip_prefix(&ws.root).unwrap_or(&p).display().to_string();
        let rel = rel.replace('\\', "/");
        spec.hide.push(p.display().to_string());
        spec.deny.push(format!("Read(./{rel})"));
        spec.deny.push(format!("Read(./{rel}/**)"));
    }
    if !spec.hide.is_empty() && !sandbox_on {
        println!("warning: [sandbox] is off, so the wall between chats only stops the Read tool");
    }
}

/// Prints a session's events, learns model availability and shows advisor hints.
struct Printer {
    ws: Workspace,
    config: Config,
    model: String,
    tx: Sender<Msg>,
    sid: SessionId,
    succeeded: Arc<AtomicBool>,
    hints_seen: Arc<Mutex<HashSet<String>>>,
    topics: bool,
    code: CodeSlot,
    gates: Arc<Mutex<Option<GateCopy>>>,
}

impl Printer {
    /// After a Code turn: what it changed, and a question when it changed gate files.
    fn end_code_turn(&self) {
        let Some(turn) = self.code.lock().unwrap().take() else {
            return;
        };
        let end = turn.end(&self.ws, LINE_CHAT);
        if let Some(warning) = end.warning {
            println!("{warning}");
        }
        if let Some((_, files)) = end.checkpoint.as_ref().filter(|(_, f)| !f.is_empty()) {
            let n = files.len().to_string();
            say(
                &self.ws,
                "code_turn_changed",
                &[("n", &n), ("files", &files.join(", "))],
            );
        }
        if !end.gates_changed.is_empty() {
            let files = end.gates_changed.join(", ");
            say(&self.ws, "gates_changed_chat", &[("files", &files)]);
            say(&self.ws, "gates_line", &[]);
            *self.gates.lock().unwrap() = Some(end.gates);
        }
    }

    fn run(self, events: std::sync::mpsc::Receiver<Event>) {
        let models = prism_core::models::Models::new(&self.config);
        let mut files: Vec<String> = Vec::new();
        let mut context = 0;
        let mut said = String::new();
        for event in events {
            if let Some(turn) = self.code.lock().unwrap().as_mut() {
                turn.observe(&event);
            }
            if self.topics {
                match &event {
                    Event::ToolUse { input, .. } => files.extend(
                        ["file_path", "path"]
                            .iter()
                            .filter_map(|k| input.get(*k)?.as_str().map(String::from)),
                    ),
                    Event::Text { text } => {
                        said.push_str(text);
                        said.push('\n');
                    }
                    Event::Usage(u) => {
                        context = u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens
                    }
                    Event::Done(d) => {
                        let u = &d.usage;
                        let total = u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens;
                        let _ = self.tx.send(Msg::Turn(
                            d.session_id.clone(),
                            if context > 0 { context } else { total },
                            std::mem::take(&mut files),
                            std::mem::take(&mut said),
                        ));
                        context = 0;
                    }
                    _ => {}
                }
            }
            match &event {
                Event::Init { session_id, .. } => *self.sid.lock().unwrap() = session_id.clone(),
                Event::GuardTripped { rule, message } if prism_core::guard::size_limit(rule) => {
                    let sid = self.sid.lock().unwrap().clone();
                    self.succeeded.store(!sid.is_empty(), Ordering::SeqCst);
                    self.end_code_turn();
                    if self.topics {
                        let _ = self.tx.send(Msg::Turn(
                            sid,
                            context,
                            std::mem::take(&mut files),
                            std::mem::take(&mut said),
                        ));
                        context = 0;
                    }
                    let _ = self.tx.send(Msg::SizeLimit(rule.clone(), message.clone()));
                }
                Event::Done(d) if d.model_rejected => {
                    *self.sid.lock().unwrap() = d.session_id.clone();
                    let _ = self.tx.send(Msg::Rejected(self.model.clone()));
                }
                Event::Done(d) => {
                    *self.sid.lock().unwrap() = d.session_id.clone();
                    self.succeeded.store(true, Ordering::SeqCst);
                    self.end_code_turn();
                    if catalogue::availability(&self.model) != Some(true) {
                        catalogue::mark(&self.model, true);
                    }
                    println!("{}", summary(d));
                    self.hints(&models);
                    let asked = context::take_mcp_requests(&self.ws, &d.session_id);
                    if !asked.is_empty() {
                        let _ = self.tx.send(Msg::Mcp(asked));
                    }
                }
                Event::Error { message } => println!("error: {message}"),
                other => print_event(other),
            }
        }
    }

    /// Show each advisor hint once per chat session.
    fn hints(&self, models: &prism_core::models::Models) {
        let Ok(hints) = advisor::advise(&self.ws, &self.config, models, None) else {
            return;
        };
        let mut seen = self.hints_seen.lock().unwrap();
        for h in hints {
            if seen.insert(h.key()) {
                println!("{}", h.line());
            }
        }
    }
}

/// A line-mode chat: type while the agent works; lines sent mid-turn are queued.
/// `/remember <fact>` saves a memory without sending it, `/interrupt` aborts the running turn,
/// `/skill:NAME`, `/rules:FILE`, `/design:NAME` and `/memory` put that item into the next message,
/// `/mcp:NAME` attaches an MCP server (the session restarts and resumes),
/// `/reload [item|all]` re-reads workspace files (restarting with resume when the session must),
/// `--watch` does the same when files change, `/quit` (or end of input) finishes and exits.
pub fn chat_detached(model: Option<String>) -> Result<()> {
    let id = crate::sessions::start(model.as_deref())?;
    eprintln!("session {id} (the holder keeps running when you detach; `prism session stop {id}` ends it)");
    crate::sessions::attach(&id, 0, false)
}

pub fn chat(resume: Option<String>, model: Option<String>, watch: bool) -> Result<()> {
    let ws = workspace()?;
    context::expose_binary_on_path()?;
    let rl = Reloadable::load(&ws)?;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut chat = Chat {
        limits: Default::default(),
        ws: ws.clone(),
        rl,
        tx: tx.clone(),
        sid: Arc::new(Mutex::new(resume.clone().unwrap_or_default())),
        live: None,
        enabled: Vec::new(),
        model_override: model,
        effort_override: None,
        resume,
        succeeded: Arc::new(AtomicBool::new(false)),
        model: String::new(),
        family: None,
        tools: Vec::new(),
        last_prompt: String::new(),
        retried: false,
        hints_seen: Arc::new(Mutex::new(HashSet::new())),
        topics: None,
        backend: String::new(),
        mode: modes::kept_mode(&ws, LINE_CHAT),
        code: Arc::new(Mutex::new(None)),
        gates: Arc::new(Mutex::new(None)),
        files: Vec::new(),
        auto_model: None,
        switch_card: None,
        earlier: None,
        context: String::new(),
    };
    if chat.rl.setup.config.topics.enabled {
        chat.topics = Some(Topics::open(
            &ws,
            &chat.rl.setup.config.topics,
            &chat.rl.setup.config.backend,
            chat.resume.as_deref(),
        )?);
    }
    chat.start()?;
    let lines = tx.clone();
    // On a terminal, the line editor (Enter sends, Shift+Enter or Ctrl+J adds a line); otherwise
    // plain lines from stdin.
    let on_terminal = crate::chatinput::interactive();
    let _restore = on_terminal.then_some(crate::chatinput::RestoreOnExit);
    std::thread::spawn(move || {
        if on_terminal {
            let mut reader = crate::chatinput::Reader::new();
            while let Some(text) = reader.read() {
                if lines.send(Msg::Line(text)).is_err() {
                    return;
                }
            }
            let _ = lines.send(Msg::Eof);
            return;
        }
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if lines.send(Msg::Line(line)).is_err() {
                return;
            }
        }
        let _ = lines.send(Msg::Eof);
    });
    if watch {
        let w = prism_core::watch::Watch::spawn(&ws, prism_core::watch::interval());
        let changes = tx.clone();
        std::thread::spawn(move || {
            // The whole watcher moves in: dropping it would stop the polling thread.
            let w = w;
            for items in w.events {
                if changes.send(Msg::Watch(items)).is_err() {
                    return;
                }
            }
        });
    }
    // Items the user forced with /skill:, /rules:, /design:, /memory, for the next message.
    let mut forced: Vec<String> = Vec::new();
    let mut size_asked = None;
    for msg in rx {
        let line = match msg {
            Msg::Eof => break,
            Msg::SizeLimit(rule, message) => {
                let key = if chat.limits.can_extend(&rule) {
                    "guard_line"
                } else {
                    "guard_line_stop"
                };
                size_asked = Some(rule);
                say(&ws, key, &[("reason", &message)]);
                continue;
            }
            Msg::Mcp(names) => {
                add_all(&mut chat.enabled, &names);
                attach_notice(&chat.enabled);
                chat.restart()?;
                chat.control()?
                    .send(&context::mcp_continuation(&chat.ws, &names))?;
                continue;
            }
            Msg::Rejected(model) => {
                chat.rejected(&model)?;
                continue;
            }
            Msg::Watch(items) => {
                chat.reload(&items, true)?;
                continue;
            }
            Msg::Turn(session, tokens, files, said) => {
                if let Some(t) = chat.topics.as_mut() {
                    t.turn_done(&session, tokens, &files, &said, topics::now());
                }
                continue;
            }
            Msg::Line(line) => line,
        };
        let mut line = line.trim().to_string();
        // Gate files a Code turn changed: `keep` keeps them; anything else puts them back first.
        let asked = chat.gates.lock().unwrap().take();
        if let Some(copy) = asked {
            if line == "keep" {
                say(&ws, "gates_kept", &[]);
                continue;
            }
            if let Err(e) = copy.restore(&ws) {
                say(&ws, "undo_failed", &[("why", &format!("{e:#}"))]);
            }
            say(&ws, "gates_put_back", &[]);
            if line == "restore" {
                continue;
            }
        }
        if let Some(rule) = size_asked.take() {
            let resume = line.eq_ignore_ascii_case("continue") && chat.limits.extend(&rule);
            if !resume {
                chat.limits = Default::default();
            }
            let backend = chat.rl.setup.backend(Some(&chat.backend))?;
            let sid = chat.sid.lock().unwrap().clone();
            if !backend.capabilities().resume || !backend.can_continue(&sid, None) {
                // A stateless backend needs the request again to know what to finish.
                chat.succeeded.store(false, Ordering::SeqCst);
                if resume {
                    forced.push(prism_core::templates::message(
                        Some(&ws),
                        "guard_request",
                        &[("request", &chat.last_prompt)],
                    ));
                }
            }
            chat.restart()?;
            if resume {
                let text = prism_core::templates::message(Some(&ws), "guard_resume", &[]);
                if let Some(t) = chat.topics.as_mut() {
                    t.message_here(&text);
                }
                chat.deliver(&text, &mut forced)?;
                continue;
            }
            if line.eq_ignore_ascii_case("stop") || line.eq_ignore_ascii_case("continue") {
                continue;
            }
        }
        // Auto asked whether to switch: S switches, K keeps; anything else keeps and is read as
        // the next message.
        if chat.switch_card.is_some() {
            let switch = line.eq_ignore_ascii_case("s");
            chat.answer_switch(switch, &mut forced)?;
            if switch || line.eq_ignore_ascii_case("k") {
                continue;
            }
        }
        if let Some((mode, arg)) = modes::mode_command(&line) {
            chat.switch_mode(&format!("{} {arg}", mode.word()))?;
            continue;
        }
        if let Some(turn) = modes::undo_command(&line) {
            chat.undo(turn);
            continue;
        }
        if line == "/board" {
            let b = prism_core::board::board(&ws, &|_| false);
            println!("{}", prism_core::board::text(&ws, &b));
            continue;
        }
        // Topics: an answer to the offer or the picker, then the topic commands.
        let mut handled = false;
        while let Some(t) = chat.topics.as_mut() {
            let reply = if t.waiting() {
                t.answer(&line)
            } else if line.starts_with('/') {
                t.command(&line)
            } else {
                None
            };
            let Some(reply) = reply else { break };
            let again = reply.again.clone();
            chat.apply(reply, &mut forced)?;
            match again {
                Some(next) => line = next.trim().to_string(),
                None => {
                    handled = true;
                    break;
                }
            }
        }
        if handled {
            continue;
        }
        let line = line.as_str();
        if line == "/quit" {
            break;
        } else if line == "/interrupt" {
            if let Ok(c) = chat.control() {
                c.interrupt();
                println!("[interrupted]");
            }
        } else if line == "/effort" || line.starts_with("/effort ") {
            chat.effort(line.strip_prefix("/effort").unwrap_or_default())?;
        } else if line == "/attach" || line.starts_with("/attach ") {
            chat.attach(line.strip_prefix("/attach").unwrap_or_default());
        } else if line == "/detach" || line.starts_with("/detach ") {
            chat.detach(line.strip_prefix("/detach").unwrap_or_default());
        } else if let Some(fact) = line.strip_prefix("/remember ") {
            match memory::add(&ws, fact) {
                Ok(()) => println!("remembered"),
                Err(e) => println!("error: {e:#}"),
            }
        } else if line == "/reload" || line.starts_with("/reload ") {
            let arg = line.strip_prefix("/reload").unwrap_or_default();
            match Item::parse_list(arg) {
                Some(items) => chat.reload(&items, false)?,
                None => println!(
                    "error: unknown item {:?}; use all or one of: {}",
                    arg.trim(),
                    Item::ALL.map(Item::name).join(", ")
                ),
            }
        } else if let Some(name) = line.strip_prefix("/mcp:") {
            match context::server_exists(&ws, name) {
                Ok(()) => {
                    add_all(&mut chat.enabled, &[name.to_string()]);
                    attach_notice(&chat.enabled);
                    chat.restart()?;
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
        } else if let Some((name, args)) = extension_command(&chat.rl.setup.ext, line) {
            match chat.rl.setup.ext.run_command(name, args) {
                Ok(text) if text.is_empty() => {}
                Ok(text) => println!("{text}"),
                Err(e) => println!("error: {e:#}"),
            }
        } else if let Some(path) = Some(line).and_then(|l| {
            let base = std::env::current_dir().unwrap_or_default();
            crate::attach::pasted_path(l, &base)
        }) {
            // A file path on a line of its own (pasted or dragged in) is attached.
            chat.attach_path(path);
        } else if !line.is_empty() || !chat.files.is_empty() {
            // Attached files go with this message once they are saved and converted.
            let text = if line.starts_with('/') {
                Some(line.to_string())
            } else {
                chat.with_files(line)
            };
            if let Some(text) = text {
                let text = text.as_str();
                match chat.topics.as_mut() {
                    Some(t) if !text.starts_with('/') => {
                        let reply = t.message(text, topics::now());
                        chat.apply(reply, &mut forced)?;
                    }
                    _ => chat.send_message(text, &mut forced)?,
                }
            }
        }
    }
    if let Some(live) = chat.live.take() {
        live.control.close();
        let _ = live.printer.join();
    }
    Ok(())
}

fn attach_notice(enabled: &[String]) {
    println!(
        "attaching {}: the session restarts, which costs one uncached turn",
        enabled.join(", ")
    );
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
    let ws = workspace()?;
    let text = memory::read(&ws)?;
    if let Some(w) = memory::warning(&ws) {
        eprintln!("warning: {w}");
    }
    if numbered {
        for (i, l) in text.lines().enumerate() {
            println!("{}: {l}", i + 1);
        }
    } else {
        print!("{text}");
    }
    Ok(())
}

/// `prism projects remove <path>` / `--missing`: take projects off Prism's list. Only the list
/// (and the file labels of Prism's own sandbox) changes; no project file is touched.
pub fn projects_remove(path: Option<&str>, missing: bool) -> Result<()> {
    let reg = prism_core::registry::Registry::user();
    if missing {
        let gone = reg.forget_missing()?;
        if gone.is_empty() {
            println!("No project has a missing folder. Nothing was removed.");
        }
        for e in &gone {
            println!(
                "Removed {} from the list ({}). Nothing on disk was touched.",
                e.name(),
                e.path
            );
        }
        return Ok(());
    }
    let path = path.context("give the project's folder, or --missing")?;
    match reg.forget_path(path)? {
        Some(e) => println!(
            "Removed {} from the list ({}). Nothing on disk was touched.",
            e.name(),
            e.path
        ),
        None => bail!("{path} is not in Prism's list of projects"),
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
    println!("it loads once you have read it and run `prism ext trust`");
    Ok(())
}

/// Trust the extension files as they are now; only trusted extensions load.
pub fn ext_trust() -> Result<()> {
    let names = prism_core::trust::trust_extensions(&workspace()?)?;
    if names.is_empty() {
        println!("no extensions to trust");
    }
    for n in names {
        println!("trusted {n}");
    }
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
/// The guard fails closed: any error, an extension that did not load, or an unreadable input
/// denies the call. Claude Code treats a hook that exits non-zero without a decision as allow.
pub fn hook_pre_tool() -> Result<()> {
    let out = pre_tool_answer()
        .unwrap_or_else(|e| ext::hook::deny(&format!("prism: pre_tool hook failed: {e:#}")));
    print!("{out}");
    Ok(())
}

/// SessionStart (compact) hook command: the re-pin context on stdout. Never blocks anything.
pub fn hook_repin() -> Result<()> {
    if let Ok(ws) = Workspace::locate(&std::env::current_dir()?) {
        print!("{}", ext::hook::repin(&ws));
    }
    Ok(())
}

fn pre_tool_answer() -> Result<String> {
    let mut input = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut input)?;
    let ws = Workspace::locate(&std::env::current_dir()?)?;
    let (ext, errors) = Extensions::load(&ws);
    if let Some(e) = errors.first() {
        return Ok(ext::hook::deny(&format!(
            "prism: {e}; every tool call is denied until it is fixed or removed"
        )));
    }
    Ok(ext::hook::pre_tool(&ext, &input))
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

pub fn retro(since: Option<&str>) -> Result<()> {
    let ws = workspace()?;
    let setup = load_setup(&ws)?;
    let path = council::retro(&ws, &setup, since, &mut |l| println!("{l}"))?;
    println!("wrote {}", path.display());
    Ok(())
}

/// The catalogue provider of the configured backend.
fn provider(setup: &Setup) -> Result<&'static str> {
    backend::provider_of(&setup.config, &setup.config.backend).with_context(|| {
        format!(
            "backend {} has no model catalogue provider",
            setup.config.backend
        )
    })
}

/// `prism models list <harness> [--probe [--model <id>]]`: the models one installed harness
/// offers, and one short turn on the model named, else on one picked by its name.
pub fn harness_models(harness: &str, probe: bool, model: Option<&str>) -> Result<()> {
    let ws = workspace()?;
    let choices = prism_core::settings::choices_for(&ws, Some(harness), false)?;
    let all: Vec<_> = choices
        .models
        .into_iter()
        .filter(|m| m.harness == harness && m.value != "auto")
        .collect();
    let rows: Vec<_> = all
        .iter()
        .filter(|m| !m.own || prism_core::discovery::entry(&m.value).is_some())
        .collect();
    for m in &rows {
        println!(
            "{}	{} · {}	{}",
            m.value,
            m.name,
            prism_core::discovery::label(harness),
            m.efforts.join(",")
        );
    }
    if !probe {
        if model.is_some() {
            bail!("--model goes with --probe");
        }
        return Ok(());
    }
    // The model named (its value as listed, its id, or a model of your own on this harness),
    // else the first whose name suggests a small, cheap model.
    let row = match model {
        Some(want) => all
            .iter()
            .find(|m| m.value == want)
            .or_else(|| all.iter().find(|m| m.id == want))
            .with_context(|| {
                format!(
                    "{want} is not a model {harness} offers; the list above shows the ones it does"
                )
            })?,
        None => rows
            .iter()
            .copied()
            .find(|m| {
                ["free", "nano", "mini", "flash", "haiku", "small"]
                    .iter()
                    .any(|word| m.id.contains(word))
            })
            .or(rows.first().copied())
            .context("no models listed")?,
    };
    let named = format!("{} · {}", row.name, prism_core::discovery::label(harness));
    println!("{named}");
    let setup = Setup::from_config(Config::load(&ws)?);
    let spec = setup.spec(
        &ws,
        Overrides {
            model: Some(&row.value),
            tools: Some(&[]),
            ..Default::default()
        },
    );
    let backend = setup.backend(Some(&spec.backend))?;
    let req = TurnRequest {
        spec,
        prompt: prism_core::templates::message(None, "backend_probe", &[]),
    };
    // Only the answer is printed: a failure is said once, below, naming the model tried.
    let result = prism_core::engine::run_turn(backend.as_ref(), &req, |e| {
        if let Event::Text { text } = e {
            println!("{text}");
        }
    });
    let failed = match result {
        Err(e) => Some(format!("{e:#}")),
        Ok(r) => r.error.or(r.guard_tripped).or_else(|| match r.done {
            None => Some("it ended without an answer".into()),
            Some(d) if d.is_error => Some(d.result),
            Some(_) => None,
        }),
    };
    let Some(why) = failed else {
        return Ok(());
    };
    let why = why
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    let hint = if model.is_none() {
        format!(
            " (picked by its name; choose one with --model {})",
            row.value
        )
    } else {
        String::new()
    };
    bail!("{named} did not answer: {why}{hint}")
}

pub fn models_list() -> Result<()> {
    print_model_servers();
    let ws = workspace()?;
    let setup = Setup::load(&ws)?;
    let provider = provider(&setup)?;
    let sites = models::sites(&ws, &setup.config)?;
    let mut families: Vec<(String, Option<catalogue::Model>)> = setup
        .models
        .families(provider)
        .into_iter()
        .map(|(f, m)| (f, Some(m)))
        .collect();
    // Family words used in the config that the catalogue does not know pass through as written.
    for s in &sites {
        let r = setup.models.resolve(provider, &s.setting);
        if let (Some(f), false) = (r.family, r.known) {
            if !families.iter().any(|(n, _)| *n == f) {
                families.push((f, None));
            }
        }
    }
    println!(
        "catalogue: {}",
        catalogue::url(&setup.config.models.catalogue_url)
    );
    for (family, model) in families {
        let Some(m) = model else {
            println!("{family}\t(not in the catalogue; passed to the CLI as written)");
            continue;
        };
        let pinned: Vec<&str> = sites
            .iter()
            .filter(|s| {
                s.setting == m.id
                    || catalogue::family_of(&s.setting).as_deref() == Some(&family)
                        && setup.models.resolve(provider, &s.setting).pinned
            })
            .map(|s| s.place.as_str())
            .collect();
        let price = |p: Option<f64>| p.map_or("-".to_string(), |v| format!("{v}"));
        println!(
            "{family}\t{}\tcontext {}\t$/M in {} out {} cache read {} write {}\tpinned: {}\t{}\t{}",
            m.id,
            m.context,
            price(m.input),
            price(m.output),
            price(m.cache_read),
            price(m.cache_write),
            if pinned.is_empty() {
                "no".to_string()
            } else {
                pinned.join(", ")
            },
            match catalogue::availability(&m.id) {
                Some(true) => "available",
                Some(false) => "unavailable",
                None => "availability unknown",
            },
            setup
                .compaction_for(&setup.config.backend, &m.id)
                .describe()
        );
    }
    let bad = catalogue::unavailable();
    if !bad.is_empty() {
        println!("unavailable: {}", bad.join(", "));
    }
    Ok(())
}

pub fn models_pin(family: &str, role: Option<&str>) -> Result<()> {
    let ws = workspace()?;
    let setup = Setup::load(&ws)?;
    let id = models::pin(&ws, &setup.models, provider(&setup)?, family, role)?;
    match role {
        Some(r) => println!("pinned agent {r} to {id}"),
        None => println!("pinned {family} to {id} in prism.toml"),
    }
    Ok(())
}

pub fn models_unpin(family: Option<&str>, role: Option<&str>) -> Result<()> {
    let ws = workspace()?;
    let setup = Setup::load(&ws)?;
    let done = models::unpin(&ws, &setup.models, provider(&setup)?, family, role)?;
    if done.is_empty() {
        println!("nothing to unpin");
    }
    for d in done {
        println!("unpinned {d}");
    }
    Ok(())
}

pub fn fingerprint_run() -> Result<()> {
    let ws = workspace()?;
    let setup = load_setup(&ws)?;
    let backend = setup.backend(None)?;
    let (r, drift) = fingerprint::run(backend.as_ref(), &setup.models, &probe_tools(&setup))?;
    println!(
        "fingerprint: {} {} sends {} input tokens per call on {}",
        r.label, r.cli_version, r.input_total, r.model
    );
    match drift {
        Some(d) => println!("{}", d.message()),
        None => println!("no earlier version to compare with"),
    }
    Ok(())
}

/// `context`: the breakdown of a session's context window.
pub fn context(
    session: Option<String>,
    profile: Option<prism_core::modes::Kind>,
    json: bool,
) -> Result<()> {
    let ws = workspace()?;
    let setup = load_setup(&ws)?;
    let backend = setup.backend(None)?;
    let b = prism_core::context::breakdown(
        &ws,
        &setup,
        backend.as_ref(),
        &prism_core::context::BreakdownOptions {
            session,
            probe: true,
            profile,
        },
    )?;
    if json {
        println!("{}", serde_json::to_string_pretty(&b)?);
    } else {
        print!("{}", prism_core::breakdown::render(&b));
    }
    Ok(())
}

/// `canary <model>`: find where instructions start to slip as context grows, or with `--accept`
/// write the saved recommendation to prism.toml.
pub fn canary(
    model: &str,
    accept: bool,
    hard: bool,
    budget: f64,
    max: u64,
    tries: usize,
    step: u64,
) -> Result<()> {
    use prism_core::canary as cn;
    let cwd = std::env::current_dir()?;
    let ws = Workspace::find(&cwd).ok();
    let config = match &ws {
        Some(w) => Config::load(w)?,
        None => Config::default(),
    };
    let protocol = cn::Protocol::load(ws.as_ref());
    let models = models::Models::new(&config);
    let setup = Setup {
        system_prompt: protocol.system_prompt(),
        first_input: String::new(),
        agents: vec![],
        ext: Extensions::none(),
        models,
        config,
        gates: Default::default(),
    };
    let backend_name = setup.config.backend.clone();
    // The canary measures one exact model: a family word is taken at its newest model.
    let id = match prism_core::backend::provider_of(&setup.config, &backend_name) {
        Some(p) => setup.models.resolve(p, model).id,
        None => setup.resolve_model(&backend_name, model).id,
    };
    let entry = setup.catalogue_entry(&backend_name, &id);
    let (max, note) = cn::cap_max(max, entry, setup.config.canary.headroom_tokens);
    if let (Some(note), false) = (note, accept) {
        println!("{note}");
    }
    if accept {
        let report = cn::load(&id)?;
        let Some(window) = report.recommended else {
            bail!("the canary result for {id} has no recommended window; nothing to accept");
        };
        let ws = ws.context("--accept writes prism.toml; run it inside a workspace")?;
        let path = ws.config_path();
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let new = prism_core::compaction::set_window(&text, model, window);
        Config::parse(&new).context("the edited prism.toml would not parse; nothing written")?;
        std::fs::write(&path, new)?;
        println!(
            "wrote [compaction.{model}] window = {window} to {}",
            path.display()
        );
        return Ok(());
    }
    let backend = setup.backend(None)?;
    if !backend.capabilities().compaction_window {
        bail!("backend {backend_name} cannot turn auto-compaction off, so a canary run would not be clean");
    }
    let scratch = Workspace::at(catalogue::cache_dir().join("canary").join("ws"));
    std::fs::create_dir_all(&scratch.root)?;
    let mut request = setup.session(
        &scratch,
        Overrides {
            model: Some(&id),
            tools: Some(&[]),
            ..Overrides::default()
        },
    );
    request.spec.compaction = prism_core::compaction::Compaction::Off;
    // The canary's prompt is its own, whatever `[prompt] mode` says.
    request.spec.meta.append_system = None;
    request.spec.allow.clear();
    if hard {
        request.spec.system_prompt = cn::hard_system_prompt(&scratch.root);
        request.spec.meta.first_input = prism_core::templates::text(
            None,
            "claude-code-context",
            &[
                ("context", ""),
                ("cwd", &scratch.root.display().to_string()),
            ],
        )
        .trim()
        .to_owned();
        request.spec.tools = cn::HARD_TOOLS.iter().map(|t| t.to_string()).collect();
        request.spec.allow = cn::HARD_ALLOW.iter().map(|t| t.to_string()).collect();
    }
    let root = ws.as_ref().map_or(cwd.clone(), |w| w.root.clone());
    let corpus = cn::corpus(&[root]);
    println!(
        "filler corpus: {}",
        if corpus == cn::builtin_corpus() {
            "built in"
        } else {
            "the workspace's own files"
        }
    );
    let codename = cn::random_codename();
    let mut prober = cn::SessionProber::new(backend, request, codename, corpus, budget)
        .protocol(protocol.clone());
    if hard {
        // A file adds at most about a quarter of a step.
        let chars = (step as f64 * 3.2 / 4.0).clamp(500.0, 12_000.0);
        prober = prober.hard(chars as usize);
    }
    let params = cn::Params {
        model: id.clone(),
        hard,
        step,
        tries,
        max,
        budget_usd: budget,
    };
    let report = cn::search(&mut prober, &params, &mut |l| eprintln!("{l}"))?;
    print!("{}", cn::summary(&report));
    let saved = cn::save(&report)?;
    println!("saved {}", saved.display());
    if let Some(w) = &ws {
        let mode = if hard { "-hard" } else { "" };
        let name = format!("canary-{id}{mode}-{}.md", report.ts.replace(':', "-"));
        let path = w.runs_dir().join(name);
        std::fs::create_dir_all(w.runs_dir())?;
        std::fs::write(&path, cn::markdown(&report, &protocol))?;
        println!("saved {}", path.display());
    }
    if report.recommended.is_some() {
        println!("to use it: prism canary --accept {model}");
    }
    Ok(())
}

pub fn advise(since: Option<&str>) -> Result<()> {
    let ws = workspace()?;
    let setup = Setup::load(&ws)?;
    let hints = advisor::advise(&ws, &setup.config, &setup.models, since)?;
    if hints.is_empty() {
        println!("no recommendations");
    }
    for h in hints {
        println!("{}", h.line());
    }
    Ok(())
}

pub fn stats(by: GroupBy, since: Option<&str>) -> Result<()> {
    let records = stats::load(&workspace()?, since)?;
    let (rows, total) = stats::aggregate(&records, by);
    println!(
        "{:<24} {:>6} {:>10} {:>10} {:>11} {:>11} {:>10} {:>11}",
        "key", "calls", "input", "output", "cache read", "cache write", "cost usd", "compactions"
    );
    for row in rows.iter().chain([&total]) {
        print_row(row);
    }
    Ok(())
}

/// `prism stats --chat ID --json`: each turn of one chat with its tokens and cost.
pub fn chat_stats(chat: &str) -> Result<()> {
    let ws = workspace()?;
    let turns = stats::chat_turns(&ws, chat)?;
    let (_, total) = stats::aggregate(&turns, GroupBy::Model);
    let row = |ts: &str, model: &str, r: &Row| {
        serde_json::json!({
            "ts": ts, "model": model, "input_tokens": r.input_tokens,
            "cache_read_tokens": r.cache_read_tokens,
            "cache_creation_tokens": r.cache_creation_tokens,
            "output_tokens": r.output_tokens, "cost_usd": r.cost_usd,
        })
    };
    let list: Vec<_> = turns
        .iter()
        .map(|t| {
            row(
                &t.ts,
                &t.model,
                &stats::aggregate(std::slice::from_ref(t), GroupBy::Model).1,
            )
        })
        .collect();
    println!(
        "{}",
        serde_json::json!({"chat": chat, "turns": list, "total": row("", "", &total)})
    );
    Ok(())
}

fn print_row(r: &Row) {
    println!(
        "{:<24} {:>6} {:>10} {:>10} {:>11} {:>11} {:>10.4} {:>11}",
        r.key,
        r.calls,
        r.input_tokens,
        r.output_tokens,
        r.cache_read_tokens,
        r.cache_creation_tokens,
        r.cost_usd,
        r.compactions
    );
}

/// `prism dashboard [--json]`: a summary of every workspace in the user's registry.
pub fn dashboard(json: bool) -> Result<()> {
    use prism_core::dashboard::{self, Context, State};
    let entries = prism_core::registry::Registry::user()
        .load()
        .unwrap_or_else(|e| {
            eprintln!("{e:#}");
            Vec::new()
        });
    let probe = crate::remote::SshProbe;
    let cx = Context {
        remote: Some(&probe),
        ..Context::default()
    };
    let list = dashboard::list_with(&entries, &cx);
    if json {
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(());
    }
    if list.is_empty() {
        println!("no workspaces yet: run `prism init` in a folder, or open one");
        return Ok(());
    }
    for s in &list {
        let word = match (s.state, s.needs_you_reason) {
            (State::NeedsYou, Some(r)) => format!(
                "needs you ({})",
                serde_json::to_value(r)?.as_str().unwrap_or("")
            ),
            (st, _) => serde_json::to_value(st)?
                .as_str()
                .unwrap_or("")
                .replace('_', " "),
        };
        let place = s.host.as_deref().map_or("local".to_string(), |h| {
            prism_core::registry::spec(h, &s.path)
        });
        let detail = s.detail.clone().unwrap_or_default();
        println!(
            "{word:<24} {:<18} {place:<24} {} today  {}  {detail}",
            s.name,
            prism_core::text::usd(s.cost_today_usd),
            s.context_pct
                .map_or("ctx -".to_string(), |p| format!("ctx {p}%")),
        );
    }
    Ok(())
}

/// Read one line from the terminal without showing it (a key is set-only: never echoed).
fn read_secret(prompt: &str) -> Result<String> {
    use crossterm::event::{read, Event, KeyCode, KeyEventKind, KeyModifiers};
    use std::io::Write;
    print!("{prompt}");
    std::io::stdout().flush()?;
    crossterm::terminal::enable_raw_mode()?;
    let mut out = String::new();
    let result = loop {
        match read() {
            Ok(Event::Key(k)) if k.kind != KeyEventKind::Release => match k.code {
                KeyCode::Enter => break Ok(()),
                KeyCode::Backspace => {
                    out.pop();
                }
                KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    break Err(anyhow::anyhow!("cancelled"));
                }
                KeyCode::Char(c) => out.push(c),
                _ => {}
            },
            Ok(_) => {}
            Err(e) => break Err(e.into()),
        }
    };
    let _ = crossterm::terminal::disable_raw_mode();
    println!();
    result.map(|()| out.trim().to_string())
}

fn clear_model_key(asked: bool, answer: &str) -> bool {
    asked && answer.is_empty()
}

/// What `prism setup model` was given.
pub struct ModelArgs {
    pub name: Option<String>,
    pub address: Option<String>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub context_window: Option<u64>,
    pub one_at_a_time: bool,
    pub key_file: Option<String>,
    pub no_test: bool,
    pub remove: bool,
}

/// `prism setup model`: add (or change) a model server of your own in the user settings file, or
/// remove one (`--remove`). Asks for what is missing; tests the server before saving.
pub fn setup_model(a: ModelArgs) -> Result<()> {
    use prism_core::modelserver as ms;
    use std::io::{BufRead, IsTerminal, Write};
    let tty = std::io::stdin().is_terminal();
    let ask = |question: &str, default: Option<&str>| -> Result<String> {
        if !tty {
            return match default {
                Some(d) if !d.is_empty() => Ok(d.to_string()),
                _ => bail!(
                    "{question} is needed: give it as an option (see prism setup model --help)"
                ),
            };
        }
        match default {
            Some(d) => print!("{question} [{d}]: "),
            None => print!("{question}: "),
        }
        std::io::stdout().flush()?;
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        let line = line.trim();
        Ok(if line.is_empty() {
            default.unwrap_or_default().to_string()
        } else {
            line.to_string()
        })
    };
    let name = match a.name {
        Some(n) => n,
        None => ask("Name for the model (letters, digits, - and _)", None)?,
    };
    if a.remove {
        println!("{}", ms::remove(&name)?);
        return Ok(());
    }
    let existing = ms::list().into_iter().find(|r| r.name == name);
    if existing.is_some() {
        println!("{name} is already a model server; its settings are changed.");
    }
    let harnesses = ms::harnesses();
    let harness = match a.harness {
        Some(h) => h,
        None => {
            println!("Harnesses that can take a server of your own (Antigravity can't: it only talks to Google's models):");
            for h in &harnesses {
                println!("  {:<7} {} needs {}", h.key, h.label, h.api);
            }
            ask(
                "Harness",
                Some(existing.as_ref().map_or("claude", |e| e.harness.as_str())),
            )?
        }
    };
    if !a.no_test && harnesses.iter().any(|h| h.key == harness && !h.installed) {
        if let Some(tool) = prism_core::checkup::installer(&harness) {
            bail!(prism_core::templates::message(
                None,
                "setup_model_missing",
                &[
                    ("missing", &tool.missing()),
                    ("name", tool.name),
                    ("url", tool.url)
                ]
            ));
        }
    }
    let address = match a.address {
        Some(x) => x,
        None => ask(
            "Server address",
            existing.as_ref().map(|e| e.address.as_str()),
        )?,
    };
    // The key: a file, $PRISM_MODEL_KEY, or typed (only when asking is possible and wanted).
    let mut asked = false;
    let key = match (&a.key_file, std::env::var("PRISM_MODEL_KEY")) {
        (Some(f), _) => std::fs::read_to_string(f)
            .with_context(|| format!("reading {f}"))?
            .trim()
            .to_string(),
        (None, Ok(k)) => k.trim().to_string(),
        _ if tty && a.model.is_none() => {
            asked = true;
            read_secret(
                "API key (Enter for none; it is saved in a private file and never shown again): ",
            )?
        }
        _ => String::new(),
    };
    let key_opt = (!key.is_empty()).then_some(key.as_str());
    let mut model = a.model.unwrap_or_default();
    let mut window = a.context_window.unwrap_or(0);
    let p = if a.no_test {
        ms::Probe::default()
    } else {
        ms::probe(&harness, &address, &model, key_opt)
    };
    for l in &p.lines {
        println!("{l}");
    }
    if model.is_empty() {
        let default = (p.models.len() == 1).then(|| p.models[0].clone());
        model = ask("Model id", default.as_deref())?;
    }
    if window == 0 {
        window = match p.context_window {
            Some(w) => w,
            None => ask("Context window in tokens", Some("131072"))?
                .parse()
                .context("the context window is a number of tokens")?,
        };
    }
    if !a.no_test {
        let p = if p.messages.is_none() && harness == "claude" {
            let again = ms::probe(&harness, &address, &model, key_opt);
            for l in again.lines.iter().filter(|l| !p.lines.contains(l)) {
                println!("{l}");
            }
            again
        } else {
            p
        };
        if !p.ok {
            bail!("the server did not pass the test (nothing saved). Fix it, or use --no-test to save anyway.");
        }
    }
    let msg = ms::save(
        &ms::Spec {
            name: name.clone(),
            harness,
            address,
            model,
            context_window: window,
            one_at_a_time: a.one_at_a_time || existing.as_ref().is_some_and(|e| e.one_at_a_time),
            clear_key: clear_model_key(asked, &key),
            key,
        },
        existing.is_some(),
    )?;
    println!("{msg}");
    println!("Use it: prism ask --model {name} \"hello\"; it is in the picker and can join the fallback order (prism setup fallback).");
    Ok(())
}

/// The model servers of your own, as `prism models` shows them.
fn print_model_servers() {
    let rows = prism_core::modelserver::list();
    if rows.is_empty() {
        return;
    }
    println!("model servers (your own, from your settings file):");
    for r in rows {
        println!(
            "{}\t{}\tvia {}\tcontext {}\t{}{}{}",
            r.name,
            r.model,
            r.harness,
            if r.context_window > 0 {
                r.context_window.to_string()
            } else {
                "not set".into()
            },
            r.address,
            if r.one_at_a_time {
                "\tone call at a time"
            } else {
                ""
            },
            if r.has_key { "\tkey saved" } else { "" },
        );
    }
}

/// `prism setup harnesses`: show, set or clear `[harnesses] used` in the user's settings file.
pub fn setup_harnesses(list: Option<&str>, clear: bool) -> Result<()> {
    use prism_core::harnessauth;
    let used = if clear {
        Vec::new()
    } else if let Some(l) = list {
        prism_core::fallback::parse_list(l)
    } else {
        let here = Workspace::at(prism_core::userprefs::prefs_dir());
        let cfg = Config::load(&here)?;
        let used = cfg.used_harnesses();
        println!(
            "Harnesses you use: Claude{}",
            used.iter()
                .map(|k| format!(", {}", prism_core::discovery::label(k)))
                .collect::<String>()
        );
        println!(
            "Set them with: prism setup harnesses \"{}\"  (or --clear for Claude only)",
            harnessauth::OTHERS.join(", ")
        );
        return Ok(());
    };
    harnessauth::set_used(&used)?;
    if used.is_empty() {
        println!("Claude only: no other harness is checked.");
    } else {
        println!("Harnesses you use besides Claude: {}", used.join(", "));
    }
    Ok(())
}

/// `prism setup fallback`: show, set or clear `[fallback] order` in the user's settings file;
/// with nothing given on a terminal, list the harnesses found here and ask for the order.
pub fn setup_fallback(order: Option<&str>, clear: bool, show: bool) -> Result<()> {
    use prism_core::fallback;
    let cwd = std::env::current_dir()?;
    let ws = Workspace::find(&cwd).unwrap_or_else(|_| Workspace::at(&cwd));
    // Outside a project only the user's own settings count.
    let setup = match Setup::load(&ws) {
        Ok(s) => s,
        Err(_) => Setup::from_config(Config::load(&ws)?),
    };
    let found = fallback::harnesses(&setup);
    let list = |found: &[fallback::Harness]| {
        for (i, h) in found.iter().enumerate() {
            println!(
                "  {}. {:<8} {} via {}{}",
                i + 1,
                h.key,
                h.model,
                h.harness,
                if h.installed { "" } else { " (not installed)" }
            );
        }
    };
    let current = &setup.config.fallback.order;
    if show {
        println!(
            "Fallback order: {}",
            if current.is_empty() {
                "none (no fallback)".to_string()
            } else {
                current.join(" -> ")
            }
        );
        println!("Harnesses on this computer:");
        list(&found);
        if ws.dir().is_dir() {
            println!("Fallbacks in this project so far: {}", fallback::count(&ws));
        }
        return Ok(());
    }
    let chosen: Vec<String> = if clear {
        Vec::new()
    } else if let Some(o) = order {
        fallback::parse_list(o)
    } else {
        use std::io::{BufRead, IsTerminal, Write};
        if !std::io::stdin().is_terminal() {
            bail!("give the order, e.g. prism setup fallback \"claude, agy, qwen4\", or --clear");
        }
        println!("When a harness is out of tokens or can't be reached, Prism can move to the next one on your list. A chat asks you first; a run follows the list and logs it.");
        println!("Harnesses on this computer:");
        list(&found);
        print!("Type the numbers or names in order (e.g. 1 2 3), or press Enter to skip: ");
        std::io::stdout().flush()?;
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        let picked: Vec<String> = fallback::parse_list(&line)
            .into_iter()
            .map(|w| match w.parse::<usize>() {
                Ok(n) if n >= 1 && n <= found.len() => found[n - 1].key.clone(),
                _ => w,
            })
            .collect();
        if picked.is_empty() {
            println!("Skipped: no fallback list.");
            return Ok(());
        }
        picked
    };
    let known: Vec<&str> = found.iter().map(|h| h.key.as_str()).collect();
    if let Some(bad) = chosen.iter().find(|k| !known.contains(&k.as_str())) {
        bail!(
            "{bad} is not a harness Prism knows; choose from {}",
            known.join(", ")
        );
    }
    fallback::set_order(&chosen)?;
    if chosen.is_empty() {
        println!(
            "No fallback list: a harness that is out of tokens stops the chat or run, as before."
        );
    } else {
        println!("Fallback order: {}", chosen.join(" -> "));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_for_none_clears_the_key_only_when_asked() {
        assert!(clear_model_key(true, ""));
        assert!(!clear_model_key(false, ""));
        assert!(!clear_model_key(true, "new"));
    }

    #[test]
    fn env_pairs_parse() {
        assert_eq!(parse_env("A=b=c").unwrap(), ("A".into(), "b=c".into()));
        assert!(parse_env("nope").is_err());
        assert!(parse_env("=x").is_err());
    }
}
