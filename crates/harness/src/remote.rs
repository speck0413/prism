//! Remote development over SSH. Uses only the system OpenSSH client (`ssh`, `scp`), spawned
//! without a shell, with `BatchMode=yes` so a host that wants a password fails instead of hanging.
//! Host names, keys and options come from the user's `~/.ssh/config`; nothing is ever copied except
//! the harness binary, and only on `remote install`.

use crate::sessions::shell_quote as q;
use anyhow::{anyhow, bail, Context, Result};
use harness_core::detached::parse_event_line;
use harness_core::stream::Event;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

const LOST: &str = "connection lost; the remote session keeps running.";

#[derive(Debug, PartialEq)]
struct Target {
    host: String,
    path: String,
}

/// A host as accepted by ssh, but never something that could be read as an option.
fn parse_host(host: &str) -> Result<String> {
    if host.is_empty()
        || host.starts_with('-')
        || host.chars().any(|c| c.is_whitespace() || c == ':')
    {
        bail!("invalid host {host:?}; use a name from ~/.ssh/config or [user@]host");
    }
    Ok(host.to_string())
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
    harness_core::registry::record_remote(&t.host, &t.path);
    Ok(t)
}

/// Asks a remote host for the dashboard over the same ssh as the other remote commands
/// (`harness session list` in the workspace). A future `status` rpc replaces the body with one
/// call that returns `RemoteStatus::Summary`.
pub struct SshProbe;

impl harness_core::dashboard::RemoteProbe for SshProbe {
    fn status(
        &self,
        host: &str,
        path: &str,
    ) -> Result<harness_core::dashboard::RemoteStatus, harness_core::dashboard::RemoteError> {
        use harness_core::dashboard::{RemoteError, RemoteSession, RemoteStatus};
        let t = Target {
            host: parse_host(host).map_err(|e| RemoteError::Unsupported(e.to_string()))?,
            path: path.to_string(),
        };
        match list_rows(&t) {
            Ok((_, rows)) => Ok(RemoteStatus::Sessions(
                rows.into_iter()
                    .map(|r| RemoteSession {
                        id: r.id,
                        status: r.status,
                        stale: r.stale,
                    })
                    .collect(),
            )),
            Err(e) => {
                let msg = clean(&format!("{e:#}"));
                let first = msg.lines().next().unwrap_or("").to_string();
                if msg.contains("is not installed on") {
                    Err(RemoteError::Unsupported(first))
                } else {
                    Err(RemoteError::ConnectionLost(first))
                }
            }
        }
    }
}

impl Target {
    fn show(&self) -> String {
        format!("{}:{}", self.host, self.path)
    }
}

/// `cd` argument for a remote path; `~` and `~/x` expand to the remote home.
fn cd_arg(path: &str) -> String {
    match path {
        "~" => "\"$HOME\"".to_string(),
        p => match p.strip_prefix("~/") {
            Some(rest) => format!("\"$HOME\"/{}", q(rest)),
            None => q(p),
        },
    }
}

/// Remote shell text that runs the remote harness (on PATH, else `~/.local/bin/harness`) with
/// `args`, after `cd path`. Exits 127 with `harness-not-found` on stderr when there is none.
fn harness_script(path: Option<&str>, args: &[&str]) -> String {
    let mut s = String::from(
        "H=$(command -v harness 2>/dev/null); [ -n \"$H\" ] || H=\"$HOME/.local/bin/harness\"; \
         [ -x \"$H\" ] || { echo harness-not-found >&2; exit 127; }; ",
    );
    if let Some(p) = path {
        s.push_str(&format!("cd {} || exit 126; ", cd_arg(p)));
    }
    s.push_str("exec \"$H\"");
    for a in args {
        s.push(' ');
        s.push_str(&q(a));
    }
    s
}

fn ssh(host: &str, tty: bool, script: &str) -> Command {
    let bin = std::env::var_os("HARNESS_SSH_BIN").unwrap_or_else(|| "ssh".into());
    let mut c = Command::new(bin);
    c.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=15"]);
    if tty {
        c.args([
            "-tt",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
        ]);
    }
    c.arg(host).arg(script);
    c
}

fn spawn_error(e: &std::io::Error) -> anyhow::Error {
    anyhow!("cannot run the system `ssh` client ({e}); install OpenSSH (built into Windows 10+, `openssh-client` on Linux)")
}

