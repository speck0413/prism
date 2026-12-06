//! The run-scope flow (`single`) against a fake `claude` script.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const FAKE: &str = r#"#!/bin/sh
D="$HARNESS_TEST_DIR"
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
if [ -n "$HARNESS_PROBE" ]; then
  echo '{"type":"system","subtype":"init","session_id":"probe","model":"m","tools":["Task"],"agents":["Explore","general-purpose","Plan","statusline-setup"],"mcp_servers":[]}'
  exit 0
fi
n=$(( $(cat "$D/n" 2>/dev/null || echo 0) + 1 ))
echo $n > "$D/n"
prompt=$(cat); printf '%s' "$prompt" > "$D/stdin.$n"
printf '%s\0' "$@" > "$D/argv.$n"
sid="sess-$n"
[ -f "$D/hook.$n" ] && sh "$D/hook.$n"
text=$(cat "$D/reply.$n" 2>/dev/null || echo "SIGNAL: done ok")
echo '{"type":"system","subtype":"init","session_id":"'$sid'","model":"fake","tools":[],"mcp_servers":[]}'
[ -f "$D/pre.$n" ] && cat "$D/pre.$n"
printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$text"'"}],"usage":{}}}'
echo '{"type":"result","session_id":"'$sid'","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.01,"usage":{"input_tokens":10,"output_tokens":5},"result":"x"}'
"#;

const CATALOGUE: &str = r#"{
 "anthropic": {"models": {
  "claude-haiku-9-1": {"name": "H1", "release_date": "2026-10-01", "limit": {"context": 200000, "output": 8000},
     "cost": {"input": 1.0, "output": 5.0, "cache_read": 0.1, "cache_write": 1.25}},
  "claude-sonnet-9-1": {"name": "S1", "release_date": "2026-10-02", "limit": {"context": 1000000, "output": 64000},
     "cost": {"input": 3.0, "output": 15.0, "cache_read": 0.3, "cache_write": 3.75}},
  "claude-opus-9-1": {"name": "O1", "release_date": "2026-10-03", "limit": {"context": 200000, "output": 32000},
     "cost": {"input": 15.0, "output": 75.0, "cache_read": 1.5, "cache_write": 18.75}}}}
}"#;

struct Env {
    dir: tempfile::TempDir,
}

