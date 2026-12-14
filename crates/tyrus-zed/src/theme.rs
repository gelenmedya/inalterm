//! Zed theme files and how they map onto Tyrus's look.
//!
//! A Zed theme file is a family: `{ "name", "author", "themes": [{ "name", "appearance": "light"|"dark", "style": {..} }] }`.
//! The style is a flat map of dotted keys (`"surface.background"`, `"terminal.ansi.red"`) to `#RRGGBBAA` colours, plus
//! `"players"` and `"accents"` arrays. Files may carry comments and trailing commas. Reading is lenient: a key that is
//! missing or not a colour is skipped, and whatever the theme doesn't set keeps rustyfiles' look.

use std::collections::HashMap;

use gpui_kit::{Hsla, SharedString};
use tyrus_ui::look::{Palette, hex};
use tyrus_ui::theme::ANSI_NAMES;
use tyrus_ui::{TerminalColors, ThemeOverride};
use serde::Deserialize;

use crate::color::{fade, luminance, opaque, parse_color};

/// One theme family (one file).
#[derive(Clone, Debug)]
pub struct ThemeFamily {
    pub name: String,
    pub author: String,
    pub themes: Vec<ZedTheme>,
}

/// One theme of a family, with its colours read.
#[derive(Clone, Debug)]
pub struct ZedTheme {
    pub name: String,
    pub dark: bool,
    /// Every style key whose value is a colour.
    pub colors: HashMap<String, Hsla>,
    pub players: Vec<Player>,
    pub accents: Vec<Hsla>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Player {
    pub cursor: Option<Hsla>,
    pub background: Option<Hsla>,
    pub selection: Option<Hsla>,
}

/// A few colours that stand for a theme, for previews: the window, its text, the accent, and six ANSI colours (red,
/// green, yellow, blue, magenta, cyan).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Swatch {
    pub background: Hsla,
    pub surface: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub accent: Hsla,
    pub border: Hsla,
    pub terminal_bg: Hsla,
    pub terminal_fg: Hsla,
    pub ansi: [Hsla; 6],
    pub dark: bool,
}

#[derive(Deserialize)]
struct FamilyContent {
    #[serde(default)]
    name: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    themes: Vec<ThemeContent>,
}

#[derive(Deserialize)]
struct ThemeContent {
    #[serde(default)]
    name: String,
    #[serde(default)]
    appearance: String,
    #[serde(default)]
    style: serde_json::Map<String, serde_json::Value>,
}

/// Reads a theme family file. Themes without a name are dropped; a file with no themes is an error.
pub fn parse_family(bytes: &[u8]) -> Result<ThemeFamily, String> {
    let fam: FamilyContent = serde_json_lenient::from_slice(bytes).map_err(|e| e.to_string())?;
    let themes: Vec<ZedTheme> = fam.themes.into_iter().filter(|t| !t.name.trim().is_empty()).map(read_theme).collect();
    if themes.is_empty() {
        return Err("the file has no themes".into());
    }
    let name = if fam.name.trim().is_empty() { themes[0].name.clone() } else { fam.name };
    Ok(ThemeFamily { name, author: fam.author, themes })
}

fn read_theme(t: ThemeContent) -> ZedTheme {
    let mut colors = HashMap::new();
    let mut players = Vec::new();
    let mut accents = Vec::new();
    let color = |v: &serde_json::Value| v.as_str().and_then(parse_color);
    for (k, v) in &t.style {
        match k.as_str() {
            "players" => {
                for p in v.as_array().into_iter().flatten() {
                    players.push(Player {
                        cursor: p.get("cursor").and_then(color),
                        background: p.get("background").and_then(color),
                        selection: p.get("selection").and_then(color),
                    });
                }
            }
            "accents" => accents.extend(v.as_array().into_iter().flatten().filter_map(color)),
            _ => {
                if let Some(c) = color(v) {
                    colors.insert(k.clone(), c);
                }
            }
        }
    }
    let dark = match t.appearance.trim().to_ascii_lowercase().as_str() {
        "light" => false,
        "dark" => true,
        // no appearance: judge by the background
        _ => colors.get("background").map(|c| luminance(*c) < 0.5).unwrap_or(true),
    };
    ZedTheme { name: t.name.trim().to_string(), dark, colors, players, accents }
}

