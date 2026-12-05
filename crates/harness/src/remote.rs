//! Remote development over SSH. Uses only the system OpenSSH client (`ssh`, `scp`), spawned
//! without a shell, with `BatchMode=yes` so a host that wants a password fails instead of hanging.
//! Host names, keys and options come from the user's `~/.ssh/config`; nothing is ever copied except
//! the harness binary, and only on `remote install`.
//!
//! Every command talks to the host through one program, `harness rpc` (see `harness_core::rpc`
//! and `docs/REMOTE.md`): JSON-RPC lines on the ssh connection's stdin and stdout. Nothing is built
//! as shell text, so the host may be Linux, macOS or Windows, whatever its shell.

use anyhow::{anyhow, bail, Context, Result};
use harness_core::rpc::{self, ErrorKind, Hello, HostOs, Launch, RpcError};
use harness_core::stream::Event;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use harness_core::registry::{parse_tls_url, spec, TLS_SCHEME};

const LOST: &str = "connection lost; the remote session keeps running.";
/// How long a host may take to answer `hello` once ssh is connected.
const HELLO_WAIT: Duration = Duration::from_secs(60);

#[derive(Debug, PartialEq)]
struct Target {
    host: String,
    path: String,
}

/// A host as accepted by ssh, but never something that could be read as an option.
fn parse_host(host: &str) -> Result<String> {
    if let Some(addr) = host.strip_prefix(TLS_SCHEME) {
        return parse_tls_host(addr).map(|a| format!("{TLS_SCHEME}{a}"));
    }
    if host.is_empty()
        || host.starts_with('-')
        || host.chars().any(|c| c.is_whitespace() || c == ':')
    {
        bail!("invalid host {host:?}; use a name from ~/.ssh/config or [user@]host");
    }
    Ok(host.to_string())
}

/// `host:port` of a `tls://` address (a bracketed IPv6 address keeps its brackets).
fn parse_tls_host(addr: &str) -> Result<String> {
    let ok = addr.rsplit_once(':').is_some_and(|(h, p)| {
        !h.is_empty()
            && !h.starts_with('-')
            && !h.chars().any(char::is_whitespace)
            && p.parse::<u16>().is_ok()
    });
    if !ok {
        bail!("invalid TLS address {addr:?}; use tls://host:port/path");
    }
    Ok(addr.to_string())
}

fn parse_target(s: &str) -> Result<Target> {
    if s.starts_with(TLS_SCHEME) {
        let Some((host, path)) = parse_tls_url(s) else {
            bail!("expected tls://HOST:PORT/PATH, got {s:?}");
        };
        return Ok(Target { host, path });
    }
    let Some((host, path)) = s.split_once(':') else {
        bail!("expected HOST:PATH, got {s:?}");
    };
    if path.is_empty() {
        bail!("expected HOST:PATH, got {s:?} (the path is empty)");
    }
    Ok(Target {
        host: parse_host(host)?,
        path: path.to_string(),
    })
}

/// `parse_target`, and the workspace is remembered for the dashboard.
fn open_target(s: &str) -> Result<Target> {
    let t = parse_target(s)?;
    harness_core::registry::record_remote(&t.host, &t.path);
    Ok(t)
}

impl Target {
    fn show(&self) -> String {
        spec(&self.host, &self.path)
    }
}

// ---- the ssh transport ----

fn ssh_command(host: &str, remote_command: &str) -> Command {
    let bin = std::env::var_os("HARNESS_SSH_BIN").unwrap_or_else(|| "ssh".into());
    let mut c = Command::new(bin);
    c.args([
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=15",
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=3",
    ]);
    c.arg(host).arg(remote_command);
    c
}

fn spawn_error(e: &std::io::Error) -> anyhow::Error {
    anyhow!("cannot run the system `ssh` client ({e}); install OpenSSH (built into Windows 10+, `openssh-client` on Linux, Remote Login on macOS needs nothing on the client)")
}

/// Turn a failed ssh run into a message that says what to do.
fn explain(host: &str, code: Option<i32>, stderr: &str) -> anyhow::Error {
    let err = stderr.trim();
    if code == Some(255) {
        if err.contains("Permission denied") || err.contains("passphrase") {
            return anyhow!(
                "{host} needs a password or does not accept your keys ({err}). harness uses BatchMode and never handles passwords: add a key to ~/.ssh/config or ssh-agent, then try `ssh {host}` yourself"
            );
        }
        return anyhow!("ssh to {host} failed: {err}");
    }
    anyhow!(
        "remote command on {host} failed ({}): {err}",
        code.map_or("killed".to_string(), |c| format!("exit {c}"))
    )
}

/// Run a fixed command on the host and return its stdout. Only `install` uses this, for the
/// few steps that happen before a harness exists there.
fn run_fixed(host: &str, command: &str) -> Result<std::process::Output> {
    ssh_command(host, command)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| spawn_error(&e))
}

fn first_line(e: &anyhow::Error) -> String {
    clean(&format!("{e:#}"))
        .lines()
        .next()
        .unwrap_or("")
        .to_string()
}

// ---- what is known about each host, per user ----

mod hosts {
    use super::*;

    fn file() -> PathBuf {
        harness_core::registry::state_dir().join("remote-hosts.json")
    }

