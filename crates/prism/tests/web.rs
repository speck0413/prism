//! `prism web`: the embedded page, the project list, and the WebSocket that carries the rpc
//! protocol. The phone-size browser run lives in `tests/web-e2e/` (node, not part of cargo test).

// Unix only: the fixture's fake claude is a shell script (see `common`).
#![cfg(unix)]

mod common;

use common::*;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;
use tungstenite::client::IntoClientRequest;
use tungstenite::Message;

/// A running `prism web` on a free loopback port, with `t.p("root")` as its root.
struct Web {
    proc: Proc,
    port: u16,
}

impl Web {
    fn start(t: &T) -> Web {
        Self::start_as(t, false)
    }

    /// `init_process`: run the server as the first process of a new PID namespace, as a
    /// sandbox does (such a process is never ended by a signal it has no handler for).
    fn start_as(t: &T, init_process: bool) -> Web {
        let root = t.p("root");
        std::fs::create_dir_all(root.join("app")).unwrap();
        t.ok_in(&root.join("app"), &["init"]);
        let cmd = t.cmd(
            &root,
            &[
                "web",
                "--listen",
                "127.0.0.1:0",
                "--root",
                root.to_str().unwrap(),
            ],
        );
        let cmd = if init_process {
            let mut b = std::process::Command::new("bwrap");
            b.args([
                "--as-pid-1",
                "--unshare-pid",
                "--die-with-parent",
                "--bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
            ])
            .arg(cmd.get_program())
            .args(cmd.get_args())
            .current_dir(&root);
            for (k, v) in cmd.get_envs() {
                if let Some(v) = v {
                    b.env(k, v);
                }
            }
            b
        } else {
            cmd
        };
        let mut proc = t.spawn_cmd(cmd);
        let line = proc.wait_for("open http://");
        let port = line
            .rsplit(':')
            .next()
            .unwrap()
            .trim_end_matches('/')
            .parse()
            .unwrap();
        Web { proc, port }
    }

    fn get(&self, path: &str) -> (String, String) {
        self.get_with(path, "")
    }

    /// As `get`, with more request header lines (each ending in CRLF).
    fn get_with(&self, path: &str, extra: &str) -> (String, String) {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        write!(
            s,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{extra}\r\n",
            self.port
        )
        .unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        let out = String::from_utf8_lossy(&out);
        let (head, body) = out.split_once("\r\n\r\n").unwrap();
        (head.to_string(), body.to_string())
    }

    /// A POST to `/api/upload` for the project `app`; the status line and the JSON body.
    fn upload(&self, t: &T, name: &str, origin: Option<&str>, body: &[u8]) -> (String, Value) {
        let app = t.p("root/app").canonicalize().unwrap();
        self.upload_to(&app, name, origin, body)
    }

    /// As `upload`, for the project at `app`.
    fn upload_to(
        &self,
        app: &std::path::Path,
        name: &str,
        origin: Option<&str>,
        body: &[u8],
    ) -> (String, Value) {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let origin = origin.map_or(String::new(), |o| format!("Origin: {o}\r\n"));
        write!(
            s,
            "POST /api/upload?path={}&name={name} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{origin}Content-Length: {}\r\n\r\n",
            app.display(),
            self.port,
            body.len()
        )
        .unwrap();
        s.write_all(body).unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        let out = String::from_utf8_lossy(&out);
        let (head, body) = out.split_once("\r\n\r\n").unwrap();
        (
            head.lines().next().unwrap().to_string(),
            serde_json::from_str(body).unwrap_or(Value::Null),
        )
    }

    fn ws(&self, origin: &str) -> tungstenite::Result<tungstenite::WebSocket<TcpStream>> {
        let mut req = format!("ws://127.0.0.1:{}/ws", self.port)
            .into_client_request()
            .unwrap();
        req.headers_mut().insert("Origin", origin.parse().unwrap());
        let sock = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        tungstenite::client::client(req, sock)
            .map(|(ws, _)| ws)
            .map_err(|e| match e {
                tungstenite::HandshakeError::Failure(e) => e,
                tungstenite::HandshakeError::Interrupted(_) => unreachable!(),
            })
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        let _ = self.proc.child.kill();
        let _ = self.proc.child.wait();
    }
}

