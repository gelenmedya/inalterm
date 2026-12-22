//! The session host's Windows side: a named pipe only this user can open, and ConPTY.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL,
    LocalFree, STILL_ACTIVE, WAIT_TIMEOUT,
};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenSessionId, TokenUser};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, OPEN_EXISTING,
    FindClose, FindFirstFileW, FindNextFileW, PIPE_ACCESS_DUPLEX, ReadFile, WIN32_FIND_DATAW, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT, WaitNamedPipeW,
};
use windows::Win32::System::Threading::{CreateEventW, GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcessToken, WaitForSingleObject};
use windows::core::{PCWSTR, PWSTR};

use super::{ARG, Frame, hosts_in, IDLE_EXIT, PROTOCOL, Session, SessionInfo, SpawnRequest, build, serve, sessions, take_frame};
use crate::conpty::{self, Console, Owned};

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

// ---- identity and the pipe's name ----------------------------------------------------------------------------------

/// This user's SID as text, and the logon session's id.
fn identity() -> io::Result<(String, u32)> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let token = Owned(token);
        let mut len = 0u32;
        let _ = GetTokenInformation(token.0, TokenUser, None, 0, &mut len);
        let mut buf = vec![0u8; len as usize];
        GetTokenInformation(token.0, TokenUser, Some(buf.as_mut_ptr().cast()), len, &mut len)?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text)?;
        let sid = text.to_string().unwrap_or_default();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        let mut session = 0u32;
        let mut got = 0u32;
        GetTokenInformation(token.0, TokenSessionId, Some((&mut session as *mut u32).cast()), 4, &mut got)?;
        Ok((sid, session))
    }
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

/// What every pipe of this user's hosts (this logon session, any build) starts with, without `\\.\pipe\`.
fn pipe_prefix() -> io::Result<String> {
    static ID: OnceLock<Result<(String, u32), String>> = OnceLock::new();
    let (sid, session) = ID.get_or_init(|| identity().map_err(|e| e.to_string())).clone().map_err(io::Error::other)?;
    Ok(format!("inalterm-host-{PROTOCOL}-{session}-{:016x}-", fnv(&sid)))
}

/// The pipe of build `build`'s host for this user and logon session. Each build has a host of its own: new shells go
/// to the newest, a session taken over after an update stays with the host that started it, and an older host ends
/// with its last session (so a host's fixes reach everyone without ending anything).
pub(super) fn pipe_name(build: &str) -> io::Result<String> {
    // an elevated window has a host of its own: its shells run as administrator, and no other window may reach them
    let admin = if elevated() { "-admin" } else { "" };
    Ok(format!(r"\\.\pipe\{}{build}{admin}", pipe_prefix()?))
}

/// Whether this process runs elevated (as administrator).
pub fn elevated() -> bool {
    static E: OnceLock<bool> = OnceLock::new();
    *E.get_or_init(|| unsafe {
        use windows::Win32::Security::{TOKEN_ELEVATION, TokenElevation};
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let token = Owned(token);
        let mut e = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        GetTokenInformation(token.0, TokenElevation, Some((&mut e as *mut TOKEN_ELEVATION).cast()), std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut len).is_ok()
            && e.TokenIsElevated != 0
    })
}

// ---- an overlapped pipe connection ---------------------------------------------------------------------------------

/// A pipe connection one thread can read while another writes (overlapped I/O, each call waiting for itself).
pub struct Conn {
    h: Owned,
    write: Mutex<Owned>,
}

impl Conn {
    fn new(h: HANDLE) -> io::Result<Conn> {
        let ev = unsafe { CreateEventW(None, true, false, None)? };
        Ok(Conn { h: Owned(h), write: Mutex::new(Owned(ev)) })
    }

