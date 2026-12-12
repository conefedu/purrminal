//! A read-only selection of existing profiles. Opening one must not change defaults.
use std::collections::{HashMap, HashSet};

use crate::terminal_ime::Composition;
use purrminal_config::{Config, Profile};
use unicode_segmentation::UnicodeSegmentation as _;

#[derive(PartialEq, Eq)]
enum GroupFilter {
    All,
    Ungrouped,
    Group(String),
}

fn group_label(config: &Config, declared: &HashMap<&str, usize>, id: &str) -> String {
    let Some(&leaf) = declared.get(id) else { return id.to_owned() };
    let mut current = &config.groups[leaf];
    if current.parent_group_id.is_none() { return current.name.clone(); }
    const MAX_GROUP_LEVELS: usize = 31;
    const MAX_PATH_BYTES: usize = 1024;
    const SEPARATOR: &str = " / ";
    let mut length = current.name.len();
    let mut parts = Vec::new();
    if !current.name.is_empty() { parts.push(current.name.as_str()); }
    let mut visited = vec![leaf];
    while let Some(parent) = current.parent_group_id.as_deref().filter(|s| !s.is_empty()) {
        let Some(&slot) = declared.get(parent) else { break };
        if visited.len() >= MAX_GROUP_LEVELS || visited.contains(&slot) { break; }
        visited.push(slot);
        current = &config.groups[slot];
        if current.name.is_empty() { continue; }
        length += current.name.len();
        if !parts.is_empty() { length += SEPARATOR.len(); }
        if length > MAX_PATH_BYTES { break; }
        parts.push(&current.name);
    }
    parts.reverse();
    parts.join(SEPARATOR)
}

#[derive(Clone, Copy)]
pub(crate) enum RowMove {
    Previous, Next, PageUp, PageDown, First, Last,
}

impl RowMove {
    pub fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "up" => Self::Previous,
            "down" => Self::Next,
            "pageup" => Self::PageUp,
            "pagedown" => Self::PageDown,
            "home" => Self::First,
            "end" => Self::Last,
            _ => return None,
        })
    }
}

pub(crate) struct ProfilePicker {
    pub profiles: Vec<Profile>,
    selected: usize,
    visible: Vec<usize>,
    filters: Vec<(GroupFilter, String)>,
    filter: usize,
    query: String,
    search_keys: Vec<[String; 4]>,
    group_filters: Vec<Option<usize>>,
    pub composition: Composition,
    pub default_id: String,
    duplicate_ids: HashSet<String>,
}

impl ProfilePicker {
    pub fn new(config: &Config) -> Self {
        let default = config.default_profile();
        let mut profiles = config.profiles.clone();
        if !profiles.iter().any(|p| p.id == default.id) {
            profiles.insert(0, default.clone());
        }
        let selected = profiles.iter().position(|p| p.id == default.id).unwrap_or(0);
        let mut seen = HashSet::new();
        let duplicate_ids = profiles.iter().filter_map(|p| {
            (!seen.insert(p.id.as_str())).then(|| p.id.clone())
        }).collect();
        let visible = (0..profiles.len()).collect();
        let mut declared = HashMap::new();
        for (index, group) in config.groups.iter().enumerate() {
            declared.entry(group.id.as_str()).or_insert(index);
        }
        let mut filters = vec![(GroupFilter::All, "All groups".into())];
        let mut included = HashMap::new();
        let mut has_ungrouped = false;
        let mut search_keys = Vec::with_capacity(profiles.len());
        let mut group_filters = Vec::with_capacity(profiles.len());
        for profile in &profiles {
            let group = profile.group.as_deref();
            // Search keeps the historical empty-ID lookup for ungrouped rows.
            let key = group.unwrap_or("");
            let slot = group.map(|id| *included.entry(id).or_insert_with(|| {
                let label = group_label(config, &declared, id);
                filters.push((GroupFilter::Group(id.into()), label));
                filters.len() - 1
            }));
            let name = if let Some(i) = slot {
                filters[i].1.as_str()
            } else {
                has_ungrouped = true;
                declared.get("").map_or("", |&i| config.groups[i].name.as_str())
            };
            search_keys.push([profile.name.to_lowercase(), profile.id.to_lowercase(), key.to_lowercase(), name.to_lowercase()]);
            group_filters.push(slot);
        }
        if !included.is_empty() && has_ungrouped {
            filters.push((GroupFilter::Ungrouped, "Ungrouped".into()));
        }
        Self { profiles, selected, visible, filters, filter: 0, query: String::new(), search_keys,
            group_filters, composition: Composition::default(), default_id: default.id, duplicate_ids }
    }

