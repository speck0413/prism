//! Detached sessions: the holder (`session serve`), and the commands that start, list, attach to
//! and stop it. All traffic goes through the files described in `harness_core::detached`.

use crate::commands::{render_event, summary, workspace};
use anyhow::{bail, Context, Result};
use harness_core::backend;
use harness_core::detached::{self, EventLog, Paths, State, Status, Tail};
use harness_core::setup::{Overrides, Setup};
use harness_core::stream::Event;
use harness_core::workspace::Workspace;
use harness_core::{context, session};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(50);

#[cfg(unix)]
fn which(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// POSIX single-quote a word for a shell command line (the tmux launch line only).
#[cfg(unix)]
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Start `exe args..` detached from this process and its terminal, output appended to `log`.
/// On Unix, with a `tmux_name` and tmux on PATH (and `HARNESS_NO_TMUX` unset) it runs in that tmux
/// session; otherwise `setsid nohup`. On Windows it is a detached process group, never tmux.
pub fn spawn_detached(
    exe: &Path,
    args: &[OsString],
    cwd: &Path,
    log: &Path,
    tmux_name: Option<&str>,
) -> Result<()> {
    #[cfg(unix)]
    {
        let no_tmux = std::env::var_os("HARNESS_NO_TMUX").is_some_and(|v| !v.is_empty());
        if let (Some(name), Some(tmux), false) = (tmux_name, which("tmux"), no_tmux) {
            if spawn_tmux(&tmux, name, exe, args, cwd, log) {
                return Ok(());
            }
        }
    }
    #[cfg(not(unix))]
    let _ = tmux_name;
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)?;
    let mut cmd = detached_command(exe, args);
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out);
    cmd.spawn().context("starting the detached process")?;
    Ok(())
}

#[cfg(unix)]
fn detached_command(exe: &Path, args: &[OsString]) -> Command {
    let mut parts: Vec<OsString> = Vec::new();
    if which("nohup").is_some() {
        parts.push("nohup".into());
    }
    parts.push(exe.into());
    parts.extend(args.iter().cloned());
    let mut cmd;
    if which("setsid").is_some() {
        cmd = Command::new("setsid");
        cmd.args(&parts);
    } else {
        use std::os::unix::process::CommandExt;
        cmd = Command::new(&parts[0]);
        cmd.args(&parts[1..]).process_group(0);
    }
    cmd
}

#[cfg(windows)]
fn detached_command(exe: &Path, args: &[OsString]) -> Command {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    cmd
}

#[cfg(unix)]
/// The tmux server has its own environment, so the holder gets this process's whole environment
/// (as the other holder does) through a private file that the command sources and deletes. Values
/// never appear on a command line, where `ps` would show them.
fn spawn_tmux(
    tmux: &Path,
    name: &str,
    exe: &Path,
    args: &[OsString],
    cwd: &Path,
    log: &Path,
) -> bool {
    let env_file = log.with_extension("env");
    if write_env_file(&env_file).is_err() {
        let _ = std::fs::remove_file(&env_file);
        return false;
    }
    let file = shell_quote(&env_file.to_string_lossy());
    let mut line = format!(
        ". {file}; rm -f {file}; exec {}",
        shell_quote(&exe.to_string_lossy())
    );
    for a in args {
        line.push_str(&format!(" {}", shell_quote(&a.to_string_lossy())));
    }
    line.push_str(&format!(" >> {} 2>&1", shell_quote(&log.to_string_lossy())));
    let started = Command::new(tmux)
        .args(["new-session", "-d", "-s", name, "-c"])
        .arg(cwd)
        .arg(line)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !started {
        let _ = std::fs::remove_file(&env_file);
    }
    started
}

#[cfg(unix)]
/// Write `export NAME='value'` for every variable of this process to `path`, readable by the
/// owner only.
fn write_env_file(path: &Path) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    for (k, v) in std::env::vars() {
        let valid = !k.is_empty()
            && !k.starts_with(|c: char| c.is_ascii_digit())
            && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if valid {
            writeln!(f, "export {k}={}", shell_quote(&v))?;
        }
    }
    Ok(())
}

/// Start a detached holder and wait until it has written its state. Returns the session id.
pub fn start(model: Option<&str>, task: Option<u32>) -> Result<String> {
    start_in(&workspace()?, model, task)
}

