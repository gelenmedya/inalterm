//! rustyfiles' palette, so Tyrus looks like a part of it. Copied from HyperTask (by inalterm's author, MIT), which
//! copied it from rustyfiles `crates/rf-app/src/theme.rs` (`Palette::light`, `dark`, `black`). Keep them in step.

use gpui_kit::{Hsla, rgb};

use super::accent::AccentShades;

pub fn hex(c: u32) -> Hsla {
    rgb(c).into()
}

pub fn hexa(c: u32, a: f32) -> Hsla {
    let mut h: Hsla = rgb(c).into();
    h.a = a;
    h
}

/// The keys are the ones a rustyfiles `theme.toml` can set (docs/themes.md there), so a user's theme folder colours
/// Tyrus too.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub dark: bool,
    pub window_bg: Hsla,
    pub titlebar_bg: Hsla,
    pub sidebar_bg: Hsla,
    pub content_bg: Hsla,
    pub card_bg: Hsla,
    pub bar_bg: Hsla,
    pub tile_bg: Hsla,
    pub tile_hover: Hsla,
    pub border: Hsla,
    pub divider: Hsla,
    pub text: Hsla,
    pub text_secondary: Hsla,
    pub text_tertiary: Hsla,
    pub accent: Hsla,
    pub accent_text: Hsla,
    pub hover: Hsla,
    pub pressed: Hsla,
    pub selection: Hsla,
    pub selection_border: Hsla,
    pub tab_active: Hsla,
    pub danger: Hsla,
}

impl Palette {
    // Fluent (Windows 11) values: chrome is Mica, content sits on one translucent layer, selection is a quiet neutral
    // fill plus an accent pill, and the accent is the user's own.
    pub fn light(accent: Option<&AccentShades>) -> Self {
        let accent = accent.map(|a| a.dark1()).unwrap_or(0x005FB8);
        Self {
            dark: false,
            window_bg: hexa(0xF3F3F3, 0.30),
            titlebar_bg: hexa(0xEBEBEB, 0.0),
            sidebar_bg: hexa(0xFFFFFF, 0.0),
            content_bg: hexa(0xFFFFFF, 0.50),
            card_bg: hex(0xF9F9F9),
            bar_bg: hexa(0xF9F9F9, 0.0),
            tile_bg: hexa(0xFFFFFF, 0.70),
            tile_hover: hexa(0xF9F9F9, 0.50),
            border: hexa(0x000000, 0.07),
            divider: hexa(0x000000, 0.07),
            text: hexa(0x000000, 0.90),
            text_secondary: hexa(0x000000, 0.62),
            text_tertiary: hexa(0x000000, 0.45),
            accent: hex(accent),
            accent_text: hex(0xFFFFFF),
            hover: hexa(0x000000, 0.04),
            pressed: hexa(0x000000, 0.07),
            selection: hexa(0x000000, 0.06),
            selection_border: hexa(accent, 0.55),
            tab_active: hexa(0xFFFFFF, 0.70),
            danger: hex(0xC42B1C),
        }
    }

    pub fn dark(accent: Option<&AccentShades>) -> Self {
        let accent = accent.map(|a| a.light2()).unwrap_or(0x60CDFF);
        Self {
            dark: true,
            // a neutral wash over Mica: keeps its depth but tames a strongly coloured wallpaper
            window_bg: hexa(0x202020, 0.40),
            titlebar_bg: hexa(0x1C1C1C, 0.0),
            sidebar_bg: hexa(0x000000, 0.0),
            content_bg: hexa(0x141414, 0.45),
            card_bg: hex(0x2C2C2C),
            bar_bg: hexa(0x2C2C2C, 0.0),
            tile_bg: hexa(0xFFFFFF, 0.0512),
            tile_hover: hexa(0xFFFFFF, 0.0837),
            border: hexa(0xFFFFFF, 0.08),
            divider: hexa(0xFFFFFF, 0.07),
            text: hexa(0xFFFFFF, 0.94),
            text_secondary: hexa(0xFFFFFF, 0.70),
            text_tertiary: hexa(0xFFFFFF, 0.46),
            accent: hex(accent),
            // Fluent: text on a light accent fill is dark
            accent_text: hexa(0x000000, 0.90),
            hover: hexa(0xFFFFFF, 0.06),
            pressed: hexa(0xFFFFFF, 0.10),
            selection: hexa(0xFFFFFF, 0.085),
            selection_border: hexa(accent, 0.55),
            tab_active: hexa(0xFFFFFF, 0.06),
            danger: hex(0xFF99A4),
        }
    }

