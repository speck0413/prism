use super::*;

fn tmp() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn put(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// A file of the pinned size, so it counts as the default (its content is not checked here).
fn default_file(root: &Path, role: Role) -> PathBuf {
    let p = role.file_in(root);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let f = std::fs::File::create(&p).unwrap();
    f.set_len(pinned(role).size).unwrap();
    p
}

fn places(d: &Path) -> Places {
    Places {
        bundled: vec![d.join("exe/models")],
        cache: d.join("cache"),
    }
}

#[test]
fn model_paths_use_the_systems_separators() {
    // Settings shows these paths; on Windows "models\\tableformer/fast/..." looked broken.
    let root = Path::new("models");
    let want: PathBuf = [root, Path::new("tableformer"), Path::new("fast")]
        .iter()
        .collect::<PathBuf>()
        .join("tableformer_fast.safetensors");
    assert_eq!(Role::Table.file_in(root), want);
    assert_eq!(
        Role::Table
            .file_in(root)
            .to_string_lossy()
            .matches('/')
            .count(),
        if cfg!(windows) { 0 } else { 3 }
    );
}

#[test]
fn a_role_is_found_in_the_custom_choice_then_the_bundled_folder_then_the_cache() {
    let d = tmp();
    let p = places(d.path());
    let role = Role::OcrDetection;
    assert_eq!(find(&p, None, role).from, Origin::Missing);

    let cached = default_file(&p.cache, role);
    assert_eq!(
        find(&p, None, role),
        Found {
            from: Origin::Downloaded,
            path: Some(cached)
        }
    );

    let bundled = default_file(&p.bundled[0], role);
    assert_eq!(
        find(&p, None, role),
        Found {
            from: Origin::Bundled,
            path: Some(bundled.clone())
        }
    );

    let mine = d.path().join("mine.onnx");
    put(&mine, b"my model");
    let custom = Custom::File(mine.clone());
    assert_eq!(
        find(&p, Some(&custom), role),
        Found {
            from: Origin::Custom,
            path: Some(mine)
        }
    );

    // A custom file that is gone: the next place in the order is used, and Settings says so.
    let gone = Custom::File(d.path().join("gone.onnx"));
    assert_eq!(find(&p, Some(&gone), role).from, Origin::Bundled);
    let s = status_in(&p, &[(role, gone)]);
    let row = s.roles.iter().find(|r| r.role == role).unwrap();
    assert!(
        row.note.as_deref().unwrap().contains("is missing"),
        "{row:?}"
    );
}

#[test]
fn a_file_of_the_wrong_size_is_not_the_default() {
    let d = tmp();
    let p = places(d.path());
    put(&Role::Layout.file_in(&p.cache), b"truncated");
    assert_eq!(find(&p, None, Role::Layout).from, Origin::Missing);
}

#[test]
fn every_default_is_pinned_to_a_revision_size_and_sha256() {
    for p in DEFAULTS {
        assert_eq!(p.sha256.len(), 64, "{:?}", p.role);
        assert!(p.size > 0 && !p.revision.is_empty() && p.revision != "main");
        assert!(p.url().starts_with("https://"), "{}", p.url());
    }
    assert_eq!(pinned(Role::Layout).url(), "https://huggingface.co/docling-project/docling-layout-heron/resolve/8f39ad3c0b4c58e9c2d2c84a38465abf757272d8/model.safetensors");
}

#[test]
fn the_packaging_script_pins_the_same_files() {
    let script = include_str!("../../../../packaging/models.sh");
    for p in DEFAULTS {
        let line = format!(
            "{}|{}|{}|{}|{}",
            p.role.rel(),
            p.repo,
            p.revision,
            p.file,
            p.sha256
        );
        assert!(script.contains(&line), "packaging/models.sh lacks {line}");
    }
}

#[test]
fn custom_choices_are_read_in_every_form() {
    let hf = Custom::parse("hf:me/my-layout@v2/weights/model.safetensors").unwrap();
    assert_eq!(
        hf,
        Custom::Hf {
            repo: "me/my-layout".into(),
            revision: "v2".into(),
            file: "weights/model.safetensors".into()
        }
    );
    assert_eq!(hf.text(), "hf:me/my-layout@v2/weights/model.safetensors");
    let web =
        Custom::parse("https://huggingface.co/me/my-layout/blob/main/model.safetensors").unwrap();
    assert_eq!(web.text(), "hf:me/my-layout/model.safetensors");
    assert!(Custom::parse("hf:me").is_err());
    assert!(Custom::parse("hf:me/x/../../etc/passwd").is_err());
    assert!(Custom::parse("https://huggingface.co/me/x").is_err());
    assert_eq!(
        Custom::parse(" /m/det.onnx ").unwrap(),
        Custom::File("/m/det.onnx".into())
    );
}

fn with_prefs<T>(f: impl FnOnce(&Path) -> T) -> T {
    let d = tmp();
    crate::userprefs::TEST_PREFS.with(|t| *t.borrow_mut() = Some(d.path().to_path_buf()));
    let out = f(d.path());
    crate::userprefs::TEST_PREFS.with(|t| *t.borrow_mut() = None);
    out
}

#[test]
fn a_custom_choice_round_trips_through_the_user_settings_file() {
    with_prefs(|dir| {
        std::fs::write(dir.join("prism.toml"), "# mine\n[ui]\nshow_models = true\n").unwrap();
        let said = set_custom(Role::Layout, "hf:me/my-layout@v2/model.safetensors").unwrap();
        assert!(said.contains("no checksum"), "{said}");
        set_custom(Role::Table, "/models/table.safetensors").unwrap();
        let got = customs();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].1.text(), "hf:me/my-layout@v2/model.safetensors");
        assert_eq!(got[1].1, Custom::File("/models/table.safetensors".into()));
        let text = std::fs::read_to_string(dir.join("prism.toml")).unwrap();
        assert!(
            text.contains("# mine") && text.contains("show_models = true"),
            "{text}"
        );

        set_custom(Role::Layout, "").unwrap();
        assert_eq!(
            customs().iter().map(|(r, _)| *r).collect::<Vec<_>>(),
            [Role::Table]
        );
        assert!(set_custom(Role::Layout, "hf:bad").is_err());
    });
}

