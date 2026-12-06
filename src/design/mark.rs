//! The Purrminal mark: an original geometric cat head built from straight
//! segments. Two chamfered ears, a cut chin, a `>` prompt for the left eye and
//! a block cursor for the right. Everything is drawn from the polygons below,
//! so it scales from the 14px tab-bar glyph to the welcome hero.

use std::time::Duration;

use gpui::*;

use super::components::{fill_local, hx, hx_a, stroke_local};
use super::tk;

/// Head silhouette, clockwise, in a unit square.
pub const HEAD: [(f32, f32); 10] = [
    (0.06, 0.46),
    (0.15, 0.05),
    (0.40, 0.29),
    (0.60, 0.29),
    (0.85, 0.05),
    (0.94, 0.46),
    (0.94, 0.75),
    (0.75, 0.94),
    (0.25, 0.94),
    (0.06, 0.75),
];
/// Inner ear chevrons (left; the right one is mirrored).
pub const EAR: [(f32, f32); 3] = [(0.13, 0.38), (0.18, 0.17), (0.33, 0.30)];
/// Left eye: a prompt chevron.
pub const PROMPT: [(f32, f32); 3] = [(0.28, 0.52), (0.40, 0.60), (0.28, 0.68)];
/// Right eye: the cursor block (x0, y0, x1, y1).
pub const CURSOR: (f32, f32, f32, f32) = (0.55, 0.63, 0.72, 0.68);

fn mirror(p: (f32, f32)) -> (f32, f32) {
    (1. - p.0, p.1)
}

/// Mark detail level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarkStyle {
    pub line: f32,
    /// Fill the head with a faint accent wash.
    pub wash: bool,
    /// Draw the inner-ear chevrons (omit at glyph sizes).
    pub ears: bool,
    pub color: u32,
}

fn paint(bounds: Bounds<Pixels>, window: &mut Window, s: MarkStyle, scan: Option<f32>, cursor_on: bool) {
    let side = f32::from(bounds.size.width).min(f32::from(bounds.size.height));
    let sc = |pts: &[(f32, f32)]| pts.iter().map(|&(x, y)| (x * side, y * side)).collect::<Vec<_>>();
    let color = hx(s.color);
    let head = sc(&HEAD);
    if s.wash {
        fill_local(window, bounds, &head, hx_a(s.color, 0.07));
    }
    stroke_local(window, bounds, &head, s.line, color, true);
    if s.ears {
        stroke_local(window, bounds, &sc(&EAR), s.line * 0.75, hx_a(s.color, 0.7), false);
        let right: Vec<_> = EAR.iter().map(|p| mirror(*p)).collect();
        stroke_local(window, bounds, &sc(&right), s.line * 0.75, hx_a(s.color, 0.7), false);
    }
    stroke_local(window, bounds, &sc(&PROMPT), s.line * 1.4, color, false);
    let (x0, y0, x1, y1) = CURSOR;
    let cur = sc(&[(x0, y0), (x1, y0), (x1, y1), (x0, y1)]);
    fill_local(window, bounds, &cur, if cursor_on { color } else { hx_a(s.color, 0.2) });
    if let Some(t) = scan {
        // Scan line sweeps down the head; fades at both ends of the cycle.
        let y = 0.08 + 0.84 * t;
        let fade = (t * std::f32::consts::PI).sin();
        let (l, r) = span_at(y);
        stroke_local(window, bounds, &sc(&[(l + 0.02, y), (r - 0.02, y)]), 1., hx_a(tk().c.signal, 0.55 * fade), false);
        for k in 0..3 {
            let yy = y - 0.025 * (k as f32 + 1.);
            if yy > 0.06 {
                let (l, r) = span_at(yy);
                stroke_local(window, bounds, &sc(&[(l + 0.03, yy), (r - 0.03, yy)]), 1., hx_a(tk().c.signal, 0.14 * fade / (k as f32 + 1.)), false);
            }
        }
    }
}

/// Horizontal extent of the head silhouette at height `y` (unit space).
pub fn span_at(y: f32) -> (f32, f32) {
    let mut xs = Vec::new();
    for i in 0..HEAD.len() {
        let (a, b) = (HEAD[i], HEAD[(i + 1) % HEAD.len()]);
        if (a.1 - y) * (b.1 - y) <= 0. && a.1 != b.1 {
            let t = (y - a.1) / (b.1 - a.1);
            xs.push(a.0 + t * (b.0 - a.0));
        }
    }
    let lo = xs.iter().cloned().fold(f32::INFINITY, f32::min);
    let hi = xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    if lo.is_finite() && hi.is_finite() { (lo, hi) } else { (0.5, 0.5) }
}

/// Static mark at `size` px.
pub fn mark(size: f32, style: MarkStyle) -> Div {
    div().w(px(size)).h(px(size)).flex_shrink_0().child(
        canvas(|_, _, _| (), move |bounds, _, window, _| paint(bounds, window, style, None, true)).size_full(),
    )
}

/// Glyph-size mark for bars.
pub fn glyph(size: f32) -> Div {
    mark(size, MarkStyle { line: 1.2, wash: false, ears: false, color: tk().c.accent })
}

/// Animated hero mark: ambient scan line and blinking cursor.
pub fn hero(id: impl Into<ElementId>, size: f32) -> impl IntoElement {
    let style = MarkStyle { line: (size / 90.).max(1.5), wash: true, ears: true, color: tk().c.accent };
    if !super::motion_enabled() {
        // Reduced motion: no scan line, steady cursor.
        return mark(size, style).into_any_element();
    }
    div().w(px(size)).h(px(size)).flex_shrink_0().with_animation(
        id,
        Animation::new(Duration::from_millis(3200)).repeat(),
        move |el, t| {
            let cursor_on = (t * 4.).fract() < 0.6;
            el.child(canvas(|_, _, _| (), move |bounds, _, window, _| paint(bounds, window, style, Some(t), cursor_on)).size_full())
        },
    ).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{CURSOR, HEAD, PROMPT, mirror, span_at};

    #[test]
    fn head_is_symmetric_and_inside_the_unit_square() {
        for p in HEAD {
            assert!((0. ..=1.).contains(&p.0) && (0. ..=1.).contains(&p.1));
            let m = mirror(p);
            assert!(HEAD.iter().any(|q| (q.0 - m.0).abs() < 1e-6 && (q.1 - m.1).abs() < 1e-6), "{p:?}");
        }
    }

    #[test]
    fn eyes_sit_inside_the_head() {
        for p in PROMPT.iter().chain([(CURSOR.0, CURSOR.1), (CURSOR.2, CURSOR.3)].iter()) {
            let (l, r) = span_at(p.1);
            assert!(p.0 > l && p.0 < r, "{p:?} outside {l}..{r}");
        }
        let (l, r) = span_at(0.6);
        assert!((l - 0.06).abs() < 1e-4 && (r - 0.94).abs() < 1e-4);
    }
}
