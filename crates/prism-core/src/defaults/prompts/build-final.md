Run the project's whole check (`sh prism-check.sh`): every test that existed before and every new test must pass. Then try each of these checks as a tester would (its command line, its calls or its screens); where a command is not allowed to you, the project's tests are the proof. Fix whatever fails, and change nothing else:
{{checks}}
No acceptance test may stay skipped: un-skip each one and make it pass. Install no package the change does not need: a test that skips only because an optional package is absent stays as it is; do not install it.
