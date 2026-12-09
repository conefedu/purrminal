//! Component gallery: every token and component on one scrollable sheet, live
//! in the current theme. Open with the tab-bar mark (Home) or
//! `PURRMINAL_GALLERY=1`. Keys: Esc close, T next theme, Tab / Shift-Tab move
//! focus between the demo controls, Space toggles a focused switch.

use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::components::*;
use super::mark;
use super::tokens::{self, Cuts, Spring, UiTheme, cut, easing, elevation, mix, typ};
use super::{set_theme, theme, tk};

pub const GALLERY_ENV: &str = "PURRMINAL_GALLERY";

pub enum GalleryEvent {
    Close,
    ThemeChanged,
}

struct Toast {
    id: u64,
    tone: Tone,
    title: &'static str,
    body: &'static str,
    born: Instant,
}

const TOAST_LIFE: Duration = Duration::from_millis(4200);

pub struct Gallery {
    motion: crate::motion::Motion,
    focus: FocusHandle,
    /// Demo controls that take keyboard focus, in tab order.
    stops: Vec<FocusHandle>,
    toggles: [bool; 3],
    selected_row: usize,
    toasts: Vec<Toast>,
    next_toast: u64,
    scroll: ScrollHandle,
}

impl EventEmitter<GalleryEvent> for Gallery {}

impl Focusable for Gallery {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

const TOAST_SAMPLES: [(Tone, &str, &str); 4] = [
    (Tone::Success, "Session restored", "3 tabs and 5 panes are back where you left them."),
    (Tone::Info, "Host key learned", "edge-relay-07 added to known hosts (ED25519)."),
    (Tone::Warning, "Clipboard is large", "Paste of 14,220 lines needs confirmation."),
    (Tone::Danger, "Connection dropped", "build-node-02 stopped answering. Retrying in 5 s."),
];

impl Gallery {
    pub fn new(motion: crate::motion::Motion, cx: &mut Context<Self>) -> Self {
        Gallery {
            motion,
            focus: cx.focus_handle(),
            stops: (0..5).map(|_| cx.focus_handle()).collect(),
            toggles: [true, false, true],
            selected_row: 1,
            toasts: Vec::new(),
            next_toast: 0,
            scroll: ScrollHandle::new(),
        }
    }

    pub fn set_motion(&mut self, motion: crate::motion::Motion, cx: &mut Context<Self>) {
        if self.motion != motion { self.motion = motion; cx.notify(); }
    }

    pub fn focus(&self, window: &mut Window) {
        window.focus(&self.focus);
    }

    fn cycle_theme(&mut self, cx: &mut Context<Self>) {
        set_theme(theme().next());
        cx.emit(GalleryEvent::ThemeChanged);
        cx.refresh_windows();
    }

    fn pick_theme(&mut self, t: UiTheme, cx: &mut Context<Self>) {
        set_theme(t);
        cx.emit(GalleryEvent::ThemeChanged);
        cx.refresh_windows();
    }

