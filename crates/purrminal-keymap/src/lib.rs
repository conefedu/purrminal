//! Hotkey definitions and parsing for purrminal.
//!
//! Accepts Tabby's keystroke notation (`Ctrl-Shift-C`, `⌘-K`, `⌥-Left`,
//! `Ctrl--`, `Ctrl-Shift`) and multi-stroke sequences (`Ctrl-K Ctrl-S` or a
//! YAML/TOML list of strokes). Converts to and from GPUI keystroke strings
//! (`ctrl-shift-c`, `cmd-k`), carries Tabby's per-platform default keymaps,
//! and provides a [`Matcher`] that resolves sequences as keys arrive.

mod defaults;
mod matcher;

pub use defaults::{default_keymap, Platform, ACTIONS};
pub use matcher::{MatchResult, Matcher};

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// ⌘ on macOS, Super/Win elsewhere (GPUI calls it `cmd`/`platform`).
    pub meta: bool,
}

impl Modifiers {
    pub fn none() -> Self {
        Self::default()
    }
    pub fn is_empty(&self) -> bool {
        !(self.ctrl || self.alt || self.shift || self.meta)
    }
}

/// A single key, normalised. Letters are upper-case like Tabby writes them.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Key {
    Char(char),
    Named(NamedKey),
    F(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NamedKey {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    Backspace,
    Enter,
    Tab,
    Escape,
    Space,
}

impl NamedKey {
    const ALL: [(
        NamedKey,
        &'static str,
        &'static str,
        &'static [&'static str],
    ); 15] = [
        // (key, Tabby name, GPUI name, extra aliases)
        (NamedKey::Left, "Left", "left", &["arrowleft"]),
        (NamedKey::Right, "Right", "right", &["arrowright"]),
        (NamedKey::Up, "Up", "up", &["arrowup"]),
        (NamedKey::Down, "Down", "down", &["arrowdown"]),
        (NamedKey::Home, "Home", "home", &[]),
        (NamedKey::End, "End", "end", &[]),
        (NamedKey::PageUp, "PageUp", "pageup", &["pgup"]),
        (
            NamedKey::PageDown,
            "PageDown",
            "pagedown",
            &["pgdn", "pgdown"],
        ),
        (NamedKey::Insert, "Insert", "insert", &["ins"]),
        (NamedKey::Delete, "Delete", "delete", &["del"]),
        (NamedKey::Backspace, "Backspace", "backspace", &[]),
        (NamedKey::Enter, "Enter", "enter", &["return"]),
        (NamedKey::Tab, "Tab", "tab", &[]),
        (NamedKey::Escape, "Escape", "escape", &["esc"]),
        (NamedKey::Space, "Space", "space", &[]),
    ];

    fn lookup(s: &str) -> Option<NamedKey> {
        let l = s.to_ascii_lowercase();
        Self::ALL
            .iter()
            .find(|(_, t, g, a)| t.eq_ignore_ascii_case(&l) || *g == l || a.contains(&l.as_str()))
            .map(|e| e.0)
    }
    fn entry(
        self,
    ) -> &'static (
        NamedKey,
        &'static str,
        &'static str,
        &'static [&'static str],
    ) {
        Self::ALL.iter().find(|e| e.0 == self).unwrap()
    }
    pub fn tabby_name(self) -> &'static str {
        self.entry().1
    }
    pub fn gpui_name(self) -> &'static str {
        self.entry().2
    }
}

impl Key {
    fn parse(s: &str) -> Result<Key, ParseError> {
        let mut chars = s.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            if c.is_whitespace() || c.is_control() {
                return Err(ParseError::UnknownKey(s.into()));
            }
            return Ok(Key::Char(c.to_ascii_uppercase()));
        }
        if let Some(n) = NamedKey::lookup(s) {
            return Ok(Key::Named(n));
        }
        let lower = s.to_ascii_lowercase();
        if let Some(num) = lower.strip_prefix('f') {
            if let Ok(n) = num.parse::<u8>() {
                if (1..=24).contains(&n) {
                    return Ok(Key::F(n));
                }
            }
        }
        match lower.as_str() {
            "plus" => Ok(Key::Char('+')),
            "minus" => Ok(Key::Char('-')),
            _ => Err(ParseError::UnknownKey(s.into())),
        }
    }
}

/// One chord: modifiers plus an optional key. `key == None` is a
/// modifier-only stroke such as Tabby's `rearrange-panes: Ctrl-Shift`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Keystroke {
    pub modifiers: Modifiers,
    pub key: Option<Key>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    Empty,
    UnknownModifier(String),
    UnknownKey(String),
    DuplicateModifier(String),
    MissingKey(String),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "empty keystroke"),
            Self::UnknownModifier(m) => write!(f, "unknown modifier `{m}`"),
            Self::UnknownKey(k) => write!(f, "unknown key `{k}`"),
            Self::DuplicateModifier(m) => write!(f, "modifier `{m}` given twice"),
            Self::MissingKey(s) => write!(f, "`{s}` has no key"),
        }
    }
}
impl std::error::Error for ParseError {}

