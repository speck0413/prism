//! OpenCode's own server for a chat: `opencode serve` on a free port of this computer, started in
//! the sandbox at the chat's first turn, used by every turn (`opencode run --server <url>`) and
//! stopped with the chat, on Stop, and when a turn gets stuck.
//!
//! The server takes the password Prism gives it in `OPENCODE_SERVER_PASSWORD`, the way OpenCode
//! documents it, and `run` presents the same one; OpenCode keeps it out of the commands its tools
//! run. It is never written to a log or shown. The file watcher is switched off: Prism does not
//! need it, and on a computer short of file watches it stops the server from answering at all.
use crate::{backend::TurnHandle, sandbox::AgentSandbox, stream::Event, workspace::Workspace};
use anyhow::{bail, Context, Result};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::Duration,
};

/// The variable OpenCode's server and `run --server` read the server's password from.
pub(crate) const PASSWORD_ENV: &str = "OPENCODE_SERVER_PASSWORD";
/// How long the server may take to say where it listens (override: `PRISM_OPENCODE_START_SECS`).
const START_SECS: u64 = 60;
/// How long a turn may go without any event before it is stopped (override:
/// `PRISM_OPENCODE_FIRST_EVENT_SECS`).
const FIRST_EVENT_SECS: u64 = 180;

fn secs(var: &str, default: u64) -> u64 {
    std::env::var(var)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .filter(|s| *s > 0)
        .unwrap_or(default)
}

/// What a chat keeps between its turns: the server, and the scratch folder it was started with.
#[derive(Default)]
pub(crate) struct Served {
    tmp: Option<Arc<crate::tmp::CallTmp>>,
    server: Option<Arc<Server>>,
}

/// A running `opencode serve`.
pub(crate) struct Server {
    /// What it was started as (program, arguments and environment, password left out): a turn
    /// that needs it started otherwise (another sandbox) starts a new one.
    key: String,
    pub url: String,
    pub password: String,
    child: Mutex<Child>,
    /// Ends the server if this program ends without stopping it (dropped after `stop`).
    _guard: Option<crate::engine::ChildGuard>,
}

impl Server {
    fn running(&self) -> bool {
        self.child
            .lock()
            .is_ok_and(|mut c| matches!(c.try_wait(), Ok(None)))
    }

    /// End the server and everything it started.
    fn stop(&self) {
        if let Ok(mut c) = self.child.lock() {
            end(&mut c);
        }
    }
}

/// End a server process and its process group.
fn end(c: &mut Child) {
    if matches!(c.try_wait(), Ok(None)) {
        crate::engine::kill_group(c.id());
        let _ = c.kill();
    }
    let _ = c.wait();
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The scratch folder of the chat's server (made at the first turn).
pub(crate) fn scratch(served: &Mutex<Served>, ws: &Workspace) -> Arc<crate::tmp::CallTmp> {
    let mut s = served.lock().unwrap_or_else(|e| e.into_inner());
    s.tmp
        .get_or_insert_with(|| Arc::new(crate::tmp::CallTmp::new(ws)))
        .clone()
}

/// A password no one else knows, for one server.
fn password() -> String {
    use std::hash::{BuildHasher, Hasher};
    use std::io::Read;
    let mut seed = String::new();
    let mut bytes = [0u8; 32];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .is_ok()
    {
        seed.extend(bytes.iter().map(|b| format!("{b:02x}")));
    }
    for _ in 0..4 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        seed.push_str(&format!("{:016x}", h.finish()));
    }
    crate::trust::sha256(format!("{seed}{}", std::process::id()).as_bytes())
}

/// The address in the server's "server listening on http://127.0.0.1:<port>" line.
fn listening(line: &str) -> Option<String> {
    if !line.contains("listening") {
        return None;
    }
    let at = line.find("http://")?;
    let url: String = line[at..]
        .chars()
        .take_while(|c| !c.is_whitespace())
        .collect();
    Some(url.trim_end_matches('/').to_string())
}

