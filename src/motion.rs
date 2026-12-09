//! Motion system: easing curves, a damped spring and time-based tweens.
//!
//! Every animated surface in the workspace asks [`Motion`] for its progress, so the
//! single reduced-motion switch (`appearance.reduced_motion`) collapses all of them
//! to an instant state change. Pure math, unit-tested without GPUI.

use std::time::{Duration, Instant};

/// Cubic ease-out: fast start, gentle landing. Used for most enter transitions.
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Quintic ease-out, a sharper "snap" for small chrome such as toasts.
pub fn ease_out_quint(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(5)
}

/// Cubic ease-in, for exits that accelerate away.
pub fn ease_in_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t
}

/// Ease-out with a small overshoot (`back`), for pops such as a pinned badge.
pub fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let c1 = 1.70158;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

/// Linear interpolation.
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// The process fallback is sampled once on GUI startup. It never stores a
/// window's (possibly unsaved) config. CLI operations do not probe the desktop.
static SYSTEM_REDUCED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

fn process_fallback(value: Option<&str>, desktop: impl FnOnce() -> bool) -> bool {
    match value.map(str::trim) {
        Some(v) if ["1", "true", "yes", "on"].iter().any(|s| v.eq_ignore_ascii_case(s)) => true,
        Some(v) if ["0", "false", "no", "off"].iter().any(|s| v.eq_ignore_ascii_case(s)) => false,
        _ => desktop(),
    }
}

pub fn init_system_preference() {
    SYSTEM_REDUCED.get_or_init(|| process_fallback(
        std::env::var("PURRMINAL_REDUCE_MOTION").ok().as_deref(), desktop_prefers_reduced,
    ));
}

#[cfg(not(target_os = "linux"))]
fn desktop_prefers_reduced() -> bool { false }

#[cfg(target_os = "linux")]
fn desktop_prefers_reduced() -> bool {
    use std::io::Read;
    use std::process::{Command, Stdio};
    // Only desktops explicitly identifying as GNOME use this schema as their
    // motion setting. Do not start a login shell, inherit vault credentials,
    // or let a hung preferences service stall startup.
    if !std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default()
        .split(':').any(|name| name.eq_ignore_ascii_case("GNOME")) { return false; }
    let mut command = Command::new("/usr/bin/gsettings");
    command.env_clear().args(["get", "org.gnome.desktop.interface", "enable-animations"])
        .stdin(Stdio::null()).stderr(Stdio::null()).stdout(Stdio::piped());
    for key in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_DIRS", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
        if let Some(value) = std::env::var_os(key) { command.env(key, value); }
    }
    let Ok(mut child) = command.spawn() else { return false };
    let deadline = Instant::now() + Duration::from_millis(100);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut value = String::new();
                return status.success() && child.stdout.take().is_some_and(|out|
                    out.take(32).read_to_string(&mut value).is_ok() && value.trim() == "false");
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(2)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

pub fn reduced(config: &purrminal_config::Config) -> bool {
    Motion::for_config(config).reduced
}

/// A damped harmonic spring integrated with semi-implicit Euler at a fixed
/// 240 Hz sub-step, so results do not depend on the frame rate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub position: f32,
    pub velocity: f32,
    pub target: f32,
    /// Angular stiffness (k / m).
    pub stiffness: f32,
    /// Damping (c / m).
    pub damping: f32,
}

impl Spring {
    /// Slightly under-damped: a crisp settle with ~2% overshoot.
    pub fn snappy(position: f32) -> Self {
        Self { position, velocity: 0.0, target: position, stiffness: 420.0, damping: 34.0 }
    }

