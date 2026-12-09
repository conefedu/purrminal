//! The VECTOR action deck operates on the exact workspace pane captured at open.
use super::*;
use crate::workbench_model::{Choice, DeckAction, Destination, DestinationTitle, Scope, Target, tab_name};

#[allow(non_snake_case)]
fn INK() -> u32 { crate::design::tk().c.text }
#[allow(non_snake_case)]
fn SUBTLE() -> u32 { crate::design::tk().c.text_muted }
#[allow(non_snake_case)]
fn TEAL() -> u32 { crate::design::tk().c.accent }
#[allow(non_snake_case)]
fn LINE() -> u32 { crate::design::tk().c.line_strong }
#[allow(non_snake_case)]
fn SURFACE() -> u32 { crate::design::tk().c.raised }
#[allow(non_snake_case)]
fn WELL() -> u32 { crate::design::tk().c.sunken }
#[allow(non_snake_case)]
fn SELECTED() -> u32 { crate::design::tk().c.accent_wash }

// Identity follows the command or destination instead of its current list rank.
fn deck_row_id(choice: Choice) -> ElementId {
    match choice {
        Choice::Action(action) => ElementId::Name(action.id().into()),
        Choice::Jump(Target::Tab { tab, .. }) => ElementId::NamedInteger("deck-tab".into(), tab),
        Choice::Jump(Target::Pane { pane, .. }) => ElementId::NamedInteger("deck-pane".into(), pane),
        Choice::SaveTabName(id) => ElementId::NamedInteger("deck-rename".into(), id),
        Choice::SwapPanes { destination, .. } => ElementId::NamedInteger("deck-swap".into(), destination),
    }
}

// Row identities also include deck-local modes. Show only a shortcut the
// live workspace matcher can run, not a raw (possibly unsupported) config id.
fn deck_shortcut(matcher: &Matcher, action: DeckAction) -> Option<&purrminal_keymap::KeySequence> {
    let id = match action {
        DeckAction::RenameTab => "rename-tab", // same operation, inline outside the deck
        DeckAction::SwapPanes => return None,  // no direct workspace binding
        action => action.id(),
    };
    matcher.first_reachable_binding(id)
}

fn deck_confirm_button(id: &'static str, enabled: bool) -> Stateful<Div> {
    div().id(id).px_3().py_2().border_1()
        .border_color(rgb(if enabled { TEAL() } else { LINE() }))
        .bg(rgb(if enabled { SELECTED() } else { WELL() }))
        .text_color(rgb(if enabled { INK() } else { SUBTLE() }))
        .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(rgb(crate::design::tk().c.pressed))))
}

// Written by the results list after prepaint has stored its clip and row bounds.
#[derive(Clone, Copy)]
pub(super) struct DeckResultLayout {
    viewport: Size<Pixels>,
    scope: Scope,
    choice: Choice,
    position: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DeckRevealRequest {
    Explicit,
    AfterViewportChange,
}

impl Workspace {
    pub(super) fn cancel_deck_results_reveal(&mut self) {
        self.deck_reveal_generation = self.deck_reveal_generation.wrapping_add(1);
        self.deck_reveal_pending = None;
    }

    pub(super) fn request_deck_results_reveal(&mut self) {
        self.cancel_deck_results_reveal();
        self.deck_reveal_pending = Some(DeckRevealRequest::Explicit);
    }

    pub(super) fn dismiss_deck(&mut self, cx: &mut Context<Self>) -> bool {
        if self.deck.take().is_none() { return false; }
        self.deck_result_layout.set(None);
        self.cancel_deck_results_reveal();
        self.matcher.reset();
        cx.notify();
        true
    }

    pub(super) fn toggle_deck(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(feature = "settings-ui")]
        if self.settings.is_some() { return; }
        if !self.dismiss_deck(cx)
            && let Some(pane) = self.tabs.active().map(|t| t.focused)
            && self.has_active_pane(pane)
        {
            self.dismiss_find(cx);
            self.dismiss_profile_picker();
            self.deck_results_scroll = ScrollHandle::new();
            self.deck = Some(Deck::new(pane, self.locale()));
            self.matcher.reset();
        }
        self.focus_active(window, cx);
    }

