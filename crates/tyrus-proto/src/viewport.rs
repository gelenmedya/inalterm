//! Compact viewport snapshot and row-delta types with binary serialization.
//!
//! Only visible rows are sent from `tyrus-daemon` to the GPUI window; when a terminal updates
//! incrementally, only rows flagged by `alacritty_terminal::Term::damage()` are transmitted,
//! with trailing blank default cells elided.

use std::io::{self, Cursor, Read, Write};

use serde::{Deserialize, Serialize};

/// Compact representation of a cell's foreground, background, or underline colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CellColor {
    /// Named ANSI / special colour (matches `alacritty_terminal::vte::ansi::NamedColor as u16`).
    Named(u16),
    /// Indexed 256-colour palette entry.
    Indexed(u8),
    /// 24-bit true colour.
    Rgb(u8, u8, u8),
}

impl Default for CellColor {
    fn default() -> Self {
        Self::Named(256) // NamedColor::Foreground
    }
}

/// One cell in a viewport row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactCell {
    pub c: char,
    pub fg: CellColor,
    pub bg: CellColor,
    /// Raw bits of `alacritty_terminal::term::cell::Flags`.
    pub flags: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underline_color: Option<CellColor>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub zerowidth: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hyperlink: Option<String>,
}

impl Default for CompactCell {
    fn default() -> Self {
        Self::blank()
    }
}

impl CompactCell {
    /// Standard default blank cell (space, default fg 256, default bg 257, no flags).
    pub const fn blank() -> Self {
        Self {
            c: ' ',
            fg: CellColor::Named(256),
            bg: CellColor::Named(257),
            flags: 0,
            underline_color: None,
            zerowidth: String::new(),
            hyperlink: None,
        }
    }

    pub fn is_default_blank(&self) -> bool {
        (self.c == ' ' || self.c == '\0')
            && self.fg == CellColor::Named(256)
            && self.bg == CellColor::Named(257)
            && self.flags == 0
            && self.underline_color.is_none()
            && self.zerowidth.is_empty()
            && self.hyperlink.is_none()
    }
}

/// One row of viewport cells. Trailing default-blank cells may be omitted (the receiver pads to `cols`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewportRow {
    /// Row index from the top of the requested viewport (`0..rows`).
    pub row: u16,
    pub cells: Vec<CompactCell>,
}

/// Cursor geometry and style for the viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorInfo {
    /// Grid line (`0` is top of live screen, negative is scrollback).
    pub line: i32,
    pub col: u16,
    /// `0=Block, 1=Beam, 2=Underline, 3=HollowBlock, 4=Hidden`.
    pub shape: u8,
    pub blinking: bool,
    pub visible: bool,
}

/// A full viewport snapshot (`full == true`) or incremental row delta (`full == false`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewportFrame {
    pub id: u32,
    /// Monotonic output sequence number from the daemon.
    pub seq: u64,
    pub full: bool,
    pub cols: u16,
    pub rows: u16,
    pub history_size: usize,
    pub display_offset: usize,
    /// Raw bits of `alacritty_terminal::term::TermMode`.
    pub mode_bits: u32,
    pub win32_input: bool,
    pub cursor: CursorInfo,
    /// Non-default OSC 4/10/11/12 palette overrides `(index, [r, g, b])`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub palette_overrides: Vec<(u16, [u8; 3])>,
    pub updates: Vec<ViewportRow>,
}

/// A regex search match returned by the daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchMatch {
    pub start_line: i32,
    pub start_col: u16,
    pub end_line: i32,
    pub end_col: u16,
}

/// A logical wrapped line around a cell, for Ctrl-click link detection without holding scrollback locally.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineAround {
    /// If the hovered cell itself carries an OSC 8 hyperlink.
    pub osc8: Option<(i32, u16, i32, u16, String)>,
    /// Logical wrapped text and cell coordinates `(line, col)` per char.
    pub text: String,
    pub coords: Vec<(i32, u16)>,
}

