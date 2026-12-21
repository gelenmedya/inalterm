//! Connection abstraction for `tyrus-ctl`: connects over Unix socket, Windows Named Pipe,
//! WSL fast bridge socket, mirrored WSL loopback TCP, or a piped `tyrus-ctl.exe --stdio-proxy` fallback.

use std::io::{self, Read, Write};
#[cfg(unix)]
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

#[cfg(unix)]
use tyrus_proto::protocol::PROTOCOL_VERSION;
use tyrus_proto::protocol::{self, ClientKind, Request, Response};
use tyrus_proto::transport::{IpcStream, connect_session};

/// A bidirectional client connection to `tyrus-daemon`.
pub enum CtlConn {
    Direct(IpcStream),
    #[cfg(unix)]
    Proxy {
        child: Child,
        stdin: ChildStdin,
        stdout: ChildStdout,
    },
}

impl CtlConn {
    /// Connects to the daemon for `session`. On Linux/WSL, if direct local/bridge/mirrored
    /// endpoints are unavailable and `TYRUS_CTL` points to a Windows `tyrus-ctl.exe`, transparently
    /// falls back to `tyrus-ctl.exe --stdio-proxy`.
    pub fn connect(session: &str, kind: ClientKind) -> io::Result<Self> {
        match connect_session(session, kind) {
            Ok(stream) => Ok(Self::Direct(stream)),
            Err(primary_err) => {
                #[cfg(unix)]
                if let Ok(win_ctl) = std::env::var("TYRUS_CTL")
                    && !win_ctl.is_empty()
                    && std::path::Path::new(&win_ctl).is_file()
                {
                    return Self::spawn_proxy(&win_ctl, session, kind);
                }
                Err(primary_err)
            }
        }
    }

    #[cfg(unix)]
    pub fn spawn_proxy(win_ctl: &str, session: &str, kind: ClientKind) -> io::Result<Self> {
        let mut child = Command::new(win_ctl)
            .args(["--stdio-proxy", "--session", session])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| io::Error::other("missing proxy stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| io::Error::other("missing proxy stdout"))?;
        let mut conn = Self::Proxy { child, stdin, stdout };
        conn.send(&Request::Hello { client: kind, token: None, protocol_version: PROTOCOL_VERSION })?;
        match conn.recv()? {
            Response::Hello { .. } => Ok(conn),
            Response::Error { message } => Err(io::Error::new(io::ErrorKind::PermissionDenied, message)),
            other => Err(io::Error::new(io::ErrorKind::InvalidData, format!("unexpected proxy hello: {other:?}"))),
        }
    }

    pub fn send(&mut self, req: &Request) -> io::Result<()> {
        match self {
            Self::Direct(s) => protocol::write_json(s, req),
            #[cfg(unix)]
            Self::Proxy { stdin, .. } => protocol::write_json(stdin, req),
        }
    }

    pub fn recv(&mut self) -> io::Result<Response> {
        match self {
            Self::Direct(s) => protocol::read_json(s),
            #[cfg(unix)]
            Self::Proxy { stdout, .. } => protocol::read_json(stdout),
        }
    }

    pub fn request(&mut self, req: &Request) -> io::Result<Response> {
        self.send(req)?;
        self.recv()
    }
}

#[cfg(unix)]
impl Drop for CtlConn {
    fn drop(&mut self) {
        if let Self::Proxy { child, .. } = self {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Runs `--stdio-proxy`: forwards raw framed IPC messages between stdin/stdout and the local daemon.
/// Used by WSL2 NAT-mode clients to talk to Windows Named Pipes with zero open ports or firewall prompts.
pub fn run_stdio_proxy(session: &str) -> io::Result<()> {
    // Connect raw without Hello (the peer sends Hello itself through the proxy)
    let mut stream = connect_raw_local(session)?;
    let mut stream_read = stream.try_clone()?;

    let reader = std::thread::spawn(move || {
        let mut stdout = io::stdout().lock();
        let mut buf = [0u8; 16 * 1024];
        loop {
            match stream_read.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if stdout.write_all(&buf[..n]).is_err() || stdout.flush().is_err() {
                        break;
                    }
                }
            }
        }
    });

    let mut stdin = io::stdin().lock();
    let mut buf = [0u8; 16 * 1024];
    loop {
        match stdin.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if stream.write_all(&buf[..n]).is_err() || stream.flush().is_err() {
                    break;
                }
            }
        }
    }
    drop(stream);
    let _ = reader.join();
    Ok(())
}

fn connect_raw_local(session: &str) -> io::Result<IpcStream> {
    #[cfg(windows)]
    {
        let pipe = tyrus_proto::paths::daemon_pipe_name(session);
        tyrus_proto::transport::connect_local_endpoint(&pipe)
    }
    #[cfg(unix)]
    {
        let sock = tyrus_proto::paths::daemon_socket_path(session);
        tyrus_proto::transport::connect_local_endpoint(&sock.to_string_lossy())
    }
}
