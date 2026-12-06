//! A GPUI settings view for purrminal, driven entirely by `purrminal-config`.
//!
//! ```ignore
//! let view = cx.new(|cx| SettingsView::new(config, file, focus, save_state, cx));
//! cx.subscribe(&view, |app, _, ev: &SettingsEvent, cx| match ev {
//!     SettingsEvent::Changed(cfg) => app.apply_config(cfg.clone(), cx),
//!     _ => {}
//! }).detach();
//! ```
//!
//! Layout (design system "VECTOR"): a nav rail with section plates, a search
//! field that matches every row (see `settings_index`), grouped chamfered
//! panels in the middle, and a live window preview on wide windows. Sections:
//! Appearance, Terminal, Color scheme, Profiles & connections, Hotkeys,
//! Language, Problems (from `Config::validate()`) and About. Local profile
//! editing keeps a draft separate from live settings and from the config file.

use crate::{config_file::{ConfigFile, SaveFailure}, import_preview::{self, ImportPreview}};
use crate::design::{self, components as dc, tk, tokens::{Cuts, UiTheme, cut, elevation, typ}};
use crate::i18n::Locale;
use crate::input::normalize_key;
use crate::line_edit::{Entry, entry_run};
use crate::settings_index;
use crate::settings_local_profile::{Draft, DraftProblem, Field};
use crate::terminal_ime::{byte_at_utf16, defer_key_to_platform, valid_range};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::{cell::{Cell, OnceCell}, ops::Range, path::PathBuf, rc::Rc, time::Duration};
use purrminal_config::{CursorMotion,
    Bell, ColorSchemeMode, Config, CursorShape, Issue, Profile, ProfileKind, Severity, TabsLocation,
    step_font_size, step_scrollback_lines,
};

pub use crate::settings_index::Section;

/// Width at which the live preview column appears beside the section body.
const PREVIEW_MIN_WIDTH: f32 = 1180.;
const RAIL_WIDTH: f32 = 236.;

#[derive(Clone, Debug)]
pub enum SettingsEvent {
    /// Emitted after every edit so the app can apply it live.
    Changed(Config),
    Saved(PathBuf),
    SaveFailed(SaveFailure),
    /// About → "Run first-run setup".
    RunOnboarding,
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

#[derive(Clone, Copy)]
enum PreviewActivity {
    Choosing,
    Reading,
}

enum PreviewError {
    ChooseFile,
    MultipleFiles,
    Read(import_preview::ReadError),
}

pub struct SettingsView {
    config: Config,
    issues: OnceCell<Vec<Issue>>,
    file: ConfigFile,
    section: Section,
    save_state: Rc<Cell<SaveIndicator>>,
    status: Option<String>,
    scheme_scroll: ScrollHandle,
    preview: Option<ImportPreview>,
    preview_error: Option<PreviewError>,
    preview_activity: Option<PreviewActivity>,
    preview_ticket: u64,
    local_draft: Option<Draft>,
    settings_focus: FocusHandle,
    name_focus: FocusHandle,
    program_focus: FocusHandle,
    search: Entry,
    search_focus: FocusHandle,
    search_selected: usize,
    /// Row key jumped to from search, with a generation so the flash restarts.
    highlight: Option<(String, u64)>,
    highlight_gen: u64,
    fonts: Option<Vec<String>>,
    body_scroll: ScrollHandle,
    /// Set by a search jump; the highlighted row scrolls itself into view once.
    scroll_pending: Rc<Cell<bool>>,
    /// Keybinding editor: the action being recorded, if any.
    recording: Option<Recording>,
    /// The action whose binding just changed (row flash).
    rebound: Option<String>,
    /// Keybinding editor: list only actions in conflict.
    conflicts_only: bool,
}

/// A keybinding being recorded. `captured` waits for a decision only when
/// it clashes with another action; a clean chord is applied at once.
struct Recording {
    action: String,
    captured: Option<purrminal_keymap::KeySequence>,
    clashes: Vec<crate::keybind_edit::Clash>,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

// Tabby-like dark chrome.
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
fn ERR() -> u32 { crate::design::tk().c.danger }

impl SettingsView {
    pub(crate) fn new(
        config: Config, file: ConfigFile, settings_focus: FocusHandle,
        save_state: Rc<Cell<SaveIndicator>>, cx: &mut Context<Self>,
    ) -> Self {
        Self {
            config,
            issues: OnceCell::new(),
            file,
            section: Section::Appearance,
            save_state,
            status: None,
            scheme_scroll: ScrollHandle::new(),
            preview: None,
            preview_error: None,
            preview_activity: None,
            preview_ticket: 0,
            local_draft: None,
            settings_focus,
            name_focus: cx.focus_handle(),
            program_focus: cx.focus_handle(),
            search: Entry::default(),
            search_focus: cx.focus_handle(),
            search_selected: 0,
            highlight: None,
            highlight_gen: 0,
            fonts: None,
            body_scroll: ScrollHandle::new(),
            scroll_pending: Rc::new(Cell::new(false)),
            recording: None,
            rebound: None,
            conflicts_only: false,
        }
    }

    fn tr<'a>(&self, text: &'a str) -> &'a str {
        Locale::for_config(&self.config).text(text)
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn editing_local_profile(&self) -> bool { self.local_draft.is_some() }

    pub fn section_label(&self) -> &'static str { self.section.label() }

    /// Actions the captured (undecided) binding clashes with.
    pub fn pending_clashes(&self) -> Vec<String> {
        self.recording.as_ref().map(|r| r.clashes.iter().map(|c| c.action.clone()).collect()).unwrap_or_default()
    }

    /// The keybinding editor is capturing keys; route raw key presses here.
    pub fn recording_hotkey(&self) -> bool {
        self.recording.as_ref().is_some_and(|r| r.captured.is_none()) && self.section == Section::Hotkeys
    }

    pub(crate) fn on_record_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if ev.is_held {
            return;
        }
        let Some(rec) = self.recording.as_mut() else { return };
        let m = ev.keystroke.modifiers;
        let key = normalize_key(&ev.keystroke.key);
        match crate::keybind_edit::capture(m.control, m.alt, m.shift, m.platform, &key) {
            crate::keybind_edit::Capture::Wait => {}
            crate::keybind_edit::Capture::Cancel => {
                self.recording = None;
                cx.notify();
            }
            crate::keybind_edit::Capture::Chord(text) => {
                let Ok(seq) = purrminal_keymap::KeySequence::parse(&text) else { return };
                let km = self.config.keymap(purrminal_keymap::Platform::current());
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
        }
    }