/// The chat's server, started now when there is none or it was started otherwise.
pub(crate) fn server(
    served: &Mutex<Served>,
    ws: &Workspace,
    sandbox: &AgentSandbox,
    env: &[(String, String)],
) -> Result<Arc<Server>> {
    let args: Vec<String> = ["serve", "--hostname", "127.0.0.1", "--port", "0"]
        .map(String::from)
        .to_vec();
    let (binary, argv) = sandbox.wrap(&crate::discovery::binary("opencode"), &args);
    let key = format!("{binary}\0{}\0{env:?}", argv.join("\0"));
    let mut s = served.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(old) = &s.server {
        if old.key == key && old.running() {
            return Ok(old.clone());
        }
    }
    // A server started otherwise, or one that ended: stopped before the next one starts.
    if let Some(old) = s.server.take() {
        old.stop();
    }
    let password = password();
    let mut cmd = Command::new(&binary);
    crate::childenv::scrub(&mut cmd);
    cmd.args(&argv)
        .current_dir(&ws.root)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .env(PASSWORD_ENV, &password)
        .env("OPENCODE_DISABLE_FILEWATCHER", "1")
        .env("OPENCODE_FILEWATCHER_DISABLE", "1")
        .env("OPENCODE_DISABLE_AUTOUPDATE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::engine::own_group(&mut cmd);
    let mut child = cmd
        .spawn()
        .with_context(|| format!("starting {binary} serve"))?;
    let guard = crate::engine::guard_child(&child);
    let Some(stdout) = child.stdout.take() else {
        end(&mut child);
        bail!("no output from {binary} serve");
    };
    // Only the line that says where it listens is read; the rest (its password line included,
    // when it prints one) is passed over unread.
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut tx = Some(tx);
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(url) = tx.as_ref().and(listening(&line)) {
                if let Some(t) = tx.take() {
                    let _ = t.send(url);
                }
            }
        }
    });
    let wait = secs("PRISM_OPENCODE_START_SECS", START_SECS);
    match rx.recv_timeout(Duration::from_secs(wait)) {
        Ok(url) => {
            let server = Arc::new(Server {
                key,
                url,
                password,
                child: Mutex::new(child),
                _guard: guard,
            });
            s.server = Some(server.clone());
            Ok(server)
        }
        Err(_) => {
            end(&mut child);
            bail!(
                "{}",
                crate::templates::message(
                    Some(ws),
                    "opencode_no_start",
                    &[("secs", &wait.to_string())]
                )
            )
        }
    }
}

/// Ask the server to stop the session's run, so OpenCode ends the answer as stopped (and keeps it
/// so) instead of writing it on: killing the client alone does not stop it. Best effort, briefly.
pub(crate) fn interrupt(server: &Server, session: &str) {
    use std::io::{Read, Write};
    let safe = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    if session.is_empty() || !session.chars().all(safe) {
        return;
    }
    let Some(host) = server.url.strip_prefix("http://") else {
        return;
    };
    let Ok(addr) = host.parse::<std::net::SocketAddr>() else {
        return;
    };
    let Ok(mut tcp) = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(2)) else {
        return;
    };
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(2)));
    let auth = crate::rpc::b64_encode(format!("opencode:{}", server.password).as_bytes());
    let request = format!(
        "POST /api/session/{session}/interrupt HTTP/1.1\r\nHost: {host}\r\nAuthorization: Basic {auth}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    if tcp.write_all(request.as_bytes()).is_ok() {
        // Wait for the answer, so the run has stopped before the server is.
        let mut answer = [0u8; 512];
        let _ = tcp.read(&mut answer);
    }
}

/// Forward a turn's events. A turn with no event within the time allowed is stopped with one
/// plain sentence; a turn that ends without its result (Stop, a crash) has its run interrupted on
/// the server and stops the server, so no work goes on behind the chat's back. The next turn
/// starts a new one.
pub(crate) fn watch(
    turn: TurnHandle,
    server: Arc<Server>,
    served: &Arc<Mutex<Served>>,
    ws: &Workspace,
) -> TurnHandle {
    let (tx, rx) = mpsc::channel();
    let child = turn.child.clone();
    let inner = turn.events;
    let served = served.clone();
    let wait = secs("PRISM_OPENCODE_FIRST_EVENT_SECS", FIRST_EVENT_SECS);
    let stuck = crate::templates::message(
        Some(ws),
        "opencode_no_answer",
        &[("secs", &wait.to_string())],
    );
    thread::spawn(move || {
        let retire = || {
            let mut s = served.lock().unwrap_or_else(|e| e.into_inner());
            if s.server.as_ref().is_some_and(|x| Arc::ptr_eq(x, &server)) {
                s.server = None;
            }
            drop(s);
            server.stop();
        };
        let mut finished = false;
        let mut session = String::new();
        let mut seen = |e: &Event| {
            if let Event::Init { session_id, .. } = e {
                session.clone_from(session_id);
            }
            matches!(e, Event::Done(_))
        };
        match inner.recv_timeout(Duration::from_secs(wait)) {
            Ok(e) => {
                finished |= seen(&e);
                let _ = tx.send(e);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(c) = &child {
                    if let Ok(mut c) = c.lock() {
                        crate::engine::kill_group(c.id());
                        let _ = c.kill();
                    }
                }
                retire();
                let _ = tx.send(Event::Error { message: stuck });
                // What the stopped call still reports is left out; the record is written first.
                for _ in inner {}
                return;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {}
        }
        for e in inner {
            finished |= seen(&e);
            let _ = tx.send(e);
        }
        if !finished {
            interrupt(&server, &session);
            retire();
        }
    });
    TurnHandle {
        child: turn.child,
        events: rx,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_comes_from_the_listening_line_only() {
        assert_eq!(
            listening("server listening on http://127.0.0.1:4096").as_deref(),
            Some("http://127.0.0.1:4096")
        );
        assert_eq!(listening("server password abc"), None);
        assert_eq!(listening("see http://example.org"), None);
    }

    #[test]
    fn every_server_gets_its_own_password() {
        let (a, b) = (password(), password());
        assert_ne!(a, b);
        assert!(a.len() >= 32);
    }
}
