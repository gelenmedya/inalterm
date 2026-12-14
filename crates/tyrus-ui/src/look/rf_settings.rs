//! Base look preferences and defaults: colour mode (light/dark/black), accent, window material (HyperGlass included),
//! theme folder and animations.

use super::accent::parse_hex;

/// Colour mode preference, stored lowercase.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemePref {
    #[default]
    System,
    Light,
    Dark,
    Black,
}

impl ThemePref {
    /// Parses the stored value (or `--theme`); anything unknown follows the system.
    pub fn from_setting(value: &str) -> ThemePref {
        match value.trim().to_ascii_lowercase().as_str() {
            "light" => ThemePref::Light,
            "dark" => ThemePref::Dark,
            "black" => ThemePref::Black,
            _ => ThemePref::System,
        }
    }
}

/// Animation preference: Tyrus moves only when it allows motion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Animations {
    /// As Windows' "Animation effects" says.
    #[default]
    System,
    On,
    Off,
}

/// Window backdrop preference, stored lowercase. `Glass` is HyperGlass (the rf-glass crate).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backdrop {
    #[default]
    Mica,
    MicaAlt,
    Acrylic,
    Solid,
    Glass,
}

impl Animations {
    /// "system", "on" or "off"; anything else is `None`.
    pub fn parse(value: &str) -> Option<Animations> {
        match value.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Animations::System),
            "on" => Some(Animations::On),
            "off" => Some(Animations::Off),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Animations::System => "system",
            Animations::On => "on",
            Animations::Off => "off",
        }
    }
}

impl Backdrop {
    /// Parses the stored backdrop value; anything else is `None`.
    pub fn parse(value: &str) -> Option<Backdrop> {
        match value.trim().to_ascii_lowercase().as_str() {
            "mica" => Some(Backdrop::Mica),
            "micaalt" => Some(Backdrop::MicaAlt),
            "acrylic" => Some(Backdrop::Acrylic),
            "solid" => Some(Backdrop::Solid),
            "glass" | "hyperglass" => Some(Backdrop::Glass),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Backdrop::Mica => "mica",
            Backdrop::MicaAlt => "micaalt",
            Backdrop::Acrylic => "acrylic",
            Backdrop::Solid => "solid",
            Backdrop::Glass => "glass",
        }
    }
}

impl ThemePref {
    pub fn key(self) -> &'static str {
        match self {
            ThemePref::System => "system",
            ThemePref::Light => "light",
            ThemePref::Dark => "dark",
            ThemePref::Black => "black",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RfLook {
    pub theme: ThemePref,
    /// The user's own accent as 0xRRGGBB; `None` means Windows' accent.
    pub accent: Option<u32>,
    pub backdrop: Backdrop,
    pub theme_folder: Option<String>,
    pub animations: Animations,
    /// Settings › Appearance › HyperGlass: frost, tint, refraction, saturation, surface wash (each 0..=100).
    pub hg: [u8; 5],
    /// Settings › HyperGlass › "freeze when behind".
    pub hg_freeze_behind: bool,
}

/// Default HyperGlass parameters: frost, tint, refraction, saturation, surface.
pub const HG_DEFAULT: [u8; 5] = [52, 50, 67, 62, 50];

impl Default for RfLook {
    fn default() -> Self {
        Self {
            theme: ThemePref::default(),
            accent: None,
            backdrop: Backdrop::default(),
            theme_folder: None,
            animations: Animations::default(),
            hg: HG_DEFAULT,
            hg_freeze_behind: false,
        }
    }
}

/// Reads the keys one by one instead of deserializing the whole file so unknown values fall back to their default
/// instead of discarding the whole look.
pub fn parse_settings(text: &str) -> Result<RfLook, String> {
    let table: toml::Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
    let str_of = |key: &str| table.get(key).and_then(|v| v.as_str()).map(str::trim);
    let theme = str_of("theme").map_or(ThemePref::System, ThemePref::from_setting);
    let backdrop = str_of("backdrop").and_then(Backdrop::parse).unwrap_or_default();
    let animations = str_of("animations").and_then(Animations::parse).unwrap_or_default();
    let mut hg = HG_DEFAULT;
    for (slot, key) in hg.iter_mut().zip(["hg_frost", "hg_tint", "hg_refraction", "hg_saturation", "hg_surface"]) {
        if let Some(v) = table.get(key).and_then(|v| v.as_integer()) {
            *slot = v.clamp(0, 100) as u8;
        }
    }
    let hg_freeze_behind = table.get("hg_freeze_behind").and_then(|v| v.as_bool()).unwrap_or(false);
    Ok(RfLook {
        hg,
        hg_freeze_behind,
        animations,
        theme,
        accent: str_of("accent_color").and_then(parse_hex),
        backdrop,
        theme_folder: str_of("theme_folder")
            .filter(|s| !s.is_empty())
            .map(String::from),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_four_keys() {
        let l = parse_settings(
            "theme = \"black\"\naccent_color = \"#FF8800\"\nbackdrop = \"solid\"\ntheme_folder = \"Nord\"\nother = 1",
        )
        .unwrap();
        assert_eq!(
            l,
            RfLook {
                theme: ThemePref::Black,
                accent: Some(0xFF8800),
                backdrop: Backdrop::Solid,
                theme_folder: Some("Nord".into()),
                animations: Animations::System,
                hg: HG_DEFAULT,
                hg_freeze_behind: false,
            }
        );
        assert_eq!(parse_settings("animations = \"on\"").unwrap().animations, Animations::On);
        let hg = parse_settings("hg_frost = 37\nhg_surface = 148\nhg_tint = \"x\"\nhg_freeze_behind = true").unwrap();
        assert_eq!(hg.hg, [37, 50, 67, 62, 100]);
        assert!(hg.hg_freeze_behind);
        assert_eq!(parse_settings("animations = \"off\"").unwrap().animations, Animations::Off);
    }

    #[test]
    fn every_backdrop_value_is_known() {
        for (v, b) in [
            ("mica", Backdrop::Mica),
            ("micaalt", Backdrop::MicaAlt),
            ("acrylic", Backdrop::Acrylic),
            ("solid", Backdrop::Solid),
            ("glass", Backdrop::Glass),
        ] {
            assert_eq!(
                parse_settings(&format!("backdrop = \"{v}\""))
                    .unwrap()
                    .backdrop,
                b
            );
        }
    }

    #[test]
    fn missing_keys_and_empty_values_mean_default() {
        assert_eq!(parse_settings("").unwrap(), RfLook::default());
        assert_eq!(
            parse_settings("accent_color = \"\"\ntheme_folder = \"\"").unwrap(),
            RfLook::default()
        );
    }

    #[test]
    fn unknown_values_mean_default() {
        let l = parse_settings(
            "theme = \"sepia\"\nbackdrop = \"glass2\"\naccent_color = \"red\"\ntheme_folder = 5",
        )
        .unwrap();
        assert_eq!(l, RfLook::default());
    }

    #[test]
    fn broken_toml_is_an_error() {
        assert!(parse_settings("theme = \"dark").is_err());
    }
}