impl Env {
    /// An initialised workspace whose claude is the fake and whose e2e check is `e2e`.
    fn new(e2e: &str) -> Self {
        static TRUST: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let trust = TRUST.get_or_init(|| tempfile::tempdir().unwrap());
        std::env::set_var("HARNESS_TRUST_DIR", trust.path());
        let env = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        let fake = env.path("fake");
        std::fs::write(&fake, FAKE).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(env.path("t")).unwrap();
        std::fs::write(env.path("catalogue.json"), CATALOGUE).unwrap();
        let fp = env.path("cache/harness");
        std::fs::create_dir_all(&fp).unwrap();
        std::fs::write(
            fp.join("cli-fingerprints.jsonl"),
            "{\"label\":\"Claude Code\",\"cli_version\":\"9.9.9\",\"model\":\"seed\",\"input_total\":1,\"ts\":\"t\"}\n",
        )
        .unwrap();
        env.ok(&["init"]);
        let cfg = env.workspace().join(".harness/harness.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        let text = text
            .replace("npx playwright test --list", "true")
            .replace("npx playwright test", e2e)
            .replacen("model = \"auto\"", "model = \"sonnet\"", 1)
            // About the run, not the sandbox: a host without bubblewrap must not refuse the gates.
            .replace("fail_if_unavailable = true ", "fail_if_unavailable = false");
        std::fs::write(&cfg, text).unwrap();
        let planner = env.workspace().join(".harness/agents/planner.md");
        let text = std::fs::read_to_string(&planner).unwrap();
        std::fs::write(&planner, text.replacen("model: auto", "model: sonnet", 1)).unwrap();
        env
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn workspace(&self) -> PathBuf {
        let ws = self.path("ws");
        std::fs::create_dir_all(&ws).unwrap();
        ws
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_harness"));
        cmd.args(args)
            .current_dir(self.workspace())
            .env("HARNESS_CLAUDE_BIN", self.path("fake"))
            .env("HARNESS_TEST_DIR", self.path("t"))
            .env("HARNESS_TEST_BIN", env!("CARGO_BIN_EXE_harness"))
            .env("HARNESS_STATE_DIR", self.path("state"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .env("HARNESS_CLAUDE_VERSIONS", self.path("versions"))
            .env(
                "HARNESS_CATALOGUE_URL",
                format!("file://{}", self.path("catalogue.json").display()),
            );
        cmd
    }

    fn harness(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.harness(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn write(&self, rel: &str, text: &str) {
        let p = self.workspace().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn hook(&self, n: u32, script: &str) {
        std::fs::write(self.path(&format!("t/hook.{n}")), script).unwrap();
    }

    fn calls(&self) -> usize {
        std::fs::read_to_string(self.path("t/n")).map_or(0, |n| n.trim().parse().unwrap())
    }

    fn call(&self, n: u32) -> Vec<String> {
        let raw = std::fs::read_to_string(self.path(&format!("t/argv.{n}"))).unwrap();
        let mut parts: Vec<String> = raw.split('\0').map(String::from).collect();
        parts.pop();
        parts
    }

    fn stdin(&self, n: u32) -> String {
        std::fs::read_to_string(self.path(&format!("t/stdin.{n}"))).unwrap()
    }

    fn state(&self, id: &str) -> String {
        self.ok(&["task", "list"])
            .lines()
            .find(|l| l.starts_with(id))
            .and_then(|l| l.split('\t').nth(1))
            .unwrap_or("missing")
            .to_string()
    }

    fn thread(&self, id: &str) -> String {
        std::fs::read_to_string(
            self.workspace()
                .join(format!(".harness/tasks/{id}.thread.jsonl")),
        )
        .unwrap_or_default()
    }

    /// One task of `flow` with a brief on file.
    fn run_ready(&self, flow: &str) {
        self.write(
            ".harness/brief.md",
            "BRIEF-MARKER: a counter page with a button labelled Add.\n",
        );
        self.ok(&[
            "task",
            "add",
            "Counter page",
            "--workflow",
            flow,
            "--body",
            "R1 and R2",
        ]);
        self.ok(&["task", "add", "Styling", "--workflow", flow, "--ui"]);
    }
}

fn flag<'a>(argv: &'a [String], f: &str) -> &'a str {
    &argv[argv
        .iter()
        .position(|a| a == f)
        .unwrap_or_else(|| panic!("no {f}"))
        + 1]
}

/// The values after `flag` up to the next `--` flag.
fn values<'a>(argv: &'a [String], f: &str) -> Vec<&'a str> {
    let i = argv
        .iter()
        .position(|a| a == f)
        .unwrap_or_else(|| panic!("no {f}"));
    argv[i + 1..]
        .iter()
        .take_while(|a| !a.starts_with("--"))
        .map(String::as_str)
        .collect()
}

fn golden(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/golden/{name}.txt"));
    if std::env::var_os("GOLDEN_UPDATE").is_some() {
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("no golden {name}"));
    assert_eq!(actual, want, "golden {name} changed");
}

#[test]
fn single_has_no_subagents_and_its_shell_is_its_own() {
    let env = Env::new("test -f built");
    env.write(".harness/brief.md", "BRIEF-MARKER\n");
    env.ok(&["task", "add", "All of it", "--workflow", "single"]);
    env.hook(1, "touch built");
    env.ok(&["flow", "run", "--all"]);
    let argv = env.call(1);
    assert_eq!(flag(&argv, "--tools"), "Read,Edit,Write,Bash");
    assert!(!argv.contains(&"--agents".to_string()));
    assert_eq!(env.state("0001"), "done");
}

#[test]
fn single_plans_without_a_planner_and_keep_the_request_as_the_brief() {
    {
        let flow = "single";
        let env = Env::new("true");
        let out = env.ok(&[
            "plan",
            "Build a counter page. Button labelled Add.",
            "--flow",
            flow,
        ]);
        assert!(out.contains("Build a counter page"), "{out}");
        assert_eq!(env.calls(), 0, "no planner call");
        let req = env.workspace().join(".harness/brief.md");
        assert!(std::fs::read_to_string(req)
            .unwrap()
            .contains("Button labelled Add."));
        let task = env.ok(&["task", "show", "1"]);
        assert!(task.contains(&format!("workflow: {flow}")), "{task}");
        env.hook(1, "");
        env.ok(&["flow", "run", "--all"]);
        let p = env.stdin(1);
        assert!(p.contains("Brief file: .harness/brief.md"), "{p}");
        assert!(
            p.contains("Build a counter page. Button labelled Add."),
            "{p}"
        );
    }
}

#[test]
fn a_failing_final_check_resumes_the_session_with_the_failure_then_passes() {
    {
        let flow = "single";
        let env = Env::new("test -f built || { echo boom-output; exit 3; }");
        env.run_ready(flow);
        env.hook(2, "touch built");
        env.ok(&["flow", "run", "--all"]);
        assert_eq!(env.calls(), 2, "{flow}");
        let again = env.call(2);
        assert_eq!(flag(&again, "--resume"), "sess-1", "{flow}");
        let p = env.stdin(2);
        assert!(p.contains("exited 3") && p.contains("boom-output"), "{p}");
        assert!(p.contains("Round 2 of 3"), "{p}");
        assert!(
            !p.contains("BRIEF-MARKER"),
            "the session already holds the brief"
        );
        assert_eq!(env.state("0001"), "done", "{flow}");
        assert_eq!(env.state("0002"), "done", "{flow}");
    }
}

#[test]
fn the_round_cap_stops_the_run_and_blocks_every_task() {
    let env = Env::new("false");
    env.run_ready("single");
    let out = env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.calls(), 3, "{out}");
    assert_eq!(env.state("0001"), "blocked");
    assert_eq!(env.state("0002"), "blocked");
    assert!(out.contains("blocked"), "{out}");
}

#[test]
fn tests_the_session_wrote_in_the_run_stay_editable_by_it() {
    let env = Env::new("test -f built || { echo boom-output; exit 3; }");
    env.run_ready("single");
    env.hook(1, "mkdir -p e2e && echo wrong-selector > e2e/a.spec.ts");
    env.hook(2, "echo fixed > e2e/a.spec.ts; touch built");
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(
        env.calls(),
        2,
        "the fix of its own test must not cost a round"
    );
    assert_eq!(env.state("0001"), "done");
    assert!(!env.stdin(2).contains("e2e/a.spec.ts"), "{}", env.stdin(2));
}

#[test]
fn tests_that_existed_before_the_run_stay_frozen_with_a_message_that_says_so() {
    let env = Env::new("test -f built || { echo boom-output; exit 3; }");
    env.write("e2e/old.spec.ts", "orig\n");
    env.run_ready("single");
    env.hook(1, "echo weakened > e2e/old.spec.ts; touch built");
    env.hook(2, "echo orig > e2e/old.spec.ts; touch built");
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.calls(), 2);
    let p = env.stdin(2);
    assert!(p.contains("e2e/old.spec.ts"), "{p}");
    assert!(p.contains("existed before this run"), "{p}");
    assert!(!p.contains("red step"), "{p}");
    assert_eq!(env.state("0001"), "done");
}

#[test]
fn no_dispatch_uses_a_model_above_the_ceiling_unless_it_is_raised() {
    let env = Env::new("test -f built");
    env.run_ready("single");
    let f = env.workspace().join(".harness/agents/single.md");
    let text = std::fs::read_to_string(&f).unwrap();
    std::fs::write(&f, text.replacen("model: sonnet", "model: opus", 1)).unwrap();
    env.hook(1, "touch built");
    env.ok(&["flow", "run", "--all"]);
    let argv = env.call(1);
    assert_eq!(flag(&argv, "--model"), "claude-sonnet-9-1");
    assert!(!argv.iter().any(|a| a.contains("opus")), "{argv:?}");
    // Raised on purpose, opus runs.
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replace("ceiling = \"sonnet\"", "ceiling = \"opus\""),
    )
    .unwrap();
    env.ok(&["task", "add", "More", "--workflow", "single"]);
    std::fs::remove_file(env.workspace().join("built")).unwrap();
    env.hook(2, "touch built");
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(flag(&env.call(2), "--model"), "claude-opus-9-1");
}

