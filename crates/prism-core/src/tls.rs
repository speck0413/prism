//! The direct transport: `prism rpc` over TLS 1.3, for hosts where ssh is not available.
//!
//! Everything here is built from `rustls` (TLS 1.3 only, `ring` provider), `rcgen` (the server's
//! self-signed certificate), `spake2` (the password-authenticated key exchange used to pair) and
//! `ring` (SHA-256, HMAC, randomness, constant-time compare). No cryptography is written here; this
//! file only composes them. `docs/REMOTE.md` has the threat model.
//!
//! The shape:
//! * The server has one long-lived self-signed certificate. Clients do not trust a CA; they *pin*
//!   the certificate's SHA-256 fingerprint, and a changed certificate is refused.
//! * The first time, `prism remote pair` runs SPAKE2 inside the TLS connection with the short
//!   code the server shows. The PAKE identities include the server certificate's fingerprint and a
//!   TLS exporter value of this very session, so a man in the middle (who must use another
//!   certificate and has another TLS session) ends with a different key and fails.
//! * Pairing leaves the client with the pinned fingerprint and a 32-byte token derived from the
//!   PAKE key. The server keeps only the token's SHA-256. Later connections send the token as the
//!   first line inside TLS; after it is accepted the same JSON-RPC lines as over ssh flow.

use crate::client::{Link as RpcLink, Peer, Transport};
use crate::registry::TLS_SCHEME;
use anyhow::{anyhow, bail, Context, Result};
use ring::rand::{SecureRandom, SystemRandom};
use ring::{digest, hmac};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{ring as ring_provider, WebPkiSupportedAlgorithms};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, ServerConfig, ServerConnection,
    SignatureScheme, StreamOwned,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, IsTerminal, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The default bind: this machine only.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:7443";
/// Unambiguous: no 0, O, 1, I. 32 symbols, so one random byte masked with 31 is uniform.
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const CODE_LEN: usize = 8;
const CODE_TTL: Duration = Duration::from_secs(600);
const CODE_ATTEMPTS: u8 = 5;
/// Failed authentications from one address before it is shut out for `LOCKOUT`.
const MAX_FAILS: u32 = 5;
const LOCKOUT: Duration = Duration::from_secs(60);
/// How long a connection may take to finish TLS and authenticate.
const AUTH_WINDOW: Duration = Duration::from_secs(10);
/// Authenticated connections open at once.
const MAX_CONNECTIONS: usize = 64;
/// Connections that have not authenticated yet: in total, and from one address.
const MAX_PREAUTH: usize = 16;
const MAX_PREAUTH_PER_IP: usize = 4;
/// Addresses (IPv6: /64 networks) the failure limiter remembers.
const MAX_TRACKED: usize = 4096;
/// The only thing an unauthenticated peer is ever told: the same words whatever went wrong, so a
/// refusal never reveals whether a code is active, a name exists or a token was close.
const PAIR_FAILED: &str = "pairing failed";
const AUTH_FAILED: &str = "authentication failed";
/// The longest line accepted before authentication.
const MAX_AUTH_LINE: u64 = 4096;
const POLL: Duration = Duration::from_millis(20);
const EXPORTER_LABEL: &[u8] = b"EXPORTER-prism-pair-v1";

// ---- small helpers ----

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, data).as_ref())
}

/// The fingerprint of a certificate: SHA-256 of its DER, lowercase hex.
fn fingerprint(der: &[u8]) -> String {
    sha256_hex(der)
}

/// Constant-time equality of two strings: both are MACed under a fixed key and the tags compared
/// by ring's constant-time `hmac::verify`.
pub(crate) fn same(a: &str, b: &str) -> bool {
    let key = b"prism compare";
    tag_ok(key, a.as_bytes(), &tag(key, b.as_bytes()))
}

pub(crate) fn random(n: usize) -> Result<Vec<u8>> {
    let mut v = vec![0u8; n];
    SystemRandom::new()
        .fill(&mut v)
        .map_err(|_| anyhow!("the system random number generator failed"))?;
    Ok(v)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn tag(key: &[u8], label: &[u8]) -> Vec<u8> {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), label)
        .as_ref()
        .to_vec()
}

fn tag_ok(key: &[u8], label: &[u8], given: &[u8]) -> bool {
    hmac::verify(&hmac::Key::new(hmac::HMAC_SHA256, key), label, given).is_ok()
}

/// A pairing code is shown as `ABCD-EFGH`; typing it in lower case, with or without the dash, works.
fn normalise_code(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn new_code() -> Result<String> {
    let bytes = random(CODE_LEN)?;
    Ok(bytes
        .iter()
        .map(|b| ALPHABET[usize::from(b & 31)] as char)
        .collect())
}

fn show_code(code: &str) -> String {
    format!("{}-{}", &code[..CODE_LEN / 2], &code[CODE_LEN / 2..])
}

/// A client name: what `--list-clients` shows and `--revoke` takes.
fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// The PAKE identities. They carry what ties the exchange to this TLS session: the certificate
/// fingerprint the client saw and the server presented, and a value both ends derive from the TLS
/// session keys. A man in the middle has another certificate and another session on each leg.
fn pake_identities(name: &str, fp: &str, exporter: &[u8]) -> (Vec<u8>, Vec<u8>) {
    (
        format!("prism-pair-v1 client {name}").into_bytes(),
        format!("prism-pair-v1 server fp={fp} tls={}", hex(exporter)).into_bytes(),
    )
}

fn token_from_key(key: &[u8]) -> String {
    hex(&tag(key, b"prism token v1"))
}

// ---- files in the state directory ----

fn dir() -> PathBuf {
    crate::registry::state_dir()
}

/// Write a file only the owner can read, atomically: a private temp file with a name no other
/// writer uses (created with `create_new`), then a rename.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".tmp{}-{}", std::process::id(), hex(&random(8)?)));
    let tmp = path.with_file_name(name);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts
        .open(&tmp)
        .with_context(|| format!("writing {}", tmp.display()))?;
    let done = f
        .write_all(bytes)
        .and_then(|()| f.sync_all())
        .map_err(anyhow::Error::from);
    drop(f);
    let done = done.and_then(|()| {
        std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

/// Run `f` holding an exclusive lock (`<file>.lock`, an OS file lock: released when the process
/// dies), so that read-modify-write cycles of one state file never interleave, in this process or
/// across processes.
pub(crate) fn locked<T>(path: &Path, f: impl FnOnce() -> Result<T>) -> Result<T> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".lock");
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_file_name(name))
        .with_context(|| format!("locking {}", path.display()))?;
    lock.lock()
        .with_context(|| format!("locking {}", path.display()))?;
    let out = f();
    let _ = lock.unlock();
    out
}

