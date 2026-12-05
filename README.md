# harness

A lean, workspace-scoped coding harness around the Claude Code CLI, written in Rust. It runs
`claude -p` with a minimal system prompt and four tools, loads MCP servers, skills and subagents
only from `<workspace>/.harness/`, and records every call (tokens, cache, cost, tools). See
`docs/DESIGN.md` for the full design.

Context is lazy: the system prompt carries a manifest of skills, rules, memory, design guides and MCP
servers, and the agent loads an item with `harness ctx load <name>` when it needs it. MCP servers are
attached only when enabled for a session. Built-in design guides (`design:ui`, `design:markdown`,
`design:egui`, `design:usability`) can be overridden per workspace in `.harness/design/`. `harness init` records the project's UI type (`[design] ui`), and for a UI project the planner starts with an "Apply the house style" task built on `harness design kit`. See `docs/DESIGN.md`.

Everything a model reads is an editable markdown file under `.harness/` (the system prompt, every frame
around a task, retry, review or canary question, the planner and council prompts); `harness init`
writes the defaults and never overwrites them, `/reload` picks up edits, and a test fails if prose is
hardcoded in Rust. See `docs/DESIGN.md` ("Everything is external").

Subagents are on by default: `harness init` writes `worker` (sonnet) and `explorer` (haiku), and the
system prompt tells the main agent to split larger work into self-contained briefs and orchestrate,
keeping its own context small. Claude Code's built-in subagent types are denied, so only the
workspace's are offered. Delete the two files to turn it all off. See `docs/DESIGN.md` (Subagents).

Models are never hardcoded: a family (`sonnet`) floats to the newest catalogue model, a full id is
pinned (`harness models pin`). The Claude CLI can be pinned to an installed version, a fingerprint
probe reports when an update changes the per-call input, `/reload` and `chat --watch` re-read the
workspace without a restart, and `harness advise` recommends changes from the recorded runs. See
`docs/DESIGN.md` (Models, Claude CLI pinning, Reload, Advisor).

