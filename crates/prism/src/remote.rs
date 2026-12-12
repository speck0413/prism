//! Remote development over SSH. Uses only the system OpenSSH client (`ssh`, `scp`), spawned
//! without a shell, with `BatchMode=yes` so a host that wants a password fails instead of hanging.
//! Host names, keys and options come from the user's `~/.ssh/config`; nothing is ever copied except
//! the prism binary, and only on `remote install`.
//!
//! Every command talks to the host through one program, `prism rpc` (see `prism_core::rpc`
//! and `docs/REMOTE.md`): JSON-RPC lines on the ssh connection's stdin and stdout. Nothing is built
//! as shell text, so the host may be Linux, macOS or Windows, whatever its shell.

use anyhow::{anyhow, bail, Context, Result};
use prism_core::client::{
    clean, explain, first_line, hosts, parse_host, spawn_error, ssh_command, CallError, Client,
    HelloOptions, Msg, OpenError, SshTransport, QUICK,
};
use prism_core::rpc::{self, ErrorKind, Hello, HostOs, RpcError};
use prism_core::stream::Event;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use prism_core::registry::spec;

const LOST: &str = "connection lost; the remote session keeps running.";

#[derive(Debug, PartialEq)]
struct Target {
    host: String,
    path: String,
}

fn parse_target(s: &str) -> Result<Target> {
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
    prism_core::registry::record_remote(&t.host, &t.path);
    Ok(t)
}

impl Target {
    fn show(&self) -> String {
        spec(&self.host, &self.path)
    }
}

// ---- fixed commands ----

/// Run a fixed command on the host and return its stdout. Only `install` uses this, for the
/// few steps that happen before a prism exists there.
fn run_fixed(host: &str, command: &str) -> Result<std::process::Output> {
    ssh_command(host, command)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| spawn_error(&e))
}

type Conn = Client;

/// A connection to a host over ssh, with the typed errors turned into what to do next.
fn connect(host: &str, opts: &HelloOptions) -> Result<Conn> {
    Client::open(&SshTransport, host, opts).map_err(OpenError::into_anyhow)
}

