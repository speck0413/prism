//! Settings > Remote access from the outside: `prism web start|stop|restart|status` across two
//! processes, pairing a browser By IP, the Tailscale recipe with a fake `tailscale`, and a
//! recipe's command run through a fake password prompt (never a real one).

// Unix only: the fakes are shell scripts.
#![cfg(unix)]

mod common;

use common::*;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};
use tungstenite::client::IntoClientRequest;
use tungstenite::Message;

/// A port nothing listens on now (never 6080).
fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let p = l.local_addr().unwrap().port();
    assert_ne!(p, 6080);
    p
}

fn settings(t: &T, text: &str) {
    let prefs = t.p("state/prefs");
    std::fs::create_dir_all(&prefs).unwrap();
    std::fs::write(prefs.join("prism.toml"), text).unwrap();
}

fn by_ip(t: &T) -> u16 {
    let port = free_port();
    settings(
        t,
        &format!("[remote]\nweb = true\nweb_recipe = \"ip\"\nweb_address = \"127.0.0.1\"\nweb_port = {port}\n"),
    );
    std::fs::create_dir_all(t.p("root/app")).unwrap();
    t.ok_in(&t.p("root/app"), &["init"]);
    port
}

fn start(t: &T) -> Proc {
    let root = t.p("root");
    let mut p = t.spawn(&root, &["web", "start", "--root", root.to_str().unwrap()]);
    p.wait_for("open http");
    p
}

