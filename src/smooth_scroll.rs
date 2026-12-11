//! Smooth, inertial history scrolling.
//!
//! The terminal grid only scrolls in whole lines. Smoothness is visual: when
//! `n` lines are applied, the grid is drawn `n` lines back toward where it was
//! and the offset eases to zero, so content glides instead of jumping. Fast
//! gestures (a flick on a touchpad or quick wheel notches) keep coasting with
//! friction after input stops. Reduced motion turns all of this off.

use std::time::{Duration, Instant};

/// Visual offset decay (time constant). ~5τ ≈ the time to settle.
const TAU: f32 = 0.032;
/// Coast friction (time constant): coast distance ≈ v·FRICTION.
const FRICTION: f32 = 0.20;
/// Lines/second a gesture must reach before it coasts.
const FLING_MIN: f32 = 45.0;
/// Coasting stops below this speed (lines/second).
const STOP: f32 = 4.0;
/// Input this close together belongs to one gesture.
const GESTURE_GAP: Duration = Duration::from_millis(120);
/// Quiet time after the last input before a fling coasts on its own.
const COAST_AFTER: Duration = Duration::from_millis(60);
/// A visual offset larger than this snaps instead of gliding through it.
pub const MAX_SHIFT: f32 = 24.0;
/// Fraction of measured gesture speed handed to the coast.
const COAST_GAIN: f32 = 0.6;
/// Fastest coast (lines/second), so a wild flick can't fly through history.
const MAX_SPEED: f32 = 400.0;

#[derive(Clone, Debug, Default)]
pub struct SmoothScroll {
    /// Visual offset in lines; positive draws the grid lower.
    shift: f32,
    /// Measured gesture speed, lines/second; positive scrolls into history.
    velocity: f32,
    last_input: Option<Instant>,
    last_tick: Option<Instant>,
    coasting: bool,
    coast_acc: f32,
    /// A touchpad reported the end of the gesture.
    released: bool,
}

impl SmoothScroll {
    /// The user scrolled `raw` lines (signed, fractional); `applied` whole
    /// lines actually moved the viewport. `ended` marks a touchpad lift.
    pub fn input(&mut self, raw: f32, applied: i32, ended: bool, now: Instant, enabled: bool) {
        if !enabled {
            *self = Self::default();
            return;
        }
        // No scroll frames run at rest. Start the new glide's clock at this
        // input, but keep the elapsed frame interval of a glide already moving.
        if self.last_tick.is_none() || !self.animating() {
            self.last_tick = Some(now);
        }
        self.coasting = false;
        self.coast_acc = 0.0;
        self.applied(applied);
        let continuing = self.last_input.is_some_and(|t| now.saturating_duration_since(t) < GESTURE_GAP);
        if continuing && raw != 0.0 {
            let dt = now.saturating_duration_since(self.last_input.unwrap()).as_secs_f32().max(0.004);
            let inst = (raw / dt).clamp(-MAX_SPEED * 2.0, MAX_SPEED * 2.0);
            // Direction reversal starts a fresh estimate.
            self.velocity = if inst.signum() == self.velocity.signum() { 0.5 * self.velocity + 0.5 * inst } else { inst * 0.5 };
        } else if raw != 0.0 {
            self.velocity = 0.0;
        }
        if raw != 0.0 || ended {
            self.last_input = Some(now);
        }
        self.released = ended;
    }

    /// `n` whole lines were scrolled (by input or a coast hop). Positive `n`
    /// moves into history, so content would jump down: draw it `n` lines up.
    pub fn applied(&mut self, n: i32) {
        self.shift -= n as f32;
        if self.shift.abs() > MAX_SHIFT {
            self.shift = 0.0;
        }
    }

