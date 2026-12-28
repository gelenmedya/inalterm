//! The app's actions and customizable keybindings (Windows Terminal and VS Code habits by default).
//!
//! Workspace bindings live in the "Workspace" key context (the main window's root), so a focused terminal still gets
//! every key that is not bound here. Users can override any binding in `settings.toml` (`[keybindings]`) or from
//! Settings › Shortcuts; `apply_keybindings` rebinds live without restarting.

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;

use gpui_kit::{App, KeyBinding, Keystroke, NoAction};
use inal_ui::Settings;

gpui_kit::actions!(
    inalterm,
    [
        NewTab,
        ReopenTab,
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
        Tab1,
        Tab2,
        Tab3,
        Tab4,
        Tab5,
        Tab6,
        Tab7,
        Tab8,
        Tab9,
        MoveTabLeft,
        MoveTabRight,
        MoveTabToNewWindow,
        MoveTabToOtherWindow,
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
        Quit,
        /// Gives the active tab a name of its own.
        RenameTab,
        /// Goes to the tab of the newest notification not looked at yet.
        LatestNotification,
        /// Opens a window whose shells run as administrator (Windows asks first).
        NewAdminWindow,
        /// Restarts inalterm; running programs keep running.
        Restart,
        /// Applies the downloaded update and restarts; running programs keep running.
        RestartToUpdate,
        /// Installs OSC 7 + OSC 133 shell integration into WSL's ~/.zshrc and ~/.bashrc.
        InstallWslIntegration,
    ]
);

pub const CONTEXT: &str = "Workspace";

/// One customizable shortcut.
pub struct BindingSpec {
    /// Stable id saved in `settings.toml` under `[keybindings]`.
    pub id: &'static str,
    /// Human-readable English label (translated via `inal_ui::i18n::tr` in the UI).
    pub label: &'static str,
    /// Primary default keystroke (GPUI spelling, e.g. `"ctrl-shift-t"`). Empty means unbound by default.
    pub default_key: &'static str,
    /// Extra default keystrokes (layout aliases or secondary bindings) active when the user has not overridden `id`.
    pub extra_defaults: &'static [&'static str],
    /// Key context (`CONTEXT` or `inal_term::KEY_CONTEXT`).
    pub context: &'static str,
    /// Builds the GPUI `KeyBinding` for this action on `key`.
    pub bind: fn(&'static str, Option<&'static str>) -> KeyBinding,
}

/// The Mac's spelling of a default, else the one for Windows and Linux (a Mac uses Command where others use Ctrl+Shift).
macro_rules! os {
    ($mac:expr, $other:expr) => {
        if cfg!(target_os = "macos") { $mac } else { $other }
    };
}

macro_rules! spec {
    ($id:expr, $label:expr, $default:expr, [$($extra:expr),*], $ctx:expr, $act:ty) => {
        BindingSpec {
            id: $id,
            label: $label,
            default_key: $default,
            extra_defaults: &[$($extra),*],
            context: $ctx,
            bind: |k, ctx| KeyBinding::new(k, <$act>::default(), ctx),
        }
    };
    // extras that differ per system, given as `os!(&[...], &[...])`
    ($id:expr, $label:expr, $default:expr, $extras:expr, $ctx:expr, $act:ty) => {
        BindingSpec {
            id: $id,
            label: $label,
            default_key: $default,
            extra_defaults: $extras,
            context: $ctx,
            bind: |k, ctx| KeyBinding::new(k, <$act>::default(), ctx),
        }
    };
}

