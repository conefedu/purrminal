//! Explicit local named layouts and review-only mixed recipes, separate from startup recovery.
#[path = "workspace_named_layout/mixed.rs"]
mod mixed;
pub(super) const REVIEW_MIXED: &str = mixed::REVIEW;
use super::*;
use crate::named_layout::{self as saved, Node, Record};
use purrminal_config::{LocalOptions, ProfileKind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

const NEEDS_TAB: &str = "This layout needs a named tab with two or more local panes";
const PROFILE_CHANGED: &str = "A local profile is missing or changed. No panes were opened.";
const CWD_MISSING: &str = "A saved working directory is unavailable. No panes were opened.";
const EXECUTABLE: &str = "Choose a local profile with an absolute executable path.";
const LAYOUT_CHANGED: &str = "The saved layout changed. Reopen the command palette.";
const STORE_UNAVAILABLE: &str = "The split layout store is unavailable.";
const BUSY: &str = "A split layout operation is already running.";
const OPEN_FAILED: &str = "Split layout could not be opened";
const WORKSPACE_CHANGED: &str = "The layout was not opened because the workspace changed.";

#[derive(Default)]
pub(super) struct Catalog {
    /// None before discovery, Ok(empty) for a valid empty store, Err only for
    /// an observed failure. Never seed a palette from a failed snapshot.
    latest: Option<Result<Vec<Record>, saved::Error>>,
    /// Exact records offered in this palette. A healthy refresh may add a
    /// new name, but must not retarget an already visible name.
    visible: Vec<Record>,
    /// An independent failed open can invalidate a discovery still in flight.
    invalidations: u64,
    // One foreground mixed review at a time (named_layout_busy). Watch its exact
    // selected record, not the whole catalog, until the read-only callback returns.
    #[cfg(target_os = "linux")]
    reviewing: Option<((u64, u64), Result<Record, &'static str>)>,
}

impl Catalog {
    fn unavailable(&self) -> bool {
        matches!(self.latest, Some(Err(_)))
    }

    fn seed(&mut self) {
        // A new command palette supersedes an outstanding preview from the old one.
        // Ordinary window focus changes alone need not erase a read-only snapshot.
        #[cfg(target_os = "linux")]
        { self.reviewing = None; }
        self.visible.clear();
        if let Some(Ok(records)) = &self.latest {
            self.visible.extend_from_slice(records);
        }
    }

    /// Begin only for the exact record still present in the most recent discovery.
    /// The frozen visible palette row alone is not proof of freshness.
    #[cfg(target_os = "linux")]
    fn begin_mixed_review(&mut self, record: &Record, source: (u64, u64)) -> Result<(), &'static str> {
        let Some(Ok(latest)) = &self.latest else { return Err(STORE_UNAVAILABLE); };
        if !latest.contains(record) { return Err(LAYOUT_CHANGED); }
        self.reviewing = Some((source, Ok(record.clone())));
        Ok(())
    }

    /// Suppress feedback after the foreground tab or pane moved, even if it later
    /// returns to the same IDs. OS activation alone does not change source identity.
    #[cfg(target_os = "linux")]
    fn observe_mixed_source(&mut self, current: Option<(u64, u64)>) {
        if self.reviewing.as_ref().is_some_and(|(source, _)| Some(*source) != current) {
            self.reviewing = None;
        }
    }

    /// A superseded palette or foreground source must not present its old result.
    #[cfg(target_os = "linux")]
    fn finish_mixed_review(&mut self) -> Option<Result<(), &'static str>> {
        self.reviewing.take().map(|(_, state)| state.map(drop))
    }

    /// Returns whether palette rows, or the availability notice, changed.
    fn apply(&mut self, read: Result<Vec<Record>, saved::Error>, palette_open: bool) -> bool {
        #[cfg(target_os = "linux")]
        if let Some((_, state)) = &mut self.reviewing && let Ok(selected) = state {
            // Latch the first observed drift, even if a later scan restores the
            // original bytes. Unrelated names and harmless reordering do not count.
            match &read {
                Err(_) => *state = Err(STORE_UNAVAILABLE),
                Ok(records) if !records.contains(selected) => *state = Err(LAYOUT_CHANGED),
                _ => {}
            }
        }
        let status_changed = self.unavailable() != read.is_err();
        let before = self.visible.len();
        match &read {
            Err(_) => {
                self.invalidations = self.invalidations.wrapping_add(1);
                self.visible.clear();
            }
            Ok(records) if palette_open => {
                for record in records {
                    if !self.visible.iter().any(|old| old.name == record.name) {
                        self.visible.push(record.clone());
                    }
                }
            }
            Ok(_) => {}
        }
        self.latest = Some(read);
        status_changed || self.visible.len() != before
    }
}

pub(super) struct LaunchTicket(Arc<AtomicBool>);

impl LaunchTicket {
    pub(super) fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
}

