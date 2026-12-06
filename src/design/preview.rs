//! A live miniature of the Purrminal window (interface theme chrome around a
//! terminal drawn with the real color scheme, font, size, cursor and tabs
//! location). Shared by Settings and the first-run setup.

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use purrminal_config::{Appearance, CursorShape, TabsLocation};
use purrminal_themes::ColorScheme;

use super::components::*;
use super::tokens::{Cuts, cut, elevation, typ};
use super::{mark, theme, tk};

/// Font size used in the miniature: the real size, clamped so the mock stays legible.
pub fn mock_font_size(size: f32) -> f32 {
    size.clamp(9., 18.)
}

fn cursor(id: &'static str, shape: CursorShape, blink: bool, color: u32, size: f32) -> AnyElement {
    let (w, h) = match shape {
        CursorShape::Block => (size * 0.6, size * 1.2),
        CursorShape::Beam => (2., size * 1.2),
        CursorShape::Underline => (size * 0.6, 2.),
    };
    let el = div().w(px(w)).h(px(h)).when(shape == CursorShape::Underline, |d| d.mt(px(size * 1.1))).bg(rgb(color));
    if blink {
        animated(el, id, Animation::new(Duration::from_millis(1060)).repeat(), 0., |el, t| el.opacity(if t < 0.55 { 1. } else { 0. }))
    } else {
        el.into_any_element()
    }
}

/// The window miniature. `height` is the terminal area height in px.
pub fn window_mock(a: &Appearance, scheme: &ColorScheme, height: f32) -> Div {
    let c = tk().c;
    let fs = mock_font_size(a.effective_font_size());
    let ansi = |i: usize| scheme.colors[i].to_u32();
    let fg = scheme.foreground.to_u32();
    let line = |parts: Vec<(String, u32)>| {
        div().flex().flex_row().children(parts.into_iter().map(|(t, col)| div().text_color(rgb(col)).child(t)))
    };
    let prompt = |cmd: &str| line(vec![("~/src/purrminal".into(), ansi(4)), (" $ ".into(), ansi(2)), (cmd.into(), fg)]);
    let term = div()
        .flex_1()
        .min_w_0()
        .h(px(height))
        .overflow_hidden()
        .p(px(10.))
        .flex()
        .flex_col()
        .gap(px(1.))
        .bg(rgba(super::tokens::alpha(scheme.background.to_u32(), a.opacity.clamp(0.3, 1.))))
        .font_family(SharedString::from(a.font.clone()))
        .text_size(px(fs))
        .line_height(px(fs * 1.25))
        .child(prompt("cargo test --workspace"))
        .child(line(vec![("   Compiling ".into(), ansi(2)), ("purrminal v0.1.0".into(), fg)]))
        .child(line(vec![("test result: ".into(), fg), ("ok".into(), ansi(10)), (". 266 passed".into(), fg)]))
        .child(line(vec![("warning".into(), ansi(3)), (": 1 unused import".into(), fg)]))
        .child(line(vec![("error".into(), ansi(1)), ("[E0425]: not in scope".into(), fg)]))
        .child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .child(prompt(""))
                .child(cursor("mock-cursor", a.cursor, a.cursor_blink && super::motion_enabled(), scheme.cursor.to_u32(), fs)),
        )
        .child(div().mt(px(6.)).flex().flex_row().gap(px(2.)).children((0..8).map(|i| div().w(px(14.)).h(px(8.)).bg(rgb(ansi(i))))))
        .child(div().flex().flex_row().gap(px(2.)).children((8..16).map(|i| div().w(px(14.)).h(px(8.)).bg(rgb(ansi(i))))));
    let tab = |active: bool, label: &'static str| {
        text_style(div(), typ::MICRO)
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(6.))
            .h(px(18.))
            .bg(rgb(if active { c.raised } else { c.chrome }))
            .text_color(rgb(if active { c.text } else { c.text_faint }))
            .when(active, |d| d.border_t_2().border_color(rgb(c.accent)))
            .child(label)
    };
    let side = matches!(a.tabs_location, TabsLocation::Left | TabsLocation::Right);
    let make_tabs = || {
        if side {
            div()
                .w(px(60.))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .bg(rgb(c.chrome))
                .child(div().h(px(20.)).flex().items_center().justify_center().child(mark::glyph(11.)))
                .child(tab(true, "01 dev"))
                .child(tab(false, "02 ssh"))
        } else {
            div()
                .h(px(20.))
                .flex()
                .flex_row()
                .items_center()
                .bg(rgb(c.chrome))
                .child(div().w(px(20.)).flex().justify_center().child(mark::glyph(11.)))
                .child(tab(true, "01 dev"))
                .child(tab(false, "02 ssh"))
                .child(div().flex_1())
        }
    };
    let body = match a.tabs_location {
        TabsLocation::Left => div().flex().flex_row().child(make_tabs()).child(term),
        TabsLocation::Right => div().flex().flex_row().child(term).child(make_tabs()),
        _ => div().flex().flex_row().child(term),
    };
    let status = text_style(div(), typ::MICRO)
        .h(px(14.))
        .px(px(6.))
        .flex()
        .items_center()
        .gap(px(6.))
        .bg(rgb(c.chrome))
        .text_color(rgb(c.text_faint))
        .child(div().w(px(4.)).h(px(4.)).bg(rgb(c.accent)))
        .child("VECTOR")
        .child(div().flex_1())
        .child(theme().code());
    let win = panel(Cuts::diagonal(cut::MD), c.canvas, c.surface, elevation::RAISED)
        .flex()
        .flex_col()
        .overflow_hidden()
        .when(a.tabs_location == TabsLocation::Top, |w| w.child(make_tabs()))
        .child(body)
        .when(a.tabs_location == TabsLocation::Bottom, |w| w.child(make_tabs()))
        .child(status);
    div().child(win)
}

