//! GPUI building blocks on top of [`super::tokens`]. All builders read the
//! active theme through [`tk()`] at render time, so a theme switch followed by
//! `cx.refresh_windows()` restyles everything built here.
//!
//! Chamfers: GPUI fills are rectangles, so cut corners are drawn by a
//! [`chamfer`] canvas layered on top of the element. It masks each cut corner
//! with the backdrop color and strokes the angled outline. Pass the color of
//! the surface the element sits on as `backdrop`.

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use crate::i18n::Locale;
use crate::motion::Motion;

use super::tk;
use super::tokens::{Cuts, Elevation, Spring, TypeStyle, cut, easing, mix, motion, typ};

/// An actual still element, not a zero-duration repeating animation: GPUI
/// should not request another frame or allocate an animation for this path.
pub(crate) trait MotionFrame: IntoElement + 'static {
    fn motion_frame(
        self, policy: Motion, id: impl Into<ElementId>, animation: impl FnOnce() -> Animation,
        still: f32, render: impl Fn(Self, f32) -> Self + 'static,
    ) -> AnyElement {
        if policy.reduced {
            render(self, still).into_any_element()
        } else {
            self.with_animation(id, animation(), render).into_any_element()
        }
    }
}
impl<E: IntoElement + 'static> MotionFrame for E {}

pub fn hx(c: u32) -> Hsla {
    rgb(c).into()
}

pub fn hx_a(c: u32, a: f32) -> Hsla {
    let mut h: Hsla = rgb(c).into();
    h.a = a.clamp(0., 1.);
    h
}

fn f(p: Pixels) -> f32 {
    p.into()
}

/// Apply a type style to a div.
pub fn text_style<E: Styled>(el: E, t: TypeStyle) -> E {
    el.text_size(px(t.size))
        .line_height(px(t.line_height))
        .font_weight(FontWeight(t.weight as f32))
        .font_family(if t.mono { typ::MONO_FONT } else { typ::UI_FONT })
}

/// Uppercase for caps styles (labels are authored in sentence case).
pub fn caps(s: impl AsRef<str>) -> SharedString {
    s.as_ref().to_uppercase().into()
}

/// Tone for badges, toasts, status segments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Accent,
    Signal,
    Success,
    Warning,
    Danger,
    Info,
}

impl Tone {
    pub const ALL: [Tone; 7] = [Tone::Neutral, Tone::Accent, Tone::Signal, Tone::Success, Tone::Warning, Tone::Danger, Tone::Info];
    pub fn color(self) -> u32 {
        self.color_in(tk())
    }
    pub fn color_in(self, t: &super::Tokens) -> u32 {
        let c = t.c;
        match self {
            Tone::Neutral => c.text_muted,
            Tone::Accent => c.accent,
            Tone::Signal => c.signal,
            Tone::Success => c.success,
            Tone::Warning => c.warning,
            Tone::Danger => c.danger,
            Tone::Info => c.info,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Tone::Neutral => "Neutral",
            Tone::Accent => "Accent",
            Tone::Signal => "Signal",
            Tone::Success => "Success",
            Tone::Warning => "Warning",
            Tone::Danger => "Danger",
            Tone::Info => "Info",
        }
    }
    /// User-facing heading; design taxonomy and gallery names stay canonical.
    fn toast_label(self, locale: Locale) -> &'static str {
        match (locale, self) {
            (Locale::SimplifiedChinese, Tone::Accent) => "提示",
            (Locale::SimplifiedChinese, Tone::Success) => "成功",
            (Locale::SimplifiedChinese, Tone::Warning) => "警告",
            (Locale::SimplifiedChinese, Tone::Danger) => "错误",
            (Locale::SimplifiedChinese, Tone::Info) => "信息",
            _ => self.name(),
        }
    }
    /// Low-contrast fill for this tone over `on`.
    pub fn wash(self, on: u32) -> u32 {
        self.wash_in(tk(), on)
    }
    pub fn wash_in(self, t: &super::Tokens, on: u32) -> u32 {
        mix(on, self.color_in(t), if t.theme.is_dark() { 0.16 } else { 0.14 })
    }
}

fn polygon(bounds: Bounds<Pixels>, pts: &[(f32, f32)], inset: f32) -> Vec<Point<Pixels>> {
    let (w, h) = (f(bounds.size.width), f(bounds.size.height));
    let (cx0, cy0) = (w / 2., h / 2.);
    pts.iter()
        .map(|&(x, y)| {
            // Pull each vertex toward the center by `inset` on both axes.
            let x = if x < cx0 { x + inset } else if x > cx0 { x - inset } else { x };
            let y = if y < cy0 { y + inset } else if y > cy0 { y - inset } else { y };
            point(bounds.origin.x + px(x), bounds.origin.y + px(y))
        })
        .collect()
}

