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
    match ext.pre_tool(tool, &input["tool_input"]) {
        PreTool::Allow => String::new(),
        PreTool::Deny(reason) => deny(&reason),
    }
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
