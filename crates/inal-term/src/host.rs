//! The session host: a small background process (`inalterm --session-host`) that owns the pseudoterminals and the
//! shells in them, so a window can go away and a new one take the sessions over. inalterm updates this way without
//! ending a running program: the window detaches its sessions, the update replaces and restarts inalterm, and the new
//! window attaches to them again.
//!
//! The host runs from a copy outside the install folder (`%LOCALAPPDATA%\inalterm-host\<build>` on Windows,
//! `~/Library/Application Support/inalterm/host/<build>` on macOS), because an update replaces the app. One host serves
//! a user (and on Windows a logon session), at a named pipe (Windows, see `win`) or a Unix domain socket (see `unix`)
//! only that user can open. It ends a few seconds after its last session.
//!
//! Each session is one connection, framed both ways (`kind: u8, length: u32 LE, payload`):
//! - to the host: `Spawn` (first; JSON), `Attach` (first; the id), `Watch` (first; the id) or `List` (first), then
//!   `Input`, `Resize`, `Meta` (JSON), `Viewer` (a watcher's: its device name, empty for none), `Detach`, `Close`;
//! - from the host: `Ready` (the id), `Replay` (the state and recent output, once), `Output`, `Size`, `ViewerIs` (to
//!   the owner: the device looking now, empty for none), `Exit`, `Error`; `Listed` (JSON, to `List` only, and the host
//!   closes).
//!
//! A connection that ends without `Detach` closes its session: a closed window ends its shells as before. After
//! `Detach` the session waits the time asked for a window to attach, then ends.
//!
//! A session has one owner (the connection that spawned or attached it) and any number of watchers (`Watch`): another
//! device looking at the same shell. Output and size reports go to all of them, input and resizes from any apply, and
//! a watcher going away never closes the session.
//!
//! This file is the part both platforms share: the frames, the session table and its rules. The transport and the
//! pseudoterminal are in `win` and `unix`, behind the same functions.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::replay::Replay;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod win;
#[cfg(unix)]
use unix as sys;
#[cfg(windows)]
use win as sys;

pub use sys::{elevated, is_host_copy, list, run};
use sys::{Conn, Frames, Pty, connect};

/// Bumped when the frames change: a window then starts a host of its own kind next to an older one.
const PROTOCOL: u32 = 2;
/// The most recent output a session keeps for a window that attaches.
const REPLAY_BYTES: usize = 4 * 1024 * 1024;
/// The longest frame accepted.
const MAX_FRAME: usize = 64 * 1024 * 1024;
/// How long the host lives with no session.
const IDLE_EXIT: Duration = Duration::from_secs(15);
/// The argument that runs inalterm as the host.
pub const ARG: &str = "--session-host";

// frames to the host
const SPAWN: u8 = 1;
const ATTACH: u8 = 2;
const INPUT: u8 = 3;
const RESIZE: u8 = 4;
const DETACH: u8 = 5;
const CLOSE: u8 = 6;
const WATCH: u8 = 7;
const META: u8 = 8;
const LIST: u8 = 9;
const VIEWER: u8 = 10;
// frames from the host
const READY: u8 = 64;
const REPLAY: u8 = 65;
const OUTPUT: u8 = 66;
const EXIT: u8 = 67;
const ERROR: u8 = 68;
const LISTED: u8 = 69;
const SIZE: u8 = 70;
const VIEWER_IS: u8 = 71;

/// What a window asks the host to start.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpawnRequest {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub cols: u16,
    pub rows: u16,
}

/// What a window tells the host about a session, for the devices that list it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SessionMeta {
    pub title: String,
    pub tab_name: Option<String>,
    pub shell: String,
    pub window: u64,
    pub tab: u64,
    pub pane: u64,
    /// "", "working", "waiting" or "done".
    pub status: String,
    /// The device looking at it, when one does (set by the host from a watcher's `Viewer`, never by a window).
    pub viewer: Option<String>,
}

/// A live session as `list` reports it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SessionInfo {
    /// As `Remote::session_ref` writes it, so `watch` takes it.
    pub session: String,
    pub meta: SessionMeta,
    pub cols: u16,
    pub rows: u16,
    pub watchers: u16,
}

/// A wait with no end (`INFINITE` on Windows).
const FOREVER: u32 = u32::MAX;

/// This build's name: its version, size and time, as the host folder and the pipe spell it.
pub fn build() -> String {
    static B: OnceLock<String> = OnceLock::new();
    B.get_or_init(|| {
        let exe = std::env::current_exe().ok();
        let meta = exe.as_ref().and_then(|e| std::fs::metadata(e).ok());
        let stamp = meta.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        format!("{}-{:x}-{:x}", env!("CARGO_PKG_VERSION"), meta.map_or(0, |m| m.len()), stamp)
    })
    .clone()
}

/// A session as a layout saves it: the build of the host that runs it, and its id there.
pub fn session_ref(build: &str, id: u64) -> String {
    format!("{build}#{id}")
}

