//! The workspace boundary for shell commands: a Bash call may not write or remove outside the
//! workspace. Claude Code's own path checks do not apply once a role may run any command (the
//! `open` policy), so this check runs in the pre-tool hook, in code, before the command starts.
//!
//! It reads the command text, not the shell: redirects (`> file`, `>> file`), and the path
//! arguments of `rm`, `tee`, `mkdir`, `touch`, and the last of `cp`, `mv` and `ln`. A path that
//! starts with `/` or `~`, or climbs out with `..`, must lie inside the workspace. A path built
//! from a variable is not resolved and passes. It is a guard against mistakes, not a sandbox.

use std::path::{Component, Path, PathBuf};

/// The first path a command would write outside `root`, if any.
pub fn outside_write(command: &str, root: &Path, home: Option<&Path>) -> Option<String> {
    let words = words(&without_heredocs(command));
    let mut i = 0;
    while i < words.len() {
        let w = &words[i];
        // `>file`, `>>file`, `2>file`, `&>file` joined, or `>` then the file as the next word.
        if let Some(rest) = redirect_target(w) {
            let target = if rest.is_empty() {
                i += 1;
                words.get(i).cloned().unwrap_or_default()
            } else {
                rest
            };
            if let Some(bad) = escapes(&target, root, home) {
                return Some(bad);
            }
        } else if let Some(kind) = Writer::of(w) {
            let mut args: Vec<&String> = Vec::new();
            let mut j = i + 1;
            while j < words.len() && !is_separator(&words[j]) {
                if !words[j].starts_with('-') && redirect_target(&words[j]).is_none() {
                    args.push(&words[j]);
                }
                j += 1;
            }
            let checked: Vec<&&String> = match kind {
                Writer::All => args.iter().collect(),
                Writer::Last => args.last().into_iter().collect(),
            };
            for a in checked {
                if let Some(bad) = escapes(a, root, home) {
                    return Some(bad);
                }
            }
        }
        i += 1;
    }
    None
}

/// The command with the bodies of its here-documents removed: text being written is not a command.
fn without_heredocs(command: &str) -> String {
    let mut out = String::new();
    let mut end: Option<String> = None;
    for line in command.lines() {
        if let Some(e) = &end {
            if line.trim() == e {
                end = None;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
        if let Some(at) = line.find("<<") {
            let tag: String = line[at + 2..]
                .trim_start_matches('-')
                .trim_start()
                .trim_start_matches(['\'', '"'])
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !tag.is_empty() {
                end = Some(tag);
            }
        }
    }
    out
}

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

fn is_separator(w: &str) -> bool {
    matches!(w, "&&" | "||" | ";" | "|" | "&" | "|&")
}

/// `Some("")` for a bare `>`/`>>`, `Some(target)` for `>target`, `None` for a word that is not a
/// redirect. Descriptor duplication (`2>&1`) and `=>`/`->` are not redirects.
fn redirect_target(w: &str) -> Option<String> {
    let at = w.find('>')?;
    let (before, after) = w.split_at(at);
    if !before.chars().all(|c| c.is_ascii_digit() || c == '&') {
        return None;
    }
    let after = after.trim_start_matches('>');
    if after.starts_with('&') {
        return None;
    }
    Some(after.to_string())
}

/// The path when it resolves outside `root`; `None` when it is inside, a device, or unresolvable.
fn escapes(path: &str, root: &Path, home: Option<&Path>) -> Option<String> {
    if path.is_empty() || path.contains('$') || path.contains('`') {
        return None;
    }
    if path.starts_with("/dev/") {
        return None;
    }
    let full: PathBuf = if let Some(rest) = path.strip_prefix('~') {
        home?.join(rest.trim_start_matches('/'))
    } else if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else if path.split('/').any(|c| c == "..") {
        root.join(path)
    } else {
        return None;
    };
    let norm = normalise(&full);
    let root = normalise(root);
    (!norm.starts_with(&root)).then(|| norm.display().to_string())
}

fn normalise(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c.as_os_str()),
        }
    }
    out
}

/// Split on whitespace, drop quotes, and make `;`, `&&`, `|` and the like words of their own.
/// Text inside quotes is kept (so `bash -c "echo x > /tmp/y"` is seen).
fn words(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let chars: Vec<char> = command.chars().collect();
    let mut i = 0;
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        if !cur.is_empty() {
            out.push(std::mem::take(cur));
        }
    };
    while i < chars.len() {
        let c = chars[i];
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) if c.is_whitespace() => flush(&mut cur, &mut out),
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => quote = Some(c),
            (None, c) if c.is_whitespace() => flush(&mut cur, &mut out),
            (None, ';' | '(' | ')') => {
                flush(&mut cur, &mut out);
                if c == ';' {
                    out.push(";".into());
                }
            }
            (None, '&' | '|') if chars.get(i + 1) == Some(&c) => {
                flush(&mut cur, &mut out);
                out.push(format!("{c}{c}"));
                i += 1;
            }
            (None, '|') => {
                flush(&mut cur, &mut out);
                out.push("|".into());
            }
            (None, '&') if chars.get(i + 1) == Some(&'>') => cur.push('&'),
            (None, '&') if cur.ends_with('>') => cur.push('&'),
            (None, '&') => {
                flush(&mut cur, &mut out);
                out.push("&".into());
            }
            (None, c) => cur.push(c),
        }
        i += 1;
    }
    flush(&mut cur, &mut out);
    out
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
}
