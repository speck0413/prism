# Retro prompt

Give this, with one or more records and repo access, to an assistant.

---

Below are records of real engineer interactions with an AI coding assistant. For each one, read the repo and find out why it worked or failed. Use only what the record and the repo show; say "unknown" where you cannot tell.

Check these known causes:
- Facts the task needed that are not in the repo (a spec, a unit, a unwritten convention, a tool flag).
- A vague request with no spec or no stated "done".
- The same mistake in several places, with only one pinned by a test.
- A check the assistant wrote itself, so it could not fail.
- Tests that were never run, or run in the wrong place.
- Model size too small for the job, or too large for it.
- Effort too low or too high.
- Logs pasted into the prompt instead of a file path.
- A long, noisy session that should have been restarted.

For each record, answer:

1. **Cause.** One or two causes from the list, with the evidence (file, line or quote).
2. **Better prompt.** The prompt to type next time, with the missing facts filled in. Plain paragraph, not a form.
3. **Rules-file lines.** One or two lines of facts the repo cannot show. Do not write what the code, tests or README already say. If none, say "none".
4. **Model size.** Would a different size (small, medium, large, local) have been cheaper or safer, and why. Say if the evidence is too thin.
5. **Benchmark.** Yes or no: should this become a benchmark task? Yes only if the case recurs or the failure was silent.

Output, per record, exactly:

```
id:
cause:
better_prompt:
rules_lines:
size_verdict:
benchmark: yes|no (reason)
```

Do not change any files.
