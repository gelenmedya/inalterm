//! tyrus-term: the terminal engine and its GPUI view.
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
//! parser, see `osc`). Tyrus sets that up where it can be done cleanly (see `shells::launch_command`): a prompt
//! wrapper for PowerShell, `PROMPT` for cmd, `PROMPT_COMMAND` for Git Bash; `wsl_hook` for the shells inside WSL.

mod boxdraw;
mod clip;
mod colors;
#[cfg(windows)]
mod conpty;
mod editor;
mod element;
mod engine;
mod env;
mod keys;
mod layout;
mod links;
mod mouse;
mod osc;
mod shells;
mod status;
mod view;
#[cfg(test)]
mod vt_tests;
mod wsl_hook;

use std::path::PathBuf;

pub use editor::{Command, editor_command};
pub use shells::{ShellProfile, detect_shells, pick_shell};
pub use view::TerminalView;
pub use clip::paste_dir;

/// Terminal actions, for the command palette and key bindings ("Terminal" key context, with "AltScreen" while a
/// full-screen program runs). The app binds copy, paste and find; the fixed keys (ctrl-c with a selection, ctrl-insert,
/// shift-insert, shift-pageup...) work without it.
pub mod actions {
    gpui_kit::actions!(
        terminal,
        [
            /// Copies the selection.
            Copy,
            /// Pastes the clipboard (into find while it is open).
            Paste,
            /// Clears the scrollback and the screen.
            Clear,
            /// Opens find (or goes to the next match).
            Find,
            SelectAll,
            ScrollToTop,
            ScrollToBottom,
            /// Starts the shell again.
            Restart,
        ]
    );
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
    /// Run this instead of the shell (an editor: see [`editor_command`]).
    pub command: Option<Command>,
    /// The tab's name, whatever the program calls itself.
    pub title: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TerminalEvent {
    /// `title()` changed (the shell set it, or the program running in it).
    TitleChanged,
    /// The shell reported a new working folder (OSC 7 / OSC 9;9).
    CwdChanged(PathBuf),
    /// The command it was started with (`SpawnOptions::command`) gave way to a shell.
    BecameShell,
    /// The shell ended, with its exit code when known.
    Exited(Option<i32>),
    Bell,
    /// A program asked for a desktop notification (OSC 9 / OSC 777).
    Notify { title: String, body: String },
    /// The program's status (OSC 7501) changed: see `TerminalView::activity`.
    StatusChanged,
    /// The user ctrl-clicked a path in the output.
    OpenPath(PathBuf),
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
