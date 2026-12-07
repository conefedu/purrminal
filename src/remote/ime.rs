//! Platform composition for profile names, tags and the catalog filter only.
use std::ops::Range;

use gpui::*;
use purrminal_remote::editor::Field;

use crate::line_edit::{Entry, entry_run_at};
use crate::terminal_ime::{byte_at_utf16, valid_range};

use super::text_field::{Edit, TextField, word_start};
use super::{Mode, Pane, RemoteHub};

pub(super) enum FieldInput {
    Plain(TextField),
    Ime(Entry),
}

impl FieldInput {
    pub fn plain(text: &str) -> Self { Self::Plain(TextField::new(text)) }

    pub fn ime(text: &str) -> Self { Self::Ime(Entry::with_limit(text.to_owned(), usize::MAX)) }

    pub fn draft(field: Field, text: &str) -> Self {
        if matches!(field, Field::Name | Field::Tags) { Self::ime(text) } else { Self::plain(text) }
    }

    pub fn text(&self) -> &str {
        match self {
            Self::Plain(f) => &f.text,
            Self::Ime(e) => e.text(),
        }
    }

    pub fn entry(&self) -> Option<&Entry> {
        match self { Self::Ime(e) => Some(e), _ => None }
    }

    pub fn entry_mut(&mut self) -> Option<&mut Entry> {
        match self { Self::Ime(e) => Some(e), _ => None }
    }

    pub fn insert(&mut self, text: &str, multiline: bool) -> Edit {
        match self {
            Self::Plain(f) => f.insert(text, multiline),
            Self::Ime(e) => {
                let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                if !clean.is_empty() && e.insert(&clean) { Edit::Changed } else { Edit::Unchanged }
            }
        }
    }

    pub fn backspace(&mut self, word: bool) -> Edit {
        match self {
            Self::Plain(f) => f.backspace(word),
            Self::Ime(e) => {
                if word && e.selection().is_empty() && e.selection().start != 0 {
                    let prefix = &e.text()[..e.selection().start];
                    let start = prefix[..word_start(prefix)].encode_utf16().count();
                    let end = prefix.encode_utf16().count();
                    e.commit(Some(start..end), "");
                    Edit::Changed
                } else if e.delete(false) { Edit::Changed } else { Edit::Unchanged }
            }
        }
    }

