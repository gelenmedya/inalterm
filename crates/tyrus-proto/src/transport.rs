//! Cross-platform IPC transport:
//! - Linux & macOS: Unix domain sockets (`AF_UNIX`, permissions `0600`)
//! - Windows: user-scoped Named Pipes (`PIPE_REJECT_REMOTE_CLIENTS`) + optional authenticated loopback TCP
//!   (`127.0.0.1:<ephemeral>`) for mirrored-mode WSL2 fast access.
//! - WSL2: transparently connects to a local WSL fast bridge socket, mirrored loopback TCP, or spawns a
//!   piped `tyrus-ctl.exe --stdio-proxy` fallback.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
#[cfg(unix)]
use std::path::Path;
use std::time::Duration;

use crate::paths::{self, DaemonMeta};
use crate::protocol::{self, ClientKind, PROTOCOL_VERSION, Request, Response};

/// A bidirectional IPC stream to/from `tyrus-daemon`.
pub enum IpcStream {
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixStream),
    Tcp(TcpStream),
    #[cfg(windows)]
    Pipe(win_pipe::PipeStream),
}

impl IpcStream {
    pub fn set_read_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            IpcStream::Unix(s) => s.set_read_timeout(dur),
            IpcStream::Tcp(s) => s.set_read_timeout(dur),
            #[cfg(windows)]
            IpcStream::Pipe(_) => Ok(()),
        }
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        match self {
            #[cfg(unix)]
            IpcStream::Unix(s) => Ok(IpcStream::Unix(s.try_clone()?)),
            IpcStream::Tcp(s) => Ok(IpcStream::Tcp(s.try_clone()?)),
            #[cfg(windows)]
            IpcStream::Pipe(p) => Ok(IpcStream::Pipe(p.try_clone()?)),
        }
    }
}

impl Read for IpcStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            IpcStream::Unix(s) => s.read(buf),
            IpcStream::Tcp(s) => s.read(buf),
            #[cfg(windows)]
            IpcStream::Pipe(p) => p.read(buf),
        }
    }
}

impl Write for IpcStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            IpcStream::Unix(s) => s.write(buf),
            IpcStream::Tcp(s) => s.write(buf),
            #[cfg(windows)]
            IpcStream::Pipe(p) => p.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            IpcStream::Unix(s) => s.flush(),
            IpcStream::Tcp(s) => s.flush(),
            #[cfg(windows)]
            IpcStream::Pipe(p) => p.flush(),
        }
    }
}

/// Primary daemon IPC listener.
pub enum IpcListener {
    #[cfg(unix)]
    Unix {
        listener: std::os::unix::net::UnixListener,
        path: std::path::PathBuf,
    },
    #[cfg(windows)]
    Pipe(win_pipe::PipeListener),
}

impl IpcListener {
    /// Binds the primary local IPC endpoint for `session`.
    pub fn bind(session: &str) -> io::Result<(Self, String)> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            use std::os::unix::net::{UnixListener, UnixStream};

            let path = paths::daemon_socket_path(session);
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
                let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            }
            // If a socket file exists, probe it first so we never stomp on a live daemon.
            if path.exists() {
                if UnixStream::connect(&path).is_ok() {
                    return Err(io::Error::new(io::ErrorKind::AddrInUse, format!("daemon already running at {}", path.display())));
                }
                let _ = std::fs::remove_file(&path);
            }
            let listener = UnixListener::bind(&path)?;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            let endpoint = path.to_string_lossy().into_owned();
            Ok((IpcListener::Unix { listener, path }, endpoint))
        }
        #[cfg(windows)]
        {
            let name = paths::daemon_pipe_name(session);
            let listener = win_pipe::PipeListener::bind(name.clone())?;
            Ok((IpcListener::Pipe(listener), name))
        }
    }

    /// Accepts one client connection (blocking).
    pub fn accept(&self) -> io::Result<IpcStream> {
        match self {
            #[cfg(unix)]
            IpcListener::Unix { listener, .. } => {
                let (stream, _) = listener.accept()?;
                Ok(IpcStream::Unix(stream))
            }
            #[cfg(windows)]
            IpcListener::Pipe(l) => Ok(IpcStream::Pipe(l.accept()?)),
        }
    }
}

