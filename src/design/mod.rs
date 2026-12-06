//! Purrminal design system: tokens, components, the welcome mark and the
#![allow(dead_code)]
//! component gallery. Read `docs/design/DESIGN_SYSTEM.md` before adding UI.
//!
//! Other modules should only use:
//! - [`tk()`] for the active theme's tokens (colors) and the constants in [`tokens`],
//! - the builders in [`components`],
//! - [`set_theme`] / [`theme`] to switch the interface theme at runtime.

pub mod components;
pub mod gallery;
pub mod mark;
pub mod preview;
pub mod tokens;

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

pub use tokens::{Tokens, UiTheme};

/// Environment variable that picks the startup interface theme (`graphite`, `vellum`, `ember`, `halcyon`).
pub const THEME_ENV: &str = "PURRMINAL_UI_THEME";

static THEME: AtomicU8 = AtomicU8::new(0);

/// The active interface theme.
pub fn theme() -> UiTheme {
    UiTheme::ALL[THEME.load(Ordering::Relaxed) as usize % UiTheme::ALL.len()]
}

/// Switch the interface theme. Callers must refresh windows (`cx.refresh_windows()`).
pub fn set_theme(theme: UiTheme) {
    let i = UiTheme::ALL.iter().position(|t| *t == theme).unwrap_or(0);
    THEME.store(i as u8, Ordering::Relaxed);
}

/// Tokens for the active theme.
pub fn tk() -> &'static Tokens {
    theme().tokens()
}

/// Apply `PURRMINAL_UI_THEME` if set and valid.
pub fn init_from_env() {
    if let Some(t) = env_theme() {
        set_theme(t);
    }
}

fn env_theme() -> Option<UiTheme> {
    std::env::var(THEME_ENV).ok().as_deref().and_then(UiTheme::parse)
}

/// `1`/`true` reduces motion, `0`/`false` forces full motion.
pub const REDUCE_MOTION_ENV: &str = "PURRMINAL_REDUCE_MOTION";

static REDUCE_MOTION: AtomicBool = AtomicBool::new(false);

/// False when the user asked for reduced motion. Builders render the final
/// (or a calm, static) frame instead of animating.
pub fn motion_enabled() -> bool {
    !REDUCE_MOTION.load(Ordering::Relaxed)
}

pub fn set_reduce_motion(reduce: bool) {
    REDUCE_MOTION.store(reduce, Ordering::Relaxed);
}

fn parse_flag(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// The desktop's reduced-motion preference. Linux: GNOME/GTK
/// `enable-animations = false`; other platforms are not queried yet.
fn desktop_reduces_motion() -> bool {
    static CACHE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| {
        if !cfg!(target_os = "linux") {
            return false;
        }
        std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "enable-animations"])
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .is_some_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "false")
    })
}

/// Resolve reduced motion. The Settings switch (`appearance.reduced_motion`)
/// always wins when on; otherwise `PURRMINAL_REDUCE_MOTION`, then the desktop.
pub fn resolve_reduce_motion(config: bool, env: Option<&str>, desktop: impl FnOnce() -> bool) -> bool {
    config || env.and_then(parse_flag).unwrap_or_else(desktop)
}

/// Apply the interface theme and motion preference from settings. At startup
/// `PURRMINAL_UI_THEME` wins over the saved theme; later edits always apply.
pub fn apply_appearance(a: &purrminal_config::Appearance, startup: bool) {
    let saved = a.ui_theme.as_deref().and_then(UiTheme::parse);
    let theme = if startup { env_theme().or(saved) } else { saved };
    set_theme(theme.unwrap_or(UiTheme::Graphite));
    apply_motion(a);
}

/// The saved interface theme, or the default for a missing/unknown name.
pub fn saved_theme(a: &purrminal_config::Appearance) -> UiTheme {
    a.ui_theme.as_deref().and_then(UiTheme::parse).unwrap_or(UiTheme::Graphite)
}

/// The central reduced-motion switch: Settings, then env, then desktop.
pub fn apply_motion(a: &purrminal_config::Appearance) {
    let env = std::env::var(REDUCE_MOTION_ENV).ok();
    set_reduce_motion(resolve_reduce_motion(a.reduced_motion, env.as_deref(), desktop_reduces_motion));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduced_motion_precedence_is_setting_env_desktop() {
        assert!(resolve_reduce_motion(true, Some("0"), || false));
        assert!(resolve_reduce_motion(false, Some("yes"), || false));
        assert!(!resolve_reduce_motion(false, Some("off"), || true));
        assert!(resolve_reduce_motion(false, Some("maybe"), || true));
        assert!(!resolve_reduce_motion(false, None, || false));
    }

    #[test]
    fn theme_switch_round_trips() {
        let before = theme();
        for t in UiTheme::ALL {
            set_theme(t);
            assert_eq!(theme(), t);
            assert_eq!(tk().theme, t);
        }
        set_theme(before);
    }
}
