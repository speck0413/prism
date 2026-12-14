# Backends

A backend runs one coding-agent runtime. The core (engine, dispatch, flow, council, stats, CLI)
knows only the `Backend` trait and the normalized `Event`s. Five are implemented: Claude Code
(`claude-cli`, `crates/prism-core/src/claude/`), pi (`pi.rs`), Google Antigravity's CLI
(`agy.rs`), and Codex and OpenCode (`exec_cli.rs`); all but Claude are chosen by a
`[models.<name>]` entry's `backend` (see DESIGN.md).

## Configuration
```toml
backend = "claude"            # default; the built-in claude-cli needs no entry

[backends.mine]
kind = "jsonl-adapter"        # supported kinds: claude-cli, jsonl-adapter
command = ["my-adapter", "--json"]
```
`[backends.claude] cli = "latest" | "<version>" | "<path>"` pins the Claude executable (see DESIGN.md);
an entry for `claude` without `kind` is `claude-cli`. An unknown kind is an error naming the supported ones. An agent file may set `backend: mine` in its
frontmatter to run that role elsewhere. Every dispatch record has a `backend` field.

## The trait
```rust
pub trait Backend: Send + Sync {
    fn name(&self) -> &str;
    fn capabilities(&self) -> Capabilities;
    fn start_turn(&self, req: &TurnRequest) -> Result<TurnHandle>;      // events over mpsc
    fn start_session(&self, req: &SessionRequest) -> Result<SessionHandle>; // only if live_input
    fn doctor(&self, req: &TurnRequest) -> Vec<String>;                 // lines for `prism doctor`
    // optional, default to "none":
    fn provider(&self) -> Option<&str>;             // model catalogue provider id (claude-cli: "anthropic")
    fn model_rejected(&self, o: &TurnOutcome) -> bool; // refused for free: unknown/unavailable model
    fn runtime(&self) -> Option<Runtime>;           // label + version of the CLI behind it
    fn probe(&self, model: &str) -> Probe;          // fingerprint probe (see DESIGN.md)
    fn transcript_parser(&self) -> Option<TranscriptParser>; // lets the advisor read raw transcripts
}
pub struct Capabilities { mcp, pre_tool_hooks, resume, subagents, cost, live_input, compaction_window: bool }
```
`TurnRequest { spec: CallSpec, prompt }`; `CallSpec` is backend-neutral (model, system prompt, tools,
allowlist, permission mode, MCP config path, subagents, resume id, labels, the loaded `Extensions`,
and `hook_exe`: set when extensions have `pre_tool` handlers and the backend has `pre_tool_hooks`;
the backend must then arrange for `<hook_exe> hook pre_tool` to run before each tool call, see
`docs/EXTENSIONS.md`). When extensions define tools and the backend has `mcp`, the core already
points `mcp_config` at the merged file. `start_turn` streams
`Event`s and must write one dispatch record per result (use `engine::spawn_turn` with a
`ProcessSpec { binary, argv, env, parse }` for process-based backends). The channel closes after the
record is written.

Capabilities drive explicit behaviour: `prism doctor` and every dispatch warn when MCP servers or
subagents are configured and the backend lacks them; resuming on a backend without `resume` is an
error. `session::start` uses `start_session` when `live_input` is true, otherwise the core's queued
fallback (mid-turn messages become the next turn).

