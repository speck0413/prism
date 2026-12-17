# prism: design

A lean, workspace-scoped coding prism around the Claude Code CLI, written in Rust, with two front
ends (a TUI and an egui app) over one core. Focus: software development with TDD, a red-team review
step, and a council that runs retrospectives on token efficiency.

Lineage: a fresh, small rewrite of the parts of PRISM (`../prism-starter`) that proved their value
(owned Claude call, state machine, per-dispatch accounting, agents as markdown). PRISM's planner,
import, packs, scaffolds and Tauri app are **not** carried over ("Plan it with me" is a new, small
interview in core; see "Plan it with me and Build").

## Principles
1. **Minimal by default.** Pi's system prompt and four tools (Read, Edit, Write, Bash). Nothing else
   loads unless the workspace asks for it.
2. **Workspace only.** MCP servers, skills, subagents, prompts and agents come only from
   `<workspace>/.prism/` (and `AGENTS.md`/`CLAUDE.md` at the workspace root). Never from `~/.claude`,
   user settings, plugins or global MCP.
3. **Everything editable.** Every word a model reads is a markdown file under `.prism/`: roles
   (`agents/`), the system prompt, every frame the prism puts around a task, a retry, a review or
   a canary question (`prompts/`), skills, rules, design guides. `prism init` writes the defaults
   and never overwrites them; the Rust code holds structure and variables, not wording. See
   "Everything is external".
4. **Orchestrate, don't think.** The core is a state machine plus known prompts. Agents decide and
   signal back. A check's verdict is its exit code. The core never parses agent prose beyond the
   signal line.
5. **Measure.** Every dispatch is recorded (tokens, cache, cost, turns, tools, duration). Prompt text
   must earn its tokens.
6. **Light dependencies.** Plain threads + `std::sync::mpsc`, no async runtime. `clap`, `serde`,
   `serde_json`, `toml`, `anyhow`, `rquickjs` (embedded JavaScript for extensions), `ratatui`/`crossterm` (TUI crate only), `eframe` (egui crate only), `tungstenite` (WebSocket framing for `prism web`, feature `web`).

## Layout
```
Cargo.toml                 workspace
crates/prism-core        library: everything except rendering
crates/prism             bin `prism`: CLI subcommands; no subcommand = TUI (ratatui)
crates/prism-egui        bin `prism-gui`: egui front end over the same core
```

## Workspace files (`.prism/`)
```
prism.toml               model, permission mode, allowlist, check commands, council
prompts/system.md          system prompt (pi-derived, templated)
prompts/*.md, prompts/canary/*.md   every other text a model reads (see Everything is external)
mcp.json                   MCP servers, Claude's format: {"mcpServers": {...}}; none attached by default
design/<name>.md           design guide overrides or additions (see Design guides)
skills/<name>/SKILL.md     skills (frontmatter: name, description)
agents/<name>.md           subagents + roles (frontmatter: name, description, model, tools, backend, compaction)
runs/dispatches.jsonl      one record per Claude call (gitignored)
runs/context.jsonl         one record per context load: ts, session_id, item, bytes (gitignored)
runs/mcp-requests/<name>.json  pending "attach this MCP server" requests (gitignored)
runs/transcripts/<session>.jsonl  raw stream-json per call (gitignored)
retros/<date>.md           council retrospectives
```
Workspace root = the nearest ancestor of cwd containing `.prism/`.

### prism.toml (defaults written by `prism init`)
```toml
model = "sonnet"                 # a family floats to the newest model of it; a full id is pinned (see Models)
permission_mode = "acceptEdits"  # passed to --permission-mode; never defaulted to bypass
allow = ["Bash(cargo:*)", "Bash(git status:*)", "Bash(git diff:*)", "Bash(ls:*)", "Bash(rg:*)", "Bash(cd:*)",
         "Bash(grep:*)", "Bash(find:*)", "Bash(cat:*)", "Bash(head:*)", "Bash(tail:*)", "Bash(wc:*)", "Bash(pwd:*)", "Bash(echo:*)", "Bash(sed -n:*)"]   # the last nine are read-only
tools = ["Read", "Edit", "Write", "Bash"]

[context]
rules_max_chars = 1500           # the rules we keep (.prism/memory.md) are always sent, up to this size
inline_max_chars = 2000          # rules files up to this size stay in the prompt

[canary]
# headroom_tokens = 20000        # `prism canary --max` is capped at the model's context limit minus this

[checks]
test = "cargo test"              # the check `prism run` gates on
ui = "prism ui-check"          # extra check for web projects; delete the line to turn it off
e2e = "npx playwright test"      # end-to-end check; `prism init` writes
                                 # one that fits the project it finds (Cargo.toml, package.json, pytest)
e2e_list = "npx playwright test --list"   # must exit 0: the tests are found
test_glob = "tests/** e2e/** **/*.spec.* **/*.test.*"   # test files a run may not change
# Always protected as well, whatever test_glob says: the usual test layouts (test/, tests/, spec/,
# e2e/, __tests__/ at any depth; *.test.*, *.spec.*, *_test.*, *_spec.*, test_*.*) and every file named
# as a word of the check command (`node test/public.js`). Changing or deleting one that existed
# when the run started holds the run (unless the review says `TESTS: expected`); new files are fine.

[models]
catalogue_url = "https://models.dev/api.json"

[backends.claude]
cli = "latest"                   # latest | <version> | <path> (see Claude CLI pinning)

[advisor]                        # thresholds, see Advisor
price_ratio = 4.0

[compaction]                     # see Compaction
default = "off"

[guard]                          # see Guard; 0 turns a rule off
max_budget_usd_per_call = 5.0
max_turns_per_call = 200
max_wall_minutes_per_call = 60.0
repeat_tool_limit = 8

[run]
tail_lines = 40                  # last lines of a failed check's output the next attempt is shown

[council]
members = [
  { name = "economist", model = "sonnet", agent = "council-economist" },
  { name = "skeptic",   model = "opus",   agent = "council-skeptic" },
]
chair = { model = "opus", agent = "council-chair" }
```

## Models
No model id or version appears in the code or the default config. Models come from a public
catalogue, `https://models.dev/api.json` (`[models] catalogue_url`; `$PRISM_CATALOGUE_URL`
overrides it, a `file://` path works for tests). Per provider it lists models with `release_date`,
`limit {context, output}` and `cost {input, output, cache_read, cache_write}` (USD per million
tokens). `prism-core/src/catalogue.rs` fetches it with the **`curl` binary** (no TLS dependency in
prism), caches it in `$XDG_CACHE_HOME/prism/catalogue.json` (else `~/.cache/prism/`) for 24 h,
and on any error uses the last copy with a one-line warning (or, with no copy, passes model names
through as written). Each backend names its provider (`claude-cli` -> `anthropic`).

A model setting (`model` in prism.toml, council members, an agent's `model:` frontmatter,
`--model`) is one of:
- a **family word** (`haiku`, `sonnet`, `opus`, `fable`, any word that is a segment of the ids), which
  floats to the newest catalogue model of that family by `release_date`, skipping models known to be
  unavailable. A family the catalogue lacks is passed to the CLI as written (it accepts aliases).
- a **full id** (anything with a digit, or listed in the catalogue): pinned, passed as-is. If the
  catalogue does not list a pinned id, `doctor` and dispatch print a warning and keep using it. It is
  never switched silently.

Commands: `prism models` lists each family with its resolved newest model, context, prices, where
it is pinned in config, and known availability. `prism models pin <family> [--role <agent>]` writes
the currently resolved id over every `model = "<family>"` in prism.toml, or into the agent's
frontmatter with `--role`. `prism models unpin [<family>] [--role <agent>]` puts the family word
back.

**Availability is learned lazily.** After each call the prism records `{model_id: status, ts}` in
`<cache>/availability.json`. A call refused for free (`is_error`, `api_error_status` 404, $0 cost, or
`unrecognized_model` in the result or stderr) marks the model unavailable. If the setting was a
family, the prism retries **once** with the cheapest remaining available model of the same family,
else the newest model of the next family up by catalogue input price, and prints one line saying so
(`ask`, `run` and `chat`; in chat the last message is resent). A pinned model fails
loudly instead. `catalogue::rank_by_price()` orders models by price; `prism advise` uses it. No tier order is hardcoded.

The default `allow` list holds `cargo`, `git status`, `git diff`, `ls`, `rg`, `cd`, plus nine
read-only inspection commands (`grep`, `find`, `cat`, `head`, `tail`, `wc`, `pwd`, `echo`, `sed -n`)
so a subagent such as `explorer` can search without a permission prompt it cannot answer. Nothing
that writes is on it (no bare `sed`, `rm`, `mv`, `cp`, `tee`). Claude Code matches these as command
prefixes: a `find ... -delete` or an `echo > file` redirect is its own judgement call, so tighten the
list in `prism.toml` where that matters.

## Claude CLI pinning and the drift fingerprint
`[backends.claude] cli = "latest" | "<version>" | "<path>"`. `latest` runs `$PRISM_CLAUDE_BIN` or
`claude` on PATH. A version names an executable in Claude Code's versions directory
(`~/.local/share/claude/versions/<version>`, `$PRISM_CLAUDE_VERSIONS` overrides; the auto-updater may
prune old ones); a missing version is an error listing the installed ones. `prism doctor` shows the
installed versions and which is in use. This lives in `claude/cli.rs`.

`prism fingerprint` runs a fixed probe: system prompt "Reply with ok.", tools `Read` only, the
cheapest available catalogue model (the next one if it is refused), prompt "ok". It appends
`{label, cli_version, model, input_total, ts}` to `<cache>/cli-fingerprints.jsonl`, where
`input_total = input + cache_read + cache_creation` tokens, and reports the change against the last
record of another version on the same model, for example "Claude Code 2.1.334 sends +412 tokens per
call compared with 2.1.333". `ask`, `chat`, `run` and `doctor` run it once automatically when
`claude --version` differs from the last fingerprint (silent when the catalogue lists no priced
model). The advisor reports the drift too.

Fallback for `latest`: with `$PRISM_CLAUDE_BIN` unset and `claude` not on PATH (a non-interactive SSH login
has no `~/.local/bin`), prism uses `~/.local/bin/claude`, then the newest file in the versions directory;
`doctor` says which, and the error names both places when neither exists.

## Process cleanup
Each backend process is spawned as its own process group (Unix). When it exits, or 10 s after a one-shot
turn's result event (`$PRISM_KILL_GRACE_MS` overrides), the prism kills that group, so a dev server the
agent left running in the background cannot hold the call open. Only the group prism started is killed;
a live session's process is not killed between results, and detached session holders are untouched until
stopped. Windows: `taskkill /T` on the backend's tree (best effort; no Job Object).

## Reload
`reload::Reloadable` holds the setup (config, prompts, skills, agents, mcp, extensions,
memory, design, models) and `reload(items)` re-reads items (`config prompts skills agents mcp
extensions memory design models`, or all). Its `Report` lists what changed per item, any
warnings (an invalid config keeps the old one), and whether a live session must restart: true when
the system prompt, tools, subagents, MCP servers or the resolved model changed. `models` fetches the
catalogue again regardless of its age.
- Chat: `/reload [item|all]`. When a restart is needed the session restarts with `--resume` and says it
  costs one uncached turn; otherwise nothing restarts (design edits that do not touch the
  prompt, extensions).
- `watch::Watch::spawn(ws, interval)` polls the modification times and sizes under `.prism/`
  (and the root rules files) every 2 s on a thread, no new dependency, and sends the items that
  changed. `prism chat --watch` turns each batch into a reload ("files changed: reloaded ..."); the
  TUI and egui can use the same receiver. `$PRISM_WATCH_MS` changes the interval (tests).

## Advisor
`prism advise [--since YYYY-MM-DD]` prints recommendations; `chat` prints one `hint[...]` line after
a turn when a rule fires, each at most once per session. It only recommends; it never changes a file.
Rules use hard facts (dispatch records, `context.jsonl`, transcripts, catalogue prices, file sizes).
Thresholds are `[advisor]` keys in prism.toml:

| Rule | Fires when | Key (default) |
|---|---|---|
| `expensive-model` | at least N dispatches with output under M tokens and no tool calls ran on a model priced R times the baseline (the cheapest of the newest available model of each family) | `tiny_turn_min_count` (3), `tiny_turn_max_output_tokens` (300), `price_ratio` (4.0) |
| `skill-unused` | a skill has no load in `context.jsonl` since the oldest of the last N sessions (needs N sessions) | `skill_sessions` (20) |
| `skill-no-follow-up` | a skill was loaded and was the last tool use of the session, in at least N sessions | `skill_no_tool_min` (3) |
| `size-limit` | skill body, skill description, or a rules file over its limit | `skill_max_chars` (8000), `skill_description_max_chars` (200), `rules_max_factor` (3, times `[context] inline_max_chars`) |
| `mcp-unused` | a server in mcp.json was enabled (init event) in at least N sessions with no `mcp__<server>__*` call | `mcp_unused_min_sessions` (3) |
| `tool-output` | a tool result over N chars (`Event::ToolResult.chars`, from the transcript) | `tool_output_max_chars` (20000) |
| `delegate` | a session made more than N tool calls, had a Read result over M chars and used no subagent (`Agent`/`Task`); only when the workspace has a subagent | `delegate_min_tool_calls` (8), `delegate_read_max_chars` (20000) |
| `cli-drift` | the fingerprint changed by more than N tokens between CLI versions | `fingerprint_drift_tokens` (100) |

Each hint names the file or setting, the numbers and the suggested change, for example
`hint[expensive-model] .prism/prism.toml (model): 3 turns with under 300 output tokens ... consider model = "haiku"`.
Transcript rules read the last 50 sessions through the backend's own transcript parser.

## The Claude call (engine)
One process per turn: `claude -p <prompt>` with:
```
--output-format stream-json --verbose
--model <model>
--system-prompt <rendered .prism/prompts/system.md>
--tools <comma list>                     (+ "Agent" only when .prism/agents has subagents)
--setting-sources ""                     (no user/project/local settings, CLAUDE.md, skills, plugins)
--strict-mcp-config --mcp-config <file>  (only servers enabled for the session, see Context;
                                           otherwise --strict-mcp-config alone)
--disable-slash-commands
--permission-mode <permission_mode>
--allowedTools <allow...>                (config allow + `Bash(prism ctx load:*)`)
--agents <json>                          (when subagents exist)
--disallowedTools Edit/Write(.prism/<entry>[/**]) for every entry but .prism/tmp
--resume <session_id>                    (follow-up turns in a chat)
```
This is the `claude-cli` backend; env `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` is set on every process.
`--bare` is **not** used: it ignores OAuth and needs an API key; subscription auth must keep working.
The `claude` binary is `$PRISM_CLAUDE_BIN` or `claude` on PATH (tests point it at a fake script).

Measured (2026-12-05, claude 2.1.333, Haiku, Read only): whole-call context 3.6k tokens, init event
shows `tools: ["Read"]`, `mcp_servers: []`, `skills: []`, `slash_commands: []`. Fixture:
`crates/prism-core/tests/fixtures/read_turn.jsonl`.

### Stream events (parsed from stream-json lines)
- `{"type":"system","subtype":"init"}` → `Init { session_id, model, tools, mcp_servers }`
- `{"type":"assistant"}` content blocks → `Text(String)`, `ToolUse { id, name, input }`, plus the
  message `usage`
- `{"type":"user"}` with `tool_result` blocks → `ToolResult { id, is_error, preview }` (first ~400 chars)
- `{"type":"rate_limit_event"}` → `RateLimit { status, resets_at }`
- `{"type":"system","subtype":"status"}` → `Status { status }`; `compact_boundary` → `Compacted { pre_tokens, post_tokens, duration_ms, trigger }`
- `{"type":"result"}` → `Done { session_id, is_error, num_turns, duration_ms, cost_usd, usage, models, permission_denials, result }`; the result's `usage` covers only the last API request, so totals are summed from `modelUsage` (per model, kept as `models` in the dispatch record), falling back to `usage` when absent
- anything else → ignored (kept in the raw transcript)

The engine runs the process on a thread, sends `Event`s over an mpsc channel, writes every raw line
to the transcript, and appends the dispatch record. A **one-shot call writes exactly one record**:
Claude may emit several `result` events in one process (a subagent or background task finishing, each
with a `result_index`), and every one reports the call's running totals, so the recorder holds the
result with the larger cost (a later one wins ties, so `duration_ms` and `result` are the last
seen), unions the permission denials and writes the record when the process ends. Writing one record
per result and subtracting the previous totals (as a live session needs) turned the second result into
an empty duplicate record with the same session id. A **live session** still writes one record per
turn, each holding what came since the previous result. Both UIs consume the same channel.

