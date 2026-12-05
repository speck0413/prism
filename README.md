# harness

A lean, workspace-scoped coding harness around the Claude Code CLI, written in Rust. It runs
`claude -p` with a minimal system prompt and four tools, loads MCP servers, skills and subagents
only from `<workspace>/.harness/`, and records every call (tokens, cache, cost, tools). See
`docs/DESIGN.md` for the full design.

Context is lazy: the system prompt carries a manifest of skills, rules, memory, design guides and MCP
servers, and the agent loads an item with `harness ctx load <name>` when it needs it. MCP servers are
attached only when enabled for a session. Built-in design guides (`design:ui`, `design:markdown`,
`design:egui`) can be overridden per workspace in `.harness/design/`. See `docs/DESIGN.md`.

Subagents are on by default: `harness init` writes `worker` (sonnet) and `explorer` (haiku), and the
system prompt tells the main agent to split larger work into self-contained briefs and orchestrate,
keeping its own context small. Claude Code's built-in subagent types are denied, so only the
workspace's are offered. Delete the two files to turn it all off. See `docs/DESIGN.md` (Subagents).

Models are never hardcoded: a family (`sonnet`) floats to the newest catalogue model, a full id is
pinned (`harness models pin`). The Claude CLI can be pinned to an installed version, a fingerprint
probe reports when an update changes the per-call input, `/reload` and `chat --watch` re-read the
workspace without a restart, and `harness advise` recommends changes from the recorded runs. See
`docs/DESIGN.md` (Models, Claude CLI pinning, Reload, Advisor).

Compaction defaults to 200000 tokens for models without a price tier (Haiku keeps its tier rule),
lowered by a measured canary failure, and overridable per task, agent or model. `harness context`
shows what fills a session's window, as a panel the TUI and egui can render from `--json`. See
`docs/DESIGN.md` (Compaction, Context panel).

Phase 1 is the core library (`crates/harness-core`) and the CLI (`crates/harness`). Phase 2 adds
tasks, workflows, the flow runner, the planner and the council retrospective.

## Remote development
Sessions can run detached (`harness session start`, `harness chat --detached`) and on another machine
over SSH (`harness remote chat HOST:PATH`): the session keeps running when you disconnect and
`remote attach` replays what you missed. It uses your system `ssh` and `~/.ssh/config`, never handles
passwords, never copies credentials, and installs harness on the host only when you ask
(`harness remote install HOST`). `remote stop` ends a session; `remote logs --follow` ends with the run and its exit code. See `docs/REMOTE.md`.

## Desktop app

`harness-gui` (crate `crates/harness-egui`, egui/eframe 0.35) is the app for people who would rather
not use a terminal: no flags, plain-English messages, buttons. Build it with `cargo build --release -p
harness-egui`; keep `harness-gui` and `harness` in the same folder (the agent's `harness ...`
commands are found next to the app). A "Details" switch in the status bar shows what the app is doing
underneath.

- **First run:** a welcome screen with "Open folder" (a native dialog through `rfd`'s desktop-portal
  backend, so no system libraries are needed to build; recent folders are kept in the user config
  folder). Then sign in: the app checks `claude auth status --json` (only `loggedIn` is read). If
  nobody is signed in, "Sign in with your Claude account" runs `claude auth login` with piped input,
  lets it open the browser, offers "Open sign-in page" (the first `https://` URL in its output, kept in
  memory only) and an optional "Paste the code" field, and polls every 2 s until it says "You're signed in".
  If no URL shows up within 10 s it offers "Sign in using the terminal". A folder without `.harness/`
  gets "Set up this folder".
- **Chat** (live session; typing while the agent works says "Queued - will be read at the next step";
  tool calls are collapsible cards; Stop asks first), **Board** (kanban from `board::snapshot`, live
  through `events::watch`; right-click or the "More" button gives View conversation, Give feedback,
  Status & history, Move to, Approve, Reject, Retry, Run now, Open check log), **Runs**, **Context**
  (Claude desktop style numbers from `context::breakdown`, with a per-model auto-compact override written
  to `harness.toml`) and **Setup** (memory, MCP servers, subagents, skills, extensions with a trust
  button, workflows, models, appearance, "Reload everything").
- Models are routed automatically: the status bar says "Auto" and there are no model pickers or model columns until Setup > "Show model choices (advanced)" (`[ui] show_models` in `harness.toml`, missing means off) is turned on.
- Light and dark themes, keyboard and screen-reader names throughout, a bottom nav below 600 px width.