fn parse_ref(r: &str) -> Option<(&str, u64)> {
    let (build, id) = r.rsplit_once('#')?;
    let ok = !build.is_empty() && build.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'));
    ok.then_some(())?;
    Some((build, id.parse().ok()?))
}

/// One frame: its kind and payload.
pub struct Frame {
    pub kind: u8,
    pub payload: Vec<u8>,
}

/// Takes the first whole frame off `buf`, if one is there.
fn take_frame(buf: &mut Vec<u8>) -> io::Result<Option<Frame>> {
    if buf.len() < 5 {
        return Ok(None);
    }
    let len = u32::from_le_bytes(buf[1..5].try_into().unwrap()) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    if buf.len() < 5 + len {
        return Ok(None);
    }
    let kind = buf[0];
    let payload = buf[5..5 + len].to_vec();
    buf.drain(..5 + len);
    Ok(Some(Frame { kind, payload }))
}

impl Conn {
    fn send(&self, kind: u8, payload: &[u8]) -> io::Result<()> {
        let mut frame = Vec::with_capacity(5 + payload.len());
        frame.push(kind);
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(payload);
        self.write_all(&frame)
    }
}

// ---- the window's side ---------------------------------------------------------------------------------------------

// ---- the window's side ---------------------------------------------------------------------------------------------

/// A session in the host, as a window holds it.
pub struct Remote {
    pub id: u64,
    /// The build of the host that runs it.
    pub build: String,
    /// PID of the shell process inside the host (0 when talking to an older host).
    pub pid: u32,
    conn: Arc<Conn>,
}

impl Remote {
    /// What a layout saves to take it over later.
    pub fn session_ref(&self) -> String {
        session_ref(&self.build, self.id)
    }
}

/// What a window sends a session.
pub enum ToHost {
    Input(Vec<u8>),
    Resize(u16, u16),
    /// The window's description of the session (the owner's only).
    Meta(SessionMeta),
    /// A watcher's: the name of the device it stands for (empty for none), which the owner hears as `Viewer`.
    Viewer(String),
    Detach(u32),
    Close,
}

impl Remote {
    pub fn send(&self, msg: ToHost) -> io::Result<()> {
        match msg {
            ToHost::Input(b) => self.conn.send(INPUT, &b),
            ToHost::Resize(c, r) => {
                let mut p = c.to_le_bytes().to_vec();
                p.extend_from_slice(&r.to_le_bytes());
                self.conn.send(RESIZE, &p)
            }
            ToHost::Meta(m) => self.conn.send(META, &serde_json::to_vec(&m).map_err(io::Error::other)?),
            ToHost::Viewer(name) => self.conn.send(VIEWER, name.as_bytes()),
            ToHost::Detach(secs) => self.conn.send(DETACH, &secs.to_le_bytes()),
            ToHost::Close => self.conn.send(CLOSE, &[]),
        }
    }
}

/// What a window reads from a session.
pub enum FromHost {
    Output(Vec<u8>),
    /// Some client resized the session (columns, rows).
    Size(u16, u16),
    /// The device looking at the session now, or none (to the owner).
    Viewer(Option<String>),
    Exit(Option<u32>),
}

/// The reading half of a session.
pub struct RemoteReader {
    frames: Frames,
}

impl RemoteReader {
    /// The next thing the session says; `Ok(None)` when `wait_ms` passed. An error once the session is gone.
    pub fn next(&mut self, wait_ms: u32) -> io::Result<Option<FromHost>> {
        loop {
            let Some(f) = self.frames.next(wait_ms)? else { return Ok(None) };
            match f.kind {
                OUTPUT | REPLAY => return Ok(Some(FromHost::Output(f.payload))),
                SIZE if f.payload.len() >= 4 => {
                    return Ok(Some(FromHost::Size(u16::from_le_bytes([f.payload[0], f.payload[1]]), u16::from_le_bytes([f.payload[2], f.payload[3]]))));
                }
                VIEWER_IS => {
                    let name = String::from_utf8_lossy(&f.payload).trim().to_string();
                    return Ok(Some(FromHost::Viewer((!name.is_empty()).then_some(name))));
                }
                EXIT => {
                    let code = i64::from_le_bytes(f.payload.get(..8).and_then(|b| b.try_into().ok()).unwrap_or([0xff; 8]));
                    return Ok(Some(FromHost::Exit(u32::try_from(code).ok())));
                }
                _ => {}
            }
        }
    }
}


/// Waits for `Ready` and `Replay`.
fn handshake(conn: Arc<Conn>, build: &str) -> io::Result<(Remote, RemoteReader, Vec<u8>)> {
    let mut frames = Frames::new(conn.clone())?;
    let mut id = None;
    let mut pid = 0u32;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
        let Some(f) = frames.next(left.max(1))? else { return Err(io::ErrorKind::TimedOut.into()) };
        match f.kind {
            READY => {
                id = f.payload.get(..8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes);
                pid = f.payload.get(8..12).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes).unwrap_or(0);
            }
            REPLAY => {
                let id = id.ok_or_else(|| io::Error::other("replay before ready"))?;
                return Ok((Remote { id, build: build.to_string(), pid, conn }, RemoteReader { frames }, f.payload));
            }
            ERROR => return Err(io::Error::other(String::from_utf8_lossy(&f.payload).into_owned())),
            _ => {}
        }
        if Instant::now() > deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
    }
}

