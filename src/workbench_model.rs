//! Typed workspace actions and a fixed snapshot of already-open destinations.
use std::cell::{Ref, RefCell};

use crate::i18n::Locale;
use crate::line_edit::Entry;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DeckAction {
    Find,
    SplitRight,
    SplitBottom,
    FocusNext,
    OpenProfile,
    NewTab,
    NextTab,
    PreviousTab,
    Settings,
    ToggleFocus,
    RenameTab,
    SwapPanes,
}

impl DeckAction {
    pub fn id(self) -> &'static str {
        match self {
            Self::Find => "search",
            Self::SplitRight => "split-right",
            Self::SplitBottom => "split-bottom",
            Self::FocusNext => "pane-nav-next",
            Self::OpenProfile => "profile-selector",
            Self::NewTab => "new-tab",
            Self::NextTab => "next-tab",
            Self::PreviousTab => "previous-tab",
            Self::Settings => "settings",
            Self::ToggleFocus => "pane-maximize",
            Self::RenameTab => "workspace-rename-tab",
            Self::SwapPanes => "workspace-swap-panes",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Row {
    pub action: DeckAction,
    pub group: &'static str,
    pub title: &'static str,
    pub detail: &'static str,
    pub selected: bool,
}

#[derive(Clone, Copy)]
struct Item {
    action: DeckAction,
    group: &'static str,
    title: &'static str,
    detail: &'static str,
    aliases: &'static str,
}

macro_rules! item {
    ($action:ident, $group:literal, $title:literal, $detail:literal, $aliases:literal) => {
        Item { action: DeckAction::$action, group: $group, title: $title, detail: $detail,
               aliases: $aliases }
    };
}

const CATALOG: &[Item] = &[
    item!(Find, "Pane", "Search history", "Search this pane's scrollback", "search history scrollback 搜索 查找 历史"),
    item!(SplitRight, "Pane", "Split right", "Open a side-by-side pane", "horizontal side by side 左右 右侧 横向 分屏"),
    item!(SplitBottom, "Pane", "Split bottom", "Open a pane below this one", "vertical down below 上下 下方 纵向 分屏"),
    item!(FocusNext, "Pane", "Focus next pane", "Move focus within this tab", "switch cycle 窗格 焦点 切换"),
    item!(ToggleFocus, "Pane", "Toggle pane zoom", "Maximize this pane or restore the split", "maximize restore toggle 全屏 最大化 恢复"),
    item!(OpenProfile, "Workspace", "Open profile picker", "Browse saved profiles without connecting yet", "connection sessions profile chooser 连接 配置 会话"),
    item!(NewTab, "Workspace", "New tab", "Open the configured default profile", "create terminal tab 新建 标签"),
    item!(NextTab, "Workspace", "Next tab", "Switch to the next tab", "tab switch 下一 标签"),
    item!(PreviousTab, "Workspace", "Previous tab", "Switch to the previous tab", "tab switch 上一 标签"),
    item!(Settings, "Preferences", "Open Settings", "Change appearance, shortcuts, or terminal preferences", "preferences options theme font 设置 外观 快捷键"),
    item!(RenameTab, "Workspace", "Rename tab", "Give this open tab a searchable name", "rename label name nickname title 标签 命名 改名"),
    item!(SwapPanes, "Pane", "Swap pane positions", "Exchange two panes without restarting them", "swap exchange move rearrange pane 分屏 窗格 换位 交换 互换"),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Target {
    // Like a pane row, a tab row remembers where its label would land.
    Tab { tab: u64, pane: u64 },
    Pane { tab: u64, pane: u64 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Scope {
    Actions,
    Sessions,
    RenameTab(u64),
    SwapPanes(u64),
}

impl Scope {
    pub(crate) fn page_len(self) -> usize {
        match self {
            Self::Actions => 5,
            Self::Sessions => 4,
            Self::RenameTab(_) | Self::SwapPanes(_) => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Choice {
    Action(DeckAction),
    Jump(Target),
    SaveTabName(u64),
    SwapPanes { tab: u64, destination: u64 },
}

const UNTITLED_TERMINAL: &str = "Untitled terminal";

#[derive(Clone, Debug)]
pub(crate) enum DestinationTitle {
    Literal(String),
    Untitled,
}

impl DestinationTitle {
    fn source(&self) -> &str {
        match self {
            Self::Literal(title) => title,
            Self::Untitled => UNTITLED_TERMINAL,
        }
    }

    pub(crate) fn display(&self, locale: Locale) -> &str {
        match self {
            Self::Literal(title) => title,
            Self::Untitled => locale.text(UNTITLED_TERMINAL),
        }
    }

    fn search_rank(&self, locale: Locale, metadata: &str, query: &str) -> Option<(bool, u32)> {
        // Preserve the order and default target of existing matches. Only
        // true placeholders get a second chance under the displayed label.
        rank(&self.source().to_lowercase(), metadata, query).map(|score| (false, score))
            .or_else(|| {
                if !matches!(self, Self::Untitled) || locale == Locale::English { return None; }
                rank(self.display(locale), metadata, query).map(|score| (true, score))
            })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Destination {
    pub target: Target,
    pub title: DestinationTitle,
    pub location: String,
    /// The explicit label on a pane’s parent, never an inferred shell title.
    pub parent_label: Option<String>,
    pub tab_number: usize,
    pub pane_number: Option<usize>,
    pub pane_count: usize,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DestinationRow<'a> {
    pub destination: &'a Destination,
    pub selected: bool,
}

fn rank(title: &str, aliases: &str, query: &str) -> Option<u32> {
    let mut score = if title == query { 0 } else if title.starts_with(query) { 1 } else { 2 };
    for term in query.split_whitespace() {
        score += if title.split_whitespace().any(|word| word == term) { 0 }
        else if title.split_whitespace().any(|word| word.starts_with(term)) { 1 }
        else if title.contains(term) { 2 }
        else if aliases.split_whitespace().any(|word| word == term) { 3 }
        else if aliases.contains(term) { 4 }
        else { return None; };
    }
    Some(score)
}

pub(crate) fn tab_name(value: &str) -> Result<Option<String>, &'static str> {
    if value.chars().any(|ch| ch.is_control() || matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}'
        | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')) {
        return Err("Use one line without hidden direction controls.");
    }
    let value = value.trim();
    if value.chars().count() > 64 { return Err("Use 64 characters or fewer."); }
    Ok((!value.is_empty()).then(|| value.to_owned()))
}

pub(crate) struct Deck {
    pub search: Entry,
    pub pane: u64,
    pub scope: Scope,
    locale: Locale,
    destinations: Vec<Destination>,
    // The locale and destination snapshot are fixed for this scope. The entry
    // may be edited directly (including by the IME); key the single cached
    // ordering on committed text, never on selection or a preedit string.
    destination_order: RefCell<Option<(String, Vec<usize>)>>,
    selected: usize,
    swap_destination: Option<u64>,
}

impl Deck {
    pub fn new(pane: u64, locale: Locale) -> Self {
        Self { search: Entry::default(), pane, scope: Scope::Actions, locale, destinations: Vec::new(),
            destination_order: RefCell::default(), selected: 0, swap_destination: None }
    }

    fn matching(&self) -> Vec<&'static Item> {
        let query = self.search.text().trim().to_lowercase();
        if query.is_empty() { return CATALOG.iter().collect(); }
        let mut results: Vec<_> = CATALOG.iter().filter_map(|item| {
            let display = self.locale.text(item.title);
            let translated = (display != item.title).then(|| display.to_lowercase());
            // Prefer the exact displayed translation, but keep legacy matches in
            // their original order ahead of any new partial-title matches.
            let score = if translated.as_deref() == Some(query.as_str()) {
                (0, 0)
            } else if let Some(score) = rank(&item.title.to_lowercase(), item.aliases, &query) {
                (1, score)
            } else {
                (2, rank(translated.as_deref()?, "", &query)?)
            };
            Some((score, item))
        }).collect();
        // Stable sort preserves catalog order when two actions match equally well.
        results.sort_by_key(|(score, _)| *score);
        results.into_iter().map(|(_, item)| item).collect()
    }

    pub fn rows(&self) -> Vec<Row> {
        let items = self.matching();
        let selected = self.selected.min(items.len().saturating_sub(1));
        items.into_iter().enumerate().map(|(index, item)| Row {
            action: item.action,
            group: item.group,
            title: self.locale.text(item.title),
            detail: item.detail,
            selected: index == selected,
        }).collect()
    }

    pub fn begin_tab_name(&mut self, id: u64, name: Option<String>) {
        self.set_scope(Scope::RenameTab(id), Vec::new());
        self.search = Entry::new(name.unwrap_or_default());
        self.search.select_all();
    }

    pub fn set_scope(&mut self, scope: Scope, destinations: Vec<Destination>) {
        if self.scope != scope {
            self.scope = scope;
            self.destinations = destinations;
            *self.destination_order.get_mut() = None;
            self.search = Entry::default();
            self.swap_destination = None;
            self.reset();
        }
    }

    pub fn swap_destination(&self) -> Option<u64> {
        self.swap_destination
    }

    pub fn select_swap_destination(&mut self, tab: u64, destination: u64) {
        if self.scope == Scope::SwapPanes(tab) && destination != self.pane {
            self.swap_destination = Some(destination);
        }
    }

    // Use the current live leaves, not a positional snapshot from opening the
    // overlay. A selection still identifies the same pane if its index shifts.
    pub fn bump_swap_destination(&mut self, tab: u64, valid: &[u64], forward: bool) {
        if self.scope != Scope::SwapPanes(tab) || valid.is_empty() { return; }
        let current = self.swap_destination.and_then(|id| valid.iter().position(|&pane| pane == id));
        let n = valid.len();
        let next = match (current, forward) {
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
            (None, true) => 0,
            (None, false) => n - 1,
        };
        self.select_swap_destination(tab, valid[next]);
    }

    fn rank_destinations(&self, text: &str) -> Vec<usize> {
        let query = text.trim().to_lowercase();
        if query.is_empty() { return (0..self.destinations.len()).collect(); }
        let terms: Vec<&str> = query.split_whitespace().collect();
        let mut filters = Vec::new();
        let mut words = Vec::new();
        let mut i = 0;
        while i < terms.len() {
            let is_pane = match terms[i] {
                "pane" | "窗格" | "分屏" => Some(true),
                "tab" | "标签" => Some(false),
                _ => None,
            };
            if let Some(is_pane) = is_pane
                && let Some(number) = terms.get(i + 1).and_then(|s| s.parse::<usize>().ok())
            {
                filters.push((is_pane, number));
                i += 2;
            } else {
                words.push(terms[i]);
                i += 1;
            }
        }
        let query = words.join(" ");
        let mut results: Vec<_> = self.destinations.iter().enumerate().filter_map(|(index, destination)| {
            if filters.iter().any(|&(is_pane, number)| {
                if is_pane { destination.pane_number != Some(number) } else { destination.tab_number != number }
            }) { return None; }
            let kind = match destination.target { Target::Tab { .. } => "标签 tab", Target::Pane { .. } => "分屏 窗格 pane" };
            let metadata = format!("{} {kind} {}", destination.location.to_lowercase(),
                destination.parent_label.as_deref().unwrap_or_default().to_lowercase());
            destination.title.search_rank(self.locale, &metadata, &query).map(|key| (key, index))
        }).collect();
        results.sort_by_key(|(score, _)| *score);
        results.into_iter().map(|(_, index)| index).collect()
    }

    fn matching_destinations(&self) -> Ref<'_, [usize]> {
        let text = self.search.text();
        if self.destination_order.borrow().as_ref().is_none_or(|(previous, _)| previous != text) {
            self.destination_order.replace(Some((text.to_owned(), self.rank_destinations(text))));
        }
        Ref::map(self.destination_order.borrow(), |cached| {
            cached.as_ref().expect("destination order was prepared").1.as_slice()
        })
    }

    pub fn destination_rows(&self) -> Vec<DestinationRow<'_>> {
        let results = self.matching_destinations();
        results.iter().enumerate().map(|(position, &index)| DestinationRow {
            destination: &self.destinations[index], selected: position == self.selected,
        }).collect()
    }

    /// Preview is based on the committed query even while composing a candidate.
    pub fn preview_target(&self) -> Option<Target> {
        if self.scope != Scope::Sessions { return None; }
        self.matching_destinations().get(self.selected).map(|&index| self.destinations[index].target)
    }

    pub fn choice(&self) -> Option<Choice> {
        if self.search.composition.active() { return None; }
        match self.scope {
            Scope::Actions => self.picked().map(Choice::Action),
            Scope::Sessions => self.preview_target().map(Choice::Jump),
            Scope::RenameTab(tab) if tab_name(self.search.text()).is_ok() => Some(Choice::SaveTabName(tab)),
            Scope::RenameTab(_) => None,
            Scope::SwapPanes(tab) => self.swap_destination.map(|destination| Choice::SwapPanes { tab, destination }),
        }
    }

    fn result_count(&self) -> usize {
        match self.scope {
            Scope::Actions => self.matching().len(),
            Scope::Sessions => self.matching_destinations().len(),
            Scope::RenameTab(_) | Scope::SwapPanes(_) => 0,
        }
    }

    pub fn bump(&mut self, direction: i32) {
        let len = self.result_count();
        if len == 0 { self.reset(); return; }
        let start = self.selected.min(len - 1) as i64;
        self.selected = (start + i64::from(direction)).rem_euclid(len as i64) as usize;
    }

    /// Move a visible page of results, without wrapping or editing the query.
    pub fn bump_page(&mut self, forward: bool) {
        let size = self.scope.page_len();
        if size == 0 || self.search.composition.active() { return; }
        let Some(last) = self.result_count().checked_sub(1) else { return; };
        let current = self.selected.min(last);
        self.selected = if forward {
            current.saturating_add(size).min(last)
        } else {
            current.saturating_sub(size)
        };
    }

    /// Reset the selection after a committed query edit, not during preedit.
    pub fn reset(&mut self) {
        self.selected = 0;
    }

    pub fn picked(&self) -> Option<DeckAction> {
        if self.search.composition.active() { return None; }
        self.rows().into_iter().find(|row| row.selected).map(|row| row.action)
    }
}

#[cfg(test)]
mod destination_search_tests;

#[cfg(test)]
mod tests {
    use super::*;
    fn deck(query: &str) -> Deck {
        let mut deck = Deck::new(42, Locale::English);
        assert!(deck.search.insert(query));
        deck
    }

    #[test]
    fn destinations_filter_by_unicode_title_and_location_without_conflating_duplicate_names() {
        let mut d = Deck::new(42, Locale::English);
        let a = Target::Pane { tab: 8, pane: 80 };
        let b = Target::Pane { tab: 9, pane: 90 };
        d.set_scope(Scope::Sessions, vec![
            Destination { target: a, title: DestinationTitle::Literal("日志 Build".into()), location: "Tab 01 · Pane 02".into(), tab_number: 1, pane_number: Some(2), pane_count: 2, parent_label: None },
            Destination { target: b, title: DestinationTitle::Literal("日志 Build".into()), location: "Tab 02 · Pane 01".into(), tab_number: 2, pane_number: Some(1), pane_count: 2, parent_label: None },
        ]);
        d.search.insert("日志 build");
        assert_eq!(d.choice(), Some(Choice::Jump(a)));
        d.bump(1);
        assert_eq!(d.choice(), Some(Choice::Jump(b)));
        d.search.select_all();
        d.search.insert("tab 02 日志");
        d.reset();
        assert_eq!(d.choice(), Some(Choice::Jump(b)));
        d.search.select_all();
        d.search.insert("标签 01 窗格 02");
        d.reset();
        assert_eq!(d.choice(), Some(Choice::Jump(a)));
        d.search.select_all();
        d.search.insert("tab 01 pane 01");
        d.reset();
        assert_eq!(d.choice(), None);
        d.search.select_all();
        d.search.insert("tab 02");
        d.reset();
        d.search.composition.mark("工程", None);
        assert_eq!(d.choice(), None);
        assert_eq!(d.preview_target(), Some(b));
        d.search.composition.clear();
        d.set_scope(Scope::Actions, vec![]);
        assert!(d.search.text().is_empty());
        assert_eq!(d.choice(), Some(Choice::Action(DeckAction::Find)));
    }

    #[test]
    fn untitled_display_is_searchable_without_reordering_existing_literal_matches() {
        use DestinationTitle::{Literal, Untitled};
        let tab = Target::Tab { tab: 1, pane: 11 };
        let left = Target::Pane { tab: 1, pane: 11 };
        let right = Target::Pane { tab: 1, pane: 12 };
        let chinese = Target::Pane { tab: 2, pane: 21 };
        let parent = Target::Pane { tab: 2, pane: 22 };
        let row = |target, title, tab_number, pane_number, parent_label: Option<&str>| Destination {
            target, title, location: format!("Tab {tab_number:02}"),
            parent_label: parent_label.map(str::to_owned), tab_number, pane_number, pane_count: 2,
        };
        for locale in [Locale::English, Locale::SimplifiedChinese] {
            let zh = locale == Locale::SimplifiedChinese;
            let mut deck = Deck::new(11, locale);
            deck.set_scope(Scope::Sessions, vec![
                row(tab, Untitled, 1, None, None),
                row(left, Untitled, 1, Some(1), None),
                row(right, Literal("Untitled terminal".into()), 1, Some(2), None),
                row(chinese, Literal("未命名终端".into()), 2, Some(1), None),
                row(parent, Literal("Worker".into()), 2, Some(2), Some("Trace 未命名终端")),
            ]);
            assert_eq!(Untitled.display(locale), if zh { "未命名终端" } else { "Untitled terminal" });
            assert_eq!(Literal("Untitled terminal".into()).display(locale), "Untitled terminal");
            assert_eq!(Literal("未命名终端".into()).display(locale), "未命名终端");
            for (query, expected) in [
                ("", vec![tab, left, right, chinese, parent]),
                ("UNTITLED terminal", vec![tab, left, right]),
                ("未命名终端", if zh { vec![chinese, parent, tab, left] } else { vec![chinese, parent] }),
                ("未命名", if zh { vec![chinese, parent, tab, left] } else { vec![chinese, parent] }),
                ("标签 01 窗格 01 未命名终端", if zh { vec![left] } else { vec![] }),
                ("标签 01 窗格 02 未命名终端", vec![]),
                ("tab 01 pane 02 untitled terminal", vec![right]),
                ("pane 02 未命名终端", vec![parent]),
                ("未命名终端 no-such-title", vec![]),
            ] {
                deck.search.select_all();
                deck.search.insert(query);
                deck.reset();
                let found: Vec<_> = deck.destination_rows().iter().map(|r| r.destination.target).collect();
                assert_eq!(found, expected, "{locale:?}: {query}");
                assert_eq!(deck.preview_target(), expected.first().copied(), "{query}");
                assert_eq!(deck.choice(), expected.first().copied().map(Choice::Jump), "{query}");
            }
        }
    }

    #[test]
    fn explicit_tab_name_scopes_pane_search_without_changing_exact_position_filters() {
        let tab = Target::Tab { tab: 7, pane: 72 };
        let left = Target::Pane { tab: 7, pane: 72 };
        let right = Target::Pane { tab: 7, pane: 71 };
        let other_tab = Target::Pane { tab: 8, pane: 81 };
        let duplicate_tab = Target::Pane { tab: 9, pane: 91 };
        let destination = |target, title: &str, tab_number, pane_number, parent_label: Option<&str>| {
            Destination { target, title: DestinationTitle::Literal(title.into()), location: format!("Tab {tab_number:02}"),
                parent_label: parent_label.map(str::to_owned), tab_number, pane_number, pane_count: pane_number.unwrap_or(1) }
        };
        let mut d = Deck::new(81, Locale::English);
        d.set_scope(Scope::Sessions, vec![
            destination(tab, "构建台 Alpha", 1, None, None),
            destination(left, "Same Shell", 1, Some(1), Some("构建台 Alpha")),
            destination(right, "Same Shell", 1, Some(2), Some("构建台 Alpha")),
            destination(other_tab, "Same Shell", 2, Some(2), Some("监控台")),
            destination(duplicate_tab, "Another Shell", 3, Some(2), Some("构建台 Alpha")),
        ]);
        for (query, expected) in [
            ("构建台 ALPHA", vec![tab, left, right, duplicate_tab]),
            ("构建台 alpha same pane 02", vec![right]),
            ("构建台 分屏 02", vec![right, duplicate_tab]),
            ("tab 03 构建台 pane 02", vec![duplicate_tab]),
            ("tab 02 构建台 pane 02", vec![]),
            ("tab 02 pane 02", vec![other_tab]),
            ("构建台 pane 01 pane 02", vec![]),
        ] {
            d.search.select_all();
            assert!(d.search.insert(query));
            d.reset();
            let actual: Vec<_> = d.destination_rows().iter().map(|r| r.destination.target).collect();
            assert_eq!(actual, expected, "{query}");
            assert_eq!(d.choice(), expected.first().copied().map(Choice::Jump), "{query}");
        }
    }

    #[test]
    fn tab_search_and_preview_keep_the_captured_landing_until_reopen() {
        let old = Target::Tab { tab: 7, pane: 73 };
        let exact = Target::Pane { tab: 7, pane: 73 };
        let fallback = Target::Tab { tab: 7, pane: 72 };
        let destination = |target, title: &str, pane_number| Destination {
            target, title: DestinationTitle::Literal(title.into()), location: "Tab 01".into(), parent_label: None,
            tab_number: 1, pane_number, pane_count: 2,
        };
        let mut d = Deck::new(42, Locale::English);
        d.set_scope(Scope::Sessions, vec![
            destination(old, "former focused shell", None),
            destination(exact, "former focused shell", Some(2)),
        ]);
        assert!(d.search.insert("former focused shell"));
        assert_eq!(d.preview_target(), Some(old));
        assert_eq!(d.choice(), Some(Choice::Jump(old)));
        d.bump(1);
        assert_eq!(d.choice(), Some(Choice::Jump(exact)));
        d.bump(-1);
        assert_eq!(d.choice(), Some(Choice::Jump(old)));

        d.set_scope(Scope::Actions, Vec::new());
        d.set_scope(Scope::Sessions, vec![destination(fallback, "surviving shell", None)]);
        assert!(d.search.insert("tab 01"));
        assert_eq!(d.preview_target(), Some(fallback));
        assert_eq!(d.choice(), Some(Choice::Jump(fallback)));
    }

    #[test]
    fn searches_title_words_and_localized_aliases_without_suggesting_raw_input() {
        assert_eq!(deck(" BOTTOM SPL ").picked(), Some(DeckAction::SplitBottom));
        assert_eq!(deck("分屏 右侧").picked(), Some(DeckAction::SplitRight));
        assert_eq!(deck("Open Settings").picked(), Some(DeckAction::Settings));
        assert_eq!(deck("echo 'opaque'").picked(), None);
        assert!(deck("ssh opaque.example").rows().is_empty());
    }

    #[test]
    fn every_displayed_action_title_resolves_to_the_same_choice_as_its_source_title() {
        for locale in [Locale::English, Locale::SimplifiedChinese] {
            let titles = Deck::new(42, locale).rows();
            for (item, row) in CATALOG.iter().zip(titles) {
                assert_eq!(row.title, locale.text(item.title));
                if locale == Locale::SimplifiedChinese {
                    assert_ne!(row.title, item.title, "missing title: {}", item.title);
                }
                for query in [row.title, item.title] {
                    let mut d = Deck::new(42, locale);
                    assert!(d.search.insert(query));
                    assert_eq!(d.choice(), Some(Choice::Action(item.action)), "{locale:?}: {query}");
                    assert_eq!(d.rows()[0].title, row.title);
                }
            }
        }
    }

    #[test]
    fn localized_partial_matches_keep_legacy_order_and_wait_for_ime_commit() {
        for query in ["设置", "历史", "分屏 右侧", " BOTTOM SPL ", "echo 'opaque'"] {
            let expected: Vec<_> = deck(query).rows().into_iter().map(|r| r.action).collect();
            let mut localized = Deck::new(42, Locale::SimplifiedChinese);
            assert!(localized.search.insert(query));
            let actual: Vec<_> = localized.rows().into_iter().map(|r| r.action).collect();
            assert!(actual.starts_with(&expected), "{query}: {actual:?}");
            if expected.is_empty() { assert!(actual.is_empty(), "{query}"); }
        }
        let mut d = Deck::new(42, Locale::SimplifiedChinese);
        d.search.composition.mark("向右分屏", None);
        assert_eq!(d.rows().len(), CATALOG.len());
        assert_eq!(d.choice(), None);
        d.search.commit(None, "向右");
        d.reset();
        assert_eq!(d.choice(), Some(Choice::Action(DeckAction::SplitRight)));
        d.bump(1);
        assert_eq!(d.choice(), Some(Choice::Action(DeckAction::SplitRight)));
    }

    #[test]
    fn tab_name_validation_prompts_are_bilingual() {
        for (input, en, zh) in [
            ("A\u{200e}B".into(), "Use one line without hidden direction controls.", "请输入单行名称，不要包含隐藏的文字方向控制符。"),
            ("中".repeat(65), "Use 64 characters or fewer.", "名称不能超过 64 个字符。"),
        ] {
            let error = tab_name(&input).unwrap_err();
            assert_eq!(Locale::English.text(error), en);
            assert_eq!(Locale::SimplifiedChinese.text(error), zh);
        }
        let name = "中".repeat(64);
        assert_eq!(tab_name(&name), Ok(Some(name.clone())));
    }

    #[test]
    fn tab_name_is_local_unicode_and_confirmation_keeps_exact_identity() {
        let mut d = deck("rename tab");
        assert_eq!(d.choice(), Some(Choice::Action(DeckAction::RenameTab)));
        d.begin_tab_name(9, Some("Before".into()));
        assert!(d.search.insert("  构建日志  "));
        assert_eq!(tab_name(d.search.text()), Ok(Some("构建日志".into())));
        assert_eq!(d.choice(), Some(Choice::SaveTabName(9)));
        d.search.composition.mark("未确认", None);
        assert_eq!(d.choice(), None);
        d.search.composition.clear();
        d.search.select_all();
        assert!(d.search.insert(&"字".repeat(65)));
        assert_eq!(d.choice(), None);
        d.search = Entry::new(String::new());
        assert_eq!(tab_name(d.search.text()), Ok(None));
        assert_eq!(d.choice(), Some(Choice::SaveTabName(9)));
        assert!(tab_name("before\u{202e}after").is_err());
        assert!(tab_name("before\nafter").is_err());
    }

    #[test]
    fn swap_requires_explicit_same_tab_selection_and_tracks_id_not_index() {
        let mut d = deck("swap pane positions");
        assert_eq!(d.choice(), Some(Choice::Action(DeckAction::SwapPanes)));
        d.set_scope(Scope::SwapPanes(7), Vec::new());
        assert_eq!(d.choice(), None);
        d.select_swap_destination(8, 11);
        d.select_swap_destination(7, 42);
        assert_eq!(d.choice(), None);
        d.bump_swap_destination(7, &[11, 12], true);
        assert_eq!(d.choice(), Some(Choice::SwapPanes { tab: 7, destination: 11 }));
        d.bump_swap_destination(7, &[11, 12], true);
        assert_eq!(d.choice(), Some(Choice::SwapPanes { tab: 7, destination: 12 }));
        d.bump_swap_destination(7, &[11, 13], false);
        assert_eq!(d.choice(), Some(Choice::SwapPanes { tab: 7, destination: 13 }));
        d.search.composition.mark("换位", None);
        assert_eq!(d.choice(), None);
        d.set_scope(Scope::Actions, Vec::new());
        d.set_scope(Scope::SwapPanes(7), Vec::new());
        assert_eq!(d.choice(), None);
    }

    #[test]
    fn page_navigation_uses_window_size_and_keeps_saved_targets() {
        let mut d = Deck::new(42, Locale::SimplifiedChinese);
        let ids = [91, 12, 74, 2, 30, 77, 10, 16, 53];
        let target = |id| Target::Tab { tab: id, pane: 1_000 + id };
        let destinations = ids.into_iter().enumerate().map(|(i, id)| Destination {
            target: target(id), title: DestinationTitle::Literal("相同名称".into()), location: format!("Tab {}", i + 1),
            tab_number: i + 1, pane_number: None, pane_count: 1, parent_label: None,
        }).collect();
        d.set_scope(Scope::Sessions, destinations);
        assert!(d.search.insert("相同"));
        for (forward, id) in [(false, 91), (true, 30), (true, 53), (true, 53),
                              (false, 30), (false, 91), (false, 91)] {
            d.bump_page(forward);
            assert_eq!(d.choice(), Some(Choice::Jump(target(id))));
            assert_eq!(d.search.text(), "相同");
        }
        d.bump(-1); // Existing arrow semantics still wrap.
        assert_eq!(d.choice(), Some(Choice::Jump(target(53))));
        d.search.composition.mark("预编辑", None);
        d.bump_page(false);
        assert_eq!(d.choice(), None);
        assert_eq!(d.preview_target(), Some(target(53)));
        d.search.composition.clear();
        assert_eq!(d.choice(), Some(Choice::Jump(target(53))));
    }

    #[test]
    fn page_navigation_is_clamped_for_actions_and_ignored_outside_search() {
        let mut d = Deck::new(42, Locale::English);
        for (forward, index) in [(true, 5), (true, 10), (true, 11), (true, 11), (false, 6)] {
            d.bump_page(forward);
            assert_eq!(d.choice(), Some(Choice::Action(CATALOG[index].action)));
        }
        assert!(d.search.insert("open settings"));
        d.reset();
        d.bump_page(true);
        d.bump_page(false);
        assert_eq!(d.choice(), Some(Choice::Action(DeckAction::Settings)));
        d.search.select_all();
        assert!(d.search.insert("not a matching action"));
        d.reset();
        d.bump_page(true);
        assert_eq!(d.choice(), None);
        d.begin_tab_name(19, Some("原名称".into()));
        d.bump_page(true);
        assert_eq!(d.choice(), Some(Choice::SaveTabName(19)));
        assert_eq!(d.search.text(), "原名称");
        d.set_scope(Scope::SwapPanes(19), Vec::new());
        d.select_swap_destination(19, 6);
        d.bump_page(true);
        assert_eq!(d.choice(), Some(Choice::SwapPanes { tab: 19, destination: 6 }));
    }

    #[test]
    fn selection_wraps_and_empty_result_is_safe() {
        let mut d = deck("split");
        assert_eq!(d.rows().len(), 2);
        assert_eq!(d.picked(), Some(DeckAction::SplitRight));
        d.bump(-1);
        assert_eq!(d.picked(), Some(DeckAction::SplitBottom));
        d.bump(1);
        assert_eq!(d.picked(), Some(DeckAction::SplitRight));
        d.search.select_all();
        assert!(d.search.insert("no matching action"));
        d.bump(-1);
        assert_eq!(d.picked(), None);
        d.search.select_all();
        assert!(d.search.insert("   "));
        d.reset();
        assert_eq!(d.picked(), Some(DeckAction::Find));
        assert_eq!(d.pane, 42);
    }

    #[test]
    fn composition_does_not_filter_or_enable_activation_before_commit() {
        let mut d = deck("");
        assert_eq!(d.rows().len(), CATALOG.len());
        d.search.composition.mark("下方", None);
        assert_eq!(d.rows().len(), CATALOG.len());
        assert_eq!(d.picked(), None);
        d.search.commit(None, "下方");
        d.reset();
        assert_eq!(d.picked(), Some(DeckAction::SplitBottom));
    }
}
