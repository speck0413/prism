//! Moving from the old name (Harness) to Prism: old environment variables, old folders.
//!
//! Everything here is a fallback for people who used the app before the rename. A new folder
//! always wins; an old one is moved only when the new one is missing, and never touched otherwise.

use std::path::Path;

/// For every `HARNESS_X` in the environment with no `PRISM_X` beside it, set `PRISM_X` to the
/// same value. Call once at the start of `main`, before any thread starts.
pub fn adopt_legacy_env() {
    let old: Vec<(String, std::ffi::OsString)> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v)))
        .filter(|(k, _)| k.starts_with("HARNESS_"))
        .collect();
    for (k, v) in old {
        let new = format!("PRISM_{}", &k["HARNESS_".len()..]);
        if std::env::var_os(&new).is_none() {
            std::env::set_var(new, v);
        }
    }
}

/// Move the old folder to the new place when the new one is missing and the old one exists.
/// Returns true when it moved. A failed move is logged and leaves the old folder where it was.
pub fn adopt_dir(old: &Path, new: &Path) -> bool {
    if new.exists() || !old.is_dir() {
        return false;
    }
    if let Some(parent) = new.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::fs::rename(old, new) {
        Ok(()) => {
            eprintln!(
                "prism: moved {} to {} (renamed from Harness)",
                old.display(),
                new.display()
            );
            true
        }
        Err(e) => {
            eprintln!(
                "prism: could not move {} to {}: {e}",
                old.display(),
                new.display()
            );
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_folder_moves_once_when_new_is_missing() {
        let t = tempfile::tempdir().unwrap();
        let (old, new) = (t.path().join("harness"), t.path().join("x/prism"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("a.txt"), "hi").unwrap();
        assert!(adopt_dir(&old, &new));
        assert_eq!(std::fs::read_to_string(new.join("a.txt")).unwrap(), "hi");
        assert!(!old.exists());
        assert!(!adopt_dir(&old, &new));
    }

    #[test]
    fn both_present_leaves_old_alone() {
        let t = tempfile::tempdir().unwrap();
        let (old, new) = (t.path().join("harness"), t.path().join("prism"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(old.join("a.txt"), "old").unwrap();
        assert!(!adopt_dir(&old, &new));
        assert!(old.join("a.txt").exists());
        assert!(!new.join("a.txt").exists());
    }

    #[test]
    fn neither_present_does_nothing() {
        let t = tempfile::tempdir().unwrap();
        assert!(!adopt_dir(&t.path().join("a"), &t.path().join("b")));
        assert!(!t.path().join("b").exists());
    }

    #[test]
    fn legacy_env_fills_only_missing_names() {
        std::env::set_var("HARNESS_COMPAT_T1", "old");
        std::env::set_var("HARNESS_COMPAT_T2", "old");
        std::env::set_var("PRISM_COMPAT_T2", "new");
        adopt_legacy_env();
        assert_eq!(std::env::var("PRISM_COMPAT_T1").unwrap(), "old");
        assert_eq!(std::env::var("PRISM_COMPAT_T2").unwrap(), "new");
    }
}
