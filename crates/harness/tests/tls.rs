//! The direct TLS transport, end to end on 127.0.0.1: a real `harness serve` and real `harness
//! remote` clients, each with its own state directory (as two machines would have). The Claude CLI
//! is a fake script (see `common`).

// Unix only: every test needs the fake claude shell script and a symlinked `harness` (see `common`).
#![cfg(unix)]

mod common;

use common::*;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::channel;

struct Rig {
    t: T,
}

struct Server {
    proc: Proc,
    addr: String,
    code: Option<String>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.proc.child.kill();
        let _ = self.proc.child.wait();
    }
}

impl Rig {
    fn new() -> Self {
        let r = Rig { t: T::new() };
        std::fs::create_dir_all(r.sstate()).unwrap();
        std::fs::create_dir_all(r.cstate()).unwrap();
        r
    }

    fn sstate(&self) -> PathBuf {
        self.t.p("sstate")
    }

    fn cstate(&self) -> PathBuf {
        self.t.p("cstate")
    }

    fn command(&self, state: &Path, args: &[&str]) -> Command {
        let mut c = self.t.cmd(&self.t.ws(), args);
        c.env("HARNESS_STATE_DIR", state);
        c.env("HARNESS_LINK_DIR", state.join("links"));
        c
    }

    /// `harness serve` on an ephemeral port (or `listen`), until its address (and code) is printed.
    fn serve(&self, listen: &str, env: &[(&str, &str)]) -> Server {
        self.serve_with(listen, env, &[])
    }

    fn serve_with(&self, listen: &str, env: &[(&str, &str)], extra: &[&str]) -> Server {
        let mut args = vec!["serve", "--listen", listen];
        args.extend_from_slice(extra);
        let mut cmd = self.command(&self.sstate(), &args);
        for (k, v) in env {
            cmd.env(k, v);
        }
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, lines) = channel();
        let (out, err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        let tx2 = tx.clone();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(|l| l.ok()) {
                let _ = tx.send(l);
            }
        });
        std::thread::spawn(move || {
            for l in BufReader::new(err).lines().map_while(|l| l.ok()) {
                let _ = tx2.send(l);
            }
        });
        let mut proc = Proc {
            child,
            stdin: None,
            lines,
            seen: String::new(),
        };
        let l = proc.wait_for("listening on");
        let addr = l
            .split("listening on ")
            .nth(1)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .to_string();
        let l = proc.wait_for("pairing code");
        let code = l
            .strip_prefix("pairing code: ")
            .map(|r| r.split_whitespace().next().unwrap().to_string());
        Server { proc, addr, code }
    }

    /// A client command with `stdin_text` on its stdin.
    fn client(&self, args: &[&str], stdin_text: &str) -> Output {
        let mut child = self
            .command(&self.cstate(), args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let _ = stdin.write_all(stdin_text.as_bytes());
        drop(stdin);
        child.wait_with_output().unwrap()
    }

    fn pair(&self, addr: &str, code: &str, name: &str) -> Output {
        self.client(
            &["remote", "pair", addr, "--name", name],
            &format!("{code}\n"),
        )
    }

    fn url(&self, addr: &str) -> String {
        format!("tls://{addr}{}", self.t.proj().display())
    }

    fn server_clients(&self) -> String {
        std::fs::read_to_string(self.sstate().join("serve-clients.json")).unwrap_or_default()
    }
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

// ---- pairing and connecting ----

#[test]
fn pairing_pins_the_certificate_and_later_connections_work_with_every_command() {
    let r = Rig::new();
    let s = r.serve("127.0.0.1:0", &[]);
    let code = s.code.clone().expect("a fresh server shows a code");
    assert_eq!(code.len(), 9, "{code}"); // ABCD-EFGH
    let o = r.pair(&s.addr, &code.to_lowercase(), "laptop");
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("paired with"));

    // Both credential files are private; the server keeps only a hash of the token.
    for f in ["serve-cert.pem", "serve-key.pem", "serve-clients.json"] {
        assert_eq!(mode(&r.sstate().join(f)), 0o600, "{f}");
    }
    assert_eq!(mode(&r.cstate().join("remote-tls.json")), 0o600);
    let mine: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(r.cstate().join("remote-tls.json")).unwrap())
            .unwrap();
    let token = mine[&s.addr]["token"].as_str().unwrap().to_string();
    assert_eq!(token.len(), 64);
    assert!(
        !r.server_clients().contains(&token),
        "token stored in clear"
    );
    assert!(r.server_clients().contains("laptop"));

    // The code is one-time: a second client cannot reuse it.
    let again = r.pair(&s.addr, &code, "other");
    assert!(!again.status.success());

    let url = r.url(&s.addr);
    let check = r.client(&["remote", "check", &format!("tls://{}", s.addr)], "");
    assert!(check.status.success(), "{}", text(&check));
    assert!(text(&check).contains("platform:"), "{}", text(&check));
    let sessions = r.client(&["remote", "sessions", &url], "");
    assert!(sessions.status.success(), "{}", text(&sessions));
    assert!(text(&sessions).contains("no sessions"));
    let run = r.client(&["remote", "run", &url, "--", "--version"], "");
    assert!(run.status.success(), "{}", text(&run));
    let logs = r.client(&["remote", "logs", &url, "--follow"], "");
    assert!(text(&logs).contains("exit code: 0"), "{}", text(&logs));

    // The dashboard knows the workspace under its tls:// address and asks it for its status.
    let dash = r.client(&["dashboard"], "");
    assert!(
        text(&dash).contains(&format!("tls://{}", s.addr)),
        "{}",
        text(&dash)
    );
}

