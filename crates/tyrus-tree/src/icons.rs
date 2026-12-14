//! File icons. The tree asks an [`IconProvider`] (the app plugs in Zed icon themes through it); without one it uses
//! the built-in set: Lucide glyphs picked by extension, tinted subtly.

use std::path::Path;

use gpui_kit::{Hsla, SharedString};
use tyrus_ui::icons::IconName;
use tyrus_ui::look::Palette;

/// Gives the icon for a file or folder.
///
/// Return either an asset path the app's asset source serves (an SVG, drawn in one colour that the tree picks), or an
/// absolute path to an image file on disk (drawn as an image, in its own colours). `None` falls back to the built-in
/// icon.
pub trait IconProvider: Send + Sync {
    fn icon(&self, path: &Path, is_dir: bool, expanded: bool) -> Option<SharedString>;
}

/// The built-in icons.
pub struct DefaultIcons;

impl IconProvider for DefaultIcons {
    fn icon(&self, path: &Path, is_dir: bool, expanded: bool) -> Option<SharedString> {
        Some(default_icon(path, is_dir, expanded).path())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Code,
    Script,
    Data,
    Doc,
    Image,
    Audio,
    Video,
    Archive,
    Binary,
    Lock,
    Git,
    Other,
}

fn ext_lower(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

fn kind(path: &Path) -> Kind {
    let name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if name.starts_with(".git") {
        return Kind::Git;
    }
    if name.ends_with(".lock") || name == "package-lock.json" {
        return Kind::Lock;
    }
    match ext_lower(path).as_str() {
        "rs" | "c" | "h" | "cc" | "cpp" | "hpp" | "cs" | "go" | "java" | "kt" | "swift" | "py" | "rb" | "php" | "lua"
        | "zig" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "vue" | "svelte" | "dart" | "scala" | "hs" | "ex"
        | "exs" | "html" | "htm" | "css" | "scss" | "sass" | "less" | "sql" | "wgsl" | "glsl" | "hlsl" => Kind::Code,
        "sh" | "bash" | "zsh" | "fish" | "ps1" | "psm1" | "bat" | "cmd" | "nu" => Kind::Script,
        "json" | "jsonc" | "json5" | "toml" | "yaml" | "yml" | "xml" | "ini" | "cfg" | "conf" | "env" | "csv" | "tsv"
        | "rc" | "manifest" => Kind::Data,
        "md" | "markdown" | "txt" | "rst" | "adoc" | "pdf" | "doc" | "docx" | "rtf" | "odt" | "log" => Kind::Doc,
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" | "tif" | "tiff" | "avif" | "heic" | "psd" => {
            Kind::Image
        }
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "opus" => Kind::Audio,
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv" => Kind::Video,
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "zst" | "tgz" | "cab" | "msi" => Kind::Archive,
        "exe" | "dll" | "so" | "dylib" | "bin" | "o" | "obj" | "lib" | "a" | "pdb" | "wasm" => Kind::Binary,
        _ => Kind::Other,
    }
}

/// The built-in glyph.
pub fn default_icon(path: &Path, is_dir: bool, expanded: bool) -> IconName {
    if is_dir {
        let name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        return match name.as_str() {
            ".git" => IconName::FolderGit2,
            "src" | "crates" | "lib" | "packages" if !expanded => IconName::FolderCode,
            _ if expanded => IconName::FolderOpen,
            _ => IconName::Folder,
        };
    }
    match kind(path) {
        Kind::Code => IconName::FileCode,
        Kind::Script => IconName::FileTerminal,
        Kind::Data => IconName::FileBraces,
        Kind::Doc => IconName::FileText,
        Kind::Image => IconName::FileImage,
        Kind::Audio => IconName::FileMusic,
        Kind::Video => IconName::FileVideoCamera,
        Kind::Archive => IconName::FileArchive,
        Kind::Binary => IconName::FileCog,
        Kind::Lock => IconName::FileLock,
        Kind::Git => IconName::FileDiff,
        Kind::Other => IconName::File,
    }
}

/// The built-in icon's colour: folders take the accent, files a muted hue by kind (and a few languages their own).
pub fn default_tint(path: &Path, is_dir: bool, p: &Palette) -> Hsla {
    if is_dir {
        return Hsla { a: 0.9, ..p.accent };
    }
    let hue = match ext_lower(path).as_str() {
        "rs" => Some(22.),
        "py" => Some(207.),
        "js" | "mjs" | "cjs" | "jsx" => Some(52.),
        "ts" | "tsx" => Some(211.),
        "go" => Some(192.),
        "c" | "h" | "cpp" | "hpp" | "cc" => Some(220.),
        "cs" => Some(270.),
        "html" | "htm" => Some(12.),
        "css" | "scss" | "sass" | "less" => Some(285.),
        _ => match kind(path) {
            Kind::Script => Some(140.),
            Kind::Data => Some(42.),
            Kind::Doc => Some(200.),
            Kind::Image => Some(300.),
            Kind::Audio | Kind::Video => Some(330.),
            Kind::Archive => Some(28.),
            Kind::Git => Some(10.),
            Kind::Code => Some(180.),
            Kind::Binary | Kind::Lock | Kind::Other => None,
        },
    };
    match hue {
        // muted: little saturation, the lightness of secondary text so it sits with the names
        Some(h) => Hsla { h: h / 360., s: if p.dark { 0.45 } else { 0.5 }, l: if p.dark { 0.68 } else { 0.42 }, a: 1.0 },
        None => p.text_tertiary,
    }
}

#[cfg(test)]
mod tests {
    use super::{default_icon, kind, Kind};
    use tyrus_ui::icons::IconName;
    use std::path::Path;

    #[test]
    fn kinds() {
        assert_eq!(kind(Path::new("a/main.RS")), Kind::Code);
        assert_eq!(kind(Path::new("Cargo.lock")), Kind::Lock);
        assert_eq!(kind(Path::new(".gitignore")), Kind::Git);
        assert_eq!(kind(Path::new("x.tar.gz")), Kind::Archive);
        assert_eq!(kind(Path::new("README")), Kind::Other);
    }

    #[test]
    fn folders() {
        assert_eq!(default_icon(Path::new("r/src"), true, false), IconName::FolderCode);
        assert_eq!(default_icon(Path::new("r/src"), true, true), IconName::FolderOpen);
        assert_eq!(default_icon(Path::new("r/docs"), true, false), IconName::Folder);
    }
}
