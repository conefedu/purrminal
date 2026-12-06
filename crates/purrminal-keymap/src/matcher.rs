//! Incremental multi-stroke matcher, mirroring Tabby's `matchActiveHotkey`:
//! the longest bound sequence that ends with the current stroke wins, and a
//! stroke that is a strict prefix of some binding is held as pending.
use crate::{KeySequence, Keymap, Keystroke};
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

pub struct Matcher {
    keymap: Keymap,
    pending: Vec<Keystroke>,
    last: Option<Instant>,
    /// Pending strokes older than this are discarded (Tabby uses ~2s).
    pub timeout: Duration,
}

impl Matcher {
    pub fn new(keymap: Keymap) -> Self {
        Self {
            keymap,
            pending: vec![],
            last: None,
            timeout: Duration::from_secs(2),
        }
    }

    pub fn keymap(&self) -> &Keymap {
        &self.keymap
    }

    pub fn set_keymap(&mut self, keymap: Keymap) {
        self.keymap = keymap;
        self.reset();
    }

    pub fn reset(&mut self) {
        self.pending.clear();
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
            self.pending.clear();
        }
        self.last = Some(now);
        self.pending.push(stroke);

        // Try the full pending buffer, then progressively shorter suffixes.
        for start in 0..self.pending.len() {
            let tail = &self.pending[start..];
            let mut exact: Option<(&str, usize)> = None;
            let mut longer = false;
            for (action, seqs) in &self.keymap.bindings {
                for seq in seqs {
                    if seq.0 == tail {
                        if exact.is_none() {
                            exact = Some((action, seq.0.len()));
                        }
                    } else if seq.0.len() > tail.len() && seq.starts_with(tail) {
                        longer = true;
                    }
                }
            }
            if longer {
                self.pending.drain(..start);
                return MatchResult::Pending;
            }
            if let Some((action, _)) = exact {
                let a = action.to_string();
                self.reset();
                return MatchResult::Action(a);
            }
        }
        self.reset();
        MatchResult::NoMatch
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
    fn pending_times_out() {
        let mut m = Matcher::new(km());
        let t0 = Instant::now();
        assert_eq!(m.push_at(k("Ctrl-K"), t0), MatchResult::Pending);
        let later = t0 + Duration::from_secs(5);
        assert_eq!(m.push_at(k("Ctrl-S"), later), MatchResult::NoMatch);
    }
}
