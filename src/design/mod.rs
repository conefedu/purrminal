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
pub mod tokens;

use std::sync::atomic::{AtomicU8, Ordering};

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
    if let Some(t) = std::env::var(THEME_ENV).ok().as_deref().and_then(UiTheme::parse) {
        set_theme(t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
