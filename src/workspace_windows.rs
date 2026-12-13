//! Multiple windows: tab tear-off and cross-window moves, the dropdown (Quake)
//! window, and session save/restore. Panes are GPUI entities owned by the
//! app, so moving a tab hands its `TerminalView`s to another window's
//! workspace without touching the PTY or SSH session underneath.
use super::*;
use purrminal_config::ProfileKind;
use crate::motion::{Presence, durations, ease_out_cubic};
use crate::session_restore::{self as sr, Layout, SessionFile, TabState, WindowState};
use crate::tearoff::{self, Landing, Rect};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Process-wide pane/tab id, unique across windows.
pub(crate) fn alloc_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavor {
    Normal,
    Quake,
}

/// Only tabs and panes recreated from the saved layout, before any fallback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RestoreCounts {
    tabs: usize,
    panes: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct RestoreReceipt {
    saved_panes: usize,
    restored: RestoreCounts,
}

impl RestoreReceipt {
    pub fn record(&mut self, counts: RestoreCounts) {
        self.restored.tabs += counts.tabs;
        self.restored.panes += counts.panes;
    }

    fn message(self, locale: Locale) -> (&'static str, String, ToastTone) {
        let skipped = self.saved_panes - self.restored.panes;
        let (title, tone) = if self.restored.panes == 0 {
            ("Session not restored", ToastTone::Warning)
        } else if skipped > 0 {
            ("Session partially restored", ToastTone::Warning)
        } else {
            ("Session restored", ToastTone::Success)
        };
        (locale.text(title), locale.restore_counts(self.restored.tabs, self.restored.panes, skipped), tone)
    }
}

pub enum Seed<'a> {
    Fresh(Option<Profile>),
    #[cfg(target_os = "linux")]
    Directory(crate::startup_cwd::Launch),
    Adopt(AdoptedTabs),
    Restore(WindowState, &'a mut RestoreCounts),
}

/// A tab in transit between windows: its layout and live panes.
pub struct TabTransfer {
    tab: Tab,
    pinned: bool,
    views: Vec<(u64, Entity<TerminalView>)>,
    schemes: Vec<(u64, Option<String>)>,
    profiles: Vec<(u64, Profile)>,
    broadcast: bool,
    configured_font: f32,
}

#[derive(Default)]
pub struct AdoptedTabs {
    tabs: Vec<TabTransfer>,
    active_tab: Option<u64>,
}

impl AdoptedTabs {
    fn single(tab: TabTransfer) -> Self {
        Self { tabs: vec![tab], active_tab: None }
    }
}

/// Restore selection by identity after pinning and adoption establish order.
/// A missing ID leaves the selection made by normal adoption in place.
fn select_adopted_tab(tabs: &mut TabModel<Tab>, active_tab: Option<u64>) {
    if let Some(index) = active_tab.and_then(|id| tabs.position(|tab| tab.id == id)) {
        tabs.select(index);
    }
}

/// Links such as SSH reconnect and SFTP belong to the source window's hub.
fn tab_has_window_link(tab: &Tab, has_link: impl FnMut(u64) -> bool) -> bool {
    tab.panes.leaves().into_iter().any(has_link)
}

/// A retained dropdown must keep every tab in its original workspace.
/// Preflight the whole set before detaching even a movable first tab.
fn quake_stash_len(tabs: &TabModel<Tab>, only_window: bool, mut has_link: impl FnMut(u64) -> bool) -> Option<usize> {
    if only_window || tabs.iter().any(|tab| tab_has_window_link(tab, &mut has_link)) {
        None
    } else {
        Some(tabs.len())
    }
}

#[derive(Clone)]
pub struct OpenArgs {
    pub config: Config,
    pub config_file: ConfigFile,
    pub vault: SharedVault,
}

#[derive(Default)]
pub struct Hub {
    windows: Vec<(WindowHandle<Workspace>, Flavor)>,
    quake: Option<WindowHandle<Workspace>>,
    /// Tabs of the hidden dropdown; they keep running while it is closed.
    quake_stash: AdoptedTabs,
    args: Option<OpenArgs>,
    save_pending: bool,
    /// Explicit launches do not participate in layout checkpointing in this process.
    checkpoint_isolated: bool,
    /// A startup or later checkpoint rejection sticks until the next launch.
    checkpoint_rejected: bool,
    /// The live global hotkey grab and the chord it holds.
    quake_grab: Option<(String, crate::global_hotkey::Grab)>,
}

impl Global for Hub {}

pub fn default_size() -> Size<Pixels> {
    let (w, h) = std::env::var("PURRMINAL_SIZE")
        .ok()
        .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))))
        .unwrap_or((1100.0f32, 680.0f32));
    size(px(w), px(h))
}

fn quake_bounds(cx: &App) -> Bounds<Pixels> {
    let screen = cx.primary_display().map(|d| d.bounds())
        .unwrap_or_else(|| Bounds::new(point(px(0.), px(0.)), size(px(1280.), px(800.))));
    let h = (screen.size.height * 0.42).max(px(260.));
    Bounds::new(screen.origin, size(screen.size.width, h))
}

/// Live workspace windows (closed ones are pruned).
fn live(cx: &mut App) -> Vec<(WindowHandle<Workspace>, Flavor)> {
    let ids: HashSet<WindowId> = cx.windows().iter().map(|w| w.window_id()).collect();
    let hub = cx.default_global::<Hub>();
    hub.windows.retain(|(h, _)| ids.contains(&h.window_id()));
    if hub.quake.is_some_and(|q| !ids.contains(&q.window_id())) {
        hub.quake = None;
    }
    hub.windows.clone()
}

