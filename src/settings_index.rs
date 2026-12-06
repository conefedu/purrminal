//! Search index for Settings: every row in the Settings page is listed here with
//! its section, a stable key (the row id the view highlights), label, hint and
//! extra search terms. Pure data plus matching, unit-tested without GPUI.

use crate::i18n::Locale;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Appearance,
    Terminal,
    ColorScheme,
    Profiles,
    Hotkeys,
    Language,
    Problems,
    About,
}

impl Section {
    pub const ALL: [Section; 8] = [
        Section::Appearance,
        Section::Terminal,
        Section::ColorScheme,
        Section::Profiles,
        Section::Hotkeys,
        Section::Language,
        Section::Problems,
        Section::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Section::Appearance => "Appearance",
            Section::ColorScheme => "Color scheme",
            Section::Profiles => "Profiles & connections",
            Section::Hotkeys => "Hotkeys",
            Section::Problems => "Problems",
            Section::Terminal => "Terminal",
            Section::Language => "Language",
            Section::About => "About",
        }
    }

    /// Short plate code shown in the nav rail and section header.
    pub fn code(self) -> &'static str {
        match self {
            Section::Appearance => "APR",
            Section::Terminal => "TRM",
            Section::ColorScheme => "CLR",
            Section::Profiles => "PRF",
            Section::Hotkeys => "KEY",
            Section::Language => "LNG",
            Section::Problems => "CHK",
            Section::About => "ABT",
        }
    }

    pub fn index(self) -> usize {
        Section::ALL.iter().position(|s| *s == self).unwrap_or(0) + 1
    }

    pub fn summary(self) -> &'static str {
        match self {
            Section::Appearance => "Interface theme, type, window and motion.",
            Section::Terminal => "Paste safety, bell, selection and scrollback.",
            Section::ColorScheme => "The terminal palette for dark and light modes.",
            Section::Profiles => "Local shells, SSH, serial and telnet targets.",
            Section::Hotkeys => "Every bound action and its key chords.",
            Section::Language => "Interface language for menus and settings.",
            Section::Problems => "Validation results for the loaded configuration.",
            Section::About => "Version, license, credits and first-run setup.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub section: Section,
    pub key: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub terms: &'static str,
}

const fn e(section: Section, key: &'static str, label: &'static str, hint: &'static str, terms: &'static str) -> Entry {
    Entry { section, key, label, hint, terms }
}

use Section as S;

/// Every searchable Settings row. Hotkey actions are appended at query time.
pub static ENTRIES: &[Entry] = &[
    e(S::Appearance, "ui-theme", "Interface theme", "Chrome colors for panels, tabs and the status bar", "theme color colour graphite vellum ember halcyon dark light ui 主题"),
    e(S::Appearance, "tabs", "Tabs location", "Where the tab bar is shown", "tab bar top bottom left right"),
    e(S::Appearance, "font", "Font", "Monospace family used by terminals", "typeface family mono 字体"),
    e(S::Appearance, "font-size", "Font size", "Terminal font size in points", "zoom text size pt"),
    e(S::Appearance, "opacity", "Window opacity", "Background opacity, 0.3 – 1.0", "transparency alpha translucent"),
    e(S::Appearance, "cursor", "Cursor", "Cursor shape", "block beam underline caret"),
    e(S::Appearance, "blink", "Blinking cursor", "Blink the cursor while focused", "blink flash"),
    e(S::Appearance, "cursor-motion", "Cursor motion", "Fade the blink, or glide between cells", "smooth glide animation"),
    e(S::Appearance, "reduced-motion", "Reduce motion", "Make every animation an instant change", "animation accessibility a11y motion transitions 动画"),
    e(S::Terminal, "multiline-paste", "Multiline paste", "Pasting multiple lines may run commands in the focused pane.", "paste clipboard warn confirm"),
    e(S::Terminal, "cos", "Copy on select", "Copy the selection to the clipboard on release", "clipboard selection"),
    e(S::Terminal, "bell", "Bell", "Terminal bell", "beep audible visual alert"),
    e(S::Terminal, "scrollback", "Scrollback", "Lines kept per new terminal", "history buffer lines"),
    e(S::ColorScheme, "mode", "Mode", "Which scheme the list below edits", "dark light auto appearance"),
    e(S::ColorScheme, "scheme", "Terminal scheme", "Pick the ANSI palette for terminals", "palette colors ansi theme solarized dracula"),
    e(S::Profiles, "add-local-profile", "Add local profile", "A local terminal only", "new shell create"),
    e(S::Profiles, "tabby-yaml-preview", "Preview Tabby YAML", "Inspect a Tabby configuration before importing", "import tabby yaml migrate"),
    e(S::Profiles, "default-profile", "Default profile", "Profile opened in new tabs", "default startup ssh serial telnet"),
    e(S::Language, "interface-language", "Interface language", "English or Simplified Chinese", "language locale chinese english 中文 语言"),
    e(S::About, "about-version", "Version", "Build and license information", "about version license credits"),
    e(S::About, "run-onboarding", "Run first-run setup", "Pick a theme and font, import Tabby", "onboarding setup welcome wizard import"),
];