/// Starts a shell in the host.
pub fn spawn(req: &SpawnRequest) -> io::Result<(Remote, RemoteReader, Vec<u8>)> {
    spawn_in(&build(), true, req)
}

/// `spawn` at build `build`'s host (`start`: start this build's host if it isn't running).
fn spawn_in(build: &str, start: bool, req: &SpawnRequest) -> io::Result<(Remote, RemoteReader, Vec<u8>)> {
    let conn = connect(build, start)?;
    conn.send(SPAWN, &serde_json::to_vec(req).map_err(io::Error::other)?)?;
    handshake(conn, build)
}

/// Joins a session as an extra client, next to the window that owns it (`session` as `Remote::session_ref` wrote
/// it). It gets the replay and everything after; its ending leaves the session as it is.
pub fn watch(session: &str) -> io::Result<(Remote, RemoteReader, Vec<u8>)> {
    let (build, id) = parse_ref(session).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a session"))?;
    let conn = connect(build, false)?;
    conn.send(WATCH, &id.to_le_bytes())?;
    handshake(conn, build)
}

/// Asks the hosts of `builds` and this build's own for their sessions, together. A host that does not answer is skipped;
/// an error comes only when none did.
fn list_builds(mut builds: Vec<String>) -> io::Result<Vec<SessionInfo>> {
    let own = build();
    if !builds.contains(&own) {
        builds.push(own);
    }
    let (mut all, mut answered, mut failed) = (Vec::new(), false, None);
    for b in &builds {
        match list_in(b) {
            Ok(mut v) => {
                answered = true;
                all.append(&mut v);
            }
            Err(e) => {
                log::debug!("session host {b} did not list its sessions: {e}");
                failed = Some(e);
            }
        }
    }
    match failed {
        Some(e) if !answered => Err(e),
        _ => Ok(all),
    }
}

/// The builds whose (non-administrator) hosts have a pipe or socket among `names`, starting with `prefix` (and, for
/// sockets, `.sock` taken off first), once each, in the order found.
fn hosts_in(names: &[String], prefix: &str) -> Vec<String> {
    let mut builds: Vec<String> = Vec::new();
    for name in names {
        let Some(rest) = name.strip_prefix(prefix) else { continue };
        if rest.ends_with("-admin") {
            continue;
        }
        // a build is spelled as `session_ref` takes it (the name must not lead out of the host folder)
        let ok = !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'));
        if ok && !builds.iter().any(|b| b == rest) {
            builds.push(rest.to_string());
        }
    }
    builds
}

fn list_in(build: &str) -> io::Result<Vec<SessionInfo>> {
    let conn = match connect(build, false) {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    conn.send(LIST, &[])?;
    let mut frames = Frames::new(conn)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
        let Some(f) = frames.next(left.max(1))? else { return Err(io::ErrorKind::TimedOut.into()) };
        match f.kind {
            LISTED => return serde_json::from_slice(&f.payload).map_err(io::Error::other),
            ERROR => return Err(io::Error::other(String::from_utf8_lossy(&f.payload).into_owned())),
            _ => {}
        }
    }
}

/// Takes over a session a window detached (`session` as `Remote::session_ref` wrote it). Fails when it has ended.
pub fn attach(session: &str) -> io::Result<(Remote, RemoteReader, Vec<u8>)> {
    let (build, id) = parse_ref(session).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a session"))?;
    let conn = connect(build, false)?;
    conn.send(ATTACH, &id.to_le_bytes())?;
    handshake(conn, build)
}

/// Whether windows use the host (`INALTERM_NO_HOST=1` keeps every shell in the window's own process).
pub fn enabled() -> bool {
    // (a unit test's exe is no inalterm: it cannot be the host)
    !cfg!(test) && std::env::var_os("INALTERM_NO_HOST").is_none_or(|v| v.is_empty() || v == "0")
}

// ---- the host's side -----------------------------------------------------------------------------------------------

struct Session {
    /// The build of the host that runs it (a process has one host, except in tests).
    build: String,
    pty: Pty,
    pid: u32,
    inner: Mutex<Inner>,
}

struct Inner {
    replay: Replay,
    /// The window attached now, and a count that tells one attachment from the next.
    client: Option<Arc<Conn>>,
    generation: u64,
    /// The extra clients (by id), which only look and type: their ending changes nothing else.
    watchers: Vec<(u64, Arc<Conn>)>,
    watcher_seq: u64,
    meta: SessionMeta,
    /// The device looking, with the id of the watcher that said so (its ending clears it).
    viewer: Option<(u64, String)>,
    cols: u16,
    rows: u16,
    /// Detached: ends at this time unless a window attaches.
    detached_until: Option<Instant>,
    /// The shell ended, with its code when known.
    exit: Option<Option<u32>>,
}