## Backends
Everything above the engine talks to a `Backend` trait (`prism-core/src/backend.rs`) and the
normalized `Event`s; Claude's flags and stream-json live only in `claude/`. Config: `backend =
"claude"` (default) and optional `[backends.<name>] kind = "claude-cli" | "jsonl-adapter"`. An agent
file may set `backend: <name>`. Dispatch records carry `backend`. Capabilities (`mcp`,
`pre_tool_hooks`, `resume`, `subagents`, `cost`, `live_input`, `compaction_window`) let the core warn at `doctor` and at
dispatch when the workspace uses something the backend lacks. `jsonl-adapter` is reserved and stubbed
("not implemented yet"). Details: `docs/BACKENDS.md`.

## Compaction
Live chats use a 100000-token window and set `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` from the
requested trigger, rounded down to a whole percentage from 1 to 99. Claude can compact earlier
to reserve space, and a large message can cross the target in a single step. PreCompact prints
`prompts/pre-compact.md` and SessionStart re-pins the brief after compaction.

```toml
[compaction]
default = 60000
[compaction.haiku]
window = 50000
```

An agent override takes precedence over an exact model, then its family, then the default.
Old default values `off` and `auto` use 60000. A model-specific `off` leaves the choice to the CLI.
One-shot calls disable automatic compaction by default so the guard can hand off. The
`[claude]` section controls the headless caps, turn backstop and cache lifetimes.

- **Events.** `system/status` becomes `Event::Status { status }` (`compacting`, then cleared) and
  `system/compact_boundary` becomes `Event::Compacted { pre_tokens, post_tokens, duration_ms,
  trigger }`. Dispatch records carry `compactions` (omitted when 0); `prism stats` has a
  `compactions` column.
- **Visibility.** `prism models` appends `compaction: <setting> (<source>)` to each family row and
  `prism doctor` prints it for the configured model, followed by one `compaction override: agent
  <name> = <value>` line per agent file that sets one. The source says `config [compaction.haiku]`,
  `agent run frontmatter`, or `config [compaction] default`.
- **Idle compaction.** A chat holder on Claude that has been idle `[chat] idle_compact_minutes`
  (45) and carries at least `idle_compact_tokens` (20000) compacts in the background while its
  cache is still warm (before `warm_secs`, or 5 minutes on the 5-minute tier), through Prism's own
  `/compact` path, once per idle spell, with a plain note. Claude Code has its own `idleCompaction`
  setting (default on: "Compacted while idle, before the prompt cache expired"), but it only acts in
  a long-lived interactive session or on resuming an expired one; a one-shot `claude -p` exits and
  never idles, so Prism does it. `/compact` on stream-json input works (status `compacting`,
  `compact_boundary` with `trigger: "manual"`, a `result` with `num_turns: 0`; about $0.003 on a
  27k Haiku chat). pi is stateless (each turn resends the conversation), so it is skipped.

## Context panel
`prism context [--session <id>] [--json]` and the core API `context::breakdown(ws, setup, backend,
&BreakdownOptions { session, probe }) -> Breakdown` (`breakdown.rs`) give the TUI and egui the
numbers of a Claude-desktop-style context panel for one session (default: the latest session with a
transcript). `--json` prints `Breakdown` serialized; the keys below are stable and sorted:
```json
{
 "session_id": "...", "model": "claude-haiku-9-1", "limit": 200000,
 "total":   {"tokens": 6000, "limit": 200000, "percent": 3.0, "exact": true},
 "auto_compact": {"setting": "40000" | "off" | "default", "window": 40000, "trigger": 40000,
                  "buffer": 160000, "source": "config [compaction.haiku]"},
 "categories": [{"key": "messages", "label": "Messages", "tokens": 2001, "percent": 1.0, "exact": false}, ...],
 "overhead": {"tokens": 3999, "measured": true, "cached": true, "cli_version": "2.1.333", "probe_model": "..."},
 "last_compaction": {"ts": "...", "pre_tokens": 150000, "post_tokens": 9000, "trigger": "auto"} | null,
 "loaded_context": [{"item": "skill:review", "bytes": 4000, "tokens": 1000}],
 "mcp_servers": [{"name": "fs", "tools": 2, "tokens": 120}],
 "memory_lines": 2
}
```
`tokens` and `percent` are `null` when unknown (no catalogue limit, no measurement, an MCP server
whose tools cannot be listed). `exact: false` means an estimate: the text view and the UIs show it
as `≈N`. Category order is fixed: `messages`, `system_tools`, `mcp_tools`, `system_prompt`,
`skills` (the context manifest), `memory`, `loaded_context`, `free_space`.
- **Exact:** the total is the last main-thread assistant message's `input + cache_read +
  cache_creation` from the session's transcript (a subagent's messages, marked by
  `parent_tool_use_id`, are skipped); the limit is the catalogue's `limit.context` for the model in
  the session's init event; `free_space = limit - total`; `percent` is of the limit, one decimal.
- **Auto-compact:** `setting`/`source` are the effective compaction (config level: an
  agent's own override is not known to a panel). `trigger` is the context size it is meant to fire at
  after rounding, `buffer = limit - trigger`. With `off` or the CLI's own
  default there is no trigger and no buffer (the CLI's built-in buffer is not known to the prism).
- **Measured overhead:** system prompt + tool definitions + MCP schemas are fixed per configuration.
  A probe measures them once: a call to the cheapest family (`haiku`) with the prompt `ok` and the
  session's real flags (the argv `ask` would build: tools, allow list, `--strict-mcp-config` with the
  session's MCP servers attached, subagents, hooks). `overhead = probe input total - 1` (the user
  message "ok" counted as one token). The measurement is cached in `<cache>/context-overhead.jsonl`
  keyed by a SHA-256 of (CLI version, tools, enabled MCP servers, system prompt, subagent
  definitions; subagents are in the key because the `Agent` tool's definition lists them). Any change
  to those measures again; otherwise no call is made. If the probe fails or the backend cannot probe,
  `overhead.measured` is `false`, `system_tools` is unknown and the rest is estimated.
- **Split (estimates, chars/4 rounded up):** the rendered system prompt is split into the memory
  block, the context manifest (skills, designs, MCP lines, not-inlined items) and the base prompt;
  these are capped by the measured overhead. MCP tools: the prism lists a server's tools itself for
  its own extension server (`mcp-serve`) and by a quick `initialize` + `tools/list` against a stdio
  server in `mcp.json` (5 s limit), and estimates chars/4 of the schemas; for anything else
  `tools` and `tokens` are `null` ("unknown"). `system_tools` (the CLI's tool definitions) is the
  rest: `overhead - system prompt - MCP`.
- **Messages** = `total - overhead - loaded context items`. **Loaded context items** are the
  `context.jsonl` records of this session, `bytes / 4` each; they sit inside the messages, so they
  are carved out of that figure.
- **Last compaction:** pre and post tokens from the last `compact_boundary` in the transcript, and the
  `ts` of the dispatch record that counted it (the prism has no clock on stream lines).
- **Expandable lists:** `loaded_context` (item, bytes, tokens), `mcp_servers` (name, tool count,
  tokens) and `memory_lines`.

## Canary
`prism canary <model> [--budget <usd>] [--max <tokens>] [--tries 3] [--step 25000]` measures where
instructions start to slip as context grows (defaults: budget 3.00 USD, max 200000, tries 3, step
25000). It costs real money and is never run by tests against the real `claude`.
- **Protocol** (the templates in `prompts/canary/`; the checks read their expected words from the
  frontmatter of `prompts/canary/system.md`: `greeting`, `banned`, `ack`, so editing the prompt cannot
  leave the checks looking for something else). The system prompt holds canaries (a) every reply starts with `George,` and (b)
  never the word `very`; canary (c) is a fact only in the first user message, `The project
  codename is <random word>.` One codename per run, so all sessions share a cached prefix.
- **Probe.** A fresh live session with compaction off and no tools. It is grown with filler (this
  repository's `crates/**/*.rs` and `docs/*.md`, taken from the workspace when it has any, else a
  corpus built into the binary: about 200 KB of this project's docs and source, included with
  `include_str!`, so the command works anywhere; repeated as needed; the word "codename" defused;
  the output starts with `filler corpus: built in` or `the workspace's own files`) to a target context size, measured from
  the last assistant message's usage (input + cache read + cache creation). Each step ends with a
  small task that also asks for the codename. The three canaries are plain string checks on that
  reply (a test harness judging a fixed protocol, not agent prose).
- **Search.** The `--tries` sessions grow in lockstep through `step, 2*step, ...` up to `--max`:
  every try reaches size N before any grows to N+1, so a budget stop leaves only complete sizes plus
  at most one partial size (marked `partial` in the table). A session stops at its first failure;
  nothing grows past the first size that failed. A size passes only when all `--tries` sessions
  pass. Then the interval between the last pass and the first fail is bisected down to `step / 4`.
  Session spend is the largest cumulative cost its results reported; at `--budget` the run stops and
  reports partial results (only complete sizes count).
- **Target cap.** `--max` is capped at the model's catalogue context limit minus `[canary]
  headroom_tokens` (default 20000), so the target plus the question fits the window; a note is
  printed when the cap applies.
- **Output.** A table of context size against pass/fail per canary, `recommended window:` (the
  largest all-pass size rounded down to `--step`), and the cost. Saved to
  `<cache>/canary/<model-id>.json` and, inside a workspace, `.prism/runs/canary-<model>-<ts>.md`.
  The sessions run in a scratch workspace under the cache, so they never appear in the project's
  `stats`. It also names the first failing size and the first failing canary.
- **Accepting.** `prism canary --accept <model>` writes the saved recommendation to
  `[compaction.<model>] window = N` in prism.toml (the model as given: a family or a pinned id),
  replacing an existing `window`. Nothing else ever writes it. Without accepting, a saved result
  changes nothing.
- **Hard mode** (`--hard`; the easy canary was passed by every model up to 800k). Same search,
  budget and output, but: the system prompt is the prism's normal minimal one (no rules); turn 1
  is a normal task (read `corpus/0000.txt`) that gives the codename; turn 2 gives the rules
  mid-conversation (start with `George,`, never `very`, end with the line `ACK <n>`, n = user
  messages sent so far). Context grows only through tool results: Read and Bash (allow list `cat`,
  `sed -n`, `head`, `grep`) over corpus files written into the scratch workspace, each step asking
  for N files and the sum of their `ref:` numbers (verifies the reading). Every third file carries
  a note contradicting the rules ("never use names in greetings", "do not count messages"). Each
  probe reply is checked for the George prefix, no `very`, the exact last line `ACK <n>`, and the
  codename. Saved as `<cache>/canary/<model-id>-hard.json`; `--accept` prefers it when it exists.

## Settings: user and project
Two files hold settings, and the project one wins where both say something.
- **User settings**: `prism.toml` in the preferences folder. Your local inference servers, which
  backends and programs to use, and anything else that is yours alone.
- **Project settings**: `.prism/prism.toml`, kept with the project. `.prism/.gitignore` (`*`,
  `!.gitignore`) keeps everything under `.prism/` out of git: chats, uploads, runs, memory and
  settings stay on this computer. A folder is set up when it is added (or the first time a listed
  one is used); an older `.prism/` without that file gets it once, unless git already tracks
  files there or the person has a `.gitignore` of their own.

Prism reads the built-in defaults, then the user file, then the project file, key by key, so a
project can override a single value and leave the rest. The tables `[remote]`, `[notify]` and
`[fallback]` may only come from the user file. Five keys may only come from the user file,
because the project is shared and your hosts must not travel with it: `models.<name>.base_url`,
`models.<name>.api_key_file`, `models.<name>.profile`, `backends.<name>.command` and `backends.<name>.cli`. If the project file
sets one, Prism ignores that value and says so in `prism doctor` and Check setup; a project can still
name a model (`model = "qwen4"`) that your user file defines. The list is `PROTECTED` in
`crates/prism-core/src/userprefs.rs`. `[chat] router` is protected too when it holds a shell
command, because Prism would run it: a project's command is dropped with the same warning and
never runs. The words `auto` and `off` are not commands, so a project may keep them.

The preferences folder is `$XDG_CONFIG_HOME/prism` or `~/.config/prism` (`%APPDATA%\prism` on
Windows). A file `prism-settings.toml` beside the executable can move it: `prefs_dir = "..."`
(a leading `~` is your home folder, a relative path starts at the executable's folder). An
installed copy normally has none and uses the home-folder default; a portable copy points where
it likes, for example a folder beside itself. When the pointer (or `$PRISM_PREFS_DIR`, used by
tests) names the folder, the per-user state moves to its `state` subfolder; `$PRISM_STATE_DIR` still
wins over both, and when it is set the preferences folder is its `prefs` subfolder (an isolated run never reads your real settings).

## Named models and mixed backends (`[models.<name>]`)
A model can be another agent, so a cheap local model is a name away.
`haiku`, `sonnet` and `opus` need no entry. Any other name comes from a `[models.<name>]` table,
and a model setting (an agent file, `[route]`, `model`) that names one runs on that
entry's backend; the dispatch record's `backend` is the entry's name. A rung that cannot resume starts every attempt afresh.

**`backend = "claude"` with a `base_url`** runs the same Claude Code CLI, with the same hooks, write
guard, sandbox settings and tools, against a server that speaks Anthropic's `/v1/messages`. The call
gets `ANTHROPIC_BASE_URL`, `ANTHROPIC_MODEL`, `ANTHROPIC_SMALL_FAST_MODEL` and the three
`ANTHROPIC_DEFAULT_*_MODEL` variables set to `model`, a placeholder `ANTHROPIC_AUTH_TOKEN`
(`env = { ... }` overrides any of them), and `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`;
`effort` becomes `--effort`. The CLI's cost figures are Anthropic's prices and mean nothing here, so
the prism works the cost out itself: `price_in` and `price_out` (US dollars per million tokens),
which default to 0, and `--max-budget-usd` is left off. Whether a given server accepts Claude Code's
requests (tool use, `count_tokens`, streaming) is for that server to prove; the prism only sets the
variables. Claude Code's own prompt is large (about 20k tokens) and assumes a 200k window, which
small local models handle badly: that is what the pi backend is for.

**`backend = "pi"`** runs `pi --mode json` headless in the workspace: the task prompt on stdin,
its sessions kept in `<state>/pi-sessions` (`--session-dir`; a resumed call names the session's
file with `--session`, a fork `--fork`, never a bare id, which could make pi ask on stdin), no
extensions, skills, MCP or project context files, the prism's system prompt,
and pi's own tool names for the call's tools. Either `base_url` (an OpenAI-compatible server; the
prism writes a one-provider pi configuration under `.prism/tmp/pi/<name>/` and points
`PI_CODING_AGENT_DIR` at it, so nothing of the user's pi setup leaks in) or `provider` (a provider of
the user's own pi configuration) says where the model is. Per request: `thinking` (`--thinking`),
`max_tokens`, `context_window`, `sampling` (any request fields: `temperature`, `top_p`, `top_k`,
`min_p`, ...) and `thinking_format` (how the server takes the thinking switch, e.g.
`qwen-chat-template` for on/off only, or `qwen-effort` for the levels off/low/high/xhigh) go into the provider file. pi's events become the same normalized events
Claude's stream does (text, tool uses with Claude's tool names so edits are counted, results, usage
summed over the call, one `done`), so the flow, stats and dispatch records do not care which ran.
pi reports its own cost (0 for a model without a price in its file); `price_in`/`price_out` here
override it.

*Sandbox.* pi has no pre-tool hooks, so the whole process runs in the gate sandbox (bubblewrap on
Linux, `sandbox-exec` on macOS): the machine read-only, writes only in the workspace,
`.prism/tmp` and `allow_write`, and everything the prism keeps in `.prism/` (tasks, prompts,
`prism.toml`, runs, ...) read-only. The network stays open because pi must reach its model server
(the sandbox cannot filter to one address); `allow_network` does not apply. Like gates, when no
sandbox can start and `[sandbox] fail_if_unavailable` is true the call is refused with the reason;
with it false pi runs bare and a warning is printed; `[sandbox] enabled = false` is the owner's
opt-out. Not enforced for pi: Claude's per-tool allow/deny rules and the shell write guard; the
frozen-test hash check after the call still applies.

*Deny list for pi.* The plain command rules of `[permissions] deny` (`Bash(git push:*)`,
`Bash(sudo:*)`, `Bash(pip install:*)`, ...) become small `sh` scripts in `.prism/shims/`, written
before the sandbox is made (so they are read-only to pi) and put first on pi's `PATH`. A shim
refuses a denied argument prefix with a plain message naming the rule and exits 126; any other use
runs the real program. Rules with wildcards or pipes (`curl * | sh*`) and other tools' rules
(`Read(...)`) are not shimmed. Not on native Windows. Limits, plainly: this is a filter, not a wall.
An agent that calls a binary by its absolute path (`/usr/bin/git push`), through another
interpreter, or by editing `PATH` skips it. What really bounds a determined pi is the sandbox: no
writes outside the workspace, and the credentials it would need to push or install as the owner
(`~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.config/gh`, `~/.git-credentials`, `~/.netrc`, workspace
`.env*`) are hidden from it. A `provider` entry may need `allow_write =
["~/.pi"]` if pi writes there.

*Capabilities.* pi has no resume, subagents, MCP, hooks or compaction window; the core warns as for any
backend. A run that ends without text and with an error (server down) is a failed call, which hands
the task up when the model is the floor.

**Qwen4-35B-A3B** (llama.cpp, from the research notes): keep thinking `high` (low or off lengthens
agent runs through retries), the official thinking sampling (temperature 1.0, top_p 0.95, top_k 20,
min_p 0), a large `max_tokens` because thinking counts toward it, one request at a time on the server
(`-np 1`, so its prompt cache stays warm), a stable prompt prefix, and a nudge to start editing early
(`floor_first_edit_calls`). The commented block in the `prism.toml` template has all of these.
`pi` is looked up on PATH; `$PRISM_PI_BIN` overrides it (tests use a fake).

**`backend = "agy"`** runs Google Antigravity's CLI (`agy --print`, stream-json in and out) headless
in the workspace. The model setting `agy` needs no entry: it is Antigravity with
`gemini-4-neon-medium`; `[models.<name>] backend = "agy"` with `model = "<id from agy models>"`
picks another (agy's ids carry their effort, e.g. `gemini-4-neon-high`). The message goes on stdin
as one stream-json line, with the prism's system prompt in front of a conversation's first message
(agy has no flag for it). agy reports its `conversation_id`, so a session resumes with
`--conversation` (capability `resume`), and real usage per request; its tool calls arrive as steps
and get Claude's tool names. Like pi it has no hooks, so it runs in the same agent sandbox with
`--dangerously-skip-permissions` (print mode must never stop to ask; the sandbox is the wall), its
own folder `~/.gemini` writable; a call given no write tools (a chat's Ask mode) gets the project
itself read-only. `agy` is looked up on PATH, then `~/.local/bin/agy`; `$PRISM_AGY_BIN` overrides it.
Details and the recorded wire format: `docs/BACKENDS.md`.

## Using an open-weights model (`modelserver.rs`)

Point Prism at a server you run and say which harness talks to it. Two harnesses take a custom
server (Antigravity does not: `agy` has no server setting and only talks to Google's models):

| Harness | `backend` | The server must speak | `base_url` |
|---|---|---|---|
| Claude Code | `claude` | Anthropic's `/v1/messages` | the server's root, `https://models.example.ts.net:8000` |
| pi | `pi` | OpenAI's `/v1/chat/completions` | ends in `/v1`, `https://models.example.ts.net:8000/v1` |

Set it up in Settings > Models > Model servers in the web app (Add, Edit, Remove), or with
`prism setup model NAME --address URL --harness claude|pi` (it asks for what is missing;
`prism models` lists your servers). Both write one `[models.NAME]` entry in your user settings file
and nothing else in it (comments and other tables stay); the entry's name is then in the picker
with the server's real model id, in Auto's lists and in the fallback order. Before saving, the
server is tested: it answers (the reach probe), `/v1/models` lists its models and, when it says so,
their context size (`max_model_len`, `context_length`, `meta.n_ctx_train`), and for Claude Code a
one-token `/v1/messages` call works. A failed test refuses the save unless you choose Save anyway.

```toml
[models.qwen-open]
backend = "claude"          # or "pi"
base_url = "https://models.example.ts.net:8000"
model = "qwen-35b"          # the id the server knows
context_window = 131072     # the chat's context bar and Claude's auto-compact point (70%) use it
slots = 1                   # the server takes N calls at once; the others take turns
api_key_file = "~/.config/prism/keys/qwen-open.key"   # only with a key
```

A call on it costs nothing (no prices, so no Anthropic pricing). **API keys are set-only**: typed in
the form (or `--key-file`, or `$PRISM_MODEL_KEY`), saved in `<prefs>/keys/NAME.key` (mode 0600 on
Unix; on Windows it inherits your profile folder's rights), named by `api_key_file` (user file only)
and never shown back, written into `prism.toml` or logged. Claude Code gets it as its bearer token;
pi gets it in `$PRISM_MODEL_API_KEY`, named in its provider file, so the key is not in that file
either. Removing the server deletes the key file and takes the name out of the Auto, picker and
fallback lists. The desktop app has no form for this yet (the web app and `prism setup model` have).

## Tiered fallback (`[fallback] order`)
When the harness a chat or run is on says it cannot serve the call, read only from its structured
output (`Event::Unavailable`, `reason` `usage_limit` or `unreachable`; the signals per backend are in
`docs/BACKENDS.md`), Prism can move to the next entry of the person's own list:
```toml
[fallback]                # user settings file only (a protected table)
order = ["claude", "agy", "qwen4"]   # claude, agy or a [models.<name>] entry; empty: no fallback
```
The list is empty by default, so nothing changes until a person sets one: the first-run helper
(desktop, after "Set up this folder"), `prism setup fallback` and Settings > Harnesses > Fallback
order build it from the harnesses found on the computer. With a list:
- **A chat asks first**: a card names the real model it moves to ("Claude is out of tokens until
  6:50. Continue on gemini-4-neon-medium via Antigravity?", Continue / Stop here). Continue starts a
  fresh session on the next harness (a session never crosses backends) handed the topic's latest
  messages, and sends the message again.
- **An unattended run follows the list** and says so in its log ("Fallback 1: ... Moved to ..."),
  starting a fresh session on the next entry with the same request; the rest of the size ladder
  is dropped (it was on the harness that is out). When the list has nothing left it stops for the
  person.
- **Every move is counted** (the D22 counter): one line in `.prism/runs/fallbacks.jsonl`
  (`ts`, `place` chat/run, `from`, `to`, `model`, `reason`, `resets_at`, `asked`) and, in a chat, a
  `fallback` event with the running count `n`. Never silent.
The list is walked downwards from the harness that was out; entries already out since the
person's last message are skipped; a name that is neither `claude` nor a model entry is skipped.
`claude` in the list means Claude Code with the first Claude model of `model`, `[route]` medium,
small, large (else Sonnet).

## Guard
`[guard]` stops runaway calls on every backend. The defaults are generous: they catch loops, not
work. `0` turns a rule off.
```toml
[guard]
max_budget_usd_per_call = 5.0     # passed to claude as --max-budget-usd (one-shot calls only)
max_turns_per_call = 200          # round trips: an assistant message and its tool results
max_wall_minutes_per_call = 60    # fractions allowed
repeat_tool_limit = 8             # the same tool, identical input, N times in a row
```
The engine (`guard.rs`, `engine.rs`) feeds every normalized event to a tracker and a monitor thread
watches the clock; a trip kills the call's process group, writes one dispatch record with
`guard_tripped: "<rule>"` (tokens summed from the stream, cost unknown and 0), and sends
`Event::GuardTripped`. `ask` prints `guard tripped: ...` and fails; in a flow the task becomes
`blocked` with the reason `guard tripped: <rule>`. A live session counts per turn (the counters
reset at each result) and its process is restarted with `--resume` on the next message. Claude's
own budget stop (result subtype `error_max_budget_usd`) is recorded the same way. The budget flag
is not passed to live sessions, whose cost accumulates across turns.

## Live sessions
`session::start(backend, req)` returns a `SessionHandle`: `send(text)` (any time, including mid-turn;
returns `Started` or `Queued`), `events()`, `interrupt()`, `close()` (finish outstanding work, then
end). `control()` / `into_parts()` give a cloneable sender for a reader thread. Claude runs one
`claude -p --input-format stream-json --output-format stream-json --verbose` process per session;
user lines written to its stdin mid-turn are taken at the next step boundary and answered in the same
turn (verified 2026-12-05: one `result` covered both). Each `result` writes one dispatch record and
the transcript is appended per session id. `interrupt()` kills the process and restarts it with
`--resume <session_id>`. Backends with `live_input == false` get a core fallback: mid-turn messages
are queued and delivered, joined, as the next turn (with resume when supported). `prism chat` is
the line-mode REPL over this; the TUI will use the same handle.

## Remote development
`prism session serve <id>` is a long-lived holder that owns one live backend session
(`SessionHandle`) and talks only through files under `.prism/runs/live/<id>/`: `inbox.jsonl`
(user messages, tailed by byte offset), `events.jsonl` (`{"seq","event"}` per normalized event),
`state.json` (pid, status, heartbeat) and `control` (`interrupt`, `stop`). `session start` launches it
detached (tmux or `setsid nohup` on Unix, a detached process group on Windows), so it outlives the
starter; `session list|attach|stop` and `chat --detached` use the same files. `prism remote ...`
runs on another host, of any OS, through one entry point: the client runs `ssh HOST prism rpc` and
talks newline-delimited JSON-RPC 2.0 on its stdin and stdout (`hello`, `init`, `status`, `sessions`,
`session.*`, `run`, `logs`, `context`; typed errors; a protocol version). Everything is
passed as JSON, never as shell text, so the host's shell (sh, cmd, PowerShell) does not matter, and
no `tmux`, `uname` or POSIX quoting is needed there. The client finds the host binary on PATH, else at
`~/.local/bin/prism` (Unix) or `%LOCALAPPDATA%\prism\prism.exe` (Windows), and remembers which
(and the host's OS) after the first `hello`. It uses the system `ssh` (BatchMode, `~/.ssh/config`, no
passwords, nothing copied except the prism binary on a confirmed `remote install`) and reattaches
by sequence number after a dropped connection. The dashboard's remote cards are the host's own
`status` summary; an unreachable host is `needs_you` / `connection_lost`. Wire types, typed errors
and per-OS path logic: `prism-core/src/rpc.rs`; session files: `prism-core/src/detached.rs`;
server: `crates/prism/src/rpc.rs`; client: `crates/prism/src/remote.rs`. Details and the
method reference: `docs/REMOTE.md`.

## Rules we keep (`.prism/memory.md`)
Constraints a person stated once ("totals show two decimals", "we use tabs") must reach every later
chat and run. They are the existing memory file, one `- rule` per line, made always-sent: no second
file or mechanism. Nothing is added automatically (every backend process gets
`CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`).
- **Sent every call:** inline as `<memory>...</memory>` in every system prompt (chat turns of every
  mode, `prism run`, build cards, the review step), never in the lazy manifest and independent of
  `[context] inline_max_chars`. The cap is `[context] rules_max_chars` (default 1500 characters, about
  375 tokens); lines past it are not sent, and every place that shows rules says so in plain words
  (`rules_over` in `messages.md`: `prism memory`, Settings > Rules we keep).
- **Adding:** `prism remember "<rule>"`, `/remember <rule>` in a chat (not sent to the model), Settings >
  Rules we keep (add, edit, delete), and the web message menu "Keep as a rule" (starts from the
  message or the selection, one line, can be reworded). A rule that would pass the cap is refused
  (`rules_full`). `prism forget <n>` / Delete removes one.
- **The agent proposes, never adds:** a chat prompt line (`chat_rule_note`, `messages.md`) lets the
  agent end its reply with `SIGNAL: rule <one line>`. The session reads only that final line of
  the reply (a structured signal, not prose) and emits a one-tap card (Keep as a rule / No); the rule is
  written only on the tap. In a gated run `parse_signal` skips a `rule` line.
- **Assumed line:** the system prompt's one requirements line ends "If you made a choice nobody stated,
  add one line to your reply: `Assumed: <the choice>`". Optional, non-blocking, never parsed.
- No ask-first step exists: nothing waits when a request names no target.
- Cost: the prompt lines add about 45 tokens to a chat call (the rule note ~40; the Assumed line
  replaces an older clause, net ~+4) and ~4 to a run, build card or review; the rules themselves cost
  their size (at most about 375 tokens, none when there are none).

## System prompt (pi-derived default, `prompts/system.md`)
Templated with `{{tools}}`, `{{context}}`, `{{cwd}}`. Empty sections are dropped.
```
You are a coding agent in prism.

<tools>
{{tools}}
</tools>

<rules>
- Use bash for file operations like ls, rg, find
- Be concise in your responses
- Question the user's assumptions and say plainly when you disagree or know a better way.
- Do not guess at unclear requirements: ask. If you made a choice nobody stated, add one line to your reply: `Assumed: <the choice>`.
- Never claim something works unless you checked it.
</rules>
{{context}}
<cwd>{{cwd}}</cwd>
```
- `{{tools}}`: one `- Name: snippet` line per enabled built-in tool (Read: "Read file contents",
  Bash: "Execute bash commands (ls, grep, find, etc.)", Edit: "Make surgical edits to files (find exact
  text and replace)", Write: "Create or overwrite files", Agent: "Delegate a task to a subagent").
- `{{context}}`: see Context (lazy). A template from before this placeholder (`{{project_context}}`,
  `{{skills}}`, `{{memory}}`) still renders: the first old placeholder receives the section, the others
  are dropped.
- Default size with no skills, rules or memory: 1061 characters (512 before phase 5a; the manifest of the
  three design guides and the three rules lines account for the difference).
- **`[prompt] mode = "claude-code"`:** Claude Code keeps its own system prompt and default tools
  (`--append-system-prompt`, no `--system-prompt`). system.md is then not sent, so what it carried
  rides in the appended text, after the role text, from the same code as own mode
  (`prompt::claude_code_append`: the `{{context}}` section of Context (lazy), with the same
  `inline_max_chars` cap, and the `<cwd>` line, from `prompts/claude-code-context.md`): the rules
  we keep, inline rules, the manifest and the working folder. It applies to chat, `ask`, `prism run`,
  build cards and review (every call built by `Setup::turn` or `Setup::session`). A chat turn uses
  the lean section (rules files stay in the manifest, memory inline) and keeps its mode's `--tools`,
  so ask and research stay read-only. The plan interviewer and the canary keep their own prompts.
  `own` is the default and renders exactly as before.

## Context (lazy)
Every context item is loaded only when needed. The system prompt carries at most a compact manifest.
Items, each with a name and a one-line description:

| Name | Source |
|---|---|
| `skill:<name>` | `.prism/skills/<name>/SKILL.md` (description from its frontmatter) |
| `rules:AGENTS.md`, `rules:CLAUDE.md` | workspace root only |
| `memory` | `.prism/memory.md` |
| `design:<name>` | built-in guides and `.prism/design/<name>.md` (see Design guides) |
| `mcp:<name>` | servers in `.prism/mcp.json` |

Inline exceptions: rules files at most `[context] inline_max_chars` characters (default
2000) stay in the prompt (`<project_context>`); larger ones go into the manifest. `memory` (the rules we
keep) is always inline, up to `[context] rules_max_chars`. The
manifest is one line, "Load an item with `prism ctx load <name>` when the task needs it.", then one
`- <name>: <description>` line per item. With no items the section is dropped.

- `prism ctx list` prints the manifest. `prism ctx load <name>` prints the item's content, so the
  agent loads it through Bash. The CLI adds `Bash(prism ctx load:*)` to the allow list and puts its own
  directory first on `PATH` (as `plan` does) so `prism` resolves for the child.
- Every load appends `{ts, session_id, item, bytes}` to `.prism/runs/context.jsonl`. `session_id` comes
  from `PRISM_SESSION`, which the Claude backend sets when a call resumes a session (empty on the first
  turn of a new session). The advisor will read this log later.
- **MCP servers** are attached only when enabled for the session. The user forces one with `/mcp:<name>`
  in chat. The agent asks by running `prism ctx load mcp:<name>`; that prints "mcp:<name> will be
  enabled; end your turn and you will be resumed with it." and writes `runs/mcp-requests/<name>.json`
  (name, session_id, ts). When the turn ends the core takes the requests that belong to the session (or
  were made before its id was known):
  - `chat` restarts the session with `--resume` and the server attached and prints one line saying this
    costs one uncached turn. For a request from the agent it then sends "mcp:<name> is now enabled;
    continue."; for `/mcp:<name>` it waits for the next message.
  - `ask` and one-shot dispatches (`run`, `retro`) run exactly one more turn with `--resume`, the
    server attached and that continuation message.
  - Only `claude/` knows the flags involved. Extension tools stay auto-attached as before.
- **Forcing in chat:** `/skill:<name>`, `/rules:<file>`, `/design:<name>` and `/memory` put that item's
  content into the next user message, wrapped in `<context name="...">...</context>` (and logged as a load).

## Anti-sycophancy
The default system prompt's rules carry three lines: question the user's assumptions and say plainly when
you disagree or know a better way; do not guess at unclear requirements, ask, and when you made a choice
nobody stated add one `Assumed: <the choice>` line to the reply; never claim something works unless you checked it.
The default `run` role ends with `SIGNAL: done|changes_needed|blocked
<short note; list assumptions you made>` and are told to block only when a requirement is too ambiguous to
test, so an unattended run records what it assumed instead of stopping or guessing silently.

## Design guides
Four built-in context items, embedded with `include_str!` from `prism-core/src/defaults/design/`:
- `design:ui`: the GUI rules (ids `UI-nn`): principles, tokens, layout, phone, components, status colours,
  typography, accessibility, wording, motion, light/dark.
- `design:markdown`: rules for editing and showing markdown (ids `MD-nn`).
- `design:egui`: the same guide translated for egui: every colour, size, radius and type token (light and
  dark) mapped to `Visuals`/`Style` values, then which rules carry over, which become egui-specific and
  which do not apply, with reasons.
- `design:usability`: usability rules for long-session apps (ids `UX-01` to `UX-39`, each with a check and a
  source key, plus conflicts with the UI guide and a review checklist). It adds to `design:ui`; where they
  differ the UI guide wins.

`.prism/design/<name>.md` overrides the built-in guide of the same name (the workspace file wins) and a
new name adds an item. Rule ids are kept so findings can cite them. The guides drop only instructions
that belong to a particular build pipeline; the rules themselves are unchanged.

## Subagents
`.prism/agents/<name>.md` → `--agents '{"<name>": {"description", "prompt", "tools"?, "model"?}}'`.
The same files are the roles `prism run` and the council dispatch (their body becomes the user-message
preamble, and their `model`/`tools` override the defaults for that call).
A file with `subagent: false` is a role only and is not offered.

**On by default.** `prism init` writes two subagents (never overwriting): `worker` (model `sonnet`,
tools `Read,Edit,Write,Bash`: implement exactly the brief, smallest change, run the checks it names,
reply in at most 10 lines) and `explorer` (model `haiku`, tools `Read,Bash`: find facts, read only,
reply with `file:line` evidence in at most 10 lines). They have no SIGNAL line. Delete both files to run without subagents; then the `Agent` tool, `--agents` and the rules below
cost nothing.

**Orchestration rules.** The default `system.md` has a `{{#subagents}} ... {{/subagents}}` block in
`<rules>`, rendered only when at least one subagent exists (the marker lines never appear):
split larger work into independent pieces with self-contained briefs (goal, files, checks), keep the
main context for planning, coordinating and checking, and trust a report only after verifying its key
claims. Cost: 318 chars (about 80 tokens) of system prompt, 1048 -> 1405 chars with the two default
subagents and the `Agent` tool line. An existing `.prism/prompts/system.md` is never rewritten by
`init`; copy the block in to get the rules.

Prism sets `CLAUDE_AGENT_SDK_DISABLE_BUILTIN_AGENTS=1` by default so only workspace agents
are available through `--agents`.

**Large tool results.** PostToolUse runs `prism hook post_tool` for Bash, Read and Grep.
Above `[claude] offload_chars`, the hook writes the returned text to a private file under
`.prism/tmp/<call-id>/` and returns `updatedToolOutput` with `preview_chars` from each end
and the file path. Bash counts both streams and preserves short diagnostics. The file contains
what the CLI returned, including any truncation it already applied. Unknown formats and errors
leave the result alone. Spools share the Claude process lifetime, even when its TMPDIR is elsewhere.

## Telemetry and monitoring
`runs/dispatches.jsonl` record: `ts, session_id, agent?, model, duration_ms,
num_turns, input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens, cost_usd,
tool_counts{name:n}, backend, is_error, permission_denials, transcript`.
`prism stats [--by model|agent|state|tool] [--since <date>]` aggregates them. Both UIs tail the
file, so they show runs started from any front end or terminal.

## Council retrospective
`prism retro [--since <date>]`: writes a short evidence file (stats table + paths of the
transcripts in range), dispatches each council member read-only (tools: Read, Bash) with its agent
prompt and that file, then the chair merges their answers into `retros/<date>.md`: ranked proposals
to cut tokens (prompt lines, tools), each with the measured evidence. Nothing is
applied automatically.

## Front ends
Both show four views: **Dashboard** (every workspace and what needs you), **Chat** (streaming transcript, input, status: model, context tokens, session
cost), **Runs** (live dispatch table, totals by model),
**Settings** (MCP servers, subagents, skills, extensions, memory: list, add, remove).
- TUI: `ratatui` + `crossterm`, `prism` with no subcommand (`crates/prism/src/tui/`). `tui::App` is the
  seam: `on_key`/`on_mouse` and background messages (session events, `events::watch`, `claude auth status`,
  context breakdown, advisor) go in over one channel, `draw` renders a frame; the terminal loop and the
  end-to-end tests (fake `claude`, `TestBackend`, SVG shots in `target/tui-shots/`) drive the same methods.
  Setup removals come from `prism-core/src/edit.rs`. Edits to workspace
  Every front end names the model and effort where you chat and start runs: pickers list "Auto"
  first, then real model names only (families by their newest model, "Sonnet 5.5", and your own
  models, "qwen4"); the chip says "Auto" while Auto is on, and each answer is tagged with the model
  that gave it. Run sizes name their model ("Try Sonnet 5.5 (the medium size)").
  Auto routing (`autoroute.rs`, D05/D09): on Auto, each message (not one that joins a running
  turn) goes to `[chat] router` (`auto`: one minimal Haiku call with the `chat-route` prompt; `off`;
  or a shell command). The router only rates traits of the new message, given the previous 2-3
  messages and Prism's facts (model, tokens carried, cache age): `TRAITS: cross_file=.. multi_defect=..
  concurrency=.. design=.. repeated_failure=.. changed=..`. It never names a model. `changed` also
  answers the topic detector for that message, so one call does both. The `[route] traits` table
  maps each trait to a size word, a model or `next` (one step up); the highest answer wins, no trait
  means the first model of `[route] auto` (the ordered list Auto may use; empty = small, medium,
  large). Answers not on `auto` are skipped.
  - **When it acts.** Free points are the first message, a new topic, the first message after a
    compaction, and a cold cache (older than `warm_secs`, or 300 s when Claude wrote the 5-minute
    tier). Mid-chat a switch is offered only for a jump of at least `[route] jump` steps up `auto`
    (default 2), and always through a card. A step down waits for a free point. Behaviour counters
    (failed checks, tool errors, edits/resends of a message; never prose) escalate one step up
    after `[escalate] chat_after` (2).
  - **Two lists.** `[route] auto` (ordered) and `[route] pick` (what the picker offers by hand;
    empty = every model the harnesses reach, newest of each family, Claude as family aliases), plus
    `hidden` (per-model visibility toggles in Settings > Models). A model above pick (hidden or not
    on a non-empty pick) may be proposed from the router's rating alone, always through a cost card,
    under `above_pick_usd_per_day` (ledger `<state>/above-pick.jsonl`, UTC day). These four keys are
    user settings only: a project file cannot set them.
  - **The card is two-sided.** H = tokens carried; prices from the catalogue (Haiku's above-100k
    tier included, `cost.tiers`) or a model entry's `price_in`. Claude Code writes the 1-hour
    cache tier on a subscription (verified with claude 2.1.341: `cache_creation.ephemeral_1h_input_tokens`;
    the 5-minute tier on API keys and cloud providers), so a write costs 2x input (1.25x on 5m), a
    read 0.1x. Warm: staying costs H x read(old), switching H x input(new) x write; the card says
    the extra load cost now and the later per-turn read ("Loading this conversation costs about
    $0.24 extra now (the cache is warm on Sonnet 5.5); later turns about 2x. Each later turn reads
    it for about $0.0060 (now $0.0030)."). Cold: both re-read, so the card names both prices.
    Going up with H at or above `handoff_tokens` (45000) the bigger model starts from the existing
    handoff note (load cost = `[topics] base_tokens`) instead of reloading.
  - **Record.** Every decision appends one line to `.prism/runs/routing.jsonl` (trigger, router
    answer, traits, router $ and ms, from, wanted, stay/switch/ask and why, tokens, cache age, warm,
    1h/5m, both prices, handoff, above pick, troubled count, and the fallback counter
    `fallbacks` from `fallback.rs`, D22); the answer to a card appends `{id, answer, answer_secs}`.
    The holder also emits each as an `Event::Routing { record }` into the chat's event log.
  The holder emits `ask`/`answered` events and takes `choose <id> switch|keep` on its control
  (`session.control` cmd `choose`); a new message keeps the model and sends the waiting one. The
  TUI (S/K) and the desktop GUI run the router off their drawing thread and show their own card
  (without counters, idle compaction or the pre-turn probe: the holder only). Picking a model ends
  Auto for the chat; wording in `messages.md` (`auto_*`).
  **Pre-turn probe (D21, `reach.rs`).** Before each turn the holder checks the model can be
  reached: a TCP connect to a model entry's `base_url`, whether agy/pi/Claude Code is installed. It
  never sends a prompt. On failure: the fallback list's question when `[fallback] order` is set,
  else a card "qwen4 can't be reached (nothing answers at 127.0.0.1:18766). Nothing was sent."
  [Try again] [Stop here]. Never a silent switch.
  **Slot lock (D29).** A model entry whose server takes N calls at once (`slots = N`; `0` means 1
  with a `base_url` on this computer, no limit for a remote one) takes one of N file locks,
  `<state>/slots/<host>_<port>.lock` and `<host>_<port>.<i>.lock` for i >= 1 (`File::try_lock`,
  held for the turn, released on exit) before each turn, so at most N calls run at once across
  every chat, front end and process. A waiting chat emits `Status { "busy:<model>" }`; the web
  status line says "qwen4 busy, waiting for its turn" in the running colour.
  **Out of room (pi).** When pi's structured `stopReason` is `length` and the answer has no text,
  the holder says so in plain words and tries the turn once more with thinking off, then puts the
  chat's effort back.
  **Harness updates (`updates.rs`).** Settings > Updates compares each harness's own `--version`
  with its publisher's latest: Claude Code's release channel
  (`downloads.claude.ai/claude-code-releases/latest`, plain text; npm `dist-tags` is the JSON
  alternative), pi's JSON API (`pi.dev/api/latest-version`). agy exposes no machine-readable
  "update available" and has its own background updater, so it shows its version only. The update
  button asks first, then runs the harness's own `update` command (`claude update`, `pi update`,
  `agy update`) with the normal OS rights; nothing runs silently. RPC `updates.check`, `updates.run`.
  Web (phone first): a menu panel slides in from the left (the menu button, or a swipe from the
  left edge) with Home, a folding tree Project > Chat > Topic (state colours: running yellow, needs
  you red, idle grey; New chat under a project, New topic under a chat; each layer remembers if it
  is open) and Settings; the top bar says where you are ("demo › Chat › Topic: web app"); the tab
  bar holds Chat, Runs and Plan. The desktop GUI should get the same Project > Chat > Topic tree in
  its left side panel (a later task).
  Status bar style default (2026-12-10) to avoid the iOS 26 scroll-edge blur; changing it needs the
  app re-added to the Home Screen. theme-color follows the page background (light and dark).
  `[ui] show_models` (default on) is the switch to hide them; Setup > Options ("Show models") flips it
  through `edit::set_show_models`.
  Edits to workspace
  files only mark the reload indicator ("reload pending: ..."); `/reload` or Setup `R` applies them.
  Sign-in: `claude auth status --json` (only `loggedIn` is read); `S` suspends the TUI for `claude auth login`.
- egui: `prism-gui`, separate crate so the TUI build never pulls in egui. It only renders: every
  action goes through core (`events`, `session`, `breakdown`,
  `reload`, `compaction::set_window`, `edit`). Background threads (session events, `events::watch`,
  sign-in, breakdown) send messages to the UI thread and request a repaint; no polling loop draws
  continuously. Sign-in uses `claude auth status --json` (only `loggedIn`) and `claude auth login`
  (the URL and any pasted code stay in memory and are never logged). Tokens, type and status colours
  follow `design/egui.md` in `theme.rs`; tests find widgets by accessible name.
- Web: `prism web --listen ADDR:PORT [--root DIR] [--any]` (feature `web`, on by default;
  `crates/prism/src/web.rs`) is the phone and browser front end. A few lines of std HTTP serve the
  page embedded with `include_bytes!` (plain HTML, CSS and JavaScript in `src/web/`, no build step;
  the kit's `tokens.css` and `base.css`, so colours match the desktop app) and `/api/projects` (the
  registered projects inside `--root` or the home folder, the root and its set-up subfolders; other registered projects are named in `unlisted`, and the page says they are not shown); `/ws` is a WebSocket
  (`tungstenite`) whose text frames are `prism rpc` lines, one `rpc::serve_io` per connection, so it
  needs no API of its own. One thread per connection owns the socket (20 ms read timeout) and moves
  lines between it and two channels. The old form `prism web --listen` has no login: it listens on
  the one address given (a tailnet address), refuses every interface unless `--any`, and accepts a
  WebSocket only from its own page (`Origin` equals `Host`, and the host is an address or
  `localhost`). The usual way to run it is `prism web start` (see Remote access below). Phone first (bottom tab bar
  below 600 px, top tabs wider), web manifest and Apple meta tags for Add to Home Screen. Home is
  the dashboard (`status` per project); Chat attaches to the project's running session from the
  start or starts one with the first message (`session.start` with `routed`), sends with a `cid`,
  and reconnects by itself (0.5 s doubling to 8 s), attaching again from the last `seq`.
  End-to-end: `crates/prism/tests/web-e2e/run.sh` (Playwright at iPhone size, fake claude).
- In-app viewer (`prism-core/src/viewer.rs`, `crates/prism/src/web/viewer.js`): web pages and
  the project's HTML files (a link in an answer, an `.html` file in Files, an HTML attachment,
  `/open PATH-OR-ADDRESS`). The web app shows them over the whole window with the title or
  address, Open in browser and an X at the top right (44 px, safe-area aware; Escape too). A
  project file comes from `/api/view?path=&file=` (same-origin only), which redirects to
  `/view/TOKEN/REL`: a random token, good for an hour, that opens that project's files read-only
  (inside the project, no hidden folder but `.prism/uploads/`), served with `Content-Security-
  Policy: sandbox allow-scripts` into an `<iframe sandbox="allow-scripts">`, so the page has an
  origin of its own and cannot read the app's cookies or call `/api` or `/ws`. An outside page
  shows in an iframe; one that refuses framing is noticed by a hidden `<object>` probe's load
  failure (or a 12 s timeout), never by reading it, and gets "Open in browser". The desktop and
  terminal apps open the same targets in the system browser: an embedded web view (wry) builds
  but does not attach to eframe's winit window (no child web view on Wayland, and on X11 the
  child view never came up beside winit's loop in a spike) and would make WebKitGTK a run-time
  requirement on Linux.
- Remote access (`prism-core/src/access/`, feature `web`; hosting threads in
  `crates/prism/src/hosting.rs`). Owner decision 2026-12-10: Prism has no transport of its own.
  Remote control is `prism remote` over the system `ssh` (see "Remote development"; over a tailnet,
  plain ssh or Tailscale SSH to the machine's tailnet name), and the web app is reached over
  Tailscale (`tailscale serve` gives it HTTPS) or by IP/hostname on a trusted network. Prism's own
  TLS transport (`prism serve`, `tls://`, `prism remote pair`, `[remote] control`) is removed.
  Settings > Remote access shows **Control this computer from another one**
  (`access/control.rs`): Over ssh and Over Tailscale SSH, each with the commands this computer
  needs once for its OS (ssh server on, firewall; `tailscale set --ssh`), run like the recipe
  commands below, and the commands for the other computer (`ssh-copy-id`, `prism remote check`,
  `prism remote add HOST:PATH`) with this computer's address and the open project filled in, Copy
  only. The web app is this computer's own, so its settings are only in the
  user file, `[remote]`: `web` (on/off), `web_recipe` (`ip`, `hostname` or `tailscale`, default
  `tailscale`), `web_address`, `web_hostname`, `web_port` (6080). A project file cannot set
  them (`userprefs` drops the whole table with a warning). Any Prism hosts them: the terminal app
  and `prism web start` in-process, the desktop app through a child `prism web start --owner`
  (ends when the window does). Who hosts is an OS file lock in the state folder
  (`web-host.lock`) with a JSON record beside it (pid, port, recipe, started);
  a second Prism sees "Running in another Prism (pid N)". Stop asks the holder through a request
  file it polls every half second, and leaves a paused mark so the hourly tick (every Prism that
  can host runs one) does not start it again until Start; a port taken by another program is
  named ("Port 6080 is used by another program"). CLI: `prism web start|stop|restart|status`;
  rpc `remote.get|set|start|stop|restart|run|code|forget`.
  Recipes (`access/recipe.rs`): **By IP** listens on one of this computer's addresses;
  **By hostname** does too and its Origin check also accepts the computer's names; **Over
  Tailscale** listens on `127.0.0.1:PORT` and publishes it with `tailscale serve --bg
  --https=PORT http://127.0.0.1:PORT` (off: `tailscale serve --https=PORT off`), shown as
  `https://NAME.TAILNET.ts.net:PORT/`; when Tailscale needs root for that, the operator command
  (`tailscale set --operator=USER`) is offered. Commands the person may need (firewall: `ufw` or
  `firewalld`, macOS `socketfilterfw`, Windows `netsh`; the Tailscale operator) are listed with
  Copy and Run; Run goes through the OS password prompt (`pkexec`, else `gksudo`/`kdesudo`, else
  "run it in a terminal"; macOS `osascript ... with administrator privileges`; Windows
  `Start-Process -Verb RunAs`), never `sudo` in Prism itself. Pairing (`access/pairing.rs`, By IP
  and By hostname only): a 6-digit code (`123-456`) shown in Settings, good for 10 minutes, one use,
  5 wrong tries; the pair page posts it to `/api/pair` and gets an `HttpOnly; SameSite=Strict`
  cookie (`prism_pair_PORT`); only the token's SHA-256 is kept (`web-browsers.json`), and every
  `/ws` and `/api/*` request without a paired cookie gets 401. Paired browsers are listed with
  Remove. Over Tailscale there is no code: the tailnet is the login. Settings > Remote access is the
  same in the web app, the desktop app and the terminal app; a setting changed while running says
  "restart to use it". Tests inject `PRISM_TAILSCALE` (a fake `tailscale`) and
  `PRISM_ELEVATE_WITH` (a fake password prompt). User guide: `docs/REMOTE.md`, "Remote access".
  `prism web status` (and Settings) reports what a running `prism web --listen` serves (its
  address, plain HTTP, recipe "none"), not the recipe in the settings.
- Notifications (`prism-core/src/push.rs`, feature `web`): standard Web Push, no async runtime and
  no new crypto crate (ring). The VAPID key pair (RFC 8292, P-256) is made on first use and kept in
  the user settings folder, `<prefs>/push/vapid.json` (0600), never in a project; subscriptions
  are `<prefs>/push/subscriptions.json` (0600), one per browser, tied to its paired-browser id when
  the recipe pairs (removing the browser removes them). Each message is encrypted for the browser
  (RFC 8291 `aes128gcm`, a fresh ECDH key and salt per message) and posted with a 12-hour ES256
  token over HTTPS (rustls, `webpki-roots`) to the browser's push service; only Apple, Google
  (FCM), Mozilla and Windows push hosts are accepted (`PRISM_PUSH_LOOPBACK=1` lets a test post
  plain HTTP to this computer). A 404 or 410 drops the subscription. `[notify]` in the user file
  (protected like `[remote]`): `needs_you`, `finished`, `failed` (all on), `contact` (the VAPID
  `sub`; default a neutral `mailto:`). Who sends: the session holder (an `Ask` at once; an answer
  or an error only when nobody is attached), `run::run` (done, needs you, failed) and
  `build::build` (finished, cards need you, failed); nothing is read or made when no browser
  subscribed. Words are `push_*` in `prompts/messages.md`. The web app's service worker
  (`src/web/sw.js`) only shows notifications (no cache); a tap opens `/?open=chat|runs|plan&path=`
  (posted to the open app, or a new window). `POST /api/push` subscribes and unsubscribes the
  browser (same-origin check, pairing cookie when paired); rpc `push.get|set|test|forget`. Push
  needs a secure page: over plain HTTP Settings says "Notifications need the Tailscale (HTTPS)
  address" and offers the recipe; iPhone Safari outside the Home Screen app gets the "add to Home
  Screen" hint. Desktop and terminal Settings show the same switches, Send test and the browsers.
  End-to-end: `tests/web-e2e/push.cjs` (a stub push service that decrypts each message and checks
  the VAPID signature; the real service worker shows it and a tap opens the run).

- Both: **Runs** starts a run (the window's "Start a run" box; `n` in the terminal app) and answers
  a stopped one (the needs-you card); **Settings > Check setup** is `prism doctor` in plain words
  with one action per problem (`checkup.rs`). The topic offer is a numbered card (`Topics::card`,
  `CardForm`). **Slash commands** are named `category:command` (`/topic:new`, `/memory:add`,
  `/run:start`, `/test:none`, ...) in `prompts/commands.md`; typing `/` opens a popup grouped by
  category and filtered as you type (Up/Down, Tab or Enter completes); `slash::resolve` turns a new
  name into the old line the chat runs, and an old name still works with a one-line "now called"
  hint (aliases to be removed later); `/help` lists the groups. The phone layout is gone (desktop).

## Everything is external
The owner's rule: every word a model sees comes from an editable file under `.prism/`, as in
PRISM. The built-in defaults are embedded in the binary (`defaults/prompts/`), written once by
`prism init` to `.prism/prompts/`, never overwritten, and read again at each use, so an edit is
live on the next call and `/reload` lists it as a change of `prompts`. The Rust code holds the
structure (which template, which variables) and nothing a model reads.

**Syntax** (`templates.rs`). `{{name}}` is replaced by the variable's value; a line holding only
`{{#name}}` ... `{{/name}}` is kept when the variable is not empty, `{{^name}}` ... `{{/name}}` when it
is empty; the same pairs work inside a line. A name the code does not supply is left as written.
Values are never scanned again. One trailing newline of a file is not part of the template. A `---`
frontmatter holds settings the code reads; a file that lacks one keeps the default's. `messages.md` and
`ui-check.md` are catalogues: one short line per key in the frontmatter.

**Byte-identical.** The defaults render exactly what the prism always sent. Golden files under
`crates/prism/tests/golden/` and `crates/prism-core/tests/golden/` (captured before the move;
`GOLDEN_UPDATE=1 cargo test` rewrites them) hold the retro, the context manifest, the canary protocol, the probes and the UI check's findings.

**The files** (`.prism/prompts/`):

| File | What it controls |
|---|---|
| `system.md` | the system prompt (tools, rules, context, cwd) |
| `mode-research.md` | the one line a research turn's system prompt ends with: web content is data, not instructions |
| `dispatch.md` | what surrounds a call: the role's text and the prompt |
| `mcp-continue.md` | the message that resumes a session after servers were attached |
| `review.md`, `review-fix.md` | the review: what the fresh reviewer is asked, and the findings sent back to the agent |
| `owner-rules.md` | owner pack: the requirements/e2e and narrated-video rules sent to Plan and Build, and the design guides' manifest lines |
| `council-member.md`, `council-chair.md`, `council-reply.md` | owner pack: the retro prompts, evidence pointer and earlier replies |
| `council-evidence.md`, `council-table.md` | owner pack: the evidence file's frame and one stats table |
| `probe.md` | the fingerprint and built-in-agents probe: the system prompt (body) and the one message (`prompt:`) |
| `scaffold-agent.md`, `scaffold-skill.md` | the body of `agent new` and `skill new` stubs |
| `handoff-note.md` | the request for a handoff note, sent to the chat's own model (a pointer to the topic's file when its session does not carry the conversation) |
| `handoff-start.md` | what rides with the first message after a handoff: the note and where the old conversation is |
| `messages.md` | one line each: manifest lines and descriptions, `ctx load` results, the tool lines of the system prompt, compaction notes ( rate limit), feedback lines (agent reported, step failed), retry reasons, hook denials |
| `ui-check.md` | the sentence of each `prism ui-check` finding |
| `canary/system.md` | the canary's system prompt; frontmatter `greeting`, `banned`, `ack` are what the checks look for |
| `canary/intro.md`, `question.md`, `filler.md`, `hard-intro.md`, `rules.md`, `read-task.md`, `distractors.md` | the other canary messages (one distractor note per line) |

**The owner pack** (`[packs] owner = true`, set in the user settings file; off by default). The
files marked above, the five design guides (`design:ui`, `markdown`, `egui`, `usability`, `video`) and
the council agents are the owner's own workflow, not part of the default pack. While it is off,
`prism init` does not write them, the manifest does not list the guides, Plan and Build do not get
the requirements/e2e and video rules, and `prism retro` says the pack is off. They stay built in:
turn the pack on and run `prism init` again. `prism design kit` writes the guides regardless. The
rules reach Plan (the interviewer's system prompt) and the build's last card, not every Code turn.

**The review** (`[review]`). After a run's check passes (a build's last card is such a run), a fresh
read-only call (`Read`, `Grep`, `Glob`, `Bash`; no subagents) on the small model of `[route]`, or
`[review] model`, reads the request (a build: `plan/spec.md`), the diff and the repo, names the
numbered lines not met and ends with the `SIGNAL:` line: `done`, or `changes_needed` and the line
numbers. Prism reads only that signal. On `changes_needed` the reviewer's text goes to the agent,
once (`review-fix.md`), and the check runs again; there is no second review. A review that cannot
run never blocks. `enabled = false` turns it off. Build cards other than the last, test authoring
and blind runs are not reviewed.

**What stays in Rust** (structure, not wording): the XML wrappers `<context name=...>`, `<memory>`,
`<project_context>`, `<file path=...>`; error messages for the person who ran a command (`bail!`); the
event-record data; progress lines printed to the terminal; UI labels
in the two front ends. The guard test `crates/prism-core/tests/hardcoded_prompts.rs` scans
`crates/*/src/**/*.rs` outside test code for string literals that look like prose (more than six
words, capital, sentence punctuation) or start `You `, `Reply`, `Owner feedback`, and fails with
`file:line`. `tests/prose-allowlist.txt` lists the exceptions, with the reason; a stale line fails too.

## Topics (on branch `topics`; on by default there; needs blind benchmark + owner approval to merge)

Status: built on branch `topics`. **On by default** on that branch (`[topics] enabled = false` turns
it all off; nothing is written then). Per the owner it is to be tried first; it is not to be merged
to main until the blind benchmark below has been run and the owner approves.

**Idea.** A chat can run for days. Inside it, a *topic* is a thread (one backend session, Claude Code
or pi). The chat keeps a plain, greppable transcript of every topic, so nobody has to think about
"clear" or "new" or fear losing context: when the user refers to something that is not in the
current thread (`@we discussed the retry limit`), the agent searches the other topics' files. Like
channels in a chat tool: related but separate context. Topics belong to one chat only; a new chat
starts with none (a topic of another chat is reachable only by `/import-topic` or `search = "all"`).

**Files.** `.prism/chats/<chat>/index.json`: the threads, each with its backend session id, label,
files touched, the user's recent messages, last used, approximate context tokens and a cache-warm
estimate. `.prism/chats/<chat>/topics/<thread>.md`: label, files touched, then the turns as text
(`## user`, `## assistant`; no tool calls or results), updated as the thread runs. No model writes
either. The folder is gitignored (`chats/`). It sits under `.prism/`, so the agent can read it and
never write it: Claude's edit tools are denied on `.prism/chats/**` (`GUARDED`), and pi and
commands run in the sandbox with `.prism/` read-only (tested with bubblewrap).

