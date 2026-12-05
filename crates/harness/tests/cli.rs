//! End-to-end CLI tests against a fake `claude` script.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const FAKE: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
printf '%s\0' "$@" > "$HARNESS_TEST_ARGV"
cat "$HARNESS_TEST_FIXTURE"
"#;

/// A fake claude for flows: call N prints `reply.N` (default: a pass signal) as its answer, after
/// running `hook.N` (side effects such as creating files). It logs its argv to `argv.N`.
const FLOW_FAKE: &str = r#"#!/bin/sh
D="$HARNESS_TEST_DIR"
n=$(( $(cat "$D/n" 2>/dev/null || echo 0) + 1 ))
echo $n > "$D/n"
printf '%s\0' "$@" > "$D/argv.$n"
[ -f "$D/hook.$n" ] && sh "$D/hook.$n"
text=$(cat "$D/reply.$n" 2>/dev/null || echo "SIGNAL: pass ok")
echo '{"type":"system","subtype":"init","session_id":"sess-'$n'","model":"fake","tools":[],"mcp_servers":[]}'
printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$text"'"}],"usage":{}}}'
echo '{"type":"result","session_id":"sess-'$n'","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.01,"usage":{"input_tokens":10,"output_tokens":5},"result":"x"}'
"#;

struct Env {
    dir: tempfile::TempDir,
    bin: &'static str,
}

impl Env {
    fn new() -> Self {
        let env = Self {
            dir: tempfile::tempdir().unwrap(),
            bin: "fake-claude",
        };
        for (name, text) in [("fake-claude", FAKE), ("fake-flow", FLOW_FAKE)] {
            let script = env.path(name);
            std::fs::write(&script, text).unwrap();
            make_executable(&script);
        }
        std::fs::create_dir_all(env.path("t")).unwrap();
        env
    }

