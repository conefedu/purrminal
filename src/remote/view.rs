//! Rendering and keyboard handling for [`RemoteHub`].

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use purrminal_config::ProfileKind;
use purrminal_remote::catalog::{page_selection, step_selection, CatalogRow, Entry, Kind};
use purrminal_remote::editor::{DraftKind, Field};
use purrminal_remote::flow::{ErrorClass, FlowState, HostKeyView, Secret, Stage};

use crate::i18n::Locale;
use crate::motion::Motion;
use crate::design::components::MotionFrame as _;
use crate::terminal_ime::defer_key_to_platform;

use super::style::*;
use super::ime::FieldInput;
use super::{ConnectCard, EditState, Mode, Pane, QuickOpen, RemoteHub, SerialPicker, SerialScanPhase};

const ROW_H: f32 = 34.;
const DEVICE_ROW_H: f32 = 28.;

/// All other keys are swallowed by the picker, not sent to the editor/PTY.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DeviceKey { Step(i32), Page(i32), Edge(bool), Pan(i32), Accept, Manual, Refresh }

fn device_key(k: &str, m: Modifiers, held: bool) -> Option<DeviceKey> {
    if m.alt || m.shift || m.function { return None; }
    if m.control || m.platform {
        return (k == "r" && !held).then_some(DeviceKey::Refresh);
    }
    Some(match k {
        "up" => DeviceKey::Step(-1), "down" => DeviceKey::Step(1),
        "pageup" => DeviceKey::Page(-1), "pagedown" => DeviceKey::Page(1),
        "home" => DeviceKey::Edge(false), "end" => DeviceKey::Edge(true),
        "left" => DeviceKey::Pan(-1), "right" => DeviceKey::Pan(1),
        "enter" if !held => DeviceKey::Accept,
        "escape" if !held => DeviceKey::Manual,
        _ => return None,
    })
}

// Distinct namespaces for the literal row and its Use button; a pointer
// press must never finish over a different device or a replacement scan.
fn device_id(role: &'static str, generation: u64, path: &str) -> ElementId {
    ElementId::NamedChild(Box::new(ElementId::NamedInteger(role.into(), generation)), path.to_owned().into())
}

fn short_browse_layout(size: Size<Pixels>) -> bool {
    size.width <= px(520.) && size.height < px(340.)
}

fn caret(motion: Motion) -> impl IntoElement {
    div()
        .w(px(7.))
        .h(px(14.))
        .bg(hx(tk().accent))
        .motion_frame(motion, "caret", || Animation::new(Duration::from_millis(1000)).repeat(), 0., |el, t| el.opacity(if t < 0.55 { 1. } else { 0.15 }))
}

/// Design-system input frame with a caps label, placeholder and caret.
fn input_well(id: &'static str, glyph: &str, text: &str, placeholder: &str, focused: bool, invalid: bool, motion: Motion) -> Stateful<Div> {
    let tc = tk();
    let content = div()
        .flex()
        .items_center()
        .gap(px(1.))
        .overflow_hidden()
        .whitespace_nowrap()
        .font_family(MONO)
        .text_size(px(13.))
        .when(text.is_empty(), |d| d.child(div().text_color(hx(tc.text_faint)).child(placeholder.to_string())))
        .when(!text.is_empty(), |d| d.child(div().text_color(hx(tc.text)).child(text.to_string())))
        .when(focused, |d| d.child(caret(motion)));
    dc::input_frame(id, glyph, content, focused, invalid, motion).h(px(34.))
}

fn highlighted(name: &str, hl: &[usize], base: u32) -> Div {
    let tc = tk();
    let mut row = div().flex().min_w_0().overflow_hidden();
    let mut run = String::new();
    let mut run_hl = false;
    for (i, c) in name.chars().enumerate() {
        let h = hl.contains(&i);
        if h != run_hl && !run.is_empty() {
            row = row.child(div().text_color(hx(if run_hl { tc.accent } else { base })).child(std::mem::take(&mut run)));
        }
        run_hl = h;
        run.push(c);
    }
    if !run.is_empty() {
        row = row.child(div().text_color(hx(if run_hl { tc.accent } else { base })).child(run));
    }
    row
}

impl RemoteHub {
    fn motion(&self) -> Motion { Motion::for_config(&self.config) }

    // ---------------------------------------------------------------- keys

