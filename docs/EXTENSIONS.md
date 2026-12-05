# Extensions

Extensions are JavaScript files in `.harness/extensions/*.js` (workspace only), run by an embedded
QuickJS engine; there is nothing to install. They are loaded in name order as ES modules; the
default export is a synchronous function that receives `h`. `harness ext new <name>` writes a
commented starter that uses every hook (it loads after `harness ext trust`, see Trust); `harness ext list` (or `reload`) shows what each file
registered; `harness doctor` lists them too. In `harness chat`, `/reload` reloads the files.

A file that fails to load (syntax error, throws while registering, duplicate name, time limit) is
reported (`ext list`, `doctor`, a warning on stderr at startup), its registrations are removed, and
the rest keep working. Hook errors are warnings, never fatal.

## Example

```js
// .harness/extensions/guard.js
export default function (h) {
  // A tool the model can call, shown to it as mcp__harness__run_tests.
  h.tool({
    name: "run_tests",
    description: "Run the project's tests and return the tail of the output",
    schema: { type: "object", properties: { filter: { type: "string" } } },
    run: (args, ctx) => {
      const r = ctx.exec("cargo", ["test", args.filter || ""], { timeout: 120000 });
      return r.code + "\n" + r.stdout.split("\n").slice(-20).join("\n");
    },
  });

  // Edit the call before it is sent.
  h.on("before_turn", (turn) => { turn.prompt += "\nKeep answers short."; });

  // Veto tool calls (Claude Code backend only).
  h.on("pre_tool", (call) => {
    if (call.tool === "Bash" && /\brm\s+-rf\b/.test(call.input.command || ""))
      return { allow: false, reason: "rm -rf is not allowed here" };
  });

  // Observe: every stream event, each finished call's dispatch record, workflow moves.
  h.on("event", (ev) => { if (ev.type === "done") h.log("cost " + ev.cost_usd); });
  h.on("after_turn", (rec) => h.write("last-call.json", JSON.stringify(rec)));
  h.on("transition", (task, from, to) => h.log(`task ${task.id}: ${from} -> ${to}`));

  // `/branch` in `harness chat`; the returned text is printed.
  h.command({ name: "branch", description: "Show the git branch",
    run: (args, ctx) => ctx.exec("git", ["branch", "--show-current"]).stdout });

  // A workflow state `kind = "lint"`; answer "pass", "fail" or "blocked".
  h.step({ kind: "lint", run: (task, ctx) => (ctx.exec("npm", ["run", "lint"]).code === 0 ? "pass" : "fail") });

  // Status-line segment (`harness ext status`); empty text hides it.
  h.status((ctx) => "branch " + ctx.exec("git", ["branch", "--show-current"]).stdout.trim());
}
```

## API

`h` has the host API below plus the registration functions. Tools, commands, steps and status
handlers also receive `ctx`, which has only the host API.

