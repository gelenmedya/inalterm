//! Ultra-fast WSL2 local bridge (`tyrus-ctl bridge`):
//! listens on a local Linux Unix socket (`wsl-bridge-<session>.sock`), holds ONE persistent
//! upstream connection to the Windows daemon (`tyrus-ctl.exe --stdio-proxy`), and forwards
//! short control RPCs in <0.3 ms without spawning a Windows process per CLI call.
//! Long-lived calls (`wait`, `watch`) use a dedicated upstream connection so fast RPCs never block.
//! Automatically exits after `idle_secs` of inactivity so it leaves 0 MB behind when unused.

use std::io;

#[cfg(unix)]
pub fn run_bridge(session: &str, idle_secs: u64) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use tyrus_proto::paths;
    use tyrus_proto::protocol::{self, ClientKind, PROTOCOL_VERSION, Request, Response};

    use crate::client::CtlConn;

    let win_ctl = std::env::var("TYRUS_CTL")
        .ok()
        .filter(|s| !s.is_empty() && std::path::Path::new(s).is_file())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "TYRUS_CTL is not set or does not point to tyrus-ctl.exe"))?;

    let sock_path = paths::wsl_bridge_socket_path(session);
    if let Some(dir) = sock_path.parent() {
        std::fs::create_dir_all(dir)?;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    if sock_path.exists() {
        if UnixStream::connect(&sock_path).is_ok() {
            return Ok(()); // bridge already running
        }
        let _ = std::fs::remove_file(&sock_path);
    }

    let listener = UnixListener::bind(&sock_path)?;
    let _ = std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600));
    listener.set_nonblocking(true)?;

    let now_sec = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    };
    let last_active = Arc::new(AtomicU64::new(now_sec()));
    let shared_upstream: Arc<Mutex<Option<CtlConn>>> = Arc::new(Mutex::new(None));
    let session_owned = session.to_string();

    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_nonblocking(false);
                last_active.store(now_sec(), Ordering::Relaxed);
                let last_active = last_active.clone();
                let shared_upstream = shared_upstream.clone();
                let win_ctl = win_ctl.clone();
                let session_owned = session_owned.clone();
                std::thread::spawn(move || {
                    // Local handshake
                    let Ok(Request::Hello { client, .. }) = protocol::read_json::<Request>(&mut stream) else {
                        return;
                    };
                    if protocol::write_json(
                        &mut stream,
                        &Response::Hello {
                            session: session_owned.clone(),
                            version: env!("CARGO_PKG_VERSION").into(),
                            protocol_version: PROTOCOL_VERSION,
                        },
                    )
                    .is_err()
                    {
                        return;
                    }
                    while let Ok(req) = protocol::read_json::<Request>(&mut stream) {
                        last_active.store(now_sec(), Ordering::Relaxed);
                        let is_blocking = matches!(req, Request::WaitTerminal { .. } | Request::WatchEvents { .. });
                        if is_blocking {
                            let Ok(mut dedicated) = CtlConn::spawn_proxy(&win_ctl, &session_owned, client) else {
                                let _ = protocol::write_json(
                                    &mut stream,
                                    &Response::Error { message: "failed to connect to Windows daemon".into() },
                                );
                                break;
                            };
                            if dedicated.send(&req).is_err() {
                                break;
                            }
                            if matches!(req, Request::WatchEvents { .. }) {
                                while let Ok(resp) = dedicated.recv() {
                                    last_active.store(now_sec(), Ordering::Relaxed);
                                    if protocol::write_json(&mut stream, &resp).is_err() {
                                        break;
                                    }
                                }
                                break;
                            } else {
                                match dedicated.recv() {
                                    Ok(resp) => {
                                        let _ = protocol::write_json(&mut stream, &resp);
                                    }
                                    Err(_) => break,
                                }
                            }
                        } else {
                            let resp = {
                                let mut guard = shared_upstream.lock().unwrap();
                                if guard.is_none() {
                                    *guard = CtlConn::spawn_proxy(&win_ctl, &session_owned, ClientKind::Cli).ok();
                                }
                                let attempt = guard.as_mut().map(|c| c.request(&req));
                                match attempt {
                                    Some(Ok(r)) => r,
                                    _ => {
                                        // One reconnect attempt if daemon restarted
                                        *guard = CtlConn::spawn_proxy(&win_ctl, &session_owned, ClientKind::Cli).ok();
                                        match guard.as_mut().map(|c| c.request(&req)) {
                                            Some(Ok(r)) => r,
                                            _ => Response::Error { message: "Windows daemon unreachable".into() },
                                        }
                                    }
                                }
                            };
                            if protocol::write_json(&mut stream, &resp).is_err() {
                                break;
                            }
                        }
                    }
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if idle_secs > 0 && now_sec().saturating_sub(last_active.load(Ordering::Relaxed)) >= idle_secs {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                let _ = std::fs::remove_file(&sock_path);
                return Err(e);
            }
        }
    }

    let _ = std::fs::remove_file(&sock_path);
    Ok(())
}

#[cfg(not(unix))]
pub fn run_bridge(_session: &str, _idle_secs: u64) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "tyrus-ctl bridge is only needed inside Linux/WSL (Windows connects directly to Named Pipe)",
    ))
}