    /// An initialised workspace whose claude is the scripted flow fake and whose e2e check is `e2e`.
    fn flow(e2e: &str) -> Self {
        let mut env = Self::new();
        env.bin = "fake-flow";
        env.ok(&["init"]);
        let cfg = env.workspace().join(".harness/harness.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        std::fs::write(&cfg, text.replace("npx playwright test", e2e)).unwrap();
        env
    }

    fn reply(&self, n: u32, text: &str) {
        std::fs::write(self.path(&format!("t/reply.{n}")), text).unwrap();
    }

    fn hook(&self, n: u32, script: &str) {
        std::fs::write(self.path(&format!("t/hook.{n}")), script).unwrap();
    }

    fn calls(&self) -> usize {
        std::fs::read_to_string(self.path("t/n")).map_or(0, |n| n.trim().parse().unwrap())
    }

    /// The argv of the Nth fake call.
    fn call(&self, n: u32) -> Vec<String> {
        let raw = std::fs::read_to_string(self.path(&format!("t/argv.{n}"))).unwrap();
        let mut parts: Vec<String> = raw.split('\0').map(String::from).collect();
        parts.pop();
        parts
    }

    fn task_state(&self, id: &str) -> String {
        let out = self.ok(&["task", "list"]);
        out.lines()
            .find(|l| l.starts_with(id))
            .and_then(|l| l.split('\t').nth(1))
            .unwrap_or("missing")
            .to_string()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn workspace(&self) -> PathBuf {
        let ws = self.path("ws");
        std::fs::create_dir_all(&ws).unwrap();
        ws
    }

    fn harness(&self, args: &[&str]) -> Output {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../harness-core/tests/fixtures/read_turn.jsonl");
        Command::new(env!("CARGO_BIN_EXE_harness"))
            .args(args)
            .current_dir(self.workspace())
            .env("HARNESS_CLAUDE_BIN", self.path(self.bin))
            .env("HARNESS_TEST_DIR", self.path("t"))
            .env("HARNESS_TEST_ARGV", self.path("argv"))
            .env("HARNESS_TEST_FIXTURE", fixture)
            .output()
            .unwrap()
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

    fn argv(&self) -> Vec<String> {
        let raw = std::fs::read_to_string(self.path("argv")).unwrap();
        let mut parts: Vec<String> = raw.split('\0').map(String::from).collect();
        parts.pop(); // trailing separator
        parts
    }
}

fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn ask_streams_output_and_records_the_run() {
    let env = Env::new();
    env.ok(&["init"]);
    let out = env.ok(&["ask", "read a.txt"]);
    assert!(out.contains("[Read]"), "{out}");
    assert!(out.contains("hello"), "{out}");
    assert!(
        out.contains("session 86be7a81-fcf7-4666-8abb-75b53ebba21a"),
        "{out}"
    );
    assert!(out.contains("cost $0.000462"), "{out}");

    let ws = env.workspace();
    let log = std::fs::read_to_string(ws.join(".harness/runs/dispatches.jsonl")).unwrap();
    assert_eq!(log.lines().count(), 1);
    let rec: serde_json::Value = serde_json::from_str(log.trim()).unwrap();
    assert_eq!(rec["tool_counts"]["Read"], 1);
    assert_eq!(rec["num_turns"], 2);
    let transcript =
        ws.join(".harness/runs/transcripts/86be7a81-fcf7-4666-8abb-75b53ebba21a.jsonl");
    assert_eq!(
        std::fs::read_to_string(transcript).unwrap().lines().count(),
        6
    );

    let stats = env.ok(&["stats", "--by", "model"]);
    assert!(stats.contains("claude-haiku-5-5"), "{stats}");
}

#[test]
fn ask_passes_the_isolating_flags() {
    let env = Env::new();
    env.ok(&["init"]);
    env.ok(&["ask", "hi", "--model", "haiku", "--resume", "abc"]);
    let argv = env.argv();
    let at = |flag: &str| {
        argv.iter()
            .position(|a| a == flag)
            .unwrap_or_else(|| panic!("no {flag}"))
    };
    assert_eq!(argv[at("--setting-sources") + 1], "");
    assert!(argv.contains(&"--strict-mcp-config".to_string()));
    assert!(argv.contains(&"--disable-slash-commands".to_string()));
    assert!(!argv.contains(&"--mcp-config".to_string()));
    assert!(argv[at("--system-prompt") + 1].contains("<cwd>"));
    assert_eq!(argv[at("--tools") + 1], "Read,Edit,Write,Bash");
    assert_eq!(argv[at("--model") + 1], "haiku");
    assert_eq!(argv[at("--resume") + 1], "abc");
    assert!(!argv.iter().any(|a| a.contains("bypass")));
}

#[test]
fn setup_commands_change_the_call_and_doctor_reports_it() {
    let env = Env::new();
    env.ok(&["init"]);
    env.ok(&[
        "mcp", "add", "fs", "--env", "K=V", "--", "npx", "-y", "server",
    ]);
    env.ok(&["mcp", "add-http", "web", "https://example.test/mcp"]);
    assert_eq!(env.ok(&["mcp", "list"]).lines().count(), 2);
    env.ok(&[
        "agent",
        "new",
        "reviewer",
        "--description",
        "Reviews",
        "--tools",
        "Read,Bash",
    ]);
    env.ok(&["skill", "new", "deploy", "--description", "How to deploy"]);
    assert!(env.ok(&["agent", "list"]).contains("reviewer"));
    assert!(env.ok(&["skill", "list"]).contains("deploy"));

    let doctor = env.ok(&["doctor"]);
    assert!(doctor.contains("9.9.9 (fake)"), "{doctor}");
    assert!(doctor.contains("--mcp-config"), "{doctor}");
    assert!(doctor.contains("--agents"), "{doctor}");
    assert!(doctor.contains("mcp servers: fs"), "{doctor}");
    assert!(doctor.contains("-p <elided>"), "{doctor}");

    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    assert!(argv.contains(&"--mcp-config".to_string()));
    let tools = argv.iter().position(|a| a == "--tools").unwrap();
    assert_eq!(argv[tools + 1], "Read,Edit,Write,Bash,Agent");

    env.ok(&["mcp", "rm", "fs"]);
    env.ok(&["mcp", "rm", "web"]);
    env.ok(&["ask", "hi"]);
    assert!(!env.argv().contains(&"--mcp-config".to_string()));
}

#[test]
fn no_subcommand_prints_help() {
    let env = Env::new();
    let out = env.ok(&[]);
    assert!(out.contains("Usage"), "{out}");
}

fn prompt_of(argv: &[String]) -> &str {
    &argv[argv.iter().position(|a| a == "-p").unwrap() + 1]
}

fn flag_of<'a>(argv: &'a [String], flag: &str) -> &'a str {
    &argv[argv.iter().position(|a| a == flag).unwrap() + 1]
}

#[test]
fn task_commands_keep_markdown_files_with_history() {
    let env = Env::new();
    env.ok(&["init"]);
    env.ok(&[
        "task",
        "add",
        "Add a login: form",
        "--body",
        "User can sign in.",
    ]);
    env.ok(&["task", "add", "Second"]);
    let file = env
        .workspace()
        .join(".harness/tasks/0001-add-a-login-form.md");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("id: 0001\ntitle: Add a login: form\nstate: todo\nworkflow: tdd"));
    assert!(text.contains("User can sign in."));

