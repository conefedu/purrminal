//! Translate key presses into the bytes a terminal application expects (xterm style).

/// A key press, normalized (GPUI key naming, lowercase: `t`, `left`, `pageup`, `f5`, `=`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    pub key: String,
}

impl Chord {
    /// Parse Tabby (`Ctrl-Shift-T`) or GPUI (`ctrl-shift-t`) notation via `purrminal-keymap`.
    pub fn parse(s: &str) -> Option<Chord> {
        let ks = purrminal_keymap::Keystroke::parse(s).ok()?;
        ks.key.as_ref()?;
        let g = ks.to_gpui();
        let key = if g == "-" || g.ends_with("--") { "-".to_string() } else { g.rsplit('-').next()?.to_string() };
        let m = ks.modifiers;
        Some(Chord { ctrl: m.ctrl, alt: m.alt, shift: m.shift, meta: m.meta, key: normalize_key(&key) })
    }

    /// The equivalent `purrminal-keymap` keystroke, for hotkey matching.
    pub fn to_tabby(&self) -> Option<purrminal_keymap::Keystroke> {
        let mut parts: Vec<&str> = Vec::new();
        if self.ctrl {
            parts.push("ctrl");
        }
        if self.alt {
            parts.push("alt");
        }
        if self.shift {
            parts.push("shift");
        }
        if self.meta {
            parts.push("cmd");
        }
        let mods = parts.join("-");
        let s = match (mods.is_empty(), self.key.as_str()) {
            (true, k) => k.to_string(),
            (false, k) => format!("{mods}-{k}"),
        };
        purrminal_keymap::Keystroke::parse(&s).ok()
    }
}

