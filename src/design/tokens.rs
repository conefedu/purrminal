//! Design tokens for Purrminal's interface chrome.
//!
//! Tokens are plain data. Components (`design::components`) and views read them
//! through [`tk()`](super::tk), which resolves the active [`UiTheme`]. Terminal
//! output colors stay owned by the profile's color scheme; chrome tokens only
//! frame it. See `docs/design/DESIGN_SYSTEM.md`.

use std::time::Duration;

/// Semantic color roles. Values are `0xRRGGBB`; use [`alpha`] for translucent variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colors {
    /// Window backdrop behind every surface.
    pub canvas: u32,
    /// Bars: tab strip, status bar, rails.
    pub chrome: u32,
    /// Default panel surface.
    pub surface: u32,
    /// Raised surface: popovers, cards, active tab.
    pub raised: u32,
    /// Sunken surface: inputs, wells, code.
    pub sunken: u32,
    /// Pointer hover wash on interactive surfaces.
    pub hover: u32,
    /// Pressed wash.
    pub pressed: u32,
    /// Hairline rule.
    pub line: u32,
    /// Emphasized rule: section rules, focused borders at rest.
    pub line_strong: u32,
    /// Primary text.
    pub text: u32,
    /// Secondary text, labels.
    pub text_muted: u32,
    /// Tertiary text, data captions, disabled.
    pub text_faint: u32,
    /// The one signature accent. Use sparingly: active, focus, primary action.
    pub accent: u32,
    /// Low-contrast accent wash for selected rows and tags.
    pub accent_wash: u32,
    /// Text drawn on a solid accent fill.
    pub on_accent: u32,
    /// Secondary signal color for data highlights (never for primary actions).
    pub signal: u32,
    pub success: u32,
    pub warning: u32,
    pub danger: u32,
    pub info: u32,
    /// Scrim behind modal overlays (use with [`alpha`]).
    pub scrim: u32,
}

/// Spacing scale in logical pixels. Index with the `S*` constants.
pub const SPACE: [f32; 11] = [0., 2., 4., 6., 8., 12., 16., 20., 24., 32., 48.];
pub const S0: usize = 0;
pub const S1: usize = 1;
pub const S2: usize = 2;
pub const S3: usize = 3;
pub const S4: usize = 4;
pub const S5: usize = 5;
pub const S6: usize = 6;
pub const S7: usize = 7;
pub const S8: usize = 8;
pub const S9: usize = 9;
pub const S10: usize = 10;

pub fn space(step: usize) -> f32 {
    SPACE[step.min(SPACE.len() - 1)]
}

/// Corner radii. The system is mostly square: radii only soften small controls.
pub mod radius {
    pub const NONE: f32 = 0.;
    pub const XS: f32 = 1.;
    pub const SM: f32 = 2.;
    pub const MD: f32 = 4.;
}

/// Angled corner cuts (45 degree chamfers), the system's signature shape.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cuts {
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_right: f32,
    pub bottom_left: f32,
}

impl Cuts {
    pub const NONE: Cuts = Cuts::all(0.);
    pub const fn all(v: f32) -> Cuts {
        Cuts { top_left: v, top_right: v, bottom_right: v, bottom_left: v }
    }
    /// Top-left plus bottom-right: the default "data plate" silhouette.
    pub const fn diagonal(v: f32) -> Cuts {
        Cuts { top_left: v, top_right: 0., bottom_right: v, bottom_left: 0. }
    }
    /// Top-right only: tab chips and tags.
    pub const fn tab(v: f32) -> Cuts {
        Cuts { top_left: 0., top_right: v, bottom_right: 0., bottom_left: 0. }
    }
    /// Polygon outline for a `w` by `h` rectangle with these cuts, clockwise from the top-left.
    /// Cuts are clamped so opposing chamfers never cross.
    pub fn outline(&self, w: f32, h: f32) -> Vec<(f32, f32)> {
        let lim = (w.min(h) / 2.).max(0.);
        let c = |v: f32| v.clamp(0., lim);
        let (tl, tr, br, bl) = (c(self.top_left), c(self.top_right), c(self.bottom_right), c(self.bottom_left));
        let mut pts = Vec::with_capacity(8);
        let mut push = |p: (f32, f32)| {
            if pts.last() != Some(&p) {
                pts.push(p);
            }
        };
        push((tl, 0.));
        push((w - tr, 0.));
        push((w, tr));
        push((w, h - br));
        push((w - br, h));
        push((bl, h));
        push((0., h - bl));
        push((0., tl));
        if pts.len() > 1 && pts.first() == pts.last() {
            pts.pop();
        }
        pts
    }
}

