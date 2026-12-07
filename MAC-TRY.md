# Trying harness on macOS

Quick start for the `topics` branch (the whole app: main plus topics).

## Build and run
```sh
git fetch && git checkout topics
cargo build --release            # needs Rust (rustup.rs); builds harness and harness-gui
cd /path/to/your/project
/full/path/to/target/release/harness init        # writes .harness/ and says which check it found
/full/path/to/target/release/harness doctor      # the CLI version of Settings > Check setup
```
`harness` alone opens the terminal app; `harness-gui` is the desktop window;
`packaging/macos/build-app.sh` makes Harness.app (unsigned: right-click, Open).
Claude Code (`claude`) must be installed and signed in. In the window, Settings > **Check setup**
says what works and offers one button per problem (install, sign in, set up the folder, sandbox,
set a check).

## The window at a glance
- The sidebar lists this project's chats (newest first); a click reopens one with its
  conversation, and the next message carries on its session.
- One status row over the page: Needs you (red: sign in, or a run that waits, with its button),
  Working (yellow, with Stop) or Idle. The status bar says the same in words.
- Keys: Ctrl+K command search, F1 Dashboard, F2 Chat, F3 Runs, F4 Settings, F6 Context use,
  F7 Logs, F12 bottom panel, Ctrl+N new chat, Ctrl+L message box. Tab shows a focus ring.
- Two tabs, Home and Settings (no View tab). The command row lists only what can run now;
  Ctrl+K lists everything else: theme, text size, model choices, Context use, Logs, each Settings
  section, "Type a folder path…", "Connect to a computer…". The moon/sun button switches the
  theme; F6 and F7, or the status bar's right end, open the bottom panel.
- The project name at the top left is the project switcher: Open project…, Type a folder path…,
  Connect to a computer…, and the recent projects.
- Dashboard: one row with search, the state filters and "Connect to a computer…"; each card has
  a "…" (also right-click): Open, Open its runs, Copy path, Forget. With no project open it
  shows "Open project…" and the recent ones.
- Settings: the sections are in the side panel (Check setup, Memory, Extra tools, Helpers,
  Skills, Add-ons, Options); Home goes back. "Extra tools" are MCP servers, "Helpers" are
  subagents, "Add-ons" are extensions: the search box finds them by either word.
- A question that loses something ("Stop Claude?", "Forget this project?", "Turn the sandbox
  off?") starts on the safe answer: Enter keeps things as they are, Esc cancels.

## Chat
- While Claude works, the status row counts the time ("Working · 12 s") and the send button is
  Stop (it asks first). Type something and it is Send again: the message waits its turn.
- The cost of an answer is under the answer. The conversation uses the window's width; long
  lines of text wrap at a comfortable reading width.
- Plain chat turns have read-only tools (Read, Grep, Glob): the agent can look through the project
  and this chat's topics, never edit or run anything. A folder set up before this change keeps
  `ask_tools = []` in `.harness/harness.toml`; set `ask_tools = ["Read", "Grep", "Glob"]` there.
- Type `/` for the command popup: commands are grouped (`/topic:new`, `/memory:add`,
  `/run:start`, `/model:auto`, ...), filtered as you type; Up/Down choose, Tab or Enter completes.
  Old names (`/new-topic`, `/remember`) still work and say their new name. `/help` lists them.

## Topics
Topics work in the window, the terminal app and `harness chat`. On by default; off:
`[topics] enabled = false`.
- When a message looks like a different subject (or like an earlier topic), a small card shows
  under the conversation with your message and numbered choices: 1 Keep it in "<this topic>",
  2 Move it to "<the topic it matched>" (when one matched), 3 Start a new topic (name prefilled,
  editable) with a "Bring along" checklist of this chat's topics, 4 Other topic (any topic).
  Numbers or arrows choose, Space ticks, Enter goes on, Esc keeps it here; mouse works in the window.
  The keys are the card's only while the message box is empty: just typing a new message keeps the
  waiting one in the current topic. The cost difference is a small hint.
  Clip: harness-demo/topic-card.mp4.
- `@...`, "we discussed ..." and "we talked about ..." find earlier topics: the agent searches the
  topic files (`.harness/chats/<chat>/topics/`). Other chats stay hidden by the sandbox until you
  `/topic:import` (or `[topics] search = "all"`).
- Choosing the topic: the window's Topic dropdown (it opens upward, each topic with its message
  count and when it was last used; a chosen topic shows a lock and an x that goes back to Auto),
  the terminal app's Ctrl+O; `/topic:list`,
  `/topic:pick`, `/topic:new`, `/topic:back`, `/topic:import`.
- The classifier: rules, plus one cheap Haiku call (about $0.0002) only when the rules are unsure
  and the chat is big; `[topics] judge = "off"` turns it off.

