//! The terminal UI (`prism` with no subcommand): dashboard, chat, kanban board, runs, a bottom
//! panel (context use, logs, history) and settings, over `ratatui` and `crossterm`, in PRISM's style
//! (`theme.rs`, `frame.rs`). It only renders; everything it does goes through
//! `prism-core` (see docs/DESIGN.md, "Front ends").
//!
//! `App` is the seam: `on_key`/`on_mouse` and background messages go in, `draw` renders a frame.
//! This file owns the real terminal, the event loop and the sign-in suspend.

mod app;
mod chat;
mod chats;
mod commands;
mod context_view;
mod dashboard;
mod docmodels_view;
mod frame;
mod remote;
mod remote_view;
mod runs;
mod setup_view;
mod theme;
mod widgets;
mod words;

// The TUI end-to-end tests drive a shell-script fake `claude`, so they are Unix only (the SVG
// writer exists for them alone).
#[cfg(all(test, unix))]
mod svg;
#[cfg(all(test, unix))]
mod tests;

pub use app::{App, Effect};

use anyhow::Result;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event as TermEvent, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use std::io::{IsTerminal, Stdout};
use std::time::Duration;

/// How long the loop waits for a key before it looks at the background messages again.
const TICK: Duration = Duration::from_millis(40);

/// Gives the whole terminal to another program for a while (the sign-in).
pub trait Screen {
    /// Leave the alternate screen and raw mode.
    fn suspend(&self) -> Result<()>;
    /// Come back to the alternate screen and raw mode.
    fn resume(&self) -> Result<()>;
}

struct Tty;

impl Screen for Tty {
    fn suspend(&self) -> Result<()> {
        leave();
        Ok(())
    }

    fn resume(&self) -> Result<()> {
        enter()?;
        Ok(())
    }
}

/// Set while the terminal was given the keyboard enhancement flags (so Shift+Enter is told from
/// Enter); `leave` pops them again.
static ENHANCED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn enter() -> Result<()> {
    enable_raw_mode()?;
    crossterm::execute!(
        std::io::stdout(),
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )?;
    // Where the terminal supports it, ask for disambiguated keys: Shift+Enter then arrives as
    // its own key and adds a line instead of sending.
    if crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false) {
        let pushed = crossterm::execute!(
            std::io::stdout(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        );
        ENHANCED.store(pushed.is_ok(), std::sync::atomic::Ordering::SeqCst);
    }
    Ok(())
}

fn leave() {
    if ENHANCED.swap(false, std::sync::atomic::Ordering::SeqCst) {
        let _ = crossterm::execute!(std::io::stdout(), PopKeyboardEnhancementFlags);
    }
    let _ = crossterm::execute!(
        std::io::stdout(),
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen
    );
    let _ = disable_raw_mode();
}

/// `claude auth status --json` carries more than we need; only `loggedIn` is read.
pub(crate) fn parse_logged_in(text: &str) -> Option<bool> {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()?
        .get("loggedIn")?
        .as_bool()
}

/// Run `claude auth login` in the full terminal, then ask again whether we are signed in.
pub(crate) fn sign_in(app: &mut App, screen: &dyn Screen) {
    let Some(mut login) = app.login_command() else {
        app.flash_error("claude was not found; install it or set PRISM_CLAUDE_BIN");
        return;
    };
    if let Err(e) = screen.suspend() {
        app.flash_error(&format!("could not leave the screen: {e:#}"));
        return;
    }
    let status = login.status();
    if let Err(e) = screen.resume() {
        // Nothing sensible is left to do without a terminal.
        eprintln!("could not restore the screen: {e:#}");
        app.quit = true;
    }
    if let Err(e) = status {
        app.flash_error(&format!("claude auth login failed to start: {e}"));
    }
    app.check_auth();
}

