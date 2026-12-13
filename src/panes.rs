//! Split-pane tree (Tabby `SplitTabComponent`): a binary tree of leaves identified by ids.

// Session recovery and native divider drags must agree on the representable range.
const MIN_SPLIT_RATIO: f32 = 0.05;
const MAX_SPLIT_RATIO: f32 = 1.0 - MIN_SPLIT_RATIO;

/// A broken saved ratio must not feed non-finite dimensions into pane layout.
pub(crate) fn restored_split_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() { ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO) } else { 0.5 }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    /// Children side by side (split right/left).
    Horizontal,
    /// Children stacked (split bottom/top).
    Vertical,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PaneTree {
    Leaf(u64),
    Split {
        // The new leaf's ID at creation. The split keeps this identity even
        // if that leaf is later removed from one of its nested branches.
        id: u64,
        axis: Axis,
        ratio: f32,
        first: Box<PaneTree>,
        second: Box<PaneTree>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl PaneTree {
    pub fn leaves(&self) -> Vec<u64> {
        let mut v = Vec::new();
        self.for_each_leaf(&mut |id| v.push(id));
        v
    }

    /// A split always has two nonempty subtrees.
    pub(crate) fn is_split(&self) -> bool {
        matches!(self, Self::Split { .. })
    }

    pub(crate) fn leaf_count(&self) -> usize {
        match self {
            Self::Leaf(_) => 1,
            Self::Split { first, second, .. } => first.leaf_count() + second.leaf_count(),
        }
    }

    /// Visit live pane IDs in display order. Divider IDs aren't panes.
    pub(crate) fn for_each_leaf(&self, visit: &mut impl FnMut(u64)) {
        match self {
            Self::Leaf(id) => visit(*id),
            Self::Split { first, second, .. } => {
                first.for_each_leaf(visit);
                second.for_each_leaf(visit);
            }
        }
    }

    pub(crate) fn for_each_focused(&self, focused: u64, all: bool, mut visit: impl FnMut(u64)) {
        if !self.contains(focused) { return; }
        if all {
            self.for_each_leaf(&mut visit);
        } else {
            visit(focused);
        }
    }

    pub fn contains(&self, id: u64) -> bool {
        match self {
            Self::Leaf(pane) => *pane == id,
            Self::Split { first, second, .. } => first.contains(id) || second.contains(id),
        }
    }

    /// Exchange two live leaf IDs without changing divider identity or geometry.
    /// Failure leaves the tree unchanged.
    pub fn swap_leaves(&mut self, source: u64, destination: u64) -> bool {
        fn locate<'a>(
            tree: &'a mut PaneTree,
            source: u64,
            destination: u64,
            slots: &mut (Option<&'a mut u64>, Option<&'a mut u64>),
        ) -> bool {
            match tree {
                PaneTree::Leaf(id) => {
                    let slot = if *id == source {
                        &mut slots.0
                    } else if *id == destination {
                        &mut slots.1
                    } else {
                        return true;
                    };
                    // Never pick one arbitrary leaf if an ID is ambiguous.
                    if slot.is_some() {
                        return false;
                    }
                    *slot = Some(id);
                    true
                }
                PaneTree::Split { first, second, .. } => {
                    locate(first, source, destination, slots)
                        && locate(second, source, destination, slots)
                }
            }
        }

        let mut slots = (None, None);
        if source == destination || !locate(self, source, destination, &mut slots) {
            return false;
        }
        let (Some(a), Some(b)) = slots else {
            return false;
        };
        std::mem::swap(a, b);
        true
    }

    /// Split after a leaf, as used by connection/restore callers.
    pub fn split(&mut self, target: u64, axis: Axis, new: u64) -> bool {
        let side = match axis { Axis::Horizontal => Direction::Right, Axis::Vertical => Direction::Down };
        self.split_on(target, side, new)
    }

    /// Place a fresh leaf on the requested side of this exact target. Divider
    /// identity belongs to the new split, not to whichever leaf comes second.
    pub fn split_on(&mut self, target: u64, side: Direction, new: u64) -> bool {
        match self {
            PaneTree::Leaf(id) if *id == target => {
                let (axis, first, second) = match side {
                    Direction::Left  => (Axis::Horizontal, new, target),
                    Direction::Right => (Axis::Horizontal, target, new),
                    Direction::Up    => (Axis::Vertical, new, target),
                    Direction::Down  => (Axis::Vertical, target, new),
                };
                *self = PaneTree::Split {
                    id: new,
                    axis,
                    ratio: 0.5,
                    first: Box::new(PaneTree::Leaf(first)),
                    second: Box::new(PaneTree::Leaf(second)),
                };
                true
            }
            PaneTree::Leaf(_) => false,
            PaneTree::Split { first, second, .. } => {
                first.split_on(target, side, new) || second.split_on(target, side, new)
            }
        }
    }

    /// Linear navigation order: left before right, top before bottom. Stop at
    /// the requested leaf rather than collecting or sorting a whole layout.
    pub fn leaf_at(&self, index: usize) -> Option<u64> {
        fn nth(tree: &PaneTree, remaining: &mut usize) -> Option<u64> {
            match tree {
                PaneTree::Leaf(id) if *remaining == 0 => Some(*id),
                PaneTree::Leaf(_) => { *remaining -= 1; None }
                PaneTree::Split { first, second, .. } => nth(first, remaining).or_else(|| nth(second, remaining)),
            }
        }
        let mut remaining = index;
        nth(self, &mut remaining)
    }

    /// Plan keyboard resizing of the focused leaf against its nearest enclosing
    /// split of the right orientation. In a perpendicular nested split the
    /// containing row/column is resized; a clamped divider never delegates
    /// to a more distant ancestor. Pixel bounds come from the native pane,
    /// not the window (side panels and nested dividers also consume space).
    pub fn resize_plan(
        &self, focused: u64, axis: Axis, step: f32, extent: impl FnOnce(u64) -> Option<f32>,
    ) -> Option<(u64, f32)> {
        fn nearest(
            tree: &PaneTree, focused: u64, axis: Axis, inherited: Option<(u64, f32, f32)>,
        ) -> Option<(u64, f32, f32)> {
            match tree {
                PaneTree::Leaf(id) => if *id == focused { inherited } else { None },
                PaneTree::Split { id, ratio, axis: split_axis, first, second } => {
                    let side = |sign| if *split_axis == axis { Some((*id, *ratio, sign)) } else { inherited };
                    nearest(first, focused, axis, side(1.)).or_else(|| nearest(second, focused, axis, side(-1.)))
                }
            }
        }
        if !step.is_finite() || step == 0. { return None; }
        let (id, old, sign) = nearest(self, focused, axis, None)?;
        let delta = step * sign;
        let available = extent(id)?;
        let min = divider_min_ratio(available)?;
        // A resized viewport or a restored layout can start outside the drag
        // limits. Only limit movement *toward* a boundary: never reverse the
        // command or jump by more than the step to bring an old ratio in range.
        let next = if delta > 0. { (old + delta).min(1. - min) } else { (old + delta).max(min) };
        ((next - old) * delta.signum() >= 1e-5).then_some((id, next))
    }

    /// Change the size of one exact split without changing focus or topology.
    pub fn set_ratio(&mut self, target: u64, value: f32) -> bool {
        match self {
            PaneTree::Leaf(_) => false,
            PaneTree::Split { id, ratio, first, second, .. } => {
                if *id == target {
                    if !(MIN_SPLIT_RATIO..=MAX_SPLIT_RATIO).contains(&value) || (*ratio - value).abs() < 1e-5 {
                        return false;
                    }
                    *ratio = value;
                    true
                } else {
                    first.set_ratio(target, value) || second.set_ratio(target, value)
                }
            }
        }
    }

    /// Remove leaf `target`; its sibling takes the parent's place.
    /// Returns None if the tree would become empty (the leaf was the root).
    pub fn remove(self, target: u64) -> Option<PaneTree> {
        match self {
            PaneTree::Leaf(id) if id == target => None,
            leaf @ PaneTree::Leaf(_) => Some(leaf),
            PaneTree::Split { id, axis, ratio, first, second } => {
                match (first.remove(target), second.remove(target)) {
                    (Some(a), Some(b)) => Some(PaneTree::Split { id, axis, ratio, first: Box::new(a), second: Box::new(b) }),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                }
            }
        }
    }

    /// Lay out leaves inside `area`.
    pub fn layout(&self, area: Rect) -> Vec<(u64, Rect)> {
        let mut out = Vec::new();
        self.layout_into(area, &mut out);
        out
    }
    fn layout_into(&self, a: Rect, out: &mut Vec<(u64, Rect)>) {
        match self {
            PaneTree::Leaf(id) => out.push((*id, a)),
            PaneTree::Split { axis, ratio, first, second, .. } => {
                let (r1, r2) = match axis {
                    Axis::Horizontal => {
                        let w1 = a.w * ratio;
                        (Rect { w: w1, ..a }, Rect { x: a.x + w1, w: a.w - w1, ..a })
                    }
                    Axis::Vertical => {
                        let h1 = a.h * ratio;
                        (Rect { h: h1, ..a }, Rect { y: a.y + h1, h: a.h - h1, ..a })
                    }
                };
                first.layout_into(r1, out);
                second.layout_into(r2, out);
            }
        }
    }

    /// Spatial neighbor of `from` in direction `dir` (closest by center distance).
    pub fn neighbor(&self, from: u64, dir: Direction) -> Option<u64> {
        let rects = self.layout(Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 });
        let (_, src) = rects.iter().find(|(id, _)| *id == from)?;
        let c = |r: &Rect| (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let (sx, sy) = c(src);
        let eps = 1e-4;
        rects
            .iter()
            .filter(|(id, r)| {
                *id != from
                    && match dir {
                        Direction::Left => r.x + r.w <= src.x + eps,
                        Direction::Right => r.x >= src.x + src.w - eps,
                        Direction::Up => r.y + r.h <= src.y + eps,
                        Direction::Down => r.y >= src.y + src.h - eps,
                    }
            })
            .min_by(|(_, a), (_, b)| {
                let d = |r: &Rect| {
                    let (x, y) = c(r);
                    (x - sx).powi(2) + (y - sy).powi(2)
                };
                d(a).partial_cmp(&d(b)).unwrap()
            })
            .map(|(id, _)| *id)
    }

    /// Next/previous leaf in tree order, wrapping.
    pub fn cycle(&self, from: u64, forward: bool) -> Option<u64> {
        fn edge(mut tree: &PaneTree, first_edge: bool) -> u64 {
            loop {
                match tree {
                    PaneTree::Leaf(id) => return *id,
                    PaneTree::Split { first, second, .. } => tree = if first_edge { first } else { second },
                }
            }
        }
        // Carry the subtree beyond the current branch in navigation order.
        // The root supplies the wraparound edge when no sibling is ahead.
        fn seek(tree: &PaneTree, from: u64, forward: bool, beyond: &PaneTree) -> Option<u64> {
            match tree {
                PaneTree::Leaf(id) => (*id == from).then(|| edge(beyond, forward)),
                PaneTree::Split { first, second, .. } => {
                    // Always search first before second, even backwards: a
                    // duplicate must resolve from its first occurrence.
                    let (after_first, after_second) = if forward {
                        (second.as_ref(), beyond)
                    } else {
                        (beyond, first.as_ref())
                    };
                    seek(first, from, forward, after_first)
                        .or_else(|| seek(second, from, forward, after_second))
                }
            }
        }
        seek(self, from, forward, self)
    }
}

/// Map a drag delta to a split ratio. Leave a useful working area in each
/// child, falling back to a proportional limit inside unusually small splits.
pub fn divider_ratio(start: f32, delta: f32, available: f32) -> Option<f32> {
    if !start.is_finite() || !delta.is_finite() { return None; }
    let min = divider_min_ratio(available)?;
    Some((start + delta / available).clamp(min, 1.0 - min))
}

fn divider_min_ratio(available: f32) -> Option<f32> {
    (available.is_finite() && available > 0.).then(|| (80. / available).clamp(MIN_SPLIT_RATIO, 0.4))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_zoom_visits_only_the_active_focus_set() {
        let mut tree = PaneTree::Leaf(10);
        assert!(tree.split(10, Axis::Horizontal, 20));
        assert!(tree.split(20, Axis::Vertical, 30));
        let tree = tree.remove(20).unwrap();
        let targets = |focus, all| {
            let mut ids = Vec::new();
            tree.for_each_focused(focus, all, |id| ids.push(id));
            ids
        };
        assert_eq!(targets(10, false), [10]);
        assert_eq!(targets(30, false), [30]);
        assert_eq!(targets(30, true), [10, 30]);
        for all in [false, true] {
            assert!(targets(20, all).is_empty());
            assert!(targets(99, all).is_empty());
        }
    }

    fn collected_cycle(tree: &PaneTree, from: u64, forward: bool) -> Option<u64> {
        let leaves = tree.leaves();
        let i = leaves.iter().position(|id| *id == from)?;
        let n = leaves.len();
        Some(leaves[if forward { (i + 1) % n } else { (i + n - 1) % n }])
    }

    #[test]
    fn membership_and_cycle_match_leaf_order_for_all_small_layouts() {
        // Every ordered binary shape up to five leaves and every assignment
        // of three IDs, including adjacent and non-adjacent duplicates.
        fn shapes(ids: &[u64]) -> Vec<PaneTree> {
            if ids.len() == 1 { return vec![PaneTree::Leaf(ids[0])]; }
            let mut layouts = Vec::new();
            for cut in 1..ids.len() {
                let right = shapes(&ids[cut..]);
                for left in shapes(&ids[..cut]) {
                    for right in &right {
                        layouts.push(PaneTree::Split {
                            id: 99, axis: Axis::Horizontal, ratio: 0.5,
                            first: Box::new(left.clone()), second: Box::new(right.clone()),
                        });
                    }
                }
            }
            layouts
        }
        for size in 1..=5 {
            for mut assignment in 0..3_u64.pow(size) {
                let ids: Vec<_> = (0..size).map(|_| {
                    let digit = assignment % 3;
                    assignment /= 3;
                    digit
                }).collect();
                for tree in shapes(&ids) {
                    for id in [0, 1, 2, 99] { // 99 occurs on dividers only.
                        assert_eq!(tree.contains(id), ids.contains(&id));
                        for forward in [true, false] {
                            assert_eq!(tree.cycle(id, forward), collected_cycle(&tree, id, forward));
                        }
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "CPU benchmark: run optimized with --ignored --nocapture"]
    fn compare_pane_tab_lookup_and_cycle() {
        use std::{hint::black_box, time::Instant};
        let mut tabs = Vec::new();
        let mut queries = Vec::new();
        for (tab, count) in [1, 1, 1, 2, 2, 4, 8, 16].into_iter().enumerate() {
            let start = 100 * tab as u64;
            let mut tree = PaneTree::Leaf(start);
            for i in 1..count {
                assert!(tree.split(start + i / 2, if i % 2 == 0 { Axis::Vertical } else { Axis::Horizontal }, start + i));
            }
            queries.extend((0..count).map(|i| (tab, start + i)));
            queries.push((tab, u64::MAX)); // Removed pane.
            tabs.push(tree);
        }
        for navigation in [false, true] {
            let sample = |direct: bool| {
                let start = Instant::now();
                let mut sum = 0;
                for pass in 0..1000 {
                    for &(tab, id) in &queries {
                        let trees = black_box(&tabs);
                        let id = black_box(id);
                        sum += if navigation {
                            let forward = pass % 2 == 0;
                            if direct { trees[tab].cycle(id, forward) } else { collected_cycle(&trees[tab], id, forward) }
                        } else {
                            trees.iter().position(|t| if direct { t.contains(id) } else { t.leaves().contains(&id) }).map(|i| i as u64)
                        }.unwrap_or(1000);
                    }
                }
                (start.elapsed().as_secs_f64() * 1e9 / (1000 * queries.len()) as f64, black_box(sum))
            };
            let checksum = sample(false).1;
            let mut ns = [Vec::new(), Vec::new()];
            for n in 0..9 {
                for direct in [n % 2 == 0, n % 2 != 0] {
                    let (elapsed, sum) = sample(direct);
                    assert_eq!(sum, checksum);
                    ns[usize::from(direct)].push(elapsed);
                }
            }
            for samples in &mut ns { samples.sort_by(f64::total_cmp); }
            eprintln!("{}: 8 tabs, 35 panes, 8 misses; collected {:.2} ns / direct {:.2} ns per lookup",
                if navigation { "cycle" } else { "find owning tab" }, ns[0][4], ns[1][4]);
        }
    }

    #[test]
    fn split_and_remove() {
        let mut t = PaneTree::Leaf(1);
        assert!(t.split(1, Axis::Horizontal, 2));
        assert!(t.split(2, Axis::Vertical, 3));
        assert!(!t.split(9, Axis::Vertical, 4));
        assert_eq!(t.leaves(), vec![1, 2, 3]);
        let t = t.remove(2).unwrap();
        assert_eq!(t.leaves(), vec![1, 3]);
        let t = t.remove(1).unwrap();
        assert_eq!(t, PaneTree::Leaf(3));
        assert_eq!(t.remove(3), None);
    }

    #[test]
    fn splitting_before_a_nested_leaf_preserves_positions_and_divider_ids() {
        let mut tree = PaneTree::Leaf(10);
        assert!(tree.split_on(10, Direction::Right, 20));
        assert!(tree.set_ratio(20, 0.65));
        assert!(tree.split_on(20, Direction::Left, 30));
        assert!(tree.split_on(30, Direction::Up, 40));
        assert_eq!(tree.leaves(), [10, 40, 30, 20]);
        let area = Rect { x: 0., y: 0., w: 100., h: 200. };
        assert_eq!(tree.layout(area)[0].1.w, 65.);
        assert_eq!(tree.neighbor(40, Direction::Down), Some(30));
        assert_eq!(tree.neighbor(30, Direction::Right), Some(20));
        assert!(tree.set_ratio(40, 0.25));
        assert_eq!(tree.layout(area)[1].1.h, 50.);
        let old = tree.clone();
        assert!(!tree.split_on(99, Direction::Left, 50));
        assert_eq!(tree, old);
        assert_eq!(tree.remove(40).unwrap().leaves(), [10, 30, 20]);
    }

    #[test]
    fn numbered_panes_follow_tree_order_not_creation_order() {
        let mut tree = PaneTree::Leaf(100);
        assert_eq!(tree.leaf_at(0), Some(100));
        assert_eq!(tree.leaf_at(1), None);
        assert!(tree.split_on(100, Direction::Left, 200));
        assert!(tree.split_on(200, Direction::Down, 300));
        assert!(tree.swap_leaves(300, 100));
        for (i, id) in [200, 100, 300].into_iter().enumerate() {
            assert_eq!(tree.leaf_at(i), Some(id));
        }
        assert_eq!(tree.leaf_at(3), None);
        assert_eq!(tree.leaf_at(usize::MAX), None);
    }

    #[test]
    fn resize_uses_the_nearest_axis_and_correct_side_without_touching_other_dividers() {
        // [1 | [2 | (3 above 4)]]. Bottom focus can grow/shrink both its own
        // row and its enclosing column without ever adjusting the root.
        let mut tree = PaneTree::Leaf(1);
        assert!(tree.split_on(1, Direction::Right, 2));
        assert!(tree.split_on(2, Direction::Right, 3));
        assert!(tree.split_on(3, Direction::Down, 4));
        let area = Rect { x: 0., y: 0., w: 2000., h: 1000. };
        let base = tree.layout(area);
        for (axis, step, divider, first_ratio) in [
            (Axis::Horizontal, 0.2, 3, 0.3), (Axis::Vertical, -0.2, 4, 0.7),
        ] {
            let edit = tree.resize_plan(4, axis, step, |id| (id == divider).then_some(1000.));
            assert_eq!(edit, Some((divider, first_ratio)));
            assert!(tree.set_ratio(divider, first_ratio));
        }
        let resized = tree.layout(area);
        assert_eq!(resized[0], base[0]);
        assert_eq!(resized[1].1.h, base[1].1.h);
        assert!(resized[3].1.w > base[3].1.w && resized[3].1.h < base[3].1.h);
        assert_eq!(tree.leaves(), [1, 2, 3, 4]);
        let (id, ratio) = tree.resize_plan(2, Axis::Horizontal, 0.2, |_| Some(1000.)).unwrap();
        assert_eq!((id, ratio), (3, 0.5));
        assert!(tree.resize_plan(1, Axis::Vertical, 0.1, |_| Some(1000.)).is_none());
        assert!(tree.resize_plan(99, Axis::Horizontal, 0.1, |_| Some(1000.)).is_none());
    }

    #[test]
    fn keyboard_resize_respects_actual_divider_size_and_never_moves_in_reverse() {
        let mut tree = PaneTree::Leaf(1);
        tree.split_on(1, Direction::Right, 2);
        tree.split_on(2, Direction::Right, 3);
        let grow = |t: &PaneTree, step: f32, space| t.resize_plan(2, Axis::Horizontal, step, |_| space);
        assert_eq!(grow(&tree, 0.9, Some(1000.)), Some((3, 0.92)));
        assert_eq!(grow(&tree, 0.9, Some(100.)), Some((3, 0.6)));
        tree.set_ratio(3, 0.6);
        assert_eq!(grow(&tree, 0.9, Some(100.)), None); // Don't jump to outer divider.
        assert_eq!(grow(&tree, -0.9, Some(100.)), Some((3, 0.4)));
        tree.set_ratio(3, 0.05); // Saved before the viewport shrank.
        assert_eq!(grow(&tree, -0.1, Some(100.)), None);
        assert_eq!(grow(&tree, 0.1, Some(100.)), Some((3, 0.15)));
        for invalid in [Some(0.), Some(f32::NAN), Some(f32::INFINITY), None] {
            assert_eq!(grow(&tree, 0.1, invalid), None);
        }
        assert_eq!(grow(&tree, f32::NAN, Some(100.)), None);
    }

    #[test]
    fn divider_clamps_and_targets_exact_nested_split() {
        assert_eq!(divider_ratio(0.5, 250.0, 1000.0), Some(0.75));
        assert_eq!(divider_ratio(0.5, -1000.0, 1000.0), Some(0.08));
        assert_eq!(divider_ratio(0.5, 1000.0, 100.0), Some(0.6));
        assert_eq!(divider_ratio(0.5, 15.0, 0.0), None);
        assert_eq!(divider_ratio(0.5, f32::NAN, 100.0), None);
        let mut t = PaneTree::Leaf(1);
        t.split(1, Axis::Horizontal, 2);
        t.split(2, Axis::Vertical, 3);
        assert!(t.set_ratio(3, 0.75));
        assert!(!t.set_ratio(3, 0.75));
        assert!(!t.set_ratio(99, 0.6));
        assert!(!t.set_ratio(2, f32::NAN));
        let area = Rect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 };
        assert_eq!(t.layout(area)[0].1.w, 50.0);
        assert_eq!(t.layout(area)[1].1.h, 75.0);
        let mut t = t.remove(2).unwrap();
        assert!(!t.set_ratio(3, 0.65)); // This divider is gone.
        assert!(t.set_ratio(2, 0.6)); // Root divider ID survives even though leaf 2 is gone.
        assert!((t.layout(area)[0].1.w - 60.0).abs() < 1e-4);
    }

    #[test]
    fn swap_follows_leaf_ids_and_keeps_nested_dividers() {
        // [1 | 2/3], with larger left and upper-right positions.
        let mut tree = PaneTree::Leaf(1);
        assert!(tree.split(1, Axis::Horizontal, 2));
        assert!(tree.split(2, Axis::Vertical, 3));
        assert!(tree.set_ratio(2, 0.625));
        assert!(tree.set_ratio(3, 0.75));

        let area = Rect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 };
        let original = tree.layout(area);
        assert_ne!(original[0].1, original[2].1);
        assert!(tree.swap_leaves(1, 3));
        assert_eq!(tree.leaves(), vec![3, 2, 1]);
        assert_eq!(tree.layout(area), vec![(3, original[0].1), original[1], (1, original[2].1)]);
        assert_eq!(tree.neighbor(1, Direction::Up), Some(2));
        assert_eq!(tree.cycle(1, true), Some(3));

        // Divider 3 is still the upper/lower split even though pane 3 moved left.
        assert!(tree.set_ratio(3, 0.25));
        let nested = tree.layout(area);
        assert_eq!(nested[0], (3, original[0].1));
        assert_eq!(nested[1].1.h, 25.0);
        assert_eq!(nested[2].1.h, 75.0);
        assert!(tree.set_ratio(2, 0.5));
        let outer = tree.layout(area);
        assert_eq!(outer.iter().map(|(_, rect)| rect.w).collect::<Vec<_>>(), vec![50.0; 3]);
        assert_eq!(outer[1].1.h, 25.0);
    }

    #[test]
    fn swap_rejects_equal_absent_and_ambiguous_ids_without_mutation() {
        let mut tree = PaneTree::Leaf(1);
        assert!(tree.split(1, Axis::Horizontal, 2));
        assert!(tree.split(2, Axis::Vertical, 3));
        let original = tree.clone();
        for (source, destination) in [(1, 1), (1, 99), (99, 3), (99, 100)] {
            assert!(!tree.swap_leaves(source, destination));
            assert_eq!(tree, original);
        }

        // Removing that leaf leaves divider 2 in the tree, not a valid target.
        let mut tree = tree.remove(2).unwrap();
        let original = tree.clone();
        assert!(!tree.swap_leaves(1, 2));
        assert_eq!(tree, original);

        // Reject a malformed tree instead of choosing either duplicate.
        assert!(tree.split(3, Axis::Vertical, 1));
        let malformed = tree.clone();
        assert!(!tree.swap_leaves(1, 3));
        assert_eq!(tree, malformed);
    }

    #[test]
    fn layout_and_neighbors() {
        // [1 | 2/3]
        let mut t = PaneTree::Leaf(1);
        t.split(1, Axis::Horizontal, 2);
        t.split(2, Axis::Vertical, 3);
        let l = t.layout(Rect { x: 0.0, y: 0.0, w: 100.0, h: 50.0 });
        assert_eq!(l[0], (1, Rect { x: 0.0, y: 0.0, w: 50.0, h: 50.0 }));
        assert_eq!(l[2], (3, Rect { x: 50.0, y: 25.0, w: 50.0, h: 25.0 }));
        assert_eq!(t.neighbor(1, Direction::Right), Some(2));
        assert_eq!(t.neighbor(3, Direction::Up), Some(2));
        assert_eq!(t.neighbor(3, Direction::Left), Some(1));
        assert_eq!(t.neighbor(1, Direction::Left), None);
        assert_eq!(t.cycle(3, true), Some(1));
        assert_eq!(t.cycle(1, false), Some(3));
    }
}