// ---- compact binary encoding for ViewportFrame ----------------------------------------------------------------------
//
// Format (little-endian):
//   id: u32, seq: u64, flags_byte: u8 (bit0=full, bit1=win32_input, bit2=cursor.blinking, bit3=cursor.visible)
//   cols: u16, rows: u16, history_size: u32, display_offset: u32, mode_bits: u32
//   cursor.line: i32, cursor.col: u16, cursor.shape: u8
//   palette_len: u16, [idx: u16, r: u8, g: u8, b: u8]*
//   updates_len: u16, for each ViewportRow:
//     row: u16, active_cells: u16 (trailing default blanks trimmed!)
//     for each cell:
//       tag: u8:
//         bit 0..=1: fg kind (0=default 256, 1=Named u16, 2=Indexed u8, 3=Rgb 3B)
//         bit 2..=3: bg kind (0=default 257, 1=Named u16, 2=Indexed u8, 3=Rgb 3B)
//         bit 4: has non-zero flags (u16)
//         bit 5: has underline_color
//         bit 6: has zerowidth or hyperlink (extra byte: bit0=zw, bit1=link)
//         bit 7: RLE blank run! If tag == 0x80: next u16 is count of consecutive default-blank cells.
//       if tag != 0x80: char as u32 (UTF-32), followed by optional fields in tag bit order.

const TAG_BLANK_RLE: u8 = 0x80;

fn write_u8(w: &mut impl Write, v: u8) -> io::Result<()> {
    w.write_all(&[v])
}
fn write_u16(w: &mut impl Write, v: u16) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}
fn write_u32(w: &mut impl Write, v: u32) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}
fn write_i32(w: &mut impl Write, v: i32) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}
fn write_u64(w: &mut impl Write, v: u64) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

fn read_u8(r: &mut impl Read) -> io::Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}
fn read_u16(r: &mut impl Read) -> io::Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_le_bytes(b))
}
fn read_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}
fn read_i32(r: &mut impl Read) -> io::Result<i32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(i32::from_le_bytes(b))
}
fn read_u64(r: &mut impl Read) -> io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn write_str(w: &mut impl Write, s: &str) -> io::Result<()> {
    let bytes = s.as_bytes();
    let len = bytes.len().min(u16::MAX as usize) as u16;
    write_u16(w, len)?;
    w.write_all(&bytes[..len as usize])
}

fn read_str(r: &mut impl Read) -> io::Result<String> {
    let len = read_u16(r)? as usize;
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    String::from_utf8(buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn color_kind(c: CellColor, default_named: u16) -> u8 {
    match c {
        CellColor::Named(n) if n == default_named => 0,
        CellColor::Named(_) => 1,
        CellColor::Indexed(_) => 2,
        CellColor::Rgb(..) => 3,
    }
}

fn write_color(w: &mut impl Write, c: CellColor, kind: u8) -> io::Result<()> {
    match (kind, c) {
        (0, _) => Ok(()),
        (1, CellColor::Named(n)) => write_u16(w, n),
        (2, CellColor::Indexed(i)) => write_u8(w, i),
        (3, CellColor::Rgb(r, g, b)) => w.write_all(&[r, g, b]),
        _ => Ok(()),
    }
}

fn read_color(r: &mut impl Read, kind: u8, default_named: u16) -> io::Result<CellColor> {
    match kind {
        0 => Ok(CellColor::Named(default_named)),
        1 => Ok(CellColor::Named(read_u16(r)?)),
        2 => Ok(CellColor::Indexed(read_u8(r)?)),
        3 => {
            let mut rgb = [0u8; 3];
            r.read_exact(&mut rgb)?;
            Ok(CellColor::Rgb(rgb[0], rgb[1], rgb[2]))
        }
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "invalid color kind")),
    }
}

