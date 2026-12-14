//! A console program for checking what passes through ConPTY (run inside Tyrus, or by the engine's probe test).
//!
//! - `vt_probe vt <log> <seconds> [sequences]`: VT input mode; writes the sequences (escapes like `\e`, `\x07`), then
//!   logs every input byte it gets, escaped, one read per line.
//! - `vt_probe rec <log> <seconds> [sequences]`: like `vt` but reads input records (what PSReadLine sees): each key
//!   event as `down vk sc uc ctrl`.
//! - `vt_probe env <log>`: writes the environment to the log.

#[cfg(windows)]
fn main() {
    use std::io::Write;
    use std::time::{Duration, Instant};
    use windows::Win32::System::Console::*;

    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("vt");
    let log_path = args.get(2).cloned().unwrap_or_else(|| "vt_probe.log".into());
    let mut log = std::fs::File::create(&log_path).expect("log");
    if mode == "env" {
        for (k, v) in std::env::vars_os() {
            let _ = writeln!(log, "{}={}", k.to_string_lossy(), v.to_string_lossy());
        }
        return;
    }
    let seconds: f32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(5.0);
    let seq = unescape(args.get(4).map(String::as_str).unwrap_or(""));
    unsafe {
        let hin = GetStdHandle(STD_INPUT_HANDLE).unwrap();
        let hout = GetStdHandle(STD_OUTPUT_HANDLE).unwrap();
        let _ = SetConsoleMode(hout, ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING | DISABLE_NEWLINE_AUTO_RETURN);
        let in_mode = if mode == "vt" { ENABLE_VIRTUAL_TERMINAL_INPUT } else { CONSOLE_MODE(0) };
        let _ = SetConsoleMode(hin, in_mode);
        let mut out = std::io::stdout();
        let _ = out.write_all(b"probe ready\r\n");
        let _ = out.write_all(&seq);
        let _ = out.flush();
        let end = Instant::now() + Duration::from_secs_f32(seconds);
        while Instant::now() < end {
            let left = end.saturating_duration_since(Instant::now()).as_millis() as u32;
            if windows::Win32::System::Threading::WaitForSingleObject(hin, left.max(1)) != windows::Win32::Foundation::WAIT_OBJECT_0 {
                continue;
            }
            if mode == "vt" {
                let mut buf = [0u8; 4096];
                let mut n = 0u32;
                if windows::Win32::Storage::FileSystem::ReadFile(hin, Some(&mut buf), Some(&mut n), None).is_err() {
                    break;
                }
                let _ = writeln!(log, "{}", escape(&buf[..n as usize]));
            } else {
                let mut recs = [INPUT_RECORD::default(); 64];
                let mut n = 0u32;
                if ReadConsoleInputW(hin, &mut recs, &mut n).is_err() {
                    break;
                }
                for r in &recs[..n as usize] {
                    if r.EventType as u32 == KEY_EVENT {
                        let k = r.Event.KeyEvent;
                        let _ = writeln!(
                            log,
                            "key {} vk={:#04x} sc={:#04x} uc={:#06x} ctrl={:#06x}",
                            if k.bKeyDown.as_bool() { "down" } else { "up" },
                            k.wVirtualKeyCode,
                            k.wVirtualScanCode,
                            k.uChar.UnicodeChar,
                            k.dwControlKeyState
                        );
                    } else {
                        let _ = writeln!(log, "event {}", r.EventType);
                    }
                }
            }
            let _ = log.flush();
        }
    }
}

#[cfg(not(windows))]
fn main() {}

/// `\e`, `\xHH`, `\r`, `\n`, `\\` to bytes.
#[allow(dead_code)]
fn unescape(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            match b[i + 1] {
                b'e' => out.push(0x1b),
                b'r' => out.push(b'\r'),
                b'n' => out.push(b'\n'),
                b'a' => out.push(7),
                b'\\' => out.push(b'\\'),
                b'x' if i + 3 < b.len() + 1 => {
                    let h = std::str::from_utf8(&b[i + 2..(i + 4).min(b.len())]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
                    out.push(h.unwrap_or(b'?'));
                    i += 4;
                    continue;
                }
                c => out.push(c),
            }
            i += 2;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

#[allow(dead_code)]
fn escape(b: &[u8]) -> String {
    let mut s = String::new();
    for &c in b {
        match c {
            0x1b => s.push_str("\\e"),
            0x20..=0x7e => s.push(c as char),
            _ => s.push_str(&format!("\\x{c:02x}")),
        }
    }
    s
}
