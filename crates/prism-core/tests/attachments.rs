use prism_core::{
    attachments::{self, claim, for_backend, library, stage, Status},
    modes,
    workspace::Workspace,
};
use std::io::Write;
use std::time::{Duration, Instant};

fn workspace() -> (tempfile::TempDir, Workspace) {
    let t = tempfile::tempdir().unwrap();
    let ws = Workspace::at(t.path());
    std::fs::create_dir(ws.dir()).unwrap();
    (t, ws)
}
fn with_mode(mode: &str) -> (tempfile::TempDir, Workspace) {
    let (t, ws) = workspace();
    std::fs::write(
        ws.dir().join("prism.toml"),
        format!("[attachments]\nmode = \"{mode}\"\n"),
    )
    .unwrap();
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
/// A text PDF of `pages` pages; `special` puts its words on one page.
fn pdf(pages: usize, special: (usize, &str)) -> Vec<u8> {
    use lopdf::{dictionary, Document, Object, Stream};
    let mut d = Document::with_version("1.5");
    let tree = d.new_object_id();
    let font = d.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let resources = d.add_object(dictionary! {"Font" => dictionary! {"F1" => font}});
    let kids: Vec<Object> = (1..=pages)
        .map(|n| {
            let words = if n == special.0 {
                special.1.to_string()
            } else {
                format!("Section {n} describes the board.")
            };
            // "<scan>" stands for a page with no text layer, as a scan has without OCR.
            let content = if words == "<scan>" {
                String::new()
            } else {
                format!("BT /F1 12 Tf 72 720 Td (Page {n} {words}) Tj ET")
            };
            let c = d.add_object(Stream::new(dictionary! {}, content.into_bytes()));
            d.add_object(dictionary! {
                "Type" => "Page", "Parent" => tree, "Contents" => c,
                "Resources" => resources, "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            })
            .into()
        })
        .collect();
    d.objects.insert(
        tree,
        dictionary! {"Type" => "Pages", "Kids" => kids, "Count" => pages as i64}.into(),
    );
    let root = d.add_object(dictionary! {"Type" => "Catalog", "Pages" => tree});
    d.trailer.set("Root", root);
    let mut bytes = vec![];
    d.save_to(&mut bytes).unwrap();
    bytes
}
fn wait_ready(ws: &Workspace, draft: &str) -> Status {
    let end = Instant::now() + Duration::from_secs(300);
    loop {
        match attachments::status(ws, draft) {
            Some(Status::Converting { .. }) if Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(5))
            }
            Some(s) => return s,
            None => panic!("no conversion for {draft}"),
        }
    }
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
fn chat_library(ws: &Workspace) -> std::path::PathBuf {
    ws.dir().join("chats/chat1/library.docs")
}
fn all() -> library::Find<'static> {
    library::Find {
        doc: None,
        pages: None,
        kind: None,
        limit: 1,
    }
}

#[test]
fn a_large_pdf_uploads_at_once_converts_in_the_background_and_is_found_by_page() {
    let (_t, ws) = workspace();
    let bytes = pdf(300, (140, "Quiescent current 35 uA typical."));
    let started = Instant::now();
    let draft = stage(&ws, "big.pdf", &bytes).unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    let mut seen = vec![];
    let end = Instant::now() + Duration::from_secs(300);
    while let Some(Status::Converting { done, total }) = attachments::status(&ws, &draft) {
        seen.push((done, total));
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(2));
    }
    // Whatever the poll saw while it converted, the count was the real one from the start and
    // never past the end. (Whether it caught a half-way count depends on how fast the machine is,
    // so that is not asserted.)
    assert!(
        seen.iter().all(|&(d, t)| t == 300 && d <= 300)
            && seen.windows(2).all(|w| w[0].0 <= w[1].0),
        "{:?}",
        &seen[..seen.len().min(5)]
    );
    let words = |done, total| attachments::status_words(&Status::Converting { done, total });
    assert_eq!(words(0, 8), "Converting… page 1 of 8");
    assert_eq!(words(140, 1371), "Converting… page 141 of 1,371");
    assert_eq!(words(8, 8), "Converting… page 8 of 8");
    assert_eq!(
        attachments::status(&ws, &draft),
        Some(Status::Ready {
            note: String::new()
        })
    );
    let p = claim(&ws, "chat1", &draft).unwrap();
    let m = modes::with_attachments(Some(&ws), std::slice::from_ref(&p), "ask");
    let lib = chat_library(&ws);
    for claude in [true, false] {
        let a = for_backend(&ws, &m, claude);
        assert!(
            a.contains("document 1 (300 pages)")
                && a.contains("prism docs search")
                && a.contains("-l .prism/chats/chat1/library.docs")
                && a.len() < 900,
            "{a}"
        );
    }
    // The draft's own library became the chat's: nothing converted twice, nothing left behind.
    assert!(lib.is_file() && !ws.root.join(&p).with_file_name("library.docs").exists());
    let hits = library::search(&lib, "quiescent current 35 uA", &all()).unwrap();
    assert!(hits.starts_with("p140  doc 1 big.pdf"), "{hits}");
    let page = library::read(&lib, "big.pdf", library::Part::Page(140), 4096).unwrap();
    assert!(
        page.starts_with("p140  doc 1") && page.contains("35 uA"),
        "{page}"
    );
    let raw = library::raw(&lib, "1").unwrap();
    assert_eq!(std::fs::read(&raw).unwrap(), bytes);
    assert!(std::fs::metadata(&raw).unwrap().permissions().readonly());
    std::fs::remove_dir_all(raw.parent().unwrap()).ok();
}

