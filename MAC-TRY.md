# Trying harness on macOS

Quick start for the `topics` branch (the whole app: main plus topics).

## Build and run
```sh
git fetch && git checkout topics
cargo build --release            # needs Rust (rustup.rs); builds harness and harness-gui
cd /path/to/your/project
/full/path/to/target/release/harness init        # writes .harness/ (settings, prompts, agents)
/full/path/to/target/release/harness doctor      # shows the workspace, the Claude call, the sandbox
```
`harness` alone opens the terminal app (topics included); `harness-gui` is the desktop window;
`packaging/macos/build-app.sh` makes Harness.app (unsigned: right-click, Open).
Claude Code (`claude`) must be installed and signed in.

## Chat with topics
Topics work in the terminal app (`harness`), the desktop window (`harness-gui`) and `harness chat`.
- On by default. Turn off: `.harness/harness.toml`, `[topics]`, `enabled = false`.
- Type normally. When a message starts a different subject and the chat is big, one line shows the
  cost and asks: Enter = carry on, `n` = new topic, `p` = bring topics of other chats. When a
  message belongs to an earlier topic: Enter = go there, `c` = carry on here. The desktop window
  shows the same as buttons. The weak spot of every detector is a return to an old topic: use the
  one-key override.
- Choosing the topic: the terminal app shows `Topic: Auto (X)` on the message line, Ctrl+O cycles
  Auto and the topics, `/topic` lists them with briefs; the window has a Topic dropdown above the
  message box. Auto lets the router decide.
- Also in all three: `/topics` (with briefs), `/topics help` (advanced: move, remove, split,
  merge, rename), `/back`, `/new-topic`, `/import-topic`.
- The classifier: deterministic rules, plus one cheap Haiku call (about $0.0002) only when the
  rules are unsure and the chat is big; no Claude login or offline means rules only. `judge = "off"`
  under `[topics]` turns the call off.
- Each topic is a plain file under `.harness/chats/<chat>/topics/`; in `harness chat` (which has
  tools) the agent greps them when you say `@...` or "we discussed ...". The window and the
  terminal app run plain turns with no tools (`[modes] ask_tools = []`), so there the agent says it
  cannot see that topic from here (see Known limits). A new chat knows nothing of other chats: their
  folders are hidden from the agent by the sandbox until you `/import-topic` (then only that topic's file).

## Other things worth trying
- Backends: `backend = "pi"` or a `[models.<name>]` entry with `base_url` for a local model such as
  Qwen (see docs/DESIGN.md, "Named models and mixed backends"); Claude Code against a compatible
  server with `backend = "claude"` plus `base_url`.
- Runs: `harness run "your words"`. A failed check steps up a size by itself; `[escalate] auto =
  false` stops after two failures and shows options instead.
- Safety: the sandbox (`sandbox-exec` on macOS) wraps commands; `harness doctor` says whether it
  can start. `harness clean` removes temp files a stopped run left; `harness doctor` warns about big
  temp folders.

## Known limits
- `@...` / "we discussed" search of earlier topics works only where the chat agent can read files
  (`harness chat`, or `ask_tools = ["Read"]`). With the default `ask_tools = []` the window and the
  terminal app say the topic cannot be seen from here; read tools on by default vs removing `@`
  search is the owner's open decision.
- A stopped run (needs you) is answered on Runs: the window has a button per option (a field for a
  fact or a smaller step), the terminal app takes f / u / s / x (Enter = suggested). Starting a run
  is still `harness run` in a terminal.
- In the terminal app a topic offer's `n` / `p` / `c` is typed, then Enter (a bare key is not taken
  yet; left as is until topics pass their benchmark).
- With no desktop folder dialog (no xdg portal) "Open folder…" asks for the path in a box;
  "Type a folder path…" in the Open folder menu does the same.
- Importing the last check's output is not built; topics hold your messages, replies and files.
- Topic management (move, remove, split, merge, rename) is by command only; no menus yet.
- Not benchmarked: whether topics beat one long thread is untested; do not merge on feel.
- The wall between chats needs `[sandbox] enabled = true`; with it off only the Read tool is stopped.
- Moving or removing a message edits the topic files, not what a running session already read.
- Built and tested on Linux; macOS paths and the sandbox are untried here.
