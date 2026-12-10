//! Web push from the outside: a browser subscribes through `POST /api/push` of `prism web`, a
//! chat answers while nobody watches it, and the session holder posts an encrypted, VAPID-signed
//! message to the browser's push service (here a stub on this computer, which
//! `PRISM_PUSH_LOOPBACK=1` allows). The browser end (decrypting, the service worker, the tap) is
//! in tests/web-e2e/push.cjs.

// Unix only: the fakes are shell scripts.
#![cfg(unix)]

mod common;

use common::*;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::Duration;

/// RFC 8291's example receiver: a real P-256 public key and a 16-byte secret.
const UA_PUBLIC: &str =
    "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
const UA_AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";

struct Posted {
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Posted {
    fn header(&self, name: &str) -> &str {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map_or("", |(_, v)| v.as_str())
    }
}

/// A push service stub: answers 201 to every POST and hands each one over.
fn stub() -> (u16, mpsc::Receiver<Posted>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut first = String::new();
            r.read_line(&mut first).unwrap();
            let mut headers = Vec::new();
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let line = line.trim_end().to_string();
                if line.is_empty() {
                    break;
                }
                let (k, v) = line.split_once(':').unwrap();
                headers.push((k.trim().to_string(), v.trim().to_string()));
            }
            let len: usize = headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                .map_or(0, |(_, v)| v.parse().unwrap());
            let mut body = vec![0u8; len];
            r.read_exact(&mut body).unwrap();
            let mut s = s;
            let _ = s.write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\n\r\n");
            let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
            let _ = tx.send(Posted {
                path,
                headers,
                body,
            });
        }
    });
    (port, rx)
}

