//! Terminal color schemes for purrminal.
//!
//! Ports Tabby's two default schemes (`tabby-terminal/src/colorSchemes.ts`)
//! and the 191 community schemes shipped in `tabby-community-color-schemes`
//! (Xresources format, originally from iTerm2-Color-Schemes). Both are MIT
//! licensed; see this crate's README for attribution.

use std::collections::HashMap;
use std::fmt;
use std::sync::OnceLock;

include!(concat!(env!("OUT_DIR"), "/embedded_schemes.rs"));

/// An sRGB color with 8-bit channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Parses `#rgb`, `#rrggbb`, or `rgb:rr/gg/bb` (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        if let Some(hex) = s.strip_prefix('#') {
            let v = |x: &str| u8::from_str_radix(x, 16).ok();
            return match hex.len() {
                3 => {
                    let d = |i: usize| v(&hex[i..i + 1]).map(|x| x * 17);
                    Some(Self::new(d(0)?, d(1)?, d(2)?))
                }
                6 => Some(Self::new(v(&hex[0..2])?, v(&hex[2..4])?, v(&hex[4..6])?)),
                _ => None,
            };
        }
        if let Some(rest) = s.strip_prefix("rgb:") {
            let parts: Vec<_> = rest.split('/').collect();
            if parts.len() == 3 {
                let p = |x: &str| {
                    if x.is_empty() || x.len() > 4 {
                        return None;
                    }
                    let n = u32::from_str_radix(x, 16).ok()?;
                    let max = (1u32 << (4 * x.len() as u32)) - 1;
                    Some(((n * 255 + max / 2) / max) as u8)
                };
                return Some(Self::new(p(parts[0])?, p(parts[1])?, p(parts[2])?));
            }
        }
        None
    }

    /// Packed `0xRRGGBB`, handy for GPUI's `rgb()` helper.
    pub const fn to_u32(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }

    /// Relative luminance (WCAG), 0.0..=1.0.
    pub fn luminance(self) -> f32 {
        fn ch(c: u8) -> f32 {
            let c = c as f32 / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * ch(self.r) + 0.7152 * ch(self.g) + 0.0722 * ch(self.b)
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

/// Mirrors Tabby's `TerminalColorScheme`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColorScheme {
    pub name: String,
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    /// ANSI palette; always 16 entries after normalisation.
    pub colors: [Rgb; 16],
}

impl ColorScheme {
    pub fn is_dark(&self) -> bool {
        self.background.luminance() < 0.5
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    MissingKey(&'static str),
    BadColor { key: String, value: String },
    TooFewColors(usize),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingKey(k) => write!(f, "missing key `{k}`"),
            Self::BadColor { key, value } => write!(f, "bad color for `{key}`: {value:?}"),
            Self::TooFewColors(n) => write!(f, "expected 16 ANSI colors, found {n}"),
        }
    }
}
impl std::error::Error for ParseError {}

/// Parses an Xresources scheme the same way Tabby does: `#define NAME value`
/// variables, `*.key: value` entries, `colorN` read until the first gap.
pub fn parse_xresources(name: &str, text: &str) -> Result<ColorScheme, ParseError> {
    let mut vars: HashMap<&str, &str> = HashMap::new();
    let mut values: HashMap<&str, &str> = HashMap::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("#define") {
            let mut it = rest.split_whitespace();
            if let (Some(k), Some(v)) = (it.next(), it.next()) {
                vars.insert(k, v);
            }
        } else if let Some(rest) = line.strip_prefix("*.") {
            // `*.key: value`; also tolerate a missing colon (upstream's
            // "Melange Dark" has `*.color1       #b65c60`, which Tabby itself
            // fails to read past color0).
            let kv = rest
                .split_once(':')
                .or_else(|| rest.split_once(char::is_whitespace));
            if let Some((k, v)) = kv {
                let v = v.trim();
                values.insert(k.trim(), vars.get(v).copied().unwrap_or(v));
            }
        }
    }
    let get = |key: &'static str| -> Result<Rgb, ParseError> {
        let v = values.get(key).ok_or(ParseError::MissingKey(key))?;
        Rgb::parse(v).ok_or_else(|| ParseError::BadColor {
            key: key.into(),
            value: v.to_string(),
        })
    };
    let foreground = get("foreground")?;
    let background = get("background")?;
    let cursor = match values.get("cursorColor") {
        Some(_) => get("cursorColor")?,
        None => foreground,
    };
    let mut colors = Vec::with_capacity(16);
    while let Some(v) = values.get(format!("color{}", colors.len()).as_str()) {
        let c = Rgb::parse(v).ok_or_else(|| ParseError::BadColor {
            key: format!("color{}", colors.len()),
            value: v.to_string(),
        })?;
        colors.push(c);
        if colors.len() == 16 {
            break;
        }
    }
    let n = colors.len();
    let colors: [Rgb; 16] = match n {
        16 => colors.try_into().unwrap(),
        // Some schemes only define the 8 normal colors: reuse them as bright.
        8 => {
            let mut a = [Rgb::new(0, 0, 0); 16];
            a[..8].copy_from_slice(&colors);
            a[8..].copy_from_slice(&colors);
            a
        }
        _ => return Err(ParseError::TooFewColors(n)),
    };
    Ok(ColorScheme {
        name: name.trim().to_string(),
        foreground,
        background,
        cursor,
        colors,
    })
}

