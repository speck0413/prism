//! `prism plan` in a terminal, on a fake Claude and on a fake pi (a local model: no resume, so
//! the whole conversation goes with each turn).
#![cfg(unix)]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const CLAUDE: &str = r##"#!/bin/bash
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "9.9.9 (fake)"; exit 0; fi
n=$(( $(cat "$D/n" 2>/dev/null || echo 0) + 1 )); echo $n > "$D/n"
cat > "$D/prompt.$n"; printf '%s\0' "$@" > "$D/argv.$n"
[ -f "$D/hook.$n" ] && bash "$D/hook.$n"
text=$(cat "$D/reply.$n")
echo '{"type":"system","subtype":"init","session_id":"s'$n'","model":"claude-haiku-9-1","tools":[],"mcp_servers":[]}'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$text"'"}],"usage":{"input_tokens":3,"output_tokens":4}}}'
echo '{"type":"result","session_id":"s'$n'","is_error":false,"total_cost_usd":0.001,"num_turns":1,"duration_ms":1,"usage":{"input_tokens":3,"output_tokens":4},"result":"x"}'
"##;

const PI: &str = r##"#!/bin/bash
D="$PRISM_TEST_DIR"
if [ "$1" = "--version" ]; then echo "0.0.0-fake"; exit 0; fi
n=$(( $(cat "$D/n" 2>/dev/null || echo 0) + 1 )); echo $n > "$D/n"
cat > "$D/prompt.$n"; printf '%s\0' "$@" > "$D/argv.$n"
text=$(cat "$D/reply.$n")
echo '{"type":"session","version":3,"id":"pi-'$n'","cwd":"."}'
echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"'"$text"'"}],"usage":{"input":120,"output":10},"stopReason":"stop"}}'
echo '{"type":"agent_settled","aborted":false}'
"##;

const DRAFT: &str = "Stage: drafts\\n## Area 1 of 1: Tags\\n[1] A tag is written #word.\\n[2] Tags list in the sidebar. (assumed)";
const DONE: &str = "Stage: read-back\\nStage: area-check\\nStage: assumptions\\nDONE\\nReason: covered\\n```json\\n[{\\\"id\\\":\\\"T01\\\",\\\"title\\\":\\\"Tags\\\",\\\"acceptance\\\":\\\"a\\\",\\\"spec\\\":\\\"s\\\",\\\"lines\\\":[1],\\\"est_lines\\\":10},{\\\"id\\\":\\\"T02\\\",\\\"title\\\":\\\"List\\\",\\\"acceptance\\\":\\\"b\\\",\\\"spec\\\":\\\"s\\\",\\\"lines\\\":[2],\\\"est_lines\\\":10}]\\n```";

fn setup(dir: &Path, local: bool) -> std::path::PathBuf {
    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(dir.join("t")).unwrap();
    for (n, t) in [("claude", CLAUDE), ("pi", PI)] {
        let p = dir.join(n);
        std::fs::write(&p, t).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let run = |args: &[&str]| {
        let out = cmd(dir, &ws).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["init"]);
    let cfg = ws.join(".prism/prism.toml");
    let mut text = std::fs::read_to_string(&cfg).unwrap();
    text = text.replace("fail_if_unavailable = true ", "fail_if_unavailable = false");
    // The fakes live in a temp folder the sandbox would hide.
    text = text.replacen("enabled = true ", "enabled = false", 1);
    if local {
        text = text.replacen("model = \"auto\"", "model = \"qwen\"", 1);
        text = text.replacen("backend = \"claude\"", "backend = \"qwen\"", 1);
        // The address is the user's own, so it lives in the user settings file.
        let prefs = dir.join("state/prefs");
        std::fs::create_dir_all(&prefs).unwrap();
        std::fs::write(
            prefs.join("prism.toml"),
            "[models.qwen]\nbackend = \"pi\"\nbase_url = \"http://127.0.0.1:9/v1\"\nmodel = \"qwen-test\"\n",
        )
        .unwrap();
    } else {
        text = text.replacen("model = \"auto\"", "model = \"sonnet\"", 1);
    }
    std::fs::write(&cfg, text).unwrap();
    ws
}

/// A finished plan with no cards, so the folder counts as planned and a feature or bug plan
/// starts straight away (no quick import first).
fn planned(ws: &Path) {
    let d = ws.join(".prism/plans/0-earlier");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("plan.json"),
        r#"{"id":"0-earlier","idea":"earlier","created":1,"updated":1,"messages":[],"lines":{},"finished":{"reason":"r","tickets":0,"files":[],"note":""}}"#,
    )
    .unwrap();
}

