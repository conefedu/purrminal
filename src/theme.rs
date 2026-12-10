//! Terminal palette (resolved from a `purrminal-themes` color scheme) and UI chrome colors.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub foreground: u32,
    pub background: u32,
    pub cursor: u32,
    pub ansi: [u32; 16],
}

/// These xterm defaults are independent of the theme; OSC overrides are resolved first.
static XTERM_EXTENDED: [u32; 240] = {
    const LEVEL: [u32; 6] = [0, 95, 135, 175, 215, 255];
    let mut entries = [0; 240];
    let mut i = 0;
    while i < entries.len() {
        entries[i] = if i < 216 {
            LEVEL[i / 36] << 16 | LEVEL[i / 6 % 6] << 8 | LEVEL[i % 6]
        } else {
            (8 + 10 * (i as u32 - 216)) * 0x010101
        };
        i += 1;
    }
    entries
};

impl Palette {
    pub fn from_scheme(s: &purrminal_themes::ColorScheme) -> Self {
        let mut ansi = [0u32; 16];
        for (slot, c) in ansi.iter_mut().zip(s.colors.iter()) {
            *slot = c.to_u32();
        }
        Palette { foreground: s.foreground.to_u32(), background: s.background.to_u32(), cursor: s.cursor.to_u32(), ansi }
    }

    /// xterm 256-color palette lookup.
    pub fn indexed(&self, i: u8) -> u32 {
        if i < 16 { self.ansi[i as usize] } else { XTERM_EXTENDED[(i - 16) as usize] }
    }
}

/// UI chrome colors, resolved from the active design theme (`crate::design`).
#[allow(non_snake_case)]
pub mod ui {
    use crate::design::tk;
    pub fn BODY_BG() -> u32 { tk().c.surface }
    pub fn TAB_BAR_BG() -> u32 { tk().c.chrome }
    pub fn TAB_ACTIVE_BG() -> u32 { tk().c.hover }
    pub fn TEXT() -> u32 { tk().c.text }
    pub fn TEXT_DIM() -> u32 { tk().c.text_muted }
    pub fn ACCENT() -> u32 { tk().c.accent }
    pub fn DIVIDER() -> u32 { tk().c.line }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_from_tabby_default() {
        let p = Palette::from_scheme(&purrminal_themes::tabby_default());
        assert_eq!(p.background, 0x171717);
        assert_eq!(p.foreground, 0xcacaca);
        assert_eq!(p.indexed(1), 0xff615a);
        assert_eq!(p.indexed(16), 0x000000);
        assert_eq!(p.indexed(196), 0xff0000);
        assert_eq!(p.indexed(231), 0xffffff);
        assert_eq!(p.indexed(232), 0x080808);
        assert_eq!(p.indexed(255), 0xeeeeee);
    }

    #[test]
    fn xterm_cube_and_gray_ramp_do_not_depend_on_the_ansi_slots() {
        let mut p = Palette::from_scheme(&purrminal_themes::tabby_default());
        p.ansi = std::array::from_fn(|n| (n as u32 + 1) * 0x010203);
        for (i, &rgb) in p.ansi.iter().enumerate() {
            assert_eq!(p.indexed(i as u8), rgb);
        }
        let levels = [0, 95, 135, 175, 215, 255];
        let mut i = 16;
        for r in levels {
            for g in levels {
                for b in levels {
                    assert_eq!(p.indexed(i), (r << 16) | (g << 8) | b);
                    i += 1;
                }
            }
        }
        for (i, value) in (232..=255u8).zip((8..=238).step_by(10)) {
            assert_eq!(p.indexed(i), value * 0x010101);
        }
    }

    #[test]
    fn community_schemes_resolve() {
        assert!(purrminal_themes::builtin_schemes().len() > 100);
        for s in purrminal_themes::builtin_schemes() {
            let p = Palette::from_scheme(s);
            assert_eq!(p.background, s.background.to_u32());
        }
    }
}
