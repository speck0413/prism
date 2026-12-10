//! `prism web`: the phone and browser front end. A small synchronous HTTP server (std only) serves
//! the embedded page and upgrades `/ws` to a WebSocket; every WebSocket connection runs its own
//! `rpc::serve_io`, one protocol line per text frame both ways (see docs/REMOTE.md). No async
//! runtime: one thread per connection owns its socket and moves lines between the socket and two
//! channels. `/api/projects` lists the projects under `--root` for the dashboard.

use anyhow::{anyhow, bail, Context as _, Result};
use prism_core::registry::Registry;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::Duration;
use tungstenite::protocol::{Role, WebSocket};
use tungstenite::Message;

/// How long a socket read waits before the connection thread looks for lines to send.
const POLL: Duration = Duration::from_millis(20);
/// Headers must arrive within this.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HEADER: usize = 16 * 1024;
/// The biggest file one upload takes.
const MAX_UPLOAD: usize = 20 * 1024 * 1024;
/// How long an upload may take to arrive in full.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);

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

pub fn serve(opts: &Options) -> Result<()> {
    let addr = check_listen(&opts.listen, opts.any)?;
    let root = match &opts.root {
        Some(r) => PathBuf::from(r),
        None => std::env::current_dir()?,
    };
    let root = root
        .canonicalize()
        .with_context(|| format!("--root {} is not a folder", root.display()))?;
    let listener = TcpListener::bind(addr).with_context(|| format!("cannot listen on {addr}"))?;
    println!("prism web: open http://{}/", listener.local_addr()?);
    let _ = std::io::stdout().flush();
    let root = std::sync::Arc::new(root);
    for sock in listener.incoming() {
        let Ok(sock) = sock else { continue };
        let root = root.clone();
        std::thread::spawn(move || {
            if let Err(e) = handle(sock, &root) {
                eprintln!("prism web: {e:#}");
            }
        });
    }
    Ok(())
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
    write!(
        sock,
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    sock.write_all(body)?;
    sock.flush()?;
    Ok(())
}

fn handle(mut sock: TcpStream, root: &Path) -> Result<()> {
    sock.set_read_timeout(Some(HEADER_TIMEOUT))?;
    let mut reader = BufReader::new(sock.try_clone()?);
    let Some(req) = read_request(&mut reader)? else {
        return Ok(());
    };
    if req.path == "/ws" {
        return websocket(sock, reader, &req, root);
    }
    if req.path == "/api/upload" {
        return upload(&mut sock, &mut reader, &req, root);
    }
    if req.path == "/api/file" {
        return uploaded(&mut sock, &req, root);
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
        Some((_, ctype, body)) => respond(&mut sock, "200 OK", ctype, body),
        None => respond(
            &mut sock,
            "404 Not Found",
            "text/plain; charset=utf-8",
            b"not found",
        ),
    }
}

/// Whether a WebSocket request comes from this page: its `Origin` is the `Host` it asked, and the
/// host is an address or `localhost` (a page on another site, or a name rebound to this address,
/// must not drive sessions here).
fn same_origin(req: &Request) -> bool {
    let (Some(origin), Some(host)) = (req.header("Origin"), req.header("Host")) else {
        return false;
    };
    let name = match host.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() => h,
        _ => host,
    };
    let name = name.trim_start_matches('[').trim_end_matches(']');
    let literal = name.parse::<IpAddr>().is_ok() || name.eq_ignore_ascii_case("localhost");
    literal && origin.eq_ignore_ascii_case(&format!("http://{host}"))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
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

/// A file name that is safe to create: no folders, no odd characters, never hidden, never empty.
fn safe_name(raw: &str) -> String {
    let leaf = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = leaf
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.');
    let cleaned: String = cleaned.chars().take(100).collect();
    if cleaned.trim().is_empty() {
        "file".to_string()
    } else {
        cleaned
    }
}

/// The project of a request's `path`, when it is one under `root`.
fn project(req: &Request, root: &Path) -> Option<prism_core::workspace::Workspace> {
    let project = query_value(&req.query, "path").unwrap_or_default();
    Path::new(&project)
        .canonicalize()
        .ok()
        .filter(|p| p.starts_with(root))
        .and_then(|p| prism_core::workspace::Workspace::find(&p).ok())
        .filter(|ws| ws.root.canonicalize().is_ok_and(|r| r.starts_with(root)))
}

/// An uploaded picture, for the thumbnails of a sent message: `file` is its project path, which
/// must be under `.prism/uploads/` and end in a picture's extension. A request another site
/// makes (`Sec-Fetch-Site`) is refused.
fn uploaded(sock: &mut TcpStream, req: &Request, root: &Path) -> Result<()> {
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
    let ext = file.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    let ctype = match ext.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        _ => return no(sock),
    };
    let uploads = ws.dir().join("uploads");
    let path = file
        .strip_prefix(".prism/uploads/")
        .filter(|rest| !rest.split('/').any(|c| c == ".." || c.is_empty()))
        .and_then(|rest| uploads.join(rest).canonicalize().ok())
        .filter(|p| uploads.canonicalize().is_ok_and(|u| p.starts_with(u)));
    match path.and_then(|p| std::fs::read(p).ok()) {
        Some(body) if body.len() <= MAX_UPLOAD => respond(sock, "200 OK", ctype, &body),
        _ => no(sock),
    }
}

