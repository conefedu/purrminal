//! Tab model (ordering, active tab, MRU-free next/prev with wraparound), modelled after
//! Tabby's `AppService` tab handling. Generic so it can be unit-tested without GPUI.

#[derive(Debug, Clone)]
pub struct TabModel<T> {
    tabs: Vec<T>,
    active: usize,
    last: Option<usize>,
    /// Pinned tabs always occupy the first `pinned` slots.
    pinned: usize,
    /// Without an explicit preference, only switching wraps at the edges.
    pub cycle: Option<bool>,
}

impl<T> Default for TabModel<T> {
    fn default() -> Self {
        Self { tabs: Vec::new(), active: 0, last: None, pinned: 0, cycle: None }
    }
}

impl<T> TabModel<T> {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn len(&self) -> usize {
        self.tabs.len()
    }
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }
    pub fn active_index(&self) -> Option<usize> {
        (!self.tabs.is_empty()).then_some(self.active)
    }
    pub fn active(&self) -> Option<&T> {
        self.tabs.get(self.active)
    }
    pub fn active_mut(&mut self) -> Option<&mut T> {
        self.tabs.get_mut(self.active)
    }
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.tabs.iter()
    }
    pub fn get(&self, i: usize) -> Option<&T> {
        self.tabs.get(i)
    }
    pub fn get_mut(&mut self, i: usize) -> Option<&mut T> {
        self.tabs.get_mut(i)
    }

    /// Insert after the active tab (Tabby's default `newTabPosition`) and activate it.
    /// New tabs never land inside the pinned group.
    pub fn open(&mut self, tab: T) -> usize {
        let at = if self.tabs.is_empty() { 0 } else { (self.active + 1).max(self.pinned) };
        self.last = self.active_index();
        self.tabs.insert(at, tab);
        self.active = at;
        at
    }

    /// Close tab `i`; returns it. The tab to the left becomes active, like Tabby.
    pub fn close(&mut self, i: usize) -> Option<T> {
        if i >= self.tabs.len() {
            return None;
        }
        let t = self.tabs.remove(i);
        self.last = self.last.filter(|&last| i != last && i != self.active)
            .map(|last| if i < last { last - 1 } else { last });
        if i < self.pinned {
            self.pinned -= 1;
        }
        if self.tabs.is_empty() {
            self.active = 0;
        } else if i < self.active || (i == self.active && self.active > 0) {
            self.active -= 1;
        }
        Some(t)
    }

    pub fn close_active(&mut self) -> Option<T> {
        self.close(self.active)
    }

    pub fn select(&mut self, i: usize) -> bool {
        if i < self.tabs.len() {
            if self.active != i {
                self.last = Some(self.active);
                self.active = i;
            }
            true
        } else {
            false
        }
    }

    pub fn has_last_tab(&self) -> bool {
        self.last.is_some()
    }

    pub fn clear_last_tab(&mut self) {
        self.last = None;
    }

    pub fn toggle_last(&mut self) -> bool {
        self.last.is_some_and(|i| self.select(i))
    }

    pub fn next(&mut self) {
        let n = self.tabs.len();
        if n == 0 {
            return;
        }
        if self.active + 1 < n {
            self.select(self.active + 1);
        } else if self.cycle.unwrap_or(true) {
            self.select(0);
        }
    }

    pub fn previous(&mut self) {
        let n = self.tabs.len();
        if n == 0 {
            return;
        }
        if self.active > 0 {
            self.select(self.active - 1);
        } else if self.cycle.unwrap_or(true) {
            self.select(n - 1);
        }
    }

    pub fn move_active_left(&mut self) {
        let zone = self.zone(self.active);
        if self.active > zone.start {
            self.move_to(self.active, self.active - 1);
        } else if self.cycle == Some(true) && zone.len() > 1 {
            self.move_to(self.active, zone.end - 1);
        }
    }

    pub fn move_active_right(&mut self) {
        let zone = self.zone(self.active);
        if self.active + 1 < zone.end {
            self.move_to(self.active, self.active + 1);
        } else if self.cycle == Some(true) && zone.len() > 1 {
            self.move_to(self.active, zone.start);
        }
    }

    pub fn pinned_count(&self) -> usize {
        self.pinned
    }

    pub fn is_pinned(&self, i: usize) -> bool {
        i < self.pinned
    }

    /// The slot range a tab at `i` may be dragged within: pinned tabs reorder
    /// among pinned tabs, the rest among the rest.
    pub fn zone(&self, i: usize) -> std::ops::Range<usize> {
        if i < self.pinned { 0..self.pinned } else { self.pinned..self.tabs.len() }
    }

    /// Move tab `from` so it ends up at index `to` (clamped to its zone), keeping
    /// the same tab active. Returns the final index, or None if `from` is invalid.
    pub fn move_to(&mut self, from: usize, to: usize) -> Option<usize> {
        if from >= self.tabs.len() {
            return None;
        }
        let zone = self.zone(from);
        let to = to.clamp(zone.start, zone.end - 1);
        if to == from {
            return Some(from);
        }
        self.relocate(from, to);
        Some(to)
    }

    /// Insertion slot for a drop at `slot` (0..=len, "before tab `slot`") of tab `from`.
    /// Converts a gap index into the final index `move_to` expects.
    pub fn drop_target(&self, from: usize, slot: usize) -> usize {
        if slot > from { slot.saturating_sub(1) } else { slot }
    }

    /// Pin or unpin tab `i`. Pinning moves it to the end of the pinned group,
    /// unpinning to the start of the unpinned group. Returns its new index.
    pub fn set_pinned(&mut self, i: usize, pinned: bool) -> Option<usize> {
        if i >= self.tabs.len() || self.is_pinned(i) == pinned {
            return (i < self.tabs.len()).then_some(i);
        }
        let to = if pinned {
            self.pinned += 1;
            self.pinned - 1
        } else {
            self.pinned -= 1;
            self.pinned
        };
        self.relocate(i, to);
        Some(to)
    }

    fn relocate(&mut self, from: usize, to: usize) {
        match from.abs_diff(to) {
            0 => return,
            1 => self.tabs.swap(from, to),
            _ if from < to => self.tabs[from..=to].rotate_left(1),
            _ => self.tabs[to..=from].rotate_right(1),
        }
        self.active = Self::shift_index(self.active, from, to);
        self.last = self.last.map(|i| Self::shift_index(i, from, to));
    }

    fn shift_index(active: usize, from: usize, to: usize) -> usize {
        if active == from {
            to
        } else if from < active && to >= active {
            active - 1
        } else if from > active && to <= active {
            active + 1
        } else {
            active
        }
    }

    pub fn position(&self, pred: impl Fn(&T) -> bool) -> Option<usize> {
        self.tabs.iter().position(pred)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(n: usize) -> TabModel<usize> {
        let mut m = TabModel::new();
        for i in 0..n {
            m.open(i);
        }
        m
    }

    #[test]
    fn open_inserts_after_active() {
        let mut m = model(3);
        assert_eq!(m.iter().copied().collect::<Vec<_>>(), vec![0, 1, 2]);
        m.select(0);
        m.open(9);
        assert_eq!(m.iter().copied().collect::<Vec<_>>(), vec![0, 9, 1, 2]);
        assert_eq!(m.active(), Some(&9));
    }

    #[test]
    fn close_moves_left() {
        let mut m = model(3);
        m.select(1);
        assert_eq!(m.close_active(), Some(1));
        assert_eq!(m.active(), Some(&0));
        m.select(1); // tab "2"
        assert_eq!(m.close(0), Some(0));
        assert_eq!(m.active(), Some(&2));
        assert_eq!(m.close_active(), Some(2));
        assert!(m.is_empty());
        assert_eq!(m.active_index(), None);
        assert_eq!(m.close(0), None);
    }

    #[test]
    fn replacing_a_tab_payload_keeps_order_and_active_tab() {
        let mut m = model(4);
        assert!(m.select(1));
        *m.get_mut(2).unwrap() = 30;
        assert_eq!(m.iter().copied().collect::<Vec<_>>(), vec![0, 1, 30, 3]);
        assert_eq!(m.active(), Some(&1));
        *m.get_mut(1).unwrap() = 20;
        assert_eq!(m.active(), Some(&20));
        assert!(m.get_mut(4).is_none());
    }

    #[test]
    fn close_first_keeps_first_active() {
        let mut m = model(3);
        m.select(0);
        m.close_active();
        assert_eq!(m.active(), Some(&1));
    }

    #[test]
    fn next_prev_cycle() {
        let mut m = model(3);
        assert_eq!(m.active_index(), Some(2));
        m.next();
        assert_eq!(m.active_index(), Some(0));
        m.previous();
        assert_eq!(m.active_index(), Some(2));
        m.cycle = Some(false);
        m.next();
        assert_eq!(m.active_index(), Some(2));
        m.select(0);
        m.previous();
        assert_eq!(m.active_index(), Some(0));
        assert!(!m.select(7));
    }

    #[test]
    fn last_tab_follows_real_switches_not_adjacent_slots_or_refocus() {
        let mut m = model(4);
        assert!(m.select(0));
        assert!(m.select(0));
        assert!(!m.select(9));
        m.cycle = Some(false);
        m.previous();
        assert!(m.toggle_last());
        assert_eq!(m.active(), Some(&3));
        assert!(m.toggle_last());
        assert_eq!(m.active(), Some(&0));
        m.next();
        assert!(m.toggle_last());
        assert_eq!(m.active(), Some(&0));
        m.open(9);
        assert!(m.toggle_last());
        assert_eq!(m.active(), Some(&0));
        m.clear_last_tab();
        assert!(!m.toggle_last());
    }

    #[test]
    fn last_tab_survives_reorder_and_pinning_but_never_reuses_a_closed_slot() {
        let mut m = model(5);
        m.select(1);
        m.move_to(4, 0);
        m.set_pinned(2, true);
        m.set_pinned(1, true);
        m.set_pinned(0, false);
        assert_eq!(order(&m), [4, 1, 0, 2, 3]);
        assert!(m.toggle_last());
        assert_eq!(m.active(), Some(&4));
        m.close(1);
        assert!(!m.has_last_tab());
        assert!(!m.toggle_last());
        m.select(3);
        m.select(1);
        m.close(0);
        assert!(m.toggle_last());
        assert_eq!(m.active(), Some(&3));
        m.close_active();
        assert!(!m.toggle_last());
        let mut single = model(1);
        single.next();
        assert!(!single.toggle_last());
        single.close_active();
        assert!(!single.toggle_last());
    }

    #[test]
    fn keyboard_wrap_rotates_only_the_active_pin_group_and_keeps_tab_identity() {
        let mut m = model(6);
        for index in 0..3 {
            m.set_pinned(index, true);
        }
        m.cycle = Some(true);
        m.select(0);
        m.move_active_left();
        assert_eq!(order(&m), [1, 2, 0, 3, 4, 5]);
        assert_eq!(m.active(), Some(&0));
        assert!(m.toggle_last());
        assert_eq!(m.active(), Some(&5));
        m.move_active_right();
        assert_eq!(order(&m), [1, 2, 0, 5, 3, 4]);
        assert_eq!(m.active(), Some(&5));
        m.move_active_left();
        m.next();
        assert_eq!(m.active(), Some(&1));
        m.previous();
        assert_eq!(m.active(), Some(&5));
        assert_eq!(m.move_to(5, 0), Some(3));
        assert_eq!(m.pinned_count(), 3);
    }

    #[test]
    fn changing_cycle_preference_affects_the_next_switch_and_move() {
        let mut m = model(3);
        for (cycle, after_move, after_switch) in [
            (None, 2, 2),
            (Some(false), 2, 0),
            (Some(true), 0, 2),
            (None, 2, 2),
        ] {
            m.cycle = cycle;
            m.select(2);
            m.move_active_right();
            assert_eq!(m.active_index(), Some(after_move));
            m.select(0);
            m.previous();
            assert_eq!(m.active_index(), Some(after_switch));
        }
    }

    #[test]
    fn move_tabs() {
        let mut m = model(3);
        m.move_active_left();
        assert_eq!(m.iter().copied().collect::<Vec<_>>(), vec![0, 2, 1]);
        assert_eq!(m.active(), Some(&2));
        m.move_active_left();
        m.move_active_left();
        assert_eq!(m.iter().copied().collect::<Vec<_>>(), vec![2, 0, 1]);
        m.move_active_right();
        assert_eq!(m.iter().copied().collect::<Vec<_>>(), vec![0, 2, 1]);
    }

    fn order(m: &TabModel<usize>) -> Vec<usize> {
        m.iter().copied().collect()
    }

    #[test]
    fn move_to_keeps_active_tab_identity() {
        let mut m = model(5); // [0,1,2,3,4], active 4
        m.select(2);
        assert_eq!(m.move_to(0, 3), Some(3));
        assert_eq!(order(&m), vec![1, 2, 3, 0, 4]);
        assert_eq!(m.active(), Some(&2));
        assert_eq!(m.move_to(4, 0), Some(0));
        assert_eq!(order(&m), vec![4, 1, 2, 3, 0]);
        assert_eq!(m.active(), Some(&2));
        assert_eq!(m.move_to(2, 2), Some(2));
        assert_eq!(m.move_to(9, 0), None);
        // Moving the active tab itself.
        m.select(1);
        m.move_to(1, 4);
        assert_eq!(m.active(), Some(&1));
        assert_eq!(m.active_index(), Some(4));
    }

    #[test]
    fn drop_target_converts_gap_slots() {
        let m = model(4);
        // Dragging tab 0 into the gap before tab 3 lands it at index 2.
        assert_eq!(m.drop_target(0, 3), 2);
        assert_eq!(m.drop_target(3, 0), 0);
        assert_eq!(m.drop_target(1, 1), 1);
        assert_eq!(m.drop_target(1, 4), 3);
    }

    #[test]
    fn pinning_groups_tabs_at_the_front() {
        let mut m = model(5);
        m.select(3);
        assert_eq!(m.set_pinned(3, true), Some(0));
        assert_eq!(order(&m), vec![3, 0, 1, 2, 4]);
        assert_eq!(m.active(), Some(&3));
        assert_eq!(m.set_pinned(4, true), Some(1));
        assert_eq!(order(&m), vec![3, 4, 0, 1, 2]);
        assert_eq!(m.pinned_count(), 2);
        assert!(m.is_pinned(1) && !m.is_pinned(2));
        // Re-pinning is a no-op.
        assert_eq!(m.set_pinned(0, true), Some(0));
        assert_eq!(m.pinned_count(), 2);
        // Unpin the first: it becomes the first unpinned tab.
        assert_eq!(m.set_pinned(0, false), Some(1));
        assert_eq!(order(&m), vec![4, 3, 0, 1, 2]);
        assert_eq!(m.pinned_count(), 1);
        assert_eq!(m.active(), Some(&3));
    }

    #[test]
    fn pin_changes_and_clamped_drags_keep_active_and_last_tabs() {
        let mut m = model(8);
        for i in 0..4 {
            assert_eq!(m.set_pinned(i, true), Some(i));
        }
        m.select(3);
        m.select(4);
        assert_eq!(m.set_pinned(0, false), Some(3));
        assert_eq!(m.set_pinned(7, true), Some(3));
        assert_eq!(m.pinned_count(), 4);
        assert_eq!(order(&m), [1, 2, 3, 7, 0, 4, 5, 6]);
        assert_eq!(m.active(), Some(&4));
        assert_eq!(m.move_to(2, 7), Some(3));
        assert_eq!(m.move_to(5, 0), Some(4));
        assert_eq!(order(&m), [1, 2, 7, 3, 4, 0, 5, 6]);
        assert_eq!(m.active(), Some(&4));
        assert!(m.toggle_last());
        assert_eq!(m.active(), Some(&3));
        assert_eq!(m.set_pinned(3, false), Some(3));
        assert_eq!(m.pinned_count(), 3);
        assert!(m.toggle_last());
        assert_eq!(m.active(), Some(&4));
    }

    #[test]
    fn drags_stay_inside_their_zone() {
        let mut m = model(5);
        m.set_pinned(2, true);
        m.set_pinned(3, true); // [2,3,0,1,4]
        assert_eq!(m.move_to(4, 0), Some(2));
        assert_eq!(order(&m), vec![2, 3, 4, 0, 1]);
        assert_eq!(m.move_to(0, 4), Some(1));
        assert_eq!(order(&m), vec![3, 2, 4, 0, 1]);
        assert_eq!(m.zone(0), 0..2);
        assert_eq!(m.zone(3), 2..5);
        // Keyboard moves respect zones too.
        m.select(2);
        m.move_active_left();
        assert_eq!(m.active_index(), Some(2));
    }

    #[test]
    fn open_never_inserts_into_pinned_group_and_close_shrinks_it() {
        let mut m = model(3);
        m.set_pinned(2, true); // [2,0,1]
        m.select(0);
        m.open(7);
        assert_eq!(order(&m), vec![2, 7, 0, 1]);
        assert_eq!(m.pinned_count(), 1);
        m.close(0);
        assert_eq!(m.pinned_count(), 0);
        assert_eq!(order(&m), vec![7, 0, 1]);
    }
}