    fn deck_destinations(&self, cx: &App) -> Vec<Destination> {
        let title = |id| self.terminals.get(&id).map(|term| {
            let title: String = term.read(cx).title.chars()
                .filter(|ch| !ch.is_control() && !matches!(*ch, '\u{061c}' | '\u{200e}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
                .take(160).collect();
            if title.trim().is_empty() { DestinationTitle::Untitled } else { DestinationTitle::Literal(title) }
        }).unwrap_or(DestinationTitle::Untitled);
        let mut result = Vec::new();
        for (tab_index, tab) in self.tabs.iter().enumerate() {
            let panes = tab.panes.leaves();
            result.push(Destination {
                target: Target::Tab { tab: tab.id, pane: tab.focused },
                title: tab.name.clone().map(DestinationTitle::Literal).unwrap_or_else(|| title(tab.focused)),
                tab_number: tab_index + 1,
                pane_number: None,
                pane_count: panes.len(),
                parent_label: None,
                location: format!("Tab {:02}  ·  {} {}", tab_index + 1, panes.len(),
                    if panes.len() == 1 { "pane" } else { "panes" }),
            });
            if panes.len() > 1 {
                let pane_count = panes.len();
                for (pane_index, pane) in panes.into_iter().enumerate() {
                    result.push(Destination {
                        target: Target::Pane { tab: tab.id, pane },
                        title: title(pane),
                        tab_number: tab_index + 1,
                        pane_number: Some(pane_index + 1),
                        pane_count,
                        parent_label: tab.name.clone(),
                        location: format!("Tab {:02}  ·  Pane {:02}", tab_index + 1, pane_index + 1),
                    });
                }
            }
        }
        result
    }

    fn set_deck_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if !self.deck.as_ref().is_some_and(|d| d.scope != scope && !d.search.composition.active()) {
            return;
        }
        let destinations = if scope == Scope::Sessions { self.deck_destinations(cx) } else { Vec::new() };
        if let Some(d) = &mut self.deck { d.set_scope(scope, destinations); }
        self.request_deck_results_reveal();
        self.matcher.reset();
        cx.notify();
    }

    fn resolve_deck_target(&self, target: Target) -> Option<(usize, u64)> {
        let (id, pane) = match target {
            Target::Tab { tab, pane } | Target::Pane { tab, pane } => (tab, pane),
        };
        let i = self.tabs.position(|tab| tab.id == id)?;
        let tab = self.tabs.get(i)?;
        (tab.panes.contains(pane) && self.terminals.contains_key(&pane)).then_some((i, pane))
    }

    // Distinguish a tab that still exists from its now-unavailable landing.
    // The caller already checked that resolve_deck_target failed.
    fn deck_unavailable_tab_survives(&self, target: Target) -> bool {
        matches!(target, Target::Tab { tab, .. } if self.tabs.iter().any(|t| t.id == tab))
    }

    fn deck_action(action: DeckAction) -> Action {
        Action::from_id(action.id()).expect("each deck action is a typed workspace action")
    }

    fn pane_is_running(&self, pane: u64, cx: &App) -> bool {
        self.terminals.get(&pane).is_some_and(|term| !term.read(cx).exited)
    }

    fn swap_tab(&self, tab: u64, source: u64, cx: &App) -> Option<&Tab> {
        let active = self.tabs.active()?;
        (active.id == tab && active.focused == source && !active.maximized
            && active.panes.contains(source) && self.pane_is_running(source, cx)).then_some(active)
    }

    fn swap_target_is_valid(&self, tab: u64, source: u64, destination: u64, cx: &App) -> bool {
        source != destination && self.pane_is_running(destination, cx)
            && self.swap_tab(tab, source, cx).is_some_and(|t| t.panes.contains(destination))
    }

    fn deck_disabled_reason(&self, action: DeckAction, cx: &App) -> Option<&'static str> {
        match action {
            DeckAction::Settings if !cfg!(feature = "settings-ui") => Some("Settings is not installed in this build"),
            DeckAction::NewTab | DeckAction::SplitRight | DeckAction::SplitBottom
                if !matches!(self.config.default_profile().kind, purrminal_config::ProfileKind::Local(_)) =>
                    Some("Default profile is remote. Open the profile picker instead"),
            DeckAction::FocusNext | DeckAction::ToggleFocus
                if self.tabs.active().is_none_or(|t| t.panes.leaves().len() <= 1) =>
                    Some("This tab only has one pane"),
            DeckAction::SwapPanes => {
                let Some(tab) = self.tabs.active() else { return Some("There is no active tab"); };
                if tab.panes.leaves().len() <= 1 { return Some("This tab only has one pane"); }
                if tab.maximized { return Some("Restore the split before swapping panes"); }
                if !self.pane_is_running(tab.focused, cx) { return Some("The focused pane is no longer running"); }
                if !tab.panes.leaves().into_iter().any(|pane| pane != tab.focused && self.pane_is_running(pane, cx)) {
                    return Some("No other pane is running");
                }
                None
            }
            DeckAction::NextTab | DeckAction::PreviousTab if self.tabs.len() <= 1 =>
                Some("There is only one tab"),
            _ => None,
        }
    }

    fn use_deck(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(deck) = &self.deck else { return false; };
        if deck.search.composition.active() { return false; }
        // Press and release can straddle a local mode change. Do not run a
        // stale row/button callback in a different scope.
        match (deck.scope, choice) {
            (Scope::Actions, Choice::Action(_)) | (Scope::Sessions, Choice::Jump(_)) => {}
            (Scope::RenameTab(id), Choice::SaveTabName(target)) if id == target => {}
            (Scope::SwapPanes(id), Choice::SwapPanes { tab, destination })
                if id == tab && deck.swap_destination() == Some(destination) => {}
            _ => return false,
        }
        if !self.has_active_pane(deck.pane)
            || !self.tabs.active().is_some_and(|tab| tab.focused == deck.pane)
        {
            self.dismiss_deck(cx);
            self.focus_active(window, cx);
            return false;
        }
        match choice {
            Choice::Action(DeckAction::RenameTab) => {
                let Some(tab) = self.tabs.active() else { return false; };
                let id = tab.id;
                let name = tab.name.clone();
                if let Some(deck) = &mut self.deck { deck.begin_tab_name(id, name); }
                self.matcher.reset();
            }
            Choice::SaveTabName(id) => {
                let Ok(name) = tab_name(deck.search.text()) else { return false; };
                let Some(tab) = self.tabs.active_mut().filter(|t| t.id == id) else { return false; };
                if tab.name != name {
                    tab.name = name;
                    self.schedule_session_save(cx);
                }
                self.dismiss_deck(cx);
            }
            Choice::Action(DeckAction::SwapPanes) => {
                if self.deck_disabled_reason(DeckAction::SwapPanes, cx).is_some() { return false; }
                let Some(tab) = self.tabs.active().map(|t| t.id) else { return false; };
                self.set_deck_scope(Scope::SwapPanes(tab), cx);
            }
            Choice::SwapPanes { tab, destination } => {
                let source = deck.pane;
                if !self.swap_target_is_valid(tab, source, destination, cx) { return false; }
                let Some(active) = self.tabs.active_mut() else { return false; };
                if !active.panes.swap_leaves(source, destination) { return false; }
                // Keep the same focused terminal Entity. Only its tree leaf moves.
                self.dismiss_deck(cx);
                self.schedule_session_save(cx);
            }
            Choice::Action(action) => {
                if self.deck_disabled_reason(action, cx).is_some() { return false; }
                self.dismiss_deck(cx);
                self.dispatch(Self::deck_action(action), window, cx);
            }
            Choice::Jump(target) => {
                let Some((index, pane)) = self.resolve_deck_target(target) else { return false; };
                let changed = self.tabs.active_index() != Some(index)
                    || self.tabs.get(index).is_some_and(|tab| tab.focused != pane);
                self.dismiss_deck(cx);
                self.tabs.select(index);
                if let Some(tab) = self.tabs.active_mut() { tab.focused = pane; }
                if changed {
                    self.schedule_session_save(cx);
                }
            }
        }
        self.focus_active(window, cx);
        true
    }

