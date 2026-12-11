# prism

> Formerly "Harness". On first start Prism moves the old folders (`.harness/` in a workspace, and the
> per-user state, trust, cache and GUI settings folders) to their `prism` names, once, and only when
> the new one is missing. `HARNESS_*` environment variables still work as fallbacks for `PRISM_*`, and
> topic files written with `<!-- harness-turn -->` are still read. Hooks that call the old `harness`
> command stop working: re-run setup (`prism init`) so they call `prism`. The older PRISM v1 tool also
> installs a `prism` command; do not install both on the same PATH.

A lean, workspace-scoped coding prism around the Claude Code CLI, written in Rust. It runs
`claude -p` with a minimal system prompt and four tools, loads MCP servers, skills and subagents
only from `<workspace>/.prism/`, and records every call (tokens, cache, cost, tools). See
`docs/DESIGN.md` for the full design.

Context is lazy: the system prompt carries a manifest of skills, rules, memory, design guides and MCP
servers, and the agent loads an item with `prism ctx load <name>` when it needs it. MCP servers are
attached only when enabled for a session. The owner pack (`[packs] owner = true` in the user settings file, off by default) adds the built-in design guides (`design:ui`, `design:markdown`,
`design:egui`, `design:usability`), which can be overridden per workspace in `.prism/design/`. `prism init` records the project's UI type (`[design] ui`), and for a UI project the agent starts from the house-style kit (`prism design kit DIR`).

Everything a model reads is an editable markdown file under `.prism/` (the system prompt, the
run and council prompts, every canary question); `prism init`
writes the defaults and never overwrites them, `/reload` picks up edits, and a test fails if prose is
hardcoded in Rust. See `docs/DESIGN.md` ("Everything is external").

Subagents are on by default: `prism init` writes `worker` (sonnet) and `explorer` (haiku), and the
system prompt tells the main agent to split larger work into self-contained briefs and orchestrate,
keeping its own context small. Claude Code's built-in subagent types are denied, so only the
workspace's are offered. Delete the two files to turn it all off. See `docs/DESIGN.md` (Subagents).

Models are never hardcoded: a family (`sonnet`) floats to the newest catalogue model, a full id is
pinned (`prism models pin`). The Claude CLI can be pinned to an installed version, a fingerprint
probe reports when an update changes the per-call input, `/reload` and `chat --watch` re-read the
workspace without a restart, and `prism advise` recommends changes from the recorded runs. See
`docs/DESIGN.md` (Models, Claude CLI pinning, Reload, Advisor).

Chat turns are plain questions by default (read-only tools Read, Grep and Glob; no subagents, the project rules left in the manifest);
`/web QUESTION` runs a research turn with Claude Code's `WebSearch` and `WebFetch` plus `Read` (and the servers
in `[modes] research_mcp`, for that turn only), with web content treated as data. `model = "auto"` means
the small model of `[route]`. A change of profile between messages restarts the live session with `--resume`
(one uncached turn, noted in Logs only). `prism context --profile ask|research` measures each profile's
fixed overhead.

Compaction defaults to 200000 tokens for models without a price tier (Haiku keeps its tier rule),
lowered by a measured canary failure, and overridable per agent or model. `prism context`
shows what fills a session's window, as a panel the TUI and egui can render from `--json`. See
`docs/DESIGN.md` (Compaction, Context panel).

The core library is `crates/prism-core`, the CLI and terminal UI `crates/prism`, the desktop app
`crates/prism-egui`. `prism run` is the one run: owned call, gates (see
`docs/DESIGN.md`, "Run").

## Terminal UI

`prism` with no subcommand opens the TUI (without a terminal it prints the help). It only renders
what `prism-core` provides. Four views, each with a status line (model and its source, context %,
session cost, advisor hints, signed-in state, reload/watch indicator):

| View | What it shows |
| --- | --- |
| 2 Chat | live session; type while the agent works (a message sent mid-turn shows `[queued]`); streaming text; tool calls collapsed |
| 3 Runs | dispatch table (time, agent, model, tokens, cost, guard/compaction marks) and totals by model |
| Context panel | the `prism context` panel: % used, auto-compact, categories (`≈` = estimate), expandable lists |
| 4 Settings | MCP servers, subagents, skills, extensions (trust), models (pin/unpin), memory, options; reload all |