#[test]
fn scanned_pages_say_when_the_ocr_models_are_missing() {
    if std::env::var_os("DOCMILL_MODELS").is_some() {
        return; // the models are present; nothing is missing
    }
    // An empty model cache, not this computer's.
    let cache = tempfile::tempdir().unwrap();
    std::env::set_var("PRISM_MODELS_CACHE", cache.path());
    let (_t, ws) = workspace();
    let f = stage(&ws, "scan.pdf", &pdf(2, (2, "<scan>"))).unwrap();
    assert_eq!(
        wait_ready(&ws, &f),
        Status::Ready {
            note: "scanned pages could not be read: OCR models missing. Settings › Document models can download them.".into()
        }
    );
    let f = stage(&ws, "text.pdf", &pdf(2, (0, ""))).unwrap();
    assert_eq!(
        wait_ready(&ws, &f),
        Status::Ready {
            note: String::new()
        }
    );
}

#[test]
fn removing_a_converting_attachment_cancels_it() {
    let (_t, ws) = workspace();
    let draft = stage(&ws, "big.pdf", &pdf(400, (1, "x"))).unwrap();
    assert!(matches!(
        attachments::status(&ws, &draft),
        Some(Status::Converting { .. })
    ));
    let started = Instant::now();
    attachments::discard(&ws, &draft).unwrap();
    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(!ws.root.join(&draft).exists());
    assert_eq!(attachments::status(&ws, &draft), None);

    // Stop: the chip turns red with the plain reason, the original stays.
    let draft = stage(&ws, "big.pdf", &pdf(400, (1, "x"))).unwrap();
    attachments::cancel(&ws, &draft);
    assert_eq!(
        wait_ready(&ws, &draft),
        Status::Failed {
            reason: "Conversion stopped.".into()
        }
    );
    assert!(ws.root.join(&draft).is_file());
}

