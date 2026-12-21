//! Control & streaming wire protocol between `tyrus-daemon`, `tyrus` GUI, and `tyrus-ctl` (CLI / MCP).
//!
//! Framing on the wire: `[u32 little-endian payload_len][u8 FrameKind][payload bytes]`.
//! - `FrameKind::Json` (`b'J'`): UTF-8 JSON for control requests, responses, and events.
//! - `FrameKind::Viewport` (`b'V'`): compact binary [`ViewportFrame`].

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

use crate::naming::Target;
use crate::viewport::{LineAround, SearchMatch, ViewportFrame, decode_viewport, encode_viewport};

pub const PROTOCOL_VERSION: u32 = 1;

/// Maximum wire frame size (16 MiB).
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameKind {
    Json = b'J',
    Viewport = b'V',
}

/// A framed wire message.
#[derive(Clone, Debug)]
pub enum Frame {
    Json(Vec<u8>),
    Viewport(ViewportFrame),
}

pub fn write_json<T: Serialize>(w: &mut impl Write, value: &T) -> io::Result<()> {
    let payload = serde_json::to_vec(value).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_raw_frame(w, FrameKind::Json, &payload)
}

pub fn write_viewport(w: &mut impl Write, frame: &ViewportFrame) -> io::Result<()> {
    let payload = encode_viewport(frame);
    write_raw_frame(w, FrameKind::Viewport, &payload)
}

pub fn write_raw_frame(w: &mut impl Write, kind: FrameKind, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_FRAME_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame exceeds MAX_FRAME_LEN"));
    }
    let mut header = [0u8; 5];
    header[..4].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    header[4] = kind as u8;
    w.write_all(&header)?;
    w.write_all(payload)?;
    w.flush()
}

pub fn read_frame(r: &mut impl Read) -> io::Result<Frame> {
    let mut header = [0u8; 5];
    r.read_exact(&mut header)?;
    let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
    if len > MAX_FRAME_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "incoming frame exceeds MAX_FRAME_LEN"));
    }
    let kind = header[4];
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    match kind {
        b'J' => Ok(Frame::Json(payload)),
        b'V' => Ok(Frame::Viewport(decode_viewport(&payload)?)),
        other => Err(io::Error::new(io::ErrorKind::InvalidData, format!("unknown frame kind: {other}"))),
    }
}

pub fn read_json<T: for<'de> Deserialize<'de>>(r: &mut impl Read) -> io::Result<T> {
    match read_frame(r)? {
        Frame::Json(bytes) => serde_json::from_slice(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
        Frame::Viewport(_) => Err(io::Error::new(io::ErrorKind::InvalidData, "expected JSON frame, got Viewport")),
    }
}

/// Identifies the role of a client connecting to the daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    Gui,
    Cli,
    Mcp,
}

/// Plain RGB terminal palette (zero GPUI dependency) for answering OSC 4/10/11/12 queries inside the daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaletteRgb {
    pub foreground: [u8; 3],
    pub background: [u8; 3],
    pub cursor: [u8; 3],
    pub bright_foreground: [u8; 3],
    pub dim_foreground: [u8; 3],
    pub ansi: [[u8; 3]; 16],
    pub dim: [[u8; 3]; 8],
}

impl Default for PaletteRgb {
    fn default() -> Self {
        Self {
            foreground: [0xe4, 0xe4, 0xe8],
            background: [0x14, 0x14, 0x18],
            cursor: [0x4c, 0xc2, 0xff],
            bright_foreground: [0xff, 0xff, 0xff],
            dim_foreground: [0x9a, 0x9a, 0xa6],
            ansi: [
                [0x1e, 0x1e, 0x24],
                [0xe0, 0x52, 0x63],
                [0x4e, 0xc9, 0x70],
                [0xe5, 0xc0, 0x7b],
                [0x4c, 0xc2, 0xff],
                [0xc6, 0x78, 0xdd],
                [0x56, 0xb6, 0xc2],
                [0xdc, 0xdf, 0xe4],
                [0x5c, 0x63, 0x70],
                [0xf0, 0x71, 0x78],
                [0x73, 0xd9, 0x91],
                [0xf2, 0xd0, 0x8b],
                [0x7c, 0xd4, 0xff],
                [0xd8, 0x96, 0xeb],
                [0x76, 0xd0, 0xdc],
                [0xff, 0xff, 0xff],
            ],
            dim: [
                [0x14, 0x14, 0x18],
                [0x9e, 0x39, 0x45],
                [0x36, 0x8c, 0x4e],
                [0xa0, 0x86, 0x56],
                [0x35, 0x87, 0xb2],
                [0x8a, 0x54, 0x9a],
                [0x3c, 0x7f, 0x87],
                [0x9a, 0x9c, 0x9f],
            ],
        }
    }
}