/// All customizable shortcuts in display order.
pub const SPECS: &[BindingSpec] = &[
    spec!("new_tab", "New tab", os!("cmd-t", "ctrl-shift-t"), [], CONTEXT, NewTab),
    spec!("reopen_tab", "Reopen closed tab", os!("cmd-shift-t", "ctrl-shift-r"), [], CONTEXT, ReopenTab),
    spec!("new_window", "New window", os!("cmd-n", "ctrl-shift-n"), [], CONTEXT, NewWindow),
    spec!("new_admin_window", "New window as administrator", "", [], CONTEXT, NewAdminWindow),
    spec!("close_tab", "Close tab", os!("cmd-w", "ctrl-shift-w"), os!(&[], &["ctrl-w"]), CONTEXT, ClosePane),
    spec!("rename_tab", "Rename tab…", "", [], CONTEXT, RenameTab),
    spec!("close_pane", "Close pane", "", [], CONTEXT, CloseSplit),
    // Windows Terminal: alt-shift-plus / alt-shift-minus; the shifted key differs per layout, so all spellings
    spec!(
        "split_right",
        "Split right",
        os!("cmd-d", "alt-shift-="),
        os!(&[], &["alt-shift-+", "alt-+", "ctrl-shift-d"]),
        CONTEXT,
        SplitRight
    ),
    spec!(
        "split_down",
        "Split down",
        os!("cmd-shift-d", "alt-shift--"),
        os!(&[], &["alt-shift-_", "alt-_"]),
        CONTEXT,
        SplitDown
    ),
    spec!("split_left", "Split left", "", [], CONTEXT, SplitLeft),
    spec!("split_up", "Split up", "", [], CONTEXT, SplitUp),
    spec!("focus_left", "Focus pane on the left", "alt-left", os!(&["cmd-alt-left"], &[]), CONTEXT, FocusLeft),
    spec!("focus_right", "Focus pane on the right", "alt-right", os!(&["cmd-alt-right"], &[]), CONTEXT, FocusRight),
    spec!("focus_up", "Focus pane above", "alt-up", os!(&["cmd-alt-up"], &[]), CONTEXT, FocusUp),
    spec!("focus_down", "Focus pane below", "alt-down", os!(&["cmd-alt-down"], &[]), CONTEXT, FocusDown),
    spec!("next_tab", "Next tab", os!("cmd-shift-]", "ctrl-tab"), os!(&["cmd-}", "ctrl-tab"], &["ctrl-pagedown"]), CONTEXT, NextTab),
    spec!("prev_tab", "Previous tab", os!("cmd-shift-[", "ctrl-shift-tab"), os!(&["cmd-{", "ctrl-shift-tab"], &["ctrl-pageup"]), CONTEXT, PrevTab),
    spec!("tab_1", "Go to tab 1", os!("cmd-1", "ctrl-1"), [], CONTEXT, Tab1),
    spec!("tab_2", "Go to tab 2", os!("cmd-2", "ctrl-2"), [], CONTEXT, Tab2),
    spec!("tab_3", "Go to tab 3", os!("cmd-3", "ctrl-3"), [], CONTEXT, Tab3),
    spec!("tab_4", "Go to tab 4", os!("cmd-4", "ctrl-4"), [], CONTEXT, Tab4),
    spec!("tab_5", "Go to tab 5", os!("cmd-5", "ctrl-5"), [], CONTEXT, Tab5),
    spec!("tab_6", "Go to tab 6", os!("cmd-6", "ctrl-6"), [], CONTEXT, Tab6),
    spec!("tab_7", "Go to tab 7", os!("cmd-7", "ctrl-7"), [], CONTEXT, Tab7),
    spec!("tab_8", "Go to tab 8", os!("cmd-8", "ctrl-8"), [], CONTEXT, Tab8),
    spec!("tab_9", "Go to tab 9", os!("cmd-9", "ctrl-9"), [], CONTEXT, Tab9),
    spec!("move_tab_left", "Move tab left", "ctrl-shift-pageup", [], CONTEXT, MoveTabLeft),
    spec!("move_tab_right", "Move tab right", "ctrl-shift-pagedown", [], CONTEXT, MoveTabRight),
    spec!("move_tab_new_window", "Move tab to new window", "", [], CONTEXT, MoveTabToNewWindow),
    spec!("move_tab_other_window", "Move tab to other window", "", [], CONTEXT, MoveTabToOtherWindow),
    spec!("latest_notification", "Go to the latest notification", "", [], CONTEXT, LatestNotification),
    spec!("toggle_zoom", "Maximize pane", os!("cmd-shift-enter", "ctrl-shift-enter"), [], CONTEXT, ToggleZoom),
    spec!("equalize", "Even out panes", "", [], CONTEXT, Equalize),
    spec!("toggle_sidebar", "Toggle file tree", os!("cmd-b", "ctrl-shift-b"), os!(&[], &["ctrl-b"]), CONTEXT, ToggleSidebar),
    spec!("focus_file_tree", "Focus file tree", os!("cmd-shift-e", "ctrl-shift-e"), [], CONTEXT, FocusFileTree),
    spec!("command_palette", "Command palette", os!("cmd-shift-p", "ctrl-shift-p"), ["f1"], CONTEXT, CommandPalette),
    spec!("select_theme", "Select theme…", "", [], CONTEXT, SelectTheme),
    spec!("open_settings", "Settings", os!("cmd-,", "ctrl-,"), [], CONTEXT, OpenSettings),
    spec!("open_extensions", "Extensions", os!("cmd-shift-x", "ctrl-shift-x"), [], CONTEXT, OpenExtensions),
    spec!("zoom_in", "Bigger font", os!("cmd-=", "ctrl-="), os!(&["cmd-+", "cmd-shift-="], &["ctrl-+", "ctrl-shift-="]), CONTEXT, ZoomIn),
    spec!("zoom_out", "Smaller font", os!("cmd--", "ctrl--"), [], CONTEXT, ZoomOut),
    spec!("zoom_reset", "Reset font size", os!("cmd-0", "ctrl-0"), [], CONTEXT, ZoomReset),
    spec!("find", "Find in terminal", os!("cmd-f", "ctrl-shift-f"), [], inal_term::KEY_CONTEXT, inal_term::actions::Find),
    spec!("copy", "Copy", os!("cmd-c", "ctrl-shift-c"), [], inal_term::KEY_CONTEXT, inal_term::actions::Copy),
    spec!("paste", "Paste", os!("cmd-v", "ctrl-shift-v"), [], inal_term::KEY_CONTEXT, inal_term::actions::Paste),
    spec!("clear", "Clear terminal", os!("cmd-k", ""), [], inal_term::KEY_CONTEXT, inal_term::actions::Clear),
    spec!("select_all", "Select all", os!("cmd-a", ""), [], inal_term::KEY_CONTEXT, inal_term::actions::SelectAll),
    spec!("prev_prompt", "Previous command", os!("cmd-shift-up", "ctrl-shift-up"), [], inal_term::KEY_CONTEXT, inal_term::actions::PrevPrompt),
    spec!("next_prompt", "Next command", os!("cmd-shift-down", "ctrl-shift-down"), [], inal_term::KEY_CONTEXT, inal_term::actions::NextPrompt),
    spec!("copy_last_output", "Copy last command output", "", [], inal_term::KEY_CONTEXT, inal_term::actions::CopyLastOutput),
    spec!("export_output", "Export terminal output", "", [], inal_term::KEY_CONTEXT, inal_term::actions::ExportOutput),
    spec!("restart", "Restart shell", "", [], inal_term::KEY_CONTEXT, inal_term::actions::Restart),
];