/// Open another local workspace in place of this one; a failure is shown and nothing changes.
pub(crate) fn reopen(app: &mut App, path: &str) {
    let opened =
        prism_core::workspace::Workspace::find(std::path::Path::new(path)).and_then(App::new);
    match opened {
        Ok(next) => {
            prism_core::registry::record_local(std::path::Path::new(path));
            *app = next;
        }
        Err(e) => app.flash_error(&format!("could not open {path}: {e:#}")),
    }
}

/// Open `host:path` in place of this workspace. When something is wrong (no route, no prism
/// there, an old one, claude missing or signed out) the Open remote box says so in words and
/// offers what can be done; nothing changes until it opens.
pub(crate) fn reopen_remote(app: &mut App, host: &str, path: &str, anyway: bool) {
    let remote = app.remote.clone();
    if !anyway {
        let checked = remote.check(host, path);
        if let Some(d) = prism_core::remote::diagnose(host, &checked) {
            return app.show_connect_problem(host, path, d);
        }
    }
    let opened = remote.open(host, path).map_err(|e| {
        prism_core::remote::diagnose(host, &Err(e)).expect("an open error has a diagnosis")
    });
    match opened {
        Err(d) => app.show_connect_problem(host, path, d),
        Ok(ws) => match App::remote(ws, remote, app.registry.clone()) {
            Ok(next) => *app = next,
            Err(e) => app.flash_error(&format!(
                "could not open {}: {e:#}",
                prism_core::registry::spec(host, path)
            )),
        },
    }
}

/// Copy this binary to `host` (the one thing `prism remote install` does), with the terminal
/// handed over for its messages.
pub(crate) fn install_remote(app: &mut App, host: &str, screen: &dyn Screen) {
    if screen.suspend().is_err() {
        return;
    }
    let r = crate::remote::install(host, true);
    let _ = screen.resume();
    match r {
        Ok(()) => app.set_flash(format!("Installed prism on {host}. Try again."), false),
        Err(e) => app.flash_error(&format!("{e:#}")),
    }
}

/// Open the TUI; without a terminal, print the help instead.
pub fn run_or_help(help: impl FnOnce() -> Result<()>) -> Result<()> {
    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        return help();
    }
    let ws = crate::commands::workspace()?;
    let mut app = App::new(ws)?;
    // Any running Prism may host the web app (Settings > Remote access).
    crate::hosting::quiet();
    crate::hosting::spawn_ticker(None);
    enter()?;
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        leave();
        hook(info);
    }));
    let backend: CrosstermBackend<Stdout> = CrosstermBackend::new(std::io::stdout());
    let result = Terminal::new(backend)
        .map_err(Into::into)
        .and_then(|mut term| event_loop(&mut app, &mut term));
    leave();
    result
}

fn event_loop(app: &mut App, term: &mut Terminal<CrosstermBackend<Stdout>>) -> Result<()> {
    loop {
        app.drain();
        term.draw(|f| app.draw(f))?;
        if app.quit {
            return Ok(());
        }
        match app.take_effect() {
            Some(Effect::SignIn) => {
                sign_in(app, &Tty);
                term.clear()?;
                continue;
            }
            Some(Effect::Open(path)) => {
                reopen(app, &path);
                term.clear()?;
                continue;
            }
            Some(Effect::OpenRemote { host, path }) => {
                reopen_remote(app, &host, &path, false);
                term.clear()?;
                continue;
            }
            Some(Effect::OpenRemoteAnyway { host, path }) => {
                reopen_remote(app, &host, &path, true);
                term.clear()?;
                continue;
            }
            Some(Effect::RunCommand(id)) => {
                remote_view::run_command(app, &id, &Tty);
                term.clear()?;
                continue;
            }
            Some(Effect::InstallRemote { host }) => {
                install_remote(app, &host, &Tty);
                app.connect_idle();
                term.clear()?;
                continue;
            }
            None => {}
        }
        if event::poll(TICK)? {
            match event::read()? {
                TermEvent::Key(k) => app.on_key(k),
                TermEvent::Mouse(m) => app.on_mouse(m),
                TermEvent::Paste(text) => app.on_paste(&text),
                _ => {}
            }
        }
    }
}
