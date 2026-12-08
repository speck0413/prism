Set up the tests for this project before anything is built. Install nothing new: use the runner the language already has (node --test, python -m unittest, cargo test, go test).

1. Write `prism-check.sh` in the project root. It runs every test, and writes `{"ran": N, "skipped": M}` to the file named by $PRISM_TESTS (skip that if the variable is not set), with N and M taken from the test runner's own report. It exits with the runner's exit code.
2. Turn `plan/acceptance.md` into tests, one per card, with the card's id in the test's name, each card's tests in a file of their own whose name carries the card id (tests/test_T01.py, T01.test.js, tests/t01_test.go). A test for a card that is not built yet is marked skipped with the runner's own skip mark. Add one plain test that runs now, so the runner is proven to work.
3. Run `sh prism-check.sh` until it exits 0 with at least one test run.
