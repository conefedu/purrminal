//! Command palette model: one fuzzy-ranked list over actions, profiles, color
//! schemes and recently opened hosts. Keyboard-first: arrows / Ctrl-N/P / PageUp /
//! PageDown / Home / End move, Enter runs, Tab cycles the source filter, and a
//! leading sigil scopes the query (`>` actions, `@` profiles, `#` themes, `~` recent).
//! GPUI-free so ranking and navigation are unit-tested.

use std::sync::OnceLock;

use crate::fuzzy::{FuzzyMatch, fuzzy_match_terms, matches_terms};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    Action,
    Profile,
    Theme,
    Recent,
}

impl Source {
    pub const ALL: [Source; 4] = [Source::Action, Source::Profile, Source::Theme, Source::Recent];

    pub fn sigil(self) -> char {
        match self {
            Source::Action => '>',
            Source::Profile => '@',
            Source::Theme => '#',
            Source::Recent => '~',
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Source::Action => "Actions",
            Source::Profile => "Profiles",
            Source::Theme => "Themes",
            Source::Recent => "Recent",
        }
    }

    fn from_sigil(c: char) -> Option<Source> {
        Source::ALL.into_iter().find(|s| s.sigil() == c)
    }

    /// Small bias so an exact-ish action outranks a profile with the same score.
    fn weight(self) -> i32 {
        match self {
            Source::Recent => 6,
            Source::Action => 4,
            Source::Profile => 2,
            Source::Theme => 0,
        }
    }
}

/// What running an item does. The workspace maps these onto its own operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// A workspace action id (Tabby hotkey id or `purrminal-*`).
    Action(String),
    OpenProfile(String),
    ApplyTheme(String),
    /// The source tab and explicit name captured when the palette opened.
    SaveNamedLayout { tab_id: u64, name: String },
    OpenNamedLayout(String),
}