fn fill_polygon(window: &mut Window, pts: Vec<Point<Pixels>>, color: Hsla) {
    let mut b = PathBuilder::fill();
    b.add_polygon(&pts, true);
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

fn stroke_polygon(window: &mut Window, pts: Vec<Point<Pixels>>, width: f32, color: Hsla, closed: bool) {
    let mut b = PathBuilder::stroke(px(width));
    b.add_polygon(&pts, closed);
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

/// Paint a polyline in the element's local coordinates.
pub fn stroke_local(window: &mut Window, bounds: Bounds<Pixels>, pts: &[(f32, f32)], width: f32, color: Hsla, closed: bool) {
    let pts = pts.iter().map(|&(x, y)| point(bounds.origin.x + px(x), bounds.origin.y + px(y))).collect();
    stroke_polygon(window, pts, width, color, closed);
}

/// Fill a polygon in the element's local coordinates.
pub fn fill_local(window: &mut Window, bounds: Bounds<Pixels>, pts: &[(f32, f32)], color: Hsla) {
    let pts = pts.iter().map(|&(x, y)| point(bounds.origin.x + px(x), bounds.origin.y + px(y))).collect();
    fill_polygon(window, pts, color);
}

/// Chamfer overlay. `stroke`: outline color at rest; `hover_stroke`: outline
/// while the pointer is inside (the host element must declare a `.hover()`
/// style so GPUI repaints on enter and leave).
pub fn chamfer(cuts: Cuts, backdrop: Option<u32>, stroke: Option<u32>, hover_stroke: Option<u32>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let (w, h) = (f(bounds.size.width), f(bounds.size.height));
            if let Some(bg) = backdrop {
                let bg = hx(bg);
                let lim = w.min(h) / 2.;
                let corners = [
                    (cuts.top_left, [(0., 0.), (1., 0.), (0., 1.)], (0., 0.)),
                    (cuts.top_right, [(0., 0.), (0., 1.), (-1., 0.)], (w, 0.)),
                    (cuts.bottom_right, [(0., 0.), (-1., 0.), (0., -1.)], (w, h)),
                    (cuts.bottom_left, [(0., 0.), (0., -1.), (1., 0.)], (0., h)),
                ];
                for (v, tri, (ox, oy)) in corners {
                    let v = v.clamp(0., lim);
                    if v <= 0. {
                        continue;
                    }
                    // Slightly oversize the mask so antialiasing never leaks the fill.
                    let pts: Vec<(f32, f32)> = tri.iter().map(|(dx, dy)| (ox + dx * (v + 0.6), oy + dy * (v + 0.6))).collect();
                    fill_local(window, bounds, &pts, bg);
                }
            }
            let hovered = bounds.contains(&window.mouse_position()) && window.is_window_hovered();
            let color = if hovered { hover_stroke.or(stroke) } else { stroke };
            if let Some(color) = color {
                stroke_polygon(window, polygon(bounds, &cuts.outline(w, h), 0.5), 1., hx(color), true);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn shadow(e: Elevation) -> Vec<BoxShadow> {
    if e.shadow_alpha <= 0. {
        return vec![];
    }
    vec![BoxShadow {
        color: hx_a(tk().c.scrim, e.shadow_alpha),
        offset: point(px(0.), px(e.shadow_y)),
        blur_radius: px(e.shadow_blur),
        spread_radius: px(0.),
    }]
}

/// A cut-corner panel. Children go inside; padding is left to the caller.
/// The chamfer overlay is appended after all children so content (for example
/// a full-bleed header strip) never paints over the cut corners.
pub fn panel(cuts: Cuts, fill: u32, backdrop: u32, elevation: Elevation) -> Panel {
    let c = tk().c;
    let border = if elevation.strong_border { c.line_strong } else { c.line };
    Panel {
        div: div().relative().bg(rgb(fill)).shadow(shadow(elevation)),
        overlay: chamfer(cuts, Some(backdrop), Some(border), None).into_any_element(),
    }
}

pub struct Panel {
    div: Div,
    overlay: AnyElement,
}

impl Styled for Panel {
    fn style(&mut self) -> &mut StyleRefinement {
        self.div.style()
    }
}

impl ParentElement for Panel {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.div.extend(elements)
    }
}

impl IntoElement for Panel {
    type Element = Div;
    fn into_element(self) -> Div {
        self.div.child(self.overlay)
    }
}


/// Corner registration brackets, the frame language used for focus and hero art.
pub fn brackets(color: u32, arm: f32, weight: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let (w, h) = (f(bounds.size.width), f(bounds.size.height));
            let o = weight / 2.;
            let color = hx(color);
            for pts in [
                [(o, arm), (o, o), (arm, o)],
                [(w - arm, o), (w - o, o), (w - o, arm)],
                [(w - o, h - arm), (w - o, h - o), (w - arm, h - o)],
                [(arm, h - o), (o, h - o), (o, h - arm)],
            ] {
                stroke_local(window, bounds, &pts, weight, color, false);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Animated focus ring: corner brackets that spring in from 7px outside to
/// 3px outside the host. Render it only while the host is focused; GPUI
/// restarts the animation each time it reappears.
pub fn focus_ring(id: impl Into<ElementId>, policy: Motion) -> impl IntoElement {
    let accent = tk().c.accent;
    div()
        .absolute()
        .top(px(-3.))
        .left(px(-3.))
        .right(px(-3.))
        .bottom(px(-3.))
        .child(brackets(accent, 7., 1.5))
        .motion_frame(
            policy, id, || Animation::new(Spring::SNAPPY.settle_time()), 1.,
            |el, t| {
                let d = if t >= 1. { 1. } else { Spring::SNAPPY.easing()(t) };
                let out = px(-3. - 5. * (1. - d));
                el.top(out).left(out).right(out).bottom(out).opacity(d.clamp(0., 1.))
            },
        )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonSize {
    Small,
    Medium,
    Large,
}

/// A chamfered button with hover, press and (optionally) animated focus states.
pub struct Button {
    id: ElementId,
    label: SharedString,
    kind: ButtonKind,
    size: ButtonSize,
    backdrop: u32,
    shortcut: Option<SharedString>,
    leading: Option<SharedString>,
    focus_motion: Option<Motion>,
    disabled: bool,
}

pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>, kind: ButtonKind) -> Button {
    Button {
        id: id.into(),
        label: label.into(),
        kind,
        size: ButtonSize::Medium,
        backdrop: tk().c.surface,
        shortcut: None,
        leading: None,
        focus_motion: None,
        disabled: false,
    }
}

impl Button {
    pub fn size(mut self, size: ButtonSize) -> Self {
        self.size = size;
        self
    }
    pub fn on(mut self, backdrop: u32) -> Self {
        self.backdrop = backdrop;
        self
    }
    pub fn shortcut(mut self, keys: impl Into<SharedString>) -> Self {
        self.shortcut = Some(keys.into());
        self
    }
    pub fn leading(mut self, glyph: impl Into<SharedString>) -> Self {
        self.leading = Some(glyph.into());
        self
    }
    pub fn focused(mut self, focused: bool, policy: Motion) -> Self {
        self.focus_motion = focused.then_some(policy);
        self
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Build the element. Attach `.on_click(...)` / `.track_focus(...)` to the result.
    pub fn build(self) -> Stateful<Div> {
        let c = tk().c;
        let (h, pad, t, cutv) = match self.size {
            ButtonSize::Small => (22., 8., typ::SMALL, cut::XS),
            ButtonSize::Medium => (28., 12., typ::BODY, cut::SM),
            ButtonSize::Large => (36., 16., typ::TITLE, cut::MD),
        };
        let (fill, fill_hover, fill_press, text, stroke, stroke_hover) = match self.kind {
            ButtonKind::Primary => (
                Some(c.accent),
                mix(c.accent, if c.text > c.canvas { 0xffffff } else { 0x000000 }, 0.14),
                mix(c.accent, c.canvas, 0.22),
                c.on_accent,
                None,
                None,
            ),
            ButtonKind::Secondary => (Some(c.raised), c.hover, c.pressed, c.text, Some(c.line_strong), Some(c.accent)),
            ButtonKind::Ghost => (None, c.hover, c.pressed, c.text_muted, None, Some(c.line_strong)),
            ButtonKind::Danger => (Some(mix(self.backdrop, c.danger, 0.16)), mix(self.backdrop, c.danger, 0.26), mix(self.backdrop, c.danger, 0.34), c.danger, Some(mix(self.backdrop, c.danger, 0.5)), Some(c.danger)),
        };
        let disabled = self.disabled;
        let cuts = Cuts::diagonal(cutv);
        let el = div()
            .id(self.id.clone())
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .h(px(h))
            .px(px(pad))
            .flex_shrink_0()
            .text_color(rgb(text))
            .when_some(fill, |d, fill| d.bg(rgb(fill)));
        let el = text_style(el, TypeStyle { weight: 500, ..t })
            .when(disabled, |d| d.opacity(0.42))
            .when(!disabled, |d| {
                d.cursor_pointer()
                    .hover(move |s| s.bg(rgb(fill_hover)))
                    .active(move |s| s.bg(rgb(fill_press)))
            })
            .when_some(self.leading, |d, g| d.child(div().text_color(rgb(if self.kind == ButtonKind::Primary { text } else { c.accent })).child(g)))
            .child(self.label)
            .when_some(self.shortcut, |d, keys| {
                d.child(text_style(div(), typ::MICRO).text_color(rgb(if self.kind == ButtonKind::Primary { mix(text, fill.unwrap_or(text), 0.35) } else { c.text_faint })).child(keys))
            })
            .child(chamfer(cuts, Some(self.backdrop), stroke, if disabled { stroke } else { stroke_hover }));
        let id = self.id;
        el.when_some(self.focus_motion, |d, motion| d.child(focus_ring(ElementId::Name(format!("{id:?}-focus").into()), motion)))
    }
}

/// Keycap for shortcuts.
pub fn kbd(key: impl Into<SharedString>) -> Div {
    let c = tk().c;
    text_style(div(), typ::MICRO)
        .px(px(5.))
        .h(px(16.))
        .flex()
        .items_center()
        .bg(rgb(c.sunken))
        .border_1()
        .border_b_2()
        .border_color(rgb(c.line_strong))
        .rounded(px(2.))
        .text_color(rgb(c.text_muted))
        .child(key.into())
}

/// A trailing plus can itself be the key (bare `+`, or e.g. `Ctrl++`).
fn stroke_caps(stroke: &str) -> impl Iterator<Item = &str> {
    let (head, plus) = if stroke == "+" {
        ("", Some("+"))
    } else if let Some(head) = stroke.strip_suffix("++") {
        (head, Some("+"))
    } else {
        (stroke, None)
    };
    head.split('+').filter(|s| !s.is_empty()).chain(plus)
}

/// Render modifier/key caps together; leave extra space between successive strokes.
pub fn keys(chord: &str) -> Div {
    let group = |stroke: &str| div().flex().flex_row().gap(px(3.)).items_center()
        .children(stroke_caps(stroke).map(|k| kbd(k.to_string())));
    if chord.contains(' ') {
        div().flex().flex_row().gap(px(7.)).items_center().children(chord.split_whitespace().map(group))
    } else {
        group(chord)
    }
}

#[cfg(test)]
mod shortcut_cap_tests {
    use super::stroke_caps;

    #[test]
    fn shortcut_label_keycaps_keep_symbol_keys_and_strokes_distinct() {
        let caps: Vec<Vec<_>> = "Ctrl+K Alt+- Shift++ + -".split_whitespace()
            .map(|s| stroke_caps(s).collect()).collect();
        assert_eq!(caps, [vec!["Ctrl", "K"], vec!["Alt", "-"], vec!["Shift", "+"], vec!["+"], vec!["-"]]);
        assert_eq!(stroke_caps("Ctrl+Click").collect::<Vec<_>>(), ["Ctrl", "Click"]);
    }
}

/// A compact data badge.
pub fn badge(text: impl AsRef<str>, tone: Tone) -> Div {
    let c = tk().c;
    let on = c.surface;
    badge_on(text, tone, on)
}

pub fn badge_on(text: impl AsRef<str>, tone: Tone, on: u32) -> Div {
    text_style(div(), typ::MICRO)
        .relative()
        .flex()
        .items_center()
        .gap(px(4.))
        .h(px(16.))
        .px(px(6.))
        .flex_shrink_0()
        .bg(rgb(tone.wash(on)))
        .text_color(rgb(tone.color()))
        .child(div().w(px(4.)).h(px(4.)).bg(rgb(tone.color())))
        .child(caps(text))
        .child(chamfer(Cuts::tab(cut::XS + 1.), Some(on), None, None))
}

/// A tab chip as used in the tab strip: index tag, title, pane count, close.
pub fn tab_chip(id: impl Into<ElementId>, index: usize, title: impl Into<SharedString>, active: bool, panes: usize) -> Stateful<Div> {
    let c = tk().c;
    let bg = if active { c.raised } else { c.chrome };
    div()
        .id(id)
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .h(px(32.))
        .px(px(10.))
        .w(px(if active { 188. } else { 156. }))
        .bg(rgb(bg))
        .when(!active, |d| d.hover(|s| s.bg(rgb(tk().c.hover))))
        .cursor_pointer()
        .child(
            text_style(div(), typ::MICRO)
                .px(px(4.))
                .bg(rgb(if active { c.accent_wash } else { c.surface }))
                .text_color(rgb(if active { c.accent } else { c.text_faint }))
                .child(format!("{:02}", index + 1)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(if active { c.text } else { c.text_muted }))
                .child(title.into()),
        )
        .when(panes > 1, |d| d.child(text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child(format!("×{panes}"))))
        .child(div().text_color(rgb(c.text_faint)).child("×"))
        .when(active, |d| {
            d.child(div().absolute().left_0().bottom_0().h(px(2.)).w_full().bg(rgb(c.accent)))
                .child(chamfer(Cuts::tab(cut::MD), Some(c.chrome), None, None))
        })
}

/// Tooltip view (use with `.tooltip(tooltip("Label", Some("Ctrl+T")))`).
pub struct TooltipView {
    title: SharedString,
    shortcut: Option<SharedString>,
    detail: Option<SharedString>,
}

impl Render for TooltipView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tooltip_card(self.title.clone(), self.shortcut.clone(), self.detail.clone())
    }
}

/// The tooltip's visual, usable standalone (gallery) or through [`tooltip`].
pub fn tooltip_card(title: SharedString, shortcut: Option<SharedString>, detail: Option<SharedString>) -> Panel {
    let c = tk().c;
    let card = panel(Cuts::diagonal(cut::SM), c.raised, c.canvas, super::tokens::elevation::OVERLAY)
        .flex()
        .flex_col()
        .gap(px(4.))
        .px(px(10.))
        .py(px(6.))
        .max_w(px(280.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .child(text_style(div(), typ::SMALL).text_color(rgb(c.text)).child(title))
                .when_some(shortcut, |d, s| d.child(keys(&s))),
        )
        .when_some(detail, |d, s| d.child(text_style(div(), typ::SMALL).text_color(rgb(c.text_muted)).child(s)));
    // The tooltip floats over arbitrary content; mask with transparent canvas instead.
    card
}

pub fn tooltip(title: impl Into<SharedString>, shortcut: Option<&str>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let title = title.into();
    let shortcut: Option<SharedString> = shortcut.map(|s| s.to_string().into());
    move |_, cx| cx.new(|_| TooltipView { title: title.clone(), shortcut: shortcut.clone(), detail: None }).into()
}

/// [`tooltip`] with a secondary detail line.
pub fn tooltip_detail(title: impl Into<SharedString>, shortcut: Option<&str>, detail: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let title = title.into();
    let detail: SharedString = detail.into();
    let shortcut: Option<SharedString> = shortcut.map(|s| s.to_string().into());
    move |_, cx| cx.new(|_| TooltipView { title: title.clone(), shortcut: shortcut.clone(), detail: Some(detail.clone()) }).into()
}

/// A toast: tone strip, title, body, auto-dismiss progress. `elapsed` in 0..=1
/// draws the countdown bar; the enter motion slides from the right.
pub fn toast(id: impl Into<ElementId>, tone: Tone, policy: Motion, title: impl Into<SharedString>, body: impl Into<SharedString>, lifetime: Duration) -> impl IntoElement {
    localized_toast(id, tone, Locale::English, policy, title, body, lifetime)
}

/// The owning window supplies its locale; sibling windows can differ.
pub(crate) fn localized_toast(
    id: impl Into<ElementId>, tone: Tone, locale: Locale, policy: Motion,
    title: impl Into<SharedString>, body: impl Into<SharedString>, lifetime: Duration,
) -> impl IntoElement {
    let c = tk().c;
    let id: ElementId = id.into();
    let tone_c = tone.color();
    let card = panel(Cuts::diagonal(cut::MD), c.raised, c.canvas, super::tokens::elevation::OVERLAY)
        .w(px(320.))
        .flex()
        .flex_row()
        .overflow_hidden()
        .child(div().w(px(3.)).flex_shrink_0().bg(rgb(tone_c)))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(3.))
                .px(px(12.))
                .py(px(10.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .child(text_style(div(), typ::MICRO).text_color(rgb(tone_c)).child(caps(tone.toast_label(locale))))
                        .child(div().flex_1().h(px(1.)).bg(rgb(c.line)))
                        .child(div().text_color(rgb(c.text_faint)).child("×")),
                )
                .child(text_style(div(), typ::BODY).text_color(rgb(c.text)).font_weight(FontWeight::MEDIUM).child(title.into()))
                .child(text_style(div(), typ::SMALL).text_color(rgb(c.text_muted)).child(body.into())),
        )
        .when(!policy.reduced, |card| card.child(
            div()
                .absolute()
                .left(px(3.))
                .bottom_0()
                .h(px(2.))
                .w_full()
                .bg(rgb(tone_c))
                .opacity(0.55)
                .with_animation(
                    ElementId::Name(format!("{id:?}-countdown").into()),
                    Animation::new(lifetime),
                    |el, d| el.w(relative(1. - d)),
                ),
        ));
    div().child(card).motion_frame(
        policy, id, || Animation::new(motion::SLOW).with_easing(easing::enter), 1.,
        |el, d| el.ml(px(40. * (1. - d))).opacity(d),
    )
}

/// Text input frame. `content` is the editable text element (for example a
/// `line_edit` run); the frame supplies label, chamfer and focus treatment.
pub fn input_frame(id: impl Into<ElementId>, label: impl AsRef<str>, content: impl IntoElement, focused: bool, invalid: bool, policy: Motion) -> Stateful<Div> {
    let c = tk().c;
    let id: ElementId = id.into();
    let stroke = if invalid { c.danger } else if focused { c.accent } else { c.line_strong };
    div()
        .id(id.clone())
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.))
        .h(px(30.))
        .px(px(10.))
        .bg(rgb(c.sunken))
        .hover(|s| s)
        .child(text_style(div(), typ::MICRO).flex_shrink_0().text_color(rgb(if focused { c.accent } else { c.text_faint })).child(caps(label)))
        .child(div().w(px(1.)).h(px(12.)).bg(rgb(c.line)))
        .child(text_style(div(), typ::BODY).flex_1().min_w_0().text_color(rgb(c.text)).child(content))
        .child(chamfer(Cuts::diagonal(cut::SM), Some(c.surface), Some(stroke), Some(if focused || invalid { stroke } else { c.text_faint })))
        .when(focused, |d| d.child(focus_ring(ElementId::Name(format!("{id:?}-ring").into()), policy)))
}

/// A blinking block caret for input demos and prompts.
pub fn caret(id: impl Into<ElementId>, policy: Motion) -> impl IntoElement {
    div().w(px(7.)).h(px(15.)).bg(rgb(tk().c.accent)).motion_frame(
        policy, id, || Animation::new(Duration::from_millis(1100)).repeat(), 0.,
        |el, d| el.opacity(if d < 0.55 { 1. } else { 0.15 }),
    )
}

/// A list row: monogram glyph, title and subtitle, trailing meta.
pub fn list_row(id: impl Into<ElementId>, glyph: impl AsRef<str>, title: impl Into<SharedString>, subtitle: impl Into<SharedString>, meta: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    let c = tk().c;
    let title: SharedString = title.into();
    let meta = text_style(div(), typ::MICRO).flex_shrink_0().text_color(rgb(if selected { c.accent } else { c.text_faint })).child(meta.into());
    list_row_rich(id, glyph, text_style(div(), typ::BODY).truncate().text_color(rgb(c.text)).child(title), subtitle, meta, selected)
}

/// [`list_row`] with caller-built title and trailing content, for rows that
/// carry match highlights, keycaps or swatches (command palette, menus).
pub fn list_row_rich(id: impl Into<ElementId>, glyph: impl AsRef<str>, title: impl IntoElement, subtitle: impl Into<SharedString>, trailing: impl IntoElement, selected: bool) -> Stateful<Div> {
    let c = tk().c;
    let bg = if selected { c.accent_wash } else { c.surface };
    let subtitle: SharedString = subtitle.into();
    div()
        .id(id)
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.))
        .h(px(42.))
        .pl(px(12.))
        .pr(px(12.))
        .bg(rgb(bg))
        .border_b_1()
        .border_color(rgb(c.line))
        .cursor_pointer()
        .when(!selected, |d| d.hover(|s| s.bg(rgb(tk().c.hover))))
        .child(div().absolute().left_0().top_0().bottom_0().w(px(2.)).when(selected, |d| d.bg(rgb(c.accent))))
        .child(
            text_style(div(), typ::MICRO)
                .relative()
                .flex_shrink_0()
                .w(px(26.))
                .h(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .bg(rgb(if selected { c.accent } else { c.raised }))
                .text_color(rgb(if selected { c.on_accent } else { c.text_muted }))
                .child(caps(glyph))
                .child(chamfer(Cuts::tab(cut::XS + 1.), Some(bg), None, None)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(title)
                .child(list_row_subtitle(c, subtitle)),
        )
        .child(trailing)
}

/// The second line carries information needed to distinguish actions and profiles.
fn list_row_subtitle(c: super::tokens::Colors, subtitle: SharedString) -> Div {
    text_style(div(), typ::SMALL).truncate().text_color(rgb(c.text_muted)).line_height(px(15.)).child(subtitle)
}

/// Section header: index code, caps title, hairline rule, trailing meta, accent tick.
pub fn section_header(index: impl Into<SharedString>, title: impl AsRef<str>, meta: impl Into<SharedString>) -> Div {
    let c = tk().c;
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.))
        .h(px(22.))
        .child(text_style(div(), typ::MICRO).text_color(rgb(c.accent)).child(index.into()))
        .child(text_style(div(), typ::LABEL).text_color(rgb(c.text)).child(caps(title)))
        .child(div().flex_1().h(px(1.)).bg(rgb(c.line)))
        .child(text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child(meta.into()))
        .child(div().w(px(10.)).h(px(2.)).bg(rgb(c.accent)))
}