#[test]
fn an_escalation_at_the_ceiling_is_refused_and_recorded_for_the_owner() {
    let env = Env::new("false");
    let wf = env.workspace().join(".harness/workflows/quick.toml");
    let w = std::fs::read_to_string(&wf).unwrap();
    std::fs::write(&wf, w.replace("max_attempts = 3", "max_attempts = 4")).ok();
    env.ok(&[
        "task",
        "add",
        "T",
        "--workflow",
        "quick",
        "--model",
        "sonnet",
    ]);
    env.ok(&["flow", "run", "1"]);
    for n in 1..=env.calls() as u32 {
        assert!(!env.call(n).iter().any(|a| a.contains("opus")), "call {n}");
    }
    assert!(
        env.thread("0001")
            .contains("escalation from sonnet refused"),
        "{}",
        env.thread("0001")
    );
}

#[test]
fn golden_run_prompts() {
    let env = Env::new("test -f built || { echo boom-output; exit 3; }");
    env.run_ready("single");
    env.hook(2, "touch built");
    env.ok(&["flow", "run", "--all"]);
    let text = format!(
        "== round 1\n{}\n== round 2\n{}\n",
        env.stdin(1),
        env.stdin(2)
    );
    golden("run-scope-prompts", &text);
}

#[test]
fn the_prompt_mode_picks_the_system_prompt_flags_and_keeps_the_isolation() {
    {
        let (flow, role) = ("single", "Build the whole brief yourself");
        // Own (the default): the harness prompt and the role's minimal tools.
        let env = Env::new("test -f built");
        env.write(".harness/brief.md", "BRIEF-MARKER\n");
        env.ok(&["task", "add", "All of it", "--workflow", flow]);
        env.hook(1, "touch built");
        env.ok(&["flow", "run", "--all"]);
        let own = env.call(1);
        assert!(own.contains(&"--system-prompt".to_string()), "{flow}");
        assert!(
            !own.contains(&"--append-system-prompt".to_string()),
            "{flow}"
        );
        assert!(own.contains(&"--tools".to_string()), "{flow}");

        // Claude Code's own prompt: no --system-prompt, the role appended, default tools.
        let env = Env::new("test -f built");
        let cfg = env.workspace().join(".harness/harness.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        std::fs::write(
            &cfg,
            text.replace("mode = \"own\"", "mode = \"claude-code\""),
        )
        .unwrap();
        env.write(".harness/brief.md", "BRIEF-MARKER\n");
        env.ok(&["task", "add", "All of it", "--workflow", flow]);
        env.hook(1, "touch built");
        env.ok(&["flow", "run", "--all"]);
        let cc = env.call(1);
        assert!(!cc.contains(&"--system-prompt".to_string()), "{flow}");
        assert!(flag(&cc, "--append-system-prompt").contains(role), "{flow}");
        assert!(
            !cc.contains(&"--tools".to_string()),
            "{flow}: default tools"
        );
        // Isolation, sandbox settings, the deny list and the hook stay.
        assert_eq!(flag(&cc, "--setting-sources"), "");
        assert!(cc.contains(&"--strict-mcp-config".to_string()));
        assert!(cc.contains(&"--disable-slash-commands".to_string()));
        let denied = values(&cc, "--disallowedTools");
        assert!(
            denied.contains(&"Edit(.harness/harness.toml)"),
            "{denied:?}"
        );
        assert!(denied.contains(&"Bash(sudo:*)"), "{denied:?}");
        // The role is not repeated in the user prompt; the brief is.
        let p = env.stdin(1);
        assert!(
            !p.contains(role) && p.contains("BRIEF-MARKER"),
            "{flow}: {p}"
        );
    }
}

