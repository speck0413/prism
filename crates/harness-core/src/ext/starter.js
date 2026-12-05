// harness extension "{{name}}": .harness/extensions/{{name}}.js
// An ES module; the default export receives `h`. Handlers are synchronous (no async/await).
// Host API on `h` and on the `ctx` passed to tools, commands, steps and status:
//   read(path)  write(path, text)  exec(cmd, args, {timeout})  log(msg)  config  workspace
// Paths are confined to the workspace; exec has no shell and its timeout is in milliseconds.
export default function (h) {
  // A tool the model can call (shown to it as mcp__harness__{{name}}_hello).
  h.tool({
    name: "{{name}}_hello",
    description: "Say hello",
    schema: { type: "object", properties: { who: { type: "string" } } },
    run: (args, ctx) => "hello " + (args.who || "world"),
  });

  // Edit the call before it is sent: turn.prompt, turn.model, turn.tools.
  h.on("before_turn", (turn) => {
    // turn.prompt += "\n(Answer briefly.)";
  });

  // Every stream event (text, tool_use, tool_result, done, ...).
  h.on("event", (ev) => {
    // if (ev.type === "done") h.log("cost " + ev.cost_usd);
  });

  // The dispatch record of a finished call.
  h.on("after_turn", (record) => {});

  // Veto a tool call: return { allow: false, reason } to deny. call = { tool, input }.
  h.on("pre_tool", (call) => {
    if (call.tool === "Bash" && /rm -rf \//.test(call.input.command || "")) {
      return { allow: false, reason: "refusing rm -rf /" };
    }
  });

  // A task moved between workflow states.
  h.on("transition", (task, from, to) => {});

  // /{{name}} in `harness chat`; the returned text is printed.
  h.command({
    name: "{{name}}",
    description: "Example command",
    run: (args, ctx) => "args: " + args,
  });

  // A workflow state with `kind = "{{name}}-step"`; return "pass", "fail" or "blocked".
  h.step({
    kind: "{{name}}-step",
    run: (task, ctx) => "pass",
  });

  // A status-line segment (empty text hides it).
  h.status((ctx) => "");
}
