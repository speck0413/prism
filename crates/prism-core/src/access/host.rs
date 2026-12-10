//! Who hosts the web app and remote control. Any running Prism may (the desktop window, the
//! terminal app, `prism web start`): the first to get the port hosts, the others stand by.
//!
//! In the state folder, per service (`web`, `control`):
//! * `<svc>-host.lock`: an OS file lock the hosting process holds while it serves (the OS lets
//!   it go when the process ends, however it ends), and `<svc>-host.json` beside it: pid, port,
//!   address, recipe, when it started. A lock nobody holds means nobody hosts.
//! * `<svc>-paused`: Stop was pressed; the hourly check leaves the service down until Start.
//! * `<svc>-stop`: a request, holding the pid it is for, that the hosting process stop. The
//!   host looks for it every second.
//!
//! With no lock held, asking the port (binding it) tells "stopped" from "another program has it".

use super::{RemoteSettings, Service as Svc};
use anyhow::{anyhow, bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often a running Prism checks whether it should bring a service up.
pub const EVERY: Duration = Duration::from_secs(3600);
/// How long Stop waits for a service hosted by another Prism to let go.
pub const STOP_WAIT: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    Web,
    Control,
}

impl Service {
    pub const ALL: [Service; 2] = [Service::Web, Service::Control];

    pub fn word(self) -> &'static str {
        match self {
            Service::Web => "web",
            Service::Control => "control",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Service::Web => "Web app",
            Service::Control => "Remote control",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "web" => Ok(Service::Web),
            "control" => Ok(Service::Control),
            _ => bail!("the service is web or control, not {s:?}"),
        }
    }
}

/// What the hosting process wrote beside its lock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LockInfo {
    pub pid: u32,
    /// The desktop window that started this helper process, if one did.
    #[serde(default)]
    pub owner: Option<u32>,
    pub port: u16,
    /// What it listens on, `ADDRESS:PORT`.
    #[serde(default)]
    pub address: String,
    /// How it is reached (see `super::web_listen_word`), or `listen` for `prism web --listen`.
    #[serde(default)]
    pub recipe: String,
    /// Unix seconds.
    #[serde(default)]
    pub started: u64,
    #[serde(default)]
    pub version: String,
}

impl LockInfo {
    pub fn new(port: u16, address: String, recipe: String) -> Self {
        LockInfo {
            pid: std::process::id(),
            owner: owner_from_env(),
            port,
            address,
            recipe,
            started: now(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }

    /// Whether it runs with what the settings say now (else Restart picks the new ones up).
    pub fn matches(&self, svc: Svc, s: &RemoteSettings, word: &str) -> bool {
        self.port == s.port(svc) && (svc == Svc::Control || self.recipe == word)
    }
}

/// A desktop window that starts a helper process names itself in `PRISM_HOST_OWNER`.
fn owner_from_env() -> Option<u32> {
    std::env::var("PRISM_HOST_OWNER").ok()?.parse().ok()
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// How a service stands, for the status line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    /// Switched off in the settings and nobody runs it.
    Off,
    RunningHere,
    RunningElsewhere {
        pid: u32,
    },
    Stopped,
    Paused,
    /// Nobody here holds it, yet the port is taken.
    PortBusy,
}

impl Status {
    pub fn words(&self, port: u16) -> String {
        match self {
            Status::Off => "Off".into(),
            Status::RunningHere => "Running in this window".into(),
            Status::RunningElsewhere { pid } => format!("Running in another Prism (pid {pid})"),
            Status::Stopped => "Stopped".into(),
            Status::Paused => "Paused".into(),
            Status::PortBusy => format!("Port {port} is used by another program"),
        }
    }

    pub fn running(&self) -> bool {
        matches!(self, Status::RunningHere | Status::RunningElsewhere { .. })
    }
}

/// The files of one state folder (the real one, or a test's).
#[derive(Debug, Clone)]
pub struct Place {
    pub dir: PathBuf,
}

/// The lock of a hosting process: held until dropped (or the process ends).
pub struct Held {
    file: Option<File>,
    info_path: PathBuf,
}

impl Drop for Held {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.info_path);
        if let Some(f) = self.file.take() {
            let _ = f.unlock();
        }
    }
}