#[test]
fn office_files_tables_and_web_pages_share_the_chat_library() {
    let (_t, ws) = workspace();
    let doc = archive(&[(
        "word/document.xml",
        "<document><body><p><pStyle val='Heading1'/><r><t>Supply</t></r></p><tbl><tr><tc><p><r><t>Rail</t></r></p></tc><tc><p><r><t>Volts</t></r></p></tc></tr><tr><tc><p><r><t>VDDIO</t></r></p></tc><tc><p><r><t>1.8 V</t></r></p></tc></tr></tbl></body></document>",
    )]);
    let deck = archive(&[
        (
            "ppt/presentation.xml",
            "<presentation xmlns:r='rel'><sldId id='5' r:id='x'/><sldId id='6' r:id='y'/></presentation>",
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            "<R><Relationship Id='x' Target='slides/slide1.xml'/><Relationship Id='y' Target='slides/slide2.xml'/></R>",
        ),
        ("ppt/slides/slide1.xml", "<sld><sp><p><r><t>Intro</t></r></p></sp></sld>"),
        ("ppt/slides/slide2.xml", "<sld><sp><p><r><t>Roadmap milestone</t></r></p></sp></sld>"),
    ]);
    let book = archive(&[
        ("xl/workbook.xml", "<workbook><sheet name='Parts' id='x'/></workbook>"),
        (
            "xl/_rels/workbook.xml.rels",
            "<R><Relationship Id='x' Target='/xl/worksheets/s.xml'/></R>",
        ),
        (
            "xl/worksheets/s.xml",
            "<worksheet><row><c r='A1' t='inlineStr'><is><t>Part</t></is></c><c r='B1' t='inlineStr'><is><t>Stock</t></is></c></row><row><c r='A2' t='inlineStr'><is><t>Resistor</t></is></c><c r='B2'><v>42</v></c></row></worksheet>",
        ),
    ]);
    let files: [(&str, &[u8]); 5] = [
        ("spec.docx", &doc),
        ("deck.pptx", &deck),
        ("parts.xlsx", &book),
        (
            "pins.csv",
            "Signal,Standby current\nSENSE_EN,35µA\n".as_bytes(),
        ),
        (
            "page.html",
            b"<h1>Ports</h1><p>Port A0 reads analog input.</p>",
        ),
    ];
    for (name, data) in files {
        let (_, m) = send(&ws, name, data);
        let a = for_backend(&ws, &m, false);
        assert!(a.contains("in this chat's document library"), "{a}");
    }
    let lib = chat_library(&ws);
    let list = library::list(&lib).unwrap();
    for name in [
        "1  spec.docx",
        "2  deck.pptx  2 pages",
        "3  parts.xlsx",
        "4  pins.csv",
        "5  page.html",
    ] {
        assert!(list.contains(name), "{list}");
    }
    let find = |q: &str| library::search(&lib, q, &all()).unwrap();
    assert!(find("VDDIO volts").contains("doc 1 spec.docx"));
    assert!(
        find("roadmap milestone").starts_with("p2  doc 2"),
        "{}",
        find("roadmap")
    );
    assert!(find("resistor stock").contains("doc 3 parts.xlsx"));
    assert!(find("35 uA").contains("doc 4 pins.csv"));
    assert!(find("analog input").contains("doc 5 page.html"));
    let table = library::read(&lib, "1", library::Part::Table("0"), 4096).unwrap();
    assert!(table.contains("| VDDIO | 1.8 V |"), "{table}");
}

#[test]
fn a_file_docmill_cannot_read_fails_in_plain_words_and_the_original_stays() {
    let (_t, ws) = workspace();
    let draft = stage(&ws, "broken.pdf", b"%PDF-1.4 not really").unwrap();
    let Status::Failed { reason } = wait_ready(&ws, &draft) else {
        panic!("converted a broken file")
    };
    assert_eq!(reason, attachments::words("attach_invalid"));
    let p = claim(&ws, "chat1", &draft).unwrap();
    assert!(ws.root.join(&p).is_file());
    let m = modes::with_attachments(Some(&ws), std::slice::from_ref(&p), "ask");
    let a = for_backend(&ws, &m, true);
    assert!(
        a.contains("could not be converted") && a.contains("Read the PDF itself"),
        "{a}"
    );
    assert!(for_backend(&ws, &m, false).contains("cannot read"));
}

