//! Keybinding editor logic: turning a captured key press into a binding,
//! finding what it would clash with, and editing `config.hotkeys`.

use std::collections::BTreeMap;

use purrminal_config::Hotkey;
use purrminal_keymap::{KeySequence, Keymap, Keystroke};

/// Key names that are only modifiers; the recorder waits for a real key.
const MODIFIER_KEYS: &[&str] = &["shift", "control", "ctrl", "alt", "platform", "meta", "super", "function", "fn", "capslock"];

/// What a captured key press means to the recorder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Capture {
    /// Still waiting (a lone modifier went down).
    Wait,
    /// Escape with no modifiers: stop recording, change nothing.
    Cancel,
    /// A complete chord, Tabby notation (`Ctrl-Shift-T`).
    Chord(String),
}

/// `key` is a normalized GPUI key name (`t`, `f5`, `pageup`, `-`).
pub fn capture(ctrl: bool, alt: bool, shift: bool, meta: bool, key: &str) -> Capture {
    let key = key.trim();
    if key.is_empty() || MODIFIER_KEYS.contains(&key.to_ascii_lowercase().as_str()) {
        return Capture::Wait;
    }
    if key.eq_ignore_ascii_case("escape") && !(ctrl || alt || shift || meta) {
        return Capture::Cancel;
    }
    let mut gpui = String::new();
    for (on, name) in [(ctrl, "ctrl-"), (alt, "alt-"), (shift, "shift-"), (meta, "cmd-")] {
        if on {
            gpui.push_str(name);
        }
    }
    gpui.push_str(&key.to_ascii_lowercase());
    match Keystroke::parse(&gpui) {
        Ok(k) if k.key.is_some() => Capture::Chord(k.to_string()),
        _ => Capture::Wait,
    }
}

/// How a proposed binding collides with an existing one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClashKind {
    /// The other action already uses exactly this sequence.
    Same,
    /// The new sequence starts with the other action's (it would never fire).
    ShadowedBy,
    /// The other action's sequence starts with the new one (it would stop firing).
    Shadows,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clash {
    pub action: String,
    pub sequence: KeySequence,
    pub kind: ClashKind,
}

/// Everything `seq` would collide with if bound to `action`.
pub fn clashes(km: &Keymap, action: &str, seq: &KeySequence) -> Vec<Clash> {
    let mut out = Vec::new();
    for (other, seqs) in &km.bindings {
        if other == action {
            continue;
        }
        for s in seqs {
            let kind = if s == seq {
                ClashKind::Same
            } else if seq.0.len() > s.0.len() && seq.0.starts_with(&s.0) {
                ClashKind::ShadowedBy
            } else if s.0.len() > seq.0.len() && s.0.starts_with(&seq.0) {
                ClashKind::Shadows
            } else {
                continue;
            };
            out.push(Clash { action: other.clone(), sequence: s.clone(), kind });
        }
    }
    out
}

/// Actions involved in any conflict in the whole keymap.
pub fn conflicted_actions(km: &Keymap) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    for c in km.conflicts() {
        match c {
            purrminal_keymap::Conflict::Duplicate { actions, .. } => out.extend(actions),
            purrminal_keymap::Conflict::Prefix { prefix_action, longer_action, .. } => {
                out.insert(prefix_action);
                out.insert(longer_action);
            }
        }
    }
    out
}

fn to_hotkey(seq: &KeySequence) -> Hotkey {
    let strokes: Vec<String> = seq.0.iter().map(|k| k.to_string()).collect();
    if strokes.len() == 1 {
        Hotkey::Single(strokes.into_iter().next().unwrap())
    } else {
        Hotkey::Sequence(strokes)
    }
}

/// Make `seq` the only binding of `action`.
pub fn assign(hotkeys: &mut BTreeMap<String, Vec<Hotkey>>, action: &str, seq: &KeySequence) {
    hotkeys.insert(action.to_string(), vec![to_hotkey(seq)]);
}

/// Remove `seq` (and anything it shadows or is shadowed by) from `other`,
/// keeping the rest of its bindings. `km` is the effective keymap.
pub fn unbind(hotkeys: &mut BTreeMap<String, Vec<Hotkey>>, km: &Keymap, other: &str, seq: &KeySequence) {
    let keep: Vec<Hotkey> = km
        .get(other)
        .iter()
        .filter(|s| !(s.0.starts_with(&seq.0) || seq.0.starts_with(&s.0)))
        .map(to_hotkey)
        .collect();
    hotkeys.insert(other.to_string(), keep);
}

