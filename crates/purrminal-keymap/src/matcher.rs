//! Incremental multi-stroke matcher, mirroring Tabby's `matchActiveHotkey`:
//! the longest bound sequence that ends with the current stroke wins, and a
//! stroke that is a strict prefix of some binding is held as pending.
use crate::{KeySequence, Keymap, Keystroke};
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MatchResult {
    /// The strokes so far fully match this action.
    Action(String),
    /// The strokes are a prefix of at least one longer binding; wait.
    Pending,
    /// Nothing matches; pass the key through to the terminal.
    NoMatch,
}

/// The original keymap remains available to the editor. Only rebuild this
/// prefix index when bindings change, never on an ordinary terminal keypress.
#[derive(Default)]
struct Prefix {
    next: HashMap<Keystroke, usize>,
    action: Option<String>,
}

fn index(keymap: &Keymap) -> Vec<Prefix> {
    // Flat storage also avoids recursive drops for unusually long user chords.
    let mut nodes = vec![Prefix::default()];
    for (action, sequences) in &keymap.bindings {
        for sequence in sequences.iter().filter(|seq| !seq.0.is_empty()) {
            let mut at = 0;
            for stroke in &sequence.0 {
                at = if let Some(&existing) = nodes[at].next.get(stroke) {
                    existing
                } else {
                    let child = nodes.len();
                    nodes[at].next.insert(stroke.clone(), child);
                    nodes.push(Prefix::default());
                    child
                };
            }
            // BTreeMap action order breaks exact ties, as in the linear scan.
            nodes[at].action.get_or_insert_with(|| action.clone());
        }
    }
    nodes
}

pub struct Matcher {
    keymap: Keymap,
    prefixes: Vec<Prefix>,
    /// Index of the current pending path, or zero (the root) after reset.
    at: usize,
    pending: Vec<Keystroke>,
    last: Option<Instant>,
    /// Pending strokes older than this are discarded (Tabby uses ~2s).
    pub timeout: Duration,
}

impl Matcher {
    pub fn new(keymap: Keymap) -> Self {
        Self {
            prefixes: index(&keymap),
            keymap,
            at: 0,
            pending: vec![],
            last: None,
            timeout: Duration::from_secs(2),
        }
    }

    pub fn keymap(&self) -> &Keymap {
        &self.keymap
    }

    /// First binding, in configured order, that dispatches this action from
    /// an idle matcher. Duplicate losers and prefixes held for a longer chord
    /// are not usable shortcuts. Reading the hint never consumes live input.
    pub fn first_reachable_binding(&self, action: &str) -> Option<&KeySequence> {
        self.keymap.get(action).iter().find(|seq| {
            let at = seq.0.iter().try_fold(0, |at, key| {
                self.prefixes[at].next.get(key).copied()
            });
            at.is_some_and(|at| {
                let node = &self.prefixes[at];
                node.next.is_empty() && node.action.as_deref() == Some(action)
            })
        })
    }

    pub fn set_keymap(&mut self, keymap: Keymap) {
        self.prefixes = index(&keymap);
        self.keymap = keymap;
        self.reset();
    }

    pub fn reset(&mut self) {
        self.pending.clear();
        self.at = 0;
        self.last = None;
    }

    pub fn pending(&self) -> &[Keystroke] {
        &self.pending
    }

    pub fn push(&mut self, stroke: Keystroke) -> MatchResult {
        self.push_at(stroke, Instant::now())
    }

    pub fn push_at(&mut self, stroke: Keystroke, now: Instant) -> MatchResult {
        if self
            .last
            .is_some_and(|t| now.duration_since(t) > self.timeout)
        {
            self.reset();
        }
        let extension = self.prefixes[self.at].next.get(&stroke).copied();
        self.pending.push(stroke);

        // One edge decides an ordinary keypress or a valid continuation. A
        // broken chord must still try suffixes in longest-first order.
        let found = extension.map(|node| (0, node)).or_else(|| {
            (1..self.pending.len()).find_map(|start| {
                self.pending[start..].iter()
                    .try_fold(0, |at, stroke| self.prefixes[at].next.get(stroke).copied())
                    .map(|node| (start, node))
            })
        });
        let result = if let Some((start, node)) = found {
            let prefix = &self.prefixes[node];
            if !prefix.next.is_empty() {
                // A longer binding holds its prefix even when it is also exact.
                if start != 0 { self.pending.drain(..start); }
                self.at = node;
                self.last = Some(now);
                return MatchResult::Pending;
            }
            MatchResult::Action(prefix.action.as_ref().expect("non-root leaf is bound").clone())
        } else {
            MatchResult::NoMatch
        };
        self.reset();
        result
    }