    fn fire_toast(&mut self, cx: &mut Context<Self>) {
        let (tone, title, body) = TOAST_SAMPLES[(self.next_toast as usize) % TOAST_SAMPLES.len()];
        self.toasts.push(Toast { id: self.next_toast, tone, title, body, born: Instant::now() });
        self.next_toast += 1;
        if self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST_LIFE).await;
            let _ = this.update(cx, |g, cx| {
                g.toasts.retain(|t| t.born.elapsed() < TOAST_LIFE);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn move_focus(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.stops.len();
        let cur = self.stops.iter().position(|h| h.is_focused(window));
        let next = match (cur, back) {
            (None, false) => 0,
            (None, true) => n - 1,
            (Some(i), false) => (i + 1) % n,
            (Some(i), true) => (i + n - 1) % n,
        };
        window.focus(&self.stops[next]);
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = ev.keystroke.modifiers;
        if m.control || m.alt || m.platform {
            return;
        }
        match ev.keystroke.key.as_str() {
            "escape" => cx.emit(GalleryEvent::Close),
            "t" => self.cycle_theme(cx),
            "tab" => self.move_focus(m.shift, window, cx),
            "space" | "enter" => {
                if let Some(i) = self.stops.iter().position(|h| h.is_focused(window)) {
                    match i {
                        2..=4 => self.toggles[i - 2] = !self.toggles[i - 2],
                        _ => self.fire_toast(cx),
                    }
                    cx.notify();
                }
            }
            "down" => {
                self.selected_row = (self.selected_row + 1).min(3);
                cx.notify();
            }
            "up" => {
                self.selected_row = self.selected_row.saturating_sub(1);
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let c = tk().c;
        let chips: Vec<_> = UiTheme::ALL.into_iter().map(|t| theme_chip(t, cx)).collect();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(14.))
            .h(px(52.))
            .px(px(24.))
            .flex_shrink_0()
            .bg(rgb(c.chrome))
            .border_b_1()
            .border_color(rgb(c.line))
            .child(mark::glyph(22.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child("PRM / DESIGN SYSTEM / REV A"))
                    .child(text_style(div(), typ::TITLE).text_color(rgb(c.text)).child("Component gallery")),
            )
            .child(div().flex_1())
            .child(text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child("THEME"))
            .children(chips)
            .child(div().w(px(1.)).h(px(22.)).bg(rgb(c.line)))
            .child(
                button("gallery-close", "Close", ButtonKind::Ghost)
                    .on(c.chrome)
                    .shortcut("ESC")
                    .build()
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(GalleryEvent::Close))),
            )
    }

    fn tokens_section(&self) -> impl IntoElement + use<> {
        let c = tk().c;
        let roles: [(&str, u32); 21] = [
            ("canvas", c.canvas),
            ("chrome", c.chrome),
            ("surface", c.surface),
            ("raised", c.raised),
            ("sunken", c.sunken),
            ("hover", c.hover),
            ("pressed", c.pressed),
            ("line", c.line),
            ("line_strong", c.line_strong),
            ("text", c.text),
            ("text_muted", c.text_muted),
            ("text_faint", c.text_faint),
            ("accent", c.accent),
            ("accent_wash", c.accent_wash),
            ("on_accent", c.on_accent),
            ("signal", c.signal),
            ("success", c.success),
            ("warning", c.warning),
            ("danger", c.danger),
            ("info", c.info),
            ("scrim", c.scrim),
        ];
        let swatches = div().flex().flex_row().flex_wrap().gap(px(8.)).children(roles.into_iter().map(|(name, v)| {
            panel(Cuts::tab(cut::SM), c.raised, c.surface, elevation::FLAT)
                .w(px(116.))
                .flex()
                .flex_col()
                .child(div().h(px(34.)).bg(rgb(v)).border_b_1().border_color(rgb(c.line)))
                .child(
                    div()
                        .px(px(8.))
                        .py(px(5.))
                        .flex()
                        .flex_col()
                        .child(text_style(div(), typ::SMALL).text_color(rgb(c.text)).child(name))
                        .child(text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child(format!("#{v:06X}"))),
                )
        }));
        let type_rows = [
            ("Display", typ::DISPLAY, "PURRMINAL"),
            ("Heading", typ::HEADING, "Sessions, precisely framed"),
            ("Title", typ::TITLE, "Connection profile"),
            ("Body", typ::BODY, "Keystrokes go to the focused pane. 中文界面同样清晰。"),
            ("Small", typ::SMALL, "Secondary detail and captions"),
            ("Label", typ::LABEL, "SECTION LABEL"),
            ("Micro", typ::MICRO, "PANE 02 / 04 · 120×38 · UTF-8"),
        ];
        let type_scale = div().flex().flex_col().gap(px(6.)).children(type_rows.into_iter().map(|(name, t, sample)| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(16.))
                .child(text_style(div(), typ::MICRO).w(px(92.)).flex_shrink_0().text_color(rgb(c.text_faint)).child(format!("{} {}/{}", name.to_uppercase(), t.size, t.line_height)))
                .child(text_style(div(), t).text_color(rgb(c.text)).child(sample))
        }));
        let spacing = div().flex().flex_row().items_end().gap(px(10.)).children(tokens::SPACE.iter().enumerate().skip(1).map(|(i, v)| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.))
                .child(div().w(px(*v)).h(px(*v)).bg(rgb(c.accent_wash)).border_1().border_color(rgb(c.accent)))
                .child(text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child(format!("S{i}·{v}")))
        }));
        let cuts = div().flex().flex_row().gap(px(12.)).children(
            [
                ("ALL·SM", Cuts::all(cut::SM)),
                ("DIAG·MD", Cuts::diagonal(cut::MD)),
                ("TAB·MD", Cuts::tab(cut::MD)),
                ("DIAG·LG", Cuts::diagonal(cut::LG)),
                ("ALL·XL", Cuts::all(cut::XL)),
            ]
            .into_iter()
            .map(|(name, k)| {
                panel(k, c.raised, c.surface, elevation::FLAT)
                    .w(px(96.))
                    .h(px(60.))
                    .flex()
                    .items_end()
                    .p(px(8.))
                    .child(text_style(div(), typ::MICRO).text_color(rgb(c.text_muted)).child(name))
            }),
        );
        let elev = div().flex().flex_row().gap(px(18.)).children(
            [("FLAT", elevation::FLAT), ("RAISED", elevation::RAISED), ("OVERLAY", elevation::OVERLAY), ("MODAL", elevation::MODAL)]
                .into_iter()
                .map(|(name, e)| {
                    panel(Cuts::diagonal(cut::MD), c.raised, c.surface, e)
                        .w(px(110.))
                        .h(px(60.))
                        .flex()
                        .items_end()
                        .p(px(8.))
                        .child(text_style(div(), typ::MICRO).text_color(rgb(c.text_muted)).child(name))
                }),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(section_header("01", "Color roles", format!("{} · {}", theme().code(), theme().name().to_uppercase())))
            .child(swatches)
            .child(section_header("02", "Type scale", "UI NOTO SANS CJK / DATA DEJAVU MONO"))
            .child(type_scale)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(40.))
                    .child(div().flex().flex_col().gap(px(12.)).child(section_header("03", "Spacing", "PX")).child(spacing))
                    .child(div().flex().flex_col().gap(px(12.)).child(section_header("04", "Corner cuts", "45°")).child(cuts)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(40.))
                    .child(div().flex().flex_col().gap(px(12.)).child(section_header("05", "Elevation", "4 LEVELS")).child(elev))
                    .child(div().flex().flex_col().gap(px(12.)).child(section_header("06", "Motion", "EASING / SPRING")).child(motion_plots())),
            )
    }

    fn controls_section(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let c = tk().c;
        let kinds = [ButtonKind::Primary, ButtonKind::Secondary, ButtonKind::Ghost, ButtonKind::Danger];
        let names = ["Connect", "Duplicate", "Details", "Disconnect"];
        let sizes = [ButtonSize::Small, ButtonSize::Medium, ButtonSize::Large];
        let grid = div().flex().flex_col().gap(px(10.)).children(sizes.into_iter().enumerate().map(|(si, size)| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .child(text_style(div(), typ::MICRO).w(px(56.)).text_color(rgb(c.text_faint)).child(["SMALL", "MEDIUM", "LARGE"][si]))
                .children(kinds.into_iter().enumerate().map(move |(ki, k)| {
                    button(("btn", si * 10 + ki), names[ki], k).size(size).build()
                }))
                .child(button(("btn-dis", si), "Disabled", ButtonKind::Secondary).size(size).disabled(true).build())
        }));
        let f0 = self.stops[0].is_focused(window);
        let f1 = self.stops[1].is_focused(window);
        let focus_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(14.))
            .child(text_style(div(), typ::MICRO).w(px(56.)).text_color(rgb(c.text_faint)).child("FOCUS"))
            .child(
                button("btn-toast", "Fire toast", ButtonKind::Primary)
                    .leading("▸")
                    .shortcut("SPACE")
                    .focused(f0, self.motion)
                    .build()
                    .track_focus(&self.stops[0])
                    .tooltip(tooltip("Show a sample notification", Some("Space")))
                    .on_click(cx.listener(|g, _, window, cx| {
                        window.focus(&g.stops[0]);
                        g.fire_toast(cx);
                    })),
            )
            .child(
                button("btn-theme", "Next theme", ButtonKind::Secondary)
                    .leading("◐")
                    .shortcut("T")
                    .focused(f1, self.motion)
                    .build()
                    .track_focus(&self.stops[1])
                    .tooltip(tooltip("Cycle Graphite, Vellum, Ember, Halcyon", Some("T")))
                    .on_click(cx.listener(|g, _, window, cx| {
                        window.focus(&g.stops[1]);
                        g.cycle_theme(cx);
                    })),
            )
            .child(text_style(div(), typ::SMALL).text_color(rgb(c.text_faint)).child("Tab moves focus · the bracket ring springs in on focus"));

        let chips = div()
            .flex()
            .flex_row()
            .items_end()
            .bg(rgb(c.chrome))
            .border_b_1()
            .border_color(rgb(c.line))
            .child(tab_chip("chip-1", 0, "build-node-02", false, 1))
            .child(tab_chip("chip-2", 1, "~/src/purrminal", true, 3))
            .child(tab_chip("chip-3", 2, "edge-relay-07", false, 2))
            .child(div().flex_1());
        let badges = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(8.))
            .children(Tone::ALL.into_iter().map(|t| badge(t.name(), t)))
            .child(badge("SSH", Tone::Accent))
            .child(badge("Serial 115200", Tone::Info))
            .child(badge("Recording", Tone::Danger));
        let keycaps = div()
            .flex()
            .flex_row()
            .gap(px(16.))
            .items_center()
            .child(keys("Ctrl+Shift+T"))
            .child(keys("Ctrl+,"))
            .child(keys("Alt+Enter"))
            .child(keys("F11"));

        let f_input = window.focused(cx).is_some_and(|f| f == self.stops[0] || f == self.stops[1]);
        let inputs = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .w(px(420.))
            .child(input_frame("in-1", "Host", text_style(div(), typ::BODY).text_color(rgb(c.text_faint)).child("user@hostname:22"), false, false, self.motion))
            .child(input_frame(
                "in-2",
                "Find",
                div().flex().flex_row().items_center().gap(px(1.)).child("cargo test --work").child(caret("in-2-caret", self.motion)),
                true,
                false,
                self.motion,
            ))
            .child(input_frame("in-3", "Port", div().child("70000"), false, true, self.motion))
            .child(text_style(div(), typ::SMALL).text_color(rgb(c.danger)).child("Port must be between 1 and 65535."))
            .when(f_input, |d| d);
        let toggle_labels = ["Copy on select", "Audible bell", "Ligatures"];
        let toggles = div().flex().flex_col().gap(px(10.)).children((0..3).map(|i| {
            let on = self.toggles[i];
            let focused = self.stops[2 + i].is_focused(window);
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .relative()
                        .child(toggle(("tg", i), on, self.motion).track_focus(&self.stops[2 + i]).on_click(cx.listener(move |g, _, window, cx| {
                            window.focus(&g.stops[2 + i]);
                            g.toggles[i] = !g.toggles[i];
                            cx.notify();
                        })))
                        .when(focused, |d| d.child(focus_ring(("tg-ring", i), self.motion))),
                )
                .child(text_style(div(), typ::BODY).text_color(rgb(c.text)).child(toggle_labels[i]))
                .child(text_style(div(), typ::MICRO).text_color(rgb(if on { c.accent } else { c.text_faint })).child(if on { "ON" } else { "OFF" }))
        }));
        let meters = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().flex().flex_row().gap(px(10.)).items_center().child(text_style(div(), typ::MICRO).w(px(90.)).text_color(rgb(c.text_faint)).child("SCROLLBACK")).child(meter(0.62, 24, Tone::Accent)))
            .child(div().flex().flex_row().gap(px(10.)).items_center().child(text_style(div(), typ::MICRO).w(px(90.)).text_color(rgb(c.text_faint)).child("THROUGHPUT")).child(meter(0.3, 24, Tone::Signal)))
            .child(div().flex().flex_row().gap(px(10.)).items_center().child(text_style(div(), typ::MICRO).w(px(90.)).text_color(rgb(c.text_faint)).child("PACKET LOSS")).child(meter(0.85, 24, Tone::Danger)));

        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(section_header("07", "Buttons", "PRIMARY / SECONDARY / GHOST / DANGER"))
            .child(grid)
            .child(focus_row)
            .child(section_header("08", "Tabs, badges, keys", "TAB CHIP · BADGE · KBD"))
            .child(chips)
            .child(badges)
            .child(keycaps)
            .child(section_header("09", "Inputs and switches", "REST / FOCUS / INVALID"))
            .child(div().flex().flex_row().gap(px(40.)).child(inputs).child(toggles).child(meters))
    }

    fn data_section(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let c = tk().c;
        let rows = [
            ("LC", "Local shell", "/bin/bash · default", "LOCAL"),
            ("ED", "edge-relay-07", "ops@10.40.2.7 · jump bastion-a", "SSH 22"),
            ("BN", "build-node-02", "ci@build-node-02 · key ed25519", "SSH 2222"),
            ("TT", "Bench serial", "/dev/ttyUSB0 · 115200 8N1", "SERIAL"),
        ];
        let list = panel(Cuts::diagonal(cut::MD), c.surface, c.surface, elevation::RAISED)
            .w(px(460.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .children(rows.into_iter().enumerate().map(|(i, (g, t, s, m))| {
                list_row(("row", i), g, t, s, m, i == self.selected_row).on_click(cx.listener(move |g, _, _, cx| {
                    g.selected_row = i;
                    cx.notify();
                }))
            }));
        let tip = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(tooltip_card("Split right".into(), Some("Ctrl+Shift+D".into()), None))
            .child(tooltip_card("Broadcast input".into(), Some("Ctrl+Alt+I".into()), Some("Keystrokes go to every pane in this tab until you turn it off.".into())))
            .child(
                button("tip-host", "Hover me", ButtonKind::Secondary)
                    .build()
                    .tooltip(tooltip("Tooltips appear after a short dwell", Some("Ctrl+K"))),
            );
        let status = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .h(px(24.))
            .px(px(10.))
            .bg(rgb(c.chrome))
            .border_1()
            .border_color(rgb(c.line))
            .child(status_segment("", "VECTOR", Some(Tone::Accent)))
            .child(slash(c.line_strong, 12.))
            .child(status_segment("Tab", "02 / 03", None))
            .child(slash(c.line_strong, 12.))
            .child(status_segment("Pane", "03 / 03", None))
            .child(slash(c.line_strong, 12.))
            .child(status_segment("Link", "SSH · 23 ms", Some(Tone::Success)))
            .child(div().flex_1())
            .child(status_segment("Enc", "UTF-8", None))
            .child(slash(c.line_strong, 12.))
            .child(status_segment("Size", "120×38", None))
            .child(slash(c.line_strong, 12.))
            .child(status_segment("UI", format!("{} {}", theme().code(), theme().name().to_uppercase()), None));
        let readouts = div()
            .flex()
            .flex_row()
            .gap(px(28.))
            .child(readout("Latency", "23 ms"))
            .child(readout("Cipher", "chacha20-poly1305"))
            .child(readout("Uptime", "04:12:37"))
            .child(readout("Rows × cols", "38 × 120"));
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(section_header("10", "Lists and tooltips", "LIST ROW · TOOLTIP"))
            .child(div().flex().flex_row().gap(px(40.)).child(list).child(tip))
            .child(section_header("11", "Status bar", "SEGMENTS · READOUTS"))
            .child(status)
            .child(readouts)
            .child(section_header("12", "Mark", "GEOMETRIC CAT HEAD"))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_end()
                    .gap(px(28.))
                    .child(mark::hero("gallery-hero", 120., self.motion))
                    .child(mark::mark(64., mark::MarkStyle { line: 1.5, wash: true, ears: true, color: c.text }))
                    .child(mark::mark(32., mark::MarkStyle { line: 1.3, wash: false, ears: true, color: c.text_muted }))
                    .child(mark::glyph(16.)),
            )
    }
}