impl ZedTheme {
    /// The first of `keys` the theme sets.
    pub fn get(&self, keys: &[&str]) -> Option<Hsla> {
        keys.iter().find_map(|k| self.colors.get(*k).copied())
    }

    /// The accent: the accent text colour, else the local player's cursor, else the first accent.
    pub fn accent(&self) -> Option<Hsla> {
        self.get(&["text.accent", "icon.accent"])
            .or_else(|| self.players.first().and_then(|p| p.cursor))
            .or_else(|| self.accents.first().copied())
    }

    /// The palette Tyrus would use under this theme (rustyfiles' dark or light, without the accent).
    fn base_palette(&self) -> Palette {
        if self.dark { Palette::dark(None) } else { Palette::light(None) }
    }

    /// The terminal colours: the theme's `terminal.*` keys, each missing one from Tyrus's own set for the
    /// appearance.
    pub fn terminal_colors(&self) -> TerminalColors {
        let base = TerminalColors::for_palette(&self.base_palette());
        let fg = self.get(&["terminal.foreground", "text"]).unwrap_or(base.foreground);
        let bg = opaque(self.get(&["terminal.background", "editor.background", "background"]).unwrap_or(base.background));
        let mut ansi = base.ansi;
        for (i, name) in ANSI_NAMES.iter().enumerate() {
            if let Some(c) = self.get(&[&format!("terminal.ansi.{name}")]) {
                ansi[i] = c;
            }
            if let Some(c) = self.get(&[&format!("terminal.ansi.bright_{name}")]) {
                ansi[8 + i] = c;
            }
        }
        let player = self.players.first().copied().unwrap_or_default();
        let accent = player.cursor.or_else(|| self.accent()).unwrap_or(base.cursor);
        let mut t = TerminalColors::from_parts(fg, bg, ansi, accent);
        for (i, name) in ANSI_NAMES.iter().enumerate() {
            if let Some(c) = self.get(&[&format!("terminal.ansi.dim_{name}")]) {
                t.dim[i] = c;
            }
        }
        if let Some(c) = self.get(&["terminal.bright_foreground"]) {
            t.bright_foreground = c;
        }
        if let Some(c) = self.get(&["terminal.dim_foreground"]) {
            t.dim_foreground = c;
        }
        if let Some(c) = player.selection {
            t.selection = c;
        }
        t
    }

    /// The theme as an override of Tyrus's look. Surfaces the window material shows through get a share of the
    /// theme's colour only (an opaque window paints them in full: `tyrus_ui::Theme` handles that).
    pub fn to_override(&self) -> ThemeOverride {
        let mut ui: Vec<(String, Hsla)> = Vec::new();
        let mut put = |key: &str, c: Option<Hsla>| {
            if let Some(c) = c {
                ui.push((key.to_string(), c));
            }
        };
        let bg = self.get(&["background"]);
        put("window_bg", bg.map(|c| fade(opaque(c), 0.62)));
        put("content_bg", self.get(&["editor.background", "surface.background", "background"]).map(|c| fade(opaque(c), 0.45)));
        put("sidebar_bg", self.get(&["panel.background"]).map(|c| fade(opaque(c), 0.28)));
        put("card_bg", self.get(&["elevated_surface.background", "surface.background"]).map(opaque));
        put("tile_bg", self.get(&["element.background"]).map(|c| fade(c, 0.55)));
        put("tile_hover", self.get(&["element.hover"]));
        put("hover", self.get(&["ghost_element.hover", "element.hover"]));
        put("pressed", self.get(&["ghost_element.active", "element.active"]));
        put("selection", self.get(&["ghost_element.selected", "element.selected"]));
        put("border", self.get(&["border"]));
        put("divider", self.get(&["border.variant", "border"]));
        put("text", self.get(&["text"]));
        put("text_secondary", self.get(&["text.muted"]));
        put("text_tertiary", self.get(&["text.placeholder", "text.disabled"]));
        put("tab_active", self.get(&["tab.active_background"]));
        put("danger", self.get(&["error", "status.error"]));
        if let Some(a) = self.accent() {
            let a = opaque(a);
            put("accent", Some(a));
            put("accent_text", Some(if luminance(a) > 0.55 { Hsla { a: 0.9, ..hex(0x000000) } } else { hex(0xFFFFFF) }));
            put("selection_border", Some(fade(a, 0.55)));
        }
        ThemeOverride {
            name: SharedString::from(self.name.clone()),
            dark: self.dark,
            ui,
            terminal: Some(self.terminal_colors()),
        }
    }

