//! Multi-client daemon server: accepts connections on the primary local endpoint (Unix socket or
//! Windows Named Pipe) plus an optional authenticated `127.0.0.1` loopback listener for mirrored WSL2.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use tyrus_proto::naming::{Target, valid_name};
use tyrus_proto::paths::{self, DEFAULT_SESSION, DaemonMeta};
use tyrus_proto::protocol::{self, PROTOCOL_VERSION, Request, Response, WaitResult, WorkspaceEvent};
use tyrus_proto::transport::{IpcListener, IpcStream, bind_loopback_tcp};

use crate::grid_extract;
use crate::terminal::{ManagedTerminal, SpawnParams, ViewerMsg, Waiter, write_viewer_msg};

#[derive(Clone, Debug)]
pub struct DaemonConfig {
    pub session: String,
    /// Bind an ephemeral `127.0.0.1:0` port with a 256-bit auth token (useful for mirrored WSL2).
    pub enable_tcp: bool,
    /// Exit automatically once all opened terminals are closed (zero zombie processes).
    pub auto_exit_when_empty: bool,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            session: DEFAULT_SESSION.into(),
            enable_tcp: cfg!(windows),
            auto_exit_when_empty: true,
        }
    }
}

struct SessionState {
    session: String,
    next_id: u32,
    terminals: BTreeMap<u32, Arc<Mutex<ManagedTerminal>>>,
    layout_toml: Option<String>,
    placements: BTreeMap<u32, tyrus_proto::TerminalPlacement>,
    watchers: Vec<Sender<WorkspaceEvent>>,
    has_ever_opened: bool,
    auto_exit_when_empty: bool,
}

impl SessionState {
    fn resolve(&self, target: &Target, caller_id: Option<u32>) -> Result<u32, String> {
        match target {
            Target::SelfRef => {
                let id = caller_id.ok_or_else(|| "cannot resolve 'self': TYRUS_ID is not set".to_string())?;
                if self.terminals.contains_key(&id) {
                    Ok(id)
                } else {
                    Err(format!("terminal #{id} does not exist"))
                }
            }
            Target::Id(id) => {
                if self.terminals.contains_key(id) {
                    Ok(*id)
                } else {
                    Err(format!("terminal #{id} not found"))
                }
            }
            Target::Name(name) => {
                for (&id, t) in &self.terminals {
                    if let Ok(guard) = t.lock()
                        && guard.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(name))
                    {
                        return Ok(id);
                    }
                }
                Err(format!("no terminal named '{name}'"))
            }
        }
    }

    fn name_in_use(&self, name: &str, except_id: Option<u32>) -> bool {
        self.terminals.iter().any(|(&id, t)| {
            except_id != Some(id)
                && t.lock()
                    .ok()
                    .and_then(|g| g.name.as_deref().map(|n| n.eq_ignore_ascii_case(name)))
                    .unwrap_or(false)
        })
    }

    fn broadcast(&mut self, ev: WorkspaceEvent) {
        self.watchers.retain(|tx| tx.send(ev.clone()).is_ok());
    }
}

struct SharedDaemon {
    state: Mutex<SessionState>,
    shutdown: AtomicBool,
    shutdown_cv: Condvar,
    tcp_token: Option<String>,
}

impl SharedDaemon {
    fn broadcast(&self, ev: WorkspaceEvent) {
        if let Ok(mut st) = self.state.lock() {
            st.broadcast(ev);
        }
    }

    fn trigger_shutdown(&self) {
        if !self.shutdown.swap(true, Ordering::SeqCst) {
            if let Ok(mut st) = self.state.lock() {
                st.broadcast(WorkspaceEvent::ShutdownRequested);
                // Drop all terminals so child PTYs shut down cleanly
                st.terminals.clear();
                st.watchers.clear();
            }
            self.shutdown_cv.notify_all();
        }
    }
}

/// Handle to a running daemon instance (used by `main` and integration tests).
pub struct DaemonHandle {
    pub meta: DaemonMeta,
    shared: Arc<SharedDaemon>,
}

impl DaemonHandle {
    /// Blocks until the daemon shuts down.
    pub fn wait(&self) {
        let mut st = self.shared.state.lock().unwrap();
        while !self.shared.shutdown.load(Ordering::SeqCst) {
            st = self.shared.shutdown_cv.wait(st).unwrap();
        }
        DaemonMeta::remove(&self.meta.session);
    }

