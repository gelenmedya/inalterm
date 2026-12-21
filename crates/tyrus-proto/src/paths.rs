//! Runtime paths, daemon metadata, and atomic file helpers shared across daemon, CLI, and GUI.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Default session name when `TYRUS_SESSION` is not set.
pub const DEFAULT_SESSION: &str = "default";

/// Persistent configuration directory (`%APPDATA%\tyrus` on Windows, `~/.config/tyrus` on Linux,
/// `~/Library/Application Support/tyrus` on macOS). Overridden by `TYRUS_CONFIG_DIR`.
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("TYRUS_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("tyrus")
}

/// Ephemeral runtime directory for sockets and daemon discovery metadata.
/// Overridden by `TYRUS_RUNTIME_DIR` (useful for isolated tests and multiple instances).
pub fn runtime_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("TYRUS_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    #[cfg(target_os = "linux")]
    if let Some(d) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d).join("tyrus");
    }
    #[cfg(target_os = "macos")]
    if let Some(d) = dirs::cache_dir() {
        return d.join("tyrus");
    }
    data_dir().join("run")
}

/// Sanitizes a session name for safe inclusion in paths and Windows pipe names.
pub fn sanitize_session(session: &str) -> String {
    let s: String = session
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect();
    if s.is_empty() { DEFAULT_SESSION.to_string() } else { s }
}

/// Unix domain socket path for `session` (Linux and macOS).
pub fn daemon_socket_path(session: &str) -> PathBuf {
    let s = sanitize_session(session);
    runtime_dir().join(format!("daemon-{s}.sock"))
}

/// Local Unix socket path used by the optional WSL fast bridge inside Linux.
pub fn wsl_bridge_socket_path(session: &str) -> PathBuf {
    let s = sanitize_session(session);
    runtime_dir().join(format!("wsl-bridge-{s}.sock"))
}

/// Windows Named Pipe path for `session`, scoped to the current user name.
pub fn daemon_pipe_name(session: &str) -> String {
    let s = sanitize_session(session);
    let user: String = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "user".into())
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect();
    let user = if user.is_empty() { "user" } else { &user };
    format!(r"\\.\pipe\tyrus-{user}-{s}")
}

/// Metadata file written by a running daemon so clients (GUI, CLI, WSL) can discover it.
pub fn daemon_meta_path(session: &str) -> PathBuf {
    let s = sanitize_session(session);
    runtime_dir().join(format!("daemon-{s}.json"))
}

/// Discovery metadata written atomically by `tyrus-daemon`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonMeta {
    pub pid: u32,
    pub session: String,
    pub version: String,
    /// Primary local IPC endpoint (Unix socket path on Unix, Named Pipe on Windows).
    pub endpoint: String,
    /// Optional loopback TCP port (`127.0.0.1:<port>`) for mirrored-mode WSL2 fast access.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tcp_port: Option<u16>,
    /// Random hex auth token required on loopback TCP connections.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tcp_token: Option<String>,
}

impl DaemonMeta {
    pub fn load(session: &str) -> Option<Self> {
        let bytes = std::fs::read(daemon_meta_path(session)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn load_from(path: &Path) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn save(&self) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomic(&daemon_meta_path(&self.session), &bytes)
    }

    pub fn remove(session: &str) {
        let _ = std::fs::remove_file(daemon_meta_path(session));
    }
}

/// Writes a file atomically via a temporary sibling file (setting `0600` permissions on Unix).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path)
}

/// Returns the active session name from `TYRUS_SESSION` or [`DEFAULT_SESSION`].
pub fn current_session() -> String {
    std::env::var("TYRUS_SESSION")
        .ok()
        .map(|s| sanitize_session(&s))
        .unwrap_or_else(|| DEFAULT_SESSION.to_string())
}

/// Returns the calling terminal's ID from `TYRUS_ID`, if running inside a Tyrus terminal.
pub fn current_terminal_id() -> Option<u32> {
    std::env::var("TYRUS_ID").ok()?.trim().parse::<u32>().ok().filter(|&n| n > 0)
}

/// Generates a 256-bit random hex token using OS entropy without external RNG crates.
pub fn generate_token() -> String {
    let mut buf = [0u8; 32];
    fill_random(&mut buf);
    let mut out = String::with_capacity(64);
    for b in buf {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn fill_random(buf: &mut [u8]) {
    #[cfg(unix)]
    {
        use std::io::Read;
        if let Ok(mut f) = std::fs::File::open("/dev/urandom")
            && f.read_exact(buf).is_ok()
        {
            return;
        }
    }
    // Fallback mixing time + pid + stack address (used on Windows or if /dev/urandom is unavailable)
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u128;
    let addr = buf.as_ptr() as usize as u128;
    let mut state = now ^ (pid << 64) ^ (addr << 17) ^ 0x9e37_79b9_7f4a_7c15_6c62_272e_07bb_0142;
    for chunk in buf.chunks_mut(8) {
        // splitmix64 step
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state as u64;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        let bytes = z.to_le_bytes();
        chunk.copy_from_slice(&bytes[..chunk.len()]);
    }
}
