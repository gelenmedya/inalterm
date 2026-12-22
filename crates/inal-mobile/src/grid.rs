//! A terminal the phone views: alacritty's grid and parser (the same as the PC's), fed by the computer's replay and
//! output, and the keys the phone sends, encoded by inal-vt exactly as the PC encodes them.
//!
//! The phone never answers the program's queries (colours, sizes, device attributes): the computer's own window
//! answers them already, and a second answer would arrive at the program as typed text.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use inal_remote::client::{ClientTerminal, TermSender};
use inal_remote::proto::TermMsg;
use inal_vt::keys::{KeyEvent, KeyInput, Modifiers};
use inal_vt::osc::{Found, OscScanner};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

/// Lines of history kept on the phone.
const SCROLLBACK: usize = 5000;

/// A grid's size in cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct GridSize {
    pub cols: u16,
    pub rows: u16,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }

    fn screen_lines(&self) -> usize {
        self.rows as usize
    }

    fn columns(&self) -> usize {
        self.cols as usize
    }
}

/// Hears what happens in a viewed terminal. Called on the core's threads: hop to the main thread to touch the UI.
#[uniffi::export(with_foreign)]
pub trait TerminalListener: Send + Sync {
    /// Something on screen changed: draw again (one call per batch; the next comes after `Terminal::take_dirty`).
    fn on_update(&self);
    /// The terminal's size changed from elsewhere (the computer took it back): it is now `cols` × `rows`.
    fn on_size(&self, cols: u16, rows: u16);
    /// The program set the window title.
    fn on_title(&self, title: String);
    /// The terminal ended (the shell exited with `code`, or the computer stopped sending).
    fn on_exit(&self, code: Option<u32>);
}

/// What the grid's events need.
struct Shared {
    listener: Arc<dyn TerminalListener>,
    /// A redraw was asked for and not yet taken.
    dirty: AtomicBool,
    /// The program asked for win32-input-mode (ConPTY on a Windows computer).
    win32: AtomicBool,
}

impl Shared {
    fn wake(&self) {
        if !self.dirty.swap(true, Ordering::AcqRel) {
            self.listener.on_update();
        }
    }
}

#[derive(Clone)]
pub(crate) struct Events(Arc<Shared>);

impl EventListener for Events {
    fn send_event(&self, event: Event) {
        match event {
            Event::Wakeup => self.0.wake(),
            Event::Title(t) => self.0.listener.on_title(t),
            Event::ResetTitle => self.0.listener.on_title(String::new()),
            // queries are the computer's to answer (see the module's note); bells and the clipboard are not ours
            _ => {}
        }
    }
}

/// A terminal the phone views.
#[derive(uniffi::Object)]
pub struct Terminal {
    pub(crate) term: Arc<FairMutex<Term<Events>>>,
    shared: Arc<Shared>,
    sender: TermSender,
    size: Mutex<GridSize>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl Terminal {
    pub(crate) fn start(ct: ClientTerminal, size: GridSize, listener: Arc<dyn TerminalListener>, rt: &Handle) -> Arc<Terminal> {
        let shared = Arc::new(Shared { listener, dirty: AtomicBool::new(false), win32: AtomicBool::new(false) });
        let config = Config { scrolling_history: SCROLLBACK, kitty_keyboard: true, ..Config::default() };
        let term = Arc::new(FairMutex::new(Term::new(config, &size, Events(shared.clone()))));
        let parser = Arc::new(Mutex::new(Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()));
        let t = Arc::new(Terminal { term, shared, sender: ct.sender(), size: Mutex::new(size), tasks: Mutex::new(Vec::new()) });
        // the server does not apply Open's size yet, so the phone asks for it once more
        t.sender.resize(size.cols, size.rows);
        let reader = rt.spawn(read(t.clone(), ct, parser.clone()));
        let ticker = rt.spawn(end_stale_updates(t.clone(), parser));
        t.tasks.lock().unwrap().extend([reader, ticker]);
        t
    }

    fn feed(&self, parser: &Mutex<Processor>, scanner: &mut OscScanner, bytes: &[u8]) {
        scanner.feed(bytes, |f| {
            if let Found::Win32Input(on) = f {
                self.shared.win32.store(on, Ordering::Relaxed);
            }
        });
        let mut p = parser.lock().unwrap();
        let mut term = self.term.lock();
        p.advance(&mut *term, bytes);
        drop(term);
        if p.sync_bytes_count() == 0 {
            self.shared.wake();
        }
    }

    fn send(&self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        // typing brings the view back to the bottom, as on the PC
        self.term.lock().scroll_display(Scroll::Bottom);
        self.sender.input(bytes);
    }

    /// The text in view (scrolled back or not), one string a line (trailing blanks kept). For tests and diagnostics.
    pub fn screen_text(&self) -> Vec<String> {
        let term = self.term.lock();
        let grid = term.grid();
        let top = -(grid.display_offset() as i32);
        (0..grid.screen_lines() as i32)
            .map(|l| (0..grid.columns()).map(|c| grid[Point::new(Line(top + l), Column(c))].c).collect())
            .collect()
    }

    /// The terminal's modes now (for tests).
    pub fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }
}

