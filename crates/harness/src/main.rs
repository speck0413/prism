//! `harness` command line.

mod chatinput;
mod commands;
mod flowcmds;
mod readycmds;
mod remote;
mod rpc;
mod sessions;
mod tui;

use anyhow::Result;
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "harness",
    version,
    about = "A lean, workspace-scoped coding harness around the Claude Code CLI"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Create .harness/ in the current directory
    Init,
    /// Do what you ask in one session: your words go to the agent unchanged, the check judges the result
    Run {
        request: String,
        /// Use this model instead of the routing (a family word or a [models.<name>] entry)
        #[arg(long)]
        model: Option<String>,
        /// Testbench authoring: the agent cannot read [ready] blind folders
        #[arg(long)]
        blind: bool,
        /// The audit before an expensive run: the large model, if [route] large names one
        #[arg(long)]
        audit: bool,
        /// Use the large model, if [route] large names one
        #[arg(long)]
        large: bool,
        /// Carry on the last run's session
        #[arg(long = "continue")]
        cont: bool,
        /// Tests that exist may change (writing tests)
        #[arg(long)]
        unfrozen: bool,
        /// A bug: with [ready] enabled, the check is shown failing before the agent starts
        #[arg(long)]
        bug: bool,
    },
    /// Check the repo has what the work needs (facts, a check, a known-good design); asks only for what is missing
    Ready {
        /// A bug: run the check now and show it failing
        #[arg(long)]
        bug: bool,
        /// Testbench work: needs a known-good design and designs to reject
        #[arg(long)]
        testbench: bool,
        /// Ask for what is missing (at most 3 questions) and write the answers into the repo
        #[arg(long)]
        ask: bool,
        #[arg(long)]
        json: bool,
    },
    /// Say which model a run would start on, and why
    Route {
        #[arg(long)]
        blind: bool,
        #[arg(long)]
        large: bool,
        #[arg(long)]
        audit: bool,
    },
    /// The two-sided testbench gate: passes the known-good design, fails every design it must reject
    Gate2,
    /// After a failed run: say what fact it missed; one line goes to the rules file
    Debrief,
    /// A guided start: pick a job, say it in your words, see the prompt, start
    New,
    /// Show the workspace, the Claude call and what it would load
    Doctor,
    /// Print what a role may run without asking: its tools and allow and deny rules (calls nothing)
    Tools {
        /// An agent file's name, e.g. implementer; leave out for a call without a role
        role: Option<String>,
    },
    /// Send one prompt to Claude and stream the answer
    Ask {
        prompt: String,
        /// Continue an earlier session
        #[arg(long)]
        resume: Option<String>,
        /// Override the configured model
        #[arg(long)]
        model: Option<String>,
    },
    /// Live chat: type while the agent works; lines sent mid-turn are queued
    Chat {
        /// Continue an earlier session
        #[arg(long)]
        resume: Option<String>,
        /// Override the configured model
        #[arg(long)]
        model: Option<String>,
        /// Reload workspace files when they change (polls .harness/ every 2 s)
        #[arg(long)]
        watch: bool,
        /// Start a detached session and attach to it (it keeps running when you detach)
        #[arg(long, conflicts_with_all = ["resume", "watch"])]
        detached: bool,
    },
    /// Detached sessions: a live backend session that keeps running without a terminal
    #[command(subcommand)]
    Session(SessionCommand),
    /// Develop on another machine over SSH (system `ssh`, your ~/.ssh/config, no passwords) or tls://HOST:PORT/PATH
    #[command(subcommand)]
    Remote(RemoteCommand),
    /// Speak JSON-RPC on stdin and stdout: the one entry point `remote` uses over ssh
    Rpc,
    /// Serve `harness rpc` over TLS 1.3 for clients that cannot use ssh (private networks only; see docs/REMOTE.md)
    Serve {
        /// ADDRESS:PORT to listen on (a tailnet address such as 100.x.y.z:7443)
        #[arg(long, default_value = harness_core::tls::DEFAULT_LISTEN)]
        listen: String,
        /// Allow listening on every interface (0.0.0.0 or ::)
        #[arg(long)]
        allow_public: bool,
        /// Show a pairing code even when clients are already paired
        #[arg(long)]
        pair: bool,
        /// List the paired clients and exit
        #[arg(long, conflicts_with = "revoke")]
        list_clients: bool,
        /// Revoke a paired client by name and exit
        #[arg(long, value_name = "NAME")]
        revoke: Option<String>,
    },
    /// Print the claude executable the backend would use and its version
    #[command(hide = true)]
    WhichClaude {
        /// Resolve as the workspace at this path would (default: the current directory)
        #[arg(long)]
        workspace: Option<String>,
    },
    /// Run ARGS as this binary and record its exit code in FILE (used by `detach`)
    #[command(hide = true)]
    DetachExec {
        exit_file: String,
        #[arg(last = true, required = true)]
        args: Vec<String>,
    },
    /// Run a harness command detached, output to .harness/runs/remote-<ts>.log (used by `remote run`)
    #[command(hide = true)]
    Detach {
        #[arg(last = true, required = true)]
        args: Vec<String>,
    },
    /// Save a fact to .harness/memory.md (nothing is remembered automatically)
    Remember { fact: String },
    /// Print .harness/memory.md
    Memory {
        /// Prefix each line with its number (for `forget`)
        #[arg(long)]
        numbered: bool,
    },
    /// Remove line N of .harness/memory.md
    Forget { n: usize },
    /// Lazy context: list the items an agent can load, or load one
    #[command(subcommand)]
    Ctx(CtxCommand),
    /// Manage MCP servers in .harness/mcp.json
    #[command(subcommand)]
    Mcp(McpCommand),
    /// Manage subagents in .harness/agents
    #[command(subcommand)]
    Agent(AgentCommand),
    /// Manage skills in .harness/skills
    #[command(subcommand)]
    Skill(SkillCommand),
    /// Manage tasks in .harness/tasks
    #[command(subcommand)]
    Task(TaskCommand),
    /// Run tasks through their workflow
    #[command(subcommand)]
    Flow(FlowCommand),
    /// Manage JavaScript extensions in .harness/extensions
    #[command(subcommand)]
    Ext(ExtCommand),
    /// Serve extension tools over MCP on stdio (started by Claude, not by hand)
    McpServe,
    /// Entry points Claude Code calls (not for hand use)
    #[command(subcommand)]
    Hook(HookCommand),
    /// The kanban board: a column per workflow state, a card per task
    Board {
        /// One JSON document per snapshot
        #[arg(long)]
        json: bool,
        /// Print a new snapshot on every change
        #[arg(long)]
        watch: bool,
    },
    /// Every known workspace, local and remote, one line each: needs you first
    Dashboard {
        /// One JSON array of summaries
        #[arg(long)]
        json: bool,
    },
    /// Have the planner agent split a request into tasks
    Plan {
        request: String,
        /// Force every task's workflow tier instead of letting the planner choose
        /// (default: `[flow] tier` of harness.toml, itself `auto`)
        #[arg(long, value_parser = ["auto", "quick", "standard", "full", "single"])]
        flow: Option<String>,
    },
    /// Lint CSS, HTML and scripts against the UI guide's machine-checkable rules (UI-10, 11, 15, 17, 36, 72, 81)
    UiCheck {
        /// Files or folders (default: ui/src or src, and the .html files in the root)
        paths: Vec<std::path::PathBuf>,
        /// A folder whose files may hold colours (default: any `theme` folder, tokens.* files)
        #[arg(long)]
        theme: Option<std::path::PathBuf>,
        /// Smallest allowed font size in px
        #[arg(long, default_value_t = harness_core::uicheck::DEFAULT_FLOOR)]
        floor: f64,
    },
    /// Print a file of the UI kit (`tokens`, `base`, `shell`, `shots`), `kit DIR` to write the whole kit, or `set-ui web|web-react|egui|none`
    Design {
        #[arg(value_parser = ["tokens", "base", "shell", "shots", "kit", "set-ui"])]
        what: String,
        /// Folder for `kit` (guides, cards, web and egui files, README, NOTICE); the kind for `set-ui`
        dir: Option<std::path::PathBuf>,
        /// Routes `shots` visits, comma separated (default `/`)
        #[arg(long, default_value = "/")]
        paths: String,
        /// Overwrite the files of an existing kit
        #[arg(long)]
        force: bool,
        /// Write a printed file here (folders are created) instead of printing it
        #[arg(long)]
        out: Option<std::path::PathBuf>,
    },
    /// Council retrospective on token use: writes .harness/retros/<date>.md
    Retro {
        /// Only runs on or after this date (YYYY-MM-DD)
        #[arg(long)]
        since: Option<String>,
    },
    /// Models from the catalogue: families, newest model, prices, pins; pin or unpin
    Models {
        #[command(subcommand)]
        command: Option<ModelsCommand>,
    },
    /// Find the context size where a model starts to ignore instructions (costs money; see --budget)
    Canary {
        /// A family word or model id
        model: String,
        /// Stop when the sessions have cost this many USD
        #[arg(long, default_value_t = 3.0)]
        budget: f64,
        /// Largest context to try, in tokens
        #[arg(long, default_value_t = 200_000)]
        max: u64,
        /// Sessions that must all pass at each size
        #[arg(long, default_value_t = 3)]
        tries: usize,
        /// Distance between sizes, in tokens
        #[arg(long, default_value_t = 25_000)]
        step: u64,
        /// Write the saved recommendation to [compaction.<model>] in harness.toml (runs nothing)
        #[arg(long)]
        accept: bool,
        /// Harder: rules arrive mid-conversation, context grows through Read results, with distractors
        #[arg(long)]
        hard: bool,
    },
    /// Probe how many input tokens the CLI sends per call and report drift versus the last version
    Fingerprint,
    /// What fills a session's context window: exact total, measured overhead, estimated split
    Context {
        /// The session to show (default: the latest)
        #[arg(long)]
        session: Option<String>,
        /// Measure the overhead of this call profile: ask, research or build (default: the one the session last used)
        #[arg(long, value_parser = parse_profile)]
        profile: Option<harness_core::modes::Kind>,
        /// Print JSON (stable keys) instead of text
        #[arg(long)]
        json: bool,
    },
    /// Recommendations from the recorded runs (recommend only; nothing is changed)
    Advise {
        /// Only runs on or after this date (YYYY-MM-DD)
        #[arg(long)]
        since: Option<String>,
    },
    /// Aggregate runs/dispatches.jsonl
    Stats {
        #[arg(long, value_enum, default_value = "model")]
        by: By,
        /// Only runs on or after this date (YYYY-MM-DD)
        #[arg(long)]
        since: Option<String>,
    },
}

