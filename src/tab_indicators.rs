//! Read-only pane metadata for the tab strip and active pane badges. Nothing
//! is cached: changing tabs, clearing marks or rearranging splits is immediate.
use crate::panes::PaneTree;
use std::collections::HashSet;

/// Compact horizontal pins rely on their ordinal for identification. If the
/// user hides ordinals, keep the tab's title and normal width instead.
pub(super) struct StripLabel {
    pub(super) ordinal: Option<String>,
    pub(super) compact_pin: bool,
}

pub(super) fn strip_label(index: usize, hide_index: bool, pinned: bool, side: bool, renaming: bool) -> StripLabel {
    StripLabel {
        ordinal: (!hide_index).then(|| format!("{:02}", index + 1)),
        compact_pin: !hide_index && pinned && !side && !renaming,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct TabIndicators {
    pub(super) count: usize,
    pub(super) activity: bool,
    pub(super) bell: bool,
}

pub(super) fn tab_indicators(
    tree: &PaneTree, active: bool, activity: &HashSet<u64>, bells: &HashSet<u64>,
) -> TabIndicators {
    let check_activity = !activity.is_empty();
    let check_bell = !bells.is_empty();
    if active || (!check_activity && !check_bell) {
        return TabIndicators { count: tree.leaf_count(), activity: false, bell: false };
    }
    let mut row = TabIndicators { count: 0, activity: false, bell: false };
    tree.for_each_leaf(&mut |id| {
        row.count += 1;
        if !row.activity && check_activity { row.activity = activity.contains(&id); }
        if !row.bell && check_bell { row.bell = bells.contains(&id); }
    });
    row
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct PanePositions {
    pub(super) count: usize,
    pub(super) focused: Option<usize>,
    pub(super) bell: Option<usize>,
}

/// Like `leaves().iter().position(...)`, ordinals are zero-based and the
/// first occurrence wins. A late/stale cue may legitimately have no position.
pub(super) fn pane_positions(tree: &PaneTree, focused: u64, bell: Option<u64>) -> PanePositions {
    let mut pos = PanePositions { count: 0, focused: None, bell: None };
    tree.for_each_leaf(&mut |id| {
        if pos.focused.is_none() && id == focused { pos.focused = Some(pos.count); }
        if pos.bell.is_none() && Some(id) == bell { pos.bell = Some(pos.count); }
        pos.count += 1;
    });
    pos
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panes::Axis;

    #[test]
    fn strip_ordinals_can_be_hidden_without_losing_pinned_titles() {
        for (index, text) in [(0, "01"), (9, "10"), (100, "101")] {
            for pinned in [false, true] {
                for side in [false, true] {
                    for renaming in [false, true] {
                        let shown = strip_label(index, false, pinned, side, renaming);
                        assert_eq!(shown.ordinal.as_deref(), Some(text));
                        assert_eq!(shown.compact_pin, pinned && !side && !renaming);
                        let hidden = strip_label(index, true, pinned, side, renaming);
                        assert_eq!(hidden.ordinal, None);
                        assert!(!hidden.compact_pin, "a hidden ordinal must not collapse the title");
                    }
                }
            }
        }
    }

    // Reference: tab strip separately collected leaves for the count and for
    // the two marker sets (only inactive tabs show marks).
    fn collected(tree: &PaneTree, active: bool, activity: &HashSet<u64>, bells: &HashSet<u64>) -> TabIndicators {
        let count = tree.leaves().len();
        if active { return TabIndicators { count, activity: false, bell: false }; }
        let ids = tree.leaves();
        TabIndicators {
            count,
            activity: ids.iter().any(|id| activity.contains(id)),
            bell: ids.iter().any(|id| bells.contains(id)),
        }
    }

    #[test]
    fn strip_marks_and_first_positions_match_collected_leaves() {
        fn pair(a: PaneTree, b: PaneTree) -> PaneTree {
            PaneTree::Split { id: 99, axis: Axis::Vertical, ratio: 0.5, first: Box::new(a), second: Box::new(b) }
        }
        use PaneTree::Leaf;
        let layouts = [
            (Leaf(7), vec![7]),
            (pair(Leaf(9), pair(Leaf(2), Leaf(7))), vec![9, 2, 7]),
            (pair(pair(Leaf(7), Leaf(2)), pair(Leaf(7), Leaf(9))), vec![7, 2, 7, 9]),
        ];
        let keys = [2, 7, 9, 99, 100]; // divider-only and no-longer-present IDs
        let sets: Vec<HashSet<u64>> = (0..(1 << keys.len()))
            .map(|mask| keys.iter().enumerate().filter_map(|(i, &id)| ((mask >> i) & 1 == 1).then_some(id)).collect())
            .collect();
        for (tree, ids) in layouts {
            assert_eq!(tree.leaves(), ids);
            assert_eq!(tree.is_split(), ids.len() > 1);
            for a in &sets {
                for b in &sets {
                    for active in [false, true] {
                        assert_eq!(tab_indicators(&tree, active, a, b), collected(&tree, active, a, b));
                    }
                }
            }
            for focused in keys {
                for bell in std::iter::once(None).chain(keys.into_iter().map(Some)) {
                    assert_eq!(pane_positions(&tree, focused, bell), PanePositions {
                        count: ids.len(), focused: ids.iter().position(|&id| id == focused),
                        bell: ids.iter().position(|&id| Some(id) == bell),
                    });
                }
            }
        }
    }

    #[test]
    #[ignore = "CPU benchmark for tab count and marks only; run optimized with --ignored --nocapture"]
    fn compare_tab_strip_indicator_models() {
        use std::{hint::black_box, time::Instant};
        for n in [8, 32] {
            let mut tabs = Vec::new();
            let mut sparse = (HashSet::new(), HashSet::new());
            let mut busy = (HashSet::new(), HashSet::new());
            for tab in 0..n {
                let first = 100 * tab as u64;
                let count = [1, 1, 1, 2, 2, 4, 8, 16][tab % 8];
                let mut tree = PaneTree::Leaf(first);
                for i in 1..count {
                    assert!(tree.split(first + i / 2, if i % 2 == 0 { Axis::Vertical } else { Axis::Horizontal }, first + i));
                }
                if tab % 8 == 5 { sparse.0.insert(first + count - 1); }
                if tab % 8 == 7 { sparse.1.insert(first + count / 2); }
                for i in 0..count {
                    if (tab as u64 + i) % 3 == 0 { busy.0.insert(first + i); }
                    if i % 4 == 0 { busy.1.insert(first + i); }
                }
                tabs.push(tree);
            }
            for (label, (activity, bells)) in [("idle", (HashSet::new(), HashSet::new())), ("sparse", sparse), ("busy", busy)] {
                let sample = |direct: bool| {
                    let start = Instant::now();
                    let mut sum = 0usize;
                    for rep in 0..2000 {
                        let active = rep % n;
                        let (a, b) = (black_box(&activity), black_box(&bells));
                        for (i, tree) in black_box(&tabs).iter().enumerate() {
                            let row = if direct { tab_indicators(tree, i == active, a, b) } else { collected(tree, i == active, a, b) };
                            sum = sum.wrapping_mul(31).wrapping_add(row.count * 4 + 2 * usize::from(row.activity) + usize::from(row.bell));
                        }
                    }
                    (start.elapsed().as_secs_f64() * 1e9 / 2000., black_box(sum))
                };
                let checksum = sample(false).1;
                assert_eq!(sample(true).1, checksum);
                let mut ns = [Vec::new(), Vec::new()];
                for i in 0..9 {
                    for direct in [i % 2 == 0, i % 2 != 0] {
                        let (duration, actual) = sample(direct);
                        assert_eq!(actual, checksum);
                        ns[usize::from(direct)].push(duration);
                    }
                }
                for samples in &mut ns { samples.sort_by(f64::total_cmp); }
                eprintln!("{n} tabs ({label}) count + marks: collected {:.2} ns / direct {:.2} ns per whole strip", ns[0][4], ns[1][4]);
            }
        }
    }
}
