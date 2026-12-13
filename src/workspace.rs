//! Window root: tab bar + split panes of terminals, hotkey dispatch.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::Direction as FindDirection;
use gpui::prelude::FluentBuilder as _;
use gpui::*;

use purrminal_config::{Bell, Config, Profile, TabsLocation, step_font_size};
use purrminal_keymap::{MatchResult, Matcher};

use crate::actions::Action;
use crate::config_file::ConfigFile;
use crate::i18n::Locale;
use crate::input::{Chord, needs_paste_confirmation, normalize_key};
use crate::line_edit::{Entry, entry_run_at};
use crate::session::SharedVault;
use crate::panes::{Axis, Direction, PaneTree, divider_ratio};
use crate::profile_picker::{ProfilePicker, RowMove};
use crate::remote::{DirectRecent, RemoteEvent, RemoteHub, PreparedLink};
use crate::remote::sftp_panel::{SftpEvent, SftpPanel};
use crate::tabs::TabModel;
use crate::terminal_copy::CopyDrag;
use crate::terminal_ime::{byte_at_utf16, defer_key_to_platform, valid_range};
use crate::terminal_view::{TerminalEvent, TerminalView};
use crate::theme::ui;
use crate::workbench_model::{Deck, Scope as WorkbenchScope};

#[path = "workspace_workbench.rs"]
mod workspace_workbench;
#[path = "workspace_profile_preview.rs"]
mod workspace_profile_preview;
#[path = "workspace_welcome.rs"]
mod workspace_welcome;
use workspace_profile_preview::{PickerInlinePlan, PickerPreview};
#[path = "workspace_side_tabs.rs"]
mod workspace_side_tabs;
#[path = "workspace_interaction.rs"]
mod workspace_interaction;
#[path = "tab_indicators.rs"]
mod tab_indicators;
#[path = "workspace_duplicate.rs"]
mod workspace_duplicate;
#[path = "workspace_named_layout.rs"]
mod workspace_named_layout;
#[path = "workspace_probe.rs"]
mod workspace_probe;
use workspace_interaction::{Interaction, ToastTone};
#[path = "workspace_windows.rs"]
pub(crate) mod workspace_windows;
use workspace_windows::{Flavor, Seed};
use workspace_side_tabs::SideTabReveal;

pub struct Tab {
    /// Stable for the lifetime of this tab, even if its original pane closes.
    id: u64,
    pub panes: PaneTree,
    pub focused: u64,
    pub maximized: bool,
    /// A live workspace label, never written to profile or terminal state.
    name: Option<String>,
    // Only the explicit layout action may reopen a reviewed template.
    named_template: bool,
}

impl Tab {
    fn keyboard_resize(&self, action: Action, step: f64, extent: impl FnOnce(u64) -> Option<f32>) -> Option<(u64, f32)> {
        if self.maximized { return None; }
        let (axis, delta) = match action {
            Action::WidenPane => (Axis::Horizontal, step),
            Action::NarrowPane => (Axis::Horizontal, -step),
            Action::TallerPane => (Axis::Vertical, step),
            Action::ShorterPane => (Axis::Vertical, -step),
            _ => return None,
        };
        self.panes.resize_plan(self.focused, axis, delta as f32, extent)
    }

    /// Returning to a different pane from zoom restores its layout first.
    /// An absent target (or reselecting the same pane) must not disturb zoom.
    fn select_numbered_pane(&mut self, i: usize) -> Option<u64> {
        let pane = self.panes.leaf_at(i)?;
        if self.focused == pane { return None; }
        self.focused = pane;
        self.maximized = false;
        Some(pane)
    }
}

impl TabModel<Tab> {
    /// A surviving window must not keep reconnect attempts for any pane in
    /// its closed tab. Transferring a tab uses a different, live-ownership path.
    fn close_and_unbind(&mut self, index: usize, mut unbind: impl FnMut(u64)) -> Option<Tab> {
        let tab = self.close(index)?;
        tab.panes.for_each_leaf(&mut unbind);
        Some(tab)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickerDestination {
    NewTab,
    SplitRight,
}

const DIVIDER_PX: f32 = 8.0;
// The scroll handle counts direct children; child zero owns the controls
// in the ultra-short layout and is an empty zero-height item otherwise.
const PICKER_FIRST_PROFILE_ITEM: usize = 1;
const PICKER_MIN_ROW_HEIGHT: f32 = 52.;

#[derive(Clone, Copy)]
struct DividerDrag {
    id: u64,
    origin: Pixels,
    ratio: f32,
    enabled: bool,
}

struct FindBar {
    pane: u64,
    entry: Entry,
    query: crate::terminal_find::Query,
}

struct PendingPaste {
    pane: u64,
    text: String,
}

/// Preserve ClipboardItem::text ordering without copying the common single entry.
fn owned_clipboard_text(entries: impl IntoIterator<Item = ClipboardEntry>) -> Option<String> {
    let mut strings = entries.into_iter().filter_map(|entry| match entry {
        ClipboardEntry::String(text) => Some(text.into_text()),
        ClipboardEntry::Image(_) => None,
    });
    let mut text = strings.next()?;
    for next in strings {
        text.push_str(&next);
    }
    Some(text)
}

/// A release can only use the exact launch choice present at pointer-down.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PickerOpenIntent {
    row: usize,
    picker_generation: u64,
    config_generation: u64,
    destination: PickerDestination,
    split_target: Option<u64>,
}

pub struct Workspace {
    /// Home (welcome console) overlay is showing.
    home: bool,
    /// Component gallery replaces the body while open.
    gallery: Option<Entity<crate::design::gallery::Gallery>>,
    gallery_subscription: Option<Subscription>,
    config: Config,
    config_file: ConfigFile,
    named_layout_catalog: workspace_named_layout::Catalog,
    named_layout_catalog_busy: bool,
    named_layout_busy: bool,
    named_layout_pending: Option<workspace_named_layout::LaunchTicket>,
    named_layout_escape_guard: bool,
    named_layout_confirm_guard: bool,
    vault: SharedVault,
    matcher: Matcher,
    /// Profile color-scheme override per terminal.
    schemes: HashMap<u64, Option<String>>,
    #[cfg(feature = "settings-ui")]
    settings: Option<Entity<crate::settings_view::SettingsView>>,
    #[cfg(feature = "settings-ui")]
    settings_focus: FocusHandle,
    #[cfg(feature = "settings-ui")]
    settings_subscription: Option<Subscription>,
    #[cfg(feature = "settings-ui")]
    settings_save_state: Rc<Cell<crate::settings_view::SaveIndicator>>,
    profile_picker: Option<ProfilePicker>,
    picker_preview: Option<PickerPreview>,
    picker_inline_plan: Option<PickerInlinePlan>,
    config_generation: u64,
    picker_config_generation: u64,
    picker_generation: u64,
    picker_back_escape_guard: bool,
    picker_back_enter_guard: bool,
    preview_focus: FocusHandle,
    preview_scroll: ScrollHandle,
    picker_split_target: Option<u64>,
    picker_destination: PickerDestination,
    picker_open_press: Option<(PickerOpenIntent, Size<Pixels>)>,
    picker_viewport: Option<Size<Pixels>>,
    picker_scroll_input_epoch: u64,
    picker_rearm_scroll_generation: Option<u64>,
    picker_launch_failed: bool,
    workspace_launch_failed: bool,
    workspace_focus: FocusHandle,
    picker_focus: FocusHandle,
    overlay_transition_keys: HashSet<String>,
    divider_drag: Option<DividerDrag>,
    divider_extents: Rc<RefCell<HashMap<u64, f32>>>,
    paste_confirmation: Option<PendingPaste>,
    paste_focus: FocusHandle,
    find: Option<FindBar>,
    find_focus: FocusHandle,
    deck: Option<Deck>,
    deck_focus: FocusHandle,
    deck_results_scroll: ScrollHandle,
    deck_result_layout: Rc<Cell<Option<workspace_workbench::DeckResultLayout>>>,
    deck_reveal_generation: u64,
    deck_reveal_pending: Option<workspace_workbench::DeckRevealRequest>,
    deck_enter_guard: bool,
    picker_scroll: ScrollHandle,
    tabs: TabModel<Tab>,
    tab_strip_scroll: ScrollHandle,
    side_tab_scroll: ScrollHandle,
    side_tab_reveal: SideTabReveal,
    tab_strip_layout: Option<(Option<usize>, usize, Pixels)>,
    terminals: HashMap<u64, Entity<TerminalView>>,
    last_window_title: Option<String>,
    protocol_focus: Option<u64>,
    bell_context_since: Instant,
    bell_cue: Option<(u64, Instant)>,
    bell_rearm_at: Option<Instant>,
    bell_expiry: Option<Task<()>>,
    copy_drag: Rc<CopyDrag>,
    focus_sync_pending: bool,
    /// Palette, toasts, context menu, tab gestures, broadcast (see workspace_interaction.rs).
    ix: Interaction,
    /// Normal window or the dropdown (Quake) window.
    flavor: Flavor,
    _window_activation: Subscription,
    /// Moving or resizing the window re-saves the session (debounced).
    _window_bounds: Subscription,
    /// Connection manager / connect flow / reconnect watch (lane/ssh-ux).
    remote: Entity<RemoteHub>,
    sftp: Option<Entity<SftpPanel>>,
    _remote_events: Subscription,
    /// Repaint the status bar when link stats move.
    _remote_observe: Subscription,
    _sftp_events: Option<Subscription>,
}

const UI_FONT: &str = "Noto Sans CJK SC";

impl Workspace {
    fn locale(&self) -> Locale {
        Locale::for_config(&self.config)
    }

