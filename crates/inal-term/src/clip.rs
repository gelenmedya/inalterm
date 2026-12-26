//! Pasting what is not text: an image on the clipboard becomes a PNG file in `%TEMP%\inalterm\paste` and its path is
//! pasted (agent CLIs attach an image when its path is pasted); files copied in Explorer (CF_HDROP) paste as their
//! paths. The image is encoded on a background thread with the image crate. Files older than a day are removed at
//! start.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// What the clipboard has besides text.
pub enum Other {
    /// PNG bytes as they were on the clipboard (browsers, the Snipping Tool): written out as they are.
    Png(Vec<u8>),
    /// A device-independent bitmap (CF_DIBV5 or CF_DIB): header, optional masks or palette, pixels.
    Dib(Vec<u8>),
    Files(Vec<PathBuf>),
}

pub fn paste_dir() -> PathBuf {
    std::env::temp_dir().join("inalterm").join("paste")
}

/// Removes paste files older than a day (on a background thread).
pub fn clean_old_pastes() {
    let _ = std::thread::Builder::new().name("inalterm-paste-clean".into()).spawn(|| {
        let Ok(dir) = std::fs::read_dir(paste_dir()) else { return };
        let day = Duration::from_secs(24 * 3600);
        for e in dir.flatten() {
            let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|age| age > day);
            if old && e.file_name().to_string_lossy().starts_with("paste-") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    });
}