    env.ok(&["task", "move", "1", "red", "--note", "go"]);
    assert!(
        env.harness(&["task", "move", "1", "nonsense"])
            .status
            .code()
            != Some(0)
    );
    let shown = env.ok(&["task", "show", "0001"]);
    assert!(shown.contains("state: red"), "{shown}");
    assert!(shown.contains("## History"), "{shown}");
    assert!(shown.contains("todo -> red: go"), "{shown}");

    assert_eq!(env.ok(&["task", "list"]).lines().count(), 2);
    assert_eq!(
        env.ok(&["task", "list", "--state", "red"]).lines().count(),
        1
    );
    env.ok(&["task", "rm", "2"]);
    assert_eq!(env.ok(&["task", "list"]).lines().count(), 1);
}

#[test]
fn init_writes_default_workflow_agents_and_e2e_check() {
    let env = Env::new();
    env.ok(&["init"]);
    let h = env.workspace().join(".harness");
    assert!(std::fs::read_to_string(h.join("harness.toml"))
        .unwrap()
        .contains("e2e = \"npx playwright test\""));
    assert!(std::fs::read_to_string(h.join("workflows/tdd.toml"))
        .unwrap()
        .contains("{{checks.e2e}}"));
    for name in [
        "planner",
        "tdd-red",
        "implementer",
        "red-team",
        "council-economist",
        "council-skeptic",
        "council-chair",
    ] {
        let text = std::fs::read_to_string(h.join(format!("agents/{name}.md"))).unwrap();
        let body = text.split("---\n").nth(2).unwrap().trim();
        assert!(body.lines().count() <= 8, "{name} is too long");
        assert!(
            body.ends_with("End your reply with one line: SIGNAL: pass|fail|blocked <short note>")
        );
    }
    // Workflow roles are not offered to Claude as subagents.
    assert!(env.ok(&["doctor"]).contains("agents: none"));
    env.ok(&["ask", "hi"]);
    assert!(!env.argv().contains(&"--agents".to_string()));
}

#[test]
fn tdd_flow_runs_red_green_redteam_then_waits_for_approval() {
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "Login", "--body", "User can sign in."]);
    env.hook(2, "touch built");
    let out = env.ok(&["flow", "run", "1"]);
    assert!(out.contains("waiting for approval"), "{out}");
    assert_eq!(env.task_state("0001"), "approve");
    assert_eq!(env.calls(), 3);

    let red = env.call(1);
    assert_eq!(flag_of(&red, "--model"), "sonnet");
    assert_eq!(flag_of(&red, "--tools"), "Read,Edit,Write,Bash");
    let p = prompt_of(&red);
    assert!(p.contains("smallest failing end-to-end test"), "{p}");
    assert!(p.contains("Task 0001: Login"), "{p}");
    assert!(p.contains("User can sign in."), "{p}");
    assert!(p.contains("State: red"), "{p}");
    assert!(!red.contains(&"--resume".to_string()));

    let log =
        std::fs::read_to_string(env.workspace().join(".harness/runs/dispatches.jsonl")).unwrap();
    let recs: Vec<serde_json::Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let tags: Vec<String> = recs
        .iter()
        .map(|r| format!("{}/{}/{}", r["task"], r["state"], r["agent"]))
        .collect();
    assert_eq!(
        tags,
        [
            "\"0001\"/\"red\"/\"tdd-red\"",
            "\"0001\"/\"green\"/\"implementer\"",
            "\"0001\"/\"redteam\"/\"red-team\""
        ]
    );
    assert!(env
        .workspace()
        .join(".harness/runs/checks/0001-red-1.log")
        .exists());

    env.ok(&["task", "approve", "1"]);
    assert_eq!(env.task_state("0001"), "done");
    let shown = env.ok(&["task", "show", "1"]);
    assert!(shown.contains("approve -> done"), "{shown}");
    assert!(shown.contains("todo -> red"), "{shown}");
}

