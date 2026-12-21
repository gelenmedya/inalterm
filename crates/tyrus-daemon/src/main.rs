//! `tyrus-daemon` executable: headless persistent terminal host.
//!
//! Usage:
//!   tyrus-daemon [--session <name>] [--no-tcp] [--no-auto-exit]

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use tyrus_daemon::{DaemonConfig, start_daemon};

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let mut cfg = DaemonConfig::default();
    let mut it = std::env::args().skip(1).peekable();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--session" => {
                if let Some(s) = it.next() {
                    cfg.session = tyrus_proto::paths::sanitize_session(&s);
                }
            }
            "--no-tcp" => cfg.enable_tcp = false,
            "--no-auto-exit" => cfg.auto_exit_when_empty = false,
            _ if arg.starts_with("--session=") => {
                if let Some(s) = arg.strip_prefix("--session=") {
                    cfg.session = tyrus_proto::paths::sanitize_session(s);
                }
            }
            _ => {}
        }
    }

    match start_daemon(cfg) {
        Ok(handle) => handle.wait(),
        Err(e) => {
            log::error!("tyrus-daemon failed to start: {e}");
            std::process::exit(1);
        }
    }
}
