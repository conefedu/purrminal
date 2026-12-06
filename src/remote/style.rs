//! Local visual tokens for the remote workflow views.
//!
//! Role names mirror the shared design system being built on lane/design
//! (`design::tokens::Colors`), so switching to `crate::design::tk()` is a
//! one-line change once it lands on main. The look: graphite instrument
//! panels, hairline rules, one cool accent, a warm signal color for live
//! data, small-caps data labels and chamfered "plate" corners.

use gpui::*;

#[derive(Debug, Clone, Copy)]
#[allow(dead_code)] // full role set, matching the design system
pub struct Colors {
    pub canvas: u32,
    pub chrome: u32,
    pub surface: u32,
    pub raised: u32,
    pub sunken: u32,
    pub hover: u32,
    pub line: u32,
    pub line_strong: u32,
    pub text: u32,
    pub text_muted: u32,
    pub text_faint: u32,
    pub accent: u32,
    pub accent_wash: u32,
    pub on_accent: u32,
    pub signal: u32,
    pub success: u32,
    pub warning: u32,
    pub danger: u32,
    pub scrim: u32,
}

pub const GRAPHITE: Colors = Colors {
    canvas: 0x0b0e11,
    chrome: 0x0f1317,
    surface: 0x13181d,
    raised: 0x192027,
    sunken: 0x0a0d10,
    hover: 0x1e262e,
    line: 0x232c35,
    line_strong: 0x34414d,
    text: 0xd9e1e8,
    text_muted: 0x8d9aa6,
    text_faint: 0x56636f,
    accent: 0x5ee0c8,
    accent_wash: 0x12302c,
    on_accent: 0x04130f,
    signal: 0xffb547,
    success: 0x7bd88f,
    warning: 0xffcf5c,
    danger: 0xff6b6b,
    scrim: 0x05070a,
};

pub fn tk() -> &'static Colors {
    &GRAPHITE
}

pub const MONO: &str = "JetBrains Mono";
pub const UI: &str = "Noto Sans CJK SC";

pub fn hx(c: u32) -> Hsla {
    rgb(c).into()
}

pub fn hxa(c: u32, a: f32) -> Hsla {
    let mut h: Hsla = rgb(c).into();
    h.a = a;
    h
}

/// Upper-cased, letter-spaced data label.
pub fn caps(s: &str) -> SharedString {
    let mut out = String::with_capacity(s.len() * 2);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && c != ' ' {
            out.push('\u{2009}');
        }
        out.extend(c.to_uppercase());
    }
    out.into()
}

/// Tiny caps label (`LINK`, `LATENCY`).
pub fn label(s: &str) -> Div {
    div().text_size(px(9.5)).text_color(hx(tk().text_faint)).font_family(MONO).child(caps(s))
}

/// A key/value readout: faint caps key over a mono value.
pub fn readout(key: &str, value: impl Into<SharedString>, tone: u32) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(label(key))
        .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(tone)).child(value.into()))
}

/// Four L-shaped corner ticks, absolutely positioned inside a `relative()` parent.
pub fn brackets(color: u32, arm: f32) -> impl IntoElement {
    let c = hx(color);
    let w = px(1.);
    let a = px(arm);
    let tick = move || div().absolute().border_color(c);
    div()
        .absolute()
        .inset_0()
        .child(tick().top_0().left_0().w(a).h(a).border_t(w).border_l(w))
        .child(tick().top_0().right_0().w(a).h(a).border_t(w).border_r(w))
        .child(tick().bottom_0().left_0().w(a).h(a).border_b(w).border_l(w))
        .child(tick().bottom_0().right_0().w(a).h(a).border_b(w).border_r(w))
}

/// A 45° chamfer cut into the top-left corner: a stair of 1px rows in the
/// backdrop color with a hairline along the diagonal. Place inside a
/// `relative()` parent.
pub fn notch(backdrop: u32, size: f32) -> impl IntoElement {
    let n = size.max(2.) as usize;
    div().absolute().top_0().left_0().flex().flex_col().children((0..n).map(move |i| {
        let w = (n - i) as f32;
        div().h(px(1.)).w(px(w)).flex().child(div().h_full().flex_1().bg(hx(backdrop))).child(div().h_full().w(px(1.)).bg(hx(tk().line_strong)))
    }))
}

/// Segmented meter (LED bar). `fraction` 0..=1.
pub fn meter(fraction: f32, segments: usize, on: u32, width: f32) -> Div {
    let lit = (fraction.clamp(0., 1.) * segments as f32).round() as usize;
    let gap = 2.;
    let seg_w = ((width - gap * (segments as f32 - 1.)) / segments as f32).max(1.);
    div().flex().gap(px(gap)).children((0..segments).map(move |i| {
        div().w(px(seg_w)).h(px(4.)).bg(if i < lit { hx(on) } else { hx(tk().line) })
    }))
}

/// Small outlined badge.
pub fn badge(text: &str, color: u32) -> Div {
    div()
        .px(px(5.))
        .py(px(0.5))
        .border_1()
        .border_color(hxa(color, 0.45))
        .bg(hxa(color, 0.08))
        .text_color(hx(color))
        .font_family(MONO)
        .text_size(px(9.5))
        .child(caps(text))
}

/// A keycap hint (`↵`, `Esc`, `Ctrl+N`).
pub fn kbd(key: &str) -> Div {
    div()
        .px(px(4.))
        .min_w(px(16.))
        .flex()
        .justify_center()
        .border_1()
        .border_color(hx(tk().line_strong))
        .border_b_2()
        .bg(hx(tk().raised))
        .text_color(hx(tk().text_muted))
        .font_family(MONO)
        .text_size(px(10.))
        .child(key.to_string())
}

/// A row of keyboard hints for the footer.
pub fn hint(key: &str, what: &str) -> Div {
    div().flex().items_center().gap(px(5.)).child(kbd(key)).child(div().text_size(px(11.)).text_color(hx(tk().text_faint)).child(what.to_string()))
}

/// Kind glyph shown in profile rows.
pub fn kind_color(kind: purrminal_remote::catalog::Kind) -> u32 {
    use purrminal_remote::catalog::Kind;
    match kind {
        Kind::Ssh => tk().accent,
        Kind::Serial => tk().signal,
        Kind::Telnet => 0x9fa8ff,
    }
}

/// Parses `#rrggbb` / `#rgb` profile colors.
pub fn parse_color(s: &str) -> Option<u32> {
    let h = s.trim().strip_prefix('#')?;
    match h.len() {
        6 => u32::from_str_radix(h, 16).ok(),
        3 => {
            let v = u32::from_str_radix(h, 16).ok()?;
            let (r, g, b) = ((v >> 8) & 0xf, (v >> 4) & 0xf, v & 0xf);
            Some((r * 17) << 16 | (g * 17) << 8 | b * 17)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{caps, parse_color};

    #[test]
    fn colors_and_caps() {
        assert_eq!(parse_color("#ff8800"), Some(0xff8800));
        assert_eq!(parse_color("#f80"), Some(0xff8800));
        assert_eq!(parse_color("red"), None);
        assert_eq!(caps("ab").to_string(), "A\u{2009}B");
    }
}