    /// Critically damped: no overshoot, for layout positions (tab slides, dividers).
    pub fn critical(position: f32) -> Self {
        let stiffness: f32 = 300.0;
        Self { position, velocity: 0.0, target: position, stiffness, damping: 2.0 * stiffness.sqrt() }
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    /// Jump to the target (reduced motion, or a layout reset).
    pub fn snap(&mut self) {
        self.position = self.target;
        self.velocity = 0.0;
    }

    pub fn step(&mut self, dt: Duration) {
        const SUB: f32 = 1.0 / 240.0;
        let mut remaining = dt.as_secs_f32().min(0.25);
        while remaining > 0.0 {
            let h = remaining.min(SUB);
            let accel = -self.stiffness * (self.position - self.target) - self.damping * self.velocity;
            self.velocity += accel * h;
            self.position += self.velocity * h;
            remaining -= h;
        }
        if self.is_settled() {
            self.snap();
        }
    }

    pub fn is_settled(&self) -> bool {
        (self.position - self.target).abs() < 0.01 && self.velocity.abs() < 0.05
    }
}

/// The user's motion preference plus the shared duration scale.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Motion {
    pub reduced: bool,
}

/// Standard durations (milliseconds). Short, so motion never blocks typing.
pub mod durations {
    pub const FAST: u64 = 90;
    pub const BASE: u64 = 160;
    pub const SLOW: u64 = 240;
    pub const TOAST_HOLD: u64 = 1400;
}

impl Motion {
    pub fn new(reduced: bool) -> Self {
        Self { reduced }
    }

    /// A window can always request less motion; turning its own switch off
    /// restores the process default instead of changing any sibling window.
    pub fn for_config(config: &purrminal_config::Config) -> Self {
        Self::for_window(config.appearance.reduced_motion, SYSTEM_REDUCED.get().copied().unwrap_or(false))
    }

    fn for_window(setting: bool, fallback: bool) -> Self {
        Self::new(setting || fallback)
    }

    pub fn blink_cursor(self, configured: bool, focused: bool, active: bool) -> bool {
        !self.reduced && configured && focused && active
    }

    /// Effective duration; zero under reduced motion.
    pub fn duration(&self, ms: u64) -> Duration {
        if self.reduced { Duration::ZERO } else { Duration::from_millis(ms) }
    }

    /// Linear progress 0..=1 of a transition that started at `since`.
    pub fn progress(&self, since: Instant, ms: u64, now: Instant) -> f32 {
        let total = self.duration(ms);
        if total.is_zero() {
            return 1.0;
        }
        (now.saturating_duration_since(since).as_secs_f32() / total.as_secs_f32()).clamp(0.0, 1.0)
    }

    /// Whether a transition that started at `since` still needs frames.
    pub fn running(&self, since: Instant, ms: u64, now: Instant) -> bool {
        self.progress(since, ms, now) < 1.0
    }
}

/// An enter/exit transition for an overlay (palette, context menu, toast).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Presence {
    Entering(Instant),
    Shown,
    Exiting(Instant),
}

impl Presence {
    pub fn enter(now: Instant) -> Self {
        Presence::Entering(now)
    }

    /// Visibility 0..=1 after easing, and whether another frame is needed.
    pub fn sample(&mut self, motion: Motion, ms: u64, now: Instant) -> (f32, bool) {
        match *self {
            Presence::Shown => (1.0, false),
            Presence::Entering(since) => {
                let p = motion.progress(since, ms, now);
                if p >= 1.0 {
                    *self = Presence::Shown;
                    (1.0, false)
                } else {
                    (ease_out_cubic(p), true)
                }
            }
            Presence::Exiting(since) => {
                let p = motion.progress(since, ms, now);
                (1.0 - ease_in_cubic(p), p < 1.0)
            }
        }
    }

    pub fn exit(&mut self, now: Instant) {
        if !matches!(self, Presence::Exiting(_)) {
            *self = Presence::Exiting(now);
        }
    }

    /// True once an exit has fully played.
    pub fn finished(&self, motion: Motion, ms: u64, now: Instant) -> bool {
        matches!(*self, Presence::Exiting(since) if !motion.running(since, ms, now))
    }

