# Company prompts

Small prompts and templates for growing a branched harness into your company's own tool. Everything runs on your machines and your model endpoint. No record, retro or benchmark leaves the company.

## The loop

1. **Collect.** Engineers log real interactions with `record.md` (prompt as typed, outcome, how it was checked). One JSONL line each.
2. **Retro each.** Give a record, plus repo access, to an assistant with `retro.md`. Output: a better prompt, 1-2 rules-file lines, a model-size verdict, a benchmark flag.
3. **Update.** Give N retros to `make-company-specific.md`. It proposes minimal edits to the rules file, the job flows, routing defaults and checks. A lead reviews and merges.
4. **Benchmark.** Turn recurring cases into private tasks with `benchmark-from-records.md`. Each has an independent check written by a person.
5. **Re-measure by model size.** Run small, medium, large and local on the benchmark. Change a routing default only on this evidence, then go back to step 1.

## Files

- `record.md` - log one interaction; JSONL schema.
- `retro.md` - diagnose one or more records.
- `make-company-specific.md` - turn retros into changes.
- `benchmark-from-records.md` - turn recurring cases into a benchmark.
- `flows-starter/` - one starter flow per job; copy to `prompts/flows/` and edit.

## Privacy

- Records, retros and the benchmark live in the company repo or an internal share. Do not paste them into outside services.
- Use only the company's approved model endpoint, or a local model, for retros and benchmark work.
- Records may hold proprietary code and prompts. Give them the same access rules as the code.
- Strip secrets and personal data before logging. The record has a field for "removed".

## Rules of thumb

- Fix missing facts first (spec, runnable check, trusted reference in the repo). That beats any prompt change.
- Every added line must earn its place. Delete flows, rules and gates that nobody uses.
- Do not call a result a finding if every arm passes everything.