/// Keys previously bound by us, so we can unbind them (via `NoAction`) before rebinding.
static ACTIVE_KEYS: Mutex<Vec<(&'static str, &'static str)>> = Mutex::new(Vec::new());

/// Interns a keystroke string as `'static` (deduplicated) for GPUI's `KeyBinding::new`.
fn intern_key(s: &str) -> &'static str {
    static POOL: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut guard = POOL.lock().unwrap();
    let set = guard.get_or_insert_with(HashSet::new);
    if let Some(&existing) = set.get(s) {
        return existing;
    }
    let leaked: &'static str = Box::leak(s.to_string().into_boxed_str());
    set.insert(leaked);
    leaked
}

/// In a terminal these keys belong to the program (a shell, Claude Code): the window's bindings for them stand down
/// there unless the user explicitly binds one in the Terminal context.
const TERMINAL_PASSTHROUGH: &[&str] = &["ctrl-w", "tab", "shift-tab", "ctrl-c", "ctrl-b", "f1"];

/// The primary keystroke currently active for `id` (`None` if unbound).
pub fn effective_key(id: &str, settings: &Settings) -> Option<String> {
    if let Some(custom) = settings.keybindings.get(id) {
        let trimmed = custom.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    SPECS
        .iter()
        .find(|s| s.id == id)
        .filter(|s| !s.default_key.is_empty())
        .map(|s| s.default_key.to_string())
}

/// Effective keystroke read from the global `Settings`.
pub fn hint_for(id: &str, cx: &App) -> Option<String> {
    effective_key(id, Settings::get(cx))
}

/// All keystrokes currently active for `id` (its custom override, else `default_key` + `extra_defaults`).
pub fn effective_keys(id: &str, settings: &Settings) -> Vec<String> {
    if let Some(custom) = settings.keybindings.get(id) {
        let trimmed = custom.trim();
        return if trimmed.is_empty() { Vec::new() } else { vec![trimmed.to_string()] };
    }
    let Some(spec) = SPECS.iter().find(|s| s.id == id) else {
        return Vec::new();
    };
    let mut keys = Vec::new();
    if !spec.default_key.is_empty() {
        keys.push(spec.default_key.to_string());
    }
    for &extra in spec.extra_defaults {
        keys.push(extra.to_string());
    }
    keys
}

/// Whether `id` has a custom override in `settings`.
pub fn is_customized(id: &str, settings: &Settings) -> bool {
    settings.keybindings.contains_key(id)
}

/// Finds another action whose active keys (including `extra_defaults` when uncustomized) match `key`.
pub fn find_conflict(id: &str, key: &str, settings: &Settings) -> Option<&'static BindingSpec> {
    if key.is_empty() {
        return None;
    }
    SPECS.iter().find(|s| {
        s.id != id && effective_keys(s.id, settings).iter().any(|k| k.eq_ignore_ascii_case(key))
    })
}

