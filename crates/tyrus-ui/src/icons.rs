//! Icons: the full Lucide set bundled by gpui-kit (`gpui_kit::assets::AllAssets` must be the app's asset source), and
//! the names Tyrus gives the ones it uses, so a later swap of a glyph is one line here.

use gpui_kit::{Hsla, Pixels, Styled, Svg, svg};

pub use gpui_kit::assets::IconName;

/// An icon at `size` in `color`.
pub fn icon(name: IconName, size: Pixels, color: Hsla) -> Svg {
    svg().path(name.path()).size(size).flex_none().text_color(color)
}

/// What Tyrus draws where.
pub mod names {
    use super::IconName;

    pub const TERMINAL: IconName = IconName::SquareTerminal;
    pub const NEW_TERMINAL: IconName = IconName::Plus;
    pub const SPLIT_RIGHT: IconName = IconName::Columns2;
    pub const SPLIT_DOWN: IconName = IconName::Rows2;
    pub const CLOSE: IconName = IconName::X;
    pub const SIDEBAR: IconName = IconName::PanelLeft;
    pub const FOLDER: IconName = IconName::Folder;
    pub const FOLDER_OPEN: IconName = IconName::FolderOpen;
    pub const FILE: IconName = IconName::File;
    pub const CHEVRON_RIGHT: IconName = IconName::ChevronRight;
    pub const CHEVRON_DOWN: IconName = IconName::ChevronDown;
    pub const SETTINGS: IconName = IconName::Settings;
    pub const EXTENSIONS: IconName = IconName::Puzzle;
    pub const PALETTE: IconName = IconName::Command;
    pub const SEARCH: IconName = IconName::Search;
    pub const THEME: IconName = IconName::Palette;
    pub const COPY: IconName = IconName::Copy;
    pub const PASTE: IconName = IconName::ClipboardPaste;
}