    fn read() -> BTreeMap<String, Value> {
        std::fs::read_to_string(file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// The OS, architecture and launch an earlier `hello` recorded.
    pub fn load(host: &str) -> Option<(HostOs, String, Launch)> {
        let v = read().remove(host)?;
        Some((
            serde_json::from_value(v.get("os")?.clone()).ok()?,
            v.get("arch")?.as_str()?.to_string(),
            serde_json::from_value(v.get("launch")?.clone()).ok()?,
        ))
    }

    pub fn record(host: &str, os: HostOs, arch: &str, launch: Launch) {
        let mut map = read();
        let new = json!({ "os": os, "arch": arch, "launch": launch });
        if map.get(host) == Some(&new) {
            return;
        }
        map.insert(host.to_string(), new);
        let dir = harness_core::registry::state_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(text) = serde_json::to_string(&map) {
            let tmp = dir.join(format!("remote-hosts.json.{}.tmp", std::process::id()));
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, file());
            }
        }
    }
}

// ---- a connection: `ssh HOST harness rpc` ----

enum Incoming {
    Msg(Value),
    Closed,
}

/// Why a connection could not be opened.
#[derive(Debug)]
enum OpenError {
    /// ssh itself failed: no route, refused, no key, no answer.
    Unreachable(anyhow::Error),
    /// No harness on the host (checked on PATH and at the per-OS install path).
    NotInstalled(String),
    /// A harness without `rpc`, or with another protocol version.
    TooOld(String),
}

impl OpenError {
    fn into_anyhow(self) -> anyhow::Error {
        match self {
            Self::Unreachable(e) => e,
            Self::NotInstalled(m) | Self::TooOld(m) => anyhow!(m),
        }
    }
}

fn not_installed(host: &str) -> String {
    format!("harness is not installed on {host}. Install this build with: harness remote install {host}")
}

fn too_old(host: &str) -> String {
    format!(
        "harness on {host} is too old for remote use (it has no `harness rpc`, or another protocol version). Upgrade it with: harness remote install {host}"
    )
}

#[derive(Debug)]
enum CallError {
    Rpc(RpcError),
    /// The connection ended before the answer came.
    Lost,
}

impl From<CallError> for anyhow::Error {
    fn from(e: CallError) -> Self {
        match e {
            CallError::Rpc(e) => anyhow!("{}", clean(&e.message)),
            CallError::Lost => anyhow!("the connection to the host was lost"),
        }
    }
}

/// What a transport does when its connection is over.
trait End: Send {
    /// Close the connection and release everything behind it.
    fn close(&mut self);
    /// The program behind the connection ended: its exit code and stderr (ssh only).
    fn failed(&mut self) -> Option<(Option<i32>, String)> {
        None
    }
}

/// A way to reach a host's `harness rpc`: the system `ssh` or a TLS connection. Both carry the same
/// JSON-RPC lines, so everything above `Conn` is the same for either.
trait Transport {
    fn open(&self, opts: &HelloOptions) -> Result<Conn, OpenError>;
}

struct Ssh {
    host: String,
}

struct Tls {
    /// `host:port`.
    addr: String,
}

/// The transport an address names: `tls://host:port` is TLS, anything else is an ssh host.
fn transport_for(host: &str) -> Box<dyn Transport> {
    match host.strip_prefix(TLS_SCHEME) {
        Some(addr) => Box::new(Tls {
            addr: addr.to_string(),
        }),
        None => Box::new(Ssh {
            host: host.to_string(),
        }),
    }
}

struct Conn {
    host: String,
    end: Box<dyn End>,
    writer: Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    rx: Receiver<Incoming>,
    next: Arc<AtomicU64>,
    hello: Hello,
}

/// Why `hello` got no usable answer.
enum HelloFail {
    Closed,
    Timeout,
    Version(String),
}

/// Writes requests; shareable with a thread that forwards what the person types.
#[derive(Clone)]
struct Sender {
    writer: Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    next: Arc<AtomicU64>,
}

impl Sender {
    /// Send a request; returns its id.
    fn request(&self, method: &str, params: Value) -> Option<u64> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let line = rpc::request(id, method, params).to_string();
        let mut g = self.writer.lock().ok()?;
        let w = g.as_mut()?;
        writeln!(w, "{line}").and_then(|()| w.flush()).ok()?;
        Some(id)
    }
}

struct HelloOptions<'a> {
    /// A workspace whose `[backends.claude] cli` the host should use to resolve claude.
    path: Option<&'a str>,
    /// Ask whether claude is signed in (runs `claude auth status` on the host).
    signin: bool,
}

const QUICK: HelloOptions<'static> = HelloOptions {
    path: None,
    signin: false,
};

impl Transport for Ssh {
    fn open(&self, opts: &HelloOptions) -> Result<Conn, OpenError> {
        let host = self.host.as_str();
        let recorded = hosts::load(host);
        let mut commands: Vec<(String, Option<Launch>)> = Vec::new();
        if let Some(bin) = std::env::var_os("HARNESS_REMOTE_BIN").filter(|v| !v.is_empty()) {
            commands.push((format!("{} rpc", bin.to_string_lossy()), None));
        }
        let order = rpc::launch_order(recorded.as_ref().map(|(os, _, l)| (*os, *l)));
        commands.extend(
            order
                .into_iter()
                .map(|l| (l.command().to_string(), Some(l))),
        );
        let mut old = false;
        for (command, launch) in commands {
            match ssh_try_open(host, &command, opts) {
                Ok(conn) => {
                    if let Some(l) = launch {
                        if let Some(os) = HostOs::parse(&conn.hello.os) {
                            hosts::record(host, os, &conn.hello.arch, l);
                        }
                    }
                    return Ok(conn);
                }
                Err(Fail::Ssh(e)) => return Err(OpenError::Unreachable(e)),
                Err(Fail::Version(m)) => return Err(OpenError::TooOld(m)),
                Err(Fail::Absent { old: o }) => old |= o,
            }
        }
        Err(if old {
            OpenError::TooOld(too_old(host))
        } else {
            OpenError::NotInstalled(not_installed(host))
        })
    }
}