fn exits(p: &mut Proc) -> bool {
    let until = Instant::now() + Duration::from_secs(15);
    while Instant::now() < until {
        if p.child.try_wait().unwrap().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// One HTTP request; the status line, the headers and the body.
fn http(port: u16, req: &str) -> (String, String, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(req.as_bytes()).unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let out = String::from_utf8_lossy(&out).into_owned();
    let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
    let status = head.lines().next().unwrap_or("").to_string();
    (status, head.to_string(), body.to_string())
}

fn get(port: u16, path: &str, cookie: Option<&str>) -> (String, String) {
    let c = cookie.map_or(String::new(), |c| format!("Cookie: {c}\r\n"));
    let (status, _, body) = http(
        port,
        &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{c}\r\n"),
    );
    (status, body)
}

fn pair(port: u16, code: &str) -> (String, String, Value) {
    let body = json!({ "code": code }).to_string();
    let (status, head, body) = http(
        port,
        &format!(
            "POST /api/pair HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nUser-Agent: Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) Safari/604.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    );
    (
        status,
        head,
        serde_json::from_str(&body).unwrap_or(Value::Null),
    )
}

fn ws(
    port: u16,
    origin: &str,
    cookie: Option<&str>,
) -> tungstenite::Result<tungstenite::WebSocket<TcpStream>> {
    let mut req = format!("ws://127.0.0.1:{port}/ws")
        .into_client_request()
        .unwrap();
    req.headers_mut().insert("Origin", origin.parse().unwrap());
    if let Some(c) = cookie {
        req.headers_mut().insert("Cookie", c.parse().unwrap());
    }
    let sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    tungstenite::client::client(req, sock)
        .map(|(ws, _)| ws)
        .map_err(|e| match e {
            tungstenite::HandshakeError::Failure(e) => e,
            tungstenite::HandshakeError::Interrupted(_) => unreachable!(),
        })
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
fn start_status_stop_and_restart_across_two_processes() {
    let t = T::new();
    let port = by_ip(&t);
    let status = t.ok(&["web", "status"]);
    assert!(status.contains("Web app: Stopped"), "{status}");
    let mut first = start(&t);
    let pid = first.child.id();
    // Another Prism sees it held and says by whom.
    let status = t.ok(&["web", "status"]);
    assert!(
        status.contains(&format!("Running in another Prism (pid {pid})")),
        "{status}"
    );
    assert!(
        status.contains(&format!("http://127.0.0.1:{port}/")),
        "{status}"
    );
    assert!(status.contains("pairing code: "), "{status}");
    let again = t.ok(&["web", "start"]);
    assert!(
        again.contains(&format!("already running in another Prism (pid {pid})")),
        "{again}"
    );
    // Stop from the other process: the host is asked, lets go, and the mark keeps it down.
    let stopped = t.ok(&["web", "stop"]);
    assert!(stopped.contains("Web app stopped."), "{stopped}");
    assert!(exits(&mut first), "the host ends once asked to stop");
    assert!(t.ok(&["web", "status"]).contains("Web app: Paused"));
    assert!(t.ok(&["web", "stop"]).contains("was not running"));
    // Start clears the mark; restart from another process moves it there.
    let mut second = start(&t);
    assert!(!t.ok(&["web", "status"]).contains("Paused"));
    let root = t.p("root");
    let mut third = t.spawn(&root, &["web", "restart", "--root", root.to_str().unwrap()]);
    third.wait_for("open http://");
    assert!(exits(&mut second), "restart stopped the old one");
    let status = t.ok(&["web", "status"]);
    assert!(
        status.contains(&format!("(pid {})", third.child.id())),
        "{status}"
    );
    let _ = third.child.kill();
    let _ = third.child.wait();
    // Killed outright: the OS lets the lock go, nobody is said to run it.
    assert!(t.ok(&["web", "status"]).contains("Web app: Stopped"));
}

#[test]
fn another_program_on_the_port_is_named() {
    let t = T::new();
    let port = by_ip(&t);
    let _squatter = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    let status = t.ok(&["web", "status"]);
    assert!(
        status.contains(&format!("Port {port} is used by another program")),
        "{status}"
    );
    let out = t.run(&t.p("root"), &["web", "start"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("used by another program"));
}

#[test]
fn the_old_listen_form_takes_the_lock_and_stops_when_asked() {
    let mut t = T::new();
    std::fs::create_dir_all(t.p("root")).unwrap();
    let mut p = t.spawn(
        &t.p("root"),
        &[
            "web",
            "--listen",
            "127.0.0.1:0",
            "--root",
            t.p("root").to_str().unwrap(),
        ],
    );
    let line = p.wait_for("open http://");
    let url = line
        .trim()
        .trim_start_matches("prism web: open ")
        .to_string();
    // A Tailscale that works, and no [remote] in the settings (its default recipe is Tailscale):
    // the status still names what this server serves, not what the settings would.
    let ts = fake_tailscale(&t);
    t.extra_env
        .push(("PRISM_TAILSCALE".into(), ts.display().to_string()));
    let status = t.ok(&["web", "status"]);
    assert!(status.contains("Running in another Prism"), "{status}");
    assert!(status.contains(&format!("address: {url}")), "{status}");
    assert!(
        status.contains("started with --listen 127.0.0.1:"),
        "{status}"
    );
    assert!(!status.contains("Tailscale"), "{status}");
    assert!(!status.contains("ts.net"), "{status}");
    assert!(!status.contains("restart"), "{status}");
    t.ok(&["web", "stop"]);
    assert!(exits(&mut p));
}

#[test]
fn by_ip_every_endpoint_needs_a_paired_browser() {
    let t = T::new();
    let port = by_ip(&t);
    let mut host = start(&t);
    let line = host.wait_for("pairing code: ");
    let code: String = line
        .split("pairing code: ")
        .nth(1)
        .unwrap()
        .chars()
        .take(7)
        .collect();
    assert!(code.len() == 7 && &code[3..4] == "-", "{line}");
    // Not paired: the pair page instead of the app, and nothing else.
    let (s, body) = get(port, "/", None);
    assert!(
        s.contains("200") && body.contains("Pair this browser"),
        "{body}"
    );
    let (s, _) = get(port, "/api/projects", None);
    assert!(s.contains("401"), "{s}");
    match ws(port, &format!("http://127.0.0.1:{port}"), None) {
        Err(tungstenite::Error::Http(r)) => assert_eq!(r.status(), 401),
        other => panic!("expected 401, got {:?}", other.map(|_| ())),
    }
    // The page's own files load (the pair page needs them).
    assert!(get(port, "/tokens.css", None).0.contains("200"));
    // A wrong code costs a try; another site cannot even try.
    let wrong = if code == "000-000" {
        "111-111"
    } else {
        "000-000"
    };
    let (s, _, v) = pair(port, wrong);
    assert!(s.contains("403"), "{s}");
    assert!(v["error"].as_str().unwrap().contains("4 tries left"), "{v}");
    let (s, _, _) = http(
        port,
        &format!("POST /api/pair HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://evil.example\r\nContent-Length: 2\r\n\r\n{{}}"),
    );
    assert!(s.contains("403"), "{s}");
    // The right code: a long token in an HttpOnly, SameSite=Strict cookie.
    let (s, head, _) = pair(port, &code);
    assert!(s.contains("200"), "{s} {head}");
    let set = head
        .lines()
        .find(|l| l.starts_with("Set-Cookie: "))
        .unwrap()
        .trim_start_matches("Set-Cookie: ")
        .to_string();
    assert!(
        set.contains("HttpOnly") && set.contains("SameSite=Strict"),
        "{set}"
    );
    let cookie = set.split(';').next().unwrap().to_string();
    assert!(
        cookie.starts_with(&format!("prism_pair_{port}=")) && cookie.len() > 64,
        "{cookie}"
    );
    // Used once: the same code pairs nobody else.
    let (_, _, v) = pair(port, &code);
    assert!(
        v["error"].as_str().unwrap().contains("No code is showing"),
        "{v}"
    );
    let (s, body) = get(port, "/", Some(&cookie));
    assert!(
        s.contains("200") && body.contains("apple-mobile-web-app-status-bar-style"),
        "{body}"
    );
    assert!(get(port, "/api/projects", Some(&cookie)).0.contains("200"));
    let mut w = ws(port, &format!("http://127.0.0.1:{port}"), Some(&cookie)).unwrap();
    let o = call(&mut w, 1, "remote.get", json!({}));
    let r = &o["result"];
    // The page talks to the very process that hosts it.
    assert_eq!(r["web"]["status"]["state"], "running_here", "{o}");
    assert_eq!(r["pairing"], true);
    let browsers = r["browsers"].as_array().unwrap();
    assert_eq!(browsers.len(), 1, "{o}");
    assert_eq!(browsers[0]["name"], "iPhone · Safari");
    assert!(t.ok(&["web", "status"]).contains("paired browsers: 1"));
    // A new code from Settings, then Remove: the cookie stops working on the next request.
    let c = call(&mut w, 2, "remote.code", json!({ "service": "web" }));
    assert_eq!(c["result"]["code"].as_str().unwrap().len(), 7, "{c}");
    let id = browsers[0]["id"].as_str().unwrap();
    let f = call(&mut w, 3, "remote.forget", json!({ "id": id }));
    assert_eq!(f["result"]["removed"], true, "{f}");
    assert!(get(port, "/api/projects", Some(&cookie)).0.contains("401"));
    // The socket it was removed on is cut too, not left open with its old permission.
    let _ = w.send(Message::text(
        json!({"jsonrpc": "2.0", "id": 4, "method": "remote.get", "params": {}}).to_string(),
    ));
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        match w.read() {
            Ok(Message::Text(t)) => {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                assert_ne!(v["id"], json!(4), "removed browser got an answer: {v}");
            }
            Ok(_) => {}
            Err(_) => break,
        }
        assert!(Instant::now() < until, "socket stayed open after removal");
    }
    let _ = host.child.kill();
}

#[test]
fn five_wrong_tries_end_the_code() {
    let t = T::new();
    let port = by_ip(&t);
    let mut host = start(&t);
    let line = host.wait_for("pairing code: ");
    let code: String = line
        .split("pairing code: ")
        .nth(1)
        .unwrap()
        .chars()
        .take(7)
        .collect();
    let wrong = if code == "000-000" {
        "111-111"
    } else {
        "000-000"
    };
    for _ in 0..4 {
        pair(port, wrong);
    }
    let (_, _, v) = pair(port, wrong);
    assert!(v["error"].as_str().unwrap().contains("used up"), "{v}");
    let (s, _, _) = pair(port, &code);
    assert!(s.contains("403"), "the right code is no good now: {s}");
    assert!(t.ok(&["web", "status"]).contains("none showing"));
    let _ = host.child.kill();
}

/// A fake `tailscale`: `status --json` says who this computer is; `serve` is written to a log,
/// or refused when `serve-denied` exists.
fn fake_tailscale(t: &T) -> std::path::PathBuf {
    let path = t.p("bin/tailscale");
    let log = t.p("tailscale.log");
    let deny = t.p("serve-denied");
    std::fs::write(
        &path,
        format!(
            "#!/bin/sh\nif [ \"$1\" = status ]; then echo '{{\"BackendState\":\"Running\",\"Self\":{{\"DNSName\":\"devai.tail1.ts.net.\",\"TailscaleIPs\":[\"127.0.0.1\"]}}}}'; exit 0; fi\nif [ -e {deny} ]; then echo 'Access denied: serve config denied. Use sudo tailscale serve or tailscale set --operator=$USER' >&2; exit 1; fi\necho \"$*\" >> {log}\n",
            deny = deny.display(),
            log = log.display()
        ),
    )
    .unwrap();
    make_executable(&path);
    path
}

#[test]
fn over_tailscale_it_listens_on_loopback_and_publishes_with_serve() {
    let mut t = T::new();
    let ts = fake_tailscale(&t);
    t.extra_env
        .push(("PRISM_TAILSCALE".into(), ts.display().to_string()));
    let port = free_port();
    settings(
        &t,
        &format!("[remote]\nweb = true\nweb_recipe = \"tailscale\"\nweb_port = {port}\n"),
    );
    std::fs::create_dir_all(t.p("root")).unwrap();
    let mut host = start(&t);
    let line = host.seen.clone();
    assert!(
        line.contains(&format!("open https://devai.tail1.ts.net:{port}/")),
        "{line}"
    );
    assert!(
        !line.contains("pairing code"),
        "no code over Tailscale: {line}"
    );
    let log = std::fs::read_to_string(t.p("tailscale.log")).unwrap();
    assert!(
        log.contains(&format!(
            "serve --bg --https={port} http://127.0.0.1:{port}"
        )),
        "{log}"
    );
    // The page as Tailscale serves it: its https origin, no pairing.
    let mut w = ws(port, &format!("https://devai.tail1.ts.net:{port}"), None).unwrap();
    let o = call(&mut w, 1, "remote.get", json!({}));
    assert_eq!(
        o["result"]["web"]["address"],
        format!("https://devai.tail1.ts.net:{port}/")
    );
    assert_eq!(o["result"]["pairing"], false);
    assert!(matches!(
        ws(port, &format!("https://evil.ts.net:{port}"), None),
        Err(tungstenite::Error::Http(_))
    ));
    drop(w);
    t.ok(&["web", "stop"]);
    assert!(exits(&mut host));
    let log = std::fs::read_to_string(t.p("tailscale.log")).unwrap();
    assert!(log.contains(&format!("serve --https={port} off")), "{log}");
    // Tailscale wants root: the one-time command, and Prism never runs sudo itself.
    std::fs::write(t.p("serve-denied"), "").unwrap();
    let out = t.run(&t.p("root"), &["web", "start"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("Run: sudo tailscale set --operator="), "{err}");
}

#[test]
fn a_recipe_command_runs_through_the_password_prompt_and_shows_its_result() {
    let mut t = T::new();
    let ts = fake_tailscale(&t);
    let prompt = t.p("bin/fake-prompt");
    let seen = t.p("prompt.log");
    std::fs::write(
        &prompt,
        format!(
            "#!/bin/sh\necho \"$*\" >> {}\necho 'operator set'\n",
            seen.display()
        ),
    )
    .unwrap();
    make_executable(&prompt);
    t.extra_env
        .push(("PRISM_TAILSCALE".into(), ts.display().to_string()));
    t.extra_env
        .push(("PRISM_ELEVATE_WITH".into(), prompt.display().to_string()));
    t.extra_env.push(("USER".into(), "pat".into()));
    settings(&t, "[remote]\nweb_recipe = \"tailscale\"\n");
    let mut rpc = t.spawn(&t.ws(), &["rpc"]);
    rpc.send(r#"{"jsonrpc":"2.0","id":1,"method":"remote.get","params":{}}"#);
    let line = rpc.wait_for(r#""id":1"#);
    let v: Value = serde_json::from_str(&line).unwrap();
    let cmds = v["result"]["commands"].as_array().unwrap();
    assert_eq!(cmds[0]["command"], "tailscale set --operator=pat", "{v}");
    assert_eq!(cmds[0]["admin"], true);
    rpc.send(
        r#"{"jsonrpc":"2.0","id":2,"method":"remote.run","params":{"id":"tailscale-operator"}}"#,
    );
    let line = rpc.wait_for(r#""id":2"#);
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["result"]["ok"], true, "{v}");
    assert_eq!(v["result"]["command"], "tailscale set --operator=pat");
    assert_eq!(v["result"]["output"], "operator set");
    let log = std::fs::read_to_string(&seen).unwrap();
    assert_eq!(log.trim(), "sh -c tailscale set --operator=pat");
    // Settings changes are the user's and land in the user file.
    rpc.send(r#"{"jsonrpc":"2.0","id":3,"method":"remote.set","params":{"key":"web_port","value":7123}}"#);
    let line = rpc.wait_for(r#""id":3"#);
    assert!(line.contains("Port 7123 saved."), "{line}");
    let text = std::fs::read_to_string(t.p("state/prefs/prism.toml")).unwrap();
    assert!(text.contains("web_port = 7123"), "{text}");
    rpc.send(r#"{"jsonrpc":"2.0","id":4,"method":"remote.run","params":{"id":"rm -rf /"}}"#);
    let line = rpc.wait_for(r#""id":4"#);
    assert!(
        line.contains("error"),
        "only the recipe's own commands run: {line}"
    );
}
