//! Core of harness: workspace files, prompt rendering, the Claude call, stream parsing,
//! the engine thread and run statistics. Front ends only render.

pub mod agents;
pub mod claude;
pub mod config;
pub mod engine;
pub mod frontmatter;
pub mod init;
pub mod mcp;
pub mod prompt;
pub mod skills;
pub mod stats;
pub mod stream;
pub mod workspace;