fn modifier(token: &str) -> Option<fn(&mut Modifiers) -> &mut bool> {
    Some(match token.to_ascii_lowercase().as_str() {
        "ctrl" | "control" | "⌃" => |m| &mut m.ctrl,
        "alt" | "option" | "opt" | "⌥" => |m| &mut m.alt,
        "shift" | "⇧" => |m| &mut m.shift,
        "meta" | "cmd" | "command" | "super" | "win" | "platform" | "⌘" => |m| &mut m.meta,
        _ => return None,
    })
}

impl Keystroke {
    pub fn new(modifiers: Modifiers, key: Key) -> Self {
        Self {
            modifiers,
            key: Some(key),
        }
    }

    /// Parses Tabby (`Ctrl-Shift-C`) or GPUI (`ctrl-shift-c`) notation.
    /// A trailing `-` key is written `Ctrl--`.
    pub fn parse(s: &str) -> Result<Self, ParseError> {
        let s = s.trim();
        if s.is_empty() {
            return Err(ParseError::Empty);
        }
        // Tabby writes `Ctrl-Shift-C` and (on macOS) `Ctrl+⌘+F`; a trailing
        // separator pair means the key itself is `-` or `+` (`Ctrl--`, `Ctrl-+`).
        let is_sep = |c: char| c == '-' || c == '+';
        let chars: Vec<char> = s.chars().collect();
        let n = chars.len();
        let (body, sep_key): (String, Option<String>) = if n == 1 && is_sep(chars[0]) {
            (String::new(), Some(chars[0].to_string()))
        } else if n >= 2 && is_sep(chars[n - 1]) && is_sep(chars[n - 2]) {
            (
                chars[..n - 2].iter().collect(),
                Some(chars[n - 1].to_string()),
            )
        } else {
            (s.to_string(), None)
        };
        let mut tokens: Vec<String> = Vec::new();
        if !body.is_empty() {
            tokens.extend(body.split(is_sep).map(String::from));
        }
        let key_is_sep = sep_key.is_some();
        tokens.extend(sep_key);
        let mut modifiers = Modifiers::default();
        let mut key = None;
        let last = tokens.len() - 1;
        for (i, tok) in tokens.iter().enumerate() {
            if tok.is_empty() {
                return Err(ParseError::UnknownKey(s.into()));
            }
            let tok = tok.as_str();
            let is_last_sep_key = key_is_sep && i == last;
            if let Some(field) = (!is_last_sep_key).then(|| modifier(tok)).flatten() {
                let f = field(&mut modifiers);
                if *f {
                    return Err(ParseError::DuplicateModifier(tok.into()));
                }
                *f = true;
                continue;
            }
            if i != last {
                return Err(ParseError::UnknownModifier(tok.into()));
            }
            key = Some(Key::parse(tok)?);
        }
        if key.is_none() && modifiers.is_empty() {
            return Err(ParseError::MissingKey(s.into()));
        }
        Ok(Self { modifiers, key })
    }

    /// GPUI keystroke string, e.g. `ctrl-shift-c`, `cmd-=`, `alt-pageup`.
    pub fn to_gpui(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        let m = self.modifiers;
        if m.ctrl {
            parts.push("ctrl".into());
        }
        if m.alt {
            parts.push("alt".into());
        }
        if m.shift {
            parts.push("shift".into());
        }
        if m.meta {
            parts.push("cmd".into());
        }
        if let Some(k) = &self.key {
            parts.push(match k {
                Key::Char(c) => c.to_lowercase().to_string(),
                Key::Named(n) => n.gpui_name().into(),
                Key::F(n) => format!("f{n}"),
            });
        }
        parts.join("-")
    }
}

impl Keystroke {
    fn write_separated(&self, out: &mut impl fmt::Write, sep: char) -> fmt::Result {
        let m = self.modifiers;
        let mut has_modifier = false;
        for (on, name) in [
            (m.ctrl, "Ctrl"),
            (m.alt, "Alt"),
            (m.shift, "Shift"),
            (m.meta, "Meta"),
        ] {
            if on {
                if has_modifier {
                    out.write_char(sep)?;
                }
                out.write_str(name)?;
                has_modifier = true;
            }
        }
        if let Some(k) = &self.key {
            if has_modifier {
                out.write_char(sep)?;
            }
            match k {
                Key::Char(c) => out.write_char(*c)?,
                Key::Named(n) => out.write_str(n.tabby_name())?,
                Key::F(n) => write!(out, "F{n}")?,
            }
        }
        Ok(())
    }
}

