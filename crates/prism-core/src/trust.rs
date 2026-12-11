//! The trust boundary files: what the agent must not be able to change behind the user's back.
//!
//! Two mechanisms, both outside the agent's reach:
//! * [`Gates`] snapshots the files that judge and permit the agent (config, workflows, agents,
//!   prompts, extensions, `mcp.json`) when a run starts; a flow refuses to dispatch or check
//!   after any of them changed.
//! * Extensions are code that runs with the user's rights, so one loads only when its sha-256 is
//!   in the user's trust store (`prism ext trust`), which lives outside the workspace.

use crate::workspace::Workspace;
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Hex sha-256 of a file's content with CRLF read as LF (binary data is hashed as is).
///
/// Gate files, frozen tests and extensions are hashed this way: a checkout, an editor or git's
/// autocrlf that only changes line endings must not look like tampering (a false "gate files
/// changed") nor invalidate a trust. The cost is that a change from LF to CRLF alone goes
/// unseen, which changes no meaning for the text files hashed here.
pub fn sha256_text(data: &[u8]) -> String {
    sha256(&crate::text::lf_bytes(data))
}

/// Hex sha-256 of `data`.
pub fn sha256(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for (i, b) in chunk.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [
                t1.wrapping_add(t2),
                v[0],
                v[1],
                v[2],
                v[3].wrapping_add(t1),
                v[4],
                v[5],
                v[6],
            ];
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

/// Where the files of the trust boundary are, relative to `.prism/`.
const GATE_PATHS: [&str; 5] = ["prism.toml", "mcp.json", "agents", "prompts", "extensions"];

/// A snapshot (path -> sha-256) of the gate files at one moment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Gates {
    files: BTreeMap<String, String>,
}

impl Gates {
    /// Hash every gate file now.
    pub fn take(ws: &Workspace) -> Self {
        let mut files = BTreeMap::new();
        for p in GATE_PATHS {
            collect(&ws.dir(), &ws.dir().join(p), &mut files);
        }
        Self { files }
    }

    /// The names of the files that changed, appeared or vanished since the snapshot.
    pub fn changed(&self, ws: &Workspace) -> Vec<String> {
        let now = Self::take(ws).files;
        let mut out: Vec<String> = self
            .files
            .iter()
            .filter(|(k, v)| now.get(*k) != Some(v))
            .map(|(k, _)| k.clone())
            .collect();
        out.extend(now.keys().filter(|k| !self.files.contains_key(*k)).cloned());
        out.sort();
        out
    }

    /// `Err` with the reason, in plain words, when a gate file changed since the snapshot: which
    /// files, and how to accept them (a new run takes a new snapshot) or put them back. The words
    /// come from the built-in messages, never the workspace's own copy: that copy is a gate file
    /// too, and the agent may be the one that changed it.
    pub fn verify(&self, ws: &Workspace) -> Result<(), String> {
        let changed = self.changed(ws);
        if changed.is_empty() {
            Ok(())
        } else {
            let files: Vec<String> = changed.iter().map(|f| format!(".prism/{f}")).collect();
            Err(crate::templates::message(
                None,
                "gate_files_changed",
                &[("files", &files.join(", "))],
            ))
        }
    }
}

/// The gate files' bytes now, by name under `.prism/` (see [`crate::checkpoint::GateCopy`]).
pub fn gate_bytes(ws: &Workspace) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, path: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        if path.is_dir() {
            for e in std::fs::read_dir(path).into_iter().flatten().flatten() {
                walk(base, &e.path(), out);
            }
        } else if let Ok(bytes) = std::fs::read(path) {
            let name = path.strip_prefix(base).unwrap_or(path);
            out.insert(name.to_string_lossy().replace('\\', "/"), bytes);
        }
    }
    let mut out = BTreeMap::new();
    for p in GATE_PATHS {
        walk(&ws.dir(), &ws.dir().join(p), &mut out);
    }
    out
}

fn collect(base: &Path, path: &Path, out: &mut BTreeMap<String, String>) {
    if path.is_dir() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        entries.sort();
        for e in entries {
            collect(base, &e, out);
        }
    } else if let Ok(bytes) = std::fs::read(path) {
        let name = path.strip_prefix(base).unwrap_or(path);
        out.insert(
            name.to_string_lossy().replace('\\', "/"),
            sha256_text(&bytes),
        );
    }
}

/// Match `path` (with `/` separators) against a glob: `*` and `?` stay inside one path segment,
/// `**` crosses segments (`a/**` matches everything below `a`; `**/x` matches `x` anywhere).
pub fn glob_match(pattern: &str, path: &str) -> bool {
    fn go(p: &[u8], t: &[u8]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some(b'*') if p.get(1) == Some(&b'*') => {
                let rest = &p[2..];
                // `**/` also matches zero segments.
                let rest_slash = rest.strip_prefix(b"/");
                (0..=t.len())
                    .any(|i| go(rest, &t[i..]) || rest_slash.is_some_and(|r| go(r, &t[i..])))
            }
            Some(b'*') => (0..=t.len())
                .take_while(|&i| i == 0 || t[i - 1] != b'/')
                .any(|i| go(&p[1..], &t[i..])),
            Some(b'?') => t.first().is_some_and(|c| *c != b'/') && go(&p[1..], &t[1..]),
            Some(c) => t.first() == Some(c) && go(&p[1..], &t[1..]),
        }
    }
    go(pattern.as_bytes(), path.as_bytes())
}

