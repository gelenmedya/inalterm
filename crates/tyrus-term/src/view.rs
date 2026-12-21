//! `TerminalView`: one terminal. It owns the engine, turns keys, mouse and IME text into bytes for the shell, keeps the
//! motion state (cursor glide and blink, smooth scrolling, fades), and prepares each frame for `TerminalElement`.

use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use alacritty_terminal::event::Event;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Direction, Line, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::{Match, RegexSearch};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{ClearMode, CursorShape, CursorStyle as TermCursorStyle, Handler};
use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedReceiver;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tyrus_ui::motion::{Clock, Fade, Motion, Spring, springs};
use tyrus_ui::{Settings, Theme, t};

use crate::element::{CursorKind, CursorPaint, Frame, FrameCache, ShapedRun, TerminalElement};
use crate::engine::{Engine, EngineEvent, GridSize, Launch};
use crate::layout::{self, GridLayout};
use crate::links::{self, Candidate};
use crate::remote::{RemoteClient, RemoteEvent, RemoteGrid};
use crate::shells::{ShellProfile, launch_command, pick_shell};
use crate::{Activity, SpawnOptions, TerminalEvent, actions, keys, mouse};

/// Space between the view's edge and the grid.
pub(crate) const PAD_X: f32 = 12.0;
pub(crate) const PAD_Y: f32 = 8.0;
/// The cursor's glide: critically damped and quick (about 70 ms to settle), so it never overshoots a cell.
const CURSOR_SPRING: Spring = Spring::critical(55.0);
/// Smooth scrolling for wheel notches and keyboard paging.
const SCROLL_SPRING: Spring = Spring::critical(30.0);
/// Blink cycle: on, fade out, off, fade in.
const BLINK_ON: f32 = 0.55;
const BLINK_FADE: f32 = 0.16;
const BLINK_OFF: f32 = 0.28;
/// After this long without typing the cursor stops blinking (no frames for an idle window).
const BLINK_IDLE: Duration = Duration::from_secs(20);
/// Time between frames while the blink fades.
const BLINK_FADE_STEP: Duration = Duration::from_millis(33);
const SCROLLBAR_LINGER: Duration = Duration::from_millis(1100);
/// A new grid size is given to the PTY once it has held this long: a window drag or the sidebar's and splits' springs
/// would otherwise reflow the scrollback and resize ConPTY every frame. The old size is drawn meanwhile.
const RESIZE_SETTLE: Duration = Duration::from_millis(70);

/// Where the grid was drawn in the last frame, to map the mouse to cells.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Geometry {
    pub bounds: Bounds<Pixels>,
    /// Top left of row 0, scroll shift included.
    pub origin: Point<Pixels>,
    pub cell: Size<Pixels>,
    pub cols: usize,
    pub rows: usize,
    pub display_offset: usize,
    pub scrollbar: Option<Bounds<Pixels>>,
}

#[derive(Clone, Debug, PartialEq)]
enum LinkTarget {
    Url(String),
    Path(PathBuf),
}

#[derive(Clone, Debug)]
struct HoverLink {
    start: GridPoint,
    end: GridPoint,
    target: LinkTarget,
}

struct Drag {
    anchor: GridPoint,
    side: Side,
    ty: SelectionType,
    /// Whether the selection exists yet (it starts on the first move, so a click only clears).
    started: bool,
}

struct FindState {
    query: String,
    regex: Option<RegexSearch>,
    current: Option<Match>,
    /// The query matched nothing.
    missing: bool,
    generation: u64,
    /// Matches in the viewport, cached for (content generation, offset, query generation).
    visible: (u64, usize, u64, Vec<Match>),
}

pub struct TerminalView {
    pub(crate) focus_handle: FocusHandle,
    opts: SpawnOptions,
    shell: Option<ShellProfile>,
    title: SharedString,
    cwd: Option<PathBuf>,
    font_size: Option<f32>,

    engine: Option<Engine>,
    /// Daemon-hosted terminal attachment (zero double emulation: no local VT parser or scrollback).
    remote: Option<RemoteClient>,
    remote_grid: Option<RemoteGrid>,
    terminal_id: Option<u32>,
    custom_name: Option<String>,
    remote_selection: Option<(GridPoint, GridPoint)>,
    remote_find_current: Option<tyrus_proto::SearchMatch>,
    remote_find_visible: Vec<tyrus_proto::SearchMatch>,
    remote_req_seq: u64,
    remote_status: Option<tyrus_proto::StatusInfo>,
    last_output_at: Instant,
    spawn_error: Option<String>,
    pending_input: Vec<u8>,
    exited: Option<Option<i32>>,
    exit_reported: bool,
    _events: Option<Task<()>>,
    _spawn_fallback: Option<Task<()>>,

    pub(crate) geometry: Option<Geometry>,
    cell_px: (u16, u16),
    cache: Option<Rc<FrameCache>>,
    /// Bumped by everything that changes what the grid shows (output, theme, size, font).
    content_gen: u64,
    scratch: GridLayout,

    clock: Clock,
    last_frame: f64,
    scroll: Motion,
    last_offset: usize,
    wheel_rest: f32,
    cursor_x: Motion,
    cursor_y: Motion,
    cursor_cell: Option<(i32, usize)>,
    blink_epoch: Instant,
    selection_fade: Fade,
    bell: Fade,
    scrollbar: Fade,
    scrollbar_until: Option<Instant>,
    scrollbar_hover: bool,
    scrollbar_drag: Option<f32>,
    overlay: Motion,
    find_anim: Motion,
    wake_at: Option<Instant>,
    _wake: Option<Task<()>>,
    /// A size the grid should get once it holds (see `RESIZE_SETTLE`).
    pending_resize: Option<(GridSize, Instant)>,

    drag: Option<Drag>,
    autoscroll: f32,
    mouse_button: Option<mouse::Button>,
    last_report_cell: Option<(usize, usize)>,
    last_mouse: Option<Point<Pixels>>,
    ctrl_held: bool,
    hover: Option<HoverLink>,
    hover_cache: Option<(String, Option<LinkTarget>)>,

    marked_text: Option<String>,
    /// Keys whose press went to the program: only their releases are sent.
    keys_down: Vec<String>,
    /// OSC 7501 records.
    status: crate::status::Store,
    /// When a `done`/`error` status was first looked at (it fades from then).
    status_seen: Option<Instant>,
    /// A bell or notification not looked at yet.
    attention: Option<Instant>,
    find: Option<FindState>,
    find_gen: u64,

    _subs: Vec<Subscription>,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

static TURKISH: &[(&str, &str)] = &[
    ("Process exited", "İşlem sona erdi"),
    ("Process exited with code {code}", "İşlem {code} koduyla sona erdi"),
    ("Could not start {shell}", "{shell} başlatılamadı"),
    ("Restart", "Yeniden başlat"),
    ("Close", "Kapat"),
    ("Find", "Bul"),
    ("No results", "Sonuç yok"),
    ("Previous match", "Önceki eşleşme"),
    ("Next match", "Sonraki eşleşme"),
    ("Close find", "Aramayı kapat"),
    ("Terminal", "Terminal"),
    ("Copy", "Kopyala"),
    ("Paste", "Yapıştır"),
    ("Clear", "Temizle"),
    ("Select all", "Tümünü seç"),
];

impl TerminalView {
    pub fn new(opts: SpawnOptions, window: &mut Window, cx: &mut Context<Self>) -> Self {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tyrus_ui::i18n::add_turkish(TURKISH);
            crate::clip::clean_old_pastes();
        });