/// Cut sizes by component scale.
pub mod cut {
    pub const XS: f32 = 3.;
    pub const SM: f32 = 5.;
    pub const MD: f32 = 8.;
    pub const LG: f32 = 14.;
    pub const XL: f32 = 22.;
}

/// Elevation: each level pairs a border role with a shadow.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Elevation {
    pub shadow_alpha: f32,
    pub shadow_blur: f32,
    pub shadow_y: f32,
    /// Whether the surface draws a strong (rather than hairline) border.
    pub strong_border: bool,
}

pub mod elevation {
    use super::Elevation;
    /// Flush with its parent: bars and panes.
    pub const FLAT: Elevation = Elevation { shadow_alpha: 0., shadow_blur: 0., shadow_y: 0., strong_border: false };
    /// Cards, inactive panels.
    pub const RAISED: Elevation = Elevation { shadow_alpha: 0.18, shadow_blur: 6., shadow_y: 2., strong_border: false };
    /// Popovers, tooltips, toasts.
    pub const OVERLAY: Elevation = Elevation { shadow_alpha: 0.32, shadow_blur: 18., shadow_y: 6., strong_border: true };
    /// Modal sheets above a scrim.
    pub const MODAL: Elevation = Elevation { shadow_alpha: 0.45, shadow_blur: 36., shadow_y: 12., strong_border: true };
}

/// Type scale. Interface text uses the UI face; data readouts use the mono face.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TypeStyle {
    pub size: f32,
    pub line_height: f32,
    pub weight: u16,
    pub mono: bool,
    /// Render uppercase (labels, data captions). Applied by components.
    pub caps: bool,
}

pub mod typ {
    use super::TypeStyle;
    pub const UI_FONT: &str = "Noto Sans CJK SC";
    pub const MONO_FONT: &str = "DejaVu Sans Mono";
    /// 10px mono caps: coordinates, indices, data captions.
    pub const MICRO: TypeStyle = TypeStyle { size: 10., line_height: 14., weight: 500, mono: true, caps: true };
    /// 11px caps label: section eyebrows, status segments.
    pub const LABEL: TypeStyle = TypeStyle { size: 11., line_height: 16., weight: 600, mono: false, caps: true };
    /// 12px: secondary body, captions.
    pub const SMALL: TypeStyle = TypeStyle { size: 12., line_height: 18., weight: 400, mono: false, caps: false };
    /// 13px: default body and controls.
    pub const BODY: TypeStyle = TypeStyle { size: 13., line_height: 20., weight: 400, mono: false, caps: false };
    /// 15px: panel titles.
    pub const TITLE: TypeStyle = TypeStyle { size: 15., line_height: 22., weight: 600, mono: false, caps: false };
    /// 22px: page headings.
    pub const HEADING: TypeStyle = TypeStyle { size: 22., line_height: 28., weight: 600, mono: false, caps: false };
    /// 44px: welcome wordmark.
    pub const DISPLAY: TypeStyle = TypeStyle { size: 44., line_height: 48., weight: 300, mono: false, caps: true };
}

