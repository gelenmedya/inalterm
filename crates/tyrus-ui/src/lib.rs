//! tyrus-ui: what every Tyrus crate shares.
//!
//! - [`theme`]: the `Theme` global (palette, window material, HyperGlass flag, terminal colours, fonts, Zed override)
//! - [`settings`]: the `Settings` global (`%APPDATA%\tyrus\settings.toml`)
//! - [`look`]: rustyfiles' palette and settings, resolved; the watcher that keeps them live
//! - [`motion`]: springs, fades, the frame clock
//! - [`i18n`]: English and Turkish, `t!("text")`
//! - [`widgets`], [`icons`]: small shared pieces
//! - [`paths`]: Tyrus's data folder
//! - [`wsl`]: WSL's folders seen from Windows and from Linux

pub mod i18n;
mod i18n_tr;
pub mod icons;
pub mod look;
pub mod motion;
pub mod paths;
pub mod settings;
pub mod theme;
pub mod widgets;
pub mod wsl;

pub use settings::Settings;
pub use theme::{Fonts, TerminalColors, Theme, ThemeOverride};
