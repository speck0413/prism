//! Core of harness: workspace files, prompt rendering, the backend seam (Claude is the one
//! implemented backend), live sessions, the engine threads and run statistics. Front ends only render.

pub mod advisor;
pub mod agents;
pub mod backend;
pub mod breakdown;
pub mod canary;
pub mod catalogue;
pub mod claude;
pub mod compaction;
pub mod config;
pub mod context;
pub mod council;
pub mod detached;
pub mod dispatch;
pub mod engine;
pub mod ext;
pub mod fingerprint;
pub mod flow;
pub mod frontmatter;
pub mod guard;
pub mod init;
pub mod mcp;
pub mod memory;
pub mod models;
pub mod prompt;
pub mod reload;
pub mod session;
pub mod setup;
pub mod skills;
pub mod stats;
pub mod stream;
pub mod tasks;
pub mod trust;
pub mod watch;
pub mod workflow;
pub mod workspace;