/// sha-256 of every file under `root` matching one of the space-separated `patterns` (relative
/// paths with `/`). Folders that are never tests (`.git`, `.prism`, `node_modules`, `target`)
/// are skipped.
pub fn hash_matching(root: &Path, patterns: &str) -> BTreeMap<String, String> {
    fn walk(root: &Path, dir: &Path, pats: &[&str], out: &mut BTreeMap<String, String>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if ![".git", ".prism", "node_modules", "target", "__pycache__"]
                    .contains(&name.as_str())
                {
                    walk(root, &path, pats, out);
                }
            } else if let Ok(rel) = path.strip_prefix(root) {
                let rel = rel.to_string_lossy().replace('\\', "/");
                if pats.iter().any(|p| glob_match(p, &rel)) {
                    if let Ok(bytes) = std::fs::read(&path) {
                        out.insert(rel, sha256_text(&bytes));
                    }
                }
            }
        }
    }
    let pats: Vec<&str> = patterns.split_whitespace().collect();
    let mut out = BTreeMap::new();
    if !pats.is_empty() {
        walk(root, root, &pats, &mut out);
        drop_ignored(root, &mut out);
    }
    out
}

/// Test-file layouts every run protects, whatever `[checks] test_glob` says: the usual test
/// folders at any depth and the usual test-file names. Only files that exist when the run starts
/// are held (a change or a deletion stops the run); new test files are always allowed.
pub const DEFAULT_TEST_GLOB: &str = "test/** tests/** spec/** specs/** e2e/** __tests__/** \
    **/test/** **/tests/** **/spec/** **/specs/** **/e2e/** **/__tests__/** \
    **/*.test.* **/*.spec.* **/*_test.* **/*_spec.* **/test_*.* **/*Test.java **/*Tests.cs";

/// Files the check command itself runs, found without reading prose: every word of the command
/// that is a relative path of an existing file inside the workspace (`node test/public.js`,
/// `pytest checks/run.py -x`). Options, absolute paths, `..` and Prism's own folders are skipped.
pub fn check_files(root: &Path, cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    for w in cmd.split_whitespace() {
        let w = w.trim_matches(|c| matches!(c, '"' | '\'' | ';' | '&' | '|' | '(' | ')'));
        let w = w.strip_prefix("./").unwrap_or(w);
        if w.is_empty()
            || w.starts_with(['-', '/', '~'])
            || w.contains("..")
            || w.starts_with(".prism/")
            || w.starts_with(".git/")
            || w.starts_with("node_modules/")
            || w.starts_with("target/")
        {
            continue;
        }
        if root.join(w).is_file() && !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
    }
    out
}

/// The hashes of every protected file: the configured glob, the default layouts and the files
/// the check command runs.
pub fn frozen_hashes(root: &Path, glob: &str, check_cmd: &str) -> BTreeMap<String, String> {
    let mut out = hash_matching(root, &format!("{glob} {DEFAULT_TEST_GLOB}"));
    for f in check_files(root, check_cmd) {
        if let Ok(bytes) = std::fs::read(root.join(&f)) {
            out.insert(f, sha256_text(&bytes));
        }
    }
    out
}

/// Build artefacts are never tests: drop files git ignores (tracked files are never "ignored").
/// Outside a git repo, or when git is missing, nothing is dropped.
fn drop_ignored(root: &Path, out: &mut BTreeMap<String, String>) {
    use std::io::Write;
    if out.is_empty() {
        return;
    }
    let child = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["check-ignore", "-z", "--stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return };
    let input: String = out.keys().map(|k| format!("{k}\0")).collect();
    if let Some(mut si) = child.stdin.take() {
        let _ = si.write_all(input.as_bytes());
    }
    let Ok(o) = child.wait_with_output() else {
        return;
    };
    for name in String::from_utf8_lossy(&o.stdout).split('\0') {
        out.remove(name);
    }
}

/// The user's trust store folder: `$PRISM_TRUST_DIR`, else `$XDG_DATA_HOME/prism/trust`,
/// else `~/.local/share/prism/trust`. One file per workspace, named by the hash of its path.
pub fn store_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("PRISM_TRUST_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|h| PathBuf::from(h).join(".local/share"))
        })
        .unwrap_or_else(|| PathBuf::from(".local/share"));
    crate::compat::adopt_dir(&base.join("harness"), &base.join("prism"));
    base.join("prism").join("trust")
}

fn store_file(ws: &Workspace) -> PathBuf {
    let root = std::fs::canonicalize(&ws.root).unwrap_or_else(|_| ws.root.clone());
    store_dir().join(format!(
        "{}.json",
        sha256(root.display().to_string().as_bytes())
    ))
}