#[test]
fn a_second_upload_is_copied_from_its_draft_not_converted_again() {
    let (_t, ws) = workspace();
    let a = "Signal,Current\nADC_EN,120µA\n".as_bytes();
    let b = "Rail,Volts\nVDDIO,1.8 V\n".as_bytes();
    let mut paths = vec![];
    for (name, data) in [("a.csv", a), ("b.csv", b)] {
        let f = stage(&ws, name, data).unwrap();
        assert!(matches!(wait_ready(&ws, &f), Status::Ready { .. }));
        let (p, m) = {
            let p = claim(&ws, "chat1", &f).unwrap();
            let m = modes::with_attachments(Some(&ws), std::slice::from_ref(&p), "ask");
            (p, m)
        };
        assert!(for_backend(&ws, &m, false).contains("document library"));
        paths.push(p);
    }
    let lib = chat_library(&ws);
    assert_eq!(
        library::conversions_into(&lib),
        0,
        "converted a second time"
    );
    let list = library::list(&lib).unwrap();
    assert!(
        list.contains("1  a.csv") && list.contains("2  b.csv"),
        "{list}"
    );
    assert!(library::search(&lib, "VDDIO volts", &all())
        .unwrap()
        .contains("doc 2 b.csv"));
    assert_eq!(std::fs::read(library::raw(&lib, "2").unwrap()).unwrap(), b);
}

#[test]
fn older_chats_add_their_uploads_to_the_library_when_needed() {
    let (_t, ws) = workspace();
    let path = ".prism/chats/chat1/uploads/1/limits.csv";
    let file = ws.root.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "Signal,Current\nADC_EN,120µA\n").unwrap();
    let m = modes::with_attachments(Some(&ws), &[path.into()], "summarise");
    assert!(!chat_library(&ws).exists());
    assert!(for_backend(&ws, &m, false).contains("document 1 (1 page)"));
    assert!(for_backend(&ws, &m, false).contains("document 1 (1 page)"));
    assert_eq!(
        library::list(&chat_library(&ws)).unwrap().lines().count(),
        1
    );
}

#[test]
fn a_library_cut_off_mid_write_still_opens_and_takes_the_file() {
    let (_t, ws) = workspace();
    let (_, m) = send(&ws, "a.csv", b"Part,Count\nCap,3\n");
    for_backend(&ws, &m, false);
    let lib = chat_library(&ws);
    // A conversion killed while it appended: half a transaction at the end of the file.
    let mut f = std::fs::OpenOptions::new().append(true).open(&lib).unwrap();
    f.write_all(&[7u8; 300]).unwrap();
    drop(f);
    let (_, m) = send(&ws, "b.csv", b"Part,Count\nCoil,9\n");
    assert!(for_backend(&ws, &m, false).contains("document 2"));
    let list = library::list(&lib).unwrap();
    assert!(
        list.contains("1  a.csv") && list.contains("2  b.csv"),
        "{list}"
    );
    // A draft library cut off the same way is converted again into the chat's.
    let draft = stage(&ws, "c.csv", b"Part,Count\nDiode,1\n").unwrap();
    wait_ready(&ws, &draft);
    let own = ws.root.join(&draft).with_file_name("library.docs");
    std::fs::write(&own, b"DOCMILL-LIB\0garbage").unwrap();
    let p = claim(&ws, "chat1", &draft).unwrap();
    let m = modes::with_attachments(Some(&ws), std::slice::from_ref(&p), "ask");
    assert!(for_backend(&ws, &m, false).contains("document 3"));
}