Auto mode (`model = "auto"`, set in `harness.toml` or an agent's frontmatter) sizes the model per task:
the planner sets `--model haiku|sonnet|...` on each task, implementer roles run on it, review roles on
the higher of it and sonnet, and a failed attempt escalates the task one model up by catalogue price
(never past `[auto] ceiling`, in a fresh session). In chat, `model = "auto"` lets a cheap router pick the
model, and `/model auto` hands the choice back to it. `harness stats --by escalation` and `harness advise` show how
often it escalated. See `docs/DESIGN.md` (Auto mode).

Chat modes (`Auto | Chat | Code`, per chat session, Auto by default): the same router call that picks the
model also says what a message is (`KIND: ask|research|build`). An ask runs with no tools, no subagents and
the project rules left in the manifest; research gets Claude Code's `WebSearch` and `WebFetch` plus `Read`
(and the servers in `[modes] research_mcp`, for that turn only), with web content treated as data; build
offers "Make this a task", which turns the conversation into `harness plan` input. In Code mode every message
goes straight to the planner; `/web QUESTION` forces research. Both UIs have the control (a segmented control
in the egui composer, a chip and `Alt+M` in the TUI, `/mode auto|chat|code` anywhere). A change of profile
between messages restarts the live session with `--resume` (one uncached turn, noted in Logs only).
`harness context --profile ask|research|build` measures each profile's fixed overhead. See
`docs/DESIGN.md` (Modes).

Compaction defaults to 200000 tokens for models without a price tier (Haiku keeps its tier rule),
lowered by a measured canary failure, and overridable per task, agent or model. `harness context`
shows what fills a session's window, as a panel the TUI and egui can render from `--json`. See
`docs/DESIGN.md` (Compaction, Context panel).

Phase 1 is the core library (`crates/harness-core`) and the CLI (`crates/harness`). Phase 2 adds
tasks, workflows, the flow runner, the planner and the council retrospective.

## Workflow tiers

`harness init` writes `quick` (one agent, one e2e test), `standard` (red then green in one session, one
red-team review per group of tasks; the default) and `full` (red, green, a red team per task, human approval);
`tdd` is a deprecated name for `full`. The planner picks a tier per task with `.harness/prompts/flow-rubric.md`
(edit it; thresholds are placeholders for the flow-ladder benchmark), groups tasks into milestones and review groups,
and marks tasks that change what a user sees with `--ui`: those get the UI card in their prompts and the
`harness ui-check` gate. See docs/DESIGN.md, "Tiers, session continue, review groups".

## Terminal UI

`harness` with no subcommand opens the TUI (without a terminal it prints the help). It only renders
what `harness-core` provides. Five views, each with a status line (model and its source, context %,
session cost, advisor hints, signed-in state, reload/watch indicator):

| View | What it shows |
| --- | --- |
| 1 Chat | live session; type while the agent works (a message sent mid-turn shows `[queued]`); streaming text; tool calls collapsed |
| 2 Board | kanban from `board::snapshot`, cards move live; done green, in progress yellow (waiting for you counts), failed/blocked red, queued grey, always with the status word |
| 3 Runs | dispatch table (time, task, state, agent, model, tokens, cost, guard/compaction marks) and totals by model |
| 4 Context | the `harness context` panel: % used, auto-compact, categories (`≈` = estimate), expandable lists |
| 5 Setup | MCP servers, subagents, skills, extensions (trust), workflows, models (pin/unpin), memory, options; reload all |

Keys. Everywhere: `F1`-`F5` or `Alt+1`-`Alt+5` switch view, click a tab, `Ctrl+Q` quits; outside the chat
also `1`-`5`, `Tab`, `Shift+Tab`.
- Chat: `Enter` sends (or, with an empty input, expands/collapses the selected tool call; `Up`/`Down`
  select one); `PgUp`/`PgDn`/wheel scroll; `Esc` never interrupts; `Ctrl+C` asks "Interrupt the running
  turn? (y/n)". Slash commands: `/remember FACT`, `/reload [item|all]`, `/skill:x`, `/rules:x`,
  `/design:x`, `/memory`, `/mcp:x`, `/model [name]`, `/interrupt`, `/help`, `/quit` and extension commands.
- Board: arrows or `hjkl` move, `Enter` or right-click opens the menu (View conversation, Give feedback,
  Status & history, Move..., Approve, Reject..., Retry, Run now, Open check log), `r` refreshes.
  Menu: `Up`/`Down`, `Enter`, `Esc`. Conversation: `Up`/`Down` select a turn, `Enter` collapses/expands.
  Thread: follows new entries; `End` resumes following.
- Runs: `Up`/`Down`/`PgUp`/`PgDn`, `r` reloads. Context: `Up`/`Down`, `Enter` expand, `r` recompute.
- Setup: `Left`/`Right` list, `Up`/`Down` item, `a` add (`NAME | description`; MCP: `NAME CMD [ARGS]` or
  `NAME URL`), `d` remove (asks y/n), `t` trust extensions, `p`/`u` pin/unpin a model family, `R` reload all.
- Sign-in: at start `claude auth status --json` is read (only `loggedIn`). When false the banner "Not
  signed in to Claude. Press S to sign in." shows; `S` leaves the alternate screen, runs
  `claude auth login` in the full terminal, comes back and checks again.

Models are hidden by default (`[ui] show_models = false`): the status line says only `auto`, Runs has no
model column, the Models list is not offered and cards show `↑ escalated` instead of `↑sonnet`. Setup, Options,
"Show model choices (advanced): off/on" flips the key in harness.toml. With `model = "auto"` each chat
message goes to the router (not while a turn runs), which picks the model (a running chat only moves up) and the
kind of call; the chip at the right end of the input's top line names the mode (`Auto → Chat`,
`Auto → Research (web)`, `Code`), `Alt+M` or a click steps it, and "[Make this a task]" under the newest reply
sends the conversation to the planner. The board columns are the
task-scoped states of the tasks' workflows (default `standard`: red, green); a card shows `↑model` after an
escalation and `audit:light|full` when the floor audit raised its review.

