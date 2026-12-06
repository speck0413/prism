//! `harness run`, `ready`, `route`, `gate2`, `debrief`, `new` against a fake `claude`.
#![cfg(unix)]

use std::io::Write;
use std::path::PathBuf;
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
    /// An initialised workspace (no git) whose claude is the fake; `test` is the project's check.
    fn new(test: Option<&str>) -> Self {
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
        let mut text = std::fs::read_to_string(&cfg)
            .unwrap()
            .replace("fail_if_unavailable = true ", "fail_if_unavailable = false");
        if let Some(t) = test {
            text = harness_core::ready::set_toml(&text, "checks", "test", &format!("{t:?}"));
        }
        std::fs::write(&cfg, text).unwrap();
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
            .env("HARNESS_STATE_DIR", self.path("state"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .env("HARNESS_CLAUDE_VERSIONS", self.path("versions"))
            .env(
                "HARNESS_CATALOGUE_URL",
                format!("file://{}", self.path("catalogue.json").display()),
            );
        cmd
    }

    /// Run with `input` on stdin.
    fn with(&self, args: &[&str], input: &str) -> Output {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.with(args, "");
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

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.workspace().join(rel)).unwrap_or_default()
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
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn flag<'a>(argv: &'a [String], f: &str) -> &'a str {
    &argv[argv
        .iter()
        .position(|a| a == f)
        .unwrap_or_else(|| panic!("no {f}"))
        + 1]
}

const GOOD_RULES: &str = "# Rules\nThe parser rejects ids over 255. Keep the public API stable.\n";

#[test]
fn ready_is_silent_when_the_repo_has_what_the_work_needs() {
    let env = Env::new(Some("true"));
    env.write("CLAUDE.md", GOOD_RULES);
    let out = env.with(&["ready"], "");
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(text(&out), "", "a good repo is passed in silence");
    assert_eq!(env.calls(), 0, "no model is called");
}

#[test]
fn ready_only_says_what_is_missing_unless_asked_and_asks_nothing_else() {
    let env = Env::new(None);
    env.write("CLAUDE.md", GOOD_RULES);
    // No check anywhere: it is the one missing fact; the facts file is there.
    let out = env.with(&["ready"], "");
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let t = text(&out);
    assert!(t.contains("Missing: What command checks the work"), "{t}");
    assert!(!t.contains("What must the work do"), "{t}");
    assert!(!env.read(".harness/harness.toml").contains("make-it-pass"));
    // Asked: one question, the answer goes into harness.toml.
    let out = env.with(&["ready", "--ask"], "sh check.sh\n");
    assert!(out.status.success(), "{}", text(&out));
    assert!(env
        .read(".harness/harness.toml")
        .contains("test = \"sh check.sh\""));
    assert_eq!(
        text(&out).matches("What command").count(),
        1,
        "one question only"
    );
}

#[test]
fn ready_asks_for_facts_and_writes_them_into_the_repo_files() {
    let env = Env::new(Some("true"));
    let out = env.with(&["ready", "--ask"], "ids are 1-based\n");
    assert!(out.status.success(), "{}", text(&out));
    assert!(env.read("docs/spec.md").contains("- ids are 1-based"));
    assert!(env
        .read("docs/spec.md")
        .contains("Facts the code does not show"));
    // Now it is silent.
    assert_eq!(text(&env.with(&["ready"], "")), "");
}

#[test]
fn a_bug_check_is_run_and_shown_failing_before_any_agent_starts() {
    let env = Env::new(Some("echo PARSER-REJECTS-300; exit 1"));
    env.write("CLAUDE.md", GOOD_RULES);
    let out = env.with(&["ready", "--bug"], "");
    let t = text(&out);
    assert!(out.status.success(), "{t}");
    assert!(
        t.contains("fails now, as it should") && t.contains("PARSER-REJECTS-300"),
        "{t}"
    );
    assert_eq!(env.calls(), 0);
    // A check that passes cannot show the bug: it becomes the missing fact.
    let green = Env::new(Some("true"));
    green.write("CLAUDE.md", GOOD_RULES);
    let out = green.with(&["ready", "--bug"], "");
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out).contains("does not fail now"), "{}", text(&out));
}

