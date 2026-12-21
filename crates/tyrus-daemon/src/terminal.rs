//! One managed terminal inside `tyrus-daemon`: owns the single `Engine` (`Term` + PTY/ConPTY),
//! OSC 7501 status store, monotonic `output_seq`, recent clean-output ring for `read --since` and
//! `wait --match`, event-driven waiters, and attached GUI viewport streams.

use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use alacritty_terminal::event::Event;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{ClearMode, CursorStyle, Handler};
use futures::StreamExt as _;
use tyrus_engine::engine::{Engine, EngineEvent, GridSize, Launch};
use tyrus_engine::shells::{ShellProfile, is_wsl_linux_path, launch_command, pick_shell};
use tyrus_engine::status::Store as StatusStore;
use tyrus_proto::{
    Frame, PaletteRgb, ReadResult, Response, StatusKind, TerminalEventMsg, TerminalInfo, WaitCondition, WaitResult,
    WorkspaceEvent,
};

use crate::grid_extract;

/// Cap on the per-terminal delta text ring buffer (256 KiB max when active, 0 bytes when idle).
const MAX_RING_BYTES: usize = 256 * 1024;

/// A pending `wait` call blocked on a channel (zero polling CPU).
pub struct Waiter {
    pub until: Vec<WaitCondition>,
    pub pattern: Option<String>,
    pub since_seq: u64,
    pub tail_lines: usize,
    pub tx: Sender<WaitResult>,
}

/// Outbound messages to an attached GUI viewer.
pub enum ViewerMsg {
    Viewport(tyrus_proto::ViewportFrame),
    Response(Response),
}

pub struct Viewer {
    pub viewer_id: u64,
    pub tx: Sender<ViewerMsg>,
    pub display_offset: usize,
    pub rows: usize,
}

pub struct SpawnParams {
    pub id: u32,
    pub session: String,
    pub name: Option<String>,
    pub shell: Option<String>,
    pub cwd: Option<PathBuf>,
    pub command: Option<Vec<String>>,
    pub cols: u16,
    pub rows: u16,
    pub cell_px: (u16, u16),
    pub scrollback: usize,
    pub env: Vec<(String, String)>,
    pub theme: Option<PaletteRgb>,
}

pub struct ManagedTerminal {
    pub id: u32,
    pub session: String,
    pub name: Option<String>,
    pub shell: ShellProfile,
    pub custom_command: Option<Vec<String>>,
    pub title: String,
    pub cwd: Option<PathBuf>,
    pub engine: Engine,
    pub status: StatusStore,
    pub output_seq: u64,
    pub last_output_at: Instant,
    pub exited: Option<Option<i32>>,
    pub scrollback: usize,
    pub cursor_shape: u8,
    pub cursor_blinking: bool,
    pub theme: Option<PaletteRgb>,
    pub extra_env: Vec<(String, String)>,

    /// Recent clean output snapshots indexed by `output_seq` (for `read --since` and `wait --match`).
    ring: VecDeque<(u64, String)>,
    ring_bytes: usize,
    last_snapshot_tail: String,

    pub waiters: Vec<Waiter>,
    pub viewers: Vec<Viewer>,
    next_viewer_id: u64,
}

impl ManagedTerminal {
    pub fn spawn(
        params: SpawnParams,
        broadcast: Arc<dyn Fn(WorkspaceEvent) + Send + Sync>,
    ) -> io::Result<Arc<Mutex<Self>>> {
        let shell = params
            .shell
            .as_deref()
            .and_then(pick_shell)
            .or_else(|| pick_shell(""))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no shell found on this system"))?;

        let cwd = params.cwd.or_else(dirs::home_dir);
        let size = GridSize { cols: params.cols.max(2) as usize, rows: params.rows.max(1) as usize };
        let launch = build_launch(
            params.id,
            &params.session,
            &shell,
            cwd.as_deref(),
            params.command.as_deref(),
            params.scrollback,
            CursorStyle::default(),
            &params.env,
        );
        let (engine, rx) = Engine::spawn(&launch, size, params.cell_px, params.theme)?;

        let title = shell.name.clone();
        let term = Arc::new(Mutex::new(Self {
            id: params.id,
            session: params.session,
            name: params.name,
            shell,
            custom_command: params.command,
            title,
            cwd,
            engine,
            status: StatusStore::default(),
            output_seq: 0,
            last_output_at: Instant::now(),
            exited: None,
            scrollback: params.scrollback,
            cursor_shape: 1,
            cursor_blinking: true,
            theme: params.theme,
            extra_env: params.env,
            ring: VecDeque::new(),
            ring_bytes: 0,
            last_snapshot_tail: String::new(),
            waiters: Vec::new(),
            viewers: Vec::new(),
            next_viewer_id: 1,
        }));

        spawn_event_pump(term.clone(), rx, broadcast);
        Ok(term)
    }