#[test]
fn failed_check_retries_the_same_session_with_exit_code_log_and_tail() {
    let env = Env::flow("test -f built || { seq 1 60; echo boom; exit 3; }");
    env.ok(&["task", "add", "Login"]);
    env.hook(3, "touch built");
    env.ok(&["flow", "run", "1"]);
    // red (fails as expected), green (check fails), green again (passes), redteam
    assert_eq!(env.calls(), 4);
    let retry = env.call(3);
    assert_eq!(flag_of(&retry, "--resume"), "sess-2");
    let p = prompt_of(&retry);
    assert!(p.contains("exited 3"), "{p}");
    assert!(p.contains(".harness/runs/checks/0001-green-1.log"), "{p}");
    assert!(p.contains("boom"), "{p}");
    assert!(!p.contains("\n21\n"), "only the last 40 lines: {p}");
    assert!(p.contains("\n22\n"), "{p}");
    let log = std::fs::read_to_string(
        env.workspace()
            .join(".harness/runs/checks/0001-green-1.log"),
    )
    .unwrap();
    assert!(log.starts_with("1\n2\n"));
    assert_eq!(env.task_state("0001"), "approve");
}

#[test]
fn redteam_fail_goes_back_to_green_with_its_note_then_blocks_at_max_attempts() {
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "Login"]);
    env.hook(2, "touch built");
    env.reply(3, "found it\\nSIGNAL: fail empty name crashes");
    env.reply(5, "SIGNAL: fail still crashes");
    let out = env.ok(&["flow", "run", "1"]);
    // red, green, redteam(fail) -> green, redteam(fail again) -> blocked
    assert_eq!(env.calls(), 5, "{out}");
    let back = env.call(4);
    assert!(prompt_of(&back).contains("empty name crashes"));
    assert!(prompt_of(&back).contains("State: green"));
    assert_eq!(flag_of(&back, "--resume"), "sess-2");
    assert_eq!(env.task_state("0001"), "blocked");
    assert!(out.contains("blocked"), "{out}");
}

#[test]
fn missing_signal_blocks_and_run_all_stops_there() {
    let env = Env::flow("true");
    env.ok(&["task", "add", "One"]);
    env.ok(&["task", "add", "Two"]);
    env.reply(1, "I forgot the signal");
    let out = env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.task_state("0001"), "blocked");
    assert_eq!(env.task_state("0002"), "todo");
    assert_eq!(env.calls(), 1, "{out}");
    assert!(out.contains("stopped at task 1"), "{out}");
    // Running the blocked task again explains how to unblock it.
    assert!(env.harness(&["flow", "run", "1"]).status.code() != Some(0));
    let again = env.ok(&["flow", "run", "--all"]);
    assert!(again.contains("task 1 is blocked"), "{again}");
}

#[test]
fn run_all_runs_tasks_in_id_order_and_stops_at_the_human_gate() {
    let env = Env::flow("test -f built");
    env.ok(&["task", "add", "One"]);
    env.ok(&["task", "add", "Two"]);
    env.hook(2, "touch built");
    let out = env.ok(&["flow", "run", "--all"]);
    assert_eq!(env.task_state("0001"), "approve");
    assert_eq!(env.task_state("0002"), "todo");
    assert!(out.contains("waiting for approval"), "{out}");
    assert_eq!(env.calls(), 3);
    env.ok(&["task", "reject", "1", "--note", "wrong colour"]);
    assert_eq!(env.task_state("0001"), "green");
    assert!(env
        .ok(&["task", "show", "1"])
        .contains("approve -> green: wrong colour"));
}