    /// Requests clean shutdown.
    pub fn shutdown(&self) {
        self.shared.trigger_shutdown();
        DaemonMeta::remove(&self.meta.session);
    }
}

impl Drop for DaemonHandle {
    fn drop(&mut self) {
        if self.shared.shutdown.load(Ordering::SeqCst) {
            DaemonMeta::remove(&self.meta.session);
        }
    }
}

/// Starts `tyrus-daemon` listeners on background threads and writes its discovery metadata file.
pub fn start_daemon(cfg: DaemonConfig) -> io::Result<DaemonHandle> {
    let session = paths::sanitize_session(&cfg.session);
    let (listener, endpoint) = IpcListener::bind(&session)?;

    let (tcp_listener, tcp_port, tcp_token) = if cfg.enable_tcp {
        match bind_loopback_tcp() {
            Ok((l, port)) => (Some(l), Some(port), Some(paths::generate_token())),
            Err(e) => {
                log::warn!("loopback TCP listener could not bind: {e}");
                (None, None, None)
            }
        }
    } else {
        (None, None, None)
    };

    let meta = DaemonMeta {
        pid: std::process::id(),
        session: session.clone(),
        version: env!("CARGO_PKG_VERSION").into(),
        endpoint,
        tcp_port,
        tcp_token: tcp_token.clone(),
    };
    meta.save()?;

    let shared = Arc::new(SharedDaemon {
        state: Mutex::new(SessionState {
            session: session.clone(),
            next_id: 1,
            terminals: BTreeMap::new(),
            layout_toml: None,
            placements: BTreeMap::new(),
            watchers: Vec::new(),
            has_ever_opened: false,
            auto_exit_when_empty: cfg.auto_exit_when_empty,
        }),
        shutdown: AtomicBool::new(false),
        shutdown_cv: Condvar::new(),
        tcp_token,
    });

    // Primary local IPC accept loop
    {
        let shared = shared.clone();
        std::thread::Builder::new().name("tyrus-daemon-ipc".into()).spawn(move || {
            let listener = listener;
            while !shared.shutdown.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok(stream) => {
                        let shared = shared.clone();
                        let _ = std::thread::Builder::new()
                            .name("tyrus-daemon-conn".into())
                            .spawn(move || handle_connection(stream, shared, false));
                    }
                    Err(e) => {
                        if shared.shutdown.load(Ordering::SeqCst) {
                            break;
                        }
                        log::warn!("accept failed: {e}");
                        std::thread::sleep(Duration::from_millis(25));
                    }
                }
            }
        })?;
    }

    // Optional authenticated loopback TCP accept loop (for mirrored WSL2)
    if let Some(tcp) = tcp_listener {
        let shared = shared.clone();
        std::thread::Builder::new().name("tyrus-daemon-tcp".into()).spawn(move || {
            for incoming in tcp.incoming() {
                if shared.shutdown.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(stream) = incoming {
                    let _ = stream.set_nodelay(true);
                    let shared = shared.clone();
                    let _ = std::thread::Builder::new()
                        .name("tyrus-daemon-tcp-conn".into())
                        .spawn(move || handle_connection(IpcStream::Tcp(stream), shared, true));
                }
            }
        })?;
    }

    Ok(DaemonHandle { meta, shared })
}