impl fmt::Display for Keystroke {
    /// Tabby notation (`Ctrl-Alt-Shift-Meta-Key`), round-trips through `parse`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_separated(f, '-')
    }
}

impl FromStr for Keystroke {
    type Err = ParseError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// A multi-stroke binding such as `Ctrl-K Ctrl-S`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeySequence(pub Vec<Keystroke>);

impl KeySequence {
    /// Whitespace-separated strokes.
    pub fn parse(s: &str) -> Result<Self, ParseError> {
        Self::from_strokes(s.split_whitespace())
    }
    pub fn from_strokes<'a>(
        strokes: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, ParseError> {
        let v = strokes
            .into_iter()
            .map(Keystroke::parse)
            .collect::<Result<Vec<_>, _>>()?;
        if v.is_empty() {
            return Err(ParseError::Empty);
        }
        Ok(Self(v))
    }
    pub fn to_gpui(&self) -> String {
        self.0
            .iter()
            .map(Keystroke::to_gpui)
            .collect::<Vec<_>>()
            .join(" ")
    }
    pub fn starts_with(&self, prefix: &[Keystroke]) -> bool {
        self.0.starts_with(prefix)
    }

    /// UI hint, e.g. `Ctrl+K Ctrl+-`. Change only the modifier separator,
    /// not the key itself. Display/serialization retain Tabby's notation.
    pub fn shortcut_label(&self) -> String {
        let mut label = String::new();
        self.write_separated(&mut label, '+').expect("writing to String");
        label
    }

    fn write_separated(&self, out: &mut impl fmt::Write, sep: char) -> fmt::Result {
        for (i, stroke) in self.0.iter().enumerate() {
            if i != 0 {
                out.write_char(' ')?;
            }
            stroke.write_separated(out, sep)?;
        }
        Ok(())
    }
}

impl fmt::Display for KeySequence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_separated(f, '-')
    }
}

impl FromStr for KeySequence {
    type Err = ParseError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// Action id → bindings. Ordered so serialisation is stable.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keymap {
    pub bindings: BTreeMap<String, Vec<KeySequence>>,
}

/// Two actions sharing a sequence, or one action's sequence shadowing another's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Conflict {
    Duplicate {
        sequence: KeySequence,
        actions: Vec<String>,
    },
    Prefix {
        prefix: KeySequence,
        prefix_action: String,
        longer: KeySequence,
        longer_action: String,
    },
}