    pub fn info(&self, caller_id: Option<u32>) -> TerminalInfo {
        let size = self.engine.size();
        let status = self.status.summary_info();
        let alt_screen = self.engine.term.lock().mode().contains(TermMode::ALT_SCREEN);
        let busy = self.exited.is_none()
            && (matches!(status.state, StatusKind::Working | StatusKind::Waiting)
                || alt_screen
                || (self.output_seq > 0 && self.last_output_at.elapsed() < Duration::from_secs(3)));
        TerminalInfo {
            id: self.id,
            name: self.name.clone(),
            title: self.title.clone(),
            cwd: self.cwd.as_ref().map(|p| p.to_string_lossy().into_owned()),
            shell_id: self.shell.id.clone(),
            shell_name: self.shell.name.clone(),
            cols: size.cols as u16,
            rows: size.rows as u16,
            status,
            output_seq: self.output_seq,
            busy,
            exited: self.exited,
            is_self: caller_id == Some(self.id),
            pane: None,
            visible: false,
            focused: false,
        }
    }

    pub fn add_viewer(&mut self, tx: Sender<ViewerMsg>, display_offset: usize, rows: usize) -> u64 {
        let vid = self.next_viewer_id;
        self.next_viewer_id += 1;
        let frame = {
            let mut t = self.engine.term.lock();
            let win32 = self.engine.shared.win32_input.load(Ordering::Relaxed);
            grid_extract::extract_viewport(self.id, self.output_seq, &mut t, display_offset, rows, win32, true, false)
        };
        let _ = tx.send(ViewerMsg::Viewport(frame));
        self.viewers.push(Viewer { viewer_id: vid, tx, display_offset, rows });
        vid
    }

    pub fn remove_viewer(&mut self, viewer_id: u64) {
        self.viewers.retain(|v| v.viewer_id != viewer_id);
    }

    pub fn update_viewer_scroll(&mut self, viewer_id: u64, display_offset: usize) {
        let rows = if let Some(v) = self.viewers.iter_mut().find(|v| v.viewer_id == viewer_id) {
            v.display_offset = display_offset;
            v.rows
        } else {
            return;
        };
        let frame = {
            let mut t = self.engine.term.lock();
            let win32 = self.engine.shared.win32_input.load(Ordering::Relaxed);
            grid_extract::extract_viewport(self.id, self.output_seq, &mut t, display_offset, rows, win32, true, false)
        };
        if let Some(v) = self.viewers.iter().find(|v| v.viewer_id == viewer_id) {
            let _ = v.tx.send(ViewerMsg::Viewport(frame));
        }
    }

    pub fn write_input(&self, text: Option<&str>, raw_bytes: Option<&[u8]>, enter: bool, paste: bool) {
        if self.exited.is_some() {
            return;
        }
        if let Some(raw) = raw_bytes {
            self.engine.write(raw.to_vec());
            return;
        }
        if let Some(text) = text {
            let bytes = if paste {
                let mode = *self.engine.term.lock().mode();
                paste_bytes(text, mode)
            } else {
                text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
            };
            self.engine.write(bytes);
        }
        if enter {
            self.engine.write(b"\r".as_slice());
        }
    }

    pub fn read_output(&self, max_lines: usize, since_seq: Option<u64>, include_ansi: bool, visible_only: bool) -> ReadResult {
        if let Some(since) = since_seq
            && !include_ansi
            && !visible_only
        {
            // Return delta accumulated strictly after `since`
            let mut chunks = Vec::new();
            for (seq, text) in &self.ring {
                if *seq > since {
                    chunks.push(text.as_str());
                }
            }
            let joined = chunks.join("\n");
            let lines: Vec<&str> = joined.lines().collect();
            let total = lines.len();
            let cap = max_lines.clamp(1, 4000);
            let truncated = total > cap;
            let text = lines[total.saturating_sub(cap)..].join("\n");
            return ReadResult {
                id: self.id,
                name: self.name.clone(),
                text,
                output_seq: self.output_seq,
                total_lines: total,
                truncated,
            };
        }
        let term = self.engine.term.lock();
        let (text, total_lines, truncated) = grid_extract::extract_text(&term, max_lines, include_ansi, visible_only);
        ReadResult {
            id: self.id,
            name: self.name.clone(),
            text,
            output_seq: self.output_seq,
            total_lines,
            truncated,
        }
    }

