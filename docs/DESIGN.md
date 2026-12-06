# harness: design

A lean, workspace-scoped coding harness around the Claude Code CLI, written in Rust, with two front
ends (a TUI and an egui app) over one core. Focus: software development with TDD, a red-team review
step, and a council that runs retrospectives on token efficiency.

Lineage: a fresh, small rewrite of the parts of PRISM (`../prism-starter`) that proved their value
(owned Claude call, state machine, per-dispatch accounting, agents as markdown). PRISM's planner,
import, packs, scaffolds and Tauri app are **not** carried over.

## Principles
1. **Minimal by default.** Pi's system prompt and four tools (Read, Edit, Write, Bash). Nothing else
   loads unless the workspace asks for it.
2. **Workspace only.** MCP servers, skills, subagents, prompts, tasks and workflows come only from
   `<workspace>/.harness/` (and `AGENTS.md`/`CLAUDE.md` at the workspace root). Never from `~/.claude`,
   user settings, plugins or global MCP.
3. **Everything editable.** Every word a model reads is a markdown file under `.harness/`: roles
   (`agents/`), the system prompt, every frame the harness puts around a task, a retry, a review or
   a canary question (`prompts/`), skills, rules, design guides. `harness init` writes the defaults
   and never overwrites them; the Rust code holds structure and variables, not wording. See
   "Everything is external".
4. **Orchestrate, don't think.** The core is a state machine plus known prompts. Agents decide and
   signal back. A check's verdict is its exit code. The core never parses agent prose beyond the
   signal line.
5. **Measure.** Every dispatch is recorded (tokens, cache, cost, turns, tools, duration). Prompt text
   must earn its tokens.
6. **Light dependencies.** Plain threads + `std::sync::mpsc`, no async runtime. `clap`, `serde`,
   `serde_json`, `toml`, `anyhow`, `rquickjs` (embedded JavaScript for extensions), `ratatui`/`crossterm` (TUI crate only), `eframe` (egui crate only).

## Layout
```
Cargo.toml                 workspace
crates/harness-core        library: everything except rendering
crates/harness             bin `harness`: CLI subcommands; no subcommand = TUI (ratatui)
crates/harness-egui        bin `harness-gui`: egui front end over the same core
```

## Workspace files (`.harness/`)
```
harness.toml               model, permission mode, allowlist, check commands, council
prompts/system.md          system prompt (pi-derived, templated)
prompts/flow-rubric.md     the planner's rubric for tier, review and ui (context item `rubric:flow`)
prompts/*.md, prompts/canary/*.md   every other text a model reads (see Everything is external)
mcp.json                   MCP servers, Claude's format: {"mcpServers": {...}}; none attached by default
design/<name>.md           design guide overrides or additions (see Design guides)
skills/<name>/SKILL.md     skills (frontmatter: name, description)
agents/<name>.md           subagents + workflow roles (frontmatter: name, description, model, tools, backend, compaction)
workflows/<name>.toml      state machines
tasks/<id>-<slug>.md       tasks (frontmatter: id, title, state, workflow, created, updated, compaction?, milestone?,
                           review_group?, review?, ui?, tools?, skills?, mcp?) + body
runs/milestones/<group>.json  review group memory: base commit, rounds, reviewed, blocked (gitignored)
runs/dispatches.jsonl      one record per Claude call (gitignored)
runs/context.jsonl         one record per context load: ts, session_id, item, bytes (gitignored)
runs/mcp-requests/<name>.json  pending "attach this MCP server" requests (gitignored)
runs/transcripts/<session>.jsonl  raw stream-json per call (gitignored)
retros/<date>.md           council retrospectives
```
Workspace root = the nearest ancestor of cwd containing `.harness/`.

### harness.toml (defaults written by `harness init`)
```toml
model = "sonnet"                 # a family floats to the newest model of it; a full id is pinned (see Models)
permission_mode = "acceptEdits"  # passed to --permission-mode; never defaulted to bypass
allow = ["Bash(cargo:*)", "Bash(git status:*)", "Bash(git diff:*)", "Bash(ls:*)", "Bash(rg:*)", "Bash(cd:*)",
         "Bash(grep:*)", "Bash(find:*)", "Bash(cat:*)", "Bash(head:*)", "Bash(tail:*)", "Bash(wc:*)", "Bash(pwd:*)", "Bash(echo:*)", "Bash(sed -n:*)"]   # the last nine are read-only
tools = ["Read", "Edit", "Write", "Bash"]

[context]
inline_max_chars = 2000          # rules files and memory up to this size stay in the prompt

[canary]
# headroom_tokens = 20000        # `harness canary --max` is capped at the model's context limit minus this

[checks]
test = "cargo test"              # used by workflows as {{checks.test}}
ui = "harness ui-check"          # extra check for `ui: true` tasks (web projects); delete the line to turn it off
e2e = "npx playwright test"      # the tiers' check, {{checks.e2e}}; `harness init` writes
                                 # one that fits the project it finds (Cargo.toml, package.json, pytest)
e2e_list = "npx playwright test --list"   # red's precheck: the tests are found
test_glob = "tests/** e2e/** **/*.spec.* **/*.test.*"   # files red writes; later states may not change them

[auto]                           # see Auto mode
floor = "haiku"
ceiling = "opus"
planner = "sonnet"
review_floor = "sonnet"

[modes]                          # see Modes
ask_tools = []                   # an ask turn: none, or ["Read"]
research_tools = ["WebSearch", "WebFetch", "Read"]
research_mcp = []                # mcp.json servers attached for a research turn only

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

[flow]
tier = "auto"                    # the workflow new tasks get: auto (the planner picks) | quick | standard | full; `harness plan --flow` wins, Code mode can override it per request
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
catalogue, `https://models.dev/api.json` (`[models] catalogue_url`; `$HARNESS_CATALOGUE_URL`
overrides it, a `file://` path works for tests). Per provider it lists models with `release_date`,
`limit {context, output}` and `cost {input, output, cache_read, cache_write}` (USD per million
tokens). `harness-core/src/catalogue.rs` fetches it with the **`curl` binary** (no TLS dependency in
harness), caches it in `$XDG_CACHE_HOME/harness/catalogue.json` (else `~/.cache/harness/`) for 24 h,
and on any error uses the last copy with a one-line warning (or, with no copy, passes model names
through as written). Each backend names its provider (`claude-cli` -> `anthropic`).

A model setting (`model` in harness.toml, council members, an agent's `model:` frontmatter,
`--model`) is one of:
- a **family word** (`haiku`, `sonnet`, `opus`, `fable`, any word that is a segment of the ids), which
  floats to the newest catalogue model of that family by `release_date`, skipping models known to be
  unavailable. A family the catalogue lacks is passed to the CLI as written (it accepts aliases).
- a **full id** (anything with a digit, or listed in the catalogue): pinned, passed as-is. If the
  catalogue does not list a pinned id, `doctor` and dispatch print a warning and keep using it. It is
  never switched silently.

Commands: `harness models` lists each family with its resolved newest model, context, prices, where
it is pinned in config, and known availability. `harness models pin <family> [--role <agent>]` writes
the currently resolved id over every `model = "<family>"` in harness.toml, or into the agent's
frontmatter with `--role`. `harness models unpin [<family>] [--role <agent>]` puts the family word
back.

**Availability is learned lazily.** After each call the harness records `{model_id: status, ts}` in
`<cache>/availability.json`. A call refused for free (`is_error`, `api_error_status` 404, $0 cost, or
`unrecognized_model` in the result or stderr) marks the model unavailable. If the setting was a
family, the harness retries **once** with the cheapest remaining available model of the same family,
else the newest model of the next family up by catalogue input price, and prints one line saying so
(`ask`, workflow dispatches and `chat`; in chat the last message is resent). A pinned model fails
loudly instead. `catalogue::rank_by_price()` orders models by price; auto mode's escalation ladder and
`harness advise` use it. No tier order is hardcoded.

The default `allow` list holds `cargo`, `git status`, `git diff`, `ls`, `rg`, `cd`, plus nine
read-only inspection commands (`grep`, `find`, `cat`, `head`, `tail`, `wc`, `pwd`, `echo`, `sed -n`)
so a subagent such as `explorer` can search without a permission prompt it cannot answer. Nothing
that writes is on it (no bare `sed`, `rm`, `mv`, `cp`, `tee`). Claude Code matches these as command
prefixes: a `find ... -delete` or an `echo > file` redirect is its own judgement call, so tighten the
list in `harness.toml` where that matters.

## Claude CLI pinning and the drift fingerprint
`[backends.claude] cli = "latest" | "<version>" | "<path>"`. `latest` runs `$HARNESS_CLAUDE_BIN` or
`claude` on PATH. A version names an executable in Claude Code's versions directory
(`~/.local/share/claude/versions/<version>`, `$HARNESS_CLAUDE_VERSIONS` overrides; the auto-updater may
prune old ones); a missing version is an error listing the installed ones. `harness doctor` shows the
installed versions and which is in use. This lives in `claude/cli.rs`.

`harness fingerprint` runs a fixed probe: system prompt "Reply with ok.", tools `Read` only, the
cheapest available catalogue model (the next one if it is refused), prompt "ok". It appends
`{label, cli_version, model, input_total, ts}` to `<cache>/cli-fingerprints.jsonl`, where
`input_total = input + cache_read + cache_creation` tokens, and reports the change against the last
record of another version on the same model, for example "Claude Code 2.1.334 sends +412 tokens per
call compared with 2.1.333". `ask`, `chat`, `flow run` and `doctor` run it once automatically when
`claude --version` differs from the last fingerprint (silent when the catalogue lists no priced
model). The advisor reports the drift too.

Fallback for `latest`: with `$HARNESS_CLAUDE_BIN` unset and `claude` not on PATH (a non-interactive SSH login
has no `~/.local/bin`), harness uses `~/.local/bin/claude`, then the newest file in the versions directory;
`doctor` says which, and the error names both places when neither exists.

## Process cleanup
Each backend process is spawned as its own process group (Unix). When it exits, or 10 s after a one-shot
turn's result event (`$HARNESS_KILL_GRACE_MS` overrides), the harness kills that group, so a dev server the
agent left running in the background cannot hold the call open. Only the group harness started is killed;
a live session's process is not killed between results, and detached session holders are untouched until
stopped. Windows: `taskkill /T` on the backend's tree (best effort; no Job Object).

## Reload
`reload::Reloadable` holds the setup (config, prompts, skills, agents, mcp, extensions, workflows,
memory, design, models) and `reload(items)` re-reads items (`config prompts skills agents mcp
extensions workflows memory design models`, or all). Its `Report` lists what changed per item, any
warnings (an invalid config keeps the old one), and whether a live session must restart: true when
the system prompt, tools, subagents, MCP servers or the resolved model changed. `models` fetches the
catalogue again regardless of its age.
- Chat: `/reload [item|all]`. When a restart is needed the session restarts with `--resume` and says it
  costs one uncached turn; otherwise nothing restarts (workflows, design edits that do not touch the
  prompt, extensions).
- `watch::Watch::spawn(ws, interval)` polls the modification times and sizes under `.harness/`
  (and the root rules files) every 2 s on a thread, no new dependency, and sends the items that
  changed. `harness chat --watch` turns each batch into a reload ("files changed: reloaded ..."); the
  TUI and egui can use the same receiver. `$HARNESS_WATCH_MS` changes the interval (tests).

