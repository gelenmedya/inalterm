//! `tyrus-proto`: zero-GUI wire protocol, terminal naming/addressing, compact viewport frame encoding,
//! and cross-platform IPC transport (Unix domain sockets, Windows Named Pipes, authenticated loopback, and WSL bridge).

pub mod agents;
pub mod naming;
pub mod paths;
pub mod protocol;
pub mod transport;
pub mod viewport;
pub mod wsl;

pub use naming::{Target, valid_name};
pub use paths::{DaemonMeta, DEFAULT_SESSION};
pub use protocol::{
    ClientKind, Frame, FrameKind, PaletteRgb, PROTOCOL_VERSION, ReadResult, Request, Response, SplitHint, StatusInfo,
    StatusKind, TerminalEventMsg, TerminalInfo, TerminalPlacement, WaitCondition, WaitResult, WorkspaceEvent,
};
pub use transport::{IpcListener, IpcStream, connect_session};
pub use viewport::{CellColor, CompactCell, CursorInfo, LineAround, SearchMatch, ViewportFrame, ViewportRow};
