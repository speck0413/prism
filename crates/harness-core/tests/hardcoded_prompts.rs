//! Guard: no model-facing prose hides in Rust source. Every word a model reads lives in an
//! editable template (see `templates.rs` and DESIGN.md, "Everything is external").
//!
//! The test reads every `crates/*/src/**/*.rs` outside test code, finds the string literals that
//! look like prose and fails naming `file:line`. A literal looks like prose when it has more than
//! six words, starts with a capital letter and has sentence punctuation, or when it starts with
//! a prefix a prompt would: `You `, `Reply`, `Owner feedback`. Text that only a person reads
//! (error messages, UI labels) is listed in `prose-allowlist.txt` beside this file, with the
//! reason.

use std::path::{Path, PathBuf};

const PREFIXES: [&str; 3] = ["You ", "Reply", "Owner feedback"];

struct Literal {
    file: String,
    line: usize,
    text: String,
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if p.is_dir() {
            if !matches!(name, "defaults" | "fixtures" | "fakes" | "target" | "tests") {
                rust_files(&p, out);
            }
        } else if name.ends_with(".rs")
            && !(name.starts_with("test") || name.ends_with("_tests.rs") || name == "fakes.rs")
        {
            out.push(p);
        }
    }
}

/// The string literals of `src` (before its `#[cfg(test)]` module), with their first line.
/// Comments, char literals and attributes are skipped; raw strings are read whole.
fn literals(src: &str) -> Vec<(usize, String)> {
    let src = match src.find("#[cfg(test)]") {
        Some(i) => &src[..i],
        None => src,
    };
    let b: Vec<char> = src.chars().collect();
    let (mut i, mut line) = (0, 1);
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        if c == '\n' {
            line += 1;
            i += 1;
        } else if c == '/' && b.get(i + 1) == Some(&'/') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && b.get(i + 1) == Some(&'*') {
            while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                if b[i] == '\n' {
                    line += 1;
                }
                i += 1;
            }
            i += 2;
        } else if c == '#' && b.get(i + 1) == Some(&'[') {
            // An attribute (clap help text and the like): skip to its closing bracket.
            let mut depth = 0;
            while i < b.len() {
                match b[i] {
                    '[' => depth += 1,
                    ']' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    '\n' => line += 1,
                    _ => {}
                }
                i += 1;
            }
            i += 1;
        } else if c == 'r' && matches!(b.get(i + 1), Some('"') | Some('#')) && is_raw_start(&b, i) {
            let mut j = i + 1;
            let mut hashes = 0;
            while b[j] == '#' {
                hashes += 1;
                j += 1;
            }
            j += 1;
            let start_line = line;
            let mut text = String::new();
            loop {
                if j >= b.len() {
                    break;
                }
                if b[j] == '"' && (0..hashes).all(|k| b.get(j + 1 + k) == Some(&'#')) {
                    j += 1 + hashes;
                    break;
                }
                if b[j] == '\n' {
                    line += 1;
                }
                text.push(b[j]);
                j += 1;
            }
            out.push((start_line, text));
            i = j;
        } else if c == '"' {
            let start_line = line;
            let mut text = String::new();
            i += 1;
            while i < b.len() && b[i] != '"' {
                if b[i] == '\\' {
                    i += 1;
                    match b.get(i) {
                        Some('\n') => {
                            line += 1;
                            // A continuation: the next line's indentation is not part of the text.
                            while b.get(i + 1).is_some_and(|c| c.is_whitespace()) {
                                if b[i + 1] == '\n' {
                                    line += 1;
                                }
                                i += 1;
                            }
                        }
                        Some('n') => text.push('\n'),
                        Some(other) => text.push(*other),
                        None => {}
                    }
                } else {
                    if b[i] == '\n' {
                        line += 1;
                    }
                    text.push(b[i]);
                }
                i += 1;
            }
            out.push((start_line, text));
            i += 1;
        } else if c == '\'' {
            // A char literal or a lifetime: skip the quote and one escaped or plain char.
            i += if b.get(i + 1) == Some(&'\\') { 4 } else { 1 };
        } else {
            i += 1;
        }
    }
    out
}