        let settings = Settings::get(cx);
        let shell = opts.shell.clone().or_else(|| pick_shell(&settings.default_shell));
        let title: SharedString =
            opts.title.clone().or_else(|| shell.as_ref().map(|s| s.name.clone())).unwrap_or_else(|| t!("Terminal").to_string()).into();
        let wsl = shell.as_ref().is_some_and(is_wsl_shell);
        // a Linux folder is not looked up: that could start WSL and wait for it, and wsl.exe copes with one that is gone
        let linux = |p: &PathBuf| wsl && (tyrus_ui::wsl::is_wsl(p) || crate::shells::is_wsl_linux_path(p));
        let home = home_dir();
        let cwd = opts
            .cwd
            .clone()
            .filter(|p| linux(p) || p.is_dir())
            .or_else(|| crate::shells::resolve_default_dir(&settings.default_dir, wsl, home.as_deref()))
            .or(home);
        let focus_handle = cx.focus_handle();
        let subs = vec![
            cx.observe_global::<Theme>(|this, cx| {
                let rgb = crate::colors::to_palette_rgb(&Theme::get(cx).terminal);
                if let Some(e) = &this.engine {
                    *e.shared.theme.lock().unwrap() = Some(rgb);
                }
                if let Some(r) = &this.remote {
                    r.set_theme(rgb);
                }
                this.content_gen += 1;
                cx.notify();
            }),
            cx.observe_global::<Settings>(|this, cx| {
                this.apply_settings(cx);
                this.content_gen += 1;
                cx.notify();
            }),
            cx.on_focus(&focus_handle, window, |this, _, cx| this.focus_changed(true, cx)),
            cx.on_blur(&focus_handle, window, |this, _, cx| this.focus_changed(false, cx)),
        ];
        // a terminal not drawn yet (a tab in the background) still starts its shell
        let fallback = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            let _ = this.update(cx, |this, cx| {
                if !this.has_backend() && this.exited.is_none() && this.spawn_error.is_none() {
                    this.spawn_engine(GridSize { cols: 100, rows: 30 }, cx);
                }
            });
        });
        let now = Instant::now();
        let initial_name = opts.name.clone();
        let initial_id = opts.attach_id;
        Self {
            focus_handle,
            opts,
            shell,
            title,
            cwd,
            font_size: None,
            engine: None,
            remote: None,
            remote_grid: None,
            terminal_id: initial_id,
            custom_name: initial_name,
            remote_selection: None,
            remote_find_current: None,
            remote_find_visible: Vec::new(),
            remote_req_seq: 0,
            remote_status: None,
            last_output_at: now,
            spawn_error: None,
            pending_input: Vec::new(),
            exited: None,
            exit_reported: false,
            _events: None,
            _spawn_fallback: Some(fallback),
            geometry: None,
            cell_px: (8, 16),
            cache: None,
            content_gen: 1,
            scratch: GridLayout::default(),
            clock: Clock::new(),
            last_frame: 0.0,
            scroll: Motion::at(SCROLL_SPRING, 0.0),
            last_offset: 0,
            wheel_rest: 0.0,
            cursor_x: Motion::at(CURSOR_SPRING, 0.0),
            cursor_y: Motion::at(CURSOR_SPRING, 0.0),
            cursor_cell: None,
            blink_epoch: now,
            selection_fade: Fade::at(1.0, now),
            bell: Fade::at(0.0, now),
            scrollbar: Fade::at(0.0, now),
            scrollbar_until: None,
            scrollbar_hover: false,
            scrollbar_drag: None,
            overlay: Motion::at(springs::LIVELY, 0.0),
            find_anim: Motion::at(springs::LIVELY, 0.0),
            wake_at: None,
            _wake: None,
            pending_resize: None,
            drag: None,
            autoscroll: 0.0,
            mouse_button: None,
            last_report_cell: None,
            last_mouse: None,
            ctrl_held: false,
            hover: None,
            hover_cache: None,
            marked_text: None,
            keys_down: Vec::new(),
            status: Default::default(),
            status_seen: None,
            attention: None,
            find: None,
            find_gen: 0,
            _subs: subs,
        }
    }

    // ---- public API ------------------------------------------------------------------------------------------------

    /// What the tab shows: custom name (`backend`, `reviewer`) when named, else `#id · title` for daemon terminals,
    /// else the dynamic shell title.
    pub fn title(&self) -> SharedString {
        if let Some(name) = &self.custom_name {
            return name.clone().into();
        }
        if self.opts.title.is_none()
            && let Some(id) = self.terminal_id
        {
            return format!("#{id} · {}", self.title).into();
        }
        self.title.clone()
    }

    /// Stable daemon terminal ID (`1`, `2`, `3`, ...), if hosted by `tyrus-daemon`.
    pub fn terminal_id(&self) -> Option<u32> {
        self.terminal_id
    }

    /// Human-assigned custom name (`backend`, `reviewer`, ...), if set.
    pub fn custom_name(&self) -> Option<&str> {
        self.custom_name.as_deref()
    }

    /// Updates the displayed custom name (the workspace sends the rename RPC to the daemon).
    pub fn set_custom_name(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        if self.custom_name != name {
            self.custom_name = name;
            cx.emit(TerminalEvent::TitleChanged);
            cx.notify();
        }
    }

    /// True if this terminal is attached to `tyrus-daemon` (persists across detach).
    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    /// Heuristic for smart close guard: true if an agent or foreground TUI appears active.
    pub fn is_busy(&self) -> bool {
        if self.exited.is_some() {
            return false;
        }
        let status_active = matches!(self.activity(), Some(Activity::Working(_) | Activity::Waiting));
        let alt_screen = self.mode().contains(TermMode::ALT_SCREEN);
        let recent_output = self.content_gen > 2 && self.last_output_at.elapsed() < Duration::from_secs(3);
        status_active || alt_screen || recent_output
    }

    fn has_backend(&self) -> bool {
        self.engine.is_some() || self.remote.is_some()
    }

    fn backend_size(&self) -> Option<GridSize> {
        if let Some(e) = &self.engine {
            Some(e.size())
        } else {
            self.remote_grid.as_ref().map(|g| GridSize { cols: g.cols, rows: g.rows })
        }
    }

    /// The shell's working folder as last reported (the start folder until it reports one).
    pub fn cwd(&self) -> Option<PathBuf> {
        self.cwd.clone()
    }

    /// The shell this terminal runs.
    pub fn shell(&self) -> Option<&ShellProfile> {
        self.shell.as_ref()
    }

    /// The grid's columns and rows as last laid out (`None` before the first paint).
    pub fn grid_size(&self) -> Option<(usize, usize)> {
        self.geometry.map(|g| (g.cols, g.rows))
    }

    /// Pastes text as the user would (bracketed paste when the program asked for it).
    pub fn paste(&mut self, text: &str, cx: &mut Context<Self>) {
        let bytes = keys::paste_bytes(text, self.mode());
        self.input(bytes, cx);
    }

    /// Writes text to the shell as if typed (no bracketing): `send_text("cd C:\\x\r")`.
    pub fn send_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.input(text.as_bytes().to_vec(), cx);
    }

    /// Clears the scrollback and the screen (the shell redraws its prompt).
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if let Some(remote) = &self.remote {
            let alt = self.mode().contains(TermMode::ALT_SCREEN);
            self.remote_selection = None;
            remote.clear();
            if !alt && self.exited.is_none() {
                let id = self.shell.as_ref().map(|s| s.id.as_str()).unwrap_or("");
                if id == "cmd" {
                    remote.write_bytes(b"\x1bcls\r".to_vec());
                } else {
                    remote.write_bytes(b"\x0c".to_vec());
                }
            }
            self.scroll = Motion::at(SCROLL_SPRING, 0.0);
            self.last_offset = 0;
            self.content_gen += 1;
            cx.notify();
            return;
        }
        let Some(engine) = &self.engine else { return };
        let alt = {
            let mut term = engine.term.lock();
            term.clear_screen(ClearMode::Saved);
            term.selection = None;
            term.mode().contains(TermMode::ALT_SCREEN)
        };
        if !alt && self.exited.is_none() {
            // the shell clears its own screen, so ConPTY's copy of it stays in step
            let id = self.shell.as_ref().map(|s| s.id.as_str()).unwrap_or("");
            if id == "cmd" {
                engine.write(b"\x1bcls\r".as_slice());
            } else {
                engine.write(b"\x0c".as_slice());
            }
        }
        self.scroll = Motion::at(SCROLL_SPRING, 0.0);
        self.last_offset = 0;
        self.content_gen += 1;
        cx.notify();
    }

    /// This terminal's font size; `None` goes back to the settings' size.
    pub fn set_font_size(&mut self, size: Option<f32>, cx: &mut Context<Self>) {
        self.font_size = size.map(|s| s.clamp(6.0, 72.0));
        self.content_gen += 1;
        cx.notify();
    }

    pub fn font_size(&self, cx: &App) -> f32 {
        self.font_size.unwrap_or(Theme::get(cx).fonts.mono_size)
    }

    /// Copies the selection to the clipboard; false when nothing is selected.
    pub fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some((a, b)) = self.remote_selection
            && let Some(remote) = &self.remote
        {
            let ((sl, sc), (el, ec)) = if (a.line.0, a.column.0) <= (b.line.0, b.column.0) {
                ((a.line.0, a.column.0 as u16), (b.line.0, b.column.0 as u16))
            } else {
                ((b.line.0, b.column.0 as u16), (a.line.0, a.column.0 as u16))
            };
            self.remote_req_seq += 1;
            let req_id = self.remote_req_seq;
            remote.get_text_range(req_id, sl, sc, el, ec, false);
            return true;
        }
        let text = self.engine.as_ref().and_then(|e| e.term.lock().selection_to_string());
        match text {
            Some(text) if !text.is_empty() => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                true
            }
            _ => false,
        }
    }

    /// Pastes the clipboard: its text; else an image as the path of a PNG made from it (encoded off the UI thread),
    /// or copied files as their paths.
    pub fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste(&text, cx);
            return;
        }
        match crate::clip::read_other() {
            Some(crate::clip::Other::Files(paths)) => self.paste(&crate::clip::quote_paths(&paths), cx),
            Some(image) => {
                let started = Instant::now();
                let task = cx.background_executor().spawn(async move { crate::clip::save_png(image) });
                cx.spawn(async move |this, cx| match task.await {
                    Ok(path) => {
                        log::info!("pasted image saved in {:?}: {}", started.elapsed(), path.display());
                        let _ = this.update(cx, |this, cx| this.paste(&crate::clip::quote_paths(&[path]), cx));
                    }
                    Err(e) => log::warn!("could not paste the image: {e}"),
                })
                .detach();
            }
            None => {}
        }
    }

    pub fn has_selection(&self) -> bool {
        if self.remote_selection.is_some() {
            return true;
        }
        self.engine.as_ref().is_some_and(|e| e.term.lock().selection.as_ref().is_some_and(|s| !s.is_empty()))
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        if let Some(g) = &self.remote_grid {
            let top = -(g.history_size as i32);
            let bottom = (g.rows as i32).saturating_sub(1);
            let last = g.cols.saturating_sub(1);
            self.remote_selection = Some((GridPoint::new(Line(top), Column(0)), GridPoint::new(Line(bottom), Column(last))));
            self.selection_fade = fade_in(cx);
            cx.notify();
            return;
        }
        if let Some(engine) = &self.engine {
            let mut term = engine.term.lock();
            let (top, bottom) = (term.grid().topmost_line(), term.grid().bottommost_line());
            let last = term.grid().last_column();
            let mut sel = Selection::new(SelectionType::Lines, GridPoint::new(top, Column(0)), Side::Left);
            sel.update(GridPoint::new(bottom, last), Side::Right);
            term.selection = Some(sel);
        }
        self.selection_fade = fade_in(cx);
        cx.notify();
    }

    /// The shell ended: `Some(code)` (the code when known). The view then offers a restart.
    /// What the tab shows about the program: its OSC 7501 status, else an unseen bell or notification.
    pub fn activity(&self) -> Option<Activity> {
        use crate::status::State;
        use tyrus_proto::StatusKind;
        const FADE: f32 = 1.2;
        let fade = || self.status_seen.map_or(1.0, |t| 1.0 - t.elapsed().as_secs_f32() / FADE);
        let from_status = if let Some(rs) = &self.remote_status {
            match rs.state {
                StatusKind::Working => Some(Activity::Working(rs.progress)),
                StatusKind::Waiting => Some(Activity::Waiting),
                StatusKind::Done => (fade() > 0.0).then(|| Activity::Done { fade: fade() }),
                StatusKind::Error => (fade() > 0.0).then(|| Activity::Error { fade: fade() }),
                StatusKind::Idle => None,
            }
        } else {
            self.status.summary().and_then(|r| match r.state {
                State::Working => Some(Activity::Working(r.progress)),
                State::Blocked => Some(Activity::Waiting),
                State::Done => (fade() > 0.0).then(|| Activity::Done { fade: fade() }),
                State::Error => (fade() > 0.0).then(|| Activity::Error { fade: fade() }),
                State::Idle => None,
            })
        };
        from_status.or(self.attention.map(|since| Activity::Attention { since }))
    }

    /// Marks the terminal as wanting a look (the app calls this for a bell or notification in a tab not in view).
    pub fn set_attention(&mut self, cx: &mut Context<Self>) {
        self.attention = Some(Instant::now());
        cx.notify();
    }

    /// The tab was looked at: its mark goes, a finished status starts fading.
    pub fn mark_seen(&mut self, cx: &mut Context<Self>) {
        let finished = self
            .remote_status
            .as_ref()
            .is_some_and(|r| matches!(r.state, tyrus_proto::StatusKind::Done | tyrus_proto::StatusKind::Error))
            || self.status.summary().is_some_and(|r| matches!(r.state, crate::status::State::Done | crate::status::State::Error));
        if self.attention.take().is_some() || finished && self.status_seen.is_none() {
            if finished && self.status_seen.is_none() {
                self.status_seen = Some(Instant::now());
            }
            cx.emit(TerminalEvent::StatusChanged);
            cx.notify();
        }
    }

    pub fn exited(&self) -> Option<Option<i32>> {
        self.exited
    }

    /// Starts the shell again (after it ended, or to start over).
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        if let Some(remote) = &self.remote {
            self.exited = None;
            self.exit_reported = false;
            self.spawn_error = None;
            self.cursor_cell = None;
            self.scroll = Motion::at(SCROLL_SPRING, 0.0);
            self.last_offset = 0;
            self.hover = None;
            self.remote_selection = None;
            remote.restart();
            self.overlay.set_target(0.0, self.clock.now(), tyrus_ui::motion::animate(cx));
            cx.notify();
            return;
        }
        let size = self.engine.as_ref().map(|e| e.size());
        self.engine = None;
        self._events = None;
        self.exited = None;
        self.exit_reported = false;
        self.spawn_error = None;
        self.cursor_cell = None;
        self.scroll = Motion::at(SCROLL_SPRING, 0.0);
        self.last_offset = 0;
        self.hover = None;
        let size = size.or_else(|| self.geometry.map(|g| GridSize { cols: g.cols, rows: g.rows }));
        if let Some(size) = size {
            self.spawn_engine(size, cx);
        }
        self.overlay.set_target(0.0, self.clock.now(), tyrus_ui::motion::animate(cx));
        cx.notify();
    }

    /// Opens the find bar (or moves to the next match when it is open).
    pub fn toggle_find(&mut self, cx: &mut Context<Self>) {
        if self.find.is_some() {
            self.find_step(Direction::Left, cx);
            return;
        }
        let seed = self
            .engine
            .as_ref()
            .and_then(|e| e.term.lock().selection_to_string())
            .filter(|s| !s.is_empty() && !s.contains('\n') && s.len() < 200)
            .unwrap_or_default();
        self.find = Some(FindState {
            query: String::new(),
            regex: None,
            current: None,
            missing: false,
            generation: 0,
            visible: (0, 0, 0, Vec::new()),
        });
        self.find_anim.set_target(1.0, self.clock.now(), tyrus_ui::motion::animate(cx));
        if !seed.is_empty() {
            self.set_find_query(seed, cx);
        }
        cx.notify();
    }

    pub fn close_find(&mut self, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            self.find_anim.set_target(0.0, self.clock.now(), tyrus_ui::motion::animate(cx));
            cx.notify();
        }
    }

    // ---- engine ----------------------------------------------------------------------------------------------------

    fn launch(&self, cx: &App) -> Option<Launch> {
        let shell = self.shell.as_ref()?;
        let settings = Settings::get(cx);
        let (mut program, mut args, mut env) = launch_command(shell, self.cwd.as_deref());
        if let Some(c) = &self.opts.command {
            (program, args) = (c.program.clone(), c.args.clone());
        }
        if cfg!(windows) {
            let bash = env.iter().any(|(k, _)| k == "PROMPT_COMMAND");
            env.extend(crate::wsl_hook::env(bash));
        }
        env.extend(self.opts.env.iter().cloned());
        // wsl.exe is told its folder (`--cd`); a Linux folder as its own would fail if it is gone or not a Windows path
        let cwd = self
            .cwd
            .clone()
            .filter(|p| !(is_wsl_shell(shell) && (tyrus_ui::wsl::is_wsl(p) || crate::shells::is_wsl_linux_path(p))))
            .or_else(home_dir);
        Some(Launch {
            program,
            args,
            cwd,
            env,
            prepend_path: Vec::new(),
            scrollback: settings.scrollback as usize,
            cursor: settings_cursor(settings),
        })
    }

    fn spawn_engine(&mut self, size: GridSize, cx: &mut Context<Self>) {
        self._spawn_fallback = None;
        let palette_rgb = crate::colors::to_palette_rgb(&Theme::get(cx).terminal);

        // If daemon mode is requested (and this is not a transient editor tab), attach to or open in tyrus-daemon.
        if let Some(session) = self.opts.daemon_session.clone()
            && self.opts.title.is_none()
        {
            let cols = size.cols.min(u16::MAX as usize) as u16;
            let rows = size.rows.min(u16::MAX as usize) as u16;
            let res = if let Some(attach_id) = self.opts.attach_id {
                RemoteClient::attach(&session, attach_id, cols, rows, self.cell_px, Some(palette_rgb))
            } else {
                let settings = Settings::get(cx);
                let shell_id = self.shell.as_ref().map(|s| s.id.clone());
                let command = self.opts.command.as_ref().map(|c| {
                    let mut v = vec![c.program.clone()];
                    v.extend(c.args.iter().cloned());
                    v
                });
                RemoteClient::open_and_attach(
                    &session,
                    self.opts.name.clone(),
                    shell_id,
                    self.cwd.clone(),
                    command,
                    cols,
                    rows,
                    self.cell_px,
                    settings.scrollback as usize,
                    self.opts.env.clone(),
                    Some(palette_rgb),
                )
            };
            match res {
                Ok((client, info, rx)) => {
                    if !self.pending_input.is_empty() {
                        client.write_bytes(std::mem::take(&mut self.pending_input));
                    }
                    self.terminal_id = Some(info.id);
                    self.custom_name = info.name;
                    if !info.title.is_empty() {
                        self.title = self.pretty_title(&info.title);
                    }
                    if let Some(cwd) = info.cwd {
                        self.cwd = Some(PathBuf::from(cwd));
                    }
                    if self.shell.is_none() {
                        self.shell = pick_shell(&info.shell_id);
                    }
                    self.remote_status = Some(info.status);
                    self.exited = info.exited;
                    self.remote = Some(client);
                    self.remote_grid = Some(RemoteGrid::new(size.cols, size.rows));
                    self.spawn_error = None;
                    self._events = Some(self.listen_remote(rx, cx));
                    self.content_gen += 1;
                    cx.emit(TerminalEvent::TitleChanged);
                    cx.notify();
                    return;
                }
                Err(e) => {
                    log::warn!("tyrus-daemon unavailable ({e}); falling back to local engine");
                    if self.opts.attach_id.is_some() {
                        self.spawn_error = Some(format!("could not attach to daemon terminal: {e}"));
                        self.exited = Some(None);
                        self.exit_reported = true;
                        cx.emit(TerminalEvent::Exited(None));
                        cx.notify();
                        return;
                    }
                }
            }
        }

        let Some(launch) = self.launch(cx) else {
            self.spawn_error = Some("no shell found".into());
            cx.notify();
            return;
        };
        match Engine::spawn(&launch, size, self.cell_px, Some(palette_rgb)) {
            Ok((engine, rx)) => {
                if !self.pending_input.is_empty() {
                    engine.write(std::mem::take(&mut self.pending_input));
                }
                self.engine = Some(engine);
                self.spawn_error = None;
                self._events = Some(self.listen(rx, cx));
                self.content_gen += 1;
            }
            Err(e) => {
                log::error!("could not start {}: {e}", launch.program);
                self.spawn_error = Some(e.to_string());
                self.exited = Some(None);
                self.exit_reported = true;
                self.overlay.set_target(1.0, self.clock.now(), tyrus_ui::motion::animate(cx));
                cx.emit(TerminalEvent::Exited(None));
            }
        }
        cx.notify();
    }

    fn listen_remote(&self, mut rx: UnboundedReceiver<RemoteEvent>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Some(first) = rx.next().await {
                let alive = this.update(cx, |this, cx| {
                    this.handle_remote_event(first, cx);
                    while let Ok(e) = rx.try_recv() {
                        this.handle_remote_event(e, cx);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(4)).await;
            }
        })
    }

    fn handle_remote_event(&mut self, ev: RemoteEvent, cx: &mut Context<Self>) {
        use tyrus_proto::TerminalEventMsg;
        match ev {
            RemoteEvent::Viewport(vf) => {
                if let Some(grid) = &mut self.remote_grid {
                    grid.apply(vf);
                }
                self.content_gen += 1;
                self.last_output_at = Instant::now();
            }
            RemoteEvent::TermEvent(msg) => match msg {
                TerminalEventMsg::TitleChanged { title } => {
                    if self.opts.title.is_none() {
                        let pretty = self.pretty_title(&title);
                        if pretty != self.title {
                            self.title = pretty;
                            cx.emit(TerminalEvent::TitleChanged);
                        }
                    }
                }
                TerminalEventMsg::Renamed { name } => {
                    if self.custom_name != name {
                        self.custom_name = name;
                        cx.emit(TerminalEvent::TitleChanged);
                    }
                }
                TerminalEventMsg::CwdChanged { cwd } => {
                    let path = PathBuf::from(cwd);
                    if self.cwd.as_ref() != Some(&path) {
                        self.cwd = Some(path.clone());
                        cx.emit(TerminalEvent::CwdChanged(path));
                    }
                }
                TerminalEventMsg::StatusChanged { status } => {
                    self.remote_status = Some(status);
                    self.status_seen = None;
                    cx.emit(TerminalEvent::StatusChanged);
                }
                TerminalEventMsg::Bell => {
                    let now = Instant::now();
                    self.bell = Fade::at(1.0, now);
                    self.bell.go(0.0, Duration::from_millis(360), now, tyrus_ui::motion::animate(cx));
                    cx.emit(TerminalEvent::Bell);
                }
                TerminalEventMsg::Notify { title, body } => {
                    cx.emit(TerminalEvent::Notify { title, body });
                }
                TerminalEventMsg::ClipboardStore { text } => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                TerminalEventMsg::Exited { code } => {
                    self.exited = Some(code);
                    self.remote_status = None;
                    if !self.exit_reported {
                        self.exit_reported = true;
                        self.overlay.set_target(1.0, self.clock.now(), tyrus_ui::motion::animate(cx));
                        cx.emit(TerminalEvent::Exited(code));
                    }
                }
                TerminalEventMsg::Restarted => {
                    self.exited = None;
                    self.exit_reported = false;
                    self.remote_status = None;
                    self.overlay.set_target(0.0, self.clock.now(), tyrus_ui::motion::animate(cx));
                    self.content_gen += 1;
                }
            },
            RemoteEvent::SearchResult { current, visible, .. } => {
                self.remote_find_current = current;
                self.remote_find_visible = visible;
                if let Some(find) = &mut self.find {
                    find.missing = current.is_none() && !find.query.is_empty();
                }
                self.reveal_match(cx);
            }
            RemoteEvent::TextRange { text, .. } => {
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            RemoteEvent::LineAround { .. } => {}
            RemoteEvent::Disconnected => {
                if self.exited.is_none() {
                    self.exited = Some(None);
                    if !self.exit_reported {
                        self.exit_reported = true;
                        self.overlay.set_target(1.0, self.clock.now(), tyrus_ui::motion::animate(cx));
                        cx.emit(TerminalEvent::Exited(None));
                    }
                }
            }
        }
    }

    /// Takes the engine's events. A burst of output is handled in one batch and repaints once; a short pause after
    /// each batch keeps a flood of output to about one repaint a frame.
    fn listen(&self, mut rx: UnboundedReceiver<EngineEvent>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Some(first) = rx.next().await {
                let alive = this.update(cx, |this, cx| {
                    // the next output may wake us again: what it changes is read below or in the next frame
                    if let Some(e) = &this.engine {
                        e.shared.wake_pending.store(false, std::sync::atomic::Ordering::Release);
                    }
                    this.handle_event(first, cx);
                    while let Ok(e) = rx.try_recv() {
                        this.handle_event(e, cx);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(4)).await;
            }
        })
    }

    fn handle_event(&mut self, event: EngineEvent, cx: &mut Context<Self>) {
        match event {
            EngineEvent::Cwd(path) => {
                if self.cwd.as_ref() != Some(&path) {
                    self.cwd = Some(path.clone());
                    cx.emit(TerminalEvent::CwdChanged(path));
                }
            }
            EngineEvent::Notify { title, body } => cx.emit(TerminalEvent::Notify { title, body }),
            EngineEvent::Status(report) => {
                self.status.apply(report);
                self.status_seen = None;
                cx.emit(TerminalEvent::StatusChanged);
            }
            EngineEvent::Prompt => {
                if self.status.summary().is_some_and(|r| matches!(r.state, crate::status::State::Working | crate::status::State::Blocked)) {
                    self.status.expire();
                    cx.emit(TerminalEvent::StatusChanged);
                }
            }
            // the tab keeps the name it was given
            EngineEvent::Term(Event::Title(_) | Event::ResetTitle) if self.opts.title.is_some() => {}
            EngineEvent::Term(event) => match event {
                Event::Wakeup | Event::MouseCursorDirty | Event::CursorBlinkingChange => {
                    self.content_gen += 1;
                    self.last_output_at = Instant::now();
                }
                Event::Title(title) => {
                    let title = self.pretty_title(&title);
                    if title != self.title {
                        self.title = title;
                        cx.emit(TerminalEvent::TitleChanged);
                    }
                }
                Event::ResetTitle => {
                    let name: SharedString = self.shell.as_ref().map(|s| s.name.clone()).unwrap_or_default().into();
                    if name != self.title {
                        self.title = name;
                        cx.emit(TerminalEvent::TitleChanged);
                    }
                }
                Event::Bell => {
                    let now = Instant::now();
                    self.bell = Fade::at(1.0, now);
                    self.bell.go(0.0, Duration::from_millis(360), now, tyrus_ui::motion::animate(cx));
                    cx.emit(TerminalEvent::Bell);
                }
                Event::PtyWrite(text) => self.write(text.into_bytes()),
                Event::ClipboardStore(_, text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                Event::ClipboardLoad(_, format) => {
                    let text = cx.read_from_clipboard().and_then(|i| i.text()).unwrap_or_default();
                    self.write(format(&text).into_bytes());
                }
                Event::ColorRequest(index, format) => {
                    let theme = Theme::get(cx).terminal;
                    let color = match &self.engine {
                        Some(e) => crate::colors::palette_color(index, e.term.lock().colors(), &theme),
                        None => theme.foreground,
                    };
                    self.write(format(crate::colors::hsla_to_rgb(color)).into_bytes());
                }
                Event::TextAreaSizeRequest(format) => {
                    if let Some(e) = &self.engine {
                        let ws = crate::engine::window_size(e.size(), self.cell_px);
                        self.write(format(ws).into_bytes());
                    }
                }
                Event::ChildExit(status) => {
                    self.exited = Some(status.code());
                    self.status.expire();
                }
                Event::Exit => {
                    if self.exited.is_none() {
                        self.exited = Some(None);
                    }
                    self.status.expire();
                }
            },
        }
        if let Some(code) = self.exited
            && !self.exit_reported
        {
            self.exit_reported = true;
            self.overlay.set_target(1.0, self.clock.now(), tyrus_ui::motion::animate(cx));
            cx.emit(TerminalEvent::Exited(code));
        }
    }

    /// A title like `C:\WINDOWS\system32\cmd.exe` (what ConPTY sets at start) is shown as the shell's name.
    fn pretty_title(&self, title: &str) -> SharedString {
        let t = title.trim();
        let lower = t.to_ascii_lowercase();
        if t.is_empty() || lower.ends_with(".exe") && (t.contains('\\') || t.contains('/')) {
            return self.shell.as_ref().map(|s| s.name.clone()).unwrap_or_else(|| t.to_string()).into();
        }
        t.to_string().into()
    }

    fn write(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        if let Some(r) = &self.remote {
            if self.exited.is_none() {
                r.write_bytes(bytes);
            }
            return;
        }
        match &self.engine {
            Some(e) if self.exited.is_none() => e.write(bytes),
            Some(_) => {}
            None => self.pending_input.extend_from_slice(&bytes),
        }
    }

    /// Input from the user: goes to the shell, brings the view back to the bottom, ends a selection, shows the cursor.
    fn input(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if bytes.is_empty() {
            return;
        }
        self.write(bytes);
        self.blink_epoch = Instant::now();
        self.scroll_to(0.0, cx);
        self.remote_selection = None;
        if let Some(e) = &self.engine {
            let mut term = e.term.lock();
            if term.selection.is_some() {
                term.selection = None;
            }
        }
        cx.notify();
    }

    fn mode(&self) -> TermMode {
        if let Some(g) = &self.remote_grid {
            return g.mode;
        }
        self.engine.as_ref().map(|e| *e.term.lock().mode()).unwrap_or(TermMode::empty())
    }

    fn apply_settings(&mut self, cx: &mut Context<Self>) {
        let settings = Settings::get(cx);
        let cursor = settings_cursor(settings);
        if let Some(e) = &self.engine {
            e.term.lock().set_options(crate::engine::config(settings.scrollback as usize, cursor));
        }
        if let Some(r) = &self.remote {
            let shape = match cursor.shape {
                CursorShape::Beam => 1,
                CursorShape::Underline => 2,
                CursorShape::HollowBlock => 3,
                CursorShape::Hidden => 4,
                CursorShape::Block => 0,
            };
            r.set_options(settings.scrollback as usize, shape, cursor.blinking);
        }
    }

    fn focus_changed(&mut self, focused: bool, cx: &mut Context<Self>) {
        if let Some(r) = &self.remote {
            r.set_focus(focused);
        }
        if let Some(e) = &self.engine {
            let report = {
                let mut term = e.term.lock();
                term.is_focused = focused;
                term.mode().contains(TermMode::FOCUS_IN_OUT)
            };
            if report && self.exited.is_none() {
                e.write(if focused { b"\x1b[I".as_slice() } else { b"\x1b[O".as_slice() });
            }
        }
        self.blink_epoch = Instant::now();
        if focused {
            self.mark_seen(cx);
        } else {
            self.ctrl_held = false;
            self.hover = None;
        }
        cx.notify();
    }

    // ---- scrolling -------------------------------------------------------------------------------------------------

    fn history(&self) -> usize {
        if let Some(g) = &self.remote_grid {
            return g.history_size;
        }
        self.engine.as_ref().map(|e| e.term.lock().grid().history_size()).unwrap_or(0)
    }

    /// Scrolls to `lines` above the bottom, smoothly when animations are on.
    fn scroll_to(&mut self, lines: f32, cx: &mut Context<Self>) {
        let max = self.history() as f32;
        let target = lines.clamp(0.0, max);
        if target == self.scroll.target() {
            return;
        }
        let far = (target - self.scroll.value(self.clock.now())).abs() > 400.0;
        self.scroll.set_target(target, self.clock.now(), tyrus_ui::motion::animate(cx) && !far);
        self.show_scrollbar();
        cx.notify();
    }

    fn scroll_by(&mut self, lines: f32, animate: bool, cx: &mut Context<Self>) {
        let max = self.history() as f32;
        let target = (self.scroll.target() + lines).clamp(0.0, max);
        let now = self.clock.now();
        // a running glide already asks for every frame: a wheel notch during it needs no extra repaint
        let gliding = self.scroll.running(now);
        if animate && tyrus_ui::motion::animate(cx) {
            self.scroll.set_target(target, now, true);
        } else {
            // follow the device exactly (trackpads, and wheels the platform already smooths)
            let v = (self.scroll.value(now) + lines).clamp(0.0, max);
            self.scroll = Motion::at(SCROLL_SPRING, v);
        }
        self.show_scrollbar();
        if !gliding {
            cx.notify();
        }
    }

    fn show_scrollbar(&mut self) {
        let now = Instant::now();
        if self.scrollbar.target() < 1.0 {
            self.scrollbar.go(1.0, Duration::from_millis(120), now, true);
        }
        self.scrollbar_until = Some(now + SCROLLBAR_LINGER);
    }

    fn page_lines(&self) -> f32 {
        self.geometry.map(|g| g.rows.saturating_sub(1).max(1) as f32).unwrap_or(20.0)
    }

    // ---- frame -----------------------------------------------------------------------------------------------------

    /// Everything the element needs to draw this frame. Called from the element's prepaint.
    pub(crate) fn prepare_frame(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) -> Frame {
        let now_i = Instant::now();
        self.clock.tick(now_i);
        let now = self.clock.now();
        let theme = Theme::get(cx);
        let animate = theme.animate();
        let colors = theme.terminal;
        let fonts = theme.fonts.clone();
        let font_size = self.font_size(cx);
        let focused = self.focus_handle.is_focused(window);

        // cell metrics from the font; the line height lands on whole device pixels so rows never blur
        let scale = window.scale_factor();
        let font = fonts.mono(FontWeight::NORMAL, FontStyle::Normal);
        let text_system = window.text_system().clone();
        let font_id = text_system.resolve_font(&font);
        let size_px = px(font_size);
        let cell_w = text_system
            .advance(font_id, size_px, 'm')
            .map(|s| s.width)
            .ok()
            // a font without a usable advance would make the grid endless
            .filter(|w| f32::from(*w) >= 1.0)
            .unwrap_or(px(font_size * 0.6));
        let line_h = px(((font_size * fonts.line_height * scale).round() / scale).max(1.0));
        let cell = size(cell_w, line_h);
        self.cell_px = ((f32::from(cell_w) * scale).round() as u16, (f32::from(line_h) * scale).round() as u16);

        let inner_w = (f32::from(bounds.size.width) - 2.0 * PAD_X).max(0.0);
        let inner_h = (f32::from(bounds.size.height) - 2.0 * PAD_Y).max(0.0);
        let cols = ((inner_w / f32::from(cell_w)).floor() as usize).clamp(2, 2000);
        let rows = ((inner_h / f32::from(line_h)).floor() as usize).clamp(1, 1000);
        let grid = GridSize { cols, rows };

        let mut resize_wake = None;
        if !self.has_backend() && self.exited.is_none() && self.spawn_error.is_none() {
            self.spawn_engine(grid, cx);
        } else if let Some(cur_size) = self.backend_size()
            && cur_size != grid
        {
            match self.pending_resize {
                Some((g, at)) if g == grid && now_i.saturating_duration_since(at) >= RESIZE_SETTLE => {
                    if let Some(engine) = &mut self.engine {
                        engine.resize(grid, self.cell_px);
                    } else if let Some(remote) = &self.remote {
                        remote.resize(grid.cols as u16, grid.rows as u16, self.cell_px);
                    }
                    self.content_gen += 1;
                    self.pending_resize = None;
                }
                Some((g, at)) if g == grid => resize_wake = Some(at + RESIZE_SETTLE),
                _ => {
                    self.pending_resize = Some((grid, now_i));
                    resize_wake = Some(now_i + RESIZE_SETTLE);
                }
            }
        } else {
            self.pending_resize = None;
        }
        // while a new size settles, the grid keeps its size: drawn from the top, or from the bottom when it is taller
        // than the view (the prompt stays in sight)
        let fit_rows = rows;
        let (cols, rows) = match self.backend_size() {
            Some(sz) if resize_wake.is_some() => (sz.cols, sz.rows),
            _ => (cols, rows),
        };

        let mut frame = Frame {
            bounds,
            origin: point(bounds.origin.x + px(PAD_X), bounds.origin.y + px(PAD_Y)),
            cell,
            scale,
            font_size: size_px,
            cache: None,
            selection: Vec::new(),
            selection_color: colors.selection,
            matches: Vec::new(),
            match_color: Hsla { a: 0.28, ..colors.ansi[3] },
            current_match_color: Hsla { a: 0.55, ..colors.ansi[11] },
            link: Vec::new(),
            link_color: colors.cursor,
            cursor: None,
            ime: None,
            scrollbar: None,
            bell: 0.0,
            foreground: colors.foreground,
            background: colors.background,
            mouse_cursor: CursorStyle::IBeam,
            fonts: [
                fonts.mono(FontWeight::NORMAL, FontStyle::Normal),
                fonts.mono(FontWeight::BOLD, FontStyle::Normal),
                fonts.mono(FontWeight::NORMAL, FontStyle::Italic),
                fonts.mono(FontWeight::BOLD, FontStyle::Italic),
            ],
        };
        if rows > fit_rows {
            frame.origin.y -= line_h * (rows - fit_rows) as f32;
        }
        if self.remote_grid.is_some() {
            return self.prepare_remote_frame(
                frame, bounds, cell, cell_w, line_h, scale, font_size, size_px, cols, rows, focused, animate, colors,
                &text_system, now, now_i, resize_wake, window, cx,
            );
        }
        let Some(engine) = &self.engine else {
            self.geometry = Some(Geometry { bounds, origin: frame.origin, cell, cols, rows, display_offset: 0, scrollbar: None });
            return frame;
        };
        let term_arc = engine.term.clone();
        let mut term = term_arc.lock();
        let locked_at = Instant::now();
        let mut rebuilt = false;
        let mode = *term.mode();
        let history = term.grid().history_size();

        // the drag auto-scroll and the scroll position
        let dt = (now - self.last_frame).clamp(0.0, 0.05) as f32;
        self.last_frame = now;
        if self.autoscroll != 0.0 {
            let max = history as f32;
            let t = (self.scroll.target() + self.autoscroll * dt * 2.0).clamp(0.0, max);
            self.scroll = Motion::at(SCROLL_SPRING, t);
        }
        let cur = term.grid().display_offset();
        if cur != self.last_offset {
            // the terminal moved the view itself (output while scrolled up keeps the same lines on screen)
            let delta = cur as f32 - self.last_offset as f32;
            let target = self.scroll.target() + delta;
            self.scroll.displace(delta, now);
            self.scroll.set_target(target, now, true);
        }
        let max = history as f32;
        if self.scroll.target() > max || self.scroll.value(now) > max {
            let v = self.scroll.value(now).min(max);
            self.scroll = Motion::at(SCROLL_SPRING, v);
        }
        let p = self.scroll.value(now).clamp(0.0, max);
        let d = ((p - 1e-3).ceil().max(0.0) as usize).min(history);
        if d != cur {
            term.scroll_display(Scroll::Delta(d as i32 - cur as i32));
        }
        self.last_offset = d;
        let shift = (p - d as f32) * f32::from(line_h);
        // a drag held past the edge: the selection follows the rows scrolling in
        if self.autoscroll != 0.0 && self.drag.as_ref().is_some_and(|d| d.started) {
            let (pt, side) = if self.autoscroll > 0.0 {
                (GridPoint::new(Line(-(d as i32)), Column(0)), Side::Left)
            } else {
                (GridPoint::new(Line(rows as i32 - 1 - d as i32), Column(cols - 1)), Side::Right)
            };
            if let Some(sel) = term.selection.as_mut() {
                sel.update(pt, side);
            }
        }
        frame.origin.y += px(shift);
        // a row more while between two lines, so the one sliding in at the bottom is there
        let draw_rows = if d > 0 && shift < -0.01 { rows + 1 } else { rows };

        // the grid, laid out and shaped once per change
        let key = (self.content_gen, d, draw_rows, cols, f32::from(cell_w).to_bits(), f32::from(line_h).to_bits(), font_size.to_bits());
        // under the lock only the visible rows are copied out; shaping waits until it is released
        let rebuild = !matches!(&self.cache, Some(c) if c.key == key);
        if rebuild {
            rebuilt = true;
            layout::build(&term, -(d as i32), draw_rows, &colors, &mut self.scratch);
        }

        // selection
        if let Some(range) = term.selection.as_ref().and_then(|s| s.to_range(&term)) {
            let a = self.selection_fade.value(now_i);
            frame.selection_color = Hsla { a: colors.selection.a * a, ..colors.selection };
            for line in range.start.line.0..=range.end.line.0 {
                let row = line + d as i32;
                if row < 0 || row >= draw_rows as i32 {
                    continue;
                }
                let (c0, c1) = if range.is_block {
                    (range.start.column.0, range.end.column.0)
                } else {
                    (
                        if line == range.start.line.0 { range.start.column.0 } else { 0 },
                        if line == range.end.line.0 { range.end.column.0 } else { cols - 1 },
                    )
                };
                if c1 >= c0 {
                    frame.selection.push((row as u16, c0 as u16, (c1 - c0 + 1) as u16));
                }
            }
        }

        // find matches in view
        if let Some(find) = &mut self.find
            && let Some(regex) = &mut find.regex
        {
            let vkey = (self.content_gen, d, find.generation);
            if (find.visible.0, find.visible.1, find.visible.2) != vkey {
                let mut found = Vec::new();
                let top = Line(-(d as i32));
                let bottom = Line((-(d as i32) + draw_rows as i32 - 1).min(term.grid().bottommost_line().0));
                let mut start = GridPoint::new(top, Column(0));
                let end = GridPoint::new(bottom, Column(cols - 1));
                while start <= end && found.len() < 500 {
                    let Some(m) = term.regex_search_right(regex, start, end) else { break };
                    let next = m.end().add(&*term, alacritty_terminal::index::Boundary::None, 1);
                    found.push(m);
                    if next <= start {
                        break;
                    }
                    start = next;
                }
                find.visible = (vkey.0, vkey.1, vkey.2, found);
            }
            for m in &find.visible.3 {
                let current = find.current.as_ref() == Some(m);
                push_cells(&mut frame.matches, m.start(), m.end(), d, draw_rows, cols, current);
            }
        }

        // the link under ctrl
        if let Some(h) = &self.hover {
            let mut cells = Vec::new();
            push_cells(&mut cells, &h.start, &h.end, d, draw_rows, cols, false);
            frame.link = cells.into_iter().map(|(r, c, n, _)| (r, c, n)).collect();
        }

        // cursor
        let rc = term.renderable_content().cursor;
        let style = term.cursor_style();
        let show = self.exited.is_none()
            && mode.contains(TermMode::SHOW_CURSOR)
            && rc.shape != CursorShape::Hidden
            && self.find.is_none();
        let cursor_line = rc.point.line.0;
        let cursor_col = rc.point.column.0;
        if self.cursor_cell != Some((cursor_line, cursor_col)) {
            let tx = cursor_col as f32 * f32::from(cell_w);
            let ty = cursor_line as f32 * f32::from(line_h);
            let glide = match self.cursor_cell {
                Some((l, c)) => animate && (l - cursor_line).abs() <= 2 && (c as i64 - cursor_col as i64).abs() <= 40,
                None => false,
            };
            self.cursor_x.set_target(tx, now, glide);
            self.cursor_y.set_target(ty, now, glide);
            self.cursor_cell = Some((cursor_line, cursor_col));
            self.blink_epoch = now_i;
        }
        let row = cursor_line + d as i32;
        let mut needs_frame = false;
        let mut wake: Option<Instant> = resize_wake;
        if show && row >= 0 && row < rows as i32 + 1 {
            let cell_ref = &term.grid()[rc.point];
            let wide = cell_ref.flags.contains(Flags::WIDE_CHAR);
            let x = frame.origin.x + px(self.cursor_x.value(now));
            let y = frame.origin.y + px(self.cursor_y.value(now) + d as f32 * f32::from(line_h));
            let w = if wide { cell_w * 2.0 } else { cell_w };
            needs_frame |= self.cursor_x.running(now) || self.cursor_y.running(now);
            // soft blink while focused, idle and allowed
            let idle = now_i.saturating_duration_since(self.blink_epoch);
            let blinking = animate && focused && style.blinking && idle < BLINK_IDLE && self.marked_text.is_none();
            let alpha = if blinking {
                let (a, next) = blink_alpha(idle.as_secs_f32());
                match next {
                    // fading: about 30 frames a second is smooth for an opacity change and half what the display asks
                    None => wake = Some(now_i + BLINK_FADE_STEP),
                    Some(after) => wake = Some(now_i + Duration::from_secs_f32(after)),
                }
                a
            } else {
                1.0
            };
            if blinking {
                // the blink ends after a while without typing: one more frame then, shown solid
                let end = self.blink_epoch + BLINK_IDLE;
                wake = Some(wake.map_or(end, |w| w.min(end)));
            }
            let kind = match (focused, rc.shape) {
                (false, _) => CursorKind::Hollow,
                (true, CursorShape::Beam) => CursorKind::Beam,
                (true, CursorShape::Underline) => CursorKind::Underline,
                (true, CursorShape::HollowBlock) => CursorKind::Hollow,
                (true, _) => CursorKind::Block,
            };
            let ch = (kind == CursorKind::Block && !cell_ref.flags.contains(Flags::HIDDEN) && cell_ref.c != ' ' && cell_ref.c != '\0')
                .then(|| {
                    let (st, _) = layout::cell_style(cell_ref, term.colors(), &colors);
                    let mut s = String::new();
                    s.push(cell_ref.c);
                    if let Some(z) = cell_ref.zerowidth() {
                        s.extend(z.iter());
                    }
                    (s, st.bold, st.italic)
                });
            frame.cursor = Some(CursorPaint {
                bounds: Bounds { origin: point(x, y), size: size(w, line_h) },
                kind,
                color: colors.cursor,
                text_color: colors.cursor_text,
                alpha,
                ch,
            });
            if let Some(text) = &self.marked_text {
                frame.ime = Some((text.clone(), point(x, y)));
            }
        }

        // scrollbar
        let total = history + rows;
        let mut bar_bounds = None;
        if history > 0 && !mode.contains(TermMode::ALT_SCREEN) {
            if let Some(until) = self.scrollbar_until {
                if now_i >= until && !self.scrollbar_hover && self.scrollbar_drag.is_none() {
                    self.scrollbar_until = None;
                    self.scrollbar.go(0.0, Duration::from_millis(420), now_i, animate);
                } else if now_i < until {
                    wake = Some(wake.map_or(until, |w: Instant| w.min(until)));
                }
            }
            let track_top = bounds.origin.y + px(6.0);
            let track_h = bounds.size.height - px(12.0);
            let thumb_h = (track_h * (rows as f32 / total as f32)).max(px(28.0)).min(track_h);
            let frac = 1.0 - (p + rows as f32) / total as f32;
            let thumb_y = track_top + (track_h - thumb_h) * (frac / (1.0 - rows as f32 / total as f32).max(1e-6)).clamp(0.0, 1.0);
            let hot = self.scrollbar_hover || self.scrollbar_drag.is_some();
            let w = px(if hot { 8.0 } else { 5.0 });
            let track = Bounds { origin: point(bounds.right() - px(14.0), track_top), size: size(px(14.0), track_h) };
            bar_bounds = Some(track);
            let alpha = self.scrollbar.value(now_i).max(if hot { 1.0 } else { 0.0 });
            if alpha > 0.0 {
                let thumb = Bounds { origin: point(bounds.right() - w - px(3.0), thumb_y), size: size(w, thumb_h) };
                frame.scrollbar = Some((thumb, Hsla { a: if hot { 0.55 } else { 0.38 } * alpha, ..colors.foreground }));
            }
        }

        frame.bell = self.bell.value(now_i);
        needs_frame |= self.scroll.running(now)
            || self.selection_fade.moving(now_i)
            || self.bell.moving(now_i)
            || self.scrollbar.moving(now_i)
            || self.autoscroll != 0.0;

        frame.mouse_cursor = if self.hover.is_some() {
            CursorStyle::PointingHand
        } else if self.scrollbar_hover
            || self.scrollbar_drag.is_some()
            || (mode.intersects(TermMode::MOUSE_MODE) && !window.modifiers().shift)
        {
            // the scrollbar, or a program that takes the mouse (Shift selects text there)
            CursorStyle::Arrow
        } else {
            CursorStyle::IBeam
        };

        let locked_for = locked_at.elapsed();
        drop(term);
        if rebuild {
        let light = ((font_size * scale / 14.0).round().max(1.0)) / scale;
        let runs = self
            .scratch
            .runs
            .iter()
            .map(|run| {
                let font = &frame.fonts[run.style.bold as usize + 2 * run.style.italic as usize];
                let text_run = TextRun {
                    len: run.text.len(),
                    font: font.clone(),
                    color: run.style.fg,
                    background_color: None,
                    underline: (run.style.underline != layout::Underline::None).then(|| UnderlineStyle {
                        thickness: px(if run.style.underline == layout::Underline::Double { light * 2.0 } else { light }),
                        color: run.style.underline_color,
                        wavy: run.style.underline == layout::Underline::Curly,
                    }),
                    strikethrough: run.style.strike.then(|| StrikethroughStyle { thickness: px(light), color: None }),
                };
                let force = if run.cells > 1 && run.text.chars().count() == 1 { None } else { Some(cell_w) };
                let line = text_system.shape_line(run.text.clone().into(), size_px, &[text_run], force);
                ShapedRun { row: run.row, col: run.col, line }
            })
            .collect();
        let c = Rc::new(FrameCache {
            key,
            runs,
            bgs: std::mem::take(&mut self.scratch.bgs),
            shapes: std::mem::take(&mut self.scratch.shapes),
            light,
        });
            self.cache = Some(c);
        }
        frame.cache = self.cache.clone();
        if crate::element::stats::enabled() {
            crate::element::stats::prepared(now_i.elapsed(), locked_for, rebuilt);
        }
        self.geometry = Some(Geometry { bounds, origin: frame.origin, cell, cols, rows, display_offset: d, scrollbar: bar_bounds });
        if needs_frame {
            window.request_animation_frame();
        } else if let Some(at) = wake {
            self.wake_at_time(at, cx);
        }
        frame
    }

    /// Prepares a frame directly from the viewport-only [`RemoteGrid`] pushed by `tyrus-daemon` (no local VT parser).
    #[allow(clippy::too_many_arguments)]
    fn prepare_remote_frame(
        &mut self,
        mut frame: Frame,
        bounds: Bounds<Pixels>,
        cell: Size<Pixels>,
        cell_w: Pixels,
        line_h: Pixels,
        scale: f32,
        font_size: f32,
        size_px: Pixels,
        _cols: usize,
        rows: usize,
        focused: bool,
        animate: bool,
        colors: tyrus_ui::TerminalColors,
        text_system: &Rc<WindowTextSystem>,
        now: f64,
        now_i: Instant,
        resize_wake: Option<Instant>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Frame {
        let (mode, history, cur, rgrid_cols, rgrid_rows, cursor_info) = {
            let rg = self.remote_grid.as_ref().unwrap();
            (rg.mode, rg.history_size, rg.display_offset, rg.cols, rg.rows, rg.cursor)
        };
        let draw_cols = rgrid_cols.max(1);
        let draw_rows_base = rgrid_rows.max(1);

        let dt = (now - self.last_frame).clamp(0.0, 0.05) as f32;
        self.last_frame = now;
        if self.autoscroll != 0.0 {
            let max = history as f32;
            let t = (self.scroll.target() + self.autoscroll * dt * 2.0).clamp(0.0, max);
            self.scroll = Motion::at(SCROLL_SPRING, t);
        }
        let max = history as f32;
        if self.scroll.target() > max || self.scroll.value(now) > max {
            let v = self.scroll.value(now).min(max);
            self.scroll = Motion::at(SCROLL_SPRING, v);
        }
        let p = self.scroll.value(now).clamp(0.0, max);
        let d = ((p - 1e-3).ceil().max(0.0) as usize).min(history);
        if d != cur
            && d != self.last_offset
            && let Some(r) = &self.remote
        {
            r.scroll(d);
        }
        self.last_offset = d;
        let shift = (p - d as f32) * f32::from(line_h);
        if self.autoscroll != 0.0
            && self.drag.as_ref().is_some_and(|dr| dr.started)
            && let Some((_, end)) = &mut self.remote_selection
        {
            *end = if self.autoscroll > 0.0 {
                GridPoint::new(Line(-(d as i32)), Column(0))
            } else {
                GridPoint::new(Line(draw_rows_base as i32 - 1 - d as i32), Column(draw_cols - 1))
            };
        }
        frame.origin.y += px(shift);
        let draw_rows = draw_rows_base;

        let key = (self.content_gen, cur, draw_rows, draw_cols, f32::from(cell_w).to_bits(), f32::from(line_h).to_bits(), font_size.to_bits());
        let rebuild = !matches!(&self.cache, Some(c) if c.key == key);
        if rebuild {
            let rg = self.remote_grid.as_ref().unwrap();
            layout::build_from_remote(rg, draw_rows, &colors, &mut self.scratch);
            let light = ((font_size * scale / 14.0).round().max(1.0)) / scale;
            let runs = self
                .scratch
                .runs
                .iter()
                .map(|run| {
                    let font = &frame.fonts[run.style.bold as usize + 2 * run.style.italic as usize];
                    let text_run = TextRun {
                        len: run.text.len(),
                        font: font.clone(),
                        color: run.style.fg,
                        background_color: None,
                        underline: (run.style.underline != layout::Underline::None).then(|| UnderlineStyle {
                            thickness: px(if run.style.underline == layout::Underline::Double { light * 2.0 } else { light }),
                            color: run.style.underline_color,
                            wavy: run.style.underline == layout::Underline::Curly,
                        }),
                        strikethrough: run.style.strike.then(|| StrikethroughStyle { thickness: px(light), color: None }),
                    };
                    let force = if run.cells > 1 && run.text.chars().count() == 1 { None } else { Some(cell_w) };
                    let line = text_system.shape_line(run.text.clone().into(), size_px, &[text_run], force);
                    ShapedRun { row: run.row, col: run.col, line }
                })
                .collect();
            self.cache = Some(Rc::new(FrameCache {
                key,
                runs,
                bgs: std::mem::take(&mut self.scratch.bgs),
                shapes: std::mem::take(&mut self.scratch.shapes),
                light,
            }));
        }
        frame.cache = self.cache.clone();

        // remote selection
        if let Some((a, b)) = self.remote_selection {
            let (s, e) = if (a.line.0, a.column.0) <= (b.line.0, b.column.0) { (a, b) } else { (b, a) };
            let alpha = self.selection_fade.value(now_i);
            frame.selection_color = Hsla { a: colors.selection.a * alpha, ..colors.selection };
            for line in s.line.0..=e.line.0 {
                let row = line + cur as i32;
                if row < 0 || row >= draw_rows as i32 {
                    continue;
                }
                let c0 = if line == s.line.0 { s.column.0 } else { 0 };
                let c1 = if line == e.line.0 { e.column.0 } else { draw_cols - 1 };
                if c1 >= c0 {
                    frame.selection.push((row as u16, c0 as u16, (c1 - c0 + 1) as u16));
                }
            }
        }

        // remote find matches
        if self.find.is_some() {
            for m in &self.remote_find_visible {
                let current = self.remote_find_current.as_ref() == Some(m);
                let s = GridPoint::new(Line(m.start_line), Column(m.start_col as usize));
                let e = GridPoint::new(Line(m.end_line), Column(m.end_col as usize));
                push_cells(&mut frame.matches, &s, &e, cur, draw_rows, draw_cols, current);
            }
        }

        // link under ctrl
        if let Some(h) = &self.hover {
            let mut cells = Vec::new();
            push_cells(&mut cells, &h.start, &h.end, cur, draw_rows, draw_cols, false);
            frame.link = cells.into_iter().map(|(r, c, n, _)| (r, c, n)).collect();
        }

        // cursor
        let show = self.exited.is_none() && cursor_info.visible && self.find.is_none();
        let cursor_line = cursor_info.line;
        let cursor_col = cursor_info.col as usize;
        if self.cursor_cell != Some((cursor_line, cursor_col)) {
            let tx = cursor_col as f32 * f32::from(cell_w);
            let ty = cursor_line as f32 * f32::from(line_h);
            let glide = match self.cursor_cell {
                Some((l, c)) => animate && (l - cursor_line).abs() <= 2 && (c as i64 - cursor_col as i64).abs() <= 40,
                None => false,
            };
            self.cursor_x.set_target(tx, now, glide);
            self.cursor_y.set_target(ty, now, glide);
            self.cursor_cell = Some((cursor_line, cursor_col));
            self.blink_epoch = now_i;
        }
        let row = cursor_line + cur as i32;
        let mut needs_frame = false;
        let mut wake: Option<Instant> = resize_wake;
        if show && row >= 0 && row < draw_rows as i32 + 1 {
            let rg = self.remote_grid.as_ref().unwrap();
            let cell_opt = rg.cell(row as usize, cursor_col);
            let wide = cell_opt.is_some_and(|c| Flags::from_bits_truncate(c.flags).contains(Flags::WIDE_CHAR));
            let x = frame.origin.x + px(self.cursor_x.value(now));
            let y = frame.origin.y + px(self.cursor_y.value(now) + cur as f32 * f32::from(line_h));
            let w = if wide { cell_w * 2.0 } else { cell_w };
            needs_frame |= self.cursor_x.running(now) || self.cursor_y.running(now);
            let idle = now_i.saturating_duration_since(self.blink_epoch);
            let blinking = animate && focused && cursor_info.blinking && idle < BLINK_IDLE && self.marked_text.is_none();
            let alpha = if blinking {
                let (a, next) = blink_alpha(idle.as_secs_f32());
                match next {
                    None => wake = Some(now_i + BLINK_FADE_STEP),
                    Some(after) => wake = Some(now_i + Duration::from_secs_f32(after)),
                }
                a
            } else {
                1.0
            };
            if blinking {
                let end = self.blink_epoch + BLINK_IDLE;
                wake = Some(wake.map_or(end, |w| w.min(end)));
            }
            let kind = match (focused, cursor_info.shape) {
                (false, _) => CursorKind::Hollow,
                (true, 1) => CursorKind::Beam,
                (true, 2) => CursorKind::Underline,
                (true, 3) => CursorKind::Hollow,
                (true, _) => CursorKind::Block,
            };
            let ch = (kind == CursorKind::Block)
                .then_some(cell_opt)
                .flatten()
                .filter(|c| !Flags::from_bits_truncate(c.flags).contains(Flags::HIDDEN) && c.c != ' ' && c.c != '\0')
                .map(|c| {
                    let (st, _) = layout::compact_cell_style(c, &rg.overrides, &colors);
                    let mut s = String::new();
                    s.push(c.c);
                    s.push_str(&c.zerowidth);
                    (s, st.bold, st.italic)
                });
            frame.cursor = Some(CursorPaint {
                bounds: Bounds { origin: point(x, y), size: size(w, line_h) },
                kind,
                color: colors.cursor,
                text_color: colors.cursor_text,
                alpha,
                ch,
            });
            if let Some(text) = &self.marked_text {
                frame.ime = Some((text.clone(), point(x, y)));
            }
        }

        // scrollbar
        let total = history + rows;
        let mut bar_bounds = None;
        if history > 0 && !mode.contains(TermMode::ALT_SCREEN) {
            if let Some(until) = self.scrollbar_until {
                if now_i >= until && !self.scrollbar_hover && self.scrollbar_drag.is_none() {
                    self.scrollbar_until = None;
                    self.scrollbar.go(0.0, Duration::from_millis(420), now_i, animate);
                } else if now_i < until {
                    wake = Some(wake.map_or(until, |w: Instant| w.min(until)));
                }
            }
            let track_top = bounds.origin.y + px(6.0);
            let track_h = bounds.size.height - px(12.0);
            let thumb_h = (track_h * (rows as f32 / total as f32)).max(px(28.0)).min(track_h);
            let frac = 1.0 - (p + rows as f32) / total as f32;
            let thumb_y = track_top + (track_h - thumb_h) * (frac / (1.0 - rows as f32 / total as f32).max(1e-6)).clamp(0.0, 1.0);
            let hot = self.scrollbar_hover || self.scrollbar_drag.is_some();
            let w = px(if hot { 8.0 } else { 5.0 });
            let track = Bounds { origin: point(bounds.right() - px(14.0), track_top), size: size(px(14.0), track_h) };
            bar_bounds = Some(track);
            let alpha = self.scrollbar.value(now_i).max(if hot { 1.0 } else { 0.0 });
            if alpha > 0.0 {
                let thumb = Bounds { origin: point(bounds.right() - w - px(3.0), thumb_y), size: size(w, thumb_h) };
                frame.scrollbar = Some((thumb, Hsla { a: if hot { 0.55 } else { 0.38 } * alpha, ..colors.foreground }));
            }
        }

        frame.bell = self.bell.value(now_i);
        needs_frame |= self.scroll.running(now)
            || self.selection_fade.moving(now_i)
            || self.bell.moving(now_i)
            || self.scrollbar.moving(now_i)
            || self.autoscroll != 0.0;
        frame.mouse_cursor = if self.hover.is_some() {
            CursorStyle::PointingHand
        } else if self.scrollbar_hover
            || self.scrollbar_drag.is_some()
            || (mode.intersects(TermMode::MOUSE_MODE) && !window.modifiers().shift)
        {
            CursorStyle::Arrow
        } else {
            CursorStyle::IBeam
        };

        self.geometry = Some(Geometry { bounds, origin: frame.origin, cell, cols: draw_cols, rows: draw_rows, display_offset: cur, scrollbar: bar_bounds });
        if needs_frame {
            window.request_animation_frame();
        } else if let Some(at) = wake {
            self.wake_at_time(at, cx);
        }
        frame
    }

    /// Repaints at `at` (the next blink fade, the scrollbar hiding). One timer at a time.
    fn wake_at_time(&mut self, at: Instant, cx: &mut Context<Self>) {
        if self.wake_at.is_some_and(|w| w <= at && w > Instant::now()) {
            return;
        }
        self.wake_at = Some(at);
        let delay = at.saturating_duration_since(Instant::now());
        self._wake = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                this.wake_at = None;
                cx.notify();
            });
        }));
    }

    // ---- mouse -----------------------------------------------------------------------------------------------------

    /// The grid point under a window position, which half of the cell, and the viewport cell (for mouse reports).
    fn grid_point(&self, pos: Point<Pixels>) -> Option<(GridPoint, Side, (usize, usize))> {
        let g = self.geometry?;
        let fx = f32::from(pos.x - g.origin.x) / f32::from(g.cell.width);
        let fy = f32::from(pos.y - g.origin.y) / f32::from(g.cell.height);
        let col = (fx.floor().max(0.0) as usize).min(g.cols - 1);
        let row = (fy.floor().max(0.0) as usize).min(g.rows - 1);
        let side = if fx - fx.floor() < 0.5 || fx < 0.0 { Side::Left } else { Side::Right };
        let side = if fx >= g.cols as f32 { Side::Right } else { side };
        let line = row as i32 - g.display_offset as i32;
        Some((GridPoint::new(Line(line), Column(col)), side, (col, row)))
    }

    fn mods(m: &Modifiers) -> mouse::Mods {
        mouse::Mods { shift: m.shift, alt: m.alt, ctrl: m.control }
    }

    fn report_mouse(&mut self, button: mouse::Button, kind: mouse::Kind, m: &Modifiers, cell: (usize, usize)) -> bool {
        let mode = self.mode();
        if self.exited.is_some() || !mode.intersects(TermMode::MOUSE_MODE) || m.shift {
            return false;
        }
        if let Some(bytes) = mouse::report(button, kind, Self::mods(m), cell.0, cell.1, mode) {
            self.write(bytes);
        }
        true
    }

    pub(crate) fn mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        self.last_mouse = Some(e.position);
        // the scrollbar
        if e.button == MouseButton::Left
            && let Some(bar) = self.geometry.and_then(|g| g.scrollbar)
            && bar.contains(&e.position)
            && self.scrollbar.value(Instant::now()) > 0.05
        {
            self.scrollbar_drag = Some(0.0);
            self.drag_scrollbar(e.position.y, cx);
            return;
        }
        if e.button == MouseButton::Left && e.modifiers.control && self.hover.is_some() {
            self.open_hover(cx);
            return;
        }
        let Some((pt, side, cell)) = self.grid_point(e.position) else { return };
        let button = match e.button {
            MouseButton::Left => mouse::Button::Left,
            MouseButton::Middle => mouse::Button::Middle,
            MouseButton::Right => mouse::Button::Right,
            _ => return,
        };
        if self.report_mouse(button, mouse::Kind::Press, &e.modifiers, cell) {
            self.mouse_button = Some(button);
            self.last_report_cell = Some(cell);
            return;
        }
        match e.button {
            MouseButton::Right => {
                // copy when there is a selection, else paste (as Windows Terminal does)
                if self.copy(cx) {
                    self.remote_selection = None;
                    if let Some(engine) = &self.engine {
                        engine.term.lock().selection = None;
                    }
                } else {
                    self.paste_clipboard(cx);
                }
                cx.notify();
            }
            MouseButton::Middle => self.paste_clipboard(cx),
            MouseButton::Left => {
                if self.remote_grid.is_some() {
                    let ty = match e.click_count {
                        2 => SelectionType::Semantic,
                        n if n >= 3 => SelectionType::Lines,
                        _ => SelectionType::Simple,
                    };
                    if e.modifiers.shift
                        && ty == SelectionType::Simple
                        && let Some((_, end)) = &mut self.remote_selection
                    {
                        *end = pt;
                        self.drag = Some(Drag { anchor: pt, side, ty, started: true });
                        cx.notify();
                        return;
                    }
                    if ty == SelectionType::Simple {
                        self.remote_selection = None;
                        self.drag = Some(Drag { anchor: pt, side, ty, started: false });
                    } else if ty == SelectionType::Lines {
                        let cols = self.remote_grid.as_ref().map(|g| g.cols.saturating_sub(1)).unwrap_or(0);
                        self.remote_selection = Some((GridPoint::new(pt.line, Column(0)), GridPoint::new(pt.line, Column(cols))));
                        self.drag = Some(Drag { anchor: pt, side, ty, started: true });
                        self.selection_fade = fade_in(cx);
                    } else {
                        self.remote_selection = Some((pt, pt));
                        self.drag = Some(Drag { anchor: pt, side, ty, started: true });
                        self.selection_fade = fade_in(cx);
                    }
                    cx.notify();
                    return;
                }
                let Some(engine) = &self.engine else { return };
                let mut term = engine.term.lock();
                let ty = match e.click_count {
                    2 => SelectionType::Semantic,
                    n if n >= 3 => SelectionType::Lines,
                    _ => SelectionType::Simple,
                };
                if e.modifiers.shift
                    && ty == SelectionType::Simple
                    && let Some(sel) = term.selection.as_mut()
                {
                    sel.update(pt, side);
                    drop(term);
                    self.drag = Some(Drag { anchor: pt, side, ty, started: true });
                    cx.notify();
                    return;
                }
                if ty == SelectionType::Simple {
                    term.selection = None;
                    self.drag = Some(Drag { anchor: pt, side, ty, started: false });
                } else {
                    term.selection = Some(Selection::new(ty, pt, side));
                    self.drag = Some(Drag { anchor: pt, side, ty, started: true });
                    drop(term);
                    self.selection_fade = fade_in(cx);
                }
                cx.notify();
            }
            _ => {}
        }
    }

    pub(crate) fn mouse_move(&mut self, e: &MouseMoveEvent, hovered: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.last_mouse = Some(e.position);
        if self.scrollbar_drag.is_some() {
            if e.pressed_button == Some(MouseButton::Left) {
                self.drag_scrollbar(e.position.y, cx);
            } else {
                self.scrollbar_drag = None;
                cx.notify();
            }
            return;
        }
        let bar_hover = hovered && self.geometry.and_then(|g| g.scrollbar).is_some_and(|b| b.contains(&e.position)) && self.history() > 0;
        if bar_hover != self.scrollbar_hover {
            self.scrollbar_hover = bar_hover;
            if bar_hover {
                self.show_scrollbar();
            }
            cx.notify();
        }
        let Some((pt, side, cell)) = self.grid_point(e.position) else { return };

        // reports for programs that track the mouse
        if let Some(button) = self.mouse_button
            && e.pressed_button.is_some()
        {
            if self.last_report_cell != Some(cell) {
                self.last_report_cell = Some(cell);
                self.report_mouse(button, mouse::Kind::Motion, &e.modifiers, cell);
            }
            return;
        }
        if hovered && e.pressed_button.is_none() && self.mode().contains(TermMode::MOUSE_MOTION) && !e.modifiers.shift
            && self.last_report_cell != Some(cell) {
                self.last_report_cell = Some(cell);
                self.report_mouse(mouse::Button::None, mouse::Kind::Motion, &e.modifiers, cell);
            }

        // selection drag
        if e.pressed_button == Some(MouseButton::Left)
            && let Some(drag) = &mut self.drag
        {
            if self.remote_grid.is_some() {
                if !drag.started {
                    if pt == drag.anchor && side == drag.side {
                        return;
                    }
                    drag.started = true;
                    self.selection_fade = fade_in(cx);
                }
                let anchor = drag.anchor;
                self.remote_selection = Some((anchor, pt));
                let g = self.geometry.unwrap();
                let top = g.bounds.top() + px(PAD_Y);
                let bottom = g.bounds.bottom() - px(PAD_Y);
                self.autoscroll = if e.position.y < top {
                    (f32::from(top - e.position.y) / 4.0).clamp(1.0, 40.0)
                } else if e.position.y > bottom {
                    -(f32::from(e.position.y - bottom) / 4.0).clamp(1.0, 40.0)
                } else {
                    0.0
                };
                cx.notify();
                return;
            }
            if let Some(engine) = &self.engine {
                let mut term = engine.term.lock();
                if !drag.started {
                    if pt == drag.anchor && side == drag.side {
                        return;
                    }
                    term.selection = Some(Selection::new(drag.ty, drag.anchor, drag.side));
                    drag.started = true;
                    self.selection_fade = fade_in(cx);
                }
                if let Some(sel) = term.selection.as_mut() {
                    sel.update(pt, side);
                }
                drop(term);
                // past the top or bottom edge: scroll while held there
                let g = self.geometry.unwrap();
                let top = g.bounds.top() + px(PAD_Y);
                let bottom = g.bounds.bottom() - px(PAD_Y);
                self.autoscroll = if e.position.y < top {
                    (f32::from(top - e.position.y) / 4.0).clamp(1.0, 40.0)
                } else if e.position.y > bottom {
                    -(f32::from(e.position.y - bottom) / 4.0).clamp(1.0, 40.0)
                } else {
                    0.0
                };
                cx.notify();
                return;
            }
        }

        // links under ctrl
        self.ctrl_held = e.modifiers.control;
        if hovered {
            self.update_hover(window, cx);
        } else if self.hover.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn mouse_up(&mut self, e: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.autoscroll = 0.0;
        if self.scrollbar_drag.take().is_some() {
            self.show_scrollbar();
            cx.notify();
            return;
        }
        if let Some(button) = self.mouse_button.take() {
            if let Some((_, _, cell)) = self.grid_point(e.position) {
                self.report_mouse(button, mouse::Kind::Release, &e.modifiers, cell);
            }
            return;
        }
        if let Some(drag) = self.drag.take()
            && drag.started
            && Settings::get(cx).copy_on_select
        {
            self.copy(cx);
        }
    }

    pub(crate) fn scroll_wheel(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(g) = self.geometry else { return };
        let (lines, precise) = match e.delta {
            ScrollDelta::Lines(d) => (d.y, d.y.fract() != 0.0),
            ScrollDelta::Pixels(d) => (f32::from(d.y) / f32::from(g.cell.height), true),
        };
        if lines == 0.0 {
            return;
        }
        let mode = self.mode();
        // ctrl+wheel: this terminal's font size
        if e.modifiers.control && !mode.intersects(TermMode::MOUSE_MODE) {
            self.wheel_rest += lines;
            let steps = self.wheel_rest.trunc();
            if steps != 0.0 {
                self.wheel_rest -= steps;
                let size = self.font_size(cx) + steps;
                self.set_font_size(Some(size), cx);
            }
            return;
        }
        // programs that take the mouse get wheel reports, full-screen programs without it get arrows
        let reports = mode.intersects(TermMode::MOUSE_MODE) && !e.modifiers.shift;
        let alt_scroll = mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) && !e.modifiers.shift;
        if (reports || alt_scroll) && self.exited.is_none() {
            self.wheel_rest += lines;
            let whole = self.wheel_rest.trunc() as i32;
            if whole == 0 {
                return;
            }
            self.wheel_rest -= whole as f32;
            if reports {
                // every line of a fast flick in one write (full-screen TUIs scroll by these reports)
                let cell = self.grid_point(e.position).map(|x| x.2).unwrap_or((0, 0));
                let button = if whole > 0 { mouse::Button::WheelUp } else { mouse::Button::WheelDown };
                let mut bytes = Vec::new();
                for _ in 0..whole.unsigned_abs().min(30) {
                    if let Some(b) = mouse::report(button, mouse::Kind::Press, Self::mods(&e.modifiers), cell.0, cell.1, mode) {
                        bytes.extend(b);
                    }
                }
                self.write(bytes);
            } else {
                self.write(mouse::alternate_scroll(whole.clamp(-10, 10), mode));
            }
            return;
        }
        if mode.contains(TermMode::ALT_SCREEN) {
            return;
        }
        self.scroll_by(lines, !precise, cx);
    }

    fn drag_scrollbar(&mut self, y: Pixels, cx: &mut Context<Self>) {
        let Some(g) = self.geometry else { return };
        let Some(bar) = g.scrollbar else { return };
        let history = self.history() as f32;
        let frac = (f32::from(y - bar.top()) / f32::from(bar.size.height)).clamp(0.0, 1.0);
        let lines = (1.0 - frac) * history;
        let now = self.clock.now();
        self.scroll = Motion::at(SCROLL_SPRING, self.scroll.value(now));
        self.scroll.set_target(lines, now, tyrus_ui::motion::animate(cx));
        self.show_scrollbar();
        cx.notify();
    }

    pub(crate) fn modifiers_changed(&mut self, m: Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        if m.control != self.ctrl_held {
            self.ctrl_held = m.control;
            self.update_hover(window, cx);
        }
        // the mouse pointer changes with shift in programs that take the mouse
        cx.notify();
    }

    /// Finds the link under the mouse while ctrl is held.
    fn update_hover(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let found = if self.ctrl_held { self.link_at_mouse() } else { None };
        let changed = match (&found, &self.hover) {
            (None, None) => false,
            (Some(a), Some(b)) => a.start != b.start || a.end != b.end,
            _ => true,
        };
        if changed {
            self.hover = found;
            cx.notify();
        }
    }

    fn link_at_mouse(&mut self) -> Option<HoverLink> {
        let pos = self.last_mouse?;
        let (pt, _, (col, row)) = self.grid_point(pos)?;
        if let Some(rg) = &self.remote_grid {
            let line_cells = rg.lines.get(row)?;
            if let Some(uri) = line_cells.get(col).and_then(|c| c.hyperlink.as_deref()) {
                let mut s_col = col;
                let mut e_col = col;
                while s_col > 0 && line_cells.get(s_col - 1).and_then(|c| c.hyperlink.as_deref()) == Some(uri) {
                    s_col -= 1;
                }
                while e_col + 1 < line_cells.len() && line_cells.get(e_col + 1).and_then(|c| c.hyperlink.as_deref()) == Some(uri) {
                    e_col += 1;
                }
                return Some(HoverLink {
                    start: GridPoint::new(pt.line, Column(s_col)),
                    end: GridPoint::new(pt.line, Column(e_col)),
                    target: LinkTarget::Url(uri.to_string()),
                });
            }
            let mut chars = Vec::with_capacity(rg.cols);
            let mut cells = Vec::with_capacity(rg.cols);
            let blank = tyrus_proto::CompactCell::blank();
            for c in 0..rg.cols {
                let cell = line_cells.get(c).unwrap_or(&blank);
                let flags = Flags::from_bits_truncate(cell.flags);
                if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    continue;
                }
                chars.push(if cell.c == '\0' { ' ' } else { cell.c });
                cells.push(GridPoint::new(pt.line, Column(c)));
            }
            let at = cells.iter().position(|c| *c == pt)?;
            let (candidate, range) = links::find(&chars, at)?;
            let token: String = chars[range.clone()].iter().collect();
            let target = match &self.hover_cache {
                Some((t, result)) if *t == token => result.clone(),
                _ => {
                    let result = match candidate {
                        Candidate::Url(u) => Some(LinkTarget::Url(u)),
                        Candidate::Path(p) => links::resolve_path(&p, self.cwd.as_deref()).map(LinkTarget::Path),
                    };
                    self.hover_cache = Some((token, result.clone()));
                    result
                }
            }?;
            return Some(HoverLink { start: cells[range.start], end: cells[range.end - 1], target });
        }
        let engine = self.engine.as_ref()?;
        let term = engine.term.lock();
        let grid = term.grid();
        if pt.line < grid.topmost_line() || pt.line > grid.bottommost_line() {
            return None;
        }
        let cols = grid.columns();
        // an OSC 8 hyperlink
        if let Some(link) = grid[pt].hyperlink() {
            let id = link.clone();
            let (mut s, mut e) = (pt, pt);
            while s.column.0 > 0 && grid[GridPoint::new(s.line, s.column - 1)].hyperlink().as_ref() == Some(&id) {
                s.column -= 1;
            }
            while e.column.0 + 1 < cols && grid[GridPoint::new(e.line, e.column + 1)].hyperlink().as_ref() == Some(&id) {
                e.column += 1;
            }
            return Some(HoverLink { start: s, end: e, target: LinkTarget::Url(link.uri().to_string()) });
        }
        // the logical line around the point (rows joined by wrapping), as characters with their cells
        let mut first = pt.line;
        while first > grid.topmost_line() && first.0 > pt.line.0 - 4 {
            if !grid[GridPoint::new(first - 1, Column(cols - 1))].flags.contains(Flags::WRAPLINE) {
                break;
            }
            first -= 1;
        }
        let mut chars = Vec::with_capacity(cols * 2);
        let mut cells = Vec::with_capacity(cols * 2);
        let mut line = first;
        loop {
            for c in 0..cols {
                let cell = &grid[GridPoint::new(line, Column(c))];
                if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    continue;
                }
                chars.push(if cell.c == '\0' { ' ' } else { cell.c });
                cells.push(GridPoint::new(line, Column(c)));
            }
            let wraps = grid[GridPoint::new(line, Column(cols - 1))].flags.contains(Flags::WRAPLINE);
            if !wraps || line >= grid.bottommost_line() || line.0 > pt.line.0 + 4 {
                break;
            }
            line += 1;
        }
        drop(term);
        let at = cells
            .iter()
            .position(|c| *c == pt)
            .or_else(|| cells.iter().position(|c| c.line == pt.line && c.column.0 + 1 == pt.column.0))?;
        let (candidate, range) = links::find(&chars, at)?;
        let token: String = chars[range.clone()].iter().collect();
        let target = match &self.hover_cache {
            Some((t, result)) if *t == token => result.clone(),
            _ => {
                let result = match candidate {
                    Candidate::Url(u) => Some(LinkTarget::Url(u)),
                    Candidate::Path(p) => links::resolve_path(&p, self.cwd.as_deref()).map(LinkTarget::Path),
                };
                self.hover_cache = Some((token, result.clone()));
                result
            }
        }?;
        let end = cells[range.end - 1];
        Some(HoverLink { start: cells[range.start], end, target })
    }

    fn open_hover(&mut self, cx: &mut Context<Self>) {
        let Some(h) = self.hover.clone() else { return };
        match h.target {
            LinkTarget::Url(u) => cx.open_url(&u),
            LinkTarget::Path(p) => cx.emit(TerminalEvent::OpenPath(p)),
        }
    }

    // ---- keyboard --------------------------------------------------------------------------------------------------

    fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &e.keystroke;
        let m = ks.modifiers;
        let key = ks.key.as_str();
        let plain = !m.control && !m.alt && !m.shift && !m.platform;
        let ctrl_only = m.control && !m.alt && !m.shift && !m.platform;
        let ctrl_shift = m.control && m.shift && !m.alt && !m.platform;

        if self.find.is_some() {
            if self.find_key(e, cx) {
                cx.stop_propagation();
            }
            return;
        }
        if self.exited.is_some() {
            match key {
                "enter" if plain => {
                    self.restart(cx);
                    cx.stop_propagation();
                }
                "w" if ctrl_only => {
                    // the app's close-pane action, found by name so this crate does not depend on the app
                    if let Ok(action) = cx.build_action("tyrus::ClosePane", None) {
                        window.dispatch_action(action, cx);
                    }
                    cx.stop_propagation();
                }
                _ => {}
            }
            return;
        }

        let alt_screen = self.mode().contains(TermMode::ALT_SCREEN);
        let handled = match key {
            "c" if ctrl_only && self.has_selection() => {
                self.copy(cx);
                self.remote_selection = None;
                if let Some(engine) = &self.engine {
                    engine.term.lock().selection = None;
                }
                cx.notify();
                true
            }
            "insert" if ctrl_only => {
                self.copy(cx);
                true
            }
            "insert" if m.shift && !m.control && !m.alt => {
                self.paste_clipboard(cx);
                true
            }
            "pageup" if m.shift && !m.control && !m.alt && !alt_screen => {
                let page = self.page_lines();
                self.scroll_by(page, true, cx);
                true
            }
            "pagedown" if m.shift && !m.control && !m.alt && !alt_screen => {
                let page = self.page_lines();
                self.scroll_by(-page, true, cx);
                true
            }
            "home" if ctrl_shift && !alt_screen => {
                let max = self.history() as f32;
                self.scroll_to(max, cx);
                true
            }
            "end" if ctrl_shift && !alt_screen => {
                self.scroll_to(0.0, cx);
                true
            }
            _ => false,
        };
        if handled {
            cx.stop_propagation();
            return;
        }
        let event = if e.is_held { keys::KeyEvent::Repeat } else { keys::KeyEvent::Press };
        if let Some(bytes) = keys::encode_event(ks, self.mode(), self.win32_input(), event) {
            if !self.keys_down.contains(&ks.key) {
                self.keys_down.push(ks.key.clone());
            }
            self.marked_text = None;
            self.input(bytes, cx);
            cx.stop_propagation();
        }
    }

    /// Releases matter to programs that asked for them (kitty event reporting) and to ConPTY's win32-input-mode.
    fn key_up(&mut self, e: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.keys_down.iter().position(|k| *k == e.keystroke.key) else { return };
        self.keys_down.swap_remove(i);
        if self.find.is_some() || self.exited.is_some() {
            return;
        }
        if let Some(bytes) = keys::encode_event(&e.keystroke, self.mode(), self.win32_input(), keys::KeyEvent::Release) {
            self.write(bytes);
            cx.stop_propagation();
        }
    }

    fn win32_input(&self) -> bool {
        if let Some(rg) = &self.remote_grid {
            return rg.win32_input;
        }
        self.engine.as_ref().is_some_and(|e| e.shared.win32_input.load(std::sync::atomic::Ordering::Relaxed))
    }

    // ---- find ------------------------------------------------------------------------------------------------------

    fn find_key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let ks = &e.keystroke;
        let m = ks.modifiers;
        match ks.key.as_str() {
            "escape" => self.close_find(cx),
            "enter" | "f3" => self.find_step(if m.shift { Direction::Right } else { Direction::Left }, cx),
            "backspace" => {
                let mut q = self.find.as_ref().map(|f| f.query.clone()).unwrap_or_default();
                if m.control {
                    q.clear();
                } else {
                    q.pop();
                }
                self.set_find_query(q, cx);
            }
            "up" => self.find_step(Direction::Right, cx),
            "down" => self.find_step(Direction::Left, cx),
            // plain characters come through the input handler
            _ => return m.control || m.alt,
        }
        true
    }

    /// The paste action: the clipboard's first line goes into find while it is open, else all of it to the program.
    fn paste_action(&mut self, cx: &mut Context<Self>) {
        if self.find.is_some() {
            if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                let mut q = self.find.as_ref().map(|f| f.query.clone()).unwrap_or_default();
                q.push_str(text.lines().next().unwrap_or(""));
                self.set_find_query(q, cx);
            }
        } else if self.exited.is_none() {
            self.paste_clipboard(cx);
        }
    }

    fn set_find_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.find_gen += 1;
        let generation = self.find_gen;
        let Some(find) = &mut self.find else { return };
        find.query = query;
        find.generation = generation;
        find.current = None;
        find.regex = if find.query.is_empty() { None } else { RegexSearch::new(&escape_regex(&find.query)).ok() };
        find.missing = false;
        // search from the bottom up: the newest output first
        self.find_from_bottom(cx);
        cx.notify();
    }

    fn find_from_bottom(&mut self, cx: &mut Context<Self>) {
        if let Some(remote) = &self.remote
            && let Some(rg) = &self.remote_grid
        {
            let query = self.find.as_ref().map(|f| f.query.clone()).unwrap_or_default();
            if query.is_empty() {
                self.remote_find_current = None;
                self.remote_find_visible.clear();
                return;
            }
            self.remote_req_seq += 1;
            let req_id = self.remote_req_seq;
            let vtop = -(rg.display_offset as i32);
            remote.search(
                req_id,
                query,
                (rg.rows as i32).saturating_sub(1),
                rg.cols.saturating_sub(1) as u16,
                false,
                Some(vtop),
                Some(rg.rows),
            );
            return;
        }
        let Some(engine) = &self.engine else { return };
        let Some(find) = &mut self.find else { return };
        let Some(regex) = &mut find.regex else { return };
        let term = engine.term.lock();
        let origin = GridPoint::new(term.grid().bottommost_line(), term.grid().last_column());
        let found = term.search_next(regex, origin, Direction::Left, Side::Right, None);
        drop(term);
        find.missing = found.is_none();
        find.current = found;
        self.reveal_match(cx);
    }

    fn find_step(&mut self, dir: Direction, cx: &mut Context<Self>) {
        if let Some(remote) = &self.remote
            && let Some(rg) = &self.remote_grid
        {
            let query = self.find.as_ref().map(|f| f.query.clone()).unwrap_or_default();
            if query.is_empty() {
                return;
            }
            let forward = dir == Direction::Right;
            let (from_line, from_col) = match self.remote_find_current {
                Some(cur) if forward => (cur.end_line, cur.end_col.saturating_add(1)),
                Some(cur) => (cur.start_line, cur.start_col.saturating_sub(1)),
                None => ((rg.rows as i32).saturating_sub(1), rg.cols.saturating_sub(1) as u16),
            };
            self.remote_req_seq += 1;
            let req_id = self.remote_req_seq;
            let vtop = -(rg.display_offset as i32);
            remote.search(req_id, query, from_line, from_col, forward, Some(vtop), Some(rg.rows));
            return;
        }
        let Some(engine) = &self.engine else { return };
        let Some(find) = &mut self.find else { return };
        let Some(regex) = &mut find.regex else { return };
        let term = engine.term.lock();
        let found = match &find.current {
            Some(cur) => {
                let origin = match dir {
                    Direction::Left => cur.start().sub(&*term, alacritty_terminal::index::Boundary::None, 1),
                    Direction::Right => cur.end().add(&*term, alacritty_terminal::index::Boundary::None, 1),
                };
                term.search_next(regex, origin, dir, if dir == Direction::Left { Side::Right } else { Side::Left }, None)
            }
            None => {
                let origin = GridPoint::new(term.grid().bottommost_line(), term.grid().last_column());
                term.search_next(regex, origin, Direction::Left, Side::Right, None)
            }
        };
        drop(term);
        find.missing = found.is_none();
        if found.is_some() {
            find.current = found;
        }
        self.reveal_match(cx);
        cx.notify();
    }

    /// Scrolls so the current match is on screen (centred when it was not).
    fn reveal_match(&mut self, cx: &mut Context<Self>) {
        let line = self
            .remote_find_current
            .map(|m| m.start_line)
            .or_else(|| self.find.as_ref().and_then(|f| f.current.as_ref()).map(|m| m.start().line.0));
        let Some(line) = line else { return };
        let Some(g) = self.geometry else { return };
        let d = self.scroll.target().round() as i32;
        let top = -d;
        let bottom = top + g.rows as i32 - 1;
        if line >= top && line <= bottom {
            return;
        }
        let want = (-line + g.rows as i32 / 2).max(0) as f32;
        self.scroll_to(want, cx);
    }

    // ---- rendering helpers -----------------------------------------------------------------------------------------

    fn render_exit_overlay(&self, v: f32, cx: &App) -> AnyElement {
        let theme = Theme::get(cx);
        let p = theme.palette();
        let message = match (&self.spawn_error, self.exited) {
            (Some(err), _) => format!(
                "{}: {err}",
                tyrus_ui::i18n::fill(t!("Could not start {shell}"), &[("shell", self.shell.as_ref().map(|s| s.name.as_str()).unwrap_or("shell"))])
            ),
            (None, Some(Some(code))) => tyrus_ui::i18n::fill(t!("Process exited with code {code}"), &[("code", &code.to_string())]),
            _ => t!("Process exited").to_string(),
        };
        let ok = self.spawn_error.is_none() && matches!(self.exited, Some(Some(0)) | Some(None));
        let dot = if ok { p.accent } else { p.danger };
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(18.0 + 14.0 * v - 14.0))
            .flex()
            .justify_center()
            .opacity(v.clamp(0.0, 1.0))
            .child(
                div()
                    .id("exit-card")
                    .occlude()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .rounded_full()
                    .bg(p.card_bg)
                    .border_1()
                    .border_color(p.border)
                    .shadow_lg()
                    .text_size(px(12.5))
                    .font_family(theme.fonts.ui_family.clone())
                    .text_color(p.text)
                    .child(div().size(px(7.0)).rounded_full().bg(dot))
                    .child(message)
                    .child(div().w(px(1.0)).h(px(14.0)).bg(p.divider))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_color(p.text_secondary)
                            .child(tyrus_ui::widgets::kbd_hint("enter"))
                            .child(t!("Restart")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_color(p.text_secondary)
                            .child(tyrus_ui::widgets::kbd_hint("ctrl-w"))
                            .child(t!("Close")),
                    ),
            )
            .into_any_element()
    }

    fn render_find_bar(&self, v: f32, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx);
        let p = *theme.palette();
        let ui_font = theme.fonts.ui_family.clone();
        let mono = theme.fonts.mono(FontWeight::NORMAL, FontStyle::Normal);
        let (query, missing) = self.find.as_ref().map(|f| (f.query.clone(), f.missing)).unwrap_or_default();
        let empty = query.is_empty();
        div()
            .absolute()
            .top(px(10.0 * v - 10.0 + 8.0))
            .right(px(16.0))
            .opacity(v.clamp(0.0, 1.0))
            .child(
                div()
                    .id("find-bar")
                    .occlude()
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl_3()
                    .pr_1()
                    .py_1()
                    .min_w(px(260.0))
                    .rounded_lg()
                    .bg(p.card_bg)
                    .border_1()
                    .border_color(if missing && !empty { p.danger } else { p.border })
                    .shadow_lg()
                    .text_size(px(12.5))
                    .font_family(ui_font)
                    .child(tyrus_ui::icons::icon(tyrus_ui::icons::names::SEARCH, px(14.0), p.text_tertiary))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .px_1()
                            .font(mono)
                            .text_color(if empty { p.text_tertiary } else { p.text })
                            .when(empty, |d| d.child(t!("Find")))
                            .when(!empty, |d| d.child(query.clone()))
                            .child(div().w(px(1.5)).h(px(14.0)).ml(px(1.0)).bg(p.accent)),
                    )
                    .when(missing && !empty, |d| d.child(div().text_color(p.danger).px_1().child(t!("No results"))))
                    .child(
                        tyrus_ui::widgets::icon_button("find-prev", gpui_kit::assets::IconName::ChevronUp)
                            .tooltip(t!("Previous match"))
                            .keys("shift-enter")
                            .on_click(cx.listener(|this, _, _, cx| this.find_step(Direction::Right, cx))),
                    )
                    .child(
                        tyrus_ui::widgets::icon_button("find-next", gpui_kit::assets::IconName::ChevronDown)
                            .tooltip(t!("Next match"))
                            .keys("enter")
                            .on_click(cx.listener(|this, _, _, cx| this.find_step(Direction::Left, cx))),
                    )
                    .child(
                        tyrus_ui::widgets::icon_button("find-close", tyrus_ui::icons::names::CLOSE)
                            .tooltip(t!("Close find"))
                            .keys("escape")
                            .on_click(cx.listener(|this, _, _, cx| this.close_find(cx))),
                    ),
            )
            .into_any_element()
    }
}

