//! Claude Code's own transcript of a session (`<config dir>/projects/<folder>/<session>.jsonl`):
//! the turns of a conversation Prism did not record itself (a chat recovered after an update).

use serde_json::Value;
use std::path::{Path, PathBuf};

/// One turn of the conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub user: String,
    pub answer: String,
    /// The id of the turn's last assistant message: the session can be continued up to here.
    pub msg: String,
}

/// The text of a real prompt of the person (not a tool result, not a note of the program).
fn prompt_text(v: &Value) -> Option<String> {
    if v["isSidechain"] == true || v["isMeta"] == true {
        return None;
    }
    let c = &v["message"]["content"];
    let text = match c {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => {
            if blocks.iter().any(|b| b["type"] == "tool_result") {
                return None;
            }
            blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        }
        _ => return None,
    };
    let text = text.trim().to_string();
    (!text.is_empty() && !text.starts_with("<command-") && !text.starts_with("<local-command"))
        .then_some(text)
}

/// The turns of a transcript, oldest first. A turn without an answer is kept (its answer is
/// empty); lines that are neither prompts nor answers are skipped.
pub fn read(text: &str) -> Vec<Turn> {
    let mut out: Vec<Turn> = Vec::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match v["type"].as_str() {
            Some("user") => {
                if let Some(user) = prompt_text(&v) {
                    out.push(Turn {
                        user,
                        answer: String::new(),
                        msg: String::new(),
                    });
                }
            }
            Some("assistant") if v["isSidechain"] != true => {
                let Some(t) = out.last_mut() else { continue };
                let text: Vec<&str> = v["message"]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|b| b["type"] == "text")
                    .filter_map(|b| b["text"].as_str())
                    .filter(|s| !s.trim().is_empty())
                    .collect();
                if !text.is_empty() {
                    if !t.answer.is_empty() {
                        t.answer.push_str("\n\n");
                    }
                    t.answer.push_str(text.join("\n\n").trim());
                }
                if let Some(id) = v["uuid"].as_str().filter(|u| !u.is_empty()) {
                    t.msg = id.to_string();
                }
            }
            _ => {}
        }
    }
    out
}

/// The transcript file of `session`, looked for in each folder of `dirs` (Claude's config
/// folders), in every project folder.
pub fn find(dirs: &[PathBuf], session: &str) -> Option<PathBuf> {
    if session.is_empty() || session.contains(['/', '\\']) || session.contains("..") {
        return None;
    }
    let name = format!("{session}.jsonl");
    dirs.iter().find_map(|d| {
        std::fs::read_dir(d.join("projects"))
            .ok()?
            .flatten()
            .map(|e| e.path().join(&name))
            .find(|p| p.is_file())
    })
}

/// Claude's config folders on this machine: `$CLAUDE_CONFIG_DIR`, then `~/.claude`.
pub fn config_dirs() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .into_iter()
        .collect();
    if let Some(h) = crate::rpc::home_dir() {
        v.push(h.join(".claude"));
    }
    v
}

/// The turns of `session` and the file's age mark (seconds since 1970), empty when its
/// transcript cannot be found.
pub fn load(dirs: &[PathBuf], session: &str) -> (Vec<Turn>, u64) {
    let Some(p) = find(dirs, session) else {
        return (Vec::new(), 0);
    };
    let at = std::fs::metadata(&p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    (
        std::fs::read_to_string(Path::new(&p))
            .map(|t| read(&t))
            .unwrap_or_default(),
        at,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_are_the_prompts_and_the_text_answers_with_the_last_message_id() {
        let t = [
            r#"{"type":"user","message":{"content":"first question"}}"#,
            r#"{"type":"assistant","uuid":"a1","message":{"content":[{"type":"thinking","thinking":"hm"}]}}"#,
            r#"{"type":"assistant","uuid":"a2","message":{"content":[{"type":"tool_use","id":"t","name":"Read","input":{}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"x"}]}}"#,
            r#"{"type":"assistant","uuid":"a3","message":{"content":[{"type":"text","text":"first answer"}]}}"#,
            r#"{"type":"user","isMeta":true,"message":{"content":"meta"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"text","text":"second question"}]}}"#,
            r#"{"type":"assistant","uuid":"a4","message":{"content":[{"type":"text","text":"second answer"}]}}"#,
            "not json",
        ]
        .join("\n");
        let turns = read(&t);
        assert_eq!(turns.len(), 2, "{turns:?}");
        assert_eq!(turns[0].user, "first question");
        assert_eq!(turns[0].answer, "first answer");
        assert_eq!(turns[0].msg, "a3");
        assert_eq!(turns[1].user, "second question");
        assert_eq!(turns[1].msg, "a4");
    }

    #[test]
    fn a_transcript_is_found_in_any_project_folder_and_a_bad_id_is_not_looked_up() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("projects/some-folder");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("sid1.jsonl"), "").unwrap();
        let dirs = vec![d.path().to_path_buf()];
        assert!(find(&dirs, "sid1").is_some());
        assert!(find(&dirs, "nope").is_none());
        assert!(find(&dirs, "../sid1").is_none());
    }
}
