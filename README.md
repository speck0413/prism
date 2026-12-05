# harness

A lean, workspace-scoped coding harness around the Claude Code CLI, written in Rust. It runs
`claude -p` with a minimal system prompt and four tools, loads MCP servers, skills and subagents
only from `<workspace>/.harness/`, and records every call (tokens, cache, cost, tools). See
`docs/DESIGN.md` for the full design.

Phase 1 is the core library (`crates/harness-core`) and the CLI (`crates/harness`). Phase 2 adds
tasks, workflows, the flow runner, the planner and the council retrospective.

## Build and test

    cargo build
    cargo test
    cargo clippy --all-targets -- -D warnings
    cargo fmt --check

Tests use a fake `claude` script; set `HARNESS_CLAUDE_BIN` to run a different binary.

## Commands

    harness init                                  create .harness/ (never overwrites)
    harness doctor                                backend, capability warnings, workspace, prompt size, argv, MCP, skills, agents
    harness ask <prompt> [--resume ID] [--model M]  stream one turn; prints session, tokens, cost
    harness chat [--resume ID] [--model M]        live chat: type while the agent works (lines sent mid-turn print [queued]);
                                                  /remember FACT, /interrupt, /quit
    harness remember FACT                         append "- FACT" to .harness/memory.md (never automatic)
    harness memory [--numbered]                   print memory.md      harness forget N   remove line N
    harness mcp add NAME [--env K=V]... -- CMD [ARGS]...
    harness mcp add-http NAME URL
    harness mcp list | rm NAME
    harness agent new NAME --description D [--model M] [--tools a,b]
    harness agent list
    harness skill new NAME --description D
    harness skill list
    harness task add TITLE [--body T] [--workflow tdd]   task list [--state S] | show ID | rm ID
    harness task move ID STATE [--note N]         task approve ID [--note N] | reject ID --note N
    harness flow run ID | --all                   run tasks through their workflow (red/green/redteam/approve)
    harness plan REQUEST                          planner agent splits a request into tasks
    harness retro [--since YYYY-MM-DD]            council retrospective -> .harness/retros/<date>.md
    harness stats [--by model|agent|state|tool] [--since YYYY-MM-DD]

Run `harness` with no subcommand for help.
