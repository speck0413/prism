# Record: one real interaction

Fill in after the work, in a few minutes. One file or one JSONL line per interaction. Remove secrets and personal data first.

```
id:
date:
prompt (as typed, unedited):

job: start new | change existing | fix bug | tests-verification | review | refactor-port | pair | before an expensive run
domain: software | firmware | RTL | verification | scripts
model size: small | medium | large | local
effort: low | medium | high
tool: harness | plain Claude Code | other: ____
outcome: worked | partly | failed | wrong-but-looked-right

how it was checked (command, review, simulation, not checked):
who wrote that check (me / someone else / the assistant):
cost (if known):
minutes (mine, total):
what went wrong or right, in my words:
what I had to tell it that the repo did not say:
```

`wrong-but-looked-right` means it passed what you ran, and you later found it was wrong.

## JSONL

One line per record, no line breaks inside:

```
{"id":"r-0001","date":"YYYY-MM-DD","prompt":"...","job":"fix-bug","domain":"rtl","size":"small","effort":"low","tool":"harness","outcome":"partly","check":"sim regression","check_author":"other","cost":0.12,"minutes":25,"notes":"...","missing_facts":"..."}
```

- `job`: start-new, change, fix-bug, tests, review, refactor-port, pair, pre-run.
- `domain`: software, firmware, rtl, verification, scripts.
- `size`: small, medium, large, local. `effort`: low, medium, high.
- `outcome`: worked, partly, failed, wrong-looked-right.
- `check_author`: me, other, assistant, none.
- `cost` and `minutes`: numbers or null.

Count with any JSON tool, for example by job, size and outcome.