    pub(super) fn deck_key(&mut self, ev: &KeyDownEvent, key: &str, stroke: Option<purrminal_keymap::Keystroke>,
        window: &mut Window, cx: &mut Context<Self>,
    ) {
        let m = ev.keystroke.modifiers;
        let composing = self.deck.as_ref().is_some_and(|d| d.search.composition.active());
        if composing {
            // Native IME owns unmodified candidate navigation and confirmation.
            if m.control || m.platform || m.alt { cx.stop_propagation(); }
            return;
        }
        if !ev.is_held && let Some(stroke) = stroke {
            match self.matcher.push(stroke) {
                MatchResult::Action(id) if Action::from_id(&id) == Some(Action::Workbench) => {
                    cx.stop_propagation();
                    self.overlay_transition_keys.insert(key.into());
                    self.toggle_deck(window, cx);
                    return;
                }
                MatchResult::Pending if m.control || m.platform || m.alt => {
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }
        if let Some((tab, source)) = self.deck.as_ref().and_then(|d| {
            if let Scope::SwapPanes(tab) = d.scope { Some((tab, d.pane)) } else { None }
        }) {
            // This mode is a position chooser, not a text field. No typing,
            // paste, or IME keystrokes belong to the underlying PTY.
            cx.stop_propagation();
            if (m.control || m.platform) && !m.alt && !m.shift && key == "enter" && !ev.is_held {
                self.confirm_deck(key, window, cx);
            } else if !m.control && !m.platform && !m.alt {
                match key {
                    "escape" if !ev.is_held => {
                        self.overlay_transition_keys.insert(key.into());
                        self.toggle_deck(window, cx);
                    }
                    "up" | "down" | "tab" => {
                        let valid: Vec<_> = self.swap_tab(tab, source, cx).map_or_else(Vec::new, |t|
                            t.panes.leaves().into_iter().filter(|&pane| pane != source && self.pane_is_running(pane, cx)).collect());
                        if let Some(d) = &mut self.deck {
                            d.bump_swap_destination(tab, &valid, key == "down" || (key == "tab" && !m.shift));
                        }
                        cx.notify();
                    }
                    _ => {}
                }
            }
            return;
        }
        if !m.control && !m.platform && !m.alt && defer_key_to_platform(
            cfg!(target_os = "windows"), false, false, key, ev.keystroke.key_char.as_deref(),
        ) { return; }
        cx.stop_propagation();
        if key == "j" && (m.control || m.platform) && !m.alt
            && !self.deck.as_ref().is_some_and(|d| matches!(d.scope, Scope::RenameTab(_)))
        {
            let scope = if m.shift { Scope::Actions } else { Scope::Sessions };
            self.set_deck_scope(scope, cx);
            return;
        }
        let Some(deck) = &mut self.deck else { return; };
        let mut reveal_result = false;
        let changed = if (m.control || m.platform) && !m.alt && !m.shift {
            match key {
                "a" => { deck.search.select_all(); false }
                "c" => {
                    if !ev.is_held && self.deck_focus.is_focused(window)
                        && let Some(text) = deck.search.copyable_selection()
                    {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
                    }
                    return;
                }
                "v" => cx.read_from_clipboard().and_then(|item| item.text())
                    .is_some_and(|text| deck.search.insert(&text)),
                "enter" if !ev.is_held => {
                    self.confirm_deck(key, window, cx);
                    return;
                }
                _ => false,
            }
        } else if !m.control && !m.platform && !m.alt {
            match key {
                "escape" if !ev.is_held => {
                    self.overlay_transition_keys.insert(key.into());
                    self.toggle_deck(window, cx);
                    return;
                }
                "up" | "down" => {
                    deck.bump(if key == "up" { -1 } else { 1 });
                    reveal_result = true;
                    false
                }
                "pageup" | "pagedown" => {
                    if !m.shift {
                        deck.bump_page(key == "pagedown");
                        reveal_result = true;
                    }
                    false
                }
                "tab" => {
                    deck.bump(if m.shift { -1 } else { 1 });
                    reveal_result = true;
                    false
                }
                "enter" => false,
                "left" | "right" | "home" | "end" => { deck.search.move_to(key, m.shift); false }
                "backspace" | "delete" => deck.search.delete(key == "delete"),
                _ => ev.keystroke.key_char.as_deref().is_some_and(|s| !s.is_empty() && deck.search.insert(s)),
            }
        } else { false };
        if changed { deck.reset(); }
        if changed || reveal_result { self.request_deck_results_reveal(); }
        cx.notify();
    }

    fn confirm_deck(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(choice) = self.deck.as_ref().and_then(Deck::choice)
            && self.use_deck(choice, window, cx)
        {
            self.overlay_transition_keys.insert(key.into());
            self.deck_enter_guard = true;
        }
    }

    pub(super) fn render_workbench_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let enabled = self.tabs.active().is_some() && {
            #[cfg(feature = "settings-ui")]
            { self.settings.is_none() }
            #[cfg(not(feature = "settings-ui"))]
            { true }
        };
        toolbar_slot("workbench-button", 83.).gap_2()
            .border_l_1().border_color(rgb(LINE()))
            .text_color(rgb(if enabled { TEAL() } else { SUBTLE() }))
            .when(self.deck.is_some(), |b| b.bg(rgb(SELECTED())))
            .when(enabled, |b| b.cursor_pointer().hover(|b| b.bg(rgb(SELECTED()))))
            .child(div().size(px(7.)).border_1().border_color(rgb(TEAL())))
            .child(self.tr("Deck"))
            .on_click(cx.listener(|this, _, window, cx| this.dispatch(Action::Workbench, window, cx)))
    }

    fn deck_location(&self, d: &Destination, live: Option<(usize, u64)>) -> (String, bool) {
        let (tab, pane, count) = if let Some((index, pane)) = live {
            let tab = self.tabs.get(index).expect("resolved tab");
            let panes = tab.panes.leaves();
            let ordinal = d.pane_number.and_then(|_| panes.iter().position(|id| *id == pane).map(|i| i + 1));
            (index + 1, ordinal, panes.len())
        } else {
            (d.tab_number, d.pane_number, d.pane_count)
        };
        let label = if let Some(pane) = pane {
            format!("{} {tab:02}  ·  {} {pane:02}", self.tr("Tab"), self.tr("Pane"))
        } else {
            format!("{} {tab:02}  ·  {}", self.tr("Tab"), self.deck_pane_count(count))
        };
        let changed = live.is_some() && (tab != d.tab_number || pane != d.pane_number);
        (label, changed)
    }

    fn deck_pane_count(&self, count: usize) -> String {
        format!("{count} {}", self.tr(if count == 1 { "pane" } else { "panes" }))
    }

    fn deck_destination_layout_stamp(
        &self, target: Target, cx: &App,
    ) -> (bool, Option<(usize, usize, usize, bool, bool)>) {
        let Some((index, pane)) = self.resolve_deck_target(target) else {
            return (self.deck_unavailable_tab_survives(target), None);
        };
        let tab = self.tabs.get(index).expect("resolved tab");
        let leaves = tab.panes.leaves();
        let pane_index = leaves.iter().position(|id| *id == pane).expect("resolved pane");
        let exited = self.terminals.get(&pane).is_some_and(|term| term.read(cx).exited);
        (true, Some((index, pane_index, leaves.len(), tab.maximized, exited)))
    }

    // A symbolic layout only: no scrollback is read and no pane gets resized.
    fn render_session_map(&self, deck: &Deck, target: Option<Target>, wide: bool, cx: &mut Context<Self>) -> Div {
        let preview = target.and_then(|target| self.resolve_deck_target(target));
        let Some((index, selected_pane)) = preview else {
            return div().px_2().py_2().text_xs().text_color(rgb(SUBTLE()))
                .border_1().border_color(rgb(LINE())).bg(rgb(WELL())).child(self.tr(match target {
                    Some(target) if self.deck_unavailable_tab_survives(target) => "Landing pane closed · reopen Sessions",
                    Some(_) => "Layout unavailable · destination closed",
                    None => "No layout to preview",
                }));
        };
        let tab = self.tabs.get(index).expect("resolved tab");
        let tab_id = tab.id;
        let mut diagram = div().relative().flex_shrink_0().overflow_hidden().bg(rgb(LINE()))
            .when(wide, |map| map.w_full().h(px(104.)))
            .when(!wide, |map| map.w(px(204.)).max_w(relative(0.52)).h(px(60.)));
        let rects = tab.panes.layout(crate::panes::Rect { x: 0., y: 0., w: 1., h: 1. });
        let count = rects.len();
        let selected_number = rects.iter().position(|(id, _)| *id == selected_pane).map_or(1, |i| i + 1);
        let composing = deck.search.composition.active();
        for (i, (pane, rect)) in rects.into_iter().enumerate() {
            let selected = pane == selected_pane;
            let target = Target::Pane { tab: tab_id, pane };
            let cell = div().id(("deck-map-pane", pane)).absolute()
                .left(relative(rect.x)).top(relative(rect.y)).w(relative(rect.w)).h(relative(rect.h))
                .flex().items_center().justify_center().overflow_hidden()
                .border_1().border_color(rgb(if selected { TEAL() } else { LINE() }))
                .bg(rgb(if selected { crate::design::tk().c.accent_wash } else { crate::design::tk().c.sunken }))
                .text_color(rgb(if selected { INK() } else { SUBTLE() }))
                .when(rect.w >= 0.22 && rect.h >= 0.29, |d| d.child(format!("{:02}", i + 1)))
                .when(!composing, |d| d.cursor_pointer().hover(|d| d.bg(rgb(crate::design::tk().c.pressed))))
                .on_click(cx.listener(move |this, _, window, cx| {
                    // A repaint can change the selected tab before a queued click arrives.
                    let same_tab = this.deck.as_ref()
                        .and_then(|d| d.preview_target())
                        .and_then(|t| this.resolve_deck_target(t))
                        .and_then(|(i, _)| this.tabs.get(i))
                        .is_some_and(|t| t.id == tab_id);
                    if same_tab { this.use_deck(Choice::Jump(target), window, cx); }
                }));
            diagram = diagram.child(cell);
        }
        div().flex().gap_2().px_2().py_2().text_xs().bg(rgb(WELL())).border_1().border_color(rgb(LINE()))
            .when(wide, |card| card.flex_col().w(px(231.)).flex_shrink_0())
            .when(!wide, |card| card.items_center().justify_between().flex_shrink_0())
            .child(div().min_w_0().flex().flex_col().gap_1()
                .when(wide, |labels| labels.w(px(204.)).flex_shrink_0())
                .when(!wide, |labels| labels.flex_1())
                .child(div().when(!wide, |line| line.truncate()).text_color(rgb(TEAL())).child(format!("{}  ·  {} {:02}  /  {} {:02}", self.tr("PREVIEW"), self.tr("TAB"), index + 1, self.tr("PANE"), selected_number)))
                .child(div().when(!wide, |line| line.truncate()).text_color(rgb(INK())).child(if tab.maximized && count > 1 {
                    format!("{} · {}", self.deck_pane_count(count), self.tr("Zoomed"))
                } else { self.deck_pane_count(count) }))
                .child(div().when(!wide, |line| line.truncate()).text_color(rgb(SUBTLE())).child(self.tr("Click a pane to jump"))))
            .child(diagram)
    }

    fn render_swap_controls(&self, deck: &Deck, tab: u64, cx: &mut Context<Self>) -> (Div, bool) {
        let Some(active) = self.swap_tab(tab, deck.pane, cx) else {
            return (div().p_3().text_sm().text_color(rgb(SUBTLE())).bg(rgb(WELL()))
                .child(self.tr("The source pane is no longer available.")), false);
        };
        let source = deck.pane;
        let selected = deck.swap_destination();
        let mut diagram = div().relative().w_full().h(px(100.)).overflow_hidden().bg(rgb(LINE()));
        let rects = active.panes.layout(crate::panes::Rect { x: 0., y: 0., w: 1., h: 1. });
        let mut source_number = 0;
        let mut target_number = None;
        for (i, (pane, rect)) in rects.into_iter().enumerate() {
            let is_source = pane == source;
            let selectable = !is_source && self.pane_is_running(pane, cx);
            let is_target = selectable && selected == Some(pane);
            if is_source { source_number = i + 1; }
            if is_target { target_number = Some(i + 1); }
            let tint = if is_source { crate::design::tk().c.signal } else if is_target { TEAL() } else { LINE() };
            let fill = if is_source { crate::design::components::Tone::Signal.wash(crate::design::tk().c.raised) } else if is_target { crate::design::tk().c.accent_wash } else { crate::design::tk().c.sunken };
            let number = format!("{:02}", i + 1);
            diagram = diagram.child(div().id(("swap-map-pane", pane)).absolute()
                .left(relative(rect.x)).top(relative(rect.y)).w(relative(rect.w)).h(relative(rect.h))
                .flex().items_center().justify_center().overflow_hidden().border_1()
                .border_color(rgb(tint)).bg(rgb(fill)).text_color(rgb(if selectable || is_source { INK() } else { SUBTLE() }))
                .when(rect.w >= 0.12 && rect.h >= 0.18, |d| d.child(number))
                .when(selectable, |d| d.cursor_pointer().hover(|d| d.bg(rgb(crate::design::tk().c.pressed))))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.swap_target_is_valid(tab, source, pane, cx)
                        && let Some(d) = &mut this.deck
                    {
                        d.select_swap_destination(tab, pane);
                        cx.notify();
                    }
                })));
        }
        let help = match (selected, target_number) {
            (Some(_), None) => "Destination is no longer running.",
            (_, Some(_)) => "Panes resize in their new positions. Both sessions keep running.",
            _ => "Click a pane or use the arrow keys to choose a destination.",
        };
        let valid_choice = selected.filter(|_| target_number.is_some());
        let can_confirm = valid_choice.is_some();
        let controls = div().flex().flex_col().gap_2().text_xs()
            .child(div().flex().gap_3()
                .child(div().text_color(rgb(crate::design::tk().c.signal)).child(format!("{} {source_number:02}", self.tr("SOURCE"))))
                .child(div().text_color(rgb(TEAL())).child(target_number.map_or_else(|| format!("{} —", self.tr("TARGET")), |n| format!("{} {n:02}", self.tr("TARGET"))))))
            .child(diagram)
            .child(div().text_color(rgb(SUBTLE())).child(self.tr(help)))
            .child(div().flex().justify_end()
                .child(deck_confirm_button("apply-pane-swap", can_confirm)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(destination) = valid_choice {
                            this.use_deck(Choice::SwapPanes { tab, destination }, window, cx);
                        }
                    }))
                    .child(self.tr("Apply swap"))));
        (controls, can_confirm)
    }

    fn render_tab_name_controls(&self, deck: &Deck, id: u64, cx: &mut Context<Self>) -> (Div, bool) {
        let validation = tab_name(deck.search.text());
        let can_confirm = validation.is_ok() && !deck.search.composition.active();
        let help = validation.err().unwrap_or(self.tr("Blank uses the terminal title."));
        let controls = div().flex().flex_col().gap_2().text_xs()
            .child(div().text_color(rgb(SUBTLE())).child(self.tr(help)))
            .child(div().flex().justify_end()
                .child(deck_confirm_button("save-tab-name", can_confirm)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.use_deck(Choice::SaveTabName(id), window, cx);
                    }))
                    .child(self.tr("Save name"))));
        (controls, can_confirm)
    }

    pub(super) fn render_deck(
        &self, deck: &Deck, wide: bool, reveal: Option<DeckRevealRequest>,
        window: &mut Window, cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let focus = self.deck_focus.clone();
        let ime_focus = focus.clone();
        let entity = cx.entity().downgrade();
        let rename = if let Scope::RenameTab(id) = deck.scope { Some(id) } else { None };
        let swap = if let Scope::SwapPanes(id) = deck.scope { Some(id) } else { None };
        let search_modes = rename.is_none() && swap.is_none();
        let sessions = deck.scope == Scope::Sessions;
        let wide_sessions = wide && sessions;
        let anchor = canvas(|_, _, _| (), move |mut bounds, _, window, cx| {
            if ime_focus.is_focused(window) && let Some(entity) = entity.upgrade() {
                bounds.size.width = px(1.);
                window.handle_input(&ime_focus, ElementInputHandler::new(bounds, entity), cx);
            }
        }).absolute().top_0().left_0().size_full().into_any_element();
        let input = if deck.search.text().is_empty() && !deck.search.composition.active() {
            div().relative().min_w_0().truncate().text_color(rgb(SUBTLE())).child(self.tr(match deck.scope {
                Scope::Actions => "Find an action",
                Scope::Sessions => "Find open tabs or panes",
                Scope::RenameTab(_) => "Type a tab name",
                Scope::SwapPanes(_) => "",
            })).child(anchor)
        } else {
            entry_run_at(&deck.search, TEAL(), SELECTED(), 16., Some(anchor)).flex_1()
        };
        let actions = if deck.scope == Scope::Actions { deck.rows() } else { Vec::new() };
        let destinations = if sessions { deck.destination_rows() } else { Vec::new() };
        let preview = destinations.iter().find(|r| r.selected).map(|r| r.destination.target);
        let total = actions.len() + destinations.len();
        let selected = if sessions { destinations.iter().position(|r| r.selected) }
            else { actions.iter().position(|r| r.selected) }.unwrap_or(0);
        let page = deck.scope.page_len();
        let start = selected.saturating_sub(2).min(total.saturating_sub(page));
        let mut numbering_changed = false;
        let rows: Vec<(Choice, String, String, String, bool, bool)> = match deck.scope {
            Scope::Actions => actions.into_iter().skip(start).take(page).map(|row| {
                let reason = self.deck_disabled_reason(row.action, cx);
                let tag = if reason.is_some() { self.tr("Unavailable").into() }
                    else { deck_shortcut(&self.matcher, row.action).map(ToString::to_string).unwrap_or_default() };
                (Choice::Action(row.action), row.title.to_owned(),
                    format!("{}  /  {}", self.tr(row.group), self.tr(reason.unwrap_or(row.detail))), tag, reason.is_none(), row.selected)
            }).collect(),
            Scope::Sessions => destinations.into_iter().skip(start).take(page).map(|row| {
                let d = row.destination;
                let target = self.resolve_deck_target(d.target);
                let tag = match target {
                    None if self.deck_unavailable_tab_survives(d.target) => self.tr("Landing pane closed"),
                    None => self.tr("Closed"),
                    Some((i, id)) if self.tabs.active_index() == Some(i) && id == deck.pane => self.tr("Current"),
                    Some((_, id)) if self.terminals.get(&id).is_some_and(|term| term.read(cx).exited) => self.tr("Read-only"),
                    _ => match d.target { Target::Tab { .. } => self.tr("Tab"), Target::Pane { .. } => self.tr("Pane") },
                };
                let (location, moved) = self.deck_location(d, target);
                numbering_changed |= moved;
                let detail = if let Some(label) = &d.parent_label { format!("{location}  ·  {label}") }
                    else { location };
                (Choice::Jump(d.target), d.title.display(self.locale()).to_owned(), detail, tag.to_owned(), target.is_some(), row.selected)
            }).collect(),
            Scope::RenameTab(_) | Scope::SwapPanes(_) => Vec::new(),
        };
        let show_search_execute_hint = rows.iter().any(|(_, _, _, _, available, selected)| *available && *selected);
        let position = selected - start;
        let viewport = window.viewport_size();
        let scope = deck.scope;
        let current_layout = rows.get(position).and_then(|&(choice, _, _, _, _, selected)| {
            selected.then_some(DeckResultLayout { viewport, scope, choice, position })
        });
        let reveal_on_resize = current_layout.is_some_and(|current| {
            self.deck_result_layout.get().is_some_and(|previous| {
                if previous.viewport == viewport || previous.scope != scope || previous.choice != current.choice {
                    return false;
                }
                // Use the previously completed list's clip and the actual
                // scroll offset. Don't pull back a wheel-hidden selection.
                let clip = self.deck_results_scroll.bounds();
                let offset = self.deck_results_scroll.offset().y;
                self.deck_results_scroll.bounds_for_item(previous.position).is_some_and(|row| {
                    row.top() + offset >= clip.top() && row.bottom() + offset <= clip.bottom()
                })
            })
        });
        if (reveal.is_some() || reveal_on_resize) && search_modes && !deck.search.composition.active()
            && let Some(DeckResultLayout { choice, .. }) = current_layout
        {
            let generation = self.deck_reveal_generation;
            // The result slice is a fixed snapshot until a query or scope
            // change. Live targets can still close or move, changing the
            // height of the map or the position-change notice after layout.
            let layout: Vec<_> = rows.iter().filter_map(|(choice, ..)| {
                let Choice::Jump(target) = *choice else { return None };
                Some((target, self.deck_destination_layout_stamp(target, cx)))
            }).collect();
            cx.on_next_frame(window, move |this, window, cx| {
                if this.deck_reveal_generation != generation
                    || !this.deck.as_ref().is_some_and(|deck| deck.scope == scope && deck.choice() == Some(choice))
                    || layout.iter().any(|(target, stamp)| this.deck_destination_layout_stamp(*target, cx) != *stamp)
                {
                    return;
                }
                if window.viewport_size() != viewport {
                    // An explicit selection/query change may not have been
                    // visible before resize. Re-arm once without relaxing
                    // the usual guards or the passive resize policy.
                    if reveal == Some(DeckRevealRequest::Explicit) {
                        this.deck_reveal_pending = Some(DeckRevealRequest::AfterViewportChange);
                        cx.notify();
                    }
                    return;
                }
                let scroll = &this.deck_results_scroll;
                let clip = scroll.bounds();
                let Some(row) = scroll.bounds_for_item(position) else { return };
                if clip.size.height <= px(0.) { return; }
                let mut offset = scroll.offset();
                let y = if row.size.height > clip.size.height || row.top() + offset.y < clip.top() {
                    clip.top() - row.top()
                } else if row.bottom() + offset.y > clip.bottom() {
                    clip.bottom() - row.bottom()
                } else {
                    offset.y
                };
                if y != offset.y {
                    // Set the offset against the finished layout, rather than
                    // enqueue another prepaint action that could outrun a wheel.
                    offset.y = y;
                    scroll.set_offset(offset);
                    cx.notify();
                }
            });
            window.request_animation_frame();
        }
        // The handle indexes direct children, so it belongs to the row list.
        let completed_layout = Rc::clone(&self.deck_result_layout);
        let mut list = div()
            .on_children_prepainted(move |_, _, _| completed_layout.set(current_layout))
            .id("deck-results").flex().flex_col().gap(px(4.))
            .min_w_0().min_h_0().flex_1().overflow_y_scroll().track_scroll(&self.deck_results_scroll)
            .on_scroll_wheel(cx.listener(|this, _: &ScrollWheelEvent, _, _| {
                this.cancel_deck_results_reveal();
            }));
        for (i, (choice, title, detail, tag, available, selected)) in rows.into_iter().enumerate() {
            let i = start + i;
            list = list.child(div().id(deck_row_id(choice)).flex().items_center().gap_3()
                .h(px(if sessions { 38. } else { 43. })).flex_shrink_0().px_2()
                .border_l_2().border_color(rgb(if selected { TEAL() } else { LINE() }))
                .bg(rgb(if selected { SELECTED() } else { WELL() }))
                .when(available, |r| r.cursor_pointer().hover(|r| r.bg(rgb(crate::design::tk().c.pressed))))
                .child(div().w(px(29.)).text_xs().text_color(rgb(if selected { TEAL() } else { SUBTLE() }))
                    .child(format!("{:02}", i+1)))
                .child(div().min_w_0().flex_1().flex().flex_col()
                    .child(div().truncate().text_color(rgb(if available { INK() } else { SUBTLE() })).child(title))
                    .child(div().truncate().text_xs().text_color(rgb(SUBTLE())).child(detail)))
                .when(!tag.is_empty(), |r| r.child(div().max_w(px(138.)).truncate().text_xs()
                    .px_2().py(px(2.)).border_1().border_color(rgb(LINE())).text_color(rgb(SUBTLE())).child(tag)))
                .on_click(cx.listener(move |this, _, window, cx| { this.use_deck(choice, window, cx); })));
        }
        if total == 0 {
            list = list.child(div().p_4().bg(rgb(WELL())).text_color(rgb(SUBTLE())).child(self.tr("No results")));
        }
        let content = div().min_h_0().flex().gap_2()
            .when(wide_sessions, |body| body.flex_row().items_start())
            .when(!wide_sessions, |body| body.flex_col())
            .when(sessions && !wide_sessions, |body| body.child(self.render_session_map(deck, preview, false, cx)))
            .child(list)
            .when(wide_sessions, |body| body.child(self.render_session_map(deck, preview, true, cx)));
        let tab = self.tabs.active_index().map_or(0, |t| t + 1);
        let pane = self.tabs.active().and_then(|t| t.panes.leaves().iter().position(|p| *p == deck.pane))
            .map_or(0, |p| p + 1);
        let pane_label = format!("{} {tab:02}  /  {} {pane:02}", self.tr("TAB"), self.tr("PANE"));
        let execute_hint = format!("{} {}", if cfg!(target_os = "macos") { "⌘+Enter" } else { "Ctrl+Enter" },
            match deck.scope { Scope::Sessions => self.tr("jump"), Scope::Actions => self.tr("run"), Scope::RenameTab(_) => self.tr("save"), Scope::SwapPanes(_) => self.tr("apply") });
        // In edit scopes the button and the keyboard hint share a single
        // rendered eligibility decision. The command still rechecks on use.
        let edit_controls = match deck.scope {
            Scope::RenameTab(id) => Some(self.render_tab_name_controls(deck, id, cx)),
            Scope::SwapPanes(id) => Some(self.render_swap_controls(deck, id, cx)),
            Scope::Actions | Scope::Sessions => None,
        };
        let show_execute_hint = edit_controls.as_ref().map_or(show_search_execute_hint, |(_, can_confirm)| *can_confirm);
        let footer = div().flex().flex_shrink_0().justify_between().gap_2().text_xs().text_color(rgb(SUBTLE()))
            .child(if rename.is_some() { self.tr("Esc cancel") }
                else if swap.is_some() { self.tr("↑↓ Select  ·  Esc cancel") }
                else if total > page { self.tr("↑↓ Select  ·  PgUp/PgDn Page  ·  Esc back") }
                else { self.tr("↑↓ Select  ·  Esc back") });
        let footer = if show_execute_hint {
            footer.child(execute_hint)
        } else if !search_modes {
            // Preserve the localized label's layout slot while it cannot act.
            footer.child(div().invisible().child(execute_hint))
        } else { footer };
        div().absolute().inset_0().id("deck-backdrop").occlude().flex().justify_center()
            .items_start().pt_3().px_3().bg(rgba(crate::design::tokens::alpha(crate::design::tk().c.scrim, 0.43)))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.toggle_deck(window, cx);
            }))
            .child(div().id("workbench-deck").occlude().track_focus(&focus)
                .w_full().max_w(px(if wide_sessions { 756. } else { 596. })).max_h(relative(0.96))
                .when(!search_modes, |panel| panel.overflow_y_scroll())
                .flex().flex_col().gap_3().p_3()
                .bg(rgb(SURFACE())).border_1().border_color(rgb(LINE()))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(div().flex().flex_shrink_0().items_center().justify_between().gap_3()
                    .child(div().flex().items_center().gap_2()
                        .child(div().w(px(3.)).h(px(19.)).bg(rgb(TEAL())))
                        .child(div().text_size(px(15.)).text_color(rgb(INK())).child(
                            if swap.is_some() { self.tr("SWAP PANE POSITIONS") } else if rename.is_some() { self.tr("RENAME TAB") } else { self.tr("WORKBENCH") })))
                    .child(div().flex().items_center().gap_3()
                        .child(div().text_xs().text_color(rgb(TEAL())).child(pane_label))
                        .child(div().id("deck-close").px_2().h(px(26.)).flex().items_center()
                            .border_1().border_color(rgb(LINE())).cursor_pointer()
                            .text_color(rgb(SUBTLE())).hover(|d| d.bg(rgb(SELECTED()))).child("×")
                            .on_click(cx.listener(|this, _, window, cx| this.toggle_deck(window, cx))))))
                .when(swap.is_none(), |panel| panel.child(div().relative().flex().items_center().gap_2().h(px(38.)).px_2().flex_shrink_0()
                    .bg(rgb(WELL())).border_1().border_color(rgb(TEAL()))
                    .child(div().text_color(rgb(TEAL())).child(">"))
                    .child(input)))
                .when(search_modes, |panel| panel.child(div().flex().flex_shrink_0().items_center().justify_between().text_xs().text_color(rgb(SUBTLE()))
                    .child(div().flex().items_center().gap_3()
                        .children([
                            (Scope::Actions, "ACTIONS", "scope-actions"),
                            (Scope::Sessions, "OPEN SESSIONS", "scope-sessions"),
                        ].into_iter().map(|(scope, title, id)| {
                            div().id(id).flex().items_center().px_1().h(px(18.))
                                .text_color(rgb(if scope == deck.scope { TEAL() } else { SUBTLE() }))
                                .when(scope == deck.scope, |d| d.bg(rgb(SELECTED())))
                                .cursor_pointer().hover(|d| d.bg(rgb(SELECTED()))).child(self.tr(title))
                                .on_click(cx.listener(move |this, _, _, cx| this.set_deck_scope(scope, cx)))
                        }))
                        .child(div().text_color(rgb(SUBTLE()))
                            .child(match (deck.scope, cfg!(target_os = "macos")) {
                                (Scope::Actions, true) => self.tr("⌘J Sessions"),
                                (Scope::Actions, false) => self.tr("Ctrl+J Sessions"),
                                (Scope::Sessions, true) => self.tr("⇧⌘J Actions"),
                                (Scope::Sessions, false) => self.tr("Ctrl+Shift+J Actions"),
                                (Scope::RenameTab(_) | Scope::SwapPanes(_), _) => "",
                            })))
                    .child(if total == 0 { self.tr("0 matches").into() }
                    else { format!("{}–{}  /  {}", start+1, (start+page).min(total), total) })))
                .when(numbering_changed, |d| d.child(div().flex_shrink_0().text_xs().text_color(rgb(crate::design::tk().c.signal))
                    .child(self.tr("Positions changed · reopen Sessions to refresh number search"))))
                .when(search_modes, |d| d.child(content))
                .when_some(edit_controls, |d, (controls, _)| d.child(controls))
                .child(footer))
    }
}

