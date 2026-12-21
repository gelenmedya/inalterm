//! Remote daemon attachment client and lightweight viewport-only grid cache (zero double emulation:
//! no VT parser and no scrollback buffer in the GUI process).

use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};

use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::color::{Colors, COUNT as COLOR_COUNT};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use tyrus_proto::protocol::{self, ClientKind, Frame, PaletteRgb, Request, Response, TerminalEventMsg, TerminalInfo};
use tyrus_proto::transport::{IpcStream, connect_session};
use tyrus_proto::viewport::{CellColor, CompactCell, CursorInfo, LineAround, SearchMatch, ViewportFrame};

/// Events pushed from `tyrus-daemon` for one attached terminal.
#[allow(dead_code)]
pub enum RemoteEvent {
    Viewport(ViewportFrame),
    TermEvent(TerminalEventMsg),
    SearchResult {
        request_id: u64,
        current: Option<SearchMatch>,
        visible: Vec<SearchMatch>,
    },
    TextRange {
        request_id: u64,
        text: String,
    },
    LineAround {
        request_id: u64,
        result: Option<LineAround>,
    },
    Disconnected,
}

/// Lightweight viewport-only cell cache (holds ONLY the currently visible `cols x rows` cells).
pub struct RemoteGrid {
    pub cols: usize,
    pub rows: usize,
    pub history_size: usize,
    pub display_offset: usize,
    pub mode: TermMode,
    pub win32_input: bool,
    pub cursor: CursorInfo,
    pub overrides: Colors,
    pub seq: u64,
    /// Row-major visible cells (`rows` vectors, each padded/trimmed up to `cols`).
    pub lines: Vec<Vec<CompactCell>>,
}

impl RemoteGrid {
    pub fn new(cols: usize, rows: usize) -> Self {
        Self {
            cols,
            rows,
            history_size: 0,
            display_offset: 0,
            mode: TermMode::SHOW_CURSOR,
            win32_input: false,
            cursor: CursorInfo { line: 0, col: 0, shape: 0, blinking: true, visible: true },
            overrides: Colors::default(),
            seq: 0,
            lines: vec![Vec::new(); rows],
        }
    }

    pub fn apply(&mut self, frame: ViewportFrame) {
        self.cols = frame.cols as usize;
        self.rows = frame.rows as usize;
        self.history_size = frame.history_size;
        self.display_offset = frame.display_offset;
        self.mode = TermMode::from_bits_truncate(frame.mode_bits);
        self.win32_input = frame.win32_input;
        self.cursor = frame.cursor;
        self.seq = frame.seq;

        self.overrides = Colors::default();
        for (idx, rgb) in frame.palette_overrides {
            if (idx as usize) < COLOR_COUNT {
                self.overrides[idx as usize] = Some(Rgb { r: rgb[0], g: rgb[1], b: rgb[2] });
            }
        }

        if frame.full || self.lines.len() != self.rows {
            self.lines = vec![Vec::new(); self.rows];
        }
        for upd in frame.updates {
            let r = upd.row as usize;
            if r < self.lines.len() {
                self.lines[r] = upd.cells;
            }
        }
    }

    pub fn cell(&self, row: usize, col: usize) -> Option<&CompactCell> {
        self.lines.get(row).and_then(|line| line.get(col))
    }
}

/// Converts a wire [`CellColor`] back to `alacritty_terminal::vte::ansi::Color`.
pub fn to_ansi_color(c: CellColor) -> Color {
    match c {
        CellColor::Named(n) => Color::Named(named_from_u16(n)),
        CellColor::Indexed(i) => Color::Indexed(i),
        CellColor::Rgb(r, g, b) => Color::Spec(Rgb { r, g, b }),
    }
}

