//! Home: the welcome console. Opens from the tab-bar mark, Ctrl+Shift+H, or
//! `PURRMINAL_HOME=1`, and closes with Esc or any launch. Built only from
//! `crate::design` tokens and components.
use super::*;
use crate::design::components::*;
use crate::design::tokens::{Cuts, UiTheme, cut, elevation, typ};
use crate::design::{gallery::Gallery, mark, set_theme, theme, tk};
use purrminal_config::ProfileKind;

pub(super) const HOME_ENV: &str = "PURRMINAL_HOME";

fn profile_glyph(p: &Profile) -> (&'static str, String, &'static str) {
    match &p.kind {
        ProfileKind::Local(o) => ("LC", if o.command.is_empty() { "Login shell".into() } else { o.command.clone() }, "LOCAL"),
        ProfileKind::Ssh(o) => (
            "SH",
            if o.user.is_empty() { format!("{}:{}", o.host, o.port) } else { format!("{}@{}:{}", o.user, o.host, o.port) },
            "SSH",
        ),
        ProfileKind::Serial(o) => ("SR", format!("{} · {} baud", o.port, o.baudrate), "SERIAL"),
        ProfileKind::Telnet(o) => ("TN", format!("{}:{}", o.host, o.port), "TELNET"),
    }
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
        self.home_generation = self.home_generation.wrapping_add(1);
        self.home_pointer = None;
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

    /// Quick theme switch (status chip, Home, gallery, onboarding). Saved right
    /// away unless Settings has unsaved edits, which then carry it on Save.
    pub(super) fn set_ui_theme(&mut self, t: UiTheme, cx: &mut Context<Self>) {
        set_theme(t);
        self.config.appearance.ui_theme = Some(t.name().to_ascii_lowercase());
        self.persist_quick_setting();
        cx.refresh_windows();
    }

    pub(super) fn persist_quick_setting(&mut self) {
        #[cfg(feature = "settings-ui")]
        if matches!(self.settings_save_state.get(),
            crate::settings_view::SaveIndicator::Edited | crate::settings_view::SaveIndicator::Failed(_))
        {
            return;
        }
        if self.config_file.save_blocker().is_none() && let Err(e) = self.config_file.save(&self.config) {
            log::warn!("could not save the interface theme: {e:?}");
        }
    }

    pub(super) fn open_gallery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(feature = "settings-ui")]
        self.dismiss_settings();
        let gallery = cx.new(Gallery::new);
        self.gallery_subscription = Some(cx.subscribe_in(&gallery, window, |this, _, ev, window, cx| match ev {
            crate::design::gallery::GalleryEvent::Close => this.close_gallery(window, cx),
            crate::design::gallery::GalleryEvent::ThemeChanged => this.set_ui_theme(theme(), cx),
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

    /// Window-open transition: the frame fades up while a scan line sweeps down
    /// once. It plays only at startup (the root keeps its element id), and is a
    /// plain frame with reduced motion.
    pub(super) fn open_transition(&self, frame: Div) -> AnyElement {
        let accent = tk().c.accent;
        let frame = frame.relative().child(animated(
            div().absolute().top_0().left_0().size_full(),
            "window-open-scan",
            Animation::new(std::time::Duration::from_millis(620)),
            1.,
            move |el, t| el.child(canvas(|_, _, _| (), move |b, _, window, _| {
                if t >= 1. { return; }
                let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
                let y = crate::design::tokens::easing::standard(t) * h;
                window.paint_quad(fill(
                    Bounds::new(point(b.origin.x, b.origin.y + px(y)), size(b.size.width, px((h - y).max(0.)))),
                    hx_a(tk().c.canvas, 0.85 * (1. - t)),
                ));
                window.paint_quad(fill(
                    Bounds::new(point(b.origin.x, b.origin.y + px((y - 90.).max(0.))), size(b.size.width, px(90.0f32.min(y)))),
                    linear_gradient(180., linear_color_stop(hx_a(accent, 0.), 0.), linear_color_stop(hx_a(accent, 0.10 * (1. - t)), 1.)),
                ));
                stroke_local(window, b, &[(0., y), (w, y)], 1., hx_a(accent, 0.7 * (1. - t)), false);
            }).absolute().top_0().left_0().size_full()),
        ));
        animated(
            frame,
            "window-open",
            Animation::new(crate::design::tokens::motion::SLOW),
            1.,
            |el, t| el.opacity(0.35 + 0.65 * crate::design::tokens::easing::enter(t)),
        )
    }

    /// Pointer position over Home, when motion is on and the pointer is inside.
    fn home_hover(&self, id: &str) -> Option<(f32, f32)> {
        let p = self.home_pointer?;
        let b = *self.home_card_bounds.borrow().get(id)?;
        if !b.contains(&p) {
            return None;
        }
        let (w, h) = (f32::from(b.size.width).max(1.), f32::from(b.size.height).max(1.));
        let dx = (f32::from(p.x - b.origin.x) / w) * 2. - 1.;
        let dy = (f32::from(p.y - b.origin.y) / h) * 2. - 1.;
        Some((dx.clamp(-1., 1.), dy.clamp(-1., 1.)))
    }

    /// Records a card's painted bounds so the next frame can compute hover parallax.
    fn card_probe(&self, id: &'static str) -> impl IntoElement + use<> {
        let map = self.home_card_bounds.clone();
        canvas(move |bounds, _, _| { map.borrow_mut().insert(id, bounds); }, |_, _, _, _| {})
            .absolute().top_0().left_0().size_full()
    }

    #[allow(clippy::too_many_arguments)]
    fn welcome_card(&self, index: usize, id: &'static str, glyph: &'static str, title: &str, detail: &str, chord: Option<&str>, primary: bool, cx: &mut Context<Self>, run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static) -> AnyElement {
        let c = tk().c;
        let fill = if primary { c.accent_wash } else { c.raised };
        let hover = self.home_hover(id);
        let (dx, dy) = hover.unwrap_or((0., 0.));
        let lift = if hover.is_some() { -3. } else { 0. };
        let card = div()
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
            .when(hover.is_some(), |d| d.shadow(vec![BoxShadow {
                color: hx_a(0x000000, if crate::design::theme().is_dark() { 0.45 } else { 0.16 }),
                offset: point(px(-dx * 4.), px(8.)),
                blur_radius: px(18.),
                spread_radius: px(-4.),
            }]))
            .hover(move |s| s.bg(rgb(if primary { crate::design::tokens::mix(c.accent_wash, c.accent, 0.12) } else { c.hover })))
            .active(move |s| s.bg(rgb(c.pressed)))
            .child(card_sheen(hover, c.accent))
            .child(
                // Inner layer drifts toward the pointer: a two-plane parallax.
                div()
                    .relative()
                    .left(px(dx * 4.))
                    .top(px(dy * 3.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(text_style(div(), typ::TITLE).relative().left(px(dx * 3.)).top(px(dy * 2.)).text_color(rgb(c.accent)).child(glyph))
                    .child(div().flex_1())
                    .when_some(chord.map(keys), |d, k| d.child(k)),
            )
            .child(
                div()
                    .relative()
                    .left(px(dx * 2.))
                    .top(px(dy * 1.5))
                    .flex()
                    .flex_col()
                    .child(text_style(div(), typ::BODY).font_weight(FontWeight::MEDIUM).text_color(rgb(c.text)).child(title.to_owned()))
                    .child(text_style(div(), typ::SMALL).truncate().text_color(rgb(c.text_faint)).child(detail.to_owned())),
            )
            .child(chamfer(Cuts::diagonal(cut::MD), Some(c.canvas), Some(if primary || hover.is_some() { c.accent } else { c.line }), Some(c.accent)))
            .child(self.card_probe(id))
            .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)));
        // Staggered entrance; replays each time Home opens.
        let delay = 80. + index as f32 * 55.;
        let total = delay + 260.;
        animated(
            card,
            ElementId::NamedInteger(SharedString::from(format!("{id}-enter")), self.home_generation),
            Animation::new(std::time::Duration::from_millis(total as u64)),
            1.,
            move |el, t| {
                let local = ((t * total - delay) / 260.).clamp(0., 1.);
                let e = crate::design::tokens::easing::enter(local);
                el.opacity(e).top(px(14. * (1. - e) + lift))
            },
        )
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
            .on_click(cx.listener(move |this, _, _, cx| this.set_ui_theme(t, cx)))
    }

    pub(super) fn render_welcome(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let c = tk().c;
        let viewport = window.viewport_size();
        let wide = viewport.width >= px(1060.);
        let tall = viewport.height >= px(640.);
        let primary_mod = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
        let cards = vec![
            self.welcome_card(0, "home-new", "+", self.tr("New terminal"), self.tr("Default profile in a new tab"), Some(&format!("{primary_mod}+Shift+T")), true, cx, |this, window, cx| {
                this.close_home(window, cx);
                this.dispatch(Action::NewTab, window, cx);
            }),
            self.welcome_card(1, "home-profiles", "⌁", self.tr("Open profile"), self.tr("SSH, serial, telnet and local"), None, false, cx, |this, window, cx| {
                this.close_home(window, cx);
                this.dispatch(Action::ProfileSelector, window, cx);
            }),
            self.welcome_card(2, "home-deck", "◇", self.tr("Command deck"), self.tr("Jump, rename, swap and split"), None, false, cx, |this, window, cx| {
                this.close_home(window, cx);
                this.dispatch(Action::Workbench, window, cx);
            }),
            self.welcome_card(3, "home-split", "▥", self.tr("Split right"), self.tr("Same profile beside this pane"), Some(&format!("{primary_mod}+Shift+S")), false, cx, |this, window, cx| {
                this.close_home(window, cx);
                this.dispatch(Action::SplitRight, window, cx);
            }),
            self.welcome_card(4, "home-settings", "⚙", self.tr("Settings"), self.tr("Appearance, profiles, hotkeys"), Some(&format!("{primary_mod}+,")), false, cx, |this, window, cx| {
                this.close_home(window, cx);
                this.dispatch(Action::Settings, window, cx);
            }),
            self.welcome_card(5, "home-gallery", "◈", self.tr("Component gallery"), self.tr("Tokens, components, motion"), Some(&format!("{primary_mod}+Shift+G")), false, cx, |this, window, cx| {
                this.open_gallery(window, cx);
            }),
        ];
        let mut profiles: Vec<Profile> = self.config.profiles.iter().take(5).cloned().collect();
        if profiles.is_empty() {
            profiles.push(self.config.default_profile());
        }
        let default_id = self.config.default_profile().id;
        let rows: Vec<_> = profiles
            .into_iter()
            .enumerate()
            .map(|(i, p)| {
                let (g, sub, kind) = profile_glyph(&p);
                let selected = p.id == default_id;
                let meta = if selected { format!("{kind} · DEFAULT") } else { kind.to_string() };
                list_row(("home-profile", i), g, p.name.clone(), sub, meta, selected).on_click(cx.listener(move |this, _, window, cx| {
                    this.close_home(window, cx);
                    this.new_tab(p.clone(), window, cx);
                }))
            })
            .collect();
        let themes: Vec<_> = UiTheme::ALL.into_iter().map(|t| self.theme_card(t, cx)).collect();
        let a = &self.config.appearance;
        let tabs_open = self.tabs.len();
        // Pointer parallax, normalized to -1..1 around the viewport center.
        let (nx, ny) = match self.home_pointer {
            Some(p) if crate::design::motion_enabled() => (
                (f32::from(p.x) / f32::from(viewport.width).max(1.) * 2. - 1.).clamp(-1., 1.),
                (f32::from(p.y) / f32::from(viewport.height).max(1.) * 2. - 1.).clamp(-1., 1.),
            ),
            _ => (0., 0.),
        };
        let hero = div()
            .relative()
            .flex()
            .flex_col()
            .gap(px(22.))
            .p(px(28.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(text_style(div(), typ::MICRO).text_color(rgb(c.accent)).child("PRM·00"))
                    .child(text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child(caps(self.tr("Session console"))))
                    .child(div().flex_1().h(px(1.)).bg(rgb(c.line)))
                    .child(badge_on(format!("v{}", env!("CARGO_PKG_VERSION")), Tone::Accent, c.canvas)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(28.))
                    .child(
                        div()
                            .relative()
                            .left(px(-nx * 10.))
                            .top(px(-ny * 8.))
                            .p(px(14.))
                            .child(brackets(c.line_strong, 12., 1.))
                            .child(mark::hero("home-mark", if tall { 150. } else { 110. })),
                    )
                    .child(
                        div()
                            .relative()
                            .left(px(-nx * 4.))
                            .top(px(-ny * 3.))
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
            .child(section_header("01", self.tr("Profiles"), format!("{:02}", self.config.profiles.len().max(1))))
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
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if crate::design::motion_enabled() {
                    this.home_pointer = Some(ev.position);
                    cx.notify();
                }
            }))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .overflow_hidden()
                    .child(ambient_grid(self.home_generation, nx, ny))
                    .child(hero),
            )
            .when(viewport.width >= px(900.), |d| d.child(animated(
                side,
                ElementId::NamedInteger("home-side".into(), self.home_generation),
                Animation::new(crate::design::tokens::motion::SLOW),
                1.,
                |el, t| {
                    let e = crate::design::tokens::easing::enter(t);
                    el.opacity(e).ml(px(24. * (1. - e)))
                },
            )))
    }
}

