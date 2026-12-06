//! A GPUI settings view for purrminal, driven entirely by `purrminal-config`.
//!
//! ```ignore
//! let view = cx.new(|cx| SettingsView::new(config, Some(path), cx));
//! cx.subscribe(&view, |app, _, ev: &SettingsEvent, cx| match ev {
//!     SettingsEvent::Changed(cfg) => app.apply_config(cfg.clone(), cx),
//!     SettingsEvent::Saved(_) | SettingsEvent::SaveFailed(_) => {}
//! }).detach();
//! ```
//!
//! Sections mirror Tabby's settings tabs: Appearance, Color scheme,
//! Profiles & connections, Hotkeys, plus a Problems list from
//! `Config::validate()`. Editing is click-based (steppers, toggles, pick
//! from lists); free-text fields are left to the app's own input widget.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::path::PathBuf;
use purrminal_config::{
    Bell, ColorSchemeMode, Config, CursorShape, Profile, ProfileKind, Severity, TabsLocation,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Appearance,
    ColorScheme,
    Profiles,
    Hotkeys,
    Problems,
}

impl Section {
    const ALL: [Section; 5] = [
        Section::Appearance,
        Section::ColorScheme,
        Section::Profiles,
        Section::Hotkeys,
        Section::Problems,
    ];
    fn label(self) -> &'static str {
        match self {
            Section::Appearance => "Appearance",
            Section::ColorScheme => "Color scheme",
            Section::Profiles => "Profiles & connections",
            Section::Hotkeys => "Hotkeys",
            Section::Problems => "Problems",
        }
    }
}

#[derive(Clone, Debug)]
pub enum SettingsEvent {
    /// Emitted after every edit so the app can apply it live.
    Changed(Config),
    Saved(PathBuf),
    SaveFailed(String),
}

pub struct SettingsView {
    config: Config,
    path: Option<PathBuf>,
    section: Section,
    dirty: bool,
    status: Option<String>,
    scheme_scroll: ScrollHandle,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

// Tabby-like dark chrome.
const BG: u32 = 0x1b1b1f;
const PANEL: u32 = 0x232329;
const ROW: u32 = 0x2b2b33;
const ACCENT: u32 = 0x4fa3ff;
const TEXT: u32 = 0xdadade;
const DIM: u32 = 0x8a8a96;
const WARN: u32 = 0xe5b567;
const ERR: u32 = 0xff6b6b;

impl SettingsView {
    pub fn new(config: Config, path: Option<PathBuf>, _cx: &mut Context<Self>) -> Self {
        Self {
            config,
            path,
            section: Section::Appearance,
            dirty: false,
            status: None,
            scheme_scroll: ScrollHandle::new(),
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn set_section(&mut self, s: Section, cx: &mut Context<Self>) {
        self.section = s;
        cx.notify();
    }

    fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Config)) {
        f(&mut self.config);
        self.dirty = true;
        self.status = None;
        cx.emit(SettingsEvent::Changed(self.config.clone()));
        cx.notify();
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone() else {
            self.status = Some("No config path".into());
            cx.notify();
            return;
        };
        match self.config.save(&path) {
            Ok(()) => {
                self.dirty = false;
                self.status = Some(format!("Saved to {}", path.display()));
                cx.emit(SettingsEvent::Saved(path));
            }
            Err(e) => {
                self.status = Some(format!("Save failed: {e}"));
                cx.emit(SettingsEvent::SaveFailed(e.to_string()));
            }
        }
        cx.notify();
    }

    // ---------- small widgets ----------