/// Slanted separator used between status segments.
pub fn slash(color: u32, height: f32) -> impl IntoElement {
    div().w(px(height * 0.45)).h(px(height)).flex_shrink_0().child(
        canvas(|_, _, _| (), move |bounds, _, window, _| {
            let (w, h) = (f(bounds.size.width), f(bounds.size.height));
            stroke_local(window, bounds, &[(w - 0.5, 0.5), (0.5, h - 0.5)], 1., hx(color), false);
        })
        .size_full(),
    )
}

/// A status bar segment: faint caps key, value, optional tone dot.
pub fn status_segment(key: impl AsRef<str>, value: impl Into<SharedString>, tone: Option<Tone>) -> Div {
    let c = tk().c;
    div()
        .flex()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap(px(6.))
        .when_some(tone, |d, t| d.child(div().w(px(5.)).h(px(5.)).bg(rgb(t.color()))))
        .when(!key.as_ref().is_empty(), |d| d.child(text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child(caps(key))))
        .child(text_style(div(), typ::MICRO).text_color(rgb(c.text_muted)).child(value.into()))
}

/// A "data plate": small caps key over a mono value, used in readouts.
pub fn readout(key: impl AsRef<str>, value: impl Into<SharedString>) -> Div {
    let c = tk().c;
    div()
        .flex()
        .flex_col()
        .gap(px(1.))
        .child(text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child(caps(key)))
        .child(text_style(div(), typ::SMALL).text_color(rgb(c.text)).font_family(typ::MONO_FONT).child(value.into()))
}

