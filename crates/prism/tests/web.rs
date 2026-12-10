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
        let root = t.p("root");
        std::fs::create_dir_all(root.join("app")).unwrap();
        t.ok_in(&root.join("app"), &["init"]);
        let mut proc = t.spawn(
            &root,
            &[
                "web",
                "--listen",
                "127.0.0.1:0",
                "--root",
                root.to_str().unwrap(),
            ],
        );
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
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        write!(
            s,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            self.port
        )
        .unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        let out = String::from_utf8_lossy(&out);
        let (head, body) = out.split_once("\r\n\r\n").unwrap();
        (head.to_string(), body.to_string())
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
    let t = T::new();
    let w = Web::start(&t);
    let (head, body) = w.get("/");
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(head.contains("text/html"), "{head}");
    assert!(body.contains("apple-mobile-web-app-capable"), "{body}");
    assert!(body.contains("/manifest.webmanifest"), "{body}");
    for (path, kind) in [
        ("/app.js", "text/javascript"),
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
    assert_eq!(names, ["app"], "{v}");
    assert!(v["context_window"].as_u64().unwrap() > 0);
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
