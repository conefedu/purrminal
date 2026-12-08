//! Installed-family chooser adapted from the retained design branch. Browsing
//! never edits live configuration; only explicit acceptance does so.
use super::*;

const PAGE: usize = 7;

// A name is a ranking hint, not a claim about font metrics. Families without
// an obvious monospace name stay reachable.
fn likely_mono(name: &str) -> bool {
    name.contains("等宽") || name.contains("等寬") ||
        name.split(|c: char| !c.is_alphanumeric()).any(|w| matches!(w,
            "mono" | "monospace" | "monospaced" | "code" | "courier" | "consolas" |
            "terminal" | "hack" | "iosevka" | "menlo" | "monaco" | "inconsolata" |
            "fixed" | "fixedsys" | "sfmono"))
}

pub(super) struct Catalog(Vec<String>);

impl Catalog {
    fn new(names: Vec<String>) -> Self {
        let mut keyed: Vec<_> = names.into_iter().filter_map(|raw| {
            let name = raw.trim();
            if name.is_empty() || name.starts_with(['.', '@']) || name.chars().any(char::is_control) {
                return None;
            }
            let key = name.to_lowercase();
            Some((!likely_mono(&key), key, name.to_owned()))
        }).collect();
        // Choose the same spelling even if the OS returns aliases out of order.
        keyed.sort_unstable();
        keyed.dedup_by(|a, b| a.1 == b.1);
        Self(keyed.into_iter().map(|(_, _, name)| name).collect())
    }

    fn open(&self, current: &str) -> Picker {
        // Keep the exact configured alias even if not currently installed.
        let key = current.to_lowercase();
        let mut names = Vec::with_capacity(self.0.len()+1);
        names.push(current.to_owned());
        names.extend(self.0.iter().filter(|name| name.to_lowercase() != key).cloned());
        Picker { names, selected: 0 }
    }
}

pub(super) struct Picker {
    names: Vec<String>, // row zero is the exact current value on open
    selected: usize,
}

impl Picker {
    fn select(&mut self, i: usize) { self.selected = i.min(self.names.len() - 1); }
    fn navigate(&mut self, key: &str) {
        let i = self.selected;
        self.select(match key {
            "up" => i.saturating_sub(1),
            "down" => i.saturating_add(1),
            "pageup" => i.saturating_sub(PAGE),
            "pagedown" => i.saturating_add(PAGE),
            "home" => 0,
            "end" => self.names.len() - 1,
            _ => return,
        });
    }
    fn page_start(&self) -> usize { self.selected / PAGE * PAGE }
    fn apply(&self, config: &mut Config) -> bool {
        let candidate = &self.names[self.selected];
        if candidate == &config.appearance.font { return false; }
        config.appearance.font.clone_from(candidate);
        true
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PickerKey<'a> {
    CycleFocus(usize),
    Close { apply: bool },
    Navigate(&'a str),
    Consume,
}

fn picker_key(key: &str, shift: bool, held: bool, cancel_focused: bool) -> Option<PickerKey<'_>> {
    use PickerKey::*;
    match key {
        "tab" => Some(if held { Consume } else { CycleFocus(if shift { 2 } else { 1 }) }),
        _ if shift => None,
        "escape" | "enter" | "space" => Some(if held { Consume } else {
            Close { apply: key != "escape" && !cancel_focused }
        }),
        "up" | "down" | "home" | "end" | "pageup" | "pagedown" => Some(Navigate(key)),
        _ => None,
    }
}

impl SettingsView {
    pub(super) fn open_font_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let catalog = self.font_catalog.get_or_init(|| Catalog::new(window.text_system().all_font_names()));
        self.font_picker = Some(catalog.open(&self.config.appearance.font));
        self.font_scroll = ScrollHandle::new();
        window.focus(&self.font_focus);
        cx.notify();
    }
    fn close_font_picker(&mut self, apply: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = self.font_picker.take() && apply && picker.apply(&mut self.config) {
            self.config_changed(cx);
        }
        window.focus(&self.font_focus);
        self.reveal_control = true;
        cx.notify();
    }

    pub(crate) fn on_font_picker_key(&mut self, key: &str, shift: bool, held: bool,
        window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(picker) = self.font_picker.as_mut() else { return false; };
        match picker_key(key, shift, held, self.font_cancel_focus.is_focused(window)) {
            Some(PickerKey::CycleFocus(step)) => {
                let handles = [&self.font_focus, &self.font_apply_focus, &self.font_cancel_focus];
                let i = handles.iter().position(|h| h.is_focused(window)).unwrap_or(0);
                window.focus(handles[(i + step) % handles.len()]);
            }
            Some(PickerKey::Close { apply }) => self.close_font_picker(apply, window, cx),
            Some(PickerKey::Navigate(key)) => {
                picker.navigate(key);
                window.focus(&self.font_focus);
                self.reveal_control = true;
            }
            Some(PickerKey::Consume) => return true,
            None => return false,
        }
        cx.notify();
        true
    }

