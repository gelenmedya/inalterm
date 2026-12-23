//! inal-term: the terminal engine and its GPUI view.
//!
//! - [`engine`](crate::engine): alacritty_terminal's grid and parser, fed from the PTY on a background thread (ConPTY,
//!   created by `conpty` on Windows, with the environment `env` builds); events reach the view through one channel and
//!   a burst of output repaints once.
//! - `TerminalView`: keys (xterm encoding, IME through an input handler), mouse (selection, reports for TUI programs),
//!   smooth scrolling, a gliding and softly blinking cursor, find, links under ctrl.
//! - `TerminalElement`: draws the grid as merged background rectangles and shaped text runs (no element per cell),
//!   box drawing as rectangles on the pixel grid. An idle terminal asks for no frames.
//!
//! Working-folder tracking: the shell reports its folder with OSC 7 or OSC 9;9 (read off the PTY output before the
//! parser, see `osc`). inalterm sets that up where it can be done cleanly (see `shells::launch_command`): a prompt
//! wrapper for PowerShell, `PROMPT` for cmd, `PROMPT_COMMAND` for Git Bash.

mod boxdraw;
mod clip;
mod colors;
#[cfg(windows)]
mod conpty;
mod element;
mod engine;
mod env;
pub mod host;
mod keys;
mod layout;
mod links;
mod mouse;
mod osc;
mod proc_title;
pub mod replay;
mod shells;
mod status;
mod view;
#[cfg(test)]
mod vt_tests;

use std::path::PathBuf;

pub use engine::{ExternalIo, ExternalRead};
pub use osc::ProgressState;
pub use osc::ShellMark;
pub use shells::{ShellProfile, detect_shells, install_wsl_integration, pick_shell};
pub use view::TerminalView;
pub use clip::paste_dir;

/// Terminal actions, for the command palette and key bindings ("Terminal" key context). The usual keys (ctrl-shift-c,
/// ctrl-v, ctrl-shift-f, shift-pageup...) work without binding these.
pub mod actions {
    gpui_kit::actions!(
        terminal,
        [
            /// Copies the selection.
            Copy,
            /// Pastes the clipboard.
            Paste,
            /// Clears the scrollback and the screen.
            Clear,
            /// Opens find (or goes to the next match).
            Find,
            SelectAll,
            ScrollToTop,
            ScrollToBottom,
            /// Jumps to the previous shell prompt (OSC 133).
            PrevPrompt,
            /// Jumps to the next shell prompt (OSC 133).
            NextPrompt,
            /// Copies the output of the last shell command (OSC 133).
            CopyLastOutput,
            /// Exports the terminal scrollback to a log file.
            ExportOutput,
            /// Starts the shell again.
            Restart,
        ]
    );
}

/// Claude Code's working mark, one frame after another: it grows from a dot to a full star and back, as Claude Code
/// draws it in a title. `frame` counts from any start. Without U+2733, the one star of the set that is also an emoji:
/// Windows draws it as a green square, whatever the text colour.
pub fn sparkle(frame: u64) -> &'static str {
    const FRAMES: [&str; 8] = ["·", "✢", "✶", "✻", "✽", "✻", "✶", "✢"];
    FRAMES[(frame % FRAMES.len() as u64) as usize]
}

/// How long a sparkle frame shows.
pub const SPARKLE_STEP: std::time::Duration = std::time::Duration::from_millis(120);

/// The sparkle frame for now.
pub fn sparkle_now() -> &'static str {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    sparkle((ms / SPARKLE_STEP.as_millis()) as u64)
}

/// The key context the terminal's actions live in.
pub const KEY_CONTEXT: &str = "Terminal";

/// How a terminal starts.
#[derive(Clone, Debug, Default)]
pub struct SpawnOptions {
    /// `None`: the shell the settings name, else the best one found.
    pub shell: Option<ShellProfile>,
    /// `None`: the user's home folder.
    pub cwd: Option<PathBuf>,
    /// Extra environment variables.
    pub env: Vec<(String, String)>,
    /// A session of the session host to take over (a window detached it); when it is gone a new shell starts.
    pub attach: Option<String>,
    /// A name the user gave the tab (kept in place of the program's title).
    pub name: Option<String>,
    /// An outside stream the terminal shows instead of a shell (another computer's terminal): the shell, folder, `attach`
    /// and `env` are not used then.
    pub external: Option<ExternalSpawn>,
}

/// An outside stream for a terminal to show (see `SpawnOptions::external`).
#[derive(Clone)]
pub struct ExternalSpawn {
    /// The stream; the view takes it once, when it starts the terminal.
    pub io: std::sync::Arc<std::sync::Mutex<Option<Box<dyn ExternalIo>>>>,
    /// What the stream held before the tab opened (parsed first, quietly).
    pub replay: Vec<u8>,
    /// The computer the stream comes from.
    pub device: String,
}

impl ExternalSpawn {
    pub fn new(io: Box<dyn ExternalIo>, replay: Vec<u8>, device: impl Into<String>) -> Self {
        ExternalSpawn { io: std::sync::Arc::new(std::sync::Mutex::new(Some(io))), replay, device: device.into() }
    }
}

impl std::fmt::Debug for ExternalSpawn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExternalSpawn").field("device", &self.device).field("replay", &self.replay.len()).finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TerminalEvent {
    /// `title()` changed (the shell set it, or the program running in it).
    TitleChanged,
    /// The shell reported a new working folder (OSC 7 / OSC 9;9).
    CwdChanged(PathBuf),
    /// The shell ended, with its exit code when known.
    Exited(Option<i32>),
    Bell,
    /// A program asked for a desktop notification (OSC 9 / OSC 777).
    Notify { title: String, body: String },
    /// The program's status (OSC 7501) changed: see `TerminalView::activity`.
    StatusChanged,
    /// The OSC 9;4 progress bar state changed: see `TerminalView::progress`.
    ProgressChanged,
    /// A shell command finished (OSC 133;D) with an optional exit code.
    CommandFinished(Option<i32>),
    /// Scrollback was exported to this log file path.
    Exported(PathBuf),
    /// The user ctrl-clicked a path in the output.
    OpenPath(PathBuf),
    /// A new shell prompt started (OSC 133;A).
    Prompt,
    /// Right-click in the terminal when `Settings::right_click_menu` is enabled (window coordinates).
    ContextMenu(gpui_kit::Point<gpui_kit::Pixels>),
    /// Another device took this terminal's size (`Some(its name)`, empty while the name is not known), or it went back to
    /// this window's own (`None`): see `TerminalView::foreign_size`.
    SizeTakenBy(Option<String>),
}

/// What a terminal's tab shows about the program in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Activity {
    /// OSC 7501 `working` (with its progress when it gave one).
    Working(Option<u8>),
    /// OSC 7501 `blocked`: waiting for the user.
    Waiting,
    /// OSC 7501 `done`; `fade` goes from 1 to 0 once the terminal was looked at.
    Done { fade: f32 },
    /// OSC 7501 `error`, fading as `Done` does.
    Error { fade: f32 },
    /// A bell or a notification came while the tab was not looked at (`since`: when, for a pulse).
    Attention { since: std::time::Instant },
}
