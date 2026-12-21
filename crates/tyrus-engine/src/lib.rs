//! `tyrus-engine`: zero-GUI headless terminal engine shared by `tyrus-daemon` and `tyrus-term`.

#[cfg(windows)]
pub mod conpty;
pub mod engine;
pub mod env;
pub mod osc;
pub mod palette;
pub mod shells;
pub mod status;
pub mod wsl_hook;

pub use engine::{Engine, EngineEvent, GridSize, Launch, Listener, Shared, config, window_size, xtversion};
pub use shells::{ShellProfile, detect_shells, is_wsl_linux_path, launch_command, pick_shell, resolve_default_dir};
