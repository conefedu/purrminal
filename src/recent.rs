//! Most-recently-opened profiles ("recent hosts") for the command palette.
//! Stored as a tiny tab-separated file next to other per-user state; never holds
//! secrets — only the profile id, its display name and a timestamp.

use std::{
    cell::RefCell, collections::HashMap, path::{Path, PathBuf}, rc::Rc,
};
use std::time::{SystemTime, UNIX_EPOCH};

pub const LIMIT: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub profile_id: String,
    pub name: String,
    /// Unix seconds.
    pub at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recent {
    entries: Vec<Entry>,
}

/// One command-palette history per path within a running app. An already
/// open palette owns its item snapshot and is not reordered by later opens.
#[derive(Default)]
pub(crate) struct PaletteRecentStore(HashMap<Option<PathBuf>, Rc<RefCell<Recent>>>);

impl gpui::Global for PaletteRecentStore {}

impl PaletteRecentStore {
    pub(crate) fn shared(&mut self, path: Option<&Path>) -> Rc<RefCell<Recent>> {
        self.0
            .entry(path.map(Path::to_path_buf))
            .or_insert_with_key(|path| Rc::new(RefCell::new(
                path.as_deref().map(Recent::load).unwrap_or_default(),
            )))
            .clone()
    }
}

fn clean(s: &str) -> String {
    s.chars().map(|c| if c == '\t' || c == '\n' || c == '\r' { ' ' } else { c }).collect()
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Recent {
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Record an open: move to front, dedupe by id, cap at [`LIMIT`].
    pub fn touch(&mut self, profile_id: &str, name: &str, at: u64) {
        self.entries.retain(|e| e.profile_id != profile_id);
        self.entries.insert(0, Entry { profile_id: clean(profile_id), name: clean(name), at });
        self.entries.truncate(LIMIT);
    }

    pub fn parse(text: &str) -> Self {
        let mut r = Recent::default();
        for line in text.lines() {
            let mut parts = line.splitn(3, '\t');
            let (Some(at), Some(id), Some(name)) = (parts.next(), parts.next(), parts.next()) else { continue };
            let Ok(at) = at.parse() else { continue };
            if id.is_empty() || r.entries.iter().any(|e| e.profile_id == id) {
                continue;
            }
            r.entries.push(Entry { profile_id: id.to_owned(), name: name.to_owned(), at });
            if r.entries.len() == LIMIT {
                break;
            }
        }
        r
    }

    pub fn serialize(&self) -> String {
        self.entries.iter().map(|e| format!("{}\t{}\t{}\n", e.at, e.profile_id, e.name)).collect()
    }

    pub fn default_path() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("PURRMINAL_RECENT") {
            return Some(PathBuf::from(p));
        }
        dirs::state_dir().or_else(dirs::data_local_dir).map(|d| d.join("purrminal").join("recent.tsv"))
    }

    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path).map(|t| Self::parse(&t)).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        crate::state_file::replace(path, self.serialize().as_bytes())
    }
}

/// "just now", "5 min ago", "3 h ago", "2 d ago".
pub fn relative(at: u64, now: u64) -> String {
    let s = now.saturating_sub(at);
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86_399 => format!("{} h ago", s / 3600),
        _ => format!("{} d ago", s / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_handles_share_opens_in_order_but_not_across_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recent.tsv");
        let other_path = dir.path().join("other.tsv");
        std::fs::write(&path, b"4\tseed\tSeed\n").unwrap();
        let mut store = PaletteRecentStore::default();
        let left = store.shared(Some(&path));
        assert_eq!(left.borrow().entries()[0].profile_id, "seed");
        let right = store.shared(Some(&path));
        let other = store.shared(Some(&other_path));
        assert!(Rc::ptr_eq(&left, &right));
        assert!(!Rc::ptr_eq(&left, &other));
        left.borrow_mut().touch("left", "Left", 5);
        right.borrow_mut().touch("right", "Right", 5);
        for handle in [&left, &right] {
            let recent = handle.borrow();
            let ids: Vec<_> = recent.entries().iter().map(|e| e.profile_id.as_str()).collect();
            assert_eq!(ids, ["right", "left", "seed"]);
        }
        assert!(other.borrow().entries().is_empty());
        assert_eq!(Recent::load(&path).entries().len(), 1);
    }

    #[test]
    fn touch_dedupes_moves_to_front_and_caps() {
        let mut r = Recent::default();
        r.touch("a", "A", 1);
        r.touch("b", "B", 2);
        r.touch("a", "A2", 3);
        assert_eq!(r.entries().iter().map(|e| e.profile_id.as_str()).collect::<Vec<_>>(), vec!["a", "b"]);
        assert_eq!(r.entries()[0].name, "A2");
        for i in 0..20 {
            r.touch(&format!("p{i}"), "x", 10 + i);
        }
        assert_eq!(r.entries().len(), LIMIT);
        assert_eq!(r.entries()[0].profile_id, "p19");
    }

    #[test]
    fn round_trips_and_tolerates_garbage() {
        let mut r = Recent::default();
        r.touch("ssh:prod", "prod\tdb", 100);
        r.touch("local:demo", "Local shell", 200);
        let text = r.serialize();
        assert_eq!(Recent::parse(&text), r);
        assert_eq!(r.entries()[1].name, "prod db");
        let messy = format!("garbage\nnan\tx\ty\n{text}1\t\tempty-id\n");
        assert_eq!(Recent::parse(&messy), r);
    }

    #[test]
    fn save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("recent.tsv");
        let mut r = Recent::default();
        r.touch("x", "X", 5);
        r.save(&path).unwrap();
        assert_eq!(Recent::load(&path), r);
        assert_eq!(Recent::load(&dir.path().join("missing")), Recent::default());
    }

    #[test]
    fn relative_times() {
        assert_eq!(relative(100, 130), "just now");
        assert_eq!(relative(0, 300), "5 min ago");
        assert_eq!(relative(0, 7200), "2 h ago");
        assert_eq!(relative(0, 3 * 86_400), "3 d ago");
        assert_eq!(relative(500, 100), "just now");
    }
}
