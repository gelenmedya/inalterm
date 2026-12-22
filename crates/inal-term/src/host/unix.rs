//! The session host's Unix side (macOS): a Unix domain socket in a folder only this user can open, and a PTY per
//! session (alacritty_terminal's `tty`, as the window uses without the host).
//!
//! The folder is `<data dir>/host` (`~/Library/Application Support/inalterm/host`, mode 0700). In it:
//! - `<PROTOCOL>-<build>.sock`: build `build`'s host listens there;
//! - `<PROTOCOL>-<build>.lock`: held (flock) by that host while it runs, so a second one leaves quietly and a socket
//!   left by a host that crashed is known to be stale;
//! - `<build>/`: the copy of inalterm that host runs from (an update replaces the app bundle).

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use alacritty_terminal::event::WindowSize;
use alacritty_terminal::tty::{self, ChildEvent, EventedPty};

use super::{ARG, FOREVER, Frame, IDLE_EXIT, PROTOCOL, Session, SessionInfo, SpawnRequest, hosts_in, serve, sessions, take_frame};

/// The longest path a Unix socket address holds on macOS (`sun_path` is 104 bytes, with its NUL).
const MAX_SOCKET_PATH: usize = 103;

/// Whether this process runs elevated: never for the Mac app (it has no administrator windows).
pub fn elevated() -> bool {
    false
}

/// The folder of the hosts' sockets and copies, made only this user's (0700). Refused when someone else owns it.
fn host_root() -> io::Result<PathBuf> {
    // (tests never touch the user's data folder)
    if cfg!(test) {
        return private_dir(std::env::temp_dir().join(format!("inalterm-test-{}", unsafe { libc::geteuid() })));
    }
    private_dir(inal_ui::paths::data_dir().join("host"))
}

/// Where sockets go whose path in `host_root` is too long for a socket address (a long home folder or config dir): this
/// user's temporary folder.
fn short_root() -> io::Result<PathBuf> {
    private_dir(std::env::temp_dir().join(format!("inalterm-{}", unsafe { libc::geteuid() })))
}

/// The folders sockets can be in, `host_root` first.
fn socket_roots() -> Vec<PathBuf> {
    [host_root(), short_root()].into_iter().flatten().collect()
}

fn private_dir(dir: PathBuf) -> io::Result<PathBuf> {
    std::fs::create_dir_all(&dir)?;
    let meta = std::fs::metadata(&dir)?;
    if meta.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the session host folder belongs to another user"));
    }
    if meta.mode() & 0o077 != 0 {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

/// Build `build`'s socket (its lock file is beside it).
fn socket_path(build: &str) -> io::Result<PathBuf> {
    let name = format!("{PROTOCOL}-{build}.sock");
    for p in [host_root()?.join(&name), short_root()?.join(&name)] {
        if p.as_os_str().len() <= MAX_SOCKET_PATH {
            return Ok(p);
        }
    }
    Err(io::Error::new(io::ErrorKind::InvalidInput, "the session host's socket path is too long"))
}

// ---- a socket connection -------------------------------------------------------------------------------------------

/// A socket connection one thread can read while others write.
pub struct Conn {
    s: UnixStream,
    write: Mutex<()>,
}

impl Conn {
    fn new(s: UnixStream) -> Conn {
        Conn { s, write: Mutex::new(()) }
    }

    /// Writes all of `data` (frames are written whole: the lock keeps two from mixing).
    pub(super) fn write_all(&self, data: &[u8]) -> io::Result<()> {
        let _w = self.write.lock().unwrap();
        (&self.s).write_all(data)
    }
}

/// Reads frames off a connection, with a timeout.
pub struct Frames {
    conn: Arc<Conn>,
    rbuf: Box<[u8]>,
    buf: Vec<u8>,
    ended: bool,
    /// The read timeout the socket has now.
    timeout: Option<Option<Duration>>,
}

impl Frames {
    pub(super) fn new(conn: Arc<Conn>) -> io::Result<Frames> {
        Ok(Frames { conn, rbuf: vec![0u8; 256 * 1024].into_boxed_slice(), buf: Vec::new(), ended: false, timeout: None })
    }

    /// The next frame; `Ok(None)` when `wait_ms` passed first. An error once the other end is gone.
    pub fn next(&mut self, wait_ms: u32) -> io::Result<Option<Frame>> {
        let timeout = (wait_ms != FOREVER).then(|| Duration::from_millis(wait_ms.max(1) as u64));
        loop {
            if let Some(f) = take_frame(&mut self.buf)? {
                return Ok(Some(f));
            }
            if self.ended {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            // (macOS refuses the option with EINVAL once the other end has gone: the read then says so)
            if self.timeout != Some(timeout) && self.conn.s.set_read_timeout(timeout).is_ok() {
                self.timeout = Some(timeout);
            }
            match (&self.conn.s).read(&mut self.rbuf) {
                Ok(0) => self.ended = true,
                Ok(n) => self.buf.extend_from_slice(&self.rbuf[..n]),
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => return Ok(None),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => self.ended = true,
            }
        }
    }
}

// ---- the window's side ---------------------------------------------------------------------------------------------

/// Opens a connection to build `build`'s host; `start` starts it first if it isn't running (this build's only).
pub(super) fn connect(build: &str, start: bool) -> io::Result<Arc<Conn>> {
    let path = socket_path(build)?;
    let mut started = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match UnixStream::connect(&path) {
            Ok(s) => return Ok(Arc::new(Conn::new(s))),
            // no socket, or one a host that ended left behind
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
                if !start {
                    return Err(io::Error::new(io::ErrorKind::NotFound, "that session host has ended"));
                }
                if !started {
                    start_host()?;
                    started = true;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            Err(e) => return Err(e),
        }
        if Instant::now() > deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "the session host did not answer"));
        }
    }
}