#[test]
fn benchmark_arms_markdown_source_and_lopdf() {
    let bytes = pdf(3, (2, "Reset pin RST active low."));
    let (_t, ws) = with_mode("markdown");
    let draft = stage(&ws, "a.pdf", &bytes).unwrap();
    wait_ready(&ws, &draft);
    let p = claim(&ws, "chat1", &draft).unwrap();
    let m = modes::with_attachments(Some(&ws), std::slice::from_ref(&p), "ask");
    let a = for_backend(&ws, &m, false);
    assert!(
        a.contains(&format!("{p}.md")) && a.contains("3 pages") && !a.contains("prism docs"),
        "{a}"
    );
    let md = std::fs::read_to_string(ws.root.join(format!("{p}.md"))).unwrap();
    assert!(
        md.contains("<!-- page: 2 -->") && md.contains("RST active low"),
        "{md}"
    );
    assert!(!chat_library(&ws).exists());

    let (_t, ws) = with_mode("source");
    let draft = stage(&ws, "a.pdf", &bytes).unwrap();
    assert!(attachments::status(&ws, &draft).is_none());
    let p = claim(&ws, "chat1", &draft).unwrap();
    let m = modes::with_attachments(Some(&ws), std::slice::from_ref(&p), "ask");
    assert!(for_backend(&ws, &m, true).contains("Read the PDF itself"));
    assert!(for_backend(&ws, &m, false).contains("cannot read"));
    assert!(!ws.root.join(format!("{p}.md")).exists() && !chat_library(&ws).exists());

    let (_t, ws) = with_mode("lopdf");
    let (p, m) = send(&ws, "a.pdf", &bytes);
    assert!(for_backend(&ws, &m, false).contains("3 pages"));
    let md = std::fs::read_to_string(ws.root.join(format!("{p}.md"))).unwrap();
    assert!(
        md.contains("## Page 2") && !md.contains("<!-- page:"),
        "{md}"
    );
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
fn only_the_people_words_name_the_chat_and_deleting_it_removes_the_original_and_library() {
    use prism_core::{config::TopicsConfig, topic_edit::Editor, topics::Topics};
    let (_t, ws) = workspace();
    let cfg = TopicsConfig::default();
    let mut t = Topics::open(&ws, &cfg, "claude", None).unwrap();
    let f = stage(&ws, "notes.csv", b"a,b").unwrap();
    let p = claim(&ws, &t.index.chat, &f).unwrap();
    let m = modes::with_attachments(Some(&ws), std::slice::from_ref(&p), "Compare parts");
    t.message_here(&m);
    for_backend(&ws, &m, false);
    let lib = ws
        .dir()
        .join("chats")
        .join(&t.index.chat)
        .join("library.docs");
    assert!(lib.is_file());
    assert_eq!(t.index.name, "Compare parts");
    Editor::new(&ws, &cfg).delete_chat(&t.index.chat).unwrap();
    assert!(!ws.root.join(&p).exists() && !lib.exists());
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

/// Make a folder look `when` old. Windows only opens a folder with backup semantics, and only
/// sets its times through a handle that can write attributes.
fn age(dir: &std::path::Path, when: std::time::SystemTime) {
    let mut o = std::fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.access_mode(0x100).custom_flags(0x0200_0000);
    }
    #[cfg(not(windows))]
    o.read(true);
    o.open(dir).unwrap().set_modified(when).unwrap();
}

#[test]
fn stale_drafts_and_raw_copies_are_swept_and_raw_copies_stay_in_the_project() {
    let (_t, ws) = workspace();
    let old = stage(&ws, "old.txt", b"left behind").unwrap();
    let stale = ws.root.join(&old).parent().unwrap().to_path_buf();
    let two_days = std::time::SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
    age(&stale, two_days);
    // A raw copy lives under .prism/tmp of the project that owns the library.
    let f = stage(&ws, "a.csv", b"Rail,Volts\nVDDIO,1.8 V\n").unwrap();
    assert!(matches!(wait_ready(&ws, &f), Status::Ready { .. }));
    let p = claim(&ws, "chat1", &f).unwrap();
    let m = modes::with_attachments(Some(&ws), std::slice::from_ref(&p), "ask");
    assert!(for_backend(&ws, &m, false).contains("document library"));
    // The new upload swept the old draft.
    assert!(!stale.exists(), "the old draft is swept");
    let raw = library::raw(&chat_library(&ws), "1").unwrap();
    let scratch = ws.root.canonicalize().unwrap().join(".prism/tmp");
    assert!(raw.starts_with(&scratch), "{raw:?}");
    let dir = raw.parent().unwrap().to_path_buf();
    age(&dir, two_days);
    attachments::sweep(&ws);
    assert!(!dir.exists(), "the old raw copy is swept");
}

#[cfg(not(target_os = "macos"))]
#[test]
fn a_heic_photo_where_nothing_can_read_it_says_how_to_share_a_jpeg() {
    let (_t, ws) = workspace();
    for name in ["IMG_0001.HEIC", "IMG_0002.heif"] {
        let e = stage(&ws, name, b"\0\0\0\x18ftypheic\0\0\0\0mif1heic").unwrap_err();
        let said = attachments::failure(&e);
        assert_eq!(said, attachments::words("attach_heic"));
        assert!(said.contains("HEIC") && said.contains("JPEG"), "{said}");
    }
    // Nothing half-saved is left behind.
    let uploads = ws.root.join(".prism/uploads");
    assert!(!uploads.exists() || std::fs::read_dir(uploads).unwrap().next().is_none());
}

/// macOS turns the photo into a JPEG with its own `sips` and stores that.
#[cfg(target_os = "macos")]
#[test]
fn a_heic_photo_on_a_mac_is_stored_as_a_jpeg() {
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("p.png");
    // A 1x1 PNG.
    std::fs::write(
        &png,
        [
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52,
            0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 0x0d, 0x49,
            0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xff, 0xff, 0x3f, 0, 5, 0xfe, 2, 0xfe, 0xa7,
            0x35, 0x81, 0x84, 0, 0, 0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ],
    )
    .unwrap();
    let heic = dir.path().join("p.heic");
    let made = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "heic"])
        .arg(&png)
        .arg("--out")
        .arg(&heic)
        .output()
        .unwrap();
    assert!(made.status.success());
    let (_t, ws) = workspace();
    let path = stage(&ws, "IMG_1.HEIC", &std::fs::read(&heic).unwrap()).unwrap();
    assert!(path.ends_with("/IMG_1.jpg"), "{path}");
    assert_eq!(
        &std::fs::read(ws.root.join(&path)).unwrap()[..2],
        &[0xff, 0xd8]
    );
}

