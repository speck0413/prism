//! `prism web`: the phone and browser front end. A small synchronous HTTP server (std only) serves
//! the embedded page and upgrades `/ws` to a WebSocket; every WebSocket connection runs its own
//! `rpc::serve_io_in`, one protocol line per text frame both ways (see docs/REMOTE.md). No async
//! runtime: one thread per connection owns its socket and moves lines between the socket and two
//! channels. `/api/projects` lists the projects under `--root` for the dashboard.
//!
//! Hosted from Settings > Remote access (`prism web start`, or a window), the server follows a
//! recipe (`prism_core::access::recipe`): which page origins it accepts, and, By IP and By
//! hostname, pairing: a browser without its token cookie gets the "Pair this browser" page and
//! every `/ws` and `/api/*` request is refused until it types the code shown on this computer.

use anyhow::{anyhow, bail, Context as _, Result};
use prism_core::access::pairing::{self, Tried};
use prism_core::access::recipe::Origins;
use prism_core::registry::Registry;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;
use tungstenite::protocol::{Role, WebSocket};
use tungstenite::Message;

/// How long a socket read waits before the connection thread looks for lines to send.
const POLL: Duration = Duration::from_millis(20);
/// Headers must arrive within this.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HEADER: usize = 16 * 1024;
/// The biggest file one upload takes.
const MAX_UPLOAD: usize = prism_core::attachments::MAX;
/// How long an upload may take to arrive in full.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);
/// The biggest pairing request.
const MAX_PAIR_BODY: usize = 1024;
/// The biggest push subscription (an endpoint URL and two keys).
const MAX_PUSH_BODY: usize = 4096;
/// A paired browser's cookie lasts about 400 days (browsers cap it there) and is renewed on use.
const COOKIE_AGE: u64 = 400 * 86400;

/// The page a browser that has not paired gets instead of the app.
const PAIR_PAGE: &[u8] = include_bytes!("web/pair.html");

/// The page, embedded: plain HTML, CSS and JavaScript, no build step. The tokens and base styles
/// are the house-style kit's own files, so the colours match the desktop app.
const FILES: &[(&str, &str, &[u8])] = &[
    (
        "/",
        "text/html; charset=utf-8",
        include_bytes!("web/index.html"),
    ),
    (
        "/app.js",
        "text/javascript; charset=utf-8",
        include_bytes!("web/app.js"),
    ),
    (
        "/viewer.js",
        "text/javascript; charset=utf-8",
        include_bytes!("web/viewer.js"),
    ),
    (
        "/board.js",
        "text/javascript; charset=utf-8",
        include_bytes!("web/board.js"),
    ),
    (
        "/app.css",
        "text/css; charset=utf-8",
        include_bytes!("web/app.css"),
    ),
    (
        "/tokens.css",
        "text/css; charset=utf-8",
        include_bytes!("../../prism-core/src/defaults/design/tokens.css"),
    ),
    (
        "/base.css",
        "text/css; charset=utf-8",
        include_bytes!("../../prism-core/src/defaults/design/base.css"),
    ),
    // highlight.js 11.11.1, its "common" build (BSD-3-Clause, web/vendor/highlight.LICENSE),
    // vendored so the app colours code offline; never fetched from a CDN.
    (
        "/vendor/highlight.min.js",
        "text/javascript; charset=utf-8",
        include_bytes!("web/vendor/highlight.min.js"),
    ),
    // pdf.js 6.5.438, its legacy build (Apache-2.0, web/vendor/pdfjs/LICENSE): the viewer
    // loads it only when a PDF opens, to show every page (iOS shows a PDF frame's first page only).
    (
        "/vendor/pdfjs/pdf.min.mjs",
        "text/javascript; charset=utf-8",
        include_bytes!("web/vendor/pdfjs/pdf.min.mjs"),
    ),
    (
        "/vendor/pdfjs/pdf.worker.min.mjs",
        "text/javascript; charset=utf-8",
        include_bytes!("web/vendor/pdfjs/pdf.worker.min.mjs"),
    ),
    (
        "/vendor/pdfjs/LICENSE",
        "text/plain; charset=utf-8",
        include_bytes!("web/vendor/pdfjs/LICENSE"),
    ),
    (
        "/sw.js",
        "text/javascript; charset=utf-8",
        include_bytes!("web/sw.js"),
    ),
    (
        "/manifest.webmanifest",
        "application/manifest+json",
        include_bytes!("web/manifest.webmanifest"),
    ),
    ("/icon.svg", "image/svg+xml", include_bytes!("web/icon.svg")),
    (
        "/icon-180.png",
        "image/png",
        include_bytes!("web/icon-180.png"),
    ),
    (
        "/icon-512.png",
        "image/png",
        include_bytes!("web/icon-512.png"),
    ),
];

pub struct Options {
    pub listen: String,
    pub root: Option<String>,
    pub any: bool,
}

/// The address to listen on: a numeric `ADDR:PORT`, never every interface unless `any`.
pub fn check_listen(listen: &str, any: bool) -> Result<SocketAddr> {
    let addr: SocketAddr = listen.parse().map_err(|_| {
        anyhow!("--listen takes ADDRESS:PORT with a numeric address, like 100.64.0.1:6080, not {listen:?}")
    })?;
    let addr = SocketAddr::new(addr.ip().to_canonical(), addr.port());
    if addr.ip().is_unspecified() && !any {
        bail!("refusing to listen on {addr}: that is every network interface. Give one address (your tailnet address, say) or add --any");
    }
    Ok(addr)
}

/// What a running server checks every request against.
pub struct Ctx {
    /// The folder whose projects the dashboard lists.
    pub root: PathBuf,
    /// The page origins it accepts.
    pub origins: Origins,
    /// Browsers must pair first (By IP, By hostname): the cookie's name.
    pub pairing: Option<String>,
    /// Errors go to stderr (not when a terminal app hosts it: it draws there).
    pub log: bool,
}