fn theme_chip(t: UiTheme, cx: &mut Context<Gallery>) -> impl IntoElement + use<> {
    let c = tk().c;
    let active = theme() == t;
    let tc = t.tokens().c;
    div()
        .id(SharedString::from(format!("theme-{}", t.name())))
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .px(px(8.))
        .cursor_pointer()
        .bg(rgb(if active { c.raised } else { c.chrome }))
        .hover(|s| s.bg(rgb(tk().c.hover)))
        .child(div().flex().flex_row().child(div().w(px(9.)).h(px(14.)).bg(rgb(tc.canvas))).child(div().w(px(5.)).h(px(14.)).bg(rgb(tc.accent))))
        .child(text_style(div(), typ::MICRO).text_color(rgb(if active { c.text } else { c.text_muted })).child(t.name().to_uppercase()))
        .child(chamfer(Cuts::diagonal(cut::XS + 1.), Some(c.chrome), Some(if active { c.accent } else { c.line }), Some(c.line_strong)))
        .on_click(cx.listener(move |g, _, _, cx| g.pick_theme(t, cx)))
}

/// Plots the easing curves and springs on a grid.
fn motion_plots() -> impl IntoElement + use<> {
    let c = tk().c;
    let curves: [(&str, u32); 6] = [("STANDARD", c.accent), ("ENTER", c.info), ("EXIT", c.text_faint), ("MECH", c.signal), ("SNAPPY", c.success), ("PLAYFUL", c.warning)];
    let legend = div().flex().flex_col().gap(px(3.)).children(curves.into_iter().map(|(n, col)| {
        div().flex().flex_row().items_center().gap(px(6.)).child(div().w(px(10.)).h(px(2.)).bg(rgb(col))).child(text_style(div(), typ::MICRO).text_color(rgb(tk().c.text_muted)).child(n))
    }));
    let (grid, line) = (c.line, c.line_strong);
    let plot = div().w(px(200.)).h(px(110.)).relative().bg(rgb(c.sunken)).child(
        canvas(|_, _, _| (), move |b, _, window, _| {
            let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
            let pad = 10.;
            let (pw, ph) = (w - 2. * pad, h - 2. * pad - 10.);
            for i in 0..=4 {
                let x = pad + pw * i as f32 / 4.;
                stroke_local(window, b, &[(x, pad), (x, pad + ph + 10.)], 1., hx(grid), false);
            }
            let base = pad + 10. + ph;
            stroke_local(window, b, &[(pad, base), (pad + pw, base)], 1., hx(line), false);
            stroke_local(window, b, &[(pad, pad + 10.), (pad + pw, pad + 10.)], 1., hx(line), false);
            let fns: [Box<dyn Fn(f32) -> f32>; 6] = [
                Box::new(easing::standard),
                Box::new(easing::enter),
                Box::new(easing::exit),
                Box::new(easing::mechanical),
                Box::new(Spring::SNAPPY.easing()),
                Box::new(Spring::PLAYFUL.easing()),
            ];
            for (fun, (_, col)) in fns.iter().zip(curves) {
                let pts: Vec<(f32, f32)> = (0..=48).map(|i| {
                    let t = i as f32 / 48.;
                    (pad + pw * t, base - ph * fun(t))
                }).collect();
                stroke_local(window, b, &pts, 1.5, hx(col), false);
            }
        })
        .size_full(),
    );
    div().flex().flex_row().gap(px(14.)).child(plot).child(legend)
}

impl Render for Gallery {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = tk().c;
        let toasts: Vec<_> = self
            .toasts
            .iter()
            .map(|t| toast(("toast", t.id as usize), t.tone, self.motion, t.title, t.body, TOAST_LIFE))
            .collect();
        let tokens = self.tokens_section();
        let controls = self.controls_section(window, cx);
        let data = self.data_section(cx);
        let header = self.header(cx);
        div()
            .id("gallery")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(rgb(c.canvas))
            .text_color(rgb(c.text))
            .font_family(typ::UI_FONT)
            .child(header)
            .child(
                div()
                    .id("gallery-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(28.))
                            .p(px(24.))
                            .bg(rgb(c.surface))
                            .child(tokens)
                            .child(controls)
                            .child(data)
                            .child(text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child(format!(
                                "PURRMINAL DESIGN SYSTEM · {} TOKENS · CONTRAST AA+ · {}",
                                theme().code(),
                                if theme().is_dark() { "DARK" } else { "LIGHT" }
                            ))),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .right(px(20.))
                    .bottom(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .children(toasts),
            )
            .child(div().absolute().top(px(52.)).left_0().right_0().h(px(1.)).bg(rgb(mix(c.line, c.accent, 0.35))))
    }
}