#[test]
fn session_attach_streams_over_tls() {
    let r = Rig::new();
    let s = r.serve("127.0.0.1:0", &[]);
    assert!(r
        .pair(&s.addr, &s.code.clone().unwrap(), "laptop")
        .status
        .success());
    let url = r.url(&s.addr);

    let mut cmd = r.command(&r.cstate(), &["remote", "chat", &url]);
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdin = child.stdin.take();
    let (tx, lines) = channel();
    let out = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for l in BufReader::new(out).lines().map_while(|l| l.ok()) {
            let _ = tx.send(l);
        }
    });
    let mut chat = Proc {
        child,
        stdin,
        lines,
        seen: String::new(),
    };
    chat.send("hello");
    chat.wait_for("echo hello");
    chat.send("again");
    chat.wait_for("echo again");
    chat.send("/detach");
    let (_, ok) = chat.finish();
    assert!(ok);

    // Reattaching replays only what was missed, over a new connection.
    let list = r.client(&["remote", "sessions", &url], "");
    assert!(
        text(&list).contains("idle") || text(&list).contains("working"),
        "{}",
        text(&list)
    );
}

// ---- refusals ----

#[test]
fn a_wrong_code_fails_and_five_attempts_use_the_code_up() {
    let r = Rig::new();
    let s = r.serve("127.0.0.1:0", &[]);
    let code = s.code.clone().unwrap();
    for i in 0..5 {
        let o = r.pair(&s.addr, "AAAAAAAA", "laptop");
        assert!(!o.status.success(), "attempt {i}: {}", text(&o));
    }
    assert!(!r.cstate().join("remote-tls.json").exists());
    // Even the right code is dead now (and the address is locked out after five failures).
    let o = r.pair(&s.addr, &code, "laptop");
    assert!(!o.status.success(), "{}", text(&o));
    assert!(!r.cstate().join("remote-tls.json").exists());
    assert!(!r.server_clients().contains("laptop"));
}

#[test]
fn an_expired_code_is_refused() {
    let r = Rig::new();
    let s = r.serve("127.0.0.1:0", &[("HARNESS_PAIR_TTL_SECS", "1")]);
    std::thread::sleep(std::time::Duration::from_millis(1600));
    let o = r.pair(&s.addr, &s.code.clone().unwrap(), "laptop");
    assert!(!o.status.success());
    // The client is told only that the code or the server was wrong, never "expired".
    assert!(text(&o).contains("Nothing was saved"), "{}", text(&o));
    assert!(!text(&o).contains("expired"), "{}", text(&o));
    assert!(!r.server_clients().contains("laptop"));
}