/// Toggle switch drawn as a sliding plate.
pub fn toggle(id: impl Into<ElementId>, on: bool, policy: Motion) -> Stateful<Div> {
    let c = tk().c;
    let id: ElementId = id.into();
    div()
        .id(id.clone())
        .relative()
        .w(px(34.))
        .h(px(18.))
        .flex_shrink_0()
        .cursor_pointer()
        .bg(rgb(if on { c.accent_wash } else { c.sunken }))
        .border_1()
        .border_color(rgb(if on { c.accent } else { c.line_strong }))
        .child(
            div()
                .absolute()
                .top(px(2.))
                .w(px(12.))
                .h(px(12.))
                .bg(rgb(if on { c.accent } else { c.text_faint }))
                .motion_frame(
                    policy, ElementId::Name(format!("{id:?}-{on}").into()),
                    || Animation::new(Spring::SNAPPY.settle_time()), 1.,
                    move |el, t| {
                        let d = if t >= 1. { 1. } else { Spring::SNAPPY.easing()(t) };
                        let (a, b) = if on { (2., 18.) } else { (18., 2.) };
                        el.left(px(a + (b - a) * d))
                    },
                ),
        )
}

/// Segmented meter, e.g. for throughput or scrollback fill.
pub fn meter(fraction: f32, segments: usize, tone: Tone) -> Div {
    let c = tk().c;
    let lit = (fraction.clamp(0., 1.) * segments as f32).round() as usize;
    div().flex().flex_row().gap(px(2.)).children((0..segments).map(move |i| {
        div().w(px(4.)).h(px(10.)).bg(rgb(if i < lit { tone.color() } else { c.line }))
    }))
}