impl Drop for IpcListener {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            let IpcListener::Unix { path, .. } = self;
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Optional authenticated loopback listener (`127.0.0.1:0`) for mirrored-mode WSL2 clients.
pub fn bind_loopback_tcp() -> io::Result<(TcpListener, u16)> {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))?;
    let port = listener.local_addr()?.port();
    Ok((listener, port))
}

/// Connects to the daemon for `session` and completes the `Hello` handshake.
pub fn connect_session(session: &str, client: ClientKind) -> io::Result<IpcStream> {
    // 1. Explicit socket/endpoint override (e.g. from WSL bridge or custom config)
    if let Ok(sock) = std::env::var("TYRUS_SOCKET")
        && !sock.is_empty()
    {
        if let Some(rest) = sock.strip_prefix("tcp://") {
            let mut stream = connect_tcp_str(rest)?;
            let token = std::env::var("TYRUS_TOKEN").ok();
            handshake(&mut stream, client, token)?;
            return Ok(stream);
        }
        let mut stream = connect_local_endpoint(&sock)?;
        handshake(&mut stream, client, None)?;
        return Ok(stream);
    }

    // 2. Primary local endpoint (Unix socket on Linux/macOS, Named Pipe on Windows)
    #[cfg(unix)]
    {
        let sock = paths::daemon_socket_path(session);
        if sock.exists()
            && let Ok(mut s) = std::os::unix::net::UnixStream::connect(&sock).map(IpcStream::Unix)
        {
            handshake(&mut s, client, None)?;
            return Ok(s);
        }
        // Inside WSL: check local fast bridge socket if active
        let bridge = paths::wsl_bridge_socket_path(session);
        if bridge.exists()
            && let Ok(mut s) = std::os::unix::net::UnixStream::connect(&bridge).map(IpcStream::Unix)
        {
            handshake(&mut s, client, None)?;
            return Ok(s);
        }
        // Inside WSL mirrored mode: check Windows daemon metadata file passed via TYRUS_META
        if let Ok(meta_path) = std::env::var("TYRUS_META")
            && let Some(meta) = DaemonMeta::load_from(Path::new(&meta_path))
            && let Some(port) = meta.tcp_port
            && let Ok(mut s) = connect_tcp_port(port)
        {
            handshake(&mut s, client, meta.tcp_token)?;
            return Ok(s);
        }
    }

    #[cfg(windows)]
    {
        let pipe = paths::daemon_pipe_name(session);
        if let Ok(mut s) = win_pipe::connect(&pipe).map(IpcStream::Pipe) {
            handshake(&mut s, client, None)?;
            return Ok(s);
        }
        if let Some(meta) = DaemonMeta::load(session) {
            if let Ok(mut s) = win_pipe::connect(&meta.endpoint).map(IpcStream::Pipe) {
                handshake(&mut s, client, None)?;
                return Ok(s);
            }
            if let Some(port) = meta.tcp_port
                && let Ok(mut s) = connect_tcp_port(port)
            {
                handshake(&mut s, client, meta.tcp_token)?;
                return Ok(s);
            }
        }
    }

    Err(io::Error::new(
        io::ErrorKind::NotConnected,
        format!("no running tyrus-daemon found for session '{session}'"),
    ))
}

/// Connects directly to a known endpoint path (Unix socket path or Windows Named Pipe).
pub fn connect_local_endpoint(endpoint: &str) -> io::Result<IpcStream> {
    #[cfg(unix)]
    {
        Ok(IpcStream::Unix(std::os::unix::net::UnixStream::connect(endpoint)?))
    }
    #[cfg(windows)]
    {
        Ok(IpcStream::Pipe(win_pipe::connect(endpoint)?))
    }
}

fn connect_tcp_port(port: u16) -> io::Result<IpcStream> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let stream = TcpStream::connect_timeout(&addr, Duration::from_millis(250))?;
    let _ = stream.set_nodelay(true);
    Ok(IpcStream::Tcp(stream))
}