/// Motion durations.
pub mod motion {
    use std::time::Duration;
    /// Press feedback, color swaps.
    pub const INSTANT: Duration = Duration::from_millis(80);
    /// Hover, small state changes.
    pub const FAST: Duration = Duration::from_millis(140);
    /// Panels entering, focus ring settle.
    pub const BASE: Duration = Duration::from_millis(220);
    /// Sheets, toasts, welcome intro.
    pub const SLOW: Duration = Duration::from_millis(380);
    /// Looping ambient motion (scan line, focus pulse). Must stay subtle.
    pub const AMBIENT: Duration = Duration::from_millis(2400);
}

/// Easing curves, `f(t)` for `t` in `0..=1`.
pub mod easing {
    /// Standard: symmetric ease for state changes on screen.
    pub fn standard(t: f32) -> f32 {
        cubic_bezier(0.2, 0.0, 0.0, 1.0, t)
    }
    /// Enter: decelerate into rest.
    pub fn enter(t: f32) -> f32 {
        cubic_bezier(0.05, 0.7, 0.1, 1.0, t)
    }
    /// Exit: accelerate away.
    pub fn exit(t: f32) -> f32 {
        cubic_bezier(0.3, 0.0, 0.8, 0.15, t)
    }
    /// Mechanical: crisp linear-ish snap for data readouts.
    pub fn mechanical(t: f32) -> f32 {
        cubic_bezier(0.6, 0.0, 0.2, 1.0, t)
    }
    /// Ambient pulse: 0 -> 1 -> 0 over one cycle.
    pub fn pulse(t: f32) -> f32 {
        0.5 - 0.5 * (t * std::f32::consts::TAU).cos()
    }

    /// CSS-style cubic-bezier with fixed endpoints (0,0) and (1,1).
    pub fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
        let t = t.clamp(0., 1.);
        let bez = |a: f32, b: f32, s: f32| {
            let u = 1. - s;
            3. * u * u * s * a + 3. * u * s * s * b + s * s * s
        };
        let dbez = |a: f32, b: f32, s: f32| {
            let u = 1. - s;
            3. * u * u * a + 6. * u * s * (b - a) + 3. * s * s * (1. - b)
        };
        // Newton iterations on x(s) = t, then bisection fallback.
        let mut s = t;
        for _ in 0..8 {
            let x = bez(x1, x2, s) - t;
            let d = dbez(x1, x2, s);
            if x.abs() < 1e-5 {
                return bez(y1, y2, s).clamp(0., 1.);
            }
            if d.abs() < 1e-6 {
                break;
            }
            s = (s - x / d).clamp(0., 1.);
        }
        let (mut lo, mut hi) = (0f32, 1f32);
        for _ in 0..30 {
            s = (lo + hi) / 2.;
            if bez(x1, x2, s) < t { lo = s } else { hi = s }
        }
        bez(y1, y2, s).clamp(0., 1.)
    }
}

/// A damped spring evaluated in closed form (unit mass), from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    pub stiffness: f32,
    pub damping: f32,
}

impl Spring {
    /// Snappy, barely overshoots: focus ring, tab indicator.
    pub const SNAPPY: Spring = Spring { stiffness: 420., damping: 32. };
    /// Gentle settle: panels and sheets.
    pub const GENTLE: Spring = Spring { stiffness: 180., damping: 24. };
    /// Playful overshoot: the welcome mark's ears. Use once per screen at most.
    pub const PLAYFUL: Spring = Spring { stiffness: 260., damping: 14. };

    /// Position at `t` seconds.
    pub fn value(&self, t: f32) -> f32 {
        let t = t.max(0.);
        let w0 = self.stiffness.sqrt();
        let zeta = self.damping / (2. * w0);
        if zeta < 1. {
            let wd = w0 * (1. - zeta * zeta).sqrt();
            1. - (-zeta * w0 * t).exp() * ((wd * t).cos() + zeta * w0 / wd * (wd * t).sin())
        } else {
            // Critically / over-damped: treat as critical.
            1. - (-w0 * t).exp() * (1. + w0 * t)
        }
    }