    pub fn resize(&mut self, cols: u16, rows: u16, cell_px: (u16, u16)) {
        let size = GridSize { cols: cols.max(2) as usize, rows: rows.max(1) as usize };
        self.engine.resize(size, cell_px);
        for v in &mut self.viewers {
            v.rows = size.rows;
        }
        self.push_viewport_to_viewers(true);
    }

    pub fn set_focus(&self, focused: bool) {
        let report = {
            let mut t = self.engine.term.lock();
            t.is_focused = focused;
            t.mode().contains(TermMode::FOCUS_IN_OUT)
        };
        if report && self.exited.is_none() {
            self.engine.write(if focused { b"\x1b[I".as_slice() } else { b"\x1b[O".as_slice() });
        }
    }

    pub fn set_theme(&mut self, theme: PaletteRgb) {
        self.theme = Some(theme);
        *self.engine.shared.theme.lock().unwrap() = Some(theme);
    }

    pub fn set_options(&mut self, scrollback: usize, cursor_shape: u8, cursor_blinking: bool) {
        self.scrollback = scrollback;
        self.cursor_shape = cursor_shape;
        self.cursor_blinking = cursor_blinking;
        let style = CursorStyle { shape: grid_extract::shape_from_u8(cursor_shape), blinking: cursor_blinking };
        self.engine.term.lock().set_options(tyrus_engine::config(scrollback, style));
    }

    pub fn clear(&mut self) {
        {
            let mut t = self.engine.term.lock();
            t.clear_screen(ClearMode::All);
            t.clear_screen(ClearMode::Saved);
            t.selection = None;
        }
        self.output_seq += 1;
        self.ring.clear();
        self.ring_bytes = 0;
        self.last_snapshot_tail.clear();
        self.push_viewport_to_viewers(true);
    }

    pub fn restart(
        term_arc: &Arc<Mutex<Self>>,
        broadcast: Arc<dyn Fn(WorkspaceEvent) + Send + Sync>,
    ) -> io::Result<()> {
        let rx = {
            let mut this = term_arc.lock().unwrap();
            let size = this.engine.size();
            let cell_px = *this.engine.shared.cell_px.lock().unwrap();
            let style = CursorStyle {
                shape: grid_extract::shape_from_u8(this.cursor_shape),
                blinking: this.cursor_blinking,
            };
            let launch = build_launch(
                this.id,
                &this.session,
                &this.shell,
                this.cwd.as_deref(),
                this.custom_command.as_deref(),
                this.scrollback,
                style,
                &this.extra_env,
            );
            let (engine, rx) = Engine::spawn(&launch, size, cell_px, this.theme)?;
            this.engine = engine;
            this.exited = None;
            this.status = StatusStore::default();
            this.output_seq += 1;
            this.ring.clear();
            this.ring_bytes = 0;
            this.last_snapshot_tail.clear();
            this.push_event_to_viewers(TerminalEventMsg::Restarted);
            this.push_viewport_to_viewers(true);
            rx
        };
        spawn_event_pump(term_arc.clone(), rx, broadcast);
        Ok(())
    }

    pub fn push_event_to_viewers(&mut self, ev: TerminalEventMsg) {
        self.viewers.retain(|v| v.tx.send(ViewerMsg::Response(Response::TermEvent(ev.clone()))).is_ok());
    }

