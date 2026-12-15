//! One file over HTTPS into a `.part` file beside its destination: redirects followed, an
//! interrupted download resumed with a `Range` request, progress reported, cancellable. Plain
//! HTTP only to this computer (a test's fake server). The request carries a generic user agent
//! and nothing else about the person or the computer.

use anyhow::{anyhow, bail, Context, Result};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const USER_AGENT: &str = "prism";
const CONNECT: Duration = Duration::from_secs(15);
const IO: Duration = Duration::from_secs(60);
const REDIRECTS: usize = 8;

/// Why a download did not finish.
#[derive(Debug)]
pub enum FetchError {
    /// The host could not be found or reached: most likely no network.
    Offline(String),
    Cancelled,
    Other(anyhow::Error),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::Offline(host) => write!(
                f,
                "Prism could not reach {host}. You seem to be offline: connect and try again, \
                 or use the offline installer, which has the models in it."
            ),
            FetchError::Cancelled => write!(f, "The download was stopped."),
            FetchError::Other(e) => write!(f, "{e:#}"),
        }
    }
}

impl From<anyhow::Error> for FetchError {
    fn from(e: anyhow::Error) -> Self {
        FetchError::Other(e)
    }
}

impl From<std::io::Error> for FetchError {
    fn from(e: std::io::Error) -> Self {
        FetchError::Other(e.into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Url {
    tls: bool,
    host: String,
    port: u16,
    path: String,
}

fn loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

fn parse(url: &str) -> Result<Url> {
    let (tls, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        bail!("{url} is not an https address");
    };
    let (authority, path) = match rest.find(['/', '?']) {
        Some(i) if rest.as_bytes()[i] == b'/' => (&rest[..i], rest[i..].to_string()),
        Some(i) => (&rest[..i], format!("/{}", &rest[i..])),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() || authority.contains('@') || path.contains(char::is_whitespace) {
        bail!("{url} is not an address Prism downloads from");
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || h.starts_with('[') => (
            h,
            p.parse::<u16>()
                .map_err(|_| anyhow!("{url} has a bad port"))?,
        ),
        _ => (authority, if tls { 443 } else { 80 }),
    };
    let host = host.to_ascii_lowercase();
    if !tls && !loopback(&host) {
        bail!("{url}: Prism downloads models only over https");
    }
    Ok(Url {
        tls,
        host,
        port,
        path,
    })
}

/// A redirect's target: absolute, or a path on the same server.
fn join(base: &Url, location: &str) -> Result<Url> {
    if location.starts_with("https://") || location.starts_with("http://") {
        let next = parse(location)?;
        // Never from https down to plain http, except between loopback test servers.
        if base.tls && !next.tls {
            bail!("the server sent the download to an insecure address");
        }
        return Ok(next);
    }
    if !location.starts_with('/') {
        bail!("the server sent an unusable redirect");
    }
    Ok(Url {
        path: location.to_string(),
        ..base.clone()
    })
}

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

fn connect(url: &Url) -> std::result::Result<Box<dyn Stream>, FetchError> {
    let offline = || FetchError::Offline(url.host.clone());
    let addr = (url.host.trim_matches(['[', ']']), url.port)
        .to_socket_addrs()
        .map_err(|_| offline())?
        .next()
        .ok_or_else(offline)?;
    let tcp = TcpStream::connect_timeout(&addr, CONNECT).map_err(|_| offline())?;
    tcp.set_read_timeout(Some(IO))?;
    tcp.set_write_timeout(Some(IO))?;
    if !url.tls {
        return Ok(Box::new(tcp));
    }
    let name = rustls::pki_types::ServerName::try_from(url.host.clone())
        .map_err(|_| anyhow!("{} is not a host name", url.host))?;
    let conn = rustls::ClientConnection::new(crate::push::client_config()?, name)
        .map_err(|e| anyhow!("TLS with {}: {e}", url.host))?;
    Ok(Box::new(rustls::StreamOwned::new(conn, tcp)))
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: BufReader<Box<dyn Stream>>,
}

impl Response {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn request(url: &Url, from: u64) -> std::result::Result<Response, FetchError> {
    let mut s = connect(url)?;
    let host = if url.port == if url.tls { 443 } else { 80 } {
        url.host.clone()
    } else {
        format!("{}:{}", url.host, url.port)
    };
    let mut head = format!(
        "GET {} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {USER_AGENT}\r\nAccept: */*\r\n\
         Accept-Encoding: identity\r\nConnection: close\r\n",
        url.path
    );
    if from > 0 {
        head.push_str(&format!("Range: bytes={from}-\r\n"));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes())?;
    s.flush()?;
    let mut body = BufReader::with_capacity(1 << 16, s);
    let mut line = String::new();
    body.read_line(&mut line)?;
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| anyhow!("{} gave no answer", url.host))?;
    let mut headers = Vec::new();
    loop {
        line.clear();
        if body.read_line(&mut line)? == 0 {
            break;
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    Ok(Response {
        status,
        headers,
        body,
    })
}

/// Download `url` into `part`, continuing from the bytes already there. `progress(done, total)`
/// is called as bytes arrive (`total` 0 when the server does not say).
pub fn to_part(
    url: &str,
    part: &Path,
    progress: &dyn Fn(u64, u64),
    cancel: &Arc<AtomicBool>,
) -> std::result::Result<(), FetchError> {
    let mut at = parse(url)?;
    let mut have = std::fs::metadata(part).map_or(0, |m| m.len());
    let mut restarted = false;
    let mut hops = 0;
    let resp = loop {
        let resp = request(&at, have)?;
        match resp.status {
            301 | 302 | 303 | 307 | 308 => {
                hops += 1;
                if hops > REDIRECTS {
                    return Err(anyhow!("too many redirects from {url}").into());
                }
                let to = resp
                    .header("location")
                    .ok_or_else(|| anyhow!("a redirect without an address"))?;
                at = join(&at, to)?;
            }
            // The part is longer than the file (or already whole): start again once.
            416 if have > 0 && !restarted => {
                restarted = true;
                have = 0;
                File::create(part)?;
            }
            200 | 206 => break resp,
            404 => return Err(anyhow!("{url} was not found (404)").into()),
            code => return Err(anyhow!("{} answered {code} for {url}", at.host).into()),
        }
    };
    let mut file = if resp.status == 206 && have > 0 {
        OpenOptions::new().append(true).open(part)?
    } else {
        // 200: the whole file again, from the start.
        have = 0;
        File::create(part).with_context(|| format!("writing {}", part.display()))?
    };
    let length: Option<u64> = resp.header("content-length").and_then(|v| v.parse().ok());
    let total = length.map_or(0, |n| n + have);
    let chunked = resp
        .header("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let mut body = resp.body;
    let mut done = have;
    progress(done, total);
    let mut buf = vec![0u8; 1 << 16];
    let mut copy = |n: usize, buf: &[u8], done: &mut u64| -> std::result::Result<(), FetchError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(FetchError::Cancelled);
        }
        file.write_all(&buf[..n])?;
        *done += n as u64;
        progress(*done, total);
        Ok(())
    };
    if chunked {
        let mut line = String::new();
        loop {
            line.clear();
            body.read_line(&mut line)?;
            let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or(""), 16)
                .map_err(|_| anyhow!("a broken chunked answer"))?;
            if size == 0 {
                break;
            }
            let mut left = size;
            while left > 0 {
                let n = body.read(&mut buf[..left.min(1 << 16)])?;
                if n == 0 {
                    return Err(anyhow!("the connection closed in the middle of the file").into());
                }
                copy(n, &buf, &mut done)?;
                left -= n;
            }
            line.clear();
            body.read_line(&mut line)?;
        }
    } else {
        loop {
            if length.is_some_and(|l| done - have >= l) {
                break;
            }
            let n = match body.read(&mut buf) {
                Ok(n) => n,
                // A TLS server that closes without close_notify after the whole body.
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof && length.is_none() => 0,
                Err(e) => return Err(e.into()),
            };
            if n == 0 {
                break;
            }
            copy(n, &buf, &mut done)?;
        }
        if length.is_some_and(|l| done - have < l) {
            return Err(anyhow!("the connection closed in the middle of the file").into());
        }
    }
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let u = parse("https://huggingface.co/a/b/resolve/main/x.bin").unwrap();
        assert_eq!(
            (u.tls, u.host.as_str(), u.port),
            (true, "huggingface.co", 443)
        );
        assert_eq!(u.path, "/a/b/resolve/main/x.bin");
        assert!(
            parse("http://example.com/x").is_err(),
            "plain http only to loopback"
        );
        assert!(parse("http://127.0.0.1:9/x").is_ok());
        assert!(parse("https://user@example.com/x").is_err());
        let next = join(&u, "https://cdn.example.org/blob?sig=1").unwrap();
        assert_eq!(
            (next.host.as_str(), next.path.as_str()),
            ("cdn.example.org", "/blob?sig=1")
        );
        assert_eq!(join(&u, "/other").unwrap().host, "huggingface.co");
        assert!(join(&u, "http://127.0.0.1/x").is_err(), "no https to http");
    }
}