    /// Time after which the spring stays within 0.5% of rest.
    pub fn settle_time(&self) -> Duration {
        let mut t = 0f32;
        let mut last_out = 0f32;
        while t < 5. {
            if (self.value(t) - 1.).abs() > 0.005 {
                last_out = t;
            }
            t += 1. / 240.;
        }
        Duration::from_secs_f32(last_out + 1. / 240.)
    }

    /// Maps normalized `t` (0..=1 over `settle_time`) to spring position. May
    /// exceed 1 while overshooting, so do NOT pass it to
    /// `gpui::Animation::with_easing` (GPUI asserts eased deltas stay in 0..=1).
    /// Instead animate linearly and call this inside the animator closure.
    pub fn easing(self) -> impl Fn(f32) -> f32 {
        let total = self.settle_time().as_secs_f32();
        move |t| self.value(t * total)
    }
}

/// The interface themes. Terminal color schemes are chosen independently per profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UiTheme {
    /// Default dark: graphite and cold teal.
    Graphite,
    /// Light: warm paper with ink rules.
    Vellum,
    /// Signature: near-black with a hazard-amber signal.
    Ember,
    /// Signature: deep night-blue with ice cyan and a magenta trace.
    Halcyon,
}

impl UiTheme {
    pub const ALL: [UiTheme; 4] = [UiTheme::Graphite, UiTheme::Vellum, UiTheme::Ember, UiTheme::Halcyon];

    pub fn name(self) -> &'static str {
        match self {
            UiTheme::Graphite => "Graphite",
            UiTheme::Vellum => "Vellum",
            UiTheme::Ember => "Ember",
            UiTheme::Halcyon => "Halcyon",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            UiTheme::Graphite => "GR-01",
            UiTheme::Vellum => "VL-02",
            UiTheme::Ember => "EM-03",
            UiTheme::Halcyon => "HC-04",
        }
    }

    pub fn is_dark(self) -> bool {
        !matches!(self, UiTheme::Vellum)
    }

    pub fn parse(s: &str) -> Option<UiTheme> {
        UiTheme::ALL.into_iter().find(|t| t.name().eq_ignore_ascii_case(s.trim()))
    }

    pub fn next(self) -> UiTheme {
        let i = UiTheme::ALL.iter().position(|t| *t == self).unwrap_or(0);
        UiTheme::ALL[(i + 1) % UiTheme::ALL.len()]
    }

    /// Built-in terminal color scheme that pairs well. A suggestion only:
    /// profiles keep their own scheme.
    pub fn paired_scheme(self) -> &'static str {
        match self {
            UiTheme::Graphite => "Tabby Default",
            UiTheme::Vellum => "Tomorrow",
            UiTheme::Ember => "Tabby Default",
            UiTheme::Halcyon => "Tabby Default",
        }
    }

    pub fn tokens(self) -> &'static Tokens {
        match self {
            UiTheme::Graphite => &GRAPHITE,
            UiTheme::Vellum => &VELLUM,
            UiTheme::Ember => &EMBER,
            UiTheme::Halcyon => &HALCYON,
        }
    }
}

/// Every token a component may read for one theme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tokens {
    pub theme: UiTheme,
    pub c: Colors,
}

pub const GRAPHITE: Tokens = Tokens {
    theme: UiTheme::Graphite,
    c: Colors {
        canvas: 0x0b0f14,
        chrome: 0x10161d,
        surface: 0x131a22,
        raised: 0x18212b,
        sunken: 0x0d1218,
        hover: 0x1b2631,
        pressed: 0x22303c,
        line: 0x243140,
        line_strong: 0x34485a,
        text: 0xe6eef4,
        text_muted: 0xa2b3c1,
        text_faint: 0x6c7d8c,
        accent: 0x5ee6d0,
        accent_wash: 0x173a3a,
        on_accent: 0x04201c,
        signal: 0xf2c14e,
        success: 0x6fdc8c,
        warning: 0xf2b84e,
        danger: 0xff6b6b,
        info: 0x6cb8ff,
        scrim: 0x05080b,
    },
};

