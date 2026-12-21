//! The app's actions and their shortcuts. Every action the user can give keys to is a row of [`SHORTCUTS`] with its
//! default keys (with the SUPER key); `Settings::shortcuts` holds what was changed, and
//! `Settings::super_key` is the modifier a "super-" shortcut stands for. A change of either binds the keys anew, with
//! no restart ([`init`]).
//!
//! The app's keys live in the "Workspace" key context (the main window's root), so a focused terminal still gets every
//! key that is not bound here. Ctrl+W is the shell's (delete a word) while a terminal has the keyboard, and closes a
//! page tab elsewhere.

use std::rc::Rc;

use gpui_kit::{
    Action, App, KeyBinding, KeyBindingContextPredicate, KeyBindingMetaIndex, KeybindingKeystroke, Keystroke, Modifiers, NoAction, SharedString,
};
use tyrus_term::actions as term;
use tyrus_ui::Settings;

gpui_kit::actions!(
    tyrus,
    [
        NewTab,
        NewWindow,
        ClosePane,
        CloseSplit,
        SplitRight,
        SplitDown,
        SplitLeft,
        SplitUp,
        FocusLeft,
        FocusRight,
        FocusUp,
        FocusDown,
        NextTab,
        PrevTab,
        MoveTabLeft,
        MoveTabRight,
        ToggleZoom,
        Equalize,
        ToggleSidebar,
        FocusFileTree,
        OpenSettings,
        OpenExtensions,
        CommandPalette,
        SelectTheme,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        RenameTerminal,
        DetachWindow,
        QuitSession,
        Quit,
    ]
);

pub const CONTEXT: &str = "Workspace";

/// An action the user can give keys to.
pub struct Shortcut {
    /// Its name in settings.toml.
    pub id: &'static str,
    /// What it does, in English (`tyrus_ui::i18n::tr` has the Turkish).
    pub label: &'static str,
    pub group: &'static str,
    pub defaults: &'static [&'static str],
    /// The key context it works in.
    context: &'static str,
    action: fn() -> Box<dyn Action>,
}

const TABS: &str = "Tabs and windows";
const PANES: &str = "Panes";
const TERMINAL: &str = "In the terminal";
const APP: &str = "Application";

macro_rules! shortcut {
    ($id:literal, $label:literal, $group:expr, $context:expr, $action:expr, [$($key:literal),*]) => {
        Shortcut { id: $id, label: $label, group: $group, defaults: &[$($key),*], context: $context, action: || Box::new($action) }
    };
}