#[test]
fn with_the_gates_off_the_session_runs_once_and_no_check_judges_it() {
    let env = Env::new("false"); // a check that would always fail
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    let off = text.replace(
        "enabled = true                   # false: the session",
        "enabled = false                  # false: the session",
    );
    assert_ne!(off, text);
    std::fs::write(&cfg, off).unwrap();
    env.write(".harness/brief.md", "BRIEF-MARKER\n");
    env.ok(&["task", "add", "All of it", "--workflow", "single"]);
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.calls(), 1);
    assert_eq!(env.state("0001"), "done");
    assert_eq!(flag(&env.call(1), "--tools"), "Read,Edit,Write,Bash");
    assert!(
        !env.stdin(1).contains("the harness runs `"),
        "{}",
        env.stdin(1)
    );
}

#[test]
fn every_owned_call_installs_the_compaction_repin_hook() {
    let env = Env::new("test -f built");
    env.write(".harness/brief.md", "BRIEF-MARKER\n");
    env.ok(&["task", "add", "All of it", "--workflow", "single"]);
    env.hook(1, "touch built");
    env.ok(&["flow", "run", "--all"]);
    let settings: serde_json::Value =
        serde_json::from_str(flag(&env.call(1), "--settings")).unwrap();
    let start = &settings["hooks"]["SessionStart"][0];
    assert_eq!(start["matcher"], "compact");
    assert_eq!(start["hooks"][0]["type"], "command");
    assert!(start["hooks"][0]["command"]
        .as_str()
        .unwrap()
        .ends_with("harness' hook repin"));
}