/// Every connected display, in screen coordinates.
fn display_rects(cx: &App) -> Vec<Rect> {
    cx.displays().iter().map(|d| rect(d.bounds())).collect()
}

fn unrect(r: Rect) -> Bounds<Pixels> {
    Bounds::new(point(px(r.x), px(r.y)), size(px(r.w), px(r.h)))
}

/// A window rectangle moved and shrunk so it is fully visible.
pub fn on_screen(cx: &App, b: Bounds<Pixels>) -> Bounds<Pixels> {
    unrect(tearoff::fit_on_screen(rect(b), &display_rects(cx)))
}

pub fn open_window(cx: &mut App, args: OpenArgs, seed: Seed<'_>, flavor: Flavor, bounds: Option<WindowBounds>) -> Option<WindowHandle<Workspace>> {
    let window_bounds = match (bounds, flavor) {
        // Remembered or torn-off placement: never leave it off screen.
        (Some(WindowBounds::Windowed(b)), Flavor::Normal) => WindowBounds::Windowed(on_screen(cx, b)),
        (Some(WindowBounds::Maximized(b)), Flavor::Normal) => WindowBounds::Maximized(on_screen(cx, b)),
        (Some(b), _) => b,
        (None, Flavor::Quake) => WindowBounds::Windowed(quake_bounds(cx)),
        (None, Flavor::Normal) => {
            let n = live(cx).iter().filter(|(_, f)| *f == Flavor::Normal).count() as f32;
            let b = Bounds::centered(None, default_size(), cx);
            WindowBounds::Windowed(on_screen(cx, Bounds::new(point(b.origin.x + px(32. * n), b.origin.y + px(32. * n)), b.size)))
        }
    };
    let options = WindowOptions {
        window_bounds: Some(window_bounds),
        app_id: Some("purrminal".into()),
        titlebar: Some(TitlebarOptions { title: Some("Purrminal".into()), ..Default::default() }),
        is_movable: flavor == Flavor::Normal,
        ..Default::default()
    };
    cx.default_global::<Hub>().args.get_or_insert_with(|| args.clone());
    let OpenArgs { config, config_file, vault } = args;
    let handle = cx
        .open_window(options, move |window, cx| {
            #[cfg(target_os = "linux")]
            if flavor == Flavor::Normal {
                window.on_window_should_close(cx, |window, cx| {
                    save_last_normal_before_close(window, cx);
                    true
                });
            }
            cx.new(|cx| Workspace::new(config, config_file, vault, seed, flavor, window, cx))
        })
        .map_err(|e| log::error!("open window: {e:#}"))
        .ok()?;
    let hub = cx.default_global::<Hub>();
    hub.windows.push((handle, flavor));
    if flavor == Flavor::Quake {
        hub.quake = Some(handle);
    }
    let _ = handle.update(cx, |_, window, _| window.activate_window());
    Some(handle)
}

// ───────────────────────────── moving tabs ─────────────────────────────

pub enum Target {
    Window(WindowHandle<Workspace>),
    NewWindow(Option<Point<Pixels>>),
}

/// Move one tab out of `from` into another or a new window. The source window
/// closes if that was its last tab.
pub fn move_tab(cx: &mut App, from: WindowHandle<Workspace>, tab_id: u64, to: Target) {
    let taken = from.update(cx, |ws, window, cx| {
        let i = ws.tabs.position(|t| t.id == tab_id)?;
        let size = window.bounds().size;
        let t = ws.take_tab(i, window, cx)?;
        let empty = ws.tabs.is_empty();
        if !empty {
            ws.focus_active(window, cx);
        }
        cx.notify();
        Some((t, empty, ws.open_args(), size))
    });
    let Ok(Some((transfer, empty, args, size))) = taken else { return };
    match to {
        Target::Window(h) => {
            let mut transfer = Some(transfer);
            let ok = h.update(cx, |ws, window, cx| {
                if let Some(t) = transfer.take() {
                    ws.adopt_tab(t, window, cx);
                }
                ws.toast(ws.tr("Tab moved here").to_string(), None, ToastTone::Accent, cx);
                window.activate_window();
            });
            if ok.is_err()
                && let Some(t) = transfer
            {
                open_window(cx, args, Seed::Adopt(AdoptedTabs::single(t)), Flavor::Normal, None);
            }
        }
        Target::NewWindow(origin) => {
            let bounds = origin.map(|o| WindowBounds::Windowed(Bounds::new(o, size)));
            open_window(cx, args, Seed::Adopt(AdoptedTabs::single(transfer)), Flavor::Normal, bounds);
        }
    }
    if empty {
        let _ = from.update(cx, |_, window, _| window.remove_window());
    }
    schedule_save(cx);
}

/// Pointer released after a tab drag at a screen position.
fn finish_tab_drop(cx: &mut App, from: WindowHandle<Workspace>, tab_id: u64, at: Point<Pixels>, strip: Rect, source: Rect, alone: bool) {
    let mut others = Vec::new();
    for (h, flavor) in live(cx) {
        if h.window_id() == from.window_id() || flavor == Flavor::Quake {
            continue;
        }
        if let Ok(b) = h.update(cx, |_, window, _| window.bounds()) {
            others.push((h, rect(b)));
        }
    }
    match tearoff::landing(f32::from(at.x), f32::from(at.y), source, strip, &others, alone) {
        Landing::Stay => {}
        Landing::Window(h) => move_tab(cx, from, tab_id, Target::Window(h)),
        Landing::NewWindow { x, y } => {
            let (ox, oy) = tearoff::new_window_origin(x, y, 40.);
            move_tab(cx, from, tab_id, Target::NewWindow(Some(point(px(ox), px(oy)))));
        }
    }
}

