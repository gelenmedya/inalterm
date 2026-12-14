//! Where Tyrus keeps its files: `%APPDATA%\tyrus` on Windows (`TYRUS_CONFIG_DIR` overrides it, for tests and
//! portable copies).

use std::path::PathBuf;

/// The data folder. Not created here: writers create it when they first save.
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("TYRUS_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("tyrus")
}

/// `settings.toml`: what the user chose (see `settings::Settings`).
pub fn settings_file() -> PathBuf {
    data_dir().join("settings.toml")
}

/// `state.toml`: what the app remembers by itself (window place, sidebar width, open folders).
pub fn state_file() -> PathBuf {
    data_dir().join("state.toml")
}

/// `extensions/`: installed Zed extensions (themes, icon themes).
pub fn extensions_dir() -> PathBuf {
    data_dir().join("extensions")
}

/// `themes/`: themes made in Tyrus (Zed theme files, one family each).
pub fn themes_dir() -> PathBuf {
    data_dir().join("themes")
}

/// Writes a file through a temporary next to it, so a crash never leaves half a file. Creates the folder.
pub fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}