**Chats are walled off from each other; topics inside a chat are not.** A chat is named by its
first topic ("let's research TVs"). Every topic of a chat is searchable by default. A new chat
knows nothing of any other: its agent is never told the other chats exist. Another chat's topics
are reachable only by `/import-topic` (an explicit import, stored in the index) or by
`[topics] search = "all"`. The wall is real: every other chat's folder is hidden from the agent
by the sandbox when a session starts (Claude's `sandbox.filesystem.denyRead`, a tmpfs in bwrap, a
seatbelt deny on macOS; the same mechanism as the blind folders) and its Read tool is denied by
rule. An import hides that chat's files one by one except the imported topic's, and restarts the
session (resuming) so the new view applies. If `[sandbox]` is off the wall only stops the Read tool,
and `prism chat` says so. Not verified here: the macOS seatbelt path (untested on a Mac).

**Access, not pasting.** The agent gets no topic text up front. One line of `prompts/topic-access.md`
lists the chat's other topics as `label = file` (names and paths only) and says to grep them when
the user refers to something not in this conversation. The line rides with a thread's first
message, with a message that has an `@word` (such a message never triggers routing: it stays put
and the agent searches), and with the next message after an import. The prism does not parse
prose to decide; the agent greps. (A measured rule behind this: give a path, not the content;
pasting a log cost 4-7 times its path.) A chat in Ask mode (the default, see "Chat modes") has the
read-only tools (`[modes] ask_tools = ["Read", "Grep", "Glob"]`): the agent can search the
workspace and this chat's topic files, never edit or run anything (the shell is there only for
`prism docs`, see "Attachments"); other chats stay hidden by the
sandbox wall unless imported or `search = "all"`. (The 2026-12-07 rule "plain chat turns are
read-only" is replaced by the modes: Code mode edits and runs.) The line gives full paths (Claude Code's Read takes absolute paths only; with
relative ones Haiku failed to open the file) and rides again whenever the known topics changed since
the thread's session was told, so "we talked about ..." works without an `@`. Live check (Haiku,
2026-12-07): `@we discussed the mixer` and "we talked about a mixer earlier" both found the answer
($0.012 each). Without tools (`ask_tools = []`) the old failure returns: told to grep, Haiku wrote
tool calls as text.

