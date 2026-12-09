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

// ───────────────────────────── browsing the list ─────────────────────────────

/// Groups in the editor's filter chips.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Tabs,
    Panes,
    Terminal,
    View,
    Windows,
    Connections,
    Debug,
}

impl Category {
    pub const ALL: [Category; 7] = [
        Category::Tabs,
        Category::Panes,
        Category::Terminal,
        Category::View,
        Category::Windows,
        Category::Connections,
        Category::Debug,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::Tabs => "Tabs",
            Category::Panes => "Panes",
            Category::Terminal => "Terminal",
            Category::View => "View",
            Category::Windows => "Windows",
            Category::Connections => "Connections",
            Category::Debug => "Debug",
        }
    }
}

/// Which chip an action belongs to.
pub fn category(id: &str) -> Category {
    let has = |words: &[&str]| words.iter().any(|w| id.contains(w));
    if id.starts_with("debug-") {
        Category::Debug
    } else if matches!(id, "new-window" | "toggle-window" | "settings" | "command-selector")
        || id.starts_with("purrminal-command") || id.contains("quake") || id.ends_with("new-window")
    {
        Category::Windows
    } else if has(&["ssh", "serial", "telnet", "sftp", "winscp", "connect", "profile"]) {
        Category::Connections
    } else if id.starts_with("pane-") || id.starts_with("split-") || has(&["close-pane", "rearrange-panes", "explode"]) {
        Category::Panes
    } else if has(&["tab"]) {
        Category::Tabs
    } else if id.starts_with("zoom") || id == "reset-zoom" || id.starts_with("scroll-") || id == "toggle-fullscreen" {
        Category::View
    } else {
        Category::Terminal
    }
}

/// Human name for a row: Tabby's table says "Tab {number}" for 20 ids.
pub fn display_name(id: &str, description: &str) -> String {
    let n = id.rsplit('-').next().filter(|n| n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty());
    match n {
        Some(n) => description.replace("{number}", n),
        None => description.to_string(),
    }
}

/// What the editor shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Category(Category),
    /// Only actions the user changed.
    Custom,
    /// Only actions involved in a conflict.
    Conflicts,
}

impl Filter {
    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Category(c) => c.label(),
            Filter::Custom => "Custom",
            Filter::Conflicts => "Conflicts",
        }
    }

    /// Stable name for scripted checks.
    pub fn name(self) -> &'static str {
        match self {
            Filter::All => "all",
            Filter::Category(Category::Tabs) => "tabs",
            Filter::Category(Category::Panes) => "panes",
            Filter::Category(Category::Terminal) => "terminal",
            Filter::Category(Category::View) => "view",
            Filter::Category(Category::Windows) => "windows",
            Filter::Category(Category::Connections) => "connections",
            Filter::Category(Category::Debug) => "debug",
            Filter::Custom => "custom",
            Filter::Conflicts => "conflicts",
        }
    }
}

// Reference implementation for testing the indexed Settings search.
/// One editor row's facts, enough to decide whether it is listed.
#[cfg(test)]
pub struct RowFacts<'a> {
    pub id: &'a str,
    /// Names to search: English, translated, display form.
    pub names: &'a [&'a str],
    /// Current bindings in Tabby notation.
    pub keys: &'a [String],
    pub custom: bool,
    pub conflicted: bool,
}

/// Search words are all required (any order); each may hit the id, a name, a
/// binding (`ctrl+shift+t` and `ctrl-shift-t` both work) or the category.
#[cfg(test)]
pub fn query_matches(query: &str, row: &RowFacts) -> bool {
    let q = query.trim().to_lowercase().replace('+', "-");
    if q.is_empty() {
        return true;
    }
    let mut hay = String::new();
    hay.push_str(&row.id.to_lowercase());
    for n in row.names {
        hay.push('\n');
        hay.push_str(&n.to_lowercase());
    }
    for k in row.keys {
        hay.push('\n');
        hay.push_str(&k.to_lowercase());
    }
    hay.push('\n');
    hay.push_str(&category(row.id).label().to_lowercase());
    q.split_whitespace().all(|w| hay.contains(w))
}

#[cfg(test)]
pub fn listed(filter: Filter, query: &str, row: &RowFacts) -> bool {
    let by_filter = match filter {
        Filter::All => true,
        Filter::Category(c) => category(row.id) == c,
        Filter::Custom => row.custom,
        Filter::Conflicts => row.conflicted,
    };
    by_filter && query_matches(query, row)
}

// ───────────────────────────── sequence recording ─────────────────────────────

/// Most key presses in one recorded sequence.
pub const MAX_STROKES: usize = 4;