fn testbench(neg_body: &str) -> Env {
    let env = Env::new(Some("grep -q GOOD \"$DUT\""));
    env.write("CLAUDE.md", GOOD_RULES);
    env.write("ref/good.sv", "GOOD design\n");
    env.write("bad/stub.sv", neg_body);
    let cfg = env.workspace().join(".harness/harness.toml");
    let mut t = std::fs::read_to_string(&cfg).unwrap();
    t = harness_core::ready::set_toml(&t, "ready", "reference", "\"ref/good.sv\"");
    t = harness_core::ready::set_toml(&t, "ready", "negative", "[\"bad\"]");
    std::fs::write(&cfg, t).unwrap();
    env
}

#[test]
fn the_two_sided_gate_passes_the_reference_and_fails_the_designs_it_must_reject() {
    let env = testbench("empty stub\n");
    let out = env.with(&["gate2"], "");
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("fails bad/stub.sv, as it should"),
        "{}",
        text(&out)
    );
    // A testbench that accepts the stub proves nothing.
    let lax = testbench("GOOD enough\n");
    let out = lax.with(&["gate2"], "");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out).contains("accept a broken design"),
        "{}",
        text(&out)
    );
}

#[test]
fn a_testbench_with_no_known_good_design_is_unfrozen_and_never_passes() {
    let env = Env::new(Some("true"));
    let out = env.with(&["ready", "--testbench", "--ask"], "\n\n\n");
    let _ = out;
    assert!(env.read("docs/assumptions.md").contains("UNFROZEN"));
    let out = env.with(&["gate2"], "");
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out).contains("UNFROZEN"), "{}", text(&out));
}

#[test]
fn routing_is_small_with_a_check_medium_without_and_hides_model_names() {
    let env = Env::new(Some("true"));
    let out = env.ok(&["route"]);
    assert!(out.contains("small model"), "{out}");
    assert!(
        !out.contains("haiku"),
        "models are hidden by default: {out}"
    );
    let bare = Env::new(None);
    assert!(bare.ok(&["route"]).contains("medium"));
    assert!(env.ok(&["route", "--blind"]).contains("testbench"));
    assert_eq!(env.calls(), 0, "routing calls no model");
}

#[test]
fn the_users_words_reach_the_agent_unchanged_with_the_search_line_and_the_run_is_judged_by_the_check(
) {
    let env = Env::new(Some("test -f built"));
    env.write("CLAUDE.md", GOOD_RULES);
    env.hook(1, "touch built");
    let words = "fix the parser, it rejects ids {{over}} 255";
    env.ok(&["run", words]);
    assert!(env.stdin(1).contains(words), "{}", env.stdin(1));
    assert!(env
        .stdin(1)
        .contains("search the codebase for the same pattern"));
    assert_eq!(env.calls(), 1);
    assert!(
        flag(&env.call(1), "--model").contains("haiku"),
        "{:?}",
        env.call(1)
    );
}

#[test]
fn a_failed_check_goes_up_one_rung_in_a_fresh_session_with_a_handoff() {
    let env = Env::new(Some("echo STILL-RED; test -f built"));
    env.write("CLAUDE.md", GOOD_RULES);
    env.hook(2, "touch built");
    env.ok(&["run", "make it work"]);
    assert_eq!(env.calls(), 2);
    assert!(flag(&env.call(1), "--model").contains("haiku"));
    assert!(flag(&env.call(2), "--model").contains("sonnet"));
    assert!(
        !env.call(2).contains(&"--resume".to_string()),
        "a fresh session"
    );
    let p = env.stdin(2);
    assert!(p.contains("make it work") && p.contains("STILL-RED"), "{p}");
}

