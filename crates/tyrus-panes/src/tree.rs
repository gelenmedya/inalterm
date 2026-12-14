//! The split tree: layout and edits as plain code, no GPUI, so the tests need no window.
//!
//! A split lays its children side by side (`Axis::Horizontal`) or stacked (`Axis::Vertical`). Each child has a target
//! weight (the weights of a split's live children add up to 1) and an animated weight that follows it on a spring, so
//! a new pane grows out of the divider and a closed one collapses. A closed pane stays in the tree, marked `closing`,
//! until its weight reaches zero; `cleanup` then takes it out and collapses the splits left with one child.

use tyrus_ui::motion::{Motion, Spring, springs};
use serde::{Deserialize, Serialize};

use crate::SplitDirection;

/// The spring of split weights: a touch of overshoot, so a new pane arrives with some life.
pub(crate) const SPLIT_SPRING: Spring = springs::LIVELY;
/// Closing has no overshoot: a weight must not go below zero.
pub(crate) const CLOSE_SPRING: Spring = springs::SMOOTH;

/// A pane's id, unique within its `PaneGroup`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PaneId(pub(crate) u64);

impl PaneId {
    /// The raw number (for logs and keys; it means nothing across runs).
    pub fn as_u64(self) -> u64 {
        self.0
    }
}

/// How a split lays out its children.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    /// Side by side, left to right (the dividers are vertical lines).
    Horizontal,
    /// Stacked, top to bottom.
    Vertical,
}

impl SplitDirection {
    pub(crate) fn axis(self) -> Axis {
        if self.is_horizontal() { Axis::Horizontal } else { Axis::Vertical }
    }

    /// Whether the new pane goes before the old one (left or above).
    pub(crate) fn before(self) -> bool {
        matches!(self, SplitDirection::Left | SplitDirection::Up)
    }
}