Keys. Everywhere: `F1`-`F4` switch view, `F6` context, `F7` logs, click a tab, `Ctrl+Q` quits; outside the chat
also `1`-`4`, `Tab`, `Shift+Tab`.
- Chat: `Enter` sends (or, with an empty input, expands/collapses the selected tool call; `Up`/`Down`
  select one); `PgUp`/`PgDn`/wheel scroll; `Esc` never interrupts; `Ctrl+C` asks "Interrupt the running
  turn? (y/n)". Slash commands: `/remember FACT`, `/reload [item|all]`, `/skill:x`, `/rules:x`,
  `/design:x`, `/memory`, `/mcp:x`, `/model [name]`, `/interrupt`, `/help`, `/quit` and extension commands.
- Runs: `Up`/`Down`/`PgUp`/`PgDn`, `r` reloads. Context: `Up`/`Down`, `Enter` expand, `r` recompute.
- Setup: `Left`/`Right` list, `Up`/`Down` item, `a` add (`NAME | description`; MCP: `NAME CMD [ARGS]` or
  `NAME URL`), `d` remove (asks y/n), `t` trust extensions, `p`/`u` pin/unpin a model family, `R` reload all.
- Sign-in: at start `claude auth status --json` is read (only `loggedIn`). When false the banner "Not
  signed in to Claude. Press S to sign in." shows; `S` leaves the alternate screen, runs
  `claude auth login` in the full terminal, comes back and checks again.

Models show by default (`[ui] show_models = true`): the status line names the real model and effort
("Haiku 5.5 · Default"), Runs show totals by model, and the Models list is offered. Settings, Options,
"Show models: on/off" flips the key in prism.toml.

Tests drive the real app with keys and a fake `claude` and render to ratatui's `TestBackend`; each
asserted frame is written as an SVG to `target/tui-shots/` (`PRISM_TUI_SNAPSHOT_DIR` changes the folder).

## Remote development
Sessions can run detached (`prism session start`, `prism chat --detached`) and on another machine
over SSH (`prism remote chat HOST:PATH`): the session keeps running when you disconnect and
`remote attach` replays what you missed. The host can run Linux, macOS or Windows: the client only runs `ssh HOST prism rpc` and speaks JSON over it. It uses your system `ssh` and `~/.ssh/config`, never handles
passwords, never copies credentials, and installs prism on the host only when you ask
(`prism remote install HOST`). `remote stop` ends a session; `remote logs --follow` ends with the run and its exit code. See `docs/REMOTE.md`.

## Desktop app

`prism-gui` (crate `crates/prism-egui`, egui/eframe 0.35) is the app for people who would rather
not use a terminal: no flags, plain-English messages, buttons. Build it with `cargo build --release -p
prism-egui`; keep `prism-gui` and `prism` in the same folder (the agent's `prism ...`
commands are found next to the app). A "Details" switch in the status bar shows what the app is doing
underneath.

- **First run:** a welcome screen with "Open project…" (a native dialog through `rfd`'s desktop-portal
  backend, so no system libraries are needed to build; recent folders are kept in the user config
  folder). Then sign in: the app checks `claude auth status --json` (only `loggedIn` is read). If
  nobody is signed in, "Sign in with your Claude account" runs `claude auth login` with piped input,
  lets it open the browser, offers "Open sign-in page" (the first `https://` URL in its output, kept in
  memory only) and an optional "Paste the code" field, and polls every 2 s until it says "You're signed in".
  If no URL shows up within 10 s it offers "Sign in using the terminal". A folder without `.prism/`
  gets "Set up this folder".
- **Chat** (live session; typing while the agent works says "Queued - will be read at the next step";
  tool calls are collapsible cards; Stop asks first), **Dashboard**, **Runs**, **Context**
  (Claude desktop style numbers from `context::breakdown`, with a per-model auto-compact override written
  to `prism.toml`) and **Settings** (sections in the side panel: memory, MCP servers, subagents,
  skills, extensions with a trust button, options, "Reload everything").
- The chip under the answer box names the model and effort ("Auto · Default", "Sonnet 5.5 · High"),
  and each answer says which model gave it;
  Settings > Options > "Show models" hides it.
- Light and dark themes, keyboard and screen-reader names throughout.

Tests (`cargo test -p prism-egui`) drive the real app with `egui_kittest` against a fake `claude`
and write one PNG per step to `target/egui-shots/` (software Vulkan, lavapipe, is enough).

