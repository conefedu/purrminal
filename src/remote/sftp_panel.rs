//! SFTP side panel: browse the remote filesystem of an SSH pane, upload by
//! dropping files from the desktop, download with progress rows, and
//! optionally follow the terminal's working directory.

mod listing;
mod upload_selection;
#[cfg(test)]
mod submit_tests;
use listing::{Listing, Row};

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use purrminal_remote::fileops::{self, ModeBits, Preview};
use purrminal_remote::humanize;
use purrminal_remote::paths::{breadcrumbs, cwd_from_title};
use purrminal_remote::transfers::{Direction, TransferId, TransferQueue, TransferState};
use purrminal_sftp::{Entry, EntryKind, Sftp};
use purrminal_ssh::SshControl;

use crate::i18n::Locale;
use super::i18n::Translator;
use super::style::*;
use super::text_field::TextField;

enum Msg {
    Opened(Result<(Sftp, String), String>),
    Listed(u64, Result<Vec<Entry>, String>),
    Progress(TransferId, String, u64, u64, usize),
    Finished(TransferId, Result<u64, String>),
    /// A file operation finished: notice text (or error).
    OpDone(Result<String, String>),
    PreviewLoaded(String, Result<Vec<u8>, String>),
}

/// A modal drawer at the bottom of the panel.
pub enum Sheet {
    Rename { path: String, name: String, field: TextField, error: Option<&'static str> },
    Mkdir { field: TextField, error: Option<&'static str> },
    Delete { path: String, name: String, is_dir: bool },
    Chmod { path: String, name: String, bits: ModeBits, original: ModeBits, cursor: (usize, usize) },
    Preview { path: String, name: String, size: u64, content: Option<Result<Preview, String>> },
    /// Typed local path, when no system file dialog is available.
    UploadPath { field: TextField, error: Option<String> },
}

impl Sheet {
    /// Only rename and mkdir consult sibling names, including hidden entries.
    /// Keep an invalid edit intact so the user can correct and resubmit it.
    fn prepare_name<'a>(&mut self, siblings: impl Iterator<Item = &'a str>) -> bool {
        let (field, current, error) = match self {
            Self::Rename { field, name, error, .. } => (field, Some(name.as_str()), error),
            Self::Mkdir { field, error } => (field, None, error),
            _ => return true,
        };
        match fileops::validate_name_in(&field.text, siblings, current) {
            Ok(trimmed) => {
                if trimmed.len() != field.text.len() {
                    field.text = trimmed.to_owned();
                }
                *error = None;
                true
            }
            Err(e) => {
                *error = Some(e.message());
                false
            }
        }
    }
}

pub enum SftpEvent {
    Close,
}

impl EventEmitter<SftpEvent> for SftpPanel {}

pub struct SftpPanel {
    pub pane: u64,
    pub title: String,
    translator: Translator,
    motion: crate::motion::Motion,
    sftp: Option<Sftp>,
    pub home: Option<String>,
    pub cwd: String,
    listing: Listing,
    list_request: u64,
    /// Name to select when the next listing of this directory arrives.
    reselect: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub queue: TransferQueue,
    cancels: Vec<(TransferId, Arc<AtomicBool>)>,
    pub follow: bool,
    pub drag_over: bool,
    tx: flume::Sender<Msg>,
    epoch: Instant,
    pub focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _pump: Task<()>,
    pub sheet: Option<Sheet>,
    /// Last operation result, `(text, is_error, when)`.
    pub notice: Option<(String, bool, Instant)>,
    preview_scroll: ScrollHandle,
}

impl SftpPanel {
    pub fn new(pane: u64, title: String, control: SshControl, locale: Locale, motion: crate::motion::Motion, cx: &mut Context<Self>) -> Self {
        let (tx, rx) = flume::unbounded::<Msg>();
        let pump = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            while let Ok(first) = rx.recv_async().await {
                let mut batch = vec![first];
                batch.extend(rx.try_iter());
                if this.update(cx, |p, cx| p.apply(batch, cx)).is_err() {
                    break;
                }
            }
        });
        let ctl = control.clone();
        let t2 = tx.clone();
        std::thread::spawn(move || {
            let r = purrminal_ssh::block_on(async move {
                let s = Sftp::open(&ctl).await?;
                let home = s.home().await?;
                Ok::<_, purrminal_sftp::SftpError>((s, home))
            });
            let _ = t2.send(Msg::Opened(r.map_err(|e| e.to_string())));
        });
        Self {
            pane,
            title,
            translator: Translator(locale),
            motion,
            sftp: None,
            home: None,
            cwd: String::new(),
            listing: Listing::default(),
            list_request: 0,
            reselect: None,
            loading: true,
            error: None,
            queue: TransferQueue::default(),
            cancels: vec![],
            follow: true,
            drag_over: false,
            tx,
            epoch: Instant::now(),
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            _pump: pump,
            sheet: None,
            notice: None,
            preview_scroll: ScrollHandle::new(),
        }
    }

    pub fn set_appearance(&mut self, locale: Locale, motion: crate::motion::Motion, cx: &mut Context<Self>) {
        if self.translator.0 != locale || self.motion != motion {
            self.motion = motion;
            self.translator = Translator(locale);
            cx.notify();
        }
    }

    fn now(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    fn apply(&mut self, batch: Vec<Msg>, cx: &mut Context<Self>) {
        for m in batch {
            match m {
                Msg::Opened(Ok((s, home))) => {
                    self.sftp = Some(s);
                    self.home = Some(home.clone());
                    // Start where the shell already is, when the title says.
                    let start = if self.follow { cwd_from_title(&self.title, Some(home.as_str())) } else { None };
                    self.navigate(&start.unwrap_or(home), cx);
                }
                Msg::Opened(Err(e)) => {
                    self.loading = false;
                    self.error = Some(format!("SFTP unavailable: {e}"));
                }
                Msg::Listed(request, r) => {
                    if request != self.list_request {
                        continue;
                    }
                    self.loading = false;
                    match r {
                        Ok(v) => {
                            self.error = None;
                            self.listing.replace(v, self.reselect.take().as_deref());
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
                Msg::Progress(id, file, done, total, files) => {
                    let now = self.now();
                    self.queue.progress(id, now, &file, done, total, files);
                }
                Msg::OpDone(r) => {
                    self.notice = Some(match r {
                        Ok(m) => (m, false, Instant::now()),
                        Err(e) => (e, true, Instant::now()),
                    });
                    self.refresh(cx);
                }
                Msg::PreviewLoaded(path, r) => {
                    if let Some(Sheet::Preview { path: p, size, content, .. }) = &mut self.sheet {
                        if *p == path {
                            *content = Some(r.map(|b| fileops::classify(&b, *size)));
                        }
                    }
                }
                Msg::Finished(id, r) => {
                    let now = self.now();
                    let upload = self.queue.get(id).map(|t| t.direction == Direction::Upload).unwrap_or(false);
                    self.queue.finish(id, now, r);
                    self.cancels.retain(|(c, _)| *c != id);
                    if upload {
                        self.refresh(cx);
                    }
                }
            }
        }
        cx.notify();
    }

    pub fn navigate(&mut self, dir: &str, cx: &mut Context<Self>) {
        let Some(s) = self.sftp.clone() else { return };
        if self.cwd != dir {
            // A delayed click must not operate on rows from the old directory.
            self.listing.replace(Vec::new(), None);
            self.reselect = None;
            self.scroll = UniformListScrollHandle::new();
            self.error = None;
        }
        self.list_request = self.list_request.wrapping_add(1);
        let request = self.list_request;
        self.cwd = dir.to_string();
        self.loading = true;
        let tx = self.tx.clone();
        let d = dir.to_string();
        std::thread::spawn(move || {
            let r = purrminal_ssh::block_on(async move { s.list(&d).await });
            let _ = tx.send(Msg::Listed(request, r.map_err(|e| e.to_string())));
        });
        cx.notify();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let d = self.cwd.clone();
        if !d.is_empty() {
            self.navigate(&d, cx);
        }
    }

    pub fn up(&mut self, cx: &mut Context<Self>) {
        let p = purrminal_sftp::parent(&self.cwd);
        self.navigate(&p, cx);
    }

    /// Terminal title changed; follow the shell's cwd when enabled.
    pub fn on_title(&mut self, title: &str, cx: &mut Context<Self>) {
        self.title = title.to_string();
        if !self.follow || self.sftp.is_none() {
            return;
        }
        if let Some(dir) = cwd_from_title(title, self.home.as_deref()) {
            if dir != self.cwd {
                self.navigate(&dir, cx);
            }
        }
    }

    fn has_parent_row(&self) -> bool { self.cwd != "/" && !self.cwd.is_empty() }

    pub fn open_entry(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(e) = self.listing.get(i).cloned() else { return };
        if e.is_dir() || e.kind == EntryKind::Symlink {
            self.follow = false;
            self.navigate(&e.path, cx);
        } else {
            self.download(i, cx);
        }
    }

    pub fn download(&mut self, i: usize, cx: &mut Context<Self>) {
        let (Some(s), Some(e)) = (self.sftp.clone(), self.listing.get(i).cloned()) else { return };
        let dest = super::connect::download_dir().join(&e.name);
        let id = self.queue.push(Direction::Download, dest.clone(), e.path.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancels.push((id, cancel.clone()));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let ptx = tx.clone();
            let r = purrminal_ssh::block_on(async move {
                s.download(&e.path, &dest, move |p| {
                    let _ = ptx.send(Msg::Progress(id, p.path.clone(), p.transferred, p.total, p.files_done));
                    !cancel.load(Ordering::Relaxed)
                })
                .await
            });
            let _ = tx.send(Msg::Finished(id, r.map_err(|e| e.to_string())));
        });
        cx.notify();
    }

    pub fn upload(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let Some(s) = self.sftp.clone() else { return };
        let uploads = match upload_selection::plan(&self.cwd, paths) {
            Ok(uploads) => uploads,
            Err(err) => {
                self.notice = Some((err.message(self.translator), true, Instant::now()));
                cx.notify();
                return;
            }
        };
        for (local, remote) in uploads {
            let id = self.queue.push(Direction::Upload, local.clone(), remote.clone());
            let cancel = Arc::new(AtomicBool::new(false));
            self.cancels.push((id, cancel.clone()));
            let (tx, s, local) = (self.tx.clone(), s.clone(), local.clone());
            std::thread::spawn(move || {
                let ptx = tx.clone();
                let r = purrminal_ssh::block_on(async move {
                    s.upload(&local, &remote, move |p| {
                        let _ = ptx.send(Msg::Progress(id, p.path.clone(), p.transferred, p.total, p.files_done));
                        !cancel.load(Ordering::Relaxed)
                    })
                    .await
                });
                let _ = tx.send(Msg::Finished(id, r.map_err(|e| e.to_string())));
            });
        }
        cx.notify();
    }

    pub fn cancel(&mut self, id: TransferId, cx: &mut Context<Self>) {
        if let Some((_, c)) = self.cancels.iter().find(|(c, _)| *c == id) {
            c.store(true, Ordering::Relaxed);
        }
        cx.notify();
    }

    pub fn has_sheet(&self) -> bool {
        self.sheet.is_some()
    }

    fn selected_entry(&self) -> Option<Entry> {
        self.listing.get(self.listing.selected()?).cloned()
    }

    /// Runs `op` on a worker thread; its message lands in the notice line.
    fn run_op<F, Fut>(&mut self, op: F)
    where
        F: FnOnce(Sftp) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<String, String>> + Send + 'static,
    {
        let Some(s) = self.sftp.clone() else { return };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = purrminal_ssh::block_on(op(s));
            let _ = tx.send(Msg::OpDone(r));
        });
    }

    pub fn begin_rename(&mut self, cx: &mut Context<Self>) {
        if let Some(e) = self.selected_entry() {
            self.sheet = Some(Sheet::Rename { path: e.path.clone(), field: TextField::new(&e.name), name: e.name, error: None });
            cx.notify();
        }
    }

    pub fn begin_mkdir(&mut self, cx: &mut Context<Self>) {
        if self.sftp.is_some() {
            self.sheet = Some(Sheet::Mkdir { field: TextField::default(), error: None });
            cx.notify();
        }
    }

    pub fn begin_delete(&mut self, cx: &mut Context<Self>) {
        if let Some(e) = self.selected_entry() {
            self.sheet = Some(Sheet::Delete { path: e.path.clone(), is_dir: e.is_dir(), name: e.name });
            cx.notify();
        }
    }

    pub fn begin_chmod(&mut self, cx: &mut Context<Self>) {
        if let Some(e) = self.selected_entry() {
            let bits = ModeBits(e.mode & 0o7777);
            self.sheet = Some(Sheet::Chmod { path: e.path.clone(), name: e.name, bits, original: bits, cursor: (0, 0) });
            cx.notify();
        }
    }

    pub fn begin_preview(&mut self, cx: &mut Context<Self>) {
        let Some(e) = self.selected_entry() else { return };
        if e.is_dir() {
            return;
        }
        let Some(s) = self.sftp.clone() else { return };
        self.sheet = Some(Sheet::Preview { path: e.path.clone(), name: e.name.clone(), size: e.size, content: None });
        self.preview_scroll = ScrollHandle::new();
        let tx = self.tx.clone();
        let path = e.path.clone();
        std::thread::spawn(move || {
            let p2 = path.clone();
            let r = purrminal_ssh::block_on(async move { s.read_head(&p2, fileops::PREVIEW_BYTES).await });
            let _ = tx.send(Msg::PreviewLoaded(path, r.map_err(|e| e.to_string())));
        });
        cx.notify();
    }

    /// System file dialog; falls back to a typed path where none exists.
    pub fn begin_upload(&mut self, cx: &mut Context<Self>) {
        let l10n = self.translator;
        if self.sftp.is_none() {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: true, multiple: true, prompt: Some(l10n.t("Upload").to_string().into()) });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let r = rx.await;
            let _ = this.update(cx, |p, cx| {
                match r {
                    Ok(Ok(Some(paths))) => p.upload(&paths, cx),
                    Ok(Ok(None)) => {}
                    _ => {
                        p.sheet = Some(Sheet::UploadPath { field: TextField::new(&dirs::home_dir().map(|h| format!("{}/", h.display())).unwrap_or_default()), error: None });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn submit_sheet(&mut self, cx: &mut Context<Self>) {
        let l10n = self.translator;
        let Some(mut sheet) = self.sheet.take() else { return };
        if !sheet.prepare_name(self.listing.names()) {
            self.sheet = Some(sheet);
            cx.notify();
            return;
        }
        match sheet {
            Sheet::Rename { path, field, .. } => {
                let to = purrminal_sftp::join(&purrminal_sftp::parent(&path), &field.text);
                let msg = l10n.tf("Renamed to {}", &[&field.text]);
                self.reselect = Some(field.text);
                self.run_op(move |s| async move { s.rename(&path, &to).await.map(|_| msg).map_err(|e| e.to_string()) });
            }
            Sheet::Mkdir { field, .. } => {
                let path = purrminal_sftp::join(&self.cwd, &field.text);
                let msg = l10n.tf("Created folder {}", &[&field.text]);
                self.reselect = Some(field.text);
                self.run_op(move |s| async move { s.mkdir(&path).await.map(|_| msg).map_err(|e| e.to_string()) });
            }
            Sheet::Delete { path, name, .. } => {
                let msg = l10n.tf("Deleted {}", &[&name]);
                self.run_op(move |s| async move { s.delete(&path).await.map(|_| msg).map_err(|e| e.to_string()) });
            }
            Sheet::Chmod { path, name, bits, original, .. } => {
                if bits == original {
                    return;
                }
                let msg = l10n.tf("{} is now {}", &[&name, &bits.octal()]);
                self.reselect = Some(name.clone());
                self.run_op(move |s| async move { s.chmod(&path, bits.0).await.map(|_| msg).map_err(|e| e.to_string()) });
            }
            Sheet::Preview { .. } => {}
            Sheet::UploadPath { field, .. } => {
                let p = PathBuf::from(field.text.trim());
                if p.exists() {
                    self.upload(&[p], cx);
                } else {
                    self.sheet = Some(Sheet::UploadPath { error: Some(l10n.t("No such local file or folder").to_string()), field });
                }
            }
        }
        cx.notify();
    }

    fn sheet_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = ev.keystroke.key.as_str();
        let ctrl = ev.keystroke.modifiers.control;
        let typed = ev.keystroke.key_char.clone().filter(|_| !ctrl);
        let clip = if ctrl && k == "v" { cx.read_from_clipboard().and_then(|c| c.text()) } else { None };
        if k == "escape" {
            self.sheet = None;
            cx.notify();
            return;
        }
        if k == "enter" && !matches!(self.sheet, Some(Sheet::Preview { .. })) {
            return self.submit_sheet(cx);
        }
        match self.sheet.as_mut() {
            Some(Sheet::Rename { field, error, .. }) | Some(Sheet::Mkdir { field, error }) => {
                match k {
                    "backspace" => {
                        field.backspace(ctrl);
                    }
                    "u" if ctrl => {
                        field.clear();
                    }
                    _ => {
                        if let Some(s) = clip.or(typed) {
                            field.insert(&s, false);
                        }
                    }
                }
                *error = None;
            }
            Some(Sheet::UploadPath { field, error }) => {
                match k {
                    "backspace" => {
                        field.backspace(ctrl);
                    }
                    _ => {
                        if let Some(s) = clip.or(typed) {
                            field.insert(&s, false);
                        }
                    }
                }
                *error = None;
            }
            Some(Sheet::Delete { .. }) => {
                if k == "y" {
                    return self.submit_sheet(cx);
                }
                if k == "n" {
                    self.sheet = None;
                }
            }
            Some(Sheet::Chmod { bits, cursor, .. }) => match k {
                "up" => cursor.0 = (cursor.0 + 2) % 3,
                "down" => cursor.0 = (cursor.0 + 1) % 3,
                "left" => cursor.1 = (cursor.1 + 2) % 3,
                "right" => cursor.1 = (cursor.1 + 1) % 3,
                "space" => bits.toggle(cursor.0, cursor.1),
                d if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() && d.as_bytes()[0] < b'8' => {
                    // Typing digits enters an octal mode, newest digit last.
                    let cur = bits.octal();
                    let next = format!("{}{d}", &cur[cur.len() - 2..]);
                    if let Some(m) = ModeBits::parse_octal(&next) {
                        *bits = ModeBits((bits.0 & 0o7000) | m.0);
                    }
                }
                _ => {}
            },
            Some(Sheet::Preview { .. }) => match k {
                "space" => self.sheet = None,
                "down" | "up" | "pagedown" | "pageup" => {
                    let step = if k.starts_with("page") { 300. } else { 40. };
                    let off = self.preview_scroll.offset();
                    let dy = if k == "down" || k == "pagedown" { -step } else { step };
                    self.preview_scroll.set_offset(point(off.x, (off.y + px(dy)).min(px(0.))));
                }
                _ => {}
            },
            None => {}
        }
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        if self.sheet.is_some() {
            self.sheet_key(ev, cx);
            cx.stop_propagation();
            return;
        }
        let ctrl = ev.keystroke.modifiers.control;
        match ev.keystroke.key.as_str() {
            "f2" => self.begin_rename(cx),
            "f7" => self.begin_mkdir(cx),
            "n" if ctrl && ev.keystroke.modifiers.shift => self.begin_mkdir(cx),
            "delete" => self.begin_delete(cx),
            "i" if ctrl => self.begin_chmod(cx),
            "space" => self.begin_preview(cx),
            "u" if ctrl => self.begin_upload(cx),
            _ => return self.nav_key(ev, cx),
        }
        cx.stop_propagation();
    }

    fn nav_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = ev.keystroke.key.as_str();
        match k {
            "up" | "down" => {
                let Some(row) = self.listing.step(k == "down", self.has_parent_row()) else { return };
                self.scroll.scroll_to_item(row, ScrollStrategy::Top);
            }
            "enter" => {
                if let Some(s) = self.listing.selected() {
                    self.open_entry(s, cx);
                }
            }
            "backspace" => self.up(cx),
            "escape" => cx.emit(SftpEvent::Close),
            "h" if ev.keystroke.modifiers.control => self.listing.toggle_hidden(),
            "r" if ev.keystroke.modifiers.control => self.refresh(cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Focusable for SftpPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SftpPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let l10n = self.translator;
        let tc = tk();
        let crumbs = breadcrumbs(&self.cwd, 4, self.home.as_deref());
        let visible = self.listing.visible_len();
        let hidden = self.listing.hidden_len();
        let parent = self.has_parent_row();
        let generation = self.listing.generation();
        let (active, overall) = self.queue.summary();
        let toolbar = self.render_toolbar(cx).into_any_element();
        let rows = uniform_list(ElementId::NamedInteger("sftp-list".into(), generation), visible + usize::from(parent),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                if this.listing.generation() != generation { return Vec::new(); }
                this.listing.rows(range, parent).map(|row| this.render_directory_row(row, generation, cx)).collect()
            })).track_scroll(self.scroll.clone()).flex_1().min_h_0().w_full();
        let transfers = self.queue.items.iter().rev().take(6).map(|tr| {
            let id = tr.id;
            let (tone, status) = match &tr.state {
                TransferState::Queued => (tc.text_faint, l10n.t("queued").to_string()),
                TransferState::Running => (tc.signal, format!("{} · {}", humanize::rate(tr.rate), tr.eta_secs().map(humanize::eta).unwrap_or_else(|| "…".into()))),
                TransferState::Done { elapsed_ms } => (tc.success, l10n.tf("done · {}s", &[&format!("{:.1}", *elapsed_ms as f32 / 1000.)])),
                TransferState::Failed(e) => (tc.danger, e.clone()),
                TransferState::Cancelled => (tc.text_faint, l10n.t("cancelled").into()),
            };
            let running = !tr.state.finished();
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .px(px(10.))
                .py(px(6.))
                .border_t_1()
                .border_color(hx(tc.line))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(div().font_family(MONO).text_color(hx(tone)).child(if tr.direction == Direction::Upload { "↑" } else { "↓" }))
                        .child(div().flex_1().min_w_0().overflow_hidden().text_size(px(12.)).child(tr.name()))
                        .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(tc.text_muted)).child(format!("{}/{}", humanize::bytes(tr.transferred), humanize::bytes(tr.total))))
                        .when(running, |d| {
                            d.child(div().id(("tx-cancel", id as usize)).px(px(4.)).text_color(hx(tc.text_faint)).cursor_pointer().hover(|d| d.text_color(hx(tc.danger))).child("✕").on_click(cx.listener(move |this, _, _, cx| this.cancel(id, cx))))
                        }),
                )
                .child(meter(tr.fraction(), 30, tone, 296.))
                .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(tone)).overflow_hidden().child(status))
        });
        div()
            .id("sftp-panel")
            .track_focus(&self.focus)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, _| window.focus(&this.focus)))
            .on_key_down(cx.listener(Self::on_key))
            .relative()
            .flex()
            .flex_col()
            .w(px(320.))
            .h_full()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(hx(tc.surface))
            .border_l_1()
            .border_color(hx(tc.line_strong))
            .font_family(UI)
            .text_color(hx(tc.text))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.drag_over = false;
                this.upload(paths.paths(), cx);
            }))
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(hx(0x10221f)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .h(px(36.))
                    .border_b_1()
                    .border_color(hx(tc.line))
                    .child(div().w(px(6.)).h(px(6.)).bg(hx(if self.sftp.is_some() { tc.accent } else { tc.signal })))
                    .child(div().font_family(MONO).text_size(px(11.)).child(l10n.caps("SFTP")))
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().font_family(MONO).text_size(px(10.)).text_color(hx(tc.text_faint)).child(self.title.split(':').next().unwrap_or_default().trim().to_string()))
                    .child(
                        div()
                            .id("sftp-follow")
                            .px(px(6.))
                            .border_1()
                            .border_color(hx(if self.follow { tc.accent } else { tc.line }))
                            .text_color(hx(if self.follow { tc.accent } else { tc.text_faint }))
                            .font_family(MONO)
                            .text_size(px(9.5))
                            .cursor_pointer()
                            .child(l10n.caps("follow"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.follow = !this.follow;
                                let title = this.title.clone();
                                this.on_title(&title, cx);
                                cx.notify();
                            })),
                    )
                    .child(div().id("sftp-close").px(px(4.)).text_color(hx(tc.text_faint)).cursor_pointer().hover(|d| d.text_color(hx(tc.text))).child("✕").on_click(cx.listener(|_, _, _, cx| cx.emit(SftpEvent::Close)))),
            )
            .child(
                div()
                    .flex()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .items_center()
                    .gap(px(2.))
                    .px(px(10.))
                    .py(px(6.))
                    .font_family(MONO)
                    .text_size(px(11.))
                    .border_b_1()
                    .border_color(hx(tc.line))
                    .children(crumbs.into_iter().enumerate().map(|(i, c)| {
                        let path = c.path.clone();
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .when(i > 0, |d| d.child(div().text_color(hx(tc.text_faint)).child("/")))
                            .child(
                                div()
                                    .id(("crumb", i))
                                    .px(px(3.))
                                    .text_color(hx(if path.as_deref() == Some(self.cwd.as_str()) { tc.text } else { tc.accent }))
                                    .when(path.is_some(), |d| d.cursor_pointer().hover(|d| d.bg(hx(tc.hover))))
                                    .child(c.label.clone())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(p) = &path {
                                            this.follow = false;
                                            this.navigate(p, cx);
                                        }
                                    })),
                            )
                    })),
            )
            .child(toolbar)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(rows)
                    .when(self.loading, |d| d.child(div().p(px(10.)).font_family(MONO).text_size(px(11.)).text_color(hx(tc.text_faint)).child(l10n.t("reading…"))))
                    .when_some(self.error.clone(), |d, e| d.child(div().m(px(10.)).p(px(8.)).border_l_2().border_color(hx(tc.danger)).bg(hxa(tc.danger, 0.08)).text_size(px(12.)).text_color(hx(tc.danger)).child(e))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .h(px(26.))
                    .border_t_1()
                    .border_color(hx(tc.line))
                    .font_family(MONO)
                    .text_size(px(10.))
                    .text_color(hx(tc.text_faint))
                    .child(dc::status_segment(l10n.t("Items"), format!("{visible:02}"), None))
                    .when(hidden > 0, |d| d.child(dc::status_segment(l10n.t("Hidden"), format!("{hidden:02}"), None)))
                    .when(self.follow, |d| d.child(dc::status_segment(l10n.t("Follow"), "cwd", Some(Tone::Accent))))
                    .child(div().flex_1())
                    .child(l10n.caps("drop files to upload")),
            )
            .when(!self.queue.items.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .bg(hx(tc.raised))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .px(px(10.))
                                .h(px(26.))
                                .child(l10n.label("Transfers"))
                                .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(tc.signal)).child(if active > 0 { l10n.tf("{} active", &[&active]) } else { l10n.t("idle").into() }))
                                .child(div().flex_1())
                                .when_some(overall, |d, f| d.child(div().font_family(MONO).text_size(px(10.)).text_color(hx(tc.text_muted)).child(format!("{:.0}%", f * 100.))))
                                .child(div().id("tx-clear").font_family(MONO).text_size(px(10.)).text_color(hx(tc.text_faint)).cursor_pointer().hover(|d| d.text_color(hx(tc.text))).child(l10n.caps("clear")).on_click(cx.listener(|this, _, _, cx| {
                                    this.queue.clear_finished();
                                    cx.notify();
                                }))),
                        )
                        .children(transfers),
                )
            })
            .when_some(self.notice.clone().filter(|(_, _, at)| at.elapsed().as_secs() < 6), |d, (m, err, _)| {
                d.child(div().px(px(10.)).py(px(5.)).border_t_1().border_color(hx(tc.line)).bg(hx(if err { mix(tc.surface, tc.danger, 0.12) } else { mix(tc.surface, tc.success, 0.10) })).font_family(MONO).text_size(px(10.5)).text_color(hx(if err { tc.danger } else { tc.success })).child(m))
            })
            .when(self.sheet.is_some(), |d| d.child(self.render_sheet(cx)))
            .child(brackets(tc.line_strong, 6.))
    }
}

