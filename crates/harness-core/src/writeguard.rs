//! The workspace boundary for shell commands: a Bash call may not write or remove outside the
//! workspace. Claude Code's own path checks do not apply once a role may run any command (the
//! open permissions), so this check runs in the pre-tool hook, in code, before the command starts.
//!
//! It reads the command text with a small shell tokenizer (quotes, comments, here-documents; no
//! parser crate is a dependency): redirect targets (`> file`, `>> file`, `&> file`), and the path
//! arguments of `rm`, `rmdir`, `tee`, `mkdir`, `touch`, and the last of `cp`, `mv` and `ln`, only
//! where such a command is run. Everything else is data and is never read as a path: quoted text
//! given to `harness task add`, `echo`, `git commit -m` and the like. `bash -c "..."` and `eval`
//! are read as command lines. A path that starts with `/` or `~`, or climbs out with `..`, must
//! lie inside the workspace. A path built from a variable is not resolved and passes. It is a
//! guard against mistakes, not a sandbox.

use std::path::Path;

/// The first path a command would write outside `root`, if any.
pub fn outside_write(command: &str, root: &Path, home: Option<&Path>) -> Option<String> {
    let mut simple: Vec<Vec<Tok>> = vec![Vec::new()];
    for t in lex(command) {
        if matches!(t, Tok::Op) {
            simple.push(Vec::new());
        } else if let Some(last) = simple.last_mut() {
            last.push(t);
        }
    }
    simple
        .iter()
        .find_map(|cmd| outside_in_simple(cmd, root, home))
}

/// One simple command: its redirect targets, and the path arguments of a writing command.
fn outside_in_simple(cmd: &[Tok], root: &Path, home: Option<&Path>) -> Option<String> {
    let mut words: Vec<&str> = Vec::new();
    for t in cmd {
        match t {
            Tok::Target(w) => {
                if let Some(bad) = escapes(w, root, home) {
                    return Some(bad);
                }
            }
            Tok::Word(w) => words.push(w),
            _ => {}
        }
    }
    // Skip what comes before the command name: assignments, `if`/`then`/`do`, and wrappers.
    let mut i = 0;
    while let Some(w) = words.get(i) {
        let assignment = w.split_once('=').is_some_and(|(k, _)| {
            !k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || c == '_')
        });
        if assignment || PREFIX.contains(w) {
            i += 1;
            while WRAPPER.contains(&words[i - 1])
                && words.get(i).is_some_and(|n| n.starts_with('-'))
            {
                i += 1;
            }
        } else {
            break;
        }
    }
    let name = words.get(i)?.rsplit('/').next().unwrap_or_default();
    let args = &words[i + 1..];
    match name {
        // A shell run on a string: its text is a command line of its own.
        "bash" | "sh" | "zsh" | "dash" => {
            let at = args
                .iter()
                .position(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('c'))?;
            outside_write(args.get(at + 1)?, root, home)
        }
        "eval" => outside_write(&args.join(" "), root, home),
        _ => {
            let kind = Writer::of(name)?;
            let paths: Vec<&&str> = args.iter().filter(|a| !a.starts_with('-')).collect();
            let checked: Vec<&&&str> = match kind {
                Writer::All => paths.iter().collect(),
                Writer::Last => paths.last().into_iter().collect(),
            };
            checked.into_iter().find_map(|a| escapes(a, root, home))
        }
    }
}

/// Words that may stand before a command name without being it.
const PREFIX: [&str; 17] = [
    "if", "then", "else", "elif", "fi", "do", "done", "while", "until", "!", "{", "}", "time",
    "sudo", "env", "command", "nohup",
];
/// Prefix words whose own options (`sudo -u x`) are skipped too.
const WRAPPER: [&str; 2] = ["sudo", "env"];

enum Writer {
    All,
    Last,
}

impl Writer {
    fn of(word: &str) -> Option<Self> {
        match word {
            "rm" | "tee" | "mkdir" | "touch" | "rmdir" => Some(Self::All),
            "cp" | "mv" | "ln" => Some(Self::Last),
            _ => None,
        }
    }
}

/// A path as text, resolved without touching the disk: its drive (Windows only), its components
/// with `.` and `..` applied, and how to show it.
struct Lexical {
    drive: String,
    parts: Vec<String>,
    shown: String,
}