#[cfg(test)]
mod deck_shortcut_tests {
    use super::{deck_shortcut, DeckAction};
    use crate::actions::effective_keymap;
    use purrminal_config::{Config, Hotkey};
    use purrminal_keymap::{KeySequence, MatchResult, Matcher, Platform};

    #[test]
    fn deck_shortcut_tracks_platform_rename_and_rebinding_not_a_deck_local_id() {
        for platform in [Platform::Linux, Platform::Windows, Platform::MacOS] {
            let mut config = Config::default();
            let mut matcher = Matcher::new(effective_keymap(&config, platform));
            let native = if platform == Platform::MacOS { "⌘-R" } else { "Ctrl-Shift-R" };
            let sequence = KeySequence::parse(native).unwrap();
            assert_eq!(deck_shortcut(&matcher, DeckAction::RenameTab), Some(&sequence));
            assert_eq!(matcher.feed(&sequence), MatchResult::Action("rename-tab".into()));

            let chord = Hotkey::Sequence(vec!["F7".into(), "F8".into()]);
            config.hotkeys.insert("rename-tab".into(), vec![chord.clone()]);
            config.hotkeys.insert("workspace-swap-panes".into(), vec![chord]);
            matcher.set_keymap(effective_keymap(&config, platform));
            let sequence = KeySequence::parse("F7 F8").unwrap();
            assert_eq!(deck_shortcut(&matcher, DeckAction::RenameTab), Some(&sequence));
            assert_eq!(matcher.feed(&sequence), MatchResult::Action("rename-tab".into()));
            assert_eq!(deck_shortcut(&matcher, DeckAction::SwapPanes), None);
            config.hotkeys.insert("rename-tab".into(), vec![]);
            matcher.set_keymap(effective_keymap(&config, platform));
            assert_eq!(deck_shortcut(&matcher, DeckAction::RenameTab), None);
        }
    }

    #[test]
    fn deck_shortcut_does_not_advertise_a_shadowed_action_binding() {
        let mut config = Config::default();
        let key = |value: &str| Hotkey::Single(value.into());
        config.hotkeys.insert("copy".into(), vec![key("F7")]);
        config.hotkeys.insert("search".into(), vec![key("F7"), key("F8")]);
        let mut matcher = Matcher::new(effective_keymap(&config, Platform::Linux));
        let sequence = KeySequence::parse("F8").unwrap();
        assert_eq!(deck_shortcut(&matcher, DeckAction::Find), Some(&sequence));
        assert_eq!(matcher.feed(&sequence), MatchResult::Action("search".into()));
        assert_eq!(matcher.feed(&KeySequence::parse("F7").unwrap()), MatchResult::Action("copy".into()));
    }
}