fn handle_connection(mut stream: IpcStream, shared: Arc<SharedDaemon>, require_token: bool) {
    // Expect Hello first
    let Ok(Request::Hello { token, protocol_version, .. }) = protocol::read_json::<Request>(&mut stream) else {
        return;
    };
    if protocol_version != PROTOCOL_VERSION {
        let _ = protocol::write_json(
            &mut stream,
            &Response::Error {
                message: format!("protocol mismatch: client={protocol_version}, daemon={PROTOCOL_VERSION}"),
            },
        );
        return;
    }
    if require_token {
        let ok = shared.tcp_token.as_deref().is_some_and(|expected| token.as_deref() == Some(expected));
        if !ok {
            let _ = protocol::write_json(&mut stream, &Response::Error { message: "unauthorized token".into() });
            return;
        }
    }
    let session = shared.state.lock().unwrap().session.clone();
    if protocol::write_json(
        &mut stream,
        &Response::Hello { session, version: env!("CARGO_PKG_VERSION").into(), protocol_version: PROTOCOL_VERSION },
    )
    .is_err()
    {
        return;
    }

    // Request loop
    while !shared.shutdown.load(Ordering::SeqCst) {
        let req = match protocol::read_json::<Request>(&mut stream) {
            Ok(r) => r,
            Err(_) => break,
        };
        match req {
            Request::WatchEvents { .. } => {
                run_watch_stream(&mut stream, &shared);
                return;
            }
            Request::AttachTerminal { id, cols, rows, cell_px, theme } => {
                run_attach_stream(stream, shared, id, cols, rows, cell_px, theme);
                return;
            }
            Request::WaitTerminal { target, caller_id, until, pattern, timeout_ms, since_seq, tail_lines } => {
                let resp = handle_wait(&shared, &target, caller_id, until, pattern, timeout_ms, since_seq, tail_lines);
                if protocol::write_json(&mut stream, &resp).is_err() {
                    return;
                }
            }
            other => {
                let is_shutdown = matches!(other, Request::Shutdown);
                let resp = handle_control(&shared, other);
                let _ = protocol::write_json(&mut stream, &resp);
                if is_shutdown {
                    shared.trigger_shutdown();
                    return;
                }
            }
        }
    }
}

