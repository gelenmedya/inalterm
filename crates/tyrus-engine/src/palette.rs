//! Pure-RGB palette lookup (zero GPUI dependency) for answering OSC 4/10/11/12 colour queries inside `tyrus-engine`.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{NamedColor, Rgb};
use tyrus_proto::PaletteRgb;

/// Colour 16..256 of the xterm palette: the 6x6x6 cube, then 24 greys.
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

fn to_rgb(c: [u8; 3]) -> Rgb {
    Rgb { r: c[0], g: c[1], b: c[2] }
}

/// Resolves palette index `0..256` and named colours (`Foreground`, `Background`, `Cursor`, `Dim*`, ...) to `Rgb`.
pub fn palette_rgb(index: usize, overrides: &Colors, theme: &PaletteRgb) -> Rgb {
    if let Some(c) = overrides[index] {
        return c;
    }
    const FG: usize = NamedColor::Foreground as usize;
    const BG: usize = NamedColor::Background as usize;
    const CURSOR: usize = NamedColor::Cursor as usize;
    const DIM_BLACK: usize = NamedColor::DimBlack as usize;
    const DIM_WHITE: usize = NamedColor::DimWhite as usize;
    const BRIGHT_FG: usize = NamedColor::BrightForeground as usize;
    const DIM_FG: usize = NamedColor::DimForeground as usize;
    match index {
        0..16 => to_rgb(theme.ansi[index]),
        16..256 => xterm_256(index as u8),
        FG => to_rgb(theme.foreground),
        BG => to_rgb(theme.background),
        CURSOR => to_rgb(theme.cursor),
        DIM_BLACK..=DIM_WHITE => to_rgb(theme.dim[index - DIM_BLACK]),
        BRIGHT_FG => to_rgb(theme.bright_foreground),
        DIM_FG => to_rgb(theme.dim_foreground),
        _ => to_rgb(theme.foreground),
    }
}
