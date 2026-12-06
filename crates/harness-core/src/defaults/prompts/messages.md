---
ctx_preface: Load an item with `harness ctx load <name>` when the task needs it.
ctx_rules_desc: project rules, {{chars}} chars
ctx_memory_desc: remembered facts, {{lines}} lines
ctx_design_workspace: workspace design guide
ctx_mcp_desc: MCP server ({{summary}}); loading it enables the server for the session
ctx_mcp_requested: mcp:{{name}} will be enabled; end your turn and you will be resumed with it.
design_ui: GUI rules (UI-nn): wording, layout, phone width, keyboard, light/dark
design_markdown: markdown editing and display rules (MD-nn)
design_egui: UI guide for egui: tokens as Visuals/Style, which rules apply
design_usability: usability rules (UX-nn): reach, settings, keyboard, errors, undo, with sources
mcp_enabled: mcp:{{name}} is now enabled
run_locked: Another `harness flow run` (pid {{pid}}) is already working in this workspace. Wait for it to finish, or stop it first.
budget_spent: The run has spent ${{spent}} of its ${{limit}} run budget ([budget] run_usd in harness.toml). Raise the limit and run again, or take over.
run_stopped: Stopped (signal {{signal}}): the session was ended and the run's state kept. Run the same command again to carry on.
evidence_beginning: the beginning
attempt_started: {{state}} attempt {{attempt}}
stalled_blocked: {{model}} gave up: {{note}}. Take over from the files as they are now.
tool_Read: Read file contents
tool_Bash: Execute bash commands (ls, grep, find, etc.)
tool_Edit: Make surgical edits to files (find exact text and replace)
tool_Write: Create or overwrite files
tool_Agent: Delegate a task to a subagent
tool_WebSearch: Search the web
tool_WebFetch: Fetch and read a web page
hook_unreadable: harness: unreadable PreToolUse hook input
guard_write_outside: {{path}} is outside the workspace ({{root}}); write and remove only inside it
hook_denied: denied by {{ext}}
hook_handler_failed: pre_tool handler in {{ext}} failed: {{error}}
hook_failed: pre_tool hook failed: {{error}}
run_escalated: Trying again in a new session on {{model}}.
run_check_failed: The check `{{cmd}}` still fails after {{model}}.
run_tests_changed: The agent changed tests that existed before the run ({{files}}), so a green check would prove nothing. Look at the change, then run again.
run_gave_up: The check `{{cmd}}` still fails on the last model. Take over from the files as they are now.
route_start: Starting on the small model, low effort. A failed check goes up one step, in a new session.
---
One short line per message the harness puts in front of a model or into a task's thread. The
words are yours to change; `{{name}}` marks what the harness fills in. A key you delete or leave
empty falls back to the built-in line. The longer texts are the other files in this folder.