#[derive(Subcommand)]
enum SessionCommand {
    /// Start a detached session holder and print its id
    Start {
        #[arg(long)]
        model: Option<String>,
        /// The task this session works on: its owner notes go to this session
        #[arg(long)]
        task: Option<String>,
        /// Route each message like a chat does (auto, chat or code); the mode each message
        /// carries wins
        #[arg(long, hide = true)]
        mode: Option<String>,
    },
    /// The holder itself (started by `session start`, not by hand)
    #[command(hide = true)]
    Serve {
        id: String,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        task: Option<u32>,
        #[arg(long, hide = true)]
        mode: Option<String>,
    },
    /// List sessions (id, status, live or stale, heartbeat age, start time)
    List,
    /// Print events after SEQ, then follow; stdin lines are sent; /interrupt /stop /detach
    Attach {
        id: String,
        /// Skip events up to and including this sequence number
        #[arg(long, default_value_t = 0)]
        from: u64,
        /// Machine-readable lines (used by `remote attach`)
        #[arg(long, hide = true)]
        json: bool,
    },
    /// Ask a session to finish its work and stop
    Stop { id: String },
}

#[derive(Subcommand)]
enum RemoteCommand {
    /// Report harness, platform, claude and its sign-in on HOST (HOST:PATH also reads that workspace's claude setting)
    Check { host: String },
    /// Copy this binary to HOST's per-OS install path (asks first); the host's OS and architecture must match this build
    Install {
        host: String,
        /// Do not ask
        #[arg(long)]
        yes: bool,
    },
    /// Run `harness init` in HOST:PATH
    Init { target: String },
    /// Start or reuse a detached session on HOST:PATH and attach to it
    Chat {
        target: String,
        #[arg(long)]
        model: Option<String>,
    },
    /// Reattach to a session (default: the most recent one still running), replaying what was missed
    Attach { target: String, id: Option<String> },
    /// Run a harness command detached on HOST:PATH: remote run HOST:PATH -- flow run --all
    Run {
        target: String,
        #[arg(last = true, required = true)]
        args: Vec<String>,
    },
    /// Print the newest remote run log
    Logs {
        target: String,
        #[arg(long)]
        follow: bool,
    },
    /// Stop a session on HOST:PATH (default: the most recent one that is not stopped)
    Stop { target: String, id: Option<String> },
    /// List the sessions on HOST:PATH
    Sessions { target: String },
    /// Pair with a `harness serve` at HOST:PORT: type the code it shows; pins its certificate
    Pair {
        addr: String,
        /// Name this client goes by on the server (default: this machine's name)
        #[arg(long)]
        name: Option<String>,
    },
}

