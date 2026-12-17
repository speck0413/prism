//! A draft owns a private, randomly named directory until session.send moves it
//! into a chat. The saved conversation only names originals, even across model changes.
mod convert;
pub mod library;
use crate::{templates::message, workspace::Workspace};
use anyhow::{ensure, Result};
pub use library::Status;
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
        "attach_heic",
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

/// How attachments reach the agent (`[attachments] mode` in prism.toml, a benchmark switch kept
/// out of the settings screens; see docs/DESIGN.md, "Attachment arms"). A Code Mode arm
/// (`prism docs query`, a JavaScript program against the library) was measured against `library`
/// on the 30 corpus questions of the attach-tokens benchmark with Haiku and removed: about
/// as many tokens per right answer (2.5% fewer), one more wrong answer, 17% more cost per right
/// answer (DESIGN.md, "Attachment arms").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// The chat's document library, read with `prism docs search/read/list/raw`.
    #[default]
    Library,
    /// docmill's Markdown as a plain file beside the original.
    Markdown,
    /// The original only.
    Source,
    /// The page text Prism used before docmill (PDF only; see convert.rs).
    Lopdf,
}

impl Mode {
    pub fn of(ws: &Workspace) -> Mode {
        crate::config::Config::load(ws)
            .map(|c| c.attachments.mode)
            .unwrap_or_default()
    }
}

/// The most pages one attachment may have.
pub const MAX_PAGES: usize = 3000;

/// Store the original in a new draft folder and return its path at once; a file docmill reads is
/// converted on a worker thread (see [`status`]).
pub fn stage(ws: &Workspace, raw: &str, data: &[u8]) -> Result<String> {
    ensure!(data.len() <= MAX, words("attach_large"));
    ensure!(!data.is_empty(), words("attach_empty"));
    let mut name = safe_name(raw);
    let mut kind = ext(&name);
    // An iPhone photo becomes a JPEG where the system can do it; elsewhere it says so plainly.
    let converted;
    let mut data = data;
    if matches!(kind.as_str(), "heic" | "heif") {
        converted = heic_to_jpeg(data)?;
        data = &converted;
        name = format!(
            "{}.jpg",
            name.rsplit_once('.').map_or("photo", |(stem, _)| stem)
        );
        kind = "jpg".into();
    }
    ensure!(
        matches!(kind.as_str(), "pptx" | "docx" | "xlsx" | "pdf")
            || matches!(kind.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif")
            || (!matches!(kind.as_str(), "doc" | "ppt" | "xls" | "exe" | "zip")
                && !data.contains(&0)
                && std::str::from_utf8(data).is_ok()),
        words("attach_type")
    );
    let dir = directory(ws, &[".prism", "uploads"])?;
    sweep(ws);
    crate::init::ensure_ignored(ws, "uploads/")?;
    let tmp = tempfile::Builder::new()
        .prefix("draft-")
        .rand_bytes(20)
        .tempdir_in(dir)?;
    let file = tmp.path().join(&name);
    crate::statefile::write(&file, data)?;
    let token = tmp.keep();
    let mode = Mode::of(ws);
    if library::supported(&kind) && mode != Mode::Source {
        library::start(file, mode);
    }
    Ok(format!(
        ".prism/uploads/{}/{}",
        token.file_name().unwrap().to_string_lossy(),
        name
    ))
}

/// A HEIC/HEIF photo as JPEG bytes. Only macOS can read the format without anything installed
/// (its own `sips`); no HEVC decoder is bundled for Linux or Windows, so there the person is told
/// how to share the photo as a JPEG.
#[cfg(target_os = "macos")]
fn heic_to_jpeg(data: &[u8]) -> Result<Vec<u8>> {
    let dir = tempfile::tempdir()?;
    let (from, to) = (dir.path().join("in.heic"), dir.path().join("out.jpg"));
    fs::write(&from, data)?;
    let done = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "jpeg"])
        .arg(&from)
        .arg("--out")
        .arg(&to)
        .output();
    match done {
        Ok(o) if o.status.success() => {
            fs::read(&to).map_err(|_| anyhow::anyhow!(words("attach_heic")))
        }
        _ => anyhow::bail!(words("attach_heic")),
    }
}
#[cfg(not(target_os = "macos"))]
fn heic_to_jpeg(_data: &[u8]) -> Result<Vec<u8>> {
    anyhow::bail!(words("attach_heic"))
}

