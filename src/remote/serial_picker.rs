//! Offline device discovery for a single unsaved serial profile. The OS query
//! runs only after an explicit action, never while opening the editor/rendering.
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{AppContext, AsyncApp, Context, ScrollHandle, ScrollStrategy, UniformListScrollHandle, WeakEntity};
use purrminal_remote::editor::{DraftKind, Field};

use super::{EditState, FieldInput, Mode, RemoteHub};

// A slow platform call can outlive its window. Keep the permit with the worker,
// not the view; even close/reopen across multiple windows cannot queue scans.
static SCANNING: AtomicBool = AtomicBool::new(false);

struct ScanPermit<'a>(&'a AtomicBool);

impl<'a> ScanPermit<'a> {
    fn acquire(gate: &'a AtomicBool) -> Option<Self> {
        gate.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok().map(|_| Self(gate))
    }
}

impl Drop for ScanPermit<'_> {
    fn drop(&mut self) { self.0.store(false, Ordering::Release); }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SerialScanPhase { Loading, Ready, Busy, Failed }

pub(super) struct SerialPicker {
    pub(super) generation: u64,
    pub(super) phase: SerialScanPhase,
    pub(super) devices: Vec<String>,
    pub(super) selected: Option<usize>,
    pub(super) scroll: UniformListScrollHandle,
    pub(super) path_scroll: ScrollHandle,
    // Preserve the exact previous choice across refresh, never its row number.
    preferred: String,
}

impl SerialPicker {
    fn new(generation: u64, preferred: String, scanning: bool) -> Self {
        Self {
            generation,
            phase: if scanning { SerialScanPhase::Loading } else { SerialScanPhase::Busy },
            devices: Vec::new(),
            selected: None,
            scroll: UniformListScrollHandle::new(),
            path_scroll: ScrollHandle::new(),
            preferred,
        }
    }

    fn finish(&mut self, generation: u64, result: Option<Vec<String>>) -> bool {
        if self.generation != generation || self.phase != SerialScanPhase::Loading { return false; }
        if let Some(devices) = result {
            self.devices = devices;
            self.phase = SerialScanPhase::Ready;
            if let Ok(i) = self.devices.binary_search(&self.preferred) { self.highlight(i); }
        } else {
            self.phase = SerialScanPhase::Failed;
        }
        true
    }

    pub(super) fn selected_path(&self) -> Option<&str> {
        self.devices.get(self.selected?).map(String::as_str)
    }

    fn highlight(&mut self, index: usize) -> bool {
        if self.phase != SerialScanPhase::Ready || index >= self.devices.len() || self.selected == Some(index) { return false; }
        self.selected = Some(index);
        self.path_scroll = ScrollHandle::new();
        // Non-strict: leave the viewport alone if the item is already visible.
        self.scroll.scroll_to_item(index, ScrollStrategy::Center);
        true
    }

    fn step(&mut self, delta: i32) -> bool {
        let Some(last) = self.devices.len().checked_sub(1) else { return false };
        if delta == 0 { return false; }
        let next = self.selected.map_or(if delta > 0 { 0 } else { last },
            |i| i.saturating_add_signed(delta as isize).min(last));
        self.highlight(next)
    }

    fn select(&mut self, generation: u64, path: &str) -> bool {
        if self.generation != generation { return false; }
        match self.devices.binary_search_by(|s| s.as_str().cmp(path)) {
            Ok(i) => self.highlight(i),
            Err(_) => false,
        }
    }
}

impl EditState {
    /// Preserve uncommitted buffer text before moving to Device. Do not discard
    /// a live IME preedit in Name or Tags (including a pointer-initiated open).
    fn focus_serial_device(&mut self) -> Option<usize> {
        if self.draft.kind != DraftKind::Serial || self.serial_picker.is_some()
            || self.buffer.entry().is_some_and(|entry| entry.composition.active()) { return None; }
        let index = self.draft.fields().iter().position(|f| *f == Field::SerialPort)?;
        self.serial_escape_latched = false;
        self.sync_buffer();
        self.field = index;
        self.buffer = FieldInput::draft(Field::SerialPort, &self.draft.serial_port);
        Some(index)
    }

