//! `harness` command line.

mod commands;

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
    /// Show the workspace, the Claude call and what it would load
    Doctor,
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
    /// Have the planner agent split a request into tasks
    Plan { request: String },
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
    /// Probe how many input tokens the CLI sends per call and report drift versus the last version
    Fingerprint,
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
        #[arg(long, default_value = "tdd")]
        workflow: String,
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
    /// Delete a task
    Rm { id: String },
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
}

fn main() -> Result<()> {
    match Cli::parse().command {
        None => Ok(Cli::command().print_help()?),
        Some(Command::Init) => commands::init(),
        Some(Command::Doctor) => commands::doctor(),
        Some(Command::Ask {
            prompt,
            resume,
            model,
        }) => commands::ask(&prompt, resume, model),
        Some(Command::Chat {
            resume,
            model,
            watch,
        }) => commands::chat(resume, model, watch),
        Some(Command::Models { command }) => match command {
            None => commands::models_list(),
            Some(ModelsCommand::Pin { family, role }) => {
                commands::models_pin(&family, role.as_deref())
            }
            Some(ModelsCommand::Unpin { family, role }) => {
                commands::models_unpin(family.as_deref(), role.as_deref())
            }
        },
        Some(Command::Fingerprint) => commands::fingerprint_run(),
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
            ExtCommand::List | ExtCommand::Reload => commands::ext_list(),
            ExtCommand::Status => commands::ext_status(),
        },
        Some(Command::McpServe) => commands::mcp_serve(),
        Some(Command::Hook(HookCommand::PreTool)) => commands::hook_pre_tool(),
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
            } => commands::task_add(&title, &body, &workflow),
            TaskCommand::List { state } => commands::task_list(state.as_deref()),
            TaskCommand::Show { id } => commands::task_show(&id),
            TaskCommand::Move { id, state, note } => commands::task_move(&id, &state, &note),
            TaskCommand::Rm { id } => commands::task_rm(&id),
            TaskCommand::Approve { id, note } => commands::task_approve(&id, &note),
            TaskCommand::Reject { id, note } => commands::task_reject(&id, &note),
        },
        Some(Command::Flow(FlowCommand::Run { id, all })) => commands::flow_run(id.as_deref(), all),
        Some(Command::Plan { request }) => commands::plan(&request),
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
        }
    }
}