    pub(super) fn font_launcher(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let controls = div().min_w_0().flex().flex_wrap().justify_end().items_center().gap_2()
            .child(div().truncate().min_w_0().text_color(rgb(TEXT())).child(self.config.appearance.font.clone()))
            .child(self.control_button(SettingsControl::Font, "choose-font", "Choose font", false, window, cx));
        self.row("Font", "Terminal font family", controls)
            .when(window.viewport_size().width < px(840.), |mut row| {
                row.style().align_items = Some(AlignItems::Stretch);
                row.flex_col().gap_2()
            })
    }

    pub(super) fn font_picker_view(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let picker = self.font_picker.as_ref().expect("only rendered while open");
        let selected = picker.selected;
        let start = picker.page_start();
        let family = picker.names[selected].clone();
        let list_focused = self.font_focus.is_focused(window);
        let mut rows = div().id("font-choice-rows").min_h_0().flex_1().overflow_y_scroll()
            .track_scroll(&self.font_scroll).flex().flex_col().gap_1();
        for (offset, name) in picker.names[start..].iter().take(PAGE).enumerate() {
            let i = start + offset;
            let shown = if name.is_empty() { self.tr("Configured default") } else { name };
            rows = rows.child(div().id(("font-choice", i)).min_w_0().flex_shrink_0()
                .flex().items_center().gap_2().px_2().py_1().border_1().rounded_sm()
                .bg(rgb(if selected == i { crate::design::tk().c.accent_wash } else { ROW() }))
                .border_color(rgb(if list_focused && i == selected { ACCENT() } else { crate::design::tk().c.line_strong }))
                .text_color(rgb(TEXT())).cursor_pointer().hover(|s| s.bg(rgb(crate::design::tk().c.pressed)))
                .child(div().min_w_0().truncate().child(shown.to_owned()))
                .when(i == 0, |row| row.child(div().text_xs().text_color(rgb(DIM())).child(self.tr("Current font"))))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    if let Some(picker) = &mut this.font_picker { picker.select(i); }
                    window.focus(&this.font_focus);
                    cx.notify();
                })));
        }
        if std::mem::take(&mut self.reveal_control) { self.font_scroll.scroll_to_item(selected - start); }
        let pages = picker.names.len().div_ceil(PAGE);
        let paging = div().flex().items_center().gap_2()
            .when(start > 0, |d| d.child(self.action_button("font-prev-page", "‹", false, cx, |this, win, cx| {
                this.on_font_picker_key("pageup", false, false, win, cx);
            })))
            .child(format!("{} / {}", start / PAGE + 1, pages))
            .when(start / PAGE+1 < pages, |d| d.child(self.action_button("font-next-page", "›", false, cx, |this, win, cx| {
                this.on_font_picker_key("pagedown", false, false, win, cx);
            })));
        let choice_button = |apply: bool, cx: &mut Context<Self>| {
            let (id, label, handle) = if apply { ("font-apply", "Use font", &self.font_apply_focus) }
                else { ("font-cancel", "Cancel", &self.font_cancel_focus) };
            self.button_style(id, label, apply).track_focus(handle)
                .when(handle.is_focused(window), |d| d.border_2().border_color(rgb(ACCENT())))
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    if !ev.is_keyboard() { this.close_font_picker(apply, window, cx); }
                }))
        };
        let scheme = self.config.color_scheme_for(None, self.config.appearance.terminal_palette_uses_dark_slot());
        div().size_full().min_h_0().min_w_0().p_3().flex().flex_col().gap_2().bg(rgb(BG()))
            .font_family("Noto Sans CJK SC").text_sm().text_color(rgb(TEXT()))
            .child(div().text_xl().child(self.tr("Choose font")))
            .child(div().text_xs().text_color(rgb(DIM())).child(self.tr(
                "Monospace suggestions first. Use ↑/↓ to preview, Enter to apply, Esc to cancel.")))
            .child(div().min_w_0().overflow_hidden().rounded_sm().px_2().py_1()
                .bg(rgb(scheme.background.to_u32())).text_color(rgb(scheme.foreground.to_u32()))
                .whitespace_nowrap().font_family(SharedString::from(family))
                .text_size(px(self.config.appearance.effective_font_size().clamp(9., 32.)))
                .child("0O 1Il  {} [] >=  $ ~/src  中文"))
            .child(div().flex_1().min_h_0().flex().flex_col().track_focus(&self.font_focus).child(rows))
            .child(div().flex().flex_wrap().items_center().justify_between().gap_2().child(paging)
                .child(div().flex().gap_2().child(choice_button(true, cx)).child(choice_button(false, cx))))
    }
}

#[cfg(test)]
mod tests {
    use super::{Catalog, Config, PAGE};