    fn tr<'a>(&self, text: &'a str) -> &'a str {
        self.locale().text(text)
    }

    pub fn new(
        config: Config,
        config_file: ConfigFile,
        vault: SharedVault,
        seed: Seed<'_>,
        flavor: Flavor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let config_file = config_file.fork_workspace();
        let window_activation = cx.observe_window_activation(window, |ws, window, cx| {
            ws.bell_context_since = Instant::now();
            if !window.is_window_active() {
                if ws.named_layout_pending.is_some() {
                    ws.focus_active(window, cx);
                }
                if ws.clear_bell_cue() { cx.notify(); }
                ws.copy_drag.cancel();
                ws.overlay_transition_keys.clear();
                ws.picker_open_press = None;
                ws.deck_enter_guard = false;
                if ws.divider_drag.take().is_some() {
                    cx.notify();
                }
                ws.matcher.reset();
                if ws.paste_confirmation.take().is_some() {
                    ws.focus_active(window, cx);
                }
            }
            ws.queue_protocol_focus_sync(window, cx);
        });
        let window_bounds = cx.observe_window_bounds(window, |ws, _window, cx| ws.schedule_session_save(cx));
        let copy_drag = Rc::new(CopyDrag::for_platform(config.terminal.copy_on_select));
        let remote = cx.new(|cx| RemoteHub::new(config.clone(), config_file.clone(), vault.clone(), window, cx));
        let remote_events = cx.subscribe_in(&remote, window, Self::on_remote_event);
        let remote_observe = cx.observe(&remote, |_, _, cx| cx.notify());
        let ix = Interaction::new(&config, cx);
        let mut ws = Workspace {
            home: false,
            gallery: None,
            gallery_subscription: None,
            matcher: Matcher::new(Self::keymap_for(&config)),
            config,
            config_file,
            named_layout_catalog: Default::default(),
            named_layout_catalog_busy: false,
            named_layout_busy: false,
            named_layout_pending: None,
            named_layout_escape_guard: false,
            named_layout_confirm_guard: false,
            vault,
            schemes: HashMap::new(),
            #[cfg(feature = "settings-ui")]
            settings: None,
            #[cfg(feature = "settings-ui")]
            settings_focus: cx.focus_handle(),
            #[cfg(feature = "settings-ui")]
            settings_subscription: None,
            #[cfg(feature = "settings-ui")]
            settings_save_state: Rc::default(),
            profile_picker: None,
            picker_preview: None,
            picker_inline_plan: None,
            config_generation: 0,
            picker_config_generation: 0,
            picker_generation: 0,
            picker_back_escape_guard: false,
            picker_back_enter_guard: false,
            preview_focus: cx.focus_handle(),
            preview_scroll: ScrollHandle::new(),
            picker_split_target: None,
            picker_destination: PickerDestination::NewTab,
            picker_open_press: None,
            picker_viewport: None,
            picker_scroll_input_epoch: 0,
            picker_rearm_scroll_generation: None,
            picker_launch_failed: false,
            workspace_launch_failed: false,
            workspace_focus: cx.focus_handle(),
            picker_focus: cx.focus_handle(),
            overlay_transition_keys: HashSet::new(),
            divider_drag: None,
            divider_extents: Rc::default(),
            paste_confirmation: None,
            paste_focus: cx.focus_handle(),
            find: None,
            find_focus: cx.focus_handle(),
            deck: None,
            deck_focus: cx.focus_handle(),
            deck_results_scroll: ScrollHandle::new(),
            deck_result_layout: Rc::default(),
            deck_reveal_generation: 0,
            deck_reveal_pending: None,
            deck_enter_guard: false,
            picker_scroll: ScrollHandle::new(),
            tabs: TabModel::new(),
            tab_strip_scroll: ScrollHandle::new(),
            side_tab_scroll: ScrollHandle::new(),
            side_tab_reveal: SideTabReveal::default(),
            tab_strip_layout: None,
            terminals: HashMap::new(),
            last_window_title: None,
            protocol_focus: None,
            bell_context_since: Instant::now(),
            bell_cue: None,
            bell_rearm_at: None,
            bell_expiry: None,
            copy_drag,
            focus_sync_pending: false,
            ix,
            flavor,
            _window_activation: window_activation,
            _window_bounds: window_bounds,
            remote,
            sftp: None,
            _remote_events: remote_events,
            _remote_observe: remote_observe,
            _sftp_events: None,
        };
        ws.apply_seed(seed, window, cx);
        ws.tabs.clear_last_tab();
        if std::env::var_os(workspace_welcome::HOME_ENV).is_some_and(|v| v == "1") {
            ws.home = true;
        }
        if std::env::var_os(crate::design::gallery::GALLERY_ENV).is_some_and(|v| v == "1") {
            ws.open_gallery(window, cx);
        }
        ws
    }

    /// What the app really listens to; see [`crate::actions::effective_keymap`].
    fn keymap_for(config: &Config) -> purrminal_keymap::Keymap {
        crate::actions::effective_keymap(config, purrminal_keymap::Platform::current())
    }

    pub fn apply_config(&mut self, config: Config, cx: &mut Context<Self>) {
        let motion = crate::motion::Motion::for_config(&config);
        self.ix.motion = motion;
        if let Some(gallery) = &self.gallery { gallery.update(cx, |g, cx| g.set_motion(motion, cx)); }
        let for_hub = config.clone();
        self.remote.update(cx, |hub, cx| hub.set_config(for_hub, cx));
        if let Some(panel) = &self.sftp {
            let locale = Locale::for_config(&config);
            panel.update(cx, |panel, cx| panel.set_appearance(locale, motion, cx));
        }
        if config.terminal.bell != self.config.terminal.bell {
            self.clear_bell_cue();
            self.bell_rearm_at = None;
            self.bell_context_since = Instant::now();
        }
        self.copy_drag.set_preference(config.terminal.copy_on_select);
        if config.appearance.quake_hotkey != self.config.appearance.quake_hotkey && self.flavor == Flavor::Normal {
            // Rebind the global grab live (outside this update: it touches the Hub).
            let hotkey = config.appearance.quake_hotkey.clone();
            let weak = cx.entity().downgrade();
            cx.defer(move |cx| {
                let live = workspace_windows::set_quake_hotkey(cx, hotkey.as_deref());
                if hotkey.is_some() && !live {
                    let _ = weak.update(cx, |ws, cx| {
                        ws.toast(ws.tr("Dropdown hotkey unavailable").to_string(), Some(ws.tr("Another program may hold it, or this display cannot grab keys.").to_string()), ToastTone::Warning, cx);
                    });
                }
            });
        }
        self.matcher.set_keymap(Self::keymap_for(&config));
        let configured_font = config.appearance.effective_font_size();
        let reset_zoom = configured_font != self.config.appearance.effective_font_size();
        if self.config.appearance.tabs_location != config.appearance.tabs_location {
            // An active drag's origin belongs to the old content geometry.
            self.divider_drag = None;
        }
        self.config = config;
        self.config_generation = self.config_generation.wrapping_add(1);
        for (id, v) in &self.terminals {
            let scheme = self.schemes.get(id).cloned().flatten();
            let config = &self.config;
            v.update(cx, |v, cx| {
                if reset_zoom { v.font_size = configured_font; }
                v.apply_config(scheme.as_deref(), config);
                cx.notify();
            });
        }
        cx.notify();
    }

    #[cfg(feature = "settings-ui")]
    fn dismiss_settings(&mut self) -> bool {
        if self.settings.take().is_none() {
            return false;
        }
        self.settings_subscription = None;
        self.matcher.reset();
        true
    }

    #[cfg(feature = "settings-ui")]
    fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::settings_view::{SettingsEvent, SettingsView};
        if self.dismiss_settings() {
            self.focus_active(window, cx);
            return;
        }
        let config = self.config.clone();
        let file = self.config_file.clone();
        let parent_focus = self.settings_focus.clone();
        let save_state = self.settings_save_state.clone();
        let view = cx.new(|cx| SettingsView::new(config, file, parent_focus, save_state, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &SettingsEvent, _window, cx| {
            if let SettingsEvent::Changed(cfg) = ev {
                this.apply_config(cfg.clone(), cx);
            }
        });
        self.settings_subscription = Some(sub);
        self.settings = Some(view);
        self.matcher.reset();
        self.focus_active(window, cx);
    }

    fn spawn_terminal(&mut self, profile: &Profile, recent: Option<DirectRecent>, window: &mut Window, cx: &mut Context<Self>) -> Option<u64> {
        let session = match TerminalView::spawn_session(profile, &self.config, &self.vault) {
            Ok(s) => s,
            Err(e) => {
                log::error!("failed to start {}: {e:#}", profile.name);
                return None;
            }
        };
        // Pane ids are process-wide so tabs can move between windows.
        let id = workspace_windows::alloc_id();
        self.install_session(id, session, profile, recent, window, cx);
        Some(id)
    }

    /// Creates the view for `session` under pane `id` (new or replaced).
    fn install_session(&mut self, id: u64, session: crate::session::Session, profile: &Profile, recent: Option<DirectRecent>, window: &mut Window, cx: &mut Context<Self>) {
        self.schemes.insert(id, profile.color_scheme.clone());
        self.remember_profile(id, profile);
        let font_size = self.terminals.get(&id)
            .map_or_else(|| self.config.appearance.effective_font_size(), |v| v.read(cx).font_size);
        let view = cx.new(|cx| TerminalView::new(
            session, profile, &self.config, font_size, id, self.copy_drag.clone(), recent, cx,
        ));
        self.attach_terminal(id, &view, window, cx);
        self.terminals.insert(id, view);
        self.schedule_session_save(cx);
    }

    /// Subscribe this workspace to a pane's events. The subscription is kept
    /// per pane, so a tab moved to another window stops reporting here.
    fn attach_terminal(&mut self, id: u64, view: &Entity<TerminalView>, window: &mut Window, cx: &mut Context<Self>) {
        let sub = cx.subscribe_in(view, window, move |this, view, ev: &TerminalEvent, window, cx| match ev {
            TerminalEvent::TitleChanged => {
                if let Some(panel) = this.sftp.clone().filter(|p| p.read(cx).pane == id) {
                    let title = view.read(cx).title.clone();
                    panel.update(cx, |p, cx| p.on_title(&title, cx));
                }
                if this.tabs.active().is_some_and(|tab| tab.focused == id) {
                    this.sync_window_title(window, cx);
                }
                cx.notify();
            }
            TerminalEvent::FindChanged => {
                if this.find.as_ref().is_some_and(|find| find.pane == id) { cx.notify(); }
            }
            TerminalEvent::InputNoticeChanged => {
                if this.tabs.active().is_some_and(|tab| tab.focused == id) { cx.notify(); }
            }
            TerminalEvent::VisualBell(at) => {
                if !view.read(cx).exited { this.show_bell_cue(id, *at, window, cx); }
            }
            TerminalEvent::Exited { keep: true } => {
                if this.bell_cue.is_some_and(|(pane, _)| pane == id) { this.clear_bell_cue(); }
                this.copy_drag.cancel_owner(id);
                if this.paste_confirmation.as_ref().is_some_and(|paste| paste.pane == id) {
                    this.finish_paste(false, window, cx);
                }
                this.queue_protocol_focus_sync(window, cx);
                cx.notify();
            }
            TerminalEvent::Exited { keep: false } => {
                // A dropped SSH link (not a shell exit) waits for a reconnect.
                if this.remote.update(cx, |hub, cx| hub.should_hold(id, cx)) {
                    cx.notify();
                } else {
                    this.close_pane(id, window, cx);
                }
            }
            TerminalEvent::Output => {
                let visible = this.tabs.active().is_some_and(|t| t.panes.contains(id));
                if !visible && this.ix.activity.insert(id) { cx.notify(); }
            }
            TerminalEvent::BellRang => {
                let visible = window.is_window_active() && this.tabs.active().is_some_and(|t| t.panes.contains(id));
                if !visible && this.ix.bells.insert(id) { cx.notify(); }
            }
            TerminalEvent::Copied(n) => this.copied_toast(*n, cx),
            TerminalEvent::ContextMenu { position, link, has_selection } => {
                if this.is_terminal_pointer_target(id) {
                    this.open_context_menu(id, *position, link.clone(), *has_selection, window, cx);
                }
            }
            TerminalEvent::Broadcast(bytes) => this.mirror_input(id, bytes, cx),
            TerminalEvent::LinkOpened { target, ok } => this.link_toast(target.clone(), *ok, cx),
            TerminalEvent::Focused => {
                if !view.read(cx).focus_handle.is_focused(window) {
                    this.copy_drag.cancel_owner(id);
                    return;
                }
                // Mouse hitboxes can still belong to the last painted tab or
                // a pane hidden by a modal. Restore the current workspace.
                if !this.is_terminal_pointer_target(id) {
                    this.focus_active(window, cx);
                    return;
                }
                if window.is_window_active() && this.find.is_none() && this.deck.is_none() {
                    this.copy_drag.confirm(id);
                } else {
                    this.copy_drag.cancel_owner(id);
                }
                this.dismiss_find(cx);
                if let Some(t) = this.tabs.active_mut() {
                    if t.focused != id && t.panes.contains(id) {
                        // The click already moved GPUI focus; compare pane identity.
                        this.matcher.reset();
                        t.focused = id;
                        this.observe_named_review_source();
                        this.sync_window_title(window, cx);
                    }
                }
                this.queue_protocol_focus_sync(window, cx);
                cx.notify();
            }
        });
        self.ix.subs.insert(id, sub);
    }

    fn prepared_session(&self, prepared: PreparedLink) -> crate::session::Session {
        let mut options = alacritty_terminal::term::Config {
            scrolling_history: self.config.terminal.effective_scrollback_lines() as usize,
            ..Default::default()
        };
        options.default_cursor_style.shape = crate::terminal_view::preferred_cursor_shape(&self.config);
        crate::session::Session::spawn_prepared_remote(
            prepared.description,
            prepared.parts,
            crate::session::GridSize { cols: 80, rows: 24 },
            options,
        )
    }

    fn on_remote_event(&mut self, _hub: &Entity<RemoteHub>, ev: &RemoteEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            RemoteEvent::Open { profile, split, recent } => {
                let recent = recent.borrow_mut().take();
                let ok = match split.filter(|t| self.has_active_pane(*t)) {
                    Some(target) => self.split_profile(profile, Direction::Right, target, recent, window, cx),
                    None => self.create_tab(profile, recent, window, cx),
                };
                self.workspace_launch_failed = !ok;
                self.focus_active(window, cx);
                cx.notify();
            }
            RemoteEvent::Connected { profile, delivery, split } => {
                let Some((link, binding)) = delivery.take() else { return };
                let session = self.prepared_session(link);
                let id = workspace_windows::alloc_id();
                self.install_session(id, session, profile, None, window, cx);
                let placed = split.filter(|t| self.has_active_pane(*t)).is_some_and(|target| {
                    let tab = self.tabs.active_mut().expect("active tab checked");
                    let ok = tab.panes.split(target, Axis::Horizontal, id);
                    if ok {
                        tab.focused = id;
                        tab.maximized = false;
                    }
                    ok
                });
                if !placed {
                    self.tabs.open(Tab { id, panes: PaneTree::Leaf(id), focused: id, maximized: false, name: None, named_template: false });
                }
                self.remote.update(cx, |hub, _| hub.bind_pane(id, profile.clone(), binding));
                self.focus_active(window, cx);
                cx.notify();
            }
            RemoteEvent::Respawn { pane, profile, delivery } => {
                if !self.terminals.contains_key(pane) {
                    return;
                }
                if let Some(link) = self.remote.update(cx, |hub, _| hub.claim_respawn(*pane, delivery)) {
                    let session = self.prepared_session(link);
                    self.install_session(*pane, session, profile, None, window, cx);
                    if self.sftp.as_ref().is_some_and(|p| p.read(cx).pane == *pane) {
                        self.sftp = None;
                        self._sftp_events = None;
                    }
                    self.focus_active(window, cx);
                    cx.notify();
                }
            }
            RemoteEvent::ConfigChanged(config) => self.apply_config(config.clone(), cx),
            RemoteEvent::Dismissed => self.focus_active(window, cx),
        }
    }

    fn toggle_connections(&mut self, query: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.remote.read(cx).open;
        if open && query.is_none() {
            self.remote.update(cx, |hub, cx| hub.hide(cx));
        } else {
            self.remote.update(cx, |hub, cx| hub.show(query, window, cx));
        }
        cx.notify();
    }

    fn toggle_sftp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sftp.take().is_some() {
            self._sftp_events = None;
            self.focus_active(window, cx);
            cx.notify();
            return;
        }
        let Some(pane) = self.tabs.active().map(|t| t.focused) else { return };
        let control = self.remote.read(cx).link(pane).map(|l| l.control.clone());
        let Some(control) = control else {
            log::info!("SFTP needs an SSH tab opened from Connections");
            self.toggle_connections(Some("type:ssh"), window, cx);
            return;
        };
        let title = self.terminals.get(&pane).map(|t| t.read(cx).title.clone()).unwrap_or_default();
        let locale = self.locale();
        let motion = self.ix.motion;
        let panel = cx.new(|cx| SftpPanel::new(pane, title, control, locale, motion, cx));
        let sub = cx.subscribe_in(&panel, window, |this, _, ev: &SftpEvent, window, cx| match ev {
            SftpEvent::Close => {
                this.sftp = None;
                this._sftp_events = None;
                this.focus_active(window, cx);
                cx.notify();
            }
        });
        let handle = panel.read(cx).focus_handle(cx);
        window.focus(&handle);
        self.sftp = Some(panel);
        self._sftp_events = Some(sub);
        cx.notify();
    }

    fn create_tab(&mut self, profile: &Profile, recent: Option<DirectRecent>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.spawn_terminal(profile, recent, window, cx) else { return false };
        self.open_single_pane_tab(id);
        true
    }

    fn open_single_pane_tab(&mut self, id: u64) {
        self.tabs.open(Tab { id, panes: PaneTree::Leaf(id), focused: id, maximized: false, name: None, named_template: false });
        if self.tabs.len() > 1 {
            self.ix.tab_born.insert(id, Instant::now());
        }
    }

    fn new_tab(&mut self, profile: Profile, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(profile.kind, purrminal_config::ProfileKind::Ssh(_)) && !self.tabs.is_empty() {
            self.remote.update(cx, |hub, cx| hub.open_profile(profile, None, window, cx));
            cx.notify();
            return;
        }
        self.workspace_launch_failed = !self.create_tab(&profile, None, window, cx);
        self.focus_active(window, cx);
    }

    fn split(&mut self, side: Direction, window: &mut Window, cx: &mut Context<Self>) {
        let profile = self.config.default_profile();
        let Some(focused) = self.tabs.active().map(|t| t.focused) else { return };
        self.workspace_launch_failed = !self.split_profile(&profile, side, focused, None, window, cx);
        self.focus_active(window, cx);
    }

    fn has_active_pane(&self, id: u64) -> bool {
        self.terminals.contains_key(&id) && self.tabs.active().is_some_and(|t| t.panes.contains(id))
    }

    fn split_profile(
        &mut self,
        profile: &Profile,
        side: Direction,
        target: u64,
        recent: Option<DirectRecent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.has_active_pane(target) {
            return false;
        }
        let Some(id) = self.spawn_terminal(profile, recent, window, cx) else { return false };
        // Spawn is synchronous with workspace state. The preflight checked
        // this exact pane before allowing any connection to start.
        let tab = self.tabs.active_mut().expect("active tab checked before spawn");
        if !tab.panes.split_on(target, side, id) {
            self.terminals.remove(&id);
            self.schemes.remove(&id);
            return false;
        }
        tab.focused = id;
        tab.maximized = false;
        self.flash_focus(id);
        self.sync_broadcast(cx);
        true
    }

    fn release_closed_pane_view(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.sftp.as_ref().is_some_and(|p| p.read(cx).pane == id) {
            self.sftp = None;
            self._sftp_events = None;
        }
        self.copy_drag.cancel_owner(id);
        self.terminals.remove(&id);
        self.schemes.remove(&id);
        self.ix.subs.remove(&id);
        if self.ix.menu.as_ref().is_some_and(|m| m.pane == id) { self.ix.menu = None; }
    }

    fn close_pane(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.remote.update(cx, |hub, _| hub.unbind_pane(id));
        self.release_closed_pane_view(id, cx);
        let Some(i) = self.tabs.position(|t| t.panes.contains(id)) else { return };
        if self.tabs.get(i).is_some_and(|t| t.panes.leaves().len() == 1) {
            let tab = self.tabs.get(i).expect("tab exists");
            let snapshot = Tab { id: tab.id, panes: tab.panes.clone(), focused: tab.focused, maximized: false, name: None, named_template: tab.named_template };
            self.remember_closed_tab(&snapshot);
        } else {
            self.ix.pane_profiles.remove(&id);
            self.ix.activity.remove(&id);
            self.ix.bells.remove(&id);
        }
        let tab = self.tabs.get_mut(i).expect("position returned an existing tab");
        if let Some(rest) = tab.panes.clone().remove(id) {
            if tab.focused == id {
                tab.focused = rest.leaves()[0];
            }
            tab.panes = rest;
            tab.maximized = false;
            self.sync_broadcast(cx);
        } else {
            self.tabs.close(i);
            if self.tabs.is_empty() {
                self.close_empty_window(window, cx);
                return;
            }
        }
        self.schedule_session_save(cx);
        self.focus_active(window, cx);
    }

    fn close_tab(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.ix.rename.as_ref().is_some_and(|r| self.tabs.get(i).is_some_and(|t| t.id == r.tab_id)) {
            self.ix.rename = None;
        }
        let tab = self.remote.update(cx, |hub, _| self.tabs.close_and_unbind(i, |id| hub.unbind_pane(id)));
        if let Some(tab) = tab {
            self.remember_closed_tab(&tab);
            tab.panes.for_each_leaf(&mut |id| self.release_closed_pane_view(id, cx));
        }
        if self.tabs.is_empty() {
            self.close_empty_window(window, cx);
            return;
        }
        self.schedule_session_save(cx);
        self.focus_active(window, cx);
    }

    fn sync_window_title(&mut self, window: &mut Window, cx: &App) {
        let Some(tab) = self.tabs.active() else { return };
        let Some(view) = self.terminals.get(&tab.focused) else { return };
        let title = &view.read(cx).title;
        if self.last_window_title.as_deref() != Some(title.as_str()) {
            window.set_window_title(&format!("{title} — Purrminal"));
            self.last_window_title = Some(title.clone());
        }
    }

    fn is_terminal_pointer_target(&self, id: u64) -> bool {
        #[cfg(feature = "settings-ui")]
        if self.settings.is_some() { return false; }
        self.profile_picker.is_none() && self.picker_preview.is_none()
            && self.paste_confirmation.is_none() && !self.ix.palette_open()
            && self.tabs.active().is_some_and(|tab| {
                if tab.maximized { tab.focused == id } else { tab.panes.contains(id) }
            })
    }

    fn queue_protocol_focus_sync(&mut self, window: &Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.focus_sync_pending, true) {
            return;
        }
        // One dispatch can restore an old handle and then immediately switch
        // tabs. Observe the final handle, before the next physical input.
        cx.defer_in(window, |ws, window, cx| {
            ws.focus_sync_pending = false;
            let next = if window.is_window_active() {
                ws.tabs.active().map(|tab| tab.focused).filter(|id| {
                    ws.terminals.get(id).is_some_and(|view| {
                        let term = view.read(cx);
                        !term.exited && term.focus_handle.is_focused(window)
                    })
                })
            } else { None };
            if ws.protocol_focus == next { return; }
            let prior = std::mem::replace(&mut ws.protocol_focus, next);
            if let Some(view) = prior.and_then(|id| ws.terminals.get(&id)) {
                view.update(cx, |term, _| term.report_protocol_focus(false));
            }
            if let Some(view) = next.and_then(|id| ws.terminals.get(&id)) {
                view.update(cx, |term, _| term.report_protocol_focus(true));
            }
        });
    }

    fn clear_bell_cue(&mut self) -> bool {
        self.bell_expiry = None;
        self.bell_cue.take().is_some()
    }

    fn show_bell_cue(&mut self, pane: u64, at: Instant, window: &Window, cx: &mut Context<Self>) {
        const HOLD: Duration = Duration::from_millis(1200);
        const REST: Duration = Duration::from_millis(600);
        let now = Instant::now();
        if self.config.terminal.bell != Bell::Visual || !window.is_window_active()
            || !self.is_terminal_pointer_target(pane) || at < self.bell_context_since
            || now.saturating_duration_since(at) >= HOLD
            || self.bell_cue.is_some() || self.bell_rearm_at.is_some_and(|next| now < next)
        {
            return;
        }
        let until = now + HOLD;
        self.bell_cue = Some((pane, until));
        self.bell_rearm_at = Some(until + REST);
        let timer = cx.background_executor().timer(HOLD);
        self.bell_expiry = Some(cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            timer.await;
            let _ = this.update(cx, |ws, cx| {
                if ws.bell_cue == Some((pane, until)) {
                    ws.bell_cue = None;
                    ws.bell_rearm_at = Some(Instant::now() + REST);
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn focus_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.observe_named_review_source();
        drop(self.named_layout_pending.take());
        self.bell_context_since = Instant::now();
        if self.bell_cue.is_some_and(|(pane, _)| !self.is_terminal_pointer_target(pane)) {
            self.clear_bell_cue();
        }
        self.copy_drag.cancel();
        self.queue_protocol_focus_sync(window, cx);
        self.divider_drag = None;
        // Keep the active pane's native title even while an overlay owns focus.
        self.sync_window_title(window, cx);
        self.clear_active_activity();
        if self.ix.palette_open() {
            window.focus(&self.ix.palette_focus);
            cx.notify();
            return;
        }
        if self.ix.menu_open() {
            if self.ix.menu.as_ref().is_some_and(|m| self.has_active_pane(m.pane)) {
                window.focus(&self.ix.menu_focus);
                cx.notify();
                return;
            }
            self.ix.menu = None;
        }
        if let Some(r) = &self.ix.rename {
            if self.tabs.iter().any(|t| t.id == r.tab_id) {
                window.focus(&self.ix.rename_focus);
                cx.notify();
                return;
            }
            self.ix.rename = None;
        }
        if let Some(deck) = &self.deck {
            if self.tabs.active().is_some_and(|t| t.focused == deck.pane) && self.has_active_pane(deck.pane) {
                window.focus(&self.deck_focus);
                cx.notify();
                return;
            }
            self.dismiss_deck(cx);
        }
        if let Some(find) = &self.find {
            if self.tabs.active().is_some_and(|tab| tab.focused == find.pane) && self.has_active_pane(find.pane) {
                window.focus(&self.find_focus);
                cx.notify();
                return;
            }
            self.dismiss_find(cx);
        }
        if let Some(paste) = &self.paste_confirmation {
            if self.is_active_paste_target(paste.pane, cx) {
                window.focus(&self.paste_focus);
                cx.notify();
                return;
            }
            self.paste_confirmation = None;
        }
        if self.profile_picker.is_some() {
            window.focus(if self.picker_preview.is_some() { &self.preview_focus } else { &self.picker_focus });
            cx.notify();
            return;
        }
        #[cfg(feature = "settings-ui")]
        if self.settings.is_some() {
            window.focus(&self.settings_focus);
            cx.notify();
            return;
        }
        if let Some(t) = self.tabs.active() {
            if let Some(v) = self.terminals.get(&t.focused) {
                let terminal = v.read(cx);
                if !terminal.focus_handle.is_focused(window) {
                    self.matcher.reset();
                }
                window.focus(&terminal.focus_handle);
                cx.notify();
                return;
            }
        }
        // Startup can fail before the workspace has any terminal focus handle.
        window.focus(&self.workspace_focus);
        cx.notify();
    }

    fn dismiss_find(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(find) = self.find.take() else { return false; };
        if let Some(term) = self.terminals.get(&find.pane) {
            term.update(cx, |v, cx| v.clear_find(cx));
        }
        self.matcher.reset();
        cx.notify();
        true
    }

    fn toggle_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dismiss_find(cx)
            && let Some(pane) = self.tabs.active().map(|t| t.focused)
            && self.terminals.contains_key(&pane)
        {
            self.find = Some(FindBar { pane, entry: Entry::default(), query: Default::default() });
            self.matcher.reset();
        }
        self.focus_active(window, cx);
    }

    fn run_find(&mut self, nav: Option<FindDirection>, cx: &mut Context<Self>) {
        if let Some(find) = &mut self.find
            && self.tabs.active().is_some_and(|tab| tab.focused == find.pane)
            && let Some(term) = self.terminals.get(&find.pane)
        {
            find.query.update(find.entry.text());
            term.update(cx, |v, cx| v.find_text(&mut find.query, nav, cx));
            cx.notify();
        }
    }

    fn find_key(&mut self, ev: &KeyDownEvent, key: &str, stroke: Option<purrminal_keymap::Keystroke>,
        window: &mut Window, cx: &mut Context<Self>,
    ) {
        let m = ev.keystroke.modifiers;
        let composing = self.find.as_ref().is_some_and(|f| f.entry.composition.active());
        if composing && !m.control && !m.alt && !m.platform { return; }

        // Keep the configured Search action available to close the bar, but
        // no unrelated terminal action may execute while typing a query.
        if !ev.is_held {
            match stroke.map(|stroke| self.matcher.push(stroke)) {
                Some(MatchResult::Action(id)) if Action::from_id(&id) == Some(Action::Search) => {
                    cx.stop_propagation();
                    self.overlay_transition_keys.insert(key.into());
                    self.toggle_find(window, cx);
                    return;
                }
                Some(MatchResult::Pending) if m.control || m.alt || m.platform => {
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }
        if !m.control && !m.platform && !m.alt && defer_key_to_platform(
            cfg!(target_os = "windows"), false, false, key, ev.keystroke.key_char.as_deref(),
        ) { return; }

        cx.stop_propagation();
        let Some(find) = &mut self.find else { return; };
        let changed = if (m.control || m.platform) && !m.alt {
            match key {
                "a" if !m.shift => { find.entry.select_all(); false }
                "c" if !m.shift => {
                    if !ev.is_held && self.find_focus.is_focused(window)
                        && let Some(text) = find.entry.copyable_selection()
                    {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
                    }
                    return;
                }
                "v" => cx.read_from_clipboard().and_then(|item| item.text())
                    .is_some_and(|text| find.entry.insert(&text)),
                _ => false,
            }
        } else if !m.alt {
            match key {
                "escape" if !ev.is_held => {
                    self.overlay_transition_keys.insert(key.into());
                    self.toggle_find(window, cx);
                    return;
                }
                "enter" => {
                    self.run_find(Some(if m.shift { FindDirection::Left } else { FindDirection::Right }), cx);
                    return;
                }
                "left" | "right" | "home" | "end" => { find.entry.move_to(key, m.shift); false }
                "backspace" | "delete" => find.entry.delete(key == "delete"),
                _ => ev.keystroke.key_char.as_deref().is_some_and(|s| !s.is_empty() && find.entry.insert(s)),
            }
        } else { false };
        if changed { self.run_find(None, cx); } else { cx.notify(); }
    }

    fn active_terminal(&self) -> Option<Entity<TerminalView>> {
        self.tabs.active().and_then(|t| self.terminals.get(&t.focused).cloned())
    }

    fn is_active_paste_target(&self, pane: u64, cx: &App) -> bool {
        self.tabs.active().is_some_and(|tab| tab.focused == pane)
            && self.has_active_pane(pane)
            && self.terminals.get(&pane).is_some_and(|view| !view.read(cx).exited)
    }

    fn begin_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.tabs.active().map(|tab| tab.focused) else { return };
        let Some(term) = self.terminals.get(&pane).cloned() else { return };
        if term.read(cx).exited {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|item| owned_clipboard_text(item.into_entries()))
        else { return };
        if needs_paste_confirmation(
            &text,
            self.config.terminal.warn_on_multiline_paste,
            term.read(cx).is_alternate_screen(),
        ) {
            self.paste_confirmation = Some(PendingPaste { pane, text });
            self.matcher.reset();
            self.focus_active(window, cx);
        } else {
            term.update(cx, |terminal, cx| terminal.paste_text(text, cx));
        }
    }

    fn finish_paste(&mut self, accepted: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(paste) = self.paste_confirmation.take() else { return };
        if accepted && window.is_window_active() && self.is_active_paste_target(paste.pane, cx) {
            if let Some(term) = self.terminals.get(&paste.pane) {
                term.update(cx, |terminal, cx| terminal.paste_text(paste.text, cx));
            }
        }
        self.matcher.reset();
        self.focus_active(window, cx);
    }

    fn zoom_terminals(&self, adjust: impl Fn(f32) -> f32, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.active() else { return };
        if !self.terminals.contains_key(&tab.focused) { return; }
        let all = self.ix.broadcast.contains(&tab.id);
        tab.panes.for_each_focused(tab.focused, all, |id| {
            if let Some(view) = self.terminals.get(&id) {
                view.update(cx, |v, cx| {
                    let size = adjust(v.font_size);
                    if size != v.font_size {
                        v.font_size = size;
                        cx.notify();
                    }
                });
            }
        });
        cx.notify();
    }

    fn nav(&mut self, dir: Option<Direction>, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.tabs.active().map(|t| t.focused);
        self.nav_inner(dir, forward, window, cx);
        if let Some(after) = self.tabs.active().map(|t| t.focused) && Some(after) != before {
            self.flash_focus(after);
        }
    }

    fn nav_inner(&mut self, dir: Option<Direction>, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.active_mut() {
            let next = match dir {
                Some(d) => t.panes.neighbor(t.focused, d),
                None => t.panes.cycle(t.focused, forward),
            };
            if let Some(n) = next {
                t.focused = n;
            }
        }
        self.focus_active(window, cx);
    }

    fn dismiss_profile_picker(&mut self) -> bool {
        self.picker_open_press = None;
        self.picker_rearm_scroll_generation = None;
        self.picker_inline_plan = None;
        if self.profile_picker.take().is_none() {
            return false;
        }
        self.picker_preview = None;
        self.picker_back_escape_guard = false;
        self.picker_back_enter_guard = false;
        self.picker_generation = self.picker_generation.wrapping_add(1);
        self.picker_split_target = None;
        self.picker_destination = PickerDestination::NewTab;
        self.picker_launch_failed = false;
        self.matcher.reset();
        true
    }

    fn toggle_profile_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dismiss_profile_picker() {
            #[cfg(feature = "settings-ui")]
            {
                self.dismiss_settings();
            }
            self.picker_scroll = ScrollHandle::new();
            let picker = ProfilePicker::new(&self.config);
            if picker.selected_row().is_some() {
                self.picker_scroll.scroll_to_item(PICKER_FIRST_PROFILE_ITEM + picker.selected_position());
            }
            self.profile_picker = Some(picker);
            self.picker_config_generation = self.config_generation;
            self.picker_generation = self.picker_generation.wrapping_add(1);
            if Self::picker_ultra_short(window.viewport_size().height, self.config.has_ambiguous_default()) {
                // The new ScrollHandle does not know its clip until the first
                // frame. Reveal a later default after that clip is measured.
                self.picker_rearm_scroll_generation = Some(self.picker_generation);
            }
            self.picker_split_target = self.tabs.active().map(|tab| tab.focused);
            self.matcher.reset();
        }
        self.focus_active(window, cx);
    }

    fn picker_row_visible(&self, position: usize) -> bool {
        let clip = self.picker_scroll.bounds();
        let offset = self.picker_scroll.offset().y;
        self.picker_scroll.bounds_for_item(PICKER_FIRST_PROFILE_ITEM + position).is_some_and(|row| {
            row.top() + offset >= clip.top() && row.bottom() + offset <= clip.bottom()
        })
    }

    fn picker_query_changed(&mut self, cx: &mut Context<Self>) {
        self.picker_generation = self.picker_generation.wrapping_add(1);
        self.picker_launch_failed = false;
        if let Some(picker) = &self.profile_picker {
            if picker.selected_row().is_some() {
                self.picker_scroll.scroll_to_item(PICKER_FIRST_PROFILE_ITEM + picker.selected_position());
            } else {
                self.picker_scroll.scroll_to_top_of_item(0);
            }
        }
        cx.notify();
    }

    fn picker_keyboard_edit_committed(&mut self, fresh: bool, cx: &mut Context<Self>) {
        let rearmed = fresh && (self.picker_back_escape_guard || self.picker_back_enter_guard);
        if rearmed {
            self.picker_back_escape_guard = false;
            self.picker_back_enter_guard = false;
        }
        self.picker_query_changed(cx);
        if rearmed {
            // The restored keyboard hints can wrap and shrink the list clip.
            self.picker_rearm_scroll_generation = Some(self.picker_generation);
        }
    }

    fn change_picker_filter(&mut self, direction: Option<bool>, cx: &mut Context<Self>) {
        if self.picker_preview.is_some() { return; }
        self.picker_back_escape_guard = false;
        self.picker_back_enter_guard = false;
        if let Some(picker) = &mut self.profile_picker {
            self.picker_launch_failed = false;
            picker.change_filter(direction);
            self.picker_query_changed(cx);
        }
    }

    fn set_picker_destination(&mut self, destination: PickerDestination, cx: &mut Context<Self>) {
        if self.profile_picker.is_some() && self.picker_preview.is_none()
            && (destination == PickerDestination::NewTab || self.picker_target().is_some())
        {
            if self.picker_destination != destination {
                self.picker_generation = self.picker_generation.wrapping_add(1);
            }
            self.picker_back_escape_guard = false;
            self.picker_back_enter_guard = false;
            self.picker_destination = destination;
            self.picker_launch_failed = false;
            cx.notify();
        }
    }

    fn picker_target(&self) -> Option<u64> {
        self.picker_split_target.filter(|id| self.has_active_pane(*id))
    }

    fn select_picker_row(&mut self, row: usize, generation: u64, cx: &mut Context<Self>) {
        if self.picker_preview.is_some() || generation != self.picker_generation
            || self.picker_config_generation != self.config_generation
        {
            return;
        }
        let Some(picker) = &mut self.profile_picker else { return };
        if picker.composition.active() || picker.selected_row() == Some(row) { return; }
        picker.select_row(row);
        if picker.selected_row() == Some(row) {
            self.picker_query_changed(cx);
        }
    }

    fn picker_open_intent(&self) -> Option<PickerOpenIntent> {
        if self.picker_preview.is_some() || self.picker_config_generation != self.config_generation {
            return None;
        }
        let picker = self.profile_picker.as_ref()?;
        if picker.composition.active() { return None; }
        let row = picker.selected_row()?;
        picker.profile(row)?;
        let split_target = match self.picker_destination {
            PickerDestination::NewTab => None,
            PickerDestination::SplitRight => Some(self.picker_target()?),
        };
        Some(PickerOpenIntent {
            row, picker_generation: self.picker_generation, config_generation: self.config_generation,
            destination: self.picker_destination, split_target,
        })
    }

    fn open_picker_row(&mut self, row: usize, generation: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(intent) = self.picker_open_intent() else { return };
        if intent.row != row || intent.picker_generation != generation { return; }
        let Some(profile) = self.profile_picker.as_ref().and_then(|p| p.profile(row)).cloned() else { return };
        if matches!(profile.kind, purrminal_config::ProfileKind::Ssh(_)) {
            // SSH runs through the connect card (host key, secrets, retry).
            let split = match intent.destination {
                PickerDestination::NewTab => None,
                PickerDestination::SplitRight => intent.split_target,
            };
            self.dismiss_profile_picker();
            self.workspace_launch_failed = false;
            self.remote.update(cx, |hub, cx| hub.open_profile(profile, split, window, cx));
            cx.notify();
            return;
        }
        let started = match intent.destination {
            PickerDestination::NewTab => self.create_tab(&profile, None, window, cx),
            PickerDestination::SplitRight => {
                let Some(target) = intent.split_target else { return };
                self.split_profile(&profile, Direction::Right, target, None, window, cx)
            }
        };
        if started {
            self.dismiss_profile_picker();
            self.workspace_launch_failed = false;
            self.focus_active(window, cx);
        } else {
            self.picker_launch_failed = true;
            cx.notify();
        }
    }

    pub fn dispatch(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        self.copy_drag.cancel();
        self.home = false;
        if self.gallery.is_some() {
            self.close_gallery(window, cx);
        }
        // The review is inspection only, including top-bar session actions.
        if self.picker_preview.is_some()
            && matches!(action, Action::NewTab | Action::DuplicateTab | Action::NewWindow | Action::SplitRight | Action::SplitBottom | Action::SplitLeft | Action::SplitTop)
        {
            return;
        }
        if self.divider_drag.take().is_some() {
            cx.notify();
        }
        if action != Action::Workbench && self.dismiss_deck(cx) {
            self.focus_active(window, cx);
        }
        if action != Action::CommandPalette && self.ix.palette_open() {
            self.close_palette(window, cx);
        }
        if self.ix.menu_open() {
            self.close_menu(window, cx);
        }
        if action != Action::RenameTab && self.ix.rename.is_some() {
            self.finish_rename(true, window, cx);
        }
        // Toolbar actions leave the confirmation without sending its snapshot.
        if self.paste_confirmation.is_some() {
            self.finish_paste(false, window, cx);
        }
        if action != Action::Search && self.dismiss_find(cx) {
            self.focus_active(window, cx);
        }
        if action != Action::ProfileSelector && self.dismiss_profile_picker() {
            self.focus_active(window, cx);
        }
        let term = self.active_terminal();
        let rows = term.as_ref().map(|t| t.read(cx).screen_rows()).unwrap_or(24) as i32;
        match action {
            Action::NewTab => self.new_tab(self.config.default_profile(), window, cx),
            Action::DuplicateTab => self.duplicate_tab(window, cx),
            Action::NewWindow => self.open_fresh_window(cx),
            Action::ProfileSelector => self.toggle_profile_picker(window, cx),
            Action::Workbench => self.toggle_deck(window, cx),
            Action::Search => self.toggle_find(window, cx),
            Action::CloseTab => {
                if let Some(i) = self.tabs.active_index() {
                    self.close_tab(i, window, cx);
                }
            }
            Action::NextTab => {
                self.tabs.next();
                self.focus_active(window, cx);
            }
            Action::PreviousTab => {
                self.tabs.previous();
                self.focus_active(window, cx);
            }
            Action::ToggleLastTab => {
                if self.tabs.toggle_last() {
                    self.focus_active(window, cx);
                }
            }
            Action::MoveTabLeft => {
                let before = self.tab_order();
                self.tabs.move_active_left();
                self.note_tab_moves(&before);
                cx.notify();
            }
            Action::MoveTabRight => {
                let before = self.tab_order();
                self.tabs.move_active_right();
                self.note_tab_moves(&before);
                cx.notify();
            }
            Action::SelectTab(i) => {
                if self.tabs.select(i) {
                    self.focus_active(window, cx);
                }
            }
            Action::Copy => {
                if let Some(t) = term {
                    t.update(cx, |t, cx| t.copy(cx));
                }
            }
            Action::Paste => self.begin_paste(window, cx),
            Action::SelectAll => {
                if let Some(t) = term {
                    t.update(cx, |t, cx| t.select_all(cx));
                }
            }
            Action::ZoomIn => self.zoom_terminals(|size| step_font_size(size, 1), cx),
            Action::ZoomOut => self.zoom_terminals(|size| step_font_size(size, -1), cx),
            Action::ResetZoom => self.zoom_terminals(|_| self.config.appearance.effective_font_size(), cx),
            Action::ScrollUp | Action::ScrollDown | Action::ScrollPageUp | Action::ScrollPageDown
            | Action::ScrollToTop | Action::ScrollToBottom => {
                let s = match action {
                    Action::ScrollUp => Scroll::Delta(1),
                    Action::ScrollDown => Scroll::Delta(-1),
                    Action::ScrollPageUp => Scroll::Delta(rows.max(2) - 1),
                    Action::ScrollPageDown => Scroll::Delta(-(rows.max(2) - 1)),
                    Action::ScrollToTop => Scroll::Top,
                    _ => Scroll::Bottom,
                };
                if let Some(t) = term {
                    t.update(cx, |t, cx| t.scroll(s, cx));
                }
            }
            Action::SplitRight => self.split(Direction::Right, window, cx),
            Action::SplitBottom => self.split(Direction::Down, window, cx),
            Action::SplitLeft => self.split(Direction::Left, window, cx),
            Action::SplitTop => self.split(Direction::Up, window, cx),
            Action::WidenPane | Action::NarrowPane | Action::TallerPane | Action::ShorterPane => {
                if let Some((id, ratio)) = self.pane_resize_plan(action) {
                    self.set_divider_ratio(id, ratio, cx);
                    self.schedule_session_save(cx);
                }
            }
            Action::SelectPane(i) => {
                if let Some(pane) = self.tabs.active_mut().and_then(|tab| tab.select_numbered_pane(i)) {
                    self.ix.zoom_since = None;
                    self.flash_focus(pane);
                    self.focus_active(window, cx);
                }
            }
            Action::PaneNavLeft => self.nav(Some(Direction::Left), true, window, cx),
            Action::PaneNavRight => self.nav(Some(Direction::Right), true, window, cx),
            Action::PaneNavUp => self.nav(Some(Direction::Up), true, window, cx),
            Action::PaneNavDown => self.nav(Some(Direction::Down), true, window, cx),
            Action::PaneNavNext => self.nav(None, true, window, cx),
            Action::PaneNavPrevious => self.nav(None, false, window, cx),
            Action::PaneMaximize => {
                if let Some(t) = self.tabs.active_mut() {
                    t.maximized = !t.maximized;
                    let zoomed = t.maximized;
                    self.ix.zoom_since = zoomed.then(Instant::now);
                }
                cx.notify();
            }
            Action::ClosePane => {
                if let Some(id) = self.tabs.active().map(|t| t.focused) {
                    self.close_pane(id, window, cx);
                }
            }
            Action::ToggleFullscreen => window.toggle_fullscreen(),
            Action::Settings => {
                #[cfg(feature = "settings-ui")]
                self.toggle_settings(window, cx);
            }
            Action::Connections => self.toggle_connections(None, window, cx),
            Action::SerialConnections => self.toggle_connections(Some("type:serial"), window, cx),
            Action::OpenSftp => self.toggle_sftp(window, cx),
            Action::CommandPalette => self.toggle_palette(window, cx),
            Action::PaneFocusAll => self.toggle_broadcast(cx),
            Action::PinTab => {
                if let Some(id) = self.tabs.active().map(|t| t.id) {
                    self.toggle_pin(id, cx);
                }
            }
            Action::RenameTab => {
                if let Some(id) = self.tabs.active().map(|t| t.id) {
                    if self.ix.rename.as_ref().is_some_and(|r| r.tab_id == id) {
                        self.finish_rename(true, window, cx);
                    } else {
                        self.begin_rename(id, window, cx);
                    }
                }
            }
            Action::ReopenTab => self.reopen_tab(window, cx),
            Action::Clear => {
                if let Some(t) = term {
                    t.update(cx, |t, cx| t.clear_scrollback(cx));
                    self.toast(self.tr("Scrollback cleared").to_string(), None, ToastTone::Accent, cx);
                }
            }
            Action::QuakeToggle => cx.defer(workspace_windows::toggle_quake),
            Action::TearOffTab => self.tear_off_active(window, cx),
        }
    }

    fn on_key_capture(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A staged layout has not selected a destination for terminal input.
        // Keep physical keys away from both the old and uncommitted panes.
        if self.named_layout_pending.is_some() {
            if ev.keystroke.key == "escape" {
                self.named_layout_escape_guard = true;
                self.focus_active(window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.named_layout_escape_guard {
            if ev.keystroke.key == "escape" {
                cx.stop_propagation();
                return;
            }
            if !matches!(ev.keystroke.key.as_str(), "control" | "ctrl" | "shift" | "alt" | "super" | "meta") {
                self.named_layout_escape_guard = false;
            }
        }
        // X11 can emit fake KeyUp/Down pairs during auto-repeat. Keep the
        // dedicated template-confirm key owned across modifier release and
        // the focus change. The first fresh Enter or printable key still
        // belongs to the terminal, not this guard.
        if self.named_layout_confirm_guard {
            let key = ev.keystroke.key.as_str();
            if key.eq_ignore_ascii_case("f2") {
                cx.stop_propagation();
                return;
            }
            if !matches!(key, "control" | "ctrl" | "shift" | "alt" | "super" | "meta") {
                self.named_layout_confirm_guard = false;
            }
        }
        self.copy_drag.cancel();
        // The connection manager and the SFTP panel own their keys.
        if self.remote.read(cx).open {
            return;
        }
        if let Some(p) = self.sftp.as_ref().filter(|p| p.read(cx).focus.contains_focused(window, cx)) {
            // An open sheet (rename, mkdir, chmod, preview…) takes every key.
            if p.read(cx).has_sheet() {
                return;
            }
            let k = ev.keystroke.key.as_str();
            if matches!(k, "up" | "down" | "pageup" | "pagedown" | "enter" | "backspace" | "escape" | "space" | "delete" | "f2" | "f7") || ev.keystroke.modifiers.control {
                return;
            }
        }
        let m = ev.keystroke.modifiers;
        let key = normalize_key(&ev.keystroke.key);
        #[cfg(feature = "settings-ui")]
        if let Some(view) = self.settings.as_ref().filter(|v| v.read(cx).finding_section()).cloned() {
            // A modal text field owns its shortcuts before Home/gallery or
            // other workspace commands can dismiss it. Keep the opening key's
            // physical hold from also typing into the newly focused field.
            if self.overlay_transition_keys.contains(&key) {
                cx.stop_propagation();
                return;
            }
            self.matcher.reset();
            view.update(cx, |settings, cx| settings.on_finder_key(ev, &key, window, cx));
            if !ev.is_held && matches!(key.as_str(), "escape" | "enter") && !view.read(cx).finding_section() {
                self.overlay_transition_keys.insert(key);
            }
            return;
        }
        if self.on_design_key(&key, m, ev.is_held, window, cx) {
            cx.stop_propagation();
            return;
        }
        if self.gallery.is_some() {
            // The gallery owns the keyboard while open.
            return;
        }
        // Suppress auto-repeat of the same explicit confirm chord after its
        // action moved focus, even if the backend emits artificial KeyUp.
        if self.deck_enter_guard {
            if key == "enter" && (m.control || m.platform) {
                cx.stop_propagation();
                return;
            }
            if !m.control && !m.platform {
                self.deck_enter_guard = false;
            }
        }
        if self.overlay_transition_keys.contains(&key) {
            // X11 GPUI does not consistently mark repeat keydowns as held.
            // Own the transition key until its release, across focus changes.
            cx.stop_propagation();
            return;
        }
        if self.paste_confirmation.is_some() {
            cx.stop_propagation();
            if !ev.is_held && !m.alt && !m.shift && !m.platform {
                if key == "escape" && !m.control {
                    self.overlay_transition_keys.insert(key);
                    self.finish_paste(false, window, cx);
                } else if key == "enter" && m.control {
                    self.overlay_transition_keys.insert(key);
                    self.finish_paste(true, window, cx);
                }
            }
            return;
        }
        let stroke = Chord {
            ctrl: m.control,
            alt: m.alt,
            shift: m.shift,
            meta: m.platform,
            key: key.clone(),
        }.to_tabby();
        if self.ix.menu_open() {
            return self.menu_key(ev, &key, window, cx);
        }
        if self.ix.rename.is_some() && self.ix.rename_focus.is_focused(window) {
            return self.rename_key(ev, &key, window, cx);
        }
        if self.ix.palette_open() {
            return self.palette_key(ev, &key, stroke, window, cx);
        }
        if self.deck.is_some() {
            return self.deck_key(ev, &key, stroke, window, cx);
        }
        if self.find.is_some() {
            return self.find_key(ev, &key, stroke, window, cx);
        }
        if self.picker_preview.is_some() {
            return self.on_preview_key(ev, &key, window, cx);
        }
        if self.profile_picker.is_some() {
            // A fake stock-X11 release must not let a held Esc back out a
            // second overlay, or a held Enter open a profile after mouse Back.
            // A different picker action deliberately rearms these keys.
            if (key == "escape" && self.picker_back_escape_guard)
                || (key == "enter" && self.picker_back_enter_guard)
            {
                cx.stop_propagation();
                return;
            }
            // The terminal isn't rendered here. Let platform text input handle
            // a live composition, rather than opening a row on IME confirmation.
            let composing = self.profile_picker.as_ref().is_some_and(|p| p.composition.active());
            if composing && !m.control && !m.alt && !m.platform {
                return;
            }
            let movement = RowMove::from_key(&key);
            let rearmed = !ev.is_held && !m.alt && !m.control && !m.platform && !m.shift
                && (movement.is_some() || matches!(key.as_str(), "left" | "right" | "backspace" | "tab" | "f2"))
                && (self.picker_back_escape_guard || self.picker_back_enter_guard);
            if rearmed {
                self.picker_back_escape_guard = false;
                self.picker_back_enter_guard = false;
                cx.notify();
            }
            if !ev.is_held {
                match stroke.map(|stroke| self.matcher.push(stroke)) {
                    Some(MatchResult::Action(id)) if Action::from_id(&id) == Some(Action::ProfileSelector) => {
                        cx.stop_propagation();
                        self.overlay_transition_keys.insert(key);
                        self.toggle_profile_picker(window, cx);
                        return;
                    }
                    Some(MatchResult::Pending) => {
                        cx.stop_propagation();
                        return;
                    }
                    _ => {}
                }
            }
            if m.control || m.alt || m.platform {
                cx.stop_propagation();
                if (m.control || m.platform) && !m.alt && !m.shift && key == "backspace"
                    && self.profile_picker.as_mut().is_some_and(|p| p.delete_query(true))
                {
                    self.picker_keyboard_edit_committed(!ev.is_held, cx);
                }
                // Paste belongs to the focused search, never to the hidden PTY.
                if (m.control || m.platform) && !m.alt && !m.shift && key == "v"
                    && !ev.is_held && !composing && window.is_window_active()
                    && self.picker_focus.is_focused(window)
                    && let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
                    && self.profile_picker.as_mut().is_some_and(|p| p.append_query(&text))
                {
                    self.picker_open_press = None;
                    self.picker_keyboard_edit_committed(true, cx);
                }
                return;
            }
            if defer_key_to_platform(cfg!(target_os = "windows"), false, false, &key,
                ev.keystroke.key_char.as_deref())
            {
                return;
            }
            cx.stop_propagation();
            if key == "backspace" {
                if self.profile_picker.as_mut().is_some_and(|p| p.delete_query(false)) {
                    self.picker_query_changed(cx);
                }
                return;
            }
            if let Some(typed) = ev.keystroke.key_char.as_deref()
                && !typed.is_empty() && !typed.chars().any(char::is_control)
            {
                self.picker_back_escape_guard = false;
                self.picker_back_enter_guard = false;
                if self.profile_picker.as_mut().is_some_and(|p| p.append_query(typed)) {
                    self.picker_query_changed(cx);
                }
                return;
            }
            if m.shift {
                return;
            }
            if key == "f2" && !ev.is_held {
                self.overlay_transition_keys.insert(key);
                self.preview_picker_row(self.picker_generation, window, cx);
                return;
            }
            if key == "tab" && !ev.is_held {
                // Do not toggle on X11 autorepeat.
                self.overlay_transition_keys.insert(key);
                let destination = if self.picker_destination == PickerDestination::NewTab {
                    PickerDestination::SplitRight
                } else {
                    PickerDestination::NewTab
                };
                self.set_picker_destination(destination, cx);
                return;
            }
            let picker = self.profile_picker.as_mut().expect("open profile picker");
            match (key.as_str(), movement) {
                ("left" | "right", _) if picker.can_filter() => {
                    self.change_picker_filter(Some(key == "right"), cx);
                }
                (_, Some(movement)) => {
                    self.picker_launch_failed = false;
                    let reanchor = rearmed || self.picker_rearm_scroll_generation == Some(self.picker_generation);
                    let previous = picker.selected_row();
                    let page_rows = if matches!(movement, RowMove::PageUp | RowMove::PageDown) {
                        let row = self.picker_scroll.bounds_for_item(PICKER_FIRST_PROFILE_ITEM + picker.selected_position());
                        let height = row.map_or(PICKER_MIN_ROW_HEIGHT, |r| f32::from(r.size.height).max(PICKER_MIN_ROW_HEIGHT));
                        (f32::from(self.picker_scroll.bounds().size.height) / height) as usize
                    } else { 1 };
                    picker.navigate(movement, page_rows);
                    if picker.selected_row() != previous {
                        self.picker_generation = self.picker_generation.wrapping_add(1);
                    }
                    if picker.count() > 0 {
                        self.picker_scroll.scroll_to_item(PICKER_FIRST_PROFILE_ITEM + picker.selected_position());
                        if reanchor {
                            self.picker_rearm_scroll_generation = Some(self.picker_generation);
                        }
                    }
                    cx.notify();
                }
                ("enter", _) if !ev.is_held && picker.selected_row().is_some_and(|row| picker.profile(row).is_some()) => {
                    let selected = picker.selected_row().expect("selected row checked");
                    self.overlay_transition_keys.insert(key);
                    self.open_picker_row(selected, self.picker_generation, window, cx);
                }
                ("escape", _) if !ev.is_held => {
                    self.overlay_transition_keys.insert(key);
                    self.toggle_profile_picker(window, cx);
                }
                _ => {}
            }
            return;
        }
        #[cfg(feature = "settings-ui")]
        if !m.control && !m.platform && !m.alt
            && let Some(view) = self.settings.as_ref().filter(|v| v.read(cx).choosing_font()).cloned()
            && view.update(cx, |settings, cx| settings.on_font_picker_key(&key, m.shift, ev.is_held, window, cx))
        {
            self.matcher.reset();
            if !ev.is_held && matches!(key.as_str(), "enter" | "space" | "escape" | "tab") {
                self.overlay_transition_keys.insert(key);
            }
            cx.stop_propagation();
            return;
        }
        #[cfg(feature = "settings-ui")]
        if let Some(view) = self.settings.as_ref().filter(|view| view.read(cx).recording_hotkey()).cloned() {
            // The keybinding recorder captures every chord, shortcuts included.
            self.matcher.reset();
            if !ev.is_held && key == "escape" {
                self.overlay_transition_keys.insert(key);
            }
            view.update(cx, |editor, cx| editor.on_record_key(ev, cx));
            return;
        }
        #[cfg(feature = "settings-ui")]
        if let Some(view) = self.settings.as_ref().filter(|view| view.read(cx).search_has_focus(window)).cloned() {
            // Typing in the keybinding search box: text keys stay here, but
            // shortcuts and Tab/Enter fall through to the normal handling.
            let taken = view.update(cx, |editor, cx| editor.on_search_key(ev, window, cx));
            if taken {
                self.matcher.reset();
                if !ev.is_held && key == "escape" {
                    self.overlay_transition_keys.insert(key);
                }
                return;
            }
        }
        #[cfg(feature = "settings-ui")]
        if let Some(view) = self.settings.as_ref().filter(|view| view.read(cx).editing_local_profile()).cloned() {
            // An editor owns its keystrokes; terminal shortcuts and the
            // workspace Escape handler must not consume draft input.
            self.matcher.reset();
            let draft_key = (matches!(key.as_str(), "escape" | "tab") && !m.control && !m.platform)
                || (key == "enter" && (m.control || m.platform) && !m.shift);
            if !ev.is_held && draft_key && !m.alt {
                self.overlay_transition_keys.insert(key);
            }
            view.update(cx, |editor, cx| editor.on_local_key(ev, window, cx));
            return;
        }
        #[cfg(feature = "settings-ui")]
        let settings_open = self.settings.is_some();
        #[cfg(not(feature = "settings-ui"))]
        let settings_open = false;
        if settings_open && key == "escape" && !m.control && !m.alt && !m.platform && !m.shift {
            cx.stop_propagation();
            if !ev.is_held {
                // Closing Settings makes the PTY focused. Don't send it
                // Escape repeats from this same physical press.
                self.overlay_transition_keys.insert(key);
                #[cfg(feature = "settings-ui")]
                if let Some(view) = self.settings.as_ref()
                    && view.update(cx, |editor, cx| editor.dismiss_theme_pack(window, cx))
                {
                    self.matcher.reset();
                    return;
                }
                self.dispatch(Action::Settings, window, cx);
            }
            return;
        }
        let Some(stroke) = stroke else { return };
        let allowed_in_settings = |action| matches!(action,
            Action::Settings | Action::ProfileSelector | Action::CommandPalette | Action::NewWindow);
        #[cfg(feature = "settings-ui")]
        let scroll_view = if !m.modified() {
            self.settings.as_ref().filter(|view|
                view.read(cx).scrolls_with_key(&key, window.viewport_size().width)).cloned()
        } else {
            None
        };
        #[cfg(feature = "settings-ui")]
        if ev.is_held && scroll_view.is_some() {
            cx.stop_propagation();
            self.overlay_transition_keys.insert(key);
            return;
        }
        let matched = self.matcher.push(stroke);
        // A user-bound overlay action or a pending custom chord has priority.
        #[cfg(feature = "settings-ui")]
        if (m.control || m.platform) && !m.alt && !m.shift && key == "f"
            && !matches!(&matched, MatchResult::Pending)
            && !matches!(&matched, MatchResult::Action(id) if Action::from_id(id).is_some_and(allowed_in_settings))
            && let Some(view) = self.settings.as_ref().filter(|v| v.read(cx).can_find_section()).cloned()
        {
            if !ev.is_held { view.update(cx, |s, cx| s.open_finder(window, cx)); }
            self.overlay_transition_keys.insert(key);
            cx.stop_propagation();
            return;
        }
        #[cfg(feature = "settings-ui")]
        if let Some(view) = self.settings.as_ref().cloned()
            && !m.control && !m.alt && !m.platform
            && matches!(key.as_str(), "tab" | "enter" | "space")
            && !matches!(&matched, MatchResult::Pending)
            && !matches!(&matched, MatchResult::Action(id)
                if Action::from_id(id).is_some_and(allowed_in_settings))
            && view.update(cx, |editor, cx| editor.on_control_key(&key, m.shift, ev.is_held, window, cx))
        {
            // Consume the physical release as well; focus may have moved to
            // a different control by the time the key comes up.
            self.overlay_transition_keys.insert(key);
            cx.stop_propagation();
            return;
        }
        #[cfg(feature = "settings-ui")]
        if let Some(view) = scroll_view
            && !matches!(&matched, MatchResult::Action(id)
                if Action::from_id(id).is_some_and(allowed_in_settings))
        {
            cx.stop_propagation();
            // Keep an intercepted bare prefix pending without moving the page.
            if !matches!(matched, MatchResult::Pending) {
                view.update(cx, |editor, cx| editor.scroll_list(&key, cx));
            }
            self.overlay_transition_keys.insert(key);
            return;
        }
        match matched {
            MatchResult::Action(id) => match Action::from_id(&id) {
                Some(action) => {
                    cx.stop_propagation();
                    let moves_focus = matches!(action, Action::NewWindow | Action::DuplicateTab | Action::Settings | Action::ProfileSelector | Action::Search
                        | Action::Workbench | Action::CommandPalette | Action::RenameTab | Action::ToggleLastTab);
                    // Settings holds focus while the PTY is hidden. Do not
                    // activate terminal shortcuts in a pane the user cannot see.
                    if (!settings_open || allowed_in_settings(action))
                        && (!moves_focus || !ev.is_held)
                    {
                        if moves_focus {
                            self.overlay_transition_keys.insert(key.clone());
                        }
                        self.dispatch(action, window, cx);
                        if action == Action::Paste && self.paste_confirmation.is_some() {
                            // A remapped Paste shortcut must not confirm itself
                            // on repeat (for example if it is Ctrl+Enter).
                            self.overlay_transition_keys.insert(key);
                        }
                    }
                }
                // Unavailable action IDs are excluded when constructing the matcher.
                None => {}
            },
            MatchResult::Pending => cx.stop_propagation(),
            MatchResult::NoMatch => {}
        }
    }

    fn on_key_release(&mut self, ev: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = normalize_key(&ev.keystroke.key);
        if !ev.keystroke.modifiers.control && !ev.keystroke.modifiers.platform && key != "enter" {
            self.deck_enter_guard = false;
        }
        if self.overlay_transition_keys.remove(&key) {
            cx.stop_propagation();
        }
    }

    fn effective_tab_location(&self) -> TabsLocation {
        let location = self.config.appearance.tabs_location;
        if is_side_location(location) {
            #[cfg(feature = "settings-ui")]
            if self.settings.is_some() {
                return TabsLocation::Top;
            }
            if self.tabs.is_empty() {
                return TabsLocation::Top;
            }
        }
        location
    }

    fn render_tab_strip(&mut self, location: TabsLocation, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let side = is_side_location(location);
        let rail_width = (window.viewport_size().width * 0.24).min(px(168.));
        let compact = side && rail_width < px(128.);
        let active = self.tabs.active_index();
        let layout = (active, self.tabs.len(), window.viewport_size().width);
        if side {
            self.tab_strip_layout = None;
        } else if self.tab_strip_layout != Some(layout) {
            let width_changed = self.tab_strip_layout.is_some_and(|(_, _, width)| width != layout.2);
            self.tab_strip_layout = Some(layout);
            if let Some(index) = active {
                self.tab_strip_scroll.scroll_to_item(index);
            }
            if width_changed {
                // GPUI's scroll target is resolved against the previous prepaint's
                // bounds. Repeat once after layout to use the resized viewport.
                cx.on_next_frame(window, |this, _, cx| {
                    if is_side_location(this.effective_tab_location()) { return; }
                    if let Some(index) = this.tabs.active_index() {
                        this.tab_strip_scroll.scroll_to_item(index);
                        cx.notify();
                    }
                });
                window.request_animation_frame();
            }
        }
        let mut strip = if side {
            let rail = div().flex().flex_col().min_h_0().w(rail_width).flex_shrink_0()
                .bg(rgb(vector::BAR()))
                .when(location == TabsLocation::Left, |rail| rail.border_r_1())
                .when(location == TabsLocation::Right, |rail| rail.border_l_1())
                .border_color(rgb(vector::LINE()));
            self.watch_side_tab_reveal(rail, location, cx)
                .id(if location == TabsLocation::Left { "tab-strip-left" } else { "tab-strip-right" })
                .overflow_y_scroll()
                .track_scroll(&self.side_tab_scroll)
        } else {
            div().id("tab-strip").flex().flex_row().flex_1().min_w_0().h_full()
                .overflow_x_scroll().track_scroll(&self.tab_strip_scroll)
        };
        let now = Instant::now();
        let pinned_count = self.tabs.pinned_count();
        let mut cells: Vec<AnyElement> = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            // A tab to the left can exit between mouse-down and mouse-up.
            // Keep GPUI's click state and callback bound to the session, not its slot.
            let tab_id = tab.id;
            let is_active = Some(i) == active;
            let pinned = self.tabs.is_pinned(i);
            let renaming = self.ix.rename.as_ref().is_some_and(|r| r.tab_id == tab_id);
            let title = tab.name.clone().or_else(|| {
                let title = &self.terminals.get(&tab.focused)?.read(cx).title;
                (!title.trim().is_empty()).then(|| title.clone())
            }).unwrap_or_else(|| self.tr("Untitled terminal").to_owned());
            let tab_indicators::TabIndicators { count: panes, activity, bell } =
                tab_indicators::tab_indicators(&tab.panes, is_active, &self.ix.activity, &self.ix.bells);
            let broadcasting = self.ix.broadcast.contains(&tab_id) && panes > 1;
            let tab_indicators::StripLabel { ordinal, compact_pin } = tab_indicators::strip_label(
                i, self.config.appearance.hide_tab_index, pinned, side, renaming,
            );
            let title_el = if renaming {
                self.render_rename_field(cx)
            } else if compact_pin {
                div().into_any_element()
            } else {
                div()
                    .flex_1()
                    .when(side, |title| title.min_w_0())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(rgb(if is_active { vector::TEXT() } else { vector::DIM() }))
                    .child(title.clone())
                    .into_any_element()
            };
            let row = div()
                .flex_1()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(if compact || compact_pin { 5. } else { 8. }))
                .px(px(if compact || compact_pin { 6. } else { 9. }))
                .when(compact_pin, |row| row.justify_center())
                .when(side, |row| row.min_w_0())
                .when_some(ordinal, |row, label| row.child(
                    crate::design::components::text_style(div(), crate::design::tokens::typ::MICRO)
                        .flex_shrink_0()
                        .px(px(4.))
                        .bg(rgb(if is_active { vector::TAG_ACTIVE() } else { vector::TAG_IDLE() }))
                        .text_color(rgb(if is_active { vector::ACCENT() } else { vector::DIM() }))
                        .child(label),
                ))
                .when(pinned, |d| d.child(div().flex_shrink_0().text_size(px(9.))
                    .text_color(rgb(if is_active { vector::ACCENT() } else { vector::DIM() })).child("▲")))
                .child(title_el)
                .when(broadcasting, |d| d.child(div().flex_shrink_0().text_size(px(9.))
                    .text_color(rgb(workspace_interaction::ix::WARNING())).child("BC")))
                .when(bell, |d| d.child(div().flex_shrink_0().text_size(px(10.))
                    .text_color(rgb(workspace_interaction::ix::WARNING())).child("◆")))
                .when(activity && !bell, |d| d.child(div().flex_shrink_0().w(px(6.)).h(px(6.)).rounded_full()
                    .bg(rgb(vector::ACCENT()))))
                .when(panes > 1 && !compact && !compact_pin, |d| {
                    d.child(crate::design::components::text_style(div(), crate::design::tokens::typ::MICRO)
                        .flex_shrink_0().text_color(rgb(vector::DIM())).child(format!("×{panes}")))
                })
                .when(!pinned && !self.config.appearance.hide_close_button, |d| d.child(
                    div()
                        .id(("close", tab_id))
                        .when(side, |close| close.flex_shrink_0())
                        .px(px(4.))
                        .rounded(px(3.))
                        .text_color(rgb(vector::DIM()))
                        .hover(|s| s.bg(rgb(vector::TAG_ACTIVE())).text_color(rgb(vector::TEXT())))
                        .active(|s| s.bg(rgb(workspace_interaction::ix::PRESSED())))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            if let Some(index) = this.tabs.position(|tab| tab.id == tab_id) {
                                this.close_tab(index, window, cx);
                            }
                        }))
                        .child("×"),
                ));
            let target_w = if compact_pin { 52. } else if is_active { 184. } else { 152. };
            let width = self.tab_width(tab_id, target_w, now, window);
            let offset = if side { 0. } else { self.tab_offset(tab_id, now, window) };
            let tab_el = div()
                    .id(("tab", tab_id))
                    .relative()
                    .flex()
                    .when(side, |tab| tab.flex_row().w_full().h(px(36.)).border_b_1())
                    .when(!side, |tab| tab.flex_col().h_full().w(px(width)).left(px(offset)).border_r_1())
                    .flex_shrink_0()
                    .overflow_hidden()
                    .border_color(rgb(vector::LINE()))
                    .when(is_active, |d| d.bg(rgb(vector::ACTIVE())))
                    .when(!is_active, |d| d.hover(|s| s.bg(rgb(vector::HOVER()))))
                    .active(|s| s.bg(rgb(workspace_interaction::ix::PRESSED())))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        let Some(index) = this.tabs.position(|tab| tab.id == tab_id) else { return; };
                        #[cfg(feature = "settings-ui")]
                        {
                            this.dismiss_settings();
                        }
                        this.dismiss_profile_picker();
                        this.finish_paste(false, window, cx);
                        if this.ix.rename.as_ref().is_some_and(|r| r.tab_id != tab_id) {
                            this.finish_rename(true, window, cx);
                        }
                        this.home = false;
                        this.close_gallery(window, cx);
                        this.tabs.select(index);
                        if ev.click_count() == 2 && !this.ix.rename.as_ref().is_some_and(|r| r.tab_id == tab_id) {
                            this.observe_named_review_source();
                            this.begin_rename(tab_id, window, cx);
                            return;
                        }
                        this.focus_active(window, cx);
                    }));
            // The last pinned tab carries a heavier edge that separates the pinned group.
            let group_edge = pinned_count > 0 && i + 1 == pinned_count && i + 1 < self.tabs.len();
            let tab_el = tab_el.when(group_edge && !side, |d| d.border_r_2().border_color(rgb(workspace_interaction::ix::LINE_STRONG())))
                .when(group_edge && side, |d| d.border_b_2().border_color(rgb(workspace_interaction::ix::LINE_STRONG())));
            let tab_el = self.render_tab_drag_source(tab_el, i, tab_id, &title, side, cx);
            // Compact pinned tabs hide their title: a design-system tooltip
            // names them, with the jump shortcut and live state.
            let tab_el = if compact_pin {
                let shortcut = (i < 9).then(|| self.shortcut_label(&format!("tab-{}", i + 1))).flatten();
                let mut detail = format!("{} · {panes} {}", self.tr("Pinned"), self.tr(if panes == 1 { "pane" } else { "panes" }));
                if bell {
                    detail.push_str(&format!(" · {}", self.tr("bell")));
                } else if activity {
                    detail.push_str(&format!(" · {}", self.tr("new output")));
                }
                tab_el.tooltip(crate::design::components::tooltip_detail(title.clone(), shortcut.as_deref(), detail))
            } else {
                tab_el
            };
            let accent = div().flex_shrink_0()
                .when(side, |d| d.w(px(2.)).h_full())
                .when(!side, |d| d.h(px(2.)).mx(px(7.)).mr(px(if compact_pin { 7. } else { 17. })))
                .when(is_active, |d| d.bg(rgb(vector::ACCENT())))
                .when(!is_active && bell, |d| d.bg(rgb(workspace_interaction::ix::WARNING())));
            // Active top/bottom tabs get the system's chamfered corner on the outer edge.
            let cut = (is_active && !side).then(|| crate::design::components::chamfer(
                crate::design::tokens::Cuts { top_left: 0., top_right: if location == TabsLocation::Bottom { 0. } else { 8. },
                    bottom_right: if location == TabsLocation::Bottom { 8. } else { 0. }, bottom_left: 0. },
                Some(vector::BAR()), None, None));
            cells.push(if location == TabsLocation::Left {
                tab_el.child(row).child(accent).children(cut).into_any_element()
            } else {
                tab_el.child(accent).child(row).children(cut).into_any_element()
            });
        }
        for cell in cells {
            strip = strip.child(cell);
        }
        strip
    }

    fn render_tab_bar(&self, bottom: bool, strip: AnyElement, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(feature = "settings-ui")]
        let settings_open = self.settings.is_some();
        #[cfg(not(feature = "settings-ui"))]
        let settings_open = false;
        div()
            .id("tab-bar")
            .flex()
            .flex_row()
            .h(px(36.))
            .w_full()
            .flex_shrink_0()
            .bg(rgb(vector::BAR()))
            .when(bottom, |bar| bar.border_t_1())
            .when(!bottom, |bar| bar.border_b_1())
            .border_color(rgb(vector::LINE()))
            .child(
                // Home: the Purrminal mark doubles as the way back to the welcome console.
                div().id("home-button").w(px(36.)).h_full().flex_shrink_0().flex().items_center()
                    .justify_center().border_r_1().border_color(rgb(vector::LINE()))
                    .cursor_pointer()
                    .when(self.home, |d| d.bg(rgb(vector::TAG_ACTIVE())))
                    .hover(|s| s.bg(rgb(vector::HOVER())))
                    .tooltip(crate::design::components::tooltip(self.tr("Home"), Some(if cfg!(target_os = "macos") { "Cmd+Shift+H" } else { "Ctrl+Shift+H" })))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_gallery(window, cx);
                        this.toggle_home(window, cx);
                    }))
                    .child(crate::design::mark::glyph(18.)),
            )
            .child(strip)
            .child(self.render_workbench_button(cx))
        .child(
            toolbar_slot("new-tab", 36.)
                .text_size(px(16.))
                .text_color(rgb(if self.picker_preview.is_some() { vector::LINE() } else { vector::DIM() }))
                .when(self.picker_preview.is_none(), |d| d.cursor_pointer()
                    .hover(|s| s.bg(rgb(vector::HOVER())).text_color(rgb(vector::TEXT()))))
                .on_click(cx.listener(|this, _, window, cx| this.dispatch(Action::NewTab, window, cx)))
                .child("+"),
        )
        .child(
            toolbar_slot("profiles-button", 112.)
                .cursor_pointer()
                .text_color(rgb(vector::TEXT()))
                .when(self.profile_picker.is_some(), |d| d.bg(rgb(vector::ACTIVE())))
                .hover(|s| s.bg(rgb(vector::HOVER())))
                .on_click(cx.listener(|this, _, window, cx| this.dispatch(Action::ProfileSelector, window, cx)))
                .child(if self.profile_picker.is_some() { self.tr("Close profiles") } else { self.tr("Open profile") }),
        )
        .child(
            toolbar_slot("connections-button", 36.)
                .cursor_pointer()
                .text_size(px(13.))
                .text_color(rgb(vector::DIM()))
                .hover(|s| s.bg(rgb(vector::HOVER())).text_color(rgb(vector::TEXT())))
                .on_click(cx.listener(|this, _, window, cx| this.dispatch(Action::Connections, window, cx)))
                .child("⇄"),
        )
        .child(
            toolbar_slot("settings-button", 36.)
                .when(settings_open, |d| d.bg(rgb(vector::ACTIVE())))
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(rgb(vector::DIM()))
                .hover(|s| s.bg(rgb(vector::HOVER())).text_color(rgb(vector::TEXT())))
                .on_click(cx.listener(|this, _, window, cx| this.dispatch(Action::Settings, window, cx)))
                .child("⚙"),
        )
    }

    fn render_workbench_status(&self, width: Pixels, window: &Window, cx: &App) -> impl IntoElement + use<> {
        let (location, layout, bell, warning) = if let Some(tab) = self.tabs.active() {
            let bell_pane = self.bell_cue.and_then(|(pane, until)| {
                (Instant::now() < until && self.is_terminal_pointer_target(pane))
                    .then_some(pane)
            });
            let pos = tab_indicators::pane_positions(&tab.panes, tab.focused, bell_pane);
            let bell = pos.bell.map(|i| format!("{} · {} {:02}", self.tr("BELL"), self.tr("PANE"), i + 1));
            let focused = pos.focused.map_or(0, |i| i + 1);
            let active = self.tabs.active_index().map_or(0, |i| i + 1);
            let warning = self.is_terminal_pointer_target(tab.focused)
                .then(|| self.terminals.get(&tab.focused)?.read(cx).compact_input_notice())
                .flatten()
                .map(|message| format!("{} {focused:02} · {message}", self.tr("PANE")));
            (
                format!("{} {active:02} / {:02}", self.tr("TAB"), self.tabs.len()),
                if tab.maximized {
                    format!("{} {focused:02} / {:02} · {}", self.tr("PANE"), pos.count, self.tr("MAXIMIZED"))
                } else {
                    format!("{} {focused:02} / {:02}", self.tr("PANE"), pos.count)
                },
                bell,
                warning,
            )
        } else {
            (self.tr("NO OPEN TABS").to_string(), String::new(), None, None)
        };
        let text_size = px(11.);
        let gap = px(10.);
        let inset = px(10.);
        let compact_chrome = warning.as_deref().is_some_and(|label| {
            if width < px(540.) {
                return true;
            }
            // Match the full row's fixed widths: six gaps, two insets,
            // accent, divider, and both sides of the warning chip padding.
            let fixed = gap * 6. + inset * 2. + px(6. + 6. + 14. + 12.);
            let full = ["VECTOR", &location, label, &layout].into_iter().fold(fixed, |width, text| {
                let run = TextRun {
                    len: text.len(), font: font(UI_FONT), color: rgb(vector::DIM()).into(),
                    background_color: None, underline: None, strikethrough: None,
                };
                width + window.text_system().shape_line(text.to_owned().into(), text_size, &[run], None).width.ceil()
            });
            width < full
        });
        let bell = bell.filter(|_| warning.is_none());
        let link_stats = self.tabs.active().and_then(|tab| self.remote.read(cx).link_stats(tab.focused));
        let c = crate::design::tk().c;
        let ui_theme = crate::design::theme();
        let micro = |d: Div| crate::design::components::text_style(d, crate::design::tokens::typ::MICRO);
        let chip = |id: &'static str, label: String| {
            let tone = crate::design::components::Tone::Warning;
            div().id(id).flex_shrink_0().px(px(6.)).h(px(16.)).flex().items_center().gap(px(5.))
                .bg(rgb(tone.wash(c.chrome))).text_color(rgb(c.warning))
                .child(div().w(px(4.)).h(px(4.)).flex_shrink_0().bg(rgb(c.warning)))
                .child(div().min_w_0().truncate().child(label))
        };
        div()
            .id("vector-status-strip")
            .h(px(24.)).w_full().flex_shrink_0().flex().items_center()
            .pr(inset).gap(gap).overflow_hidden().whitespace_nowrap()
            .bg(rgb(vector::BAR())).border_t_1().border_color(rgb(vector::LINE()))
            .text_size(text_size).text_color(rgb(vector::DIM()))
            .when(compact_chrome, |row| row.pl(inset))
            .when(!compact_chrome, |row| row
                // Mode plate: flush left, accent wash, chamfered trailing edge.
                .child(micro(div()).relative().h_full().flex().items_center().gap(px(6.)).pl(inset).pr(px(14.))
                    .flex_shrink_0().bg(rgb(vector::TAG_ACTIVE())).text_color(rgb(vector::ACCENT()))
                    .child(div().w(px(6.)).h(px(6.)).bg(rgb(vector::ACCENT())))
                    .child("VECTOR")
                    .child(crate::design::components::chamfer(
                        crate::design::tokens::Cuts { top_left: 0., top_right: 10., bottom_right: 0., bottom_left: 0. },
                        Some(c.chrome), None, None)))
                .child(micro(div()).flex_shrink_0().child(location)))
            .when_some(warning, |row, label| row.child(chip("vector-input-notice", label).min_w_0()))
            .when_some(bell, |row, label| row.child(chip("vector-bell-cue", label)))
            .child(div().flex_1().min_w_0())
            .when_some(link_stats.filter(|_| !compact_chrome), |row, stats| row
                .children(crate::remote::status::segments(&stats, width, self.locale()))
                .child(crate::design::components::slash(c.line_strong, 12.)))
            .when(!compact_chrome, |row| row.child(micro(div()).flex_shrink_0().child(layout)))
            .when(!compact_chrome && width >= px(720.), |row| row
                .child(crate::design::components::slash(c.line_strong, 12.))
                .child(micro(div()).id("ui-theme-chip").flex_shrink_0().flex().items_center().gap(px(5.))
                    .cursor_pointer().px(px(4.)).hover(|s| s.bg(rgb(vector::HOVER())))
                    .child(div().w(px(6.)).h(px(10.)).bg(rgb(c.accent)))
                    .child(format!("{} {}", ui_theme.code(), ui_theme.name().to_uppercase()))
                    .tooltip(crate::design::components::tooltip(self.tr("Next interface theme"), None))
                    .on_click(|_, _, cx| {
                        crate::design::set_theme(crate::design::theme().next());
                        cx.refresh_windows();
                    })))
    }

    fn render_find(&self, find: &FindBar, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let focus = self.find_focus.clone();
        let ime_focus = focus.clone();
        let entity = cx.entity().downgrade();
        let anchor = canvas(|_, _, _| (), move |mut bounds, _, window, cx| {
            if ime_focus.is_focused(window) && let Some(entity) = entity.upgrade() {
                bounds.size.width = px(1.);
                window.handle_input(&ime_focus, ElementInputHandler::new(bounds, entity), cx);
            }
        }).absolute().top_0().left_0().size_full().into_any_element();
        let hint = if find.entry.text().is_empty() && !find.entry.composition.active() {
            div().relative().text_color(rgb(ui::TEXT_DIM())).child(self.tr("Find in terminal")).child(anchor)
        } else {
            entry_run_at(&find.entry, ui::ACCENT(), crate::design::tk().c.accent_wash, 15., Some(anchor))
        };
        let button = |id, title| div().id(id).px_2().py_1().rounded_sm()
            .bg(rgb(ui::BODY_BG())).cursor_pointer().hover(|d| d.bg(rgb(ui::TAB_ACTIVE_BG()))).child(title);
        let result = self.terminals.get(&find.pane).map(|term| term.read(cx).find_label()).unwrap_or("");
        let count = self.terminals.get(&find.pane).and_then(|term| term.read(cx).find_count());
        div().id("terminal-find").track_focus(&focus).occlude().absolute().right_3().top_3()
            .w(relative(0.92)).max_w(px(565.)).flex().flex_col().gap_2().p_2()
            .bg(rgb(ui::TAB_BAR_BG())).border_1().border_color(rgb(ui::DIVIDER())).rounded_md()
            .child(div().flex().items_center().gap_1()
                .child(div().relative().flex_1().min_w_0().py_1().px_2().rounded_sm()
                    .border_1().border_color(rgb(ui::ACCENT())).bg(rgb(ui::BODY_BG()))
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                        window.focus(&this.find_focus);
                        cx.notify();
                    }))
                    .child(hint))
                .when_some(count, |row, count| row.child(div().id("find-count").flex_shrink_0().px_2().py_1()
                    .text_xs().text_color(rgb(ui::ACCENT())).bg(rgb(workspace_interaction::ix::ACCENT_WASH()))
                    .child(count)))
                .child(button("find-prev", self.tr("Previous")).on_click(cx.listener(|this, _, _, cx| this.run_find(Some(FindDirection::Left), cx))))
                .child(button("find-next", self.tr("Next")).on_click(cx.listener(|this, _, _, cx| this.run_find(Some(FindDirection::Right), cx))))
                .child(button("find-close", self.tr("Close")).on_click(cx.listener(|this, _, window, cx| this.toggle_find(window, cx)))))
            .child(div().flex().justify_between().gap_2().text_xs().text_color(rgb(ui::TEXT_DIM()))
                .child(self.tr(result)).child(self.tr("Enter next · Shift+Enter previous · Esc close")))
    }

    fn render_paste_confirmation(&self, cx: &mut Context<Self>) -> Div {
        let button = |id, label, confirm| {
            div().id(id).cursor_pointer().px_3().py_2().rounded_md()
                .border_1().border_color(rgb(if confirm { ui::ACCENT() } else { ui::DIVIDER() }))
                .bg(rgb(ui::BODY_BG())).hover(|style| style.bg(rgb(ui::TAB_ACTIVE_BG())))
                .child(label)
        };
        div().track_focus(&self.paste_focus).size_full().flex().justify_center().items_start().p_4()
            .child(div().w_full().max_w(px(520.)).flex().flex_col().gap_3().p_4()
                .rounded_lg().border_1().border_color(rgb(ui::DIVIDER())).bg(rgb(ui::TAB_BAR_BG()))
                .child(div().text_xl().child(self.tr("Paste multiple lines?")))
                .child(div().text_sm().text_color(rgb(ui::TEXT_DIM()))
                    .child(self.tr("The clipboard contains line breaks. Pasting may run commands in the active pane.")))
                .child(div().flex().flex_wrap().gap_2()
                    .child(button("paste-cancel", self.tr("Cancel (Esc)"), false).on_click(cx.listener(
                        |this, _, window, cx| this.finish_paste(false, window, cx)
                    )))
                    .child(button("paste-confirm", self.tr("Paste (Ctrl+Enter)"), true).on_click(cx.listener(
                        |this, _, window, cx| this.finish_paste(true, window, cx)
                    )))))
    }

    fn picker_ultra_short(height: Pixels, duplicate_default: bool) -> bool {
        height < px(if duplicate_default { 399. } else { 360. })
    }

    fn render_profile_picker(
        &self, picker: &ProfilePicker, wide: bool, available: Size<Pixels>, duplicate_default: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        // The duplicate-default banner is a sibling above this overlay. Keep
        // the tighter spacing for longer so that warning does not consume the
        // selected row at either compact-layout boundary.
        let banner_reserve = if duplicate_default { 48. } else { 0. };
        let height = available.height;
        let short = height < px(480. + banner_reserve);
        let tight = height < px(400. + banner_reserve);
        let ultra = Self::picker_ultra_short(height, duplicate_default);
        // The side rail is already excluded; the two horizontal 16px
        // paddings and card borders leave 250px at this cutoff.
        let compact_header = ultra && available.width < px(316.);
        // The warning can wrap just when the footer has the least width.
        // Keep it and still give the selected row a full-height scroll slot.
        let compact_footer = compact_header && duplicate_default && height < px(280.);
        let has_target = self.picker_target().is_some();
        let use_split = self.picker_destination == PickerDestination::SplitRight;
        let stale_config = self.picker_config_generation != self.config_generation;
        let split_target_closed = use_split && !has_target;
        let launch_failed = !split_target_closed && self.picker_launch_failed;
        let (caption, short_caption, caution) = if split_target_closed {
            ("Split target closed. Choose New tab.", "Split closed", true)
        } else if launch_failed {
            ("Could not start the selected profile.", "Open failed", true)
        } else {
            ("Selecting a profile does not connect.", "No auto-connect", false)
        };
        let open_intent = self.picker_open_intent();
        let can_preview = open_intent.is_some();
        let generation = self.picker_generation;
        let destination_button = |id, label, selected, enabled| {
            div()
                .id(id)
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(rgb(if selected { ui::ACCENT() } else { ui::DIVIDER() }))
                .bg(rgb(if selected { crate::design::tk().c.accent_wash } else { ui::BODY_BG() }))
                .text_color(rgb(if enabled { ui::TEXT() } else { ui::TEXT_DIM() }))
                .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(rgb(ui::TAB_ACTIVE_BG()))))
                .child(label)
        };
        let destinations = div().flex().flex_wrap().items_center().gap_2().text_sm()
            .child(div().text_color(rgb(ui::TEXT_DIM())).child(self.tr("Open in")))
            .child(destination_button("picker-new-tab", self.tr("New tab"), !use_split, true).on_click(cx.listener(
                |this, _, _, cx| this.set_picker_destination(PickerDestination::NewTab, cx)
            )))
            .child(destination_button("picker-split-right", self.tr("Split right"), use_split, has_target).on_click(cx.listener(
                |this, _, _, cx| this.set_picker_destination(PickerDestination::SplitRight, cx)
            )));
        let group_control = |id, label, enabled| div()
            .id(id)
            .flex_shrink_0()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(ui::BODY_BG()))
            .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(rgb(ui::TAB_ACTIVE_BG()))))
            .when(!enabled, |d| d.text_color(rgb(ui::TEXT_DIM())))
            .child(label);
        let filter_detail = if let Some(id) = picker.filter_id() {
            format!("{} · {id}", picker.filter_label())
        } else {
            self.tr(picker.filter_label()).to_owned()
        };
        let count = picker.count();
        let search_focus = self.picker_focus.clone();
        let search_entity = cx.entity().downgrade();
        let query = picker.query();
        let marked = picker.composition.text();
        let search = div().flex().items_center().gap_2().px_3().py_2().rounded_md()
            .when(tight, |d| d.py_1())
            .border_1().border_color(rgb(ui::ACCENT())).bg(rgb(ui::BODY_BG()))
            .when(compact_header, |d| d.gap_1().px_2())
            .when(!compact_header, |d| d.child(
                div().flex_shrink_0().text_sm().text_color(rgb(ui::TEXT_DIM())).child(self.tr("Search"))
            ))
            .child(div().flex_1().min_w_0().flex().items_center().overflow_hidden()
                .child(div().id("profile-search-hint").min_w_0().truncate()
                    .when(query.is_empty() && marked.is_empty(), |d| d.tooltip(crate::design::components::tooltip_detail(
                        self.tr("Search"), None,
                        self.tr("Filter by type: type:local, type:ssh, type:serial or type:telnet. Add a name, group or ID to narrow results."),
                    )))
                    .text_color(rgb(if query.is_empty() && marked.is_empty() {
                        ui::TEXT_DIM()
                    } else { ui::TEXT() }))
                    .child(if query.is_empty() && marked.is_empty() {
                        self.tr(if compact_header { "Search" } else { "Name, group, or ID" }).to_owned()
                    } else { query.to_owned() }))
                .when(!marked.is_empty(), |d| d.child(div().min_w_0().truncate()
                    // A long committed query must not push live composition
                    // out of view. Bound its share so both remain visible.
                    .when(compact_header && !query.is_empty(), |d| d.flex_shrink_0().max_w(relative(0.55)))
                    .text_color(rgb(ui::ACCENT())).child(marked.to_owned())))
                .child(canvas(|_, _, _| (), move |bounds, _, window, cx| {
                    if search_focus.is_focused(window) && let Some(entity) = search_entity.upgrade() {
                        window.handle_input(&search_focus, ElementInputHandler::new(bounds, entity), cx);
                    }
                }).w(px(1.)).h(px(18.)).flex_shrink_0()))
            .when(!query.is_empty(), |d| d.child(
                group_control("profile-search-clear", if compact_header { "×" } else { self.tr("Clear") }, picker.can_clear_query())
                    .when(compact_header, |d| d.px_1().w(px(22.)).flex().justify_center()
                        .tooltip(crate::design::components::tooltip(self.tr("Clear"), None)))
                    .when(picker.can_clear_query(), |control| control.on_click(cx.listener(|this, _, _, cx| {
                        if this.picker_preview.is_none()
                            && this.profile_picker.as_mut().is_some_and(|p| p.delete_query(true)) {
                            this.picker_back_escape_guard = false;
                            this.picker_back_enter_guard = false;
                            this.picker_query_changed(cx);
                        }
                    })))
            ));
        let groups = div()
            .flex().items_center().gap_2().text_sm()
            .child(div().flex_shrink_0().text_color(rgb(ui::TEXT_DIM())).child(self.tr("Group")))
            .child(group_control("profile-group-prev", "‹", true).on_click(cx.listener(
                |this, _, _, cx| this.change_picker_filter(Some(false), cx)
            )))
            .child(div().min_w_0().flex_1().truncate().child(filter_detail))
            .child(group_control("profile-group-next", "›", true).on_click(cx.listener(
                |this, _, _, cx| this.change_picker_filter(Some(true), cx)
            )))
            .child(div().flex_shrink_0().text_color(rgb(ui::TEXT_DIM())).child(
                self.locale().profile_count(count)
            ))
            .when(picker.is_filtered(), |d| d.child(
                group_control("profile-group-clear", self.tr("Show all"), true).on_click(cx.listener(
                    |this, _, _, cx| this.change_picker_filter(None, cx)
                ))
            ));

        let stale_warning = stale_config.then(|| div().text_sm().text_color(rgb(crate::design::tk().c.warning))
            .child(self.tr("Profiles changed. Close and reopen the list.")));
        let empty = (count == 0).then(|| div().px_2().py_3()
            .text_sm().text_color(rgb(ui::TEXT_DIM())).child(self.tr("No matching profiles")));
        let groups = picker.can_filter().then_some(groups);
        let preview = div().id("profile-preview-plan").px_3().py_1().rounded_md()
            .bg(rgb(vector::ACTIVE()))
            .text_color(rgb(if can_preview { vector::ACCENT() } else { vector::DIM() }))
            .when(can_preview, |d| d.cursor_pointer().hover(|s| s.bg(rgb(vector::TAG_ACTIVE()))))
            .when(compact_header && can_preview, |d| d.tooltip(crate::design::components::tooltip(
                self.tr("Preview plan"), Some("F2")
            )))
            // Keep the compact input width and IME anchor stable even when
            // preview is unavailable; only the shortcut's paint is omitted.
            .when(compact_header && !can_preview, |d| d.invisible())
            .child(if compact_header { "F2" } else { self.tr("Preview plan") })
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.preview_picker_row(generation, window, cx);
            }));
        let (header, prefix, destinations, stale_warning, groups, search, empty) = if ultra {
            // Search (including the IME anchor) and both explicit actions
            // stay reachable even when the list scrolls past its controls.
            let options = group_control("picker-reveal-options", self.tr("Options"), true)
                .text_xs()
                .when(compact_header, |d| d.px_1().tooltip(crate::design::components::tooltip_detail(
                    self.tr("Options"), None, format!("{} · {}", self.tr("Open in"), self.tr("Group"))
                )))
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.picker_preview.is_none() && this.profile_picker.is_some() {
                        this.picker_scroll.scroll_to_top_of_item(0);
                        cx.notify();
                    }
                }));
            let header = div().flex().flex_shrink_0().items_center().gap_1()
                .child(search.flex_1().min_w_0())
                .child(options)
                .child(preview.flex_shrink_0().px_2().text_xs());
            let prefix = div().flex().flex_col().gap_1().pb_1().flex_shrink_0()
                .when_some(empty, |d, empty| d.child(empty.py_1()))
                .when_some(stale_warning, |d, warning| d.child(warning))
                .child(destinations)
                .when_some(groups, |d, groups| d.child(groups));
            (header, prefix, None, None, None, None, None)
        } else {
            let header = div().flex().flex_wrap().items_center().gap_2()
                .child(div().flex_1().min_w_0().text_xl().child(self.tr("Open a profile")))
                .child(preview);
            (header, div().h(px(0.)).flex_shrink_0(), Some(destinations), stale_warning, groups, Some(search), empty)
        };
        let mut rows = div()
            .id("profile-picker-list")
            .flex()
            .flex_col()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.picker_scroll)
            .on_scroll_wheel(cx.listener(|this, _: &ScrollWheelEvent, _, _| {
                this.picker_scroll_input_epoch = this.picker_scroll_input_epoch.wrapping_add(1);
            }))
            .child(prefix);
        for (row, profile) in picker.rows() {
            let selected = Some(row) == picker.selected_row();
            let available = picker.profile(row).is_some();
            let can_select = !stale_config && !picker.composition.active();
            let detail = picker.row_detail(row, &self.config, stale_config);
            let kind = match &profile.kind {
                purrminal_config::ProfileKind::Local(_) => "Local",
                purrminal_config::ProfileKind::Ssh(_) => "SSH",
                purrminal_config::ProfileKind::Serial(_) => "Serial",
                purrminal_config::ProfileKind::Telnet(_) => "Telnet",
            };
            rows = rows.child(
                div()
                    .id(("profile-picker-row", row))
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_h(px(PICKER_MIN_ROW_HEIGHT))
                    .flex_shrink_0()
                    .px_3()
                    .rounded_md()
                    .border_1()
                    .when(can_select, |d| d.cursor_pointer().hover(|s| s.bg(rgb(ui::TAB_ACTIVE_BG()))))
                    .bg(rgb(if selected { crate::design::tk().c.accent_wash } else { ui::BODY_BG() }))
                    .border_color(rgb(if selected { ui::ACCENT() } else { ui::DIVIDER() }))
                    .on_click(cx.listener(move |this, _, _, cx| this.select_picker_row(row, generation, cx)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().text_color(rgb(ui::TEXT())).child(profile.name.clone()))
                            .child(div().truncate().text_xs().text_color(rgb(vector::DIM())).child(detail)),
                    )
                    .child(div().text_xs().text_color(rgb(vector::DIM())).child(self.tr(kind)))
                    .when(!available, |d| {
                        d.child(div().text_xs().text_color(rgb(crate::design::tk().c.warning)).child(self.tr("Duplicate ID")))
                    })
                    .when(available && profile.id == picker.default_id, |d| {
                        d.child(div().text_xs().text_color(rgb(ui::ACCENT())).child(self.tr("Default")))
                    }),
            );
        }

        let body = if ultra {
            rows.flex_1().into_any_element()
        } else {
            // In short windows, reclaim vertical spacing before the list shrinks.
            let listing = div().flex().flex_col().gap_3().min_h_0()
                .when(short, |d| d.gap_1())
                .when_some(groups, |d, groups| d.child(groups))
                .when_some(search, |d, search| d.child(search))
                .when_some(empty, |d, empty| d.child(empty))
                .child(rows.max_h(px(420.)));
            if wide {
                div().flex().flex_row().gap_3().min_h_0().overflow_hidden()
                    .child(listing.w(px(318.)).flex_shrink_0())
                    .child(self.render_inline_picker_plan(picker)).into_any_element()
            } else {
                listing.into_any_element()
            }
        };

        div()
            .track_focus(&self.picker_focus)
            .size_full()
            .flex()
            .justify_center()
            .items_start()
            .p_4()
            .when(short, |d| d.py_2())
            .when(tight, |d| d.py_1())
            .when(compact_footer, |d| d.py(px(2.)))
            .child(
                div()
                    .w_full()
                    .max_w(px(if wide { 860. } else { 570. }))
                    .max_h_full()
                    .when(ultra, |d| d.h_full().overflow_hidden())
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .when(short, |d| d.gap_1().py_2())
                    .when(tight, |d| d.gap(px(2.)).py_1())
                    .when(compact_footer, |d| d.py_0())
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(ui::DIVIDER()))
                    .bg(rgb(ui::TAB_BAR_BG()))
                    .child(header)
                    .when_some(destinations, |d, controls| d.child(controls))
                    .when_some(stale_warning, |d, warning| d.child(warning))
                    .child(body)
                    .child(div().flex().items_center().justify_between().gap_2().flex_shrink_0()
                        .border_t_1().border_color(rgb(ui::DIVIDER())).pt_2()
                        .when(tight, |d| d.pt_1())
                        .child(div().id("picker-footer-status").min_w_0().flex_1().text_xs()
                            .text_color(rgb(if caution { crate::design::tk().c.warning } else { ui::TEXT_DIM() }))
                            .when(compact_footer, |d| d.truncate()
                                .tooltip(crate::design::components::tooltip(self.tr(caption), None)))
                            .child(self.tr(if compact_footer { short_caption } else { caption })))
                        .child(destination_button("picker-explicit-open", self.tr("Open selected"), can_preview, can_preview)
                            .flex_shrink_0()
                            .on_mouse_down_out(cx.listener(|this, ev: &MouseDownEvent, _, _| {
                                if ev.button == MouseButton::Left { this.picker_open_press = None; }
                            }))
                            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| {
                                this.picker_open_press = None;
                            }))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                this.picker_open_press = None;
                                if !ev.first_mouse && ev.click_count == 1 && ev.modifiers == Modifiers::default()
                                    && window.is_window_active() && this.picker_focus.is_focused(window)
                                    && let Some(intent) = open_intent
                                    && this.picker_open_intent() == Some(intent)
                                {
                                    this.picker_open_press = Some((intent, window.viewport_size()));
                                }
                                cx.stop_propagation();
                            }))
                            .on_mouse_up(MouseButton::Left, cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                                if let Some((pressed, viewport)) = this.picker_open_press.take()
                                    && viewport == window.viewport_size()
                                    && ev.click_count == 1 && ev.modifiers == Modifiers::default()
                                    && window.is_window_active() && this.picker_focus.is_focused(window)
                                    && this.picker_open_intent() == Some(pressed)
                                {
                                    this.open_picker_row(pressed.row, pressed.picker_generation, window, cx);
                                }
                                cx.stop_propagation();
                            }))))
                    .when(!ultra, |panel| panel.child({
                        let fresh = !self.picker_back_escape_guard && !self.picker_back_enter_guard;
                        let hints = [
                            fresh.then_some(("Tab Placement", has_target || use_split)),
                            (fresh && picker.can_filter()).then_some(("← / → Group", true)),
                            Some(("↑ / ↓ Select", true)),
                            Some(("F2 Preview", can_preview)),
                            fresh.then_some(("Enter Open", can_preview)),
                            Some((if self.picker_back_escape_guard { "Close profiles to exit" } else { "Esc Cancel" }, true)),
                        ];
                        div().flex().flex_wrap().gap_x_3().gap_y_1().text_xs().text_color(rgb(ui::TEXT_DIM()))
                            .children(hints.into_iter().flatten().map(|(hint, show)| {
                                // Keep the localized label's layout space so eligibility changes
                                // cannot rewrap the footer or clip the selected row.
                                div().flex_shrink_0().whitespace_nowrap()
                                    .when(!show, |d| d.invisible())
                                    .child(self.tr(hint))
                            }))
                    })),
            )
    }

    fn pane_resize_plan(&self, action: Action) -> Option<(u64, f32)> {
        self.tabs.active()?.keyboard_resize(action, self.config.terminal.effective_pane_resize_step(), |id| {
            self.divider_extents.borrow().get(&id).copied()
        })
    }

    fn set_divider_ratio(&mut self, id: u64, ratio: f32, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.active_mut() && !tab.maximized && tab.panes.set_ratio(id, ratio) {
            cx.notify();
        }
    }

    fn render_divider(&self, id: u64, axis: Axis, ratio: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let active = self.divider_drag.is_some_and(|drag| drag.id == id);
        let handle = div().id(("split-divider", id)).occlude().flex_shrink_0()
            .flex().items_center().justify_center()
            .bg(rgb(if active { crate::design::tk().c.accent_wash } else { ui::BODY_BG() }))
            .hover(|d| d.bg(rgb(crate::design::tk().c.accent_wash)))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                let reset = ev.click_count == 2;
                let origin = match axis { Axis::Horizontal => ev.position.x, Axis::Vertical => ev.position.y };
                this.divider_drag = Some(DividerDrag { id, origin, ratio, enabled: !reset });
                if reset { this.set_divider_ratio(id, 0.5, cx); }
                cx.notify();
            }));
        let grip = div().rounded_sm().bg(rgb(if active { ui::ACCENT() } else { ui::DIVIDER() }));
        match axis {
            Axis::Horizontal => handle.w(px(DIVIDER_PX)).h_full().cursor_ew_resize()
                .child(grip.w(px(2.)).h(px(26.))),
            Axis::Vertical => handle.w_full().h(px(DIVIDER_PX)).cursor_ns_resize()
                .child(grip.w(px(26.)).h(px(2.))),
        }
    }

    fn divider_capture(&self, id: u64, axis: Axis, cx: &Context<Self>) -> impl IntoElement + use<> {
        let entity = cx.entity().downgrade();
        let active = self.divider_drag.is_some_and(|drag| drag.id == id);
        let extents = self.divider_extents.clone();
        canvas(|_, _, _| (), move |bounds, _, window, _| {
            let span = match axis { Axis::Horizontal => bounds.size.width, Axis::Vertical => bounds.size.height };
            extents.borrow_mut().insert(id, f32::from(span) - DIVIDER_PX);
            if active {
                window.set_window_cursor_style(match axis {
                    Axis::Horizontal => CursorStyle::ResizeLeftRight,
                    Axis::Vertical => CursorStyle::ResizeUpDown,
                });
            }
            // This fills the split's own rectangle without a hitbox. During
            // a drag it captures moves and release even over another pane.
            let drag_entity = entity.clone();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                if !phase.capture() { return; }
                let Some(view) = drag_entity.upgrade() else { return; };
                let Some(drag) = view.read(cx).divider_drag.filter(|drag| drag.id == id) else { return; };
                if !ev.dragging() {
                    view.update(cx, |view, cx| {
                        view.divider_drag = None;
                        cx.notify();
                    });
                    return;
                }
                cx.stop_propagation();
                let (origin, extent) = match axis {
                    Axis::Horizontal => (ev.position.x, bounds.size.width),
                    Axis::Vertical => (ev.position.y, bounds.size.height),
                };
                if drag.enabled && let Some(next) = divider_ratio(
                    drag.ratio, f32::from(origin - drag.origin), f32::from(extent) - DIVIDER_PX,
                ) {
                    view.update(cx, |view, cx| view.set_divider_ratio(id, next, cx));
                }
            });
            let release_entity = entity.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                if !phase.capture() || ev.button != MouseButton::Left { return; }
                let Some(view) = release_entity.upgrade() else { return; };
                if view.read(cx).divider_drag.is_some_and(|drag| drag.id == id) {
                    cx.stop_propagation();
                    view.update(cx, |view, cx| {
                        view.divider_drag = None;
                        cx.notify();
                    });
                }
            });
        }).absolute().top_0().left_0().size_full()
    }

    fn render_panes(&self, tree: &PaneTree, focused: u64, multi: bool, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match tree {
            PaneTree::Leaf(id) => {
                let Some(view) = self.terminals.get(id) else { return div().into_any_element() };
                let ended = view.read(cx).ended_banner();
                let broadcasting = multi && view.read(cx).broadcast;
                let (border, width) = self.pane_border(*id, *id == focused, broadcasting, Instant::now(), window);
                // Split chrome: every leaf keeps a 4px gutter so the design
                // system's animated focus ring can spring in around the focused
                // pane without being clipped or resizing the terminal.
                let ring = (multi && *id == focused)
                    .then(|| crate::design::components::focus_ring(ElementId::NamedInteger("pane-ring".into(), *id), self.ix.motion));
                let leaf = div()
                    .size_full()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .when(multi && width <= 1.5, |d| d.border_1().border_color(rgb(border)))
                    .when(multi && width > 1.5, |d| d.border_2().border_color(rgb(border)))
                    .when_some(ended, |d, message| d.child(div().flex_shrink_0().px_2().py_1()
                        .text_xs().bg(rgb(crate::design::components::Tone::Warning.wash(crate::design::tk().c.chrome))).text_color(rgb(crate::design::tk().c.warning))
                        .child(self.tr(message))))
                    .child(div().flex_1().min_h_0().w_full().child(view.clone()));
                if !multi {
                    return leaf.into_any_element();
                }
                div().size_full().p(px(4.)).child(div().relative().size_full().child(leaf).children(ring)).into_any_element()
            }
            PaneTree::Split { id, axis, ratio, first, second } => {
                let pane = |grow, child| {
                    let mut div = div().flex_1().flex_basis(px(0.)).min_w_0().min_h_0().child(child);
                    div.style().flex_grow = Some(grow);
                    div
                };
                let a = pane(*ratio, self.render_panes(first, focused, multi, window, cx));
                let b = pane(1. - *ratio, self.render_panes(second, focused, multi, window, cx));
                let divider = self.render_divider(*id, *axis, *ratio, cx);
                let capture = self.divider_capture(*id, *axis, cx);
                div().relative().flex().size_full().overflow_hidden()
                    .when(*axis == Axis::Horizontal, |d| d.flex_row())
                    .when(*axis == Axis::Vertical, |d| d.flex_col())
                    .child(a).child(divider).child(b).child(capture)
                    .into_any_element()
            }
        }
    }
}