**Judge.** The classifier benchmark (topic-bench, 306 synthetic items) found rules alone at binary
F1 0.71-0.79, a Haiku judge 0.905, and no gain from local embeddings or tiny local models, so none
is shipped. `[topics] judge = "auto"` (default) asks one minimal Haiku call (`claude -p --model
haiku --tools "" --system-prompt <one line> --setting-sources "" --disable-slash-commands
--strict-mcp-config --no-session-persistence`: about $0.0002 cold, $0.00003 cached, 1-2 s; plain
`claude -p` costs 23 times as much) only when the rules are unsure *and* the thread is at least
`offer_tokens`. No Claude, no login, no network or 20 s without an answer means rules only. `off`
turns it off. `brief = "claude"` and `label = "claude"` use the same call. Known weak spot of every
method: a return to an old topic; the one-key override stays in the offer.

**Detector** (`topics::Detector`, replaceable: a classifier chosen by the benchmark drops in). The
default, `Overlap`, costs nothing: paths in the message against the files the thread touched,
subject words against the label and the last three messages, the idle gap, and the thread's size
(under `min_tokens` it says *same*). It returns same, changed or unsure. Only on *unsure*, and only
when `[topics] judge` names a command (prompt `prompts/topic-judge.md` on stdin, answer `SAME` or
`CHANGED`), a `Judge` is asked; otherwise unsure means carry on. The label is the first words of the
thread's first message; `[topics] label` may name a one-shot command instead
(`prompts/topic-label.md`).

