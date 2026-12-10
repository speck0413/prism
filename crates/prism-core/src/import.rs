//! Import app: the hard facts Prism gathers before the agent reads an existing project. Prism
//! lists the project's files (`git ls-files`, filtered by `[plan] import_skip`), copies the
//! planning documents the person added, and asks `gh` for the open issues when it can. It reads
//! none of them: the agent does (template `plan-import`), and drafts the plan in the interview's
//! own format. What the filter left out is counted, so the person sees what was skipped.

use crate::workspace::Workspace;
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// What the person chose for an import.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Planning documents from outside the project (a roadmap, handoff notes).
    pub docs: Vec<PathBuf>,
    /// Read the open GitHub issues when `gh` works here.
    pub issues: bool,
}

/// Where the gathered facts are, as the import template's variables.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Gathered {
    /// The file list, relative to the project.
    pub files: String,
    pub listed: usize,
    /// What the filter left out, in a line ("none" when nothing).
    pub skipped: String,
    /// The copied documents, relative to the project, comma-separated.
    pub docs: String,
    /// The issues file, relative to the project, when `gh` read them.
    pub issues: String,
    /// Why the issues were not read, when they were asked for.
    pub no_issues: String,
}

/// The folder of one plan's import facts.
pub fn dir(ws: &Workspace, plan: &str) -> PathBuf {
    crate::plan::plans_dir(ws).join(plan).join("import")
}

/// The rule of `skip` that leaves `path` out, if any.
pub fn skipped_by<'a>(path: &str, skip: &'a [String]) -> Option<&'a str> {
    let name = path.rsplit('/').next().unwrap_or(path);
    skip.iter().map(String::as_str).find(|r| {
        if let Some(d) = r.strip_suffix('/') {
            path.split('/').rev().skip(1).any(|seg| seg == d)
        } else if let Some(ext) = r.strip_prefix('*') {
            name.ends_with(ext)
        } else {
            name == *r
        }
    })
}

/// The project's files: git's list of tracked and untracked (not ignored) files, or a walk of
/// the folder when it is not a git repository. `.prism/` and `.git/` are never listed.
pub fn project_files(root: &Path) -> Vec<String> {
    let out = Command::new("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(root)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let mut v: Vec<String> = match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .split('\0')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect(),
        _ => walk(root),
    };
    v.retain(|p| !p.starts_with(".prism/") && !p.starts_with(".git/"));
    v.sort();
    v.dedup();
    v
}

/// The most files a walk of a folder without git lists.
const WALK_MAX: usize = 50_000;

fn walk(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(d) = todo.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name == ".git" || name == ".prism" {
                continue;
            }
            match e.file_type() {
                Ok(t) if t.is_dir() => todo.push(p),
                Ok(t) if t.is_file() => {
                    if let Ok(rel) = p.strip_prefix(root) {
                        out.push(rel.to_string_lossy().replace('\\', "/"));
                    }
                }
                _ => {}
            }
            if out.len() >= WALK_MAX {
                return out;
            }
        }
    }
    out
}