#[cfg(test)]
mod tests {
    use super::{Locale, Tone, caps};
    use gpui::SharedString;

    #[test]
    fn reduced_motion_uses_the_still_phase_without_instantiating_a_clock() {
        use gpui::{Div, div};
        use std::{cell::Cell, rc::Rc};
        use super::{Motion, MotionFrame};

        let phase = Rc::new(Cell::new(None));
        let track = phase.clone();
        let mut el = div().motion_frame(Motion::new(true), "sample",
            || panic!("a still surface shouldn't create a GPUI animation"), 0.5,
            move |el, t| { track.set(Some(t)); el });
        assert_eq!(phase.get(), Some(0.5));
        assert!(el.downcast_mut::<Div>().is_some(), "no AnimationElement to schedule a frame");
    }

    #[test]
    fn sibling_windows_independently_build_static_or_animated_elements() {
        use super::{Motion, caret, focus_ring, localized_toast};
        use crate::design::mark::hero;
        use gpui::{AnimationElement, Div, IntoElement};
        use std::time::Duration;

        for reduce in [true, false, true] {
            let policy = Motion::new(reduce);
            for mut element in [
                caret("caret", policy).into_any_element(),
                focus_ring("ring", policy).into_any_element(),
                hero("mark", 64., policy),
                localized_toast("saved", Tone::Success, Locale::SimplifiedChinese, policy,
                    "已保存", "工作区", Duration::from_secs(4)).into_any_element(),
            ] {
                assert_eq!(element.downcast_mut::<Div>().is_some(), reduce);
                assert_eq!(element.downcast_mut::<AnimationElement<Div>>().is_some(), !reduce);
            }
        }
    }