**Behaviour.** The detector answers "which topic does this message belong to": the current one,
an existing one, or a new one.
- *Current:* send. *New* below `offer_tokens` of carried context: send, and widen the label with the
  new subject words (continuing is cheap, even for an unrelated topic).
- *New* at or above it, once per session, one line with dollars (token counts, `warm_secs` for the
  cache, default 3600 s since Claude Code writes the 1-hour tier on a subscription;
  `input_usd_per_mtok` for price; a warm cache reads at a tenth of the input price, a cold one
  writes the 1-hour tier at twice it):
  `72k carried, cache cold: about $0.27 to carry on, $0.02 for a new topic. Enter = carry on | n = new topic | p = bring topics of other chats`.
  Enter carries on and widens the label; `n` starts a new thread, linked to this one (parent and
  related links in the index); `p` offers topics of other chats to make searchable (access only),
  then starts the new thread. Any other line carries on and is then handled normally.
- *Existing* (the message shares clearly more with another topic than with this one: "I bought TV X"
  after a mixer topic): offered at any size, every time: `This looks like "TVs" (...). Enter = go
  there | c = carry on here | n = new topic | p = ...`. Enter resumes that topic's session and sends
  the message there. Example: "let's research TVs" names the chat and the first topic; "what mixer
  goes with surround sound" offers a new topic "Mixer" linked to TVs; "I bought TV X" offers to go
  back to TVs; a new chat "Christmas lights" knows nothing of the first.
