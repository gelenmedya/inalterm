//! How Tyrus looks: rustyfiles' palette, its light/dark/black choice, accent, window material (HyperGlass included)
//! and theme folder, with Tyrus's own overrides. Copied from HyperTask's `look` and adapted.

pub mod accent;
pub mod kit;
pub mod palette;
pub mod resolve;
pub mod rf_settings;
pub mod sys;
pub mod theme_folder;
pub mod watch;

use gpui_kit::WindowAppearance;

pub use palette::{Palette, hex, hexa};
pub use resolve::{Look, Overrides, Sources, resolve};
pub use rf_settings::{Animations, Backdrop, ThemePref};

pub fn is_dark(appearance: WindowAppearance) -> bool {
    matches!(appearance, WindowAppearance::Dark | WindowAppearance::VibrantDark)
}