    pub(super) fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        let key = crate::input::normalize_key(&ev.keystroke.key);
        let k = key.as_str();
        let m = ev.keystroke.modifiers;
        let ctrl = m.control || m.platform;
        let typed = ev.keystroke.key_char.clone().filter(|_| !ctrl && !m.alt);
        let serial_edit = matches!(&self.mode, Mode::Edit(edit) if edit.draft.kind == DraftKind::Serial);
        if let Mode::Edit(edit) = &mut self.mode
            && edit.serial_escape_latched {
            if edit.blocks_repeated_serial_escape(k) {
                cx.stop_propagation();
                return;
            }
            if !edit.serial_escape_latched { cx.notify(); }
        }
        if let Some(entry) = self.ime_entry_mut() {
            if entry.composition.active() {
                // The platform gets first refusal on ordinary composition
                // keys. Do not navigate, save, delete or connect under preedit.
                if k == "escape" {
                    entry.composition.clear();
                    cx.stop_propagation();
                    cx.notify();
                } else if ctrl || m.alt || (serial_edit && k == "f2") {
                    cx.stop_propagation();
                }
                return;
            }
        }
        if let Some(picker) = self.serial_picker() {
            cx.stop_propagation();
            match device_key(k, m, ev.is_held) {
                Some(DeviceKey::Step(n)) => self.step_serial_device(n, cx),
                Some(DeviceKey::Page(n)) => {
                    let height = picker.scroll.0.borrow().base_handle.bounds().size.height;
                    let rows = (f32::from(height) / DEVICE_ROW_H).floor().max(1.) as i32;
                    self.step_serial_device(n * rows, cx);
                }
                Some(DeviceKey::Edge(end)) => self.edge_serial_device(end, cx),
                Some(DeviceKey::Pan(n)) => {
                    let scroll = &picker.path_scroll;
                    let mut offset = scroll.offset();
                    let by = (scroll.bounds().size.width - px(32.)).max(px(24.)) * n as f32;
                    offset.x = (offset.x - by).clamp(-scroll.max_offset().width, px(0.));
                    scroll.set_offset(offset);
                    cx.notify();
                }
                Some(DeviceKey::Accept) => self.accept_serial_device(cx),
                Some(DeviceKey::Manual) => self.close_serial_picker(true, cx),
                Some(DeviceKey::Refresh) => self.refresh_serial_devices(cx),
                None => {}
            }
            return;
        }
        // Auto-repeat from accepting/cancelling must not advance or discard
        // the Serial draft underneath the now-closed picker.
        if serial_edit && !m.alt && !m.shift && !ctrl
            && (k == "f2" || (ev.is_held && matches!(k, "enter" | "escape"))) {
            cx.stop_propagation();
            if k == "f2" && !ev.is_held { self.browse_serial_devices(cx); }
            return;
        }
        if k == "enter" && m.shift && !ctrl && !m.alt && !m.function
            && matches!(self.mode, Mode::Browse) && self.pane == Pane::Quick {
            cx.stop_propagation();
            self.quick_connect(QuickOpen::ShiftEnter, window, cx);
            return;
        }
        // A nonempty filter keeps Home/End for its caret. Only bare keys
        // page the detail, and never before the platform gets preedit keys.
        if !ctrl && !m.alt && !m.shift && self.scroll_short_preview(k, window.viewport_size(), cx) {
            cx.stop_propagation();
            return;
        }
        if let Some(entry) = self.ime_entry_mut() {
            if !m.alt && ctrl && k == "a" {
                entry.select_all();
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if !ctrl && !m.alt && matches!(k, "left" | "right" | "home" | "end") {
                entry.move_to(k, m.shift);
                cx.stop_propagation();
                cx.notify();
                window.invalidate_character_coordinates();
                return;
            }
            if !ctrl && !m.alt && defer_key_to_platform(
                cfg!(target_os = "windows"), false, false, k, typed.as_deref(),
            ) {
                return;
            }
        }
        cx.stop_propagation();
        // Paste into whatever has the text cursor.
        let paste = (ctrl && k == "v") || (m.shift && k == "insert");
        let clip = if paste { cx.read_from_clipboard().and_then(|c| c.text()) } else { None };
        match &mut self.mode {
            Mode::Browse => self.browse_key(k, ctrl, m.shift, typed, clip, window, cx),
            Mode::Edit(_) => self.edit_key(k, ctrl, m.shift, typed, clip, window, cx),
            Mode::Connect(_) => self.connect_key(k, ctrl, typed, clip, cx),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn browse_key(&mut self, k: &str, ctrl: bool, shift: bool, typed: Option<String>, clip: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if short_browse_layout(window.viewport_size()) {
            if k == "f2" && !ctrl {
                self.toggle_short_preview(cx);
                return;
            }
            // A selection or deletion warning must be visible in the catalog.
            if matches!(k, "up" | "down" | "pageup" | "pagedown" | "delete") {
                self.short_browse_preview = false;
            }
        }
        let field = match self.pane {
            Pane::Search => &mut self.query,
            Pane::Quick => &mut self.quick,
        };
        let mut changed = false;
        match (k, ctrl) {
            ("escape", _) => {
                if !field.text().is_empty() {
                    field.clear();
                    changed = true;
                } else {
                    self.hide(cx);
                    return;
                }
            }
            ("tab", _) => {
                self.set_input_pane(if self.pane == Pane::Search { Pane::Quick } else { Pane::Search });
            }
            ("up", _) => {
                self.selected = step_selection(&self.rows, self.selected, -1);
                self.delete_armed = None;
            }
            ("down", _) => {
                self.selected = step_selection(&self.rows, self.selected, 1);
                self.delete_armed = None;
            }
            ("pageup" | "pagedown", _) => {
                self.selected = page_selection(&self.rows, self.selected, k == "pagedown");
                self.delete_armed = None;
            }
            ("enter", _) => {
                if self.pane == Pane::Quick {
                    self.quick_connect(QuickOpen::Default, window, cx);
                } else {
                    self.connect_selected(window, cx);
                }
                return;
            }
            ("n", true) => {
                let kind = if shift { DraftKind::Serial } else { DraftKind::Ssh };
                self.edit(None, kind, cx);
                return;
            }
            ("e", true) => {
                if let Some(id) = self.selected_id() {
                    self.edit(Some(&id), DraftKind::Ssh, cx);
                }
                return;
            }
            ("d", true) => {
                if let Some(id) = self.selected_id() {
                    self.toggle_favorite(&id, cx);
                }
                return;
            }
            ("i", true) => {
                let ids: Vec<String> = if shift {
                    self.imports.iter().map(|p| p.id.clone()).collect()
                } else {
                    self.selected_id().filter(|id| self.imports.iter().any(|p| &p.id == id)).into_iter().collect()
                };
                self.import_hosts(ids, cx);
                return;
            }
            ("delete", _) => {
                let id = self.selected_id();
                if id.is_some() && self.delete_armed == id {
                    self.delete_armed = None;
                    self.delete_selected(cx);
                } else {
                    self.delete_armed = id;
                }
            }
            ("backspace", _) => changed = matches!(field.backspace(ctrl), super::text_field::Edit::Changed),
            ("u", true) => changed = matches!(field.clear(), super::text_field::Edit::Changed),
            _ => {
                if let Some(s) = clip.or(typed) {
                    changed = matches!(field.insert(&s, false), super::text_field::Edit::Changed);
                }
            }
        }
        if changed {
            if self.pane == Pane::Search {
                self.refresh_rows();
                self.scroll.scroll_to_item(0);
            } else {
                self.quick_error = None;
            }
        }
        if let Some(i) = self.selected {
            self.scroll.scroll_to_item(i);
        }
        cx.notify();
    }

    fn scroll_short_preview(&self, k: &str, viewport: Size<Pixels>, cx: &mut Context<Self>) -> bool {
        if !self.short_browse_preview || !matches!(self.mode, Mode::Browse) || self.pane != Pane::Search
            || !short_browse_layout(viewport) || self.selected.is_none()
            || !(matches!(k, "pageup" | "pagedown") || (self.query.text().is_empty() && matches!(k, "home" | "end"))) {
            return false;
        }
        let Some((size, id, scroll)) = &self.short_preview_scroll else { return true };
        // Between a filter/resize event and layout, never use the old detail.
        if *size != viewport || self.selected.and_then(|i| self.rows.get(i)).and_then(CatalogRow::profile_id) != Some(id.as_str()) {
            return true;
        }
        let mut offset = scroll.offset();
        let bottom = -scroll.max_offset().height;
        let page = (scroll.bounds().size.height - px(24.)).max(px(1.));
        let y = match k {
            "pageup" => (offset.y + page).clamp(bottom, px(0.)),
            "pagedown" => (offset.y - page).clamp(bottom, px(0.)),
            "home" => px(0.),
            _ => bottom,
        };
        if offset.y != y {
            offset.y = y;
            scroll.set_offset(offset);
            cx.notify();
        }
        true
    }

    fn toggle_short_preview(&mut self, cx: &mut Context<Self>) {
        if self.pane == Pane::Search && self.selected.is_some() {
            self.short_browse_preview = !self.short_browse_preview;
            self.short_preview_scroll = None;
            self.delete_armed = None;
            cx.notify();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn edit_key(&mut self, k: &str, ctrl: bool, shift: bool, typed: Option<String>, clip: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Edit(edit) = &mut self.mode else { return };
        let fields = edit.draft.fields();
        let field = fields[edit.field];
        let multiline = matches!(field, Field::Keys | Field::Forwards);
        let cur = edit.field;
        match (k, ctrl) {
            ("escape", _) => {
                self.reset_ime_target();
                self.mode = Mode::Browse;
                cx.notify();
                return;
            }
            ("s", true) => return self.save_draft(false, window, cx),
            ("enter", true) => return self.save_draft(true, window, cx),
            ("1", true) => return self.set_draft_kind(DraftKind::Ssh, cx),
            ("2", true) => return self.set_draft_kind(DraftKind::Serial, cx),
            ("3", true) => return self.set_draft_kind(DraftKind::Telnet, cx),
            ("tab", _) | ("down", _) if !(multiline && k == "down") => {
                let n = fields.len();
                let next = if shift { (cur + n - 1) % n } else { (cur + 1) % n };
                return self.focus_field(next, cx);
            }
            ("up", _) if !multiline => {
                let n = fields.len();
                return self.focus_field((cur + n - 1) % n, cx);
            }
            ("left", _) => return self.cycle_field(-1, cx),
            ("right", _) => return self.cycle_field(1, cx),
            ("space", false) if matches!(field, Field::Group | Field::Auth | Field::JumpHost | Field::StopBits | Field::Parity | Field::FlowControl | Field::TelnetInputMode | Field::TelnetOutputMode) => return self.cycle_field(1, cx),
            // A held Enter in the picker can be delivered as fresh keydowns
            // on X11. Stay on Device after applying it; only a separate Tab
            // or explicit Save/Connect action may leave this draft state.
            ("enter", false) if field == Field::SerialPort => return,
            ("enter", false) if multiline => {
                edit.buffer.insert("\n", true);
            }
            ("enter", false) => {
                let n = fields.len();
                if cur + 1 == n {
                    return self.save_draft(false, window, cx);
                }
                return self.focus_field(cur + 1, cx);
            }
            ("f", true) => edit.draft.favorite = !edit.draft.favorite,
            ("backspace", _) => {
                edit.buffer.backspace(ctrl);
            }
            _ => {
                if edit.draft.text(field).is_some() {
                    if let Some(s) = clip.or(typed) {
                        edit.buffer.insert(&s, multiline);
                    }
                }
            }
        }
        let config = self.config.clone();
        if let Mode::Edit(edit) = &mut self.mode {
            edit.sync_buffer();
            edit.errors = edit.draft.validate(&config);
        }
        cx.notify();
    }

    fn connect_key(&mut self, k: &str, ctrl: bool, typed: Option<String>, clip: Option<String>, cx: &mut Context<Self>) {
        let Mode::Connect(card) = &mut self.mode else { return };
        match card.flow.state.clone() {
            FlowState::VerifyHostKey { .. } => match k {
                "enter" | "t" => self.answer_host_key(true, true, cx),
                "o" => self.answer_host_key(true, false, cx),
                "escape" | "r" => self.answer_host_key(false, false, cx),
                _ => {}
            },
            FlowState::NeedSecret { .. } => match k {
                "enter" => self.submit_secret(cx),
                "escape" => self.cancel_connect(cx),
                "backspace" => {
                    card.secret.backspace(ctrl);
                    cx.notify();
                }
                "r" if ctrl => {
                    card.remember = !card.remember;
                    cx.notify();
                }
                _ => {
                    if let Some(s) = clip.or(typed) {
                        card.secret.insert(&s, false);
                        cx.notify();
                    }
                }
            },
            FlowState::Failed { .. } | FlowState::Cancelled => match k {
                "enter" | "r" => self.retry(cx),
                "e" => {
                    let id = card.profile.id.clone();
                    let saved = self.config.profile(&id).is_some();
                    if saved {
                        self.edit(Some(&id), DraftKind::Ssh, cx);
                    }
                }
                "escape" => self.cancel_connect(cx),
                _ => {}
            },
            _ => {
                if k == "escape" {
                    self.cancel_connect(cx);
                }
            }
        }
    }


    // ------------------------------------------------------------- render

    fn render_header(&self, compact: bool) -> impl IntoElement {
        let l10n = self.translator();
        let tc = tk();
        let live = self.links.values().filter(|l| matches!(l.flow.state, FlowState::Connected { .. })).count();
        let count = |k: Kind| self.catalog.count(k);
        let dot = || div().w(px(8.)).h(px(8.)).bg(hx(tc.accent));
        let title = || div().font_family(MONO).text_size(px(12.)).text_color(hx(tc.text)).child(l10n.caps("Connections"));
        let live_links = || {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(hx(if live > 0 { tc.success } else { tc.text_faint })))
                .child(l10n.label("Live links"))
                .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(tc.text)).child(format!("{live:02}")))
        };
        let header = div()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(hx(tc.line));
        let counters = [
            self.counter("SSH", count(Kind::Ssh), kind_color(Kind::Ssh)),
            self.counter("Serial", count(Kind::Serial), kind_color(Kind::Serial)),
            self.counter("Telnet", count(Kind::Telnet), kind_color(Kind::Telnet)),
        ];
        let imports = || self.counter("ssh_config", self.imports.len(), tc.info);
        if compact {
            let atom = |item: Div| item.flex_shrink_0().whitespace_nowrap();
            return header
                .min_w_0()
                .flex_shrink_0()
                .flex_wrap()
                .gap_x(px(10.))
                .gap_y(px(4.))
                .min_h(px(44.))
                // Preserve the top-left chamfer when a short row is first.
                .pl(px(cut::XL + 4.))
                .pr(px(18.))
                .py(px(7.))
                .child(atom(div().flex().items_center().gap(px(8.)).child(dot()).child(title())))
                .children(counters.into_iter().map(atom))
                .when(!self.imports.is_empty(), |d| d.child(atom(imports())))
                .child(atom(div()).child(self.render_agent_chip()))
                .child(atom(live_links()));
        }
        header
            .gap(px(14.))
            .px(px(18.))
            .h(px(44.))
            .child(dot())
            .child(title())
            .child(div().w(px(1.)).h(px(16.)).bg(hx(tc.line_strong)))
            .children(counters)
            .when(!self.imports.is_empty(), |d| d.child(imports()))
            .child(div().flex_1())
            .child(self.render_agent_chip())
            .child(live_links())
    }

    fn render_agent_chip(&self) -> impl IntoElement {
        let l10n = self.translator();
        let tc = tk();
        let a = &self.agent;
        let (dot, text) = if !a.loaded {
            (tc.text_faint, l10n.t("probing…").to_string())
        } else if a.error.is_some() {
            (tc.text_faint, l10n.t("offline").to_string())
        } else {
            (if a.keys.is_empty() { tc.signal } else { tc.success }, l10n.tf("{} key(s)", &[&a.keys.len()]))
        };
        div()
            .id("agent-chip")
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .h(px(22.))
            .border_1()
            .border_color(hx(tc.line))
            .child(div().w(px(6.)).h(px(6.)).bg(hx(dot)))
            .child(l10n.label("ssh-agent"))
            .child(div().font_family(MONO).text_size(px(11.)).text_color(hx(tc.text_muted)).child(text))
            .tooltip({
                let tip = match (&a.error, a.keys.is_empty()) {
                    (Some(e), _) => l10n.t(e).to_string(),
                    (None, true) => l10n.t("Agent is running but holds no keys (ssh-add)").to_string(),
                    (None, false) => a.keys.iter().map(|k| format!("{} {}", k.algorithm, k.comment)).collect::<Vec<_>>().join("\n"),
                };
                dc::tooltip(tip, None)
            })
    }

    fn render_agent_keys(&self) -> impl IntoElement {
        let l10n = self.translator();
        let tc = tk();
        let a = &self.agent;
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(div().flex().items_center().gap(px(8.)).child(l10n.label("Agent keys")).child(div().flex_1().h(px(1.)).bg(hx(tc.line))))
            .when(!a.loaded, |d| d.child(div().font_family(MONO).text_size(px(11.)).text_color(hx(tc.text_faint)).child(l10n.t("probing…"))))
            .when_some(a.error.clone(), |d, e| d.child(div().text_size(px(11.5)).text_color(hx(tc.text_faint)).child(l10n.t(&e).to_string())))
            .when(a.loaded && a.error.is_none() && a.keys.is_empty(), |d| d.child(div().text_size(px(11.5)).text_color(hx(tc.signal)).child(l10n.t("Agent is running but holds no keys (ssh-add)"))))
            .children(a.keys.iter().take(4).map(|k| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .font_family(MONO)
                    .text_size(px(11.))
                    .child(div().w(px(4.)).h(px(4.)).bg(hx(tc.success)))
                    .child(div().w(px(136.)).flex_shrink_0().whitespace_nowrap().overflow_hidden().text_color(hx(tc.text)).child(k.algorithm.clone()))
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_color(hx(tc.text_faint)).child(k.fingerprint.clone()))
                    .child(div().max_w(px(150.)).flex_shrink_0().overflow_hidden().whitespace_nowrap().text_color(hx(tc.text_muted)).child(k.comment.clone()))
                    .when(k.certificate, |d| d.child(l10n.badge("cert", tc.info)))
            }))
    }

    fn render_import_banner(&self, id: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let l10n = self.translator();
        let tc = tk();
        let id = id.to_string();
        let n = self.imports.len();
        div()
            .relative()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(10.))
            .bg(hxa(tc.info, 0.07))
            .border_l_2()
            .border_color(hx(tc.info))
            .child(div().text_size(px(12.5)).text_color(hx(tc.text)).child(l10n.t("Read from ~/.ssh/config")))
            .child(div().text_size(px(11.)).text_color(hx(tc.text_muted)).child(l10n.t("Connect works as-is. Import to pin, tag, group and edit it here.")))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(self.action_button_on("imp-one", l10n.t("Import"), "Ctrl+I", ButtonKind::Primary, tc.surface, cx.listener(move |this, _, _, cx| this.import_hosts(vec![id.clone()], cx))))
                    .when(n > 1, |d| {
                        d.child(self.action_button_on("imp-all", &l10n.tf("Import all {}", &[&n]), "Ctrl+Shift+I", ButtonKind::Ghost, tc.surface, cx.listener(|this, _, _, cx| {
                            let ids = this.imports.iter().map(|p| p.id.clone()).collect();
                            this.import_hosts(ids, cx)
                        })))
                    }),
            )
    }

    fn counter(&self, name: &str, n: usize, color: u32) -> Div {
        let l10n = self.translator();
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().w(px(3.)).h(px(10.)).bg(hx(color)))
            .child(l10n.label(name))
            .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(tk().text_muted)).child(format!("{n:02}")))
    }

    fn render_quick(&self, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let l10n = self.translator();
        let tc = tk();
        let focused = self.pane == Pane::Quick;
        // X11 unmarks on pointer-down, before app dispatch. An inert painted
        // control has no pending click to carry into the next, unmarked frame.
        let composing = !focused && self.query.entry().is_some_and(|entry| entry.composition.active());
        let parsed = purrminal_remote::parse_quick(self.quick.text()).ok();
        let valid = parsed.is_some();
        let telnet = matches!(parsed, Some(purrminal_remote::QuickTarget::Telnet { .. }));
        let preview = match (&parsed, &self.quick_error) {
            (_, Some(e)) => div().text_color(hx(tc.danger)).child(e.clone()),
            (Some(q), None) => div().text_color(hx(tc.text_muted)).child(format!("→ {}", q.label())),
            _ => div().text_color(hx(tc.text_faint)).child(l10n.t("user@host:port · telnet://host · /dev/ttyUSB0@115200")),
        };
        div()
            .flex()
            .flex_col()
            .when(!short, |d| d.gap(px(6.)).px(px(18.)).pt(px(14.)))
            .when(short, |d| d.flex_shrink_0().min_w_0().px(px(8.)).py(px(3.)).gap(px(2.)))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        input_well("quick", "⟩", self.quick.text(), l10n.t("Quick connect"), focused, self.quick_error.is_some(), self.motion())
                            .flex_1()
                            .when(short, |d| d.min_w_0())
                            .cursor_text()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_input_pane(Pane::Quick);
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id(if composing { "quick-go-inactive" } else { "quick-go" })
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(14.))
                            .h(px(34.))
                            .bg(hx(if valid { tc.accent } else { tc.raised }))
                            .text_color(hx(if valid { tc.on_accent } else { tc.text_faint }))
                            .font_family(MONO)
                            .text_size(px(11.))
                            .child(l10n.caps("Connect"))
                            .child("↵")
                            .when(composing, |d| d.opacity(0.45))
                            .when(!composing, |d| d.cursor_pointer().on_click(cx.listener(|this, _, window, cx| {
                                this.quick_connect(QuickOpen::Default, window, cx);
                            }))),
                    ),
            )
            .when(!short || self.quick_error.is_some() || valid || !self.recents.quick.is_empty(), |d| d.child(div()
                .id("quick-context").flex().gap(px(10.)).font_family(MONO).text_size(px(11.))
                .when(short && !telnet, |v| v.min_w_0().h(px(20.)).overflow_x_scroll().whitespace_nowrap())
                .when(telnet && !short, |v| v.min_w_0().items_center().h(px(28.)))
                .when(telnet && short, |v| v.min_w_0().flex_col().items_start().gap(px(2.)))
                .when_some(parsed.filter(|_| telnet), |v, shown| {
                    let label = format!("{} · {}", l10n.t("Connect"),
                        l10n.telnet_mode_label(purrminal_config::TelnetInputMode::Readline));
                    // A press on one destination cannot become a release on another.
                    let purrminal_remote::QuickTarget::Telnet { host, port } = &shown else { return v };
                    let id = if composing { ElementId::from("quick-line-inactive") }
                        else { ElementId::NamedInteger(format!("quick-line:{host}").into(), u64::from(*port)) };
                    v.child(div().id(id).flex().flex_shrink_0().items_center()
                        .whitespace_nowrap().gap(px(6.)).px(px(7.)).h(px(26.))
                        .border_1().border_color(hx(tc.line_strong)).text_color(hx(tc.accent))
                        .child(label).child(kbd("Shift+Enter"))
                        .when(composing, |d| d.opacity(0.45))
                        .when(!composing, |d| d.cursor_pointer()
                            .hover(|d| d.bg(hx(tc.accent_wash)).border_color(hx(tc.accent)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.quick_connect(QuickOpen::LineButton(&shown), window, cx);
                            }))))
                })
                .when(!short || self.quick_error.is_some() || valid, |v| {
                    if short && telnet {
                        v.child(div().id("quick-line-endpoint").w_full().min_w_0().h(px(18.))
                            .overflow_x_scroll().whitespace_nowrap().child(preview))
                    } else {
                        v.child(preview.when(telnet, |p| p.flex_1().min_w_0().truncate()))
                    }
                })
                .when(!self.recents.quick.is_empty() && self.quick.text().is_empty(), |d| {
                d.child(div().flex_1()).child(l10n.label("history")).children(self.recents.quick.iter().take(3).enumerate().map(|(i, q)| {
                    let q2 = q.clone();
                    div()
                        .id(("qh", i))
                        .px(px(6.))
                        .border_1()
                        .border_color(hx(tc.line))
                        .text_color(hx(tc.text_muted))
                        .cursor_pointer()
                        .hover(|d| d.border_color(hx(tc.accent)))
                        .child(q.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.quick = FieldInput::plain(&q2);
                            this.set_input_pane(Pane::Quick);
                            cx.notify();
                        }))
                }))
            })))
    }

    fn render_row(&self, i: usize, row: &CatalogRow, short: bool, cx: &mut Context<Self>) -> AnyElement {
        let l10n = self.translator();
        let tc = tk();
        match row {
            CatalogRow::Header { key, title, count, collapsed, depth } => {
                let key2 = key.clone();
                div()
                    .id(("hdr", i))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(26.))
                    .when(short, |d| d.flex_shrink_0())
                    .pl(px(12. + *depth as f32 * 14.))
                    .pr(px(12.))
                    .mt(px(if i == 0 { 0. } else { 6. }))
                    .cursor_pointer()
                    .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(tc.text_faint)).child(if *collapsed { "▸" } else { "▾" }))
                    .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(tc.text_muted)).child(l10n.catalog_header(key, title)))
                    .child(div().flex_1().h(px(1.)).bg(hx(tc.line)))
                    .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(tc.text_faint)).child(format!("{count:02}")))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_group(&key2, cx)))
                    .into_any_element()
            }
            CatalogRow::Profile { id, depth, highlight } => {
                let Some(e) = self.catalog.entry(id) else { return div().into_any_element() };
                let selected = self.selected == Some(i);
                let live = self.links.values().any(|l| l.profile.id == *id && matches!(l.flow.state, FlowState::Connected { .. }));
                let recent = self.recents.get(id);
                let meta = match recent {
                    Some(r) => match &r.outcome {
                        purrminal_remote::Outcome::Connected => l10n.ago(purrminal_remote::recents::now().saturating_sub(r.at)),
                        purrminal_remote::Outcome::Failed(_) => l10n.t("failed").into(),
                    },
                    None => "—".into(),
                };
                let failed = matches!(recent.map(|r| &r.outcome), Some(purrminal_remote::Outcome::Failed(_)));
                let kc = e.color.as_deref().and_then(parse_color).unwrap_or(kind_color(e.kind));
                let id2 = id.clone();
                let id3 = id.clone();
                let armed = self.delete_armed.as_deref() == Some(id.as_str());
                div()
                    .id(("row", i))
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .h(px(ROW_H))
                    .when(short, |d| d.flex_shrink_0().overflow_hidden().whitespace_nowrap())
                    .pl(px(12. + *depth as f32 * 14.))
                    .pr(px(12.))
                    .when(selected, |d| d.bg(hx(tc.accent_wash)))
                    .when(!selected, |d| d.hover(|d| d.bg(hx(tc.hover))))
                    .when(selected, |d| d.child(div().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(hx(tc.accent))))
                    .child(div().w(px(3.)).h(px(16.)).bg(hx(kc)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(px(13.))
                                    .child(highlighted(&e.name, highlight, if selected { tc.text } else { 0xc4cdd5 }))
                                    .when(e.favorite, |d| d.child(div().text_color(hx(tc.signal)).text_size(px(11.)).child("★")))
                                    .when(live, |d| d.child(l10n.badge("live", tc.success))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(6.))
                                    .font_family(MONO)
                                    .text_size(px(10.5))
                                    .text_color(hx(tc.text_faint))
                                    .child(e.target())
                                    .when_some(e.via.clone(), |d, v| d.child(div().text_color(hx(tc.text_muted)).child(l10n.tf("via {}", &[&v])))),
                            ),
                    )
                    .when(!short, |d| d.children(e.tags.iter().take(2).map(|tag| tag_badge(tag, tc.text_muted))))
                    .child(l10n.badge(e.kind.label(), kind_color(e.kind)))
                    .child(div().w(px(56.)).flex().justify_end().font_family(MONO).text_size(px(10.5)).text_color(hx(if failed { tc.danger } else { tc.text_faint })).child(meta))
                    .when(armed, |d| d.child(div().absolute().inset_0().bg(hxa(tc.danger, 0.18)).flex().items_center().justify_end().pr(px(12.)).child(l10n.badge("Del again to delete", tc.danger))))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        // Favorites and Recent can repeat an entry in its normal group.
                        // Prefer the clicked occurrence, never a stale index for another ID.
                        this.selected = if this.rows.get(i).and_then(CatalogRow::profile_id) == Some(id2.as_str()) {
                            Some(i)
                        } else {
                            this.rows.iter().position(|r| r.profile_id() == Some(id2.as_str()))
                        };
                        this.set_input_pane(Pane::Search);
                        if ev.click_count() >= 2 {
                            this.connect_selected(window, cx);
                        }
                        cx.notify();
                    }))
                    .on_mouse_down(MouseButton::Middle, cx.listener(move |this, _, _, cx| this.toggle_favorite(&id3, cx)))
                    .into_any_element()
            }
        }
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let l10n = self.translator();
        let tc = tk();
        let Some(e) = self.selected_id().and_then(|id| self.catalog.entry(&id).cloned()) else {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .child(div().font_family(MONO).text_size(px(28.)).text_color(hx(tc.line_strong)).child("⌁"))
                .child(div().text_color(hx(tc.text_faint)).child(l10n.t("No connection selected")))
                .child(l10n.hint("Ctrl+N", l10n.t("new SSH profile")))
                .into_any_element();
        };
        let profile = self.config.profile(&e.id).cloned().or_else(|| self.imports.iter().find(|p| p.id == e.id).cloned());
        let recent = self.recents.get(&e.id).cloned();
        let kc = kind_color(e.kind);
        let (auth, keys, fwd): (String, Vec<String>, Vec<String>) = match profile.as_ref().map(|p| &p.kind) {
            Some(ProfileKind::Ssh(o)) => (
                l10n.ssh_auth_readout(o.auth),
                o.private_keys.clone(),
                o.forwarded_ports.iter().map(purrminal_remote::forwards::describe).collect(),
            ),
            _ => ("—".into(), vec![], vec![]),
        };
        let auth_uses_agent = matches!(profile.as_ref().map(|p| &p.kind), Some(ProfileKind::Ssh(o)) if matches!(o.auth, None | Some(purrminal_config::SshAuth::Agent)));
        let id = e.id.clone();
        let id2 = e.id.clone();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(18.))
            .child(
                plate(cut::MD, tc.raised, tc.surface, elevation::RAISED)
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(14.))
                    .child(div().flex().items_center().gap(px(8.)).child(l10n.badge(e.kind.label(), kc)).when(e.favorite, |d| d.child(l10n.badge("pinned", tc.signal))).child(div().flex_1()).child(literal_label(e.id.clone())))
                    .child(div().text_size(px(20.)).text_color(hx(tc.text)).child(e.name.clone()))
                    .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(kc)).child(e.target()))
                    .child(brackets(tc.line_strong, 6.)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(18.))
                    .child(l10n.readout("Group", e.group_path.clone().unwrap_or_else(|| "—".into()), tc.text))
                    .child(l10n.readout("Auth", auth, tc.text))
                    .child(l10n.readout("Via", e.via.clone().unwrap_or_else(|| l10n.t("direct").into()), tc.text))
                    .child(l10n.readout(
                        l10n.t("Last link"),
                        recent.as_ref().map(|r| l10n.ago(purrminal_remote::recents::now().saturating_sub(r.at))).unwrap_or_else(|| l10n.t("never").into()),
                        tc.text,
                    ))
                    .child(l10n.readout("Setup", recent.as_ref().and_then(|r| r.latency_ms).map(|l| format!("{l} ms")).unwrap_or_else(|| "—".into()), tc.signal))
                    .child(l10n.readout("Sessions", recent.as_ref().map(|r| r.count.to_string()).unwrap_or_else(|| "0".into()), tc.text)),
            )
            .when(!fwd.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(l10n.label("Port forwards"))
                        .children(fwd.iter().map(|f| div().font_family(MONO).text_size(px(11.5)).text_color(hx(tc.text_muted)).child(f.clone()))),
                )
            })
            .when(!keys.is_empty(), |d| {
                d.child(div().flex().flex_col().gap(px(4.)).child(l10n.label("Keys")).children(keys.iter().map(|k| div().font_family(MONO).text_size(px(11.5)).text_color(hx(tc.text_muted)).child(k.clone()))))
            })
            .when(!e.tags.is_empty(), |d| d.child(div().flex().flex_wrap().gap(px(6.)).children(e.tags.iter().map(|tag| tag_badge(tag, tc.text_muted)))))
            .when(e.imported, |d| d.child(self.render_import_banner(&e.id, cx)))
            .when(e.kind == Kind::Ssh && auth_uses_agent, |d| d.child(self.render_agent_keys()))
            .when_some(recent.as_ref().and_then(|r| match &r.outcome {
                purrminal_remote::Outcome::Failed(m) => Some(m.clone()),
                _ => None,
            }), |d, m| d.child(div().flex().gap(px(6.)).items_center().child(l10n.badge("last attempt", tc.danger)).child(div().text_size(px(12.)).text_color(hx(tc.danger)).child(m))))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("detail-connect")
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(16.))
                            .h(px(34.))
                            .bg(hx(tc.accent))
                            .text_color(hx(tc.on_accent))
                            .font_family(MONO)
                            .text_size(px(11.))
                            .cursor_pointer()
                            .child(l10n.caps("Connect"))
                            .child("↵")
                            .on_click(cx.listener(|this, _, window, cx| this.connect_selected(window, cx))),
                    )
                    .child(
                        div()
                            .id("detail-edit")
                            .flex()
                            .items_center()
                            .px(px(14.))
                            .h(px(34.))
                            .border_1()
                            .border_color(hx(tc.line_strong))
                            .text_color(hx(tc.text_muted))
                            .font_family(MONO)
                            .text_size(px(11.))
                            .cursor_pointer()
                            .hover(|d| d.border_color(hx(tc.accent)))
                            .child(l10n.caps("Edit"))
                            .on_click(cx.listener(move |this, _, _, cx| this.edit(Some(&id), DraftKind::Ssh, cx))),
                    )
                    .child(
                        div()
                            .id("detail-fav")
                            .flex()
                            .items_center()
                            .px(px(12.))
                            .h(px(34.))
                            .border_1()
                            .border_color(hx(tc.line_strong))
                            .text_color(hx(if e.favorite { tc.signal } else { tc.text_muted }))
                            .cursor_pointer()
                            .hover(|d| d.border_color(hx(tc.signal)))
                            .child(if e.favorite { "★" } else { "☆" })
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_favorite(&id2, cx))),
                    ),
            )
            .into_any_element()
    }

    fn render_browse(&mut self, compact_footer: bool, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let l10n = self.translator();
        let tc = tk();
        let rows: Vec<AnyElement> = self.rows.clone().iter().enumerate().map(|(i, r)| self.render_row(i, r, short, cx)).collect();
        let empty = self.rows.iter().all(|r| r.profile_id().is_none());
        let has_query = !self.query.text().is_empty();
        let search_focus = self.pane == Pane::Search;
        let placeholder = l10n.t("Filter  ·  #tag  type:serial  is:fav  @group");
        let search = if search_focus {
            let entry = self.query.entry().expect("Filter uses the scoped IME field");
            let content = div().flex().items_center().gap(px(4.)).min_w_0().overflow_hidden()
                .font_family(MONO).text_size(px(13.)).text_color(hx(tc.text))
                .child(self.ime_run(entry, cx))
                .when(!has_query && !entry.composition.active(), |d| {
                    d.child(div().min_w_0().truncate().text_color(hx(tc.text_faint)).child(placeholder))
                });
            dc::input_frame("search", "⌕", content, true, false, self.motion()).h(px(34.))
        } else {
            input_well("search", "⌕", self.query.text(), placeholder, false, false, self.motion())
        };
        let search = search.cursor_text().on_click(cx.listener(|this, _, _, cx| {
            this.set_input_pane(Pane::Search);
            cx.notify();
        }));
        let catalog = div()
            .id("rows")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .pb(px(8.))
            .children(rows)
            .when(empty, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(8.))
                        .py(px(if short { 8. } else { 40. }))
                        .child(div().text_color(hx(tc.text_muted)).child(if has_query { l10n.t("No matches") } else { l10n.t("No remote profiles yet") }))
                        .child(l10n.hint("Ctrl+N", l10n.t("new SSH profile")))
                        .child(l10n.hint("Ctrl+Shift+N", l10n.t("new serial profile")))
                        .child(l10n.hint("Tab", l10n.t("quick connect"))),
                )
            });
        if short {
            let preview = self.short_preview_scroll.as_ref().map(|(_, _, scroll)| scroll);
            let tab = |id: &'static str, text: &'static str, active| {
                div().id(id).flex().flex_shrink_0().items_center().h(px(24.)).px(px(7.))
                    .font_family(MONO).text_size(px(11.)).whitespace_nowrap().cursor_pointer()
                    .text_color(hx(if active { tc.accent } else { tc.text_muted }))
                    .when(active, |d| d.bg(hx(tc.accent_wash)).border_b_1().border_color(hx(tc.accent)))
                    .child(l10n.t(text))
            };
            return div().size_full().flex().flex_col()
                .child(div().flex().flex_shrink_0().items_center().gap(px(4.)).min_w_0()
                    .pl(px(cut::XL + 3.)).pr(px(8.)).h(px(28.)).border_b_1().border_color(hx(tc.line))
                    .child(l10n.label("Connections")).child(div().flex_1())
                    .child(tab("compact-filter-tab", "Filter", search_focus)
                        .on_click(cx.listener(|this, _, _, cx| { this.set_input_pane(Pane::Search); cx.notify(); })))
                    .child(tab("compact-quick-tab", "Quick connect", !search_focus)
                        .on_click(cx.listener(|this, _, _, cx| { this.set_input_pane(Pane::Quick); cx.notify(); }))))
                .child(if search_focus {
                    div().flex_shrink_0().min_w_0().px(px(8.)).py(px(3.)).child(search).into_any_element()
                } else { self.render_quick(true, cx).into_any_element() })
                .child(if let Some(scroll) = preview {
                    div().id("compact-browse-preview").flex_1().min_h_0().overflow_y_scroll().track_scroll(scroll)
                        .child(self.render_detail(cx)).into_any_element()
                } else { catalog.into_any_element() })
                .when_some(self.delete_error, |d, err| d.child(self.render_write_error(err, false)))
                .child(div().flex().flex_shrink_0().items_center().justify_between()
                    .h(px(26.)).pl(px(9.)).pr(px(cut::XL + 3.)).bg(hx(tc.chrome)).border_t_1().border_color(hx(tc.line))
                    .child(l10n.hint("Ctrl+N", "new").id("compact-new").cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| this.edit(None, DraftKind::Ssh, cx))))
                    .child(l10n.hint("F2", if preview.is_some() { "Results" } else { "Preview" }).id("compact-preview-toggle")
                        .when(!search_focus || empty, |d| d.opacity(0.45))
                        .when(search_focus && !empty, |d| d.cursor_pointer().on_click(cx.listener(|this, _, _, cx| this.toggle_short_preview(cx)))))
                    .child(l10n.hint("Tab", if search_focus { "Quick connect" } else { "Filter" })))
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(self.render_header(compact_footer))
            .child(self.render_quick(false, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .mt(px(14.))
                    .border_t_1()
                    .border_color(hx(tc.line))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .w(relative(0.58))
                            .min_h_0()
                            .border_r_1()
                            .border_color(hx(tc.line))
                            .child(
                                div().p(px(12.)).child(search)
                            )
                            .child(catalog),
                    )
                    .child(div().flex().flex_col().flex_1().min_w_0().child(self.render_detail(cx))),
            )
            .when_some(self.delete_error, |d, error| {
                d.child(div().px(px(18.)).py(px(4.)).flex_shrink_0().child(self.render_write_error(error, false)))
            })
            .child(self.render_footer(compact_footer, &[("↑↓", l10n.t("select")), ("↵", l10n.t("connect")), ("Tab", l10n.t("quick connect")), ("Ctrl+N", l10n.t("new")), ("Ctrl+E", l10n.t("edit")), ("Ctrl+D", l10n.t("pin")), ("Ctrl+I", l10n.t("import")), ("Esc", l10n.t("close"))]))
            .into_any_element()
    }

    fn render_write_error(&self, error: crate::config_file::SaveFailure, draft: bool) -> Div {
        use crate::config_file::SaveFailure::*;
        let l10n = self.translator();
        let title = if draft { l10n.t("Profile not saved.") } else { l10n.t("Profile not deleted.") };
        let why = match error {
            Blocked => l10n.t("Check Settings → Problems."),
            Changed if draft => l10n.t("Settings changed on disk. Note your edits before restarting."),
            Changed => l10n.t("Settings changed on disk. Restart to reload."),
            Busy => l10n.t("Settings are being saved elsewhere; try again"),
            UnsupportedEdit => l10n.t("This edit would discard unsupported fields. Use a compatible version to save it."),
            Other => l10n.t("Check settings folder permissions and retry."),
        };
        let tc = tk();
        div().min_w_0().flex_shrink_0().whitespace_normal()
            .border_l_2().border_color(hx(tc.danger)).pl(px(6.))
            .text_size(px(11.5)).text_color(hx(tc.danger)).child(format!("{title} {why}"))
    }

    fn render_footer(&self, compact: bool, hints: &[(&str, &str)]) -> impl IntoElement + use<> {
        let l10n = self.translator();
        let tc = tk();
        let message = |m: &String| {
            div().font_family(MONO).text_size(px(11.)).text_color(hx(tc.signal)).child(m.clone())
        };
        if compact {
            return div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .min_w_0()
                .min_h(px(32.))
                .gap(px(5.))
                .pl(px(18.))
                // The plate's diagonal bottom corner masks the rightmost pixels.
                .pr(px(cut::XL + 4.))
                .py(px(7.))
                .border_t_1()
                .border_color(hx(tc.line))
                .bg(hx(tc.chrome))
                .child(
                    div().flex().flex_wrap().items_center().min_w_0()
                        .gap_x(px(12.)).gap_y(px(5.))
                        .children(hints.iter().map(|(k, w)| {
                            l10n.hint(k, w).flex_shrink_0().whitespace_nowrap()
                        })),
                )
                // Alerts still show the full message; a footer message never
                // pushes shortcut pairs off-screen.
                .when_some(self.toast.as_ref(), |d, (m, _)| {
                    d.child(message(m).min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis())
                });
        }
        div()
            .flex()
            .items_center()
            .gap(px(16.))
            .px(px(18.))
            .h(px(32.))
            .border_t_1()
            .border_color(hx(tc.line))
            .bg(hx(tc.chrome))
            .children(hints.iter().map(|(k, w)| l10n.hint(k, w)))
            .child(div().flex_1())
            .when_some(self.toast.as_ref(), |d, (m, _)| d.child(message(m)))
    }

    // ---------------------------------------------------------- connect card

    fn render_pipeline(&self, card: &ConnectCard) -> impl IntoElement {
        let l10n = self.translator();
        let tc = tk();
        let (current, failed) = match &card.flow.state {
            FlowState::Connecting { stage, .. } => (Some(*stage), false),
            FlowState::VerifyHostKey { .. } => (Some(Stage::HostKey), false),
            FlowState::NeedSecret { .. } => (Some(Stage::Auth), false),
            FlowState::Failed { .. } => (Stage::ALL.iter().copied().find(|s| !card.flow.done.contains(s)), true),
            _ => (None, false),
        };
        let mut row = div().flex().items_center().w_full();
        for (i, s) in Stage::ALL.iter().enumerate() {
            let done = card.flow.done.contains(s);
            let active = current == Some(*s);
            let color = if active && failed { tc.danger } else if done { tc.accent } else if active { tc.signal } else { tc.line_strong };
            if i > 0 {
                let lit = done || active;
                row = row.child(div().flex_1().h(px(1.)).bg(hx(if lit { tc.accent } else { tc.line })).mx(px(6.)));
            }
            let node = div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .relative()
                        .w(px(22.))
                        .h(px(22.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_1()
                        .border_color(hx(color))
                        .when(done && !active, |d| d.bg(hxa(tc.accent, 0.15)))
                        .child(div().w(px(8.)).h(px(8.)).bg(hx(color)))
                        .when(active && !failed && !self.motion().reduced, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .border_1()
                                    .border_color(hx(tc.signal))
                                    .with_animation(("pulse", i), Animation::new(Duration::from_millis(1100)).repeat(), |el, p| el.opacity(1. - p)),
                            )
                        }),
                )
                .child(div().font_family(MONO).text_size(px(9.5)).text_color(hx(if done || active { tc.text } else { tc.text_faint })).child(l10n.caps(s.label())));
            row = row.child(node);
        }
        row
    }

    fn render_fingerprint(&self, key: &HostKeyView) -> impl IntoElement {
        let l10n = self.translator();
        let tc = tk();
        let changed = key.changed_line.is_some();
        let tone = if changed { tc.danger } else { tc.signal };
        let glyph = key.glyph();
        div()
            .flex()
            .gap(px(18.))
            .p(px(14.))
            .bg(hx(tc.sunken))
            .border_1()
            .border_color(hxa(tone, 0.5))
            .child(
                div().flex().flex_col().gap(px(1.)).p(px(4.)).border_1().border_color(hx(tc.line)).children(glyph.iter().map(|row| {
                    div().flex().gap(px(1.)).children(row.iter().map(|lit| div().w(px(9.)).h(px(9.)).bg(if *lit { hx(tone) } else { hx(tc.raised) })))
                })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .flex_1()
                    .child(div().flex().gap(px(18.)).child(l10n.readout("Algorithm", key.algorithm.clone(), tc.text)).child(l10n.readout("Endpoint", format!("{}:{}", key.host, key.port), tc.text)).child(l10n.readout("Digest", "SHA-256", tc.text_muted)))
                    .child(l10n.label("Fingerprint"))
                    .child(div().flex().flex_wrap().gap(px(6.)).children(key.grouped().into_iter().map(|g| {
                        div().px(px(4.)).bg(hx(tc.raised)).font_family(MONO).text_size(px(13.)).text_color(hx(tc.text)).child(g)
                    }))),
            )
    }

    fn render_connect(&self, card: &ConnectCard, cx: &mut Context<Self>) -> impl IntoElement {
        let l10n = self.translator();
        let tc = tk();
        let target = match &card.profile.kind {
            ProfileKind::Ssh(o) => format!("{}@{}:{}", o.user, o.host, o.port),
            _ => card.profile.name.clone(),
        };
        let elapsed = card.started.elapsed().as_secs_f32();
        let (status, tone, detail) = match &card.flow.state {
            FlowState::Connecting { detail, attempt, .. } => (if *attempt > 1 { l10n.tf("Retrying · attempt {}", &[attempt]) } else { l10n.t("Establishing link").into() }, tc.signal, detail.clone()),
            FlowState::VerifyHostKey { key, .. } if key.changed_line.is_some() => (l10n.t("Host key changed").into(), tc.danger, l10n.t("known_hosts holds a different key for this host").into()),
            FlowState::VerifyHostKey { .. } => (l10n.t("Verify host identity").into(), tc.signal, l10n.t("first contact — compare the fingerprint").into()),
            FlowState::NeedSecret { secret: Secret::Password { user, host }, .. } => (l10n.t("Password required").into(), tc.signal, format!("{user}@{host}")),
            FlowState::NeedSecret { secret: Secret::Passphrase { key_path }, .. } => (l10n.t("Key passphrase required").into(), tc.signal, key_path.clone()),
            FlowState::Failed { error, .. } => (l10n.td(&error.title), tc.danger, error.detail.clone()),
            FlowState::Cancelled => (l10n.t("Cancelled").into(), tc.text_muted, String::new()),
            FlowState::Connected { latency_ms, .. } => (l10n.t("Linked").into(), tc.success, format!("{latency_ms} ms")),
            _ => (String::new(), tc.text_muted, String::new()),
        };
        let busy = card.flow.busy();
        let body: AnyElement = match &card.flow.state {
            FlowState::VerifyHostKey { key, .. } => {
                let changed = key.changed_line.is_some();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(self.render_fingerprint(key))
                    .when(changed, |d| {
                        d.child(
                            div()
                                .p(px(10.))
                                .bg(hxa(tc.danger, 0.1))
                                .border_l_2()
                                .border_color(hx(tc.danger))
                                .text_size(px(12.))
                                .text_color(hx(tc.danger))
                                .child(l10n.tf(
                                    "Someone may be intercepting this connection. If the server was rebuilt, remove line {} of known_hosts first. Trusting once does not update known_hosts.",
                                    &[&key.changed_line.unwrap_or(0)],
                                )),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .when(!changed, |d| d.child(self.action_button("hk-save", l10n.t("Trust & remember"), "↵", true, cx.listener(|this, _, _, cx| this.answer_host_key(true, true, cx)))))
                            .child(self.action_button("hk-once", l10n.t("Trust once"), "O", changed, cx.listener(|this, _, _, cx| this.answer_host_key(true, false, cx))))
                            .child(self.action_button("hk-reject", l10n.t("Reject"), "Esc", false, cx.listener(|this, _, _, cx| this.answer_host_key(false, false, cx)))),
                    )
                    .into_any_element()
            }
            FlowState::NeedSecret { secret, error, tries, .. } => {
                let vault_open = self.vault.lock().map(|v| v.is_some()).unwrap_or(false);
                let is_pw = matches!(secret, Secret::Password { .. });
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(input_well("secret", if is_pw { l10n.t("Pass") } else { l10n.t("Key") }, &card.secret.masked(), if is_pw { l10n.t("Password") } else { l10n.t("Passphrase") }, true, error.is_some(), self.motion()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .text_size(px(11.5))
                            .when_some(error.clone(), |d, e| d.child(div().text_color(hx(tc.danger)).child(e)))
                            .child(div().flex_1())
                            .child(l10n.label(&l10n.tf("try {}/{}", &[&tries, &purrminal_remote::flow::MAX_SECRET_TRIES])))
                            .when(is_pw && vault_open, |d| {
                                d.child(
                                    div()
                                        .id("remember")
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .cursor_pointer()
                                        .child(div().w(px(12.)).h(px(12.)).border_1().border_color(hx(tc.accent)).when(card.remember, |d| d.bg(hx(tc.accent))))
                                        .child(div().text_color(hx(tc.text_muted)).child(l10n.t("Save to vault")))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Mode::Connect(c) = &mut this.mode {
                                                c.remember = !c.remember;
                                            }
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(is_pw && !vault_open, |d| d.child(div().text_color(hx(tc.text_faint)).child(l10n.t("vault locked · not saved")))),
                    )
                    .child(div().flex().gap(px(8.)).child(self.action_button("sec-ok", l10n.t("Unlock"), "↵", true, cx.listener(|this, _, _, cx| this.submit_secret(cx)))).child(self.action_button("sec-cancel", l10n.t("Cancel"), "Esc", false, cx.listener(|this, _, _, cx| this.cancel_connect(cx)))))
                    .into_any_element()
            }
            FlowState::Failed { error, attempt } => {
                let icon = match error.class {
                    ErrorClass::Network | ErrorClass::Timeout => "⌁",
                    ErrorClass::HostKeyChanged | ErrorClass::HostKeyRejected | ErrorClass::HostKeyUnknown => "⚠",
                    ErrorClass::Auth | ErrorClass::KeyLocked => "⚿",
                    _ => "✕",
                };
                let saved = self.config.profile(&card.profile.id).is_some();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .p(px(12.))
                            .bg(hxa(tc.danger, 0.07))
                            .border_l_2()
                            .border_color(hx(tc.danger))
                            .child(div().text_size(px(22.)).text_color(hx(tc.danger)).child(icon))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .flex_1()
                                    .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(tc.text)).child(error.detail.clone()))
                                    .when_some(error.hint.clone(), |d, h| d.child(div().text_size(px(12.)).text_color(hx(tc.text_muted)).child(l10n.t(&h).to_string()))),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(self.action_button("f-retry", l10n.t("Retry"), "↵", true, cx.listener(|this, _, _, cx| this.retry(cx))))
                            .when(saved, |d| {
                                let id = card.profile.id.clone();
                                d.child(self.action_button("f-edit", l10n.t("Edit profile"), "E", false, cx.listener(move |this, _, _, cx| this.edit(Some(&id), DraftKind::Ssh, cx))))
                            })
                            .child(self.action_button("f-back", l10n.t("Back"), "Esc", false, cx.listener(|this, _, _, cx| this.cancel_connect(cx))))
                            .child(div().flex_1())
                            .child(l10n.label(&l10n.tf("attempt {}", &[&attempt]))),
                    )
                    .into_any_element()
            }
            _ => div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div().relative().h(px(2.)).w_full().bg(hx(tc.line)).overflow_hidden().child(
                        div()
                            .absolute()
                            .top_0()
                            .h(px(2.))
                            .w(relative(0.22))
                            .bg(hx(tc.signal))
                            .motion_frame(self.motion(), "scan", || Animation::new(Duration::from_millis(1300)).repeat().with_easing(ease_in_out), 0.5, |el, p| el.left(relative(p * 1.1 - 0.22))),
                    ),
                )
                .child(div().flex().child(self.action_button("c-cancel", l10n.t("Cancel"), "Esc", false, cx.listener(|this, _, _, cx| this.cancel_connect(cx)))))
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .child(
                plate(cut::LG, tc.surface, scrim_backdrop(), elevation::MODAL)
                    .w(px(640.))
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .p(px(26.))
                    .child(div().absolute().top(px(-6.)).left(px(-6.)).right(px(-6.)).bottom(px(-6.)).child(brackets(tone, 12.)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(l10n.badge("SSH", tc.accent))
                            .child(literal_label(card.profile.name.clone()))
                            .child(div().flex_1())
                            .child(l10n.label("T+"))
                            .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(if busy { tc.signal } else { tc.text_muted })).child(format!("{elapsed:05.1}s"))),
                    )
                    .child(div().font_family(MONO).text_size(px(22.)).text_color(hx(tc.text)).child(target))
                    .child(self.render_pipeline(card))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_size(px(15.)).text_color(hx(tone)).child(status))
                            .child(div().font_family(MONO).text_size(px(11.5)).text_color(hx(tc.text_faint)).child(if detail.is_empty() { " ".into() } else { detail })),
                    )
                    .child(body),
            )
    }

    fn action_button(&self, id: &'static str, text: &str, key: &str, primary: bool, on: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Stateful<Div> {
        self.action_button_on(id, text, key, if primary { ButtonKind::Primary } else { ButtonKind::Secondary }, tk().surface, on)
    }

    fn action_button_on(&self, id: &'static str, text: &str, key: &str, kind: ButtonKind, backdrop: u32, on: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Stateful<Div> {
        let b = button(id, text, kind, backdrop);
        let b = if key.is_empty() { b } else { b.shortcut(key.to_string()) };
        b.build().on_click(on)
    }

    // ---------------------------------------------------------------- editor

    fn field_value(&self, edit: &EditState, f: Field, focused: bool) -> (String, bool) {
        let l10n = self.translator();
        let d = &edit.draft;
        let choice = |s: String| (format!("‹ {s} ›"), true);
        match f {
            Field::Group => choice(if d.group.is_empty() { l10n.t("none").into() } else { self.config.groups.iter().find(|g| g.id == d.group).map(|g| g.name.clone()).unwrap_or(d.group.clone()) }),
            Field::Auth => choice(match d.auth {
                None => l10n.t("auto (agent → keys → password)").into(),
                Some(a) => l10n.ssh_auth_label(a).into(),
            }),
            Field::JumpHost => choice(if d.jump_host.is_empty() { l10n.t("direct").into() } else { self.config.profile(&d.jump_host).map(|p| p.name.clone()).unwrap_or(d.jump_host.clone()) }),
            _ => {
                let text = if focused { edit.buffer.text().to_owned() } else { d.text(f).unwrap_or("").to_string() };
                (text, false)
            }
        }
    }

    /// The compact form occupies only 60% of the modal. Stack the field label
    /// above the switch there, so both arrows and every mode name remain usable.
    fn transport_choice_field(&self, edit: &EditState, field: Field, index: usize, compact: bool, short: bool, cx: &Context<Self>) -> Stateful<Div> {
        let l10n = self.translator();
        let tc = tk();
        let (label, prev, next, hint, help) = match field {
            Field::StopBits => {
                use purrminal_config::stop_bits::StopBits::*;
                let bits = edit.draft.stopbits;
                let label = |delta| match purrminal_remote::editor::cycle_stop_bits(bits, delta) {
                    One => "1",
                    OnePointFive => "1.5",
                    Two => "2",
                };
                let help = if bits == OnePointFive {
                    l10n.t("1.5 is unsupported. Choose 1 or 2 to connect.")
                } else {
                    l10n.t("Match the device’s stop bits.")
                };
                (label(0), label(-1), label(1), help, help)
            }
            Field::Parity => {
                let mode = edit.draft.parity;
                let label = |delta| l10n.serial_parity_label(purrminal_remote::editor::cycle_serial_parity(mode, delta));
                let help = l10n.serial_parity_help(mode);
                (label(0), label(-1), label(1), help, help)
            }
            Field::FlowControl => {
                let choice = |delta| l10n.serial_flow_choice(edit.draft.serial_flow.step(delta));
                let (label, help) = choice(0);
                (label, choice(-1).0, choice(1).0, help, help)
            }
            Field::TelnetInputMode => {
                let mode = edit.draft.telnet_input_mode;
                let label = |delta| l10n.telnet_mode_label(purrminal_remote::editor::cycle_telnet_input_mode(mode, delta));
                (label(0), label(-1), label(1), l10n.telnet_mode_hint(mode), l10n.telnet_mode_help(mode))
            }
            Field::TelnetOutputMode => {
                let mode = edit.draft.telnet_output_mode;
                let label = |delta| l10n.telnet_output_label(purrminal_remote::editor::cycle_telnet_output_mode(mode, delta));
                (label(0), label(-1), label(1), l10n.telnet_output_hint(mode), l10n.telnet_output_help(mode))
            }
            _ => unreachable!("not a transport choice"),
        };
        let focused = edit.field == index;
        let step = |id: &'static str, glyph: &'static str, key, delta, target| {
            div().id((id, index)).flex().items_center().justify_center().w(px(25.)).h(px(24.))
                .flex_shrink_0().cursor_pointer().text_color(hx(tc.accent))
                .hover(|d| d.bg(hx(tc.accent_wash)))
                .child(glyph).tooltip(dc::tooltip(target, Some(key)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.focus_field(index, cx);
                    this.cycle_field(delta, cx);
                }))
        };
        let (prev_id, value_id, next_id) = match field {
            Field::StopBits => ("edit-stop-bits-prev", "edit-stop-bits-value", "edit-stop-bits-next"),
            Field::Parity => ("edit-parity-prev", "edit-parity-value", "edit-parity-next"),
            Field::FlowControl => ("edit-flow-prev", "edit-flow-value", "edit-flow-next"),
            _ => ("edit-telnet-mode-prev", "edit-telnet-mode-value", "edit-telnet-mode-next"),
        };
        let switch = div().flex().items_center().border_1().border_color(hx(if focused { tc.accent } else { tc.line_strong }))
            .child(step(prev_id, "‹", "←", -1, prev))
            .child(div().id((value_id, index)).font_family(MONO).text_size(px(12.5)).text_color(hx(tc.text))
                .tooltip(dc::tooltip_detail(label, Some("← →"), help))
                .child(label))
            .child(step(next_id, "›", "→", 1, next));
        div().id(("field", index)).relative().flex().flex_shrink_0().min_w_0().px(px(14.)).py(px(if short { 4. } else { 7. }))
            .gap(px(if compact { 2. } else { 12. }))
            .when(compact, |d| d.flex_col())
            .when(focused, |d| d.bg(hx(tc.raised))
                .child(div().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(hx(tc.accent))))
            .child(div().when(!compact, |d| d.w(px(110.)).flex_shrink_0().pt(px(2.))).child(l10n.label(field.label())))
            .child(div().flex().flex_col().items_start().min_w_0().gap(px(2.)).when(!compact, |d| d.flex_1())
                .child(switch)
                .child(div().w_full().whitespace_normal().text_size(px(11.)).text_color(hx(tc.text_muted))
                    .child(if short { hint } else { help })))
            .on_click(cx.listener(move |this, _, _, cx| this.focus_field(index, cx)))
    }

    fn serial_device_field(&self, edit: &EditState, index: usize, compact: bool, short: bool, cx: &Context<Self>) -> Stateful<Div> {
        let l10n = self.translator();
        let tc = tk();
        let focused = edit.field == index;
        let value = if focused { edit.buffer.text() } else { &edit.draft.serial_port };
        let err = edit.errors.iter().find(|e| e.field == Field::SerialPort);
        let composing = edit.buffer.entry().is_some_and(|entry| entry.composition.active());
        // X11 can unmark before pointer-down dispatch. Don't transfer a
        // pending click on the composing frame to the now-enabled action.
        let browse = button(if composing { "serial-device-browse-inactive" } else { "serial-device-browse" },
            l10n.t("Browse"), ButtonKind::Secondary, tc.surface)
            .size(dc::ButtonSize::Small).shortcut("F2").disabled(composing).build()
            .tooltip(dc::tooltip(l10n.t("Browse serial devices"), Some("F2")))
            .when(!composing, |b| b.on_click(cx.listener(|this, _, _, cx| this.browse_serial_devices(cx))));
        let field = div().id("serial-device-input").flex().items_center().gap(px(2.)).min_w_0()
            .h(px(24.)).px(px(5.)).border_1().border_color(hx(if focused { tc.accent } else { tc.line_strong }))
            .bg(hx(tc.sunken)).cursor_text().overflow_hidden()
            .font_family(MONO).text_size(px(12.5)).text_color(hx(tc.text))
            .when(value.is_empty() && !focused, |d| d.child(div().truncate().text_color(hx(tc.text_faint)).child("/dev/ttyUSB0 · COM3")))
            .when(!value.is_empty(), |d| d.child(div().min_w_0().truncate().child(value.to_owned()))
                .tooltip(dc::tooltip(value.to_owned(), None)))
            .when(focused, |d| d.child(caret(self.motion())))
            .on_click(cx.listener(move |this, _, _, cx| this.focus_field(index, cx)));
        let label = l10n.label("Device");
        let control = if compact {
            div().flex().flex_col().min_w_0().gap(px(2.))
                .child(div().flex().items_center().justify_between().child(label).child(browse))
                .child(field.w_full())
        } else {
            div().flex().items_center().min_w_0().gap(px(12.))
                .child(div().w(px(110.)).flex_shrink_0().child(label)).child(field.flex_1()).child(browse)
        };
        div().id(("field", index)).relative().flex().flex_col().flex_shrink_0().min_w_0()
            .px(px(14.)).py(px(if short { 4. } else { 7. })).gap(px(2.))
            .when(focused, |d| d.bg(hx(tc.raised)).child(div().absolute().left_0().top_0().bottom_0()
                .w(px(2.)).bg(hx(if err.is_some() { tc.danger } else { tc.accent }))))
            .child(control)
            .when_some(err, |d, e| d.child(div().text_size(px(11.)).text_color(hx(tc.danger)).child(l10n.td(&e.message))))
    }

    fn render_serial_picker(&self, picker: &SerialPicker, short: bool, cx: &Context<Self>) -> Div {
        let l10n = self.translator();
        let tc = tk();
        let generation = picker.generation;
        let ready = picker.phase == SerialScanPhase::Ready;
        let loading = picker.phase == SerialScanPhase::Loading;
        let chosen = picker.selected.and_then(|i| picker.devices.get(i)).filter(|_| ready);
        let refresh_id = ElementId::NamedInteger(if loading { "serial-refresh-loading" } else { "serial-refresh" }.into(), generation);
        let refresh = button(refresh_id, l10n.t("Refresh"),
            ButtonKind::Secondary, tc.surface).size(dc::ButtonSize::Small).shortcut("Ctrl+R")
            .disabled(loading).build()
            .when(!loading, |b| b.on_click(cx.listener(move |this, _, _, cx| {
                if this.serial_picker().is_some_and(|p| p.generation == generation) { this.refresh_serial_devices(cx); }
            })));
        let header = div().flex().flex_col().flex_shrink_0().gap(px(3.)).pl(px(cut::XL + 6.))
            .pr(px(14.)).py(px(if short { 5. } else { 12. })).border_b_1().border_color(hx(tc.line))
            .child(div().flex().min_w_0().items_center().justify_between().gap(px(5.))
                .child(div().font_family(UI).text_size(px(16.)).text_color(hx(tc.text)).child(l10n.t("Serial devices")))
                .child(refresh))
            .child(div().text_size(px(11.)).text_color(hx(tc.text_muted)).child(l10n.t("Choosing a device only fills the draft.")));
        let notice = match picker.phase {
            SerialScanPhase::Loading => Some((l10n.t("Looking for serial devices…"), tc.text_muted)),
            SerialScanPhase::Busy => Some((l10n.t("The scan was busy. Refresh to try again."), tc.signal)),
            SerialScanPhase::Failed => Some((l10n.t("Could not list serial devices. Try Refresh or Manual entry."), tc.danger)),
            SerialScanPhase::Ready if picker.devices.is_empty() => Some((l10n.t("No devices found. You can still enter a path manually."), tc.text)),
            SerialScanPhase::Ready => None,
        };
        let body = if let Some((text, tone)) = notice {
            div().flex().flex_col().flex_1().min_h_0().justify_center().px(px(18.))
                .child(div().min_w_0().whitespace_normal().text_size(px(13.)).text_color(hx(tone)).child(text))
                .into_any_element()
        } else {
            // Render just the visible paths; don't clone the inventory on every
            // hover/scroll. Discard requests for a list replaced since render.
            uniform_list("serial-device-list", picker.devices.len(), cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let mut rows = Vec::with_capacity(range.len());
                if let Some(p) = this.serial_picker().filter(|p| p.generation == generation && p.phase == SerialScanPhase::Ready) {
                    for i in range {
                        let Some(path) = p.devices.get(i) else { break };
                        let active = p.selected == Some(i);
                        let exact = path.clone();
                        rows.push(div().id(device_id("serial-device-row", generation, path))
                            .w_full().h(px(DEVICE_ROW_H)).min_w_0().flex().items_center().px(px(12.)).gap(px(8.))
                            .border_l_2().border_color(hx(if active { tc.accent } else { tc.surface }))
                            .when(active, |d| d.bg(hx(tc.accent_wash)))
                            .when(!active, |d| d.hover(|s| s.bg(hx(tc.hover))))
                            .cursor_pointer().font_family(MONO).text_size(px(12.5)).text_color(hx(tc.text))
                            .child(div().w(px(10.)).flex_shrink_0().text_color(hx(tc.accent)).child(if active { "›" } else { "" }))
                            .child(div().min_w_0().flex_1().truncate().child(path.clone()))
                            .tooltip(dc::tooltip(path.clone(), None))
                            .on_click(cx.listener(move |this, _, _, cx| this.select_serial_device(generation, &exact, cx))));
                    }
                }
                rows
            })).track_scroll(picker.scroll.clone()).flex_1().min_h_0().w_full().into_any_element()
        };
        let mut use_device = button(chosen.map_or_else(|| ElementId::from("serial-use-inactive"), |path| device_id("serial-use", generation, path)),
            l10n.t("Use device"), ButtonKind::Primary, tc.chrome)
            .size(dc::ButtonSize::Small).shortcut("↵").disabled(chosen.is_none()).build();
        if let Some(path) = chosen {
            let path = path.clone();
            use_device = use_device.on_click(cx.listener(move |this, _, _, cx| this.choose_serial_device(generation, &path, cx)));
        }
        let manual = button(ElementId::NamedInteger("serial-manual".into(), generation), l10n.t("Manual entry"), ButtonKind::Secondary, tc.chrome)
            .size(dc::ButtonSize::Small).shortcut("Esc").build()
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.serial_picker().is_some_and(|p| p.generation == generation) { this.close_serial_picker(false, cx); }
            }));
        div().size_full().flex().flex_col().min_w_0().min_h_0().child(header).child(body)
            .when(ready && !picker.devices.is_empty(), |d| {
                d.child(div().flex().items_center().flex_shrink_0().min_w_0().h(px(27.))
                    .px(px(12.)).gap(px(7.)).border_t_1().border_color(hx(tc.line)).bg(hx(tc.sunken))
                    .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(tc.text_muted))
                        .child(if chosen.is_some() { "←→" } else { "↑↓" }))
                    .child(if let Some(path) = chosen {
                        div().id(device_id("serial-path", generation, path)).flex().flex_1().min_w_0()
                            .overflow_x_scroll().track_scroll(&picker.path_scroll).whitespace_nowrap()
                            .tooltip(dc::tooltip_detail(l10n.t("Device path"), Some("← →"), path.clone()))
                            .child(div().flex_shrink_0().font_family(MONO).text_size(px(12.)).text_color(hx(tc.text)).child(path.clone()))
                            .into_any_element()
                    } else {
                        div().text_size(px(11.5)).text_color(hx(tc.text_muted)).child(l10n.t("Select a device")).into_any_element()
                    }))
            })
            .child(div().flex().flex_wrap().items_center().justify_between().flex_shrink_0()
                .pl(px(12.)).pr(px(cut::XL + 5.)).py(px(if short { 5. } else { 9. })).gap(px(5.))
                .bg(hx(tc.chrome)).border_t_1().border_color(hx(tc.line)).child(manual).child(use_device))
    }

    fn render_edit(&self, edit: &EditState, compact_footer: bool, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let l10n = self.translator();
        let tc = tk();
        let fields = edit.draft.fields();
        let discard_key = if edit.serial_escape_latched { "Tab → Esc" } else { "Esc" };
        let new = edit.draft.id.is_none();
        let kinds = [(DraftKind::Ssh, "SSH", "Ctrl+1"), (DraftKind::Serial, l10n.t("Serial"), "Ctrl+2"), (DraftKind::Telnet, l10n.t("Telnet"), "Ctrl+3")];
        let rows = fields.iter().enumerate().map(|(i, f)| {
            if *f == Field::SerialPort {
                return self.serial_device_field(edit, i, compact_footer, short, cx);
            }
            if matches!(f, Field::StopBits | Field::Parity | Field::FlowControl | Field::TelnetInputMode | Field::TelnetOutputMode) {
                return self.transport_choice_field(edit, *f, i, compact_footer, short, cx);
            }
            let focused = i == edit.field;
            let err = edit.errors.iter().find(|e| e.field == *f).map(|e| l10n.td(&e.message));
            let (value, is_choice) = self.field_value(edit, *f, focused);
            let multiline = matches!(f, Field::Keys | Field::Forwards);
            let lines: Vec<String> = if multiline { value.split('\n').map(String::from).collect() } else { vec![value.clone()] };
            let placeholder = match f {
                Field::Host => "10.0.0.5 or host.example",
                Field::Tags => "prod, db",
                Field::Keys => "~/.ssh/id_ed25519 (one per line; empty = defaults)",
                Field::Forwards => "L 8080:localhost:80   R 9000:localhost:3000   D 1080",
                _ => "",
            };
            let ime = edit.buffer.entry().filter(|_| focused).map(|entry| {
                self.ime_run(entry, cx).font_family(MONO).text_size(px(12.5))
                    .text_color(hx(tc.text)).into_any_element()
            });
            let show_plain = ime.is_none();
            let n_lines = lines.len();
            div()
                .id(("field", i))
                .relative()
                .flex()
                .gap(px(12.))
                .px(px(14.))
                .py(px(if short { 4. } else { 7. }))
                .when(focused, |d| d.bg(hx(tc.raised)))
                .hover(|d| d.bg(hx(tc.hover)))
                .when(focused, |d| d.child(div().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(hx(if err.is_some() { tc.danger } else { tc.accent }))))
                .child(div().w(px(110.)).pt(px(2.)).child(l10n.label(f.label())))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .children(ime)
                        .children(lines.into_iter().enumerate().filter(|_| show_plain).map(|(li, line)| {
                            let last = li + 1 == n_lines;
                            div()
                                .flex()
                                .items_center()
                                .font_family(MONO)
                                .text_size(px(12.5))
                                .text_color(hx(if is_choice { tc.accent } else { tc.text }))
                                .when(line.is_empty() && !focused && li == 0, |d| d.child(div().text_color(hx(tc.text_faint)).child(placeholder.to_string())))
                                .when(!line.is_empty(), |d| d.child(line.clone()))
                                .when(focused && !is_choice && last, |d| d.child(caret(self.motion())))
                        }))
                        .when_some(err, |d, e| d.child(div().text_size(px(11.)).text_color(hx(tc.danger)).child(e))),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.focus_field(i, cx)))
        });
        let preview = edit.draft.to_profile(&self.config);
        let entry = Entry::from_profile(&preview, &self.config);
        let fwd_preview: Vec<String> = match &preview.kind {
            ProfileKind::Ssh(o) => o.forwarded_ports.iter().map(purrminal_remote::forwards::describe).collect(),
            _ => vec![],
        };
        let chain: Vec<String> = match &preview.kind {
            ProfileKind::Ssh(o) => {
                let mut v = vec![l10n.t("this machine").to_string()];
                let mut cur = o.jump_host.clone();
                let mut guard = 0;
                let mut hops = vec![];
                while let Some(j) = cur {
                    guard += 1;
                    if guard > 8 {
                        break;
                    }
                    match self.config.profile(&j) {
                        Some(p) => {
                            hops.push(p.name.clone());
                            cur = match &p.kind {
                                ProfileKind::Ssh(o) => o.jump_host.clone(),
                                _ => None,
                            };
                        }
                        None => break,
                    }
                }
                hops.reverse();
                v.extend(hops);
                v.push(if preview.name.is_empty() { l10n.t("target").into() } else { preview.name.clone() });
                v
            }
            _ => vec![],
        };
        let title = || div().font_family(MONO).text_size(px(12.)).text_color(hx(tc.text))
            .child(l10n.caps(if new { l10n.t("New connection") } else { l10n.t("Edit connection") }));
        let dot = || div().w(px(8.)).h(px(8.)).bg(hx(tc.signal));
        let kind_tabs = div().flex()
            .when(compact_footer, |d| d.min_w_0().flex_wrap().gap_y(px(4.)))
            .children(kinds.iter().map(|(k, name, key)| {
                let active = edit.draft.kind == *k;
                let k2 = *k;
                div()
                    .id(SharedString::from(format!("kind-{name}")))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(12.))
                    .h(px(26.))
                    .when(compact_footer, |d| d.flex_shrink_0().whitespace_nowrap())
                    .border_1()
                    .border_color(hx(if active { tc.accent } else { tc.line }))
                    .bg(hx(if active { tc.accent_wash } else { tc.surface }))
                    .text_color(hx(if active { tc.accent } else if new { tc.text_muted } else { tc.text_faint }))
                    .font_family(MONO)
                    .text_size(px(10.5))
                    .when(new, |d| d.cursor_pointer())
                    .child(l10n.caps(name))
                    .child(div().text_color(hx(tc.text_faint)).text_size(px(9.)).child(key.to_string()))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_draft_kind(k2, cx)))
            }));
        let header = div().flex().border_b_1().border_color(hx(tc.line));
        let header = if compact_footer {
            header.flex_col().flex_shrink_0().min_w_0().gap(px(5.))
                .px(px(18.)).py(px(if short { 4. } else { 7. }))
                .child(div().flex().items_center().gap(px(8.)).pl(px(cut::XL + 4. - 18.)).child(dot()).child(title()))
                .child(kind_tabs)
        } else {
            header.items_center().gap(px(14.)).px(px(18.)).h(px(44.))
                .child(dot()).child(title()).child(div().flex_1()).child(kind_tabs)
        };
        let actions = || div().flex().gap(px(8.))
            .when(compact_footer, |d| d.min_w_0().flex_wrap().whitespace_nowrap())
            .child(self.action_button("save", l10n.t("Save"), "Ctrl+S", true, cx.listener(|this, _, window, cx| this.save_draft(false, window, cx))))
            .child(self.action_button("save-go", l10n.t("Save & connect"), "Ctrl+↵", false, cx.listener(|this, _, window, cx| this.save_draft(true, window, cx))));
        let errors = || (!edit.errors.is_empty()).then(|| {
            div().text_size(px(11.5)).text_color(hx(tc.danger)).child(l10n.tf("{} field(s) need attention", &[&edit.errors.len()]))
        });
        let write_error = || edit.save_error.map(|e| self.render_write_error(e, true));
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .child(
                div().flex().flex_1().min_h_0()
                    .child(div().id("form").flex().flex_col().w(relative(0.6)).py(px(if short { 4. } else { 8. }))
                        .overflow_y_scroll().border_r_1().border_color(hx(tc.line))
                        .when(short || matches!(edit.draft.kind, DraftKind::Telnet | DraftKind::Serial), |d| d.track_scroll(&self.short_edit_scroll)).children(rows))
                    .child({
                        let preview_panel = div()
                            .flex()
                            .flex_col()
                            .when(!compact_footer, |d| d.flex_1())
                            .min_w_0()
                            .gap(px(14.))
                            .p(px(18.))
                            .child(l10n.label("Preview"))
                            .when_some(entry, |d, e| {
                                d.child(
                                    plate(cut::MD, tc.raised, tc.surface, elevation::RAISED)
                                        .flex()
                                        .flex_col()
                                        .gap(px(6.))
                                        .p(px(14.))
                                        .child(div().flex().gap(px(6.)).child(l10n.badge(e.kind.label(), kind_color(e.kind))).when(edit.draft.favorite, |d| d.child(l10n.badge("pinned", tc.signal))).children(e.tags.iter().map(|tg| tag_badge(tg, tc.text_muted))))
                                        .child(div().text_size(px(18.)).text_color(hx(tc.text)).child(if e.name.is_empty() { l10n.t("Untitled").to_string() } else { e.name.clone() }))
                                        .child(
                                            // Wrap the complete literal target inside its column. Exceptionally
                                            // long values can scroll without moving the editor actions.
                                            div().id("edit-preview-target").flex().flex_col().min_w_0().max_h(px(84.)).overflow_y_scroll()
                                                .child(div().w_full().min_w_0().flex_shrink_0().whitespace_normal()
                                                    .font_family(MONO).text_size(px(12.)).text_color(hx(kind_color(e.kind))).child(e.target())),
                                        )
                                        .child(literal_label(preview.id.clone()))
                                        .child(brackets(tc.line_strong, 6.)),
                                )
                            })
                            .when(chain.len() > 2, |d| {
                                let n = chain.len();
                                d.child(div().flex().flex_col().gap(px(6.)).child(l10n.label("Route")).child(div().flex().flex_wrap().items_center().gap(px(6.)).children(chain.iter().enumerate().map(move |(i, hop)| {
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(div().px(px(6.)).py(px(2.)).border_1().border_color(hx(if i + 1 == n { tc.accent } else { tc.line_strong })).font_family(MONO).text_size(px(11.)).text_color(hx(tc.text)).child(hop.clone()))
                                        .when(i + 1 < n, |d| d.child(div().text_color(hx(tc.text_faint)).child("──▶")))
                                }))))
                            })
                            .when(!fwd_preview.is_empty(), |d| {
                                d.child(div().flex().flex_col().gap(px(4.)).child(l10n.label("Tunnels")).children(fwd_preview.iter().map(|f| div().font_family(MONO).text_size(px(11.5)).text_color(hx(tc.signal)).child(f.clone()))))
                            })
                            .when(!compact_footer, |d| {
                                d.child(div().flex_1()).child(actions()).when_some(write_error(), |d, warning| d.child(warning)).when_some(errors(), |d, warning| d.child(warning))
                            });
                        if compact_footer {
                            div().id("compact-edit-preview").flex().flex_col().flex_1()
                                .min_w_0().min_h_0().overflow_y_scroll().child(preview_panel).into_any_element()
                        } else {
                            preview_panel.into_any_element()
                        }
                    }),
            )
            // Actions use the modal's full width, not the 40% preview column.
            .when(compact_footer, |d| {
                d.child(div().flex().flex_col().flex_shrink_0().min_w_0()
                    .px(px(18.)).py(px(if short { 3. } else { 6. })).gap(px(4.)).border_t_1().border_color(hx(tc.line))
                    .child(actions()).when_some(write_error(), |d, warning| d.child(warning)).when_some(errors(), |d, warning| d.child(warning)))
            })
            .child(if short && edit.draft.kind == DraftKind::Serial {
                // Short arrays let the strip wrap at narrow widths without
                // pushing the form below the fold. Save is already labelled.
                self.render_footer(compact_footer, &[("Tab", l10n.t("next field")), ("F2", l10n.t("devices")), (discard_key, l10n.t("discard"))])
            } else if short {
                // Keep the draft rows visible; Save already shows its key.
                self.render_footer(compact_footer, &[("Tab", l10n.t("next field")), (discard_key, l10n.t("discard"))])
            } else {
                let mut hints = vec![("Tab", l10n.t("next field")), ("←→", l10n.t("change option"))];
                if edit.draft.kind == DraftKind::Serial { hints.push(("F2", l10n.t("devices"))); }
                hints.extend([("Ctrl+F", l10n.t("pin")), ("Ctrl+S", l10n.t("save")), (discard_key, l10n.t("discard"))]);
                self.render_footer(compact_footer, &hints)
            })
    }

    // ------------------------------------------------------------- alerts

    fn render_alerts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let l10n = self.translator();
        let tc = tk();
        let now = self.now_ms();
        let mut cards = vec![];
        let mut panes: Vec<_> = self.links.iter().collect();
        panes.sort_by_key(|(p, _)| **p);
        for (pane, l) in panes {
            let pane = *pane;
            let (title, detail, tone, fraction) = match &l.flow.state {
                FlowState::Reconnecting { attempt, at_ms, reason } => {
                    let wait = at_ms.saturating_sub(now);
                    let total = l.flow.policy.delay_ms(*attempt).max(1);
                    (l10n.tf("Link lost · retry {}/{}", &[&attempt, &l.flow.policy.max_attempts]), l10n.tf("{} · next in {}s", &[&l10n.t(reason), &format!("{:.1}", wait as f32 / 1000.)]), tc.signal, 1. - wait as f32 / total as f32)
                }
                FlowState::Connecting { attempt, detail, .. } => (l10n.tf("Reconnecting · attempt {}", &[&attempt]), detail.clone(), tc.signal, 1.),
                FlowState::Failed { error, .. } => (l10n.t("Reconnect failed").into(), l10n.td(&error.title), tc.danger, 0.),
                _ => continue,
            };
            cards.push(
                plate(cut::MD, tc.surface, tc.canvas, elevation::OVERLAY)
                    .w(px(330.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(12.))
                    .child(div().absolute().left_0().top_0().bottom_0().w(px(3.)).bg(hx(tone)))
                    .child(brackets(tone, 6.))
                    .child(div().flex().items_center().gap(px(8.)).child(div().w(px(6.)).h(px(6.)).bg(hx(tone))).child(div().font_family(MONO).text_size(px(11.)).text_color(hx(tone)).child(l10n.caps(&title))))
                    .child(div().text_size(px(13.)).text_color(hx(tc.text)).child(l.profile.name.clone()))
                    .child(div().font_family(MONO).text_size(px(11.)).text_color(hx(tc.text_faint)).child(detail))
                    .child(meter(fraction, 24, tone, 304.))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(self.action_button_on(if pane % 2 == 0 { "rc-now-a" } else { "rc-now-b" }, l10n.t("Retry now"), "", ButtonKind::Primary, tc.surface, cx.listener(move |this, _, _, cx| this.reconnect_now(pane, cx))))
                            .child(self.action_button_on(if pane % 2 == 0 { "rc-stop-a" } else { "rc-stop-b" }, l10n.t("Stop"), "", ButtonKind::Ghost, tc.surface, cx.listener(move |this, _, _, cx| this.stop_reconnect(pane, cx)))),
                    )
                    .into_any_element(),
            );
        }
        if let Some((m, _)) = &self.toast {
            let tone = if m.contains("fail") || m.contains("error") || m.contains("失败") || m.contains("错误") { Tone::Danger } else if m.contains("reconnected") || m.contains("saved") || m.contains("已重连") || m.contains("已保存") || m.contains("导入") { Tone::Success } else { Tone::Info };
            let (title, body) = m.split_once(" · ").map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or_else(|| (m.clone(), String::new()));
            cards.push(dc::localized_toast(ElementId::Name(format!("remote-toast-{}", m.len()).into()), tone,
                Locale::for_config(&self.config), self.motion(), title, body, Duration::from_secs(4)).into_any_element());
        }
        if cards.is_empty() {
            return None;
        }
        Some(div().absolute().right(px(16.)).bottom(px(16.)).flex().flex_col().items_end().gap(px(8.)).children(cards).into_any_element())
    }
}

