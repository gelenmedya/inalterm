//! Colours as Zed's theme files write them: `#RGB`, `#RGBA`, `#RRGGBB` or `#RRGGBBAA`.

use gpui_kit::{Hsla, Rgba};

/// A colour from a Zed theme string; `None` for anything that isn't hex.
pub fn parse_color(s: &str) -> Option<Hsla> {
    let h = s.trim().strip_prefix('#').unwrap_or(s.trim());
    if !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let nib = |i: usize| u8::from_str_radix(&h[i..i + 1], 16).ok().map(|v| v * 17);
    let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    let (r, g, b, a) = match h.len() {
        3 => (nib(0)?, nib(1)?, nib(2)?, 255),
        4 => (nib(0)?, nib(1)?, nib(2)?, nib(3)?),
        6 => (byte(0)?, byte(2)?, byte(4)?, 255),
        8 => (byte(0)?, byte(2)?, byte(4)?, byte(6)?),
        _ => return None,
    };
    let f = |v: u8| v as f32 / 255.0;
    Some(Rgba { r: f(r), g: f(g), b: f(b), a: f(a) }.into())
}

/// Relative luminance (sRGB weights, no gamma: enough to pick black or white text).
pub fn luminance(c: Hsla) -> f32 {
    let c = c.to_rgb();
    0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
}

/// `c` with its alpha multiplied by `a`.
pub fn fade(c: Hsla, a: f32) -> Hsla {
    Hsla { a: c.a * a, ..c }
}

/// `c` made opaque.
pub fn opaque(c: Hsla) -> Hsla {
    Hsla { a: 1.0, ..c }
}

#[cfg(test)]
mod tests {
    use super::{luminance, parse_color};

    #[test]
    fn hex_forms() {
        let full = parse_color("#ff0000").unwrap().to_rgb();
        assert!((full.r - 1.0).abs() < 1e-4 && full.g.abs() < 1e-4 && (full.a - 1.0).abs() < 1e-4);
        let alpha = parse_color("#00ff0080").unwrap();
        assert!((alpha.a - 128.0 / 255.0).abs() < 1e-4);
        let short = parse_color("#fff").unwrap().to_rgb();
        assert!((short.b - 1.0).abs() < 1e-4);
        let short_a = parse_color("#0008").unwrap();
        assert!((short_a.a - 136.0 / 255.0).abs() < 1e-4);
        assert!(parse_color("FFFFFF").is_some());
    }

    #[test]
    fn bad_colours() {
        for s in ["", "#12", "#12345", "red", "#gggggg", "#1234567890"] {
            assert!(parse_color(s).is_none(), "{s}");
        }
    }

    #[test]
    fn luminance_orders_black_and_white() {
        assert!(luminance(parse_color("#000").unwrap()) < 0.01);
        assert!(luminance(parse_color("#fff").unwrap()) > 0.99);
    }
}