    fn finish_serial_scan(&mut self, generation: u64, result: Option<Vec<String>>) -> bool {
        self.serial_picker.as_mut().is_some_and(|p| p.finish(generation, result))
    }

    fn cancel_serial_picker(&mut self, via_escape: bool) -> bool {
        if self.serial_picker.take().is_none() { return false; }
        self.serial_escape_latched = via_escape;
        true
    }

    /// Idempotent across native autorepeat, including backends that report
    /// artificial key-ups. Only a different deliberate input rearms discard.
    pub(super) fn blocks_repeated_serial_escape(&mut self, key: &str) -> bool {
        if !self.serial_escape_latched { return false; }
        if key == "escape" { return true; }
        if !matches!(key, "" | "shift" | "control" | "ctrl" | "alt" | "meta" | "super" | "cmd" | "fn") {
            self.serial_escape_latched = false;
        }
        false
    }

    fn apply_serial_device(&mut self, expected: Option<(u64, &str)>) -> bool {
        let Some(picker) = self.serial_picker.as_ref() else { return false };
        let Some(path) = picker.selected_path() else { return false };
        if self.draft.kind != DraftKind::Serial || self.draft.fields().get(self.field) != Some(&Field::SerialPort)
            || picker.phase != SerialScanPhase::Ready
            || expected.is_some_and(|pair| pair != (picker.generation, path)) { return false; }
        self.draft.serial_port = path.to_owned();
        self.buffer = FieldInput::draft(Field::SerialPort, path);
        self.serial_picker = None;
        true
    }
}

impl RemoteHub {
    fn serial_edit_mut(&mut self) -> Option<&mut EditState> {
        match &mut self.mode {
            Mode::Edit(edit) if self.open && edit.draft.kind == DraftKind::Serial => Some(edit),
            _ => None,
        }
    }

    pub(super) fn serial_picker(&self) -> Option<&SerialPicker> {
        match &self.mode {
            Mode::Edit(edit) if self.open && edit.draft.kind == DraftKind::Serial => edit.serial_picker.as_ref(),
            _ => None,
        }
    }

    fn serial_picker_mut(&mut self) -> Option<&mut SerialPicker> {
        self.serial_edit_mut()?.serial_picker.as_mut()
    }

    pub(super) fn browse_serial_devices(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.serial_edit_mut().and_then(EditState::focus_serial_device) else { return };
        self.reset_ime_target();
        self.short_edit_scroll.scroll_to_item(index);
        self.start_serial_scan(cx);
    }

    pub(super) fn refresh_serial_devices(&mut self, cx: &mut Context<Self>) {
        if self.serial_picker().is_some_and(|p| p.phase != SerialScanPhase::Loading) {
            self.start_serial_scan(cx);
        }
    }

    fn start_serial_scan(&mut self, cx: &mut Context<Self>) {
        self.serial_generation = self.serial_generation.wrapping_add(1);
        let generation = self.serial_generation;
        let Some(edit) = self.serial_edit_mut() else { return };
        let preferred = match &edit.serial_picker {
            Some(picker) => picker.selected_path().unwrap_or(&picker.preferred),
            None => &edit.draft.serial_port,
        }.to_owned();
        let permit = ScanPermit::acquire(&SCANNING);
        edit.serial_picker = Some(SerialPicker::new(generation, preferred, permit.is_some()));
        cx.notify();
        let Some(permit) = permit else { return };
        let task = cx.background_spawn(async move {
            let _permit = permit;
            purrminal_serial::scan_devices().ok()
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let result = task.await;
            let _ = this.update(cx, |hub, cx| {
                if hub.serial_edit_mut().is_some_and(|e| e.finish_serial_scan(generation, result)) {
                    cx.notify();
                }
            });
        }).detach();
    }

