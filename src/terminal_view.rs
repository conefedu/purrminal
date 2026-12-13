//! GPUI view that renders an `alacritty_terminal` grid and forwards input to the PTY.

use std::cell::Cell as StdCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Direction as FindDirection, Line, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{Config as TermConfig, TermMode};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color as AnsiColor, CursorShape, NamedColor};
use gpui::*;
use gpui::prelude::FluentBuilder;

use purrminal_config::{Bell, Config, CursorShape as CursorPreference, Profile};
use crate::i18n::Locale;
use crate::input::{Chord, TermModes, encode_key, normalize_key, paste_bytes};
use crate::remote::DirectRecent;
use crate::session::{GridSize, InputAdmission, Session, SessionEvent, SharedTerm, SharedVault, Target, VersionedTerm};
use crate::terminal_copy::{CopyDrag, Stamp as CopyStamp, bounded_simple_text, explicit_selection_text};
use crate::terminal_find::{Census, Hit, Query, ResultState as FindResult, StampedCensus};
use crate::terminal_ime::{Composition, defer_key_to_platform};
use crate::theme::Palette;

pub enum TerminalEvent {
    TitleChanged,
    FindChanged,
    InputNoticeChanged,
    VisualBell(Instant),
    Exited { keep: bool },
    Focused,
    /// New output arrived (drives background-tab activity dots).
    Output,
    /// A bell rang, regardless of the visual-bell preference.
    BellRang,
    /// Text was copied to the clipboard (chars).
    Copied(usize),
    /// Right-click outside mouse-reporting apps.
    ContextMenu { position: Point<Pixels>, link: Option<String>, has_selection: bool },
    /// Typed bytes to mirror into the other panes of a broadcasting tab.
    Broadcast(Vec<u8>),
    /// A link was opened (or failed to open) from Ctrl-click.
    LinkOpened { target: String, ok: bool },
}

mod event_batch;
mod exit_policy;
use exit_policy::ExitPolicy;
mod hover_links;
#[cfg(test)]
mod paint_scan_tests;

/// Open a URL or path with the desktop handler; paths resolve against $HOME.
pub(crate) fn open_link(target: &str) -> bool {
    let resolved = if target.contains("://") || target.starts_with("mailto:") {
        target.to_owned()
    } else {
        let (path, _) = crate::links::split_location(target);
        crate::links::resolve_path(path, dirs::home_dir().as_deref(), None).to_string_lossy().into_owned()
    };
    std::process::Command::new(crate::links::opener_command())
        .arg(resolved)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

/// How the cursor is drawn this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CursorPaint {
    alpha: f32,
    /// Fractional (col, row) while gliding.
    glide: Option<(f32, f32)>,
}

const INPUT_STOPPED: &str = "Terminal input stopped. Some queued input may not have arrived.";
const INPUT_STOPPED_COMPACT: &str = "Input stopped; queued input may be lost.";
const READLINE_PASTE_TEXT: &str = "Paste not added: use a single line without control characters.";
const READLINE_PASTE_SIZE: &str = "Paste not added: shorten the current line or paste less text.";
const READLINE_PASTE_BUSY: &str = "Paste not added: finish or clear the current line first.";