    /// Pure black for OLED screens: the dark palette with every surface black and opaque, the text white, and the
    /// lines and fills just bright enough to be seen on black.
    pub fn black(accent: Option<&AccentShades>) -> Self {
        Self {
            window_bg: hex(0x000000),
            titlebar_bg: hexa(0x000000, 0.0),
            sidebar_bg: hexa(0x000000, 0.0),
            content_bg: hex(0x000000),
            card_bg: hex(0x0A0A0A),
            bar_bg: hexa(0x000000, 0.0),
            tile_bg: hexa(0xFFFFFF, 0.04),
            tile_hover: hexa(0xFFFFFF, 0.08),
            border: hexa(0xFFFFFF, 0.14),
            divider: hexa(0xFFFFFF, 0.12),
            text: hex(0xFFFFFF),
            text_secondary: hexa(0xFFFFFF, 0.72),
            text_tertiary: hexa(0xFFFFFF, 0.50),
            hover: hexa(0xFFFFFF, 0.08),
            pressed: hexa(0xFFFFFF, 0.12),
            selection: hexa(0xFFFFFF, 0.11),
            tab_active: hexa(0xFFFFFF, 0.08),
            ..Self::dark(accent)
        }
    }

    /// The shade of every other row: a faint wash of the text colour, so it shows on any theme.
    pub fn stripe(&self) -> Hsla {
        Hsla {
            a: if self.dark { 0.035 } else { 0.03 },
            ..self.text
        }
    }

    /// The colour a `theme.toml` key names; `None` for a key that isn't a palette colour.
    pub fn field_mut(&mut self, key: &str) -> Option<&mut Hsla> {
        Some(match key {
            "window_bg" => &mut self.window_bg,
            "titlebar_bg" => &mut self.titlebar_bg,
            "sidebar_bg" => &mut self.sidebar_bg,
            "content_bg" => &mut self.content_bg,
            "card_bg" => &mut self.card_bg,
            "bar_bg" => &mut self.bar_bg,
            "tile_bg" => &mut self.tile_bg,
            "tile_hover" => &mut self.tile_hover,
            "border" => &mut self.border,
            "divider" => &mut self.divider,
            "text" => &mut self.text,
            "text_secondary" => &mut self.text_secondary,
            "text_tertiary" => &mut self.text_tertiary,
            "accent" => &mut self.accent,
            "accent_text" => &mut self.accent_text,
            "hover" => &mut self.hover,
            "pressed" => &mut self.pressed,
            "selection" => &mut self.selection,
            "selection_border" => &mut self.selection_border,
            "tab_active" => &mut self.tab_active,
            "danger" => &mut self.danger,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::look::accent::from_color;

    const THEME_KEYS: [&str; 21] = [
        "window_bg",
        "titlebar_bg",
        "sidebar_bg",
        "content_bg",
        "card_bg",
        "bar_bg",
        "tile_bg",
        "tile_hover",
        "border",
        "divider",
        "text",
        "text_secondary",
        "text_tertiary",
        "accent",
        "accent_text",
        "hover",
        "pressed",
        "selection",
        "selection_border",
        "tab_active",
        "danger",
    ];

    #[test]
    fn dark_accent_is_light2_and_light_accent_is_dark1() {
        let a = from_color(0x0078D4);
        assert_eq!(Palette::dark(Some(&a)).accent, hex(a.light2()));
        assert_eq!(Palette::light(Some(&a)).accent, hex(a.dark1()));
        assert_eq!(Palette::black(Some(&a)).accent, hex(a.light2()));
    }

    #[test]
    fn no_accent_uses_fluent_defaults() {
        assert_eq!(Palette::light(None).accent, hex(0x005FB8));
        assert_eq!(Palette::dark(None).accent, hex(0x60CDFF));
    }

    #[test]
    fn black_is_opaque_black_with_white_text() {
        let p = Palette::black(None);
        assert_eq!(p.window_bg, hex(0x000000));
        assert_eq!(p.content_bg, hex(0x000000));
        assert_eq!(p.text, hex(0xFFFFFF));
        assert!(p.dark);
    }

    #[test]
    fn every_theme_key_has_a_field() {
        let mut p = Palette::dark(None);
        for k in THEME_KEYS {
            assert!(p.field_mut(k).is_some(), "{k}");
        }
        assert!(p.field_mut("address_bg").is_none());
        assert!(p.field_mut("nope").is_none());
    }

    #[test]
    fn field_mut_reaches_the_named_field() {
        let mut p = Palette::light(None);
        *p.field_mut("danger").unwrap() = hex(0x123456);
        assert_eq!(p.danger, hex(0x123456));
    }

    #[test]
    fn stripe_is_a_faint_wash_of_the_text() {
        assert_eq!(Palette::dark(None).stripe().a, 0.035);
        assert_eq!(Palette::light(None).stripe().a, 0.03);
    }
}