    /// Assign `seq` to `action`; `take` also removes it from clashing actions.
    fn bind_hotkey(&mut self, action: &str, seq: &purrminal_keymap::KeySequence, take: bool, cx: &mut Context<Self>) {
        let km = self.config.keymap(purrminal_keymap::Platform::current());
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

    fn start_recording(&mut self, action: &str, cx: &mut Context<Self>) {
        self.recording = Some(Recording { action: action.to_string(), captured: None, clashes: Vec::new() });
        self.rebound = None;
        cx.notify();
    }

    pub fn set_section(&mut self, s: Section, cx: &mut Context<Self>) {
        if self.local_draft.is_some() { return; }
        if self.section == Section::Profiles && s != Section::Profiles {
            self.clear_preview(cx);
        }
        if self.section != s {
            self.body_scroll.set_offset(point(px(0.), px(0.)));
        }
        self.section = s;
        cx.notify();
    }

    fn issues(&self) -> &[Issue] {
        self.issues.get_or_init(|| self.config.validate())
    }

    fn config_changed(&mut self, cx: &mut Context<Self>) {
        self.issues.take();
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
        self.preview_ticket = self.preview_ticket.wrapping_add(1);
        self.preview_activity = None;
        self.preview = None;
        self.preview_error = None;
        cx.notify();
    }

    fn begin_preview(&mut self, activity: PreviewActivity, cx: &mut Context<Self>) -> u64 {
        self.preview_ticket = self.preview_ticket.wrapping_add(1);
        self.preview_activity = Some(activity);
        cx.notify();
        self.preview_ticket
    }

    fn choose_preview_file(&mut self, cx: &mut Context<Self>) {
        if self.preview_activity.is_some() {
            return;
        }
        let ticket = self.begin_preview(PreviewActivity::Choosing, cx);
        let selected = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.tr("Choose a Tabby YAML configuration").into()),
        });
        cx.spawn(async move |weak, cx| {
            let result = selected.await;
            let _ = weak.update(cx, |view, cx| {
                if view.preview_ticket != ticket {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => view.set_preview_paths(&paths, cx),
                    Ok(Ok(_)) => {
                        view.preview_activity = None;
                        cx.notify();
                    }
                    _ => {
                        view.preview_activity = None;
                        view.preview_error = Some(PreviewError::ChooseFile);
                        cx.notify();
                    }
                }
            });
        }).detach();
    }

    fn set_preview_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        // A selection/drop replaces the visible result, even if the new
        // request is rejected. Merely opening the chooser does not.
        self.preview = None;
        self.preview_error = None;
        let ticket = self.begin_preview(PreviewActivity::Reading, cx);
        let [path] = paths else {
            self.preview_activity = None;
            self.preview_error = Some(PreviewError::MultipleFiles);
            cx.notify();
            return;
        };
        let path = path.clone();
        let read = cx.background_executor().spawn(async move { import_preview::read_preview(&path) });
        cx.spawn(async move |weak, cx| {
            let result = read.await;
            let _ = weak.update(cx, |view, cx| {
                if view.preview_ticket != ticket {
                    return;
                }
                view.preview_activity = None;
                match result {
                    Ok(preview) => view.preview = Some(preview),
                    Err(error) => view.preview_error = Some(PreviewError::Read(error)),
                }
                cx.notify();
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
                _ => {}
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
                _ => if let Some(text) = ev.keystroke.key_char.as_deref() && !text.is_empty() {
                    if draft.entry_mut().insert(text) { draft.problem = None; }
                }
            }
        }
        cx.notify();
    }

    // ---------- search ----------

    /// Settings owns the keyboard while a draft is open or the search field is focused.
    pub(crate) fn owns_keys(&self, window: &Window) -> bool {
        self.local_draft.is_some() || self.search_focus.is_focused(window)
    }

    pub(crate) fn on_owned_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.local_draft.is_some() {
            self.on_local_key(ev, window, cx);
        } else {
            self.on_search_key(ev, window, cx);
        }
    }

    pub(crate) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.local_draft.is_some() { return; }
        self.search.select_all();
        window.focus(&self.search_focus);
        cx.notify();
    }

    fn query_active(&self) -> bool {
        !self.search.presented().trim().is_empty()
    }

    fn hits(&self) -> Vec<settings_index::Hit> {
        settings_index::search(&self.search.presented(), Locale::for_config(&self.config), purrminal_keymap::ACTIONS)
    }

    fn is_highlighted(&self, key: &str) -> bool {
        self.highlight.as_ref().is_some_and(|(k, _)| k == key)
    }

    fn jump_to(&mut self, section: Section, key: String, window: &mut Window, cx: &mut Context<Self>) {
        self.set_section(section, cx);
        self.highlight_gen = self.highlight_gen.wrapping_add(1);
        self.highlight = Some((key, self.highlight_gen));
        self.scroll_pending.set(true);
        self.search = Entry::default();
        self.search_selected = 0;
        window.focus(&self.settings_focus);
        cx.notify();
    }

    fn on_search_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = normalize_key(&ev.keystroke.key);
        let m = ev.keystroke.modifiers;
        let plain = !m.control && !m.platform && !m.alt;
        if self.search.composition.active() && plain {
            return; // The platform owns the pending IME candidate.
        }
        if plain && defer_key_to_platform(
            cfg!(target_os = "windows"), false, false, &key, ev.keystroke.key_char.as_deref(),
        ) { return; }
        cx.stop_propagation();
        let before = self.search.text().to_owned();
        if (m.control || m.platform) && !m.alt {
            match key.as_str() {
                "a" | "f" => self.search.select_all(),
                "v" => if let Some(text) = cx.read_from_clipboard().and_then(|clip| clip.text()) {
                    let line = text.lines().next().unwrap_or_default().to_owned();
                    self.search.insert(&line);
                },
                "c" => if let Some(text) = self.search.copyable_selection() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
                },
                _ => {}
            }
        } else if !m.alt {
            let hits = self.hits();
            match key.as_str() {
                "escape" => {
                    if self.search.text().is_empty() {
                        window.focus(&self.settings_focus);
                    } else {
                        self.search = Entry::default();
                    }
                }
                "enter" => if let Some(hit) = hits.get(self.search_selected.min(hits.len().saturating_sub(1))).cloned() {
                    return self.jump_to(hit.section, hit.key, window, cx);
                },
                "up" => self.search_selected = self.search_selected.saturating_sub(1),
                "down" => self.search_selected = (self.search_selected + 1).min(hits.len().saturating_sub(1)),
                "left" | "right" | "home" | "end" => self.search.move_to(&key, m.shift),
                "backspace" | "delete" => { self.search.delete(key == "delete"); }
                "tab" => {}
                _ => if let Some(text) = ev.keystroke.key_char.as_deref() && !text.is_empty() {
                    self.search.insert(text);
                }
            }
        }
        if self.search.text() != before {
            self.search_selected = 0;
            self.body_scroll.set_offset(point(px(0.), px(0.)));
        }
        cx.notify();
    }

    /// Detected monospace families, read once per Settings view.
    fn mono_fonts(&mut self, window: &Window) -> Vec<String> {
        if self.fonts.is_none() {
            self.fonts = Some(design::preview::mono_font_names(window.text_system().all_font_names()));
        }
        self.fonts.clone().unwrap_or_default()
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
        let c = tk().c;
        div()
            .id(id.into())
            .relative()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .h(px(28.))
            .px(px(12.))
            .bg(rgb(if active { c.accent_wash } else { c.sunken }))
            .border_1()
            .border_color(rgb(if active { c.accent } else { c.line_strong }))
            .text_color(rgb(c.text))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(c.hover)).border_color(rgb(c.accent)))
            .active(move |s| s.bg(rgb(c.pressed)))
            .child(dc::text_style(div(), typ::SMALL).child(self.tr(label).to_owned()))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| f(this, window, cx)))
    }

    /// A settings row: label and hint on the left, a control on the right.
    /// Rows jumped to from search carry an accent bar that fades in.
    fn row(&self, key: &str, label: &str, hint: &str, control: impl IntoElement) -> Stateful<Div> {
        let c = tk().c;
        let highlight = self.highlight.as_ref().filter(|(k, _)| k == key).map(|(_, g)| *g);
        div()
            .id(SharedString::from(format!("row-{key}")))
            .relative()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .px(px(16.))
            .py(px(10.))
            .min_h(px(54.))
            .when(highlight.is_some(), |d| d.bg(rgb(c.accent_wash)).child(self.scroll_anchor()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(dc::text_style(div(), typ::BODY).text_color(rgb(c.text)).child(self.tr(label).to_owned()))
                    .when(!hint.is_empty(), |d| d.child(dc::text_style(div(), typ::SMALL)
                        .whitespace_normal().text_color(rgb(c.text_muted)).child(self.tr(hint).to_owned()))),
            )
            .child(div().flex_shrink_0().child(control))
            .when_some(highlight, |d, generation| d.child(dc::animated(
                div().absolute().left_0().top_0().bottom_0().w(px(3.)).bg(rgb(c.accent)),
                ElementId::NamedInteger("row-flash".into(), generation),
                Animation::new(Duration::from_millis(900)),
                1.,
                |el, t| el.opacity(0.25 + 0.75 * design::tokens::easing::enter(t)),
            )))
    }

    /// Invisible layer in a highlighted row that scrolls the body to it once.
    fn scroll_anchor(&self) -> impl IntoElement + use<> {
        let handle = self.body_scroll.clone();
        let pending = self.scroll_pending.clone();
        canvas(move |bounds, window, _| {
            if pending.replace(false) {
                let view = handle.bounds();
                let offset = handle.offset();
                let delta = bounds.origin.y - (view.origin.y + px(56.));
                handle.set_offset(point(offset.x, (offset.y - delta).min(px(0.))));
                window.refresh();
            }
        }, |_, _, _, _| {}).absolute().top_0().left_0().size_full()
    }

    /// A row whose control sits below the label (pickers, previews).
    fn row_block(&self, key: &str, label: &str, hint: &str, content: impl IntoElement) -> Stateful<Div> {
        let mut row = self.row(key, label, hint, div());
        row.style().align_items = Some(AlignItems::Stretch);
        row.flex_col().gap(px(10.)).child(content)
    }

    /// A titled group of rows inside one chamfered panel.
    fn group(&self, index: &str, title: &str, meta: impl Into<SharedString>, rows: Vec<AnyElement>) -> Div {
        let c = tk().c;
        let mut body = dc::panel(Cuts::diagonal(cut::MD), c.raised, c.surface, elevation::FLAT)
            .flex()
            .flex_col()
            .min_w_0();
        for (i, r) in rows.into_iter().enumerate() {
            body = body.child(div().min_w_0().when(i > 0, |d| d.border_t_1().border_color(rgb(c.line))).child(r));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .min_w_0()
            .child(dc::section_header(index.to_owned(), self.tr(title), meta))
            .child(body)
    }

    fn segmented<T: Copy + PartialEq + 'static>(
        &self,
        id: &str,
        current: T,
        options: &[(T, &'static str)],
        cx: &mut Context<Self>,
        set: impl Fn(&mut Config, T) + Clone + 'static,
    ) -> Div {
        let c = tk().c;
        let mut d = div().flex().flex_row().flex_wrap().p(px(2.)).gap(px(2.)).bg(rgb(c.sunken))
            .border_1().border_color(rgb(c.line));
        for (i, (v, label)) in options.iter().enumerate() {
            let v = *v;
            let set = set.clone();
            let on = v == current;
            d = d.child(
                div()
                    .id(SharedString::from(format!("{id}-{i}")))
                    .relative()
                    .h(px(24.))
                    .px(px(11.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(on, |s| s.bg(rgb(c.raised)).text_color(rgb(c.text)))
                    .when(!on, |s| s.text_color(rgb(c.text_muted)).hover(move |s| s.bg(rgb(c.hover)).text_color(rgb(c.text))))
                    .child(dc::text_style(div(), typ::SMALL).child(self.tr(label).to_owned()))
                    .when(on, |s| s.child(div().absolute().left(px(6.)).right(px(6.)).bottom_0().h(px(2.)).bg(rgb(c.accent))))
                    .on_click(cx.listener(move |t, _: &ClickEvent, _, cx| {
                        if v != current { t.edit(cx, |c| set(c, v)); }
                    })),
            );
        }
        d
    }

    fn stepper_row(
        &self,
        (label, hint): (&'static str, &'static str),
        id: &'static str,
        value: String,
        cx: &mut Context<Self>,
        dec: impl Fn(&mut Config) + 'static,
        inc: impl Fn(&mut Config) + 'static,
    ) -> Stateful<Div> {
        let c = tk().c;
        let step = move |sid: String, glyph: &'static str| div()
            .id(SharedString::from(sid))
            .w(px(28.))
            .h(px(26.))
            .flex()
            .items_center()
            .justify_center()
            .text_color(rgb(c.text_muted))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(c.hover)).text_color(rgb(c.accent)))
            .active(move |s| s.bg(rgb(c.pressed)))
            .child(glyph);
        let control = div()
            .flex()
            .items_center()
            .bg(rgb(c.sunken))
            .border_1()
            .border_color(rgb(c.line))
            .child(step(format!("{id}-dec"), "−").on_click(cx.listener(move |t, _: &ClickEvent, _, cx| t.edit(cx, &dec))))
            .child(div().w(px(64.)).h(px(26.)).flex().items_center().justify_center()
                .border_l_1().border_r_1().border_color(rgb(c.line))
                .font_family(typ::MONO_FONT).text_color(rgb(c.text)).child(value))
            .child(step(format!("{id}-inc"), "+").on_click(cx.listener(move |t, _: &ClickEvent, _, cx| t.edit(cx, &inc))));
        self.row(id, label, hint, control)
    }

    fn choice_row<T: Copy + PartialEq + 'static>(
        &self,
        (label, hint): (&'static str, &'static str),
        id: &'static str,
        current: T,
        options: &[(T, &'static str)],
        cx: &mut Context<Self>,
        set: impl Fn(&mut Config, T) + Clone + 'static,
    ) -> Stateful<Div> {
        let control = self.segmented(id, current, options, cx, set);
        self.row(id, label, hint, control)
    }

    fn swatches(scheme: &purrminal_themes::ColorScheme, size: f32) -> Div {
        let mut d = div().flex().gap(px(2.));
        for c in scheme.colors.iter() {
            d = d.child(div().w(px(size)).h(px(size)).bg(rgb(c.to_u32())));
        }
        d
    }

    fn theme_picker(&self, cx: &mut Context<Self>) -> Div {
        let c = tk().c;
        let current = design::theme();
        let mut row = div().flex().flex_row().flex_wrap().gap(px(10.));
        for t in UiTheme::ALL {
            let tc = t.tokens().c;
            let on = t == current;
            row = row.child(
                div()
                    .id(SharedString::from(format!("ui-theme-{}", t.name().to_lowercase())))
                    .relative()
                    .w(px(132.))
                    .flex()
                    .flex_col()
                    .cursor_pointer()
                    .border_1()
                    .border_color(rgb(if on { c.accent } else { c.line }))
                    .hover(move |s| s.border_color(rgb(if on { c.accent } else { c.line_strong })))
                    .child(
                        div().h(px(58.)).bg(rgb(tc.canvas)).p(px(6.)).flex().flex_col().gap(px(4.))
                            .child(div().h(px(9.)).w_full().bg(rgb(tc.chrome)).flex()
                                .child(div().w(px(24.)).h_full().bg(rgb(tc.accent))))
                            .child(div().flex().flex_1().gap(px(4.))
                                .child(div().w(px(34.)).h_full().bg(rgb(tc.surface)).border_1().border_color(rgb(tc.line)))
                                .child(div().flex_1().h_full().bg(rgb(tc.raised)).border_1().border_color(rgb(tc.line))
                                    .p(px(4.)).flex().flex_col().gap(px(3.))
                                    .child(div().w(px(30.)).h(px(3.)).bg(rgb(tc.text)))
                                    .child(div().w(px(18.)).h(px(3.)).bg(rgb(tc.signal)))
                                    .child(div().w(px(24.)).h(px(3.)).bg(rgb(tc.text_faint))))),
                    )
                    .child(
                        div().px(px(8.)).py(px(5.)).bg(rgb(if on { c.accent_wash } else { c.sunken }))
                            .flex().items_center().justify_between()
                            .child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.text)).child(t.name()))
                            .child(dc::text_style(div(), typ::MICRO)
                                .text_color(rgb(if on { c.accent } else { c.text_faint })).child(t.code())),
                    )
                    .when(on, |d| d.child(div().absolute().top(px(4.)).right(px(4.)).child(dc::badge("ON", dc::Tone::Accent))))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let name = t.name().to_lowercase();
                        if this.config.appearance.ui_theme.as_deref() != Some(name.as_str()) || design::theme() != t {
                            this.edit(cx, move |c| c.appearance.ui_theme = Some(name));
                        }
                    })),
            );
        }
        row
    }

    fn font_picker(&self, fonts: &[String], cx: &mut Context<Self>) -> Div {
        let c = tk().c;
        let current = self.config.appearance.font.clone();
        let mut list: Vec<String> = Vec::new();
        if !fonts.iter().any(|f| f.eq_ignore_ascii_case(&current)) {
            list.push(current.clone());
        }
        list.extend(fonts.iter().cloned());
        let mut row = div().flex().flex_row().flex_wrap().gap(px(6.));
        for (i, name) in list.into_iter().enumerate() {
            let on = name.eq_ignore_ascii_case(&current);
            let pick = name.clone();
            row = row.child(
                div()
                    .id(("font-choice", i))
                    .h(px(28.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .bg(rgb(if on { c.accent_wash } else { c.sunken }))
                    .border_1()
                    .border_color(rgb(if on { c.accent } else { c.line }))
                    .hover(move |s| s.border_color(rgb(c.accent)))
                    .child(div().font_family(SharedString::from(name.clone())).text_size(px(13.))
                        .text_color(rgb(c.text)).child(name.clone()))
                    .child(div().font_family(SharedString::from(name.clone())).text_size(px(11.))
                        .text_color(rgb(if on { c.accent } else { c.text_faint })).child("0O1l{}"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if !this.config.appearance.font.eq_ignore_ascii_case(&pick) {
                            let pick = pick.clone();
                            this.edit(cx, move |c| c.appearance.font = pick);
                        }
                    })),
            );
        }
        row
    }

    fn inline_preview(&self) -> Div {
        let a = &self.config.appearance;
        let scheme = self.config.color_scheme_for(None, a.terminal_palette_uses_dark_slot());
        div().flex().flex_col().gap(px(10.))
            .child(design::preview::window_mock(a, &scheme, 150.))
            .child(design::preview::mock_caption(a, &scheme))
    }

    // ---------- sections ----------

    fn appearance(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let fonts = self.mono_fonts(window);
        let a = self.config.appearance.clone();
        let theme = design::theme();
        let motion_hint = if !a.reduced_motion && !design::motion_enabled() {
            "Off here, but the desktop or PURRMINAL_REDUCE_MOTION already reduces motion."
        } else {
            "Make every animation an instant change"
        };
        let narrow_preview = window.viewport_size().width < px(PREVIEW_MIN_WIDTH);
        div()
            .flex()
            .flex_col()
            .gap(px(22.))
            .when(narrow_preview, |d| d.child(self.group("LV", "Live preview", "AUTO", vec![
                div().p(px(14.)).child(self.inline_preview()).into_any_element(),
            ])))
            .child(self.group("A", "Interface", format!("{} · {}", theme.code(), theme.name().to_uppercase()), vec![
                self.row_block("ui-theme", "Interface theme", "Chrome colors for panels, tabs and the status bar",
                    self.theme_picker(cx)).into_any_element(),
                self.choice_row(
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
                ).into_any_element(),
            ]))
            .child(self.group("B", "Typography", format!("{} · {}PT", a.font.to_uppercase(), a.effective_font_size()), vec![
                self.stepper_row(
                    ("Font size", "Terminal font size in points"),
                    "font-size",
                    a.effective_font_size().to_string(),
                    cx,
                    |c| c.appearance.font_size = step_font_size(c.appearance.font_size, -1),
                    |c| c.appearance.font_size = step_font_size(c.appearance.font_size, 1),
                ).into_any_element(),
                self.row_block("font", "Font", "Monospace family used by terminals", self.font_picker(&fonts, cx)).into_any_element(),
            ]))
            .child(self.group("C", "Window & cursor", format!("{:.0}% · {:?}", a.opacity * 100.0, a.cursor).to_uppercase(), vec![
                self.stepper_row(
                    ("Window opacity", "Background opacity, 0.3 – 1.0"),
                    "opacity",
                    format!("{:.0}%", a.opacity * 100.0),
                    cx,
                    |c| c.appearance.opacity = ((c.appearance.opacity - 0.05).max(0.3) * 100.0).round() / 100.0,
                    |c| c.appearance.opacity = ((c.appearance.opacity + 0.05).min(1.0) * 100.0).round() / 100.0,
                ).into_any_element(),
                self.choice_row(
                    ("Cursor", "Cursor shape"),
                    "cursor",
                    a.cursor,
                    &[(CursorShape::Block, "Block"), (CursorShape::Beam, "Beam"), (CursorShape::Underline, "Underline")],
                    cx,
                    |c, v| c.appearance.cursor = v,
                ).into_any_element(),
                self.choice_row(
                    ("Blinking cursor", "Blink the cursor while focused"),
                    "blink", a.cursor_blink, &[(true, "On"), (false, "Off")], cx,
                    |c, v| c.appearance.cursor_blink = v,
                ).into_any_element(),
            ]))
            .child(self.group("D", "Motion", if design::motion_enabled() { "LIVE" } else { "REDUCED" }, vec![
                self.choice_row(
                    ("Cursor motion", "Fade the blink, or glide between cells"),
                    "cursor-motion", a.cursor_motion,
                    &[(CursorMotion::Off, "Off"), (CursorMotion::Smooth, "Smooth"), (CursorMotion::Glide, "Glide")], cx,
                    |c, v| c.appearance.cursor_motion = v,
                ).into_any_element(),
                self.choice_row(
                    ("Reduce motion", motion_hint),
                    "reduced-motion", a.reduced_motion, &[(false, "Off"), (true, "On")], cx,
                    |c, v| c.appearance.reduced_motion = v,
                ).into_any_element(),
            ]))
    }

    fn language(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        let hint = if self.file.save_blocker().is_some() {
            "Applies immediately for this session. Saving is unavailable."
        } else {
            "Applies immediately. Save changes to keep this language after restart."
        };
        let locale = Locale::for_config(&self.config);
        let row = self.choice_row(
            ("Interface language", hint),
            "interface-language", locale,
            &[(Locale::English, "English"), (Locale::SimplifiedChinese, "简体中文")], cx,
            |config, locale| config.appearance.language = Some(locale.tag().into()),
        ).when(narrow, |mut row| {
            // The long English hint must wrap above, rather than push the
            // language buttons past the right edge of Settings.
            row.style().align_items = Some(AlignItems::Stretch);
            row.flex_col().gap_2().whitespace_normal()
        });
        div().flex().flex_col().gap(px(22.))
            .child(self.group("A", "Interface", locale.tag().to_uppercase(), vec![row.into_any_element()]))
    }

    fn terminal(&self, cx: &mut Context<Self>) -> Div {
        let c = tk().c;
        let t = self.config.terminal.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(22.))
            .child(self.group("A", "Input", if t.warn_on_multiline_paste { "GUARDED" } else { "DIRECT" }, vec![
                self.choice_row(
                    ("Multiline paste", "Pasting multiple lines may run commands in the focused pane."),
                    "multiline-paste",
                    t.warn_on_multiline_paste,
                    &[(true, "Ask first"), (false, "Paste directly")],
                    cx,
                    |c, v| c.terminal.warn_on_multiline_paste = v,
                ).into_any_element(),
                self.choice_row(
                    ("Copy on select", "Copy the selection to the clipboard on release"),
                    "cos", t.copy_on_select, &[(true, "On"), (false, "Off")], cx,
                    |c, v| c.terminal.copy_on_select = v,
                ).into_any_element(),
                div().px(px(16.)).py(px(8.)).bg(rgb(c.sunken)).child(dc::text_style(div(), typ::SMALL)
                    .text_color(rgb(c.text_muted))
                    .child(self.tr("Takes effect now. Choose Save changes to keep it after restart.").to_owned()))
                    .into_any_element(),
            ]))
            .child(self.group("B", "Output", format!("{} LINES", t.effective_scrollback_lines()), vec![
                self.choice_row(
                    ("Bell", "Terminal bell"),
                    "bell",
                    t.bell,
                    &[(Bell::Off, "Off"), (Bell::Visual, "Visual"), (Bell::Audible, "Audible")],
                    cx,
                    |c, v| c.terminal.bell = v,
                ).into_any_element(),
                self.stepper_row(
                    ("Scrollback", "Lines kept per new terminal"),
                    "scrollback",
                    t.effective_scrollback_lines().to_string(),
                    cx,
                    |c| c.terminal.scrollback_lines = step_scrollback_lines(c.terminal.scrollback_lines, -5_000),
                    |c| c.terminal.scrollback_lines = step_scrollback_lines(c.terminal.scrollback_lines, 5_000),
                ).into_any_element(),
            ]))
    }

    fn color_schemes(&self, narrow: bool, wide: bool, cx: &mut Context<Self>) -> Div {
        let c = tk().c;
        let a = &self.config.appearance;
        let hint = if a.color_scheme_mode == ColorSchemeMode::Auto {
            "Uses the Dark scheme. System appearance is not tracked."
        } else {
            "Which scheme the list below edits"
        };
        let dark = a.terminal_palette_uses_dark_slot();
        let current = if dark { a.color_scheme.clone() } else { a.light_color_scheme.clone() };

        let mut all: Vec<purrminal_themes::ColorScheme> = a
            .custom_color_schemes
            .iter()
            .filter_map(|c| c.to_scheme().ok())
            .collect();
        all.extend(purrminal_themes::builtin_schemes().iter().cloned());
        let total = all.len();

        let mut grid = div()
            .id("scheme-list")
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(8.))
            .p(px(14.))
            .track_scroll(&self.scheme_scroll);
        for (i, s) in all.into_iter().enumerate() {
            let selected = s.name.eq_ignore_ascii_case(&current);
            let name = s.name.clone();
            grid = grid.child(
                div()
                    .id(("scheme", i))
                    .relative()
                    .w(px(if narrow { 180. } else { 200. }))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(8.))
                    .bg(rgb(s.background.to_u32()))
                    .border_1()
                    .border_color(rgb(if selected { c.accent } else { c.line }))
                    .cursor_pointer()
                    .hover(move |d| d.border_color(rgb(c.accent)))
                    .child(div().flex().items_center().justify_between().gap_2()
                        .child(div().truncate().text_color(rgb(s.foreground.to_u32())).child(s.name.clone()))
                        .when(selected, |d| d.child(dc::badge_on("ON", dc::Tone::Accent, s.background.to_u32()))))
                    .child(Self::swatches(&s, 9.0).flex_wrap())
                    .when(selected, |d| d.child(div().absolute().left_0().top_0().bottom_0().w(px(3.)).bg(rgb(c.accent))))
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

        let mode = self.choice_row(
            ("Mode", hint),
            "mode",
            a.color_scheme_mode,
            &[(ColorSchemeMode::Dark, "Dark"), (ColorSchemeMode::Light, "Light"), (ColorSchemeMode::Auto, "Auto")],
            cx,
            |c, v| c.appearance.color_scheme_mode = v,
        ).when(narrow, |mut row| {
            row.style().align_items = Some(AlignItems::Stretch);
            row.flex_col().gap_2().whitespace_normal()
        });
        div()
            .flex()
            .flex_col()
            .gap(px(22.))
            .child(self.group("A", "Mode", if dark { "DARK SLOT" } else { "LIGHT SLOT" }, vec![mode.into_any_element()]))
            .when(!wide, |d| d.child(self.group("LV", "Live preview", current.to_uppercase(), vec![
                div().p(px(14.)).child(self.inline_preview()).into_any_element(),
            ])))
            .child(self.group("B", "Terminal scheme", format!("{total} SCHEMES"), vec![
                self.row("scheme", "Terminal scheme", "Pick the ANSI palette for terminals",
                    dc::text_style(div(), typ::SMALL).font_family(typ::MONO_FONT).text_color(rgb(c.accent)).child(current.clone()))
                    .into_any_element(),
                grid.into_any_element(),
            ]))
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

    fn import_preview_panel(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let controls = div().flex().flex_shrink_0().items_center().gap_2()
            .child(self.button(
                "choose-tabby-yaml",
                "Choose YAML",
                self.preview_activity.is_none(),
                cx,
                |t, cx| t.choose_preview_file(cx),
            ))
            .when(self.preview.is_some() || self.preview_error.is_some() || self.preview_activity.is_some(), |bar| {
                bar.child(self.button("clear-tabby-preview", "Clear", false, cx, |t, cx| t.clear_preview(cx)))
            });
        let mut panel = div().id("tabby-yaml-preview").w_full().min_w_0()
            .flex().flex_col().gap_3().p_4().rounded_md()
            .border_1().border_color(rgb(crate::design::tk().c.line_strong)).bg(rgb(PANEL()))
            .on_drop(cx.listener(|t, paths: &ExternalPaths, _, cx| t.set_preview_paths(paths.paths(), cx)))
            .child(div().flex().justify_between().items_center().gap_3()
                .child(div().flex().flex_1().min_w_0().flex_col().gap_1()
                    .child(div().text_color(rgb(TEXT())).child(self.tr("Preview Tabby YAML")))
                    .child(div().w_full().whitespace_normal().text_xs().text_color(rgb(DIM()))
                        .child(self.tr("Choose or drop a YAML file. Preview only: no settings change and no connection opens."))))
                .child(controls));
        if let Some(activity) = self.preview_activity {
            let status = match activity {
                PreviewActivity::Choosing => "Waiting for file...",
                PreviewActivity::Reading => "Reading YAML…",
            };
            panel = panel.child(div().w_full().whitespace_normal().text_xs()
                .text_color(rgb(DIM())).child(self.tr(status)));
        }
        if let Some(error) = &self.preview_error {
            let message = match error {
                PreviewError::ChooseFile => self.tr("Could not open the file picker. Drop one YAML file here instead.").to_owned(),
                PreviewError::MultipleFiles => self.tr("Select one YAML file at a time.").to_owned(),
                PreviewError::Read(error) => Locale::for_config(&self.config).yaml_preview_error(*error),
            };
            panel = panel.child(div().w_full().whitespace_normal().text_color(rgb(ERR())).child(message));
        }
        let Some(preview) = &self.preview else { return panel; };
        let locale = Locale::for_config(&self.config);
        panel = panel.child(div().flex().flex_wrap().gap_2().text_color(rgb(ACCENT()))
            .children(locale.yaml_preview_counts(preview.total, preview.skipped, preview.warnings, preview.errors)
                .map(|count| div().flex_shrink_0().px_1().child(count))));
        if let Some(cap) = locale.yaml_preview_cap(preview.rows.len(), preview.total) {
            panel = panel.child(div().w_full().whitespace_normal().text_xs().text_color(rgb(DIM())).child(cap));
        }
        if preview.total == 0 {
            panel = panel.child(div().text_color(rgb(DIM())).child(self.tr("No supported profiles found in this file.")));
        }
        for row in &preview.rows {
            panel = panel.child(div().flex().items_center().gap_3().px_3().py_2().rounded_sm().bg(rgb(ROW()))
                .child(div().w(px(64.)).text_xs().text_color(rgb(ACCENT())).child(row.kind.to_uppercase()))
                .child(div().flex_1().min_w_0().overflow_hidden().text_color(rgb(TEXT())).child(row.name.clone()))
                .child(div().text_xs().text_color(rgb(DIM())).child(row.group_label(self.tr("Ungrouped"))))
                .when(row.needs_review, |d| {
                    d.child(div().text_xs().text_color(rgb(ERR())).child(self.tr("Needs review")))
                }));
        }
        panel
    }

    fn local_field(&self, field: Field, cx: &mut Context<Self>) -> Div {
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
        div().flex().flex_col().gap_1()
            .child(div().text_color(rgb(DIM())).child(self.tr(label)))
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

    fn local_editor(&self, draft: &Draft, cx: &mut Context<Self>) -> Div {
        div().max_w(px(620.)).flex().flex_col().gap_3().p_4().rounded_md().bg(rgb(PANEL()))
            .child(div().text_lg().text_color(rgb(TEXT())).child(
                self.tr(if draft.adding() { "New local profile" } else { "Rename local profile" })
            ))
            .child(div().text_color(rgb(DIM())).child(self.tr(if draft.adding() {
                "A local terminal only. Nothing runs until you open the profile."
            } else {
                "Only its name changes. The profile ID and launch options stay the same."
            })))
            .child(self.local_field(Field::Name, cx))
            .when(draft.adding(), |p| p.child(self.local_field(Field::Program, cx)))
            .when(draft.adding(), |p| p.child(div().text_xs().text_color(rgb(DIM()))
                .child(self.tr("Enter an executable name or path, without arguments."))))
            .child(div().text_xs().text_color(rgb(DIM())).child(self.tr("Ctrl+Enter applies the draft. Escape cancels.")))
            .when_some(draft.problem, |p, problem| p.child(div().w_full().whitespace_normal()
                .text_color(rgb(ERR())).child(self.tr(problem.label()))))
            .child(div().flex().gap_2()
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

    fn kind_tone(kind: &ProfileKind) -> dc::Tone {
        match kind {
            ProfileKind::Local(_) => dc::Tone::Accent,
            ProfileKind::Ssh(_) => dc::Tone::Success,
            ProfileKind::Serial(_) => dc::Tone::Warning,
            ProfileKind::Telnet(_) => dc::Tone::Info,
        }
    }

    fn profiles(&self, cx: &mut Context<Self>) -> Div {
        let c = tk().c;
        let writable = self.file.save_blocker().is_none();
        let locale = Locale::for_config(&self.config);
        let mut actions: Vec<AnyElement> = Vec::new();
        if writable {
            actions.push(self.row("add-local-profile", "Local profiles",
                "A local terminal only. Nothing runs until you open the profile.",
                self.action_button("add-local-profile", "Add local profile", false, cx,
                    |view, window, cx| view.open_local_draft(None, window, cx))).into_any_element());
        }
        actions.push(div().p(px(14.)).child(self.import_preview_panel(cx)).into_any_element());
        let mut out = div().flex().flex_col().gap(px(22.)).min_w_0()
            .child(self.group("A", "Actions", format!("{} PROFILES", self.config.profiles.len()), actions));
        let default_id = self.config.default_profile().id;
        let mut idx = 0usize;
        let mut rows = ProfileRows::new(&self.config.profiles);
        for (n, (gid, heading, missing)) in Self::profile_groups(&self.config, locale).into_iter().enumerate() {
            let ps = rows.take_group(gid);
            if ps.is_empty() {
                continue;
            }
            let heading = if gid.is_none() {
                self.tr("Ungrouped").to_uppercase()
            } else {
                heading
            };
            let meta = if missing { "MISSING".to_owned() } else { format!("{} PROFILES", ps.len()) };
            let mut items: Vec<AnyElement> = Vec::new();
            for p in ps {
                idx += 1;
                let conflicting_id = rows.conflicting(&p.id);
                let is_default = !conflicting_id && self.config.default_profile.as_deref() == Some(p.id.as_str());
                let is_fallback = !conflicting_id && !is_default && p.id == default_id;
                let id = p.id.clone();
                let rename_id = id.clone();
                let can_rename = writable && !conflicting_id && matches!(p.kind, ProfileKind::Local(_));
                let tone = Self::kind_tone(&p.kind);
                let badge = p.type_name().to_uppercase();
                let item = div()
                    .id(("profile-row", idx))
                    .relative()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px(px(16.))
                    .py(px(10.))
                    .hover(move |d| d.bg(rgb(c.hover)))
                    .child(
                        div().flex().flex_1().items_center().gap_3().min_w_0()
                            .child(div().w(px(60.)).flex_shrink_0().flex().child(dc::badge_on(badge, tone, c.raised)))
                            .child(div().flex().flex_col().flex_1().min_w_0()
                                .child(dc::text_style(div(), typ::BODY).text_color(rgb(c.text)).child(p.name.clone()))
                                .child(dc::text_style(div(), typ::SMALL).overflow_hidden().whitespace_nowrap().font_family(typ::MONO_FONT)
                                    .text_color(rgb(c.text_muted)).child(Self::describe(p, locale)))
                                .when(is_fallback, |detail| detail.child(dc::text_style(div(), typ::SMALL)
                                    .text_color(rgb(c.warning)).child(self.tr("Current fallback").to_owned())))),
                    )
                    .child(div().flex().items_center().gap_2().flex_shrink_0()
                        .when(can_rename, |controls| controls.child(self.action_button(
                            ("rename-local", idx), "Rename", false, cx,
                            move |view, window, cx| view.open_local_draft(Some(&rename_id), window, cx),
                        )))
                        .child(if conflicting_id {
                            div().id(("duplicate", idx)).px_2().py_1().text_color(rgb(c.danger))
                                .child(self.tr("Duplicate ID").to_owned())
                        } else if is_default {
                            div().id(("default-status", idx)).flex().items_center().gap(px(6.)).px_2().py_1()
                                .text_color(rgb(c.accent))
                                .child(div().w(px(6.)).h(px(6.)).bg(rgb(c.accent)))
                                .child(self.tr("Default profile").to_owned())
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
                        }))
                    .when(is_default, |d| d.child(div().absolute().left_0().top(px(8.)).bottom(px(8.)).w(px(2.)).bg(rgb(c.accent))));
                items.push(item.into_any_element());
            }
            let index = format!("G{}", n + 1);
            let group = self.group(&index, &heading, meta, items);
            out = out.child(if missing {
                group.child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.warning))
                    .child(self.tr("This group is not declared in the configuration.").to_owned()))
            } else {
                group
            });
        }
        out
    }

    fn hotkeys(&self, cx: &mut Context<Self>) -> Div {
        use crate::design::components::{ButtonKind, ButtonSize, Tone};
        let c = tk().c;
        let km = self.config.keymap(purrminal_keymap::Platform::current());
        let conflicted = crate::keybind_edit::conflicted_actions(&km);
        let custom = purrminal_keymap::ACTIONS.iter().filter(|(id, _)| self.config.hotkeys.contains_key(*id)).count();
        let describe = |id: &str| -> String {
            purrminal_keymap::ACTIONS.iter().find(|(a, _)| *a == id)
                .map(|(_, d)| self.tr(d).to_string()).unwrap_or_else(|| id.to_string())
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        // Toolbar: how recording works, the conflict filter and keymap health.
        let health = if conflicted.is_empty() {
            dc::badge(self.tr("No conflicts"), Tone::Success)
        } else {
            dc::badge(format!("{} {}", conflicted.len(), self.tr("in conflict")), Tone::Warning)
        };
        rows.push(div().flex().flex_row().items_center().justify_between().gap(px(12.)).px(px(16.)).py(px(10.))
            .child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.text_muted)).flex_1().min_w_0()
                .child(self.tr("Record a shortcut, then press the keys. Esc cancels. Conflicts are checked before saving.").to_owned()))
            .child(div().flex().flex_row().items_center().gap(px(8.)).flex_none()
                .when(!conflicted.is_empty() || self.conflicts_only, |d| d.child(
                    dc::button("hk-filter", self.tr(if self.conflicts_only { "Show all" } else { "Show conflicts" }), ButtonKind::Ghost)
                        .size(ButtonSize::Small).on(c.raised).build()
                        .on_click(cx.listener(|t, _: &ClickEvent, _, cx| { t.conflicts_only = !t.conflicts_only; cx.notify(); }))))
                .child(health))
            .into_any_element());

        for (idx, (id, desc)) in purrminal_keymap::ACTIONS.iter().enumerate() {
            let id: &'static str = id;
            let seqs = km.get(id);
            let overridden = self.config.hotkeys.contains_key(id);
            let in_conflict = conflicted.contains(id);
            let rec = self.recording.as_ref().filter(|r| r.action == id);
            let flash = self.rebound.as_deref() == Some(id);
            if self.conflicts_only && !in_conflict && rec.is_none() && !flash {
                continue;
            }

            let mut keys = div().flex().flex_row().items_center().gap(px(8.));
            match rec {
                Some(Recording { captured: None, .. }) => {
                    keys = keys.child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.accent))
                        .child(self.tr("Press a shortcut…")));
                }
                Some(Recording { captured: Some(seq), .. }) => {
                    keys = keys.child(sequence_caps(seq, Some(c.warning)));
                }
                None if seqs.is_empty() => {
                    keys = keys.child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.text_faint)).child(self.tr("Unbound")));
                }
                None => {
                    for s in seqs {
                        keys = keys.child(sequence_caps(s, in_conflict.then_some(c.danger)));
                    }
                }
            }

            let mut actions = div().flex().flex_row().items_center().gap(px(6.));
            if rec.is_some() {
                actions = actions.child(dc::button(("hk-cancel", idx), self.tr("Cancel"), ButtonKind::Ghost).size(ButtonSize::Small).on(c.raised).build()
                    .on_click(cx.listener(|t, _: &ClickEvent, _, cx| { t.recording = None; cx.notify(); })));
            } else {
                actions = actions.child(dc::button(("hk-record", idx), self.tr("Record"), ButtonKind::Secondary).size(ButtonSize::Small).leading("●").on(c.raised).build()
                    .on_click(cx.listener(move |t, _: &ClickEvent, _, cx| t.start_recording(id, cx))));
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
                .child(dc::text_style(div(), typ::BODY).text_color(rgb(c.text)).child(self.tr(desc)));
            if overridden {
                title = title.child(dc::badge_on(self.tr("custom"), Tone::Accent, c.raised));
            }
            if in_conflict && rec.is_none() {
                title = title.child(dc::badge_on(self.tr("conflict"), Tone::Warning, c.raised));
            }
            if flash && rec.is_none() {
                title = title.child(dc::badge_on(self.tr("saved"), Tone::Success, c.raised));
            }
            let row = div().id(("hk-row", idx)).relative().flex().flex_row().items_center().justify_between().gap(px(12.))
                .px(px(16.)).py(px(8.))
                .when(rec.is_some() || self.is_highlighted(id), |d| d.bg(rgb(c.accent_wash)))
                .when(self.is_highlighted(id), |d| d.child(self.scroll_anchor()))
                .when(stroke != c.line, |d| d.child(div().absolute().left_0().top(px(6.)).bottom(px(6.)).w(px(2.)).bg(rgb(stroke))))
                .child(div().flex().flex_col().gap(px(2.)).min_w_0().flex_1().child(title)
                    .child(dc::text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child(id.to_uppercase())))
                .child(div().flex().flex_row().items_center().gap(px(12.)).flex_none().child(keys).child(actions))
                .when(rec.is_some(), |d| d.child(dc::focus_ring(("hk-focus", idx))));
            rows.push(row.into_any_element());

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
                        .child(div().w(px(6.)).h(px(6.)).bg(rgb(c.warning)))
                        .child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.text_muted)).child(why.to_string()))
                        .child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.text)).child(describe(&clash.action)))
                        .child(sequence_caps(&clash.sequence, None)));
                }
                let take_seq = seq.clone();
                let keep_seq = seq.clone();
                rows.push(
                    div().flex().flex_col().gap(px(8.)).pl(px(30.)).pr(px(16.)).py(px(10.))
                        .bg(rgb(dc::Tone::Warning.wash(c.raised)))
                        .child(div().flex().flex_row().items_center().gap(px(8.))
                            .child(dc::badge(self.tr("Conflict"), Tone::Warning))
                            .child(sequence_caps(seq, Some(c.warning)))
                            .child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.text_muted))
                                .child(format!("→ {}", self.tr(desc)))))
                        .child(list)
                        .child(div().flex().flex_row().gap(px(6.))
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
                                .on_click(cx.listener(move |t, _: &ClickEvent, _, cx| t.start_recording(id, cx)))))
                    .into_any_element(),
                );
            }
        }
        div().flex().flex_col().gap(px(22.)).child(self.group(
            "A", "Keybindings",
            format!("{} ACTIONS · {custom} CUSTOM · {} CONFLICTS", purrminal_keymap::ACTIONS.len(), conflicted.len()),
            rows,
        ))
    }

    fn problems(&self) -> Div {
        let c = tk().c;
        let issues = self.issues();
        if issues.is_empty() {
            return div().flex().flex_col().gap(px(22.)).child(self.group("A", "Validation", "CLEAR", vec![
                div().flex().items_center().gap_3().px(px(16.)).py(px(14.))
                    .child(dc::badge("OK", dc::Tone::Success))
                    .child(div().text_color(rgb(c.text_muted)).child(self.tr("No problems found in the configuration.").to_owned()))
                    .into_any_element(),
            ]));
        }
        let mut rows: Vec<AnyElement> = Vec::new();
        for issue in issues {
            let (label, tone) = match issue.severity {
                Severity::Error => ("Error", dc::Tone::Danger),
                Severity::Warning => ("Warning", dc::Tone::Warning),
            };
            rows.push(
                div().w_full().min_w_0().flex().flex_col().flex_shrink_0()
                    .gap_1().px(px(16.)).py(px(10.))
                    .child(div().flex().items_start().gap_2()
                        .child(div().flex_shrink_0().child(dc::badge(self.tr(label), tone)))
                        .child(div().flex_1().min_w_0().whitespace_normal().font_family(typ::MONO_FONT)
                            .text_color(rgb(c.text_muted)).child(issue.path.clone())))
                    .child(div().w_full().min_w_0().whitespace_normal()
                        .text_color(rgb(c.text)).child(issue.message.clone()))
                    .into_any_element(),
            );
        }
        let errors = issues.iter().filter(|i| i.severity == Severity::Error).count();
        div().flex().flex_col().gap(px(22.)).min_w_0().child(self.group(
            "A", "Validation", format!("{errors} ERR · {} WARN", issues.len() - errors), rows,
        ))
    }

    fn about(&self, cx: &mut Context<Self>) -> Div {
        let c = tk().c;
        let theme = design::theme();
        let hero = dc::panel(Cuts::diagonal(cut::LG), c.raised, c.surface, elevation::RAISED)
            .flex()
            .items_center()
            .gap(px(22.))
            .p(px(22.))
            .child(design::mark::hero("about-hero", 84.))
            .child(div().flex().flex_col().gap(px(6.)).min_w_0()
                .child(dc::text_style(div(), typ::MICRO).text_color(rgb(c.accent)).child("PRM · TERMINAL"))
                .child(dc::text_style(div(), typ::HEADING).text_color(rgb(c.text)).child("Purrminal"))
                .child(dc::text_style(div(), typ::SMALL).whitespace_normal().text_color(rgb(c.text_muted))
                    .child(self.tr("A precise terminal for long sessions.").to_owned()))
                .child(div().flex().flex_wrap().gap_x(px(18.)).gap_y(px(6.)).pt(px(6.))
                    .child(dc::readout("Version", env!("CARGO_PKG_VERSION")))
                    .child(dc::readout("Build", if cfg!(debug_assertions) { "debug" } else { "release" }))
                    .child(dc::readout("UI", format!("{} {}", theme.code(), theme.name())))
                    .child(dc::readout("Motion", if design::motion_enabled() { "live" } else { "reduced" }))
                    .child(dc::readout("Renderer", "GPUI"))));
        let mono = |s: &'static str| dc::text_style(div(), typ::SMALL).font_family(typ::MONO_FONT).text_color(rgb(c.text)).child(s);
        div()
            .flex()
            .flex_col()
            .gap(px(22.))
            .child(hero)
            .child(self.group("A", "Build", format!("V{}", env!("CARGO_PKG_VERSION")), vec![
                self.row("about-version", "Version", "Build and license information", mono(env!("CARGO_PKG_VERSION"))).into_any_element(),
                self.row("about-license", "License", "Dual licensed; see LICENSE files", mono("MIT OR Apache-2.0")).into_any_element(),
                self.row("about-source", "Source", "Repository", mono("github.com/conefedu/purrminal")).into_any_element(),
            ]))
            .child(self.group("B", "Credits", "THIRD PARTY", vec![
                div().px(px(16.)).py(px(12.)).flex().flex_col().gap(px(6.))
                    .child(dc::text_style(div(), typ::SMALL).whitespace_normal().text_color(rgb(c.text_muted)).child(self.tr(
                        "Reads Tabby configurations (MIT, © the Tabby Developers). Purrminal is an independent project.").to_owned()))
                    .child(dc::text_style(div(), typ::SMALL).whitespace_normal().text_color(rgb(c.text_muted)).child(self.tr(
                        "Rendered with GPUI. Full notices: THIRD_PARTY_LICENSES.").to_owned()))
                    .into_any_element(),
            ]))
            .child(self.group("C", "Setup", "ONBOARDING", vec![
                self.row("run-onboarding", "Run first-run setup", "Pick a theme and font, import Tabby",
                    self.button("run-onboarding", "Start setup", true, cx, |_, cx| cx.emit(SettingsEvent::RunOnboarding)))
                    .into_any_element(),
            ]))
    }
}

