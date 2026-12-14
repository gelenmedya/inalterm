//! Plain geometry for the tab bar and the drop zones, kept apart from GPUI so it can be tested.

use crate::tree::Rect;
use crate::{BAR_PAD, BTN, MENU_BTN, SplitDirection, TAB_GAP};

pub(crate) const TAB_MIN: f32 = 76.0;
pub(crate) const TAB_MAX: f32 = 210.0;

/// What a strip at most `max_w` wide leaves for the tabs themselves: its buttons ("+", the menu's arrow and, with
/// several panes, maximize) always stay in sight. Never less than one narrow tab.
pub(crate) fn strip_room(max_w: f32, zoom_btn: bool) -> f32 {
    let buttons = BTN + MENU_BTN + if zoom_btn { BTN } else { 0.0 };
    (max_w - BAR_PAD - TAB_GAP - buttons).max(TAB_MIN)
}

/// Fits tab widths into `avail` pixels with `gap` between tabs: the widest give way first, so short titles keep their
/// size, and none goes below `TAB_MIN` (the bar then scrolls).
pub(crate) fn fit(widths: &[f32], avail: f32, gap: f32) -> Vec<f32> {
    let n = widths.len();
    if n == 0 {
        return Vec::new();
    }
    let budget = avail - gap * (n - 1) as f32;
    if widths.iter().sum::<f32>() <= budget {
        return widths.to_vec();
    }
    let mut sorted = widths.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let mut remaining = budget;
    let mut cap = 0.0;
    for (k, w) in sorted.iter().enumerate() {
        let fair = remaining / (n - k) as f32;
        if *w <= fair {
            remaining -= w;
            cap = *w;
        } else {
            cap = fair;
            break;
        }
    }
    widths.iter().map(|w| w.min(cap).max(TAB_MIN)).collect()
}

/// The x of each tab when laid one after another with `gap` between them.
#[cfg(test)]
pub(crate) fn positions(widths: &[f32], gap: f32) -> Vec<f32> {
    let mut x = 0.0;
    widths
        .iter()
        .map(|w| {
            let at = x;
            x += w + gap;
            at
        })
        .collect()
}

/// Where a dragged tab goes when the pointer is at `x`: the number of other tabs whose centre is left of it. `skip` is
/// the dragged tab's own index (or `usize::MAX` when it comes from another pane).
pub(crate) fn insert_index(xs: &[f32], ws: &[f32], skip: usize, x: f32) -> usize {
    xs.iter().zip(ws).enumerate().filter(|(i, (tx, tw))| *i != skip && **tx + **tw / 2.0 < x).count()
}

/// Where a tab dropped on a pane goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// Into the pane, as a new tab.
    Center,
    /// A new pane on that side.
    Edge(SplitDirection),
}

/// The drop zone under (`x`, `y`) in a pane's content `rect`: an edge when near one, else the middle.
pub(crate) fn zone(rect: Rect, x: f32, y: f32) -> Zone {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return Zone::Center;
    }
    let u = ((x - rect.x) / rect.w).clamp(0.0, 1.0);
    let v = ((y - rect.y) / rect.h).clamp(0.0, 1.0);
    let edges = [
        (u, SplitDirection::Left),
        (1.0 - u, SplitDirection::Right),
        (v, SplitDirection::Up),
        (1.0 - v, SplitDirection::Down),
    ];
    let (d, dir) = edges.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
    if d < 0.25 { Zone::Edge(dir) } else { Zone::Center }
}

/// The highlight for a drop zone: the half a new pane would take, or the whole pane a little inset.
pub(crate) fn zone_rect(rect: Rect, zone: Zone) -> Rect {
    let r = rect.inset(6.0);
    match zone {
        Zone::Center => r,
        Zone::Edge(SplitDirection::Left) => Rect::new(r.x, r.y, r.w / 2.0, r.h),
        Zone::Edge(SplitDirection::Right) => Rect::new(r.x + r.w / 2.0, r.y, r.w / 2.0, r.h),
        Zone::Edge(SplitDirection::Up) => Rect::new(r.x, r.y, r.w, r.h / 2.0),
        Zone::Edge(SplitDirection::Down) => Rect::new(r.x, r.y + r.h / 2.0, r.w, r.h / 2.0),
    }
}

#[cfg(test)]
mod tests {
    use super::{TAB_MIN, Zone, fit, insert_index, positions, strip_room, zone, zone_rect};
    use crate::SplitDirection;
    use crate::tree::Rect;

    #[test]
    fn fit_leaves_room_alone() {
        assert_eq!(fit(&[100.0, 120.0], 1000.0, 2.0), vec![100.0, 120.0]);
    }

    #[test]
    fn fit_trims_the_widest_first() {
        let w = fit(&[100.0, 200.0, 200.0], 402.0, 1.0);
        assert_eq!(w[0], 100.0);
        assert!((w[1] - 150.0).abs() < 0.01 && (w[2] - 150.0).abs() < 0.01, "{w:?}");
        let tiny = fit(&[150.0; 10], 300.0, 0.0);
        assert!(tiny.iter().all(|w| *w == TAB_MIN));
    }

    #[test]
    fn strip_keeps_its_buttons_in_sight() {
        // pad 6, gap 2, "+" 24, arrow 18; maximize 24 more
        assert_eq!(strip_room(500.0, false), 450.0);
        assert_eq!(strip_room(500.0, true), 426.0);
        assert_eq!(strip_room(40.0, true), TAB_MIN);
    }

    #[test]
    fn insertion_follows_centres() {
        let ws = [100.0, 100.0, 100.0];
        let xs = positions(&ws, 0.0);
        assert_eq!(xs, vec![0.0, 100.0, 200.0]);
        assert_eq!(insert_index(&xs, &ws, usize::MAX, 10.0), 0);
        assert_eq!(insert_index(&xs, &ws, usize::MAX, 160.0), 2);
        // dragging tab 0 right past tab 1's centre
        assert_eq!(insert_index(&xs, &ws, 0, 140.0), 0);
        assert_eq!(insert_index(&xs, &ws, 0, 160.0), 1);
        assert_eq!(insert_index(&xs, &ws, 0, 290.0), 2);
    }

    #[test]
    fn zones() {
        let r = Rect::new(0.0, 0.0, 400.0, 400.0);
        assert_eq!(zone(r, 200.0, 200.0), Zone::Center);
        assert_eq!(zone(r, 10.0, 200.0), Zone::Edge(SplitDirection::Left));
        assert_eq!(zone(r, 390.0, 200.0), Zone::Edge(SplitDirection::Right));
        assert_eq!(zone(r, 200.0, 5.0), Zone::Edge(SplitDirection::Up));
        assert_eq!(zone(r, 200.0, 399.0), Zone::Edge(SplitDirection::Down));
        let half = zone_rect(r, Zone::Edge(SplitDirection::Right));
        assert_eq!(half, Rect::new(200.0, 6.0, 194.0, 388.0));
    }
}
