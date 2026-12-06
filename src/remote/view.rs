//! Rendering and keyboard handling for [`RemoteHub`].

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use purrminal_config::ProfileKind;
use purrminal_remote::catalog::{step_selection, CatalogRow, Entry, Kind};
use purrminal_remote::editor::{DraftKind, Field};
use purrminal_remote::flow::{ErrorClass, FlowState, HostKeyView, Secret, Stage};
use purrminal_remote::humanize;

use super::style::*;
use super::text_field::TextField;
use super::{ConnectCard, EditState, Mode, Pane, RemoteHub};

const ROW_H: f32 = 34.;

fn caret() -> impl IntoElement {
    div()
        .w(px(7.))
        .h(px(14.))
        .bg(hx(tk().accent))
        .with_animation("caret", Animation::new(Duration::from_millis(1000)).repeat(), |el, t| el.opacity(if t < 0.55 { 1. } else { 0.15 }))
}

/// A sunken input well with a caps label notch and caret.
fn input_well(id: &'static str, glyph: &str, text: &str, placeholder: &str, focused: bool, invalid: bool) -> Stateful<Div> {
    let t = tk();
    let border = if invalid { t.danger } else if focused { t.accent } else { t.line };
    div()
        .id(id)
        .relative()
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(34.))
        .px(px(10.))
        .bg(hx(t.sunken))
        .border_1()
        .border_color(hx(border))
        .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(if focused { t.accent } else { t.text_faint })).child(glyph.to_string()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(1.))
                .font_family(MONO)
                .text_size(px(13.))
                .when(text.is_empty(), |d| d.child(div().text_color(hx(t.text_faint)).child(placeholder.to_string())))
                .when(!text.is_empty(), |d| d.child(div().text_color(hx(t.text)).child(text.to_string())))
                .when(focused, |d| d.child(caret())),
        )
        .when(focused, |d| d.child(brackets(t.accent, 5.)))
}

fn highlighted(name: &str, hl: &[usize], base: u32) -> Div {
    let t = tk();
    let mut row = div().flex().min_w_0().overflow_hidden();
    let mut run = String::new();
    let mut run_hl = false;
    for (i, c) in name.chars().enumerate() {
        let h = hl.contains(&i);
        if h != run_hl && !run.is_empty() {
            row = row.child(div().text_color(hx(if run_hl { t.accent } else { base })).child(std::mem::take(&mut run)));
        }
        run_hl = h;
        run.push(c);
    }
    if !run.is_empty() {
        row = row.child(div().text_color(hx(if run_hl { t.accent } else { base })).child(run));
    }
    row
}

impl RemoteHub {
    // ---------------------------------------------------------------- keys

    pub(super) fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        let k = ev.keystroke.key.as_str();
        let m = ev.keystroke.modifiers;
        let ctrl = m.control || m.platform;
        let typed = ev.keystroke.key_char.clone().filter(|_| !ctrl && !m.alt);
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
        let field = match self.pane {
            Pane::Search => &mut self.query,
            Pane::Quick => &mut self.quick,
        };
        let mut changed = false;
        match (k, ctrl) {
            ("escape", _) => {
                if !field.text.is_empty() {
                    field.clear();
                    changed = true;
                } else {
                    self.hide(cx);
                    return;
                }
            }
            ("tab", _) => {
                self.pane = if self.pane == Pane::Search { Pane::Quick } else { Pane::Search };
            }
            ("up", _) => {
                self.selected = step_selection(&self.rows, self.selected, -1);
                self.delete_armed = None;
            }
            ("down", _) => {
                self.selected = step_selection(&self.rows, self.selected, 1);
                self.delete_armed = None;
            }
            ("pageup", _) => self.selected = step_selection(&self.rows, self.selected, -8),
            ("pagedown", _) => self.selected = step_selection(&self.rows, self.selected, 8),
            ("enter", _) => {
                if self.pane == Pane::Quick {
                    self.quick_connect(window, cx);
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

    #[allow(clippy::too_many_arguments)]
    fn edit_key(&mut self, k: &str, ctrl: bool, shift: bool, typed: Option<String>, clip: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Edit(edit) = &mut self.mode else { return };
        let fields = edit.draft.fields();
        let field = fields[edit.field];
        let multiline = matches!(field, Field::Keys | Field::Forwards);
        let cur = edit.field;
        match (k, ctrl) {
            ("escape", _) => {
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
            ("space", false) if matches!(field, Field::Group | Field::Auth | Field::JumpHost | Field::Parity) => return self.cycle_field(1, cx),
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
            Self::sync_buffer_pub(edit);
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

    pub(super) fn sync_buffer_pub(edit: &mut EditState) {
        let fields = edit.draft.fields();
        if let Some(f) = fields.get(edit.field) {
            if let Some(t) = edit.draft.text_mut(*f) {
                *t = edit.buffer.text.clone();
            }
        }
    }

    // ------------------------------------------------------------- render

    fn render_header(&self) -> impl IntoElement {
        let t = tk();
        let live = self.links.values().filter(|l| matches!(l.flow.state, FlowState::Connected { .. })).count();
        let count = |k: Kind| self.catalog.count(k);
        div()
            .flex()
            .items_center()
            .gap(px(14.))
            .px(px(18.))
            .h(px(44.))
            .border_b_1()
            .border_color(hx(t.line))
            .child(div().w(px(8.)).h(px(8.)).bg(hx(t.accent)))
            .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(t.text)).child(caps("Connections")))
            .child(div().w(px(1.)).h(px(16.)).bg(hx(t.line_strong)))
            .child(self.counter("SSH", count(Kind::Ssh), kind_color(Kind::Ssh)))
            .child(self.counter("Serial", count(Kind::Serial), kind_color(Kind::Serial)))
            .child(self.counter("Telnet", count(Kind::Telnet), kind_color(Kind::Telnet)))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(hx(if live > 0 { t.success } else { t.text_faint })))
                    .child(label("Live links"))
                    .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(t.text)).child(format!("{live:02}"))),
            )
    }