    pub fn is_exiting(&self) -> bool {
        matches!(self, Presence::Exiting(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easings_hit_endpoints_and_are_monotonic_where_expected() {
        for f in [ease_out_cubic, ease_out_quint, ease_in_cubic] {
            assert_eq!(f(0.0), 0.0);
            assert!((f(1.0) - 1.0).abs() < 1e-6);
            let mut last = 0.0;
            for i in 1..=20 {
                let v = f(i as f32 / 20.0);
                assert!(v >= last);
                last = v;
            }
        }
        // `back` overshoots past 1 before landing.
        assert!((0..100).map(|i| ease_out_back(i as f32 / 100.0)).any(|v| v > 1.0));
        assert!((ease_out_back(1.0) - 1.0).abs() < 1e-5);
        assert_eq!(ease_out_cubic(-3.0), 0.0);
        assert_eq!(ease_out_cubic(7.0), 1.0);
    }

    #[test]
    fn critical_spring_settles_without_overshoot() {
        let mut s = Spring::critical(0.0);
        s.set_target(100.0);
        let mut max: f32 = 0.0;
        for _ in 0..120 {
            s.step(Duration::from_millis(16));
            max = max.max(s.position);
        }
        assert!(max <= 100.0 + 0.01, "overshoot {max}");
        assert!(s.is_settled());
        assert_eq!(s.position, 100.0);
    }

    #[test]
    fn snappy_spring_overshoots_slightly_then_settles() {
        let mut s = Spring::snappy(0.0);
        s.set_target(1.0);
        let mut max: f32 = 0.0;
        for _ in 0..120 {
            s.step(Duration::from_millis(16));
            max = max.max(s.position);
        }
        assert!(max > 1.0 && max < 1.1, "max {max}");
        assert!(s.is_settled());
    }

    #[test]
    fn spring_is_frame_rate_independent() {
        let mut a = Spring::snappy(0.0);
        let mut b = Spring::snappy(0.0);
        a.set_target(10.0);
        b.set_target(10.0);
        for _ in 0..6 { a.step(Duration::from_millis(16)); }
        for _ in 0..12 { b.step(Duration::from_millis(8)); }
        assert!((a.position - b.position).abs() < 0.05);
    }

    #[test]
    fn launch_fallback_and_window_settings_do_not_override_each_other() {
        for flag in ["1", " TRUE ", "Yes", "on"] {
            assert!(process_fallback(Some(flag), || panic!("explicit override already decided")));
        }
        for flag in ["0", " false ", "NO", "Off"] {
            assert!(!process_fallback(Some(flag), || panic!("explicit override already decided")));
        }
        assert!(process_fallback(Some("invalid"), || true));
        assert!(!process_fallback(None, || false));
        let a = Motion::for_window(true, false);
        let b = Motion::for_window(false, false);
        assert!(a.reduced && !b.reduced && Motion::for_window(false, true).reduced);
        // Focus/activation and user's blink preference still apply in full motion.
        for enabled in [true, false] { for focus in [true, false] { for active in [true, false] {
            assert!(!a.blink_cursor(enabled, focus, active));
            assert_eq!(b.blink_cursor(enabled, focus, active), enabled && focus && active);
        } } }
    }

    #[test]
    fn reduced_motion_is_instant() {
        let now = Instant::now();
        let m = Motion::new(true);
        assert_eq!(m.duration(240), Duration::ZERO);
        assert_eq!(m.progress(now, 240, now), 1.0);
        let mut p = Presence::enter(now);
        assert_eq!(p.sample(m, 240, now), (1.0, false));
        p.exit(now);
        assert!(p.finished(m, 240, now));
    }

    #[test]
    fn presence_enters_then_exits() {
        let t0 = Instant::now();
        let m = Motion::new(false);
        let mut p = Presence::enter(t0);
        let (v, more) = p.sample(m, 100, t0 + Duration::from_millis(50));
        assert!(v > 0.5 && v < 1.0 && more);
        assert_eq!(p.sample(m, 100, t0 + Duration::from_millis(150)), (1.0, false));
        assert_eq!(p, Presence::Shown);
        let t1 = t0 + Duration::from_millis(200);
        p.exit(t1);
        p.exit(t1 + Duration::from_millis(30)); // a second exit does not restart it
        assert!(!p.finished(m, 100, t1 + Duration::from_millis(50)));
        assert!(p.finished(m, 100, t1 + Duration::from_millis(100)));
    }
}
