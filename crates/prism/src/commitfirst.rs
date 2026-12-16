//! The terminal's answer to a build or run that would start on uncommitted changes: say which
//! files, offer "Commit and run" (or "Commit and build") (with a message the person can change) or Cancel.

use prism_core::gitguard::{self, Uncommitted};
use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;

/// Red on a terminal: this needs you.
fn red(s: &str, colour: bool) -> String {
    if colour {
        format!("\x1b[31m{s}\x1b[0m")
    } else {
        s.to_string()
    }
}

/// Show the refusal and, when someone can answer, ask. `true`: the person's changes are
/// committed and the build or run can start again.
pub fn ask(
    root: &Path,
    refusal: &Uncommitted,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    interactive: bool,
    colour: bool,
    what: &str,
) -> anyhow::Result<bool> {
    writeln!(out, "{}", red(&format!("needs you: {refusal}"), colour))?;
    for f in &refusal.files {
        writeln!(out, "  {f}")?;
    }
    if !interactive {
        let say = prism_core::templates::message(None, "uncommitted_headless", &[]);
        writeln!(out, "{say}")?;
        return Ok(false);
    }
    write!(out, "c) Commit and {what}   Enter) Cancel: ")?;
    out.flush()?;
    let mut s = String::new();
    input.read_line(&mut s)?;
    if !matches!(s.trim().to_ascii_lowercase().as_str(), "c" | "commit") {
        writeln!(out, "Cancelled; nothing was started.")?;
        return Ok(false);
    }
    let offered = gitguard::default_message(&refusal.files);
    write!(out, "Commit message [{offered}]: ")?;
    out.flush()?;
    let mut m = String::new();
    input.read_line(&mut m)?;
    let message = if m.trim().is_empty() {
        offered
    } else {
        m.trim().to_string()
    };
    let hash = gitguard::commit_mine(root, &refusal.files, &message)?;
    writeln!(out, "Committed your changes as {hash}.")?;
    Ok(true)
}

/// [`ask`] on this terminal for an error that is the refusal; `None` for any other error.
pub fn on_terminal(
    root: &Path,
    e: &anyhow::Error,
    headless: bool,
    what: &str,
) -> Option<anyhow::Result<bool>> {
    let refusal = gitguard::refusal(e)?;
    let interactive =
        !headless && std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let colour = std::io::stdout().is_terminal();
    Some(ask(
        root,
        refusal,
        &mut std::io::stdin().lock(),
        &mut std::io::stdout(),
        interactive,
        colour,
        what,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> (tempfile::TempDir, Uncommitted) {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let g = |a: &[&str]| {
            assert!(std::process::Command::new("git")
                .args(a)
                .current_dir(r)
                .output()
                .unwrap()
                .status
                .success())
        };
        g(&["init", "-q"]);
        g(&["config", "user.name", "Person"]);
        g(&["config", "user.email", "person@example.com"]);
        std::fs::write(r.join("a.txt"), "1").unwrap();
        g(&["add", "-A"]);
        g(&["commit", "-qm", "start"]);
        std::fs::write(r.join("a.txt"), "2").unwrap();
        std::fs::write(r.join("new.txt"), "n").unwrap();
        let files = gitguard::uncommitted(r).unwrap();
        (d, Uncommitted { files })
    }

    #[test]
    fn the_terminal_names_the_files_and_commits_them_first_when_asked() {
        let (d, refusal) = repo();
        let mut out = Vec::new();
        let go = ask(
            d.path(),
            &refusal,
            &mut "c\nMy edits\n".as_bytes(),
            &mut out,
            true,
            false,
            "build",
        )
        .unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(go, "{out}");
        assert!(
            out.contains("[Changes to 2 files: a.txt, new.txt]"),
            "{out}"
        );
        assert!(
            out.contains("needs you:") && out.contains("  a.txt\n  new.txt\n"),
            "{out}"
        );
        assert!(out.contains("c) Commit and build"), "{out}");
        assert!(gitguard::uncommitted(d.path()).unwrap().is_empty());
        let log = std::process::Command::new("git")
            .args(["log", "-1", "--format=%s"])
            .current_dir(d.path())
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "My edits");
    }

    #[test]
    fn enter_cancels_and_a_headless_run_only_says_what_to_do() {
        let (d, refusal) = repo();
        let mut out = Vec::new();
        assert!(!ask(
            d.path(),
            &refusal,
            &mut "\n".as_bytes(),
            &mut out,
            true,
            false,
            "run"
        )
        .unwrap());
        assert!(String::from_utf8(out).unwrap().contains("Cancelled"));
        let mut out = Vec::new();
        assert!(!ask(
            d.path(),
            &refusal,
            &mut "c\n".as_bytes(),
            &mut out,
            false,
            false,
            "run"
        )
        .unwrap());
        assert!(String::from_utf8(out)
            .unwrap()
            .contains("Commit them first"));
        assert_eq!(gitguard::uncommitted(d.path()).unwrap().len(), 2);
    }
}
