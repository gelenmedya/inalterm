//! Extracts compact viewport frames/deltas, clean agent-readable text, search matches,
//! selection ranges, and wrapped lines directly from `alacritty_terminal::Term`.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point as GridPoint, Side};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::COUNT as COLOR_COUNT;
use alacritty_terminal::term::search::RegexSearch;
use alacritty_terminal::term::{Term, TermDamage, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape};

use tyrus_proto::{CellColor, CompactCell, CursorInfo, LineAround, SearchMatch, ViewportFrame, ViewportRow};

fn map_color(c: Color) -> CellColor {
    match c {
        Color::Named(n) => CellColor::Named(n as u16),
        Color::Indexed(i) => CellColor::Indexed(i),
        Color::Spec(rgb) => CellColor::Rgb(rgb.r, rgb.g, rgb.b),
    }
}

fn map_cell(cell: &Cell) -> CompactCell {
    let mut zerowidth = String::new();
    if let Some(z) = cell.zerowidth() {
        zerowidth.extend(z.iter());
    }
    CompactCell {
        c: cell.c,
        fg: map_color(cell.fg),
        bg: map_color(cell.bg),
        flags: cell.flags.bits(),
        underline_color: cell.underline_color().map(map_color),
        zerowidth,
        hyperlink: cell.hyperlink().map(|h| h.uri().to_string()),
    }
}

fn map_shape(shape: CursorShape) -> u8 {
    match shape {
        CursorShape::Block => 0,
        CursorShape::Beam => 1,
        CursorShape::Underline => 2,
        CursorShape::HollowBlock => 3,
        CursorShape::Hidden => 4,
    }
}

pub fn shape_from_u8(v: u8) -> CursorShape {
    match v {
        1 => CursorShape::Beam,
        2 => CursorShape::Underline,
        3 => CursorShape::HollowBlock,
        4 => CursorShape::Hidden,
        _ => CursorShape::Block,
    }
}

/// Extracts a [`ViewportFrame`] from `term`.
///
/// When `full` is `false` and `display_offset == 0`, uses `term.damage()` so only changed rows are encoded.
/// Callers with multiple attached viewers should pass `full = true` when a viewer is scrolled or freshly attached.
#[allow(clippy::too_many_arguments)]
pub fn extract_viewport<T: alacritty_terminal::event::EventListener>(
    id: u32,
    seq: u64,
    term: &mut Term<T>,
    display_offset: usize,
    requested_rows: usize,
    win32_input: bool,
    full: bool,
    reset_damage: bool,
) -> ViewportFrame {
    let mode = *term.mode();
    let cols = term.columns();
    let screen_rows = term.screen_lines();
    let rows = if requested_rows == 0 { screen_rows } else { requested_rows.min(screen_rows + 2) };
    let history_size = term.grid().history_size();
    let d = display_offset.min(history_size);

    let rc = term.renderable_content().cursor;
    let cstyle = term.cursor_style();
    let cursor = CursorInfo {
        line: rc.point.line.0,
        col: rc.point.column.0 as u16,
        shape: map_shape(rc.shape),
        blinking: cstyle.blinking,
        visible: mode.contains(TermMode::SHOW_CURSOR) && rc.shape != CursorShape::Hidden,
    };

    let mut palette_overrides = Vec::new();
    let colors = term.colors();
    for idx in 0..COLOR_COUNT {
        if let Some(rgb) = colors[idx] {
            palette_overrides.push((idx as u16, [rgb.r, rgb.g, rgb.b]));
        }
    }

    let (send_full, damaged_lines): (bool, Vec<usize>) = if full || d > 0 {
        (true, Vec::new())
    } else {
        match term.damage() {
            TermDamage::Full => (true, Vec::new()),
            TermDamage::Partial(iter) => {
                let mut lines: Vec<usize> = iter.map(|b| b.line).filter(|&l| l < rows).collect();
                lines.sort_unstable();
                lines.dedup();
                (false, lines)
            }
        }
    };

    let grid = term.grid();
    let first = grid.topmost_line().0;
    let last = grid.bottommost_line().0;
    let top = -(d as i32);

    let extract_row = |r: usize| -> ViewportRow {
        let line_idx = top + r as i32;
        if line_idx < first || line_idx > last {
            return ViewportRow { row: r as u16, cells: Vec::new() };
        }
        let row = &grid[Line(line_idx)];
        let mut cells = Vec::with_capacity(cols);
        for c in 0..cols {
            cells.push(map_cell(&row[Column(c)]));
        }
        ViewportRow { row: r as u16, cells }
    };

    let updates = if send_full {
        (0..rows).map(extract_row).collect()
    } else {
        damaged_lines.into_iter().map(extract_row).collect()
    };

    if reset_damage {
        term.reset_damage();
    }

    ViewportFrame {
        id,
        seq,
        full: send_full,
        cols: cols as u16,
        rows: rows as u16,
        history_size,
        display_offset: d,
        mode_bits: mode.bits(),
        win32_input,
        cursor,
        palette_overrides,
        updates,
    }
}

