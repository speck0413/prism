//! The project's check and what kind it is. Not every project writes end-to-end tests: a Rust
//! crate has `cargo test`, a Python one `pytest`, an RTL design a sim target. Found from the files,
//! with no model: `harness init` saves it as `[check] cmd` and `kind`, and Check setup shows it.
//! The run agent's instruction follows the kind (`prompts/check-*.md`): a `run` check is run once
//! at the end; an `e2e` one asks for an end-to-end test. A request may say otherwise for itself
//! with a leading `/test:run "<cmd>"`, `/test:e2e`, `/test:none` or `/test:write`.

use std::path::Path;

/// What kind of check a project has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Run it once at the end; if it passes, stop.
    Run,
    /// The project checks with end-to-end tests: a change gets one.
    E2e,
}

impl Kind {
    pub fn parse(word: &str) -> Kind {
        match word.trim() {
            "e2e" => Kind::E2e,
            _ => Kind::Run,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Kind::Run => "run",
            Kind::E2e => "e2e",
        }
    }
}

/// A check found in the project's files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub cmd: String,
    pub kind: Kind,
    /// The file that says so, for the plain-words proposal.
    pub from: String,
}

/// The project's check from its files; `None` when nothing says (then the person is asked).
pub fn detect(root: &Path) -> Option<Found> {
    let has = |f: &str| root.join(f).exists();
    let found = |cmd: &str, kind, from: &str| {
        Some(Found {
            cmd: cmd.into(),
            kind,
            from: from.into(),
        })
    };
    let package = std::fs::read_to_string(root.join("package.json")).ok();
    if has("playwright.config.ts")
        || has("playwright.config.js")
        || package
            .as_deref()
            .is_some_and(|p| p.contains("@playwright/test"))
    {
        return found("npx playwright test", Kind::E2e, "the Playwright set-up");
    }
    if has("Cargo.toml") {
        return found("cargo test", Kind::Run, "Cargo.toml");
    }
    if let Some(p) = &package {
        let v: serde_json::Value = serde_json::from_str(p).unwrap_or_default();
        let t = v["scripts"]["test"].as_str().unwrap_or_default();
        if !t.is_empty() && !t.contains("no test specified") {
            return found("npm test", Kind::Run, "package.json");
        }
    }
    for f in ["pytest.ini", "conftest.py", "tox.ini"] {
        if has(f) {
            return found("pytest", Kind::Run, f);
        }
    }
    if std::fs::read_to_string(root.join("pyproject.toml")).is_ok_and(|t| t.contains("pytest")) {
        return found("pytest", Kind::Run, "pyproject.toml");
    }
    if has("go.mod") {
        return found("go test ./...", Kind::Run, "go.mod");
    }
    if let Ok(make) = std::fs::read_to_string(root.join("Makefile")) {
        let target = |t: &str| make.lines().any(|l| l.starts_with(&format!("{t}:")));
        for t in ["test", "check", "sim"] {
            if target(t) {
                return found(&format!("make {t}"), Kind::Run, "the Makefile");
            }
        }
    }
    None
}

/// What one request asks about checking (a leading `/test:...`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Override {
    /// The project's check and kind.
    #[default]
    Project,
    /// This command, run once at the end.
    Run(String),
    /// An end-to-end test for this request.
    E2e,
    /// No check for this request: the agent's word stands, and it says how it verified.
    None,
    /// New tests first, then the check.
    Write,
}

/// The override at the front of `request` and the words after it. `/test:run` takes the command
/// in double quotes (or the next word).
pub fn split_override(request: &str) -> (Override, String) {
    let t = request.trim_start();
    let Some(rest) = t.strip_prefix("/test:") else {
        return (Override::Project, request.to_string());
    };
    let (word, after) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let after = after.trim_start();
    match word {
        "e2e" => (Override::E2e, after.to_string()),
        "none" => (Override::None, after.to_string()),
        "write" => (Override::Write, after.to_string()),
        "run" => {
            if let Some(q) = after.strip_prefix('"') {
                if let Some((cmd, tail)) = q.split_once('"') {
                    return (
                        Override::Run(cmd.to_string()),
                        tail.trim_start().to_string(),
                    );
                }
            }
            let (cmd, tail) = after.split_once(char::is_whitespace).unwrap_or((after, ""));
            (
                Override::Run(cmd.to_string()),
                tail.trim_start().to_string(),
            )
        }
        _ => (Override::Project, request.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (f, text) in files {
            std::fs::write(d.path().join(f), text).unwrap();
        }
        d
    }

    #[test]
    fn the_check_is_found_from_the_projects_files() {
        type Case<'a> = (&'a [(&'a str, &'a str)], Option<(&'a str, Kind)>);
        let cases: &[Case] = &[
            (
                &[(
                    "package.json",
                    r#"{"devDependencies":{"@playwright/test":"1"}}"#,
                )],
                Some(("npx playwright test", Kind::E2e)),
            ),
            (
                &[("Cargo.toml", "[package]")],
                Some(("cargo test", Kind::Run)),
            ),
            (
                &[("package.json", r#"{"scripts":{"test":"vitest"}}"#)],
                Some(("npm test", Kind::Run)),
            ),
            (
                &[(
                    "package.json",
                    r#"{"scripts":{"test":"echo \"Error: no test specified\""}}"#,
                )],
                None,
            ),
            (&[("conftest.py", "")], Some(("pytest", Kind::Run))),
            (
                &[("pyproject.toml", "[tool.pytest.ini_options]")],
                Some(("pytest", Kind::Run)),
            ),
            (
                &[("go.mod", "module x")],
                Some(("go test ./...", Kind::Run)),
            ),
            (
                &[
                    ("Makefile", "sim:\n\tverilator --binary top.sv\n"),
                    ("top.sv", ""),
                ],
                Some(("make sim", Kind::Run)),
            ),
            (&[("top.sv", "module top; endmodule")], None),
            (&[], None),
        ];
        for (files, want) in cases {
            let d = dir(files);
            let got = detect(d.path()).map(|f| (f.cmd, f.kind));
            assert_eq!(got, want.map(|(c, k)| (c.to_string(), k)), "{files:?}");
        }
    }

    #[test]
    fn a_request_may_say_how_it_is_checked() {
        assert_eq!(
            split_override("/test:run \"make sim TOP=x\" fix the fifo"),
            (
                Override::Run("make sim TOP=x".into()),
                "fix the fifo".into()
            )
        );
        assert_eq!(
            split_override("/test:run pytest fix it"),
            (Override::Run("pytest".into()), "fix it".into())
        );
        assert_eq!(
            split_override("/test:none tidy"),
            (Override::None, "tidy".into())
        );
        assert_eq!(
            split_override("/test:e2e add login"),
            (Override::E2e, "add login".into())
        );
        assert_eq!(
            split_override("/test:write cover x"),
            (Override::Write, "cover x".into())
        );
        assert_eq!(
            split_override("fix /test:none later"),
            (Override::Project, "fix /test:none later".into())
        );
    }
}