fn sessions() -> &'static Mutex<HashMap<u64, Arc<Session>>> {
    static S: OnceLock<Mutex<HashMap<u64, Arc<Session>>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// Session ids are unique across hosts (a saved layout may name one of an earlier host).
fn next_id() -> u64 {
    static N: AtomicU64 = AtomicU64::new(0);
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    (ms << 12) | (N.fetch_add(1, Ordering::Relaxed) & 0xfff)
}

fn exit_payload(code: Option<u32>) -> [u8; 8] {
    code.map_or(-1i64, i64::from).to_le_bytes()
}

impl Inner {
    /// Sends one frame to every client, under the caller's lock so all see the same order. The owner that fails is
    /// let go (its reader ends the session, or keeps it detached); a watcher that fails is dropped.
    fn broadcast(&mut self, kind: u8, payload: &[u8]) {
        if let Some(c) = &self.client
            && c.send(kind, payload).is_err()
        {
            self.client = None;
        }
        self.watchers.retain(|(_, w)| w.send(kind, payload).is_ok());
    }
}

impl Inner {
    /// Tells the owner who views the session now (nothing when no window holds it).
    fn tell_owner_viewer(&mut self) {
        let name = self.viewer.as_ref().map(|(_, n)| n.as_str()).unwrap_or("");
        if let Some(c) = &self.client
            && c.send(VIEWER_IS, name.as_bytes()).is_err()
        {
            self.client = None;
        }
    }
}

impl Session {
    fn close(&self) {
        self.pty.close();
    }

    /// Output of the shell: into the replay and to every client. A window that went without a word is let go: its
    /// reader ends the session (or keeps it, detached).
    fn output(&self, chunk: &[u8]) {
        let mut i = self.inner.lock().unwrap();
        i.replay.push(chunk);
        i.broadcast(OUTPUT, chunk);
    }
}

/// Puts a session the platform started into the table.
fn new_session(build: &str, pty: Pty, pid: u32, cols: u16, rows: u16) -> (u64, Arc<Session>) {
    let id = next_id();
    let session = Arc::new(Session {
        build: build.to_string(),
        pty,
        pid,
        inner: Mutex::new(Inner {
            replay: Replay::new(REPLAY_BYTES),
            client: None,
            generation: 0,
            watchers: Vec::new(),
            watcher_seq: 0,
            meta: SessionMeta::default(),
            viewer: None,
            cols,
            rows,
            detached_until: None,
            exit: None,
        }),
    });
    sessions().lock().unwrap().insert(id, session.clone());
    (id, session)
}

/// The shell ended (its last output was read): every client hears its code, and the session leaves the table.
fn ended(id: u64, s: &Session, code: Option<u32>) {
    {
        let mut i = s.inner.lock().unwrap();
        i.exit = Some(code);
        if let Some(c) = i.client.clone() {
            let _ = c.send(EXIT, &exit_payload(code));
        }
        for (_, w) in &i.watchers {
            let _ = w.send(EXIT, &exit_payload(code));
        }
    }
    sessions().lock().unwrap().remove(&id);
}

/// How a connection takes part in its session.
enum Role {
    /// The window that owns it, with the attachment's generation.
    Owner(u64),
    /// An extra client, by its id.
    Watcher(u64),
}

