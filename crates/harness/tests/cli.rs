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
  echo "$line" >> "$D/raw.log"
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

    /// The argv logged in `file` (relative to the temp dir) by a fake.
    fn call_at(&self, file: &str) -> Vec<String> {
        let raw = std::fs::read_to_string(self.path(file)).unwrap();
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
    // MCP servers are attached only when enabled for a session.
    assert!(!doctor.contains("--mcp-config"), "{doctor}");
    assert!(doctor.contains("--agents"), "{doctor}");
    assert!(doctor.contains("mcp servers: fs"), "{doctor}");
    assert!(doctor.contains("-p <elided>"), "{doctor}");

    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    assert!(!argv.contains(&"--mcp-config".to_string()));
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
        let last = if ["tdd-red", "implementer", "red-team"].contains(&name) {
            assert!(body.contains("Block only when a requirement is too ambiguous to test."));
            "End your reply with one line: SIGNAL: pass|fail|blocked <short note; list assumptions you made>"
        } else {
            "End your reply with one line: SIGNAL: pass|fail|blocked <short note>"
        };
        assert!(body.ends_with(last), "{name}");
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
        sys.contains("<memory>\n- use tabs\n- ship on fridays\n</memory>\n"),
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
    env.ok(&["agent", "new", "reviewer", "--description", "d"]);
    set_config(
        &env,
        "backend = \"mine\"\n[backends.mine]\nkind = \"jsonl-adapter\"\ncommand = [\"my-adapter\", \"--json\"]\n",
    );
    let doctor = env.ok(&["doctor"]);
    assert!(doctor.contains("backend: mine (jsonl-adapter)"), "{doctor}");
    assert!(
        doctor.contains("warning") && doctor.contains("subagents"),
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

// ---- extensions (phase 4) ----

fn write_ext(env: &Env, name: &str, src: &str) {
    let dir = env.workspace().join(".harness/extensions");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(name), src).unwrap();
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn arg_after(argv: &[String], flag: &str) -> String {
    let i = argv
        .iter()
        .position(|a| a == flag)
        .unwrap_or_else(|| panic!("no {flag} in {argv:?}"));
    argv[i + 1].clone()
}

#[test]
fn ext_new_writes_a_starter_that_loads_and_uses_every_hook() {
    let env = Env::new();
    env.ok(&["init"]);
    env.ok(&["ext", "new", "demo"]);
    assert!(env.workspace().join(".harness/extensions/demo.js").exists());
    assert!(!env.harness(&["ext", "new", "demo"]).status.success());
    let list = env.ok(&["ext", "list"]);
    assert!(list.starts_with("demo.js\tok\t"), "{list}");
    for what in [
        "tool:demo_hello",
        "command:demo",
        "step:demo-step",
        "status",
        "on:before_turn",
        "on:event",
        "on:after_turn",
        "on:pre_tool",
        "on:transition",
    ] {
        assert!(list.contains(what), "{what} missing in {list}");
    }
}

#[test]
fn broken_extensions_are_reported_and_skipped_never_fatal() {
    let env = Env::new();
    env.ok(&["init"]);
    write_ext(
        &env,
        "a-good.js",
        "export default (h) => h.command({name:'ok', run: () => 'fine'});",
    );
    write_ext(&env, "b-syntax.js", "export default (h) => {");
    write_ext(&env, "c-throws.js", "export default (h) => { h.command({name:'half', run: () => ''}); throw new Error('boom'); };");
    write_ext(&env, "d-nofn.js", "export default 5;");
    write_ext(
        &env,
        "e-dup.js",
        "export default (h) => h.command({name:'ok', run: () => ''});",
    );
    let list = env.ok(&["ext", "list"]);
    let lines: Vec<&str> = list.lines().collect();
    assert_eq!(lines.len(), 5, "{list}");
    assert!(lines[0].starts_with("a-good.js\tok\tcommand:ok"), "{list}");
    assert!(lines[1].contains("FAILED"), "{list}");
    assert!(
        lines[2].contains("FAILED") && lines[2].contains("boom"),
        "{list}"
    );
    assert!(
        lines[3].contains("FAILED") && lines[3].contains("function"),
        "{list}"
    );
    assert!(
        lines[4].contains("FAILED") && lines[4].contains("already registered"),
        "{list}"
    );
    // The half-registered command of the throwing extension was rolled back.
    assert!(!list.contains("command:half"), "{list}");

    // Startup warns, the call still happens.
    let out = env.harness(&["ask", "hi"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("b-syntax.js") && err.contains("skipped"),
        "{err}"
    );
    assert!(env.ok(&["doctor"]).contains("c-throws.js (FAILED"));
}

#[test]
fn host_api_reads_writes_execs_and_confines_paths() {
    let env = Env::new();
    env.ok(&["init"]);
    std::fs::write(env.workspace().join("in.txt"), "hello").unwrap();
    write_ext(
        &env,
        "host.js",
        r#"export default (h) => {
  h.status((ctx) => {
    const out = [];
    out.push("read=" + ctx.read("in.txt"));
    ctx.write("sub/out.txt", "written");
    out.push("again=" + ctx.read("sub/out.txt"));
    const r = ctx.exec("sh", ["-c", "echo so; echo se >&2; exit 4"], {timeout: 5000});
    out.push("exec=" + r.code + "/" + r.stdout.trim() + "/" + r.stderr.trim());
    const t = ctx.exec("sleep", ["5"], {timeout: 100});
    out.push("timeout=" + t.code);
    out.push("model=" + ctx.config.model);
    out.push("ws=" + (ctx.workspace === h.workspace));
    for (const bad of ["../x", "/etc/hostname", "a/../../x"]) {
      try { ctx.read(bad); out.push("LEAK " + bad); } catch (e) { out.push("denied"); }
    }
    try { ctx.write("../escape.txt", "x"); out.push("LEAK write"); } catch (e) { out.push("denied"); }
    try { ctx.exec("no-such-binary-xyz", []); out.push("LEAK exec"); } catch (e) { out.push("nobin"); }
    ctx.log("from-host");
    return out.join(" ");
  });
}"#,
    );
    let out = env.harness(&["ext", "status"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("read=hello again=written exec=4/so/se timeout=-1 model=sonnet ws=true denied denied denied denied nobin"),
        "{text}"
    );
    assert!(
        stderr(&out).contains("[host.js] from-host"),
        "{}",
        stderr(&out)
    );
    assert_eq!(
        std::fs::read_to_string(env.workspace().join("sub/out.txt")).unwrap(),
        "written"
    );
    assert!(!env.path("escape.txt").exists());
}

#[test]
fn writes_through_a_symlink_that_leaves_the_workspace_are_refused() {
    let env = Env::new();
    env.ok(&["init"]);
    let outside = env.path("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, env.workspace().join("link")).unwrap();
    write_ext(
        &env,
        "sym.js",
        r#"export default (h) => h.status((ctx) => {
  try { ctx.write("link/pwn.txt", "x"); return "LEAK"; } catch (e) { return "refused"; }
});"#,
    );
    assert!(env.ok(&["ext", "status"]).contains("refused"));
    assert!(!outside.join("pwn.txt").exists());
}

#[test]
fn runaway_and_memory_hungry_hooks_are_stopped_not_fatal() {
    let env = Env::new();
    env.ok(&["init"]);
    write_ext(
        &env,
        "b-mem.js",
        "export default (h) => h.status(() => { const a = []; for (;;) a.push(new Array(1e6).fill(1)); });",
    );
    let out = env.harness(&["ext", "status"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("b-mem.js: out of memory"),
        "{}",
        stderr(&out)
    );

    std::fs::remove_file(env.workspace().join(".harness/extensions/b-mem.js")).unwrap();
    write_ext(
        &env,
        "a-loop.js",
        "export default (h) => h.status(() => { for (;;) {} });",
    );
    let out = env.harness(&["ext", "status"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("a-loop.js: time limit"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn the_runtime_survives_a_runaway_hook_and_exec_time_is_not_counted() {
    let env = Env::live();
    write_ext(
        &env,
        "r.js",
        r#"export default (h) => {
  h.command({name: "spin", run: () => { for (;;) {} }});
  h.command({name: "fine", run: () => "still here"});
  // 2.5s of waiting inside exec must not trip the 2s CPU limit.
  h.command({name: "wait", run: (a, ctx) => { ctx.exec("sleep", ["2.5"]); return "waited"; }});
}"#,
    );
    let mut chat = env.chat(&[]);
    chat.send("/spin");
    chat.wait_for("time limit");
    chat.send("/fine");
    chat.wait_for("still here");
    chat.send("/wait");
    chat.wait_for("waited");
    chat.finish();
}

#[test]
fn a_loop_at_load_time_fails_that_extension_only() {
    let env = Env::new();
    env.ok(&["init"]);
    write_ext(&env, "a-spin.js", "for (;;) {}\nexport default () => {};");
    write_ext(
        &env,
        "b-ok.js",
        "export default (h) => h.status(() => 'fine');",
    );
    let list = env.ok(&["ext", "list"]);
    assert!(list.contains("a-spin.js\tFAILED\ttime limit"), "{list}");
    assert!(list.contains("b-ok.js\tok\tstatus"), "{list}");
}

#[test]
fn before_turn_edits_prompt_model_and_tools_for_ask() {
    let env = Env::new();
    env.ok(&["init"]);
    write_ext(
        &env,
        "bt.js",
        r#"export default (h) => h.on("before_turn", (turn) => {
  turn.prompt += " [extra]";
  turn.model = "opus";
  turn.tools = turn.tools.filter((t) => t !== "Bash");
});"#,
    );
    env.ok(&["ask", "hello"]);
    let argv = env.argv();
    assert_eq!(
        argv[argv.iter().position(|a| a == "-p").unwrap() + 1],
        "hello [extra]"
    );
    assert_eq!(arg_after(&argv, "--model"), "opus");
    assert_eq!(arg_after(&argv, "--tools"), "Read,Edit,Write");
}

#[test]
fn before_turn_applies_to_workflow_dispatches_and_a_throwing_handler_is_ignored() {
    let env = Env::flow("true");
    write_ext(
        &env,
        "a-bad.js",
        "export default (h) => h.on('before_turn', () => { throw new Error('nope'); });",
    );
    write_ext(
        &env,
        "b-ok.js",
        "export default (h) => h.on('before_turn', (t) => { t.prompt += ' FLOWHOOK'; });",
    );
    env.ok(&["task", "add", "t"]);
    let out = env.harness(&["flow", "run", "1"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stderr(&out).contains("a-bad.js: nope"), "{}", stderr(&out));
    let argv = env.call(1);
    assert!(argv.iter().any(|a| a.contains("FLOWHOOK")), "{argv:?}");
}

#[test]
fn event_and_after_turn_hooks_see_the_stream_and_the_record() {
    let env = Env::new();
    env.ok(&["init"]);
    write_ext(
        &env,
        "obs.js",
        r#"export default (h) => {
  const seen = [];
  h.on("event", (ev) => {
    seen.push(ev.type);
    h.write("obs/events.txt", seen.join(","));
  });
  h.on("after_turn", (rec) => h.write("obs/record.json", JSON.stringify({model: rec.model, backend: rec.backend, tools: rec.tool_counts})));
}"#,
    );
    env.ok(&["ask", "read a.txt"]);
    let ws = env.workspace();
    let events = std::fs::read_to_string(ws.join("obs/events.txt")).unwrap();
    assert!(
        events.starts_with("init,") && events.ends_with("done"),
        "{events}"
    );
    assert!(events.contains("tool_use"), "{events}");
    let rec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(ws.join("obs/record.json")).unwrap())
            .unwrap();
    assert_eq!(rec["backend"], "claude");
    assert_eq!(rec["tools"]["Read"], 1);
}

#[test]
fn transition_handlers_see_every_workflow_move() {
    let env = Env::flow("true");
    write_ext(
        &env,
        "tr.js",
        r#"export default (h) => h.on("transition", (task, from, to) => {
  let log = "";
  try { log = h.read("transitions.log"); } catch (e) {}
  h.write("transitions.log", log + task.id + ":" + from + ">" + to + "\n");
});"#,
    );
    env.ok(&["task", "add", "t"]);
    env.ok(&["task", "move", "1", "blocked"]);
    env.ok(&["task", "move", "1", "todo"]);
    env.ok(&["flow", "run", "1"]);
    let log = env.ws_file("transitions.log");
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines[0], "1:todo>blocked", "{log}");
    assert_eq!(lines[1], "1:blocked>todo", "{log}");
    assert_eq!(lines[2], "1:todo>red", "{log}");
    assert_eq!(lines[3], "1:red>blocked", "{log}"); // the fake's check passes where red wants a failure
}