impl Drop for LaunchTicket {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn effective_options(profile: &Profile) -> Result<LocalOptions, &'static str> {
    let ProfileKind::Local(options) = &profile.kind else { return Err(PROFILE_CHANGED); };
    let mut options = options.clone();
    // The template uses the live CWD recorded on the leaf, not the profile's
    // initial CWD. Resolve the implicit shell before making the witness.
    options.cwd = None;
    if options.command.trim().is_empty() {
        options.command = crate::local_shell::default_shell();
    }
    if !Path::new(&options.command).is_absolute() || options.command.contains('\0')
        || options.args.iter().any(|arg| arg.contains('\0'))
        || options.env.iter().any(|(k, val)| k.is_empty() || k.contains(['=', '\0']) || val.contains('\0'))
    {
        return Err(EXECUTABLE);
    }
    Ok(options)
}

fn verified_profile(config: &Config, id: Option<&str>, witness: Option<&str>) -> Result<Profile, &'static str> {
    let profile = match id {
        Some(id) => config.profile(id).cloned().ok_or(PROFILE_CHANGED)?,
        None => config.builtin_local_profile(),
    };
    let options = effective_options(&profile).map_err(|_| PROFILE_CHANGED)?;
    if witness != Some(saved::fingerprint(&options).as_str()) {
        return Err(PROFILE_CHANGED);
    }
    Ok(profile)
}

fn local_leaves(node: &Node, mut visit: impl FnMut(Option<&str>, Option<&str>, &str) -> Result<(), &'static str>) -> Result<(), &'static str> {
    fn walk(node: &Node, visit: &mut impl FnMut(Option<&str>, Option<&str>, &str) -> Result<(), &'static str>) -> Result<(), &'static str> {
        match node {
            Node::Leaf { profile, fingerprint, cwd } => visit(profile.as_deref(), fingerprint.as_deref(), cwd),
            Node::SshRef { .. } => Ok(()),
            Node::Split { first, second, .. } => { walk(first, visit)?; walk(second, visit) }
        }
    }
    walk(node, &mut visit)
}

fn read_disk_config(path: &Path, check_declared: bool) -> Result<(Config, bool), &'static str> {
    use std::io::Read;
    const MAX_CONFIG_BYTES: u64 = 8 * 1024 * 1024;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let config = match options.open(path) {
        Ok(file) => {
            let meta = file.metadata().map_err(|_| STORE_UNAVAILABLE)?;
            if !meta.is_file() || meta.len() > MAX_CONFIG_BYTES { return Err(STORE_UNAVAILABLE); }
            let mut text = String::new();
            file.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut text).map_err(|_| STORE_UNAVAILABLE)?;
            if text.len() as u64 > MAX_CONFIG_BYTES { return Err(STORE_UNAVAILABLE); }
            // Only local-v1 needs to distinguish an implicit default from an
            // explicitly declared one. Mixed review requires an actual saved SSH
            // in the typed config; an implicit first-run config cannot satisfy it.
            let declared = !check_declared || text.parse::<toml::Table>()
                .map_err(|_| STORE_UNAVAILABLE)?.contains_key("profiles");
            (Config::from_toml_str(&text).map_err(|_| STORE_UNAVAILABLE)?, declared)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Config::default(), false),
        Err(_) => return Err(STORE_UNAVAILABLE),
    };
    Ok(config)
}

fn verify_disk(path: &Path, record: &Record) -> Result<(), &'static str> {
    let mixed = record.is_mixed_recipe();
    let (config, declared_profiles) = read_disk_config(path, !mixed)?;
    if mixed { return mixed::review(&config, declared_profiles, record); }
    local_leaves(&record.root, |id, witness, _| {
        if id.is_some() && !declared_profiles { return Err(PROFILE_CHANGED); }
        verified_profile(&config, id, witness).map(drop)
    })
}

/// First run synthesizes a normal default profile when no profiles are
/// declared. Capture it as a builtin, never let it satisfy a later deletion
/// of a literal configured ID while opening an existing template.
fn normalize_implicit_default(path: &Path, record: &mut Record) -> Result<(), &'static str> {
    fn visit(node: &mut Node, config: &Config) -> Result<(), &'static str> {
        match node {
            Node::Leaf { profile, fingerprint, .. } if profile.as_deref() == Some("local:default") => {
                verified_profile(config, None, fingerprint.as_deref())?;
                *profile = None;
                Ok(())
            }
            Node::Leaf { .. } | Node::SshRef { .. } => Ok(()),
            Node::Split { first, second, .. } => { visit(first, config)?; visit(second, config) }
        }
    }
    let (config, declared_profiles) = read_disk_config(path, true)?;
    if !declared_profiles {
        visit(&mut record.root, &config)?;
    }
    Ok(())
}

