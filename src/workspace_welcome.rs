//! Home: the welcome console. Opens from the tab-bar mark, Ctrl+Shift+H, or
//! `PURRMINAL_HOME=1`, and closes with Esc or any launch. Built only from
//! `crate::design` tokens and components.
use super::*;
use crate::design::components::*;
use crate::design::tokens::{Cuts, UiTheme, cut, elevation, typ};
use crate::design::{gallery::Gallery, mark, set_theme, theme, tk};
use purrminal_config::ProfileKind;

pub(super) const HOME_ENV: &str = "PURRMINAL_HOME";

/// A Home shortcut holds identity, not a launchable profile or connection details.
struct HomeReview {
    id: String,
    config_generation: u64,
}

impl HomeReview {
    fn select(&self, picker: &mut ProfilePicker, current_generation: u64) -> bool {
        if self.config_generation != current_generation { return false; }
        // The chooser can insert a synthetic default before the saved rows.
        // Find the exact ID, not a display name or position on the Home panel.
        let row = picker.rows().find(|(_, p)| p.id == self.id).map(|(row, _)| row);
        let Some(row) = row.filter(|row| picker.profile(*row).is_some()) else { return false; };
        picker.select_row(row);
        picker.selected_row() == Some(row)
    }
}

fn home_profile_kind(profile: &Profile) -> (&'static str, &'static str) {
    match &profile.kind {
        ProfileKind::Local(_) => ("LC", "LOCAL"),
        ProfileKind::Ssh(_) => ("SH", "SSH"),
        ProfileKind::Serial(_) => ("SR", "SERIAL"),
        ProfileKind::Telnet(_) => ("TN", "TELNET"),
    }
}

fn home_profile_title(profile: &Profile, locale: Locale) -> String {
    crate::profile_preview_model::clean_label(&profile.name, None)
        .unwrap_or_else(|| locale.text("Unnamed profile").to_owned())
}

impl Workspace {
    /// Design-system shortcuts: Ctrl+Shift+H Home, Ctrl+Shift+G gallery, Esc
    /// closes Home. While Home is showing, plain typing is held back from the
    /// hidden terminal. Returns true when the key was consumed.
    pub(super) fn on_design_key(&mut self, key: &str, m: Modifiers, held: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let chord = (m.control || m.platform) && m.shift && !m.alt;
        if chord && key == "h" {
            if !held {
                self.close_gallery(window, cx);
                self.toggle_home(window, cx);
            }
            return true;
        }
        if chord && key == "g" {
            if !held {
                if self.gallery.is_some() { self.close_gallery(window, cx) } else { self.open_gallery(window, cx) }
            }
            return true;
        }
        if self.home && self.gallery.is_none() {
            if key == "escape" && !m.control && !m.alt && !m.platform && !m.shift {
                self.close_home(window, cx);
                return true;
            }
            if !m.control && !m.alt && !m.platform {
                return true;
            }
        }
        false
    }

    pub(super) fn open_home(&mut self, cx: &mut Context<Self>) {
        self.home = true;
        #[cfg(feature = "settings-ui")]
        self.dismiss_settings();
        self.dismiss_profile_picker();
        self.dismiss_deck(cx);
        cx.notify();
    }

