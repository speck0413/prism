# Flow rubric

How to pick a task's workflow tier, its review, its model, and whether it is a UI task. Edit this file: the planner loads it with `harness ctx load rubric:flow`. Every threshold below is a placeholder, **to be tuned by the flow-ladder benchmark**.

## Tier (`--workflow`)

- **quick**: a single behaviour, few files (about 3 or fewer), no persistent data, no security surface. One agent writes the change and an end-to-end test; no red team. (to be tuned by the flow-ladder benchmark)
- **standard**: several behaviours or files, persistent data, or UI interactions. A failing end-to-end test first, then the change, in one session. The default when unsure. (to be tuned by the flow-ladder benchmark)
- **full**: security, payments, data loss risk, concurrency, or a core shared module. Red, green, a red team after each task, and a human approval. (to be tuned by the flow-ladder benchmark)

Prefer fewer, larger tasks: split only where the behaviours can be shown to a user separately.

## Model (`--model`)

Set each task's model family: the implementer roles start on it, and a failed attempt moves the task one rung up, so start low. Review roles run on the higher of it and a sonnet-class model. This section is **to be tuned by the flow-ladder benchmark**.

- **haiku**: any task with an executable check (a test or command that judges it), however many files and UI or not. Ladder evidence: 38/38 hidden checks at $0.023 a pass, against Sonnet's 37/37 at $0.119. A failure moves the task up on its own. One finding or behaviour per task: split a bundle into one task each.
- **sonnet**: a task with no executable check, unclear requirements, or diagnosis; also planning and review.
- **opus**: only for review of high-risk groups, or after an escalation; do not start an implementation on it. (to be tuned by the flow-ladder benchmark)
- **Floor audit**: a task whose implementer runs on the cheapest family is reviewed at least `light` (`[auto] floor_min_review`), even if you said `--review none`; the harness raises it and notes it in the task's thread. (to be tuned by the benchmark)

## Scope (`--tools`, `--skills`, `--mcp`; `tools:`, `skills:`, `mcp:` in the task file)

Give each task the least it needs (least privilege): every tool, skill and server costs tokens on every call, and an unneeded one is a way to go wrong. Set them only when you know; leave a flag out when unsure, and the task gets its role's own set. This section is **to be tuned by the benchmark**.

- **`--tools`**: the fewest tools the task needs, e.g. `Read,Edit` for a small edit. The call gets the role's tools that the task also lists, never more than the role's. A list that shares nothing with the role's tools is an error. A task that has to run commands needs `Bash`. (to be tuned by the benchmark)
- **`--skills`**: only skills whose rules the task must follow. They are put in the prompt, so each one costs its full text on every call; list none you would not hand a new colleague for this task. (to be tuned by the benchmark)
- **`--mcp`**: only servers the task must call. They are attached from the first turn, so no restart turn is paid. (to be tuned by the benchmark)
- A task whose agent loads skills or servers you did not list is logged, and `harness advise` says you under-scoped it. List what it will need next time. (to be tuned by the benchmark)

## UI (`--ui`)

Add `--ui` when the task changes anything a user sees or touches: a screen, a control, wording, layout, a theme. Those tasks get the UI card in their prompt and the ui style check as a gate. A UI task is at least standard.

**UI project kickoff.** When `[design] ui` in `.harness/harness.toml` is `web`, `web-react` or `egui` (`harness init` records it; the owner may change it), the first milestone starts with a task titled "Apply the house style", added with `--ui --workflow standard`. Acceptance lines: (1) the kit assets are in place, from `harness design kit <dir>` (tokens.css, base.css and shell.html for web, plus tokens.ts for React with MUI; theme.rs for egui); (2) the app frame follows the shell (tab row, ribbon, sidebar, tabbed main, bottom panel, status bar); (3) `harness ui-check` passes. Every other UI task comes after it. Every `--ui` task is told about `design:usability`; the agent loads it when the task touches navigation, settings, keyboard, errors or empty states.

## Review (`--review`, `--review-group`, `--milestone`; `review_group` in the task file)

Review is a judgement call. It need not run per task: it can cover a group of tasks or a whole milestone. Tasks sharing a `--review-group` are reviewed together once all are done; without one, the milestone is the group.

- **none**: pure refactors, docs, throwaway scripts, a task already covered by a later group's review. (to be tuned by the benchmark)
- **light**: the default. One red-team pass over the group's combined diff; no screenshots unless the group is UI. Use it for groups of about 2 to 5 tasks. (to be tuned by the benchmark)
- **full**: a hard try-to-break-it pass; for UI work also desktop (1440) and phone (390) screenshots judged against the guide's rule ids. Use it for the milestone that finishes a user-facing feature, or anything in the full tier. (to be tuned by the benchmark)

Group tasks that touch the same files or the same user story; keep a group to about 5 tasks or fewer so the diff stays readable. (to be tuned by the benchmark)