fn named_from_u16(n: u16) -> NamedColor {
    match n {
        0 => NamedColor::Black,
        1 => NamedColor::Red,
        2 => NamedColor::Green,
        3 => NamedColor::Yellow,
        4 => NamedColor::Blue,
        5 => NamedColor::Magenta,
        6 => NamedColor::Cyan,
        7 => NamedColor::White,
        8 => NamedColor::BrightBlack,
        9 => NamedColor::BrightRed,
        10 => NamedColor::BrightGreen,
        11 => NamedColor::BrightYellow,
        12 => NamedColor::BrightBlue,
        13 => NamedColor::BrightMagenta,
        14 => NamedColor::BrightCyan,
        15 => NamedColor::BrightWhite,
        256 => NamedColor::Foreground,
        257 => NamedColor::Background,
        258 => NamedColor::Cursor,
        259 => NamedColor::DimBlack,
        260 => NamedColor::DimRed,
        261 => NamedColor::DimGreen,
        262 => NamedColor::DimYellow,
        263 => NamedColor::DimBlue,
        264 => NamedColor::DimMagenta,
        265 => NamedColor::DimCyan,
        266 => NamedColor::DimWhite,
        267 => NamedColor::BrightForeground,
        268 => NamedColor::DimForeground,
        _ => NamedColor::Foreground,
    }
}

/// Client handle to one terminal living in `tyrus-daemon`.
/// Dropping this handle sends `DetachTerminal` (leaving the terminal alive inside the daemon).
pub struct RemoteClient {
    pub id: u32,
    tx: Sender<Request>,
}

impl RemoteClient {
    /// Opens a brand-new terminal inside `tyrus-daemon` and immediately attaches to it.
    #[allow(clippy::too_many_arguments)]
    pub fn open_and_attach(
        session: &str,
        name: Option<String>,
        shell_id: Option<String>,
        cwd: Option<PathBuf>,
        command: Option<Vec<String>>,
        cols: u16,
        rows: u16,
        cell_px: (u16, u16),
        scrollback: usize,
        env: Vec<(String, String)>,
        theme: Option<PaletteRgb>,
    ) -> io::Result<(Self, TerminalInfo, UnboundedReceiver<RemoteEvent>)> {
        let mut ctrl = connect_session(session, ClientKind::Gui)?;
        let req = Request::OpenTerminal {
            name,
            cwd: cwd.map(|p| p.to_string_lossy().into_owned()),
            shell: shell_id,
            command,
            split: None,
            cols: Some(cols),
            rows: Some(rows),
            cell_px: Some(cell_px),
            scrollback: Some(scrollback),
            env,
            origin_id: None,
            focus: false,
            theme,
            from_gui: true,
        };
        let info = match tyrus_proto::transport::round_trip(&mut ctrl, &req)? {
            Response::Terminal { terminal } => terminal,
            Response::Error { message } => return Err(io::Error::other(message)),
            other => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unexpected open reply: {other:?}"))),
        };
        let id = info.id;
        // Reuse the same authenticated connection to attach!
        Self::attach_on_stream(ctrl, id, cols, rows, cell_px, theme)
    }

    /// Attaches to an already-running terminal `id` inside `tyrus-daemon`.
    pub fn attach(
        session: &str,
        id: u32,
        cols: u16,
        rows: u16,
        cell_px: (u16, u16),
        theme: Option<PaletteRgb>,
    ) -> io::Result<(Self, TerminalInfo, UnboundedReceiver<RemoteEvent>)> {
        let stream = connect_session(session, ClientKind::Gui)?;
        Self::attach_on_stream(stream, id, cols, rows, cell_px, theme)
    }

