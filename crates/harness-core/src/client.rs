//! The rpc client: one connection to a `harness rpc` server, shared by any number of callers.
//!
//! How the bytes travel is the [`Transport`] seam. [`SshTransport`] runs the system `ssh` client
//! (no shell, `BatchMode=yes`); another transport (TLS, a pipe in a test) only has to give back a
//! [`Link`]: a writer, a reader and a handle on the other end. Everything above the seam is the
//! same for every transport: the `hello` handshake, request ids, streams, typed errors.
//!
//! A [`Client`] multiplexes: any thread may [`Client::call`] while another reads a stream, because
//! one reader thread routes each response to the request that is waiting for it and each
//! notification (which carries `stream`, the request id) to that request's stream.

use crate::registry::TLS_SCHEME;
use crate::rpc::{self, Hello, HostOs, Launch, RpcError};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long a host may take to answer `hello` once the transport is up.
pub const HELLO_WAIT: Duration = Duration::from_secs(60);

// ---- the transport seam ----

/// The far end of a [`Link`]: how to end it and how it ended.
pub trait Peer: Send {
    /// End the connection now.
    fn kill(&mut self);
    /// Wait for it to end; its exit code when it has one (ssh uses 255 for a failed connection).
    fn wait(&mut self) -> Option<i32>;
    /// Whether it has ended: `None` while it runs, `Some(code)` after.
    fn try_wait(&mut self) -> Option<Option<i32>>;
}

/// One open connection: lines of JSON go to `stdin` and come from `stdout`; `stderr` carries the
/// transport's own complaints (ssh's, say).
pub struct Link {
    pub stdin: Box<dyn Write + Send>,
    pub stdout: Box<dyn Read + Send>,
    pub stderr: Box<dyn Read + Send>,
    pub peer: Box<dyn Peer>,
}

/// Opens connections to hosts. `command` is the launch command a host runs for `harness rpc`
/// (`harness rpc`, `~/.local/bin/harness rpc`, ...); a transport whose server is already
/// listening (TLS) may ignore it.
pub trait Transport: Send + Sync {
    fn launch(&self, host: &str, command: &str) -> Result<Link>;
}

struct ChildPeer(Child);