fn post(port: u16, origin: &str, body: &Value) -> (String, Value) {
    let body = body.to_string();
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(
        s,
        "POST /api/push HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {origin}\r\nUser-Agent: Mozilla/5.0 (Linux; Android 14) Chrome/130\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
    (
        head.lines().next().unwrap_or("").to_string(),
        serde_json::from_str(body).unwrap_or(Value::Null),
    )
}

fn unb64(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => panic!("not base64url: {s}"),
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

/// One rpc call through `prism rpc`.
fn rpc(t: &T, method: &str) -> Value {
    let mut p = t.spawn(&t.ws(), &["rpc"]);
    p.send(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": {} }).to_string());
    let line = p.wait_for("\"id\":1");
    let v: Value = serde_json::from_str(&line).unwrap();
    v["result"].clone()
}

#[test]
fn a_chat_answered_while_nobody_watches_reaches_the_subscribed_browser() {
    let mut t = T::new();
    t.extra_env.push(("PRISM_PUSH_LOOPBACK".into(), "1".into()));
    let (push_port, posted) = stub();
    let root = t.ws();
    let mut web = t.spawn(
        &root,
        &[
            "web",
            "--listen",
            "127.0.0.1:0",
            "--root",
            root.to_str().unwrap(),
        ],
    );
    let line = web.wait_for("open http://127.0.0.1:");
    let port: u16 = line
        .rsplit(':')
        .next()
        .unwrap()
        .trim_end_matches('/')
        .parse()
        .unwrap();
    let origin = format!("http://127.0.0.1:{port}");
    let endpoint = format!("http://127.0.0.1:{push_port}/push/browser-1");
    let sub = json!({ "subscription": { "endpoint": endpoint, "keys": { "p256dh": UA_PUBLIC, "auth": UA_AUTH } } });

    // Another site cannot subscribe; nor can a push service that is not a known one.
    let (status, _) = post(port, "http://evil.example", &sub);
    assert!(status.contains("403"), "{status}");
    let evil = json!({ "subscription": { "endpoint": "https://evil.example/x", "keys": { "p256dh": UA_PUBLIC, "auth": UA_AUTH } } });
    let (status, v) = post(port, &origin, &evil);
    assert!(status.contains("400"), "{status}");
    assert!(
        v["error"]
            .as_str()
            .unwrap()
            .contains("not one Prism sends to"),
        "{v}"
    );

    let (status, v) = post(port, &origin, &sub);
    assert!(status.contains("200"), "{status} {v}");
    let id = v["id"].as_str().unwrap().to_string();

    // Settings sees the browser and the key; the key pair lives in the user settings folder.
    let got = rpc(&t, "push.get");
    assert_eq!(got["browsers"][0]["id"], id.as_str(), "{got}");
    assert_eq!(got["browsers"][0]["name"], "Android · Chrome");
    assert!(
        got["browsers"][0].get("endpoint").is_none(),
        "no endpoint is shown"
    );
    assert_eq!(got["kinds"].as_array().unwrap().len(), 3);
    let key = got["key"].as_str().unwrap().to_string();
    let file = t.p("state/prefs/push/vapid.json");
    assert!(file.is_file());
    assert!(!std::fs::read_to_string(&file).unwrap().is_empty());
    assert!(!root.join(".prism/push").exists(), "nothing in the project");

    // A chat answers with nobody attached: one notification, encrypted and signed.
    let id_s = t.start();
    t.inbox(&root, &id_s, r#"{"text":"hello"}"#);
    t.wait_text(&root, &id_s, "echo hello");
    let p = posted
        .recv_timeout(Duration::from_secs(20))
        .expect("a push arrived");
    assert_eq!(p.path, "/push/browser-1");
    assert_eq!(p.header("Content-Encoding"), "aes128gcm");
    assert_eq!(p.header("TTL"), "86400");
    assert_eq!(p.header("Urgency"), "normal");
    // aes128gcm: salt, record size 4096, the sender's 65-byte key, one record.
    assert_eq!(&p.body[16..20], &4096u32.to_be_bytes());
    assert_eq!(p.body[20], 65);
    assert_eq!(p.body[21], 4);
    assert!(p.body.len() > 86 + 17);
    // VAPID: the token verifies with the key the browser subscribed with, for this origin.
    let auth = p.header("Authorization");
    let (t_part, k_part) = auth
        .strip_prefix("vapid t=")
        .and_then(|r| r.split_once(", k="))
        .expect("vapid t=..., k=...");
    assert_eq!(k_part, key);
    let parts: Vec<&str> = t_part.split('.').collect();
    let claims: Value = serde_json::from_slice(&unb64(parts[1])).unwrap();
    assert_eq!(claims["aud"], format!("http://127.0.0.1:{push_port}"));
    assert!(claims["sub"].as_str().unwrap().starts_with("mailto:"));
    let vk = ring::signature::UnparsedPublicKey::new(
        &ring::signature::ECDSA_P256_SHA256_FIXED,
        unb64(&key),
    );
    vk.verify(
        format!("{}.{}", parts[0], parts[1]).as_bytes(),
        &unb64(parts[2]),
    )
    .expect("the VAPID signature verifies");

    // "Finished" off: the next answer sends nothing.
    let mut p2 = t.spawn(&root, &["rpc"]);
    p2.send(&json!({ "jsonrpc": "2.0", "id": 1, "method": "push.set", "params": { "kind": "finished", "on": false } }).to_string());
    p2.wait_for("Finished notifications are off");
    t.inbox(&root, &id_s, r#"{"text":"again"}"#);
    t.wait_text(&root, &id_s, "echo again");
    assert!(posted.recv_timeout(Duration::from_secs(2)).is_err());

    // Send test ignores the switches; turning it off ends it.
    let sent = rpc(&t, "push.test");
    assert_eq!(sent["sent"], 1, "{sent}");
    assert!(posted.recv_timeout(Duration::from_secs(10)).is_ok());
    let (status, v) = post(port, &origin, &json!({ "off": id }));
    assert!(
        status.contains("200") && v["removed"] == true,
        "{status} {v}"
    );
    assert_eq!(rpc(&t, "push.test")["sent"], 0);
    let _ = web.child.kill();
    let _ = web.child.wait();
}