// The picker is a short, end-edited search query, not a terminal input
// handler. A marked IME candidate must never filter or open a saved profile.
impl EntityInputHandler for Workspace {
    fn text_for_range(&mut self, range: Range<usize>, adjusted: &mut Option<Range<usize>>,
        window: &mut Window, _cx: &mut Context<Self>) -> Option<String> {
        let display = if let Some(entry) = self.ix_entry(window) {
            entry.presented()
        } else if self.deck_focus.is_focused(window) {
            self.deck.as_ref().filter(|d| !matches!(d.scope, WorkbenchScope::SwapPanes(_)))?.search.presented()
        } else if self.find_focus.is_focused(window) {
            self.find.as_ref()?.entry.presented()
        } else {
            let p = self.profile_picker.as_ref().filter(|_| self.picker_preview.is_none() && self.picker_focus.is_focused(window))?;
            format!("{}{}", p.query(), p.composition.text())
        };
        let range = valid_range(&display, range);
        let start = byte_at_utf16(&display, range.start).0;
        let end = byte_at_utf16(&display, range.end).0;
        *adjusted = Some(range);
        Some(display[start..end].to_owned())
    }

    fn selected_text_range(&mut self, _ignore_disabled: bool, window: &mut Window,
        _cx: &mut Context<Self>) -> Option<UTF16Selection> {
        if let Some(entry) = self.ix_entry(window) {
            let (range, reversed) = entry.selected_utf16();
            return Some(UTF16Selection { range, reversed });
        }
        if self.deck_focus.is_focused(window) {
            let (range, reversed) = self.deck.as_ref().filter(|d| !matches!(d.scope, WorkbenchScope::SwapPanes(_)))?.search.selected_utf16();
            return Some(UTF16Selection { range, reversed });
        }
        if self.find_focus.is_focused(window) {
            let (range, reversed) = self.find.as_ref()?.entry.selected_utf16();
            return Some(UTF16Selection { range, reversed });
        }
        let p = self.profile_picker.as_ref().filter(|_| self.picker_preview.is_none() && self.picker_focus.is_focused(window))?;
        let start = p.query().encode_utf16().count();
        let selected = p.composition.selection();
        Some(UTF16Selection { range: start + selected.start..start + selected.end, reversed: false })
    }

