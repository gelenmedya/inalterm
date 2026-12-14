//! A rustyfiles theme folder's colours (`<settings folder>\themes\<name>\theme.toml`, see rustyfiles' docs/themes.md),
//! laid over the palette the same way rustyfiles does it. Its icons are rustyfiles' business and are ignored.

use std::path::{Path, PathBuf};

use gpui_kit::Hsla;

use super::palette::Palette;

/// The keys a theme may set: the palette's colours (rustyfiles' `themes::COLOR_KEYS`).
const COLOR_KEYS: [&str; 21] = [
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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThemeColors {
    pub dark: Vec<(String, Hsla)>,
    pub light: Vec<(String, Hsla)>,
}

/// Where the named theme's colours live. A theme is a folder IN the themes folder: one plain name, never a path out of
/// it or onto another drive or server (rustyfiles had a report of an imported settings file naming `\\host\share`).
pub fn theme_toml_path(config_dir: &Path, name: &str) -> Option<PathBuf> {
    let plain = !name.is_empty() && !name.contains(['/', '\\', ':']) && name != "." && name != "..";
    plain.then(|| config_dir.join("themes").join(name).join("theme.toml"))
}

/// `[dark]` and `[light]` of a `theme.toml`. A colour that can't be read is left out and logged; the rest still apply.
pub fn parse_theme_colors(text: &str) -> Result<ThemeColors, String> {
    let table: toml::Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
    let part = |mode: &str| -> Vec<(String, Hsla)> {
        let Some(toml::Value::Table(t)) = table.get(mode) else {
            return Vec::new();
        };
        t.iter()
            .filter(|(k, _)| COLOR_KEYS.contains(&k.as_str()))
            .filter_map(|(k, v)| match v.as_str().and_then(parse_color) {
                Some(c) => Some((k.clone(), c)),
                None => {
                    log::warn!("theme: {mode}.{k} is not a #RRGGBB or #RRGGBBAA colour");
                    None
                }
            })
            .collect()
    };
    Ok(ThemeColors {
        dark: part("dark"),
        light: part("light"),
    })
}

/// `#RRGGBB` or `#RRGGBBAA`, as rustyfiles' `themes::parse_hex`.
fn parse_color(s: &str) -> Option<Hsla> {
    let h = s.trim().strip_prefix('#')?;
    let v = u32::from_str_radix(h, 16).ok()?;
    match h.len() {
        6 => Some(gpui_kit::rgb(v).into()),
        8 => Some(gpui_kit::rgba(v).into()),
        _ => None,
    }
}

/// Puts the theme's colours over a palette: its `[dark]` set over a dark palette, `[light]` over a light one.
pub fn apply_theme(p: &mut Palette, t: &ThemeColors) {
    let set = if p.dark { &t.dark } else { &t.light };
    for (k, c) in set {
        if let Some(slot) = p.field_mut(k) {
            *slot = *c;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::look::palette::{hex, hexa};

    #[test]
    fn theme_folder_must_be_one_plain_name() {
        let d = Path::new(r"C:\cfg");
        assert_eq!(
            theme_toml_path(d, "Nord"),
            Some(PathBuf::from(r"C:\cfg\themes\Nord\theme.toml"))
        );
        for bad in [
            "",
            ".",
            "..",
            r"..\x",
            "a/b",
            r"C:\x",
            r"\\host\share",
            "C:",
        ] {
            assert_eq!(theme_toml_path(d, bad), None, "{bad}");
        }
    }

    #[test]
    fn theme_colours_overlay_only_their_mode() {
        let t = parse_theme_colors(
            "[dark]\naccent = \"#88C0D0\"\nnope = \"#000000\"\n[light]\ntext = \"#11223344\"",
        )
        .unwrap();
        let mut d = Palette::dark(None);
        apply_theme(&mut d, &t);
        assert_eq!(d.accent, hex(0x88C0D0));
        assert_eq!(d.text, Palette::dark(None).text);
        let mut l = Palette::light(None);
        apply_theme(&mut l, &t);
        assert_eq!(l.text, hexa(0x112233, 0x44 as f32 / 255.0));
        assert_eq!(l.accent, Palette::light(None).accent);
    }

    #[test]
    fn unreadable_colours_are_skipped() {
        let t = parse_theme_colors("[dark]\naccent = \"blue\"\ntext = \"#FFFFFF\"\nborder = 7")
            .unwrap();
        assert_eq!(t.dark, vec![("text".to_string(), hex(0xFFFFFF))]);
        assert!(t.light.is_empty());
    }

    #[test]
    fn broken_theme_file_is_an_error() {
        assert!(parse_theme_colors("[dark").is_err());
    }
}
