//! Hosting the web app in this process, on a thread: the terminal app, `prism web start` and a
//! web page's own Settings use this. The decisions (whether
//! to start, the lock, the paused mark, stopping one hosted elsewhere) are the shared ones in
//! `prism_core::access::host`; only the starting and stopping are here.

use anyhow::{anyhow, bail, Context as _, Result};
use prism_core::access::host::{Held, Host, LockInfo, Place, Starter};
use prism_core::access::{self, recipe, RemoteSettings, Service};
use std::collections::HashMap;
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

struct Running {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

fn running() -> &'static Mutex<HashMap<Service, Running>> {
    static R: OnceLock<Mutex<HashMap<Service, Running>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A Start, Stop or Restart from a page is under way (a restart is briefly not hosting).
static BUSY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Errors from a hosted server go to stderr only when nothing draws there.
static QUIET: AtomicBool = AtomicBool::new(false);

/// The terminal app draws on the terminal: hosted servers print nothing.
pub fn quiet() {
    QUIET.store(true, Ordering::SeqCst);
}

/// This process's starter. `root` is the folder whose projects the web app lists (default: the
/// home folder).
#[derive(Default, Clone)]
pub struct Threads {
    pub root: Option<PathBuf>,
}

impl Threads {
    fn root(&self) -> Result<PathBuf> {
        let r = match &self.root {
            Some(r) => r.clone(),
            None => prism_core::rpc::home_dir().context("no home folder")?,
        };
        r.canonicalize()
            .with_context(|| format!("{} is not a folder", r.display()))
    }
}

fn bind(addr: SocketAddr) -> Result<TcpListener> {
    TcpListener::bind(addr).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AddrInUse {
            anyhow!("Port {} is used by another program.", addr.port())
        } else if e.kind() == std::io::ErrorKind::AddrNotAvailable {
            anyhow!("{} is not an address of this computer now.", addr.ip())
        } else {
            anyhow!("cannot listen on {addr}: {e}")
        }
    })
}

fn take(place: &Place, svc: Service, info: &LockInfo) -> Result<Held> {
    place
        .acquire(svc, info)?
        .ok_or_else(|| anyhow!("{} is already running in another Prism.", svc.title()))
}

impl Starter for Threads {
    fn start(&mut self, svc: Service, s: &RemoteSettings) -> Result<()> {
        let mut map = running().lock().unwrap_or_else(|e| e.into_inner());
        if map.get(&svc).is_some_and(|r| !r.thread.is_finished()) {
            return Ok(());
        }
        let place = Place::state();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = match svc {
            #[cfg(feature = "web")]
            Service::Web => start_web(s, self.root()?, &place, stop.clone())?,
            #[cfg(not(feature = "web"))]
            Service::Web => bail!("this prism was built without the web app"),
        };
        watch_stop(place, svc, stop.clone());
        map.insert(svc, Running { stop, thread });
        Ok(())
    }

    fn stop(&mut self, svc: Service) -> bool {
        let r = running()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&svc);
        match r {
            Some(r) => {
                let was = !r.thread.is_finished();
                r.stop.store(true, Ordering::SeqCst);
                let _ = r.thread.join();
                was
            }
            None => false,
        }
    }

    fn hosting(&mut self, svc: Service) -> bool {
        let mut map = running().lock().unwrap_or_else(|e| e.into_inner());
        match map.get(&svc) {
            Some(r) if !r.thread.is_finished() => true,
            Some(_) => {
                map.remove(&svc);
                false
            }
            None => false,
        }
    }
}