fn readline_paste_refusal(result: std::io::Result<()>) -> Option<&'static str> {
    use std::io::ErrorKind;
    match result.err()?.kind() {
        ErrorKind::InvalidData => Some(READLINE_PASTE_TEXT),
        ErrorKind::InvalidInput => Some(READLINE_PASTE_SIZE),
        // Input submitted while an unbounded stream is connecting was
        // always discarded silently. It must not be replayed after startup.
        ErrorKind::NotConnected => None,
        ErrorKind::WouldBlock => Some(READLINE_PASTE_BUSY),
        _ => InputKind::Paste.refusal(InputAdmission::Closed),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputKind {
    Typed,
    Paste,
    Wheel,
    Mouse,
    Reply,
}

impl InputKind {
    fn refusal(self, admission: InputAdmission) -> Option<&'static str> {
        Some(match (self, admission) {
            (_, InputAdmission::Accepted) => return None,
            (Self::Paste, InputAdmission::Full) => "Paste not sent: terminal input is busy.",
            (Self::Paste, InputAdmission::TooLarge) => "Paste too large. Paste a smaller chunk.",
            (Self::Paste, InputAdmission::Closed) => "Paste not sent: terminal input is unavailable.",
            (Self::Reply, InputAdmission::Full) => "Terminal reply not sent: input is busy.",
            (Self::Reply, InputAdmission::TooLarge) => "Terminal reply not sent: input is too large.",
            (Self::Reply, InputAdmission::Closed) => "Terminal reply not sent: input is unavailable.",
            (_, InputAdmission::Full) => "Input not sent: terminal input is busy.",
            (_, InputAdmission::TooLarge) => "Input not sent: input is too large.",
            (_, InputAdmission::Closed) => "Input not sent: terminal input is unavailable.",
        })
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Metrics {
    bounds: Bounds<Pixels>,
    cell_w: f32,
    line_h: f32,
}

type MouseCell = (usize, usize);

impl Metrics {
    /// Coordinates are one-based cells on the live viewport, not scrollback points.
    fn report_cell(self, pos: Point<Pixels>, size: GridSize) -> Option<MouseCell> {
        self.glided_cell(pos, size, 0.0)
    }

    /// Like [`Self::report_cell`] while the grid is painted `shift` lines
    /// lower than its resting place (smooth-scroll glide): the pointer is
    /// over the cell that is drawn there, not the one at rest.
    fn glided_cell(self, pos: Point<Pixels>, size: GridSize, shift: f32) -> Option<MouseCell> {
        let x = f32::from(pos.x - self.bounds.origin.x);
        let y = f32::from(pos.y - self.bounds.origin.y) - shift * self.line_h;
        if !(x >= 0.0 && x < f32::from(self.bounds.size.width)
            && y >= 0.0 && y < f32::from(self.bounds.size.height) - shift.max(0.0) * self.line_h
            && self.cell_w.is_finite() && self.cell_w > 0.0
            && self.line_h.is_finite() && self.line_h > 0.0)
        {
            return None;
        }
        let col = (x / self.cell_w) as usize;
        let row = (y / self.line_h) as usize;
        (col < size.cols && row < size.rows).then(|| (col + 1, row + 1))
    }
}

fn sgr_button(button: MouseButton) -> Option<usize> {
    match button {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Right => Some(2),
        MouseButton::Navigate(_) => None,
    }
}

fn sgr_click(button: usize, (col, row): MouseCell, modifiers: Modifiers, pressed: bool) -> String {
    let code = button | (usize::from(modifiers.shift) << 2)
        | (usize::from(modifiers.alt) << 3) | (usize::from(modifiers.control) << 4);
    let end = if pressed { 'M' } else { 'm' };
    format!("\x1b[<{code};{col};{row}{end}")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum WheelRoute {
    #[default]
    Local,
    Sgr,
    AlternateArrows,
}

impl WheelRoute {
    fn for_view(mode: TermMode, offset: usize, exited: bool) -> Self {
        if exited || (offset != 0 && !mode.contains(TermMode::ALT_SCREEN)) {
            Self::Local
        } else if mode.intersects(TermMode::MOUSE_MODE) && mode.contains(TermMode::SGR_MOUSE) {
            Self::Sgr
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            Self::AlternateArrows
        } else {
            Self::Local
        }
    }
}

#[derive(Default)]
struct WheelAccumulator {
    route: WheelRoute,
    fraction: f32,
}

impl WheelAccumulator {
    fn hops(&mut self, route: WheelRoute, lines: f32) -> i32 {
        if lines == 0.0 || !lines.is_finite() {
            return 0;
        }
        if self.route != route {
            self.route = route;
            self.fraction = 0.0;
        }
        let total = self.fraction + lines;
        self.fraction = total.fract();
        total.trunc() as i32
    }
}

struct MarkedLayout {
    family: SharedString,
    font_size: Pixels,
    foreground: u32,
    line: ShapedLine,
}

pub struct TerminalView {
    session: Session,
    direct_recent: Option<DirectRecent>,
    pub focus_handle: FocusHandle,
    pub title: String,
    default_title: String,
    fixed_title: bool,
    pub exited: bool,
    exit_policy: ExitPolicy,
    palette: Palette,
    font_family: SharedString,
    pub font_size: f32,
    metrics: Rc<StdCell<Metrics>>,
    selecting: bool,
    pane_id: u64,
    copy_drag: Rc<CopyDrag>,
    mouse_reports: [Option<MouseCell>; 3],
    wheel: WheelAccumulator,
    ime: Composition,
    marked_layout: Option<MarkedLayout>,
    find_result: FindResult,
    /// All matches for the open find query; only meaningful while `find_result` is a match.
    find_census: Option<std::sync::Arc<StampedCensus>>,
    find_revision: u64,
    ime_blur: Option<(WindowId, Subscription)>,
    /// Fixed at connection creation; unrelated panes pay no draft-focus/paint cost.
    readline_draft_label: Option<&'static str>,
    draft_focus: Option<[Subscription; 2]>,
    locale: Locale,
    input_notice: Option<(InputKind, &'static str)>,
    input_failed: bool,
    visual_bell_since: Option<Instant>,
    /// Mirror typed input to sibling panes (tab broadcast mode).
    pub broadcast: bool,
    link_row: hover_links::RowCache,
    hover_link: Option<hover_links::Mark>,
    link_modifier: bool,
    blink_epoch: Instant,
    blink_task: Option<Task<()>>,
    cursor_glide: Option<((f32, f32), (f32, f32), Instant)>,
    cursor_last: Option<(f32, f32)>,
    cursor_blink: bool,
    cursor_motion: purrminal_config::CursorMotion,
    reduced_motion: bool,
    smooth_scroll: bool,
    smooth: crate::smooth_scroll::SmoothScroll,
    _events: Task<()>,
}

// Tiny leaves cannot reliably show the recovery sentence in place. Use
// the measured text canvas, not an estimate from parent ratios or PTY cells.
fn compact_notice_bounds(bounds: Bounds<Pixels>) -> bool {
    bounds.size.width < px(200.) || bounds.size.height < px(100.)
}

pub(crate) fn preferred_cursor_shape(config: &Config) -> CursorShape {
    match config.appearance.cursor {
        CursorPreference::Block => CursorShape::Block,
        CursorPreference::Beam => CursorShape::Beam,
        CursorPreference::Underline => CursorShape::Underline,
    }
}

fn terminal_palette(config: &Config, profile_scheme: Option<&str>) -> Palette {
    let scheme = profile_scheme
        .and_then(|name| config.find_color_scheme(name))
        .unwrap_or_else(|| config.color_scheme_for(None, config.appearance.terminal_palette_uses_dark_slot()));
    Palette::from_scheme(&scheme)
}

impl EventEmitter<TerminalEvent> for TerminalView {}

fn preferred_word_separators(config: &Config) -> &str {
    match config.terminal.configured_word_separator() {
        None => alacritty_terminal::term::SEMANTIC_ESCAPE_CHARS,
        // xterm 5.5 resets an explicit empty option to its built-in separators.
        Some("") => " ()[]{}',\"\x60",
        Some(chars) => chars,
    }
}

pub(crate) fn session_options(config: &Config) -> TermConfig {
    let mut options = TermConfig {
        scrolling_history: config.terminal.effective_scrollback_lines() as usize,
        ..Default::default()
    };
    options.default_cursor_style.shape = preferred_cursor_shape(config);
    preferred_word_separators(config).clone_into(&mut options.semantic_escape_chars);
    options
}

/// Moved panes take the destination boundaries, not its cursor or history cap.
/// Retained exit snapshots keep their original selection semantics.
pub(crate) fn refresh_view_preferences(
    term: &SharedTerm, exited: bool, config: &Config, shape: Option<CursorShape>,
) -> bool {
    !exited && term.lock().unwrap().set_view_preferences(shape, preferred_word_separators(config))
}

impl TerminalView {
    pub fn spawn_session(profile: &Profile, config: &Config, vault: &SharedVault) -> anyhow::Result<Session> {
        let target = Target::for_profile(profile, config, vault)?;
        Session::spawn_target_owned(target, GridSize { cols: 80, rows: 24 }, session_options(config))
    }

    pub fn new(
        session: Session, profile: &Profile, config: &Config, font_size: f32,
        pane_id: u64, copy_drag: Rc<CopyDrag>, direct_recent: Option<DirectRecent>, cx: &mut Context<Self>,
    ) -> Self {
        let title = profile.name.clone();
        let rx = session.events.clone();
        let task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            event_batch::dispatch(&rx, |events, output, last_bell| {
                this.update(cx, |view, cx| {
                    if output {
                        cx.emit(TerminalEvent::Output);
                    }
                    for ev in events {
                        view.handle_session_event(ev, cx);
                    }
                    if last_bell.is_some() && !view.exited {
                        cx.emit(TerminalEvent::BellRang);
                    }
                    if let Some(at) = last_bell && !view.exited
                        && view.visual_bell_since.is_some_and(|enabled| enabled <= at)
                    {
                        cx.emit(TerminalEvent::VisualBell(at));
                    }
                    cx.notify();
                }).is_ok()
            }).await;
        });
        Self {
            session,
            direct_recent,
            focus_handle: cx.focus_handle(),
            title: title.clone(),
            default_title: title,
            fixed_title: profile.disable_dynamic_title,
            exited: false,
            exit_policy: ExitPolicy::for_profile(profile),
            palette: terminal_palette(config, profile.color_scheme.as_deref()),
            font_family: config.appearance.font.clone().into(),
            font_size,
            metrics: Rc::new(StdCell::new(Metrics::default())),
            selecting: false,
            pane_id,
            copy_drag,
            mouse_reports: [None; 3],
            wheel: WheelAccumulator::default(),
            ime: Composition::default(),
            marked_layout: None,
            find_result: FindResult::default(),
            find_census: None,
            find_revision: 0,
            ime_blur: None,
            readline_draft_label: match &profile.kind {
                purrminal_config::ProfileKind::Telnet(o) if o.input_mode.is_line_buffered() =>
                    Some(if o.input_mode == purrminal_config::TelnetInputMode::ReadlineHex { "Hex draft" } else { "Draft" }),
                _ => None,
            },
            draft_focus: None,
            locale: Locale::for_config(config),
            input_notice: None,
            input_failed: false,
            visual_bell_since: (config.terminal.bell == Bell::Visual).then(Instant::now),
            broadcast: false,
            link_row: Default::default(),
            hover_link: None,
            link_modifier: false,
            blink_epoch: Instant::now(),
            blink_task: None,
            cursor_glide: None,
            cursor_last: None,
            cursor_blink: config.appearance.cursor_blink,
            cursor_motion: config.appearance.cursor_motion,
            reduced_motion: crate::motion::reduced(config),
            smooth_scroll: config.appearance.smooth_scroll,
            smooth: Default::default(),
            _events: task,
        }
    }

    fn handle_session_event(&mut self, ev: SessionEvent, cx: &mut Context<Self>) {
        match ev {
            SessionEvent::Wakeup => {
                // Wakeup can arrive after Find has already read the output it announced.
                let term = &self.session.term;
                let revision = self.find_revision;
                if self.find_result.invalidate_if(|| term.lock().unwrap().content_revision() != revision) {
                    cx.emit(TerminalEvent::FindChanged);
                }
                if self.mouse_reports.iter().any(Option::is_some) && !self.mouse_report_enabled(false) {
                    self.mouse_reports = [None; 3];
                }
            }
            // The batch schedules a repaint. No output/activity, scroll, or Find change.
            SessionEvent::ReadlineDraftChanged | SessionEvent::Bell(_) => {}
            SessionEvent::Title(_) if self.fixed_title => {}
            SessionEvent::Title(t) => {
                self.title = t;
                cx.emit(TerminalEvent::TitleChanged);
            }
            SessionEvent::ResetTitle => {
                self.title = self.default_title.clone();
                cx.emit(TerminalEvent::TitleChanged);
            }
            SessionEvent::PtyWrite(s) if !self.exited => {
                let bounded = self.session.max_input_bytes().is_some();
                let admission = self.session.write_protocol_reply(s.as_bytes());
                if bounded {
                    self.update_input_notice(InputKind::Reply, admission, cx);
                }
            }
            SessionEvent::PtyWrite(_) => {}
            SessionEvent::InputFailed => {
                self.copy_drag.cancel_owner(self.pane_id);
                if !self.input_failed {
                    self.input_failed = true;
                    cx.emit(TerminalEvent::InputNoticeChanged);
                }
                self.mouse_reports = [None; 3];
            }
            SessionEvent::ClipboardStore(s) => cx.write_to_clipboard(ClipboardItem::new_string(s)),
            SessionEvent::RemoteStart(result) => DirectRecent::finish(&mut self.direct_recent, result),
            SessionEvent::Exited if !self.exited => {
                self.exited = true;
                self.mouse_reports = [None; 3];
                self.clear_preedit();
                self.input_notice = None;
                let keep = self.exit_policy.retain(self.input_failed);
                if keep {
                    self.session.retire_after_eof();
                }
                cx.emit(TerminalEvent::Exited { keep });
            }
            SessionEvent::Exited => {}
        }
    }

    pub(crate) fn ended_banner(&self) -> Option<&'static str> {
        self.exited.then(|| self.exit_policy.banner())
    }

    pub fn apply_config(&mut self, profile_scheme: Option<&str>, config: &Config) {
        self.locale = Locale::for_config(config);
        if config.terminal.bell == Bell::Visual {
            self.visual_bell_since.get_or_insert_with(Instant::now);
        } else {
            self.visual_bell_since = None;
        }
        self.palette = terminal_palette(config, profile_scheme);
        self.font_family = config.appearance.font.clone().into();
        self.cursor_blink = config.appearance.cursor_blink;
        self.cursor_motion = config.appearance.cursor_motion;
        self.reduced_motion = crate::motion::reduced(config);
        self.smooth_scroll = config.appearance.smooth_scroll;
        self.blink_task = None;
        if refresh_view_preferences(&self.session.term, self.exited, config, Some(preferred_cursor_shape(config))) {
            self.selecting = false;
            self.copy_drag.cancel_owner(self.pane_id);
        }
    }

    pub fn report_protocol_focus(&mut self, focused: bool) {
        if self.exited || self.input_failed
            // Opt-in focus reporting currently applies only to the local Linux
            // PTY. Giving another transport admission limits is not a wire change.
            || !self.session.reports_protocol_focus()
            || !self.modes().contains(TermMode::FOCUS_IN_OUT)
        {
            return;
        }
        // Use the same FIFO as keys and mouse input, without typing side
        // effects. A refused event is best-effort and must not be replayed.
        let _ = self.session.write(if focused { b"\x1b[I" } else { b"\x1b[O" });
    }

    fn modes(&self) -> TermMode {
        *self.session.term.lock().unwrap().mode()
    }

    pub fn copy(&mut self, cx: &mut Context<Self>) {
        let text = explicit_selection_text(&self.session.term.lock().unwrap());
        if let Some(s) = text {
            if !s.is_empty() {
                let n = s.chars().count();
                cx.write_to_clipboard(ClipboardItem::new_string(s));
                cx.emit(TerminalEvent::Copied(n));
            }
        }
    }

    pub fn has_selection(&self) -> bool {
        self.session.term.lock().unwrap().selection.as_ref().is_some_and(|s| !s.is_empty())
    }

    /// Drop scrollback history (the visible screen stays).
    pub fn clear_scrollback(&mut self, cx: &mut Context<Self>) {
        let mut term = self.session.term.lock().unwrap();
        term.view_mut().scroll_display(Scroll::Bottom);
        term.clear_history();
        term.view_mut().selection = None;
        drop(term);
        if self.find_result.invalidate() {
            cx.emit(TerminalEvent::FindChanged);
        }
        cx.notify();
    }

    /// Input mirrored from a broadcasting sibling; never re-broadcast.
    pub fn write_broadcast(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        let was = std::mem::replace(&mut self.broadcast, false);
        self.write_typed(bytes, cx);
        self.broadcast = was;
    }

    pub fn is_alternate_screen(&self) -> bool {
        self.modes().contains(TermMode::ALT_SCREEN)
    }

    pub fn paste_text(&mut self, text: String, cx: &mut Context<Self>) {
        if self.exited {
            return;
        }
        let bracketed = self.modes().contains(TermMode::BRACKETED_PASTE);
        if let Some(limit) = self.session.max_input_bytes() {
            let Some(bytes) = owned_bounded_paste_bytes(text, bracketed, limit) else {
                self.update_input_notice(InputKind::Paste, InputAdmission::TooLarge, cx);
                return;
            };
            let admission = self.session.write_owned_paste(bytes);
            if self.update_input_notice(InputKind::Paste, admission, cx) {
                self.scroll(Scroll::Bottom, cx);
            }
        } else if let Some(result) = self.session.try_readline_paste(&text) {
            if self.set_input_refusal(InputKind::Paste, readline_paste_refusal(result), cx) {
                self.scroll(Scroll::Bottom, cx);
            }
        } else {
            self.scroll(Scroll::Bottom, cx);
            let _ = self.session.write(&paste_bytes(&text, bracketed));
        }
    }

    fn input_notice_text(&self) -> Option<&'static str> {
        let message = if self.input_failed {
            INPUT_STOPPED
        } else {
            self.input_notice?.1
        };
        Some(self.locale.text(message))
    }

    pub(crate) fn compact_input_notice(&self) -> Option<&'static str> {
        if !compact_notice_bounds(self.metrics.get().bounds) {
            return None;
        }
        if self.input_failed {
            return Some(self.locale.text(INPUT_STOPPED_COMPACT));
        }
        self.input_notice_text()
    }

    fn update_input_notice(&mut self, kind: InputKind, admission: InputAdmission, cx: &mut Context<Self>) -> bool {
        self.set_input_refusal(kind, kind.refusal(admission), cx)
    }

    fn set_input_refusal(&mut self, kind: InputKind, refused: Option<&'static str>, cx: &mut Context<Self>) -> bool {
        let accepted = refused.is_none();
        let notice = match (self.input_notice, refused) {
            // Do not replace a more actionable user-input warning with a reply warning.
            (Some((previous, _)), Some(_)) if kind == InputKind::Reply && previous != InputKind::Reply => self.input_notice,
            (_, Some(message)) => Some((kind, message)),
            (Some((previous, _)), None) if previous == kind => None,
            _ => self.input_notice,
        };
        if notice != self.input_notice {
            self.input_notice = notice;
            cx.emit(TerminalEvent::InputNoticeChanged);
            cx.notify();
        }
        accepted
    }

    fn submit_input(&mut self, kind: InputKind, bytes: &[u8], cx: &mut Context<Self>) -> bool {
        let admission = self.session.write(bytes);
        self.update_input_notice(kind, admission, cx)
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let mut term = self.session.term.lock().unwrap();
        let top = term.grid().topmost_line();
        let bottom = term.grid().bottommost_line();
        let last = term.grid().last_column();
        let mut sel = Selection::new(SelectionType::Simple, GridPoint::new(top, Column(0)), Side::Left);
        sel.update(GridPoint::new(bottom, last), Side::Right);
        term.view_mut().selection = Some(sel);
        drop(term);
        cx.notify();
    }

    pub fn scroll(&mut self, s: Scroll, cx: &mut Context<Self>) {
        self.session.term.lock().unwrap().view_mut().scroll_display(s);
        cx.notify();
    }

    pub fn find_text(&mut self, query: &mut Query, nav: Option<FindDirection>, cx: &mut Context<Self>) {
        if let Some(result) = query.without_grid() {
            self.find_result = result;
            self.find_census = None;
        } else {
            let mut grid = self.session.term.lock().unwrap();
            let stamp = grid.find_stamp();
            let (result, census) = query.find_and_census_for_stamp(
                grid.view_mut(), nav.and_then(|_| self.find_result.hit()),
                nav.unwrap_or(FindDirection::Right), stamp,
            );
            self.find_result = result;
            self.find_revision = stamp.revision;
            self.find_census = census.map(std::sync::Arc::new);
        }
        cx.notify();
    }

    pub fn clear_find(&mut self, cx: &mut Context<Self>) {
        self.find_result = FindResult::Idle;
        self.find_census = None;
        cx.notify();
    }

    pub fn find_label(&self) -> &'static str { self.find_result.label() }

    /// Move this pane to another window's workspace: adopt its copy-drag
    /// arbiter and re-register window-bound listeners on next render.
    pub fn rehome(&mut self, copy_drag: Rc<CopyDrag>, motion: crate::motion::Motion, config: &Config) {
        // Moving a view adopts the destination workspace motion policy.
        self.reduced_motion = motion.reduced;
        self.blink_task = None;
        self.cursor_glide = None;
        self.copy_drag.cancel_owner(self.pane_id);
        self.selecting = false;
        self.copy_drag = copy_drag;
        refresh_view_preferences(&self.session.term, self.exited, config, None);
        self.ime_blur = None;
    }

    /// Current working directory of a local shell (session restore).
    pub fn cwd(&self) -> Option<String> { self.session.cwd() }

    #[cfg(target_os = "linux")]
    pub(crate) fn duplicate_cwd(&self) -> Option<crate::session::StrictCwd> {
        (!self.exited).then(|| self.session.duplicate_cwd()).flatten()
    }

    pub(crate) fn named_cwd(&self) -> Option<String> {
        (!self.exited).then(|| self.session.named_cwd()).flatten()
    }

    /// "3 / 17" while a match is current; `None` otherwise.
    pub fn find_count(&self) -> Option<String> {
        self.find_result.hit()?;
        self.find_census.as_ref().map(|c| c.label())
    }

    pub fn screen_rows(&self) -> usize {
        self.session.size().rows
    }

    /// Handle a key not consumed by a workspace hotkey.
    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.exited {
            cx.stop_propagation();
            return;
        }
        self.blink_epoch = Instant::now();
        self.smooth.reset();
        let ks = &ev.keystroke;
        let m = ks.modifiers;
        let chord = Chord {
            ctrl: m.control,
            alt: m.alt,
            shift: m.shift,
            meta: m.platform,
            key: normalize_key(&ks.key),
        };
        if m.platform || defer_key_to_platform(
            cfg!(windows), self.ime.active(), m.control || m.alt,
            &chord.key, ks.key_char.as_deref(),
        ) {
            return;
        }
        let mode = self.modes();
        let modes = TermModes {
            app_cursor: mode.contains(TermMode::APP_CURSOR),
            app_keypad: mode.contains(TermMode::APP_KEYPAD),
        };
        if let Some(bytes) = encode_key(&chord, ks.key_char.as_deref(), modes) {
            self.write_typed(&bytes, cx);
            cx.stop_propagation();
        }
    }

    fn write_typed(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        if self.exited {
            return;
        }
        let bounded = self.session.max_input_bytes().is_some();
        let accepted = !bounded || self.submit_input(InputKind::Typed, bytes, cx);
        if accepted {
            let mut term = self.session.term.lock().unwrap();
            term.view_mut().selection = None;
            term.view_mut().scroll_display(Scroll::Bottom);
        }
        if !bounded {
            let _ = self.session.write(bytes);
        }
        self.blink_epoch = Instant::now();
        if self.broadcast && accepted {
            cx.emit(TerminalEvent::Broadcast(bytes.to_vec()));
        }
        // A native IME commit clears its mark even on a coalesced refusal.
        cx.notify();
    }

    fn viewport_point(&self, pos: Point<Pixels>) -> (GridPoint, Side) {
        let m = self.metrics.get();
        let size = self.session.size();
        let x = f32::from(pos.x - m.bounds.origin.x).max(0.0);
        // Content is painted `shift` lines off its resting row while gliding.
        let y = (f32::from(pos.y - m.bounds.origin.y) - self.smooth.shift() * m.line_h).max(0.0);
        let cw = m.cell_w.max(1.0);
        let col = ((x / cw) as usize).min(size.cols.saturating_sub(1));
        let row = ((y / m.line_h.max(1.0)) as usize).min(size.rows.saturating_sub(1));
        let side = if x / cw - col as f32 > 0.5 { Side::Right } else { Side::Left };
        (GridPoint::new(Line(row as i32), Column(col)), side)
    }

    fn grid_point(&self, pos: Point<Pixels>) -> (GridPoint, Side) {
        let (mut p, side) = self.viewport_point(pos);
        p.line.0 -= self.session.term.lock().unwrap().grid().display_offset() as i32;
        (p, side)
    }

    // Only xterm button-event (1000) with SGR encoding in this slice;
    // 1002/1003 also require motion. Leave existing wheel handling alone.
    fn mouse_report_enabled(&self, live_view: bool) -> bool {
        if self.exited || self.input_failed {
            return false;
        }
        let term = self.session.term.lock().unwrap();
        term.mode().contains(TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE)
            && (!live_view || term.grid().display_offset() == 0)
    }

    fn finish_mouse_report(
        &mut self, button: usize, pos: Option<Point<Pixels>>, modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        let Some(start) = self.mouse_reports[button].take() else { return; };
        if self.mouse_report_enabled(false) {
            // A release outside the pane keeps the original owner's cell.
            let size = self.session.size();
            let cell = pos.and_then(|p| self.metrics.get().report_cell(p, size))
                .unwrap_or_else(|| (start.0.min(size.cols), start.1.min(size.rows)));
            self.submit_input(InputKind::Mouse, sgr_click(button, cell, modifiers, false).as_bytes(), cx);
        }
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.copy_drag.cancel();
        let report = sgr_button(ev.button).and_then(|button| {
            if ev.modifiers.shift || !self.mouse_report_enabled(true) { return None; }
            self.metrics.get().report_cell(ev.position, self.session.size()).map(|cell| (button, cell))
        });
        if ev.button != MouseButton::Left && report.is_none() {
            // GPUI's tracked element may still take focus for a secondary
            // click. Verify the actual handle in the workspace effect.
            cx.emit(TerminalEvent::Focused);
            if ev.button == MouseButton::Right {
                let link = self.link_under(ev.position).map(|l| l.target.to_owned());
                let has_selection = self.has_selection();
                cx.emit(TerminalEvent::ContextMenu { position: ev.position, link, has_selection });
                cx.stop_propagation();
            }
            return;
        }
        if ev.button == MouseButton::Left && report.is_none() && ev.click_count == 1
            && (ev.modifiers.control || ev.modifiers.platform) && !ev.modifiers.shift && !ev.modifiers.alt
            && let Some(target) = self.link_under(ev.position).map(|l| l.target.to_owned())
        {
            window.focus(&self.focus_handle);
            cx.emit(TerminalEvent::Focused);
            let ok = open_link(&target);
            cx.emit(TerminalEvent::LinkOpened { target, ok });
            cx.stop_propagation();
            return;
        }
        window.focus(&self.focus_handle);
        cx.emit(TerminalEvent::Focused);
        if let Some((button, cell)) = report {
            if ev.button == MouseButton::Left { self.selecting = false; }
            if self.mouse_reports[button].is_none()
                && self.submit_input(InputKind::Mouse, sgr_click(button, cell, ev.modifiers, true).as_bytes(), cx)
            {
                self.mouse_reports[button] = Some(cell);
            }
            cx.stop_propagation();
            return;
        }
        let (mut p, side) = self.viewport_point(ev.position);
        let ty = match ev.click_count {
            2 => SelectionType::Semantic,
            3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        let mut term = self.session.term.lock().unwrap();
        let offset = term.grid().display_offset();
        p.line.0 -= offset as i32;
        term.view_mut().selection = (ev.click_count >= 2).then(|| Selection::new(ty, p, side));
        if ev.click_count == 1 {
            term.view_mut().selection = Some(Selection::new(ty, p, side));
            if self.copy_drag.enabled() && ev.modifiers == Modifiers::default()
                && !self.exited && !self.input_failed && !cx.has_active_drag()
                && window.is_window_active() && offset == 0
                && !term.mode().intersects(TermMode::ALT_SCREEN | TermMode::MOUSE_MODE)
            {
                let m = self.metrics.get();
                let grid = GridSize { cols: term.columns(), rows: term.screen_lines() };
                if m.report_cell(ev.position, grid).is_some() {
                    self.copy_drag.offer(self.pane_id, CopyStamp {
                        revision: term.content_revision(), offset, grid: (grid.cols, grid.rows),
                        metrics: (m.bounds, m.cell_w, m.line_h),
                    });
                }
            }
        }
        drop(term);
        self.selecting = true;
        cx.notify();
    }

    fn link_under(&mut self, pos: Point<Pixels>) -> Option<hover_links::Hit<'_>> {
        let cell = self.metrics.get().glided_cell(pos, self.session.size(), self.smooth.shift())?;
        let lookup = {
            let term = self.session.term.lock().unwrap();
            self.link_row.sample(&term, term.find_stamp(), cell.1 - 1, cell.0 - 1)
        };
        self.link_row.resolve(lookup)
    }

    fn update_hover_link(&mut self, pos: Point<Pixels>, modifiers: Modifiers, cx: &mut Context<Self>) {
        let next = if self.mouse_report_enabled(true) && !modifiers.shift { None } else { self.link_under(pos).map(|hit| hit.mark) };
        let modifier = modifiers.control || modifiers.platform;
        if next != self.hover_link || modifier != self.link_modifier {
            self.hover_link = next;
            self.link_modifier = modifier;
            cx.notify();
        }
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _w: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting || ev.pressed_button != Some(MouseButton::Left) {
            self.copy_drag.cancel_owner(self.pane_id);
            if ev.pressed_button.is_none() {
                self.update_hover_link(ev.position, ev.modifiers, cx);
            }
            return;
        }
        let (p, side) = self.grid_point(ev.position);
        let ordinary_cell = self.copy_drag.enabled() && ev.modifiers == Modifiers::default()
            && self.metrics.get().report_cell(ev.position, self.session.size()).is_some();
        if let Some(sel) = self.session.term.lock().unwrap().view_mut().selection.as_mut() {
            sel.update(p, side);
            if !ordinary_cell {
                self.copy_drag.cancel_owner(self.pane_id);
            } else {
                self.copy_drag.mark_moved(self.pane_id);
            }
        }
        cx.notify();
    }

    fn on_mouse_up(&mut self, ev: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stamp = self.copy_drag.consume(self.pane_id);
        if !std::mem::take(&mut self.selecting) { return; }
        // Drop empty (click-only) selections, with no clipboard side effects.
        let mut term = self.session.term.lock().unwrap();
        if term.selection.as_ref().is_some_and(|s| s.is_empty()) {
            term.view_mut().selection = None;
        }
        let text = stamp.and_then(|stamp| {
            if !self.copy_drag.enabled() || self.exited || self.input_failed
                || ev.modifiers != Modifiers::default() || cx.has_active_drag()
                || !window.is_window_active() || !self.focus_handle.is_focused(window)
                || term.mode().intersects(TermMode::ALT_SCREEN | TermMode::MOUSE_MODE)
            { return None; }
            let m = self.metrics.get();
            let grid = GridSize { cols: term.columns(), rows: term.screen_lines() };
            let current = CopyStamp {
                revision: term.content_revision(), offset: term.grid().display_offset(),
                grid: (grid.cols, grid.rows), metrics: (m.bounds, m.cell_w, m.line_h),
            };
            if current != stamp || m.report_cell(ev.position, grid).is_none() { return None; }
            bounded_simple_text(&term)
        });
        drop(term);
        if let Some(text) = text {
            let n = text.chars().count();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            cx.emit(TerminalEvent::Copied(n));
        }
        cx.notify();
    }

    fn on_scroll(&mut self, ev: &ScrollWheelEvent, _w: &mut Window, cx: &mut Context<Self>) {
        self.copy_drag.cancel();
        let line_h = self.metrics.get().line_h.max(1.0);
        let lines = match ev.delta {
            ScrollDelta::Lines(p) => p.y * 3.0,
            ScrollDelta::Pixels(p) => f32::from(p.y) / line_h,
        };
        let ended = matches!(ev.touch_phase, TouchPhase::Ended);
        if lines == 0.0 {
            if ended {
                self.smooth.input(0.0, 0, true, Instant::now(), self.smooth_enabled());
                cx.notify();
            }
            return;
        }
        // One viewport snapshot owns the entire event. Reaching the live bottom
        // cannot turn the tail of a history scroll into terminal input.
        let mut term = self.session.term.lock().unwrap();
        let offset = term.grid().display_offset();
        let route = WheelRoute::for_view(*term.mode(), offset, self.exited);
        let n = self.wheel.hops(route, lines);
        if route != WheelRoute::Local {
            self.smooth.reset();
        }
        if n == 0 {
            if route == WheelRoute::Local {
                drop(term);
                self.smooth.input(lines, 0, ended, Instant::now(), self.smooth_enabled());
            }
            return;
        }
        if route == WheelRoute::Local {
            // The engine adds the current offset before clamping the result.
            let n = n.min(i32::MAX.saturating_sub(offset as i32));
            term.view_mut().scroll_display(Scroll::Delta(n));
            let moved = term.grid().display_offset() as i32 - offset as i32;
            drop(term);
            // Smooth scrolling: the grid moved whole lines; draw the glide.
            self.smooth.input(lines, moved, ended, Instant::now(), self.smooth_enabled());
            cx.notify();
            return;
        }
        drop(term);
        match route {
            WheelRoute::Sgr => {
                let (p, _) = self.viewport_point(ev.position);
                let btn = if n > 0 { 64 } else { 65 };
                let seq = format!("\x1b[<{btn};{};{}M", p.column.0 + 1, p.line.0 + 1);
                self.write_wheel(seq.as_bytes(), n, cx);
            }
            WheelRoute::AlternateArrows => {
                let key: &[u8] = if n > 0 { b"\x1bOA" } else { b"\x1bOB" };
                self.write_wheel(key, n, cx);
            }
            WheelRoute::Local => unreachable!(),
        }
    }

    /// Smooth scrolling follows the reduced-motion switch.
    fn smooth_enabled(&self) -> bool {
        !self.reduced_motion && self.smooth_scroll
    }

    /// Advance the scroll glide/coast one frame; returns the visual offset
    /// in lines for this paint.
    fn smooth_frame(&mut self, window: &mut Window) -> f32 {
        if !self.smooth.animating() {
            return 0.0;
        }
        if !self.smooth_enabled() {
            self.smooth.reset();
            return 0.0;
        }
        let want = self.smooth.tick(Instant::now());
        if want != 0 {
            let mut term = self.session.term.lock().unwrap();
            let route = WheelRoute::for_view(*term.mode(), term.grid().display_offset(), self.exited);
            if route == WheelRoute::Local {
                let before = term.grid().display_offset() as i32;
                term.view_mut().scroll_display(Scroll::Delta(want));
                let moved = term.grid().display_offset() as i32 - before;
                drop(term);
                self.smooth.coast_result(want, moved);
            } else {
                drop(term);
                self.smooth.reset();
            }
        }
        window.request_animation_frame();
        self.smooth.shift()
    }

    fn write_wheel(&mut self, packet: &[u8], hops: i32, cx: &mut Context<Self>) {
        if let Some(limit) = self.session.max_input_bytes() {
            let count = hops.unsigned_abs() as usize;
            if packet.len().checked_mul(count).is_none_or(|size| size > limit) {
                self.update_input_notice(InputKind::Wheel, InputAdmission::TooLarge, cx);
                return;
            }
            // A single wheel gesture is admitted atomically, not one escape sequence at a time.
            self.submit_input(InputKind::Wheel, &packet.repeat(count), cx);
        } else {
            for _ in 0..hops.checked_abs().unwrap_or(0) {
                let _ = self.session.write(packet);
            }
        }
    }
}