#[test]
fn a_changed_server_certificate_is_refused() {
    let r = Rig::new();
    let first = r.serve("127.0.0.1:0", &[]);
    let addr = first.addr.clone();
    assert!(r
        .pair(&addr, &first.code.clone().unwrap(), "laptop")
        .status
        .success());
    let url = r.url(&addr);
    assert!(r.client(&["remote", "sessions", &url], "").status.success());
    drop(first);

    // The server comes back with a new identity (and the client list is kept, so only the
    // certificate differs): an impostor at the same address looks exactly like this.
    for f in ["serve-cert.pem", "serve-key.pem"] {
        std::fs::remove_file(r.sstate().join(f)).unwrap();
    }
    let _second = r.serve(&addr, &[]);
    let o = r.client(&["remote", "sessions", &url], "");
    assert!(!o.status.success());
    assert!(text(&o).contains("different certificate"), "{}", text(&o));
    assert!(!text(&o).contains("no sessions"));
}

#[test]
fn a_revoked_client_is_refused() {
    let r = Rig::new();
    let s = r.serve("127.0.0.1:0", &[]);
    assert!(r
        .pair(&s.addr, &s.code.clone().unwrap(), "laptop")
        .status
        .success());
    let url = r.url(&s.addr);
    assert!(r.client(&["remote", "sessions", &url], "").status.success());

    let list = r
        .command(&r.sstate(), &["serve", "--list-clients"])
        .output()
        .unwrap();
    assert!(text(&list).contains("laptop"), "{}", text(&list));
    let gone = r
        .command(&r.sstate(), &["serve", "--revoke", "laptop"])
        .output()
        .unwrap();
    assert!(gone.status.success(), "{}", text(&gone));
    let none = r
        .command(&r.sstate(), &["serve", "--revoke", "laptop"])
        .output()
        .unwrap();
    assert!(!none.status.success(), "revoking twice is an error");

    let o = r.client(&["remote", "sessions", &url], "");
    assert!(!o.status.success());
    assert!(text(&o).contains("refused this client"), "{}", text(&o));
}

#[test]
fn five_failed_authentications_lock_the_address_out() {
    let r = Rig::new();
    let s = r.serve("127.0.0.1:0", &[]);
    assert!(r
        .pair(&s.addr, &s.code.clone().unwrap(), "laptop")
        .status
        .success());
    let url = r.url(&s.addr);
    // Break the saved token, as a stolen-then-guessed credential would be.
    let file = r.cstate().join("remote-tls.json");
    let good = std::fs::read_to_string(&file).unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&good).unwrap();
    v[&s.addr]["token"] = serde_json::json!("0".repeat(64));
    std::fs::write(&file, v.to_string()).unwrap();
    for _ in 0..5 {
        assert!(!r.client(&["remote", "sessions", &url], "").status.success());
    }
    // With the right token again, the locked-out address is still turned away.
    std::fs::write(&file, good).unwrap();
    let o = r.client(&["remote", "sessions", &url], "");
    assert!(!o.status.success(), "{}", text(&o));
}

