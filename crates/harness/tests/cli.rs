//! End-to-end CLI tests against a fake `claude` script.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::Receiver;
use std::time::Duration;

const FAKE: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
printf '%s\0' "$@" > "$HARNESS_TEST_ARGV"
echo "auto_memory=$CLAUDE_CODE_DISABLE_AUTO_MEMORY" > "$HARNESS_TEST_ARGV.env"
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

/// A fake claude for live sessions (`--input-format stream-json`): reads one JSON user message per
/// line. The message `slow` emits a tool use, then waits up to 5s for one more queued line and
/// answers both in the same turn. Anything else is echoed. Logs argv/env per start (`argv.N`,
/// `automem.N`) and the order of received lines and results (`order.log`).
const LIVE_FAKE: &str = r#"#!/bin/bash
D="$HARNESS_TEST_DIR"
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
n=$(( $(cat "$D/starts" 2>/dev/null || echo 0) + 1 ))
echo $n > "$D/starts"
printf '%s\0' "$@" > "$D/argv.$n"
echo "$CLAUDE_CODE_DISABLE_AUTO_MEMORY" > "$D/automem.$n"
sid="live-$n"
inited=0
content() { printf '%s' "$1" | sed 's/.*"content":"\([^"]*\)".*/\1/'; }
while IFS= read -r line; do
  text=$(content "$line")
  echo "recv:$text" >> "$D/order.log"
  if [ $inited = 0 ]; then
    echo '{"type":"system","subtype":"init","session_id":"'$sid'","model":"fake","tools":[],"mcp_servers":[]}'
    inited=1
  fi
  if [ "$text" = slow ]; then
    echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"sleep"}}],"usage":{}}}'
    if IFS= read -r -t 5 more; then
      more=$(content "$more")
      echo "recv:$more" >> "$D/order.log"
      reply="handled slow and $more"
    else
      reply="handled slow"
    fi
  else
    reply="echo $text"
  fi
  echo '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$reply"'"}],"usage":{}}}'
  echo "result" >> "$D/order.log"
  echo '{"type":"result","session_id":"'$sid'","is_error":false,"num_turns":1,"duration_ms":1,"total_cost_usd":0.01,"usage":{"input_tokens":10,"output_tokens":5},"result":"x"}'