    fn marked_text_range(&self, window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        if let Some(entry) = self.ix_entry(window) {
            return entry.marked_utf16();
        }
        if self.deck_focus.is_focused(window) {
            return self.deck.as_ref().filter(|d| !matches!(d.scope, WorkbenchScope::SwapPanes(_)))?.search.marked_utf16();
        }
        if self.find_focus.is_focused(window) {
            return self.find.as_ref()?.entry.marked_utf16();
        }
        let p = self.profile_picker.as_ref().filter(|_| self.picker_preview.is_none() && self.picker_focus.is_focused(window))?;
        let start = p.query().encode_utf16().count();
        p.composition.marked_range().map(|range| start..start + range.end)
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = self.ix_entry_mut(window) {
            if entry.composition.clear() { cx.notify(); }
            return;
        }
        if self.deck_focus.is_focused(window) && let Some(d) = &mut self.deck {
            if d.search.composition.clear() { cx.notify(); }
            return;
        }
        if self.find_focus.is_focused(window) && let Some(f) = &mut self.find {
            if f.entry.composition.clear() { cx.notify(); }
            return;
        }
        if self.picker_preview.is_none() && self.picker_focus.is_focused(window)
            && self.profile_picker.as_mut().is_some_and(|p| p.composition.clear())
        {
            cx.notify();
        }
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str,
        window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = self.ix_entry_mut(window) {
            entry.composition.clear();
            entry.commit(range, text);
            self.palette_text_changed(cx);
            return;
        }
        if self.deck_focus.is_focused(window) && let Some(d) = &mut self.deck {
            // Ignore delayed text/IME callbacks from the preceding search mode.
            if matches!(d.scope, WorkbenchScope::SwapPanes(_)) { return; }
            let before = d.search.text().to_owned();
            d.search.commit(range, text);
            if before != d.search.text() {
                d.reset();
                self.request_deck_results_reveal();
            }
            cx.notify();
            return;
        }
        if self.find_focus.is_focused(window) && let Some(f) = &mut self.find {
            let before = f.entry.text().to_owned();
            f.entry.commit(range, text);
            if before != f.entry.text() { self.run_find(None, cx); } else { cx.notify(); }
            return;
        }
        if self.picker_preview.is_some() || !self.picker_focus.is_focused(window) { return; }
        self.picker_open_press = None;
        let Some(p) = &mut self.profile_picker else { return };
        let was_marked = p.composition.clear();
        let changed = if let Some(range) = range {
            let range = valid_range(p.query(), range);
            let start = byte_at_utf16(p.query(), range.start).0;
            let end = byte_at_utf16(p.query(), range.end).0;
            p.replace_query(start..end, text)
        } else {
            p.append_query(text)
        };
        if changed {
            self.picker_back_escape_guard = false;
            self.picker_back_enter_guard = false;
            self.picker_query_changed(cx);
        } else if was_marked {
            cx.notify();
        }
    }

