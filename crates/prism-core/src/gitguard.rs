//! The person's edits are theirs. Prism starts no build or run while the project has changes
//! that are not committed ([`uncommitted`]); the person commits them first ([`commit_mine`]) or
//! cancels. While a build card runs, Prism tells its own changes from the person's ([`Watch`]):
//! a change is Prism's when the file was written while one of the agent's tool calls or Prism's
//! own check was running (see [`observe`] and [`busy`]); anything else is the person's, and a
//! discard or a card commit leaves it exactly as it is.
//!
//! Prism's own folders (`.prism/` and the plan's `plan/`) are not the person's work and never
//! count as uncommitted.

use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// Folders Prism writes itself; never the person's uncommitted work.
const OWN: [&str; 2] = [".prism", "plan"];

/// How far around a tool call a file's modification time still counts as written by it: the
/// event reaches Prism a little after the tool starts, and file systems round times.
const SLACK: Duration = Duration::from_secs(2);

fn is_own(path: &str) -> bool {
    OWN.iter()
        .any(|d| path == *d || path.strip_prefix(d).is_some_and(|r| r.starts_with('/')))
}

fn git(root: &Path, args: &[&str], stdin: Option<&[u8]>) -> Result<String> {
    let mut c = Command::new("git");
    c.current_dir(root)
        .args(args)
        .env("GIT_LITERAL_PATHSPECS", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    let mut child = c.spawn().context("git could not be started")?;
    if let (Some(bytes), Some(mut pipe)) = (stdin, child.stdin.take()) {
        use std::io::Write;
        pipe.write_all(bytes)?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn nul_list(files: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    for f in files {
        out.extend_from_slice(f.as_bytes());
        out.push(0);
    }
    out
}

/// The project still has changes that are not committed; nothing was started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uncommitted {
    /// The files, relative to the project folder.
    pub files: Vec<String>,
}

impl std::fmt::Display for Uncommitted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            crate::templates::message(
                None,
                "uncommitted_refused",
                &[("files", &self.files.join(", "))]
            )
        )
    }
}

impl std::error::Error for Uncommitted {}

/// The `Uncommitted` refusal behind an error, when that is what it is.
pub fn refusal(e: &anyhow::Error) -> Option<&Uncommitted> {
    e.chain().find_map(|c| c.downcast_ref::<Uncommitted>())
}

/// The commit message offered for the person's own `files`: it names the first few; they can
/// change it.
pub fn default_message(files: &[String]) -> String {
    let shown = files.iter().take(3).cloned().collect::<Vec<_>>();
    let mut named = shown.join(", ");
    if files.len() > shown.len() {
        named.push_str(&format!(" and {} more", files.len() - shown.len()));
    }
    let count = files.len().to_string();
    let key = if files.len() == 1 {
        "uncommitted_message_one"
    } else {
        "uncommitted_message"
    };
    crate::templates::message(None, key, &[("count", &count), ("files", &named)])
}

/// Whether `root` is inside a git work tree.
pub fn is_repo(root: &Path) -> bool {
    git(root, &["rev-parse", "--is-inside-work-tree"], None).is_ok_and(|o| o.trim() == "true")
}