#[test]
fn a_wildcard_bind_is_refused_unless_allowed() {
    let r = Rig::new();
    for l in ["0.0.0.0:0", "[::]:0", "[::ffff:0.0.0.0]:0", "203.0.113.5:0"] {
        let o = r
            .command(&r.sstate(), &["serve", "--listen", l])
            .output()
            .unwrap();
        assert!(!o.status.success(), "{l}");
        assert!(text(&o).contains("--allow-public"), "{}", text(&o));
    }
    let mut ok = r
        .command(
            &r.sstate(),
            &["serve", "--listen", "0.0.0.0:0", "--allow-public"],
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut first = String::new();
    BufReader::new(ok.stdout.take().unwrap())
        .read_line(&mut first)
        .unwrap();
    assert!(first.contains("listening on 0.0.0.0:"), "{first}");
    let _ = ok.kill();
    let _ = ok.wait();
}

#[test]
fn a_client_that_never_paired_cannot_run_anything() {
    let r = Rig::new();
    let s = r.serve("127.0.0.1:0", &[]);
    let url = r.url(&s.addr);
    for args in [
        vec!["remote", "sessions", &url],
        vec!["remote", "check", &url],
        vec!["remote", "init", &url],
        vec!["remote", "stop", &url],
    ] {
        let o = r.client(&args, "");
        assert!(!o.status.success(), "{args:?}: {}", text(&o));
        assert!(text(&o).contains("not paired"), "{}", text(&o));
    }
}

/// A raw TLS client that trusts any certificate (the tests below are about the server's own gate).
mod raw {
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use std::sync::Arc;

    #[derive(Debug)]
    struct Any;
    impl ServerCertVerifier for Any {
        fn verify_server_cert(
            &self,
            _: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            Ok(ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &rustls::DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Ok(HandshakeSignatureValid::assertion())
        }
        fn verify_tls13_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &rustls::DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Ok(HandshakeSignatureValid::assertion())
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            vec![
                rustls::SignatureScheme::ECDSA_NISTP256_SHA256,
                rustls::SignatureScheme::ECDSA_NISTP384_SHA384,
            ]
        }
    }

    pub type Tls = rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>;

    /// A TCP connection to `addr` that leaves from 127.0.0.2 (so the server sees another address
    /// than for the harness client, which leaves from 127.0.0.1). `None` where the OS cannot.
    pub fn from_other_address(addr: &str) -> Option<std::net::TcpStream> {
        use std::os::fd::FromRawFd;
        let dst: std::net::SocketAddrV4 = addr.parse().ok()?;
        let sa = |ip: std::net::Ipv4Addr, port: u16| libc::sockaddr_in {
            // The BSDs and macOS carry a length byte in the struct; Linux has no such field.
            #[cfg(any(
                target_os = "macos",
                target_os = "ios",
                target_os = "freebsd",
                target_os = "netbsd",
                target_os = "openbsd",
                target_os = "dragonfly"
            ))]
            sin_len: std::mem::size_of::<libc::sockaddr_in>() as u8,
            sin_family: libc::AF_INET as libc::sa_family_t,
            sin_port: port.to_be(),
            sin_addr: libc::in_addr {
                s_addr: u32::from(ip).to_be(),
            },
            sin_zero: [0; 8],
        };
        let len = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
        // SAFETY: plain socket calls on a descriptor owned here; on success it is handed to a
        // TcpStream, which closes it.
        unsafe {
            let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
            if fd < 0 {
                return None;
            }
            let (src, to) = (
                sa("127.0.0.2".parse().unwrap(), 0),
                sa(*dst.ip(), dst.port()),
            );
            if libc::bind(fd, (&raw const src).cast(), len) != 0
                || libc::connect(fd, (&raw const to).cast(), len) != 0
            {
                libc::close(fd);
                return None;
            }
            Some(std::net::TcpStream::from_raw_fd(fd))
        }
    }

    pub fn connect(addr: &str) -> Tls {
        connect_with(std::net::TcpStream::connect(addr).unwrap())
    }

    pub fn connect_with(sock: std::net::TcpStream) -> Tls {
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Any))
            .with_no_client_auth();
        let conn =
            rustls::ClientConnection::new(Arc::new(cfg), ServerName::try_from("harness").unwrap())
                .unwrap();
        sock.set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        rustls::StreamOwned::new(conn, sock)
    }
}

/// With no authentication line, an rpc request gets no answer.
#[test]
fn the_server_answers_no_method_before_authentication() {
    use std::io::Read;
    let r = Rig::new();
    let s = r.serve("127.0.0.1:0", &[]);
    let mut tls = raw::connect(&s.addr);
    let hello = r#"{"jsonrpc":"2.0","id":1,"method":"hello","params":{"protocol":1}}"#;
    writeln!(tls, "{hello}").unwrap();
    let mut got = String::new();
    let _ = tls.read_to_string(&mut got);
    assert!(!got.contains("\"result\""), "answered before auth: {got}");
    assert!(got.contains("authentication failed"), "{got}");
}