/// Encodes a [`ViewportFrame`] into a compact binary payload (typically 10-30x smaller than JSON).
pub fn encode_viewport(frame: &ViewportFrame) -> Vec<u8> {
    let mut out = Vec::with_capacity(256 + frame.updates.len() * 128);
    let _ = write_u32(&mut out, frame.id);
    let _ = write_u64(&mut out, frame.seq);
    let flags_byte = (frame.full as u8)
        | ((frame.win32_input as u8) << 1)
        | ((frame.cursor.blinking as u8) << 2)
        | ((frame.cursor.visible as u8) << 3);
    let _ = write_u8(&mut out, flags_byte);
    let _ = write_u16(&mut out, frame.cols);
    let _ = write_u16(&mut out, frame.rows);
    let _ = write_u32(&mut out, frame.history_size.min(u32::MAX as usize) as u32);
    let _ = write_u32(&mut out, frame.display_offset.min(u32::MAX as usize) as u32);
    let _ = write_u32(&mut out, frame.mode_bits);
    let _ = write_i32(&mut out, frame.cursor.line);
    let _ = write_u16(&mut out, frame.cursor.col);
    let _ = write_u8(&mut out, frame.cursor.shape);

    let pal_len = frame.palette_overrides.len().min(u16::MAX as usize) as u16;
    let _ = write_u16(&mut out, pal_len);
    for &(idx, rgb) in frame.palette_overrides.iter().take(pal_len as usize) {
        let _ = write_u16(&mut out, idx);
        let _ = out.write_all(&rgb);
    }

    let upd_len = frame.updates.len().min(u16::MAX as usize) as u16;
    let _ = write_u16(&mut out, upd_len);
    for row in frame.updates.iter().take(upd_len as usize) {
        let _ = write_u16(&mut out, row.row);
        // Trim trailing default-blank cells
        let mut active = row.cells.len();
        while active > 0 && row.cells[active - 1].is_default_blank() {
            active -= 1;
        }
        let active = active.min(u16::MAX as usize);
        let _ = write_u16(&mut out, active as u16);

        let mut i = 0;
        while i < active {
            if row.cells[i].is_default_blank() {
                let start = i;
                while i < active && row.cells[i].is_default_blank() {
                    i += 1;
                }
                let run = (i - start) as u16;
                let _ = write_u8(&mut out, TAG_BLANK_RLE);
                let _ = write_u16(&mut out, run);
                continue;
            }
            let cell = &row.cells[i];
            i += 1;
            let fg_k = color_kind(cell.fg, 256);
            let bg_k = color_kind(cell.bg, 257);
            let has_flags = cell.flags != 0;
            let has_ul = cell.underline_color.is_some();
            let has_extra = !cell.zerowidth.is_empty() || cell.hyperlink.is_some();
            let tag = fg_k
                | (bg_k << 2)
                | ((has_flags as u8) << 4)
                | ((has_ul as u8) << 5)
                | ((has_extra as u8) << 6);
            let _ = write_u8(&mut out, tag);
            let _ = write_u32(&mut out, cell.c as u32);
            let _ = write_color(&mut out, cell.fg, fg_k);
            let _ = write_color(&mut out, cell.bg, bg_k);
            if has_flags {
                let _ = write_u16(&mut out, cell.flags);
            }
            if let Some(ul) = cell.underline_color {
                let ul_k = color_kind(ul, 256);
                let _ = write_u8(&mut out, ul_k);
                let _ = write_color(&mut out, ul, ul_k);
            }
            if has_extra {
                let ex = (!cell.zerowidth.is_empty() as u8) | ((cell.hyperlink.is_some() as u8) << 1);
                let _ = write_u8(&mut out, ex);
                if !cell.zerowidth.is_empty() {
                    let _ = write_str(&mut out, &cell.zerowidth);
                }
                if let Some(link) = &cell.hyperlink {
                    let _ = write_str(&mut out, link);
                }
            }
        }
    }
    out
}