impl Workspace {
    fn named_layout_config_path(&self) -> Option<&Path> {
        if !cfg!(target_os = "linux") || self.flavor != Flavor::Normal {
            return None;
        }
        match &self.config_file {
            ConfigFile::Writable { path, .. } => Some(path.as_path()),
            _ => None,
        }
    }

    pub(super) fn named_layouts_available(&self) -> bool {
        self.named_layout_config_path().is_some()
    }

    pub(super) fn named_layout_catalog_unavailable(&self) -> bool {
        self.named_layout_catalog.unavailable()
    }

    // Observe synchronously: two focus changes can coalesce into a single redraw.
    pub(super) fn observe_named_review_source(&mut self) {
        #[cfg(target_os = "linux")]
        self.named_layout_catalog.observe_mixed_source(self.tabs.active().map(|t| (t.id, t.focused)));
    }

    pub(super) fn seed_named_layout_catalog(&mut self) {
        drop(self.named_layout_pending.take());
        self.named_layout_catalog.seed();
    }

    fn apply_named_layout_read(&mut self, read: Result<Vec<Record>, saved::Error>, cx: &mut Context<Self>) {
        if read.is_err() && let Some(ticket) = &self.named_layout_pending {
            // Keep the input fence parked until the launch callback drops its
            // staged sessions and restores focus. No partial tree is published.
            ticket.cancel();
        }
        if self.named_layout_catalog.apply(read, self.ix.palette_open()) {
            self.replace_named_palette_catalog(cx);
        }
    }

