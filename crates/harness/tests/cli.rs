//! End-to-end CLI tests against a fake `claude` script.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const FAKE: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
printf '%s\0' "$@" > "$HARNESS_TEST_ARGV"
cat "$HARNESS_TEST_FIXTURE"
"#;

struct Env {
    dir: tempfile::TempDir,
}

impl Env {
    fn new() -> Self {
        let env = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        let script = env.path("fake-claude");
        std::fs::write(&script, FAKE).unwrap();
        make_executable(&script);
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

    fn harness(&self, args: &[&str]) -> Output {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../harness-core/tests/fixtures/read_turn.jsonl");
        Command::new(env!("CARGO_BIN_EXE_harness"))
            .args(args)
            .current_dir(self.workspace())
            .env("HARNESS_CLAUDE_BIN", self.path("fake-claude"))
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