/// Settings-style caption under a mock: scheme, font, size, cursor.
pub fn mock_caption(a: &Appearance, scheme: &ColorScheme) -> Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap_x(px(18.))
        .gap_y(px(8.))
        .child(readout("Scheme", scheme.name.clone()))
        .child(readout("Font", format!("{} {}", a.font, a.effective_font_size())))
        .child(readout("Cursor", format!("{:?}{}", a.cursor, if a.cursor_blink { " · blink" } else { "" })))
        .child(readout("UI", format!("{} {}", theme().code(), theme().name())))
}

/// Heuristic list of monospace families among installed fonts, sorted, de-duplicated.
pub fn mono_font_names(all: Vec<String>) -> Vec<String> {
    const WORDS: [&str; 11] = ["mono", "code", "courier", "consolas", "terminal", "hack", "iosevka",
        "menlo", "monaco", "inconsolata", "fixed"];
    let mut out: Vec<String> = all.into_iter()
        .filter(|n| {
            !n.starts_with('.') && n.to_lowercase().split(|c: char| !c.is_alphanumeric())
                .any(|w| WORDS.contains(&w) || w.starts_with("mono"))
        })
        .collect();
    out.sort_by_key(|n| n.to_lowercase());
    out.dedup();
    out.truncate(12);
    out
}

#[cfg(test)]
mod tests {
    use super::{mock_font_size, mono_font_names};

    #[test]
    fn mock_font_size_is_clamped() {
        assert_eq!(mock_font_size(4.), 9.);
        assert_eq!(mock_font_size(14.), 14.);
        assert_eq!(mock_font_size(40.), 18.);
    }

    #[test]
    fn mono_font_names_filters_sorts_and_dedups() {
        let all = ["Noto Sans", "DejaVu Sans Mono", "Fira Code", "dejavu sans mono", "Liberation Mono", ".Hidden Mono", "Encode Sans", "Fira Sans", "Arial"]
            .map(String::from).to_vec();
        let got = mono_font_names(all);
        assert_eq!(got, vec!["DejaVu Sans Mono", "dejavu sans mono", "Fira Code", "Liberation Mono"]);
    }
}