/// The folder `--root` names, or the current one.
pub fn root_dir(root: Option<&str>) -> Result<PathBuf> {
    let root = match root {
        Some(r) => PathBuf::from(r),
        None => std::env::current_dir()?,
    };
    root.canonicalize()
        .with_context(|| format!("--root {} is not a folder", root.display()))
}

/// The cookie a paired browser keeps, per port (a cookie is shared by every port of a host).
pub fn cookie_name(port: u16) -> String {
    format!("prism_pair_{port}")
}

/// `prism web --listen ADDR:PORT`: serve as before (no pairing, address origins only). It takes
/// the host lock when it is free, so Settings shows it as running in another Prism and Stop
/// there ends it.
pub fn serve(opts: &Options) -> Result<()> {
    use prism_core::access::host::{LockInfo, Place};
    use prism_core::access::Service;
    let addr = check_listen(&opts.listen, opts.any)?;
    let root = root_dir(opts.root.as_deref())?;
    let listener = TcpListener::bind(addr).with_context(|| format!("cannot listen on {addr}"))?;
    let local = listener.local_addr()?;
    let place = Place::state();
    let info = LockInfo::new(
        local.port(),
        local.to_string(),
        prism_core::access::LISTEN.into(),
    );
    let held = place.acquire(Service::Web, &info).ok().flatten();
    println!("prism web: open http://{local}/");
    let _ = std::io::stdout().flush();
    let stop = Arc::new(AtomicBool::new(false));
    {
        let stop = stop.clone();
        crate::hosting::on_termination(move || stop.store(true, Ordering::SeqCst));
    }
    if held.is_some() {
        crate::hosting::watch_stop(place, Service::Web, stop.clone());
    }
    let ctx = Arc::new(Ctx {
        root,
        origins: Origins::default(),
        pairing: None,
        log: true,
    });
    run(listener, ctx, &stop);
    drop(held);
    Ok(())
}

/// Answer connections on `listener` until `stop` is set.
pub fn run(listener: TcpListener, ctx: Arc<Ctx>, stop: &AtomicBool) {
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((sock, _)) => {
                if sock.set_nonblocking(false).is_err() {
                    continue;
                }
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    if let Err(e) = handle(sock, &ctx) {
                        if ctx.log {
                            eprintln!("prism web: {e:#}");
                        }
                    }
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

struct Request {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn read_request(r: &mut impl BufRead) -> Result<Option<Request>> {
    let mut first = String::new();
    if r.read_line(&mut first)? == 0 {
        return Ok(None);
    }
    let mut parts = first.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        bail!("bad request line");
    };
    if method != "GET" && method != "HEAD" && method != "POST" {
        bail!("method {method} not allowed");
    }
    let method = method.to_string();
    let query = target
        .split('#')
        .next()
        .and_then(|t| t.split_once('?'))
        .map_or(String::new(), |(_, q)| q.to_string());
    let path = target.split(['?', '#']).next().unwrap_or("/").to_string();
    let mut headers = Vec::new();
    let mut size = first.len();
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            bail!("connection closed in the headers");
        }
        size += line.len();
        if size > MAX_HEADER {
            bail!("headers too large");
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    Ok(Some(Request {
        method,
        path,
        query,
        headers,
    }))
}

fn respond(sock: &mut TcpStream, status: &str, ctype: &str, body: &[u8]) -> Result<()> {
    respond_with(sock, status, ctype, "", body)
}

/// `extra` is more header lines, each ending in CRLF.
fn respond_with(
    sock: &mut TcpStream,
    status: &str,
    ctype: &str,
    extra: &str,
    body: &[u8],
) -> Result<()> {
    write!(
        sock,
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nX-Content-Type-Options: nosniff\r\n{extra}Connection: close\r\n\r\n",
        body.len()
    )?;
    sock.write_all(body)?;
    sock.flush()?;
    Ok(())
}

/// The value of cookie `name` in a request.
fn cookie<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    req.headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("Cookie"))
        .flat_map(|(_, v)| v.split(';'))
        .find_map(|kv| {
            let (k, v) = kv.trim().split_once('=')?;
            (k == name).then_some(v)
        })
}