/// Ambient Home backdrop: the blueprint grid drifts slowly, a scan band sweeps
/// down, and registration crosses breathe. Parallax offsets follow the pointer.
/// With reduced motion it is the still grid at phase 0, no scan.
fn ambient_grid(generation: u64, nx: f32, ny: f32) -> AnyElement {
    animated(
        div().absolute().top_0().left_0().size_full(),
        ElementId::NamedInteger("home-ambient".into(), generation),
        Animation::new(std::time::Duration::from_secs(24)).repeat(),
        0.,
        move |el, t| el.child(blueprint_grid(t, nx, ny, crate::design::motion_enabled())),
    )
}

/// Card hover sheen: a soft vertical light band at the pointer plus a reticle tick.
fn card_sheen(hover: Option<(f32, f32)>, accent: u32) -> impl IntoElement {
    canvas(|_, _, _| (), move |b, _, window, _| {
        let Some((dx, _)) = hover else { return; };
        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
        let x = (dx + 1.) / 2. * w;
        let band = 46.;
        let left = (x - band).max(0.);
        let right = (x + band).min(w);
        window.paint_quad(fill(
            Bounds::new(point(b.origin.x + px(left), b.origin.y), size(px(x - left), b.size.height)),
            linear_gradient(90., linear_color_stop(hx_a(accent, 0.), 0.), linear_color_stop(hx_a(accent, 0.10), 1.)),
        ));
        window.paint_quad(fill(
            Bounds::new(point(b.origin.x + px(x), b.origin.y), size(px(right - x), b.size.height)),
            linear_gradient(90., linear_color_stop(hx_a(accent, 0.10), 0.), linear_color_stop(hx_a(accent, 0.), 1.)),
        ));
        stroke_local(window, b, &[(x, 0.5), (x, 6.)], 1., hx(accent), false);
        stroke_local(window, b, &[(x, h - 6.), (x, h - 0.5)], 1., hx_a(accent, 0.6), false);
    })
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn blueprint_grid(phase: f32, nx: f32, ny: f32, live: bool) -> impl IntoElement {
    let c = tk().c;
    let (minor, major, mark_c, accent) = (crate::design::tokens::mix(c.canvas, c.line, 0.45), c.line, c.line_strong, c.accent);
    canvas(|_, _, _| (), move |b, _, window, _| {
        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
        let step = 24.;
        // Drift one major cell (4 steps) per loop, plus pointer parallax.
        let drift = phase * step * 4.;
        let (ox, oy) = ((drift + nx * 6.).rem_euclid(step * 4.), (drift * 0.5 + ny * 6.).rem_euclid(step * 4.));
        let mut x = ox - step * 4.;
        let mut i = 0;
        while x < w {
            let col = if i % 4 == 0 { major } else { minor };
            if i % 4 == 0 || i % 2 == 0 {
                stroke_local(window, b, &[(x + 0.5, 0.), (x + 0.5, h)], 1., hx_a(col, if i % 4 == 0 { 0.55 } else { 0.35 }), false);
            }
            x += step;
            i += 1;
        }
        let (mut y, mut j) = (oy - step * 4., 0);
        while y < h {
            if j % 2 == 0 {
                let col = if j % 4 == 0 { major } else { minor };
                stroke_local(window, b, &[(0., y + 0.5), (w, y + 0.5)], 1., hx_a(col, if j % 4 == 0 { 0.55 } else { 0.35 }), false);
            }
            y += step;
            j += 1;
        }
        // Registration crosses at the major intersections near the edges; they breathe.
        let breath = if live { 0.55 + 0.45 * (phase * std::f32::consts::TAU * 6.).sin().abs() } else { 1. };
        for (px_, py_) in [(step * 4., step * 4.), (w - step * 4., step * 4.), (step * 4., h - step * 4.), (w - step * 4., h - step * 4.)] {
            stroke_local(window, b, &[(px_ - 6., py_), (px_ + 6., py_)], 1., hx_a(mark_c, breath), false);
            stroke_local(window, b, &[(px_, py_ - 6.), (px_, py_ + 6.)], 1., hx_a(mark_c, breath), false);
        }
        if live {
            // Scan band: four sweeps per loop, a bright line with a fading trail.
            let y = (phase * 4.).fract() * (h + 120.) - 60.;
            window.paint_quad(fill(
                Bounds::new(point(b.origin.x, b.origin.y + px((y - 56.).max(0.))), size(b.size.width, px(56.0f32.min(y.max(0.))))),
                linear_gradient(180., linear_color_stop(hx_a(accent, 0.), 0.), linear_color_stop(hx_a(accent, 0.05), 1.)),
            ));
            if y > 0. && y < h {
                stroke_local(window, b, &[(0., y), (w, y)], 1., hx_a(accent, 0.18), false);
            }
        }
    })
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}