fn call(ws: &mut tungstenite::WebSocket<TcpStream>, id: u64, method: &str, params: Value) -> Value {
    let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    ws.send(Message::text(req.to_string())).unwrap();
    loop {
        let Message::Text(t) = ws.read().unwrap() else {
            continue;
        };
        let v: Value = serde_json::from_str(t.as_str()).unwrap();
        if v["id"] == json!(id) {
            return v;
        }
    }
}

#[test]
fn serves_the_page_its_files_and_the_projects() {
    let mut t = T::new();
    // A home folder that holds none of the registered projects: only the root's is listed.
    t.extra_env
        .push(("HOME".into(), t.p("t").display().to_string()));
    let w = Web::start(&t);
    let (head, body) = w.get("/");
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(head.contains("text/html"), "{head}");
    assert!(body.contains("apple-mobile-web-app-capable"), "{body}");
    assert!(body.contains("/manifest.webmanifest"), "{body}");
    for (path, kind) in [
        ("/app.js", "text/javascript"),
        ("/vendor/highlight.min.js", "text/javascript"),
        ("/app.css", "text/css"),
        ("/tokens.css", "text/css"),
        ("/manifest.webmanifest", "application/manifest+json"),
        ("/icon-180.png", "image/png"),
    ] {
        let (head, _) = w.get(path);
        assert!(head.starts_with("HTTP/1.1 200"), "{path}: {head}");
        assert!(head.contains(kind), "{path}: {head}");
    }
    let (head, _) = w.get("/../../etc/passwd");
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");

    let (_, body) = w.get("/api/projects");
    let v: Value = serde_json::from_str(&body).unwrap();
    let names: Vec<&str> = v["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"app"), "{v}");
    assert!(v["context_window"].as_u64().unwrap() > 0);
}

#[test]
fn the_project_list_lists_every_registered_project_wherever_it_is() {
    use prism_core::registry::{Entry, Registry};
    let mut t = T::new();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(t.p("elsewhere")).unwrap();
    let home = t.p("elsewhere").canonicalize().unwrap();
    t.extra_env
        .push(("HOME".into(), home.display().to_string()));
    // Registered like the desktop and the terminal app do: one in the home folder but not under
    // the server's root, and one in neither.
    std::fs::create_dir_all(t.p("elsewhere/mine")).unwrap();
    t.ok_in(&t.p("elsewhere/mine"), &["init"]);
    std::fs::create_dir_all(outside.path().join("far")).unwrap();
    let reg = Registry::at(&t.p("state"));
    for p in [t.p("elsewhere/mine"), outside.path().join("far")] {
        reg.touch(&Entry::local(
            p.canonicalize().unwrap().display().to_string(),
        ))
        .unwrap();
    }
    let w = Web::start(&t);
    let (_, body) = w.get("/api/projects");
    let v: Value = serde_json::from_str(&body).unwrap();
    let names: Vec<&str> = v["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    for want in ["app", "far", "mine"] {
        assert!(names.contains(&want), "{want} is listed: {v}");
    }
    assert!(v.get("unlisted").is_none(), "{v}");
}

#[test]
fn the_websocket_speaks_the_rpc_protocol() {
    let t = T::new();
    let w = Web::start(&t);
    let mut ws = w.ws(&format!("http://127.0.0.1:{}", w.port)).unwrap();
    let hello = call(&mut ws, 1, "hello", json!({"protocol": 1, "signin": false}));
    assert_eq!(hello["result"]["protocol"], 1, "{hello}");
    assert_eq!(
        hello["result"]["claude"]["version"], "9.9.9 (fake)",
        "{hello}"
    );
    let app = t.p("root/app").canonicalize().unwrap();
    let status = call(&mut ws, 2, "status", json!({"path": app}));
    assert_eq!(status["result"]["name"], "app", "{status}");
    let bad = call(&mut ws, 3, "nope", json!({}));
    assert_eq!(bad["error"]["data"]["type"], "unknown_method", "{bad}");
    ws.close(None).unwrap();
}

#[test]
fn a_page_from_another_site_cannot_open_the_websocket() {
    let t = T::new();
    let w = Web::start(&t);
    match w.ws("http://evil.example") {
        Err(tungstenite::Error::Http(r)) => assert_eq!(r.status(), 403),
        other => panic!("expected 403, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn every_interface_is_refused_without_any() {
    let t = T::new();
    for addr in ["0.0.0.0:0", "[::]:0"] {
        let out = t.run(&t.ws(), &["web", "--listen", addr]);
        assert!(!out.status.success());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("every network interface") && err.contains("--any"),
            "{err}"
        );
    }
}

#[test]
fn an_upload_is_saved_ignored_by_git_and_named_by_a_safe_project_path() {
    let t = T::new();
    let w = Web::start(&t);
    let origin = format!("http://127.0.0.1:{}", w.port);
    let (status, v) = w.upload(&t, "..%2F..%2Fev%20il%00.png", Some(&origin), b"\x89PNG1");
    assert!(status.contains("200"), "{status} {v}");
    let rel = v["path"].as_str().unwrap();
    assert!(rel.starts_with(".prism/uploads/"), "{rel}");
    assert!(!rel[".prism/uploads/".len()..].contains(".."), "{rel}");
    let app = t.p("root/app");
    assert_eq!(std::fs::read(app.join(rel)).unwrap(), b"\x89PNG1");
    let ignore = std::fs::read_to_string(app.join(".prism/.gitignore")).unwrap();
    // Everything under .prism/ is ignored (`*`), uploads included.
    assert!(
        ignore.lines().any(|l| l == "uploads/" || l == "*"),
        "{ignore}"
    );
    // The same name again does not overwrite.
    let (_, v2) = w.upload(&t, "a.png", Some(&origin), b"one");
    let (_, v3) = w.upload(&t, "a.png", Some(&origin), b"two");
    assert_ne!(v2["path"], v3["path"]);
    assert_eq!(
        std::fs::read(app.join(v2["path"].as_str().unwrap())).unwrap(),
        b"one"
    );
    // An uploaded picture is served back for the message's thumbnail; nothing else is.
    let proj = app.canonicalize().unwrap().display().to_string();
    let get = |file: &str| w.get(&format!("/api/file?path={proj}&file={file}"));
    let (head, body) = get(v2["path"].as_str().unwrap());
    assert!(
        head.starts_with("HTTP/1.1 200") && head.contains("image/png"),
        "{head}"
    );
    assert_eq!(body, "one");
    std::fs::write(app.join(".prism/uploads/notes.txt"), "secret").unwrap();
    for bad in [
        ".prism/uploads/notes.txt",
        ".prism/uploads/../prism.toml",
        ".prism/prism.toml",
        "CLAUDE.md",
    ] {
        let (head, _) = get(bad);
        assert!(head.starts_with("HTTP/1.1 404"), "{bad}: {head}");
    }
    // The folder's .gitignore is shown, so a person can see what stays out of git.
    let (head, body) = get(".prism/.gitignore");
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(body.contains("!.gitignore"), "{body}");
}

#[test]
fn a_project_file_is_served_by_type_saved_with_its_name_and_never_from_outside() {
    let t = T::new();
    let w = Web::start(&t);
    let app = t.p("root/app").canonicalize().unwrap();
    std::fs::create_dir_all(app.join("out")).unwrap();
    std::fs::write(app.join("out/my deck é.pptx"), b"PK-deck").unwrap();
    std::fs::write(app.join("out/a.csv"), "a,b\n1,2\n").unwrap();
    std::fs::write(app.join("out/clip.mp4"), b"0123456789").unwrap();
    std::fs::write(t.p("root/outside.txt"), "outside").unwrap();
    let proj = app.display().to_string();
    let get = |file: &str, more: &str| w.get(&format!("/api/file?path={proj}&file={file}{more}"));
    let header = |head: &str, name: &str| {
        head.lines()
            .find_map(|l| l.strip_prefix(&format!("{name}: ")))
            .map(str::to_string)
    };
    // Shown in the app: its own type, never as a download, and a page cannot run scripts here.
    let (head, body) = get("out/a.csv", "");
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(body, "a,b\n1,2\n");
    assert!(header(&head, "Content-Disposition").is_none(), "{head}");
    assert!(
        header(&head, "Content-Security-Policy").is_some_and(|v| v.contains("sandbox")),
        "{head}"
    );
    // Save: an attachment with the file's name, plain and in RFC 5987 form.
    let (head, body) = get("out/my%20deck%20%C3%A9.pptx", "&download=1");
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(body, "PK-deck");
    let d = header(&head, "Content-Disposition").unwrap();
    assert_eq!(
        d,
        "attachment; filename=\"my deck _.pptx\"; filename*=UTF-8''my%20deck%20%C3%A9.pptx"
    );
    assert!(head.contains("presentationml.presentation"), "{head}");
    // Video and audio need byte ranges (iOS Safari plays nothing without them).
    let (head, body) = w.get_with(
        &format!("/api/file?path={proj}&file=out/clip.mp4"),
        "Range: bytes=2-5\r\n",
    );
    assert!(head.starts_with("HTTP/1.1 206"), "{head}");
    assert_eq!(body, "2345");
    assert_eq!(
        header(&head, "Content-Range").as_deref(),
        Some("bytes 2-5/10")
    );
    assert_eq!(header(&head, "Accept-Ranges").as_deref(), Some("bytes"));
    let (head, body) = w.get_with(
        &format!("/api/file?path={proj}&file=out/clip.mp4"),
        "Range: bytes=0-0\r\n",
    );
    assert!(head.starts_with("HTTP/1.1 206") && body == "0", "{head}");
    let (head, _) = w.get_with(
        &format!("/api/file?path={proj}&file=out/clip.mp4"),
        "Range: bytes=50-60\r\n",
    );
    assert!(head.starts_with("HTTP/1.1 416"), "{head}");
    // Nothing outside the project, hidden, or missing, with or without download.
    std::fs::create_dir_all(app.join(".prism/uploads")).unwrap();
    std::fs::write(app.join(".prism/uploads/notes.txt"), "secret").unwrap();
    for bad in [
        "../outside.txt",
        "out/../../outside.txt",
        "%2e%2e/outside.txt",
        "/etc/passwd",
        &t.p("root/outside.txt").display().to_string(),
        ".prism/prism.toml",
        ".git/config",
        ".prism/uploads/notes.txt",
        "out/none.pdf",
        "out",
    ] {
        for more in ["", "&download=1"] {
            let (head, body) = get(bad, more);
            assert!(head.starts_with("HTTP/1.1 404"), "{bad}{more}: {head}");
            assert!(
                !body.contains("outside") && !body.contains("secret"),
                "{bad}"
            );
        }
    }
}

#[test]
fn a_documents_text_preview_is_converted_once_and_kept_under_prism() {
    let t = T::new();
    let w = Web::start(&t);
    let app = t.p("root/app").canonicalize().unwrap();
    std::fs::create_dir_all(app.join("out")).unwrap();
    std::fs::write(app.join("out/parts.csv"), "Part,Stock\nResistor,42\n").unwrap();
    let proj = app.display().to_string();
    let (head, body) = w.get(&format!("/api/preview?path={proj}&file=out/parts.csv"));
    assert!(
        head.starts_with("HTTP/1.1 200") && head.contains("text/plain"),
        "{head}"
    );
    assert!(body.contains("Resistor") && body.contains("42"), "{body}");
    assert!(app.join(".prism/converted/out/parts.csv.md").is_file());
    for bad in [
        "../x.csv",
        "/etc/passwd",
        "out/none.csv",
        ".prism/prism.toml",
        "out/a.bin",
    ] {
        std::fs::write(app.join("out/a.bin"), [0u8, 1]).unwrap();
        let (head, _) = w.get(&format!("/api/preview?path={proj}&file={bad}"));
        assert!(head.starts_with("HTTP/1.1 404"), "{bad}: {head}");
    }
    // The PDF reader the viewer loads on demand is served with a script type.
    for f in ["pdf.min.mjs", "pdf.worker.min.mjs"] {
        let (head, body) = w.get(&format!("/vendor/pdfjs/{f}"));
        assert!(
            head.starts_with("HTTP/1.1 200") && head.contains("text/javascript"),
            "{f}: {head}"
        );
        assert!(body.len() > 100_000, "{f}");
    }
    let (head, body) = w.get("/vendor/pdfjs/LICENSE");
    assert!(
        head.starts_with("HTTP/1.1 200") && body.contains("Apache License"),
        "{head}"
    );
}

#[test]
fn a_registered_project_outside_the_root_and_home_can_be_uploaded_to_and_viewed() {
    let mut t = T::new();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(t.p("elsewhere")).unwrap();
    let home = t.p("elsewhere").canonicalize().unwrap();
    t.extra_env
        .push(("HOME".into(), home.display().to_string()));
    let far = outside.path().join("far");
    let stray = outside.path().join("stray");
    std::fs::create_dir_all(&far).unwrap();
    // `init` registers the project; the folder beside it is a project nobody registered.
    t.ok_in(&far, &["init"]);
    std::fs::create_dir_all(stray.join(".prism")).unwrap();
    let far = far.canonicalize().unwrap();
    let stray = stray.canonicalize().unwrap();
    let w = Web::start(&t);
    let origin = format!("http://127.0.0.1:{}", w.port);
    let (status, v) = w.upload_to(&far, "a.png", Some(&origin), b"one");
    assert!(status.contains("200"), "{status} {v}");
    let rel = v["path"].as_str().unwrap().to_string();
    let (head, body) = w.get(&format!("/api/file?path={}&file={rel}", far.display()));
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(body, "one");
    // Nothing outside the project's own folder.
    let (head, _) = w.get(&format!(
        "/api/file?path={}&file=../stray/.prism/x.png",
        far.display()
    ));
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");
    // The unregistered folder beside it is refused, for an upload and for a view.
    let (status, _) = w.upload_to(&stray, "a.png", Some(&origin), b"one");
    assert!(status.contains("404"), "{status}");
    std::fs::create_dir_all(stray.join(".prism/uploads")).unwrap();
    std::fs::write(stray.join(".prism/uploads/b.png"), "x").unwrap();
    let (head, _) = w.get(&format!(
        "/api/file?path={}&file=.prism/uploads/b.png",
        stray.display()
    ));
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");
}

#[test]
fn an_upload_needs_this_page_a_known_project_and_a_size_within_the_cap() {
    let t = T::new();
    let w = Web::start(&t);
    let origin = format!("http://127.0.0.1:{}", w.port);
    let (status, _) = w.upload(&t, "a.png", Some("http://evil.example"), b"x");
    assert!(status.contains("403"), "{status}");
    let (status, _) = w.upload(&t, "a.png", None, b"x");
    assert!(status.contains("403"), "{status}");
    let (status, _) = w.upload(&t, "a.png", Some(&origin), b"");
    assert!(status.contains("400"), "{status}");
    // A project outside the root is not here.
    let mut s = TcpStream::connect(("127.0.0.1", w.port)).unwrap();
    write!(
        s,
        "POST /api/upload?path=/etc&name=a HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: {origin}\r\nContent-Length: 1\r\n\r\nx",
        w.port
    )
    .unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    assert!(out.starts_with("HTTP/1.1 404"), "{out}");
    // Over the cap is refused before the bytes are read.
    let mut s = TcpStream::connect(("127.0.0.1", w.port)).unwrap();
    write!(
        s,
        "POST /api/upload?path=/x&name=a HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: {origin}\r\nContent-Length: {}\r\n\r\n",
        w.port,
        21 * 1024 * 1024
    )
    .unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    assert!(out.starts_with("HTTP/1.1 413"), "{out}");
    // Other POSTs are not allowed.
    let mut s = TcpStream::connect(("127.0.0.1", w.port)).unwrap();
    write!(
        s,
        "POST /app.js HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n"
    )
    .unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    assert!(out.starts_with("HTTP/1.1 405"), "{out}");
}

#[test]
fn the_file_and_git_methods_stay_inside_the_project() {
    let t = T::new();
    let w = Web::start(&t);
    let app = t.p("root/app").canonicalize().unwrap();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(&app)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(app.join("a.txt"), "one\n").unwrap();
    git(&["add", "a.txt"]);
    git(&["commit", "-q", "-m", "add a"]);
    std::fs::write(app.join("a.txt"), "one\ntwo\n").unwrap();
    let mut ws = w.ws(&format!("http://127.0.0.1:{}", w.port)).unwrap();
    let ok = |ws: &mut tungstenite::WebSocket<TcpStream>, id, m: &str, p: Value| {
        let r = call(ws, id, m, p);
        assert!(r["error"].is_null(), "{m}: {r}");
        r["result"].clone()
    };
    let p = app.display().to_string();
    let list = ok(&mut ws, 1, "files.list", json!({"path": p, "dir": ""}));
    let names: Vec<&str> = list["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"a.txt") && !names.contains(&".git"),
        "{list}"
    );
    let read = ok(
        &mut ws,
        2,
        "files.read",
        json!({"path": p, "file": "a.txt"}),
    );
    assert_eq!(read["text"], "one\ntwo\n");
    let hit = ok(
        &mut ws,
        3,
        "files.search",
        json!({"path": p, "query": "a.t"}),
    );
    assert_eq!(hit["hits"], json!(["a.txt"]));
    let st = ok(&mut ws, 4, "git.status", json!({"path": p}));
    assert_eq!(st["changed"], json!(["a.txt"]));
    let diff = ok(&mut ws, 5, "git.diff", json!({"path": p, "file": "a.txt"}));
    assert!(diff["diff"].as_str().unwrap().contains("+two"));
    let log = ok(&mut ws, 6, "git.log", json!({"path": p}));
    let hash = log["commits"][0]["hash"].as_str().unwrap().to_string();
    let show = ok(&mut ws, 7, "git.show", json!({"path": p, "commit": hash}));
    assert_eq!(show["subject"], "add a");
    // Paths that climb out, or are absolute, are refused with a typed error.
    for (id, m, params) in [
        (10, "files.read", json!({"path": p, "file": "../outside"})),
        (11, "files.read", json!({"path": p, "file": "/etc/passwd"})),
        (12, "files.list", json!({"path": p, "dir": ".."})),
        (13, "git.diff", json!({"path": p, "file": "../outside"})),
        (14, "git.show", json!({"path": p, "commit": "--output=x"})),
    ] {
        let r = call(&mut ws, id, m, params);
        let kind = r["error"]["data"]["type"].as_str().unwrap_or("");
        assert!(kind == "bad_path" || kind == "bad_params", "{m}: {r}");
    }
    // An attached file must be a file of the project.
    let r = call(
        &mut ws,
        20,
        "session.send",
        json!({"path": p, "id": "s1", "text": "hi", "files": ["../outside"]}),
    );
    assert_eq!(r["error"]["data"]["type"], "bad_path", "{r}");
    ws.close(None).unwrap();
}

#[test]
fn a_termination_signal_ends_the_server_even_with_a_holder_attached() {
    terminate_with_a_holder(false);
}

/// The same as the first process of a PID namespace; skipped where bubblewrap cannot run.
#[test]
fn a_termination_signal_ends_a_server_that_is_its_own_namespaces_init() {
    let usable = std::process::Command::new("bwrap")
        .args(["--unshare-pid", "--bind", "/", "/", "true"])
        .status()
        .is_ok_and(|s| s.success());
    if usable {
        terminate_with_a_holder(true);
    }
}

fn terminate_with_a_holder(init_process: bool) {
    let t = T::new();
    let mut w = Web::start_as(&t, init_process);
    let mut ws = w.ws(&format!("http://127.0.0.1:{}", w.port)).unwrap();
    let app = t.p("root/app").canonicalize().unwrap();
    let r = call(&mut ws, 1, "session.start", json!({"path": app}));
    let id = r["result"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{r}"))
        .to_string();
    // Attach never answers until it is detached: wait for its first notice instead.
    let req = json!({"jsonrpc": "2.0", "id": 2, "method": "session.attach", "params": {"path": app, "id": id}});
    ws.send(Message::text(req.to_string())).unwrap();
    loop {
        let Message::Text(m) = ws.read().unwrap() else {
            continue;
        };
        if m.as_str().contains("session.viewers") {
            break;
        }
    }
    let mut pid = w.proc.child.id().to_string();
    if init_process {
        // The child of bubblewrap is the server.
        let kids = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap();
        pid = kids
            .split_whitespace()
            .next()
            .expect("the server")
            .to_string();
    }
    assert!(std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .unwrap()
        .success());
    let end = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if w.proc.child.try_wait().unwrap().is_some() {
            break;
        }
        assert!(
            std::time::Instant::now() < end,
            "prism web outlived SIGTERM by 5 s"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    if init_process {
        // The namespace's other processes go with its init: nothing more to see.
        return;
    }
    // Holders are their own processes: the one this chat opened is still running.
    let state = t.ok_in(&t.p("root/app"), &["session", "list"]);
    t.ok_in(&t.p("root/app"), &["session", "stop", &id]);
    assert!(
        state.contains(&id),
        "the holder should outlive the server: {state}"
    );
}