fn geometry_of(window: &Window) -> sr::Geometry {
    let (b, maximized) = match window.window_bounds() {
        WindowBounds::Windowed(b) => (b, false),
        WindowBounds::Maximized(b) => (b, true),
        WindowBounds::Fullscreen(b) => (b, false),
    };
    sr::Geometry { x: f32::from(b.origin.x), y: f32::from(b.origin.y), w: f32::from(b.size.width), h: f32::from(b.size.height), maximized }
}

fn rect(b: Bounds<Pixels>) -> Rect {
    Rect { x: f32::from(b.origin.x), y: f32::from(b.origin.y), w: f32::from(b.size.width), h: f32::from(b.size.height) }
}

// ───────────────────────────── dropdown (Quake) ─────────────────────────────

pub fn toggle_quake(cx: &mut App) {
    live(cx);
    if let Some(h) = cx.default_global::<Hub>().quake {
        let _ = h.update(cx, |ws, window, cx| ws.quake_toggle_visible(window, cx));
        return;
    }
    let args = live(cx).iter().find(|(_, f)| *f == Flavor::Normal)
        .and_then(|(h, _)| h.read_with(cx, |ws, _| ws.open_args()).ok())
        .or_else(|| cx.default_global::<Hub>().args.clone());
    let Some(args) = args else { return };
    let stash = std::mem::take(&mut cx.default_global::<Hub>().quake_stash);
    open_window(cx, args, Seed::Adopt(stash), Flavor::Quake, None);
}

/// Start the X11 global hotkey listener, if configured.
pub fn start_quake_hotkey(cx: &mut App, config: &Config) {
    set_quake_hotkey(cx, config.appearance.quake_hotkey.as_deref());
}

/// Bind (or with `None`, release) the global dropdown hotkey. Rebinding the
/// chord that is already held does nothing; a chord that cannot be grabbed
/// leaves no grab. Returns whether the hotkey is live afterwards.
pub fn set_quake_hotkey(cx: &mut App, hotkey: Option<&str>) -> bool {
    let hub = cx.default_global::<Hub>();
    if hub.quake_grab.as_ref().map(|(h, _)| h.as_str()) == hotkey {
        return hotkey.is_some();
    }
    // Release first: the old grab must be gone before the same key is regrabbed.
    hub.quake_grab = None;
    let Some(hotkey) = hotkey else { return false };
    let Some(grab) = crate::global_hotkey::spawn(hotkey) else { return false };
    let rx = grab.events.clone();
    cx.default_global::<Hub>().quake_grab = Some((hotkey.to_string(), grab));
    cx.spawn(async move |cx: &mut AsyncApp| {
        // Ends by itself when the grab is dropped (its sender goes away).
        while rx.recv_async().await.is_ok() {
            if cx.update(toggle_quake).is_err() {
                break;
            }
        }
    })
    .detach();
    true
}

// ───────────────────────────── session save ─────────────────────────────

pub fn schedule_save(cx: &mut App) {
    let hub = cx.default_global::<Hub>();
    if hub.checkpoint_isolated || hub.save_pending {
        return;
    }
    hub.save_pending = true;
    let timer = cx.background_executor().timer(Duration::from_millis(400));
    cx.spawn(async move |cx: &mut AsyncApp| {
        timer.await;
        let _ = cx.update(save_now);
    })
    .detach();
}

/// Snapshot every normal window. No live window keeps the previous file. A
/// live window containing only explicit templates is intentionally empty.
pub fn save_now(cx: &mut App) {
    let hub = cx.default_global::<Hub>();
    hub.save_pending = false;
    if hub.checkpoint_isolated || !sr::enabled() {
        return;
    }
    let Some(path) = sr::default_path() else { return };
    let mut file = SessionFile { version: sr::VERSION, windows: Vec::new() };
    let mut named_only = false;
    for (h, flavor) in live(cx) {
        if flavor != Flavor::Normal {
            continue;
        }
        if let Ok(snapshot) = h.update(cx, |ws, window, cx| {
            if !sr::configured(&ws.config) {
                return None;
            }
            let mut state = ws.snapshot(cx);
            if let Some(s) = state.as_mut() {
                s.geometry = Some(geometry_of(window));
            }
            Some((state, ws.has_named_only()))
        }) {
            // An opted-out normal window vetoes the whole shared checkpoint.
            let Some((state, only_named)) = snapshot else { return };
            file.windows.extend(state);
            named_only |= only_named;
        }
    }
    if (file.windows.is_empty() && !named_only) || !checkpoint_writable(cx, &path) {
        return;
    }
    write_checkpoint(&path, &file);
}

fn write_checkpoint(path: &std::path::Path, file: &SessionFile) {
    if let Err(e) = sr::save(path, file) {
        log::warn!("session save {}: {e}", path.display());
    }
}