// ---- chat projects keep attachments in a visible files/ folder ----

fn chat_project(mode: Option<&str>) -> (tempfile::TempDir, Workspace) {
    let (t, ws) = workspace();
    let attach = mode.map_or(String::new(), |m| {
        format!("[attachments]\nmode = \"{m}\"\n")
    });
    std::fs::write(
        ws.dir().join("prism.toml"),
        format!("[project]\nkind = \"chat\"\n{attach}"),
    )
    .unwrap();
    (t, ws)
}

#[test]
fn a_chat_projects_attachment_lands_in_files_and_a_clash_gets_a_number() {
    let (_t, ws) = chat_project(None);
    let one = stage(&ws, "notes.txt", b"one").unwrap();
    let a = claim(&ws, "chat1", &one).unwrap();
    assert_eq!(a, "files/notes.txt");
    assert_eq!(std::fs::read(ws.root.join(&a)).unwrap(), b"one");
    // A retry after a lost acknowledgement finds the same file, not a second copy.
    assert_eq!(claim(&ws, "chat1", &one).unwrap(), a);
    let two = stage(&ws, "notes.txt", b"two").unwrap();
    assert_eq!(claim(&ws, "chat2", &two).unwrap(), "files/notes (2).txt");
    let three = stage(&ws, "notes.txt", b"three").unwrap();
    assert_eq!(claim(&ws, "chat1", &three).unwrap(), "files/notes (3).txt");
    assert_eq!(
        std::fs::read(ws.root.join("files/notes.txt")).unwrap(),
        b"one"
    );
    // Any chat of the project reads it by its path.
    let m = modes::with_attachments(Some(&ws), std::slice::from_ref(&a), "ask");
    let told = for_backend(&ws, &m, false);
    assert!(
        told.contains("files/notes.txt") && told.contains("3 bytes"),
        "{told}"
    );
    // The saved file is a project file (the viewer serves it), the draft is gone.
    assert!(prism_core::viewer::confined(&ws.root, &a).is_some());
    assert!(!ws
        .dir()
        .join("chats")
        .join("chat1")
        .join("uploads")
        .exists());
}

