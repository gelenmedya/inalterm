//! tyrus-tree: the VS Code-like file tree in the sidebar.
//!
//! - [`FileTree`]: the view. A virtual list over a lazily read tree; folders are read on a background thread when
//!   opened and watched while they are shown, so the tree follows the disk.
//! - [`FileTreeEvent`]: what the app acts on (open a file, start a terminal, type a path).
//! - [`DraggedPath`]: the drag payload of a row; a terminal that accepts it types the quoted path ([`quote_path`]).
//! - [`IconProvider`]: where the icons come from (the app plugs in Zed icon themes); built-in icons otherwise.

mod fsops;
mod i18n;
pub mod icons;
pub mod model;
mod quote;
mod view;

use std::path::PathBuf;

pub use icons::{DefaultIcons, IconProvider};
pub use quote::{ShellKind, quote_path};
pub use view::{FileTree, init};

#[derive(Clone, Debug, PartialEq)]
pub enum FileTreeEvent {
    /// The file was clicked once: show it, if that is harmless (a click must not start a program).
    ShowFile(PathBuf),
    /// Open the file: a double click, enter, "Open".
    OpenFile(PathBuf),
    /// Open the file in the terminal editor, whatever it is.
    EditFile(PathBuf),
    /// Open the file with the program Windows has for it.
    OpenWithSystem(PathBuf),
    /// Type the path into the active terminal.
    InsertPath(PathBuf),
    /// Start a terminal in this folder.
    OpenTerminalHere(PathBuf),
}

/// What is dragged out of the tree: a file or folder. Drop targets use `.on_drop(|d: &DraggedPath, ..| ..)`.
#[derive(Clone, Debug, PartialEq)]
pub struct DraggedPath(pub PathBuf);
