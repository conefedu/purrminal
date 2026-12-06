//! SFTP side panel: browse the remote filesystem of an SSH pane, upload by
//! dropping files from the desktop, download with progress rows, and
//! optionally follow the terminal's working directory.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use purrminal_remote::humanize;
use purrminal_remote::paths::{breadcrumbs, cwd_from_title};
use purrminal_remote::transfers::{Direction, TransferId, TransferQueue, TransferState};
use purrminal_sftp::{Entry, EntryKind, Sftp};
use purrminal_ssh::SshControl;

use super::style::*;

enum Msg {
    Opened(Result<(Sftp, String), String>),
    Listed(String, Result<Vec<Entry>, String>),
    Progress(TransferId, String, u64, u64, usize),
    Finished(TransferId, Result<u64, String>),
}

pub enum SftpEvent {
    Close,
}

impl EventEmitter<SftpEvent> for SftpPanel {}

pub struct SftpPanel {
    pub pane: u64,
    pub title: String,
    sftp: Option<Sftp>,
    pub home: Option<String>,
    pub cwd: String,
    pub entries: Vec<Entry>,
    pub selected: Option<usize>,
    pub loading: bool,
    pub error: Option<String>,
    pub queue: TransferQueue,
    cancels: Vec<(TransferId, Arc<AtomicBool>)>,
    pub follow: bool,
    pub drag_over: bool,
    tx: flume::Sender<Msg>,
    epoch: Instant,
    pub focus: FocusHandle,
    scroll: ScrollHandle,
    _pump: Task<()>,
    pub show_hidden: bool,
}