/// Reads the computer's stream into the grid until it ends: the replay first, then output, size reports and the exit.
async fn read(t: Arc<Terminal>, mut ct: ClientTerminal, parser: Arc<Mutex<Processor>>) {
    let mut scanner = OscScanner::new();
    let replay = ct.replay().to_vec();
    if !replay.is_empty() {
        t.feed(&parser, &mut scanner, &replay);
    }
    loop {
        match ct.next().await {
            Some(TermMsg::Output(bytes)) => t.feed(&parser, &mut scanner, &bytes),
            Some(TermMsg::Size { cols, rows }) => {
                let size = GridSize { cols: cols.max(1), rows: rows.max(1) };
                let changed = {
                    let mut ours = t.size.lock().unwrap();
                    let changed = *ours != size;
                    *ours = size;
                    changed
                };
                if changed {
                    t.term.lock().resize(size);
                    t.shared.listener.on_size(size.cols, size.rows);
                    t.shared.wake();
                }
            }
            Some(TermMsg::Exit(code)) => {
                t.shared.listener.on_exit(code);
                return;
            }
            Some(_) => {}
            None => {
                t.shared.listener.on_exit(None);
                return;
            }
        }
    }
}

/// Shows a synchronized update the program never ended (as the PC does after its timeout).
async fn end_stale_updates(t: Arc<Terminal>, parser: Arc<Mutex<Processor>>) {
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut p = parser.lock().unwrap();
        if p.sync_bytes_count() == 0 {
            continue;
        }
        let due = p.sync_timeout().sync_timeout().is_some_and(|at| at <= std::time::Instant::now());
        if due {
            let mut term = t.term.lock();
            p.stop_sync(&mut *term);
            drop(term);
            t.shared.wake();
        }
    }
}

#[uniffi::export]
impl Terminal {
    /// A key that is not plain text (Enter, Esc, Tab, arrows, a Ctrl or Alt chord…), named as GPUI names keys
    /// (`"enter"`, `"escape"`, `"tab"`, `"backspace"`, `"up"`, `"f5"`, `"a"`…); `text` is what it types, if anything.
    pub fn key(&self, key: String, ctrl: bool, alt: bool, shift: bool, text: Option<String>) {
        let input = KeyInput { modifiers: Modifiers { control: ctrl, alt, shift, platform: false, function: false }, key, text };
        let mode = self.mode();
        let win32 = self.shared.win32.load(Ordering::Relaxed);
        let bytes = inal_vt::keys::encode_event(&input, mode, win32, KeyEvent::Press)
            .or_else(|| input.text.as_ref().map(|t| t.as_bytes().to_vec()))
            .unwrap_or_default();
        self.send(bytes);
    }

    /// Text the keyboard committed (letters, a dictated phrase, a composed CJK word). A line break is Enter.
    pub fn text(&self, text: String) {
        if text.is_empty() {
            return;
        }
        let mut rest = text.as_str();
        while let Some(i) = rest.find(['\n', '\r']) {
            self.send(rest.as_bytes()[..i].to_vec());
            self.key("enter".into(), false, false, false, None);
            let skip = if rest[i..].starts_with("\r\n") { 2 } else { 1 };
            rest = &rest[i + skip..];
        }
        self.send(rest.as_bytes().to_vec());
    }

    /// Pasted text (bracketed when the program asked for it).
    pub fn paste(&self, text: String) {
        let bytes = inal_vt::keys::paste_bytes(&text, self.mode());
        self.send(bytes);
    }

    /// The phone's view now fits `cols` × `rows`: the grid takes that size and the computer is told.
    pub fn resize(&self, cols: u16, rows: u16) {
        let size = GridSize { cols: cols.max(1), rows: rows.max(1) };
        {
            let mut ours = self.size.lock().unwrap();
            if *ours == size {
                return;
            }
            *ours = size;
        }
        self.term.lock().resize(size);
        self.sender.resize(size.cols, size.rows);
        self.shared.wake();
    }

    /// The grid's size now.
    pub fn size(&self) -> GridSize {
        *self.size.lock().unwrap()
    }

    /// A swipe of `lines` (positive: back into history). A program that takes the mouse gets wheel events; a
    /// full-screen program with alternate scroll gets arrow keys; otherwise the view scrolls through the history.
    pub fn scroll(&self, lines: i32) {
        if lines == 0 {
            return;
        }
        let mode = self.mode();
        let n = lines.unsigned_abs().min(200);
        if mode.intersects(TermMode::MOUSE_MODE) {
            let button = if lines > 0 { 64 } else { 65 };
            let one = if mode.contains(TermMode::SGR_MOUSE) {
                format!("\x1b[<{button};1;1M").into_bytes()
            } else {
                vec![0x1b, b'[', b'M', 32 + button as u8, 33, 33]
            };
            self.sender.input(one.repeat(n as usize));
        } else if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
            let app = mode.contains(TermMode::APP_CURSOR);
            let arrow: &[u8] = match (lines > 0, app) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            self.sender.input(arrow.repeat(n as usize));
        } else {
            self.term.lock().scroll_display(Scroll::Delta(lines));
            self.shared.wake();
        }
    }

    /// Takes the redraw request: the next change calls `on_update` again.
    pub fn take_dirty(&self) -> bool {
        self.shared.dirty.swap(false, Ordering::AcqRel)
    }

    /// Stops viewing (the computer's terminal goes on).
    pub fn close(&self) {
        for t in self.tasks.lock().unwrap().drain(..) {
            t.abort();
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        for t in self.tasks.get_mut().unwrap().drain(..) {
            t.abort();
        }
    }
}
