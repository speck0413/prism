//! The build guard for dependencies: which files of a card's change are the project's
//! dependency manifests or lockfiles. A ticket says it adds a dependency in its `deps` field;
//! Prism never reads prose for this. The list of files is here and nowhere else.

use serde_json::Value;
use std::collections::BTreeMap;

/// Files whose every change counts.
const LOCKFILES: [&str; 6] = [
    "Cargo.lock",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "poetry.lock",
    "uv.lock",
];

/// Files that count only when a dependency table of theirs changes.
const MANIFESTS: [&str; 3] = ["Cargo.toml", "package.json", "pyproject.toml"];

fn name_of(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// A file Prism watches: a lockfile, a requirements file or a manifest.
pub fn is_watched(path: &str) -> bool {
    let n = name_of(path);
    LOCKFILES.contains(&n)
        || MANIFESTS.contains(&n)
        || (n.starts_with("requirements") && n.ends_with(".txt"))
}

/// Does the change of this file (its text before and after) change the project's dependencies?
/// A manifest counts only through its dependency tables: a new version number of the project
/// itself does not.
pub fn changes_dependencies(path: &str, before: &str, after: &str) -> bool {
    let n = name_of(path);
    if !MANIFESTS.contains(&n) {
        return is_watched(path) && before != after;
    }
    match (tables(n, before), tables(n, after)) {
        (Some(a), Some(b)) => a != b,
        // A manifest that does not parse cannot be shown unchanged.
        _ => before != after,
    }
}

/// Every table whose key names dependencies (`dependencies`, `dev-dependencies`,
/// `devDependencies`, `optional-dependencies`, ...), by its path in the file.
fn tables(name: &str, text: &str) -> Option<BTreeMap<String, Value>> {
    let v: Value = if name.ends_with(".toml") {
        serde_json::to_value(text.parse::<toml::Table>().ok()?).ok()?
    } else {
        serde_json::from_str(text).ok()?
    };
    let mut out = BTreeMap::new();
    collect(&v, "", &mut out);
    Some(out)
}

fn collect(v: &Value, at: &str, out: &mut BTreeMap<String, Value>) {
    if let Value::Object(m) = v {
        for (k, x) in m {
            let p = format!("{at}/{k}");
            if k.to_ascii_lowercase().contains("dependenc") {
                out.insert(p, x.clone());
            } else {
                collect(x, &p, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_watched_files_are_the_short_list() {
        for f in [
            "Cargo.lock",
            "app/package-lock.json",
            "pnpm-lock.yaml",
            "yarn.lock",
            "requirements.txt",
            "requirements-dev.txt",
            "poetry.lock",
            "uv.lock",
            "Cargo.toml",
            "package.json",
            "pyproject.toml",
        ] {
            assert!(is_watched(f), "{f}");
        }
        for f in ["src/main.rs", "README.md", "requirements.md", "setup.py"] {
            assert!(!is_watched(f), "{f}");
        }
    }

    #[test]
    fn a_manifest_counts_only_through_its_dependency_tables() {
        let a = "[package]\nname = \"x\"\nversion = \"0.1.0\"\n[dependencies]\nserde = \"1\"\n";
        let bumped = a.replace("0.1.0", "0.2.0");
        assert!(!changes_dependencies("Cargo.toml", a, &bumped));
        let added = format!("{a}anyhow = \"1\"\n");
        assert!(changes_dependencies("Cargo.toml", a, &added));
        let dev = format!("{a}[dev-dependencies]\ntempfile = \"3\"\n");
        assert!(changes_dependencies("Cargo.toml", a, &dev));
        let target = format!("{a}[target.'cfg(unix)'.dependencies]\nlibc = \"0.2\"\n");
        assert!(changes_dependencies("Cargo.toml", a, &target));
        let p = r#"{"name":"x","version":"1.0.0","dependencies":{"a":"1"}}"#;
        assert!(!changes_dependencies(
            "package.json",
            p,
            &p.replace("1.0.0", "1.1.0")
        ));
        assert!(changes_dependencies(
            "package.json",
            p,
            &p.replace("\"a\":\"1\"", "\"a\":\"1\",\"b\":\"2\"")
        ));
        let py = "[project]\nname = \"x\"\ndependencies = [\"requests\"]\n";
        assert!(changes_dependencies(
            "pyproject.toml",
            py,
            &py.replace("[\"requests\"]", "[\"requests\", \"rich\"]")
        ));
        assert!(!changes_dependencies(
            "pyproject.toml",
            py,
            &py.replace("\"x\"", "\"y\"")
        ));
    }

    #[test]
    fn a_lockfile_or_requirements_file_counts_when_it_changes_at_all() {
        assert!(changes_dependencies("Cargo.lock", "a", "b"));
        assert!(!changes_dependencies("Cargo.lock", "a", "a"));
        assert!(changes_dependencies("requirements.txt", "", "rich\n"));
    }

    #[test]
    fn a_manifest_that_does_not_parse_counts_when_it_changes() {
        assert!(changes_dependencies("package.json", "{", "{ "));
    }
}