impl SftpPanel {
    pub fn new(pane: u64, title: String, control: SshControl, cx: &mut Context<Self>) -> Self {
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
            sftp: None,
            home: None,
            cwd: String::new(),
            entries: vec![],
            selected: None,
            loading: true,
            error: None,
            queue: TransferQueue::default(),
            cancels: vec![],
            follow: true,
            drag_over: false,
            tx,
            epoch: Instant::now(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            _pump: pump,
            show_hidden: false,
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
                Msg::Listed(dir, r) => {
                    if dir != self.cwd {
                        continue;
                    }
                    self.loading = false;
                    match r {
                        Ok(v) => {
                            self.entries = v;
                            self.error = None;
                            self.selected = if self.entries.is_empty() { None } else { Some(0) };
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
                Msg::Progress(id, file, done, total, files) => {
                    let now = self.now();
                    self.queue.progress(id, now, &file, done, total, files);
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
        self.cwd = dir.to_string();
        self.loading = true;
        let tx = self.tx.clone();
        let d = dir.to_string();
        std::thread::spawn(move || {
            let d2 = d.clone();
            let r = purrminal_ssh::block_on(async move { s.list(&d2).await });
            let _ = tx.send(Msg::Listed(d, r.map_err(|e| e.to_string())));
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

    fn visible(&self) -> Vec<(usize, &Entry)> {
        self.entries.iter().enumerate().filter(|(_, e)| self.show_hidden || !e.name.starts_with('.')).collect()
    }

    pub fn open_entry(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(e) = self.entries.get(i).cloned() else { return };
        if e.is_dir() || e.kind == EntryKind::Symlink {
            self.follow = false;
            self.navigate(&e.path, cx);
        } else {
            self.download(i, cx);
        }
    }

    pub fn download(&mut self, i: usize, cx: &mut Context<Self>) {
        let (Some(s), Some(e)) = (self.sftp.clone(), self.entries.get(i).cloned()) else { return };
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
        for local in paths {
            let Some(name) = local.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
            let remote = purrminal_sftp::join(&self.cwd, &name);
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

    fn on_key(&mut self, ev: &KeyDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let vis: Vec<usize> = self.visible().iter().map(|(i, _)| *i).collect();
        let pos = self.selected.and_then(|s| vis.iter().position(|v| *v == s));
        let k = ev.keystroke.key.as_str();
        match k {
            "up" | "down" if !vis.is_empty() => {
                let n = vis.len() as i32;
                let p = pos.map(|p| p as i32).unwrap_or(-1);
                let next = if k == "up" { (p - 1).rem_euclid(n) } else { (p + 1).rem_euclid(n) };
                self.selected = Some(vis[next as usize]);
                self.scroll.scroll_to_item(next as usize);
            }
            "enter" => {
                if let Some(s) = self.selected {
                    self.open_entry(s, cx);
                }
            }
            "backspace" => self.up(cx),
            "escape" => cx.emit(SftpEvent::Close),
            "h" if ev.keystroke.modifiers.control => self.show_hidden = !self.show_hidden,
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
        let t = tk();
        let crumbs = breadcrumbs(&self.cwd, 4, self.home.as_deref());
        let vis: Vec<(usize, Entry)> = self.visible().into_iter().map(|(i, e)| (i, e.clone())).collect();
        let hidden = self.entries.len() - vis.len();
        let active = self.queue.active();
        let overall = self.queue.overall();
        let rows = vis.iter().map(|(i, e)| {
            let i = *i;
            let selected = self.selected == Some(i);
            let (glyph, color) = match e.kind {
                EntryKind::Directory => ("▸", t.accent),
                EntryKind::Symlink => ("↗", 0x9fa8ff),
                EntryKind::File => ("·", t.text_muted),
                EntryKind::Other => ("◦", t.text_faint),
            };
            let is_dir = e.is_dir();
            div()
                .id(("sftp-row", i))
                .relative()
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(26.))
                .px(px(10.))
                .when(selected, |d| d.bg(hx(t.accent_wash)))
                .when(!selected, |d| d.hover(|d| d.bg(hx(t.hover))))
                .when(selected, |d| d.child(div().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(hx(t.accent))))
                .child(div().w(px(10.)).font_family(MONO).text_color(hx(color)).child(glyph))
                .child(div().flex_1().min_w_0().overflow_hidden().text_size(px(12.5)).text_color(hx(if is_dir { t.text } else { 0xc4cdd5 })).child(e.name.clone()))
                .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(t.text_faint)).child(humanize::mode(e.mode, is_dir, e.kind == EntryKind::Symlink)))
                .child(div().w(px(58.)).flex().justify_end().font_family(MONO).text_size(px(10.5)).text_color(hx(t.text_muted)).child(if is_dir { "—".into() } else { humanize::bytes(e.size) }))
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    this.selected = Some(i);
                    window.focus(&this.focus);
                    if ev.click_count() >= 2 {
                        this.open_entry(i, cx);
                    }
                    cx.notify();
                }))
        });
        let transfers = self.queue.items.iter().rev().take(6).map(|tr| {
            let id = tr.id;
            let (tone, status) = match &tr.state {
                TransferState::Queued => (t.text_faint, "queued".to_string()),
                TransferState::Running => (t.signal, format!("{} · {}", humanize::rate(tr.rate), tr.eta_secs().map(humanize::eta).unwrap_or_else(|| "…".into()))),
                TransferState::Done { elapsed_ms } => (t.success, format!("done · {:.1}s", *elapsed_ms as f32 / 1000.)),
                TransferState::Failed(e) => (t.danger, e.clone()),
                TransferState::Cancelled => (t.text_faint, "cancelled".into()),
            };
            let running = !tr.state.finished();
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .px(px(10.))
                .py(px(6.))
                .border_t_1()
                .border_color(hx(t.line))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(div().font_family(MONO).text_color(hx(tone)).child(if tr.direction == Direction::Upload { "↑" } else { "↓" }))
                        .child(div().flex_1().min_w_0().overflow_hidden().text_size(px(12.)).child(tr.name()))
                        .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(t.text_muted)).child(format!("{}/{}", humanize::bytes(tr.transferred), humanize::bytes(tr.total))))
                        .when(running, |d| {
                            d.child(div().id(("tx-cancel", id as usize)).px(px(4.)).text_color(hx(t.text_faint)).cursor_pointer().hover(|d| d.text_color(hx(t.danger))).child("✕").on_click(cx.listener(move |this, _, _, cx| this.cancel(id, cx))))
                        }),
                )
                .child(meter(tr.fraction(), 30, tone, 296.))
                .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(tone)).overflow_hidden().child(status))
        });
        div()
            .id("sftp-panel")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .relative()
            .flex()
            .flex_col()
            .w(px(320.))
            .h_full()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(hx(t.surface))
            .border_l_1()
            .border_color(hx(t.line_strong))
            .font_family(UI)
            .text_color(hx(t.text))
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
                    .border_color(hx(t.line))
                    .child(div().w(px(6.)).h(px(6.)).bg(hx(if self.sftp.is_some() { t.accent } else { t.signal })))
                    .child(div().font_family(MONO).text_size(px(11.)).child(caps("SFTP")))
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().font_family(MONO).text_size(px(10.)).text_color(hx(t.text_faint)).child(self.title.split(':').next().unwrap_or_default().trim().to_string()))
                    .child(
                        div()
                            .id("sftp-follow")
                            .px(px(6.))
                            .border_1()
                            .border_color(hx(if self.follow { t.accent } else { t.line }))
                            .text_color(hx(if self.follow { t.accent } else { t.text_faint }))
                            .font_family(MONO)
                            .text_size(px(9.5))
                            .cursor_pointer()
                            .child(caps("follow"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.follow = !this.follow;
                                let title = this.title.clone();
                                this.on_title(&title, cx);
                                cx.notify();
                            })),
                    )
                    .child(div().id("sftp-close").px(px(4.)).text_color(hx(t.text_faint)).cursor_pointer().hover(|d| d.text_color(hx(t.text))).child("✕").on_click(cx.listener(|_, _, _, cx| cx.emit(SftpEvent::Close)))),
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
                    .border_color(hx(t.line))
                    .children(crumbs.into_iter().enumerate().map(|(i, c)| {
                        let path = c.path.clone();
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .when(i > 0, |d| d.child(div().text_color(hx(t.text_faint)).child("/")))
                            .child(
                                div()
                                    .id(("crumb", i))
                                    .px(px(3.))
                                    .text_color(hx(if path.as_deref() == Some(self.cwd.as_str()) { t.text } else { t.accent }))
                                    .when(path.is_some(), |d| d.cursor_pointer().hover(|d| d.bg(hx(t.hover))))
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
            .child(
                div()
                    .id("sftp-list")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .when(self.cwd != "/" && !self.cwd.is_empty(), |d| {
                        d.child(div().id("sftp-up").flex().items_center().gap(px(8.)).h(px(26.)).px(px(10.)).cursor_pointer().hover(|d| d.bg(hx(t.hover))).child(div().w(px(10.)).font_family(MONO).text_color(hx(t.text_faint)).child("‹")).child(div().text_size(px(12.)).text_color(hx(t.text_muted)).child("..")).on_click(cx.listener(|this, _, _, cx| {
                            this.follow = false;
                            this.up(cx);
                        })))
                    })
                    .children(rows)
                    .when(self.loading, |d| d.child(div().p(px(10.)).font_family(MONO).text_size(px(11.)).text_color(hx(t.text_faint)).child("reading…")))
                    .when_some(self.error.clone(), |d, e| d.child(div().m(px(10.)).p(px(8.)).border_l_2().border_color(hx(t.danger)).bg(hxa(t.danger, 0.08)).text_size(px(12.)).text_color(hx(t.danger)).child(e))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .h(px(26.))
                    .border_t_1()
                    .border_color(hx(t.line))
                    .font_family(MONO)
                    .text_size(px(10.))
                    .text_color(hx(t.text_faint))
                    .child(dc::status_segment("Items", format!("{:02}", vis.len()), None))
                    .when(hidden > 0, |d| d.child(dc::status_segment("Hidden", format!("{hidden:02}"), None)))
                    .when(self.follow, |d| d.child(dc::status_segment("Follow", "cwd", Some(Tone::Accent))))
                    .child(div().flex_1())
                    .child(caps("drop files to upload")),
            )
            .when(!self.queue.items.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .bg(hx(t.raised))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .px(px(10.))
                                .h(px(26.))
                                .child(label("Transfers"))
                                .child(div().font_family(MONO).text_size(px(10.)).text_color(hx(t.signal)).child(if active > 0 { format!("{active} active") } else { "idle".into() }))
                                .child(div().flex_1())
                                .when_some(overall, |d, f| d.child(div().font_family(MONO).text_size(px(10.)).text_color(hx(t.text_muted)).child(format!("{:.0}%", f * 100.))))
                                .child(div().id("tx-clear").font_family(MONO).text_size(px(10.)).text_color(hx(t.text_faint)).cursor_pointer().hover(|d| d.text_color(hx(t.text))).child(caps("clear")).on_click(cx.listener(|this, _, _, cx| {
                                    this.queue.clear_finished();
                                    cx.notify();
                                }))),
                        )
                        .children(transfers),
                )
            })
            .child(brackets(t.line_strong, 6.))
    }
}
