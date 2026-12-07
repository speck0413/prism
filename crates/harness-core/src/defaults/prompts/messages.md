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
run_retry: The check `{{cmd}}` failed. Trying once more at the same size, in a new session.
run_check_failed: The check `{{cmd}}` still fails after {{model}}.
esc_stopped: The check `{{cmd}}` failed twice on the {{size}} size. The run stopped and your files are as the agent left them.
esc_tried: The agent said it tried: {{tried}}
esc_tail_head: The last lines of the check:
esc_pick: Pick one (Enter takes {{default}}):
esc_add_fact_title: Add the missing fact
esc_add_fact_reason: One line you type goes into the rules file, then it tries again at the same size. A line a person wrote moved results from 6 of 18 to 18 of 18.
esc_add_fact_cost: about the cost of one more run
esc_size_up_title: Try the {{next}} size
esc_size_up_reason: A new session with a short handoff: your words, what failed and what was ruled out.
esc_size_up_cost: about {{mult}} the cost of a run at this size
esc_mult_first: 5 to 8 times
esc_mult_later: several times
esc_split_title: Split it
esc_split_reason: You name a smaller first step; it runs that on its own.
esc_split_cost: less than a full run
esc_stop_title: Stop here
esc_stop_reason: Nothing more runs. The files stay as they are for you to finish.
esc_stop_cost: nothing
esc_ask_text_add_fact: The missing fact, one line:
esc_ask_text_split: The smaller first step:
esc_headless: Stopped for your choice (exit 3). The options are in .harness/runs/run-state.json; pick one with `harness run --continue --option <add-fact|size-up|split|stop> [--text "..."]`.
esc_left: Left as it is. Nothing more runs.
esc_no_pending: Nothing is waiting for a choice. Give your words: harness run "...".
esc_bad_option: That option is not on offer here.
esc_need_text: That option needs a line of text: add --text "...".
run_tests_changed: The agent changed tests that existed before the run ({{files}}), so a green check would prove nothing. Look at the change, then run again.
route_start: Starting on the small size, low effort. A failed check goes up one size, in a new session.
route_start_ask: Starting on the small size, low effort. A check that fails twice stops the run and asks you what next.
---
One short line per message the harness puts in front of a model or into a task's thread. The
words are yours to change; `{{name}}` marks what the harness fills in. A key you delete or leave
empty falls back to the built-in line. The longer texts are the other files in this folder.
