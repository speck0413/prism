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
    let deny = |reason: &str| {
        json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }})
        .to_string()
    };
    let Ok(input) = serde_json::from_str::<Value>(stdin) else {
        return deny("harness: unreadable PreToolUse hook input");
    };
    let tool = input["tool_name"].as_str().unwrap_or_default();
    match ext.pre_tool(tool, &input["tool_input"]) {
        PreTool::Allow => String::new(),
        PreTool::Deny(reason) => deny(&reason),
    }
}