#[cfg(target_os = "linux")]
fn save_last_normal_before_close(window: &Window, cx: &mut App) {
    if !sr::enabled() {
        return;
    }
    let Some(workspace) = window.root::<Workspace>().flatten() else { return };
    let ws = workspace.read(cx);
    if ws.ix.restoring || !sr::configured(&ws.config) {
        return;
    }

    let closing = window.window_handle().window_id();
    let open = cx.windows();
    if cx.try_global::<Hub>().is_some_and(|hub| hub.windows.iter().any(|(handle, flavor)| {
        *flavor == Flavor::Normal && handle.window_id() != closing
            && open.iter().any(|other| other.window_id() == handle.window_id())
    })) {
        return;
    }
    let Some(path) = sr::default_path() else { return };
    // The closing window is already borrowed by GPUI. Read it directly
    // before teardown instead of reentering it through a window handle.
    let mut state = ws.snapshot(cx);
    if let Some(state) = state.as_mut() {
        state.geometry = Some(geometry_of(window));
    } else if !ws.has_named_only() {
        return;
    }
    if checkpoint_writable(cx, &path) {
        write_checkpoint(&path, &SessionFile { version: sr::VERSION, windows: state.into_iter().collect() });
    }
}

/// Keep working directories fresh even when nothing structural changes.
pub fn start_periodic_save(cx: &mut App) {
    if cx.default_global::<Hub>().checkpoint_isolated {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            cx.background_executor().timer(Duration::from_secs(15)).await;
            if cx.update(save_now).is_err() {
                break;
            }
        }
    })
    .detach();
}

/// Inspect the default launch's layout before attempting to restore it.
pub fn inspect_checkpoint(config: &Config) -> Option<sr::CheckpointRead> {
    if !sr::enabled() {
        return None;
    }
    sr::inspect_for_launch(config, sr::default_path)
}

pub fn set_checkpoint_policy(cx: &mut App, isolated: bool, rejected: bool) {
    let hub = cx.default_global::<Hub>();
    hub.checkpoint_isolated = isolated;
    hub.checkpoint_rejected = rejected;
}

fn checkpoint_writable(cx: &mut App, path: &std::path::Path) -> bool {
    let hub = cx.default_global::<Hub>();
    !hub.checkpoint_isolated && sr::may_mutate_checkpoint(path, &mut hub.checkpoint_rejected)
}

/// Startup: the pruned plan and a receipt for the original, nonempty save.
pub fn restorable(config: &Config, checkpoint: Option<sr::CheckpointRead>) -> Option<(SessionFile, RestoreReceipt)> {
    let sr::CheckpointRead::Compatible(file) = checkpoint? else { return None };
    restore_plan(config, file)
}

pub fn show_checkpoint_rejected(cx: &mut App, window: WindowHandle<Workspace>) {
    let _ = window.update(cx, |ws, _, cx| {
        let title = ws.tr("Session file was left unchanged");
        let detail = ws.tr("Could not read it. This run will not replace it.");
        ws.toast_for(title, Some(detail.to_owned()), ToastTone::Warning, 8000, cx);
    });
}

fn restore_plan(config: &Config, file: SessionFile) -> Option<(SessionFile, RestoreReceipt)> {
    let keep = |id: &str| config.profile(id).is_some_and(|p| matches!(p.kind, ProfileKind::Local(_)));
    let (file, skipped) = file.restorable(&keep);
    let saved_panes = file.pane_count() + skipped;
    (saved_panes != 0).then_some((file, RestoreReceipt { saved_panes, restored: RestoreCounts::default() }))
}

pub fn show_restore_receipt(cx: &mut App, window: WindowHandle<Workspace>, receipt: RestoreReceipt) {
    let _ = window.update(cx, |ws, _, cx| {
        let (title, detail, tone) = receipt.message(ws.locale());
        ws.toast_for(title, Some(detail), tone, 3600, cx);
    });
}

// ───────────────────────────── workspace side ─────────────────────────────

impl Workspace {
    pub(super) fn open_args(&self) -> OpenArgs {
        OpenArgs { config: self.config.clone(), config_file: self.config_file.clone(), vault: self.vault.clone() }
    }

    /// Create an independent, normal workspace, even from the dropdown.
    /// In particular don't take a tab, reuse an explicit launch command, or
    /// run startup checkpoint inspection again. Workspace::new forks the save
    /// baseline for its own config value. Defer native focus changes until
    /// dispatch has released the source window.
    pub(super) fn open_fresh_window(&self, cx: &mut Context<Self>) {
        let args = self.open_args();
        let origin = cx.entity().downgrade();
        cx.defer(move |cx| {
            if open_window(cx, args, Seed::Fresh(None), Flavor::Normal, None).is_none() {
                let _ = origin.update(cx, |ws, cx| {
                    ws.toast(ws.tr("Could not open a new window").to_owned(), None, ToastTone::Warning, cx);
                });
            }
        });
    }