impl Transport for Tls {
    fn open(&self, opts: &HelloOptions) -> Result<Conn, OpenError> {
        let pipe = crate::tls::dial(&self.addr).map_err(OpenError::Unreachable)?;
        let mut conn = Conn::from_pipe(
            format!("{TLS_SCHEME}{}", self.addr),
            pipe.reader,
            pipe.writer,
            Box::new(TlsEnd(pipe.close)),
        );
        match conn.say_hello(opts) {
            Ok(()) => Ok(conn),
            Err(HelloFail::Closed) => Err(OpenError::Unreachable(anyhow!(
                "{} closed the connection before answering",
                self.addr
            ))),
            Err(HelloFail::Timeout) => Err(OpenError::Unreachable(anyhow!(
                "{} did not answer in {} s",
                self.addr,
                HELLO_WAIT.as_secs()
            ))),
            Err(HelloFail::Version(m)) => Err(OpenError::TooOld(m)),
        }
    }
}

struct TlsEnd(Box<dyn FnMut() + Send>);

impl End for TlsEnd {
    fn close(&mut self) {
        (self.0)();
    }
}

struct SshEnd {
    child: Child,
    stderr: Option<std::thread::JoinHandle<String>>,
}

impl End for SshEnd {
    fn close(&mut self) {
        let end = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < end {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn failed(&mut self) -> Option<(Option<i32>, String)> {
        let status = self.child.wait().ok();
        let stderr = self
            .stderr
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        Some((status.and_then(|s| s.code()), stderr))
    }
}

fn ssh_try_open(host: &str, command: &str, opts: &HelloOptions) -> Result<Conn, Fail> {
    let mut child = ssh_command(host, command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Fail::Ssh(spawn_error(&e)))?;
    let stdin = child.stdin.take().expect("piped");
    let stdout = child.stdout.take().expect("piped");
    let mut stderr_pipe = child.stderr.take().expect("piped");
    let stderr = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut stderr_pipe, &mut s);
        s
    });
    let mut conn = Conn::from_pipe(
        host.to_string(),
        Box::new(stdout),
        Box::new(stdin),
        Box::new(SshEnd {
            child,
            stderr: Some(stderr),
        }),
    );
    match conn.say_hello(opts) {
        Ok(()) => Ok(conn),
        Err(HelloFail::Version(m)) => Err(Fail::Version(m)),
        Err(HelloFail::Timeout) => {
            conn.end.close();
            Err(Fail::Ssh(anyhow!(
                "{host} did not answer `{command}` in {} s",
                HELLO_WAIT.as_secs()
            )))
        }
        Err(HelloFail::Closed) => {
            // The program ended before answering: ssh failed, or there is no harness (or no `rpc`).
            let (code, stderr) = conn.end.failed().unwrap_or((None, String::new()));
            if code == Some(255) {
                return Err(Fail::Ssh(explain(host, code, &stderr)));
            }
            Err(Fail::Absent {
                old: stderr.contains("unrecognized subcommand"),
            })
        }
    }
}

impl Conn {
    fn open(host: &str, opts: &HelloOptions) -> Result<Conn, OpenError> {
        transport_for(host).open(opts)
    }