    /// Convenience for tests and scripted input.
    pub fn feed(&mut self, seq: &KeySequence) -> MatchResult {
        let mut r = MatchResult::NoMatch;
        for k in &seq.0 {
            r = self.push(k.clone());
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(s: &str) -> Keystroke {
        Keystroke::parse(s).unwrap()
    }

    fn km() -> Keymap {
        let mut m = Keymap::new();
        m.bind("copy", KeySequence::parse("Ctrl-Shift-C").unwrap());
        m.bind("save", KeySequence::parse("Ctrl-K Ctrl-S").unwrap());
        m.bind("split", KeySequence::parse("Ctrl-K Ctrl-K Ctrl-D").unwrap());
        m
    }

    #[test]
    fn single_and_chords() {
        let mut m = Matcher::new(km());
        assert_eq!(
            m.push(k("Ctrl-Shift-C")),
            MatchResult::Action("copy".into())
        );
        assert_eq!(m.push(k("Ctrl-K")), MatchResult::Pending);
        assert_eq!(m.push(k("Ctrl-S")), MatchResult::Action("save".into()));
        assert_eq!(m.push(k("A")), MatchResult::NoMatch);
        assert_eq!(
            m.feed(&KeySequence::parse("Ctrl-K Ctrl-K Ctrl-D").unwrap()),
            MatchResult::Action("split".into())
        );
    }

    #[test]
    fn broken_chord_falls_back_to_suffix() {
        let mut m = Matcher::new(km());
        assert_eq!(m.push(k("Ctrl-K")), MatchResult::Pending);
        assert_eq!(
            m.push(k("Ctrl-Shift-C")),
            MatchResult::Action("copy".into())
        );
        assert!(m.pending().is_empty());
    }

    #[test]
    fn shortcut_hint_uses_the_first_reachable_sequence_without_touching_a_pending_chord() {
        let seq = |s: &str| KeySequence::parse(s).unwrap();
        let mut map = Keymap::new();
        map.bind("copy", seq("F3"));
        map.bind("other", seq("F4 F5"));
        // F3 belongs to copy by the normal tie break; F4 alone stays pending.
        map.set("search", vec![seq("F3"), seq("F4"), seq("F7 F8"), seq("F9")]);
        let mut m = Matcher::new(map);
        assert_eq!(m.push(k("F7")), MatchResult::Pending);
        assert_eq!(m.first_reachable_binding("search"), Some(&seq("F7 F8")));
        assert_eq!(m.first_reachable_binding("copy"), Some(&seq("F3")));
        assert_eq!(m.first_reachable_binding("absent"), None);
        assert_eq!(m.pending(), &[k("F7")]);
        assert_eq!(m.push(k("F8")), MatchResult::Action("search".into()));

        let mut new_map = m.keymap().clone();
        new_map.set("search", vec![seq("F3"), seq("F4")]);
        m.set_keymap(new_map);
        assert_eq!(m.first_reachable_binding("search"), None);
        assert_eq!(m.feed(&seq("F3")), MatchResult::Action("copy".into()));
        assert_eq!(m.feed(&seq("F4")), MatchResult::Pending);
        assert_eq!(m.push(k("F5")), MatchResult::Action("other".into()));
    }

    #[test]
    fn pending_times_out() {
        let mut m = Matcher::new(km());
        let t0 = Instant::now();
        assert_eq!(m.push_at(k("Ctrl-K"), t0), MatchResult::Pending);
        let later = t0 + Duration::from_secs(5);
        assert_eq!(m.push_at(k("Ctrl-S"), later), MatchResult::NoMatch);
    }
}