fn read_store(ws: &Workspace) -> BTreeMap<String, String> {
    std::fs::read_to_string(store_file(ws))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// True when the extension file `name` with this exact `source` was trusted by the user.
pub fn is_trusted(ws: &Workspace, name: &str, source: &str) -> bool {
    read_store(ws)
        .get(name)
        .is_some_and(|h| *h == sha256_text(source.as_bytes()))
}

/// Trust every extension file as it is now (replacing earlier entries of this workspace);
/// returns the file names.
pub fn trust_extensions(ws: &Workspace) -> Result<Vec<String>> {
    let mut entries = BTreeMap::new();
    for e in std::fs::read_dir(ws.extensions_dir())
        .into_iter()
        .flatten()
        .flatten()
    {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "js") {
            let src = std::fs::read(&p).with_context(|| format!("reading {}", p.display()))?;
            entries.insert(
                e.file_name().to_string_lossy().into_owned(),
                sha256_text(&src),
            );
        }
    }
    let names = entries.keys().cloned().collect();
    let path = store_file(ws);
    std::fs::create_dir_all(path.parent().context("trust store path")?)?;
    std::fs::write(&path, serde_json::to_string_pretty(&entries)?)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frozen_set_covers_usual_layouts_and_files_the_check_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        for f in [
            "test/public.js",
            "spec/a.rb",
            "pkg/__tests__/x.js",
            "pkg/foo_test.go",
            "pkg/test_foo.py",
            "src/a.spec.ts",
            "checks/run.sh",
            "src/main.js",
        ] {
            let p = r.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        }
        let got: Vec<String> = frozen_hashes(r, "", "bash ./checks/run.sh -x src/main.js nope.js")
            .into_keys()
            .collect();
        for f in [
            "test/public.js",
            "spec/a.rb",
            "pkg/__tests__/x.js",
            "pkg/foo_test.go",
            "pkg/test_foo.py",
            "src/a.spec.ts",
            "checks/run.sh",
            "src/main.js",
        ] {
            assert!(got.contains(&f.to_string()), "{f} in {got:?}");
        }
        assert_eq!(got.len(), 8, "{got:?}");
        assert!(check_files(r, "cat ../x /etc/passwd").is_empty());
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn globs_match_segments_and_whole_trees() {
        assert!(glob_match("tests/**", "tests/a.spec"));
        assert!(glob_match("tests/**", "tests/x/y/a.spec"));
        assert!(!glob_match("tests/**", "src/a.spec"));
        assert!(glob_match("**/*.spec.*", "a/b/c.spec.ts"));
        assert!(glob_match("**/*.spec.*", "c.spec.ts"));
        assert!(!glob_match("*.ts", "a/b.ts"));
        assert!(glob_match("e2e/?.js", "e2e/a.js"));
    }

    #[test]
    fn hash_matching_skips_dependency_folders() {
        let tmp = tempfile::tempdir().unwrap();
        for f in ["tests/a.spec", "node_modules/x/b.spec", "src/c.rs"] {
            let p = tmp.path().join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        }
        let got = hash_matching(tmp.path(), "tests/** **/*.spec");
        assert_eq!(got.keys().collect::<Vec<_>>(), ["tests/a.spec"]);
    }

    #[test]
    fn hash_matching_ignores_git_ignored_build_artefacts() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        let git = |a: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(r)
                .args(a)
                .output()
                .unwrap();
        };
        git(&["init", "-q"]);
        std::fs::write(r.join(".gitignore"), "*.cache\n").unwrap();
        std::fs::create_dir_all(r.join("tests/__pycache__")).unwrap();
        for f in [
            "tests/test_a.py",
            "tests/x.cache",
            "tests/__pycache__/t.pyc",
        ] {
            std::fs::write(r.join(f), "x").unwrap();
        }
        let got = hash_matching(r, "tests/**");
        assert_eq!(got.keys().collect::<Vec<_>>(), ["tests/test_a.py"]);
    }

    #[test]
    fn gates_notice_changed_added_and_removed_files() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        std::fs::create_dir_all(ws.agents_dir()).unwrap();
        std::fs::write(ws.config_path(), "a").unwrap();
        std::fs::write(ws.agents_dir().join("w.md"), "x").unwrap();
        std::fs::create_dir_all(ws.runs_dir()).unwrap();
        let g = Gates::take(&ws);
        std::fs::write(ws.runs_dir().join("0001.md"), "runs are not gates").unwrap();
        assert!(g.verify(&ws).is_ok());
        std::fs::write(ws.config_path(), "b").unwrap();
        std::fs::write(ws.dir().join("mcp.json"), "{}").unwrap();
        let err = g.verify(&ws).unwrap_err();
        assert!(
            err.contains("prism.toml") && err.contains("mcp.json"),
            "{err}"
        );
        std::fs::remove_file(ws.agents_dir().join("w.md")).unwrap();
        assert!(g.changed(&ws).contains(&"agents/w.md".to_string()));
    }
}
