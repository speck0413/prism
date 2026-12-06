//! `harness hook pre_tool`: the command Claude Code runs for its PreToolUse hook.
//!
//! Input (stdin): the hook JSON, e.g. `{"hook_event_name":"PreToolUse","tool_name":"Bash",
//! "tool_input":{...},...}`. Output: nothing (exit 0) to allow; to deny, exit 0 with
//! `{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny",
//! "permissionDecisionReason":"..."}}` on stdout. Verify against the real CLI (docs/EXTENSIONS.md).

use super::{Extensions, PreTool};
use serde_json::{json, Value};

/// The stdout text for the hook input `stdin`: empty to allow, a JSON line to deny. Input that
/// does not parse is denied (fail closed).
pub fn pre_tool(ext: &Extensions, stdin: &str) -> String {
    let Ok(input) = serde_json::from_str::<Value>(stdin) else {
        let ws = std::env::current_dir()
            .ok()
            .and_then(|d| crate::workspace::Workspace::find(&d).ok());
        return deny(&crate::templates::message(
            ws.as_ref(),
            "hook_unreadable",
            &[],
        ));
    };
    let tool = input["tool_name"].as_str().unwrap_or_default();
    if let Some(reason) = crate::orchestrate::hook_denial(&input) {
        return deny(&reason);
    }
    match ext.pre_tool(tool, &input["tool_input"]) {
        // The workspace boundary: a shell command may not write or remove outside it.
        PreTool::Allow => (tool == "Bash")
            .then(|| workspace_denial(input["tool_input"]["command"].as_str()))
            .flatten()
            .map_or_else(String::new, |reason| deny(&reason)),
        PreTool::Deny(reason) => deny(&reason),
    }
}

/// The stdout for the SessionStart hook that fires after a compaction: the re-pin line
/// (`prompts/repin.md`) as `additionalContext`. Empty when the workspace has no brief file.
pub fn repin(ws: &crate::workspace::Workspace) -> String {
    if !ws.brief_path().is_file() {
        return String::new();
    }
    let text = crate::templates::text(
        Some(ws),
        "repin",
        &[("brief_path", &crate::orchestrate::brief_path(ws))],
    );
    json!({"hookSpecificOutput": {
        "hookEventName": "SessionStart",
        "additionalContext": text,
    }})
    .to_string()
}

/// The stdout text that denies the tool call (exit 0, as Claude Code expects).
pub fn deny(reason: &str) -> String {
    json!({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": "deny",
        "permissionDecisionReason": reason,
    }})
    .to_string()
}

/// The reason a Bash command may not run: it writes or removes outside the workspace.
fn workspace_denial(command: Option<&str>) -> Option<String> {
    let ws = std::env::current_dir()
        .ok()
        .and_then(|d| crate::workspace::Workspace::find(&d).ok())?;
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let path = crate::writeguard::outside_write(command?, &ws.root, home.as_deref())?;
    Some(crate::templates::message(
        Some(&ws),
        "guard_write_outside",
        &[("path", &path), ("root", &ws.root.display().to_string())],
    ))
}
