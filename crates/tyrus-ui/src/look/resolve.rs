//! Everything that decides the look, put together the way rustyfiles' `Palette::for_window` does it, with Tyrus's
//! own overrides on top of rustyfiles' settings.

use gpui_kit::WindowBackgroundAppearance;

use super::accent::{AccentShades, from_color};
use super::palette::{Palette, hex, hexa};
use super::rf_settings::{Animations, Backdrop, RfLook, ThemePref};
use super::theme_folder::{ThemeColors, apply_theme};

/// What the look watcher read from the disk and the registry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sources {
    pub rf: RfLook,
    pub theme: ThemeColors,
    pub windows_accent: Option<AccentShades>,
    /// Mica (and HyperGlass) need Windows 11 22H2. On older systems a see-through window shows black.
    pub mica_supported: bool,
}

/// Tyrus's own choices; `None` follows rustyfiles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Overrides {
    pub theme: Option<ThemePref>,
    pub backdrop: Option<Backdrop>,
    pub animations: Option<Animations>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub palette: Palette,
    /// The stock material to put on the window. With `glass` this is the fallback shown until the glass runs (Mica).
    pub material: WindowBackgroundAppearance,
    /// HyperGlass is wanted (the app attaches rf-glass and turns the window transparent once it runs).
    pub glass: bool,
    /// The effective animations setting.
    pub animations: Animations,
}

impl Look {
    /// Whether things may move. `reduce_motion` is Windows' "Animation effects" off.
    pub fn animate(&self, reduce_motion: bool) -> bool {
        match self.animations {
            Animations::On => true,
            Animations::Off => false,
            Animations::System => !reduce_motion,
        }
    }
}

/// `system_dark`: Windows is in dark mode (used when the theme is left to the system).
pub fn resolve(s: &Sources, o: &Overrides, system_dark: bool) -> Look {
    let theme = o.theme.unwrap_or(s.rf.theme);
    let backdrop = o.backdrop.unwrap_or(s.rf.backdrop);
    let animations = o.animations.unwrap_or(s.rf.animations);
    let own = s.rf.accent.map(from_color);
    let accent = own.as_ref().or(s.windows_accent.as_ref());
    let black = theme == ThemePref::Black;
    let mut p = match theme {
        ThemePref::Light => Palette::light(accent),
        ThemePref::Dark => Palette::dark(accent),
        ThemePref::Black => Palette::black(accent),
        ThemePref::System if system_dark => Palette::dark(accent),
        ThemePref::System => Palette::light(accent),
    };
    let opaque = backdrop == Backdrop::Solid || !s.mica_supported;
    if opaque && !black {
        // Windows 11's plain window colour, as rustyfiles' "Solid" material
        p.window_bg = if p.dark { hex(0x202020) } else { hex(0xF3F3F3) };
    }
    if black && !opaque {
        // black glass: a deep black veil over the backdrop instead of a wall (HyperGlass thins it further, see
        // `theme::glass_washes`)
        p.window_bg = hexa(0x000000, 0.62);
        p.content_bg = hexa(0x000000, 0.55);
    }
    apply_theme(&mut p, &s.theme);
    let material = if opaque {
        // nothing shows through an opaque window, so a see-through theme colour would paint over garbage
        p.window_bg.a = 1.0;
        WindowBackgroundAppearance::Opaque
    } else {
        match backdrop {
            // HyperGlass starts on Mica and keeps it if the glass fails
            Backdrop::Mica | Backdrop::Glass => WindowBackgroundAppearance::MicaBackdrop,
            Backdrop::MicaAlt => WindowBackgroundAppearance::MicaAltBackdrop,
            Backdrop::Acrylic => WindowBackgroundAppearance::Blurred,
            Backdrop::Solid => WindowBackgroundAppearance::Opaque,
        }
    };
    Look {
        palette: p,
        material,
        glass: !opaque && backdrop == Backdrop::Glass,
        animations,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::look::accent::from_color;

    fn with(rf: RfLook) -> Sources {
        Sources { rf, mica_supported: true, ..Default::default() }
    }

    fn r(s: &Sources, dark: bool) -> Look {
        resolve(s, &Overrides::default(), dark)
    }

    #[test]
    fn system_follows_windows() {
        let s = with(RfLook::default());
        assert!(r(&s, true).palette.dark);
        assert!(!r(&s, false).palette.dark);
    }

    #[test]
    fn black_keeps_the_glass() {
        let l = r(&with(RfLook { theme: ThemePref::Black, backdrop: Backdrop::Glass, ..Default::default() }), false);
        assert!(l.glass);
        assert_eq!(l.material, WindowBackgroundAppearance::MicaBackdrop);
        let w = l.palette.window_bg;
        assert!(w.l < 0.001 && w.a < 1.0 && w.a > 0.3, "a black veil: {w:?}");
        assert_eq!(l.palette.text, hex(0xFFFFFF));
    }

    #[test]
    fn black_on_solid_is_opaque_black() {
        let l = r(&with(RfLook { theme: ThemePref::Black, backdrop: Backdrop::Solid, ..Default::default() }), false);
        assert_eq!(l.material, WindowBackgroundAppearance::Opaque);
        assert_eq!(l.palette.window_bg, hex(0x000000));
        assert!(!l.glass);
    }

    #[test]
    fn no_mica_means_opaque_window_and_no_glass() {
        let s = Sources { rf: RfLook { backdrop: Backdrop::Glass, ..Default::default() }, ..Default::default() };
        let l = r(&s, false);
        assert_eq!(l.material, WindowBackgroundAppearance::Opaque);
        assert_eq!(l.palette.window_bg.a, 1.0);
        assert!(!l.glass);
    }

    #[test]
    fn rustyfiles_glass_means_hyperglass_on_mica() {
        let l = r(&with(RfLook { backdrop: Backdrop::Glass, ..Default::default() }), true);
        assert!(l.glass);
        assert_eq!(l.material, WindowBackgroundAppearance::MicaBackdrop);
    }

    #[test]
    fn tyrus_overrides_win() {
        let s = with(RfLook { backdrop: Backdrop::Glass, theme: ThemePref::Light, ..Default::default() });
        let o = Overrides {
            theme: Some(ThemePref::Dark),
            backdrop: Some(Backdrop::Acrylic),
            animations: Some(Animations::Off),
        };
        let l = resolve(&s, &o, false);
        assert!(l.palette.dark);
        assert!(!l.glass);
        assert_eq!(l.material, WindowBackgroundAppearance::Blurred);
        assert!(!l.animate(false));
        let o = Overrides { backdrop: Some(Backdrop::Glass), ..Default::default() };
        assert!(resolve(&with(RfLook::default()), &o, true).glass);
    }

    #[test]
    fn animations_follow_the_system_by_default() {
        let l = r(&with(RfLook::default()), true);
        assert!(l.animate(false));
        assert!(!l.animate(true));
    }

    #[test]
    fn own_accent_beats_windows_accent() {
        let s = Sources {
            windows_accent: Some(from_color(0x00FF00)),
            ..with(RfLook { accent: Some(0xFF0000), ..Default::default() })
        };
        assert_eq!(r(&s, true).palette.accent, hex(from_color(0xFF0000).light2()));
    }

    #[test]
    fn theme_folder_applies_after_solid() {
        let s = Sources {
            theme: ThemeColors { dark: vec![("window_bg".into(), hex(0x112233))], light: vec![] },
            ..with(RfLook { theme: ThemePref::Dark, backdrop: Backdrop::Solid, ..Default::default() })
        };
        assert_eq!(r(&s, true).palette.window_bg, hex(0x112233));
    }
}