#[test]
fn extension_step_kinds_run_in_workflows_and_unknown_kinds_still_fail() {
    let env = Env::new();
    env.ok(&["init"]);
    std::fs::write(
        env.workspace().join(".harness/workflows/lint.toml"),
        "name = \"lint\"\n[[state]]\nid = \"first\"\nkind = \"lintish\"\n[[state]]\nid = \"second\"\nkind = \"lintish\"\n",
    )
    .unwrap();
    env.ok(&["task", "add", "t", "--workflow", "lint"]);
    // Nobody registered "lintish": the workflow is rejected.
    let out = env.harness(&["flow", "run", "1"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("lintish"), "{}", stderr(&out));

    write_ext(
        &env,
        "lint.js",
        r#"export default (h) => h.step({kind: "lintish", run: (task, ctx) => {
  ctx.write("step.log", "ran " + task.title);
  return ctx.exec("true", []).code === 0 ? "pass" : "fail";
}});"#,
    );
    let out = env.ok(&["flow", "run", "1"]);
    assert!(out.contains("second passed"), "{out}");
    assert_eq!(env.task_state("0001"), "done");
    assert_eq!(env.ws_file("step.log"), "ran t");
}

#[test]
fn extension_step_results_fail_and_block_tasks() {
    let env = Env::new();
    env.ok(&["init"]);
    std::fs::write(
        env.workspace().join(".harness/workflows/s.toml"),
        "name = \"s\"\n[[state]]\nid = \"go\"\nkind = \"flaky\"\nmax_attempts = 2\n",
    )
    .unwrap();
    write_ext(
        &env,
        "s.js",
        "export default (h) => h.step({kind: 'flaky', run: () => 'fail'});",
    );
    env.ok(&["task", "add", "t", "--workflow", "s"]);
    let out = env.ok(&["flow", "run", "1"]);
    assert!(out.contains("failed 2 times"), "{out}");
    assert_eq!(env.task_state("0001"), "blocked");

    write_ext(
        &env,
        "s.js",
        "export default (h) => h.step({kind: 'flaky', run: () => { throw new Error('kaboom'); }});",
    );
    env.ok(&["task", "move", "1", "todo"]);
    let out = env.ok(&["flow", "run", "1"]);
    assert!(out.contains("kaboom"), "{out}");
    assert_eq!(env.task_state("0001"), "blocked");
}