    /// A connection over a pipe: reads lines on a thread (anything that is not a JSON object, a
    /// login banner, is not ours). `hello` is not sent yet.
    fn from_pipe(
        host: String,
        reader: Box<dyn Read + Send>,
        writer: Box<dyn Write + Send>,
        end: Box<dyn End>,
    ) -> Conn {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(reader).lines() {
                let Ok(line) = line else { break };
                if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(line.trim()) {
                    if tx.send(Incoming::Msg(v)).is_err() {
                        return;
                    }
                }
            }
            let _ = tx.send(Incoming::Closed);
        });
        Conn {
            host,
            end,
            writer: Arc::new(Mutex::new(Some(writer))),
            rx,
            next: Arc::new(AtomicU64::new(1)),
            hello: Hello {
                protocol: 0,
                version: String::new(),
                os: String::new(),
                arch: String::new(),
                harness_path: String::new(),
                claude: rpc::ClaudeInfo {
                    path: None,
                    version: None,
                    error: None,
                },
                logged_in: None,
            },
        }
    }

    /// Send `hello` and keep the answer.
    fn say_hello(&mut self, opts: &HelloOptions) -> Result<(), HelloFail> {
        let mut params = json!({ "protocol": rpc::PROTOCOL, "signin": opts.signin });
        if let Some(p) = opts.path {
            params["path"] = json!(p);
        }
        let id = self.sender().request("hello", params);
        let reply = loop {
            match self.rx.recv_timeout(HELLO_WAIT) {
                Ok(Incoming::Msg(m)) if m.get("id") == id.map(|i| json!(i)).as_ref() => break m,
                Ok(Incoming::Msg(_)) => {}
                Ok(Incoming::Closed) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(HelloFail::Closed);
                }
                Err(RecvTimeoutError::Timeout) => return Err(HelloFail::Timeout),
            }
        };
        if let Some(e) = rpc::error_of(&reply) {
            return Err(HelloFail::Version(e.message));
        }
        let hello: Hello = reply
            .get("result")
            .cloned()
            .and_then(|r| serde_json::from_value(r).ok())
            .ok_or_else(|| HelloFail::Version("the host's hello was not understood".into()))?;
        if hello.protocol != rpc::PROTOCOL {
            return Err(HelloFail::Version(format!(
                "{} speaks harness rpc protocol {}, this harness {}",
                self.host,
                hello.protocol,
                rpc::PROTOCOL
            )));
        }
        self.hello = hello;
        Ok(())
    }

    fn sender(&self) -> Sender {
        Sender {
            writer: self.writer.clone(),
            next: self.next.clone(),
        }
    }

    /// One request, with the notifications that arrive before its answer given to `on_note`.
    fn call_with(
        &mut self,
        method: &str,
        params: Value,
        mut on_note: impl FnMut(&str, &Value),
    ) -> Result<Value, CallError> {
        let id = self
            .sender()
            .request(method, params)
            .ok_or(CallError::Lost)?;
        loop {
            match self.rx.recv() {
                Ok(Incoming::Msg(m)) => {
                    if m.get("id") == Some(&json!(id)) {
                        return match rpc::error_of(&m) {
                            Some(e) => Err(CallError::Rpc(e)),
                            None => Ok(m.get("result").cloned().unwrap_or(Value::Null)),
                        };
                    }
                    if let Some(method) = m.get("method").and_then(Value::as_str) {
                        on_note(method, m.get("params").unwrap_or(&Value::Null));
                    }
                }
                Ok(Incoming::Closed) | Err(_) => return Err(CallError::Lost),
            }
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, CallError> {
        self.call_with(method, params, |_, _| {})
    }

    /// Close the connection: the server sees end of input and exits.
    fn close(mut self) {
        drop(self.writer.lock().ok().and_then(|mut w| w.take()));
        self.end.close();
    }
}

enum Fail {
    Ssh(anyhow::Error),
    /// The host answered, but not in a way this client can use.
    Version(String),
    /// No harness here under this name (`old`: it is there but has no `rpc`).
    Absent {
        old: bool,
    },
}

/// A connection for one workspace, with the typed errors turned into what to do next.
fn connect(host: &str, opts: &HelloOptions) -> Result<Conn> {
    Conn::open(host, opts).map_err(OpenError::into_anyhow)
}

fn rpc_message(t: &Target, e: &RpcError) -> anyhow::Error {
    let m = clean(&e.message);
    match e.kind {
        ErrorKind::NotInitialised => {
            anyhow!("{m}\nSet it up with: harness remote init {}", t.show())
        }
        ErrorKind::ClaudeMissing | ErrorKind::NotSignedIn => anyhow!(
            "the remote session on {} failed to start: {m}{}",
            t.host,
            LOGIN_ADVICE
        ),
        _ => anyhow!("{m}"),
    }
}

/// Call a method for the workspace of `t`, adding `path` to the params.
fn call_ws(conn: &mut Conn, t: &Target, method: &str, mut params: Value) -> Result<Value> {
    params["path"] = json!(t.path);
    conn.call(method, params).map_err(|e| match e {
        CallError::Rpc(e) => rpc_message(t, &e),
        CallError::Lost => anyhow!("the connection to {} was lost", t.host),
    })
}

/// Asks a remote host for the dashboard with the rpc `status` method: one connection, one call.
pub struct SshProbe;

impl harness_core::dashboard::RemoteProbe for SshProbe {
    fn status(
        &self,
        host: &str,
        path: &str,
    ) -> Result<harness_core::dashboard::RemoteStatus, harness_core::dashboard::RemoteError> {
        use harness_core::dashboard::{RemoteError, RemoteStatus, Summary};
        let host = parse_host(host).map_err(|e| RemoteError::Unsupported(first_line(&e)))?;
        let mut conn = match Conn::open(&host, &QUICK) {
            Ok(c) => c,
            Err(OpenError::Unreachable(e)) => {
                return Err(RemoteError::ConnectionLost(first_line(&e)))
            }
            Err(e) => return Err(RemoteError::Unsupported(first_line(&e.into_anyhow()))),
        };
        let answer = conn.call("status", json!({ "path": path }));
        conn.close();
        match answer {
            Ok(v) => serde_json::from_value::<Summary>(v)
                .map(|s| RemoteStatus::Summary(Box::new(s)))
                .map_err(|e| {
                    RemoteError::Unsupported(format!("the host's status was not understood ({e})"))
                }),
            Err(CallError::Lost) => Err(RemoteError::ConnectionLost(format!(
                "the connection to {host} was lost"
            ))),
            Err(CallError::Rpc(e)) => Err(RemoteError::Unsupported(match e.kind {
                ErrorKind::NotInitialised => "this folder is not set up yet".to_string(),
                ErrorKind::BadPath => "this folder was not found".to_string(),
                _ => first_line(&anyhow!("{}", e.message)),
            })),
        }
    }
}

// ---- check and install ----

fn print_hello(host: &str, h: &Hello) {
    println!("host: {host}");
    println!("harness: {} (harness {})", h.harness_path, h.version);
    println!("platform: {} {}", h.os, h.arch);
    match (&h.claude.version, &h.claude.path) {
        (Some(v), p) => println!("claude: {v} (path: {})", p.as_deref().unwrap_or("")),
        (None, _) => println!(
            "claude: not found or not working: {} (log in on {host} yourself; harness never copies credentials)",
            clean(h.claude.error.as_deref().unwrap_or("unknown"))
        ),
    }
    match h.logged_in {
        Some(true) => println!("signed in: yes"),
        Some(false) => println!(
            "signed in: no (run `claude auth login` on {host} yourself; harness never logs in for you)"
        ),
        None => println!("signed in: unknown"),
    }
}

pub fn check(target: &str) -> Result<()> {
    let has_path = if target.starts_with(TLS_SCHEME) {
        parse_tls_url(target).is_some()
    } else {
        target.contains(':')
    };
    let (host, path) = match has_path {
        true => {
            let t = open_target(target)?;
            (t.host, Some(t.path))
        }
        false => (parse_host(target)?, None),
    };
    let opts = HelloOptions {
        path: path.as_deref(),
        signin: true,
    };
    match Conn::open(&host, &opts) {
        Ok(conn) => {
            print_hello(&host, &conn.hello);
            conn.close();
            Ok(())
        }
        Err(OpenError::NotInstalled(_)) => {
            println!("host: {host}");
            println!("harness: not found (install with: harness remote install {host})");
            Ok(())
        }
        Err(OpenError::TooOld(m)) => {
            println!("host: {host}");
            println!("harness: too old for remote use ({m})");
            Ok(())
        }
        Err(e) => Err(e.into_anyhow()),
    }
}

/// What `remote install` learned about the host's system.
enum Platform {
    Known(HostOs, String),
    /// It answered, but with a system harness is not built for (the raw text).
    Unsupported(String),
}

/// The host's OS and architecture, asked with fixed commands before any harness exists there
/// (never taken from an earlier record: a host name can be pointed at another machine) (`uname -sm` for Linux and macOS, `cmd /c echo
/// %PROCESSOR_ARCHITECTURE%` for Windows; both run under cmd, PowerShell and POSIX shells).
fn probe_platform(host: &str) -> Result<Platform> {
    let out = run_fixed(host, "uname -sm")?;
    if out.status.code() == Some(255) {
        return Err(explain(
            host,
            Some(255),
            &String::from_utf8_lossy(&out.stderr),
        ));
    }
    if out.status.success() {
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return Ok(match rpc::parse_uname(&text) {
            Some((os, arch)) => Platform::Known(os, arch),
            None => Platform::Unsupported(text),
        });
    }
    let out = run_fixed(host, "cmd /c echo %PROCESSOR_ARCHITECTURE%")?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() {
        return Ok(match rpc::parse_windows_arch(&text) {
            Some(arch) => Platform::Known(HostOs::Windows, arch),
            None => Platform::Unsupported(format!("Windows {text}")),
        });
    }
    bail!(
        "cannot tell which system {host} runs (neither `uname -sm` nor `cmd /c ver` worked there)"
    )
}

fn install_display(os: HostOs) -> &'static str {
    if os.is_unix() {
        "~/.local/bin/harness"
    } else {
        "%LOCALAPPDATA%\\harness\\harness.exe"
    }
}

