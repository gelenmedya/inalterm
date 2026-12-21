//! Tyrus's own settings (`%APPDATA%\tyrus\settings.toml`). A `Settings` global holds them; the look watcher
//! reloads the file when it changes on disk, and `Settings::update` saves what the settings page changes.
//!
//! The look keys ("theme", "backdrop", "animations") use "inherit" for default behaviour.

use std::collections::BTreeMap;

use gpui_kit::{App, Global};
use serde::{Deserialize, Serialize};

use crate::look::rf_settings::{Animations, Backdrop, ThemePref};
use crate::look::resolve::Overrides;

pub const INHERIT: &str = "inherit";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// "inherit", "system", "light", "dark" or "black".
    pub theme: String,
    /// "inherit", "glass" (HyperGlass), "mica", "micaalt", "acrylic" or "solid".
    pub backdrop: String,
    /// "inherit", "system", "on" or "off".
    pub animations: String,
    /// "inherit" (`--lang`, else Windows'), "en" or "tr".
    pub language: String,
    /// The terminal font; the fallbacks in `theme::Fonts` follow it.
    pub font_family: String,
    pub font_size: f32,
    /// Line height as a multiple of the font size.
    pub line_height: f32,
    /// The interface font; empty is the system's.
    pub ui_font_family: String,
    /// How much of the terminal's background is painted over the window material (0 shows all of the glass, 1 none).
    pub terminal_opacity: f32,
    /// Id of the shell new terminals start (`tyrus_term::ShellProfile::id`); empty picks the best one found.
    pub default_shell: String,
    /// Starting directory for new terminals (e.g. "$HOME", "~", "/home/user/code", "C:\\Projects"); empty follows the
    /// active terminal's folder or falls back to the home directory.
    pub default_dir: String,
    /// What opens a file from the tree, as typed in a shell ("micro", "nvim -R"); empty takes $VISUAL, $EDITOR or the
    /// first of nvim, vim, micro and nano that is there.
    pub editor: String,
    /// "block", "bar" or "underline".
    pub cursor_style: String,
    pub cursor_blink: bool,
    pub copy_on_select: bool,
    /// Lines of history each terminal keeps.
    pub scrollback: u32,
    /// Host terminals in the headless `tyrus-daemon` for session persistence and agent IPC (`tyrus-ctl` / MCP).
    pub daemon: bool,
    /// What happens when closing the last window while processes/agents are still running: "ask", "detach", or "quit".
    pub on_close: String,
    /// The file tree is open when a window starts (off by default: the logo or its shortcut opens it).
    pub show_file_tree: bool,
    /// The file tree follows the active terminal's folder.
    pub follow_cwd: bool,
    /// The file tree shows hidden and system files (dimmed).
    pub show_hidden: bool,
    /// The applied Zed theme ("" for none: the default look).
    pub zed_theme: String,
    /// The applied Zed icon theme ("" for the built-in icons).
    pub zed_icon_theme: String,
    /// The accent as "#RRGGBB"; empty takes the theme's (or Windows').
    pub accent: String,
    /// How much colour lies over a see-through backdrop, 0..=100; -1 uses the default.
    pub tint: i32,
    /// The modifier (or modifiers) "super-" stands for in `shortcuts`: "alt", "win", "ctrl-shift"...
    pub super_key: String,
    /// The shortcuts that were changed: an action's name and its keys ("super-t", "ctrl-shift-t"; none turns it off).
    /// The rest keep their defaults. Last, since TOML wants tables after plain values.
    #[serde(with = "key_lists", skip_serializing_if = "BTreeMap::is_empty")]
    pub shortcuts: BTreeMap<String, Vec<String>>,
}

/// `name = "keys"` or `name = ["keys", "keys"]`. An entry that is neither is left out, so it does not take the others
/// with it.
mod key_lists {
    use std::collections::BTreeMap;

    use serde::de::IgnoredAny;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    enum Keys {
        One(String),
        Many(Vec<String>),
        #[serde(skip_serializing)]
        Other(IgnoredAny),
    }