/// A JSON state file: absent is empty; present but unreadable or unparseable is an error, never
/// silently replaced.
pub(crate) fn read_state<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T> {
    match std::fs::read_to_string(path) {
        Ok(t) => serde_json::from_str(&t).map_err(|e| {
            anyhow!(
                "{} exists but cannot be parsed ({e}). Refusing to continue, so nothing is overwritten: fix or move the file",
                path.display()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(anyhow!("cannot read {}: {e}", path.display())),
    }
}

struct Identity_ {
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}

/// A new self-signed ECDSA P-256 certificate and its key, as PEM.
fn generate_pems() -> Result<(String, String)> {
    let made = rcgen::generate_simple_self_signed(vec!["prism".to_string()])
        .context("generating the server certificate")?;
    Ok((made.cert.pem(), made.signing_key.serialize_pem()))
}

/// The server's certificate and key: made once (ECDSA P-256, self-signed), then reused.
fn load_identity() -> Result<Identity_> {
    let (cert_file, key_file) = (dir().join("serve-cert.pem"), dir().join("serve-key.pem"));
    if !cert_file.exists() || !key_file.exists() {
        let (cert_pem, key_pem) = generate_pems()?;
        // The key first: a certificate without its key is useless, a key without one is replaced.
        write_private(&key_file, key_pem.as_bytes())?;
        write_private(&cert_file, cert_pem.as_bytes())?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key_file)?.permissions().mode();
        if mode & 0o077 != 0 {
            bail!(
                "{} is readable by other users (mode {:o}); run `chmod 600` on it, as ssh requires for its keys",
                key_file.display(),
                mode & 0o777
            );
        }
    }
    Ok(Identity_ {
        cert: CertificateDer::from_pem_file(&cert_file)
            .with_context(|| format!("reading {}", cert_file.display()))?,
        key: PrivateKeyDer::from_pem_file(&key_file)
            .with_context(|| format!("reading {}", key_file.display()))?,
    })
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct ClientRec {
    name: String,
    /// SHA-256 of the client's token, hex. The token itself is never stored here.
    token_sha256: String,
    created: u64,
}

/// The paired clients, in `serve-clients.json`. Read fresh for every check, so `--revoke` from
/// another process takes effect on the next connection.
mod clients {
    use super::*;

    fn file() -> PathBuf {
        dir().join("serve-clients.json")
    }

    /// The list, or an error when the file exists and is damaged.
    pub fn try_list() -> Result<Vec<ClientRec>> {
        read_state(&file())
    }

    /// For authentication: a damaged file authenticates nobody (fails closed).
    pub fn list() -> Vec<ClientRec> {
        try_list().unwrap_or_default()
    }

    pub fn has(name: &str) -> bool {
        list().iter().any(|c| c.name == name)
    }

    pub fn add(name: &str, token: &str) -> Result<()> {
        add_in(&file(), name, token)
    }

    pub fn revoke(name: &str) -> Result<bool> {
        revoke_in(&file(), name)
    }

    pub(super) fn add_in(path: &Path, name: &str, token: &str) -> Result<()> {
        locked(path, || {
            let mut all: Vec<ClientRec> = read_state(path)?;
            if all.iter().any(|c| c.name == name) {
                bail!("a client named {name:?} is already paired; revoke it first or pair with another --name");
            }
            all.push(ClientRec {
                name: name.to_string(),
                token_sha256: sha256_hex(token.as_bytes()),
                created: now_secs(),
            });
            write_private(path, serde_json::to_string_pretty(&all)?.as_bytes())
        })
    }

    /// Whether a client was removed; the file is written only then.
    pub(super) fn revoke_in(path: &Path, name: &str) -> Result<bool> {
        locked(path, || {
            let mut all: Vec<ClientRec> = read_state(path)?;
            let before = all.len();
            all.retain(|c| c.name != name);
            if all.len() == before {
                return Ok(false);
            }
            write_private(path, serde_json::to_string_pretty(&all)?.as_bytes())?;
            Ok(true)
        })
    }

    /// Whether `token` is the one paired for `name`. Both sides of the comparison are hashes of
    /// fixed length, compared in constant time; an unknown name is compared against a dummy hash,
    /// so it costs the same as a wrong token.
    pub fn check(name: &str, token: &str) -> bool {
        let given = sha256_hex(token.as_bytes());
        let mut ok = false;
        let mut found = false;
        for c in list() {
            if c.name == name {
                found = true;
                ok = same(&c.token_sha256, &given);
            }
        }
        if !found {
            let _ = same(&given, &given);
        }
        found && ok
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct Pinned {
    /// SHA-256 of the server's certificate, hex.
    fingerprint: String,
    name: String,
    /// The secret half of the credential. This file is as good as a key: keep it 0600.
    token: String,
}

/// What this client has paired with, in `remote-tls.json`, by `host:port`.
mod pins {
    use super::*;

    fn file() -> PathBuf {
        dir().join("remote-tls.json")
    }

    fn read() -> Result<BTreeMap<String, Pinned>> {
        read_state(&file())
    }

    /// What was pinned for `addr`; an error when the file exists and is damaged (that is not
    /// "not paired": the person should hear it and fix the file).
    pub fn load(addr: &str) -> Result<Option<Pinned>> {
        Ok(read()?.get(&addr.to_lowercase()).cloned())
    }

    /// Fails when the pin file is damaged. `pair` asks this before it connects, so a damaged
    /// file cannot make the server spend a code and record a client this machine then cannot keep.
    pub fn ensure_readable() -> Result<()> {
        read().map(|_| ())
    }

    pub fn save(addr: &str, p: Pinned) -> Result<()> {
        locked(&file(), || {
            let mut all = read()?;
            all.insert(addr.to_lowercase(), p);
            write_private(&file(), serde_json::to_string_pretty(&all)?.as_bytes())
        })
    }
}

// ---- TLS plumbing ----

/// The ring provider (X25519, P-256 and P-384 key exchange; AES-GCM and ChaCha20-Poly1305). The
/// crate is built without its `tls12` feature, so only TLS 1.3 suites exist at all. ring has no
/// post-quantum key exchange, which is why rustls marks this constructor deprecated.
#[allow(deprecated)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(ring_provider::default_provider())
}

/// Checks the server's certificate against a pinned fingerprint, exact match only: no CA, no host
/// name, no dates. With no pin (pairing) any certificate is accepted *for the handshake*, and the
/// PAKE then decides, because its identities contain the fingerprint seen here. The handshake
/// signature is always verified, so the server does hold the key of the certificate it showed.
#[derive(Debug)]
struct Pin {
    pin: Option<String>,
    algs: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Pin {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if let Some(pin) = &self.pin {
            let seen = fingerprint(end_entity);
            if !same(&seen, pin) {
                return Err(rustls::Error::General(format!(
                    "server certificate {seen} does not match the pinned {pin}"
                )));
            }
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _m: &[u8],
        _c: &CertificateDer<'_>,
        _d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 is not supported".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

fn client_config(pin: Option<String>) -> Result<Arc<ClientConfig>> {
    let p = provider();
    let verifier = Pin {
        pin,
        algs: p.signature_verification_algorithms,
    };
    let mut cfg = ClientConfig::builder_with_provider(p)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    cfg.enable_sni = false;
    cfg.resumption = rustls::client::Resumption::disabled();
    Ok(Arc::new(cfg))
}

fn server_config(id: &Identity_) -> Result<Arc<ServerConfig>> {
    let mut cfg = ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(vec![id.cert.clone()], id.key.clone_key())?;
    cfg.send_tls13_tickets = 0;
    Ok(Arc::new(cfg))
}

/// Where a connection may wait: until `until`, unless it has been opened (authenticated).
struct Gate {
    until: Instant,
    open: AtomicBool,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            until: Instant::now() + AUTH_WINDOW,
            open: AtomicBool::new(false),
        })
    }

    fn expired(&self) -> bool {
        !self.open.load(Ordering::SeqCst) && Instant::now() > self.until
    }
}

/// One TLS stream shared by a reader and a writer. The socket has a short read timeout, so the
/// reader never holds the lock for long and a write can always get in.
struct Link<S> {
    stream: Mutex<S>,
    closed: AtomicBool,
    gate: Arc<Gate>,
}

struct PipeReader<S>(Arc<Link<S>>);
struct PipeWriter<S>(Arc<Link<S>>);

fn would_block(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

impl<S: Read + Write> Read for PipeReader<S> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.0.closed.load(Ordering::SeqCst) {
                return Ok(0);
            }
            if self.0.gate.expired() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            let r = self.0.stream.lock().map_err(poisoned)?.read(buf);
            match r {
                Err(e) if would_block(&e) => std::thread::sleep(Duration::from_millis(2)),
                // A peer that just closes the socket ends the stream like any other close.
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(0),
                other => return other,
            }
        }
    }
}

impl<S: Read + Write> Write for PipeWriter<S> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.0.closed.load(Ordering::SeqCst) {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        let mut s = self.0.stream.lock().map_err(poisoned)?;
        let n = s.write(buf)?;
        s.flush()?;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.stream.lock().map_err(poisoned)?.flush()
    }
}

fn poisoned<T>(_: T) -> std::io::Error {
    std::io::Error::other("the connection was poisoned")
}

/// What `dial` hands the rpc client: a reader and a writer for JSON lines, and how to hang up.
pub struct Pipe {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub close: Box<dyn FnMut() + Send>,
}

/// A buffered reader, a writer and the hang-up of one connection.
type Halves<S> = (
    BufReader<PipeReader<S>>,
    PipeWriter<S>,
    Box<dyn FnMut() + Send>,
);

/// Wrap a handshaken TLS stream into a reader, a writer and a closer.
fn pipe<S: Read + Write + Send + 'static>(
    stream: S,
    sock: TcpStream,
    gate: Arc<Gate>,
    goodbye: fn(&mut S),
) -> Halves<S> {
    let link = Arc::new(Link {
        stream: Mutex::new(stream),
        closed: AtomicBool::new(false),
        gate,
    });
    let closer = {
        let link = link.clone();
        Box::new(move || {
            link.closed.store(true, Ordering::SeqCst);
            if let Ok(mut s) = link.stream.try_lock() {
                goodbye(&mut s);
                let _ = s.flush();
            }
            let _ = sock.shutdown(Shutdown::Both);
        }) as Box<dyn FnMut() + Send>
    };
    (
        BufReader::new(PipeReader(link.clone())),
        PipeWriter(link),
        closer,
    )
}

