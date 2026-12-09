//! The desktop app for prism. It only renders: every decision and every file it touches goes
//! through `prism-core` (board, thread, events, actions, session, breakdown, reload ...).

pub mod app;
pub mod auth;
mod commands;
pub mod fmt;
pub mod fonts;
pub mod icons;
mod markdown;
pub mod os;
pub mod persist;
mod shell;
mod status;
pub mod theme;
mod tree;
mod views;
mod widgets;
pub mod window;

pub use app::{App, AppConfig};