/// Save an upload under the project's `.prism/uploads/<date>/` (git-ignored) and answer with its
/// project-relative path. Same origin check as the WebSocket; one file per request.
fn upload(
    sock: &mut TcpStream,
    reader: &mut BufReader<TcpStream>,
    req: &Request,
    root: &Path,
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
        return say(sock, "405 Method Not Allowed", "Upload with POST.");
    }
    if !same_origin(req) {
        return say(sock, "403 Forbidden", "wrong origin");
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
    let name = safe_name(&query_value(&req.query, "name").unwrap_or_default());
    let date = prism_core::text::local_iso(prism_core::detached::now());
    let date = date.get(..10).unwrap_or("today").to_string();
    prism_core::init::ensure_ignored(&ws, "uploads/")?;
    let dir = ws.dir().join("uploads").join(&date);
    std::fs::create_dir_all(&dir)?;
    // The first free name: `a.png`, then `a-2.png`, `a-3.png`.
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.clone(), String::new()),
    };
    let mut n = 1;
    let (file, saved) = loop {
        let leaf = if n == 1 {
            name.clone()
        } else {
            format!("{stem}-{n}{ext}")
        };
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(&leaf))
        {
            Ok(f) => break (f, leaf),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 1000 => n += 1,
            Err(e) => return say(sock, "500 Internal Server Error", &e.to_string()),
        }
    };
    let mut file = file;
    file.write_all(&body)?;
    let rel = format!(".prism/uploads/{date}/{saved}");
    respond(
        sock,
        "200 OK",
        "application/json",
        json!({ "path": rel, "name": saved, "size": len })
            .to_string()
            .as_bytes(),
    )
}

fn websocket(
    mut sock: TcpStream,
    reader: BufReader<TcpStream>,
    req: &Request,
    root: &Path,
) -> Result<()> {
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
    if !same_origin(req) {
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
    sock.set_nodelay(true)?;
    let mut ws = WebSocket::from_partially_read(sock, early, Role::Server, None);

    let (in_tx, in_rx) = mpsc::channel::<Vec<u8>>();
    let (out_tx, out_rx) = mpsc::channel::<String>();
    let roots = vec![root.to_path_buf()];
    let server = std::thread::spawn(move || {
        let _ = crate::rpc::serve_io_in(
            BufReader::new(Lines {
                rx: in_rx,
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
    pump(&mut ws, &in_tx, &out_rx);
    drop(in_tx);
    let _ = ws.close(None);
    let _ = ws.flush();
    // The rpc server ends once its input is closed: streams stop, sessions keep running.
    let _ = server.join();
    Ok(())
}

/// Move frames to the rpc server and its lines back to the browser until either side ends.
fn pump(ws: &mut WebSocket<TcpStream>, input: &Sender<Vec<u8>>, output: &Receiver<String>) {
    loop {
        loop {
            match output.try_recv() {
                Ok(line) => {
                    if ws.send(Message::text(line)).is_err() {
                        return;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        match ws.read() {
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
    rx: Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
}

impl Read for Lines {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.pos >= self.buf.len() {
            match self.rx.recv() {
                Ok(b) => {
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

/// The projects the dashboard lists: the registered projects on this computer inside `root`, the
/// root itself and its direct subfolders when they are set up.
fn projects(root: &Path) -> Value {
    let listed = crate::projrpc::Listed::load();
    let mut paths: Vec<PathBuf> = Registry::user()
        .list()
        .into_iter()
        .filter(|e| !e.is_remote())
        .map(|e| PathBuf::from(e.path))
        .filter(|p| p.starts_with(root))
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
        "context_window": prism_core::compaction::DEFAULT_WINDOW,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn only_this_page_may_open_the_websocket() {
        assert!(same_origin(&req(
            Some("http://100.88.1.2:6080"),
            "100.88.1.2:6080"
        )));
        assert!(same_origin(&req(
            Some("http://localhost:6080"),
            "localhost:6080"
        )));
        assert!(same_origin(&req(Some("http://[::1]:6080"), "[::1]:6080")));
        assert!(!same_origin(&req(
            Some("http://evil.example"),
            "100.88.1.2:6080"
        )));
        assert!(!same_origin(&req(
            Some("http://evil.example:6080"),
            "evil.example:6080"
        )));
        assert!(!same_origin(&req(None, "100.88.1.2:6080")));
    }
}