    pub(super) fn apply_seed(&mut self, seed: Seed<'_>, window: &mut Window, cx: &mut Context<Self>) {
        match seed {
            #[cfg(target_os = "linux")]
            Seed::Directory(launch) => {
                match launch.spawn(&self.config) {
                    Ok((profile, session)) => {
                        let id = alloc_id();
                        self.install_session(id, session, &profile, None, window, cx);
                        self.open_single_pane_tab(id);
                    }
                    Err(error) => {
                        log::error!("could not open --cwd shell: {error:#}");
                        self.workspace_launch_failed = true;
                        self.focus_active(window, cx);
                        // Never substitute the configured default (possibly a
                        // remote session) if the requested directory changed.
                        return;
                    }
                }
            }
            // A fresh window should not launch a failed default *twice*.
            // Explicit launches still get the existing default fallback.
            Seed::Fresh(Some(profile)) => self.new_tab(profile, window, cx),
            Seed::Fresh(None) => {}
            Seed::Adopt(AdoptedTabs { tabs, active_tab }) => {
                for t in tabs {
                    self.adopt_tab(t, window, cx);
                }
                select_adopted_tab(&mut self.tabs, active_tab);
            }
            Seed::Restore(state, counts) => {
                *counts = self.restore_window(state, window, cx);
            }
        }
        if self.flavor == Flavor::Quake {
            self.ix.quake = Some(Presence::enter(Instant::now()));
        }
        if self.tabs.is_empty() {
            self.new_tab(self.config.default_profile(), window, cx);
        }
        self.focus_active(window, cx);
    }

    /// Detach tab `i` with its live panes, for another window.
    pub(super) fn take_tab(&mut self, i: usize, _window: &mut Window, cx: &mut Context<Self>) -> Option<TabTransfer> {
        let tab = self.tabs.get(i)?;
        let remote = self.remote.read(cx);
        if tab_has_window_link(tab, |id| remote.link(id).is_some()) {
            self.toast(self.tr("SSH tabs stay in their window").to_string(), None, ToastTone::Warning, cx);
            return None;
        }
        self.detach_tab(i, cx)
    }

    /// Transfer a tab whose link ownership has already been checked.
    fn detach_tab(&mut self, i: usize, cx: &mut Context<Self>) -> Option<TabTransfer> {
        let pinned = self.tabs.is_pinned(i);
        let tab = self.tabs.close(i)?;
        self.observe_named_review_source();
        if self.ix.rename.as_ref().is_some_and(|r| r.tab_id == tab.id) {
            self.ix.rename = None;
        }
        let mut views = Vec::new();
        let mut schemes = Vec::new();
        let mut profiles = Vec::new();
        for id in tab.panes.leaves() {
            self.copy_drag.cancel_owner(id);
            self.ix.subs.remove(&id);
            if let Some(v) = self.terminals.remove(&id) {
                views.push((id, v));
            }
            if let Some(s) = self.schemes.remove(&id) {
                schemes.push((id, s));
            }
            if let Some(p) = self.ix.pane_profiles.remove(&id) {
                profiles.push((id, p));
            }
            self.ix.activity.remove(&id);
            self.ix.bells.remove(&id);
            if self.ix.menu.as_ref().is_some_and(|m| m.pane == id) {
                self.ix.menu = None;
            }
            if self.find.as_ref().is_some_and(|f| f.pane == id) {
                self.find = None;
            }
        }
        let broadcast = self.ix.broadcast.remove(&tab.id);
        cx.notify();
        let configured_font = self.config.appearance.effective_font_size();
        Some(TabTransfer { tab, pinned, views, schemes, profiles, broadcast, configured_font })
    }

    pub(super) fn adopt_tab(&mut self, t: TabTransfer, window: &mut Window, cx: &mut Context<Self>) {
        let font = self.config.appearance.effective_font_size();
        for (id, view) in t.views {
            let copy_drag = self.copy_drag.clone();
            view.update(cx, |v, cx| {
                v.rehome(copy_drag, self.ix.motion, &self.config);
                if t.configured_font != font { v.font_size = font; }
                cx.notify();
            });
            self.attach_terminal(id, &view, window, cx);
            self.terminals.insert(id, view);
        }
        self.schemes.extend(t.schemes);
        self.ix.pane_profiles.extend(t.profiles);
        let tab_id = t.tab.id;
        if t.broadcast {
            self.ix.broadcast.insert(tab_id);
        }
        let mut index = self.tabs.open(t.tab);
        if t.pinned {
            index = self.tabs.set_pinned(index, true).unwrap_or(index);
        }
        self.tabs.select(index);
        self.observe_named_review_source();
        self.ix.tab_born.insert(tab_id, Instant::now());
        self.sync_broadcast(cx);
        self.sync_window_title(window, cx);
        self.schedule_session_save(cx);
        cx.notify();
    }

