//! Session restore: the window/tab/split layout and each local shell's working
//! directory, saved to a small TOML file and replayed on the next launch.
//!
//! Only profile *ids* and directories are written, never profile options, so
//! nothing secret reaches the file. Remote panes (SSH, serial, telnet) are not
//! reconnected automatically; they are pruned from the restored layout.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const VERSION: u32 = 1;
pub const ENV_PATH: &str = "PURRMINAL_SESSION";
pub const ENV_DISABLE: &str = "PURRMINAL_NO_RESTORE";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionFile {
    pub version: u32,
    #[serde(default)]
    pub windows: Vec<WindowState>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    #[serde(default)]
    pub active: usize,
    #[serde(default)]
    pub tabs: Vec<TabState>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TabState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Index of the focused leaf in `layout.leaves()` order.
    #[serde(default)]
    pub focused: usize,
    pub layout: Layout,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Layout {
    Leaf {
        profile: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    Split {
        /// `"row"` (side by side) or `"column"` (stacked).
        axis: String,
        ratio: f32,
        first: Box<Layout>,
        second: Box<Layout>,
    },
}

impl Layout {
    pub fn leaf(profile: impl Into<String>, cwd: Option<String>) -> Self {
        Layout::Leaf { profile: profile.into(), cwd }
    }

    pub fn leaves(&self) -> Vec<(&str, Option<&str>)> {
        let mut out = Vec::new();
        self.walk(&mut out);
        out
    }

    fn walk<'a>(&'a self, out: &mut Vec<(&'a str, Option<&'a str>)>) {
        match self {
            Layout::Leaf { profile, cwd } => out.push((profile, cwd.as_deref())),
            Layout::Split { first, second, .. } => {
                first.walk(out);
                second.walk(out);
            }
        }
    }

    /// Drop leaves `keep` rejects; a split with one surviving side collapses into it.
    pub fn prune(self, keep: &dyn Fn(&str) -> bool) -> Option<Layout> {
        match self {
            Layout::Leaf { ref profile, .. } => keep(profile).then_some(self),
            Layout::Split { axis, ratio, first, second } => match (first.prune(keep), second.prune(keep)) {
                (Some(a), Some(b)) => Some(Layout::Split { axis, ratio: ratio.clamp(0.1, 0.9), first: Box::new(a), second: Box::new(b) }),
                (Some(a), None) | (None, Some(a)) => Some(a),
                (None, None) => None,
            },
        }
    }
}

impl SessionFile {
    pub fn parse(text: &str) -> Option<Self> {
        let file: SessionFile = toml::from_str(text).ok()?;
        (file.version == VERSION).then_some(file)
    }

    pub fn serialize(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }

    /// Prune unrestorable panes and empty tabs/windows; clamp indices.
    /// Returns the cleaned file and how many panes were skipped.
    pub fn restorable(self, keep: &dyn Fn(&str) -> bool) -> (SessionFile, usize) {
        let mut skipped = 0;
        let mut windows = Vec::new();
        for w in self.windows {
            let mut tabs = Vec::new();
            let mut active = w.active;
            for (i, t) in w.tabs.into_iter().enumerate() {
                let before = t.layout.leaves().len();
                match t.layout.prune(keep) {
                    Some(layout) => {
                        skipped += before - layout.leaves().len();
                        let focused = t.focused.min(layout.leaves().len() - 1);
                        tabs.push(TabState { layout, focused, ..t });
                    }
                    None => {
                        skipped += before;
                        if i < w.active {
                            active = active.saturating_sub(1);
                        }
                    }
                }
            }
            if !tabs.is_empty() {
                let active = active.min(tabs.len() - 1);
                windows.push(WindowState { active, tabs });
            }
        }
        (SessionFile { version: VERSION, windows }, skipped)
    }

    pub fn pane_count(&self) -> usize {
        self.windows.iter().flat_map(|w| &w.tabs).map(|t| t.layout.leaves().len()).sum()
    }

    pub fn tab_count(&self) -> usize {
        self.windows.iter().map(|w| w.tabs.len()).sum()
    }
}

pub fn default_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(ENV_PATH) {
        return Some(PathBuf::from(p));
    }
    Some(dirs::state_dir().or_else(dirs::data_local_dir)?.join("purrminal").join("session.toml"))
}

pub fn load(path: &Path) -> Option<SessionFile> {
    SessionFile::parse(&std::fs::read_to_string(path).ok()?)
}

/// Atomic write (temp file + rename) so a crash never leaves half a session.
pub fn save(path: &Path, file: &SessionFile) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, file.serialize())?;
    std::fs::rename(tmp, path)
}

pub fn enabled() -> bool {
    std::env::var_os(ENV_DISABLE).is_none_or(|v| v.is_empty() || v == "0")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(a: Layout, b: Layout) -> Layout {
        Layout::Split { axis: "row".into(), ratio: 0.5, first: Box::new(a), second: Box::new(b) }
    }

    fn sample() -> SessionFile {
        SessionFile {
            version: VERSION,
            windows: vec![WindowState {
                active: 2,
                tabs: vec![
                    TabState { name: Some("build".into()), pinned: true, focused: 1,
                        layout: split(Layout::leaf("local:a", Some("/tmp".into())), Layout::leaf("ssh:x", None)) },
                    TabState { name: None, pinned: false, focused: 0, layout: Layout::leaf("ssh:y", None) },
                    TabState { name: None, pinned: false, focused: 0, layout: Layout::leaf("local:b", Some("/srv/日志".into())) },
                ],
            }],
        }
    }

    #[test]
    fn round_trips_through_toml() {
        let s = sample();
        let text = s.serialize();
        assert!(text.contains("kind = \"split\""), "{text}");
        assert_eq!(SessionFile::parse(&text), Some(s));
    }

    #[test]
    fn rejects_other_versions_and_garbage() {
        assert_eq!(SessionFile::parse("version = 99\n"), None);
        assert_eq!(SessionFile::parse("not toml ["), None);
        assert_eq!(SessionFile::parse("version = 1\n").unwrap().windows.len(), 0);
    }

    #[test]
    fn prunes_remote_panes_collapses_splits_and_fixes_indices() {
        let (clean, skipped) = sample().restorable(&|id| id.starts_with("local:"));
        assert_eq!(skipped, 2);
        let w = &clean.windows[0];
        assert_eq!(w.tabs.len(), 2);
        // The split collapsed to its surviving local leaf; focus clamped.
        assert_eq!(w.tabs[0].layout, Layout::leaf("local:a", Some("/tmp".into())));
        assert_eq!(w.tabs[0].focused, 0);
        assert!(w.tabs[0].pinned);
        // The active tab (index 2) shifted left past the removed remote tab.
        assert_eq!(w.active, 1);
        assert_eq!(clean.tab_count(), 2);
        assert_eq!(clean.pane_count(), 2);
    }

    #[test]
    fn nothing_restorable_means_no_windows() {
        let (clean, skipped) = sample().restorable(&|_| false);
        assert!(clean.windows.is_empty());
        assert_eq!(skipped, 4);
    }

    #[test]
    fn save_is_atomic_and_loadable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("session.toml");
        save(&path, &sample()).unwrap();
        assert_eq!(load(&path), Some(sample()));
        assert!(!path.with_extension("toml.tmp").exists());
    }
}
