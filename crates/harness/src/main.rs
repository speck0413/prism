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
    /// Manage MCP servers in .harness/mcp.json
    #[command(subcommand)]
    Mcp(McpCommand),
    /// Manage subagents in .harness/agents
    #[command(subcommand)]
    Agent(AgentCommand),
    /// Manage skills in .harness/skills
    #[command(subcommand)]
    Skill(SkillCommand),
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
        Some(Command::Mcp(c)) => match c {
            McpCommand::Add { name, env, command } => commands::mcp_add(&name, &env, &command),
            McpCommand::AddHttp { name, url } => commands::mcp_add_http(&name, &url),
            McpCommand::List => commands::mcp_list(),
            McpCommand::Rm { name } => commands::mcp_rm(&name),
        },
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
