//! A single-line draft with UTF-8 cursor and platform IME ranges.
use gpui::{AnyElement, Div, ParentElement as _, Styled as _, div, px, rgb};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation as _;

use crate::terminal_ime::{Composition, byte_at_utf16, valid_range};

pub(crate) struct Entry {
    text: String,
    anchor: usize,
    caret: usize,
    max_bytes: usize,
    pub composition: Composition,
}

impl Default for Entry {
    fn default() -> Self { Self::new(String::new()) }
}

impl Entry {
    pub fn new(text: String) -> Self { Self::with_limit(text, 2048) }

    pub fn with_limit(text: String, max_bytes: usize) -> Self {
        let end = text.len();
        Self { text, anchor: end, caret: end, max_bytes, composition: Composition::default() }
    }

    pub fn text(&self) -> &str { &self.text }

    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    pub fn copyable_selection(&self) -> Option<&str> {
        if self.composition.active() { return None; }
        self.text.get(self.selection()).filter(|text| !text.is_empty())
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.text.len();
    }

    pub fn move_to(&mut self, key: &str, extend: bool) {
        let range = self.selection();
        self.caret = match key {
            "home" => 0,
            "end" => self.text.len(),
            "left" if !extend && !range.is_empty() => range.start,
            "right" if !extend && !range.is_empty() => range.end,
            // Segment the complete committed string. A platform edit may leave
            // the caret inside a cluster, where either slice would lose context.
            "left" => self.text.grapheme_indices(true).rfind(|(i, _)| *i < self.caret)
                .map_or(0, |(i, _)| i),
            "right" => self.text.grapheme_indices(true).find(|(i, _)| *i > self.caret)
                .map_or(self.text.len(), |(i, _)| i),
            _ => self.caret,
        };
        if !extend { self.anchor = self.caret; }
    }

    /// Keyboard deletion uses the same visible character boundaries as arrow movement.
    pub fn delete(&mut self, forward: bool) -> bool {
        if self.composition.active() { return false; }
        let mut range = self.selection();
        if range.is_empty() {
            if (forward && self.caret == self.text.len()) || (!forward && self.caret == 0) {
                return false;
            }
            // Use the complete string, not a prefix/suffix: a platform edit
            // can leave the caret between scalars of a newly formed grapheme.
            let mut clusters = self.text.grapheme_indices(true);
            let adjacent = if forward {
                clusters.find(|(i, g)| i + g.len() > self.caret)
            } else {
                clusters.rfind(|(i, _)| *i < self.caret)
            };
            let Some((start, grapheme)) = adjacent else { return false };
            range = start..start + grapheme.len();
        }
        self.replace(range, "")
    }

    pub fn insert(&mut self, text: &str) -> bool { self.replace(self.selection(), text) }

    fn replace(&mut self, range: Range<usize>, text: &str) -> bool {
        let Some(old) = self.text.get(range.clone()) else { return false; };
        if text.chars().any(char::is_control) || self.text.len() - old.len() + text.len() > self.max_bytes {
            return false;
        }
        let end = range.start + text.len();
        self.text.replace_range(range, text);
        self.anchor = end;
        self.caret = end;
        true
    }

    pub fn presented(&self) -> String {
        if !self.composition.active() { return self.text.clone(); }
        let range = self.selection();
        format!("{}{}{}", &self.text[..range.start], self.composition.text(), &self.text[range.end..])
    }

    pub fn selected_utf16(&self) -> (Range<usize>, bool) {
        let range = self.selection();
        let start = self.text[..range.start].encode_utf16().count();
        if self.composition.active() {
            let marked = self.composition.selection();
            (start + marked.start..start + marked.end, false)
        } else {
            (start..self.text[..range.end].encode_utf16().count(), self.caret < self.anchor)
        }
    }

    pub fn marked_utf16(&self) -> Option<Range<usize>> {
        let start = self.text[..self.selection().start].encode_utf16().count();
        self.composition.marked_range().map(|m| start..start + m.end)
    }