impl Place {
    pub fn state() -> Self {
        Place {
            dir: crate::registry::state_dir(),
        }
    }

    pub fn at(dir: &Path) -> Self {
        Place {
            dir: dir.to_path_buf(),
        }
    }

    fn file(&self, svc: Svc, suffix: &str) -> PathBuf {
        self.dir.join(format!("{}-{suffix}", svc.word()))
    }

    fn open_lock(&self, svc: Svc) -> Result<File> {
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        let path = self.file(svc, "host.lock");
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))
    }

    /// Take the lock for `svc` and record `info`; `None` when another process holds it.
    pub fn acquire(&self, svc: Svc, info: &LockInfo) -> Result<Option<Held>> {
        let f = self.open_lock(svc)?;
        match f.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(anyhow!(e).context("locking the host file"))
            }
        }
        let info_path = self.file(svc, "host.json");
        crate::tls::write_private(&info_path, serde_json::to_string(info)?.as_bytes())?;
        Ok(Some(Held {
            file: Some(f),
            info_path,
        }))
    }

    /// Who hosts `svc` now, if anybody.
    pub fn holder(&self, svc: Svc) -> Option<LockInfo> {
        let f = self.open_lock(svc).ok()?;
        match f.try_lock() {
            Ok(()) => {
                let _ = f.unlock();
                None
            }
            Err(_) => {
                // The holder writes its record just after taking the lock: give it a moment.
                let read = || {
                    std::fs::read_to_string(self.file(svc, "host.json"))
                        .ok()
                        .and_then(|t| serde_json::from_str::<LockInfo>(&t).ok())
                };
                let until = Instant::now() + Duration::from_secs(1);
                loop {
                    match read() {
                        Some(i) => return Some(i),
                        None if Instant::now() < until => {
                            std::thread::sleep(Duration::from_millis(20))
                        }
                        None => return Some(LockInfo::default()),
                    }
                }
            }
        }
    }

    pub fn paused(&self, svc: Svc) -> bool {
        self.file(svc, "paused").exists()
    }

    pub fn set_paused(&self, svc: Svc, on: bool) -> Result<()> {
        let p = self.file(svc, "paused");
        if on {
            std::fs::create_dir_all(&self.dir)?;
            std::fs::write(&p, now().to_string())
                .with_context(|| format!("writing {}", p.display()))
        } else {
            match std::fs::remove_file(&p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    Err(anyhow!(e).context(format!("removing {}", p.display())))
                }
                _ => Ok(()),
            }
        }
    }

    /// Ask the process `pid` to stop hosting `svc`.
    pub fn request_stop(&self, svc: Svc, pid: u32) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let p = self.file(svc, "stop");
        std::fs::write(&p, pid.to_string()).with_context(|| format!("writing {}", p.display()))
    }

    /// Whether a stop request names this process `pid`.
    pub fn stop_requested(&self, svc: Svc, pid: u32) -> bool {
        std::fs::read_to_string(self.file(svc, "stop"))
            .ok()
            .and_then(|t| t.trim().parse::<u32>().ok())
            == Some(pid)
    }

    pub fn clear_stop(&self, svc: Svc) {
        let _ = std::fs::remove_file(self.file(svc, "stop"));
    }

    /// The status line of `svc`: `here` are the processes that count as this window, `probe`
    /// the address whose port tells a stranger holding it.
    pub fn status(
        &self,
        svc: Svc,
        enabled: bool,
        here: &[u32],
        probe: Option<SocketAddr>,
    ) -> Status {
        if let Some(h) = self.holder(svc) {
            let mine = here.contains(&h.pid) || h.owner.is_some_and(|o| here.contains(&o));
            return if mine {
                Status::RunningHere
            } else {
                Status::RunningElsewhere { pid: h.pid }
            };
        }
        if !enabled {
            return Status::Off;
        }
        if self.paused(svc) {
            return Status::Paused;
        }
        match probe {
            Some(a) if !port_free(a) => Status::PortBusy,
            _ => Status::Stopped,
        }
    }

    fn control_code_file(&self) -> PathBuf {
        self.dir.join("control-code.json")
    }
}