    pub fn serialize<S: Serializer>(map: &BTreeMap<String, Vec<String>>, s: S) -> Result<S::Ok, S::Error> {
        s.collect_map(map.iter().map(|(name, keys)| {
            (name, if let [one] = keys.as_slice() { Keys::One(one.clone()) } else { Keys::Many(keys.clone()) })
        }))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, Vec<String>>, D::Error> {
        let map = BTreeMap::<String, Keys>::deserialize(d)?;
        Ok(map
            .into_iter()
            .filter_map(|(name, keys)| {
                let keys = match keys {
                    Keys::One(k) => vec![k],
                    Keys::Many(k) => k,
                    Keys::Other(_) => {
                        log::warn!("settings.toml: the shortcut `{name}` can't be read; using the default");
                        return None;
                    }
                };
                Some((name, keys.into_iter().filter(|k| !k.trim().is_empty()).collect()))
            })
            .collect())
    }
}

/// How Tyrus comes out of the box: what a new install has until something is changed.
impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: INHERIT.into(),
            backdrop: "acrylic".into(),
            animations: "off".into(),
            language: "en".into(),
            font_family: "Consolas".into(),
            font_size: 13.0,
            line_height: 1.3,
            ui_font_family: String::new(),
            terminal_opacity: 0.72,
            default_shell: String::new(),
            default_dir: String::new(),
            editor: String::new(),
            cursor_style: "bar".into(),
            cursor_blink: true,
            copy_on_select: true,
            scrollback: 10_000,
            daemon: true,
            on_close: "ask".into(),
            show_file_tree: false,
            follow_cwd: true,
            show_hidden: true,
            zed_theme: "Tyrus Night".into(),
            zed_icon_theme: String::new(),
            accent: "#4CC2FF".into(),
            tint: -1,
            super_key: "alt".into(),
            shortcuts: BTreeMap::new(),
        }
    }
}

impl Global for Settings {}

impl Settings {
    /// Reads the file. A key that can't be read keeps its default and the rest still apply; a file that isn't TOML is
    /// an error (most likely written right now).
    pub fn parse(text: &str) -> Result<Settings, String> {
        let user: toml::Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
        let mut good = toml::Table::new();
        for (k, v) in user {
            let mut trial = good.clone();
            trial.insert(k.clone(), v);
            if trial.clone().try_into::<Settings>().is_ok() {
                good = trial;
            } else {
                log::warn!("settings.toml: `{k}` has a value that can't be read; using the default");
            }
        }
        good.try_into::<Settings>().map(Settings::sanitized).map_err(|e| e.to_string())
    }

    /// Numbers inside the range that makes sense.
    pub fn sanitized(mut self) -> Settings {
        let d = Settings::default();
        let fix = |v: f32, lo: f32, hi: f32, dflt: f32| if v.is_finite() { v.clamp(lo, hi) } else { dflt };
        self.font_size = fix(self.font_size, 6.0, 72.0, d.font_size);
        self.line_height = fix(self.line_height, 0.8, 3.0, d.line_height);
        self.terminal_opacity = fix(self.terminal_opacity, 0.0, 1.0, d.terminal_opacity);
        self.scrollback = self.scrollback.min(1_000_000);
        self.tint = self.tint.clamp(-1, 100);
        if self.accent_color().is_none() {
            self.accent.clear();
        }
        if self.font_family.trim().is_empty() {
            self.font_family = d.font_family;
        }
        self
    }

    /// The accent the user chose, as 0xRRGGBB.
    pub fn accent_color(&self) -> Option<u32> {
        let h = self.accent.trim().trim_start_matches('#');
        (h.len() == 6).then(|| u32::from_str_radix(h, 16).ok()).flatten()
    }

    /// The tint the user chose (`None` uses the default).
    pub fn own_tint(&self) -> Option<u8> {
        u8::try_from(self.tint).ok()
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }

    /// The file's contents, `None` when there is none.
    pub fn load() -> Option<Result<Settings, String>> {
        let path = crate::paths::settings_file();
        match std::fs::read_to_string(&path) {
            Ok(text) => Some(Settings::parse(&text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => Some(Err(e.to_string())),
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        crate::paths::write_atomic(&crate::paths::settings_file(), self.to_toml().as_bytes())
    }

    /// The look keys as overrides of the base defaults.
    pub fn overrides(&self) -> Overrides {
        fn own(v: &str) -> Option<&str> {
            let v = v.trim();
            (!v.eq_ignore_ascii_case(INHERIT) && !v.is_empty()).then_some(v)
        }
        Overrides {
            theme: own(&self.theme).map(ThemePref::from_setting),
            backdrop: own(&self.backdrop).and_then(Backdrop::parse),
            animations: own(&self.animations).and_then(Animations::parse),
        }
    }

    pub fn get(cx: &App) -> &Settings {
        cx.global::<Settings>()
    }

    /// Changes the settings, saves them (on a background thread) and tells every observer of the global. The theme is
    /// re-resolved by `theme::init`'s observer.
    pub fn update(cx: &mut App, f: impl FnOnce(&mut Settings)) {
        let mut next = cx.global::<Settings>().clone();
        f(&mut next);
        let next = next.sanitized();
        if &next == cx.global::<Settings>() {
            return;
        }
        // Saves run on threads; a newer change makes an older, still waiting save a no-op, so the file always ends
        // with the last value even when changes come fast (a slider being dragged).
        static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let generation = GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let copy = next.clone();
        std::thread::spawn(move || {
            let _one_at_a_time = WRITING.lock();
            if GENERATION.load(std::sync::atomic::Ordering::SeqCst) != generation {
                return;
            }
            if let Err(e) = copy.save() {
                log::warn!("saving settings.toml: {e}");
            }
        });
        cx.set_global(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_is_defaults() {
        assert_eq!(Settings::parse("").unwrap(), Settings::default());
    }

    #[test]
    fn a_new_install_has_our_look() {
        let s = Settings::default();
        assert_eq!(s.clone().sanitized(), s);
        assert_eq!(s.overrides().backdrop, Some(Backdrop::Acrylic));
        assert_eq!(s.overrides().animations, Some(Animations::Off));
        assert_eq!(s.accent_color(), Some(0x4CC2FF));
    }

    #[test]
    fn a_bad_key_keeps_its_default_only() {
        let s = Settings::parse("font_size = \"big\"\nfont_family = \"Consolas\"\nunknown = 3").unwrap();
        assert_eq!(s.font_size, Settings::default().font_size);
        assert_eq!(s.font_family, "Consolas");
    }

    #[test]
    fn numbers_are_clamped() {
        let s = Settings::parse("font_size = 500.0\nterminal_opacity = -1.0").unwrap();
        assert_eq!((s.font_size, s.terminal_opacity), (72.0, 0.0));
    }

    #[test]
    fn accent_and_tint_are_checked() {
        let s = Settings::parse("accent = \"#12AB4f\"\ntint = 400").unwrap();
        assert_eq!(s.accent_color(), Some(0x12AB4F));
        assert_eq!(s.own_tint(), Some(100));
        let s = Settings::parse("accent = \"teal\"\ntint = -9").unwrap();
        assert_eq!((s.accent.as_str(), s.own_tint()), ("", None));
    }

    #[test]
    fn round_trip() {
        let s = Settings { backdrop: "glass".into(), font_size: 15.0, default_shell: "wsl:archlinux".into(), default_dir: "$HOME".into(), ..Settings::default() };
        assert_eq!(Settings::parse(&s.to_toml()).unwrap(), s);
    }

    #[test]
    fn shortcuts_round_trip() {
        let text = "super_key = \"win\"\n[shortcuts]\nnew_tab = \"super-t\"\nfind = [\"f3\", \"ctrl-f\"]\ncopy = \"\"\npaste = 3";
        let s = Settings::parse(text).unwrap();
        assert_eq!(s.super_key, "win");
        assert_eq!(s.shortcuts["new_tab"], ["super-t"]);
        assert_eq!(s.shortcuts["find"], ["f3", "ctrl-f"]);
        // an empty text turns a shortcut off; what can't be read is left at its default
        assert!(s.shortcuts["copy"].is_empty() && !s.shortcuts.contains_key("paste"));
        assert!(s.to_toml().contains("new_tab = \"super-t\""), "{}", s.to_toml());
        assert_eq!(Settings::parse(&s.to_toml()).unwrap(), s);
    }

    #[test]
    fn inherit_means_no_override() {
        let inherit = Settings { theme: INHERIT.into(), backdrop: INHERIT.into(), animations: INHERIT.into(), ..Default::default() };
        assert_eq!(inherit.overrides(), Overrides::default());
        let s = Settings { backdrop: "glass".into(), theme: "dark".into(), animations: "off".into(), ..Default::default() };
        let o = s.overrides();
        assert_eq!(o.backdrop, Some(Backdrop::Glass));
        assert_eq!(o.theme, Some(ThemePref::Dark));
        assert_eq!(o.animations, Some(Animations::Off));
    }
}