    pub fn row_detail(&self, row: usize, config: &Config, stale_config: bool) -> String {
        let profile = &self.profiles[row];
        let Some(id) = profile.group.as_deref() else { return profile.id.clone(); };
        let name = if stale_config {
            // Old indices must not be used with a different config generation.
            config.groups.iter().find(|g| g.id == id).map_or(id, |g| g.name.as_str())
        } else {
            self.group_filters[row].map_or(id, |slot| self.filters[slot].1.as_str())
        };
        format!("{}  ·  {name}", profile.id)
    }

    pub fn rows(&self) -> impl Iterator<Item = (usize, &Profile)> {
        self.visible.iter().copied().map(|row| (row, &self.profiles[row]))
    }

    pub fn selected_row(&self) -> Option<usize> {
        self.visible.get(self.selected).copied()
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn replace_query(&mut self, range: std::ops::Range<usize>, text: &str) -> bool {
        if text.chars().any(char::is_control) || self.query.len() - range.len() + text.len() > 1024 {
            return false;
        }
        if self.query.get(range.clone()) == Some(text) {
            return false;
        }
        self.query.replace_range(range, text);
        self.refresh_visible();
        true
    }

    pub fn append_query(&mut self, text: &str) -> bool {
        let end = self.query.len();
        self.replace_query(end..end, text)
    }

    pub fn can_clear_query(&self) -> bool {
        !self.query.is_empty() && !self.composition.active()
    }

    pub fn delete_query(&mut self, clear: bool) -> bool {
        if clear {
            return self.can_clear_query() && self.replace_query(0..self.query.len(), "");
        }
        let Some((start, _)) = self.query.grapheme_indices(true).next_back() else { return false };
        self.replace_query(start..self.query.len(), "")
    }

    pub fn select_row(&mut self, row: usize) {
        if let Ok(position) = self.visible.binary_search(&row) {
            self.selected = position;
        }
    }

    pub fn selected_position(&self) -> usize {
        self.selected
    }

    pub fn filter_label(&self) -> &str {
        &self.filters[self.filter].1
    }

    pub fn filter_id(&self) -> Option<&str> {
        match &self.filters[self.filter].0 {
            GroupFilter::Group(id) => Some(id),
            _ => None,
        }
    }

    pub fn can_filter(&self) -> bool {
        self.filters.len() > 1
    }

    pub fn is_filtered(&self) -> bool {
        self.filter != 0
    }

    pub fn count(&self) -> usize {
        self.visible.len()
    }

    pub fn change_filter(&mut self, direction: Option<bool>) {
        let count = self.filters.len();
        self.filter = match direction {
            Some(true) => (self.filter + 1) % count,
            Some(false) => (self.filter + count - 1) % count,
            None => 0,
        };
        self.refresh_visible();
    }

    fn refresh_visible(&mut self) {
        let prior = self.selected_row();
        let filter = &self.filters[self.filter].0;
        let query = self.query.trim().to_lowercase();
        // An optional leading type filter uses the actual profile kind, not an
        // ID convention. Keep ordinary (including multi-word) queries literal.
        let (first, rest) = query.split_once(char::is_whitespace).unwrap_or((&query, ""));
        let (kind, needle) = match first.strip_prefix("type:") {
            Some(kind @ ("local" | "ssh" | "serial" | "telnet")) => (Some(kind), rest.trim_start()),
            _ => (None, query.as_str()),
        };
        self.visible = self.profiles.iter().enumerate().filter_map(|(row, profile)| {
            let matches = match filter {
                GroupFilter::All => true,
                GroupFilter::Ungrouped => profile.group.is_none(),
                GroupFilter::Group(id) => profile.group.as_ref() == Some(id),
            };
            (matches && kind.is_none_or(|kind| kind == profile.type_name())
                && self.search_keys[row].iter().any(|key| key.contains(needle))).then_some(row)
        }).collect();
        self.selected = prior.and_then(|prior| self.visible.iter().position(|row| *row == prior)).unwrap_or(0);
    }

    pub fn step(&mut self, forward: bool) {
        let len = self.visible.len();
        if len == 0 {
            return;
        }
        if forward {
            self.selected = (self.selected + 1) % len;
        } else {
            self.selected = (self.selected + len - 1) % len;
        }
    }

    /// Move within the filtered list, never the underlying catalog. Single-row
    /// arrows wrap; a page or endpoint key stops at the first/last result.
    pub fn navigate(&mut self, movement: RowMove, page_rows: usize) {
        let Some(last) = self.visible.len().checked_sub(1) else { return; };
        let page = page_rows.max(1);
        match movement {
            RowMove::Previous => self.step(false),
            RowMove::Next => self.step(true),
            RowMove::PageUp => self.selected = self.selected.saturating_sub(page),
            RowMove::PageDown => self.selected = self.selected.saturating_add(page).min(last),
            RowMove::First => self.selected = 0,
            RowMove::Last => self.selected = last,
        }
    }

    pub fn profile(&self, row: usize) -> Option<&Profile> {
        if self.visible.binary_search(&row).is_err() {
            return None;
        }
        self.profiles.get(row).filter(|p| !self.duplicate_ids.contains(&p.id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use purrminal_config::{LocalOptions, ProfileKind};

    #[test]
    fn clear_waits_for_ime_without_changing_the_committed_filter() {
        let mut config = Config::default();
        config.profiles = ["lab-中国", "lab-东区", "other-中国"].into_iter().map(|name|
            Profile::new(name, name, ProfileKind::Local(LocalOptions::default()))
        ).collect();
        let mut picker = ProfilePicker::new(&config);
        assert!(picker.append_query("lab-"));
        picker.step(true);
        let selected = picker.selected_row();
        picker.composition.mark("zhongguo", None);
        assert!(!picker.can_clear_query());
        assert!(!picker.delete_query(true));
        assert_eq!(picker.query(), "lab-");
        assert_eq!(picker.composition.text(), "zhongguo");
        assert_eq!(picker.count(), 2);
        assert_eq!(picker.selected_row(), selected);
        picker.composition.clear();
        assert!(picker.append_query("中国"));
        assert_eq!(picker.count(), 1);
        assert_eq!(picker.profile(picker.selected_row().unwrap()).unwrap().id, "lab-中国");
        assert!(picker.can_clear_query());
        assert!(picker.delete_query(true));
        assert_eq!(picker.count(), 3);
    }

    #[test]
    fn backspace_removes_one_visible_search_character_and_keeps_the_selected_profile() {
        // Include adjacent flags: their boundaries depend on the preceding indicators.
        for (prefix, last) in [("lab", "e\u{301}"), ("lab", "👩🏽‍💻"), ("lab🇨🇳", "🇯🇵"),
            ("lab", "1\u{fe0f}\u{20e3}"), ("lab", "한"), ("lab", "中")] {
            let mut config = Config::default();
            config.profiles = [("other", format!("{prefix} desk"), "blue"),
                ("target", format!("{prefix}{last}"), "blue"),
                ("hidden", format!("{prefix}{last}"), "red")].into_iter().map(|(id, name, group)| {
                    let mut p = Profile::new(id, &name, ProfileKind::Local(LocalOptions::default()));
                    p.group = Some(group.into());
                    p
                }).collect();
            config.default_profile = Some("other".into());
            let mut picker = ProfilePicker::new(&config);
            picker.change_filter(Some(true));
            let query = format!("type:local {prefix}");
            assert!(picker.append_query(&query));
            assert!(picker.append_query(last));
            assert_eq!(picker.visible, [1]);
            assert!(picker.delete_query(false));
            assert_eq!(picker.query(), query, "{last:?}");
            assert_eq!(picker.visible, [0, 1]);
            assert_eq!(picker.profile(picker.selected_row().unwrap()).unwrap().id, "target");
            assert_eq!(picker.filter_id(), Some("blue"));
            assert_eq!(config.default_profile().id, "other");
            assert!(picker.delete_query(true));
            assert!(!picker.delete_query(false));
        }
    }

    #[test]
    fn selected_row_is_exact_even_when_display_names_match() {
        let mut config = Config::default();
        config.profiles = ["local:a", "local:b"].into_iter().map(|id| {
            Profile::new(id, "Shell", ProfileKind::Local(LocalOptions::default()))
        }).collect();
        config.default_profile = Some("local:a".into());
        let mut picker = ProfilePicker::new(&config);
        assert_eq!(picker.profile(picker.selected_row().unwrap()).unwrap().id, "local:a");
        picker.step(true);
        assert_eq!(picker.profile(picker.selected_row().unwrap()).unwrap().id, "local:b");
        assert_eq!(config.default_profile().id, "local:a");
        assert!(picker.profile(2).is_none());
        picker.step(true);
        assert_eq!(picker.selected, 0);
        picker.step(false);
        assert_eq!(picker.selected, 1);
    }

    #[test]
    fn duplicate_ids_cannot_launch_a_different_named_profile() {
        let mut config = Config::default();
        let a = Profile::new("duplicate", "A", ProfileKind::Local(LocalOptions::default()));
        let b = Profile::new("duplicate", "B", ProfileKind::Local(LocalOptions::default()));
        config.profiles = vec![a, b];
        config.default_profile = Some("duplicate".into());
        let picker = ProfilePicker::new(&config);
        assert_eq!(picker.profile(picker.selected_row().unwrap()).unwrap().name, "Default shell");
        for (index, profile) in picker.profiles.iter().enumerate() {
            if profile.id == "duplicate" {
                assert!(picker.profile(index).is_none());
            }
        }
    }

    #[test]
    fn filter_uses_exact_group_identity_and_global_duplicate_guard() {
        let mut config = Config::default();
        config.profiles.clear();
        for (id, group) in [
            ("local:ungrouped", None),
            ("local:a", Some("lab-a")),
            ("local:b", Some("lab-b")),
            ("local:duplicate", Some("lab-a")),
            ("local:duplicate", Some("lab-b")),
        ] {
            let mut profile = Profile::new(id, "Shell", ProfileKind::Local(LocalOptions::default()));
            profile.group = group.map(str::to_owned);
            config.profiles.push(profile);
        }
        config.default_profile = Some("local:ungrouped".into());
        let mut picker = ProfilePicker::new(&config);
        picker.step(true);
        picker.change_filter(Some(true));
        assert_eq!(picker.selected_row(), Some(1));
        assert_eq!(picker.count(), 2);
        assert_eq!(picker.filter_id(), Some("lab-a"));
        assert!(picker.profile(2).is_none()); // Stale click on a now hidden row.
        picker.step(true);
        assert_eq!(picker.selected_row(), Some(3));
        assert!(picker.profile(3).is_none()); // Other duplicate is hidden.
        picker.change_filter(Some(true));
        assert_eq!(picker.selected_row(), Some(2));
        assert_eq!(picker.filter_id(), Some("lab-b"));
        assert!(picker.profile(4).is_none());
        picker.change_filter(Some(true));
        assert_eq!(picker.filter_label(), "Ungrouped");
        assert_eq!(picker.count(), 1);
        assert_eq!(picker.selected_row(), Some(0));
        picker.change_filter(None);
        assert_eq!(picker.count(), 5);
        assert!(!picker.is_filtered());
        assert_eq!(picker.selected_row(), Some(0));
    }

    #[test]
    fn search_crosses_names_ids_and_group_labels_without_reenabling_duplicates() {
        let config: Config = search_fixture();
        let mut picker = ProfilePicker::new(&config);
        assert!(picker.append_query("夜班"));
        assert_eq!(picker.count(), 1);
        assert_eq!(picker.profile(picker.selected_row().unwrap()).unwrap().name, "夜班终端");
        assert!(picker.append_query(" no-matches"));
        assert_eq!(picker.count(), 0);
        assert_eq!(picker.selected_row(), None);
        picker.step(true);
        picker.step(false);
        assert!(picker.delete_query(true));
        assert!(picker.append_query("BLUE"));
        assert_eq!(picker.count(), 2);
        assert!(picker.delete_query(true));
        assert!(picker.append_query("Box A"));
        assert_eq!(picker.count(), 1);
        assert!(picker.profile(picker.selected_row().unwrap()).is_none());
        assert!(!picker.append_query("\n"));
        picker.change_filter(Some(true));
        assert_eq!(picker.count(), 1);
        picker.change_filter(Some(true));
        assert_eq!(picker.count(), 0);
    }

    #[test]
    fn search_can_limit_to_actual_profile_type_and_still_honor_group_and_text() {
        let mut config = Config::default();
        let mut lab = Profile::new("service", "夜班 Desk", ProfileKind::Ssh(Default::default()));
        lab.group = Some("blue".into());
        let serial = Profile::new("ssh:console", "夜班 Desk", ProfileKind::Serial(Default::default()));
        let ssh = Profile::new("ambiguous", "Other", ProfileKind::Ssh(Default::default()));
        let local = Profile::new("ambiguous", "Other", ProfileKind::Local(Default::default()));
        let telnet = Profile::new("desk", "type:other", ProfileKind::Telnet(Default::default()));
        config.profiles = vec![Profile::default_local(), lab, serial, ssh, local, telnet];
        let mut picker = ProfilePicker::new(&config);
        for (query, expected_rows) in [
            ("type:ssh", vec![1, 3]), ("type:LOCAL", vec![0, 4]),
            ("TYPE:serial", vec![2]), (" type:Telnet ", vec![5]),
            ("type:SSH   夜班 dEsK", vec![1]), ("type:ssh blue", vec![1]),
            ("type:local 夜班", vec![]),
            // An unknown type prefix is ordinary text, not an ignored filter.
            ("type:other", vec![5]), ("type:serialx", vec![]),
        ] {
            picker.delete_query(true);
            assert!(picker.append_query(query));
            assert_eq!(picker.visible, expected_rows, "{query}");
        }
        picker.delete_query(true);
        assert!(picker.append_query("type:ssh"));
        picker.select_row(3);
        assert!(picker.profile(3).is_none()); // Duplicate in another type is hidden.
        picker.change_filter(Some(true));
        assert_eq!(picker.visible, [1]);
        assert_eq!(picker.profile(picker.selected_row().unwrap()).unwrap().id, "service");
        assert_eq!(config.default_profile().id, "local:default");
    }

    #[test]
    fn pasted_query_is_bounded_and_does_not_change_profile_identity() {
        let config = search_fixture();
        let mut picker = ProfilePicker::new(&config);
        assert!(picker.append_query("local:"));
        for rejected in ["", "night\n", "night\t", &"夜".repeat(340)] {
            assert!(!picker.append_query(rejected), "{rejected:?}");
            assert_eq!(picker.query(), "local:");
            assert_eq!(picker.count(), 4);
        }
        assert!(picker.append_query("night"));
        assert_eq!(picker.count(), 1);
        assert_eq!(picker.profile(picker.selected_row().unwrap()).unwrap().id, "local:night");
        assert_eq!(config.default_profile.as_deref(), Some("local:primary"));

        assert!(picker.delete_query(true));
        assert!(picker.append_query("Box A"));
        assert_eq!(picker.count(), 1);
        assert!(picker.profile(picker.selected_row().unwrap()).is_none());
    }

    #[test]
    fn indexed_groups_keep_first_names_and_live_stale_details() {
        use purrminal_config::ProfileGroup;
        let mut config = Config::default();
        config.groups = [("", "Empty Alias"), ("a", "Ungrouped"), ("a", "Ignore"),
            ("A", ""), ("中", "未分组")].into_iter().map(|(id, name)| ProfileGroup {
            id: id.into(), name: name.into(), ..Default::default()
        }).collect();
        config.profiles = [("none", None), ("empty", Some("")), ("one", Some("a")),
            ("two", Some("A")), ("raw", Some("Missing")), ("zh", Some("中"))]
            .into_iter().map(|(id, group)| {
                let mut p = Profile::new(id, "Twin", ProfileKind::Local(LocalOptions::default()));
                p.group = group.map(str::to_owned);
                p
            }).collect();
        config.default_profile = Some("none".into());
        let mut picker = ProfilePicker::new(&config);
        assert_eq!((0..6).map(|row| picker.row_detail(row, &config, false)).collect::<Vec<_>>(),
            ["none", "empty  ·  Empty Alias", "one  ·  Ungrouped", "two  ·  ",
             "raw  ·  Missing", "zh  ·  未分组"]);
        config.groups.rotate_left(2);
        assert_eq!(picker.row_detail(2, &config, true), "one  ·  Ignore");
        assert_eq!(picker.row_detail(0, &config, true), "none");
        assert!(picker.append_query("Empty Alias"));
        assert_eq!(picker.visible, [0, 1]);
        assert!(picker.delete_query(true));
        for (filter, label, row) in [(Some(""), "Empty Alias", 1), (Some("a"), "Ungrouped", 2),
            (Some("A"), "", 3), (Some("Missing"), "Missing", 4), (Some("中"), "未分组", 5),
            (None, "Ungrouped", 0)] {
            picker.change_filter(Some(true));
            assert_eq!(picker.filter_id(), filter);
            assert_eq!(picker.filter_label(), label);
            assert_eq!(picker.visible, [row]);
        }
    }

    #[test]
    fn nested_group_paths_disambiguate_matching_leaves_without_widening_group_filters() {
        use purrminal_config::ProfileGroup;
        let mut config = Config::default();
        config.groups = [("n", "North", None), ("s", "South", None),
            ("a", "夜班", Some("n")), ("b", "夜班", Some("s")), ("n", "Ignored", None)]
            .into_iter().map(|(id, name, parent)| ProfileGroup {
                id: id.into(), name: name.into(), parent_group_id: parent.map(str::to_owned),
                ..Default::default()
            }).collect();
        config.profiles = [("left", "a"), ("right", "b"), ("root", "s"), ("dup", "a"), ("dup", "b")]
            .into_iter().map(|(id, group)| {
                let mut p = Profile::new(id, "Shell", ProfileKind::Local(LocalOptions::default()));
                p.group = Some(group.into());
                p
            }).collect();
        config.default_profile = Some("left".into());
        let mut picker = ProfilePicker::new(&config);
        assert_eq!(picker.row_detail(0, &config, false), "left  ·  North / 夜班");
        assert_eq!(picker.row_detail(1, &config, false), "right  ·  South / 夜班");
        assert!(picker.append_query("type:local sOuTh"));
        assert_eq!(picker.visible, [1, 2, 4]);
        assert!(picker.profile(4).is_none());
        picker.change_filter(Some(true));
        assert_eq!(picker.filter_id(), Some("a"));
        assert_eq!(picker.filter_label(), "North / 夜班");
        assert_eq!(picker.count(), 0);
        picker.change_filter(Some(true));
        assert_eq!(picker.visible, [1, 4]);
        assert!(picker.append_query(" / 夜班"));
        assert_eq!(picker.profile(picker.selected_row().unwrap()).unwrap().id, "right");
        assert_eq!(config.default_profile().id, "left");
    }

    #[test]
    fn nested_group_paths_stop_at_cycles_and_bound_ancestor_expansion() {
        use purrminal_config::ProfileGroup;
        let mut config = Config::default();
        config.profiles[0].group = Some("a".into());
        let group = |id: &str, name: &str, parent: &str| ProfileGroup {
            id: id.into(), name: name.into(), parent_group_id: Some(parent.into()),
            ..Default::default()
        };
        config.groups = vec![group("a", "Leaf", "b"), group("b", "Parent", "a")];
        let mut picker = ProfilePicker::new(&config);
        picker.change_filter(Some(true));
        assert_eq!(picker.filter_label(), "Parent / Leaf");
        config.groups[0].name.clear();
        let mut picker = ProfilePicker::new(&config);
        picker.change_filter(Some(true));
        assert_eq!(picker.filter_label(), "Parent");
        config.groups[0].name = "Leaf".into();
        config.groups[1].name = "中".repeat(1024);
        let mut picker = ProfilePicker::new(&config);
        picker.change_filter(Some(true));
        assert_eq!(picker.filter_label(), "Leaf");
        config.groups.clear();
        assert_eq!(picker.row_detail(0, &config, true), "local:default  ·  a");
    }

    fn search_fixture() -> Config {
        let mut config = Config::default();
        let local = || ProfileKind::Local(LocalOptions::default());
        config.profiles = [
            ("local:primary", "Primary", None),
            ("local:night", "夜班终端", Some("blue")),
            ("local:conflict", "Box A", Some("blue")),
            ("local:conflict", "Box B", Some("red")),
        ].into_iter().map(|(id, name, group)| {
            let mut p = Profile::new(id, name, local());
            p.group = group.map(str::to_owned);
            p
        }).collect();
        config.default_profile = Some("local:primary".into());
        config
    }

    #[test]
    fn keyboard_jumps_stay_within_filtered_results_and_do_not_change_default() {
        let mut config = Config::default();
        config.profiles = (0..18).map(|i| {
            let mut p = Profile::new(&format!("shell-{i}"), "Shell", ProfileKind::Local(LocalOptions::default()));
            p.group = Some(if i % 2 == 0 { "blue" } else { "red" }.into());
            p
        }).collect();
        config.default_profile = Some("shell-0".into());
        let mut picker = ProfilePicker::new(&config);
        picker.change_filter(Some(true));
        assert!(picker.append_query("shell-"));
        for (key, page, row) in [
            ("pagedown", 3, 6), ("pagedown", 3, 12), ("pagedown", 3, 16),
            ("pagedown", usize::MAX, 16), ("pageup", 3, 10), ("home", 3, 0),
            ("pageup", 3, 0), ("end", 3, 16), ("down", 3, 0), ("up", 3, 16),
            ("pageup", 0, 14), ("pagedown", 0, 16),
        ] {
            picker.navigate(RowMove::from_key(key).unwrap(), page);
            assert_eq!(picker.selected_row(), Some(row), "{key}");
        }
        assert_eq!(picker.filter_id(), Some("blue"));
        assert_eq!(picker.query(), "shell-");
        assert_eq!(config.default_profile().id, "shell-0");
        assert!(RowMove::from_key("enter").is_none());
        assert!(picker.append_query("missing"));
        for key in ["pagedown", "end", "pageup", "home"] {
            picker.navigate(RowMove::from_key(key).unwrap(), 4);
            assert_eq!(picker.selected_row(), None);
        }
    }

    #[test]
    fn empty_config_offers_only_local_fallback() {
        let mut config = Config::default();
        config.profiles.clear();
        let mut picker = ProfilePicker::new(&config);
        picker.step(false);
        assert_eq!(picker.profiles.len(), 1);
        assert!(matches!(picker.profile(picker.selected_row().unwrap()).unwrap().kind, ProfileKind::Local(_)));
    }
}