    fn replace_and_mark_text_in_range(&mut self, _range: Option<Range<usize>>, text: &str,
        selection: Option<Range<usize>>, window: &mut Window, cx: &mut Context<Self>) {
        if !text.is_empty() {
            self.latch_palette_composition(window);
        }
        if let Some(entry) = self.ix_entry_mut(window) {
            entry.composition.mark(text, selection);
            cx.notify();
            return;
        }
        if self.deck_focus.is_focused(window) && let Some(d) = &mut self.deck {
            // Ignore delayed text/IME callbacks from the preceding search mode.
            if matches!(d.scope, WorkbenchScope::SwapPanes(_)) { return; }
            d.search.composition.mark(text, selection);
            self.cancel_deck_results_reveal();
            cx.notify();
            return;
        }
        if self.find_focus.is_focused(window) && let Some(f) = &mut self.find {
            f.entry.composition.mark(text, selection);
            cx.notify();
            return;
        }
        if self.picker_preview.is_none() && self.picker_focus.is_focused(window) && let Some(p) = &mut self.profile_picker {
            self.picker_open_press = None;
            p.composition.mark(text, selection);
            cx.notify();
        }
    }

    fn bounds_for_range(&mut self, _range: Range<usize>, bounds: Bounds<Pixels>,
        window: &mut Window, _cx: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        (self.ix_entry(window).is_some() || (self.profile_picker.is_some() && self.picker_preview.is_none() && self.picker_focus.is_focused(window))
            || (self.find.is_some() && self.find_focus.is_focused(window))
            || (self.deck.as_ref().is_some_and(|d| !matches!(d.scope, WorkbenchScope::SwapPanes(_)))
                && self.deck_focus.is_focused(window))).then_some(bounds)
    }

