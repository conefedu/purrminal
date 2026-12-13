//! One-shot local clipboard authorization, separate from visual selection.
use std::{cell::Cell, rc::Rc};

use alacritty_terminal::{
    grid::Dimensions, index::{Column, Line, Point}, selection::SelectionType,
    term::{Term, cell::Flags},
};
use gpui::{Bounds, IntoElement, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, Modifiers, Pixels, canvas, prelude::*};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stamp {
    pub revision: u64,
    pub offset: usize,
    pub grid: (usize, usize),
    pub metrics: (Bounds<Pixels>, f32, f32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase { Offered, Confirmed, Moved, Released }

#[derive(Clone, Copy)]
struct Permit { owner: u64, serial: u64, phase: Phase, stamp: Stamp }

#[derive(Default)]
pub(crate) struct CopyDrag {
    supported: bool,
    preferred: Cell<bool>,
    serial: Cell<u64>,
    permit: Cell<Option<Permit>>,
}

impl CopyDrag {
    pub fn for_platform(preferred: bool) -> Self {
        #[cfg(target_os = "linux")]
        let supported = gpui::guess_compositor() == "X11";
        #[cfg(not(target_os = "linux"))]
        let supported = false;
        Self { supported, preferred: Cell::new(preferred), ..Self::default() }
    }

    pub fn capture_layer(self: Rc<Self>) -> impl IntoElement {
        // The full-window paint-only layer precedes terminal listeners. Raw
        // capture also observes a release without any hovered pane.
        canvas(|_, _, _| (), move |_, (), window, _| {
            let down = self.clone();
            window.on_mouse_event(move |_: &MouseDownEvent, phase, _, _| {
                if phase.capture() { down.cancel(); }
            });
            let leaving = self.clone();
            window.on_mouse_event(move |_: &MouseExitEvent, phase, _, _| {
                if phase.capture() { leaving.cancel(); }
            });
            let motion = self.clone();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                if phase.capture() && (ev.pressed_button != Some(MouseButton::Left)
                    || ev.modifiers != Modifiers::default() || cx.has_active_drag()
                    || motion.permit.get().is_some_and(|p| !p.stamp.metrics.0.contains(&ev.position)))
                { motion.cancel(); }
            });
            let release = self.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                if !phase.capture() { return; }
                if ev.button != MouseButton::Left || ev.modifiers != Modifiers::default() || cx.has_active_drag() {
                    release.cancel();
                } else if let Some(serial) = release.note_release() {
                    let state = release.clone();
                    window.defer(cx, move |_, _| state.clear_serial(serial));
                }
            });
        }).absolute().top_0().left_0().size_full()
    }

    pub fn enabled(&self) -> bool { self.supported && self.preferred.get() }

    pub fn set_preference(&self, preferred: bool) {
        self.preferred.set(preferred);
        self.cancel();
    }

    pub fn cancel(&self) { self.permit.set(None); }

    pub fn cancel_owner(&self, owner: u64) {
        if self.permit.get().is_some_and(|p| p.owner == owner) { self.cancel(); }
    }

    pub fn offer(&self, owner: u64, stamp: Stamp) {
        let serial = self.serial.get().wrapping_add(1);
        self.serial.set(serial);
        self.permit.set(Some(Permit { owner, stamp, serial, phase: Phase::Offered }));
    }

    pub fn confirm(&self, owner: u64) {
        if let Some(mut p) = self.permit.get() && p.owner == owner && p.phase == Phase::Offered {
            p.phase = Phase::Confirmed;
            self.permit.set(Some(p));
        }
    }

    pub fn mark_moved(&self, owner: u64) {
        if let Some(mut p) = self.permit.get() && p.owner == owner && p.phase == Phase::Confirmed {
            p.phase = Phase::Moved;
            self.permit.set(Some(p));
        }
    }

    // Workspace capture witnesses a physical release; it cannot write.
    pub fn note_release(&self) -> Option<u64> {
        let mut p = self.permit.get()?;
        if p.phase != Phase::Moved {
            self.cancel();
            return None;
        }
        p.phase = Phase::Released;
        self.permit.set(Some(p));
        Some(p.serial)
    }

    pub fn clear_serial(&self, serial: u64) {
        if self.permit.get().is_some_and(|p| p.serial == serial) { self.cancel(); }
    }

    pub fn consume(&self, owner: u64) -> Option<Stamp> {
        let p = self.permit.get()?;
        if owner != p.owner || p.phase != Phase::Released { return None; }
        self.cancel();
        Some(p.stamp)
    }
}

