//! Per-settings-generation search metadata. Composing text, changing focus or
//! selecting a chip never changes the underlying keymap or its row labels.
use std::cell::OnceCell;

use purrminal_config::Config;
use purrminal_keymap::Keymap;

use crate::{
    actions::{editor_keymap, EXTENSION_ACTIONS},
    i18n::Locale,
    keybind_edit::{category, conflicted_actions, display_name, Category, Filter},
};

pub(super) fn actions() -> impl Iterator<Item = (&'static str, &'static str)> {
    purrminal_keymap::ACTIONS.iter().chain(EXTENSION_ACTIONS).copied()
}

#[derive(Default)]
pub(super) struct Cache(OnceCell<Catalog>);

impl Cache {
    pub fn get(&self, config: &Config) -> &Catalog {
        self.0.get_or_init(|| Catalog::build(config))
    }

    pub fn invalidate(&mut self) {
        self.0.take();
    }
}

pub(super) struct Row {
    pub id: &'static str,
    pub description: &'static str,
    pub name: String,
    pub custom: bool,
    pub conflicted: bool,
    category: Category,
    haystack: String,
}

pub(super) struct Catalog {
    pub keymap: Keymap,
    // Can exceed the Conflicts chip total: user actions may have no editor row.
    pub conflict_count: usize,
    rows: Vec<Row>,
}

#[derive(Default)]
pub(super) struct Matches<'a> {
    pub rows: Vec<&'a Row>,
    all: usize,
    category: [usize; Category::ALL.len()],
    custom: usize,
    conflicts: usize,
}

impl Matches<'_> {
    pub fn count(&self, filter: Filter) -> usize {
        match filter {
            Filter::All => self.all,
            Filter::Category(c) => self.category[c as usize],
            Filter::Custom => self.custom,
            Filter::Conflicts => self.conflicts,
        }
    }
}

impl Catalog {
    fn build(config: &Config) -> Self {
        let keymap = editor_keymap(config);
        let conflicts = conflicted_actions(&keymap);
        let locale = Locale::for_config(config);
        let rows = actions().map(|(id, description)| {
            let category = category(id);
            let english = display_name(id, description);
            let name = display_name(id, locale.text(description));
            let mut haystack = id.to_lowercase();
            let mut add = |s: &str| {
                haystack.push('\n');
                haystack.push_str(&s.to_lowercase());
            };
            add(description);
            // Search terms cannot cross whitespace-separated fields.
            if english != description { add(&english); }
            if name != english { add(&name); }
            for key in keymap.get(id) { add(&key.to_string()); }
            add(category.label());
            Row {
                id, description, name, category, haystack,
                custom: config.hotkeys.contains_key(id),
                conflicted: conflicts.contains(id),
            }
        }).collect();
        Self { keymap, conflict_count: conflicts.len(), rows }
    }

    pub fn len(&self) -> usize { self.rows.len() }