fn handle_control(shared: &Arc<SharedDaemon>, req: Request) -> Response {
    match req {
        Request::Ping => Response::Pong,
        Request::ListTerminals { caller_id } => {
            let st = shared.state.lock().unwrap();
            let terminals = st
                .terminals
                .values()
                .filter_map(|t| {
                    t.lock().ok().map(|g| {
                        let mut info = g.info(caller_id);
                        if let Some(p) = st.placements.get(&info.id) {
                            info.pane = Some(p.pane.clone());
                            info.visible = p.visible;
                            info.focused = p.focused;
                        }
                        info
                    })
                })
                .collect();
            Response::Terminals { terminals }
        }
        Request::WhoAmI { caller_id } => {
            let st = shared.state.lock().unwrap();
            match st.terminals.get(&caller_id) {
                Some(t) => {
                    let mut info = t.lock().unwrap().info(Some(caller_id));
                    if let Some(p) = st.placements.get(&info.id) {
                        info.pane = Some(p.pane.clone());
                        info.visible = p.visible;
                        info.focused = p.focused;
                    }
                    Response::Terminal { terminal: info }
                }
                None => Response::Error { message: format!("terminal #{caller_id} not found") },
            }
        }
        Request::OpenTerminal {
            name,
            cwd,
            shell,
            command,
            split,
            cols,
            rows,
            cell_px,
            scrollback,
            env,
            origin_id,
            focus,
            theme,
            from_gui,
        } => {
            let clean_name = match name {
                Some(n) => match valid_name(&n) {
                    Ok(v) => Some(v),
                    Err(e) => return Response::Error { message: e },
                },
                None => None,
            };
            let (id, session) = {
                let mut st = shared.state.lock().unwrap();
                if let Some(ref n) = clean_name
                    && st.name_in_use(n, None)
                {
                    return Response::Error { message: format!("a terminal named '{n}' already exists") };
                }
                let id = st.next_id;
                st.next_id += 1;
                (id, st.session.clone())
            };
            let b_shared = shared.clone();
            let broadcast = Arc::new(move |ev: WorkspaceEvent| b_shared.broadcast(ev));
            let params = SpawnParams {
                id,
                session,
                name: clean_name,
                shell,
                cwd: cwd.map(PathBuf::from),
                command,
                cols: cols.unwrap_or(100),
                rows: rows.unwrap_or(30),
                cell_px: cell_px.unwrap_or((9, 18)),
                scrollback: scrollback.unwrap_or(10_000),
                env,
                theme,
            };
            match ManagedTerminal::spawn(params, broadcast) {
                Ok(term) => {
                    let info = term.lock().unwrap().info(origin_id);
                    let mut st = shared.state.lock().unwrap();
                    st.terminals.insert(id, term);
                    st.has_ever_opened = true;
                    st.broadcast(WorkspaceEvent::Opened {
                        terminal: info.clone(),
                        split,
                        origin_id,
                        focus,
                        from_gui,
                    });
                    Response::Terminal { terminal: info }
                }
                Err(e) => Response::Error { message: format!("failed to spawn terminal: {e}") },
            }
        }
        Request::RenameTerminal { target, name, caller_id } => {
            let clean_name = match name {
                Some(n) => match valid_name(&n) {
                    Ok(v) => Some(v),
                    Err(e) => return Response::Error { message: e },
                },
                None => None,
            };
            let mut st = shared.state.lock().unwrap();
            let id = match st.resolve(&target, caller_id) {
                Ok(id) => id,
                Err(e) => return Response::Error { message: e },
            };
            if let Some(ref n) = clean_name
                && st.name_in_use(n, Some(id))
            {
                return Response::Error { message: format!("a terminal named '{n}' already exists") };
            }
            let term = st.terminals.get(&id).unwrap().clone();
            let info = {
                let mut g = term.lock().unwrap();
                g.name = clean_name.clone();
                g.push_event_to_viewers(tyrus_proto::TerminalEventMsg::Renamed { name: clean_name.clone() });
                g.info(caller_id)
            };
            st.broadcast(WorkspaceEvent::Renamed { id, name: clean_name });
            Response::Terminal { terminal: info }
        }
        Request::SendInput { target, caller_id, text, raw_bytes, enter, paste } => {
            let term = {
                let st = shared.state.lock().unwrap();
                let id = match st.resolve(&target, caller_id) {
                    Ok(id) => id,
                    Err(e) => return Response::Error { message: e },
                };
                st.terminals.get(&id).unwrap().clone()
            };
            let g = term.lock().unwrap();
            g.write_input(text.as_deref(), raw_bytes.as_deref(), enter, paste);
            Response::Ok
        }
        Request::ReadOutput { target, caller_id, lines, since_seq, include_ansi, visible_only } => {
            let term = {
                let st = shared.state.lock().unwrap();
                let id = match st.resolve(&target, caller_id) {
                    Ok(id) => id,
                    Err(e) => return Response::Error { message: e },
                };
                st.terminals.get(&id).unwrap().clone()
            };
            let g = term.lock().unwrap();
            Response::Read(g.read_output(lines.unwrap_or(200), since_seq, include_ansi, visible_only))
        }
        Request::FocusTerminal { target, caller_id } => {
            let mut st = shared.state.lock().unwrap();
            let id = match st.resolve(&target, caller_id) {
                Ok(id) => id,
                Err(e) => return Response::Error { message: e },
            };
            st.broadcast(WorkspaceEvent::Focused { id });
            Response::Ok
        }
        Request::CloseTerminal { target, caller_id } => {
            let should_exit = {
                let mut st = shared.state.lock().unwrap();
                let id = match st.resolve(&target, caller_id) {
                    Ok(id) => id,
                    Err(e) => return Response::Error { message: e },
                };
                let name = st.terminals.remove(&id).and_then(|t| t.lock().ok().and_then(|g| g.name.clone()));
                st.placements.remove(&id);
                st.broadcast(WorkspaceEvent::Closed { id, name });
                st.auto_exit_when_empty && st.has_ever_opened && st.terminals.is_empty()
            };
            if should_exit {
                let s = shared.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(50));
                    s.trigger_shutdown();
                });
            }
            Response::Ok
        }
        Request::GetLayout => {
            let layout_toml = shared.state.lock().unwrap().layout_toml.clone();
            Response::Layout { layout_toml }
        }
        Request::SetLayout { layout_toml, placements } => {
            let mut st = shared.state.lock().unwrap();
            st.layout_toml = Some(layout_toml);
            st.placements = placements.into_iter().map(|p| (p.id, p)).collect();
            Response::Ok
        }
        Request::DetachAll => {
            shared.broadcast(WorkspaceEvent::DetachRequested);
            Response::Ok
        }
        Request::Shutdown => Response::Ok,
        // Direct single-shot terminal mutations (outside attach stream)
        Request::WriteBytes { id, bytes } => {
            if let Some(t) = shared.state.lock().unwrap().terminals.get(&id).cloned() {
                t.lock().unwrap().engine.write(bytes);
                Response::Ok
            } else {
                Response::Error { message: format!("terminal #{id} not found") }
            }
        }
        Request::ResizeTerminal { id, cols, rows, cell_px } => {
            if let Some(t) = shared.state.lock().unwrap().terminals.get(&id).cloned() {
                t.lock().unwrap().resize(cols, rows, cell_px);
                Response::Ok
            } else {
                Response::Error { message: format!("terminal #{id} not found") }
            }
        }
        Request::ClearTerminal { id } => {
            if let Some(t) = shared.state.lock().unwrap().terminals.get(&id).cloned() {
                t.lock().unwrap().clear();
                Response::Ok
            } else {
                Response::Error { message: format!("terminal #{id} not found") }
            }
        }
        Request::RestartTerminal { id } => {
            if let Some(t) = shared.state.lock().unwrap().terminals.get(&id).cloned() {
                let b_shared = shared.clone();
                let broadcast = Arc::new(move |ev: WorkspaceEvent| b_shared.broadcast(ev));
                match ManagedTerminal::restart(&t, broadcast) {
                    Ok(()) => Response::Ok,
                    Err(e) => Response::Error { message: e.to_string() },
                }
            } else {
                Response::Error { message: format!("terminal #{id} not found") }
            }
        }
        other => Response::Error { message: format!("unsupported request in control mode: {other:?}") },
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_wait(
    shared: &Arc<SharedDaemon>,
    target: &Target,
    caller_id: Option<u32>,
    until: Vec<tyrus_proto::WaitCondition>,
    pattern: Option<String>,
    timeout_ms: u64,
    since_seq: Option<u64>,
    tail_lines: usize,
) -> Response {
    let term = {
        let st = shared.state.lock().unwrap();
        let id = match st.resolve(target, caller_id) {
            Ok(id) => id,
            Err(e) => return Response::Error { message: e },
        };
        st.terminals.get(&id).unwrap().clone()
    };

    let (tx, rx) = mpsc::channel();
    {
        let mut g = term.lock().unwrap();
        let seq_floor = since_seq.unwrap_or(0);
        if let Some(trigger) = g.check_wait_now(&until, pattern.as_deref(), seq_floor) {
            let tail = g.read_output(tail_lines, None, false, false).text;
            return Response::Wait(WaitResult {
                id: g.id,
                name: g.name.clone(),
                trigger,
                timed_out: false,
                status: g.status.summary_info(),
                output_seq: g.output_seq,
                tail,
            });
        }
        g.waiters.push(Waiter { until, pattern, since_seq: seq_floor, tail_lines, tx });
    }

    match rx.recv_timeout(Duration::from_millis(timeout_ms.max(1))) {
        Ok(res) => Response::Wait(res),
        Err(_) => {
            let g = term.lock().unwrap();
            let tail = g.read_output(tail_lines, None, false, false).text;
            Response::Wait(WaitResult {
                id: g.id,
                name: g.name.clone(),
                trigger: "timeout".into(),
                timed_out: true,
                status: g.status.summary_info(),
                output_seq: g.output_seq,
                tail,
            })
        }
    }
}

