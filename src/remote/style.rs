//! Remote-workflow view helpers on top of the shared design system
//! (`crate::design`). Colors, fonts, chamfers, buttons, keycaps, toasts and
//! input frames all come from `design::components`; this module only adds the
//! small composites the connection views repeat (readouts, kind colors,
//! LED meters sized to a column).

use gpui::*;

use super::i18n::Translator;

pub use crate::design::components::{self as dc, ButtonKind, Tone};
pub use crate::design::tokens::{cut, elevation, mix, Colors, Cuts};

/// Theme-aware color roles (follows the user's UI theme).
pub fn tk() -> &'static Colors {
    &crate::design::tk().c
}

pub const MONO: &str = crate::design::tokens::typ::MONO_FONT;
pub const UI: &str = crate::design::tokens::typ::UI_FONT;

pub fn hx(c: u32) -> Hsla {
    dc::hx(c)
}

pub fn hxa(c: u32, a: f32) -> Hsla {
    dc::hx_a(c, a)
}

/// Color behind the hub's modal plates: the scrim laid over the canvas.
pub fn scrim_backdrop() -> u32 {
    mix(tk().canvas, tk().scrim, 0.82)
}

/// A design-system cut-corner plate.
pub fn plate(cuts: f32, fill: u32, backdrop: u32, elev: crate::design::tokens::Elevation) -> dc::Panel {
    dc::panel(Cuts::diagonal(cuts), fill, backdrop, elev)
}

/// Chamfered design-system button.
pub fn button(id: impl Into<ElementId>, text: &str, kind: ButtonKind, backdrop: u32) -> dc::Button {
    dc::button(id, text.to_string(), kind).on(backdrop)
}

/// Corner registration brackets (design system), inside a `relative()` parent.
pub fn brackets(color: u32, arm: f32) -> impl IntoElement {
    dc::brackets(color, arm, 1.)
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

/// Keycap (design system).
pub fn kbd(key: &str) -> Div {
    dc::kbd(key.to_string())
}

/// Small mono label for user data. Do not translate or change its case.
pub(super) fn literal_label(text: impl Into<SharedString>) -> Div {
    div().text_size(px(9.5)).text_color(hx(tk().text_faint)).font_family(MONO).child(text.into())
}

fn literal_badge(text: impl Into<SharedString>, color: u32) -> Div {
    div()
        .px(px(5.))
        .py(px(0.5))
        .border_1()
        .border_color(hxa(color, 0.45))
        .bg(hxa(color, 0.08))
        .text_color(hx(color))
        .font_family(MONO)
        .text_size(px(9.5))
        .child(text.into())
}

/// A catalog tag is user data, not a localized UI badge.
pub(super) fn tag_badge(tag: &str, color: u32) -> Div {
    literal_badge(format!("#{tag}"), color)
}

impl Translator {
    /// Upper-cased UI label (design-system caps).
    /// Translated with the current interface owner locale.
    pub(super) fn caps(self, s: &str) -> SharedString {
        dc::caps(self.t(s))
    }

    /// Tiny caps label (`LINK`, `LATENCY`).
    pub(super) fn label(self, s: &str) -> Div {
        literal_label(self.caps(s))
    }

    /// A key/value readout: faint caps key over a mono value.
    pub(super) fn readout(self, key: &str, value: impl Into<SharedString>, tone: u32) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(self.label(key))
            .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(tone)).child(value.into()))
    }

    /// Small outlined badge.
    pub(super) fn badge(self, text: &str, color: u32) -> Div {
        literal_badge(self.caps(text), color)
    }

    /// A row of keyboard hints for the footer.
    pub(super) fn hint(self, key: &str, what: &str) -> Div {
        div().flex().items_center().gap(px(5.)).child(kbd(key)).child(div().text_size(px(11.)).text_color(hx(tk().text_faint)).child(self.t(what).to_string()))
    }
}

/// Kind glyph shown in profile rows.
pub fn kind_color(kind: purrminal_remote::catalog::Kind) -> u32 {
    use purrminal_remote::catalog::Kind;
    match kind {
        Kind::Ssh => tk().accent,
        Kind::Serial => tk().signal,
        Kind::Telnet => tk().info,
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
    use super::{Translator, parse_color};
    use crate::i18n::Locale;

    #[test]
    fn colors_and_caps() {
        assert_eq!(parse_color("#ff8800"), Some(0xff8800));
        assert_eq!(parse_color("#f80"), Some(0xff8800));
        assert_eq!(parse_color("red"), None);
        let raw = "ab";
        assert_eq!(Translator(Locale::English).caps(raw).to_string(), "AB");
    }
}