fn handle(mut sock: TcpStream, ctx: &Ctx) -> Result<()> {
    sock.set_read_timeout(Some(HEADER_TIMEOUT))?;
    let mut reader = BufReader::new(sock.try_clone()?);
    let Some(req) = read_request(&mut reader)? else {
        return Ok(());
    };
    let root = ctx.root.as_path();
    if let Some(rest) = req.path.strip_prefix("/view/") {
        return view_file(&mut sock, &req, rest);
    }
    let mut paired = None;
    if let Some(name) = &ctx.pairing {
        if req.path == "/api/pair" {
            return pair(&mut sock, &mut reader, &req, ctx, name);
        }
        let store = pairing::Store::state();
        paired = cookie(&req, name)
            .and_then(|t| store.check(t))
            .map(|id| (store, id));
        if paired.is_none() {
            if req.path == "/ws" || req.path.starts_with("/api/") {
                return respond(
                    &mut sock,
                    "401 Unauthorized",
                    "application/json",
                    br#"{"error":"pair","message":"This browser is not paired yet."}"#,
                );
            }
            if req.path == "/" {
                return respond(&mut sock, "200 OK", "text/html; charset=utf-8", PAIR_PAGE);
            }
        }
    }
    if req.path == "/ws" {
        return websocket(sock, reader, &req, ctx, paired);
    }
    if req.path == "/api/push" {
        return push(&mut sock, &mut reader, &req, ctx);
    }
    if req.path == "/api/upload" {
        return upload(&mut sock, &mut reader, &req, ctx);
    }
    if req.path == "/api/file" {
        return uploaded(&mut sock, &req, root);
    }
    if req.path == "/api/preview" {
        return preview(&mut sock, &req, root);
    }
    if req.path == "/api/view" {
        return view_start(&mut sock, &req, root);
    }
    // A share that no service worker took (the app was never opened here, or the browser
    // keeps none): back to the app, which says so.
    if req.method == "POST" && req.path == "/share" {
        // Read the body first, or the browser sees a broken connection instead of the redirect.
        let len: u64 = req
            .header("Content-Length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        sock.set_read_timeout(Some(UPLOAD_TIMEOUT))?;
        std::io::copy(
            &mut (&mut reader).take(len.min(64 << 20)),
            &mut std::io::sink(),
        )?;
        return respond_with(
            &mut sock,
            "303 See Other",
            "text/plain; charset=utf-8",
            "Location: /?share=lost\r\n",
            b"",
        );
    }
    if req.method == "POST" {
        return respond(
            &mut sock,
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            b"not allowed",
        );
    }
    if req.path == "/api/projects" {
        let body = projects(root).to_string();
        return respond(&mut sock, "200 OK", "application/json", body.as_bytes());
    }
    match FILES.iter().find(|(p, ..)| *p == req.path) {
        Some(("/app.js", ctype, body)) => {
            let labels = chat_words();
            let mut js = format!("'use strict';\nconst chatWords = {labels};\n").into_bytes();
            js.extend_from_slice(body);
            respond(&mut sock, "200 OK", ctype, &js)
        }
        Some((_, ctype, body)) => respond(&mut sock, "200 OK", ctype, body),
        None => respond(
            &mut sock,
            "404 Not Found",
            "text/plain; charset=utf-8",
            b"not found",
        ),
    }
}

fn chat_words() -> Value {
    let words = prism_core::attachments::words;
    json!({
        "ask": words("chat_ask_project"),
        "retry": words("attach_retry"),
        "limits": words("attach_limits"),
        "fix": words("attach_fix"),
        "sends": words("attach_sends_when_done"),
        "stop": words("attach_stop"),
        "install": &*prism_core::checkup::INSTALL_GUIDE,
        "empty": words("web_projects_empty"),
        "where": words("web_projects_where"),
    })
}

/// Whether a WebSocket or upload request comes from this page (see `Origins::allows`).
fn same_origin(req: &Request, ctx: &Ctx) -> bool {
    ctx.origins.allows(req.header("Origin"), req.header("Host"))
}

/// `POST /api/pair` with `{"code": "123-456"}`: a right code gives the browser its token cookie.
fn pair(
    sock: &mut TcpStream,
    reader: &mut BufReader<TcpStream>,
    req: &Request,
    ctx: &Ctx,
    cookie_name: &str,
) -> Result<()> {
    let say = |sock: &mut TcpStream, status: &str, text: &str| {
        respond(
            sock,
            status,
            "application/json",
            json!({ "error": text }).to_string().as_bytes(),
        )
    };
    if req.method != "POST" {
        return say(sock, "405 Method Not Allowed", "Pair with POST.");
    }
    if !same_origin(req, ctx) {
        return say(sock, "403 Forbidden", "wrong origin");
    }
    let len = req
        .header("Content-Length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if len == 0 || len > MAX_PAIR_BODY {
        return say(sock, "400 Bad Request", "Type the code.");
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let typed = v["code"].as_str().unwrap_or("");
    let agent = req.header("User-Agent").unwrap_or("");
    match pairing::Store::state().try_code(typed, agent)? {
        Tried::Paired { token, .. } => {
            let extra = format!(
                "Set-Cookie: {cookie_name}={token}; Path=/; Max-Age={COOKIE_AGE}; HttpOnly; SameSite=Strict\r\n"
            );
            respond_with(sock, "200 OK", "application/json", &extra, br#"{"ok":true}"#)
        }
        Tried::Wrong { tries_left: 0 } => say(
            sock,
            "403 Forbidden",
            "That code is used up after 5 wrong tries. Show a new code on the computer (Settings > Remote access) and type that one.",
        ),
        Tried::Wrong { tries_left } => say(
            sock,
            "403 Forbidden",
            &format!(
                "That code is not right. {tries_left} {} left.",
                if tries_left == 1 { "try" } else { "tries" }
            ),
        ),
        Tried::NoCode => say(
            sock,
            "403 Forbidden",
            "No code is showing on the computer. Open Settings > Remote access there (or run prism web status) to get one.",
        ),
    }
}

/// `POST /api/push`: this browser turns notifications on (`{"subscription": {endpoint, keys:
/// {p256dh, auth}}}`, the browser's own `PushSubscription` as JSON) or off (`{"off": id}`). A
/// paired browser's subscription is tied to it, so removing the browser ends its notifications.
fn push(
    sock: &mut TcpStream,
    reader: &mut BufReader<TcpStream>,
    req: &Request,
    ctx: &Ctx,
) -> Result<()> {
    let say = |sock: &mut TcpStream, status: &str, text: &str| {
        respond(
            sock,
            status,
            "application/json",
            json!({ "error": text }).to_string().as_bytes(),
        )
    };
    if req.method != "POST" {
        return say(sock, "405 Method Not Allowed", "Use POST.");
    }
    if !same_origin(req, ctx) {
        return say(sock, "403 Forbidden", "wrong origin");
    }
    let len = req
        .header("Content-Length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if len == 0 || len > MAX_PUSH_BODY {
        return say(sock, "400 Bad Request", "That is not a subscription.");
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let store = prism_core::push::Store::user();
    if let Some(id) = v["off"].as_str() {
        let gone = store.remove(id)?;
        return respond(
            sock,
            "200 OK",
            "application/json",
            json!({ "removed": gone }).to_string().as_bytes(),
        );
    }
    let s = &v["subscription"];
    let (Some(endpoint), Some(key), Some(auth)) = (
        s["endpoint"].as_str(),
        s["keys"]["p256dh"].as_str(),
        s["keys"]["auth"].as_str(),
    ) else {
        return say(sock, "400 Bad Request", "That is not a subscription.");
    };
    let browser = ctx
        .pairing
        .as_ref()
        .and_then(|name| cookie(req, name))
        .and_then(|t| pairing::Store::state().check(t))
        .unwrap_or_default();
    let agent = req.header("User-Agent").unwrap_or("");
    match store.add(endpoint, key, auth, &browser, agent) {
        Ok(id) => respond(
            sock,
            "200 OK",
            "application/json",
            json!({ "id": id }).to_string().as_bytes(),
        ),
        Err(e) => say(sock, "400 Bad Request", &format!("{e:#}")),
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 3 <= b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("");
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_value(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| percent_decode(v))
    })
}

/// Whether a real path is inside the root or the home folder.
fn inside_shared(p: &Path, root: &Path) -> bool {
    shared_folders(root).iter().any(|s| p.starts_with(s))
}

/// The real root of every project the page lists: the registered local projects and the ones
/// added from the page, less the ones taken off the list.
fn registered_roots() -> Vec<PathBuf> {
    let listed = crate::projrpc::Listed::load();
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let hidden: Vec<PathBuf> = listed.hidden.iter().map(|h| real(Path::new(h))).collect();
    Registry::user()
        .list()
        .into_iter()
        .filter(|e| !e.is_remote())
        .map(|e| e.path)
        .chain(listed.added.iter().cloned())
        .map(|p| real(Path::new(&p)))
        .filter(|p| !hidden.contains(p))
        .collect()
}

/// The project of a request's `path`: one under `root` or the home folder, or one the page lists
/// (a registered project anywhere). Its files are only ever the project's own folder.
fn project(req: &Request, root: &Path) -> Option<prism_core::workspace::Workspace> {
    let project = query_value(&req.query, "path").unwrap_or_default();
    let p = Path::new(&project).canonicalize().ok()?;
    let ws = prism_core::workspace::Workspace::find(&p).ok()?;
    let r = ws.root.canonicalize().ok()?;
    let shared = inside_shared(&p, root) && inside_shared(&r, root);
    (shared || (p.starts_with(&r) && registered_roots().contains(&r))).then_some(ws)
}

/// Whether a project path may be served to the page: any file of the project, but under `.prism`
/// only a chat's uploads (a draft or a saved one) and the text copies of documents.
fn servable(file: &str) -> bool {
    let file = file.trim_start_matches('/');
    if !file.starts_with(".prism/") {
        return true;
    }
    let parts = file.split('/').count();
    (file.starts_with(".prism/uploads/") && parts == 4)
        || prism_core::attachments::stored(file)
        || file.starts_with(".prism/converted/")
}

/// The project and file of a request from this app's own page (another site's request, made with
/// `Sec-Fetch-Site`, gets nothing), and the file's real path inside the project.
fn project_file(
    req: &Request,
    root: &Path,
) -> Option<(prism_core::workspace::Workspace, String, PathBuf)> {
    let cross = req
        .header("Sec-Fetch-Site")
        .is_some_and(|v| !matches!(v, "same-origin" | "none"));
    if req.method != "GET" || cross {
        return None;
    }
    let (ws, file) = (project(req, root)?, query_value(&req.query, "file")?);
    if !servable(&file) {
        return None;
    }
    let path = prism_core::viewer::confined(&ws.root, &file).filter(|p| {
        !file.trim_start_matches('/').starts_with(".prism/")
            || ws
                .root
                .canonicalize()
                .is_ok_and(|r| r.join(file.trim_start_matches('/')) == *p)
    })?;
    Some((ws, file, path))
}

/// The `Content-Disposition` of a saved file: its name, plain (ASCII only) and as RFC 5987.
fn attachment(file: &str) -> String {
    let name = file.rsplit('/').next().unwrap_or(file);
    let plain: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .map(|c| {
            if matches!(c, '"' | '\\' | '%') {
                '_'
            } else {
                c
            }
        })
        .collect();
    format!(
        "Content-Disposition: attachment; filename=\"{plain}\"; filename*=UTF-8''{}\r\n",
        encode_path(name)
    )
}

/// The bytes a `Range: bytes=…` header asks for out of `len`: `None` for no (or a many-part)
/// range, `Some(None)` when it cannot be met, else the first and last byte.
fn byte_range(header: Option<&str>, len: u64) -> Option<Option<(u64, u64)>> {
    let spec = header?.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let (first, last) = match (a.trim(), b.trim()) {
        ("", n) => {
            let n: u64 = n.parse().ok()?;
            (len.saturating_sub(n), len.checked_sub(1)?)
        }
        (a, "") => (a.parse().ok()?, len.checked_sub(1)?),
        (a, b) => (
            a.parse().ok()?,
            b.parse::<u64>().ok()?.min(len.saturating_sub(1)),
        ),
    };
    Some((first <= last && first < len).then_some((first, last)))
}

/// `GET /api/file?path=PROJECT&file=REL[&download=1]`: a file of the project, from this app's own
/// page, with its type (a picture's thumbnail, a video or a PDF to show). The same check as the
/// viewer's (`viewer::confined`, a project this page lists). It runs under a sandbox policy, so a
/// page opened on its own has no rights here. With `download=1` it is a download with the file's
/// name (Save). Byte ranges are served, which iOS needs to play audio and video.
fn uploaded(sock: &mut TcpStream, req: &Request, root: &Path) -> Result<()> {
    let no = |sock: &mut TcpStream| {
        respond(
            sock,
            "404 Not Found",
            "text/plain; charset=utf-8",
            b"not found",
        )
    };
    let Some((_, file, path)) = project_file(req, root) else {
        return no(sock);
    };
    let size = std::fs::metadata(&path)
        .map(|m| m.len())
        .unwrap_or(u64::MAX);
    if size > prism_core::viewer::MAX_FILE {
        return no(sock);
    }
    let Ok(body) = std::fs::read(&path) else {
        return no(sock);
    };
    let mut extra = String::from(
        "Content-Security-Policy: sandbox\r\nReferrer-Policy: no-referrer\r\nAccept-Ranges: bytes\r\n",
    );
    if query_value(&req.query, "download").is_some_and(|v| v == "1") {
        extra.push_str(&attachment(&file));
    }
    let ctype = prism_core::viewer::content_type(&file);
    let len = body.len() as u64;
    match byte_range(req.header("Range"), len) {
        Some(Some((first, last))) => {
            extra.push_str(&format!("Content-Range: bytes {first}-{last}/{len}\r\n"));
            respond_with(
                sock,
                "206 Partial Content",
                ctype,
                &extra,
                &body[first as usize..=last as usize],
            )
        }
        Some(None) => {
            extra.push_str(&format!("Content-Range: bytes */{len}\r\n"));
            respond_with(
                sock,
                "416 Range Not Satisfiable",
                "text/plain; charset=utf-8",
                &extra,
                b"",
            )
        }
        None => respond_with(sock, "200 OK", ctype, &extra, &body),
    }
}

/// `GET /api/preview?path=PROJECT&file=REL`: a document's text as Markdown (docx, xlsx, pptx and
/// the like), from the copy kept beside it or under `.prism/converted`, or converted now.
fn preview(sock: &mut TcpStream, req: &Request, root: &Path) -> Result<()> {
    let text = project_file(req, root).and_then(|(ws, file, _)| {
        prism_core::attachments::preview(&ws, file.trim_start_matches('/')).ok()
    });
    match text {
        Some(t) => respond_with(
            sock,
            "200 OK",
            "text/plain; charset=utf-8",
            "Referrer-Policy: no-referrer\r\n",
            t.as_bytes(),
        ),
        None => respond(
            sock,
            "404 Not Found",
            "text/plain; charset=utf-8",
            b"not found",
        ),
    }
}

// ---- the viewer: a project's HTML (and what it links to) in a sandbox ----

/// How long a viewer link works.
const VIEW_TTL: Duration = Duration::from_secs(3600);
/// The most viewer links kept at once (the oldest go first).
const VIEW_MAX: usize = 256;

/// The viewer links handed out: a random token, the project folder it opens, when.
fn views() -> &'static std::sync::Mutex<Vec<(String, PathBuf, std::time::Instant)>> {
    static V: std::sync::OnceLock<std::sync::Mutex<Vec<(String, PathBuf, std::time::Instant)>>> =
        std::sync::OnceLock::new();
    V.get_or_init(Default::default)
}

/// Each path segment percent-encoded (`/` kept).
fn encode_path(rel: &str) -> String {
    rel.split('/')
        .map(|seg| {
            seg.bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                        (b as char).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// `GET /api/view?path=PROJECT&file=REL`, from this app's own page (an iframe or "Open in
/// browser"): a redirect to `/view/TOKEN/REL`. The token opens that project's files read-only for
/// an hour, so the page's own links (styles, pictures, other pages) work in the sandbox, which
/// carries no cookie. Another site's request (`Sec-Fetch-Site`) gets nothing.
fn view_start(sock: &mut TcpStream, req: &Request, root: &Path) -> Result<()> {
    let no = |sock: &mut TcpStream| {
        respond(
            sock,
            "404 Not Found",
            "text/plain; charset=utf-8",
            b"not found",
        )
    };
    let cross = req
        .header("Sec-Fetch-Site")
        .is_some_and(|v| !matches!(v, "same-origin" | "none"));
    if req.method != "GET" || cross {
        return no(sock);
    }
    let (Some(ws), Some(file)) = (project(req, root), query_value(&req.query, "file")) else {
        return no(sock);
    };
    let file = file.trim_start_matches('/').to_string();
    if prism_core::viewer::confined(&ws.root, &file).is_none() {
        return no(sock);
    }
    let token = prism_core::secure::hex(&prism_core::secure::random(16)?);
    {
        let mut v = views().lock().unwrap_or_else(|e| e.into_inner());
        v.retain(|(_, _, at)| at.elapsed() < VIEW_TTL);
        if v.len() >= VIEW_MAX {
            v.remove(0);
        }
        v.push((token.clone(), ws.root.clone(), std::time::Instant::now()));
    }
    let location = format!("/view/{token}/{}", encode_path(&file));
    respond_with(
        sock,
        "302 Found",
        "text/plain; charset=utf-8",
        &format!("Location: {location}\r\nReferrer-Policy: no-referrer\r\n"),
        b"",
    )
}

/// `GET /view/TOKEN/REL`: a file of the project the token opens. Served with a sandbox policy,
/// so even opened on its own the page runs in an origin of its own: it cannot read this app's
/// cookies or call its API.
fn view_file(sock: &mut TcpStream, req: &Request, rest: &str) -> Result<()> {
    let no = |sock: &mut TcpStream| {
        respond(
            sock,
            "404 Not Found",
            "text/plain; charset=utf-8",
            b"not found",
        )
    };
    if req.method != "GET" && req.method != "HEAD" {
        return no(sock);
    }
    let Some((token, rel)) = rest.split_once('/') else {
        return no(sock);
    };
    let root = {
        let v = views().lock().unwrap_or_else(|e| e.into_inner());
        v.iter()
            .find(|(t, _, at)| t == token && at.elapsed() < VIEW_TTL)
            .map(|(_, r, _)| r.clone())
    };
    let Some(root) = root else { return no(sock) };
    let rel = percent_decode(&rel.replace('+', "%2B"));
    let Some(abs) = prism_core::viewer::confined(&root, &rel) else {
        return no(sock);
    };
    let size = std::fs::metadata(&abs).map(|m| m.len()).unwrap_or(u64::MAX);
    if size > prism_core::viewer::MAX_FILE {
        return no(sock);
    }
    let body = std::fs::read(&abs)?;
    respond_with(
        sock,
        "200 OK",
        prism_core::viewer::content_type(&rel),
        "Content-Security-Policy: sandbox allow-scripts\r\nReferrer-Policy: no-referrer\r\n",
        if req.method == "HEAD" { b"" } else { &body },
    )
}

/// Stage an upload for session.send and answer with its
/// project-relative path. Same origin check as the WebSocket; one file per request.
fn upload(
    sock: &mut TcpStream,
    reader: &mut BufReader<TcpStream>,
    req: &Request,
    ctx: &Ctx,
) -> Result<()> {
    let root = ctx.root.as_path();
    let say = |sock: &mut TcpStream, status: &str, text: &str| {
        respond(
            sock,
            status,
            "application/json",
            json!({ "error": text }).to_string().as_bytes(),
        )
    };
    if req.method != "POST" {
        return say(sock, "405 Method Not Allowed", "Upload with POST.");
    }
    if !same_origin(req, ctx) {
        return say(sock, "403 Forbidden", "wrong origin");
    }
    // A staged file's conversion: how far it is (`status`), or stop it (`cancel`).
    for (key, stop) in [("status", false), ("cancel", true)] {
        let Some(path) = query_value(&req.query, key) else {
            continue;
        };
        let Some(ws) = project(req, root) else {
            return say(sock, "404 Not Found", "That project is not here.");
        };
        if stop {
            prism_core::attachments::cancel(&ws, &path);
        }
        let body = conversion(prism_core::attachments::status(&ws, &path));
        return respond(
            sock,
            "200 OK",
            "application/json",
            body.to_string().as_bytes(),
        );
    }
    if let Some(path) = query_value(&req.query, "discard") {
        if let Some(ws) = project(req, root) {
            if prism_core::attachments::discard(&ws, &path).is_ok() {
                return respond(sock, "200 OK", "application/json", b"{}");
            }
        }
        return say(
            sock,
            "404 Not Found",
            &prism_core::attachments::words("attach_failed"),
        );
    }
    let len = req
        .header("Content-Length")
        .and_then(|v| v.parse::<usize>().ok());
    let Some(len) = len else {
        return say(sock, "411 Length Required", "The file's size is missing.");
    };
    if len > MAX_UPLOAD {
        return say(
            sock,
            "413 Payload Too Large",
            "That file is over 20 MB, which is the most one upload takes.",
        );
    }
    if len == 0 {
        return say(sock, "400 Bad Request", "That file is empty.");
    }
    let Some(ws) = project(req, root) else {
        return say(sock, "404 Not Found", "That project is not here.");
    };
    sock.set_read_timeout(Some(UPLOAD_TIMEOUT))?;
    let mut body = vec![0u8; len];
    reader
        .read_exact(&mut body)
        .context("the upload broke off")?;
    let name = query_value(&req.query, "name").unwrap_or_default();
    let rel = match prism_core::attachments::stage(&ws, &name, &body) {
        Ok(rel) => rel,
        Err(e) => {
            return say(
                sock,
                "400 Bad Request",
                &prism_core::attachments::failure(&e),
            )
        }
    };
    let saved = rel.rsplit('/').next().unwrap_or_default();
    let mut body = conversion(prism_core::attachments::status(&ws, &rel));
    body["path"] = json!(rel);
    body["name"] = json!(saved);
    body["size"] = json!(len);
    respond(
        sock,
        "200 OK",
        "application/json",
        body.to_string().as_bytes(),
    )
}

/// A conversion's state for the attachment chip: `converting` (yellow), `failed` (red, the
/// original still goes with the message) or `ready`, with the chip's words.
fn conversion(status: Option<prism_core::attachments::Status>) -> serde_json::Value {
    use prism_core::attachments::{status_words, Status};
    let state = match &status {
        Some(Status::Converting { .. }) => "converting",
        Some(Status::Failed { .. }) => "failed",
        _ => "ready",
    };
    let words = status.as_ref().map(status_words).unwrap_or_default();
    json!({ "state": state, "words": words })
}

type Paired = Option<(pairing::Store, String)>;

fn allowed(paired: &Paired) -> bool {
    paired.as_ref().is_none_or(|(store, id)| {
        store
            .try_browsers()
            .is_ok_and(|all| all.iter().any(|b| b.id == *id))
    })
}

fn websocket(
    mut sock: TcpStream,
    reader: BufReader<TcpStream>,
    req: &Request,
    ctx: &Ctx,
    paired: Paired,
) -> Result<()> {
    let root = ctx.root.as_path();
    let upgrade = req
        .header("Upgrade")
        .is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
    let Some(key) = req.header("Sec-WebSocket-Key").filter(|_| upgrade) else {
        return respond(
            &mut sock,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            b"websocket only",
        );
    };
    if !same_origin(req, ctx) {
        return respond(
            &mut sock,
            "403 Forbidden",
            "text/plain; charset=utf-8",
            b"wrong origin",
        );
    }
    let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
    write!(
        sock,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    )?;
    sock.flush()?;
    let early = reader.buffer().to_vec();
    sock.set_read_timeout(Some(POLL))?;
    sock.set_write_timeout(Some(Duration::from_secs(5)))?;
    sock.set_nodelay(true)?;
    let mut ws = WebSocket::from_partially_read(sock, early, Role::Server, None);

    let (in_tx, in_rx) = mpsc::channel::<Vec<u8>>();
    let (out_tx, out_rx) = mpsc::channel::<String>();
    let roots = vec![root.to_path_buf()];
    let reader_pair = paired.clone();
    let server = std::thread::spawn(move || {
        let _ = crate::rpc::serve_io_in(
            BufReader::new(Lines {
                rx: in_rx,
                paired: reader_pair,
                buf: Vec::new(),
                pos: 0,
            }),
            Box::new(LineSink {
                tx: out_tx,
                buf: Vec::new(),
            }),
            roots,
        );
    });
    pump_with(&mut ws, &in_tx, &out_rx, PING_AFTER, SILENT_LIMIT, &paired);
    drop(in_tx);
    let _ = ws.close(None);
    let _ = ws.flush();
    drop(ws);
    // The rpc server ends once its input is closed: streams stop, sessions keep running.
    let _ = server.join();
    Ok(())
}

/// A browser that has said nothing for this long is asked to answer (a ping; browsers answer it
/// themselves, also for a page in the background)...
const PING_AFTER: Duration = Duration::from_secs(15);
/// ...and its connection is closed when it still said nothing after this long: a phone that went
/// away without a goodbye (a half-open connection) stops being a viewer of its chat.
const SILENT_LIMIT: Duration = Duration::from_secs(45);
/// How long a connection of a removed browser waits for the reply that tells it so.
const REVOKE_GRACE: Duration = Duration::from_millis(500);

/// Move frames to the rpc server and its lines back to the browser until either side ends, or
/// the browser stops answering.
fn pump_with(
    ws: &mut WebSocket<TcpStream>,
    input: &Sender<Vec<u8>>,
    output: &Receiver<String>,
    ping_after: Duration,
    limit: Duration,
    paired: &Paired,
) {
    let mut checked = std::time::Instant::now();
    let (mut heard, mut pinged) = (std::time::Instant::now(), false);
    loop {
        if checked.elapsed() >= Duration::from_millis(250) {
            if !allowed(paired) {
                // The reply that removes this very browser may still be on its way: let it
                // out before the socket closes, so the browser sees "removed" and not a drop.
                if let Ok(line) = output.recv_timeout(REVOKE_GRACE) {
                    let _ = ws.send(Message::text(line));
                    while let Ok(line) = output.try_recv() {
                        let _ = ws.send(Message::text(line));
                    }
                }
                return;
            }
            checked = std::time::Instant::now();
        }
        if heard.elapsed() >= limit {
            return;
        }
        if !pinged && heard.elapsed() >= ping_after {
            if ws.send(Message::Ping(Default::default())).is_err() {
                return;
            }
            pinged = true;
        }
        loop {
            match output.try_recv() {
                Ok(line) => {
                    // No check here: the reply that removes this very browser must still reach it. The
                    // timed check above ends the connection right after.
                    if ws.send(Message::text(line)).is_err() {
                        return;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        let read = ws.read();
        if read.is_ok() {
            (heard, pinged) = (std::time::Instant::now(), false);
        }
        match read {
            Ok(Message::Text(t)) => {
                let mut line = t.as_bytes().to_vec();
                line.push(b'\n');
                if input.send(line).is_err() {
                    return;
                }
            }
            Ok(Message::Close(_)) => return,
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return,
        }
    }
}

/// The rpc server's input: the text frames, as bytes.
struct Lines {
    paired: Paired,
    rx: Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
}

impl Read for Lines {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.pos >= self.buf.len() {
            match self.rx.recv() {
                Ok(b) => {
                    if !allowed(&self.paired) {
                        return Ok(0);
                    }
                    self.buf = b;
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// The rpc server's output: each whole line becomes one text frame.
struct LineSink {
    tx: Sender<String>,
    buf: Vec<u8>,
}

impl Write for LineSink {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(b);
        while let Some(i) = self.buf.iter().position(|&c| c == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=i).collect();
            let text = String::from_utf8_lossy(&line[..i]).into_owned();
            self.tx
                .send(text)
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::BrokenPipe))?;
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The folders a browser may see projects in: the server's root and the home folder (the same
/// two places "Add a project" browses).
fn shared_folders(root: &Path) -> Vec<PathBuf> {
    let mut v = vec![root.to_path_buf()];
    if let Some(h) = prism_core::rpc::home_dir().and_then(|h| h.canonicalize().ok()) {
        v.push(h);
    }
    v
}

/// The projects the dashboard lists: every registered project on this computer, wherever it is
/// (`--root` only limits where "Add a project" browses), the root itself and its direct
/// subfolders when they are set up.
fn projects(root: &Path) -> Value {
    let listed = crate::projrpc::Listed::load();
    let mut paths: Vec<PathBuf> = Registry::user()
        .list()
        .into_iter()
        .filter(|e| !e.is_remote())
        .map(|e| PathBuf::from(e.path))
        .collect();
    // Added from the page (Add a project), also from outside the root.
    paths.extend(listed.added.iter().map(PathBuf::from));
    if root.join(".prism").is_dir() {
        paths.push(root.to_path_buf());
    }
    if let Ok(rd) = std::fs::read_dir(root) {
        for e in rd.flatten() {
            if e.path().join(".prism").is_dir() {
                paths.push(e.path());
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    let list: Vec<Value> = paths
        .into_iter()
        .filter(|p| seen.insert(p.canonicalize().unwrap_or_else(|_| p.clone())))
        // Taken off the list from the page (Remove from the list); the folder stays.
        .filter(|p| {
            let c = p.canonicalize().unwrap_or_else(|_| p.clone());
            !listed
                .hidden
                .iter()
                .any(|h| Path::new(h) == c || Path::new(h) == p)
        })
        .map(|p| {
            let entry = prism_core::registry::Entry::local(p.display().to_string());
            json!({ "name": entry.name(), "path": entry.path, "missing": !p.is_dir() })
        })
        .collect();
    json!({
        "projects": list,
        "root": root.display().to_string(),
        "home": prism_core::rpc::home_dir().map(|h| h.display().to_string()),
        "context_window": prism_core::compaction::DEFAULT_WINDOW,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_web_app_gets_the_builtin_install_links_and_the_servers_project_folder() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            projects(root.path())["root"],
            root.path().display().to_string()
        );
        // The page shortens folders with the home folder, to tell same-named projects apart.
        assert!(projects(root.path())["home"].is_string());
        let words = chat_words();
        assert!(words["empty"].as_str().unwrap().contains("subfolders"));
        let tools = words["install"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 4);
        for i in prism_core::checkup::INSTALLERS {
            let link = tools.iter().find(|t| t["key"] == i.key).unwrap();
            assert_eq!(link["url"], i.url);
            assert_eq!(link["get"], format!("Get {}", i.name));
            assert_eq!(link["missing"], i.missing());
        }
    }

    #[test]
    fn removed_browser_cannot_send_on_an_open_connection() {
        let t = tempfile::tempdir().unwrap();
        let store = pairing::Store::at(t.path());
        let code = store.issue().unwrap();
        let Tried::Paired { id, .. } = store.try_code(&code, "phone").unwrap() else {
            panic!("pairing failed");
        };
        let (tx, rx) = mpsc::channel();
        let mut input = Lines {
            rx,
            buf: Vec::new(),
            pos: 0,
            paired: Some((store.clone(), id.clone())),
        };
        tx.send(b"first\n".to_vec()).unwrap();
        let mut buf = [0; 32];
        assert_eq!(input.read(&mut buf).unwrap(), 6);
        tx.send(b"second\n".to_vec()).unwrap();
        store.forget(&id).unwrap();
        assert_eq!(input.read(&mut buf).unwrap(), 0);
    }

    /// The server's end of a websocket to a client that `client` drives, and how long `pump`
    /// ran on it (`None`: still running after `wait`).
    fn pump_against(
        client: impl FnOnce(TcpStream) + Send + 'static,
        wait: Duration,
    ) -> Option<Duration> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || client(TcpStream::connect(addr).unwrap()));
        let (sock, _) = listener.accept().unwrap();
        let mut ws = tungstenite::accept(sock).unwrap();
        ws.get_ref().set_read_timeout(Some(POLL)).unwrap();
        let (done_tx, done_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let (in_tx, _in_rx) = mpsc::channel::<Vec<u8>>();
            let (_out_tx, out_rx) = mpsc::channel::<String>();
            let t = std::time::Instant::now();
            pump_with(
                &mut ws,
                &in_tx,
                &out_rx,
                Duration::from_millis(200),
                Duration::from_millis(800),
                &None,
            );
            let _ = done_tx.send(t.elapsed());
        });
        done_rx.recv_timeout(wait).ok()
    }

    #[test]
    fn a_removed_browser_still_gets_the_removed_reply() {
        let t = tempfile::tempdir().unwrap();
        let store = pairing::Store::at(t.path());
        let code = store.issue().unwrap();
        let Tried::Paired { id, .. } = store.try_code(&code, "phone").unwrap() else {
            panic!("pairing failed");
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = std::thread::spawn(move || {
            let (mut ws, _) =
                tungstenite::client("ws://localhost/ws", TcpStream::connect(addr).unwrap())
                    .unwrap();
            let mut got = Vec::new();
            while let Ok(m) = ws.read() {
                if let Message::Text(t) = m {
                    got.push(t.to_string());
                }
            }
            got
        });
        let (sock, _) = listener.accept().unwrap();
        let mut ws = tungstenite::accept(sock).unwrap();
        ws.get_ref().set_read_timeout(Some(POLL)).unwrap();
        store.forget(&id).unwrap();
        let (in_tx, _in_rx) = mpsc::channel::<Vec<u8>>();
        let (out_tx, out_rx) = mpsc::channel::<String>();
        // The reply comes after the access check has already seen the removal.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(350));
            out_tx.send("{\"removed\":true}".into()).unwrap();
        });
        let paired = Some((store, id));
        pump_with(
            &mut ws,
            &in_tx,
            &out_rx,
            Duration::from_secs(15),
            Duration::from_secs(45),
            &paired,
        );
        let _ = ws.close(None);
        let _ = ws.flush();
        drop(ws);
        assert_eq!(client.join().unwrap(), vec!["{\"removed\":true}"]);
    }

    #[test]
    fn a_browser_that_stops_answering_is_let_go() {
        // Connected, then silent: it never reads, so it never answers the ping (a phone gone away).
        let ran = pump_against(
            |s| {
                let (_ws, _) = tungstenite::client("ws://localhost/ws", s).unwrap();
                std::thread::sleep(Duration::from_secs(10));
            },
            Duration::from_secs(5),
        );
        assert!(ran.is_some(), "a silent connection was kept open");
        // One that answers the pings stays.
        let ran = pump_against(
            |s| {
                let (mut ws, _) = tungstenite::client("ws://localhost/ws", s).unwrap();
                ws.get_ref()
                    .set_read_timeout(Some(Duration::from_millis(50)))
                    .unwrap();
                let end = std::time::Instant::now() + Duration::from_secs(4);
                while std::time::Instant::now() < end {
                    let _ = ws.read();
                    let _ = ws.flush();
                }
            },
            Duration::from_secs(2),
        );
        assert!(
            ran.is_none(),
            "a connection that answers was closed after {ran:?}"
        );
    }

    #[test]
    fn every_interface_needs_any() {
        assert!(check_listen("0.0.0.0:6080", false).is_err());
        assert!(check_listen("[::]:6080", false).is_err());
        assert!(check_listen("[::ffff:0.0.0.0]:6080", false).is_err());
        assert!(check_listen("0.0.0.0:6080", true).is_ok());
        assert!(check_listen("100.88.1.2:6080", false).is_ok());
        assert!(check_listen("localhost:6080", false).is_err());
    }

    fn req(origin: Option<&str>, host: &str) -> Request {
        let mut headers = vec![("Host".to_string(), host.to_string())];
        if let Some(o) = origin {
            headers.push(("Origin".to_string(), o.to_string()));
        }
        Request {
            method: "GET".into(),
            path: "/ws".into(),
            query: String::new(),
            headers,
        }
    }

    fn open() -> Ctx {
        Ctx {
            root: PathBuf::from("/"),
            origins: Origins::default(),
            pairing: None,
            log: false,
        }
    }

    fn same(r: &Request) -> bool {
        same_origin(r, &open())
    }

    #[test]
    fn cookies_are_read_by_name() {
        let mut r = req(None, "h");
        r.headers
            .push(("Cookie".into(), "a=1; prism_pair_6080=tok; b=2".into()));
        assert_eq!(cookie(&r, "prism_pair_6080"), Some("tok"));
        assert_eq!(cookie(&r, "prism_pair_6081"), None);
        assert_eq!(cookie_name(6080), "prism_pair_6080");
    }

    #[test]
    fn only_this_page_may_open_the_websocket() {
        assert!(same(&req(
            Some("http://100.88.1.2:6080"),
            "100.88.1.2:6080"
        )));
        assert!(same(&req(Some("http://localhost:6080"), "localhost:6080")));
        assert!(same(&req(Some("http://[::1]:6080"), "[::1]:6080")));
        assert!(!same(&req(Some("http://evil.example"), "100.88.1.2:6080")));
        assert!(!same(&req(
            Some("http://evil.example:6080"),
            "evil.example:6080"
        )));
        assert!(!same(&req(None, "100.88.1.2:6080")));
    }
}
