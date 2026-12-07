# Backends

A backend runs one coding-agent runtime. The core (engine, dispatch, flow, council, stats, CLI)
knows only the `Backend` trait and the normalized `Event`s. Claude Code (`claude-cli`) is the one
implemented backend; its flags and stream-json parsing live in `crates/harness-core/src/claude/`.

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
    fn doctor(&self, req: &TurnRequest) -> Vec<String>;                 // lines for `harness doctor`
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

Capabilities drive explicit behaviour: `harness doctor` and every dispatch warn when MCP servers or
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
```
A turn ends with exactly one `done` (or an `error`). `text_delta` pieces come before their `text`
only when the caller sets `Meta::partial_text` (the desktop window's chat does).

## jsonl-adapter (reserved, not implemented yet)
`kind = "jsonl-adapter"` resolves but every call fails with "not implemented yet". The planned
protocol: the harness starts `command` once per turn, writes the `TurnRequest` as one JSON object on
stdin (the `CallSpec` fields plus `prompt`) and closes stdin; the adapter prints `Event`s as JSON
lines on stdout, ending with `done`; a non-zero exit is an `error`. Capabilities will be declared in
the config entry; until then they are all false, so the warnings above apply.

## Adding a backend
1. Add `crates/harness-core/src/<name>/` with a struct implementing `Backend`.
2. Build the process with `engine::ProcessSpec` and a `parse(&str) -> Vec<Event>`; set
   `CLAUDE_CODE_DISABLE_AUTO_MEMORY`-style env as needed. Never leak the wire format outside the module.
3. Register the kind in `backend::resolve` and `SUPPORTED_KINDS`.
4. Declare honest `Capabilities`; add a fake-binary integration test in `crates/harness/tests/cli.rs`.