/// Drive the TLS handshake to its end on a socket with a short read timeout.
fn handshake<C, D>(conn: &mut C, sock: &mut TcpStream, deadline: Instant) -> Result<()>
where
    C: std::ops::DerefMut<Target = rustls::ConnectionCommon<D>>,
{
    while conn.is_handshaking() {
        if Instant::now() > deadline {
            bail!("the TLS handshake timed out");
        }
        match conn.complete_io(sock) {
            Ok(_) => {}
            Err(e) if would_block(&e) => {}
            Err(e) => return Err(anyhow!("{e}")),
        }
    }
    Ok(())
}

/// One JSON line, at most `MAX_AUTH_LINE` bytes.
fn read_json(r: &mut impl BufRead) -> Result<Value> {
    let mut line = String::new();
    let n = r.by_ref().take(MAX_AUTH_LINE).read_line(&mut line)?;
    if n == 0 || !line.ends_with('\n') {
        bail!("the connection closed or sent an oversized line");
    }
    serde_json::from_str(line.trim()).map_err(|_| anyhow!("not a JSON line"))
}

fn send_json(w: &mut impl Write, v: &Value) -> Result<()> {
    let mut line = v.to_string().into_bytes();
    line.push(b'\n');
    w.write_all(&line)?;
    w.flush()?;
    Ok(())
}

fn tcp(sock: &TcpStream) -> Result<()> {
    sock.set_nodelay(true).ok();
    sock.set_read_timeout(Some(POLL))?;
    // A peer that stops reading must not pin a writer for ever.
    sock.set_write_timeout(Some(Duration::from_secs(30)))?;
    Ok(())
}

// ---- the client ----

fn connect_tcp(addr: &str) -> Result<TcpStream> {
    let addrs: Vec<SocketAddr> = addr
        .to_socket_addrs()
        .with_context(|| format!("cannot resolve {addr}"))?
        .collect();
    let mut last = None;
    for a in &addrs {
        match TcpStream::connect_timeout(a, Duration::from_secs(10)) {
            Ok(s) => return Ok(s),
            Err(e) => last = Some(e),
        }
    }
    Err(match last {
        Some(e) => anyhow!("cannot connect to {addr}: {e}"),
        None => anyhow!("{addr} did not resolve to an address"),
    })
}

/// A handshaken client connection: TLS is up, nothing is authenticated yet.
struct Open {
    stream: StreamOwned<ClientConnection, TcpStream>,
    sock: TcpStream,
    /// SHA-256 of the certificate the server showed.
    fingerprint: String,
    exporter: Vec<u8>,
}

fn open(addr: &str, pin: Option<String>) -> Result<Open> {
    let sock = connect_tcp(addr)?;
    tcp(&sock)?;
    let pinned = pin.is_some();
    let mut conn = ClientConnection::new(
        client_config(pin)?,
        ServerName::try_from("prism").expect("a valid name"),
    )?;
    let mut hs_sock = sock.try_clone()?;
    handshake(&mut conn, &mut hs_sock, Instant::now() + AUTH_WINDOW).map_err(|e| {
        let m = e.to_string();
        if pinned && m.contains("does not match the pinned") {
            anyhow!("{addr} presented a different certificate than the one pinned when you paired ({m}). Refusing to connect: it may be an attacker, or the server's identity was regenerated. If you trust the change, pair again with `prism remote pair {addr}`")
        } else {
            anyhow!("TLS handshake with {addr} failed: {m}")
        }
    })?;
    let der = conn
        .peer_certificates()
        .and_then(|c| c.first())
        .ok_or_else(|| anyhow!("the server sent no certificate"))?;
    let fingerprint = fingerprint(der);
    let exporter = conn
        .export_keying_material([0u8; 32], EXPORTER_LABEL, None)
        .map_err(|e| anyhow!("{e}"))?
        .to_vec();
    Ok(Open {
        stream: StreamOwned::new(conn, sock.try_clone()?),
        sock,
        fingerprint,
        exporter,
    })
}