    pub fn clear(&mut self) -> Edit {
        match self {
            Self::Plain(f) => f.clear(),
            Self::Ime(e) => {
                let changed = !e.text().is_empty();
                *e = Entry::with_limit(String::new(), usize::MAX);
                if changed { Edit::Changed } else { Edit::Unchanged }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target { Filter, Name, Tags }

impl RemoteHub {
    fn ime_target(&self) -> Option<Target> {
        if !self.open { return None; }
        match &self.mode {
            Mode::Browse if self.pane == Pane::Search => Some(Target::Filter),
            Mode::Edit(edit) => match edit.draft.fields().get(edit.field)? {
                Field::Name => Some(Target::Name),
                Field::Tags => Some(Target::Tags),
                _ => None,
            },
            _ => None,
        }
    }

    pub(super) fn ime_entry_mut(&mut self) -> Option<&mut Entry> {
        match self.ime_target()? {
            Target::Filter => self.query.entry_mut(),
            _ => match &mut self.mode {
                Mode::Edit(edit) => edit.buffer.entry_mut(),
                _ => None,
            },
        }
    }

    pub(super) fn reset_ime_target(&mut self) {
        if let Some(entry) = self.ime_entry_mut() { entry.composition.clear(); }
        self.ime_generation = self.ime_generation.wrapping_add(1);
    }

    pub(super) fn set_input_pane(&mut self, pane: Pane) {
        if self.pane != pane {
            self.reset_ime_target();
            self.delete_armed = None;
            self.short_browse_preview = false;
            self.pane = pane;
        }
    }

    pub(super) fn ime_run(&self, entry: &Entry, cx: &Context<Self>) -> Div {
        let target = self.ime_target();
        let generation = self.ime_generation;
        let view = cx.entity().downgrade();
        let focus = self.focus.clone();
        let anchor = canvas(|_, _, _| (), move |mut bounds, _, window, cx| {
            if let Some(target) = target {
                bounds.size.width = px(1.);
                window.handle_input(&focus, Handler { view, target, generation, bounds }, cx);
            }
        }).absolute().top_0().left_0().size_full().into_any_element();
        let theme = crate::design::tk().c;
        entry_run_at(entry, theme.accent, theme.accent_wash, 14., Some(anchor))
    }

    fn ime_committed(&mut self, target: Target, _cx: &mut Context<Self>) {
        if target == Target::Filter {
            self.refresh_rows();
            self.scroll.scroll_to_item(0);
            if let Some(i) = self.selected { self.scroll.scroll_to_item(i); }
        } else if let Mode::Edit(edit) = &mut self.mode {
            edit.sync_buffer();
            edit.errors = edit.draft.validate(&self.config);
        }
    }
}

struct Handler {
    view: WeakEntity<RemoteHub>,
    target: Target,
    generation: u64,
    bounds: Bounds<Pixels>,
}

impl Handler {
    fn update<R>(
        &self, window: &Window, cx: &mut App,
        f: impl FnOnce(&mut RemoteHub, &mut Context<RemoteHub>) -> Option<R>,
    ) -> Option<R> {
        self.view.upgrade()?.update(cx, |view, cx| {
            if !view.focus.is_focused(window)
                || view.ime_generation != self.generation
                || view.ime_target() != Some(self.target)
            {
                return None;
            }
            f(view, cx)
        })
    }
}

impl InputHandler for Handler {
    fn selected_text_range(&mut self, _: bool, window: &mut Window, cx: &mut App) -> Option<UTF16Selection> {
        self.update(window, cx, |v, _| {
            let (range, reversed) = v.ime_entry_mut()?.selected_utf16();
            Some(UTF16Selection { range, reversed })
        })
    }

    fn marked_text_range(&mut self, window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.update(window, cx, |v, _| v.ime_entry_mut()?.marked_utf16())
    }

    fn text_for_range(&mut self, range: Range<usize>, adjusted: &mut Option<Range<usize>>,
        window: &mut Window, cx: &mut App) -> Option<String> {
        self.update(window, cx, |v, _| {
            let display = v.ime_entry_mut()?.presented();
            let range = valid_range(&display, range);
            let start = byte_at_utf16(&display, range.start).0;
            let end = byte_at_utf16(&display, range.end).0;
            *adjusted = Some(range);
            Some(display[start..end].to_owned())
        })
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str,
        window: &mut Window, cx: &mut App) {
        if !text.is_empty() && !window.is_window_active() { return; }
        self.update(window, cx, |v, cx| {
            let entry = v.ime_entry_mut()?;
            // A platform discard targets the displayed mark, not the
            // committed characters that the mark temporarily occludes.
            if text.is_empty() && entry.composition.active() {
                entry.composition.clear();
            } else {
                entry.commit(range, text);
                v.ime_committed(self.target, cx);
            }
            cx.notify();
            Some(())
        });
    }

    fn replace_and_mark_text_in_range(&mut self, _: Option<Range<usize>>, text: &str,
        selection: Option<Range<usize>>, window: &mut Window, cx: &mut App) {
        if !window.is_window_active() { return; }
        if self.update(window, cx, |v, cx| {
            v.ime_entry_mut()?.composition.mark(text, selection);
            cx.notify();
            Some(())
        }).is_some() {
            window.invalidate_character_coordinates();
        }
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        self.update(window, cx, |v, cx| {
            if v.ime_entry_mut()?.composition.clear() { cx.notify(); }
            Some(())
        });
    }

    fn bounds_for_range(&mut self, _: Range<usize>, window: &mut Window, cx: &mut App) -> Option<Bounds<Pixels>> {
        self.update(window, cx, |_, _| Some(self.bounds))
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut App) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn only_names_and_tags_opt_into_profile_composition() {
        for field in [Field::Name, Field::Tags] {
            assert!(FieldInput::draft(field, "未改").entry().is_some());
        }
        for field in [Field::Host, Field::User, Field::Keys, Field::Forwards] {
            assert!(FieldInput::draft(field, "legacy").entry().is_none());
        }
    }

    #[::core::prelude::v1::test]
    fn marked_replacement_is_not_the_committed_profile_buffer() {
        let mut field = FieldInput::draft(Field::Name, "A中🙂");
        let entry = field.entry_mut().unwrap();
        entry.select_all();
        entry.composition.mark("zhong", None);
        assert_eq!(entry.presented(), "zhong");
        assert_eq!(field.text(), "A中🙂");
        let entry = field.entry_mut().unwrap();
        assert!(entry.composition.clear());
        assert_eq!(entry.presented(), "A中🙂");
        assert_eq!(entry.copyable_selection(), Some("A中🙂"));
        entry.composition.mark("zhongguo", None);
        entry.commit(None, "中国");
        assert_eq!(field.text(), "中国");
    }

    #[::core::prelude::v1::test]
    fn long_existing_data_and_legacy_word_deletion_stay_editable() {
        let initial = "中".repeat(800);
        let mut field = FieldInput::draft(Field::Tags, &initial);
        assert!(matches!(field.backspace(false), Edit::Changed));
        assert_eq!(field.text().len(), 2397);
        assert!(matches!(field.insert("🙂\u{7}", false), Edit::Changed));
        assert_eq!(field.text().len(), 2401);
        field.clear();
        assert!(matches!(field.insert(&initial, false), Edit::Changed));
        assert_eq!(field.text(), initial);
        for initial in ["ops@web-01", "ops@", "ops. ", "   ", "中-文", "🙂?"] {
            let mut plain = FieldInput::plain(initial);
            let mut ime = FieldInput::ime(initial);
            for _ in initial.chars() {
                assert_eq!(matches!(plain.backspace(true), Edit::Changed), matches!(ime.backspace(true), Edit::Changed));
                assert_eq!(plain.text(), ime.text());
            }
        }
    }
}