/// How long an upload draft or a raw copy may sit unused before it is swept.
const STALE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Remove the drafts of interrupted uploads and the raw copies of `prism docs raw` that nobody
/// has touched for a day. Best effort: a folder that cannot be removed stays for the next sweep.
pub fn sweep(ws: &Workspace) {
    sweep_older(ws, STALE);
}

fn sweep_older(ws: &Workspace, age: std::time::Duration) {
    for (parts, drafts) in [([".prism", "uploads"], true), ([".prism", "tmp"], false)] {
        let Ok(dir) = ws
            .root
            .canonicalize()
            .map(|r| r.join(parts[0]).join(parts[1]))
        else {
            continue;
        };
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let mine = if drafts {
                token(&name)
            } else {
                name.starts_with(library::RAW_PREFIX)
            };
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|e| e >= age);
            if mine && old && entry.file_type().is_ok_and(|t| t.is_dir()) {
                library::cancel(&entry.path());
                library::finish(&entry.path());
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
}

fn draft_dir(ws: &Workspace, path: &str) -> Option<PathBuf> {
    let parts: Vec<_> = path.split('/').collect();
    let [".prism", "uploads", id, name] = parts.as_slice() else {
        return None;
    };
    (token(id) && safe_name(name) == *name)
        .then(|| directory(ws, &[".prism", "uploads"]).ok())
        .flatten()
        .map(|d| d.join(id))
}

/// The conversion state of a staged draft, when this process converts it (none: nothing to wait
/// for).
pub fn status(ws: &Workspace, path: &str) -> Option<Status> {
    library::status(&draft_dir(ws, path)?)
}

/// Stop a staged draft's conversion (the chat's Stop while a message waits for it).
pub fn cancel(ws: &Workspace, path: &str) {
    if let Some(dir) = draft_dir(ws, path) {
        library::cancel(&dir);
    }
}

/// The chip's words for a conversion state.
pub fn status_words(status: &Status) -> String {
    match status {
        // The page being converted: "page 1 of 8" before the first one is done.
        Status::Converting { done, total } if *total > 0 => message(
            None,
            "attach_converting_page",
            &[
                (
                    "done",
                    &crate::text::thousands((*done + 1).min(*total) as u64),
                ),
                ("total", &crate::text::thousands(*total as u64)),
            ],
        ),
        Status::Converting { .. } => words("attach_converting"),
        Status::Ready { note } => note.clone(),
        Status::Failed { reason } => reason.clone(),
    }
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

/// Whether the project is a chat project (`[project] kind = "chat"`): its attachments live in a
/// visible `files/` folder instead of the chat's hidden uploads.
pub fn chat_project(ws: &Workspace) -> bool {
    crate::config::Config::load(ws).is_ok_and(|c| c.project.is_chat())
}

/// `files/<name>`: where a chat project keeps what people attach.
pub fn in_files(path: &str) -> bool {
    path.strip_prefix("files/")
        .is_some_and(|n| !n.is_empty() && !n.contains('/'))
}

/// Whether a path is an attachment Prism handles for the agent: a draft, a chat's saved upload,
/// or (in a chat project) a file of `files/`.
fn attached(ws: &Workspace, path: &str) -> bool {
    stored(path) || path.starts_with(".prism/uploads/") || (in_files(path) && chat_project(ws))
}

/// Where the converted text of `rel` is cached under `.prism` (the original stays where it is).
fn converted(rel: &str) -> String {
    let key = rel
        .strip_prefix(".prism/")
        .map_or(rel.to_string(), |r| format!("_prism/{r}"));
    format!(".prism/converted/{key}.md")
}

/// The Markdown copy of an attachment, as a project path: beside a chat's saved upload, under
/// `.prism/converted` for a file of a chat project's `files/` (so `files/` stays clean).
pub fn companion(path: &str) -> String {
    if in_files(path) {
        converted(path)
    } else {
        format!("{path}.md")
    }
}

/// `<root>/<companion>` and the file that holds its page count.
fn companion_files(ws: &Workspace, path: &str) -> (PathBuf, PathBuf) {
    let copy = ws.root.join(companion(path));
    let count = match copy.to_string_lossy().strip_suffix(".md") {
        Some(base) if in_files(path) => PathBuf::from(format!("{base}.pages")),
        _ => copy.with_file_name(".pages"),
    };
    (copy, count)
}

/// The text of a project file as Markdown, for the viewer's preview of a document: the copy
/// beside it or under `.prism/converted` when there is one that is not older than the file,
/// otherwise docmill converts it now and the result is kept under `.prism/converted`.
pub fn preview(ws: &Workspace, rel: &str) -> Result<String> {
    let file = crate::viewer::confined(&ws.root, rel).ok_or_else(|| anyhow::anyhow!("missing"))?;
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    let newer = |copy: &Path| match (modified(copy), modified(&file)) {
        (Some(c), Some(f)) => c >= f,
        _ => false,
    };
    let kept = converted(rel);
    for candidate in [format!("{rel}.md"), kept.clone()] {
        if let Some(copy) = crate::viewer::confined(&ws.root, &candidate).filter(|c| newer(c)) {
            return Ok(fs::read_to_string(copy)?);
        }
    }
    ensure!(library::supported(&ext(rel)), words("attach_type"));
    let copy = ws.root.join(&kept);
    let count = PathBuf::from(format!(
        "{}.pages",
        kept.strip_suffix(".md").unwrap_or(&kept)
    ));
    let count = ws.root.join(count);
    let _ = crate::init::ensure_ignored(ws, "converted/");
    library::markdown_at(&file, &copy, &count, Mode::Markdown, None, None)?;
    Ok(fs::read_to_string(copy)?)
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
    library::cancel(&dir);
    library::finish(&dir);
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
    sweep(ws);
    if draft && chat_project(ws) {
        return claim_into_files(ws, id, name);
    }
    let uploads = directory(ws, &[".prism", "chats", chat, "uploads"])?;
    // Older chats kept the draft name. A saved path can only reopen an existing file.
    let id = if draft && !uploads.join(id).exists() {
        let from = directory(ws, &[".prism", "uploads"])?.join(id);
        // Never move a folder a conversion is still writing to.
        library::finish(&from);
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

/// A chat project's draft goes to `files/<name>` (`name (2).ext` when that is taken); its
/// conversions move under `.prism/converted`. A note left in the draft's folder lets a retry after
/// a lost acknowledgement find the same file.
fn claim_into_files(ws: &Workspace, id: &str, name: &str) -> Result<String> {
    let uploads = directory(ws, &[".prism", "uploads"])?;
    let from = uploads.join(id);
    let note = from.join(".claimed");
    if let Ok(done) = fs::read_to_string(&note) {
        let done = done.trim().to_string();
        ensure!(
            in_files(&done) && ws.root.join(&done).is_file(),
            "missing attachment"
        );
        return Ok(done);
    }
    // Never move a folder a conversion is still writing to.
    library::finish(&from);
    ensure!(
        from.canonicalize()? == from && from.join(name).is_file(),
        "missing attachment"
    );
    let files = directory(ws, &["files"])?;
    let (stem, dot_ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    let mut n = 1;
    let final_name = loop {
        let candidate = if n == 1 {
            name.to_string()
        } else {
            format!("{stem} ({n}){dot_ext}")
        };
        // Reserve the name first, so two uploads never take the same one.
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(files.join(&candidate))
        {
            Ok(_) => break candidate,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e.into()),
        }
    };
    if let Err(e) = fs::rename(from.join(name), files.join(&final_name)) {
        let _ = fs::remove_file(files.join(&final_name));
        return Err(e.into());
    }
    let kept = directory(ws, &[".prism", "converted", "files"])?;
    let _ = crate::init::ensure_ignored(ws, "converted/");
    for (from_name, to_name) in [
        (format!("{name}.md"), format!("{final_name}.md")),
        (".pages".to_string(), format!("{final_name}.pages")),
        (library::FILE.to_string(), format!("{final_name}.docs")),
    ] {
        let src = from.join(&from_name);
        if src.is_file() {
            let _ = fs::rename(&src, kept.join(&to_name));
        }
    }
    let rel = format!("files/{final_name}");
    // What is left of the draft is only the note.
    if let Ok(entries) = fs::read_dir(&from) {
        for e in entries.flatten() {
            let _ = fs::remove_file(e.path());
        }
    }
    crate::statefile::write(&note, rel.as_bytes())?;
    Ok(rel)
}

/// How a backend gets the pictures of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pictures {
    /// The agent opens them itself with its Read tool (Claude).
    Read,
    /// The command line carries them (`--image`, `--file`): see [`image_files`].
    Flag,
    /// This backend cannot take them: the agent says so.
    Blind,
}

/// Expand Prism's own saved reference lines at the final backend boundary.
pub fn for_backend(ws: &Workspace, prompt: &str, claude: bool) -> String {
    expand(
        ws,
        prompt,
        if claude {
            Pictures::Read
        } else {
            Pictures::Blind
        },
    )
}

/// [`for_backend`] for a command line backend (Codex, OpenCode, agy, pi): pictures per
/// `pictures`, and the `prism docs` commands of the document library spelled with the real path of
/// the `prism` program, which a backend's sandbox may not have on its PATH.
pub fn for_cli(ws: &Workspace, prompt: &str, pictures: Pictures) -> String {
    let text = expand(ws, prompt, pictures);
    match prism_program() {
        Some(p) => text.replace("`prism docs ", &format!("`{p} docs ")),
        None => text,
    }
}

/// The `prism` program that sits beside the running program (the desktop app and the terminal
/// app ship it together), as a command word; `None` when there is none.
pub fn prism_program() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    program_beside(exe.parent()?)
}

pub fn program_beside(dir: &Path) -> Option<String> {
    let file = dir.join(if cfg!(windows) { "prism.exe" } else { "prism" });
    let shown = file.canonicalize().ok().filter(|f| f.is_file())?;
    let shown = shown.display().to_string();
    let shown = shown.strip_prefix(r"\\?\").unwrap_or(&shown).to_string();
    Some(if shown.contains(' ') {
        format!("\"{shown}\"")
    } else {
        shown
    })
}

/// The pictures a message attaches, as real files in the project, in the order they appear.
pub fn image_files(ws: &Workspace, prompt: &str) -> Vec<PathBuf> {
    let template = message(Some(ws), "attached_file", &[("path", "\x01")]);
    let Some((pre, post)) = template.split_once('\x01') else {
        return vec![];
    };
    let mut out: Vec<PathBuf> = vec![];
    for line in prompt.split('\n') {
        let Some(path) = line.strip_prefix(pre).and_then(|l| l.strip_suffix(post)) else {
            continue;
        };
        if !matches!(ext(path).as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif")
            || !attached(ws, path)
        {
            continue;
        }
        if let Some(f) = crate::viewer::confined(&ws.root, path).filter(|f| f.is_file()) {
            if !out.contains(&f) {
                out.push(f);
            }
        }
    }
    out
}

fn expand(ws: &Workspace, prompt: &str, pictures: Pictures) -> String {
    if !prompt.contains(".prism/") && !prompt.contains("files/") {
        return prompt.into();
    }
    let template = message(Some(ws), "attached_file", &[("path", "\x01")]);
    let Some((pre, post)) = template.split_once('\x01') else {
        return prompt.into();
    };
    let mode = Mode::of(ws);
    let mut library = None;
    let mut last = None;
    let mut out: Vec<String> = prompt
        .split('\n')
        .enumerate()
        .map(|(i, line)| {
            let Some(path) = line.strip_prefix(pre).and_then(|l| l.strip_suffix(post)) else {
                return line.into();
            };
            if !attached(ws, path) {
                return line.into();
            }
            last = Some(i);
            let Some(file) = crate::viewer::confined(&ws.root, path) else {
                return words("attached_missing");
            };
            let size = file.metadata().map_or(0, |m| m.len()).to_string();
            let how = describe(ws, path, &file, mode, pictures, &mut library);
            message(
                Some(ws),
                "attached_info",
                &[("path", path), ("size", &size), ("how", &how)],
            )
        })
        .collect();
    if let (Some(lib), Some(at)) = (library, last) {
        out.insert(
            at + 1,
            crate::templates::text(Some(ws), "docs-library", &[("library", &lib)]),
        );
    }
    out.join("\n")
}

/// How the agent reads one attached file, for the chosen mode. A library line sets `library`, so
/// the commands are explained once, after the last file.
fn describe(
    ws: &Workspace,
    path: &str,
    file: &Path,
    mode: Mode,
    pictures: Pictures,
    library: &mut Option<String>,
) -> String {
    let claude = pictures == Pictures::Read;
    let msg = |key, vars: &[(&str, &str)]| message(Some(ws), key, vars);
    let read = |p: &str| msg("attached_read", &[("file", p)]);
    let kind = ext(path);
    let markdown = || {
        let (copy, count) = companion_files(ws, path);
        library::markdown_at(file, &copy, &count, mode, None, None)
    };
    let original = |reason: Option<String>| {
        let how = match kind.as_str() {
            "pdf" if claude => msg("attached_pdf_source", &[]),
            "csv" | "tsv" | "html" | "htm" | "md" | "markdown" => read(path),
            _ => msg("attached_missing", &[]),
        };
        match reason {
            Some(r) => msg("attached_unconverted", &[("reason", &r), ("how", &how)]),
            None => how,
        }
    };
    match kind.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" => msg(
            match pictures {
                Pictures::Read => "attached_image",
                Pictures::Flag => "attached_image_sent",
                Pictures::Blind => "attached_blind",
            },
            &[],
        ),
        "doc" | "xls" | "ppt" | "zip" | "heic" => msg("attached_missing", &[]),
        k if !library::supported(k) => read(path),
        _ if !stored(path) && !attached(ws, path) => msg("attached_missing", &[]),
        _ if mode == Mode::Source => original(None),
        _ if mode == Mode::Library => match library::ensure(ws, path) {
            Ok(doc) => {
                let lib = library::of_upload(ws, path)
                    .and_then(|l| {
                        l.strip_prefix(&ws.root)
                            .ok()
                            .map(|p| p.to_string_lossy().replace('\\', "/"))
                    })
                    .unwrap_or_default();
                let how = msg(
                    "attached_doc",
                    &[
                        ("doc", &doc.id.to_string()),
                        ("pages", &crate::text::plural(doc.pages, "page", "pages")),
                    ],
                );
                library.get_or_insert(lib);
                how
            }
            Err(e) => original(Some(e.to_string())),
        },
        _ => match markdown() {
            Ok(pages) => {
                let how = read(&companion(path));
                if pages > 1 {
                    msg(
                        "attached_pdf_text",
                        &[("pages", &pages.to_string()), ("how", &how)],
                    )
                } else {
                    how
                }
            }
            Err(e) => original(Some(e.to_string())),
        },
    }
}
