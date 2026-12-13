//! A draft owns a private, randomly named directory until session.send moves it
//! into a chat. The saved conversation only names originals, even across model changes.
mod convert;
use crate::{templates::message, workspace::Workspace};
use anyhow::{ensure, Result};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const MAX: usize = 20 * 1024 * 1024;
pub fn failure(error: &anyhow::Error) -> String {
    let reason = error.to_string();
    if [
        "attach_empty",
        "attach_large",
        "attach_type",
        "attach_invalid",
    ]
    .iter()
    .any(|key| words(key) == reason)
    {
        reason
    } else {
        words("attach_failed")
    }
}

pub fn words(key: &str) -> String {
    message(None, key, &[])
}
fn ext(name: &str) -> String {
    name.rsplit_once('.')
        .map_or(String::new(), |(_, e)| e.to_ascii_lowercase())
}
fn safe_name(raw: &str) -> String {
    let leaf = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = leaf
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.');
    let cleaned: String = cleaned.chars().take(100).collect();
    if cleaned.trim().is_empty() {
        "file".to_string()
    } else {
        cleaned
    }
}

fn directory(ws: &Workspace, parts: &[&str]) -> Result<PathBuf> {
    let mut dir = ws.root.canonicalize()?;
    for part in parts {
        ensure!(
            !part.is_empty() && !part.starts_with('.') || *part == ".prism",
            "invalid folder"
        );
        ensure!(!part.contains(['/', '\\', ':']), "invalid folder");
        dir.push(part);
        if !dir.exists() {
            fs::create_dir_all(&dir)?;
        }
        ensure!(
            dir.canonicalize()? == dir && dir.is_dir(),
            "invalid attachment folder"
        );
    }
    Ok(dir)
}