#[test]
fn a_green_check_the_agent_got_by_editing_the_tests_does_not_count() {
    let env = Env::new(Some("true"));
    env.write("CLAUDE.md", GOOD_RULES);
    env.write("tests/a.test.js", "expect(1).toBe(2)\n");
    env.hook(1, "echo 'expect(1).toBe(1)' > tests/a.test.js");
    let out = env.with(&["run", "make the tests pass"], "");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(
        text(&out).contains("changed tests that existed"),
        "{}",
        text(&out)
    );
    assert_eq!(env.calls(), 1, "no escalation on a mechanical failure");
    // Writing tests is the job that may change them.
    let w = Env::new(Some("true"));
    w.write("CLAUDE.md", GOOD_RULES);
    w.write("tests/a.test.js", "old\n");
    w.hook(1, "echo new > tests/a.test.js");
    w.ok(&["run", "--unfrozen", "write tests"]);
}

#[test]
fn a_blind_run_hides_the_folders_from_every_command_and_from_read() {
    let env = Env::new(Some("true"));
    env.write("CLAUDE.md", GOOD_RULES);
    env.write("rtl/dut.sv", "module dut;\n");
    env.ok(&["run", "--blind", "write the testbench"]);
    let argv = env.call(1);
    let settings = flag(&argv, "--settings");
    let v: serde_json::Value = serde_json::from_str(settings).unwrap();
    let deny = v["sandbox"]["filesystem"]["denyRead"].as_array().unwrap();
    assert!(
        deny.iter().any(|d| d.as_str().unwrap().ends_with("/rtl")),
        "{settings}"
    );
    assert!(
        deny.iter().any(|d| d.as_str().unwrap().ends_with("/src")),
        "{settings}"
    );
    assert!(
        argv.iter().any(|a| a.contains("Read(./rtl/**)")),
        "{argv:?}"
    );
    // Blind work starts on the medium model.
    assert!(flag(&argv, "--model").contains("sonnet"));
}

#[test]
fn a_follow_up_continues_the_session_and_a_debrief_line_goes_to_the_rules_file() {
    let env = Env::new(None);
    env.write("CLAUDE.md", GOOD_RULES);
    env.ok(&["run", "first"]);
    env.ok(&["run", "--continue", "second"]);
    assert_eq!(flag(&env.call(2), "--resume"), "sess-1");
    let out = env.with(&["debrief"], "bump REGMAP_VERSION on every map change\n");
    assert!(out.status.success(), "{}", text(&out));
    assert!(env
        .read("CLAUDE.md")
        .ends_with("- bump REGMAP_VERSION on every map change\n"));
}

#[test]
fn the_wizard_shows_the_prompt_it_sends_counts_its_use_and_gates_nothing() {
    let env = Env::new(Some("echo RED; exit 1"));
    env.write("CLAUDE.md", GOOD_RULES);
    let out = env.with(&["new"], "3\nthe parser rejects 300\nn\n");
    let t = text(&out);
    assert!(
        t.contains("What are you doing today?") && t.contains("Fix a bug"),
        "{t}"
    );
    assert!(
        t.contains("the parser rejects 300") && t.contains("Reproduce it first"),
        "{t}"
    );
    assert_eq!(env.calls(), 0, "n stopped it before any call");
    assert!(env.read(".harness/flows-used.json").contains("\"used\": 1"));
    // Typing freely is allowed and counted as a skip.
    let env = Env::new(Some("true"));
    env.write("CLAUDE.md", GOOD_RULES);
    let out = env.with(&["new"], "0\njust do it\n\n");
    assert!(out.status.success(), "{}", text(&out));
    assert!(env.stdin(1).contains("just do it"), "{}", env.stdin(1));
    assert!(env
        .read(".harness/flows-used.json")
        .contains("\"skipped\": 1"));
}