    /// One read at a time, off the UI thread. Existing rows in an already
    /// visible, healthy palette keep their original launch identity; failed
    /// reads revoke every row. Exact content is checked again at deliberate open.
    pub(super) fn refresh_named_layouts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.named_layout_config_path().map(Path::to_owned) else { return; };
        if self.named_layout_catalog_busy { return; }
        self.named_layout_catalog_busy = true;
        let before = self.named_layout_catalog.invalidations;
        let read = cx.background_executor().spawn(async move { saved::load(&path) });
        cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            let _ = this.update_in(cx, |ws, window, cx| {
                ws.named_layout_catalog_busy = false;
                if ws.named_layout_catalog.invalidations == before {
                    ws.apply_named_layout_read(result, cx);
                } else if ws.ix.palette_open() {
                    // This read started before another operation invalidated
                    // the store. Only a fresh discovery may re-enable it.
                    ws.refresh_named_layouts(window, cx);
                }
            });
        }).detach();
    }

    pub(super) fn named_layout_rows(&self) -> impl Iterator<Item = (String, bool)> + '_ {
        self.named_layout_catalog.visible.iter().map(|r| (r.name.clone(), r.is_mixed_recipe()))
    }

    pub(super) fn named_tab_contains_ssh(&self) -> bool {
        self.tabs.active().is_some_and(|tab| tab.panes.leaves().iter().any(|id|
            self.ix.pane_profiles.get(id).is_some_and(|p| matches!(p.kind, ProfileKind::Ssh(_)))))
    }

    pub(super) fn can_save_named_layout(&self) -> bool {
        self.named_layouts_available()
            && !self.named_layout_catalog_unavailable()
            && self.tabs.active().is_some_and(|tab| {
                let mixed_tab = self.named_tab_contains_ssh();
                let panes = tab.panes.leaves();
                tab.name.is_some() && matches!(tab.panes, PaneTree::Split { .. })
                    && panes.iter().any(|id| self.ix.pane_profiles.get(id)
                        .is_some_and(|p| matches!(p.kind, ProfileKind::Local(_))))
                    && panes.iter().all(|id| self.ix.pane_profiles.get(id).is_some_and(|p| match &p.kind {
                        ProfileKind::Local(o) => !mixed_tab || mixed::plain_local(o),
                        ProfileKind::Ssh(_) => mixed::capture_ssh(&self.config, p).is_ok(),
                        _ => false,
                    }))
            })
    }

    fn capture_named_node(&self, tree: &PaneTree, mixed_tab: bool, depth: usize, count: &mut usize, cx: &App) -> Result<Node, &'static str> {
        if depth > 8 || *count >= 16 {
            return Err(NEEDS_TAB);
        }
        match tree {
            PaneTree::Leaf(id) => {
                *count += 1;
                let profile = self.ix.pane_profiles.get(id).ok_or(NEEDS_TAB)?;
                if mixed_tab && matches!(profile.kind, ProfileKind::Ssh(_)) {
                    return mixed::capture_ssh(&self.config, profile);
                }
                let ProfileKind::Local(local) = &profile.kind else { return Err(NEEDS_TAB) };
                let profile_id = (!profile.is_builtin_local()).then_some(profile.id.as_str());
                let witness = if mixed_tab {
                    let fingerprint = mixed::local_witness(local).ok_or(mixed::UNSUPPORTED)?;
                    mixed::verified_local_program(&self.config, profile_id, Some(&fingerprint))?;
                    fingerprint
                } else {
                    let fingerprint = saved::fingerprint(&effective_options(profile)?);
                    verified_profile(&self.config, profile_id, Some(&fingerprint))?;
                    fingerprint
                };
                // Never substitute the profile's configured starting directory
                // or HOME for the current directory of a missing/exited pane.
                let view = self.terminals.get(id).ok_or(CWD_MISSING)?.read(cx);
                let cwd = view.named_cwd().ok_or(CWD_MISSING)?;
                if !Path::new(&cwd).is_absolute() {
                    return Err(CWD_MISSING);
                }
                Ok(Node::Leaf { profile: profile_id.map(str::to_owned), fingerprint: Some(witness), cwd })
            }
            PaneTree::Split { axis, ratio, first, second, .. } => Ok(Node::Split {
                vertical: *axis == Axis::Vertical,
                ratio: *ratio,
                first: Box::new(self.capture_named_node(first, mixed_tab, depth + 1, count, cx)?),
                second: Box::new(self.capture_named_node(second, mixed_tab, depth + 1, count, cx)?),
            }),
        }
    }

    fn named_warning(&mut self, key: &'static str, cx: &mut Context<Self>) {
        self.toast(self.tr(key).to_string(), None, ToastTone::Warning, cx);
    }

    pub(super) fn save_named_layout(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.named_layout_config_path().map(Path::to_owned) else { return; };
        if self.named_layout_catalog_unavailable() {
            self.named_warning(STORE_UNAVAILABLE, cx);
            return;
        }
        if self.named_layout_busy {
            self.named_warning(BUSY, cx);
            return;
        }
        let record = (|| {
            let tab = self.tabs.active().filter(|tab| {
                tab.name.as_deref() == Some(name) && matches!(tab.panes, PaneTree::Split { .. })
            }).ok_or(NEEDS_TAB)?;
            let root = self.capture_named_node(&tab.panes, self.named_tab_contains_ssh(), 0, &mut 0, cx)?;
            let focus = tab.panes.leaves().iter().position(|id| *id == tab.focused).ok_or(NEEDS_TAB)?;
            let record = Record { name: name.to_owned(), root, focus };
            record.validate().map_err(|_| "Give the split layout a valid name and keep it within 16 panes and 8 levels.")?;
            Ok(record)
        })();
        let mut record = match record {
            Ok(record) => record,
            Err(error) => { self.named_warning(error, cx); return; }
        };
        let mixed_recipe = record.is_mixed_recipe();
        let loaded_config_text = match &self.config_file {
            // A mixed recipe must have a declared, unique SSH profile. It
            // cannot need implicit-default normalization or a config copy.
            ConfigFile::Writable { .. } if mixed_recipe => None,
            ConfigFile::Writable { snapshot, .. } => snapshot.borrow().as_ref().map(|s| s.as_str().to_owned()),
            _ => return,
        };
        self.named_layout_busy = true;
        let save = cx.background_executor().spawn(async move {
            let loaded_implicit_default = loaded_config_text.as_deref().is_none_or(|text| {
                text.parse::<toml::Table>().is_ok_and(|table| !table.contains_key("profiles"))
            });
            if !mixed_recipe && loaded_implicit_default {
                normalize_implicit_default(&path, &mut record)?;
            }
            verify_disk(&path, &record)?;
            local_leaves(&record.root, |_, _, cwd| {
                Path::new(cwd).is_dir().then_some(()).ok_or(CWD_MISSING)
            })?;
            saved::save_new(&path, &record).map_err(saved::Error::save_message)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = save.await;
            let _ = this.update_in(cx, |ws, _window, cx| {
                ws.named_layout_busy = false;
                match result {
                    Ok(()) => ws.toast(ws.tr(if mixed_recipe { "Mixed split recipe saved for review only" } else { "Split layout saved" }).to_string(), None, ToastTone::Accent, cx),
                    Err(error) => ws.named_warning(error, cx),
                }
            });
        }).detach();
    }

    pub(super) fn open_named_layout(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(not(target_os = "linux"))]
        let _ = (name, window, cx);
        #[cfg(target_os = "linux")]
        {
            let Some(path) = self.named_layout_config_path().map(Path::to_owned) else { return; };
            if self.named_layout_catalog_unavailable() {
                self.named_warning(STORE_UNAVAILABLE, cx);
                return;
            }
            if self.named_layout_busy {
                self.named_warning(BUSY, cx);
                return;
            }
            let Some(record) = self.named_layout_catalog.visible.iter().find(|record| record.name == name).cloned() else {
                self.named_warning(LAYOUT_CHANGED, cx);
                return;
            };
            if record.is_mixed_recipe() {
                self.review_mixed_layout(path, record, window, cx);
                return;
            }
            let Some(tab) = self.tabs.active() else { return; };
            let source = (tab.id, tab.focused, self.config_generation);
            let config = self.config.clone();
            let cancelled = Arc::new(AtomicBool::new(false));
            self.named_layout_pending = Some(LaunchTicket(cancelled.clone()));
            self.named_layout_busy = true;
            // Stay out of the old terminal's focus / IME context while no
            // validated destination exists for this launch.
            window.focus(&self.workspace_focus);
            cx.notify();
            let stage = cx.background_executor().spawn(async move {
                stage_local(path, record, &config, &cancelled)
            });
            cx.spawn_in(window, async move |this, cx| {
                let outcome = stage.await;
                let _ = this.update_in(cx, |ws, window, cx| {
                    ws.named_layout_busy = false;
                    if let Err(StageError::Catalog(error)) = &outcome {
                        // Cancelling the user's launch suppresses its toast
                        // and focus change, not a real catalog read failure.
                        ws.apply_named_layout_read(Err(*error), cx);
                    }
                    let Some(pending) = ws.named_layout_pending.take() else { return; };
                    let parked = ws.workspace_focus.is_focused(window);
                    let current = !pending.0.load(Ordering::Acquire)
                        && ws.named_launch_still_current(source, window);
                    drop(pending);
                    match outcome {
                        Ok((record, staged)) if current => {
                            ws.publish_named_layout(record, staged, window, cx);
                        }
                        other => {
                            let reason = match other {
                                Err(StageError::Catalog(_)) => STORE_UNAVAILABLE,
                                _ if ws.named_layout_catalog_unavailable() => STORE_UNAVAILABLE,
                                Err(StageError::Other(reason)) => reason,
                                Ok(_) => WORKSPACE_CHANGED,
                            };
                            if parked { ws.focus_active(window, cx); }
                            ws.named_warning(reason, cx);
                        }
                    }
                });
            }).detach();
        }
    }

    #[cfg(target_os = "linux")]
    fn review_mixed_layout(&mut self, path: PathBuf, record: Record, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = mixed::review(&self.config, true, &record) { self.named_warning(e, cx); return; }
        let Some(source) = self.tabs.active().map(|t| (t.id, t.focused)) else { return; };
        let generation = self.config_generation;
        if let Err(reason) = self.named_layout_catalog.begin_mixed_review(&record, source) {
            self.named_warning(reason, cx);
            return;
        }
        let revision = (source.0, source.1, generation);
        self.named_layout_busy = true;
        let check = cx.background_executor().spawn(async move {
            verify_record(&path, &record)?;
            let prepared = mixed::prepare_disk(&path, &record, revision)?;
            Ok::<_, StageError>((record, prepared))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = check.await;
            let _ = this.update_in(cx, |ws, window, cx| {
                ws.named_layout_busy = false;
                if let Err(StageError::Catalog(e)) = &result { ws.apply_named_layout_read(Err(*e), cx); }
                let Some(catalog_status) = ws.named_layout_catalog.finish_mixed_review() else { return; };
                let Some(current) = ws.tabs.active().map(|t| (t.id, t.focused)) else { return; };
                if !window.is_window_active() || ws.config_generation != generation || current != source { return; }
                if let Err(reason) = catalog_status { ws.named_warning(reason, cx); return; }
                match result {
                    Ok((r, prepared)) => {
                        let observed = (current.0, current.1, ws.config_generation);
                        match prepared.notice(&observed, ws.config.ssh.verify_host_keys, &r, ws.locale()) {
                            Ok(notice) => {
                                let tone = if notice.warning { ToastTone::Warning } else { ToastTone::Accent };
                                ws.toast_for(notice.title, Some(notice.detail), tone, 10_000, cx);
                            }
                            Err(reason) => ws.named_warning(reason, cx),
                        }
                    }
                    Err(StageError::Other(reason)) => ws.named_warning(reason, cx),
                    _ => ws.named_warning(STORE_UNAVAILABLE, cx),
                }
            });
        }).detach();
    }

    #[cfg(target_os = "linux")]
    fn named_launch_still_current(&self, (tab, pane, generation): (u64, u64, u64), window: &Window) -> bool {
        window.is_window_active()
            && self.config_generation == generation
            && self.tabs.active().is_some_and(|current| current.id == tab && current.focused == pane)
            && self.terminals.contains_key(&pane)
            && self.workspace_focus.is_focused(window)
            && !self.ix.palette_open()
            && !self.ix.menu_open()
            && self.ix.rename.is_none()
            && self.profile_picker.is_none()
    }

    #[cfg(target_os = "linux")]
    fn publish_named_layout(&mut self, record: Record, staged: Vec<(Profile, crate::session::Session)>,
        window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<_> = (0..staged.len()).map(|_| workspace_windows::alloc_id()).collect();
        let Some(&focused) = ids.get(record.focus) else { return };
        let mut leaf_ids = ids.iter().copied();
        let Some((panes, id)) = materialize(&record.root, &mut leaf_ids) else { return };
        if leaf_ids.next().is_some() {
            return;
        }

        // No GPUI pane or recent entry is published while staging. In this
        // single foreground update, remember the pristine profiles without
        // writing per-pane recents or checkpointing a half-installed tree.
        let old_restoring = std::mem::replace(&mut self.ix.restoring, true);
        for (id, (profile, session)) in ids.into_iter().zip(staged) {
            self.install_session(id, session, &profile, None, window, cx);
        }
        self.tabs.open(Tab { id, panes, focused, maximized: false, name: Some(record.name), named_template: true });
        self.ix.restoring = old_restoring;
        self.workspace_launch_failed = false;
        self.schedule_session_save(cx);
        self.focus_active(window, cx);
    }
}

