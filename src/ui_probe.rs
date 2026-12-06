//! Scripted UI checks: with `PURRMINAL_UI_PROBE=<file>`, the focused window
//! writes a small TOML description of its interactive state after each
//! render that changed it. `tools/check-interaction.sh` drives the app with
//! xdotool and asserts against this file. Nothing is written otherwise.

use serde::Serialize;

pub const ENV: &str = "PURRMINAL_UI_PROBE";

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Probe {
    pub flavor: String,
    pub active_tab: Option<usize>,
    pub tabs: Vec<ProbeTab>,
    pub palette: Option<ProbePalette>,
    pub settings: Option<String>,
    pub recording_hotkey: bool,
    /// Actions the keybinding being recorded clashes with.
    pub hotkey_clashes: Vec<String>,
    /// Effective custom bindings, `action=Ctrl-Shift-X` (empty = unbound).
    pub hotkey_overrides: Vec<String>,
    pub menu_open: bool,
    pub renaming: bool,
    pub toasts: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ProbeTab {
    pub title: String,
    pub pinned: bool,
    pub panes: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ProbePalette {
    pub query: String,
    pub scope: Option<String>,
    pub selected: Option<String>,
    pub total: usize,
    /// First results, in order.
    pub results: Vec<String>,
}

/// Where to write, if probing is on.
pub fn path() -> Option<std::path::PathBuf> {
    static PATH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    PATH.get_or_init(|| std::env::var_os(ENV).filter(|v| !v.is_empty()).map(Into::into)).clone()
}

impl Probe {
    pub fn to_toml(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }

    /// Atomically replace the probe file.
    pub fn write(text: &str, path: &std::path::Path) {
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_serializes_to_parseable_toml() {
        let p = Probe {
            flavor: "normal".into(),
            active_tab: Some(1),
            tabs: vec![
                ProbeTab { title: "zsh".into(), pinned: true, panes: 1 },
                ProbeTab { title: "ops \"prod\"".into(), pinned: false, panes: 2 },
            ],
            palette: Some(ProbePalette {
                query: "spl".into(),
                scope: None,
                selected: Some("Split right".into()),
                total: 2,
                results: vec!["Split right".into(), "Split down".into()],
            }),
            settings: None,
            recording_hotkey: false,
            hotkey_clashes: vec![],
            hotkey_overrides: vec!["clear=Ctrl-Alt-K".into()],
            menu_open: false,
            renaming: false,
            toasts: vec!["Tab moved here".into()],
        };
        let text = p.to_toml();
        let v: toml::Value = toml::from_str(&text).unwrap();
        assert_eq!(v["active_tab"].as_integer(), Some(1));
        assert_eq!(v["tabs"][1]["title"].as_str(), Some("ops \"prod\""));
        assert_eq!(v["palette"]["results"][0].as_str(), Some("Split right"));
        assert!(v.get("settings").is_none(), "None fields are omitted");
    }
}