/// Connect with the credential saved by `pair` and authenticate; the returned pipe carries the
/// same JSON-RPC lines as `prism rpc` over ssh.
pub fn dial(addr: &str) -> Result<Pipe> {
    let Some(p) = pins::load(addr)? else {
        return Err(crate::client::NotPaired {
            addr: addr.to_string(),
        }
        .into());
    };
    let o = open(addr, Some(p.fingerprint.clone()))?;
    let gate = Gate::new();
    let (mut reader, mut writer, close) = pipe(o.stream, o.sock, gate.clone(), |s| {
        s.conn.send_close_notify();
    });
    send_json(
        &mut writer,
        &json!({ "auth": "token", "name": p.name, "token": p.token }),
    )?;
    let reply = read_json(&mut reader).map_err(|e| anyhow!("{addr} did not answer: {e}"))?;
    if reply["ok"] != true {
        bail!(
            "{addr} refused this client: {}. If it was revoked, pair again with `prism remote pair {addr}`",
            reply["error"].as_str().unwrap_or("authentication failed")
        );
    }
    gate.open.store(true, Ordering::SeqCst);
    Ok(Pipe {
        reader: Box::new(reader),
        writer: Box::new(writer),
        close,
    })
}

/// The direct TLS transport: `tls://host:port` as a [`Transport`], next to `SshTransport`. The server
/// is already running, so the launch command is ignored; the pinned certificate and the saved
/// token authenticate the connection (see [`dial`]).
pub struct TlsTransport;

impl Transport for TlsTransport {
    fn launch(&self, host: &str, _command: &str) -> Result<RpcLink> {
        let addr = host.strip_prefix(TLS_SCHEME).unwrap_or(host);
        let pipe = dial(addr)?;
        Ok(RpcLink {
            stdin: pipe.writer,
            stdout: pipe.reader,
            stderr: Box::new(std::io::empty()),
            peer: Box::new(TlsPeer(Some(pipe.close))),
        })
    }
}

/// A TLS connection has no process behind it: hanging up is all there is to end.
struct TlsPeer(Option<Box<dyn FnMut() + Send>>);

impl TlsPeer {
    fn hang_up(&mut self) {
        if let Some(mut close) = self.0.take() {
            close();
        }
    }
}

impl Peer for TlsPeer {
    fn kill(&mut self) {
        self.hang_up();
    }
    fn wait(&mut self) -> Option<i32> {
        None
    }
    /// `Client::close` asks this after dropping its writer and waits for "ended": for TLS that
    /// is the moment to hang up (the server then sees end of input), so asking does it.
    fn try_wait(&mut self) -> Option<Option<i32>> {
        self.hang_up();
        Some(None)
    }
}

/// `prism remote pair HOST:PORT`: ask for the code, run the PAKE, pin the certificate and keep
/// the credential.
pub fn pair(addr: &str, name: Option<&str>) -> Result<()> {
    let addr = addr.strip_prefix("tls://").unwrap_or(addr);
    let addr = addr.split('/').next().unwrap_or(addr);
    let name = name.map(String::from).unwrap_or_else(default_name);
    if !valid_name(&name) {
        bail!("a client name is 1 to 32 letters, digits, '-', '_' or '.', not {name:?}");
    }
    // Before anything is typed or sent: a damaged pin file refuses here, so no server code is spent.
    pins::ensure_readable()?;
    // The code is read before connecting: the server gives a connection only a few seconds to
    // authenticate, and a person types slowly.
    eprint!("Pairing code shown by the server: ");
    std::io::stderr().flush().ok();
    let mut typed = String::new();
    std::io::stdin().read_line(&mut typed)?;
    let code = normalise_code(&typed);
    if code.len() != CODE_LEN {
        bail!("a pairing code is {CODE_LEN} characters, like ABCD-EFGH");
    }
    let o = open(addr, None)?;
    eprintln!(
        "connected to {addr} (TLS 1.3); server certificate sha256 {}",
        o.fingerprint
    );
    let (id_a, id_b) = pake_identities(&name, &o.fingerprint, &o.exporter);
    let (state, msg) = Spake2::<Ed25519Group>::start_a(
        &Password::new(code.as_bytes()),
        &Identity::new(&id_a),
        &Identity::new(&id_b),
    );
    let fp = o.fingerprint.clone();
    let (mut reader, mut writer, mut close) = pipe(o.stream, o.sock, Gate::new(), |s| {
        s.conn.send_close_notify()
    });
    let result = (|| -> Result<String> {
        send_json(
            &mut writer,
            &json!({ "auth": "pair", "name": name, "msg": hex(&msg) }),
        )?;
        let reply = read_json(&mut reader)?;
        if let Some(e) = reply["error"].as_str() {
            bail!("{addr} refused to pair: {e}");
        }
        let their = reply["msg"].as_str().and_then(unhex);
        let confirm = reply["confirm"].as_str().and_then(unhex);
        let (Some(their), Some(confirm)) = (their, confirm) else {
            bail!("{addr} sent a pairing reply that was not understood");
        };
        let key = state
            .finish(&their)
            .map_err(|e| anyhow!("pairing failed: {e}"))?;
        // The server proves it knows the code before this side sends anything that depends on it.
        if !tag_ok(&key, b"prism server confirm", &confirm) {
            bail!("the pairing code was wrong, or this is not the server that showed it (a different certificate or session). Nothing was saved");
        }
        send_json(
            &mut writer,
            &json!({ "confirm": hex(&tag(&key, b"prism client confirm")) }),
        )?;
        let done = read_json(&mut reader)?;
        if done["ok"] != true {
            bail!(
                "{addr} refused to pair: {}",
                done["error"].as_str().unwrap_or("unknown reason")
            );
        }
        Ok(token_from_key(&key))
    })();
    close();
    let token = result?;
    pins::save(
        addr,
        Pinned {
            fingerprint: fp.clone(),
            name: name.clone(),
            token,
        },
    )?;
    println!("paired with {addr} as {name}; pinned certificate sha256 {fp}");
    println!(
        "use it as tls://{addr}/PATH, for example: prism remote sessions tls://{addr}/srv/app"
    );
    Ok(())
}

fn default_name() -> String {
    let host = ["HOSTNAME", "COMPUTERNAME", "HOST"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "client".to_string());
    let clean: String = host
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    if clean.is_empty() {
        "client".into()
    } else {
        clean
    }
}

// ---- the server ----

struct Pairing {
    code: String,
    expires: Instant,
    attempts_left: u8,
}

#[derive(Default)]
struct Limiter {
    fails: HashMap<IpAddr, (u32, Instant)>,
}

/// What the limiter counts by: IPv4-mapped addresses as IPv4, IPv6 by its /64 (one network hands
/// out unlimited addresses).
fn bucket(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6((u128::from(v6) & (u128::MAX << 64)).into()),
        v4 => v4,
    }
}

impl Limiter {
    fn blocked(&mut self, ip: IpAddr) -> bool {
        let ip = bucket(ip);
        match self.fails.get(&ip) {
            Some((n, at)) if at.elapsed() < LOCKOUT => *n >= MAX_FAILS,
            Some(_) => {
                self.fails.remove(&ip);
                false
            }
            None => false,
        }
    }

