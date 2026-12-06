//! Tabby's built-in keymaps per platform (generated table in `defaults_data.rs`).
use crate::{KeySequence, Keymap};

mod data {
    include!("defaults_data.rs");
}

/// Every known hotkey action as `(id, human description)`.
pub static ACTIONS: &[(&str, &str)] = data::ACTION_LIST;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Linux,
    MacOS,
    Windows,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::MacOS
        } else if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Linux
        }
    }
}

/// Tabby's default bindings for `platform`. Actions that Tabby leaves
/// unbound (`[]`) are present with an empty list.
pub fn default_keymap(platform: Platform) -> Keymap {
    let table = match platform {
        Platform::Linux => data::LINUX,
        Platform::MacOS => data::MACOS,
        Platform::Windows => data::WINDOWS,
    };
    let mut km = Keymap::new();
    for (action, seqs) in table {
        let parsed = seqs
            .iter()
            .map(|s| KeySequence::from_strokes(s.iter().copied()).expect("built-in hotkey parses"))
            .collect();
        km.set(action, parsed);
    }
    km
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_platform_defaults_parse_and_are_described() {
        for p in [Platform::Linux, Platform::MacOS, Platform::Windows] {
            let km = default_keymap(p);
            assert!(km.bindings.len() > 100);
            for action in km.bindings.keys() {
                assert!(
                    ACTIONS.iter().any(|(id, _)| id == action),
                    "{action} undocumented"
                );
            }
        }
    }

    #[test]
    fn linux_defaults_match_tabby() {
        let km = default_keymap(Platform::Linux);
        assert_eq!(km.get("copy")[0].to_string(), "Ctrl-Shift-C");
        assert_eq!(km.get("paste").len(), 2);
        assert_eq!(km.get("tab-10")[0].to_gpui(), "alt-0");
        assert!(km.get("tab-11").is_empty());
        assert_eq!(km.get("zoom-out")[0].to_gpui(), "ctrl--");
        let mac = default_keymap(Platform::MacOS);
        assert_eq!(mac.get("copy")[0].to_gpui(), "cmd-c");
    }

    #[test]
    fn linux_defaults_have_no_exact_duplicates() {
        let km = default_keymap(Platform::Linux);
        let dups: Vec<_> = km
            .conflicts()
            .into_iter()
            .filter(|c| matches!(c, crate::Conflict::Duplicate { .. }))
            .collect();
        assert!(dups.is_empty(), "{dups:#?}");
    }
}