    /// Writes all of `data` (frames are written whole: the lock keeps two from mixing).
    pub(super) fn write_all(&self, data: &[u8]) -> io::Result<()> {
        let ev = self.write.lock().unwrap();
        let mut rest = data;
        while !rest.is_empty() {
            let chunk = &rest[..rest.len().min(1 << 20)];
            let mut ov = OVERLAPPED { hEvent: ev.0, ..Default::default() };
            let mut n = 0u32;
            unsafe {
                match WriteFile(self.h.0, Some(chunk), None, Some(&mut ov)) {
                    Ok(()) => {}
                    Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {}
                    Err(e) => return Err(e.into()),
                }
                GetOverlappedResult(self.h.0, &ov, &mut n, true)?;
            }
            if n == 0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            rest = &rest[n as usize..];
        }
        Ok(())
    }
}
/// Reads frames off a connection, with a timeout: a read stays pending across calls, so nothing is lost when one
/// times out.
pub struct Frames {
    conn: Arc<Conn>,
    ev: Owned,
    ov: Box<OVERLAPPED>,
    rbuf: Box<[u8]>,
    pending: bool,
    buf: Vec<u8>,
    ended: bool,
}

// the OVERLAPPED's event is this reader's own and moves with it: one thread uses it at a time
unsafe impl Send for Frames {}

impl Frames {
    pub(super) fn new(conn: Arc<Conn>) -> io::Result<Frames> {
        let ev = Owned(unsafe { CreateEventW(None, true, false, None)? });
        Ok(Frames { conn, ev, ov: Box::default(), rbuf: vec![0u8; 256 * 1024].into_boxed_slice(), pending: false, buf: Vec::new(), ended: false })
    }

    /// The next frame; `Ok(None)` when `wait_ms` passed first. An error once the other end is gone.
    pub fn next(&mut self, wait_ms: u32) -> io::Result<Option<Frame>> {
        loop {
            if let Some(f) = take_frame(&mut self.buf)? {
                return Ok(Some(f));
            }
            if self.ended {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            if !self.pending {
                *self.ov = OVERLAPPED { hEvent: self.ev.0, ..Default::default() };
                match unsafe { ReadFile(self.conn.h.0, Some(&mut self.rbuf), None, Some(&mut *self.ov)) } {
                    Ok(()) => {}
                    Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {}
                    Err(_) => {
                        self.ended = true;
                        continue;
                    }
                }
                self.pending = true;
            }
            let mut n = 0u32;
            match unsafe { GetOverlappedResultEx(self.conn.h.0, &*self.ov, &mut n, wait_ms, false) } {
                Ok(()) => {
                    self.pending = false;
                    if n == 0 {
                        continue;
                    }
                    self.buf.extend_from_slice(&self.rbuf[..n as usize]);
                }
                Err(e) if e.code() == windows::core::HRESULT::from_win32(WAIT_TIMEOUT.0) => return Ok(None),
                Err(_) => {
                    self.pending = false;
                    self.ended = true;
                }
            }
        }
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        if self.pending {
            unsafe {
                let _ = CancelIoEx(self.conn.h.0, Some(&*self.ov));
                let mut n = 0u32;
                let _ = GetOverlappedResult(self.conn.h.0, &*self.ov, &mut n, true);
            }
        }
    }
}

/// Opens a connection to build `build`'s host; `start` starts it first if it isn't running (this build's only).
pub(super) fn connect(build: &str, start: bool) -> io::Result<Arc<Conn>> {
    let name = pipe_name(build)?;
    let w = wide(OsStr::new(&name));
    let mut started = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let h = unsafe {
            CreateFileW(PCWSTR(w.as_ptr()), (GENERIC_READ | GENERIC_WRITE).0, FILE_SHARE_NONE, None, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, None)
        };
        match h {
            Ok(h) => return Conn::new(h).map(Arc::new),
            Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => unsafe {
                let _ = WaitNamedPipeW(PCWSTR(w.as_ptr()), 1000);
            },
            Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => {
                if !start {
                    return Err(io::Error::new(io::ErrorKind::NotFound, "that session host has ended"));
                }
                if !started {
                    start_host()?;
                    started = true;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            Err(e) => return Err(e.into()),
        }
        if Instant::now() > deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "the session host did not answer"));
        }
    }
}

/// Every live session of this user's hosts: this build's and any older build's that still runs (after an update a window's
/// earlier sessions stay with the host that started them). Empty when no host runs, and for an elevated process (the
/// elevated host's sessions are not for any device to see). A host that does not answer is skipped; an error comes only
/// when none did.
pub fn list() -> io::Result<Vec<SessionInfo>> {
    if elevated() {
        return Ok(Vec::new());
    }
    let builds = pipe_prefix().map(|p| hosts_in(&pipe_names(), &p)).unwrap_or_default();
    super::list_builds(builds)
}

