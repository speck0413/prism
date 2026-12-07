//! Core of harness: workspace files, prompt rendering, the backend seam (Claude is the one
//! implemented backend), live sessions, the engine threads and run statistics. Front ends only render.

pub mod advisor;
pub mod agents;
pub mod api;
pub mod backend;
pub mod breakdown;
pub mod canary;
pub mod catalogue;
pub mod claude;
pub mod client;
pub mod compaction;
pub mod config;
pub mod context;
pub mod council;
pub mod dashboard;
pub mod design;
pub mod detached;
pub mod dispatch;
pub mod edit;
pub mod engine;
pub mod events;
pub mod ext;
pub mod fingerprint;
pub mod frontmatter;
pub mod gate;
// Its only users are the Unix-only probe golden tests.
#[cfg(all(test, unix))]
mod golden;
pub mod guard;
pub mod init;
pub mod kit;
pub mod lineedit;
pub mod mcp;
pub mod memory;
pub mod models;
pub mod modes;
pub mod pi;
pub mod profile;
pub mod prompt;
pub mod registry;
pub mod reload;
pub mod remote;
pub mod rpc;
pub mod run;
pub mod runstate;
pub mod sandbox;
pub mod session;
pub mod settings;
pub mod setup;
pub mod shim;
pub mod skills;
pub mod stats;
pub mod stop;
pub mod stream;
pub mod templates;
pub mod text;
#[cfg(feature = "tls")]
pub mod tls;
pub mod tmp;
pub mod topics;
pub mod trust;
pub mod uicheck;
pub mod watch;
pub mod words;
pub mod workspace;
pub mod writeguard;
