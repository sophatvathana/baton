//! Baton: one desk, two machines, one key.
pub mod actions;
pub mod clip;
pub mod config;
pub mod daemon;
pub mod discovery;
pub mod display;
pub mod hotkey;
pub mod ipc;
pub mod keys;
pub mod net;
pub mod platform;
pub mod proto;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
