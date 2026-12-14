//! Escape sequences fed through the parser into a grid, then read back the way the view reads them: what the shell
//! and full-screen programs send must land where they expect.

use std::cell::RefCell;
use std::rc::Rc;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use tyrus_ui::TerminalColors;
use tyrus_ui::look::Palette;

use crate::colors::{rgb_to_hsla, xterm_256};
use crate::layout::{GridLayout, build};
use crate::osc::OscScanner;

#[derive(Clone, Default)]
struct Events(Rc<RefCell<Vec<Event>>>);

impl EventListener for Events {
    fn send_event(&self, event: Event) {
        self.0.borrow_mut().push(event);
    }
}

struct Vt {
    term: Term<Events>,
    parser: Processor,
    events: Events,
}

impl Vt {
    fn new(cols: usize, rows: usize) -> Self {
        let events = Events::default();
        let config = Config { scrolling_history: 1000, ..Config::default() };
        let term = Term::new(config, &TermSize::new(cols, rows), events.clone());
        Self { term, parser: Processor::new(), events }
    }

    fn feed(&mut self, bytes: &[u8]) -> &mut Self {
        self.parser.advance(&mut self.term, bytes);
        self
    }

    fn row(&self, line: i32) -> String {
        let grid = self.term.grid();
        let row = &grid[Line(line)];
        let s: String = (0..grid.columns())
            .map(|c| &row[Column(c)])
            .filter(|c| !c.flags.contains(Flags::WIDE_CHAR_SPACER))
            .map(|c| c.c)
            .collect();
        s.trim_end().to_string()
    }

    fn cursor(&self) -> (i32, usize) {
        let p = self.term.grid().cursor.point;
        (p.line.0, p.column.0)
    }

    fn titles(&self) -> Vec<String> {
        self.events
            .0
            .borrow()
            .iter()
            .filter_map(|e| if let Event::Title(t) = e { Some(t.clone()) } else { None })
            .collect()
    }

    fn replies(&self) -> String {
        self.events.0.borrow().iter().filter_map(|e| if let Event::PtyWrite(t) = e { Some(t.clone()) } else { None }).collect()
    }

    fn layout(&self) -> (GridLayout, TerminalColors) {
        let theme = TerminalColors::for_palette(&Palette::dark(None));
        let mut out = GridLayout::default();
        build(&self.term, 0, self.term.screen_lines(), &theme, &mut out);
        (out, theme)
    }
}

#[test]
fn sgr_colours_reach_the_runs() {
    let mut vt = Vt::new(40, 3);
    vt.feed(b"\x1b[31mred\x1b[0m \x1b[38;5;196mX\x1b[38;2;10;20;30mT\x1b[0m \x1b[1;32mB\x1b[0m");
    let (l, theme) = vt.layout();
    let runs: Vec<_> = l.runs.iter().map(|r| (r.text.as_str(), r.style.fg)).collect();
    assert_eq!(runs[0], ("red", theme.ansi[1]));
    assert_eq!(runs[1], ("X", rgb_to_hsla(xterm_256(196))));
    assert_eq!(runs[2].0, "T");
    let t = runs[2].1.to_rgb();
    assert!((t.r * 255.0 - 10.0).abs() < 1.0 && (t.g * 255.0 - 20.0).abs() < 1.0 && (t.b * 255.0 - 30.0).abs() < 1.0);
    // bold green is drawn bright green
    assert_eq!(runs[3], ("B", theme.ansi[10]));
    assert!(l.runs[3].style.bold);
}

#[test]
fn backgrounds_and_erase_with_colour() {
    let mut vt = Vt::new(10, 2);
    // erase in line with a background set paints the rest of the line (bce)
    vt.feed(b"\x1b[44m\x1b[K\x1b[0m");
    let (l, theme) = vt.layout();
    assert_eq!(l.bgs.len(), 1);
    assert_eq!((l.bgs[0].col, l.bgs[0].cells, l.bgs[0].color), (0, 10, theme.ansi[4]));
}