## Web app (phone)

`prism web start` serves Prism to a phone or browser (or turn it on in Settings > Remote access in
any Prism window; whichever Prism is open hosts it, and the others say so). Pick how it is
reached: **Over Tailscale** (the default; `https://NAME.TAILNET.ts.net:6080/`, no code needed),
**By IP** or **By hostname** (the phone types a 6-digit pairing code shown in Settings once per
browser). Use "Add to Home Screen" for a full-screen app. Home lists the projects (Needs you first,
filter chips); tapping one opens its Chat, which joins the running session or starts one with your
first message, streams the answer and reconnects by itself when the server restarts.
`prism web stop|restart|status` do what they say. The old `prism web --listen 100.x.y.z:6080`
still works (no pairing: listen on a private address you trust; `0.0.0.0` is refused unless you
add `--any`). Over Tailscale (HTTPS) the phone can also get notifications when Prism needs you or a
run finishes or fails (Settings > Notifications; on iPhone, from the Home Screen app). See
`docs/REMOTE.md`, "Remote access".

## Install

Download from the GitHub Releases page; every release lists `SHA256SUMS`.

**Windows**
- `prism-VERSION-windows-x86_64-setup-user.exe` installs for the current user only: no admin
  rights, files in `%LOCALAPPDATA%\Programs\prism`, added to your user PATH.
- `prism-VERSION-windows-x86_64-setup-all-users.exe` needs admin (UAC prompt), installs to
  `%ProgramFiles%\prism` and adds the system PATH.
- Both put `prism.exe` and `prism-gui.exe` in place, add a Start-menu shortcut for the desktop app
  and register an uninstaller in Settings > Apps. Open a new terminal after installing so PATH is picked up.
- `prism-VERSION-windows-x86_64.zip` is portable: unzip anywhere and run.

**macOS** (Apple Silicon `arm64` and Intel `x86_64`)
- Open `Prism-VERSION-macos-ARCH.dmg` and drag `Prism.app` to Applications. The `prism` command
  line tool is inside the app: `ln -s /Applications/Prism.app/Contents/MacOS/prism /usr/local/bin/prism`.
- The builds are **unsigned and not notarised**, so Gatekeeper blocks the first launch: right-click the
  app and choose Open, then confirm (or run `xattr -dr com.apple.quarantine /Applications/Prism.app`).
- `prism-VERSION-macos-ARCH.tar.gz` holds both binaries for a portable install.

**Linux** (x86_64)
- Debian and Ubuntu: `sudo apt install ./prism_VERSION_amd64.deb` (installs to `/usr/bin` with a launcher entry).
- Any distribution, no root: extract `prism-VERSION-linux-x86_64.tar.gz` and run `./install-user.sh`.
  It installs to `~/.local/bin` and writes `~/.local/share/applications/prism.desktop`;
  `./install-user.sh --uninstall` removes both. Make sure `~/.local/bin` is on your PATH.
- The same archive also works portably: run `prism` and `prism-gui` straight from the folder.

Packaging sources live in `packaging/`; the workflows are in `.github/workflows/` (`ci.yml` on every
push and pull request, `release.yml` on a `v*` tag: it first runs the same checks, then publishes a
draft release). Windows CI runs the full suite; the tests that need Unix shell-script fakes
(claude, ssh, scp) are `cfg(unix)`-gated.

## Settings: user and project

Project settings live in `.prism/prism.toml` and go with the project. Settings that are yours (your
local inference server, which backends to use) live in your user file, `prism.toml` in the
preferences folder: `~/.config/prism` (`%APPDATA%\prism` on Windows). `prism doctor` prints where it is.
The project overrides the user file key by key, except `base_url`, `api_key_file` and `profile` of a model and
`command` and `cli` of a backend: only the user file may set those, so they never end up in git.
A portable copy can choose the folder with a `prism-settings.toml` beside the program containing
`prefs_dir = "some/folder"`; your state then lives in its `state` subfolder.

## Build and test

    cargo build
    cargo test
    cargo clippy --all-targets -- -D warnings
    cargo fmt --check

The web app's browser run (phone size, fake `claude`, screenshots in `target/web-shots/`) needs node
with `playwright` on `NODE_PATH`: `crates/prism/tests/web-e2e/run.sh`. `cargo test` does not run it.

