//! tyrus-term: the terminal GPUI view (`TerminalView`) supporting both zero-double-emulation
//! `tyrus-daemon` attachment (`RemoteClient` + viewport-only `RemoteGrid`) and local `tyrus-engine` fallback.

mod boxdraw;
mod clip;
mod colors;
mod editor;
mod element;
mod keys;
mod layout;
mod links;
mod mouse;
mod remote;
mod view;
#[cfg(test)]
mod vt_tests;

// Re-export headless engine modules from `tyrus-engine`
pub use tyrus_engine::engine;
pub use tyrus_engine::env;
pub use tyrus_engine::osc;
pub use tyrus_engine::shells;
pub use tyrus_engine::status;
pub use tyrus_engine::wsl_hook;

use std::path::PathBuf;

pub use clip::paste_dir;
pub use editor::{Command, NO_EDITOR, editor_command};
pub use shells::{ShellProfile, detect_shells, pick_shell};
pub use view::TerminalView;

/// Terminal actions, for the command palette and key bindings ("Terminal" key context, with "AltScreen" while a
/// full-screen program runs).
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
    /// Fixed tab title (used for editor tabs).
    pub title: Option<String>,
    /// Optional human-assigned name (`backend`, `reviewer`, ...).
    pub name: Option<String>,
    /// If `Some(session)`, create and host the terminal inside `tyrus-daemon` for persistence & agent IPC.
    pub daemon_session: Option<String>,
    /// If `Some(id)`, attach directly to an already-running terminal `id` inside `daemon_session`.
    pub attach_id: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TerminalEvent {
    /// `title()` or display name changed.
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
