//! A GPUI settings view for purrminal, driven entirely by `purrminal-config`.
//!
//! ```ignore
//! let view = cx.new(|cx| SettingsView::new(config, file, focus, save_state, cx));
//! cx.subscribe(&view, |app, _, ev: &SettingsEvent, cx| match ev {
//!     SettingsEvent::Changed(cfg) => app.apply_config(cfg.clone(), cx),
//!     SettingsEvent::Saved(_) | SettingsEvent::SaveFailed(_) => {}
//! }).detach();
//! ```
//!
//! Sections include Appearance, Terminal, Color scheme, Profiles & connections,
//! Hotkeys, plus a Problems list from
//! `Config::validate()`. Local profile editing keeps a draft separate from
//! live settings and from the config file.

mod font_picker;
mod finder;
mod hotkey_catalog;
mod preview;
mod theme_preview;
mod theme_preview_state;

use crate::{config_file::{ConfigFile, SaveFailure}, import_preview};
use preview::{Activity as PreviewActivity, Error as PreviewError};
use crate::i18n::Locale;
use crate::input::normalize_key;
use crate::line_edit::{entry_run, entry_run_at};
use crate::settings_local_profile::{Draft, DraftProblem, Field};
use crate::terminal_ime::{byte_at_utf16, defer_key_to_platform, valid_range};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::{cell::{Cell, OnceCell}, ops::Range, path::PathBuf, rc::Rc, time::Duration};
use purrminal_config::{CursorMotion, 
    Bell, ColorSchemeMode, Config, CursorShape, Issue, Profile, ProfileKind, Severity, TabsLocation,
    step_font_size, step_scrollback_lines,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Appearance,
    Terminal,
    ColorScheme,
    Profiles,
    Hotkeys,
    Windows,
    Problems,
    Language,
}

impl Section {
    const ALL: [Section; 8] = [
        Section::Appearance,
        Section::Terminal,
        Section::ColorScheme,
        Section::Profiles,
        Section::Hotkeys,
        Section::Windows,
        Section::Problems,
        Section::Language,
    ];
    fn compact_hotkeys(self, width: Pixels) -> bool {
        self == Self::Hotkeys && width < px(840.)
    }

    fn compact_profiles(self, width: Pixels) -> bool {
        self == Self::Profiles && width < px(840.)
    }

    fn narrow_navigation(self, width: Pixels, theme_pack_open: bool) -> bool {
        width < px(500.) && (matches!(self, Self::Hotkeys | Self::Profiles)
            || (self == Self::ColorScheme && theme_pack_open))
    }

