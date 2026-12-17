---
tool_spool: [… Full output saved in {{path}}. Use Grep or read a slice. …]
ctx_preface: Load an item with `prism ctx load <name>` when the task needs it.
ctx_rules_desc: project rules, {{chars}} chars
ctx_memory_desc: the rules we keep, {{lines}} lines
ctx_design_workspace: workspace design guide
ctx_mcp_desc: MCP server ({{summary}}); loading it enables the server for the session
ctx_mcp_requested: mcp:{{name}} will be enabled; end your turn and you will be resumed with it.
mcp_enabled: mcp:{{name}} is now enabled
prompts_updated: Prism updated these prompts to the new version (you had not edited them): {{names}}.
prompts_newer: These prompts you edited have a newer Prism version, so yours are kept: {{names}}. Delete a file in .prism/prompts and run `prism init` to take the new one.
check_needs_bash: Prism needs Git for Windows' bash to run this project's check.
run_locked: Another `prism flow run` (pid {{pid}}) is already working in this workspace. Wait for it to finish, or stop it first.
run_busy: A run or plan build is already working in this project. Wait for it to finish or stop it first.
budget_spent: The run has spent ${{spent}} of its ${{limit}} run budget ([budget] run_usd in prism.toml). Raise the limit and run again, or take over.
guard_continue: Continue
guard_resume: Continue.
guard_request: Check what is already done before continuing this interrupted request. {{request}}
guard_keys: C Continue   S Stop here
guard_stop_key: S Stop here
guard_line: Needs you — {{reason}} Type continue to go on or stop to stop here.
guard_line_stop: Needs you — {{reason}} This turn has already been extended. Stop here.
guard_large: This turn has grown very large.
guard_steps: This turn has taken {{n}} steps.
guard_run: Work stopped by the size limit.
run_call_budget: The spending limit was reached before the work finished.
run_stopped: Stopped (signal {{signal}}): the session was ended and the run's state kept. Run the same command again to carry on.
evidence_beginning: the beginning
attempt_started: {{state}} attempt {{attempt}}
stalled_blocked: The agent gave up: {{note}}.
run_earlier_try: 1 earlier try failed
run_earlier_tries: {{n}} earlier tries failed
run_resolved: Resolved
run_failure_count: {{n}} failed
dash_run_now: Working on: {{request}}
tool_Read: Read file contents
tool_Bash: Execute bash commands (ls, grep, find, etc.)
tool_Edit: Make surgical edits to files (find exact text and replace)
tool_Write: Create or overwrite files
tool_Agent: Delegate a task to a subagent
tool_WebSearch: Search the web
tool_WebFetch: Fetch and read a web page
hook_unreadable: prism: unreadable PreToolUse hook input
guard_write_outside: {{path}} is outside the workspace ({{root}}); write and remove only inside it
hook_denied: denied by {{ext}}
hook_handler_failed: pre_tool handler in {{ext}} failed: {{error}}
hook_failed: pre_tool hook failed: {{error}}
retro_needs_pack: The council retro is part of the owner pack, which is off. Set `owner = true` under `[packs]` in your user settings file, then run `prism init` again to write its files.
run_review: Reading the change against the request ({{model}}).
run_review_found: The review found lines not met ({{lines}}). The agent fixes them once.
run_escalated: Trying again in a new session on {{model}}.
run_up_empty: {{from}} changed no file. Spent ${{spent}} so far. Trying once more in a new session on {{model}}, which costs more.
run_up_gaveup: {{from}} gave up. Spent ${{spent}} so far. Trying once more in a new session on {{model}}, which costs more.
run_up_capped: Prism cannot use {{model}} because today's limit for models outside the picker is used (${{spent}} of ${{cap}}).
run_no_verdict: The agent did not confirm it finished, and there was no check to verify the work.
run_nothing_changed: Nothing changed: the agent edited no file, so this is not done. Its last reply is below.
run_what_empty: changed no file
run_what_gaveup: gave up
code_turn_nothing: No file changed in this turn.
run_retry: The check `{{cmd}}` failed. Trying once more at the same size, in a new session.
run_check_failed: The check `{{cmd}}` still fails after {{model}}.
esc_stopped: The check `{{cmd}}` failed twice on {{model}} (the {{size}} size). The run stopped and your files are as the agent left them.
esc_tried: The agent said it tried: {{tried}}
esc_tail_head: The last lines of the check:
esc_pick: Pick one (Enter takes {{default}}):
esc_add_fact_title: Add the missing fact
esc_add_fact_reason: One line you type goes into the rules file, then it tries again at the same size. A line a person wrote moved results from 6 of 18 to 18 of 18.
esc_add_fact_cost: about the cost of one more run
esc_size_up_title: Try {{next_model}} (the {{next}} size)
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
esc_headless: Stopped for your choice (exit 3). The options are in .prism/runs/run-state.json; pick one with `prism run --continue --option <add-fact|size-up|split|stop> [--text "..."]`.
esc_left: Left as it is. Nothing more runs.
esc_no_pending: Nothing is waiting for a choice. Give your words: prism run "...".
esc_bad_option: That option is not on offer here.
esc_need_text: That option needs a line of text: add --text "...".
run_install_failed: The agent couldn't install a package it needed ({{name}}). Reopen with a note to say what to use instead.
gate_files_changed: Gate files changed during the run: {{files}}. These are Prism's own settings, agents and prompts, which decide how the work is checked, so nothing was checked or accepted. Look at the change (for example `git diff .prism`). If you made it, run again (or `prism run --continue`, or Retry on the card) to approve the files as they are now; if you did not, put them back first.
run_tests_expected: Existing tests changed, and the review found the change follows from your request ({{files}}). Look at them in the diff.
run_tests_changed: The agent changed tests that existed before the run ({{files}}), so a green check would prove nothing. Look at the change, then run again.
route_start: Starting on {{model}} (the small size), low effort. A failed check goes up one size, in a new session.
route_start_ask: Starting on {{model}} (the small size), low effort. A check that fails twice stops the run and asks you what next.
topic_offer: This looks like a new subject. {{tokens}}k carried, {{cache}}: about ${{carry}} to carry on, ${{fresh}} for a new topic.
topic_offer_keys: Enter = carry on | n = new topic | p = bring topics of other chats
renderer_fallback: OpenGL did not start. Trying wgpu.
init_created: created {{path}}
init_ready: Set up {{dir}}
init_already: This folder is already set up.
init_check_found: Prism will check runs with `{{cmd}}`. You can change it in Check setup.
init_check_none: No project check found. Choose one in Check setup or edit [check] in prism.toml.
cli_claude_missing: claude is not on PATH and was not found at {{bin}} or in {{versions}}. Install Claude Code from {{url}} or set $PRISM_CLAUDE_BIN or [backends.claude] cli.
cli_claude_local: claude is not on PATH; using {{bin}}
slash_renamed: {{old}} is now called {{new}}.
harness_installed: {{name}} is installed.
harness_missing: {{name}} is not installed on this computer.
harness_unavailable: Prism could not start {{name}}.
harness_restart: If you just installed it, restart Prism and check again.
harness_install: {{missing}} Install {{name}} from {{url}}
harness_start: Install a harness to chat and run tasks.
harness_choose: Choose one for the computer running Prism.
harness_other: Install it or choose another harness in the model picker.
harness_get: Get {{name}}
harness_claude: Use Claude with your Claude account.
harness_pi: Use a provider account or connect your own model server.
harness_codex: Use Codex with your ChatGPT account.
harness_opencode: Choose a provider in OpenCode. Install the command line tool.
harness_check: Check setup
harness_need: Install needed
harness_again: Check again
harness_sign_in: Install Claude Code, then come back and check again.
web_projects_empty: The web app looks in the server's project folder and its subfolders. You can also add a project from another folder.
web_projects_where: Where Prism looks
setup_model_missing: {{missing}} Nothing was saved. Install {{name}} from {{url}}
check_fix_install: How to install
check_signed_in: You are signed in to Claude.
check_signed_out: You are not signed in to Claude.
check_fix_sign_in: Sign in
harness_signed_in: You are signed in to {{name}}.
harness_signed_out: You are not signed in to {{name}}. Sign in by running: {{cmd}}
harness_auth_unknown: Prism can't check whether you are signed in to {{name}}. If a send fails, sign in by running: {{cmd}}
check_folder_ok: This folder is set up for Prism.
check_folder_missing: This folder is not set up yet.
check_fix_set_up: Set up this folder
check_sandbox_ok: Commands run in the sandbox: files stay in this folder.
sandbox_undone_all: Restored the sandbox file labels for all projects in your account.
check_sandbox_off: Commands run without a sandbox: they can change files outside this folder.
check_fix_sandbox: Turn the sandbox on
check_sandbox_unavailable: {{why}}.
check_sandbox_windows_on: Sandbox: on. The agent and the checks can change files only in this folder and cannot read the rest of your user folder. They can still read other drives and system folders, and use the network.
check_sandbox_windows_unavailable: Sandbox: not available: {{why}}.
check_sandbox_windows_claude: Claude Code runs inside the sandbox too, since it has none of its own on Windows. Besides this folder it may change only its own settings and sign-in: {{list}}.
check_sandbox_windows_claude_off: Claude Code runs without a sandbox here, since Windows gives it none of its own.
check_sandbox_readable: The sandbox may read these folders of yours, so your tools work: {{list}}.
check_fix_selftest: Try the sandbox
selftest_write_inside_ok: Wrote a file in this folder's scratch space: works, good.
selftest_write_inside_bad: Could not write in this folder's scratch space: the agent could not work here.
selftest_write_documents_ok: Tried to write to your Documents folder: blocked, good.
selftest_write_documents_bad: Wrote to your Documents folder: the sandbox did not stop it.
selftest_read_documents_ok: Tried to read your Documents folder: blocked, good.
selftest_read_documents_bad: Read your Documents folder: the sandbox did not stop it.
settings_protected: {{file}} sets {{key}}; Prism ignores it there. Put it in your user settings: {{user_file}}.
settings_prefs_found: settings folder: {{dir}} (your settings file is there)
settings_prefs_none: settings folder: {{dir}} (no settings file yet; make {{file}} to set your own hosts and backends)
check_check_ok: Runs are checked with: {{cmd}}
check_check_missing: No check is set, so a run can't tell whether it worked.
check_fix_check: Set a check
topic_surgery_removed: That command was removed. /topics lists the topics, /topic chooses one, /new-topic starts one.
topic_card_why: This looks like a different subject from "{{label}}".
topic_card_why_match: This looks like your earlier topic "{{label}}".
topic_card_hint: Keeping it carries {{tokens}}k of context (about ${{carry}}); a new topic starts at about ${{fresh}}.
topic_card_hint_move: Moving resumes "{{label}}" (about ${{carry}}); a new topic starts at about ${{fresh}}.
topic_cache_warm: cache warm
topic_cache_cold: cache cold
topic_started: New topic "{{label}}". /back returns to "{{parent}}".
topic_started_bare: New topic. Your next message names it.
topic_back: Back on "{{label}}".
topic_back_none: There is no earlier topic to go back to.
topic_none: No topics yet.
topic_header: Topics in this chat:
topic_row: {{n}}. {{label}} ({{messages}} messages, {{files}} files){{related}}{{here}}
topic_related: ", linked to {{labels}}"
topic_route: This looks like "{{label}}" ({{tokens}}k, {{cache}}, about ${{carry}} to carry on there).
topic_route_keys: Enter = go there | c = carry on here | n = new topic | p = bring topics of other chats
topic_save_failed: Prism could not save this chat. Check the disk space and the folder permissions.
chat_index_rebuilt: Prism could not read this chat's list of topics, so it kept a copy at {{copy}} and made the list again from the topics. Topic names and messages are back; a topic starts a new session with the agent.
topic_chat_named: This chat is called "{{name}}".
topic_auto: Auto: the topic is chosen for each message.
topic_auto_label: Auto
topic_auto_brief: the topic is chosen for each message
topic_chosen: Using "{{label}}" for every message until you choose Auto (/topic auto).
topic_selector_header: Topic for your messages (/topic auto or /topic N):
topic_brief_line: "     {{brief}}"
topic_more: More: /topic chooses the topic for your messages.
topic_now: "[topic: {{label}}]"
topic_now_chosen: "[topic: {{label}}, chosen]"
topic_btn_carry: Carry on
topic_btn_go: Go to that topic
topic_btn_here: Carry on here
topic_btn_new: New topic
topic_btn_bring: Bring topics of other chats
topic_here: " (you are here)"
topic_row_other: {{n}}. {{label}} (chat "{{chat}}", {{messages}} messages, {{files}} files)
topic_pick: Pick the topics to make searchable: numbers (1,3), all or none. Enter adds none.
topic_searchable: {{topics}} from other chats can now be searched here.
topic_pick_unknown: Not a pick: {{word}}. Pick numbers (1,3), all or none.
topic_import_none: Nothing to bring.
attached_file: The user attached the file {{path}}. Read it with your Read tool if it matters.
attached_info: The user attached the file {{path}} ({{size}} bytes). {{how}}
attached_read: Read {{file}} in slices with offset and limit, at most 100 lines at a time.
attached_pdf_text: {{pages}} pages. {{how}}
attached_image: Use Read to see the image.
attached_blind: This model cannot see images. Tell the user and ask for a description.
attached_image_sent: The image is attached to this message.
attached_missing: This model cannot read this file. Tell the user and ask for a text copy.
attached_doc: It is document {{doc}} ({{pages}}) in this chat's document library.
attached_unconverted: It could not be converted: {{reason}} {{how}}
attached_pdf_source: Read the PDF itself with your Read tool, at most 10 pages at a time.
attached_scanned: This page has no extractable text. It may be scanned.
attached_page: Page {{n}}
attach_large: Choose a file up to 20 MB.
attach_empty: This file is empty.
attach_type: Choose a PDF, Word document (.docx), spreadsheet (.xlsx or .csv), slide deck (.pptx), PNG, JPEG, GIF, WebP or text file.
attach_heic: This computer cannot read HEIC photos. Share the photo as a JPEG instead (on iPhone: Photos, Share, Options, Most Compatible) or attach it from the phone web app, which converts it.
attach_failed: The file could not be saved.
attach_retry: Retry
attach_button: Attach
attach_picker_missing: No files selected. Use Paste files or drag and drop files here.
folder_picker_missing: I could not open the folder picker. Type the folder's path instead.
attach_paste: Paste files
attach_clipboard: Copy a picture or file first.
attach_remove: Remove {{name}}
attach_open: Open {{name}}
attach_wait: Wait for the files to finish saving.
attach_saving: Saving…
attach_limits: PDF, Office, pictures or text, up to 20 MB each.
attach_fix: Retry or remove the failed file before sending.
attach_converting: Converting…
attach_converting_page: Converting… page {{done}} of {{total}}
attach_sends_when_done: sends when done
attach_stop: Stop converting
attach_cancelled: Conversion stopped.
attach_password: This PDF needs a password. Save a copy without one and attach that.
attach_pages: This file has more than {{max}} pages, the most one attachment takes.
attach_complex: This file is too complex to convert. The original is kept.
attach_unconverted: The file could not be converted. The original is kept.
attach_ocr_missing: scanned pages could not be read: OCR models missing. Settings › Document models can download them.
docs_no_library: No document library here. Pass --library with a chat's library.docs file.
docs_no_doc: There is no document {{doc}} in this library. `prism docs list` shows them.
docs_range: That page, line range, table or figure is not in the document.
docs_kind: --kind takes text, table or figure.
docs_no_hits: No matches. Try other words, or fewer of them.
docs_cut: [… cut at 4 KB: narrow the search or read a smaller part …]
docs_more: (cut: read fewer lines for the rest)
attach_invalid: This file could not be read. Check that it opens and has no password.
attached_only: The user sent the attached files without a message. Read them and say briefly what they are; ask what to do with them if it is not clear.
auto_switch: It appears needs have changed and {{to}} is the ideal model. Loading this conversation costs about ${{extra}} extra now (the cache is warm on {{from}}); later turns about {{ratio}}x.
auto_switch_cold: It appears needs have changed and {{to}} is the ideal model. The cache has expired, so the conversation is re-read either way: {{to}} ${{switch}} vs {{from}} ${{stay}}; later turns about {{ratio}}x.
auto_switch_handoff: It appears needs have changed and {{to}} is the ideal model. {{tokens}} is too much to reload, so {{to}} starts fresh from a handoff note {{from}} writes: about ${{switch}} to load (staying: ${{stay}}); later turns about {{ratio}}x.
auto_switch_per_turn: Each later turn reads it for about ${{per_turn}} (now ${{per_turn_now}}).
auto_unavailable: Auto (choose a model)
auto_no_visible_model: Auto needs a starting model. Choose a model or show one of Auto’s models in the picker.
auto_switch_above_pick: {{to}} is not in your picker; Auto may spend ${{left}} more on such models today.
auto_switch_free: Switch to {{to}} for this? The conversation reloads.
auto_switch_yes: Switch
auto_switch_keep: Keep {{from}}
auto_switched: Now on {{to}}.
turn_cut_off: This answer was cut off when Prism stopped. Send it again to retry.
chat_model_unknown: There is no model called {{model}} here. Pick one from the model list.
handover_model_unknown: Prism was updated and could not tell which model this chat was on, so it is on Auto again. Pick a model to change that.
model_list_failed: The server answered HTTP {{status}} when pi asked for the model list. Check the address and try again.
model_key_destination: This key belongs to a different server. Enter a new key or remove the saved key.
model_switch_fresh: {{to}} starts a new conversation: it can't continue the one {{from}} had, so it is given this topic's latest messages instead.
session_fresh: {{to}} starts a new conversation: it can't continue the earlier one, so it is given this topic's latest messages instead.
actions_no_topics: This chat keeps no topics, so its messages have no actions.
rewind_ask: You sent {{count}} more {{what}} after this one. What happens to {{them}}?
rewind_delete: Delete the later ones
rewind_replay: Replay them
rewind_cancel: Cancel
rewind_undo: Also undo their file changes ({{n}} Code {{turns}})
rewind_cancelled: Nothing changed.
rewind_no_message: There is no message {{n}} in this topic. /msg:list numbers them.
rewind_no_text: Type the new words after the number: /msg:edit 2 new words
rewind_wait: Wait until the answer is finished, then try again.
replay_paused: Replay paused: {{count}} {{what}} still to send.
replay_go: Go on
replay_stop: Stop the replay
replay_stopped: Replay stopped: {{count}} {{what}} not sent.
branch_name: {{name}} (branch)
branch_note: Branched from {{place}} after message {{n}}.
branched: Branched into a new chat: {{name}}
chat_rule_note: If the person states something that should always hold in this project, end your reply with `SIGNAL: rule <the rule in one line>`; they choose whether to keep it. Never propose a rule already in <memory>, a one-off request or a fact to remember. If there is no rule to propose, omit the line entirely.
rules_over: The rules are {{n}} characters, over the {{cap}} that are sent: the last ones are left out. Delete or shorten some.
rules_full: The rules are full ({{n}} of {{cap}} characters). Delete or shorten one first.
rule_card: Keep this as a rule for every later chat and run? "{{rule}}"
rule_keep: Keep as a rule
rule_no: No
rule_kept: Kept as a rule: {{rule}}
rule_not_kept: Not kept.
rule_failed: That could not be kept as a rule. {{why}}
handoff_suggest: This conversation is long: {{pct}}% of {{model}}'s {{window}} context. It shortens itself at 70%. Hand it off to a fresh start?
handoff_ask: Shorten this conversation? Compact shortens it in place; a handoff starts fresh from a note {{model}} writes.
handoff_compact: Compact
handoff_here: Hand off here
handoff_new: Hand off to a new chat
handoff_later: Not now
handoff_writing: {{model}} is writing the handoff note.
handoff_note_here: Handed off: a fresh conversation starts here from this note.{{note_break}}{{note}}
handoff_note_new: Started from a handoff note of {{place}}.{{note_break}}{{note}}
handoff_name: {{name}} (continued)
handoff_cancelled: Handoff cancelled. The conversation goes on as it was.
handoff_failed: The handoff note couldn't be written: {{why}}
handoff_new_done: Handed off to a new chat: {{name}}
compact_none: {{model}} has no conversation to compact yet.
compact_note: Compacted: the next message starts a fresh conversation from this summary and the latest messages.{{note_break}}{{note}}
compact_wait: Wait until the answer is finished, then compact.
compact_failed: The conversation couldn't be compacted: {{why}}
edit_bar: Editing message {{n}}. Enter runs it again from there; Esc cancels.
handoff_edit: Handoff note for {{where}}, written by {{model}}. Change it below if you like: Enter uses it, Esc cancels.
handoff_where_here: a fresh start in this chat
handoff_where_new: a new chat
actions_keys_mine: c Copy · e Edit · r Resend · b Branch from here · f Summarize and fork · l Summarize and clear · h Hand off · any other key closes
actions_keys_answer: c Copy · b Branch from here · f Summarize and fork · l Summarize and clear · h Hand off · any other key closes
fallback_out_of_tokens: {{from}} is out of tokens{{until}}.
fallback_unreachable: {{from}} can't be reached.
fallback_ask: {{why}} Continue on {{model}} via {{harness}}?
fallback_yes: Continue on {{model}}
fallback_no: Stop here
fallback_moved: Fallback {{n}}: {{why}} Moved to {{model}} via {{harness}}.
fallback_stopped: {{why}} Stopped here; send the message again when you want to try again.
fallback_none_left: {{why}} The fallback list has nothing left to try.
auto_kept: Staying on {{from}}.
chat_switch_choice: Choose Switch or Keep before opening another chat.
auto_switch_keys: S = switch | K = keep {{from}}
topic_reference: The user points you to the topic {{label}}. Its messages are in {{path}}; read it only if you need it.
topic_import_empty: No other topics to bring from.
topic_import_chat_none: No chat here is called {{chat}}.
topic_goto_none: There is no topic number {{n}}.
topic_goto: Now on "{{label}}".
topic_renamed: Topic renamed to "{{label}}".
topic_merged: "{{from}}" is now part of "{{into}}".
topic_moved_chat: "{{label}}" moved to the chat "{{chat}}".
topic_extracted: "{{label}}" is now a chat of its own.
topic_deleted: "{{label}}" deleted.
topic_delete_confirm: This deletes "{{label}}" and its {{count}} messages. Type {{cmd}} to go on.
topic_edit_failed: That did not work: {{why}}.
topic_usage_rename: Usage: /topic:rename [number] new name
topic_usage_merge: Usage: /topic:merge 2 into 1 (numbers from /topic:list)
topic_usage_move: Usage: /topic:move [number] to chat name (another chat of this project)
topic_usage_extract: Usage: /topic:extract [number]
topic_usage_delete: Usage: /topic:delete [number]
msg_none: No such message in this topic (see /msg:list).
msg_usage_move: Usage: /msg:move last|3|2-4|1,3 to N, new [name], newchat [name] or chat name
msg_moved: Moved {{messages}} to "{{place}}".
msg_deleted: Deleted {{messages}}.
msg_delete_confirm: This deletes {{messages}}. Type {{cmd}} to go on.
topic_note_moved_out: {{count}} {{what}} moved to "{{place}}"
topic_note_moved_in: {{count}} {{what}} moved here from "{{place}}"
topic_note_deleted: {{count}} {{what}} deleted
topic_access_self: {{label}} (this topic: messages moved in from elsewhere)
plan_no_tickets: The interview said it was done, but its ticket list could not be read. Send a message to ask for it again.
card_running: This card is running. Stop it first to edit or move it.
card_started: This card has started, so it cannot be edited. Leave a comment instead.
plan_depth_thorough: Thorough: up to {{n}} rounds of yes/no questions; it stops early when a round finds nothing new.
plan_depth_quick: Quick: up to {{n}} rounds; the builder decides more on its own.
plan_budget: (Prism's count: the spec has {{n}} numbered lines so far.)
plan_areas_open: You said DONE, but you wrote no `## Area n of m` header yet for area(s) {{areas}} of the {{of}} you proposed. Draft each one in the same format (starting with its Stage line), or write a header with the smaller total if you folded it into another area, then say DONE again.
plan_ledger_missing: Not accounted for yet: {{list}}. Write one line `[ans A3] -> 12, 15` (the spec lines that hold it) or `[ans A3] -> none: <short reason>` for each of these, add a spec line first where the answer is not in the spec, then say DONE again with the ticket list.
plan_ledger_open: The interview closed with some of your answers not accounted for in the spec ({{ids}}); look them over.
plan_empty: The model sent back nothing. Send your message again.
plan_no_task_list: Prism has no task list yet, so the tickets are saved as files in the plan folder.
plan_cli_help: Answer lines by number (4: ok, 7: your wording, 9: agent's call), or type text. `all` confirms the open lines. A blank line sends; /leave saves and quits.
mode_unknown: The modes are Ask, Code and Plan.
mode_plan_kind: After /plan you can say new, feature, bug or import, or nothing.
mode_now_ask: Ask mode: answers only. It can read the project but never changes it.
mode_now_code: Code mode: it can edit files and run commands in the sandbox. You can undo verified edits.
code_about: Edits files and runs commands in the sandbox. You can undo verified edits.
chat_jump_latest: Jump to latest
model_details_help: Show model versions, run costs by model and context details. The chat picker stays visible.
chat_author: Assistant
chat_ask_hint: Ask about this project
chat_ask_project: Ask about
chat_code_hint: Describe a change
chat_plan_hint: What should we plan?
plan_input_keys: Enter sends. Shift+Enter or Ctrl+J adds a line. Tab takes the marked suggestion.
review_show: Show changes
review_hide: Hide changes
review_menu: Review changes
review_loading: Reading changes…
review_failed: Close and reopen the changes to try again.
review_cut: Only the start of this long change is shown.
review_undo: Undo this turn
mode_now_plan: Plan mode: say what you want to build, change or fix. Prism plans it with you, then makes the spec and the cards.
mode_now_import: Plan mode: your next message starts an import. The agent reads this project and drafts its plan (what is built, what is to do) for you to check. Write a note for it, or just "go".
undo_wait: Wait until the answer is finished, then undo.
undo_done: Undone: {{n}} file(s) are back as they were before that turn.
undo_failed: That couldn't be undone: {{why}}
code_turn_changed: Changed {{n}} file(s): {{files}}. /undo puts them back.
gates_line: Type keep to keep the change; anything else puts them back first.
plan_wait: Wait until the planner has answered, then write again.
undo_none: Nothing to undo: no Code turn of this chat that changed files is left.
checkpoint_failed: Prism couldn't save a checkpoint, so this turn can't be undone: {{why}}
checkpoint_no_git: This folder doesn't use git, so Code turns can't be undone here.
checkpoint_conflict: {{file}} changed after this turn.
undo_unverified: Undo will leave these files alone because Prism could not verify who changed them: {{files}}.
undo_stage: No files changed because Prism could not prepare all the originals.
undo_restored: Prism put your files back and kept a recovery copy in {{folder}}.
undo_recovery: Some files need recovery from the originals folder in {{folder}}.
gates_changed_chat: This turn changed Prism's own settings files: {{files}}. These files decide what an agent may do, so Prism doesn't keep such a change without you. Put them back, or keep the change if you asked for it.
gates_restore: Put them back
gates_keep: Keep the change
gates_put_back: Prism's settings files are back as they were before that turn.
gates_kept: The change to Prism's settings files is kept.
plan_chat_help: Answer lines by number (4: ok, 7: your wording, 9: agent's call), or write anything else. `all` confirms the open lines.
plan_chat_done: Plan done: {{tickets}} cards, saved in {{files}}. They are on the Plan screen; your next message here starts a new plan.
plan_chat_nothing: Answer a line by its number, or write something, then send.
plan_cli_saved: Saved. Resume with: prism plan --resume {{id}}
import_has_plan: This project already has a plan, so there is nothing to import. Plan a feature or a fix instead.
import_no_draft: There is no draft to accept yet. Wait for the agent's draft.
import_send_first: Send your changes first; the agent puts them in the draft, then you accept it.
import_accepted: Accepted the draft.
import_idea: Import this project.
import_truncated: The file list is incomplete. Prism stopped after {{limit}} files.
import_quick_idea: A quick import before a feature or a fix: draft the plan of what is built and what is to do.
import_quick_failed: The quick import drafted no cards. Use Import app first, then try again.
import_built_evidence: Built before the import.
import_cli_help: Draft: {{built}} cards built, {{todo}} to do. Type accept to save it, or answer lines by number (7: change: To do: ...) and send a blank line. /leave saves and quits.
import_chat_help: Draft: {{built}} cards built, {{todo}} to do. Type accept to save it, or answer lines by number (7: change: To do: it only half works), then send.
plan_no_new_here: This folder already has files, so New app is not offered here. Import app reads them into a plan; then add features to it.
plan_greyed_empty: This folder is empty, so there is nothing to add to or fix yet. Start with New app.
plan_note_import: Prism reads the project and drafts its plan: what is built and what is still to do. You check the draft before anything is saved.
plan_note_quick_import: Prism reads the project first (a quick import), then plans this with you.
plan_note_app_sized: A whole new app in this project is an app-sized feature: turn on App-sized.
board_none: No plan yet, so the board is empty. Plan something or import the project first.
build_waiting: Waiting on {{id}} {{title}}, which needs you.
build_commit_failed: The work passed its check but could not be committed. Show evidence has the reason.
build_comments_none: Comments read; no card needed to change.
build_comments_error: Comments could not be read yet ({{why}}); they stay queued.
build_comments_changed: Comments read; changed {{ids}}. {{note}}
run_commit_done: Prism run: {{title}}
run_commit_partial: Prism run (not finished): {{title}}
run_commit_failed: Prism could not commit what the run changed ({{why}}); those files are left uncommitted.
uncommitted_refused: Prism did not start: these files have changes that are not committed yet: {{files}}. Commit them first, so Prism never mixes your edits into its work or undoes them.
uncommitted_message: Changes to {{count}} files: {{files}}
uncommitted_message_one: Changes to {{files}}
uncommitted_no_message: Write a commit message first.
uncommitted_headless: Commit them first (git commit), then start again.
build_subfolder: This project is inside another Git repository. Open the repository's top folder to build.
build_umbrella: This folder holds git repos ({{repos}}) but is not one itself. Builds work per repo: add a repo as its own project to build it.
build_missing_base: Prism cannot find the starting commit for this build. Switch to your project branch before starting a new plan.
build_no_check: No project check; the agent said it was done.
build_final_acceptance: Every acceptance line of the plan holds in the finished app.
build_tests_acceptance: A check that runs the plan's acceptance tests exists, and at least one test runs.
build_no_tests: No tests ran, so Prism can't tell if this works.
build_skipped_tests: Some acceptance tests are still skipped, so Prism can't tell if the whole app works.
build_red_check: The check still fails. Show evidence has what it printed.
build_ask_test_command: Prism could not get this project's tests to run. How do you run the tests here? Write the command, and anything to set up first, in a comment on this card, then press Retry.
build_red_stopped: The agent stopped before this card was done. Show evidence has what it said.
build_green_tests: The check passed and {{n}} tests ran.
build_green_one_test: The check passed and 1 test ran.
run_no_tests_tail: The check exited 0 but reported no test run. The check script must write {"ran": N, "skipped": M} to the file named by $PRISM_TESTS from the test runner's own report, and a test for this card must run.
run_skipped_tests_tail: Acceptance tests are still skipped. Leave the tests unchanged and report which card needs attention.
run_no_check_tail: The project has no check yet. Make the check run the tests (the first card sets it up).
push_needs_you_title: {{project}} needs you
push_finished_title: {{project}}: finished
push_failed_title: {{project}}: failed
push_run_done: The run is done: {{request}}
push_run_choose: The check failed twice. Choose what happens next.
push_run_failed: The run failed: {{error}}
push_build_done: Every card of "{{plan}}" is done.
push_build_needs_you: Cards of "{{plan}}" need you.
push_build_failed: The build of "{{plan}}" stopped: {{error}}
push_chat_answered: {{chat}} has an answer.
push_chat_failed: {{chat}} stopped: {{error}}
push_test_title: Prism
push_test_body: Notifications work on this browser.
probe_unreachable: {{model}} can't be reached ({{why}}). Nothing was sent.
sandbox_retry_once: Run without it this once
sandbox_cancel: Cancel
sandbox_not_run: Your message was not run. Nothing runs without the sandbox unless you say so.
interrupt_wait: The assistant is still finishing this turn.
interrupt_done: Stopped. You can send a new message.
undo_told: The person undid the file changes of one of your earlier turns. Back as they were before that turn: {{files}}. Read them again before you rely on that turn's edits.
undo_record: The person undid this turn's file changes. Back as they were before it: {{files}}.
turn_stopped: (The person stopped this answer here; it was not finished.)
session_pending: Your message is queued. Prism will try again.
session_starting: This session is still starting.
session_retry: Prism could not reach this chat. Try again.
session_ended: This session has ended.
probe_retry: Try again
probe_stop: Stop here
probe_stopped: Not sent. Send the message again when {{model}} is back.
room_retry: {{model}} used all its room thinking and gave no answer. Trying once more with thinking off.
anthropic_route: Choose Claude or OpenCode to use an Anthropic model.
backend_probe: Reply with just OK. Do not use tools.
opencode_no_start: OpenCode did not start within {{secs}} seconds, so nothing was sent. Try again.
opencode_no_answer: OpenCode gave no answer within {{secs}} seconds, so this turn was stopped. Try again.
idle_compacted: This conversation was idle, so it is being shortened while its cache is still warm: the next message reads less.
---
One short line per message the prism puts in front of a model or into a task's thread. The
words are yours to change; `{{name}}` marks what the prism fills in. A key you delete or leave
empty falls back to the built-in line. The longer texts are the other files in this folder.