Tests drive the real app with keys and a fake `claude` and render to ratatui's `TestBackend`; each
asserted frame is written as an SVG to `target/tui-shots/` (`HARNESS_TUI_SNAPSHOT_DIR` changes the folder).

## Remote development
Sessions can run detached (`harness session start`, `harness chat --detached`) and on another machine
over SSH (`harness remote chat HOST:PATH`): the session keeps running when you disconnect and
`remote attach` replays what you missed. The host can run Linux, macOS or Windows: the client only runs `ssh HOST harness rpc` and speaks JSON over it. It uses your system `ssh` and `~/.ssh/config`, never handles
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
- Chat has an `Auto | Chat | Code` segmented control in the composer row (per chat, Auto by default); the status
  bar says what the last message became ("Auto › Chat", "Auto › Research (web)", "Code"), and a "Make this a task"
  button under the newest reply turns the conversation into planner input. `/web QUESTION` forces a web lookup.
- Models are routed automatically: the status bar says "Auto" and there are no model pickers or model columns until Setup > "Show model choices (advanced)" (`[ui] show_models` in `harness.toml`, missing means off) is turned on.
- Light and dark themes, keyboard and screen-reader names throughout, a bottom nav below 600 px width.

Tests (`cargo test -p harness-egui`) drive the real app with `egui_kittest` against a fake `claude`
and write one PNG per step to `target/egui-shots/` (software Vulkan, lavapipe, is enough).

## Install

Download from the GitHub Releases page; every release lists `SHA256SUMS`.

**Windows**
- `harness-VERSION-windows-x86_64-setup-user.exe` installs for the current user only: no admin
  rights, files in `%LOCALAPPDATA%\Programs\harness`, added to your user PATH.
- `harness-VERSION-windows-x86_64-setup-all-users.exe` needs admin (UAC prompt), installs to
  `%ProgramFiles%\harness` and adds the system PATH.
- Both put `harness.exe` and `harness-gui.exe` in place, add a Start-menu shortcut for the desktop app
  and register an uninstaller in Settings > Apps. Open a new terminal after installing so PATH is picked up.
- `harness-VERSION-windows-x86_64.zip` is portable: unzip anywhere and run.

**macOS** (Apple Silicon `arm64` and Intel `x86_64`)
- Open `Harness-VERSION-macos-ARCH.dmg` and drag `Harness.app` to Applications. The `harness` command
  line tool is inside the app: `ln -s /Applications/Harness.app/Contents/MacOS/harness /usr/local/bin/harness`.
- The builds are **unsigned and not notarised**, so Gatekeeper blocks the first launch: right-click the
  app and choose Open, then confirm (or run `xattr -dr com.apple.quarantine /Applications/Harness.app`).
- `harness-VERSION-macos-ARCH.tar.gz` holds both binaries for a portable install.

**Linux** (x86_64)
- Debian and Ubuntu: `sudo apt install ./harness_VERSION_amd64.deb` (installs to `/usr/bin` with a launcher entry).
- Any distribution, no root: extract `harness-VERSION-linux-x86_64.tar.gz` and run `./install-user.sh`.
  It installs to `~/.local/bin` and writes `~/.local/share/applications/harness.desktop`;
  `./install-user.sh --uninstall` removes both. Make sure `~/.local/bin` is on your PATH.
- The same archive also works portably: run `harness` and `harness-gui` straight from the folder.

Packaging sources live in `packaging/`; the workflows are in `.github/workflows/` (`ci.yml` on every
push and pull request, `release.yml` on a `v*` tag: it first runs the same checks, then publishes a
draft release). Windows CI runs the full suite; the tests that need Unix shell-script fakes
(claude, ssh, scp) are `cfg(unix)`-gated.

