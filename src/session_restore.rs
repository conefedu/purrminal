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
    /// Screen position and size when saved; absent in older files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry: Option<Geometry>,
    #[serde(default)]
    pub active: usize,
    #[serde(default)]
    pub tabs: Vec<TabState>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Geometry {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Maximized windows restore maximized, with `x/y/w/h` as the unmaximized size.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub maximized: bool,
}

impl Geometry {
    /// Rejects NaN/absurd values from a hand-edited file.
    pub fn sane(self) -> Option<Self> {
        let ok = [self.x, self.y, self.w, self.h].iter().all(|v| v.is_finite() && v.abs() < 100_000.) && self.w >= 1. && self.h >= 1.;
        ok.then_some(self)
    }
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
    fn prune(self, keep: &mut dyn FnMut(&str) -> bool) -> Option<Layout> {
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

/// Maps a surviving target's original position to its position after
/// filtering. A removed target has no mapping, so each caller can keep
/// its existing fallback policy.
pub(crate) struct RestoreIndex {
    target: usize,
    pub(crate) visited: usize,
    pub(crate) kept: usize,
    pub(crate) remapped: Option<usize>,
}

impl RestoreIndex {
    pub(crate) fn new(target: usize) -> Self {
        Self { target, visited: 0, kept: 0, remapped: None }
    }

    pub(crate) fn visit(&mut self, survived: bool) {
        if survived {
            if self.visited == self.target {
                self.remapped = Some(self.kept);
            }
            self.kept += 1;
        }
        self.visited += 1;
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
                let mut index = RestoreIndex::new(t.focused);
                let layout = t.layout.prune(&mut |id| {
                    let survived = keep(id);
                    index.visit(survived);
                    survived
                });
                skipped += index.visited - index.kept;
                match layout {
                    Some(layout) => {
                        let focused = index.remapped.unwrap_or_else(|| t.focused.min(index.kept - 1));
                        tabs.push(TabState { layout, focused, ..t });
                    }
                    None => {
                        if i < w.active {
                            active = active.saturating_sub(1);
                        }
                    }
                }
            }
            if !tabs.is_empty() {
                let active = active.min(tabs.len() - 1);
                windows.push(WindowState { geometry: w.geometry.and_then(Geometry::sane), active, tabs });
            }
        }
        (SessionFile { version: VERSION, windows }, skipped)
    }

    pub fn pane_count(&self) -> usize {
        self.windows.iter().flat_map(|w| &w.tabs).map(|t| t.layout.leaves().len()).sum()
    }

    #[cfg(test)]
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

#[derive(Debug, PartialEq)]
pub enum CheckpointRead {
    Missing,
    Compatible(SessionFile),
    Rejected,
}

pub fn inspect(path: &Path) -> CheckpointRead {
    use std::io::ErrorKind::NotFound;
    // A session must be a regular file. Do not try reading a pipe or device,
    // particularly when an explicit profile would otherwise open immediately.
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => std::fs::read_to_string(path).ok()
            .and_then(|text| SessionFile::parse(&text))
            .map_or(CheckpointRead::Rejected, CheckpointRead::Compatible),
        Err(err) if err.kind() == NotFound
            && std::fs::symlink_metadata(path).is_err_and(|err| err.kind() == NotFound) =>
        {
            CheckpointRead::Missing
        }
        _ => CheckpointRead::Rejected,
    }
}

/// Atomically replace the layout with a complete snapshot.
pub fn save(path: &Path, file: &SessionFile) -> std::io::Result<()> {
    crate::state_file::replace(path, file.serialize().as_bytes())
}