/// Whether nothing listens on `addr` (binding it works).
pub fn port_free(addr: SocketAddr) -> bool {
    TcpListener::bind(addr).is_ok()
}

/// The address to ask about `svc`'s port.
pub fn probe(svc: Svc, s: &RemoteSettings) -> Option<SocketAddr> {
    let ip = match (svc, s.web_recipe) {
        (Svc::Web, super::Recipe::Tailscale) => IpAddr::V4(Ipv4Addr::LOCALHOST),
        (Svc::Web, _) => super::recipe::web_listen(s, &super::recipe::interfaces())
            .ok()?
            .ip(),
        (Svc::Control, _) => super::recipe::control_listen(
            s,
            super::recipe::tailnet().ok().as_ref(),
            &super::recipe::interfaces(),
        )
        .ok()?
        .parse()
        .ok()?,
    };
    Some(SocketAddr::new(ip, s.port(svc)))
}

/// [`Place::holder`] in the real state folder.
pub fn holder(svc: Svc) -> Option<LockInfo> {
    Place::state().holder(svc)
}

/// [`Place::status`] in the real state folder with the settings' own probe.
pub fn status(svc: Svc, s: &RemoteSettings, here: &[u32]) -> Status {
    let place = Place::state();
    // The probe (which may ask Tailscale) only when nobody holds the lock and it is on.
    let probe = if place.holder(svc).is_none() && s.enabled(svc) && !place.paused(svc) {
        probe(svc, s)
    } else {
        None
    };
    place.status(svc, s.enabled(svc), here, probe)
}

/// Remote control's pairing code while it is hosted and one is live, as `ABCD-EFGH`.
pub fn control_code() -> Option<String> {
    let place = Place::state();
    place.holder(Svc::Control)?;
    #[derive(Deserialize)]
    struct C {
        code: String,
        expires: u64,
    }
    let c: C =
        serde_json::from_str(&std::fs::read_to_string(place.control_code_file()).ok()?).ok()?;
    (c.expires > now()).then_some(c.code)
}