/// Every live session of this user's protocol-2 hosts, one socket per build that still runs
/// (as on Windows: this build's host and any older build's that still runs; a host that does not answer is skipped, an
/// error comes only when none did).
pub fn list() -> io::Result<Vec<SessionInfo>> {
    let names: Vec<String> = socket_roots()
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|d| d.flatten())
        .filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(".sock")).map(str::to_owned))
        .collect();
    super::list_builds(hosts_in(&names, &format!("{PROTOCOL}-")))
}

/// Copies this build out of the app (once) and starts it there, detached: its own session (no controlling terminal),
/// so neither the window ending nor a terminal the window was started from takes it down.
fn start_host() -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let exe_name = exe.file_name().map(|n| n.to_owned()).unwrap_or_else(|| "inalterm".into());
    let build = super::build();
    let dir = host_root()?.join(&build);
    if !dir.join(&exe_name).is_file() {
        let tmp = dir.with_extension("tmp");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)?;
        std::fs::copy(&exe, tmp.join(&exe_name))?;
        if std::fs::rename(&tmp, &dir).is_err() && !dir.join(&exe_name).is_file() {
            return Err(io::Error::other("could not set up the session host"));
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
    let mut cmd = std::process::Command::new(dir.join(&exe_name));
    cmd.arg(ARG)
        .arg(&build)
        .current_dir(&dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    // the host is this process's child until one of them ends: reap it, so it leaves no zombie behind
    let _ = std::thread::Builder::new().name("host-reap".into()).spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

// ---- the host's side -----------------------------------------------------------------------------------------------

/// The host's hold on its build's name: a lock file only one process can hold, then the socket.
struct Bound {
    listener: UnixListener,
    socket: PathBuf,
    _lock: File,
}

fn bind(build: &str) -> io::Result<Bound> {
    let socket = socket_path(build)?;
    let lock_path = socket.with_extension("lock");
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&lock_path)?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(io::Error::new(io::ErrorKind::AddrInUse, "that session host already runs"));
    }
    // the lock is ours, so a socket there was left by a host that ended
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    Ok(Bound { listener, socket, _lock: lock })
}

/// Whether the other end of `s` runs as this user (the folder already keeps others out; this is the second lock).
fn same_user(s: &UnixStream) -> bool {
    let (mut uid, mut gid) = (0 as libc::uid_t, 0 as libc::gid_t);
    unsafe { libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) == 0 && uid == libc::geteuid() }
}