fn connect_tcp_str(addr_str: &str) -> io::Result<IpcStream> {
    let addr: SocketAddr = addr_str.parse().map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let stream = TcpStream::connect_timeout(&addr, Duration::from_millis(250))?;
    let _ = stream.set_nodelay(true);
    Ok(IpcStream::Tcp(stream))
}

pub fn handshake(stream: &mut IpcStream, client: ClientKind, token: Option<String>) -> io::Result<()> {
    protocol::write_json(
        stream,
        &Request::Hello { client, token, protocol_version: PROTOCOL_VERSION },
    )?;
    match protocol::read_json::<Response>(stream)? {
        Response::Hello { .. } => Ok(()),
        Response::Error { message } => Err(io::Error::new(io::ErrorKind::PermissionDenied, message)),
        other => Err(io::Error::new(io::ErrorKind::InvalidData, format!("unexpected hello reply: {other:?}"))),
    }
}

/// Sends a single control request and reads a single JSON response.
pub fn round_trip(stream: &mut IpcStream, req: &Request) -> io::Result<Response> {
    protocol::write_json(stream, req)?;
    protocol::read_json(stream)
}

#[cfg(windows)]
mod win_pipe {
    use std::ffi::OsStr;
    use std::io::{self, Read, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::sync::Arc;
    use std::time::Duration;

    use windows::Win32::Foundation::{
        CloseHandle, DuplicateHandle, DUPLICATE_SAME_ACCESS, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_BUSY,
        ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, OPEN_EXISTING,
        PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
    };
    use windows::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
        PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, WaitNamedPipeW,
    };
    use windows::Win32::System::Threading::{CreateEventW, GetCurrentProcess};
    use windows::core::PCWSTR;

    const PIPE_BUF: u32 = 64 * 1024;

    struct OwnedHandle(HANDLE);
    unsafe impl Send for OwnedHandle {}
    unsafe impl Sync for OwnedHandle {}
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    /// Full-duplex overlapped Windows Named Pipe stream: concurrent `ReadFile` and `WriteFile`
    /// on cloned handles never deadlock in the Windows kernel.
    pub struct PipeStream(Arc<OwnedHandle>);

    impl PipeStream {
        pub fn try_clone(&self) -> io::Result<Self> {
            let mut dup = HANDLE::default();
            unsafe {
                let proc = GetCurrentProcess();
                DuplicateHandle(proc, self.0.0, proc, &mut dup, 0, false, DUPLICATE_SAME_ACCESS)
                    .map_err(|e| io::Error::other(e.to_string()))?;
            }
            Ok(PipeStream(Arc::new(OwnedHandle(dup))))
        }
    }

    fn make_event() -> io::Result<OwnedHandle> {
        let ev = unsafe { CreateEventW(None, true, false, None) }.map_err(|e| io::Error::other(e.to_string()))?;
        Ok(OwnedHandle(ev))
    }

    fn is_eof(code: windows::core::HRESULT) -> bool {
        code == ERROR_BROKEN_PIPE.to_hresult() || code == ERROR_PIPE_NOT_CONNECTED.to_hresult()
    }

