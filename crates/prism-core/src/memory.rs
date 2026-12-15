//! `.prism/memory.md`: the rules we keep, one `- rule` per line, always sent with every call (up
//! to `[context] rules_max_chars`). Nothing is ever added automatically: a person adds a rule, or
//! taps Keep on one the agent proposed.

use crate::workspace::Workspace;
use anyhow::{bail, Result};

/// The file's text; empty when it does not exist.
pub fn read(ws: &Workspace) -> Result<String> {
    Ok(crate::statefile::read_text(&ws.memory_path())?.unwrap_or_default())
}

/// The most characters of rules that are sent.
pub fn cap(ws: &Workspace) -> usize {
    crate::config::Config::load(ws).map_or(1500, |c| c.context.rules_max_chars)
}

/// The rules as they are sent: the lines that fit in `cap` characters, in order.
pub fn sent(text: &str, cap: usize) -> String {
    let mut out = String::new();
    for line in text.lines() {
        if out.chars().count() + line.chars().count() + 1 > cap {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// A plain warning when the rules are over the cap (the last lines are then not sent).
pub fn warning(ws: &Workspace) -> Option<String> {
    let (n, cap) = (read(ws).ok()?.chars().count(), cap(ws));
    (n > cap).then(|| over_words(ws, n, cap))
}

fn over_words(ws: &Workspace, n: usize, cap: usize) -> String {
    crate::templates::message(
        Some(ws),
        "rules_over",
        &[("n", &n.to_string()), ("cap", &cap.to_string())],
    )
}

/// The rule an agent proposed: the final line of its reply, `SIGNAL: rule <one line>`.
pub fn proposed(reply: &str) -> Option<String> {
    let rule = rule_signal(reply)?;
    let content = rule.trim_matches(['*', '`', '.', ' ', '"']);
    if ["", "none", "n/a", "nothing"]
        .iter()
        .any(|s| content.eq_ignore_ascii_case(s))
    {
        return None;
    }
    Some(rule.to_string())
}

fn rule_signal(reply: &str) -> Option<&str> {
    let last = reply.lines().rev().find(|l| !l.trim().is_empty())?;
    let last = last.trim();
    let last = ["**", "*", "`"]
        .into_iter()
        .find_map(|mark| last.strip_prefix(mark)?.strip_suffix(mark))
        .unwrap_or(last);
    let rest = last.trim().strip_prefix("SIGNAL: rule")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// The reply without its proposed-rule line (the card shows it); the text itself when it has none.
pub fn without_proposal(reply: &str) -> String {
    if rule_signal(reply).is_none() {
        return reply.to_string();
    }
    let mut lines: Vec<&str> = reply.lines().collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines.pop();
    lines.join("\n").trim_end().to_string()
}

/// Append `- <rule>`; refused when the rules would pass the cap.
pub fn add(ws: &Workspace, fact: &str) -> Result<()> {
    let fact = fact.trim();
    if fact.is_empty() || fact.contains('\n') {
        bail!("a rule is one non-empty line");
    }
    crate::statefile::locked_in_project(ws, &ws.memory_path(), || {
        let mut text = read(ws)?;
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&format!("- {fact}\n"));
        check_cap(ws, &text)?;
        write(ws, &text)
    })
}

fn check_cap(ws: &Workspace, text: &str) -> Result<()> {
    let (n, cap) = (text.chars().count(), cap(ws));
    if n > cap {
        bail!(crate::templates::message(
            Some(ws),
            "rules_full",
            &[("n", &n.to_string()), ("cap", &cap.to_string())]
        ));
    }
    Ok(())
}

/// Remove line `n` (1-based) and return it.
pub fn forget(ws: &Workspace, n: usize) -> Result<String> {
    crate::statefile::locked_in_project(ws, &ws.memory_path(), || forget_locked(ws, n))
}

fn forget_locked(ws: &Workspace, n: usize) -> Result<String> {
    let text = read(ws)?;
    let mut lines: Vec<&str> = text.lines().collect();
    if n == 0 || n > lines.len() {
        bail!("no rule {n} ({} lines)", lines.len());
    }
    let removed = lines.remove(n - 1).to_string();
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    write(ws, &out)?;
    Ok(removed)
}

/// Written whole beside the old file and renamed over it: a full disk never cuts the rules short.
fn write(ws: &Workspace, text: &str) -> Result<()> {
    crate::statefile::write(&ws.memory_path(), text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> (tempfile::TempDir, Workspace) {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        (tmp, ws)
    }

    #[test]
    fn add_and_forget_keep_one_fact_per_line() {
        let (_t, ws) = ws();
        assert_eq!(read(&ws).unwrap(), "");
        add(&ws, "a").unwrap();
        add(&ws, "b").unwrap();
        add(&ws, "c").unwrap();
        assert_eq!(forget(&ws, 2).unwrap(), "- b");
        assert_eq!(read(&ws).unwrap(), "- a\n- c\n");
        assert!(forget(&ws, 3).is_err());
        assert!(forget(&ws, 0).is_err());
        forget(&ws, 1).unwrap();
        forget(&ws, 1).unwrap();
        assert_eq!(read(&ws).unwrap(), "");
    }

    #[test]
    fn multi_line_or_empty_facts_are_refused() {
        let (_t, ws) = ws();
        assert!(add(&ws, "  ").is_err());
        assert!(add(&ws, "a\nb").is_err());
    }

    #[test]
    fn a_proposed_rule_is_the_final_signal_line_only() {
        for empty in ["none", "N/A", "Nothing.", "**None**", ""] {
            let reply = format!("Done.\nSIGNAL: rule {empty}");
            assert_eq!(proposed(&reply), None);
            assert_eq!(without_proposal(&reply), "Done.");
        }
        assert_eq!(
            proposed("Done.\n\nSIGNAL: rule totals show two decimals\n").as_deref(),
            Some("totals show two decimals")
        );
        assert_eq!(without_proposal("Done.\n\nSIGNAL: rule x\n"), "Done.");
        assert_eq!(
            without_proposal("keep\nSIGNAL: rule x\nmore"),
            "keep\nSIGNAL: rule x\nmore"
        );
        assert_eq!(proposed("SIGNAL: rule x\nmore text"), None);
        assert_eq!(proposed("SIGNAL: rule  "), None);
        assert_eq!(
            proposed("SIGNAL: rule Avoid *.tmp and **/target").as_deref(),
            Some("Avoid *.tmp and **/target")
        );
        assert_eq!(proposed("we could add a SIGNAL: rule later"), None);
    }

    #[test]
    fn the_cap_refuses_a_rule_and_the_prompt_keeps_whole_lines() {
        let (_t, ws) = ws();
        std::fs::create_dir_all(ws.dir()).unwrap();
        std::fs::write(
            ws.dir().join("prism.toml"),
            "[context]\nrules_max_chars = 20\n",
        )
        .unwrap();
        add(&ws, "0123456789").unwrap();
        let e = add(&ws, "0123456789").unwrap_err().to_string();
        assert!(e.contains("full") && e.contains("20"), "{e}");
        assert_eq!(sent("- aaaa\n- bbbb\n- cccc\n", 15), "- aaaa\n- bbbb\n");
        assert!(warning(&ws).is_none());
        std::fs::write(ws.memory_path(), "- aaaaaaaaaa\n- bbbbbbbbbb\n").unwrap();
        assert!(warning(&ws).unwrap().contains("left out"));
    }

    /// Rules added at once are all kept, and the lock that keeps them apart stays out of the
    /// project's own files (git sees nothing new in `.prism`).
    #[test]
    fn rules_added_at_once_are_all_kept_and_no_lock_file_shows() {
        let (_t, ws) = ws();
        std::fs::create_dir_all(ws.dir()).unwrap();
        let hs: Vec<_> = (0..8)
            .map(|i| {
                let ws = ws.clone();
                std::thread::spawn(move || add(&ws, &format!("rule {i}")).unwrap())
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(read(&ws).unwrap().lines().count(), 8);
        let top: Vec<String> = std::fs::read_dir(ws.dir())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !top.iter()
                .any(|n| n.ends_with(".lock") || n.ends_with(".tmp")),
            "{top:?}"
        );
    }
}
