//! The accent colour's shades, as rustyfiles reads and makes them (copied from rustyfiles `crates/rf-win/src/accent.rs`
//! at commit e011a6b3, so the add-on's accent is the very colour rustyfiles wears).

/// Shades of the accent, as 0xRRGGBB: `[light3, light2, light1, base, dark1, dark2, dark3]`.
/// Fluent uses `light2` for accents on dark surfaces and `dark1` on light ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccentShades {
    pub shades: [u32; 7],
}

impl AccentShades {
    pub fn light2(&self) -> u32 {
        self.shades[1]
    }

    pub fn dark1(&self) -> u32 {
        self.shades[4]
    }
}

/// Windows' `AccentPalette` registry value is 8 RGBA quadruples; the first seven are the shades.
pub fn parse_palette(raw: &[u8]) -> Option<AccentShades> {
    if raw.len() < 28 {
        return None;
    }
    let mut shades = [0u32; 7];
    for (i, s) in shades.iter_mut().enumerate() {
        let c = &raw[i * 4..i * 4 + 4];
        *s = (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32;
    }
    Some(AccentShades { shades })
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |shift: u32| {
        let (x, y) = (((a >> shift) & 0xFF) as f32, ((b >> shift) & 0xFF) as f32);
        ((x + (y - x) * t).round() as u32).min(255) << shift
    };
    ch(16) | ch(8) | ch(0)
}

/// Shades made from one colour (the accent the user chose in rustyfiles): three lighter, the colour, three darker,
/// laid out like Windows' own palette.
pub fn from_color(base: u32) -> AccentShades {
    let base = base & 0xFF_FFFF;
    AccentShades {
        shades: [
            mix(base, 0xFF_FFFF, 0.54),
            mix(base, 0xFF_FFFF, 0.36),
            mix(base, 0xFF_FFFF, 0.18),
            base,
            mix(base, 0, 0.15),
            mix(base, 0, 0.30),
            mix(base, 0, 0.45),
        ],
    }
}

/// A colour as rustyfiles stores the user's accent: "#1A2B3C", "1a2b3c", or the short "#abc". `None` for anything else.
pub fn parse_hex(text: &str) -> Option<u32> {
    let t = text.trim().trim_start_matches('#');
    if !t.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    match t.len() {
        6 => u32::from_str_radix(t, 16).ok(),
        3 => {
            let d: Vec<u32> = t.chars().filter_map(|c| c.to_digit(16)).collect();
            Some(((d[0] * 17) << 16) | ((d[1] * 17) << 8) | (d[2] * 17))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_palette_reads_seven_rgba_shades() {
        let raw: Vec<u8> = (0..8u8).flat_map(|i| [i, i + 1, i + 2, 0xFF]).collect();
        let p = parse_palette(&raw).unwrap();
        assert_eq!(p.shades[0], 0x000102);
        assert_eq!(p.shades[6], 0x060708);
        assert_eq!(p.light2(), 0x010203);
        assert_eq!(p.dark1(), 0x040506);
        assert_eq!(parse_palette(&raw[..27]), None);
    }

    #[test]
    fn a_palette_from_one_colour_has_it_in_the_middle() {
        let p = from_color(0x0078D4);
        assert_eq!(p.shades[3], 0x0078D4);
        assert_eq!(from_color(0xFF_0078D4).shades[3], 0x0078D4);
        assert_eq!(from_color(0x000000).shades[0], 0x8A8A8A); // 0.54 of the way to white
    }

    #[test]
    fn parse_hex_forms() {
        assert_eq!(parse_hex("#1A2B3C"), Some(0x1A2B3C));
        assert_eq!(parse_hex(" 1a2b3c "), Some(0x1A2B3C));
        assert_eq!(parse_hex("abc"), Some(0xAABBCC));
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex("#GGGGGG"), None);
        assert_eq!(parse_hex(""), None);
    }
}