/// Resolve `path` lexically. Both separators count. With `windows`, a drive (`C:\x`, `C:/x`) and
/// Git Bash's `/c/x` name the same place, and names compare without case.
fn lexical(path: &str, windows: bool) -> Lexical {
    let p = path.replace('\\', "/");
    let b = p.as_bytes();
    let (mut drive, mut rest, mut prefix) = (String::new(), p.as_str(), String::new());
    if windows && b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        drive = p[..1].to_lowercase();
        prefix = p[..2].to_string();
        rest = &p[2..];
    } else if windows
        && b.len() >= 2
        && b[0] == b'/'
        && b[1].is_ascii_alphabetic()
        && (b.len() == 2 || b[2] == b'/')
    {
        drive = p[1..2].to_lowercase();
        prefix = format!("/{}", &p[1..2]);
        rest = &p[2..];
    }
    let mut parts: Vec<String> = Vec::new();
    for c in rest.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            c => parts.push(c.to_string()),
        }
    }
    let shown = format!("{prefix}/{}", parts.join("/"));
    if windows {
        parts = parts.into_iter().map(|c| c.to_lowercase()).collect();
    }
    Lexical {
        drive,
        parts,
        shown,
    }
}

/// Whether `path` is absolute in any shell the agent may use: `/x`, `\x`, `C:\x`, `C:/x`.
fn is_rooted(path: &str) -> bool {
    let b = path.as_bytes();
    path.starts_with('/')
        || path.starts_with('\\')
        || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
}

/// The path when it resolves outside `root`; `None` when it is inside, a device, or unresolvable.
/// On Windows commands run in Git Bash, so `/tmp/x`, `/c/x`, `C:\x` and `~` all count, and a
/// path that is not the workspace's is outside.
fn escapes(path: &str, root: &Path, home: Option<&Path>) -> Option<String> {
    let bad = escapes_on(path, root, home, cfg!(windows))?;
    // A workspace reached through a symlink (macOS /var -> /private/var) is inside by either name,
    // whichever of the two the root and the path use.
    let real = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if real != root && escapes_on(path, &real, home, cfg!(windows)).is_none() {
        return None;
    }
    let via = resolved(Path::new(path)).display().to_string();
    if via != path && is_rooted(path) && escapes_on(&via, &real, home, cfg!(windows)).is_none() {
        return None;
    }
    Some(bad)
}

/// `path` with its longest existing ancestor resolved through symlinks (the file may not exist).
pub(crate) fn resolved(path: &Path) -> std::path::PathBuf {
    let mut tail = Vec::new();
    let mut at = path;
    while let Some(parent) = at.parent() {
        if let Ok(real) = std::fs::canonicalize(at) {
            return tail.iter().rev().fold(real, |p, c| p.join(c));
        }
        tail.extend(at.file_name());
        at = parent;
    }
    path.to_path_buf()
}

fn escapes_on(path: &str, root: &Path, home: Option<&Path>, windows: bool) -> Option<String> {
    if path.is_empty() || path.contains('$') || path.contains('`') {
        return None;
    }
    if path.starts_with("/dev/") {
        return None;
    }
    let root_s = root.display().to_string();
    let full: String = if let Some(rest) = path.strip_prefix('~') {
        format!(
            "{}/{}",
            home?.display(),
            rest.trim_start_matches(['/', '\\'])
        )
    } else if is_rooted(path) {
        path.to_string()
    } else if path.replace('\\', "/").split('/').any(|c| c == "..") {
        format!("{root_s}/{path}")
    } else {
        return None;
    };
    let (norm, base) = (lexical(&full, windows), lexical(&root_s, windows));
    let inside = norm.drive == base.drive && norm.parts.starts_with(&base.parts);
    (!inside).then_some(norm.shown)
}

/// A piece of a command line.
#[derive(Debug, PartialEq)]
enum Tok {
    /// A word, quotes removed. Quoted text is data, never a path to check, unless it is the
    /// target of a redirect or the argument of a writing command.
    Word(String),
    /// The file a `>`, `>>` or `&>` writes.
    Target(String),
    /// `>`-style operator, waiting for its target.
    Redir,
    /// `<`, `<<` (true: here-document) or `<<<`: the word after it is read, never written.
    In(bool),
    /// A command separator: newline, `;`, `&`, `&&`, `|`, `||`, `(`, `)` or a backtick.
    Op,
}