#[test]
fn chat_runs_extension_commands_and_reloads() {
    let env = Env::live();
    write_ext(
        &env,
        "cmd.js",
        "export default (h) => h.command({name: 'hi', description: 'd', run: (args, ctx) => 'hi ' + args});",
    );
    let mut chat = env.chat(&[]);
    chat.send("/hi there  ");
    chat.wait_for("hi there");
    // An unknown slash line still goes to the model.
    chat.send("/unknown thing");
    chat.wait_for("echo /unknown thing");
    // /reload picks up new files.
    write_ext(
        &env,
        "new.js",
        "export default (h) => h.command({name: 'later', run: () => 'late!'});",
    );
    chat.send("/reload");
    chat.wait_for("reloaded 2");
    chat.send("/later");
    chat.wait_for("late!");
    chat.finish();
}

#[test]
fn chat_applies_before_turn_to_each_message() {
    let env = Env::live();
    write_ext(
        &env,
        "bt.js",
        "export default (h) => h.on('before_turn', (t) => { t.prompt = t.prompt.toUpperCase(); });",
    );
    let mut chat = env.chat(&[]);
    chat.send("quiet words");
    chat.wait_for("echo QUIET WORDS");
    chat.finish();
}

fn mcp_session(env: &Env, lines: &[&str]) -> Vec<serde_json::Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_harness"))
        .arg("mcp-serve")
        .current_dir(env.workspace())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for l in lines {
        writeln!(stdin, "{l}").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn mcp_serve_speaks_json_rpc_for_extension_tools() {
    let env = Env::new();
    env.ok(&["init"]);
    write_ext(
        &env,
        "tools.js",
        r#"export default (h) => {
  h.tool({name: "add", description: "Add two numbers",
    schema: {type: "object", properties: {a: {type: "number"}, b: {type: "number"}}, required: ["a", "b"]},
    run: (args, ctx) => String(args.a + args.b)});
  h.tool({name: "obj", run: () => ({ok: true})});
  h.tool({name: "bad", run: () => { throw new Error("tool broke"); }});
}"#,
    );
    let replies = mcp_session(
        &env,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"add","arguments":{"a":2,"b":3}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"obj","arguments":{}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"bad"}}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"nope"}}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"nothing/here"}"#,
            r#"{"jsonrpc":"2.0","id":8,"method":"ping"}"#,
            "not json",
            r#"{"jsonrpc":"2.0","id":9,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#,
        ],
    );
    // The notification gets no reply: 10 replies for 11 lines.
    assert_eq!(replies.len(), 10, "{replies:?}");
    assert_eq!(replies[0]["id"], 1);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "harness");
    assert!(replies[0]["result"]["capabilities"]["tools"].is_object());
    let tools = replies[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    assert_eq!(tools[0]["name"], "add");
    assert_eq!(tools[0]["description"], "Add two numbers");
    assert_eq!(tools[0]["inputSchema"]["required"][0], "a");
    assert_eq!(tools[1]["inputSchema"]["type"], "object");
    assert_eq!(replies[2]["result"]["content"][0]["text"], "5");
    assert_eq!(replies[2]["result"]["isError"], false);
    assert_eq!(replies[3]["result"]["content"][0]["text"], "{\"ok\":true}");
    assert_eq!(replies[4]["result"]["isError"], true);
    assert!(replies[4]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("tool broke"));
    assert_eq!(replies[5]["error"]["code"], -32602);
    assert_eq!(replies[6]["error"]["code"], -32601);
    assert_eq!(replies[7]["result"], serde_json::json!({}));
    assert_eq!(replies[8]["error"]["code"], -32700);
    assert!(replies[9]["result"]["protocolVersion"].as_str().unwrap() >= "2025-06-18");
}

