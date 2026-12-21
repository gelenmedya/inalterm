//! The grid as a few draw calls: on each line, neighbouring cells of one style become one text run (shaped once), the
//! backgrounds of neighbouring cells become one rectangle, and box-drawing cells are set apart to be drawn as shapes.
//! Nothing here knows about GPUI's text system; the element shapes the runs.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
use gpui_kit::Hsla;
use tyrus_ui::TerminalColors;

use crate::{boxdraw, colors};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Underline {
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

/// How a run's text looks. Two cells join one run only when this is equal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellStyle {
    pub fg: Hsla,
    pub bold: bool,
    pub italic: bool,
    pub underline: Underline,
    pub underline_color: Option<Hsla>,
    pub strike: bool,
}

/// Text on one row, starting at a cell.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    /// Row in the view (0 is the top row drawn).
    pub row: u16,
    pub col: u16,
    /// Cells covered (a wide character covers two).
    pub cells: u16,
    pub text: String,
    pub style: CellStyle,
}

/// A background over `cells` cells.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bg {
    pub row: u16,
    pub col: u16,
    pub cells: u16,
    pub color: Hsla,
}

/// A cell drawn as a shape (box drawing, blocks, Powerline).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeCell {
    pub row: u16,
    pub col: u16,
    pub shape: boxdraw::Shape,
    pub color: Hsla,
}

#[derive(Clone, Debug, Default)]
pub struct GridLayout {
    pub runs: Vec<Run>,
    pub bgs: Vec<Bg>,
    pub shapes: Vec<ShapeCell>,
}

impl GridLayout {
    pub fn clear(&mut self) {
        self.runs.clear();
        self.bgs.clear();
        self.shapes.clear();
    }
}

/// A cell's text style and background (`None`: the default background), inverse and hidden applied.
pub fn cell_style(cell: &Cell, overrides: &Colors, theme: &TerminalColors) -> (CellStyle, Option<Hsla>) {
    let flags = cell.flags;
    let mut fg = colors::foreground(cell.fg, flags, overrides, theme);
    let mut bg = colors::background(cell.bg, overrides, theme);
    if flags.contains(Flags::INVERSE) {
        let new_fg = bg.unwrap_or(theme.background);
        bg = Some(fg);
        fg = new_fg;
    }
    let underline = if flags.contains(Flags::DOUBLE_UNDERLINE) {
        Underline::Double
    } else if flags.contains(Flags::UNDERCURL) {
        Underline::Curly
    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
        Underline::Dotted
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        Underline::Dashed
    } else if flags.contains(Flags::UNDERLINE) {
        Underline::Single
    } else {
        Underline::None
    };
    let underline_color = if underline == Underline::None {
        None
    } else {
        cell.underline_color().map(|c| colors::foreground(c, Flags::empty(), overrides, theme))
    };
    let style = CellStyle {
        fg,
        bold: flags.contains(Flags::BOLD),
        italic: flags.contains(Flags::ITALIC),
        underline,
        underline_color,
        strike: flags.contains(Flags::STRIKEOUT),
    };
    (style, bg)
}

/// Same as [`cell_style`] for a compact viewport cell received from `tyrus-daemon`.
pub fn compact_cell_style(cell: &tyrus_proto::CompactCell, overrides: &Colors, theme: &TerminalColors) -> (CellStyle, Option<Hsla>) {
    let flags = Flags::from_bits_truncate(cell.flags);
    let fg_c = crate::remote::to_ansi_color(cell.fg);
    let bg_c = crate::remote::to_ansi_color(cell.bg);
    let mut fg = colors::foreground(fg_c, flags, overrides, theme);
    let mut bg = colors::background(bg_c, overrides, theme);
    if flags.contains(Flags::INVERSE) {
        let new_fg = bg.unwrap_or(theme.background);
        bg = Some(fg);
        fg = new_fg;
    }
    let underline = if flags.contains(Flags::DOUBLE_UNDERLINE) {
        Underline::Double
    } else if flags.contains(Flags::UNDERCURL) {
        Underline::Curly
    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
        Underline::Dotted
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        Underline::Dashed
    } else if flags.contains(Flags::UNDERLINE) {
        Underline::Single
    } else {
        Underline::None
    };
    let underline_color = if underline == Underline::None {
        None
    } else {
        cell.underline_color
            .map(|c| colors::foreground(crate::remote::to_ansi_color(c), Flags::empty(), overrides, theme))
    };
    let style = CellStyle {
        fg,
        bold: flags.contains(Flags::BOLD),
        italic: flags.contains(Flags::ITALIC),
        underline,
        underline_color,
        strike: flags.contains(Flags::STRIKEOUT),
    };
    (style, bg)
}