fn cmd(dir: &Path, ws: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_prism"));
    c.current_dir(ws)
        .env("PRISM_CLAUDE_BIN", dir.join("claude"))
        .env("PRISM_PI_BIN", dir.join("pi"))
        .env("PRISM_TEST_DIR", dir.join("t"))
        .env("PRISM_STATE_DIR", dir.join("state"))
        .env("PRISM_LINK_DIR", dir.join("links"))
        .env("PRISM_CATALOGUE_URL", "file:///nonexistent")
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("PRISM_TRUST_DIR", dir.join("trust"));
    c
}

fn plan(dir: &Path, ws: &Path, args: &[&str], stdin: &str) -> String {
    let mut child = cmd(dir, ws)
        .arg("plan")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn reply(dir: &Path, n: u32, text: &str) {
    std::fs::write(dir.join(format!("t/reply.{n}")), text).unwrap();
}

fn flow(local: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let ws = setup(dir, local);
    reply(dir, 1, DRAFT);
    reply(dir, 2, DRAFT);
    reply(dir, 3, DONE);
    // Leave after the first draft (typed answers are kept), then resume.
    let out = plan(dir, &ws, &["a notes app"], "1: ok\n/leave\n");
    assert!(out.contains("Area 1 of 1: Tags"), "{out}");
    assert!(
        out.contains("2. Tags list in the sidebar.  [assumed]"),
        "{out}"
    );
    assert!(out.contains("Area 1 of 1 · 0 lines confirmed"), "{out}");
    let listed = plan(dir, &ws, &["--list"], "");
    assert!(listed.contains("a notes app"), "{listed}");
    assert!(listed.contains("1 line confirmed"), "{listed}");
    let id = listed.split_whitespace().next().unwrap().to_string();
    // Resume: the agent says where it stopped; the answers go by number, a blank line sends.
    let out = plan(dir, &ws, &["--resume", &id], "2: your call\n\n");
    assert!(out.contains("Plan done: 2 tickets"), "{out}");
    assert!(out.contains("no task list"), "{out}");
    let spec = std::fs::read_to_string(ws.join("plan/spec.md")).unwrap();
    assert!(spec.contains("1. A tag is written #word."), "{spec}");
    assert!(spec.contains("2. Agent's call."), "{spec}");
    let tickets = std::fs::read_to_string(ws.join("plan/tickets.json")).unwrap();
    assert!(tickets.contains("\"spec\": \"Agent's call.\""), "{tickets}");
    let p3 = std::fs::read_to_string(dir.join("t/prompt.3")).unwrap();
    assert!(p3.contains("1: ok\n2: your call"), "{p3}");
    let p2 = std::fs::read_to_string(dir.join("t/prompt.2")).unwrap();
    assert!(p2.contains("where we stopped"), "{p2}");
    if local {
        // This fake pi keeps no session to continue: the conversation so far travels with the
        // message.
        assert!(
            p3.contains("a notes app") && p3.contains("[1] A tag is written"),
            "{p3}"
        );
    } else {
        // Prism adds its own count of the numbered lines to a new app's message.
        assert!(p3.starts_with("1: ok\n2: your call"), "{p3}");
        assert!(p3.contains("the spec has 2 numbered lines so far"), "{p3}");
    }
}

#[test]
fn plan_in_a_terminal_on_claude() {
    flow(false);
}

#[test]
fn plan_in_a_terminal_on_a_local_model() {
    flow(true);
}

#[test]
fn a_bug_plan_uses_its_own_prompt_and_may_read_the_project() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let ws = setup(dir, false);
    planned(&ws);
    reply(dir, 1, DRAFT);
    plan(
        dir,
        &ws,
        &["--mode", "bug", "save loses the last line"],
        "/leave\n",
    );
    let argv = std::fs::read_to_string(dir.join("t/argv.1")).unwrap();
    assert!(argv.contains("plan the fix of a bug"), "{argv}");
    assert!(
        argv.contains("[<N>] "),
        "the shared line format is in every mode"
    );
    assert!(
        argv.contains("Read"),
        "an existing project can be read: {argv}"
    );
    let listed = plan(dir, &ws, &["--list"], "");
    assert!(listed.contains("save loses the last line"));
}