/// Reuse unchanged clipboard storage only when its allocation fits the queue's byte charge.
fn owned_bounded_paste_bytes(text: String, bracketed: bool, limit: usize) -> Option<Vec<u8>> {
    if !bracketed && text.len() <= limit && text.capacity() == text.len() && !text.as_bytes().contains(&b'\n') {
        Some(text.into_bytes())
    } else {
        // Judge by encoded size: CRLF folding and bracket-marker removal may make oversized input fit.
        bounded_paste_bytes(&text, bracketed, limit)
    }
}

/// Match the existing paste encoding without allocating an oversized intermediate.
/// CR/LF conversion cannot create or break the literal ASCII closing sequence.
fn bounded_paste_bytes(text: &str, bracketed: bool, limit: usize) -> Option<Vec<u8>> {
    const START: &[u8] = b"\x1b[200~";
    const END: &[u8] = b"\x1b[201~";
    let wrappers = if bracketed { START.len() + END.len() } else { 0 };
    let body_limit = limit.checked_sub(wrappers)?;
    let mut bytes = Vec::with_capacity(limit.min(text.len().saturating_add(wrappers)));
    if bracketed {
        bytes.extend_from_slice(START);
    }
    let start_len = bytes.len();
    let mut rest = text.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        if bracketed && first == END[0] && let Some(tail) = rest.strip_prefix(END) {
            rest = tail;
            continue;
        }
        if bytes.len() - start_len == body_limit {
            return None;
        }
        bytes.push(if first == b'\n' { b'\r' } else { first });
        rest = if first == b'\r' { tail.strip_prefix(b"\n").unwrap_or(tail) } else { tail };
    }
    if bracketed {
        bytes.extend_from_slice(END);
    }
    Some(bytes)
}

