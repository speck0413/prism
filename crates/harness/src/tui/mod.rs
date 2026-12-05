//! The terminal UI (`harness` with no subcommand): chat, kanban board, runs, context panel and
//! setup, over `ratatui` and `crossterm`. It only renders; everything it does goes through
//! `harness-core` (see docs/DESIGN.md, "Front ends").
//!
//! `App` is the seam: `on_key`/`on_mouse` and background messages go in, `draw` renders a frame.
//! This file owns the real terminal, the event loop and the sign-in suspend.

mod app;
mod board;
mod chat;
mod context_view;
mod runs;
mod setup_view;
mod widgets;

#[cfg(test)]
mod svg;
#[cfg(test)]
mod tests;

pub use app::{App, Effect};

use anyhow::Result;
use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event as TermEvent};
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

fn enter() -> Result<()> {
    enable_raw_mode()?;
    crossterm::execute!(std::io::stdout(), EnterAlternateScreen, EnableMouseCapture)?;
    Ok(())
}

fn leave() {
    let _ = crossterm::execute!(std::io::stdout(), DisableMouseCapture, LeaveAlternateScreen);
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
        app.flash_error("claude was not found; install it or set HARNESS_CLAUDE_BIN");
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

/// Open the TUI; without a terminal, print the help instead.
pub fn run_or_help(help: impl FnOnce() -> Result<()>) -> Result<()> {
    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        return help();
    }
    let ws = crate::commands::workspace()?;
    let mut app = App::new(ws)?;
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
        if let Some(Effect::SignIn) = app.take_effect() {
            sign_in(app, &Tty);
            term.clear()?;
            continue;
        }
        if event::poll(TICK)? {
            match event::read()? {
                TermEvent::Key(k) => app.on_key(k),
                TermEvent::Mouse(m) => app.on_mouse(m),
                _ => {}
            }
        }
    }
}