/// Alacritty 0.26 reads the previous row if serialization ends on wrap padding.
/// Extend only a genuine soft wrap to its visible wide glyph, never a stale pad.
fn serialization_end<T>(term: &Term<T>, end: Point, next_block_start: Option<Column>) -> Option<Point> {
    if end.column != term.last_column() { return Some(end); }
    let pad = term.grid()[end].flags;
    if !pad.contains(Flags::LEADING_WIDE_CHAR_SPACER) { return Some(end); }
    if term.columns() < 2 { return None; }
    // Full-width blocks directly select the next row’s first cell.
    if next_block_start == Some(Column(0)) { return Some(Point::new(end.line, end.column - 1)); }

    let shape = Flags::HIDDEN | Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
    if end.line >= term.bottommost_line() || !pad.contains(Flags::WRAPLINE)
        || pad & shape != Flags::LEADING_WIDE_CHAR_SPACER { return None; }
    let next = end.line + 1i32;
    let row = &term.grid()[next];
    if row[Column(0)].flags & shape != Flags::WIDE_CHAR
        || row[Column(1)].flags & shape != Flags::WIDE_CHAR_SPACER { return None; }
    // Starting on the verified trailing spacer also serializes the primary.
    if next_block_start == Some(Column(1)) { return Some(Point::new(end.line, end.column - 1)); }
    Some(Point::new(next, Column(0)))
}

/// Alacritty copies concealed cells and backs up one column for a trailing
/// spacer. Check the final custom word, including both halves of each glyph.
fn visible_word_span<T>(term: &Term<T>, start: Point, end: Point) -> Option<()> {
    let shape = Flags::HIDDEN | Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
    let last = term.last_column();
    for line in (start.line.0..=end.line.0).map(Line) {
        let row = &term.grid()[line];
        let first = if line == start.line { start.column } else { Column(0) };
        let finish = if line == end.line { end.column } else { last };
        for col in (first.0..=finish.0).map(Column) {
            let flags = row[col].flags & shape;
            if flags.is_empty() { continue; }
            if flags == Flags::WIDE_CHAR_SPACER {
                let primary = Column(col.0.checked_sub(1)?);
                if row[primary].flags & shape != Flags::WIDE_CHAR { return None; }
            } else if flags == Flags::WIDE_CHAR {
                if col == last || row[col + 1].flags & shape != Flags::WIDE_CHAR_SPACER { return None; }
            } else if flags == Flags::LEADING_WIDE_CHAR_SPACER && col == last && line < end.line {
                serialization_end(term, Point::new(line, col), None)?;
            } else {
                return None;
            }
        }
    }
    Some(())
}

pub(crate) fn explicit_selection_text<T>(term: &Term<T>) -> Option<String> {
    let selection = term.selection.as_ref()?;
    let range = selection.to_range(term)?;
    let (start, end) = (range.start, range.end);
    if start > end || start.line < term.topmost_line() || end.line > term.bottommost_line()
        || start.column >= term.columns() || end.column >= term.columns() { return None; }

    if range.is_block {
        if end.column != term.last_column() { return term.selection_to_string(); }
        let mut text = String::new();
        for line in (start.line.0..=end.line.0).map(Line) {
            let from = Point::new(line, start.column);
            let next_start = (line < end.line).then_some(start.column);
            let to = serialization_end(term, Point::new(line, end.column), next_start)?;
            if line != start.line { text.push('\n'); }
            text.push_str(term.bounds_to_string(from, to).trim_end());
        }
        return Some(text);
    }

    let mut to = serialization_end(term, end, None)?;
    if selection.ty == SelectionType::Semantic
        && !crate::session::same_word_separators(
            term.semantic_escape_chars(), alacritty_terminal::term::SEMANTIC_ESCAPE_CHARS,
        )
    {
        // Semantic search stops on synthetic padding just before a wide delimiter.
        if to.line != end.line && term.semantic_escape_chars().contains(term.grid()[to].c) {
            to = Point::new(end.line, end.column - 1);
            if start > to { return None; }
        }
        visible_word_span(term, start, to)?;
    }
    let mut text = term.bounds_to_string(start, to);
    if selection.ty == SelectionType::Lines { text.push('\n'); }
    Some(text)
}

