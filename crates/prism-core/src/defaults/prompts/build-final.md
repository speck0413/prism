Run the project's whole check (`sh prism-check.sh`): every test that existed before and every new test must pass. Then try each of these checks as a tester would (its command line, its calls or its screens); where a command is not allowed to you, the project's tests are the proof. Fix whatever fails, and change nothing else:
{{checks}}
No acceptance test may stay skipped. Change no test files. If an acceptance test is still skipped, report the card with SIGNAL: blocked and say which test needs attention. Leave optional packages the change does not need alone.
