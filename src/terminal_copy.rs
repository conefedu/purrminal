//! One-shot local clipboard authorization, separate from visual selection.
use std::{cell::Cell, rc::Rc};

use alacritty_terminal::{
    grid::Dimensions, index::{Column, Line}, selection::SelectionType,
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
        if line == end.line && finish == last && cols >= 2
            && cells[last].flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
        {
            let prior = line - 1i32;
            if prior < term.topmost_line() || term.grid()[prior][Column(0)].flags.contains(Flags::HIDDEN) {
                return None;
            }
        }
        for col in first_col..=finish.0 {
            let cell = &cells[Column(col)];
            if cell.flags.contains(Flags::HIDDEN) { return None; }
            let chars = 1usize.checked_add(cell.zerowidth().map_or(0, |z| z.len()))?;
            bytes = bytes.checked_add(chars.checked_mul(4)?)?;
            if bytes > 256 * 1024 { return None; }
        }
    }
    term.selection_to_string().filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use super::{CopyDrag, Stamp, bounded_simple_text};
    use alacritty_terminal::{
        event::VoidListener, index::{Column, Line, Point, Side},
        selection::{Selection, SelectionType}, term::{Term, test::TermSize}, vte::ansi::Processor,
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
