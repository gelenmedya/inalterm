//! Cell colours: the program's colour (named, 256-colour or true colour) through the theme's ANSI set, with the
//! program's own palette changes (OSC 4/10/11) on top.

use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use gpui_kit::{Hsla, Rgba};
use tyrus_ui::TerminalColors;

pub fn rgb_to_hsla(c: Rgb) -> Hsla {
    Rgba { r: c.r as f32 / 255.0, g: c.g as f32 / 255.0, b: c.b as f32 / 255.0, a: 1.0 }.into()
}

pub fn hsla_to_rgb(c: Hsla) -> Rgb {
    let c = c.to_rgb();
    let u = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgb { r: u(c.r), g: u(c.g), b: u(c.b) }
}

/// Converts a GPUI `TerminalColors` palette to a plain RGB [`tyrus_proto::PaletteRgb`] for `tyrus-engine`/`tyrus-daemon`.
pub fn to_palette_rgb(t: &TerminalColors) -> tyrus_proto::PaletteRgb {
    let arr = |c: Hsla| {
        let r = hsla_to_rgb(c);
        [r.r, r.g, r.b]
    };
    let mut ansi = [[0u8; 3]; 16];
    for (i, &c) in t.ansi.iter().enumerate() {
        ansi[i] = arr(c);
    }
    let mut dim = [[0u8; 3]; 8];
    for (i, &c) in t.dim.iter().enumerate() {
        dim[i] = arr(c);
    }
    tyrus_proto::PaletteRgb {
        foreground: arr(t.foreground),
        background: arr(t.background),
        cursor: arr(t.cursor),
        bright_foreground: arr(t.bright_foreground),
        dim_foreground: arr(t.dim_foreground),
        ansi,
        dim,
    }
}

/// Colour 16..256 of the xterm palette: the 6×6×6 cube, then 24 greys.
pub fn xterm_256(index: u8) -> Rgb {
    debug_assert!(index >= 16);
    if index < 232 {
        let i = index - 16;
        let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
        Rgb { r: level(i / 36), g: level(i / 6 % 6), b: level(i % 6) }
    } else {
        let v = 8 + (index - 232) * 10;
        Rgb { r: v, g: v, b: v }
    }
}

/// The colour of palette entry `index` (0..256 the ANSI and xterm colours, 256.. the named ones), with the program's
/// overrides. Used for drawing and to answer colour queries (OSC 4/10/11 with `?`).
pub fn palette_color(index: usize, overrides: &Colors, theme: &TerminalColors) -> Hsla {
    if let Some(c) = overrides[index] {
        return rgb_to_hsla(c);
    }
    match index {
        0..16 => theme.ansi[index],
        16..256 => rgb_to_hsla(xterm_256(index as u8)),
        _ => named(index, theme),
    }
}

fn named(index: usize, t: &TerminalColors) -> Hsla {
    const FG: usize = NamedColor::Foreground as usize;
    const BG: usize = NamedColor::Background as usize;
    const CURSOR: usize = NamedColor::Cursor as usize;
    const DIM_BLACK: usize = NamedColor::DimBlack as usize;
    const DIM_WHITE: usize = NamedColor::DimWhite as usize;
    const BRIGHT_FG: usize = NamedColor::BrightForeground as usize;
    const DIM_FG: usize = NamedColor::DimForeground as usize;
    match index {
        FG => t.foreground,
        BG => t.background,
        CURSOR => t.cursor,
        DIM_BLACK..=DIM_WHITE => t.dim[index - DIM_BLACK],
        BRIGHT_FG => t.bright_foreground,
        DIM_FG => t.dim_foreground,
        _ => t.foreground,
    }
}

/// A cell's text colour. Bold makes the eight normal colours bright; dim takes the dim variant.
pub fn foreground(color: Color, flags: Flags, overrides: &Colors, theme: &TerminalColors) -> Hsla {
    let bold = flags.contains(Flags::BOLD);
    let dim = flags.contains(Flags::DIM);
    match color {
        Color::Spec(rgb) => dim_if(rgb_to_hsla(rgb), dim, theme),
        Color::Indexed(i) => {
            let i = i as usize;
            if i < 8 && dim {
                return palette_color(NamedColor::DimBlack as usize + i, overrides, theme);
            }
            let i = if i < 8 && bold { i + 8 } else { i };
            palette_color(i, overrides, theme)
        }
        Color::Named(n) => {
            let i = n as usize;
            if i < 8 {
                if dim {
                    return palette_color(NamedColor::DimBlack as usize + i, overrides, theme);
                }
                return palette_color(if bold { i + 8 } else { i }, overrides, theme);
            }
            if n == NamedColor::Foreground {
                if dim {
                    return palette_color(NamedColor::DimForeground as usize, overrides, theme);
                }
                if bold && overrides[i].is_none() {
                    return theme.bright_foreground;
                }
            }
            dim_if(palette_color(i, overrides, theme), dim && i < 256, theme)
        }
    }
}