## Topics in the sidebar
- A chat with more than one topic has an arrow in the sidebar: click it to list the chat's
  topics under it (name and message count; the topic you are on is highlighted). The chat on
  screen starts open, others closed; what you open stays open for this project.
- Click a topic to open the chat on that topic: its own conversation, and the next message
  resumes its session (the topic is chosen, as if picked in the Topic dropdown). Click the chat
  itself to open it on Auto, as before.
- Right-click a chat, or the "…" that shows at the row's right end under the pointer: Rename,
  New topic, Import topic from another chat…, Delete chat.
  The same on a topic: Rename, Merge into…, Move to chat…, Extract to new chat, Delete topic.
  Names, pickers and "Delete?" open in place under the row (Enter saves a name, Esc or Cancel
  backs out); nothing blocks the window.
- Selecting messages: **Select** (next to the Topic dropdown), or right-click a message and
  "Select from here". Tick messages (Shift+click ticks a range); a bar offers Move to topic…,
  Move to chat…, New topic from these, New chat from these, Delete (asks first). "Done selecting"
  or Esc ends.
- What a move does: Claude's own session history cannot be edited, so moves work on harness's
  topic files. The messages leave a one-line note ("2 messages moved to ...") and arrive after a
  "moved here from ..." note; the topic that got them tells its agent where they are (it finds
  them by search; they are not replayed). Briefs are written again. Extract makes a new chat that
  sees only that topic. A session that already read a message still remembers it.
- Edits wait while an answer is running.
- Terminal app: Ctrl+L in Chat lists the chats as a tree (→ ← open and close, Enter opens a chat
  or topic, Esc closes). The edits are commands: `/topic:rename`, `/topic:merge 2 into 1`,
  `/topic:move [N] to <chat name>`, `/topic:extract [N]`, `/topic:delete [N]` (asks first),
  `/msg:list`, `/msg:move 2-3 to 1` (or `to new <name>`, `to newchat <name>`, `to chat <name>`),
  `/msg:delete <which>` (asks first). They work in the window and `harness chat` too.

## Runs
- Window: Runs > "Start a run": what it should do, an optional check command, Enter. A yellow line
  shows its progress; then Done or Needs you, with the cost. Terminal app: `n` on Runs (Tab to the
  check). Also `/run:start <words>` in chat, or `harness run "<words>"`.
- The check: `harness init` finds it from the files (Playwright -> e2e test; `cargo test`,
  `npm test`, `pytest`, `go test`, `make test|check|sim`) and saves it as `[check] cmd` and `kind`.
  A `run` check is run once at the end; an `e2e` one asks for an end-to-end test. Nothing found:
  set one in Check setup. One request may say otherwise: `/test:none`, `/test:e2e`, `/test:write`
  or `/test:run "<cmd>"` in front of the words.
- A run that stops for you shows a red "Choose next step" card on Runs, with its task (and Needs
  you on the Dashboard card): one button per option (add a fact, size up, split, stop); the
  terminal app takes f / u / s / x.
- Click a row of the list to open what is known about that call under it: what it did, how many
  steps, why it stopped, and "Open the full record".
- Bottom panel: Context use says "Space used: 6,000 of 200,000 (3%)" with Details under it; Logs
  has "Copy all" for reporting a problem.
- Terminal app: the views are on the Home command row with their F-keys (the second row of tabs
  is gone); Logs show app events only.

## Other things worth trying
- Backends: `backend = "pi"` or a `[models.<name>]` entry with `base_url` for a local model such as
  Qwen (see docs/DESIGN.md, "Named models and mixed backends").
- Safety: the sandbox (`sandbox-exec` on macOS) wraps commands; Check setup says whether it can
  start. `harness clean` removes temp files a stopped run left.

## Known limits
- Built and tested on Linux, and on Windows for the unit and CLI tests; macOS paths and the
  `sandbox-exec` sandbox are untried here.
- Clock times are this machine's on Linux and macOS; on Windows they are still UTC.
- Not benchmarked: whether topics beat one long thread. The old topic-surgery commands
  (`/rename-topic`, `/move-topic`, ...) answer with one line; the sidebar and `/topic:*`, `/msg:*`
  replace them.
- The wall between chats needs `[sandbox] enabled = true`; with it off only the Read tool is stopped.
- With no desktop folder dialog (no xdg portal), "Open project…" asks for the path in a box;
  "Type a folder path…" in the project switcher (or Ctrl+K) does the same. On Linux with no session bus at all
  the folder dialog can hang: use "Type a folder path…".
- Old slash names are aliases for now and will be removed later.
- The phone (narrow) layout was removed: the window is for desktops.
