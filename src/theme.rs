//! Terminal palette (resolved from a `purrminal-themes` color scheme) and UI chrome colors.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub foreground: u32,
    pub background: u32,
    pub cursor: u32,
    pub ansi: [u32; 16],
}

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
        match i {
            0..=15 => self.ansi[i as usize],
            16..=231 => {
                let i = i - 16;
                let level = |v: u8| if v == 0 { 0u32 } else { 55 + 40 * v as u32 };
                (level(i / 36) << 16) | (level((i / 6) % 6) << 8) | level(i % 6)
            }
            _ => {
                let v = 8 + 10 * (i as u32 - 232);
                (v << 16) | (v << 8) | v
            }
        }
    }
}

/// UI chrome colors, after Tabby's dark theme (`theme.vars.scss`).
pub mod ui {
    pub const BODY_BG: u32 = 0x131d27;
    pub const TAB_BAR_BG: u32 = 0x0f1720;
    pub const TAB_ACTIVE_BG: u32 = 0x1d272d;
    pub const TAB_HOVER_BG: u32 = 0x18232c;
    pub const TEXT: u32 = 0xcccccc;
    pub const TEXT_DIM: u32 = 0x7f8b96;
    pub const ACCENT: u32 = 0x4fadff;
    pub const DIVIDER: u32 = 0x26333d;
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
    fn community_schemes_resolve() {
        assert!(purrminal_themes::builtin_schemes().len() > 100);
        for s in purrminal_themes::builtin_schemes() {
            let p = Palette::from_scheme(s);
            assert_eq!(p.background, s.background.to_u32());
        }
    }
}