fn run_watch_stream(stream: &mut IpcStream, shared: &Arc<SharedDaemon>) {
    let (tx, rx) = mpsc::channel();
    {
        let mut st = shared.state.lock().unwrap();
        st.watchers.push(tx);
    }
    if protocol::write_json(stream, &Response::Ok).is_err() {
        return;
    }
    for ev in rx {
        if protocol::write_json(stream, &Response::Event(ev)).is_err() {
            break;
        }
    }
}

fn run_attach_stream(
    mut stream: IpcStream,
    shared: Arc<SharedDaemon>,
    id: u32,
    cols: u16,
    rows: u16,
    cell_px: (u16, u16),
    theme: Option<tyrus_proto::PaletteRgb>,
) {
    let Some(term) = shared.state.lock().unwrap().terminals.get(&id).cloned() else {
        let _ = protocol::write_json(&mut stream, &Response::Error { message: format!("terminal #{id} not found") });
        return;
    };

    let Ok(mut writer_stream) = stream.try_clone() else {
        let _ = protocol::write_json(&mut stream, &Response::Error { message: "failed to clone IPC stream".into() });
        return;
    };

    let (tx, rx) = mpsc::channel::<ViewerMsg>();
    let (viewer_id, info) = {
        let mut g = term.lock().unwrap();
        if let Some(t) = theme {
            g.set_theme(t);
        }
        if cols >= 2 && rows >= 1 {
            let cur = g.engine.size();
            if cur.cols != cols as usize || cur.rows != rows as usize {
                g.resize(cols, rows, cell_px);
            }
        }
        let info = g.info(None);
        let vid = g.add_viewer(tx.clone(), 0, rows as usize);
        (vid, info)
    };

    // Send initial terminal info first, then writer thread pumps ViewportFrames and TermEvents
    if protocol::write_json(&mut writer_stream, &Response::Terminal { terminal: info }).is_err() {
        term.lock().unwrap().remove_viewer(viewer_id);
        return;
    }

    let writer_handle = std::thread::Builder::new()
        .name(format!("tyrus-daemon-vwrite-{id}"))
        .spawn(move || {
            for msg in rx {
                if write_viewer_msg(&mut writer_stream, msg).is_err() {
                    break;
                }
            }
        })
        .ok();

    // Reader loop on main connection thread: receives input, resize, scroll, search, copy, hover queries
    while !shared.shutdown.load(Ordering::SeqCst) {
        let req = match protocol::read_json::<Request>(&mut stream) {
            Ok(r) => r,
            Err(_) => break,
        };
        match req {
            Request::DetachTerminal { .. } => break,
            Request::WriteBytes { bytes, .. } => {
                term.lock().unwrap().engine.write(bytes);
            }
            Request::ResizeTerminal { cols, rows, cell_px, .. } => {
                term.lock().unwrap().resize(cols, rows, cell_px);
            }
            Request::ScrollTerminal { display_offset, .. } => {
                term.lock().unwrap().update_viewer_scroll(viewer_id, display_offset);
            }
            Request::SetFocus { focused, .. } => {
                term.lock().unwrap().set_focus(focused);
            }
            Request::SetTheme { theme, .. } => {
                term.lock().unwrap().set_theme(theme);
            }
            Request::SetOptions { scrollback, cursor_shape, cursor_blinking, .. } => {
                term.lock().unwrap().set_options(scrollback, cursor_shape, cursor_blinking);
            }
            Request::ClearTerminal { .. } => {
                term.lock().unwrap().clear();
            }
            Request::RestartTerminal { .. } => {
                let b_shared = shared.clone();
                let broadcast = Arc::new(move |ev: WorkspaceEvent| b_shared.broadcast(ev));
                let _ = ManagedTerminal::restart(&term, broadcast);
            }
            Request::GetViewport { display_offset, rows, .. } => {
                let frame = {
                    let g = term.lock().unwrap();
                    let win32 = g.engine.shared.win32_input.load(Ordering::Relaxed);
                    let mut t = g.engine.term.lock();
                    grid_extract::extract_viewport(id, g.output_seq, &mut t, display_offset, rows, win32, true, false)
                };
                let _ = tx.send(ViewerMsg::Viewport(frame));
            }
            Request::SearchTerminal { request_id, query, from_line, from_col, forward, visible_top, visible_rows, .. } => {
                let (current, visible) = {
                    let g = term.lock().unwrap();
                    let t = g.engine.term.lock();
                    grid_extract::search_term(&t, &query, from_line, from_col, forward, visible_top, visible_rows)
                };
                let _ = tx.send(ViewerMsg::Response(Response::SearchResult { request_id, current, visible }));
            }
            Request::GetTextRange { request_id, start_line, start_col, end_line, end_col, block, .. } => {
                let text = {
                    let g = term.lock().unwrap();
                    let t = g.engine.term.lock();
                    grid_extract::extract_text_range(&t, start_line, start_col, end_line, end_col, block)
                };
                let _ = tx.send(ViewerMsg::Response(Response::TextRange { request_id, text }));
            }
            Request::GetLineAround { request_id, line, col, .. } => {
                let result = {
                    let g = term.lock().unwrap();
                    let t = g.engine.term.lock();
                    grid_extract::extract_line_around(&t, line, col)
                };
                let _ = tx.send(ViewerMsg::Response(Response::LineAroundResult { request_id, result }));
            }
            _ => {}
        }
    }

    term.lock().unwrap().remove_viewer(viewer_id);
    drop(tx);
    if let Some(h) = writer_handle {
        let _ = h.join();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use tyrus_proto::protocol::{ClientKind, Frame, WaitCondition};
    use tyrus_proto::transport::{connect_local_endpoint, handshake, round_trip};

    static TEST_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_session(tag: &str) -> String {
        let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        format!("test-{tag}-{}-{n}", std::process::id())
    }

    fn connect(meta: &DaemonMeta, kind: ClientKind) -> IpcStream {
        let mut s = connect_local_endpoint(&meta.endpoint).unwrap();
        handshake(&mut s, kind, None).unwrap();
        s
    }

    #[test]
    fn named_terminals_talk_read_delta_wait_and_persist_across_detach() {
        let cfg = DaemonConfig {
            session: unique_session("agents"),
            enable_tcp: false,
            auto_exit_when_empty: false,
        };
        let handle = start_daemon(cfg).unwrap();
        let mut ctl = connect(&handle.meta, ClientKind::Cli);

        // 1. Open terminal 1 named "backend" and terminal 2 unnamed (stays #2)
        let r1 = round_trip(
            &mut ctl,
            &Request::OpenTerminal {
                name: Some("backend".into()),
                cwd: None,
                shell: None,
                command: Some(vec!["/bin/sh".into()]),
                split: None,
                cols: Some(80),
                rows: Some(24),
                cell_px: None,
                scrollback: Some(500),
                env: vec![],
                origin_id: None,
                focus: false,
                theme: None,
                from_gui: false,
            },
        )
        .unwrap();
        let t1 = match r1 {
            Response::Terminal { terminal } => terminal,
            other => panic!("expected Terminal, got {other:?}"),
        };
        assert_eq!(t1.id, 1);
        assert_eq!(t1.name.as_deref(), Some("backend"));

        let r2 = round_trip(
            &mut ctl,
            &Request::OpenTerminal {
                name: None,
                cwd: None,
                shell: None,
                command: Some(vec!["/bin/sh".into()]),
                split: None,
                cols: Some(80),
                rows: Some(24),
                cell_px: None,
                scrollback: Some(500),
                env: vec![],
                origin_id: None,
                focus: false,
                theme: None,
                from_gui: false,
            },
        )
        .unwrap();
        let t2 = match r2 {
            Response::Terminal { terminal } => terminal,
            other => panic!("expected Terminal, got {other:?}"),
        };
        assert_eq!(t2.id, 2);
        assert_eq!(t2.name, None);

        // 2. Rename terminal #2 to "reviewer" and verify duplicate name is rejected
        let ren = round_trip(
            &mut ctl,
            &Request::RenameTerminal { target: Target::Id(2), name: Some("reviewer".into()), caller_id: None },
        )
        .unwrap();
        assert!(matches!(ren, Response::Terminal { terminal } if terminal.name.as_deref() == Some("reviewer")));

        let dup = round_trip(
            &mut ctl,
            &Request::RenameTerminal { target: Target::Id(2), name: Some("BACKEND".into()), caller_id: None },
        )
        .unwrap();
        assert!(matches!(dup, Response::Error { .. }), "duplicate case-insensitive name must fail");

        // 3. Backend sends a command to Reviewer by name and verifies TYRUS_ID env var + pattern wait
        let resp = round_trip(
            &mut ctl,
            &Request::SendInput {
                target: Target::Name("reviewer".into()),
                caller_id: Some(1),
                text: Some("echo HELLO_FROM_TYRUS_ID=$TYRUS_ID".into()),
                raw_bytes: None,
                enter: true,
                paste: false,
            },
        )
        .unwrap();
        assert!(matches!(resp, Response::Ok));

        let wait = round_trip(
            &mut ctl,
            &Request::WaitTerminal {
                target: Target::Name("reviewer".into()),
                caller_id: Some(1),
                until: vec![],
                pattern: Some("HELLO_FROM_TYRUS_ID=2".into()),
                timeout_ms: 5000,
                since_seq: None,
                tail_lines: 20,
            },
        )
        .unwrap();
        let seq_after_first = match wait {
            Response::Wait(w) => {
                assert!(!w.timed_out, "expected match, got tail: {}", w.tail);
                assert_eq!(w.trigger, "match");
                assert!(w.tail.contains("HELLO_FROM_TYRUS_ID=2"));
                w.output_seq
            }
            other => panic!("unexpected: {other:?}"),
        };

        // 4. Test OSC 7501 status event-driven wait (working -> done)
        round_trip(
            &mut ctl,
            &Request::SendInput {
                target: Target::Name("backend".into()),
                caller_id: Some(2),
                text: Some(r#"printf '\033]7501;state=working:progress=50\007'; sleep 0.1; printf '\033]7501;state=done\007'"#.into()),
                raw_bytes: None,
                enter: true,
                paste: false,
            },
        )
        .unwrap();
        let wait_done = round_trip(
            &mut ctl,
            &Request::WaitTerminal {
                target: Target::Name("backend".into()),
                caller_id: Some(2),
                until: vec![WaitCondition::Done],
                pattern: None,
                timeout_ms: 5000,
                since_seq: None,
                tail_lines: 10,
            },
        )
        .unwrap();
        match wait_done {
            Response::Wait(w) => {
                assert!(!w.timed_out, "expected OSC 7501 done trigger");
                assert_eq!(w.trigger, "done");
                assert_eq!(w.status.state, tyrus_proto::StatusKind::Done);
            }
            other => panic!("unexpected: {other:?}"),
        }

        // 5. Delta read (`since_seq`) only returns new output after seq_after_first
        round_trip(
            &mut ctl,
            &Request::SendInput {
                target: Target::Name("reviewer".into()),
                caller_id: Some(1),
                text: Some("echo SECOND_DELTA_MARKER".into()),
                raw_bytes: None,
                enter: true,
                paste: false,
            },
        )
        .unwrap();
        let _ = round_trip(
            &mut ctl,
            &Request::WaitTerminal {
                target: Target::Name("reviewer".into()),
                caller_id: Some(1),
                until: vec![],
                pattern: Some("SECOND_DELTA_MARKER".into()),
                timeout_ms: 5000,
                since_seq: Some(seq_after_first),
                tail_lines: 10,
            },
        )
        .unwrap();
        let delta = round_trip(
            &mut ctl,
            &Request::ReadOutput {
                target: Target::Name("reviewer".into()),
                caller_id: Some(1),
                lines: Some(50),
                since_seq: Some(seq_after_first),
                include_ansi: false,
                visible_only: false,
            },
        )
        .unwrap();
        match delta {
            Response::Read(r) => {
                assert!(r.text.contains("SECOND_DELTA_MARKER"), "delta text: {}", r.text);
                assert!(!r.text.contains("HELLO_FROM_TYRUS_ID=2"), "delta should not repeat old lines: {}", r.text);
            }
            other => panic!("unexpected: {other:?}"),
        }

        // 6. GUI Attach -> Detach -> Re-attach persistence test (zero double emulation!)
        {
            let mut gui1 = connect(&handle.meta, ClientKind::Gui);
            protocol::write_json(
                &mut gui1,
                &Request::AttachTerminal { id: 2, cols: 80, rows: 24, cell_px: (9, 18), theme: None },
            )
            .unwrap();
            let info_reply: Response = protocol::read_json(&mut gui1).unwrap();
            assert!(matches!(info_reply, Response::Terminal { terminal } if terminal.name.as_deref() == Some("reviewer")));
            let first_frame = protocol::read_frame(&mut gui1).unwrap();
            match first_frame {
                Frame::Viewport(vf) => {
                    assert!(vf.full);
                    assert_eq!(vf.id, 2);
                    assert_eq!(vf.cols, 80);
                    assert_eq!(vf.rows, 24);
                }
                other => panic!("expected Viewport frame, got {other:?}"),
            }
            // Detach gui1 (drop connection)
            let _ = protocol::write_json(&mut gui1, &Request::DetachTerminal { id: 2 });
        }

        // Re-attach with brand new gui2 -> terminal #2 and its output are still alive!
        {
            let mut gui2 = connect(&handle.meta, ClientKind::Gui);
            protocol::write_json(
                &mut gui2,
                &Request::AttachTerminal { id: 2, cols: 80, rows: 24, cell_px: (9, 18), theme: None },
            )
            .unwrap();
            let info_reply: Response = protocol::read_json(&mut gui2).unwrap();
            assert!(matches!(info_reply, Response::Terminal { terminal } if terminal.id == 2 && terminal.name.as_deref() == Some("reviewer")));
            let frame = protocol::read_frame(&mut gui2).unwrap();
            let Frame::Viewport(vf) = frame else { panic!("expected Viewport") };
            let flat: String = vf
                .updates
                .iter()
                .map(|row| row.cells.iter().map(|c| c.c).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(flat.contains("SECOND_DELTA_MARKER"), "re-attached viewport kept terminal output:\n{flat}");
        }

        handle.shutdown();
    }
}
