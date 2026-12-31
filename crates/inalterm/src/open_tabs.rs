//! "Always open sessions in a new tab" (Settings › Terminal, off by default): a second inalterm — rustyfiles' "Open in
//! inalterm", a shortcut, another copy — leaves the folder it was started with on a named pipe the inalterm already
//! running listens on, and the session opens as a tab in one of its windows. No window is opened for it: with an
//! inalterm running, a start never makes another window.
//!
//! With nothing running, the pipe has no reader and the start is a window, as it always was (the setting's other half:
//! a session opens in a window when there is no window to put it in).
//!
//! The pipe is per Windows session and user profile (`%USERPROFILE%`), so another user's inalterm never takes a request.

/// The longest request read: a folder path.
const MAX_REQUEST: usize = 4096;

#[cfg(windows)]
pub use windows_only::{hand_off, serve};

/// Leaves the folder for the inalterm already running (`false` when none took it). Only Windows has the pipe.
#[cfg(not(windows))]
pub fn hand_off(_cwd: Option<&std::path::Path>) -> bool {
    false
}

#[cfg(not(windows))]
pub fn serve(_cx: &mut gpui_kit::App) {}

#[cfg(windows)]
mod windows_only {
    use std::ffi::OsStr;
    use std::io;
    use std::os::windows::ffi::OsStrExt as _;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use futures::StreamExt as _;
    use futures::channel::mpsc::{UnboundedSender, unbounded};
    use gpui_kit::{AnyWindowHandle, App, WeakEntity};
    use windows::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GENERIC_WRITE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_INBOUND, ReadFile, WriteFile,
    };
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
        PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, WaitNamedPipeW,
    };
    use windows::core::PCWSTR;

    use super::MAX_REQUEST;
    use crate::app::{Start, Workspace};

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn fnv(s: &str) -> u64 {
        s.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
    }

    /// The pipe this user's inalterm listens on: one per user profile and logon session, so that another user's (or
    /// another session's) inalterm never takes a request.
    fn pipe_name() -> &'static str {
        static NAME: OnceLock<String> = OnceLock::new();
        NAME.get_or_init(|| {
            let who = format!(
                "{}|{}",
                std::env::var("USERPROFILE").unwrap_or_default().to_ascii_lowercase(),
                std::env::var("SESSIONNAME").unwrap_or_default()
            );
            format!(r"\\.\pipe\inalterm-open-{:016x}", fnv(&who))
        })
    }

    /// Leaves `cwd` (empty for the default folder) for the inalterm already running: `false` when none listens — an
    /// older copy without this pipe, or no inalterm at all — and the caller starts one as before.
    pub fn hand_off(cwd: Option<&Path>) -> bool {
        let name = wide(OsStr::new(pipe_name()));
        let text = cwd.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let deadline = Instant::now() + Duration::from_millis(1500);
        loop {
            // write only: the reading end is the running inalterm's
            let opened = unsafe {
                CreateFileW(PCWSTR(name.as_ptr()), GENERIC_WRITE.0, FILE_SHARE_NONE, None, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, None)
            };
            match opened {
                Ok(pipe) => {
                    let mut written = 0u32;
                    let sent = unsafe { WriteFile(pipe, Some(text.as_bytes()), Some(&mut written), None) }.is_ok();
                    unsafe {
                        let _ = CloseHandle(pipe);
                    }
                    return sent;
                }
                // every instance is busy with the request before: wait for the next
                Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => unsafe {
                    let _ = WaitNamedPipeW(PCWSTR(name.as_ptr()), 200);
                },
                // the listener is between two instances
                Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => std::thread::sleep(Duration::from_millis(50)),
                Err(_) => return false,
            }
            if Instant::now() > deadline {
                return false;
            }
        }
    }

    /// Listens for a second inalterm's session and opens it as a tab (`open_tabs::hand_off` is the other end).
    pub fn serve(cx: &mut App) {
        let (requests, mut heard) = unbounded();
        let listening = std::thread::Builder::new().name("inalterm-open-tabs".into()).spawn(move || listen(requests));
        if let Err(e) = listening {
            log::warn!("no thread for a second inalterm's session: {e}");
            return;
        }
        cx.spawn(async move |cx| {
            while let Some(cwd) = heard.next().await {
                cx.update(move |cx| open(cwd, cx));
            }
        })
        .detach();
    }

    fn listen(requests: UnboundedSender<Option<PathBuf>>) {
        let name = wide(OsStr::new(pipe_name()));
        loop {
            // SAFETY: a byte pipe this user's processes (and SYSTEM) may open; one instance per awaiting connection
            let pipe = unsafe {
                CreateNamedPipeW(
                    PCWSTR(name.as_ptr()),
                    PIPE_ACCESS_INBOUND,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    PIPE_UNLIMITED_INSTANCES,
                    MAX_REQUEST as u32,
                    MAX_REQUEST as u32,
                    0,
                    None,
                )
            };
            if pipe.is_invalid() {
                log::warn!("no pipe for a second inalterm's session: {}", io::Error::last_os_error());
                return;
            }
            let connected = unsafe { ConnectNamedPipe(pipe, None) };
            let taken = connected.is_ok() || connected.is_err_and(|e| e.code() == ERROR_PIPE_CONNECTED.to_hresult());
            if taken {
                let mut buf = vec![0u8; MAX_REQUEST];
                let mut read = 0u32;
                if unsafe { ReadFile(pipe, Some(&mut buf), Some(&mut read), None) }.is_ok() {
                    let text = String::from_utf8_lossy(&buf[..read as usize]).trim().to_string();
                    let cwd = (!text.is_empty()).then(|| PathBuf::from(text)).filter(|p| p.is_dir());
                    if requests.unbounded_send(cwd).is_err() {
                        unsafe {
                            let _ = CloseHandle(pipe);
                        }
                        return;
                    }
                }
            }
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
                let _ = CloseHandle(pipe);
            }
        }
    }

    /// Opens the session in a window of this inalterm: a tab where it belongs, a window when there is none to put it in.
    fn open(cwd: Option<PathBuf>, cx: &mut App) {
        let Some((handle, ws)) = target(cx) else {
            crate::open_main_window(Start::Folder(cwd), cx);
            return;
        };
        let tab_cwd = cwd.clone();
        let opened = handle.update(cx, |_, window, cx| {
            if let Some(ws) = ws.upgrade() {
                ws.update(cx, |ws, cx| ws.open_session(tab_cwd, window, cx));
                window.activate_window();
            }
        });
        if opened.is_err() {
            crate::open_main_window(Start::Folder(cwd), cx);
        }
    }

    /// The window the session belongs in: the one being used, else the newest (the drop-down window is no place for a
    /// session started somewhere else).
    fn target(cx: &mut App) -> Option<(AnyWindowHandle, WeakEntity<Workspace>)> {
        let windows: Vec<(AnyWindowHandle, WeakEntity<Workspace>)> = {
            let list = &cx.try_global::<crate::handoff::Workspaces>()?.0;
            list.iter()
                .filter(|(_, ws)| ws.upgrade().is_some_and(|ws| !ws.read(cx).is_quake()))
                .cloned()
                .collect()
        };
        for (handle, ws) in &windows {
            if handle.update(cx, |_, window, _| window.is_window_active()).unwrap_or(false) {
                return Some((*handle, ws.clone()));
            }
        }
        windows.last().cloned()
    }
}