impl Render for RemoteHub {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tc = tk();
        if !self.open {
            return match self.render_alerts(cx) {
                Some(a) => div().absolute().inset_0().child(a).into_any_element(),
                None => div().into_any_element(),
            };
        }
        // At 92% of a narrow viewport the full single-row footer can
        // exceed the plate width, especially in English.
        let viewport = window.viewport_size();
        let compact_footer = viewport.width < px(900.);
        let short_browse = short_browse_layout(viewport) && matches!(self.mode, Mode::Browse);
        let short_edit = compact_footer && viewport.height < px(340.) && matches!(self.mode, Mode::Edit(_));
        let preview_id = if short_browse && self.short_browse_preview && self.pane == Pane::Search {
            self.selected.and_then(|i| self.rows.get(i)).and_then(CatalogRow::profile_id)
        } else { None };
        match preview_id {
            Some(id) if !self.short_preview_scroll.as_ref().is_some_and(|(size, old_id, _)| *size == viewport && old_id == id) => {
                self.short_preview_scroll = Some((viewport, id.to_owned(), ScrollHandle::new()));
            }
            None => self.short_preview_scroll = None,
            _ => {}
        }
        let content: AnyElement = match &self.mode {
            Mode::Browse => self.render_browse(compact_footer, short_browse, cx).into_any_element(),
            Mode::Edit(e) => match self.serial_picker() {
                Some(p) => self.render_serial_picker(p, short_edit, cx).into_any_element(),
                None => self.render_edit(e, compact_footer, short_edit, cx).into_any_element(),
            },
            Mode::Connect(_) => {
                let Mode::Connect(card) = std::mem::replace(&mut self.mode, Mode::Browse) else { unreachable!() };
                let el = self.render_connect(&card, cx).into_any_element();
                self.mode = Mode::Connect(card);
                el
            }
        };
        let connect = matches!(self.mode, Mode::Connect(_));
        div()
            .id("remote-hub")
            .absolute()
            .inset_0()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .bg(hxa(tc.scrim, 0.82))
            .flex()
            .items_center()
            .justify_center()
            .font_family(UI)
            .text_color(hx(tc.text))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(if connect {
                div().size_full().child(content).into_any_element()
            } else {
                plate(cut::XL, tc.surface, scrim_backdrop(), elevation::MODAL)
                    .w(relative(0.92))
                    .max_w(px(1080.))
                    .h(relative(if short_edit || short_browse { 0.98 } else { 0.9 }))
                    .max_h(px(720.))
                    .child(content)
                    .into_any_element()
            })
            .when_some(self.render_alerts(cx), |d, a| d.child(a))
            .into_any_element()
    }
}


