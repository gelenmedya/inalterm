//! inal-zed: Zed extensions in inalterm: themes and icon themes from Zed's extension registry (browse, search, install,
//! remove, apply) and the Extensions page. Installed extensions live in `inal_ui::paths::extensions_dir()/installed`;
//! the catalog is cached in `extensions/catalog.json` for offline use.
//!
//! - [`init`] once at start (after `inal_ui::theme::init`): loads what is installed and applies the settings' theme
//!   (`zed_theme`) and icon theme (`zed_icon_theme`).
//! - [`ExtensionsPage`]: the gallery view.
//! - Theme picker data for the command palette: [`installed_themes`], [`apply_theme`], [`preview_theme`].
//! - Icons for the file tree: [`active_icon_theme`], [`icon_for_path`], and [`icon_img`] to draw one.
//! - Views that draw icons should re-render on `cx.observe_global::<ZedStore>(..)` (the icon theme changed).

pub mod color;
pub mod custom;
pub mod extension;
mod i18n_tr;
mod icon_image;
pub mod icon_theme;
mod page;
pub mod registry;
mod store;
pub mod theme;

use std::path::Path;

use gpui_kit::{App, SharedString};

pub use icon_image::icon_img;
pub use icon_theme::IconTheme;
pub use custom::{Draft, Role};
pub use page::{ExtensionsPage, ago, theme_thumb};
pub use registry::now_secs;
pub use store::{
    BUILTIN_ID, CatalogStatus, IconThemeEntry, Op, ThemeEntry, USER_ID, ZedStore, active_icon_theme, applied_theme,
    apply_icon_theme, apply_theme, delete_user_theme, draft_of, ensure_catalog, free_name, install, installed_icon_themes,
    installed_themes, preview_draft, preview_theme, refresh_catalog, reload_user_themes, remove, save_user_theme,
};
pub use theme::Swatch;

/// Loads the installed extensions and the cached catalog, and lays the settings' theme over the look
/// (`inal_ui::Theme::set_override`) and applies its icon theme. Call once at start, after `inal_ui::theme::init`.
pub fn init(cx: &mut App) {
    inal_ui::i18n::add_turkish(i18n_tr::TR);
    store::init(cx);
}

/// The icon for a file or folder from the applied icon theme: the absolute path of an SVG file. Draw it with
/// [`icon_img`] (GPUI's `svg()` would paint it in one colour). `None` uses inalterm's own icons.
pub fn icon_for_path(path: &Path, is_dir: bool, expanded: bool, cx: &App) -> Option<SharedString> {
    store::icon_path(path, is_dir, expanded, cx).map(|p| SharedString::from(p.to_string_lossy().into_owned()))
}