    fn character_index_for_point(&mut self, _point: Point<Pixels>, _window: &mut Window,
        _cx: &mut Context<Self>) -> Option<usize> {
        None
    }
}

fn toolbar_slot(id: &'static str, width: f32) -> Stateful<Div> {
    div().id(id).flex_shrink_0().flex().items_center().justify_center()
        .w(px(width)).h_full()
}

// Workbench frame palette, resolved from the active design theme (`crate::design`).
// Terminal output colors remain profile-controlled.
#[allow(non_snake_case)]
mod vector {
    use crate::design::tk;
    pub(super) fn SHELL() -> u32 { tk().c.canvas }
    pub(super) fn BAR() -> u32 { tk().c.chrome }
    pub(super) fn ACTIVE() -> u32 { tk().c.raised }
    pub(super) fn HOVER() -> u32 { tk().c.hover }
    pub(super) fn TAG_ACTIVE() -> u32 { tk().c.accent_wash }
    pub(super) fn TAG_IDLE() -> u32 { tk().c.surface }
    pub(super) fn LINE() -> u32 { tk().c.line }
    pub(super) fn TEXT() -> u32 { tk().c.text }
    pub(super) fn DIM() -> u32 { tk().c.text_muted }
    pub(super) fn ACCENT() -> u32 { tk().c.accent }
}