/// Whether `key` can be a shortcut: it needs Ctrl, Alt or the Windows key, else it would be taken from typing in
/// every terminal; F1–F24 and a few keys that type nothing may stand alone.
pub fn usable_shortcut(key: &str) -> bool {
    let mut parts: Vec<&str> = key.split('-').collect();
    // "ctrl--" (minus) splits into an empty last part
    if key.ends_with("--") {
        parts.pop();
        parts.pop();
        parts.push("-");
    }
    let Some((last, mods)) = parts.split_last() else { return false };
    if mods.iter().any(|m| matches!(*m, "ctrl" | "alt" | "cmd" | "win" | "super" | "platform")) {
        return true;
    }
    let function = last.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=24).contains(&n));
    function || matches!(*last, "pause" | "scrolllock" | "insert")
}

/// The overrides the keymap was last built from: a settings change that leaves them alone (the font size) rebinds
/// nothing, so the keymap does not grow with every change.
static APPLIED: Mutex<Option<BTreeMap<String, String>>> = Mutex::new(None);

/// Binds (or rebinds) all workspace and terminal shortcuts from the current `Settings`.
pub fn apply_keybindings(cx: &mut App) {
    let settings = Settings::get(cx).clone();
    {
        let mut applied = APPLIED.lock().unwrap();
        if applied.as_ref() == Some(&settings.keybindings) {
            return;
        }
        *applied = Some(settings.keybindings.clone());
    }
    let mut prev = ACTIVE_KEYS.lock().unwrap();

    // 1. Clear our previously bound keys so removed/changed shortcuts stop firing.
    if !prev.is_empty() {
        let clear: Vec<KeyBinding> = prev
            .drain(..)
            .map(|(k, ctx)| KeyBinding::new(k, NoAction, Some(ctx)))
            .collect();
        cx.bind_keys(clear);
    }

    // 2. Bind all active shortcuts from SPECS + user overrides.
    let mut bindings = Vec::new();
    let mut custom_terminal_keys: Vec<String> = Vec::new();
    for spec in SPECS {
        let keys: Vec<&'static str> = match settings.keybindings.get(spec.id) {
            Some(custom) => {
                let k = custom.trim();
                if k.is_empty() {
                    Vec::new()
                } else {
                    vec![intern_key(k)]
                }
            }
            None => {
                let mut v = Vec::new();
                if !spec.default_key.is_empty() {
                    v.push(spec.default_key);
                }
                for &extra in spec.extra_defaults {
                    v.push(extra);
                }
                v
            }
        };
        for k in keys {
            if spec.context == inal_term::KEY_CONTEXT {
                custom_terminal_keys.push(k.to_ascii_lowercase());
            }
            bindings.push((spec.bind)(k, Some(spec.context)));
            prev.push((k, spec.context));
        }
    }

    // 3. Re-apply terminal passthrough keys (unless the user explicitly bound one in Terminal context).
    let t = Some(inal_term::KEY_CONTEXT);
    for &k in TERMINAL_PASSTHROUGH {
        if !custom_terminal_keys.iter().any(|ck| ck == k) {
            bindings.push(KeyBinding::new(k, NoAction, t));
        }
    }

    cx.bind_keys(bindings);
}

/// Binds the shortcuts at startup. On a Mac also the keys every Mac app has that are not customizable (Quit, Hide)
/// and the terminal's Command+Up/Down.
pub fn bind_keys(cx: &mut App) {
    #[cfg(target_os = "macos")]
    {
        let t = Some(inal_term::KEY_CONTEXT);
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, Some(CONTEXT)),
            KeyBinding::new("cmd-up", inal_term::actions::ScrollToTop, t),
            KeyBinding::new("cmd-down", inal_term::actions::ScrollToBottom, t),
        ]);
    }
    apply_keybindings(cx);
}

// The Mac's Hide and Hide Others (Command+H, Option+Command+H), which the app menu shows.
#[cfg(target_os = "macos")]
gpui_kit::actions!(inalterm_mac, [HideApp, HideOthers]);