/// The names of the named pipes that exist (`\\.\pipe\*`), without the folder.
pub(super) fn pipe_names() -> Vec<String> {
    let pattern = wide(OsStr::new(r"\\.\pipe\*"));
    let mut data = WIN32_FIND_DATAW::default();
    let mut names = Vec::new();
    unsafe {
        let Ok(find) = FindFirstFileW(PCWSTR(pattern.as_ptr()), &mut data) else { return names };
        loop {
            let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(data.cFileName.len());
            names.push(String::from_utf16_lossy(&data.cFileName[..len]));
            if FindNextFileW(find, &mut data).is_err() {
                break;
            }
        }
        let _ = FindClose(find);
    }
    names
}

/// The folder the host runs from: a copy of this build outside the install folder.
fn host_dir() -> io::Result<(PathBuf, PathBuf)> {
    let exe = std::env::current_exe()?;
    let from = exe.parent().ok_or_else(|| io::Error::other("no folder"))?.to_path_buf();
    let root = dirs::data_local_dir().ok_or_else(|| io::Error::other("no local app data"))?.join("inalterm-host");
    Ok((from, root.join(build())))
}

/// Copies this build to the host folder (once) and starts it there.
fn start_host() -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    let (from, dir) = host_dir()?;
    let exe_name = std::env::current_exe()?.file_name().map(|n| n.to_owned()).unwrap_or_else(|| "inalterm.exe".into());
    if !dir.join(&exe_name).is_file() {
        let tmp = dir.with_extension("tmp");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)?;
        std::fs::copy(from.join(&exe_name), tmp.join(&exe_name))?;
        for f in ["conpty.dll", "OpenConsole.exe"] {
            if from.join(f).is_file() {
                std::fs::copy(from.join(f), tmp.join(f))?;
            }
        }
        if std::fs::rename(&tmp, &dir).is_err() && !dir.join(&exe_name).is_file() {
            return Err(io::Error::other("could not set up the session host"));
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
    // A hidden console, and no new process group (that turns Ctrl+C off in everything the host starts); out of the
    // window's job when allowed, so the host outlives the window whatever started it
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    let build = build();
    let run = |flags: u32| {
        std::process::Command::new(dir.join(&exe_name))
            .arg(ARG)
            .arg(&build)
            .current_dir(&dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(flags)
            .spawn()
    };
    run(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB).or_else(|_| run(CREATE_NO_WINDOW)).map(|_| ())
}

/// The security a pipe instance gets: this user and SYSTEM only.
struct PipeSecurity {
    sa: SECURITY_ATTRIBUTES,
    sd: PSECURITY_DESCRIPTOR,
}

impl PipeSecurity {
    fn new() -> io::Result<PipeSecurity> {
        let (sid, _) = identity()?;
        // elevated: a high integrity label, so a process of this user that is not elevated can neither read nor write it
        let label = if elevated() { "S:(ML;;NWNR;;;HI)" } else { "" };
        let sddl = wide(OsStr::new(&format!("D:P(A;;GA;;;{sid})(A;;GA;;;SY){label}")));
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(sddl.as_ptr()), SDDL_REVISION_1, &mut sd, None)? };
        let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
        Ok(PipeSecurity { sa, sd })
    }
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.sd.0)));
        }
    }
}

fn new_instance(name: &[u16], sec: &PipeSecurity, first: bool) -> io::Result<HANDLE> {
    let mut mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let h = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(mode.0),
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            256 * 1024,
            256 * 1024,
            0,
            Some(&sec.sa),
        )
    };
    if h.is_invalid() { Err(io::Error::last_os_error()) } else { Ok(h) }
}

fn accept(h: HANDLE) -> io::Result<()> {
    unsafe {
        let ev = Owned(CreateEventW(None, true, false, None)?);
        let mut ov = OVERLAPPED { hEvent: ev.0, ..Default::default() };
        match ConnectNamedPipe(h, Some(&mut ov)) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => Ok(()),
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                let mut n = 0u32;
                GetOverlappedResult(h, &ov, &mut n, true)?;
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }
}

