//! `harness run` against a fake `claude`.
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
            text = set_toml(&text, "checks", "test", &format!("{t:?}"));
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
            .env("HARNESS_LINK_DIR", self.path("links"))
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
