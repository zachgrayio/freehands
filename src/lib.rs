#![warn(missing_docs, clippy::exhaustive_enums, clippy::exhaustive_structs)]
//! Freehands engine and integrations. CLI startup and terminal state live in the binary.
pub mod acp;
pub mod agent;
pub mod auth;
pub mod mcp;
pub mod peer;
mod runtime;
pub mod session;
pub mod shell;
mod storage;
pub mod workspace;

pub use runtime::run;
pub use session::compaction;
pub use storage::{atomic, config, configure, lock, now, replace_config};
