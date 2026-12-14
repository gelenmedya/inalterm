//! Themes people make themselves. A draft is a short list of colours (the window, its panels, text, accent, the
//! terminal and its 16 ANSI colours); everything else a Zed theme has is derived from them. Saved, a draft is an
//! ordinary Zed theme file in `tyrus_ui::paths::themes_dir()`, so it can be shared, opened in Zed, or edited by hand.

use gpui_kit::{Hsla, Rgba};
use tyrus_ui::theme::ANSI_NAMES;

use crate::color::{luminance, opaque};
use crate::theme::{ZedTheme, parse_family};

/// One colour of a draft, by its role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Window,
    Panel,
    Text,
    Muted,
    Accent,
    Line,
    TerminalBackground,
    TerminalText,
    Cursor,
    Selection,
    /// One of the 16 ANSI colours: 0..8 normal, 8..16 bright.
    Ansi(u8),
}

impl Role {
    /// The roles of the window, in the order the editor lists them.
    pub const WINDOW: [Role; 6] = [Role::Window, Role::Panel, Role::Text, Role::Muted, Role::Accent, Role::Line];
    /// The terminal's own roles (the ANSI colours come after).
    pub const TERMINAL: [Role; 4] = [Role::TerminalBackground, Role::TerminalText, Role::Cursor, Role::Selection];
}

#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub name: String,
    pub window: Hsla,
    pub panel: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub accent: Hsla,
    pub line: Hsla,
    pub terminal_bg: Hsla,
    pub terminal_fg: Hsla,
    pub cursor: Hsla,
    /// Opaque here; the file gives it the alpha a selection needs.
    pub selection: Hsla,
    pub ansi: [Hsla; 16],
}

fn mix(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let (a, b) = (a.to_rgb(), b.to_rgb());
    let l = |x: f32, y: f32| x + (y - x) * t;
    Rgba { r: l(a.r, b.r), g: l(a.g, b.g), b: l(a.b, b.b), a: l(a.a, b.a) }.into()
}

/// `c` painted over `under`: what a see-through colour looks like there.
fn flatten(c: Hsla, under: Hsla) -> Hsla {
    mix(opaque(under), opaque(c), c.a)
}

/// `#rrggbbaa`
pub fn to_hex(c: Hsla) -> String {
    let c = c.to_rgb();
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}{:02x}", b(c.r), b(c.g), b(c.b), b(c.a))
}

/// `#RRGGBB`, for showing (the alpha left out).
pub fn to_hex6(c: Hsla) -> String {
    let c = c.to_rgb();
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02X}{:02X}{:02X}", b(c.r), b(c.g), b(c.b))
}

impl Draft {
    /// A draft from an installed theme.
    pub fn from_theme(t: &ZedTheme) -> Self {
        let sw = t.swatch();
        let term = t.terminal_colors();
        Draft {
            name: t.name.clone(),
            window: sw.background,
            panel: sw.surface,
            text: flatten(sw.text, sw.background),
            muted: flatten(sw.muted, sw.background),
            accent: sw.accent,
            line: flatten(sw.border, sw.background),
            terminal_bg: opaque(term.background),
            terminal_fg: opaque(term.foreground),
            cursor: opaque(term.cursor),
            selection: opaque(term.selection),
            ansi: term.ansi.map(opaque),
        }
    }

    /// A draft from what is on screen now (rustyfiles' look, or the applied theme, with the user's accent).
    pub fn from_look(theme: &tyrus_ui::Theme) -> Self {
        let p = theme.palette();
        let t = &theme.terminal;
        let window = opaque(p.window_bg);
        let window = if p.window_bg.a < 0.5 { opaque(t.background) } else { window };
        Draft {
            name: String::new(),
            window,
            panel: flatten(p.card_bg, window),
            text: flatten(p.text, window),
            muted: flatten(p.text_secondary, window),
            accent: opaque(p.accent),
            line: flatten(p.border, window),
            terminal_bg: opaque(t.background),
            terminal_fg: opaque(t.foreground),
            cursor: opaque(t.cursor),
            selection: opaque(t.selection),
            ansi: t.ansi.map(opaque),
        }
    }

    pub fn dark(&self) -> bool {
        luminance(self.window) < 0.5
    }

    pub fn get(&self, role: Role) -> Hsla {
        match role {
            Role::Window => self.window,
            Role::Panel => self.panel,
            Role::Text => self.text,
            Role::Muted => self.muted,
            Role::Accent => self.accent,
            Role::Line => self.line,
            Role::TerminalBackground => self.terminal_bg,
            Role::TerminalText => self.terminal_fg,
            Role::Cursor => self.cursor,
            Role::Selection => self.selection,
            Role::Ansi(i) => self.ansi[usize::from(i).min(15)],
        }
    }

    pub fn set(&mut self, role: Role, c: Hsla) {
        let c = opaque(c);
        match role {
            Role::Window => self.window = c,
            Role::Panel => self.panel = c,
            Role::Text => self.text = c,
            Role::Muted => self.muted = c,
            Role::Accent => self.accent = c,
            Role::Line => self.line = c,
            Role::TerminalBackground => self.terminal_bg = c,
            Role::TerminalText => self.terminal_fg = c,
            Role::Cursor => self.cursor = c,
            Role::Selection => self.selection = c,
            Role::Ansi(i) => self.ansi[usize::from(i).min(15)] = c,
        }
    }

