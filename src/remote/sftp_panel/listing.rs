//! A directory snapshot, separate from the GPUI viewport. File actions use an
//! index in the server's listing, never an index in the filtered/scrolling list.
use std::ops::Range;

use purrminal_remote::humanize;
use purrminal_sftp::{Entry, EntryKind};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Row { Parent, File(usize) }

#[derive(Default)]
pub(super) struct Listing {
    entries: Vec<Entry>,
    non_hidden: Vec<usize>,
    show_hidden: bool,
    selected: Option<usize>,
    generation: u64,
}

impl Listing {
    pub fn replace(&mut self, entries: Vec<Entry>, reselect: Option<&str>) {
        self.entries = entries;
        self.non_hidden.clear();
        self.non_hidden.extend(self.entries.iter().enumerate()
            .filter_map(|(i, e)| (!e.name.starts_with('.')).then_some(i)));
        self.generation = self.generation.wrapping_add(1);
        // Prefer the requested name after a file operation, then the nearest
        // visible predecessor at the old directory index, then the first row.
        self.selected = reselect.and_then(|name| self.entries.iter().position(|e| e.name == name))
            .or_else(|| self.selected.and_then(|i| {
                if self.show_hidden {
                    self.entries.len().checked_sub(1).map(|last| i.min(last))
                } else {
                    let end = self.non_hidden.partition_point(|&v| v <= i);
                    end.checked_sub(1).map(|pos| self.non_hidden[pos])
                }
            })).or_else(|| self.file_at(0));
    }

    pub fn generation(&self) -> u64 { self.generation }
    pub fn visible_len(&self) -> usize { if self.show_hidden { self.entries.len() } else { self.non_hidden.len() } }
    pub fn hidden_len(&self) -> usize { self.entries.len() - self.visible_len() }
    pub fn get(&self, index: usize) -> Option<&Entry> { self.entries.get(index) }
    pub fn names(&self) -> impl Iterator<Item = &str> { self.entries.iter().map(|e| e.name.as_str()) }

    fn file_at(&self, position: usize) -> Option<usize> {
        if self.show_hidden { (position < self.entries.len()).then_some(position) }
        else { self.non_hidden.get(position).copied() }
    }

    fn position(&self, index: usize) -> Option<usize> {
        if self.show_hidden { (index < self.entries.len()).then_some(index) }
        else { self.non_hidden.binary_search(&index).ok() }
    }

    pub fn rows(&self, range: Range<usize>, parent: bool) -> impl Iterator<Item = Row> + '_ {
        let offset = usize::from(parent);
        (range.start..range.end.min(self.visible_len() + offset)).map(move |position| {
            if position < offset { Row::Parent } else {
                Row::File(if self.show_hidden { position - offset } else { self.non_hidden[position - offset] })
            }
        })
    }

    pub fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.generation = self.generation.wrapping_add(1);
    }

    fn visible_file(&self, i: usize) -> bool {
        self.get(i).is_some_and(|e| self.show_hidden || !e.name.starts_with('.'))
    }

    pub fn selected(&self) -> Option<usize> {
        // Remember a temporarily filtered selection, but do not operate on a
        // hidden file. Showing it again restores the same selection.
        self.selected.filter(|&i| self.visible_file(i))
    }

    pub fn select(&mut self, generation: u64, index: usize) -> bool {
        if self.generation != generation || !self.visible_file(index) { return false; }
        self.selected = Some(index);
        true
    }

    /// Wrap among files only; `..` is clickable but not a keyboard file target.
    /// Return the virtual row coordinate (including `..`) for scroll-to-item.
    pub fn step(&mut self, down: bool, parent: bool) -> Option<usize> {
        let n = self.visible_len();
        if n == 0 { return None; }
        let current = self.selected.and_then(|i| self.position(i));
        // Match the former `p = position.unwrap_or(-1)` behaviour.
        let next = match (down, current) {
            (true, None) => 0,
            (false, None) => n.saturating_sub(2),
            (true, Some(p)) => if p + 1 == n { 0 } else { p + 1 },
            (false, Some(0)) => n - 1,
            (false, Some(p)) => p - 1,
        };
        self.selected = self.file_at(next);
        Some(next + usize::from(parent))
    }
}