#[test]
fn the_repin_hook_adds_the_brief_path_from_an_editable_template() {
    let env = Env::new("true");
    let run = |env: &Env| {
        let out = Command::new(env!("CARGO_BIN_EXE_harness"))
            .args(["hook", "repin"])
            .current_dir(env.workspace())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(run(&env), "", "no brief, nothing to re-pin");
    env.write(".harness/brief.md", "BRIEF-MARKER\n");
    let v: serde_json::Value = serde_json::from_str(&run(&env)).unwrap();
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "SessionStart");
    let text = v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(
        text.contains(".harness/brief.md") && text.contains("requirement IDs"),
        "{text}"
    );
    env.write(".harness/prompts/repin.md", "AGAIN {{brief_path}}\n");
    let v: serde_json::Value = serde_json::from_str(&run(&env)).unwrap();
    assert_eq!(
        v["hookSpecificOutput"]["additionalContext"],
        "AGAIN .harness/brief.md"
    );
}

#[test]
fn each_dispatch_records_the_compaction_window_it_ran_with_and_where_it_came_from() {
    let env = Env::new("test -f built");
    env.write(".harness/brief.md", "BRIEF-MARKER\n");
    env.ok(&["task", "add", "All of it", "--workflow", "single"]);
    env.hook(1, "touch built");
    env.ok(&["flow", "run", "--all"]);
    let d =
        std::fs::read_to_string(env.workspace().join(".harness/runs/dispatches.jsonl")).unwrap();
    let rec: serde_json::Value = serde_json::from_str(d.lines().next().unwrap()).unwrap();
    // The default is off: no window asked, the CLI's own.
    assert!(rec["compaction_window"].is_null(), "{rec}");
    assert!(
        rec["compaction_source"].as_str().unwrap().contains("off"),
        "{rec}"
    );
    eprintln!(
        "COMPACTION {} {}",
        rec["compaction_window"], rec["compaction_source"]
    );
}