/// Normalized OSC 7501 status state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusKind {
    Idle,
    Working,
    Waiting,
    Done,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusInfo {
    pub state: StatusKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg: Option<String>,
}

/// Spatial placement of a terminal inside an attached Tyrus GUI window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalPlacement {
    pub id: u32,
    /// Human-readable pane position (e.g. "main", "left", "right", "top", "bottom", "right-bottom").
    pub pane: String,
    /// True when this terminal is the currently visible tab in its split pane.
    pub visible: bool,
    /// True when this terminal is the currently focused terminal in the window.
    pub focused: bool,
}

/// Summary of one managed terminal in the daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInfo {
    /// Stable monotonic numeric ID (`1`, `2`, `3`, ...).
    pub id: u32,
    /// Optional human-assigned unique name (`backend`, `reviewer`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Dynamic OSC title or shell name.
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub shell_id: String,
    pub shell_name: String,
    pub cols: u16,
    pub rows: u16,
    pub status: StatusInfo,
    /// Monotonic sequence bumped on every output batch (for `read --since`).
    pub output_seq: u64,
    /// True if a process/agent appears active (working/waiting status, alt-screen, or recent output).
    pub busy: bool,
    /// `Some(exit_code)` when the process has exited (`Some(None)` if code unknown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exited: Option<Option<i32>>,
    /// True when this terminal matches the caller's `TYRUS_ID`.
    #[serde(default)]
    pub is_self: bool,
    /// Pane position inside the attached GUI window (e.g. `"left"`, `"right"`, `"top"`, `"bottom"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<String>,
    /// True when this terminal is currently visible as the active tab of its split pane.
    #[serde(default)]
    pub visible: bool,
    /// True when this terminal is currently focused in the Tyrus window.
    #[serde(default)]
    pub focused: bool,
}

/// Where a newly opened terminal should appear in attached GUIs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitHint {
    Tab,
    Right,
    Down,
    Left,
    Up,
}

/// Conditions supported by `wait` / `wait_terminal`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitCondition {
    Done,
    Waiting,
    Error,
    Idle,
    Prompt,
    Exit,
}

impl WaitCondition {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "done" => Ok(Self::Done),
            "waiting" | "blocked" => Ok(Self::Waiting),
            "error" => Ok(Self::Error),
            "idle" => Ok(Self::Idle),
            "prompt" => Ok(Self::Prompt),
            "exit" | "exited" => Ok(Self::Exit),
            other => Err(format!("unknown wait condition: '{other}' (expected done, waiting, error, idle, prompt, exit)")),
        }
    }
}

/// Output returned by `read` / `read_output`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadResult {
    pub id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub text: String,
    pub output_seq: u64,
    pub total_lines: usize,
    pub truncated: bool,
}

/// Result returned by `wait` / `wait_terminal`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitResult {
    pub id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// What triggered wakeup: `"done"`, `"waiting"`, `"error"`, `"idle"`, `"prompt"`, `"exit"`, `"match"`, or `"timeout"`.
    pub trigger: String,
    pub timed_out: bool,
    pub status: StatusInfo,
    pub output_seq: u64,
    pub tail: String,
}