pub const VELLUM: Tokens = Tokens {
    theme: UiTheme::Vellum,
    c: Colors {
        canvas: 0xe9e6df,
        chrome: 0xf3f1ec,
        surface: 0xf8f7f3,
        raised: 0xffffff,
        sunken: 0xe3e0d8,
        hover: 0xe8e5dd,
        pressed: 0xdcd8ce,
        line: 0xd2cdc2,
        line_strong: 0xa9a294,
        text: 0x1a1d21,
        text_muted: 0x4c535b,
        text_faint: 0x6d737a,
        accent: 0x0f7f72,
        accent_wash: 0xd3ebe6,
        on_accent: 0xffffff,
        signal: 0xc2410c,
        success: 0x2f8a46,
        warning: 0xb26a00,
        danger: 0xc62f2f,
        info: 0x1f63c6,
        scrim: 0x2b2a27,
    },
};

pub const EMBER: Tokens = Tokens {
    theme: UiTheme::Ember,
    c: Colors {
        canvas: 0x0c0b0a,
        chrome: 0x131210,
        surface: 0x171513,
        raised: 0x1e1b18,
        sunken: 0x0f0e0c,
        hover: 0x24201c,
        pressed: 0x2d2822,
        line: 0x2e2924,
        line_strong: 0x4a4038,
        text: 0xf1ebe3,
        text_muted: 0xb9ad9f,
        text_faint: 0x7d7268,
        accent: 0xff9a2e,
        accent_wash: 0x3a2612,
        on_accent: 0x1c0f02,
        signal: 0xe8e2d6,
        success: 0x9ad66b,
        warning: 0xffc247,
        danger: 0xff5a4a,
        info: 0x7cc4e8,
        scrim: 0x050403,
    },
};

pub const HALCYON: Tokens = Tokens {
    theme: UiTheme::Halcyon,
    c: Colors {
        canvas: 0x080b18,
        chrome: 0x0c1022,
        surface: 0x101529,
        raised: 0x161c35,
        sunken: 0x090c1b,
        hover: 0x1a2140,
        pressed: 0x212a4f,
        line: 0x222b4d,
        line_strong: 0x36437a,
        text: 0xe7ebff,
        text_muted: 0xa3abd6,
        text_faint: 0x6870a0,
        accent: 0x7fd7ff,
        accent_wash: 0x16304a,
        on_accent: 0x04131f,
        signal: 0xff6fd1,
        success: 0x74e0a8,
        warning: 0xffcf6a,
        danger: 0xff6b8a,
        info: 0x9b8cff,
        scrim: 0x03040b,
    },
};

/// Blend `fg` over `bg` by `a` (0..=1). Useful for derived washes.
pub fn mix(bg: u32, fg: u32, a: f32) -> u32 {
    let a = a.clamp(0., 1.);
    let ch = |c: u32, s: u32| ((c >> s) & 0xff) as f32;
    let m = |s: u32| ((ch(bg, s) * (1. - a) + ch(fg, s) * a).round() as u32) << s;
    m(16) | m(8) | m(0)
}

/// `0xRRGGBB` plus alpha as `0xRRGGBBAA` for `gpui::rgba`.
pub fn alpha(c: u32, a: f32) -> u32 {
    (c << 8) | ((a.clamp(0., 1.) * 255.).round() as u32)
}

