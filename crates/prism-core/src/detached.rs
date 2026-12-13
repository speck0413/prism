//! Detached sessions: the file protocol between a session holder and anyone who talks to it.
//!
//! Everything lives under `.prism/runs/live/<id>/`:
//! - `inbox.jsonl`: one user message per line, appended by anyone (`{"text":".."}`, or a bare line);
//! - `events.jsonl`: every normalized event as `{"seq":N,"event":{..}}`, `seq` rising from 1;
//! - `state.json`: pid, session id, status, timestamps and a heartbeat;
//! - `control`: one command per line (`interrupt`, `stop`).
//!
//! Readers tail a file by byte offset ([`Tail`]); only complete lines are returned.

use crate::stream::Event;
use crate::workspace::{check_name, Workspace};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(test)]
thread_local! { static BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

mod cids;
pub use cids::PendingSend;

// A fixed-width little-endian value and a position-dependent checksum.
// Detect torn, zeroed or misplaced entries before trusting a cache hit or miss.
const WORD: u64 = 16;

fn checked_word(slot: u64, value: u64) -> [u8; 16] {
    let check = (!slot ^ value.rotate_left(23)).wrapping_mul(0x9e3779b97f4a7c15);
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&value.to_le_bytes());
    bytes[8..].copy_from_slice(&check.to_le_bytes());
    bytes
}

fn read_word(file: &mut fs::File, slot: u64) -> Result<u64> {
    file.seek(SeekFrom::Start(
        slot.checked_mul(WORD).context("invalid index slot")?,
    ))?;
    let mut buf = [0; 16];
    measured(file).read_exact(&mut buf)?;
    let value = u64::from_le_bytes(buf[..8].try_into()?);
    anyhow::ensure!(buf == checked_word(slot, value), "invalid index entry");
    Ok(value)
}

#[cfg(not(test))]
fn measured(file: &mut fs::File) -> impl Read + '_ {
    file
}

#[cfg(test)]
fn measured(file: &mut fs::File) -> impl Read + '_ {
    struct Counter<'a>(&'a mut fs::File);
    impl Read for Counter<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.0.read(buf)?;
            BYTES.set(BYTES.get() + n);
            Ok(n)
        }
    }
    Counter(file)
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Starting,
    Idle,
    Working,
    Stopped,
    Error,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Stopped => "stopped",
            Self::Error => "error",
        }
    }
    /// Stopped or failed: nothing more will happen.
    pub fn is_over(self) -> bool {
        matches!(self, Self::Stopped | Self::Error)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub id: String,
    pub pid: u32,
    /// Increases on handover. Zero identifies the original file protocol.
    #[serde(default)]
    pub generation: u64,
    pub session_id: String,
    pub status: Status,
    pub model: String,
    pub started: u64,
    pub updated: u64,
    pub heartbeat: u64,
    /// How many attached viewers (rpc `session.attach` streams) look at the session now.
    #[serde(default)]
    pub viewers: u32,
    /// The saved chat (topics index) this holder runs, when it was started for one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub chat: String,
    /// The program file this holder runs, as it was when the holder started (see [`binary_stamp`]).
    /// Empty: a holder of a Prism from before holders handed over to an updated program.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub build: String,
    /// Where that program file is.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub exe: String,
    /// The model the person chose for the chat, as Prism knows it (a `[models]` entry name or a
    /// setting; empty: Auto). `model` above is what the last turn ran on, which can be the
    /// backend's own id. `None`: a holder of a Prism from before this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    /// This holder reads choices from the inbox, including choices on individual messages.
    #[serde(default)]
    pub message_choices: bool,
}

impl State {
    pub fn new(id: &str, model: &str) -> Self {
        let t = now();
        Self {
            id: id.to_string(),
            pid: std::process::id(),
            generation: 0,
            session_id: String::new(),
            status: Status::Starting,
            model: model.to_string(),
            started: t,
            updated: t,
            heartbeat: t,
            viewers: 0,
            chat: String::new(),
            build: String::new(),
            exe: String::new(),
            pin: None,
            message_choices: false,
        }
    }
    pub fn same_owner(&self, other: &Self) -> bool {
        self.id == other.id && self.generation == other.generation && self.pid == other.pid
    }