/// Collects chords while recording a multi-press sequence (`Ctrl-K Ctrl-C`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Strokes(Vec<String>);

impl Strokes {
    /// Add a chord; false when the sequence is already full.
    pub fn push(&mut self, chord: &str) -> bool {
        if self.0.len() >= MAX_STROKES {
            return false;
        }
        self.0.push(chord.to_string());
        true
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn sequence(&self) -> Option<KeySequence> {
        if self.0.is_empty() {
            return None;
        }
        KeySequence::parse(&self.0.join(" ")).ok()
    }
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

    fn facts<'a>(id: &'a str, names: &'a [&'a str], keys: &'a [String]) -> RowFacts<'a> {
        RowFacts { id, names, keys, custom: false, conflicted: false }
    }

    #[test]
    fn every_action_gets_a_sensible_category() {
        for (id, want) in [
            ("tab-3", Category::Tabs),
            ("new-tab", Category::Tabs),
            ("reopen-tab", Category::Tabs),
            ("pin-tab", Category::Tabs),
            ("pane-nav-left", Category::Panes),
            ("split-right", Category::Panes),
            ("close-pane", Category::Panes),
            ("copy", Category::Terminal),
            ("clear", Category::Terminal),
            ("search", Category::Terminal),
            ("zoom-in", Category::View),
            ("scroll-page-up", Category::View),
            ("toggle-fullscreen", Category::View),
            ("settings", Category::Windows),
            ("new-window", Category::Windows),
            ("purrminal-quake", Category::Windows),
            ("purrminal-tab-new-window", Category::Windows),
            ("purrminal-command-palette", Category::Windows),
            ("open-sftp", Category::Connections),
            ("reconnect-tab", Category::Connections),
            ("profile-selector", Category::Connections),
            ("debug-copy-state", Category::Debug),
        ] {
            assert_eq!(category(id), want, "{id}");
        }
        // Every built-in action is reachable through some chip.
        assert!(purrminal_keymap::ACTIONS.iter().all(|(id, _)| Category::ALL.contains(&category(id))));
    }

    #[test]
    fn numbered_actions_get_readable_names() {
        assert_eq!(display_name("tab-7", "Tab {number}"), "Tab 7");
        assert_eq!(display_name("pane-nav-3", "Focus pane {number}"), "Focus pane 3");
        assert_eq!(display_name("new-tab", "New tab"), "New tab");
    }

    #[test]
    fn search_words_all_have_to_hit_in_any_order() {
        let keys = vec!["Ctrl-Shift-T".to_string()];
        let names = ["New tab", "新建标签页"];
        let r = facts("new-tab", &names, &keys);
        assert!(query_matches("", &r));
        assert!(query_matches("new tab", &r));
        assert!(query_matches("tab new", &r));
        assert!(query_matches("NEW-TAB", &r));
        assert!(query_matches("标签", &r));
        assert!(query_matches("ctrl+shift+t", &r), "bindings are searchable, with + or -");
        assert!(query_matches("tabs", &r), "category counts");
        assert!(!query_matches("new window", &r));
    }

    #[test]
    fn filters_combine_with_the_query() {
        let keys = vec![];
        let mut r = facts("close-pane", &["Close focused pane"], &keys);
        assert!(listed(Filter::Category(Category::Panes), "close", &r));
        assert!(!listed(Filter::Category(Category::Tabs), "close", &r));
        assert!(!listed(Filter::Custom, "", &r));
        r.custom = true;
        assert!(listed(Filter::Custom, "", &r));
        assert!(!listed(Filter::Conflicts, "", &r));
        r.conflicted = true;
        assert!(listed(Filter::Conflicts, "pane", &r));
        assert!(!listed(Filter::Conflicts, "zzz", &r));
    }

    #[test]
    fn strokes_build_a_sequence_up_to_the_limit() {
        let mut s = Strokes::default();
        assert!(s.sequence().is_none());
        assert!(s.push("Ctrl-K"));
        assert_eq!(s.sequence(), Some(seq("Ctrl-K")));
        assert!(s.push("Ctrl-C"));
        assert_eq!(s.sequence(), Some(seq("Ctrl-K Ctrl-C")));
        assert!(s.push("A") && s.push("B"));
        assert!(!s.push("C"), "limit is {MAX_STROKES}");
        assert_eq!(s.len(), MAX_STROKES);
    }

    #[test]
    fn a_recorded_sequence_clashes_with_its_first_press() {
        let k = km(&[("leader", "Ctrl-K")]);
        let c = clashes(&k, "x", &seq("Ctrl-K Ctrl-C"));
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].kind, ClashKind::ShadowedBy);
    }
}