#[test]
fn cursor_moves() {
    let mut vt = Vt::new(20, 10);
    vt.feed(b"\x1b[5;10HX");
    assert_eq!(vt.term.grid()[Point::new(Line(4), Column(9))].c, 'X');
    assert_eq!(vt.cursor(), (4, 10));
    vt.feed(b"\x1b[2A\x1b[3D\x1b[1BY");
    assert_eq!(vt.term.grid()[Point::new(Line(3), Column(7))].c, 'Y');
    // save, move, restore
    vt.feed(b"\x1b7\x1b[1;1HZ\x1b8W");
    assert_eq!(vt.row(0), "Z");
    assert_eq!(vt.term.grid()[Point::new(Line(3), Column(8))].c, 'W');
    // carriage return and backspace
    vt.feed(b"\x1b[10;1Habc\rX\x08\x08");
    assert_eq!(vt.row(9), "Xbc");
    assert_eq!(vt.cursor(), (9, 0));
}

#[test]
fn the_alternate_screen_keeps_the_main_one() {
    let mut vt = Vt::new(20, 4);
    vt.feed(b"main line\r\n$ ");
    vt.feed(b"\x1b[?1049h\x1b[H\x1b[2Jfull screen");
    assert!(vt.term.mode().contains(TermMode::ALT_SCREEN));
    assert_eq!(vt.row(0), "full screen");
    assert_eq!(vt.row(1), "");
    vt.feed(b"\x1b[?1049l");
    assert!(!vt.term.mode().contains(TermMode::ALT_SCREEN));
    assert_eq!(vt.row(0), "main line");
    assert_eq!(vt.row(1), "$");
    assert_eq!(vt.cursor(), (1, 2));
}

#[test]
fn wide_characters_take_two_cells() {
    let mut vt = Vt::new(10, 2);
    vt.feed("a漢b".as_bytes());
    let g = vt.term.grid();
    assert!(g[Point::new(Line(0), Column(1))].flags.contains(Flags::WIDE_CHAR));
    assert!(g[Point::new(Line(0), Column(2))].flags.contains(Flags::WIDE_CHAR_SPACER));
    assert_eq!(g[Point::new(Line(0), Column(3))].c, 'b');
    assert_eq!(vt.cursor(), (0, 4));
    // a wide character that does not fit wraps to the next line whole
    let mut vt = Vt::new(4, 2);
    vt.feed("abc漢".as_bytes());
    assert_eq!(vt.row(0), "abc");
    assert_eq!(vt.term.grid()[Point::new(Line(1), Column(0))].c, '漢');
    // combining marks stay on their base character
    let mut vt = Vt::new(10, 1);
    vt.feed("e\u{301}x".as_bytes());
    let cell = &vt.term.grid()[Point::new(Line(0), Column(0))];
    assert_eq!(cell.c, 'e');
    assert_eq!(cell.zerowidth(), Some(&['\u{301}'][..]));
    let (l, _) = vt.layout();
    assert_eq!(l.runs[0].text, "e\u{301}x");
}

#[test]
fn turkish_text_is_one_run() {
    let mut vt = Vt::new(30, 1);
    vt.feed("İşte çğıöşü ĞÜŞ".as_bytes());
    let (l, _) = vt.layout();
    assert_eq!(l.runs.len(), 1);
    assert_eq!(l.runs[0].text, "İşte çğıöşü ĞÜŞ");
    assert_eq!(l.runs[0].cells, 15);
}

#[test]
fn titles_from_osc_0_and_2() {
    let mut vt = Vt::new(10, 1);
    vt.feed(b"\x1b]0;first\x07\x1b]2;second\x1b\\");
    assert_eq!(vt.titles(), vec!["first".to_string(), "second".to_string()]);
}

