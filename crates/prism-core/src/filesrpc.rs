//! The read-only file and git methods of the rpc server (`files.*`, `git.*`): browse the project
//! tree, open a file, search names, and see what changed. Everything is confined to the workspace
//! folder: a path that is absolute, climbs out with `..`, or leads through a link to somewhere
//! else is refused. Git is run with fixed argument lists, never a shell string, and only for
//! reading.

use crate::rpc::{ErrorKind, RpcError};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

type Res = Result<Value, RpcError>;

/// A text file is sent whole up to this size; larger ones say so.
const MAX_TEXT: u64 = 512 * 1024;
/// An image is sent (as base64) up to this size.
const MAX_IMAGE: u64 = 6 * 1024 * 1024;
/// Names a search returns at most.
const MAX_HITS: usize = 200;
/// A diff is cut here (whole lines).
const MAX_DIFF: usize = 1024 * 1024;
/// Commits in the log.
const LOG_COUNT: &str = "-30";

/// One of the `files.*` / `git.*` methods by name, with its params as the wire carries them: what a
/// local workspace answers for the desktop app (the rpc server has its own parameter checks).
pub fn call(root: &Path, method: &str, params: &Value) -> Res {
    let text = |k: &str| params.get(k).and_then(Value::as_str);
    let flag = |k: &str| params.get(k).and_then(Value::as_bool).unwrap_or(false);
    let need = |k: &str| {
        text(k).ok_or_else(|| {
            err(
                ErrorKind::BadParams,
                format!("`{k}` (a string) is required"),
            )
        })
    };
    match method {
        "files.list" => list(root, text("dir").unwrap_or(""), flag("ignored")),
        "files.read" => read(root, need("file")?),
        "files.search" => search(root, need("query")?, flag("ignored")),
        "git.status" => git_status(root),
        "git.diff" => git_diff(root, text("file"), flag("full")),
        "git.log" => git_log(root),
        "git.show" => git_show(root, need("commit")?),
        "git.uncommitted" => uncommitted(root),
        "git.commit_mine" => commit_mine(root, params.get("files"), need("message")?),
        _ => Err(err(
            ErrorKind::BadParams,
            format!("{method} is not a file method"),
        )),
    }
}

fn err(kind: ErrorKind, message: impl Into<String>) -> RpcError {
    RpcError::new(kind, message)
}

/// The absolute path of project-relative `rel` inside `root`, which must exist. Refuses an
/// absolute path, `..`, and anything whose real location is outside the project (a link out).
pub fn confine(root: &Path, rel: &str) -> Result<PathBuf, RpcError> {
    let bad = || {
        err(
            ErrorKind::BadPath,
            format!("{rel:?} is not a path inside the project"),
        )
    };
    let p = Path::new(rel);
    if rel.contains('\0') {
        return Err(bad());
    }
    for c in p.components() {
        match c {
            Component::Normal(_) | Component::CurDir => {}
            _ => return Err(bad()),
        }
    }
    let root = root.canonicalize().map_err(|_| bad())?;
    let full = root.join(p).canonicalize().map_err(|_| {
        err(
            ErrorKind::NotFound,
            format!("{rel:?} does not exist in the project"),
        )
    })?;
    if !full.starts_with(&root) {
        return Err(bad());
    }
    Ok(full)
}

/// `git` with a fixed argument list in `root`, its output when it succeeds.
fn git(root: &Path, args: &[&str], stdin: Option<&[u8]>) -> Option<Vec<u8>> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    let mut child = cmd.spawn().ok()?;
    if let (Some(data), Some(mut si)) = (stdin, child.stdin.take()) {
        let data = data.to_vec();
        // Written on its own thread: a long list never blocks on a full pipe.
        std::thread::spawn(move || {
            let _ = si.write_all(&data);
        });
    }
    let out = child.wait_with_output().ok()?;
    out.status.success().then_some(out.stdout)
}