    /// The draft as a Zed theme family file (one theme, named after the draft).
    pub fn to_json(&self) -> String {
        let name = if self.name.trim().is_empty() { "Untitled" } else { self.name.trim() };
        let over = |c: Hsla, a: f32| to_hex(Hsla { a, ..opaque(c) });
        let mut style: Vec<(String, String)> = Vec::new();
        let mut put = |k: &str, v: String| style.push((k.to_string(), v));
        put("background", to_hex(self.window));
        put("surface.background", to_hex(self.panel));
        put("elevated_surface.background", to_hex(self.panel));
        put("panel.background", to_hex(self.window));
        put("editor.background", to_hex(self.terminal_bg));
        put("title_bar.background", to_hex(self.window));
        put("status_bar.background", to_hex(self.window));
        put("tab_bar.background", to_hex(self.window));
        put("border", to_hex(self.line));
        put("border.variant", to_hex(mix(self.line, self.window, 0.35)));
        put("border.focused", to_hex(self.accent));
        put("text", to_hex(self.text));
        put("text.muted", to_hex(self.muted));
        put("text.placeholder", to_hex(mix(self.muted, self.window, 0.35)));
        put("text.disabled", to_hex(mix(self.muted, self.window, 0.5)));
        put("text.accent", to_hex(self.accent));
        put("icon", to_hex(self.text));
        put("icon.muted", to_hex(self.muted));
        put("icon.accent", to_hex(self.accent));
        put("element.background", to_hex(mix(self.panel, self.text, 0.05)));
        put("element.hover", over(self.text, 0.08));
        put("element.active", over(self.text, 0.12));
        put("element.selected", over(self.accent, 0.16));
        put("ghost_element.background", "#00000000".into());
        put("ghost_element.hover", over(self.text, 0.06));
        put("ghost_element.active", over(self.text, 0.10));
        put("ghost_element.selected", over(self.accent, 0.14));
        put("tab.active_background", to_hex(self.panel));
        put("tab.inactive_background", to_hex(self.window));
        put("scrollbar.thumb.background", over(self.text, 0.12));
        put("error", to_hex(self.ansi[1]));
        put("warning", to_hex(self.ansi[3]));
        put("success", to_hex(self.ansi[2]));
        put("info", to_hex(self.ansi[4]));
        put("terminal.background", to_hex(self.terminal_bg));
        put("terminal.foreground", to_hex(self.terminal_fg));
        put("terminal.bright_foreground", to_hex(mix(self.terminal_fg, if self.dark() { gpui_kit::white() } else { gpui_kit::black() }, 0.4)));
        put("terminal.dim_foreground", to_hex(mix(self.terminal_fg, self.terminal_bg, 0.35)));
        for (i, n) in ANSI_NAMES.iter().enumerate() {
            put(&format!("terminal.ansi.{n}"), to_hex(self.ansi[i]));
            put(&format!("terminal.ansi.bright_{n}"), to_hex(self.ansi[8 + i]));
            put(&format!("terminal.ansi.dim_{n}"), to_hex(mix(self.ansi[i], self.terminal_bg, 0.35)));
        }
        let mut style_json = serde_json::Map::new();
        for (k, v) in style {
            style_json.insert(k, serde_json::Value::String(v));
        }
        style_json.insert(
            "players".into(),
            serde_json::json!([{ "cursor": to_hex(self.cursor), "background": to_hex(self.cursor), "selection": over(self.selection, 0.30) }]),
        );
        let family = serde_json::json!({
            "$schema": "https://zed.dev/schema/themes/v0.2.0.json",
            "name": name,
            "author": "",
            "themes": [{ "name": name, "appearance": if self.dark() { "dark" } else { "light" }, "style": style_json }],
        });
        serde_json::to_string_pretty(&family).unwrap_or_default()
    }

    /// The draft read back as a theme (for previews and to apply it).
    pub fn to_theme(&self) -> ZedTheme {
        let mut fam = parse_family(self.to_json().as_bytes()).expect("a draft writes a valid theme file");
        fam.themes.remove(0)
    }
}

/// A file name for a theme name: letters, digits and dashes.
pub fn file_stem(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() { "theme".into() } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::builtin_family;

    #[test]
    fn a_draft_survives_its_file() {
        let night = &builtin_family().themes[0];
        let mut d = Draft::from_theme(night);
        d.name = "Mine".into();
        d.set(Role::Ansi(1), crate::color::parse_color("#ff0000").unwrap());
        d.set(Role::Accent, crate::color::parse_color("#00ff88").unwrap());
        let t = d.to_theme();
        assert_eq!(t.name, "Mine");
        assert!(t.dark);
        let back = Draft::from_theme(&t);
        let close = |a: Hsla, b: Hsla| to_hex(a) == to_hex(b);
        assert!(close(back.ansi[1], d.ansi[1]));
        assert!(close(back.accent, d.accent));
        assert!(close(back.window, d.window));
        assert!(close(back.terminal_bg, d.terminal_bg));
        assert!(close(back.cursor, d.cursor));
        let o = t.to_override();
        assert!(o.ui.len() > 14);
    }

    #[test]
    fn light_windows_make_light_themes() {
        let mut d = Draft::from_theme(&builtin_family().themes[1]);
        assert!(!d.dark());
        d.set(Role::Window, crate::color::parse_color("#000000").unwrap());
        assert!(d.dark());
        assert!(d.to_json().contains("\"appearance\": \"dark\""));
    }

    #[test]
    fn file_names() {
        assert_eq!(file_stem("My Theme!"), "my-theme");
        assert_eq!(file_stem("  Gece / Mavi  "), "gece-mavi");
        assert_eq!(file_stem("???"), "theme");
    }

    #[test]
    fn hex_out() {
        let c = crate::color::parse_color("#12ab4f80").unwrap();
        assert_eq!(to_hex(c), "#12ab4f80");
        assert_eq!(to_hex6(c), "#12AB4F");
    }
}