| Registration | Handler | Notes |
|---|---|---|
| `h.tool({name, description, schema, run})` | `run(args, ctx)` returns text (non-strings are JSON-encoded) | `schema` is JSON Schema for `args`; a throw becomes a tool error the model sees |
| `h.on("before_turn", fn)` | `fn(turn)`, mutate `turn.prompt`, `turn.model`, `turn.tools` | `ask`, workflow dispatches, `chat` (chat can only change the prompt) |
| `h.on("event", fn)` | `fn(ev)`: the normalized event, e.g. `{type:"text", text}`, `{type:"tool_use", name, input}`, `{type:"done", cost_usd, ...}` | see docs/BACKENDS.md |
| `h.on("after_turn", fn)` | `fn(record)`: the dispatch record (tokens, cost, `tool_counts`, `backend`, ...) | |
| `h.on("pre_tool", fn)` | `fn({tool, input})`; return `{allow:false, reason}` or `false` to deny, anything else allows | first denial wins; a throw denies |
| `h.on("transition", fn)` | `fn(task, from, to)` | task is `{id, title, workflow, state}`; fires for flow runs, `task move`, approve, reject |
| `h.command({name, description, run})` | `run(args, ctx)` returns text to print | `/name args` in `harness chat` |
| `h.step({kind, run})` | `run(task, ctx)` returns `"pass"`, `"fail"` or `"blocked"` | task is `{id, title, body, state, workflow}`; use `kind` in a workflow state (a state's `check` still runs afterwards); `agent`, `command`, `human` are reserved |
| `h.status(fn)` | `fn(ctx)` returns a string | `harness ext status`; `Extensions::status_segments()` for UIs |

Host API (`h.*` and `ctx.*`):

- `read(path)` returns the file as text; `write(path, text)` creates parent directories.
- Paths are relative to the workspace root (or absolute inside it). `..` components, absolute paths
  elsewhere and symlinks that lead outside are rejected (it throws).
- `exec(cmd, args, {timeout})` returns `{code, stdout, stderr}`. No shell: `args` is an array.
  `timeout` is in milliseconds (default 30000, max 600000); on timeout the process is killed and
  `code` is -1. stdout and stderr are each capped at 1 MiB. Runs with the workspace as cwd.
- `log(msg)` prints `[file.js] msg` to stderr. `config` is `harness.toml` as an object (extension
  settings can live there under their own table). `workspace` is the root path.

## Trust

Extensions are **trusted code**. `exec` starts any program with your rights and is not confined to
the workspace (only `read` and `write` are), and the extension's tools are allowed without a prompt.
So an extension loads only after you ran `harness ext trust`, which stores the sha-256 of each file
in `$XDG_DATA_HOME/harness/trust/` (outside the workspace). A new or edited file shows as `FAILED ...
not trusted` in `harness ext list` and does not load; read it, then trust it again. An agent that
writes an extension therefore cannot make it run. See "Trust boundary" in DESIGN.md.

## Limits

- Handlers are synchronous: no `async`, promises or timers (a handler returning a promise is an error).
  No `import`s (one file per extension, no npm), no `fetch`, no `process`.
- CPU time per hook call: 2 seconds (time inside `exec` is not counted); wall-clock time per hook
  call, `exec` waits included: 30 seconds (`exec` throws after that). An overrun aborts that
  call (the interrupt cannot be caught, so other handlers of the same call are skipped) and is
  reported with the extension's name. At load time the limit applies per file.
- Memory: 64 MiB for the whole runtime; exceeding it aborts the call like a timeout.
- Every harness process loads its own runtime, so JS state is not shared between `ask`, `mcp-serve`
  and `hook pre_tool`; keep state in files if it must outlive a call.
- If two extensions register the same tool, command or step kind, the later file fails to load.

## How each hook reaches the model

- **Tools:** `harness mcp-serve` is a minimal MCP stdio server (newline-delimited JSON-RPC 2.0:
  `initialize`, `ping`, `tools/list`, `tools/call`; protocol version `2025-11-25`, or the client's
  version when it is one of 2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05). When any extension
  defines a tool and the backend has the `mcp` capability, the call's MCP config is the servers of `mcp.json` enabled for the session (none by default, see
  Context in DESIGN.md) plus `{"harness": {"command": "<harness exe>", "args": ["mcp-serve"], "env":
  {"HARNESS_WORKSPACE": "<root>"}}}`, written to `.harness/runs/mcp-merged.json` (`mcp.json` is
  never modified; a server named `harness` there is replaced). `mcp__harness` is added to the
  call's allowed tools so the model can use them in headless mode. Tool failures are returned as
  `isError: true`; an unknown tool is JSON-RPC error -32602.
- **pre_tool** (backend capability `pre_tool_hooks`; Claude only): the call gets
  `--settings '{"autoMemoryEnabled":false,"hooks":{"PreToolUse":[{"matcher":"*","hooks":[{"type":"command","command":"'<harness exe>' hook pre_tool"}]}]}}'`
  (`--setting-sources ""` still applies, so no user hooks load). `harness hook pre_tool` reads
  Claude Code's hook JSON on stdin (`tool_name`, `tool_input`, ...), runs the handlers and answers:
  - allow: exit 0 with no output;
  - deny: exit 0 with `{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"<reason>"}}` on stdout;
  - it fails closed: a handler that throws or times out, unreadable input, no workspace, any
    error in the hook itself, or an extension that failed to load (including one that is not
    trusted) denies, always with exit 0, because Claude Code treats a hook that exits non-zero
    without a decision as allow. A hook call, `exec` waits included, may take at most 30 s.

  **Verify against the real CLI:** this contract follows Claude Code's documented PreToolUse hook
  format, but the tests use a fake `claude`, which only checks the flags.
- **before_turn, event, after_turn, transition, step, command, status:** run in the harness
  process. `event` and `after_turn` run on the engine thread that reads the backend's output (so
  keep them quick); `before_turn` runs when the call is built.
- If the backend lacks `mcp` or `pre_tool_hooks`, `harness doctor` warns and those hooks are not
  wired; the in-process hooks still work.

## Rust API (`harness_core::ext`)

`Extensions::load(&ws) -> (Extensions, Vec<LoadError>)` (cheap clone, shared runtime),
`reload(&ws)`, `list()`, `tools()`, `commands()`, `step_kinds()`, `fire_before_turn(&mut Turn)`,
`fire_event(&Event)`, `fire_after_turn(&DispatchRecord)`, `fire_transition(&Task, from, to)`,
`pre_tool(tool, &input) -> PreTool`, `has_command(name)`, `run_command(name, args)`,
`run_step(kind, &Task) -> StepResult`, `status_segments()`, `call_tool(name, &args)`.
`Setup` holds one (`setup.ext`); the TUI reuses `run_command` and `status_segments`.