/// A single search hit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub section: Section,
    pub key: String,
    pub label: String,
    pub hint: String,
    pub score: u32,
}

fn tokens(q: &str) -> Vec<String> {
    q.split_whitespace().map(|t| t.to_lowercase()).collect()
}

/// Score one row; `None` when any query token is missing.
pub fn score(tokens: &[String], label: &str, haystack: &str) -> Option<u32> {
    if tokens.is_empty() {
        return None;
    }
    let label = label.to_lowercase();
    let hay = haystack.to_lowercase();
    let mut total = 0;
    for t in tokens {
        let s = if label.starts_with(t.as_str()) {
            30
        } else if label.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(t.as_str())) {
            20
        } else if label.contains(t.as_str()) {
            12
        } else if hay.contains(t.as_str()) {
            4
        } else {
            return None;
        };
        total += s;
    }
    Some(total)
}

/// Search the static rows plus the given hotkey actions (id, description).
/// Results are sorted by score, then by section order, then by label.
pub fn search(query: &str, locale: Locale, actions: &[(&str, &str)]) -> Vec<Hit> {
    let toks = tokens(query);
    if toks.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    let mut push = |section: Section, key: &str, label: &str, hint: &str, terms: &str| {
        let local_label = locale.text(label);
        let local_hint = locale.text(hint);
        let hay = format!("{label} {hint} {terms} {local_label} {local_hint} {}", locale.text(section.label()));
        let best = score(&toks, label, &hay).max(score(&toks, local_label, &hay));
        if let Some(score) = best {
            hits.push(Hit { section, key: key.into(), label: local_label.into(), hint: local_hint.into(), score });
        }
    };
    for e in ENTRIES {
        push(e.section, e.key, e.label, e.hint, e.terms);
    }
    for (id, desc) in actions {
        push(Section::Hotkeys, id, desc, "Hotkey", id);
    }
    hits.sort_by(|a, b| b.score.cmp(&a.score)
        .then(a.section.index().cmp(&b.section.index()))
        .then(a.label.cmp(&b.label)));
    hits
}

/// Match counts per section, in `Section::ALL` order.
pub fn counts(hits: &[Hit]) -> [usize; 8] {
    let mut out = [0; 8];
    for h in hits {
        out[h.section.index() - 1] += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{counts, search, Section, ENTRIES};
    use crate::i18n::Locale;

    #[test]
    fn keys_are_unique_and_every_section_but_problems_is_searchable() {
        let mut keys: Vec<_> = ENTRIES.iter().map(|e| e.key).collect();
        keys.sort();
        let n = keys.len();
        keys.dedup();
        assert_eq!(n, keys.len());
        for s in Section::ALL {
            if s != Section::Problems && s != Section::Hotkeys {
                assert!(ENTRIES.iter().any(|e| e.section == s), "{s:?}");
            }
        }
    }

    #[test]
    fn label_prefix_outranks_term_matches() {
        let hits = search("theme", Locale::English, &[]);
        assert_eq!(hits[0].key, "ui-theme");
        let hits = search("cur", Locale::English, &[]);
        assert!(hits.iter().take(3).all(|h| h.key.starts_with("cursor") || h.key == "blink" || h.key == "cursor-motion"));
    }

    #[test]
    fn all_tokens_must_match_and_blank_query_is_empty() {
        assert!(search("   ", Locale::English, &[]).is_empty());
        assert!(search("font zzz", Locale::English, &[]).is_empty());
        let hits = search("font size", Locale::English, &[]);
        assert_eq!(hits[0].key, "font-size");
    }

    #[test]
    fn hotkeys_and_chinese_terms_are_found() {
        let hits = search("split", Locale::English, &[("split-right", "Split right"), ("copy", "Copy")]);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].section, Section::Hotkeys);
        let zh = search("动画", Locale::SimplifiedChinese, &[]);
        assert_eq!(zh[0].key, "reduced-motion");
        let c = counts(&search("tabby", Locale::English, &[]));
        assert_eq!(c[Section::Profiles.index() - 1], 1);
        assert_eq!(c[Section::About.index() - 1], 1);
    }
}
