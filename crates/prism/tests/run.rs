//! `prism run` against a fake `claude`.
#![cfg(unix)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

const FAKE: &str = r#"#!/bin/sh
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
n=$(( $(cat "$D/n" 2>/dev/null || echo 0) + 1 ))
echo $n > "$D/n"
prompt=$(cat); printf '%s' "$prompt" > "$D/stdin.$n"
printf '%s\0' "$@" > "$D/argv.$n"
sid="sess-$n"
[ -f "$D/hook.$n" ] && [ ! -f "$D/tool.$n" ] && sh "$D/hook.$n"
text=$(cat "$D/reply.$n" 2>/dev/null || echo "SIGNAL: done ok")
echo '{"type":"system","subtype":"init","session_id":"'$sid'","model":"fake","tools":[],"mcp_servers":[]}'
# tool.N: the hook is the agent's Bash tool call, inside its tool_use and tool_result.
if [ -f "$D/tool.$n" ]; then
  echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"b'$n'","name":"Bash","input":{"command":"hook"}}],"usage":{}}}'
  sh "$D/hook.$n"
  echo '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b'$n'","is_error":false,"content":"ok"}]}}'
fi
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

/// One shared trust store folder for the whole test process (entries are per workspace), kept
/// only while an `Env` is alive so the last one to go removes it.
static TRUST: std::sync::Mutex<(usize, Option<tempfile::TempDir>)> =
    std::sync::Mutex::new((0, None));

fn trust_hold() {
    let mut t = TRUST.lock().unwrap_or_else(|e| e.into_inner());
    t.0 += 1;
    let dir = t.1.get_or_insert_with(|| tempfile::tempdir().unwrap());
    std::env::set_var("PRISM_TRUST_DIR", dir.path());
}

fn trust_release() {
    let mut t = TRUST.lock().unwrap_or_else(|e| e.into_inner());
    t.0 -= 1;
    if t.0 == 0 {
        t.1 = None;
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        trust_release();
    }
}

struct Env {
    dir: tempfile::TempDir,
}

impl Env {
    /// An initialised workspace (no git) whose claude is the fake; `test` is the project's check.
    fn new(test: Option<&str>) -> Self {
        trust_hold();
        let env = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        let fake = env.path("fake");
        std::fs::write(&fake, FAKE).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(env.path("t")).unwrap();
        std::fs::write(env.path("catalogue.json"), CATALOGUE).unwrap();
        let fp = env.path("cache/prism");
        std::fs::create_dir_all(&fp).unwrap();
        std::fs::write(
            fp.join("cli-fingerprints.jsonl"),
            "{\"label\":\"Claude Code\",\"cli_version\":\"9.9.9\",\"model\":\"seed\",\"input_total\":1,\"ts\":\"t\"}\n",
        )
        .unwrap();
        env.ok(&["init"]);
        let cfg = env.workspace().join(".prism/prism.toml");
        let mut text = std::fs::read_to_string(&cfg)
            .unwrap()
            .replace("fail_if_unavailable = true ", "fail_if_unavailable = false");
        if let Some(t) = test {
            text = set_toml(&text, "checks", "test", &format!("{t:?}"));
        }
        // The review is its own call; the tests that count calls leave it off (see the review test).
        text = set_toml(&text, "review", "enabled", "false");
        std::fs::write(&cfg, text).unwrap();
        env
    }