/// WCAG relative-luminance contrast ratio.
pub fn contrast(a: u32, b: u32) -> f32 {
    fn lum(c: u32) -> f32 {
        let f = |s: u32| {
            let v = ((c >> s) & 0xff) as f32 / 255.;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * f(16) + 0.7152 * f(8) + 0.0722 * f(0)
    }
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_roles_meet_contrast_on_every_surface() {
        for theme in UiTheme::ALL {
            let c = theme.tokens().c;
            for (name, bg) in [("chrome", c.chrome), ("surface", c.surface), ("raised", c.raised), ("sunken", c.sunken)] {
                assert!(contrast(c.text, bg) >= 7.0, "{} text on {name}", theme.name());
                assert!(contrast(c.text_muted, bg) >= 4.5, "{} muted on {name}: {}", theme.name(), contrast(c.text_muted, bg));
                assert!(contrast(c.text_faint, bg) >= 3.0, "{} faint on {name}: {}", theme.name(), contrast(c.text_faint, bg));
                assert!(contrast(c.accent, bg) >= 3.0, "{} accent on {name}", theme.name());
            }
            assert!(contrast(c.on_accent, c.accent) >= 4.5, "{} on_accent", theme.name());
        }
    }

    #[test]
    fn themes_parse_and_cycle() {
        for t in UiTheme::ALL {
            assert_eq!(UiTheme::parse(&t.name().to_uppercase()), Some(t));
            assert_eq!(t.tokens().theme, t);
        }
        let mut t = UiTheme::Graphite;
        for _ in 0..UiTheme::ALL.len() {
            t = t.next();
        }
        assert_eq!(t, UiTheme::Graphite);
        assert_eq!(UiTheme::parse("nope"), None);
        assert_eq!(UiTheme::ALL.iter().filter(|t| !t.is_dark()).count(), 1);
    }

    #[test]
    fn paired_schemes_exist() {
        for t in UiTheme::ALL {
            assert!(purrminal_themes::builtin_schemes().iter().any(|s| s.name == t.paired_scheme()), "{}", t.paired_scheme());
        }
    }

    #[test]
    fn cut_outline_is_clamped_and_closed() {
        assert_eq!(Cuts::NONE.outline(10., 6.).len(), 4);
        let pts = Cuts::all(100.).outline(20., 10.);
        assert!(pts.iter().all(|&(x, y)| (0. ..=20.).contains(&x) && (0. ..=10.).contains(&y)));
        let diag = Cuts::diagonal(4.).outline(40., 20.);
        assert_eq!(diag.len(), 6);
        assert_eq!(diag[0], (4., 0.));
    }

    #[test]
    fn easings_hit_endpoints_and_stay_monotonic() {
        for f in [easing::standard as fn(f32) -> f32, easing::enter, easing::exit, easing::mechanical] {
            assert!(f(0.).abs() < 1e-3);
            assert!((f(1.) - 1.).abs() < 1e-3);
            let mut last = 0.;
            for i in 0..=100 {
                let v = f(i as f32 / 100.);
                assert!(v + 1e-3 >= last);
                last = v;
            }
        }
        assert!(easing::pulse(0.5) > 0.99 && easing::pulse(0.) < 0.01);
    }

    #[test]
    fn springs_settle_and_only_playful_overshoots_visibly() {
        for s in [Spring::SNAPPY, Spring::GENTLE, Spring::PLAYFUL] {
            let settle = s.settle_time().as_secs_f32();
            assert!(settle > 0.05 && settle < 2.0, "{s:?} {settle}");
            let ease = s.easing();
            assert!(ease(0.).abs() < 1e-4);
            assert!((ease(1.) - 1.).abs() < 0.01);
        }
        let peak = |s: Spring| (0..400).map(|i| s.value(i as f32 / 200.)).fold(0f32, f32::max);
        assert!(peak(Spring::SNAPPY) < 1.03);
        assert!(peak(Spring::PLAYFUL) > 1.08);
    }

    #[test]
    fn helpers() {
        assert_eq!(mix(0x000000, 0xffffff, 0.5), 0x808080);
        assert_eq!(alpha(0x112233, 1.), 0x112233ff);
        assert!((contrast(0, 0xffffff) - 21.).abs() < 0.1);
        assert_eq!(space(S4), 8.);
        assert_eq!(space(99), 48.);
    }
}
