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
stalled_slow: {{model}} was stopped before the check passed: it made no edit in time, or ran out of time. What it was doing, from its last words: {{tried}}
stalled_error: {{model}} could not carry on ({{note}}). Take over from the files as they are now.
stalled_blocked: {{model}} gave up: {{note}}. Take over from the files as they are now.
stalled_noedits: {{model}} ended without editing any file while the check still fails. What it said: {{tried}}
reason_stalled: stalled on {{model}} ({{what}})
escalated: escalated {{from}} → {{to}} after: {{reason}}
escalation_mechanical: {{kind}} failure is mechanical: retried on the same model with the exact error, no escalation
escalation_retry: first capability failure on this model ({{reason}}): retried with the feedback before any escalation
escalation_off: escalation is off ([flow] escalation): same model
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
ceiling_clamped: {{model}} is above [auto] ceiling ({{ceiling}}); using {{ceiling}}
escalation_refused: escalation from {{from}} refused: it is the [auto] ceiling; raise it in the config to allow a stronger model. The task needs you.
ready_found_spec: Facts are in {{file}}.
ready_found_check: The work is checked by `{{cmd}}`.
ready_found_gate: The testbench is judged on a known-good design ({{ref}}) and on designs it must reject.
ready_q_spec: What must the work do that the code does not show? One or two lines; they are added to {{file}}.
ready_q_check: What command checks the work? It should fail while the problem exists. (Not a test the agent will write.)
ready_q_check_green: `{{cmd}}` passes right now, so it does not show the problem. What command fails while the problem exists?
ready_q_reference: Where is a design known to be right (a path)? Press Enter if there is none: the testbench then stays UNFROZEN until a person approves its assumptions.
ready_q_negative: Where are the stub and the designs with planted bugs that the testbench must reject (paths or folders, separated by commas)?
ready_red: The check fails now, as it should (`{{cmd}}`):
ready_not_red: The check does not fail now (`{{cmd}}`), so it cannot show that the work is done.
ready_wrote: Wrote {{what}} to {{file}}.
ready_facts_heading: ## Facts the code does not show
ready_unfrozen: No known-good design: the testbench stays UNFROZEN. Its assumptions go in {{file}}; a person approves them before it counts.
ready_unfrozen_file: UNFROZEN. There is no known-good design for this testbench. List what was assumed, one line each; a person approves the list before the testbench counts.
ready_skipped: Not answered: {{what}}.
gate2_unfrozen: UNFROZEN: no known-good design ([ready] reference), so the testbench cannot be judged. A person approves its assumptions first.
gate2_positive_ok: passes the known-good design ({{design}})
gate2_positive_fail: fails the known-good design ({{design}}): it checks details nobody specified
gate2_negative_ok: fails {{design}}, as it should
gate2_negative_fail: passes {{design}}, which is wrong: the testbench would accept a broken design
gate2_no_negative: no design to reject ([ready] negative): a testbench that fails nothing proves nothing
route_decision: {{what}} ({{why}})
route_private: {{model}}, because the data must not leave the machine ([route] private)
route_large: the large model, because you asked for it
route_audit: the large model, for the audit before an expensive run
route_blind: the medium model: testbench authoring ran past the small model's time on slow simulations
route_unchecked: the medium model: nothing to check the work against and no facts file
route_small: the small model, low effort: there is a check or facts file to lean on
debrief_ask: What fact did it miss? One line; it goes to {{file}} (Enter to skip).
ready_missing: Missing: {{what}}
debrief_hint: To tell it what it missed, run `harness debrief`.
debrief_added: Added to {{file}}.
run_escalated: Trying again in a new session on {{model}}.
run_check_failed: The check `{{cmd}}` still fails after {{model}}.
run_tests_changed: The agent changed tests that existed before the run ({{files}}), so a green check would prove nothing. Look at the change, then run again.
run_gave_up: The check `{{cmd}}` still fails on the last model. Take over from the files as they are now.
wizard_title: What are you doing today?
wizard_free: Something else: send my words as they are
wizard_free_ask: What do you want done?
wizard_nothing: nothing to send
wizard_send: I will send:
wizard_plan: Plan: {{why}}
wizard_missing: Still missing: {{what}}.
wizard_start: Press Enter to start, or n to stop.
---
One short line per message the harness puts in front of a model or into a task's thread. The
words are yours to change; `{{name}}` marks what the harness fills in. A key you delete or leave
empty falls back to the built-in line. The longer texts are the other files in this folder.