fn serve(conn: Arc<Conn>, build: &str) {
    let Ok(mut frames) = Frames::new(conn.clone()) else { return };
    let Ok(Some(first)) = frames.next(10_000) else { return };
    let watching = first.kind == WATCH;
    let (id, session) = match first.kind {
        SPAWN => {
            let req: SpawnRequest = match serde_json::from_slice(&first.payload) {
                Ok(r) => r,
                Err(e) => {
                    let _ = conn.send(ERROR, e.to_string().as_bytes());
                    return;
                }
            };
            match sys::start_session(&req, build) {
                Ok(s) => s,
                Err(e) => {
                    let _ = conn.send(ERROR, e.to_string().as_bytes());
                    return;
                }
            }
        }
        ATTACH | WATCH => {
            let id = first.payload.get(..8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes).unwrap_or(0);
            let found = sessions().lock().unwrap().get(&id).cloned();
            match found {
                // a window attaches only to a session no window holds; anyone may watch
                Some(s) if watching || s.inner.lock().unwrap().client.is_none() => (id, s),
                _ => {
                    let _ = conn.send(ERROR, b"no such session");
                    return;
                }
            }
        }
        LIST => {
            let _ = conn.send(LISTED, &serde_json::to_vec(&session_infos(build)).unwrap_or_default());
            return;
        }
        _ => return,
    };

    // attach: the replay and every later output go out under the same lock, in order
    let role = {
        let mut i = session.inner.lock().unwrap();
        let mut ready = [0u8; 12];
        ready[..8].copy_from_slice(&id.to_le_bytes());
        ready[8..12].copy_from_slice(&session.pid.to_le_bytes());
        let ok = conn.send(READY, &ready).and_then(|_| conn.send(REPLAY, &i.replay.snapshot()));
        if let Some(code) = i.exit {
            let _ = conn.send(EXIT, &exit_payload(code));
        }
        if !watching && let Some((_, name)) = &i.viewer {
            let _ = conn.send(VIEWER_IS, name.as_bytes());
        }
        if watching {
            if ok.is_err() {
                return;
            }
            i.watcher_seq += 1;
            let wid = i.watcher_seq;
            i.watchers.push((wid, conn.clone()));
            Role::Watcher(wid)
        } else {
            i.generation += 1;
            i.client = Some(conn.clone());
            i.detached_until = None;
            if ok.is_err() {
                i.client = None;
            }
            Role::Owner(i.generation)
        }
    };
    let owner = matches!(role, Role::Owner(_));

    let mut detached = false;
    // development aid: with `INALTERM_PTY_LOG=<file>` (inherited from the window that started the host), what goes to
    // the shell is appended to `<file>.host.in`
    let mut log = std::env::var_os("INALTERM_PTY_LOG").and_then(|p| {
        let mut p = p;
        p.push(".host.in");
        std::fs::OpenOptions::new().append(true).create(true).open(p).ok()
    });
    loop {
        let f = match frames.next(FOREVER) {
            Ok(Some(f)) => f,
            Ok(None) => continue,
            Err(_) => break,
        };
        let frame_payload = f.payload.clone();
        match f.kind {
            INPUT => {
                if let Some(f) = &mut log {
                    let _ = std::io::Write::write_all(f, &frame_payload);
                }
                session.pty.write(&f.payload);
            }
            RESIZE if f.payload.len() >= 4 => {
                let cols = u16::from_le_bytes([f.payload[0], f.payload[1]]);
                let rows = u16::from_le_bytes([f.payload[2], f.payload[3]]);
                // (not under the lock: resizing can wait for the output to be read, and the reader needs the lock)
                session.pty.resize(cols, rows);
                let mut i = session.inner.lock().unwrap();
                i.cols = cols;
                i.rows = rows;
                i.broadcast(SIZE, &f.payload[..4]);
            }
            META if owner => {
                if let Ok(m) = serde_json::from_slice(&f.payload) {
                    session.inner.lock().unwrap().meta = m;
                }
            }
            VIEWER if !owner => {
                let name = String::from_utf8_lossy(&f.payload).trim().to_string();
                if let Role::Watcher(wid) = role {
                    let mut i = session.inner.lock().unwrap();
                    // a watcher that names no one lets go of only what it set
                    if name.is_empty() {
                        if i.viewer.as_ref().is_some_and(|(w, _)| *w == wid) {
                            i.viewer = None;
                            i.tell_owner_viewer();
                        }
                    } else {
                        i.viewer = Some((wid, name));
                        i.tell_owner_viewer();
                    }
                }
            }
            // a watcher lets go by ending, and cannot close what is not its own
            DETACH if owner => {
                // the window lets go now, so another can attach at once
                let secs = f.payload.get(..4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes).unwrap_or(60).min(3600);
                detached = true;
                session.inner.lock().unwrap().detached_until = Some(Instant::now() + Duration::from_secs(secs as u64));
                break;
            }
            DETACH => break,
            CLOSE if owner => {
                session.close();
            }
            _ => {}
        }
    }
    let mut i = session.inner.lock().unwrap();
    match role {
        // the window is gone: its session ends with it unless it detached
        Role::Owner(generation) => {
            if i.generation == generation {
                i.client = None;
                if !detached {
                    drop(i);
                    session.close();
                }
            }
        }
        Role::Watcher(wid) => {
            i.watchers.retain(|(w, _)| *w != wid);
            if i.viewer.as_ref().is_some_and(|(w, _)| *w == wid) {
                i.viewer = None;
                i.tell_owner_viewer();
            }
        }
    }
}