/// Runs build `build`'s host until it has had no session for a while. Returns at once when that host already runs.
pub fn run(build: &str) {
    // the host itself never ends on a console signal (a Ctrl+C meant for a shell must not take every session down);
    // the shells get Ctrl+C as usual (see `conpty::spawn`)
    unsafe extern "system" fn keep(event: u32) -> windows::core::BOOL {
        // Ctrl+C and Ctrl+Break: ignored; closing, logoff and shutdown: the default (end)
        (event <= 1).into()
    }
    unsafe {
        let _ = windows::Win32::System::Console::SetConsoleCtrlHandler(Some(keep), true);
    }
    let Ok(name) = pipe_name(build) else { return };
    let name = wide(OsStr::new(&name));
    let Ok(sec) = PipeSecurity::new() else { return };
    // the first instance can only be made by the first host: a second one leaves quietly
    let Ok(next) = new_instance(&name, &sec, true) else { return };
    prune_old_hosts(build);
    std::thread::Builder::new()
        .name("host-reaper".into())
        .spawn(|| {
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
                        std::process::exit(0);
                    }
                } else {
                    idle_since = None;
                }
            }
        })
        .ok();
    accept_loop(build, &name, &sec, next);
}

/// Serves connections on the pipe, starting with the instance `next`, until no new instance can be made.
fn accept_loop(build: &str, name: &[u16], sec: &PipeSecurity, mut next: HANDLE) {
    loop {
        if accept(next).is_ok() {
            if let Ok(conn) = Conn::new(next) {
                let conn = Arc::new(conn);
                let build = build.to_string();
                let _ = std::thread::Builder::new().name("host-client".into()).spawn(move || serve(conn, &build));
            }
        } else {
            let _ = Owned(next);
        }
        match new_instance(name, sec, false) {
            Ok(h) => next = h,
            Err(_) => {
                std::thread::sleep(Duration::from_millis(200));
                match new_instance(name, sec, false) {
                    Ok(h) => next = h,
                    Err(_) => return,
                }
            }
        }
    }
}

/// Runs a host's accept loop on a thread, for a build string of the test's own (no reaper, so the process lives on):
/// returns once the pipe exists.
#[cfg(any(test, feature = "test-support"))]
pub(super) fn serve_in_thread(build: &str) -> io::Result<()> {
    test_job::enable();
    let build = build.to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("test-host".into()).spawn(move || {
        let bound = pipe_name(&build).and_then(|n| {
            let name = wide(OsStr::new(&n));
            let sec = PipeSecurity::new()?;
            let next = new_instance(&name, &sec, true)?;
            Ok((name, sec, next))
        });
        match bound {
            Ok((name, sec, next)) => {
                let _ = tx.send(Ok(()));
                accept_loop(&build, &name, &sec, next);
            }
            Err(e) => {
                let _ = tx.send(Err(e));
            }
        }
    })?;
    rx.recv().map_err(io::Error::other)?
}

/// Shells of an in-process test host live in a job object that kills them when the test process ends (its last
/// handle closes with the process): a test that leaves a session open leaves no shell behind. The real host never
/// enables it, its shells outlive windows by design.
#[cfg(any(test, feature = "test-support"))]
mod test_job {
    use super::Owned;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    static ON: AtomicBool = AtomicBool::new(false);
    /// The job's handle (as an integer: it lives as long as the process, never closed).
    static JOB: OnceLock<usize> = OnceLock::new();

    pub(super) fn enable() {
        ON.store(true, Ordering::SeqCst);
    }

    fn job() -> Option<HANDLE> {
        let h = *JOB.get_or_init(|| unsafe {
            let Ok(job) = CreateJobObjectW(None, windows::core::PCWSTR::null()) else { return 0 };
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if set.is_err() {
                drop(Owned(job));
                return 0;
            }
            job.0 as usize
        });
        (h != 0).then_some(HANDLE(h as *mut _))
    }

    /// Puts a freshly started shell in the job, when this process runs a test host.
    pub(super) fn adopt(process: &Owned) {
        if ON.load(Ordering::SeqCst)
            && let Some(job) = job()
        {
            let _ = unsafe { AssignProcessToJobObject(job, process.0) };
        }
    }
}

