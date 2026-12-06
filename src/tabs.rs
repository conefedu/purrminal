//! Tab model (ordering, active tab, MRU-free next/prev with wraparound), modelled after
//! Tabby's `AppService` tab handling. Generic so it can be unit-tested without GPUI.

#[derive(Debug, Clone)]
pub struct TabModel<T> {
    tabs: Vec<T>,
    active: usize,
    /// Tabby `appearance.cycleTabs`: wrap around at the ends.
    pub cycle: bool,
}

impl<T> Default for TabModel<T> {
    fn default() -> Self {
        Self { tabs: Vec::new(), active: 0, cycle: true }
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
    pub fn open(&mut self, tab: T) -> usize {
        let at = if self.tabs.is_empty() { 0 } else { self.active + 1 };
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
            self.active = i;
            true
        } else {
            false
        }
    }

    pub fn next(&mut self) {
        let n = self.tabs.len();
        if n == 0 {
            return;
        }
        if self.active + 1 < n {
            self.active += 1;
        } else if self.cycle {
            self.active = 0;
        }
    }

    pub fn previous(&mut self) {
        let n = self.tabs.len();
        if n == 0 {
            return;
        }
        if self.active > 0 {
            self.active -= 1;
        } else if self.cycle {
            self.active = n - 1;
        }
    }

    pub fn move_active_left(&mut self) {
        if self.active > 0 {
            self.tabs.swap(self.active, self.active - 1);
            self.active -= 1;
        }
    }

    pub fn move_active_right(&mut self) {
        if self.active + 1 < self.tabs.len() {
            self.tabs.swap(self.active, self.active + 1);
            self.active += 1;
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
        m.cycle = false;
        m.next();
        assert_eq!(m.active_index(), Some(2));
        m.select(0);
        m.previous();
        assert_eq!(m.active_index(), Some(0));
        assert!(!m.select(7));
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
}