/// Client -> Daemon request.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Hello {
        client: ClientKind,
        #[serde(default)]
        token: Option<String>,
        #[serde(default = "default_proto_ver")]
        protocol_version: u32,
    },
    Ping,
    ListTerminals {
        #[serde(default)]
        caller_id: Option<u32>,
    },
    WhoAmI {
        caller_id: u32,
    },
    OpenTerminal {
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        shell: Option<String>,
        #[serde(default)]
        command: Option<Vec<String>>,
        #[serde(default)]
        split: Option<SplitHint>,
        #[serde(default)]
        cols: Option<u16>,
        #[serde(default)]
        rows: Option<u16>,
        #[serde(default)]
        cell_px: Option<(u16, u16)>,
        #[serde(default)]
        scrollback: Option<usize>,
        #[serde(default)]
        env: Vec<(String, String)>,
        #[serde(default)]
        origin_id: Option<u32>,
        #[serde(default)]
        focus: bool,
        #[serde(default)]
        theme: Option<PaletteRgb>,
        /// If true, the terminal is managed by the daemon but hidden from `open` GUI auto-attach
        /// (used when the GUI itself creates the terminal and attaches immediately).
        #[serde(default)]
        from_gui: bool,
    },
    RenameTerminal {
        target: Target,
        /// `Some(name)` sets the name, `None` clears it.
        name: Option<String>,
        #[serde(default)]
        caller_id: Option<u32>,
    },
    SendInput {
        target: Target,
        #[serde(default)]
        caller_id: Option<u32>,
        #[serde(default)]
        text: Option<String>,
        /// Raw bytes as hex or plain array (used when sending exact control sequences).
        #[serde(default)]
        raw_bytes: Option<Vec<u8>>,
        #[serde(default)]
        enter: bool,
        /// Wrap text in bracketed paste markers if the target terminal enabled BRACKETED_PASTE.
        #[serde(default)]
        paste: bool,
    },
    ReadOutput {
        target: Target,
        #[serde(default)]
        caller_id: Option<u32>,
        /// Maximum number of lines to return from the bottom (default 200).
        #[serde(default)]
        lines: Option<usize>,
        /// Only return output produced since this `output_seq` (delta read).
        #[serde(default)]
        since_seq: Option<u64>,
        #[serde(default)]
        include_ansi: bool,
        #[serde(default)]
        visible_only: bool,
    },
    WaitTerminal {
        target: Target,
        #[serde(default)]
        caller_id: Option<u32>,
        #[serde(default)]
        until: Vec<WaitCondition>,
        #[serde(default)]
        pattern: Option<String>,
        #[serde(default = "default_wait_timeout")]
        timeout_ms: u64,
        #[serde(default)]
        since_seq: Option<u64>,
        #[serde(default = "default_tail_lines")]
        tail_lines: usize,
    },
    FocusTerminal {
        target: Target,
        #[serde(default)]
        caller_id: Option<u32>,
    },
    CloseTerminal {
        target: Target,
        #[serde(default)]
        caller_id: Option<u32>,
    },
    /// Converts this connection into a live NDJSON-style stream of [`WorkspaceEvent`] frames.
    WatchEvents {
        #[serde(default)]
        caller_id: Option<u32>,
    },
    GetLayout,
    SetLayout {
        layout_toml: String,
        #[serde(default)]
        placements: Vec<TerminalPlacement>,
    },
    /// Tells attached GUIs to detach (close windows while daemon keeps terminals running).
    DetachAll,
    /// Cleanly closes all terminals and stops the daemon.
    Shutdown,

    // ---- GUI attach / live rendering requests -----------------------------------------------------------------------
    /// Converts this connection into a live streaming attachment for terminal `id`:
    /// server pushes binary `ViewportFrame`s and JSON `TerminalEventMsg`s, while client may
    /// send `WriteBytes`, `ResizeTerminal`, `ScrollTerminal`, `SetFocus`, `SetTheme`, `SetOptions`,
    /// `ClearTerminal`, `RestartTerminal`, `GetViewport`, `SearchTerminal`, `GetTextRange`, `GetLineAround`.
    AttachTerminal {
        id: u32,
        cols: u16,
        rows: u16,
        cell_px: (u16, u16),
        #[serde(default)]
        theme: Option<PaletteRgb>,
    },
    DetachTerminal {
        id: u32,
    },
    WriteBytes {
        id: u32,
        bytes: Vec<u8>,
    },
    ResizeTerminal {
        id: u32,
        cols: u16,
        rows: u16,
        cell_px: (u16, u16),
    },
    ScrollTerminal {
        id: u32,
        display_offset: usize,
    },
    SetFocus {
        id: u32,
        focused: bool,
    },
    SetTheme {
        id: u32,
        theme: PaletteRgb,
    },
    SetOptions {
        id: u32,
        scrollback: usize,
        cursor_shape: u8,
        cursor_blinking: bool,
    },
    ClearTerminal {
        id: u32,
    },
    RestartTerminal {
        id: u32,
    },
    GetViewport {
        id: u32,
        display_offset: usize,
        rows: usize,
    },
    SearchTerminal {
        id: u32,
        request_id: u64,
        query: String,
        from_line: i32,
        from_col: u16,
        forward: bool,
        visible_top: Option<i32>,
        visible_rows: Option<usize>,
    },
    GetTextRange {
        id: u32,
        request_id: u64,
        start_line: i32,
        start_col: u16,
        end_line: i32,
        end_col: u16,
        block: bool,
    },
    GetLineAround {
        id: u32,
        request_id: u64,
        line: i32,
        col: u16,
    },
}