/// A rectangle in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn inset(&self, d: f32) -> Rect {
        Rect::new(self.x + d, self.y + d, (self.w - 2.0 * d).max(0.0), (self.h - 2.0 * d).max(0.0))
    }
    pub fn lerp(a: Rect, b: Rect, t: f32) -> Rect {
        let l = |p: f32, q: f32| p + (q - p) * t;
        Rect::new(l(a.x, b.x), l(a.y, b.y), l(a.w, b.w), l(a.h, b.h))
    }
    /// Start and length along `axis`.
    fn along(&self, axis: Axis) -> (f32, f32) {
        match axis {
            Axis::Horizontal => (self.x, self.w),
            Axis::Vertical => (self.y, self.h),
        }
    }
    /// This rect with its span along `axis` replaced.
    fn with_along(&self, axis: Axis, start: f32, len: f32) -> Rect {
        match axis {
            Axis::Horizontal => Rect::new(start, self.y, len, self.h),
            Axis::Vertical => Rect::new(self.x, start, self.w, len),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Child {
    pub node: Node,
    /// Target weight; 0 for a closing child.
    pub weight: f32,
    pub anim: Motion,
    pub closing: bool,
}

impl Child {
    fn at_rest(node: Node, weight: f32) -> Self {
        Child { node, weight, anim: Motion::at(SPLIT_SPRING, weight), closing: false }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Node {
    Leaf(PaneId),
    Split(Split),
}

#[derive(Clone, Debug)]
pub(crate) struct Split {
    pub axis: Axis,
    pub children: Vec<Child>,
}

/// Which divider: the split (by child indices from the root) and the two live children it separates.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DividerKey {
    pub path: Vec<usize>,
    pub left: usize,
    pub right: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct PaneRect {
    pub id: PaneId,
    /// Where the pane settles (`None` while it closes).
    pub target: Option<Rect>,
    /// Where it is drawn now.
    pub visible: Rect,
    pub closing: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct DividerRect {
    pub key: DividerKey,
    pub axis: Axis,
    /// The gap between the two panes, as drawn now.
    pub gap: Rect,
    /// Target start of the left child and target end of the right one, along the axis.
    pub span: (f32, f32),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Layout {
    pub panes: Vec<PaneRect>,
    pub dividers: Vec<DividerRect>,
}

impl Layout {
    #[cfg(test)]
    pub fn target(&self, id: PaneId) -> Option<Rect> {
        self.panes.iter().find(|p| p.id == id).and_then(|p| p.target)
    }
    pub fn visible(&self, id: PaneId) -> Option<Rect> {
        self.panes.iter().find(|p| p.id == id).map(|p| p.visible)
    }
    /// Live panes with their target rects, for focus moves.
    pub fn targets(&self) -> Vec<(PaneId, Rect)> {
        self.panes.iter().filter_map(|p| p.target.map(|t| (p.id, t))).collect()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Tree {
    pub root: Node,
}

/// What `remove_in` found.
enum Removed {
    No,
    Done,
    /// The pane was the subtree's last live leaf: the caller removes the whole subtree.
    Empty,
}

impl Tree {
    pub fn new(first: PaneId) -> Self {
        Tree { root: Node::Leaf(first) }
    }

    /// Live panes in reading order.
    pub fn leaves(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        collect(&self.root, false, &mut out);
        out
    }

    /// Every pane, closing ones too.
    pub fn all_leaves(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        collect(&self.root, true, &mut out);
        out
    }

    /// Puts `new` next to `target` on the `dir` side. In a split of the same axis it becomes a sibling and takes half
    /// of `target`'s space; otherwise `target` becomes a two-pane split.
    pub fn split(&mut self, target: PaneId, new: PaneId, dir: SplitDirection, now: f64, animate: bool) -> bool {
        let axis = dir.axis();
        let before = dir.before();
        if let Node::Leaf(id) = self.root {
            if id != target {
                return false;
            }
            self.root = Node::Split(pair(target, new, axis, before, now, animate));
            return true;
        }
        let Node::Split(split) = &mut self.root else { return false };
        split_in(split, target, new, axis, before, now, animate)
    }

    /// Closes `id`: its space goes to its neighbours. Animated, it stays until `cleanup` finds it collapsed. False when
    /// it is not in the tree or is the last pane.
    pub fn remove(&mut self, id: PaneId, now: f64, animate: bool) -> bool {
        let Node::Split(split) = &mut self.root else { return false };
        match remove_in(split, id, now, animate) {
            Removed::Done => {
                if !animate {
                    collapse(&mut self.root);
                }
                true
            }
            Removed::No | Removed::Empty => false,
        }
    }

    /// Takes out the closing children that finished collapsing and tidies the tree. Returns the panes that left.
    pub fn cleanup(&mut self, now: f64) -> Vec<PaneId> {
        let mut gone = Vec::new();
        if let Node::Split(split) = &mut self.root {
            sweep(split, now, &mut gone);
        }
        if !gone.is_empty() {
            collapse(&mut self.root);
        }
        gone
    }

    /// Whether a weight still moves.
    pub fn animating(&self, now: f64) -> bool {
        fn go(node: &Node, now: f64) -> bool {
            match node {
                Node::Leaf(_) => false,
                Node::Split(s) => s.children.iter().any(|c| c.anim.running(now) || c.closing || go(&c.node, now)),
            }
        }
        go(&self.root, now)
    }

    /// Gives the live children of every split equal shares.
    pub fn equalize(&mut self, now: f64, animate: bool) {
        fn go(node: &mut Node, now: f64, animate: bool) {
            if let Node::Split(s) = node {
                let live = s.children.iter().filter(|c| !c.closing).count().max(1) as f32;
                for c in s.children.iter_mut() {
                    if !c.closing {
                        c.weight = 1.0 / live;
                        c.anim.set_target(c.weight, now, animate);
                    }
                    go(&mut c.node, now, animate);
                }
            }
        }
        go(&mut self.root, now, animate);
    }

    /// Gives the live children of the split at `path` equal shares (a double-click on its divider).
    pub fn equalize_at(&mut self, path: &[usize], now: f64, animate: bool) {
        if let Some(s) = split_at_mut(&mut self.root, path) {
            let live = s.children.iter().filter(|c| !c.closing).count().max(1) as f32;
            for c in s.children.iter_mut().filter(|c| !c.closing) {
                c.weight = 1.0 / live;
                c.anim.set_target(c.weight, now, animate);
            }
        }
    }

    /// Moves a divider so its centre is at `pos` (along the split's axis). `span` and `gap` come from the layout the
    /// pointer saw; `min` is the smallest a pane may get. Follows the pointer at once (no spring).
    pub fn resize(&mut self, key: &DividerKey, pos: f32, span: (f32, f32), gap: f32, min: f32, now: f64) -> bool {
        let Some(split) = split_at_mut(&mut self.root, &key.path) else { return false };
        let (l, r) = (key.left, key.right);
        if r >= split.children.len() || l >= r || split.children[l].closing || split.children[r].closing {
            return false;
        }
        let total = split.children[l].weight + split.children[r].weight;
        let px = span.1 - span.0 - gap;
        if px <= 0.0 || total <= 0.0 {
            return false;
        }
        let left_px = if px < 2.0 * min { px / 2.0 } else { (pos - span.0 - gap / 2.0).clamp(min, px - min) };
        let wl = total * left_px / px;
        let wr = total - wl;
        for (i, w) in [(l, wl), (r, wr)] {
            let c = &mut split.children[i];
            c.weight = w;
            c.anim.set_target(w, now, false);
        }
        true
    }

    /// The layout in `bounds` at `now`, with `gap` pixels between panes.
    pub fn layout(&self, bounds: Rect, now: f64, gap: f32) -> Layout {
        let mut out = Layout::default();
        let mut path = Vec::new();
        lay(&self.root, Some(bounds), bounds, false, now, gap, &mut path, &mut out);
        out
    }
}

fn collect(node: &Node, all: bool, out: &mut Vec<PaneId>) {
    match node {
        Node::Leaf(id) => out.push(*id),
        Node::Split(s) => {
            for c in &s.children {
                if all || !c.closing {
                    collect(&c.node, all, out);
                }
            }
        }
    }
}

/// A two-pane split of `old` and `new`, `new` growing from nothing.
fn pair(old: PaneId, new: PaneId, axis: Axis, before: bool, now: f64, animate: bool) -> Split {
    let mut a = Child::at_rest(Node::Leaf(old), 0.5);
    let mut b = Child::at_rest(Node::Leaf(new), 0.5);
    if animate {
        a.anim = Motion::at(SPLIT_SPRING, 1.0);
        a.anim.set_target(0.5, now, true);
        b.anim = Motion::at(SPLIT_SPRING, 0.0);
        b.anim.set_target(0.5, now, true);
    }
    let children = if before { vec![b, a] } else { vec![a, b] };
    Split { axis, children }
}

fn split_in(split: &mut Split, target: PaneId, new: PaneId, axis: Axis, before: bool, now: f64, animate: bool) -> bool {
    for i in 0..split.children.len() {
        if split.children[i].closing {
            continue;
        }
        match &mut split.children[i].node {
            Node::Leaf(id) if *id == target => {
                if split.axis == axis {
                    let half = split.children[i].weight / 2.0;
                    split.children[i].weight = half;
                    split.children[i].anim.set_target(half, now, animate);
                    let mut child = Child::at_rest(Node::Leaf(new), half);
                    if animate {
                        child.anim = Motion::at(SPLIT_SPRING, 0.0);
                        child.anim.set_target(half, now, true);
                    }
                    split.children.insert(if before { i } else { i + 1 }, child);
                } else {
                    split.children[i].node = Node::Split(pair(target, new, axis, before, now, animate));
                }
                return true;
            }
            Node::Leaf(_) => {}
            Node::Split(inner) => {
                if split_in(inner, target, new, axis, before, now, animate) {
                    return true;
                }
            }
        }
    }
    false
}

fn remove_in(split: &mut Split, id: PaneId, now: f64, animate: bool) -> Removed {
    let mut found = None;
    for i in 0..split.children.len() {
        if split.children[i].closing {
            continue;
        }
        match &mut split.children[i].node {
            Node::Leaf(leaf) if *leaf == id => {
                found = Some(i);
                break;
            }
            Node::Leaf(_) => {}
            Node::Split(inner) => match remove_in(inner, id, now, animate) {
                Removed::No => {}
                Removed::Done => return Removed::Done,
                Removed::Empty => {
                    found = Some(i);
                    break;
                }
            },
        }
    }
    let Some(i) = found else { return Removed::No };
    let live_others = split.children.iter().enumerate().filter(|(j, c)| *j != i && !c.closing).count();
    if live_others == 0 {
        return Removed::Empty;
    }
    close_child(split, i, now, animate);
    Removed::Done
}

/// Closes child `i` of `split`: its weight goes to its nearest live neighbours (half each when there are two).
fn close_child(split: &mut Split, i: usize, now: f64, animate: bool) {
    let w = split.children[i].weight;
    let prev = (0..i).rev().find(|&j| !split.children[j].closing);
    let next = (i + 1..split.children.len()).find(|&j| !split.children[j].closing);
    match (prev, next) {
        (Some(p), Some(n)) => {
            split.children[p].weight += w / 2.0;
            split.children[n].weight += w / 2.0;
        }
        (Some(j), None) | (None, Some(j)) => split.children[j].weight += w,
        (None, None) => {}
    }
    if animate {
        let c = &mut split.children[i];
        let v = c.anim.value(now).max(0.0);
        c.closing = true;
        c.weight = 0.0;
        c.anim = Motion::at(CLOSE_SPRING, v);
        c.anim.set_target(0.0, now, true);
    } else {
        split.children.remove(i);
    }
    normalize(split, now, animate);
}

/// Scales the live weights to add up to 1 and sends the springs there.
fn normalize(split: &mut Split, now: f64, animate: bool) {
    let sum: f32 = split.children.iter().filter(|c| !c.closing).map(|c| c.weight).sum();
    if sum <= 0.0 {
        return;
    }
    for c in split.children.iter_mut().filter(|c| !c.closing) {
        c.weight /= sum;
        c.anim.set_target(c.weight, now, animate);
    }
}

fn sweep(split: &mut Split, now: f64, gone: &mut Vec<PaneId>) {
    split.children.retain(|c| {
        let done = c.closing && !c.anim.running(now);
        if done {
            collect(&c.node, true, gone);
        }
        !done
    });
    for c in split.children.iter_mut() {
        if let Node::Split(inner) = &mut c.node {
            sweep(inner, now, gone);
        }
    }
}

/// Replaces splits left with one child by that child and folds a split into its parent when both share an axis.
fn collapse(node: &mut Node) {
    let Node::Split(split) = node else { return };
    for c in split.children.iter_mut() {
        collapse(&mut c.node);
    }
    // fold same-axis children into this split
    let axis = split.axis;
    let mut i = 0;
    while i < split.children.len() {
        let fold = !split.children[i].closing
            && matches!(&split.children[i].node, Node::Split(s) if s.axis == axis && s.children.iter().all(|c| !c.closing));
        if fold {
            let c = split.children.remove(i);
            let Node::Split(inner) = c.node else { unreachable!() };
            let n = inner.children.len();
            for (k, g) in inner.children.into_iter().enumerate() {
                let w = c.weight * g.weight;
                split.children.insert(i + k, Child::at_rest(g.node, w));
            }
            i += n;
        } else {
            i += 1;
        }
    }
    if split.children.len() == 1 && !split.children[0].closing {
        let only = split.children.pop().unwrap();
        *node = only.node;
    }
}

fn split_at_mut<'a>(node: &'a mut Node, path: &[usize]) -> Option<&'a mut Split> {
    let Node::Split(s) = node else { return None };
    match path.split_first() {
        None => Some(s),
        Some((&i, rest)) => split_at_mut(&mut s.children.get_mut(i)?.node, rest),
    }
}

/// How much of the gap shows between two children with these (normalised) shares: it fades in and out with the
/// smaller one, so a pane growing from nothing does not open a full gap at once.
fn gap_factor(a: f32, b: f32) -> f32 {
    (a.min(b) * 30.0).clamp(0.0, 1.0)
}

#[allow(clippy::too_many_arguments)]
fn lay(
    node: &Node,
    target: Option<Rect>,
    visible: Rect,
    closing: bool,
    now: f64,
    gap: f32,
    path: &mut Vec<usize>,
    out: &mut Layout,
) {
    let split = match node {
        Node::Leaf(id) => {
            out.panes.push(PaneRect { id: *id, target, visible, closing });
            return;
        }
        Node::Split(s) => s,
    };
    let axis = split.axis;
    let n = split.children.len();

    // targets: live children only
    let mut targets: Vec<Option<Rect>> = vec![None; n];
    if let Some(t) = target {
        let live: Vec<usize> = (0..n).filter(|&i| !split.children[i].closing).collect();
        let (start, len) = t.along(axis);
        let avail = (len - gap * live.len().saturating_sub(1) as f32).max(0.0);
        let sum: f32 = live.iter().map(|&i| split.children[i].weight.max(0.0)).sum();
        let mut pos = start;
        for (k, &i) in live.iter().enumerate() {
            let share = if sum > 0.0 { split.children[i].weight.max(0.0) / sum } else { 1.0 / live.len() as f32 };
            let size = if k + 1 == live.len() { (start + len - pos).max(0.0) } else { avail * share };
            targets[i] = Some(t.with_along(axis, pos, size));
            pos += size + gap;
        }
    }

    // visible: animated weights, normalised, gaps fading with the smaller neighbour
    let values: Vec<f32> = split.children.iter().map(|c| c.anim.value(now).max(0.0)).collect();
    let sum: f32 = values.iter().sum();
    let shares: Vec<f32> = if sum > 0.0 { values.iter().map(|v| v / sum).collect() } else { vec![1.0 / n as f32; n] };
    let gaps: Vec<f32> = (0..n).map(|i| if i == 0 { 0.0 } else { gap * gap_factor(shares[i - 1], shares[i]) }).collect();
    let (start, len) = visible.along(axis);
    let avail = (len - gaps.iter().sum::<f32>()).max(0.0);
    let mut pos = start;
    let mut rects = Vec::with_capacity(n);
    for i in 0..n {
        pos += gaps[i];
        let size = if i + 1 == n { (start + len - pos).max(0.0) } else { avail * shares[i] };
        rects.push(visible.with_along(axis, pos, size));
        pos += size;
    }

    for i in 0..n {
        let c = &split.children[i];
        path.push(i);
        lay(&c.node, if closing { None } else { targets[i] }, rects[i], closing || c.closing, now, gap, path, out);
        path.pop();
    }

    // dividers between neighbouring live children
    if !closing {
        for i in 1..n {
            let (a, b) = (&split.children[i - 1], &split.children[i]);
            if a.closing || b.closing {
                continue;
            }
            let (Some(ta), Some(tb)) = (targets[i - 1], targets[i]) else { continue };
            let (ra, rb) = (rects[i - 1], rects[i]);
            let gap_rect = match axis {
                Axis::Horizontal => Rect::new(ra.right(), ra.y, rb.x - ra.right(), ra.h),
                Axis::Vertical => Rect::new(ra.x, ra.bottom(), ra.w, rb.y - ra.bottom()),
            };
            let span = (ta.along(axis).0, tb.along(axis).0 + tb.along(axis).1);
            out.dividers.push(DividerRect {
                key: DividerKey { path: path.clone(), left: i - 1, right: i },
                axis,
                gap: gap_rect,
                span,
            });
        }
    }
}

/// The pane next to `from` in `dir`, by the laid-out rects: the nearest one on that side that overlaps it across the
/// axis (more overlap wins a tie); failing that, the nearest centre on that side.
pub(crate) fn neighbor(rects: &[(PaneId, Rect)], from: PaneId, dir: SplitDirection) -> Option<PaneId> {
    let r = rects.iter().find(|(id, _)| *id == from)?.1;
    const EPS: f32 = 1.0;
    let mut best: Option<(f32, f32, PaneId)> = None;
    let mut fallback: Option<(f32, PaneId)> = None;
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    for &(id, c) in rects {
        if id == from {
            continue;
        }
        let (dist, overlap) = match dir {
            SplitDirection::Right if c.x >= r.right() - EPS => (c.x - r.right(), span_overlap(r.y, r.h, c.y, c.h)),
            SplitDirection::Left if c.right() <= r.x + EPS => (r.x - c.right(), span_overlap(r.y, r.h, c.y, c.h)),
            SplitDirection::Down if c.y >= r.bottom() - EPS => (c.y - r.bottom(), span_overlap(r.x, r.w, c.x, c.w)),
            SplitDirection::Up if c.bottom() <= r.y + EPS => (r.y - c.bottom(), span_overlap(r.x, r.w, c.x, c.w)),
            _ => continue,
        };
        if overlap > 0.0 {
            let better = match best {
                None => true,
                Some((bd, bo, _)) => dist < bd - EPS || ((dist - bd).abs() <= EPS && overlap > bo),
            };
            if better {
                best = Some((dist, overlap, id));
            }
        } else {
            let (ox, oy) = (c.x + c.w / 2.0 - cx, c.y + c.h / 2.0 - cy);
            let d = ox * ox + oy * oy;
            if fallback.is_none_or(|(fd, _)| d < fd) {
                fallback = Some((d, id));
            }
        }
    }
    best.map(|b| b.2).or(fallback.map(|f| f.1))
}

fn span_overlap(a: f32, al: f32, b: f32, bl: f32) -> f32 {
    ((a + al).min(b + bl) - a.max(b)).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::{Axis, DividerKey, Node, PaneId, Rect, Tree, neighbor};
    use crate::SplitDirection::{self, *};

    const B: Rect = Rect::new(0.0, 0.0, 1000.0, 600.0);
    const LATER: f64 = 100.0;

    fn p(n: u64) -> PaneId {
        PaneId(n)
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.5
    }

    fn split(t: &mut Tree, target: u64, new: u64, d: SplitDirection) {
        assert!(t.split(p(target), p(new), d, 0.0, false));
    }

    #[test]
    fn split_right_halves() {
        let mut t = Tree::new(p(1));
        split(&mut t, 1, 2, Right);
        assert_eq!(t.leaves(), vec![p(1), p(2)]);
        let l = t.layout(B, 0.0, 0.0);
        assert_eq!(l.target(p(1)), Some(Rect::new(0.0, 0.0, 500.0, 600.0)));
        assert_eq!(l.target(p(2)), Some(Rect::new(500.0, 0.0, 500.0, 600.0)));
        assert_eq!(l.dividers.len(), 1);
    }

    #[test]
    fn split_left_and_up_put_new_first() {
        let mut t = Tree::new(p(1));
        split(&mut t, 1, 2, Left);
        assert_eq!(t.leaves(), vec![p(2), p(1)]);
        split(&mut t, 1, 3, Up);
        assert_eq!(t.leaves(), vec![p(2), p(3), p(1)]);
        let l = t.layout(B, 0.0, 0.0);
        assert_eq!(l.target(p(3)), Some(Rect::new(500.0, 0.0, 500.0, 300.0)));
        assert_eq!(l.target(p(1)), Some(Rect::new(500.0, 300.0, 500.0, 300.0)));
    }

    #[test]
    fn same_axis_split_adds_a_sibling_with_half_the_space() {
        let mut t = Tree::new(p(1));
        split(&mut t, 1, 2, Right);
        split(&mut t, 2, 3, Right);
        let Node::Split(s) = &t.root else { panic!() };
        assert_eq!(s.children.len(), 3);
        let l = t.layout(B, 0.0, 0.0);
        assert!(close(l.target(p(1)).unwrap().w, 500.0));
        assert!(close(l.target(p(2)).unwrap().w, 250.0));
        assert!(close(l.target(p(3)).unwrap().w, 250.0));
    }

    #[test]
    fn gaps_are_left_between_panes() {
        let mut t = Tree::new(p(1));
        split(&mut t, 1, 2, Right);
        let l = t.layout(B, 0.0, 4.0);
        let (a, b) = (l.target(p(1)).unwrap(), l.target(p(2)).unwrap());
        assert!(close(a.w, 498.0) && close(b.x, 502.0) && close(b.right(), 1000.0));
        assert!(close(l.dividers[0].gap.w, 4.0));
    }

    #[test]
    fn closing_collapses_the_tree() {
        let mut t = Tree::new(p(1));
        split(&mut t, 1, 2, Right);
        split(&mut t, 2, 3, Down);
        assert!(t.remove(p(3), 0.0, false));
        assert!(matches!(&t.root, Node::Split(s) if s.children.len() == 2 && s.axis == Axis::Horizontal));
        assert!(matches!(&t.root, Node::Split(s) if matches!(s.children[1].node, Node::Leaf(id) if id == p(2))));
        assert!(t.remove(p(1), 0.0, false));
        assert!(matches!(t.root, Node::Leaf(id) if id == p(2)));
        assert!(!t.remove(p(2), 0.0, false), "the last pane stays");
    }

    #[test]
    fn closing_folds_same_axis_splits() {
        // H[1, V[2, H[3, 4]]] -> close 2 -> H[1, 3, 4]
        let mut t = Tree::new(p(1));
        split(&mut t, 1, 2, Right);
        split(&mut t, 2, 3, Down);
        split(&mut t, 3, 4, Right);
        assert!(t.remove(p(2), 0.0, false));
        let Node::Split(s) = &t.root else { panic!() };
        assert_eq!(s.children.len(), 3);
        assert_eq!(t.leaves(), vec![p(1), p(3), p(4)]);
        let l = t.layout(B, 0.0, 0.0);
        assert!(close(l.target(p(1)).unwrap().w, 500.0));
        assert!(close(l.target(p(3)).unwrap().w, 250.0));
    }

    #[test]
    fn closed_space_goes_to_both_neighbours() {
        let mut t = Tree::new(p(1));
        split(&mut t, 1, 2, Right);
        split(&mut t, 2, 3, Right);
        t.equalize(0.0, false);
        assert!(t.remove(p(2), 0.0, false));
        let l = t.layout(B, 0.0, 0.0);
        assert!(close(l.target(p(1)).unwrap().w, 500.0));
        assert!(close(l.target(p(3)).unwrap().w, 500.0));
    }

    #[test]
    fn animated_close_stays_until_cleanup() {
        let mut t = Tree::new(p(1));
        split(&mut t, 1, 2, Right);
        assert!(t.remove(p(2), 0.0, true));
        assert_eq!(t.leaves(), vec![p(1)]);
        assert_eq!(t.all_leaves(), vec![p(1), p(2)]);
        let mid = t.layout(B, 0.05, 0.0);
        let w = mid.visible(p(2)).unwrap().w;
        assert!(w > 0.0 && w < 500.0, "half way: {w}");
        assert_eq!(mid.target(p(2)), None);
        assert_eq!(mid.target(p(1)), Some(B));
        assert!(t.cleanup(0.05).is_empty());
        assert_eq!(t.cleanup(LATER), vec![p(2)]);
        assert!(matches!(t.root, Node::Leaf(id) if id == p(1)));
    }

    #[test]
    fn animated_split_grows_from_nothing() {
        let mut t = Tree::new(p(1));
        assert!(t.split(p(1), p(2), Right, 0.0, true));
        let start = t.layout(B, 0.0, 0.0);
        assert!(start.visible(p(2)).unwrap().w < 1.0);
        assert_eq!(start.target(p(2)).unwrap().w, 500.0);
        assert!(t.animating(0.05));
        let end = t.layout(B, LATER, 0.0);
        assert!(close(end.visible(p(2)).unwrap().w, 500.0));
        assert!(!t.animating(LATER));
    }

    #[test]
    fn resize_respects_the_minimum() {
        let mut t = Tree::new(p(1));
        split(&mut t, 1, 2, Right);
        let key = DividerKey { path: vec![], left: 0, right: 1 };
        assert!(t.resize(&key, 300.0, (0.0, 1000.0), 0.0, 100.0, 0.0));
        let l = t.layout(B, 0.0, 0.0);
        assert!(close(l.target(p(1)).unwrap().w, 300.0));
        assert!(t.resize(&key, 980.0, (0.0, 1000.0), 0.0, 100.0, 0.0));
        let l = t.layout(B, 0.0, 0.0);
        assert!(close(l.target(p(2)).unwrap().w, 100.0));
        t.equalize(0.0, false);
        assert!(close(t.layout(B, 0.0, 0.0).target(p(1)).unwrap().w, 500.0));
    }

    #[test]
    fn focus_moves_by_geometry() {
        // 1 | 2
        //   | 3
        let mut t = Tree::new(p(1));
        split(&mut t, 1, 2, Right);
        split(&mut t, 2, 3, Down);
        let r = t.layout(B, 0.0, 4.0).targets();
        assert_eq!(neighbor(&r, p(1), Right), Some(p(2)));
        assert_eq!(neighbor(&r, p(2), Down), Some(p(3)));
        assert_eq!(neighbor(&r, p(3), Up), Some(p(2)));
        assert_eq!(neighbor(&r, p(3), Left), Some(p(1)));
        assert_eq!(neighbor(&r, p(1), Left), None);
        assert_eq!(neighbor(&r, p(2), Right), None);
    }

    #[test]
    fn focus_prefers_the_larger_overlap() {
        // 1 on top across the width; 2 and 3 below, 2 wider
        let rects = vec![
            (p(1), Rect::new(0.0, 0.0, 1000.0, 300.0)),
            (p(2), Rect::new(0.0, 300.0, 700.0, 300.0)),
            (p(3), Rect::new(700.0, 300.0, 300.0, 300.0)),
        ];
        assert_eq!(neighbor(&rects, p(1), Down), Some(p(2)));
        assert_eq!(neighbor(&rects, p(3), Up), Some(p(1)));
    }
}