fn is_repo(root: &Path) -> bool {
    git(root, &["rev-parse", "--is-inside-work-tree"], None)
        .is_some_and(|o| String::from_utf8_lossy(&o).trim() == "true")
}

/// Which of the project-relative `names` git ignores.
fn ignored_of(root: &Path, names: &[String]) -> HashSet<String> {
    if names.is_empty() {
        return HashSet::new();
    }
    let mut input = Vec::new();
    for n in names {
        input.extend_from_slice(n.as_bytes());
        input.push(0);
    }
    let Some(out) = git(root, &["check-ignore", "-z", "--stdin"], Some(&input)) else {
        return HashSet::new();
    };
    out.split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).trim_end_matches('/').to_string())
        .collect()
}

fn join_rel(dir: &str, name: &str) -> String {
    let dir = dir.trim_matches('/');
    if dir.is_empty() || dir == "." {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

/// `files.list`: the entries of one folder, folders first. `.git` is never listed; ignored
/// entries only when `show_ignored`.
pub fn list(root: &Path, dir: &str, show_ignored: bool) -> Res {
    let full = confine(root, dir)?;
    if !full.is_dir() {
        return Err(err(
            ErrorKind::BadPath,
            format!("{dir:?} is not a folder in the project"),
        ));
    }
    let mut rows: Vec<(String, &'static str, u64)> = Vec::new();
    for e in std::fs::read_dir(&full)
        .map_err(|e| err(ErrorKind::Internal, e.to_string()))?
        .flatten()
    {
        let name = e.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        // A link is listed as a link and never followed.
        let Ok(meta) = e.path().symlink_metadata() else {
            continue;
        };
        let (kind, size) = if meta.file_type().is_symlink() {
            ("link", 0)
        } else if meta.is_dir() {
            ("dir", 0)
        } else {
            ("file", meta.len())
        };
        rows.push((name, kind, size));
    }
    let names: Vec<String> = rows.iter().map(|r| join_rel(dir, &r.0)).collect();
    let ignored = ignored_of(root, &names);
    let mut entries: Vec<Value> = Vec::new();
    for ((name, kind, size), rel) in rows.into_iter().zip(names) {
        let is_ignored = ignored.contains(&rel);
        if is_ignored && !show_ignored {
            continue;
        }
        entries.push(json!({ "name": name, "kind": kind, "size": size, "ignored": is_ignored }));
    }
    entries.sort_by(|a, b| {
        let rank = |v: &Value| u8::from(v["kind"] != "dir");
        rank(a).cmp(&rank(b)).then_with(|| {
            a["name"]
                .as_str()
                .unwrap_or("")
                .to_lowercase()
                .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
        })
    });
    Ok(json!({ "dir": dir.trim_matches('/'), "entries": entries }))
}

fn image_mime(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// `files.read`: a file to look at. `kind` is `text` (with `text`), `image` (with `mime` and
/// base64 `data`), `large` or `binary` (size only).
pub fn read(root: &Path, file: &str) -> Res {
    let full = confine(root, file)?;
    if !full.is_file() {
        return Err(err(
            ErrorKind::BadPath,
            format!("{file:?} is not a file in the project"),
        ));
    }
    let size = std::fs::metadata(&full)
        .map_err(|e| err(ErrorKind::Internal, e.to_string()))?
        .len();
    let name = file.rsplit('/').next().unwrap_or(file);
    let say = |kind: &str| json!({ "kind": kind, "size": size });
    if let Some(mime) = image_mime(name) {
        if size > MAX_IMAGE {
            return Ok(say("large"));
        }
        let bytes = std::fs::read(&full).map_err(|e| err(ErrorKind::Internal, e.to_string()))?;
        return Ok(json!({ "kind": "image", "size": size, "mime": mime, "data": base64(&bytes) }));
    }
    if size > MAX_TEXT {
        return Ok(say("large"));
    }
    let bytes = std::fs::read(&full).map_err(|e| err(ErrorKind::Internal, e.to_string()))?;
    if bytes.contains(&0) {
        return Ok(say("binary"));
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok(json!({ "kind": "text", "size": size, "text": text })),
        Err(_) => Ok(say("binary")),
    }
}

/// `files.search`: project files whose name or path holds `query`, best first. Git lists the
/// files (so ignored ones are left out) unless `show_ignored` or the folder is no repository.
pub fn search(root: &Path, query: &str, show_ignored: bool) -> Res {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Ok(json!({ "hits": [], "cut": false }));
    }
    let mut files: Vec<String> = Vec::new();
    let listed = (!show_ignored && is_repo(root))
        .then(|| {
            git(
                root,
                &[
                    "ls-files",
                    "-z",
                    "--cached",
                    "--others",
                    "--exclude-standard",
                ],
                None,
            )
        })
        .flatten();
    match listed {
        Some(out) => {
            for s in out.split(|b| *b == 0).filter(|s| !s.is_empty()) {
                let rel = String::from_utf8_lossy(s).into_owned();
                // A listed file that is gone, or only a link, is not a hit.
                if root
                    .join(&rel)
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file())
                {
                    files.push(rel);
                }
            }
        }
        None => walk(root, "", &mut files, 20_000),
    }
    let mut hits: Vec<(u8, String)> = files
        .into_iter()
        .filter_map(|f| {
            let low = f.to_lowercase();
            let leaf = low.rsplit('/').next().unwrap_or(&low).to_string();
            if leaf.starts_with(&q) {
                Some((0, f))
            } else if leaf.contains(&q) {
                Some((1, f))
            } else if low.contains(&q) {
                Some((2, f))
            } else {
                None
            }
        })
        .collect();
    hits.sort();
    let cut = hits.len() > MAX_HITS;
    hits.truncate(MAX_HITS);
    Ok(json!({ "hits": hits.into_iter().map(|h| h.1).collect::<Vec<_>>(), "cut": cut }))
}

fn walk(root: &Path, dir: &str, out: &mut Vec<String>, limit: usize) {
    let Ok(rd) = std::fs::read_dir(root.join(dir)) else {
        return;
    };
    for e in rd.flatten() {
        if out.len() >= limit {
            return;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        let Ok(meta) = e.path().symlink_metadata() else {
            continue;
        };
        let rel = join_rel(dir, &name);
        if meta.is_dir() {
            walk(root, &rel, out, limit);
        } else if meta.is_file() {
            out.push(rel);
        }
    }
}

// ---------------------------------------------------------------- git

fn not_repo() -> RpcError {
    err(ErrorKind::NotFound, "this project is not a git repository")
}

/// `git.status`: the working tree against the last commit, grouped as changed, new and
/// deleted, with the lines added and removed of each file (`counts`: file to `[added, removed]`;
/// a binary file has none).
/// The person's changes that are not committed (what stops a build or run), and the commit
/// message offered for them.
pub fn uncommitted(root: &Path) -> Res {
    let files = crate::gitguard::uncommitted(root)
        .map_err(|e| err(ErrorKind::Internal, format!("{e:#}")))?;
    let why = if files.is_empty() {
        String::new()
    } else {
        crate::gitguard::Uncommitted {
            files: files.clone(),
        }
        .to_string()
    };
    Ok(json!({ "files": files, "why": why, "message": crate::gitguard::default_message(&files) }))
}

/// "Commit my changes first": one commit of exactly `files` (the list the person was shown)
/// with their message.
pub fn commit_mine(root: &Path, files: Option<&Value>, message: &str) -> Res {
    let files: Vec<String> = files
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    if files.is_empty() {
        return Err(err(
            ErrorKind::BadParams,
            "`files` (the uncommitted files) is required",
        ));
    }
    // Only files that really are uncommitted: never a path the page made up.
    let now = crate::gitguard::uncommitted(root)
        .map_err(|e| err(ErrorKind::Internal, format!("{e:#}")))?;
    if let Some(f) = files.iter().find(|f| !now.contains(f)) {
        return Err(err(
            ErrorKind::BadParams,
            format!("{f} has no uncommitted change"),
        ));
    }
    let hash = crate::gitguard::commit_mine(root, &files, message)
        .map_err(|e| err(ErrorKind::BadParams, format!("{e:#}")))?;
    Ok(json!({ "commit": hash }))
}

pub fn git_status(root: &Path) -> Res {
    if !is_repo(root) {
        return Err(not_repo());
    }
    let out = git(
        root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        None,
    )
    .ok_or_else(|| err(ErrorKind::Internal, "git status failed"))?;
    let (mut changed, mut new, mut deleted) = (Vec::new(), Vec::new(), Vec::new());
    let mut untracked = Vec::new();
    let mut parts = out.split(|b| *b == 0).filter(|s| !s.is_empty());
    while let Some(entry) = parts.next() {
        let s = String::from_utf8_lossy(entry).into_owned();
        if s.len() < 4 {
            continue;
        }
        let (x, y) = (s.as_bytes()[0] as char, s.as_bytes()[1] as char);
        let file = s[3..].to_string();
        if x == 'R' || x == 'C' {
            // The old name follows as its own entry.
            parts.next();
        }
        if x == '?' {
            untracked.push(file.clone());
            new.push(file);
        } else if x == 'A' && y != 'D' {
            new.push(file);
        } else if x == 'D' || y == 'D' {
            deleted.push(file);
        } else {
            changed.push(file);
        }
    }
    let branch = git(root, &["rev-parse", "--abbrev-ref", "HEAD"], None)
        .map(|o| String::from_utf8_lossy(&o).trim().to_string())
        .unwrap_or_default();
    let mut counts = serde_json::Map::new();
    let has_head = git(root, &["rev-parse", "--verify", "-q", "HEAD"], None).is_some();
    let mut args = vec!["diff", "--numstat", "-z", "--no-renames", "--no-ext-diff"];
    if has_head {
        args.push("HEAD");
    }
    for entry in git(root, &args, None)
        .unwrap_or_default()
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
    {
        let line = String::from_utf8_lossy(entry);
        let mut f = line.splitn(3, '\t');
        let (a, d, name) = (f.next(), f.next(), f.next());
        if let (Some(a), Some(d), Some(name)) = (a, d, name) {
            if let (Ok(a), Ok(d)) = (a.parse::<u64>(), d.parse::<u64>()) {
                counts.insert(name.to_string(), json!([a, d]));
            }
        }
    }
    for f in &untracked {
        if let Some(text) = new_text(root, f) {
            counts.insert(f.clone(), json!([text.lines().count(), 0]));
        }
    }
    Ok(
        json!({ "branch": branch, "changed": changed, "new": new, "deleted": deleted, "counts": counts }),
    )
}

/// The text of an untracked file inside the project, when it is a plain text file small enough
/// to show.
fn new_text(root: &Path, f: &str) -> Option<String> {
    let full = confine(root, f).ok()?;
    let meta = full.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_TEXT {
        return None;
    }
    String::from_utf8(std::fs::read(&full).ok()?).ok()
}

/// An untracked file as a diff that adds every line.
fn new_file_diff(f: &str, text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut d = format!(
        "diff --git a/{f} b/{f}\nnew file\n--- /dev/null\n+++ b/{f}\n@@ -0,0 +1,{} @@\n",
        lines.len()
    );
    for l in lines {
        d.push('+');
        d.push_str(l);
        d.push('\n');
    }
    d
}

/// A diff text cut to its limit at a whole line.
fn cut_diff(bytes: Vec<u8>) -> (String, bool) {
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if text.len() <= MAX_DIFF {
        return (text, false);
    }
    let mut at = MAX_DIFF;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    if let Some(nl) = text[..at].rfind('\n') {
        at = nl + 1;
    }
    text.truncate(at);
    (text, true)
}

/// A saved turn has the same wire format and size limit as the working diff.
pub fn turn_diff(root: &Path, chat: &str, id: &str) -> Res {
    let view = crate::checkpoint::review(root, chat, id)
        .map_err(|e| err(ErrorKind::NotFound, e.to_string()))?;
    let (diff, cut) = cut_diff(view.diff.into_bytes());
    Ok(json!({"diff":diff,"cut":cut,"files":view.files}))
}

/// `git.diff`: the unified diff of the working tree against the last commit (HEAD), of one
/// file or of everything, untracked files included (a new file reads as all added lines).
/// `full`: the whole file as context, so a viewer can fold the unchanged lines and open them.
pub fn git_diff(root: &Path, file: Option<&str>, full: bool) -> Res {
    if !is_repo(root) {
        return Err(not_repo());
    }
    if let Some(f) = file {
        let bad = || {
            err(
                ErrorKind::BadPath,
                format!("{f:?} is not a path inside the project"),
            )
        };
        if f.is_empty() || f.starts_with('-') || f.contains('\0') {
            return Err(bad());
        }
        if Path::new(f)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(bad());
        }
        let tracked = git(root, &["ls-files", "--error-unmatch", "--", f], None).is_some();
        if !tracked {
            // Untracked: show it as new, if it is a plain text file inside the project.
            confine(root, f)?;
            let d = new_text(root, f)
                .map(|t| new_file_diff(f, &t))
                .unwrap_or_default();
            return Ok(json!({ "diff": d, "cut": false }));
        }
    }
    let has_head = git(root, &["rev-parse", "--verify", "-q", "HEAD"], None).is_some();
    let mut args: Vec<&str> = vec!["diff", "--no-color", "--no-ext-diff"];
    if full {
        args.push("--unified=1000000");
    }
    if has_head {
        args.push("HEAD");
    }
    if let Some(f) = file {
        args.push("--");
        args.push(f);
    }
    let mut out = git(root, &args, None).unwrap_or_default();
    if file.is_none() {
        // The untracked files too, each as a new file.
        let list = git(
            root,
            &["ls-files", "--others", "--exclude-standard", "-z"],
            None,
        )
        .unwrap_or_default();
        for f in list.split(|b| *b == 0).filter(|s| !s.is_empty()) {
            let f = String::from_utf8_lossy(f).into_owned();
            if let Some(t) = new_text(root, &f) {
                out.extend_from_slice(new_file_diff(&f, &t).as_bytes());
            }
        }
    }
    let (diff, cut) = cut_diff(out);
    Ok(json!({ "diff": diff, "cut": cut }))
}

/// `git.log`: the last 30 commits, newest first.
pub fn git_log(root: &Path) -> Res {
    if !is_repo(root) {
        return Err(not_repo());
    }
    let out = git(
        root,
        &[
            "log",
            LOG_COUNT,
            "--no-color",
            "--format=%H%x1f%h%x1f%an%x1f%at%x1f%s",
        ],
        None,
    )
    .unwrap_or_default();
    let commits: Vec<Value> = String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|l| {
            let mut f = l.split('\u{1f}');
            Some(json!({
                "hash": f.next()?,
                "short": f.next()?,
                "author": f.next()?,
                "time": f.next()?.parse::<u64>().ok()?,
                "subject": f.next().unwrap_or(""),
            }))
        })
        .collect();
    Ok(json!({ "commits": commits }))
}

/// `git.show`: one commit's message and diff.
pub fn git_show(root: &Path, commit: &str) -> Res {
    if !is_repo(root) {
        return Err(not_repo());
    }
    if commit.len() < 4 || commit.len() > 64 || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(err(
            ErrorKind::BadParams,
            "`commit` is a commit id (letters a-f and digits)",
        ));
    }
    let head = git(
        root,
        &[
            "show",
            "--no-patch",
            "--no-color",
            "--format=%H%x1f%an%x1f%at%x1f%s%x1f%b",
            commit,
        ],
        None,
    )
    .ok_or_else(|| err(ErrorKind::NotFound, format!("no commit {commit}")))?;
    let head = String::from_utf8_lossy(&head).into_owned();
    let mut f = head.splitn(5, '\u{1f}');
    let hash = f.next().unwrap_or("").trim().to_string();
    let author = f.next().unwrap_or("").to_string();
    let time = f.next().unwrap_or("0").trim().parse::<u64>().unwrap_or(0);
    let subject = f.next().unwrap_or("").to_string();
    let body = f.next().unwrap_or("").trim().to_string();
    let out = git(
        root,
        &[
            "show",
            "--format=",
            "--no-color",
            "--no-ext-diff",
            "--stat",
            "--patch",
            commit,
        ],
        None,
    )
    .unwrap_or_default();
    let (diff, cut) = cut_diff(out);
    Ok(
        json!({ "hash": hash, "author": author, "time": time, "subject": subject, "body": body, "diff": diff, "cut": cut }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        sh(r, &["init", "-q"]);
        std::fs::write(r.join(".gitignore"), "skip/\n").unwrap();
        std::fs::create_dir_all(r.join("src")).unwrap();
        std::fs::create_dir_all(r.join("skip")).unwrap();
        std::fs::write(r.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(r.join("skip/big.txt"), "x").unwrap();
        std::fs::write(r.join("gone.txt"), "bye\n").unwrap();
        sh(r, &["add", "-A"]);
        sh(r, &["commit", "-q", "-m", "first commit"]);
        d
    }

    #[test]
    fn a_path_that_escapes_is_refused() {
        let d = repo();
        let r = d.path();
        for bad in ["../x", "/etc/passwd", "src/../../x", "a\0b"] {
            let e = confine(r, bad).unwrap_err();
            assert_eq!(e.kind, ErrorKind::BadPath, "{bad}");
        }
        assert!(read(r, "../x").is_err());
        assert!(list(r, "..", false).is_err());
        assert!(git_diff(r, Some("../x"), false).is_err());
        assert!(git_diff(r, Some("--output=x"), false).is_err());
        assert!(git_show(r, "--output=x").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_project_is_not_followed() {
        let d = repo();
        let out = tempfile::tempdir().unwrap();
        std::fs::write(out.path().join("secret.txt"), "secret").unwrap();
        std::os::unix::fs::symlink(out.path(), d.path().join("away")).unwrap();
        std::os::unix::fs::symlink(out.path().join("secret.txt"), d.path().join("s.txt")).unwrap();
        assert_eq!(
            read(d.path(), "away/secret.txt").unwrap_err().kind,
            ErrorKind::BadPath
        );
        assert_eq!(
            read(d.path(), "s.txt").unwrap_err().kind,
            ErrorKind::BadPath
        );
        assert_eq!(
            list(d.path(), "away", true).unwrap_err().kind,
            ErrorKind::BadPath
        );
        let l = list(d.path(), "", true).unwrap();
        let away = l["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == "away")
            .unwrap();
        assert_eq!(away["kind"], "link");
    }

    #[test]
    fn list_hides_git_and_ignored_unless_asked() {
        let d = repo();
        let l = list(d.path(), "", false).unwrap();
        let names: Vec<&str> = l["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["src", ".gitignore", "gone.txt"]);
        let l = list(d.path(), "", true).unwrap();
        let names: Vec<&str> = l["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"skip") && !names.contains(&".git"));
        let inner = list(d.path(), "src", false).unwrap();
        assert_eq!(inner["entries"][0]["name"], "main.rs");
    }

    #[test]
    fn read_tells_text_image_binary_and_large() {
        let d = repo();
        let r = d.path();
        let t = read(r, "src/main.rs").unwrap();
        assert_eq!(t["kind"], "text");
        assert_eq!(t["text"], "fn main() {}\n");
        std::fs::write(r.join("a.png"), [137, 80, 78, 71]).unwrap();
        let i = read(r, "a.png").unwrap();
        assert_eq!(
            (i["kind"].as_str(), i["mime"].as_str()),
            (Some("image"), Some("image/png"))
        );
        assert_eq!(i["data"], "iVBORw==");
        std::fs::write(r.join("b.bin"), [0u8, 1, 2]).unwrap();
        assert_eq!(read(r, "b.bin").unwrap()["kind"], "binary");
        std::fs::write(r.join("c.txt"), vec![b'a'; MAX_TEXT as usize + 1]).unwrap();
        assert_eq!(read(r, "c.txt").unwrap()["kind"], "large");
        assert_eq!(read(r, "src").unwrap_err().kind, ErrorKind::BadPath);
    }

    #[test]
    fn search_finds_names_and_skips_ignored() {
        let d = repo();
        let s = search(d.path(), "main", false).unwrap();
        assert_eq!(s["hits"], json!(["src/main.rs"]));
        assert_eq!(search(d.path(), "big", false).unwrap()["hits"], json!([]));
        assert_eq!(
            search(d.path(), "big", true).unwrap()["hits"],
            json!(["skip/big.txt"])
        );
        assert_eq!(search(d.path(), "  ", false).unwrap()["hits"], json!([]));
    }

    #[test]
    fn status_groups_changed_new_and_deleted_and_diffs_read() {
        let d = repo();
        let r = d.path();
        std::fs::write(r.join("src/main.rs"), "fn main() { println!(\"hi\"); }\n").unwrap();
        std::fs::write(r.join("fresh.txt"), "one\ntwo\n").unwrap();
        std::fs::remove_file(r.join("gone.txt")).unwrap();
        let s = git_status(r).unwrap();
        assert_eq!(s["changed"], json!(["src/main.rs"]));
        assert_eq!(s["new"], json!(["fresh.txt"]));
        assert_eq!(s["deleted"], json!(["gone.txt"]));
        assert_eq!(s["counts"]["fresh.txt"], json!([2, 0]), "{s}");
        assert_eq!(s["counts"]["src/main.rs"][0], json!(1), "{s}");
        let diff = git_diff(r, Some("src/main.rs"), false).unwrap()["diff"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(diff.contains("+fn main() { println!"), "{diff}");
        let fresh = git_diff(r, Some("fresh.txt"), false).unwrap()["diff"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(fresh.contains("+two"), "{fresh}");
        let all = git_diff(r, None, false).unwrap()["diff"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(all.contains("-bye"));
        // Untracked files are part of everything that changed since the last commit.
        assert!(
            all.contains("+++ b/fresh.txt") && all.contains("+two"),
            "{all}"
        );
        // The whole file as context, for a viewer that folds unchanged lines.
        let full = git_diff(r, Some("src/main.rs"), true).unwrap()["diff"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(full.contains("@@"), "{full}");
    }

    #[test]
    fn the_log_and_a_commit_diff() {
        let d = repo();
        let r = d.path();
        let log = git_log(r).unwrap();
        assert_eq!(log["commits"][0]["subject"], "first commit");
        let hash = log["commits"][0]["hash"].as_str().unwrap().to_string();
        let show = git_show(r, &hash).unwrap();
        assert_eq!(show["subject"], "first commit");
        assert!(show["diff"].as_str().unwrap().contains("+fn main() {}"));
        assert_eq!(
            git_show(r, "deadbeef").unwrap_err().kind,
            ErrorKind::NotFound
        );
    }

    #[test]
    fn a_folder_that_is_not_a_repository_says_so() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(git_status(d.path()).unwrap_err().kind, ErrorKind::NotFound);
        std::fs::write(d.path().join("a.txt"), "x").unwrap();
        assert_eq!(
            search(d.path(), "a.t", false).unwrap()["hits"],
            json!(["a.txt"])
        );
    }
}