    pub fn push_viewport_to_viewers(&mut self, force_full: bool) {
        if self.viewers.is_empty() {
            return;
        }
        let win32 = self.engine.shared.win32_input.load(Ordering::Relaxed);
        let mut t = self.engine.term.lock();
        let multi = self.viewers.len() > 1;
        let len = self.viewers.len();
        let mut frames = Vec::with_capacity(len);
        for (idx, v) in self.viewers.iter().enumerate() {
            let is_last = idx + 1 == len;
            let f = grid_extract::extract_viewport(
                self.id,
                self.output_seq,
                &mut t,
                v.display_offset,
                v.rows,
                win32,
                force_full || multi,
                is_last,
            );
            frames.push(f);
        }
        drop(t);
        let mut alive = Vec::with_capacity(self.viewers.len());
        for (v, f) in self.viewers.drain(..).zip(frames) {
            if v.tx.send(ViewerMsg::Viewport(f)).is_ok() {
                alive.push(v);
            }
        }
        self.viewers = alive;
    }

    /// Captures any new text lines into the bounded delta ring so `read --since` and `wait --match` work accurately.
    fn record_output_delta(&mut self) {
        let tail = {
            let t = self.engine.term.lock();
            grid_extract::extract_text(&t, 60, false, false).0
        };
        if tail == self.last_snapshot_tail {
            return;
        }
        let delta = compute_text_delta(&self.last_snapshot_tail, &tail);
        self.last_snapshot_tail = tail;
        if delta.is_empty() {
            return;
        }
        self.ring_bytes += delta.len();
        self.ring.push_back((self.output_seq, delta));
        while self.ring_bytes > MAX_RING_BYTES {
            if let Some((_, old)) = self.ring.pop_front() {
                self.ring_bytes = self.ring_bytes.saturating_sub(old.len());
            } else {
                break;
            }
        }
    }

    /// Checks whether a wait condition is already satisfied right now.
    pub fn check_wait_now(&self, until: &[WaitCondition], pattern: Option<&str>, since_seq: u64) -> Option<String> {
        let st = self.status.summary_info();
        for cond in until {
            match cond {
                WaitCondition::Done if st.state == StatusKind::Done => return Some("done".into()),
                WaitCondition::Waiting if st.state == StatusKind::Waiting => return Some("waiting".into()),
                WaitCondition::Error if st.state == StatusKind::Error => return Some("error".into()),
                WaitCondition::Idle if st.state == StatusKind::Idle => return Some("idle".into()),
                WaitCondition::Exit if self.exited.is_some() => return Some("exit".into()),
                _ => {}
            }
        }
        if let Some(pat) = pattern {
            for (seq, chunk) in &self.ring {
                if *seq > since_seq && chunk.contains(pat) {
                    return Some("match".into());
                }
            }
            if since_seq == 0 && self.last_snapshot_tail.contains(pat) {
                return Some("match".into());
            }
        }
        None
    }

    fn notify_waiters(&mut self, prompt_hit: bool, exited_hit: bool) {
        if self.waiters.is_empty() {
            return;
        }
        let st = self.status.summary_info();
        let waiters = std::mem::take(&mut self.waiters);
        let mut remaining = Vec::new();
        for w in waiters {
            let hit = if prompt_hit && w.until.contains(&WaitCondition::Prompt) {
                Some("prompt".into())
            } else if exited_hit && w.until.contains(&WaitCondition::Exit) {
                Some("exit".into())
            } else {
                self.check_wait_now(&w.until, w.pattern.as_deref(), w.since_seq)
            };
            if let Some(trigger) = hit {
                let tail = self.read_output(w.tail_lines, None, false, false).text;
                let _ = w.tx.send(WaitResult {
                    id: self.id,
                    name: self.name.clone(),
                    trigger,
                    timed_out: false,
                    status: st.clone(),
                    output_seq: self.output_seq,
                    tail,
                });
            } else {
                remaining.push(w);
            }
        }
        self.waiters = remaining;
    }
}

fn compute_text_delta(prev: &str, curr: &str) -> String {
    if prev.is_empty() {
        return curr.to_string();
    }
    let p_lines: Vec<&str> = prev.lines().collect();
    let c_lines: Vec<&str> = curr.lines().collect();
    // Find longest suffix of `p_lines` that matches a prefix of `c_lines`
    let max_overlap = p_lines.len().min(c_lines.len());
    for overlap in (1..=max_overlap).rev() {
        if p_lines[p_lines.len() - overlap..] == c_lines[..overlap] {
            return c_lines[overlap..].join("\n");
        }
    }
    // Fallback: lines present in curr beyond shared prefix
    let common = p_lines.iter().zip(c_lines.iter()).take_while(|(a, b)| a == b).count();
    c_lines[common..].join("\n")
}

