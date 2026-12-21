//! `tyrus-daemon`: zero-GUI persistent terminal session daemon and agent-to-agent IPC server.
//!
//! Owns the single `alacritty_terminal::Term` + PTY/ConPTY per terminal, serves compact binary
//! viewport snapshots/deltas to attached GPUI windows, and serves JSON control/wait/watch requests
//! to `tyrus-ctl` (CLI and MCP).

pub mod grid_extract;
pub mod server;
pub mod terminal;

pub use server::{DaemonConfig, DaemonHandle, start_daemon};
