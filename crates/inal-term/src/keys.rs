//! Keys to the bytes a terminal program expects. The encoding lives in inal-vt, shared with the phone; this turns
//! GPUI's keystrokes into its plain `KeyInput`.

use alacritty_terminal::term::TermMode;
use gpui_kit::Keystroke;
use inal_vt::keys::{KeyInput, Modifiers};

pub use inal_vt::keys::{KeyEvent, alt_is_down, clear_line_bytes, move_cursor_bytes, paste_bytes};

/// GPUI's keystroke as inal-vt takes it.
pub fn key_input(ks: &Keystroke) -> KeyInput {
    let m = &ks.modifiers;
    KeyInput {
        modifiers: Modifiers { control: m.control, alt: m.alt, shift: m.shift, platform: m.platform, function: m.function },
        key: ks.key.clone(),
        text: ks.key_char.clone(),
    }
}

/// The bytes for a key press or release, or `None` when the key is text (see `inal_vt::keys::encode_event`).
pub fn encode_event(ks: &Keystroke, mode: TermMode, win32: bool, event: KeyEvent) -> Option<Vec<u8>> {
    inal_vt::keys::encode_event(&key_input(ks), mode, win32, event)
}