/// Preflight both the serializer's full-row scan and actual character data
/// before allocating. Auto-copy never truncates or copies concealed cells.
pub(crate) fn bounded_simple_text<T>(term: &Term<T>) -> Option<String> {
    let sel = term.selection.as_ref()?;
    if sel.is_empty() || sel.ty != SelectionType::Simple { return None; }
    let r = sel.to_range(term)?;
    let (start, end) = (r.start, r.end);
    let cols = term.columns();
    if start > end || start.line < term.topmost_line() || end.line > term.bottommost_line()
        || start.column.0 >= cols || end.column.0 >= cols { return None; }
    let end = serialization_end(term, end, None)?;
    let rows = usize::try_from(i64::from(end.line.0) - i64::from(start.line.0) + 1).ok()?;
    if rows.checked_mul(cols)? > 16_384 { return None; }
    let mut bytes = rows.checked_mul(5)?;
    let last = term.last_column();
    for y in start.line.0..=end.line.0 {
        let line = Line(y);
        let first = if line == start.line { start.column } else { Column(0) };
        let finish = if line == end.line { end.column } else { last };
        let cells = &term.grid()[line];
        let start_spacer = cells[first].flags.contains(Flags::WIDE_CHAR_SPACER);
        let first_col = first.0.checked_sub(usize::from(start_spacer))?;
        for col in first_col..=finish.0 {
            let cell = &cells[Column(col)];
            if cell.flags.contains(Flags::HIDDEN) { return None; }
            let chars = 1usize.checked_add(cell.zerowidth().map_or(0, |z| z.len()))?;
            bytes = bytes.checked_add(chars.checked_mul(4)?)?;
            if bytes > 256 * 1024 { return None; }
        }
    }
    let text = term.bounds_to_string(start, end);
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::{CopyDrag, Stamp, bounded_simple_text, explicit_selection_text};
    use alacritty_terminal::{
        event::VoidListener, index::{Column, Line, Point, Side},
        selection::{Selection, SelectionType}, term::{Term, cell::Flags, test::TermSize}, vte::ansi::Processor,
    };

    #[test]
    fn copy_gesture_requires_current_confirmed_motion_and_one_physical_release() {
        let s = Stamp { revision: 1, offset: 0, grid: (6, 4), metrics: Default::default() };
        let drag = CopyDrag::default();
        drag.offer(1, s);
        drag.confirm(2);
        drag.mark_moved(1);
        assert_eq!(drag.note_release(), None);
        for id in [1, 2] {
            drag.offer(id, s);
            drag.confirm(id);
            drag.mark_moved(id);
            assert_eq!(drag.consume(id), None);
            let serial = drag.note_release().unwrap();
            drag.clear_serial(serial.wrapping_sub(1));
            assert_eq!(drag.consume(id + 1), None);
            assert_eq!(drag.consume(id), Some(s));
            assert_eq!(drag.consume(id), None);
        }
        drag.offer(1, s);
        drag.confirm(1);
        drag.mark_moved(1);
        let retired = drag.note_release().unwrap();
        drag.offer(2, s);
        drag.clear_serial(retired);
        drag.confirm(2);
        drag.mark_moved(2);
        assert!(drag.note_release().is_some());
        assert_eq!(drag.consume(2), Some(s));
    }

    fn selected(input: &str, ty: SelectionType, from: (i32, usize), to: (i32, usize)) -> Term<VoidListener> {
        let mut term = Term::new(Default::default(), &TermSize::new(8, 4), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, input.as_bytes());
        let p = |(line, col)| Point::new(Line(line), Column(col));
        let mut sel = Selection::new(ty, p(from), Side::Left);
        sel.update(p(to), Side::Right);
        term.selection = Some(sel);
        term
    }

    #[test]
    fn copy_follows_the_wrap_once_in_both_directions_and_history() {
        let input = "Q\r\nABCDEFG中\u{301}!";
        let mut term = selected(input, SelectionType::Simple, (1, 7), (1, 7));
        assert_eq!(explicit_selection_text(&term).as_deref(), Some("中\u{301}"));
        assert_eq!(bounded_simple_text(&term).as_deref(), Some("中\u{301}"));
        let mut reversed = Selection::new(SelectionType::Simple, Point::new(Line(1), Column(7)), Side::Right);
        reversed.update(Point::new(Line(1), Column(6)), Side::Left);
        term.selection = Some(reversed);
        assert_eq!(explicit_selection_text(&term).as_deref(), Some("G中\u{301}"));
        assert_eq!(bounded_simple_text(&term).as_deref(), Some("G中\u{301}"));
        for end in [(1, 7), (2, 0), (2, 1)] {
            let term = selected(input, SelectionType::Simple, (1, 6), end);
            assert_eq!(explicit_selection_text(&term).as_deref(), Some("G中\u{301}"));
            assert_eq!(bounded_simple_text(&term).as_deref(), Some("G中\u{301}"));
        }
        for (input, y) in [("ABCDEFG中", 0), ("ABCDEFG中\r\nx\r\ny\r\nz", -1)] {
            let term = selected(input, SelectionType::Simple, (y, 7), (y, 7));
            assert_eq!(explicit_selection_text(&term).as_deref(), Some("中"));
            assert_eq!(bounded_simple_text(&term).as_deref(), Some("中"));
        }
    }

    #[test]
    fn semantic_copy_stops_before_wide_separators_even_at_soft_wraps() {
        for (input, y) in [
            ("ABCDEFG中\u{301}XYZ", 0), ("ABCDEFG中\u{301}XYZ\r\nx\r\ny\r\nz", -1),
            ("ABCDEFG\r\n中\u{301}XYZ", 0),
        ] {
            let mut term = selected(input, SelectionType::Semantic, (y, 2), (y, 2));
            term.set_options(alacritty_terminal::term::Config {
                semantic_escape_chars: " 中".into(),
                ..Default::default()
            });
            assert_eq!(explicit_selection_text(&term).as_deref(), Some("ABCDEFG"));
            assert_eq!(bounded_simple_text(&term), None);
            let after = Point::new(Line(y + 1), Column(3));
            term.selection = Some(Selection::new(SelectionType::Semantic, after, Side::Left));
            assert_eq!(explicit_selection_text(&term).as_deref(), Some("XYZ"));
        }
    }

    #[test]
    fn seam_padding_is_not_a_semantic_word_but_does_select_explicitly() {
        for ty in [SelectionType::Simple, SelectionType::Block, SelectionType::Semantic] {
            let mut term = selected("ABCDEFG中\u{301}XYZ", ty, (0, 7), (0, 7));
            term.set_options(alacritty_terminal::term::Config {
                semantic_escape_chars: " 中".into(),
                ..Default::default()
            });
            let expected = if ty == SelectionType::Semantic { "ABCDEFG" } else { "中\u{301}" };
            assert_eq!(explicit_selection_text(&term).as_deref(), Some(expected));
            assert_eq!(bounded_simple_text(&term).as_deref(),
                (ty == SelectionType::Simple).then_some("中\u{301}"));
        }
    }

    #[test]
    fn custom_word_copy_rejects_the_whole_concealed_range() {
        for (input, from, to) in [
            ("abc:\x1b[8mHID\x1b[0m ", (0, 1), (0, 1)),
            ("\x1b[8mHID\x1b[0m:abc ", (0, 5), (0, 5)),
            ("a\x1b[8m中\u{301}\x1b[0mb ", (0, 1), (0, 1)),
            ("(\x1b[8mHID\x1b[0m)", (0, 0), (0, 0)),
            ("a \x1b[8mHID\x1b[0m b", (0, 6), (0, 0)),
            ("ABCDEFG\x1b[8m中\u{301}\x1b[0mX ", (0, 1), (0, 1)),
            ("ABCDEFG中\u{301}\x1b[8mX\x1b[0m \r\n1\r\n2\r\n3", (-1, 1), (-1, 1)),
        ] {
            for separators in [" /", " ()[]{}'\"", " ()[]{}',\"\x60"] {
                let mut term = selected(input, SelectionType::Semantic, from, to);
                term.set_options(alacritty_terminal::term::Config {
                    semantic_escape_chars: separators.into(),
                    ..Default::default()
                });
                assert!(term.selection_to_string().is_some_and(|s| s.contains("HID")
                    || s.contains("中\u{301}") || s.contains('X')));
                assert_eq!(explicit_selection_text(&term), None);
                assert_eq!(bounded_simple_text(&term), None);
            }
        }
    }

    #[test]
    fn custom_word_copy_checks_glyph_expansion_but_not_neighbors() {
        let mut term = selected("abc:ok \x1b[8mH\x1b[0m", SelectionType::Semantic, (0, 1), (0, 1));
        term.set_options(alacritty_terminal::term::Config {
            semantic_escape_chars: " /".into(),
            ..Default::default()
        });
        assert_eq!(explicit_selection_text(&term).as_deref(), Some("abc:ok"));
        term.grid_mut()[Line(0)][Column(0)].flags.insert(Flags::WIDE_CHAR_SPACER);
        assert_eq!(explicit_selection_text(&term), None);

        let mut wide = selected("a中\u{301}x", SelectionType::Semantic, (0, 2), (0, 2));
        let trailing = Point::new(Line(0), Column(2));
        assert!(super::visible_word_span(&wide, trailing, trailing).is_some());
        wide.grid_mut()[Line(0)][Column(1)].flags.insert(Flags::HIDDEN);
        assert!(super::visible_word_span(&wide, trailing, trailing).is_none());
        wide.grid_mut()[Line(0)][Column(1)].flags = Flags::empty();
        assert!(super::visible_word_span(&wide, trailing, trailing).is_none());
    }

    #[test]
    fn copy_does_not_expand_a_stale_or_concealed_boundary() {
        for (line, col, flag) in [
            (1, 7, Flags::WRAPLINE), (2, 0, Flags::WIDE_CHAR), (2, 1, Flags::WIDE_CHAR_SPACER),
            (1, 7, Flags::HIDDEN), (2, 0, Flags::HIDDEN), (2, 1, Flags::HIDDEN),
        ] {
            for (ty, from, to) in [
                (SelectionType::Simple, (1, 7), (1, 7)),
                (SelectionType::Block, (1, 1), (2, 7)),
            ] {
                let mut term = selected("Q\r\nABCDEFG中", ty, from, to);
                term.grid_mut()[Line(line)][Column(col)].flags.toggle(flag);
                assert_eq!(explicit_selection_text(&term), None);
                assert_eq!(bounded_simple_text(&term), None);
            }
        }
        let mut term = selected("last", SelectionType::Simple, (3, 7), (3, 7));
        term.grid_mut()[Line(3)][Column(7)].flags.insert(Flags::WRAPLINE | Flags::LEADING_WIDE_CHAR_SPACER);
        assert_eq!(explicit_selection_text(&term), None);
        assert_eq!(bounded_simple_text(&term), None);
    }

    #[test]
    fn explicit_copy_block_assigns_each_wrapped_glyph_to_one_row() {
        for (input, left, bottom, expected) in [
            ("Q\r\nABCDEFG中!", 1, 2, "BCDEFG\n中!"),
            ("Q\r\nABCDEFG中!", 2, 2, "CDEFG中\n!"),
            ("Q\r\nABCDEFG中!", 1, 1, "BCDEFG中"),
            ("Q\r\nABCDEFG中12345語!", 1, 2, "BCDEFG\n中12345語"),
            ("Q\r\nABCDEFG中12345語!", 1, 3, "BCDEFG\n中12345\n語!"),
        ] {
            for (from, to) in [
                ((1, left), (bottom, 7)), ((bottom, 7), (1, left)),
                ((1, 7), (bottom, left)), ((bottom, left), (1, 7)),
            ] {
                let mut term = selected(input, SelectionType::Block, from, to);
                term.selection.as_mut().unwrap().include_all();
                assert_eq!(explicit_selection_text(&term).as_deref(), Some(expected));
            }
        }
    }

    #[test]
    fn explicit_copy_preserves_block_rows_and_ordinary_selection_rules() {
        let input = "Q\r\nABCDEFG中!";
        for (from, to, expected) in [
            ((1, 7), (1, 7), "中"), ((1, 6), (2, 7), "G中\n"), ((1, 0), (2, 7), "ABCDEFG\n中!"),
        ] {
            let term = selected(input, SelectionType::Block, from, to);
            assert_eq!(explicit_selection_text(&term).as_deref(), Some(expected));
        }
        for ty in [SelectionType::Simple, SelectionType::Semantic, SelectionType::Lines, SelectionType::Block] {
            let term = selected("Ab中\u{301}\r\n\x1b[8mHID\x1b[0m", ty, (0, 2), (1, 7));
            assert_eq!(explicit_selection_text(&term), term.selection_to_string());
        }
    }

    #[test]
    fn automatic_copy_budgets_both_rows_of_a_wrapped_glyph() {
        for cols in [8192, 8193] {
            let mut term = Term::new(Default::default(), &TermSize::new(cols, 3), VoidListener);
            let mut parser: Processor = Processor::new();
            parser.advance(&mut term, format!("Q\r\n{}中", "x".repeat(cols - 1)).as_bytes());
            let pad = Point::new(Line(1), Column(cols - 1));
            let mut sel = Selection::new(SelectionType::Simple, pad, Side::Left);
            sel.update(pad, Side::Right);
            term.selection = Some(sel);
            assert_eq!(explicit_selection_text(&term).as_deref(), Some("中"));
            assert_eq!(bounded_simple_text(&term).as_deref(), (cols == 8192).then_some("中"));
        }
    }

    #[test]
    fn automatic_copy_counts_combining_marks_on_the_wrapped_glyph() {
        let mut term = selected("Q\r\nABCDEFG中", SelectionType::Simple, (1, 7), (1, 7));
        let marks = (256 * 1024 - 2 * 5) / 4 - 2;
        for _ in 0..marks {
            term.grid_mut()[Line(2)][Column(0)].push_zerowidth('\u{301}');
        }
        assert_eq!(bounded_simple_text(&term).unwrap().chars().count(), marks + 1);
        term.grid_mut()[Line(2)][Column(0)].push_zerowidth('\u{301}');
        assert_eq!(bounded_simple_text(&term), None);
    }

    #[test]
    fn automatic_copy_matches_simple_stock_selection_and_refuses_hidden_or_special() {
        let mut term = Term::new(Default::default(), &TermSize::new(20, 4), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, "a中e\u{301}\x1b[8mHIDDEN\x1b[0m".as_bytes());
        let p = |col| Point::new(Line(0), Column(col));
        let simple = |end| {
            let mut sel = Selection::new(SelectionType::Simple, p(0), Side::Left);
            sel.update(p(end), Side::Right);
            sel
        };
        term.selection = Some(simple(3));
        assert_eq!(bounded_simple_text(&term).as_deref(), Some("a中e\u{301}"));
        term.selection = Some(simple(6));
        assert_eq!(bounded_simple_text(&term), None);
        assert!(term.selection_to_string().unwrap().contains("HID"));
        term.selection = Some(Selection::new(SelectionType::Lines, p(0), Side::Left));
        assert_eq!(bounded_simple_text(&term), None);
    }
}