    fn scrolls_with_key(self, key: &str, width: Pixels) -> bool {
        match key {
            "pageup" | "pagedown" => self == Self::Problems || self.compact_hotkeys(width),
            "home" | "end" => self == Self::Problems,
            _ => false,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Section::Appearance => "Appearance",
            Section::ColorScheme => "Color scheme",
            Section::Profiles => "Profiles & connections",
            Section::Hotkeys => "Hotkeys",
            Section::Windows => "Windows & session",
            Section::Problems => "Problems",
            Section::Terminal => "Terminal",
            Section::Language => "Language",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsControl {
    Section(usize),
    Language(usize),
    HotkeysSearch,
    ChoosePreview,
    ClearPreview,
    ThemePack,
    Finder,
    Font,
    Save,
}

const LANGUAGES: [(Locale, &str); 2] = [
    (Locale::English, "English"), (Locale::SimplifiedChinese, "简体中文"),
];

fn settings_controls(section: Section, can_save: bool, can_find: bool, has_preview: bool) -> impl DoubleEndedIterator<Item = SettingsControl> {
    (0..Section::ALL.len()).map(SettingsControl::Section)
        .chain((0..if section == Section::Language { LANGUAGES.len() } else { 0 })
            .map(SettingsControl::Language))
        .chain((section == Section::Hotkeys).then_some(SettingsControl::HotkeysSearch))
        .chain((section == Section::Appearance).then_some(SettingsControl::Font))
        .chain((section == Section::ColorScheme && cfg!(target_os = "linux")).then_some(SettingsControl::ThemePack))
        .chain((section == Section::Profiles).then_some(SettingsControl::ChoosePreview))
        .chain((section == Section::Profiles && has_preview).then_some(SettingsControl::ClearPreview))
        .chain(can_save.then_some(SettingsControl::Save))
        .chain(can_find.then_some(SettingsControl::Finder))
}

fn step_settings_focus(section: Section, can_save: bool, can_find: bool, has_preview: bool, focused: Option<SettingsControl>, back: bool) -> SettingsControl {
    fn step(mut ordered: impl Iterator<Item = SettingsControl>, focused: Option<SettingsControl>) -> SettingsControl {
        let first = ordered.next().expect("settings has section controls");
        match focused {
            Some(here) if here == first => ordered.next().unwrap_or(first),
            Some(here) => ordered.skip_while(|control| *control != here).nth(1).unwrap_or(first),
            None => first,
        }
    }
    let ordered = settings_controls(section, can_save, can_find, has_preview);
    if back { step(ordered.rev(), focused) } else { step(ordered, focused) }
}

#[derive(Clone, Debug)]
pub enum SettingsEvent {
    /// Emitted after every edit so the app can apply it live.
    Changed(Config),
    Saved(PathBuf),
    SaveFailed(SaveFailure),
}

/// Outcome of the last settings action in this workspace, not a disk freshness check.
#[derive(Clone, Copy, Default)]
pub(crate) enum SaveIndicator {
    #[default]
    Neutral,
    Edited,
    Succeeded,
    Failed(SaveFailure),
}

/// Only move a short form when the active field is clipped. If the labeled
/// row itself cannot fit, its input is at the bottom, below the label/error.
fn draft_reveal_y(view: Range<Pixels>, row: Range<Pixels>, y: Pixels, max: Pixels) -> Option<Pixels> {
    if max <= px(0.) || view.start >= view.end || row.start >= row.end { return None; }
    // Independent pixel rounding of the scissor and a fractional row can
    // leave its last border clipped when their layout edges are identical.
    let inset = px(2.).min((view.end - view.start) / 4.);
    let view = view.start + inset..view.end - inset;
    let next = if row.end - row.start > view.end - view.start || row.end + y > view.end {
        view.end - row.end
    } else if row.start + y < view.start {
        view.start - row.start
    } else {
        return None;
    }.clamp(-max, px(0.));
    (next != y).then_some(next)
}

pub struct SettingsView {
    config: Config,
    issues: OnceCell<Vec<Issue>>,
    hotkey_catalog: hotkey_catalog::Cache,
    file: ConfigFile,
    section: Section,
    save_state: Rc<Cell<SaveIndicator>>,
    status: Option<String>,
    nav_scroll: ScrollHandle,
    language_scroll: ScrollHandle,
    hotkeys_scroll: ScrollHandle,
    reveal_control: bool,
    nav_focus: [FocusHandle; Section::ALL.len()],
    language_focus: [FocusHandle; LANGUAGES.len()],
    save_focus: FocusHandle,
    appearance_scroll: ScrollHandle,
    font_scroll: ScrollHandle,
    font_focus: FocusHandle,
    font_apply_focus: FocusHandle,
    font_cancel_focus: FocusHandle,
    font_catalog: OnceCell<font_picker::Catalog>,
    font_picker: Option<font_picker::Picker>,
    finder: Option<finder::Finder>,
    finder_input: FocusHandle,
    finder_button: FocusHandle,
    finder_scroll: ScrollHandle,
    scheme_scroll: ScrollHandle,
    theme_pack: theme_preview_state::State,
    theme_pack_focus: FocusHandle,
    theme_pack_scroll: ScrollHandle,
    problems_scroll: ScrollHandle,
    preview: preview::State,
    preview_focus: [FocusHandle; 2],
    profiles_scroll: ScrollHandle,
    local_draft: Option<Draft>,
    local_scroll: ScrollHandle,
    reveal_local: bool,
    settings_focus: FocusHandle,
    name_focus: FocusHandle,
    program_focus: FocusHandle,
    /// Keybinding editor: the action being recorded, if any.
    recording: Option<Recording>,
    /// Idle timer IDs stay unique across recordings in this Settings view.
    next_sequence_token: u64,
    /// The action whose binding just changed (row flash).
    rebound: Option<String>,
    /// Keybinding editor: which rows are listed.
    filter: crate::keybind_edit::Filter,
    /// Keybinding editor: the search box.
    hk_search: crate::line_edit::Entry,
    search_focus: FocusHandle,
    /// Why the last recorded chord was refused (dropdown hotkey recorder).
    rec_error: Option<&'static str>,
}

/// `Recording::action` for the dropdown hotkey recorder (Windows section).
const QUAKE_REC: &str = "@dropdown-hotkey";

/// A keybinding being recorded. `captured` waits for a decision only when
/// it clashes with another action; a clean chord is applied at once.
struct Recording {
    action: String,
    captured: Option<purrminal_keymap::KeySequence>,
    clashes: Vec<crate::keybind_edit::Clash>,
    /// Multi-press mode: presses pile up until Done, the limit, or a pause.
    sequence: bool,
    strokes: crate::keybind_edit::Strokes,
    /// The only press allowed to finish this sequence, if one is pending.
    sequence_token: Option<u64>,
}

impl Recording {
    fn new(action: &str, sequence: bool) -> Self {
        Self {
            action: action.to_string(),
            captured: None,
            clashes: Vec::new(),
            sequence,
            strokes: Default::default(),
            sequence_token: None,
        }
    }

    fn push_sequence_stroke(&mut self, next_token: &mut u64, chord: &str) -> u64 {
        self.strokes.push(chord);
        let token = *next_token;
        *next_token = next_token.wrapping_add(1);
        self.sequence_token = Some(token);
        token
    }

    fn take_sequence(&mut self, token: u64) -> Option<purrminal_keymap::KeySequence> {
        if self.captured.is_some() || self.sequence_token != Some(token) {
            return None;
        }
        let sequence = self.strokes.sequence()?;
        self.sequence_token = None;
        Some(sequence)
    }
}

/// Plain facts about the editor, for `PURRMINAL_UI_PROBE` scripted checks.
pub struct SettingsProbe {
    pub filter: &'static str,
    pub search: String,
    /// Rows the keybinding list shows right now.
    pub listed: usize,
    /// Presses captured so far in a sequence recording.
    pub strokes: usize,
    pub restore_session: bool,
    pub smooth_scroll: bool,
    pub quake_hotkey: String,
    pub rec_error: bool,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

// Tabby-like dark chrome.
#[allow(non_snake_case)]
fn BG() -> u32 { crate::design::tk().c.surface }
#[allow(non_snake_case)]
fn PANEL() -> u32 { crate::design::tk().c.raised }
#[allow(non_snake_case)]
fn ROW() -> u32 { crate::design::tk().c.hover }
#[allow(non_snake_case)]
fn ACCENT() -> u32 { crate::design::tk().c.accent }
#[allow(non_snake_case)]
fn TEXT() -> u32 { crate::design::tk().c.text }
// One frame-local index; never retained across config changes.
struct ProfileRows<'a> {
    by_group: std::collections::HashMap<Option<&'a str>, Vec<&'a Profile>>,
    duplicate: std::collections::HashSet<&'a str>,
}

impl<'a> ProfileRows<'a> {
    fn new(profiles: &'a [Profile]) -> Self {
        let mut rows = Self { by_group: Default::default(), duplicate: Default::default() };
        let mut seen = std::collections::HashSet::new();
        for profile in profiles {
            rows.by_group.entry(profile.group.as_deref()).or_default().push(profile);
            if !seen.insert(profile.id.as_str()) {
                rows.duplicate.insert(profile.id.as_str());
            }
        }
        rows
    }

    fn take_group(&mut self, id: Option<&'a str>) -> Vec<&'a Profile> {
        let mut profiles = self.by_group.remove(&id).unwrap_or_default();
        // Stable: equal weights/names retain saved order, just like Config.
        profiles.sort_by(|a, b| a.weight.cmp(&b.weight).then_with(|| a.name.cmp(&b.name)));
        profiles
    }

    fn conflicting(&self, id: &str) -> bool {
        self.duplicate.contains(id)
    }
}

#[allow(non_snake_case)]
fn DIM() -> u32 { crate::design::tk().c.text_muted }
#[allow(non_snake_case)]
fn WARN() -> u32 { crate::design::tk().c.warning }
#[allow(non_snake_case)]
fn ERR() -> u32 { crate::design::tk().c.danger }

impl SettingsView {
    pub(crate) fn new(
        config: Config, file: ConfigFile, settings_focus: FocusHandle,
        save_state: Rc<Cell<SaveIndicator>>, cx: &mut Context<Self>,
    ) -> Self {
        Self {
            config,
            issues: OnceCell::new(),
            hotkey_catalog: Default::default(),
            file,
            section: Section::Appearance,
            save_state,
            status: None,
            nav_scroll: ScrollHandle::new(),
            language_scroll: ScrollHandle::new(),
            hotkeys_scroll: ScrollHandle::new(),
            reveal_control: false,
            nav_focus: std::array::from_fn(|_| cx.focus_handle()),
            language_focus: std::array::from_fn(|_| cx.focus_handle()),
            save_focus: cx.focus_handle(),
            appearance_scroll: ScrollHandle::new(),
            font_scroll: ScrollHandle::new(),
            font_focus: cx.focus_handle(),
            font_apply_focus: cx.focus_handle(),
            font_cancel_focus: cx.focus_handle(),
            font_catalog: OnceCell::new(),
            font_picker: None,
            finder: None,
            finder_input: cx.focus_handle(),
            finder_button: cx.focus_handle(),
            finder_scroll: ScrollHandle::new(),
            scheme_scroll: ScrollHandle::new(),
            theme_pack: Default::default(),
            theme_pack_focus: cx.focus_handle(),
            theme_pack_scroll: ScrollHandle::new(),
            problems_scroll: ScrollHandle::new(),
            preview: preview::State::default(),
            preview_focus: std::array::from_fn(|_| cx.focus_handle()),
            profiles_scroll: ScrollHandle::new(),
            local_draft: None,
            local_scroll: ScrollHandle::new(),
            reveal_local: false,
            settings_focus,
            name_focus: cx.focus_handle(),
            program_focus: cx.focus_handle(),
            recording: None,
            next_sequence_token: 0,
            rebound: None,
            filter: Default::default(),
            hk_search: Default::default(),
            search_focus: cx.focus_handle(),
            rec_error: None,
        }
    }

    fn motion(&self) -> crate::motion::Motion { crate::motion::Motion::for_config(&self.config) }

    fn tr<'a>(&self, text: &'a str) -> &'a str {
        Locale::for_config(&self.config).text(text)
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn editing_local_profile(&self) -> bool { self.local_draft.is_some() }

    pub fn choosing_font(&self) -> bool { self.font_picker.is_some() }

    pub fn section_label(&self) -> &'static str { self.section.label() }

    /// Actions the captured (undecided) binding clashes with.
    pub fn pending_clashes(&self) -> Vec<String> {
        self.recording.as_ref().map(|r| r.clashes.iter().map(|c| c.action.clone()).collect()).unwrap_or_default()
    }

    /// The keybinding (or dropdown hotkey) recorder is capturing keys; route
    /// raw key presses here.
    pub fn recording_hotkey(&self) -> bool {
        self.recording.as_ref().is_some_and(|r| r.captured.is_none())
    }

    /// Current dropdown hotkey, as shown (for scripted checks).
    pub fn quake_hotkey(&self) -> String {
        self.config.appearance.quake_hotkey.clone().unwrap_or_default()
    }

    pub fn probe_state(&self) -> SettingsProbe {
        let matches = self.hotkey_catalog.get(&self.config).select(self.filter, self.hk_search.text());
        SettingsProbe {
            filter: self.filter.name(),
            search: self.hk_search.text().to_string(),
            listed: matches.count(self.filter),
            strokes: self.recording.as_ref().map_or(0, |r| r.strokes.len()),
            restore_session: crate::session_restore::configured(&self.config),
            smooth_scroll: self.config.appearance.smooth_scroll,
            quake_hotkey: self.quake_hotkey(),
            rec_error: self.rec_error.is_some(),
        }
    }

    pub(crate) fn on_record_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        use crate::keybind_edit::{Capture, capture};
        cx.stop_propagation();
        if ev.is_held {
            return;
        }
        let m = ev.keystroke.modifiers;
        let key = normalize_key(&ev.keystroke.key);
        match capture(m.control, m.alt, m.shift, m.platform, &key) {
            Capture::Wait => {}
            Capture::Cancel => {
                self.recording = None;
                self.rec_error = None;
                cx.notify();
            }
            Capture::Chord(text) => {
                let Some(rec) = self.recording.as_mut() else { return };
                if rec.action == QUAKE_REC {
                    return self.finish_quake_record(text, cx);
                }
                if rec.sequence {
                    let token = rec.push_sequence_stroke(&mut self.next_sequence_token, &text);
                    if rec.strokes.len() >= crate::keybind_edit::MAX_STROKES {
                        return self.finish_sequence(token, cx);
                    }
                    // A pause after a press ends the sequence.
                    let timer = cx.background_executor().timer(Duration::from_millis(1500));
                    cx.spawn(async move |this, cx| {
                        timer.await;
                        let _ = this.update(cx, |t, cx| t.finish_sequence(token, cx));
                    })
                    .detach();
                    cx.notify();
                    return;
                }
                if let Ok(seq) = purrminal_keymap::KeySequence::parse(&text) {
                    self.propose(seq, cx);
                }
            }
        }
    }

    /// The idle timer or Done button: the pressed keys are the new sequence.
    fn finish_sequence(&mut self, token: u64, cx: &mut Context<Self>) {
        if let Some(seq) = self.recording.as_mut().and_then(|rec| rec.take_sequence(token)) {
            self.propose(seq, cx);
        }
    }

    /// Apply a recorded binding, or hold it for a decision when it clashes.
    fn propose(&mut self, seq: purrminal_keymap::KeySequence, cx: &mut Context<Self>) {
        let km = crate::actions::editor_keymap(&self.config);
        let Some(rec) = self.recording.as_mut() else { return };
        let clashes = crate::keybind_edit::clashes(&km, &rec.action, &seq);
        if clashes.is_empty() {
            let action = rec.action.clone();
            self.recording = None;
            self.bind_hotkey(&action, &seq, false, cx);
        } else {
            rec.captured = Some(seq);
            rec.clashes = clashes;
            cx.notify();
        }
    }

    fn finish_quake_record(&mut self, chord: String, cx: &mut Context<Self>) {
        if !crate::global_hotkey::is_safe(&chord) {
            // Keep recording: a bare letter would be stolen from every app.
            self.rec_error = Some("Use a function key, or add Ctrl, Alt or Super");
            cx.notify();
            return;
        }
        self.recording = None;
        self.rec_error = None;
        self.edit(cx, move |c| c.appearance.quake_hotkey = Some(chord));
    }

    /// Assign `seq` to `action`; `take` also removes it from clashing actions.
    fn bind_hotkey(&mut self, action: &str, seq: &purrminal_keymap::KeySequence, take: bool, cx: &mut Context<Self>) {
        let km = crate::actions::editor_keymap(&self.config);
        let losers: Vec<String> = if take {
            crate::keybind_edit::clashes(&km, action, seq).into_iter().map(|c| c.action).collect()
        } else {
            Vec::new()
        };
        let (action, seq) = (action.to_string(), seq.clone());
        self.rebound = Some(action.clone());
        self.edit(cx, move |c| {
            for other in &losers {
                crate::keybind_edit::unbind(&mut c.hotkeys, &km, other, &seq);
            }
            crate::keybind_edit::assign(&mut c.hotkeys, &action, &seq);
        });
    }

    fn start_recording(&mut self, action: &str, sequence: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.recording = Some(Recording::new(action, sequence));
        self.rebound = None;
        self.rec_error = None;
        // The recorder owns the keyboard; leave the search box.
        window.focus(&self.settings_focus);
        cx.notify();
    }

    // Shared caret/marked-run anchor for both native text inputs.
    fn search_content(&self, entry: &crate::line_edit::Entry, focus: &FocusHandle,
        placeholder: &'static str, compact: bool, window: &Window, cx: &Context<Self>,
    ) -> Div {
        let c = crate::design::tk().c;
        let placeholder = self.tr(placeholder);
        if focus.is_focused(window) {
            let ime_focus = focus.clone();
            let ime_entity = cx.entity().downgrade();
            // Share the laid-out caret or marked-run boundary. A frame-relative
            // offset cannot follow the insertion point or localized label.
            let anchor = canvas(|_, _, _| (), move |mut bounds, _, window, cx| {
                if ime_focus.is_focused(window) && let Some(entity) = ime_entity.upgrade() {
                    bounds.size.width = px(1.);
                    window.handle_input(&ime_focus, ElementInputHandler::new(bounds, entity), cx);
                }
            }).absolute().top_0().left_0().size_full().into_any_element();
            let run = entry_run_at(entry, ACCENT(), c.accent_wash, 15., Some(anchor));
            if entry.text().is_empty() && !entry.composition.active() {
                div().flex().items_center().child(run)
                    .child(div().ml_2().text_color(rgb(c.text_faint))
                        .when(compact, |placeholder| placeholder.min_w_0().truncate()).child(placeholder))
            } else {
                run
            }
        } else if entry.text().is_empty() && !entry.composition.active() {
            div().text_color(rgb(c.text_faint))
                .when(compact, |placeholder| placeholder.truncate()).child(placeholder)
        } else {
            div().truncate().child(entry.text().to_owned())
        }
    }

    // ── keybinding search box ──

    pub fn search_has_focus(&self, window: &Window) -> bool {
        self.section == Section::Hotkeys && self.search_focus.is_focused(window)
    }

    /// Keys typed into the search box. Returns false for keys it does not use
    /// (shortcuts, Tab, Enter...), which the workspace then handles normally.
    pub(crate) fn on_search_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let key = normalize_key(&ev.keystroke.key);
        let m = ev.keystroke.modifiers;
        if self.hk_search.composition.active() && !m.control && !m.platform && !m.alt {
            return true; // The platform owns the pending IME candidate.
        }
        let chorded = m.control || m.platform || m.alt;
        if chorded {
            match key.as_str() {
                "a" if (m.control || m.platform) && !m.alt && !m.shift => self.hk_search.select_all(),
                "v" if (m.control || m.platform) && !m.alt && !m.shift => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text())
                        && self.hk_search.insert(text.lines().next().unwrap_or(""))
                    {
                        self.search_changed(cx);
                    }
                }
                _ => return false,
            }
            self.reveal_compact_find(window);
            cx.stop_propagation();
            cx.notify();
            return true;
        }
        // Pass navigation keys to the workspace matcher even if a backend
        // supplies a character. A live preedit already claimed its keys above.
        if key == "tab" || (!m.modified() && self.section.scrolls_with_key(&key, window.viewport_size().width)) {
            return false;
        }
        if defer_key_to_platform(cfg!(target_os = "windows"), false, false, &key, ev.keystroke.key_char.as_deref()) {
            return true;
        }
        match key.as_str() {
            "escape" => {
                cx.stop_propagation();
                if !self.hk_search.text().is_empty() {
                    self.hk_search = Default::default();
                    self.reveal_compact_find(window);
                    self.search_changed(cx);
                } else {
                    window.focus(&self.settings_focus);
                }
                cx.notify();
                return true;
            }
            "left" | "right" | "home" | "end" => self.hk_search.move_to(&key, m.shift),
            "backspace" | "delete" => {
                if self.hk_search.delete(key == "delete") {
                    self.search_changed(cx);
                }
            }
            _ => match ev.keystroke.key_char.as_deref() {
                Some(text) if !text.is_empty() => {
                    if self.hk_search.insert(text) {
                        self.search_changed(cx);
                    }
                }
                _ => return false,
            },
        }
        self.reveal_compact_find(window);
        cx.stop_propagation();
        cx.notify();
        true
    }

    // Keep Find focused while its results are paged. A later edit (including
    // an IME callback) must reveal the field again, not edit it offscreen.
    fn reveal_compact_find(&self, window: &Window) {
        if self.section.compact_hotkeys(window.viewport_size().width) && self.hotkeys_scroll.offset().y < px(0.) {
            self.hotkeys_scroll.scroll_to_top_of_item(0);
        }
    }

    fn search_changed(&mut self, cx: &mut Context<Self>) {
        self.rebound = None;
        cx.notify();
    }

    fn can_save(&self) -> bool {
        self.local_draft.is_none() && self.file.save_blocker().is_none()
    }

    fn control_focus(&self, control: SettingsControl) -> &FocusHandle {
        match control {
            SettingsControl::Section(index) => &self.nav_focus[index],
            SettingsControl::Language(index) => &self.language_focus[index],
            SettingsControl::HotkeysSearch => &self.search_focus,
            SettingsControl::ChoosePreview => &self.preview_focus[0],
            SettingsControl::ClearPreview => &self.preview_focus[1],
            SettingsControl::Finder => &self.finder_button,
            SettingsControl::Font => &self.font_focus,
            SettingsControl::ThemePack => &self.theme_pack_focus,
            SettingsControl::Save => &self.save_focus,
        }
    }

    fn focused_control(&self, window: &Window) -> Option<SettingsControl> {
        settings_controls(self.section, self.can_save(), self.can_find_section(), self.preview.can_clear())
            .find(|control| self.control_focus(*control).is_focused(window))
    }

    pub(crate) fn on_control_key(&mut self, key: &str, shift: bool, held: bool,
        window: &mut Window, cx: &mut Context<Self>,
    ) -> bool {
        let focused = self.focused_control(window);
        if key == "tab" {
            if !held {
                let next = step_settings_focus(self.section, self.can_save(), self.can_find_section(), self.preview.can_clear(), focused, shift);
                window.focus(self.control_focus(next));
                self.reveal_control = true;
                cx.notify();
            }
            return true;
        }
        if !shift && matches!(key, "enter" | "space")
            && let Some(control) = focused.filter(|control| *control != SettingsControl::HotkeysSearch)
        {
            if !held {
                self.activate_control(control, window, cx);
                self.reveal_control = true;
                cx.notify();
            }
            return true;
        }
        false
    }

    // Mouse and keyboard share the same edit, save and section handlers.
    fn activate_control(&mut self, control: SettingsControl, window: &mut Window, cx: &mut Context<Self>) {
        match control {
            SettingsControl::Section(index) => self.set_section(Section::ALL[index], cx),
            SettingsControl::Finder => self.open_finder(window, cx),
            SettingsControl::Language(index) if self.section == Section::Language => {
                let (locale, _) = LANGUAGES[index];
                if locale != Locale::for_config(&self.config) {
                    self.edit(cx, |config| config.appearance.language = Some(locale.tag().into()));
                }
            }
            SettingsControl::ChoosePreview if self.section == Section::Profiles => self.choose_preview_file(cx),
            SettingsControl::ClearPreview if self.section == Section::Profiles && self.preview.can_clear() => {
                self.clear_preview(cx);
                // This button disappears. Keep the next keyboard action in the preview.
                window.focus(self.control_focus(SettingsControl::ChoosePreview));
                self.reveal_control = true;
            }
            SettingsControl::ThemePack if self.section == Section::ColorScheme && cfg!(target_os = "linux") => {
                window.focus(&self.theme_pack_focus);
                if !self.dismiss_theme_pack(window, cx) { self.choose_theme_pack(cx); }
            }
            SettingsControl::Font if self.section == Section::Appearance => self.open_font_picker(window, cx),
            SettingsControl::Save if self.can_save() => self.save(cx),
            _ => {}
        }
    }

    fn track_control(&self, control: SettingsControl, button: Stateful<Div>, window: &Window) -> Stateful<Div> {
        // Keep layout and hitbox unchanged. The focus outline is 2 px,
        // independent of selected section/locale paint underneath.
        button.track_focus(self.control_focus(control)).relative()
            .when(self.control_focus(control).is_focused(window), |button| {
                button.child(div().absolute().size_full().top_0().left_0()
                    .rounded_sm().border_2().border_color(rgb(ACCENT())))
            })
    }

    pub fn set_section(&mut self, s: Section, cx: &mut Context<Self>) {
        if self.local_draft.is_some() { return; }
        if s != Section::ColorScheme { self.theme_pack.dismiss(); }
        if self.section == Section::Profiles && s != Section::Profiles {
            self.clear_preview(cx);
        }
        if s == Section::Problems && self.section != Section::Problems {
            self.problems_scroll = ScrollHandle::new();
        }
        self.section = s;
        self.recording = None;
        self.rec_error = None;
        cx.notify();
    }

    fn issues(&self) -> &[Issue] {
        self.issues.get_or_init(|| self.config.validate())
    }

    fn config_changed(&mut self, cx: &mut Context<Self>) {
        self.issues.take();
        self.hotkey_catalog.invalidate();
        self.save_state.set(SaveIndicator::Edited);
        self.status = None;
        cx.emit(SettingsEvent::Changed(self.config.clone()));
    }

    fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Config)) {
        f(&mut self.config);
        self.config_changed(cx);
        cx.notify();
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if self.local_draft.is_some() { return; }
        match self.file.save(&self.config) {
            Ok(path) => {
                self.save_state.set(SaveIndicator::Succeeded);
                self.status = Some(format!("{} {}", self.tr("Saved to"), path.display()));
                cx.emit(SettingsEvent::Saved(path));
            }
            Err(e) => {
                self.save_state.set(SaveIndicator::Failed(e));
                self.status = None;
                cx.emit(SettingsEvent::SaveFailed(e));
            }
        }
        cx.notify();
    }

    fn clear_preview(&mut self, cx: &mut Context<Self>) {
        self.preview.clear();
        cx.notify();
    }

    fn choose_preview_file(&mut self, cx: &mut Context<Self>) {
        if self.preview.activity.is_some() {
            return;
        }
        let ticket = self.preview.start(PreviewActivity::Choosing);
        cx.notify();
        let selected = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.tr("Choose a Tabby YAML configuration").into()),
        });
        cx.spawn(async move |weak, cx| {
            let result = selected.await;
            let _ = weak.update(cx, |view, cx| {
                if !view.preview.pending(ticket) {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => view.set_preview_paths(&paths, cx),
                    Ok(Ok(_)) => {
                        view.preview.finish(ticket, None);
                        cx.notify();
                    }
                    _ => {
                        view.preview.finish(ticket, Some(Err(PreviewError::ChooseFile)));
                        cx.notify();
                    }
                }
            });
        }).detach();
    }

    fn set_preview_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let ticket = self.preview.start(PreviewActivity::Reading);
        cx.notify();
        let [path] = paths else {
            self.preview.finish(ticket, Some(Err(PreviewError::MultipleFiles)));
            return;
        };
        let path = path.clone();
        let read = cx.background_executor().spawn(async move { import_preview::read_preview(&path) });
        cx.spawn(async move |weak, cx| {
            let result = read.await;
            let _ = weak.update(cx, |view, cx| {
                if view.preview.finish(ticket, Some(result.map_err(PreviewError::Read))) {
                    cx.notify();
                }
            });
        }).detach();
    }

    fn entry_focus(&self, field: Field) -> &FocusHandle {
        match field { Field::Name => &self.name_focus, Field::Program => &self.program_focus }
    }

    fn open_local_draft(&mut self, id: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if self.file.save_blocker().is_some() || self.local_draft.is_some() { return; }
        let target = if let Some(id) = id {
            let Some(p) = self.config.profile(id).filter(|p| matches!(p.kind, ProfileKind::Local(_)))
            else { return; };
            Some(p)
        } else { None };
        let mut draft = Draft::new(target);
        draft.name.select_all();
        self.local_draft = Some(draft);
        self.local_scroll = ScrollHandle::new();
        self.reveal_local = true;
        window.focus(&self.name_focus);
        cx.notify();
    }

    fn focus_local_field(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.local_draft else { return; };
        if field == Field::Program && !draft.adding() { return; }
        if field != draft.active {
            draft.entry_mut().composition.clear();
            draft.active = field;
        }
        self.reveal_local = true;
        window.focus(self.entry_focus(field));
        cx.notify();
    }

    fn cancel_local_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.local_draft = None;
        window.focus(&self.settings_focus);
        cx.notify();
    }

    fn apply_local_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.local_draft else { return; };
        match draft.apply(&mut self.config) {
            Ok(changed) => {
                if changed {
                    self.config_changed(cx);
                }
                self.cancel_local_draft(window, cx);
            }
            Err(message) => {
                draft.problem = Some(message);
                let field = match message {
                    DraftProblem::InvalidName => Field::Name,
                    DraftProblem::InvalidProgram => Field::Program,
                    DraftProblem::PendingInput | DraftProblem::UnavailableTarget => draft.active,
                };
                self.focus_local_field(field, window, cx);
            }
        }
    }

    pub(crate) fn on_local_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = normalize_key(&ev.keystroke.key);
        let m = ev.keystroke.modifiers;
        if key == "c" && (m.control || m.platform) && !m.alt && !m.shift {
            if let Some(draft) = &self.local_draft {
                cx.stop_propagation();
                if !ev.is_held && self.entry_focus(draft.active).is_focused(window)
                    && let Some(text) = draft.entry().copyable_selection()
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
                }
            }
            return;
        }
        let Some(draft) = &mut self.local_draft else { return; };
        if draft.entry().composition.active() && !m.control && !m.platform && !m.alt {
            return; // The platform owns the pending IME candidate.
        }
        // Page without moving the caret. The next field edit reveals it;
        // a live composition above keeps first refusal even on these keys.
        if !m.modified() && matches!(key.as_str(), "pageup" | "pagedown") {
            cx.stop_propagation();
            return self.scroll_list(&key, cx);
        }
        if !m.control && !m.platform && !m.alt && defer_key_to_platform(
            cfg!(target_os = "windows"), false, false, &key, ev.keystroke.key_char.as_deref(),
        ) { return; }
        cx.stop_propagation();
        if (m.control || m.platform) && !m.alt {
            match key.as_str() {
                "enter" if !m.shift && !ev.is_held => return self.apply_local_draft(window, cx),
                "a" if !m.shift => draft.entry_mut().select_all(),
                "v" => if let Some(text) = cx.read_from_clipboard().and_then(|clip| clip.text()) {
                    if draft.entry_mut().insert(&text) { draft.problem = None; }
                },
                _ => return,
            }
        } else if !m.alt {
            match key.as_str() {
                "escape" => return self.cancel_local_draft(window, cx),
                "tab" if draft.adding() => {
                    let next = match draft.active { Field::Name => Field::Program, Field::Program => Field::Name };
                    return self.focus_local_field(next, window, cx);
                }
                "left" | "right" | "home" | "end" => draft.entry_mut().move_to(&key, m.shift),
                "backspace" | "delete" => {
                    if draft.entry_mut().delete(key == "delete") { draft.problem = None; }
                }
                _ => match ev.keystroke.key_char.as_deref() {
                    Some(text) if !text.is_empty() => {
                        if draft.entry_mut().insert(text) { draft.problem = None; }
                    }
                    _ => return,
                }
            }
        } else {
            return;
        }
        self.reveal_local = true;
        cx.notify();
    }

    // ---------- small widgets ----------

    fn button(
        &self,
        id: impl Into<ElementId>,
        label: &'static str,
        active: bool,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        self.action_button(id, label, active, cx, move |this, _, cx| f(this, cx))
    }

    fn action_button(
        &self,
        id: impl Into<ElementId>,
        label: &'static str,
        active: bool,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        self.button_style(id, label, active)
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| f(this, window, cx)))
    }

    fn button_style(&self, id: impl Into<ElementId>, label: &'static str, active: bool) -> Stateful<Div> {
        div()
            .id(id.into())
            .px_2()
            .py_1()
            .rounded_sm()
            .border_1()
            .border_color(rgb(if active { ACCENT() } else { crate::design::tk().c.line_strong }))
            .bg(rgb(if active { crate::design::tk().c.accent_wash } else { ROW() }))
            .text_color(rgb(TEXT()))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(crate::design::tk().c.pressed)))
            .child(self.tr(label))
    }

    fn control_button(&self, control: SettingsControl, id: impl Into<ElementId>,
        label: &'static str, active: bool, window: &Window, cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.track_control(control, self.button_style(id, label, active).on_click(cx.listener(
            move |this, click: &ClickEvent, window, cx| {
                if !click.is_keyboard() { this.activate_control(control, window, cx); }
            },
        )), window)
    }

    fn row(&self, label: &'static str, hint: &'static str, control: impl IntoElement) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .px_4()
            .py_2()
            .bg(rgb(PANEL()))
            .rounded_md()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().text_color(rgb(TEXT())).child(self.tr(label)))
                    .child(div().text_xs().text_color(rgb(DIM())).child(self.tr(hint))),
            )
            .child(control)
    }

    fn stepper_row(
        &self,
        (label, hint): (&'static str, &'static str),
        id: &'static str,
        value: String,
        cx: &mut Context<Self>,
        dec: impl Fn(&mut Config) + 'static,
        inc: impl Fn(&mut Config) + 'static,
    ) -> Div {
        let buttons = div()
            .flex()
            .items_center()
            .gap_2()
            .child(self.button(SharedString::from(format!("{id}-dec")), "−", false, cx, move |t, cx| t.edit(cx, &dec)))
            .child(div().min_w(px(64.)).text_color(rgb(TEXT())).flex().justify_center().child(value))
            .child(self.button(SharedString::from(format!("{id}-inc")), "+", false, cx, move |t, cx| t.edit(cx, &inc)));
        self.row(label, hint, buttons)
    }

    fn choice_row<T: Copy + PartialEq + 'static>(
        &self,
        (label, hint): (&'static str, &'static str),
        id: &'static str,
        current: T,
        options: &[(T, &'static str)],
        cx: &mut Context<Self>,
        set: impl Fn(&mut Config, T) + Clone + 'static,
    ) -> Div {
        let mut d = div().flex().gap_1();
        for (i, (v, label)) in options.iter().enumerate() {
            let v = *v;
            let set = set.clone();
            d = d.child(self.button(
                SharedString::from(format!("{id}-{i}")),
                *label,
                v == current,
                cx,
                move |t, cx| { if v != current { t.edit(cx, |c| set(c, v)); } },
            ));
        }
        self.row(label, hint, d)
    }

    fn swatches(scheme: &purrminal_themes::ColorScheme, size: f32) -> Div {
        let mut d = div().flex().gap(px(2.));
        for c in scheme.colors.iter() {
            d = d.child(div().w(px(size)).h(px(size)).rounded_sm().bg(rgb(c.to_u32())));
        }
        d
    }

    // ---------- sections ----------

    fn appearance(&self, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let a = &self.config.appearance;
        div().id("appearance-scroll").min_h_0().min_w_0().flex_1().overflow_y_scroll()
            .track_scroll(&self.appearance_scroll)
            .flex()
            .flex_col()
            .gap_2()
            .child(self.stepper_row(
                ("Font size", "Terminal font size in points"),
                "font-size",
                a.effective_font_size().to_string(),
                cx,
                |c| c.appearance.font_size = step_font_size(c.appearance.font_size, -1),
                |c| c.appearance.font_size = step_font_size(c.appearance.font_size, 1),
            ).flex_shrink_0())
            .child(self.font_launcher(window, cx).flex_shrink_0())
            .child(self.stepper_row(
                ("Window opacity", "Background opacity, 0.3 – 1.0"),
                "opacity",
                format!("{:.0}%", a.opacity * 100.0),
                cx,
                |c| c.appearance.opacity = ((c.appearance.opacity - 0.05).max(0.3) * 100.0).round() / 100.0,
                |c| c.appearance.opacity = ((c.appearance.opacity + 0.05).min(1.0) * 100.0).round() / 100.0,
            ).flex_shrink_0())
            .child(self.choice_row(
                ("Cursor", "Cursor shape"),
                "cursor",
                a.cursor,
                &[(CursorShape::Block, "Block"), (CursorShape::Beam, "Beam"), (CursorShape::Underline, "Underline")],
                cx,
                |c, v| c.appearance.cursor = v,
            ).flex_shrink_0())
            .child(self.choice_row(
                ("Blinking cursor", ""),
                "blink", a.cursor_blink, &[(true, "On"), (false, "Off")], cx,
                |c, v| c.appearance.cursor_blink = v,
            ).flex_shrink_0())
            .child(self.choice_row(
                ("Cursor motion", "Fade the blink, or glide between cells"),
                "cursor-motion", a.cursor_motion,
                &[(CursorMotion::Off, "Off"), (CursorMotion::Smooth, "Smooth"), (CursorMotion::Glide, "Glide")], cx,
                |c, v| c.appearance.cursor_motion = v,
            ).flex_shrink_0())
            .child(self.choice_row(
                ("Reduce motion", if !a.reduced_motion && self.motion().reduced {
                    "Motion is reduced by your environment or desktop"
                } else { "Keep cursors steady and remove decorative animations" }),
                "reduced-motion", a.reduced_motion, &[(false, "Off"), (true, "On")], cx,
                |c, v| c.appearance.reduced_motion = v,
            ).flex_shrink_0())
            .child(self.choice_row(
                ("Smooth scrolling", "Glide and coast through history; off when motion is reduced"),
                "smooth-scroll", a.smooth_scroll, &[(true, "On"), (false, "Off")], cx,
                |c, v| c.appearance.smooth_scroll = v,
            ).flex_shrink_0())
            .child(self.choice_row(
                ("Tabs location", "Where the tab bar is shown"),
                "tabs",
                a.tabs_location,
                &[
                    (TabsLocation::Top, "Top"),
                    (TabsLocation::Bottom, "Bottom"),
                    (TabsLocation::Left, "Left"),
                    (TabsLocation::Right, "Right"),
                ],
                cx,
                |c, v| c.appearance.tabs_location = v,
            ).flex_shrink_0())
    }

    fn language(&self, narrow: bool, window: &Window, cx: &mut Context<Self>) -> Div {
        let hint = if self.file.save_blocker().is_some() {
            "Applies immediately for this session. Saving is unavailable."
        } else {
            "Applies immediately. Save changes to keep this language after restart."
        };
        let current = Locale::for_config(&self.config);
        let mut buttons = div().flex().gap_1().when(narrow, |list| list.flex_wrap());
        for (index, &(locale, label)) in LANGUAGES.iter().enumerate() {
            let control = SettingsControl::Language(index);
            buttons = buttons.child(self.control_button(
                control, ("interface-language", index), label, current == locale, window, cx,
            ));
        }
        self.row("Interface language", hint, buttons)
            .when(narrow, |mut row| {
                // Wrap the hint above the options and let them stack on a
                // small body without overflowing its right edge.
                row.style().align_items = Some(AlignItems::Stretch);
                row.flex_col().gap_2().whitespace_normal()
            })
    }

    fn terminal(&self, cx: &mut Context<Self>) -> Div {
        let t = &self.config.terminal;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.choice_row(
                ("Multiline paste", "Pasting multiple lines may run commands in the focused pane."),
                "multiline-paste",
                t.warn_on_multiline_paste,
                &[(true, "Ask first"), (false, "Paste directly")],
                cx,
                |c, v| c.terminal.warn_on_multiline_paste = v,
            ))
            .child(
                div().px_4().pb_2().text_xs().text_color(rgb(DIM()))
                    .child(self.tr("Takes effect now. Choose Save changes to keep it after restart.")),
            )
            .child(self.choice_row(
                ("Bell", "Terminal bell"),
                "bell",
                t.bell,
                &[(Bell::Off, "Off"), (Bell::Visual, "Visual"), (Bell::Audible, "Audible")],
                cx,
                |c, v| c.terminal.bell = v,
            ))
            .child(self.choice_row(
                ("Copy on select", ""),
                "cos", t.copy_on_select, &[(true, "On"), (false, "Off")], cx,
                |c, v| c.terminal.copy_on_select = v,
            ))
            .child(self.stepper_row(
                ("Scrollback", "Lines kept per new terminal"),
                "scrollback",
                t.effective_scrollback_lines().to_string(),
                cx,
                |c| c.terminal.scrollback_lines = step_scrollback_lines(c.terminal.scrollback_lines, -5_000),
                |c| c.terminal.scrollback_lines = step_scrollback_lines(c.terminal.scrollback_lines, 5_000),
            ))
            .child(self.stepper_row(
                ("Pane resize step", "Fraction of the split changed by each keyboard resize"),
                "pane-resize-step", format!("{:.0}%", 100. * t.effective_pane_resize_step()), cx,
                |c| c.terminal.adjust_pane_resize_step(false),
                |c| c.terminal.adjust_pane_resize_step(true),
            ))
    }

    fn color_schemes(&self, narrow: bool, window: &Window, cx: &mut Context<Self>) -> Div {
        if self.theme_pack.is_open() { return self.theme_pack_panel(window, cx); }
        let a = &self.config.appearance;
        let hint = if a.color_scheme_mode == ColorSchemeMode::Auto {
            "Uses the Dark scheme. System appearance is not tracked."
        } else {
            "Which scheme the list below edits"
        };
        let dark = a.terminal_palette_uses_dark_slot();
        let current = if dark { a.color_scheme.clone() } else { a.light_color_scheme.clone() };
        let preview = self.config.color_scheme_for(None, dark);

        let mut all: Vec<purrminal_themes::ColorScheme> = a
            .custom_color_schemes
            .iter()
            .filter_map(|c| c.to_scheme().ok())
            .collect();
        all.extend(purrminal_themes::builtin_schemes().iter().cloned());

        let mut list = div()
            .id("scheme-list")
            .flex()
            .flex_col()
            .gap_1()
            .flex_1()
            .when(narrow, |list| list.min_h_0())
            .overflow_y_scroll()
            .track_scroll(&self.scheme_scroll);
        for (i, s) in all.into_iter().enumerate() {
            let selected = s.name.eq_ignore_ascii_case(&current);
            let name = s.name.clone();
            list = list.child(
                div()
                    .id(("scheme", i))
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_1()
                    .rounded_sm()
                    .bg(rgb(s.background.to_u32()))
                    .border_1()
                    .border_color(rgb(if selected { ACCENT() } else { s.background.to_u32() }))
                    .cursor_pointer()
                    .when(narrow, |row| row.flex_wrap().gap_1())
                    .child(div().text_color(rgb(s.foreground.to_u32())).child(s.name.clone()))
                    .child(Self::swatches(&s, 10.0).when(narrow, |strip| strip.flex_shrink_0()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let name = name.clone();
                        this.edit(cx, move |c| {
                            if c.appearance.terminal_palette_uses_dark_slot() {
                                c.appearance.color_scheme = name;
                            } else {
                                c.appearance.light_color_scheme = name;
                            }
                        })
                    })),
            );
        }

        let sample = div()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .rounded_md()
            .bg(rgb(preview.background.to_u32()))
            .text_color(rgb(preview.foreground.to_u32()))
            .font_family("Liberation Mono")
            .child(
                div()
                    .flex()
                    .when(narrow, |line| line.flex_wrap())
                    .child(div().text_color(rgb(preview.colors[2].to_u32())).child("user@host"))
                    .child(":")
                    .child(div().text_color(rgb(preview.colors[4].to_u32())).child("~/projects"))
                    .child("$ ls --color")
                    .child(div().w(px(8.)).h(px(16.)).ml_1().bg(rgb(preview.cursor.to_u32()))),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .when(narrow, |line| line.flex_wrap().gap_1())
                    .child(div().text_color(rgb(preview.colors[4].to_u32())).child("src/"))
                    .child(div().text_color(rgb(preview.colors[2].to_u32())).child("build.sh*"))
                    .child(div().text_color(rgb(preview.colors[6].to_u32())).child("link@"))
                    .child(div().text_color(rgb(preview.colors[1].to_u32())).child("error.log"))
                    .child(div().text_color(rgb(preview.colors[3].to_u32())).child("notes.md")),
            )
            .child(Self::swatches(&preview, 18.0).when(narrow, |strip| strip.flex_wrap()));

        div()
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .child(self.choice_row(
                ("Mode", hint),
                "mode",
                a.color_scheme_mode,
                &[(ColorSchemeMode::Dark, "Dark"), (ColorSchemeMode::Light, "Light"), (ColorSchemeMode::Auto, "Auto")],
                cx,
                |c, v| c.appearance.color_scheme_mode = v,
            ).when(narrow, |mut row| {
                row.style().align_items = Some(AlignItems::Stretch);
                row.flex_col().gap_2().whitespace_normal()
            }))
            .child(self.theme_pack_control(window, cx))
            .child(sample)
            .child(list)
    }

    fn describe(p: &Profile, locale: Locale) -> String {
        match &p.kind {
            ProfileKind::Local(o) if o.command.trim().is_empty() => locale.text("Default shell").into(),
            ProfileKind::Local(o) => o.command.clone(),
            ProfileKind::Ssh(o) => format!("{}@{}:{}{}", o.user, o.host, o.port, if o.agent_forward { " · agent fwd" } else { "" }),
            ProfileKind::Serial(o) => format!("{} @ {} baud", o.port, o.baudrate),
            ProfileKind::Telnet(o) => format!("{}:{}", o.host, o.port),
        }
    }

    fn import_preview_panel(&self, compact: bool, reveal: Option<usize>, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let controls = div().flex().flex_shrink_0().items_center().gap_2()
            .when(compact, |bar| bar.w_full().min_w_0().flex_wrap())
            .child(self.control_button(SettingsControl::ChoosePreview, "choose-tabby-yaml",
                "Choose YAML", self.preview.activity.is_none(), window, cx))
            .when(self.preview.can_clear(), |bar| {
                bar.child(self.control_button(SettingsControl::ClearPreview, "clear-tabby-preview",
                    "Clear", false, window, cx))
            })
            .when_some(reveal, |bar, index| {
                let scroll = self.profiles_scroll.clone();
                // The bilingual hint and the buttons can wrap independently. Reveal
                // the focused button, not the entire (potentially very long) preview.
                bar.on_children_prepainted(move |buttons, window, _| {
                    let Some(button) = buttons.get(index) else { return; };
                    let view = scroll.bounds();
                    let offset = scroll.offset();
                    if let Some(y) = draft_reveal_y(view.top()..view.bottom(),
                        (button.top() - offset.y)..(button.bottom() - offset.y),
                        offset.y, scroll.max_offset().height)
                    {
                        scroll.set_offset(point(offset.x, y));
                        window.request_animation_frame();
                    }
                })
            });
        let mut panel = div().id("tabby-yaml-preview").w_full().min_w_0()
            .flex().flex_col().gap_3().p_4().rounded_md()
            .when(compact, |panel| panel.flex_shrink_0().p_2().gap_2())
            .border_1().border_color(rgb(crate::design::tk().c.line_strong)).bg(rgb(PANEL()))
            .on_drop(cx.listener(|t, paths: &ExternalPaths, _, cx| t.set_preview_paths(paths.paths(), cx)))
            .child(div().flex().justify_between().items_center().gap_3()
                .when(compact, |header| header.flex_col().items_start().gap_2())
                .child(div().flex().min_w_0().flex_col().gap_1()
                    .when(!compact, |intro| intro.flex_1())
                    .when(compact, |intro| intro.w_full())
                    .child(div().text_color(rgb(TEXT())).child(self.tr("Preview Tabby YAML")))
                    .child(div().w_full().whitespace_normal().text_xs().text_color(rgb(DIM()))
                        .child(self.tr("Choose or drop a YAML file. Preview only: no settings change and no connection opens."))))
                .child(controls));
        if let Some(activity) = self.preview.activity {
            let status = match activity {
                PreviewActivity::Choosing => "Waiting for file...",
                PreviewActivity::Reading => "Reading YAML…",
            };
            panel = panel.child(div().w_full().whitespace_normal().text_xs()
                .text_color(rgb(DIM())).child(self.tr(status)));
        }
        if let Some(Err(error)) = &self.preview.outcome {
            let message = match error {
                PreviewError::ChooseFile => self.tr("Could not open the file picker. Drop one YAML file here instead.").to_owned(),
                PreviewError::MultipleFiles => self.tr("Select one YAML file at a time.").to_owned(),
                PreviewError::Read(error) => Locale::for_config(&self.config).yaml_preview_error(*error),
            };
            panel = panel.child(div().w_full().whitespace_normal().text_color(rgb(ERR())).child(message));
        }
        let Some(Ok(preview)) = &self.preview.outcome else { return panel; };
        let locale = Locale::for_config(&self.config);
        panel = panel.child(div().flex().flex_wrap().gap_2().text_color(rgb(ACCENT()))
            .children(locale.yaml_preview_counts(preview.total, preview.skipped, preview.warnings, preview.errors)
                .map(|count| div().flex_shrink_0().px_1().child(count))));
        if preview.warnings != 0 {
            panel = panel.child(div().w_full().whitespace_normal().text_xs().text_color(rgb(DIM()))
                .child(self.tr("The import command lists warnings. Use - as the output to preview without saving.")));
        }
        if let Some(cap) = locale.yaml_preview_cap(preview.rows.len(), preview.total) {
            panel = panel.child(div().w_full().whitespace_normal().text_xs().text_color(rgb(DIM())).child(cap));
        }
        if preview.total == 0 {
            panel = panel.child(div().text_color(rgb(DIM())).child(self.tr("No supported profiles found in this file.")));
        }
        if let Some(note) = preview.generated_shell_note {
            panel = panel.child(div().w_full().whitespace_normal().text_xs().text_color(rgb(DIM())).child(self.tr(note)));
        }
        if !preview.split_rows.is_empty() {
            let mut section = div().w_full().min_w_0().flex_shrink_0().flex().flex_col().gap_1()
                .child(div().w_full().whitespace_normal().text_color(rgb(TEXT())).child(locale.yaml_split_heading(preview.split_total)))
                .child(div().w_full().whitespace_normal().text_xs().text_color(rgb(DIM()))
                    .child(self.tr("This preview does not import or open layouts.")));
            if let Some(cap) = locale.yaml_split_cap(preview.split_rows.len(), preview.split_total) {
                section = section.child(div().w_full().whitespace_normal().text_xs().text_color(rgb(DIM())).child(cap));
            }
            for row in &preview.split_rows {
                let name = row.name.as_deref().unwrap_or_else(|| self.tr("Untitled layout"));
                section = section.child(div().w_full().min_w_0().flex_shrink_0().flex().flex_col().gap_1()
                    .px_3().py_2().when(compact, |card| card.px_2()).rounded_sm().bg(rgb(ROW()))
                    // Keep the source ordinal (not a name or ID lookup) separate
                    // from untrusted text, including legitimate RTL layout names.
                    .child(div().w_full().min_w_0().flex().items_center().gap_2()
                        .child(div().flex_shrink_0().text_xs().text_color(rgb(DIM())).child(format!("#{}", row.source_row)))
                        .child(div().flex_1().min_w_0().truncate().text_color(rgb(TEXT())).child(name.to_owned())))
                    .child(div().w_full().whitespace_normal().text_xs().text_color(rgb(DIM())).child(self.tr(row.reason_label())))
                    .when(row.was_default, |card| card.child(div().w_full().whitespace_normal().text_xs().text_color(rgb(WARN()))
                        .child(self.tr("Tabby default. Import would use a fresh local shell profile instead.")))));
            }
            panel = panel.child(section);
        }
        for row in &preview.rows {
            let kind = div().text_xs().text_color(rgb(ACCENT())).child(row.kind.to_uppercase());
            let name = div().min_w_0().text_color(rgb(TEXT())).child(row.name.clone());
            let group = div().text_xs().text_color(rgb(DIM())).child(row.group_label(self.tr("Ungrouped")));
            let review = || div().text_xs().text_color(rgb(ERR())).child(self.tr("Needs review"));
            let header = div().flex().items_center().gap_3().px_3().py_2().rounded_sm().bg(rgb(ROW()));
            let header = if compact {
                header.flex_col().items_start().w_full().min_w_0().gap_1().px_2()
                    .child(name.w_full().whitespace_normal())
                    .child(div().flex().items_start().gap_2().w_full().min_w_0()
                        .child(kind.flex_shrink_0()).child(group.flex_1().min_w_0().whitespace_normal()))
                    .when(row.needs_review, |d| d.child(review()))
            } else {
                header.child(kind.w(px(64.))).child(name.flex_1().overflow_hidden()).child(group)
                    .when(row.needs_review, |d| d.child(review()))
            };
            panel = if row.serial_review.is_some() {
                panel.child(div().flex().flex_col().w_full().min_w_0().rounded_sm().bg(rgb(ROW()))
                    .child(header)
                    .child(div().px_3().pb_2().flex().flex_col().gap_1().min_w_0()
                        .when(compact, |labels| labels.px_2())
                        .children(row.serial_review_labels().map(|label| {
                            div().w_full().whitespace_normal().text_xs().text_color(rgb(WARN())).child(self.tr(label))
                        }))))
            } else {
                panel.child(header)
            };
        }
        panel
    }

    fn local_field(&self, field: Field, problem: Option<DraftProblem>, cx: &mut Context<Self>) -> Div {
        let draft = self.local_draft.as_ref().expect("render draft only when present");
        let (label, placeholder, entry) = match field {
            Field::Name => ("Name", "Example: Work shell", &draft.name),
            Field::Program => ("Executable", "Leave blank to use the normal shell", &draft.program),
        };
        let active = draft.active == field;
        let focus = self.entry_focus(field).clone();
        let ime_focus = focus.clone();
        let ime_entity = cx.entity().downgrade();
        let text = entry.text();
        let field_text = if text.is_empty() && !entry.composition.active() {
            div().text_color(rgb(DIM())).child(self.tr(placeholder))
        } else if !active {
            div().truncate().child(text.to_owned())
        } else {
            entry_run(entry, ACCENT(), crate::design::tk().c.accent_wash, 15.)
        };
        div().flex().flex_col().gap_1().flex_shrink_0()
            .child(div().text_color(rgb(DIM())).child(self.tr(label)))
            .when_some(problem, |row, error| row.child(div().text_xs().text_color(rgb(ERR()))
                .whitespace_normal().child(self.tr(error.label()))))
            .child(div().id(match field { Field::Name => "local-name-field", Field::Program => "local-program-field" })
                .relative().track_focus(&focus).overflow_hidden().min_h(px(38.)).px_3().py_2()
                .rounded_md().border_1().border_color(rgb(if active { ACCENT() } else { crate::design::tk().c.line_strong }))
                .bg(rgb(ROW())).text_color(rgb(TEXT())).cursor_text()
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                    this.focus_local_field(field, window, cx);
                }))
                .child(field_text)
                .child(canvas(|_, _, _| (), move |mut bounds, _, window, cx| {
                    if ime_focus.is_focused(window) && let Some(entity) = ime_entity.upgrade() {
                        bounds.origin.x += px(10.);
                        bounds.size.width = px(1.);
                        window.handle_input(&ime_focus, ElementInputHandler::new(bounds, entity), cx);
                    }
                }).absolute().top_0().left_0().size_full()))
    }

    fn local_editor(&self, draft: &Draft, compact: bool, reveal: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let scroll = self.local_scroll.clone();
        // The first two direct children are the title and hint. Field rows
        // precede all optional help/errors/actions; hidden Program doesn't
        // change the Name index.
        let field_row = match draft.active { Field::Name => 2, Field::Program => 3 };
        let inline_error = if compact {
            match draft.problem {
                Some(DraftProblem::InvalidName) => Some(Field::Name),
                Some(DraftProblem::InvalidProgram) => Some(Field::Program),
                _ => None,
            }
        } else { None };
        let problem = |field| draft.problem.filter(|_| inline_error == Some(field));
        let row = || div().flex_shrink_0();
        div().when(reveal, |form| form.on_children_prepainted(move |_, window, _| {
            // The first layout (and any resized layout) now has real bounds;
            // a fresh ScrollHandle has none during render. Never scroll on
            // unrelated paints or on a wheel/page gesture.
            let view = scroll.bounds();
            if let Some(row) = scroll.bounds_for_item(field_row)
                && let Some(y) = draft_reveal_y(view.top()..view.bottom(), row.top()..row.bottom(),
                    scroll.offset().y, scroll.max_offset().height)
            {
                scroll.set_offset(point(scroll.offset().x, y));
                window.request_animation_frame();
            }
        }))
            .id("local-profile-editor").max_w(px(620.)).min_w_0().min_h_0().flex().flex_col()
            .overflow_y_scroll().track_scroll(&self.local_scroll)
            .gap_3().p_4().when(compact, |panel| panel.px_2()).rounded_md().bg(rgb(PANEL()))
            .child(row().text_lg().text_color(rgb(TEXT())).child(
                self.tr(if draft.adding() { "New local profile" } else { "Rename local profile" })
            ))
            .child(row().text_color(rgb(DIM())).child(self.tr(if draft.adding() {
                "A local terminal only. Nothing runs until you open the profile."
            } else {
                "Only its name changes. The profile ID and launch options stay the same."
            })))
            .child(self.local_field(Field::Name, problem(Field::Name), cx))
            .when(draft.adding(), |p| p.child(self.local_field(Field::Program, problem(Field::Program), cx)))
            .when(draft.adding(), |p| p.child(row().text_xs().text_color(rgb(DIM()))
                .child(self.tr("Enter an executable name or path, without arguments."))))
            .child(row().text_xs().text_color(rgb(DIM())).child(self.tr("Ctrl+Enter applies the draft. Escape cancels.")))
            .when_some(draft.problem.filter(|_| inline_error.is_none()), |p, problem| p.child(row().w_full().whitespace_normal()
                .text_color(rgb(ERR())).child(self.tr(problem.label()))))
            .child(row().flex().gap_2().when(compact, |shelf| shelf.flex_wrap())
                .child(self.action_button("local-apply", "Apply profile", true, cx, Self::apply_local_draft))
                .child(self.action_button("local-cancel", "Cancel", false, cx, Self::cancel_local_draft)))
    }

    // Preserve declared order and exact IDs. Even an invalid config must keep
    // every saved profile visible so users can inspect and edit it.
    fn profile_groups(config: &Config, locale: Locale) -> Vec<(Option<&str>, String, bool)> {
        let mut seen = std::collections::HashSet::new();
        let mut groups = vec![(None, "UNGROUPED".into(), false)];
        for group in &config.groups {
            if seen.insert(group.id.as_str()) {
                groups.push((Some(group.id.as_str()), group.name.to_uppercase(), false));
            }
        }
        for id in config.profiles.iter().filter_map(|p| p.group.as_deref()) {
            if seen.insert(id) {
                groups.push((Some(id), locale.missing_saved_group(id), true));
            }
        }
        groups
    }

    fn profiles(&self, compact: bool, reveal: Option<usize>, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let writable = self.file.save_blocker().is_none();
        let locale = Locale::for_config(&self.config);
        let mut out = div().id("profiles").flex().flex_col().gap_2().size_full().min_w_0().overflow_y_scroll()
            .track_scroll(&self.profiles_scroll)
            .when(writable, |p| p.child(div().flex().child(self.action_button(
                "add-local-profile", "Add local profile", false, cx,
                |view, window, cx| view.open_local_draft(None, window, cx),
            ))))
            .child(self.import_preview_panel(compact, reveal, window, cx));
        let default_id = self.config.default_profile().id;
        let mut idx = 0usize;
        let mut rows = ProfileRows::new(&self.config.profiles);
        for (gid, heading, missing) in Self::profile_groups(&self.config, locale) {
            let ps = rows.take_group(gid);
            if ps.is_empty() {
                continue;
            }
            let heading = if gid.is_none() {
                self.tr("Ungrouped").to_uppercase()
            } else {
                heading
            };
            out = out.child(div().mt_2().text_xs()
                .text_color(rgb(if missing { WARN() } else { DIM() })).child(heading));
            for p in ps {
                idx += 1;
                let conflicting_id = rows.conflicting(&p.id);
                let is_default = !conflicting_id && self.config.default_profile.as_deref() == Some(p.id.as_str());
                let is_fallback = !conflicting_id && !is_default && p.id == default_id;
                let id = p.id.clone();
                let rename_id = id.clone();
                let can_rename = writable && !conflicting_id && matches!(p.kind, ProfileKind::Local(_));
                let badge = p.type_name().to_uppercase();
                out = out.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px_4()
                        .py_2()
                        .bg(rgb(PANEL()))
                        .rounded_md()
                        .when(compact, |card| card.flex_col().items_start().min_w_0().flex_shrink_0().gap_2().px_2())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .when(compact, |info| info.w_full().min_w_0().items_start().gap_2())
                                .child(
                                    div()
                                        .px_1()
                                        .rounded_sm()
                                        .text_xs()
                                        .bg(rgb(match p.kind {
                                            ProfileKind::Ssh(_) => 0x2d5d3a,
                                            ProfileKind::Serial(_) => 0x5d4a2d,
                                            ProfileKind::Telnet(_) => 0x4a2d5d,
                                            ProfileKind::Local(_) => 0x2d3f5d,
                                        }))
                                        .text_color(rgb(TEXT()))
                                        .when(compact, |kind| kind.flex_shrink_0())
                                        .child(badge),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .when(compact, |detail| detail.flex_1().min_w_0().whitespace_normal())
                                        .child(div().text_color(rgb(TEXT())).child(p.name.clone()))
                                        .child(div().text_xs().text_color(rgb(DIM())).child(Self::describe(p, locale)))
                                        .when(is_fallback, |detail| detail.child(div().text_xs()
                                            .text_color(rgb(WARN())).child(self.tr("Current fallback")))),
                                ),
                        )
                        .child(div().flex().gap_2().flex_shrink_0()
                            .when(compact, |bar| bar.w_full().min_w_0().flex_wrap())
                            .when(can_rename, |controls| controls.child(self.action_button(
                                ("rename-local", idx), "Rename", false, cx,
                                move |view, window, cx| view.open_local_draft(Some(&rename_id), window, cx),
                            )))
                            .child(if conflicting_id {
                            div().id(("duplicate", idx)).px_2().py_1().text_color(rgb(WARN()))
                                .child(self.tr("Duplicate ID"))
                        } else if is_default {
                            div().id(("default-status", idx)).px_2().py_1().text_color(rgb(DIM()))
                                .child(self.tr("Default profile"))
                        } else {
                            self.button(
                                ("default", idx), "Set default", false, cx,
                                move |t, cx| {
                                    if t.config.default_profile.as_deref() != Some(id.as_str())
                                        && t.config.profile(&id).is_some()
                                    {
                                        let id = id.clone();
                                        t.edit(cx, move |c| c.default_profile = Some(id));
                                    }
                                },
                            )
                        })),
                );
            }
        }
        out
    }

    fn hotkeys(&self, compact: bool, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        use crate::design::components::{self as dc, ButtonKind, ButtonSize, Tone};
        use crate::design::tokens::{typ, Cuts, cut, elevation};
        use crate::keybind_edit::{Category, Filter};
        let c = crate::design::tk().c;
        let catalog = self.hotkey_catalog.get(&self.config);
        let matches = catalog.select(self.filter, self.hk_search.text());
        let describe = |id: &str| -> String {
            hotkey_catalog::actions().find(|(a, _)| *a == id)
                .map(|(a, d)| crate::keybind_edit::display_name(a, self.tr(d))).unwrap_or_else(|| id.to_string())
        };
        let total = catalog.len();
        let rows = &matches.rows;
        let mut out = div().id("hotkeys").flex().flex_col().gap(px(6.)).size_full().overflow_y_scroll()
            .track_scroll(&self.hotkeys_scroll)
            .when(compact, |list| list.min_w_0());

        // Header: what to do, and the keymap's health at a glance.
        let health = if catalog.conflict_count == 0 {
            dc::badge(self.tr("No conflicts"), Tone::Success)
        } else {
            dc::badge(format!("{} {}", catalog.conflict_count, self.tr("in conflict")), Tone::Warning)
        };
        let searching = self.search_focus.is_focused(window);
        let content = self.search_content(&self.hk_search, &self.search_focus,
            "name, id or keys, e.g. ctrl+shift+t", compact, window, cx);
        let search = dc::input_frame("hk-search", self.tr("Find"), content, searching, false, self.motion())
            .track_focus(&self.search_focus)
            .cursor_text()
            .when(!compact, |search| search.flex_1())
            .when(compact, |search| search.w_full().min_w_0().flex_shrink_0())
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                this.recording = None;
                window.focus(&this.search_focus);
                cx.notify();
            }));

        let mut chips = div().flex().flex_row().flex_wrap().gap(px(6.));
        let filters: Vec<Filter> = std::iter::once(Filter::All)
            .chain(Category::ALL.into_iter().map(Filter::Category))
            .chain([Filter::Custom, Filter::Conflicts])
            .collect();
        for (i, f) in filters.into_iter().enumerate() {
            let n = matches.count(f);
            if n == 0 && f != self.filter && !matches!(f, Filter::All) {
                continue;
            }
            let active = self.filter == f;
            chips = chips.child(
                dc::button(("hk-chip", i), format!("{} {n}", self.tr(f.label())), if active { ButtonKind::Primary } else { ButtonKind::Ghost })
                    .size(ButtonSize::Small).on(c.raised).build()
                    .on_click(cx.listener(move |t, _: &ClickEvent, _, cx| { t.filter = f; cx.notify(); })),
            );
        }
        let counts = format!("{} / {total} {}", rows.len(), self.tr("actions"));
        let header = if compact {
            // The section marker and right-side count do not fit on one line
            // in the narrow body left by Settings' separate sidebar.
            div().flex().flex_col().min_w_0().gap(px(3.))
                .child(dc::text_style(div(), typ::LABEL).text_color(rgb(c.text)).child(self.tr("Keybindings")))
                .child(dc::text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child(counts))
        } else {
            dc::section_header("K/01", self.tr("Keybindings"), counts)
        };
        let search_health = div().flex().flex_row().items_center().gap(px(10.))
            .when(compact, |block| block.flex_col().items_start().min_w_0().gap(px(6.)))
            .child(search).child(health);
        out = out.child(
            dc::panel(Cuts::diagonal(cut::MD), c.raised, c.surface, elevation::RAISED)
                .flex().flex_col().gap(px(8.)).px(px(14.)).py(px(10.))
                .when(compact, |panel| panel.min_w_0().flex_shrink_0().px(px(8.)))
                .child(header)
                .child(search_health)
                .child(chips)
                .child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.text_muted))
                    .when(compact, |help| help.min_w_0().whitespace_normal())
                    .child(self.tr("Record captures one shortcut; Sequence captures several presses in a row (Ctrl-K Ctrl-C). Esc cancels."))),
        );

        if rows.is_empty() {
            out = out.child(div().px(px(14.)).py(px(18.)).text_color(rgb(c.text_muted)).child(self.tr("No matching actions.")));
        }
        for (idx, row) in rows.iter().enumerate() {
            let id = row.id;
            let desc = row.description;
            let name = row.name.clone();
            let seqs = catalog.keymap.get(id);
            let overridden = row.custom;
            let in_conflict = row.conflicted;
            let rec = self.recording.as_ref().filter(|r| r.action == id);
            let flash = self.rebound.as_deref() == Some(id);

            let mut keys = div().flex().flex_row().items_center().gap(px(8.))
                .when(compact, |keys| keys.min_w_0().flex_wrap());
            match rec {
                Some(Recording { captured: None, sequence, strokes, .. }) => {
                    if let Some(seq) = strokes.sequence() {
                        keys = keys.child(sequence_caps(&seq, Some(c.accent), compact))
                            .child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.accent)).child("…"));
                    } else {
                        keys = keys.child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.accent))
                            .child(self.tr(if *sequence { "Press the keys in order…" } else { "Press a shortcut…" })));
                    }
                }
                Some(Recording { captured: Some(seq), .. }) => {
                    keys = keys.child(sequence_caps(seq, Some(c.warning), compact));
                }
                None if seqs.is_empty() => {
                    keys = keys.child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.text_faint)).child(self.tr("Unbound")));
                }
                None => {
                    for sq in seqs {
                        keys = keys.child(sequence_caps(sq, in_conflict.then_some(c.danger), compact));
                    }
                }
            }

            let mut actions = div().flex().flex_row().items_center().gap(px(6.))
                .when(compact, |actions| actions.min_w_0().flex_wrap());
            if let Some(r) = rec {
                if !r.strokes.is_empty() && let Some(token) = r.sequence_token {
                    actions = actions.child(dc::button(("hk-done", idx), self.tr("Done"), ButtonKind::Primary).size(ButtonSize::Small).on(c.raised).build()
                        .on_click(cx.listener(move |t, _: &ClickEvent, _, cx| t.finish_sequence(token, cx))));
                }
                actions = actions.child(dc::button(("hk-cancel", idx), self.tr("Cancel"), ButtonKind::Ghost).size(ButtonSize::Small).on(c.raised).build()
                    .on_click(cx.listener(|t, _: &ClickEvent, _, cx| { t.recording = None; cx.notify(); })));
            } else {
                actions = actions
                    .child(dc::button(("hk-record", idx), self.tr("Record"), ButtonKind::Secondary).size(ButtonSize::Small).leading("●").on(c.raised).build()
                        .on_click(cx.listener(move |t, _: &ClickEvent, window, cx| t.start_recording(id, false, window, cx))))
                    .child(dc::button(("hk-seq", idx), self.tr("Sequence"), ButtonKind::Ghost).size(ButtonSize::Small).on(c.raised).build()
                        .on_click(cx.listener(move |t, _: &ClickEvent, window, cx| t.start_recording(id, true, window, cx))));
                if overridden {
                    actions = actions.child(dc::button(("hk-reset", idx), self.tr("Reset"), ButtonKind::Ghost).size(ButtonSize::Small).on(c.raised).build()
                        .on_click(cx.listener(move |t, _: &ClickEvent, _, cx| {
                            t.rebound = Some(id.to_string());
                            t.edit(cx, |c| crate::keybind_edit::reset(&mut c.hotkeys, id));
                        })));
                }
                if !seqs.is_empty() {
                    actions = actions.child(dc::button(("hk-clear", idx), self.tr("Clear"), ButtonKind::Ghost).size(ButtonSize::Small).on(c.raised).build()
                        .on_click(cx.listener(move |t, _: &ClickEvent, _, cx| {
                            t.rebound = Some(id.to_string());
                            t.edit(cx, |c| crate::keybind_edit::clear(&mut c.hotkeys, id));
                        })));
                }
            }

            let stroke = if rec.is_some() { c.accent } else if in_conflict { c.warning } else if flash { c.success } else { c.line };
            let mut title = div().flex().flex_row().items_center().gap(px(8.))
                .when(compact, |title| title.flex_col().items_start().w_full().min_w_0().gap(px(3.)))
                .child(dc::text_style(div(), typ::BODY).text_color(rgb(c.text))
                    .when(compact, |name| name.w_full().min_w_0().whitespace_normal()).child(name));
            if overridden {
                title = title.child(dc::badge_on(self.tr("custom"), Tone::Accent, c.raised));
            }
            if in_conflict && rec.is_none() {
                title = title.child(dc::badge_on(self.tr("conflict"), Tone::Warning, c.raised));
            }
            if flash && rec.is_none() {
                title = title.child(dc::badge_on(self.tr("saved"), Tone::Success, c.raised));
            }
            let row = div().id(("hk-row", idx)).relative().flex().flex_col()
                .when(compact, |row| row.min_w_0().flex_shrink_0())
                .child(div().flex().flex_row().items_center().justify_between().gap(px(12.))
                    .px(px(12.)).py(px(7.)).bg(rgb(if rec.is_some() { c.accent_wash } else { c.raised }))
                    .when(compact, |row| row.flex_col().items_start().min_w_0().gap(px(6.)).px(px(8.)))
                    .child(div().flex().flex_col().gap(px(2.)).min_w_0()
                        .when(compact, |info| info.w_full()).child(title)
                        .child(dc::text_style(div(), typ::MICRO).text_color(rgb(c.text_faint))
                            .when(compact, |id| id.w_full().min_w_0().whitespace_normal()).child(id)))
                    .child(div().flex().flex_row().items_center().gap(px(12.))
                        .when(compact, |shelf| shelf.flex_col().items_start().w_full().min_w_0().gap(px(6.)))
                        .child(keys.when(compact, |keys| keys.w_full()))
                        .child(actions.when(compact, |actions| actions.w_full()))))
                .child(dc::chamfer(Cuts::diagonal(cut::SM), Some(c.surface), Some(stroke), Some(c.accent)))
                .when(rec.is_some(), |d| d.child(dc::focus_ring(("hk-focus", idx), self.motion())));
            out = out.child(row);

            // Conflict resolution: name every clash and offer the choices.
            if let Some(Recording { captured: Some(seq), clashes, .. }) = rec {
                let mut list = div().flex().flex_col().gap(px(4.));
                for clash in clashes {
                    let why = match clash.kind {
                        crate::keybind_edit::ClashKind::Same => self.tr("Already used by"),
                        crate::keybind_edit::ClashKind::ShadowedBy => self.tr("Blocked by the shorter"),
                        crate::keybind_edit::ClashKind::Shadows => self.tr("Would block the longer"),
                    };
                    list = list.child(div().flex().flex_row().items_center().gap(px(8.))
                        .when(compact, |detail| detail.min_w_0().flex_wrap())
                        .child(div().w(px(6.)).h(px(6.)).bg(rgb(c.warning)))
                        .child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.text_muted))
                            .when(compact, |label| label.min_w_0().whitespace_normal()).child(why.to_string()))
                        .child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.text))
                            .when(compact, |label| label.min_w_0().whitespace_normal()).child(describe(&clash.action)))
                        .child(sequence_caps(&clash.sequence, None, compact)));
                }
                let take_seq = seq.clone();
                let keep_seq = seq.clone();
                let again_seq = rec.map(|r| r.sequence).unwrap_or(false);
                out = out.child(
                    dc::panel(Cuts::diagonal(cut::SM), dc::Tone::Warning.wash(c.surface), c.surface, elevation::FLAT)
                        .flex().flex_col().gap(px(8.)).ml(px(18.)).px(px(12.)).py(px(9.))
                        .when(compact, |panel| panel.min_w_0().flex_shrink_0().ml(px(4.)).px(px(8.)))
                        .child(div().flex().flex_row().items_center().gap(px(8.))
                            .when(compact, |summary| summary.min_w_0().flex_wrap())
                            .child(dc::badge(self.tr("Conflict"), Tone::Warning))
                            .child(sequence_caps(seq, Some(c.warning), compact))
                            .child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.text_muted))
                                .when(compact, |label| label.min_w_0().whitespace_normal())
                                .child(format!("→ {}", self.tr(desc)))))
                        .child(list)
                        .child(div().flex().flex_row().gap(px(6.))
                            .when(compact, |choices| choices.min_w_0().flex_wrap())
                            .child(dc::button(("hk-take", idx), self.tr("Reassign here"), ButtonKind::Primary).size(ButtonSize::Small).on(c.surface).build()
                                .on_click(cx.listener(move |t, _: &ClickEvent, _, cx| {
                                    t.recording = None;
                                    t.bind_hotkey(id, &take_seq, true, cx);
                                })))
                            .child(dc::button(("hk-keep", idx), self.tr("Keep both"), ButtonKind::Secondary).size(ButtonSize::Small).on(c.surface).build()
                                .on_click(cx.listener(move |t, _: &ClickEvent, _, cx| {
                                    t.recording = None;
                                    t.bind_hotkey(id, &keep_seq, false, cx);
                                })))
                            .child(dc::button(("hk-again", idx), self.tr("Try another"), ButtonKind::Ghost).size(ButtonSize::Small).on(c.surface).build()
                                .on_click(cx.listener(move |t, _: &ClickEvent, window, cx| t.start_recording(id, again_seq, window, cx))))),
                );
            }
        }
        out
    }

    /// Windows & session: the dropdown hotkey (with its own recorder) and
    /// whether the last session comes back.
    fn windows_section(&self, cx: &mut Context<Self>) -> Div {
        use crate::design::components::{self as dc, ButtonKind, ButtonSize};
        use crate::design::tokens::typ;
        let c = crate::design::tk().c;
        let a = &self.config.appearance;
        let rec = self.recording.as_ref().filter(|r| r.action == QUAKE_REC);
        let mut control = div().flex().flex_row().items_center().gap(px(10.));
        control = match (rec, a.quake_hotkey.as_deref().and_then(|h| purrminal_keymap::KeySequence::parse(h).ok())) {
            (Some(_), _) => control.child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.accent)).child(self.tr("Press a shortcut…"))),
            (None, Some(seq)) => control.child(sequence_caps(&seq, None, false)),
            (None, None) => control.child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.text_faint)).child(self.tr("Not set"))),
        };
        if rec.is_some() {
            control = control.child(dc::button("quake-cancel", self.tr("Cancel"), ButtonKind::Ghost).size(ButtonSize::Small).on(c.raised).build()
                .on_click(cx.listener(|t, _: &ClickEvent, _, cx| { t.recording = None; t.rec_error = None; cx.notify(); })));
        } else {
            control = control.child(dc::button("quake-record", self.tr("Record"), ButtonKind::Secondary).size(ButtonSize::Small).leading("●").on(c.raised).build()
                .on_click(cx.listener(|t, _: &ClickEvent, window, cx| t.start_recording(QUAKE_REC, false, window, cx))));
            if a.quake_hotkey.is_some() {
                control = control.child(dc::button("quake-clear", self.tr("Clear"), ButtonKind::Ghost).size(ButtonSize::Small).on(c.raised).build()
                    .on_click(cx.listener(|t, _: &ClickEvent, _, cx| t.edit(cx, |c| c.appearance.quake_hotkey = None))));
            }
        }
        div().flex().flex_col().gap_2()
            .child(self.row("Dropdown terminal hotkey", "Slides a terminal down from the top of the screen, from any app", control))
            .when(self.rec_error.is_some(), |d| d.child(
                div().px_4().text_xs().text_color(rgb(WARN())).child(self.tr(self.rec_error.unwrap_or(""))),
            ))
            .child(div().px_4().pb_2().text_xs().text_color(rgb(DIM()))
                .child(self.tr("Global hotkeys work on X11. On Wayland, use the palette command instead.")))
            .child(self.choice_row(
                ("Restore session", "Reopen the last tabs, splits, folders and window positions"),
                "restore-session", crate::session_restore::configured(&self.config), &[(true, "On"), (false, "Off")], cx,
                crate::session_restore::set_configured,
            ))
            .child(div().px_4().pb_2().text_xs().text_color(rgb(DIM()))
                .child(self.tr("Only local shells come back, with their folders; no secrets are saved.")))
    }

    pub(crate) fn scrolls_with_key(&self, key: &str, width: Pixels) -> bool {
        (self.theme_pack.is_open() && matches!(key, "home" | "end" | "pageup" | "pagedown"))
            || self.section.scrolls_with_key(key, width)
    }

    pub(crate) fn scroll_list(&self, key: &str, cx: &mut Context<Self>) {
        let list = match self.section {
            Section::ColorScheme if self.theme_pack.is_open() => &self.theme_pack_scroll,
            Section::Problems => &self.problems_scroll,
            Section::Hotkeys => &self.hotkeys_scroll,
            Section::Profiles if self.local_draft.is_some() && matches!(key, "pageup" | "pagedown") => &self.local_scroll,
            _ => return,
        };
        let mut offset = list.offset();
        let lowest = -list.max_offset().height;
        let page = (list.bounds().size.height - px(24.)).max(px(24.));
        let y = match key {
            "home" => px(0.),
            "end" => lowest,
            "pageup" => (offset.y + page).clamp(lowest, px(0.)),
            "pagedown" => (offset.y - page).clamp(lowest, px(0.)),
            _ => return,
        };
        if offset.y != y {
            offset.y = y;
            list.set_offset(offset);
            cx.notify();
        }
    }

    fn problems(&self) -> Stateful<Div> {
        let mut list = div().id("problems-list").flex().flex_col().flex_1().min_h_0()
            .min_w_0().overflow_y_scroll().track_scroll(&self.problems_scroll).gap_1();
        let issues = self.issues();
        if issues.is_empty() {
            return list.child(div().text_color(rgb(DIM()))
                .child(self.tr("No problems found in the configuration.")));
        }
        for issue in issues {
            let (label, color) = match issue.severity {
                Severity::Error => ("Error", ERR()),
                Severity::Warning => ("Warning", WARN()),
            };
            list = list.child(
                div().w_full().min_w_0().flex().flex_col().flex_shrink_0()
                    .gap_1().px_3().py_2().bg(rgb(PANEL())).rounded_sm()
                    .child(div().flex().items_start().gap_2()
                        .child(div().flex_shrink_0().text_color(rgb(color)).child(self.tr(label)))
                        .child(div().flex_1().min_w_0().whitespace_normal()
                            .text_color(rgb(DIM())).child(issue.path.clone())))
                    .child(div().w_full().min_w_0().whitespace_normal()
                        .text_color(rgb(TEXT())).child(issue.message.clone())),
            );
        }
        list
    }
}