pub fn install(host: &str, yes: bool) -> Result<()> {
    if host.starts_with(TLS_SCHEME) {
        bail!("`remote install` copies the binary over ssh; a tls:// host has no ssh here. Copy harness to it yourself, then run `harness serve` there");
    }
    let host = parse_host(host)?;
    let (os, arch) = match probe_platform(&host)? {
        Platform::Known(os, arch) if rpc::matches_this_build(os, &arch) => (os, arch),
        Platform::Known(os, arch) => bail!(
            "{host} is {} {arch} but this harness is built for {} {}; harness never cross-compiles. Build or download a harness for {} {arch} and copy it to {} on {host} yourself",
            os.name(),
            std::env::consts::OS,
            std::env::consts::ARCH,
            os.name(),
            install_display(os)
        ),
        Platform::Unsupported(what) => bail!(
            "{host} is {what} but this harness is built for {} {}; harness never cross-compiles. Build or download a harness for that system and copy it there yourself",
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    };
    let exe = std::env::current_exe()?;
    if !yes {
        println!(
            "Copy {} to {host}:{}? [y/N]",
            exe.display(),
            install_display(os)
        );
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
            bail!("cancelled; nothing was copied");
        }
    }
    let layout = rpc::install_layout(os);
    let made = run_fixed(&host, layout.mkdir)?;
    // On Windows the directory may exist already (mkdir then fails); scp says if it is missing.
    if !made.status.success() && os.is_unix() {
        return Err(explain(
            &host,
            made.status.code(),
            &String::from_utf8_lossy(&made.stderr),
        ));
    }
    let scp = std::env::var_os("HARNESS_SCP_BIN").unwrap_or_else(|| "scp".into());
    let out = Command::new(scp)
        .args(["-o", "BatchMode=yes", "-q", "--"])
        .arg(&exe)
        .arg(format!("{host}:{}", layout.scp_new))
        .stdin(Stdio::null())
        .output()
        .context("cannot run the system `scp` client")?;
    if !out.status.success() {
        return Err(explain(
            &host,
            out.status.code(),
            &String::from_utf8_lossy(&out.stderr),
        ));
    }
    let done = run_fixed(&host, layout.finish)?;
    if !done.status.success() {
        return Err(explain(
            &host,
            done.status.code(),
            &String::from_utf8_lossy(&done.stderr),
        ));
    }
    hosts::record(&host, os, &arch, os.install_launch());
    println!(
        "installed harness to {host}:{} (harness finds it there even when it is not on PATH)",
        install_display(os)
    );
    Ok(())
}