/// Record (or, with `None`, clear) remote control's live pairing code for Settings.
pub fn set_control_code(code: Option<(&str, Duration)>) {
    let place = Place::state();
    let f = place.control_code_file();
    match code {
        Some((code, ttl)) => {
            let body = serde_json::json!({ "code": code, "expires": now() + ttl.as_secs() });
            let _ = crate::tls::write_private(&f, body.to_string().as_bytes());
        }
        None => {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// Ask the hosting process for a new remote-control pairing code.
pub fn request_control_code() -> Result<()> {
    let place = Place::state();
    if place.holder(Svc::Control).is_none() {
        bail!("Remote control is not running.");
    }
    std::fs::write(place.dir.join("control-code-request"), now().to_string())
        .context("asking for a new code")
}

/// Whether a new remote-control code was asked for (the request is taken).
pub fn take_control_code_request() -> bool {
    std::fs::remove_file(Place::state().dir.join("control-code-request")).is_ok()
}

/// What starts and stops a service in one running Prism: threads in the terminal app and the
/// command line, helper processes in the desktop window.
pub trait Starter: Send {
    /// Bring `svc` up here with the settings `s`. The port and the lock are checked first.
    fn start(&mut self, svc: Svc, s: &RemoteSettings) -> Result<()>;
    /// Stop `svc` if it runs here; whether it did.
    fn stop(&mut self, svc: Svc) -> bool;
    /// Whether `svc` runs here.
    fn hosting(&mut self, svc: Svc) -> bool;
    /// The processes that count as this window: this one and its helpers.
    fn pids(&self) -> Vec<u32> {
        vec![std::process::id()]
    }
}

/// What a Start, Stop or Restart did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "did", rename_all = "snake_case")]
pub enum Outcome {
    Started,
    AlreadyRunning { pid: u32 },
    Stopped,
    NotRunning,
}

impl Outcome {
    pub fn words(&self, svc: Svc) -> String {
        let what = svc.title();
        match self {
            Outcome::Started => format!("{what} started."),
            Outcome::AlreadyRunning { pid } if *pid == std::process::id() => {
                format!("{what} is already running here.")
            }
            Outcome::AlreadyRunning { pid } => {
                format!("{what} is already running in another Prism (pid {pid}).")
            }
            Outcome::Stopped => format!("{what} stopped."),
            Outcome::NotRunning => format!("{what} was not running."),
        }
    }
}

/// The hosting decisions, the same in every front end.
pub struct Host<'a> {
    pub place: Place,
    pub starter: &'a mut dyn Starter,
    pub wait: Duration,
}

impl<'a> Host<'a> {
    pub fn new(starter: &'a mut dyn Starter) -> Self {
        Host {
            place: Place::state(),
            starter,
            wait: STOP_WAIT,
        }
    }

    /// The hourly check: bring each service up that is on, not paused, held by nobody and whose
    /// port is free. What was started, and what could not be.
    pub fn tick(&mut self, s: &RemoteSettings) -> Vec<(Svc, Result<()>)> {
        let mut out = Vec::new();
        for svc in Svc::ALL {
            if !s.enabled(svc)
                || self.place.paused(svc)
                || self.starter.hosting(svc)
                || self.place.holder(svc).is_some()
            {
                continue;
            }
            out.push((svc, self.starter.start(svc, s)));
        }
        out
    }

    /// Start: clear the paused mark and host here unless another Prism already does.
    pub fn start(&mut self, svc: Svc, s: &RemoteSettings) -> Result<Outcome> {
        self.place.set_paused(svc, false)?;
        if self.starter.hosting(svc) {
            return Ok(Outcome::AlreadyRunning {
                pid: std::process::id(),
            });
        }
        if let Some(h) = self.place.holder(svc) {
            return Ok(Outcome::AlreadyRunning { pid: h.pid });
        }
        self.starter.start(svc, s)?;
        Ok(Outcome::Started)
    }

    /// Stop: set the paused mark (`pause`) and stop it here, or ask the Prism that hosts it and
    /// wait for it to let go.
    pub fn stop(&mut self, svc: Svc, pause: bool) -> Result<Outcome> {
        self.place.set_paused(svc, pause)?;
        if self.starter.stop(svc) {
            return Ok(Outcome::Stopped);
        }
        let Some(h) = self.place.holder(svc) else {
            return Ok(Outcome::NotRunning);
        };
        self.place.request_stop(svc, h.pid)?;
        let until = Instant::now() + self.wait;
        while Instant::now() < until {
            if self.place.holder(svc).is_none() {
                self.place.clear_stop(svc);
                return Ok(Outcome::Stopped);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        self.place.clear_stop(svc);
        bail!(
            "The Prism that runs it (pid {}) did not stop within {} seconds.",
            h.pid,
            self.wait.as_secs()
        )
    }

    /// Restart: stop wherever it runs, then start here (a new Prism version starts with it).
    pub fn restart(&mut self, svc: Svc, s: &RemoteSettings) -> Result<Outcome> {
        self.stop(svc, false)?;
        self.start(svc, s)
    }

    /// The switch in Settings: save it, then bring the service up (on) or down (off).
    pub fn switch(&mut self, svc: Svc, on: bool) -> Result<String> {
        let said = super::set(svc_key(svc), &serde_json::Value::Bool(on))?;
        let s = super::load();
        if on {
            match self.start(svc, &s) {
                Ok(o) => Ok(format!("{said} {}", o.words(svc))),
                Err(e) => Ok(format!("{said} It could not start: {e}")),
            }
        } else {
            self.stop(svc, false)?;
            Ok(said)
        }
    }
}

fn svc_key(svc: Svc) -> &'static str {
    match svc {
        Svc::Web => "web",
        Svc::Control => "control",
    }
}

/// A starter shared with the hourly thread.
pub type Shared = Arc<Mutex<Box<dyn Starter>>>;

/// Check at once and then every `every` (an hour) whether to bring a service up. `said` hears
/// what could not start.
pub fn spawn_ticker(
    starter: Shared,
    every: Duration,
    said: impl Fn(Svc, &anyhow::Error) + Send + 'static,
) {
    std::thread::spawn(move || loop {
        let s = super::load();
        let done = {
            let mut g = starter.lock().unwrap_or_else(|e| e.into_inner());
            Host::new(g.as_mut()).tick(&s)
        };
        for (svc, r) in done {
            if let Err(e) = r {
                said(svc, &e);
            }
        }
        std::thread::sleep(every);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A starter that takes the lock the way a real host does, without serving anything.
    struct Fake {
        place: Place,
        held: std::collections::HashMap<Svc, Held>,
        fail: bool,
    }

    impl Starter for Fake {
        fn start(&mut self, svc: Svc, s: &RemoteSettings) -> Result<()> {
            if self.fail {
                bail!("no");
            }
            let info = LockInfo::new(s.port(svc), "127.0.0.1:1".into(), "ip:".into());
            let h = self.place.acquire(svc, &info)?.context("held")?;
            self.held.insert(svc, h);
            Ok(())
        }
        fn stop(&mut self, svc: Svc) -> bool {
            self.held.remove(&svc).is_some()
        }
        fn hosting(&mut self, svc: Svc) -> bool {
            self.held.contains_key(&svc)
        }
    }

    fn fake(dir: &Path) -> Fake {
        Fake {
            place: Place::at(dir),
            held: Default::default(),
            fail: false,
        }
    }

    fn on() -> RemoteSettings {
        RemoteSettings {
            web: true,
            ..Default::default()
        }
    }

    #[test]
    fn the_lock_tells_who_hosts_and_goes_with_its_holder() {
        let t = tempfile::tempdir().unwrap();
        let p = Place::at(t.path());
        assert_eq!(p.holder(Svc::Web), None);
        let info = LockInfo::new(6081, "127.0.0.1:6081".into(), "tailscale".into());
        let held = p.acquire(Svc::Web, &info).unwrap().unwrap();
        // A second taker (another process, or another handle here) is refused.
        assert!(p.acquire(Svc::Web, &info).unwrap().is_none());
        assert_eq!(p.holder(Svc::Web).unwrap().port, 6081);
        assert_eq!(p.holder(Svc::Control), None);
        let me = std::process::id();
        assert_eq!(p.status(Svc::Web, true, &[me], None), Status::RunningHere);
        assert_eq!(
            p.status(Svc::Web, false, &[1], None),
            Status::RunningElsewhere { pid: me }
        );
        drop(held);
        assert_eq!(p.holder(Svc::Web), None);
        assert_eq!(p.status(Svc::Web, false, &[me], None), Status::Off);
        assert_eq!(p.status(Svc::Web, true, &[me], None), Status::Stopped);
    }

    #[test]
    fn a_helper_counts_as_its_window() {
        let t = tempfile::tempdir().unwrap();
        let p = Place::at(t.path());
        let mut info = LockInfo::new(1, String::new(), String::new());
        info.pid = 999_999;
        info.owner = Some(42);
        let _h = p.acquire(Svc::Web, &info).unwrap().unwrap();
        assert_eq!(p.status(Svc::Web, true, &[42], None), Status::RunningHere);
        assert_eq!(
            p.status(Svc::Web, true, &[7], None),
            Status::RunningElsewhere { pid: 999_999 }
        );
    }

    #[test]
    fn paused_and_a_busy_port() {
        let t = tempfile::tempdir().unwrap();
        let p = Place::at(t.path());
        p.set_paused(Svc::Web, true).unwrap();
        assert_eq!(p.status(Svc::Web, true, &[], None), Status::Paused);
        p.set_paused(Svc::Web, false).unwrap();
        p.set_paused(Svc::Web, false).unwrap();
        let busy = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = busy.local_addr().unwrap();
        assert!(!port_free(addr));
        assert_eq!(p.status(Svc::Web, true, &[], Some(addr)), Status::PortBusy);
        assert_eq!(
            Status::PortBusy.words(6080),
            "Port 6080 is used by another program"
        );
        drop(busy);
        assert_eq!(p.status(Svc::Web, true, &[], Some(addr)), Status::Stopped);
    }

    #[test]
    fn the_tick_hosts_only_what_is_on_unpaused_and_free() {
        let t = tempfile::tempdir().unwrap();
        let mut f = fake(t.path());
        let off = RemoteSettings::default();
        {
            let mut h = Host::new(&mut f);
            h.place = Place::at(t.path());
            assert!(h.tick(&off).is_empty());
            h.place.set_paused(Svc::Web, true).unwrap();
            assert!(h.tick(&on()).is_empty());
            h.place.set_paused(Svc::Web, false).unwrap();
            let done = h.tick(&on());
            assert_eq!(done.len(), 1);
            assert!(done[0].1.is_ok());
            // Already hosting: nothing more.
            assert!(h.tick(&on()).is_empty());
        }
        // Another Prism sees it held and stands by.
        let mut other = fake(t.path());
        let mut h2 = Host::new(&mut other);
        h2.place = Place::at(t.path());
        assert!(h2.tick(&on()).is_empty());
        assert_eq!(
            h2.start(Svc::Web, &on()).unwrap(),
            Outcome::AlreadyRunning {
                pid: std::process::id()
            }
        );
    }

    #[test]
    fn stop_pauses_and_start_clears_it() {
        let t = tempfile::tempdir().unwrap();
        let mut f = fake(t.path());
        let mut h = Host::new(&mut f);
        h.place = Place::at(t.path());
        assert_eq!(h.start(Svc::Web, &on()).unwrap(), Outcome::Started);
        assert_eq!(h.stop(Svc::Web, true).unwrap(), Outcome::Stopped);
        assert!(h.place.paused(Svc::Web));
        assert!(
            h.tick(&on()).is_empty(),
            "paused: the hourly check leaves it"
        );
        assert_eq!(h.stop(Svc::Web, true).unwrap(), Outcome::NotRunning);
        assert_eq!(h.restart(Svc::Web, &on()).unwrap(), Outcome::Started);
        assert!(!h.place.paused(Svc::Web));
    }

    #[test]
    fn stopping_one_hosted_elsewhere_asks_it_and_waits() {
        let t = tempfile::tempdir().unwrap();
        let place = Place::at(t.path());
        let mut info = LockInfo::new(1, String::new(), String::new());
        info.pid = 4242;
        let held = place.acquire(Svc::Web, &info).unwrap().unwrap();
        // The "other Prism": lets go once its stop request shows up.
        let p2 = place.clone();
        let other = std::thread::spawn(move || {
            for _ in 0..100 {
                if p2.stop_requested(Svc::Web, 4242) {
                    drop(held);
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        });
        let mut f = fake(t.path());
        let mut h = Host::new(&mut f);
        h.place = place.clone();
        assert_eq!(h.stop(Svc::Web, true).unwrap(), Outcome::Stopped);
        assert!(other.join().unwrap());
        assert!(
            !place.stop_requested(Svc::Web, 4242),
            "the request is cleared"
        );
        // One that never answers: an error after the wait.
        let mut info = LockInfo::new(1, String::new(), String::new());
        info.pid = 4343;
        let _stuck = place.acquire(Svc::Control, &info).unwrap().unwrap();
        h.wait = Duration::from_millis(300);
        let e = h.stop(Svc::Control, true).unwrap_err().to_string();
        assert!(e.contains("4343"), "{e}");
    }

    #[test]
    fn a_failed_start_is_reported() {
        let t = tempfile::tempdir().unwrap();
        let mut f = fake(t.path());
        f.fail = true;
        let mut h = Host::new(&mut f);
        h.place = Place::at(t.path());
        let done = h.tick(&on());
        assert!(done[0].1.is_err());
        assert!(h.start(Svc::Web, &on()).is_err());
    }
}