    /// The preview colours.
    pub fn swatch(&self) -> Swatch {
        let base = self.base_palette();
        let t = self.terminal_colors();
        let background = opaque(self.get(&["background"]).unwrap_or(t.background));
        Swatch {
            background,
            surface: opaque(self.get(&["elevated_surface.background", "surface.background", "panel.background"]).unwrap_or(background)),
            text: self.get(&["text"]).unwrap_or(base.text),
            muted: self.get(&["text.muted"]).unwrap_or(base.text_secondary),
            accent: opaque(self.accent().unwrap_or(t.cursor)),
            border: self.get(&["border"]).unwrap_or(base.border),
            terminal_bg: t.background,
            terminal_fg: t.foreground,
            ansi: [t.ansi[1], t.ansi[2], t.ansi[3], t.ansi[4], t.ansi[5], t.ansi[6]],
            dark: self.dark,
        }
    }
}

/// Tyrus's own themes, so the picker is never empty offline.
pub const BUILTIN_JSON: &str = include_str!("../themes/tyrus.json");

/// The built-in family ("Tyrus": Tyrus Night and Tyrus Day).
pub fn builtin_family() -> ThemeFamily {
    parse_family(BUILTIN_JSON.as_bytes()).expect("the built-in theme file is valid")
}

#[cfg(test)]
mod tests {
    use super::{BUILTIN_JSON, parse_family};
    use crate::color::parse_color;
    use tyrus_ui::TerminalColors;
    use tyrus_ui::look::Palette;

