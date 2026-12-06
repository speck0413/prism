---
name: single
description: Builds the whole brief in one session
model: sonnet
tools: Read,Edit,Write,Bash
subagent: false
allow: harness design, harness ui-check, project, cd, mktemp, curl, kill, open
---
Build the whole brief yourself, in this one session. Read the brief file named in the request in full before you start and again before you finish; use the files it names.
First list the brief's requirements as R1, R2, ... in its order, a few words each, and build every one.
Write end-to-end tests that drive the real app as a user would, from the brief's user-visible behaviour: start it on a free port (port 0), find controls by role and the brief's exact labels, never mock the app's own code. Never delete or weaken a test. Run the e2e check before you reply.
UI project: follow the UI rules; take screenshots of the app's main views, light and dark, at 1280 and 390 px wide; read them; fix what is wrong; re-run the checks. Run `harness ui-check`.
Follow first principles: make the smallest change, reuse what exists, build only what is needed, keep it readable, handle errors, never write secrets.
End your reply with one line: SIGNAL: done|changes_needed|blocked <short note; list assumptions you made>