    pub(super) fn close_serial_picker(&mut self, via_escape: bool, cx: &mut Context<Self>) {
        if self.serial_edit_mut().is_some_and(|e| e.cancel_serial_picker(via_escape)) { cx.notify(); }
    }

    pub(super) fn step_serial_device(&mut self, delta: i32, cx: &mut Context<Self>) {
        if self.serial_picker_mut().is_some_and(|p| p.step(delta)) { cx.notify(); }
    }

    pub(super) fn edge_serial_device(&mut self, end: bool, cx: &mut Context<Self>) {
        if self.serial_picker_mut().is_some_and(|p| {
            p.highlight(if end { p.devices.len().saturating_sub(1) } else { 0 })
        }) { cx.notify(); }
    }

    pub(super) fn select_serial_device(&mut self, generation: u64, path: &str, cx: &mut Context<Self>) {
        if self.serial_picker_mut().is_some_and(|p| p.select(generation, path)) { cx.notify(); }
    }

    pub(super) fn choose_serial_device(&mut self, generation: u64, path: &str, cx: &mut Context<Self>) {
        self.use_serial_device(Some((generation, path)), cx);
    }

    pub(super) fn accept_serial_device(&mut self, cx: &mut Context<Self>) {
        self.use_serial_device(None, cx);
    }

    fn use_serial_device(&mut self, expected: Option<(u64, &str)>, cx: &mut Context<Self>) {
        let Mode::Edit(edit) = &mut self.mode else { return };
        if self.open && edit.apply_serial_device(expected) {
            edit.errors = edit.draft.validate(&self.config);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use purrminal_remote::editor::Draft;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| (*s).to_owned()).collect()
    }

    fn editor(kind: DraftKind) -> EditState {
        let mut draft = Draft::new(kind);
        draft.serial_port = "/manual/alias".into();
        EditState { draft, field: 0, errors: Vec::new(), save_error: None, retry_split: None,
            buffer: FieldInput::draft(Field::Name, "測試 Fixture"), serial_picker: None, serial_escape_latched: false }
    }

    fn scan(edit: &mut EditState, generation: u64) {
        edit.serial_picker = Some(SerialPicker::new(generation, edit.draft.serial_port.clone(), true));
    }

    #[test]
    fn browsing_preserves_other_field_text_but_never_discards_marked_input() {
        let mut edit = editor(DraftKind::Serial);
        edit.buffer.entry_mut().unwrap().composition.mark("未", None);
        assert_eq!(edit.focus_serial_device(), None);
        assert_eq!(edit.buffer.entry().unwrap().composition.text(), "未");
        assert!(edit.draft.name.is_empty());
        edit.buffer.entry_mut().unwrap().composition.clear();
        assert_eq!(edit.focus_serial_device(), Some(edit.field));
        assert_eq!(edit.draft.fields()[edit.field], Field::SerialPort);
        assert_eq!(edit.draft.name, "測試 Fixture");
        assert_eq!(edit.buffer.text(), "/manual/alias");
        assert!(editor(DraftKind::Telnet).focus_serial_device().is_none());
        assert!(editor(DraftKind::Ssh).focus_serial_device().is_none());
    }

    #[test]
    fn held_escape_cannot_discard_a_draft_and_manual_return_needs_no_latch() {
        let mut edit = editor(DraftKind::Serial);
        edit.focus_serial_device().unwrap();
        scan(&mut edit, 1);
        assert!(edit.cancel_serial_picker(true));
        for _ in 0..70 { assert!(edit.blocks_repeated_serial_escape("escape")); }
        assert!(!edit.blocks_repeated_serial_escape("shift"));
        assert!(edit.blocks_repeated_serial_escape("escape"));
        assert!(!edit.blocks_repeated_serial_escape("tab"));
        assert!(!edit.blocks_repeated_serial_escape("escape"));
        scan(&mut edit, 2);
        assert!(edit.cancel_serial_picker(false));
        assert!(!edit.blocks_repeated_serial_escape("escape"));
    }