/// Which text field the platform input method is typing into.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ImeTarget {
    Finder,
    Draft,
    Search,
}

impl SettingsView {
    fn ime_target(&self, window: &Window) -> Option<ImeTarget> {
        if self.finding_section() && self.finder_input.is_focused(window) {
            Some(ImeTarget::Finder)
        } else if self.local_draft.as_ref().is_some_and(|d| self.entry_focus(d.active).is_focused(window)) {
            Some(ImeTarget::Draft)
        } else if self.search_has_focus(window) {
            Some(ImeTarget::Search)
        } else {
            None
        }
    }

    fn ime_entry(&self, window: &Window) -> Option<&crate::line_edit::Entry> {
        match self.ime_target(window)? {
            ImeTarget::Draft => self.local_draft.as_ref().map(|d| d.entry()),
            ImeTarget::Search => Some(&self.hk_search),
            ImeTarget::Finder => self.finder.as_ref().map(|f| &f.entry),
        }
    }

    fn ime_entry_mut(&mut self, window: &Window) -> Option<&mut crate::line_edit::Entry> {
        match self.ime_target(window)? {
            ImeTarget::Draft => self.local_draft.as_mut().map(|d| d.entry_mut()),
            ImeTarget::Search => Some(&mut self.hk_search),
            ImeTarget::Finder => self.finder.as_mut().map(|f| &mut f.entry),
        }
    }
}