    /// Advance one frame. Returns whole lines the coast wants scrolled now;
    /// report what really moved through [`Self::coast_result`].
    pub fn tick(&mut self, now: Instant) -> i32 {
        let dt = self
            .last_tick
            .map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32())
            .min(0.05);
        self.last_tick = Some(now);
        if self.shift != 0.0 {
            self.shift *= (-dt / TAU).exp();
            if self.shift.abs() < 0.02 {
                self.shift = 0.0;
            }
        }
        if !self.coasting {
            let quiet = self.last_input.is_some_and(|t| self.released || now.saturating_duration_since(t) >= COAST_AFTER);
            if quiet && self.velocity.abs() >= FLING_MIN {
                self.coasting = true;
                self.velocity = (self.velocity * COAST_GAIN).clamp(-MAX_SPEED, MAX_SPEED);
            } else if self.last_input.is_some_and(|t| now.saturating_duration_since(t) >= GESTURE_GAP) {
                self.velocity = 0.0;
            }
        }
        if !self.coasting {
            return 0;
        }
        self.velocity *= (-dt / FRICTION).exp();
        if self.velocity.abs() < STOP {
            self.stop_coast();
            return 0;
        }
        self.coast_acc += self.velocity * dt;
        let hops = self.coast_acc.trunc();
        self.coast_acc -= hops;
        hops as i32
    }

    /// The coast asked for `wanted` lines and `moved` happened; hitting the
    /// top or bottom of history ends the coast.
    pub fn coast_result(&mut self, wanted: i32, moved: i32) {
        self.applied(moved);
        if moved != wanted {
            self.stop_coast();
        }
    }

    pub fn stop_coast(&mut self) {
        self.coasting = false;
        self.coast_acc = 0.0;
        self.velocity = 0.0;
        self.last_input = None;
        self.released = false;
    }

    /// Cancel everything (keyboard input, resize, new output at the bottom).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Something still needs frames.
    pub fn animating(&self) -> bool {
        self.shift != 0.0 || self.coasting || (self.last_input.is_some() && self.velocity.abs() >= FLING_MIN)
    }

    pub fn coasting(&self) -> bool {
        self.coasting
    }

    /// Visual offset in lines (positive draws the grid lower).
    pub fn shift(&self) -> f32 {
        self.shift
    }

    /// Extra grid rows to paint above and below the viewport so the glide
    /// never shows an empty band.
    pub fn spill(&self) -> (usize, usize) {
        let n = self.shift.abs().ceil() as usize;
        if self.shift > 0.0 { (n, 0) } else if self.shift < 0.0 { (0, n) } else { (0, 0) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(t: Instant, n: u64) -> Instant {
        t + Duration::from_millis(n)
    }

    #[test]
    fn applied_lines_glide_back_to_rest() {
        let t = Instant::now();
        let mut s = SmoothScroll::default();
        s.input(3.0, 3, false, t, true);
        assert_eq!(s.shift(), -3.0);
        assert_eq!(s.spill(), (0, 3));
        let mut now = t;
        for _ in 0..30 {
            now = ms(now, 16);
            assert_eq!(s.tick(now), 0, "a single notch does not coast");
        }
        assert_eq!(s.shift(), 0.0);
        assert!(!s.animating());
    }

    #[test]
    fn first_glide_after_idle_matches_a_fresh_pane_in_both_directions() {
        let t = Instant::now();
        for n in [-3, 3] {
            let mut rested = SmoothScroll::default();
            rested.input(2.0, 2, false, t, true);
            let mut frame_ms = 0;
            // TerminalView requests scroll frames only while the model animates.
            while rested.animating() {
                frame_ms += 16;
                assert!(frame_ms < 1000);
                assert_eq!(rested.tick(ms(t, frame_ms)), 0);
            }
            assert_eq!(rested.shift(), 0.0);
            let restart = ms(t, frame_ms + 1100);
            let mut fresh = SmoothScroll::default();
            fresh.input(n as f32, n, false, restart, true);
            rested.input(n as f32, n, false, restart, true);
            // The inactivity before the new notch must not age its first frame.
            for elapsed in [0, 8, 16, 48, 96, 160, 210] {
                let now = ms(restart, elapsed);
                assert_eq!(rested.tick(now), fresh.tick(now));
                assert_eq!((rested.shift(), rested.spill(), rested.animating()),
                           (fresh.shift(), fresh.spill(), fresh.animating()));
            }
        }
    }

    #[test]
    fn input_during_a_glide_keeps_the_pending_frame_interval() {
        let t = Instant::now();
        let mut moving = SmoothScroll::default();
        moving.input(1.0, 1, false, t, true);
        assert_eq!(moving.tick(ms(t, 8)), 0);
        let before = moving.shift();
        moving.input(1.0, 1, false, ms(t, 12), true);
        assert_eq!(moving.tick(ms(t, 24)), 0);
        let expected = (before - 1.0) * (-0.016 / TAU).exp();
        assert!((moving.shift() - expected).abs() < 0.00001);
    }

    #[test]
    fn scrolling_toward_the_prompt_draws_content_lower_first() {
        let t = Instant::now();
        let mut s = SmoothScroll::default();
        s.input(-2.0, -2, false, t, true);
        assert_eq!(s.shift(), 2.0);
        assert_eq!(s.spill(), (2, 0));
    }

    #[test]
    fn reduced_motion_is_instant() {
        let t = Instant::now();
        let mut s = SmoothScroll::default();
        s.input(3.0, 3, false, t, false);
        assert_eq!(s.shift(), 0.0);
        assert!(!s.animating());
    }

    #[test]
    fn a_fast_flick_coasts_and_then_stops() {
        let t = Instant::now();
        let mut s = SmoothScroll::default();
        for i in 0..5 {
            s.input(3.0, 3, false, ms(t, i * 30), true);
        }
        let mut now = ms(t, 120);
        let mut coasted = 0;
        let mut frames = 0;
        while s.animating() && frames < 400 {
            now = ms(now, 16);
            let want = s.tick(now);
            coasted += want;
            s.coast_result(want, want);
            frames += 1;
        }
        assert!(coasted > 3, "flick should carry on, got {coasted}");
        assert!(coasted < 80, "coast must be bounded, got {coasted}");
        assert!(frames < 400, "coast must end");
        assert!(!s.coasting());
    }

    #[test]
    fn hitting_the_end_of_history_stops_the_coast() {
        let t = Instant::now();
        let mut s = SmoothScroll::default();
        for i in 0..5 {
            s.input(3.0, 3, false, ms(t, i * 20), true);
        }
        let mut now = ms(t, 100);
        loop {
            now = ms(now, 16);
            let want = s.tick(now);
            if want != 0 {
                s.coast_result(want, 0);
                break;
            }
            assert!(now < ms(t, 2000));
        }
        assert!(!s.coasting());
    }

    #[test]
    fn touchpad_release_coasts_without_waiting() {
        let t = Instant::now();
        let mut s = SmoothScroll::default();
        for i in 0..4 {
            s.input(-2.0, -2, false, ms(t, i * 16), true);
        }
        s.input(0.0, 0, true, ms(t, 64), true);
        s.tick(ms(t, 70));
        assert!(s.coasting());
    }

    #[test]
    fn huge_jumps_snap_instead_of_gliding() {
        let t = Instant::now();
        let mut s = SmoothScroll::default();
        s.input(100.0, 100, false, t, true);
        assert_eq!(s.shift(), 0.0);
    }

    #[test]
    fn new_input_cancels_a_coast() {
        let t = Instant::now();
        let mut s = SmoothScroll::default();
        for i in 0..5 {
            s.input(3.0, 3, false, ms(t, i * 20), true);
        }
        s.tick(ms(t, 200));
        assert!(s.coasting());
        s.input(-3.0, -3, false, ms(t, 500), true);
        assert!(!s.coasting());
    }
}