    pub(super) fn close_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.home) {
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    pub(super) fn toggle_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.home { self.close_home(window, cx) } else { self.open_home(cx) }
    }

    pub(super) fn open_gallery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let motion = self.ix.motion;
        let gallery = cx.new(|cx| Gallery::new(motion, cx));
        self.gallery_subscription = Some(cx.subscribe_in(&gallery, window, |this, _, ev, window, cx| match ev {
            crate::design::gallery::GalleryEvent::Close => this.close_gallery(window, cx),
            crate::design::gallery::GalleryEvent::ThemeChanged => cx.notify(),
        }));
        gallery.read(cx).focus(window);
        self.gallery = Some(gallery);
        self.home = false;
        cx.notify();
    }

    pub(super) fn close_gallery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.gallery.take().is_some() {
            self.gallery_subscription = None;
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    fn review_home_profile(&mut self, choice: &HomeReview, window: &mut Window, cx: &mut Context<Self>) {
        if !self.home || self.profile_picker.is_some() || choice.config_generation != self.config_generation {
            return;
        }
        // Do not dispatch NewTab or run captured options. Only the chooser can subsequently open it.
        self.home = false;
        self.toggle_profile_picker(window, cx);
        let selected = self.profile_picker.as_mut().is_some_and(|p| choice.select(p, self.config_generation));
        if !selected {
            self.dismiss_profile_picker();
            self.open_home(cx);
            return;
        }
        self.picker_query_changed(cx);
        self.preview_picker_row(self.picker_generation, window, cx);
    }

    #[cfg(feature = "settings-ui")]
    fn review_tabby_from_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.home || self.settings.is_some() { return; }
        self.home = false;
        self.toggle_settings(window, cx);
        if let Some(settings) = &self.settings {
            settings.update(cx, |view, cx| view.focus_tabby_preview(window, cx));
        }
    }

    fn welcome_card(&self, id: &'static str, glyph: &'static str, title: &str, detail: &str, chord: Option<&str>, primary: bool, cx: &mut Context<Self>, run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static) -> Stateful<Div> {
        let c = tk().c;
        let fill = if primary { c.accent_wash } else { c.raised };
        div()
            .id(id)
            .relative()
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(10.))
            .w(px(196.))
            .h(px(92.))
            .p(px(12.))
            .bg(rgb(fill))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(if primary { crate::design::tokens::mix(c.accent_wash, c.accent, 0.12) } else { c.hover })))
            .active(move |s| s.bg(rgb(c.pressed)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(text_style(div(), typ::TITLE).text_color(rgb(c.accent)).child(glyph))
                    .child(div().flex_1())
                    .when_some(chord.map(keys), |d, k| d.child(k)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(text_style(div(), typ::BODY).font_weight(FontWeight::MEDIUM).text_color(rgb(c.text)).child(title.to_owned()))
                    .child(text_style(div(), typ::SMALL).truncate().text_color(rgb(c.text_faint)).child(detail.to_owned())),
            )
            .child(chamfer(Cuts::diagonal(cut::MD), Some(c.canvas), Some(if primary { c.accent } else { c.line }), Some(c.accent)))
            .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
    }

    fn theme_card(&self, t: UiTheme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let c = tk().c;
        let tc = t.tokens().c;
        let active = theme() == t;
        div()
            .id(SharedString::from(format!("home-theme-{}", t.name())))
            .relative()
            .flex()
            .flex_col()
            .gap(px(6.))
            .w(px(160.))
            .p(px(6.))
            .bg(rgb(if active { c.raised } else { c.surface }))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(c.hover)))
            .child(
                // Miniature of the theme: chrome bar, surface, accent tab.
                div()
                    .h(px(44.))
                    .flex()
                    .flex_col()
                    .bg(rgb(tc.canvas))
                    .border_1()
                    .border_color(rgb(tc.line))
                    .child(div().h(px(9.)).flex().flex_row().bg(rgb(tc.chrome)).child(div().w(px(46.)).h_full().bg(rgb(tc.raised)).border_b_2().border_color(rgb(tc.accent))))
                    .child(
                        div()
                            .flex_1()
                            .p(px(4.))
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(div().w(px(42.)).h(px(3.)).bg(rgb(tc.text_muted)))
                            .child(div().w(px(28.)).h(px(3.)).bg(rgb(tc.accent)))
                            .child(div().w(px(50.)).h(px(3.)).bg(rgb(tc.text_faint))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(text_style(div(), typ::MICRO).text_color(rgb(if active { c.text } else { c.text_muted })).child(t.name().to_uppercase()))
                    .child(text_style(div(), typ::MICRO).text_color(rgb(if active { c.accent } else { c.text_faint })).child(t.code())),
            )
            .child(chamfer(Cuts::tab(cut::SM), Some(c.surface), Some(if active { c.accent } else { c.line }), Some(c.line_strong)))
            .on_click(cx.listener(move |_, _, _, cx| {
                set_theme(t);
                cx.refresh_windows();
            }))
    }

    pub(super) fn render_welcome(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let c = tk().c;
        let viewport = window.viewport_size();
        let wide = viewport.width >= px(1060.);
        let tall = viewport.height >= px(640.);
        let primary_mod = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
        let cards = vec![
            self.welcome_card("home-new", "+", self.tr("New terminal"), self.tr("Default profile in a new tab"), Some(&format!("{primary_mod}+Shift+T")), true, cx, |this, window, cx| {
                this.close_home(window, cx);
                this.dispatch(Action::NewTab, window, cx);
            }).into_any_element(),
            self.welcome_card("home-profiles", "⌁", self.tr("Open profile"), self.tr("Choose a profile, then open it"), None, false, cx, |this, window, cx| {
                this.close_home(window, cx);
                this.dispatch(Action::ProfileSelector, window, cx);
            }).into_any_element(),
            self.welcome_card("home-deck", "◇", self.tr("Command deck"), self.tr("Jump, rename, swap and split"), None, false, cx, |this, window, cx| {
                this.close_home(window, cx);
                this.dispatch(Action::Workbench, window, cx);
            }).into_any_element(),
            self.welcome_card("home-split", "▥", self.tr("Split right"), self.tr("Same profile beside this pane"), Some(&format!("{primary_mod}+Shift+S")), false, cx, |this, window, cx| {
                this.close_home(window, cx);
                this.dispatch(Action::SplitRight, window, cx);
            }).into_any_element(),
            self.welcome_card("home-settings", "⚙", self.tr("Settings"), self.tr("Appearance, profiles, hotkeys"), Some(&format!("{primary_mod}+,")), false, cx, |this, window, cx| {
                this.close_home(window, cx);
                this.dispatch(Action::Settings, window, cx);
            }).into_any_element(),
            self.welcome_card("home-gallery", "◈", self.tr("Component gallery"), self.tr("Tokens, components, motion"), Some(&format!("{primary_mod}+Shift+G")), false, cx, |this, window, cx| {
                this.open_gallery(window, cx);
            }).into_any_element(),
        ];
        let default = self.config.default_profile();
        let profiles = if self.config.profiles.is_empty() { std::slice::from_ref(&default) }
            else { &self.config.profiles[..self.config.profiles.len().min(5)] };
        let rows: Vec<_> = profiles.iter().enumerate().map(|(i, p)| {
            let (glyph, kind) = home_profile_kind(p);
            let unique = self.config.resolve_profile(&p.id).is_ok();
            let selected = p.id == default.id && unique;
            let meta = if selected { format!("{kind} · {}", self.tr("Default")) } else { kind.to_owned() };
            let subtitle = self.tr(if unique { "Preview plan" } else { "Duplicate ID · choose a unique profile" });
            let row = list_row(("home-profile", i), glyph, home_profile_title(p, self.locale()), subtitle, meta, selected);
            if !unique { return row.cursor_default().opacity(0.65); }
            let choice = HomeReview { id: p.id.clone(), config_generation: self.config_generation };
            row.on_click(cx.listener(move |this, _, window, cx| this.review_home_profile(&choice, window, cx)))
        }).collect();
        let themes: Vec<_> = UiTheme::ALL.into_iter().map(|t| self.theme_card(t, cx)).collect();
        let a = &self.config.appearance;
        let tabs_open = self.tabs.len();
        let hero_header = div().flex().flex_row().flex_wrap().items_center().gap(px(10.))
            .child(text_style(div(), typ::MICRO).text_color(rgb(c.accent)).child("PRM·00"))
            .child(text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child(caps(self.tr("Session console"))))
            .child(div().flex_1().h(px(1.)).bg(rgb(c.line)));
        #[cfg(feature = "settings-ui")]
        let hero_header = hero_header.child(
            button("home-tabby-preview", self.tr("Preview Tabby YAML"), ButtonKind::Secondary)
                .size(ButtonSize::Small).on(c.canvas).build()
                .tooltip(tooltip(self.tr("Choose or drop a YAML file. Preview only: no settings change and no connection opens."), None))
                .on_click(cx.listener(|this, _, window, cx| this.review_tabby_from_home(window, cx))),
        );
        let hero = div()
            .relative()
            .flex()
            .flex_col()
            .gap(px(22.))
            .p(px(28.))
            .child(hero_header.child(badge_on(format!("v{}", env!("CARGO_PKG_VERSION")), Tone::Accent, c.canvas)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(28.))
                    .child(
                        div()
                            .relative()
                            .p(px(14.))
                            .child(brackets(c.line_strong, 12., 1.))
                            .child(mark::hero("home-mark", if tall { 150. } else { 110. }, self.ix.motion)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child("LOCAL · SSH · SERIAL · TELNET"))
                            .child(text_style(div(), typ::DISPLAY).text_color(rgb(c.text)).child("PURRMINAL"))
                            .child(div().flex().flex_row().items_center().gap(px(8.))
                                .child(div().w(px(28.)).h(px(2.)).bg(rgb(c.accent)))
                                .child(div().w(px(6.)).h(px(2.)).bg(rgb(c.signal)))
                                .child(div().w(px(120.)).h(px(1.)).bg(rgb(c.line_strong))))
                            .child(text_style(div(), typ::TITLE).font_weight(FontWeight::NORMAL).text_color(rgb(c.text_muted)).child(self.tr("A precise terminal for long sessions.")))
                    ),
            )
            .child(div().flex().flex_row().flex_wrap().gap(px(12.)).w(px(if wide { 616. } else { 408. })).children(cards))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(14.))
                    .items_center()
                    .child(keys("Esc"))
                    .child(text_style(div(), typ::SMALL).text_color(rgb(c.text_faint)).child(self.tr("Return to the session")))
                    .child(div().w(px(1.)).h(px(12.)).bg(rgb(c.line)))
                    .child(keys(&format!("{primary_mod}+Shift+H")))
                    .child(text_style(div(), typ::SMALL).text_color(rgb(c.text_faint)).child(self.tr("Open Home from anywhere"))),
            );
        let side = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .w(px(380.))
            .flex_shrink_0()
            .p(px(24.))
            .bg(rgb(c.surface))
            .border_l_1()
            .border_color(rgb(c.line))
            .child(section_header("01", self.tr("Preview profiles"), format!("{:02}", self.config.profiles.len().max(1))))
            .child(panel(Cuts::diagonal(cut::MD), c.surface, c.surface, elevation::FLAT).flex().flex_col().overflow_hidden().children(rows))
            .child(section_header("02", self.tr("System"), "LIVE"))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_y(px(10.))
                    .children([
                        readout(self.tr("Interface"), format!("{} {}", theme().code(), theme().name())),
                        readout(self.tr("Terminal scheme"), a.color_scheme.clone()),
                        readout(self.tr("Font"), format!("{} {}", a.font, a.effective_font_size())),
                        readout(self.tr("Open tabs"), format!("{tabs_open:02}")),
                        readout(self.tr("Language"), if self.locale() == Locale::English { "English" } else { "简体中文" }),
                        readout(self.tr("Platform"), format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)),
                    ]
                    .into_iter()
                    .map(|r| div().w(px(160.)).child(r))),
            )
            .child(section_header("03", self.tr("Interface theme"), self.tr("Terminal colors stay per profile")))
            .child(div().flex().flex_row().flex_wrap().gap(px(10.)).children(themes));
        div()
            .id("home")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .flex_row()
            .bg(rgb(c.canvas))
            .occlude()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .overflow_hidden()
                    .child(blueprint_grid())
                    .child(hero),
            )
            .when(viewport.width >= px(900.), |d| d.child(side))
    }
}