    /// The last tab closed: close this window (the app quits with the last one).
    pub(super) fn close_empty_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut save_remaining = false;
        if self.flavor == Flavor::Normal && sr::configured(&self.config) && sr::enabled() {
            // Only normal workspaces are checkpointed. A visible dropdown
            // must not bring an explicitly closed normal layout back.
            let closing = window.window_handle().window_id();
            let others = live(cx).iter().any(|(handle, flavor)| {
                *flavor == Flavor::Normal && handle.window_id() != closing
            });
            if others {
                save_remaining = true;
            } else if let Some(path) = sr::default_path() && checkpoint_writable(cx, &path) {
                // Closing the last tab on purpose means "start fresh next time".
                let _ = std::fs::remove_file(path);
            }
        }
        window.remove_window();
        if save_remaining {
            // The closed window must be absent from the next checkpoint.
            schedule_save(cx);
        }
    }

    pub(super) fn schedule_session_save(&mut self, cx: &mut Context<Self>) {
        if self.ix.restoring || self.flavor != Flavor::Normal || !sr::configured(&self.config) {
            return;
        }
        schedule_save(cx);
    }

    pub(super) fn snapshot(&self, cx: &App) -> Option<WindowState> {
        let mut tabs = Vec::new();
        let original_active = self.tabs.active_index().unwrap_or(0);
        let mut active = 0;
        for (i, tab) in self.tabs.iter().enumerate() {
            // Startup restore is ID-only and best-effort. It cannot preserve
            // named layout drift/whole-tree validation or deliberate open.
            if tab.named_template {
                continue;
            }
            let Some(layout) = self.layout_of(&tab.panes, cx) else { continue };
            if i <= original_active {
                active = tabs.len();
            }
            let focused = tab.panes.leaves().iter().position(|p| *p == tab.focused).unwrap_or(0);
            tabs.push(TabState { name: tab.name.clone(), pinned: self.tabs.is_pinned(i), focused, layout });
        }
        (!tabs.is_empty()).then_some(WindowState { geometry: None, active, tabs })
    }

    fn has_named_only(&self) -> bool {
        !self.tabs.is_empty() && self.tabs.iter().all(|tab| tab.named_template)
    }

    fn layout_of(&self, tree: &PaneTree, cx: &App) -> Option<Layout> {
        match tree {
            PaneTree::Leaf(id) => {
                let profile = self.ix.pane_profiles.get(id)?;
                let cwd = match profile.kind {
                    ProfileKind::Local(_) => self.terminals.get(id).and_then(|v| v.read(cx).cwd()),
                    _ => None,
                };
                Some(if profile.is_builtin_local() {
                    Layout::BuiltinLocal { cwd }
                } else {
                    Layout::leaf(profile.id.clone(), cwd)
                })
            }
            PaneTree::Split { axis, ratio, first, second, .. } => {
                let a = self.layout_of(first, cx);
                let b = self.layout_of(second, cx);
                match (a, b) {
                    (Some(a), Some(b)) => Some(Layout::Split {
                        axis: if *axis == Axis::Horizontal { "row".into() } else { "column".into() },
                        ratio: *ratio,
                        first: Box::new(a),
                        second: Box::new(b),
                    }),
                    (Some(x), None) | (None, Some(x)) => Some(x),
                    (None, None) => None,
                }
            }
        }
    }

    fn restore_window(&mut self, state: WindowState, window: &mut Window, cx: &mut Context<Self>) -> RestoreCounts {
        self.ix.restoring = true;
        let mut opened = Vec::new();
        let mut panes = 0;
        let mut active = sr::RestoreIndex::new(state.active);
        for t in state.tabs {
            let mut focused = sr::RestoreIndex::new(t.focused);
            let tree = self.build_layout(&t.layout, &mut focused, window, cx);
            active.visit(tree.is_some());
            let Some(tree) = tree else { continue };
            panes += focused.kept;
            let leaves = tree.leaves();
            let id = leaves[0];
            let focused = leaves.get(focused.remapped.unwrap_or(t.focused)).copied().unwrap_or(id);
            let mut index = self.tabs.open(Tab { id, panes: tree, focused, maximized: false, name: t.name, named_template: false });
            if t.pinned {
                index = self.tabs.set_pinned(index, true).unwrap_or(index);
            }
            opened.push(id);
            let _ = index;
        }
        if let Some(active) = opened.get(active.remapped.unwrap_or(state.active))
            && let Some(i) = self.tabs.position(|t| t.id == *active)
        {
            self.tabs.select(i);
        }
        self.ix.restoring = false;
        self.sync_window_title(window, cx);
        RestoreCounts { tabs: active.kept, panes }
    }

    fn build_layout(
        &mut self, layout: &Layout, focused: &mut sr::RestoreIndex,
        window: &mut Window, cx: &mut Context<Self>,
    ) -> Option<PaneTree> {
        match layout {
            Layout::Leaf { .. } | Layout::BuiltinLocal { .. } => {
                let (profile, cwd) = match layout {
                    Layout::Leaf { profile, cwd } => (
                        self.config.profile(profile).filter(|p| matches!(p.kind, ProfileKind::Local(_))).cloned(),
                        cwd,
                    ),
                    Layout::BuiltinLocal { cwd } => (Some(self.config.builtin_local_profile()), cwd),
                    Layout::Split { .. } => unreachable!("not a session leaf"),
                };
                let leaf = profile.and_then(|mut p| {
                    if let (ProfileKind::Local(opts), Some(dir)) = (&mut p.kind, cwd)
                        && std::path::Path::new(dir).is_dir()
                    {
                        opts.cwd = Some(dir.clone());
                    }
                    self.spawn_terminal(&p, None, window, cx).map(PaneTree::Leaf)
                });
                focused.visit(leaf.is_some());
                leaf
            }
            Layout::Split { axis, ratio, first, second } => {
                let a = self.build_layout(first, focused, window, cx);
                let b = self.build_layout(second, focused, window, cx);
                match (a, b) {
                    (Some(a), Some(b)) => Some(PaneTree::Split {
                        id: b.leaves()[0],
                        axis: if axis == "column" { Axis::Vertical } else { Axis::Horizontal },
                        ratio: crate::panes::restored_split_ratio(*ratio),
                        first: Box::new(a),
                        second: Box::new(b),
                    }),
                    (Some(x), None) | (None, Some(x)) => Some(x),
                    (None, None) => None,
                }
            }
        }
    }

    // ── tear-off ──

    pub(super) fn note_strip_cell(&mut self, cell: Bounds<Pixels>, pointer: Point<Pixels>) {
        let hint = match self.ix.strip_hint {
            Some(h) => h.union(&cell),
            None => cell,
        };
        self.ix.strip_hint = Some(hint);
        let d = px(tearoff::TEAR_DISTANCE);
        let near = pointer.x >= hint.origin.x - d && pointer.x < hint.origin.x + hint.size.width + d
            && pointer.y >= hint.origin.y - d && pointer.y < hint.origin.y + hint.size.height + d;
        self.ix.tear_hint.set(!near);
    }

    /// Window-level release listener while a tab drag is active.
    pub(super) fn tab_drag_listener(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.ix.dragging?;
        let weak = cx.entity().downgrade();
        Some(canvas(|_, _, _| (), move |_, _, window, _| {
            let weak = weak.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left {
                    return;
                }
                let _ = weak.update(cx, |ws, cx| ws.end_tab_drag(ev.position, window, cx));
            });
        }).absolute().top_0().left_0().size_full().into_any_element())
    }

    fn end_tab_drag(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab_id) = self.ix.dragging.take() else { return };
        self.ix.tear_hint.set(false);
        let Some(from) = window.window_handle().downcast::<Workspace>() else { return };
        let wb = window.bounds();
        let at = point(wb.origin.x + position.x, wb.origin.y + position.y);
        let strip_local = self.ix.strip_hint.take()
            .unwrap_or_else(|| Bounds::new(point(px(0.), px(0.)), size(wb.size.width, px(36.))));
        let strip = Rect {
            x: f32::from(wb.origin.x + strip_local.origin.x),
            y: f32::from(wb.origin.y + strip_local.origin.y),
            w: f32::from(strip_local.size.width),
            h: f32::from(strip_local.size.height),
        };
        let source = rect(wb);
        let alone = self.tabs.len() == 1;
        cx.notify();
        cx.defer(move |cx| finish_tab_drop(cx, from, tab_id, at, strip, source, alone));
    }

    /// Palette/keyboard: move the active tab into a new window.
    pub(super) fn tear_off_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab_id) = self.tabs.active().map(|t| t.id) else { return };
        let Some(from) = window.window_handle().downcast::<Workspace>() else { return };
        if self.tabs.len() == 1 {
            self.toast(self.tr("Only tab in this window").to_string(), None, ToastTone::Warning, cx);
            return;
        }
        let wb = window.bounds();
        let origin = point(wb.origin.x + px(48.), wb.origin.y + px(48.));
        cx.defer(move |cx| move_tab(cx, from, tab_id, Target::NewWindow(Some(origin))));
    }

    // ── dropdown ──

    pub(super) fn quake_toggle_visible(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        match self.ix.quake.as_mut() {
            Some(p) if !p.is_exiting() && window.is_window_active() => {
                p.exit(now);
                let ms = self.ix.motion.duration(durations::SLOW);
                let timer = cx.background_executor().timer(ms + Duration::from_millis(16));
                cx.spawn_in(window, async move |this, cx| {
                    timer.await;
                    let _ = this.update_in(cx, |ws, window, cx| ws.quake_stash_and_close(window, cx));
                })
                .detach();
            }
            _ => {
                // Shown but unfocused, or mid-exit: bring it back.
                self.ix.quake = Some(Presence::enter(now));
                window.activate_window();
                self.focus_active(window, cx);
            }
        }
        cx.notify();
    }

    fn quake_stash_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ix.quake.as_ref().is_some_and(|p| p.is_exiting()) {
            return;
        }
        let remote = self.remote.read(cx);
        let Some(tab_count) = quake_stash_len(&self.tabs, cx.windows().len() <= 1, |id| remote.link(id).is_some()) else {
            // Preserve the same workspace, either because it is the only
            // window or because closing it would drop a window-owned link.
            window.minimize_window();
            return;
        };
        let active_tab = self.tabs.active().map(|tab| tab.id);
        // This is one synchronous workspace update. Each detachment removes
        // the first tab, preserving pin and transfer order.
        let stash = (0..tab_count).filter_map(|_| self.detach_tab(0, cx)).collect();
        let hub = cx.default_global::<Hub>();
        hub.quake_stash = AdoptedTabs { tabs: stash, active_tab };
        hub.quake = None;
        window.remove_window();
    }

    /// Dropdown slide: content offset in pixels (negative = above the top edge).
    pub(super) fn quake_offset(&mut self, window: &mut Window) -> Option<f32> {
        let motion = self.ix.motion;
        let p = self.ix.quake.as_mut()?;
        let ms = if p.is_exiting() { durations::SLOW } else { durations::SLOW };
        let (v, more) = p.sample(motion, ms, Instant::now());
        if more {
            window.request_animation_frame();
        }
        let h = f32::from(window.bounds().size.height);
        Some(-(1. - ease_out_cubic(v)) * h)
    }
}