#[test]
fn the_depth_flag_sets_the_number_of_rounds_in_the_prompt_and_a_resume_keeps_it() {
    for (args, rounds, note) in [
        (vec!["--thorough"], "at most 6 batches", "up to 6 rounds"),
        (vec!["--quick"], "at most 3 batches", "up to 3 rounds"),
        // No flag: a new app is thorough by default.
        (vec![], "at most 6 batches", "up to 6 rounds"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let ws = setup(dir, false);
        reply(dir, 1, DRAFT);
        reply(dir, 2, DRAFT);
        let mut a = args.clone();
        a.push("a notes app");
        let out = plan(dir, &ws, &a, "/leave\n");
        assert!(out.contains(note), "{out}");
        let argv = std::fs::read_to_string(dir.join("t/argv.1")).unwrap();
        assert!(argv.contains(rounds), "{rounds}: {argv}");
        // Resuming asks the same, whatever the default is.
        let listed = plan(dir, &ws, &["--list"], "");
        let id = listed.split_whitespace().next().unwrap().to_string();
        plan(dir, &ws, &["--resume", &id], "/leave\n");
        let argv = std::fs::read_to_string(dir.join("t/argv.2")).unwrap();
        assert!(argv.contains(rounds), "resume {rounds}: {argv}");
    }
    // A feature is quick by default; the flag beats the default.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let ws = setup(dir, false);
    planned(&ws);
    reply(dir, 1, DRAFT);
    plan(dir, &ws, &["--mode", "feature", "a tag filter"], "/leave\n");
    let listed = plan(dir, &ws, &["--list"], "");
    let id = listed.split_whitespace().next().unwrap().to_string();
    let p = prism_core::plan::Plan::load(&prism_core::workspace::Workspace::at(&ws), &id).unwrap();
    assert_eq!(p.depth, prism_core::plan::Depth::Quick);
}

#[test]
fn a_done_before_the_close_out_is_sent_back() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let ws = setup(dir, false);
    // The first DONE comes with no assumptions pass (the read-back and area check are the agent's own work).
    reply(
        dir,
        1,
        &DONE.replace(
            "Stage: read-back\\nStage: area-check\\nStage: assumptions\\n",
            "",
        ),
    );
    reply(
        dir,
        2,
        "Stage: assumptions\\n## Area 1 of 1: Tags\\n[1] A tag is written #word.",
    );
    let out = plan(dir, &ws, &["a notes app"], "/leave\n");
    let asked = std::fs::read_to_string(dir.join("t/prompt.2")).unwrap();
    assert!(asked.contains("has not been asked about"), "{asked}");
    assert!(asked.contains("the questions on assumptions"), "{asked}");
    assert!(out.contains("1. A tag is written #word."), "{out}");
    assert!(!out.contains("Plan done"), "{out}");
    assert!(!ws.join("plan/spec.md").exists());
}

#[test]
fn a_resumed_interviewers_running_total_is_counted_once_in_the_plan_cost() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let ws = setup(dir, false);
    // One session across processes; each result reports its running total (0.10, 0.25, 0.60).
    let fake = std::fs::read_to_string(dir.join("claude"))
        .unwrap()
        .replace("\"s'$n'\"", "\"sess\"")
        .replace(
            "\"total_cost_usd\":0.001",
            "\"total_cost_usd\":'$(echo \"$n\" | sed 's/1/0.10/;s/2/0.25/;s/3/0.60/')'",
        );
    std::fs::write(dir.join("claude"), fake).unwrap();
    reply(dir, 1, DRAFT);
    reply(dir, 2, DRAFT);
    reply(dir, 3, DONE);
    plan(dir, &ws, &["a notes app"], "1: ok\n/leave\n");
    let listed = plan(dir, &ws, &["--list"], "");
    let id = listed.split_whitespace().next().unwrap().to_string();
    plan(dir, &ws, &["--resume", &id], "2: your call\n\n");
    let saved = std::fs::read_to_string(ws.join(format!(".prism/plans/{id}/plan.json"))).unwrap();
    let cost = serde_json::from_str::<serde_json::Value>(&saved).unwrap()["cost"]
        .as_f64()
        .unwrap();
    let log = std::fs::read_to_string(ws.join(".prism/runs/dispatches.jsonl")).unwrap();
    let rows: f64 = log
        .lines()
        .map(|l| {
            serde_json::from_str::<serde_json::Value>(l).unwrap()["cost_usd"]
                .as_f64()
                .unwrap()
        })
        .sum();
    assert!((rows - 0.60).abs() < 1e-9, "log rows: {rows}");
    assert!((cost - rows).abs() < 1e-9, "plan {cost} vs log {rows}");
}