impl EntityInputHandler for SettingsView {
    fn text_for_range(&mut self, range: Range<usize>, adjusted: &mut Option<Range<usize>>,
        window: &mut Window, _: &mut Context<Self>) -> Option<String> {
        let display = self.ime_entry(window)?.presented();
        let range = valid_range(&display, range);
        let start = byte_at_utf16(&display, range.start).0;
        let end = byte_at_utf16(&display, range.end).0;
        *adjusted = Some(range);
        Some(display[start..end].to_owned())
    }

    fn selected_text_range(&mut self, _: bool, window: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        let (range, reversed) = self.ime_entry(window)?.selected_utf16();
        Some(UTF16Selection { range, reversed })
    }

    fn marked_text_range(&self, window: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.ime_entry(window)?.marked_utf16()
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = self.ime_entry_mut(window)
            && entry.composition.clear()
        {
            cx.notify();
        }
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str,
        window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ime_target(window);
        if let Some(entry) = self.ime_entry_mut(window) {
            entry.commit(range, text);
            match target {
                Some(ImeTarget::Finder) => {
                    if let Some(f) = self.finder.as_mut() { f.changed(); }
                    self.finder_scroll.scroll_to_item(0);
                }
                Some(ImeTarget::Draft) => {
                    self.reveal_local = true;
                    if let Some(draft) = &mut self.local_draft {
                        draft.problem = None;
                    }
                }
                _ => {
                    self.reveal_compact_find(window);
                    self.search_changed(cx);
                }
            }
            cx.notify();
        }
    }

