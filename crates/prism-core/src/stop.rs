//! Stopping a `flow run` on Ctrl+C or a termination signal: the processes the run started (each
//! in its own group, so the terminal's signal never reaches them) are stopped, the run lock is
//! freed, and the prism exits with the conventional `128 + signal` code. What the run needs
//! to carry on later is already on disk (`runstate.rs`).
//!
//! The signal handler itself only sets a flag; a watcher thread does the work, so nothing
//! unsafe to do inside a handler is done there.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, MutexGuard, Once};
use std::time::Duration;

static SIGNAL: AtomicI32 = AtomicI32::new(0);
static GROUPS: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static LOCK: Mutex<Option<PathBuf>> = Mutex::new(None);
static INSTALLED: Once = Once::new();
/// A window's Stop was pressed: the run in this process ends at the next step and goes no further.
static CANCELLED: AtomicBool = AtomicBool::new(false);

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    /// This thread runs a window's run: the processes it starts belong to that run.
    static IN_RUN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// The groups started by a window's run (a subset of `GROUPS`).
static RUN_GROUPS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// A window's run, on the thread that holds this: Stop reaches the processes it starts and no
/// others (a chat going on beside it is left alone). An earlier Stop does not count for it, and
/// this one's does not count for what comes after.
pub struct RunScope;

impl RunScope {
    pub fn enter() -> Self {
        CANCELLED.store(false, Ordering::SeqCst);
        IN_RUN.with(|c| c.set(true));
        Self
    }
}

impl Drop for RunScope {
    fn drop(&mut self) {
        IN_RUN.with(|c| c.set(false));
        CANCELLED.store(false, Ordering::SeqCst);
    }
}

/// A process group the run started, to be stopped if the run is.
pub(crate) fn track(pgid: u32) {
    held(&GROUPS).push(pgid);
    if IN_RUN.with(std::cell::Cell::get) {
        held(&RUN_GROUPS).push(pgid);
        // Stop was pressed just before this process started: it must not outlive the press.
        if cancelled() {
            crate::engine::kill_group(pgid);
        }
    }
}

/// A window's Stop for the run going in this process: the processes it started (whole trees) are
/// killed and the run ends as stopped, without starting anything more. The files stay as they are.
pub fn cancel() {
    CANCELLED.store(true, Ordering::SeqCst);
    for g in held(&RUN_GROUPS).clone() {
        crate::engine::kill_group(g);
    }
}

/// Whether Stop was pressed for the run going now.
pub fn cancelled() -> bool {
    CANCELLED.load(Ordering::SeqCst)
}

/// The groups being tracked now (for tests of the stop path).
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn tracked() -> Vec<u32> {
    held(&GROUPS).clone()
}

/// The group has ended (and been cleaned up): it must never be signalled afterwards.
pub(crate) fn untrack(pgid: u32) {
    held(&GROUPS).retain(|g| *g != pgid);
    held(&RUN_GROUPS).retain(|g| *g != pgid);
}

/// Stop the processes the run started, without ending the program (a window's Stop now).
pub fn kill_tracked() {
    for g in held(&GROUPS).clone() {
        crate::engine::kill_group(g);
    }
}

/// The lock file to remove when the run is stopped.
pub(crate) fn hold_lock(path: PathBuf) {
    *held(&LOCK) = Some(path);
}

pub(crate) fn forget_lock() {
    *held(&LOCK) = None;
}

/// Whether the run was asked to stop.
pub fn requested() -> bool {
    SIGNAL.load(Ordering::SeqCst) != 0
}

/// Called where the run would go on after a process was stopped: it must not record the stop
/// as a failure, so it waits here for the watcher to end the process.
pub(crate) fn checkpoint() {
    while requested() {
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn stop_now(signal: i32) -> ! {
    for g in held(&GROUPS).clone() {
        crate::engine::kill_group(g);
    }
    crate::tmp::remove_live();
    if let Some(path) = held(&LOCK).take() {
        let mine = std::process::id().to_string();
        if crate::text::read(&path).is_ok_and(|t| t.trim() == mine) {
            let _ = std::fs::remove_file(&path);
        }
    }
    eprintln!(
        "{}",
        crate::templates::message(None, "run_stopped", &[("signal", &signal.to_string())])
    );
    std::process::exit(128 + signal)
}

#[cfg(unix)]
mod sys {
    use super::*;

    extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }

    extern "C" fn on_signal(sig: i32) {
        SIGNAL.store(sig, Ordering::SeqCst);
    }

    pub fn install() {
        // SAFETY: the handler only stores into an atomic, which is async-signal-safe.
        unsafe {
            signal(2, on_signal as extern "C" fn(i32) as usize);
            signal(15, on_signal as extern "C" fn(i32) as usize);
        }
    }
}

#[cfg(windows)]
mod sys {
    use super::*;

    type Handler = unsafe extern "system" fn(u32) -> i32;

    extern "system" {
        fn SetConsoleCtrlHandler(handler: Option<Handler>, add: i32) -> i32;
    }

    unsafe extern "system" fn on_ctrl(kind: u32) -> i32 {
        // CTRL_C_EVENT and CTRL_BREAK_EVENT count as an interrupt, the rest (the console
        // closing, logoff, shutdown) as a termination.
        SIGNAL.store(if kind <= 1 { 2 } else { 15 }, Ordering::SeqCst);
        1
    }

    pub fn install() {
        // SAFETY: registers a handler that only stores into an atomic.
        unsafe {
            SetConsoleCtrlHandler(Some(on_ctrl), 1);
        }
    }
}

/// Handle Ctrl+C and termination for the rest of the process's life. Only a front end that
/// runs a flow itself calls this.
pub fn install() {
    INSTALLED.call_once(|| {
        sys::install();
        std::thread::spawn(|| loop {
            let signal = SIGNAL.load(Ordering::SeqCst);
            if signal != 0 {
                stop_now(signal);
            }
            std::thread::sleep(Duration::from_millis(20));
        });
    });
}