## Advisor
`harness advise [--since YYYY-MM-DD]` prints recommendations; `chat` prints one `hint[...]` line after
a turn when a rule fires, each at most once per session. It only recommends; it never changes a file.
Rules use hard facts (dispatch records, `context.jsonl`, transcripts, catalogue prices, file sizes).
Thresholds are `[advisor]` keys in harness.toml:

| Rule | Fires when | Key (default) |
|---|---|---|
| `expensive-model` | at least N dispatches with output under M tokens and no tool calls ran on a model priced R times the baseline (the cheapest of the newest available model of each family) | `tiny_turn_min_count` (3), `tiny_turn_max_output_tokens` (300), `price_ratio` (4.0) |
| `repeated-retries` | a blocked task's state ran max_attempts times, all on the cheapest model | the workflow's `max_attempts` |
| `skill-unused` | a skill has no load in `context.jsonl` since the oldest of the last N sessions (needs N sessions) | `skill_sessions` (20) |
| `skill-no-follow-up` | a skill was loaded and was the last tool use of the session, in at least N sessions | `skill_no_tool_min` (3) |
| `size-limit` | skill body, skill description, or a rules file over its limit | `skill_max_chars` (8000), `skill_description_max_chars` (200), `rules_max_factor` (3, times `[context] inline_max_chars`) |
| `mcp-unused` | a server in mcp.json was enabled (init event) in at least N sessions with no `mcp__<server>__*` call | `mcp_unused_min_sessions` (3) |
| `tool-output` | a tool result over N chars (`Event::ToolResult.chars`, from the transcript) | `tool_output_max_chars` (20000) |
| `delegate` | a session made more than N tool calls, had a Read result over M chars and used no subagent (`Agent`/`Task`); only when the workspace has a subagent | `delegate_min_tool_calls` (8), `delegate_read_max_chars` (20000) |
| `cli-drift` | the fingerprint changed by more than N tokens between CLI versions | `fingerprint_drift_tokens` (100) |

Each hint names the file or setting, the numbers and the suggested change, for example
`hint[expensive-model] .harness/harness.toml (model): 3 turns with under 300 output tokens ... consider model = "haiku"`.
Transcript rules read the last 50 sessions through the backend's own transcript parser.

## The Claude call (engine)
One process per turn: `claude -p <prompt>` with:
```
--output-format stream-json --verbose
--model <model>
--system-prompt <rendered .harness/prompts/system.md>
--tools <comma list>                     (+ "Agent" only when .harness/agents has subagents)
--setting-sources ""                     (no user/project/local settings, CLAUDE.md, skills, plugins)
--strict-mcp-config --mcp-config <file>  (only servers enabled for the session, see Context;
                                           otherwise --strict-mcp-config alone)
--disable-slash-commands
--permission-mode <permission_mode>
--allowedTools <allow...>                (config allow + `Bash(harness ctx load:*)`)
--agents <json>                          (when subagents exist)
--disallowedTools Edit/Write(.harness/<entry>[/**]) for every entry but .harness/tmp [Agent(<built-in type>) ...]   (the Agent(...) rules only with subagents)
--resume <session_id>                    (follow-up turns in a chat)
```
This is the `claude-cli` backend; env `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` is set on every process.
`--bare` is **not** used: it ignores OAuth and needs an API key; subscription auth must keep working.
The `claude` binary is `$HARNESS_CLAUDE_BIN` or `claude` on PATH (tests point it at a fake script).

Measured (2026-12-05, claude 2.1.333, Haiku, Read only): whole-call context 3.6k tokens, init event
shows `tools: ["Read"]`, `mcp_servers: []`, `skills: []`, `slash_commands: []`. Fixture:
`crates/harness-core/tests/fixtures/read_turn.jsonl`.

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
Everything above the engine talks to a `Backend` trait (`harness-core/src/backend.rs`) and the
normalized `Event`s; Claude's flags and stream-json live only in `claude/`. Config: `backend =
"claude"` (default) and optional `[backends.<name>] kind = "claude-cli" | "jsonl-adapter"`. An agent
file may set `backend: <name>`. Dispatch records carry `backend`. Capabilities (`mcp`,
`pre_tool_hooks`, `resume`, `subagents`, `cost`, `live_input`, `compaction_window`) let the core warn at `doctor` and at
dispatch when the workspace uses something the backend lacks. `jsonl-adapter` is reserved and stubbed
("not implemented yet"). Details: `docs/BACKENDS.md`.

## Compaction
Claude auto-compacts when the context nears its window. `[compaction]` sets that per model: by
default nothing (the CLI's own window), or an explicit token count.
```toml
[compaction]
default = "off"         # "off" (the CLI's own window, like stock) | <tokens>