    impl Read for PipeStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let ev = make_event()?;
            let mut ov = OVERLAPPED { hEvent: ev.0, ..Default::default() };
            let mut n = 0u32;
            match unsafe { ReadFile(self.0.0, Some(buf), Some(&mut n), Some(&mut ov)) } {
                Ok(()) => Ok(n as usize),
                Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                    match unsafe { GetOverlappedResult(self.0.0, &ov, &mut n, true) } {
                        Ok(()) => Ok(n as usize),
                        Err(e) if is_eof(e.code()) => Ok(0),
                        Err(e) => Err(io::Error::other(e.to_string())),
                    }
                }
                Err(e) if is_eof(e.code()) => Ok(0),
                Err(e) => Err(io::Error::other(e.to_string())),
            }
        }
    }

    impl Write for PipeStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let ev = make_event()?;
            let mut ov = OVERLAPPED { hEvent: ev.0, ..Default::default() };
            let mut n = 0u32;
            match unsafe { WriteFile(self.0.0, Some(buf), Some(&mut n), Some(&mut ov)) } {
                Ok(()) => Ok(n as usize),
                Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                    unsafe { GetOverlappedResult(self.0.0, &ov, &mut n, true) }
                        .map_err(|e| io::Error::other(e.to_string()))?;
                    Ok(n as usize)
                }
                Err(e) => Err(io::Error::other(e.to_string())),
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    /// Always keeps one listening Named Pipe instance open in the Windows kernel so rapid
    /// sequential clients never see a gap between `ConnectNamedPipe` and the next `CreateNamedPipeW`.
    pub struct PipeListener {
        name: String,
        next: std::sync::Mutex<Option<OwnedHandle>>,
    }

    impl PipeListener {
        pub fn bind(name: String) -> io::Result<Self> {
            let first = create_instance(&name, true)?;
            Ok(Self { name, next: std::sync::Mutex::new(Some(first)) })
        }

        pub fn accept(&self) -> io::Result<PipeStream> {
            let owned = {
                let mut guard = self.next.lock().unwrap();
                match guard.take() {
                    Some(h) => h,
                    None => create_instance(&self.name, false)?,
                }
            };
            let ev = make_event()?;
            let mut ov = OVERLAPPED { hEvent: ev.0, ..Default::default() };
            let connected = match unsafe { ConnectNamedPipe(owned.0, Some(&mut ov)) } {
                Ok(()) => Ok(()),
                Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => Ok(()),
                Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                    let mut n = 0u32;
                    unsafe { GetOverlappedResult(owned.0, &ov, &mut n, true) }
                        .map_err(|e| io::Error::other(e.to_string()))
                }
                Err(e) => Err(io::Error::other(e.to_string())),
            };
            // Immediately pre-create the next listening instance before handing this client off.
            if let Ok(fresh) = create_instance(&self.name, false) {
                *self.next.lock().unwrap() = Some(fresh);
            }
            connected?;
            Ok(PipeStream(Arc::new(owned)))
        }
    }

    fn create_instance(name: &str, first: bool) -> io::Result<OwnedHandle> {
        let w = wide(name);
        let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if first {
            open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let h = unsafe {
            CreateNamedPipeW(
                PCWSTR(w.as_ptr()),
                open_mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                PIPE_BUF,
                PIPE_BUF,
                0,
                None,
            )
        };
        if h.is_invalid() {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedHandle(h))
    }

    pub fn connect(name: &str) -> io::Result<PipeStream> {
        let w = wide(name);
        for _ in 0..8 {
            match unsafe {
                CreateFileW(
                    PCWSTR(w.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    None,
                )
            } {
                Ok(h) => return Ok(PipeStream(Arc::new(OwnedHandle(h)))),
                Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => {
                    let _ = unsafe { WaitNamedPipeW(PCWSTR(w.as_ptr()), 250) };
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(io::Error::other(e.to_string())),
            }
        }
        Err(io::Error::new(io::ErrorKind::TimedOut, format!("pipe busy: {name}")))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn unix_listener_and_client_round_trip() {
        let dir = std::env::temp_dir().join(format!("tyrus-proto-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("test.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut s = IpcStream::Unix(s);
            let req: Request = protocol::read_json(&mut s).unwrap();
            assert!(matches!(req, Request::Hello { .. }));
            protocol::write_json(&mut s, &Response::Hello {
                session: "test".into(),
                version: "0.1.2".into(),
                protocol_version: PROTOCOL_VERSION,
            })
            .unwrap();
            let req2: Request = protocol::read_json(&mut s).unwrap();
            assert!(matches!(req2, Request::Ping));
            protocol::write_json(&mut s, &Response::Pong).unwrap();
        });
        let mut client = connect_local_endpoint(&sock.to_string_lossy()).unwrap();
        handshake(&mut client, ClientKind::Cli, None).unwrap();
        let reply = round_trip(&mut client, &Request::Ping).unwrap();
        assert!(matches!(reply, Response::Pong));
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
