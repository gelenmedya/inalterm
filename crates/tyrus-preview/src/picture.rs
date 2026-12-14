//! Reading a picture from disk into frames the window can draw. Blocks: called on a background thread.

use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use gpui_kit::{Image, ImageFormat, RenderImage, SMOOTH_SVG_SCALE_FACTOR, SvgRenderer};

/// Past this a file is most likely not meant to be looked at here, and decoding it could take all memory.
const MAX_BYTES: u64 = 200 * 1024 * 1024;
/// The longest side kept: the graphics card takes textures up to 16384.
const MAX_SIDE: u32 = 8192;
/// The longest side an SVG is drawn at: sharp when a small icon is zoomed to fill the panel.
const SVG_SIDE: f32 = 3072.;

/// What the file was when it was read, to see that it changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub modified: Option<SystemTime>,
    pub len: u64,
}

pub fn stamp(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    Some(Stamp { modified: m.modified().ok(), len: m.len() })
}

pub struct Picture {
    pub image: Arc<RenderImage>,
    /// The picture's own size, in its pixels.
    pub width: f32,
    pub height: f32,
    pub bytes: u64,
    pub format: &'static str,
    /// Drawn from shapes: its size is in points, not in pixels.
    pub vector: bool,
}

/// The format by the file's extension.
pub fn format_of(path: &Path) -> Option<ImageFormat> {
    Some(match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" | "jfif" => ImageFormat::Jpeg,
        "gif" => ImageFormat::Gif,
        "webp" => ImageFormat::Webp,
        "svg" => ImageFormat::Svg,
        "bmp" => ImageFormat::Bmp,
        "ico" => ImageFormat::Ico,
        _ => return None,
    })
}

/// The format by the first bytes: a PNG named .jpg still opens.
fn sniff(bytes: &[u8]) -> Option<ImageFormat> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some(ImageFormat::Png),
        [0xFF, 0xD8, 0xFF, ..] => Some(ImageFormat::Jpeg),
        [b'G', b'I', b'F', b'8', ..] => Some(ImageFormat::Gif),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some(ImageFormat::Webp),
        [b'B', b'M', ..] => Some(ImageFormat::Bmp),
        _ => None,
    }
}

fn name(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "PNG",
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::Gif => "GIF",
        ImageFormat::Webp => "WebP",
        ImageFormat::Svg => "SVG",
        ImageFormat::Bmp => "BMP",
        ImageFormat::Ico => "ICO",
        _ => "",
    }
}

pub fn load(path: &Path, svg: SvgRenderer) -> anyhow::Result<Picture> {
    let len = std::fs::metadata(path)?.len();
    anyhow::ensure!(len <= MAX_BYTES, "{len} bytes are too many");
    let bytes = std::fs::read(path)?;
    let by_name = format_of(path).ok_or_else(|| anyhow::anyhow!("not a picture"))?;
    let format = sniff(&bytes).unwrap_or(by_name);
    if format == ImageFormat::Svg {
        let (image, width, height) = load_svg(&bytes, &svg)?;
        return Ok(Picture { image, width, height, bytes: len, format: name(format), vector: true });
    }
    let image = Image::from_bytes(format, bytes).to_image_data(svg)?;
    let (w, h) = pixels(&image);
    anyhow::ensure!(w > 0 && h > 0, "the picture is empty");
    Ok(Picture { image: fit_texture(image, w, h), width: w as f32, height: h as f32, bytes: len, format: name(format), vector: false })
}

fn pixels(image: &RenderImage) -> (u32, u32) {
    let size = image.size(0);
    (size.width.0.max(0) as u32, size.height.0.max(0) as u32)
}

/// An SVG's own size, and its picture at a size worth zooming into.
fn load_svg(bytes: &[u8], svg: &SvgRenderer) -> anyhow::Result<(Arc<RenderImage>, f32, f32)> {
    // GPUI draws at twice the scale asked for (its smoothing) and no larger than 8192: a large drawing is measured
    // at a small scale
    let measure = |scale: f32| -> anyhow::Result<(f32, f32, bool)> {
        let (w, h) = pixels(&*svg.render_single_frame(bytes, scale)?);
        let real = |v: u32| (v as f32 / (scale * SMOOTH_SVG_SCALE_FACTOR)).round().max(1.);
        Ok((real(w), real(h), w.max(h) >= 8191))
    };
    let (mut w, mut h, capped) = measure(1.)?;
    if capped {
        (w, h, _) = measure(0.05)?;
    }
    let image = svg.render_single_frame(bytes, SVG_SIDE / w.max(h) / SMOOTH_SVG_SCALE_FACTOR)?;
    Ok((image, w, h))
}

/// A picture too large for the graphics card, made smaller (a moving one shows its first frame).
fn fit_texture(image: Arc<RenderImage>, w: u32, h: u32) -> Arc<RenderImage> {
    let long = w.max(h);
    if long <= MAX_SIDE {
        return image;
    }
    let scale = MAX_SIDE as f32 / long as f32;
    let small = |v: u32| ((v as f32 * scale) as u32).max(1);
    let Some(buffer) = image.as_bytes(0).and_then(|b| image::RgbaImage::from_raw(w, h, b.to_vec())) else { return image };
    let resized = image::imageops::thumbnail(&buffer, small(w), small(h));
    Arc::new(RenderImage::new(vec![image::Frame::new(resized)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_by_name_and_by_bytes() {
        let f = |p: &str| format_of(Path::new(p));
        assert_eq!(f("a.PNG"), Some(ImageFormat::Png));
        assert_eq!(f("a.b.jpeg"), Some(ImageFormat::Jpeg));
        assert_eq!(f("a.js"), None);
        assert_eq!(f("png"), None);
        assert_eq!(sniff(b"\x89PNG\r\n"), Some(ImageFormat::Png));
        assert_eq!(sniff(b"<svg"), None);
        assert_eq!(sniff(b""), None);
    }

    #[test]
    fn an_svg_keeps_its_own_size() {
        let svg = SvgRenderer::new(Arc::new(()));
        for (w, h) in [(24, 12), (9000, 4500)] {
            let text = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}"><rect width="{w}" height="{h}" fill="#fff"/></svg>"##);
            let (image, iw, ih) = load_svg(text.as_bytes(), &svg).unwrap();
            assert!((iw - w as f32).abs() <= 10. && (ih - h as f32).abs() <= 10., "{iw} {ih}");
            assert!(pixels(&image).0.abs_diff(SVG_SIDE as u32) <= 1);
        }
        assert!(load_svg(b"nothing", &svg).is_err());
    }

    #[test]
    fn a_huge_picture_is_made_to_fit() {
        let big = image::RgbaImage::new(MAX_SIDE * 2, 4);
        let out = fit_texture(Arc::new(RenderImage::new(vec![image::Frame::new(big)])), MAX_SIDE * 2, 4);
        let s = out.size(0);
        assert_eq!((s.width.0, s.height.0), (MAX_SIDE as i32, 2));
    }
}