    /// Even an older workspace must allow the full handover window.
    pub fn is_stale(&self, cfg: &crate::config::DetachedConfig) -> bool {
        !self.status.is_over() && now().saturating_sub(self.heartbeat) > cfg.stale_secs.max(20)
    }
    /// Not over, yet no holder runs it: its process is gone (a recorded pid that is no longer a
    /// running process), or its heartbeat ran out (a pid that was reused, or a holder that hangs).
    /// A message left for it would never run.
    pub fn is_gone(&self, cfg: &crate::config::DetachedConfig) -> bool {
        !self.status.is_over()
            && (self.is_stale(cfg) || (self.pid != 0 && !crate::runstate::pid_alive(self.pid)))
    }
}

/// The path of the program this process runs, as a file that can be looked at again later (on
/// Linux a replaced program shows as `path (deleted)`; the new file at `path` is what is meant).
pub fn running_exe() -> Option<PathBuf> {
    std::env::current_exe().ok().map(without_deleted)
}

/// `path` without the ` (deleted)` Linux appends to the program of a process whose file was
/// replaced.
fn without_deleted(p: PathBuf) -> PathBuf {
    match p.to_string_lossy().strip_suffix(" (deleted)") {
        Some(t) => PathBuf::from(t),
        None => p,
    }
}

/// What identifies the program file at `path` now: its size, change time and (on Unix) inode. A
/// program replaced by an update has another stamp, whether it was swapped by rename or copy.
pub fn binary_stamp(path: &Path) -> String {
    let Ok(m) = fs::metadata(path) else {
        return String::new();
    };
    let secs = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    #[cfg(unix)]
    let ino = std::os::unix::fs::MetadataExt::ino(&m);
    #[cfg(not(unix))]
    let ino = 0u64;
    format!("{ino}:{}:{secs}", m.len())
}

/// Whether the program file this holder started from has been replaced since (`state` is the
/// holder's own state): nothing is replaced when the file cannot be told.
pub fn binary_replaced(state: &State) -> bool {
    if state.build.is_empty() || state.exe.is_empty() {
        return false;
    }
    let now = binary_stamp(Path::new(&state.exe));
    !now.is_empty() && now != state.build
}

/// The workspace's `[detached]` settings (defaults when the config cannot be read).
pub fn settings(ws: &Workspace) -> crate::config::DetachedConfig {
    crate::config::Config::load(ws)
        .map(|c| c.detached)
        .unwrap_or_default()
}

/// `.prism/runs/live`.
pub fn live_root(ws: &Workspace) -> PathBuf {
    ws.runs_dir().join("live")
}

/// The files of one session.
#[derive(Debug, Clone)]
pub struct Paths {
    pub dir: PathBuf,
}

/// Serializes publication with the final liveness check and inbox append.
pub struct StateLock<'a> {
    paths: &'a Paths,
    _lock: ScopedLock,
}

/// Explicit unlock also releases copies held by children between fork and exec.
pub(crate) struct ScopedLock(pub fs::File);

impl Drop for ScopedLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl StateLock<'_> {
    pub fn write(&self, s: &State) -> Result<()> {
        let tmp = self.paths.dir.join("state.json.tmp");
        fs::write(&tmp, serde_json::to_string(s)?)
            .with_context(|| format!("writing {}", tmp.display()))?;
        fs::rename(&tmp, self.paths.state())
            .with_context(|| format!("replacing {}", self.paths.state().display()))?;
        Ok(())
    }
}