impl Peer for ChildPeer {
    fn kill(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
    fn wait(&mut self) -> Option<i32> {
        self.0.wait().ok().and_then(|s| s.code())
    }
    fn try_wait(&mut self) -> Option<Option<i32>> {
        match self.0.try_wait() {
            Ok(Some(s)) => Some(s.code()),
            _ => None,
        }
    }
}

/// The system OpenSSH client: `ssh -o BatchMode=yes HOST COMMAND`. `HARNESS_SSH_BIN` names
/// another executable.
pub struct SshTransport;

pub fn ssh_command(host: &str, remote_command: &str) -> Command {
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

pub fn spawn_error(e: &std::io::Error) -> anyhow::Error {
    anyhow!("cannot run the system `ssh` client ({e}); install OpenSSH (built into Windows 10+, `openssh-client` on Linux, Remote Login on macOS needs nothing on the client)")
}

impl Transport for SshTransport {
    fn launch(&self, host: &str, command: &str) -> Result<Link> {
        let mut child = ssh_command(host, command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| spawn_error(&e))?;
        let stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");
        Ok(Link {
            stdin: Box::new(stdin),
            stdout: Box::new(stdout),
            stderr: Box::new(stderr),
            peer: Box::new(ChildPeer(child)),
        })
    }
}

/// ssh for ssh hosts, the direct TLS transport for `tls://host:port` addresses: what the front ends
/// use, so an address works the same whichever way it reaches the host.
pub struct AutoTransport;

impl Transport for AutoTransport {
    fn launch(&self, host: &str, command: &str) -> Result<Link> {
        if host.starts_with(TLS_SCHEME) {
            #[cfg(feature = "tls")]
            return crate::tls::TlsTransport.launch(host, command);
            #[cfg(not(feature = "tls"))]
            bail!("this build has no TLS transport; use an ssh host");
        }
        SshTransport.launch(host, command)
    }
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

/// A host as accepted by ssh, but never something that could be read as an option. A
/// `tls://host:port` address is a host too.
pub fn parse_host(host: &str) -> Result<String> {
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

/// Turn a failed ssh run into a message that says what to do.
pub fn explain(host: &str, code: Option<i32>, stderr: &str) -> anyhow::Error {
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

/// Text that came from another machine, safe to print: terminal control characters (escape
/// sequences that rewrite the screen, set the title or fake prompts) are dropped; newlines and
/// tabs stay.
pub fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

pub fn first_line(e: &anyhow::Error) -> String {
    clean(&format!("{e:#}"))
        .lines()
        .next()
        .unwrap_or("")
        .to_string()
}

// ---- what is known about each host, per user ----

pub mod hosts {
    use super::*;

    fn file() -> PathBuf {
        crate::registry::state_dir().join("remote-hosts.json")
    }

    fn read() -> BTreeMap<String, Value> {
        std::fs::read_to_string(file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// The hosts an earlier `hello` recorded, sorted by name (the connect dialog offers them).
    pub fn known() -> Vec<String> {
        read().into_keys().collect()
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
        let dir = crate::registry::state_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(text) = serde_json::to_string(&map) {
            let tmp = dir.join(format!("remote-hosts.json.{}.tmp", std::process::id()));
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, file());
            }
        }
    }
}

// ---- errors ----

/// Why a connection could not be opened.
#[derive(Debug)]
pub enum OpenError {
    /// The transport itself failed: no route, refused, no key, no answer.
    Unreachable(anyhow::Error),
    /// No harness on the host (checked on PATH and at the per-OS install path).
    NotInstalled(String),
    /// A harness without `rpc`, or with another protocol version.
    TooOld(String),
}

impl OpenError {
    pub fn into_anyhow(self) -> anyhow::Error {
        match self {
            Self::Unreachable(e) => e,
            Self::NotInstalled(m) | Self::TooOld(m) => anyhow!(m),
        }
    }
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(e) => write!(f, "{e:#}"),
            Self::NotInstalled(m) | Self::TooOld(m) => write!(f, "{m}"),
        }
    }
}

/// A `tls://` address this machine has not paired with: nothing is sent to a server whose
/// certificate was never pinned. The fix is `harness remote pair ADDR`, done once by a person.
#[derive(Debug)]
pub struct NotPaired {
    /// `host:port`.
    pub addr: String,
}

impl NotPaired {
    pub fn command(&self) -> String {
        format!("harness remote pair {}", self.addr)
    }
}

impl std::fmt::Display for NotPaired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "this machine has not paired with {}; run `{}` first (nothing is sent to a server that has not been paired and pinned)", self.addr, self.command())
    }
}

impl std::error::Error for NotPaired {}

pub fn not_installed(host: &str) -> String {
    format!("harness is not installed on {host}. Install this build with: harness remote install {host}")
}

pub fn too_old(host: &str) -> String {
    format!(
        "harness on {host} is too old for remote use (it has no `harness rpc`, or another protocol version). Upgrade it with: harness remote install {host}"
    )
}

#[derive(Debug)]
pub enum CallError {
    Rpc(RpcError),
    /// The connection ended (or did not answer in time) before the answer came.
    Lost,
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rpc(e) => write!(f, "{}", clean(&e.message)),
            Self::Lost => write!(f, "the connection to the host was lost"),
        }
    }
}

impl std::error::Error for CallError {}

enum Fail {
    Ssh(anyhow::Error),
    /// The host answered, but not in a way this client can use.
    Version(String),
    /// No harness here under this name (`old`: it is there but has no `rpc`).
    Absent {
        old: bool,
    },
}

// ---- the multiplexing client ----