/// [`start`] in a given workspace.
pub fn start_in(ws: &Workspace, model: Option<&str>, task: Option<u32>) -> Result<String> {
    let (id, paths) = detached::create(ws)?;
    let mut args: Vec<OsString> = vec!["session".into(), "serve".into(), id.clone().into()];
    if let Some(m) = model {
        args.push("--model".into());
        args.push(m.into());
    }
    if let Some(t) = task {
        args.push("--task".into());
        args.push(t.to_string().into());
    }
    spawn_detached(
        &std::env::current_exe()?,
        &args,
        &ws.root,
        &paths.log(),
        Some(&format!("harness-{id}")),
    )?;
    let end = Instant::now() + Duration::from_secs(15);
    while paths.read_state().is_none() {
        if Instant::now() > end {
            bail!(
                "the session holder did not start; see {}",
                paths.log().display()
            );
        }
        std::thread::sleep(TICK);
    }
    Ok(id)
}

fn persist(paths: &Paths, state: &Mutex<State>) {
    if let Ok(s) = state.lock() {
        let _ = paths.write_state(&s);
    }
}

fn touch(state: &Mutex<State>, f: impl FnOnce(&mut State)) {
    if let Ok(mut s) = state.lock() {
        f(&mut s);
        s.updated = detached::now();
    }
}

/// The holder: owns one live backend session and serves it through the session files.
pub fn serve(id: &str, model: Option<String>, task: Option<u32>) -> Result<()> {
    let ws = workspace()?;
    let paths = Paths::existing(&ws, id)?;
    let log = Arc::new(Mutex::new(EventLog::open(&paths)));
    let mut initial = State::new(id, model.as_deref().unwrap_or(""));
    initial.task = task;
    let state = Arc::new(Mutex::new(initial));
    persist(&paths, &state);
    match open_session(&ws, model.as_deref()) {
        Ok((control, events, model_name)) => {
            touch(&state, |s| s.model = model_name);
            persist(&paths, &state);
            hold(
                &paths,
                &log,
                &state,
                detached::settings(&ws).heartbeat_secs,
                control,
                events,
            )
        }
        Err(e) => {
            let _ = log.lock().unwrap().append(&Event::Error {
                message: format!("{e:#}"),
            });
            touch(&state, |s| s.status = Status::Error);
            persist(&paths, &state);
            Ok(())
        }
    }
}

fn open_session(
    ws: &Workspace,
    model: Option<&str>,
) -> Result<(session::SessionControl, mpsc::Receiver<Event>, String)> {
    context::expose_binary_on_path()?;
    let setup = Setup::load(ws)?;
    let backend = setup.backend(None)?;
    let req = setup.session(
        ws,
        Overrides {
            model,
            ..Overrides::default()
        },
    );
    backend::preflight(backend.as_ref(), &req.spec)?;
    let name = req.spec.model.clone();
    let (control, events) = session::start(&backend, &req)?.into_parts();
    Ok((control, events, name))
}

fn hold(
    paths: &Paths,
    log: &Arc<Mutex<EventLog>>,
    state: &Arc<Mutex<State>>,
    heartbeat_secs: u64,
    control: session::SessionControl,
    events: mpsc::Receiver<Event>,
) -> Result<()> {
    touch(state, |s| s.status = Status::Idle);
    persist(paths, state);
    let ended = Arc::new(AtomicBool::new(false));
    {
        let (paths, log, state, ended, control) = (
            paths.clone(),
            log.clone(),
            state.clone(),
            ended.clone(),
            control.clone(),
        );
        std::thread::spawn(move || {
            for event in events {
                let seq = log.lock().unwrap().append(&event).unwrap_or(0);
                touch(&state, |s| match &event {
                    Event::Init { session_id, .. } => s.session_id = session_id.clone(),
                    Event::Done(d) => {
                        s.session_id = d.session_id.clone();
                        if !control.is_busy() {
                            s.status = Status::Idle;
                        }
                    }
                    Event::Error { .. } if seq == 1 => s.status = Status::Error,
                    _ => {}
                });
                persist(&paths, &state);
            }
            touch(&state, |s| {
                if s.status != Status::Error {
                    s.status = Status::Stopped;
                }
            });
            persist(&paths, &state);
            ended.store(true, Ordering::SeqCst);
        });
    }
    let (mut inbox, mut ctl) = (Tail::new(), Tail::new());
    let mut stopping = false;
    let mut beat = Instant::now();
    let mut counted = Instant::now();
    while !ended.load(Ordering::SeqCst) {
        if !stopping {
            for line in inbox.read(&paths.inbox()) {
                let text = detached::inbox_text(&line);
                if text.trim().is_empty() {
                    continue;
                }
                touch(state, |s| s.status = Status::Working);
                persist(paths, state);
                // Everyone attached sees what was sent, by whom ever it came.
                let _ = log.lock().unwrap().append(&Event::User {
                    text: text.clone(),
                    cid: detached::inbox_cid(&line),
                });
                let _ = control.send(&text);
            }
        }
        for line in ctl.read(&paths.control()) {
            match line.trim() {
                "interrupt" => control.interrupt(),
                "stop" if !stopping => {
                    stopping = true;
                    control.close();
                }
                _ => {}
            }
        }
        if counted.elapsed() >= Duration::from_secs(1) {
            counted = Instant::now();
            let viewers = paths.count_viewers();
            if state.lock().is_ok_and(|s| s.viewers != viewers) {
                touch(state, |s| s.viewers = viewers);
                persist(paths, state);
            }
        }
        if beat.elapsed() >= Duration::from_secs(heartbeat_secs) {
            beat = Instant::now();
            touch(state, |s| s.heartbeat = detached::now());
            persist(paths, state);
        }
        std::thread::sleep(TICK);
    }
    Ok(())
}

