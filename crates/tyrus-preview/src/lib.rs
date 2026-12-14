//! tyrus-preview: the panel right of the panes that shows a file without a terminal program: pictures, Markdown (drawn
//! or as text), and any text where there is no terminal editor.
//!
//! - [`PreviewPanel`]: the view. [`PreviewPanel::open`] shows a file, [`PreviewPanel::edit`] opens it in the panel's own
//!   editor; it follows the file on disk while it is open, and saves by itself.
//! - [`can_show`]: which files it takes before an editor does.
//! - [`PreviewEvent`]: what the app acts on.

mod board;
mod disk;
mod face;
mod kanban;
mod links;
mod note;
mod outline;
mod picture;
mod picture_view;
mod tasks;
mod text;
mod vault;
mod view;
mod when;
mod zoom;

use std::path::{Path, PathBuf};

pub use view::{PreviewPanel, init};

#[derive(Clone, Debug, PartialEq)]
pub enum PreviewEvent {
    /// The panel wants to be closed (its button, escape).
    Close,
    /// A link to another file was clicked.
    Open(PathBuf),
    /// The button that gives a board the whole window, and takes it back.
    Expand,
}

/// Whether the panel shows this kind of file.
pub fn can_show(path: &Path) -> bool {
    picture::format_of(path).is_some() || text::is_markdown(path)
}