    #[test]
    fn canceled_or_replaced_picker_rejects_late_scan_without_editing_alias() {
        let mut edit = editor(DraftKind::Serial);
        assert!(edit.focus_serial_device().is_some());
        let original = edit.draft.clone();
        scan(&mut edit, 13);
        assert!(edit.focus_serial_device().is_none()); // repeated F2 does not reopen
        assert!(edit.cancel_serial_picker(false));
        assert!(!edit.finish_serial_scan(13, Some(strings(&["late"]))));
        scan(&mut edit, 14);
        assert!(!edit.finish_serial_scan(13, Some(strings(&["late"]))));
        assert_eq!(edit.serial_picker.as_ref().unwrap().phase, SerialScanPhase::Loading);
        assert!(edit.finish_serial_scan(14, Some(strings(&["COM1"]))));
        assert!(!edit.apply_serial_device(None)); // no implicit first device
        assert!(edit.cancel_serial_picker(false));
        assert_eq!(edit.draft, original);
        assert_eq!(edit.buffer.text(), "/manual/alias");
    }

    #[test]
    fn callbacks_bind_generation_and_literal_and_use_must_match_the_current_selection() {
        let exact = "  /dev/測試 path  ";
        let mut edit = editor(DraftKind::Serial);
        edit.focus_serial_device().unwrap();
        let mut expected = edit.draft.clone();
        expected.serial_port = exact.into();
        scan(&mut edit, 9);
        assert!(edit.finish_serial_scan(9, Some(strings(&[exact, "/dev/other"]))));
        let p = edit.serial_picker.as_mut().unwrap();
        assert!(!p.select(8, exact)); // same displayed path in stale previous scan
        assert!(!p.select(9, "missing"));
        assert!(p.step(1));
        assert_eq!(p.selected_path(), Some(exact));
        assert!(p.step(i32::MAX));
        assert_eq!(p.selected_path(), Some("/dev/other"));
        assert!(!edit.apply_serial_device(Some((9, exact)))); // stale Use button
        assert!(edit.serial_picker.as_mut().unwrap().select(9, exact));
        assert!(!edit.apply_serial_device(Some((8, exact))));
        assert_eq!(edit.buffer.text(), "/manual/alias");
        assert!(edit.apply_serial_device(Some((9, exact))));
        assert_eq!(edit.draft, expected);
        assert_eq!(edit.buffer.text(), exact);
        assert!(edit.serial_picker.is_none());
        edit.sync_buffer();
        assert_eq!(edit.draft.serial_port, exact);
    }

    #[test]
    fn refresh_restores_only_the_exact_choice_and_empty_is_not_failure() {
        for (result, phase, selected) in [
            (Some(strings(&["A", "B", "C"])), SerialScanPhase::Ready, Some("B")),
            (Some(strings(&["A", "C"])), SerialScanPhase::Ready, None),
            (Some(Vec::new()), SerialScanPhase::Ready, None),
            (None, SerialScanPhase::Failed, None),
        ] {
            let mut picker = SerialPicker::new(4, "B".into(), true);
            assert!(picker.finish(4, result));
            assert_eq!(picker.phase, phase);
            assert_eq!(picker.selected_path(), selected);
            assert!(!picker.finish(4, Some(strings(&["ignored duplicate outcome"]))));
        }
    }

    #[test]
    fn blocking_platform_call_keeps_its_permit_after_originating_picker_is_gone() {
        let gate = AtomicBool::new(false);
        let old_worker = ScanPermit::acquire(&gate).unwrap();
        let mut edit = editor(DraftKind::Serial);
        edit.focus_serial_device().unwrap();
        scan(&mut edit, 1);
        assert!(edit.cancel_serial_picker(false));
        assert!(ScanPermit::acquire(&gate).is_none());
        let mut busy = SerialPicker::new(2, "".into(), false);
        assert_eq!(busy.phase, SerialScanPhase::Busy);
        assert!(!busy.finish(1, Some(strings(&["late"]))));
        assert!(!busy.finish(2, None));
        drop(old_worker); // independent of whether the previous weak view exists
        assert!(ScanPermit::acquire(&gate).is_some());
    }
}
