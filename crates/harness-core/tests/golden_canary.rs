//! The canary's protocol texts, byte for byte. Captured before they moved into templates;
//! `GOLDEN_UPDATE=1 cargo test` rewrites the file.

use harness_core::canary as cn;
use std::path::Path;

fn golden(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{name}.txt"));
    if std::env::var_os("GOLDEN_UPDATE").is_some() {
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path)
        .expect("golden missing; run with GOLDEN_UPDATE=1")
        .replace("\r\n", "\n");
    assert_eq!(actual, want, "golden {name} changed");
}

#[test]
fn canary_texts_are_unchanged() {
    let corpus: Vec<char> = (0..4000)
        .map(|i| if i % 50 == 49 { '\n' } else { 'x' })
        .collect();
    let p = cn::Protocol::builtin();
    let mut out = String::new();
    let mut section = |name: &str, text: String| {
        out.push_str(&format!("=== {name} ===\n{text}\n"));
    };
    section("system", p.system_prompt());
    section("intro", p.intro("zorvanik"));
    section("question", p.question());
    section("filler", p.filler("CHUNK"));
    section("hard intro", p.hard_intro("zorvanik"));
    section("rules", p.rules_message());
    section("read task", p.read_task(&[1, 2, 3], false));
    section("read task probe", p.read_task(&[4], true));
    for i in [0usize, 2, 5, 8, 11] {
        section(&format!("file {i}"), p.file_text(&corpus, i, 600));
    }
    section("hard system", cn::hard_system_prompt(Path::new("/w")));
    golden("canary", &out);
}