impl Paths {
    pub fn new(ws: &Workspace, id: &str) -> Result<Self> {
        check_name(id)?;
        Ok(Self {
            dir: live_root(ws).join(id),
        })
    }
    pub fn inbox(&self) -> PathBuf {
        self.dir.join("inbox.jsonl")
    }
    pub fn events(&self) -> PathBuf {
        self.dir.join("events.jsonl")
    }
    pub fn state(&self) -> PathBuf {
        self.dir.join("state.json")
    }
    pub fn control(&self) -> PathBuf {
        self.dir.join("control")
    }
    pub fn log(&self) -> PathBuf {
        self.dir.join("holder.log")
    }
    /// One file per attached viewer, touched while it looks (see [`Paths::watch`]).
    pub fn viewers(&self) -> PathBuf {
        self.dir.join("viewers")
    }
    /// Held while another program takes the session over (one takeover at a time).
    pub fn takeover_lock(&self) -> PathBuf {
        self.dir.join("takeover.lock")
    }
    pub fn exists(&self) -> bool {
        self.dir.is_dir()
    }

    /// Like [`Paths::new`] but the session must exist.
    pub fn existing(ws: &Workspace, id: &str) -> Result<Self> {
        let p = Self::new(ws, id)?;
        if !p.exists() {
            bail!("no session {id} in {}", live_root(ws).display());
        }
        Ok(p)
    }

    pub fn read_state(&self) -> Option<State> {
        self.load_state().ok()
    }

    /// For decisions about ownership, never collapse a failed read into absence.
    pub fn load_state(&self) -> Result<State> {
        let path = self.state();
        let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn try_state(&self) -> Result<Option<StateLock<'_>>> {
        let path = self.dir.join("state.lock");
        let file = lock_file(&path).with_context(|| format!("opening {}", path.display()))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(StateLock {
                paths: self,
                _lock: ScopedLock(file),
            })),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e.into()),
        }
    }

    pub fn lock_state(&self) -> Result<StateLock<'_>> {
        let file = lock(
            &self.dir.join("state.lock"),
            std::time::Duration::from_secs(2),
        )?
        .context("session state is busy")?;
        Ok(StateLock {
            paths: self,
            _lock: ScopedLock(file),
        })
    }

    /// Write the state atomically (temp file, then rename).
    pub fn write_state(&self, s: &State) -> Result<()> {
        self.lock_state()?.write(s)
    }

    /// Append one user message to the inbox.
    pub fn send(&self, text: &str) -> Result<()> {
        self.send_as(text, None)
    }

    /// [`send_as`](Self::send_as) with routing options for the holder.
    pub fn send_routed(
        &self,
        text: &str,
        cid: Option<&str>,
        opts: &crate::modes::SendOpts,
        choice: Option<(&str, Option<&str>)>,
    ) -> Result<()> {
        self.prepare_send(text, cid, opts)?.append(choice)
    }

    /// Append a user message with the sender's own id (`cid`). A message whose `cid` is already
    /// in the inbox is not added again, so a client may safely resend after a dropped connection.
    pub fn send_as(&self, text: &str, cid: Option<&str>) -> Result<()> {
        self.send_routed(text, cid, &Default::default(), None)
    }

    /// The chat's model and effort from the next message on, queued in the inbox with the
    /// messages, so it applies in the order it was sent: after the messages sent before it,
    /// before the ones sent after it. (Its text is empty, so a holder that does not know the line
    /// passes it by.)
    pub fn set_model(&self, model: &str, effort: Option<&str>) -> Result<()> {
        let line =
            serde_json::json!({ "text": "", "set_model": { "model": model, "effort": effort } });
        append_line(&self.inbox(), &line.to_string())
    }

    /// Register as a viewer of this session until the guard drops. The file is touched by
    /// [`ViewerGuard::beat`]; the holder counts files touched within [`VIEWER_FRESH`].
    pub fn watch(&self) -> ViewerGuard {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = self.viewers();
        let _ = fs::create_dir_all(&dir);
        let file = dir.join(format!(
            "{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        let _ = fs::write(&file, b"");
        ViewerGuard { file }
    }

    /// Viewers whose file was touched recently; older files are removed (a client that was
    /// killed never cleans up after itself).
    pub fn count_viewers(&self) -> u32 {
        let mut n = 0;
        for e in fs::read_dir(self.viewers()).into_iter().flatten().flatten() {
            let age = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok());
            if age.is_some_and(|a| a <= VIEWER_FRESH) {
                n += 1;
            } else {
                let _ = fs::remove_file(e.path());
            }
        }
        n
    }

    /// Append a control command (`interrupt`, `stop`).
    pub fn command(&self, cmd: &str) -> Result<()> {
        append_line(&self.control(), cmd)
    }
}

