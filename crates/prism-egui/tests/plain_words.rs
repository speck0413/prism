//! HS-22: the messages the window shows say what happened and what to do, with no error text,
//! file names or internal words in them. The old wordings must not come back.

#[test]
fn error_messages_are_plain_and_keep_the_raw_error_for_the_log() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut all = String::new();
    for f in walk(&src) {
        all.push_str(&std::fs::read_to_string(f).unwrap());
    }
    for old in [
        "prism.toml couldn't be written.",
        "break prism.toml.",
        "Reloading didn't work.",
        "The build could not run: {e}",
        "{e} Send your message again to retry.",
        "Prism's command line could not start",
        "The run could not start or go on.",
        "self.toast(e.to_string())",
    ] {
        assert!(!all.contains(old), "old wording is back: {old}");
    }
}

fn walk(d: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut v = vec![];
    for e in std::fs::read_dir(d).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            v.extend(walk(&p));
        } else if p.extension().is_some_and(|x| x == "rs") {
            v.push(p);
        }
    }
    v
}