    const FIXTURE: &str = r##"{
      // comments are allowed, as are trailing commas
      "$schema": "https://zed.dev/schema/themes/v0.2.0.json",
      "name": "Fixture",
      "author": "Tests",
      "themes": [
        {
          "name": "Fixture Dark",
          "appearance": "dark",
          "style": {
            "background": "#202020ff",
            "border": "#ffffff20",
            "text": "#eeeeee",
            "text.muted": "#aaaaaa",
            "text.accent": "#ff8800",
            "editor.background": "#1a1a1a",
            "terminal.background": "#101010",
            "terminal.foreground": "#dddddd",
            "terminal.ansi.red": "#ff0000",
            "terminal.ansi.bright_blue": "#0000ff",
            "terminal.ansi.dim_green": "#004400",
            "players": [{ "cursor": "#00ffff", "selection": "#00ffff3d", "background": "#00ffff" }],
            "accents": ["#123456"],
            "syntax": { "comment": { "color": "#777777" } },
            "error": null,
          },
        },
        { "name": "Fixture Light", "appearance": "light", "style": {} },
        { "name": "", "appearance": "dark", "style": {} },
      ],
    }"##;

    #[test]
    fn parses_a_family_leniently() {
        let f = parse_family(FIXTURE.as_bytes()).unwrap();
        assert_eq!(f.name, "Fixture");
        assert_eq!(f.author, "Tests");
        assert_eq!(f.themes.len(), 2, "the nameless theme is dropped");
        let d = &f.themes[0];
        assert!(d.dark);
        assert!(!f.themes[1].dark);
        assert_eq!(d.colors.get("text"), parse_color("#eeeeee").as_ref());
        assert!(!d.colors.contains_key("syntax"));
        assert!(!d.colors.contains_key("error"));
        assert_eq!(d.players.len(), 1);
        assert_eq!(d.accents.len(), 1);
    }

    #[test]
    fn maps_ui_and_terminal_keys() {
        let f = parse_family(FIXTURE.as_bytes()).unwrap();
        let o = f.themes[0].to_override();
        assert_eq!(o.name.as_ref(), "Fixture Dark");
        assert!(o.dark);
        let get = |k: &str| o.ui.iter().find(|(key, _)| key == k).map(|(_, c)| *c);
        assert_eq!(get("text"), parse_color("#eeeeee"));
        assert_eq!(get("text_secondary"), parse_color("#aaaaaa"));
        assert_eq!(get("accent"), parse_color("#ff8800"));
        // the window colour is the theme's, see-through
        let w = get("window_bg").unwrap();
        assert!(w.a < 1.0 && w.a > 0.3);
        let t = o.terminal.unwrap();
        assert_eq!(t.background, parse_color("#101010").unwrap());
        assert_eq!(t.foreground, parse_color("#dddddd").unwrap());
        assert_eq!(t.ansi[1], parse_color("#ff0000").unwrap());
        assert_eq!(t.ansi[12], parse_color("#0000ff").unwrap());
        assert_eq!(t.dim[2], parse_color("#004400").unwrap());
        // the local player's cursor and selection
        assert_eq!(t.cursor, parse_color("#00ffff").unwrap());
        assert_eq!(t.selection, parse_color("#00ffff3d").unwrap());
    }

    #[test]
    fn missing_keys_fall_back_to_tyrus_look() {
        let f = parse_family(FIXTURE.as_bytes()).unwrap();
        let light = &f.themes[1];
        let o = light.to_override();
        // an empty style sets no palette colour: rustyfiles' light palette shows
        assert!(o.ui.is_empty());
        assert!(!o.dark);
        let ours = TerminalColors::for_palette(&Palette::light(None));
        let t = o.terminal.unwrap();
        assert_eq!(t.ansi, ours.ansi);
        assert_eq!(t.background, ours.background);
        // unset ANSI colours of a partly set theme are ours too
        let dark = f.themes[0].terminal_colors();
        assert_eq!(dark.ansi[2], TerminalColors::for_palette(&Palette::dark(None)).ansi[2]);
    }

    #[test]
    fn the_accent_falls_back_to_player_then_accents() {
        let json = r##"{"name":"A","themes":[
            {"name":"P","appearance":"dark","style":{"players":[{"cursor":"#111111"}],"accents":["#222222"]}},
            {"name":"Q","appearance":"dark","style":{"accents":["#222222"]}}]}"##;
        let f = parse_family(json.as_bytes()).unwrap();
        assert_eq!(f.themes[0].accent(), parse_color("#111111"));
        assert_eq!(f.themes[1].accent(), parse_color("#222222"));
    }

    #[test]
    fn no_appearance_is_judged_by_background() {
        let json = r##"{"name":"A","themes":[{"name":"L","style":{"background":"#fafafa"}}]}"##;
        assert!(!parse_family(json.as_bytes()).unwrap().themes[0].dark);
    }

    #[test]
    fn empty_and_broken_files_are_errors() {
        assert!(parse_family(br#"{"name":"x","themes":[]}"#).is_err());
        assert!(parse_family(b"not json").is_err());
    }

    #[test]
    fn builtins_parse() {
        let f = parse_family(BUILTIN_JSON.as_bytes()).unwrap();
        let names: Vec<_> = f.themes.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Tyrus Night", "Tyrus Day"]);
        // a new install starts in one of them
        assert!(names.contains(&tyrus_ui::settings::Settings::default().zed_theme.as_str()));
        assert!(f.themes[0].dark && !f.themes[1].dark);
        for t in &f.themes {
            let o = t.to_override();
            assert!(o.ui.len() > 12, "{} sets most keys", t.name);
            assert!(t.colors.len() > 30);
        }
    }
}