impl SettingsView {
    /// The text entry the platform IME edits: the focused draft field or the search box.
    fn ime_entry(&self, window: &Window) -> Option<&Entry> {
        if let Some(d) = self.local_draft.as_ref().filter(|d| self.entry_focus(d.active).is_focused(window)) {
            return Some(d.entry());
        }
        self.search_focus.is_focused(window).then_some(&self.search)
    }

    fn ime_entry_mut(&mut self, window: &Window) -> Option<&mut Entry> {
        let draft_focused = self.local_draft.as_ref().is_some_and(|d| self.entry_focus(d.active).is_focused(window));
        if draft_focused {
            return self.local_draft.as_mut().map(|d| { d.problem = None; d.entry_mut() });
        }
        if self.search_focus.is_focused(window) {
            self.search_selected = 0;
            Some(&mut self.search)
        } else {
            None
        }
    }

    fn search_field(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let c = tk().c;
        let focused = self.search_focus.is_focused(window);
        let focus = self.search_focus.clone();
        let ime_focus = focus.clone();
        let ime_entity = cx.entity().downgrade();
        let text = self.search.text();
        let content = if text.is_empty() && !self.search.composition.active() {
            div().text_color(rgb(c.text_faint)).child(self.tr("Search settings").to_owned())
        } else if focused {
            entry_run(&self.search, c.accent, c.accent_wash, 14.)
        } else {
            div().truncate().text_color(rgb(c.text)).child(text.to_owned())
        };
        let trailing = if self.query_active() {
            dc::badge(self.hits().len().to_string(), dc::Tone::Accent).into_any_element()
        } else {
            dc::kbd("Ctrl F").into_any_element()
        };
        div().px(px(12.)).child(
            div()
                .id("settings-search")
                .relative()
                .track_focus(&focus)
                .h(px(32.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(8.))
                .overflow_hidden()
                .bg(rgb(c.sunken))
                .border_1()
                .border_color(rgb(if focused { c.accent } else { c.line_strong }))
                .cursor_text()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                    if this.local_draft.is_none() {
                        window.focus(&this.search_focus);
                        cx.notify();
                    }
                }))
                .child(search_glyph(if focused { c.accent } else { c.text_faint }))
                .child(div().flex_1().min_w_0().overflow_hidden().text_size(px(13.)).child(content))
                .child(trailing)
                .when(focused, |d| d.child(div().absolute().left_0().bottom_0().right_0().h(px(1.)).bg(rgb(c.accent))))
                .child(canvas(|_, _, _| (), move |mut bounds, _, window, cx| {
                    if ime_focus.is_focused(window) && let Some(entity) = ime_entity.upgrade() {
                        bounds.origin.x += px(30.);
                        bounds.size.width = px(1.);
                        window.handle_input(&ime_focus, ElementInputHandler::new(bounds, entity), cx);
                    }
                }).absolute().top_0().left_0().size_full()),
        )
    }

    fn rail(&self, counts: Option<[usize; 8]>, window: &Window, cx: &mut Context<Self>) -> Div {
        let c = tk().c;
        let problem_count = self.issues().len();
        let mut rail = div()
            .w(px(RAIL_WIDTH))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(c.chrome))
            .border_r_1()
            .border_color(rgb(c.line))
            .child(
                div().flex().items_center().gap(px(10.)).px(px(16.)).pt(px(16.)).pb(px(14.))
                    .child(design::mark::glyph(24.))
                    .child(div().flex().flex_col()
                        .child(dc::text_style(div(), typ::TITLE).text_color(rgb(c.text)).child(self.tr("Settings").to_owned()))
                        .child(dc::text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child("CFG · PURRMINAL.TOML"))),
            )
            .child(self.search_field(window, cx))
            .child(div().px(px(16.)).pt(px(16.)).pb(px(6.)).flex().items_center().gap(px(8.))
                .child(dc::text_style(div(), typ::MICRO).text_color(rgb(c.text_faint))
                    .child(if counts.is_some() { "MATCHES" } else { "SECTIONS" }))
                .child(div().flex_1().h(px(1.)).bg(rgb(c.line))));
        for s in Section::ALL {
            let i = s.index() - 1;
            let active = s == self.section && counts.is_none();
            let count = counts.map(|k| k[i]).unwrap_or(if s == Section::Problems { problem_count } else { 0 });
            let dim = counts.is_some_and(|k| k[i] == 0);
            let tone = if counts.is_some() { dc::Tone::Accent } else { dc::Tone::Warning };
            rail = rail.child(
                div()
                    .id(SharedString::from(format!("nav-{:?}", s)))
                    .relative()
                    .mx(px(8.))
                    .h(px(32.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .cursor_pointer()
                    .when(active, |d| d.bg(rgb(c.accent_wash)))
                    .hover(move |d| d.bg(rgb(c.hover)))
                    .child(dc::text_style(div(), typ::MICRO).w(px(18.))
                        .text_color(rgb(if active { c.accent } else { c.text_faint })).child(format!("{:02}", s.index())))
                    .child(div().flex_1().min_w_0().truncate()
                        .text_color(rgb(if active { c.text } else if dim { c.text_faint } else { c.text_muted }))
                        .child(self.tr(s.label()).to_owned()))
                    .when(count > 0, |d| d.child(dc::badge(count.to_string(), tone)))
                    .when(active, |d| d.child(div().absolute().left_0().top(px(7.)).bottom(px(7.)).w(px(2.)).bg(rgb(c.accent))))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if this.query_active() {
                            this.search = Entry::default();
                            window.focus(&this.settings_focus);
                        }
                        this.highlight = None;
                        this.set_section(s, cx);
                    })),
            );
        }
        rail = rail.child(div().flex_1());
        let mut foot = div().mx(px(12.)).mb(px(12.)).p(px(12.)).flex().flex_col().gap(px(8.))
            .bg(rgb(c.surface)).border_1().border_color(rgb(c.line));
        if let Some(reason) = self.file.save_blocker() {
            let (reason, recovery) = Locale::for_config(&self.config).settings_load_blocker(reason);
            foot = foot
                .child(div().text_color(rgb(c.warning)).child(self.tr("Save unavailable").to_owned()))
                .child(div().text_xs().text_color(rgb(c.text_muted)).whitespace_normal()
                    .child(format!("{reason} {recovery}")));
        } else if self.local_draft.is_some() {
            foot = foot.child(div().text_xs().text_color(rgb(c.text_muted)).child(self.tr("Apply or cancel the draft first.").to_owned()));
        } else {
            let phase = self.save_state.get();
            let (hint, color, plate) = match phase {
                SaveIndicator::Neutral => (None, c.text_muted, ("SYNCED", dc::Tone::Neutral)),
                SaveIndicator::Edited => (Some("Applied for this session. Save changes to keep them."), c.warning, ("EDITED", dc::Tone::Warning)),
                SaveIndicator::Succeeded => (Some("Last save succeeded."), c.text_muted, ("SAVED", dc::Tone::Success)),
                SaveIndicator::Failed(_) => (Some("Last save failed."), c.danger, ("FAILED", dc::Tone::Danger)),
            };
            foot = foot.child(div().flex().items_center().justify_between()
                .child(dc::text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child("STATE"))
                .child(dc::badge(plate.0, plate.1)));
            if let Some(message) = self.status.as_deref().or(hint.map(|message| self.tr(message))) {
                foot = foot.child(div().text_xs().whitespace_normal().text_color(rgb(color)).child(message.to_owned())
                    .when_some(match phase { SaveIndicator::Failed(reason) => Some(reason), _ => None }, |status, reason| {
                        status.child(div().mt_1().whitespace_normal().child(self.tr(reason.message()).to_owned()))
                    }));
            }
            let dirty = matches!(phase, SaveIndicator::Edited | SaveIndicator::Failed(_));
            // The label itself says whether anything is pending, so a clean
            // state never advertises a save it does not need.
            foot = foot.child(self.button(
                "save", if dirty { "Save changes" } else { "Up to date" }, dirty,
                cx, |t, cx| t.save(cx),
            ));
        }
        rail.child(foot)
    }

    fn header_bar(&self, results: Option<usize>) -> Div {
        let c = tk().c;
        let (code, title, summary) = match results {
            Some(n) => ("FND".to_owned(), self.tr("Search results").to_owned(),
                format!("{n} · {}", self.tr("Enter opens the selected row. Escape clears the search."))),
            None => (self.section.code().to_owned(), self.tr(self.section.label()).to_owned(),
                self.tr(self.section.summary()).to_owned()),
        };
        let index = results.map_or(self.section.index(), |_| 0);
        div()
            .flex()
            .items_end()
            .justify_between()
            .gap_4()
            .px(px(28.))
            .pt(px(18.))
            .pb(px(14.))
            .border_b_1()
            .border_color(rgb(c.line))
            .child(div().flex().flex_col().gap(px(4.)).min_w_0()
                .child(div().flex().items_center().gap(px(8.))
                    .child(dc::text_style(div(), typ::MICRO).text_color(rgb(c.accent)).child(format!("SET / {index:02}")))
                    .child(dc::slash(c.line_strong, 10.))
                    .child(dc::text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child(code)))
                .child(dc::text_style(div(), typ::HEADING).text_color(rgb(c.text)).child(title))
                .child(dc::text_style(div(), typ::SMALL).text_color(rgb(c.text_muted)).child(summary)))
            .child(div().flex().flex_shrink_0().gap(px(18.))
                .child(dc::readout("Theme", design::theme().code()))
                .child(dc::readout("Motion", if design::motion_enabled() { "LIVE" } else { "REDUCED" }))
                .child(dc::readout("Issues", self.issues().len().to_string())))
    }

    fn results(&self, hits: &[settings_index::Hit], cx: &mut Context<Self>) -> Div {
        let c = tk().c;
        if hits.is_empty() {
            return div().flex().flex_col().gap(px(22.)).child(self.group("⌕", "Results", "0 MATCHES", vec![
                div().px(px(16.)).py(px(14.)).text_color(rgb(c.text_muted))
                    .child(format!("{} “{}”", self.tr("No settings match"), self.search.presented().trim()))
                    .into_any_element(),
            ]));
        }
        let selected = self.search_selected.min(hits.len() - 1);
        let mut rows: Vec<AnyElement> = Vec::new();
        for (i, hit) in hits.iter().enumerate() {
            let on = i == selected;
            let (section, key) = (hit.section, hit.key.clone());
            rows.push(div()
                .id(("search-hit", i))
                .relative()
                .flex()
                .items_center()
                .gap(px(14.))
                .px(px(16.))
                .py(px(9.))
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(c.accent_wash)))
                .hover(move |d| d.bg(rgb(c.hover)))
                .child(dc::text_style(div(), typ::MICRO).w(px(58.)).flex_shrink_0()
                    .text_color(rgb(if on { c.accent } else { c.text_faint }))
                    .child(format!("{:02} {}", section.index(), section.code())))
                .child(div().flex().flex_col().flex_1().min_w_0()
                    .child(dc::text_style(div(), typ::BODY).text_color(rgb(c.text)).child(hit.label.clone()))
                    .child(dc::text_style(div(), typ::SMALL).truncate().text_color(rgb(c.text_muted)).child(hit.hint.clone())))
                .child(dc::text_style(div(), typ::LABEL).flex_shrink_0().text_color(rgb(c.text_faint))
                    .child(dc::caps(self.tr(section.label()))))
                .when(on, |d| d.child(div().absolute().left_0().top_0().bottom_0().w(px(3.)).bg(rgb(c.accent))))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.jump_to(section, key.clone(), window, cx)))
                .into_any_element());
        }
        div().flex().flex_col().gap(px(12.))
            .child(self.group("⌕", "Results", format!("{} MATCHES", hits.len()), rows))
            .child(div().flex().items_center().gap(px(8.)).text_color(rgb(c.text_faint))
                .child(dc::kbd("↑↓")).child(dc::text_style(div(), typ::SMALL).child(self.tr("select").to_owned()))
                .child(dc::kbd("Enter")).child(dc::text_style(div(), typ::SMALL).child(self.tr("open").to_owned()))
                .child(dc::kbd("Esc")).child(dc::text_style(div(), typ::SMALL).child(self.tr("clear").to_owned())))
    }

    fn preview_column(&self) -> Div {
        let c = tk().c;
        let a = &self.config.appearance;
        let scheme = self.config.color_scheme_for(None, a.terminal_palette_uses_dark_slot());
        div()
            .w(px(344.))
            .flex_shrink_0()
            .h_full()
            .border_l_1()
            .border_color(rgb(c.line))
            .bg(rgb(c.canvas))
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(dc::section_header("LV", self.tr("Live preview"), "AUTO"))
            .child(design::preview::window_mock(a, &scheme, 220.))
            .child(design::preview::mock_caption(a, &scheme))
            .child(dc::text_style(div(), typ::SMALL).whitespace_normal().text_color(rgb(c.text_faint))
                .child(self.tr("Changes apply instantly. Save to keep them after restart.").to_owned()))
    }
}

