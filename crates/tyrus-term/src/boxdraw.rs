//! Box-drawing (U+2500..U+257F), block elements (U+2580..U+259F) and the Powerline separators drawn as shapes on the
//! cell grid instead of font glyphs: they then meet their neighbours exactly at any font, size and line height.

/// One arm of a box-drawing character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    None,
    Light,
    Heavy,
    Double,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    /// ╭: arms down and right
    DownRight,
    /// ╮
    DownLeft,
    /// ╯
    UpLeft,
    /// ╰
    UpRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Powerline {
    /// U+E0B0: a solid triangle pointing right
    RightSolid,
    /// U+E0B1: a thin chevron pointing right
    RightThin,
    /// U+E0B2
    LeftSolid,
    /// U+E0B3
    LeftThin,
    /// U+E0B4: a solid half circle on the left
    RightRound,
    /// U+E0B6
    LeftRound,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// Up, right, down, left.
    Lines([Weight; 4]),
    Arc(Corner),
    /// Filled parts of the cell, as (x0, y0, x1, y1) fractions.
    Blocks(&'static [(f32, f32, f32, f32)]),
    /// The whole cell at this opacity (░▒▓).
    Shade(f32),
    Powerline(Powerline),
}

/// Arms of U+2500..U+257F as "URDL" with `.` none, `l` light, `h` heavy, `d` double; empty for the ones left to the
/// font (dashes and diagonals). The rounded corners are handled apart.
const LINES: [&str; 128] = [
    ".l.l", ".h.h", "l.l.", "h.h.", "", "", "", "", "", "", "", "", ".ll.", ".hl.", ".lh.", ".hh.", // 2500
    "..ll", "..lh", "..hl", "..hh", "ll..", "lh..", "hl..", "hh..", "l..l", "l..h", "h..l", "h..h", "lll.", "lhl.",
    "hll.", "llh.", // 2510
    "hlh.", "hhl.", "lhh.", "hhh.", "l.ll", "l.lh", "h.ll", "l.hl", "h.hl", "h.lh", "l.hh", "h.hh", ".lll", ".llh",
    ".hll", ".hlh", // 2520
    ".lhl", ".lhh", ".hhl", ".hhh", "ll.l", "ll.h", "lh.l", "lh.h", "hl.l", "hl.h", "hh.l", "hh.h", "llll", "lllh",
    "lhll", "lhlh", // 2530
    "hlll", "llhl", "hlhl", "hllh", "hhll", "llhh", "lhhl", "hhlh", "lhhh", "hlhh", "hhhl", "hhhh", "", "", "", "", // 2540
    ".d.d", "d.d.", ".dl.", ".ld.", ".dd.", "..ld", "..dl", "..dd", "ld..", "dl..", "dd..", "l..d", "d..l", "d..d",
    "ldl.", "dld.", // 2550
    "ddd.", "l.ld", "d.dl", "d.dd", ".dld", ".ldl", ".ddd", "ld.d", "dl.l", "dd.d", "ldld", "dldl", "dddd", "", "", "", // 2560
    "", "", "", "", "...l", "l...", ".l..", "..l.", "...h", "h...", ".h..", "..h.", ".h.l", "l.h.", ".l.h", "h.l.", // 2570
];

const Q_UL: (f32, f32, f32, f32) = (0.0, 0.0, 0.5, 0.5);
const Q_UR: (f32, f32, f32, f32) = (0.5, 0.0, 1.0, 0.5);
const Q_LL: (f32, f32, f32, f32) = (0.0, 0.5, 0.5, 1.0);
const Q_LR: (f32, f32, f32, f32) = (0.5, 0.5, 1.0, 1.0);

const fn lower(f: f32) -> [(f32, f32, f32, f32); 1] {
    [(0.0, 1.0 - f, 1.0, 1.0)]
}
const fn left(f: f32) -> [(f32, f32, f32, f32); 1] {
    [(0.0, 0.0, f, 1.0)]
}

static BLOCKS: [&[(f32, f32, f32, f32)]; 32] = [
    &[(0.0, 0.0, 1.0, 0.5)], // ▀
    &lower(0.125),
    &lower(0.25),
    &lower(0.375),
    &lower(0.5),
    &lower(0.625),
    &lower(0.75),
    &lower(0.875),
    &[(0.0, 0.0, 1.0, 1.0)], // █
    &left(0.875),
    &left(0.75),
    &left(0.625),
    &left(0.5),
    &left(0.375),
    &left(0.25),
    &left(0.125),
    &[(0.5, 0.0, 1.0, 1.0)], // ▐
    &[],                     // ░ (shade)
    &[],                     // ▒
    &[],                     // ▓
    &[(0.0, 0.0, 1.0, 0.125)], // ▔
    &[(0.875, 0.0, 1.0, 1.0)], // ▕
    &[Q_LL],
    &[Q_LR],
    &[Q_UL],
    &[Q_UL, Q_LL, Q_LR],
    &[Q_UL, Q_LR],
    &[Q_UL, Q_UR, Q_LL],
    &[Q_UL, Q_UR, Q_LR],
    &[Q_UR],
    &[Q_UR, Q_LL],
    &[Q_UR, Q_LL, Q_LR],
];

fn weight(c: u8) -> Weight {
    match c {
        b'l' => Weight::Light,
        b'h' => Weight::Heavy,
        b'd' => Weight::Double,
        _ => Weight::None,
    }
}

/// How `c` is drawn, if it is drawn as a shape.
pub fn shape_of(c: char) -> Option<Shape> {
    let u = c as u32;
    match u {
        0x256D => Some(Shape::Arc(Corner::DownRight)),
        0x256E => Some(Shape::Arc(Corner::DownLeft)),
        0x256F => Some(Shape::Arc(Corner::UpLeft)),
        0x2570 => Some(Shape::Arc(Corner::UpRight)),
        0x2500..=0x257F => {
            let arms = LINES[(u - 0x2500) as usize].as_bytes();
            (arms.len() == 4).then(|| Shape::Lines([weight(arms[0]), weight(arms[1]), weight(arms[2]), weight(arms[3])]))
        }
        0x2591 => Some(Shape::Shade(0.25)),
        0x2592 => Some(Shape::Shade(0.5)),
        0x2593 => Some(Shape::Shade(0.75)),
        0x2580..=0x259F => Some(Shape::Blocks(BLOCKS[(u - 0x2580) as usize])),
        0xE0B0 => Some(Shape::Powerline(Powerline::RightSolid)),
        0xE0B1 => Some(Shape::Powerline(Powerline::RightThin)),
        0xE0B2 => Some(Shape::Powerline(Powerline::LeftSolid)),
        0xE0B3 => Some(Shape::Powerline(Powerline::LeftThin)),
        0xE0B4 => Some(Shape::Powerline(Powerline::RightRound)),
        0xE0B6 => Some(Shape::Powerline(Powerline::LeftRound)),
        _ => None,
    }
}

/// A rectangle in pixels, (x0, y0, x1, y1).
pub type Rect = (f32, f32, f32, f32);

/// The rectangles of a `Lines` shape in the cell (`x`, `y`, `w`, `h`). `light` is a light stroke's thickness in pixels
/// (already a whole number of device pixels); `snap` rounds a coordinate to the device pixel grid so neighbouring cells
/// share their edges.
#[allow(clippy::too_many_arguments)]
pub fn line_rects(arms: [Weight; 4], x: f32, y: f32, w: f32, h: f32, light: f32, snap: impl Fn(f32) -> f32, out: &mut Vec<Rect>) {
    let [up, right, down, left] = arms;
    let heavy = light * 2.0;
    let thick = |wt: Weight| if wt == Weight::Heavy { heavy } else { light };
    // a double line is two light strokes with one stroke's width between them; `o` is each one's offset from the centre
    let o = light;
    let any_double = arms.contains(&Weight::Double);
    let (x1, y1) = (x + w, y + h);
    // the stroke centres, snapped so a 1px line is crisp
    let mx = snap(x + w / 2.0 - light / 2.0) + light / 2.0;
    let my = snap(y + h / 2.0 - light / 2.0) + light / 2.0;
    let vt = if up == Weight::Heavy || down == Weight::Heavy { heavy } else { light };
    let ht = if left == Weight::Heavy || right == Weight::Heavy { heavy } else { light };
    // how far single strokes reach past the centre so the joint is filled
    let reach_h = if any_double { o + light / 2.0 } else { vt / 2.0 };
    let reach_v = if any_double { o + light / 2.0 } else { ht / 2.0 };
    let single = |w: Weight| matches!(w, Weight::Light | Weight::Heavy);
    // how far one stroke of a double arm goes past the centre: to the inner corner when the arm across is double too,
    // to a single line across, or through to the far side
    let ext = |perpendicular: Weight, opposite: Weight| match perpendicular {
        Weight::Double => light / 2.0 - o,
        Weight::Light | Weight::Heavy => light / 2.0,
        Weight::None if single(opposite) => light / 2.0,
        Weight::None => o + light / 2.0,
    };

    let hline = |x0: f32, x1: f32, cy: f32, t: f32, out: &mut Vec<Rect>| {
        let y0 = snap(cy - t / 2.0);
        out.push((snap(x0), y0, snap(x1), y0 + t));
    };
    for (arm, is_right) in [(left, false), (right, true)] {
        match arm {
            Weight::None => {}
            Weight::Light | Weight::Heavy => {
                let t = thick(arm);
                if is_right { hline(mx - reach_h, x1, my, t, out) } else { hline(x, mx + reach_h, my, t, out) }
            }
            Weight::Double => {
                for (cy, perp, opp) in [(my - o, up, down), (my + o, down, up)] {
                    let e = ext(perp, opp);
                    if is_right { hline(mx - e, x1, cy, light, out) } else { hline(x, mx + e, cy, light, out) }
                }
            }
        }
    }
    let vline = |y0: f32, y1: f32, cx: f32, t: f32, out: &mut Vec<Rect>| {
        let x0 = snap(cx - t / 2.0);
        out.push((x0, snap(y0), x0 + t, snap(y1)));
    };
    for (arm, is_down) in [(up, false), (down, true)] {
        match arm {
            Weight::None => {}
            Weight::Light | Weight::Heavy => {
                let t = thick(arm);
                if is_down { vline(my - reach_v, y1, mx, t, out) } else { vline(y, my + reach_v, mx, t, out) }
            }
            Weight::Double => {
                for (cx, perp, opp) in [(mx - o, left, right), (mx + o, right, left)] {
                    let e = ext(perp, opp);
                    if is_down { vline(my - e, y1, cx, light, out) } else { vline(y, my + e, cx, light, out) }
                }
            }
        }
    }
}

/// Merges rectangles that continue each other on the same row (a long `────` becomes one rectangle).
pub fn merge_rows(rects: &mut Vec<(Rect, u32)>) {
    if rects.len() < 2 {
        return;
    }
    let mut out: Vec<(Rect, u32)> = Vec::with_capacity(rects.len());
    for &(r, key) in rects.iter() {
        if let Some((last, lk)) = out.last_mut()
            && *lk == key
            && last.1 == r.1
            && last.3 == r.3
            && (last.2 - r.0).abs() < 0.01
        {
            last.2 = r.2;
            continue;
        }
        out.push((r, key));
    }
    *rects = out;
}

#[cfg(test)]
mod tests {
    use super::{Shape, Weight, line_rects, merge_rows, shape_of};

    #[test]
    fn the_table_matches_the_characters() {
        assert_eq!(shape_of('─'), Some(Shape::Lines([Weight::None, Weight::Light, Weight::None, Weight::Light])));
        assert_eq!(shape_of('┃'), Some(Shape::Lines([Weight::Heavy, Weight::None, Weight::Heavy, Weight::None])));
        assert_eq!(shape_of('┌'), Some(Shape::Lines([Weight::None, Weight::Light, Weight::Light, Weight::None])));
        assert_eq!(shape_of('┘'), Some(Shape::Lines([Weight::Light, Weight::None, Weight::None, Weight::Light])));
        assert_eq!(shape_of('┼'), Some(Shape::Lines([Weight::Light; 4])));
        assert_eq!(shape_of('╋'), Some(Shape::Lines([Weight::Heavy; 4])));
        assert_eq!(shape_of('╔'), Some(Shape::Lines([Weight::None, Weight::Double, Weight::Double, Weight::None])));
        assert_eq!(shape_of('╬'), Some(Shape::Lines([Weight::Double; 4])));
        assert_eq!(shape_of('╿'), Some(Shape::Lines([Weight::Heavy, Weight::None, Weight::Light, Weight::None])));
        assert!(matches!(shape_of('╭'), Some(Shape::Arc(_))));
        assert!(matches!(shape_of('█'), Some(Shape::Blocks(b)) if b == [(0.0, 0.0, 1.0, 1.0)]));
        assert!(matches!(shape_of('▒'), Some(Shape::Shade(_))));
        // dashes and diagonals stay glyphs
        assert_eq!(shape_of('┄'), None);
        assert_eq!(shape_of('╱'), None);
        assert_eq!(shape_of('a'), None);
    }

    #[test]
    fn a_horizontal_line_spans_the_cell_and_neighbours_merge() {
        let mut rects = Vec::new();
        let arms = [Weight::None, Weight::Light, Weight::None, Weight::Light];
        let snap = |v: f32| v.round();
        line_rects(arms, 0.0, 0.0, 8.0, 16.0, 1.0, snap, &mut rects);
        assert!(rects.iter().any(|r| r.0 <= 0.0) && rects.iter().any(|r| r.2 >= 8.0));
        let mut keyed: Vec<_> = Vec::new();
        for col in 0..3 {
            let mut one = Vec::new();
            line_rects(arms, col as f32 * 8.0, 0.0, 8.0, 16.0, 1.0, snap, &mut one);
            // the two arms of one cell overlap at the centre; keep the cell's span
            let (x0, y0, _, y1) = one[0];
            let x1 = one.iter().map(|r| r.2).fold(f32::MIN, f32::max);
            keyed.push(((x0, y0, x1, y1), 7));
        }
        merge_rows(&mut keyed);
        assert_eq!(keyed.len(), 1);
        assert_eq!(keyed[0].0.2, 24.0);
    }

    #[test]
    fn a_vertical_line_spans_the_line_height() {
        let mut rects = Vec::new();
        line_rects([Weight::Light, Weight::None, Weight::Light, Weight::None], 0.0, 10.0, 8.0, 17.0, 1.0, |v| v.round(), &mut rects);
        let top = rects.iter().map(|r| r.1).fold(f32::MAX, f32::min);
        let bottom = rects.iter().map(|r| r.3).fold(f32::MIN, f32::max);
        assert_eq!((top, bottom), (10.0, 27.0));
    }
}