/// The files of the project (the folder `root` and below) with changes git has not committed:
/// tracked files changed, staged or deleted, and untracked files `.gitignore` does not hide.
/// Prism's own folders are left out. Empty outside a git repository.
pub fn uncommitted(root: &Path) -> Result<Vec<String>> {
    if !is_repo(root) {
        return Ok(Vec::new());
    }
    let prefix = git(root, &["rev-parse", "--show-prefix"], None)?;
    let prefix = prefix.trim_end_matches(['\n', '\r']);
    let out = git(
        root,
        &[
            "-c",
            "status.renames=false",
            "status",
            "--porcelain",
            "-z",
            "--untracked-files=all",
            "--",
            ".",
        ],
        None,
    )?;
    let mut files: Vec<String> = out
        .split('\0')
        .filter(|e| e.len() > 3)
        .map(|e| e[3..].to_string())
        .map(|p| p.strip_prefix(prefix).map(str::to_string).unwrap_or(p))
        .filter(|p| !is_own(p))
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

/// Refuse with [`Uncommitted`] while the project has changes that are not committed.
pub fn require_clean(root: &Path) -> Result<()> {
    let files = uncommitted(root)?;
    if files.is_empty() {
        Ok(())
    } else {
        Err(Uncommitted { files }.into())
    }
}

/// "Commit my changes first": one ordinary commit of exactly `files` with the person's message
/// (their own git name; Prism's only when git has none). Nothing else that is staged goes in.
/// Returns the short hash.
pub fn commit_mine(root: &Path, files: &[String], message: &str) -> Result<String> {
    let message = message.trim();
    if message.is_empty() {
        bail!(
            "{}",
            crate::templates::message(None, "uncommitted_no_message", &[])
        );
    }
    if files.is_empty() {
        bail!("there is nothing to commit");
    }
    git(
        root,
        &["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"],
        Some(&nul_list(files)),
    )?;
    commit_paths(root, files, message)
}

/// Commit exactly `files` (already staged) with `message`; other staged changes stay staged.
/// The person's git name, or Prism's when git has none. Returns the short hash.
pub(crate) fn commit_paths(root: &Path, files: &[String], message: &str) -> Result<String> {
    let mut args: Vec<String> = Vec::new();
    for (k, v) in [("user.name", "Prism"), ("user.email", "prism@localhost")] {
        if git(root, &["config", k], None).map_or(true, |s| s.trim().is_empty()) {
            args.push("-c".into());
            args.push(format!("{k}={v}"));
        }
    }
    args.extend(
        [
            "commit",
            "-q",
            "-m",
            message,
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ]
        .map(String::from),
    );
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    git(root, &args, Some(&nul_list(files)))?;
    Ok(git(root, &["rev-parse", "--short", "HEAD"], None)?
        .trim()
        .to_string())
}

// ---- who changed what while a card runs --------------------------------------------------

#[derive(Default)]
struct Rec {
    open: usize,
    since: Option<SystemTime>,
    windows: Vec<(SystemTime, SystemTime)>,
}

static WATCHED: Mutex<BTreeMap<PathBuf, Rec>> = Mutex::new(BTreeMap::new());

fn key(root: &Path) -> PathBuf {
    std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

fn with_rec(root: &Path, f: impl FnOnce(&mut Rec)) {
    let mut m = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
    if m.is_empty() {
        return;
    }
    if let Some(r) = m.get_mut(&key(root)) {
        f(r);
    }
}

fn open(r: &mut Rec) {
    if r.open == 0 {
        r.since = Some(SystemTime::now());
    }
    r.open += 1;
}

fn close(r: &mut Rec) {
    if r.open == 0 {
        return;
    }
    r.open -= 1;
    if r.open == 0 {
        if let Some(s) = r.since.take() {
            r.windows.push((s, SystemTime::now()));
        }
    }
}

/// An agent event of a call that works in `root`: a tool call opens a time in which the files
/// it writes are Prism's, its result closes it. Nothing is kept unless a card is watched there.
pub fn observe(root: &Path, event: &crate::stream::Event) {
    use crate::stream::Event;
    match event {
        Event::ToolUse { .. } => with_rec(root, open),
        Event::ToolResult { .. } => with_rec(root, close),
        _ => {}
    }
}

/// The call in `root` ended: a tool call that never reported its result ends now.
pub fn settle(root: &Path) {
    with_rec(root, |r| {
        if r.open > 0 {
            r.open = 1;
            close(r);
        }
    });
}

/// Run `f` (Prism's own check of the project) as a time in which written files are Prism's.
pub fn busy<T>(root: &Path, f: impl FnOnce() -> T) -> T {
    with_rec(root, open);
    let out = f();
    with_rec(root, close);
    out
}

/// One file that differs from the card's start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// `A` added, `M` changed, `D` deleted, `T` type changed.
    pub status: char,
    pub path: String,
}

/// A card while it runs: the tree it started from (Prism's last commit, with nothing else
/// uncommitted) and the times Prism itself was writing.
pub struct Watch {
    root: PathBuf,
    mark: String,
    started: SystemTime,
}

impl Watch {
    /// Start watching `root` (a git work tree whose changes are committed).
    pub fn start(root: &Path) -> Result<Watch> {
        let started = SystemTime::now();
        let mark = crate::checkpoint::snapshot(root)?;
        WATCHED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key(root), Rec::default());
        Ok(Watch {
            root: root.to_path_buf(),
            mark,
            started,
        })
    }

    /// The files that differ from the card's start (Prism's own folders left out).
    pub fn changes(&self) -> Result<Vec<Change>> {
        let now = crate::checkpoint::snapshot(&self.root)?;
        Ok(
            crate::checkpoint::changed_between(&self.root, &self.mark, &now)?
                .into_iter()
                .filter(|(_, p)| !is_own(p))
                .map(|(status, path)| Change { status, path })
                .collect(),
        )
    }

    fn windows(&self) -> Vec<(SystemTime, SystemTime)> {
        let m = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
        let Some(r) = m.get(&key(&self.root)) else {
            return Vec::new();
        };
        let mut w = r.windows.clone();
        if let Some(s) = r.since {
            w.push((s, SystemTime::now()));
        }
        w
    }

    /// Whether a change was Prism's: a deletion (putting a committed file back loses nothing),
    /// a file that keeps a time from before the card (moved or unpacked, not edited), or one
    /// written while Prism was working.
    fn prisms(&self, c: &Change, windows: &[(SystemTime, SystemTime)]) -> bool {
        if c.status == 'D' {
            return true;
        }
        let Ok(t) = self
            .root
            .join(&c.path)
            .symlink_metadata()
            .and_then(|m| m.modified())
        else {
            return true;
        };
        if t + SLACK < self.started {
            return true;
        }
        windows
            .iter()
            .any(|(a, b)| t + SLACK >= *a && t <= *b + SLACK)
    }

    /// The card's changes, split into Prism's and the person's.
    pub fn sort(&self) -> Result<(Vec<Change>, Vec<Change>)> {
        let windows = self.windows();
        Ok(self
            .changes()?
            .into_iter()
            .partition(|c| self.prisms(c, &windows)))
    }

    /// Put back what Prism changed since the card started; the person's changes stay exactly as
    /// they are. Returns the person's files.
    pub fn discard(&self) -> Result<Vec<String>> {
        let (mine, theirs) = self.sort()?;
        let (added, rest): (Vec<_>, Vec<_>) = mine.into_iter().partition(|c| c.status == 'A');
        let rest: Vec<String> = rest.into_iter().map(|c| c.path).collect();
        if !rest.is_empty() {
            git(
                &self.root,
                &[
                    "restore",
                    "--source",
                    &self.mark,
                    "--staged",
                    "--worktree",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ],
                Some(&nul_list(&rest)),
            )?;
        }
        let added: Vec<String> = added.into_iter().map(|c| c.path).collect();
        if !added.is_empty() {
            let _ = git(
                &self.root,
                &[
                    "rm",
                    "-q",
                    "--cached",
                    "--ignore-unmatch",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ],
                Some(&nul_list(&added)),
            );
            for p in &added {
                let full = self.root.join(p);
                std::fs::remove_file(&full)
                    .or_else(|e| match e.kind() {
                        std::io::ErrorKind::NotFound => Ok(()),
                        _ => Err(e),
                    })
                    .with_context(|| format!("cannot remove {p}"))?;
                for d in full.ancestors().skip(1) {
                    if d == self.root || std::fs::remove_dir(d).is_err() {
                        break;
                    }
                }
            }
        }
        Ok(theirs.into_iter().map(|c| c.path).collect())
    }

    /// Stage exactly Prism's changes of the card; returns them (the person's stay out).
    pub fn stage(&self) -> Result<Vec<String>> {
        let (mine, _) = self.sort()?;
        let files: Vec<String> = mine.into_iter().map(|c| c.path).collect();
        if !files.is_empty() {
            git(
                &self.root,
                &["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"],
                Some(&nul_list(&files)),
            )?;
        }
        Ok(files)
    }

    /// Commit exactly Prism's changes since the start with `message`; the person's stay out
    /// (and uncommitted). `None` when Prism changed nothing.
    pub fn commit(&self, message: &str) -> Result<Option<(String, Vec<String>)>> {
        let files = self.stage()?;
        if files.is_empty() {
            return Ok(None);
        }
        let hash = commit_paths(&self.root, &files, message)?;
        Ok(Some((hash, files)))
    }

    /// Lines Prism's changes add and remove.
    pub fn changed_lines(&self) -> Result<u64> {
        let (mine, _) = self.sort()?;
        if mine.is_empty() {
            return Ok(0);
        }
        let now = crate::checkpoint::snapshot(&self.root)?;
        let files: Vec<String> = mine.into_iter().map(|c| c.path).collect();
        let mut args = vec!["diff", "--numstat", "--no-renames", &self.mark, &now, "--"];
        args.extend(files.iter().map(String::as_str));
        let s = git(&self.root, &args, None)?;
        Ok(s.lines()
            .filter_map(|l| {
                let mut f = l.split_whitespace();
                Some(f.next()?.parse::<u64>().ok()? + f.next()?.parse::<u64>().ok()?)
            })
            .sum())
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        WATCHED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key(&self.root));
    }
}