/// Removes copies of earlier builds no host runs from any more.
fn prune_old_hosts(build: &str) {
    let Some(root) = dirs::data_local_dir().map(|d| d.join("inalterm-host")) else { return };
    let mine = root.join(build);
    let Ok(dir) = std::fs::read_dir(&root) else { return };
    for e in dir.flatten() {
        let p = e.path();
        if p != mine && p.is_dir() {
            // a host still running from it keeps its exe locked, and the removal fails: fine
            let _ = std::fs::remove_file(p.join("inalterm.exe")).and_then(|_| std::fs::remove_dir_all(&p));
        }
    }
}

// ---- a session's pseudoconsole ------------------------------------------------------------------------------------

/// A session's pseudoconsole and the pipe its input goes to.
pub(super) struct Pty {
    console: Console,
    input: Mutex<Owned>,
}

impl Pty {
    /// Bytes for the shell (blocking, under the lock: two clients' input never mixes).
    pub(super) fn write(&self, data: &[u8]) {
        let input = self.input.lock().unwrap();
        let mut rest: &[u8] = data;
        while !rest.is_empty() {
            let mut n = 0u32;
            if unsafe { WriteFile(input.0, Some(rest), Some(&mut n), None) }.is_err() || n == 0 {
                break;
            }
            rest = &rest[n as usize..];
        }
    }

    pub(super) fn resize(&self, cols: u16, rows: u16) {
        self.console.resize(cols, rows);
    }

    pub(super) fn close(&self) {
        let console = self.console.clone();
        // closing can wait for the output to be read: the reader goes on meanwhile
        let _ = std::thread::Builder::new().name("host-close".into()).spawn(move || console.close());
    }
}

pub(super) fn start_session(req: &SpawnRequest, build: &str) -> io::Result<(u64, Arc<Session>)> {
    let vars = crate::env::child_env(crate::env::user_environment(), std::env::vars_os(), &req.env);
    let block = crate::env::to_block(&vars);
    let cmdline = conpty::command_line(&req.program, &req.args);
    let spawned = conpty::spawn(&cmdline, req.cwd.as_deref().filter(|p| p.is_dir()), &block, req.cols.max(1), req.rows.max(1), conpty::api().flags())?;
    #[cfg(any(test, feature = "test-support"))]
    test_job::adopt(&spawned.process);
    let process = Arc::new(spawned.process);
    let pty = Pty { console: spawned.console.clone(), input: Mutex::new(spawned.input) };
    let (id, session) = super::new_session(build, pty, spawned.pid, req.cols.max(1), req.rows.max(1));

    // the shell ends: its pseudoconsole closes, so the output pipe ends after the last bytes
    let console = spawned.console.clone();
    let p = process.clone();
    std::thread::Builder::new().name("host-wait".into()).spawn(move || {
        unsafe { WaitForSingleObject(p.0, INFINITE) };
        console.close();
    })?;

    let s = session.clone();
    let output = spawned.output;
    std::thread::Builder::new().name("host-read".into()).spawn(move || {
        read_session(id, &s, output, &process);
    })?;
    Ok((id, session))
}

/// Reads a session's output into its replay and to its clients, until the shell ends.
fn read_session(id: u64, s: &Session, output: Owned, process: &Owned) {
    let Ok(ev) = (unsafe { CreateEventW(None, true, false, None) }) else { return };
    let ev = Owned(ev);
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let mut ov = OVERLAPPED { hEvent: ev.0, ..Default::default() };
        let mut n = 0u32;
        let ok = unsafe {
            match ReadFile(output.0, Some(&mut buf), None, Some(&mut ov)) {
                Ok(()) => true,
                Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => true,
                Err(_) => false,
            }
        } && unsafe { GetOverlappedResult(output.0, &ov, &mut n, true) }.is_ok();
        if !ok {
            break;
        }
        if n == 0 {
            continue;
        }
        s.output(&buf[..n as usize]);
    }
    let mut code = 0u32;
    let code = unsafe {
        WaitForSingleObject(process.0, 1000);
        (GetExitCodeProcess(process.0, &mut code).is_ok() && code != STILL_ACTIVE.0 as u32).then_some(code)
    };
    super::ended(id, s, code);
}

/// Whether `path` is inside the folder hosts run from (for tests and diagnostics).
pub fn is_host_copy(path: &Path) -> bool {
    dirs::data_local_dir().is_some_and(|d| path.starts_with(d.join("inalterm-host")))
}