#[allow(clippy::too_many_arguments)]
fn build_launch(
    id: u32,
    session: &str,
    shell: &ShellProfile,
    cwd: Option<&std::path::Path>,
    custom_command: Option<&[String]>,
    scrollback: usize,
    cursor: CursorStyle,
    extra_env: &[(String, String)],
) -> Launch {
    let (mut program, mut args, mut env) = launch_command(shell, cwd);
    if let Some(cmd) = custom_command
        && let Some((first, rest)) = cmd.split_first()
    {
        program = first.clone();
        args = rest.to_vec();
    }
    // Inject Tyrus identity & discovery env vars (allowed by tyrus-engine::env allowlist)
    env.push(("TYRUS_ID".into(), id.to_string()));
    env.push(("TYRUS_SESSION".into(), session.to_string()));
    let meta_path = tyrus_proto::paths::daemon_meta_path(session);
    env.push(("TYRUS_META".into(), meta_path.to_string_lossy().into_owned()));
    let mut prepend_path = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let ctl_name = if cfg!(windows) { "tyrus-ctl.exe" } else { "tyrus-ctl" };
        let ctl = dir.join(ctl_name);
        if ctl.is_file() {
            env.push(("TYRUS_CTL".into(), ctl.to_string_lossy().into_owned()));
            prepend_path.push(dir.to_path_buf());
        }
    }
    if cfg!(windows) {
        let bash = env.iter().any(|(k, _)| k == "PROMPT_COMMAND");
        env.extend(tyrus_engine::wsl_hook::env(bash));
    }
    env.extend(extra_env.iter().cloned());

    let is_wsl = shell.id == "wsl" || shell.id.starts_with("wsl:");
    let spawn_cwd = cwd
        .map(PathBuf::from)
        .filter(|p| !(is_wsl && (tyrus_proto::wsl::is_wsl(p) || is_wsl_linux_path(p))))
        .or_else(dirs::home_dir);

    Launch { program, args, cwd: spawn_cwd, env, prepend_path, scrollback, cursor }
}

fn paste_bytes(text: &str, mode: TermMode) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
    if mode.contains(TermMode::BRACKETED_PASTE) {
        let clean: String = normalized.chars().filter(|&c| c != '\x1b' && c != '\u{9b}').collect();
        let mut out = b"\x1b[200~".to_vec();
        out.extend_from_slice(clean.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        normalized.into_bytes()
    }
}

