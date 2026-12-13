//! The command hook's wire contract, including what the agent can read back.
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn hook(root: &Path, input: &str) -> String {
    let mut c = Command::new(env!("CARGO_BIN_EXE_prism"))
        .args(["hook", "post_tool"])
        .current_dir(root)
        .env("PRISM_STATE_DIR", root.join("state"))
        .env("PRISM_PREFS_DIR", root.join("prefs"))
        .env("PRISM_OFFLOAD_DIR", root.join(".prism/tmp/call"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = c.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

fn workspace() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join(".prism/tmp/call")).unwrap();
    std::fs::write(
        d.path().join(".prism/prism.toml"),
        "[claude]\noffload_chars = 400\npreview_chars = 8",
    )
    .unwrap();
    d
}

fn event(name: &str, response: Value) -> String {
    json!({"hook_event_name":"PostToolUse","tool_name":name,"tool_response":response}).to_string()
}

#[test]
fn bash_read_and_grep_preserve_shape_and_spool_exact_text() {
    let dir = workspace();
    let full = format!("HEAD🦀123{}456🦀TAIL", "x".repeat(400));
    for (tool, mut response, field) in [
        (
            "Bash",
            json!({"stdout":full,"stderr":"warn","interrupted":false,"isImage":false}),
            "/stdout",
        ),
        (
            "Bash",
            json!({"stdout":"","stderr":full,"interrupted":false}),
            "/stderr",
        ),
        (
            "Read",
            json!({"type":"text","file":{"filePath":"src/a","content":full,"startLine":4,"numLines":1,"totalLines":4}}),
            "/file/content",
        ),
        (
            "Grep",
            json!({"mode":"content","numFiles":1,"filenames":[],"content":full,"numLines":1}),
            "/content",
        ),
        (
            "Grep",
            json!({"mode":"count","numFiles":1,"filenames":[],"content":full,"numMatches":4}),
            "/content",
        ),
    ] {
        let reply: Value =
            serde_json::from_str(&hook(dir.path(), &event(tool, response.clone()))).unwrap();
        let h = &reply["hookSpecificOutput"];
        assert_eq!(h["hookEventName"], "PostToolUse");
        let output = &h["updatedToolOutput"];
        let preview = output.pointer(field).unwrap().as_str().unwrap();
        assert!(
            preview.starts_with("HEAD🦀123\n") && preview.ends_with("\n456🦀TAIL"),
            "{preview}"
        );
        assert!(!preview.contains("xxxxxxxx"));
        let folder = dir.path().join(".prism/tmp/call");
        let file = std::fs::read_dir(folder)
            .unwrap()
            .flatten()
            .find(|e| preview.contains(e.path().to_str().unwrap()))
            .unwrap();
        assert_eq!(std::fs::read_to_string(file.path()).unwrap(), full);
        *response.pointer_mut(field).unwrap() = json!(preview);
        assert_eq!(output, &response);
    }
}

#[test]
fn grep_filename_lists_stay_arrays() {
    let dir = workspace();
    let names: Vec<_> = (0..100).map(|i| format!("name{i:03}")).collect();
    let input = event(
        "Grep",
        json!({"mode":"files_with_matches","filenames":names,"numFiles":100}),
    );
    let reply: Value = serde_json::from_str(&hook(dir.path(), &input)).unwrap();
    let a = reply["hookSpecificOutput"]["updatedToolOutput"]["filenames"]
        .as_array()
        .unwrap();
    assert_eq!(a.first().unwrap(), "name000");
    assert_eq!(a.last().unwrap(), "name099");
    assert!(a.len() < 10 && a[1].as_str().unwrap().contains(".prism"));
}

#[test]
fn small_unknown_and_failed_writes_leave_the_result_alone() {
    let dir = workspace();
    let big = "y".repeat(600);
    for input in [
        "{".into(),
        event("Read", json!({"type":"image","file":{"content":big}})),
        event("Bash", json!({"stdout":"🦀".repeat(400),"stderr":""})),
        event("Grep", json!({"content":[big]})),
        event("Other", json!({"stdout":big})),
    ] {
        assert_eq!(hook(dir.path(), &input), "");
    }
    std::fs::remove_dir(dir.path().join(".prism/tmp/call")).unwrap();
    assert_eq!(
        hook(
            dir.path(),
            &event("Bash", json!({"stdout":big,"stderr":""}))
        ),
        ""
    );
}

#[test]
fn bash_counts_both_streams_toward_the_cap() {
    let dir = workspace();
    let input = event(
        "Bash",
        json!({"stdout":"a".repeat(350),"stderr":"b".repeat(51),"interrupted":false}),
    );
    let output = hook(dir.path(), &input);
    assert!(output.contains("output-"));
    assert!(output.contains(&"b".repeat(51)));
}