impl Keymap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn bind(&mut self, action: &str, seq: KeySequence) {
        let v = self.bindings.entry(action.to_string()).or_default();
        if !v.contains(&seq) {
            v.push(seq);
        }
    }

    /// Replaces all bindings for `action` (empty = unbound, like Tabby's `[]`).
    pub fn set(&mut self, action: &str, seqs: Vec<KeySequence>) {
        self.bindings.insert(action.to_string(), seqs);
    }

    pub fn get(&self, action: &str) -> &[KeySequence] {
        self.bindings.get(action).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Overlays `other` on `self`: actions present in `other` replace ours.
    pub fn merged_with(&self, other: &Keymap) -> Keymap {
        let mut out = self.clone();
        for (k, v) in &other.bindings {
            out.bindings.insert(k.clone(), v.clone());
        }
        out
    }

    /// All actions bound to exactly `seq`.
    pub fn actions_for(&self, seq: &KeySequence) -> Vec<&str> {
        self.bindings
            .iter()
            .filter(|(_, v)| v.contains(seq))
            .map(|(k, _)| k.as_str())
            .collect()
    }

    pub fn conflicts(&self) -> Vec<Conflict> {
        let mut by_seq: BTreeMap<&KeySequence, Vec<String>> = BTreeMap::new();
        for (action, seqs) in &self.bindings {
            for s in seqs {
                by_seq.entry(s).or_default().push(action.clone());
            }
        }
        let mut out = vec![];
        for (seq, actions) in &by_seq {
            if actions.len() > 1 {
                out.push(Conflict::Duplicate {
                    sequence: (*seq).clone(),
                    actions: actions.clone(),
                });
            }
        }
        for (short, sa) in &by_seq {
            for (long, la) in &by_seq {
                if long.0.len() > short.0.len() && long.starts_with(&short.0) {
                    out.push(Conflict::Prefix {
                        prefix: (*short).clone(),
                        prefix_action: sa[0].clone(),
                        longer: (*long).clone(),
                        longer_action: la[0].clone(),
                    });
                }
            }
        }
        out
    }

    /// GPUI-style `(keystrokes, action)` pairs, e.g. for building `KeyBinding`s.
    pub fn to_gpui_bindings(&self) -> Vec<(String, String)> {
        self.bindings
            .iter()
            .flat_map(|(a, v)| v.iter().map(move |s| (s.to_gpui(), a.clone())))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ks(s: &str) -> Keystroke {
        Keystroke::parse(s).unwrap()
    }

    #[test]
    fn parses_tabby_notation() {
        let k = ks("Ctrl-Shift-C");
        assert!(k.modifiers.ctrl && k.modifiers.shift && !k.modifiers.alt);
        assert_eq!(k.key, Some(Key::Char('C')));
        assert_eq!(ks("ctrl-shift-c"), k);
        assert!(ks("⌘-K").modifiers.meta);
        assert_eq!(ks("⌥-Left").key, Some(Key::Named(NamedKey::Left)));
        assert_eq!(ks("Ctrl-Alt-[").key, Some(Key::Char('[')));
        assert_eq!(ks("Ctrl-Shift-.").key, Some(Key::Char('.')));
        assert_eq!(ks("F11").key, Some(Key::F(11)));
        assert_eq!(ks("Shift-PageUp").key, Some(Key::Named(NamedKey::PageUp)));
    }

    #[test]
    fn minus_and_equals_keys() {
        let k = ks("Ctrl--");
        assert!(k.modifiers.ctrl);
        assert_eq!(k.key, Some(Key::Char('-')));
        assert_eq!(ks("⌘-Shift--").key, Some(Key::Char('-')));
        assert_eq!(ks("Ctrl-=").key, Some(Key::Char('=')));
        assert_eq!(ks("-").key, Some(Key::Char('-')));
        assert_eq!(k.to_gpui(), "ctrl--");
        assert_eq!(ks("Ctrl-+").key, Some(Key::Char('+')));
        assert_eq!(ks("+").key, Some(Key::Char('+')));
    }

    #[test]
    fn plus_separator() {
        let k = ks("Ctrl+⌘+F");
        assert!(k.modifiers.ctrl && k.modifiers.meta);
        assert_eq!(k.key, Some(Key::Char('F')));
        assert_eq!(k.to_gpui(), "ctrl-cmd-f");
    }

    #[test]
    fn modifier_only_stroke() {
        let k = ks("Ctrl-Shift");
        assert_eq!(k.key, None);
        assert_eq!(k.to_string(), "Ctrl-Shift");
    }

    #[test]
    fn errors() {
        assert_eq!(Keystroke::parse(""), Err(ParseError::Empty));
        assert!(matches!(
            Keystroke::parse("Hyper-X"),
            Err(ParseError::UnknownModifier(_))
        ));
        assert!(matches!(
            Keystroke::parse("Ctrl-Bogus"),
            Err(ParseError::UnknownKey(_))
        ));
        assert!(matches!(
            Keystroke::parse("Ctrl-Ctrl-A"),
            Err(ParseError::DuplicateModifier(_))
        ));
        assert!(matches!(
            Keystroke::parse("F99"),
            Err(ParseError::UnknownKey(_))
        ));
    }

    #[test]
    fn display_round_trips() {
        for s in [
            "Ctrl-Shift-C",
            "Alt-Shift-Enter",
            "Meta-Alt-Shift-I",
            "Ctrl--",
            "F5",
            "Ctrl-Alt-]",
        ] {
            let k = ks(s);
            assert_eq!(Keystroke::parse(&k.to_string()).unwrap(), k, "{s}");
        }
        assert_eq!(ks("⌘-⌥-Shift-I").to_string(), "Alt-Shift-Meta-I");
    }

    #[test]
    fn gpui_conversion() {
        assert_eq!(ks("Ctrl-Shift-C").to_gpui(), "ctrl-shift-c");
        assert_eq!(ks("⌘-=").to_gpui(), "cmd-=");
        assert_eq!(ks("Alt-PageDown").to_gpui(), "alt-pagedown");
        assert_eq!(ks("cmd-k"), ks("⌘-K"));
        let seq = KeySequence::parse("Ctrl-K Ctrl-S").unwrap();
        assert_eq!(seq.to_gpui(), "ctrl-k ctrl-s");
        assert_eq!(seq.to_string(), "Ctrl-K Ctrl-S");
    }

    #[test]
    fn conflicts_are_reported() {
        let mut m = Keymap::new();
        m.bind("copy", KeySequence::parse("Ctrl-Shift-C").unwrap());
        m.bind("other", KeySequence::parse("Ctrl-Shift-C").unwrap());
        m.bind("chord", KeySequence::parse("Ctrl-K Ctrl-S").unwrap());
        m.bind("k", KeySequence::parse("Ctrl-K").unwrap());
        let c = m.conflicts();
        assert_eq!(c.len(), 2, "{c:#?}");
        assert!(
            matches!(&c[0], Conflict::Duplicate { actions, .. } if actions == &["copy", "other"])
        );
        assert!(matches!(&c[1], Conflict::Prefix { prefix_action, .. } if prefix_action == "k"));
    }
}
