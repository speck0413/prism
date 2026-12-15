//! `prism` command line.

mod attach;
mod buildcmd;
mod chatinput;
mod commands;
mod commitfirst;
mod flowcmds;
mod hosting;
mod offload;
mod plancmd;
mod planrpc;
mod projrpc;
mod remote;
mod rpc;
mod runcmd;
mod sessions;
mod tui;
#[cfg(feature = "web")]
mod web;

use anyhow::Result;
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "prism",
    version,
    about = "A lean, workspace-scoped coding prism around the Claude Code CLI"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

/// Hosting the web app as Settings > Remote access says (`[remote]` in the user settings file).
#[derive(Subcommand)]
enum HostAction {
    /// Host it here in the foreground (another Prism already hosting it: say so and exit)
    Start {
        /// The folder whose projects the web app lists (default: your home folder)
        #[arg(long)]
        root: Option<String>,
        /// Started by a window: end when standard input closes
        #[arg(long, hide = true)]
        owner: bool,
    },
    /// Stop it wherever it runs, and keep it stopped until Start (the hourly check leaves it)
    Stop,
    /// Stop it wherever it runs, then host it here in the foreground (picks up a new Prism)
    Restart {
        #[arg(long)]
        root: Option<String>,
        #[arg(long, hide = true)]
        owner: bool,
    },
    /// Say whether it runs, where, its address and the pairing code
    Status,
}

fn host(svc: prism_core::access::Service, action: HostAction) -> Result<()> {
    let root = |r: Option<String>| r.map(std::path::PathBuf::from);
    match action {
        HostAction::Start { root: r, owner } => hosting::start_foreground(svc, root(r), owner),
        HostAction::Stop => hosting::stop_cli(svc),
        HostAction::Restart { root: r, owner } => hosting::restart_cli(svc, root(r), owner),
        HostAction::Status => {
            hosting::print_status(svc);
            Ok(())
        }
    }
}

#[derive(Subcommand)]
enum ProjectsCommand {
    /// Take a project off Prism's list (nothing on disk is deleted)
    Remove {
        /// The project's folder
        #[arg(required_unless_present = "missing", conflicts_with = "missing")]
        path: Option<String>,
        /// Remove every project whose folder is gone
        #[arg(long)]
        missing: bool,
    },
}