#[test]
fn a_custom_file_is_what_docmill_is_given() {
    let d = tmp();
    let p = places(d.path());
    let mine = d.path().join("my-table.safetensors");
    put(&mine, b"mine");
    default_file(&p.bundled[0], Role::Table);
    let found = resolve(&p, &[(Role::Table, Custom::File(mine.clone()))]);
    let table = &found.iter().find(|(r, _)| *r == Role::Table).unwrap().1;
    assert_eq!(table.path.as_deref(), Some(mine.as_path()));
    let s = status_in(&p, &[(Role::Table, Custom::File(mine))]);
    let row = s.roles.iter().find(|r| r.role == Role::Table).unwrap();
    assert_eq!(row.from, Origin::Custom);
    assert!(row.note.as_deref().unwrap().contains("no checksum"));
    assert_eq!(row.size, 4);
}

#[test]
fn a_missing_default_is_planned_from_its_pinned_source_and_a_custom_hf_model_without_a_hash() {
    let d = tmp();
    let p = places(d.path());
    default_file(&p.bundled[0], Role::OcrDetection);
    default_file(&p.bundled[0], Role::OcrRecognition);
    let customs = [(
        Role::Layout,
        Custom::parse("hf:me/lay/model.safetensors").unwrap(),
    )];
    let plans = plan(&p, &customs, &[]);
    let layout = plans.iter().find(|x| x.role == Role::Layout).unwrap();
    assert_eq!(layout.sha256, None);
    assert!(
        layout
            .url
            .ends_with("/me/lay/resolve/main/model.safetensors"),
        "{}",
        layout.url
    );
    assert_eq!(
        layout.dest,
        p.cache.join("custom/me/lay/main/model.safetensors")
    );
    if Role::Table.usable() {
        let table = plans.iter().find(|x| x.role == Role::Table).unwrap();
        assert_eq!(table.sha256.as_deref(), Some(pinned(Role::Table).sha256));
        assert_eq!(table.dest, Role::Table.file_in(&p.cache));
    }
    assert!(
        !plans.iter().any(|x| x.role == Role::OcrDetection),
        "bundled: nothing to fetch"
    );
}

// ---- downloads against a fake server on this computer

#[cfg(feature = "web")]
mod net {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    /// What the fake server answers one request with.
    type Answer = Box<dyn FnOnce(&str) -> Vec<u8> + Send>;