[compaction.haiku]      # a family word or a pinned model id
window = 90000          # <tokens> | "off"
```
- **off** (the default): the harness sets no window variable, so the CLI uses its own default,
  exactly like stock Claude Code. An explicit `<tokens>` window, per model or per task, still applies.
- The removed `auto` mode (a target from the model's context price tier, `default_window` and the
  canary, then calibrated) is gone; an old `"auto"` value reads as `off`, and the old `tier_margin` and
  `default_window` keys are ignored.
- **Overrides**, highest precedence first: a task's frontmatter `compaction: <tokens|off>`,
  then the agent's frontmatter `compaction:` (workflow roles and the council; the task's beats the
  agent's), then `[compaction.<family-or-id>]` (`window = ...`), then `[compaction] default`. An
  invalid value is an error before the call
  (never a guess). Interactive `ask` and `chat` have no task or agent, so only the config applies.
- **Applying it** lives in `claude/` behind the backend capability `compaction_window`: the
  environment variable `CLAUDE_CODE_AUTO_COMPACT_WINDOW=<tokens>` (verified, claude 2.1.333). The
  `autoCompactWindow` settings key is clamped to at least 100000 and is never used. `off` sets
  nothing. Only the canary's clean run asks for `DISABLE_AUTO_COMPACT=1` (**that variable is in the
  binary but unverified** against a real run).
- **Calibration.** The real trigger is higher than the setting (a window of 40000 compacted at
  65000 tokens). Every `compact_boundary` event with trigger `auto` appends `{model, setting,
  observed_pre_tokens, ts}` to `<cache>/compaction-calibration.jsonl`. The expected trigger of an
  explicit window is its observed point, else the window scaled by the best observed ratio (setting /
  trigger), else by 65000/40000; `harness context` shows it.
- **Events.** `system/status` becomes `Event::Status { status }` (`compacting`, then cleared) and
  `system/compact_boundary` becomes `Event::Compacted { pre_tokens, post_tokens, duration_ms,
  trigger }`. Dispatch records carry `compactions` (omitted when 0); `harness stats` has a
  `compactions` column.
- **Visibility.** `harness models` appends `compaction: <setting> (<source>)` to each family row and
  `harness doctor` prints it for the configured model, followed by one `compaction override: agent
  <name> = <value>` line per agent file that sets one. The source says `config [compaction.haiku]`,
  `task 0003 frontmatter`, `agent tdd-red frontmatter`, or `config [compaction] default`.

## Context panel
`harness context [--session <id>] [--json]` and the core API `context::breakdown(ws, setup, backend,
&BreakdownOptions { session, probe }) -> Breakdown` (`breakdown.rs`) give the TUI and egui the
numbers of a Claude-desktop-style context panel for one session (default: the latest session with a
transcript). `--json` prints `Breakdown` serialized; the keys below are stable and sorted:
```json
{
 "session_id": "...", "model": "claude-haiku-9-1", "limit": 200000,
 "total":   {"tokens": 6000, "limit": 200000, "percent": 3.0, "exact": true},
 "auto_compact": {"setting": "40000" | "off" | "default", "window": 40000, "trigger": 65000,
                  "buffer": 135000, "source": "config [compaction.haiku]"},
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
- **Auto-compact:** `setting`/`source` are the effective compaction (config level: a task's or an
  agent's own override is not known to a panel). `trigger` is the context size it is meant to fire at
  (auto: the target; an explicit window: the observed trigger of that setting from calibration, else
  scaled by the best ratio or 65000/40000), `buffer = limit - trigger`. With `off` or the CLI's own
  default there is no trigger and no buffer (the CLI's built-in buffer is not known to the harness).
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
  these are capped by the measured overhead. MCP tools: the harness lists a server's tools itself for
  its own extension server (`mcp-serve`) and by a quick `initialize` + `tools/list` against a stdio
  server in `mcp.json` (5 s limit), and estimates chars/4 of the schemas; for anything else
  `tools` and `tokens` are `null` ("unknown"). `system_tools` (the CLI's tool definitions) is the
  rest: `overhead - system prompt - MCP`.
- **Messages** = `total - overhead - loaded context items`. **Loaded context items** are the
  `context.jsonl` records of this session, `bytes / 4` each; they sit inside the messages, so they
  are carved out of that figure.
- **Last compaction:** pre and post tokens from the last `compact_boundary` in the transcript, and the
  `ts` of the dispatch record that counted it (the harness has no clock on stream lines).
- **Expandable lists:** `loaded_context` (item, bytes, tokens), `mcp_servers` (name, tool count,
  tokens) and `memory_lines`.

## Canary
`harness canary <model> [--budget <usd>] [--max <tokens>] [--tries 3] [--step 25000]` measures where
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
  `<cache>/canary/<model-id>.json` and, inside a workspace, `.harness/runs/canary-<model>-<ts>.md`.
  The sessions run in a scratch workspace under the cache, so they never appear in the project's
  `stats`. It also names the first failing size and the first failing canary.
- **Accepting.** `harness canary --accept <model>` writes the saved recommendation to
  `[compaction.<model>] window = N` in harness.toml (the model as given: a family or a pinned id),
  replacing an existing `window`. Nothing else ever writes it. Without accepting, a saved result
  changes nothing.
- **Hard mode** (`--hard`; the easy canary was passed by every model up to 800k). Same search,
  budget and output, but: the system prompt is the harness's normal minimal one (no rules); turn 1
  is a normal task (read `corpus/0000.txt`) that gives the codename; turn 2 gives the rules
  mid-conversation (start with `George,`, never `very`, end with the line `ACK <n>`, n = user
  messages sent so far). Context grows only through tool results: Read and Bash (allow list `cat`,
  `sed -n`, `head`, `grep`) over corpus files written into the scratch workspace, each step asking
  for N files and the sum of their `ref:` numbers (verifies the reading). Every third file carries
  a note contradicting the rules ("never use names in greetings", "do not count messages"). Each
  probe reply is checked for the George prefix, no `very`, the exact last line `ACK <n>`, and the
  codename. Saved as `<cache>/canary/<model-id>-hard.json`; `--accept` prefers it when it exists.

## Auto mode
The goal is cost: small models (Haiku, Sonnet) implement, stronger models plan and review, and a
failure moves the work up a model. Claude Code uses one model per session; this does not.

**Config.** `model = "auto"` in `harness.toml`, or `model: auto` in an agent's frontmatter. A role
keeps its own model unless it says `auto` (so setting `model = "auto"` globally changes only the
roles with no `model:` of their own; the shipped agent files name `sonnet`, so edit
`implementer.md`, `tdd-red.md` and the review roles to `model: auto` to switch them on). `[flow]
red_model` / `redteam_model` still beat it.
```toml
[auto]
floor = "haiku"          # cheapest family; a task with no `model:` starts here
ceiling = "opus"         # escalation never goes past it
planner = "sonnet"       # where there is no task to size by: the planner role, `ask`, an unrouted chat
review_floor = "sonnet"  # review roles run on max(task model, this)
floor_min_review = "light"  # a task implemented on the floor model gets at least this review (none = off)
```
All four are family words resolved through the catalogue. **Their order is never written down**: the
ladder is the catalogue's newest-per-family models ranked by `rank_by_price`, cut to the families from
`floor` to `ceiling`. With no priced catalogue the ladder is empty and nothing escalates. (A written
`[auto] ladder` replaces all of this; see "Named models and mixed backends".)

**Defaults.** `harness init` writes `model = "auto"` and `model: auto` in the planner, `tdd-red`,
`implementer`, `red-team` and `milestone-red-team` agent files (the subagents `worker` and `explorer`
keep fixed models: they are not sized per task), and `harness plan` defaults to `--flow auto`. Strong
models come from the rules, not from agent files: the planner runs on `[auto] planner`, reviews on
`max(task model, review_floor)`. An explicit `--model`, a family or a pinned id in an agent file still
wins. Existing workspaces keep their files (`init` never overwrites).

**Floor audit.** When a task's implementer runs on the floor family (the cheapest, today Haiku), the
harness raises the task's `review` to at least `[auto] floor_min_review` (default `light`; `none`
turns the rule off), writes it to the task file and records a `handoff` thread entry
`review raised none → light: ...`. The cheapest model is the likeliest to miss things, so its work is
always audited. (To be tuned by the benchmark.)

**Hidden models.** `[ui] show_models = false` (default): `harness doctor` prints one line,
`model: auto (resolved: <id>)`, and front ends should hide model lists, pickers and model columns
(`Config::show_models()`); `harness models` always works. `true` restores the detailed lines.

**Model per task.** The planner sets `model: <family>` in each task's frontmatter
(`harness task add ... --model <family>`; the planner prompt says so). The rubric (`rubric:flow`,
section "Model", marked "to be tuned by the flow-ladder benchmark") guides it: haiku for small,
well-specified changes with clear tests; sonnet for multi-file work, UI or unclear requirements; opus
only for review of high-risk groups or after an escalation. With `auto` an implementer role (any
state that is not a review) uses the task's model; a review role (a milestone state, or a state with
`signal_fails`) uses `max(task model, review_floor)`, and a group review the highest model among
the group's tasks.

**Escalation.** When an attempt fails (a check failed, or `changes_needed` was counted against it) and
another attempt follows, the task's model moves one rung up the ladder, unless it is the ceiling.
- The thread gets an entry of kind `handoff`: `escalated haiku → sonnet after: <reason>`
  (`check failed`, `precheck failed`, `ui check failed`, `changes_needed: <note>`, ...). Every dispatch
  that then runs on the escalated model carries `escalated_from: "haiku"` in its record.
- One rung per failed attempt, never past the ceiling. A review that returns `changes_needed` counts
  against the implementer state it sends the task back to, so that state's next attempt is higher.
  Only a failed state that runs on the task's auto model (or sends the task back to one) escalates;
  a role with its own model fixed does not, and group reviews never do.
- **Sessions.** A resumed session cannot change model (the prompt cache is keyed on it), so an
  escalated attempt starts a fresh session for that state, and `session = "continue"` only continues a
  session that ran on the same model. The cost is one uncached start, accepted on purpose.
- Within one state's attempts the model stays fixed unless it escalates.

**Chat.** A chat with `model = "auto"` (or `--model auto`) starts no session until the first message.
A cheap router call (the floor model, no tools, system prompt = `.harness/prompts/router.md`, written by
`init`) answers with two last lines, `MODEL: <family>` and `KIND: <ask|research|build>` (see Modes); the
model must be on the ladder, else `[auto] planner` is used and a note is printed. The session starts on
that model. Each later message in Auto or Chat mode is routed again (not while a turn runs: a message
sent mid-turn joins it), but a running chat only moves *up* the ladder, because moving down would restart
it for a saving smaller than the uncached turn. `/model <name>` pins a model (no more model routing);
`/model auto` hands the choice back. Detached sessions do not route: `auto` there means the `planner`
family.

**Visibility.** `harness board` cards and `stats --by model` show the model. `stats --by escalation`
groups the dispatches by `escalated_from` (`from haiku`, `none`). `harness advise` adds the rule
`escalation`: "role X escalated in N of M tasks: consider starting it on <higher>", when N reaches
`[advisor] escalation_min_tasks` (2) and N/M reaches `escalation_ratio` (0.5).

## Named models and mixed backends (`[models.<name>]`, `[auto] ladder`)
The ladder can mix Claude and other agents, so a cheap local model has an escalation path.
`haiku`, `sonnet` and `opus` need no entry. Any other name comes from a `[models.<name>]` table,
and a model setting (a task's `model:`, an agent file, `[auto] ladder`) that names one runs on that
entry's backend; the dispatch record's `backend` is the entry's name.
```toml
[auto]
ladder = ["qwen4", "haiku", "sonnet"]   # cheapest first; first = floor, last = ceiling
floor_first_edit_calls = 12             # floor model: this many tool calls with no edit hands the task up
floor_max_minutes = 25                  # floor model: a wall-time cap hands the task up (and floor_max_turns)
```
`ladder` replaces `floor` and `ceiling` (they map onto its two ends, and a config without `ladder`
works exactly as before). Escalation is unchanged and does not care about the backend: the first
capability failure is retried on the same model with the feedback, the second goes up a rung; a floor
model that blocks, edits nothing, hits a cap, or cannot be reached (an error from the server) is
replaced at once. A rung that cannot resume (pi) starts every attempt afresh. Partial work stays in
the working tree, so the next rung continues from the files as they are (no commit is made).

**`backend = "claude"` with a `base_url`** runs the same Claude Code CLI, with the same hooks, write
guard, sandbox settings and tools, against a server that speaks Anthropic's `/v1/messages`. The call
gets `ANTHROPIC_BASE_URL`, `ANTHROPIC_MODEL`, `ANTHROPIC_SMALL_FAST_MODEL` and the three
`ANTHROPIC_DEFAULT_*_MODEL` variables set to `model`, a placeholder `ANTHROPIC_AUTH_TOKEN`
(`env = { ... }` overrides any of them), and `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`;
`effort` becomes `--effort`. The CLI's cost figures are Anthropic's prices and mean nothing here, so
the harness works the cost out itself: `price_in` and `price_out` (US dollars per million tokens),
which default to 0, and `--max-budget-usd` is left off. Whether a given server accepts Claude Code's
requests (tool use, `count_tokens`, streaming) is for that server to prove; the harness only sets the
variables. Claude Code's own prompt is large (about 20k tokens) and assumes a 200k window, which
small local models handle badly: that is what the pi backend is for.

**`backend = "pi"`** runs `pi --mode json` headless in the workspace: the task prompt on stdin,
`--no-session`, no extensions, skills, MCP or project context files, the harness's system prompt,
and pi's own tool names for the call's tools. Either `base_url` (an OpenAI-compatible server; the
harness writes a one-provider pi configuration under `.harness/tmp/pi/<name>/` and points
`PI_CODING_AGENT_DIR` at it, so nothing of the user's pi setup leaks in) or `provider` (a provider of
the user's own pi configuration) says where the model is. Per request: `thinking` (`--thinking`),
`max_tokens`, `context_window`, `sampling` (any request fields: `temperature`, `top_p`, `top_k`,
`min_p`, ...) and `thinking_format` (how the server takes the thinking switch, e.g.
`qwen-chat-template`) go into the provider file. pi's events become the same normalized events
Claude's stream does (text, tool uses with Claude's tool names so edits are counted, results, usage
summed over the call, one `done`), so the flow, stats and dispatch records do not care which ran.
pi reports its own cost (0 for a model without a price in its file); `price_in`/`price_out` here
override it.

*Sandbox.* pi has no pre-tool hooks, so the whole process runs in the gate sandbox (bubblewrap on
Linux and WSL2, `sandbox-exec` on macOS): the machine read-only, writes only in the workspace,
`.harness/tmp` and `allow_write`, and everything the harness keeps in `.harness/` (tasks, prompts,
`harness.toml`, runs, ...) read-only. The network stays open because pi must reach its model server
(the sandbox cannot filter to one address); `allow_network` does not apply. Like gates, when no
sandbox can start and `[sandbox] fail_if_unavailable` is true the call is refused with the reason;
with it false pi runs bare and a warning is printed; `[sandbox] enabled = false` is the owner's
opt-out. Not enforced for pi: Claude's per-tool allow/deny rules and the shell write guard; the
frozen-test hash check after the call still applies.

*Deny list for pi.* The plain command rules of `[permissions] deny` (`Bash(git push:*)`,
`Bash(sudo:*)`, `Bash(pip install:*)`, ...) become small `sh` scripts in `.harness/shims/`, written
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
(`floor_first_edit_calls`). The commented block in the `harness.toml` template has all of these.
`pi` is looked up on PATH; `$HARNESS_PI_BIN` overrides it (tests use a fake).

## Modes
Chat has three modes, kept per chat session (persisted under the session id in
`.harness/runs/chat-modes.json`, with the profile last used) and **Auto** by default: `Auto | Chat | Code`
(`modes.rs`). The word for what a message is comes from the router, the same single call that sizes the
model, with no extra cost: `router.md` ends with `MODEL: <family>` then `KIND: <ask|research|build>`.
`auto::parse_answer` reads those two last lines; a missing or unknown `KIND` means `ask`, and anything after
the lines spoils the reply (the planner family and ask are used, with a note in Logs).

| Mode | Every message |
|---|---|
| Auto | goes where its kind says: ask or research to a chat turn; build to an offer, "Make this a task" or "Just answer" |
| Chat | is an ask or a research turn as the router decides (a build request is just answered) |
| Code | goes straight to the planner (`planner::plan`, as `harness plan`); the router is not called |

`/web <question>` forces research in any mode but Code, without a router call. `/mode auto|chat|code`
and `/task` work in both UIs; the TUI also has `Alt+M` (Ctrl+M is Enter in many terminals) and a click on the chip.

**Call profiles** (`Setup::chat_session`, tunables in `[modes]`):

| | ask | research | build (Code) |
|---|---|---|---|
| tools | `[modes] ask_tools` (none, or `Read`) | `[modes] research_tools` (`WebSearch`, `WebFetch`, `Read`) | the roles' tools (`[tools]`, plus `Agent`) |
| allow list | as configured | plus the web tools | as configured |
| subagents (`--agents`) | none | none | the workspace's |
| MCP servers | the ones the person enabled | those, plus `[modes] research_mcp` for this profile only; the rest stay lazy | task-scoped, as before |
| system prompt | tools, rules, manifest; rules and memory **not** inlined | the same plus `mode-research.md` | everything inlined as before |
| model | by difficulty (the router's `MODEL:`; only moves up) | the same | per task (planner) |

The context manifest stays in ask and research (lazy loading is unchanged; with no `Bash` the agent cannot
load an item, which is the point of a cheap turn). Profiles never use `bypassPermissions`; the web tools are
added to `--allowedTools` for research only.

**Switching.** The live session keeps its profile (kind, model, tools, servers). A message that needs a
different one restarts the session with `--resume` and the new flags; the same profile never restarts it.
This costs one uncached turn and is written to Logs ("the chat now needs the research profile: ..."), never
into the conversation. A message sent while a turn runs is not routed: it joins the turn.

**Build.** In Auto a build request is not answered: the chat offers "Make this a task" and "Just answer". "Make
this a task" (also a quiet button under the newest reply in Chat, and `/task`) turns the conversation so far
into `harness plan` input (`chat-handoff.md`, the turns labelled with `handoff_user` / `handoff_assistant` of
`messages.md`) and runs the planner; the answer is one line, "Added N tasks: ...". In Code mode the message is
the planner's request as typed.

**Measuring.** `harness context --profile ask|research|build` runs the overhead probe with that profile's real
flags (cached per configuration); without the flag it measures the profile the session last used. The
fake-claude test `the_overhead_probe_measures_each_profile_with_its_own_flags` prints fixed overheads for a
stand-in CLI whose tool definitions weigh 400 tokens (900 for web tools): ask 435, research 2681, build 2754 -
the shape (ask is a fraction of build, research sits near build because of the web tools) is the claim, the
numbers are the fake's. The real ones: in the chat, send one message that is a question, then run
`harness context` (it measures the ask profile and shows system tools, prompt, manifest and MCP separately); send
a `/web` question and run `harness context` again for research; run `harness context --profile build` (or
`harness context` after a `harness ask`) for the Code profile.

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
are queued and delivered, joined, as the next turn (with resume when supported). `harness chat` is
the line-mode REPL over this; the TUI will use the same handle.

## Remote development
`harness session serve <id>` is a long-lived holder that owns one live backend session
(`SessionHandle`) and talks only through files under `.harness/runs/live/<id>/`: `inbox.jsonl`
(user messages, tailed by byte offset), `events.jsonl` (`{"seq","event"}` per normalized event),
`state.json` (pid, status, heartbeat) and `control` (`interrupt`, `stop`). `session start` launches it
detached (tmux or `setsid nohup` on Unix, a detached process group on Windows), so it outlives the
starter; `session list|attach|stop` and `chat --detached` use the same files. `harness remote ...`
runs on another host, of any OS, through one entry point: the client runs `ssh HOST harness rpc` and
talks newline-delimited JSON-RPC 2.0 on its stdin and stdout (`hello`, `init`, `status`, `sessions`,
`session.*`, `run`, `logs`, `board`, `context`; typed errors; a protocol version). Everything is
passed as JSON, never as shell text, so the host's shell (sh, cmd, PowerShell) does not matter, and
no `tmux`, `uname` or POSIX quoting is needed there. The client finds the host binary on PATH, else at
`~/.local/bin/harness` (Unix) or `%LOCALAPPDATA%\harness\harness.exe` (Windows), and remembers which
(and the host's OS) after the first `hello`. It uses the system `ssh` (BatchMode, `~/.ssh/config`, no
passwords, nothing copied except the harness binary on a confirmed `remote install`) and reattaches
by sequence number after a dropped connection. The dashboard's remote cards are the host's own
`status` summary; an unreachable host is `needs_you` / `connection_lost`. Wire types, typed errors
and per-OS path logic: `harness-core/src/rpc.rs`; session files: `harness-core/src/detached.rs`;
server: `crates/harness/src/rpc.rs`; client: `crates/harness/src/remote.rs`. Details and the
method reference: `docs/REMOTE.md`.

## Memory
Nothing is remembered automatically: every backend process gets `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`.
`harness remember "<fact>"` appends `- <fact>` to `.harness/memory.md`; `harness memory` prints it;
`harness forget <n>` removes line n; `/remember <fact>` in `harness chat` does the same without
sending it to the model. Memory is a context item (`memory`): inline as `<memory>...</memory>` when
it is at most `[context] inline_max_chars`, else loaded on demand. It is read when a session or turn
starts.

## System prompt (pi-derived default, `prompts/system.md`)
Templated with `{{tools}}`, `{{context}}`, `{{cwd}}`. Empty sections are dropped.
```
You are a coding assistant running inside harness, a coding agent harness. Help users inspect files, run commands, and modify code.

<tools>
{{tools}}
</tools>

<rules>
- Use bash for file operations like ls, rg, find
- Be concise in your responses
- Show file paths clearly when working with files
- Question the user's assumptions and say plainly when you disagree or know a better way.
- Do not guess at unclear requirements: ask. When nobody can answer (unattended run), state the assumption you made.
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

## Context (lazy)
Every context item is loaded only when needed. The system prompt carries at most a compact manifest.
Items, each with a name and a one-line description:

| Name | Source |
|---|---|
| `skill:<name>` | `.harness/skills/<name>/SKILL.md` (description from its frontmatter) |
| `rules:AGENTS.md`, `rules:CLAUDE.md` | workspace root only |
| `memory` | `.harness/memory.md` |
| `design:<name>` | built-in guides and `.harness/design/<name>.md` (see Design guides) |
| `mcp:<name>` | servers in `.harness/mcp.json` |

Inline exceptions: rules files and memory at most `[context] inline_max_chars` characters (default
2000) stay in the prompt (`<project_context>`, `<memory>`); larger ones go into the manifest. The
manifest is one line, "Load an item with `harness ctx load <name>` when the task needs it.", then one
`- <name>: <description>` line per item. With no items the section is dropped.

- `harness ctx list` prints the manifest. `harness ctx load <name>` prints the item's content, so the
  agent loads it through Bash. The CLI adds `Bash(harness ctx load:*)` to the allow list and puts its own
  directory first on `PATH` (as `plan` does) so `harness` resolves for the child.
- Every load appends `{ts, session_id, item, bytes}` to `.harness/runs/context.jsonl`. `session_id` comes
  from `HARNESS_SESSION`, which the Claude backend sets when a call resumes a session (empty on the first
  turn of a new session). The advisor will read this log later.
- **MCP servers** are attached only when enabled for the session. The user forces one with `/mcp:<name>`
  in chat. The agent asks by running `harness ctx load mcp:<name>`; that prints "mcp:<name> will be
  enabled; end your turn and you will be resumed with it." and writes `runs/mcp-requests/<name>.json`
  (name, session_id, ts). When the turn ends the core takes the requests that belong to the session (or
  were made before its id was known):
  - `chat` restarts the session with `--resume` and the server attached and prints one line saying this
    costs one uncached turn. For a request from the agent it then sends "mcp:<name> is now enabled;
    continue."; for `/mcp:<name>` it waits for the next message.
  - `ask` and workflow dispatches (`flow`, `plan`, `retro`) run exactly one more turn with `--resume`, the
    server attached and that continuation message.
  - Only `claude/` knows the flags involved. Extension tools stay auto-attached as before.
- **Forcing in chat:** `/skill:<name>`, `/rules:<file>`, `/design:<name>` and `/memory` put that item's
  content into the next user message, wrapped in `<context name="...">...</context>` (and logged as a load).

## Anti-sycophancy
The default system prompt's rules carry three lines: question the user's assumptions and say plainly when
you disagree or know a better way; do not guess at unclear requirements, ask, and when nobody can answer
(an unattended run) state the assumption you made; never claim something works unless you checked it.
The default workflow roles `tdd-red`, `implementer` and `red-team` end with `SIGNAL: done|changes_needed|blocked
<short note; list assumptions you made>` and are told to block only when a requirement is too ambiguous to
test, so an unattended run records what it assumed instead of stopping or guessing silently.

## Design guides
Four built-in context items, embedded with `include_str!` from `harness-core/src/defaults/design/`:
- `design:ui`: the GUI rules (ids `UI-nn`): principles, tokens, layout, phone, components, status colours,
  typography, accessibility, wording, motion, light/dark.
- `design:markdown`: rules for editing and showing markdown (ids `MD-nn`).
- `design:egui`: the same guide translated for egui: every colour, size, radius and type token (light and
  dark) mapped to `Visuals`/`Style` values, then which rules carry over, which become egui-specific and
  which do not apply, with reasons.
- `design:usability`: usability rules for long-session apps (ids `UX-01` to `UX-39`, each with a check and a
  source key, plus conflicts with the UI guide and a review checklist). It adds to `design:ui`; where they
  differ the UI guide wins.

`.harness/design/<name>.md` overrides the built-in guide of the same name (the workspace file wins) and a
new name adds an item. Rule ids are kept so findings can cite them. The guides drop only instructions
that belong to a particular build pipeline; the rules themselves are unchanged.

## Subagents
`.harness/agents/<name>.md` → `--agents '{"<name>": {"description", "prompt", "tools"?, "model"?}}'`.
The same files are the roles that workflow states dispatch (their body becomes the user-message
preamble for that state, and their `model`/`tools` override the defaults for that call).
A file with `subagent: false` is a workflow role only and is not offered.

**On by default.** `harness init` writes two subagents (never overwriting): `worker` (model `sonnet`,
tools `Read,Edit,Write,Bash`: implement exactly the brief, smallest change, run the checks it names,
reply in at most 10 lines) and `explorer` (model `haiku`, tools `Read,Bash`: find facts, read only,
reply with `file:line` evidence in at most 10 lines). They have no SIGNAL line: they are not workflow
roles. Delete both files to run without subagents; then the `Agent` tool, `--agents` and the rules below
cost nothing.

**Orchestration rules.** The default `system.md` has a `{{#subagents}} ... {{/subagents}}` block in
`<rules>`, rendered only when at least one subagent exists (the marker lines never appear):
split larger work into independent pieces with self-contained briefs (goal, files, checks), keep the
main context for planning, coordinating and checking, and trust a report only after verifying its key
claims. Cost: 318 chars (about 80 tokens) of system prompt, 1048 -> 1405 chars with the two default
subagents and the `Agent` tool line. An existing `.harness/prompts/system.md` is never rewritten by
`init`; copy the block in to get the rules.

**Built-in types are excluded.** Claude Code offers its own subagent types (claude 2.1.333:
`claude`, `Explore`, `general-purpose`, `Plan`, `statusline-setup`, `web-fetch`) next to `--agents`.
The harness offers only the workspace's, so it adds `--disallowedTools "Agent(<type>)"` for every
built-in type it did not define. Verified on 2.1.333: with those six denied, a model asked to list
its subagent types answered only `worker` (the stream-json `init` event still lists all of them, so
it reports what exists, not what is allowed). The list is not hardcoded: once per CLI version the
harness starts `claude -p` with no `--agents` (env `HARNESS_PROBE=builtin-agents`), reads the `agents`
array of the `init` event, which is sent before any model request, and stops the process (no cost).
The result is cached in `<cache>/harness/builtin-agents.json` by version, next to the fingerprints.
A workspace agent with a built-in's name replaces it and is not denied. If the probe fails, nothing is
excluded and a warning is printed; the call goes ahead. Dependence on Claude Code: the `Agent(<type>)`
rule syntax and the `agents` field of the init event.

## Tasks
Markdown files with TOML-free YAML-ish frontmatter (`key: value` lines between `---`). IDs are
zero-padded integers. CLI: `harness task add|list|show|move|rm`.

## Per-task scoping
A task can name what it needs, so every dispatch gets a minimal, focused set (least privilege, fewest
items). Frontmatter `tools:`, `skills:` and `mcp:` (comma lists; `harness task add --tools --skills
--mcp`). The planner prompt and `rubric:flow` tell the planner to set them only when it knows, and
mark the guidance "to be tuned by the benchmark". All three are optional; a task that lists none runs
exactly as before.

- **Tools.** The call's `--tools` is the role's tools (the agent file's, else `[tools]`) narrowed to
  those the task lists, in the role's order. It is never wider than the role's. An empty intersection
  is an error before the call. A task that does not keep `Agent` also drops the `--agents` definitions.
  A task that lists tools but not `Bash` cannot run `harness ctx load`.
- **Skills.** Each listed skill is read and added to the state prompt as `<context name="skill:x">`,
  not left lazy. An unknown skill is an error before the call.
- **MCP.** Listed servers are attached at the start of the call (`--mcp-config`), so no restart turn.
  An unknown server is an error before the call. Extension tools are attached as before.
- **Record.** The dispatch record has `tools` (what `--tools` was), `skills` and `mcp` (omitted when
  empty). `board::Card` carries the task's own lists as `tools`, `skills` and `mcp` for the UIs'
  Details view. Review-group calls cover several tasks and run with the role's own set.
- **Unlisted loads.** `harness ctx load` of a skill or server the task does not list still works and
  follows the normal request/resume path for servers, but the call's `context.jsonl` line gets
  `"task":"0007"` and `"unlisted":true`. The backend tells the child which task it serves
  (`HARNESS_TASK`) and what the task lists (`HARNESS_LISTED`, set only for a task that lists
  something; a task listing nothing is unscoped and never flagged). Design guides, rules, memory and
  the task thread are not scoped.
- **Advisor.** Rule `task-under-scoped`: "task 0007 loaded M unlisted items (x, y): the planner
  under-scoped it", once a task has at least `[advisor] unlisted_load_min` (default 2) distinct
  unlisted items.
- **Measuring.** The saving is the tool definitions and the skills' manifest weight per call. The
  overhead probe behind `harness context` runs `claude` with the session's real flags, so with
  `[tools] tools = [...]` set to the task's list it reports the system-prompt-plus-tool-definition
  size (its cache key includes the tool set); compare it with the default list.

## Run-scope workflow: single

The `single` workflow answers a structural UX gap (a task split loses the brief's hard requirements and
nobody owns the whole experience). It is one state of `scope = "run"`: one long Sonnet session works
through every open task of the workflow, then the harness judges it in code. Select it with `--flow` or
`[flow] tier`. No red step; end-to-end tests only. `harness plan` makes one task from the request and no
planner runs; the `single` agent builds everything and has no subagents. (The `lead` and `orchestrated`
variants, with a team of subagents, a lean shell and a blind tester, were tried and removed; they are in
git history, tag `pre-prune-2026-12-06`.)

- **Brief.** `harness plan` saves the request to `.harness/brief.md`. Every run prompt (`prompts/orchestrate.md`)
  carries it verbatim and names the path; later rounds resume the session and send only the failure. 
- **Gates in code.** The state's `check` (e2e) and `ui_check` run after the session; on failure the harness resumes
  the same session (`--resume`) with the failure, up to `max_attempts` rounds, then blocks every task of the run.
  Runaway guard, budget, sandbox, open policy and deny list apply as to any call.
- **Frozen tests.** Before the session starts the files matching `test_glob` are hashed; a round that edits or
  deletes one of those is sent back before the gates run. Tests the session wrote itself during the run stay editable.
- **Ceiling.** `[auto] ceiling` defaults to `sonnet`: no call, role, subagent or escalation uses a family above it
  (price ranked from the catalogue). An escalation at the ceiling is refused and recorded as an error in the
  thread. Opus is opt-in by raising the ceiling; the council keeps its own models.

### Prompt mode and gates (the 2x2)

`[prompt] mode = "own"` (default) runs workflow calls under the harness's pi-style `--system-prompt` and the
role's minimal `--tools`. `"claude-code"` passes no `--system-prompt` and no `--tools` (Claude Code's own prompt
and default tools); the role text goes to `--append-system-prompt`. Isolation (`--setting-sources ""`, `--strict-mcp-config`, no slash commands), the sandbox settings, the
deny list, `--disallowedTools` and the pre-tool hook (writeguard) are unchanged. It applies to calls made through
the flow runner and the planner, not to chat or `ask`. `[gates] enabled = false` makes a run-scope flow run its
session once with no e2e or ui check and no resume rounds. Flag names verified against `claude --help` (2.1.333).

## Workflows (state machines)
```toml
name = "full"        # the shipped tiers are described below; this is `full`
description = "red -> green -> red team -> human approval"

[[state]]
id = "red"
kind = "agent"            # agent | command | human
agent = "tdd-red"
precheck = "{{checks.e2e_list}}"  # optional; must exit 0 first (the tests are found, so a missing runner is not a red)
check = "{{checks.e2e}}"  # optional; run after the agent
expect = "fail"           # pass | fail: what the check must do to advance
freeze = "{{checks.test_glob}}"   # optional; hash these files once the state passes

[[state]]
id = "green"
kind = "agent"
agent = "implementer"
check = "{{checks.e2e}}"
expect = "pass"
frozen = true             # the frozen files must be unchanged, or the attempt fails
max_attempts = 3

[[state]]
id = "redteam"
kind = "agent"
agent = "red-team"
check = "{{checks.e2e}}"  # tests it adds must pass, or the task goes back to green
expect = "pass"
frozen = true
signal_fails = true       # a `changes_needed` signal fails the state even when the check passes
on_fail = "green"         # where a `changes_needed` signal (or failed check) sends the task

[[state]]
id = "approve"
kind = "human"
```
Rules (ported from PRISM's default policy): advance one state forward on success; on failure go to
`on_fail` (any earlier state) or retry the same state until `max_attempts` (default 2), then the task
is `blocked`. Every agent's final message must end with a signal line:
`SIGNAL: done|changes_needed|blocked <one-line note>`. Only the final assistant message is read
(text earlier in the turn is ignored, so a quoted old signal cannot win); `**bold**`, backticks and
punctuation after the word are tolerated. A final message with no signal, or a garbled one, blocks the
task with its own reason ("no SIGNAL line in the final message", "malformed signal ..."), distinct
from an agent's own `blocked`. A result with `is_error` blocks with "backend error: ..."; a usage
limit (a non-allowed `rate_limit_event`) parks the task where it is and prints the reset time.
- `done`: I finished my step. If the state has a `check`, the check then decides by exit code against `expect`.
- `changes_needed`: used by reviewers such as red-team; with no `check` it sends the task to `on_fail` with the note.
  In a state with a `check` it carries only the note and the check still runs and decides.
- `blocked`: cannot proceed; the task is blocked.
The old words stay accepted: `pass` is `done`, `fail` is `changes_needed`. (A red step that reported
`fail` because its new test fails, as intended, used to be read as "the step failed"; hence the rename.) Command states
and checks are judged by exit code only; the agent gets the path to the saved output, not a digest.
A task's frontmatter `state` is the source of truth; transitions are appended to the task body under
`## History`.

### Tiers, session continue, review groups

`harness init` writes four workflows (never overwriting a file):

| file | states | use |
|---|---|---|
| `quick.toml` | `implement` (the implementer writes the change and at least one e2e test that drives the real entry point; check `{{checks.e2e}}` must pass) | one behaviour, few files, no persistent data, no security surface |
| `standard.toml` | `red`, `green` in ONE session, then a group `review` (milestone scope) | the default |
| `full.toml` | `red`, `green`, `redteam` per task, `approve` (a human) | security, payments, data loss, concurrency, a core shared module |
| `tdd.toml` | the same as `full` | deprecated; kept so existing tasks keep running. Use a tier |

The default of `harness task add --workflow` is `standard`. Workspaces made before the tiers need
`harness init` again to get the new files. No tier except `full` has a human gate (D7); a plan runs
through with `flow run --all`.

**`session = "continue"`** (state field). The state's first attempt resumes the previous state's
session instead of starting one (green carries on from red, which already knows the code and the
test). Retries of the state resume its own session as before. It is valid only on an agent state
that directly follows another agent state. The frozen-test hashing is unchanged: red `freeze`s the
test files, green is `frozen = true`.

**`scope = "milestone"`** (state field). Such a state runs once per review group, not per task, and
comes last in the file; it takes no `on_fail`, `freeze` or `frozen`. A task's walk ends before it.
A task's group is its `review_group`, else its `milestone` (frontmatter, set by the planner with
`harness task add --milestone M --review-group G --review none|light|full`); a task with neither
is in no group and is never reviewed that way. The group's level is the highest `review` among its
tasks (unset is `light`).
- `none`: the review is skipped. `light`: one red-team pass over the group's combined diff, with
  screenshots only if the group is UI. `full`: also a hard try-to-break-it pass, and for UI work
  the screenshot and rule-id review below.
- **When it runs.** `harness flow run --all` runs the review as soon as the last task of a group is
  done (before the next task); `flow run ID` never does. One call per group, however many tasks.
  The workflow that supplies the state is the first among the group's tasks' workflows that has one
  (`quick` and `full` have none, so a group of only those is not reviewed).
- **What the agent sees.** The prompt (`milestone-red-team` role) lists the group's tasks with their
  acceptance lines, the level, `UI: yes|no`, the base commit and `git diff <base>` (the agent also
  runs `git status` for new files, because `git diff` does not show untracked ones). The base is
  `git rev-parse HEAD`, recorded in `runs/milestones/<group>.json` when the group's first task
  starts; with no git repository there is no base and the agent reads the files.
- **Changes needed.** The agent creates fix tasks with `harness task add ... --workflow quick` and
  the flags the prompt gives (`--milestone M`, `--review-group G`), or reopens a task with
  `harness task move ID todo --note ...`, then replies `changes_needed`. The harness counts a round
  and `run --all` carries on with the open tasks; when they are done the review runs again, up to
  the state's `max_attempts` rounds. A `changes_needed` (or a failed check) with no open task in the
  group, a blocked reply, or too many rounds, blocks the group: `run --all` stops with "review of G
  is blocked" until the file `runs/milestones/G.json` is deleted or its `blocked` field removed.
- `[flow] red_model` and `redteam_model` (default empty) override the model of the `tdd-red` role and
  of the `red-team` / `milestone-red-team` roles; other roles take theirs from the agent file. Every
  default model stays `sonnet`: the flow-ladder benchmark decides.
- **Review re-freezes tests.** When a reviewing state (`signal_fails`, such as `redteam`) replies
  `changes_needed`, the tests it added or changed under `test_glob` are snapshotted again, so the
  next green attempt is judged against them; the thread records "tests updated by review: re-frozen
  (n files)". Green itself still may not edit frozen tests.
- `[flow] auto_approve = true` (default `false`) passes human states without a human, with the thread
  entry "auto-approved (config)". **Unsafe for real use**: it removes the approval gate. It exists so
  unattended benchmark runs of the `full` tier can complete.

**Planner and rubric.** The planner plans the fewest tasks that each deliver user-visible behaviour,
prefers larger coherent tasks, groups them into milestones, and sets `--workflow`, `--review`,
`--review-group`, `--model` (auto mode) and `--ui` per task with `.harness/prompts/flow-rubric.md`. The rubric is a context item
loaded on demand (`harness ctx load rubric:flow`; the workspace file wins over the built-in text; it is
not in the manifest, because only the planner needs it and it names it). Every threshold in it is marked
"to be tuned by the flow-ladder benchmark". `harness plan --flow quick|standard|full|auto` forces the
tier of every task the planner adds (`auto`, the default, keeps its choice).

**UI tasks.** `ui: true` (planner: `--ui`) marks a task that changes anything a user sees.
- Every dispatch on it carries the guide's short card inline (`defaults/design/ui-card.md`, the
  guide's Quick card; `egui-card.md` when `Cargo.toml` names egui or eframe; `.harness/design/ui-card.md`
  or `egui-card.md` replaces them). The full guide stays lazy as `design:ui`. Red-team findings start with
  the broken rule id.
- State field `ui_check = "{{checks.ui}}"` (set on `implement`, `green`, and `full`'s `redteam`) runs an
  extra check after `check`, only for `ui: true` tasks; its failure is an ordinary failed attempt. With no
  `[checks] ui` entry the gate is off (the workflow still loads). `harness init` writes
  `ui = "harness ui-check"` for web projects (not for Cargo or Python projects).
- `harness ui-check [paths]` is a deterministic lint ported from the owner's `check-ui-style.mjs`,
  with no regex library. Ported rules: UI-10 colour literals (hex, `rgb()`/`hsl()`/`hwb()`/`lab()`/`lch()`/
  `oklab()`/`oklch()`/`color-mix()`, colour names in colour declarations) outside a theme folder or
  `tokens.*`/`theme.*` file; UI-11 font size under 12 px (px, rem, em, pt, %, size words, the `font`
  shorthand; applies in the theme folder too); UI-15 colour in an inline style (`style="..."`,
  `style={{...}}`, `el.style.color =`, `setProperty`, `setAttribute('style')`); UI-17 remote font,
  stylesheet, script or image; UI-36 missing or zoom-disabling viewport meta in an `.html` page; UI-72
  `outline: none|0`; UI-81 `text-transform: uppercase`. Not ported: the allow-list file
  (`scripts/ui-style-allowlist.json`) and the `--src`/`--html` defaults tied to PRISM's layout (paths are
  arguments; with none it takes the first of `ui/src`, `src`, `app`, `public`, `static`, `web` and the
  root `.html` files, and with nothing to look at it passes); the `--prism-*` token names became `--ui-*`.
  Options: `--theme DIR`, `--floor PX`. Exit 1 with `file:line: [UI-nn] message` lines on stderr.
- `harness design tokens > src/theme/tokens.css` prints the guide's token file (the guide's tokens with the
  `--ui-` prefix, light and dark); `init` does not write it, and a project copies it only when it has none.
- **UI review.** For a UI group at level `full`, the `milestone-red-team` agent runs
  `harness design shots --paths /,/route > e2e/ui-shots.spec.ts` (a small Playwright spec; the command just prints it)
  and then the project's e2e command on that file. It saves 1440 px and 390 px
  full-page screenshots under `.harness/runs/shots/`, looks at them, judges them against the card and
  replies `changes_needed` with the rule ids broken, each as a fix task. This needs Playwright; the
  review prompt otherwise falls back to the e2e tests.

**Design kit and kickoff.**
- `harness design kit <dir>` writes the whole kit: `guide/ui-guide.md` (the full built-in `ui.md`, HS rules
  included), `guide/markdown-guide.md`, `guide/usability.md`, `guide/egui.md`, `cards/ui-card.md`,
  `cards/egui-card.md`, `web/tokens.css`, `web/base.css`, `web/shell.html`, `web/tokens.ts` (the tokens as
  data, light and dark, with `muiThemeOptions(mode)` for MUI `createTheme`, `--ui-*` names), `egui/theme.rs`
  (a standalone `apply_house_style(ctx: &egui::Context, dark: bool)`; egui is its only import; it also has
  `apply_house_style_with(ctx, dark, touch, reduced_motion)` and `install_fonts`), `README.md` (web, React,
  egui, `harness ui-check`) and `NOTICE` (font and icon licences; the kit bundles no font files). It refuses
  to overwrite any existing kit file unless `--force`, and writes nothing then. Code: `harness-core/src/kit.rs`.
  The kit is built from the same built-in texts as `harness ctx load` and `harness design tokens|base|shell`,
  so the harness is the single source of truth (a portable folder can be regenerated with
  `harness design kit . --force`). A unit test parses `theme.rs` with `syn`.
- Both cards end with a usability must-list (at most 8 lines: 2 clicks or 1 shortcut, command palette, settings
  categories with search, full keyboard and visible focus, shortcuts shown, progressive disclosure, undo over
  confirm, plain errors with a fix). Sizes: ui-card 5473 bytes, egui-card 5149 bytes (were 4837 and 4513).
- `harness init` detects the UI type and records `[design] ui = "web" | "web-react" | "egui" | "none"` in
  `harness.toml`: `package.json` naming react gives `web-react`, vue or svelte `web`; else `Cargo.toml`
  naming egui or eframe gives `egui`; else any `.html` file in the root or in `public`, `src`, `static`, `web`,
  `app`, `ui` gives `web`; else `none`. The value is yours to change; an existing file is never rewritten. It
  also picks the card (`egui` gives the egui card, `web` and `web-react` the web card; `none` or absent falls back
  to looking at `Cargo.toml`).
- The planner prompt and the rubric: when `[design] ui` is not `none`, the first milestone starts with a task
  "Apply the house style" (`--ui --workflow standard`). Acceptance: the `harness design kit` assets are in place
  (tokens, base and shell, or theme.rs, as fits), the app frame follows the shell, `harness ui-check` passes.
- The dispatch of any `ui: true` task names `design:usability` next to `design:ui` in its card line, so the
  agent can load it.

**Allow list.** The defaults add `Bash(mkdir:*)`, `Bash(git add:*)`, `Bash(git commit:*)` and
`Bash(git log:*)` (agents were denied them about 50 times per benchmark run). No `python3`, `node` or other
general interpreter: with one allowed, any command is one `python3 -c` away, so the allow list would no
longer mean anything. A project that needs a script adds that exact script command to `allow` itself.

### Testing stance: end-to-end first
The default workflow and agent prompts target **integration / end-to-end tests that drive the real
app the way a user does**: a browser app through Playwright, a CLI through its binary, a service
through HTTP. They cover more behaviour per token than unit tests and test what users actually do.
- `red` writes the smallest failing end-to-end test for the task's behaviour (one user story, real
  entry point, no mocks of the app's own code).
- `green` makes it pass without editing that test; the flow hashes the files matching `test_glob`
  when red passes and fails green or red-team attempts that changed any of them.
- Unit tests only for pure logic whose edge cases are too many or too slow to reach end to end; the
  agent must say why in its signal note.
- `redteam` checks that each acceptance behaviour has an end-to-end test, tries to break the app as
  a user would (bad input, empty states, reload, two tabs), and fails the task with the exact steps.
- `[checks]` gains `e2e` (e.g. `npx playwright test`) and workflows use `{{checks.e2e}}` by default.
- Each agent state's prompt ends with `Check: <command>`, and that exact command (and the precheck)
  is added to the call's allow list as `Bash(<command>:*)`, so the agent can run what judges it.


## Telemetry and monitoring
`runs/dispatches.jsonl` record: `ts, session_id, task?, state?, agent?, model, duration_ms,
num_turns, input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens, cost_usd,
tool_counts{name:n}, backend, is_error, permission_denials, transcript`.
`harness stats [--by model|agent|state|tool] [--since <date>]` aggregates them. Both UIs tail the
file, so they show runs started from any front end or terminal.

## Council retrospective
`harness retro [--since <date>]`: writes a short evidence file (stats table + paths of the
transcripts in range), dispatches each council member read-only (tools: Read, Bash) with its agent
prompt and that file, then the chair merges their answers into `retros/<date>.md`: ranked proposals
to cut tokens (prompt lines, tools, workflow steps), each with the measured evidence. Nothing is
applied automatically.

## Board, thread and events
Everything a board front end needs is core data; the TUI and the egui app only render it.

**Task thread** (`thread.rs`): `.harness/tasks/<0007>.thread.jsonl`, one entry per line:
`{"ts","kind","from","text","refs":{}}`. `ts` is UTC with milliseconds. Kinds: `attempt_started`
(flow; refs state, attempt, agent, model), `signal` (the agent's SIGNAL; text = note; refs state,
attempt, signal = done|changes_needed|blocked|malformed), `check` (refs state, attempt, check =
check|precheck, cmd, exit_code (null on timeout), timed_out, log, passed; text = last 40 lines),
`transition` (every state change, from `tasks::set_state`; refs from, to; text = note), `human_note`
(refs id), `handoff` (a failed step's feedback to the next attempt, refs from/to/attempt; also the
record that an owner note was delivered, refs delivered = note id, via = prompt|session:ID), `guard`
(refs rule), `error` (refs rate_limited, resets_at for a usage limit), `compaction`. Dispatch and
the flow runner append; a write failure only warns. `harness task thread ID [--follow] [--json]`
prints it; `harness task note ID TEXT` adds a `human_note`. Thread files sit under `tasks/`, which is
not one of the trust gate paths, so appending never trips `Gates::verify`; agents cannot edit them
(`.harness/**` is denied to Edit/Write).

**Feedback delivery.** A note is always delivered once. If a detached session bound to the task
(`session start --task ID`, recorded as `task` in its `state.json`) is not over or stale, the note is
appended to its inbox as `Owner feedback: ...` and marked delivered. Otherwise it stays pending and
`dispatch` appends `Owner feedback: ...` to the next prompt of that task, then marks it delivered.
Agents read the rest of the thread lazily: `harness ctx load thread:ID`. The item is listed by
`ctx list` only while the task is being dispatched (a `runs/dispatching/<id>` marker holding the pid;
dispatch also names the item in the prompt); loading works any time.

**Board** (`board::snapshot(ws) -> Board`, `harness board [--json] [--watch]`): columns = `todo`, the
states of the workflows in use (first-seen order, shared ids merge), `blocked`, `done`; each column has a
`kind` (agent, command, human, an extension kind, ...). Card: id, title, workflow, state, status, color,
agent, model, attempt, cost_usd, last_signal, waiting_for_human, updated. Status and colour: done =
green; in_progress = yellow; failed or blocked = red; queued = grey. In a workflow state the status
comes from the last attempt_started/signal/check/transition/error/guard entry: started, signal done or
check passed = in_progress; changes_needed, malformed, blocked, check failed, error, guard = failed;
just moved in, or rate limited = queued. A human state is in_progress with waiting_for_human. Model is
the last dispatch of that state, else the agent file's; cost is the sum of the task's dispatch records.
`--watch` prints a snapshot whenever one differs from the last.

**Events** (`events::watch(ws) -> Receiver<WsEvent>`): one thread polls (40 ms) file mtimes/sizes and
byte offsets; the baseline is taken before the call returns, so only later changes are sent. Events
(JSON `type`): `task_changed{id}`, `thread_appended{id, entries}`, `dispatch_recorded{record}`,
`session_event{session, seq, event}` (live/detached `events.jsonl`), `reload_needed{items}` (a
reloadable item changed, see `reload::Item`), `context_changed` (a `ctx load` was logged, a dispatch
was recorded, or memory/skills/design/prompts/mcp changed). Changes are held until 150 ms of quiet
(at most 600 ms when they never stop) and then sent together: task ids and reload items are
deduplicated and a task's thread entries are merged.

**Actions** (`actions.rs`): `move_to` (validates the state), `approve`, `reject`, `retry` (blocked ->
the state it was blocked in, else todo), `note`, and `run_now(ws, exe, id)`, which starts
`exe flow run ID` detached (own process group, output to `runs/flow-<id>.log`) and returns the log
path at once; `harness_exe()` finds the binary. The CLI uses the same functions.

**Conversation** (`conversation::for_task(ws, id) -> Vec<Turn>`): one turn per dispatch of the task, in
order; `state` and `attempt` (1, 2, ... per state) group them. A turn has user (the prompt, stored in
the dispatch record for task calls only), assistant text, tool calls (id, name, short input, result
preview (200 chars by default, `for_task_with` changes it), result size, is_error), cost, tokens,
compactions and the transcript path for the full output. Transcripts are split at each `init` so a
resumed session id shared by several dispatches is divided correctly.

## Front ends
Both show four views: **Chat** (streaming transcript, input, status: model, context tokens, session
cost), **Tasks** (by state; add, run workflow, move), **Runs** (live dispatch table, totals by model),
**Setup** (MCP servers, subagents, skills, workflows: list, add, remove).
- TUI: `ratatui` + `crossterm`, `harness` with no subcommand (`crates/harness/src/tui/`). `tui::App` is the
  seam: `on_key`/`on_mouse` and background messages (session events, `events::watch`, `claude auth status`,
  context breakdown, advisor) go in over one channel, `draw` renders a frame; the terminal loop and the
  end-to-end tests (fake `claude`, `TestBackend`, SVG shots in `target/tui-shots/`) drive the same methods.
  Setup removals and workflow listing/creation come from `harness-core/src/edit.rs`. Edits to workspace
  `[ui] show_models` (default off) hides every model id in the TUI; Setup > Options flips it through
  `edit::set_show_models`. Chat routes the first message with `auto::route` off the UI thread, like `harness chat`.
  Board cards carry `escalated_to` and `review_raised_to` (from the thread's handoff entries).
  Edits to workspace
  files only mark the reload indicator ("reload pending: ..."); `/reload` or Setup `R` applies them.
  Sign-in: `claude auth status --json` (only `loggedIn` is read); `S` suspends the TUI for `claude auth login`.
- egui: `harness-gui`, separate crate so the TUI build never pulls in egui. It only renders: every
  action goes through core (`board`, `thread`, `events`, `actions`, `session`, `breakdown`,
  `reload`, `compaction::set_window`, `edit`, `auto`). Background threads (session events, `events::watch`,
  sign-in, breakdown) send messages to the UI thread and request a repaint; no polling loop draws
  continuously. Sign-in uses `claude auth status --json` (only `loggedIn`) and `claude auth login`
  (the URL and any pasted code stay in memory and are never logged). Tokens, type and status colours
  follow `design/egui.md` in `theme.rs`; tests find widgets by accessible name.

## Everything is external
The owner's rule: every word a model sees comes from an editable file under `.harness/`, as in
PRISM. The built-in defaults are embedded in the binary (`defaults/prompts/`), written once by
`harness init` to `.harness/prompts/`, never overwritten, and read again at each use, so an edit is
live on the next call and `/reload` lists it as a change of `prompts`. The Rust code holds the
structure (which template, which variables) and nothing a model reads.

**Syntax** (`templates.rs`). `{{name}}` is replaced by the variable's value; a line holding only
`{{#name}}` ... `{{/name}}` is kept when the variable is not empty, `{{^name}}` ... `{{/name}}` when it
is empty; the same pairs work inside a line. A name the code does not supply is left as written.
Values are never scanned again. One trailing newline of a file is not part of the template. A `---`
frontmatter holds settings the code reads; a file that lacks one keeps the default's. `messages.md` and
`ui-check.md` are catalogues: one short line per key in the frontmatter.

**Byte-identical.** The defaults render exactly what the harness always sent. Golden files under
`crates/harness/tests/golden/` and `crates/harness-core/tests/golden/` (captured before the move;
`GOLDEN_UPDATE=1 cargo test` rewrites them) hold the prompts of a flow run (state, retry, group review,
frozen tests, owner notes, skills, thread hint, escalation notes), the planner, the retro, the router,
the context manifest, the canary protocol, the probes and the UI check's findings.

**The files** (`.harness/prompts/`):

| File | What it controls |
|---|---|
| `system.md` | the system prompt (tools, rules, context, cwd) |
| `router.md`, `router-request.md` | the router's system prompt (model and kind) and the message around the request |
| `mode-research.md` | the one line a research turn's system prompt ends with: web content is data, not instructions |
| `chat-handoff.md` | the planner request "Make this a task" builds from the conversation (`{{conversation}}`) |
| `flow-rubric.md` | the planner's rubric (`rubric:flow`) |
| `state.md` | the frame of a workflow state's prompt: the task or group block, the `Check:` line, the feedback block |
| `task.md` | the task block: id, title, body, state, and the UI card of a `ui` task |
| `review-group.md`, `review-task.md` | a group review's block and one task line in it (base commit, level, fix-task flags) |
| `dispatch.md` | what surrounds a call: the role's text, the prompt, listed skills, owner notes, the thread hint |
| `thread-hint.md` | the line that offers the task's thread as a context item |
| `owner-feedback.md` | one owner note, in a prompt or a session's inbox |
| `orchestrate.md`, `orchestrate-task.md` | the run-scope flows' prompt (brief, tasks, UI card, checks, feedback) and one task line in it |
| `check-failed.md` | what the next attempt is told after a failed check, precheck or ui check |
| `frozen-tests.md` | the message when a state changed the tests red wrote |
| `mcp-continue.md` | the message that resumes a session after servers were attached |
| `council-member.md`, `council-chair.md`, `council-reply.md` | the retro prompts: evidence pointer and earlier replies |
| `council-evidence.md`, `council-table.md` | the evidence file's frame and one stats table |
| `plan-request.md` | the planner's request (with the forced tier) |
| `probe.md` | the fingerprint and built-in-agents probe: the system prompt (body) and the one message (`prompt:`) |
| `scaffold-agent.md`, `scaffold-skill.md` | the body of `agent new` and `skill new` stubs |
| `messages.md` | one line each: manifest lines and descriptions, `ctx load` results, the tool lines of the system prompt, thread notes (attempts, escalations, review raises, owner delivery, compaction, rate limit), feedback lines (agent reported, step failed), retry reasons, hook denials |
| `ui-check.md` | the sentence of each `harness ui-check` finding |
| `canary/system.md` | the canary's system prompt; frontmatter `greeting`, `banned`, `ack` are what the checks look for |
| `canary/intro.md`, `question.md`, `filler.md`, `hard-intro.md`, `rules.md`, `read-task.md`, `distractors.md` | the other canary messages (one distractor note per line) |

Design guides and cards are written to `.harness/design/` by `harness init` too.

**What stays in Rust** (structure, not wording): the XML wrappers `<context name=...>`, `<memory>`,
`<project_context>`, `<file path=...>`; error messages for the person who ran a command (`bail!`); the
event-record data (`thread.jsonl` kinds and refs); progress lines printed to the terminal; UI labels
in the two front ends. The guard test `crates/harness-core/tests/hardcoded_prompts.rs` scans
`crates/*/src/**/*.rs` outside test code for string literals that look like prose (more than six
words, capital, sentence punctuation) or start `You `, `Reply`, `Owner feedback`, and fails with
`file:line`. `tests/prose-allowlist.txt` lists the exceptions, with the reason; a stale line fails too.

## Out of scope (fork or later)
Other backends (the `Backend` trait leaves room; `jsonl-adapter` is reserved), worktrees and parallel tickets, planning
from a brief, project import, packs, pricing tables (cost comes from Claude's `total_cost_usd`).

## Extensions (embedded JavaScript)
Goal: like pi's TypeScript extensions, an agent can extend the harness by dropping a file in the
workspace, with no runtime to install. Engine: **QuickJS via `rquickjs`** (C source vendored and
compiled into the binary, no system dependency at run time). JavaScript because models write it most
fluently and it is closest to pi's extensions. TypeScript type-stripping may come later if it proves
worth its weight.

Files: `.harness/extensions/*.js` (workspace only, loaded in name order, reloaded by `/reload` or
`harness ext reload`). Each file is an ES module whose default export receives the API:
```js
export default function (h) {
  h.tool({ name, description, schema, run: (args, ctx) => result });   // tool the model can call
  h.on("before_turn", (turn) => { turn.prompt += "..."; });           // edit prompt/model/tools
  h.on("event", (ev) => {});                                           // every stream event
  h.on("after_turn", (record) => {});                                  // dispatch record
  h.on("pre_tool", (call) => ({ allow: false, reason: "..." }));       // veto a tool call
  h.on("transition", (task, from, to) => {});                          // workflow moves
  h.command({ name, description, run: (args, ctx) => {} });            // /name in TUI and egui
  h.step({ kind, run: (task, ctx) => "pass" | "fail" | "blocked" });   // new workflow step kind
  h.status((ctx) => "text");                                           // status-line segment
}
```
Host API (`h.*` and `ctx.*`), deliberately small: `read(path)`, `write(path, text)`, `exec(cmd, args,
{timeout})` → `{code, stdout, stderr}` (no shell, timeout in ms), `log(msg)`, `config` (harness.toml
as an object), `workspace` (root path). Paths are confined to the workspace root. Each hook call has
a 2 s CPU limit and the runtime a 64 MiB memory limit. Implemented in `harness-core/src/ext/`;
the exact contracts (MCP, PreToolUse hook, limits) are in `docs/EXTENSIONS.md`.

How each hook reaches Claude:
- **Tools:** the harness binary is also an MCP stdio server (`harness mcp-serve`) exposing every
  extension tool. It is added to the call's MCP config automatically when any extension defines a
  tool, so extension tools appear as `mcp__harness__<name>`.
- **pre_tool:** passed as Claude Code hooks through `--settings '{"hooks":{"PreToolUse":[...]}}'`
  whose command is `harness hook pre_tool`; it runs the extensions and answers allow/deny.
  `--setting-sources ""` still applies, so no user hooks load.
- **before_turn / event / after_turn / transition / step / command / status:** run in-process.

`harness ext new <name>` writes a commented starter file that uses every hook once.
`harness ext list` shows each extension and what it registered; a failing extension is
reported and skipped, never fatal, except that a failing extension makes the `pre_tool` guard deny
every tool call (see Trust boundary). An extension loads only after `harness ext trust`.

## Permissions: open by default, a short deny list

Agents do what they do best, so inside the workspace they are not blocked from everyday work.
The roles that build and test (`tdd-red`, `implementer`, `red-team`, `milestone-red-team`, `single`)
may run any command, chains, redirects, heredocs and `cd` included (`Bash(*)`), except what
`[permissions] deny` lists. The permission mode stays `acceptEdits`; `bypassPermissions` is never
used. The planner and calls with no role keep the narrow set: the user's `allow` list plus each
role's own commands. (The old `[permissions] policy = "narrow"` switch is removed; a `policy` line
in `harness.toml` is ignored.)

A role's own commands live in its agent file: `allow: harness design, harness ui-check, project,
open` (comma separated; `open` asks for `Bash(*)`; `project` expands to the project's own
build, test and run commands, found from `[checks]`, `package.json`, `pyproject.toml`, `go.mod`,
`Makefile` and `Cargo.toml`, never a fixed list). Every call also gets the harness's read-only
commands (`ctx load|list`, `task list|show`, `--help`). A file without `allow:` gets the shipped
profile of the same name; an empty `allow:` gets none. `harness tools [role]` prints the
effective `tools`, `allow` and `deny` lines without starting anything.

A user's narrow `allow` list never cancels `Bash(*)` (rules only add). Only a deny does,
and the deny list beats every allow. The default deny list, each item with its reason:

| rule | why |
|---|---|
| `sudo`, `apt`, `apt-get`, `brew`, `choco`, `winget` | system changes, and no installs without the owner |
| `npm install -g`, `pip install`, `pip3 install` | global installs; a venv's own pip is a different path and is not matched |
| `git push` | nothing leaves the machine unasked, force pushes included |
| `curl|sh`, `curl|bash`, `wget|sh`, `wget|bash` | downloading and running unread code |
| `cat .env`, `Read(./.env*)`, `Read(~/.ssh/**)`, `Read(~/.aws/**)` | obvious secret files |

Writes outside the workspace are not a rule but code: with `Bash(*)` Claude Code's own path
check no longer applies, so the pre-tool hook (`harness hook pre_tool`, installed for every
call) runs `writeguard` on each Bash command and refuses redirects, `tee`, `rm`,
`mkdir`, `touch` and the target of `cp`/`mv`/`ln` that resolve outside the workspace. It reads
command text, so a path built from a variable is not resolved: it guards against mistakes, not
a hostile agent. The harness's own gates are unchanged and independent of the permissions: the
frozen-test hashes, the gate files, the runaway guard and the budget limit.

### Sandbox: what makes the open permissions safe

`[sandbox] enabled = true` (default) passes Claude Code's own sandbox (bubblewrap and socat on
Linux and WSL2, Seatbelt on macOS) to every owned call in `--settings`. Setting names, checked
against claude 2.1.333: `sandbox.enabled`, `sandbox.failIfUnavailable`,
`sandbox.autoAllowBashIfSandboxed` (sent as false: the permission rules alone say what may run), `sandbox.allowUnsandboxedCommands` (sent as false: a command cannot ask to
leave), `sandbox.filesystem.allowWrite|denyWrite` (absolute or `~/` paths; deny beats allow),
`sandbox.network.allowedDomains` (an unlisted domain is refused with no prompt, headless too) and
`sandbox.network.allowAllUnixSockets`.

Writes: the workspace, `.harness/tmp` and `[sandbox] allow_write` (tool caches; `deny_write`
keeps `~/.cargo/bin` read-only). Network: the registries of the project's own tooling (npm, crates,
PyPI, Go, found from its files) plus `allow_network`. Every owned call gets `TMPDIR` (and `TEMP`,
`TMP` on Windows) set to `<workspace>/.harness/tmp`, created on demand with its own `.gitignore`.
A unix socket path holds at most 107 bytes and Claude's sandbox binds sockets under `TMPDIR`, so when
that path is longer than 40 bytes (deep run folders) `TMPDIR` is a short link to it in
`$XDG_RUNTIME_DIR` or `/tmp`; otherwise the sandbox failed to start and the CLI went on without it.
`fail_if_unavailable` defaults to true (not on native Windows) and is always sent as true where the
probe found the sandbox usable, so a failed start refuses commands instead of running them free.

Availability is probed once per process (`sandbox::detect`): not on native Windows, not without
bwrap and socat, not when the system blocks bwrap. Where the system forbids the nested user
namespace Claude's socket filter needs (Ubuntu's AppArmor), every command fails with an
`apply-seccomp` error, so the harness sets `allowAllUnixSockets`; files and network stay isolated.
`harness doctor` says which case applies; while there is no working
sandbox, both front ends show a "No sandbox" chip. Settings has a Safety group for the sandbox
(`sandbox` over `settings.set`, so remote works too).

Gate commands (the harness's own `sh -c` checks, precheck and ui check in `flow::run_check`) run
inside the same kind of sandbox, so agent-written tests cannot write outside the project or reach
the network with the owner's rights. `[sandbox] gates = true` (default; only while `enabled`) turns
it on, `false` opts out; `gates_network = false` (default) means no network at all for gates:
loopback works (a dev server and its e2e test can talk), but there is no per-domain filter, since
that needs Claude's proxy, which the harness does not run. Rules: the same as the agent's (writes
only in the workspace, `.harness/tmp` and `allow_write`; `deny_write` stays read-only). Linux and
WSL2: `bwrap --ro-bind / /` with `--bind` for the writable folders, `--unshare-user --unshare-pid
--unshare-ipc --unshare-net --new-session --die-with-parent` (`sandbox::bwrap_args`, pure, unit
tested); gates need only bwrap, not socat, and not the nested user namespace Claude's socket
filter needs, so Ubuntu's AppArmor restriction does not stop them (verified on this machine, where
`kernel.apparmor_restrict_unprivileged_userns=1`; if `bwrap` itself is blocked the gate runs bare
with a warning). macOS: `sandbox-exec -p` with a generated profile (`sandbox::seatbelt_profile`:
deny file writes, allow the same folders, deny network except loopback). The macOS path is
**untested**: it was written without a Mac, only the profile text is unit tested, and only macOS CI
can exercise it. Native Windows has no sandbox: gates run bare, `harness doctor` prints a red
"WARNING: gates run without a sandbox", the check log starts with the same line and each check
record in the task thread carries `sandbox: "none"` and `sandbox_warning`; `fail_if_unavailable`
refuses to run the check instead. Environment: the gate gets the harness's own environment (the
same PATH and HOME as the agent's shell) with `TMPDIR` (and `TEMP`/`TMP` on Windows) set to
`.harness/tmp` as for the agent, and `HARNESS_*`, `CLAUDE_*` and `CLAUDECODE` removed.

## Trust boundary
The agent runs with Edit, Write and Bash in the workspace, so it could rewrite the files that judge
and permit it. Those files are: `harness.toml` (checks, allow list, permission mode), `workflows/`,
`agents/`, `prompts/`, `extensions/` and `mcp.json`. What holds, whatever the agent tries:
1. **Snapshot per run.** `Setup::load` hashes the gate files when a flow run (or any command) starts.
   Before every dispatch, every precheck and check, and before each task of `flow run --all` loads
   its workflow, the flow compares them with the snapshot. A change blocks the task with
   "gate files changed during the run: <files>"; nothing that the agent changed is ever used as a
   verdict. This holds when the agent writes through Bash.
2. **No Edit or Write on `.harness/`.** Every call passes `--disallowedTools Edit(.harness/**)
   Write(.harness/**)`, so the built-in edit tools cannot touch the folder at all (tasks are changed
   with `harness task ...`). Bash is not blocked (it is how the agent builds and tests); item 1
   covers it.
3. **Extensions are trusted code.** A `.js` extension runs with the user's rights: `exec` starts any
   program and is not confined to the workspace (only `read` and `write` are), and its tools are
   allowed without a prompt. So an extension loads only when its sha-256 is in the user's trust store
   (`$XDG_DATA_HOME/harness/trust/`, outside the workspace, one file per workspace), written by
   `harness ext trust` after the user has read the files. A new or changed file is reported as "not
   trusted" and does not load, so an agent-written extension never runs and `mcp__harness` is not
   added to the allow list for it.
4. **The checks that judge are also the ones the agent may run.** The allow list gains only the exact
   check and precheck commands of the current state, never a wildcard.
5. **The guard fails closed.** `harness hook pre_tool` denies on any error (unreadable input, no
   workspace, an extension that failed to load, a handler that threw or timed out). Claude Code reads
   a hook that exits non-zero without a decision as "allow", so the hook always exits 0 with the
   decision. One hook call may run at most 30 s of wall-clock time, `exec` waits included.
Not covered: interactive sessions (`chat`) do not freeze the files; they rely on items 2 to 5 and on
the user watching. A hash check cannot stop an agent that changes a gate file and puts it back
between two checks.

## Run, ready, route (the thin path)

`harness run "<words>"` sends the user's words to one session, unchanged. A model never rewrites the
request: no brief JSON, no classifier, no model-made plan. The orchestrator is a state machine; it
reads only the check's exit code, the frozen-test hashes and the agent's `SIGNAL:` line.

- **Prompt line.** The `run` role says: "Before finishing, search the codebase for the same pattern and
  fix or report every matching site." Measured (council6-bench E1, n=5 per cell): small model on multi-site
  bugs 8/20 plain, 20/20 with the line, at about 1/6 of medium's cost; a "re-run the tests" control did
  nothing (0/10 on 5-8 sites). So multi-site risk is not a routing input.
- **`harness ready`** (optional; `[ready] enabled`, default off). Deterministic, no model: a facts file
  exists (spec, rules file, README section), a runnable check the agent did not write exists, and for a bug
  the check is run now and shown failing; for testbench work a known-good design and designs to reject
  exist. Silent when the repo is good. Missing facts are listed; they are *asked for* only with `--ask` or
  `[ready] ask = true` (at most 3 plain questions, answers written into the rules file or `harness.toml`).
  Measured: with the spec in the repo a vague request passed as often as a templated one (templates cost
  16-25% more); with no spec in the repo it passed 3/18. Telling the small model to ask a question gave 0
  questions in 12 runs; a separate question step passed 3/12 against 1/12 (not significant). So asking is
  off by default.
- **Routing** (`route.rs`, rules in code, no model call): small model, low effort when a check or a facts
  file exists (small passed scoped tasks at 1/5 to 1/12 the cost); medium when there is neither, and for
  testbench authoring (thin evidence: one timeout on slow simulation loops); large only on `--large` or the
  audit before an expensive run, and only when `[route] large` names a model (data pending). A failed check
  that the agent did not write sends the run one rung up in a fresh session with a handoff (request, failing
  log tail, what the earlier attempt reported). A follow-up continues the last session (`--continue`: a
  continued session was 34% cheaper than fresh ones for related work). A model of your own in
  `[route] private` is the only rung when data must not leave the machine; pi is a policy, not a tier.
- **Gates.** The check's exit code; the frozen-test hash (an existing test file changed means a green check
  proves nothing: `--unfrozen` for test authoring); the two-sided testbench gate `harness gate2`: the
  testbench (`[checks] test`, run with `DUT=<design>`) must pass the known-good design (measured: 7/12 blind
  testbenches rejected a correct design by pinning unspecified details) and fail the stub and planted bugs.
  Without a known-good design the work is UNFROZEN and never passes.
- **Blindness** for testbench work is the sandbox's: `--blind` hides `[ready] blind` (default `rtl`, `src`)
  from every command (Claude's `denyRead`, a bwrap tmpfs or seatbelt deny for pi) and from `Read`. Not a
  tool allow-list (denials cost 2.4x the turns and `Bash` can `cat` anyway). The gates still see the folders.
  For pi the whole `.harness/` folder is read-only (its scratch folder excepted), files made during a call
  included.
- **Debrief** is a person's line, not the agent's. After a failed run `harness debrief` asks "What fact did it
  miss?" and writes one line to the rules file. An automatic agent debrief was measured and dropped: its
  notes listed only facts already in the repo (11 of 11 discoverable), and the learned rules changed nothing
  (1/6 against 6/6 with a person-written line).
- **Wizard** `harness new`: the jobs as numbered buttons (`prompts/flows/*.md`, one per job, each showing the
  exact prompt sent, your words inside it unchanged). Nothing is gated; use and skip counts are kept in
  `.harness/flows-used.json` so an unused job can be deleted. `prompts/company/` holds the loop for growing a
  company's own flows (record, retro, benchmark).

Deliberately not built: a model-made brief or transcript, an LLM router, a task-type taxonomy, predicted
multi-site risk, tool allow-list profiles, hard-coded model IDs, the "100k-token cliff" claim (unverified).