/// One session as `list` and the rpc `sessions` method show it.
pub type Row = harness_core::api::SessionRow;

pub fn rows(ws: &Workspace) -> Vec<Row> {
    harness_core::api::session_rows(ws)
}

/// One line per session: id, status, live|stale, heartbeat age in seconds, start time.
pub fn list() -> Result<()> {
    for r in rows(&workspace()?) {
        println!(
            "{}\t{}\t{}\t{}s\t{}",
            r.id,
            r.status,
            if r.stale { "stale" } else { "live" },
            r.heartbeat_age,
            r.started
        );
    }
    Ok(())
}

/// Ask the session to stop and wait for it; a stale holder is simply marked stopped.
pub fn stop(id: &str) -> Result<()> {
    println!("{}", stop_in(&workspace()?, id)?);
    Ok(())
}

/// [`stop`] in a given workspace; returns what happened as one line.
pub fn stop_in(ws: &Workspace, id: &str) -> Result<String> {
    let paths = Paths::existing(ws, id)?;
    let Some(mut st) = paths.read_state() else {
        bail!("session {id} has no state.json");
    };
    if st.status.is_over() {
        return Ok(format!("session {id} is already {}", st.status.name()));
    }
    if st.is_stale(&detached::settings(ws)) {
        st.status = Status::Stopped;
        st.updated = detached::now();
        paths.write_state(&st)?;
        return Ok(format!(
            "session {id} had no heartbeat (holder gone); marked stopped"
        ));
    }
    paths.command("stop")?;
    let end = Instant::now() + Duration::from_secs(30);
    while Instant::now() < end {
        if paths.read_state().is_some_and(|s| s.status.is_over()) {
            return Ok(format!("session {id} stopped"));
        }
        std::thread::sleep(TICK);
    }
    Ok(format!(
        "stop requested for session {id}; it is finishing its work"
    ))
}

/// What the user typed while attached.
enum In {
    Line(String),
    Eof,
}