#[cfg(test)]
mod adopted_tab_selection_tests {
    use super::*;

    fn tab(id: u64, pane: u64) -> Tab {
        Tab { id, panes: PaneTree::Leaf(pane), focused: pane, maximized: false, name: None, named_template: false }
    }

    #[::core::prelude::v1::test]
    fn quake_preflight_keeps_earlier_tabs_when_a_later_split_has_a_window_link() {
        let mut tabs = TabModel::new();
        let pinned = tabs.open(tab(21, 31));
        tabs.set_pinned(pinned, true);
        let mut later = tab(22, 32);
        later.panes = PaneTree::Split {
            id: 33, axis: Axis::Horizontal, ratio: 0.5,
            first: Box::new(PaneTree::Leaf(32)),
            second: Box::new(PaneTree::Leaf(33)),
        };
        later.focused = 32;
        tabs.open(later);
        let mut checked = Vec::new();

        assert_eq!(quake_stash_len(&tabs, false, |id| {
            checked.push(id);
            id == 33 // Synthetic window-owned metadata, not the active pane.
        }), None);

        assert_eq!(checked, [31, 32, 33]);
        assert_eq!(tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(), [21, 22]);
        assert_eq!(tabs.get(1).unwrap().panes.leaves(), [32, 33]);
        assert!(tabs.is_pinned(0));
        assert_eq!(tabs.active().map(|tab| (tab.id, tab.focused)), Some((22, 32)));
    }