/// A drawn magnifier (no icon font dependency).
fn search_glyph(color: u32) -> impl IntoElement {
    div().w(px(12.)).h(px(12.)).flex_shrink_0().child(canvas(|_, _, _| (), move |bounds, _, window, _| {
        let pts: Vec<(f32, f32)> = (0..=16).map(|i| {
            let a = i as f32 / 16. * std::f32::consts::TAU;
            (4.8 + 3.8 * a.cos(), 4.8 + 3.8 * a.sin())
        }).collect();
        dc::stroke_local(window, bounds, &pts, 1.3, dc::hx(color), true);
        dc::stroke_local(window, bounds, &[(7.6, 7.6), (11.2, 11.2)], 1.6, dc::hx(color), false);
    }).size_full())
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
        if self.ime_entry(window).is_some_and(|e| e.composition.active())
            && let Some(entry) = self.ime_entry_mut(window)
            && entry.composition.clear()
        {
            cx.notify();
        }
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str,
        window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = self.ime_entry_mut(window) {
            entry.commit(range, text);
            cx.notify();
        }
    }

    fn replace_and_mark_text_in_range(&mut self, _: Option<Range<usize>>, text: &str,
        selection: Option<Range<usize>>, window: &mut Window, cx: &mut Context<Self>) {
        if self.ime_entry(window).is_some()
            && let Some(entry) = self.ime_entry_mut(window)
        {
            entry.composition.mark(text, selection);
            cx.notify();
        }
    }

    fn bounds_for_range(&mut self, _: Range<usize>, bounds: Bounds<Pixels>, window: &mut Window,
        _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        self.ime_entry(window).is_some().then_some(bounds)
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = tk().c;
        let width = window.viewport_size().width;
        let narrow = width < px(840.);
        let wide = width >= px(PREVIEW_MIN_WIDTH);
        let hits = if self.query_active() && self.local_draft.is_none() { Some(self.hits()) } else { None };
        let counts = hits.as_ref().map(|h| settings_index::counts(h));
        let rail = self.rail(counts, window, cx);
        let header = self.header_bar(hits.as_ref().map(|h| h.len()));
        let body: AnyElement = if let Some(hits) = &hits {
            self.results(hits, cx).into_any_element()
        } else {
            match self.section {
                Section::Appearance => self.appearance(window, cx).into_any_element(),
                Section::ColorScheme => self.color_schemes(narrow, wide, cx).into_any_element(),
                Section::Profiles => match &self.local_draft {
                    Some(draft) => self.local_editor(draft, cx).into_any_element(),
                    None => self.profiles(cx).into_any_element(),
                },
                Section::Hotkeys => self.hotkeys(cx).into_any_element(),
                Section::Problems => self.problems().into_any_element(),
                Section::Terminal => self.terminal(cx).into_any_element(),
                Section::Language => self.language(narrow, cx).into_any_element(),
                Section::About => self.about(cx).into_any_element(),
            }
        };
        let show_preview = wide && hits.is_none()
            && matches!(self.section, Section::Appearance | Section::ColorScheme | Section::Terminal | Section::Language);

        div()
            .flex()
            .size_full()
            .bg(rgb(c.surface))
            .text_size(px(typ::BODY.size))
            .font_family(typ::UI_FONT)
            .child(rail)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(header)
                    .child(div().flex().flex_row().flex_1().min_h_0()
                        .child(div()
                            .id(SharedString::from(format!("settings-body-{:?}-{}", self.section, hits.is_some())))
                            .flex_1()
                            .min_w_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.body_scroll)
                            .px(px(28.))
                            .pt(px(20.))
                            .pb(px(28.))
                            .child(body))
                        .when(show_preview, |d| d.child(self.preview_column()))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, Locale, Profile, ProfileKind, ProfileRows, SettingsView};
    use purrminal_config::ProfileGroup;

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
fn sequence_caps(seq: &purrminal_keymap::KeySequence, stroke: Option<u32>) -> Div {
    let c = crate::design::tk().c;
    let mut out = div().flex().flex_row().items_center().gap(px(6.));
    for (i, k) in seq.0.iter().enumerate() {
        if i > 0 {
            out = out.child(div().text_xs().text_color(rgb(c.text_faint)).child("›"));
        }
        let text = k.to_string();
        let parts: Vec<String> = match text.strip_suffix("--") {
            Some(head) if !head.is_empty() => head.split('-').map(String::from).chain(["-".to_string()]).collect(),
            _ => text.split('-').map(String::from).collect(),
        };
        let mut caps = div().flex().flex_row().items_center().gap(px(3.));
        for p in parts {
            let cap = crate::design::components::kbd(p);
            caps = caps.child(match stroke { Some(col) => cap.border_color(rgb(col)).text_color(rgb(col)), None => cap });
        }
        out = out.child(caps);
    }
    out
}
