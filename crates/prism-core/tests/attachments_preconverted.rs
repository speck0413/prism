//! `$PRISM_ATTACH_PRECONVERTED` sets process-wide state, so it has a test binary of its own.
use prism_core::{
    attachments::{claim, for_backend, library, stage},
    modes,
    workspace::Workspace,
};

#[test]
fn a_conversion_made_elsewhere_goes_through_the_same_path() {
    let t = tempfile::tempdir().unwrap();
    let ws = Workspace::at(t.path());
    std::fs::create_dir(ws.dir()).unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(
        outside.path().join("sheet.pdf.md"),
        "# Sheet\n\nThe reset threshold is 2.63 V.\n",
    )
    .unwrap();
    std::env::set_var(library::PRECONVERTED_ENV, outside.path());
    // Not a PDF at all: only the conversion made elsewhere is read.
    let draft = stage(&ws, "sheet.pdf", b"%PDF-1.4 placeholder").unwrap();
    let p = claim(&ws, "chat1", &draft).unwrap();
    let m = modes::with_attachments(Some(&ws), std::slice::from_ref(&p), "ask");
    assert!(for_backend(&ws, &m, false).contains("document 1"));
    let lib = ws.dir().join("chats/chat1/library.docs");
    let find = library::Find {
        doc: None,
        pages: None,
        kind: None,
        limit: 1,
    };
    let hits = library::search(&lib, "reset threshold", &find).unwrap();
    assert!(
        hits.contains("doc 1 sheet.pdf.md") && hits.contains("2.63 V"),
        "{hits}"
    );

    std::fs::write(
        ws.dir().join("prism.toml"),
        "[attachments]\nmode = \"markdown\"\n",
    )
    .unwrap();
    let (p, _) = (
        claim(
            &ws,
            "chat2",
            &stage(&ws, "sheet.pdf", b"%PDF-1.4 x").unwrap(),
        )
        .unwrap(),
        (),
    );
    let m = modes::with_attachments(Some(&ws), std::slice::from_ref(&p), "ask");
    assert!(for_backend(&ws, &m, false).contains(&format!("{p}.md")));
    let md = std::fs::read_to_string(ws.root.join(format!("{p}.md"))).unwrap();
    assert!(md.contains("2.63 V"));
}