#[cfg(target_os = "linux")]
fn materialize(node: &Node, ids: &mut impl Iterator<Item = u64>) -> Option<(PaneTree, u64)> {
    match node {
        Node::SshRef { .. } => None,
        Node::Leaf { .. } => ids.next().map(|id| (PaneTree::Leaf(id), id)),
        Node::Split { vertical, ratio, first, second } => {
            let (first, left) = materialize(first, ids)?;
            let (second, right) = materialize(second, ids)?;
            let axis = if *vertical { Axis::Vertical } else { Axis::Horizontal };
            Some((PaneTree::Split { id: right, axis, ratio: *ratio, first: Box::new(first), second: Box::new(second) }, left))
        }
    }
}

#[cfg(target_os = "linux")]
enum StageError {
    Catalog(saved::Error),
    Other(&'static str),
}

#[cfg(target_os = "linux")]
impl From<&'static str> for StageError {
    fn from(reason: &'static str) -> Self { Self::Other(reason) }
}

#[cfg(target_os = "linux")]
fn verify_record(path: &Path, record: &Record) -> Result<(), StageError> {
    let stored = saved::load(path).map_err(StageError::Catalog)?;
    if stored.iter().any(|candidate| candidate == record) { Ok(()) } else { Err(LAYOUT_CHANGED.into()) }
}

#[cfg(target_os = "linux")]
fn stage_local(path: PathBuf, record: Record, config: &Config, cancelled: &AtomicBool)
    -> Result<(Record, Vec<(Profile, crate::session::Session)>), StageError>
{
    use crate::session::{GridSize, LaunchSpec, Session, StrictCwd};
    if record.is_mixed_recipe() { return Err(mixed::REVIEW.into()); }
    record.validate().map_err(|_| LAYOUT_CHANGED)?;
    if cancelled.load(Ordering::Acquire) { return Err(WORKSPACE_CHANGED.into()); }
    verify_record(&path, &record)?;
    verify_disk(&path, &record)?;
    let mut planned = Vec::new();
    // Validate every option and acquire every CWD descriptor before any
    // launch. Neither a missing profile nor an invalid CWD can open a pane.
    local_leaves(&record.root, |id, witness, cwd| {
        let profile = verified_profile(config, id, witness)?;
        let options = effective_options(&profile)?;
        if !Path::new(&options.command).is_file() {
            return Err(EXECUTABLE);
        }
        let dir = StrictCwd::open(Path::new(cwd)).map_err(|_| CWD_MISSING)?;
        let spec = LaunchSpec { program: options.command, args: options.args, cwd: Some(cwd.into()), env: options.env };
        dir.check_command(&spec).map_err(|_| EXECUTABLE)?;
        planned.push((profile, spec, dir));
        Ok(())
    })?;
    let mut options = alacritty_terminal::term::Config {
        scrolling_history: config.terminal.effective_scrollback_lines() as usize,
        ..Default::default()
    };
    options.default_cursor_style.shape = crate::terminal_view::preferred_cursor_shape(config);
    let mut staged = Vec::with_capacity(planned.len());
    for (profile, spec, dir) in planned {
        if cancelled.load(Ordering::Acquire) { return Err(WORKSPACE_CHANGED.into()); }
        let session = Session::spawn_strict(&spec, &dir, GridSize { cols: 80, rows: 24 }, options.clone())
            .map_err(|_| OPEN_FAILED)?;
        staged.push((profile, session));
    }
    // No new profile or record is adopted if disk state changed while
    // staging. Dropping uncommitted Linux Sessions cancels and reaps them.
    verify_record(&path, &record)?;
    verify_disk(&path, &record)?;
    Ok((record, staged))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout_record(name: &str, focus: usize) -> Record {
        let pane = Node::Leaf {
            profile: None, fingerprint: Some(saved::fingerprint(&LocalOptions::default())),
            cwd: std::env::temp_dir().to_str().unwrap().to_owned(),
        };
        Record {
            name: name.to_string(), focus,
            root: Node::Split { vertical: false, ratio: 0.6, first: Box::new(pane.clone()), second: Box::new(pane) },
        }
    }

    #[::core::prelude::v1::test]
    fn an_unavailable_catalog_is_not_an_empty_catalog() {
        let mut state = Catalog::default();
        assert!(!state.unavailable());
        assert!(!state.apply(Ok(vec![]), true));
        assert!(state.apply(Err(saved::Error::Invalid), true));
        assert!(state.unavailable());
        // The notice remains the same, and only a post-failure scan can repair it.
        let prior = state.invalidations;
        assert!(!state.apply(Err(saved::Error::Io), true));
        assert_ne!(state.invalidations, prior);
        assert!(state.apply(Ok(vec![]), true));
        assert!(!state.unavailable());
        assert!(state.visible.is_empty());
    }

    #[::core::prelude::v1::test]
    fn failed_discovery_revokes_exact_visible_and_cached_records_even_with_a_closed_palette() {
        let mut state = Catalog::default();
        let old = layout_record("Shell", 0);
        let changed = layout_record("Shell", 1);
        let other = layout_record("Build", 0);
        assert!(!state.apply(Ok(vec![old.clone()]), false));
        state.seed();
        assert!(state.apply(Ok(vec![other.clone(), changed.clone()]), true));
        // Refresh without failure never silently retargets the selected "Shell".
        assert_eq!(state.visible, [old, other]);
        assert!(state.apply(Err(saved::Error::UnsupportedVersion), false));
        assert!(state.visible.is_empty());
        state.seed();
        assert!(state.visible.is_empty());
        assert!(state.apply(Ok(vec![changed.clone()]), true));
        assert_eq!(state.visible, [changed.clone()]);
        state.seed();
        assert_eq!(state.visible, [changed]);
    }

    #[cfg(target_os = "linux")]
    mod catalog_review {
        use super::*;

        const SOURCE: (u64, u64) = (3, 5);

        fn recipe(name: &str, focus: usize) -> Record {
            Record { name: name.into(), focus, root: Node::Split {
                vertical: false, ratio: 0.5,
                first: Box::new(Node::Leaf { profile: None, fingerprint: Some("a".repeat(64)), cwd: "/".into() }),
                second: Box::new(Node::SshRef { profile_ref: "b".repeat(64), fingerprint: "c".repeat(64) }),
            } }
        }

        #[::core::prelude::v1::test]
        fn changing_the_foreground_source_and_returning_never_revives_an_old_review() {
            let r = recipe("Mixed", 1);
            let mut state = Catalog::default();
            state.apply(Ok(vec![r.clone()]), true);
            for changed in [None, Some((8, 5)), Some((3, 9))] {
                state.begin_mixed_review(&r, SOURCE).unwrap();
                state.observe_mixed_source(changed);
                state.observe_mixed_source(Some(SOURCE));
                assert_eq!(state.finish_mixed_review(), None);
            }
            // A fresh selection, a same-source focus call, and unrelated catalog
            // updates retain the read-only review exactly once.
            state.begin_mixed_review(&r, SOURCE).unwrap();
            state.observe_mixed_source(Some(SOURCE));
            state.apply(Ok(vec![recipe("Other", 0), r]), false);
            assert_eq!(state.finish_mixed_review(), Some(Ok(())));
            assert_eq!(state.finish_mixed_review(), None);
        }

        #[::core::prelude::v1::test]
        fn an_old_visible_row_cannot_start_a_review_after_a_healthy_replacement_or_deletion() {
            let original = recipe("Mix", 0);
            for new_catalog in [vec![recipe("Mix", 1)], vec![]] {
                let mut state = Catalog::default();
                state.apply(Ok(vec![original.clone()]), false);
                state.seed();
                state.apply(Ok(new_catalog), true);
                assert_eq!(state.visible, [original.clone()]);
                assert_eq!(state.begin_mixed_review(&original, SOURCE), Err(LAYOUT_CHANGED));
                assert_eq!(state.finish_mixed_review(), None);
            }
        }

        #[::core::prelude::v1::test]
        fn observed_same_name_drift_or_removal_stays_revoked_after_restoration() {
            let original = recipe("Mix", 0);
            let mut changed = original.clone();
            let Node::Split { second, .. } = &mut changed.root else { unreachable!() };
            let Node::SshRef { fingerprint, .. } = second.as_mut() else { unreachable!() };
            *fingerprint = "d".repeat(64);
            for new_catalog in [vec![changed], vec![]] {
                let mut state = Catalog::default();
                state.apply(Ok(vec![original.clone()]), true);
                state.begin_mixed_review(&original, SOURCE).unwrap();
                state.apply(Ok(new_catalog), false);
                state.apply(Ok(vec![original.clone()]), false);
                assert_eq!(state.finish_mixed_review(), Some(Err(LAYOUT_CHANGED)));
                // A fresh deliberate selection may inspect the restored record.
                state.begin_mixed_review(&original, SOURCE).unwrap();
                assert_eq!(state.finish_mixed_review(), Some(Ok(())));
            }
        }

        #[::core::prelude::v1::test]
        fn unrelated_catalog_changes_do_not_revoke_the_selected_preview() {
            let selected = recipe("Mix", 0);
            let other = recipe("Other", 0);
            let mut state = Catalog::default();
            state.apply(Ok(vec![selected.clone(), other.clone()]), true);
            state.begin_mixed_review(&selected, SOURCE).unwrap();
            state.apply(Ok(vec![other, selected.clone(), recipe("New", 1)]), false);
            state.apply(Ok(vec![recipe("Other", 1), selected]), false);
            assert_eq!(state.finish_mixed_review(), Some(Ok(())));
            assert_eq!(state.finish_mixed_review(), None);
        }

        #[::core::prelude::v1::test]
        fn failed_reads_stay_unavailable_but_a_new_palette_silently_supersedes_its_old_review() {
            let selected = recipe("Mix", 0);
            let mut state = Catalog::default();
            assert_eq!(state.begin_mixed_review(&selected, SOURCE), Err(STORE_UNAVAILABLE));
            state.apply(Ok(vec![selected.clone()]), true);
            state.begin_mixed_review(&selected, SOURCE).unwrap();
            state.apply(Err(saved::Error::Io), false);
            state.apply(Ok(vec![selected.clone()]), true);
            assert_eq!(state.finish_mixed_review(), Some(Err(STORE_UNAVAILABLE)));

            state.begin_mixed_review(&selected, SOURCE).unwrap();
            state.seed(); // toggle_palette opened a new interaction, not an ordinary read
            assert_eq!(state.finish_mixed_review(), None);
            state.begin_mixed_review(&selected, SOURCE).unwrap();
            assert_eq!(state.finish_mixed_review(), Some(Ok(())));
        }
    }

    #[::core::prelude::v1::test]
    fn plan_refuses_same_id_command_change_or_deletion_without_substitution() {
        // Use a real host-native absolute command on every OS; nothing is launched here.
        let program = std::env::current_exe().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let start = scratch.path().join("profile start");
        std::fs::create_dir(&start).unwrap();
        let mut cfg = Config::default();
        let actual = |marker: &str, cwd: &Path| {
            Profile::new("saved", "Same name", ProfileKind::Local(LocalOptions {
                command: program.to_str().unwrap().into(),
                args: vec![marker.into()],
                cwd: Some(cwd.to_str().unwrap().into()),
                ..Default::default()
            }))
        };
        let original = actual("A", &start);
        let witness = saved::fingerprint(&effective_options(&original).unwrap());
        cfg.profiles.push(original.clone());
        assert_eq!(verified_profile(&cfg, Some("saved"), Some(&witness)), Ok(original.clone()));
        cfg.profiles.pop();
        assert_eq!(verified_profile(&cfg, Some("saved"), Some(&witness)), Err(PROFILE_CHANGED));
        cfg.profiles.push(actual("B", &start));
        assert_eq!(verified_profile(&cfg, Some("saved"), Some(&witness)), Err(PROFILE_CHANGED));
        cfg.profiles.pop();
        // A leaf's saved live CWD, not the profile's starting directory, will be restored.
        let moved = actual("A", scratch.path());
        cfg.profiles.push(moved.clone());
        assert_eq!(verified_profile(&cfg, Some("saved"), Some(&witness)), Ok(moved));
        cfg.profiles.push(original);
        assert_eq!(verified_profile(&cfg, Some("saved"), Some(&witness)), Err(PROFILE_CHANGED));
        assert_eq!(verified_profile(&cfg, None, Some(&witness)), Err(PROFILE_CHANGED));
    }

    #[::core::prelude::v1::test]
    fn a_synthesized_default_cannot_satisfy_a_deleted_literal_reference() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("config.toml");
        let config = Config::default();
        let options = effective_options(config.profile("local:default").unwrap()).unwrap();
        let leaf = Node::Leaf {
            profile: Some("local:default".into()), fingerprint: Some(saved::fingerprint(&options)),
            cwd: scratch.path().to_str().unwrap().to_owned(),
        };
        let mut record = Record { name: "Layout".into(), focus: 0, root: Node::Split {
            vertical: false, ratio: 0.5, first: Box::new(leaf.clone()), second: Box::new(leaf),
        } };
        config.save(&path).unwrap();
        assert_eq!(verify_disk(&path, &record), Ok(()));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(verify_disk(&path, &record), Err(PROFILE_CHANGED));
        normalize_implicit_default(&path, &mut record).unwrap();
        local_leaves(&record.root, |id, _, _| { assert!(id.is_none()); Ok(()) }).unwrap();
        assert_eq!(verify_disk(&path, &record), Ok(()));
        assert!(!path.exists());
    }
}