/// In the order the settings page lists them (those of a group follow each other).
///
/// The defaults all hang on SUPER. None adds Shift, so they stay apart when SUPER is itself "ctrl-shift"; none is a
/// digit, Space or Enter (with Alt those are a tiling window manager's, Windows' and a new line in many programs).
/// Windows keeps Alt+Tab, so the tabs have Ctrl+Tab too, and Ctrl+V pastes as everywhere.
pub static SHORTCUTS: &[Shortcut] = &[
    shortcut!("new_tab", "New tab", TABS, CONTEXT, NewTab, ["super-t"]),
    shortcut!("new_window", "New window", TABS, CONTEXT, NewWindow, ["super-n"]),
    shortcut!("close_tab", "Close tab", TABS, CONTEXT, ClosePane, ["super-w"]),
    shortcut!("next_tab", "Next tab", TABS, CONTEXT, NextTab, ["super-pagedown", "ctrl-tab"]),
    shortcut!("previous_tab", "Previous tab", TABS, CONTEXT, PrevTab, ["super-pageup", "ctrl-shift-tab"]),
    shortcut!("move_tab_right", "Move tab right", TABS, CONTEXT, MoveTabRight, ["super-end"]),
    shortcut!("move_tab_left", "Move tab left", TABS, CONTEXT, MoveTabLeft, ["super-home"]),
    shortcut!("split_right", "Split right", PANES, CONTEXT, SplitRight, ["super-d"]),
    shortcut!("split_down", "Split down", PANES, CONTEXT, SplitDown, ["super-s"]),
    shortcut!("split_left", "Split left", PANES, CONTEXT, SplitLeft, []),
    shortcut!("split_up", "Split up", PANES, CONTEXT, SplitUp, []),
    shortcut!("focus_left", "Focus pane on the left", PANES, CONTEXT, FocusLeft, ["super-left"]),
    shortcut!("focus_right", "Focus pane on the right", PANES, CONTEXT, FocusRight, ["super-right"]),
    shortcut!("focus_up", "Focus pane above", PANES, CONTEXT, FocusUp, ["super-up"]),
    shortcut!("focus_down", "Focus pane below", PANES, CONTEXT, FocusDown, ["super-down"]),
    shortcut!("maximize_pane", "Maximize pane", PANES, CONTEXT, ToggleZoom, ["super-m"]),
    shortcut!("even_out_panes", "Even out panes", PANES, CONTEXT, Equalize, ["super-e"]),
    shortcut!("close_pane", "Close pane", PANES, CONTEXT, CloseSplit, ["super-q"]),
    shortcut!("copy", "Copy", TERMINAL, tyrus_term::KEY_CONTEXT, term::Copy, ["super-c"]),
    shortcut!("paste", "Paste", TERMINAL, tyrus_term::KEY_CONTEXT, term::Paste, ["super-v", "ctrl-v"]),
    shortcut!("find", "Find in terminal", TERMINAL, tyrus_term::KEY_CONTEXT, term::Find, ["super-f"]),
    shortcut!("clear", "Clear terminal", TERMINAL, tyrus_term::KEY_CONTEXT, term::Clear, ["super-k"]),
    shortcut!("rename_terminal", "Rename terminal", TERMINAL, CONTEXT, RenameTerminal, []),
    shortcut!("detach_window", "Detach window (keep running)", APP, CONTEXT, DetachWindow, []),
    shortcut!("quit_session", "Quit session (close all)", APP, CONTEXT, QuitSession, []),
    shortcut!("font_bigger", "Bigger font", TERMINAL, CONTEXT, ZoomIn, ["super-="]),
    shortcut!("font_smaller", "Smaller font", TERMINAL, CONTEXT, ZoomOut, ["super--"]),
    shortcut!("font_reset", "Reset font size", TERMINAL, CONTEXT, ZoomReset, ["super-r"]),
    shortcut!("command_palette", "Command palette", APP, CONTEXT, CommandPalette, ["super-p"]),
    shortcut!("file_tree", "Toggle file tree", APP, CONTEXT, ToggleSidebar, ["super-b"]),
    shortcut!("focus_file_tree", "Focus file tree", APP, CONTEXT, FocusFileTree, ["super-o"]),
    shortcut!("settings", "Settings", APP, CONTEXT, OpenSettings, ["super-,"]),
    shortcut!("extensions", "Extensions", APP, CONTEXT, OpenExtensions, ["super-x"]),
];

pub fn shortcut(id: &str) -> Option<&'static Shortcut> {
    SHORTCUTS.iter().find(|s| s.id == id)
}

impl Shortcut {
    /// Its keys as they are written in settings.toml: the user's, else the defaults.
    pub fn keys(&self, settings: &Settings) -> Vec<String> {
        settings.shortcuts.get(self.id).cloned().unwrap_or_else(|| self.defaults.iter().map(|k| k.to_string()).collect())
    }

    /// Writes `keys` into the settings (nothing is kept there for the defaults).
    pub fn set_keys(&self, keys: Vec<String>, settings: &mut Settings) {
        if keys.iter().map(String::as_str).eq(self.defaults.iter().copied()) {
            settings.shortcuts.remove(self.id);
        } else {
            settings.shortcuts.insert(self.id.to_string(), keys);
        }
    }
}

/// `keys` with `key` in place `at` (added without one). `had` is where the same key already is: it stays there once.
pub fn with_key(mut keys: Vec<String>, at: Option<usize>, key: &str, had: Option<usize>) -> Vec<String> {
    match at.or(had).filter(|&i| i < keys.len()) {
        Some(i) => {
            keys[i] = key.to_string();
            if let Some(other) = had.filter(|&h| h != i && h < keys.len()) {
                keys.remove(other);
            }
        }
        None => keys.push(key.to_string()),
    }
    keys
}

// ---- chords --------------------------------------------------------------------------------------------------------

/// A key with its modifiers, as settings.toml has it: "ctrl-shift-t", "super-left", "alt--".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chord {
    /// Held together with the user's SUPER key.
    sup: bool,
    mods: Modifiers,
    key: String,
}

/// Adds a modifier by name; false for a word that is none.
fn add_modifier(mods: &mut Modifiers, name: &str) -> bool {
    match name {
        "ctrl" | "control" => mods.control = true,
        "alt" => mods.alt = true,
        "shift" => mods.shift = true,
        "win" | "cmd" | "platform" => mods.platform = true,
        _ => return false,
    }
    true
}