fn spawn_event_pump(
    term_arc: Arc<Mutex<ManagedTerminal>>,
    mut rx: futures::channel::mpsc::UnboundedReceiver<EngineEvent>,
    broadcast: Arc<dyn Fn(WorkspaceEvent) + Send + Sync>,
) {
    let _ = std::thread::Builder::new().name("tyrus-daemon-term".into()).spawn(move || {
        futures::executor::block_on(async move {
            while let Some(first) = rx.next().await {
                let mut batch = vec![first];
                while let Ok(ev) = rx.try_recv() {
                    batch.push(ev);
                }
                let mut ws_events = Vec::new();
                {
                    let mut this = term_arc.lock().unwrap();
                    this.engine.shared.wake_pending.store(false, Ordering::Release);
                    let mut dirty = false;
                    let mut prompt_hit = false;
                    let mut exited_hit = false;

                    for ev in batch {
                        match ev {
                            EngineEvent::Cwd(path) => {
                                if this.cwd.as_ref() != Some(&path) {
                                    let s = path.to_string_lossy().into_owned();
                                    this.cwd = Some(path);
                                    this.push_event_to_viewers(TerminalEventMsg::CwdChanged { cwd: s.clone() });
                                    ws_events.push(WorkspaceEvent::CwdChanged { id: this.id, cwd: s });
                                }
                            }
                            EngineEvent::Notify { title, body } => {
                                this.push_event_to_viewers(TerminalEventMsg::Notify { title: title.clone(), body: body.clone() });
                                ws_events.push(WorkspaceEvent::Notify { id: this.id, title, body });
                            }
                            EngineEvent::Status(report) => {
                                this.status.apply(report);
                                let status = this.status.summary_info();
                                this.push_event_to_viewers(TerminalEventMsg::StatusChanged { status: status.clone() });
                                ws_events.push(WorkspaceEvent::StatusChanged { id: this.id, name: this.name.clone(), status });
                            }
                            EngineEvent::Prompt => {
                                prompt_hit = true;
                                let was_active = matches!(
                                    this.status.summary_info().state,
                                    StatusKind::Working | StatusKind::Waiting
                                );
                                if was_active {
                                    this.status.expire();
                                    let status = this.status.summary_info();
                                    this.push_event_to_viewers(TerminalEventMsg::StatusChanged { status: status.clone() });
                                    ws_events.push(WorkspaceEvent::StatusChanged { id: this.id, name: this.name.clone(), status });
                                }
                            }
                            EngineEvent::Term(tev) => match tev {
                                Event::Wakeup | Event::MouseCursorDirty | Event::CursorBlinkingChange => {
                                    dirty = true;
                                }
                                Event::Title(raw) => {
                                    let t = raw.trim();
                                    let title = if t.is_empty() { this.shell.name.clone() } else { t.to_string() };
                                    if title != this.title {
                                        this.title = title.clone();
                                        this.push_event_to_viewers(TerminalEventMsg::TitleChanged { title: title.clone() });
                                        ws_events.push(WorkspaceEvent::TitleChanged { id: this.id, title });
                                    }
                                }
                                Event::ResetTitle => {
                                    let title = this.shell.name.clone();
                                    if title != this.title {
                                        this.title = title.clone();
                                        this.push_event_to_viewers(TerminalEventMsg::TitleChanged { title: title.clone() });
                                        ws_events.push(WorkspaceEvent::TitleChanged { id: this.id, title });
                                    }
                                }
                                Event::Bell => {
                                    this.push_event_to_viewers(TerminalEventMsg::Bell);
                                }
                                Event::ClipboardStore(_, text) => {
                                    this.push_event_to_viewers(TerminalEventMsg::ClipboardStore { text });
                                }
                                Event::PtyWrite(text) => {
                                    this.engine.write(text.into_bytes());
                                }
                                Event::ColorRequest(index, format) => {
                                    if let Some(theme) = this.theme {
                                        let rgb = tyrus_engine::palette::palette_rgb(
                                            index,
                                            this.engine.term.lock().colors(),
                                            &theme,
                                        );
                                        this.engine.write(format(rgb).into_bytes());
                                    }
                                }
                                Event::TextAreaSizeRequest(format) => {
                                    let cell_px = *this.engine.shared.cell_px.lock().unwrap();
                                    let ws = tyrus_engine::window_size(this.engine.size(), cell_px);
                                    this.engine.write(format(ws).into_bytes());
                                }
                                Event::ChildExit(st) => {
                                    this.exited = Some(st.code());
                                    this.status.expire();
                                    exited_hit = true;
                                    this.push_event_to_viewers(TerminalEventMsg::Exited { code: st.code() });
                                    ws_events.push(WorkspaceEvent::Exited { id: this.id, code: st.code() });
                                }
                                Event::Exit => {
                                    if this.exited.is_none() {
                                        this.exited = Some(None);
                                        this.status.expire();
                                        exited_hit = true;
                                        this.push_event_to_viewers(TerminalEventMsg::Exited { code: None });
                                        ws_events.push(WorkspaceEvent::Exited { id: this.id, code: None });
                                    }
                                }
                                Event::ClipboardLoad(..) => {}
                            },
                        }
                    }

                    if dirty {
                        this.output_seq += 1;
                        this.last_output_at = Instant::now();
                        this.record_output_delta();
                        this.push_viewport_to_viewers(false);
                    }
                    if dirty || prompt_hit || exited_hit || !ws_events.is_empty() {
                        this.notify_waiters(prompt_hit, exited_hit);
                    }
                }
                for ev in ws_events {
                    broadcast(ev);
                }
                // Small coalescing pause only when viewers are streaming heavily
                std::thread::sleep(Duration::from_millis(4));
            }
        });
    });
}

/// Helper to send a [`ViewerMsg`] over an IPC stream.
pub fn write_viewer_msg(w: &mut impl io::Write, msg: ViewerMsg) -> io::Result<()> {
    match msg {
        ViewerMsg::Viewport(frame) => tyrus_proto::protocol::write_viewport(w, &frame),
        ViewerMsg::Response(resp) => tyrus_proto::protocol::write_json(w, &resp),
    }
}

#[allow(dead_code)]
fn _keep_frame_imported(_: Frame) {}