#[cfg(test)]
mod wheel_route_tests {
    use super::{TermMode, WheelAccumulator, WheelRoute::*};

    #[test]
    fn primary_history_stays_local_but_live_reports_keep_precedence() {
        let sgr = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        let alt = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        for (mode, offset, exited, expected) in [
            (sgr, 0, false, Sgr),
            (sgr, 1, false, Local),
            (sgr, 40, true, Local),
            (sgr, 0, true, Local),
            (TermMode::MOUSE_REPORT_CLICK, 0, false, Local),
            (TermMode::SGR_MOUSE, 0, false, Local),
            (TermMode::empty(), 35, false, Local),
            (TermMode::ALTERNATE_SCROLL, 0, false, Local),
            (TermMode::ALT_SCREEN, 0, false, Local),
            (alt, 0, false, AlternateArrows),
            (alt | sgr, 0, false, Sgr),
        ] {
            assert_eq!(super::WheelRoute::for_view(mode, offset, exited), expected);
        }
    }

    #[test]
    fn partial_hops_cannot_cross_scroll_routes_or_revive_later() {
        for from in [Local, Sgr, AlternateArrows] {
            for to in [Local, Sgr, AlternateArrows] {
                for dir in [1, -1] {
                    let mut wheel = WheelAccumulator::default();
                    let f = dir as f32;
                    assert_eq!(wheel.hops(from, 0.75 * f), 0);
                    assert_eq!(wheel.hops(to, 0.25 * f), if from == to { dir } else { 0 });
                    if from != to {
                        assert_eq!(wheel.hops(from, 0.25 * f), 0);
                        assert_eq!(wheel.hops(from, 0.75 * f), dir);
                    }
                }
            }
        }
    }

    #[test]
    fn history_bottom_consumes_overshoot_and_direction_reversal_is_signed() {
        let mut wheel = WheelAccumulator::default();
        assert_eq!(wheel.hops(Local, -9.75), -9); // More hops than the remaining offset.
        assert_eq!(wheel.hops(Sgr, -0.25), 0);   // First live event is independent.
        assert_eq!(wheel.hops(Sgr, -0.75), -1);
        assert_eq!(wheel.hops(Sgr, 0.75), 0);
        assert_eq!(wheel.hops(AlternateArrows, 0.0), 0);
        assert_eq!(wheel.hops(AlternateArrows, f32::NAN), 0);
        assert_eq!(wheel.hops(Sgr, -0.25), 0);
        assert_eq!(wheel.hops(Sgr, -0.50), 0);
        assert_eq!(wheel.hops(Sgr, 1.0), 1);
    }
}

#[cfg(test)]
mod mouse_report_tests {
    use super::{GridSize, Metrics, sgr_button, sgr_click};
    use gpui::{Bounds, Modifiers, MouseButton, point, px, size};

    #[test]
    fn a_gliding_grid_maps_the_pointer_to_the_row_drawn_under_it() {
        let metrics = Metrics {
            bounds: Bounds::new(point(px(10.), px(20.)), size(px(200.), px(100.))),
            cell_w: 10.0, line_h: 20.0,
        };
        let grid = GridSize { cols: 20, rows: 5 };
        let at = |y| metrics.glided_cell(point(px(15.), px(y)), grid, -1.5);
        // Resting: y=20+25 is row 1 (0-based). Shifted up 1.5 lines it is row 2.
        assert_eq!(metrics.report_cell(point(px(15.), px(45.)), grid), Some((1, 2)));
        assert_eq!(at(45.), Some((1, 3)));
        // Shifted down 0.5 line: the top half-line is empty margin, below it row 0.
        let down = |y| metrics.glided_cell(point(px(15.), px(y)), grid, 0.5);
        assert_eq!(down(25.), None);
        assert_eq!(down(35.), Some((1, 1)));
        assert_eq!(down(35. + 20.), Some((1, 2)));
        // The strip freed at the bottom is margin too.
        assert_eq!(down(20. + 99.), Some((1, 5)));
    }

    #[test]
    fn mouse_cells_are_one_based_and_ignore_padding() {
        let metrics = Metrics {
            bounds: Bounds::new(point(px(6.), px(40.)), size(px(51.), px(52.))),
            cell_w: 10.,
            line_h: 17.,
        };
        let grid = GridSize { cols: 5, rows: 3 };
        let cell = |x, y| metrics.report_cell(point(px(x), px(y)), grid);
        assert_eq!(cell(6., 40.), Some((1, 1)));
        assert_eq!(cell(46., 74.), Some((5, 3)));
        assert_eq!(cell(55.9, 90.9), Some((5, 3)));
        for (x, y) in [(5.9, 40.), (6., 39.9), (56., 74.), (46., 91.), (64., 75.)] {
            assert_eq!(cell(x, y), None);
        }
        assert_eq!(Metrics::default().report_cell(point(px(0.), px(0.)), grid), None);
        let tiny = Metrics { bounds: Bounds::new(point(px(6.), px(40.)), size(px(15.), px(16.))), ..metrics };
        assert_eq!(tiny.report_cell(point(px(21.), px(40.)), grid), None);
    }

    #[test]
    fn sgr_press_release_preserve_button_and_modifiers() {
        let modifiers = Modifiers { alt: true, control: true, ..Default::default() };
        for (button, code) in [(MouseButton::Left, 24), (MouseButton::Middle, 25), (MouseButton::Right, 26)] {
            let button = sgr_button(button).unwrap();
            assert_eq!(sgr_click(button, (5, 3), modifiers, true), format!("\x1b[<{code};5;3M"));
            assert_eq!(sgr_click(button, (5, 3), modifiers, false), format!("\x1b[<{code};5;3m"));
        }
        assert_eq!(sgr_click(0, (5, 3), Modifiers { shift: true, ..Default::default() }, false), "\x1b[<4;5;3m");
    }
}

#[cfg(test)]
mod bounded_paste_tests {
    use super::{bounded_paste_bytes, owned_bounded_paste_bytes, paste_bytes};

    #[test]
    fn unchanged_plain_paste_transfers_the_clipboard_allocation_at_the_limit() {
        let body = "a中\0\r\x1b[201~👩‍💻";
        let text = String::from(Box::<str>::from(body));
        assert_eq!(text.len(), text.capacity());
        let original = text.as_ptr();
        let bytes = owned_bounded_paste_bytes(text, false, body.len()).unwrap();
        assert_eq!(bytes.as_slice(), body.as_bytes());
        assert_eq!(bytes.as_ptr(), original);
        assert_eq!(bytes.capacity(), bytes.len());
    }

    #[test]
    fn owned_encoder_preserves_wire_limits_and_never_retains_clipboard_slack() {
        for body in ["", "x", "\r", "\n", "中\r\n\n", "\x1b[201~", "\x1b[201~\r\n\x1b[201~"] {
            for bracketed in [false, true] {
                let wire = paste_bytes(body, bracketed);
                for limit in [0, wire.len().saturating_sub(1), wire.len(), wire.len() + 1] {
                    let stock = bounded_paste_bytes(body, bracketed, limit);
                    assert_eq!(stock.as_deref(), (wire.len() <= limit).then_some(wire.as_slice()));
                    for slack in [0, 64] {
                        let mut text = String::with_capacity(body.len() + slack);
                        text.push_str(body);
                        let actual = owned_bounded_paste_bytes(text, bracketed, limit);
                        assert_eq!(actual, stock);
                        assert_eq!(actual.as_ref().map(Vec::capacity), stock.as_ref().map(Vec::capacity));
                    }
                }
            }
        }
    }

    #[test]
    fn bounded_encoder_matches_legacy_at_the_exact_encoded_size() {
        for text in ["", "hello", "中\r\nΑ\n终\r", "\x1b[201~", "x\x1b[201~z", "\x1b[20\r\n1~"] {
            for bracketed in [false, true] {
                let expected = paste_bytes(text, bracketed);
                assert_eq!(bounded_paste_bytes(text, bracketed, expected.len()), Some(expected.clone()));
                if !expected.is_empty() {
                    assert_eq!(bounded_paste_bytes(text, bracketed, expected.len() - 1), None);
                }
            }
        }
    }
}