    #[test]
    fn picker_keys_can_preview_cancel_or_accept_without_treating_repeat_as_a_second_choice() {
        use super::{picker_key, PickerKey::*};
        for focus_cancel in [false, true] {
            assert_eq!(picker_key("escape", false, false, focus_cancel), Some(Close { apply: false }));
            for finish in ["enter", "space"] {
                assert_eq!(picker_key(finish, false, false, focus_cancel), Some(Close { apply: !focus_cancel }));
            }
            for once in ["enter", "space", "escape", "tab"] {
                assert_eq!(picker_key(once, false, true, focus_cancel), Some(Consume));
            }
            for nav in ["up", "down", "home", "end", "pageup", "pagedown"] {
                assert_eq!(picker_key(nav, false, true, focus_cancel), Some(Navigate(nav)));
            }
        }
        assert_eq!(picker_key("tab", true, false, false), Some(CycleFocus(2)));
        assert_eq!(picker_key("tab", false, false, false), Some(CycleFocus(1)));
        assert_eq!(picker_key("enter", true, false, false), None);
    }

    #[test]
    fn rank_suggestions_without_omitting_unrecognized_or_cjk_names() {
        let names = [".SystemUIFont", "@A Vertical Mono", "  ", "bad\nMono", "Arial", "Monotype Corsiva",
            "monOSpace", "Fira Code", "fira code", "等宽字体", "DejaVu Sans", "Encode Sans", " Hack "];
        let make = |xs: &[&str]| Catalog::new(xs.iter().map(|s| (*s).into()).collect()).0;
        let rows = make(&names);
        assert_eq!(rows, ["Fira Code", "Hack", "monOSpace", "等宽字体", "Arial", "DejaVu Sans", "Encode Sans", "Monotype Corsiva"]);
        assert_eq!(rows, make(&names.into_iter().rev().collect::<Vec<_>>()));
    }

    #[test]
    fn browsing_and_reselecting_current_preserve_config_accept_changes_only_font() {
        let catalog = Catalog::new(vec!["Fira Code".into(), "Menlo".into()]);
        for current in ["fIrA cOdE", "Missing Custom Family", ""] {
            let mut config = Config::default();
            config.appearance.font = current.into();
            let before = toml::to_string(&config).unwrap();
            let mut picker = catalog.open(current);
            assert_eq!(picker.names.iter().filter(|n| n.eq_ignore_ascii_case(current)).count(), 1);
            picker.navigate("end");
            drop(picker); // cancel after browsing
            let mut picker = catalog.open(current);
            assert!(!picker.apply(&mut config));
            assert_eq!(toml::to_string(&config).unwrap(), before);
            picker.navigate("end");
            assert!(picker.apply(&mut config));
            assert_eq!(config.appearance.font, "Menlo");
            config.appearance.font = current.into();
            assert_eq!(toml::to_string(&config).unwrap(), before);
        }
    }

    #[test]
    fn explicit_save_is_required_and_preserves_unrelated_appearance_fields() {
        use crate::config_file::{ConfigFile, SaveFailure};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "version = 1\n[appearance]\nfont = 'Original Alias'\nfont_size = 21.0\n";
        std::fs::write(&path, original).unwrap();
        let (mut config, file) = ConfigFile::load(Some(path.clone()));
        let mut picker = Catalog::new(vec!["Fira Code".into()]).open(&config.appearance.font);
        picker.navigate("end");
        assert!(picker.apply(&mut config));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        file.save(&config).unwrap();
        let saved = Config::load(&path).unwrap();
        assert_eq!(saved.appearance.font, "Fira Code");
        assert_eq!(saved.appearance.font_size, 21.);
        let changed = "version = 1\n# later edit\n";
        std::fs::write(&path, changed).unwrap();
        picker.navigate("home");
        assert!(picker.apply(&mut config));
        assert_eq!(file.save(&config), Err(SaveFailure::Changed));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), changed);
    }

    #[test]
    fn all_installed_families_remain_reachable_through_bounded_pages() {
        let mut picker = Catalog::new((0..30).map(|n| format!("Test Font {n:02}")).collect()).open("Custom");
        for i in 0..31 {
            assert_eq!(picker.selected, i);
            assert_eq!(picker.page_start(), i / PAGE * PAGE);
            picker.navigate("down");
        }
        assert_eq!(picker.selected, 30);
        picker.navigate("pageup");
        assert_eq!(picker.selected, 30 - PAGE);
        picker.navigate("home");
        picker.navigate("up");
        assert_eq!(picker.selected, 0);
        picker.navigate("pagedown");
        assert_eq!(picker.page_start(), PAGE);
        let mut none = Catalog::new(vec![]).open("Missing");
        for key in ["up", "down", "home", "end", "pageup", "pagedown"] {
            none.navigate(key);
            assert_eq!(none.selected, 0);
        }
    }
}