pub fn enabled() -> bool {
    std::env::var_os(ENV_DISABLE).is_none_or(|v| v.is_empty() || v == "0")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspection_distinguishes_absent_compatible_and_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.toml");
        assert_eq!(inspect(&path), CheckpointRead::Missing);
        let expected = sample();
        save(&path, &expected).unwrap();
        assert_eq!(inspect(&path), CheckpointRead::Compatible(expected));
        for text in [b"version = 700\n".as_slice(), b"version = 1\nwindows = [", b"\xffnot toml"] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(inspect(&path), CheckpointRead::Rejected);
            assert_eq!(std::fs::read(&path).unwrap(), text);
        }
        assert_eq!(inspect(dir.path()), CheckpointRead::Rejected);
    }

    #[cfg(unix)]
    #[test]
    fn dangling_checkpoint_symlink_is_not_an_absent_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.toml");
        std::os::unix::fs::symlink(dir.path().join("missing"), &path).unwrap();
        assert_eq!(inspect(&path), CheckpointRead::Rejected);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn checkpoint_refuses_fifo_without_opening_it() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.fifo");
        let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // Safety: c_path is NUL-terminated and stays live across the call.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        assert_eq!(inspect(&path), CheckpointRead::Rejected);
    }

    fn split(a: Layout, b: Layout) -> Layout {
        Layout::Split { axis: "row".into(), ratio: 0.5, first: Box::new(a), second: Box::new(b) }
    }

    fn sample() -> SessionFile {
        SessionFile {
            version: VERSION,
            windows: vec![WindowState {
                geometry: Some(Geometry { x: 40., y: 60., w: 900., h: 600., maximized: false }),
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
    fn prune_preserves_a_surviving_leaf_with_a_duplicate_profile() {
        let work = Layout::leaf("local:same", Some("/work".into()));
        let logs = Layout::leaf("local:same", Some("/logs".into()));
        let file = SessionFile {
            version: VERSION,
            windows: vec![WindowState {
                tabs: vec![TabState {
                    name: None, pinned: false, focused: 1,
                    layout: split(Layout::leaf("local:deleted", None), split(work, logs)),
                }],
                ..WindowState::default()
            }],
        };
        let (restored, skipped) = file.restorable(&|id| id == "local:same");
        let tab = &restored.windows[0].tabs[0];
        assert_eq!(skipped, 1);
        assert_eq!(tab.focused, 0);
        assert_eq!(tab.layout.leaves(), vec![("local:same", Some("/work")), ("local:same", Some("/logs"))]);
    }

    #[test]
    fn restore_index_maps_only_the_original_survivor_exhaustively() {
        for len in 1..=6 {
            for mask in 0..(1 << len) {
                let survivors: Vec<usize> = (0..len).filter(|i| mask & (1 << i) != 0).collect();
                for target in 0..=len {
                    let mut index = RestoreIndex::new(target);
                    for i in 0..len {
                        index.visit(mask & (1 << i) != 0);
                    }
                    assert_eq!(index.visited, len);
                    assert_eq!(index.kept, survivors.len());
                    assert_eq!(index.remapped, survivors.iter().position(|i| *i == target));
                }
            }
        }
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
        assert_eq!(inspect(&path), CheckpointRead::Compatible(sample()));
        assert!(!path.with_extension("toml.tmp").exists());
    }

    #[test]
    fn geometry_round_trips_and_old_files_without_it_still_load() {
        let s = sample();
        let back = SessionFile::parse(&s.serialize()).unwrap();
        assert_eq!(back.windows[0].geometry, s.windows[0].geometry);
        let old = "version = 1\n[[windows]]\nactive = 0\n[[windows.tabs]]\n[windows.tabs.layout]\nkind = \"leaf\"\nprofile = \"local:a\"\n";
        let f = SessionFile::parse(old).unwrap();
        assert_eq!(f.windows[0].geometry, None);
    }

    #[test]
    fn insane_geometry_is_dropped_on_restore() {
        let mut s = sample();
        s.windows[0].geometry = Some(Geometry { x: f32::NAN, y: 0., w: 10., h: 10., maximized: false });
        let (clean, _) = s.restorable(&|_| true);
        assert_eq!(clean.windows[0].geometry, None);
        let g = Geometry { x: 0., y: 0., w: 0., h: 10., maximized: false };
        assert_eq!(g.sane(), None);
    }
}