    fn attach_on_stream(
        mut stream: IpcStream,
        id: u32,
        cols: u16,
        rows: u16,
        cell_px: (u16, u16),
        theme: Option<PaletteRgb>,
    ) -> io::Result<(Self, TerminalInfo, UnboundedReceiver<RemoteEvent>)> {
        protocol::write_json(&mut stream, &Request::AttachTerminal { id, cols, rows, cell_px, theme })?;
        let info = match protocol::read_json::<Response>(&mut stream)? {
            Response::Terminal { terminal } => terminal,
            Response::Error { message } => return Err(io::Error::other(message)),
            other => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unexpected attach reply: {other:?}"))),
        };

        let mut writer_stream = stream.try_clone()?;
        let (write_tx, write_rx) = mpsc::channel::<Request>();
        let (ev_tx, ev_rx) = unbounded::<RemoteEvent>();

        std::thread::Builder::new()
            .name(format!("tyrus-gui-vwrite-{id}"))
            .spawn(move || {
                for req in write_rx {
                    if protocol::write_json(&mut writer_stream, &req).is_err() {
                        break;
                    }
                }
            })?;

        std::thread::Builder::new()
            .name(format!("tyrus-gui-vread-{id}"))
            .spawn(move || {
                loop {
                    match protocol::read_frame(&mut stream) {
                        Ok(Frame::Viewport(vf)) => {
                            if ev_tx.unbounded_send(RemoteEvent::Viewport(vf)).is_err() {
                                break;
                            }
                        }
                        Ok(Frame::Json(bytes)) => {
                            if let Ok(resp) = serde_json::from_slice::<Response>(&bytes) {
                                let ev = match resp {
                                    Response::TermEvent(e) => Some(RemoteEvent::TermEvent(e)),
                                    Response::SearchResult { request_id, current, visible } => {
                                        Some(RemoteEvent::SearchResult { request_id, current, visible })
                                    }
                                    Response::TextRange { request_id, text } => {
                                        Some(RemoteEvent::TextRange { request_id, text })
                                    }
                                    Response::LineAroundResult { request_id, result } => {
                                        Some(RemoteEvent::LineAround { request_id, result })
                                    }
                                    _ => None,
                                };
                                if let Some(ev) = ev
                                    && ev_tx.unbounded_send(ev).is_err()
                                {
                                    break;
                                }
                            }
                        }
                        Err(_) => {
                            let _ = ev_tx.unbounded_send(RemoteEvent::Disconnected);
                            break;
                        }
                    }
                }
            })?;

        Ok((Self { id, tx: write_tx }, info, ev_rx))
    }

    pub fn write_bytes(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            let _ = self.tx.send(Request::WriteBytes { id: self.id, bytes });
        }
    }

    pub fn resize(&self, cols: u16, rows: u16, cell_px: (u16, u16)) {
        let _ = self.tx.send(Request::ResizeTerminal { id: self.id, cols, rows, cell_px });
    }

    pub fn scroll(&self, display_offset: usize) {
        let _ = self.tx.send(Request::ScrollTerminal { id: self.id, display_offset });
    }

    pub fn set_focus(&self, focused: bool) {
        let _ = self.tx.send(Request::SetFocus { id: self.id, focused });
    }

    pub fn set_theme(&self, theme: PaletteRgb) {
        let _ = self.tx.send(Request::SetTheme { id: self.id, theme });
    }

    pub fn set_options(&self, scrollback: usize, cursor_shape: u8, cursor_blinking: bool) {
        let _ = self.tx.send(Request::SetOptions { id: self.id, scrollback, cursor_shape, cursor_blinking });
    }

    pub fn clear(&self) {
        let _ = self.tx.send(Request::ClearTerminal { id: self.id });
    }

    pub fn restart(&self) {
        let _ = self.tx.send(Request::RestartTerminal { id: self.id });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn search(
        &self,
        request_id: u64,
        query: String,
        from_line: i32,
        from_col: u16,
        forward: bool,
        visible_top: Option<i32>,
        visible_rows: Option<usize>,
    ) {
        let _ = self.tx.send(Request::SearchTerminal {
            id: self.id,
            request_id,
            query,
            from_line,
            from_col,
            forward,
            visible_top,
            visible_rows,
        });
    }

    pub fn get_text_range(
        &self,
        request_id: u64,
        start_line: i32,
        start_col: u16,
        end_line: i32,
        end_col: u16,
        block: bool,
    ) {
        let _ = self.tx.send(Request::GetTextRange {
            id: self.id,
            request_id,
            start_line,
            start_col,
            end_line,
            end_col,
            block,
        });
    }

    #[allow(dead_code)]
    pub fn get_line_around(&self, request_id: u64, line: i32, col: u16) {
        let _ = self.tx.send(Request::GetLineAround { id: self.id, request_id, line, col });
    }

    pub fn detach(&self) {
        let _ = self.tx.send(Request::DetachTerminal { id: self.id });
    }
}

impl Drop for RemoteClient {
    fn drop(&mut self) {
        self.detach();
    }
}
