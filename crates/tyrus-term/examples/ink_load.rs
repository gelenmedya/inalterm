//! A synthetic load shaped like an Ink TUI (agent CLIs) in a long session, for measuring a terminal:
//!
//! 1. history: `--lines` lines of styled output (SGR colours, bold, a link now and then);
//! 2. redraws: for `--seconds`, `--fps` times a second, a `--region`-line block at the bottom is erased line by line
//!    with cursor-up + erase-line and drawn again (a spinner, a status, a box), inside a synchronized update
//!    (`CSI ? 2026 h` … `CSI ? 2026 l`), as Ink does;
//! 3. bursts: every `--burst-every` seconds, `--burst` lines are printed above the block in one go (a tool's output).
//!
//! `ink_load --lines 20000 --region 40 --fps 60 --seconds 10 --burst 2000 --burst-every 2`
//! Prints how long each phase took on stderr at the end (after the block is cleared).

use std::io::Write;
use std::time::{Duration, Instant};

fn arg(name: &str, default: f64) -> f64 {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(default)
}

const WORDS: &[&str] = &[
    "fn", "let", "match", "impl", "async", "await", "terminal", "render", "frame", "scrollback", "conpty", "parser", "glyph",
    "shaped", "viewport", "cursor", "selection", "update", "synchronized", "output", "ink", "react", "token", "agent",
];

fn styled_line(out: &mut Vec<u8>, i: usize, cols: usize) {
    let mut seed = i.wrapping_mul(2654435761);
    let mut len = 0;
    let _ = write!(out, "\x1b[38;5;{}m{:>6}\x1b[0m ", 240 + (i % 10), i);
    len += 7;
    while len < cols.saturating_sub(12) {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let w = WORDS[(seed >> 33) % WORDS.len()];
        let style = (seed >> 20) % 7;
        match style {
            0 => {
                let _ = write!(out, "\x1b[1;38;2;{};{};{}m{w}\x1b[0m ", 120 + (seed % 120) as u8, 200, 160);
            }
            1 => {
                let _ = write!(out, "\x1b[3;33m{w}\x1b[0m ");
            }
            2 => {
                let _ = write!(out, "\x1b]8;;https://example.com/{i}\x1b\\{w}\x1b]8;;\x1b\\ ");
            }
            3 => {
                let _ = write!(out, "\x1b[48;5;236m{w}\x1b[0m ");
            }
            _ => {
                let _ = write!(out, "{w} ");
            }
        }
        len += w.len() + 1;
    }
    out.extend_from_slice(b"\r\n");
}

fn block(out: &mut Vec<u8>, frame: usize, region: usize, cols: usize) {
    const SPIN: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    let inner = cols.saturating_sub(4).max(10);
    let _ = write!(out, "\x1b[38;5;214m{} Thinking… \x1b[2m({}s · esc to interrupt)\x1b[0m\r\n", SPIN[frame % SPIN.len()], frame / 30);
    let _ = write!(out, "\x1b[38;5;240m╭{}╮\x1b[0m\r\n", "─".repeat(inner));
    for r in 0..region.saturating_sub(4) {
        let text = format!("line {r:>2} of the live region, frame {frame}, {}", "·".repeat((frame + r) % 20));
        let text: String = text.chars().take(inner.saturating_sub(2)).collect();
        let pad = inner.saturating_sub(text.chars().count() + 1);
        let _ = write!(out, "\x1b[38;5;240m│\x1b[0m \x1b[{}m{text}\x1b[0m{}\x1b[38;5;240m│\x1b[0m\r\n", 32 + (r % 6), " ".repeat(pad));
    }
    let _ = write!(out, "\x1b[38;5;240m╰{}╯\x1b[0m\r\n", "─".repeat(inner));
    let _ = write!(out, "\x1b[2m> \x1b[0m\x1b[7m \x1b[0m");
}

/// Ink's erase: up one line and clear it, `count` times, then to column 1.
fn erase(out: &mut Vec<u8>, count: usize) {
    out.extend_from_slice(b"\x1b[2K");
    for _ in 1..count {
        out.extend_from_slice(b"\x1b[1A\x1b[2K");
    }
    out.extend_from_slice(b"\x1b[G");
}

fn main() {
    let lines = arg("--lines", 20000.0) as usize;
    let region = arg("--region", 40.0) as usize;
    let fps = arg("--fps", 60.0);
    let seconds = arg("--seconds", 10.0);
    let burst = arg("--burst", 2000.0) as usize;
    let burst_every = arg("--burst-every", 2.0);
    let cols = arg("--cols", 120.0) as usize;
    let mut stdout = std::io::stdout().lock();

    let t0 = Instant::now();
    let mut buf = Vec::with_capacity(1 << 20);
    for i in 0..lines {
        styled_line(&mut buf, i, cols);
        if buf.len() > 1 << 16 {
            let _ = stdout.write_all(&buf);
            buf.clear();
        }
    }
    let _ = stdout.write_all(&buf);
    let _ = stdout.flush();
    let history = t0.elapsed();

    let t1 = Instant::now();
    let frame_time = Duration::from_secs_f64(1.0 / fps);
    let mut frame = 0usize;
    let mut next_burst = burst_every;
    let mut written = 0usize;
    let mut drawn = false;
    let mut line_no = lines;
    while t1.elapsed().as_secs_f64() < seconds {
        let start = Instant::now();
        buf.clear();
        buf.extend_from_slice(b"\x1b[?2026h");
        if drawn {
            erase(&mut buf, region);
        }
        if t1.elapsed().as_secs_f64() >= next_burst {
            next_burst += burst_every;
            for _ in 0..burst {
                styled_line(&mut buf, line_no, cols);
                line_no += 1;
            }
        }
        block(&mut buf, frame, region, cols);
        buf.extend_from_slice(b"\x1b[?2026l");
        let _ = stdout.write_all(&buf);
        let _ = stdout.flush();
        written += buf.len();
        drawn = true;
        frame += 1;
        if let Some(rest) = frame_time.checked_sub(start.elapsed()) {
            std::thread::sleep(rest);
        }
    }
    let redraws = t1.elapsed();
    buf.clear();
    erase(&mut buf, region);
    let _ = stdout.write_all(&buf);
    let _ = stdout.flush();
    eprintln!(
        "ink_load: history {lines} lines in {:.0} ms; {frame} frames in {:.1} s ({:.1} fps achieved, {:.1} MB)",
        history.as_secs_f64() * 1000.0,
        redraws.as_secs_f64(),
        frame as f64 / redraws.as_secs_f64(),
        written as f64 / 1e6
    );
}