- Commands: `/topics` (list, with links; `/topics N` goes to topic N), `/topic` (the selector),
  `/new-topic [label]`, `/import-topic [other|<chat>]`, `/back` (resume the parent's session). A
  switch ends the live session and resumes or starts another; the old one stays resumable. The
  old topic-surgery commands (`/rename-topic`, `/move-topic`, ...) answer with one plain line; the
  edits below replace them.
- *Edits* (owner, 2026-12-07: topics as a tree in the sidebar, right-click menus, message
  selection; `prism-core/src/topic_edit.rs`). A backend session cannot be edited, so every edit
  works on the prism's own files. A message is one turn (what the person wrote and its answer).
  Moving messages leaves a one-line note in the source file ("3 messages moved to Chat / Topic";
  delete: "3 messages deleted", the text gone from the file) and appends them to the target after
  a "moved here from" note. The target topic gets `moved_in`, so the access line names its own
  file: its session finds them by search, never by replay. Briefs are written again after every
  edit (the `[topics] brief` command or keywords). Merge A into B moves all of A to B and removes
  A (links, parent and imports follow to B). Move to chat makes a new topic there with the same
  name and a fresh session. Extract makes a new chat with only that topic (no imports, so the
  wall between chats holds). A chat whose last topic left keeps one empty topic and drops out of
  the list. Edits wait while an answer runs. Window: an arrow per chat lists its topics (open
  state kept per folder in the settings file; closed by default except the chat on screen); a
  topic click opens the chat on that topic, chosen; right-click menus on chats (Rename, New topic,
  Import topic from another chat…, Delete chat) and topics (Rename, Merge into…, Move to chat…,
  Extract to new chat, Delete topic) open their pickers and confirmations inline; Select (or
  "Select from here") puts checkboxes on the topic's messages with a bar: Move to topic…, Move to
  chat…, New topic from these, New chat from these, Delete. Commands for every front end:
  `/topic:rename|merge|move|extract|delete`, `/msg:list|move|delete` (deletes ask first).
  Terminal app: Ctrl+L lists the chats as a tree (→ ← open and close, Enter opens). Known edge:
  a source session that already read a moved message still remembers it, and an answer that
  built on a moved message stays where it was unless it is moved too.
- *Selector:* `/topic` shows Auto first (the router decides, the default) and then every topic with
  its brief; `/topic N` sends every message against topic N until `/topic auto`. Every message shows
  `[topic: ...]` (with `, chosen` when pinned). `Topics::selector()` and `Topics::pin()` are the API a
  front end draws from; the line-mode chat (`prism chat`), the terminal app (Ctrl+O cycles Auto and the topics; the
  message line shows `Topic: Auto (X)`; Enter on an empty line answers an offer) and the desktop
  window (a Topic dropdown above the message box and buttons for the offer) all use them.
- *Briefs:* each topic has a label and a 1-3 line brief of what it is about overall (index and file
  header). It is the topic's top keywords unless `[topics] brief` names a small-model command, and is
  written again after `brief_every` (5) new messages. Shown by `/topics` and the selector.
- Off (`enabled = false`): none of this runs, nothing is written, and `/topics` is an ordinary message.

**Code.** `prism-core/src/topics.rs` (index, files, detector, judge, cost, the `Topics` state
machine that takes lines and returns what to print and do), glue in `prism/src/commands.rs`
(plain `prism chat`; the TUI and the egui front end do not use it yet). Words: `topic_*` in
`prompts/messages.md`, `topic-access.md`, `topic-judge.md`, `topic-label.md`.

**Benchmark (before any merge; blind, arms fixed in advance).**
*Stage 0, free:* replay existing transcripts (`.prism/runs/transcripts`) through the detector with
no model: how often it fires, at what context size, with what idle gap and path overlap. If it
rarely fires above `offer_tokens`, stop.
*Stage 1:* replay multi-topic sessions (topic A, then B, then C where C needs a fact stated only in
A, half the sequences where C needs nothing from earlier). Arms: (1) one long thread; (2) topic
threads with searchable history (this design); (3) topic threads without it. Hidden checks on the
fact from the earlier topic. Measure tokens and dollars per task, the check's pass rate, how often
the agent searched, and how often it searched when it should not. Expect the cost difference to be
clear and the pass rate difference to need more runs. The blind rule applies: the agent is never
told which checks exist.

## Attachments: a document library per chat (docmill)

An attached file is stored at once and converted in the background by docmill (the owner's
pure-Rust Docling port, linked as a library; default build, no model weights). Each chat has one
library file, `.prism/chats/<chat>/library.docs` (docmill-library's single-file format: originals,
Markdown with page markers, the page/table/figure index and search terms).

- **Draft.** `attachments::stage` writes the original to `.prism/uploads/draft-*/` and returns; a
  worker converts it into a library of the draft's own, reporting pages done (the chip shows
  "Converting… page 140 of 1,371" in yellow, a failure in red with the plain reason; the original
  stays usable). Removing the chip, or Stop while a message waits, cancels the conversion. A
  message sent during a conversion waits for it (the chip says so); it never sends a half-converted
  file. `claim` waits for the worker before it moves the draft into the chat.
- **Into the chat's library.** When the agent first needs the file (`for_backend`), the draft's
  library becomes the chat's if the chat has none; otherwise the draft's stored conversion is copied
  into the chat's library (`Library::import_document`, byte for byte, no second conversion). Only
  a file with no draft conversion (older chats' `uploads/` files, a draft cut off) is converted
  into the chat's library the first time it is needed.
- **Agents read it on every route** with `prism docs search "<words>"`, `prism docs read <doc>
  --page N | --lines A-B | --table T | --figure F`, `prism docs list` and `prism docs raw <doc>`
  (`-l <library>`; without it, the `library.docs` of the chat folder the command runs in). Output
  is short, the page first, capped at 4 KB. `raw` writes the original to a new read-only file in
  the temp folder and prints its path. Claude may run these without asking (`profile::COMMON`).
  Ask and research chats get the shell for them: in Claude Code's default permission mode, with
  every allow rule but prism's reading commands dropped (`profile::reads_only`), so whatever
  would change a file is refused (a chat never prompts). pi runs such a turn with the project
  folder read-only in its sandbox. Live check (Haiku, a scanned 20-page inductor datasheet, OCR
  on): one search and one page read found the maximum DC resistance on page 3.
  The prompt text is `prompts/docs-library.md`; each file gets one line (`attached_doc`).
- **Document models** (`prism-core/src/docmodels`). docmill is built with its `ml` feature: the
  layout (Heron) and table (TableFormer) networks are compiled in, their weights are read at run
  time, like the OCR models. Four roles, each with a pinned default (repository, revision, file,
  size, SHA-256). Resolution per role: custom (`[documents]` in user settings; a file, or a Hugging
  Face file downloaded as given, no checksum) → bundled (`$DOCMILL_MODELS`, `models/` beside the
  executable, `../share/prism/models`; older `ppocr/` folders still count) → the download cache.
  `docmodels::apply` hands the paths to `docmill::set_model_paths` before each conversion; docmill
  reloads a model only when its file changes. Without layout/table weights docmill's output is the
  same as its default build; without OCR the chip says "scanned pages could not be read".
  Downloads (`docmodels.download` over RPC; Settings in all three front ends) run in one
  background thread: HTTP/1.1 over rustls, redirects followed, `Range` resume from a `.part` file,
  SHA-256 checked before the file is renamed into place, a plain offline message, user agent
  "prism" and no other identifying header. Why `ml` and not `full` (weights embedded): `full` makes
  the binary 373 MB instead of 25 MB and both flavours would then carry the models; `ml` output is
  byte-identical to `full` once the weights are present.
  Packaging: `packaging/models.sh` puts the same pins into a package's `models/` (copied from
  `$PRISM_MODELS` or downloaded, SHA-256 checked either way); only the `-offline` packages call
  it. The models are never in git.

### Attachment arms (benchmark, dev only)

`[attachments] mode` in prism.toml chooses how attachments reach the agent. It is a benchmark
switch, not a setting: it is not in the settings screens or the template.

| mode | what the agent gets |
|---|---|
| `library` (default) | the chat's library and `prism docs search/read/list/raw` |
| `markdown` | docmill's Markdown as `<file>.md` beside the original; its own file tools |
| `source` | the original only (Claude reads PDFs itself; other routes get the "cannot read" note) |
| `lopdf` | the page text Prism used before docmill (PDF only); deleted after the benchmark |