/// Runs build `build`'s host until it has had no session for a while. Returns at once when that host already runs.
pub fn run(build: &str) {
    // a hangup meant for a shell (or a terminal the first window ran in going away) must not take every session down
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    let Ok(bound) = bind(build) else { return };
    prune_old_hosts(build);
    let socket = bound.socket.clone();
    std::thread::Builder::new()
        .name("host-reaper".into())
        .spawn(move || {
            let mut idle_since = Some(Instant::now());
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let now = Instant::now();
                let list: Vec<Arc<Session>> = sessions().lock().unwrap().values().cloned().collect();
                for s in &list {
                    let expired = {
                        let i = s.inner.lock().unwrap();
                        i.client.is_none() && i.detached_until.is_some_and(|t| t <= now)
                    };
                    if expired {
                        s.close();
                    }
                }
                if list.is_empty() {
                    let since = *idle_since.get_or_insert(now);
                    if now - since >= IDLE_EXIT {
                        // (the lock goes with the process; a window that comes now starts a new host)
                        let _ = std::fs::remove_file(&socket);
                        std::process::exit(0);
                    }
                } else {
                    idle_since = None;
                }
            }
        })
        .ok();
    accept_loop(build, &bound.listener);
}

/// Serves connections on the socket.
fn accept_loop(build: &str, listener: &UnixListener) {
    for s in listener.incoming() {
        let Ok(s) = s else { continue };
        if !same_user(&s) {
            continue;
        }
        let conn = Arc::new(Conn::new(s));
        let build = build.to_string();
        let _ = std::thread::Builder::new().name("host-client".into()).spawn(move || serve(conn, &build));
    }
}

/// Runs a host's accept loop on a thread, for a build string of the test's own (no reaper, so the process lives on):
/// returns once the socket exists.
#[cfg(any(test, feature = "test-support"))]
pub(super) fn serve_in_thread(build: &str) -> io::Result<()> {
    // (a test host's files stay when the test process ends: the next run takes them away)
    prune_stale_sockets();
    let bound = bind(build)?;
    let build = build.to_string();
    std::thread::Builder::new().name("test-host".into()).spawn(move || {
        accept_loop(&build, &bound.listener);
        drop(bound);
    })?;
    Ok(())
}

/// Removes copies of earlier builds no host runs from any more (a build whose lock nobody holds), and the sockets such
/// hosts left behind.
fn prune_old_hosts(build: &str) {
    prune_stale_sockets();
    let Ok(root) = host_root() else { return };
    let Ok(dir) = std::fs::read_dir(&root) else { return };
    for e in dir.flatten() {
        let p = e.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()).map(str::to_owned) else { continue };
        if name == build || !p.is_dir() {
            continue;
        }
        let Ok(socket) = socket_path(&name) else { continue };
        let lock = socket.with_extension("lock");
        let free = match File::open(&lock) {
            Ok(f) => {
                let ok = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
                if ok {
                    let _ = std::fs::remove_file(&lock);
                    let _ = std::fs::remove_file(&socket);
                }
                ok
            }
            // no lock: that build's host never ran or ended long ago (an older protocol's host keeps its own name)
            Err(_) => true,
        };
        if free {
            let _ = std::fs::remove_dir_all(&p);
        }
    }
}

/// Removes the socket and lock of every host that no longer runs (its lock is free): one that crashed, or a test's.
fn prune_stale_sockets() {
    for root in socket_roots() {
        let Ok(dir) = std::fs::read_dir(&root) else { continue };
        for e in dir.flatten() {
            let lock = e.path();
            if lock.extension().is_none_or(|x| x != "lock") {
                continue;
            }
            let Ok(f) = File::open(&lock) else { continue };
            if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                let _ = std::fs::remove_file(lock.with_extension("sock"));
                // (a lock file goes only when it is old: a host starting now may have it open, not yet locked)
                let old = f.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|d| d > Duration::from_secs(3600)));
                if old {
                    let _ = std::fs::remove_file(&lock);
                }
            }
        }
    }
}

// ---- a session's PTY -----------------------------------------------------------------------------------------------

/// A session's PTY: alacritty's, whose master is read by the session's reader and written by any client.
pub(super) struct Pty {
    pty: Mutex<tty::Pty>,
    /// The master side (alacritty made it non-blocking).
    master: File,
    pid: u32,
    closing: AtomicBool,
}

/// Waits until `fd` can be read (`POLLIN`) or written (`POLLOUT`), at most `ms`; false on a timeout.
fn wait_fd(fd: i32, events: i16, ms: i32) -> bool {
    let mut p = libc::pollfd { fd, events, revents: 0 };
    unsafe { libc::poll(&mut p, 1, ms) > 0 }
}