/// `r"`, `r#"` ... starts a raw string only when it is not the end of an identifier.
fn is_raw_start(b: &[char], i: usize) -> bool {
    if i > 0 && (b[i - 1].is_alphanumeric() || b[i - 1] == '_') {
        return false;
    }
    let mut j = i + 1;
    while b.get(j) == Some(&'#') {
        j += 1;
    }
    b.get(j) == Some(&'"')
}

fn looks_like_prose(text: &str) -> bool {
    let t = text.trim();
    if PREFIXES.iter().any(|p| t.starts_with(p)) {
        return true;
    }
    t.split_whitespace().count() > 6
        && t.chars().next().is_some_and(|c| c.is_uppercase())
        && t.chars().any(|c| matches!(c, '.' | '?' | '!' | ':'))
}

/// `path :: text start` rules; a start of `*` allows the whole path (a file or a directory).
fn allowlist() -> Vec<(String, String)> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/prose-allowlist.txt");
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once(" :: "))
        .map(|(p, t)| (p.trim().to_string(), t.trim().to_string()))
        .collect()
}

fn found() -> Vec<Literal> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for c in std::fs::read_dir(&crates).unwrap().filter_map(|e| e.ok()) {
        rust_files(&c.path().join("src"), &mut files);
    }
    let mut all = Vec::new();
    for f in files {
        let src = std::fs::read_to_string(&f).unwrap();
        let rel = f
            .strip_prefix(&crates)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let rel = format!("crates/{rel}");
        for (line, text) in literals(&src) {
            if looks_like_prose(&text) {
                all.push(Literal {
                    file: rel.clone(),
                    line,
                    text,
                });
            }
        }
    }
    all
}

#[test]
fn no_model_facing_prose_is_hardcoded_in_rust() {
    let allowed = allowlist();
    let bad: Vec<String> = found()
        .into_iter()
        .filter(|l| {
            !allowed.iter().any(|(path, start)| {
                l.file.starts_with(path.as_str())
                    && (start == "*" || l.text.trim().starts_with(start.as_str()))
            })
        })
        .map(|l| {
            let shown: String = l.text.chars().take(70).collect();
            format!("{}:{}: {shown:?}", l.file, l.line)
        })
        .collect();
    assert!(
        bad.is_empty(),
        "string literals that look like model-facing prose; move them into a template under \
         defaults/prompts/ (and DESIGN.md's list), or, when only a person reads them, list them \
         in crates/harness-core/tests/prose-allowlist.txt with the reason:\n{}",
        bad.join("\n")
    );
}

#[test]
fn the_allowlist_has_no_stale_lines() {
    let hits = found();
    let stale: Vec<String> = allowlist()
        .into_iter()
        .filter(|(path, start)| {
            !hits.iter().any(|l| {
                l.file.starts_with(path.as_str())
                    && (start == "*" || l.text.trim().starts_with(start.as_str()))
            })
        })
        .map(|(p, t)| format!("{p} :: {t}"))
        .collect();
    assert!(
        stale.is_empty(),
        "allowlist lines that match nothing any more; delete them:\n{}",
        stale.join("\n")
    );
}

#[test]
fn the_scanner_finds_prose_and_skips_code_and_comments() {
    let src = r##"
// Reply with ok. is a comment, not a literal in the code.
const A: &str = "Reply with ok.";
const B: &str = "Short text.";
const C: &str = "This one has far too many words, and it ends with a stop.";
const D: &str = r#"Raw text that is long enough to count as prose: yes it is."#;
const E: &str = "Line one is \
                 continued here and has enough words to count. Done.";
#[command(about = "A help text that is long enough to be prose, but is an attribute.")]
fn f() { let _c = '"'; let _s = "ok"; }
#[cfg(test)]
mod tests { const T: &str = "Reply in a test, which is fine."; }
"##;
    let prose: Vec<(usize, String)> = literals(src)
        .into_iter()
        .filter(|(_, t)| looks_like_prose(t))
        .collect();
    let lines: Vec<usize> = prose.iter().map(|(l, _)| *l).collect();
    assert_eq!(lines, [3, 5, 6, 7], "{prose:?}");
    assert!(prose[3].1.contains("continued here"), "{prose:?}");
}