/// One horizontally contiguous run of identically styled text.
#[cfg_attr(test, derive(Debug, PartialEq))]
struct TextBatch {
    col: usize,
    text: String,
    /// Existing adjacency rule counts Unicode scalars, including combining marks.
    scalars: usize,
    fg: u32,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

#[cfg_attr(test, derive(Debug, PartialEq))]
struct BgRect {
    col: usize,
    row: usize,
    cols: usize,
    color: Hsla,
}

fn hsla(c: u32) -> Hsla {
    rgb(c).into()
}

fn blend(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let x = ((a >> s) & 0xff) as f32;
        let y = ((b >> s) & 0xff) as f32;
        ((x + (y - x) * t).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

fn resolve(color: &AnsiColor, palette: &Palette, colors: &alacritty_terminal::term::color::Colors, bold: bool) -> u32 {
    let rgb_of = |r: alacritty_terminal::vte::ansi::Rgb| ((r.r as u32) << 16) | ((r.g as u32) << 8) | r.b as u32;
    match color {
        AnsiColor::Spec(r) => rgb_of(*r),
        AnsiColor::Indexed(i) => {
            let i = if bold && *i < 8 { *i + 8 } else { *i };
            colors[i as usize].map(rgb_of).unwrap_or_else(|| palette.indexed(i))
        }
        AnsiColor::Named(n) => {
            let idx = *n as usize;
            let idx = if bold && idx < 8 { idx + 8 } else { idx };
            if let Some(c) = colors[idx] {
                return rgb_of(c);
            }
            match n {
                NamedColor::Foreground | NamedColor::BrightForeground => palette.foreground,
                NamedColor::DimForeground => blend(palette.foreground, palette.background, 0.33),
                NamedColor::Background => palette.background,
                NamedColor::Cursor => palette.cursor,
                _ if idx < 16 => palette.ansi[idx],
                _ => {
                    // Dim variants follow the Cursor entry: DimBlack = 259 .. DimWhite = 266.
                    let base = idx.saturating_sub(NamedColor::DimBlack as usize).min(7);
                    blend(palette.ansi[base], palette.background, 0.33)
                }
            }
        }
    }
}

impl TerminalView {
    fn clear_preedit(&mut self) -> bool {
        self.marked_layout = None;
        self.ime.clear()
    }

    fn terminal_font(&self) -> Font {
        let mut font = font(self.font_family.clone());
        font.fallbacks = Some(FontFallbacks::from_fonts(vec![
            "DejaVu Sans Mono".into(),
            "Noto Sans CJK SC".into(),
            "Noto Color Emoji".into(),
        ]));
        font
    }

    fn marked_line(&mut self, window: &Window) -> Option<&ShapedLine> {
        let marked = self.ime.text();
        if marked.is_empty() {
            self.marked_layout = None;
            return None;
        }
        let font_size = px(self.font_size);
        let foreground = self.palette.foreground;
        if !self.marked_layout.as_ref().is_some_and(|cached| {
            cached.font_size == font_size && cached.foreground == foreground
                && cached.family == self.font_family && cached.line.text.as_ref() == marked
        }) {
            let color = hsla(foreground);
            let run = TextRun {
                len: marked.len(), font: self.terminal_font(), color, background_color: None,
                underline: Some(UnderlineStyle { thickness: px(1.), color: Some(color), wavy: false }),
                strikethrough: None,
            };
            let line = window.text_system().shape_line(marked.to_owned().into(), font_size, &[run], None);
            self.marked_layout = Some(MarkedLayout {
                family: self.font_family.clone(), font_size, foreground, line,
            });
        }
        self.marked_layout.as_ref().map(|cached| &cached.line)
    }
}

impl TerminalView {
    /// Blink alpha and glide position for this frame; schedules the next wake.
    fn cursor_paint(&mut self, focused: bool, window: &mut Window, cx: &mut Context<Self>) -> CursorPaint {
        use crate::cursor_motion::{blink_alpha, glide, next_change_ms, should_glide};
        use purrminal_config::CursorMotion;
        let now = Instant::now();
        // Track the live cursor cell for glide.
        let (cur, visible) = {
            let term = self.session.term.lock().unwrap();
            let content = term.renderable_content();
            let offset = content.display_offset as i32;
            let p = content.cursor.point;
            ((p.column.0 as f32, (p.line.0 + offset) as f32), content.display_offset == 0)
        };
        let gliding = self.cursor_motion == CursorMotion::Glide && !self.reduced_motion && focused && visible;
        let mut glide_pos = None;
        if gliding {
            if self.cursor_last != Some(cur) {
                if let Some(last) = self.cursor_last && should_glide(self.current_glide_pos(now).unwrap_or(last), cur) {
                    let from = self.current_glide_pos(now).unwrap_or(last);
                    self.cursor_glide = Some((from, cur, now));
                } else {
                    self.cursor_glide = None;
                }
                self.cursor_last = Some(cur);
            }
            if let Some((from, to, since)) = self.cursor_glide {
                let ms = now.saturating_duration_since(since).as_millis() as u64;
                let (pos, more) = glide(from, to, ms);
                if more {
                    glide_pos = Some(pos);
                    window.request_animation_frame();
                } else {
                    self.cursor_glide = None;
                }
            }
        } else {
            self.cursor_last = Some(cur);
            self.cursor_glide = None;
        }
        let blinking = crate::motion::Motion::new(self.reduced_motion)
            .blink_cursor(self.cursor_blink, focused, window.is_window_active());
        if !blinking {
            self.blink_task = None;
            return CursorPaint { alpha: 1.0, glide: glide_pos };
        }
        let smooth = self.cursor_motion != CursorMotion::Off && !self.reduced_motion;
        let elapsed = now.saturating_duration_since(self.blink_epoch).as_millis() as u64;
        let alpha = blink_alpha(elapsed, smooth);
        let wait = next_change_ms(elapsed, smooth);
        if wait == 0 {
            window.request_animation_frame();
        } else if self.blink_task.is_none() {
            let timer = cx.background_executor().timer(std::time::Duration::from_millis(wait));
            self.blink_task = Some(cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                timer.await;
                let _ = this.update(cx, |view, cx| {
                    view.blink_task = None;
                    cx.notify();
                });
            }));
        }
        CursorPaint { alpha, glide: glide_pos }
    }

    fn current_glide_pos(&self, now: Instant) -> Option<(f32, f32)> {
        let (from, to, since) = self.cursor_glide?;
        Some(crate::cursor_motion::glide(from, to, now.saturating_duration_since(since).as_millis() as u64).0)
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let term = self.session.term.clone();
        let find_hit = self.find_result.hit().cloned();
        let find_census = find_hit.as_ref().and(self.find_census.clone());
        let palette = self.palette;
        let focused = !self.exited && self.focus_handle.is_focused(window);
        let window_id = window.window_handle().window_id();
        if self.ime_blur.as_ref().is_none_or(|(owner, _)| *owner != window_id) {
            // A torn-off or reopened Quake tab keeps the same terminal entity,
            // not the same GPUI Window or its focus/activation observers.
            self.draft_focus = None;
            self.ime_blur = Some((window_id, cx.on_blur(&self.focus_handle, window, |view, _, cx| {
                view.copy_drag.cancel_owner(view.pane_id);
                if view.clear_preedit() || view.readline_draft_label.is_some() {
                    cx.notify();
                }
                // A pane hidden or deactivated in the middle of a press may
                // never observe its physical release. End only its own report.
                for button in 0..view.mouse_reports.len() {
                    view.finish_mouse_report(button, None, Modifiers::default(), cx);
                }
            })));
        }
        if self.draft_focus.is_none() && self.readline_draft_label.is_some() {
            // The view keeps no copy of a previously painted line. Request
            // a fresh paint on focus *and* OS activation even with blink off.
            self.draft_focus = Some([
                cx.on_focus(&self.focus_handle, window, |_, _, cx| cx.notify()),
                cx.observe_window_activation(window, |_, _, cx| cx.notify()),
            ]);
        }
        if !focused {
            self.clear_preedit();
        }
        let ime_focus = self.focus_handle.clone();
        let ime_entity = cx.entity().downgrade();
        let marked = self.marked_line(window).cloned();
        let font_size = px(self.font_size);
        let font = self.terminal_font();
        let metrics = self.metrics.clone();
        let entity = cx.entity().downgrade();
        let mouse_owner = entity.clone();
        let (copy_drag, pane_id) = (self.copy_drag.clone(), self.pane_id);
        let notice = self.input_notice_text();
        let has_notice = notice.is_some();
        let notice = notice.filter(|_| !compact_notice_bounds(metrics.get().bounds));
        let cursor_paint = self.cursor_paint(focused, window, cx);
        let hover = self.hover_link.map(|mark| (mark, self.link_modifier));
        let link_color = palette.cursor;
        let scroll_shift = self.smooth_frame(window);

        div()
            .id("terminal")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(hsla(palette.background))
            .px(px(6.))
            .pt(px(4.))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_any_mouse_down(cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .on_modifiers_changed(cx.listener(|view, ev: &ModifiersChangedEvent, _, cx| {
                let armed = ev.modifiers.control || ev.modifiers.platform;
                if view.hover_link.is_some() && armed != view.link_modifier {
                    view.link_modifier = armed;
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|view, hovered: &bool, _, cx| {
                if !*hovered {
                    view.link_row = Default::default();
                    if view.hover_link.take().is_some() { cx.notify(); }
                }
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        // Measure the cell and resize the PTY to fit.
                        let ts = window.text_system();
                        let font_id = ts.resolve_font(&font);
                        let cell_w = ts.advance(font_id, font_size, 'm').map(|s| f32::from(s.width)).unwrap_or(8.0);
                        let line_h = (f32::from(font_size) * 1.3).round();
                        let cols = ((f32::from(bounds.size.width) / cell_w).floor() as usize).max(2);
                        let rows = ((f32::from(bounds.size.height) / line_h).floor() as usize).max(1);
                        let next = Metrics { bounds, cell_w, line_h };
                        let previous = metrics.replace(next);
                        if copy_drag.enabled() && previous != next { copy_drag.cancel_owner(pane_id); }
                        if let Some(e) = entity.upgrade() {
                            e.update(cx, |v, cx| {
                                let grid = GridSize { cols, rows };
                                if grid != v.session.size() && v.find_result.invalidate() {
                                    cx.emit(TerminalEvent::FindChanged);
                                }
                                v.session.resize(grid, cell_w as u16, line_h as u16);
                                if has_notice && compact_notice_bounds(previous.bounds) != compact_notice_bounds(next.bounds) {
                                    cx.emit(TerminalEvent::InputNoticeChanged);
                                    cx.notify();
                                }
                            });
                        }
                        (font, cell_w, line_h)
                    },
                    move |bounds, (font, cell_w, line_h), window, cx| {
                        window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                            if !phase.capture() { return; }
                            let Some(button) = sgr_button(ev.button) else { return; };
                            let Some(owner) = mouse_owner.upgrade() else { return; };
                            if owner.read(cx).mouse_reports[button].is_some() {
                                cx.stop_propagation();
                                owner.update(cx, |view, cx| {
                                    view.finish_mouse_report(button, Some(ev.position), ev.modifiers, cx);
                                });
                            }
                        });
                        let (cursor, content_stamp, display_offset) = paint_grid(
                            &term, &palette, &font, font_size, cell_w, line_h, focused, bounds,
                            find_hit.as_ref(), find_census.as_deref(), cursor_paint, scroll_shift, window, cx,
                        );
                        if let Some((link, armed)) = hover.filter(|(mark, _)| mark.current(content_stamp, display_offset)) {
                            let o = point(bounds.origin.x + px(link.start as f32 * cell_w),
                                bounds.origin.y + px((link.row() as f32 + 1.0 + scroll_shift) * line_h - 2.));
                            let w = px((link.end - link.start) as f32 * cell_w);
                            let mut c = hsla(link_color);
                            c.a = if armed { 0.95 } else { 0.45 };
                            window.paint_quad(fill(Bounds::new(o, size(w, px(1.))), c));
                            if armed {
                                window.set_window_cursor_style(CursorStyle::PointingHand);
                            }
                        }
                        if focused && let Some(entity) = ime_entity.upgrade() {
                            // Paint only: no element, hitbox, extra terminal
                            // row, scrollback, or second text-input handler.
                            // A native preedit/candidate always takes precedence.
                            let view = entity.read(cx);
                            if let Some(label) = view.readline_draft_label
                                && marked.is_none() && !view.exited && !view.input_failed
                                && window.is_window_active() && ime_focus.is_focused(window)
                                && let Some((text, caret)) = view.session.readline_draft()
                            {
                                let label = view.locale.text(label);
                                paint_readline_draft(&text, caret, label, bounds, &font, font_size, px(line_h), &palette, window, cx);
                            }
                            window.handle_input(&ime_focus, ElementInputHandler::new(cursor, entity), cx);
                            if let Some(line) = &marked {
                                paint_marked(line, cursor, bounds, &palette, window, cx);
                            }
                        }
                    },
                )
                .size_full(),
            )
            .when_some(notice, |pane, message| {
                // Keep the warning out of the terminal canvas and layout; it
                // must not insert terminal rows or take keyboard focus.
                pane.child(div().absolute().right_2().top_2().max_w(relative(0.9))
                    .rounded_sm().px_2().py_1().text_xs()
                    .bg(rgb(crate::design::components::Tone::Warning.wash(crate::design::tk().c.chrome))).text_color(rgb(crate::design::tk().c.warning)).child(message))
            })
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self, range: Range<usize>, adjusted: &mut Option<Range<usize>>,
        window: &mut Window, _cx: &mut Context<Self>,
    ) -> Option<String> {
        if !self.focus_handle.is_focused(window) {
            return None;
        }
        let (text, range) = self.ime.text_for_range(range)?;
        *adjusted = Some(range);
        Some(text)
    }

    fn selected_text_range(
        &mut self, _ignore_disabled_input: bool, window: &mut Window, _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        self.focus_handle.is_focused(window).then(|| UTF16Selection {
            range: self.ime.selection(), reversed: false,
        })
    }

    fn marked_text_range(&self, window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        self.focus_handle.is_focused(window).then(|| self.ime.marked_range()).flatten()
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.clear_preedit() {
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self, _range: Option<Range<usize>>, text: &str, window: &mut Window, cx: &mut Context<Self>,
    ) {
        if !self.focus_handle.is_focused(window) || self.exited {
            self.unmark_text(window, cx);
            return;
        }
        let was_marked = self.ime.active();
        self.marked_layout = None;
        if let Some(bytes) = self.ime.commit(text) {
            self.write_typed(bytes, cx);
        } else if was_marked {
            cx.notify();
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self, _range: Option<Range<usize>>, text: &str, selection: Option<Range<usize>>,
        window: &mut Window, cx: &mut Context<Self>,
    ) {
        if self.focus_handle.is_focused(window) && !self.exited {
            self.ime.mark(text, selection);
            if !self.ime.active() { self.marked_layout = None; }
            cx.notify();
        }
    }

    fn bounds_for_range(
        &mut self, _range: Range<usize>, cursor_bounds: Bounds<Pixels>,
        window: &mut Window, _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if !self.focus_handle.is_focused(window) { return None; }
        // XIM queries synchronously after updating the mark, before the next
        // frame. Read the current composition, not the last painted origin.
        let pane = self.metrics.get().bounds;
        let mut anchor = cursor_bounds;
        if pane.size.width > px(0.) && let Some(line) = self.marked_line(window) {
            anchor.origin = marked_bounds(line.width, cursor_bounds, pane).origin;
            anchor.size.width = anchor.size.width.min(pane.size.width);
        }
        Some(anchor)
    }

    fn character_index_for_point(
        &mut self, _point: Point<Pixels>, _window: &mut Window, _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None // Terminal scrollback is not an editable document.
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg_attr(test, derive(Debug, PartialEq))]
struct PaintSnapshot {
    bgs: Vec<BgRect>,
    batches: Vec<(usize, TextBatch)>,
    rows: usize,
    /// Extra rows captured above the viewport (smooth-scroll spill).
    top: usize,
    cols: usize,
    cursor_row: i32,
    cursor_col: usize,
    cursor_cols: usize,
    cursor_shape: CursorShape,
    show_cursor: bool,
}

/// Capture only the viewport while holding the terminal lock. Everything
/// needed by GPUI's shaper and renderer must be owned by the snapshot.
#[cfg(test)]
fn snapshot_grid<T: alacritty_terminal::event::EventListener>(
    term: &alacritty_terminal::term::Term<T>, palette: &Palette, focused: bool, find_hit: Option<&Hit>,
) -> PaintSnapshot {
    snapshot_grid_with(term, palette, focused, find_hit, None, (0, 0))
}

/// Check cached secondary coordinates and read the cells under the *same*
/// lock. Output may already have been parsed while its UI Wakeup is pending.
fn snapshot_locked_grid(
    term: &VersionedTerm, palette: &Palette, focused: bool, find_hit: Option<&Hit>,
    census: Option<&StampedCensus>, spill: (usize, usize),
) -> PaintSnapshot {
    let current = census.and_then(|c| c.for_stamp(term.find_stamp()));
    snapshot_grid_with(term, palette, focused, find_hit, current, spill)
}

/// `invert_block`: draw a focused block cursor by inverting its cells.
fn snapshot_grid_with<T: alacritty_terminal::event::EventListener>(
    term: &alacritty_terminal::term::Term<T>, palette: &Palette, focused: bool, find_hit: Option<&Hit>,
    census: Option<&Census>, spill: (usize, usize),
) -> PaintSnapshot {
    snapshot_cells::<_, true>(term, palette, focused, find_hit, census, spill)
}

// The full-scan variant is only instantiated by tests as a reference.
fn snapshot_cells<T: alacritty_terminal::event::EventListener, const FAST: bool>(
    term: &alacritty_terminal::term::Term<T>, palette: &Palette, focused: bool, find_hit: Option<&Hit>,
    census: Option<&Census>, spill: (usize, usize),
) -> PaintSnapshot {
    snapshot_cells_with::<_, FAST, FAST>(term, palette, focused, find_hit, census, spill)
}

/// Clipped half-open columns of a (possibly wrapped) match on one physical row.
fn wash_columns(span: &alacritty_terminal::term::search::Match, line: Line, cols: usize) -> Range<usize> {
    if line < span.start().line || line > span.end().line { return 0..0; }
    let from = if line == span.start().line { span.start().column.0.min(cols) } else { 0 };
    let end = if line == span.end().line { span.end().column.0.saturating_add(1).min(cols) } else { cols };
    from..end
}

/// Copying either half of a wide glyph includes its text. Expand only the
/// painted selection, and only at complete, visible pairs on this row.
fn selection_columns(
    selection: Option<alacritty_terminal::selection::SelectionRange>,
    line: Line,
    cells: &[alacritty_terminal::term::cell::Cell],
) -> Range<usize> {
    let Some(s) = selection else { return 0..0; };
    if line < s.start.line || line > s.end.line { return 0..0; }
    let cols = cells.len();
    let start = if s.is_block || line == s.start.line { s.start.column.0.min(cols) } else { 0 };
    let end = if s.is_block || line == s.end.line { s.end.column.0.saturating_add(1).min(cols) } else { cols };
    if start >= end { return 0..0; }
    // Exclude wrap padding, orphan flags left by edits, and concealed widths.
    let mask = Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER | Flags::HIDDEN;
    let splits_pair = |edge: usize| edge > 0 && edge < cols
        && cells[edge - 1].flags & mask == Flags::WIDE_CHAR
        && cells[edge].flags & mask == Flags::WIDE_CHAR_SPACER;
    start - usize::from(splits_pair(start))..end + usize::from(splits_pair(end))
}

// ROW_WASH=false is the pre-row-mask paint strategy, instantiated only by
// the full-scan oracle and the like-for-like snapshot benchmark.
fn snapshot_cells_with<T: alacritty_terminal::event::EventListener, const FAST: bool, const ROW_WASH: bool>(
    term: &alacritty_terminal::term::Term<T>, palette: &Palette, focused: bool, find_hit: Option<&Hit>,
    census: Option<&Census>, spill: (usize, usize),
) -> PaintSnapshot {
    let content = term.renderable_content();
    let grid = term.grid();
    let rows = grid.screen_lines();
    let cols = grid.columns();
    let offset = content.display_offset as i32;
    // Spill rows must exist: history above, the live screen below.
    let top = spill.0.min(grid.history_size().saturating_sub(offset as usize)).min(rows);
    let bottom = spill.1.min(offset as usize).min(rows);
    let total = rows + top + bottom;
    // Painted row `r` shows grid line `r - top - offset`.
    let offset = offset + top as i32;
    let selection = content.selection;
    let first = Line(-offset);
    let last = Line(total as i32 - 1 - offset);
    let find_span = find_hit.and_then(|hit| hit.validated_paint_range(term, first, last));
    // A census covers the scrollback, not just the viewport. Don't create any
    // mask for history-only results or for the active match on its own.
    let secondary = census.filter(|c| ROW_WASH && c.in_lines(first, last).any(|m| Some(m) != find_span));
    let mut wash = Vec::new();
    #[cfg(test)]
    if !ROW_WASH { wash = paint_scan_tests::viewport_wash(census, find_span, total, cols, offset); }
    let other_bg = blend(0xf6bd65, palette.background, 0.30);
    let cursor_shape = content.cursor.shape;
    let show_cursor = content.mode.contains(TermMode::SHOW_CURSOR) && cursor_shape != CursorShape::Hidden;
    let cursor_row = content.cursor.point.line.0 + offset;
    let cursor = content.cursor.point;
    let cursor_col = cursor.column.0;
    // The engine maps the trailing spacer to the leading cell. Only widen a
    // complete pair; wrapping, editing or resizing can leave unmatched flags.
    let wide_cursor = show_cursor && cursor_col + 1 < cols
        && grid[cursor.line][cursor.column].flags.contains(Flags::WIDE_CHAR)
        && grid[cursor.line][Column(cursor_col + 1)].flags.contains(Flags::WIDE_CHAR_SPACER);
    let cursor_cols = 1 + usize::from(wide_cursor);
    let block_cursor = show_cursor && focused
        && matches!(cursor_shape, CursorShape::Block | CursorShape::HollowBlock);
    let colors = content.colors;
    let default_fg = resolve(&AnsiColor::Named(NamedColor::Foreground), palette, colors, false);
    let default_bg = resolve(&AnsiColor::Named(NamedColor::Background), palette, colors, false);
    let sel_bg = blend(0x3d6fb5, palette.background, 0.35);

    let mut bgs: Vec<BgRect> = Vec::new();
    let mut batches: Vec<(usize, TextBatch)> = Vec::new();
    // The pane already paints the theme background. OSC 11 can override the
    // terminal default independently; even empty cells then need a quad.
    let trim_blanks = FAST && (ROW_WASH || (find_span.is_none() && census.is_none()))
        && colors[NamedColor::Background].is_none();

    for row in 0..total {
        let line = Line(row as i32 - offset);
        let r = &grid[line];
        let block_cursor_row = block_cursor && row as i32 == cursor_row;
        let mut cur: Option<TextBatch> = None;
        let mut bg_run: Option<BgRect> = None;
        let mut run_rgb = 0;
        let selected = selection_columns(selection, line, &r[..]);
        let primary = find_span.map_or(0..0, |m| wash_columns(m, line, cols));
        let marks = if ROW_WASH {
            // Reuse at most one row. Leaving the slice empty on unaffected
            // rows also leaves the blank-tail fast path enabled.
            wash.clear();
            if let Some(c) = secondary {
                for m in c.in_lines(line, line) {
                    if find_span == Some(m) { continue; }
                    let range = wash_columns(m, line, cols);
                    if range.is_empty() { continue; }
                    if range.end > wash.len() { wash.resize(range.end, false); }
                    wash[range].fill(true);
                }
            }
            wash.as_slice()
        } else {
            wash.get(row * cols..(row + 1) * cols).unwrap_or_default()
        };
        let end = if trim_blanks && selected.is_empty() {
            // Skip only undecorated spaces on the native background. A
            // focused block cursor on an otherwise blank tail must remain.
            let marked = if block_cursor_row { cursor_col + cursor_cols } else { 0 }.min(cols);
            // A hit may include plain spaces past the last printed glyph.
            let marked = if ROW_WASH { marked.max(primary.end).max(marks.len()) } else { marked };
            let tail = &r[..][marked..];
            marked + tail.iter().rposition(|cell| {
                cell.c != ' ' || !cell.flags.is_empty() || cell.bg != AnsiColor::Named(NamedColor::Background)
            }).map_or(0, |last| last + 1)
        } else { cols };
        for col in 0..end {
            let cell = &r[Column(col)];
            let point = GridPoint::new(line, Column(col));
            let flags = cell.flags;
            let bold = flags.contains(Flags::BOLD);
            // Default foreground is unaffected by bold; dynamic OSC colors
            // were resolved for this snapshot, not cached across output.
            let (mut fg, mut bg) = if FAST && cell.fg == AnsiColor::Named(NamedColor::Foreground)
                && cell.bg == AnsiColor::Named(NamedColor::Background)
            {
                (default_fg, default_bg)
            } else {
                (resolve(&cell.fg, palette, colors, bold), resolve(&cell.bg, palette, colors, false))
            };
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if flags.contains(Flags::DIM) {
                fg = blend(fg, bg, 0.4);
            }

            if selected.contains(&col) {
                bg = sel_bg;
            }
            if marks.get(col).copied().unwrap_or(false) {
                bg = other_bg;
            }
            if if ROW_WASH { primary.contains(&col) } else { find_span.is_some_and(|span| span.contains(&point)) } {
                bg = 0xf6bd65;
                fg = 0x1b1510;
            }
            if block_cursor_row && (cursor_col..cursor_col + cursor_cols).contains(&col) {
                bg = palette.cursor;
                if col == cursor_col {
                    fg = palette.background;
                }
            }

            // Background runs.
            let want_bg = (bg != palette.background).then_some(bg);
            match (&mut bg_run, want_bg) {
                // One RGB→HSLA conversion per colored run instead of per cell.
                (Some(run), Some(c)) if (FAST && c == run_rgb) || (!FAST && run.color == hsla(c)) => run.cols += 1,
                (_, w) => {
                    if let Some(run) = bg_run.take() {
                        bgs.push(run);
                    }
                    bg_run = w.map(|c| {
                        run_rgb = c;
                        BgRect { col, row, cols: 1, color: hsla(c) }
                    });
                }
            }

            // Conceal the glyph itself, including combining marks and
            // decorations; selection or block-cursor colors can change the
            // background after foreground colors have been resolved.
            if flags.intersects(Flags::HIDDEN | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let ch = cell.c;
            let wide = flags.contains(Flags::WIDE_CHAR);
            let italic = flags.contains(Flags::ITALIC);
            let underline = flags.intersects(Flags::ALL_UNDERLINES);
            let strike = flags.contains(Flags::STRIKEOUT);
            let blank = ch == ' ' || ch == '\0';
            if blank && !underline && !strike {
                if let Some(b) = cur.take() {
                    batches.push((row, b));
                }
                continue;
            }
            let same = cur.as_ref().is_some_and(|b| {
                !wide
                    && b.fg == fg
                    && b.bold == bold
                    && b.italic == italic
                    && b.underline == underline
                    && b.strike == strike
                    && b.col + b.scalars == col
            });
            if !same {
                if let Some(b) = cur.take() {
                    batches.push((row, b));
                }
                cur = Some(TextBatch { col, text: String::new(), scalars: 0, fg, bold, italic, underline, strike });
            }
            let b = cur.as_mut().unwrap();
            b.text.push(if ch == '\0' { ' ' } else { ch });
            b.scalars += 1;
            if let Some(extra) = cell.zerowidth() {
                b.text.extend(extra.iter());
                b.scalars += extra.len();
            }
            if wide {
                // Wide glyphs are drawn alone so the next cell starts on the grid.
                batches.push((row, cur.take().unwrap()));
            }
        }
        if let Some(b) = cur.take() {
            batches.push((row, b));
        }
        if let Some(run) = bg_run.take() {
            bgs.push(run);
        }
    }

    PaintSnapshot { bgs, batches, rows, top, cols, cursor_row, cursor_col, cursor_cols, cursor_shape, show_cursor }
}

#[allow(clippy::too_many_arguments)]
fn paint_grid(
    term: &SharedTerm,
    palette: &Palette,
    font: &Font,
    font_size: Pixels,
    cell_w: f32,
    line_h: f32,
    focused: bool,
    bounds: Bounds<Pixels>,
    find_hit: Option<&Hit>,
    census: Option<&StampedCensus>,
    cursor_paint: CursorPaint,
    scroll_shift: f32,
    window: &mut Window,
    cx: &mut App,
) -> (Bounds<Pixels>, crate::terminal_stamp::ContentStamp, usize) {
    // A fading or gliding block is drawn as a translucent quad instead of inverted cells.
    let soft = focused && (cursor_paint.alpha < 1.0 || cursor_paint.glide.is_some());
    let spill = {
        let n = scroll_shift.abs().ceil() as usize;
        if scroll_shift > 0.0 { (n, 0) } else if scroll_shift < 0.0 { (0, n) } else { (0, 0) }
    };
    let (snapshot, stamp, display_offset) = {
        let grid = term.lock().unwrap();
        (snapshot_locked_grid(&grid, palette, focused && !soft, find_hit, census, spill),
            grid.find_stamp(), grid.grid().display_offset())
    };
    let PaintSnapshot { bgs, batches, rows, top, cols, cursor_row, cursor_col, cursor_cols, cursor_shape, show_cursor } = snapshot;
    // Smooth scroll: shift the whole grid; spill rows fill the exposed band.
    let mut origin = bounds.origin;
    origin.y += px((scroll_shift - top as f32) * line_h);
    let painted_rows = rows + top + spill.1;
    // Spill rows overhang the pane; clip them to it.
    let cursor = window.with_content_mask(Some(ContentMask { bounds }), |window| {
    let cell_origin = |col: usize, row: usize| point(origin.x + px(col as f32 * cell_w), origin.y + px(row as f32 * line_h));

    for bg in &bgs {
        window.paint_quad(fill(
            Bounds::new(cell_origin(bg.col, bg.row), size(px(bg.cols as f32 * cell_w), px(line_h))),
            bg.color,
        ));
    }

    // Unfocused / non-block cursor.
    if show_cursor && cursor_row >= 0 && (cursor_row as usize) < painted_rows {
        let o = match cursor_paint.glide {
            Some((gc, gr)) if focused => point(origin.x + px(gc * cell_w), origin.y + px((gr + top as f32) * line_h)),
            _ => cell_origin(cursor_col, cursor_row as usize),
        };
        let mut c = hsla(palette.cursor);
        if focused {
            c.a *= cursor_paint.alpha;
        }
        let width = px(cell_w * cursor_cols as f32);
        if soft && matches!(cursor_shape, CursorShape::Block | CursorShape::HollowBlock) {
            window.paint_quad(fill(Bounds::new(o, size(width, px(line_h))), c));
        } else if !focused {
            window.paint_quad(outline(Bounds::new(o, size(width, px(line_h))), c, BorderStyle::Solid));
        } else if cursor_shape == CursorShape::Beam {
            window.paint_quad(fill(Bounds::new(o, size(px(2.), px(line_h))), c));
        } else if cursor_shape == CursorShape::Underline {
            window.paint_quad(fill(Bounds::new(point(o.x, o.y + px(line_h - 2.)), size(width, px(2.))), c));
        }
    }

    for (row, b) in batches {
        let mut f = font.clone();
        if b.bold {
            f.weight = FontWeight::BOLD;
        }
        if b.italic {
            f.style = FontStyle::Italic;
        }
        let color = hsla(b.fg);
        let run = TextRun {
            len: b.text.len(),
            font: f,
            color,
            background_color: None,
            underline: b.underline.then_some(UnderlineStyle { thickness: px(1.), color: Some(color), wavy: false }),
            strikethrough: b.strike.then_some(StrikethroughStyle { thickness: px(1.), color: Some(color) }),
        };
        let shaped = window.text_system().shape_line(b.text.into(), font_size, &[run], None);
        let _ = shaped.paint(cell_origin(b.col, row), px(line_h), window, cx);
    }

    Bounds::new(
        cell_origin(cursor_col.min(cols.saturating_sub(1)), cursor_row.clamp(top as i32, (top + rows).saturating_sub(1) as i32) as usize),
        size(px(cell_w), px(line_h)),
    )
    });
    (cursor, stamp, display_offset)
}

fn marked_bounds(width: Pixels, cursor: Bounds<Pixels>, pane: Bounds<Pixels>) -> Bounds<Pixels> {
    let width = width.max(cursor.size.width).min(pane.size.width);
    let mut origin = cursor.origin;
    origin.x = origin.x.min(pane.origin.x + pane.size.width - width).max(pane.origin.x);
    Bounds::new(origin, size(width, cursor.size.height))
}

fn paint_marked(
    line: &ShapedLine, cursor: Bounds<Pixels>, pane: Bounds<Pixels>,
    palette: &Palette, window: &mut Window, cx: &mut App,
) {
    let mark = marked_bounds(line.width, cursor, pane);
    window.with_content_mask(Some(ContentMask { bounds: pane }), |window| {
        window.paint_quad(fill(mark, hsla(palette.background)));
        let _ = line.paint(mark.origin, cursor.size.height, window, cx);
    });
}

/// The shaper's hit may land inside a combining sequence, emoji, or ligature.
/// Use complete graphemes and remeasure the independently shaped suffix.
fn fitted_draft_suffix(text: &str, hint: usize, mut fits: impl FnMut(&str) -> bool) -> &str {
    use unicode_segmentation::UnicodeSegmentation as _;
    let starts: Vec<_> = text.grapheme_indices(true).map(|(i, _)| i).collect();
    if starts.is_empty() { return text; }
    let i = starts.partition_point(|&start| start <= hint).saturating_sub(1);
    if fits(&text[starts[i]..]) { return &text[starts[i]..]; }
    let later = &starts[i + 1..];
    let j = later.partition_point(|&start| !fits(&text[start..]));
    &text[later.get(j).copied().unwrap_or(text.len())..]
}

/// Select a whole-grapheme window around the edit point, not always the tail.
/// The slice is reshaped independently: a font can shape a prefix differently.
fn fitted_draft_window(
    text: &str, caret: usize, mut fits: impl FnMut(&str, bool) -> bool,
) -> std::ops::Range<usize> {
    use unicode_segmentation::UnicodeSegmentation as _;
    if fits(text, false) { return 0..text.len(); }
    let left = &text[..caret];
    let left_visible = fitted_draft_suffix(left, 0, |s| fits(s, caret != text.len()));
    let mut start = caret - left_visible.len();
    let ends: Vec<_> = text[caret..].grapheme_indices(true)
        .map(|(i, g)| caret + i + g.len()).collect();
    let count = ends.partition_point(|&end| fits(&text[start..end], false));
    let end = count.checked_sub(1).map_or(caret, |i| ends[i]);
    if end == text.len() {
        start = text.len() - fitted_draft_suffix(text, 0, |s| fits(s, false)).len();
        start = start.min(caret);
    }
    start..end
}

#[allow(clippy::too_many_arguments)]
fn paint_readline_draft(
    text: &str, caret: usize, label: &'static str, pane: Bounds<Pixels>, font: &Font, font_size: Pixels,
    line_h: Pixels, palette: &Palette, window: &mut Window, cx: &mut App,
) {
    // A tiny single-row pane has no spare presentation space. Never resize
    // its terminal to make room, or draw into the neighbouring split.
    let pad = px(5.);
    if pane.size.height < line_h * 2. || pane.size.width <= pad * 2. { return; }
    let shape = |s: &str, color| {
        let run = TextRun {
            len: s.len(), font: font.clone(), color: hsla(color), background_color: None,
            underline: None, strikethrough: None,
        };
        window.text_system().shape_line(s.to_owned().into(), font_size, &[run], None)
    };
    let width = pane.size.width - pad * 2.;
    let fg = palette.foreground;
    let label = shape(label, blend(fg, palette.background, 0.23));
    let label_span = label.width + pad * 2.;
    let show_label = width >= label_span + font_size * 4.;
    let label_span = if show_label { label_span } else { px(0.) };
    let available = width - label_span;
    let caret_width = px(1.);
    let usable = (available - caret_width).max(px(0.));
    let full = shape(text, fg);
    let mut shown = 0..text.len();
    let mut ellipsis = None;
    let mut line = full;
    if line.width > usable {
        let dots = shape("…", fg);
        let markers = if caret == 0 || caret == text.len() { 1. } else { 2. };
        let budget = (usable - dots.width * markers).max(px(0.));
        let select = |budget: Pixels| fitted_draft_window(text, caret, |s, half| {
            shape(s, fg).width <= if half { budget * 0.5 } else { budget }
        });
        shown = select(budget);
        if shown.is_empty() {
            // With no room for both an indicator and a grapheme, prefer text.
            shown = select(usable);
        } else {
            ellipsis = Some(dots);
        }
        line = shape(&text[shown.clone()], fg);
    }
    let left_dots = ellipsis.as_ref().filter(|_| shown.start != 0);
    let right_dots = ellipsis.as_ref().filter(|_| shown.end != text.len());
    let dots_w = left_dots.map_or(px(0.), |l| l.width) + right_dots.map_or(px(0.), |l| l.width);
    let mut origin = point(pane.origin.x, pane.origin.y + pane.size.height - line_h);
    let strip = Bounds::new(origin, size(pad * 2. + label_span + dots_w + line.width + caret_width, line_h));
    window.with_content_mask(Some(ContentMask { bounds: pane }), |window| {
        window.paint_quad(fill(strip, hsla(blend(palette.background, fg, 0.14))));
        window.paint_quad(fill(Bounds::new(origin, size(px(2.), line_h)), hsla(palette.cursor)));
        origin.x += pad;
        if show_label {
            let _ = label.paint(origin, line_h, window, cx);
            origin.x += label_span;
        }
        if let Some(dots) = left_dots {
            let _ = dots.paint(origin, line_h, window, cx);
            origin.x += dots.width;
        }
        let _ = line.paint(origin, line_h, window, cx);
        let caret_x = origin.x + line.x_for_index(caret - shown.start);
        window.paint_quad(fill(Bounds::new(point(caret_x, origin.y), size(caret_width, line_h)), hsla(palette.cursor)));
        if let Some(dots) = right_dots {
            origin.x += line.width + caret_width;
            let _ = dots.paint(origin, line_h, window, cx);
        }
    });
}


#[cfg(test)]
mod terminal_palette_tests {
    use super::{Config, terminal_palette};
    use purrminal_config::ColorSchemeMode;

    #[test]
    fn explicit_modes_select_the_configured_slot_and_auto_keeps_the_dark_fallback() {
        let mut config = Config::default();
        let unknown = Some("Missing palette fixture");
        for (mode, background) in [
            (ColorSchemeMode::Dark, 0x171717),
            (ColorSchemeMode::Light, 0xf8f9fa),
            (ColorSchemeMode::Auto, 0x171717),
        ] {
            config.appearance.color_scheme_mode = mode;
            assert_eq!(terminal_palette(&config, None).background, background);
            assert_eq!(terminal_palette(&config, unknown).background, background);
        }

        config.appearance.color_scheme_mode = ColorSchemeMode::Light;
        config.appearance.light_color_scheme = "Missing global light fixture".into();
        assert_eq!(terminal_palette(&config, None).background, 0xf8f9fa);
    }

    #[test]
    fn a_valid_pane_override_keeps_precedence_without_a_saved_profile_record() {
        let mut config = Config::default();
        config.profiles.clear();
        config.appearance.color_scheme_mode = ColorSchemeMode::Light;
        assert_eq!(terminal_palette(&config, Some("Tabby Default")).background, 0x171717);
        config.appearance.color_scheme_mode = ColorSchemeMode::Dark;
        assert_eq!(terminal_palette(&config, Some("Tabby Default Light")).background, 0xf8f9fa);
    }
}

#[cfg(test)]
mod input_notice_tests {
    use super::{INPUT_STOPPED, INPUT_STOPPED_COMPACT, InputAdmission, InputKind, Locale};

    #[test]
    fn truncated_drafts_keep_measured_graphemes_and_never_slice_a_cluster() {
        use super::fitted_draft_suffix;
        let text = "prefixe\u{301}👩‍💻中";
        let joined = text.find('👩').unwrap();
        // A shaping hit can be a byte inside a grapheme or well before it.
        for hint in [0, joined, joined + '👩'.len_utf8() + 1] {
            assert_eq!(fitted_draft_suffix(text, hint, |s| s.len() <= "👩‍💻中".len()), "👩‍💻中");
        }
        assert_eq!(fitted_draft_suffix(text, 0, |s| s.len() <= 2), "");
        assert_eq!(fitted_draft_suffix("甲e\u{301}", 4, |s| s.len() <= 3), "e\u{301}");
        assert_eq!(Locale::SimplifiedChinese.text("Draft"), "草稿");
    }

    #[test]
    fn clipped_readline_draft_follows_caret_on_whole_graphemes() {
        use unicode_segmentation::UnicodeSegmentation as _;
        let text = "ABCDEFGHIJKLMNOPe\u{301}👩‍💻甲XYZ";
        let boundaries: Vec<_> = text.grapheme_indices(true).map(|(i, _)| i)
            .chain(std::iter::once(text.len())).collect();
        for &caret in &boundaries {
            for budget in 0..8 {
                let r = super::fitted_draft_window(text, caret, |s, half| {
                    s.graphemes(true).count() <= if half { budget / 2 } else { budget }
                });
                assert!(boundaries.contains(&r.start) && boundaries.contains(&r.end));
                assert!(r.start <= caret && caret <= r.end);
                assert!(text[r].graphemes(true).count() <= budget);
            }
        }
    }

    #[test]
    fn readline_paste_refusals_explain_recovery_without_echoing_clipboard_contents() {
        use super::readline_paste_refusal;
        use std::io::ErrorKind::*;
        assert_eq!(readline_paste_refusal(Ok(())), None);
        assert_eq!(readline_paste_refusal(Err(NotConnected.into())), None);
        for (error, zh) in [
            (InvalidData, "未粘贴：请使用不含控制字符的单行文本。"),
            (InvalidInput, "未粘贴：请缩短当前行或减少粘贴的文本。"),
            (WouldBlock, "未粘贴：请先完成或清空当前行。"),
            (BrokenPipe, "终端输入不可用，粘贴内容未发送。"),
        ] {
            let msg = readline_paste_refusal(Err(error.into())).unwrap();
            assert_eq!(Locale::SimplifiedChinese.text(msg), zh);
            assert_eq!(Locale::English.text(msg), msg);
        }
    }

    #[test]
    fn recovery_spills_to_status_for_either_tiny_canvas_dimension() {
        use super::{Bounds, compact_notice_bounds, point, px, size};
        let compact = |w, h| {
            compact_notice_bounds(Bounds::new(point(px(400.), px(30.)), size(px(w), px(h))))
        };
        assert!(compact(68., 74.));
        assert!(compact(199., 500.));
        assert!(compact(500., 99.));
        assert!(!compact(200., 100.));
        assert!(!compact(500., 500.));
    }

    #[test]
    fn all_input_refusals_have_recovery_copy_in_both_languages() {
        use InputAdmission::{Accepted, Closed, Full, TooLarge};
        use InputKind::{Mouse, Paste, Reply, Typed, Wheel};

        let paste = [
            "终端输入繁忙，粘贴内容未发送。",
            "粘贴内容过长，请分段重试。",
            "终端输入不可用，粘贴内容未发送。",
        ];
        let reply = [
            "终端输入繁忙，终端应答未发送。",
            "终端应答过长，未发送。",
            "终端输入不可用，终端应答未发送。",
        ];
        let input = [
            "终端输入繁忙，输入未发送。",
            "输入内容过长，未发送。",
            "终端输入不可用，输入未发送。",
        ];
        for (kind, expected) in [(Paste, paste), (Reply, reply), (Typed, input), (Mouse, input), (Wheel, input)] {
            assert_eq!(kind.refusal(Accepted), None);
            for (admission, zh) in [Full, TooLarge, Closed].into_iter().zip(expected) {
                let key = kind.refusal(admission).unwrap();
                assert_eq!(Locale::SimplifiedChinese.text(key), zh);
                assert_eq!(Locale::English.text(key), key);
            }
        }
        assert_eq!(Locale::SimplifiedChinese.text(INPUT_STOPPED), "终端输入已停止，部分排队的输入可能未送达。");
        assert_eq!(Locale::English.text(INPUT_STOPPED), INPUT_STOPPED);
        assert_eq!(Locale::SimplifiedChinese.text(INPUT_STOPPED_COMPACT), "输入已停止，排队输入可能未送达。");
        assert_eq!(Locale::English.text(INPUT_STOPPED_COMPACT), INPUT_STOPPED_COMPACT);
    }
}

#[cfg(test)]
mod paint_snapshot_tests {
    use super::{CursorShape, Palette, snapshot_grid};
    use alacritty_terminal::{event::VoidListener, term::test::TermSize, vte::ansi::Processor};

    #[test]
    fn find_secondary_wash_requires_the_exact_live_grid_before_wakeup() {
        use super::{Query, blend, hsla, snapshot_locked_grid};
        use crate::session::{GridSize, SessionEvent, SharedTerm, test_output_grid};
        use alacritty_terminal::{grid::Scroll, index::Direction};

        let size = GridSize { cols: 20, rows: 4 };
        let bytes = b"hist\r\nspare\r\nerr err\r\ntail\r\nlast";
        let (term, mut write, events) = test_output_grid(size);
        write(bytes);
        assert!(matches!(events.try_recv(), Ok(SessionEvent::Wakeup)));
        let mut query = Query::default();
        query.update("err");
        let (stamp, hit, census) = {
            let mut grid = term.lock().unwrap();
            let stamp = grid.find_stamp();
            let (hit, census) = query.find_and_census_for_stamp(grid.view_mut(), None, Direction::Right, stamp);
            (stamp, hit, census.unwrap())
        };
        assert_eq!(census.label(), "1 / 2");
        let palette = Palette { foreground: 0xf0f0f0, background: 0x101010,
            cursor: 0xff00aa, ansi: [0; 16] };
        let primary = hsla(0xf6bd65);
        let secondary = hsla(blend(0xf6bd65, palette.background, 0.30));
        let painted = |term: &SharedTerm| {
            snapshot_locked_grid(&term.lock().unwrap(), &palette, false, hit.hit(), Some(&census), (0, 0))
                .bgs.into_iter().map(|b| (b.row, b.col, b.cols, b.color)).collect::<Vec<_>>()
        };
        assert_eq!(painted(&term), [(1, 0, 3, primary), (1, 4, 3, secondary)]);

        // A real viewport change shifts both highlights; it isn't a content change.
        {
            let mut grid = term.lock().unwrap();
            grid.view_mut().scroll_display(Scroll::Delta(1));
            assert_eq!(grid.grid().display_offset(), 1);
            assert_eq!(grid.find_stamp(), stamp);
        }
        assert_eq!(painted(&term), [(2, 0, 3, primary), (2, 4, 3, secondary)]);
        term.lock().unwrap().view_mut().scroll_display(Scroll::Bottom);

        // New grid with identical cells and revision: the retained primary
        // still validates, but the census belongs to a different grid.
        let (other, mut write_other, _) = test_output_grid(size);
        write_other(bytes);
        let other_stamp = other.lock().unwrap().find_stamp();
        assert_eq!(other_stamp.revision, stamp.revision);
        assert_ne!(other_stamp, stamp);
        assert_eq!(painted(&other), [(1, 0, 3, primary)]);

        // An output chunk has actually changed "err" to "ok!". Its Wakeup
        // has not reached the UI, so paint must not trust the old coordinates.
        write(b"\x1b[2;5Hok!");
        assert_eq!(events.len(), 1);
        assert_eq!(painted(&term), [(1, 0, 3, primary)]);
        assert!(matches!(events.try_recv(), Ok(SessionEvent::Wakeup)));

        write(b"\x1b[2;1Hok!");
        assert!(painted(&term).is_empty(), "the primary still validates its own text");
    }

    #[test]
    fn concealed_glyphs_and_marks_do_not_enter_paint_even_when_selected_or_under_cursor() {
        use alacritty_terminal::{
            index::{Column, Line, Point, Side}, selection::{Selection, SelectionType},
        };
        let mut term = alacritty_terminal::term::Term::new(
            Default::default(), &TermSize::new(32, 3), VoidListener,
        );
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, "ok \x1b[8;4m中e\u{301}xy\x1b[0m tail\x1b[1;4H".as_bytes());
        let mut selection = Selection::new(SelectionType::Simple, Point::new(Line(0), Column(0)), Side::Left);
        selection.update(Point::new(Line(0), Column(12)), Side::Right);
        term.selection = Some(selection);
        let palette = Palette { foreground: 0xf0f0f0, background: 0x101010, cursor: 0xff00aa, ansi: [0; 16] };
        for focused in [true, false] {
            let snapshot = snapshot_grid(&term, &palette, focused, None);
            assert!(!snapshot.bgs.is_empty(), "selection/cursor background is still painted");
            let visible: String = snapshot.batches.iter().map(|(_, batch)| batch.text.as_str()).collect();
            assert_eq!(visible, "oktail", "concealed glyphs and accents must not reach the shaper");
        }
    }

    #[test]
    fn hover_and_paint_validate_output_that_has_not_delivered_its_wakeup() {
        use super::hover_links::RowCache;
        use crate::session::{GridSize, SessionEvent, test_output_grid};
        let (term, mut write, events) = test_output_grid(GridSize { cols: 24, rows: 2 });
        write(b"./visible");
        assert!(matches!(events.try_recv(), Ok(SessionEvent::Wakeup)));
        let mut cache = RowCache::default();
        let sample = |cache: &RowCache| {
            let live = term.lock().unwrap();
            cache.sample(&live, live.find_stamp(), 0, 1)
        };
        let mark = cache.resolve(sample(&cache)).unwrap().mark;
        write(b"\r\x1b[2K\x1b[8m./concealed\x1b[0m");
        assert!(events.len() != 0, "no Wakeup has been consumed for the changed cells");
        let live = term.lock().unwrap();
        assert!(!mark.current(live.find_stamp(), live.grid().display_offset()));
        drop(live);
        assert!(cache.resolve(sample(&cache)).is_none());
    }

    #[test]
    fn preedit_uses_the_cursor_until_it_would_cross_the_pane_edge() {
        use super::{Bounds, marked_bounds, point, px, size};
        let pane = Bounds::new(point(px(70.), px(40.)), size(px(320.), px(200.)));
        let cursor = |x| Bounds::new(point(px(x), px(60.)), size(px(10.), px(22.)));
        assert_eq!(marked_bounds(px(80.), cursor(100.), pane).origin, cursor(100.).origin);
        assert_eq!(marked_bounds(px(10.), cursor(380.), pane), cursor(380.));
        let edge = marked_bounds(px(80.), cursor(380.), pane);
        assert_eq!(edge, Bounds::new(point(px(310.), px(60.)), size(px(80.), px(22.))));
        let oversized = marked_bounds(px(500.), cursor(380.), pane);
        assert_eq!(oversized, Bounds::new(point(px(70.), px(60.)), size(px(320.), px(22.))));
    }

    #[test]
    fn only_focused_block_cursor_inverts_the_cell() {
        let mut term = alacritty_terminal::term::Term::new(
            Default::default(), &TermSize::new(12, 3), VoidListener,
        );
        let mut parser: Processor = Processor::new();
        let palette = Palette { foreground: 0xf0f0f0, background: 0x101010,
            cursor: 0xff00aa, ansi: [0; 16] };
        parser.advance(&mut term, b"A\r");
        let block = snapshot_grid(&term, &palette, true, None);
        assert_eq!(block.bgs.len(), 1);
        assert_eq!((block.bgs[0].col, block.bgs[0].row, block.bgs[0].cols), (0, 0, 1));
        assert_eq!(block.bgs[0].color, super::hsla(palette.cursor));
        assert_eq!(block.batches[0].1.fg, palette.background);
        let unfocused = snapshot_grid(&term, &palette, false, None);
        assert!(unfocused.show_cursor && unfocused.bgs.is_empty());

        for (code, shape) in [(b"\x1b[6 q", CursorShape::Beam), (b"\x1b[4 q", CursorShape::Underline)] {
            parser.advance(&mut term, code);
            let snapshot = snapshot_grid(&term, &palette, true, None);
            assert_eq!(snapshot.cursor_shape, shape);
            assert!(snapshot.bgs.is_empty());
            assert_eq!(snapshot.batches[0].1.fg, palette.foreground);
        }

        parser.advance(&mut term, b"\x1b[?25l");
        for focused in [true, false] {
            let snapshot = snapshot_grid(&term, &palette, focused, None);
            assert!(!snapshot.show_cursor && snapshot.bgs.is_empty());
        }
    }

    #[test]
    fn cursor_uses_both_halves_of_a_wide_glyph_but_not_its_neighbors() {
        let mut term = alacritty_terminal::term::Term::new(
            Default::default(), &TermSize::new(8, 3), VoidListener,
        );
        let mut parser: Processor = Processor::new();
        let palette = Palette { foreground: 0xf0f0f0, background: 0x101010,
            cursor: 0xff00aa, ansi: [0; 16] };
        parser.advance(&mut term, "A中B".as_bytes());
        for address in [b"\x1b[1;2H", b"\x1b[1;3H"] {
            parser.advance(&mut term, address);
            let block = snapshot_grid(&term, &palette, true, None);
            assert_eq!((block.cursor_col, block.cursor_cols), (1, 2));
            let cursor = &block.bgs[0];
            assert_eq!((cursor.col, cursor.row, cursor.cols), (1, 0, 2));
            let style: Vec<_> = block.batches.iter()
                .map(|(_, b)| (b.text.as_str(), b.fg)).collect();
            assert_eq!(style, vec![("A", palette.foreground), ("中", palette.background), ("B", palette.foreground)]);
            let unfocused = snapshot_grid(&term, &palette, false, None);
            assert_eq!(unfocused.cursor_cols, 2);
            assert!(unfocused.bgs.is_empty());
        }
        parser.advance(&mut term, b"\x1b[1;3H\x1b[P\x1b[1;2H");
        let orphan = snapshot_grid(&term, &palette, true, None);
        assert_eq!((orphan.cursor_col, orphan.cursor_cols), (1, 1));
        assert_eq!(orphan.bgs[0].cols, 1);
        assert_eq!(orphan.batches.last().unwrap().1.fg, palette.foreground);
    }

    #[test]
    fn wide_cursor_respects_right_edge_wrap_padding_and_viewport_offset() {
        use alacritty_terminal::grid::Scroll;
        let mut term = alacritty_terminal::term::Term::new(
            Default::default(), &TermSize::new(6, 3), VoidListener,
        );
        let mut parser: Processor = Processor::new();
        let palette = Palette { foreground: 0xf0f0f0, background: 0x101010,
            cursor: 0xff00aa, ansi: [0; 16] };
        parser.advance(&mut term, "row1\r\nrow2\r\nrow3\r\n\x1b[1;5H中\x1b[1;6H".as_bytes());
        let edge = snapshot_grid(&term, &palette, true, None);
        assert_eq!((edge.cursor_col, edge.cursor_row, edge.cursor_cols), (4, 0, 2));
        term.scroll_display(Scroll::Delta(1));
        let history = snapshot_grid(&term, &palette, true, None);
        assert_eq!((history.cursor_col, history.cursor_row, history.cursor_cols), (4, 1, 2));
        assert!(history.bgs.iter().any(|b| (b.col, b.row, b.cols) == (4, 1, 2)));

        term.scroll_display(Scroll::Bottom);
        parser.advance(&mut term, "\x1b[1;6H中\x1b[1;6H".as_bytes());
        let padding = snapshot_grid(&term, &palette, true, None);
        assert_eq!((padding.cursor_col, padding.cursor_row, padding.cursor_cols), (5, 0, 1));
        parser.advance(&mut term, "\x1b[?1049h\x1b[1;5H中\x1b[1;5H".as_bytes());
        term.resize(TermSize::new(5, 3));
        let clipped = snapshot_grid(&term, &palette, true, None);
        assert_eq!((clipped.cursor_col, clipped.cursor_row, clipped.cursor_cols), (4, 0, 1));
    }

    #[test]
    fn viewport_snapshot_owns_wide_and_combining_text_and_cursor_state() {
        let mut term = alacritty_terminal::term::Term::new(
            Default::default(), &TermSize::new(12, 3), VoidListener,
        );
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, "a\u{301}b中DE\r\n\x1b[5 q".as_bytes());
        let palette = Palette { foreground: 0xf0f0f0, background: 0x101010,
            cursor: 0xff00aa, ansi: [0; 16] };
        let snapshot = snapshot_grid(&term, &palette, true, None);
        // Later PTY output cannot alter an already-composed frame.
        parser.advance(&mut term, b"\x1b[2J\x1b[2 q");
        let runs: Vec<_> = snapshot.batches.iter().map(|(row, b)| (*row, b.col, b.text.as_str(), b.scalars)).collect();
        assert_eq!(runs, vec![(0, 0, "a\u{301}", 2), (0, 1, "b", 1), (0, 2, "中", 1), (0, 4, "DE", 2)]);
        assert_eq!((snapshot.cols, snapshot.rows, snapshot.cursor_col, snapshot.cursor_row), (12, 3, 0, 1));
        assert!(snapshot.show_cursor);
        assert_eq!(snapshot.cursor_shape, CursorShape::Beam);
    }
}