## Events
`Event` serializes as JSON with a snake_case `type` tag; missing fields default.
```json
{"type":"init","session_id":"s1","model":"m","tools":["Read"],"mcp_servers":[]}
{"type":"text","text":"hello"}
{"type":"text_delta","text":"hel"}
{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"a.txt"}}
{"type":"usage","input_tokens":10,"output_tokens":5,"cache_read_tokens":0,"cache_creation_tokens":0}
{"type":"tool_result","id":"t1","is_error":false,"preview":"first 400 chars"}
{"type":"rate_limit","status":"allowed","resets_at":1796900400}
{"type":"done","session_id":"s1","is_error":false,"num_turns":2,"duration_ms":900,"cost_usd":0.01,
 "usage":{"input_tokens":10,"output_tokens":5},"permission_denials":[],"result":"hello"}
{"type":"status","status":"compacting"}
{"type":"compacted","pre_tokens":65000,"post_tokens":9000,"duration_ms":11600,"trigger":"auto"}
{"type":"guard_tripped","rule":"max_budget_usd_per_call","message":"..."}
{"type":"error","message":"something failed"}
{"type":"unavailable","reason":"usage_limit","resets_at":1796900400,"detail":"{...}"}
{"type":"fallback","from":"claude","to":"agy","model":"gemini-4-neon-medium","reason":"usage_limit","asked":true,"n":1}
```
A turn ends with exactly one `done` (or an `error`). `text_delta` pieces come before their `text`
only when the caller sets `Meta::partial_text` (the desktop window's chat does).

## Unavailable: the structured signals each backend reads
`unavailable` says the harness cannot serve the call now: `reason` is `usage_limit` (out of tokens,
a usage or rate limit) or `unreachable`. It is read only from structured output, never from the
model's or the CLI's prose; `resets_at` (unix seconds) only when the harness gives a machine-readable
time, else `resets` keeps the harness's reset words as given. The tiered fallback (DESIGN.md) acts on
it. What each backend relies on, as recorded:

- **Claude Code** (`claude/parse.rs`): a `rate_limit_event` whose `rate_limit_info.status` is
  `rejected` (with `resetsAt`, unix seconds), or a failed `result` (`is_error: true`) with
  `api_error_status: 429`. Source: Claude Code 2.1.326's own record of a real weekly limit
  (2026-11-19, a session transcript): `"error":"rate_limit"`, `"apiError":"usage_limit_reached"`,
  `"apiErrorStatus":429`, `apiErrorParams.rate_limit_info = {"status":"rejected","resetsAt":1795086000,
  "rateLimitType":"seven_day",...}`, and the text "You've hit your weekly limit · resets 5am
  (America/Chicago)". The text is shown, never parsed. Headless `-p` output at a real limit has not
  been captured yet; the stream-json fields above are what the CLI emits for the same state.
- **agy** (`agy.rs`): agy 1.5.28 exits 3 and prints on stderr
  `AGY_ERROR: {"status":"RESOURCE_EXHAUSTED","error_code":429,"retryable":true}` and a line
  `Resets in 79h51m36s` (captured 2026-11-30). The JSON is parsed: `RESOURCE_EXHAUSTED` or 429 is
  `usage_limit`, `UNAVAILABLE` or 503 `unreachable`. The reset is taken only as `Resets in <Go
  duration>` (`79h51m36s`, a fixed machine format); anything else is kept raw. The same
  `AGY_ERROR:` JSON inside a failed `result`'s `error` counts too. (The engine hands a failed
  process's stderr to the backend's `stderr_events` before its `error`.)
- **pi** (`pi.rs`): a call whose last assistant message failed (`stopReason: "error"`, no text).
  pi 1.6.0 writes an HTTP failure as `<status>: <body>` in `errorMessage` (429 is `usage_limit`;
  502, 503, 504 `unreachable`) and a server it cannot reach as `Connection error.` (its OpenAI
  client's fixed message; `unreachable`). Recorded against a closed port and a server answering
  429.
- **codex, opencode** (`exec_cli.rs`): OpenCode's `error` event carries its `APIError`
  (`error.data.statusCode`; 429 is `usage_limit`). Codex's `exec --json` gives only a message, so
  a failure whose message opens with `You've hit your usage limit` (the text in the codex binary;
  its `or try again at <time>.` tail is kept as the reset words) is `usage_limit`. Not confirmed
  against a real limit hit: a Codex machine-readable reset, OpenCode's retry-after header.

## agy wire format (agy 1.5.28)
`agy --output-format stream-json --input-format stream-json --disable-slash-commands
--dangerously-skip-permissions --model <id> [--conversation <id>] -p=` with one line on stdin:
`{"event":"user","message":{"role":"user","content":"<text>"}}`. Out:
```json
{"event":"init","conversation_id":"c1","init":{"cwd":"/w","tools":[...],"permission_mode":"always-proceed"}}
{"event":"step_update","step_update":{"conversation_id":"c1","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"po"}}
{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"ng","usage":{"input_tokens":9150,"output_tokens":20,"thinking_tokens":18,"cache_read_tokens":0}}}
{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/w/a.txt"},"output":"1 lines, 6 bytes"}}}
{"event":"result","result":{"conversation_id":"c1","status":"SUCCESS","response":"pong","num_turns":1,"duration_seconds":2.2,"usage":{...}}}
```
`output_tokens` already holds the thinking tokens. A failed call has `status: "ERROR"` and `error`.
The init names no model: the engine tags the answer with the model the call was started on.

## jsonl-adapter (reserved, not implemented yet)
`kind = "jsonl-adapter"` resolves but every call fails with "not implemented yet". The planned
protocol: the prism starts `command` once per turn, writes the `TurnRequest` as one JSON object on
stdin (the `CallSpec` fields plus `prompt`) and closes stdin; the adapter prints `Event`s as JSON
lines on stdout, ending with `done`; a non-zero exit is an `error`. Capabilities will be declared in
the config entry; until then they are all false, so the warnings above apply.

## Adding a backend
1. Add `crates/prism-core/src/<name>/` with a struct implementing `Backend`.
2. Build the process with `engine::ProcessSpec` and a `parse(&str) -> Vec<Event>`; set
   `CLAUDE_CODE_DISABLE_AUTO_MEMORY`-style env as needed. Never leak the wire format outside the module.
3. Register the kind in `backend::resolve` and `SUPPORTED_KINDS`.
4. Declare honest `Capabilities`; add a fake-binary integration test in `crates/prism/tests/cli.rs`.