pub(super) fn labels(e: &Entry) -> (String, String) {
    (humanize::mode(e.mode, e.is_dir(), e.kind == EntryKind::Symlink),
     if e.is_dir() { "—".into() } else { humanize::bytes(e.size) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(i: usize, name: &str) -> Entry {
        Entry {
            name: name.into(), path: format!("/example/{name}"),
            kind: match i % 9 { 0 => EntryKind::Directory, 1 => EntryKind::Symlink, _ => EntryKind::File },
            mode: if i % 9 == 0 { 0o40755 } else { 0o100644 },
            size: i as u64 * 1123, modified: None,
        }
    }

    #[test]
    fn requested_ranges_match_eager_rows_with_hidden_names_and_parent_at_every_boundary() {
        let mut files = Listing::default();
        for n in [0, 1, 2, 13, 40] {
            files.replace((0..n).map(|i| entry(i, if i % 3 == 0 { ".dot" } else { "文" })).collect(), None);
            for _ in 0..2 {
                for parent in [false, true] {
                    let all: Vec<Row> = parent.then_some(Row::Parent).into_iter().chain(
                        files.entries.iter().enumerate().filter(|(_, e)| files.show_hidden || !e.name.starts_with('.'))
                            .map(|(i, _)| Row::File(i))).collect();
                    assert_eq!(files.visible_len(), all.len() - usize::from(parent));
                    assert_eq!(files.hidden_len(), n - files.visible_len());
                    for start in 0..=n+2 {
                        for end in start..=n+2 {
                            let expected = all.iter().skip(start).take(end-start).copied().collect::<Vec<_>>();
                            assert_eq!(files.rows(start..end, parent).collect::<Vec<_>>(), expected);
                        }
                    }
                }
                files.toggle_hidden();
            }
        }
    }

    #[test]
    fn keyboard_wraps_files_and_reports_actual_scrolling_position_including_parent() {
        let mut files = Listing::default();
        assert_eq!(files.step(false, true), None);
        files.replace([".kept", "alpha", ".second", "beta", "gamma"].iter().enumerate()
            .map(|(i, n)| entry(i, n)).collect(), None);
        let mut kernel_selection = files.selected();
        for parent in [true, false] {
            for _ in 0..2 {
                let visible = files.entries.iter().enumerate()
                    .filter_map(|(i, e)| (files.show_hidden || !e.name.starts_with('.')).then_some(i)).collect::<Vec<_>>();
                for down in [true, false, false, false, true, true, true, true, false] {
                    let old_pos = kernel_selection.and_then(|i| visible.iter().position(|v| *v == i))
                        .map_or(-1, |p| p as isize);
                    let new_pos = (old_pos + if down { 1 } else { -1 }).rem_euclid(visible.len() as isize) as usize;
                    let next = visible[new_pos];
                    assert_eq!(files.step(down, parent), Some(new_pos + usize::from(parent)));
                    assert_eq!(files.selected(), Some(next));
                    kernel_selection = Some(next);
                }
                files.toggle_hidden();
            }
        }
    }

    #[test]
    fn hidden_targets_and_clicks_from_a_replaced_directory_cannot_be_activated() {
        let mut files = Listing::default();
        files.replace(vec![entry(0, "quoted ‘文件’"), entry(1, ".hidden")], None);
        let initial = files.generation();
        assert!(!files.select(initial, 1));
        files.toggle_hidden();
        assert!(!files.select(initial, 0));
        assert!(files.select(files.generation(), 1));
        files.toggle_hidden();
        assert_eq!(files.selected(), None);
        files.toggle_hidden();
        assert_eq!(files.selected(), Some(1));
        let old = files.generation();
        files.replace(vec![entry(0, "different"), entry(1, "new occupant")], None);
        assert!(!files.select(old, 1));
        assert!(!files.select(files.generation(), 2));
        assert!(files.select(files.generation(), 0));
        files.replace(vec![], None);
        assert_eq!(files.selected(), None);
        assert_eq!(files.rows(0..usize::MAX, true).collect::<Vec<_>>(), vec![Row::Parent]);
    }

    #[test]
    fn refresh_prefers_name_then_visible_predecessor_then_first() {
        let mut files = Listing::default();
        let list = |names: &[&str]| names.iter().enumerate().map(|(i,n)| entry(i,n)).collect();
        files.replace(list(&[".hidden", "before", "moved", "after"]), Some("moved"));
        assert_eq!(files.selected(), Some(2));
        files.replace(list(&["before", ".hidden", ".hide2", "moved", "after"]), Some("moved"));
        assert_eq!(files.selected(), Some(3));
        files.replace(list(&["before", "fallback", ".hidden", ".replaced", "after"]), Some("gone"));
        assert_eq!(files.selected(), Some(1));
        files.replace(list(&[".first", ".second", "only"]), None);
        assert_eq!(files.selected(), Some(2));
        assert_eq!(files.names().collect::<Vec<_>>(), [".first", ".second", "only"]);
    }

    // Compare the data actually prepared by both render paths (entry/name clones
    // and displayed Unix permissions/size labels). Does not time SFTP, GPUI or
    // frames. Directory index construction is once per listing, not per redraw.
    #[test]
    #[ignore = "explicit optimized SFTP directory viewport benchmark"]
    fn compare_directory_viewport_preparation() {
        use std::{hint::black_box, time::Instant};
        type Payload = (usize, String, String, String);
        let mut files = Listing::default();
        files.replace((0..4096).map(|i| entry(i, &format!("{}报表-{i:04}.log", if i % 5 == 0 { "." } else { "" }))).collect(), None);
        let payload = |i: usize, e: &Entry| {
            let (mode, size) = labels(e);
            (i, e.name.clone(), mode, size)
        };
        let all = || -> Vec<Payload> {
            let vis: Vec<_> = files.entries.iter().enumerate().filter(|(_, e)| !e.name.starts_with('.'))
                .map(|(i,e)| (i, e.clone())).collect();
            black_box(&vis);
            vis.iter().map(|(i, e)| payload(*i,e)).collect()
        };
        let slice = |start: usize| -> Vec<Payload> {
            files.rows(start..start+24, false).map(|r| match r {
                Row::File(i) => payload(i, files.get(i).unwrap()), Row::Parent => unreachable!(),
            }).collect()
        };
        let reference = all();
        let view = |pass: usize| pass * 97 % (files.visible_len()-24);
        for pass in 0..40 { let start = view(pass); assert_eq!(slice(start), reference[start..start+24]); }
        let mut samples: [Vec<u128>; 2] = Default::default();
        for round in 0..9 {
            for version in [round % 2, (round+1) % 2] {
                let t = Instant::now();
                for pass in 0..32 {
                    let start = black_box(view(pass));
                    if version == 0 { black_box(all()); } else { black_box(slice(start)); }
                }
                samples[version].push(t.elapsed().as_nanos()/32);
            }
        }
        samples.iter_mut().for_each(|v| v.sort_unstable());
        eprintln!("directory listing: 4096 entries, {} non-hidden, 24 requested rows; median ns/preparation: eager {}, viewport {}",
                  files.visible_len(), samples[0][4], samples[1][4]);
    }
}