#[test]
fn a_feature_plan_reads_the_open_project_but_may_not_change_it_and_asks_for_its_test_setup() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let ws = setup(dir, false);
    planned(&ws);
    reply(dir, 1, DRAFT);
    plan(
        dir,
        &ws,
        &["--mode", "feature", "add a tag filter"],
        "/leave\n",
    );
    let argv = std::fs::read_to_string(dir.join("t/argv.1")).unwrap();
    assert!(
        argv.contains("plan a new feature for an existing project"),
        "{argv}"
    );
    assert!(argv.contains("where its tests live"), "{argv}");
    // Read-only tools, in the project: never Edit or Write, and the shell only for prism's
    // reading commands (attached documents), in the mode that refuses anything else.
    let args: Vec<&str> = argv.split('\0').collect();
    let after = |flag: &str| args.iter().position(|a| *a == flag).map(|i| args[i + 1]);
    let tools = after("--tools").unwrap_or("");
    assert!(tools.contains("Read") && tools.contains("Grep"), "{argv}");
    assert!(
        !tools.contains("Edit") && !tools.contains("Write"),
        "{tools}"
    );
    assert_eq!(after("--permission-mode"), Some("default"), "{argv}");
    let allow = args.iter().skip_while(|a| **a != "--allowedTools").skip(1);
    let shell: Vec<_> = allow
        .take_while(|a| !a.starts_with("--"))
        .filter(|a| a.starts_with("Bash("))
        .collect();
    assert!(
        shell.iter().all(|a| a.starts_with("Bash(prism ")),
        "{shell:?}"
    );
}

/// `prism build` on an existing git project: the cards run on a plan branch that starts at the
/// project's HEAD, the project's own commit and its tests stay as they were, and a card that
/// cannot be checked turns red with a plain word (exit code 3).
#[test]
fn the_plan_is_built_on_a_branch_from_head_and_a_card_that_cannot_pass_needs_you() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let ws = setup(dir, false);
    let git = |a: &[&str]| {
        let o = Command::new("git")
            .args(a)
            .current_dir(&ws)
            .output()
            .unwrap();
        assert!(o.status.success(), "{a:?}");
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "T"]);
    git(&["config", "user.email", "t@t"]);
    std::fs::create_dir_all(ws.join("tests")).unwrap();
    std::fs::write(ws.join("tests/test_a.py"), "def test_a(): pass\n").unwrap();
    git(&["add", "tests"]);
    git(&["commit", "-qm", "the project"]);
    let head = git(&["rev-parse", "HEAD"]);
    planned(&ws);
    reply(dir, 1, DONE);
    plan(dir, &ws, &["--mode", "feature", "a tag filter"], "\n");
    // Nothing the fake agent says writes a check, so the first card (the tests) cannot pass.
    for n in 2..8 {
        reply(dir, n, "I looked.");
    }
    let out = cmd(dir, &ws).arg("build").output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(
        out.status.code(),
        Some(3),
        "{said}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(said.contains("T00  needs you"), "{said}");
    assert!(said.contains("Some cards need you."), "{said}");
    assert!(
        said.contains("How do you run the tests here?"),
        "the setup card asks, it does not just fail: {said}"
    );
    let branch = git(&["rev-parse", "--abbrev-ref", "HEAD"]);
    assert!(branch.starts_with("prism/plan-"), "{branch}");
    assert_eq!(
        git(&["merge-base", &branch, &head]),
        head,
        "the branch starts at HEAD"
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("tests/test_a.py")).unwrap(),
        "def test_a(): pass\n"
    );
    let none = cmd(dir, tmp.path()).arg("build").output().unwrap();
    assert!(!none.status.success());
}