/// What arrives for a request: a notification of its stream, its answer, or the end of the
/// connection.
#[derive(Debug)]
pub enum Msg {
    Note { method: String, params: Value },
    Done(Result<Value, RpcError>),
    Lost,
}

struct Inner {
    host: String,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    next: AtomicU64,
    pending: Mutex<HashMap<u64, Sender<Msg>>>,
    closed: AtomicBool,
    peer: Mutex<Box<dyn Peer>>,
    stderr: Mutex<Option<std::thread::JoinHandle<String>>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        drop(self.writer.lock().ok().and_then(|mut w| w.take()));
        if let Ok(p) = self.peer.get_mut() {
            p.kill();
        }
    }
}

/// An open connection. Clones share it.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
    pub hello: Arc<Hello>,
}

/// A request in flight whose notifications and answer arrive on `rx`.
pub struct Stream {
    pub id: u64,
    pub rx: Receiver<Msg>,
}

/// What `hello` is asked with.
pub struct HelloOptions<'a> {
    /// A workspace whose `[backends.claude] cli` the host should use to resolve claude.
    pub path: Option<&'a str>,
    /// Ask whether claude is signed in (runs `claude auth status` on the host).
    pub signin: bool,
}

pub const QUICK: HelloOptions<'static> = HelloOptions {
    path: None,
    signin: false,
};