/// Extracts clean logical lines from the terminal grid (joining wrapped rows, trimming trailing whitespace).
/// Returns `(text, total_logical_lines, truncated)`.
pub fn extract_text<T>(term: &Term<T>, max_lines: usize, include_ansi: bool, visible_only: bool) -> (String, usize, bool) {
    let grid = term.grid();
    let cols = grid.columns();
    let first = if visible_only { 0 } else { grid.topmost_line().0 };
    let last = grid.bottommost_line().0;

    // Build logical lines from top to bottom
    let mut logical: Vec<String> = Vec::new();
    let mut cur = String::new();
    for line_idx in first..=last {
        let row = &grid[Line(line_idx)];
        let wraps = cols > 0 && row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
        let mut row_str = String::new();
        let mut last_fg: Option<Color> = None;
        let mut last_bold = false;
        for c in 0..cols {
            let cell = &row[Column(c)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            if include_ansi {
                let bold = cell.flags.contains(Flags::BOLD);
                if last_fg != Some(cell.fg) || last_bold != bold {
                    append_sgr(&mut row_str, cell.fg, bold);
                    last_fg = Some(cell.fg);
                    last_bold = bold;
                }
            }
            let ch = if cell.c == '\0' { ' ' } else { cell.c };
            row_str.push(ch);
            if let Some(z) = cell.zerowidth() {
                row_str.extend(z.iter());
            }
        }
        if include_ansi && last_fg.is_some() {
            row_str.push_str("\x1b[0m");
        }
        if wraps {
            cur.push_str(&row_str);
        } else {
            cur.push_str(row_str.trim_end());
            logical.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        logical.push(cur.trim_end().to_string());
    }

    // Trim trailing completely blank lines (typical empty rows below the prompt)
    while logical.last().is_some_and(|l| l.trim().is_empty()) {
        logical.pop();
    }

    let total = logical.len();
    let cap = max_lines.clamp(1, 4000);
    let truncated = total > cap;
    let start = total.saturating_sub(cap);
    let text = logical[start..].join("\n");
    (text, total, truncated)
}

fn append_sgr(out: &mut String, fg: Color, bold: bool) {
    out.push_str("\x1b[0");
    if bold {
        out.push_str(";1");
    }
    match fg {
        Color::Named(n) => {
            let i = n as usize;
            if i < 8 {
                out.push_str(&format!(";{}", 30 + i));
            } else if i < 16 {
                out.push_str(&format!(";{}", 90 + (i - 8)));
            }
        }
        Color::Indexed(i) => out.push_str(&format!(";38;5;{i}")),
        Color::Spec(rgb) => out.push_str(&format!(";38;2;{};{};{}", rgb.r, rgb.g, rgb.b)),
    }
    out.push('m');
}

/// Runs regex search directly against the daemon's `Term` scrollback.
pub fn search_term<T>(
    term: &Term<T>,
    query: &str,
    from_line: i32,
    from_col: u16,
    forward: bool,
    visible_top: Option<i32>,
    visible_rows: Option<usize>,
) -> (Option<SearchMatch>, Vec<SearchMatch>) {
    if query.is_empty() {
        return (None, Vec::new());
    }
    let escaped = escape_regex(query);
    let Ok(mut regex) = RegexSearch::new(&escaped) else {
        return (None, Vec::new());
    };
    let grid = term.grid();
    let cols = grid.columns();
    if cols == 0 {
        return (None, Vec::new());
    }
    let line = from_line.clamp(grid.topmost_line().0, grid.bottommost_line().0);
    let col = (from_col as usize).min(cols - 1);
    let origin = GridPoint::new(Line(line), Column(col));
    let dir = if forward { Direction::Right } else { Direction::Left };
    let side = if forward { Side::Left } else { Side::Right };

    let current = term.search_next(&mut regex, origin, dir, side, None).map(|m| SearchMatch {
        start_line: m.start().line.0,
        start_col: m.start().column.0 as u16,
        end_line: m.end().line.0,
        end_col: m.end().column.0 as u16,
    });

    let mut visible = Vec::new();
    if let (Some(vtop), Some(vrows)) = (visible_top, visible_rows) {
        let top = Line(vtop.max(grid.topmost_line().0));
        let bottom = Line((vtop + vrows as i32 - 1).min(grid.bottommost_line().0));
        if top <= bottom {
            let mut start = GridPoint::new(top, Column(0));
            let end = GridPoint::new(bottom, Column(cols - 1));
            while start <= end && visible.len() < 500 {
                let Some(m) = term.regex_search_right(&mut regex, start, end) else { break };
                let next = m.end().add(term, Boundary::None, 1);
                visible.push(SearchMatch {
                    start_line: m.start().line.0,
                    start_col: m.start().column.0 as u16,
                    end_line: m.end().line.0,
                    end_col: m.end().column.0 as u16,
                });
                if next <= start {
                    break;
                }
                start = next;
            }
        }
    }
    (current, visible)
}

/// Extracts text for a selection range (`(start_line, start_col)..=(end_line, end_col)`).
pub fn extract_text_range<T>(
    term: &Term<T>,
    start_line: i32,
    start_col: u16,
    end_line: i32,
    end_col: u16,
    block: bool,
) -> String {
    let grid = term.grid();
    let cols = grid.columns();
    if cols == 0 {
        return String::new();
    }
    let ((sl, sc), (el, ec)) = if (start_line, start_col) <= (end_line, end_col) {
        ((start_line, start_col as usize), (end_line, end_col as usize))
    } else {
        ((end_line, end_col as usize), (start_line, start_col as usize))
    };
    let first = grid.topmost_line().0;
    let last = grid.bottommost_line().0;
    let mut out = String::new();
    for line_idx in sl.max(first)..=el.min(last) {
        let row = &grid[Line(line_idx)];
        let (c0, c1) = if block {
            (sc.min(ec).min(cols - 1), sc.max(ec).min(cols - 1))
        } else {
            (
                if line_idx == sl { sc.min(cols - 1) } else { 0 },
                if line_idx == el { ec.min(cols - 1) } else { cols - 1 },
            )
        };
        let mut line_s = String::new();
        for c in c0..=c1 {
            let cell = &row[Column(c)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            line_s.push(if cell.c == '\0' { ' ' } else { cell.c });
            if let Some(z) = cell.zerowidth() {
                line_s.extend(z.iter());
            }
        }
        let wraps = !block && line_idx < el && row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
        if wraps {
            out.push_str(&line_s);
        } else {
            out.push_str(line_s.trim_end());
            if line_idx < el.min(last) {
                out.push('\n');
            }
        }
    }
    out
}

/// Extracts the wrapped logical line (or OSC 8 hyperlink span) around `(line, col)`.
pub fn extract_line_around<T>(term: &Term<T>, line: i32, col: u16) -> Option<LineAround> {
    let grid = term.grid();
    let cols = grid.columns();
    if cols == 0 || line < grid.topmost_line().0 || line > grid.bottommost_line().0 {
        return None;
    }
    let pt = GridPoint::new(Line(line), Column((col as usize).min(cols - 1)));
    if let Some(link) = grid[pt].hyperlink() {
        let uri = link.uri().to_string();
        let (mut s, mut e) = (pt, pt);
        while s.column.0 > 0 && grid[GridPoint::new(s.line, s.column - 1)].hyperlink().as_ref() == Some(&link) {
            s.column -= 1;
        }
        while e.column.0 + 1 < cols && grid[GridPoint::new(e.line, e.column + 1)].hyperlink().as_ref() == Some(&link) {
            e.column += 1;
        }
        return Some(LineAround {
            osc8: Some((s.line.0, s.column.0 as u16, e.line.0, e.column.0 as u16, uri)),
            text: String::new(),
            coords: Vec::new(),
        });
    }
    let mut first = pt.line;
    while first > grid.topmost_line() && first.0 > pt.line.0 - 4 {
        if !grid[GridPoint::new(first - 1, Column(cols - 1))].flags.contains(Flags::WRAPLINE) {
            break;
        }
        first -= 1;
    }
    let mut text = String::with_capacity(cols * 2);
    let mut coords = Vec::with_capacity(cols * 2);
    let mut cur = first;
    loop {
        for c in 0..cols {
            let cell = &grid[GridPoint::new(cur, Column(c))];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            text.push(if cell.c == '\0' { ' ' } else { cell.c });
            coords.push((cur.0, c as u16));
        }
        let wraps = grid[GridPoint::new(cur, Column(cols - 1))].flags.contains(Flags::WRAPLINE);
        if !wraps || cur >= grid.bottommost_line() || cur.0 > pt.line.0 + 4 {
            break;
        }
        cur += 1;
    }
    Some(LineAround { osc8: None, text, coords })
}

fn escape_regex(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}