Tests use a fake `claude` script; set `PRISM_CLAUDE_BIN` to run a different binary. Other
environment: `PRISM_CATALOGUE_URL` (catalogue URL or `file://` path), `PRISM_CLAUDE_VERSIONS`
(Claude versions directory), `PRISM_WATCH_MS` (watch interval), `XDG_CACHE_HOME`, `PRISM_SSH_BIN`, `PRISM_SCP_BIN`, `PRISM_REMOTE_BIN` (prism path on the host),
`PRISM_STATE_DIR`, `PRISM_NO_TMUX`.

## Commands

    prism init                                  create .prism/ with the worker and explorer subagents (never overwrites)
    prism doctor                                backend, capability warnings, workspace, prompt size, argv, MCP, skills, agents
    prism ask <prompt> [--resume ID] [--model M]  stream one turn; prints session, tokens, cost
    prism chat [--resume ID] [--model M] [--watch]  live chat: type while the agent works (lines sent mid-turn print [queued]);
                                                  /remember FACT, /interrupt, /quit, /reload [item|all],
                                                  /skill:NAME /rules:FILE /design:NAME /memory (add to next message),
                                                  /mcp:NAME (attach an MCP server; restarts the session with resume)
    prism session start [--model M] | list | attach ID [--from SEQ] | stop ID    detached sessions; chat --detached = start + attach
    prism remote check|install|init|chat|attach|run|logs|stop|sessions HOST[:PATH]      see docs/REMOTE.md
    prism rpc                                                    JSON-RPC on stdin/stdout (what `remote` runs on the host)
    prism web start|stop|restart|status [--root DIR]             the phone and browser app (see "Web app")
    prism web --listen ADDR:PORT [--root DIR] [--any]              the same, the old way (no pairing)
    prism remember FACT                         append "- FACT" to .prism/memory.md (never automatic)
    prism memory [--numbered]                   print memory.md      prism forget N   remove line N
    prism ctx list                              print the manifest (one "- name: description" line per item)
    prism ctx load NAME                         print an item (skill:N, rules:FILE, memory, design:N); mcp:N asks to enable that server
    prism mcp add NAME [--env K=V]... -- CMD [ARGS]...
    prism mcp add-http NAME URL
    prism mcp list | rm NAME                    servers are listed in the manifest; none is attached by default
    prism agent new NAME --description D [--model M] [--tools a,b]
    prism agent list
    prism skill new NAME --description D
    prism skill list
    prism ui-check [PATHS] [--theme DIR] [--floor PX]      UI style lint (UI-10/11/15/17/36/72/81); exit 1 on findings
    prism design tokens | base | shell | shots  print the UI guide's tokens.css / base.css / starter page / the Playwright screenshot spec
    prism design kit DIR [--force]              write the whole house-style kit (guides, cards, web, MUI and egui themes, README, NOTICE)
    prism run REQUEST [--model M] [--blind] [--continue] [--unfrozen]   do the work in one session; the check judges the result
    prism retro [--since YYYY-MM-DD]            council retrospective -> .prism/retros/<date>.md
    prism models                                families: newest model, context, prices, pins, availability
    prism models pin FAMILY [--role AGENT]      write the resolved id into prism.toml (or the agent's file)
    prism models unpin [FAMILY] [--role AGENT]  back to the family
    prism canary <model> [--budget USD] [--max TOKENS] [--tries 3] [--step 25000] [--hard]
                                                  find the context size where instructions slip (costs money; works in any folder, with a built-in filler corpus)
    prism canary --accept <model>               write the saved recommendation to [compaction.<model>]
    prism fingerprint                           probe input tokens per call; report drift versus the last CLI version
    prism context [--session ID] [--profile ask|research] [--json]
                                                  what fills the context window: exact total, measured overhead (one cheap
                                                  cached probe, of the profile the session last used unless --profile says),
                                                  estimated split (≈), auto-compact setting, last compaction
    prism advise [--since YYYY-MM-DD]           recommendations from runs, transcripts, prices and file sizes
    prism stats [--by model|agent|state|tool] [--since YYYY-MM-DD]

### For front ends

The TUI and the egui app render data that `prism-core` provides: `events::watch`
(`WsEvent`: dispatch_recorded, session_event, reload_needed, context_changed), `dashboard`, `session`
and `context::breakdown`.

Run `prism` with no subcommand for help.
