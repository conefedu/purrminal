//! Interaction layer for the workspace: command palette, toasts, terminal context
//! menu, inline tab rename, tab drag/pin/activity, broadcast input, pane focus
//! flash and zoom badge. Every transition samples [`Motion`], so the single
//! `appearance.reduced_motion` switch makes all of it instant.
use super::*;
use crate::fuzzy::highlight_runs;
use crate::motion::{Motion, Presence, durations, ease_out_back, ease_out_cubic, lerp};
use crate::palette::{Command as PaletteCommand, Item as PaletteItem, Palette, Source};
use crate::recent::{PaletteRecentStore, Recent};
use std::cell::RefCell;
use crate::design::components as dc;
use crate::design::tokens::{Cuts, cut, elevation, typ};

/// Tab tooltips, menu/badge labels and palette rows describe the same matcher
/// that receives input. Querying its index does not change a pending chord.
fn live_shortcut_label(matcher: &Matcher, id: &str) -> Option<String> {
    matcher.first_reachable_binding(id).map(|sequence| sequence.shortcut_label())
}

#[cfg(test)]
#[path = "workspace_interaction/shortcut_label_tests.rs"]
mod shortcut_label_tests;

fn palette_profiles(config: &Config) -> impl Iterator<Item = &Profile> {
    let profiles = &config.profiles;
    let mut by_id: Vec<_> = (0..profiles.len()).collect();
    by_id.sort_unstable_by_key(|&row| &profiles[row].id);
    let mut conflicts = vec![false; profiles.len()];
    for pair in by_id.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if profiles[a].id == profiles[b].id {
            conflicts[a] = true;
            conflicts[b] = true;
        }
    }
    profiles.iter().zip(conflicts).filter_map(|(p, duplicate)| (!duplicate).then_some(p))
}

/// Interface colors for this layer, read live from the design system tokens
/// (`design::tk()`), so a UI theme switch restyles palette, menus and toasts too.
#[allow(non_snake_case)]
pub(super) mod ix {
    use crate::design::tk;
    pub fn CANVAS() -> u32 { tk().c.canvas }
    pub fn RAISED() -> u32 { tk().c.raised }
    pub fn SUNKEN() -> u32 { tk().c.sunken }
    pub fn HOVER() -> u32 { tk().c.hover }
    pub fn PRESSED() -> u32 { tk().c.pressed }
    pub fn LINE() -> u32 { tk().c.line }
    pub fn LINE_STRONG() -> u32 { tk().c.line_strong }
    pub fn TEXT() -> u32 { tk().c.text }
    pub fn TEXT_MUTED() -> u32 { tk().c.text_muted }
    pub fn TEXT_FAINT() -> u32 { tk().c.text_faint }
    pub fn ACCENT() -> u32 { tk().c.accent }
    pub fn ACCENT_WASH() -> u32 { tk().c.accent_wash }
    pub fn ON_ACCENT() -> u32 { tk().c.on_accent }
    pub fn SIGNAL() -> u32 { tk().c.signal }
    pub fn SUCCESS() -> u32 { tk().c.success }
    pub fn WARNING() -> u32 { tk().c.warning }
    pub fn DANGER() -> u32 { tk().c.danger }
    pub fn SCRIM() -> u32 { tk().c.scrim }
}

pub(super) fn hsla_a(c: u32, a: f32) -> Hsla {
    let mut h: Hsla = rgb(c).into();
    h.a = a.clamp(0.0, 1.0);
    h
}

