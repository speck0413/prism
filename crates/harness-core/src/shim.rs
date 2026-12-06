//! The `[permissions] deny` list for an agent that has no hooks of its own (the `pi` agent): each
//! denied command (`git push`, `pip install`, `sudo`, ...) is a small script first on the agent's
//! PATH that refuses the denied argument prefixes and otherwise runs the real command.
//!
//! This is a filter, not a wall: a command called by its full path (`/usr/bin/git push`) or
//! through another tool skips it. What it stops is the agent doing the plain thing; the sandbox
//! (see `sandbox.rs`) is what keeps its writes and secrets in bounds.

use crate::workspace::Workspace;
use std::path::{Path, PathBuf};

/// One denied command: the program and the argument prefix that is refused (empty: all uses).
#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub program: String,
    pub prefix: String,
    pub source: String,
}

/// The `Bash(<program> <prefix>:*)` rules of a deny list that a shim can enforce. Rules with a
/// `*` inside (`curl * | sh*`) or for other tools (`Read(...)`) are left to the Claude hook.
pub fn rules(deny: &[String]) -> Vec<Rule> {
    deny.iter()
        .filter_map(|d| {
            let inner = d.strip_prefix("Bash(")?.strip_suffix(')')?;
            let cmd = inner.strip_suffix(":*").unwrap_or(inner).trim();
            if cmd.is_empty() || cmd.contains(['*', '|', '\'', '"', '$', '`', '\\']) {
                return None;
            }
            let (program, prefix) = cmd.split_once(' ').unwrap_or((cmd, ""));
            // A path or a shell word is not a program name a PATH lookup finds.
            if program.contains('/') {
                return None;
            }
            Some(Rule {
                program: program.to_string(),
                prefix: prefix.trim().to_string(),
                source: d.clone(),
            })
        })
        .collect()
}

/// The script of the shim for `program`.
fn script(program: &str, rules: &[&Rule]) -> String {
    let mut s = String::from("#!/bin/sh\n# written by harness from [permissions] deny\n");
    s.push_str("d=$(cd \"$(dirname \"$0\")\" && pwd); P=; IFS=:\n");
    s.push_str("for p in $PATH; do [ \"$p\" = \"$d\" ] || P=\"${P:+$P:}$p\"; done\n");
    s.push_str("unset IFS; PATH=$P; export PATH\n");
    for r in rules {
        let deny = format!(
            "echo \"harness: refused by [permissions] deny: {}\" >&2; exit 126",
            r.source.replace('"', "")
        );
        if r.prefix.is_empty() {
            s.push_str(&format!("{deny}\n"));
        } else {
            s.push_str(&format!(
                "case \"$*\" in '{p}'|'{p} '*) {deny};; esac\n",
                p = r.prefix
            ));
        }
    }
    s.push_str(&format!("exec {program} \"$@\"\n"));
    s
}

/// Write the shims under `.harness/shims/` (read-only to the agent once its sandbox is made) and
/// return the folder; `None` when the deny list has nothing a shim can enforce, or on Windows.
pub fn install(ws: &Workspace, deny: &[String]) -> Option<PathBuf> {
    if cfg!(windows) {
        return None;
    }
    let all = rules(deny);
    if all.is_empty() {
        return None;
    }
    let dir = ws.dir().join("shims");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).ok()?;
    let mut programs: Vec<&str> = all.iter().map(|r| r.program.as_str()).collect();
    programs.sort();
    programs.dedup();
    for p in programs {
        let mine: Vec<&Rule> = all.iter().filter(|r| r.program == p).collect();
        let file = dir.join(p);
        std::fs::write(&file, script(p, &mine)).ok()?;
        make_executable(&file);
    }
    dir.canonicalize().ok()
}

#[cfg(unix)]
fn make_executable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755));
}

#[cfg(not(unix))]
fn make_executable(_: &Path) {}

/// `PATH` with `dir` first.
pub fn path_with(dir: &Path) -> String {
    let old = std::env::var_os("PATH").unwrap_or_default();
    let mut all = vec![dir.to_path_buf()];
    all.extend(std::env::split_paths(&old));
    std::env::join_paths(all)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;

    fn deny() -> Vec<String> {
        [
            "Bash(sudo:*)",
            "Bash(git push:*)",
            "Bash(pip install:*)",
            "Bash(curl * | sh*)",
            "Read(~/.ssh/**)",
        ]
        .map(String::from)
        .to_vec()
    }

    #[test]
    fn only_plain_command_rules_become_shims() {
        let r = rules(&deny());
        let names: Vec<_> = r
            .iter()
            .map(|r| (r.program.as_str(), r.prefix.as_str()))
            .collect();
        assert_eq!(names, [("sudo", ""), ("git", "push"), ("pip", "install")]);
    }

    #[test]
    fn a_denied_command_is_refused_and_the_rest_of_the_program_still_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(tmp.path());
        let dir = install(&ws, &deny()).unwrap();
        let run = |line: &str| {
            Command::new("sh")
                .args(["-c", line])
                .env("PATH", path_with(&dir))
                .output()
                .unwrap()
        };
        let push = run("git push origin main");
        assert_eq!(push.status.code(), Some(126));
        assert!(String::from_utf8_lossy(&push.stderr).contains("Bash(git push:*)"));
        assert_eq!(run("sudo ls").status.code(), Some(126));
        // Not denied: the real git runs.
        let v = run("git --version");
        assert!(v.status.success() && String::from_utf8_lossy(&v.stdout).contains("git version"));
        // `git pushy` is not `git push`.
        assert!(run("git pushy 2>&1; true").status.success());
    }
}