fn dim_if(c: Hsla, dim: bool, theme: &TerminalColors) -> Hsla {
    if !dim {
        return c;
    }
    let (a, b) = (c.to_rgb(), theme.background.to_rgb());
    let l = |x: f32, y: f32| x + (y - x) * 0.35;
    Rgba { r: l(a.r, b.r), g: l(a.g, b.g), b: l(a.b, b.b), a: 1.0 }.into()
}

/// A cell's background, or `None` for the default background (not drawn: the terminal's surface shows).
pub fn background(color: Color, overrides: &Colors, theme: &TerminalColors) -> Option<Hsla> {
    match color {
        Color::Named(NamedColor::Background) => {
            overrides[NamedColor::Background as usize].map(rgb_to_hsla)
        }
        Color::Named(n) => Some(palette_color(n as usize, overrides, theme)),
        Color::Indexed(i) => Some(palette_color(i as usize, overrides, theme)),
        Color::Spec(rgb) => Some(rgb_to_hsla(rgb)),
    }
}

#[cfg(test)]
mod tests {
    use super::{background, foreground, xterm_256};
    use alacritty_terminal::term::cell::Flags;
    use alacritty_terminal::term::color::Colors;
    use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
    use tyrus_ui::TerminalColors;
    use tyrus_ui::look::{Palette, hex};

    fn theme() -> TerminalColors {
        let mut p = Palette::dark(None);
        p.accent = hex(0x3366FF);
        TerminalColors::for_palette(&p)
    }

    #[test]
    fn the_256_colour_cube_and_greys() {
        assert_eq!(xterm_256(16), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(xterm_256(196), Rgb { r: 255, g: 0, b: 0 });
        assert_eq!(xterm_256(231), Rgb { r: 255, g: 255, b: 255 });
        assert_eq!(xterm_256(232), Rgb { r: 8, g: 8, b: 8 });
        assert_eq!(xterm_256(255), Rgb { r: 238, g: 238, b: 238 });
    }

    #[test]
    fn bold_brightens_the_normal_colours_and_dim_dims() {
        let t = theme();
        let o = Colors::default();
        let red = Color::Named(NamedColor::Red);
        assert_eq!(foreground(red, Flags::empty(), &o, &t), t.ansi[1]);
        assert_eq!(foreground(red, Flags::BOLD, &o, &t), t.ansi[9]);
        assert_eq!(foreground(red, Flags::DIM, &o, &t), t.dim[1]);
        assert_eq!(foreground(Color::Indexed(2), Flags::BOLD, &o, &t), t.ansi[10]);
        // bright and 256 colours are not changed by bold
        assert_eq!(foreground(Color::Indexed(12), Flags::BOLD, &o, &t), t.ansi[12]);
    }

    #[test]
    fn the_default_background_is_not_drawn_unless_the_program_changed_it() {
        let t = theme();
        let mut o = Colors::default();
        assert_eq!(background(Color::Named(NamedColor::Background), &o, &t), None);
        o[NamedColor::Background as usize] = Some(Rgb { r: 1, g: 2, b: 3 });
        assert!(background(Color::Named(NamedColor::Background), &o, &t).is_some());
        assert_eq!(background(Color::Indexed(4), &Colors::default(), &t), Some(t.ansi[4]));
    }

    #[test]
    fn program_overrides_win() {
        let t = theme();
        let mut o = Colors::default();
        o[1] = Some(Rgb { r: 255, g: 255, b: 0 });
        let c = foreground(Color::Named(NamedColor::Red), Flags::empty(), &o, &t).to_rgb();
        assert!((c.r - 1.0).abs() < 1e-3 && (c.g - 1.0).abs() < 1e-3 && c.b.abs() < 1e-3);
    }
}
