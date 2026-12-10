//! Read-only Settings panel. Imported swatches deliberately have no activation handler.
use super::*;
use theme_preview_state::Panel;

impl SettingsView {
    pub(crate) fn dismiss_theme_pack(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let dismissed = self.theme_pack.dismiss();
        if dismissed { window.focus(&self.theme_pack_focus); cx.notify(); }
        dismissed
    }

    pub(super) fn choose_theme_pack(&mut self, cx: &mut Context<Self>) {
        let Some(ticket) = self.theme_pack.choose() else { return; };
        self.theme_pack_scroll = ScrollHandle::new();
        let selected = cx.prompt_for_paths(PathPromptOptions {
            files: true, directories: false, multiple: false,
            prompt: Some(self.tr("Choose a local theme pack").into()),
        });
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let selection = selected.await.ok().and_then(Result::ok).ok_or(());
            let path = weak.update(cx, |view, cx| {
                let path = view.theme_pack.selected(ticket, selection);
                cx.notify();
                path
            });
            let Ok(Some(path)) = path else { return; };
            let result = cx.background_executor().spawn(async move {
                purrminal_config::theme_pack::read_file(&path)
            }).await;
            let _ = weak.update(cx, |view, cx| {
                if view.theme_pack.loaded(ticket, result) { cx.notify(); }
            });
        }).detach();
    }

    pub(super) fn theme_pack_control(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let row = div().flex().flex_wrap().items_center().min_w_0().flex_shrink_0();
        if !cfg!(target_os = "linux") {
            return row.text_xs().text_color(rgb(DIM())).whitespace_normal()
                .child(self.tr("Local theme pack preview is available on Linux only."));
        }
        let label = if self.theme_pack.is_open() { "Close preview" } else { "Preview local theme pack…" };
        row.child(self.control_button(SettingsControl::ThemePack, "theme-pack-control", label, false, window, cx))
    }

    pub(super) fn theme_pack_panel(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let mut body = div().id("theme-pack-preview").min_h_0().min_w_0().flex_1().flex().flex_col()
            .gap_2().overflow_y_scroll().track_scroll(&self.theme_pack_scroll);
        let label = |s: String| div().w_full().min_w_0().flex_shrink_0()
            .text_color(rgb(TEXT())).whitespace_normal().child(s);
        match &self.theme_pack.panel {
            Panel::Closed => {}
            Panel::Choosing => { body = body.child(label(self.tr("Waiting for file...").to_owned())); }
            Panel::Reading => { body = body.child(label(self.tr("Reading theme pack…").to_owned())); }
            Panel::Failed(msg) => { body = body.child(label(self.tr(msg).to_owned()).text_color(rgb(ERR()))); }
            Panel::Ready(pack) => {
                // Keep potentially RTL display labels separate from stable ASCII identities.
                body = body.child(label(pack.name.clone()))
                    .child(label(format!("ID: {}", pack.id)))
                    .child(label(format!("{}: {}", self.tr("Version"), pack.version)));
                for theme in &pack.themes {
                    let scheme = &theme.scheme;
                    let mut row = div().min_w_0().flex_shrink_0().flex().flex_col().gap_1().p_2()
                        .rounded_sm().bg(rgb(PANEL()))
                        .child(label(scheme.name.clone()))
                        .child(label(format!("{}/{}", pack.id, theme.id)));
                    if theme.shares_bundled_name {
                        row = row.child(label(self.tr("Same name as a bundled theme; these colors are from the local file.").to_owned()));
                    }
                    let mut special = div().flex().flex_wrap().gap_2().text_xs().text_color(rgb(TEXT()));
                    for (name, color) in [("Foreground", scheme.foreground), ("Background", scheme.background), ("Cursor", scheme.cursor)] {
                        special = special.child(div().flex().items_center().gap_1().child(div().size(px(12.)).bg(rgb(color.to_u32())))
                            .child(format!("{} {color}", self.tr(name))));
                    }
                    row = row.child(special);
                    for (heading, entries) in theme_preview_state::ansi_legend(scheme, Locale::for_config(&self.config)) {
                        // Wrap entries to the available width. Text can wrap within an
                        // entry too; neither a horizontal scrollbar nor hover is needed.
                        let mut legend = div().w_full().min_w_0().flex().flex_wrap().gap_x_3().gap_y_1();
                        for (color, caption) in entries {
                            legend = legend.child(div().min_w_0().max_w_full().flex().items_center().gap_1()
                                .child(div().size(px(12.)).flex_shrink_0().rounded_sm()
                                    .border_1().border_color(rgb(DIM())).bg(rgb(color.to_u32())))
                                .child(div().min_w_0().text_xs().text_color(rgb(TEXT())).whitespace_normal().child(caption)));
                        }
                        row = row.child(label(heading.to_owned())).child(legend);
                    }
                    body = body.child(row);
                }
            }
        }
        div().size_full().min_h_0().min_w_0().flex().flex_col().gap_2()
            .child(self.theme_pack_control(window, cx))
            .child(div().text_color(rgb(DIM())).whitespace_normal()
                .child(self.tr("Preview only. Nothing is installed or applied. Esc closes the preview.")))
            .child(body)
    }
}