    fn counter(&self, name: &str, n: usize, color: u32) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().w(px(3.)).h(px(10.)).bg(hx(color)))
            .child(label(name))
            .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(tk().text_muted)).child(format!("{n:02}")))
    }

    fn render_quick(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tk();
        let focused = self.pane == Pane::Quick;
        let parsed = purrminal_remote::parse_quick(&self.quick.text).ok();
        let preview = match (&parsed, &self.quick_error) {
            (_, Some(e)) => div().text_color(hx(t.danger)).child(e.clone()),
            (Some(q), None) => div().text_color(hx(t.text_muted)).child(format!("→ {}", q.label())),
            _ => div().text_color(hx(t.text_faint)).child("user@host:port · telnet://host · /dev/ttyUSB0@115200"),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(18.))
            .pt(px(14.))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        input_well("quick", "⟩", &self.quick.text, "Quick connect", focused, self.quick_error.is_some())
                            .flex_1()
                            .cursor_text()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pane = Pane::Quick;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("quick-go")
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(14.))
                            .h(px(34.))
                            .bg(hx(if parsed.is_some() { t.accent } else { t.raised }))
                            .text_color(hx(if parsed.is_some() { t.on_accent } else { t.text_faint }))
                            .font_family(MONO)
                            .text_size(px(11.))
                            .cursor_pointer()
                            .child(caps("Connect"))
                            .child("↵")
                            .on_click(cx.listener(|this, _, window, cx| this.quick_connect(window, cx))),
                    ),
            )
            .child(div().flex().gap(px(10.)).font_family(MONO).text_size(px(11.)).child(preview).when(!self.recents.quick.is_empty() && self.quick.text.is_empty(), |d| {
                d.child(div().flex_1()).child(label("history")).children(self.recents.quick.iter().take(3).enumerate().map(|(i, q)| {
                    let q2 = q.clone();
                    div()
                        .id(("qh", i))
                        .px(px(6.))
                        .border_1()
                        .border_color(hx(t.line))
                        .text_color(hx(t.text_muted))
                        .cursor_pointer()
                        .hover(|d| d.border_color(hx(t.accent)))
                        .child(q.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.quick = TextField::new(&q2);
                            this.pane = Pane::Quick;
                            cx.notify();
                        }))
                }))
            }))
    }

    fn render_row(&self, i: usize, row: &CatalogRow, cx: &mut Context<Self>) -> AnyElement {
        let t = tk();
        match row {
            CatalogRow::Header { key, title, count, collapsed, depth } => {
                let key2 = key.clone();
                div()
                    .id(("hdr", i))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(26.))
                    .pl(px(12. + *depth as f32 * 14.))
                    .pr(px(12.))
                    .mt(px(if i == 0 { 0. } else { 6. }))
                    .cursor_pointer()
                    .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(t.text_faint)).child(if *collapsed { "▸" } else { "▾" }))
                    .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(t.text_muted)).child(caps(title)))
                    .child(div().flex_1().h(px(1.)).bg(hx(t.line)))
                    .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(t.text_faint)).child(format!("{count:02}")))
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
                        purrminal_remote::Outcome::Connected => humanize::ago(purrminal_remote::recents::now().saturating_sub(r.at)),
                        purrminal_remote::Outcome::Failed(_) => "failed".into(),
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
                    .pl(px(12. + *depth as f32 * 14.))
                    .pr(px(12.))
                    .when(selected, |d| d.bg(hx(t.accent_wash)))
                    .when(!selected, |d| d.hover(|d| d.bg(hx(t.hover))))
                    .when(selected, |d| d.child(div().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(hx(t.accent))))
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
                                    .child(highlighted(&e.name, highlight, if selected { t.text } else { 0xc4cdd5 }))
                                    .when(e.favorite, |d| d.child(div().text_color(hx(t.signal)).text_size(px(11.)).child("★")))
                                    .when(live, |d| d.child(badge("live", t.success))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(6.))
                                    .font_family(MONO)
                                    .text_size(px(10.5))
                                    .text_color(hx(t.text_faint))
                                    .child(e.target())
                                    .when_some(e.via.clone(), |d, v| d.child(div().text_color(hx(t.text_muted)).child(format!("via {v}")))),
                            ),
                    )
                    .children(e.tags.iter().take(2).map(|tag| badge(&format!("#{tag}"), t.text_muted)))
                    .child(badge(e.kind.label(), kind_color(e.kind)))
                    .child(div().w(px(56.)).flex().justify_end().font_family(MONO).text_size(px(10.5)).text_color(hx(if failed { t.danger } else { t.text_faint })).child(meta))
                    .when(armed, |d| d.child(div().absolute().inset_0().bg(hxa(t.danger, 0.18)).flex().items_center().justify_end().pr(px(12.)).child(badge("Del again to delete", t.danger))))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        this.selected = this.rows.iter().position(|r| r.profile_id() == Some(id2.as_str()));
                        this.pane = Pane::Search;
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
        let t = tk();
        let Some(e) = self.selected_id().and_then(|id| self.catalog.entry(&id).cloned()) else {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .child(div().font_family(MONO).text_size(px(28.)).text_color(hx(t.line_strong)).child("⌁"))
                .child(div().text_color(hx(t.text_faint)).child("No connection selected"))
                .child(hint("Ctrl+N", "new SSH profile"))
                .into_any_element();
        };
        let profile = self.config.profile(&e.id).cloned();
        let recent = self.recents.get(&e.id).cloned();
        let kc = kind_color(e.kind);
        let (auth, keys, fwd): (String, Vec<String>, Vec<String>) = match profile.as_ref().map(|p| &p.kind) {
            Some(ProfileKind::Ssh(o)) => (
                match o.auth {
                    None => "auto".into(),
                    Some(a) => format!("{a:?}").to_lowercase(),
                },
                o.private_keys.clone(),
                o.forwarded_ports.iter().map(purrminal_remote::forwards::describe).collect(),
            ),
            _ => ("—".into(), vec![], vec![]),
        };
        let id = e.id.clone();
        let id2 = e.id.clone();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(18.))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(14.))
                    .bg(hx(t.raised))
                    .border_1()
                    .border_color(hx(t.line))
                    .child(notch(t.surface, 12.))
                    .child(div().flex().items_center().gap(px(8.)).child(badge(e.kind.label(), kc)).when(e.favorite, |d| d.child(badge("pinned", t.signal))).child(div().flex_1()).child(label(&e.id)))
                    .child(div().text_size(px(20.)).text_color(hx(t.text)).child(e.name.clone()))
                    .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(kc)).child(e.target()))
                    .child(brackets(t.line_strong, 6.)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(18.))
                    .child(readout("Group", e.group_path.clone().unwrap_or_else(|| "—".into()), t.text))
                    .child(readout("Auth", auth, t.text))
                    .child(readout("Via", e.via.clone().unwrap_or_else(|| "direct".into()), t.text))
                    .child(readout(
                        "Last link",
                        recent.as_ref().map(|r| humanize::ago(purrminal_remote::recents::now().saturating_sub(r.at))).unwrap_or_else(|| "never".into()),
                        t.text,
                    ))
                    .child(readout("Setup", recent.as_ref().and_then(|r| r.latency_ms).map(|l| format!("{l} ms")).unwrap_or_else(|| "—".into()), t.signal))
                    .child(readout("Sessions", recent.as_ref().map(|r| r.count.to_string()).unwrap_or_else(|| "0".into()), t.text)),
            )
            .when(!fwd.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(label("Port forwards"))
                        .children(fwd.iter().map(|f| div().font_family(MONO).text_size(px(11.5)).text_color(hx(t.text_muted)).child(f.clone()))),
                )
            })
            .when(!keys.is_empty(), |d| {
                d.child(div().flex().flex_col().gap(px(4.)).child(label("Keys")).children(keys.iter().map(|k| div().font_family(MONO).text_size(px(11.5)).text_color(hx(t.text_muted)).child(k.clone()))))
            })
            .when(!e.tags.is_empty(), |d| d.child(div().flex().flex_wrap().gap(px(6.)).children(e.tags.iter().map(|tag| badge(&format!("#{tag}"), t.text_muted)))))
            .when_some(recent.as_ref().and_then(|r| match &r.outcome {
                purrminal_remote::Outcome::Failed(m) => Some(m.clone()),
                _ => None,
            }), |d, m| d.child(div().flex().gap(px(6.)).items_center().child(badge("last attempt", t.danger)).child(div().text_size(px(12.)).text_color(hx(t.danger)).child(m))))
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
                            .bg(hx(t.accent))
                            .text_color(hx(t.on_accent))
                            .font_family(MONO)
                            .text_size(px(11.))
                            .cursor_pointer()
                            .child(caps("Connect"))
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
                            .border_color(hx(t.line_strong))
                            .text_color(hx(t.text_muted))
                            .font_family(MONO)
                            .text_size(px(11.))
                            .cursor_pointer()
                            .hover(|d| d.border_color(hx(t.accent)))
                            .child(caps("Edit"))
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
                            .border_color(hx(t.line_strong))
                            .text_color(hx(if e.favorite { t.signal } else { t.text_muted }))
                            .cursor_pointer()
                            .hover(|d| d.border_color(hx(t.signal)))
                            .child(if e.favorite { "★" } else { "☆" })
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_favorite(&id2, cx))),
                    ),
            )
            .into_any_element()
    }

    fn render_browse(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tk();
        let rows: Vec<AnyElement> = self.rows.clone().iter().enumerate().map(|(i, r)| self.render_row(i, r, cx)).collect();
        let empty = self.rows.iter().all(|r| r.profile_id().is_none());
        let has_query = !self.query.text.is_empty();
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(self.render_header())
            .child(self.render_quick(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .mt(px(14.))
                    .border_t_1()
                    .border_color(hx(t.line))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .w(relative(0.58))
                            .min_h_0()
                            .border_r_1()
                            .border_color(hx(t.line))
                            .child(
                                div().p(px(12.)).child(
                                    input_well("search", "⌕", &self.query.text, "Filter  ·  #tag  type:serial  is:fav  @group", self.pane == Pane::Search, false)
                                        .cursor_text()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.pane = Pane::Search;
                                            cx.notify();
                                        })),
                                ),
                            )
                            .child(
                                div()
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
                                                .py(px(40.))
                                                .child(div().text_color(hx(t.text_muted)).child(if has_query { "No matches" } else { "No remote profiles yet" }))
                                                .child(hint("Ctrl+N", "new SSH profile"))
                                                .child(hint("Ctrl+Shift+N", "new serial profile"))
                                                .child(hint("Tab", "quick connect")),
                                        )
                                    }),
                            ),
                    )
                    .child(div().flex().flex_col().flex_1().min_w_0().child(self.render_detail(cx))),
            )
            .child(self.render_footer(&[("↑↓", "select"), ("↵", "connect"), ("Tab", "quick connect"), ("Ctrl+N", "new"), ("Ctrl+E", "edit"), ("Ctrl+D", "pin"), ("Esc", "close")]))
    }

    fn render_footer(&self, hints: &[(&str, &str)]) -> impl IntoElement {
        let t = tk();
        div()
            .flex()
            .items_center()
            .gap(px(16.))
            .px(px(18.))
            .h(px(32.))
            .border_t_1()
            .border_color(hx(t.line))
            .bg(hx(t.chrome))
            .children(hints.iter().map(|(k, w)| hint(k, w)))
            .child(div().flex_1())
            .when_some(self.toast.as_ref(), |d, (m, _)| d.child(div().font_family(MONO).text_size(px(11.)).text_color(hx(t.signal)).child(m.clone())))
    }

    // ---------------------------------------------------------- connect card

    fn render_pipeline(&self, card: &ConnectCard) -> impl IntoElement {
        let t = tk();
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
            let color = if active && failed { t.danger } else if done { t.accent } else if active { t.signal } else { t.line_strong };
            if i > 0 {
                let lit = done || active;
                row = row.child(div().flex_1().h(px(1.)).bg(hx(if lit { t.accent } else { t.line })).mx(px(6.)));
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
                        .when(done && !active, |d| d.bg(hxa(t.accent, 0.15)))
                        .child(div().w(px(8.)).h(px(8.)).bg(hx(color)))
                        .when(active && !failed, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .border_1()
                                    .border_color(hx(t.signal))
                                    .with_animation(("pulse", i), Animation::new(Duration::from_millis(1100)).repeat(), |el, p| el.opacity(1. - p)),
                            )
                        }),
                )
                .child(div().font_family(MONO).text_size(px(9.5)).text_color(hx(if done || active { t.text } else { t.text_faint })).child(caps(s.label())));
            row = row.child(node);
        }
        row
    }

    fn render_fingerprint(&self, key: &HostKeyView) -> impl IntoElement {
        let t = tk();
        let changed = key.changed_line.is_some();
        let tone = if changed { t.danger } else { t.signal };
        let glyph = key.glyph();
        div()
            .flex()
            .gap(px(18.))
            .p(px(14.))
            .bg(hx(t.sunken))
            .border_1()
            .border_color(hxa(tone, 0.5))
            .child(
                div().flex().flex_col().gap(px(1.)).p(px(4.)).border_1().border_color(hx(t.line)).children(glyph.iter().map(|row| {
                    div().flex().gap(px(1.)).children(row.iter().map(|lit| div().w(px(9.)).h(px(9.)).bg(if *lit { hx(tone) } else { hx(t.raised) })))
                })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .flex_1()
                    .child(div().flex().gap(px(18.)).child(readout("Algorithm", key.algorithm.clone(), t.text)).child(readout("Endpoint", format!("{}:{}", key.host, key.port), t.text)).child(readout("Digest", "SHA-256", t.text_muted)))
                    .child(label("Fingerprint"))
                    .child(div().flex().flex_wrap().gap(px(6.)).children(key.grouped().into_iter().map(|g| {
                        div().px(px(4.)).bg(hx(t.raised)).font_family(MONO).text_size(px(13.)).text_color(hx(t.text)).child(g)
                    }))),
            )
    }

    fn render_connect(&self, card: &ConnectCard, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tk();
        let target = match &card.profile.kind {
            ProfileKind::Ssh(o) => format!("{}@{}:{}", o.user, o.host, o.port),
            _ => card.profile.name.clone(),
        };
        let elapsed = card.started.elapsed().as_secs_f32();
        let (status, tone, detail) = match &card.flow.state {
            FlowState::Connecting { detail, attempt, .. } => (if *attempt > 1 { format!("Retrying · attempt {attempt}") } else { "Establishing link".into() }, t.signal, detail.clone()),
            FlowState::VerifyHostKey { key, .. } if key.changed_line.is_some() => ("Host key changed".into(), t.danger, "known_hosts holds a different key for this host".into()),
            FlowState::VerifyHostKey { .. } => ("Verify host identity".into(), t.signal, "first contact — compare the fingerprint".into()),
            FlowState::NeedSecret { secret: Secret::Password { user, host }, .. } => ("Password required".into(), t.signal, format!("{user}@{host}")),
            FlowState::NeedSecret { secret: Secret::Passphrase { key_path }, .. } => ("Key passphrase required".into(), t.signal, key_path.clone()),
            FlowState::Failed { error, .. } => (error.title.clone(), t.danger, error.detail.clone()),
            FlowState::Cancelled => ("Cancelled".into(), t.text_muted, String::new()),
            FlowState::Connected { latency_ms, .. } => ("Linked".into(), t.success, format!("{latency_ms} ms")),
            _ => (String::new(), t.text_muted, String::new()),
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
                                .bg(hxa(t.danger, 0.1))
                                .border_l_2()
                                .border_color(hx(t.danger))
                                .text_size(px(12.))
                                .text_color(hx(t.danger))
                                .child(format!(
                                    "Someone may be intercepting this connection. If the server was rebuilt, remove line {} of known_hosts first. Trusting once does not update known_hosts.",
                                    key.changed_line.unwrap_or(0)
                                )),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .when(!changed, |d| d.child(self.action_button("hk-save", "Trust & remember", "↵", true, cx.listener(|this, _, _, cx| this.answer_host_key(true, true, cx)))))
                            .child(self.action_button("hk-once", "Trust once", "O", changed, cx.listener(|this, _, _, cx| this.answer_host_key(true, false, cx))))
                            .child(self.action_button("hk-reject", "Reject", "Esc", false, cx.listener(|this, _, _, cx| this.answer_host_key(false, false, cx)))),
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
                    .child(input_well("secret", if is_pw { "⚿" } else { "⌘" }, &card.secret.masked(), if is_pw { "Password" } else { "Passphrase" }, true, error.is_some()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .text_size(px(11.5))
                            .when_some(error.clone(), |d, e| d.child(div().text_color(hx(t.danger)).child(e)))
                            .child(div().flex_1())
                            .child(label(&format!("try {tries}/{}", purrminal_remote::flow::MAX_SECRET_TRIES)))
                            .when(is_pw && vault_open, |d| {
                                d.child(
                                    div()
                                        .id("remember")
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .cursor_pointer()
                                        .child(div().w(px(12.)).h(px(12.)).border_1().border_color(hx(t.accent)).when(card.remember, |d| d.bg(hx(t.accent))))
                                        .child(div().text_color(hx(t.text_muted)).child("Save to vault"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Mode::Connect(c) = &mut this.mode {
                                                c.remember = !c.remember;
                                            }
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(is_pw && !vault_open, |d| d.child(div().text_color(hx(t.text_faint)).child("vault locked · not saved"))),
                    )
                    .child(div().flex().gap(px(8.)).child(self.action_button("sec-ok", "Unlock", "↵", true, cx.listener(|this, _, _, cx| this.submit_secret(cx)))).child(self.action_button("sec-cancel", "Cancel", "Esc", false, cx.listener(|this, _, _, cx| this.cancel_connect(cx)))))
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
                            .bg(hxa(t.danger, 0.07))
                            .border_l_2()
                            .border_color(hx(t.danger))
                            .child(div().text_size(px(22.)).text_color(hx(t.danger)).child(icon))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .flex_1()
                                    .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(t.text)).child(error.detail.clone()))
                                    .when_some(error.hint.clone(), |d, h| d.child(div().text_size(px(12.)).text_color(hx(t.text_muted)).child(h))),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(self.action_button("f-retry", "Retry", "↵", true, cx.listener(|this, _, _, cx| this.retry(cx))))
                            .when(saved, |d| {
                                let id = card.profile.id.clone();
                                d.child(self.action_button("f-edit", "Edit profile", "E", false, cx.listener(move |this, _, _, cx| this.edit(Some(&id), DraftKind::Ssh, cx))))
                            })
                            .child(self.action_button("f-back", "Back", "Esc", false, cx.listener(|this, _, _, cx| this.cancel_connect(cx))))
                            .child(div().flex_1())
                            .child(label(&format!("attempt {attempt}"))),
                    )
                    .into_any_element()
            }
            _ => div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div().relative().h(px(2.)).w_full().bg(hx(t.line)).overflow_hidden().child(
                        div()
                            .absolute()
                            .top_0()
                            .h(px(2.))
                            .w(relative(0.22))
                            .bg(hx(t.signal))
                            .with_animation("scan", Animation::new(Duration::from_millis(1300)).repeat().with_easing(ease_in_out), |el, p| el.left(relative(p * 1.1 - 0.22))),
                    ),
                )
                .child(div().flex().child(self.action_button("c-cancel", "Cancel", "Esc", false, cx.listener(|this, _, _, cx| this.cancel_connect(cx)))))
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .child(
                div()
                    .relative()
                    .w(px(640.))
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .p(px(26.))
                    .bg(hx(t.surface))
                    .border_1()
                    .border_color(hx(t.line_strong))
                    .child(notch(t.canvas, 18.))
                    .child(brackets(tone, 10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(badge("SSH", t.accent))
                            .child(label(&card.profile.name))
                            .child(div().flex_1())
                            .child(label("T+"))
                            .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(if busy { t.signal } else { t.text_muted })).child(format!("{elapsed:05.1}s"))),
                    )
                    .child(div().font_family(MONO).text_size(px(22.)).text_color(hx(t.text)).child(target))
                    .child(self.render_pipeline(card))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_size(px(15.)).text_color(hx(tone)).child(status))
                            .child(div().font_family(MONO).text_size(px(11.5)).text_color(hx(t.text_faint)).child(if detail.is_empty() { " ".into() } else { detail })),
                    )
                    .child(body),
            )
    }

    fn action_button(&self, id: &'static str, text: &str, key: &str, primary: bool, on: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Stateful<Div> {
        let t = tk();
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .h(px(32.))
            .when(primary, |d| d.bg(hx(t.accent)).text_color(hx(t.on_accent)))
            .when(!primary, |d| d.border_1().border_color(hx(t.line_strong)).text_color(hx(t.text_muted)).hover(|d| d.border_color(hx(t.accent))))
            .font_family(MONO)
            .text_size(px(11.))
            .cursor_pointer()
            .child(caps(text))
            .child(div().opacity(0.7).child(key.to_string()))
            .on_click(on)
    }

    // ---------------------------------------------------------------- editor

    fn field_value(&self, edit: &EditState, f: Field, focused: bool) -> (String, bool) {
        let d = &edit.draft;
        let choice = |s: String| (format!("‹ {s} ›"), true);
        match f {
            Field::Group => choice(if d.group.is_empty() { "none".into() } else { self.config.groups.iter().find(|g| g.id == d.group).map(|g| g.name.clone()).unwrap_or(d.group.clone()) }),
            Field::Auth => choice(match d.auth {
                None => "auto (agent → keys → password)".into(),
                Some(a) => format!("{a:?}"),
            }),
            Field::JumpHost => choice(if d.jump_host.is_empty() { "direct".into() } else { self.config.profile(&d.jump_host).map(|p| p.name.clone()).unwrap_or(d.jump_host.clone()) }),
            Field::Parity => choice(format!("{:?}", d.parity)),
            _ => {
                let text = if focused { edit.buffer.text.clone() } else { d.text(f).unwrap_or("").to_string() };
                (text, false)
            }
        }
    }

    fn render_edit(&self, edit: &EditState, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tk();
        let fields = edit.draft.fields();
        let new = edit.draft.id.is_none();
        let kinds = [(DraftKind::Ssh, "SSH", "Ctrl+1"), (DraftKind::Serial, "Serial", "Ctrl+2"), (DraftKind::Telnet, "Telnet", "Ctrl+3")];
        let rows = fields.iter().enumerate().map(|(i, f)| {
            let focused = i == edit.field;
            let err = edit.errors.iter().find(|e| e.field == *f).map(|e| e.message.clone());
            let (value, is_choice) = self.field_value(edit, *f, focused);
            let multiline = matches!(f, Field::Keys | Field::Forwards);
            let lines: Vec<String> = if multiline { value.split('\n').map(String::from).collect() } else { vec![value.clone()] };
            let placeholder = match f {
                Field::Host => "10.0.0.5 or host.example",
                Field::Tags => "prod, db",
                Field::Keys => "~/.ssh/id_ed25519 (one per line; empty = defaults)",
                Field::Forwards => "L 8080:localhost:80   R 9000:localhost:3000   D 1080",
                Field::SerialPort => "/dev/ttyUSB0 or COM3",
                _ => "",
            };
            let n_lines = lines.len();
            div()
                .id(("field", i))
                .relative()
                .flex()
                .gap(px(12.))
                .px(px(14.))
                .py(px(7.))
                .when(focused, |d| d.bg(hx(t.raised)))
                .hover(|d| d.bg(hx(t.hover)))
                .when(focused, |d| d.child(div().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(hx(if err.is_some() { t.danger } else { t.accent }))))
                .child(div().w(px(110.)).pt(px(2.)).child(label(f.label())))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .children(lines.into_iter().enumerate().map(|(li, line)| {
                            let last = li + 1 == n_lines;
                            div()
                                .flex()
                                .items_center()
                                .font_family(MONO)
                                .text_size(px(12.5))
                                .text_color(hx(if is_choice { t.accent } else { t.text }))
                                .when(line.is_empty() && !focused && li == 0, |d| d.child(div().text_color(hx(t.text_faint)).child(placeholder.to_string())))
                                .when(!line.is_empty(), |d| d.child(line.clone()))
                                .when(focused && !is_choice && last, |d| d.child(caret()))
                        }))
                        .when_some(err, |d, e| d.child(div().text_size(px(11.)).text_color(hx(t.danger)).child(e))),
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
                let mut v = vec!["this machine".to_string()];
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
                v.push(if preview.name.is_empty() { "target".into() } else { preview.name.clone() });
                v
            }
            _ => vec![],
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .px(px(18.))
                    .h(px(44.))
                    .border_b_1()
                    .border_color(hx(t.line))
                    .child(div().w(px(8.)).h(px(8.)).bg(hx(t.signal)))
                    .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(t.text)).child(caps(if new { "New connection" } else { "Edit connection" })))
                    .child(div().flex_1())
                    .child(div().flex().children(kinds.iter().map(|(k, name, key)| {
                        let active = edit.draft.kind == *k;
                        let k2 = *k;
                        div()
                            .id(SharedString::from(format!("kind-{name}")))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .px(px(12.))
                            .h(px(26.))
                            .border_1()
                            .border_color(hx(if active { t.accent } else { t.line }))
                            .bg(hx(if active { t.accent_wash } else { t.surface }))
                            .text_color(hx(if active { t.accent } else if new { t.text_muted } else { t.text_faint }))
                            .font_family(MONO)
                            .text_size(px(10.5))
                            .when(new, |d| d.cursor_pointer())
                            .child(caps(name))
                            .child(div().text_color(hx(t.text_faint)).text_size(px(9.)).child(key.to_string()))
                            .on_click(cx.listener(move |this, _, _, cx| this.set_draft_kind(k2, cx)))
                    }))),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(div().id("form").flex().flex_col().w(relative(0.6)).py(px(8.)).overflow_y_scroll().border_r_1().border_color(hx(t.line)).children(rows))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .gap(px(14.))
                            .p(px(18.))
                            .child(label("Preview"))
                            .when_some(entry, |d, e| {
                                d.child(
                                    div()
                                        .relative()
                                        .flex()
                                        .flex_col()
                                        .gap(px(6.))
                                        .p(px(14.))
                                        .bg(hx(t.raised))
                                        .border_1()
                                        .border_color(hx(t.line))
                                        .child(notch(t.surface, 12.))
                                        .child(div().flex().gap(px(6.)).child(badge(e.kind.label(), kind_color(e.kind))).when(edit.draft.favorite, |d| d.child(badge("pinned", t.signal))).children(e.tags.iter().map(|tg| badge(&format!("#{tg}"), t.text_muted))))
                                        .child(div().text_size(px(18.)).text_color(hx(t.text)).child(if e.name.is_empty() { "Untitled".to_string() } else { e.name.clone() }))
                                        .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(kind_color(e.kind))).child(e.target()))
                                        .child(label(&preview.id))
                                        .child(brackets(t.line_strong, 6.)),
                                )
                            })
                            .when(chain.len() > 2, |d| {
                                let n = chain.len();
                                d.child(div().flex().flex_col().gap(px(6.)).child(label("Route")).child(div().flex().flex_wrap().items_center().gap(px(6.)).children(chain.iter().enumerate().map(move |(i, hop)| {
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(div().px(px(6.)).py(px(2.)).border_1().border_color(hx(if i + 1 == n { t.accent } else { t.line_strong })).font_family(MONO).text_size(px(11.)).text_color(hx(t.text)).child(hop.clone()))
                                        .when(i + 1 < n, |d| d.child(div().text_color(hx(t.text_faint)).child("──▶")))
                                }))))
                            })
                            .when(!fwd_preview.is_empty(), |d| {
                                d.child(div().flex().flex_col().gap(px(4.)).child(label("Tunnels")).children(fwd_preview.iter().map(|f| div().font_family(MONO).text_size(px(11.5)).text_color(hx(t.signal)).child(f.clone()))))
                            })
                            .child(div().flex_1())
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .child(self.action_button("save", "Save", "Ctrl+S", true, cx.listener(|this, _, window, cx| this.save_draft(false, window, cx))))
                                    .child(self.action_button("save-go", "Save & connect", "Ctrl+↵", false, cx.listener(|this, _, window, cx| this.save_draft(true, window, cx)))),
                            )
                            .when(!edit.errors.is_empty(), |d| d.child(div().text_size(px(11.5)).text_color(hx(t.danger)).child(format!("{} field(s) need attention", edit.errors.len())))),
                    ),
            )
            .child(self.render_footer(&[("Tab", "next field"), ("←→", "change option"), ("Ctrl+F", "pin"), ("Ctrl+S", "save"), ("Esc", "discard")]))
    }

    // ------------------------------------------------------------- alerts

    fn render_alerts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = tk();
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
                    (format!("Link lost · retry {attempt}/{}", l.flow.policy.max_attempts), format!("{reason} · next in {:.1}s", wait as f32 / 1000.), t.signal, 1. - wait as f32 / total as f32)
                }
                FlowState::Connecting { attempt, detail, .. } => (format!("Reconnecting · attempt {attempt}"), detail.clone(), t.signal, 1.),
                FlowState::Failed { error, .. } => ("Reconnect failed".into(), error.title.clone(), t.danger, 0.),
                _ => continue,
            };
            cards.push(
                div()
                    .relative()
                    .w(px(330.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(12.))
                    .bg(hx(t.surface))
                    .border_1()
                    .border_color(hxa(tone, 0.6))
                    .child(brackets(tone, 6.))
                    .child(div().flex().items_center().gap(px(8.)).child(div().w(px(6.)).h(px(6.)).bg(hx(tone))).child(div().font_family(MONO).text_size(px(11.)).text_color(hx(tone)).child(caps(&title))))
                    .child(div().text_size(px(13.)).text_color(hx(t.text)).child(l.profile.name.clone()))
                    .child(div().font_family(MONO).text_size(px(11.)).text_color(hx(t.text_faint)).child(detail))
                    .child(meter(fraction, 24, tone, 304.))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(self.action_button(if pane % 2 == 0 { "rc-now-a" } else { "rc-now-b" }, "Retry now", "", true, cx.listener(move |this, _, _, cx| this.reconnect_now(pane, cx))))
                            .child(self.action_button(if pane % 2 == 0 { "rc-stop-a" } else { "rc-stop-b" }, "Stop", "", false, cx.listener(move |this, _, _, cx| this.stop_reconnect(pane, cx)))),
                    )
                    .into_any_element(),
            );
        }
        if let Some((m, _)) = &self.toast {
            cards.push(div().px(px(12.)).py(px(8.)).bg(hx(t.raised)).border_1().border_color(hx(t.line_strong)).font_family(MONO).text_size(px(11.)).text_color(hx(t.signal)).child(m.clone()).into_any_element());
        }
        if cards.is_empty() {
            return None;
        }
        Some(div().absolute().right(px(16.)).bottom(px(16.)).flex().flex_col().items_end().gap(px(8.)).children(cards).into_any_element())
    }
}