/// Set `stop` once a stop request names this process (checked every second) or `stop` is set.
pub fn watch_stop(
    place: prism_core::access::host::Place,
    svc: prism_core::access::Service,
    stop: Arc<AtomicBool>,
) {
    let me = std::process::id();
    std::thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            if place.stop_requested(svc, me) {
                place.clear_stop(svc);
                stop.store(true, Ordering::SeqCst);
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

#[cfg(feature = "web")]
fn start_web(
    s: &RemoteSettings,
    root: PathBuf,
    place: &Place,
    stop: Arc<AtomicBool>,
) -> Result<JoinHandle<()>> {
    let ifaces = recipe::interfaces();
    let hostnames = recipe::hostnames();
    let ts = if s.web_recipe == access::Recipe::Tailscale {
        Some(recipe::tailnet()?)
    } else {
        None
    };
    let addr = recipe::web_listen(s, &ifaces)?;
    let listener = bind(addr)?;
    let info = LockInfo::new(s.web_port, addr.to_string(), access::web_listen_word(s));
    let held = take(place, Service::Web, &info)?;
    if ts.is_some() {
        recipe::serve_on(s.web_port)?;
    }
    if s.pairing() && access::pairing::current().is_none() {
        access::pairing::issue()?;
    }
    let ctx = Arc::new(crate::web::Ctx {
        root,
        origins: recipe::Origins::of(s, ts.as_ref(), &hostnames),
        pairing: s.pairing().then(|| crate::web::cookie_name(s.web_port)),
        log: !QUIET.load(Ordering::SeqCst),
    });
    let port = s.web_port;
    let tailscale = ts.is_some();
    Ok(std::thread::spawn(move || {
        crate::web::run(listener, ctx, &stop);
        if tailscale {
            let _ = recipe::serve_off(port);
        }
        drop(held);
    }))
}

/// Check at once and then hourly whether to bring the web app up here.
pub fn spawn_ticker(root: Option<PathBuf>) {
    let starter: prism_core::access::host::Shared =
        Arc::new(Mutex::new(Box::new(Threads { root })));
    prism_core::access::host::spawn_ticker(starter, prism_core::access::host::EVERY, |_, _| {});
}

// ------------------------------------------------------------------ the command line

#[cfg(unix)]
static TERMINATED: AtomicBool = AtomicBool::new(false);

/// Call `then` once this process gets SIGTERM or SIGINT. A process that is its own PID
/// namespace's init (a sandbox) is never ended by a signal it has no handler for, so the web
/// server asks for one. Holders are separate processes and are left running.
pub fn on_termination(then: impl FnOnce() + Send + 'static) {
    #[cfg(unix)]
    {
        extern "C" fn flag(_: libc::c_int) {
            TERMINATED.store(true, Ordering::SeqCst);
        }
        // SAFETY: the handler only stores into an atomic, which is async-signal-safe.
        unsafe {
            libc::signal(
                libc::SIGTERM,
                flag as extern "C" fn(libc::c_int) as libc::sighandler_t,
            );
            libc::signal(
                libc::SIGINT,
                flag as extern "C" fn(libc::c_int) as libc::sighandler_t,
            );
        }
        std::thread::spawn(move || {
            while !TERMINATED.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            then();
        });
    }
    #[cfg(windows)]
    {
        use std::sync::Mutex;
        type Handler = unsafe extern "system" fn(u32) -> i32;
        extern "system" {
            fn SetConsoleCtrlHandler(handler: Option<Handler>, add: i32) -> i32;
        }
        static THEN: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
        // Ctrl+C, Ctrl+Break, the console closing, logoff and shutdown all land here, on a
        // thread Windows starts for the purpose, so `then` may take its time.
        unsafe extern "system" fn on_ctrl(_: u32) -> i32 {
            let then = THEN.lock().ok().and_then(|mut t| t.take());
            if let Some(then) = then {
                then();
            }
            1
        }
        if let Ok(mut t) = THEN.lock() {
            *t = Some(Box::new(then));
        }
        // SAFETY: registers a handler that only runs the closure stored above.
        unsafe {
            SetConsoleCtrlHandler(Some(on_ctrl), 1);
        }
    }
}

/// `prism web start`: host it here in the foreground until it is stopped
/// (Stop in Settings, `prism web stop`, or the window that started this helper closing).
pub fn start_foreground(svc: Service, root: Option<PathBuf>, owner: bool) -> Result<()> {
    let s = access::load();
    let mut t = Threads { root };
    let outcome = Host::new(&mut t).start(svc, &s)?;
    if let access::host::Outcome::AlreadyRunning { .. } = outcome {
        println!("{}", outcome.words(svc));
        print_status(svc);
        return Ok(());
    }
    say_started(svc);
    on_termination(|| {
        let mut t = Threads::default();
        t.stop(Service::Web);
        std::process::exit(0);
    });
    if owner {
        // The window that started this helper holds our stdin: it closing ends us.
        std::thread::spawn(|| {
            let mut sink = Vec::new();
            let _ = std::io::Read::read_to_end(&mut std::io::stdin(), &mut sink);
            let mut t = Threads::default();
            t.stop(Service::Web);
            std::process::exit(0);
        });
    }
    while t.hosting(svc) || BUSY.load(Ordering::SeqCst) > 0 {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    Ok(())
}

fn say_started(svc: Service) {
    use std::io::Write as _;
    let o = access::overview(&[std::process::id()], None);
    match svc {
        Service::Web => {
            println!("prism web: open {}", o.web.address);
            if let Some(code) = &o.code {
                println!(
                    "pairing code: {code} (valid {} minutes; Settings > Remote access shows a new one)",
                    o.code_left.div_ceil(60)
                );
            }
        }
    }
    let _ = std::io::stdout().flush();
}

/// `prism web stop`.
pub fn stop_cli(svc: Service) -> Result<()> {
    let mut t = Threads::default();
    let o = Host::new(&mut t).stop(svc, true)?;
    println!("{}", o.words(svc));
    Ok(())
}

/// `prism web restart`: stop it wherever it runs, then host it here.
pub fn restart_cli(svc: Service, root: Option<PathBuf>, owner: bool) -> Result<()> {
    let mut t = Threads::default();
    Host::new(&mut t).stop(svc, false)?;
    start_foreground(svc, root, owner)
}

/// `prism web status`.
pub fn print_status(svc: Service) {
    let o = access::overview(&[std::process::id()], None);
    let view = match svc {
        Service::Web => &o.web,
    };
    println!("{}: {}", svc.title(), view.words);
    if !view.address.is_empty() {
        println!("address: {}", view.address);
    }
    if let Some(p) = &view.problem {
        println!("note: {p}");
    }
    if view.needs_restart {
        println!("note: the settings changed since it started; restart to use them");
    }
    if let Some(addr) = view.listen.as_ref() {
        println!("recipe: none (started with --listen {addr}; it serves only that address)");
    } else {
        println!("recipe: {}", o.settings.web_recipe.title());
        if o.pairing {
            match &o.code {
                Some(c) => println!(
                    "pairing code: {c} (valid {} more minutes)",
                    o.code_left.div_ceil(60)
                ),
                None => println!("pairing code: none showing (Settings > Remote access shows one)"),
            }
            println!("paired browsers: {}", o.browsers.len());
        }
    }
}

/// Start, stop or restart for a Settings page served by this process (rpc).
pub fn act(svc: Service, what: &str) -> Result<String> {
    let s = access::load();
    let mut t = Threads::default();
    let mut h = Host::new(&mut t);
    BUSY.fetch_add(1, Ordering::SeqCst);
    let _done = Done;
    let o = match what {
        "start" => h.start(svc, &s)?,
        "stop" => h.stop(svc, true)?,
        "restart" => h.restart(svc, &s)?,
        other => bail!("{other:?} is not start, stop or restart"),
    };
    Ok(o.words(svc))
}

struct Done;

impl Drop for Done {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The switch of a service in Settings, for this process.
pub fn switch(svc: Service, on: bool) -> Result<String> {
    let mut t = Threads::default();
    BUSY.fetch_add(1, Ordering::SeqCst);
    let _done = Done;
    Host::new(&mut t).switch(svc, on)
}