/// How deep [`inner_repos`] looks below a folder.
const INNER_DEPTH: usize = 3;

/// The git repositories below `root` when `root` is not in one itself: an umbrella folder that
/// holds projects (`synapse/` with `synapse/poc/.git`). Empty when `root` (or a folder above it)
/// is a repository, or none is found within three levels; `.prism`, `node_modules`, `target` and
/// hidden folders are not looked in. Prism never makes such a folder a repository of its own.
pub fn inner_repos(root: &Path) -> Vec<PathBuf> {
    if root.ancestors().any(|a| a.join(".git").exists()) {
        return Vec::new();
    }
    fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut kids: Vec<PathBuf> = rd
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                !n.starts_with('.') && n != "node_modules" && n != "target"
            })
            .map(|e| e.path())
            .collect();
        kids.sort();
        for k in kids {
            if k.join(".git").exists() {
                out.push(k);
            } else if depth > 1 {
                walk(&k, depth - 1, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, INNER_DEPTH, &mut out);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_umbrella_folder_lists_the_repos_below_it() {
        let d = tempfile::tempdir().unwrap();
        let u = d.path();
        for r in [
            "poc/.git",
            "libs/core/.git",
            "a/b/c/deep/.git",
            "node_modules/x/.git",
            ".hid/y/.git",
        ] {
            std::fs::create_dir_all(u.join(r)).unwrap();
        }
        // A worktree or submodule: .git is a file.
        std::fs::create_dir_all(u.join("wt")).unwrap();
        std::fs::write(u.join("wt/.git"), "gitdir: x").unwrap();
        let got: Vec<String> = super::inner_repos(u)
            .iter()
            .map(|p| p.strip_prefix(u).unwrap().display().to_string())
            .collect();
        assert_eq!(
            got,
            ["libs/core", "poc", "wt"].map(|s| s.replace('/', std::path::MAIN_SEPARATOR_STR))
        );
        // A repository itself (or inside one): not an umbrella.
        std::fs::create_dir(u.join(".git")).unwrap();
        assert!(super::inner_repos(u).is_empty());
        assert!(super::inner_repos(&u.join("libs")).is_empty());
    }

    #[test]
    fn the_offered_message_names_the_files() {
        let f = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(super::default_message(&f(&["a.rs"])), "Changes to a.rs");
        assert_eq!(
            super::default_message(&f(&["a.rs", "b.rs", "c.rs"])),
            "Changes to 3 files: a.rs, b.rs, c.rs"
        );
        assert_eq!(
            super::default_message(&f(&["a", "b", "c", "d", "e"])),
            "Changes to 5 files: a, b, c and 2 more"
        );
    }

    use super::*;

    pub(crate) fn repo() -> tempfile::TempDir {
        let d =
            tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let r = d.path();
        sh(r, &["init", "-q"]);
        // Git for Windows converts line endings by default; these tests compare exact bytes.
        sh(r, &["config", "core.autocrlf", "false"]);
        sh(r, &["config", "user.name", "Person"]);
        sh(r, &["config", "user.email", "person@example.com"]);
        std::fs::write(r.join("a.txt"), "one\n").unwrap();
        std::fs::write(r.join("b.txt"), "two\n").unwrap();
        sh(r, &["add", "-A"]);
        sh(r, &["commit", "-q", "-m", "start"]);
        d
    }

    pub(crate) fn sh(r: &Path, a: &[&str]) -> String {
        let o = Command::new("git").args(a).current_dir(r).output().unwrap();
        assert!(
            o.status.success(),
            "{a:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    #[test]
    fn a_clean_project_has_nothing_uncommitted_and_prisms_folders_never_count() {
        let d = repo();
        let r = d.path();
        assert!(uncommitted(r).unwrap().is_empty());
        std::fs::create_dir_all(r.join(".prism/runs")).unwrap();
        std::fs::write(r.join(".prism/runs/x.json"), "{}").unwrap();
        std::fs::create_dir_all(r.join("plan")).unwrap();
        std::fs::write(r.join("plan/spec.md"), "spec").unwrap();
        assert!(uncommitted(r).unwrap().is_empty());
        require_clean(r).unwrap();
    }

    #[test]
    fn tracked_edits_untracked_files_and_both_are_uncommitted() {
        let d = repo();
        let r = d.path();
        std::fs::write(r.join("a.txt"), "edited\n").unwrap();
        assert_eq!(uncommitted(r).unwrap(), ["a.txt"]);
        std::fs::create_dir_all(r.join("notes")).unwrap();
        std::fs::write(r.join("notes/new.md"), "mine").unwrap();
        assert_eq!(uncommitted(r).unwrap(), ["a.txt", "notes/new.md"]);
        sh(r, &["checkout", "--", "a.txt"]);
        assert_eq!(uncommitted(r).unwrap(), ["notes/new.md"]);
        // A staged change and a deletion count too; an ignored file does not.
        std::fs::write(r.join("b.txt"), "staged\n").unwrap();
        sh(r, &["add", "b.txt"]);
        std::fs::write(r.join(".gitignore"), "*.log\n").unwrap();
        std::fs::write(r.join("x.log"), "noise").unwrap();
        let e = require_clean(r).unwrap_err();
        let files = &refusal(&e).unwrap().files;
        assert_eq!(files, &[".gitignore", "b.txt", "notes/new.md"]);
        assert!(e.to_string().contains("notes/new.md"), "{e}");
    }

    #[test]
    fn commit_my_changes_first_commits_exactly_those_files_with_my_message() {
        let d = repo();
        let r = d.path();
        std::fs::write(r.join("a.txt"), "edited\n").unwrap();
        std::fs::write(r.join("new.txt"), "new\n").unwrap();
        std::fs::remove_file(r.join("b.txt")).unwrap();
        let files = uncommitted(r).unwrap();
        assert!(commit_mine(r, &files, "  ").is_err(), "a message is needed");
        commit_mine(r, &files, "My notes before the build").unwrap();
        assert!(uncommitted(r).unwrap().is_empty());
        assert_eq!(
            sh(r, &["log", "-1", "--format=%s|%an"]),
            "My notes before the build|Person"
        );
        assert_eq!(
            sh(r, &["show", "--name-status", "--format=", "HEAD"]),
            "M\ta.txt\nD\tb.txt\nA\tnew.txt"
        );
        assert_eq!(sh(r, &["rev-list", "--count", "HEAD"]), "2");
    }

    #[test]
    fn a_discard_puts_back_prisms_writes_and_leaves_an_edit_made_outside_prism() {
        let d = repo();
        let r = d.path();
        let w = Watch::start(r).unwrap();
        // The agent's tool call writes a.txt and makes gen.txt.
        observe(
            r,
            &crate::stream::Event::ToolUse {
                id: "1".into(),
                name: "Bash".into(),
                input: serde_json::Value::Null,
            },
        );
        std::fs::write(r.join("a.txt"), "agent\n").unwrap();
        std::fs::create_dir_all(r.join("gen")).unwrap();
        std::fs::write(r.join("gen/out.txt"), "agent\n").unwrap();
        observe(
            r,
            &crate::stream::Event::ToolResult {
                id: "1".into(),
                is_error: false,
                preview: String::new(),
                chars: 0,
            },
        );
        // The person saves b.txt and a new note while the model thinks.
        let later = SystemTime::now() + Duration::from_secs(30);
        for (f, text) in [("b.txt", "person\n"), ("note.md", "person\n")] {
            std::fs::write(r.join(f), text).unwrap();
            std::fs::File::options()
                .write(true)
                .open(r.join(f))
                .unwrap()
                .set_modified(later)
                .unwrap();
        }
        let kept = w.discard().unwrap();
        assert_eq!(kept, ["b.txt", "note.md"]);
        assert_eq!(std::fs::read_to_string(r.join("a.txt")).unwrap(), "one\n");
        assert!(!r.join("gen").exists());
        assert_eq!(
            std::fs::read_to_string(r.join("b.txt")).unwrap(),
            "person\n"
        );
        assert_eq!(
            std::fs::read_to_string(r.join("note.md")).unwrap(),
            "person\n"
        );
        drop(w);
        assert_eq!(uncommitted(r).unwrap(), ["b.txt", "note.md"]);
    }

    #[test]
    fn prisms_own_check_counts_as_prisms_and_nothing_is_recorded_unwatched() {
        let d = repo();
        let r = d.path();
        busy(r, || std::fs::write(r.join("a.txt"), "x").unwrap());
        assert!(WATCHED.lock().unwrap().get(&key(r)).is_none());
        sh(r, &["checkout", "--", "a.txt"]);
        let w = Watch::start(r).unwrap();
        busy(r, || {
            std::fs::write(r.join("a.txt"), "check output\n").unwrap()
        });
        let (mine, theirs) = w.sort().unwrap();
        assert_eq!(mine.len(), 1);
        assert!(theirs.is_empty());
    }
}
