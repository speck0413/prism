//! The words of the UI check's findings, byte for byte (`GOLDEN_UPDATE=1` rewrites the file).

use harness_core::uicheck;
use std::path::Path;

#[test]
fn ui_check_findings_are_unchanged() {
    let css = "a { color: #abc; background: rgb(1,2,3); border-color: red; font-size: 11px; font: 9px serif; }\n\
               b { font-size: small; outline: none; text-transform: uppercase; }\n\
               @import url(https://x.test/a.css);\n";
    let js = "el.style.color = 'red';\nconst s = { color: 'blue' };\nconst x = <div style=\"color: red\">tdd-red</div>;\nel.setAttribute('style', 'a');\nel.style.setProperty('color', 'x');\nconst q = <div style={{ color: '#fff' }}>hi</div>;\nconst label = \"Waiting for tdd-red to finish\";\nconst t = <b>changes_needed here</b>;\n";
    let html = "<html><head><meta name=\"viewport\" content=\"maximum-scale=1, user-scalable=no\"></head><body style=\"color: red\">Waiting_for_you</body></html>\n";
    let nohead = "<html><head></head></html>\n";
    let mut out = String::new();
    for (name, text) in [
        ("a.css", css),
        ("a.js", js),
        ("a.html", html),
        ("b.html", nohead),
    ] {
        for h in uicheck::scan(text, name, false, 12.0) {
            out.push_str(&format!("{name}:{}: [{}] {}\n", h.line, h.rule, h.what));
        }
    }
    let tmp = std::env::temp_dir().join(format!("uic-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(tmp.join("x.css"), "a { color: red }\n").unwrap();
    let report = uicheck::run(
        &tmp,
        &uicheck::Options {
            paths: vec!["x.css".into(), "gone.css".into()],
            theme: None,
            floor: 12.0,
        },
    )
    .unwrap();
    out.push_str(&report.lines.join("\n"));
    let _ = std::fs::remove_dir_all(&tmp);
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/ui-check.txt");
    if std::env::var_os("GOLDEN_UPDATE").is_some() {
        std::fs::write(&path, &out).unwrap();
        return;
    }
    assert_eq!(
        out,
        std::fs::read_to_string(&path)
            .unwrap()
            .replace("\r\n", "\n")
    );
}