    fn fail(&mut self, ip: IpAddr) {
        let ip = bucket(ip);
        if self.fails.len() >= MAX_TRACKED && !self.fails.contains_key(&ip) {
            self.fails.retain(|_, (_, at)| at.elapsed() < LOCKOUT);
            if self.fails.len() >= MAX_TRACKED {
                // Still full of live entries: forget the oldest.
                if let Some(old) = self
                    .fails
                    .iter()
                    .min_by_key(|(_, (_, at))| *at)
                    .map(|(k, _)| *k)
                {
                    self.fails.remove(&old);
                }
            }
        }
        let e = self.fails.entry(ip).or_insert((0, Instant::now()));
        if e.1.elapsed() >= LOCKOUT {
            *e = (0, Instant::now());
        }
        e.0 += 1;
        // The lockout runs from the last failure.
        e.1 = Instant::now();
    }
}

/// Connections that have not authenticated yet, in total and per address, so idle sockets from one
/// place cannot crowd out everybody else.
#[derive(Default)]
struct Admission {
    total: usize,
    per_ip: HashMap<IpAddr, usize>,
}

impl Admission {
    fn enter(&mut self, ip: IpAddr, max_total: usize, max_ip: usize) -> bool {
        let n = self.per_ip.entry(bucket(ip)).or_insert(0);
        if self.total >= max_total || *n >= max_ip {
            return false;
        }
        *n += 1;
        self.total += 1;
        true
    }

    fn leave(&mut self, ip: IpAddr) {
        let key = bucket(ip);
        if let Some(n) = self.per_ip.get_mut(&key) {
            *n -= 1;
            if *n == 0 {
                self.per_ip.remove(&key);
            }
            self.total -= 1;
        }
    }
}

/// A pre-authentication slot, given back when dropped (or when the connection authenticates).
struct PreSlot {
    server: Arc<Server>,
    ip: IpAddr,
    held: bool,
}

impl PreSlot {
    fn enter(server: &Arc<Server>, ip: IpAddr) -> Option<Self> {
        let ok = server
            .pre
            .lock()
            .unwrap()
            .enter(ip, MAX_PREAUTH, MAX_PREAUTH_PER_IP);
        ok.then(|| Self {
            server: server.clone(),
            ip,
            held: true,
        })
    }

    fn release(&mut self) {
        if std::mem::take(&mut self.held) {
            self.server.pre.lock().unwrap().leave(self.ip);
        }
    }
}

impl Drop for PreSlot {
    fn drop(&mut self) {
        self.release();
    }
}

/// An authenticated connection, counted until dropped (also when its thread panics).
struct Live(Arc<Server>);