#[cfg(test)]
mod serial_picker_keys {
    use super::*;

    #[::core::prelude::v1::test]
    fn editor_shortcuts_and_modified_accept_are_inert() {
        let ctrl = Modifiers { control: true, ..Modifiers::default() };
        for key in ["s", "enter", "escape", "n", "e", "1", "2", "3", "v", "f2"] {
            assert_eq!(device_key(key, ctrl, false), None, "{key}");
        }
        assert_eq!(device_key("r", ctrl, false), Some(DeviceKey::Refresh));
        assert_eq!(device_key("r", ctrl, true), None);
        for key in ["enter", "escape"] {
            assert_eq!(device_key(key, Modifiers::default(), true), None);
            assert_eq!(device_key(key, Modifiers { shift: true, ..Modifiers::default() }, false), None);
        }
        assert_eq!(device_key("down", Modifiers::default(), true), Some(DeviceKey::Step(1)));
        assert_eq!(device_key("enter", Modifiers::default(), false), Some(DeviceKey::Accept));
        assert_eq!(device_key("escape", Modifiers::default(), false), Some(DeviceKey::Manual));
    }

    #[::core::prelude::v1::test]
    fn pointer_targets_do_not_survive_a_path_or_snapshot_change() {
        let row = device_id("row", 1, "/dev/é @ 4");
        assert_ne!(row, device_id("row", 2, "/dev/é @ 4"));
        assert_ne!(row, device_id("row", 1, "/dev/é @ 4"));
        assert_ne!(row, device_id("use", 1, "/dev/é @ 4"));
    }
}
