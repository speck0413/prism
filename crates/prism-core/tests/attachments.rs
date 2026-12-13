use prism_core::{
    attachments::{claim, for_backend, stage},
    modes,
    workspace::Workspace,
};
use std::io::Write;

fn workspace() -> (tempfile::TempDir, Workspace) {
    let t = tempfile::tempdir().unwrap();
    let ws = Workspace::at(t.path());
    std::fs::create_dir(ws.dir()).unwrap();
    (t, ws)
}
fn archive(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in parts {
        z.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(data.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}
fn send(ws: &Workspace, name: &str, data: &[u8]) -> (String, String) {
    let f = stage(ws, name, data).unwrap();
    let p = claim(ws, "chat1", &f).unwrap();
    assert_eq!(claim(ws, "chat1", &f).unwrap(), p);
    assert!(claim(ws, "chat2", &f).is_err());
    assert!(claim(ws, "chat2", &p).is_err());
    assert_eq!(std::fs::read(ws.root.join(&p)).unwrap(), data);
    let m = modes::with_attachments(Some(ws), std::slice::from_ref(&p), "ask");
    (p, m)
}
#[test]
fn office_files_keep_original_and_have_a_readable_copy() {
    let (_t, ws) = workspace();
    let doc = archive(&[(
        "word/document.xml",
        r#"<doc><p><pStyle val="Heading2"/><t>Spec</t></p><p><numPr/><t>First</t><blip embed="rId2"/></p><tbl><tr><tc><p><t>Cell</t></p></tc></tr></tbl></doc>"#,
    )]);
    let (p, m) = send(&ws, "a.docx", &doc);
    let copy = format!("{p}.md");
    for claude in [true, false] {
        let a = for_backend(&ws, &m, claude);
        assert!(a.contains(&copy) && !a.contains("First"), "{a}");
    }
    let file = ws.root.join(copy);
    let md = std::fs::read_to_string(&file).unwrap();
    for s in ["## Spec", "- First", "rId2", "| Cell |", "| --- |"] {
        assert!(md.contains(s), "{md}");
    }
    std::fs::remove_file(file).unwrap();
    assert!(for_backend(&ws, &m, false).contains("cannot read"));
    let (p, _) = send(
        &ws,
        "deck.pptx",
        &archive(&[
            ("ppt/slides/slide1.xml", "<sp><p><t>Intro</t></p></sp>"),
            ("ppt/notesSlides/notesSlide1.xml", "<p><t>Speaker</t></p>"),
        ]),
    );
    let md = std::fs::read_to_string(ws.root.join(format!("{p}.md"))).unwrap();
    assert!(md.contains("Intro") && md.contains("Speaker"));
}
#[test]
fn large_sheets_have_short_previews_and_complete_rows() {
    let (_t, ws) = workspace();
    let (p, m) = send(
        &ws,
        "a.csv",
        format!("a,b\n{}last,\"a,b\"\n", "1,2\n".repeat(500)).as_bytes(),
    );
    let read =
        |suffix: &str| std::fs::read_to_string(ws.root.join(format!("{p}{suffix}"))).unwrap();
    assert!(!read(".md").contains("last") && read(".md").contains("rows.md"));
    assert!(read(".rows.md").contains("| last | a,b |"));
    assert!(for_backend(&ws, &m, false).contains(".md"));
    let (p, _) = send(
        &ws,
        "book.xlsx",
        &archive(&[
            ("xl/workbook.xml", r#"<book><sheet name="Parts"/></book>"#),
            ("xl/sharedStrings.xml", "<sst><si><t>Switch</t></si></sst>"),
            (
                "xl/worksheets/sheet1.xml",
                r#"<data><row><c t="s"><v>0</v></c><c r="C1"><v>3</v></c></row></data>"#,
            ),
        ]),
    );
    let md = std::fs::read_to_string(ws.root.join(format!("{p}.md"))).unwrap();
    assert!(
        md.contains("Parts") && md.contains("| Switch |  | 3 |"),
        "{md}"
    );
}
#[test]
fn pdf_ranges_and_page_markers() {
    use lopdf::{dictionary, Document, Object};
    let (_t, ws) = workspace();
    let mut d = Document::with_version("1.5");
    let pages = d.new_object_id();
    let kids: Vec<Object> = (0..300)
        .map(|_| {
            d.add_object(dictionary! {"Type"=>"Page","Parent"=>pages})
                .into()
        })
        .collect();
    d.objects.insert(
        pages,
        dictionary! {"Type"=>"Pages","Kids"=>kids,"Count"=>300}.into(),
    );
    let root = d.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
    d.trailer.set("Root", root);
    let mut bytes = vec![];
    d.save_to(&mut bytes).unwrap();
    let (p, m) = send(&ws, "large.pdf", &bytes);
    let a = for_backend(&ws, &m, true);
    assert!(
        a.contains("300 pages")
            && a.contains("short page ranges")
            && a.contains(&format!("{p}.md"))
            && a.contains("only for figures")
            && a.contains("no extractable text")
            && a.contains("at most 10 pages")
            && a.len() < 500,
        "{a}"
    );
    assert!(for_backend(&ws, &m, false).contains(".pdf.md"));
    assert!(for_backend(&ws, &m, false).contains("300 pages"));
    let md = std::fs::read_to_string(ws.root.join(format!("{p}.md"))).unwrap();
    assert!(md.contains("Page 300") && md.contains("no extractable text"));
}
#[test]
fn pictures_and_source() {
    let (_t, ws) = workspace();
    let (_, m) = send(&ws, "shot.png", b"image");
    assert!(for_backend(&ws, &m, false).contains("cannot see"));
    assert!(for_backend(&ws, &m, true).contains("Read"));
    let (_, m) = send(&ws, "lib.rs", b"secret contents");
    for c in [true, false] {
        let a = for_backend(&ws, &m, c);
        assert!(
            a.contains("15 bytes") && a.contains("limit") && !a.contains("secret contents"),
            "{a}"
        );
    }
    assert!(stage(&ws, "bad.exe", b"\0").is_err());
    assert!(stage(&ws, "big.txt", &vec![1; 21 * 1024 * 1024]).is_err());
}
#[test]
fn a_text_page_is_available_without_vision() {
    let (_t, ws) = workspace();
    let (p, m) = send(
        &ws,
        "sheet.pdf",
        include_bytes!("fixtures/attachments/sheet.pdf"),
    );
    let text = std::fs::read_to_string(ws.root.join(format!("{p}.md"))).unwrap();
    assert!(text.contains("Datasheet"), "{text}");
    assert!(for_backend(&ws, &m, true).contains("1 page."));
    assert!(for_backend(&ws, &m, true).contains("sheet.pdf.md"));
    std::fs::remove_file(ws.root.join(format!("{p}.md"))).unwrap();
    assert!(for_backend(&ws, &m, true).contains("cannot read"));
    assert!(!for_backend(&ws, &m, true).contains("Datasheet"));
}

#[test]
fn only_the_people_words_name_the_chat_and_deleting_it_removes_the_original_and_copy() {
    use prism_core::{config::TopicsConfig, topic_edit::Editor, topics::Topics};
    let (_t, ws) = workspace();
    let cfg = TopicsConfig::default();
    let mut t = Topics::open(&ws, &cfg, "claude", None).unwrap();
    let f = stage(&ws, "notes.csv", b"a,b").unwrap();
    let p = claim(&ws, &t.index.chat, &f).unwrap();
    t.message_here(&modes::with_attachments(
        Some(&ws),
        std::slice::from_ref(&p),
        "Compare parts",
    ));
    assert_eq!(t.index.name, "Compare parts");
    Editor::new(&ws, &cfg).delete_chat(&t.index.chat).unwrap();
    assert!(!ws.root.join(&p).exists() && !ws.root.join(format!("{p}.md")).exists());
}

#[test]
fn slide_order_and_image_references_follow_office_relationships() {
    let (_t, ws) = workspace();
    let deck = archive(&[
        (
            "ppt/presentation.xml",
            r#"<presentation xmlns:r="r"><sldId id="2" r:id="b"/><sldId id="1" r:id="a"/></presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<rels><Relationship Id="a" Target="slides/slide1.xml"/><Relationship Id="b" Target="slides/slide2.xml"/></rels>"#,
        ),
        ("ppt/slides/slide1.xml", "<p><t>Last</t></p>"),
        (
            "ppt/slides/slide2.xml",
            r#"<sp><p><t>Intro</t></p><blip embed="pic"/></sp>"#,
        ),
        (
            "ppt/slides/_rels/slide2.xml.rels",
            r#"<rels><Relationship Id="pic" Target="../media/diagram.png"/></rels>"#,
        ),
    ]);
    let (p, _) = send(&ws, "ordered.pptx", &deck);
    let text = std::fs::read_to_string(ws.root.join(format!("{p}.md"))).unwrap();
    assert!(
        text.starts_with("# Intro") && text.contains("diagram.png"),
        "{text}"
    );
}

#[test]
fn removing_a_chip_can_discard_only_a_staged_upload() {
    use prism_core::attachments::discard;
    let (_t, ws) = workspace();
    let f = stage(&ws, "draft.csv", b"a,b").unwrap();
    let path = ws.root.join(&f);
    assert!(path.exists());
    discard(&ws, &f).unwrap();
    assert!(!path.parent().unwrap().exists());
    let f = stage(&ws, "keep.txt", b"x").unwrap();
    let p = claim(&ws, "chat", &f).unwrap();
    assert!(discard(&ws, &p).is_err());
    assert!(discard(&ws, ".prism/uploads/../prism.toml").is_err());
    assert!(ws.root.join(p).exists());
}

#[test]
fn older_uploads_without_sidecars_do_not_claim_to_be_readable() {
    let (_t, ws) = workspace();
    let path = ".prism/uploads/2026-01-01/info.docx";
    let file = ws.root.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, "original").unwrap();
    let m = modes::with_attachments(Some(&ws), &[path.into()], "summarise");
    assert!(for_backend(&ws, &m, false).contains("cannot read"));
}

#[test]
fn source_opens_as_text_and_upload_links_cannot_expose_chat_files() {
    use prism_core::viewer::content_type;
    let (_t, ws) = workspace();
    let (p, _) = send(&ws, "main.rs", b"fn main(){}");
    assert_eq!(content_type(&p), "text/plain; charset=utf-8");
    #[cfg(unix)]
    {
        let secret = ws.dir().join("chats/chat1/index.json");
        std::fs::write(&secret, "private").unwrap();
        let link = format!("{p}.txt");
        std::os::unix::fs::symlink(secret, ws.root.join(&link)).unwrap();
        assert!(prism_core::viewer::confined(&ws.root, &link).is_none());
    }
}

#[test]
fn saved_uploads_have_unique_numbers_and_old_paths_still_replay() {
    use prism_core::attachments::stored;
    let (_t, ws) = workspace();
    let draft = stage(&ws, "notes.txt", b"older").unwrap();
    let old = draft.replace(".prism/uploads/", ".prism/chats/chat1/uploads/");
    let legacy = ws.root.join(&old);
    std::fs::create_dir_all(legacy.parent().unwrap().parent().unwrap()).unwrap();
    std::fs::rename(
        ws.root.join(&draft).parent().unwrap(),
        legacy.parent().unwrap(),
    )
    .unwrap();
    assert!(stored(&old));
    assert_eq!(claim(&ws, "chat1", &draft).unwrap(), old);
    assert_eq!(claim(&ws, "chat1", &old).unwrap(), old);

    let (first, _) = send(&ws, "notes.txt", b"first");
    let (second, _) = send(&ws, "notes.txt", b"second");
    assert_eq!(first, ".prism/chats/chat1/uploads/1/notes.txt");
    assert_eq!(second, ".prism/chats/chat1/uploads/2/notes.txt");
    assert_eq!(claim(&ws, "chat1", &first).unwrap(), first);
    assert_eq!(std::fs::read(ws.root.join(first)).unwrap(), b"first");
    assert!(!stored(".prism/chats/chat1/uploads/../notes.txt"));
}
