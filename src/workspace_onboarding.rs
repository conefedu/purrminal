//! First-run setup: a four-step overlay (theme → type → import Tabby → ready).
//! Opens on the first launch for a config path (no file yet), from Settings →
//! About → "Run first-run setup", or with `PURRMINAL_ONBOARDING=1`
//! (`=0` disables it, for scripted checks). Every choice applies live; Finish
//! saves, Skip keeps the session as is without writing the file.
use super::*;
use crate::design::components::*;
use crate::design::tokens::{Cuts, UiTheme, cut, elevation, motion, typ};
use crate::design::{mark, motion_enabled, preview, theme, tk};
use std::path::PathBuf;

pub(super) const ONBOARDING_ENV: &str = "PURRMINAL_ONBOARDING";

pub(super) const STEPS: [(&str, &str); 4] = [
    ("Theme", "Pick an interface theme"),
    ("Type", "Choose a terminal font"),
    ("Import", "Bring your Tabby profiles"),
    ("Ready", "Review and finish"),
];

/// Whether to open setup at launch: env `1` forces, `0` disables, else first run.
pub(super) fn wanted(env: Option<&str>, first_run: bool) -> bool {
    match env.map(str::trim) {
        Some("1") | Some("true") | Some("yes") => true,
        Some("0") | Some("false") | Some("no") => false,
        _ => first_run,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ImportState {
    Idle,
    Found(PathBuf),
    Choosing,
    Imported { path: PathBuf, profiles: usize, warnings: usize, skipped: usize },
    Failed(String),
}

pub(super) struct Onboarding {
    pub step: usize,
    pub import: ImportState,
    fonts: Option<Vec<String>>,
    /// Bumped on open so the entrance animation replays.
    generation: u64,
}

impl Onboarding {
    pub fn new(generation: u64) -> Self {
        let import = match purrminal_config::tabby_config_path() {
            Some(p) if p.is_file() => ImportState::Found(p),
            _ => ImportState::Idle,
        };
        Self { step: 0, import, fonts: None, generation }
    }
}

/// Keep the theme, type and language picked in setup when a Tabby import
/// replaces the rest of the configuration.
pub(super) fn merge_import(current: &Config, mut imported: Config) -> Config {
    let a = &current.appearance;
    imported.appearance.ui_theme = a.ui_theme.clone();
    imported.appearance.font = a.font.clone();
    imported.appearance.font_size = a.font_size;
    imported.appearance.language = a.language.clone();
    imported.appearance.reduced_motion = a.reduced_motion;
    imported
}

impl Workspace {
    pub(super) fn open_onboarding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(feature = "settings-ui")]
        self.dismiss_settings();
        self.close_gallery(window, cx);
        self.home = false;
        self.onboarding_generation = self.onboarding_generation.wrapping_add(1);
        self.onboarding = Some(Onboarding::new(self.onboarding_generation));
        cx.notify();
    }

    fn close_onboarding(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.onboarding.take().is_none() {
            return;
        }
        let locale = Locale::for_config(&self.config);
        if save && self.config_file.save_blocker().is_none() && let Err(e) = self.config_file.save(&self.config) {
            log::warn!("could not save first-run setup: {e:?}");
            self.toast(locale.text("Setup applied for this session"), Some(locale.text("The settings file could not be written.").into()),
                ToastTone::Warning, cx);
        } else if save {
            self.toast(locale.text("Setup saved"), Some(locale.text("Open Settings any time with Ctrl+,").into()), ToastTone::Success, cx);
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    fn onboarding_edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Config)) {
        let mut config = self.config.clone();
        f(&mut config);
        self.apply_config(config, cx);
        cx.notify();
    }

    fn onboarding_step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ob) = &mut self.onboarding else { return; };
        let next = ob.step as isize + delta;
        if next >= STEPS.len() as isize {
            return self.close_onboarding(true, window, cx);
        }
        ob.step = next.clamp(0, STEPS.len() as isize - 1) as usize;
        cx.notify();
    }

    fn onboarding_pick_theme(&mut self, t: UiTheme, cx: &mut Context<Self>) {
        self.onboarding_edit(cx, |c| c.appearance.ui_theme = Some(t.name().to_ascii_lowercase()));
    }

    fn onboarding_import(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let state = match purrminal_config::import::import_tabby_file(&path) {
            Ok(report) => {
                let merged = merge_import(&self.config, report.config);
                let profiles = merged.profiles.len();
                self.apply_config(merged, cx);
                ImportState::Imported { path, profiles, warnings: report.warnings.len(), skipped: report.skipped_profiles.len() }
            }
            Err(e) => ImportState::Failed(e.to_string()),
        };
        if let Some(ob) = &mut self.onboarding {
            ob.import = state;
        }
        cx.notify();
    }

    fn onboarding_choose_file(&mut self, cx: &mut Context<Self>) {
        let Some(ob) = &mut self.onboarding else { return; };
        if ob.import == ImportState::Choosing { return; }
        let previous = std::mem::replace(&mut ob.import, ImportState::Choosing);
        let selected = cx.prompt_for_paths(PathPromptOptions {
            files: true, directories: false, multiple: false,
            prompt: Some(Locale::for_config(&self.config).text("Choose a Tabby YAML configuration").into()),
        });
        cx.spawn(async move |weak, cx| {
            let result = selected.await;
            let _ = weak.update(cx, |ws, cx| {
                match result {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => ws.onboarding_import(paths[0].clone(), cx),
                    _ => if let Some(ob) = &mut ws.onboarding { ob.import = previous; cx.notify(); },
                }
            });
        }).detach();
        cx.notify();
    }

    /// Keys while setup is open. Everything is consumed so nothing reaches the PTY.
    pub(super) fn on_onboarding_key(&mut self, key: &str, m: Modifiers, held: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.onboarding.is_none() {
            return false;
        }
        if held || m.control || m.alt || m.platform {
            return true;
        }
        let step = self.onboarding.as_ref().map_or(0, |o| o.step);
        match key {
            "escape" => self.close_onboarding(false, window, cx),
            "enter" | "right" => self.onboarding_step(1, window, cx),
            "left" | "backspace" => self.onboarding_step(-1, window, cx),
            "1" | "2" | "3" | "4" if step == 0 => {
                let i = key.parse::<usize>().unwrap_or(1) - 1;
                self.onboarding_pick_theme(UiTheme::ALL[i], cx);
            }
            "i" if step == 2 => {
                if let Some(ImportState::Found(path)) = self.onboarding.as_ref().map(|o| o.import.clone()) {
                    self.onboarding_import(path, cx);
                }
            }
            "o" if step == 2 => self.onboarding_choose_file(cx),
            "-" if step == 1 => self.onboarding_edit(cx, |c| c.appearance.font_size = purrminal_config::step_font_size(c.appearance.font_size, -1)),
            "=" | "+" if step == 1 => self.onboarding_edit(cx, |c| c.appearance.font_size = purrminal_config::step_font_size(c.appearance.font_size, 1)),
            _ => {}
        }
        true
    }

    fn onboarding_theme_card(&self, i: usize, t: UiTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = tk().c;
        let tc = t.tokens().c;
        let on = theme() == t;
        div()
            .id(SharedString::from(format!("onboard-theme-{}", t.name().to_lowercase())))
            .relative()
            .w(px(214.))
            .flex()
            .flex_col()
            .cursor_pointer()
            .bg(rgb(if on { c.accent_wash } else { c.surface }))
            .hover(move |s| s.bg(rgb(if on { c.accent_wash } else { c.hover })))
            .child(
                div().m(px(6.)).h(px(78.)).bg(rgb(tc.canvas)).border_1().border_color(rgb(tc.line)).flex().flex_col()
                    .child(div().h(px(12.)).flex().bg(rgb(tc.chrome))
                        .child(div().w(px(54.)).h_full().bg(rgb(tc.raised)).border_b_2().border_color(rgb(tc.accent)))
                        .child(div().w(px(40.)).h_full()))
                    .child(div().flex_1().flex().gap(px(5.)).p(px(6.))
                        .child(div().w(px(46.)).h_full().bg(rgb(tc.surface)).border_1().border_color(rgb(tc.line))
                            .p(px(4.)).flex().flex_col().gap(px(3.))
                            .child(div().w(px(26.)).h(px(3.)).bg(rgb(tc.accent)))
                            .child(div().w(px(20.)).h(px(3.)).bg(rgb(tc.text_faint)))
                            .child(div().w(px(30.)).h(px(3.)).bg(rgb(tc.text_faint))))
                        .child(div().flex_1().h_full().bg(rgb(tc.raised)).border_1().border_color(rgb(tc.line))
                            .p(px(5.)).flex().flex_col().gap(px(4.))
                            .child(div().w(px(70.)).h(px(4.)).bg(rgb(tc.text)))
                            .child(div().w(px(44.)).h(px(4.)).bg(rgb(tc.signal)))
                            .child(div().w(px(90.)).h(px(4.)).bg(rgb(tc.text_muted)))))
                    .child(div().h(px(8.)).bg(rgb(tc.chrome)).flex().justify_end()
                        .child(div().w(px(24.)).h_full().bg(rgb(tc.success))))
            )
            .child(div().px(px(10.)).pb(px(8.)).flex().items_center().justify_between()
                .child(div().flex().items_center().gap(px(8.))
                    .child(kbd((i + 1).to_string()))
                    .child(text_style(div(), typ::TITLE).text_color(rgb(c.text)).child(t.name())))
                .child(text_style(div(), typ::MICRO).text_color(rgb(if on { c.accent } else { c.text_faint }))
                    .child(format!("{} · {}", t.code(), if t.is_dark() { "DARK" } else { "LIGHT" }))))
            .child(chamfer(Cuts::diagonal(cut::MD), Some(c.raised), Some(if on { c.accent } else { c.line }), Some(c.line_strong)))
            .on_click(cx.listener(move |this, _, _, cx| this.onboarding_pick_theme(t, cx)))
    }

    fn onboarding_body(&mut self, step: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let c = tk().c;
        let locale = Locale::for_config(&self.config);
        let tr = |s: &'static str| locale.text(s).to_owned();
        match step {
            0 => div().flex().flex_col().gap(px(14.))
                .child(text_style(div(), typ::SMALL).text_color(rgb(c.text_muted))
                    .child(tr("Interface chrome only: panels, tabs and status. Terminal colors follow the scheme.")))
                .child(div().flex().flex_wrap().gap(px(12.))
                    .children(UiTheme::ALL.into_iter().enumerate().map(|(i, t)| self.onboarding_theme_card(i, t, cx))))
                .into_any_element(),
            1 => {
                let fonts = {
                    let ob = self.onboarding.as_mut().expect("open");
                    ob.fonts.get_or_insert_with(|| preview::mono_font_names(window.text_system().all_font_names())).clone()
                };
                let a = self.config.appearance.clone();
                let scheme = self.config.color_scheme_for(None, a.terminal_palette_uses_dark_slot());
                let mut chips = div().flex().flex_wrap().gap(px(6.));
                let mut list = fonts.clone();
                if !list.iter().any(|f| f.eq_ignore_ascii_case(&a.font)) { list.insert(0, a.font.clone()); }
                for (i, name) in list.into_iter().take(8).enumerate() {
                    let on = name.eq_ignore_ascii_case(&a.font);
                    let pick = name.clone();
                    chips = chips.child(div().id(("onboard-font", i)).h(px(28.)).px(px(10.)).flex().items_center()
                        .cursor_pointer()
                        .bg(rgb(if on { c.accent_wash } else { c.sunken }))
                        .border_1().border_color(rgb(if on { c.accent } else { c.line }))
                        .hover(move |s| s.border_color(rgb(c.accent)))
                        .font_family(SharedString::from(name.clone())).text_size(px(13.)).text_color(rgb(c.text))
                        .child(name)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let pick = pick.clone();
                            this.onboarding_edit(cx, move |c| c.appearance.font = pick);
                        })));
                }
                let size = a.effective_font_size();
                let stepper = div().flex().items_center().gap(px(10.))
                    .child(text_style(div(), typ::LABEL).text_color(rgb(c.text_faint)).child(caps(tr("Size"))))
                    .child(button("onboard-size-dec", "−", ButtonKind::Secondary).size(ButtonSize::Small).on(c.raised).build()
                        .on_click(cx.listener(|this, _, _, cx| this.onboarding_edit(cx, |c| c.appearance.font_size = purrminal_config::step_font_size(c.appearance.font_size, -1)))))
                    .child(div().w(px(56.)).flex().justify_center().font_family(typ::MONO_FONT).text_color(rgb(c.text)).child(format!("{size} pt")))
                    .child(button("onboard-size-inc", "+", ButtonKind::Secondary).size(ButtonSize::Small).on(c.raised).build()
                        .on_click(cx.listener(|this, _, _, cx| this.onboarding_edit(cx, |c| c.appearance.font_size = purrminal_config::step_font_size(c.appearance.font_size, 1)))));
                div().flex().flex_col().gap(px(12.))
                    .child(chips)
                    .child(stepper)
                    .child(preview::window_mock(&a, &scheme, 128.))
                    .into_any_element()
            }
            2 => {
                let import = self.onboarding.as_ref().map(|o| o.import.clone()).unwrap_or(ImportState::Idle);
                let status: AnyElement = match &import {
                    ImportState::Idle => text_style(div(), typ::SMALL).text_color(rgb(c.text_muted))
                        .child(tr("No Tabby configuration was found in the usual place.")).into_any_element(),
                    ImportState::Found(p) => div().flex().flex_col().gap(px(4.))
                        .child(text_style(div(), typ::SMALL).text_color(rgb(c.text_muted)).child(tr("Found a Tabby configuration:")))
                        .child(text_style(div(), typ::SMALL).font_family(typ::MONO_FONT).text_color(rgb(c.text)).child(p.display().to_string()))
                        .into_any_element(),
                    ImportState::Choosing => text_style(div(), typ::SMALL).text_color(rgb(c.text_muted))
                        .child(tr("Waiting for file...")).into_any_element(),
                    ImportState::Imported { path, profiles, warnings, skipped } => div().flex().flex_col().gap(px(8.))
                        .child(div().flex().items_center().gap(px(8.)).child(badge("OK", Tone::Success))
                            .child(text_style(div(), typ::SMALL).font_family(typ::MONO_FONT).text_color(rgb(c.text)).child(path.display().to_string())))
                        .child(div().flex().gap(px(18.))
                            .child(readout("Profiles", profiles.to_string()))
                            .child(readout("Warnings", warnings.to_string()))
                            .child(readout("Skipped", skipped.to_string())))
                        .into_any_element(),
                    ImportState::Failed(e) => div().flex().items_start().gap(px(8.)).child(badge("ERR", Tone::Danger))
                        .child(text_style(div(), typ::SMALL).whitespace_normal().text_color(rgb(c.danger)).child(e.clone()))
                        .into_any_element(),
                };
                let found = match &import { ImportState::Found(p) => Some(p.clone()), _ => None };
                div().flex().flex_col().gap(px(14.))
                    .child(text_style(div(), typ::SMALL).whitespace_normal().text_color(rgb(c.text_muted)).child(tr(
                        "Profiles, groups, hotkeys and the color scheme come across. Passwords stay in Tabby; nothing connects.")))
                    .child(panel(Cuts::diagonal(cut::SM), c.sunken, c.raised, elevation::FLAT).p(px(14.)).child(status))
                    .child(div().flex().gap(px(8.))
                        .when_some(found, |d, path| d.child(button("onboard-import", tr("Import Tabby config"), ButtonKind::Primary).on(c.raised).shortcut("I").build()
                            .on_click(cx.listener(move |this, _, _, cx| this.onboarding_import(path.clone(), cx)))))
                        .child(button("onboard-choose", tr("Choose YAML"), ButtonKind::Secondary).on(c.raised).shortcut("O").build()
                            .on_click(cx.listener(|this, _, _, cx| this.onboarding_choose_file(cx)))))
                    .into_any_element()
            }
            _ => {
                let a = &self.config.appearance;
                let t = theme();
                div().flex().flex_col().gap(px(16.))
                    .child(div().flex().items_center().gap(px(18.))
                        .child(mark::hero("onboard-hero", 72.))
                        .child(div().flex().flex_col().gap(px(4.))
                            .child(text_style(div(), typ::HEADING).text_color(rgb(c.text)).child(tr("You're set.")))
                            .child(text_style(div(), typ::SMALL).text_color(rgb(c.text_muted)).child(tr("Finish saves these choices to your settings file.")))))
                    .child(panel(Cuts::diagonal(cut::SM), c.sunken, c.raised, elevation::FLAT).p(px(14.)).flex().flex_wrap().gap_x(px(24.)).gap_y(px(10.))
                        .child(readout("Theme", format!("{} {}", t.code(), t.name())))
                        .child(readout("Font", format!("{} {}", a.font, a.effective_font_size())))
                        .child(readout("Profiles", self.config.profiles.len().to_string()))
                        .child(readout("Motion", if motion_enabled() { "live" } else { "reduced" })))
                    .child(div().flex().flex_wrap().items_center().gap(px(8.)).text_color(rgb(c.text_faint))
                        .child(keys("Ctrl+,")).child(text_style(div(), typ::SMALL).child(tr("Settings")))
                        .child(keys("Ctrl+Shift+H")).child(text_style(div(), typ::SMALL).child(tr("Home")))
                        .child(keys("Ctrl+Shift+P")).child(text_style(div(), typ::SMALL).child(tr("Command deck"))))
                    .into_any_element()
            }
        }
    }

    pub(super) fn render_onboarding(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (step, generation) = self.onboarding.as_ref().map(|o| (o.step, o.generation))?;
        let c = tk().c;
        let locale = Locale::for_config(&self.config);
        let tr = |s: &'static str| locale.text(s).to_owned();
        let body = self.onboarding_body(step, window, cx);
        let mut steps = div().flex().flex_col().gap(px(4.));
        for (i, (name, detail)) in STEPS.iter().enumerate() {
            let state = if i < step { "done" } else if i == step { "now" } else { "next" };
            steps = steps.child(div().id(("onboard-step", i)).relative().flex().items_center().gap(px(10.)).h(px(44.)).px(px(10.))
                .when(i == step, |d| d.bg(rgb(c.accent_wash)))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| { if let Some(o) = &mut this.onboarding { o.step = i; cx.notify(); } }))
                .child(div().w(px(22.)).h(px(22.)).flex().items_center().justify_center()
                    .border_1().border_color(rgb(if state == "next" { c.line_strong } else { c.accent }))
                    .bg(rgb(if state == "done" { c.accent } else { c.raised }))
                    .child(text_style(div(), typ::MICRO).text_color(rgb(if state == "done" { c.on_accent } else if state == "now" { c.accent } else { c.text_faint }))
                        .child(format!("{:02}", i + 1))))
                .child(div().flex().flex_col()
                    .child(text_style(div(), typ::BODY).text_color(rgb(if state == "next" { c.text_muted } else { c.text })).child(tr(name)))
                    .child(text_style(div(), typ::SMALL).text_color(rgb(c.text_faint)).child(tr(detail))))
                .when(i == step, |d| d.child(div().absolute().left_0().top(px(8.)).bottom(px(8.)).w(px(2.)).bg(rgb(c.accent)))));
        }
        let progress = (step + 1) as f32 / STEPS.len() as f32;
        let last = step + 1 == STEPS.len();
        let rail = div().w(px(238.)).flex_shrink_0().flex().flex_col().gap(px(16.)).p(px(18.)).bg(rgb(c.chrome))
            .border_r_1().border_color(rgb(c.line))
            .child(div().flex().items_center().gap(px(10.))
                .child(mark::glyph(26.))
                .child(div().flex().flex_col()
                    .child(text_style(div(), typ::TITLE).text_color(rgb(c.text)).child("Purrminal"))
                    .child(text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child(caps(tr("First-run setup"))))))
            .child(steps)
            .child(div().flex_1())
            .child(div().flex().flex_col().gap(px(6.))
                .child(div().flex().justify_between()
                    .child(text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child("PROGRESS"))
                    .child(text_style(div(), typ::MICRO).text_color(rgb(c.accent)).child(format!("{}/{}", step + 1, STEPS.len()))))
                .child(meter(progress, 16, Tone::Accent)));
        let (name, detail) = STEPS[step];
        let content = animated(
            div().flex_1().min_h_0().flex().flex_col().gap(px(14.)).child(body),
            ElementId::NamedInteger("onboard-content".into(), (generation << 8) | step as u64),
            Animation::new(motion::BASE),
            1.,
            |el, t| {
                let e = crate::design::tokens::easing::enter(t);
                el.opacity(e).ml(px(14. * (1. - e)))
            },
        );
        let main = div().flex_1().min_w_0().flex().flex_col().p(px(24.)).gap(px(16.))
            .child(div().flex().flex_col().gap(px(4.))
                .child(div().flex().items_center().gap(px(8.))
                    .child(text_style(div(), typ::MICRO).text_color(rgb(c.accent)).child(format!("STEP {:02}", step + 1)))
                    .child(slash(c.line_strong, 10.))
                    .child(text_style(div(), typ::MICRO).text_color(rgb(c.text_faint)).child(caps(tr(name)))))
                .child(text_style(div(), typ::HEADING).text_color(rgb(c.text)).child(tr(detail))))
            .child(content)
            .child(div().flex().items_center().justify_between().pt(px(12.)).border_t_1().border_color(rgb(c.line))
                .child(button("onboard-skip", tr("Skip setup"), ButtonKind::Ghost).on(c.raised).shortcut("ESC").build()
                    .on_click(cx.listener(|this, _, window, cx| this.close_onboarding(false, window, cx))))
                .child(div().flex().gap(px(8.))
                    .when(step > 0, |d| d.child(button("onboard-back", tr("Back"), ButtonKind::Secondary).on(c.raised).shortcut("←").build()
                        .on_click(cx.listener(|this, _, window, cx| this.onboarding_step(-1, window, cx)))))
                    .child(button("onboard-next", tr(if last { "Finish" } else { "Next" }), ButtonKind::Primary).on(c.raised).shortcut("ENTER").build()
                        .on_click(cx.listener(|this, _, window, cx| this.onboarding_step(1, window, cx))))));
        let modal = panel(Cuts::diagonal(cut::LG), c.raised, c.scrim, elevation::MODAL)
            .w(px(860.))
            .max_w(relative(0.96))
            .h(px(540.))
            .max_h(relative(0.94))
            .flex()
            .flex_row()
            .overflow_hidden()
            .child(rail)
            .child(main);
        let modal = animated(
            modal,
            ElementId::NamedInteger("onboard-modal".into(), generation),
            Animation::new(motion::SLOW),
            1.,
            |el, t| {
                let e = crate::design::tokens::easing::enter(t);
                el.opacity(e).mt(px(18. * (1. - e)))
            },
        );
        Some(div().id("onboarding").absolute().inset_0().flex().items_center().justify_center()
            .bg(rgba(crate::design::tokens::alpha(c.scrim, 0.78)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(modal)
            .into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::{merge_import, wanted};
    use purrminal_config::Config;

    #[test]
    fn env_overrides_first_run_detection() {
        assert!(wanted(None, true));
        assert!(!wanted(None, false));
        assert!(wanted(Some("1"), false));
        assert!(!wanted(Some("0"), true));
        assert!(wanted(Some("maybe"), true));
    }

    #[test]
    fn import_keeps_setup_choices() {
        let mut current = Config::default();
        current.appearance.ui_theme = Some("ember".into());
        current.appearance.font = "Fira Code".into();
        current.appearance.font_size = 16.0;
        let mut imported = Config::default();
        imported.appearance.font = "Tabby Mono".into();
        imported.appearance.color_scheme = "Imported".into();
        let merged = merge_import(&current, imported);
        assert_eq!(merged.appearance.ui_theme.as_deref(), Some("ember"));
        assert_eq!(merged.appearance.font, "Fira Code");
        assert_eq!(merged.appearance.font_size, 16.0);
        assert_eq!(merged.appearance.color_scheme, "Imported");
    }
}
