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
`harness` alone opens the terminal app; `harness-gui` is the desktop window;
`packaging/macos/build-app.sh` makes Harness.app (unsigned: right-click, Open).
Claude Code (`claude`) must be installed and signed in.

## Chat with topics
Topics live in the line-mode chat: `harness chat` (add `--watch` to reload edited files).
The terminal app and the desktop window do not have the topic selector yet; they chat as before.
- On by default. Turn off: `.harness/harness.toml`, `[topics]`, `enabled = false`.
- Type normally. When a message starts a different subject and the chat is big, one line shows the
  cost and asks: `Enter = carry on | n = new topic | p = bring topics of other chats`. When a
  message belongs to an earlier topic: `Enter = go there | c = carry on here | n | p`.
- `/topic` choose the topic (Auto or one topic), `/topics` list with briefs, `/topics help` all the
  advanced commands (move, remove, split, merge, rename, import), `/back`, `/new-topic`,
  `/import-topic` (let the agent search another chat's topics).
- Each topic is a plain file under `.harness/chats/<chat>/topics/`; the agent greps them when you say
  `@...` or "we discussed ...". A new chat knows nothing of other chats.

## Other things worth trying
- Backends: `backend = "pi"` or a `[models.<name>]` entry with `base_url` for a local model such as
  Qwen (see docs/DESIGN.md, "Named models and mixed backends"); Claude Code against a compatible
  server with `backend = "claude"` plus `base_url`.
- Runs: `harness run "your words"`. A failed check steps up a size by itself; `[escalate] auto =
  false` stops after two failures and shows options instead.
- Safety: the sandbox (`sandbox-exec` on macOS) wraps commands; `harness doctor` says whether it
  can start. `harness clean` removes temp files a stopped run left; `harness doctor` warns about big
  temp folders.
- Classifier: the topic detector is deterministic (paths, words, idle gap, size). An optional small-model
  judge and brief command can be set under `[topics]`; no benchmark result is wired in yet.

## Known limits
- Topics are not yet in the terminal app or the desktop window (line chat only).
- Not benchmarked: whether topics beat one long thread is untested; do not merge on feel.
- "This chat only" is what the agent is told; it can read all of `.harness/chats/`.
- Moving or removing a message edits the topic files, not what a running session already read.
- Built and tested on Linux; macOS paths and the sandbox are untried here. The Windows build was
  not checked for this branch.