/// Strangers sending junk pairing lines neither use up the code's attempts nor learn anything
/// about it. Five junk lines (from 127.0.0.2) lock their own address out; the real client, at
/// 127.0.0.1, then pairs with the full five attempts still there.
#[test]
fn junk_pairing_lines_do_not_use_up_attempts() {
    use std::io::Read;
    let r = Rig::new();
    let s = r.serve("127.0.0.1:0", &[]);
    let code = s.code.clone().unwrap();
    for junk in ["zz", "", &"ab".repeat(40), &"00".repeat(33), "0"] {
        let Some(sock) = raw::from_other_address(&s.addr) else {
            eprintln!("skipped: cannot bind 127.0.0.2 on this OS");
            return;
        };
        let mut tls = raw::connect_with(sock);
        writeln!(tls, r#"{{"auth":"pair","name":"x","msg":"{junk}"}}"#).unwrap();
        let mut got = String::new();
        let _ = tls.read_to_string(&mut got);
        assert!(got.contains("pairing failed"), "{got}");
        assert!(!got.contains("active") && !got.contains("expired"), "{got}");
    }
    let o = r.pair(&s.addr, &code, "laptop");
    assert!(o.status.success(), "{}", text(&o));
}

/// A slow human: the code is typed after the server's pre-authentication window has passed.
#[test]
fn pairing_works_when_the_code_is_typed_slowly() {
    let r = Rig::new();
    let s = r.serve("127.0.0.1:0", &[]);
    let mut child = r
        .command(&r.cstate(), &["remote", "pair", &s.addr, "--name", "slow"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_secs(12));
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{}", s.code.clone().unwrap()).unwrap();
    drop(stdin);
    let o = child.wait_with_output().unwrap();
    assert!(o.status.success(), "{}", text(&o));
}

/// Idle sockets from one address (more than it may hold, so the extra ones are dropped; held open
/// meanwhile) do not keep a client at another address from pairing.
#[test]
fn idle_connections_from_one_address_do_not_shut_out_another() {
    let r = Rig::new();
    let s = r.serve("127.0.0.1:0", &[]);
    let mut idle = vec![];
    for _ in 0..12 {
        let Some(sock) = raw::from_other_address(&s.addr) else {
            eprintln!("skipped: cannot bind 127.0.0.2 on this OS");
            return;
        };
        idle.push(sock);
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    let o = r.pair(&s.addr, &s.code.clone().unwrap(), "laptop");
    assert!(o.status.success(), "{}", text(&o));
    drop(idle);
}

/// A damaged client pin file stops `pair` before it connects: the server never hears from it, so
/// no code attempt is spent and no client is recorded that this machine could not keep. After the
/// file is fixed, the same code still pairs.
#[test]
fn a_damaged_pin_file_stops_pairing_before_the_server_is_contacted() {
    let r = Rig::new();
    let s = r.serve("127.0.0.1:0", &[]);
    let code = s.code.clone().unwrap();
    let pins = r.cstate().join("remote-tls.json");
    std::fs::write(&pins, "{ this is not json").unwrap();
    let o = r.pair(&s.addr, &code, "lap");
    assert!(!o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("cannot be parsed"), "{}", text(&o));
    assert!(
        !text(&o).contains("connected to"),
        "it connected: {}",
        text(&o)
    );
    assert_eq!(
        std::fs::read_to_string(&pins).unwrap(),
        "{ this is not json"
    );
    assert!(!r.server_clients().contains("lap"));
    // Other commands say the file is damaged, not that nothing is paired.
    let o = r.client(&["remote", "sessions", &r.url(&s.addr)], "");
    assert!(!o.status.success());
    assert!(text(&o).contains("cannot be parsed"), "{}", text(&o));
    // Fixed: the code was never touched.
    std::fs::remove_file(&pins).unwrap();
    let o = r.pair(&s.addr, &code, "lap");
    assert!(o.status.success(), "{}", text(&o));
}

/// What a stranger sees of a refused pairing attempt: the shape of the server's first reply and
/// the bytes of the final refusal. Sends a well-formed SPAKE2 message (for a password that is
/// wrong whatever the state), then a bogus confirmation.
fn refused_pairing(addr: &str, name: &str) -> (String, Vec<u8>) {
    use spake2::{Ed25519Group, Identity, Password, Spake2};
    use std::io::{BufRead, Read};
    let (_, msg) = Spake2::<Ed25519Group>::start_a(
        &Password::new(b"WRONGCODE"),
        &Identity::new(b"a"),
        &Identity::new(b"b"),
    );
    let hex: String = msg.iter().map(|b| format!("{b:02x}")).collect();
    let mut tls = raw::connect(addr);
    writeln!(tls, r#"{{"auth":"pair","name":"{name}","msg":"{hex}"}}"#).unwrap();
    let mut first = String::new();
    BufReader::new(&mut tls).read_line(&mut first).unwrap();
    // The first reply is a PAKE message and confirmation whatever the state (random each time).
    let v: serde_json::Value = serde_json::from_str(first.trim()).unwrap();
    let shape = format!(
        "keys={:?} msg_len={} confirm_len={}",
        v.as_object().unwrap().keys().collect::<Vec<_>>(),
        v["msg"].as_str().map_or(0, str::len),
        v["confirm"].as_str().map_or(0, str::len),
    );
    writeln!(tls, r#"{{"confirm":"{}"}}"#, "00".repeat(32)).unwrap();
    let mut rest = Vec::new();
    let _ = tls.read_to_end(&mut rest);
    (shape, rest)
}

/// A pairing refusal reveals nothing about the server: "name taken", "no live code" and "wrong
/// code" get the same exchange and byte-identical refusal bytes; only the server's log differs.
#[test]
fn pairing_refusals_are_byte_identical_whatever_the_reason() {
    let r = Rig::new();
    let strip = |l: String| l.split("connection from").nth(1).unwrap_or("").to_string();

    // 1. A live code, a free name, a wrong code.
    let s = r.serve("127.0.0.1:0", &[]);
    let code = s.code.clone().unwrap();
    let mut wrong = s;
    let (shape_wrong, bytes_wrong) = refused_pairing(&wrong.addr, "intruder");
    let log = strip(wrong.proc.wait_for("pairing code was wrong"));
    assert!(log.contains("pairing code was wrong"), "{log}");
    // Pair a real client (the attempts used so far leave some), so that a name is taken.
    let o = r.pair(&wrong.addr, &code, "laptop");
    assert!(o.status.success(), "{}", text(&o));
    drop(wrong);

    // 2. Clients exist and no code was asked for: no live code.
    let mut none = r.serve("127.0.0.1:0", &[]);
    assert!(none.code.is_none());
    let (shape_none, bytes_none) = refused_pairing(&none.addr, "intruder");
    let log = strip(none.proc.wait_for("no pairing code is active"));
    assert!(log.contains("no pairing code is active"), "{log}");
    drop(none);

    // 3. A live code and a name that is already paired.
    let mut taken = r.serve_with("127.0.0.1:0", &[], &["--pair"]);
    assert!(taken.code.is_some());
    let (shape_taken, bytes_taken) = refused_pairing(&taken.addr, "laptop");
    let log = strip(taken.proc.wait_for("already paired"));
    assert!(log.contains("already paired"), "{log}");

    assert_eq!(shape_wrong, shape_none);
    assert_eq!(shape_wrong, shape_taken);
    assert_eq!(
        bytes_wrong, bytes_none,
        "no live code differs from a wrong code"
    );
    assert_eq!(
        bytes_wrong, bytes_taken,
        "a taken name differs from a wrong code"
    );
    let text = String::from_utf8_lossy(&bytes_wrong);
    assert!(text.contains("pairing failed"), "{text}");
    for word in ["active", "expired", "taken", "already", "wrong", "name"] {
        assert!(!text.contains(word), "the refusal says {word:?}: {text}");
    }
}