/// How long a viewer file counts after its last touch.
pub const VIEWER_FRESH: std::time::Duration = std::time::Duration::from_secs(6);

/// A registered viewer of a session; the file is removed when it drops.
pub struct ViewerGuard {
    file: PathBuf,
}

impl ViewerGuard {
    /// Say the viewer is still there.
    pub fn beat(&self) {
        let _ = fs::write(&self.file, b"");
    }
}

impl Drop for ViewerGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.file);
    }
}

fn lock_file(path: &Path) -> std::io::Result<fs::File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
}

/// Hold the exclusive lock of `path` (made when missing) until the returned file is dropped, or
/// its process ends however it ends. Waits at most `wait` for another holder of it; `None`: it
/// was not free in time.
pub fn lock(path: &Path, wait: std::time::Duration) -> Result<Option<fs::File>> {
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let f = lock_file(path)?;
    // A concurrent fork can keep even a dropped lock alive until exec.
    // Give zero-wait probes a short grace period, never a blocking lock.
    let wait = if wait.is_zero() {
        std::time::Duration::from_millis(80)
    } else {
        wait
    };
    let end = std::time::Instant::now() + wait;
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(Some(f)),
            Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() < end => {
                std::thread::sleep(
                    end.saturating_duration_since(std::time::Instant::now())
                        .min(std::time::Duration::from_millis(10)),
                )
            }
            Err(fs::TryLockError::WouldBlock) => return Ok(None),
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

/// The lock that is held while a holder is started for the saved chat `chat`, so two devices
/// opening it at once get one holder.
pub fn chat_lock(ws: &Workspace, chat: &str) -> PathBuf {
    crate::topics::chats_dir(ws).join(chat).join("holder.lock")
}

/// Create a new session directory with a fresh id.
pub fn create(ws: &Workspace) -> Result<(String, Paths)> {
    fs::create_dir_all(live_root(ws))?;
    let mut n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    loop {
        let id = format!("s{n}");
        let p = Paths::new(ws, &id)?;
        match fs::create_dir(&p.dir) {
            Ok(()) => return Ok((id, p)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e).context("creating the session directory"),
        }
    }
}

/// Append `line` plus a newline in one write, so concurrent appenders do not interleave.
pub fn append_line(path: &Path, line: &str) -> Result<()> {
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(format!("{}\n", line.trim_end_matches('\n')).as_bytes())?;
    Ok(())
}

/// Tail a line file by byte offset. Only complete lines are returned.
#[derive(Debug, Default)]
pub struct Tail {
    offset: u64,
}

impl Tail {
    pub fn new() -> Self {
        Self::default()
    }

    /// A tail that starts at the end of `path` as it is now (only later lines are returned).
    pub fn from_end(path: &Path) -> Self {
        let offset = fs::read(path).map_or(0, |b| {
            b.iter()
                .rposition(|c| *c == b'\n')
                .map_or(0, |i| i as u64 + 1)
        });
        Self { offset }
    }

    /// A tail that starts at byte `offset` (a holder taking over from another).
    pub fn at(offset: u64) -> Self {
        Self { offset }
    }

    /// Where the next read starts.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// New complete lines since the last call (none when the file does not exist yet).
    pub fn read(&mut self, path: &Path) -> Vec<String> {
        let Ok(mut f) = fs::File::open(path) else {
            return Vec::new();
        };
        let Ok(len) = f.metadata().map(|m| m.len()) else {
            return Vec::new();
        };
        if len <= self.offset || f.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let mut buf = Vec::new();
        if f.read_to_end(&mut buf).is_err() {
            return Vec::new();
        }
        let Some(end) = buf.iter().rposition(|b| *b == b'\n') else {
            return Vec::new();
        };
        self.offset += end as u64 + 1;
        String::from_utf8_lossy(&buf[..end])
            .split('\n')
            .map(|l| l.trim_end_matches('\r').to_string())
            .filter(|l| !l.is_empty())
            .collect()
    }
}

/// The text of one inbox line: `{"text":".."}` or a bare line.
pub fn inbox_text(line: &str) -> String {
    serde_json::from_str::<serde_json::Value>(line)
        .ok()
        .and_then(|v| v.get("text").and_then(|t| t.as_str().map(String::from)))
        .unwrap_or_else(|| line.to_string())
}

/// The routing options of an inbox line (none for a bare or plain one).
pub fn inbox_opts(line: &str) -> crate::modes::SendOpts {
    serde_json::from_str(line).unwrap_or_default()
}

/// The model command (`model {"model": .., "effort": ..}`) of an inbox line written by
/// [`Paths::set_model`].
pub fn inbox_model(line: &str) -> Option<String> {
    let v = serde_json::from_str::<serde_json::Value>(line).ok()?;
    let m = v.get("set_model")?;
    Some(format!("model {m}"))
}

/// The sender's id of an inbox line, when it has one.
pub fn inbox_cid(line: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(line)
        .ok()?
        .get("cid")?
        .as_str()
        .map(String::from)
}

/// Appends events with rising sequence numbers (continuing after any already in the file).
pub struct EventLog {
    path: PathBuf,
    seq: u64,
}

impl EventLog {
    pub fn open(paths: &Paths) -> Self {
        let seq = fs::read_to_string(paths.events()).map_or(0, |t| t.lines().count() as u64);
        Self {
            path: paths.events(),
            seq,
        }
    }

    pub fn append(&mut self, event: &Event) -> Result<u64> {
        self.seq += 1;
        let line = serde_json::json!({ "seq": self.seq, "event": event });
        append_line(&self.path, &line.to_string())?;
        Ok(self.seq)
    }
}

/// One line of `events.jsonl`.
pub fn parse_event_line(line: &str) -> Option<(u64, Event)> {
    #[derive(Deserialize)]
    struct Rec {
        seq: u64,
        event: Event,
    }
    let r: Rec = serde_json::from_str(line).ok()?;
    Some((r.seq, r.event))
}

/// Every session of the workspace, newest first.
pub fn list(ws: &Workspace) -> Vec<State> {
    let mut out: Vec<State> = fs::read_dir(live_root(ws))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let id = e.file_name().to_string_lossy().into_owned();
            Paths::new(ws, &id).ok()?.read_state()
        })
        .collect();
    out.sort_by(|a, b| b.started.cmp(&a.started).then(b.id.cmp(&a.id)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_can_be_checked_after_the_writer_drops_even_during_fork() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths {
            dir: d.path().to_owned(),
        };
        let lock = paths.lock_state().unwrap();
        let _child = lock._lock.0.try_clone().unwrap();
        assert!(paths.try_state().unwrap().is_none());
        drop(lock);
        assert!(paths.try_state().unwrap().is_some());
    }

    #[test]
    fn zero_wait_allows_a_fork_to_exec_but_refuses_a_holder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("guard");
        let take = || lock(&path, std::time::Duration::ZERO).unwrap();
        let holder = take().unwrap();
        assert!(take().is_none());
        let inherited = holder.try_clone().unwrap();
        drop(holder);
        let child = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(5));
            drop(inherited);
        });
        assert!(take().is_some());
        child.join().unwrap();
    }

    #[test]
    fn a_replaced_program_is_named_by_its_path_again() {
        assert_eq!(
            without_deleted(PathBuf::from("/opt/prism/bin/prism (deleted)")),
            PathBuf::from("/opt/prism/bin/prism")
        );
        assert_eq!(
            without_deleted(PathBuf::from("/opt/prism/bin/prism")),
            PathBuf::from("/opt/prism/bin/prism")
        );
    }

    #[test]
    fn tail_returns_only_complete_lines_once() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f");
        let mut t = Tail::new();
        assert!(t.read(&p).is_empty());
        fs::write(&p, "a\nb").unwrap();
        assert_eq!(t.read(&p), ["a"]);
        append_line(&p, "").unwrap();
        assert_eq!(t.read(&p), ["b"]);
        assert!(t.read(&p).is_empty());
    }

    #[test]
    fn inbox_lines_are_json_or_bare() {
        assert_eq!(inbox_text("{\"text\":\"hi\\nthere\"}"), "hi\nthere");
        assert_eq!(inbox_text("plain words"), "plain words");
    }

    #[test]
    fn long_chat_sends_read_bounded_bytes() {
        let d = tempfile::tempdir().unwrap();
        let p = Paths {
            dir: d.path().to_owned(),
        };
        let history: String = (0..5000)
            .map(|i| format!("{{\"cid\":\"c{i}\",\"text\":\"hello\"}}\n"))
            .collect();
        fs::write(p.inbox(), &history).unwrap();
        p.send_as("retry", Some("c4999")).unwrap(); // migrate an older inbox
        let mut holds = Vec::new();
        let mut reads = Vec::new();
        for i in 4999..5100 {
            let cid = format!("c{i}");
            BYTES.set(0);
            let pending = p
                .prepare_send("retry", Some(&cid), &Default::default())
                .unwrap();
            let lock = p.lock_state().unwrap();
            let start = std::time::Instant::now();
            let before = BYTES.get();
            pending.append(None).unwrap();
            assert_eq!(BYTES.get(), before);
            drop(lock);
            holds.push(start.elapsed());
            reads.push(BYTES.get());
        }
        holds.sort();
        eprintln!(
            "state lock p50 {:?}, p99 {:?}, max {:?}; duplicate {} bytes, sends max {}",
            holds[50],
            holds[99],
            holds[100],
            reads[0],
            reads[1..].iter().max().unwrap()
        );
        assert_eq!(fs::read_to_string(p.inbox()).unwrap().lines().count(), 5100);
        assert!(reads.iter().all(|&n| n < 4096));
    }

    #[test]
    fn a_cid_accepted_during_admission_is_not_sent_again() {
        let d = tempfile::tempdir().unwrap();
        let p = Paths {
            dir: d.path().to_owned(),
        };
        p.send_as("first", Some("first")).unwrap();
        let pending = p
            .prepare_send("retry", Some("race"), &Default::default())
            .unwrap();
        append_line(&p.inbox(), r#"{"cid":"race","text":"other device"}"#).unwrap();
        let _lock = p.lock_state().unwrap();
        pending.append(Some(("auto", None))).unwrap();
        assert_eq!(Tail::new().read(&p.inbox()).len(), 2);
    }

    #[test]
    fn cid_index_recovers_after_handover_and_damage() {
        let d = tempfile::tempdir().unwrap();
        let p = Paths {
            dir: d.path().to_owned(),
        };
        p.send_as("one", Some("first")).unwrap();
        p.send_as("two", Some("second")).unwrap();
        let index = d.path().join("cids.v1");
        append_line(&p.inbox(), r#"{"cid":"old","text":"older writer"}"#).unwrap();
        for cid in ["old", "first", "second"] {
            p.send_as("retry", Some(cid)).unwrap();
            let mut bytes = fs::read(&index).unwrap();
            bytes.fill(0);
            fs::write(&index, bytes).unwrap();
        }
        fs::remove_file(index).unwrap();
        p.send_as("retry", Some("first")).unwrap();
        assert_eq!(fs::read_to_string(p.inbox()).unwrap().lines().count(), 3);
    }

    #[test]
    fn a_failed_cid_lookup_never_appends_a_duplicate() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            dir: dir.path().to_owned(),
        };
        paths.send_as("one", Some("id")).unwrap();
        let mut bytes = fs::read(paths.inbox()).unwrap();
        bytes.push(0xff);
        fs::write(paths.inbox(), &bytes).unwrap();
        assert!(paths.send_as("one", Some("id")).is_err());
        assert_eq!(fs::read(paths.inbox()).unwrap(), bytes);
    }

    #[test]
    fn a_message_with_the_same_cid_is_added_once() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::at(d.path());
        let (_, p) = create(&ws).unwrap();
        p.send_as("one", Some("c1")).unwrap();
        p.send_as("one", Some("c1")).unwrap();
        p.send_as("two", Some("c2")).unwrap();
        p.send_as("plain", None).unwrap();
        let lines = Tail::new().read(&p.inbox());
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert_eq!(inbox_cid(&lines[0]).as_deref(), Some("c1"));
        assert_eq!(inbox_text(&lines[1]), "two");
    }

    #[test]
    fn viewers_are_the_fresh_files_and_a_guard_removes_its_own() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::at(d.path());
        let (_, p) = create(&ws).unwrap();
        assert_eq!(p.count_viewers(), 0);
        let a = p.watch();
        let b = p.watch();
        assert_eq!(p.count_viewers(), 2);
        a.beat();
        drop(b);
        assert_eq!(p.count_viewers(), 1);
        drop(a);
        assert_eq!(p.count_viewers(), 0);
    }

    #[test]
    fn event_log_continues_its_sequence() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::at(d.path());
        let (_, p) = create(&ws).unwrap();
        let mut log = EventLog::open(&p);
        assert_eq!(log.append(&Event::Text { text: "x".into() }).unwrap(), 1);
        let mut again = EventLog::open(&p);
        assert_eq!(again.append(&Event::Text { text: "y".into() }).unwrap(), 2);
        let lines = Tail::new().read(&p.events());
        assert_eq!(parse_event_line(&lines[1]).unwrap().0, 2);
    }

    #[test]
    fn stale_means_old_heartbeat_and_not_over() {
        let mut s = State::new("a", "m");
        assert!(!s.is_stale(&crate::config::DetachedConfig::default()));
        s.heartbeat -= 100;
        assert!(s.is_stale(&crate::config::DetachedConfig::default()));
        s.status = Status::Stopped;
        assert!(!s.is_stale(&crate::config::DetachedConfig::default()));
    }

    #[test]
    fn gone_means_a_dead_pid_or_an_old_heartbeat() {
        let cfg = crate::config::DetachedConfig::default();
        // This process runs and beats.
        let mut s = State::new("a", "m");
        assert!(!s.is_gone(&cfg));
        // A holder killed a moment ago: its heartbeat is fresh, its pid is no process.
        let mut child = std::process::Command::new(if cfg!(windows) { "cmd" } else { "true" })
            .args(if cfg!(windows) {
                &["/C", "exit"][..]
            } else {
                &[][..]
            })
            .spawn()
            .unwrap();
        s.pid = child.id();
        // Ended and not reaped yet (as a holder its server started is): gone already.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !s.is_gone(&cfg) && std::time::Instant::now() < end {
            std::thread::sleep(
                end.saturating_duration_since(std::time::Instant::now())
                    .min(std::time::Duration::from_millis(10)),
            );
        }
        assert!(s.is_gone(&cfg), "an ended, unreaped holder is gone");
        child.wait().unwrap();
        assert!(s.is_gone(&cfg), "a dead pid with a fresh heartbeat is gone");
        // A live pid whose heartbeat ran out (a reused pid, a hung holder) is gone too.
        s.pid = std::process::id();
        s.heartbeat -= 100;
        assert!(s.is_gone(&cfg));
        // Over is over, not gone.
        s.status = Status::Stopped;
        assert!(!s.is_gone(&cfg));
    }
}
