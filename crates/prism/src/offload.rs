//! PostToolUse. Silence leaves the original tool result in place.
use prism_core::{config::Config, templates, workspace::Workspace};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub fn run() {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return;
    }
    if let Some(out) =
        std::env::var_os("PRISM_OFFLOAD_DIR").and_then(|dir| answer(&input, &PathBuf::from(dir)))
    {
        let _ = std::io::stdout().write_all(out.as_bytes());
    }
}

fn answer(input: &str, dir: &Path) -> Option<String> {
    let mut event: Value = serde_json::from_str(input).ok()?;
    if event["hook_event_name"] != "PostToolUse" {
        return None;
    }
    // Never take a destination from the tool, its arguments or its working directory.
    let base = dir.parent()?;
    let ws = Workspace::at(base.parent()?.parent()?);
    if base != ws.dir().join("tmp")
        || dir.is_symlink()
        || base.is_symlink()
        || ws.dir().is_symlink()
    {
        return None;
    }
    let cfg = Config::load(&ws).ok()?.claude;
    if cfg.offload_chars == 0 || cfg.preview_chars == 0 {
        return None;
    }
    let mut result = event.get_mut("tool_response")?.take();
    let mut files = vec![];
    let mut shorten = |text: &str, limit: usize, filenames: bool| -> Option<String> {
        let n = text.chars().count();
        if n <= limit {
            return Some(text.to_owned());
        }
        let mut file = tempfile::Builder::new()
            .prefix("output-")
            .suffix(".txt")
            .tempfile_in(dir)
            .ok()?;
        file.write_all(text.as_bytes()).ok()?;
        let path = file.path().to_str()?;
        let notice = templates::message(Some(&ws), "tool_spool", &[("path", path)]);
        if !notice.contains(path) {
            return None;
        }
        let keep = cfg.preview_chars.min(n / 4);
        let head = &text[..text.char_indices().nth(keep)?.0];
        let tail = &text[text.char_indices().nth(n - keep)?.0..];
        // Never present a partial filename as a match.
        let (head, tail) = if filenames {
            (
                head.rsplit_once('\n')
                    .map_or(text.lines().next()?, |(h, _)| h),
                tail.split_once('\n')
                    .map_or(text.lines().last()?, |(_, t)| t),
            )
        } else {
            (head, tail)
        };
        files.push(file);
        Some(format!("{head}\n{notice}\n{tail}"))
    };
    match event["tool_name"].as_str()? {
        "Bash" if result["isImage"] != true => {
            let stdout = result["stdout"].as_str()?.chars().count();
            let stderr = result["stderr"].as_str()?.chars().count();
            if stdout + stderr <= cfg.offload_chars {
                return None;
            }
            // Keep a short diagnostic intact when the other stream is large.
            for key in ["stdout", "stderr"] {
                result[key] = Value::String(shorten(
                    result[key].as_str()?,
                    cfg.offload_chars / 2,
                    false,
                )?);
            }
        }
        "Read" if result["type"] == "text" => {
            let field = result.get_mut("file")?.get_mut("content")?;
            *field = Value::String(shorten(field.as_str()?, cfg.offload_chars, false)?);
        }
        "Grep" if result["mode"] == "files_with_matches" => {
            let names = result["filenames"]
                .as_array()?
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()?;
            let preview = shorten(&names.join("\n"), cfg.offload_chars, true)?;
            result["filenames"] = json!(preview.lines().collect::<Vec<_>>());
        }
        "Grep" if matches!(result["mode"].as_str(), Some("content" | "count")) => {
            result["content"] = Value::String(shorten(
                result["content"].as_str()?,
                cfg.offload_chars,
                false,
            )?);
        }
        _ => return None,
    }
    if files.is_empty() {
        return None;
    }
    for file in files {
        file.keep().ok()?;
    }
    Some(
        json!({"hookSpecificOutput":{"hookEventName":"PostToolUse","updatedToolOutput":result}})
            .to_string(),
    )
}