#[test]
fn a_chat_projects_conversions_live_under_prism_not_in_files() {
    let bytes = pdf(3, (2, "Reset pin RST active low."));
    let (_t, ws) = chat_project(Some("markdown"));
    let draft = stage(&ws, "a.pdf", &bytes).unwrap();
    wait_ready(&ws, &draft);
    let p = claim(&ws, "chat1", &draft).unwrap();
    assert_eq!(p, "files/a.pdf");
    let m = modes::with_attachments(Some(&ws), std::slice::from_ref(&p), "ask");
    let told = for_backend(&ws, &m, false);
    let md = attachments::companion(&p);
    assert_eq!(md, ".prism/converted/files/a.pdf.md");
    assert!(told.contains(&md) && told.contains("3 pages"), "{told}");
    assert!(std::fs::read_to_string(ws.root.join(&md))
        .unwrap()
        .contains("RST active low"));
    let names: Vec<_> = std::fs::read_dir(ws.root.join("files"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["a.pdf"]);
    // The viewer can open the companion (under .prism/converted).
    assert!(prism_core::viewer::confined(&ws.root, &md).is_some());
    assert_eq!(
        attachments::companion(".prism/chats/c/uploads/1/a.pdf"),
        ".prism/chats/c/uploads/1/a.pdf.md"
    );
}

#[test]
fn a_chat_projects_library_is_shared_by_every_chat() {
    let (_t, ws) = chat_project(None);
    let draft = stage(
        &ws,
        "a.pdf",
        &pdf(2, (2, "Quiescent current 35 uA typical.")),
    )
    .unwrap();
    wait_ready(&ws, &draft);
    let p = claim(&ws, "chat1", &draft).unwrap();
    assert_eq!(p, "files/a.pdf");
    let m = modes::with_attachments(Some(&ws), std::slice::from_ref(&p), "ask");
    let told = for_backend(&ws, &m, false);
    assert!(
        told.contains("prism docs search") && told.contains(".prism/"),
        "{told}"
    );
    let lib = ws.dir().join("converted/files.docs");
    assert!(
        library::search(&lib, "quiescent current", &all())
            .unwrap()
            .contains("a.pdf"),
        "{told}"
    );
    // A second chat sending the same project file adds nothing new.
    let again = for_backend(&ws, &m, false);
    assert!(again.contains("prism docs search"), "{again}");
}

#[test]
fn an_app_projects_attachment_stays_in_the_chats_uploads() {
    let (_t, ws) = workspace();
    let draft = stage(&ws, "notes.txt", b"one").unwrap();
    let p = claim(&ws, "chat1", &draft).unwrap();
    assert_eq!(p, ".prism/chats/chat1/uploads/1/notes.txt");
    assert!(!ws.root.join("files").exists());
}

#[test]
fn a_file_the_agent_made_previews_as_text_and_the_conversion_is_cached() {
    let (_t, ws) = workspace();
    let deck = archive(&[
        (
            "ppt/presentation.xml",
            "<presentation xmlns:r='rel'><sldId id='5' r:id='x'/></presentation>",
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            "<R><Relationship Id='x' Target='slides/slide1.xml'/></R>",
        ),
        (
            "ppt/slides/slide1.xml",
            "<sld><sp><p><r><t>Roadmap milestone</t></r></p></sp></sld>",
        ),
    ]);
    std::fs::create_dir_all(ws.root.join("out")).unwrap();
    std::fs::write(ws.root.join("out/deck.pptx"), &deck).unwrap();
    let md = attachments::preview(&ws, "out/deck.pptx").unwrap();
    assert!(md.contains("Roadmap milestone"), "{md}");
    let cached = ws.root.join(".prism/converted/out/deck.pptx.md");
    assert!(cached.is_file());
    // Cached: the file's text is read back even when the source can no longer be converted.
    std::fs::write(&cached, "cached words").unwrap();
    assert_eq!(
        attachments::preview(&ws, "out/deck.pptx").unwrap(),
        "cached words"
    );
    assert!(attachments::preview(&ws, "out/none.pptx").is_err());
    assert!(attachments::preview(&ws, "../x.pptx").is_err());
    // A companion that already exists beside the file is used as it is.
    std::fs::write(ws.root.join("out/deck.pptx.md"), "beside").unwrap();
    std::fs::remove_file(&cached).unwrap();
    assert_eq!(
        attachments::preview(&ws, "out/deck.pptx").unwrap(),
        "beside"
    );
}