/// Every live session of this host.
fn session_infos(build: &str) -> Vec<SessionInfo> {
    let list: Vec<(u64, Arc<Session>)> = sessions().lock().unwrap().iter().filter(|(_, s)| s.build == build).map(|(id, s)| (*id, s.clone())).collect();
    let mut out: Vec<SessionInfo> = list
        .into_iter()
        .map(|(id, s)| {
            let i = s.inner.lock().unwrap();
            SessionInfo { session: session_ref(build, id), meta: SessionMeta { viewer: i.viewer.as_ref().map(|(_, n)| n.clone()), ..i.meta.clone() }, cols: i.cols, rows: i.rows, watchers: i.watchers.len().min(u16::MAX as usize) as u16 }
        })
        .collect();
    out.sort_by(|a, b| a.session.cmp(&b.session));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn the_pipe_is_per_user_session_protocol_and_build() {
        use sys::pipe_name;
        let n = pipe_name("0.1.3-ab-cd").unwrap();
        // an elevated process (a CI runner, an administrator window) has a host of its own
        let end = if elevated() { "-0.1.3-ab-cd-admin" } else { "-0.1.3-ab-cd" };
        assert!(n.starts_with(&format!(r"\\.\pipe\inalterm-host-{PROTOCOL}-")) && n.ends_with(end), "{n}");
        assert_ne!(n, pipe_name("0.1.4-ab-cd").unwrap());
    }

    /// Which hosts to ask: this user's and logon session's, any build, never the administrator's.
    #[test]
    fn the_pipe_name_filter_picks_this_users_builds() {
        let p = "inalterm-host-2-1-00ff00ff00ff00ff-";
        let names: Vec<String> = [
            "inalterm-host-2-1-00ff00ff00ff00ff-0.1.8-2f4ba00-6b1fe2dd",
            "inalterm-host-2-1-00ff00ff00ff00ff-0.1.7-2a0-6b1",
            "inalterm-host-2-1-00ff00ff00ff00ff-0.1.8-2f4ba00-6b1fe2dd-admin",
            "inalterm-host-2-1-00ff00ff00ff00ff-0.1.7-2a0-6b1",
            "inalterm-host-2-2-00ff00ff00ff00ff-0.1.8-2f4ba00-6b1fe2dd",
            "inalterm-host-2-1-aaaaaaaaaaaaaaaa-0.1.8-2f4ba00-6b1fe2dd",
            "inalterm-host-1-1-00ff00ff00ff00ff-0.1.0-1-1",
            "inalterm-host-2-1-00ff00ff00ff00ff-",
            "inalterm-host-2-1-00ff00ff00ff00ff-..\\evil",
            "mojo.123.456",
            "inalterm-remote-lock",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(hosts_in(&names, p), vec!["0.1.8-2f4ba00-6b1fe2dd".to_string(), "0.1.7-2a0-6b1".to_string()]);
        assert!(hosts_in(&[], p).is_empty());
    }

    /// The enumeration of `\\.\pipe\` works (Windows always has some pipes open).
    #[cfg(windows)]
    #[test]
    fn pipe_names_lists_the_pipes() {
        assert!(!sys::pipe_names().is_empty());
    }

    #[test]
    fn session_refs() {
        let r = session_ref("0.1.3-2f4ba00-6b1fe2dd", 42);
        assert_eq!(parse_ref(&r), Some(("0.1.3-2f4ba00-6b1fe2dd", 42)));
        assert_eq!(parse_ref("x#y"), None);
        assert_eq!(parse_ref("..\\evil#1"), None);
        assert_eq!(parse_ref("12"), None);
    }

    fn read_until(reader: &mut RemoteReader, needle: &str, secs: u64) -> String {
        let mut text = String::new();
        let until = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < until && !text.contains(needle) {
            if let Ok(Some(FromHost::Output(b))) = reader.next(200) {
                text.push_str(&String::from_utf8_lossy(&b));
            }
        }
        text
    }

    /// Against a running host (start inalterm first): a session survives its window, and takes input after it is
    /// taken over. `cargo test -p inal-term host_round_trip -- --ignored`
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn host_round_trip() {
        let req = SpawnRequest { program: r"C:\Windows\System32\cmd.exe".into(), args: vec![], cwd: None, env: vec![], cols: 80, rows: 24 };
        let (remote, mut reader, _) = spawn(&req).expect("a running host");
        remote.send(ToHost::Input(b"echo first-%COMPUTERNAME:~0,0%one\r".to_vec())).unwrap();
        assert!(read_until(&mut reader, "first-one", 10).contains("first-one"));
        remote.send(ToHost::Detach(30)).unwrap();
        let r = remote.session_ref();
        drop(reader);
        drop(remote);
        std::thread::sleep(Duration::from_millis(300));
        let (remote, mut reader, replay) = attach(&r).expect("the detached session");
        assert!(String::from_utf8_lossy(&replay).contains("first-one"), "the replay has the earlier output");
        remote.send(ToHost::Input(b"echo second-%COMPUTERNAME:~0,0%two\r".to_vec())).unwrap();
        let after = read_until(&mut reader, "second-two", 10);
        assert!(after.contains("second-two"), "input reaches a taken-over session: {after:?}");
        remote.send(ToHost::Close).unwrap();
    }

    /// A host of this test's own (its own build string, so never the user's), and a cmd session in it.
    fn test_host(name: &str) -> String {
        let build = format!("t{}-{}-{:x}", name, std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        sys::serve_in_thread(&build).unwrap();
        build
    }

    /// The platform's plain shell: cmd on Windows, sh elsewhere (with `args`, it runs them and ends).
    #[cfg(windows)]
    fn cmd(args: &[&str]) -> SpawnRequest {
        SpawnRequest { program: r"C:\Windows\System32\cmd.exe".into(), args: args.iter().map(|a| a.to_string()).collect(), cwd: None, env: vec![], cols: 80, rows: 24 }
    }

    #[cfg(unix)]
    fn cmd(args: &[&str]) -> SpawnRequest {
        SpawnRequest { program: "/bin/sh".into(), args: args.iter().map(|a| a.to_string()).collect(), cwd: None, env: vec![], cols: 80, rows: 24 }
    }

    /// A line that makes the shell print `a` and `b` joined, while the echoed line itself does not hold them joined.
    #[cfg(windows)]
    fn say(a: &str, b: &str) -> Vec<u8> {
        format!("echo {a}%COMPUTERNAME:~0,0%{b}\r\n").into_bytes()
    }

    #[cfg(unix)]
    fn say(a: &str, b: &str) -> Vec<u8> {
        format!("echo {a}''{b}\r").into_bytes()
    }

    /// `cmd(&[])`'s prompt ends with this.
    const PROMPT: &str = if cfg!(windows) { ">" } else { "$" };

    /// A command that prints hello and lives a few seconds more.
    fn hello_then_wait() -> SpawnRequest {
        if cfg!(windows) { cmd(&["/c", "echo hello & ping -n 4 127.0.0.1 >nul"]) } else { cmd(&["-c", "echo hello; sleep 3"]) }
    }

    /// What `replay` and the output that follows say, until it holds `needle`.
    fn heard(replay: &[u8], reader: &mut RemoteReader, needle: &str) -> String {
        let mut text = String::from_utf8_lossy(replay).into_owned();
        if !text.contains(needle) {
            text.push_str(&read_until(reader, needle, 10));
        }
        text
    }

    #[test]
    fn watch_gets_replay_and_output() {
        let build = test_host("watch");
        let (owner, mut owner_reader, owner_replay) = spawn_in(&build, false, &hello_then_wait()).unwrap();
        let (_watcher, mut watcher_reader, watcher_replay) = watch(&owner.session_ref()).unwrap();
        let seen = heard(&watcher_replay, &mut watcher_reader, "hello");
        assert!(seen.contains("hello"), "the watcher hears the session: {seen:?}");
        let seen = heard(&owner_replay, &mut owner_reader, "hello");
        assert!(seen.contains("hello"), "the owner still hears it: {seen:?}");
    }

    #[test]
    fn input_from_watcher_reaches_shell() {
        let build = test_host("input");
        let (owner, mut owner_reader, _) = spawn_in(&build, false, &cmd(&[])).unwrap();
        let (watcher, mut watcher_reader, _) = watch(&owner.session_ref()).unwrap();
        watcher.send(ToHost::Input(say("w", "1"))).unwrap();
        // (the typed line is echoed with the variable unexpanded, so only the shell's answer has "w1")
        assert!(read_until(&mut watcher_reader, "w1", 10).contains("w1"));
        assert!(read_until(&mut owner_reader, "w1", 10).contains("w1"));
        owner.send(ToHost::Close).unwrap();
    }

    #[test]
    fn watcher_drop_keeps_session() {
        let build = test_host("drop");
        let (owner, mut owner_reader, _) = spawn_in(&build, false, &cmd(&[])).unwrap();
        let (watcher, watcher_reader, _) = watch(&owner.session_ref()).unwrap();
        assert_eq!(list_in(&build).unwrap()[0].watchers, 1);
        drop(watcher_reader);
        drop(watcher);
        std::thread::sleep(Duration::from_millis(500));
        let infos = list_in(&build).unwrap();
        assert_eq!(infos.len(), 1, "the session lives on");
        assert_eq!(infos[0].watchers, 0, "the watcher is gone");
        owner.send(ToHost::Input(say("al", "ive"))).unwrap();
        // (the typed line is echoed with the variable unexpanded, so only the shell's answer has "alive" whole)
        let said = read_until(&mut owner_reader, "alive", 10);
        assert!(said.contains("alive"), "{said:?}");
        owner.send(ToHost::Close).unwrap();
    }

    #[test]
    fn resize_is_reported_to_all() {
        let build = test_host("size");
        let (owner, mut owner_reader, _) = spawn_in(&build, false, &cmd(&[])).unwrap();
        let (watcher, mut watcher_reader, _) = watch(&owner.session_ref()).unwrap();
        watcher.send(ToHost::Resize(50, 20)).unwrap();
        for reader in [&mut owner_reader, &mut watcher_reader] {
            let until = Instant::now() + Duration::from_secs(10);
            let mut got = None;
            while got.is_none() && Instant::now() < until {
                if let Ok(Some(FromHost::Size(c, r))) = reader.next(200) {
                    got = Some((c, r));
                }
            }
            assert_eq!(got, Some((50, 20)));
        }
        let info = &list_in(&build).unwrap()[0];
        assert_eq!((info.cols, info.rows), (50, 20));
        owner.send(ToHost::Close).unwrap();
    }

    #[test]
    fn meta_shows_in_list() {
        let build = test_host("meta");
        let (owner, _reader, _) = spawn_in(&build, false, &cmd(&[])).unwrap();
        let meta = SessionMeta { title: "t".into(), shell: "cmd".into(), status: "working".into(), ..Default::default() };
        owner.send(ToHost::Meta(meta.clone())).unwrap();
        let (_watcher, _wr, _) = watch(&owner.session_ref()).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        let mut infos = list_in(&build).unwrap();
        while infos[0].meta != meta && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
            infos = list_in(&build).unwrap();
        }
        assert_eq!(infos.len(), 1);
        assert_eq!(infos[0].meta, meta);
        assert_eq!(infos[0].watchers, 1);
        assert_eq!(infos[0].session, owner.session_ref());
        assert_eq!((infos[0].cols, infos[0].rows), (80, 24));
        owner.send(ToHost::Close).unwrap();
    }

    /// The next `Viewer` the owner hears, within `secs`.
    fn next_viewer(reader: &mut RemoteReader, secs: u64) -> Option<Option<String>> {
        let until = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < until {
            if let Ok(Some(FromHost::Viewer(v))) = reader.next(200) {
                return Some(v);
            }
        }
        None
    }

    #[test]
    fn viewer_reaches_owner() {
        let build = test_host("viewer");
        let (owner, mut owner_reader, _) = spawn_in(&build, false, &cmd(&[])).unwrap();
        let (watcher, _wr, _) = watch(&owner.session_ref()).unwrap();
        watcher.send(ToHost::Viewer("Pixel".into())).unwrap();
        assert_eq!(next_viewer(&mut owner_reader, 10), Some(Some("Pixel".to_string())));
        // the window's own Meta does not erase it, and the list carries it
        owner.send(ToHost::Meta(SessionMeta { title: "t".into(), ..Default::default() })).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        let mut infos = list_in(&build).unwrap();
        while infos[0].meta.title != "t" && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
            infos = list_in(&build).unwrap();
        }
        assert_eq!(infos[0].meta.title, "t");
        assert_eq!(infos[0].meta.viewer.as_deref(), Some("Pixel"));
        // a window that attaches later is told too
        owner.send(ToHost::Detach(30)).unwrap();
        drop(owner_reader);
        drop(owner);
        std::thread::sleep(Duration::from_millis(300));
        let (again, mut again_reader, _) = attach(&watcher.session_ref()).unwrap();
        assert_eq!(next_viewer(&mut again_reader, 10), Some(Some("Pixel".to_string())));
        again.send(ToHost::Close).unwrap();
    }

    #[test]
    fn viewer_cleared_when_watcher_ends() {
        let build = test_host("viewerend");
        let (owner, mut owner_reader, _) = spawn_in(&build, false, &cmd(&[])).unwrap();
        let (watcher, watcher_reader, _) = watch(&owner.session_ref()).unwrap();
        watcher.send(ToHost::Viewer("Pixel".into())).unwrap();
        assert_eq!(next_viewer(&mut owner_reader, 10), Some(Some("Pixel".to_string())));
        drop(watcher_reader);
        drop(watcher);
        assert_eq!(next_viewer(&mut owner_reader, 10), Some(None), "the owner hears that nobody looks now");
        assert_eq!(list_in(&build).unwrap()[0].meta.viewer, None);
        owner.send(ToHost::Close).unwrap();
    }

    #[test]
    fn owner_ending_still_closes_the_session() {
        let build = test_host("owner");
        let (owner, mut owner_reader, replay) = spawn_in(&build, false, &cmd(&[])).unwrap();
        let (_watcher, _wr, _) = watch(&owner.session_ref()).unwrap();
        // (closing a pseudoconsole whose shell is still starting can take long: wait for the prompt)
        assert!(heard(&replay, &mut owner_reader, PROMPT).contains(PROMPT));
        drop(owner_reader);
        drop(owner);
        let until = Instant::now() + Duration::from_secs(10);
        while !list_in(&build).unwrap().is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(list_in(&build).unwrap().is_empty(), "a window that ends closes its session, watchers or not");
    }

    #[test]
    fn ids_are_unique() {
        let a = next_id();
        let b = next_id();
        assert_ne!(a, b);
    }
}

/// Helpers for other crates' tests: a session host of the test's own (its own build string, so never the user's).
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod testing {
    use super::*;

    /// Runs a host's accept loop on a thread for `build`.
    pub fn serve(build: &str) -> io::Result<()> {
        sys::serve_in_thread(build)
    }

    /// Starts a shell in `build`'s host (not this build's).
    pub fn spawn(build: &str, req: &SpawnRequest) -> io::Result<(Remote, RemoteReader, Vec<u8>)> {
        spawn_in(build, false, req)
    }

    /// The sessions of `build`'s host only.
    pub fn list(build: &str) -> io::Result<Vec<SessionInfo>> {
        list_in(build)
    }
}