Tests (`cargo test -p harness-egui`) drive the real app with `egui_kittest` against a fake `claude`
and write one PNG per step to `target/egui-shots/` (software Vulkan, lavapipe, is enough).

## Build and test

    cargo build
    cargo test
    cargo clippy --all-targets -- -D warnings
    cargo fmt --check

Tests use a fake `claude` script; set `HARNESS_CLAUDE_BIN` to run a different binary. Other
environment: `HARNESS_CATALOGUE_URL` (catalogue URL or `file://` path), `HARNESS_CLAUDE_VERSIONS`
(Claude versions directory), `HARNESS_WATCH_MS` (watch interval), `XDG_CACHE_HOME`, `HARNESS_SSH_BIN`, `HARNESS_SCP_BIN`,
`HARNESS_STATE_DIR`, `HARNESS_NO_TMUX`.

## Commands

    harness init                                  create .harness/ with the worker and explorer subagents (never overwrites)
    harness doctor                                backend, capability warnings, workspace, prompt size, argv, MCP, skills, agents
    harness ask <prompt> [--resume ID] [--model M]  stream one turn; prints session, tokens, cost
    harness chat [--resume ID] [--model M] [--watch]  live chat: type while the agent works (lines sent mid-turn print [queued]);
                                                  /remember FACT, /interrupt, /quit, /reload [item|all],
                                                  /skill:NAME /rules:FILE /design:NAME /memory (add to next message),
                                                  /mcp:NAME (attach an MCP server; restarts the session with resume)
    harness session start [--model M] [--task ID] | list | attach ID [--from SEQ] | stop ID    detached sessions; chat --detached = start + attach
    harness remote check|install|init|chat|attach|run|logs|stop|sessions HOST[:PATH]      see docs/REMOTE.md
    harness remember FACT                         append "- FACT" to .harness/memory.md (never automatic)
    harness memory [--numbered]                   print memory.md      harness forget N   remove line N
    harness ctx list                              print the manifest (one "- name: description" line per item)
    harness ctx load NAME                         print an item (skill:N, rules:FILE, memory, design:N); mcp:N asks to enable that server
    harness mcp add NAME [--env K=V]... -- CMD [ARGS]...
    harness mcp add-http NAME URL
    harness mcp list | rm NAME                    servers are listed in the manifest; none is attached by default
    harness agent new NAME --description D [--model M] [--tools a,b]
    harness agent list
    harness skill new NAME --description D
    harness skill list
    harness task add TITLE [--body T] [--workflow tdd]   task list [--state S] | show ID | rm ID
    harness task move ID STATE [--note N]         task approve ID [--note N] | reject ID --note N
    harness task thread ID [--follow] [--json]    the task's message board: attempts, signals, checks, transitions, notes
    harness task note ID TEXT                     owner feedback: into a session working on the task, else its next dispatch
    harness board [--json] [--watch]              kanban: a column per workflow state, a card per task (green done, yellow
                                                  in progress, red failed/blocked, grey queued); --watch prints on every change
    harness flow run ID | --all                   run tasks through their workflow (red/green/redteam/approve)
    harness plan REQUEST                          planner agent splits a request into tasks
    harness retro [--since YYYY-MM-DD]            council retrospective -> .harness/retros/<date>.md
    harness models                                families: newest model, context, prices, pins, availability
    harness models pin FAMILY [--role AGENT]      write the resolved id into harness.toml (or the agent's file)
    harness models unpin [FAMILY] [--role AGENT]  back to the family
    harness canary <model> [--budget USD] [--max TOKENS] [--tries 3] [--step 25000] [--hard]
                                                  find the context size where instructions slip (costs money)
    harness canary --accept <model>               write the saved recommendation to [compaction.<model>]
    harness fingerprint                           probe input tokens per call; report drift versus the last CLI version
    harness context [--session ID] [--json]       what fills the context window: exact total, measured overhead (one cheap
                                                  cached probe), estimated split (≈), auto-compact setting, last compaction
    harness advise [--since YYYY-MM-DD]           recommendations from runs, transcripts, prices and file sizes
    harness stats [--by model|agent|state|tool] [--since YYYY-MM-DD]

### For front ends

The TUI and the egui app render data that `harness-core` provides: `board::snapshot`, `events::watch`
(`WsEvent`: task_changed, thread_appended, dispatch_recorded, session_event, reload_needed,
context_changed), `actions::{move_to, approve, reject, retry, run_now, note}`,
`conversation::for_task` and `thread::read`. See "Board, thread and events" in docs/DESIGN.md.

Run `harness` with no subcommand for help.