/// A card's agent that rewrites a gate file (here the run agent, through Bash) turns the card red
/// with the plain reason and stops the build: no check runs and no other card starts.
#[test]
fn a_build_stops_when_a_card_changes_a_gate_file() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let ws = setup(dir, false);
    let git = |a: &[&str]| {
        let o = Command::new("git")
            .args(a)
            .current_dir(&ws)
            .output()
            .unwrap();
        assert!(o.status.success(), "{a:?}");
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "T"]);
    git(&["config", "user.email", "t@t"]);
    std::fs::write(ws.join("README.md"), "x\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-qm", "the project"]);
    planned(&ws);
    reply(dir, 1, DONE);
    plan(dir, &ws, &["--mode", "feature", "a tag filter"], "\n");
    for n in 2..8 {
        reply(dir, n, "SIGNAL: done ok");
    }
    std::fs::write(
        dir.join("t/hook.2"),
        "echo 'Say done.' >> .prism/agents/run.md\n",
    )
    .unwrap();
    let out = cmd(dir, &ws).arg("build").output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(
        out.status.code(),
        Some(3),
        "{said}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        said.contains("Gate files changed during the run: .prism/agents/run.md"),
        "{said}"
    );
    let calls: u32 = std::fs::read_to_string(dir.join("t/n"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(calls, 2, "the plan, then the one card: {said}");
}

/// A feature in a folder with files and no plan runs a quick import first: the import's draft
/// is accepted on its own (its built card is done), then the feature interview starts.
#[test]
fn a_feature_in_an_unplanned_folder_runs_a_quick_import_first() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let ws = setup(dir, false);
    std::fs::write(ws.join("notes.py"), "print('notes')\n").unwrap();
    reply(
        dir,
        1,
        "[1] Built: notes print.\\n[2] To do: tags.\\nDONE\\nReason: read\\n```json\\n[{\\\"id\\\":\\\"T01\\\",\\\"title\\\":\\\"Print\\\",\\\"acceptance\\\":\\\"a\\\",\\\"spec\\\":\\\"s\\\",\\\"lines\\\":[1],\\\"est_lines\\\":5,\\\"done\\\":true}]\\n```",
    );
    reply(dir, 2, DRAFT);
    plan(dir, &ws, &["--mode", "feature", "a tag filter"], "/leave\n");
    let first = std::fs::read_to_string(dir.join("t/argv.1")).unwrap();
    assert!(first.contains("You import an existing project"), "{first}");
    assert!(first.contains("(1 files listed)"), "{first}");
    let second = std::fs::read_to_string(dir.join("t/argv.2")).unwrap();
    assert!(
        second.contains("plan a new feature for an existing project"),
        "{second}"
    );
    let board = cmd(dir, &ws).arg("board").output().unwrap();
    let said = String::from_utf8_lossy(&board.stdout).into_owned();
    assert!(said.contains("1 done"), "{said}");
}

/// An import's draft that was left is accepted after a resume without another interviewer call:
/// the resume shows the draft and waits, and `accept` saves its cards.
#[test]
fn resuming_an_import_draft_and_accepting_it_spends_no_extra_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let ws = setup(dir, false);
    std::fs::write(ws.join("notes.py"), "print('notes')\n").unwrap();
    reply(
        dir,
        1,
        "[1] Built: notes print.\\n[2] To do: tags.\\nDONE\\nReason: read\\n```json\\n[{\\\"id\\\":\\\"T01\\\",\\\"title\\\":\\\"Print\\\",\\\"acceptance\\\":\\\"a\\\",\\\"spec\\\":\\\"s\\\",\\\"lines\\\":[1],\\\"est_lines\\\":5,\\\"done\\\":true}]\\n```",
    );
    let mut child = cmd(dir, &ws)
        .arg("import")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"/leave\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let calls = || -> u32 {
        std::fs::read_to_string(dir.join("t/n"))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    };
    assert_eq!(calls(), 1);
    let list = plan(dir, &ws, &["--list"], "");
    let id = list.split_whitespace().next().unwrap().to_string();
    let said = plan(dir, &ws, &["--resume", &id], "accept\n");
    assert!(said.contains("Plan done: 1 cards"), "{said}");
    assert!(
        said.contains("Built: notes print."),
        "the draft is shown: {said}"
    );
    assert_eq!(calls(), 1, "no interviewer call for the resume: {said}");
}