/// Writes the image as `paste-<timestamp>.png` and returns its path.
pub fn save_png(other: Other) -> Result<PathBuf, String> {
    let png = match other {
        Other::Png(bytes) => bytes,
        Other::Dib(dib) => encode_png(&dib_to_rgba(&dib)?)?,
        Other::Files(_) => return Err("not an image".into()),
    };
    let dir = paste_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let path = dir.join(format!("paste-{stamp}.png"));
    std::fs::write(&path, png).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Paths as they are pasted: each quoted when it has a space or a character shells treat specially, spaces between.
#[cfg_attr(not(test), allow(dead_code))]
pub fn quote_paths(paths: &[impl AsRef<Path>]) -> String {
    quote_paths_for(paths, "cmd")
}

/// Paths formatted for pasting into the shell whose profile id is `shell` ("pwsh", "cmd", "git-bash", "wsl:Ubuntu"…):
/// WSL gets its POSIX path (`/mnt/<drive>/...`, `\\wsl.localhost\<distro>\...` -> `/...`).
///
/// - PowerShell: single quotes, where nothing expands; each of the quote characters PowerShell reads as a single quote
///   (`'` and U+2018 to U+201B) doubled. In double quotes `$(...)` in a file name would run.
/// - Git Bash, bash, zsh and WSL: single quotes, a `'` written `'\''`.
/// - cmd and others: double quotes (a Windows path cannot hold `"`).
pub fn quote_paths_for(paths: &[impl AsRef<Path>], shell: &str) -> String {
    let wsl = shell == "wsl" || shell.starts_with("wsl:");
    let safe = |s: &str, extra: &str| !s.is_empty() && !s.starts_with('-') && s.chars().all(|c| c.is_alphanumeric() || extra.contains(c));
    paths
        .iter()
        .map(|p| {
            if wsl || matches!(shell, "git-bash" | "bash" | "zsh") {
                let s = if wsl { to_wsl_path(p.as_ref()) } else { p.as_ref().to_string_lossy().into_owned() };
                if safe(&s, "/\\:._-+@%,") {
                    s
                } else {
                    format!("'{}'", s.replace('\'', r"'\''"))
                }
            } else if matches!(shell, "pwsh" | "powershell") {
                let s = p.as_ref().to_string_lossy();
                if safe(&s, "\\/:._-") {
                    s.into_owned()
                } else {
                    let mut out = String::from("'");
                    for c in s.chars() {
                        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
                            out.push(c);
                        }
                        out.push(c);
                    }
                    out.push('\'');
                    out
                }
            } else {
                let s = p.as_ref().to_string_lossy();
                if s.contains([' ', '&', '(', ')', '\'', ';', ',', '$', '`', '^', '%', '!']) {
                    format!("\"{s}\"")
                } else {
                    s.into_owned()
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Converts a Windows or `\\wsl.localhost\<distro>\...` path to its POSIX path inside WSL.
pub fn to_wsl_path(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    for prefix in ["//wsl.localhost/", "//wsl$/"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            return match rest.find('/') {
                Some(idx) => rest[idx..].to_string(),
                None => "/".to_string(),
            };
        }
    }
    let b = s.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        format!("/mnt/{}{}", (b[0] as char).to_ascii_lowercase(), &s[2..])
    } else {
        s
    }
}

fn encode_png(img: &image::RgbaImage) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    let mut out = Vec::with_capacity(img.as_raw().len() / 4);
    // fast compression: a screenshot is pasted in a few tens of milliseconds, the file is a little bigger
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive)
        .write_image(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgba8)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// One channel of a pixel by its bit mask, scaled to 0..=255.
fn channel(px: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = (mask >> shift).count_ones();
    let v = (px & mask) >> shift;
    if bits >= 8 { (v >> (bits - 8)) as u8 } else { ((v * 255) / ((1 << bits) - 1)) as u8 }
}

/// A CF_DIB / CF_DIBV5 bitmap (24 or 32 bits a pixel, BI_RGB or BI_BITFIELDS, bottom-up or top-down) as RGBA.
pub fn dib_to_rgba(dib: &[u8]) -> Result<image::RgbaImage, String> {
    let bad = || "not a bitmap this paste understands".to_string();
    let header = u32_at(dib, 0).ok_or_else(bad)? as usize;
    let width = u32_at(dib, 4).ok_or_else(bad)? as i32;
    let height = u32_at(dib, 8).ok_or_else(bad)? as i32;
    let bpp = u16_at(dib, 14).ok_or_else(bad)?;
    let compression = u32_at(dib, 16).ok_or_else(bad)?;
    let colors_used = u32_at(dib, 32).unwrap_or(0) as usize;
    if header < 40 || width <= 0 || height == 0 || width > 1 << 15 || height.unsigned_abs() > 1 << 15 {
        return Err(bad());
    }
    const BI_RGB: u32 = 0;
    const BI_BITFIELDS: u32 = 3;
    if !(bpp == 24 || bpp == 32) || !(compression == BI_RGB || compression == BI_BITFIELDS && bpp == 32) {
        return Err(format!("{bpp}-bit bitmaps (compression {compression}) are not supported"));
    }
    let (w, h) = (width as usize, height.unsigned_abs() as usize);
    let top_down = height < 0;
    // where the masks are: inside a V4/V5 header, or right after a plain one
    let (mut rmask, mut gmask, mut bmask, mut amask) = (0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0u32);
    let mut pixels_at = header + colors_used * 4;
    if compression == BI_BITFIELDS {
        let at = if header >= 56 { 40 } else { header };
        rmask = u32_at(dib, at).ok_or_else(bad)?;
        gmask = u32_at(dib, at + 4).ok_or_else(bad)?;
        bmask = u32_at(dib, at + 8).ok_or_else(bad)?;
        if header >= 56 {
            amask = u32_at(dib, at + 12).unwrap_or(0);
        } else {
            pixels_at += 12;
        }
    } else if header >= 56 {
        amask = u32_at(dib, 52).unwrap_or(0);
    }
    let stride = (w * bpp as usize).div_ceil(32) * 4;
    let data = dib.get(pixels_at..pixels_at + stride * h).ok_or_else(bad)?;
    let mut out = vec![0u8; w * h * 4];
    let mut any_alpha = false;
    for y in 0..h {
        let src_row = if top_down { y } else { h - 1 - y };
        let row = &data[src_row * stride..src_row * stride + stride];
        let dst = &mut out[y * w * 4..(y + 1) * w * 4];
        for x in 0..w {
            let (r, g, b, a) = if bpp == 24 {
                (row[x * 3 + 2], row[x * 3 + 1], row[x * 3], 255)
            } else {
                let px = u32::from_le_bytes(row[x * 4..x * 4 + 4].try_into().unwrap());
                // a plain 32-bit bitmap keeps alpha in the top byte, often left at zero
                let a = if amask != 0 { channel(px, amask) } else if compression == BI_RGB { (px >> 24) as u8 } else { 255 };
                (channel(px, rmask), channel(px, gmask), channel(px, bmask), a)
            };
            any_alpha |= a != 0;
            dst[x * 4..x * 4 + 4].copy_from_slice(&[r, g, b, a]);
        }
    }
    if bpp == 32 && !any_alpha {
        // an all-zero alpha channel means "no alpha", not "invisible"
        out.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
    }
    image::RgbaImage::from_raw(w as u32, h as u32, out).ok_or_else(bad)
}

/// The clipboard, open until this is dropped.
#[cfg(windows)]
struct Open;

#[cfg(windows)]
impl Open {
    /// Opens the clipboard, waiting up to 200 ms: another program (a clipboard manager, remote desktop) often has it for
    /// a moment right after a copy. `None` when it is still taken then.
    fn wait() -> Option<Self> {
        for i in 0..20 {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            if unsafe { windows::Win32::System::DataExchange::OpenClipboard(None) }.is_ok() {
                return Some(Self);
            }
        }
        log::warn!("the clipboard is in use by another program");
        None
    }
}

#[cfg(windows)]
impl Drop for Open {
    fn drop(&mut self) {
        let _ = unsafe { windows::Win32::System::DataExchange::CloseClipboard() };
    }
}

#[cfg(windows)]
unsafe fn bytes(h: windows::Win32::Foundation::HANDLE) -> Option<Vec<u8>> {
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    let g = windows::Win32::Foundation::HGLOBAL(h.0);
    let size = unsafe { GlobalSize(g) };
    let p = unsafe { GlobalLock(g) } as *const u8;
    if p.is_null() || size == 0 {
        return None;
    }
    let v = unsafe { std::slice::from_raw_parts(p, size) }.to_vec();
    let _ = unsafe { GlobalUnlock(g) };
    Some(v)
}

/// The clipboard's text. gpui tries to open the clipboard once and gives nothing when another program has it at that
/// moment, so the paste was lost: then it is read here, with a short wait.
pub fn text(cx: &gpui_kit::App) -> Option<String> {
    cx.read_from_clipboard().map_or_else(read_text, |item| item_text(&item))
}

/// Puts text on the clipboard. gpui gives up, without a word, when another program has it open at that moment: wait
/// until it is free.
pub fn copy(text: String, cx: &gpui_kit::App) {
    #[cfg(windows)]
    drop(Open::wait());
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
}

/// Files copied in Explorer are no text here: gpui would run their paths together, with no quotes and no space between
/// them, while [`read_other`] and [`quote_paths_for`] paste them as a shell can take them.
fn item_text(item: &gpui_kit::ClipboardItem) -> Option<String> {
    if cfg!(windows) && !item.entries().iter().any(|e| matches!(e, gpui_kit::ClipboardEntry::String(_))) {
        return None;
    }
    item.text()
}

#[cfg(windows)]
fn read_text() -> Option<String> {
    const CF_UNICODETEXT: u32 = 13;
    let _open = Open::wait()?;
    let b = unsafe { bytes(windows::Win32::System::DataExchange::GetClipboardData(CF_UNICODETEXT).ok()?) }?;
    let wide: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|&c| c != 0).collect();
    Some(String::from_utf16_lossy(&wide)).filter(|t| !t.is_empty())
}

#[cfg(not(windows))]
fn read_text() -> Option<String> {
    None
}

/// What the clipboard has besides text: PNG, then CF_DIBV5, then CF_DIB, then CF_HDROP. `None` when it has none of
/// them or could not be opened.
#[cfg(windows)]
pub fn read_other() -> Option<Other> {
    use windows::Win32::System::DataExchange::{GetClipboardData, IsClipboardFormatAvailable, RegisterClipboardFormatW};
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
    const CF_DIB: u32 = 8;
    const CF_HDROP: u32 = 15;
    const CF_DIBV5: u32 = 17;

    let _open = Open::wait()?;
    unsafe {
        let png_format = RegisterClipboardFormatW(windows::core::w!("PNG"));
        let mut found = None;
        if png_format != 0 && IsClipboardFormatAvailable(png_format).is_ok()
            && let Ok(h) = GetClipboardData(png_format)
        {
            found = bytes(h).filter(|b| b.starts_with(b"\x89PNG")).map(Other::Png);
        }
        for fmt in [CF_DIBV5, CF_DIB] {
            if found.is_none() && IsClipboardFormatAvailable(fmt).is_ok()
                && let Ok(h) = GetClipboardData(fmt)
            {
                found = bytes(h).map(Other::Dib);
            }
        }
        if found.is_none() && IsClipboardFormatAvailable(CF_HDROP).is_ok()
            && let Ok(h) = GetClipboardData(CF_HDROP)
        {
            let drop = HDROP(h.0);
            let n = DragQueryFileW(drop, u32::MAX, None);
            let mut paths = Vec::new();
            for i in 0..n {
                let len = DragQueryFileW(drop, i, None) as usize;
                let mut buf = vec![0u16; len + 1];
                let got = DragQueryFileW(drop, i, Some(&mut buf)) as usize;
                paths.push(PathBuf::from(String::from_utf16_lossy(&buf[..got])));
            }
            if !paths.is_empty() {
                found = Some(Other::Files(paths));
            }
        }
        found
    }
}

#[cfg(not(windows))]
pub fn read_other() -> Option<Other> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn copied_files_are_not_taken_as_text() {
        use gpui_kit::{ClipboardEntry, ClipboardItem, ExternalPaths};
        let files = ClipboardEntry::ExternalPaths(ExternalPaths([PathBuf::from(r"C:\a b.txt"), PathBuf::from(r"C:\c.txt")].into_iter().collect()));
        assert_eq!(item_text(&ClipboardItem { entries: vec![files.clone()] }), None);
        let mut with_text = ClipboardItem::new_string("text".into());
        with_text.entries.push(files);
        assert_eq!(item_text(&with_text).as_deref(), Some("text"));
    }

    /// A 2×2 DIB: red, green on the top row; blue, white below.
    fn dib(bpp: u16, top_down: bool, header: u32, bitfields: bool) -> Vec<u8> {
        let (w, h) = (2i32, 2i32);
        let mut d = Vec::new();
        d.extend(header.to_le_bytes());
        d.extend(w.to_le_bytes());
        d.extend((if top_down { -h } else { h }).to_le_bytes());
        d.extend(1u16.to_le_bytes());
        d.extend(bpp.to_le_bytes());
        d.extend((if bitfields { 3u32 } else { 0 }).to_le_bytes());
        d.resize(header as usize, 0);
        if bitfields {
            let masks = [0x00ff_0000u32, 0x0000_ff00, 0x0000_00ff, 0xff00_0000];
            if header >= 56 {
                for (i, m) in masks.iter().enumerate() {
                    d[40 + i * 4..44 + i * 4].copy_from_slice(&m.to_le_bytes());
                }
            } else {
                for m in &masks[..3] {
                    d.extend(m.to_le_bytes());
                }
            }
        }
        let top = [[255u8, 0, 0], [0, 255, 0]];
        let bottom = [[0u8, 0, 255], [255, 255, 255]];
        let rows = if top_down { [top, bottom] } else { [bottom, top] };
        for row in rows {
            let mut bytes = Vec::new();
            for [r, g, b] in row {
                bytes.extend([b, g, r]);
                if bpp == 32 {
                    bytes.push(0); // alpha left at zero, as most programs do
                }
            }
            while bytes.len() % 4 != 0 {
                bytes.push(0);
            }
            d.extend(bytes);
        }
        d
    }

    fn check(img: &image::RgbaImage) {
        assert_eq!(img.dimensions(), (2, 2));
        assert_eq!(img.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(1, 0).0, [0, 255, 0, 255]);
        assert_eq!(img.get_pixel(0, 1).0, [0, 0, 255, 255]);
        assert_eq!(img.get_pixel(1, 1).0, [255, 255, 255, 255]);
    }

    #[test]
    fn dibs_become_rgba_whatever_their_layout() {
        for bpp in [24, 32] {
            for top_down in [false, true] {
                check(&dib_to_rgba(&dib(bpp, top_down, 40, false)).unwrap());
            }
        }
        check(&dib_to_rgba(&dib(32, false, 40, true)).unwrap());
        // V5 header with an alpha mask; alpha zero everywhere still means opaque
        check(&dib_to_rgba(&dib(32, true, 124, true)).unwrap());
        assert!(dib_to_rgba(&dib(16, false, 40, false)).is_err());
        assert!(dib_to_rgba(b"junk").is_err());
    }

    #[test]
    fn a_dib_is_saved_as_a_png_that_reads_back() {
        let path = save_png(Other::Dib(dib(24, false, 40, false))).unwrap();
        assert!(path.starts_with(paste_dir()));
        let back = image::open(&path).unwrap().to_rgba8();
        check(&back);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn paths_are_quoted_when_needed() {
        assert_eq!(quote_paths(&[r"C:\a\b.png", r"C:\My Files\c.txt"]), r#"C:\a\b.png "C:\My Files\c.txt""#);
        // PowerShell: nothing in a file name expands or ends the quotes
        assert_eq!(quote_paths_for(&[r"C:\a\b.png", r"C:\x\report$(1+1).txt"], "pwsh"), r"C:\a\b.png 'C:\x\report$(1+1).txt'");
        assert_eq!(quote_paths_for(&["C:\\x\\a\u{2019};Write-Output RAN;\u{2019}"], "powershell"), "'C:\\x\\a\u{2019}\u{2019};Write-Output RAN;\u{2019}\u{2019}'");
        assert_eq!(quote_paths_for(&[r"C:\it's"], "pwsh"), r"'C:\it''s'");
        // bash shells: single quotes; WSL: its own path
        assert_eq!(quote_paths_for(&[r"C:\x\$(id).txt"], "git-bash"), r"'C:\x\$(id).txt'");
        assert_eq!(quote_paths_for(&[r"C:\a b\it's"], "wsl:Ubuntu"), r"'/mnt/c/a b/it'\''s'");
        assert_eq!(quote_paths_for(&[r"C:\src\main.rs"], "wsl"), "/mnt/c/src/main.rs");
    }
}