fn is_side_location(location: TabsLocation) -> bool {
    matches!(location, TabsLocation::Left | TabsLocation::Right)
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Only actually rendered dividers have usable keyboard bounds this frame.
        self.divider_extents.borrow_mut().clear();
        self.write_probe(window, cx);
        let location = self.effective_tab_location();
        let side = is_side_location(location);
        if !side {
            self.side_tab_reveal.clear();
        }
        let tabs = self.render_tab_strip(location, window, cx).into_any_element();
        let (strip, rail) = if side {
            (div().flex_1().min_w_0().into_any_element(), Some(tabs))
        } else {
            (tabs, None)
        };
        let bottom = location == TabsLocation::Bottom;
        let tab_bar = self.render_tab_bar(bottom, strip, cx).into_any_element();
        let (top_bar, bottom_bar) = if bottom { (None, Some(tab_bar)) } else { (Some(tab_bar), None) };
        let copy_drag = self.copy_drag.clone();
        let frame = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(vector::SHELL()))
            .text_color(rgb(ui::TEXT()))
            .font_family(UI_FONT)
            .text_size(px(13.))
            .capture_key_down(cx.listener(Self::on_key_capture))
            .capture_key_up(cx.listener(Self::on_key_release))
            .when(copy_drag.enabled(), |frame| {
                let modifiers = copy_drag.clone();
                frame.on_modifiers_changed(move |ev, _, _| {
                    if ev.modifiers != Modifiers::default() { modifiers.cancel(); }
                }).child(copy_drag.capture_layer())
            })
            .when_some(top_bar, |frame, bar| frame.child(bar));
        #[cfg(feature = "settings-ui")]
        if let Some(settings) = &self.settings {
            return frame.track_focus(&self.settings_focus)
                .child(div().flex_1().min_h_0().w_full().child(settings.clone()))
                .when_some(bottom_bar, |frame, bar| frame.child(bar))
                .into_any_element();
        }
        let viewport = window.viewport_size();
        if let Some(gallery) = &self.gallery {
            return frame.child(div().flex_1().min_h_0().w_full().child(gallery.clone()))
                .when_some(bottom_bar, |frame, bar| frame.child(bar))
                .child(self.render_workbench_status(viewport.width, window, cx))
                .into_any_element();
        }
        let rail_width = if side { (viewport.width * 0.24).min(px(168.)) } else { px(0.) };
        // Invalidate any held release that crossed a rendered viewport change,
        // even if a later resize returns to the same dimensions.
        if self.picker_open_press.as_ref().is_some_and(|(_, pressed)| *pressed != viewport) {
            self.picker_open_press = None;
        }
        let picker_viewport = (self.profile_picker.is_some() && self.picker_preview.is_none())
            .then_some(viewport);
        let previous = std::mem::replace(&mut self.picker_viewport, picker_viewport);
        let rearmed = self.picker_rearm_scroll_generation.take() == Some(self.picker_generation);
        if picker_viewport.is_some()
            && let Some(picker) = &self.profile_picker
            && picker.selected_row().is_some()
        {
            let position = picker.selected_position();
            let resized = previous.is_some() && previous != picker_viewport;
            // On resize, preserve a deliberately scrolled-away selection.
            let passive_resize = resized && self.picker_row_visible(position);
            if rearmed || passive_resize {
                // GPUI consumes its scroll target before storing the new clip.
                // An arrow can also shrink the clip by restoring a two-line
                // footer after preview. Check the new clip on the next frame.
                let generation = self.picker_generation;
                let scroll_input_epoch = self.picker_scroll_input_epoch;
                cx.on_next_frame(window, move |this, window, cx| {
                    if this.picker_viewport == Some(viewport)
                        && window.viewport_size() == viewport
                        && this.picker_generation == generation
                        && this.picker_scroll_input_epoch == scroll_input_epoch
                        && this.picker_preview.is_none()
                        && let Some(picker) = &this.profile_picker
                        // A passive resize scrolls only the row list, not the
                        // search field or its IME anchor.
                        && (!picker.composition.active() || passive_resize)
                        && picker.selected_row().is_some()
                        && picker.selected_position() == position
                        && !this.picker_row_visible(position)
                    {
                        this.picker_scroll.scroll_to_item(PICKER_FIRST_PROFILE_ITEM + position);
                        cx.notify();
                    }
                });
                window.request_animation_frame();
            }
        }
        let picker_available = size(viewport.width - rail_width, viewport.height);
        let picker_wide = picker_available.width >= px(840.) && viewport.height >= px(540.);
        let duplicate_default = self.config.has_ambiguous_default();
        self.sync_inline_picker_plan(picker_wide);
        let content = if self.paste_confirmation.is_some() {
            self.render_paste_confirmation(cx).into_any_element()
        } else if let Some(preview) = &self.picker_preview {
            self.render_profile_preview(preview, picker_available, cx).into_any_element()
        } else if let Some(picker) = &self.profile_picker {
            self.render_profile_picker(picker, picker_wide, picker_available, duplicate_default, cx).into_any_element()
        } else {
            match self.tabs.active() {
                Some(t) if t.maximized => self.render_panes(&PaneTree::Leaf(t.focused), t.focused, false, window, cx),
                Some(t) => self.render_panes(&t.panes, t.focused, t.panes.is_split(), window, cx),
                None => div().into_any_element(),
            }
        };
        let deck_wide = viewport.width - rail_width >= px(940.) && viewport.height >= px(600.);
        let reveal_deck = std::mem::take(&mut self.deck_reveal_pending);
        let content = match self.sftp.clone() {
            Some(panel) => div().flex().flex_row().size_full()
                .child(div().flex_1().min_w_0().h_full().child(content))
                .child(panel)
                .into_any_element(),
            None => content,
        };
        let body = div().relative().flex_1().min_h_0()
            .when(side, |body| body.min_w_0())
            .when(!side, |body| body.w_full())
            .child(content)
            .child(self.remote.clone())
            .when_some(self.find.as_ref(), |body, find| body.child(self.render_find(find, cx)))
            .when_some(self.deck.as_ref(), |body, deck| {
                body.child(self.render_deck(deck, deck_wide, reveal_deck, window, cx))
            })
            .when(self.home, |body| body.child(self.render_welcome(window, cx)));
        let badges = if self.profile_picker.is_none() && self.paste_confirmation.is_none() { self.render_pane_badges(window) } else { None };
        let palette = self.render_palette(window, cx);
        let menu = self.render_menu(window, cx);
        let toasts = self.render_toasts(window);
        let body = body
            .when_some(badges, |b, el| b.child(el))
            .when_some(palette, |b, el| b.child(el))
            .when_some(menu, |b, el| b.child(el))
            .when(self.named_layout_pending.is_some(), |b| b.child(
                div().absolute().top_2().left_2().max_w_full().px_2().py_1()
                    .rounded_md().bg(rgb(ui::TAB_ACTIVE_BG())).text_color(rgb(ui::TEXT()))
                    .child(self.tr("Opening split layout… Escape cancels"))
            ))
            .when_some(toasts, |b, el| b.child(el));
        let body = if let Some(rail) = rail {
            let row = div().flex().flex_row().flex_1().min_h_0().w_full();
            if location == TabsLocation::Left {
                row.child(rail).child(body).into_any_element()
            } else {
                row.child(body).child(rail).into_any_element()
            }
        } else {
            body.into_any_element()
        };
        let frame = frame.track_focus(&self.workspace_focus)
            .when(self.workspace_launch_failed && self.profile_picker.is_none(), |view| {
                view.child(div()
                    .px_3().py_2().flex().items_center().gap_2()
                    .bg(rgb(crate::design::components::Tone::Warning.wash(crate::design::tk().c.chrome))).text_color(rgb(crate::design::tk().c.warning))
                    .child(div().flex_1().min_w_0()
                        .child(self.tr("Could not start the profile. Use Open profile to choose another.")))
                    .child(div().id("dismiss-launch-failure").flex_shrink_0().cursor_pointer()
                        .px_2().rounded_md().hover(|d| d.bg(rgb(ui::TAB_ACTIVE_BG())))
                        .child(self.tr("Dismiss"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.workspace_launch_failed = false;
                            cx.notify();
                        }))))
            })
            .when(duplicate_default, |view| {
                view.child(div().px_3().py_2().bg(rgb(crate::design::components::Tone::Warning.wash(crate::design::tk().c.chrome))).text_color(rgb(crate::design::tk().c.warning))
                    .child(self.tr("Default profile ID is duplicated. New tabs and splits use the built-in local shell.")))
            })
            .child(body)
            .when_some(bottom_bar, |frame, bar| frame.child(bar))
            .child(self.render_workbench_status(viewport.width, window, cx));
        let frame = frame.relative().when_some(self.tab_drag_listener(cx), |f, l| f.child(l));
        // The dropdown window slides its whole frame down from the top edge,
        // closing on an accent rail with a grip.
        match self.quake_offset(window) {
            Some(dy) => {
                let c = crate::design::tk().c;
                div().size_full().overflow_hidden().bg(rgb(c.canvas))
                    .child(div().relative().top(px(dy)).size_full().flex().flex_col()
                        .child(div().flex_1().min_h_0().child(frame.size_full()))
                        .child(div().flex_shrink_0().h(px(3.)).w_full().bg(rgb(c.accent)).flex().justify_center()
                            .child(div().w(px(56.)).h(px(3.)).bg(rgb(c.on_accent)))))
                    .into_any_element()
            }
            None => frame.into_any_element(),
        }
    }
}