fn settings_cursor(s: &Settings) -> TermCursorStyle {
    let shape = match s.cursor_style.as_str() {
        "block" => CursorShape::Block,
        "underline" => CursorShape::Underline,
        _ => CursorShape::Beam,
    };
    TermCursorStyle { shape, blinking: s.cursor_blink }
}

fn is_wsl_shell(shell: &ShellProfile) -> bool {
    shell.id == "wsl" || shell.id.starts_with("wsl:")
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}

fn fade_in(cx: &App) -> Fade {
    let now = Instant::now();
    let mut f = Fade::at(0.0, now);
    f.go(1.0, Duration::from_millis(140), now, tyrus_ui::motion::animate(cx));
    f
}

/// The blink's opacity `t` seconds after the last keystroke, and how long it stays as it is (`None`: it is fading,
/// so every frame is needed).
pub(crate) fn blink_alpha(t: f32) -> (f32, Option<f32>) {
    let period = BLINK_ON + BLINK_FADE + BLINK_OFF + BLINK_FADE;
    let x = t % period;
    let smooth = |u: f32| u * u * (3.0 - 2.0 * u);
    if x < BLINK_ON {
        (1.0, Some(BLINK_ON - x))
    } else if x < BLINK_ON + BLINK_FADE {
        (1.0 - smooth((x - BLINK_ON) / BLINK_FADE), None)
    } else if x < BLINK_ON + BLINK_FADE + BLINK_OFF {
        (0.0, Some(BLINK_ON + BLINK_FADE + BLINK_OFF - x))
    } else {
        (smooth((x - BLINK_ON - BLINK_FADE - BLINK_OFF) / BLINK_FADE), None)
    }
}