#[test]
fn extension_tools_are_added_to_the_mcp_config_without_touching_mcp_json() {
    let env = Env::new();
    env.ok(&["init"]);
    env.ok(&["mcp", "add", "fs", "--", "npx", "server"]);
    let before = env.ws_file(".harness/mcp.json");
    write_ext(
        &env,
        "t.js",
        "export default (h) => h.tool({name: 'x', run: () => 'y'});",
    );
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    let path = arg_after(&argv, "--mcp-config");
    assert!(path.ends_with(".harness/runs/mcp-merged.json"), "{path}");
    let merged: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    // Servers in mcp.json are not attached unless enabled.
    assert!(merged["mcpServers"].get("fs").is_none(), "{merged}");
    let me = &merged["mcpServers"]["harness"];
    assert_eq!(me["args"], serde_json::json!(["mcp-serve"]));
    assert!(me["command"].as_str().unwrap().ends_with("harness"), "{me}");
    assert!(argv.contains(&"mcp__harness".to_string()), "{argv:?}");
    assert_eq!(env.ws_file(".harness/mcp.json"), before);
}

#[test]
fn extension_tools_alone_create_the_mcp_config_and_no_tools_means_no_config() {
    let env = Env::new();
    env.ok(&["init"]);
    env.ok(&["ask", "hi"]);
    assert!(!env.argv().contains(&"--mcp-config".to_string()));
    assert!(!env.argv().contains(&"--settings".to_string()));
    write_ext(
        &env,
        "t.js",
        "export default (h) => h.tool({name: 'x', run: () => 'y'});",
    );
    env.ok(&["ask", "hi"]);
    assert!(env.argv().contains(&"--mcp-config".to_string()));
    assert!(!env.argv().contains(&"--settings".to_string()));
}