    #[test]
    fn list_row_subtitles_remain_readable_in_every_state() {
        use gpui::Styled as _;
        use super::super::{UiTheme, tokens::contrast};

        for theme in UiTheme::ALL {
            let c = theme.tokens().c;
            let mut subtitle = super::list_row_subtitle(c, "Profile detail".into());
            let ink = subtitle.style().text.as_ref().and_then(|style| style.color).unwrap().to_rgb();
            assert_eq!(ink.a, 1.0);
            let channel = |v: f32| (255.0 * v).round() as u32;
            let fg = channel(ink.r) << 16 | channel(ink.g) << 8 | channel(ink.b);
            for (state, bg) in [("normal", c.surface), ("hover", c.hover),
                                ("selected", c.accent_wash), ("pressed", c.pressed)] {
                let ratio = contrast(fg, bg);
                assert!(ratio >= 4.5, "{} {state} subtitle: {ratio:.2}:1", theme.name());
            }
        }
    }

    #[test]
    fn tone_washes_stay_between_surface_and_tone() {
        for theme in super::super::UiTheme::ALL {
            let tokens = theme.tokens();
            let on = tokens.c.surface;
            for t in Tone::ALL {
                let w = t.wash_in(tokens, on);
                assert_ne!(w, t.color_in(tokens));
                assert!(super::super::tokens::contrast(t.color_in(tokens), w) >= 2.4, "{} {:?}", theme.name(), t);
            }
        }
    }

    #[test]
    fn toast_headings_follow_their_own_locale_without_changing_tone_names() {
        for (tone, name, en, zh) in [
            (Tone::Accent, "Accent", "ACCENT", "提示"),
            (Tone::Success, "Success", "SUCCESS", "成功"),
            (Tone::Warning, "Warning", "WARNING", "警告"),
            (Tone::Danger, "Danger", "DANGER", "错误"),
            (Tone::Info, "Info", "INFO", "信息"),
        ] {
            // Interleave siblings; neither render changes the other's locale.
            assert_eq!(caps(tone.toast_label(Locale::English)), SharedString::from(en));
            assert_eq!(caps(tone.toast_label(Locale::SimplifiedChinese)), SharedString::from(zh));
            assert_eq!(caps(tone.toast_label(Locale::English)), SharedString::from(en));
            assert_eq!(tone.name(), name);
        }
    }

    #[test]
    fn caps_uppercases() {
        assert_eq!(caps("Tab 01"), SharedString::from("TAB 01"));
    }
}