/// Turn a failed ssh run into a message that says what to do.
fn explain(host: &str, code: Option<i32>, stderr: &str) -> anyhow::Error {
    let err = stderr.trim();
    if code == Some(127) && err.contains("harness-not-found") {
        return anyhow!(
            "harness is not installed on {host}. Install this build with: harness remote install {host}"
        );
    }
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

fn capture(host: &str, script: &str) -> Result<Output> {
    ssh(host, false, script)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| spawn_error(&e))
}

/// Run `script` and return its stdout, or the explained failure.
fn run_script(host: &str, script: &str) -> Result<String> {
    let out = capture(host, script)?;
    if !out.status.success() {
        return Err(explain(
            host,
            out.status.code(),
            &String::from_utf8_lossy(&out.stderr),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn run_harness(t: &Target, args: &[&str]) -> Result<String> {
    run_script(&t.host, &harness_script(Some(&t.path), args))
}

// ---- check and install ----

/// Remote script for `check`. When harness is found, claude is resolved by the backend's own rules
/// (`harness which-claude`, run in the workspace when a path was given).
fn check_script(path: Option<&str>) -> String {
    let which = match path {
        Some(p) => format!("cd {} 2>/dev/null && ", cd_arg(p)),
        None => String::new(),
    };
    format!(
        r#"H=$(command -v harness 2>/dev/null); [ -n "$H" ] || {{ [ -x "$HOME/.local/bin/harness" ] && H="$HOME/.local/bin/harness"; }}
if [ -n "$H" ]; then echo "harness_path=$H"; echo "harness_version=$("$H" --version 2>&1 | head -n 1)"; else echo harness_path=; fi
echo "platform=$(uname -sm)"
if [ -n "$H" ]; then
  w=$({which}"$H" which-claude 2>&1) && echo "$w" || echo "claude.error=$(echo "$w" | head -n 1)"
else
  C="${{HARNESS_CLAUDE_BIN:-claude}}"
  v=$("$C" --version 2>/dev/null) && {{ echo "claude.path=$C"; echo "claude.version=$(echo "$v" | head -n 1)"; }} || echo "claude.error=harness is not installed here, so claude could not be resolved"
fi
command -v tmux >/dev/null 2>&1 && echo tmux=yes || echo tmux=no
"#
    )
}

fn field<'a>(text: &'a str, key: &str) -> &'a str {
    text.lines()
        .find_map(|l| l.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
        .unwrap_or("")
        .trim()
}

pub fn check(target: &str) -> Result<()> {
    let (host, path) = match target.split_once(':') {
        Some(_) => {
            let t = open_target(target)?;
            (t.host, Some(t.path))
        }
        None => (parse_host(target)?, None),
    };
    let out = run_script(&host, &check_script(path.as_deref()))?;
    println!("host: {host}");
    match field(&out, "harness_path") {
        "" => println!("harness: not found (install with: harness remote install {host})"),
        p => println!("harness: {p} ({})", field(&out, "harness_version")),
    }
    println!("platform: {}", field(&out, "platform"));
    match (field(&out, "claude.version"), field(&out, "claude.path")) {
        ("", _) => {
            let why = field(&out, "claude.error");
            println!("claude: not found or not working: {why} (log in on {host} yourself; harness never copies credentials)");
        }
        (v, p) => println!("claude: {v} (path: {p})"),
    }
    println!("tmux: {}", field(&out, "tmux"));
    Ok(())
}

/// Whether `uname -sm` output names the platform this binary was built for.
fn platform_matches(uname: &str) -> bool {
    let mut it = uname.split_whitespace();
    let (os, arch) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
    let os_ok = matches!(
        (os, std::env::consts::OS),
        ("Linux", "linux") | ("Darwin", "macos")
    );
    let arch_ok = matches!(
        (arch, std::env::consts::ARCH),
        ("x86_64" | "amd64", "x86_64") | ("aarch64" | "arm64", "aarch64")
    );
    os_ok && arch_ok
}

pub fn install(host: &str, yes: bool) -> Result<()> {
    let host = parse_host(host)?;
    let uname = run_script(&host, "uname -sm")?.trim().to_string();
    if !platform_matches(&uname) {
        bail!(
            "{host} is {uname} but this harness is built for {} {}; harness never cross-compiles. Build or download a harness for {uname} and copy it to ~/.local/bin/harness on {host} yourself",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
    }
    let exe = std::env::current_exe()?;
    if !yes {
        println!(
            "Copy {} to {host}:~/.local/bin/harness? [y/N]",
            exe.display()
        );
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
            bail!("cancelled; nothing was copied");
        }
    }
    run_script(&host, "mkdir -p \"$HOME/.local/bin\"")?;
    let scp = std::env::var_os("HARNESS_SCP_BIN").unwrap_or_else(|| "scp".into());
    let out = Command::new(scp)
        .args(["-o", "BatchMode=yes", "-q", "--"])
        .arg(&exe)
        .arg(format!("{host}:.local/bin/harness.new"))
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
    run_script(
        &host,
        "chmod +x \"$HOME/.local/bin/harness.new\" && mv -f \"$HOME/.local/bin/harness.new\" \"$HOME/.local/bin/harness\"",
    )?;
    println!("installed harness to {host}:~/.local/bin/harness (harness finds it there even when it is not on PATH)");
    Ok(())
}

pub fn init(target: &str) -> Result<()> {
    let t = open_target(target)?;
    print!("{}", clean(&run_harness(&t, &["init"])?));
    Ok(())
}

// ---- sessions ----

#[derive(Debug, PartialEq)]
struct Row {
    id: String,
    status: String,
    stale: bool,
}

fn list_rows(t: &Target) -> Result<(String, Vec<Row>)> {
    let text = run_harness(t, &["session", "list"])?;
    let rows = text
        .lines()
        .filter_map(|l| {
            let mut c = l.split('\t');
            Some(Row {
                id: c.next()?.to_string(),
                status: c.next()?.to_string(),
                stale: c.next()? == "stale",
            })
        })
        .collect();
    Ok((text, rows))
}

/// The newest session that is still running (rows are newest first).
fn active(rows: &[Row]) -> Option<&Row> {
    rows.iter()
        .find(|r| !r.stale && r.status != "stopped" && r.status != "error")
}

pub fn sessions(target: &str) -> Result<()> {
    let t = open_target(target)?;
    let (text, _) = list_rows(&t)?;
    if text.trim().is_empty() {
        println!("no sessions in {}", t.show());
    } else {
        print!("{}", clean(&text));
    }
    Ok(())
}

/// Stop a session (default: the newest one that is not stopped) and show its final status.
pub fn stop(target: &str, id: Option<&str>) -> Result<()> {
    let t = open_target(target)?;
    let id = match id {
        Some(id) => id.to_string(),
        None => {
            let (_, rows) = list_rows(&t)?;
            match rows.iter().find(|r| r.status != "stopped") {
                Some(r) => r.id.clone(),
                None => bail!("no session to stop in {}", t.show()),
            }
        }
    };
    print!("{}", clean(&run_harness(&t, &["session", "stop", &id])?));
    let (_, rows) = list_rows(&t)?;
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
        "\nclaude may be missing or not logged in there: log in on that host yourself (run `claude` there); harness never copies credentials or logs in for you."
    } else {
        ""
    }
}

pub fn chat(target: &str, model: Option<&str>) -> Result<()> {
    let t = open_target(target)?;
    let (_, rows) = list_rows(&t)?;
    let id = if let Some(r) = active(&rows) {
        eprintln!("reusing session {}", r.id);
        r.id.clone()
    } else {
        let mut args = vec!["session", "start"];
        if let Some(m) = model {
            args.extend(["--model", m]);
        }
        let out = run_harness(&t, &args)?;
        out.lines()
            .last()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .ok_or_else(|| anyhow!("the remote harness did not print a session id"))?
    };
    follow(&t, &id)
}

pub fn attach(target: &str, id: Option<&str>) -> Result<()> {
    let t = open_target(target)?;
    let id = match id {
        Some(id) => id.to_string(),
        None => {
            let (_, rows) = list_rows(&t)?;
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
    follow(&t, &id)
}

/// Attach over `ssh -tt`, show events, and remember the last sequence number seen.
fn follow(t: &Target, id: &str) -> Result<()> {
    let from = seq::load(t, id);
    let script = harness_script(
        Some(&t.path),
        &[
            "session",
            "attach",
            id,
            "--from",
            &from.to_string(),
            "--json",
        ],
    );
    let mut child = ssh(&t.host, true, &script)
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| spawn_error(&e))?;
    let stderr = child.stderr.take().unwrap();
    let errors = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut BufReader::new(stderr), &mut s);
        s
    });
    let saver = seq::Saver::new(t, id, from);
    let (mut ended, mut any) = (false, false);
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let Ok(line) = line else { break };
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        any = true;
        if let Some((n, event)) = parse_event_line(line) {
            if let (1, Event::Error { message }) = (n, &event) {
                let _ = child.kill();
                let _ = child.wait();
                saver.finish();
                bail!(
                    "the remote session on {} failed to start: {}{}",
                    t.host,
                    clean(message),
                    login_hint(message)
                );
            }
            show(&event);
            saver.record(n);
        } else if serde_json::from_str::<serde_json::Value>(line)
            .ok()
            .is_some_and(|v| v.get("end").is_some())
        {
            ended = true;
        } else {
            println!("{}", clean(line));
        }
    }
    saver.finish();
    let status = child.wait()?;
    let stderr = errors.join().unwrap_or_default();
    if ended {
        return Ok(());
    }
    if !any && (stderr.contains("harness-not-found") || status.code() == Some(255)) {
        return Err(explain(&t.host, status.code(), &stderr));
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
    let mut full = vec!["detach", "--"];
    full.extend(args.iter().map(String::as_str));
    let out = run_harness(&t, &full)?;
    let log = out.trim();
    println!("log: {}:{log}", t.host);
    println!("follow it with: harness remote logs {} --follow", t.show());
    Ok(())
}