/// Poll until `f` is true, or panic after 15 s.
fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !f() {
        assert!(
            std::time::Instant::now() < end,
            "timed out waiting for {what}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn a_second_run_in_the_workspace_fails_at_once_naming_the_first_ones_pid() {
    let env = Env::new("test -f built");
    env.run_ready("single");
    env.hook(1, "touch started; sleep 2; touch built");
    let mut first = env
        .command(&["flow", "run", "--all"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("the first run's session", || {
        env.workspace().join("started").exists()
    });
    let second = env.harness(&["flow", "run", "--all"]);
    assert!(!second.status.success());
    let err = String::from_utf8_lossy(&second.stderr);
    assert!(
        err.contains(&format!("pid {}", first.id())) && err.contains("already"),
        "{err}"
    );
    assert_eq!(env.calls(), 1, "the second run must not start a session");
    assert!(first.wait().unwrap().success());
    assert_eq!(env.state("0001"), "done");
    assert!(!env.workspace().join(".harness/run.lock").exists());
}

#[test]
fn a_lock_left_by_a_dead_run_is_taken_over() {
    let env = Env::new("test -f built");
    env.run_ready("single");
    env.hook(1, "touch built");
    let mut dead = Command::new("true").spawn().unwrap();
    dead.wait().unwrap();
    env.write(".harness/run.lock", &dead.id().to_string());
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.state("0001"), "done");
    assert!(!env.workspace().join(".harness/run.lock").exists());
}

fn alive(pid: &str) -> bool {
    Command::new("kill")
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn signal(sig: &str, pid: u32) {
    assert!(Command::new("kill")
        .args([sig, &pid.to_string()])
        .status()
        .unwrap()
        .success());
}

#[test]
fn stopping_the_run_stops_claude_keeps_the_round_count_and_a_rerun_resumes_it() {
    let env = Env::new("test -f built || { echo boom-output; exit 3; }");
    env.run_ready("single");
    env.hook(2, "echo $PPID > claude.pid; touch in-round-2; sleep 60");
    let mut run = env
        .command(&["flow", "run", "--all"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("round 2", || env.workspace().join("in-round-2").exists());
    let claude = std::fs::read_to_string(env.workspace().join("claude.pid"))
        .unwrap()
        .trim()
        .to_string();
    assert!(alive(&claude));
    signal("-TERM", run.id());
    let status = run.wait().unwrap();
    assert_eq!(status.code(), Some(128 + 15), "a clean exit by signal");
    wait_until("claude to stop", || !alive(&claude));
    assert!(!env.workspace().join(".harness/run.lock").exists());
    let saved = std::fs::read_to_string(env.workspace().join(".harness/runs/run-state.json"))
        .unwrap_or_default();
    let saved: serde_json::Value = serde_json::from_str(&saved).expect("a run-state file");
    assert_eq!(saved["attempts"], 2, "{saved}");
    assert_eq!(saved["session_id"], "sess-1", "{saved}");
    assert!(
        (saved["spent_usd"].as_f64().unwrap() - 0.01).abs() < 1e-9,
        "{saved}"
    );
    assert_ne!(env.state("0001"), "blocked");

    // The rerun carries on from round 3 in the same session; the cap still holds.
    env.hook(3, "touch built");
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.calls(), 3);
    assert_eq!(flag(&env.call(3), "--resume"), "sess-1");
    assert!(env.stdin(3).contains("Round 3 of 3"), "{}", env.stdin(3));
    assert_eq!(env.state("0001"), "done");
    assert!(!env
        .workspace()
        .join(".harness/runs/run-state.json")
        .exists());
}

#[test]
fn ctrl_c_exits_with_the_interrupt_code_and_a_rerun_after_the_last_round_is_blocked() {
    let env = Env::new("false");
    env.run_ready("single");
    env.hook(3, "echo $PPID > claude.pid; touch in-round-3; sleep 60");
    let mut run = env
        .command(&["flow", "run", "--all"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("round 3", || env.workspace().join("in-round-3").exists());
    let claude = std::fs::read_to_string(env.workspace().join("claude.pid"))
        .unwrap()
        .trim()
        .to_string();
    signal("-INT", run.id());
    assert_eq!(run.wait().unwrap().code(), Some(128 + 2));
    wait_until("claude to stop", || !alive(&claude));
    // The interrupted round counted: the run has no round left, so no new session starts.
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.calls(), 3);
    assert_eq!(env.state("0001"), "blocked");
}

fn set_run_budget(env: &Env, usd: &str) {
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(
        text.contains("run_usd = "),
        "the template documents [budget] run_usd"
    );
    let text = text
        .lines()
        .map(|l| {
            if l.starts_with("run_usd = ") {
                format!("run_usd = {usd}")
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(cfg, text).unwrap();
}

#[test]
fn the_run_budget_covers_all_rounds_and_stops_the_run_as_needs_you() {
    let env = Env::new("false");
    env.run_ready("single");
    set_run_budget(&env, "0.015");
    let out = env.ok(&["flow", "run", "--all"]);
    // Each fake call costs 0.01: round 2 takes the run over 0.015, so there is no round 3.
    assert_eq!(env.calls(), 2, "{out}");
    let remaining: f64 = flag(&env.call(2), "--max-budget-usd").parse().unwrap();
    assert!((remaining - 0.005).abs() < 1e-9, "{remaining}");
    assert_eq!(env.state("0001"), "blocked");
    assert_eq!(env.state("0002"), "blocked");
    assert!(out.contains("run budget"), "{out}");
    assert!(out.contains("0.02") && out.contains("0.01"), "{out}");
}

#[test]
fn the_run_budget_holds_across_a_stop_and_a_rerun() {
    let env = Env::new("false");
    env.run_ready("single");
    set_run_budget(&env, "0.015");
    env.hook(2, "touch in-round-2; sleep 60");
    let mut run = env
        .command(&["flow", "run", "--all"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("round 2", || env.workspace().join("in-round-2").exists());
    signal("-TERM", run.id());
    run.wait().unwrap();
    let out = env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.calls(), 3, "{out}");
    let remaining: f64 = flag(&env.call(3), "--max-budget-usd").parse().unwrap();
    assert!((remaining - 0.005).abs() < 1e-9, "{remaining}");
    assert_eq!(env.state("0001"), "blocked");
    assert!(out.contains("run budget"), "{out}");
}

#[test]
fn a_run_budget_already_spent_starts_no_session() {
    let env = Env::new("false");
    env.run_ready("single");
    set_run_budget(&env, "0.005");
    let out = env.ok(&["flow", "run", "--all"]);
    // The first round is paid for before its cost is known; then the run stops.
    assert_eq!(env.calls(), 1, "{out}");
    assert_eq!(env.state("0001"), "blocked");
}

fn set_ui_check(env: &Env, cmd: &str) {
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(text.contains("ui = \"harness ui-check\""));
    std::fs::write(
        cfg,
        text.replace("ui = \"harness ui-check\"", &format!("ui = \"{cmd}\"")),
    )
    .unwrap();
}

#[test]
fn both_gates_run_every_round_and_the_feedback_has_both_failures() {
    let env = Env::new("test -f built || { echo e2e-boom; exit 3; }");
    set_ui_check(&env, "test -f styled || { echo ui-boom; exit 4; }");
    env.run_ready("single");
    env.hook(2, "touch built styled");
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.calls(), 2);
    let p = env.stdin(2);
    assert!(p.contains("e2e-boom") && p.contains("exited 3"), "{p}");
    assert!(p.contains("ui-boom") && p.contains("exited 4"), "{p}");
    assert_eq!(env.state("0001"), "done");
}

#[test]
fn a_final_message_without_a_signal_is_judged_by_the_gates_and_the_thread_says_so() {
    // The gates pass: the run is done, not blocked.
    let env = Env::new("test -f built");
    env.run_ready("single");
    env.hook(1, "touch built");
    std::fs::write(env.path("t/reply.1"), "finished the work, nothing more").unwrap();
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.calls(), 1);
    assert_eq!(env.state("0001"), "done");
    // The run's thread is the one of the UI task that carries it.
    assert!(
        env.thread("0002").contains("gates decided"),
        "{}",
        env.thread("0002")
    );

    // The gates fail: a normal failed round, resumed with the failure.
    let env = Env::new("test -f built || { echo e2e-boom; exit 3; }");
    env.run_ready("single");
    std::fs::write(env.path("t/reply.1"), "I ran out of room").unwrap();
    env.hook(2, "touch built");
    env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.calls(), 2);
    assert!(env.stdin(2).contains("e2e-boom"));
    assert_eq!(env.state("0001"), "done");
}

#[test]
fn a_resumed_call_carries_only_new_content_not_the_role_text_again() {
    let env = Env::new("test -f built || { echo boom-output; exit 3; }");
    env.run_ready("single");
    env.hook(2, "touch built");
    env.ok(&["flow", "run", "--all"]);
    let (first, again) = (env.stdin(1), env.stdin(2));
    assert!(first.contains("Build the whole brief yourself"), "{first}");
    assert!(first.contains("harness ctx load thread:"), "{first}");
    assert_eq!(flag(&env.call(2), "--resume"), "sess-1");
    assert!(!again.contains("Build the whole brief yourself"), "{again}");
    assert!(!again.contains("harness ctx load thread:"), "{again}");
    // What is new is there: the failure.
    assert!(again.contains("boom-output"), "{again}");
}

/// The same run on a machine where the sandbox cannot start (Linux: no `bwrap` on PATH), with
/// `fail_if_unavailable` left at its default `true`: the session runs, the gate does not.
#[test]
fn a_gate_does_not_run_when_the_sandbox_cannot_start_and_fail_if_unavailable_is_true() {
    if !cfg!(target_os = "linux") {
        eprintln!("skipped: only Linux can be made to lack its sandbox tool (bwrap) by PATH");
        return;
    }
    let env = Env::new("touch gate-ran");
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replace("fail_if_unavailable = false", "fail_if_unavailable = true "),
    )
    .unwrap();
    // A PATH holding the plain tools the fake and the harness need, and no bwrap.
    let bin = env.path("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for tool in [
        "sh", "cat", "echo", "printf", "touch", "git", "env", "true", "false", "mkdir", "rm",
        "sleep", "date", "tr", "head", "tail", "sed", "grep", "ls", "dirname", "basename", "id",
        "uname", "which", "test", "[", "node", "npx",
    ] {
        for dir in ["/usr/bin", "/bin", "/usr/local/bin"] {
            let from = Path::new(dir).join(tool);
            if from.exists() {
                std::os::unix::fs::symlink(&from, bin.join(tool)).unwrap();
                break;
            }
        }
    }
    env.write(".harness/brief.md", "BRIEF-MARKER\n");
    env.ok(&["task", "add", "All of it", "--workflow", "single"]);
    let out = env
        .command(&["flow", "run", "--all"])
        .env("PATH", &bin)
        .output()
        .unwrap();
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !env.workspace().join("gate-ran").exists(),
        "the gate ran without a sandbox: {all}"
    );
    assert!(all.contains("fail_if_unavailable"), "{all}");
    assert_ne!(env.state("0001"), "done", "{all}");
}
