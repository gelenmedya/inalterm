//! Drawing an icon theme's SVG files. GPUI's `svg()` paints a one-colour mask from the app's assets, and `img(path)`
//! renders an SVG file at its own size (blurry when scaled up). Icon themes are coloured files on disk, so they are
//! rendered here at the pixel size they are shown at, once, and cached by GPUI's asset cache.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::*;

/// Renders an SVG file at a given device-pixel size.
enum SvgFileLoader {}

impl Asset for SvgFileLoader {
    /// The file and the device-pixel size of its longer side.
    type Source = (PathBuf, u32);
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(source: Self::Source, cx: &mut App) -> impl std::future::Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let (path, px) = source;
            let bytes = std::fs::read(&path).map_err(|e| ImageCacheError::Io(Arc::new(e)))?;
            let natural = natural_size(&bytes).unwrap_or(16.0).max(1.0);
            let scale = (px as f32 / natural).clamp(0.05, 16.0);
            renderer.render_single_frame(&bytes, scale).map_err(ImageCacheError::from)
        }
    }
}

/// The longer side of an SVG's own size: its `width`/`height`, else its `viewBox`.
fn natural_size(bytes: &[u8]) -> Option<f32> {
    let text = std::str::from_utf8(&bytes[..bytes.len().min(4096)]).ok()?;
    let start = text.find("<svg")?;
    let tag = &text[start..start + text[start..].find('>')?];
    let attr = |name: &str| -> Option<&str> {
        let mut rest = tag;
        loop {
            let i = rest.find(name)?;
            let before = rest[..i].chars().last();
            let after = &rest[i + name.len()..];
            if before.is_some_and(char::is_whitespace) && after.trim_start().starts_with('=') {
                let v = after.trim_start()[1..].trim_start();
                let q = v.chars().next()?;
                let v = &v[1..];
                return Some(&v[..v.find(q)?]);
            }
            rest = after;
        }
    };
    let num = |s: &str| s.trim().trim_end_matches("px").parse::<f32>().ok().filter(|v| *v > 0.0);
    if let (Some(w), Some(h)) = (attr("width").and_then(num), attr("height").and_then(num)) {
        return Some(w.max(h));
    }
    let vb: Vec<f32> = attr("viewBox")?.split([' ', ',']).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
    (vb.len() == 4).then(|| vb[2].max(vb[3])).filter(|v| *v > 0.0)
}

/// An image element for an icon theme's SVG file, sharp at `size` on this window's scale. Size it with `.size(..)`.
pub fn icon_img(file: impl AsRef<Path>, size: Pixels) -> Img {
    let file = file.as_ref().to_path_buf();
    let logical = f32::from(size);
    img(ImageSource::Custom(Arc::new(move |window: &mut Window, cx: &mut App| {
        let px = (logical * window.scale_factor()).ceil().max(1.0) as u32;
        window.use_asset::<SvgFileLoader>(&(file.clone(), px), cx)
    })))
    .size(size)
    .flex_none()
}

#[cfg(test)]
mod tests {
    use super::natural_size;

    #[test]
    fn reads_the_svg_size() {
        assert_eq!(natural_size(br#"<svg xmlns="x" width="32" height="24">"#), Some(32.0));
        assert_eq!(natural_size(br#"<?xml?><svg xmlns="x" viewBox="0 0 16 16" fill="none">"#), Some(16.0));
        assert_eq!(natural_size(br#"<svg stroke-width="2" viewBox='0,0,24,20'>"#), Some(24.0));
        assert_eq!(natural_size(br#"<svg width="100%" viewBox="0 0 48 48">"#), Some(48.0));
        assert_eq!(natural_size(b"<svg>"), None);
    }
}