    /// Chips count all query hits, not just those under the active filter.
    pub fn select(&self, filter: Filter, query: &str) -> Matches<'_> {
        let q = query.trim().to_lowercase().replace('+', "-");
        let words: Vec<_> = q.split_whitespace().collect();
        let mut result = Matches::default();
        for row in &self.rows {
            if !words.iter().all(|word| row.haystack.contains(*word)) { continue; }
            result.all += 1;
            result.category[row.category as usize] += 1;
            result.custom += usize::from(row.custom);
            result.conflicts += usize::from(row.conflicted);
            if match filter {
                Filter::All => true,
                Filter::Category(c) => c == row.category,
                Filter::Custom => row.custom,
                Filter::Conflicts => row.conflicted,
            } {
                result.rows.push(row);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybind_edit::{listed, RowFacts};
    use purrminal_config::Hotkey;
    use std::collections::BTreeSet;

    fn filters() -> impl Iterator<Item = Filter> {
        std::iter::once(Filter::All)
            .chain(Category::ALL.into_iter().map(Filter::Category))
            .chain([Filter::Custom, Filter::Conflicts])
    }

    fn sample_config(chinese: bool) -> Config {
        let mut config = Config::default();
        if chinese { config.appearance.language = Some("zh-CN".into()); }
        for id in ["new-tab", "close-tab", "profile.external-binding"] {
            config.hotkeys.insert(id.into(), vec![Hotkey::Single("Ctrl-F11".into())]);
        }
        config.hotkeys.insert("copy".into(), vec![]); // Explicitly unbound is still a custom row.
        config.hotkeys.insert("split-right".into(), vec![Hotkey::Sequence(vec!["Ctrl-F11".into(), "J".into()])]);
        config
    }

    // Mirrors the non-indexed editor. Rows were rebuilt for the list and
    // independently for every chip, always in declaration order.
    fn reference<'a>(
        config: &'a Config, km: &'a Keymap, conflicts: &'a BTreeSet<String>, filter: Filter, query: &'a str,
    ) -> impl Iterator<Item = &'static str> + 'a {
        actions().filter_map(move |(id, desc)| {
            let keys: Vec<_> = km.get(id).iter().map(ToString::to_string).collect();
            let english = display_name(id, desc);
            let translated = display_name(id, Locale::for_config(config).text(desc));
            let names = [desc, english.as_str(), translated.as_str()];
            listed(filter, query, &RowFacts {
                id, names: &names, keys: &keys, custom: config.hotkeys.contains_key(id),
                conflicted: conflicts.contains(id),
            }).then_some(id)
        })
    }

    #[test]
    fn ordered_rows_and_all_chip_totals_match_the_original_editor() {
        for config in [Config::default(), sample_config(false), sample_config(true)] {
            let catalog = Catalog::build(&config);
            let conflicts = conflicted_actions(&catalog.keymap);
            for query in ["", "   ", "TAB", "{number}", "Tab 12", " pane  2 ", "Ctrl+F11",
                          "ctrl-F11  j", "调试", "标签", "复制", "View", "debug 条件", "not found"] {
                let expected: Vec<_> = filters().map(|f| (f, reference(&config, &catalog.keymap, &conflicts, f, query).collect::<Vec<_>>())).collect();
                for (filter, ids) in &expected {
                    let m = catalog.select(*filter, query);
                    assert_eq!(m.rows.iter().map(|r| r.id).collect::<Vec<_>>(), *ids, "{filter:?}/{query}");
                    for (f, all_ids) in &expected {
                        assert_eq!(m.count(*f), all_ids.len(), "chip {f:?} while {filter:?}/{query}");
                    }
                }
            }
        }
    }

    #[test]
    fn cache_invalidation_updates_keys_conflicts_and_numbered_localized_names() {
        let mut cfg = sample_config(false);
        let mut cache = Cache::default();
        let before = cache.get(&cfg);
        assert!(std::ptr::eq(before, cache.get(&cfg)));
        let selected = |catalog: &Catalog, filter, q| catalog.select(filter, q).rows.into_iter().map(|r| r.id).collect::<Vec<_>>();
        assert!(selected(before, Filter::Conflicts, "ctrl+f11").contains(&"new-tab"));
        assert!(selected(before, Filter::Custom, "copy").contains(&"copy"));
        assert!(before.conflict_count > before.select(Filter::All, "").count(Filter::Conflicts));
        assert!(selected(before, Filter::All, "新标签页").is_empty());
        cfg.appearance.language = Some("zh-Hans".into());
        cfg.hotkeys.remove("new-tab");
        cfg.hotkeys.remove("copy");
        cfg.hotkeys.remove("split-right");
        cfg.hotkeys.remove("profile.external-binding");
        cache.invalidate();
        let after = cache.get(&cfg);
        assert!(selected(after, Filter::Conflicts, "ctrl+f11").is_empty());
        assert!(!selected(after, Filter::Custom, "copy").contains(&"copy"));
        assert_eq!(selected(after, Filter::All, "新标签页"), ["new-tab"]);
        assert!(selected(after, Filter::All, "tab 12").contains(&"tab-12"));
        assert!(after.keymap.get("copy").len() > 0);
    }

    #[test]
    #[ignore = "CPU benchmark: run optimized with --ignored --nocapture"]
    fn compare_hotkey_list_and_chip_preparation() {
        use std::{hint::black_box, time::Instant};
        let cfg = sample_config(true);
        let catalog = Catalog::build(&cfg);
        let conflicts = conflicted_actions(&catalog.keymap);
        let queries = ["", "c", "ct", "ctrl", "ctrl+f", "Ctrl+F11", "tab 12", "新", "标签", "split", "ctrl j", "void"];
        let scopes: Vec<_> = filters().collect();
        // Conservatively reuse even the old keymap/conflicts calculation.
        // Both sides materialize the active list and all chip counts.
        let sample = |indexed: bool| {
            let start = Instant::now();
            let mut total = 0;
            for (i, q) in queries.iter().enumerate() {
                let active = scopes[i % scopes.len()];
                if indexed {
                    let m = black_box(&catalog).select(active, black_box(q));
                    total += black_box(&m.rows).len() + scopes.iter().map(|f| m.count(*f)).sum::<usize>();
                } else {
                    let query = black_box(*q);
                    let visible: Vec<_> = reference(&cfg, &catalog.keymap, &conflicts, active, query).collect();
                    total += black_box(&visible).len() + scopes.iter().map(|f| reference(&cfg, &catalog.keymap, &conflicts, *f, query).count()).sum::<usize>();
                }
            }
            (start.elapsed().as_secs_f64() * 1e6 / queries.len() as f64, black_box(total))
        };
        assert_eq!(sample(false).1, sample(true).1);
        let mut times = [Vec::new(), Vec::new()];
        for n in 0..11 {
            let order = if n % 2 == 0 { [false, true] } else { [true, false] };
            for indexed in order { times[indexed as usize].push(sample(indexed).0); }
        }
        for v in &mut times { v.sort_by(f64::total_cmp); }
        eprintln!("{} actions, {} queries, {} chips; old {:.2} us / indexed {:.2} us per query (excludes paint and cold builds)",
            catalog.len(), queries.len(), scopes.len(), times[0][5], times[1][5]);
    }
}