fn modifier_names(mods: Modifiers) -> impl Iterator<Item = &'static str> {
    [(mods.control, "ctrl"), (mods.alt, "alt"), (mods.shift, "shift"), (mods.platform, "win")].into_iter().filter_map(|(on, n)| on.then_some(n))
}

/// What the settings page offers as the SUPER key.
pub const SUPER_KEYS: [&str; 6] = ["alt", "ctrl", "win", "ctrl-alt", "ctrl-shift", "alt-shift"];

/// The modifiers held for a "super-" shortcut. Shift alone would take the capital letters, so it is not one.
pub fn super_modifiers(text: &str) -> Option<Modifiers> {
    let mut mods = Modifiers::default();
    let all = text.trim().to_lowercase().split('-').all(|w| add_modifier(&mut mods, w.trim()));
    (all && (mods.control || mods.alt || mods.platform)).then_some(mods)
}

/// What the SUPER key is now (Alt when the setting can't be read).
pub fn super_key(settings: &Settings) -> Modifiers {
    super_modifiers(&settings.super_key).unwrap_or_else(Modifiers::alt)
}

/// Modifiers as key caps ("ctrl-shift"), for `widgets::kbd_hint`.
pub fn modifier_text(mods: Modifiers) -> String {
    modifier_names(mods).collect::<Vec<_>>().join("-")
}

impl Chord {
    pub fn parse(text: &str) -> Option<Chord> {
        // (ASCII only: a Turkish "Ğ" key is spelled with its capital, as the keyboard reports it)
        let text = text.trim().to_ascii_lowercase();
        // "ctrl--" is ctrl and minus: the key after the last separator may itself be '-'
        let (mods, key) = match text.strip_suffix("--") {
            Some(m) => (m, "-"),
            None if text == "-" => ("", "-"),
            None => text.rsplit_once('-').unwrap_or(("", &text)),
        };
        if key.is_empty() || key.contains(char::is_whitespace) {
            return None;
        }
        let key = if key.is_ascii() || key.chars().count() > 1 { key.to_string() } else { key.to_uppercase().to_ascii_lowercase() };
        let mut chord = Chord { sup: false, mods: Modifiers::default(), key };
        for word in mods.split('-').filter(|w| !w.is_empty()) {
            if word == "super" {
                chord.sup = true;
            } else if !add_modifier(&mut chord.mods, word) {
                return None;
            }
        }
        Some(chord)
    }

    /// What was pressed, written with SUPER when the SUPER key was among the modifiers.
    pub fn pressed(mods: Modifiers, key: &str, sup: Modifiers) -> Chord {
        if sup.is_subset_of(&mods) {
            let rest = Modifiers {
                control: mods.control && !sup.control,
                alt: mods.alt && !sup.alt,
                shift: mods.shift && !sup.shift,
                platform: mods.platform && !sup.platform,
                function: false,
            };
            Chord { sup: true, mods: rest, key: key.to_string() }
        } else {
            Chord { sup: false, mods: Modifiers { function: false, ..mods }, key: key.to_string() }
        }
    }

    /// The same with the real modifiers in SUPER's place.
    pub fn resolve(&self, sup: Modifiers) -> Chord {
        let mods = if self.sup { self.mods | sup } else { self.mods };
        Chord { sup: false, mods, key: self.key.clone() }
    }

    /// Whether (resolved) it may be a shortcut: a key that types, or that programs use on its own, needs a modifier.
    pub fn usable(&self) -> bool {
        let function_key = self.key.strip_prefix('f').is_some_and(|n| n.parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)));
        self.mods.control || self.mods.alt || self.mods.platform || function_key
    }

    /// "=" with Shift is "+" to most, on the number pad too: the same shortcut under that key (resolved).
    fn plus(&self) -> Option<Chord> {
        (self.key == "=").then(|| Chord { sup: false, mods: Modifiers { shift: false, ..self.mods }, key: "+".into() })
    }
}

impl std::fmt::Display for Chord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.sup {
            f.write_str("super-")?;
        }
        for name in modifier_names(self.mods) {
            write!(f, "{name}-")?;
        }
        f.write_str(&self.key)
    }
}