/// Split a command line the way a shell reads it: quotes (single, double, `\`) group words and
/// are removed, comments are dropped, here-document bodies are skipped, and the operators that
/// end a command or start a redirect stand alone. Nothing is expanded.
fn lex(command: &str) -> Vec<Tok> {
    let ch: Vec<char> = command.chars().collect();
    let mut toks: Vec<Tok> = Vec::new();
    let (mut cur, mut has) = (String::new(), false);
    let mut pending: Vec<String> = Vec::new();
    let mut i = 0;
    // End the current word: a here-document tag, a redirect target, a file read, or a plain word.
    fn flush(toks: &mut Vec<Tok>, cur: &mut String, has: &mut bool, pending: &mut Vec<String>) {
        if !std::mem::take(has) {
            return;
        }
        let w = std::mem::take(cur);
        match toks.last() {
            Some(Tok::Redir) => {
                toks.pop();
                toks.push(Tok::Target(w));
            }
            Some(Tok::In(true)) => {
                toks.pop();
                pending.push(w);
            }
            Some(Tok::In(false)) => {
                toks.pop();
            }
            _ => toks.push(Tok::Word(w)),
        }
    }
    while i < ch.len() {
        let c = ch[i];
        let next = ch.get(i + 1).copied();
        match c {
            '\'' => {
                has = true;
                i += 1;
                while i < ch.len() && ch[i] != '\'' {
                    cur.push(ch[i]);
                    i += 1;
                }
            }
            '"' => {
                has = true;
                i += 1;
                while i < ch.len() && ch[i] != '"' {
                    if ch[i] == '\\' && matches!(ch.get(i + 1), Some('"' | '$' | '`' | '\\')) {
                        i += 1;
                    }
                    cur.push(ch[i]);
                    i += 1;
                }
            }
            '\\' => match next {
                Some('\n') => i += 1,
                Some(n) if " \t\"'$;&|<>()#`".contains(n) => {
                    has = true;
                    cur.push(n);
                    i += 1;
                }
                _ => {
                    has = true;
                    cur.push('\\');
                }
            },
            '#' if !has => {
                while i + 1 < ch.len() && ch[i + 1] != '\n' {
                    i += 1;
                }
            }
            '\n' => {
                flush(&mut toks, &mut cur, &mut has, &mut pending);
                toks.push(Tok::Op);
                for tag in std::mem::take(&mut pending) {
                    i += 1;
                    while i < ch.len() {
                        let end = ch[i..]
                            .iter()
                            .position(|c| *c == '\n')
                            .map_or(ch.len(), |p| i + p);
                        let line: String = ch[i..end].iter().collect();
                        i = end + 1;
                        if line.trim() == tag {
                            break;
                        }
                    }
                    i -= 1;
                }
            }
            c if c.is_whitespace() => flush(&mut toks, &mut cur, &mut has, &mut pending),
            ';' | '(' | ')' | '`' => {
                flush(&mut toks, &mut cur, &mut has, &mut pending);
                toks.push(Tok::Op);
            }
            '&' | '|' => {
                if c == '&' && next == Some('>') {
                    flush(&mut toks, &mut cur, &mut has, &mut pending);
                    i += if ch.get(i + 2) == Some(&'>') { 2 } else { 1 };
                    toks.push(Tok::Redir);
                } else {
                    flush(&mut toks, &mut cur, &mut has, &mut pending);
                    toks.push(Tok::Op);
                    if matches!(next, Some(n) if n == c || (c == '|' && n == '&')) {
                        i += 1;
                    }
                }
            }
            '>' | '<' => {
                // A leading file descriptor (`2>`) is part of the operator.
                if !cur.is_empty() && cur.chars().all(|d| d.is_ascii_digit()) {
                    cur.clear();
                    has = false;
                }
                flush(&mut toks, &mut cur, &mut has, &mut pending);
                if c == '>' {
                    if next == Some('&')
                        && matches!(ch.get(i + 2), Some(d) if d.is_ascii_digit() || *d == '-')
                    {
                        i += 2;
                        while matches!(ch.get(i + 1), Some(d) if d.is_ascii_digit() || *d == '-') {
                            i += 1;
                        }
                    } else {
                        if matches!(next, Some('>' | '|' | '&')) {
                            i += 1;
                        }
                        toks.push(Tok::Redir);
                    }
                } else if next == Some('<') && ch.get(i + 2) == Some(&'<') {
                    i += 2;
                    toks.push(Tok::In(false));
                } else if next == Some('<') {
                    i += 1;
                    if ch.get(i + 1) == Some(&'-') {
                        i += 1;
                    }
                    toks.push(Tok::In(true));
                } else if next == Some('&') {
                    i += 1;
                    toks.push(Tok::In(false));
                } else if next != Some('(') {
                    toks.push(Tok::In(false));
                }
            }
            c => {
                has = true;
                cur.push(c);
            }
        }
        i += 1;
    }
    flush(&mut toks, &mut cur, &mut has, &mut pending);
    toks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bad(cmd: &str) -> Option<String> {
        outside_write(cmd, Path::new("/w/proj"), Some(Path::new("/home/u")))
    }

    #[test]
    fn writes_inside_the_workspace_and_to_devices_pass() {
        for c in [
            "echo x > out.txt",
            "echo x >> sub/out.txt && cat sub/out.txt | head",
            "npx playwright test 2>&1 | tail -5",
            "node a.js > /dev/null 2>&1 &",
            "cat > /w/proj/tests/a.spec.js <<'EOF'\nx => y\nEOF",
            "rm -rf test-results",
            "cp a.txt b.txt",
            "echo x > $OUT/f",
            "ls | wc -l",
            "cat > a.html <<'EOF'\n<p>x</p> rm /etc/passwd\necho y > /tmp/z\nEOF\nls",
            "x=1; if [ $x -ge 2 ]; then echo big; fi",
        ] {
            assert_eq!(bad(c), None, "{c}");
        }
    }

    #[test]
    fn writes_and_removals_outside_it_are_found() {
        for (c, path) in [
            ("echo x > /tmp/a", "/tmp/a"),
            ("echo x >/tmp/a", "/tmp/a"),
            ("cd sub && echo x >> ~/notes", "/home/u/notes"),
            ("rm /tmp/a", "/tmp/a"),
            ("rm -rf ../other", "/w/other"),
            ("echo hi | tee /etc/x", "/etc/x"),
            ("mkdir -p /tmp/x", "/tmp/x"),
            ("cp a.txt /tmp/b", "/tmp/b"),
            ("bash -c \"echo x > /tmp/y\"", "/tmp/y"),
            ("echo x &> /tmp/z", "/tmp/z"),
        ] {
            assert_eq!(bad(c).as_deref(), Some(path), "{c}");
        }
    }

    #[test]
    fn the_commands_denied_in_the_hx_auto_3_run_pass() {
        // Real `harness task add` calls whose prose has "touch targets", " / ", "~24-28px" and
        // `>`: the old guard read the prose as paths and refused them.
        let root = Path::new("/w/proj");
        for c in [
            include_str!("../tests/fixtures/denied_1.sh"),
            include_str!("../tests/fixtures/denied_2.sh"),
            include_str!("../tests/fixtures/denied_3.sh"),
            include_str!("../tests/fixtures/denied_4.sh"),
        ] {
            assert_eq!(outside_write(c, root, Some(Path::new("/h/u"))), None, "{c}");
        }
    }

    #[test]
    fn quoted_text_is_never_a_path_but_real_targets_still_trip() {
        for c in [
            "harness task add \"touch targets ~24-28px / and rm /etc/x > /tmp/y\" --body 'a\nb: cp x /tmp/z'",
            "echo 'rm -rf /' && git commit -m \"mkdir /tmp/q > x\"",
            "harness task add t --body \"line one\nline two / three\n~24px -> 28px\"",
            "cat <<EOF\nrm /etc/passwd\nEOF\nls",
            "ls # rm /tmp/x",
            "echo a 2>&1 | tee out.log",
            "make 2>/dev/null; cp a b",
        ] {
            assert_eq!(bad(c), None, "{c}");
        }
        for (c, path) in [
            ("harness task add \"x\" > /tmp/x", "/tmp/x"),
            ("harness task add \"a > b\"; rm -rf ~/x", "/home/u/x"),
            ("cd d; if true; then rm /tmp/a; fi", "/tmp/a"),
            ("FOO=1 mkdir /tmp/m", "/tmp/m"),
            ("echo \"hi\" > \"/tmp/q\"", "/tmp/q"),
            ("cat <<EOF > /tmp/h\nbody\nEOF", "/tmp/h"),
            ("sh -c 'touch /tmp/t'", "/tmp/t"),
            ("echo x\nrm /tmp/after", "/tmp/after"),
        ] {
            assert_eq!(bad(c).as_deref(), Some(path), "{c}");
        }
    }

    #[test]
    fn git_bash_and_windows_paths_are_outside_unless_they_resolve_inside() {
        let root = Path::new("C:\\Users\\u\\proj");
        let home = Some(Path::new("C:\\Users\\u"));
        let out = |p: &str| escapes_on(p, root, home, true).is_some();
        for p in [
            "/tmp/x",
            "/c/Windows/x",
            "C:\\Windows\\x",
            "d:/x",
            "~/notes",
            "\\tmp\\x",
            "../other",
            "/c/Users/u/proj/../x",
            "/d/Users/u/proj/x",
        ] {
            assert!(out(p), "{p}");
        }
        for p in [
            "/c/Users/u/proj/a.txt",
            "C:\\Users\\u\\proj\\sub\\a",
            "c:/users/U/PROJ/a",
            "sub/a.txt",
            "/dev/null",
        ] {
            assert!(!out(p), "{p}");
        }
    }
}