    /// Serve `answers` in order, one connection each; returns the requests' head lines and the port.
    fn serve(answers: Vec<Answer>) -> (u16, std::sync::mpsc::Receiver<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for answer in answers {
                let (mut s, _) = l.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    head.push_str(&line);
                }
                let _ = s.write_all(&answer(&head));
                let _ = s.flush();
                tx.send(head).unwrap();
            }
        });
        (port, rx)
    }

    fn ok(body: &'static [u8]) -> Answer {
        Box::new(move |_| {
            let mut out =
                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
            out.extend_from_slice(body);
            out
        })
    }

    fn plan_for(d: &Path, port: u16, sha: Option<&[u8]>) -> Plan {
        use sha2::{Digest, Sha256};
        Plan {
            role: Role::OcrDetection,
            url: format!("http://127.0.0.1:{port}/org/model/resolve/abc/det.onnx"),
            dest: Role::OcrDetection.file_in(&d.join("cache")),
            sha256: sha.map(|b| {
                Sha256::digest(b)
                    .iter()
                    .map(|x| format!("{x:02x}"))
                    .collect()
            }),
        }
    }

    fn no_progress(_: u64, _: u64) {}

    #[test]
    fn a_download_follows_the_redirect_and_is_verified() {
        let d = tmp();
        let body: &[u8] = b"the model bytes";
        let (port, rx) = serve(vec![
            Box::new(|_| {
                b"HTTP/1.1 302 Found\r\nLocation: /cdn/blob?sig=1\r\nContent-Length: 0\r\n\r\n"
                    .to_vec()
            }),
            ok(body),
        ]);
        let p = plan_for(d.path(), port, Some(body));
        fetch_one(&p, &no_progress, &Arc::new(AtomicBool::new(false))).unwrap();
        assert_eq!(std::fs::read(&p.dest).unwrap(), body);
        let first = rx.recv().unwrap();
        assert!(
            first.starts_with("GET /org/model/resolve/abc/det.onnx HTTP/1.1"),
            "{first}"
        );
        assert!(first.contains("User-Agent: prism\r\n"), "{first}");
        let headers: Vec<&str> = first
            .lines()
            .skip(1)
            .map(|l| l.split(':').next().unwrap())
            .collect();
        assert_eq!(
            headers,
            [
                "Host",
                "User-Agent",
                "Accept",
                "Accept-Encoding",
                "Connection"
            ],
            "nothing identifying is sent"
        );
        assert!(rx.recv().unwrap().starts_with("GET /cdn/blob?sig=1 "));
    }

    #[test]
    fn a_download_with_the_wrong_checksum_is_deleted_and_says_so() {
        let d = tmp();
        let (port, _rx) = serve(vec![ok(b"something else")]);
        let p = plan_for(d.path(), port, Some(b"the real model"));
        let err = fetch_one(&p, &no_progress, &Arc::new(AtomicBool::new(false))).unwrap_err();
        assert!(
            err.to_string().contains("did not match its checksum"),
            "{err}"
        );
        assert!(!p.dest.exists());
        let leftovers: Vec<_> = std::fs::read_dir(p.dest.parent().unwrap())
            .unwrap()
            .collect();
        assert!(leftovers.is_empty(), "the bad part is gone too");
    }

    #[test]
    fn an_interrupted_download_resumes_where_it_stopped() {
        let d = tmp();
        let body: &'static [u8] = b"0123456789abcdefghij";
        let (port, rx) = serve(vec![
            // The connection drops after 8 of 20 bytes.
            Box::new(move |_| {
                let mut out = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len())
                    .into_bytes();
                out.extend_from_slice(&body[..8]);
                out
            }),
            Box::new(move |head: &str| {
                assert!(head.contains("Range: bytes=8-\r\n"), "{head}");
                let mut out = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 8-19/20\r\nContent-Length: {}\r\n\r\n",
                body.len() - 8
            )
            .into_bytes();
                out.extend_from_slice(&body[8..]);
                out
            }),
        ]);
        let p = plan_for(d.path(), port, Some(body));
        let cancel = Arc::new(AtomicBool::new(false));
        let first = fetch_one(&p, &no_progress, &cancel).unwrap_err();
        assert!(
            first.to_string().contains("in the middle of the file"),
            "{first}"
        );
        assert!(!p.dest.exists());
        let seen = std::sync::Mutex::new(Vec::new());
        fetch_one(
            &p,
            &|done, total| seen.lock().unwrap().push((done, total)),
            &cancel,
        )
        .unwrap();
        assert_eq!(std::fs::read(&p.dest).unwrap(), body);
        assert_eq!(
            seen.lock().unwrap().first(),
            Some(&(8, 20)),
            "progress starts at what was kept"
        );
        rx.recv().unwrap();
        assert!(rx.recv().unwrap().contains("Range: bytes=8-"));
    }

    #[test]
    fn without_a_network_the_message_says_offline() {
        let d = tmp();
        // A port nothing listens on.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let p = plan_for(d.path(), port, None);
        let err = fetch_one(&p, &no_progress, &Arc::new(AtomicBool::new(false))).unwrap_err();
        assert!(matches!(err, fetch::FetchError::Offline(_)));
        let text = err.to_string();
        assert!(
            text.contains("offline") && text.contains("offline installer"),
            "{text}"
        );
    }

    #[test]
    fn a_custom_hugging_face_model_is_downloaded_as_given() {
        let d = tmp();
        let (port, _rx) = serve(vec![ok(b"any bytes at all")]);
        let p = plan_for(d.path(), port, None);
        fetch_one(&p, &no_progress, &Arc::new(AtomicBool::new(false))).unwrap();
        assert_eq!(std::fs::read(&p.dest).unwrap(), b"any bytes at all");
    }
}