    pub fn commit(&mut self, utf16: Option<Range<usize>>, text: &str) {
        let was_marked = self.composition.clear();
        let range = match utf16 {
            Some(range) if !was_marked => {
                let range = valid_range(&self.text, range);
                byte_at_utf16(&self.text, range.start).0..byte_at_utf16(&self.text, range.end).0
            }
            _ => self.selection(),
        };
        self.replace(range, text);
    }
}

/// Paint the editable run; its container owns focus, sizing, and placeholder.
#[cfg(feature = "settings-ui")]
pub(crate) fn entry_run(entry: &Entry, accent: u32, selection_bg: u32, caret_height: f32) -> Div {
    entry_run_at(entry, accent, selection_bg, caret_height, None)
}

/// Anchor the IME to the same laid-out boundary that paints the caret, selection,
/// or marked text rather than estimating the width of the committed prefix.
pub(crate) fn entry_run_at(
    entry: &Entry, accent: u32, selection_bg: u32, caret_height: f32,
    anchor: Option<AnyElement>,
) -> Div {
    let text = entry.text();
    let selection = entry.selection();
    let marked = entry.composition.text();
    let selected = &text[selection.clone()];
    let insertion = if !marked.is_empty() {
        div().truncate().text_color(rgb(accent)).child(marked.to_owned())
    } else if selected.is_empty() {
        div().w(px(1.)).h(px(caret_height)).bg(rgb(accent))
    } else {
        div().truncate().bg(rgb(selection_bg)).child(selected.to_owned())
    };
    let insertion = if let Some(anchor) = anchor {
        insertion.relative().child(anchor)
    } else {
        insertion
    };
    div().flex().items_center().min_w_0().overflow_hidden()
        .child(div().truncate().child(text[..selection.start].to_owned()))
        .child(insertion)
        .child(div().truncate().child(text[selection.end..].to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn boundary_delete_reports_only_actual_utf8_edits() {
        let mut e = Entry::default();
        assert!(!e.delete(false));
        assert!(!e.delete(true));
        let mut e = Entry::new("中🙂".into());
        assert!(!e.delete(true));
        assert_eq!(e.selection(), 7..7);
        e.move_to("home", false);
        assert!(!e.delete(false));
        assert_eq!(e.selection(), 0..0);
        assert!(e.delete(true));
        assert_eq!(e.text(), "🙂");
        e.move_to("end", false);
        e.move_to("left", true);
        assert!(e.delete(false));
        assert_eq!(e.text(), "");
        assert_eq!(e.selection(), 0..0);
    }

    #[test]
    fn search_deletes_one_visible_character_in_either_direction() {
        for cluster in ["e\u{301}", "🇨🇳", "👩🏽‍💻", "1\u{fe0f}\u{20e3}", "한", "中"] {
            for forward in [false, true] {
                let mut e = Entry::new(format!("A{cluster}中"));
                e.move_to(if forward { "home" } else { "end" }, false);
                e.move_to(if forward { "right" } else { "left" }, false);
                assert!(e.delete(forward));
                assert_eq!(e.text(), "A中", "{cluster:?}, forward={forward}");
                assert_eq!(e.selection(), 1..1);
                assert_eq!(e.selected_utf16(), (1..1, false));
            }
            let mut only = Entry::new(cluster.into());
            assert!(only.delete(false));
            assert!(!only.delete(false));
            assert_eq!(only.text(), "");
            only.insert(cluster);
            only.move_to("home", false);
            assert!(only.delete(true));
            assert!(!only.delete(true));
            assert_eq!(only.text(), "");
        }
    }

    #[test]
    fn deletion_respects_a_platform_caret_inside_a_visible_character() {
        for forward in [false, true] {
            let mut e = Entry::new("🇨🇳!".into());
            // Insert a regional indicator: the collapsed UTF-16 caret is now
            // between the two indicators of the *new* first flag.
            e.commit(Some(0..0), "🇦");
            assert_eq!(e.selected_utf16(), (2..2, false));
            assert!(e.delete(forward));
            assert_eq!(e.text(), "🇳!");
            assert_eq!(e.selection(), 0..0);
        }

        // Native replacement requests still use their explicit UTF-16 ranges,
        // not the larger cluster used for an unselected keyboard deletion.
        let mut e = Entry::new("e\u{301}!".into());
        e.commit(Some(1..2), "");
        assert_eq!(e.text(), "e!");
        assert_eq!(e.selected_utf16(), (1..1, false));
    }

    #[test]
    fn deletion_preserves_preedit_and_replaces_an_explicit_selection_exactly() {
        for forward in [false, true] {
            let mut e = Entry::new("a🇨🇳中b".into());
            e.move_to("left", false);
            e.move_to("left", true);
            e.move_to("left", true);
            assert_eq!(e.copyable_selection(), Some("🇨🇳中"));
            e.composition.mark("拼", None);
            assert!(!e.delete(forward));
            assert_eq!(e.presented(), "a拼b");
            assert_eq!(e.text(), "a🇨🇳中b");
            e.composition.clear();
            assert!(e.delete(forward));
            assert_eq!(e.text(), "ab");
            assert_eq!(e.selection(), 1..1);
        }
    }

    #[test]
    fn clipboard_selection_is_committed_nonempty_and_unicode_exact() {
        let mut e = Entry::new("A中🙂B".into());
        assert_eq!(e.copyable_selection(), None);
        for _ in 0..3 { e.move_to("left", true); }
        assert_eq!(e.copyable_selection(), Some("中🙂B"));
        e.composition.mark("候选", None);
        assert_eq!(e.copyable_selection(), None);
        e.composition.clear();
        assert_eq!(e.copyable_selection(), Some("中🙂B"));
    }

    #[test]
    fn keyboard_selection_keeps_visible_graphemes_without_normalizing() {
        for cluster in ["e\u{301}", "👩‍💻", "🇨🇳", "1\u{fe0f}\u{20e3}", "中"] {
            let mut e = Entry::new(format!("Z{cluster}"));
            e.move_to("left", true);
            assert_eq!(e.copyable_selection(), Some(cluster));
            assert_eq!(e.selected_utf16(), (1..1 + cluster.encode_utf16().count(), true));
            e.move_to("left", false);
            assert_eq!(e.selection(), 1..1);
            e.move_to("right", true);
            assert_eq!(e.copyable_selection(), Some(cluster));
            e.move_to("right", false);
            assert_eq!(e.selection(), e.text().len()..e.text().len());
        }
    }

    #[test]
    fn keyboard_uses_full_context_after_platform_edit_inside_a_cluster() {
        let mut e = Entry::new("🇨🇳!".into());
        // Inserting an indicator before an existing indicator makes them a pair.
        e.commit(Some(0..0), "🇦");
        assert_eq!(e.text(), "🇦🇨🇳!");
        assert_eq!(e.selected_utf16(), (2..2, false));
        e.move_to("right", false);
        assert_eq!(e.selected_utf16(), (4..4, false));
        e.move_to("left", false);
        assert_eq!(e.selected_utf16(), (0..0, false));

        // Keyboard deletion removes the same flag that navigation crossed.
        e.move_to("right", false);
        assert!(e.delete(false));
        assert_eq!(e.text(), "🇳!");
        // Native replacement still addresses the remaining scalar in UTF-16.
        e.commit(Some(0..2), "👩");
        assert_eq!(e.text(), "👩!");
    }

    #[test]
    fn unicode_cursor_selection_and_ime_never_edit_uncommitted_text() {
        let mut e = Entry::new("A中🙂B".into());
        e.move_to("left", false);
        e.move_to("left", true);
        assert_eq!(e.selected_utf16(), (2..4, true));
        e.composition.mark("你好", None);
        assert_eq!(e.text(), "A中🙂B");
        assert_eq!(e.presented(), "A中你好B");
        e.composition.clear();
        assert_eq!(e.presented(), "A中🙂B");
        e.commit(None, "x");
        assert_eq!(e.text(), "A中xB");
        assert!(!e.insert("a\nb"));
        e.delete(true);
        assert_eq!(e.text(), "A中x");
    }
}