/// Escapes regex syntax so the find query matches literally.
pub(crate) fn escape_regex(q: &str) -> String {
    let mut out = String::with_capacity(q.len() * 2);
    for c in q.chars() {
        if "\\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The cells from `start` to `end` (grid points) as (row, col, cells) on screen rows.
fn push_cells(out: &mut Vec<(u16, u16, u16, bool)>, start: &GridPoint, end: &GridPoint, d: usize, rows: usize, cols: usize, flag: bool) {
    for line in start.line.0..=end.line.0 {
        let row = line + d as i32;
        if row < 0 || row >= rows as i32 {
            continue;
        }
        let c0 = if line == start.line.0 { start.column.0 } else { 0 };
        let c1 = if line == end.line.0 { end.column.0 } else { cols - 1 };
        if c1 >= c0 {
            out.push((row as u16, c0 as u16, (c1 - c0 + 1) as u16, flag));
        }
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(&mut self, range: Range<usize>, adjusted: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        let text = self.marked_text.clone().unwrap_or_default();
        let units: Vec<u16> = text.encode_utf16().collect();
        let range = range.start.min(units.len())..range.end.min(units.len());
        *adjusted = Some(range.clone());
        Some(String::from_utf16_lossy(&units[range]))
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        let len = self.marked_text.as_ref().map(|t| t.encode_utf16().count()).unwrap_or(0);
        Some(UTF16Selection { range: len..len, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_text.as_ref().map(|t| 0..t.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked_text = None;
        cx.notify();
    }

    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.marked_text = None;
        if text.is_empty() {
            cx.notify();
            return;
        }
        if self.find.is_some() {
            let mut q = self.find.as_ref().map(|f| f.query.clone()).unwrap_or_default();
            q.push_str(text);
            self.set_find_query(q, cx);
            return;
        }
        if self.exited.is_some() {
            return;
        }
        self.input(text.as_bytes().to_vec(), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked_text = (!text.is_empty()).then(|| text.to_string());
        self.blink_epoch = Instant::now();
        cx.notify();
    }

    fn bounds_for_range(&mut self, _: Range<usize>, _: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        // the IME's candidate window goes under the cursor
        let g = self.geometry?;
        let (line, col) = self.cursor_cell?;
        let row = line + g.display_offset as i32;
        Some(Bounds {
            origin: point(g.origin.x + g.cell.width * col as f32, g.origin.y + g.cell.height * row as f32),
            size: g.cell,
        })
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.clock.tick(Instant::now());
        let now = self.clock.now();
        let theme = Theme::get(cx);
        let bg = theme.terminal_background();
        let overlay_v = self.overlay.value(now);
        let find_v = self.find_anim.value(now);
        if self.overlay.running(now) || self.find_anim.running(now) {
            window.request_animation_frame();
        }
        let view = cx.entity();
        let show_overlay = (self.exited.is_some() || self.spawn_error.is_some()) && overlay_v > 0.01
            || self.overlay.target() > 0.0 && self.exited.is_some();
        div()
            .id("terminal")
            .key_context(if self.mode().contains(TermMode::ALT_SCREEN) { "Terminal AltScreen" } else { crate::KEY_CONTEXT })
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(bg)
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(Self::key_up))
            .on_action(cx.listener(|this, _: &actions::Copy, _, cx| {
                this.copy(cx);
            }))
            .on_action(cx.listener(|this, _: &actions::Paste, _, cx| this.paste_action(cx)))
            .on_action(cx.listener(|this, _: &actions::Clear, _, cx| this.clear(cx)))
            .on_action(cx.listener(|this, _: &actions::Find, _, cx| this.toggle_find(cx)))
            .on_action(cx.listener(|this, _: &actions::SelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(|this, _: &actions::ScrollToTop, _, cx| {
                let max = this.history() as f32;
                this.scroll_to(max, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::ScrollToBottom, _, cx| this.scroll_to(0.0, cx)))
            .on_action(cx.listener(|this, _: &actions::Restart, _, cx| this.restart(cx)))
            .child(TerminalElement::new(view, self.focus_handle.clone()))
            .when(show_overlay, |d| d.child(self.render_exit_overlay(overlay_v, cx)))
            .when(find_v > 0.01 || self.find.is_some(), |d| d.child(self.render_find_bar(find_v, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::{blink_alpha, escape_regex};

    #[test]
    fn the_blink_holds_then_fades_softly() {
        assert_eq!(blink_alpha(0.0).0, 1.0);
        assert!(blink_alpha(0.0).1.is_some(), "no frames while it is fully on");
        let (mid, next) = blink_alpha(0.55 + 0.08);
        assert!(mid > 0.2 && mid < 0.8 && next.is_none());
        assert_eq!(blink_alpha(0.8).0, 0.0);
        let (a, _) = blink_alpha(1.15 + 0.01);
        assert!(a > 0.99 || a < 0.1);
    }

    #[test]
    fn find_queries_match_literally() {
        assert_eq!(escape_regex("a.b(c)"), "a\\.b\\(c\\)");
        assert_eq!(escape_regex("C:\\x"), "C:\\\\x");
    }
}