pub fn init(target: &str) -> Result<()> {
    let t = open_target(target)?;
    let mut conn = connect(&t.host, &QUICK)?;
    let r = call_ws(&mut conn, &t, "init", json!({}));
    conn.close();
    let r = r?;
    if r["already_initialised"] == true {
        println!("already initialised");
    }
    for p in r["created"].as_array().into_iter().flatten() {
        println!("created {}", clean(p.as_str().unwrap_or("")));
    }
    Ok(())
}

// ---- sessions ----

#[derive(Debug, PartialEq)]
struct Row {
    id: String,
    status: String,
    stale: bool,
    heartbeat_age: u64,
    started: u64,
}

fn list_rows(conn: &mut Conn, t: &Target) -> Result<Vec<Row>> {
    let r = call_ws(conn, t, "sessions", json!({}))?;
    Ok(r["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            Some(Row {
                id: s["id"].as_str()?.to_string(),
                status: s["status"].as_str()?.to_string(),
                stale: s["stale"].as_bool()?,
                heartbeat_age: s["heartbeat_age"].as_u64().unwrap_or(0),
                started: s["started"].as_u64().unwrap_or(0),
            })
        })
        .collect())
}

/// The newest session that is still running (rows are newest first).
fn active(rows: &[Row]) -> Option<&Row> {
    rows.iter()
        .find(|r| !r.stale && r.status != "stopped" && r.status != "error")
}

pub fn sessions(target: &str) -> Result<()> {
    let t = open_target(target)?;
    let mut conn = connect(&t.host, &QUICK)?;
    let rows = list_rows(&mut conn, &t);
    conn.close();
    let rows = rows?;
    if rows.is_empty() {
        println!("no sessions in {}", t.show());
    }
    for r in rows {
        println!(
            "{}\t{}\t{}\t{}s\t{}",
            clean(&r.id),
            clean(&r.status),
            if r.stale { "stale" } else { "live" },
            r.heartbeat_age,
            r.started
        );
    }
    Ok(())
}

/// Stop a session (default: the newest one that is not stopped) and show its final status.
pub fn stop(target: &str, id: Option<&str>) -> Result<()> {
    let t = open_target(target)?;
    let mut conn = connect(&t.host, &QUICK)?;
    let result = stop_with(&mut conn, &t, id);
    conn.close();
    result
}

fn stop_with(conn: &mut Conn, t: &Target, id: Option<&str>) -> Result<()> {
    let id = match id {
        Some(id) => id.to_string(),
        None => match list_rows(conn, t)?.iter().find(|r| r.status != "stopped") {
            Some(r) => r.id.clone(),
            None => bail!("no session to stop in {}", t.show()),
        },
    };
    let r = call_ws(
        conn,
        t,
        "session.control",
        json!({ "id": id, "cmd": "stop" }),
    )?;
    println!("{}", clean(r["message"].as_str().unwrap_or("")));
    let rows = list_rows(conn, t)?;
    let status = rows.iter().find(|r| r.id == id).map_or("unknown", |r| {
        if r.stale && r.status != "stopped" {
            "stale"
        } else {
            r.status.as_str()
        }
    });
    println!("session {id}: {status}");
    Ok(())
}

/// Text that came from another machine, safe to print: terminal control characters (escape
/// sequences that rewrite the screen, set the title or fake prompts) are dropped; newlines and
/// tabs stay.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

const LOGIN_ADVICE: &str = "\nclaude may be missing or not logged in there: log in on that host yourself (run `claude` there); harness never copies credentials or logs in for you.";

/// The login advice, only when the error reads like a login problem.
fn login_hint(message: &str) -> &'static str {
    let m = message.to_lowercase();
    let auth = [
        "login",
        "log in",
        "logged in",
        "auth",
        "credential",
        "api key",
        "sign in",
    ];
    let missing =
        m.contains("no such file") || m.contains("not found") || m.contains("not runnable");
    if auth.iter().any(|w| m.contains(w)) || missing {
        LOGIN_ADVICE
    } else {
        ""
    }
}

pub fn chat(target: &str, model: Option<&str>) -> Result<()> {
    let t = open_target(target)?;
    let mut conn = connect(&t.host, &QUICK)?;
    let rows = list_rows(&mut conn, &t)?;
    let id = if let Some(r) = active(&rows) {
        eprintln!("reusing session {}", r.id);
        r.id.clone()
    } else {
        let mut params = json!({});
        if let Some(m) = model {
            params["model"] = json!(m);
        }
        let r = call_ws(&mut conn, &t, "session.start", params)?;
        r["id"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| anyhow!("the remote harness did not return a session id"))?
    };
    follow(conn, &t, &id)
}

