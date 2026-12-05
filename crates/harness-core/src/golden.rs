//! Golden files for tests: the exact text a prompt had before it moved into a template.
//! `GOLDEN_UPDATE=1 cargo test` rewrites them; a diff in review is a changed prompt.

pub fn check(name: &str, actual: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{name}.txt"));
    if std::env::var_os("GOLDEN_UPDATE").is_some() {
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("no golden {name}; run once with GOLDEN_UPDATE=1"));
    assert_eq!(actual, want, "golden {name} changed");
}
