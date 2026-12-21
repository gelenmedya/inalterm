//! Client-side daemon lifecycle and RPC helpers for the Tyrus GUI window.
//!
//! Automatically starts `tyrus-daemon` detached when enabled, lists/attaches to surviving sessions,
//! persists split layouts inside the daemon, and streams live [`WorkspaceEvent`]s so external
//! agent actions (`tyrus-ctl open`, `rename`, `focus`, `close`) reflect immediately in the UI.

use std::io;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use tyrus_proto::naming::Target;
use tyrus_proto::paths;
use tyrus_proto::protocol::{self, ClientKind, Request, Response, TerminalInfo, TerminalPlacement, WorkspaceEvent};
use tyrus_proto::transport::{connect_session, round_trip};

/// Active daemon session name (from `TYRUS_SESSION` or `"default"`).
pub fn session_name() -> String {
    paths::current_session()
}

/// Ensures `tyrus-daemon` is running for `session` and accepts IPC connections.
/// Returns `true` if a live daemon is reachable.
pub fn ensure_daemon(session: &str) -> bool {
    if connect_session(session, ClientKind::Gui).is_ok() {
        return true;
    }
    let Some(daemon_exe) = find_daemon_exe() else {
        log::info!("tyrus-daemon binary not found next to tyrus; running terminals locally");
        return false;
    };
    let mut cmd = Command::new(&daemon_exe);
    cmd.args(["--session", session])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    if let Err(e) = cmd.spawn() {
        log::warn!("failed to start {}: {e}", daemon_exe.display());
        return false;
    }
    let deadline = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < deadline {
        if connect_session(session, ClientKind::Gui).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    log::warn!("tyrus-daemon did not become ready within 1.5s");
    false
}

fn find_daemon_exe() -> Option<std::path::PathBuf> {
    let exe_name = if cfg!(windows) { "tyrus-daemon.exe" } else { "tyrus-daemon" };
    if let Ok(cur) = std::env::current_exe()
        && let Some(dir) = cur.parent()
    {
        let next = dir.join(exe_name);
        if next.is_file() {
            return Some(next);
        }
    }
    // Also check PATH
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let p = dir.join(exe_name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

pub fn list_terminals(session: &str) -> Vec<TerminalInfo> {
    let Ok(mut s) = connect_session(session, ClientKind::Gui) else {
        return Vec::new();
    };
    match round_trip(&mut s, &Request::ListTerminals { caller_id: None }) {
        Ok(Response::Terminals { terminals }) => terminals,
        _ => Vec::new(),
    }
}

pub fn rename_terminal(session: &str, id: u32, name: Option<String>) -> Result<TerminalInfo, String> {
    let mut s = connect_session(session, ClientKind::Gui).map_err(|e| e.to_string())?;
    match round_trip(&mut s, &Request::RenameTerminal { target: Target::Id(id), name, caller_id: None })
        .map_err(|e| e.to_string())?
    {
        Response::Terminal { terminal } => Ok(terminal),
        Response::Error { message } => Err(message),
        other => Err(format!("unexpected rename reply: {other:?}")),
    }
}

pub fn close_terminal(session: &str, id: u32) {
    let session = session.to_string();
    std::thread::spawn(move || {
        if let Ok(mut s) = connect_session(&session, ClientKind::Gui) {
            let _ = round_trip(&mut s, &Request::CloseTerminal { target: Target::Id(id), caller_id: None });
        }
    });
}

pub fn get_layout(session: &str) -> Option<String> {
    let mut s = connect_session(session, ClientKind::Gui).ok()?;
    match round_trip(&mut s, &Request::GetLayout).ok()? {
        Response::Layout { layout_toml } => layout_toml,
        _ => None,
    }
}

pub fn set_layout(session: &str, layout_toml: String, placements: Vec<TerminalPlacement>) {
    let session = session.to_string();
    std::thread::spawn(move || {
        if let Ok(mut s) = connect_session(&session, ClientKind::Gui) {
            let _ = round_trip(&mut s, &Request::SetLayout { layout_toml, placements });
        }
    });
}

pub fn shutdown_daemon(session: &str) {
    if let Ok(mut s) = connect_session(session, ClientKind::Gui) {
        let _ = round_trip(&mut s, &Request::Shutdown);
    }
}

/// Subscribes to live [`WorkspaceEvent`] broadcasts from `tyrus-daemon`.
pub fn watch_workspace(session: &str) -> io::Result<UnboundedReceiver<WorkspaceEvent>> {
    let mut stream = connect_session(session, ClientKind::Gui)?;
    match round_trip(&mut stream, &Request::WatchEvents { caller_id: None })? {
        Response::Ok => {}
        Response::Error { message } => return Err(io::Error::other(message)),
        other => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unexpected watch reply: {other:?}"))),
    }
    let (tx, rx) = unbounded();
    std::thread::Builder::new()
        .name("tyrus-gui-watch".into())
        .spawn(move || {
            while let Ok(Response::Event(ev)) = protocol::read_json::<Response>(&mut stream) {
                if tx.unbounded_send(ev).is_err() {
                    break;
                }
            }
        })?;
    Ok(rx)
}