/// Normalize a key name (Tabby or GPUI naming) to GPUI's lowercase naming.
pub fn normalize_key(k: &str) -> String {
    let l = k.to_ascii_lowercase();
    match l.as_str() {
        "esc" => "escape".into(),
        "return" => "enter".into(),
        "del" => "delete".into(),
        "ins" => "insert".into(),
        "arrowleft" => "left".into(),
        "arrowright" => "right".into(),
        "arrowup" => "up".into(),
        "arrowdown" => "down".into(),
        "page_up" | "pgup" => "pageup".into(),
        "page_down" | "pgdn" => "pagedown".into(),
        _ => l,
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TermModes {
    pub app_cursor: bool,
    pub app_keypad: bool,
}

/// `key_char` is the text the key would type (GPUI `Keystroke::key_char`), if any.
pub fn encode_key(chord: &Chord, key_char: Option<&str>, modes: TermModes) -> Option<Vec<u8>> {
    let mods = 1 + (chord.shift as u8) + 2 * (chord.alt as u8) + 4 * (chord.ctrl as u8);
    let csi_mod = |mods: u8, final_: char| -> Vec<u8> { format!("\x1b[1;{mods}{final_}").into_bytes() };
    let tilde = |n: u8, mods: u8| -> Vec<u8> {
        if mods > 1 { format!("\x1b[{n};{mods}~").into_bytes() } else { format!("\x1b[{n}~").into_bytes() }
    };
    let cursor = |final_: char| -> Vec<u8> {
        if mods > 1 {
            csi_mod(mods, final_)
        } else if modes.app_cursor {
            format!("\x1bO{final_}").into_bytes()
        } else {
            format!("\x1b[{final_}").into_bytes()
        }
    };
    let alt_prefix = |mut v: Vec<u8>| -> Vec<u8> {
        if chord.alt {
            v.insert(0, 0x1b);
        }
        v
    };

    let bytes = match chord.key.as_str() {
        "enter" => alt_prefix(vec![b'\r']),
        "tab" if chord.shift => b"\x1b[Z".to_vec(),
        "tab" => alt_prefix(vec![b'\t']),
        "escape" => alt_prefix(vec![0x1b]),
        "backspace" if chord.ctrl => alt_prefix(vec![0x08]),
        "backspace" => alt_prefix(vec![0x7f]),
        "space" if chord.ctrl => vec![0],
        "space" => alt_prefix(vec![b' ']),
        "up" => cursor('A'),
        "down" => cursor('B'),
        "right" => cursor('C'),
        "left" => cursor('D'),
        "home" => cursor('H'),
        "end" => cursor('F'),
        "insert" => tilde(2, mods),
        "delete" => tilde(3, mods),
        "pageup" => tilde(5, mods),
        "pagedown" => tilde(6, mods),
        k if k.len() >= 2 && k.starts_with('f') && k[1..].parse::<u8>().is_ok() => {
            let n = k[1..].parse::<u8>().unwrap();
            let (n, mods) = match n {
                1..=4 if k.len() == 2 => (n, mods),
                5..=12 => (n, mods),
                // Dedicated keys share xterm's Shift+F1–F12 wire sequences.
                // Keep the original key identity for workspace shortcut matching.
                13..=24 if k.len() == 3 && mods == 1 && !chord.meta => (n - 12, 2),
                _ => return None,
            };
            if n <= 4 {
                let f = ['P', 'Q', 'R', 'S'][(n - 1) as usize];
                if mods > 1 { csi_mod(mods, f) } else { format!("\x1bO{f}").into_bytes() }
            } else {
                tilde([15, 17, 18, 19, 20, 21, 23, 24][(n - 5) as usize], mods)
            }
        }
        k => {
            if chord.ctrl {
                let c = k.chars().next()?;
                if k.chars().count() != 1 {
                    return None;
                }
                let b = match c {
                    'a'..='z' => c as u8 - b'a' + 1,
                    '@' | '2' => 0,
                    '[' | '3' => 0x1b,
                    '\\' | '4' => 0x1c,
                    ']' | '5' => 0x1d,
                    '^' | '6' => 0x1e,
                    '_' | '-' | '7' => 0x1f,
                    '8' | '?' => 0x7f,
                    _ => return key_char.map(|t| alt_prefix(t.as_bytes().to_vec())),
                };
                alt_prefix(vec![b])
            } else if let Some(t) = key_char.filter(|t| !t.is_empty()) {
                alt_prefix(t.as_bytes().to_vec())
            } else if k.chars().count() == 1 {
                let s = if chord.shift { k.to_uppercase() } else { k.to_string() };
                alt_prefix(s.into_bytes())
            } else {
                return None;
            }
        }
    };
    Some(bytes)
}

/// Any line break can be submitted as Enter by the unchanged paste encoder,
/// including a lone trailing newline or a carriage return.
pub fn needs_paste_confirmation(text: &str, enabled: bool, alternate_screen: bool) -> bool {
    enabled && !alternate_screen && text.contains(['\r', '\n'])
}

/// Wrap pasted text, honoring bracketed paste mode.
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        let clean = normalized.replace("\x1b[201~", "");
        format!("\x1b[200~{clean}\x1b[201~").into_bytes()
    } else {
        normalized.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(s: &str, kc: Option<&str>) -> Vec<u8> {
        encode_key(&Chord::parse(s).unwrap(), kc, TermModes::default()).unwrap()
    }

    #[test]
    fn printable_and_control() {
        assert_eq!(enc("a", Some("a")), b"a");
        assert_eq!(enc("Shift-a", Some("A")), b"A");
        assert_eq!(enc("Ctrl-C", None), vec![3]);
        assert_eq!(enc("Ctrl-D", None), vec![4]);
        assert_eq!(enc("Ctrl-[", None), vec![0x1b]);
        assert_eq!(enc("Alt-b", Some("b")), b"\x1bb");
        assert_eq!(enc("Enter", None), b"\r");
        assert_eq!(enc("Backspace", None), vec![0x7f]);
        assert_eq!(enc("Shift-Tab", None), b"\x1b[Z");
        assert_eq!(enc("你", Some("你")), "你".as_bytes());
    }

    #[test]
    fn cursor_keys() {
        assert_eq!(enc("Up", None), b"\x1b[A");
        assert_eq!(enc("Ctrl-Right", None), b"\x1b[1;5C");
        let app = TermModes { app_cursor: true, app_keypad: false };
        assert_eq!(encode_key(&Chord::parse("Up").unwrap(), None, app).unwrap(), b"\x1bOA");
        assert_eq!(enc("PageUp", None), b"\x1b[5~");
        assert_eq!(enc("Delete", None), b"\x1b[3~");
        assert_eq!(enc("F1", None), b"\x1bOP");
        assert_eq!(enc("F5", None), b"\x1b[15~");
        assert_eq!(enc("F12", None), b"\x1b[24~");
    }

    #[test]
    fn dedicated_function_keys_use_xterm_sequences_without_modifiers() {
        let expected: [&[u8]; 12] = [
            b"\x1b[1;2P", b"\x1b[1;2Q", b"\x1b[1;2R", b"\x1b[1;2S",
            b"\x1b[15;2~", b"\x1b[17;2~", b"\x1b[18;2~", b"\x1b[19;2~",
            b"\x1b[20;2~", b"\x1b[21;2~", b"\x1b[23;2~", b"\x1b[24;2~",
        ];
        let modes = TermModes { app_cursor: true, app_keypad: true };
        let mut chord = Chord::parse("F12").unwrap();
        for (i, bytes) in expected.into_iter().enumerate() {
            chord.key = format!("f{}", i + 13);
            assert_eq!(encode_key(&chord, None, modes).as_deref(), Some(bytes));
            assert_eq!(enc(&format!("Shift-F{}", i + 1), None), bytes);
            for mask in 1..16 {
                let modified = Chord {
                    shift: mask & 1 != 0, alt: mask & 2 != 0,
                    ctrl: mask & 4 != 0, meta: mask & 8 != 0, ..chord.clone()
                };
                assert_eq!(encode_key(&modified, None, modes), None);
            }
        }
        for key in ["f013", "f+13", "f25"] {
            chord.key = key.into();
            assert_eq!(encode_key(&chord, None, modes), None);
        }
    }

    #[test]
    fn chord_bridge() {
        let c = Chord::parse("Ctrl-Shift-T").unwrap();
        assert!(c.ctrl && c.shift && !c.alt);
        assert_eq!(c.key, "t");
        assert_eq!(Chord::parse("Ctrl--").unwrap().key, "-");
        assert_eq!(Chord::parse("Shift-PageUp").unwrap().key, "pageup");
        assert_eq!(Chord::parse("F11").unwrap().key, "f11");
        for s in ["Ctrl-Shift-T", "Ctrl--", "Ctrl-=", "Alt-1", "Shift-PageUp", "Ctrl-Alt-Left", "Ctrl-,", "F11", "Ctrl-Tab"] {
            let ks = purrminal_keymap::Keystroke::parse(s).unwrap();
            assert_eq!(Chord::parse(s).unwrap().to_tabby(), Some(ks), "{s}");
        }
    }

    #[test]
    fn multiline_warning_does_not_change_paste_encoding() {
        for text in ["alpha\nbeta", "alpha\r\nbeta", "alpha\rbeta", "alpha\n", "\r"] {
            assert!(needs_paste_confirmation(text, true, false));
            assert!(!needs_paste_confirmation(text, false, false));
            assert!(!needs_paste_confirmation(text, true, true));
        }
        assert!(!needs_paste_confirmation("alpha", true, false));
        assert!(!needs_paste_confirmation("", true, false));
    }

    #[test]
    fn paste() {
        assert_eq!(paste_bytes("a\nb", false), b"a\rb");
        assert_eq!(paste_bytes("x", true), b"\x1b[200~x\x1b[201~");
        assert_eq!(paste_bytes("e\x1b[201~vil", true), b"\x1b[200~evil\x1b[201~");
    }
}