/// Lays out a remote viewport cache (`RemoteGrid`) into the exact same [`GridLayout`] used for local terminals.
pub fn build_from_remote(grid: &crate::remote::RemoteGrid, rows: usize, theme: &TerminalColors, out: &mut GridLayout) {
    out.clear();
    let cols = grid.cols;
    let overrides = &grid.overrides;
    let blank = tyrus_proto::CompactCell::blank();
    for (r, line) in grid.lines.iter().enumerate().take(rows) {
        let r = r as u16;
        let mut run: Option<Run> = None;
        let mut pending_blanks: u16 = 0;
        let mut bg_run: Option<Bg> = None;

        for c in 0..cols {
            let cell = line.get(c).unwrap_or(&blank);
            let col = c as u16;
            let flags = Flags::from_bits_truncate(cell.flags);
            let (style, bg) = compact_cell_style(cell, overrides, theme);

            match (bg, bg_run.as_mut()) {
                (Some(color), Some(b)) if b.color == color && b.col + b.cells == col => b.cells += 1,
                (Some(color), _) => {
                    if let Some(b) = bg_run.take() {
                        out.bgs.push(b);
                    }
                    bg_run = Some(Bg { row: r, col, cells: 1, color });
                }
                (None, _) => {
                    if let Some(b) = bg_run.take() {
                        out.bgs.push(b);
                    }
                }
            }

            if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let ch = if cell.c == '\t' { ' ' } else { cell.c };
            let hidden = flags.contains(Flags::HIDDEN);
            let decorated = style.underline != Underline::None || style.strike;
            if (ch == ' ' || ch == '\0' || hidden) && !decorated {
                if run.is_some() {
                    pending_blanks += 1;
                }
                continue;
            }

            if let Some(shape) = boxdraw::shape_of(ch) {
                flush(&mut run, &mut pending_blanks, out);
                out.shapes.push(ShapeCell { row: r, col, shape, color: style.fg });
                continue;
            }

            let ch = if hidden || ch == '\0' { ' ' } else { ch };
            let wide = flags.contains(Flags::WIDE_CHAR);
            let joins = !wide
                && run.as_ref().is_some_and(|run| {
                    run.style == style && run.cells < u16::MAX / 2 && run.col + run.cells + pending_blanks == col
                });
            if joins {
                let run = run.as_mut().unwrap();
                for _ in 0..pending_blanks {
                    run.text.push(' ');
                }
                run.cells += pending_blanks + 1;
                pending_blanks = 0;
                run.text.push(ch);
            } else {
                flush(&mut run, &mut pending_blanks, out);
                let mut text = String::with_capacity(if wide { 8 } else { 32 });
                text.push(ch);
                run = Some(Run { row: r, col, cells: if wide { 2 } else { 1 }, text, style });
            }
            if !cell.zerowidth.is_empty() {
                run.as_mut().unwrap().text.push_str(&cell.zerowidth);
            }
            if wide {
                flush(&mut run, &mut pending_blanks, out);
            }
        }
        flush(&mut run, &mut pending_blanks, out);
        if let Some(b) = bg_run.take() {
            out.bgs.push(b);
        }
    }
}

/// Lays out `rows` lines starting at grid line `top` (negative lines are the scrollback) into `out`.
pub fn build<T>(term: &Term<T>, top: i32, rows: usize, theme: &TerminalColors, out: &mut GridLayout) {
    out.clear();
    let grid = term.grid();
    let overrides = term.colors();
    let cols = grid.columns();
    let (first, last) = (grid.topmost_line().0, grid.bottommost_line().0);
    for r in 0..rows {
        let line = top + r as i32;
        if line < first || line > last {
            continue;
        }
        let row = &grid[Line(line)];
        let r = r as u16;
        // the run being built, and blanks seen after it that join it if the next character can
        let mut run: Option<Run> = None;
        let mut pending_blanks: u16 = 0;
        let mut bg_run: Option<Bg> = None;

        for c in 0..cols {
            let cell = &row[Column(c)];
            let col = c as u16;
            let (style, bg) = cell_style(cell, overrides, theme);

            // backgrounds, spacers included
            match (bg, bg_run.as_mut()) {
                (Some(color), Some(b)) if b.color == color && b.col + b.cells == col => b.cells += 1,
                (Some(color), _) => {
                    if let Some(b) = bg_run.take() {
                        out.bgs.push(b);
                    }
                    bg_run = Some(Bg { row: r, col, cells: 1, color });
                }
                (None, _) => {
                    if let Some(b) = bg_run.take() {
                        out.bgs.push(b);
                    }
                }
            }

            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let ch = if cell.c == '\t' { ' ' } else { cell.c };
            let hidden = cell.flags.contains(Flags::HIDDEN);
            let decorated = style.underline != Underline::None || style.strike;
            if (ch == ' ' || ch == '\0' || hidden) && !decorated {
                if run.is_some() {
                    pending_blanks += 1;
                }
                continue;
            }

            if let Some(shape) = boxdraw::shape_of(ch) {
                flush(&mut run, &mut pending_blanks, out);
                out.shapes.push(ShapeCell { row: r, col, shape, color: style.fg });
                continue;
            }

            let ch = if hidden || ch == '\0' { ' ' } else { ch };
            let wide = cell.flags.contains(Flags::WIDE_CHAR);
            let joins = !wide
                && run.as_ref().is_some_and(|run| {
                    run.style == style && run.cells < u16::MAX / 2 && run.col + run.cells + pending_blanks == col
                });
            if joins {
                let run = run.as_mut().unwrap();
                for _ in 0..pending_blanks {
                    run.text.push(' ');
                }
                run.cells += pending_blanks + 1;
                pending_blanks = 0;
                run.text.push(ch);
            } else {
                flush(&mut run, &mut pending_blanks, out);
                let mut text = String::with_capacity(if wide { 8 } else { 32 });
                text.push(ch);
                run = Some(Run { row: r, col, cells: if wide { 2 } else { 1 }, text, style });
            }
            if let Some(extra) = cell.zerowidth() {
                run.as_mut().unwrap().text.extend(extra.iter());
            }
            if wide {
                // a wide character is a run of its own: the cells after it are laid out on the grid, not by its advance
                flush(&mut run, &mut pending_blanks, out);
            }
        }
        flush(&mut run, &mut pending_blanks, out);
        if let Some(b) = bg_run.take() {
            out.bgs.push(b);
        }
    }
}