fn rpc_message(t: &Target, e: &RpcError) -> anyhow::Error {
    let m = clean(&e.message);
    match e.kind {
        ErrorKind::NotInitialised => {
            anyhow!("{m}\nSet it up with: prism remote init {}", t.show())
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

impl prism_core::dashboard::RemoteProbe for SshProbe {
    fn status(
        &self,
        host: &str,
        path: &str,
    ) -> Result<prism_core::dashboard::RemoteStatus, prism_core::dashboard::RemoteError> {
        use prism_core::dashboard::{RemoteError, RemoteStatus, Summary};
        let host = parse_host(host).map_err(|e| RemoteError::Unsupported(first_line(&e)))?;
        let conn = match Client::open(&SshTransport, &host, &QUICK) {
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
    println!("prism: {} (prism {})", h.prism_path, h.version);
    println!("platform: {} {}", h.os, h.arch);
    match (&h.claude.version, &h.claude.path) {
        (Some(v), p) => println!("claude: {v} (path: {})", p.as_deref().unwrap_or("")),
        (None, _) => println!(
            "claude: not found or not working: {} (log in on {host} yourself; prism never copies credentials)",
            clean(h.claude.error.as_deref().unwrap_or("unknown"))
        ),
    }
    match h.logged_in {
        Some(true) => println!("signed in: yes"),
        Some(false) => println!(
            "signed in: no (run `claude auth login` on {host} yourself; prism never logs in for you)"
        ),
        None => println!("signed in: unknown"),
    }
}

pub fn check(target: &str) -> Result<()> {
    let (host, path) = match target.contains(':') {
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
    match Client::open(&SshTransport, &host, &opts) {
        Ok(conn) => {
            print_hello(&host, &conn.hello);
            conn.close();
            Ok(())
        }
        Err(OpenError::NotInstalled(_)) => {
            println!("host: {host}");
            println!("prism: not found (install with: prism remote install {host})");
            Ok(())
        }
        Err(OpenError::TooOld(m)) => {
            println!("host: {host}");
            println!("prism: too old for remote use ({m})");
            Ok(())
        }
        Err(e) => Err(e.into_anyhow()),
    }
}

/// `prism remote add HOST:PATH`: reach the host (ssh or Tailscale SSH), then add the project to
/// this computer's project list, where the desktop, terminal and web apps show it.
pub fn add(target: &str) -> Result<()> {
    let t = parse_target(target)?;
    let opts = HelloOptions {
        path: Some(&t.path),
        signin: true,
    };
    match Client::open(&SshTransport, &t.host, &opts) {
        Ok(conn) => {
            print_hello(&t.host, &conn.hello);
            conn.close();
            prism_core::registry::record_remote(&t.host, &t.path);
            println!("added: {} (it is in Prism's project list now)", t.show());
            Ok(())
        }
        Err(OpenError::NotInstalled(_)) => bail!(
            "{} has no prism yet; install it with: prism remote install {}",
            t.host,
            t.host
        ),
        Err(e) => Err(e.into_anyhow()),
    }
}

/// What `remote install` learned about the host's system.
enum Platform {
    Known(HostOs, String),
    /// It answered, but with a system prism is not built for (the raw text).
    Unsupported(String),
}

/// The host's OS and architecture, asked with fixed commands before any prism exists there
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
        "~/.local/bin/prism"
    } else {
        "%LOCALAPPDATA%\\prism\\prism.exe"
    }
}

pub fn install(host: &str, yes: bool) -> Result<()> {
    let host = parse_host(host)?;
    let (os, arch) = match probe_platform(&host)? {
        Platform::Known(os, arch) if rpc::matches_this_build(os, &arch) => (os, arch),
        Platform::Known(os, arch) => bail!(
            "{host} is {} {arch} but this prism is built for {} {}; prism never cross-compiles. Build or download a prism for {} {arch} and copy it to {} on {host} yourself",
            os.name(),
            std::env::consts::OS,
            std::env::consts::ARCH,
            os.name(),
            install_display(os)
        ),
        Platform::Unsupported(what) => bail!(
            "{host} is {what} but this prism is built for {} {}; prism never cross-compiles. Build or download a prism for that system and copy it there yourself",
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    };
    let exe = prism_core::detached::running_exe().context("cannot find the prism program")?;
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
    let scp = std::env::var_os("PRISM_SCP_BIN").unwrap_or_else(|| "scp".into());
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
        "installed prism to {host}:{} (prism finds it there even when it is not on PATH)",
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

const LOGIN_ADVICE: &str = "\nclaude may be missing or not logged in there: log in on that host yourself (run `claude` there); prism never copies credentials or logs in for you.";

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
            .ok_or_else(|| anyhow!("the remote prism did not return a session id"))?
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
                    "no running session in {}; start one with: prism remote chat {}",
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
    let stream = conn
        .start(
            "session.attach",
            json!({ "path": t.path, "id": id, "from_seq": from }),
        )
        .ok_or_else(|| anyhow!("the connection to {} was lost", t.host))?;
    {
        let (conn, path, id) = (conn.clone(), t.path.clone(), id.to_string());
        std::thread::spawn(move || {
            let send = |method: &str, extra: Value| {
                let mut params = json!({ "path": path, "id": id });
                for (k, v) in extra.as_object().into_iter().flatten() {
                    params[k] = v.clone();
                }
                match conn.call(method, params) {
                    // A refused line of ours (the session ended, say).
                    Err(CallError::Rpc(e)) => {
                        println!("{}", clean(&format!("error: {}", e.message)));
                        true
                    }
                    Err(CallError::Lost) => false,
                    Ok(_) => true,
                }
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
    while let Ok(m) = stream.rx.recv() {
        match m {
            Msg::Note { method, params } if method == "session.event" => {
                let (Some(n), Ok(event)) = (
                    params["seq"].as_u64(),
                    serde_json::from_value::<Event>(params["event"].clone()),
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
            }
            Msg::Note { .. } => {}
            Msg::Done(Err(e)) => {
                failure = Some(rpc_message(t, &e));
                break;
            }
            Msg::Done(Ok(_)) => {
                ended = true;
                break;
            }
            Msg::Lost => break,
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
        "{LOST} Reattach with: prism remote attach {} {id}",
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
    println!("follow it with: prism remote logs {} --follow", t.show());
    Ok(())
}

pub fn logs(target: &str, follow: bool) -> Result<()> {
    let t = open_target(target)?;
    let conn = connect(&t.host, &QUICK)?;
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
        prism_core::registry::state_dir()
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
    use prism_core::client::{not_installed, too_old};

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
        let c = ssh_command("box", "prism rpc");
        let args: Vec<String> = c
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(&args[args.len() - 2..], ["box", "prism rpc"]);
        assert!(args.contains(&"BatchMode=yes".to_string()));
    }

    #[test]
    fn upgrade_and_install_messages_name_the_host_and_the_fix() {
        assert!(too_old("box").contains("prism remote install box"));
        assert!(not_installed("box").contains("prism remote install box"));
        assert!(install_display(HostOs::Windows).contains("LOCALAPPDATA"));
        assert_eq!(install_display(HostOs::Macos), "~/.local/bin/prism");
    }

    #[test]
    fn typed_errors_say_what_to_do_next() {
        let t = Target {
            host: "box".into(),
            path: "/p".into(),
        };
        let e = rpc_message(&t, &RpcError::new(ErrorKind::NotInitialised, "no .prism"));
        assert!(e.to_string().contains("prism remote init box:/p"));
        let e = rpc_message(&t, &RpcError::new(ErrorKind::NotSignedIn, "not signed in"));
        assert!(e.to_string().contains("never copies credentials"));
    }
}