done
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
        for (name, text) in [
            ("fake-claude", FAKE),
            ("fake-flow", FLOW_FAKE),
            ("fake-live", LIVE_FAKE),
        ] {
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

    /// An initialised workspace whose claude is the live-session fake.
    fn live() -> Self {
        let mut env = Self::new();
        env.bin = "fake-live";
        env.ok(&["init"]);
        env
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).unwrap_or_default()
    }

    fn ws_file(&self, name: &str) -> String {
        std::fs::read_to_string(self.workspace().join(name)).unwrap_or_default()
    }

    /// Start `harness chat` with piped stdin and a line channel over stdout.
    fn chat(&self, args: &[&str]) -> Chat {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_harness"));
        cmd.arg("chat")
            .args(args)
            .current_dir(self.workspace())
            .env("HARNESS_CLAUDE_BIN", self.path(self.bin))
            .env("HARNESS_TEST_DIR", self.path("t"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd.spawn().unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for l in std::io::BufRead::lines(std::io::BufReader::new(stdout)).map_while(|l| l.ok())
            {
                let _ = tx.send(l);
            }
        });
        Chat {
            child,
            stdin,
            lines,
            seen: String::new(),
        }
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

struct Chat {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    seen: String,
}

impl Chat {
    fn send(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
    }

    /// Read output until a line contains `needle`; panics after 10s of silence.
    fn wait_for(&mut self, needle: &str) -> String {
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| {
                    panic!("timed out waiting for {needle:?}; saw:\n{}", self.seen)
                });
            self.seen.push_str(&line);
            self.seen.push('\n');
            if line.contains(needle) {
                return line;
            }
        }
    }

    /// Close stdin (EOF), wait for exit and return all remaining output.
    fn finish(mut self) -> String {
        self.stdin.take();
        let status = self.child.wait().unwrap();
        while let Ok(l) = self.lines.recv_timeout(Duration::from_secs(2)) {
            self.seen.push_str(&l);
            self.seen.push('\n');
        }
        assert!(
            status.success(),
            "chat exited with {status}:\n{}",
            self.seen
        );
        self.seen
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

fn dispatch_records(env: &Env) -> Vec<serde_json::Value> {
    env.ws_file(".harness/runs/dispatches.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn chat_delivers_mid_turn_input_to_the_running_process() {
    let env = Env::live();
    let mut chat = env.chat(&[]);
    chat.send("slow");
    chat.wait_for("[Bash]");
    chat.send("second");
    chat.wait_for("[queued]");
    chat.wait_for("handled slow and second");
    let out = chat.finish();
    assert!(out.contains("session live-1"), "{out}");
    // The queued line reached the child before the single result.
    assert_eq!(
        env.read("t/order.log").lines().collect::<Vec<_>>(),
        ["recv:slow", "recv:second", "result"]
    );
    assert_eq!(env.read("t/starts").trim(), "1");
    let records = dispatch_records(&env);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["backend"], "claude");
    assert!(env
        .workspace()
        .join(".harness/runs/transcripts/live-1.jsonl")
        .exists());
    let argv = env.read("t/argv.1");
    assert!(argv.contains("--input-format\0stream-json"), "{argv:?}");
    assert!(!argv.contains("bypass"));
    assert_eq!(env.read("t/automem.1").trim(), "1");
}

#[test]
fn chat_turns_one_after_another_write_one_record_each() {
    let env = Env::live();
    let mut chat = env.chat(&[]);
    chat.send("one");
    chat.wait_for("session live-1");
    chat.send("two");
    chat.wait_for("echo two");
    let out = chat.finish();
    assert!(!out.contains("[queued]"), "{out}");
    assert_eq!(
        env.read("t/order.log").lines().collect::<Vec<_>>(),
        ["recv:one", "result", "recv:two", "result"]
    );
    assert_eq!(dispatch_records(&env).len(), 2);
}

#[test]
fn chat_interrupt_restarts_with_resume() {
    let env = Env::live();
    let mut chat = env.chat(&[]);
    chat.send("slow");
    chat.wait_for("[Bash]");
    chat.send("/interrupt");
    chat.wait_for("[interrupted]");
    chat.send("after");
    chat.wait_for("echo after");
    chat.finish();
    assert_eq!(env.read("t/starts").trim(), "2");
    let argv: Vec<String> = env.read("t/argv.2").split('\0').map(String::from).collect();
    let at = argv
        .iter()
        .position(|a| a == "--resume")
        .expect("no --resume");
    assert_eq!(argv[at + 1], "live-1");
    // The interrupted turn never produced a result.
    assert_eq!(dispatch_records(&env).len(), 1);
}

#[test]
fn chat_remember_is_not_sent_to_the_model() {
    let env = Env::live();
    let mut chat = env.chat(&[]);
    chat.send("/remember tabs, not spaces");
    chat.wait_for("remembered");
    chat.finish();
    assert_eq!(env.ws_file(".harness/memory.md"), "- tabs, not spaces\n");
    assert_eq!(env.read("t/order.log"), "");
}

#[test]
fn memory_is_written_only_on_request_and_reaches_the_prompt() {
    let env = Env::new();
    env.ok(&["init"]);
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    assert!(!flag_of(&argv, "--system-prompt").contains("<memory>"));
    assert_eq!(env.read("argv.env").trim(), "auto_memory=1");
    assert!(!env.workspace().join(".harness/memory.md").exists());
    assert_eq!(env.ok(&["memory"]), "");

    env.ok(&["remember", "use tabs"]);
    env.ok(&["remember", "ship on fridays"]);
    assert_eq!(env.ok(&["memory"]), "- use tabs\n- ship on fridays\n");
    assert_eq!(
        env.ok(&["memory", "--numbered"]),
        "1: - use tabs\n2: - ship on fridays\n"
    );
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    let sys = flag_of(&argv, "--system-prompt");
    assert!(
        sys.contains("<memory>\n- use tabs\n- ship on fridays\n</memory>\n<cwd>"),
        "{sys}"
    );

    env.ok(&["forget", "1"]);
    assert_eq!(env.ok(&["memory"]), "- ship on fridays\n");
    assert!(!env.harness(&["forget", "9"]).status.success());
    env.ok(&["forget", "1"]);
    env.ok(&["ask", "hi"]);
    assert!(!flag_of(&env.argv(), "--system-prompt").contains("<memory>"));
}

fn set_config(env: &Env, extra: &str) {
    let cfg = env.workspace().join(".harness/harness.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, format!("{extra}\n{text}")).unwrap();
}

#[test]
fn dispatch_records_name_the_backend() {
    let env = Env::new();
    env.ok(&["init"]);
    env.ok(&["ask", "hi"]);
    assert_eq!(dispatch_records(&env)[0]["backend"], "claude");
}

#[test]
fn unknown_backend_kind_names_the_supported_ones() {
    let env = Env::new();
    env.ok(&["init"]);
    set_config(
        &env,
        "backend = \"x\"\n[backends.x]\nkind = \"telepathy\"\n",
    );
    let out = env.harness(&["ask", "hi"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("telepathy") && err.contains("claude-cli") && err.contains("jsonl-adapter"),
        "{err}"
    );
}

#[test]
fn unknown_backend_name_is_an_error() {
    let env = Env::new();
    env.ok(&["init"]);
    set_config(&env, "backend = \"nope\"\n");
    let out = env.harness(&["ask", "hi"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("nope"));
}

#[test]
fn jsonl_adapter_is_reserved_and_warns_about_missing_capabilities() {
    let env = Env::new();
    env.ok(&["init"]);
    env.ok(&["mcp", "add", "fs", "--", "npx", "server"]);
    set_config(
        &env,
        "backend = \"mine\"\n[backends.mine]\nkind = \"jsonl-adapter\"\ncommand = [\"my-adapter\", \"--json\"]\n",
    );
    let doctor = env.ok(&["doctor"]);
    assert!(doctor.contains("backend: mine (jsonl-adapter)"), "{doctor}");
    assert!(
        doctor.contains("warning") && doctor.contains("MCP"),
        "{doctor}"
    );
    let out = env.harness(&["ask", "hi"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not implemented yet"), "{err}");
}

#[test]
fn agent_frontmatter_picks_the_backend() {
    let env = Env::new();
    env.ok(&["init"]);
    env.ok(&["agent", "new", "alt", "--description", "d"]);
    let path = env.workspace().join(".harness/agents/alt.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replacen("---\n", "---\nbackend: gone\n", 1)).unwrap();
    env.ok(&["task", "add", "t"]);
    // A workflow role naming an unconfigured backend must fail loudly, not fall back.
    std::fs::write(
        env.workspace().join(".harness/workflows/alt.toml"),
        "name = \"alt\"\n[[state]]\nid = \"go\"\nkind = \"agent\"\nagent = \"alt\"\n",
    )
    .unwrap();
    env.ok(&["task", "add", "u", "--workflow", "alt"]);
    let out = env.harness(&["flow", "run", "2"]);
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(all.contains("gone"), "{all}");
}