/// "120 under node_modules/, 30 *.png": the counts by rule, biggest first.
fn skip_words(counts: &BTreeMap<String, usize>) -> String {
    if counts.is_empty() {
        return "none".into();
    }
    let mut v: Vec<(&String, &usize)> = counts.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    v.iter()
        .map(|(r, n)| {
            if r.ends_with('/') {
                format!("{n} under {r}")
            } else {
                format!("{n} {r}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Gather the facts of an import of `ws` for the plan `plan` (see the module's words).
pub fn gather(ws: &Workspace, plan: &str, opts: &Options) -> Result<Gathered> {
    let cfg = crate::config::Config::load(ws)
        .map(|c| c.plan)
        .unwrap_or_default();
    let d = dir(ws, plan);
    std::fs::create_dir_all(&d).with_context(|| format!("making {}", d.display()))?;
    let rel = |p: &Path| {
        p.strip_prefix(&ws.root)
            .unwrap_or(p)
            .to_string_lossy()
            .replace('\\', "/")
    };
    let mut kept = Vec::new();
    let mut left = Vec::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for f in project_files(&ws.root) {
        match skipped_by(&f, &cfg.import_skip) {
            Some(r) => {
                *counts.entry(r.to_string()).or_default() += 1;
                left.push(format!("{f}\t{r}"));
            }
            None => kept.push(f),
        }
    }
    let files = d.join("files.txt");
    std::fs::write(&files, kept.join("\n") + "\n")?;
    std::fs::write(d.join("skipped.txt"), left.join("\n") + "\n")?;
    let mut docs = Vec::new();
    if !opts.docs.is_empty() {
        let dd = d.join("docs");
        std::fs::create_dir_all(&dd)?;
        for (i, src) in opts.docs.iter().enumerate() {
            let name = src
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("doc-{i}.md"));
            let mut to = dd.join(&name);
            if to.exists() {
                to = dd.join(format!("{i}-{name}"));
            }
            std::fs::copy(src, &to).with_context(|| format!("reading {}", src.display()))?;
            docs.push(rel(&to));
        }
    }
    let (mut issues, mut no_issues) = (String::new(), String::new());
    if opts.issues {
        match read_issues(&ws.root, &d.join("issues.json")) {
            Ok(p) => issues = rel(&p),
            Err(why) => no_issues = why,
        }
    }
    Ok(Gathered {
        files: rel(&files),
        listed: kept.len(),
        skipped: skip_words(&counts),
        docs: docs.join(", "),
        issues,
        no_issues,
    })
}

/// The open issues through `gh`, written to `to`; the plain reason when they cannot be read.
fn read_issues(root: &Path, to: &Path) -> std::result::Result<PathBuf, String> {
    let exts: &[&str] = if cfg!(windows) { &["exe"] } else { &[] };
    let Some(gh) = crate::shell::find_on_path("gh", exts) else {
        return Err("gh (the GitHub command line) is not installed here".into());
    };
    let mut child = Command::new(gh)
        .args([
            "issue",
            "list",
            "--state",
            "open",
            "--limit",
            "100",
            "--json",
            "number,title,labels,body",
        ])
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("gh could not start: {e}"))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() > Duration::from_secs(30) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("gh took longer than 30 seconds".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("gh failed: {e}")),
        }
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("gh failed: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let first = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        return Err(format!("gh could not read them ({})", first.trim()));
    }
    std::fs::write(to, &out.stdout).map_err(|e| format!("{e}"))?;
    Ok(to.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Vec<String> {
        ["node_modules/", "*.png", "package-lock.json"]
            .map(String::from)
            .to_vec()
    }

    #[test]
    fn the_filter_reads_folders_endings_and_names() {
        let r = rules();
        assert_eq!(
            skipped_by("web/node_modules/x/index.js", &r),
            Some("node_modules/")
        );
        assert_eq!(skipped_by("docs/shot.png", &r), Some("*.png"));
        assert_eq!(
            skipped_by("package-lock.json", &r),
            Some("package-lock.json")
        );
        assert_eq!(skipped_by("src/main.rs", &r), None);
        // A file named like a folder rule is kept: only folders match `name/`.
        assert_eq!(skipped_by("node_modules", &r), None);
    }

    #[test]
    fn skipped_counts_read_biggest_first() {
        let mut m = BTreeMap::new();
        m.insert("*.png".to_string(), 3);
        m.insert("node_modules/".to_string(), 120);
        assert_eq!(skip_words(&m), "120 under node_modules/, 3 *.png");
        assert_eq!(skip_words(&BTreeMap::new()), "none");
    }

    #[test]
    fn gather_lists_files_copies_docs_and_counts_skips() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("proj");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/a")).unwrap();
        std::fs::write(root.join("README.md"), "# x\n").unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main(){}\n").unwrap();
        std::fs::write(root.join("node_modules/a/i.js"), "x\n").unwrap();
        std::fs::write(root.join("logo.png"), "x").unwrap();
        crate::init::init(&root).unwrap();
        let ws = Workspace::at(&root);
        let extra = t.path().join("ROADMAP-extra.md");
        std::fs::write(&extra, "- todo\n").unwrap();
        let g = gather(
            &ws,
            "plan-1",
            &Options {
                docs: vec![extra],
                issues: false,
            },
        )
        .unwrap();
        assert_eq!(g.listed, 2, "{g:?}");
        assert!(g.skipped.contains("1 under node_modules/"), "{g:?}");
        assert!(g.skipped.contains("1 *.png"), "{g:?}");
        let list = std::fs::read_to_string(root.join(&g.files)).unwrap();
        assert!(list.contains("src/main.rs") && !list.contains(".prism/"));
        assert!(g.docs.ends_with("docs/ROADMAP-extra.md"), "{g:?}");
        assert!(root.join(&g.docs).is_file());
        assert!(g.issues.is_empty() && g.no_issues.is_empty());
    }
}
