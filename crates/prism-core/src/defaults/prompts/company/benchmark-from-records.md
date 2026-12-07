# Benchmark from records

Give this, with the recurring retro cases and repo access, to an assistant. A person finishes and signs off the checks.

---

Turn each recurring case into one private benchmark task.

For each task write:

1. **Spec.** The request as the engineer would phrase it, from the record's prompt. Keep their wording and their gaps. Add repo facts only if the engineer had them.
2. **Start state.** The commit or snapshot the task starts from.
3. **Independent check.** A command whose exit code is the verdict, written by a person, not by the assistant under test and not visible to it. It must fail before the change and pass after a correct one. Show both runs. If it cannot be shown, the task is not ready.
4. **Trusted reference** (testbench and verification tasks). A known-good design or model, and a known-bad variant the testbench must catch. Show the testbench passes the good one and fails the bad one.
5. **Silent failures.** If the real failure was wrong-but-looked-right, the check must catch that variant, not only the visible symptom.

Run plan:
- Arms: each model size (small, medium, large, local) crossed with effort (low, medium, high) as the company can afford. Same repo, same prompt, same tools.
- n of at least 3 per arm per task.
- Score per run: pass on the independent check; cost; engineer minutes spent reviewing or fixing.
- Report: pass rate, cost per correct run, and minutes, per domain and per model size.

Reporting rules:
- If every arm passes every run, the task does not separate sizes. Say that. It is not a finding.
- Do not claim a difference on n of 3 unless it is large and consistent. Say "weak" otherwise.
- Report failed runs and checks that were fixed after seeing results.

Output: the task list with the files for each, the check runs that prove them, and the run table.