/// Blend two 0xRRGGBB colors.
pub(super) fn mix(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |s: u32| -> u32 {
        let x = ((a >> s) & 0xff) as f32;
        let y = ((b >> s) & 0xff) as f32;
        (x + (y - x) * t).round() as u32
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ToastTone {
    Accent,
    Success,
    Warning,
    Danger,
}

impl ToastTone {
    fn design(self) -> dc::Tone {
        match self {
            ToastTone::Accent => dc::Tone::Accent,
            ToastTone::Success => dc::Tone::Success,
            ToastTone::Warning => dc::Tone::Warning,
            ToastTone::Danger => dc::Tone::Danger,
        }
    }

    #[allow(dead_code)]
    fn color(self) -> u32 {
        match self {
            ToastTone::Accent => ix::ACCENT(),
            ToastTone::Success => ix::SUCCESS(),
            ToastTone::Warning => ix::WARNING(),
            ToastTone::Danger => ix::DANGER(),
        }
    }
}

pub(super) struct Toast {
    hold_ms: u64,
    id: u64,
    pub(super) title: String,
    detail: Option<String>,
    tone: ToastTone,
    presence: Presence,
}

#[derive(Debug, PartialEq, Eq)]
enum PalettePress {
    Row(usize, usize),
    Source(Option<Source>),
}

pub(super) struct PaletteOverlay {
    pub model: Palette,
    pub entry: Entry,
    pub presence: Presence,
    /// The pane focused when the palette opened; commands act on it.
    pub pane: u64,
    /// Refresh may hide and restore Save, but cannot retarget it to another tab or name.
    save_layout_target: Option<(u64, String)>,
    pressed: Option<PalettePress>,
    /// XIM can unmark before GPUI receives the click that dismissed preedit.
    /// The first named command gesture following a mark cannot also launch.
    composition_accept_guard: bool,
    /// A named selection disappeared. Enter must not inherit its ordinary
    /// fallback until the user deliberately navigates or edits the query.
    enter_after_layout_revocation: bool,
    /// Display-only byte offsets at whole graphemes in similar template names.
    /// Computed on catalog changes, never while typing or painting rows.
    layout_detail_offsets: HashMap<usize, usize>,
    /// Theme to restore if the palette closes without accepting a preview.
    theme_before: Option<PaletteTheme>,
}

impl PaletteOverlay {
    fn selected_preview(&mut self, config: &Config) -> Option<PaletteTheme> {
        let command = self.model.selected().filter(|item| item.enabled).map(|item| &item.command);
        PaletteTheme::preview(config, &mut self.theme_before, command)
    }

    fn press_source(&mut self, source: Option<Source>, interactive: bool) {
        self.pressed = (interactive && !self.presence.is_exiting() && !self.entry.composition.active())
            .then_some(PalettePress::Source(source));
    }

    fn take_source_press(&mut self, source: Option<Source>, event: &ClickEvent) -> bool {
        let pressed = self.pressed.take();
        match event {
            ClickEvent::Mouse(click) => click.down.button == MouseButton::Left
                && click.up.button == MouseButton::Left
                && pressed == Some(PalettePress::Source(source)),
            ClickEvent::Keyboard(_) => true,
        }
    }

    fn click_source(&mut self, source: Option<Source>, config: &Config) -> Option<PaletteTheme> {
        if self.presence.is_exiting() || self.entry.composition.active() { return None; }
        self.pressed = None;
        self.model.set_filter(source);
        self.selected_preview(config)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum MenuCmd {
    Copy,
    Paste,
    SelectAll,
    OpenLink,
    CopyLink,
    Find,
    SplitRight,
    SplitDown,
    Broadcast,
    ZoomPane,
    Clear,
    ClosePane,
}

pub(super) struct ContextMenu {
    pub pane: u64,
    position: Point<Pixels>,
    link: Option<String>,
    has_selection: bool,
    selected: usize,
    presence: Presence,
}

pub(super) struct InlineRename {
    pub tab_id: u64,
    pub entry: Entry,
}

/// A tab being dragged; rendered as the floating ghost.
#[derive(Clone)]
pub(super) struct DraggedTab {
    tab_id: u64,
    title: SharedString,
    index: usize,
    pinned: bool,
    tear: std::rc::Rc<std::cell::Cell<bool>>,
}

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex().items_center().gap(px(8.)).h(px(30.)).px(px(10.))
            .min_w(px(120.)).max_w(px(220.))
            .bg(rgb(ix::RAISED())).border_1().border_color(rgb(ix::ACCENT()))
            .shadow_lg().opacity(0.94)
            .font_family(UI_FONT).text_size(px(12.)).text_color(rgb(ix::TEXT()))
            .child(div().px(px(4.)).bg(rgb(ix::ACCENT_WASH())).text_color(rgb(ix::ACCENT())).text_size(px(10.))
                .child(if self.pinned { "PIN".to_string() } else { format!("{:02}", self.index + 1) }))
            .child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().child(self.title.clone()))
            .when(self.tear.get(), |d| d.border_color(rgb(ix::SIGNAL()))
                .child(dc::badge("New window", dc::Tone::Signal)))
    }
}

/// Everything the interaction layer adds to the workspace, in one field.
pub(super) struct Interaction {
    pub motion: Motion,
    pub palette: Option<PaletteOverlay>,
    pub palette_focus: FocusHandle,
    palette_generation: u64,
    pub toasts: Vec<Toast>,
    next_toast: u64,
    pub menu: Option<ContextMenu>,
    pub menu_focus: FocusHandle,
    pub rename: Option<InlineRename>,
    pub rename_focus: FocusHandle,
    /// Tab ids broadcasting input to all of their panes.
    pub broadcast: HashSet<u64>,
    /// Panes with unseen output / an unseen bell, in tabs that are not active.
    pub activity: HashSet<u64>,
    pub bells: HashSet<u64>,
    recent: Rc<RefCell<Recent>>,
    recent_path: Option<std::path::PathBuf>,
    /// Profile each live pane was started from (reopen, recent hosts).
    pub pane_profiles: HashMap<u64, Profile>,
    /// Recently closed tabs' profiles, newest last.
    pub closed: Vec<Profile>,
    /// Tab id → time it opened (slide-in).
    pub tab_born: HashMap<u64, Instant>,
    /// Tab id → (pixel offset it moved from, start) for the reorder slide.
    pub tab_shift: HashMap<u64, (f32, Instant)>,
    /// Pane focus flash.
    pub focus_flash: Option<(u64, Instant)>,
    /// Zoom badge appearance time.
    pub zoom_since: Option<Instant>,
    /// Drop target highlight while dragging a tab.
    pub drag_over: Option<u64>,
    /// Per-pane event subscriptions (dropped when a pane leaves this window).
    pub subs: HashMap<u64, Subscription>,
    /// Tab being dragged, for tear-off on release.
    pub dragging: Option<u64>,
    /// Last UI probe written (scripted checks).
    pub probe_last: String,
    /// Union of tab cell bounds seen during a drag (window coordinates).
    pub strip_hint: Option<Bounds<Pixels>>,
    /// Shared with the drag ghost: the release would tear the tab off.
    pub tear_hint: std::rc::Rc<std::cell::Cell<bool>>,
    /// Replaying a saved session: suppress saves and recent-host bumps.
    pub restoring: bool,
    /// Dropdown (Quake) window slide state.
    pub quake: Option<Presence>,
}

impl Interaction {
    pub fn new(config: &Config, cx: &mut App) -> Self {
        let recent_path = Recent::default_path();
        let recent = cx.default_global::<PaletteRecentStore>().shared(recent_path.as_deref());
        Self {
            motion: Motion::for_config(config),
            palette: None,
            palette_focus: cx.focus_handle(),
            palette_generation: 0,
            toasts: Vec::new(),
            next_toast: 1,
            menu: None,
            menu_focus: cx.focus_handle(),
            rename: None,
            rename_focus: cx.focus_handle(),
            broadcast: HashSet::new(),
            activity: HashSet::new(),
            bells: HashSet::new(),
            recent,
            recent_path,
            pane_profiles: HashMap::new(),
            closed: Vec::new(),
            tab_born: HashMap::new(),
            tab_shift: HashMap::new(),
            focus_flash: None,
            zoom_since: None,
            drag_over: None,
            subs: HashMap::new(),
            dragging: None,
            probe_last: String::new(),
            strip_hint: None,
            tear_hint: Default::default(),
            restoring: false,
            quake: None,
        }
    }

    pub fn palette_open(&self) -> bool {
        self.palette.as_ref().is_some_and(|p| !p.presence.is_exiting())
    }

    pub fn menu_open(&self) -> bool {
        self.menu.as_ref().is_some_and(|m| !m.presence.is_exiting())
    }
}

const TAB_W: f32 = 152.;
const TAB_W_ACTIVE: f32 = 184.;
const TAB_W_PINNED: f32 = 52.;

struct PaletteTheme {
    dark: bool,
    name: String,
}

impl PaletteTheme {
    fn effective_name(config: &Config) -> String {
        config.color_scheme_for(None, config.appearance.terminal_palette_uses_dark_slot()).name
    }

    fn selected(config: &Config, name: String) -> Self {
        Self { dark: config.appearance.terminal_palette_uses_dark_slot(), name }
    }

    fn preview(config: &Config, before: &mut Option<Self>, command: Option<&PaletteCommand>) -> Option<Self> {
        let Some(PaletteCommand::ApplyTheme(name)) = command else { return before.take(); };
        let a = &config.appearance;
        // A preview belongs to the original slot. Undo it before switching slots.
        let dark = a.terminal_palette_uses_dark_slot();
        if before.as_ref().is_some_and(|saved| saved.dark != dark) { return before.take(); }
        let current = if dark { &a.color_scheme } else { &a.light_color_scheme };
        if current.eq_ignore_ascii_case(name) { return None; }
        before.get_or_insert_with(|| Self::selected(config, current.clone()));
        Some(Self::selected(config, name.clone()))
    }

    // Only accepting a theme for the same slot supersedes its temporary preview.
    fn take_restore(config: &Config, before: &mut Option<Self>, accepted: Option<&PaletteCommand>) -> Option<Self> {
        before.take().filter(|saved| {
            !matches!(accepted, Some(PaletteCommand::ApplyTheme(_)))
                || saved.dark != config.appearance.terminal_palette_uses_dark_slot()
        })
    }

    fn apply(self, config: &mut Config) {
        let a = &mut config.appearance;
        if self.dark { a.color_scheme = self.name; } else { a.light_color_scheme = self.name; }
    }
}

impl Workspace {
    // ───────────────────────────── toasts ─────────────────────────────

    pub(super) fn toast(&mut self, title: impl Into<String>, detail: Option<String>, tone: ToastTone, cx: &mut Context<Self>) {
        self.toast_for(title, detail, tone, durations::TOAST_HOLD, cx);
    }

    pub(super) fn toast_for(&mut self, title: impl Into<String>, detail: Option<String>, tone: ToastTone, hold_ms: u64, cx: &mut Context<Self>) {
        let id = self.ix.next_toast;
        self.ix.next_toast += 1;
        let now = Instant::now();
        // Keep the stack short; the oldest leaves first.
        if self.ix.toasts.len() >= 3 {
            self.ix.toasts.remove(0);
        }
        self.ix.toasts.push(Toast { id, title: title.into(), detail, tone, presence: Presence::enter(now), hold_ms });
        let motion = self.ix.motion;
        let hold = Duration::from_millis(hold_ms);
        let exit = motion.duration(durations::BASE);
        let hold_timer = cx.background_executor().timer(hold);
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            hold_timer.await;
            let alive = this.update(cx, |ws, cx| {
                if let Some(t) = ws.ix.toasts.iter_mut().find(|t| t.id == id) {
                    t.presence.exit(Instant::now());
                    cx.notify();
                }
            });
            if alive.is_err() {
                return;
            }
            let timer = cx.background_executor().timer(exit + Duration::from_millis(20));
            timer.await;
            let _ = this.update(cx, |ws, cx| {
                ws.ix.toasts.retain(|t| t.id != id);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_toasts(&mut self, window: &mut Window) -> Option<AnyElement> {
        if self.ix.toasts.is_empty() {
            return None;
        }
        let now = Instant::now();
        let motion = self.ix.motion;
        let locale = self.locale();
        let mut animating = false;
        let mut stack = div().absolute().bottom(px(14.)).right(px(14.)).flex().flex_col().items_end().gap(px(8.));
        for t in &mut self.ix.toasts {
            let (v, more) = t.presence.sample(motion, durations::BASE, now);
            animating |= more;
            // Card, countdown bar and slide-in come from the design system toast;
            // this stack owns ordering and the exit fade.
            let exit = if t.presence.is_exiting() { v } else { 1. };
            let card = dc::localized_toast(ElementId::NamedInteger("toast".into(), t.id), t.tone.design(), locale, motion,
                t.title.clone(), t.detail.clone().unwrap_or_default(), Duration::from_millis(t.hold_ms));
            stack = stack.child(div().id(("toast", t.id)).relative().left(px(lerp(24., 0., exit))).opacity(exit).child(card));
        }
        if animating {
            window.request_animation_frame();
        }
        Some(stack.into_any_element())
    }

    // ───────────────────────────── palette ─────────────────────────────

    pub(super) fn shortcut_label(&self, id: &str) -> Option<String> {
        live_shortcut_label(&self.matcher, id)
    }

    fn compact_layout_offsets(items: &[PaletteItem]) -> HashMap<usize, usize> {
        use unicode_segmentation::UnicodeSegmentation as _;
        let mut rows: Vec<_> = items.iter().enumerate().filter_map(|(i, row)| match &row.command {
            PaletteCommand::OpenNamedLayout(name) => Some((i, name.as_str())),
            _ => None,
        }).collect();
        rows.sort_unstable_by_key(|&(_, name)| name);
        rows.iter().enumerate().filter_map(|(at, &(i, name))| {
            // In lexical order the longest common prefix must be shared with
            // a neighbor. Reveal the distinguishing grapheme, not a fixed tail:
            // otherwise layouts that also share an ending still look identical.
            let common = rows[at.saturating_sub(1)..(at + 2).min(rows.len())].iter()
                .filter(|&&(j, _)| j != i)
                .map(|&(_, other)| name.graphemes(true).zip(other.graphemes(true)).take_while(|(a,b)| a == b).count())
                .max().unwrap_or(0);
            if common < 7 { return None; }
            let graphemes: Vec<_> = name.grapheme_indices(true).collect();
            let mut start = common.min(graphemes.len().saturating_sub(1));
            // Keep just enough of an interrupted word to give the split context.
            while start > common.saturating_sub(3) && !graphemes[start - 1].1.chars().any(|c|
                c.is_whitespace() || "-_/、·".contains(c)) { start -= 1; }
            Some((i, graphemes[start].0))
        }).collect()
    }

    fn open_layout_item(locale: Locale, name: String, mixed: bool) -> PaletteItem {
        PaletteItem::new(Source::Action, name.clone(), PaletteCommand::OpenNamedLayout(name))
            .detail(locale.text(if mixed { workspace_named_layout::REVIEW_MIXED } else { "Open saved split layout" }))
            .keywords(if mixed { "review mixed local ssh recipe 预览 混合 分屏" } else { "open-named-layout Open split layout 打开分屏布局" })
            .shortcut(Some("Ctrl+F2".to_owned()))
    }

    fn named_palette_rows(&self, save_target: Option<&(u64, String)>) -> Vec<PaletteItem> {
        if !self.named_layouts_available() || self.named_layout_catalog_unavailable() {
            return Vec::new();
        }
        let locale = self.locale();
        let mut rows = Vec::new();
        if let Some((tab_id, name)) = save_target
            && self.tabs.active().is_some_and(|tab| tab.id == *tab_id && matches!(tab.panes, PaneTree::Split { .. })
                && tab.name.as_deref().unwrap_or_default() == name.as_str())
        {
            let enabled = !name.trim().is_empty() && self.can_save_named_layout();
            let mixed = self.named_tab_contains_ssh();
            let detail = if name.trim().is_empty() { "Rename this tab first" }
                else if !enabled && mixed { "Requires plain local shells and direct saved SSH profiles" }
                else if !enabled { "Two or more local panes are required" }
                else if mixed { "Save pane references only; cannot reopen sessions" }
                else { "Save under this tab’s name" };
            rows.push(PaletteItem::new(Source::Action, locale.text(if mixed { "Save mixed split recipe" } else { "Save named split layout" }),
                PaletteCommand::SaveNamedLayout { tab_id: *tab_id, name: name.clone() })
                .detail(locale.text(detail))
                .keywords("save-named-layout Save named split layout 保存命名分屏布局")
                .shortcut(enabled.then(|| "Ctrl+F2".to_owned())).enabled(enabled));
        }
        rows.extend(self.named_layout_rows().map(|(name, mixed)| Self::open_layout_item(locale, name, mixed)));
        rows
    }

    /// A status change can move the whole list even when both snapshots have
    /// zero layouts. Never transfer a held click across that change.
    pub(super) fn replace_named_palette_catalog(&mut self, cx: &mut Context<Self>) {
        if !self.ix.palette_open() { return; }
        let rows = self.named_palette_rows(self.ix.palette.as_ref().and_then(|p| p.save_layout_target.as_ref()));
        let Some(p) = self.ix.palette.as_mut() else { return };
        p.enter_after_layout_revocation |= p.model.selected().is_some_and(|item|
            item.command.is_named_layout() && !rows.iter().any(|fresh| fresh.command == item.command));
        p.pressed = None;
        self.ix.palette_generation = self.ix.palette_generation.wrapping_add(1);
        p.model.replace_layout_rows(rows);
        p.layout_detail_offsets = Self::compact_layout_offsets(p.model.items());
        cx.notify();
    }

    fn palette_items(&self, save_layout_target: Option<&(u64, String)>, cx: &App) -> (Vec<PaletteItem>, Vec<(usize, String)>) {
        use crate::i18n::Locale;
        use crate::recent::RelativeAge;

        let locale = self.locale();
        let mut items = Vec::new();
        for a in crate::actions::ALL {
            if matches!(a, Action::CommandPalette) {
                continue;
            }
            #[cfg(not(feature = "settings-ui"))]
            if *a == Action::Settings {
                continue;
            }
            let (title, group, keywords) = a.palette_entry();
            let duplicate = (*a == Action::DuplicateTab).then(|| self.duplicate_available(cx));
            let detail = match duplicate {
                Some(Ok(())) => super::workspace_duplicate::DETAIL,
                Some(Err(reason)) => reason,
                None => group,
            };
            let enabled = match a {
                Action::DuplicateTab => duplicate == Some(Ok(())),
                Action::ReopenTab => !self.ix.closed.is_empty(),
                Action::ToggleLastTab => self.tabs.has_last_tab(),
                Action::WidenPane | Action::NarrowPane | Action::TallerPane | Action::ShorterPane => self.pane_resize_plan(*a).is_some(),
                Action::Copy => self.active_terminal().is_some(),
                _ => true,
            };
            items.push(
                PaletteItem::new(Source::Action, locale.text(title), PaletteCommand::Action(a.id()))
                    .detail(locale.text(detail))
                    .keywords(format!("{title} {keywords} {}", a.id()))
                    .shortcut(self.shortcut_label(&a.id()))
                    .enabled(enabled),
            );
        }
        // Numbered targets have no default chord. Offer only positions present
        // in this split, numbered in the same order as the hotkeys.
        if let Some(tab) = self.tabs.active() {
            let count = tab.panes.leaf_count().min(9);
            if count > 1 {
                for i in 0..count {
                    let action = Action::SelectPane(i);
                    let (title, group, keywords) = action.palette_entry();
                    let number = i + 1;
                    items.push(
                        PaletteItem::new(Source::Action, format!("{} {number}", locale.text(title)),
                            PaletteCommand::Action(action.id()))
                            .detail(locale.text(group))
                            .keywords(format!("{title} {number} {keywords} {}", action.id()))
                            .shortcut(self.shortcut_label(&action.id())),
                    );
                }
            }
        }
        items.extend(self.named_palette_rows(save_layout_target));
        for p in palette_profiles(&self.config) {
            let (kind, detail) = match &p.kind {
                purrminal_config::ProfileKind::Local(o) => {
                    ("local", if o.command.is_empty() { "default shell".to_string() } else { o.command.clone() })
                }
                purrminal_config::ProfileKind::Ssh(o) => {
                    let user = if o.user.is_empty() { String::new() } else { format!("{}@", o.user) };
                    ("ssh", format!("{user}{}{}", o.host, if o.port != 22 && o.port != 0 { format!(":{}", o.port) } else { String::new() }))
                }
                purrminal_config::ProfileKind::Serial(_) => ("serial", String::new()),
                purrminal_config::ProfileKind::Telnet(_) => ("telnet", String::new()),
            };
            let group = p.group.clone().unwrap_or_default();
            items.push(
                PaletteItem::new(Source::Profile, p.name.clone(), PaletteCommand::OpenProfile(p.id.clone()))
                    .detail(format!("{kind} · {detail}"))
                    .keywords(format!("{} {group} {kind}", p.id)),
            );
        }
        let current = PaletteTheme::effective_name(&self.config);
        let mut names: Vec<String> = self.config.appearance.custom_color_schemes.iter().map(|c| c.name.clone()).collect();
        names.extend(purrminal_themes::builtin_schemes().iter().map(|s| s.name.clone()));
        names.dedup();
        for name in names {
            let active = name.eq_ignore_ascii_case(&current);
            items.push(
                PaletteItem::new(Source::Theme, name.clone(), PaletteCommand::ApplyTheme(name.clone()))
                    .detail(if active { locale.text("Current color scheme").to_string() } else { locale.text("Color scheme").to_string() })
                    .keywords("theme colors scheme 配色 主题"),
            );
        }
        let now = crate::recent::now_secs();
        let mut recent_display = Vec::new();
        for e in self.ix.recent.borrow().entries() {
            let Some(p) = self.config.profile(&e.profile_id) else { continue };
            let age = RelativeAge::between(e.at, now);
            // Keep existing fuzzy-search hits and scores (including queries
            // for the old English time detail) independent of UI language.
            if locale != Locale::English {
                recent_display.push((items.len(), locale.palette_recent_age(age)));
            }
            items.push(
                PaletteItem::new(Source::Recent, p.name.clone(), PaletteCommand::OpenProfile(p.id.clone()))
                    .detail(Locale::English.palette_recent_age(age))
                    .keywords(format!("recent history {} 最近", p.id)),
            );
        }
        (items, recent_display)
    }

    pub(super) fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ix.palette_open() {
            self.close_palette(window, cx);
            return;
        }
        let Some(tab) = self.tabs.active() else { return };
        let pane = tab.focused;
        let save_layout_target = (self.named_layouts_available() && matches!(tab.panes, PaneTree::Split { .. }))
            .then(|| (tab.id, tab.name.clone().unwrap_or_default()));
        #[cfg(feature = "settings-ui")]
        self.dismiss_settings();
        self.dismiss_profile_picker();
        self.ix.palette_generation = self.ix.palette_generation.wrapping_add(1);
        self.seed_named_layout_catalog();
        let (items, recent_display) = self.palette_items(save_layout_target.as_ref(), cx);
        let mut model = Palette::new(items).with_recent_display(recent_display);
        model.page = 9;
        self.ix.palette = Some(PaletteOverlay {
            layout_detail_offsets: Self::compact_layout_offsets(model.items()),
            model,
            entry: Entry::default(),
            presence: Presence::enter(Instant::now()),
            pane,
            save_layout_target,
            pressed: None,
            composition_accept_guard: false,
            enter_after_layout_revocation: false,
            theme_before: None,
        });
        self.ix.menu = None;
        self.matcher.reset();
        window.focus(&self.ix.palette_focus);
        self.refresh_named_layouts(window, cx);
        cx.notify();
    }

    /// Dismiss without accepting the selected command, including from the toolbar.
    pub(super) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_palette(None, window, cx);
    }

    fn finish_palette(&mut self, accepted: Option<&PaletteCommand>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.ix.palette.as_mut() else { return };
        let restore = PaletteTheme::take_restore(&self.config, &mut p.theme_before, accepted);
        p.presence.exit(Instant::now());
        if let Some(theme) = restore {
            self.set_color_scheme(theme, cx);
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    fn set_color_scheme(&mut self, theme: PaletteTheme, cx: &mut Context<Self>) {
        let mut config = self.config.clone();
        theme.apply(&mut config);
        self.apply_config(config, cx);
    }

    fn palette_preview_selected(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.ix.palette.as_mut() else { return };
        if let Some(theme) = p.selected_preview(&self.config) {
            self.set_color_scheme(theme, cx);
        }
    }

    fn palette_accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.ix.palette.as_mut() else { return };
        if p.presence.is_exiting() || p.entry.composition.active() || !self.ix.palette_focus.is_focused(window) { return; }
        let Some(cmd) = p.model.accept() else { return };
        if cmd.is_named_layout() && p.composition_accept_guard { return; }
        if (cmd.is_named_layout() || matches!(&cmd, PaletteCommand::Action(id) if id == "duplicate-tab"))
            && !self.tabs.active().is_some_and(|tab| tab.focused == p.pane) { return; }
        self.finish_palette(Some(&cmd), window, cx);
        self.run_palette_command(cmd, window, cx);
    }

    pub(super) fn run_palette_command(&mut self, cmd: PaletteCommand, window: &mut Window, cx: &mut Context<Self>) {
        if cmd.is_named_layout() && self.named_layout_catalog_unavailable() { return; }
        match cmd {
            PaletteCommand::Action(id) => {
                if let Some(action) = Action::from_id(&id) {
                    self.dispatch(action, window, cx);
                }
            }
            PaletteCommand::OpenProfile(id) => {
                if let Some(profile) = self.config.profile(&id).cloned() {
                    self.new_tab(profile, window, cx);
                }
            }
            PaletteCommand::SaveNamedLayout { tab_id, name } => {
                if self.tabs.active().is_some_and(|tab| tab.id == tab_id && tab.name.as_deref() == Some(name.as_str()))
                    && self.can_save_named_layout()
                {
                    self.save_named_layout(&name, window, cx);
                }
            }
            PaletteCommand::OpenNamedLayout(name) => self.open_named_layout(&name, window, cx),
            PaletteCommand::ApplyTheme(name) => {
                self.set_color_scheme(PaletteTheme::selected(&self.config, name.clone()), cx);
                self.toast(
                    format!("{} · {name}", self.tr("Color scheme")),
                    Some(self.tr("Open Settings and Save changes to keep it").to_string()),
                    ToastTone::Accent,
                    cx,
                );
            }
        }
    }

    pub(super) fn palette_key(&mut self, ev: &KeyDownEvent, key: &str, stroke: Option<purrminal_keymap::Keystroke>,
        window: &mut Window, cx: &mut Context<Self>,
    ) {
        let m = ev.keystroke.modifiers;
        let composing = self.ix.palette.as_ref().is_some_and(|p| p.entry.composition.active());
        if composing && !m.control && !m.alt && !m.platform {
            return;
        }
        let Some(p) = self.ix.palette.as_mut() else { return };
        let named = p.model.selected().is_some_and(|item| item.command.is_named_layout());
        if key == "f2" && m.control && !m.platform && !m.shift && !m.alt {
            // Claim the chord even on an empty/unavailable catalog: X11 can
            // pass a repeat as fresh after a background read reveals a row.
            self.named_layout_confirm_guard = true;
            p.pressed = None;
            if named {
                cx.stop_propagation();
                if ev.is_held || composing || std::mem::take(&mut p.composition_accept_guard) { return; }
                self.palette_accept(window, cx);
                return;
            }
        }
        if key == "enter" && (named || p.enter_after_layout_revocation) {
            // Enter belongs to text entry, never to a named layout. Keeping
            // confirmation off Enter also leaves a freshly launched shell's
            // first intentional Return usable on X11.
            p.pressed = None;
            cx.stop_propagation();
            return;
        }
        if !ev.is_held {
            match stroke.map(|stroke| self.matcher.push(stroke)) {
                Some(MatchResult::Action(id)) if Action::from_id(&id) == Some(Action::CommandPalette) => {
                    cx.stop_propagation();
                    self.overlay_transition_keys.insert(key.into());
                    self.close_palette(window, cx);
                    return;
                }
                Some(MatchResult::Pending) if m.control || m.alt || m.platform => {
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }
        if !m.control && !m.platform && !m.alt
            && defer_key_to_platform(cfg!(target_os = "windows"), false, false, key, ev.keystroke.key_char.as_deref())
        {
            return;
        }
        cx.stop_propagation();
        let Some(p) = self.ix.palette.as_mut() else { return };
        p.pressed = None;
        let mut moved = false;
        let mut edited = false;
        let ctrl = m.control || m.platform;
        match key {
            "escape" if !ev.is_held => {
                // Clearing keeps focus here, so only the closing press owns the key
                // until release (a quick second Esc must still close).
                if !p.entry.text().is_empty() {
                    p.entry = Entry::default();
                    p.model.clear();
                    moved = true;
                } else {
                    self.overlay_transition_keys.insert(key.into());
                    self.close_palette(window, cx);
                    return;
                }
            }
            "enter" if !ev.is_held => {
                self.overlay_transition_keys.insert(key.into());
                self.palette_accept(window, cx);
                return;
            }
            "up" => { p.model.bump(-1); moved = true; }
            "down" => { p.model.bump(1); moved = true; }
            "p" if ctrl && !m.shift => { p.model.bump(-1); moved = true; }
            "n" if ctrl && !m.shift => { p.model.bump(1); moved = true; }
            "pageup" => { p.model.page_move(false); moved = true; }
            "pagedown" => { p.model.page_move(true); moved = true; }
            "home" if ctrl => { p.model.home(); moved = true; }
            "end" if ctrl => { p.model.end(); moved = true; }
            "tab" if !ev.is_held => { p.model.cycle_filter(!m.shift); moved = true; }
            "a" if ctrl && !m.shift => { p.entry.select_all(); }
            "v" if ctrl => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    edited = p.entry.insert(&text);
                }
            }
            "backspace" if ctrl => {
                p.entry = Entry::default();
                edited = true;
            }
            "left" | "right" | "home" | "end" if !m.alt => { p.entry.move_to(key, m.shift); }
            "backspace" | "delete" => { edited = p.entry.delete(key == "delete"); }
            _ if !ctrl && !m.alt => {
                edited = ev.keystroke.key_char.as_deref().is_some_and(|s| !s.is_empty() && p.entry.insert(s));
            }
            _ => {}
        }
        if edited {
            let text = p.entry.text().to_owned();
            p.model.set_query(text);
            moved = true;
        }
        if moved {
            // A catalog update, pointer hover or an IME commit (possibly from
            // Return itself) is not evidence of a different physical key.
            if !ev.is_held && !composing { p.enter_after_layout_revocation = false; }
            self.palette_preview_selected(cx);
        }
        cx.notify();
    }

    pub(super) fn palette_text_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.ix.palette.as_mut() {
            p.pressed = None;
            let text = p.entry.text().to_owned();
            if text != p.model.query() {
                p.model.set_query(text);
                self.palette_preview_selected(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn render_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let now = Instant::now();
        let motion = self.ix.motion;
        let p = self.ix.palette.as_mut()?;
        if p.presence.finished(motion, durations::FAST, now) {
            self.ix.palette = None;
            return None;
        }
        let exiting = p.presence.is_exiting();
        let ms = if exiting { durations::FAST } else { durations::BASE };
        let (v, more) = p.presence.sample(motion, ms, now);
        if more {
            window.request_animation_frame();
        }
        let focus = self.ix.palette_focus.clone();
        let ime_focus = focus.clone();
        let entity = cx.entity().downgrade();
        let anchor = canvas(|_, _, _| (), move |mut bounds, _, window, cx| {
            if ime_focus.is_focused(window) && let Some(entity) = entity.upgrade() {
                bounds.size.width = px(1.);
                window.handle_input(&ime_focus, ElementInputHandler::new(bounds, entity), cx);
            }
        }).absolute().top_0().left_0().size_full().into_any_element();
        let locale = Locale::for_config(&self.config);
        let layouts_unavailable = self.named_layout_catalog_unavailable();
        let p = self.ix.palette.as_ref()?;
        let c = crate::design::tk().c;
        let input = if p.entry.text().is_empty() && !p.entry.composition.active() {
            div().relative().flex_1().min_w_0().truncate().text_color(rgb(c.text_faint))
                .child(locale.text("Search commands, profiles, themes…").to_string()).child(anchor)
        } else {
            entry_run_at(&p.entry, c.accent, c.accent_wash, 13., Some(anchor)).flex_1()
        };
        let scope = p.model.scope();
        let counts = p.model.counts();
        let generation = self.ix.palette_generation;
        let composing = p.entry.composition.active();
        // GPUI carries a pending mouse-down across redraws by element ID.
        let namespace: SharedString = format!("palette-{generation}-{}", u8::from(composing)).into();
        let mut chips = div().id(namespace.clone()).flex().flex_row().gap(px(4.)).flex_shrink_0();
        let chip = |label: String, source: Option<Source>, id: ElementId| {
            let active = scope == source;
            let stroke = if active { c.accent } else { c.line_strong };
            dc::text_style(div(), typ::MICRO).id(id).relative().h(px(20.)).px(px(7.)).flex().items_center()
                .bg(rgb(if active { c.accent_wash } else { c.sunken }))
                .text_color(rgb(if active { c.accent } else { c.text_muted }))
                .cursor_pointer()
                .hover(|d| d.text_color(rgb(c.text)))
                .active(|d| d.bg(rgb(c.pressed)))
                .child(dc::caps(label))
                .child(dc::chamfer(Cuts::tab(cut::XS), Some(c.raised), Some(stroke), Some(c.text_faint)))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, _| {
                    if this.ix.palette_generation == generation && let Some(p) = this.ix.palette.as_mut() {
                        p.press_source(source, !composing && this.ix.palette_focus.is_focused(window));
                    }
                }))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if this.ix.palette_generation != generation { return; }
                    let Some(p) = this.ix.palette.as_mut() else { return };
                    if !p.take_source_press(source, event) || composing || !this.ix.palette_focus.is_focused(window) { return; }
                    if let Some(theme) = p.click_source(source, &this.config) {
                        this.set_color_scheme(theme, cx);
                    }
                    cx.notify();
                }))
        };
        chips = chips.child(chip(locale.text("All").to_string(), None, "pal-chip-all".into()));
        for (src, n) in counts {
            chips = chips.child(chip(format!("{} {n}", src.sigil()), Some(src),
                ElementId::NamedInteger("pal-chip".into(), src as u64)));
        }
        let hits = p.model.hits();
        let selected = p.model.selected_index().unwrap_or(0);
        let page = 9usize;
        let start = selected.saturating_sub(page / 2).min(hits.len().saturating_sub(page));
        let mut list = div().flex().flex_col();
        let mut last_source: Option<Source> = None;
        let mut section = 0;
        for (row, hit) in hits.iter().enumerate().skip(start).take(page) {
            let item = &p.model.items()[hit.item];
            let is_sel = row == selected;
            if p.model.query().trim().is_empty() && last_source != Some(item.source) {
                section += 1;
                let n = counts.iter().find(|(s, _)| *s == item.source).map_or(0, |(_, n)| *n);
                list = list.child(div().px(px(12.)).pt(px(8.)).pb(px(4.)).bg(rgb(c.surface))
                    .child(dc::section_header(format!("{section:02}"), locale.text(item.source.label()), format!("{n}"))));
            }
            last_source = Some(item.source);
            let mut title = dc::text_style(div(), typ::BODY).flex().flex_row().min_w_0().overflow_hidden().whitespace_nowrap();
            for (seg, hl) in highlight_runs(&item.title, &hit.title_positions) {
                title = title.child(div().text_color(rgb(if hl { c.accent } else if item.enabled { c.text } else { c.text_faint }))
                    .when(hl, |d| d.font_weight(FontWeight::BOLD)).child(seg));
            }
            let theme_swatch = if let PaletteCommand::ApplyTheme(name) = &item.command {
                self.config.find_color_scheme(name).map(|s| {
                    let col = |rgb_: purrminal_themes::Rgb| rgb(((rgb_.r as u32) << 16) | ((rgb_.g as u32) << 8) | rgb_.b as u32);
                    let mut sw = div().flex().flex_row().border_1().border_color(rgb(c.line)).child(div().w(px(10.)).h(px(12.)).bg(col(s.background)));
                    for k in [1usize, 2, 3, 4, 5, 6] {
                        sw = sw.child(div().w(px(5.)).h(px(12.)).bg(col(s.colors[k])));
                    }
                    sw
                })
            } else {
                None
            };
            let trailing = div().flex().flex_row().items_center().gap(px(8.)).flex_shrink_0()
                .when_some(theme_swatch, |d, sw| d.child(sw))
                .when_some(item.shortcut.clone(), |d, sc| d.child(dc::keys(&sc)));
            let catalog_index = hit.item;
            let row_id = ElementId::NamedInteger(namespace.clone(), catalog_index as u64);
            let mut detail = p.model.display_detail(hit.item);
            if window.viewport_size().width <= px(640.)
                && let Some(&start) = p.layout_detail_offsets.get(&catalog_index)
            { detail = format!("…{} · {detail}", &item.title[start..]); }
            list = list.child(
                dc::list_row_rich(row_id, item.source.sigil().to_string(), title, detail, trailing, is_sel)
                    .when(matches!(item.command, PaletteCommand::OpenNamedLayout(_)), |row|
                        row.tooltip(dc::tooltip_detail(item.detail.clone(),
                            Some("Ctrl+F2"), item.title.clone())))
                    .active(|d| d.bg(rgb(crate::design::tk().c.pressed)))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, _| {
                        if this.ix.palette_generation == generation && this.ix.palette_focus.is_focused(window)
                            && let Some(p) = this.ix.palette.as_mut()
                            && !p.presence.is_exiting()
                            && p.model.hits().get(row).is_some_and(|hit| hit.item == catalog_index)
                        {
                            p.pressed = None;
                            if p.model.items()[catalog_index].command.is_named_layout()
                                && std::mem::take(&mut p.composition_accept_guard) { return; }
                            if !p.entry.composition.active() { p.pressed = Some(PalettePress::Row(row, catalog_index)); }
                        }
                    }))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        if this.ix.palette_generation != generation || !this.ix.palette_focus.is_focused(window) { return; }
                        let Some(p) = this.ix.palette.as_mut() else { return };
                        let pressed = p.pressed.take();
                        if p.presence.is_exiting() || p.entry.composition.active()
                            || p.model.hits().get(row).is_none_or(|hit| hit.item != catalog_index)
                        { return; }
                        let authorized = match ev {
                            ClickEvent::Mouse(_) => pressed == Some(PalettePress::Row(row, catalog_index)),
                            ClickEvent::Keyboard(_) => !p.model.items()[catalog_index].command.is_named_layout(),
                        };
                        if authorized && p.model.select(row) { this.palette_accept(window, cx); }
                    }))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        // Hover selects only while the pointer moves, never while typing.
                        if *hovered && this.ix.palette_generation == generation && let Some(p) = this.ix.palette.as_mut()
                            && !p.presence.is_exiting() && !p.entry.composition.active()
                            && p.model.hits().get(row).is_some_and(|hit| hit.item == catalog_index) && p.model.selected_index() != Some(row) {
                            p.model.select(row);
                            this.palette_preview_selected(cx);
                            cx.notify();
                        }
                    })),
            );
        }
        if hits.is_empty() {
            list = list.child(div().flex().flex_col().items_center().gap(px(4.)).py(px(26.)).bg(rgb(c.surface))
                .child(dc::text_style(div(), typ::BODY).text_color(rgb(c.text_muted)).child(locale.text("No matches").to_string()))
                .child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.text_faint)).child(locale.text("Tab switches the source · Esc clears").to_string())));
        }
        let total = hits.len();
        let hint = |k: &str, label: &str| div().flex().flex_row().items_center().gap(px(5.))
            .child(dc::keys(k)).child(locale.text(label).to_string());
        let accept_key = if p.model.selected().is_none_or(|item| !item.enabled) { None }
            else if p.model.selected().is_some_and(|item| item.command.is_named_layout()) { Some("Ctrl+F2") }
            else if p.enter_after_layout_revocation { None } else { Some("Enter") };
        let footer = dc::text_style(div(), typ::SMALL).flex().flex_row().items_center().justify_between().px(px(12.)).h(px(30.))
            .border_t_1().border_color(rgb(c.line)).bg(rgb(c.sunken)).text_color(rgb(c.text_faint))
            .child(dc::text_style(div(), typ::MICRO).child(format!("{:03} / {:03}", if total == 0 { 0 } else { selected + 1 }, total)))
            .child(div().flex().flex_row().gap(px(12.))
                .child(hint("↑+↓", "select")).when_some(accept_key, |row, k| row.child(hint(k, "run")))
                .child(hint("Tab", "source")).child(hint("Esc", "close")));
        let field = dc::input_frame("pal-input", locale.text("Run"), input, true, false, motion).flex_1();
        // Panel drops 10px and fades; the scrim fades separately. The corner
        // backdrop tracks the scrim so the chamfer reads against the dimmed view.
        let backdrop = crate::design::tokens::mix(c.canvas, c.scrim, 0.55 * v);
        let card = dc::panel(Cuts::diagonal(cut::LG), c.surface, backdrop, elevation::MODAL)
            .w_full().flex().flex_col().overflow_hidden()
            .child(div().h(px(2.)).w(relative(lerp(0.2, 1.0, v))).bg(rgb(c.accent)))
            .child(div().flex().flex_row().items_center().gap(px(10.)).px(px(12.)).py(px(10.)).bg(rgb(c.raised))
                .child(field)
                .child(chips))
            .when(layouts_unavailable, |d| d.child(
                div().w_full().min_w_0().flex_shrink_0().flex().flex_col().whitespace_normal()
                    .border_l_2().border_color(rgb(c.warning)).bg(rgb(c.sunken)).px(px(10.)).py(px(4.))
                    .child(dc::text_style(div(), typ::LABEL).text_color(rgb(c.warning))
                        .child(locale.text("Saved split layouts unavailable")))
                    .child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.text_muted))
                        .child(locale.text("Check the layout files or restore a backup, then reopen the palette.")))
            ))
            .child(list)
            .child(footer);
        let panel = div()
            .id("command-palette")
            .track_focus(&focus)
            .occlude()
            .relative()
            .top(px(lerp(-10., 0., v)))
            .w(px(680.)).max_w(relative(0.92))
            .opacity(v)
            .child(card)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        Some(
            div()
                .id("command-palette-scrim")
                .absolute().top_0().left_0().size_full()
                .flex().flex_col().items_center()
                .pt(px(56.))
                .bg(hsla_a(c.scrim, 0.55 * v))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_palette(window, cx)))
                .child(panel)
                .into_any_element(),
        )
    }

    // ───────────────────────────── context menu ─────────────────────────────

    fn menu_items(&self, menu: &ContextMenu) -> Vec<(MenuCmd, &'static str, Option<String>, bool)> {
        let mut v = Vec::new();
        let sc = |a: Action| self.shortcut_label(&a.id());
        if menu.link.is_some() {
            v.push((MenuCmd::OpenLink, "Open link", Some("Ctrl+Click".to_string()), true));
            v.push((MenuCmd::CopyLink, "Copy link", None, true));
        }
        v.push((MenuCmd::Copy, "Copy", sc(Action::Copy), menu.has_selection));
        v.push((MenuCmd::Paste, "Paste", sc(Action::Paste), true));
        v.push((MenuCmd::SelectAll, "Select all", sc(Action::SelectAll), true));
        v.push((MenuCmd::Find, "Find…", sc(Action::Search), true));
        v.push((MenuCmd::SplitRight, "Split right", sc(Action::SplitRight), true));
        v.push((MenuCmd::SplitDown, "Split down", sc(Action::SplitBottom), true));
        let broadcasting = self.tabs.active().is_some_and(|t| self.ix.broadcast.contains(&t.id));
        v.push((MenuCmd::Broadcast, if broadcasting { "Stop broadcasting" } else { "Broadcast to all panes" }, sc(Action::PaneFocusAll), true));
        let multi = self.tabs.active().is_some_and(|t| t.panes.is_split());
        v.push((MenuCmd::ZoomPane, "Zoom pane", sc(Action::PaneMaximize), multi));
        v.push((MenuCmd::Clear, "Clear scrollback", None, true));
        v.push((MenuCmd::ClosePane, "Close pane", None, true));
        v
    }

    pub(super) fn open_context_menu(&mut self, pane: u64, position: Point<Pixels>, link: Option<String>,
        has_selection: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.ix.palette_open() || self.deck.is_some() || self.profile_picker.is_some() {
            return;
        }
        let menu = ContextMenu { pane, position, link, has_selection, selected: 0, presence: Presence::enter(Instant::now()) };
        let first = self.menu_items(&menu).iter().position(|(_, _, _, e)| *e).unwrap_or(0);
        self.ix.menu = Some(ContextMenu { selected: first, ..menu });
        window.focus(&self.ix.menu_focus);
        cx.notify();
    }

    pub(super) fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(m) = self.ix.menu.as_mut() {
            m.presence.exit(Instant::now());
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    fn run_menu(&mut self, cmd: MenuCmd, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.ix.menu.as_ref() else { return };
        let pane = menu.pane;
        let link = menu.link.clone();
        self.close_menu(window, cx);
        let term = self.terminals.get(&pane).cloned();
        match cmd {
            MenuCmd::Copy => { if let Some(t) = term { t.update(cx, |t, cx| t.copy(cx)); } }
            MenuCmd::Paste => self.dispatch(Action::Paste, window, cx),
            MenuCmd::SelectAll => { if let Some(t) = term { t.update(cx, |t, cx| t.select_all(cx)); } }
            MenuCmd::OpenLink => {
                if let Some(link) = link {
                    let ok = crate::terminal_view::open_link(&link);
                    self.link_toast(link, ok, cx);
                }
            }
            MenuCmd::CopyLink => {
                if let Some(link) = link {
                    let n = link.chars().count();
                    cx.write_to_clipboard(ClipboardItem::new_string(link));
                    self.copied_toast(n, cx);
                }
            }
            MenuCmd::Find => self.dispatch(Action::Search, window, cx),
            MenuCmd::SplitRight => self.dispatch(Action::SplitRight, window, cx),
            MenuCmd::SplitDown => self.dispatch(Action::SplitBottom, window, cx),
            MenuCmd::Broadcast => self.dispatch(Action::PaneFocusAll, window, cx),
            MenuCmd::ZoomPane => self.dispatch(Action::PaneMaximize, window, cx),
            MenuCmd::Clear => self.dispatch(Action::Clear, window, cx),
            MenuCmd::ClosePane => self.close_pane(pane, window, cx),
        }
    }

    pub(super) fn menu_key(&mut self, ev: &KeyDownEvent, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(menu) = self.ix.menu.as_ref() else { return };
        let items = self.menu_items(menu);
        let n = items.len();
        let mut sel = menu.selected;
        match key {
            "escape" if !ev.is_held => {
                self.overlay_transition_keys.insert(key.into());
                self.close_menu(window, cx);
                return;
            }
            "enter" | "space" if !ev.is_held => {
                self.overlay_transition_keys.insert(key.into());
                if let Some((cmd, _, _, true)) = items.get(sel).cloned() {
                    self.run_menu(cmd, window, cx);
                }
                return;
            }
            "up" | "down" => {
                let step = if key == "down" { 1 } else { n - 1 };
                for _ in 0..n {
                    sel = (sel + step) % n;
                    if items[sel].3 { break; }
                }
            }
            "home" => sel = items.iter().position(|i| i.3).unwrap_or(0),
            "end" => sel = items.iter().rposition(|i| i.3).unwrap_or(0),
            _ => return,
        }
        if let Some(m) = self.ix.menu.as_mut() {
            m.selected = sel;
        }
        cx.notify();
    }

    pub(super) fn render_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let now = Instant::now();
        let motion = self.ix.motion;
        let m = self.ix.menu.as_mut()?;
        if m.presence.finished(motion, durations::FAST, now) {
            self.ix.menu = None;
            return None;
        }
        let (v, more) = m.presence.sample(motion, durations::FAST, now);
        if more {
            window.request_animation_frame();
        }
        let m = self.ix.menu.as_ref()?;
        let items = self.menu_items(m);
        let locale = self.locale();
        let mut list = div().flex().flex_col().py(px(4.));
        for (i, (cmd, label, shortcut, enabled)) in items.into_iter().enumerate() {
            if matches!(cmd, MenuCmd::Copy) && m.link.is_some()
                || matches!(cmd, MenuCmd::Find | MenuCmd::SplitRight | MenuCmd::Clear)
            {
                list = list.child(div().h(px(1.)).mx(px(8.)).my(px(4.)).bg(rgb(ix::LINE())));
            }
            let sel = i == m.selected && enabled;
            let danger = matches!(cmd, MenuCmd::ClosePane);
            list = list.child(
                div().id(ElementId::NamedInteger("ctx".into(), i as u64))
                    .relative()
                    .flex().flex_row().items_center().justify_between().gap(px(18.))
                    .h(px(28.)).px(px(12.)).mx(px(4.))
                    .text_color(rgb(if !enabled { ix::TEXT_FAINT() } else if danger { ix::DANGER() } else { ix::TEXT() }))
                    .when(sel, |d| d.bg(rgb(ix::ACCENT_WASH())))
                    .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(rgb(ix::HOVER()))).active(|d| d.bg(rgb(ix::PRESSED()))))
                    .child(div().absolute().left_0().top(px(6.)).bottom(px(6.)).w(px(2.)).when(sel, |d| d.bg(rgb(ix::ACCENT()))))
                    .child(locale.text(label).to_string())
                    .when_some(shortcut, |d, s| d.child(dc::keys(&s).when(!enabled, |k| k.opacity(0.5))))
                    .when(enabled, |d| d.on_click(cx.listener(move |this, _, window, cx| this.run_menu(cmd, window, cx))))
                    .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                        if *h && enabled && let Some(m) = this.ix.menu.as_mut() && m.selected != i {
                            m.selected = i;
                            cx.notify();
                        }
                    })),
            );
        }
        let c = crate::design::tk().c;
        let card = dc::panel(Cuts::diagonal(cut::MD), c.raised, c.canvas, elevation::OVERLAY)
            .min_w(px(240.)).flex().flex_col().overflow_hidden()
            .font_family(UI_FONT).text_size(px(12.5))
            .child(div().h(px(2.)).w(relative(lerp(0.3, 1.0, v))).bg(rgb(c.accent)))
            .when_some(m.link.clone(), |d, link| d.child(dc::text_style(div(), typ::MICRO).px(px(12.)).pt(px(6.)).max_w(px(320.))
                .text_color(rgb(c.signal)).truncate().child(link)))
            .child(list);
        let panel = div()
            .id("context-menu")
            .track_focus(&self.ix.menu_focus)
            .occlude()
            .opacity(v)
            .relative().top(px(lerp(-4., 0., v)))
            .child(card)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        Some(
            deferred(
                div().id("context-menu-backdrop").absolute().top_0().left_0().size_full()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_menu(window, cx)))
                    .on_mouse_down(MouseButton::Right, cx.listener(|this, _, window, cx| this.close_menu(window, cx)))
                    .child(anchored().position(m.position).snap_to_window_with_margin(px(8.)).child(panel)),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    pub(super) fn copied_toast(&mut self, chars: usize, cx: &mut Context<Self>) {
        let title = self.locale().copied_character_count(chars);
        self.toast(title, None, ToastTone::Success, cx);
    }

    pub(super) fn link_toast(&mut self, target: String, ok: bool, cx: &mut Context<Self>) {
        if ok {
            self.toast(self.tr("Opening link").to_string(), Some(target), ToastTone::Accent, cx);
        } else {
            self.toast(self.tr("Could not open link").to_string(), Some(target), ToastTone::Danger, cx);
        }
    }

    // ───────────────────────────── inline rename ─────────────────────────────

    pub(super) fn begin_rename(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) else { return };
        let current = tab.name.clone().unwrap_or_else(|| {
            self.terminals.get(&tab.focused).map(|v| v.read(cx).title.clone()).unwrap_or_default()
        });
        let mut entry = Entry::new(current);
        entry.select_all();
        self.ix.rename = Some(InlineRename { tab_id, entry });
        self.matcher.reset();
        window.focus(&self.ix.rename_focus);
        cx.notify();
    }

    pub(super) fn finish_rename(&mut self, commit: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.schedule_session_save(cx);
        let Some(r) = self.ix.rename.take() else { return };
        if commit && let Some(i) = self.tabs.position(|t| t.id == r.tab_id) && let Some(tab) = self.tabs.get_mut(i) {
            let name = r.entry.text().trim().to_owned();
            tab.name = (!name.is_empty()).then_some(name);
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    pub(super) fn rename_key(&mut self, ev: &KeyDownEvent, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let m = ev.keystroke.modifiers;
        let composing = self.ix.rename.as_ref().is_some_and(|r| r.entry.composition.active());
        if composing && !m.control && !m.alt && !m.platform {
            return;
        }
        if !m.control && !m.platform && !m.alt
            && defer_key_to_platform(cfg!(target_os = "windows"), false, false, key, ev.keystroke.key_char.as_deref())
        {
            return;
        }
        cx.stop_propagation();
        let ctrl = m.control || m.platform;
        match key {
            "escape" if !ev.is_held => {
                self.overlay_transition_keys.insert(key.into());
                self.finish_rename(false, window, cx);
                return;
            }
            "enter" if !ev.is_held => {
                self.overlay_transition_keys.insert(key.into());
                self.finish_rename(true, window, cx);
                return;
            }
            _ => {}
        }
        let Some(r) = self.ix.rename.as_mut() else { return };
        match key {
            "a" if ctrl => r.entry.select_all(),
            "v" if ctrl => {
                if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    r.entry.insert(&text);
                }
            }
            "left" | "right" | "home" | "end" => r.entry.move_to(key, m.shift),
            "backspace" | "delete" => { r.entry.delete(key == "delete"); }
            _ if !ctrl && !m.alt => {
                if let Some(s) = ev.keystroke.key_char.as_deref() && !s.is_empty() {
                    r.entry.insert(s);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn render_rename_field(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(r) = self.ix.rename.as_ref() else { return div().into_any_element() };
        let focus = self.ix.rename_focus.clone();
        let ime_focus = focus.clone();
        let entity = cx.entity().downgrade();
        let anchor = canvas(|_, _, _| (), move |mut bounds, _, window, cx| {
            if ime_focus.is_focused(window) && let Some(entity) = entity.upgrade() {
                bounds.size.width = px(1.);
                window.handle_input(&ime_focus, ElementInputHandler::new(bounds, entity), cx);
            }
        }).absolute().top_0().left_0().size_full().into_any_element();
        div().id("tab-rename").track_focus(&focus)
            .flex_1().min_w_0().px(px(4.)).py(px(1.))
            .bg(rgb(ix::SUNKEN())).border_1().border_color(rgb(ix::ACCENT()))
            .text_color(rgb(ix::TEXT()))
            .child(entry_run_at(&r.entry, ix::ACCENT(), ix::ACCENT_WASH(), 14., Some(anchor)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .into_any_element()
    }

    // ───────────────────────────── tabs ─────────────────────────────

    /// Animated width for tab `id` (slide-in on open).
    pub(super) fn tab_width(&self, id: u64, target: f32, now: Instant, window: &mut Window) -> f32 {
        let Some(born) = self.ix.tab_born.get(&id) else { return target };
        let p = self.ix.motion.progress(*born, durations::BASE, now);
        if p < 1.0 {
            window.request_animation_frame();
        }
        lerp(24., target, ease_out_cubic(p))
    }

    /// Horizontal slide offset after a reorder.
    pub(super) fn tab_offset(&self, id: u64, now: Instant, window: &mut Window) -> f32 {
        let Some((from, since)) = self.ix.tab_shift.get(&id) else { return 0. };
        let p = self.ix.motion.progress(*since, durations::SLOW, now);
        if p < 1.0 {
            window.request_animation_frame();
        }
        lerp(*from, 0., ease_out_back(p).min(1.08))
    }

    /// Record slide offsets for every tab whose index changed.
    pub(super) fn note_tab_moves(&mut self, before: &[u64]) {
        let now = Instant::now();
        let widths: Vec<(u64, f32)> = self.tabs.iter().enumerate()
            .map(|(i, t)| (t.id, if self.tabs.is_pinned(i) { TAB_W_PINNED } else { TAB_W })).collect();
        let x_of = |order: &[u64], id: u64| -> Option<f32> {
            let mut x = 0.;
            for o in order {
                if *o == id { return Some(x); }
                x += widths.iter().find(|(i, _)| i == o).map_or(TAB_W, |w| w.1);
            }
            None
        };
        let after: Vec<u64> = self.tabs.iter().map(|t| t.id).collect();
        for id in &after {
            if let (Some(a), Some(b)) = (x_of(before, *id), x_of(&after, *id)) && (a - b).abs() > 0.5 {
                self.ix.tab_shift.insert(*id, (a - b, now));
            }
        }
    }

    pub(super) fn tab_order(&self) -> Vec<u64> {
        self.tabs.iter().map(|t| t.id).collect()
    }

    pub(super) fn drop_tab_on(&mut self, dragged: u64, target: u64, cx: &mut Context<Self>) {
        self.schedule_session_save(cx);
        self.ix.drag_over = None;
        let Some(from) = self.tabs.position(|t| t.id == dragged) else { return };
        let Some(to) = self.tabs.position(|t| t.id == target) else { return };
        let before = self.tab_order();
        self.tabs.move_to(from, to);
        self.note_tab_moves(&before);
        cx.notify();
    }

    pub(super) fn toggle_pin(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        self.schedule_session_save(cx);
        let Some(i) = self.tabs.position(|t| t.id == tab_id) else { return };
        let before = self.tab_order();
        let pin = !self.tabs.is_pinned(i);
        self.tabs.set_pinned(i, pin);
        self.note_tab_moves(&before);
        self.toast(if pin { self.tr("Tab pinned") } else { self.tr("Tab unpinned") }.to_string(), None, ToastTone::Accent, cx);
        cx.notify();
    }

    /// Clear activity markers for the panes of the active tab.
    pub(super) fn clear_active_activity(&mut self) {
        if self.ix.activity.is_empty() && self.ix.bells.is_empty() { return; }
        if let Some(t) = self.tabs.active() {
            t.panes.for_each_leaf(&mut |id| {
                self.ix.activity.remove(&id);
                self.ix.bells.remove(&id);
            });
        }
    }

    pub(super) fn render_tab_drag_source(&self, tab: Stateful<Div>, i: usize, tab_id: u64, title: &str, side: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let pinned = self.tabs.is_pinned(i);
        let ghost = DraggedTab { tab_id, title: title.to_owned().into(), index: i, pinned, tear: self.ix.tear_hint.clone() };
        let over = self.ix.drag_over == Some(tab_id);
        let weak = cx.entity().downgrade();
        tab.on_drag(ghost, move |d, _, _, cx| {
            let _ = weak.update(cx, |ws, cx| {
                ws.ix.dragging = Some(d.tab_id);
                ws.ix.strip_hint = None;
                ws.ix.tear_hint.set(false);
                cx.notify();
            });
            cx.new(|_| d.clone())
        })
            .drag_over::<DraggedTab>(move |s, d, _, _| {
                if d.tab_id == tab_id { s } else { s.bg(rgb(ix::ACCENT_WASH())) }
            })
            .on_drag_move::<DraggedTab>(cx.listener(move |this, ev: &DragMoveEvent<DraggedTab>, _, cx| {
                this.note_strip_cell(ev.bounds, ev.event.position);
                let inside = ev.bounds.contains(&ev.event.position);
                let dragged = ev.drag(cx).tab_id;
                let next = if inside && dragged != tab_id { Some(tab_id) } else if this.ix.drag_over == Some(tab_id) { None } else { this.ix.drag_over };
                if next != this.ix.drag_over {
                    this.ix.drag_over = next;
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(move |this, d: &DraggedTab, _, cx| this.drop_tab_on(d.tab_id, tab_id, cx)))
            .on_mouse_down(MouseButton::Middle, cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                let Some(index) = this.tabs.position(|t| t.id == tab_id) else { return };
                if this.tabs.is_pinned(index) {
                    this.toast(this.tr("Pinned tabs ignore middle-click · unpin first").to_string(), None, ToastTone::Warning, cx);
                    return;
                }
                this.close_tab(index, window, cx);
            }))
            .when(over && !side, |d| d.border_l_2().border_color(rgb(ix::ACCENT())))
            .when(over && side, |d| d.border_t_2().border_color(rgb(ix::ACCENT())))
    }

    // ───────────────────────────── panes ─────────────────────────────

    pub(super) fn toggle_broadcast(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.active() else { return };
        let id = tab.id;
        let n = tab.panes.leaf_count();
        let on = !self.ix.broadcast.remove(&id);
        if on {
            self.ix.broadcast.insert(id);
        }
        self.sync_broadcast(cx);
        if on {
            self.toast(format!("{} · {n} {}", self.tr("Broadcast on"), self.tr("panes")),
                Some(self.tr("Typing goes to every pane in this tab").to_string()), ToastTone::Warning, cx);
        } else {
            self.toast(self.tr("Broadcast off").to_string(), None, ToastTone::Accent, cx);
        }
        cx.notify();
    }

    /// Push each tab's broadcast flag onto its terminals.
    pub(super) fn sync_broadcast(&mut self, cx: &mut Context<Self>) {
        self.ix.broadcast.retain(|id| self.tabs.iter().any(|t| t.id == *id));
        let mut wanted: Vec<(u64, bool)> = Vec::new();
        for t in self.tabs.iter() {
            let on = self.ix.broadcast.contains(&t.id) && t.panes.is_split();
            t.panes.for_each_leaf(&mut |id| wanted.push((id, on)));
        }
        for (id, on) in wanted {
            if let Some(v) = self.terminals.get(&id) && v.read(cx).broadcast != on {
                v.update(cx, |v, _| v.broadcast = on);
            }
        }
    }

    pub(super) fn mirror_input(&mut self, from: u64, bytes: &[u8], cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.panes.contains(from)) else { return };
        if !self.ix.broadcast.contains(&tab.id) {
            return;
        }
        let peers: Vec<_> = tab.panes.leaves().into_iter().filter(|id| *id != from)
            .filter_map(|id| self.terminals.get(&id).cloned()).collect();
        for v in peers {
            v.update(cx, |v, cx| v.write_broadcast(bytes, cx));
        }
    }

    pub(super) fn flash_focus(&mut self, pane: u64) {
        self.ix.focus_flash = Some((pane, Instant::now()));
    }

    /// Border color for a leaf: focus flash fades from bright accent to the resting accent.
    pub(super) fn pane_border(&self, id: u64, focused: bool, broadcasting: bool, now: Instant, window: &mut Window) -> (u32, f32) {
        let rest = if broadcasting { ix::WARNING() } else if focused { vector::ACCENT() } else { vector::LINE() };
        if let Some((pane, since)) = self.ix.focus_flash && pane == id && focused {
            let p = self.ix.motion.progress(since, durations::SLOW, now);
            if p < 1.0 {
                window.request_animation_frame();
                return (mix(0xffffff, rest, ease_out_cubic(p)), lerp(2., 1., p));
            }
        }
        (rest, 1.)
    }

    pub(super) fn render_pane_badges(&self, window: &mut Window) -> Option<AnyElement> {
        let tab = self.tabs.active()?;
        let split = tab.panes.is_split();
        let broadcasting = self.ix.broadcast.contains(&tab.id) && split;
        let now = Instant::now();
        // The zoom badge is a transient cue (the status bar keeps "MAXIMIZED"):
        // it drops in, holds, then fades away so it never covers output for long.
        const ZOOM_HOLD: Duration = Duration::from_millis(1600);
        let zoom_v = self.ix.zoom_since.and_then(|since| {
            let age = now.saturating_duration_since(since);
            if age >= ZOOM_HOLD + Duration::from_millis(durations::SLOW) {
                return None;
            }
            window.request_animation_frame();
            let enter = ease_out_cubic(self.ix.motion.progress(since, durations::BASE, now));
            let exit = if age > ZOOM_HOLD {
                1. - self.ix.motion.progress(since + ZOOM_HOLD, durations::SLOW, now)
            } else { 1. };
            Some(enter.min(exit))
        });
        let zoomed = tab.maximized && split && zoom_v.is_some();
        if !broadcasting && !zoomed {
            return None;
        }
        let zoom_pos = zoomed.then(|| tab_indicators::pane_positions(&tab.panes, tab.focused, None));
        let mut row = div().absolute().top(px(6.)).right(px(10.)).flex().flex_col().items_end().gap(px(6.));
        if broadcasting {
            row = row.child(div().flex().items_center().gap(px(8.)).px(px(10.)).py(px(3.))
                .bg(hsla_a(0x2a1d08, 0.92)).border_1().border_color(rgb(ix::WARNING()))
                .text_size(px(11.)).text_color(rgb(ix::WARNING()))
                .child(div().w(px(6.)).h(px(6.)).bg(rgb(ix::WARNING())))
                .child(format!("{} · {} {}", self.tr("BROADCAST"),
                    zoom_pos.as_ref().map_or_else(|| tab.panes.leaf_count(), |p| p.count), self.tr("panes")))
                .child(div().text_color(rgb(ix::TEXT_MUTED())).child(self.shortcut_label("pane-focus-all").unwrap_or_default())));
        }
        if let Some(pos) = zoom_pos {
            let v = zoom_v.unwrap_or(1.);
            row = row.child(div().opacity(v).relative().top(px(lerp(-6., 0., v)))
                .flex().items_center().gap(px(8.)).px(px(10.)).py(px(3.))
                .bg(hsla_a(ix::RAISED(), 0.92)).border_1().border_color(rgb(ix::ACCENT()))
                .text_size(px(11.)).text_color(rgb(ix::ACCENT()))
                .child(format!("{} · {}/{}", self.tr("ZOOM"), pos.focused.map_or(1, |i| i + 1), pos.count))
                .child(div().text_color(rgb(ix::TEXT_MUTED())).child(self.shortcut_label("pane-maximize").unwrap_or_default())));
        }
        Some(row.into_any_element())
    }

    // ───────────────────────────── text input routing ─────────────────────────────

    pub(super) fn latch_palette_composition(&mut self, window: &Window) {
        if self.ix.palette_focus.is_focused(window) && let Some(p) = self.ix.palette.as_mut()
            && !p.presence.is_exiting()
        {
            p.pressed = None;
            p.composition_accept_guard = true;
        }
    }

    pub(super) fn ix_entry(&self, window: &Window) -> Option<&Entry> {
        if self.ix.palette_focus.is_focused(window) {
            return self.ix.palette.as_ref().filter(|p| !p.presence.is_exiting()).map(|p| &p.entry);
        }
        if self.ix.rename_focus.is_focused(window) {
            return self.ix.rename.as_ref().map(|r| &r.entry);
        }
        None
    }

    pub(super) fn ix_entry_mut(&mut self, window: &Window) -> Option<&mut Entry> {
        if self.ix.palette_focus.is_focused(window) {
            return self.ix.palette.as_mut().filter(|p| !p.presence.is_exiting()).map(|p| {
                // IME may consume every physical key: mark→unmark can otherwise
                // return to the identical query during a single pointer press.
                p.pressed = None;
                &mut p.entry
            });
        }
        if self.ix.rename_focus.is_focused(window) {
            return self.ix.rename.as_mut().map(|r| &mut r.entry);
        }
        None
    }

    // ───────────────────────────── recent / reopen ─────────────────────────────

    pub(super) fn remember_profile(&mut self, pane: u64, profile: &Profile) {
        self.ix.pane_profiles.insert(pane, profile.clone());
        if self.ix.restoring {
            return;
        }
        let mut recent = self.ix.recent.borrow_mut();
        recent.touch(&profile.id, &profile.name, crate::recent::now_secs());
        if let Some(path) = &self.ix.recent_path
            && let Err(e) = recent.save(path)
        {
            log::warn!("recent hosts {}: {e}", path.display());
        }
    }

    pub(super) fn remember_closed_tab(&mut self, tab: &Tab) {
        // An explicit layout is not a one-profile tab. Reopen only via the
        // named-layout path, which validates the entire template again.
        if !tab.named_template && let Some(profile) = tab.panes.leaves().first().and_then(|id| self.ix.pane_profiles.get(id)).cloned() {
            self.ix.closed.push(profile);
            if self.ix.closed.len() > 10 {
                self.ix.closed.remove(0);
            }
        }
        for id in tab.panes.leaves() {
            self.ix.pane_profiles.remove(&id);
            self.ix.activity.remove(&id);
            self.ix.bells.remove(&id);
        }
        self.ix.broadcast.remove(&tab.id);
        self.ix.tab_born.remove(&tab.id);
        self.ix.tab_shift.remove(&tab.id);
    }

    pub(super) fn reopen_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.ix.closed.pop() else {
            self.toast(self.tr("No closed tabs to reopen").to_string(), None, ToastTone::Warning, cx);
            return;
        };
        let name = profile.name.clone();
        self.new_tab(profile, window, cx);
        self.toast(format!("{} · {name}", self.tr("Reopened")), None, ToastTone::Accent, cx);
    }
}

#[cfg(test)]
mod named_layout_row_tests {
    use super::{Locale, Workspace};

    #[test]
    fn named_layout_row_distinguishes_review_from_launch_in_both_locales() {
        for (locale, review, open) in [
            (Locale::English, "Review mixed split recipe (no launch)", "Open saved split layout"),
            (Locale::SimplifiedChinese, "预览混合分屏模板（不启动会话）", "打开已保存的分屏布局"),
        ] {
            let mixed = Workspace::open_layout_item(locale, "Ops".into(), true);
            let local = Workspace::open_layout_item(locale, "Ops".into(), false);
            assert_eq!(mixed.title, "Ops");
            assert_eq!(mixed.detail, review);
            assert_eq!(local.detail, open);
            assert!(mixed.enabled && local.enabled);
        }
    }
}

#[cfg(test)]
mod palette_profile_tests {
    use super::{Config, Profile, palette_profiles};

    #[test]
    fn palette_profiles_match_unique_id_resolution_in_saved_order() {
        for size in [0, 1, 8, 64, 65, 256] {
            let mut config = Config::default();
            config.profiles.clear();
            for i in 0..size {
                let mut p = Profile::default_local();
                p.id = match i {
                    0 | 4 | 63 => "重复".into(),
                    1 | 64 => "A".into(),
                    2 => "a".into(),
                    3 => String::new(),
                    _ => i.to_string(),
                };
                config.profiles.push(p);
            }
            let expected = config.profiles.iter().filter(|p| config.profile(&p.id).is_some());
            assert!(palette_profiles(&config).eq(expected), "size {size}");
        }
    }
}

#[cfg(test)]
mod palette_theme_tests {
    use super::{Config, Palette, PaletteCommand, PaletteItem, PaletteOverlay, PalettePress, PaletteTheme, Presence, Source};
    use gpui::{ClickEvent, MouseButton, MouseClickEvent};
    use purrminal_config::ColorSchemeMode::{Auto, Dark, Light};

    fn overlay() -> PaletteOverlay {
        PaletteOverlay {
            model: Palette::new(vec![
                PaletteItem::new(Source::Action, "Settings", PaletteCommand::Action("settings".into())),
                PaletteItem::new(Source::Theme, "Dracula", PaletteCommand::ApplyTheme("Dracula".into())),
            ]),
            entry: Default::default(),
            presence: Presence::Shown,
            pane: 1,
            save_layout_target: None,
            pressed: Some(PalettePress::Row(0, 0)),
            composition_accept_guard: true,
            enter_after_layout_revocation: true,
            layout_detail_offsets: Default::default(),
            theme_before: None,
        }
    }

    #[test]
    fn source_chip_requires_a_matching_uninterrupted_left_click() {
        let source = Some(Source::Theme);
        let mut p = overlay();
        let click = ClickEvent::Mouse(MouseClickEvent::default());
        assert!(!p.take_source_press(source, &click));
        for target in [None, source] {
            p.press_source(target, true);
            assert!(p.take_source_press(target, &click));
            assert!(!p.take_source_press(target, &click));
        }
        p.press_source(source, true);
        assert!(!p.take_source_press(None, &click));
        p.press_source(source, true);
        let mut mixed = MouseClickEvent::default();
        mixed.up.button = MouseButton::Right;
        assert!(!p.take_source_press(source, &ClickEvent::Mouse(mixed)));
        assert!(!p.take_source_press(source, &click));
        p.press_source(source, true);
        p.pressed = None;
        assert!(!p.take_source_press(source, &click));
        p.press_source(source, false);
        assert!(!p.take_source_press(source, &click));
        p.entry.composition.mark("你", None);
        p.press_source(source, true);
        p.entry.composition.clear();
        assert!(!p.take_source_press(source, &click));
        assert!(p.composition_accept_guard && p.enter_after_layout_revocation);
    }

    #[test]
    fn source_chip_previews_the_selected_theme_and_restores_on_non_theme_or_empty_results() {
        for mode in [Light, Dark, Auto] {
            let mut config = Config::default();
            config.appearance.color_scheme_mode = mode;
            let original = config.clone();
            let mut p = overlay();
            p.click_source(Some(Source::Theme), &config).unwrap().apply(&mut config);
            assert_eq!(PaletteTheme::effective_name(&config), "Dracula");
            assert!(p.pressed.is_none());
            assert!(p.composition_accept_guard && p.enter_after_layout_revocation);
            assert!(p.click_source(None, &config).is_none());
            assert_eq!(p.model.selected().unwrap().source, Source::Theme);
            p.click_source(Some(Source::Action), &config).unwrap().apply(&mut config);
            assert_eq!(config, original);
            p.click_source(Some(Source::Theme), &config).unwrap().apply(&mut config);
            p.click_source(Some(Source::Recent), &config).unwrap().apply(&mut config);
            assert!(p.model.selected().is_none());
            assert_eq!(config, original);
            p.model.set_query("Dracula");
            p.click_source(None, &config).unwrap().apply(&mut config);
            assert_eq!(PaletteTheme::effective_name(&config), "Dracula");
            p.theme_before.take().unwrap().apply(&mut config);
            assert_eq!(config, original);
        }
    }

    #[test]
    fn source_chip_respects_typed_scope_composition_and_exit() {
        let config = Config::default();
        let mut p = overlay();
        p.model.set_query(">Settings");
        assert!(p.click_source(Some(Source::Theme), &config).is_none());
        assert_eq!(p.model.scope(), Some(Source::Action));
        assert_eq!(p.model.filter(), Some(Source::Theme));
        p.entry.composition.mark("你", None);
        assert!(p.click_source(None, &config).is_none());
        assert_eq!(p.model.filter(), Some(Source::Theme));
        p.entry = Default::default();
        p.presence.exit(std::time::Instant::now());
        assert!(p.click_source(None, &config).is_none());
        assert_eq!(p.model.filter(), Some(Source::Theme));
    }

    #[test]
    fn preview_cancel_and_accept_follow_the_active_slot_without_touching_profile_overrides() {
        for mode in [Dark, Auto, Light] {
            let mut config = Config::default();
            config.appearance.color_scheme_mode = mode;
            config.profiles[0].color_scheme = Some("Solarized Dark".into());
            let original = config.clone();
            let mut before = None;
            let (current, other) = if mode == Light {
                ("Tabby Default Light", "Tabby Default")
            } else {
                ("Tabby Default", "Tabby Default Light")
            };
            assert_eq!(PaletteTheme::effective_name(&config), current);
            for name in [other, "Dracula"] {
                let command = PaletteCommand::ApplyTheme(name.into());
                PaletteTheme::preview(&config, &mut before, Some(&command)).unwrap().apply(&mut config);
                assert_eq!(PaletteTheme::effective_name(&config), name);
                assert_eq!(config.color_scheme_for(Some(&config.profiles[0]), mode != Light).name, "Solarized Dark");
            }
            PaletteTheme::preview(&config, &mut before, None).unwrap().apply(&mut config);
            assert_eq!(config, original);
            assert!(before.is_none());
            PaletteTheme::selected(&config, "Dracula".into()).apply(&mut config);
            let mut expected = original;
            if mode == Light { expected.appearance.light_color_scheme = "Dracula".into(); }
            else { expected.appearance.color_scheme = "Dracula".into(); }
            assert_eq!(config, expected);
        }
    }

    #[test]
    fn dismissing_or_accepting_another_command_restores_the_preview_slot() {
        let theme = PaletteCommand::ApplyTheme("Dracula".into());
        let action = PaletteCommand::Action("settings".into());
        for (accepted, mode, restore) in [
            (None, Light, true),
            (Some(&action), Light, true),
            (Some(&theme), Light, false),
            (Some(&theme), Dark, true),
        ] {
            let mut config = Config::default();
            config.appearance.color_scheme_mode = Light;
            config.appearance.light_color_scheme = "not-installed".into();
            let mut expected = config.clone();
            let mut before = None;
            PaletteTheme::preview(&config, &mut before, Some(&theme)).unwrap().apply(&mut config);
            config.appearance.color_scheme_mode = mode;
            expected.appearance.color_scheme_mode = mode;
            if !restore { expected.appearance.light_color_scheme = "Dracula".into(); }
            if let Some(saved) = PaletteTheme::take_restore(&config, &mut before, accepted) {
                saved.apply(&mut config);
            }
            assert!(before.is_none());
            assert_eq!(config, expected);
        }
    }

    #[test]
    fn cancel_restores_the_raw_light_name_even_if_the_mode_changes() {
        for (raw, shown) in [("  dRaCuLa ", "Dracula"), ("not-installed", "Tabby Default Light")] {
            let mut config = Config::from_toml_str("[appearance]\ncolor_scheme_mode = 'light'").unwrap();
            assert_eq!(PaletteTheme::effective_name(&config), "Tabby Default Light");
            config.appearance.light_color_scheme = raw.into();
            assert_eq!(PaletteTheme::effective_name(&config), shown);
            let mut expected = config.clone();
            let mut before = None;
            let cmd = PaletteCommand::ApplyTheme("Solarized Dark".into());
            PaletteTheme::preview(&config, &mut before, Some(&cmd)).unwrap().apply(&mut config);
            config.appearance.color_scheme_mode = Dark;
            expected.appearance.color_scheme_mode = Dark;
            PaletteTheme::preview(&config, &mut before, Some(&cmd)).unwrap().apply(&mut config);
            assert!(before.is_none());
            assert_eq!(config, expected);
        }
    }
}
