# Make the harness company-specific

Give this, with N retros (the `retro.md` outputs) and repo access, to an assistant working on the branched harness.

---

You have N retros from our engineers. Propose the smallest set of changes that would have prevented the failures or saved cost. Every change cites the retro ids behind it. A change backed by one retro is marked "weak".

Propose, in these groups:

1. **Rules file template.** Facts the repo cannot show, that appear in two or more retros. One line each. Drop anything the code or tests already say.
2. **Job flows** (`prompts/flows/*.md`). Edits to the prompt a flow sends: a missing fact to ask for, a placeholder to add, a sentence to cut. Show old and new text.
3. **Routing defaults.** For each job and domain: small, medium, large or local by default, and when to move up. Base it on outcomes by size in the records. If the records do not separate the sizes, keep the cheaper one and say so.
4. **Checks (gates).** Which command must pass and who must have written it. Name any case where only an assistant-written check existed.
5. **Delete.** Flows, rules, gates or prompt text that no retro touched and no record used.

Rules:
- No change without evidence. No new feature, tool or phase.
- Prefer a repo artifact (spec file, runnable check, reference) over more prompt text.
- Use small, medium, large, local. No model names.
- Keep everything inside the company; do not call outside services.

Output: a list of changes as `group | change | evidence ids | strength | expected effect`, then the delete list, then one line on what to measure next.
