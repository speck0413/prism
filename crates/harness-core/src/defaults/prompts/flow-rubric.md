# Flow rubric

How to pick a task's workflow tier, its review, and whether it is a UI task. Edit this file: the planner loads it with `harness ctx load rubric:flow`. Every threshold below is a placeholder, **to be tuned by the flow-ladder benchmark**.

## Tier (`--workflow`)

- **quick**: a single behaviour, few files (about 3 or fewer), no persistent data, no security surface. One agent writes the change and an end-to-end test; no red team. (to be tuned by the flow-ladder benchmark)
- **standard**: several behaviours or files, persistent data, or UI interactions. A failing end-to-end test first, then the change, in one session. The default when unsure. (to be tuned by the flow-ladder benchmark)
- **full**: security, payments, data loss risk, concurrency, or a core shared module. Red, green, a red team after each task, and a human approval. (to be tuned by the flow-ladder benchmark)

Prefer fewer, larger tasks: split only where the behaviours can be shown to a user separately.

## UI (`--ui`)

Add `--ui` when the task changes anything a user sees or touches: a screen, a control, wording, layout, a theme. Those tasks get the UI card in their prompt and the ui style check as a gate. A UI task is at least standard.

## Review (`--review`, `--review-group`, `--milestone`; `review_group` in the task file)

Review is a judgement call. It need not run per task: it can cover a group of tasks or a whole milestone. Tasks sharing a `--review-group` are reviewed together once all are done; without one, the milestone is the group.

- **none**: pure refactors, docs, throwaway scripts, a task already covered by a later group's review. (to be tuned by the benchmark)
- **light**: the default. One red-team pass over the group's combined diff; no screenshots unless the group is UI. Use it for groups of about 2 to 5 tasks. (to be tuned by the benchmark)
- **full**: a hard try-to-break-it pass; for UI work also desktop (1440) and phone (390) screenshots judged against the guide's rule ids. Use it for the milestone that finishes a user-facing feature, or anything in the full tier. (to be tuned by the benchmark)

Group tasks that touch the same files or the same user story; keep a group to about 5 tasks or fewer so the diff stays readable. (to be tuned by the benchmark)