#[test]
fn command_states_run_only_the_check_and_time_out() {
    let env = Env::flow("true");
    let wf = env.workspace().join(".harness/workflows/cmd.toml");
    std::fs::write(
        &wf,
        "name='cmd'\n[[state]]\nid='slow'\nkind='command'\ncheck='exec sleep 5'\ntimeout=1\nmax_attempts=1\n",
    )
    .unwrap();
    env.ok(&["task", "add", "Slow", "--workflow", "cmd"]);
    let out = env.ok(&["flow", "run", "1"]);
    assert_eq!(env.calls(), 0);
    assert_eq!(env.task_state("0001"), "blocked");
    assert!(out.contains("blocked"), "{out}");

    std::fs::write(
        &wf,
        "name='cmd'\n[[state]]\nid='ok'\nkind='command'\ncheck='echo hi'\n",
    )
    .unwrap();
    env.ok(&["task", "move", "1", "todo"]);
    env.ok(&["flow", "run", "1"]);
    assert_eq!(env.task_state("0001"), "done");
}

#[test]
fn invalid_workflows_are_rejected_before_anything_runs() {
    let env = Env::flow("true");
    let wf = env.workspace().join(".harness/workflows/bad.toml");
    std::fs::write(
        &wf,
        "name='bad'\n[[state]]\nid='a'\nkind='agent'\nagent='planner'\non_fail='b'\n[[state]]\nid='b'\nkind='human'\n",
    )
    .unwrap();
    env.ok(&["task", "add", "X", "--workflow", "bad"]);
    let out = env.harness(&["flow", "run", "1"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("on_fail"));
    assert_eq!(env.calls(), 0);
}

#[test]
fn plan_lets_the_planner_add_tasks_through_the_harness_binary() {
    let env = Env::flow("true");
    env.hook(
        1,
        "harness task add \"Sign in\" --body \"User can sign in.\"",
    );
    let out = env.ok(&["plan", "build a login"]);
    let argv = env.call(1);
    assert_eq!(flag_of(&argv, "--tools"), "Read,Bash");
    assert!(argv.contains(&"Bash(harness task add:*)".to_string()));
    assert!(prompt_of(&argv).contains("build a login"));
    assert!(out.contains("Sign in"), "{out}");
    assert_eq!(env.task_state("0001"), "todo");
}

#[test]
fn retro_writes_evidence_and_a_chair_report() {
    let env = Env::flow("true");
    env.ok(&["ask", "hello"]);
    env.reply(2, "cut the intro\\nSIGNAL: pass e");
    env.reply(3, "keep the intro\\nSIGNAL: pass s");
    env.reply(4, "1. cut the intro, saves 100 tokens\\nSIGNAL: pass done");
    let out = env.ok(&["retro"]);
    assert_eq!(env.calls(), 4);
    assert_eq!(flag_of(&env.call(2), "--model"), "sonnet");
    assert_eq!(flag_of(&env.call(3), "--model"), "opus");
    assert_eq!(flag_of(&env.call(2), "--tools"), "Read,Bash");
    let chair = env.call(4);
    assert!(prompt_of(&chair).contains("cut the intro"));
    assert!(prompt_of(&chair).contains("keep the intro"));
    assert!(prompt_of(&chair).contains("-evidence.md"));

    let retros = env.workspace().join(".harness/retros");
    let files: Vec<String> = std::fs::read_dir(&retros)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files.len(), 2, "{files:?} {out}");
    let evidence = std::fs::read_to_string(
        retros.join(files.iter().find(|f| f.contains("evidence")).unwrap()),
    )
    .unwrap();
    assert!(evidence.contains("## By model"), "{evidence}");
    assert!(evidence.contains("sess-1.jsonl"), "{evidence}");
    let report = std::fs::read_to_string(
        retros.join(files.iter().find(|f| !f.contains("evidence")).unwrap()),
    )
    .unwrap();
    assert!(
        report.starts_with("1. cut the intro, saves 100 tokens"),
        "{report}"
    );
    assert!(report.contains("### skeptic (opus)"), "{report}");
}