const fn hex(v: u32) -> Rgb {
    Rgb::new((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// `Tabby Default` (dark).
pub fn tabby_default() -> ColorScheme {
    ColorScheme {
        name: "Tabby Default".into(),
        foreground: hex(0xcacaca),
        background: hex(0x171717),
        cursor: hex(0xbbbbbb),
        colors: [
            0x000000, 0xff615a, 0xb1e969, 0xebd99c, 0x5da9f6, 0xe86aff, 0x82fff7, 0xdedacf,
            0x313131, 0xf58c80, 0xddf88f, 0xeee5b2, 0xa5c7ff, 0xddaaff, 0xb7fff9, 0xffffff,
        ]
        .map(hex),
    }
}

/// `Tabby Default Light`.
pub fn tabby_default_light() -> ColorScheme {
    ColorScheme {
        name: "Tabby Default Light".into(),
        foreground: hex(0x4d4d4c),
        background: hex(0xf8f9fa),
        cursor: hex(0x4d4d4c),
        colors: [
            0x000000, 0xc82829, 0x718c00, 0xeab700, 0x4271ae, 0x8959a8, 0x3e999f, 0xffffff,
            0x000000, 0xc82829, 0x718c00, 0xeab700, 0x4271ae, 0x8959a8, 0x3e999f, 0xffffff,
        ]
        .map(hex),
    }
}

/// Every built-in scheme: the two Tabby defaults first, then the community
/// schemes sorted by name. Parsed once and cached.
pub fn builtin_schemes() -> &'static [ColorScheme] {
    static ALL: OnceLock<Vec<ColorScheme>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut v = vec![tabby_default(), tabby_default_light()];
        let mut community: Vec<_> = EMBEDDED
            .iter()
            .filter_map(|(name, text)| parse_xresources(name, text).ok())
            .collect();
        community.sort_by_key(|s| s.name.to_lowercase());
        v.extend(community);
        v
    })
}

/// Case-insensitive lookup by scheme name.
pub fn find_scheme(name: &str) -> Option<&'static ColorScheme> {
    let name = name.trim();
    builtin_schemes()
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(name))
}

/// Names of every embedded community scheme file, including any that failed
/// to parse (used by tests to make sure the port is complete).
pub fn embedded_file_names() -> impl Iterator<Item = &'static str> {
    EMBEDDED.iter().map(|(n, _)| *n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_forms() {
        assert_eq!(Rgb::parse("#fff"), Some(Rgb::new(255, 255, 255)));
        assert_eq!(Rgb::parse("#1A2b3C"), Some(Rgb::new(0x1a, 0x2b, 0x3c)));
        assert_eq!(Rgb::parse("rgb:ff/80/00"), Some(Rgb::new(255, 128, 0)));
        assert_eq!(
            Rgb::parse("rgb:ffff/0000/8080"),
            Some(Rgb::new(255, 0, 128))
        );
        assert_eq!(Rgb::parse("nope"), None);
        assert_eq!(Rgb::new(1, 2, 3).to_string(), "#010203");
        assert_eq!(Rgb::new(0x12, 0x34, 0x56).to_u32(), 0x123456);
    }

    #[test]
    fn every_embedded_scheme_parses() {
        let mut failures = vec![];
        let mut n = 0;
        for (name, text) in EMBEDDED {
            n += 1;
            if let Err(e) = parse_xresources(name, text) {
                failures.push(format!("{name}: {e}"));
            }
        }
        assert!(n >= 190, "expected the full Tabby set, got {n}");
        assert!(failures.is_empty(), "{failures:#?}");
        assert_eq!(builtin_schemes().len(), n + 2);
    }

    #[test]
    fn define_variables_are_resolved() {
        let s = find_scheme("Base16 Default Dark").expect("present");
        assert_eq!(s.background, Rgb::parse("#181818").unwrap());
        assert_eq!(s.colors[15], Rgb::parse("#f8f8f8").unwrap());
    }

    #[test]
    fn known_scheme_values_match_upstream() {
        let s = find_scheme("3024 day").unwrap();
        assert_eq!(s.foreground.to_string(), "#4a4543");
        assert_eq!(s.background.to_string(), "#f7f7f7");
        assert_eq!(s.colors[1].to_string(), "#db2d20");
        assert!(!s.is_dark());
        assert!(find_scheme("Tabby Default").unwrap().is_dark());
        assert!(find_scheme("Rose Pine").is_some());
    }

    #[test]
    fn missing_cursor_falls_back_to_foreground_and_eight_colors_duplicate() {
        let text = "*.foreground: #111111\n*.background: #eeeeee\n\
                    *.color0: #000000\n*.color1: #110000\n*.color2: #001100\n*.color3: #111100\n\
                    *.color4: #000011\n*.color5: #110011\n*.color6: #001111\n*.color7: #ffffff\n";
        let s = parse_xresources("x", text).unwrap();
        assert_eq!(s.cursor, s.foreground);
        assert_eq!(s.colors[9], s.colors[1]);
        assert_eq!(
            parse_xresources("y", "*.foreground: #000\n"),
            Err(ParseError::MissingKey("background"))
        );
    }
}