/// The menu bar a Mac app is expected to have: the app menu (settings, hide, quit) and the menus that show the
/// shortcuts. Without it Command+Q and Command+H do nothing outside the window's own bindings.
#[cfg(target_os = "macos")]
pub fn set_menus(cx: &mut App) {
    use gpui_kit::{Menu, MenuItem, SystemMenuType};
    cx.bind_keys([KeyBinding::new("cmd-h", HideApp, None), KeyBinding::new("cmd-alt-h", HideOthers, None)]);
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.set_menus(vec![
        Menu::new("inalterm").items([
            MenuItem::action("Settings...", OpenSettings),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide inalterm", HideApp),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::separator(),
            MenuItem::action("Quit inalterm", Quit),
        ]),
        Menu::new("Shell").items([
            MenuItem::action("New Tab", NewTab),
            MenuItem::action("New Window", NewWindow),
            MenuItem::action("Reopen Closed Tab", ReopenTab),
            MenuItem::separator(),
            MenuItem::action("Split Right", SplitRight),
            MenuItem::action("Split Down", SplitDown),
            MenuItem::separator(),
            MenuItem::action("Close", ClosePane),
        ]),
        Menu::new("Edit").items([
            MenuItem::action("Copy", inal_term::actions::Copy),
            MenuItem::action("Paste", inal_term::actions::Paste),
            MenuItem::action("Select All", inal_term::actions::SelectAll),
            MenuItem::separator(),
            MenuItem::action("Find", inal_term::actions::Find),
            MenuItem::action("Clear", inal_term::actions::Clear),
        ]),
        Menu::new("View").items([
            MenuItem::action("Toggle File Tree", ToggleSidebar),
            MenuItem::action("Zoom Pane", ToggleZoom),
            MenuItem::separator(),
            MenuItem::action("Bigger", ZoomIn),
            MenuItem::action("Smaller", ZoomOut),
            MenuItem::action("Actual Size", ZoomReset),
            MenuItem::separator(),
            MenuItem::action("Command Palette", CommandPalette),
        ]),
        Menu::new("Window").items([MenuItem::action("Next Tab", NextTab), MenuItem::action("Previous Tab", PrevTab)]),
    ]);
}

/// Turns a GPUI `Keystroke` pressed in the shortcut recorder into a GPUI keybinding string (e.g. `"ctrl-shift-k"`).
/// Returns `None` for bare modifier keys so the user can hold Ctrl/Shift/Alt before pressing the actual key.
pub fn format_keystroke(ks: &Keystroke) -> Option<String> {
    let key = ks.key.as_str();
    if key.is_empty()
        || matches!(
            key,
            "control" | "ctrl" | "shift" | "alt" | "platform" | "meta" | "super" | "command" | "win" | "capslock"
        )
    {
        return None;
    }
    let m = ks.modifiers;
    let mut parts: Vec<&str> = Vec::with_capacity(5);
    if m.control {
        parts.push("ctrl");
    }
    if m.alt {
        parts.push("alt");
    }
    if m.shift {
        parts.push("shift");
    }
    if m.platform {
        parts.push("cmd");
    }
    parts.push(key);
    Some(parts.join("-"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn effective_key_uses_default_override_or_unbind() {
        let mut s = Settings::default();
        assert_eq!(effective_key("new_tab", &s).as_deref(), Some("ctrl-shift-t"));
        s.keybindings.insert("new_tab".into(), "ctrl-t".into());
        assert_eq!(effective_key("new_tab", &s).as_deref(), Some("ctrl-t"));
        s.keybindings.insert("new_tab".into(), String::new());
        assert_eq!(effective_key("new_tab", &s), None);
    }

    #[test]
    fn shortcuts_need_a_modifier() {
        assert!(usable_shortcut("ctrl-t"));
        assert!(usable_shortcut("alt-shift--"));
        assert!(usable_shortcut("ctrl--"));
        assert!(usable_shortcut("f5"));
        assert!(usable_shortcut("shift-f12"));
        assert!(!usable_shortcut("k"));
        assert!(!usable_shortcut("shift-k"));
        assert!(!usable_shortcut("enter"));
        assert!(!usable_shortcut("f"));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn conflict_detection_finds_duplicate_keys() {
        let mut s = Settings::default();
        assert!(find_conflict("new_tab", "ctrl-shift-t", &s).is_none());
        assert_eq!(find_conflict("new_tab", "ctrl-shift-n", &s).map(|b| b.id), Some("new_window"));
        // Also detects secondary default bindings (extra_defaults) such as ctrl-shift-d for split_right.
        assert_eq!(find_conflict("new_tab", "ctrl-shift-d", &s).map(|b| b.id), Some("split_right"));
        s.keybindings.insert("new_window".into(), "ctrl-alt-n".into());
        assert!(find_conflict("new_tab", "ctrl-shift-n", &s).is_none());
    }
}