    fn replace_and_mark_text_in_range(&mut self, _: Option<Range<usize>>, text: &str,
        selection: Option<Range<usize>>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = self.ime_entry_mut(window) {
            entry.composition.mark(text, selection);
            match self.ime_target(window) {
                Some(ImeTarget::Draft) => self.reveal_local = true,
                Some(ImeTarget::Search) => self.reveal_compact_find(window),
                Some(ImeTarget::Finder) | None => {}
            }
            cx.notify();
        }
    }

    fn bounds_for_range(&mut self, _: Range<usize>, bounds: Bounds<Pixels>, window: &mut Window,
        _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        self.ime_target(window).is_some().then_some(bounds)
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.choosing_font() { return self.font_picker_view(window, cx); }
        if self.finding_section() { return self.finder_view(window, cx); }
        let problem_count = self.issues().len();
        let viewport_width = window.viewport_size().width;
        let hotkeys_compact = self.section.compact_hotkeys(viewport_width);
        let profiles_compact = self.section.compact_profiles(viewport_width);
        // At phone-sized widths the fixed 210 px sidebar can take more than
        // half the client. Give compact shelves and the read-only ANSI legend
        // room without hiding navigation or changing its focus order.
        let narrow_nav = self.section.narrow_navigation(viewport_width, self.theme_pack.is_open());
        let nav_width = if narrow_nav {
            (viewport_width * 0.42).clamp(px(120.), px(210.))
        } else {
            px(210.)
        };
        let reveal = std::mem::take(&mut self.reveal_control).then(|| self.focused_control(window)).flatten();
        let mut save_row = 1 + Section::ALL.len() + 1; // heading, section rows, flex spacer
        // Keep the section list and the save/recovery controls reachable on
        // short windows. This scrolls independently of the settings page.
        let mut nav = div()
            .id("settings-navigation")
            .flex().flex_col().gap_1().w(nav_width).min_h_0().p_3().bg(rgb(PANEL()))
            .when(narrow_nav, |nav| nav.px_2())
            .overflow_y_scroll().track_scroll(&self.nav_scroll);
        nav = nav.child(div().text_lg().text_color(rgb(TEXT())).mb_3().child(self.tr("Settings")));
        for (index, s) in Section::ALL.into_iter().enumerate() {
            let active = s == self.section;
            let label = if s == Section::Problems && problem_count > 0 {
                format!("{} ({problem_count})", self.tr(s.label()))
            } else {
                self.tr(s.label()).to_string()
            };
            let control = SettingsControl::Section(index);
            let link = div()
                .id(SharedString::from(format!("nav-{:?}", s)))
                .px_3()
                .py_2()
                .rounded_md()
                .cursor_pointer()
                .text_color(rgb(if active { crate::design::tk().c.text } else { DIM() }))
                .when(active, |d| d.bg(rgb(crate::design::tk().c.accent_wash)))
                .hover(|d| d.bg(rgb(ROW())))
                .when(narrow_nav, |link| link.px_2().whitespace_normal())
                .child(label)
                .on_click(cx.listener(move |this, click: &ClickEvent, window, cx| {
                    if !click.is_keyboard() { this.activate_control(control, window, cx); }
                }));
            // A refused click on a section while drafting must not steal
            // the field's actual focus or detach its IME.
            nav = nav.child(link.when(self.local_draft.is_none(), |link| self.track_control(control, link, window)));
        }
        nav = nav.child(div().flex_1());
        if let Some(reason) = self.file.save_blocker() {
            let (reason, recovery) = Locale::for_config(&self.config).settings_load_blocker(reason);
            nav = nav
                .child(div().text_color(rgb(WARN())).child(self.tr("Save unavailable")))
                .child(div().mt_2().text_xs().text_color(rgb(DIM())).whitespace_normal()
                    .child(format!("{reason} {recovery}")));
        } else if self.local_draft.is_some() {
            nav = nav.child(div().text_xs().text_color(rgb(DIM())).child(self.tr("Apply or cancel the draft first.")));
        } else {
            let phase = self.save_state.get();
            let (hint, color) = match phase {
                SaveIndicator::Neutral => (None, DIM()),
                SaveIndicator::Edited => (Some("Applied for this session. Save changes to keep them."), WARN()),
                SaveIndicator::Succeeded => (Some("Last save succeeded."), DIM()),
                SaveIndicator::Failed(_) => (Some("Last save failed."), ERR()),
            };
            if let Some(message) = self.status.as_deref().or(hint.map(|message| self.tr(message))) {
                save_row += 1;
                nav = nav.child(div().mb_2().text_xs().text_color(rgb(color)).child(message.to_owned())
                    .when_some(match phase { SaveIndicator::Failed(reason) => Some(reason), _ => None }, |status, reason| {
                        status.child(div().mt_1().whitespace_normal().child(self.tr(reason.message())))
                    }));
            }
            nav = nav.child(self.control_button(
                SettingsControl::Save, "save", "Save changes",
                matches!(phase, SaveIndicator::Edited | SaveIndicator::Failed(_)), window, cx,
            ));
        }

        match reveal {
            Some(SettingsControl::Section(index)) => self.nav_scroll.scroll_to_item(1 + index),
            Some(SettingsControl::Save) => self.nav_scroll.scroll_to_item(save_row),
            Some(SettingsControl::Font) => self.appearance_scroll.scroll_to_item(1),
            Some(SettingsControl::Finder) => {} // in the fixed page heading
            // Both choices live below the hint and can wrap onto two rows.
            // Reveal that shelf, not the whole card (which can be taller
            // than the viewport and alternate between top and bottom).
            Some(SettingsControl::Language(_)) => self.language_scroll.scroll_to_bottom(),
            // Find is near the top of the first panel; do not try to fit the
            // whole panel into a viewport shorter than the panel itself.
            Some(SettingsControl::HotkeysSearch) => self.hotkeys_scroll.scroll_to_top_of_item(0),
            Some(SettingsControl::ChoosePreview | SettingsControl::ClearPreview | SettingsControl::ThemePack) | None => {}
        }

        let reveal_preview = match reveal {
            Some(SettingsControl::ChoosePreview) => Some(0),
            Some(SettingsControl::ClearPreview) => Some(1),
            _ => None,
        };
        let reveal_local = std::mem::take(&mut self.reveal_local);
        let body: AnyElement = match self.section {
            Section::Appearance => self.appearance(window, cx).into_any_element(),
            Section::ColorScheme => self.color_schemes(window.viewport_size().width < px(840.), window, cx).into_any_element(),
            Section::Profiles => match &self.local_draft {
                Some(draft) => self.local_editor(draft, profiles_compact, reveal_local, cx).into_any_element(),
                None => self.profiles(profiles_compact, reveal_preview, window, cx).into_any_element(),
            },
            Section::Hotkeys => self.hotkeys(hotkeys_compact, window, cx).into_any_element(),
            Section::Windows => self.windows_section(cx).into_any_element(),
            Section::Problems => self.problems().into_any_element(),
            Section::Terminal => self.terminal(cx).into_any_element(),
            Section::Language => div().id("language-scroll").flex().flex_col().flex_1().min_h_0()
                .overflow_y_scroll().track_scroll(&self.language_scroll)
                .child(self.language(window.viewport_size().width < px(840.), window, cx).flex_shrink_0())
                .into_any_element(),
        };

        div()
            .flex()
            .size_full()
            .bg(rgb(BG()))
            .text_sm()
            .font_family("Noto Sans CJK SC")
            .child(nav)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .when(hotkeys_compact || matches!(self.section, Section::Appearance | Section::ColorScheme | Section::Profiles | Section::Language | Section::Problems), |body| body.min_w_0())
                    .p_4()
                    .when(hotkeys_compact || profiles_compact || (self.section == Section::Language && viewport_width < px(400.)),
                        |body| body.px(px(8.)))
                    .gap_3()
                    .child(div().flex().flex_wrap().items_center().justify_between().gap_1()
                        .child(div().text_xl().text_color(rgb(TEXT())).child(self.tr(self.section.label())))
                        .when(self.can_find_section(), |d| d.child(self.control_button(SettingsControl::Finder,
                            "find-settings-section", "Find section", false, window, cx))))
                    .child(div().flex_1().min_h_0().flex().flex_col().child(body)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, Locale, Profile, ProfileKind, ProfileRows, Recording, Section, SettingsControl,
        SettingsView, step_settings_focus};
    use purrminal_config::ProfileGroup;

    #[test]
    fn sequence_completion_rejects_timers_from_cancelled_recordings_and_older_strokes() {
        use purrminal_keymap::KeySequence;

        for restarted_action in ["settings", "new-tab"] {
            let mut next_token = 0;
            let mut cancelled = Recording::new("settings", true);
            let cancelled_token = cancelled.push_sequence_stroke(&mut next_token, "Ctrl-Shift-F7");
            drop(cancelled);

            let mut recording = Recording::new(restarted_action, true);
            assert_eq!(recording.take_sequence(cancelled_token), None);
            let first = recording.push_sequence_stroke(&mut next_token, "Ctrl-Shift-F8");
            assert_eq!(recording.take_sequence(cancelled_token), None);
            assert_eq!(recording.strokes.len(), 1);

            let latest = recording.push_sequence_stroke(&mut next_token, "Ctrl-Shift-F9");
            assert_eq!(recording.take_sequence(first), None);
            assert_eq!(recording.strokes.len(), 2);
            assert_eq!(recording.take_sequence(latest), Some(
                KeySequence::parse("Ctrl-Shift-F8 Ctrl-Shift-F9").unwrap()
            ));
            assert_eq!(recording.take_sequence(latest), None);
        }
    }


    #[test]
    fn profiles_preview_is_a_real_keyboard_stop_without_write_permission() {
        use SettingsControl::{ChoosePreview, ClearPreview, Finder, Save, Section as Nav};
        for (can_save, following) in [(true, Save), (false, Finder)] {
            for has_preview in [false, true] {
                let step = |from, back| step_settings_focus(Section::Profiles, can_save, true, has_preview, Some(from), back);
                assert_eq!(step(Nav(7), false), ChoosePreview);
                assert_eq!(step(ChoosePreview, true), Nav(7));
                let last = if has_preview { ClearPreview } else { ChoosePreview };
                assert_eq!(step(last, false), following);
                assert_eq!(step(following, true), last);
                if has_preview {
                    assert_eq!(step(ChoosePreview, false), ClearPreview);
                    assert_eq!(step(ClearPreview, true), ChoosePreview);
                }
                for section in Section::ALL.into_iter().filter(|s| *s != Section::Profiles) {
                    assert!(!super::settings_controls(section, can_save, true, has_preview)
                        .any(|control| matches!(control, ChoosePreview | ClearPreview)));
                }
            }
        }
    }

    #[test]
    fn local_theme_preview_control_is_read_only_and_only_offered_on_linux() {
        for can_save in [false, true] {
            assert_eq!(super::settings_controls(Section::ColorScheme, can_save, true, false)
                .any(|c| c == SettingsControl::ThemePack), cfg!(target_os = "linux"));
            assert!(!super::settings_controls(Section::Profiles, can_save, true, true)
                .any(|c| c == SettingsControl::ThemePack));
        }
    }

    #[test]
    fn finder_stop_disappears_while_an_editor_owns_input() {
        use SettingsControl::{Finder, Font, Section as Nav};
        assert_eq!(step_settings_focus(Section::Appearance, false, true, false, Some(Font), false), Finder);
        assert_eq!(step_settings_focus(Section::Appearance, false, false, false, Some(Font), false), Nav(0));
    }

    #[test]
    fn language_focus_order_and_wrap_are_reversible() {
        use SettingsControl::{Finder, Language, Save, Section as Nav};
        let order = [Nav(0), Nav(1), Nav(2), Nav(3), Nav(4), Nav(5), Nav(6), Nav(7), Language(0), Language(1), Save, Finder];
        let step = |current, back| step_settings_focus(Section::Language, true, true, false, current, back);
        assert_eq!(step(None, false), order[0]);
        assert_eq!(step(None, true), *order.last().unwrap());
        for (index, here) in order.into_iter().enumerate() {
            assert_eq!(step(Some(here), false), order[(index + 1) % order.len()]);
            assert_eq!(step(Some(here), true), order[(index + order.len()-1) % order.len()]);
        }
    }

    #[test]
    fn draft_reveal_keeps_visible_rows_still_and_prioritizes_input_in_tiny_viewports() {
        use gpui::px;
        let reveal = |start, end, y, max| super::draft_reveal_y(px(100.)..px(200.),
            px(start)..px(end), px(y), px(max));
        assert_eq!(reveal(260., 320., 0., 240.), Some(px(-122.)));
        assert_eq!(reveal(260., 320., -120., 240.), Some(px(-122.)));
        assert_eq!(reveal(260., 320., -122., 240.), None);
        assert_eq!(reveal(260., 320., -210., 240.), Some(px(-158.)));
        assert_eq!(reveal(110., 160., 0., 0.), None);
        assert_eq!(reveal(160., 290., 0., 200.), Some(px(-92.)));
        assert_eq!(reveal(160., 290., -92., 200.), None);
        assert_eq!(reveal(270., 330., 0., 95.), Some(px(-95.)));
    }

    #[test]
    fn profiles_reflow_below_desktop_width_without_resizing_unrelated_sections() {
        for (width, compact, thin_rail) in [(360., true, true), (499., true, true),
                (500., true, false), (520., true, false), (839., true, false),
                (840., false, false), (1080., false, false)] {
            for section in Section::ALL {
                assert_eq!(section.compact_profiles(gpui::px(width)), section == Section::Profiles && compact);
                for theme_pack_open in [false, true] {
                    assert_eq!(section.narrow_navigation(gpui::px(width), theme_pack_open),
                        (matches!(section, Section::Profiles | Section::Hotkeys)
                            || (section == Section::ColorScheme && theme_pack_open)) && thin_rail);
                }
            }
        }
    }

    #[test]
    fn compact_hotkeys_pages_results_but_does_not_claim_find_caret_keys() {
        for section in Section::ALL {
            for width in [360., 520., 839., 840., 1024.] {
                for key in ["pageup", "pagedown"] {
                    assert_eq!(section.scrolls_with_key(key, gpui::px(width)),
                        section == Section::Problems || (section == Section::Hotkeys && width < 840.));
                }
                for key in ["home", "end"] {
                    assert_eq!(section.scrolls_with_key(key, gpui::px(width)), section == Section::Problems);
                }
                assert!(!section.scrolls_with_key("tab", gpui::px(width)));
            }
        }
    }

    #[test]
    fn hotkeys_find_joins_both_tab_directions_only_on_its_page() {
        use SettingsControl::{HotkeysSearch as Find, Save, Section as Nav};

        for (can_save, following) in [(true, Save), (false, SettingsControl::Finder)] {
            let step = |current, back| step_settings_focus(Section::Hotkeys, can_save, true, false, current, back);
            assert_eq!(step(Some(Nav(7)), false), Find);
            assert_eq!(step(Some(Find), false), following);
            assert_eq!(step(Some(following), true), Find);
            assert_eq!(step(Some(Find), true), Nav(7));
            assert_ne!(step_settings_focus(Section::Appearance, can_save, true, false, Some(Nav(7)), false), Find);
        }
    }

    #[test]
    fn focus_skips_hidden_options_and_unavailable_save() {
        use SettingsControl::{Language, Save, Section as Nav};
        assert_eq!(step_settings_focus(Section::Language, false, true, false, Some(Language(1)), false), SettingsControl::Finder);
        assert_eq!(step_settings_focus(Section::Language, false, true, false, Some(SettingsControl::Finder), true), Language(1));
        use SettingsControl::Font;
        assert_eq!(step_settings_focus(Section::Appearance, true, true, false, Some(Nav(7)), false), Font);
        assert_eq!(step_settings_focus(Section::Appearance, true, true, false, Some(Font), false), Save);
        assert_eq!(step_settings_focus(Section::Appearance, false, true, false, Some(Font), false), SettingsControl::Finder);
        assert_eq!(step_settings_focus(Section::Appearance, false, true, false, Some(SettingsControl::Finder), true), Font);
        assert_eq!(step_settings_focus(Section::Appearance, false, true, false, Some(Language(1)), true), SettingsControl::Finder);
    }

    #[test]
    fn only_a_blank_command_uses_the_localized_default_shell_label() {
        use purrminal_config::LocalOptions;
        for (locale, fallback) in [(Locale::English, "Default shell"), (Locale::SimplifiedChinese, "默认 shell")] {
            for command in ["", " \t ", "\u{2003}", "Default shell", "  Default shell  ", "Rename", "测试 shell"] {
                let p = Profile::new("test:local", "Synthetic", ProfileKind::Local(LocalOptions {
                    command: command.into(), ..Default::default()
                }));
                assert_eq!(SettingsView::describe(&p, locale), if command.trim().is_empty() { fallback } else { command });
            }
        }
    }

    #[test]
    fn profile_list_lists_orphans_and_each_declared_group_once() {
        let local = |id: &str, name: &str, group: Option<&str>, weight| {
            let mut p = Profile::new(id, name, ProfileKind::Local(Default::default()));
            p.group = group.map(str::to_owned);
            p.weight = weight;
            p
        };
        let group = |id: &str, name: &str| ProfileGroup {
            id: id.into(),
            name: name.into(),
            ..ProfileGroup::default()
        };
        let config = Config {
            groups: vec![group("ops", "Primary ops"), group("other", "Other"), group("ops", "Duplicate")],
            profiles: vec![
                local("missing-later", "Z", Some("missing"), 0),
                local("main", "Main", Some("ops"), 10),
                local("missing-first", "A", Some("missing"), 0),
                local("upper", "Upper", Some("Missing"), 0),
                local("empty", "Empty", Some(""), 0),
                local("unassigned", "Unassigned", None, 0),
                local("other", "Other", Some("other"), 0),
                local("missing-weight", "Z", Some("missing"), -1),
            ],
            ..Config::default()
        };
        let groups = SettingsView::profile_groups(&config, Locale::English);
        let mut rows = ProfileRows::new(&config.profiles);
        let actual: Vec<_> = groups.iter().map(|(gid, heading, missing)| {
            let indexed = rows.take_group(*gid);
            let reference = config.profiles_in_group(*gid);
            assert_eq!(indexed.len(), reference.len());
            for (a, b) in indexed.iter().zip(reference) {
                assert!(std::ptr::eq(*a, b));
                assert_eq!(rows.conflicting(&a.id), config.resolve_profile(&a.id).is_err());
            }
            let ids: Vec<_> = indexed.into_iter().map(|p| p.id.as_str()).collect();
            (heading.as_str(), *missing, ids)
        }).collect();
        assert_eq!(actual, vec![
            ("UNGROUPED", false, vec!["unassigned"]),
            ("PRIMARY OPS", false, vec!["main"]),
            ("OTHER", false, vec!["other"]),
            ("MISSING GROUP: \"missing\"", true, vec!["missing-weight", "missing-first", "missing-later"]),
            ("MISSING GROUP: \"Missing\"", true, vec!["upper"]),
            ("MISSING GROUP: \"\"", true, vec!["empty"]),
        ]);

        let mut config = config;
        let id = "Missing\"\\\n中";
        config.groups.push(group("literal", r#"MISSING GROUP: "MISSING""#));
        config.profiles.push(local("escaped", "Escaped", Some(id), 0));

        let zh = SettingsView::profile_groups(&config, Locale::SimplifiedChinese);
        for (gid, expected, is_missing) in [
            ("literal", r#"MISSING GROUP: "MISSING""#, false),
            ("Missing", r#"缺失分组："Missing""#, true),
            ("", r#"缺失分组："""#, true),
            (id, r#"缺失分组："Missing\"\\\n中""#, true),
        ] {
            let (_, heading, missing) = zh.iter().find(|(key, _, _)| *key == Some(gid)).unwrap();
            assert_eq!(heading, expected);
            assert_eq!(*missing, is_missing);
        }
    }

    #[test]
    fn profile_row_index_keeps_ties_and_detects_ids_across_groups() {
        use purrminal_config::LocalOptions;
        let local = |id, group: Option<&str>| {
            let mut p = Profile::new(id, "同名", ProfileKind::Local(LocalOptions::default()));
            p.group = group.map(str::to_owned);
            p
        };
        let profiles = vec![local("same", None), local("SAME", None),
            local("same", Some("")), local("same", Some("orphan"))];
        let mut rows = ProfileRows::new(&profiles);
        let ungrouped = rows.take_group(None);
        assert!(std::ptr::eq(ungrouped[0], &profiles[0]));
        assert!(std::ptr::eq(ungrouped[1], &profiles[1]));
        assert!(std::ptr::eq(rows.take_group(Some(""))[0], &profiles[2]));
        assert!(std::ptr::eq(rows.take_group(Some("orphan"))[0], &profiles[3]));
        assert!(rows.conflicting("same"));
        assert!(!rows.conflicting("SAME"));
    }

}

/// Keycaps for a key sequence: each stroke's parts, strokes spaced apart.
fn sequence_caps(seq: &purrminal_keymap::KeySequence, stroke: Option<u32>, wrap: bool) -> Div {
    let c = crate::design::tk().c;
    let mut out = div().flex().flex_row().items_center().gap(px(6.))
        .when(wrap, |seq| seq.min_w_0().flex_wrap());
    for (i, k) in seq.0.iter().enumerate() {
        if i > 0 {
            out = out.child(div().text_xs().text_color(rgb(c.text_faint)).child("›"));
        }
        let text = k.to_string();
        let parts: Vec<String> = match text.strip_suffix("--") {
            Some(head) if !head.is_empty() => head.split('-').map(String::from).chain(["-".to_string()]).collect(),
            _ => text.split('-').map(String::from).collect(),
        };
        let mut caps = div().flex().flex_row().items_center().gap(px(3.))
            .when(wrap, |caps| caps.min_w_0().flex_wrap());
        for p in parts {
            let cap = crate::design::components::kbd(p);
            caps = caps.child(match stroke { Some(col) => cap.border_color(rgb(col)).text_color(rgb(col)), None => cap });
        }
        out = out.child(caps);
    }
    out
}