pub fn attach(target: &str, id: Option<&str>) -> Result<()> {
    let t = open_target(target)?;
    let mut conn = connect(&t.host, &QUICK)?;
    let id = match id {
        Some(id) => id.to_string(),
        None => {
            let rows = list_rows(&mut conn, &t)?;
            match active(&rows) {
                Some(r) => r.id.clone(),
                None => bail!(
                    "no running session in {}; start one with: harness remote chat {}",
                    t.show(),
                    t.show()
                ),
            }
        }
    };
    follow(conn, &t, &id)
}

/// Attach, show events, and remember the last sequence number seen. Lines typed here are sent to
/// the session; `/interrupt` and `/stop` control it; `/detach` or end of input leaves it running.
fn follow(conn: Conn, t: &Target, id: &str) -> Result<()> {
    let from = seq::load(t, id);
    let sender = conn.sender();
    let attach_id = sender
        .request(
            "session.attach",
            json!({ "path": t.path, "id": id, "from_seq": from }),
        )
        .ok_or_else(|| anyhow!("the connection to {} was lost", t.host))?;
    {
        let (sender, path, id) = (sender.clone(), t.path.clone(), id.to_string());
        std::thread::spawn(move || {
            let send = |method: &str, extra: Value| {
                let mut params = json!({ "path": path, "id": id });
                for (k, v) in extra.as_object().into_iter().flatten() {
                    params[k] = v.clone();
                }
                sender.request(method, params).is_some()
            };
            for line in std::io::stdin().lines() {
                let Ok(line) = line else { break };
                let ok = match line.trim() {
                    "/detach" => break,
                    "/interrupt" => send("session.control", json!({ "cmd": "interrupt" })),
                    "/stop" => send("session.control", json!({ "cmd": "stop" })),
                    "" => true,
                    text => send("session.send", json!({ "text": text })),
                };
                if !ok {
                    return;
                }
            }
            send("session.detach", json!({}));
        });
    }
    let saver = seq::Saver::new(t, id, from);
    let mut ended = false;
    let mut failure = None;
    while let Ok(Incoming::Msg(m)) = conn.rx.recv() {
        if m.get("method").and_then(Value::as_str) == Some("session.event") {
            let p = &m["params"];
            let (Some(n), Ok(event)) = (
                p["seq"].as_u64(),
                serde_json::from_value::<Event>(p["event"].clone()),
            ) else {
                continue;
            };
            if let (1, Event::Error { message }) = (n, &event) {
                saver.finish();
                let msg = format!(
                    "the remote session on {} failed to start: {}{}",
                    t.host,
                    clean(message),
                    login_hint(message)
                );
                failure = Some(anyhow!(msg));
                break;
            }
            show(&event);
            saver.record(n);
        } else if m.get("id") == Some(&json!(attach_id)) {
            match rpc::error_of(&m) {
                Some(e) => failure = Some(rpc_message(t, &e)),
                None => ended = true,
            }
            break;
        } else if let Some(e) = rpc::error_of(&m) {
            // A refused line of ours (the session ended, say).
            println!("{}", clean(&format!("error: {}", e.message)));
        }
    }
    saver.finish();
    if let Some(e) = failure {
        conn.close();
        return Err(e);
    }
    if ended {
        conn.close();
        return Ok(());
    }
    println!(
        "{LOST} Reattach with: harness remote attach {} {id}",
        t.show()
    );
    std::process::exit(1);
}

fn show(event: &Event) {
    let line = match event {
        Event::Done(d) => Some(crate::commands::summary(d)),
        Event::Error { message } => Some(format!("error: {message}")),
        other => crate::commands::render_event(other),
    };
    if let Some(l) = line {
        println!("{}", clean(&l));
    }
}

// ---- detached runs ----

pub fn run(target: &str, args: &[String]) -> Result<()> {
    let t = open_target(target)?;
    let mut conn = connect(&t.host, &QUICK)?;
    let r = call_ws(&mut conn, &t, "run", json!({ "args": args }));
    conn.close();
    let r = r?;
    println!("log: {}:{}", t.host, clean(r["log"].as_str().unwrap_or("")));
    println!("follow it with: harness remote logs {} --follow", t.show());
    Ok(())
}

pub fn logs(target: &str, follow: bool) -> Result<()> {
    let t = open_target(target)?;
    let mut conn = connect(&t.host, &QUICK)?;
    let mut out = std::io::stdout();
    let mut last_newline = true;
    let params = json!({ "path": t.path, "follow": follow });
    let r = conn.call_with("logs", params, |method, p| {
        if method == "log" {
            let text = clean(p["text"].as_str().unwrap_or(""));
            last_newline = text.is_empty() || text.ends_with('\n');
            let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
        }
    });
    conn.close();
    let r = r.map_err(|e| match e {
        CallError::Rpc(e) => rpc_message(&t, &e),
        CallError::Lost => anyhow!("could not follow the remote log (connection lost)"),
    })?;
    if !follow {
        return Ok(());
    }
    if !last_newline {
        println!();
    }
    match r["exit_code"].as_i64() {
        Some(c) => {
            println!("exit code: {c}");
            std::process::exit(i32::try_from(c).unwrap_or(1));
        }
        None => bail!("could not follow the remote log to its end"),
    }
}

// ---- last seen sequence numbers, per user ----

mod seq {
    use super::*;

