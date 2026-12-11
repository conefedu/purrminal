//! Composition is view-local. Only a committed, non-control string is sent to the PTY.
use std::ops::Range;

#[derive(Default)]
pub(crate) struct Composition {
    marked: String,
    selection: Range<usize>,
}

impl Composition {
    pub fn text(&self) -> &str {
        &self.marked
    }

    pub fn active(&self) -> bool {
        !self.marked.is_empty()
    }

    pub fn marked_range(&self) -> Option<Range<usize>> {
        self.active().then(|| 0..self.marked.encode_utf16().count())
    }

    pub fn selection(&self) -> Range<usize> {
        self.selection.clone()
    }

    pub fn text_for_range(&self, range: Range<usize>) -> Option<(String, Range<usize>)> {
        let (bytes, adjusted) = mapped_range(&self.marked, range);
        Some((self.marked.get(bytes)?.to_owned(), adjusted))
    }

    pub fn mark(&mut self, text: &str, selected: Option<Range<usize>>) {
        if text.chars().any(char::is_control) {
            self.clear();
            return;
        }
        self.marked.clear();
        self.marked.push_str(text);
        self.selection = match selected {
            Some(range) => valid_range(text, range),
            None => {
                let end = text.encode_utf16().count();
                end..end
            }
        };
    }

    pub fn clear(&mut self) -> bool {
        let active = self.active();
        self.marked.clear();
        self.selection = 0..0;
        active
    }

    pub fn commit<'a>(&mut self, text: &'a str) -> Option<&'a [u8]> {
        self.clear();
        (!text.is_empty() && !text.chars().any(char::is_control)).then(|| text.as_bytes())
    }
}

pub(crate) fn byte_at_utf16(text: &str, index: usize) -> (usize, usize) {
    let mut units = 0;
    for (byte, c) in text.char_indices() {
        if units + c.len_utf16() > index {
            return (byte, units);
        }
        units += c.len_utf16();
    }
    (text.len(), units)
}

/// Convert both endpoints without scanning the prefix twice. The end is
/// measured from the snapped start, not the requested start: an index inside
/// a surrogate pair must round down, and a reversed range must stay empty.
fn mapped_range(text: &str, range: Range<usize>) -> (Range<usize>, Range<usize>) {
    let (byte, unit) = byte_at_utf16(text, range.start);
    let (more_bytes, more_units) = byte_at_utf16(&text[byte..], range.end.saturating_sub(unit));
    (byte..byte + more_bytes, unit..unit + more_units)
}

pub(crate) fn valid_range(text: &str, range: Range<usize>) -> Range<usize> {
    mapped_range(text, range).1
}

/// Windows GPUI produces WM_CHAR / IME updates only for unhandled keys.
/// Preserve established direct routing for terminal chords and the other backends.
pub(crate) fn defer_key_to_platform(
    windows: bool,
    marked: bool,
    shortcut_modifier: bool,
    key: &str,
    text: Option<&str>,
) -> bool {
    marked
        || (windows
            && !shortcut_modifier
            && (key == "space"
                || text.is_some_and(|s| !s.is_empty() && !s.chars().any(char::is_control))
                || (key.chars().count() == 1 && !key.chars().any(char::is_control))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeat_preedit_cancel_and_commit_are_distinct() {
        let mut c = Composition::default();
        c.mark("zhong", None);
        c.mark("中文", Some(1..2));
        assert_eq!(c.marked_range(), Some(0..2));
        assert_eq!(c.selection(), 1..2);
        assert_eq!(c.text_for_range(1..2), Some(("文".into(), 1..2)));
        assert_eq!(c.commit(""), None);
        assert!(!c.active());
        c.mark("zai", None);
        assert_eq!(c.commit("再见"), Some("再见".as_bytes()));
        assert_eq!(c.text(), "");
        assert_eq!(c.selection(), 0..0);
    }

    #[test]
    fn utf16_ranges_clamp_to_actual_codepoint_boundaries() {
        let mut c = Composition::default();
        c.mark("中🙂文", Some(2..100));
        assert_eq!(c.marked_range(), Some(0..4));
        assert_eq!(c.selection(), 1..4);
        assert_eq!(c.text_for_range(2..3), Some(("🙂".into(), 1..3)));
    }

    #[test]
    fn marked_reads_and_selections_agree_with_scalar_boundaries() {
        for text in ["", "ni", "中文", "🙂a🚀", "e\u{301}中", "👩🏽‍💻"] {
            // Enumerate valid byte / UTF-16 offsets independently of the lookup.
            let mut bounds = vec![(0, 0)];
            for ch in text.chars() {
                let &(byte, unit) = bounds.last().unwrap();
                bounds.push((byte + ch.len_utf8(), unit + ch.len_utf16()));
            }
            let total = bounds.last().unwrap().1;
            let indices: Vec<_> = (0..=total + 2).chain([usize::MAX]).collect();
            let mut c = Composition::default();
            c.mark(text, None);
            assert_eq!(c.selection(), total..total);
            for &start in &indices {
                for &end in &indices {
                    let snap = |index| *bounds.iter().rev().find(|(_, unit)| *unit <= index).unwrap();
                    let (first_byte, first_unit) = snap(start);
                    let (last_byte, last_unit) = snap(end.max(start));
                    let expected = first_unit..last_unit;
                    let range = start..end;
                    c.mark(text, Some(range.clone()));
                    assert_eq!(c.selection(), expected);
                    assert_eq!(c.text_for_range(range),
                        Some((text[first_byte..last_byte].to_owned(), expected)));
                }
            }
        }
    }

    #[test]
    fn pane_state_is_independent_and_terminal_controls_are_not_committed_as_text() {
        let mut left = Composition::default();
        let mut right = Composition::default();
        left.mark("待确认", None);
        assert!(!right.active());
        assert!(left.clear());
        assert_eq!(right.commit("右"), Some("右".as_bytes()));
        assert_eq!(left.commit("\u{1b}"), None);
        assert_eq!(right.commit("\n"), None);
    }

    #[test]
    fn windows_plain_keys_use_platform_while_terminal_keys_keep_existing_route() {
        assert!(defer_key_to_platform(true, false, false, "a", Some("a")));
        assert!(defer_key_to_platform(true, false, false, "space", None));
        assert!(defer_key_to_platform(true, false, false, "'", None));
        assert!(!defer_key_to_platform(true, false, true, "c", Some("c")));
        assert!(!defer_key_to_platform(true, false, false, "enter", None));
        assert!(!defer_key_to_platform(true, false, false, "left", None));
        assert!(!defer_key_to_platform(false, false, false, "a", Some("a")));
        assert!(defer_key_to_platform(false, true, false, "enter", None));
        assert!(defer_key_to_platform(true, true, false, "escape", None));
    }
}