#[cfg(test)]
mod tab_close_tests {
    use super::{Axis, PaneTree, Tab, TabModel};
    use crate::remote::connect::AttemptHandle;
    use std::collections::HashMap;
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc};

    #[test]
    fn closing_a_whole_tab_unbinds_each_live_leaf_and_keeps_its_neighbor() {
        let tab = |id, panes| Tab { id, panes, focused: id, maximized: false, name: None, named_template: false };
        let mut tree = PaneTree::Leaf(7);
        assert!(tree.split(7, Axis::Horizontal, 11));
        assert!(tree.split(11, Axis::Vertical, 13));
        let mut tabs = TabModel::new();
        tabs.open(tab(7, tree));
        tabs.open(tab(19, PaneTree::Leaf(19)));

        let mut links = HashMap::new();
        let mut flags = HashMap::new();
        for id in [7, 11, 13, 19] {
            let cancelled = Arc::new(AtomicBool::new(false));
            flags.insert(id, cancelled.clone());
            links.insert(id, AttemptHandle { rx: mpsc::channel().1, cancelled });
        }
        assert!(tabs.close_and_unbind(2, |_| panic!("no such tab")).is_none());
        let closed = tabs.close_and_unbind(0, |id| assert!(links.remove(&id).is_some())).unwrap();
        assert_eq!(closed.id, 7);
        assert!([7, 11, 13].into_iter().all(|id| flags[&id].load(Ordering::Acquire)));
        assert!(!flags[&19].load(Ordering::Acquire));
        assert_eq!(links.len(), 1);
        assert_eq!(tabs.active().unwrap().id, 19);
    }
}

#[cfg(test)]
mod keymap_tests {
    use super::Workspace;
    use purrminal_config::{Config, Hotkey};
    use purrminal_keymap::{Keystroke, MatchResult, Matcher};

    fn press(matcher: &mut Matcher, key: &str) -> MatchResult {
        matcher.push(Keystroke::parse(key).unwrap())
    }

    fn chord(keys: &[&str]) -> Vec<Hotkey> {
        vec![Hotkey::Sequence(keys.iter().map(|key| (*key).into()).collect())]
    }

    #[test]
    fn duplicate_tab_has_no_default_key_and_can_use_a_custom_linux_binding() {
        use super::Action;
        use crate::i18n::Locale;
        use purrminal_keymap::Platform;
        let mut config = Config::default();
        let id = "duplicate-tab";
        let duplicate = Action::from_id(id).expect("duplicate-tab must reach workspace dispatch");
        assert_ne!(duplicate, Action::NewTab);
        assert_eq!(duplicate.id(), id);
        assert_eq!(Locale::SimplifiedChinese.text(duplicate.palette_entry().0), "复制标签页");
        for platform in [Platform::Linux, Platform::Windows, Platform::MacOS] {
            assert!(config.keymap(platform).bindings.get(id).is_none_or(Vec::is_empty));
        }
        config.hotkeys.insert(id.into(), chord(&["F6", "F7"]));
        let mut matcher = Matcher::new(Workspace::keymap_for(&config));
        if cfg!(target_os = "linux") {
            assert_eq!(press(&mut matcher, "F6"), MatchResult::Pending);
            assert_eq!(press(&mut matcher, "F7"), MatchResult::Action(id.into()));
        } else {
            assert_eq!(press(&mut matcher, "F6"), MatchResult::NoMatch);
        }
    }

    #[test]
    fn fresh_window_has_its_own_rebindable_default_and_palette_entry() {
        use super::Action;
        use crate::i18n::Locale;
        use purrminal_keymap::Platform;
        let mut config = Config::default();
        let native = if Platform::current() == Platform::MacOS { "⌘-N" } else { "Ctrl-Shift-N" };
        let mut matcher = Matcher::new(Workspace::keymap_for(&config));
        assert_eq!(press(&mut matcher, native), MatchResult::Action("new-window".into()));
        let new = Action::from_id("new-window").unwrap();
        assert_ne!(Action::TearOffTab, new);
        assert_eq!(new.palette_entry().0, "New window");
        assert_eq!(Locale::SimplifiedChinese.text(new.palette_entry().0), "新窗口");
        for (platform, key) in [(Platform::Linux, "Ctrl-Shift-N"), (Platform::Windows, "Ctrl-Shift-N"), (Platform::MacOS, "⌘-N")] {
            let mut table = Matcher::new(config.keymap(platform));
            assert_eq!(press(&mut table, key), MatchResult::Action("new-window".into()));
        }
        config.hotkeys.insert("new-window".into(), chord(&["F7", "F8"]));
        config.hotkeys.insert(Action::TearOffTab.id(), chord(&["F9"]));
        matcher.set_keymap(Workspace::keymap_for(&config));
        assert_eq!(press(&mut matcher, native), MatchResult::NoMatch);
        assert_eq!(press(&mut matcher, "F7"), MatchResult::Pending);
        assert_eq!(press(&mut matcher, "F8"), MatchResult::Action(new.id()));
        config.hotkeys.insert("new-window".into(), vec![]);
        matcher.set_keymap(Workspace::keymap_for(&config));
        assert_eq!(press(&mut matcher, "F7"), MatchResult::NoMatch);
        assert_eq!(press(&mut matcher, "F9"), MatchResult::Action(Action::TearOffTab.id()));
    }

    #[test]
    fn directional_and_numbered_shortcuts_reach_the_workspace_without_default_bindings() {
        let mut config = Config::default();
        for (id, key) in [("split-left", "F7"), ("split-top", "F8"), ("pane-nav-9", "F9"), ("pane-nav-10", "F10")] {
            config.hotkeys.insert(id.into(), chord(&[key]));
        }
        let mut matcher = Matcher::new(Workspace::keymap_for(&config));
        for (key, id) in [("F7", "split-left"), ("F8", "split-top"), ("F9", "pane-nav-9")] {
            assert_eq!(press(&mut matcher, key), MatchResult::Action(id.into()));
        }
        assert_eq!(press(&mut matcher, "F10"), MatchResult::NoMatch);
    }

    #[test]
    fn resize_chords_act_on_focused_pane_and_preserve_zoom_focus_and_topology() {
        use super::{Action, Direction, PaneTree, Tab};
        let mut config = Config::default();
        config.terminal.pane_resize_step = 0.15;
        let bindings = [
            ("F7", Action::WidenPane, 2, 0.35), ("F8", Action::NarrowPane, 2, 0.65),
            ("F9", Action::TallerPane, 3, 0.65), ("F10", Action::ShorterPane, 3, 0.35),
        ];
        for (key, action, _, _) in bindings { config.hotkeys.insert(action.id(), chord(&[key])); }
        let mut matcher = Matcher::new(Workspace::keymap_for(&config));
        let mut panes = PaneTree::Leaf(1);
        panes.split_on(1, Direction::Right, 2);
        panes.split_on(2, Direction::Down, 3);
        let mut tab = Tab { id: 1, focused: 2, panes, maximized: false, name: None, named_template: false };
        for (key, action, divider, ratio) in bindings {
            let MatchResult::Action(id) = press(&mut matcher, key) else { panic!("unbound {key}"); };
            assert_eq!(Action::from_id(&id), Some(action));
            let plan = tab.keyboard_resize(action, config.terminal.effective_pane_resize_step(), |_| Some(1000.));
            assert_eq!(plan, Some((divider, ratio)));
            assert_eq!(tab.focused, 2);
            assert_eq!(tab.panes.leaves(), [1, 2, 3]);
            tab.maximized = true;
            assert_eq!(tab.keyboard_resize(action, 0.1, |_| Some(1000.)), None);
            assert!(tab.maximized);
            tab.maximized = false;
        }
    }

    #[test]
    fn numbered_focus_only_restores_zoom_for_a_different_existing_pane() {
        use super::{Tab, Direction, PaneTree};
        let mut panes = PaneTree::Leaf(10);
        panes.split_on(10, Direction::Left, 20);
        panes.split_on(20, Direction::Up, 30);
        let mut tab = Tab { id: 10, focused: 30, panes, maximized: true, name: None, named_template: false };
        assert_eq!(tab.select_numbered_pane(0), None);
        assert_eq!(tab.select_numbered_pane(8), None);
        assert!(tab.maximized);
        assert_eq!(tab.focused, 30);
        assert_eq!(tab.select_numbered_pane(2), Some(10));
        assert_eq!(tab.focused, 10);
        assert!(!tab.maximized);
        assert_eq!(tab.panes.leaves(), [30, 20, 10]);
    }

    #[test]
    fn shift_page_bindings_respect_platform_defaults_and_user_overrides() {
        use crate::actions::effective_keymap;
        use purrminal_keymap::{KeySequence, Platform};
        for platform in [Platform::MacOS, Platform::Windows, Platform::Linux] {
            let mut config = Config::default();
            let mac = platform == Platform::MacOS;
            let mut matcher = Matcher::new(effective_keymap(&config, platform));
            let mut check = |key: &str, owner: &str| {
                // Test both the exact binding and dispatch: tie-breaking must not
                // mask a duplicate shown by the Settings keybinding editor.
                assert_eq!(matcher.keymap().actions_for(&KeySequence::parse(key).unwrap()), [owner], "{platform:?} {key}");
                assert_eq!(press(&mut matcher, key), MatchResult::Action(owner.into()), "{platform:?} {key}");
            };
            for (suffix, edge, page) in [("PageUp", "scroll-to-top", "scroll-page-up"), ("PageDown", "scroll-to-bottom", "scroll-page-down")] {
                check(&format!("Shift-{suffix}"), if mac { edge } else { page });
                check(&format!("Alt-{suffix}"), page);
                if !mac { check(&format!("Ctrl-{suffix}"), edge); }
            }

            // Unbinding or replacing the page action must never unbind the
            // separate beginning/end actions on macOS.
            config.hotkeys.insert("scroll-page-up".into(), vec![]);
            config.hotkeys.insert("scroll-page-down".into(), chord(&["F6"]));
            matcher.set_keymap(effective_keymap(&config, platform));
            for (key, edge) in [("Shift-PageUp", "scroll-to-top"), ("Shift-PageDown", "scroll-to-bottom")] {
                assert_eq!(press(&mut matcher, key), if mac { MatchResult::Action(edge.into()) } else { MatchResult::NoMatch });
            }
            assert_eq!(press(&mut matcher, "Alt-PageUp"), MatchResult::NoMatch);
            assert_eq!(press(&mut matcher, "Alt-PageDown"), MatchResult::NoMatch);
            assert_eq!(press(&mut matcher, "F6"), MatchResult::Action("scroll-page-down".into()));

            // Clearing the native edge keys must not silently assign a page
            // alias on Mac. On Windows/Linux, a real custom single key or
            // chord must win over our optional page aliases.
            let mut config = Config::default();
            for id in ["scroll-to-top", "scroll-to-bottom"] { config.hotkeys.insert(id.into(), vec![]); }
            matcher.set_keymap(effective_keymap(&config, platform));
            assert_eq!(press(&mut matcher, "Shift-PageUp"), if mac { MatchResult::NoMatch } else { MatchResult::Action("scroll-page-up".into()) });
            assert_eq!(press(&mut matcher, "Shift-PageDown"), if mac { MatchResult::NoMatch } else { MatchResult::Action("scroll-page-down".into()) });
            // Unsupported imported actions are retained for editing, not dispatch.
            config.hotkeys.insert("restart-ssh-session".into(), chord(&["Shift-PageDown", "F8"]));
            matcher.set_keymap(effective_keymap(&config, platform));
            assert_eq!(press(&mut matcher, "Shift-PageDown"), if mac { MatchResult::NoMatch } else { MatchResult::Action("scroll-page-down".into()) });
            config.hotkeys.insert("zoom-in".into(), chord(&["Shift-PageUp"]));
            config.hotkeys.insert("zoom-out".into(), chord(&["Shift-PageDown", "F9"]));
            matcher.set_keymap(effective_keymap(&config, platform));
            assert_eq!(press(&mut matcher, "Shift-PageUp"), MatchResult::Action("zoom-in".into()));
            assert!(matcher.keymap().actions_for(&KeySequence::parse("Shift-PageDown").unwrap()).is_empty());
            assert_eq!(press(&mut matcher, "Shift-PageDown"), MatchResult::Pending);
            assert_eq!(press(&mut matcher, "F9"), MatchResult::Action("zoom-out".into()));

            // Do not discard *explicit* conflicting choices. Settings can
            // still show the conflict and let the user resolve it.
            config.hotkeys.insert("scroll-page-up".into(), chord(&["Shift-PageUp"]));
            matcher.set_keymap(effective_keymap(&config, platform));
            assert_eq!(matcher.keymap().actions_for(&KeySequence::parse("Shift-PageUp").unwrap()), ["scroll-page-up", "zoom-in"]);
        }
    }

    #[test]
    fn unimplemented_shortcuts_leave_input_and_supported_shortcuts_alone() {
        let mut config = Config::default();
        config.hotkeys.insert("restart-ssh-session".into(), chord(&["a", "b"]));
        config.hotkeys.insert("restart-ssh-session.profile".into(), chord(&["F8", "F9"]));
        config.hotkeys.insert("aaa.unavailable".into(), chord(&["F10"]));
        config.hotkeys.insert("new-tab".into(), chord(&["F8"]));
        config.hotkeys.insert("split-right".into(), chord(&["F10"]));
        config.hotkeys.insert("settings".into(), chord(&["F6", "F7"]));
        config.hotkeys.insert("tab-20".into(), chord(&["F11", "F12"]));
        config.hotkeys.insert("scroll-page-up".into(), vec![]);
        let original = config.hotkeys.clone();

        let mut matcher = Matcher::new(Workspace::keymap_for(&config));
        for key in ["a", "b", "Ctrl-C", "Home"] {
            assert_eq!(press(&mut matcher, key), MatchResult::NoMatch, "{key}");
        }
        assert_eq!(press(&mut matcher, "F8"), MatchResult::Action("new-tab".into()));
        assert_eq!(press(&mut matcher, "F9"), MatchResult::NoMatch);
        assert_eq!(press(&mut matcher, "F10"), MatchResult::Action("split-right".into()));
        assert_eq!(press(&mut matcher, "F11"), MatchResult::Pending);
        assert_eq!(press(&mut matcher, "F12"), MatchResult::Action("tab-20".into()));
        let mac = purrminal_keymap::Platform::current() == purrminal_keymap::Platform::MacOS;
        assert_eq!(press(&mut matcher, "Shift-PageUp"), if mac { MatchResult::Action("scroll-to-top".into()) } else { MatchResult::NoMatch });
        assert_eq!(press(&mut matcher, "Shift-PageDown"), MatchResult::Action(if mac { "scroll-to-bottom" } else { "scroll-page-down" }.into()));

        if cfg!(feature = "settings-ui") {
            assert_eq!(press(&mut matcher, "F6"), MatchResult::Pending);
            assert_eq!(press(&mut matcher, "F7"), MatchResult::Action("settings".into()));
        } else {
            assert_eq!(press(&mut matcher, "F6"), MatchResult::NoMatch);
            assert_eq!(press(&mut matcher, "F7"), MatchResult::NoMatch);
        }
        assert_eq!(config.hotkeys, original);
    }
}

#[cfg(test)]
mod paste_clipboard_tests {
    use super::owned_clipboard_text;
    use gpui::{ClipboardEntry, ClipboardItem, Image};

    #[test]
    fn single_clipboard_string_reuses_its_original_buffer() {
        let text = "中e\u{301}\r\n💻".repeat(4096);
        let original_buffer = text.as_ptr();
        let item = ClipboardItem::new_string_with_metadata(text, "discarded metadata".into());
        let expected = item.text();
        let captured = owned_clipboard_text(item.into_entries());
        assert_eq!(captured, expected);
        assert_eq!(captured.as_ref().unwrap().as_ptr(), original_buffer);
    }

    #[test]
    fn clipboard_snapshot_combines_string_entries_and_ignores_images() {
        let image = || ClipboardEntry::from(Image::empty());
        assert_eq!(owned_clipboard_text([image()]), None);
        assert_eq!(owned_clipboard_text([]), None);
        assert_eq!(owned_clipboard_text([image(), String::new().into()]), Some(String::new()));
        assert_eq!(
            owned_clipboard_text([image(), "新页\r".to_owned().into(), image(), "\n中\0👩‍💻".to_owned().into()]),
            Some("新页\r\n中\0👩‍💻".to_owned()),
        );
    }
}
