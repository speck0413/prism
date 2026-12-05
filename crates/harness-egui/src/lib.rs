//! The desktop app for harness. It only renders: every decision and every file it touches goes
//! through `harness-core` (board, thread, events, actions, session, breakdown, reload ...).

pub mod app;
pub mod auth;
pub mod fmt;
pub mod os;
pub mod persist;
pub mod theme;
mod views;
mod widgets;

pub use app::{App, AppConfig, PaintedCard};