impl Command {
    pub(crate) fn is_named_layout(&self) -> bool {
        matches!(self, Self::SaveNamedLayout { .. } | Self::OpenNamedLayout(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub source: Source,
    pub title: String,
    pub detail: String,
    /// Extra search text (aliases, translations, ids). Matched with a penalty.
    pub keywords: String,
    /// Display-only shortcut hint, e.g. `Ctrl+Shift+T`.
    pub shortcut: Option<String>,
    pub command: Command,
    /// Disabled items are listed (so users learn they exist) but cannot run.
    pub enabled: bool,
}

impl Item {
    pub fn new(source: Source, title: impl Into<String>, command: Command) -> Self {
        Self {
            source,
            title: title.into(),
            detail: String::new(),
            keywords: String::new(),
            shortcut: None,
            command,
            enabled: true,
        }
    }
    pub fn detail(mut self, d: impl Into<String>) -> Self {
        self.detail = d.into();
        self
    }
    pub fn keywords(mut self, k: impl Into<String>) -> Self {
        self.keywords = k.into();
        self
    }
    pub fn shortcut(mut self, s: Option<String>) -> Self {
        self.shortcut = s;
        self
    }
    pub fn enabled(mut self, e: bool) -> Self {
        self.enabled = e;
        self
    }

    /// Parts of the fallback search text, including its literal separators.
    fn search_fragments(&self) -> [&str; 5] {
        [&self.title, " ", &self.detail, " ", &self.keywords]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub item: usize,
    pub score: i32,
    /// Highlight positions in the title (empty when only keywords matched).
    pub title_positions: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct Palette {
    items: Vec<Item>,
    // Sorted immutable catalog indices, not filtered result positions.
    recent_with_identity: Vec<usize>,
    // Sparse localized subtitles keyed by immutable catalog index. Never
    // enter search ranking, keyword matching, or hit/command identity.
    recent_display: Vec<(usize, String)>,
    query: String,
    filter: Option<Source>,
    hits: Vec<Hit>,
    // Filter-chip totals are only needed by the view. Navigation/repaints
    // can reuse them until refresh changes the query, scope or catalog.
    source_counts: OnceLock<[(Source, usize); 4]>,
    selected: usize,
    /// Rows visible per page, for PageUp / PageDown.
    pub page: usize,
}

/// Parse a leading sigil: `"#dra"` → (Some(Theme), "dra").
pub fn parse_query(raw: &str) -> (Option<Source>, &str) {
    let trimmed = raw.trim_start();
    if let Some(c) = trimmed.chars().next()
        && let Some(src) = Source::from_sigil(c)
    {
        return (Some(src), trimmed[c.len_utf8()..].trim_start());
    }
    (None, trimmed)
}

fn rank(item: &Item, query: &str) -> Option<(i32, Vec<usize>)> {
    if query.trim().is_empty() {
        return Some((0, Vec::new()));
    }
    let title = fuzzy_match_terms(query, &item.title);
    let combined = || {
        // Every term may come from the title or the keywords.
        let hay = item.search_fragments().concat();
        fuzzy_match_terms(query, &hay)
    };
    match title {
        Some(FuzzyMatch { score, positions }) => Some((score + 30, positions)),
        None => combined().map(|m| (m.score - 10, Vec::new())),
    }
}

/// Compare only launchable Recent profile rows. The catalog bounds this
/// list to the Recent history limit (12), independent of themes and actions.
fn recent_profile_rows_with_identity(items: &[Item]) -> Vec<usize> {
    let recent: Vec<_> = items.iter().enumerate().filter_map(|(index, item)| {
        if item.source == Source::Recent && item.enabled
            && let Command::OpenProfile(id) = &item.command
        {
            Some((index, item, id))
        } else {
            None
        }
    }).collect();
    recent.iter().filter_map(|&(index, item, id)| {
        recent.iter().any(|&(_, other, other_id)| {
            other_id != id && item.title == other.title && item.detail == other.detail
        }).then_some(index)
    }).collect()
}

impl Palette {
    pub fn new(items: Vec<Item>) -> Self {
        let recent_with_identity = recent_profile_rows_with_identity(&items);
        let mut p = Self { items, recent_with_identity, recent_display: Vec::new(),
            query: String::new(), filter: None, hits: Vec::new(), source_counts: OnceLock::new(),
            selected: 0, page: 8 };
        p.refresh();
        p
    }

    /// The caller appends labels in catalog order, only for Recent items whose
    /// display differs from the canonical search detail.
    pub(crate) fn with_recent_display(mut self, labels: Vec<(usize, String)>) -> Self {
        debug_assert!(labels.windows(2).all(|pair| pair[0].0 < pair[1].0));
        debug_assert!(labels.iter().all(|(index, _)| {
            self.items.get(*index).is_some_and(|item| item.source == Source::Recent)
        }));
        self.recent_display = labels;
        self
    }

    /// Replace only the named actions. An empty replacement removes stale Open
    /// and Save rows. Unrelated commands and their display-only metadata stay
    /// frozen, even when a read finishes during a scoped search or navigation.
    pub(crate) fn replace_layout_rows(&mut self, rows: Vec<Item>) {
        debug_assert!(rows.iter().all(|it| it.source == Source::Action && it.command.is_named_layout()));
        if self.items.iter().filter(|it| it.command.is_named_layout()).eq(&rows) { return; }
        let removed: Vec<_> = self.items.iter().enumerate()
            .filter_map(|(i, it)| it.command.is_named_layout().then_some(i)).collect();
        let compact = |i| i - removed.partition_point(|&old| old < i);
        let at = compact(self.items.iter().position(|it| it.source != Source::Action).unwrap_or(self.items.len()));
        let count = rows.len();
        let remap = |index| { let i = compact(index); if i < at { i } else { i + count } };
        let previous = self.hits.get(self.selected).and_then(|hit| {
            let cmd = &self.items[hit.item].command;
            if cmd.is_named_layout() { rows.iter().position(|it| &it.command == cmd).map(|i| at + i) }
            else { Some(remap(hit.item)) }
        });
        self.items.retain(|it| !it.command.is_named_layout());
        self.items.splice(at..at, rows);
        for index in &mut self.recent_with_identity { *index = remap(*index); }
        for (index, _) in &mut self.recent_display { *index = remap(*index); }
        self.hits.clear();
        self.refresh();
        if let Some(row) = previous.and_then(|item| self.hits.iter().position(|hit| hit.item == item)) {
            self.selected = row;
        }
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }
    /// Rendered subtitle only. Leave the underlying search detail and rank
    /// untouched, and do not use profile endpoints or launch options here.
    pub fn display_detail(&self, index: usize) -> String {
        let item = &self.items[index];
        let detail = self.recent_display.binary_search_by_key(&index, |(row, _)| *row)
            .ok().map_or(item.detail.as_str(), |position| self.recent_display[position].1.as_str());
        if self.recent_with_identity.binary_search(&index).is_ok()
            && let Command::OpenProfile(id) = &item.command
        {
            if detail.is_empty() { id.clone() } else { format!("{id} · {detail}") }
        } else {
            detail.to_owned()
        }
    }
    pub fn query(&self) -> &str {
        &self.query
    }
    pub fn hits(&self) -> &[Hit] {
        &self.hits
    }
    pub fn selected_index(&self) -> Option<usize> {
        (!self.hits.is_empty()).then_some(self.selected)
    }
    pub fn selected(&self) -> Option<&Item> {
        self.hits.get(self.selected).map(|h| &self.items[h.item])
    }
    /// The effective source scope: an explicit sigil wins over the Tab filter.
    pub fn scope(&self) -> Option<Source> {
        parse_query(&self.query).0.or(self.filter)
    }

    pub fn set_query(&mut self, q: impl Into<String>) {
        self.query = q.into();
        self.refresh();
    }
    pub fn push_str(&mut self, s: &str) {
        self.query.push_str(s);
        self.refresh();
    }
    pub fn backspace(&mut self) {
        self.query.pop();
        self.refresh();
    }
    pub fn clear(&mut self) {
        self.query.clear();
        self.refresh();
    }

    /// Tab: All → Actions → Profiles → Themes → Recent → All (Shift-Tab reverses).
    pub fn cycle_filter(&mut self, forward: bool) {
        let order: [Option<Source>; 5] =
            [None, Some(Source::Action), Some(Source::Profile), Some(Source::Theme), Some(Source::Recent)];
        let at = order.iter().position(|s| *s == self.filter).unwrap_or(0);
        let next = if forward { (at + 1) % order.len() } else { (at + order.len() - 1) % order.len() };
        self.set_filter(order[next]);
    }
    pub fn set_filter(&mut self, filter: Option<Source>) {
        if self.filter != filter {
            self.filter = filter;
            // A typed sigil still owns the effective scope. Remember the chip
            // for later without changing the results or their keyboard selection.
            if parse_query(&self.query).0.is_none() { self.rebuild_hits(true); }
        }
    }
    pub fn filter(&self) -> Option<Source> {
        self.filter
    }

    fn refresh(&mut self) {
        self.rebuild_hits(false);
    }

    fn rebuild_hits(&mut self, keep_selection: bool) {
        self.source_counts.take();
        // While filtering, the catalog is immutable. Anchoring by its item index
        // keeps different commands with the same visible title distinct.
        let previous = self.hits.get(self.selected).map(|hit| hit.item);
        let (sigil, text) = parse_query(&self.query);
        let scope = sigil.or(self.filter);
        let text = text.to_owned();
        let mut hits: Vec<Hit> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| scope.is_none_or(|s| it.source == s))
            .filter_map(|(i, it)| {
                let (score, title_positions) = rank(it, &text)?;
                let enabled_bias = if it.enabled { 0 } else { -40 };
                Some(Hit { item: i, score: score + it.source.weight() + enabled_bias, title_positions })
            })
            .collect();
        if !text.trim().is_empty() {
            // Stable: equal scores keep catalog order.
            hits.sort_by(|a, b| b.score.cmp(&a.score));
        } else {
            // No query: recent first, then catalog order, disabled items last.
            hits.sort_by_key(|h| {
                let it = &self.items[h.item];
                (!it.enabled, it.source != Source::Recent)
            });
        }
        self.hits = hits;
        // Text edits choose the best new match. Source navigation keeps the
        // exact selected item when it survives, including in a nonempty search.
        self.selected = previous
            .filter(|_| keep_selection || text.is_empty())
            .and_then(|item| self.hits.iter().position(|hit| hit.item == item))
            .unwrap_or(0);
    }

    pub fn bump(&mut self, delta: i32) {
        let n = self.hits.len();
        if n == 0 {
            return;
        }
        // Single steps wrap; that matches every launcher users already know.
        self.selected = (self.selected as i64 + delta as i64).rem_euclid(n as i64) as usize;
    }

    pub fn page_move(&mut self, forward: bool) {
        let n = self.hits.len();
        if n == 0 {
            return;
        }
        let step = self.page.max(1);
        self.selected = if forward { (self.selected + step).min(n - 1) } else { self.selected.saturating_sub(step) };
    }

    pub fn home(&mut self) {
        self.selected = 0;
    }
    pub fn end(&mut self) {
        self.selected = self.hits.len().saturating_sub(1);
    }
    pub fn select(&mut self, row: usize) -> bool {
        if row < self.hits.len() {
            self.selected = row;
            true
        } else {
            false
        }
    }

    /// The command to run on Enter, if the selection is enabled.
    pub fn accept(&self) -> Option<Command> {
        self.selected().filter(|i| i.enabled).map(|i| i.command.clone())
    }

    /// Count of hits per source under the current text (ignoring the scope), for the filter chips.
    pub fn counts(&self) -> [(Source, usize); 4] {
        *self.source_counts.get_or_init(|| {
            let (sigil, text) = parse_query(&self.query);
            let scope = sigil.or(self.filter);
            Source::ALL.map(|source| {
                let count = match scope {
                    None => self.hits.iter().filter(|h| self.items[h.item].source == source).count(),
                    Some(visible) if visible == source => self.hits.len(),
                    // Hidden sources have no ranked hits. For chip counts only
                    // match existence matters. The title is already a prefix of
                    // rank's combined search text; keep the same separators/cap.
                    Some(_) => self.items.iter().filter(|it| {
                        it.source == source && matches_terms(text, it.search_fragments().into_iter().flat_map(str::chars))
                    }).count(),
                };
                (source, count)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Vec<Item> {
        vec![
            Item::new(Source::Action, "New tab", Command::Action("new-tab".into())).keywords("create 新建 标签"),
            Item::new(Source::Action, "Split right", Command::Action("split-right".into())).keywords("分屏 horizontal"),
            Item::new(Source::Action, "Split bottom", Command::Action("split-bottom".into())),
            Item::new(Source::Action, "Settings", Command::Action("settings".into())).keywords("preferences 设置"),
            Item::new(Source::Action, "Reopen closed tab", Command::Action("reopen-tab".into())).enabled(false),
            Item::new(Source::Profile, "Local shell", Command::OpenProfile("local:demo".into())).detail("local"),
            Item::new(Source::Profile, "prod-db", Command::OpenProfile("ssh:prod".into())).detail("ssh · db.example"),
            Item::new(Source::Theme, "Tabby Default", Command::ApplyTheme("Tabby Default".into())),
            Item::new(Source::Theme, "Solarized Dark", Command::ApplyTheme("Solarized Dark".into())),
            Item::new(Source::Recent, "prod-db", Command::OpenProfile("ssh:prod".into())).detail("2 min ago"),
        ]
    }

    fn titles(p: &Palette) -> Vec<(Source, String)> {
        p.hits().iter().map(|h| (p.items()[h.item].source, p.items()[h.item].title.clone())).collect()
    }

    #[test]
    fn empty_query_lists_recent_first_and_disabled_last() {
        let p = Palette::new(catalog());
        let t = titles(&p);
        assert_eq!(t.len(), 10);
        assert_eq!(t[0], (Source::Recent, "prod-db".into()));
        assert_eq!(t.last().unwrap().1, "Reopen closed tab");
    }

    #[test]
    fn fuzzy_ranks_word_start_matches_first() {
        let mut p = Palette::new(catalog());
        p.set_query("sr");
        assert_eq!(p.selected().unwrap().title, "Split right");
        p.set_query("sol");
        assert_eq!(p.selected().unwrap().title, "Solarized Dark");
    }

    #[test]
    fn keywords_match_with_lower_rank_and_no_title_highlight() {
        let mut p = Palette::new(catalog());
        p.set_query("分屏");
        let top = &p.hits()[0];
        assert_eq!(p.items()[top.item].title, "Split right");
        assert!(top.title_positions.is_empty());
        p.set_query("ssh db");
        assert!(titles(&p).iter().any(|(_, t)| t == "prod-db"));
    }

    #[test]
    fn sigils_scope_sources() {
        let mut p = Palette::new(catalog());
        p.set_query("#");
        assert!(titles(&p).iter().all(|(s, _)| *s == Source::Theme));
        assert_eq!(p.scope(), Some(Source::Theme));
        p.set_query("@ prod");
        assert_eq!(titles(&p), vec![(Source::Profile, "prod-db".into())]);
        p.set_query("> set");
        assert_eq!(p.selected().unwrap().title, "Settings");
        assert_eq!(parse_query("  ~x"), (Some(Source::Recent), "x"));
        assert_eq!(parse_query("plain"), (None, "plain"));
    }

    #[test]
    fn tab_cycles_filters_and_keeps_selection_when_possible() {
        let mut p = Palette::new(catalog());
        p.bump(1); // "New tab"
        assert_eq!(p.selected().unwrap().title, "New tab");
        p.cycle_filter(true);
        assert_eq!(p.filter(), Some(Source::Action));
        assert_eq!(p.selected().unwrap().title, "New tab");
        p.cycle_filter(true);
        assert_eq!(p.filter(), Some(Source::Profile));
        assert_eq!(p.selected().unwrap().source, Source::Profile);
        for _ in 0..3 { p.cycle_filter(true); }
        assert_eq!(p.filter(), None);
        p.cycle_filter(false);
        assert_eq!(p.filter(), Some(Source::Recent));
    }

    #[test]
    fn changing_source_keeps_exact_highlight_for_committed_search_text() {
        let recent = |id: &str| Item::new(Source::Recent, "同名", Command::OpenProfile(id.into())).detail("刚刚");
        let mut p = Palette::new(vec![recent("first"), recent("second"),
            Item::new(Source::Action, "同名", Command::Action("other".into()))]);
        p.set_query("同名");
        p.bump(1);
        let chosen = Command::OpenProfile("second".into());
        assert_eq!(p.selected().unwrap().command, chosen);
        // Shift+Tab: All -> Recent. Both titles match; the same item must stay selected.
        p.cycle_filter(false);
        assert_eq!(p.scope(), Some(Source::Recent));
        assert_eq!(p.selected().unwrap().command, chosen);
        // Tab back to All still includes it. Only a scope that hides it falls back.
        p.cycle_filter(true);
        assert_eq!(p.selected().unwrap().command, chosen);
        p.set_filter(Some(Source::Action));
        assert_eq!(p.selected().unwrap().command, Command::Action("other".into()));
        p.set_filter(None);
        assert_eq!(p.selected().unwrap().command, Command::Action("other".into()));
        p.set_query("同");
        assert_eq!(p.selected().unwrap().command, Command::OpenProfile("first".into()));
    }

    #[test]
    fn tab_under_a_typed_source_sigil_never_retargets_the_highlight() {
        let mut p = Palette::new(vec![
            Item::new(Source::Recent, "同名", Command::OpenProfile("first".into())),
            Item::new(Source::Recent, "同名", Command::OpenProfile("second".into())),
        ]);
        p.set_query("~ 同名");
        p.end();
        let hits = p.hits().to_vec();
        for forward in [true, false] {
            p.cycle_filter(forward);
            assert_eq!(p.scope(), Some(Source::Recent));
            assert_eq!(p.filter(), forward.then_some(Source::Action));
            assert_eq!(p.hits(), hits);
            assert_eq!(p.selected().unwrap().command, Command::OpenProfile("second".into()));
        }
    }

    #[test]
    fn empty_scope_change_preserves_the_exact_same_named_recent() {
        let first = Command::OpenProfile("local:shared-a".into());
        let second = Command::OpenProfile("local:shared-b".into());
        let mut p = Palette::new(vec![
            Item::new(Source::Recent, "Same title", first.clone()).detail("just now"),
            Item::new(Source::Recent, "Same title", second.clone()).detail("just now"),
            Item::new(Source::Profile, "Same title", second.clone()),
        ]);
        assert_eq!(p.accept(), Some(first.clone()));
        p.bump(1);
        assert_eq!(p.accept(), Some(second.clone()));
        p.cycle_filter(false);
        assert_eq!(p.scope(), Some(Source::Recent));
        assert_eq!(p.selected_index(), Some(1));
        assert_eq!(p.accept(), Some(second.clone()));
        p.set_query("~");
        assert_eq!(p.accept(), Some(second.clone()));
        p.clear();
        assert_eq!(p.accept(), Some(second.clone()));
        p.set_filter(None);
        assert_eq!(p.selected_index(), Some(1));
        assert_eq!(p.accept(), Some(second.clone()));
        p.set_filter(Some(Source::Profile));
        assert_eq!(p.selected().unwrap().source, Source::Profile);
        assert_eq!(p.accept(), Some(second));
        p.set_filter(Some(Source::Recent));
        assert_eq!(p.selected_index(), Some(0));
        assert_eq!(p.accept(), Some(first));
    }

    #[test]
    fn recent_identity_is_only_shown_for_indistinguishable_different_profiles() {
        let profile = |source, name, id: &str, detail| {
            Item::new(source, name, Command::OpenProfile(id.into())).detail(detail)
        };
        let list = vec![
            profile(Source::Recent, "同名", "local:alpha", "2 min ago"),
            profile(Source::Recent, "同名", "local:bravo", "2 min ago"),
            profile(Source::Recent, "同名", "local:older", "3 min ago"),
            profile(Source::Recent, "Different", "local:different", "2 min ago"),
            profile(Source::Profile, "同名", "local:not-recent", "2 min ago"),
            profile(Source::Recent, "Solo", "local:solo", "2 min ago"),
            profile(Source::Recent, "Solo", "local:solo", "2 min ago"),
            profile(Source::Recent, "Solo", "local:disabled", "2 min ago").enabled(false),
        ];
        let p = Palette::new(list.clone());
        assert_eq!(p.items(), list);
        assert_eq!((0..list.len()).map(|i| p.display_detail(i)).collect::<Vec<_>>(), [
            "local:alpha · 2 min ago", "local:bravo · 2 min ago",
            "3 min ago", "2 min ago", "2 min ago", "2 min ago", "2 min ago", "2 min ago",
        ]);
    }

    #[test]
    fn localized_recent_age_never_changes_indexed_detail_or_target() {
        let items = vec![
            Item::new(Source::Recent, "同名", Command::OpenProfile("local:alpha".into()))
                .detail("2 min ago").keywords("local:alpha recent 最近"),
            Item::new(Source::Recent, "同名", Command::OpenProfile("local:bravo".into()))
                .detail("2 min ago").keywords("local:bravo recent 最近"),
            Item::new(Source::Recent, "普通", Command::OpenProfile("local:plain".into()))
                .detail("1 h ago").keywords("local:plain recent 最近"),
            Item::new(Source::Profile, "配置", Command::OpenProfile("local:base".into()))
                .detail("local profile"),
        ];
        let mut original = Palette::new(items.clone());
        let mut localized = Palette::new(items.clone()).with_recent_display(vec![
            (0, "2 分钟前".into()),
            (1, "2 分钟前".into()),
            (2, "1 小时前".into()),
        ]);
        assert_eq!(localized.items(), items);
        assert_eq!(original.display_detail(0), "local:alpha · 2 min ago");
        assert_eq!(localized.display_detail(0), "local:alpha · 2 分钟前");
        assert_eq!(localized.display_detail(1), "local:bravo · 2 分钟前");
        assert_eq!(localized.display_detail(2), "1 小时前");
        assert_eq!(localized.display_detail(3), "local profile");
        for query in ["", "~", "同名", "分钟前", "2 min ago", "ago", "local:bravo", "1 h"] {
            original.set_query(query);
            localized.set_query(query);
            assert_eq!(localized.hits(), original.hits(), "{query}");
            assert_eq!(localized.selected_index(), original.selected_index(), "{query}");
            assert_eq!(localized.accept(), original.accept(), "{query}");
        }
    }

    #[test]
    fn recent_display_identity_does_not_change_search_or_filtered_selection() {
        let mut p = Palette::new(vec![
            Item::new(Source::Recent, "Same", Command::OpenProfile("local:alpha".into()))
                .detail("2 min ago"),
            Item::new(Source::Recent, "Same", Command::OpenProfile("local:bravo".into()))
                .detail("2 min ago"),
            Item::new(Source::Action, "New tab", Command::Action("new-tab".into())),
        ]);
        p.bump(1);
        p.cycle_filter(false);
        assert_eq!(p.selected_index(), Some(1));
        assert_eq!(p.accept(), Some(Command::OpenProfile("local:bravo".into())));
        assert_eq!(p.display_detail(p.hits()[1].item), "local:bravo · 2 min ago");
        // No keywords on purpose: a rendering-only suffix is not searchable.
        p.set_query("bravo");
        assert!(p.hits().is_empty());
        p.set_query("same");
        assert_eq!(p.hits().iter().map(|hit| hit.item).collect::<Vec<_>>(), [0, 1]);
        assert_eq!(p.hits()[0].score, p.hits()[1].score);
        assert_eq!(p.hits()[0].title_positions, p.hits()[1].title_positions);
    }

    #[test]
    fn late_layout_rows_preserve_scoped_query_selection_and_display_identity() {
        let prof = |s, id: &str| Item::new(s, "Same", Command::OpenProfile(id.into())).detail("recent");
        let mut p = Palette::new(vec![prof(Source::Profile, "a"), prof(Source::Recent, "a"),
            prof(Source::Recent, "b")]).with_recent_display(vec![(1, "刚刚".into()), (2, "刚刚".into())]);
        p.page = 3;
        p.set_filter(Some(Source::Recent));
        p.set_query("Same");
        p.bump(1);
        assert_eq!(p.accept(), Some(Command::OpenProfile("b".into())));
        p.replace_layout_rows(vec![Item::new(Source::Action, "Same", Command::OpenNamedLayout("Same".into()))]);
        assert_eq!((p.query(), p.filter(), p.page), ("Same", Some(Source::Recent), 3));
        assert_eq!(p.selected_index(), Some(1));
        let it = &p.hits()[1];
        assert_eq!(p.items()[it.item].source, Source::Recent);
        assert_eq!(p.accept(), Some(Command::OpenProfile("b".into())));
        assert_eq!(p.display_detail(it.item), "b · 刚刚");
        p.set_filter(Some(Source::Action));
        assert_eq!(p.accept(), Some(Command::OpenNamedLayout("Same".into())));
    }

    #[test]
    fn late_layout_can_populate_an_empty_query_without_retargeting_a_nonempty_one() {
        let mut p = Palette::new(vec![]);
        p.set_query("open");
        let row = |name: &str| Item::new(Source::Action, name, Command::OpenNamedLayout(name.into())).keywords("open");
        p.replace_layout_rows(vec![row("Shop"), row("Night")]);
        p.end();
        let selected = p.accept();
        // A much better exact match was discovered in the background. The
        // already-highlighted row remains the user's chosen launch target.
        p.replace_layout_rows(vec![row("open"), row("Night"), row("Shop")]);
        assert_eq!(p.accept(), selected);
        assert_eq!(p.items()[p.hits()[0].item].title, "open");
    }

    #[test]
    fn failed_catalog_removes_save_and_open_but_keeps_exact_scoped_recent_across_repair() {
        let save = Item::new(Source::Action, "Same", Command::SaveNamedLayout { tab_id: 7, name: "Source".into() });
        let open = |name: &str| Item::new(Source::Action, "Same", Command::OpenNamedLayout(name.into()));
        let profile = |source, id: &str| Item::new(source, "Same", Command::OpenProfile(id.into())).detail("just now");
        let mut p = Palette::new(vec![save.clone(), open("Old"), profile(Source::Profile, "b"),
            profile(Source::Recent, "a"), profile(Source::Recent, "b")])
            .with_recent_display(vec![(3, "刚刚".into()), (4, "刚刚".into())]);
        p.set_filter(Some(Source::Theme)); // The typed sigil overrides, but does not erase, the chip.
        p.set_query("~ Same");
        p.end();
        for rows in [vec![], vec![save.clone(), open("Fresh")]] {
            let repair = !rows.is_empty();
            p.replace_layout_rows(rows);
            assert_eq!((p.query(), p.scope(), p.filter()), ("~ Same", Some(Source::Recent), Some(Source::Theme)));
            let i = p.hits()[p.selected_index().unwrap()].item;
            assert_eq!(p.items()[i].source, Source::Recent);
            assert_eq!(p.display_detail(i), "b · 刚刚");
            assert_eq!(p.accept(), Some(Command::OpenProfile("b".into())));
            let named = p.items().iter().filter(|it| it.command.is_named_layout()).map(|it| &it.command).collect::<Vec<_>>();
            if repair { assert_eq!(named, [&save.command, &Command::OpenNamedLayout("Fresh".into())]); }
            else { assert!(named.is_empty()); }
        }
    }

    #[test]
    fn unavailable_catalog_cannot_accept_a_vanished_name_and_an_empty_repair_stays_empty() {
        let mut p = Palette::new(vec![Item::new(Source::Action, "Old", Command::OpenNamedLayout("Old".into())),
            Item::new(Source::Action, "New tab", Command::Action("new-tab".into()))]);
        p.set_query("> Old");
        assert!(matches!(p.accept(), Some(Command::OpenNamedLayout(_))));
        for _ in 0..2 {
            p.replace_layout_rows(vec![]);
            assert!(p.hits().is_empty());
            assert_eq!(p.accept(), None);
            assert_eq!(p.query(), "> Old");
        }
        p.set_query("New tab");
        assert_eq!(p.accept(), Some(Command::Action("new-tab".into())));
    }

    #[test]
    fn navigation_wraps_pages_clamp_and_typing_resets() {
        let mut p = Palette::new(catalog());
        p.page = 4;
        p.bump(-1);
        assert_eq!(p.selected_index(), Some(9));
        p.bump(1);
        assert_eq!(p.selected_index(), Some(0));
        p.page_move(true);
        assert_eq!(p.selected_index(), Some(4));
        p.page_move(true);
        p.page_move(true);
        assert_eq!(p.selected_index(), Some(9));
        p.page_move(false);
        assert_eq!(p.selected_index(), Some(5));
        p.home();
        assert_eq!(p.selected_index(), Some(0));
        p.end();
        assert_eq!(p.selected_index(), Some(9));
        p.push_str("s");
        assert_eq!(p.selected_index(), Some(0));
        assert!(!p.select(99));
    }

    #[test]
    fn accept_refuses_disabled_items_and_empty_results() {
        let mut p = Palette::new(catalog());
        p.set_query("reopen");
        assert_eq!(p.selected().unwrap().title, "Reopen closed tab");
        assert_eq!(p.accept(), None);
        p.set_query("zzzz");
        assert!(p.hits().is_empty());
        assert_eq!(p.accept(), None);
        p.bump(1); // no panic on empty
        p.set_query("new");
        assert_eq!(p.accept(), Some(Command::Action("new-tab".into())));
    }

    #[test]
    fn counts_ignore_scope() {
        let mut p = Palette::new(catalog());
        p.set_query("#prod");
        let counts = p.counts();
        assert_eq!(counts[1], (Source::Profile, 1));
        assert_eq!(counts[3], (Source::Recent, 1));
        assert_eq!(counts[2], (Source::Theme, 0));
    }

    #[test]
    fn chip_counts_agree_with_unscoped_ranking_after_edits_filters_and_catalog_changes() {
        let mut items = catalog();
        items.push(Item::new(Source::Theme, "界".repeat(254), Command::ApplyTheme("edge".into()))
            .detail("Kİ").keywords("invisible"));
        let mut p = Palette::new(items);
        let check = |p: &Palette| {
            let (_, text) = parse_query(p.query());
            let expected = Source::ALL.map(|s| (s, p.items().iter()
                .filter(|it| it.source == s && rank(it, text).is_some()).count()));
            assert_eq!(p.counts(), expected, "{:?} {:?}", p.query(), p.filter());
            assert_eq!(p.counts(), expected); // repaint with unchanged model
        };
        for query in ["", " ", "  @ prod", "分屏", "kl", "界 k", "ki", "invisible",
            "db ssh", "  s h", "reopen", "#设置", "zz"] {
            p.set_query(query);
            for scope in [None, Some(Source::Profile), Some(Source::Theme), Some(Source::Recent)] {
                p.set_filter(scope);
                check(&p);
            }
        }
        p.clear();
        p.push_str("~split");
        check(&p);
        for _ in 0..2 { p.backspace(); check(&p); }
        p.cycle_filter(true);
        p.replace_layout_rows(vec![Item::new(Source::Action, "Split layout",
            Command::OpenNamedLayout("team".into()))]);
        check(&p);
        p.replace_layout_rows(vec![]);
        check(&p);
    }

    #[test]
    fn backspace_and_clear() {
        let mut p = Palette::new(catalog());
        p.push_str("spl");
        p.backspace();
        assert_eq!(p.query(), "sp");
        p.clear();
        assert_eq!(p.hits().len(), 10);
    }
}