    fn button(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        active: bool,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        div()
            .id(id.into())
            .px_2()
            .py_1()
            .rounded_sm()
            .border_1()
            .border_color(rgb(if active { ACCENT } else { 0x3a3a44 }))
            .bg(rgb(if active { 0x24364d } else { ROW }))
            .text_color(rgb(TEXT))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(0x34343e)))
            .child(label.into())
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| f(this, cx)))
    }

    fn row(label: &'static str, hint: &'static str, control: impl IntoElement) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .px_4()
            .py_2()
            .bg(rgb(PANEL))
            .rounded_md()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().text_color(rgb(TEXT)).child(label))
                    .child(div().text_xs().text_color(rgb(DIM)).child(hint)),
            )
            .child(control)
    }

    fn stepper(
        &self,
        id: &'static str,
        value: String,
        cx: &mut Context<Self>,
        dec: impl Fn(&mut Config) + 'static,
        inc: impl Fn(&mut Config) + 'static,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(self.button(SharedString::from(format!("{id}-dec")), "−", false, cx, move |t, cx| t.edit(cx, &dec)))
            .child(div().min_w(px(64.)).text_color(rgb(TEXT)).flex().justify_center().child(value))
            .child(self.button(SharedString::from(format!("{id}-inc")), "+", false, cx, move |t, cx| t.edit(cx, &inc)))
    }

    fn choice<T: Copy + PartialEq + 'static>(
        &self,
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
                move |t, cx| t.edit(cx, |c| set(c, v)),
            ));
        }
        d
    }

    fn swatches(scheme: &purrminal_themes::ColorScheme, size: f32) -> Div {
        let mut d = div().flex().gap(px(2.));
        for c in scheme.colors.iter() {
            d = d.child(div().w(px(size)).h(px(size)).rounded_sm().bg(rgb(c.to_u32())));
        }
        d
    }

    // ---------- sections ----------

    fn appearance(&self, cx: &mut Context<Self>) -> Div {
        let a = &self.config.appearance;
        let t = &self.config.terminal;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Self::row(
                "Font size",
                "Terminal font size in points",
                self.stepper(
                    "font-size",
                    format!("{:.0}", a.font_size),
                    cx,
                    |c| c.appearance.font_size = (c.appearance.font_size - 1.0).max(6.0),
                    |c| c.appearance.font_size = (c.appearance.font_size + 1.0).min(72.0),
                ),
            ))
            .child(Self::row("Font", "Set in config.toml (free text)", div().text_color(rgb(TEXT)).child(a.font.clone())))
            .child(Self::row(
                "Window opacity",
                "Background opacity, 0.3 – 1.0",
                self.stepper(
                    "opacity",
                    format!("{:.0}%", a.opacity * 100.0),
                    cx,
                    |c| c.appearance.opacity = ((c.appearance.opacity - 0.05).max(0.3) * 100.0).round() / 100.0,
                    |c| c.appearance.opacity = ((c.appearance.opacity + 0.05).min(1.0) * 100.0).round() / 100.0,
                ),
            ))
            .child(Self::row(
                "Cursor",
                "Cursor shape",
                self.choice(
                    "cursor",
                    a.cursor,
                    &[(CursorShape::Block, "Block"), (CursorShape::Beam, "Beam"), (CursorShape::Underline, "Underline")],
                    cx,
                    |c, v| c.appearance.cursor = v,
                ),
            ))
            .child(Self::row(
                "Blinking cursor",
                "",
                self.choice("blink", a.cursor_blink, &[(true, "On"), (false, "Off")], cx, |c, v| {
                    c.appearance.cursor_blink = v
                }),
            ))
            .child(Self::row(
                "Tabs location",
                "Where the tab bar is shown",
                self.choice(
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
                ),
            ))
            .child(Self::row(
                "Bell",
                "Terminal bell",
                self.choice(
                    "bell",
                    t.bell,
                    &[(Bell::Off, "Off"), (Bell::Visual, "Visual"), (Bell::Audible, "Audible")],
                    cx,
                    |c, v| c.terminal.bell = v,
                ),
            ))
            .child(Self::row(
                "Copy on select",
                "",
                self.choice("cos", t.copy_on_select, &[(true, "On"), (false, "Off")], cx, |c, v| {
                    c.terminal.copy_on_select = v
                }),
            ))
            .child(Self::row(
                "Scrollback",
                "Lines kept per terminal",
                self.stepper(
                    "scrollback",
                    t.scrollback_lines.to_string(),
                    cx,
                    |c| c.terminal.scrollback_lines = c.terminal.scrollback_lines.saturating_sub(5000).max(1000),
                    |c| c.terminal.scrollback_lines = (c.terminal.scrollback_lines + 5000).min(1_000_000),
                ),
            ))
    }

    fn color_schemes(&self, cx: &mut Context<Self>) -> Div {
        let a = &self.config.appearance;
        let dark = a.color_scheme_mode != ColorSchemeMode::Light;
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
                    .border_color(rgb(if selected { ACCENT } else { s.background.to_u32() }))
                    .cursor_pointer()
                    .child(div().text_color(rgb(s.foreground.to_u32())).child(s.name.clone()))
                    .child(Self::swatches(&s, 10.0))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let name = name.clone();
                        this.edit(cx, move |c| {
                            if c.appearance.color_scheme_mode == ColorSchemeMode::Light {
                                c.appearance.light_color_scheme = name;
                            } else {
                                c.appearance.color_scheme = name;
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
                    .child(div().text_color(rgb(preview.colors[4].to_u32())).child("src/"))
                    .child(div().text_color(rgb(preview.colors[2].to_u32())).child("build.sh*"))
                    .child(div().text_color(rgb(preview.colors[6].to_u32())).child("link@"))
                    .child(div().text_color(rgb(preview.colors[1].to_u32())).child("error.log"))
                    .child(div().text_color(rgb(preview.colors[3].to_u32())).child("notes.md")),
            )
            .child(Self::swatches(&preview, 18.0));

        div()
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .child(Self::row(
                "Mode",
                "Which scheme the list below edits",
                self.choice(
                    "mode",
                    a.color_scheme_mode,
                    &[(ColorSchemeMode::Dark, "Dark"), (ColorSchemeMode::Light, "Light"), (ColorSchemeMode::Auto, "Follow OS")],
                    cx,
                    |c, v| c.appearance.color_scheme_mode = v,
                ),
            ))
            .child(sample)
            .child(list)
    }

    fn describe(p: &Profile) -> String {
        match &p.kind {
            ProfileKind::Local(o) if o.command.is_empty() => "login shell".into(),
            ProfileKind::Local(o) => std::iter::once(o.command.clone()).chain(o.args.iter().cloned()).collect::<Vec<_>>().join(" "),
            ProfileKind::Ssh(o) => format!("{}@{}:{}{}", o.user, o.host, o.port, if o.agent_forward { " · agent fwd" } else { "" }),
            ProfileKind::Serial(o) => format!("{} @ {} baud", o.port, o.baudrate),
            ProfileKind::Telnet(o) => format!("{}:{}", o.host, o.port),
        }
    }

    fn profiles(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut out = div().id("profiles").flex().flex_col().gap_2().size_full().overflow_y_scroll();
        let default_id = self.config.default_profile().id;
        let mut groups: Vec<(Option<String>, String)> = vec![(None, "Ungrouped".into())];
        groups.extend(self.config.groups.iter().map(|g| (Some(g.id.clone()), g.name.clone())));
        let mut idx = 0usize;
        for (gid, gname) in groups {
            let ps = self.config.profiles_in_group(gid.as_deref());
            if ps.is_empty() {
                continue;
            }
            out = out.child(div().mt_2().text_xs().text_color(rgb(DIM)).child(gname.to_uppercase()));
            for p in ps {
                idx += 1;
                let is_default = p.id == default_id;
                let id = p.id.clone();
                let badge = p.type_name().to_uppercase();
                out = out.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px_4()
                        .py_2()
                        .bg(rgb(PANEL))
                        .rounded_md()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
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
                                        .text_color(rgb(TEXT))
                                        .child(badge),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .child(div().text_color(rgb(TEXT)).child(p.name.clone()))
                                        .child(div().text_xs().text_color(rgb(DIM)).child(Self::describe(p))),
                                ),
                        )
                        .child(self.button(
                            ("default", idx),
                            if is_default { "Default" } else { "Make default" },
                            is_default,
                            cx,
                            move |t, cx| {
                                let id = id.clone();
                                t.edit(cx, move |c| c.default_profile = Some(id))
                            },
                        )),
                );
            }
        }
        out
    }

    fn hotkeys(&self) -> Stateful<Div> {
        let km = self.config.keymap(purrminal_keymap::Platform::current());
        let conflicts = km.conflicts();
        let mut out = div().id("hotkeys").flex().flex_col().gap_1().size_full().overflow_y_scroll();
        for (id, desc) in purrminal_keymap::ACTIONS.iter() {
            let seqs = km.get(id);
            let overridden = self.config.hotkeys.contains_key(*id);
            let conflicted = conflicts.iter().any(|c| match c {
                purrminal_keymap::Conflict::Duplicate { actions, .. } => actions.iter().any(|a| a == id),
                purrminal_keymap::Conflict::Prefix { prefix_action, longer_action, .. } => prefix_action == id || longer_action == id,
            });
            let mut keys = div().flex().gap_1();
            if seqs.is_empty() {
                keys = keys.child(div().text_xs().text_color(rgb(DIM)).child("—"));
            }
            for s in seqs {
                keys = keys.child(
                    div()
                        .px_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(if conflicted { ERR } else { 0x44444f }))
                        .bg(rgb(ROW))
                        .text_xs()
                        .text_color(rgb(TEXT))
                        .child(s.to_string()),
                );
            }
            out = out.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_1()
                    .bg(rgb(PANEL))
                    .rounded_sm()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(div().text_color(rgb(TEXT)).child(*desc))
                            .when(overridden, |d| d.child(div().text_xs().text_color(rgb(ACCENT)).child("custom"))),
                    )
                    .child(keys),
            );
        }
        out
    }

    fn problems(&self) -> Div {
        let issues = self.config.validate();
        let mut out = div().flex().flex_col().gap_1();
        if issues.is_empty() {
            return out.child(div().text_color(rgb(DIM)).child("No problems found in the configuration."));
        }
        for i in issues {
            out = out.child(
                div()
                    .flex()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .bg(rgb(PANEL))
                    .rounded_sm()
                    .child(
                        div()
                            .text_color(rgb(if i.severity == Severity::Error { ERR } else { WARN }))
                            .child(if i.severity == Severity::Error { "error" } else { "warning" }),
                    )
                    .child(div().text_color(rgb(DIM)).child(i.path.clone()))
                    .child(div().text_color(rgb(TEXT)).child(i.message.clone())),
            );
        }
        out
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let problem_count = self.config.validate().len();
        let mut nav = div().flex().flex_col().gap_1().w(px(210.)).p_3().bg(rgb(PANEL));
        nav = nav.child(div().text_lg().text_color(rgb(TEXT)).mb_3().child("Settings"));
        for s in Section::ALL {
            let active = s == self.section;
            let label = if s == Section::Problems && problem_count > 0 {
                format!("{} ({problem_count})", s.label())
            } else {
                s.label().to_string()
            };
            nav = nav.child(
                div()
                    .id(SharedString::from(format!("nav-{:?}", s)))
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(rgb(if active { 0xffffff } else { DIM }))
                    .when(active, |d| d.bg(rgb(0x24364d)))
                    .hover(|d| d.bg(rgb(ROW)))
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_section(s, cx))),
            );
        }
        nav = nav.child(div().flex_1()).child(
            self.button("save", if self.dirty { "Save changes" } else { "Saved" }, self.dirty, cx, |t, cx| t.save(cx)),
        );
        if let Some(st) = &self.status {
            nav = nav.child(div().mt_2().text_xs().text_color(rgb(DIM)).child(st.clone()));
        }

        let body: AnyElement = match self.section {
            Section::Appearance => self.appearance(cx).into_any_element(),
            Section::ColorScheme => self.color_schemes(cx).into_any_element(),
            Section::Profiles => self.profiles(cx).into_any_element(),
            Section::Hotkeys => self.hotkeys().into_any_element(),
            Section::Problems => self.problems().into_any_element(),
        };

        div()
            .flex()
            .size_full()
            .bg(rgb(BG))
            .text_sm()
            .font_family("Noto Sans CJK SC")
            .child(nav)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .p_4()
                    .gap_3()
                    .child(div().text_xl().text_color(rgb(TEXT)).child(self.section.label()))
                    .child(div().flex_1().min_h_0().flex().flex_col().child(body)),
            )
    }
}