impl Client {
    /// Open a connection to `host` and say `hello`. The launch commands are tried in order (see
    /// `docs/REMOTE.md`): `$HARNESS_REMOTE_BIN rpc` first, then what an earlier `hello` recorded,
    /// then the standard places.
    pub fn open(
        transport: &dyn Transport,
        host: &str,
        opts: &HelloOptions,
    ) -> Result<Client, OpenError> {
        if host.starts_with(TLS_SCHEME) {
            // The server is already listening: there is no program to launch, find or install.
            return match Self::try_open(transport, host, "", opts) {
                Ok(c) => Ok(c),
                Err(Fail::Ssh(e)) => Err(OpenError::Unreachable(e)),
                Err(Fail::Version(m)) => Err(OpenError::TooOld(m)),
                Err(Fail::Absent { .. }) => Err(OpenError::Unreachable(anyhow!(
                    "{host} closed the connection before answering"
                ))),
            };
        }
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
            match Self::try_open(transport, host, &command, opts) {
                Ok(c) => {
                    if let Some(l) = launch {
                        if let Some(os) = HostOs::parse(&c.hello.os) {
                            hosts::record(host, os, &c.hello.arch, l);
                        }
                    }
                    return Ok(c);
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

    fn try_open(
        transport: &dyn Transport,
        host: &str,
        command: &str,
        opts: &HelloOptions,
    ) -> Result<Client, Fail> {
        let link = transport.launch(host, command).map_err(Fail::Ssh)?;
        let mut stderr_pipe = link.stderr;
        let stderr = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = stderr_pipe.read_to_string(&mut s);
            s
        });
        let inner = Arc::new(Inner {
            host: host.to_string(),
            writer: Mutex::new(Some(link.stdin)),
            next: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
            peer: Mutex::new(link.peer),
            stderr: Mutex::new(Some(stderr)),
        });
        let reader = inner.clone();
        let stdout = link.stdout;
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                // Anything that is not a JSON object (a login banner) is not ours.
                if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(line.trim()) {
                    reader.route(v);
                }
            }
            reader.closed.store(true, Ordering::SeqCst);
            let pending: Vec<_> = reader.pending.lock().unwrap().drain().collect();
            for (_, tx) in pending {
                let _ = tx.send(Msg::Lost);
            }
        });
        let mut client = Client {
            inner,
            hello: Arc::new(Hello {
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
            }),
        };
        let mut params = json!({ "protocol": rpc::PROTOCOL, "signin": opts.signin });
        if let Some(p) = opts.path {
            params["path"] = json!(p);
        }
        let Some(stream) = client.start("hello", params) else {
            return Err(client.failed_before_hello());
        };
        let reply = loop {
            match stream.rx.recv_timeout(HELLO_WAIT) {
                Ok(Msg::Done(r)) => break r,
                Ok(Msg::Note { .. }) => {}
                Ok(Msg::Lost) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(client.failed_before_hello());
                }
                Err(RecvTimeoutError::Timeout) => {
                    client.inner.peer.lock().unwrap().kill();
                    return Err(Fail::Ssh(anyhow!(
                        "{host} did not answer `{command}` in {} s",
                        HELLO_WAIT.as_secs()
                    )));
                }
            }
        };
        let result = reply.map_err(|e| Fail::Version(e.message))?;
        let hello: Hello = serde_json::from_value(result)
            .map_err(|_| Fail::Version("the host's hello was not understood".into()))?;
        if hello.protocol != rpc::PROTOCOL {
            return Err(Fail::Version(format!(
                "{host} speaks harness rpc protocol {}, this harness {}",
                hello.protocol,
                rpc::PROTOCOL
            )));
        }
        client.hello = Arc::new(hello);
        Ok(client)
    }

    /// The program ended before answering: ssh failed, or there is no harness (or no `rpc`).
    fn failed_before_hello(&mut self) -> Fail {
        let code = self.inner.peer.lock().unwrap().wait();
        let stderr = self
            .inner
            .stderr
            .lock()
            .unwrap()
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        if code == Some(255) {
            return Fail::Ssh(explain(&self.inner.host, code, &stderr));
        }
        Fail::Absent {
            old: stderr.contains("unrecognized subcommand"),
        }
    }

    pub fn host(&self) -> &str {
        &self.inner.host
    }

    /// Whether the connection is still up (false once the other end is gone).
    pub fn alive(&self) -> bool {
        !self.inner.closed.load(Ordering::SeqCst)
    }

    /// Send a request and get its stream: notifications, then the answer. `None` when the
    /// connection is gone.
    pub fn start(&self, method: &str, params: Value) -> Option<Stream> {
        if !self.alive() {
            return None;
        }
        let id = self.inner.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        self.inner.pending.lock().ok()?.insert(id, tx);
        let line = rpc::request(id, method, params).to_string();
        let sent = {
            let mut g = self.inner.writer.lock().ok()?;
            g.as_mut()
                .is_some_and(|w| writeln!(w, "{line}").and_then(|()| w.flush()).is_ok())
        };
        if !sent {
            self.inner.pending.lock().ok()?.remove(&id);
            self.inner.closed.store(true, Ordering::SeqCst);
            return None;
        }
        // The reader may have ended between the check and the insert.
        if !self.alive() {
            if let Some(tx) = self.inner.pending.lock().ok()?.remove(&id) {
                let _ = tx.send(Msg::Lost);
            }
        }
        Some(Stream { id, rx })
    }

    /// One request, with the notifications that arrive before its answer given to `on_note`.
    pub fn call_with(
        &self,
        method: &str,
        params: Value,
        on_note: impl FnMut(&str, &Value),
    ) -> Result<Value, CallError> {
        self.call_inner(method, params, None, on_note)
    }

    /// One request; `Lost` when there is no answer within `limit`.
    pub fn call_for(
        &self,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Result<Value, CallError> {
        self.call_inner(method, params, Some(limit), |_, _| {})
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value, CallError> {
        self.call_inner(method, params, None, |_, _| {})
    }

    fn call_inner(
        &self,
        method: &str,
        params: Value,
        limit: Option<Duration>,
        mut on_note: impl FnMut(&str, &Value),
    ) -> Result<Value, CallError> {
        let stream = self.start(method, params).ok_or(CallError::Lost)?;
        let end = limit.map(|l| std::time::Instant::now() + l);
        loop {
            let m = match end {
                None => stream.rx.recv().map_err(|_| CallError::Lost)?,
                Some(end) => stream
                    .rx
                    .recv_timeout(end.saturating_duration_since(std::time::Instant::now()))
                    .map_err(|_| {
                        if let Ok(mut p) = self.inner.pending.lock() {
                            p.remove(&stream.id);
                        }
                        CallError::Lost
                    })?,
            };
            match m {
                Msg::Note { method, params } => on_note(&method, &params),
                Msg::Done(Ok(v)) => return Ok(v),
                Msg::Done(Err(e)) => return Err(CallError::Rpc(e)),
                Msg::Lost => return Err(CallError::Lost),
            }
        }
    }

    /// Close the connection: the server sees end of input and exits.
    pub fn close(&self) {
        drop(self.inner.writer.lock().ok().and_then(|mut w| w.take()));
        let end = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < end {
            if self
                .inner
                .peer
                .lock()
                .is_ok_and(|mut p| p.try_wait().is_some())
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if let Ok(mut p) = self.inner.peer.lock() {
            p.kill();
        }
    }
}

impl Inner {
    /// Hand one message from the server to whoever waits for it.
    fn route(&self, m: Value) {
        if let Some(method) = m.get("method").and_then(Value::as_str) {
            let params = m.get("params").cloned().unwrap_or(Value::Null);
            let Some(stream) = params.get("stream").and_then(Value::as_u64) else {
                return;
            };
            if let Some(tx) = self.pending.lock().unwrap().get(&stream) {
                let _ = tx.send(Msg::Note {
                    method: method.to_string(),
                    params,
                });
            }
            return;
        }
        let Some(id) = m.get("id").and_then(Value::as_u64) else {
            return;
        };
        let Some(tx) = self.pending.lock().unwrap().remove(&id) else {
            return;
        };
        let done = match rpc::error_of(&m) {
            Some(e) => Err(e),
            None => Ok(m.get("result").cloned().unwrap_or(Value::Null)),
        };
        let _ = tx.send(Msg::Done(done));
    }
}

/// A connection that wants to be asked about one workspace: adds `path` to every call.
pub fn with_path(path: &str, mut params: Value) -> Value {
    params["path"] = json!(path);
    params
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::ErrorKind;

    #[test]
    fn control_characters_are_dropped_and_newlines_stay() {
        assert_eq!(clean("a\u{1b}[31mb\u{7}\r\nc\td"), "a[31mb\nc\td");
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
    fn an_unpaired_tls_address_is_explained_with_the_pair_command() {
        let e = OpenError::Unreachable(
            NotPaired {
                addr: "box:7443".into(),
            }
            .into(),
        );
        let d = crate::remote::diagnose("tls://box:7443", &Err(e)).unwrap();
        assert_eq!(
            d.fix,
            crate::remote::Fix::Pair {
                command: "harness remote pair box:7443".into()
            }
        );
        assert!(d.text.contains("paired"), "{}", d.text);
        assert!(!d.can_open);
    }

    #[test]
    fn hosts_that_look_like_options_are_refused() {
        assert!(parse_host("me@box").is_ok());
        assert_eq!(
            parse_host("tls://100.64.0.1:7443").unwrap(),
            "tls://100.64.0.1:7443"
        );
        assert!(parse_host("tls://box").is_err());
        assert!(parse_host("tls://-x:1").is_err());
        assert!(parse_host("tls://a b:1").is_err());
        assert!(parse_host("-oProxyCommand=x").is_err());
        assert!(parse_host("a b").is_err());
        assert!(parse_host("").is_err());
    }

    /// A transport that is a thread: a server that answers `hello` and echoes `ping`, with a
    /// stream method that sends two notes, to show the seam works without ssh.
    struct Loop;

    struct NoPeer;
    impl Peer for NoPeer {
        fn kill(&mut self) {}
        fn wait(&mut self) -> Option<i32> {
            Some(0)
        }
        fn try_wait(&mut self) -> Option<Option<i32>> {
            Some(Some(0))
        }
    }

    struct Pipe {
        tx: Sender<Vec<u8>>,
        buf: Vec<u8>,
    }
    impl Write for Pipe {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.buf.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            let b = std::mem::take(&mut self.buf);
            self.tx
                .send(b)
                .map_err(|_| std::io::ErrorKind::BrokenPipe.into())
        }
    }
    struct PipeRead {
        rx: Receiver<Vec<u8>>,
        buf: Vec<u8>,
    }
    impl Read for PipeRead {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            if self.buf.is_empty() {
                match self.rx.recv() {
                    Ok(b) => self.buf = b,
                    Err(_) => return Ok(0),
                }
            }
            let n = out.len().min(self.buf.len());
            out[..n].copy_from_slice(&self.buf[..n]);
            self.buf.drain(..n);
            Ok(n)
        }
    }

    impl Transport for Loop {
        fn launch(&self, _: &str, _: &str) -> Result<Link> {
            let (to_server, from_client) = mpsc::channel();
            let (to_client, from_server) = mpsc::channel();
            std::thread::spawn(move || {
                let mut input = BufReader::new(PipeRead {
                    rx: from_client,
                    buf: Vec::new(),
                });
                let mut out = Pipe {
                    tx: to_client,
                    buf: Vec::new(),
                };
                let mut line = String::new();
                while input.read_line(&mut line).unwrap_or(0) > 0 {
                    let m: Value = serde_json::from_str(&line).unwrap();
                    line.clear();
                    let id = m["id"].clone();
                    let reply = match m["method"].as_str().unwrap() {
                        "hello" => rpc::response_ok(
                            &id,
                            json!({"protocol": rpc::PROTOCOL, "version": "t", "os": "plan9",
                                "arch": "x86_64", "harness_path": "h",
                                "claude": {"path": null, "version": null, "error": null},
                                "loggedIn": null}),
                        ),
                        "stream" => {
                            for n in 0..2 {
                                let note = rpc::notification("tick", json!({"stream": id, "n": n}));
                                writeln!(out, "not json banner").unwrap();
                                writeln!(out, "{note}").unwrap();
                                out.flush().unwrap();
                            }
                            rpc::response_ok(&id, json!({"end": true}))
                        }
                        "fail" => rpc::response_err(
                            &id,
                            &RpcError::new(ErrorKind::NotFound, "no such thing"),
                        ),
                        _ => rpc::response_ok(&id, m["params"].clone()),
                    };
                    writeln!(out, "{reply}").unwrap();
                    out.flush().unwrap();
                }
            });
            Ok(Link {
                stdin: Box::new(Pipe {
                    tx: to_server,
                    buf: Vec::new(),
                }),
                stdout: Box::new(PipeRead {
                    rx: from_server,
                    buf: Vec::new(),
                }),
                stderr: Box::new(std::io::empty()),
                peer: Box::new(NoPeer),
            })
        }
    }

    #[test]
    fn a_transport_other_than_ssh_plugs_in_and_calls_and_streams_are_routed() {
        let client = Client::open(&Loop, "anywhere", &QUICK).unwrap();
        assert_eq!(client.hello.version, "t");
        assert_eq!(
            client.call("echo", json!({"a": 1})).unwrap(),
            json!({"a": 1})
        );
        let mut ticks = Vec::new();
        let r = client
            .call_with("stream", json!({}), |m, p| {
                ticks.push((m.to_string(), p["n"].as_u64().unwrap()))
            })
            .unwrap();
        assert_eq!(r["end"], true);
        assert_eq!(ticks, [("tick".to_string(), 0), ("tick".to_string(), 1)]);
        let CallError::Rpc(e) = client.call("fail", json!({})).unwrap_err() else {
            panic!("expected an rpc error")
        };
        assert_eq!(e.kind, ErrorKind::NotFound);
        // Concurrent callers each get their own answer.
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let c = client.clone();
                std::thread::spawn(move || c.call("echo", json!({"i": i})).unwrap()["i"].clone())
            })
            .collect();
        let got: Vec<Value> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(got, (0..8).map(|i| json!(i)).collect::<Vec<_>>());
    }
}