#[test]
fn pre_tool_handlers_add_the_claude_hook_settings() {
    let env = Env::new();
    env.ok(&["init"]);
    write_ext(
        &env,
        "p.js",
        "export default (h) => h.on('pre_tool', () => {});",
    );
    env.ok(&["ask", "hi"]);
    let argv = env.argv();
    let settings: serde_json::Value =
        serde_json::from_str(&arg_after(&argv, "--settings")).unwrap();
    assert_eq!(settings["autoMemoryEnabled"], false);
    let hook = &settings["hooks"]["PreToolUse"][0];
    assert_eq!(hook["matcher"], "*");
    let cmd = hook["hooks"][0]["command"].as_str().unwrap();
    assert!(cmd.ends_with("harness' hook pre_tool"), "{cmd}");
    assert_eq!(hook["hooks"][0]["type"], "command");
    assert!(argv.contains(&"--setting-sources".to_string()));
    assert!(!argv.iter().any(|a| a.contains("bypass")));
}

fn hook(env: &Env, input: &str) -> (bool, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_harness"))
        .args(["hook", "pre_tool"])
        .current_dir(env.workspace())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (out.status.success(), String::from_utf8(out.stdout).unwrap())
}

#[test]
fn hook_pre_tool_allows_by_silence_and_denies_with_a_reason() {
    let env = Env::new();
    env.ok(&["init"]);
    write_ext(
        &env,
        "p.js",
        r#"export default (h) => h.on("pre_tool", (call) => {
  if (call.tool === "Bash" && call.input.command.includes("rm -rf")) return { allow: false, reason: "no rm -rf" };
  if (call.tool === "Write") return false;
  if (call.tool === "Edit") throw new Error("handler bug");
});"#,
    );
    let input = |tool: &str, input: &str| {
        format!(
            r#"{{"session_id":"s","cwd":"/x","hook_event_name":"PreToolUse","tool_name":"{tool}","tool_input":{input},"tool_use_id":"u"}}"#
        )
    };
    let (ok, out) = hook(&env, &input("Read", r#"{"file_path":"a"}"#));
    assert!(ok && out.is_empty(), "{out:?}");
    let (ok, out) = hook(&env, &input("Bash", r#"{"command":"ls"}"#));
    assert!(ok && out.is_empty(), "{out:?}");

    let (ok, out) = hook(&env, &input("Bash", r#"{"command":"rm -rf /"}"#));
    assert!(ok, "deny is still exit 0");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    assert_eq!(
        v["hookSpecificOutput"]["permissionDecisionReason"],
        "no rm -rf"
    );

    let (_, out) = hook(&env, &input("Write", "{}"));
    assert!(
        out.contains("denied by pre.js") || out.contains("denied by p.js"),
        "{out}"
    );

    // A throwing handler and unreadable input both fail closed.
    let (_, out) = hook(&env, &input("Edit", "{}"));
    assert!(out.contains("deny") && out.contains("handler bug"), "{out}");
    let (_, out) = hook(&env, "garbage");
    assert!(out.contains("deny"), "{out}");
}

#[test]
fn doctor_warns_when_the_backend_lacks_mcp_or_hooks_for_extensions() {
    let env = Env::new();
    env.ok(&["init"]);
    set_config(
        &env,
        "backend = \"mine\"\n[backends.mine]\nkind = \"jsonl-adapter\"\ncommand = [\"x\"]\n",
    );
    write_ext(
        &env,
        "t.js",
        "export default (h) => { h.tool({name: 'x', run: () => 'y'}); h.on('pre_tool', () => {}); };",
    );
    let doctor = env.ok(&["doctor"]);
    assert!(doctor.contains("extensions: t.js"), "{doctor}");
    assert!(
        doctor.contains("tools but backend mine has no MCP"),
        "{doctor}"
    );
    assert!(
        doctor.contains("pre_tool handlers but backend mine has no pre-tool hooks"),
        "{doctor}"
    );
}

fn system_prompt(env: &Env) -> String {
    flag_of(&env.argv(), "--system-prompt").to_string()
}

fn add_server(env: &Env) {
    env.ok(&["mcp", "add", "fs", "--", "npx", "server"]);
}

#[test]
fn the_default_prompt_lists_design_guides_and_loads_nothing_else() {
    let env = Env::new();
    env.ok(&["init"]);
    env.ok(&["ask", "hi"]);
    let sys = system_prompt(&env);
    assert!(
        sys.contains(
            "Load an item with `harness ctx load <name>` when the task needs it.\n- design:ui: "
        ),
        "{sys}"
    );
    assert!(sys.contains("\n- design:markdown: "), "{sys}");
    assert!(sys.contains("\n- design:egui: "), "{sys}");
    assert!(sys.contains("- Never claim something works unless you checked it."));
    assert!(!sys.contains("{{"));
    // The call may load items through Bash.
    assert!(env.argv().contains(&"Bash(harness ctx load:*)".to_string()));
}

#[test]
fn skills_rules_memory_and_servers_are_listed_and_loaded_on_demand() {
    let env = Env::new();
    env.ok(&["init"]);
    env.ok(&["skill", "new", "deploy", "--description", "How to deploy"]);
    add_server(&env);
    let ws = env.workspace();
    std::fs::write(ws.join("AGENTS.md"), "x".repeat(2001)).unwrap();
    std::fs::write(ws.join("CLAUDE.md"), "short claude rules").unwrap();
    env.ok(&["remember", "use tabs"]);

    let list = env.ok(&["ctx", "list"]);
    assert!(
        list.starts_with("Load an item with `harness ctx load <name>` when the task needs it.\n"),
        "{list}"
    );
    assert!(list.contains("- skill:deploy: How to deploy\n"), "{list}");
    assert!(list.contains("- rules:AGENTS.md: "), "{list}");
    assert!(list.contains("- mcp:fs: "), "{list}");
    // Small rules and memory stay inline, so they are not in the manifest.
    assert!(
        !list.contains("rules:CLAUDE.md") && !list.contains("- memory:"),
        "{list}"
    );

    env.ok(&["ask", "hi"]);
    let sys = system_prompt(&env);
    assert!(
        sys.contains("<file path=\"CLAUDE.md\">\nshort claude rules\n</file>"),
        "{sys}"
    );
    assert!(sys.contains("<memory>\n- use tabs\n</memory>"), "{sys}");
    assert!(!sys.contains(&"x".repeat(2001)));
    assert!(sys.contains("- rules:AGENTS.md: "), "{sys}");

    assert!(env
        .ok(&["ctx", "load", "skill:deploy"])
        .contains("description: How to deploy"));
    assert_eq!(
        env.ok(&["ctx", "load", "rules:CLAUDE.md"]),
        "short claude rules"
    );
    assert_eq!(env.ok(&["ctx", "load", "memory"]), "- use tabs\n");
    let out = env.harness(&["ctx", "load", "skill:nope"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("skill:deploy"));
}

#[test]
fn a_raised_inline_limit_moves_large_rules_into_the_prompt() {
    let env = Env::new();
    env.ok(&["init"]);
    let set = |n: u32| {
        let cfg = env.workspace().join(".harness/harness.toml");
        let text = std::fs::read_to_string(&cfg).unwrap();
        let text: Vec<String> = text
            .lines()
            .map(|l| match l.starts_with("inline_max_chars") {
                true => format!("inline_max_chars = {n}"),
                false => l.to_string(),
            })
            .collect();
        let text = text.join("\n");
        std::fs::write(&cfg, text).unwrap();
    };
    set(10);
    std::fs::write(env.workspace().join("AGENTS.md"), "twelve chars").unwrap();
    let list = env.ok(&["ctx", "list"]);
    assert!(list.contains("- rules:AGENTS.md: "), "{list}");
    set(12);
    assert!(!env.ok(&["ctx", "list"]).contains("rules:AGENTS.md"));
}

#[test]
fn every_load_is_logged_with_the_session_id() {
    let env = Env::new();
    env.ok(&["init"]);
    env.ok(&["ctx", "load", "design:ui"]);
    let log = env.ws_file(".harness/runs/context.jsonl");
    let rec: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(rec["item"], "design:ui");
    assert_eq!(rec["session_id"], "");
    assert!(rec["bytes"].as_u64().unwrap() > 1000);
    assert!(rec["ts"].as_str().unwrap().ends_with('Z'));

    // A resumed call tells its children which session they run under.
    let env = Env::flow("true");
    env.hook(1, "harness ctx load design:egui > /dev/null");
    env.ok(&["ask", "hi", "--resume", "sess-0"]);
    let log = env.ws_file(".harness/runs/context.jsonl");
    let rec: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(rec["item"], "design:egui");
    assert_eq!(rec["session_id"], "sess-0");
}

#[test]
fn design_guides_are_built_in_and_a_workspace_file_wins() {
    let env = Env::new();
    env.ok(&["init"]);
    let ui = env.ok(&["ctx", "load", "design:ui"]);
    for id in ["UI-01", "UI-50", "UI-99"] {
        assert!(ui.contains(&format!("**{id}**")), "{id}");
    }
    let lower = ui.to_lowercase();
    for word in ["prism", "slice"] {
        assert!(!lower.contains(word), "{word}");
    }
    assert!(env
        .ok(&["ctx", "load", "design:markdown"])
        .contains("**MD-01**"));
    let egui = env.ok(&["ctx", "load", "design:egui"]);
    assert!(
        egui.contains("window_fill") && egui.contains("F3F4F7"),
        "{egui}"
    );
    assert!(egui.lines().count() <= 200);

    let dir = env.workspace().join(".harness/design");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ui.md"), "my own guide\n").unwrap();
    std::fs::write(dir.join("brand.md"), "brand colours\n").unwrap();
    assert_eq!(env.ok(&["ctx", "load", "design:ui"]), "my own guide\n");
    assert_eq!(env.ok(&["ctx", "load", "design:brand"]), "brand colours\n");
    assert!(env.ok(&["ctx", "list"]).contains("- design:brand: "));
}

#[test]
fn no_mcp_server_is_attached_until_the_agent_asks_and_ask_resumes_once() {
    let env = Env::flow("true");
    add_server(&env);
    env.ok(&["mcp", "add-http", "web", "https://x.test/mcp"]);
    // The agent loads the server through Bash during its first turn.
    env.hook(1, "harness ctx load mcp:fs > \"$HARNESS_TEST_DIR/answer\"");
    env.ok(&["ask", "hi"]);
    assert_eq!(env.calls(), 2);
    assert!(!env.call(1).contains(&"--mcp-config".to_string()));
    assert_eq!(
        env.read("t/answer"),
        "mcp:fs will be enabled; end your turn and you will be resumed with it.\n"
    );
    let second = env.call(2);
    assert_eq!(flag_of(&second, "--resume"), "sess-1");
    assert_eq!(prompt_of(&second), "mcp:fs is now enabled; continue.");
    let cfg: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(flag_of(&second, "--mcp-config")).unwrap())
            .unwrap();
    let servers = cfg["mcpServers"].as_object().unwrap();
    assert_eq!(servers.keys().collect::<Vec<_>>(), ["fs"]);
    assert!(env
        .ws_file(".harness/runs/context.jsonl")
        .contains("mcp:fs"));
    // The request was consumed: the next ask does not resume.
    env.ok(&["ask", "again"]);
    assert_eq!(env.calls(), 3);
}

#[test]
fn asking_for_an_unknown_server_fails_for_the_agent() {
    let env = Env::new();
    env.ok(&["init"]);
    let out = env.harness(&["ctx", "load", "mcp:ghost"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("ghost"));
    assert!(!env.workspace().join(".harness/runs/mcp-requests").exists());
}

#[test]
fn workflow_dispatches_resume_with_a_requested_server() {
    let env = Env::flow("true");
    add_server(&env);
    env.hook(1, "harness ctx load mcp:fs > /dev/null");
    env.reply(1, "ok");
    env.ok(&["plan", "do it"]);
    assert_eq!(env.calls(), 2);
    let second = env.call(2);
    assert_eq!(prompt_of(&second), "mcp:fs is now enabled; continue.");
    assert_eq!(flag_of(&second, "--resume"), "sess-1");
    assert!(flag_of(&second, "--mcp-config").contains("mcp-enabled-fs"));
    assert!(second.contains(&"Bash(harness task add:*)".to_string()));
}

#[test]
fn chat_forces_items_into_the_next_message() {
    let env = Env::live();
    env.ok(&["skill", "new", "deploy", "--description", "How to deploy"]);
    env.ok(&["remember", "use tabs"]);
    let mut chat = env.chat(&[]);
    chat.send("/skill:deploy");
    chat.wait_for("skill:deploy will be added");
    chat.send("/memory");
    chat.wait_for("memory will be added");
    chat.send("go");
    chat.wait_for("session live-1");
    chat.send("/skill:ghost");
    chat.wait_for("error:");
    chat.finish();
    let order = env.read("t/order.log");
    assert!(order.starts_with("recv:<context name="), "{order}");
    assert_eq!(order.matches("recv:").count(), 1, "{order}");
    let raw = env.read("t/raw.log");
    let skill = raw.find("skill:deploy").expect(&raw);
    let memory = raw.find("name=\\\"memory").expect(&raw);
    assert!(skill < memory && raw.find("use tabs").unwrap() < raw.rfind("go").unwrap());
}

#[test]
fn chat_mcp_command_restarts_the_session_with_resume_and_the_server() {
    let env = Env::live();
    add_server(&env);
    let mut chat = env.chat(&[]);
    chat.send("one");
    chat.wait_for("echo one");
    chat.wait_for("session live-1");
    chat.send("/mcp:fs");
    chat.wait_for("one uncached turn");
    chat.send("two");
    chat.wait_for("echo two");
    chat.finish();
    assert_eq!(env.read("t/starts").trim(), "2");
    let first = env.call_at("t/argv.1");
    assert!(!first.contains(&"--mcp-config".to_string()));
    let second = env.call_at("t/argv.2");
    assert_eq!(flag_of(&second, "--resume"), "live-1");
    assert!(flag_of(&second, "--mcp-config").contains("mcp-enabled-fs"));
    let bad = env.chat(&[]);
    let mut bad = bad;
    bad.send("/mcp:ghost");
    bad.wait_for("error:");
    bad.finish();
}

#[test]
fn chat_resumes_with_the_server_the_agent_asked_for() {
    let env = Env::live();
    add_server(&env);
    // The request exists before the first turn ends, as if the agent had loaded the server.
    env.ok(&["ctx", "load", "mcp:fs"]);
    let mut chat = env.chat(&[]);
    chat.send("one");
    chat.wait_for("echo mcp:fs is now enabled; continue.");
    chat.finish();
    assert_eq!(env.read("t/starts").trim(), "2");
    let second = env.call_at("t/argv.2");
    assert_eq!(flag_of(&second, "--resume"), "live-1");
    assert!(flag_of(&second, "--mcp-config").contains("mcp-enabled-fs"));
}
