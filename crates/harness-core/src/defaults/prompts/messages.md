---
ctx_preface: Load an item with `harness ctx load <name>` when the task needs it.
ctx_rules_desc: project rules, {{chars}} chars
ctx_memory_desc: remembered facts, {{lines}} lines
ctx_design_workspace: workspace design guide
ctx_mcp_desc: MCP server ({{summary}}); loading it enables the server for the session
ctx_thread_desc: task {{id}}: checks, signals and owner notes so far
ctx_thread_empty: no entries yet
ctx_mcp_requested: mcp:{{name}} will be enabled; end your turn and you will be resumed with it.
design_ui: GUI rules (UI-nn): wording, layout, phone width, keyboard, light/dark
design_markdown: markdown editing and display rules (MD-nn)
design_egui: UI guide for egui: tokens as Visuals/Style, which rules apply
design_usability: usability rules (UX-nn): reach, settings, keyboard, errors, undo, with sources
mcp_enabled: mcp:{{name}} is now enabled
run_locked: Another `harness flow run` (pid {{pid}}) is already working in this workspace. Wait for it to finish, or stop it first.
budget_spent: The run has spent ${{spent}} of its ${{limit}} run budget ([budget] run_usd in harness.toml). Raise the limit and run again, or take over.
run_stuck: The checks failed the same way twice in a row (same exit codes, same output), so more rounds would not help. Take over, or change the approach, then run again.
run_round_cap: The checks still fail after {{rounds}} rounds. Take over from the files as they are now, then run again.
run_guard: The session was stopped by the guard ({{rule}}). Raise the limit in [guard] or take over, then run again.
run_session_failed: The session ended with an error before the checks could run. Look at the log, then run again.
run_blocked: The session reported it is blocked: {{note}}
signal_missing: The final message had no usable SIGNAL line; the gates decided.
run_stopped: Stopped (signal {{signal}}): the session was ended and the run's state kept. Run the same command again to carry on.
note_check_passed: check passed
note_step_passed: {{kind}} passed
step_failed: Step {{kind}} failed.
agent_reported: The agent reported: {{note}}
auto_approved: auto-approved (config)
evidence_beginning: the beginning
attempt_started: {{state}} attempt {{attempt}}
review_raised: review raised {{from}} → {{to}}: the implementer runs on the floor model ({{model}})
refrozen: tests updated by review: re-frozen ({{n}} files)
ui_floor_raised: UI task: model raised {{from}} → {{to}} ([auto] ui_floor)
stalled_turns: {{model}} used more than {{turns}} turns without passing the check and was stopped. What it was doing, from its last words: {{tried}}
stalled_blocked: {{model}} gave up: {{note}}. Take over from the files as they are now.
stalled_noedits: {{model}} ended without editing any file while the check still fails. What it said: {{tried}}
reason_stalled: stalled on {{model}} ({{what}})
escalated: escalated {{from}} → {{to}} after: {{reason}}
escalation_mechanical: {{kind}} failure is mechanical: retried on the same model with the exact error, no escalation
escalation_retry: first capability failure on this model ({{reason}}): retried with the feedback before any escalation
escalation_off: escalation is off ([flow] escalation): same model
review_fixes_title: Review fixes, round {{round}}
review_fixes_batched: combined the review's fix tasks {{tasks}} into one
compacted: context compacted: {{pre}} -> {{post}} tokens ({{trigger}})
owner_delivered: owner note delivered via {{via}}
design_ui_set: design ui {{from}} → {{to}} ({{source}})
reason_check_failed: check failed
reason_precheck_failed: precheck failed
reason_ui_check_failed: ui check failed
reason_frozen: changed the frozen tests
reason_changes_needed: changes_needed: {{note}}
reason_step_failed: step {{kind}} failed
rate_limited: rate limited; try again after the limit resets {{when}}
rate_limit_at: at {{time}}
rate_limit_unknown: at an unknown time
tool_Read: Read file contents
tool_Bash: Execute bash commands (ls, grep, find, etc.)
tool_Edit: Make surgical edits to files (find exact text and replace)
tool_Write: Create or overwrite files
tool_Agent: Delegate a task to a subagent
tool_WebSearch: Search the web
tool_WebFetch: Fetch and read a web page
handoff_user: User
handoff_assistant: Assistant
hook_unreadable: harness: unreadable PreToolUse hook input
guard_write_outside: {{path}} is outside the workspace ({{root}}); write and remove only inside it
hook_denied: denied by {{ext}}
hook_handler_failed: pre_tool handler in {{ext}} failed: {{error}}
hook_failed: pre_tool hook failed: {{error}}
lean_bash_denied: Your shell is only for: {{allowed}}. Send any other work to a subagent.
blind_read_denied: {{path}} is not for you: you test the running app from the brief, never the source.
ceiling_clamped: {{model}} is above [auto] ceiling ({{ceiling}}); using {{ceiling}}
escalation_refused: escalation from {{from}} refused: it is the [auto] ceiling; raise it in the config to allow a stronger model. The task needs you.
subagent_dispatched: dispatched {{agent}}: {{description}}
subagent_returned: {{agent}} returned a summary of {{chars}} characters
---
One short line per message the harness puts in front of a model or into a task's thread. The
words are yours to change; `{{name}}` marks what the harness fills in. A key you delete or leave
empty falls back to the built-in line. The longer texts are the other files in this folder.