/// The keystroke the keyboard sends for a resolved chord (Shift and a digit come as the sign on this layout's key).
fn sent(chord: &Chord, cx: &App) -> Keystroke {
    let ks = Keystroke { modifiers: chord.mods, key: chord.key.clone(), key_char: None };
    KeybindingKeystroke::new_with_mapper(ks, false, cx.keyboard_mapper().as_ref()).inner().clone()
}

/// A keystroke as the user means it: the key as printed on it, with Shift (`shift`: it is held) among its modifiers.
pub fn pressed(ks: &Keystroke, shift: bool, cx: &App) -> Chord {
    let plain = Keystroke { key_char: None, ..ks.clone() };
    let shown = KeybindingKeystroke::new_with_mapper(plain, false, cx.keyboard_mapper().as_ref());
    let mods = Modifiers { shift: ks.modifiers.shift || shift, ..*shown.modifiers() };
    Chord::pressed(mods, shown.key(), super_key(Settings::get(cx)))
}

// ---- who has which keys --------------------------------------------------------------------------------------------

/// Every key in use: whose it is, its place in that shortcut's list, and what the keyboard sends for it.
pub struct Used(Vec<(&'static Shortcut, usize, Keystroke)>);

pub fn used(cx: &App) -> Used {
    let settings = Settings::get(cx);
    let sup = super_key(settings);
    let mut out = Vec::new();
    for s in SHORTCUTS {
        for (i, key) in s.keys(settings).iter().enumerate() {
            if let Some(chord) = Chord::parse(key).map(|c| c.resolve(sup)).filter(Chord::usable) {
                out.push((s, i, sent(&chord, cx)));
            }
        }
    }
    Used(out)
}

impl Used {
    /// The other shortcut that has the same keys as `chord`, and where in its list.
    pub fn by_other(&self, id: &str, chord: &Chord, cx: &App) -> Option<(&'static Shortcut, usize)> {
        let keys = sent(&chord.resolve(super_key(Settings::get(cx))), cx);
        self.0.iter().find(|(s, _, k)| s.id != id && *k == keys).map(|(s, i, _)| (*s, *i))
    }

    /// Where in the shortcut's own list `chord` already is.
    pub fn by_itself(&self, id: &str, chord: &Chord, cx: &App) -> Option<usize> {
        let keys = sent(&chord.resolve(super_key(Settings::get(cx))), cx);
        self.0.iter().find(|(s, _, k)| s.id == id && *k == keys).map(|(_, i, _)| *i)
    }
}

/// Another shortcut spelled with the same keys once SUPER is put in (it changed, or settings.toml was edited): only
/// one of the two works.
pub fn clash(id: &str, chord: &Chord, settings: &Settings) -> Option<&'static Shortcut> {
    let sup = super_key(settings);
    let keys = chord.resolve(sup);
    SHORTCUTS.iter().find(|s| s.id != id && s.keys(settings).iter().any(|k| Chord::parse(k).is_some_and(|c| c.resolve(sup) == keys)))
}

/// The first key of a shortcut as tooltips and the palette show it (`widgets::kbd_hint` draws it), SUPER spelled out.
pub fn hint(id: &str, cx: &App) -> Option<SharedString> {
    let settings = Settings::get(cx);
    let sup = super_key(settings);
    let keys = shortcut(id)?.keys(settings);
    keys.iter().find_map(|k| Chord::parse(k).map(|c| c.resolve(sup)).filter(Chord::usable)).map(|c| c.to_string().into())
}

// ---- binding -------------------------------------------------------------------------------------------------------

/// Marks the bindings made here, to find them again when they change.
const OURS: KeyBindingMetaIndex = KeyBindingMetaIndex(0x1a1);

/// Binds the shortcuts, and again whenever the settings or the keyboard's layout change them.
pub fn init(cx: &mut App) {
    bind(cx);
    let of = |cx: &App| {
        let s = Settings::get(cx);
        (s.super_key.clone(), s.shortcuts.clone())
    };
    let mut bound = of(cx);
    cx.observe_global::<Settings>(move |cx| {
        let now = of(cx);
        if now != bound {
            bound = now;
            bind(cx);
        }
    })
    .detach();
    cx.on_keyboard_layout_change(bind).detach();
}

fn bind(cx: &mut App) {
    let settings = Settings::get(cx).clone();
    let sup = super_key(&settings);
    if super_modifiers(&settings.super_key).is_none() {
        log::warn!("settings.toml: super_key \"{}\" is not a modifier; using alt", settings.super_key);
    }
    for id in settings.shortcuts.keys().filter(|id| shortcut(id).is_none()) {
        log::warn!("settings.toml: there is no shortcut named \"{id}\"");
    }
    let make = |keys: &str, action: Box<dyn Action>, context: &str, cx: &App| -> Option<KeyBinding> {
        let context = Rc::new(KeyBindingContextPredicate::parse(context).ok()?);
        KeyBinding::load(keys, action, Some(context), false, None, cx).map(|b| b.with_meta(OURS)).ok()
    };

    // later bindings win: the plus keys give way to keys that were asked for
    let (mut plus, mut chosen) = (Vec::new(), Vec::new());
    let ctrl_w = Chord::parse("ctrl-w");
    let mut ctrl_w_taken = false;
    for s in SHORTCUTS {
        for key in s.keys(&settings) {
            let Some(chord) = Chord::parse(&key).map(|c| c.resolve(sup)).filter(Chord::usable) else {
                log::warn!("settings.toml: \"{key}\" can't be a shortcut ({})", s.id);
                continue;
            };
            ctrl_w_taken |= ctrl_w.as_ref() == Some(&chord);
            // Ctrl+C copies a selection and otherwise stops a program: the terminal tells them apart itself
            if s.id == "copy" && chord.to_string() == "ctrl-c" {
                continue;
            }
            // a full-screen program (an editor, less) has its own Ctrl+F
            let plain_find = s.id == "find" && chord.to_string() == "ctrl-f";
            let context = if plain_find { "Terminal && !AltScreen" } else { s.context };
            plus.extend(chord.plus().and_then(|c| make(&c.to_string(), (s.action)(), context, cx)));
            chosen.extend(make(&chord.to_string(), (s.action)(), context, cx));
        }
    }
    let mut ours = Vec::new();
    if !ctrl_w_taken {
        ours.extend(make("ctrl-w", Box::new(ClosePane), CONTEXT, cx));
        // a terminal keeps ctrl-w for the shell (its exit pill still closes with it)
        ours.extend(make("ctrl-w", Box::new(NoAction), tyrus_term::KEY_CONTEXT, cx));
    }
    ours.append(&mut plus);
    ours.append(&mut chosen);

    // everyone else's bindings (text fields, the palette, the file tree) stay as they are
    let others: Vec<KeyBinding> = cx.key_bindings().borrow().bindings().filter(|b| b.meta() != Some(OURS)).cloned().collect();
    cx.clear_key_bindings();
    cx.bind_keys(others);
    cx.bind_keys(ours);
}

#[cfg(test)]
mod tests {
    use super::{Chord, SHORTCUTS, SUPER_KEYS, Settings, clash, shortcut, super_key, super_modifiers, with_key};
    use gpui_kit::Modifiers;

    fn resolved(key: &str, sup: &str) -> String {
        Chord::parse(key).unwrap().resolve(super_modifiers(sup).unwrap()).to_string()
    }

    #[test]
    fn chords_round_trip() {
        for k in ["ctrl-shift-t", "super-left", "alt--", "ctrl-shift--", "f1", "super-shift-=", "win-e", "-"] {
            assert_eq!(Chord::parse(k).unwrap().to_string(), k);
        }
        assert_eq!(Chord::parse("Shift-Ctrl-T").unwrap().to_string(), "ctrl-shift-t");
        // a letter outside ASCII is the key with that capital on it
        assert_eq!(Chord::parse("ctrl-ğ").unwrap().to_string(), "ctrl-Ğ");
        assert_eq!(Chord::parse("ctrl-Ğ").unwrap().to_string(), "ctrl-Ğ");
        assert_eq!(Chord::parse("hyper-t"), None);
        assert_eq!(Chord::parse("ctrl-"), None);
        assert_eq!(Chord::parse(""), None);
    }

    #[test]
    fn super_stands_for_the_chosen_modifiers() {
        assert_eq!(resolved("super-t", "alt"), "alt-t");
        assert_eq!(resolved("super-t", "ctrl-shift"), "ctrl-shift-t");
        assert_eq!(resolved("super-shift-t", "win"), "shift-win-t");
        // a shortcut of one's own does not follow it
        assert_eq!(resolved("ctrl-t", "alt"), "ctrl-t");
    }

    #[test]
    fn super_is_a_modifier() {
        assert_eq!(super_modifiers("Ctrl-Alt"), Some(Modifiers { control: true, alt: true, ..Default::default() }));
        assert_eq!((super_modifiers("shift"), super_modifiers("space"), super_modifiers("")), (None, None, None));
        assert_eq!(super_key(&Settings { super_key: "?".into(), ..Default::default() }), Modifiers::alt());
    }

    #[test]
    fn what_is_pressed_with_super_is_written_with_super() {
        let alt = Modifiers::alt();
        let alt_shift = Modifiers { alt: true, shift: true, ..Default::default() };
        assert_eq!(Chord::pressed(alt_shift, "t", alt).to_string(), "super-shift-t");
        assert_eq!(Chord::pressed(alt, "t", alt_shift).to_string(), "alt-t");
        assert_eq!(Chord::pressed(Modifiers::control(), "t", alt).to_string(), "ctrl-t");
    }

    #[test]
    fn super_can_make_two_shortcuts_clash() {
        let mut s = Settings::default();
        s.shortcuts.insert("new_tab".into(), vec!["ctrl-shift-t".into()]);
        s.shortcuts.insert("split_up".into(), vec!["super-t".into()]);
        let chord = Chord::parse("super-t").unwrap();
        assert!(clash("split_up", &chord, &s).is_none());
        s.super_key = "ctrl-shift".into();
        assert_eq!(clash("split_up", &chord, &s).unwrap().id, "new_tab");
    }

    #[test]
    fn a_key_that_types_needs_a_modifier() {
        let ok = |k: &str| Chord::parse(k).unwrap().usable();
        assert!(ok("f5") && ok("ctrl-t") && ok("win-t") && ok("alt-enter"));
        assert!(!ok("t") && !ok("shift-t") && !ok("enter") && !ok("f") && !ok("f99"));
    }

    #[test]
    fn defaults_are_sound_and_not_shared() {
        let alt = Modifiers::alt();
        let mut seen = std::collections::HashSet::new();
        let mut ids = std::collections::HashSet::new();
        for s in SHORTCUTS {
            assert!(ids.insert(s.id), "{} twice", s.id);
            for k in s.defaults {
                let c = Chord::parse(k).unwrap();
                assert_eq!(c.to_string(), *k);
                assert!(c.resolve(alt).usable(), "{k}");
                assert!(seen.insert(*k), "{k} is used twice");
            }
        }
    }

    #[test]
    fn defaults_stay_apart_under_every_super() {
        for sup in SUPER_KEYS {
            let s = Settings { super_key: sup.to_string(), ..Default::default() };
            for shortcut in SHORTCUTS {
                for k in shortcut.defaults {
                    let other = clash(shortcut.id, &Chord::parse(k).unwrap(), &s);
                    assert!(other.is_none(), "{k} is also {} with {sup}", other.unwrap().id);
                }
                assert!(shortcut.defaults.first().is_none_or(|k| k.starts_with("super-")), "{}", shortcut.id);
            }
        }
    }

    #[test]
    fn every_shortcut_has_turkish() {
        let known = |text: &str| crate::i18n_tr::TR.iter().any(|(en, _)| *en == text);
        for s in SHORTCUTS {
            assert!(known(s.label) && known(s.group), "{}", s.label);
        }
    }

    #[test]
    fn keys_go_where_they_were_recorded() {
        let keys = |k: &[&str]| k.iter().map(|k| k.to_string()).collect::<Vec<_>>();
        // added, put in another's place, and spelled anew (with SUPER) where they already were
        assert_eq!(with_key(keys(&["f1"]), None, "f2", None), ["f1", "f2"]);
        assert_eq!(with_key(keys(&["f1", "f2"]), Some(0), "f3", None), ["f3", "f2"]);
        assert_eq!(with_key(keys(&["alt-t", "f2"]), None, "super-t", Some(0)), ["super-t", "f2"]);
        assert_eq!(with_key(keys(&["f1", "f2"]), Some(0), "f2", Some(1)), ["f2"]);
    }

    #[test]
    fn only_changes_are_kept() {
        let mut s = Settings::default();
        let tab = shortcut("new_tab").unwrap();
        assert_eq!(tab.keys(&s), ["super-t"]);
        tab.set_keys(vec!["alt-y".into()], &mut s);
        assert_eq!(tab.keys(&s), ["alt-y"]);
        // none at all is a choice too
        tab.set_keys(Vec::new(), &mut s);
        assert!(tab.keys(&s).is_empty());
        tab.set_keys(vec!["super-t".into()], &mut s);
        assert!(s.shortcuts.is_empty());
    }
}