fn default_proto_ver() -> u32 {
    PROTOCOL_VERSION
}
fn default_wait_timeout() -> u64 {
    60_000
}
fn default_tail_lines() -> usize {
    40
}

/// Daemon -> Client response (or pushed event on subscribed/attached connections).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "res", rename_all = "snake_case")]
pub enum Response {
    Hello {
        session: String,
        version: String,
        protocol_version: u32,
    },
    Pong,
    Ok,
    Error {
        message: String,
    },
    Terminals {
        terminals: Vec<TerminalInfo>,
    },
    Terminal {
        terminal: TerminalInfo,
    },
    Read(ReadResult),
    Wait(WaitResult),
    Layout {
        layout_toml: Option<String>,
    },
    /// Pushed on a `WatchEvents` connection.
    Event(WorkspaceEvent),
    /// Pushed on an `AttachTerminal` connection for non-grid terminal events.
    TermEvent(TerminalEventMsg),
    /// Reply to `SearchTerminal` on an attached connection.
    SearchResult {
        request_id: u64,
        current: Option<SearchMatch>,
        visible: Vec<SearchMatch>,
    },
    /// Reply to `GetTextRange` on an attached connection.
    TextRange {
        request_id: u64,
        text: String,
    },
    /// Reply to `GetLineAround` on an attached connection.
    LineAroundResult {
        request_id: u64,
        result: Option<LineAround>,
    },
}

/// Live events pushed on an attached terminal stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TerminalEventMsg {
    TitleChanged { title: String },
    Renamed { name: Option<String> },
    CwdChanged { cwd: String },
    StatusChanged { status: StatusInfo },
    Bell,
    Notify { title: String, body: String },
    ClipboardStore { text: String },
    Exited { code: Option<i32> },
    Restarted,
}

/// Workspace-wide events broadcast to `WatchEvents` subscribers (CLI `watch`, MCP, and attached GUIs).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WorkspaceEvent {
    Opened {
        terminal: TerminalInfo,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        split: Option<SplitHint>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin_id: Option<u32>,
        #[serde(default)]
        focus: bool,
        #[serde(default)]
        from_gui: bool,
    },
    Closed {
        id: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Renamed {
        id: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Focused {
        id: u32,
    },
    StatusChanged {
        id: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        status: StatusInfo,
    },
    CwdChanged {
        id: u32,
        cwd: String,
    },
    TitleChanged {
        id: u32,
        title: String,
    },
    Notify {
        id: u32,
        title: String,
        body: String,
    },
    Exited {
        id: u32,
        code: Option<i32>,
    },
    DetachRequested,
    ShutdownRequested,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn json_frame_round_trip() {
        let req = Request::SendInput {
            target: Target::Name("reviewer".into()),
            caller_id: Some(1),
            text: Some("hello".into()),
            raw_bytes: None,
            enter: true,
            paste: true,
        };
        let mut buf = Vec::new();
        write_json(&mut buf, &req).unwrap();
        let back: Request = read_json(&mut Cursor::new(&buf)).unwrap();
        match back {
            Request::SendInput { target, caller_id, text, enter, paste, .. } => {
                assert_eq!(target, Target::Name("reviewer".into()));
                assert_eq!(caller_id, Some(1));
                assert_eq!(text.as_deref(), Some("hello"));
                assert!(enter && paste);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
}