impl Pty {
    /// Bytes for the shell (under the lock: two clients' input never mixes). A full PTY buffer is waited out.
    pub(super) fn write(&self, data: &[u8]) {
        let _held = self.pty.lock().unwrap();
        let mut rest = data;
        while !rest.is_empty() {
            match (&self.master).write(rest) {
                Ok(0) => break,
                Ok(n) => rest = &rest[n..],
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if !wait_fd(self.master.as_raw_fd(), libc::POLLOUT, 5000) {
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    }

    pub(super) fn resize(&self, cols: u16, rows: u16) {
        // (alacritty's `on_resize` ends the process when the ioctl fails, e.g. once the shell is gone)
        let ws = WindowSize { num_lines: rows.max(1), num_cols: cols.max(1), cell_width: 1, cell_height: 1 };
        let win = libc::winsize { ws_row: ws.num_lines, ws_col: ws.num_cols, ws_xpixel: 0, ws_ypixel: 0 };
        let _held = self.pty.lock().unwrap();
        unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &win as *const libc::winsize) };
    }

    /// Ends the shell as closing a terminal does: a hangup, and a kill if it is still there a few seconds later.
    pub(super) fn close(&self) {
        if self.closing.swap(true, Ordering::AcqRel) {
            return;
        }
        let pid = self.pid as libc::pid_t;
        unsafe { libc::kill(pid, libc::SIGHUP) };
        let _ = std::thread::Builder::new().name("host-close".into()).spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            // (still our child, not yet reaped, so the pid is still the shell's)
            unsafe {
                if libc::kill(pid, 0) == 0 {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        });
    }
}

pub(super) fn start_session(req: &SpawnRequest, build: &str) -> io::Result<(u64, Arc<Session>)> {
    // as the window does without the host (engine.rs): inalterm's own variables stay out of the shell
    let env = req.env.iter().filter(|(k, _)| !k.to_ascii_uppercase().starts_with("INALTERM_")).cloned().collect();
    let options = tty::Options {
        shell: Some(tty::Shell::new(req.program.clone(), req.args.clone())),
        working_directory: req.cwd.clone().filter(|p| p.is_dir()),
        drain_on_exit: true,
        env,
    };
    let (cols, rows) = (req.cols.max(1), req.rows.max(1));
    let size = WindowSize { num_lines: rows, num_cols: cols, cell_width: 1, cell_height: 1 };
    let pty = tty::new(&options, size, 0)?;
    let pid = pty.child().id();
    let master = pty.file().try_clone()?;
    let reader = pty.file().try_clone()?;
    let pty = Pty { pty: Mutex::new(pty), master, pid, closing: AtomicBool::new(false) };
    let (id, session) = super::new_session(build, pty, pid, cols, rows);
    let s = session.clone();
    std::thread::Builder::new().name("host-read".into()).spawn(move || read_session(id, &s, reader))?;
    Ok((id, session))
}

/// Reads a session's output into its replay and to its clients, until the shell ends and its output is drained (a
/// program the shell left running keeps the PTY open: once the shell is gone, a pause in the output ends the session,
/// as a closing terminal would).
fn read_session(id: u64, s: &Session, mut master: File) {
    let fd = master.as_raw_fd();
    let mut buf = vec![0u8; 256 * 1024];
    let mut exit: Option<Option<std::process::ExitStatus>> = None;
    loop {
        if !wait_fd(fd, libc::POLLIN, 100) {
            if exit.is_some() {
                break;
            }
            if let Some(ChildEvent::Exited(status)) = s.pty.pty.lock().unwrap().next_child_event() {
                exit = Some(status);
            }
            continue;
        }
        match master.read(&mut buf) {
            // (EIO: every process on the PTY's other side has closed it)
            Ok(0) => break,
            Ok(n) => s.output(&buf[..n]),
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
            Err(_) => break,
        }
    }
    let status = match exit {
        Some(s) => s,
        None => {
            // the output ended first: the shell's code follows shortly
            let until = Instant::now() + Duration::from_secs(1);
            let mut got = None;
            while got.is_none() && Instant::now() < until {
                if let Some(ChildEvent::Exited(status)) = s.pty.pty.lock().unwrap().next_child_event() {
                    got = Some(status);
                } else {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            got.flatten()
        }
    };
    let code = status.and_then(|st| {
        use std::os::unix::process::ExitStatusExt;
        st.code().map(|c| c as u32).or_else(|| st.signal().map(|sig| 128 + sig as u32))
    });
    super::ended(id, s, code);
}

/// Whether `path` is inside the folder hosts run from (for tests and diagnostics).
pub fn is_host_copy(path: &Path) -> bool {
    path.starts_with(inal_ui::paths::data_dir().join("host"))
}