/// Back to the built-in default.
pub fn reset(hotkeys: &mut BTreeMap<String, Vec<Hotkey>>, action: &str) {
    hotkeys.remove(action);
}

/// Unbound on purpose (Tabby's `[]`).
pub fn clear(hotkeys: &mut BTreeMap<String, Vec<Hotkey>>, action: &str) {
    hotkeys.insert(action.to_string(), Vec::new());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seq(s: &str) -> KeySequence {
        KeySequence::parse(s).unwrap()
    }

    fn km(pairs: &[(&str, &str)]) -> Keymap {
        let mut k = Keymap::new();
        for (a, s) in pairs {
            k.bind(a, seq(s));
        }
        k
    }

    #[test]
    fn capture_waits_for_a_real_key_and_escape_cancels() {
        assert_eq!(capture(true, false, false, false, "control"), Capture::Wait);
        assert_eq!(capture(false, false, true, false, "shift"), Capture::Wait);
        assert_eq!(capture(false, false, false, false, "escape"), Capture::Cancel);
        assert_eq!(capture(true, false, true, false, "t"), Capture::Chord("Ctrl-Shift-T".into()));
        assert!(matches!(capture(true, false, false, false, "escape"), Capture::Chord(_)));
        assert!(matches!(capture(false, true, false, false, "f5"), Capture::Chord(s) if s.starts_with("Alt-")));
    }

    #[test]
    fn captured_chords_round_trip_through_the_keymap_parser() {
        for key in ["a", "1", "f12", "pageup", "-", "space", "enter"] {
            let Capture::Chord(c) = capture(true, false, false, false, key) else { panic!("{key}") };
            assert!(KeySequence::parse(&c).is_ok(), "{c}");
        }
    }

    #[test]
    fn exact_duplicates_and_both_prefix_directions_are_reported() {
        let k = km(&[("new-tab", "Ctrl-Shift-T"), ("leader", "Ctrl-A"), ("split", "Ctrl-B Ctrl-V")]);
        let c = clashes(&k, "close-tab", &seq("Ctrl-Shift-T"));
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].action.as_str(), &c[0].kind), ("new-tab", &ClashKind::Same));
        let c = clashes(&k, "x", &seq("Ctrl-A Ctrl-C"));
        assert_eq!(c[0].kind, ClashKind::ShadowedBy);
        let c = clashes(&k, "x", &seq("Ctrl-B"));
        assert_eq!(c[0].kind, ClashKind::Shadows);
        assert!(clashes(&k, "x", &seq("Ctrl-Q")).is_empty());
    }

    #[test]
    fn rebinding_an_action_to_its_own_key_is_not_a_clash() {
        let k = km(&[("new-tab", "Ctrl-Shift-T")]);
        assert!(clashes(&k, "new-tab", &seq("Ctrl-Shift-T")).is_empty());
    }

    #[test]
    fn assign_unbind_reset_and_clear_edit_overrides() {
        let mut hk = BTreeMap::new();
        let k = km(&[("new-tab", "Ctrl-Shift-T"), ("new-tab", "Ctrl-T"), ("close-tab", "Ctrl-W")]);
        assign(&mut hk, "close-tab", &seq("Ctrl-T"));
        assert_eq!(hk["close-tab"], vec![Hotkey::Single("Ctrl-T".into())]);
        unbind(&mut hk, &k, "new-tab", &seq("Ctrl-T"));
        assert_eq!(hk["new-tab"], vec![Hotkey::Single("Ctrl-Shift-T".into())]);
        let mut cfg = purrminal_config::Config::default();
        cfg.hotkeys = hk.clone();
        let eff = cfg.keymap(purrminal_keymap::Platform::current());
        assert!(conflicted_actions(&eff).iter().all(|a| a != "close-tab" && a != "new-tab"));
        clear(&mut hk, "close-tab");
        assert!(hk["close-tab"].is_empty());
        reset(&mut hk, "close-tab");
        assert!(!hk.contains_key("close-tab"));
    }

    #[test]
    fn chord_sequences_are_stored_as_sequences() {
        let mut hk = BTreeMap::new();
        assign(&mut hk, "x", &seq("Ctrl-A C"));
        assert!(matches!(&hk["x"][0], Hotkey::Sequence(v) if v.len() == 2));
    }

    #[test]
    fn conflicted_actions_lists_every_party() {
        let k = km(&[("a", "Ctrl-K"), ("b", "Ctrl-K"), ("c", "Ctrl-J"), ("d", "Ctrl-J Ctrl-L")]);
        let set = conflicted_actions(&k);
        assert_eq!(set.into_iter().collect::<Vec<_>>(), vec!["a", "b", "c", "d"]);
    }
}