#[derive(Subcommand)]
enum Command {
    /// Create the .prism folder in the current directory
    Init {
        /// List each new file and folder
        #[arg(long)]
        verbose: bool,
    },
    /// Do what you ask in one session: your words go to the agent unchanged, the check judges the result
    Run {
        /// Your words; leave out with --continue to answer a run that stopped and asked
        request: Option<String>,
        /// Use this model instead of the routing (a family word or a [models.<name>] entry)
        #[arg(long)]
        model: Option<String>,
        /// Testbench authoring: the agent cannot read the [testbench] blind folders
        #[arg(long)]
        blind: bool,
        /// Carry on the last run's session
        #[arg(long = "continue")]
        cont: bool,
        /// Tests that exist may change (writing tests)
        #[arg(long)]
        unfrozen: bool,
        /// Never ask: a run that fails its check twice stops with exit code 3 and the options in the run-state file
        #[arg(long)]
        headless: bool,
        /// Answer a run that stopped: add-fact, size-up, split or stop (with --continue)
        #[arg(long)]
        option: Option<String>,
        /// The line that add-fact or split takes
        #[arg(long)]
        text: Option<String>,
        /// `up`: try one size up (the same as --option size-up; with --continue)
        #[arg(long)]
        size: Option<String>,
        /// A check command for this run only (the project's check otherwise)
        #[arg(long)]
        check: Option<String>,
    },
    /// Show the workspace, the Claude call and what it would load
    Doctor,
    /// First-time setup steps you can run again
    #[command(subcommand)]
    Setup(SetupCommand),
    /// Windows: try the sandbox (a write and a read outside this folder must be blocked), or
    /// with --undo give this folder (and, when no other folder uses it, your user folder) its
    /// usual file labels back
    Sandbox {
        #[arg(long)]
        undo: bool,
        /// Restore labels for all your projects before uninstalling Prism
        #[arg(long, requires = "undo")]
        all_workspaces: bool,
    },
    /// Remove temp files that a stopped prism left behind (only what the prism made)
    Clean {
        /// Only list what would be removed
        #[arg(long)]
        dry_run: bool,
        /// Also clean the other workspaces you have opened on this machine
        #[arg(long)]
        all_workspaces: bool,
    },
    /// Print what a role may run without asking: its tools and allow and deny rules (calls nothing)
    Tools {
        /// An agent file's name, e.g. run; leave out for a call without a role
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
    /// Plan it with me: start from one line, answer by line number, end with a spec and tickets
    Plan {
        /// What you want to build, in one line
        idea: Option<String>,
        /// What to plan: new (an app from one line), import (read this project into a plan),
        /// feature or bug (in this project); none: the folder's first choice
        #[arg(long, default_value = "")]
        mode: String,
        /// A feature that is a whole new app inside this project: more areas, its own group
        #[arg(long)]
        app: bool,
        /// Up to 3 rounds of questions; the builder decides more on its own
        #[arg(long, conflicts_with = "thorough")]
        quick: bool,
        /// Up to 6 rounds of questions; it stops early when a round finds nothing new
        #[arg(long)]
        thorough: bool,
        /// Carry on a saved plan (see --list)
        #[arg(long)]
        resume: Option<String>,
        /// List the saved plans
        #[arg(long)]
        list: bool,
        /// Override the configured model
        #[arg(long)]
        model: Option<String>,
    },
    /// Import app: set up the folder, let the agent read it and draft a plan of what is built
    /// and what is to do; you check the numbered draft and accept it
    Import {
        /// The project folder (this one by default)
        path: Option<std::path::PathBuf>,
        /// A planning document from outside the project (a roadmap, handoff notes); repeatable
        #[arg(long = "doc")]
        docs: Vec<std::path::PathBuf>,
        /// Do not read the project's open GitHub issues (read with `gh` when it works)
        #[arg(long)]
        no_issues: bool,
        /// A note for the agent (what matters, what to leave out)
        #[arg(long)]
        note: Option<String>,
        /// Override the configured model
        #[arg(long)]
        model: Option<String>,
    },
    /// The Board: every card of this project's plans by stage, as a compact column list
    Board,
    /// Build the plan: its cards one at a time on a branch of this project, each checked
    Build {
        /// The plan to build (see `prism plan --list`); the newest finished one by default
        plan: Option<String>,
    },
    /// Live chat: type while the agent works; lines sent mid-turn are queued
    Chat {
        /// Continue an earlier session
        #[arg(long)]
        resume: Option<String>,
        /// Override the configured model
        #[arg(long)]
        model: Option<String>,
        /// Reload workspace files when they change (polls .prism/ every 2 s)
        #[arg(long)]
        watch: bool,
        /// Start a detached session and attach to it (it keeps running when you detach)
        #[arg(long, conflicts_with_all = ["resume", "watch"])]
        detached: bool,
    },
    /// Detached sessions: a live backend session that keeps running without a terminal
    #[command(subcommand)]
    Session(SessionCommand),
    /// Develop on another machine over SSH or Tailscale SSH (system `ssh`, your ~/.ssh/config, no passwords)
    #[command(subcommand)]
    Remote(RemoteCommand),
    /// Speak JSON-RPC on stdin and stdout: the one entry point `remote` uses over ssh
    Rpc,
    /// Serve the phone and browser app: `start|stop|restart|status` as Settings > Remote access says, or --listen ADDRESS:PORT
    #[cfg(feature = "web")]
    #[command(args_conflicts_with_subcommands = true)]
    Web {
        #[command(subcommand)]
        action: Option<HostAction>,
        /// ADDRESS:PORT to listen on, such as your tailnet address 100.x.y.z:6080 (no pairing: a private address only)
        #[arg(long)]
        listen: Option<String>,
        /// The folder whose projects are listed (default: the current folder)
        #[arg(long)]
        root: Option<String>,
        /// Allow listening on every interface (0.0.0.0 or ::)
        #[arg(long)]
        any: bool,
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
    /// Run a prism command detached, output to .prism/runs/remote-<ts>.log (used by `remote run`)
    #[command(hide = true)]
    Detach {
        #[arg(last = true, required = true)]
        args: Vec<String>,
    },
    /// The projects Prism lists on its dashboard
    #[command(subcommand)]
    Projects(ProjectsCommand),
    /// Keep a rule for this project: one line in .prism/memory.md, sent with every chat and run
    Remember { fact: String },
    /// Print the rules we keep (.prism/memory.md)
    Memory {
        /// Prefix each line with its number (for `forget`)
        #[arg(long)]
        numbered: bool,
    },
    /// Delete rule N (see `prism memory --numbered`)
    Forget { n: usize },
    /// Lazy context: list the items an agent can load, or load one
    #[command(subcommand)]
    Ctx(CtxCommand),
    /// Read a chat's attached documents: search, read a page or table, list, or get the original
    #[command(subcommand)]
    Docs(DocsCommand),
    /// Manage MCP servers in .prism/mcp.json
    #[command(subcommand)]
    Mcp(McpCommand),
    /// Manage subagents in .prism/agents
    #[command(subcommand)]
    Agent(AgentCommand),
    /// Manage skills in .prism/skills
    #[command(subcommand)]
    Skill(SkillCommand),
    /// Manage JavaScript extensions in .prism/extensions
    #[command(subcommand)]
    Ext(ExtCommand),
    /// Serve extension tools over MCP on stdio (started by Claude, not by hand)
    McpServe,
    /// Entry points Claude Code calls (not for hand use)
    #[command(subcommand)]
    Hook(HookCommand),
    /// Every known workspace, local and remote, one line each: needs you first
    Dashboard {
        /// One JSON array of summaries
        #[arg(long)]
        json: bool,
    },
    /// Lint CSS, HTML and scripts against the UI guide's machine-checkable rules (UI-10, 11, 15, 17, 36, 72, 81)
    UiCheck {
        /// Files or folders (default: ui/src or src, and the .html files in the root)
        paths: Vec<std::path::PathBuf>,
        /// A folder whose files may hold colours (default: any `theme` folder, tokens.* files)
        #[arg(long)]
        theme: Option<std::path::PathBuf>,
        /// Smallest allowed font size in px
        #[arg(long, default_value_t = prism_core::uicheck::DEFAULT_FLOOR)]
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
    /// Council retrospective on token use: writes .prism/retros/<date>.md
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
        /// Write the saved recommendation to [compaction.<model>] in prism.toml (runs nothing)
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
        /// Measure the overhead of this call profile: ask or research (default: the one the session last used)
        #[arg(long, value_parser = parse_profile)]
        profile: Option<prism_core::modes::Kind>,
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
        /// One chat's turns (tokens and cost of each), as JSON
        #[arg(long, requires = "json")]
        chat: Option<String>,
        #[arg(long, requires = "chat")]
        json: bool,
    },
}

#[derive(Subcommand)]
enum SessionCommand {
    /// Start a detached session holder and print its id
    Start {
        #[arg(long)]
        model: Option<String>,
    },
    /// The holder itself (started by `session start`, not by hand)
    #[command(hide = true)]
    Serve {
        id: String,
        #[arg(long)]
        model: Option<String>,
        /// The chat's effort (low, medium, high, xhigh, max; empty: the backend's default)
        #[arg(long)]
        effort: Option<String>,
        /// Run each message on the profile it asks for (a chat turn, or `/web` research)
        #[arg(long)]
        routed: bool,
        /// Run a saved chat (its id, or `new`): its topics and the chat's slash commands
        #[arg(long)]
        chat: Option<String>,
        /// The Claude session a new chat's record starts from (a handover)
        #[arg(long)]
        resume_sid: Option<String>,
        /// Take the session over from another holder: inbox and control byte offsets, `a,b`
        #[arg(long)]
        takeover: Option<String>,
        #[arg(long)]
        generation: Option<u64>,
        /// A line to say at once (what a recovery decided for the person)
        #[arg(long)]
        note: Option<String>,
        /// A rule card the old holder left open: `ID RULE` (a handover)
        #[arg(long)]
        rule_asked: Option<String>,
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
    /// Report prism, platform, claude and its sign-in on HOST (HOST:PATH also reads that workspace's claude setting)
    Check { host: String },
    /// Copy this binary to HOST's per-OS install path (asks first); the host's OS and architecture must match this build
    Install {
        host: String,
        /// Do not ask
        #[arg(long)]
        yes: bool,
    },
    /// Check HOST:PATH and add it to this computer's project list (the apps list it)
    Add { target: String },
    /// Run `prism init` in HOST:PATH
    Init { target: String },
    /// Start or reuse a detached session on HOST:PATH and attach to it
    Chat {
        target: String,
        #[arg(long)]
        model: Option<String>,
    },
    /// Reattach to a session (default: the most recent one still running), replaying what was missed
    Attach { target: String, id: Option<String> },
    /// Run a prism command detached on HOST:PATH: remote run HOST:PATH -- run "your request"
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
}

#[derive(Subcommand)]
enum SetupCommand {
    /// The other harnesses you use (codex, opencode, pi, agy), so Check setup tells you whether
    /// each is installed and signed in. Claude is always on; nothing else is checked unless listed.
    Harnesses {
        /// The harnesses, e.g. "codex, pi"
        list: Option<String>,
        /// Claude only: no other harness is checked
        #[arg(long)]
        clear: bool,
    },
    /// Where chats and runs go when a harness is out of tokens or unreachable (your own list;
    /// empty: no fallback). Asks when given nothing.
    Fallback {
        /// The order, e.g. "claude, agy, qwen4" (claude, agy or a [models.<name>] entry)
        order: Option<String>,
        /// Remove the list: no fallback
        #[arg(long)]
        clear: bool,
        /// Show the list, the harnesses found and how many fallbacks happened
        #[arg(long)]
        show: bool,
    },
    /// Add or change a model server of your own (an open-weights model) in your settings file;
    /// asks for what is not given. Claude Code takes an Anthropic-style /v1/messages server, pi an
    /// OpenAI-style /v1 server.
    Model {
        /// The name the model is shown as
        name: Option<String>,
        /// Server address, e.g. https://models.example.ts.net:8000
        #[arg(long)]
        address: Option<String>,
        /// The harness that talks to it: claude (Claude Code) or pi
        #[arg(long)]
        harness: Option<String>,
        /// The model id the server knows (default: asked, from the server's list)
        #[arg(long)]
        model: Option<String>,
        /// The context window in tokens (default: what the server reports, else asked)
        #[arg(long)]
        context_window: Option<u64>,
        /// The server takes one call at a time
        #[arg(long)]
        one_at_a_time: bool,
        /// A file holding the API key (copied into Prism's private key file; or set
        /// $PRISM_MODEL_KEY; or type it when asked)
        #[arg(long)]
        key_file: Option<String>,
        /// Save without testing the server first
        #[arg(long)]
        no_test: bool,
        /// Remove this model server instead
        #[arg(long)]
        remove: bool,
    },
}

#[derive(Subcommand)]
enum ModelsCommand {
    /// List the models offered by one installed harness
    List {
        harness: String,
        /// Also run one short turn on a listed model (may cost money)
        #[arg(long)]
        probe: bool,
        /// With --probe: the model to try (as listed, or its id); else one is picked by name
        #[arg(long)]
        model: Option<String>,
    },
    /// Write the currently resolved model of a family into prism.toml (or an agent's file)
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

#[derive(clap::Args)]
struct LibraryArg {
    /// The library file (a chat's .prism/chats/<chat>/library.docs); default: the one of the
    /// chat folder this runs in
    #[arg(short = 'l', long = "library")]
    library: Option<std::path::PathBuf>,
}

#[derive(Subcommand)]
enum DocsCommand {
    /// Find passages; each hit starts with its page
    Search {
        query: String,
        #[command(flatten)]
        lib: LibraryArg,
        /// Only this document (its number or name)
        #[arg(long)]
        doc: Option<String>,
        /// Only these pages, A-B
        #[arg(long)]
        pages: Option<String>,
        /// text, table or figure
        #[arg(long)]
        kind: Option<String>,
        #[arg(long, default_value_t = 5)]
        limit: usize,
    },
    /// Read part of a document: --page N, --lines A-B, --table T or --figure F
    Read {
        doc: String,
        #[command(flatten)]
        lib: LibraryArg,
        #[arg(long, group = "part")]
        page: Option<usize>,
        #[arg(long, group = "part")]
        lines: Option<String>,
        #[arg(long, group = "part")]
        table: Option<String>,
        #[arg(long, group = "part")]
        figure: Option<String>,
        #[arg(long, default_value_t = prism_core::attachments::library::OUTPUT_CAP)]
        max_bytes: usize,
    },
    /// The documents: number, name, pages, size
    List {
        #[command(flatten)]
        lib: LibraryArg,
    },
    /// Save the original file to a new read-only path and print the path
    Raw {
        doc: String,
        #[command(flatten)]
        lib: LibraryArg,
    },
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
    #[command(name = "pre_compact", hide = true)]
    PreCompact,
    #[command(name = "post_tool", hide = true)]
    PostTool,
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
    // `__sandbox-run`: this process is the Windows sandbox launcher; it exits here.
    prism_core::sandbox::launch::run_if_asked();
    prism_core::pi::search::run_if_asked();
    prism_core::compat::adopt_legacy_env();
    prism_core::attachments::library::init_ocr();
    match Cli::parse().command {
        None => tui::run_or_help(|| Ok(Cli::command().print_help()?)),
        Some(Command::Init { verbose }) => commands::init(verbose),
        Some(Command::Run {
            request,
            model,
            blind,
            cont,
            unfrozen,
            headless,
            option,
            text,
            size,
            check,
        }) => runcmd::run(runcmd::Args {
            request,
            model,
            blind,
            cont,
            unfrozen,
            headless,
            option: option.or(size.filter(|s| s == "up").map(|_| "size-up".into())),
            text,
            check,
        }),
        Some(Command::Doctor) => commands::doctor(),
        Some(Command::Setup(SetupCommand::Harnesses { list, clear })) => {
            commands::setup_harnesses(list.as_deref(), clear)
        }
        Some(Command::Setup(SetupCommand::Fallback { order, clear, show })) => {
            commands::setup_fallback(order.as_deref(), clear, show)
        }
        Some(Command::Setup(SetupCommand::Model {
            name,
            address,
            harness,
            model,
            context_window,
            one_at_a_time,
            key_file,
            no_test,
            remove,
        })) => commands::setup_model(commands::ModelArgs {
            name,
            address,
            harness,
            model,
            context_window,
            one_at_a_time,
            key_file,
            no_test,
            remove,
        }),
        Some(Command::Sandbox { undo, all_workspaces }) => commands::sandbox(undo, all_workspaces),
        Some(Command::Clean {
            dry_run,
            all_workspaces,
        }) => commands::clean(dry_run, all_workspaces),
        Some(Command::Tools { role }) => commands::tools(role.as_deref()),
        Some(Command::Ask {
            prompt,
            resume,
            model,
        }) => commands::ask(&prompt, resume, model),
        Some(Command::Plan {
            idea,
            mode,
            app,
            quick,
            thorough,
            resume,
            list,
            model,
        }) => plancmd::run(
            idea,
            &mode,
            match (quick, thorough) {
                (true, _) => Some(prism_core::plan::Depth::Quick),
                (_, true) => Some(prism_core::plan::Depth::Thorough),
                _ => None,
            },
            resume,
            list,
            model,
            plancmd::Opts {
                app,
                import: prism_core::import::Options {
                    issues: true,
                    ..Default::default()
                },
            },
        ),
        Some(Command::Import {
            path,
            docs,
            no_issues,
            note,
            model,
        }) => plancmd::import(path, docs, !no_issues, note, model),
        Some(Command::Board) => plancmd::board(),
        Some(Command::Build { plan }) => buildcmd::run(plan),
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
            SessionCommand::Start { model } => {
                println!("{}", sessions::start(model.as_deref())?);
                Ok(())
            }
            SessionCommand::Serve {
                id,
                model,
                effort,
                routed,
                chat,
                resume_sid,
                takeover,
                generation,
                note,
                rule_asked,
            } => sessions::serve(
                &id,
                sessions::Serve {
                    model,
                    effort,
                    routed,
                    chat,
                    resume: resume_sid,
                    generation,
                    takeover: takeover.and_then(|t| {
                        let (a, b) = t.split_once(',')?;
                        Some((a.parse().ok()?, b.parse().ok()?))
                    }),
                    note,
                    rule_asked: rule_asked.as_deref().and_then(sessions::rule_asked_arg),
                },
            ),
            SessionCommand::List => sessions::list(),
            SessionCommand::Attach { id, from, json } => sessions::attach(&id, from, json),
            SessionCommand::Stop { id } => sessions::stop(&id),
        },
        Some(Command::WhichClaude { workspace }) => commands::which_claude(workspace.as_deref()),
        Some(Command::DetachExec { exit_file, args }) => sessions::detach_exec(&exit_file, &args),
        Some(Command::Detach { args }) => sessions::detach_run(&args),
        Some(Command::Rpc) => rpc::serve(),
        #[cfg(feature = "web")]
        Some(Command::Web {
            action: Some(a), ..
        }) => host(prism_core::access::Service::Web, a),
        #[cfg(feature = "web")]
        Some(Command::Web {
            action: None,
            listen,
            root,
            any,
        }) => match listen {
            Some(listen) => web::serve(&web::Options { listen, root, any }),
            None => anyhow::bail!(
                "give --listen ADDRESS:PORT, or start, stop, restart or status (see prism web --help)"
            ),
        },
        Some(Command::Remote(c)) => match c {
            RemoteCommand::Check { host } => remote::check(&host),
            RemoteCommand::Install { host, yes } => remote::install(&host, yes),
            RemoteCommand::Add { target } => remote::add(&target),
            RemoteCommand::Init { target } => remote::init(&target),
            RemoteCommand::Chat { target, model } => remote::chat(&target, model.as_deref()),
            RemoteCommand::Attach { target, id } => remote::attach(&target, id.as_deref()),
            RemoteCommand::Run { target, args } => remote::run(&target, &args),
            RemoteCommand::Logs { target, follow } => remote::logs(&target, follow),
            RemoteCommand::Stop { target, id } => remote::stop(&target, id.as_deref()),
            RemoteCommand::Sessions { target } => remote::sessions(&target),
        },
        Some(Command::Models { command }) => match command {
            None => commands::models_list(),
            Some(ModelsCommand::List {
                harness,
                probe,
                model,
            }) => commands::harness_models(&harness, probe, model.as_deref()),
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
        Some(Command::Projects(ProjectsCommand::Remove { path, missing })) => {
            commands::projects_remove(path.as_deref(), missing)
        }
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
        Some(Command::Docs(c)) => docs(c),
        Some(Command::Ext(c)) => match c {
            ExtCommand::New { name } => commands::ext_new(&name),
            ExtCommand::Trust => commands::ext_trust(),
            ExtCommand::List | ExtCommand::Reload => commands::ext_list(),
            ExtCommand::Status => commands::ext_status(),
        },
        Some(Command::McpServe) => commands::mcp_serve(),
        Some(Command::Hook(HookCommand::PreTool)) => commands::hook_pre_tool(),
        Some(Command::Hook(HookCommand::PostTool)) => {
            offload::run();
            Ok(())
        }
        Some(Command::Hook(HookCommand::PreCompact)) => {
            let ws = std::env::current_dir().ok().and_then(|d| prism_core::workspace::Workspace::find(&d).ok());
            print!("{}", prism_core::templates::text(ws.as_ref(), "pre-compact", &[]));
            Ok(())
        }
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
        Some(Command::Dashboard { json }) => commands::dashboard(json),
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
        Some(Command::Stats {
            by,
            since,
            chat,
            json: _,
        }) => match chat {
            Some(chat) => commands::chat_stats(&chat),
            None => commands::stats(by.into(), since.as_deref()),
        },
    }
}

fn docs(c: DocsCommand) -> Result<()> {
    use prism_core::attachments::library;
    let at = |l: &LibraryArg| library::locate(l.library.as_deref());
    let out = match c {
        DocsCommand::Search {
            query,
            lib,
            doc,
            pages,
            kind,
            limit,
        } => library::search(
            &at(&lib)?,
            &query,
            &library::Find {
                doc: doc.as_deref(),
                pages: pages.as_deref(),
                kind: kind.as_deref(),
                limit,
            },
        )?,
        DocsCommand::Read {
            doc,
            lib,
            page,
            lines,
            table,
            figure,
            max_bytes,
        } => {
            let part = if let Some(p) = page {
                library::Part::Page(p)
            } else if let Some(l) = &lines {
                let (a, b) = l.split_once('-').unwrap_or((l, l));
                library::Part::Lines(a.trim().parse()?, b.trim().parse()?)
            } else if let Some(t) = &table {
                library::Part::Table(t)
            } else if let Some(f) = &figure {
                library::Part::Figure(f)
            } else {
                library::Part::Page(1)
            };
            library::read(&at(&lib)?, &doc, part, max_bytes)?
        }
        DocsCommand::List { lib } => library::list(&at(&lib)?)?,
        DocsCommand::Raw { doc, lib } => {
            format!("{}\n", library::raw(&at(&lib)?, &doc)?.display())
        }
    };
    print!("{out}");
    Ok(())
}

impl From<By> for prism_core::stats::GroupBy {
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

/// `ask` or `research` for `prism context --profile`.
fn parse_profile(word: &str) -> Result<prism_core::modes::Kind, String> {
    prism_core::modes::Kind::parse(word).ok_or_else(|| "use ask or research".to_string())
}