impl Render for RemoteHub {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tk();
        if !self.open {
            return match self.render_alerts(cx) {
                Some(a) => div().absolute().inset_0().child(a).into_any_element(),
                None => div().into_any_element(),
            };
        }
        let content: AnyElement = match &self.mode {
            Mode::Browse => self.render_browse(cx).into_any_element(),
            Mode::Edit(e) => {
                let e: &EditState = e;
                // Render needs &self and the edit state together.
                let e = EditState { draft: e.draft.clone(), field: e.field, errors: e.errors.clone(), save_error: e.save_error.clone(), buffer: e.buffer.clone() };
                self.render_edit(&e, cx).into_any_element()
            }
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
            .bg(hxa(t.scrim, 0.82))
            .flex()
            .items_center()
            .justify_center()
            .font_family(UI)
            .text_color(hx(t.text))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(if connect {
                div().size_full().child(content)
            } else {
                div()
                    .relative()
                    .w(relative(0.92))
                    .max_w(px(1080.))
                    .h(relative(0.9))
                    .max_h(px(720.))
                    .bg(hx(t.surface))
                    .border_1()
                    .border_color(hx(t.line_strong))
                    .shadow_lg()
                    .child(notch(t.scrim, 16.))
                    .child(content)
            })
            .when_some(self.render_alerts(cx), |d, a| d.child(a))
            .into_any_element()
    }
}