const EXIT_MARK: &str = "@@harness-exit@@ ";

pub fn logs(target: &str, follow: bool) -> Result<()> {
    let t = open_target(target)?;
    let find = format!(
        "cd {} || exit 126; f=$(ls -t .harness/runs/remote-*.log 2>/dev/null | head -n 1); \
         [ -n \"$f\" ] || {{ echo 'no remote run logs here; start one with: harness remote run' >&2; exit 1; }}; ",
        cd_arg(&t.path)
    );
    if !follow {
        let out = capture(&t.host, &format!("{find}exec tail -n +1 \"$f\""))?;
        std::io::stdout().write_all(clean(&String::from_utf8_lossy(&out.stdout)).as_bytes())?;
        std::io::stderr().write_all(clean(&String::from_utf8_lossy(&out.stderr)).as_bytes())?;
        if !out.status.success() {
            bail!("could not read the remote log ({})", out.status);
        }
        return Ok(());
    }
    // Print what is new by byte offset until the `.exit` file next to the log appears; the file is
    // looked for before the last read, so nothing written before it is missed.
    let script = format!(
        "{find}x=\"${{f%.log}}.exit\"; n=0; while :; do d=0; [ -e \"$x\" ] && d=1; \
         sz=$(wc -c < \"$f\" | tr -d ' '); \
         if [ \"$sz\" -gt \"$n\" ]; then tail -c +$((n+1)) \"$f\" | head -c $((sz-n)); n=$sz; fi; \
         [ $d = 1 ] && break; sleep 0.2; done; echo; echo \"{EXIT_MARK}$(cat \"$x\")\""
    );
    let mut child = ssh(&t.host, false, &script)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| spawn_error(&e))?;
    let mut code = None;
    let mut out = std::io::stdout();
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let Ok(line) = line else { break };
        if let Some(c) = line.strip_prefix(EXIT_MARK) {
            code = c.trim().parse::<i32>().ok();
        } else if writeln!(out, "{}", clean(&line))
            .and_then(|()| out.flush())
            .is_err()
        {
            break;
        }
    }
    let status = child.wait()?;
    match code {
        Some(c) => {
            println!("exit code: {c}");
            std::process::exit(c);
        }
        None => bail!("could not follow the remote log ({status})"),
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
        assert!(parse_target("box").is_err());
        assert!(parse_target("box:").is_err());
        assert!(parse_target("-oProxyCommand=x:/p").is_err());
    }

    #[test]
    fn quoting_survives_quotes_and_the_home_shortcut() {
        assert_eq!(q("a'b"), "'a'\\''b'");
        assert_eq!(cd_arg("~/my proj"), "\"$HOME\"/'my proj'");
        assert_eq!(cd_arg("~"), "\"$HOME\"");
        let s = harness_script(Some("/p q"), &["session", "attach", "x y"]);
        assert!(s.contains("cd '/p q'") && s.ends_with("exec \"$H\" 'session' 'attach' 'x y'"));
    }

    #[test]
    fn the_newest_running_session_is_chosen() {
        let row = |id: &str, status: &str, stale| Row {
            id: id.into(),
            status: status.into(),
            stale,
        };
        let rows = [
            row("c", "stopped", false),
            row("b", "idle", true),
            row("a", "working", false),
        ];
        assert_eq!(active(&rows).unwrap().id, "a");
    }

    #[test]
    fn platform_names_map_to_rust_consts() {
        let me = format!(
            "{} {}",
            if std::env::consts::OS == "macos" {
                "Darwin"
            } else {
                "Linux"
            },
            if std::env::consts::ARCH == "aarch64" {
                "arm64"
            } else {
                "x86_64"
            }
        );
        assert_eq!(platform_matches(&me), std::env::consts::OS != "windows");
        assert!(!platform_matches("Plan9 vax"));
    }
}
