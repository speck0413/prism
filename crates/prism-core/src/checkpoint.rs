//! Checkpoints of a chat's Code turns, so a turn can be undone.
//!
//! Before a Code turn, the project's working tree (tracked and untracked files, what `.gitignore`
//! leaves out stays out) is written as a commit under `refs/prism/checkpoints/<chat>/<n>`; when
//! the turn ends, only verified writes go under `<n>-verified`. A private index means the
//! person's branch, index and stash are never touched. Undo puts back the files that differ
//! between the two (as they were before the turn) and removes the files the turn created; it
//! deletes `<n>-verified`, so a turn is undone once.
//!
//! The gate files under `.prism/` are not in git (Prism keeps that folder out of it): a Code turn
//! keeps their bytes in memory instead ([`GateCopy`]), so a change to them can be put back.

use crate::workspace::Workspace;
use anyhow::{anyhow, bail, Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Where a chat's checkpoints live.
pub const REF_ROOT: &str = "refs/prism/checkpoints";

fn git(root: &Path, args: &[&str], index: Option<&Path>) -> Result<String> {
    let mut c = Command::new("git");
    c.current_dir(root)
        .args(args)
        .stdin(Stdio::null())
        .env("GIT_AUTHOR_NAME", "Prism")
        .env("GIT_AUTHOR_EMAIL", "prism@localhost")
        .env("GIT_COMMITTER_NAME", "Prism")
        .env("GIT_COMMITTER_EMAIL", "prism@localhost");
    if let Some(i) = index {
        c.env("GIT_INDEX_FILE", i);
    }
    let out = c.output().context("cannot run git")?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8(out.stdout)?)
}

/// The git folder spelled as the person knows it: below the project's path as given, with this
/// platform's separators. A message naming a recovery folder in it must name a path they can open;
/// on Windows git answers `C:/...` with forward slashes.
fn git_dir(root: &Path) -> Result<PathBuf> {
    let dir = git(root, &["rev-parse", "--git-dir"], None)?;
    let dir = dir.trim_end_matches(['\n', '\r']);
    #[cfg(windows)]
    let dir = dir.replace('/', "\\");
    Ok(root.join(dir))
}

/// Whether the project is a git work tree (checkpoints need one).
pub fn available(root: &Path) -> bool {
    git(root, &["rev-parse", "--is-inside-work-tree"], None).is_ok_and(|o| o.trim() == "true")
}

/// The chat's part of a ref name: letters, digits, `.`, `_` and `-` only.
fn chat_part(chat: &str) -> String {
    let s: String = chat
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() {
        "chat".into()
    } else {
        s
    }
}

fn ref_name(chat: &str, id: &str, done: bool) -> String {
    format!(
        "{REF_ROOT}/{}/{id}{}",
        chat_part(chat),
        if done { "-verified" } else { "" }
    )
}

/// A checkpoint's id is its turn number.
fn check_id(id: &str) -> Result<()> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        bail!("no such checkpoint");
    }
    Ok(())
}

