//! Cursor blink phase and glide interpolation. Pure functions so the timing is
//! tested without a window; `TerminalView` samples them each frame.

use crate::motion::{ease_in_cubic, ease_out_cubic};

/// Full blink cycle (on + off), matching common terminal defaults.
pub const PERIOD_MS: u64 = 1060;
const HALF_MS: u64 = PERIOD_MS / 2;
/// Fade length at each edge of a smooth blink.
pub const FADE_MS: u64 = 150;
/// Typing keeps the cursor solid for this long before it starts blinking.
pub const REST_MS: u64 = 500;
/// Glide duration between cells.
pub const GLIDE_MS: u64 = 80;

/// Cursor opacity `elapsed_ms` after the last input.
pub fn blink_alpha(elapsed_ms: u64, smooth: bool) -> f32 {
    if elapsed_ms < REST_MS {
        return 1.0;
    }
    let t = (elapsed_ms - REST_MS) % PERIOD_MS;
    if !smooth {
        return if t < HALF_MS { 1.0 } else { 0.0 };
    }
    let fade_out_start = HALF_MS - FADE_MS;
    let fade_in_start = PERIOD_MS - FADE_MS;
    if t < fade_out_start {
        1.0
    } else if t < HALF_MS {
        1.0 - ease_in_cubic((t - fade_out_start) as f32 / FADE_MS as f32)
    } else if t < fade_in_start {
        0.0
    } else {
        ease_out_cubic((t - fade_in_start) as f32 / FADE_MS as f32)
    }
}

/// Milliseconds until the blink next changes. 0 means "animating: next frame".
pub fn next_change_ms(elapsed_ms: u64, smooth: bool) -> u64 {
    if elapsed_ms < REST_MS {
        return REST_MS - elapsed_ms + if smooth { HALF_MS - FADE_MS } else { HALF_MS };
    }
    let t = (elapsed_ms - REST_MS) % PERIOD_MS;
    if !smooth {
        return if t < HALF_MS { HALF_MS - t } else { PERIOD_MS - t };
    }
    let fade_out_start = HALF_MS - FADE_MS;
    let fade_in_start = PERIOD_MS - FADE_MS;
    if t < fade_out_start {
        fade_out_start - t
    } else if t < HALF_MS {
        0
    } else if t < fade_in_start {
        fade_in_start - t
    } else {
        0
    }
}

/// Interpolated cursor cell position for a glide from `from` to `to`.
pub fn glide(from: (f32, f32), to: (f32, f32), elapsed_ms: u64) -> ((f32, f32), bool) {
    if elapsed_ms >= GLIDE_MS {
        return (to, false);
    }
    let p = ease_out_cubic(elapsed_ms as f32 / GLIDE_MS as f32);
    ((from.0 + (to.0 - from.0) * p, from.1 + (to.1 - from.1) * p), true)
}

/// Long jumps (clear screen, alt-screen switch) snap instead of sweeping across the pane.
pub fn should_glide(from: (f32, f32), to: (f32, f32)) -> bool {
    (from.1 - to.1).abs() <= 2.0 && (from.0 - to.0).abs() <= 24.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solid_while_typing_then_blinks() {
        for smooth in [false, true] {
            assert_eq!(blink_alpha(0, smooth), 1.0);
            assert_eq!(blink_alpha(REST_MS - 1, smooth), 1.0);
            assert_eq!(blink_alpha(REST_MS + 10, smooth), 1.0);
            assert_eq!(blink_alpha(REST_MS + HALF_MS + 10, smooth), 0.0);
            assert_eq!(blink_alpha(REST_MS + PERIOD_MS + 10, smooth), 1.0);
        }
    }

    #[test]
    fn smooth_blink_fades_monotonically() {
        let start = REST_MS + HALF_MS - FADE_MS;
        let mut last = 1.0;
        for t in (start..start + FADE_MS).step_by(10) {
            let a = blink_alpha(t, true);
            assert!(a <= last + 1e-6 && (0.0..=1.0).contains(&a));
            last = a;
        }
        let start = REST_MS + PERIOD_MS - FADE_MS;
        let mut last = 0.0;
        for t in (start..start + FADE_MS).step_by(10) {
            let a = blink_alpha(t, true);
            assert!(a >= last - 1e-6);
            last = a;
        }
        // Hard blink has no intermediate values.
        assert!((0..3000).all(|t| matches!(blink_alpha(t, false), a if a == 0.0 || a == 1.0)));
    }

    #[test]
    fn next_change_points_at_the_next_edge() {
        assert_eq!(next_change_ms(0, false), REST_MS + HALF_MS);
        assert_eq!(next_change_ms(REST_MS, false), HALF_MS);
        assert_eq!(next_change_ms(REST_MS + HALF_MS, false), HALF_MS);
        assert_eq!(next_change_ms(REST_MS, true), HALF_MS - FADE_MS);
        assert_eq!(next_change_ms(REST_MS + HALF_MS - 10, true), 0);
        assert_eq!(next_change_ms(REST_MS + HALF_MS + 10, true), HALF_MS - FADE_MS - 10);
        // Sleeping exactly `next_change_ms` always lands on a change or a fade.
        for t in (0..5000).step_by(37) {
            let wait = next_change_ms(t, true);
            if wait > 0 {
                let before = blink_alpha(t, true);
                assert_eq!(blink_alpha(t + wait - 1, true), before, "t={t}");
            }
        }
    }

    #[test]
    fn glide_interpolates_and_snaps_long_jumps() {
        let (p, more) = glide((0.0, 0.0), (10.0, 0.0), GLIDE_MS / 2);
        assert!(p.0 > 5.0 && p.0 < 10.0 && more);
        assert_eq!(glide((0.0, 0.0), (10.0, 0.0), GLIDE_MS), ((10.0, 0.0), false));
        assert!(should_glide((3.0, 4.0), (4.0, 4.0)));
        assert!(should_glide((79.0, 4.0), (0.0, 5.0)) == false);
        assert!(!should_glide((0.0, 0.0), (0.0, 20.0)));
    }
}
