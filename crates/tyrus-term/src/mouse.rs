//! Mouse reports for programs that ask for them (vim, htop, tmux, ...): xterm's button codes in SGR (`CSI < b;x;y M`),
//! UTF-8 or the original X10 form.

use alacritty_terminal::term::TermMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
    /// Motion with no button down (mode 1003).
    None,
    WheelUp,
    WheelDown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Press,
    Release,
    Motion,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

/// Whether the program wants this event at all.
pub fn wants(mode: TermMode, kind: Kind, button: Button) -> bool {
    match kind {
        Kind::Press | Kind::Release => mode.intersects(TermMode::MOUSE_MODE),
        Kind::Motion => {
            mode.contains(TermMode::MOUSE_MOTION) || (mode.contains(TermMode::MOUSE_DRAG) && button != Button::None)
        }
    }
}

/// The report for a mouse event at grid cell (`col`, `line`), both 0-based from the viewport's top left.
pub fn report(button: Button, kind: Kind, mods: Mods, col: usize, line: usize, mode: TermMode) -> Option<Vec<u8>> {
    if !wants(mode, kind, button) {
        return None;
    }
    let sgr = mode.contains(TermMode::SGR_MOUSE);
    let mut code: u32 = match button {
        Button::Left => 0,
        Button::Middle => 1,
        Button::Right => 2,
        Button::None => 3,
        Button::WheelUp => 64,
        Button::WheelDown => 65,
    };
    // the old encodings have no release per button: a release is button 3
    if kind == Kind::Release && !sgr {
        code = 3;
    }
    if kind == Kind::Motion {
        code += 32;
    }
    if mods.shift {
        code += 4;
    }
    if mods.alt {
        code += 8;
    }
    if mods.ctrl {
        code += 16;
    }
    let (x, y) = (col as u32 + 1, line as u32 + 1);
    if sgr {
        let end = if kind == Kind::Release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{code};{x};{y}{end}").into_bytes());
    }
    let mut out = b"\x1b[M".to_vec();
    if mode.contains(TermMode::UTF8_MOUSE) {
        for v in [code + 32, x + 32, y + 32] {
            let c = char::from_u32(v)?;
            let mut buf = [0; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    } else {
        // X10 cannot say more than 223
        if x > 223 || y > 223 {
            return None;
        }
        out.extend_from_slice(&[(code + 32) as u8, (x + 32) as u8, (y + 32) as u8]);
    }
    Some(out)
}

/// Wheel lines in a full-screen program that takes no mouse reports: arrow keys (alternate scroll mode).
pub fn alternate_scroll(lines: i32, mode: TermMode) -> Vec<u8> {
    let app = mode.contains(TermMode::APP_CURSOR);
    let one: &[u8] = match (lines > 0, app) {
        (true, true) => b"\x1bOA",
        (true, false) => b"\x1b[A",
        (false, true) => b"\x1bOB",
        (false, false) => b"\x1b[B",
    };
    one.repeat(lines.unsigned_abs() as usize)
}

#[cfg(test)]
mod tests {
    use super::{Button, Kind, Mods, alternate_scroll, report};
    use alacritty_terminal::term::TermMode;

    #[test]
    fn nothing_is_sent_unless_asked_for() {
        assert_eq!(report(Button::Left, Kind::Press, Mods::default(), 0, 0, TermMode::empty()), None);
        let click = TermMode::MOUSE_REPORT_CLICK;
        assert_eq!(report(Button::Left, Kind::Motion, Mods::default(), 0, 0, click), None);
    }

    #[test]
    fn sgr_reports() {
        let m = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        assert_eq!(report(Button::Left, Kind::Press, Mods::default(), 4, 2, m), Some(b"\x1b[<0;5;3M".to_vec()));
        assert_eq!(report(Button::Left, Kind::Release, Mods::default(), 4, 2, m), Some(b"\x1b[<0;5;3m".to_vec()));
        let ctrl = Mods { ctrl: true, ..Default::default() };
        assert_eq!(report(Button::WheelUp, Kind::Press, ctrl, 0, 0, m), Some(b"\x1b[<80;1;1M".to_vec()));
        let drag = m | TermMode::MOUSE_DRAG;
        assert_eq!(report(Button::Left, Kind::Motion, Mods::default(), 1, 1, drag), Some(b"\x1b[<32;2;2M".to_vec()));
    }

    #[test]
    fn x10_reports() {
        let m = TermMode::MOUSE_REPORT_CLICK;
        assert_eq!(report(Button::Right, Kind::Press, Mods::default(), 0, 0, m), Some(vec![0x1b, b'[', b'M', 34, 33, 33]));
        assert_eq!(report(Button::Right, Kind::Release, Mods::default(), 0, 0, m), Some(vec![0x1b, b'[', b'M', 35, 33, 33]));
        assert_eq!(report(Button::Left, Kind::Press, Mods::default(), 300, 0, m), None);
    }

    #[test]
    fn wheel_in_a_full_screen_program_is_arrows() {
        assert_eq!(alternate_scroll(2, TermMode::empty()), b"\x1b[A\x1b[A".to_vec());
        assert_eq!(alternate_scroll(-1, TermMode::APP_CURSOR), b"\x1bOB".to_vec());
    }
}
