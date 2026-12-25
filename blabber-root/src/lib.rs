//! blabber-root: a headless blind relay for many spaces. `main.rs` is a thin
//! CLI over this library; tests and a future API crate use it directly.

pub mod access;
pub mod config;
pub mod daemon;
pub mod log;
#[cfg(feature = "push")]
pub mod push;
pub mod root_node;
pub mod setup;
pub mod space_manager;