impl SftpPanel {
    fn render_directory_row(&self, row: Row, generation: u64, cx: &Context<Self>) -> AnyElement {
        let tc = tk();
        let Row::File(i) = row else {
            return div().id("sftp-up").w_full().flex().items_center().gap(px(8.)).h(px(26.)).px(px(10.))
                .cursor_pointer().hover(|d| d.bg(hx(tc.hover)))
                .child(div().w(px(10.)).font_family(MONO).text_color(hx(tc.text_faint)).child("‹"))
                .child(div().text_size(px(12.)).text_color(hx(tc.text_muted)).child(".."))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.listing.generation() != generation { return; }
                    this.follow = false;
                    this.up(cx);
                })).into_any_element();
        };
        let e = self.listing.get(i).expect("file index from current listing");
        let selected = self.listing.selected() == Some(i);
        let (glyph, color) = match e.kind {
            EntryKind::Directory => ("▸", tc.accent),
            EntryKind::Symlink => ("↗", 0x9fa8ff),
            EntryKind::File => ("·", tc.text_muted),
            EntryKind::Other => ("◦", tc.text_faint),
        };
        let is_dir = e.is_dir();
        let (mode, size) = listing::labels(e);
        div()
            .id(("sftp-row", i))
            .w_full().min_w_0()
            .relative()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(26.))
            .px(px(10.))
            .when(selected, |d| d.bg(hx(tc.accent_wash)))
            .when(!selected, |d| d.hover(|d| d.bg(hx(tc.hover))))
            .when(selected, |d| d.child(div().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(hx(tc.accent))))
            .child(div().w(px(10.)).font_family(MONO).text_color(hx(color)).child(glyph))
            .child(div().flex_1().min_w_0().overflow_hidden().text_size(px(12.5)).text_color(hx(if is_dir { tc.text } else { 0xc4cdd5 })).child(e.name.clone()))
            .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(tc.text_faint)).child(mode))
            .child(div().w(px(58.)).flex().justify_end().font_family(MONO).text_size(px(10.5)).text_color(hx(tc.text_muted)).child(size))
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                if !this.listing.select(generation, i) { return; }
                window.focus(&this.focus);
                if ev.click_count() >= 2 {
                    this.open_entry(i, cx);
                }
                cx.notify();
            })).into_any_element()
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let l10n = self.translator;
        let tc = tk();
        let selected = self.listing.selected().and_then(|i| self.listing.get(i));
        let has_sel = selected.is_some();
        let is_file = selected.is_some_and(|e| !e.is_dir());
        let tool = |id: &'static str, glyph: &'static str, label: &str, enabled: bool| {
            dc::button(id, label.to_string(), ButtonKind::Ghost).size(dc::ButtonSize::Small).leading(glyph).disabled(!enabled).on(tc.surface).build()
        };
        div()
            .flex()
            .flex_wrap()
            .gap(px(2.))
            .px(px(6.))
            .py(px(4.))
            .border_b_1()
            .border_color(hx(tc.line))
            .child(tool("sftp-up-btn", "↑", l10n.t("Upload"), self.sftp.is_some()).tooltip(dc::tooltip(l10n.t("Upload files (or drop them here)"), Some("Ctrl+U"))).on_click(cx.listener(|this, _, _, cx| this.begin_upload(cx))))
            .child(tool("sftp-mkdir-btn", "+", l10n.t("Folder"), self.sftp.is_some()).tooltip(dc::tooltip(l10n.t("New folder"), Some("F7"))).on_click(cx.listener(|this, _, _, cx| this.begin_mkdir(cx))))
            .child(tool("sftp-ren-btn", "✎", l10n.t("Rename"), has_sel).tooltip(dc::tooltip(l10n.t("Rename"), Some("F2"))).on_click(cx.listener(|this, _, _, cx| this.begin_rename(cx))))
            .child(tool("sftp-chmod-btn", "⚙", l10n.t("Mode"), has_sel).tooltip(dc::tooltip(l10n.t("Permissions"), Some("Ctrl+I"))).on_click(cx.listener(|this, _, _, cx| this.begin_chmod(cx))))
            .child(tool("sftp-view-btn", "◉", l10n.t("View"), is_file).tooltip(dc::tooltip(l10n.t("Preview"), Some("Space"))).on_click(cx.listener(|this, _, _, cx| this.begin_preview(cx))))
            .child(tool("sftp-del-btn", "✕", l10n.t("Delete"), has_sel).tooltip(dc::tooltip(l10n.t("Delete"), Some("Del"))).on_click(cx.listener(|this, _, _, cx| this.begin_delete(cx))))
    }

    fn render_sheet(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let l10n = self.translator;
        let tc = tk();
        let Some(sheet) = &self.sheet else { return div().into_any_element() };
        let field_row = |id: &'static str, label: &str, text: &str, error: Option<&str>| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(dc::input_frame(id, label, div().flex().items_center().font_family(MONO).text_size(px(12.5)).overflow_hidden().whitespace_nowrap().child(text.to_string()).child(dc::caret(ElementId::Name(format!("{id}-caret").into()), self.motion)), true, error.is_some(), self.motion))
                .when_some(error, |d, e| d.child(div().text_size(px(11.)).text_color(hx(tc.danger)).child(l10n.t(e).to_string())))
        };
        let ok_l = cx.listener(|this, _: &ClickEvent, _, cx| this.submit_sheet(cx));
        let cancel_l = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.sheet = None;
            cx.notify();
        });
        let mut cell_l: Vec<Option<Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>>> = (0..9)
            .map(|n| {
                let (who, what) = (n / 3, n % 3);
                Some(Box::new(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(Sheet::Chmod { bits, cursor, .. }) = &mut this.sheet {
                        bits.toggle(who, what);
                        *cursor = (who, what);
                    }
                    cx.notify();
                })) as Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>)
            })
            .collect();
        let mut ok_l = Some(ok_l);
        let mut cancel_l = Some(cancel_l);
        let mut actions = |primary: &str, kind: ButtonKind| {
            let ok = ok_l.take().unwrap();
            let cancel = cancel_l.take().unwrap();
            div()
                .flex()
                .gap(px(6.))
                .child(dc::button("sheet-ok", primary.to_string(), kind).size(dc::ButtonSize::Small).shortcut("↵").on(tc.raised).build().on_click(ok))
                .child(dc::button("sheet-cancel", l10n.t("Cancel").to_string(), ButtonKind::Ghost).size(dc::ButtonSize::Small).shortcut("Esc").on(tc.raised).build().on_click(cancel))
        };
        let (title, tone, body): (String, u32, AnyElement) = match sheet {
            Sheet::Rename { name, field, error, .. } => (l10n.tf("Rename {}", &[name]), tc.accent, div().flex().flex_col().gap(px(8.)).child(field_row("ren-field", l10n.t("New name"), &field.text, *error)).child(actions(l10n.t("Rename"), ButtonKind::Primary)).into_any_element()),
            Sheet::Mkdir { field, error } => (l10n.t("New folder").to_string(), tc.accent, div().flex().flex_col().gap(px(8.)).child(field_row("mkdir-field", l10n.t("Name"), &field.text, *error)).child(div().font_family(MONO).text_size(px(10.)).text_color(hx(tc.text_faint)).child(l10n.tf("in {}", &[&self.cwd]))).child(actions(l10n.t("Create"), ButtonKind::Primary)).into_any_element()),
            Sheet::UploadPath { field, error } => (l10n.t("Upload from path").to_string(), tc.accent, div().flex().flex_col().gap(px(8.)).child(div().text_size(px(11.)).text_color(hx(tc.text_muted)).child(l10n.t("No system file dialog here; type a local file or folder path."))).child(field_row("up-field", l10n.t("Local"), &field.text, error.as_deref())).child(actions(l10n.t("Upload"), ButtonKind::Primary)).into_any_element()),
            Sheet::Delete { name, is_dir, path } => (
                l10n.t("Delete permanently?").to_string(),
                tc.danger,
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().flex().items_center().gap(px(8.)).child(div().font_family(MONO).text_color(hx(tc.danger)).child(if *is_dir { "▸" } else { "·" })).child(div().text_size(px(13.)).child(name.clone())))
                    .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(tc.text_faint)).overflow_hidden().child(path.clone()))
                    .child(div().text_size(px(11.5)).text_color(hx(tc.text_muted)).child(if *is_dir { l10n.t("The folder and everything inside it will be removed from the server. This can't be undone.") } else { l10n.t("The file will be removed from the server. This can't be undone.") }))
                    .child(actions(l10n.t("Delete"), ButtonKind::Danger))
                    .into_any_element(),
            ),
            Sheet::Chmod { name, bits, original, cursor, .. } => {
                let mut cells: Vec<Vec<_>> = vec![Vec::new(), Vec::new(), Vec::new()];
                for (n, l) in std::mem::take(&mut cell_l).into_iter().enumerate() {
                    cells[n / 3].push(l);
                }
                let grid = div().flex().flex_col().gap(px(3.)).child(
                    div().flex().gap(px(3.)).child(div().w(px(64.))).children(fileops::WHAT.iter().map(|w| div().w(px(54.)).flex().justify_center().font_family(MONO).text_size(px(9.5)).text_color(hx(tc.text_faint)).child(l10n.caps(w)))),
                ).children((0..3).map(|who| {
                    div().flex().gap(px(3.)).items_center().child(div().w(px(64.)).text_size(px(11.5)).text_color(hx(tc.text_muted)).child(l10n.t(fileops::WHO[who]).to_string())).children(std::mem::take(&mut cells[who]).into_iter().enumerate().map(move |(what, l)| {
                        let on = bits.get(who, what);
                        let focused = *cursor == (who, what);
                        div()
                            .id(("perm", who * 3 + what))
                            .w(px(54.))
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family(MONO)
                            .text_size(px(12.))
                            .cursor_pointer()
                            .bg(hx(if on { mix(tc.raised, tc.accent, 0.22) } else { tc.sunken }))
                            .border_1()
                            .border_color(hx(if focused { tc.accent } else if on { mix(tc.raised, tc.accent, 0.5) } else { tc.line }))
                            .text_color(hx(if on { tc.accent } else { tc.text_faint }))
                            .child(if on { ["r", "w", "x"][what] } else { "–" })
                            .when_some(l, |d, l| d.on_click(l))
                    }))
                }));
                let changed = bits != original;
                (
                    l10n.tf("Permissions · {}", &[name]),
                    tc.signal,
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(grid)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(div().font_family(MONO).text_size(px(20.)).text_color(hx(if changed { tc.signal } else { tc.text })).child(bits.octal()))
                                .child(div().font_family(MONO).text_size(px(12.)).text_color(hx(tc.text_muted)).child(bits.symbolic()))
                                .when(changed, |d| d.child(div().font_family(MONO).text_size(px(10.)).text_color(hx(tc.text_faint)).child(l10n.tf("was {}", &[&original.octal()])))),
                        )
                        .child(div().text_size(px(10.5)).text_color(hx(tc.text_faint)).child(l10n.t("Arrows move · Space toggles · digits type octal")))
                        .child(actions(l10n.t("Apply"), ButtonKind::Primary))
                        .into_any_element(),
                )
            }
            Sheet::Preview { name, size, content, .. } => {
                let body: AnyElement = match content {
                    None => div().font_family(MONO).text_size(px(11.)).text_color(hx(tc.text_faint)).child(l10n.t("reading…")).into_any_element(),
                    Some(Err(e)) => div().text_size(px(12.)).text_color(hx(tc.danger)).child(e.clone()).into_any_element(),
                    Some(Ok(Preview::Empty)) => div().text_size(px(12.)).text_color(hx(tc.text_faint)).child(l10n.t("Empty file")).into_any_element(),
                    Some(Ok(Preview::Text { lines, truncated })) => div()
                        .flex()
                        .flex_col()
                        .children(lines.iter().enumerate().map(|(i, l)| {
                            div().flex().gap(px(8.)).font_family(MONO).text_size(px(11.)).line_height(px(15.)).child(div().w(px(28.)).flex_shrink_0().flex().justify_end().text_color(hx(tc.text_faint)).child(format!("{}", i + 1))).child(div().whitespace_nowrap().text_color(hx(tc.text)).child(if l.is_empty() { " ".to_string() } else { l.clone() }))
                        }))
                        .when(*truncated, |d| d.child(div().pt(px(6.)).font_family(MONO).text_size(px(10.)).text_color(hx(tc.signal)).child(l10n.t("… preview truncated"))))
                        .into_any_element(),
                    Some(Ok(Preview::Binary { rows, size_read })) => div()
                        .flex()
                        .flex_col()
                        .child(div().pb(px(4.)).font_family(MONO).text_size(px(10.)).text_color(hx(tc.signal)).child(l10n.tf("binary · first {} bytes", &[size_read])))
                        .children(rows.iter().map(|r| div().font_family(MONO).text_size(px(10.5)).line_height(px(14.)).whitespace_nowrap().text_color(hx(tc.text_muted)).child(r.clone())))
                        .into_any_element(),
                };
                (
                    name.clone(),
                    tc.info,
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(tc.text_faint)).child(l10n.tf("{} · Space or Esc closes · ↑↓ scroll", &[&humanize::bytes(*size)])))
                        .child(div().id("preview-body").h(px(300.)).overflow_scroll().track_scroll(&self.preview_scroll).p(px(8.)).bg(hx(tc.sunken)).border_1().border_color(hx(tc.line)).child(body))
                        .into_any_element(),
                )
            }
        };
        div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .justify_end()
            .bg(hxa(tc.scrim, 0.55))
            .child(
                plate(cut::MD, tc.raised, mix(tc.surface, tc.scrim, 0.55), elevation::OVERLAY)
                    .m(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(12.))
                    .child(div().absolute().left_0().top_0().bottom_0().w(px(3.)).bg(hx(tone)))
                    .child(div().flex().items_center().gap(px(8.)).child(div().w(px(6.)).h(px(6.)).bg(hx(tone))).child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_size(px(13.)).text_color(hx(tc.text)).child(title)))
                    .child(body),
            )
            .into_any_element()
    }
}