fn flush(run: &mut Option<Run>, pending_blanks: &mut u16, out: &mut GridLayout) {
    *pending_blanks = 0;
    if let Some(run) = run.take() {
        out.runs.push(run);
    }
}

#[cfg(test)]
mod tests {
    use super::{GridLayout, Underline, build};
    use alacritty_terminal::Term;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;
    use tyrus_ui::TerminalColors;
    use tyrus_ui::look::Palette;

    fn term(cols: usize, rows: usize, bytes: &[u8]) -> Term<VoidListener> {
        let mut t = Term::new(Config::default(), &TermSize::new(cols, rows), VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, bytes);
        t
    }

    fn lay(t: &Term<VoidListener>, rows: usize) -> (GridLayout, TerminalColors) {
        let theme = TerminalColors::for_palette(&Palette::dark(None));
        let mut out = GridLayout::default();
        build(t, 0, rows, &theme, &mut out);
        (out, theme)
    }

    #[test]
    fn one_style_on_a_line_is_one_run_with_its_spaces() {
        let t = term(40, 3, b"hello  world\r\nsecond");
        let (l, _) = lay(&t, 3);
        let texts: Vec<_> = l.runs.iter().map(|r| (r.row, r.col, r.cells, r.text.as_str())).collect();
        assert_eq!(texts, vec![(0, 0, 12, "hello  world"), (1, 0, 6, "second")]);
        assert!(l.bgs.is_empty());
    }

    #[test]
    fn a_style_change_splits_the_run_and_backgrounds_merge() {
        let t = term(40, 2, b"ab\x1b[31mcd\x1b[0m \x1b[44m   \x1b[1;4mx");
        let (l, theme) = lay(&t, 1);
        let texts: Vec<_> = l.runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, vec!["ab", "cd", "x"]);
        assert_eq!(l.runs[1].style.fg, theme.ansi[1]);
        assert_eq!(l.runs[2].style.underline, Underline::Single);
        assert!(l.runs[2].style.bold);
        // the blue background covers the three spaces and the x
        assert_eq!(l.bgs.len(), 1);
        assert_eq!((l.bgs[0].col, l.bgs[0].cells), (5, 4));
        assert_eq!(l.bgs[0].color, theme.ansi[4]);
    }

    #[test]
    fn wide_characters_are_runs_of_their_own() {
        let t = term(20, 1, "a漢字b".as_bytes());
        let (l, _) = lay(&t, 1);
        let runs: Vec<_> = l.runs.iter().map(|r| (r.col, r.cells, r.text.as_str())).collect();
        assert_eq!(runs, vec![(0, 1, "a"), (1, 2, "漢"), (3, 2, "字"), (5, 1, "b")]);
    }

    #[test]
    fn box_drawing_is_drawn_as_shapes() {
        let t = term(20, 1, "┌──┐ ok".as_bytes());
        let (l, _) = lay(&t, 1);
        assert_eq!(l.shapes.len(), 4);
        assert_eq!(l.runs.len(), 1);
        assert_eq!((l.runs[0].col, l.runs[0].text.as_str()), (5, "ok"));
    }

    #[test]
    fn inverse_swaps_colours() {
        let t = term(10, 1, b"\x1b[7mX");
        let (l, theme) = lay(&t, 1);
        assert_eq!(l.runs[0].style.fg, theme.background);
        assert_eq!(l.bgs[0].color, theme.foreground);
    }
}