## Build and test

    cargo build
    cargo test
    cargo clippy --all-targets -- -D warnings
    cargo fmt --check

Tests use a fake `claude` script; set `HARNESS_CLAUDE_BIN` to run a different binary. Other
environment: `HARNESS_CATALOGUE_URL` (catalogue URL or `file://` path), `HARNESS_CLAUDE_VERSIONS`
(Claude versions directory), `HARNESS_WATCH_MS` (watch interval), `XDG_CACHE_HOME`, `HARNESS_SSH_BIN`, `HARNESS_SCP_BIN`, `HARNESS_REMOTE_BIN` (harness path on the host),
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
    harness rpc                                                    JSON-RPC on stdin/stdout (what `remote` runs on the host)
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
    harness task add TITLE [--body T] [--workflow standard] [--milestone M] [--review-group G] [--review none|light|full] [--ui] [--model FAMILY] [--tools A,B] [--skills S,T] [--mcp M]   task list [--state S] | show ID | rm ID
                                                  --tools/--skills/--mcp scope the task (least privilege): its call gets the role's tools
                                                  narrowed to those, the skills inlined, the servers attached up front
    harness task move ID STATE [--note N]         task approve ID [--note N] | reject ID --note N
    harness task thread ID [--follow] [--json]    the task's message board: attempts, signals, checks, transitions, notes
    harness task note ID TEXT                     owner feedback: into a session working on the task, else its next dispatch
    harness board [--json] [--watch]              kanban: a column per workflow state, a card per task (green done, yellow
                                                  in progress, red failed/blocked, grey queued); --watch prints on every change
    harness flow run ID | --all                   run tasks through their workflow; --all also runs each review group's red team once its last task is done
    harness plan REQUEST [--flow quick|standard|full|auto]   planner splits a request into tasks (--flow forces the tier)
    harness ui-check [PATHS] [--theme DIR] [--floor PX]      UI style lint (UI-10/11/15/17/36/72/81); exit 1 on findings
    harness design tokens | base | shell | shots  print the UI guide's tokens.css / base.css / starter page / the Playwright screenshot spec
    harness design kit DIR [--force]              write the whole house-style kit (guides, cards, web, MUI and egui themes, README, NOTICE)
    harness retro [--since YYYY-MM-DD]            council retrospective -> .harness/retros/<date>.md
    harness models                                families: newest model, context, prices, pins, availability
    harness models pin FAMILY [--role AGENT]      write the resolved id into harness.toml (or the agent's file)
    harness models unpin [FAMILY] [--role AGENT]  back to the family
    harness canary <model> [--budget USD] [--max TOKENS] [--tries 3] [--step 25000] [--hard]
                                                  find the context size where instructions slip (costs money; works in any folder, with a built-in filler corpus)
    harness canary --accept <model>               write the saved recommendation to [compaction.<model>]
    harness fingerprint                           probe input tokens per call; report drift versus the last CLI version
    harness context [--session ID] [--profile ask|research|build] [--json]
                                                  what fills the context window: exact total, measured overhead (one cheap
                                                  cached probe, of the profile the session last used unless --profile says),
                                                  estimated split (≈), auto-compact setting, last compaction
    harness advise [--since YYYY-MM-DD]           recommendations from runs, transcripts, prices and file sizes
    harness stats [--by model|agent|state|tool|escalation] [--since YYYY-MM-DD]

### For front ends

The TUI and the egui app render data that `harness-core` provides: `board::snapshot`, `events::watch`
(`WsEvent`: task_changed, thread_appended, dispatch_recorded, session_event, reload_needed,
context_changed), `actions::{move_to, approve, reject, retry, run_now, note}`,
`conversation::for_task` and `thread::read`. See "Board, thread and events" in docs/DESIGN.md.

Run `harness` with no subcommand for help.