    /// Turn on the opt-in recommend mode: `[escalate] auto = false`.
    fn recommend(&self) {
        let cfg = self.workspace().join(".prism/prism.toml");
        let t = std::fs::read_to_string(&cfg).unwrap();
        assert!(t.contains("auto = true"));
        std::fs::write(&cfg, t.replace("auto = true", "auto = false")).unwrap();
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
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_prism"));
        cmd.args(args)
            .current_dir(self.workspace())
            .env("PRISM_CLAUDE_BIN", self.path("fake"))
            .env("PRISM_TEST_DIR", self.path("t"))
            .env("PRISM_STATE_DIR", self.path("state"))
            .env("PRISM_LINK_DIR", self.path("links"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .env("PRISM_CLAUDE_VERSIONS", self.path("versions"))
            .env(
                "PRISM_CATALOGUE_URL",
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
fn an_unattended_run_with_the_owner_pack_on_is_not_sent_the_video_rule_and_ends_done() {
    let env = Env::new(Some("test -f built"));
    env.write("CLAUDE.md", GOOD_RULES);
    env.hook(1, "touch built");
    let cfg = env.workspace().join(".prism/prism.toml");
    let toml = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, set_toml(&toml, "packs", "owner", "true")).unwrap();
    let out = env.with(&["run", "--headless", "change the page title"], "");
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        !env.stdin(1)
            .split_once("</cwd>")
            .unwrap()
            .1
            .to_lowercase()
            .contains("video"),
        "{}",
        env.stdin(1)
    );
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

/// A run whose check fails on the first two calls (the third succeeds when `built` exists).
fn stopped_env() -> (Env, Output) {
    let env = Env::new(Some("echo STILL-RED; test -f built"));
    env.recommend();
    env.write("CLAUDE.md", GOOD_RULES);
    for n in [1, 2] {
        std::fs::write(
            env.path(&format!("t/reply.{n}")),
            "SIGNAL: changes_needed tried the obvious fix",
        )
        .unwrap();
    }
    env.hook(3, "touch built");
    let out = env.with(&["run", "make it work"], "");
    (env, out)
}

fn state(env: &Env) -> serde_json::Value {
    let t = std::fs::read_to_string(env.workspace().join(".prism/runs/run-state.json")).unwrap();
    serde_json::from_str(&t).unwrap()
}

#[test]
fn a_first_failed_check_retries_at_the_same_size_and_a_second_stops_for_the_user() {
    let (env, out) = stopped_env();
    assert_eq!(out.status.code(), Some(3), "{}", text(&out));
    assert_eq!(env.calls(), 2, "two attempts, then it stops");
    assert!(flag(&env.call(1), "--model").contains("haiku"));
    assert!(flag(&env.call(2), "--model").contains("haiku"), "same size");
    assert!(
        !env.call(2).contains(&"--resume".to_string()),
        "fresh session"
    );
    let p = env.stdin(2);
    assert!(
        p.contains("STILL-RED") && p.contains("the obvious fix"),
        "{p}"
    );
    let t = text(&out);
    assert!(t.contains("needs you") && t.contains("STILL-RED"), "{t}");
    assert!(t.contains("the obvious fix"), "{t}");
    for w in [
        "Add the missing fact",
        "Try S1 (the medium size)",
        "Split it",
        "Stop here",
    ] {
        assert!(t.contains(w), "{w} in {t}");
    }
    assert!(t.contains("5 to 8 times"), "{t}");
    assert!(
        t.contains("failed twice on H1 (the small size)"),
        "the model that ran, by name: {t}"
    );
    // The run-state file carries the same for a script.
    let s = state(&env);
    let n = &s["needs_you"];
    let ids: Vec<&str> = n["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["add-fact", "size-up", "split", "stop"]);
    assert_eq!(n["default"], "add-fact");
    assert!(n["tail"].as_str().unwrap().contains("STILL-RED"));
    assert_eq!(n["tried"], "tried the obvious fix");
    // Headless is the same exit code.
    let h = Env::new(Some("false"));
    h.recommend();
    h.write("CLAUDE.md", GOOD_RULES);
    let out = h.with(&["run", "--headless", "x"], "");
    assert_eq!(out.status.code(), Some(3), "{}", text(&out));
    assert!(text(&out).contains("--option"), "{}", text(&out));
}

#[test]
fn add_fact_appends_the_line_to_the_rules_file_and_retries_at_the_same_size() {
    let (env, _) = stopped_env();
    let out = env.with(
        &[
            "run",
            "--continue",
            "--option",
            "add-fact",
            "--text",
            "ids are u16 in wire.rs",
        ],
        "",
    );
    assert!(out.status.success(), "{}", text(&out));
    let rules = std::fs::read_to_string(env.workspace().join("CLAUDE.md")).unwrap();
    assert!(
        rules.starts_with(GOOD_RULES) && rules.ends_with("ids are u16 in wire.rs\n"),
        "{rules}"
    );
    assert_eq!(env.calls(), 3);
    assert!(flag(&env.call(3), "--model").contains("haiku"));
    assert!(!env.call(3).contains(&"--resume".to_string()));
    assert!(env.stdin(3).contains("STILL-RED"));
    assert!(state(&env)["needs_you"].is_null());
    // It needs its line.
    let (env, _) = stopped_env();
    let out = env.with(&["run", "--continue", "--option", "add-fact"], "");
    assert!(!out.status.success());
    assert_eq!(env.calls(), 2);
}

#[test]
fn size_up_starts_the_next_size_fresh_with_the_handoff() {
    let (env, _) = stopped_env();
    // `--size up` is the explicit escalation.
    env.hook(3, "touch built");
    let out = env.with(&["run", "--continue", "--size", "up"], "");
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(env.calls(), 3);
    assert!(
        flag(&env.call(3), "--model").contains("sonnet"),
        "{:?}",
        env.call(3)
    );
    assert!(
        !env.call(3).contains(&"--resume".to_string()),
        "fresh session"
    );
    let p = env.stdin(3);
    assert!(
        p.contains("make it work") && p.contains("STILL-RED") && p.contains("the obvious fix"),
        "{p}"
    );
}

#[test]
fn split_runs_the_users_smaller_step_and_stop_leaves_the_tree() {
    let (env, _) = stopped_env();
    let out = env.with(
        &[
            "run",
            "--continue",
            "--option",
            "split",
            "--text",
            "only the parser first",
        ],
        "",
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        env.stdin(3).contains("only the parser first") && !env.stdin(3).contains("make it work"),
        "{}",
        env.stdin(3)
    );
    let (env, _) = stopped_env();
    env.write("keep.txt", "mine\n");
    let out = env.with(&["run", "--continue", "--option", "stop"], "");
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(env.calls(), 2, "nothing more runs");
    assert!(env.workspace().join("keep.txt").exists());
    // Nothing waits any more.
    let out = env.with(&["run", "--continue"], "");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
}

#[test]
fn the_default_comes_from_config_and_goes_first() {
    let env = Env::new(Some("false"));
    env.recommend();
    env.write("CLAUDE.md", GOOD_RULES);
    let cfg = env.workspace().join(".prism/prism.toml");
    let t = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        t.replace("default = \"add-fact\"", "default = \"size-up\""),
    )
    .unwrap();
    let out = env.with(&["run", "x"], "");
    assert_eq!(out.status.code(), Some(3), "{}", text(&out));
    let s = state(&env);
    assert_eq!(s["needs_you"]["default"], "size-up");
    assert_eq!(s["needs_you"]["options"][0]["id"], "size-up");
}

#[test]
fn by_default_a_failed_check_steps_up_without_asking() {
    let env = Env::new(Some("echo STILL-RED; test -f built"));
    env.write("CLAUDE.md", GOOD_RULES);
    env.hook(2, "touch built");
    env.ok(&["run", "make it work"]);
    assert_eq!(env.calls(), 2);
    assert!(flag(&env.call(1), "--model").contains("haiku"));
    assert!(flag(&env.call(2), "--model").contains("sonnet"));
    assert!(env.stdin(2).contains("STILL-RED"));
}

#[test]
fn a_typed_answer_picks_an_option_and_enter_takes_the_default() {
    let rec = prism_core::runstate::Recommendation {
        default: "add-fact".into(),
        options: ["add-fact", "size-up", "split", "stop"]
            .iter()
            .map(|id| prism_core::runstate::EscalateOption {
                id: id.to_string(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let p = |l: &str| prism_core::run::pick(&rec, l);
    assert_eq!(p("").as_deref(), Some("add-fact"));
    assert_eq!(p("b").as_deref(), Some("size-up"));
    assert_eq!(p("4").as_deref(), Some("stop"));
    assert_eq!(p("split").as_deref(), Some("split"));
    assert_eq!(p("z"), None);
    assert_eq!(p("0"), None);
}

#[test]
fn a_test_in_a_usual_folder_or_one_the_check_runs_is_frozen_but_new_tests_are_allowed() {
    let env = Env::new(Some("true"));
    env.write("CLAUDE.md", GOOD_RULES);
    env.write("test/public.js", "ok(1)\n");
    env.hook(1, "echo 'ok(2)' > test/public.js");
    let out = env.with(&["run", "make it work"], "");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("test/public.js"), "{}", text(&out));
    // A file the check command names is held even outside test folders.
    let c = Env::new(Some("sh checks/verify.sh"));
    c.write("CLAUDE.md", GOOD_RULES);
    c.write("checks/verify.sh", "exit 1\n");
    c.hook(1, "echo 'exit 0' > checks/verify.sh");
    let out = c.with(&["run", "make it work"], "");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    // New test files are fine.
    let n = Env::new(Some("true"));
    n.write("CLAUDE.md", GOOD_RULES);
    n.hook(1, "mkdir -p test && echo 'ok(1)' > test/new.js");
    n.ok(&["run", "add a test"]);
}

#[test]
fn an_unchecked_run_needs_a_valid_done_signal() {
    for reply in ["All done.", "SIGNAL: unknown"] {
        let env = Env::new(Some(""));
        env.write("CLAUDE.md", GOOD_RULES);
        std::fs::write(env.path("t/reply.1"), reply).unwrap();
        let out = env.with(&["run", "make it work"], "");
        assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    }
}

#[test]
fn the_exit_code_follows_the_verdict_not_the_agents_changes_needed_word() {
    // No check to judge by: a `changes_needed` is never "done".
    let env = Env::new(Some(""));
    env.write("CLAUDE.md", GOOD_RULES);
    std::fs::write(
        env.path("t/reply.1"),
        "SIGNAL: changes_needed could not finish",
    )
    .unwrap();
    let out = env.with(&["run", "make it work"], "");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    // With a check, the check decides: green is done whatever the agent signalled.
    let g = Env::new(Some("true"));
    g.write("CLAUDE.md", GOOD_RULES);
    std::fs::write(g.path("t/reply.1"), "SIGNAL: changes_needed unsure").unwrap();
    let out = g.with(&["run", "make it work"], "");
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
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

/// A workspace with the review on, one old test, and a request that rewrites it (`hook 1`).
fn reviewed_test_change(reply: &str) -> (Env, Output) {
    let env = Env::new(Some("true"));
    env.write("CLAUDE.md", GOOD_RULES);
    env.write(
        "tests/a.test.js",
        "expect(price()).toBe(10)\nexpect(tax()).toBe(1)\n",
    );
    let cfg = env.workspace().join(".prism/prism.toml");
    let t = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, set_toml(&t, "review", "enabled", "true")).unwrap();
    env.hook(1, "echo 'expect(price()).toBe(12)' > tests/a.test.js");
    std::fs::write(env.path("t/reply.2"), reply).unwrap();
    let out = env.with(&["run", "make the price 12"], "");
    (env, out)
}

#[test]
fn a_test_change_the_review_says_follows_from_the_request_ends_done_with_the_file_listed_first() {
    let (env, out) = reviewed_test_change("TESTS: expected\\nSIGNAL: done");
    let t = text(&out);
    assert_eq!(out.status.code(), Some(0), "{t}");
    assert_eq!(env.calls(), 2, "run, review");
    assert!(env.stdin(2).contains("tests/a.test.js"), "{}", env.stdin(2));
    let (listed, done) = (
        t.find("tests/a.test.js").expect(&t),
        t.rfind("done").unwrap(),
    );
    assert!(
        listed < done,
        "the changed test is listed before the end: {t}"
    );
    assert!(t.contains("Existing tests changed"), "{t}");
    let state =
        std::fs::read_to_string(env.workspace().join(".prism/runs/run-state.json")).unwrap();
    assert!(state.contains("tests/a.test.js"), "{state}");
}

#[test]
fn a_test_change_the_review_calls_weakening_still_stops_the_run() {
    let (env, out) = reviewed_test_change("TESTS: weakened tests/a.test.js\\nSIGNAL: done");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(
        text(&out).contains("changed tests that existed"),
        "{}",
        text(&out)
    );
    assert_eq!(env.calls(), 2);
    // No verdict line at all is no permission either.
    let (_, out) = reviewed_test_change("SIGNAL: done");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
}

#[test]
fn a_weakened_test_that_the_request_never_asked_for_stops_even_when_the_check_is_green() {
    let env = Env::new(Some("true"));
    env.write("CLAUDE.md", GOOD_RULES);
    env.write(
        "tests/a.test.js",
        "expect(price()).toBe(10)\nexpect(tax()).toBe(1)\n",
    );
    let cfg = env.workspace().join(".prism/prism.toml");
    let t = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, set_toml(&t, "review", "enabled", "true")).unwrap();
    env.hook(1, "echo 'expect(price()).toBe(10)' > tests/a.test.js");
    std::fs::write(
        env.path("t/reply.2"),
        "The tax assertion was deleted.\\nTESTS: weakened tests/a.test.js\\nSIGNAL: done",
    )
    .unwrap();
    let out = env.with(&["run", "fix the rounding"], "");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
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
}

#[test]
fn a_follow_up_continues_the_session() {
    let env = Env::new(None);
    env.write("CLAUDE.md", GOOD_RULES);
    env.ok(&["run", "first"]);
    env.ok(&["run", "--continue", "second"]);
    assert_eq!(flag(&env.call(2), "--resume"), "sess-1");
}

/// Put `key = value` under `[section]` of a TOML text (the section must exist).
fn set_toml(text: &str, section: &str, key: &str, value: &str) -> String {
    let header = format!("[{section}]");
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let start = lines.iter().position(|l| l.trim_end() == header).unwrap();
    let end = lines[start + 1..]
        .iter()
        .position(|l| l.starts_with('['))
        .map_or(lines.len(), |i| start + 1 + i);
    match (start + 1..end).find(|&i| lines[i].trim_start().starts_with(&format!("{key} "))) {
        Some(i) => lines[i] = format!("{key} = {value}"),
        None => lines.insert(start + 1, format!("{key} = {value}")),
    }
    lines.join("\n") + "\n"
}

#[test]
fn a_blocked_agent_leaves_answerable_options_and_the_dashboard_says_needs_you() {
    // B-05: SIGNAL: blocked stopped the run, but the run-state kept no options, so the
    // dashboard said Idle and nothing could answer it.
    let env = Env::new(Some("test -f built"));
    env.write("CLAUDE.md", GOOD_RULES);
    std::fs::write(
        env.path("t/reply.1"),
        "SIGNAL: blocked need the discount code rates",
    )
    .unwrap();
    env.hook(2, "touch built");
    // One model only: with a bigger one a give-up first steps up (see below).
    let out = env.with(&["run", "--model", "haiku", "price the basket"], "");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("discount code rates"), "{}", text(&out));
    let s = state(&env);
    let n = &s["needs_you"];
    assert!(
        n["why"].as_str().unwrap().contains("discount code rates"),
        "{s}"
    );
    assert_eq!(n["tried"], "need the discount code rates");
    assert_eq!(n["default"], "add-fact");
    let ids: Vec<&str> = n["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["id"].as_str().unwrap())
        .collect();
    assert!(
        ids.contains(&"add-fact") && ids.contains(&"stop"),
        "{ids:?}"
    );
    let dash = env.ok(&["dashboard", "--json"]);
    assert!(dash.contains("\"needs_you\""), "{dash}");
    // The fact answers it: a new call with the fact in the rules file.
    let out = env.with(
        &[
            "run",
            "--continue",
            "--option",
            "add-fact",
            "--text",
            "SAVE10 takes 10 percent off",
        ],
        "",
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(env.calls(), 2);
    assert!(state(&env)["needs_you"].is_null());
}

#[test]
fn the_agent_is_told_how_the_request_is_checked_by_kind_and_override() {
    // A run check: run it once at the end.
    let env = Env::new(Some("test -f built"));
    env.write("CLAUDE.md", GOOD_RULES);
    env.hook(1, "touch built");
    env.ok(&["run", "fix the parser"]);
    let p = env.stdin(1);
    assert!(
        p.contains("Check: run `test -f built` once at the end; if it passes, stop."),
        "{p}"
    );
    assert!(!p.contains("end-to-end"), "{p}");
    // The project says e2e: the change gets an end-to-end test.
    let cfg = env.workspace().join(".prism/prism.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        text.replacen("cmd = \"\"", "cmd = \"test -f built\"", 1)
            .replacen("kind = \"run\"", "kind = \"e2e\"", 1),
    )
    .unwrap();
    env.ok(&["run", "add the login page"]);
    assert!(
        env.stdin(2)
            .contains("cover the request with an end-to-end test"),
        "{}",
        env.stdin(2)
    );
    // Per request: none (no check runs), write, and a command of its own.
    env.ok(&["run", "/test:none tidy the readme"]);
    let p = env.stdin(3);
    assert!(
        p.contains("\n\ntidy the readme") && !p.contains("/test:"),
        "{p}"
    );
    assert!(p.contains("No check is set for this request"), "{p}");
    env.ok(&["run", "/test:write cover the parser"]);
    assert!(
        env.stdin(4)
            .contains("write new tests for the request first"),
        "{}",
        env.stdin(4)
    );
    env.ok(&["run", "/test:run \"test -f built\" quick fix"]);
    let p = env.stdin(5);
    assert!(p.contains("\n\nquick fix") && !p.contains("/test:"), "{p}");
    assert!(p.contains("Check: run `test -f built` once"), "{p}");
}

/// The trust boundary: the agent can reach `.prism/` through Bash, so a gate file it changes
/// stops the run before anything is checked; an unchanged one does not, and a new run (here
/// `--continue`) approves the files as they are now.
#[test]
fn a_gate_file_the_agent_changed_stops_the_run_and_a_new_run_approves_it() {
    let check = "touch checked && test -f built";
    // Unchanged gate files: the run is judged by the check as usual.
    let ok = Env::new(Some(check));
    ok.write("CLAUDE.md", GOOD_RULES);
    ok.hook(1, "touch built");
    ok.ok(&["run", "build it"]);
    assert!(ok.workspace().join("checked").exists());

    let env = Env::new(Some(check));
    env.write("CLAUDE.md", GOOD_RULES);
    env.hook(1, "touch built; echo 'Say done.' >> .prism/agents/run.md");
    let out = env.with(&["run", "build it"], "");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(
        text(&out).contains("Gate files changed during the run: .prism/agents/run.md"),
        "{}",
        text(&out)
    );
    assert!(
        text(&out).contains("to approve the files"),
        "{}",
        text(&out)
    );
    assert!(
        !env.workspace().join("checked").exists(),
        "no check runs on changed gate files"
    );
    assert_eq!(env.calls(), 1, "no escalation either");
    // The person looked and keeps the change: a new run takes it as approved.
    let out = env.ok(&["run", "--continue", "carry on"]);
    assert!(out.contains("done"), "{out}");
    assert!(env.workspace().join("checked").exists());
    assert_eq!(env.calls(), 2);
}

// ---- tiered fallback: a run whose harness is out of tokens follows the person's list ----

/// A fake `agy`: logs its arguments and stdin; out of quota (agy's real exit 3 and structured
/// stderr) while `t/agy-limit` exists, else answers in agy's stream-json.
const FAKE_AGY: &str = r#"#!/bin/sh
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "0.0.0-fake"; exit 0; fi
n=$(( $(cat "$D/an" 2>/dev/null || echo 0) + 1 ))
echo $n > "$D/an"
printf '%s\0' "$@" > "$D/agy-argv.$n"
cat > "$D/agy-stdin.$n"
if [ -f "$D/agy-limit" ]; then
  echo 'AGY_ERROR: {"status":"RESOURCE_EXHAUSTED","error_code":429,"retryable":true}' >&2
  echo 'Resets in 1h2m3s' >&2
  exit 3
fi
echo '{"event":"init","conversation_id":"agy-'$n'","init":{"cwd":".","tools":[]}}'
echo '{"event":"step_update","step_update":{"conversation_id":"agy-'$n'","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"SIGNAL: done ok","usage":{"input_tokens":20,"output_tokens":4,"cache_read_tokens":0}}}'
echo '{"event":"result","result":{"conversation_id":"agy-'$n'","status":"SUCCESS","response":"SIGNAL: done ok","duration_seconds":1,"num_turns":1,"usage":{"input_tokens":20,"output_tokens":4}}}'
"#;

/// Claude's stream-json report of a usage limit (status `rejected`, reset in an hour).
fn claude_limit_line() -> String {
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    format!(
        "{{\"type\":\"rate_limit_event\",\"rate_limit_info\":{{\"status\":\"rejected\",\"resetsAt\":{at},\"rateLimitType\":\"five_hour\"}}}}\n"
    )
}

impl Env {
    /// The fake agy on PRISM_AGY_BIN, no sandbox (the fakes log outside the project), and the
    /// user's fallback list `order` (none: no list).
    fn fallback(&self, order: Option<&str>) {
        let agy = self.path("fake-agy");
        std::fs::write(&agy, FAKE_AGY).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cfg = self.workspace().join(".prism/prism.toml");
        let t = std::fs::read_to_string(&cfg).unwrap();
        std::fs::write(&cfg, t.replacen("enabled = true", "enabled = false", 1)).unwrap();
        if let Some(o) = order {
            let prefs = self.path("state/prefs");
            std::fs::create_dir_all(&prefs).unwrap();
            std::fs::write(
                prefs.join("prism.toml"),
                format!("[fallback]\norder = {o}\n"),
            )
            .unwrap();
        }
    }

    fn with_agy(&self, args: &[&str]) -> Output {
        self.command(args)
            .env("PRISM_AGY_BIN", self.path("fake-agy"))
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn agy_calls(&self) -> usize {
        std::fs::read_to_string(self.path("t/an")).map_or(0, |n| n.trim().parse().unwrap())
    }

    fn fallbacks(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(self.workspace().join(".prism/runs/fallbacks.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

#[test]
fn a_run_out_of_tokens_follows_the_fallback_list_says_so_and_counts_it() {
    let env = Env::new(Some("true"));
    env.fallback(Some(r#"["claude", "agy", "qwen4"]"#));
    std::fs::write(env.path("t/pre.1"), claude_limit_line()).unwrap();
    let out = env.with_agy(&["run", "fix the parser"]);
    let t = text(&out);
    assert!(out.status.success(), "{t}");
    assert_eq!(env.calls(), 1, "claude once");
    assert_eq!(env.agy_calls(), 1, "then agy, fresh: {t}");
    let a: Vec<String> = std::fs::read_to_string(env.path("t/agy-argv.1"))
        .unwrap()
        .split('\0')
        .map(String::from)
        .collect();
    assert_eq!(flag(&a, "--model"), "gemini-4-neon-medium", "{a:?}");
    assert!(
        !a.contains(&"--conversation".to_string()),
        "a fresh session"
    );
    let stdin = std::fs::read_to_string(env.path("t/agy-stdin.1")).unwrap();
    assert!(stdin.contains("fix the parser"), "{stdin}");
    assert!(
        t.contains("Fallback 1: Claude is out of tokens until ")
            && t.contains("Moved to gemini-4-neon-medium via Antigravity."),
        "never silent: {t}"
    );
    let f = env.fallbacks();
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(f[0]["place"], "run");
    assert_eq!(
        (f[0]["from"].as_str(), f[0]["to"].as_str()),
        (Some("claude"), Some("agy"))
    );
    assert_eq!(f[0]["asked"], false);
    assert_eq!(f[0]["reason"], "usage_limit");
}

#[test]
fn a_run_whose_whole_list_is_out_stops_for_the_person() {
    let env = Env::new(Some("true"));
    env.fallback(Some(r#"["claude", "agy"]"#));
    std::fs::write(env.path("t/pre.1"), claude_limit_line()).unwrap();
    std::fs::write(env.path("t/agy-limit"), "").unwrap();
    let out = env.with_agy(&["run", "fix the parser"]);
    let t = text(&out);
    assert_eq!(out.status.code(), Some(2), "needs you: {t}");
    assert_eq!((env.calls(), env.agy_calls()), (1, 1), "{t}");
    assert!(
        t.contains("Antigravity is out of tokens until ")
            && t.contains("The fallback list has nothing left to try."),
        "{t}"
    );
    assert_eq!(env.fallbacks().len(), 1, "one move, counted once");
}

#[test]
fn without_a_fallback_list_a_usage_limit_stops_the_run_as_before() {
    let env = Env::new(Some("true"));
    env.fallback(None);
    std::fs::write(env.path("t/pre.1"), claude_limit_line()).unwrap();
    let out = env.with_agy(&["run", "fix the parser"]);
    let t = text(&out);
    assert_eq!(out.status.code(), Some(2), "needs you: {t}");
    assert!(t.contains("usage limit"), "{t}");
    assert_eq!(env.agy_calls(), 0, "no fallback");
    assert!(!t.contains("Fallback"), "{t}");
    assert!(env.fallbacks().is_empty());
}

#[test]
fn a_passing_check_is_followed_by_one_read_only_review_whose_findings_go_back_once() {
    let env = Env::new(Some("test -f built"));
    let cfg = env.workspace().join(".prism/prism.toml");
    let t = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, set_toml(&t, "review", "enabled", "true")).unwrap();
    env.hook(1, "touch built");
    // The reviewer's signal names the line; the agent is sent what it wrote, once.
    std::fs::write(
        env.path("t/reply.2"),
        "2: the empty state is missing.\\nSIGNAL: changes_needed 2",
    )
    .unwrap();
    env.ok(&["run", "add the list view"]);
    assert_eq!(
        env.calls(),
        3,
        "run, review, fix; the second review never happens"
    );
    assert!(
        env.stdin(2).contains("add the list view"),
        "{}",
        env.stdin(2)
    );
    let argv = env.call(2);
    let tools = flag(&argv, "--tools");
    assert!(
        !tools.contains("Edit") && !tools.contains("Write"),
        "the reviewer is read-only: {tools}"
    );
    assert!(env.stdin(3).contains("the empty state is missing"));
    assert!(env.call(3).contains(&"--resume".to_string()));
    // A review that finds nothing ends the run with no extra call.
    let env = Env::new(Some("test -f built"));
    let cfg = env.workspace().join(".prism/prism.toml");
    let t = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, set_toml(&t, "review", "enabled", "true")).unwrap();
    env.hook(1, "touch built");
    env.ok(&["run", "add the list view"]);
    assert_eq!(env.calls(), 2);
}

#[test]
fn a_run_is_not_told_about_subagents_it_cannot_use() {
    let env = Env::new(Some("test -f built"));
    env.hook(1, "touch built");
    env.ok(&["run", "fix it"]);
    let argv = env.call(1);
    let system = flag(&argv, "--system-prompt").to_lowercase();
    assert!(!system.contains("subagent"), "{system}");
    assert!(!system.contains("- agent:"), "{system}");
}

#[test]
fn a_missing_fact_is_stored_as_one_line() {
    let (env, _) = stopped_env();
    env.ok(&[
        "run",
        "--continue",
        "--option",
        "add-fact",
        "--text",
        "ids are u16\n  in wire.rs",
    ]);
    let rules = std::fs::read_to_string(env.workspace().join("CLAUDE.md")).unwrap();
    assert!(rules.ends_with("\nids are u16 in wire.rs\n"), "{rules}");
}

/// The workspace as a git repo with one commit (git's account of the tree is what tells a run
/// that changed nothing from one that did).
fn in_git(env: &Env) {
    let ws = env.workspace();
    std::fs::write(ws.join(".gitignore"), ".prism\n").unwrap();
    std::fs::write(ws.join("a.txt"), "one\n").unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &["commit", "-q", "-m", "first"],
    ] {
        let ok = Command::new("git")
            .current_dir(&ws)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }
}

#[test]
fn a_run_that_changed_no_file_is_not_done_and_shows_the_last_reply() {
    let env = Env::new(None);
    in_git(&env);
    std::fs::write(
        env.path("t/reply.1"),
        "Which bar do you mean?\\nSIGNAL: done ok",
    )
    .unwrap();
    let out = env.with(
        &["run", "--headless", "--model", "haiku", "make it bigger"],
        "",
    );
    let said = text(&out);
    assert_eq!(out.status.code(), Some(4), "{said}");
    assert!(said.contains("nothing changed"), "{said}");
    assert!(said.contains("Which bar do you mean?"), "{said}");
    assert!(!said.lines().any(|l| l.trim() == "done"), "{said}");
    assert_eq!(
        env.calls(),
        1,
        "one model only: nothing above to step up to"
    );
}

#[test]
fn a_run_that_changed_a_file_is_done() {
    let env = Env::new(None);
    in_git(&env);
    env.hook(1, "echo two >> a.txt");
    let out = env.with(&["run", "--headless", "--model", "haiku", "edit it"], "");
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
}

#[test]
fn an_empty_run_steps_up_once_and_a_run_that_gave_up_does_too() {
    for (first, what) in [
        ("SIGNAL: done ok", "changed no file"),
        ("SIGNAL: blocked which bar", "gave up"),
    ] {
        let env = Env::new(None);
        in_git(&env);
        std::fs::write(env.path("t/reply.1"), first).unwrap();
        if what == "gave up" {
            // It got part of the way: a file changed, and it still said it could not go on.
            env.hook(1, "echo one >> a.txt");
        }
        env.hook(2, "echo two >> a.txt");
        let out = env.with(&["run", "--headless", "make it bigger"], "");
        let said = text(&out);
        assert_eq!(out.status.code(), Some(0), "{said}");
        assert_eq!(env.calls(), 2, "{said}");
        assert!(flag(&env.call(1), "--model").contains("haiku"));
        assert!(flag(&env.call(2), "--model").contains("sonnet"));
        assert!(env.stdin(2).contains(what), "{}", env.stdin(2));
        // The log says what happened and that it costs more.
        assert!(said.contains("costs more"), "{said}");
    }
}

#[test]
fn a_second_empty_try_ends_nothing_changed_and_a_step_up_happens_once() {
    let env = Env::new(None);
    in_git(&env);
    let out = env.with(&["run", "--headless", "make it bigger"], "");
    assert_eq!(out.status.code(), Some(4), "{}", text(&out));
    assert_eq!(env.calls(), 2);
}

#[test]
fn stepping_up_on_empty_is_off_when_escalation_is_not_automatic() {
    let env = Env::new(None);
    in_git(&env);
    env.recommend();
    let out = env.with(&["run", "--headless", "make it bigger"], "");
    assert_eq!(out.status.code(), Some(4), "{}", text(&out));
    assert_eq!(env.calls(), 1);
}

#[test]
fn only_an_unattended_run_on_its_last_model_is_asked_for_its_best_guess() {
    let env = Env::new(None);
    in_git(&env);
    env.hook(1, "echo two >> a.txt");
    env.ok(&["run", "--headless", "--model", "haiku", "make it bigger"]);
    assert!(env.stdin(1).contains("Assumed:"), "{}", env.stdin(1));
    // The first rung of a ladder has a bigger model to hand over to: no such line.
    let env = Env::new(None);
    in_git(&env);
    env.hook(1, "echo two >> a.txt");
    env.ok(&["run", "--headless", "make it bigger"]);
    assert!(!env.stdin(1).contains("Assumed:"), "{}", env.stdin(1));
}

#[test]
fn without_git_a_run_is_judged_as_before() {
    let env = Env::new(None);
    let out = env.with(
        &["run", "--headless", "--model", "haiku", "make it bigger"],
        "",
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
}

/// A project with a rule kept in `.prism/memory.md` and a mode setting; the run's first call argv.
fn mode_run_argv(mode: &str) -> (Vec<String>, String, String) {
    let env = Env::new(Some("test -f built"));
    env.write("CLAUDE.md", GOOD_RULES);
    env.write(
        ".prism/memory.md",
        "- answers end with the word PRISMRULE\n",
    );
    env.hook(1, "touch built");
    let cfg = env.workspace().join(".prism/prism.toml");
    let toml = std::fs::read_to_string(&cfg).unwrap();
    assert!(toml.contains("mode = \"own\""), "template changed");
    std::fs::write(
        &cfg,
        toml.replacen("mode = \"own\"", &format!("mode = {mode:?}"), 1),
    )
    .unwrap();
    env.ok(&["run", "change the page title"]);
    (
        env.call(1),
        // The folder the call runs in, as the system names it (on macOS the temp folder is
        // under /private/var, which /var links to).
        env.workspace()
            .canonicalize()
            .unwrap()
            .display()
            .to_string(),
        env.stdin(1),
    )
}

#[test]
fn in_claude_code_mode_a_run_sends_the_rules_and_the_working_folder_in_the_appended_prompt() {
    let (argv, cwd, _) = mode_run_argv("claude-code");
    assert!(!argv.contains(&"--system-prompt".to_string()), "{argv:?}");
    let sys = flag(&argv, "--append-system-prompt");
    assert!(sys.contains("PRISMRULE"), "{sys}");
    assert!(sys.contains("<memory>"), "{sys}");
    assert!(sys.contains(&format!("<cwd>{cwd}</cwd>")), "{sys}");
    assert!(sys.contains("SIGNAL"), "the role text stays\n{sys}");
}

#[test]
fn in_own_mode_the_rules_start_the_first_message() {
    let (argv, cwd, input) = mode_run_argv("own");
    assert!(
        !argv.contains(&"--append-system-prompt".to_string()),
        "{argv:?}"
    );
    let sys = flag(&argv, "--system-prompt");
    assert!(!sys.contains("PRISMRULE") && !sys.contains(&cwd));
    assert!(input.contains("PRISMRULE"));
    assert!(input.contains(&format!("<cwd>{cwd}</cwd>")));
}

#[test]
fn review_fix_starts_fresh_with_context_when_resume_is_unavailable() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::new(Some("test -f built"));
    let cfg = env.workspace().join(".prism/prism.toml");
    let t = std::fs::read_to_string(&cfg).unwrap();
    let t = set_toml(&t, "review", "enabled", "true");
    let t = t.replacen("enabled = true", "enabled = false", 1);
    std::fs::write(
        &cfg,
        format!("{t}\n[models.local]\nbackend = \"pi\"\nprovider = \"lab\"\nmodel = \"fixture\"\n"),
    )
    .unwrap();
    let fake = env.path("pi");
    std::fs::write(&fake, r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "0.0.0-fake"; exit 0; fi
if [ -f built ]; then cat > retry; else cat > first; touch built; fi
echo '{"type":"session","version":3,"id":"implementation","cwd":"."}'
echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"SIGNAL: done"}],"usage":{"input":120,"output":10},"stopReason":"stop"}}'
echo '{"type":"agent_settled","aborted":false}'
"#).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        env.path("t/reply.1"),
        "missing empty state\\nSIGNAL: changes_needed 2",
    )
    .unwrap();
    let out = env
        .command(&["run", "--model", "local", "add the list view"])
        .env("PRISM_PI_BIN", fake)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let retry = std::fs::read_to_string(env.workspace().join("retry")).unwrap();
    assert!(
        retry.contains("add the list view") && retry.contains("missing empty state"),
        "{retry}"
    );
    let role = std::fs::read_to_string(env.workspace().join(".prism/agents/run.md")).unwrap();
    assert!(
        retry.contains(role.splitn(3, "---").last().unwrap().trim()),
        "{retry}"
    );
}

#[test]
fn dispatch_budget_stops_review_at_the_run_limit() {
    let env = Env::new(Some("true"));
    let cfg = env.workspace().join(".prism/prism.toml");
    let t = std::fs::read_to_string(&cfg).unwrap();
    let t = set_toml(&t, "review", "enabled", "true");
    let t = t.replace("run_usd = 10.0", "run_usd = 0.01");
    assert!(t.contains("run_usd = 0.01"));
    std::fs::write(cfg, t).unwrap();
    let out = env.with(&["run", "--headless", "check the list"], "");
    assert_eq!(env.calls(), 1, "{}", text(&out));
    assert!(text(&out).contains("run budget"), "{}", text(&out));
}

#[test]
fn dispatch_budget_stops_escalation_after_a_failed_check() {
    let env = Env::new(Some("test -f built"));
    let ws = prism_core::workspace::Workspace::at(env.workspace());
    let cfg = prism_core::config::Config::load(&ws).unwrap();
    let prefs = env.path("state/prefs");
    std::fs::create_dir_all(&prefs).unwrap();
    std::fs::write(
        prefs.join("prism.toml"),
        format!(
            "[route]\nhidden = [{:?}]\nabove_pick_usd_per_day = 0.0\n",
            cfg.route.medium
        ),
    )
    .unwrap();
    env.hook(2, "touch built");
    let out = env.with(&["run", "--headless", "check the list"], "");
    assert_eq!(env.calls(), 1, "{}", text(&out));
    assert!(text(&out).contains("today's limit"), "{}", text(&out));
}

fn run_with_mcp_request(limit: &str) -> (Env, Output) {
    let env = Env::new(Some("true"));
    let cfg = env.workspace().join(".prism/prism.toml");
    let t = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        cfg,
        t.replace("run_usd = 10.0", &format!("run_usd = {limit}")),
    )
    .unwrap();
    env.write(
        ".prism/mcp.json",
        r#"{"mcpServers":{"fs":{"command":"true"}}}"#,
    );
    env.write(
        ".prism/runs/mcp-requests/fs.json",
        r#"{"name":"fs","session_id":"sess-1"}"#,
    );
    let out = env.with(&["run", "--headless", "check the list"], "");
    (env, out)
}

#[test]
fn mcp_resume_only_gets_the_remaining_run_budget_and_both_calls_count() {
    let (env, out) = run_with_mcp_request("0.02");
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(env.calls(), 2);
    assert_eq!(flag(&env.call(2), "--resume"), "sess-1");
    assert_eq!(flag(&env.call(2), "--max-budget-usd"), "0.01");
    assert_eq!(state(&env)["spent_usd"], 0.02);
}

#[test]
fn mcp_resume_stops_when_the_first_call_spent_the_run_budget() {
    let (env, out) = run_with_mcp_request("0.01");
    assert_eq!(env.calls(), 1, "{}", text(&out));
    assert!(!out.status.success());
    assert!(text(&out).contains("spending limit"), "{}", text(&out));
    assert_eq!(state(&env)["spent_usd"], 0.01);
}

#[test]
fn a_failed_review_cannot_approve_changed_tests_with_partial_text() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::new(Some("true"));
    env.write("CLAUDE.md", GOOD_RULES);
    env.write("tests/a.test.js", "expect(price()).toBe(10)\n");
    env.hook(1, "echo 'expect(price()).toBe(12)' > tests/a.test.js");
    let cfg = env.workspace().join(".prism/prism.toml");
    let t = std::fs::read_to_string(&cfg).unwrap();
    let t = set_toml(&t, "review", "enabled", "true");
    let t = set_toml(&t, "review", "model", "\"local\"");
    std::fs::write(
        &cfg,
        format!("{t}\n[models.local]\nbackend = \"pi\"\nprovider = \"lab\"\nmodel = \"fixture\"\n"),
    )
    .unwrap();
    let fake = env.path("pi");
    std::fs::write(&fake, r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "0.0.0-fake"; exit 0; fi
cat > review-input
echo '{"type":"session","version":3,"id":"review","cwd":"."}'
echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"TESTS: expected"}],"stopReason":"error","errorMessage":"invalid response"}}'
echo '{"type":"agent_settled","aborted":false}'
"#).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = env
        .command(&["run", "--headless", "make the price 12"])
        .env("PRISM_PI_BIN", fake)
        .output()
        .unwrap();
    assert!(
        std::fs::read_to_string(env.workspace().join("review-input"))
            .unwrap()
            .contains("tests/a.test.js")
    );
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(
        text(&out).contains("changed tests that existed"),
        "{}",
        text(&out)
    );
}

#[test]
fn size_limit_overrides_a_green_check_and_done_even_during_review() {
    for call in [1, 2] {
        let env = Env::new(Some("test -f built"));
        env.write("CLAUDE.md", GOOD_RULES);
        env.hook(1, "touch built");
        let cfg = env.workspace().join(".prism/prism.toml");
        let s = std::fs::read_to_string(&cfg).unwrap();
        std::fs::write(&cfg, set_toml(&s, "review", "enabled", "true")).unwrap();
        std::fs::write(env.path(&format!("t/pre.{call}")),r#"{"type":"assistant","message":{"content":[],"usage":{"input_tokens":1000,"cache_read_input_tokens":98000,"cache_creation_input_tokens":1001}}}
"#).unwrap();
        let out = env.with(&["run", "--headless", "change the page title"], "");
        assert_eq!(out.status.code(), Some(2), "{}", text(&out));
        assert!(
            text(&out).contains("stopped by the size limit"),
            "{}",
            text(&out)
        );
        assert_eq!(env.calls(), call);
    }
}

#[test]
fn size_limit_counts_steps_across_retries() {
    let env = Env::new(Some("test -f built"));
    env.write("CLAUDE.md", GOOD_RULES);
    env.hook(2, "touch built");
    let cfg = env.workspace().join(".prism/prism.toml");
    let s = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, s.replace("max_turns = 40", "max_turns = 2")).unwrap();
    let out = env.with(&["run", "--headless", "change the page title"], "");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(
        text(&out).contains("stopped by the size limit"),
        "{}",
        text(&out)
    );
    assert_eq!(env.calls(), 2);
}

fn git_out(env: &Env, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(env.workspace())
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn a_finished_run_commits_only_its_own_files_so_the_next_run_starts() {
    let env = Env::new(None);
    in_git(&env);
    // The agent's tool call changes two files; a file the person saved meanwhile (a time no tool
    // call covers) stays theirs.
    env.hook(
        1,
        "echo hi > greeting.js; mkdir -p tests; echo t > tests/greeting.test.js; \
         echo mine > mine.txt; \
         touch -t $(date -v+1H +%Y%m%d%H%M.%S 2>/dev/null || date -d '+1 hour' +%Y%m%d%H%M.%S) mine.txt",
    );
    std::fs::write(env.path("t/tool.1"), "").unwrap();
    let out = env.with(
        &[
            "run",
            "--headless",
            "--model",
            "haiku",
            "Change the greeting\nmore words",
        ],
        "",
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert_eq!(
        git_out(&env, &["log", "-1", "--format=%s"]),
        "Prism run: Change the greeting"
    );
    assert_eq!(
        git_out(&env, &["show", "--name-only", "--format=", "HEAD"]),
        "greeting.js\ntests/greeting.test.js"
    );
    assert_eq!(git_out(&env, &["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(git_out(&env, &["status", "--porcelain"]), "?? mine.txt");

    // The person's own file still stops the next run (the guard), and nothing is called.
    let out = env.with(&["run", "--headless", "--model", "haiku", "again"], "");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("mine.txt"), "{}", text(&out));
    assert_eq!(env.calls(), 1);

    // Committed by the person, the second run starts and makes its own commit.
    for args in [&["add", "mine.txt"][..], &["commit", "-q", "-m", "mine"]] {
        let ok = Command::new("git")
            .current_dir(env.workspace())
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .status()
            .unwrap()
            .success();
        assert!(ok);
    }
    env.hook(2, "echo bye > greeting.js");
    std::fs::write(env.path("t/tool.2"), "").unwrap();
    let out = env.with(&["run", "--headless", "--model", "haiku", "Say bye"], "");
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert_eq!(env.calls(), 2);
    assert_eq!(
        git_out(&env, &["log", "-1", "--format=%s"]),
        "Prism run: Say bye"
    );
    assert_eq!(git_out(&env, &["status", "--porcelain"]), "");
    // A third run starts straight away: nothing of Prism's is left uncommitted.
    env.hook(3, "echo again > greeting.js");
    std::fs::write(env.path("t/tool.3"), "").unwrap();
    let out = env.with(&["run", "--headless", "--model", "haiku", "Once more"], "");
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert_eq!(env.calls(), 3);
}

#[test]
fn a_run_that_stops_for_the_person_keeps_its_partial_work_as_its_own_commit() {
    let env = Env::new(Some("false"));
    in_git(&env);
    for n in [1, 2] {
        env.hook(n, &format!("echo try{n} > greeting.js"));
        std::fs::write(env.path(&format!("t/tool.{n}")), "").unwrap();
        std::fs::write(
            env.path(&format!("t/reply.{n}")),
            "SIGNAL: changes_needed tried",
        )
        .unwrap();
    }
    let out = env.with(&["run", "--headless", "--model", "haiku", "Fix it"], "");
    assert_ne!(out.status.code(), Some(0), "{}", text(&out));
    assert_eq!(
        git_out(&env, &["log", "-1", "--format=%s"]),
        "Prism run (not finished): Fix it"
    );
    assert_eq!(
        git_out(&env, &["show", "--name-only", "--format=", "HEAD"]),
        "greeting.js"
    );
    assert_eq!(git_out(&env, &["status", "--porcelain"]), "");
}