/// Print events after `from`, then follow. Stdin lines go to the inbox; `/interrupt` and `/stop`
/// go to the control file; `/detach` or end of input leaves the session running. With `json` the
/// stored `{"seq","event"}` lines are printed as they are, ending with `{"end":"<why>"}`.
pub fn attach(id: &str, from: u64, json: bool) -> Result<()> {
    let ws = workspace()?;
    let paths = Paths::existing(&ws, id)?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if tx.send(In::Line(line)).is_err() {
                return;
            }
        }
        let _ = tx.send(In::Eof);
    });
    let mut out = std::io::stdout().lock();
    let mut emit =
        |text: &str| -> bool { writeln!(out, "{text}").and_then(|()| out.flush()).is_ok() };
    let mut tail = Tail::new();
    let end;
    'follow: loop {
        let over = paths.read_state().is_some_and(|s| s.status.is_over());
        let lines = tail.read(&paths.events());
        let quiet = lines.is_empty();
        for line in lines {
            let Some((seq, event)) = detached::parse_event_line(&line) else {
                continue;
            };
            if seq <= from {
                continue;
            }
            let shown = if json {
                Some(line)
            } else {
                match &event {
                    Event::Done(d) => Some(summary(d)),
                    Event::Error { message } => Some(format!("error: {message}")),
                    other => render_event(other),
                }
            };
            if let Some(text) = shown {
                if !emit(&text) {
                    return Ok(());
                }
            }
        }
        while let Ok(input) = rx.try_recv() {
            match input {
                In::Eof => {
                    end = "detached";
                    break 'follow;
                }
                In::Line(l) => match l.trim() {
                    "/detach" => {
                        end = "detached";
                        break 'follow;
                    }
                    "/interrupt" => paths.command("interrupt")?,
                    "/stop" => paths.command("stop")?,
                    "" => {}
                    text => paths.send(text)?,
                },
            }
        }
        if over && quiet {
            end = "stopped";
            break;
        }
        std::thread::sleep(TICK);
    }
    let _ = if json {
        emit(&serde_json::json!({ "end": end }).to_string())
    } else {
        emit(&format!("[{end}]"))
    };
    Ok(())
}

/// `harness detach -- ARGS`: run this binary with ARGS detached, logging to
/// `.harness/runs/remote-<ts>.log`; print the log path.
pub fn detach_run(args: &[String]) -> Result<()> {
    let ws = workspace()?;
    println!(
        "{}",
        detach_in(&ws, &std::env::current_dir()?, args)?.display()
    );
    Ok(())
}

/// [`detach_run`] in a given workspace and directory; returns the log path.
pub fn detach_in(ws: &Workspace, cwd: &Path, args: &[String]) -> Result<PathBuf> {
    std::fs::create_dir_all(ws.runs_dir())?;
    let ts = detached::now();
    let mut log = ws.runs_dir().join(format!("remote-{ts}.log"));
    let mut n = 1;
    while log.exists() {
        log = ws.runs_dir().join(format!("remote-{ts}-{n}.log"));
        n += 1;
    }
    std::fs::write(&log, "")?;
    let mut wrapped: Vec<OsString> =
        vec!["detach-exec".into(), exit_file(&log).into(), "--".into()];
    wrapped.extend(args.iter().map(OsString::from));
    spawn_detached(&std::env::current_exe()?, &wrapped, cwd, &log, None)?;
    Ok(log)
}

/// The file next to a run log that holds the run's exit code once it has finished.
pub fn exit_file(log: &Path) -> PathBuf {
    log.with_extension("exit")
}

/// `detach-exec FILE -- ARGS`: run this binary with ARGS (output goes where ours does) and write
/// its exit code to FILE atomically when it ends. That file is the end marker `remote logs
/// --follow` waits for.
pub fn detach_exec(file: &str, args: &[String]) -> Result<()> {
    let code = Command::new(std::env::current_exe()?)
        .args(args)
        .status()
        .map_or(127, |s| s.code().unwrap_or(137));
    let tmp = format!("{file}.tmp");
    std::fs::write(&tmp, format!("{code}\n"))?;
    std::fs::rename(&tmp, file)?;
    std::process::exit(code);
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn tmux_holder_gets_the_whole_environment_through_a_private_file_not_the_command_line() {
        let dir = tempfile::tempdir().unwrap();
        let record = dir.path().join("tmux-args");
        let fake = dir.path().join("tmux");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n",
                record.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("ZZ_TMUX_TEST_SECRET", "hun'ter2");
        let log = dir.path().join("run.log");
        let ok = spawn_tmux(
            &fake,
            "n",
            Path::new("/bin/harness"),
            &["session".into(), "serve".into()],
            dir.path(),
            &log,
        );
        assert!(ok);
        let args = std::fs::read_to_string(&record).unwrap();
        assert!(
            !args.contains("hun"),
            "a value reached the command line: {args}"
        );
        let env_file = log.with_extension("env");
        let text = std::fs::read_to_string(&env_file).unwrap();
        assert!(
            text.contains("export ZZ_TMUX_TEST_SECRET='hun'\\''ter2'"),
            "{text}"
        );
        let mode = std::fs::metadata(&env_file).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "the env file must be private: {mode:o}");
        assert!(
            args.contains(&format!("rm -f '{}'", env_file.display())),
            "{args}"
        );
    }
}