impl Live {
    fn enter(server: &Arc<Server>) -> Option<Self> {
        let n = server.active.fetch_add(1, Ordering::SeqCst);
        let guard = Self(server.clone());
        (n < MAX_CONNECTIONS).then_some(guard)
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Why a connection was turned away: `public` is all the peer is told, `detail` goes to the log.
struct Refused {
    public: &'static str,
    detail: anyhow::Error,
    /// Whether it counts toward the address lockout.
    count: bool,
}

impl Refused {
    fn new(public: &'static str, detail: impl Into<anyhow::Error>) -> Self {
        Self {
            public,
            detail: detail.into(),
            count: true,
        }
    }
}

struct Server {
    config: Arc<ServerConfig>,
    fingerprint: String,
    pairing: Mutex<Option<Pairing>>,
    limiter: Mutex<Limiter>,
    pre: Mutex<Admission>,
    active: AtomicUsize,
    ttl: Duration,
    serve_rpc: RpcServer,
    /// Hosted by a Prism window: the live code is mirrored to the state folder for Settings.
    mirror: bool,
}

impl Server {
    fn issue_code(&self) -> Result<String> {
        let code = new_code()?;
        *self.pairing.lock().unwrap() = Some(Pairing {
            code: code.clone(),
            expires: Instant::now() + self.ttl,
            attempts_left: CODE_ATTEMPTS,
        });
        if self.mirror {
            crate::access::host::set_control_code(Some((&show_code(&code), self.ttl)));
        }
        Ok(code)
    }

    /// The code if one could be tried now, without using up an attempt.
    fn peek_code(&self) -> Option<String> {
        let g = self.pairing.lock().unwrap();
        g.as_ref()
            .filter(|p| Instant::now() <= p.expires && p.attempts_left > 0)
            .map(|p| p.code.clone())
    }

    /// Use up one attempt; the code if one may be tried now.
    fn take_attempt(&self) -> Option<String> {
        let mut g = self.pairing.lock().unwrap();
        let p = g.as_mut()?;
        if Instant::now() > p.expires || p.attempts_left == 0 {
            *g = None;
            self.unmirror();
            return None;
        }
        p.attempts_left -= 1;
        let code = p.code.clone();
        if p.attempts_left == 0 {
            // Spent: nothing more can be tried against it, whatever the outcome of this attempt.
            *g = None;
            self.unmirror();
        }
        Some(code)
    }

    fn fail(&self, ip: IpAddr) {
        self.limiter.lock().unwrap().fail(ip);
    }

    fn unmirror(&self) {
        if self.mirror {
            crate::access::host::set_control_code(None);
        }
    }
}

pub struct ServeOptions {
    pub listen: String,
    pub allow_public: bool,
    /// Show a pairing code even though clients are already paired.
    pub pair: bool,
    /// Serves the rpc protocol on an authenticated connection (`prism rpc`'s loop lives in the
    /// prism crate; this module only carries the bytes).
    pub serve_rpc: RpcServer,
}

/// Runs the rpc server over a line reader and a writer until the reader ends.
pub type RpcServer = fn(Box<dyn BufRead>, Box<dyn Write + Send>) -> Result<()>;

/// Addresses that are not the open internet: loopback, RFC 1918 private, CGNAT 100.64.0.0/10
/// (tailnets), link-local, and IPv6 unique-local (fc00::/7). Expects a canonical address.
fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// Only private addresses may be listened on, unless `--allow-public` says otherwise. The address
/// is canonicalised first, so `[::ffff:0.0.0.0]` is the wildcard it really is.
fn check_listen(listen: &str, allow_public: bool) -> Result<SocketAddr> {
    let addr: SocketAddr = listen
        .parse()
        .map_err(|_| anyhow!("--listen takes ADDRESS:PORT with a numeric address, like 100.64.0.1:7443 or 127.0.0.1:7443, not {listen:?}"))?;
    let addr = SocketAddr::new(addr.ip().to_canonical(), addr.port());
    if !allow_public && !is_private_ip(addr.ip()) {
        bail!("refusing to listen on {addr}: that is every network interface or a public address. Listen on one private address (loopback, a LAN address, a tailnet address such as 100.x.y.z:7443, or an IPv6 fc00::/7 address) or, if you really mean it, add --allow-public");
    }
    Ok(addr)
}

/// `prism serve --list-clients`.
pub fn list_clients() -> Result<()> {
    let id = load_identity()?;
    println!("certificate sha256 {}", fingerprint(&id.cert));
    let all = clients::try_list()?;
    if all.is_empty() {
        println!("no paired clients");
    }
    for c in all {
        println!("{}\tpaired {}", c.name, c.created);
    }
    Ok(())
}

/// `prism serve --revoke NAME`.
pub fn revoke(name: &str) -> Result<()> {
    if !clients::revoke(name)? {
        bail!("no paired client named {name:?} (see `prism serve --list-clients`)");
    }
    println!(
        "revoked {name}; it can no longer connect (open connections end within a few seconds)"
    );
    Ok(())
}

/// `prism serve`: listen, print the certificate fingerprint and a pairing code, answer clients.
pub fn serve(opts: &ServeOptions) -> Result<()> {
    let addr = check_listen(&opts.listen, opts.allow_public)?;
    let listener = TcpListener::bind(addr).with_context(|| format!("cannot listen on {addr}"))?;
    serve_on(listener, opts, None)
}

/// A server hosted by a running Prism (Settings > Remote access): it ends when `stop` is set,
/// always shows a code at start, and mirrors its live code to the state folder.
pub struct Hosted {
    pub stop: Arc<AtomicBool>,
}

/// Check the address `prism serve` would listen on (private only unless `allow_public`).
pub fn listen_addr(listen: &str, allow_public: bool) -> Result<SocketAddr> {
    check_listen(listen, allow_public)
}

/// Serve on a bound listener; `hosted` when a Prism window hosts it.
pub fn serve_on(listener: TcpListener, opts: &ServeOptions, hosted: Option<&Hosted>) -> Result<()> {
    // A damaged client list stops the server: it would otherwise look empty and be overwritten.
    let paired = clients::try_list()?;
    let id = load_identity()?;
    let ttl = std::env::var("PRISM_PAIR_TTL_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map_or(CODE_TTL, |s| Duration::from_secs(s).min(CODE_TTL));
    let server = Arc::new(Server {
        config: server_config(&id)?,
        fingerprint: fingerprint(&id.cert),
        pairing: Mutex::new(None),
        limiter: Mutex::new(Limiter::default()),
        pre: Mutex::new(Admission::default()),
        active: AtomicUsize::new(0),
        ttl,
        serve_rpc: opts.serve_rpc,
        mirror: hosted.is_some(),
    });
    // Hosted inside a window (the terminal app draws on stdout), it prints nothing.
    if hosted.is_none() {
        println!(
            "prism serve: listening on {} (TLS 1.3 only)",
            listener.local_addr()?
        );
        println!("certificate sha256 {}", server.fingerprint);
    }
    fn announce(s: &Server) -> Result<()> {
        let code = s.issue_code()?;
        if s.mirror {
            return Ok(());
        }
        println!(
            "pairing code: {} (valid {} minutes, {CODE_ATTEMPTS} attempts)",
            show_code(&code),
            s.ttl.as_secs().div_ceil(60)
        );
        Ok(())
    }
    if opts.pair || paired.is_empty() || hosted.is_some() {
        announce(&server)?;
    } else {
        println!("no pairing code is active; press Enter here, or restart with --pair, to get one");
    }
    if let Some(h) = hosted {
        listener.set_nonblocking(true)?;
        loop {
            if h.stop.load(Ordering::SeqCst) {
                server.unmirror();
                return Ok(());
            }
            match listener.accept() {
                Ok((sock, _)) => {
                    sock.set_nonblocking(false)?;
                    admit(&server, sock);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if crate::access::host::take_control_code_request() {
                        let _ = announce(&server);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }
    if std::io::stdin().is_terminal() {
        let server = server.clone();
        std::thread::spawn(move || {
            for _ in std::io::stdin().lines().map_while(Result::ok) {
                let _ = announce(&server);
            }
        });
    }
    for sock in listener.incoming() {
        let Ok(sock) = sock else { continue };
        admit(&server, sock);
    }
    Ok(())
}

/// Take one connection: refuse an address shut out or over its share, else answer it on a thread.
fn admit(server: &Arc<Server>, sock: TcpStream) {
    let Ok(peer) = sock.peer_addr() else { return };
    let ip = peer.ip();
    if server.limiter.lock().unwrap().blocked(ip) {
        return;
    }
    let Some(slot) = PreSlot::enter(server, ip) else {
        return;
    };
    let server = server.clone();
    std::thread::spawn(move || {
        if let Err(e) = handle(&server, sock, ip, slot) {
            if !server.mirror {
                eprintln!("connection from {ip}: {e:#}");
            }
        }
    });
}

fn handle(server: &Arc<Server>, sock: TcpStream, ip: IpAddr, mut slot: PreSlot) -> Result<()> {
    tcp(&sock)?;
    // One deadline covers the TLS handshake and authentication.
    let gate = Gate::new();
    let mut conn = ServerConnection::new(server.config.clone())?;
    let mut hs_sock = sock.try_clone()?;
    if let Err(e) = handshake(&mut conn, &mut hs_sock, gate.until) {
        server.fail(ip);
        return Err(e);
    }
    let exporter = conn
        .export_keying_material([0u8; 32], EXPORTER_LABEL, None)
        .map_err(|e| anyhow!("{e}"))?
        .to_vec();
    let (mut reader, mut writer, mut close) = pipe(
        StreamOwned::new(conn, sock.try_clone()?),
        sock,
        gate.clone(),
        |s| s.conn.send_close_notify(),
    );
    let first = read_json(&mut reader);
    let name = match authenticate(server, &mut reader, &mut writer, first, &exporter) {
        Ok(Some(name)) => name,
        Ok(None) => {
            close();
            return Ok(());
        }
        Err(r) => {
            if r.count {
                server.fail(ip);
            }
            let _ = send_json(&mut writer, &json!({ "ok": false, "error": r.public }));
            close();
            return Err(r.detail);
        }
    };
    slot.release();
    let Some(_live) = Live::enter(server) else {
        close();
        bail!("too many open connections");
    };
    gate.open.store(true, Ordering::SeqCst);
    // End the connection when the client is revoked (or re-paired) while it is open.
    let token_hash = clients::list()
        .into_iter()
        .find(|c| c.name == name)
        .map(|c| c.token_sha256);
    let over = Arc::new(AtomicBool::new(false));
    let close = Arc::new(Mutex::new(close));
    {
        let (over, close) = (over.clone(), close.clone());
        std::thread::spawn(move || {
            while !over.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_secs(1));
                let still = clients::list()
                    .iter()
                    .any(|c| c.name == name && Some(&c.token_sha256) == token_hash.as_ref());
                if !still && !over.load(Ordering::SeqCst) {
                    (close.lock().unwrap())();
                    return;
                }
            }
        });
    }
    let res = (server.serve_rpc)(Box::new(reader), Box::new(writer));
    over.store(true, Ordering::SeqCst);
    (close.lock().unwrap())();
    res
}

/// The first line of a connection. `Ok(Some(name))`: a client authenticated, go on with rpc.
/// `Ok(None)`: a pairing finished and the connection is done. `Err`: refused.
fn authenticate<S: Read + Write>(
    server: &Server,
    reader: &mut BufReader<PipeReader<S>>,
    writer: &mut PipeWriter<S>,
    first: Result<Value>,
    exporter: &[u8],
) -> Result<Option<String>, Refused> {
    let first = first.map_err(|e| Refused::new(AUTH_FAILED, e))?;
    let name = first["name"].as_str().unwrap_or("");
    if !valid_name(name) {
        return Err(Refused::new(AUTH_FAILED, anyhow!("no valid client name")));
    }
    match first["auth"].as_str() {
        Some("token") => {
            let token = first["token"].as_str().unwrap_or("");
            if clients::check(name, token) {
                send_json(writer, &json!({ "ok": true }))
                    .map_err(|e| Refused::new(AUTH_FAILED, e))?;
                Ok(Some(name.to_string()))
            } else {
                Err(Refused::new(AUTH_FAILED, anyhow!("wrong name or token")))
            }
        }
        Some("pair") => {
            pair_server(server, reader, writer, &first, name, exporter)?;
            Ok(None)
        }
        _ => Err(Refused::new(AUTH_FAILED, anyhow!("no auth method"))),
    }
}

fn pair_server<S: Read + Write>(
    server: &Server,
    reader: &mut BufReader<PipeReader<S>>,
    writer: &mut PipeWriter<S>,
    first: &Value,
    name: &str,
    exporter: &[u8],
) -> Result<(), Refused> {
    let no = |why: &str| Refused::new(PAIR_FAILED, anyhow!("{why}"));
    // Everything that costs nothing is checked before an attempt is used up: a junk message from a
    // stranger must not burn the code.
    let msg = first["msg"]
        .as_str()
        .and_then(unhex)
        .filter(|m| m.len() == 33)
        .ok_or_else(|| no("bad pairing message"))?;
    // Whether a code is live and whether the name is taken must not show in what the peer sees.
    // So in both cases the exchange goes on exactly as for a real attempt, against a random
    // password nobody knows, and ends in the same generic refusal; the reason is only in the log.
    let live = server.peek_code();
    let taken = clients::has(name);
    let decoy = live.is_none() || taken;
    let password = match &live {
        Some(c) if !taken => c.clone().into_bytes(),
        _ => random(CODE_LEN).map_err(|e| Refused::new(PAIR_FAILED, e))?,
    };
    let (id_a, id_b) = pake_identities(name, &server.fingerprint, exporter);
    let (state, mine) = Spake2::<Ed25519Group>::start_b(
        &Password::new(&password),
        &Identity::new(&id_a),
        &Identity::new(&id_b),
    );
    let key = state.finish(&msg).map_err(|_| no("bad pairing message"))?;
    // A well-formed attempt: now it costs one (when there is a code to spend it on).
    if let Some(code) = &live {
        match server.take_attempt() {
            Some(c) if same(&c, code) => {}
            _ => return Err(no("the pairing code changed or ran out of attempts")),
        }
    }
    send_json(
        writer,
        &json!({ "msg": hex(&mine), "confirm": hex(&tag(&key, b"prism server confirm")) }),
    )
    .map_err(|e| Refused::new(PAIR_FAILED, e))?;
    let reply = read_json(reader).map_err(|e| {
        // A client that went quiet mid-pairing is slow, not guessing.
        let slow = e
            .downcast_ref::<std::io::Error>()
            .is_some_and(|x| x.kind() == std::io::ErrorKind::TimedOut);
        let mut r = Refused::new(PAIR_FAILED, e);
        r.count = !slow;
        r
    })?;
    let confirm = reply["confirm"]
        .as_str()
        .and_then(unhex)
        .unwrap_or_default();
    if decoy {
        return Err(no(if taken {
            "a client with that name is already paired"
        } else {
            "no pairing code is active (none issued, expired, or out of attempts)"
        }));
    }
    if !tag_ok(&key, b"prism client confirm", &confirm) {
        return Err(no("pairing code was wrong"));
    }
    clients::add(name, &token_from_key(&key)).map_err(|e| Refused::new(PAIR_FAILED, e))?;
    // The code is spent once it has paired a client.
    *server.pairing.lock().unwrap() = None;
    server.unmirror();
    send_json(writer, &json!({ "ok": true })).map_err(|e| Refused::new(PAIR_FAILED, e))?;
    if !server.mirror {
        println!("paired client {name}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_unambiguous_and_the_right_length() {
        for _ in 0..200 {
            let c = new_code().unwrap();
            assert_eq!(c.len(), CODE_LEN);
            assert!(c.bytes().all(|b| ALPHABET.contains(&b)));
            assert!(!c.contains(['0', 'O', '1', 'I']));
        }
        assert_eq!(normalise_code(" abcd-efgh \n"), "ABCDEFGH");
        assert_eq!(show_code("ABCDEFGH"), "ABCD-EFGH");
    }

    #[test]
    fn listen_addresses_are_private_unless_allow_public() {
        for ok in [
            "127.0.0.1:7443",
            "[::1]:7443",
            "[::ffff:127.0.0.1]:7443",
            "10.1.2.3:7443",
            "172.16.0.9:7443",
            "192.168.1.20:7443",
            "100.64.1.2:7443",
            "100.127.255.254:7443",
            "169.254.1.1:7443",
            "[fe80::1]:7443",
            "[fd00::1]:7443",
            "[fc12::1]:7443",
        ] {
            assert!(check_listen(ok, false).is_ok(), "{ok} should be allowed");
        }
        for bad in [
            "0.0.0.0:7443",
            "[::]:7443",
            "[::ffff:0.0.0.0]:7443",
            "[::ffff:8.8.8.8]:7443",
            "8.8.8.8:7443",
            "203.0.113.5:7443",
            "100.63.255.255:7443",
            "100.128.0.1:7443",
            "172.32.0.1:7443",
            "[2001:db8::1]:7443",
            "[fe00::1]:7443",
            "localhost:7443",
        ] {
            assert!(check_listen(bad, false).is_err(), "{bad} should be refused");
        }
        for any in ["0.0.0.0:7443", "[::ffff:0.0.0.0]:7443", "8.8.8.8:7443"] {
            assert!(check_listen(any, true).is_ok(), "{any} with --allow-public");
        }
        assert_eq!(
            check_listen("[::ffff:127.0.0.1]:1", false).unwrap().ip(),
            "127.0.0.1".parse::<IpAddr>().unwrap(),
            "the address is canonicalised"
        );
    }

    #[test]
    fn preauth_slots_are_capped_per_address_and_in_total() {
        let mut a = Admission::default();
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        let other: IpAddr = "10.0.0.2".parse().unwrap();
        for _ in 0..MAX_PREAUTH_PER_IP {
            assert!(a.enter(ip, MAX_PREAUTH, MAX_PREAUTH_PER_IP));
        }
        assert!(!a.enter(ip, MAX_PREAUTH, MAX_PREAUTH_PER_IP), "per address");
        assert!(
            a.enter(other, MAX_PREAUTH, MAX_PREAUTH_PER_IP),
            "another address is not shut out"
        );
        a.leave(ip);
        assert!(
            a.enter(ip, MAX_PREAUTH, MAX_PREAUTH_PER_IP),
            "a slot given back is reusable"
        );
        // The global cap: filled by many addresses (the residual risk: it takes at least
        // MAX_PREAUTH / MAX_PREAUTH_PER_IP distinct source addresses).
        let mut full = Admission::default();
        for i in 0..MAX_PREAUTH {
            let ip: IpAddr = format!("10.1.{}.1", i / MAX_PREAUTH_PER_IP)
                .parse()
                .unwrap();
            assert!(full.enter(ip, MAX_PREAUTH, MAX_PREAUTH_PER_IP));
        }
        assert!(!full.enter("10.9.9.9".parse().unwrap(), MAX_PREAUTH, MAX_PREAUTH_PER_IP));
    }

    #[test]
    fn ipv6_is_limited_by_network_and_the_limiter_is_bounded() {
        let a: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
        let mut l = Limiter::default();
        for _ in 0..MAX_FAILS {
            l.fail(a);
        }
        assert!(l.blocked(b), "one /64 shares a bucket");
        let mut l = Limiter::default();
        for i in 0..(MAX_TRACKED as u32 + 50) {
            l.fail(IpAddr::from(std::net::Ipv4Addr::from(i + 0x0a00_0000)));
        }
        assert!(l.fails.len() <= MAX_TRACKED);
    }

    fn state_file() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("serve-clients.json");
        (d, f)
    }

    #[test]
    fn concurrent_adds_and_revokes_lose_nothing() {
        let (_d, f) = state_file();
        for i in 0..20 {
            clients::add_in(&f, &format!("old{i}"), "t").unwrap();
        }
        let mut threads = vec![];
        for i in 0..20 {
            let g = f.clone();
            threads.push(std::thread::spawn(move || {
                clients::add_in(&g, &format!("new{i}"), "t").unwrap();
            }));
            let f = f.clone();
            threads.push(std::thread::spawn(move || {
                // The even ones are really revoked, the odd ones do not exist.
                let name = if i % 2 == 0 {
                    format!("old{i}")
                } else {
                    format!("none{i}")
                };
                assert_eq!(clients::revoke_in(&f, &name).unwrap(), i % 2 == 0);
            }));
        }
        for t in threads {
            t.join().unwrap();
        }
        let all: Vec<ClientRec> = read_state(&f).unwrap();
        let mut names: Vec<_> = all.iter().map(|c| c.name.clone()).collect();
        names.sort();
        let mut want: Vec<_> = (0..20).map(|i| format!("new{i}")).collect();
        want.extend((0..20).filter(|i| i % 2 == 1).map(|i| format!("old{i}")));
        want.sort();
        assert_eq!(names, want);
        let leftovers: Vec<_> = std::fs::read_dir(f.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn a_corrupt_client_file_is_never_overwritten() {
        let (_d, f) = state_file();
        std::fs::write(&f, "{ not json").unwrap();
        for e in [
            clients::add_in(&f, "a", "t").unwrap_err(),
            clients::revoke_in(&f, "a").unwrap_err(),
            read_state::<Vec<ClientRec>>(&f).unwrap_err(),
        ] {
            assert!(e.to_string().contains("cannot be parsed"), "{e}");
        }
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "{ not json");
    }

    #[test]
    fn revoking_an_unknown_name_does_not_write() {
        let (_d, f) = state_file();
        assert!(!clients::revoke_in(&f, "nobody").unwrap());
        assert!(!f.exists(), "nothing to save, nothing saved");
        clients::add_in(&f, "a", "t").unwrap();
        let before = std::fs::read_to_string(&f).unwrap();
        assert!(!clients::revoke_in(&f, "b").unwrap());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), before);
        assert!(clients::revoke_in(&f, "a").unwrap());
    }

    #[test]
    fn names_are_plain() {
        assert!(valid_name("laptop-2.home"));
        assert!(!valid_name(""));
        assert!(!valid_name("a b"));
        assert!(!valid_name("../x"));
        assert!(!valid_name(&"a".repeat(33)));
    }

    #[test]
    fn hex_round_trips_and_rejects_junk() {
        assert_eq!(unhex(&hex(&[0, 1, 254, 255])), Some(vec![0, 1, 254, 255]));
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }

    #[test]
    fn the_limiter_locks_an_address_after_five_failures() {
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        let other: IpAddr = "10.0.0.2".parse().unwrap();
        let mut l = Limiter::default();
        for _ in 0..MAX_FAILS - 1 {
            l.fail(ip);
            assert!(!l.blocked(ip));
        }
        l.fail(ip);
        assert!(l.blocked(ip));
        assert!(!l.blocked(other));
    }

    #[test]
    fn a_pairing_code_has_five_attempts_and_then_is_gone() {
        let (cert, key) = generate_pems().unwrap();
        let id = Identity_ {
            cert: CertificateDer::from_pem_slice(cert.as_bytes()).unwrap(),
            key: PrivateKeyDer::from_pem_slice(key.as_bytes()).unwrap(),
        };
        let s = Server {
            serve_rpc: |_, _| Ok(()),
            mirror: false,
            config: server_config(&id).unwrap(),
            fingerprint: String::new(),
            pairing: Mutex::new(None),
            limiter: Mutex::new(Limiter::default()),
            pre: Mutex::new(Admission::default()),
            active: AtomicUsize::new(0),
            ttl: Duration::from_secs(60),
        };
        assert!(s.take_attempt().is_none());
        s.issue_code().unwrap();
        for _ in 0..CODE_ATTEMPTS {
            assert!(s.take_attempt().is_some());
        }
        assert!(s.take_attempt().is_none());
    }

    #[test]
    fn the_pake_binds_the_certificate_and_the_tls_session() {
        let run = |fp_server: &str, ex_server: &[u8], pw_client: &str| {
            let (id_a, id_b_client) = pake_identities("c", "fp1", b"session1");
            let (_, id_b_server) = pake_identities("c", fp_server, ex_server);
            let (a, ma) = Spake2::<Ed25519Group>::start_a(
                &Password::new(pw_client),
                &Identity::new(&id_a),
                &Identity::new(&id_b_client),
            );
            let (b, mb) = Spake2::<Ed25519Group>::start_b(
                &Password::new("ABCDEFGH"),
                &Identity::new(&id_a),
                &Identity::new(&id_b_server),
            );
            (a.finish(&mb).unwrap(), b.finish(&ma).unwrap())
        };
        let (ka, kb) = run("fp1", b"session1", "ABCDEFGH");
        assert_eq!(ka, kb);
        let (ka, kb) = run("fp2", b"session1", "ABCDEFGH");
        assert_ne!(ka, kb, "another certificate gives another key");
        let (ka, kb) = run("fp1", b"session2", "ABCDEFGH");
        assert_ne!(ka, kb, "another TLS session gives another key");
        let (ka, kb) = run("fp1", b"session1", "ABCDEFGJ");
        assert_ne!(ka, kb, "another code gives another key");
    }
}