pub fn stage(ws: &Workspace, raw: &str, data: &[u8]) -> Result<String> {
    ensure!(data.len() <= MAX, words("attach_large"));
    ensure!(!data.is_empty(), words("attach_empty"));
    let name = safe_name(raw);
    let kind = ext(&name);
    let convert = matches!(kind.as_str(), "pptx" | "docx" | "xlsx" | "pdf" | "csv");
    ensure!(
        convert
            || matches!(kind.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif")
            || (!matches!(
                kind.as_str(),
                "doc" | "ppt" | "xls" | "exe" | "heic" | "zip"
            ) && !data.contains(&0)
                && std::str::from_utf8(data).is_ok()),
        words("attach_type")
    );
    let dir = directory(ws, &[".prism", "uploads"])?;
    crate::init::ensure_ignored(ws, "uploads/")?;
    let tmp = tempfile::Builder::new()
        .prefix("draft-")
        .rand_bytes(20)
        .tempdir_in(dir)?;
    fs::write(tmp.path().join(&name), data)?;
    if convert {
        convert::write(tmp.path(), &name, &kind, data)
            .map_err(|_| anyhow::anyhow!(words("attach_invalid")))?;
    }
    let token = tmp.keep();
    Ok(format!(
        ".prism/uploads/{}/{}",
        token.file_name().unwrap().to_string_lossy(),
        name
    ))
}

fn token(id: &str) -> bool {
    id.starts_with("draft-")
        && id.len() == 26
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn number(id: &str) -> bool {
    !id.is_empty() && !id.starts_with('0') && id.bytes().all(|b| b.is_ascii_digit())
}

pub fn stored(path: &str) -> bool {
    let parts: Vec<_> = path.split('/').collect();
    matches!(parts.as_slice(), [".prism","chats",_,"uploads",id,_] if token(id) || number(id))
}

/// Remove a cancelled draft. Never follow links or accept a saved path here.
pub fn discard(ws: &Workspace, path: &str) -> Result<()> {
    let parts: Vec<_> = path.split('/').collect();
    let [".prism", "uploads", id, name] = parts.as_slice() else {
        anyhow::bail!("invalid draft")
    };
    ensure!(token(id) && safe_name(name) == *name, "invalid draft");
    let dir = directory(ws, &[".prism", "uploads"])?.join(id);
    ensure!(
        dir.canonicalize()? == dir && dir.join(name).is_file(),
        "invalid draft"
    );
    fs::remove_dir_all(dir)?;
    Ok(())
}

// Move a hidden receipt with the file in one rename. A retry can find
// the original token only in the chat that won the rename.
fn save(from: &Path, uploads: &Path, id: &str, name: &str) -> Result<String> {
    let receipt = format!(".{id}");
    if !from.try_exists()? {
        for entry in fs::read_dir(uploads)? {
            let entry = entry?;
            let folder = entry.file_name().to_string_lossy().into_owned();
            if number(&folder)
                && entry.file_type()?.is_dir()
                && entry.path().join(&receipt).is_dir()
            {
                return Ok(folder);
            }
        }
        anyhow::bail!("missing attachment");
    }
    ensure!(
        from.canonicalize()? == from && from.join(name).is_file(),
        "missing attachment"
    );
    fs::create_dir_all(from.join(receipt))?;
    let mut next = 1;
    loop {
        let to = uploads.join(next.to_string());
        if !to.try_exists()? {
            match fs::rename(from, &to) {
                Ok(()) => return Ok(next.to_string()),
                Err(_) if to.exists() => (), // Another upload took this number.
                Err(e) => return Err(e.into()),
            }
        }
        next += 1;
    }
}

/// Retrying the same draft after a lost acknowledgement must find the same file.
pub fn claim(ws: &Workspace, chat: &str, path: &str) -> Result<String> {
    let parts: Vec<_> = path.split('/').collect();
    let (id, name, draft) = match parts.as_slice() {
        [".prism", "uploads", id, name] if token(id) => (*id, *name, true),
        [".prism", "chats", owner, "uploads", id, name] if *owner == chat && stored(path) => {
            (*id, *name, false)
        }
        _ => anyhow::bail!("invalid attachment"),
    };
    ensure!(safe_name(name) == name, "invalid attachment");
    let uploads = directory(ws, &[".prism", "chats", chat, "uploads"])?;
    // Older chats kept the draft name. A saved path can only reopen an existing file.
    let id = if draft && !uploads.join(id).exists() {
        let from = directory(ws, &[".prism", "uploads"])?.join(id);
        save(&from, &uploads, id, name)?
    } else {
        id.to_string()
    };
    let file = uploads.join(&id).join(name);
    ensure!(
        file.canonicalize()? == file && file.is_file(),
        "invalid attachment"
    );
    Ok(format!(".prism/chats/{chat}/uploads/{id}/{name}"))
}

/// Expand Prism's own saved reference lines at the final backend boundary.
pub fn for_backend(ws: &Workspace, prompt: &str, claude: bool) -> String {
    if !prompt.contains(".prism/") {
        return prompt.into();
    }
    let template = message(Some(ws), "attached_file", &[("path", "\x01")]);
    let Some((pre, post)) = template.split_once('\x01') else {
        return prompt.into();
    };
    prompt
        .split('\n')
        .map(|line| {
            let Some(path) = line.strip_prefix(pre).and_then(|l| l.strip_suffix(post)) else {
                return line.into();
            };
            if !stored(path) && !path.starts_with(".prism/uploads/") {
                return line.into();
            }
            let Some(file) = crate::viewer::confined(&ws.root, path) else {
                return words("attached_missing");
            };
            let size = file.metadata().map_or(0, |m| m.len()).to_string();
            let copy = format!("{path}.md");
            let msg = |key, vars: &[(&str, &str)]| message(Some(ws), key, vars);
            let read = |p: &str| msg("attached_read", &[("file", p)]);
            let kind = ext(path);
            let pages = if kind == "pdf" && stored(path) {
                let count = file.with_file_name(".pages");
                fs::symlink_metadata(&count)
                    .ok()
                    .filter(|m| m.is_file() && m.len() <= 8)
                    .and_then(|_| fs::read_to_string(count).ok())
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or_default()
            } else {
                0
            };
            let how = match kind.as_str() {
                "png" | "jpg" | "jpeg" | "webp" | "gif" => msg(
                    if claude {
                        "attached_image"
                    } else {
                        "attached_blind"
                    },
                    &[],
                ),
                "csv" if claude => read(path),
                "pdf" | "docx" | "pptx" | "xlsx" | "csv" => {
                    if !stored(path) || crate::viewer::confined(&ws.root, &copy).is_none() {
                        msg("attached_missing", &[])
                    } else {
                        let visual = claude && kind == "pdf";
                        let how = if visual {
                            msg("attached_pdf_visual", &[("file", &copy)])
                        } else {
                            read(&copy)
                        };
                        match pages {
                            1 if visual => msg("attached_pdf_single", &[("how", &how)]),
                            0 | 1 => how,
                            _ => msg(
                                "attached_pdf_text",
                                &[("pages", &pages.to_string()), ("how", &how)],
                            ),
                        }
                    }
                }
                "doc" | "xls" | "ppt" | "zip" | "heic" => msg("attached_missing", &[]),
                _ => read(path),
            };
            msg(
                "attached_info",
                &[("path", path), ("size", &size), ("how", &how)],
            )
        })
        .collect::<Vec<String>>()
        .join("\n")
}