    pub fn state_dir() -> PathBuf {
        harness_core::registry::state_dir()
    }

    fn file() -> PathBuf {
        state_dir().join("remote-seq.json")
    }

    fn key(t: &Target, id: &str) -> String {
        format!("{} {id}", t.show())
    }

    fn read() -> BTreeMap<String, u64> {
        std::fs::read_to_string(file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn load(t: &Target, id: &str) -> u64 {
        read().get(&key(t, id)).copied().unwrap_or(0)
    }

    /// Write the map atomically: a temp file in the same directory, then a rename.
    pub fn save(t: &Target, id: &str, n: u64) {
        let mut map = read();
        map.insert(key(t, id), n);
        let _ = std::fs::create_dir_all(state_dir());
        if let Ok(text) = serde_json::to_string(&map) {
            let tmp = state_dir().join(format!("remote-seq.json.{}.tmp", std::process::id()));
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, file());
            }
        }
    }

    /// Records the last seen sequence number as events arrive: written at most once a second
    /// (a background thread flushes the trailing value) and again on `finish`.
    pub struct Saver {
        shared: std::sync::Arc<std::sync::Mutex<(u64, bool, std::time::Instant)>>,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        t: std::sync::Arc<Target>,
        id: String,
    }

    impl Saver {
        pub fn new(t: &Target, id: &str, from: u64) -> Self {
            let s = Self {
                shared: std::sync::Arc::new(std::sync::Mutex::new((
                    from,
                    false,
                    std::time::Instant::now() - std::time::Duration::from_secs(5),
                ))),
                stop: Default::default(),
                t: std::sync::Arc::new(Target {
                    host: t.host.clone(),
                    path: t.path.clone(),
                }),
                id: id.to_string(),
            };
            let (shared, stop, t, id) =
                (s.shared.clone(), s.stop.clone(), s.t.clone(), s.id.clone());
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    let mut g = shared.lock().unwrap();
                    if g.1 && g.2.elapsed() >= std::time::Duration::from_secs(1) {
                        save(&t, &id, g.0);
                        g.1 = false;
                        g.2 = std::time::Instant::now();
                    }
                }
            });
            s
        }

        pub fn record(&self, n: u64) {
            let mut g = self.shared.lock().unwrap();
            g.0 = n;
            if g.2.elapsed() >= std::time::Duration::from_secs(1) {
                save(&self.t, &self.id, n);
                g.1 = false;
                g.2 = std::time::Instant::now();
            } else {
                g.1 = true;
            }
        }

        pub fn finish(&self) {
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            let mut g = self.shared.lock().unwrap();
            if g.1 {
                save(&self.t, &self.id, g.0);
                g.1 = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_login_like_errors_get_the_login_advice() {
        assert!(login_hint("Invalid API key").contains("log in on that host"));
        assert!(login_hint("starting claude: No such file or directory").contains("claude"));
        assert_eq!(login_hint("model overloaded"), "");
    }

    #[test]
    fn control_characters_are_dropped_and_newlines_stay() {
        assert_eq!(clean("a\u{1b}[31mb\u{7}\r\nc\td"), "a[31mb\nc\td");
    }

    #[test]
    fn targets_split_at_the_first_colon() {
        let t = parse_target("me@box:/srv/app").unwrap();
        assert_eq!((t.host.as_str(), t.path.as_str()), ("me@box", "/srv/app"));
        // A Windows path keeps its drive colon.
        let w = parse_target("win:C:\\work\\app").unwrap();
        assert_eq!((w.host.as_str(), w.path.as_str()), ("win", "C:\\work\\app"));
        assert!(parse_target("box").is_err());
        assert!(parse_target("box:").is_err());
        assert!(parse_target("-oProxyCommand=x:/p").is_err());
    }

    #[test]
    fn the_newest_running_session_is_chosen() {
        let row = |id: &str, status: &str, stale| Row {
            id: id.into(),
            status: status.into(),
            stale,
            heartbeat_age: 0,
            started: 0,
        };
        let rows = [
            row("c", "stopped", false),
            row("b", "idle", true),
            row("a", "working", false),
        ];
        assert_eq!(active(&rows).unwrap().id, "a");
    }

    #[test]
    fn ssh_is_given_one_command_argument_and_never_a_shell() {
        let c = ssh_command("box", "harness rpc");
        let args: Vec<String> = c
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(&args[args.len() - 2..], ["box", "harness rpc"]);
        assert!(args.contains(&"BatchMode=yes".to_string()));
    }

    #[test]
    fn upgrade_and_install_messages_name_the_host_and_the_fix() {
        assert!(too_old("box").contains("harness remote install box"));
        assert!(not_installed("box").contains("harness remote install box"));
        assert!(install_display(HostOs::Windows).contains("LOCALAPPDATA"));
        assert_eq!(install_display(HostOs::Macos), "~/.local/bin/harness");
    }

    #[test]
    fn typed_errors_say_what_to_do_next() {
        let t = Target {
            host: "box".into(),
            path: "/p".into(),
        };
        let e = rpc_message(&t, &RpcError::new(ErrorKind::NotInitialised, "no .harness"));
        assert!(e.to_string().contains("harness remote init box:/p"));
        let e = rpc_message(&t, &RpcError::new(ErrorKind::NotSignedIn, "not signed in"));
        assert!(e.to_string().contains("never copies credentials"));
    }
}