/// Faint engineering grid with registration crosses behind the hero.
fn blueprint_grid() -> impl IntoElement {
    let c = tk().c;
    let (minor, major, mark_c) = (crate::design::tokens::mix(c.canvas, c.line, 0.45), c.line, c.line_strong);
    canvas(|_, _, _| (), move |b, _, window, _| {
        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
        let step = 24.;
        let mut x = 0.;
        let mut i = 0;
        while x < w {
            let col = if i % 4 == 0 { major } else { minor };
            if i % 4 == 0 || i % 2 == 0 {
                stroke_local(window, b, &[(x + 0.5, 0.), (x + 0.5, h)], 1., hx_a(col, if i % 4 == 0 { 0.55 } else { 0.35 }), false);
            }
            x += step;
            i += 1;
        }
        let (mut y, mut j) = (0., 0);
        while y < h {
            if j % 2 == 0 {
                let col = if j % 4 == 0 { major } else { minor };
                stroke_local(window, b, &[(0., y + 0.5), (w, y + 0.5)], 1., hx_a(col, if j % 4 == 0 { 0.55 } else { 0.35 }), false);
            }
            y += step;
            j += 1;
        }
        // Registration crosses at the major intersections near the edges.
        for (px_, py_) in [(step * 4., step * 4.), (w - step * 4., step * 4.), (step * 4., h - step * 4.), (w - step * 4., h - step * 4.)] {
            stroke_local(window, b, &[(px_ - 6., py_), (px_ + 6., py_)], 1., hx(mark_c), false);
            stroke_local(window, b, &[(px_, py_ - 6.), (px_, py_ + 6.)], 1., hx(mark_c), false);
        }
    })
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[cfg(test)]
mod home_profile_tests {
    use super::{home_profile_kind, home_profile_title, Config, HomeReview, Locale, Profile, ProfileKind, ProfilePicker};
    use purrminal_config::{LocalOptions, SshOptions};

    fn local(id: &str, name: &str) -> Profile {
        Profile::new(id, name, ProfileKind::Local(LocalOptions { command: "private-program".into(), ..Default::default() }))
    }
    fn remote(id: &str, name: &str) -> Profile {
        Profile::new(id, name, ProfileKind::Ssh(SshOptions {
            user: "private-user".into(), host: "private-host.invalid".into(), ..Default::default()
        }))
    }
    fn choice(id: &str) -> HomeReview { HomeReview { id: id.into(), config_generation: 17 } }

    #[test]
    fn choosing_identical_names_preserves_exact_id_and_does_not_change_config() {
        let config = Config { profiles: vec![local("one", "same"), remote("two", "same")], ..Default::default() };
        let before = config.clone();
        let mut picker = ProfilePicker::new(&config);
        assert!(choice("two").select(&mut picker, 17));
        let selected = picker.profile(picker.selected_row().unwrap()).unwrap();
        assert_eq!(selected.id, "two");
        assert_eq!(crate::profile_preview_model::project(&config, selected).unwrap().details.type_label(), "SSH");
        assert_eq!(config, before);
        // The clicked ID still exists but its old generation may refer to different options.
        let old = picker.selected_row();
        assert!(!choice("one").select(&mut picker, 18));
        assert!(!choice("removed").select(&mut picker, 17));
        assert_eq!(picker.selected_row(), old);
    }

    #[test]
    fn duplicate_beyond_home_limit_is_inert_and_inserted_builtin_is_not_a_saved_row() {
        let config = Config { default_profile: Some("dup".into()), profiles: vec![
            remote("dup", "first"), remote("two", "same"), remote("three", "three"),
            remote("four", "four"), remote("five", "five"), local("dup", "different"),
        ], ..Default::default() };
        let mut picker = ProfilePicker::new(&config);
        assert!(!choice("dup").select(&mut picker, 17));
        assert!(choice("two").select(&mut picker, 17));
        assert_eq!(picker.selected_row(), Some(2)); // synthetic default at index zero
        assert_eq!(picker.profile(2).unwrap().id, "two");
        let empty = Config { profiles: vec![], ..Default::default() };
        let builtin = empty.default_profile();
        let mut p = ProfilePicker::new(&empty);
        assert!(choice(&builtin.id).select(&mut p, 17));
        assert!(p.profile(p.selected_row().unwrap()).unwrap().is_builtin_local());
    }

    #[test]
    fn home_summary_is_label_only_not_raw_options() {
        let a = remote("private-id", " \u{202e}网关\n");
        let b = local("private-id", "");
        assert_eq!(home_profile_title(&a, Locale::English), "网关");
        assert_eq!(home_profile_title(&b, Locale::SimplifiedChinese), "未命名配置");
        assert_eq!(home_profile_kind(&a), ("SH", "SSH"));
        assert_eq!(home_profile_kind(&b), ("LC", "LOCAL"));
    }
}