/// The working tree as a commit (not on any branch), made with a private copy of the index.
pub(crate) fn snapshot(root: &Path) -> Result<String> {
    let dir = git(root, &["rev-parse", "--absolute-git-dir"], None)?;
    let dir = PathBuf::from(dir.trim());
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let index = dir.join(format!(
        "prism-checkpoint-index-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let real = git(root, &["rev-parse", "--git-path", "index"], None)
        .map(|p| {
            let p = PathBuf::from(p.trim());
            if p.is_absolute() {
                p
            } else {
                root.join(p)
            }
        })
        .unwrap_or_else(|_| dir.join("index"));
    // A copy of the real index keeps the file stats, so only changed files are read again.
    if real.is_file() {
        std::fs::copy(&real, &index).context("cannot copy the git index")?;
    } else {
        let _ = std::fs::remove_file(&index);
    }
    let made = (|| {
        // Prism's own folder is never part of a checkpoint (its runs and logs change all the
        // time; the gate files have their own copy).
        git(root, &["add", "-A", "--", "."], Some(&index))?;
        let _ = git(
            root,
            &[
                "rm",
                "-r",
                "-q",
                "--cached",
                "--ignore-unmatch",
                "--",
                ".prism",
            ],
            Some(&index),
        );
        let tree = git(root, &["write-tree"], Some(&index))?;
        let tree = tree.trim().to_string();
        let head = git(root, &["rev-parse", "-q", "--verify", "HEAD"], None)
            .ok()
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty());
        let mut args = vec!["commit-tree", tree.as_str(), "-m", "Prism checkpoint"];
        if let Some(h) = &head {
            args.extend(["-p", h.as_str()]);
        }
        let commit = git(root, &args, None)?;
        Ok::<String, anyhow::Error>(commit.trim().to_string())
    })();
    let _ = std::fs::remove_file(&index);
    made
}

/// The working tree now, to compare later with [`changed_since`]; `None` when the project is not
/// a git work tree (or git failed): then nothing can be said about a change.
pub fn mark(root: &Path) -> Option<String> {
    if !available(root) {
        return None;
    }
    snapshot(root).ok()
}

/// The files that differ now from the tree [`mark`] took (Prism's own folder left out); `None`
/// when that cannot be told.
pub fn changed_since(root: &Path, mark: &str) -> Option<Vec<String>> {
    let now = snapshot(root).ok()?;
    let files = changed_between(root, mark, &now).ok()?;
    Some(files.into_iter().map(|(_, p)| p).collect())
}

/// Take the checkpoint before turn `n` of `chat`; its id.
pub fn begin(root: &Path, chat: &str, n: u64) -> Result<String> {
    let id = n.to_string();
    let commit = snapshot(root)?;
    git(
        root,
        &["update-ref", &ref_name(chat, &id, false), &commit],
        None,
    )?;
    // A checkpoint of the same number from before (a chat started again) is not this one's end.
    let _ = git(
        root,
        &["update-ref", "-d", &ref_name(chat, &id, true)],
        None,
    );
    Ok(id)
}

/// The files that differ between two commits (with `/` separators).
pub(crate) fn changed_between(root: &Path, a: &str, b: &str) -> Result<Vec<(char, String)>> {
    let out = git(
        root,
        &[
            "diff-tree",
            "-r",
            "--relative",
            "--no-renames",
            "--name-status",
            "-z",
            a,
            b,
            "--",
            ".",
        ],
        None,
    )?;
    let mut parts = out.split('\0').filter(|s| !s.is_empty());
    let mut files = Vec::new();
    while let (Some(st), Some(path)) = (parts.next(), parts.next()) {
        files.push((st.chars().next().unwrap_or('M'), path.to_string()));
    }
    Ok(files)
}

fn resolve(root: &Path, r: &str) -> Option<String> {
    git(root, &["rev-parse", "-q", "--verify", r], None)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Only publish a tree built from verified paths. The parent pins the exact
/// starting point even if the chat counter is later reset.
fn finish_selected(
    root: &Path,
    chat: &str,
    id: &str,
    mut owns: impl FnMut(char, &str, &str, &str) -> bool,
) -> Result<(Vec<String>, Vec<String>)> {
    check_id(id)?;
    let before =
        resolve(root, &ref_name(chat, id, false)).ok_or_else(|| anyhow!("no such checkpoint"))?;
    let after = snapshot(root)?;
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    for (status, path) in changed_between(root, &before, &after)? {
        if owns(status, &path, &before, &after) {
            files.push(path);
        } else {
            skipped.push(path);
        }
    }
    if !files.is_empty() {
        let dir = git(root, &["rev-parse", "--absolute-git-dir"], None)?;
        let tmp = tempfile::tempdir_in(dir.trim_end())?;
        let index = tmp.path().join("index");
        git(root, &["read-tree", &before], Some(&index))?;
        let paths: Vec<_> = files.iter().map(|p| format!(":(literal){p}")).collect();
        let mut args = vec!["restore", "--staged", "--source", &after, "--"];
        args.extend(paths.iter().map(String::as_str));
        git(root, &args, Some(&index))?;
        let tree = git(root, &["write-tree"], Some(&index))?;
        let commit = git(
            root,
            &[
                "commit-tree",
                tree.trim(),
                "-p",
                &before,
                "-m",
                "Prism edits",
            ],
            None,
        )?;
        // Git can evict a file to make room for a directory (or vice versa).
        // Never publish an implicit deletion alongside a verified write.
        let selected = changed_between(root, &before, commit.trim())?;
        if !selected.iter().map(|(_, p)| p).eq(files.iter()) {
            skipped.extend(files);
            return Ok((Vec::new(), skipped));
        }
        git(
            root,
            &["update-ref", &ref_name(chat, id, true), commit.trim(), ""],
            None,
        )?;
    }
    Ok((files, skipped))
}

/// Whether turn `id` of the chat can still be undone.
pub fn can_undo(root: &Path, chat: &str, id: &str) -> bool {
    check_id(id).is_ok() && resolve(root, &ref_name(chat, id, true)).is_some()
}

/// The last turn of the chat that can still be undone.
pub fn last_undoable(root: &Path, chat: &str) -> Option<String> {
    let prefix = format!("{REF_ROOT}/{}/", chat_part(chat));
    let refs = git(
        root,
        &["for-each-ref", "--format=%(refname)", &prefix],
        None,
    )
    .ok()?;
    refs.lines()
        .filter_map(|r| r.strip_prefix(&prefix)?.strip_suffix("-verified"))
        .filter_map(|n| n.parse::<u64>().ok())
        .max()
        .map(|n| n.to_string())
}

/// The same saved pair drives review and Undo. Never compare with HEAD or
/// the live checkout, which can both change after the answer.
fn pair(root: &Path, chat: &str, id: &str) -> Result<(String, String)> {
    check_id(id)?;
    let after = resolve(root, &ref_name(chat, id, true))
        .ok_or_else(|| anyhow!("this turn was undone already, or changed nothing"))?;
    let before = git(root, &["rev-parse", &format!("{after}^")], None)?;
    Ok((before.trim().to_owned(), after))
}

#[derive(serde::Deserialize)]
pub struct TurnDiff {
    pub files: Vec<String>,
    pub diff: String,
    pub cut: bool,
}

/// One file of a turn's patch: its path, the counts and the patch lines after the header
/// (hunk headers, context, additions, removals).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub added: usize,
    pub removed: usize,
    pub lines: Vec<String>,
}

impl TurnDiff {
    /// The patch split by file, in the order git wrote it. A file with no hunk (a binary or a
    /// mode change) has no lines.
    pub fn by_file(&self) -> Vec<FileDiff> {
        let mut out: Vec<FileDiff> = Vec::new();
        for line in self.diff.lines() {
            if let Some(head) = line.strip_prefix("diff --git ") {
                // `a/<path> b/<path>`: the path is what follows the last ` b/`.
                let path = head
                    .rfind(" b/")
                    .map_or(head, |i| &head[i + 3..])
                    .to_string();
                out.push(FileDiff {
                    path,
                    added: 0,
                    removed: 0,
                    lines: Vec::new(),
                });
                continue;
            }
            let Some(f) = out.last_mut() else { continue };
            if f.lines.is_empty() && !line.starts_with("@@") {
                continue;
            }
            if line.starts_with('+') {
                f.added += 1;
            } else if line.starts_with('-') {
                f.removed += 1;
            }
            f.lines.push(line.to_string());
        }
        // A file git listed but the (cut) patch does not reach still has a row.
        for name in &self.files {
            if !out.iter().any(|f| &f.path == name) {
                out.push(FileDiff {
                    path: name.clone(),
                    added: 0,
                    removed: 0,
                    lines: Vec::new(),
                });
            }
        }
        out
    }
}

pub fn review(root: &Path, chat: &str, id: &str) -> Result<TurnDiff> {
    let (before, after) = pair(root, chat, id)?;
    let files = changed_between(root, &before, &after)?
        .into_iter()
        .map(|(_, path)| path)
        .collect();
    let diff = git(
        root,
        &[
            "diff",
            "--relative",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &before,
            &after,
            "--",
            ".",
        ],
        None,
    )?;
    Ok(TurnDiff {
        files,
        diff,
        cut: false,
    })
}

/// Git can normalize line endings or run clean filters during a snapshot.
/// Compare the exact bytes too, both before the swap and after the move.
fn matches_blob(root: &Path, file: &Path, expected: &str) -> bool {
    let Some(name) = file.to_str() else {
        return false;
    };
    git(root, &["hash-object", "--no-filters", "--", name], None).is_ok_and(|hash| hash == expected)
}

/// Undo turn `id`: the files it changed are put back as they were before it, the files it made
/// are removed. Returns those files.
pub fn undo(root: &Path, chat: &str, id: &str) -> Result<Vec<String>> {
    let (before, after) = pair(root, chat, id)?;
    let files = changed_between(root, &before, &after)?;
    // Check the whole turn before removing anything. A deleted file may have been
    // recreated under an ignore rule, so check the filesystem for it too.
    let now = snapshot(root)?;
    let later: std::collections::BTreeSet<_> = changed_between(root, &after, &now)?
        .into_iter()
        .map(|(_, path)| path)
        .collect();
    let mut expected = BTreeMap::new();
    for (st, path) in &files {
        let full = root.join(path);
        if *st != 'D' {
            expected.insert(
                path,
                git(root, &["rev-parse", &format!("{after}:./{path}")], None)?,
            );
        }
        if later.contains(path)
            || (*st != 'D' && (full.is_symlink() || !full.is_file()))
            || (*st == 'D'
                && !matches!(full.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound))
            || full
                .ancestors()
                .skip(1)
                .take_while(|p| *p != root)
                .any(|p| p.is_symlink())
            || expected
                .get(path)
                .is_some_and(|hash| !matches_blob(root, &full, hash))
        {
            bail!(
                "{}",
                crate::templates::message(None, "checkpoint_conflict", &[("file", path)])
            );
        }
    }
    // Materialize every replacement before touching the first original. checkout-index
    // includes the project's prefix even when invoked from a subdirectory.
    let stage = (|| -> Result<_> {
        let tmp = tempfile::Builder::new()
            .prefix("prism-undo-")
            .tempdir_in(git_dir(root)?)?;
        let index = tmp.path().join("index");
        let prefix = git(root, &["rev-parse", "--show-prefix"], None)?;
        let ready = tmp.path().join("ready");
        let output = format!("--prefix={}/", ready.display());
        git(root, &["read-tree", &before], Some(&index))?;
        let mut args = vec!["checkout-index", &output, "--"];
        args.extend(
            files
                .iter()
                .filter(|(st, _)| *st != 'A')
                .map(|(_, p)| p.as_str()),
        );
        if args.len() > 3 {
            git(root, &args, Some(&index))?;
        }
        Ok((tmp, ready.join(prefix.trim_end_matches('\n'))))
    })()
    .map_err(|_| anyhow!("{}", crate::templates::message(None, "undo_stage", &[])))?;

    let (tmp, ready) = stage;
    let originals = tmp.path().join("originals");
    let mut moved = Vec::new();
    let mut installed = Vec::new();
    let apply = (|| -> Result<()> {
        for (st, path) in &files {
            let full = root.join(path);
            if *st != 'D' {
                let backup = originals.join(path);
                std::fs::create_dir_all(backup.parent().unwrap())?;
                std::fs::rename(&full, &backup)?;
                moved.push(path);
                // Catch a save between preflight and rename, including ignored or
                // normalized bytes. Never discard a different original.
                if !matches_blob(root, &backup, &expected[path]) {
                    bail!("changed during undo");
                }
            }
            if *st != 'A' {
                std::fs::create_dir_all(full.parent().unwrap())?;
                // Unlike rename, linking never overwrites a newly created destination.
                std::fs::hard_link(ready.join(path), &full)?;
                installed.push(path);
            }
        }
        git(
            root,
            &["update-ref", "-d", &ref_name(chat, id, true), &after],
            None,
        )?;
        Ok(())
    })();
    if apply.is_err() {
        // Keep both sides even if a second failure prevents rollback.
        let recovery = tmp.keep();
        let mut complete = true;
        for path in installed {
            let partial = recovery.join("partial").join(path);
            complete &= std::fs::create_dir_all(partial.parent().unwrap())
                .and_then(|_| std::fs::rename(root.join(path), partial))
                .is_ok();
        }
        for path in moved {
            // Keep the recovery file independent of future in-place editor saves.
            // Install a copy without clobbering a concurrently recreated path.
            let copy = recovery.join("rollback").join(path);
            complete &= std::fs::create_dir_all(copy.parent().unwrap())
                .and_then(|_| std::fs::copy(originals.join(path), &copy))
                .and_then(|_| std::fs::hard_link(&copy, root.join(path)))
                .is_ok();
        }
        let key = if complete {
            "undo_restored"
        } else {
            "undo_recovery"
        };
        bail!(
            "{}",
            crate::templates::message(None, key, &[("folder", &recovery.display().to_string())])
        );
    }
    for (_, path) in files.iter().filter(|(st, _)| *st == 'A') {
        let full = root.join(path);
        for d in full.ancestors().skip(1) {
            if d == root || std::fs::remove_dir(d).is_err() {
                break;
            }
        }
    }
    Ok(files.into_iter().map(|(_, p)| p).collect())
}

type Edit = (String, String, serde_json::Value);

fn replace(text: &str, input: &serde_json::Value) -> Option<String> {
    let old = input
        .get("old_string")
        .or_else(|| input.get("oldText"))?
        .as_str()?;
    let new = input
        .get("new_string")
        .or_else(|| input.get("newText"))?
        .as_str()?;
    if old.is_empty() {
        return text.is_empty().then(|| new.to_owned());
    }
    if !text.contains(old) || (input["replace_all"] != true && text.matches(old).count() != 1) {
        return None;
    }
    Some(text.replace(old, new))
}

/// Replay the successful calls against the starting blob, never against live
/// bytes. A shell command, failed call or unexplained extra hunk grants no Undo.
fn verified(
    root: &Path,
    edits: &[Edit],
    status: char,
    path: &str,
    before: &str,
    after: &str,
) -> Option<bool> {
    if !matches!(status, 'A' | 'M') {
        return None;
    }
    let mut calls = edits
        .iter()
        .filter(|(file, _, _)| root.join(file) == root.join(path))
        .peekable();
    calls.peek()?;
    let mode = |tree| {
        git(
            root,
            &["ls-tree", tree, "--", &format!(":(literal){path}")],
            None,
        )
        .ok()
    };
    let current = mode(after)?;
    if !current.starts_with("100") {
        return None;
    }
    let blob = |tree: &str| {
        git(
            root,
            &["cat-file", "blob", &format!("{tree}:./{path}")],
            None,
        )
        .ok()
    };
    let mut text = if status == 'A' {
        String::new()
    } else {
        if mode(before)?.get(..6)? != current.get(..6)? {
            return None;
        }
        blob(before)?
    };
    for (_, name, input) in calls {
        match name.as_str() {
            "write" => text = input["content"].as_str()?.to_owned(),
            "edit" | "multiedit" => {
                if let Some(list) = input["edits"].as_array() {
                    for edit in list {
                        text = replace(&text, edit)?;
                    }
                } else {
                    text = replace(&text, input)?;
                }
            }
            _ => return None,
        }
    }
    Some(text == blob(after)?)
}

/// A Code turn while it runs: its checkpoint (none outside git) and the gate files before it.
pub struct CodeTurn {
    /// The project's folder: a write that does not carry its text is read here just after it.
    root: std::path::PathBuf,
    pending: BTreeMap<String, Edit>,
    edits: Vec<Edit>,
    pub checkpoint: Option<String>,
    pub gates: GateCopy,
}

/// What a Code turn did.
pub struct TurnEnd {
    pub warning: Option<String>,
    /// The checkpoint and the files the turn changed.
    pub checkpoint: Option<(String, Vec<String>)>,
    /// The gate files the turn changed (`.prism/...`), and the copy that puts them back.
    pub gates_changed: Vec<String>,
    pub gates: GateCopy,
}

impl TurnEnd {
    /// The checkpoint, when the turn changed files (so it can be undone).
    pub fn undoable(&self) -> Option<String> {
        self.checkpoint
            .as_ref()
            .filter(|(_, files)| !files.is_empty())
            .map(|(id, _)| id.clone())
    }
}

impl CodeTurn {
    /// Before a Code turn of the chat `key`: a checkpoint (counted in `mode.turns`, which is
    /// kept) and a copy of the gate files. The text, when there is one, says why there is no
    /// checkpoint.
    pub fn begin(
        ws: &Workspace,
        key: &str,
        mode: &mut crate::modes::ChatMode,
    ) -> (CodeTurn, Option<String>) {
        let mut note = None;
        let checkpoint = if available(&ws.root) {
            let n = mode.turns + 1;
            match begin(&ws.root, key, n) {
                Ok(id) => {
                    mode.turns = n;
                    crate::modes::set_chat_mode(ws, key, mode);
                    Some(id)
                }
                Err(e) => {
                    note = Some(crate::templates::message(
                        Some(ws),
                        "checkpoint_failed",
                        &[("why", &format!("{e:#}"))],
                    ));
                    None
                }
            }
        } else {
            note = Some(crate::templates::message(
                Some(ws),
                "checkpoint_no_git",
                &[],
            ));
            None
        };
        let turn = CodeTurn {
            root: ws.root.clone(),
            pending: BTreeMap::new(),
            edits: Vec::new(),
            checkpoint,
            gates: GateCopy::take(ws),
        };
        (turn, note)
    }

    /// A tool name or a path alone cannot establish authorship. Keep the
    /// structured inputs only for writes with a matching successful result.
    pub fn observe(&mut self, event: &crate::stream::Event) {
        use crate::stream::Event;
        match event {
            Event::ToolUse { id, name, input } if !id.is_empty() => {
                if let Some(path) = crate::topics::changed_path(name, input) {
                    self.pending
                        .insert(id.clone(), (path, name.to_ascii_lowercase(), input.clone()));
                }
            }
            Event::ToolResult { id, is_error, .. } => {
                if let Some(edit) = self.pending.remove(id) {
                    if !is_error {
                        let edit = self.replayable(edit);
                        self.edits.push(edit);
                    }
                }
            }
            _ => {}
        }
    }

    /// A write whose input does not say what it wrote (agy's `edit_file` names only the file):
    /// the file as it is just after the agent's own call stands for what it wrote, so the turn's
    /// end counts as the agent's only when the file is still exactly that.
    fn replayable(&self, edit: Edit) -> Edit {
        let (path, name, input) = &edit;
        let text = |k: &str| input.get(k).is_some_and(|v| v.is_string());
        let carries = match name.as_str() {
            "write" => text("content"),
            "edit" | "multiedit" => {
                input["edits"].is_array()
                    || (text("old_string") || text("oldText"))
                        && (text("new_string") || text("newText"))
            }
            _ => true,
        };
        if carries {
            return edit;
        }
        match std::fs::read(self.root.join(path))
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
        {
            Some(now) => (
                path.clone(),
                "write".into(),
                serde_json::json!({ "content": now }),
            ),
            None => edit,
        }
    }

    /// After the turn: the files it changed and the gate files it changed.
    pub fn end(self, ws: &Workspace, key: &str) -> TurnEnd {
        let mut warning = None;
        let checkpoint = self.checkpoint.and_then(|id| {
            match finish_selected(&ws.root, key, &id, |st, path, before, after| {
                verified(&ws.root, &self.edits, st, path, before, after) == Some(true)
            }) {
                Ok((files, skipped)) => {
                    if !skipped.is_empty() {
                        warning = Some(crate::templates::message(
                            Some(ws),
                            "undo_unverified",
                            &[("files", &skipped.join(", "))],
                        ));
                    }
                    Some((id, files))
                }
                Err(e) => {
                    warning = Some(crate::templates::message(
                        Some(ws),
                        "checkpoint_failed",
                        &[("why", &e.to_string())],
                    ));
                    None
                }
            }
        });
        TurnEnd {
            checkpoint,
            warning,
            gates_changed: self.gates.changed(ws),
            gates: self.gates,
        }
    }
}

/// The bytes of the gate files (`.prism/prism.toml`, `mcp.json`, agents, prompts, extensions)
/// before a Code turn, so a change the turn made to them can be put back.
#[derive(Debug, Clone, Default)]
pub struct GateCopy {
    files: BTreeMap<String, Vec<u8>>,
    hashes: crate::trust::Gates,
}

impl GateCopy {
    pub fn take(ws: &Workspace) -> Self {
        Self {
            files: crate::trust::gate_bytes(ws),
            hashes: crate::trust::Gates::take(ws),
        }
    }

    /// The gate files that changed since, as `.prism/<name>`.
    pub fn changed(&self, ws: &Workspace) -> Vec<String> {
        self.hashes
            .changed(ws)
            .into_iter()
            .map(|f| format!(".prism/{f}"))
            .collect()
    }

    /// Put every gate file back as it was: changed ones rewritten, new ones removed.
    pub fn restore(&self, ws: &Workspace) -> Result<()> {
        let now = crate::trust::gate_bytes(ws);
        for name in now.keys().filter(|k| !self.files.contains_key(*k)) {
            std::fs::remove_file(ws.dir().join(name))?;
        }
        for (name, bytes) in &self.files {
            if now.get(name) != Some(bytes) {
                let path = ws.dir().join(name);
                if let Some(d) = path.parent() {
                    std::fs::create_dir_all(d)?;
                }
                std::fs::write(path, bytes)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Low-level restore fixtures explicitly claim every change they make.
    fn finish(root: &Path, chat: &str, id: &str) -> Result<Vec<String>> {
        Ok(finish_selected(root, chat, id, |_, _, _, _| true)?.0)
    }

    #[test]
    fn a_turn_diff_splits_by_file_with_counts_and_keeps_listed_files_the_patch_lacks() {
        let view = TurnDiff {
            files: vec!["a b.txt".into(), "sub/c.rs".into(), "bin.dat".into()],
            diff: "diff --git a/a b.txt b/a b.txt\nindex 1..2 100644\n--- a/a b.txt\n+++ b/a b.txt\n@@ -1,2 +1,2 @@\n same\n-old\n+new\n\
                   diff --git a/sub/c.rs b/sub/c.rs\nnew file mode 100644\n--- /dev/null\n+++ b/sub/c.rs\n@@ -0,0 +1,2 @@\n+x\n+y\n"
                .into(),
            cut: false,
        };
        let files = view.by_file();
        assert_eq!(files.len(), 3);
        assert_eq!(
            (files[0].path.as_str(), files[0].added, files[0].removed),
            ("a b.txt", 1, 1)
        );
        assert_eq!(files[0].lines[0], "@@ -1,2 +1,2 @@");
        assert_eq!(files[0].lines.len(), 4);
        assert_eq!(
            (files[1].path.as_str(), files[1].added, files[1].removed),
            ("sub/c.rs", 2, 0)
        );
        // Listed by git, but no patch reached us: still a row, with nothing to show.
        assert_eq!(files[2].path, "bin.dat");
        assert!(files[2].lines.is_empty());
    }

    #[test]
    fn missing_restore_blob_keeps_every_original_and_reports_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        sh(root, &["init", "-q"]);
        std::fs::write(root.join("edit"), "before").unwrap();
        let id = begin(root, "chat", 1).unwrap();
        let blob = git(
            root,
            &[
                "rev-parse",
                &format!("{}:edit", ref_name("chat", &id, false)),
            ],
            None,
        )
        .unwrap();
        std::fs::write(root.join("edit"), "after").unwrap();
        std::fs::write(root.join("added"), "new").unwrap();
        finish(root, "chat", &id).unwrap();
        let (dir, name) = blob.trim().split_at(2);
        std::fs::remove_file(root.join(".git/objects").join(dir).join(name)).unwrap();
        let error = undo(root, "chat", &id).unwrap_err();
        assert_eq!(std::fs::read(root.join("added")).unwrap(), b"new");
        assert_eq!(std::fs::read(root.join("edit")).unwrap(), b"after");
        assert!(error.to_string().contains("No files changed"), "{error}");
        assert!(can_undo(root, "chat", &id));
    }

    #[test]
    fn failure_closing_checkpoint_rolls_back_and_keeps_recovery_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        sh(root, &["init", "-q"]);
        std::fs::write(root.join("edit"), "before").unwrap();
        let id = begin(root, "chat", 1).unwrap();
        std::fs::write(root.join("edit"), "after").unwrap();
        std::fs::write(root.join("added"), "new").unwrap();
        finish(root, "chat", &id).unwrap();
        let lock = format!(".git/{}.lock", ref_name("chat", &id, true));
        std::fs::write(root.join(lock), "").unwrap();
        let error = undo(root, "chat", &id).unwrap_err();
        assert_eq!(std::fs::read(root.join("added")).unwrap(), b"new");
        assert_eq!(std::fs::read(root.join("edit")).unwrap(), b"after");
        let recovery = std::fs::read_dir(root.join(".git"))
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with("prism-undo-"))
            .unwrap()
            .path();
        assert!(error.to_string().contains(&*recovery.to_string_lossy()));
        // A later in-place save must not rewrite the recovery copy.
        std::fs::write(root.join("edit"), "newer").unwrap();
        assert_eq!(
            std::fs::read(recovery.join("originals/added")).unwrap(),
            b"new"
        );
        assert_eq!(
            std::fs::read(recovery.join("originals/edit")).unwrap(),
            b"after"
        );
        assert!(can_undo(root, "chat", &id));
    }

    #[test]
    fn editor_saves_during_code_survive_undo_even_on_an_edited_path() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        sh(root, &["init", "-q"]);
        let ws = Workspace::at(root);
        std::fs::write(root.join(".git/info/exclude"), ".prism/\n").unwrap();
        std::fs::write(root.join("shared"), "before").unwrap();
        let (mut turn, _) = CodeTurn::begin(&ws, "chat", &mut Default::default());
        use crate::stream::Event;
        for (name, input) in [
            (
                "Write",
                serde_json::json!({"file_path": root.join("own"), "content":"written"}),
            ),
            (
                "Edit",
                serde_json::json!({"file_path":"shared", "old_string":"before", "new_string":"after"}),
            ),
            (
                "Write",
                serde_json::json!({"file_path":"mine", "content":"editor"}),
            ),
        ] {
            turn.observe(&Event::ToolUse {
                id: "tool".into(),
                name: name.into(),
                input: input.clone(),
            });
            turn.observe(&Event::ToolResult {
                id: "tool".into(),
                is_error: input["file_path"] == "mine",
                preview: String::new(),
                chars: 0,
            });
        }
        std::fs::write(root.join("own"), "written").unwrap();
        std::fs::write(root.join("shared"), "after + editor").unwrap();
        std::fs::write(root.join("mine"), "editor").unwrap();
        let end = turn.end(&ws, "chat");
        assert!(end.warning.as_ref().unwrap().contains("shared"));
        let files = undo(root, "chat", &end.undoable().unwrap()).unwrap();
        assert_eq!(files, ["own"]);
        assert_eq!(std::fs::read(root.join("mine")).unwrap(), b"editor");
        assert_eq!(
            std::fs::read(root.join("shared")).unwrap(),
            b"after + editor"
        );
        assert!(!root.join("own").exists());
    }

    /// agy's `edit_file` names only its file: what the file holds just after the call stands for
    /// what it wrote, so the edit can be undone, and a later change by someone else cannot.
    #[test]
    fn an_edit_that_names_only_its_file_is_undoable_as_written() {
        use crate::stream::Event;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        sh(root, &["init", "-q"]);
        let ws = Workspace::at(root);
        std::fs::write(root.join(".git/info/exclude"), ".prism/\n").unwrap();
        std::fs::write(root.join("edit.txt"), "colour = green\n").unwrap();
        std::fs::write(root.join("other.txt"), "one\n").unwrap();
        let (mut turn, _) = CodeTurn::begin(&ws, "chat", &mut Default::default());
        for (id, file, after) in [
            ("s4", "edit.txt", "colour = purple\n"),
            ("s6", "other.txt", "two\n"),
        ] {
            turn.observe(&Event::ToolUse {
                id: id.into(),
                name: "Edit".into(),
                input: serde_json::json!({"Path": root.join(file), "file_path": root.join(file)}),
            });
            std::fs::write(root.join(file), after).unwrap();
            turn.observe(&Event::ToolResult {
                id: id.into(),
                is_error: false,
                preview: String::new(),
                chars: 0,
            });
        }
        // Someone else changes other.txt after the agent's edit.
        std::fs::write(root.join("other.txt"), "two, then mine\n").unwrap();
        let end = turn.end(&ws, "chat");
        assert!(end.warning.as_ref().unwrap().contains("other.txt"));
        let files = undo(root, "chat", &end.undoable().unwrap()).unwrap();
        assert_eq!(files, ["edit.txt"]);
        assert_eq!(
            std::fs::read_to_string(root.join("edit.txt")).unwrap(),
            "colour = green\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("other.txt")).unwrap(),
            "two, then mine\n"
        );
    }

    #[test]
    fn unreported_changes_are_never_undoable() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        sh(root, &["init", "-q"]);
        let ws = Workspace::at(root);
        let (turn, _) = CodeTurn::begin(&ws, "chat", &mut Default::default());
        std::fs::write(root.join("mine"), "editor").unwrap();
        assert!(turn.end(&ws, "chat").undoable().is_none());
        assert!(last_undoable(root, "chat").is_none());
    }

    #[test]
    fn writing_inside_a_replaced_file_does_not_claim_its_deletion() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        sh(root, &["init", "-q"]);
        std::fs::write(root.join("f"), "mine").unwrap();
        let id = begin(root, "chat", 1).unwrap();
        std::fs::remove_file(root.join("f")).unwrap();
        std::fs::create_dir(root.join("f")).unwrap();
        std::fs::write(root.join("f/new"), "turn").unwrap();
        let _ = finish_selected(root, "chat", &id, |_, path, _, _| path == "f/new");
        assert!(!can_undo(root, "chat", &id));
    }

    #[test]
    fn a_save_hidden_by_git_normalization_is_a_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        sh(root, &["init", "-q"]);
        std::fs::write(root.join(".gitattributes"), "edit text eol=lf\n").unwrap();
        std::fs::write(root.join("edit"), "before\n").unwrap();
        let id = begin(root, "chat", 1).unwrap();
        std::fs::write(root.join("edit"), "after\n").unwrap();
        finish(root, "chat", &id).unwrap();
        std::fs::write(root.join("edit"), "after\r\n").unwrap();
        let error = undo(root, "chat", &id).unwrap_err();
        assert!(
            error.to_string().contains("edit changed after this turn"),
            "{error}"
        );
        assert_eq!(std::fs::read(root.join("edit")).unwrap(), b"after\r\n");
        assert!(can_undo(root, "chat", &id));
    }

    #[test]
    fn undo_is_relative_to_the_open_project() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("app");
        sh(tmp.path(), &["init", "-q", "."]);
        std::fs::create_dir_all(root.join("app")).unwrap();
        std::fs::write(root.join("app/new"), "mine").unwrap();
        std::fs::write(root.join("edit"), "before").unwrap();
        let id = begin(&root, "chat", 1).unwrap();
        std::fs::write(root.join("new"), "added").unwrap();
        std::fs::write(root.join("edit"), "after").unwrap();
        std::fs::write(tmp.path().join("outside"), "staged").unwrap();
        sh(tmp.path(), &["add", "outside"]);
        let files = finish(&root, "chat", &id).unwrap();
        let view = review(&root, "chat", &id).unwrap();
        assert_eq!(view.files, ["edit", "new"]);
        assert!(view.diff.contains("diff --git a/edit b/edit"));
        assert!(view.diff.contains("-before") && view.diff.contains("+after"));
        assert!(!view.diff.contains("outside"));
        assert_eq!(undo(&root, "chat", &id).unwrap(), ["edit", "new"]);
        assert!(review(&root, "chat", &id).is_err());
        assert_eq!(files, ["edit", "new"]);
        assert_eq!(std::fs::read(root.join("app/new")).unwrap(), b"mine");
        assert_eq!(std::fs::read(root.join("edit")).unwrap(), b"before");
        assert!(!root.join("new").exists());
        assert!(tmp.path().join("outside").exists());
    }

    #[test]
    fn undo_checks_every_file_before_removing_any() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        sh(root, &["init", "-q", "."]);
        std::fs::write(root.join("edit"), "before").unwrap();
        let id = begin(root, "chat", 1).unwrap();
        std::fs::write(root.join("added"), "new").unwrap();
        std::fs::write(root.join("edit"), "after").unwrap();
        finish(root, "chat", &id).unwrap();
        std::fs::write(root.join("edit"), "later").unwrap();
        assert!(undo(root, "chat", &id).is_err());
        assert!(can_undo(root, "chat", &id));
        assert!(root.join("added").exists());
        assert_eq!(std::fs::read(root.join("edit")).unwrap(), b"later");
        std::fs::write(root.join("edit"), "after").unwrap();
        std::fs::write(root.join("unrelated"), "mine").unwrap();
        undo(root, "chat", &id).unwrap();
        assert_eq!(std::fs::read(root.join("unrelated")).unwrap(), b"mine");
    }

    fn sh(root: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .current_dir(root)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
        // These tests check exact bytes: a Windows git converts line endings by default (GitHub's
        // Windows runners set core.autocrlf=true), so every test repository turns that off.
        if args.first() == Some(&"init") {
            sh(root, &["config", "core.autocrlf", "false"]);
        }
    }

    #[test]
    fn a_turn_is_undone_and_the_persons_index_and_branch_stay() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        sh(root, &["init", "-q", "."]);
        // Undo writes files as `git checkout` would with the person's settings; this test checks
        // exact bytes, so it turns off the line-ending conversion a Windows git has by default.
        sh(root, &["config", "core.autocrlf", "false"]);
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        std::fs::write(root.join(".gitignore"), "ignored/\n").unwrap();
        // Prism keeps its folder out of git, as `prism init` does.
        std::fs::write(root.join(".git/info/exclude"), ".prism/\n").unwrap();
        std::fs::create_dir_all(root.join(".prism/runs")).unwrap();
        std::fs::write(root.join(".prism/runs/log"), "1").unwrap();
        sh(root, &["add", "-A"]);
        sh(root, &["commit", "-qm", "init"]);
        // The person's own work before the turn: an unstaged edit and a staged new file.
        std::fs::write(root.join("a.txt"), "one\nmine\n").unwrap();
        std::fs::write(root.join("staged.txt"), "s\n").unwrap();
        sh(root, &["add", "staged.txt"]);
        let status = |r: &Path| {
            String::from_utf8(
                Command::new("git")
                    .current_dir(r)
                    .args(["status", "--porcelain"])
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
        };
        let before_status = status(root);
        let head = git(root, &["rev-parse", "HEAD"], None).unwrap();
        assert!(available(root));
        let id = begin(root, "chat 1", 1).unwrap();
        assert_eq!(status(root), before_status, "the index is not touched");
        // The turn: edits a file, makes one in a new folder, deletes one, writes an ignored one.
        std::fs::write(root.join("a.txt"), "changed\n").unwrap();
        std::fs::create_dir_all(root.join("new/deep")).unwrap();
        std::fs::write(root.join("new/deep/b.txt"), "b\n").unwrap();
        std::fs::remove_file(root.join("staged.txt")).unwrap();
        std::fs::create_dir_all(root.join("ignored")).unwrap();
        std::fs::write(root.join("ignored/x"), "x").unwrap();
        std::fs::write(root.join(".prism/runs/log"), "2").unwrap();
        let mut files = finish(root, "chat 1", &id).unwrap();
        files.sort();
        assert_eq!(files, ["a.txt", "new/deep/b.txt", "staged.txt"]);
        assert!(can_undo(root, "chat 1", &id));
        assert_eq!(last_undoable(root, "chat 1").as_deref(), Some(id.as_str()));
        let undone = undo(root, "chat 1", &id).unwrap();
        assert_eq!(undone.len(), 3);
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).unwrap(),
            "one\nmine\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("staged.txt")).unwrap(),
            "s\n"
        );
        assert!(!root.join("new").exists(), "the folders it made are gone");
        assert!(
            root.join("ignored/x").exists(),
            "ignored files are not Prism's"
        );
        assert_eq!(
            std::fs::read_to_string(root.join(".prism/runs/log")).unwrap(),
            "2",
            "Prism's own folder is never put back"
        );
        assert_eq!(status(root), before_status);
        assert_eq!(git(root, &["rev-parse", "HEAD"], None).unwrap(), head);
        assert!(!can_undo(root, "chat 1", &id), "a turn is undone once");
        assert!(undo(root, "chat 1", &id).is_err());
        assert_eq!(last_undoable(root, "chat 1"), None);
        // A turn that changed nothing has nothing to undo.
        let id = begin(root, "chat 1", 2).unwrap();
        assert!(finish(root, "chat 1", &id).unwrap().is_empty());
        assert!(!can_undo(root, "chat 1", &id));
        assert!(undo(root, "chat 1", "../x").is_err());
    }

    #[test]
    fn a_folder_without_git_has_no_checkpoints() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(!available(tmp.path()));
        assert!(begin(tmp.path(), "c", 1).is_err());
    }

    #[test]
    fn gate_files_are_put_back() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.dir().join("agents")).unwrap();
        std::fs::write(ws.dir().join("prism.toml"), "a = 1\n").unwrap();
        std::fs::write(ws.dir().join("agents/run.md"), "run\n").unwrap();
        let copy = GateCopy::take(&ws);
        assert!(copy.changed(&ws).is_empty());
        std::fs::write(ws.dir().join("prism.toml"), "a = 2\n").unwrap();
        std::fs::write(ws.dir().join("agents/new.md"), "new\n").unwrap();
        assert_eq!(
            copy.changed(&ws),
            [".prism/agents/new.md", ".prism/prism.toml"]
        );
        copy.restore(&ws).unwrap();
        assert!(copy.changed(&ws).is_empty());
        assert_eq!(
            std::fs::read_to_string(ws.dir().join("prism.toml")).unwrap(),
            "a = 1\n"
        );
    }
}
