//! `prism hook pre_tool`: the command Claude Code runs for its PreToolUse hook.
//!
//! Input (stdin): the hook JSON, e.g. `{"hook_event_name":"PreToolUse","tool_name":"Bash",
//! "tool_input":{...},...}`. Output: nothing (exit 0) to allow; to deny, exit 0 with
//! `{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny",
//! "permissionDecisionReason":"..."}}` on stdout. Verify against the real CLI (docs/EXTENSIONS.md).

use super::{Extensions, PreTool};
use serde_json::{json, Value};

/// The stdout text for the hook input `stdin`: empty to leave the decision to the permission
/// rules, a JSON line to deny, or to allow the agent's own scratch folder. Input that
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
        // The workspace boundary: a shell command may not write or remove outside it.
        PreTool::Allow if tool == "Bash" => {
            workspace_denial(input["tool_input"]["command"].as_str())
                .map_or_else(String::new, |reason| deny(&reason))
        }
        PreTool::Allow if matches!(tool, "Read" | "Write" | "Edit") => {
            let path = input["tool_input"]["file_path"].as_str();
            if path.is_some_and(in_scratch_link) {
                allow("the prism scratch folder")
            } else {
                String::new()
            }
        }
        PreTool::Allow => String::new(),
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
        &[("brief_path", &ws.brief_path().display().to_string())],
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

/// The stdout text that allows the tool call without asking.
fn allow(reason: &str) -> String {
    json!({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": "allow",
        "permissionDecisionReason": reason,
    }})
    .to_string()
}

/// True when `path` is the call's `TMPDIR` (see `tmp`) outside the workspace, or lies below it,
/// and really ends up inside that folder: Claude's file tools refuse a path outside the
/// workspace, which kept the agent from reading its own screenshots. Links made inside the
/// scratch folder that lead elsewhere do not widen this.
fn in_scratch_link(path: &str) -> bool {
    let Some(ws) = std::env::current_dir()
        .ok()
        .and_then(|d| crate::workspace::Workspace::find(&d).ok())
    else {
        return false;
    };
    let Some(link) = std::env::var_os("TMPDIR").map(std::path::PathBuf::from) else {
        return false;
    };
    // A short call folder is a real folder of its own; a deep one is the workspace's scratch folder.
    let real = if link.starts_with(crate::sandbox::tmp_dir(&ws)) {
        crate::sandbox::tmp_dir(&ws)
    } else {
        link.clone()
    };
    scratch_path_ok(std::path::Path::new(path), &link, &real)
}

fn scratch_path_ok(path: &std::path::Path, link: &std::path::Path, real: &std::path::Path) -> bool {
    use std::path::Component;
    if !path.starts_with(link) || path.components().any(|c| c == Component::ParentDir) {
        return false;
    }
    let Ok(real) = real.canonicalize() else {
        return false;
    };
    // The file may not exist yet (a write): the nearest folder that does decides.
    let mut probe = Some(path);
    while let Some(p) = probe {
        if let Ok(c) = p.canonicalize() {
            return c.starts_with(&real);
        }
        probe = p.parent();
    }
    false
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

#[cfg(all(test, unix))]
mod tests {
    use super::scratch_path_ok;
    use std::os::unix::fs::symlink;

    #[test]
    fn only_the_scratch_link_and_what_really_lies_in_the_scratch_folder_is_allowed() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("ws/.prism/tmp");
        std::fs::create_dir_all(real.join("shots")).unwrap();
        std::fs::write(real.join("shots/a.png"), "x").unwrap();
        let link = d.path().join("hx1234");
        symlink(&real, &link).unwrap();
        let secret = d.path().join("secret");
        std::fs::create_dir_all(&secret).unwrap();
        symlink(&secret, real.join("escape")).unwrap();
        let ok = |p: &std::path::Path| scratch_path_ok(p, &link, &real);
        assert!(ok(&link.join("shots/a.png")), "a screenshot to read");
        assert!(ok(&link.join("shots/new.png")), "a file to write");
        assert!(!ok(&link.join("../ws/.prism/prism.toml")), "climbing out");
        assert!(
            !ok(&link.join("escape/f")),
            "a link inside leading elsewhere"
        );
        assert!(!ok(&d.path().join("secret/f")), "another place");
        assert!(
            !ok(&real.join("shots/a.png")),
            "no link: the normal rules apply"
        );
        // A short call folder is real: its own files are fine, a link out of it is not.
        let short = d.path().join("short");
        std::fs::create_dir_all(&short).unwrap();
        std::fs::write(short.join("a.png"), "x").unwrap();
        symlink(&secret, short.join("escape")).unwrap();
        assert!(scratch_path_ok(&short.join("a.png"), &short, &short));
        assert!(!scratch_path_ok(&short.join("escape/f"), &short, &short));
    }
}