/// Decodes a compact binary [`ViewportFrame`].
pub fn decode_viewport(bytes: &[u8]) -> io::Result<ViewportFrame> {
    let mut r = Cursor::new(bytes);
    let id = read_u32(&mut r)?;
    let seq = read_u64(&mut r)?;
    let flags_byte = read_u8(&mut r)?;
    let full = flags_byte & 1 != 0;
    let win32_input = flags_byte & 2 != 0;
    let blinking = flags_byte & 4 != 0;
    let visible = flags_byte & 8 != 0;
    let cols = read_u16(&mut r)?;
    let rows = read_u16(&mut r)?;
    let history_size = read_u32(&mut r)? as usize;
    let display_offset = read_u32(&mut r)? as usize;
    let mode_bits = read_u32(&mut r)?;
    let cursor = CursorInfo {
        line: read_i32(&mut r)?,
        col: read_u16(&mut r)?,
        shape: read_u8(&mut r)?,
        blinking,
        visible,
    };

    let pal_len = read_u16(&mut r)? as usize;
    let mut palette_overrides = Vec::with_capacity(pal_len);
    for _ in 0..pal_len {
        let idx = read_u16(&mut r)?;
        let mut rgb = [0u8; 3];
        r.read_exact(&mut rgb)?;
        palette_overrides.push((idx, rgb));
    }

    let upd_len = read_u16(&mut r)? as usize;
    let mut updates = Vec::with_capacity(upd_len);
    for _ in 0..upd_len {
        let row = read_u16(&mut r)?;
        let active = read_u16(&mut r)? as usize;
        let mut cells = Vec::with_capacity(active);
        while cells.len() < active {
            let tag = read_u8(&mut r)?;
            if tag == TAG_BLANK_RLE {
                let run = read_u16(&mut r)? as usize;
                if cells.len() + run > active {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "RLE exceeds active row length"));
                }
                for _ in 0..run {
                    cells.push(CompactCell::blank());
                }
                continue;
            }
            let cp = read_u32(&mut r)?;
            let c = char::from_u32(cp).unwrap_or('\u{FFFD}');
            let fg_k = tag & 0x03;
            let bg_k = (tag >> 2) & 0x03;
            let has_flags = tag & (1 << 4) != 0;
            let has_ul = tag & (1 << 5) != 0;
            let has_extra = tag & (1 << 6) != 0;
            let fg = read_color(&mut r, fg_k, 256)?;
            let bg = read_color(&mut r, bg_k, 257)?;
            let flags = if has_flags { read_u16(&mut r)? } else { 0 };
            let underline_color = if has_ul {
                let ul_k = read_u8(&mut r)?;
                Some(read_color(&mut r, ul_k, 256)?)
            } else {
                None
            };
            let (zerowidth, hyperlink) = if has_extra {
                let ex = read_u8(&mut r)?;
                let zw = if ex & 1 != 0 { read_str(&mut r)? } else { String::new() };
                let link = if ex & 2 != 0 { Some(read_str(&mut r)?) } else { None };
                (zw, link)
            } else {
                (String::new(), None)
            };
            cells.push(CompactCell { c, fg, bg, flags, underline_color, zerowidth, hyperlink });
        }
        updates.push(ViewportRow { row, cells });
    }

    Ok(ViewportFrame {
        id,
        seq,
        full,
        cols,
        rows,
        history_size,
        display_offset,
        mode_bits,
        win32_input,
        cursor,
        palette_overrides,
        updates,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_binary_round_trip_and_compactness() {
        let mut cells = vec![CompactCell::blank(); 80];
        cells[0] = CompactCell {
            c: 'H',
            fg: CellColor::Rgb(10, 200, 255),
            bg: CellColor::Indexed(236),
            flags: 0x0001,
            underline_color: Some(CellColor::Rgb(255, 0, 0)),
            zerowidth: String::new(),
            hyperlink: Some("https://example.com".into()),
        };
        cells[10] = CompactCell { c: 'ğ', fg: CellColor::Named(2), ..CompactCell::blank() };
        let frame = ViewportFrame {
            id: 2,
            seq: 99,
            full: false,
            cols: 80,
            rows: 24,
            history_size: 1200,
            display_offset: 0,
            mode_bits: 0x1234,
            win32_input: true,
            cursor: CursorInfo { line: 5, col: 11, shape: 1, blinking: true, visible: true },
            palette_overrides: vec![(10, [1, 2, 3])],
            updates: vec![ViewportRow { row: 5, cells }],
        };
        let encoded = encode_viewport(&frame);
        // Trailing 69 blanks trimmed + 9 middle blanks RLE'd into 3 bytes -> very compact!
        assert!(encoded.len() < 120, "expected compact frame, got {} bytes", encoded.len());
        let decoded = decode_viewport(&encoded).unwrap();
        assert_eq!(decoded.id, frame.id);
        assert_eq!(decoded.seq, frame.seq);
        assert_eq!(decoded.cursor, frame.cursor);
        assert_eq!(decoded.palette_overrides, frame.palette_overrides);
        assert_eq!(decoded.updates[0].cells.len(), 11);
        assert_eq!(decoded.updates[0].cells[0], frame.updates[0].cells[0]);
        assert_eq!(decoded.updates[0].cells[1], CompactCell::blank());
        assert_eq!(decoded.updates[0].cells[10], frame.updates[0].cells[10]);
    }
}