    #[::core::prelude::v1::test]
    fn quake_preflight_retains_only_window_and_counts_an_all_local_stash() {
        let mut tabs = TabModel::new();
        assert_eq!(quake_stash_len(&tabs, false, |_| false), Some(0));
        tabs.open(tab(21, 31));
        tabs.open(tab(22, 32));
        assert_eq!(quake_stash_len(&tabs, true, |_| panic!("only window never detaches")), None);
        assert_eq!(quake_stash_len(&tabs, false, |_| false), Some(2));
        assert_eq!(tabs.active().map(|tab| tab.id), Some(22));
    }

    #[::core::prelude::v1::test]
    fn reselection_preserves_the_live_focused_pane_after_pin_reordering() {
        let mut tabs = TabModel::new();
        let mut first = tab(21, 31);
        first.panes = PaneTree::Split {
            id: 32, axis: Axis::Horizontal, ratio: 0.5,
            first: Box::new(PaneTree::Leaf(31)),
            second: Box::new(PaneTree::Leaf(32)),
        };
        first.focused = 32;
        tabs.open(first);
        let second = tabs.open(tab(22, 33));
        tabs.open(tab(23, 34));
        tabs.set_pinned(second, true);
        assert_eq!(tabs.active().map(|tab| tab.id), Some(23));

        select_adopted_tab(&mut tabs, Some(21));

        assert_eq!(tabs.active_index(), Some(1));
        assert_eq!(tabs.active().map(|tab| (tab.id, tab.focused)), Some((21, 32)));
        assert_eq!(tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(), [22, 21, 23]);
        assert!(tabs.is_pinned(0));
    }

    #[::core::prelude::v1::test]
    fn missing_or_unset_selection_keeps_the_adoption_default() {
        let mut tabs = TabModel::new();
        tabs.open(tab(21, 31));
        tabs.open(tab(22, 32));

        select_adopted_tab(&mut tabs, Some(93));
        assert_eq!(tabs.active().map(|tab| tab.id), Some(22));
        select_adopted_tab(&mut tabs, None);
        assert_eq!(tabs.active().map(|tab| tab.id), Some(22));

        let mut empty = TabModel::new();
        select_adopted_tab(&mut empty, Some(21));
        assert_eq!(empty.active_index(), None);
    }
}

#[cfg(test)]
mod restore_receipt_tests {
    use super::*;

    fn receipt(saved_panes: usize) -> RestoreReceipt {
        RestoreReceipt { saved_panes, restored: RestoreCounts::default() }
    }

    fn assert_message(receipt: RestoreReceipt, locale: Locale, expected: (&str, &str, ToastTone)) {
        let (title, details, tone) = receipt.message(locale);
        assert_eq!((title, details.as_str(), tone), expected);
    }

    #[::core::prelude::v1::test]
    fn full_receipt_is_singular_and_success_in_both_languages() {
        let mut r = receipt(1);
        r.record(RestoreCounts { tabs: 1, panes: 1 });
        assert_message(r, Locale::English, ("Session restored", "1 tab · 1 pane", ToastTone::Success));
        assert_message(r, Locale::SimplifiedChinese, ("已恢复上次会话", "1 个标签页 · 1 个分屏", ToastTone::Success));
    }

    #[::core::prelude::v1::test]
    fn partial_receipt_aggregates_real_windows_excluding_a_fallback_window() {
        let mut r = receipt(5);
        r.record(RestoreCounts { tabs: 1, panes: 1 });
        r.record(RestoreCounts::default()); // The window opened, but only a fresh fallback lives in it.
        r.record(RestoreCounts { tabs: 1, panes: 2 });
        assert_message(r, Locale::English, ("Session partially restored", "2 tabs · 3 panes · 2 panes not restored", ToastTone::Warning));
        assert_message(r, Locale::SimplifiedChinese, ("已恢复部分会话", "2 个标签页 · 3 个分屏 · 2 个分屏未恢复", ToastTone::Warning));
    }

    #[::core::prelude::v1::test]
    fn empty_save_is_quiet_but_an_all_pruned_save_is_not_a_success() {
        let config = Config::default();
        let empty = SessionFile { version: sr::VERSION, windows: vec![WindowState::default()] };
        assert!(restore_plan(&config, empty).is_none());

        let seed = SessionFile { version: sr::VERSION, windows: vec![WindowState {
            tabs: vec![TabState { name: None, pinned: false, focused: 0, layout: Layout::leaf("removed:profile", None) }],
            ..WindowState::default()
        }] };
        let (plan, r) = restore_plan(&config, seed).expect("remember original saved pane");
        assert!(plan.windows.is_empty());
        assert_message(r, Locale::English, ("Session not restored", "1 pane not restored", ToastTone::Warning));
        assert_message(r, Locale::SimplifiedChinese, ("未恢复上次会话", "1 个分屏未恢复", ToastTone::Warning));
    }
}
