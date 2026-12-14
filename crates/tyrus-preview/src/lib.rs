//! tyrus-preview: the panel right of the panes that shows a file without a terminal program: pictures for now.
//!
//! - [`PreviewPanel`]: the view. [`PreviewPanel::open`] shows a file; it follows the file on disk while it is open.
//! - [`can_show`]: which files it takes.
//! - [`PreviewEvent`]: what the app acts on.

mod picture;
mod view;
mod zoom;

use std::path::Path;

pub use view::{PreviewPanel, init};

#[derive(Clone, Debug, PartialEq)]
pub enum PreviewEvent {
    /// The panel wants to be closed (its button, escape).
    Close,
}

/// Whether the panel shows this kind of file.
pub fn can_show(path: &Path) -> bool {
    picture::format_of(path).is_some()
}