#[derive(Subcommand)]
enum ModelsCommand {
    /// Write the currently resolved model of a family into harness.toml (or an agent's file)
    Pin {
        family: String,
        /// Pin in this agent's frontmatter instead
        #[arg(long)]
        role: Option<String>,
    },
    /// Revert pinned ids to their family (all, one family, or one agent)
    Unpin {
        family: Option<String>,
        #[arg(long)]
        role: Option<String>,
    },
}

#[derive(Subcommand)]
enum CtxCommand {
    /// Print the manifest: one `- name: description` line per item
    List,
    /// Print an item's content (skill:NAME, rules:FILE, memory, design:NAME); mcp:NAME asks for
    /// that MCP server to be enabled for the session
    Load { name: String },
}

#[derive(Subcommand)]
enum ExtCommand {
    /// Write a commented starter extension that uses every hook
    New { name: String },
    /// Trust the extension files as they are now (only trusted extensions load)
    Trust,
    /// List extensions and what each registered (failing ones are reported)
    List,
    /// Reload the extension files and list them
    Reload,
    /// Print the status-line segments
    Status,
}

#[derive(Subcommand)]
enum HookCommand {
    /// PreToolUse hook: reads Claude's hook JSON on stdin, answers allow or deny
    #[command(name = "pre_tool")]
    PreTool,
    /// SessionStart hook (after compaction): adds the brief's path to the context
    Repin,
}