#[test]
fn folder_reports_are_found_across_chunks() {
    let mut scanner = OscScanner::new();
    let mut found = Vec::new();
    let osc9 = b"pre\x1b]9;9;\"C:\\Users\\x\"\x1b\\post";
    for b in osc9 {
        scanner.feed(std::slice::from_ref(b), |f| if let crate::osc::Found::Cwd(p) = f { found.push(p) });
    }
    scanner.feed(b"\x1b]7;file://host/C:/Temp/a%20b\x07", |f| if let crate::osc::Found::Cwd(p) = f { found.push(p) });
    // other OSCs are not folder reports
    scanner.feed(b"\x1b]0;title\x07\x1b]8;;https://x.io\x07", |f| if let crate::osc::Found::Cwd(p) = f { found.push(p) });
    #[cfg(windows)]
    assert_eq!(found, vec![std::path::PathBuf::from(r"C:\Users\x"), std::path::PathBuf::from(r"C:\Temp\a b")]);
    #[cfg(not(windows))]
    assert_eq!(found.len(), 2);
}

#[test]
fn bracketed_paste_is_asked_for_and_used() {
    let mut vt = Vt::new(10, 1);
    assert!(!vt.term.mode().contains(TermMode::BRACKETED_PASTE));
    vt.feed(b"\x1b[?2004h");
    let mode = *vt.term.mode();
    assert!(mode.contains(TermMode::BRACKETED_PASTE));
    assert_eq!(crate::keys::paste_bytes("a\r\nb\x1b[201~", mode), b"\x1b[200~a\rb[201~\x1b[201~".to_vec());
    vt.feed(b"\x1b[?2004l");
    assert_eq!(crate::keys::paste_bytes("a\nb", *vt.term.mode()), b"a\rb".to_vec());
}

#[test]
fn queries_are_answered() {
    let mut vt = Vt::new(10, 4);
    // device attributes and the cursor position
    vt.feed(b"\x1b[c\x1b[2;3H\x1b[6n");
    let replies = vt.replies();
    assert!(replies.starts_with("\x1b[?"), "{replies:?}");
    assert!(replies.ends_with("\x1b[2;3R"), "{replies:?}");
}

#[test]
fn modes_programs_set() {
    let mut vt = Vt::new(10, 4);
    vt.feed(b"\x1b[?1h\x1b[?1000h\x1b[?1006h\x1b[?25l\x1b[?1004h");
    let m = *vt.term.mode();
    assert!(m.contains(TermMode::APP_CURSOR));
    assert!(m.contains(TermMode::MOUSE_REPORT_CLICK));
    assert!(m.contains(TermMode::SGR_MOUSE));
    assert!(!m.contains(TermMode::SHOW_CURSOR));
    assert!(m.contains(TermMode::FOCUS_IN_OUT));
    vt.feed(b"\x1bc");
    assert!(vt.term.mode().contains(TermMode::SHOW_CURSOR));
    assert!(!vt.term.mode().contains(TermMode::APP_CURSOR));
}

#[test]
fn output_scrolls_into_history() {
    let mut vt = Vt::new(10, 5);
    for i in 0..50 {
        vt.feed(format!("line {i}\r\n").as_bytes());
    }
    assert_eq!(vt.term.grid().history_size(), 46);
    assert_eq!(vt.row(3), "line 49");
    assert_eq!(vt.row(-46), "line 0");
    // a scroll region keeps the lines outside it
    let mut vt = Vt::new(10, 5);
    vt.feed(b"top\x1b[2;4r\x1b[4;1Ha\r\nb\r\nc\x1b[r\x1b[5;1Hbottom");
    assert_eq!(vt.row(0), "top");
    assert_eq!(vt.row(4), "bottom");
    assert_eq!(vt.row(3), "c");
}

#[test]
fn layout_skips_rows_outside_the_grid() {
    // a frame laid out while scrolled to the top of a short history, with a row more than the screen
    let mut vt = Vt::new(10, 3);
    vt.feed(b"a\r\nb\r\nc\r\nd");
    let theme = TerminalColors::for_palette(&Palette::dark(None));
    let mut out = GridLayout::default();
    build(&vt.term, -1, 4, &theme, &mut out);
    let rows: Vec<_> = out.runs.iter().map(|r| (r.row, r.text.as_str())).collect();
    assert_eq!(rows, vec![(0, "a"), (1, "b"), (2, "c"), (3, "d")]);
    build(&vt.term, -5, 4, &theme, &mut out);
    assert!(out.runs.iter().all(|r| r.row < 4));
}