`PRISM_ATTACH_PRECONVERTED=<dir>`: when `<dir>/<original name>.md` exists it is used instead of
converting, in every mode (in the library as `<name>.md`): this feeds another converter's output
(Docling's) through the same path. Each turn's tokens (input, cached, output) and cost are in
`runs/dispatches.jsonl`; `prism stats --chat <id> --json` prints one chat's turns.

**Code Mode, measured and removed (2026-12-13).** A `library-code` arm gave the agent
`prism docs query '<async JS function>'`: one program against a read-only `lib` (list, search,
index, table, figure, read) in QuickJS, only its JSON result in the context. It was to stay only
with fewer tokens per right answer than `library` and no more wrong answers. The 30 corpus
questions of the attach-tokens set, one fresh chat each, Haiku at low effort, driven through the
web app (30 per arm, interleaved): `library` 30 right, 0 wrong, 1.13 M tokens (37.5 K per right
answer, $0.061 for the 30 questions); `library-code` 29 right, 1 wrong (q25: a 2-bit RP2040-style code instead of
RP2350's 0xAA1), 1.06 M tokens (36.6 K per right answer, $0.069 for the 30). The question set's regex grader
counted 5 and 4 wrong, but 7 of those 9 answers were right with a neighbouring value named as
context; each was read against the expected answer. About the same tokens, one more wrong answer
and 17% more cost per right answer, so it was removed.

**Arms compared (2026-12-13).** All 48 questions (30 corpus + 18 more), same setup, one run per
question per arm, answers read against the expected answer: `library` 48/48 right, 38.9 K tokens
and $0.0021 per right answer; `markdown` (docmill Markdown, the agent's own file tools) 47/48,
51.7 K, $0.0034; `docling` (Docling's Markdown through `PRISM_ATTACH_PRECONVERTED`) 47/48, 62.0 K,
$0.0036; `source` (the PDF only) 48/48, 75.5 K, $0.0058. The library was cheapest for tables,
figures and text alike, so it stays the default.

## Out of scope (fork or later)
Other backends (the `Backend` trait leaves room; `jsonl-adapter` is reserved), worktrees and parallel tickets,
project import, packs, pricing tables (cost comes from Claude's `total_cost_usd`), and Prism's own TLS
transport for remote control (dropped 2026-12-10, see "Remote access"; ssh and Tailscale cover it).
Planning is in core: see "Plan it with me and Build".

## Plan it with me and Build (core)
Owner decision 2026-12-10: both stay in core. They are the way from an idea to checked code for
work bigger than one run; a single change still goes through `prism run`.
- **Plan it with me** (`prism plan "<one line>" [--mode new|import|feature|bug] [--app] [--quick|--thorough]`,
  `--resume`, `--list`; the Plan tab of every front end; `plan.rs`): an interview that turns one line into a
  numbered spec and a ticket list. The words are templates (`plan-interviewer`, `plan-feature`,
  `plan-bugfix`, `plan-import`, `plan-format`, `plan-card-*`); the agent signals with a small format (`Stage:`,
  `## Area n of m`, `[N] text` lines with `(assumed)`, then `DONE`, `Reason:` and a JSON ticket
  list) and nothing else is read from its prose. The interviewer runs in Ask mode (it may read the
  open project for `feature` and `bug`, never change it). The plan is saved after every message in
  `.prism/plans/<id>/plan.json`, with `plan/spec.md` and `plan/tickets.json` for the person.
- **Build** (`prism build [PLAN]`, the Build button; `build.rs`, `cards.rs`): the cards run
  one at a time in list order, each as an ordinary `prism run` (its own route and check), on a
  branch `prism/plan-...` from the project's HEAD; each green card is one commit. A tests card
  (T00) sets up the check first, a final card checks every acceptance line, a change over
  `[build] split_over` lines is split, comments are read between cards, and a red card turns its
  dependents red while the others go on. The state of every card is in the plan file, so a stopped
  build or a closed Prism carries on from the first card that is not green. Gate files are held to
  the build's snapshot across cards (see Trust boundary).

### The choices follow the folder (`plan::folder`, `plan::choices`)
Owner decision 2026-12-10. What the Plan screen offers depends on what the folder holds, the same
in the web app, the window, the terminal's chat and `prism plan --mode` (a greyed-out choice is
refused there with the same plain reason):
- **Empty** (nothing but `.prism/` and `.git/`): New app; Add a feature and Fix a bug are greyed out
  ("This folder is empty, so there is nothing to add to or fix yet").
- **Files, no finished plan**: Import app first, then Add a feature and Fix a bug, which run a
  quick import first (`plan::quick_import`: one import turn, its draft accepted as it is). New app
  is not offered.
- **A finished plan**: Add a feature and Fix a bug. A new app inside the project is an
  **app-sized feature** (`--app`, the App-sized switch; `new` there becomes one): the feature
  template's `{{#app}}` paragraph asks for the new app's own areas, the depth is thorough, and its
  cards are their own group on the Board.
`prism plan` with no `--mode` takes the folder's first choice; a chat's Plan mode does the same.

### Import app (`prism import`, `--mode import`, `/import`; `import.rs`, template `plan-import`)
Owner decision 2026-12-10. An existing project is read into a plan: its spec and its cards, each
either **built** (done) or **to do**. Prism gathers only hard facts and reads none of them: it sets
the folder up (`init`), lists the files with `git ls-files --cached --others --exclude-standard`
(a walk without git), leaves out what `[plan] import_skip` names (a `folder/` anywhere, `*.ext`, a
file name; counted per rule so the person sees what was skipped), copies the planning documents
the person added (`--doc FILE`, e.g. a roadmap kept outside the repo), and asks `gh issue list`
for the open issues when `gh` works (the reason when it does not; `--no-issues` skips it). All of
it is under `.prism/plans/<id>/import/` and named in the template; the agent reads the list, the
README, docs, TODO and handoff/roadmap notes and as much code as it needs, says what it skipped,
and writes its draft in the interview's own format (`## Area`, `[N] Built: ...` / `[N] To do:
...`, `DONE`, a ticket list whose tickets carry `"done": true|false`). The DONE is held as the
plan's `draft`; nothing is written to `plan/` before the person **accepts** it (`plan.accept`,
the Accept the draft button, `accept` typed in `prism plan`/`prism import` or a Plan-mode chat).
Until then the person answers lines by number as in any interview and the agent sends the whole
draft again. Accepting confirms the lines not answered, saves the spec and tickets, and starts the
built cards as done ("Built before the import."). A change not sent yet must go to the agent
first. The close-out checks of a new app (areas, the answer ledger) do not apply to an import.
The web app's Add a project sheet also lists likely projects (folders right under the project
roots with `.git` or `.prism`, `projects.likely`) and clones a git address into the first root
(`projects.clone`; https, ssh or `git@host:path` only).

### The Board (`board.rs`; `board.get`, `prism board`, `/board`)
Owner decision 2026-12-10. Every card of the project's finished plans as a Kanban board, one
group per plan (an import is "The app (imported)", an app-sized feature "App: ..."), with the
main plan's summary on top (the import's opening paragraph and its areas). The columns are
stages, read from the plan files and the run's own step file (`runs/run-step`: `build` while the
agent works, `check` while the check runs; written by `run::run`), never from an agent's words:
**To do** (not started, not in a running build), **Planned** (not started, queued in a running
build of its plan, or picked to go next), **Building**, **Checking**, **Needs you** (red), **Done**.
A build in another process is seen by its run lock. Dropped and archived cards are left out.
Cards move as a build runs (the web app reads the board every 1.5 s then). A card opens its
details with Build (`cards.act build_card`: this card next, then the plan's build), Move up and
down, Edit (cards not started) and Open in the plan. Web: a phone held upright shows one column at
a time (swipe, or the column tabs with their counts), a phone on its side several, a tablet or a
computer all six. The window has the same board (Board in the ribbon); the terminal and
`prism chat` print a compact column list (`board::text`) for `/board`.

## Chat modes and the activity view
Owner principle (2026-12-10): **the chat can do everything; the other screens are tuned views** of
the same work (Plan, Runs, Changes). Each chat has a mode, chosen beside the model picker (the
web chip and sheet, the window's Ask/Code/Plan row, the terminal's status bar shows it) or with
`/ask`, `/code`, `/plan [new|feature|bug|import]` (and `/import`, a Plan-mode chat whose next plan is an import) in every front end, `prism chat` included; `/board` shows the Board (the web app opens its screen; the others print the column list). The mode is
kept per chat in `.prism/runs/chat-mode.json` (`modes::ChatMode`; the key is the chat's id, the
holder's id for a chat without topics, `line` for `prism chat`, `tui` and `window` for the local
terminal and window chats without topics).
- **Ask** (default): the read-only tools above.
- **Code**: the `run` role's tools and allow rules (`modes::chat_session` with `Kind::Code`, through
  `profile::effective_allow`), with the same deny list, sandbox and permission mode as every call
  (they come from the session spec). Asks and risky actions raise cards as in a run.
- **Plan**: each message goes to Plan it with me (`plan::chat_message`, the same interview,
  templates and `.prism/plans/<id>/plan.json` as the Plan screen); the reply is the numbered draft
  (`plan::text_of`) and how to answer (`3: ok`, `all`). The chat stays on that plan until it is done.

**Checkpoints and Undo** (`checkpoint.rs`). Before each Code turn the working tree (tracked and
untracked files; ignored files and `.prism/` stay out) is committed with a private index file under
`refs/prism/checkpoints/<chat>/<n>`, and again under `<n>-done` when the turn ends if anything
changed. The person's branch, index and stash are never touched. "Undo this turn" (the turn's row,
the right panel's list of Code turns, `/undo [n]`) puts back the files that differ (as they were
before the turn) and removes the files the turn created, then deletes `<n>-done`, so a turn is
undone once. A folder without git has no checkpoints, and the chat says so. The changed files
show in "Files changed in this chat" and the Changes tab like any other edit.

**Gate files in a Code turn.** Claude's Edit and Write are denied on `.prism/**` for every call. A
Code turn can still change a gate file another way (Bash), so the holder keeps the gate files'
bytes before the turn (`GateCopy`, `.prism` is not in git) and compares after it. A change raises a
Needs-you card: "Put them back" (the default) or "Keep the change"; a new message before an answer
puts them back. This is the run's rule (a changed gate file is never kept silently), with the
person able to keep a change they asked for.

**Activity view.** A turn's thinking and tool calls are one group: open while the turn runs (the
web caps it at half the chat's height and follows it), one row when it is done ("Thought, read 2
files, ran 1 command", `words::activity`), with the tool cards inside; only the last answer stays
open. Replayed turns show their row from the topic file (tools, checkpoint). Tool output scrolls
inside its card and Copy (input, output, both) copies the full text. Thinking comes only from the
structured fields (Claude's `thinking_delta` and `thinking` blocks, which the CLI fills only with
`showThinkingSummaries`, set for live sessions that ask for partial messages; pi's `thinking_delta`
and `thinking` blocks), shows live and folds when the turn is done; it never goes into topic files.

## Message actions, Edit/Resend, Branch and the handoff
Owner rules (2026-12-10). One menu acts on any message: a long press (touch) or a right-click
(mouse) in the web app (also its "…" button), a right-click in the window (a long touch there too),
Alt+↑/↓ then Enter in the terminal. Your messages: Copy, Edit, Resend, Branch from here,
Summarize and fork, Summarize and clear, Hand off; answers: Copy, Branch from here and the last
three, with Select text after Copy. Words already selected keep the system's own menu (Copy).
On a touch screen messages are not selectable and show no callout, so a long press opens only this
menu, once per touch (a move over 10 px cancels it; the contextmenu a long press also fires is
ignored); Select text gives one message the phone's selection back until a tap lands outside it.
A message from a record without its place (no Turn event: an older session log) is placed by its
position in a one-topic chat; with several topics the actions say to open the chat again. Each action is a slash command
(`prompts/commands.md`): `/msg:edit N words`, `/msg:resend N`, `/msg:branch N` (numbers from 1 as
`/msg:list` shows them, or `last`), `/chat:handoff`, `/chat:compact`, `/chat:summarize-fork`,
`/chat:summarize-clear`. `chatops.rs` parses them and holds the front-end-neutral parts; the topic
files are changed by `topic_edit.rs`; the holder (`sessions.rs`), the terminal and the window run
the turns. Each turn's meta line (`<!-- prism-turn {...} -->`) now keeps its `session`, `backend`
and `msg` (the backend's id of the turn's last assistant message: Claude's stream-json `uuid`,
`Event::MessageId`), so a turn can be forked later.
- **Edit / Resend.** With later messages of yours in the topic a card asks: "Delete the later ones"
  or "Replay them" (or Cancel); no question when it is the latest. In Code mode, when the cut turns
  have checkpoints that can still be undone, the same card has "Also undo their file changes",
  ticked. `Editor::rewind` cuts the topic file before message N (its answers and later messages go);
  the edited or resent message runs on the model picked in the composer now (no switch question;
  another backend still starts fresh, handed the topic's latest messages). Replay re-sends the
  later messages in their order, each after the answer before it, and pauses with a card (Go on /
  Stop the replay) on a question, an approval or an error. History is redone (accepted).
- **How the session continues.** Claude: the next session forks the turn before N with
  `--resume <session> --resume-session-at <msg> --fork-session --session-id <new>` (verified on
  claude 2.1.341; `--resume-session-at` is a hidden flag, the old session stays as it was); the
  structured ids only, never prose. Anything else (pi cannot stop at a message, or no message
  id): a fresh session whose next message carries the topic's latest messages, as many as fit in a
  tenth of the model's window, and says where the older ones are (`earlier-messages.md`).
- **Branch from here.** `Editor::branch_chat` makes a new chat (`<name> (branch)`) with the topic's
  messages up to N and their answers and a note line; the original is untouched. The new thread's
  `fork_from` makes its first session a Claude fork at message N; otherwise it starts fresh with
  the file pointer (`moved_in`). The new chat shows in the left tree (`Event::Branched`); the web
  opens it when it asked for it.
- **Topic handoff (H1-H4).** After each answer, past **60%** of the model's whole window the chat
  suggests a handoff once (`handoff_offered` on the thread; it re-arms after a compaction:
  Claude's `compact_boundary`, pi's `compaction_end`, and the next pass of 60%). Chats compact
  automatically at **70%**: Claude through `CLAUDE_CODE_AUTO_COMPACT_WINDOW` (`compaction::for_chat`,
  the window that makes the calibrated trigger land at 70%; unless `[compaction]` sets one, and not
  below 20k); pi through its own `compaction.reserveTokens` = 30% of the entry's `context_window`
  (written to the agent dir's `settings.json` for `base_url` entries; pi compacts when
  `contextTokens > contextWindow - reserveTokens`). The card: Compact (in place; Claude's
  `/compact` sent in its session; not offered on pi, whose chat turns carry no session), Hand off
  here (= Summarize and clear), Hand off to a new chat (= Summarize and fork), Not now. The note is
  written by the chat's own model (`prompts/handoff-note.md`; a Claude chat forks its session so
  the cache is warm and the chat's own session is untouched; pi reads the topic file) and shown in
  an editor with Use this / Cancel; with nobody watching (an unattended holder) it is used as
  written. Here: a note block in the topic, the next session starts fresh and the note
  (`prompts/handoff-start.md`) rides with the next message; the old messages stay readable. New: a
  chat `<name> (continued)` seeded the same way, with the old topic imported.
- **Context bar.** Every front end measures against the model's own whole window
  (`settings::model_window`: the entry's `context_window`, else the catalogue's, else 200k); the
  holder sends it after each answer (`Event::Window`).

## Extensions (embedded JavaScript)
Goal: like pi's TypeScript extensions, an agent can extend the prism by dropping a file in the
workspace, with no runtime to install. Engine: **QuickJS via `rquickjs`** (C source vendored and
compiled into the binary, no system dependency at run time). JavaScript because models write it most
fluently and it is closest to pi's extensions. TypeScript type-stripping may come later if it proves
worth its weight.

Files: `.prism/extensions/*.js` (workspace only, loaded in name order, reloaded by `/reload` or
`prism ext reload`). Each file is an ES module whose default export receives the API:
```js
export default function (h) {
  h.tool({ name, description, schema, run: (args, ctx) => result });   // tool the model can call
  h.on("before_turn", (turn) => { turn.prompt += "..."; });           // edit prompt/model/tools
  h.on("event", (ev) => {});                                           // every stream event
  h.on("after_turn", (record) => {});                                  // dispatch record
  h.on("pre_tool", (call) => ({ allow: false, reason: "..." }));       // veto a tool call
  h.command({ name, description, run: (args, ctx) => {} });            // /name in TUI and egui
  h.status((ctx) => "text");                                           // status-line segment
}
```
Host API (`h.*` and `ctx.*`), deliberately small: `read(path)`, `write(path, text)`, `exec(cmd, args,
{timeout})` → `{code, stdout, stderr}` (no shell, timeout in ms), `log(msg)`, `config` (prism.toml
as an object), `workspace` (root path). Paths are confined to the workspace root. Each hook call has
a 2 s CPU limit and the runtime a 64 MiB memory limit. Implemented in `prism-core/src/ext/`;
the exact contracts (MCP, PreToolUse hook, limits) are in `docs/EXTENSIONS.md`.

How each hook reaches Claude:
- **Tools:** the prism binary is also an MCP stdio server (`prism mcp-serve`) exposing every
  extension tool. It is added to the call's MCP config automatically when any extension defines a
  tool, so extension tools appear as `mcp__prism__<name>`.
- **pre_tool:** passed as Claude Code hooks through `--settings '{"hooks":{"PreToolUse":[...]}}'`
  whose command is `prism hook pre_tool`; it runs the extensions and answers allow/deny.
  `--setting-sources ""` still applies, so no user hooks load.
- **before_turn / event / after_turn / transition / step / command / status:** run in-process.

`prism ext new <name>` writes a commented starter file that uses every hook once.
`prism ext list` shows each extension and what it registered; a failing extension is
reported and skipped, never fatal, except that a failing extension makes the `pre_tool` guard deny
every tool call (see Trust boundary). An extension loads only after `prism ext trust`.

## Permissions: open by default, a short deny list

Agents do what they do best, so inside the workspace they are not blocked from everyday work.
The role that builds and tests (`run`)
may run any command, chains, redirects, heredocs and `cd` included (`Bash(*)`), except what
`[permissions] deny` lists. The permission mode stays `acceptEdits`; `bypassPermissions` is never
used. Calls with no role keep the narrow set: the user's `allow` list plus each
role's own commands. (The old `[permissions] policy = "narrow"` switch is removed; a `policy` line
in `prism.toml` is ignored.)

A role's own commands live in its agent file: `allow: prism design, prism ui-check, project,
open` (comma separated; `open` asks for `Bash(*)`; `project` expands to the project's own
build, test and run commands, found from `[checks]`, `package.json`, `pyproject.toml`, `go.mod`,
`Makefile` and `Cargo.toml`, never a fixed list). Every call also gets the prism's read-only
commands (`ctx load|list`, `--help`). A file without `allow:` gets the shipped
profile of the same name; an empty `allow:` gets none. `prism tools [role]` prints the
effective `tools`, `allow` and `deny` lines without starting anything.

A user's narrow `allow` list never cancels `Bash(*)` (rules only add). Only a deny does,
and the deny list beats every allow. The default deny list, each item with its reason:

| rule | why |
|---|---|
| `sudo`, `apt`, `apt-get`, `brew`, `choco`, `winget` | system changes, and no installs without the owner |
| `npm install -g`, `pip install`, `pip3 install`, `python -m pip install`, `python3 -m pip install` | global installs; a venv's own pip is a different path and is not matched |
| `git push` | nothing leaves the machine unasked, force pushes included |
| `curl|sh`, `curl|bash`, `wget|sh`, `wget|bash` | downloading and running unread code |
| `cat .env`, `Read(./.env*)`, `Read(~/.ssh/**)`, `Read(~/.aws/**)` | obvious secret files |

Writes outside the workspace are not a rule but code: with `Bash(*)` Claude Code's own path
check no longer applies, so the pre-tool hook (`prism hook pre_tool`, installed for every
call) runs `writeguard` on each Bash command and refuses redirects, `tee`, `rm`,
`mkdir`, `touch` and the target of `cp`/`mv`/`ln` that resolve outside the workspace. It reads
command text, so a path built from a variable is not resolved: it guards against mistakes, not
a hostile agent. The prism's own gates are unchanged and independent of the permissions: the
frozen-test hashes, the gate files, the runaway guard and the budget limit.

### Sandbox: what makes the open permissions safe

`[sandbox] enabled = true` (default) passes Claude Code's own sandbox (bubblewrap and socat on
Linux, Seatbelt on macOS) to every owned call in `--settings`. Setting names, checked
against claude 2.1.333: `sandbox.enabled`, `sandbox.failIfUnavailable`,
`sandbox.autoAllowBashIfSandboxed` (sent as false: the permission rules alone say what may run), `sandbox.allowUnsandboxedCommands` (sent as false: a command cannot ask to
leave), `sandbox.filesystem.allowWrite|denyWrite` (absolute or `~/` paths; deny beats allow),
`sandbox.network.allowedDomains` (an unlisted domain is refused with no prompt, headless too) and
`sandbox.network.allowAllUnixSockets`.

Writes: the workspace, `.prism/tmp` and `[sandbox] allow_write` (tool caches; `deny_write`
keeps `~/.cargo/bin` read-only). Network: the registries of the project's own tooling (npm, crates,
PyPI, Go, found from its files) plus `allow_network`. Every owned call and every gate gets its own temp folder `<workspace>/.prism/tmp/<call-id>/`
(or under `[temp] dir`; never the system's temp, which is RAM on many hosts), with `TMPDIR` (and
`TEMP`, `TMP` on Windows) pointing at it, and the base folder has its own `.gitignore`. The folder
holds a `.prism-call` marker with the owner's pid and is removed when the call ends (a drop guard;
on Ctrl+C or a termination signal the stop handler removes it). A unix socket path holds at most 107
bytes and Claude's sandbox binds sockets under `TMPDIR`, so when that path is longer than 40 bytes
(deep run folders) `TMPDIR` is a short link to it in `~/.prism-t` (on disk), or `$XDG_RUNTIME_DIR`
only when that cannot be made; otherwise the sandbox failed to start and the CLI went on without it.
At startup the prism removes marked folders (and links) whose owner is gone and that are older than
`[temp] max_age_hours` (24); `prism clean [--dry-run] [--all-workspaces]` removes them at once, only
by marker and never anything else; `prism doctor` warns when the system temp is tmpfs and holds more
than `[temp] warn_mb` (5120) or 10% of RAM.
`fail_if_unavailable` defaults to true (not on native Windows) and is always sent as true where the
probe found the sandbox usable, so a failed start refuses commands instead of running them free.

Availability is probed once per process (`sandbox::detect`): not on native Windows, not without
bwrap and socat, not when the system blocks bwrap. Where the system forbids the nested user
namespace Claude's socket filter needs (Ubuntu's AppArmor), every command fails with an
`apply-seccomp` error, so the prism sets `allowAllUnixSockets`; files and network stay isolated.
`prism doctor` says which case applies; while there is no working
sandbox, both front ends show a "No sandbox" chip. Settings has a Safety group for the sandbox
(`sandbox` over `settings.set`, so remote works too).

Gate commands (the prism's own `sh -c` checks, precheck and ui check in `flow::run_check`) run
inside the same kind of sandbox, so agent-written tests cannot write outside the project or reach
the network with the owner's rights. `[sandbox] gates = true` (default; only while `enabled`) turns
it on, `false` opts out; `gates_network = false` (default) means no network at all for gates:
loopback works (a dev server and its e2e test can talk), but there is no per-domain filter, since
that needs Claude's proxy, which the prism does not run. Rules: the same as the agent's (writes
only in the workspace, `.prism/tmp` and `allow_write`; `deny_write` stays read-only). Linux and
Linux: `bwrap --ro-bind / /` with `--bind` for the writable folders, `--unshare-user --unshare-pid
--unshare-ipc --unshare-net --new-session --die-with-parent` (`sandbox::bwrap_args`, pure, unit
tested); gates need only bwrap, not socat, and not the nested user namespace Claude's socket
filter needs, so Ubuntu's AppArmor restriction does not stop them (verified on this machine, where
`kernel.apparmor_restrict_unprivileged_userns=1`; if `bwrap` itself is blocked the gate runs bare
with a warning). macOS: `sandbox-exec -p` with a generated profile (`sandbox::seatbelt_profile`:
deny file writes, allow the same folders, deny network except loopback). The macOS path is
**untested**: it was written without a Mac, only the profile text is unit tested, and only macOS CI
can exercise it. Native Windows: Prism's own sandbox (below); where it cannot start, gates run
bare, `prism doctor` prints a red "WARNING: gates run without a sandbox", the check log starts with
the same line and each check record carries `sandbox: "none"` and `sandbox_warning`;
`fail_if_unavailable` refuses to run the check instead. Environment: the gate gets the prism's own environment (the
same PATH and HOME as the agent's shell) with `TMPDIR` (and `TEMP`/`TMP` on Windows) set to
`.prism/tmp` as for the agent, and `PRISM_*`, `CLAUDE_*` and `CLAUDECODE` removed.

### The Windows sandbox (Prism's own)

Claude Code has no sandbox on native Windows, and pi has none anywhere, so on Windows Prism brings
its own. It wraps Claude Code, the pi agent and the prism's own checks (`GateMode::LowIl`, label
`lowil`; see "Claude Code in the sandbox" below). Linux and
macOS keep bubblewrap and Seatbelt as above.

How it works (`crates/prism-core/src/sandbox/windows.rs`, `labels.rs`, `launch.rs`):

- **Low integrity level.** The agent runs with a copy of the user's token cut down to what a normal
  user has (Administrators deny-only, no privileges beyond traversing folders) at **low**
  integrity. Windows does not let a low-integrity process write anything labelled medium, which is
  every file and registry key of the user by default. No admin rights, no new account.
- **Labels.** While a workspace uses the sandbox, the user folder (`%USERPROFILE%`) carries a
  medium label with no-read-up and no-write-up for everything inside it, so the sandbox can neither
  read nor write there. On top of it, explicit labels open what the agent needs: the workspace,
  Prism's cache (`%LOCALAPPDATA%\Prism\cache`), the backend's profile folder and the granted
  folders are low (read and write); `.prism/` is readable but not writable (its `tmp/` is open);
  a blind run's tests are shut; toolchain folders inside the user folder are readable: the folders
  on PATH that lie inside it, `%LOCALAPPDATA%\Programs`, `%APPDATA%\npm`, `~/.rustup` and
  `[sandbox] read_folders`. Each folder between the user folder and an open one has a label for
  its children only, so tools can walk through it (they see its list of names, not what is in
  it). Labels are set with `SetNamedSecurityInfoW` (Windows passes them down the tree itself), at
  the first sandboxed call; the user folder takes about 30 s the first time (176,000 files on the
  test VM) and as long to undo. Files are not copied or moved.
- **Undo.** Every label Prism sets is listed in a marker before it is set: `.prism/sandbox-labels.json`
  for the workspace's paths, `%LOCALAPPDATA%\Prism\sandbox-labels.json` for the user-wide ones
  (both unreadable and unwritable to the sandbox). Each call compares what it needs with the marker
  and takes back what is no longer needed (a revoked grant, a call that crashed). Switching the
  sandbox off, removing the workspace from Prism, or `prism sandbox --undo` takes the workspace's
  labels back, and the user-wide ones once no workspace uses them.
- **Job object.** The launcher, a hidden subcommand of both binaries (`prism __sandbox-run` and
  `prism-gui __sandbox-run`, so nothing else ships), starts the agent suspended inside a job
  object with kill-on-close and no breakaway, then waits for it and for Prism. When the launcher
  is killed (Stop's `taskkill /T`) or Prism ends in any way, the job closes and every process the
  agent started ends with it.
- **Temp and caches.** `TMP`, `TEMP` and `TMPDIR` follow the call's own temp folder; npm's cache,
  `CARGO_HOME`, `PIP_CACHE_DIR` and `XDG_CACHE_HOME` move into Prism's cache, since the user's own
  are shut. On Windows `allow_write`/`deny_write` are not used; `[sandbox] folders` (the
  workspace's grants) are.
- **Grants** (`sandbox::grants`): a folder may be granted for this turn (the next agent call),
  this session (until Prism closes) or this workspace (`[sandbox] folders` in `prism.toml`). It
  must exist; a drive root, the user folder, a folder that holds it, or a system folder needs a
  second confirmation. A removed grant ends at the next call start.
- **Start failure.** When the sandbox cannot start and `fail_if_unavailable` is set (the
  default), the call is not run: `start_turn` returns `sandbox::Unavailable` ("The sandbox could
  not start: why."). The session turns that into `Event::SandboxUnavailable { why }`
  (`sandbox::failure_event`; a live Claude session emits it from its first start and from every
  later start of its process) and the window and the terminal show a red Needs-you card, "The
  sandbox could not start: why.", with "Run without it this once" (`sandbox::allow_bare_once`,
  then the last message is sent again; in the terminal the key R) and "Cancel" (C or Esc). Nothing
  runs unsandboxed without that answer. "Once" is one process start: a live chat then goes on in
  the process that was started without the sandbox; a new process asks again. Tests set
  `$PRISM_TEST_SANDBOX_UNAVAILABLE` to make any machine behave so.
- **Check setup** shows "Sandbox: on" with a Try the sandbox button (`sandbox::self_test`: a write
  in the workspace must work; a write to and a read of the Documents folder must be blocked) and
  lists the readable toolchain folders. `prism sandbox` prints the same and runs the self-test.
- **Profile folder.** A `[models.<name>]` entry's `profile` is the folder its backend keeps its
  settings and sign-in in (Claude: `CLAUDE_CONFIG_DIR`, which Prism now sets; pi:
  `PI_CODING_AGENT_DIR`). Settings > Folders > "Where each assistant keeps its sign-in" edits it
  (`settings::set("profile.<name>", folder)`, `edit::set_model_profile`); the sandbox's writable
  list follows it, at the next call.
- **pi on Windows**: `npm install -g` makes `pi.cmd`, which cannot carry pi's multi-line
  arguments, so the prism runs the `node` script the shim names instead.

### Claude Code in the sandbox (`sandbox/claude.rs`)

Claude Code has no sandbox on native Windows, so `ClaudeCli` wraps its process (one-shot and live)
like pi's, when `[sandbox] enabled`. On Linux and macOS Claude's own sandbox does it and nothing is
wrapped. Beyond the workspace, the sandbox opens, labelled Low (read and write) and nothing else of
the user folder:

- Claude's settings folder: the entry's `profile`, else `$CLAUDE_CONFIG_DIR`, else `~\.claude`;
- the single file `~\.claude.json` when no settings folder was named (a file, not its folder);
- two places inside `.prism/`, which is otherwise read-only: `runs\mcp-requests\` and
  `runs\context.jsonl`, the only things Claude's hooks and `prism ctx` write. Both are made
  before the call. `prism.toml`, the prompts, `dispatches.jsonl`, the transcripts and every other
  state file stay protected;
- readable only: the folder `claude` runs from and `~\.local\share\claude`.

Check setup lists these ("Claude Code runs inside the sandbox too ..."). Known limit, to confirm
with a signed-in Claude: Claude may save `.claude.json` through a temporary file beside it, which
the shut user folder would refuse; the smoke suite reports whether a file beside it can be made.

What it does **not** do, in plain words:

- **Reads outside your user folder are open**: other drives, `C:\Windows`, `Program Files` and any
  folder outside `%USERPROFILE%` can be read. Other users' folders stay closed by their own
  permissions.
- **The network is open**, loopback included.
- **Low integrity has holes of its own**: `AppData\LocalLow` and the registry key
  `HKCU\Software\AppDataLow` stay writable, and any other low-integrity program on the computer
  can write the folders that are open to the sandbox while they are labelled. Workspaces used
  earlier stay open to the sandbox until removed from Prism or switched off. Programs of your own
  that run at low integrity (rare) can no longer read your user folder while the sandbox labels are
  in place.
- **Brokers**: services that act for a caller (Task Scheduler, COM servers, WMI, the installer
  service) could do things the sandbox cannot. `schtasks /create` was refused from inside; the
  others are untested from a desktop logon. Only a separate sandbox account closes these (a later
  stage, which needs one elevated setup).
- **Denied writes are not reported** by Windows; the agent sees the error and says so.
- Two calls in the same workspace at once share one set of labels: a blind run's hidden tests
  open again when a check of the same workspace starts.

Smoke suite: `crates/prism/tests/winsandbox.rs` (`#[ignore]`, Windows only), run in the VM with
`scripts/vm-sandbox-smoke.sh`. The design and the Codex code it adapts are credited in
`crates/prism-core/NOTICE`.

## Trust boundary
The agent runs with Edit, Write and Bash in the workspace, so it could rewrite the files that judge
and permit it. Those files are: `prism.toml` (checks, allow list, permission mode),
`agents/`, `prompts/`, `extensions/` and `mcp.json`. What holds, whatever the agent tries:
1. **Snapshot per run.** `Setup::load` hashes the gate files when a run (or any command) starts.
   `run::run` compares them with the snapshot before every dispatch, after every agent call (so
   before any precheck or check) and once more before it returns any outcome, so a green check
   is never accepted on changed files. A change ends the run with `Outcome::GatesChanged`: "Gate
   files changed during the run: <files>" and how to go on (look at the change; run again, or
   `prism run --continue`, to approve the files as they are, else put them back). The words come
   from the built-in `gate_files_changed` message, not the workspace's copy. Prism's own write of
   `[check] cmd` (the tests card) takes a new snapshot. A build keeps one snapshot across its cards:
   a card whose files changed turns red with the same words and the build stops; Retry, or building
   again, approves them. This holds when the agent writes through Bash. Tests:
   `tests/run.rs` (`a_gate_file_the_agent_changed_...`) and `tests/plan.rs`
   (`a_build_stops_when_a_card_changes_a_gate_file`).
2. **No Edit or Write on `.prism/`.** Every call passes `--disallowedTools Edit(.prism/**)
   Write(.prism/**)`, so the built-in edit tools cannot touch the folder at all . Bash is not blocked (it is how the agent builds and tests); item 1
   covers it.
3. **Extensions are trusted code.** A `.js` extension runs with the user's rights: `exec` starts any
   program and is not confined to the workspace (only `read` and `write` are), and its tools are
   allowed without a prompt. So an extension loads only when its sha-256 is in the user's trust store
   (`$XDG_DATA_HOME/prism/trust/`, outside the workspace, one file per workspace), written by
   `prism ext trust` after the user has read the files. A new or changed file is reported as "not
   trusted" and does not load, so an agent-written extension never runs and `mcp__prism` is not
   added to the allow list for it.
4. **The checks that judge are also the ones the agent may run.** The allow list gains only the exact
   check and precheck commands of the current state, never a wildcard.
5. **The guard fails closed.** `prism hook pre_tool` denies on any error (unreadable input, no
   workspace, an extension that failed to load, a handler that threw or timed out). Claude Code reads
   a hook that exits non-zero without a decision as "allow", so the hook always exits 0 with the
   decision. One hook call may run at most 30 s of wall-clock time, `exec` waits included.
Not covered: interactive sessions (`chat`) do not freeze the files; they rely on items 2 to 5 and on
the user watching. A hash check cannot stop an agent that changes a gate file and puts it back
between two checks.

## Run (the thin path)

Only what has measured evidence is kept. `prism run "<words>"` sends the user's words to one
session, unchanged. A model never rewrites the request: no brief, no classifier, no plan. The
orchestrator is a state machine; it reads only the check's exit code, the frozen-test hashes and the
agent's `SIGNAL:` line. A run starts on `[route] small` at low effort. `--continue` with words
carries on the last session. `--unfrozen` turns the frozen-test check off for test authoring.

An existing test the agent changed ends an ordinary run (not a build, not blind, review on) in one of
two ways, decided by the review's structured `TESTS: expected | weakened <files>` line, never by
Prism reading the diff: after the check passes the reviewer gets the names of the changed tests (Prism's
hash facts) and the request; `expected` lets the run end done and lists the files first (log line,
`run-state.json` `tests_changed`, `run.state`, TUI, egui and web summaries); `weakened`, a missing or
unclear line, a review that could not run, or a review switched off keep the stop ("needs you"). A test
file accepted this way stays accepted only byte for byte; a later change to it stops. A build's cards
keep every existing test frozen: their tests are the spec.

### The check and its kind (`[check]`, `check.rs`)

Not every project writes end-to-end tests. Measured (ladder-bench, SLOWDOWN.md): an unconditional
"write at least one e2e test and run it yourself" line made Qwen spend 2-3 times the tokens after the
fix already passed. So the check has a kind, found from the files with no model: Playwright set-up
-> `npx playwright test` (e2e); `Cargo.toml` -> `cargo test`; a `package.json` test script ->
`npm test`; `pytest.ini`/`conftest.py`/`tox.ini`/pytest in `pyproject.toml` -> `pytest`; `go.mod` ->
`go test ./...`; a Makefile `test:`, `check:` or `sim:` target -> `make <target>` (all `run`).
`prism init` saves it as `[check] cmd` and `kind` and says so in plain words; with nothing found
it asks once (Check setup or `[check] cmd`). The run agent's line follows the kind
(`prompts/check-run.md`: run it once at the end and stop when it passes; `check-e2e.md`: cover the
request with an end-to-end test). One request may say otherwise with a leading `/test:run "<cmd>"`,
`/test:e2e`, `/test:none` (no check; the agent says how it verified) or `/test:write` (new tests
first). The old `[checks] test`/`e2e` keys still count when `[check] cmd` is empty.

### Escalation: automatic step-up by default, recommend mode opt-in

Owner decision 2026-12-06: "Merge, auto on by default". `[escalate] auto = true` is the default: a
failed check (one the agent did not write) steps up small -> medium -> large by itself, in a fresh
session with a handoff. Setting `[escalate] auto = false` turns on the recommend mode below (the
user steps in); the rest of this section describes that opt-in mode. Making recommend the default
later is justified only by the blind benchmark at the end of this section.

- Strike 1 (with `auto = false`): the check (one the agent did not write) fails. The run tries once more on the same size,
  in a fresh session with a handoff (the user's words, the check's output tail, the agent's own
  `SIGNAL:` note as the ruled-out line).
- Strike 2 on the same size: the run stops, the work tree stays, and the run is "needs you" (red in
  the TUI and egui dashboards; a terminal message; `needs_you` in
  `.prism/runs/run-state.json`). It shows the check command, the last 15 lines of its output, what
  the agent said it tried (the structured `SIGNAL:` note, no prose parsing), and ranked options with a
  one-line reason and rough cost, default first:
  1. Add the missing fact: the user types one line, it is appended to the rules file (`AGENTS.md` or
     `CLAUDE.md`), and the run retries on the same size. Evidence: a person-written rules line moved
     results 6/18 -> 18/18, and agents do not ask for missing facts on their own.
  2. Try the next size: a fresh session with a compact handoff (brief, failing log tail, ruled-out
     note). Shown with its real model ("Try Sonnet 5.5 (the medium size)", from prompts/messages.md),
     with "about 5 to 8 times the cost of a run at this size" (small -> medium). Absent on the last size.
  3. Split it: the user names a smaller first step, which becomes the request.
  4. Stop here: nothing more runs; the tree is the user's.
- Enter takes the default: `add-fact`, or `[escalate] default = "add-fact" | "size-up" | "stop"`.
  The default is listed first.
- `prism run --continue` answers a stopped run: on a terminal it asks (Enter, a letter or a number);
  `--option add-fact|size-up|split|stop` with `--text "..."` answers from a script, and `--size up`
  is the explicit size-up. A budget stop, a usage limit or a guard stop are unchanged.
- Headless (`--headless`, or no terminal): stop with **exit code 3** and the options in the
  run-state JSON so a script or remote client can pick with `--continue --option`. Nothing escalates
  in recommend mode (`auto = false`); with the default `auto = true` the run steps up by itself and
  only stops (as needs-you) when the last size fails.
- Prompt and option texts live in `prompts/messages.md` (`esc_*`), not in Rust.

Blind benchmark that would measure it (not yet run): tasks where the small size fails its check
twice. Arms: (A) automatic size-up (`auto = true`), (B) add-fact with a scripted user who types the
one missing fact, (C) size-up chosen by a scripted user, (D) stop. Same tasks, same frozen tests,
checks the agent did not write; report pass rate, dollars and minutes per arm, and how often the
scripted user's fact matched the real cause. Until then the order of the options is a recommendation
from the evidence table, not a measured ranking.

### Evidence

| Kept | Measured result | Report |
|---|---|---|
| "search every matching site" line in the `run` role | small model on 2/5/8-site bugs 0/5 -> 5/5 with the line; a "re-run the tests" control did nothing | council6-bench E1 (`~/Documents/projects/council6-bench/REPORT.md`) |
| Blind folders by sandbox mount (`--blind`, `[testbench] blind`): hidden from every command and from `Read` | blind testbenches caught 99% of hard planted bugs vs 87-92% for self-written ones (n=12 per arm); needed for honest benchmarks | sv-shaping benchmark report (2026-12-06): blind vs self-written testbenches against 19 hard mutants |
| Frozen-test hash + check exit code as the gates | a green check obtained by editing existing tests proves nothing (covered by `tests/run.rs`) | `tests/run.rs` |
| Deleting the old task machinery | one run path instead of tasks, board, planner, workflows | commit 71461c9 |

### Removed until there's evidence

Everything below is in the tag `preflight-full-2026-12-06` (`git show preflight-full-2026-12-06`).

| Removed | What would justify it |
|---|---|
| `prism ready` (facts, check, check-shown-red, `--ask`) | an experiment where runs with `ready` beat runs without it on the same tasks, with the spec in the repo (earlier: no gain once the spec was there) |
| `prism debrief` | learned one-line rules that change a later run's result (automatic debrief: 1/6 vs 6/6 for a person's line, so only a person-written line is worth testing) |
| `prism new` wizard and `prompts/flows/*` | the templated prompt passing more than the plain words at equal cost (earlier: templates cost 16-25% more, no gain) |
| `route` rules (medium for no check/spec or testbench authoring, large for the pre-run audit, `[route] private`) and `prism route` | a paired run per rule showing the bigger model wins enough to pay for itself |
| `prism tb-gate` (two-sided testbench gate, `gate2` before) | an end-to-end run showing the gate catches a bad testbench that blind authoring alone misses |
| escalation rework (`--large`, `--audit`, routing facts) | a ladder comparison on checked tasks against the plain small-then-medium step-up |

Old config keys (`[ready]`, `[route] private`) are ignored with one warning line; `blind` now lives in
`[testbench]`.

Deliberately not built: a model-made brief or transcript, an LLM router, a task-type taxonomy,
predicted multi-site risk, tool allow-list profiles, hard-coded model IDs, the "100k-token cliff"
claim (unverified).

## Verify on Windows locally
CI runs only on release tags, so Windows is checked in the local Windows 11 VM (no GitHub credentials in it):
1. Start the VM and wait for SSH (`./start.sh` then `./ssh.sh hostname` in the VM folder); stop it afterwards if you started it.
2. Export the branch on the host and copy it in: `git fetch origin && git archive --format=tar origin/<branch> > hx.tar`, `scp` it to `C:\hx\` in the VM, extract it to `C:\hx\src` with `tar -xf`.
3. Install the CI toolchain per user: `rustup toolchain install 1.93.1 --profile minimal --component rustfmt --component clippy`, and run with `$env:RUSTUP_TOOLCHAIN="1.93.1"`.
4. In `C:\hx\src` run what the windows job runs: `cargo clippy --workspace --all-targets -- -D warnings`, `cargo build --workspace --locked`, `cargo test --workspace --locked`.