#[derive(Subcommand)]
enum McpCommand {
    /// Add a stdio server: mcp add NAME [--env K=V]... -- CMD [ARGS]...
    Add {
        name: String,
        #[arg(long = "env", value_name = "K=V")]
        env: Vec<String>,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Add an HTTP server
    AddHttp { name: String, url: String },
    /// List servers
    List,
    /// Remove a server
    Rm { name: String },
}

#[derive(Subcommand)]
enum AgentCommand {
    /// Write a stub agent file
    New {
        name: String,
        #[arg(long)]
        description: String,
        #[arg(long)]
        model: Option<String>,
        /// Comma-separated tool names
        #[arg(long, value_delimiter = ',')]
        tools: Vec<String>,
    },
    /// List agents
    List,
}

#[derive(Subcommand)]
enum TaskCommand {
    /// Add a task in state todo
    Add {
        title: String,
        #[arg(long, default_value = "")]
        body: String,
        #[arg(long, default_value = "standard")]
        workflow: String,
        /// The slice of work this task belongs to (the default review group)
        #[arg(long)]
        milestone: Option<String>,
        /// Tasks with the same name are reviewed together
        #[arg(long)]
        review_group: Option<String>,
        /// none, light or full (default light)
        #[arg(long)]
        review: Option<String>,
        /// The task changes something a user sees: it gets the UI card and the ui check
        #[arg(long)]
        ui: bool,
        /// Model family for auto mode (haiku, sonnet, ...); used by roles whose model is `auto`
        #[arg(long)]
        model: Option<String>,
        /// Tools the task needs, comma-separated (within the role's; fewest wins)
        #[arg(long, value_delimiter = ',')]
        tools: Vec<String>,
        /// Skills inlined into the task's prompt, comma-separated
        #[arg(long, value_delimiter = ',')]
        skills: Vec<String>,
        /// MCP servers attached from the start of the call, comma-separated
        #[arg(long, value_delimiter = ',')]
        mcp: Vec<String>,
    },
    /// List tasks
    List {
        #[arg(long)]
        state: Option<String>,
    },
    /// Print a task file
    Show { id: String },
    /// Move a task to a state
    Move {
        id: String,
        state: String,
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Mark a task done
    Done {
        id: String,
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Delete a task
    Rm { id: String },
    /// Print a task's thread (checks, signals, transitions, owner notes)
    Thread {
        id: String,
        /// Keep printing new entries
        #[arg(long)]
        follow: bool,
        /// Raw JSON lines
        #[arg(long)]
        json: bool,
    },
    /// Add an owner note to a task: sent to a session working on it, else put in its next dispatch
    Note { id: String, text: String },
    /// Approve a task waiting in a human state
    Approve {
        id: String,
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Send a task waiting in a human state back
    Reject {
        id: String,
        #[arg(long)]
        note: String,
    },
}

#[derive(Subcommand)]
enum FlowCommand {
    /// Run one task, or every unfinished task with --all
    Run {
        id: Option<String>,
        #[arg(long, conflicts_with = "id")]
        all: bool,
    },
}

#[derive(Subcommand)]
enum SkillCommand {
    /// Write a stub skill
    New {
        name: String,
        #[arg(long)]
        description: String,
    },
    /// List skills
    List,
}

#[derive(Clone, Copy, ValueEnum)]
enum By {
    Model,
    Agent,
    State,
    Tool,
    Escalation,
}

fn main() -> Result<()> {
    match Cli::parse().command {
        None => tui::run_or_help(|| Ok(Cli::command().print_help()?)),
        Some(Command::Init) => commands::init(),
        Some(Command::Run {
            request,
            model,
            blind,
            audit,
            large,
            cont,
            unfrozen,
            bug,
        }) => readycmds::run(&request, model, blind, audit, large, cont, unfrozen, bug),
        Some(Command::Ready {
            bug,
            testbench,
            ask,
            json,
        }) => readycmds::ready(bug, testbench, ask, json),
        Some(Command::Route {
            blind,
            large,
            audit,
        }) => readycmds::route(blind, large, audit),
        Some(Command::Gate2) => readycmds::gate2(),
        Some(Command::Debrief) => readycmds::debrief(),
        Some(Command::New) => readycmds::new(),
        Some(Command::Doctor) => commands::doctor(),
        Some(Command::Tools { role }) => commands::tools(role.as_deref()),
        Some(Command::Ask {
            prompt,
            resume,
            model,
        }) => commands::ask(&prompt, resume, model),
        Some(Command::Chat {
            resume,
            model,
            watch,
            detached,
        }) => {
            if detached {
                commands::chat_detached(model)
            } else {
                commands::chat(resume, model, watch)
            }
        }
        Some(Command::Session(c)) => match c {
            SessionCommand::Start { model, task, mode } => {
                let task = task
                    .as_deref()
                    .map(harness_core::tasks::parse_id)
                    .transpose()?;
                let mode = mode
                    .as_deref()
                    .map(|m| {
                        harness_core::modes::Mode::parse(m)
                            .ok_or_else(|| anyhow::anyhow!("--mode is auto, chat or code"))
                    })
                    .transpose()?;
                println!("{}", sessions::start(model.as_deref(), task, mode)?);
                Ok(())
            }
            SessionCommand::Serve {
                id,
                model,
                task,
                mode,
            } => sessions::serve(
                &id,
                model,
                task,
                mode.as_deref().and_then(harness_core::modes::Mode::parse),
            ),
            SessionCommand::List => sessions::list(),
            SessionCommand::Attach { id, from, json } => sessions::attach(&id, from, json),
            SessionCommand::Stop { id } => sessions::stop(&id),
        },
        Some(Command::WhichClaude { workspace }) => commands::which_claude(workspace.as_deref()),
        Some(Command::DetachExec { exit_file, args }) => sessions::detach_exec(&exit_file, &args),
        Some(Command::Detach { args }) => sessions::detach_run(&args),
        Some(Command::Rpc) => rpc::serve(),
        Some(Command::Serve {
            listen,
            allow_public,
            pair,
            list_clients,
            revoke,
        }) => match (list_clients, revoke) {
            (true, _) => harness_core::tls::list_clients(),
            (_, Some(name)) => harness_core::tls::revoke(&name),
            _ => harness_core::tls::serve(&harness_core::tls::ServeOptions {
                listen,
                allow_public,
                pair,
                serve_rpc: |input, out| rpc::serve_io(input, out),
            }),
        },
        Some(Command::Remote(c)) => match c {
            RemoteCommand::Check { host } => remote::check(&host),
            RemoteCommand::Install { host, yes } => remote::install(&host, yes),
            RemoteCommand::Init { target } => remote::init(&target),
            RemoteCommand::Chat { target, model } => remote::chat(&target, model.as_deref()),
            RemoteCommand::Attach { target, id } => remote::attach(&target, id.as_deref()),
            RemoteCommand::Run { target, args } => remote::run(&target, &args),
            RemoteCommand::Logs { target, follow } => remote::logs(&target, follow),
            RemoteCommand::Stop { target, id } => remote::stop(&target, id.as_deref()),
            RemoteCommand::Sessions { target } => remote::sessions(&target),
            RemoteCommand::Pair { addr, name } => harness_core::tls::pair(&addr, name.as_deref()),
        },
        Some(Command::Models { command }) => match command {
            None => commands::models_list(),
            Some(ModelsCommand::Pin { family, role }) => {
                commands::models_pin(&family, role.as_deref())
            }
            Some(ModelsCommand::Unpin { family, role }) => {
                commands::models_unpin(family.as_deref(), role.as_deref())
            }
        },
        Some(Command::Canary {
            model,
            budget,
            max,
            tries,
            step,
            accept,
            hard,
        }) => commands::canary(&model, accept, hard, budget, max, tries, step),
        Some(Command::Fingerprint) => commands::fingerprint_run(),
        Some(Command::Context {
            session,
            profile,
            json,
        }) => commands::context(session, profile, json),
        Some(Command::Advise { since }) => commands::advise(since.as_deref()),
        Some(Command::Remember { fact }) => commands::remember(&fact),
        Some(Command::Memory { numbered }) => commands::memory_show(numbered),
        Some(Command::Forget { n }) => commands::forget(n),
        Some(Command::Mcp(c)) => match c {
            McpCommand::Add { name, env, command } => commands::mcp_add(&name, &env, &command),
            McpCommand::AddHttp { name, url } => commands::mcp_add_http(&name, &url),
            McpCommand::List => commands::mcp_list(),
            McpCommand::Rm { name } => commands::mcp_rm(&name),
        },
        Some(Command::Ctx(c)) => match c {
            CtxCommand::List => commands::ctx_list(),
            CtxCommand::Load { name } => commands::ctx_load(&name),
        },
        Some(Command::Ext(c)) => match c {
            ExtCommand::New { name } => commands::ext_new(&name),
            ExtCommand::Trust => commands::ext_trust(),
            ExtCommand::List | ExtCommand::Reload => commands::ext_list(),
            ExtCommand::Status => commands::ext_status(),
        },
        Some(Command::McpServe) => commands::mcp_serve(),
        Some(Command::Hook(HookCommand::PreTool)) => commands::hook_pre_tool(),
        Some(Command::Hook(HookCommand::Repin)) => commands::hook_repin(),
        Some(Command::Agent(c)) => match c {
            AgentCommand::New {
                name,
                description,
                model,
                tools,
            } => commands::agent_new(&name, &description, model.as_deref(), &tools),
            AgentCommand::List => commands::agent_list(),
        },
        Some(Command::Skill(c)) => match c {
            SkillCommand::New { name, description } => commands::skill_new(&name, &description),
            SkillCommand::List => commands::skill_list(),
        },
        Some(Command::Task(c)) => match c {
            TaskCommand::Add {
                title,
                body,
                workflow,
                milestone,
                review_group,
                review,
                ui,
                model,
                tools,
                skills,
                mcp,
            } => commands::task_add(
                &title,
                &body,
                &workflow,
                harness_core::tasks::Extras {
                    milestone,
                    review_group,
                    review,
                    ui,
                    model,
                    tools,
                    skills,
                    mcp,
                },
            ),
            TaskCommand::List { state } => commands::task_list(state.as_deref()),
            TaskCommand::Show { id } => commands::task_show(&id),
            TaskCommand::Move { id, state, note } => commands::task_move(&id, &state, &note),
            TaskCommand::Done { id, note } => commands::task_move(&id, "done", &note),
            TaskCommand::Rm { id } => commands::task_rm(&id),
            TaskCommand::Thread { id, follow, json } => commands::task_thread(&id, follow, json),
            TaskCommand::Note { id, text } => commands::task_note(&id, &text),
            TaskCommand::Approve { id, note } => commands::task_approve(&id, &note),
            TaskCommand::Reject { id, note } => commands::task_reject(&id, &note),
        },
        Some(Command::Flow(FlowCommand::Run { id, all })) => commands::flow_run(id.as_deref(), all),
        Some(Command::Board { json, watch }) => commands::board_show(json, watch),
        Some(Command::Dashboard { json }) => commands::dashboard(json),
        Some(Command::Plan { request, flow }) => commands::plan(&request, flow.as_deref()),
        Some(Command::UiCheck {
            paths,
            theme,
            floor,
        }) => flowcmds::ui_check(paths, theme, floor),
        Some(Command::Design {
            what,
            dir,
            force,
            paths,
            out,
        }) => flowcmds::design(&what, dir, force, &paths, out),
        Some(Command::Retro { since }) => commands::retro(since.as_deref()),
        Some(Command::Stats { by, since }) => commands::stats(by.into(), since.as_deref()),
    }
}

impl From<By> for harness_core::stats::GroupBy {
    fn from(by: By) -> Self {
        match by {
            By::Model => Self::Model,
            By::Agent => Self::Agent,
            By::State => Self::State,
            By::Tool => Self::Tool,
            By::Escalation => Self::Escalation,
        }
    }
}

/// `ask`, `research` or `build` for `harness context --profile`.
fn parse_profile(word: &str) -> Result<harness_core::modes::Kind, String> {
    harness_core::modes::Kind::parse(word).ok_or_else(|| "use ask, research or build".to_string())
}
