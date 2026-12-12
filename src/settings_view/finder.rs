//! Section lookup adapted from lane/design's settings index. Search only static
//! control labels and aliases, never profile names, commands or other user data.
use super::*;
use crate::line_edit::Entry;

const CHOOSE_FONT: &str = "Choose font";
const PREVIEW_TABBY: &str = "Preview Tabby YAML";

const GROUPS: &[(Section, &[(&str, &str)])] = &[
    (Section::Appearance, &[(CHOOSE_FONT, "family typeface monospace"), ("Font size", "字号 zoom"),
        ("Window opacity", "alpha transparency 透明度"), ("Cursor motion", "blink caret glide 光标"),
        ("Reduce motion", "animation accessibility 动效 动画"), ("Smooth scrolling", "惯性滚动"),
        ("Tabs location", "tab bar position 标签栏 位置")]),
    (Section::Terminal, &[("Pane resize step", "keyboard split ratio width height 窗格 分屏 比例 步长"), ("Multiline paste", "clipboard newline 粘贴 多行"), ("Bell", "sound notification 响铃"),
        ("Copy on select", "selection clipboard 复制 剪贴板"), ("Scrollback", "history buffer lines 滚动历史")]),
    (Section::ColorScheme, &[("Mode", "ansi dark light theme palette 配色方案 主题 深色 浅色")]),
    (Section::Profiles, &[("Add local profile", "shell command 环境 本地 shell"),
        ("Default profile", "ssh serial telnet connections 新建标签 连接 默认"), (PREVIEW_TABBY, "import migrate 导入 迁移")]),
    (Section::Hotkeys, &[("Keybindings", "shortcut record conflicts 快捷键 冲突 录制")]),
    (Section::Windows, &[("Restore session", "recover tabs folders startup 恢复 会话"),
        ("Dropdown terminal hotkey", "quake global shortcut 下拉 全局 快捷键")]),
    (Section::Problems, &[("Problems", "configuration validation warning errors 配置 验证 警告 错误")]),
    (Section::Language, &[("Interface language", "locale translation chinese english 中文 英文 简体 界面语言")]),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Hit { section: Section, label: Option<&'static str> }

const TABBY_PREVIEW_HIT: Hit = Hit { section: Section::Profiles, label: Some(PREVIEW_TABBY) };

impl Hit {
    fn landing(self) -> SettingsControl {
        match self {
            Hit { section: Section::Appearance, label: Some(CHOOSE_FONT) } => SettingsControl::Font,
            TABBY_PREVIEW_HIT => SettingsControl::ChoosePreview,
            _ => SettingsControl::Section(Section::ALL.iter().position(|s| *s == self.section)
                .expect("finder groups are Settings sections")),
        }
    }
}

fn append_label(text: &mut String, english: &str) {
    text.push_str(&english.to_lowercase());
    text.push(' ');
    text.push_str(Locale::SimplifiedChinese.text(english));
}

fn find(query: &str) -> Vec<Hit> {
    let query = query.to_lowercase();
    let tokens: Vec<_> = query.split_whitespace().collect();
    if tokens.is_empty() {
        return GROUPS.iter().map(|&(section, _)| Hit { section, label: None }).collect();
    }
    let mut matches = Vec::new();
    let mut text = String::new();
    for (index, &(section, rows)) in GROUPS.iter().enumerate() {
        text.clear();
        append_label(&mut text, section.label());
        let mut best = None;
        if tokens.iter().all(|t| text.contains(t)) {
            best = Some((usize::MAX, None));
        } else {
            text.push(' ');
            let label_start = text.len();
            for &(label, aliases) in rows {
                text.truncate(label_start);
                append_label(&mut text, label);
                let label_end = text.len();
                text.push(' ');
                text.push_str(aliases);
                if tokens.iter().all(|t| text.contains(t)) {
                    let labels = &text[label_start..label_end];
                    let score = tokens.iter().filter(|t| labels.contains(**t)).count();
                    if best.is_none_or(|(s, _)| score > s) { best = Some((score, Some(label))); }
                }
            }
        }
        if let Some((score, label)) = best {
            matches.push((std::cmp::Reverse(score), index, Hit { section, label }));
        }
    }
    matches.sort_by_key(|&(score, index, _)| (score, index));
    matches.into_iter().map(|(_, _, h)| h).collect()
}

pub(super) struct Finder {
    pub(super) entry: Entry,
    hits: Vec<Hit>,
    selected: usize,
    return_to: Option<SettingsControl>,
}

impl Finder {
    fn new(current: Section, return_to: Option<SettingsControl>) -> Self {
        let hits = find("");
        let selected = hits.iter().position(|hit| hit.section == current).unwrap_or(0);
        Self { entry: Entry::with_limit(String::new(), 256), hits, selected, return_to }
    }
    pub(super) fn changed(&mut self) {
        self.hits = find(self.entry.text());
        self.selected = 0;
    }
    fn step(&mut self, back: bool) {
        let n = self.hits.len();
        if n > 0 { self.selected = if back { (self.selected+n-1)%n } else { (self.selected+1)%n }; }
    }
    fn destination(&self, wanted: Option<Section>) -> Option<Hit> {
        if self.entry.composition.active() { return None; }
        match wanted {
            Some(s) => self.hits.iter().copied().find(|hit| hit.section == s),
            None => self.hits.get(self.selected).copied(),
        }
    }
}

impl SettingsView {
    pub(crate) fn can_find_section(&self) -> bool {
        self.local_draft.is_none() && self.font_picker.is_none() && self.recording.is_none()
            && !(self.section == Section::Hotkeys && self.hk_search.composition.active())
    }
    pub(crate) fn finding_section(&self) -> bool { self.finder.is_some() }
    pub(crate) fn open_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_find_section() || self.finding_section() { return; }
        let finder = Finder::new(self.section, self.focused_control(window));
        self.finder_scroll = ScrollHandle::new();
        self.finder_scroll.scroll_to_item(finder.selected);
        self.finder = Some(finder);
        window.focus(&self.finder_input);
        cx.notify();
    }
    // Both Home and a matching finder result land on a control. Neither selects a file.
    fn land_on_hit(&mut self, hit: Hit, window: &mut Window, cx: &mut Context<Self>) {
        self.set_section(hit.section, cx);
        window.focus(self.control_focus(hit.landing()));
        self.reveal_control = true;
        cx.notify();
    }

    pub(crate) fn focus_tabby_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_find_section() && !self.finding_section() {
            self.land_on_hit(TABBY_PREVIEW_HIT, window, cx);
        }
    }

    fn finish_finder(&mut self, choice: Option<Hit>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(finder) = self.finder.take() else { return; };
        if let Some(hit) = choice { return self.land_on_hit(hit, window, cx); }
        let focus = if finder.return_to == Some(SettingsControl::ClearPreview) && !self.preview.can_clear() {
            // A chooser can finish empty while the finder is open.
            Some(SettingsControl::ChoosePreview)
        } else { finder.return_to };
        if let Some(control) = focus { window.focus(self.control_focus(control)); }
        else { window.focus(&self.settings_focus); }
        self.reveal_control = true;
        cx.notify();
    }

    /// The finder's editor owns all ordinary keys while open. Let platform IME
    /// events pass to the registered input handler rather than inserting twice.
    pub(crate) fn on_finder_key(&mut self, ev: &KeyDownEvent, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.finder.as_mut() else { return; };
        let m = ev.keystroke.modifiers;
        if f.entry.composition.active() && !m.platform && !m.control && !m.alt { return; }
        if m.platform || m.control || m.alt {
            if !m.shift && !m.alt && !f.entry.composition.active() {
                match key {
                    "a" | "f" => f.entry.select_all(),
                    "v" => {
                        if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text())
                            && f.entry.insert(text.lines().next().unwrap_or("")) { f.changed(); }
                    }
                    _ => {}
                }
            }
        } else {
            match key {
                "escape" if !ev.is_held => self.finish_finder(None, window, cx),
                "enter" if !ev.is_held => {
                    if let Some(s) = f.destination(None) { self.finish_finder(Some(s), window, cx); }
                }
                "up" | "down" | "tab" => {
                    if key != "tab" || !ev.is_held { f.step(key == "up" || key == "tab" && m.shift); }
                }
                "left" | "right" | "home" | "end" => f.entry.move_to(key, m.shift),
                "backspace" | "delete" => { if f.entry.delete(key == "delete") { f.changed(); } }
                "escape" | "enter" => {}
                _ if defer_key_to_platform(cfg!(target_os = "windows"), false, false, key, ev.keystroke.key_char.as_deref()) => return,
                _ => {
                    if let Some(t) = ev.keystroke.key_char.as_deref() && f.entry.insert(t) { f.changed(); }
                }
            }
        }
        if let Some(f) = self.finder.as_ref() { self.finder_scroll.scroll_to_item(f.selected); }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn finder_view(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let f = self.finder.as_ref().expect("finder is open");
        let content = self.search_content(&f.entry, &self.finder_input, "e.g. font, restore, paste",
            true, window, cx);
        let mut rows = div().id("settings-finder-list").flex_1().min_h_0().min_w_0()
            .overflow_y_scroll().track_scroll(&self.finder_scroll).flex().flex_col().gap_1();
        for (i, hit) in f.hits.iter().enumerate() {
            let target = hit.section;
            let selected = i == f.selected;
            rows = rows.child(div().id(("find-section-result", i)).flex().flex_wrap().items_center()
                .min_w_0().flex_shrink_0().px_3().py_2().gap_2().border_1().rounded_sm().cursor_pointer()
                .bg(rgb(if selected { crate::design::tk().c.accent_wash } else { ROW() }))
                .border_color(rgb(if selected { ACCENT() } else { crate::design::tk().c.line_strong }))
                .hover(|d| d.bg(rgb(crate::design::tk().c.hover))).child(self.tr(target.label()))
                .when_some(hit.label, |d, label| d.child(div().text_xs().text_color(rgb(DIM())).child(self.tr(label))))
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    if !e.is_keyboard() && let Some(s) = this.finder.as_ref().and_then(|f| f.destination(Some(target))) {
                        this.finish_finder(Some(s), window, cx);
                    }
                })));
        }
        div().size_full().min_w_0().min_h_0().p_3().flex().flex_col().gap_2().bg(rgb(BG()))
            .font_family("Noto Sans CJK SC").text_sm().text_color(rgb(TEXT()))
            .child(div().flex().items_center().justify_between().gap_2()
                .child(div().text_lg().child(self.tr("Find settings section")))
                .child(self.action_button("finder-cancel", "Cancel", false, cx, |this, win, cx| this.finish_finder(None, win, cx))))
            .child(crate::design::components::input_frame("settings-finder-input", self.tr("Find"), content, true, false, self.motion())
                .track_focus(&self.finder_input).cursor_text()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, win, _| win.focus(&this.finder_input))))
            .child(div().text_xs().text_color(rgb(DIM())).child(self.tr("↑/↓ select a section · Enter opens · Esc returns")))
            .when(f.hits.is_empty(), |d| d.child(div().px_2().child(self.tr("No matching settings sections"))))
            .child(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::{find, Finder, Section, SettingsControl, Locale, TABBY_PREVIEW_HIT};
    #[test]
    fn all_sections_exposed_once_in_nav_order_and_empty_finder_preserves_current() {
        assert_eq!(find("   ").iter().map(|h| h.section).collect::<Vec<_>>(), Section::ALL);
        for section in Section::ALL {
            let m = Finder::new(section, None);
            assert_eq!(m.destination(None).map(|h| h.section), Some(section));
            assert_eq!(find(section.label())[0].section, section);
            assert_eq!(find(Locale::SimplifiedChinese.text(section.label()))[0].section, section);
        }
    }
    #[test]
    fn accepts_all_query_tokens_in_one_setting_in_both_languages() {
        for (q,section) in [("FONT size", Section::Appearance), ("字号", Section::Appearance),
            ("terminal 粘贴", Section::Terminal), ("多行 paste", Section::Terminal), ("restore TABS", Section::Windows),
            ("恢复 会话", Section::Windows), ("tabby yaml", Section::Profiles), ("ANSI dark", Section::ColorScheme),
            ("warning", Section::Problems), ("english 简体", Section::Language)] {
            assert_eq!(find(q)[0].section, section, "{q}");
        }
        assert!(find("bell restore").is_empty());
        assert!(find("nonesuch").is_empty());
    }
    #[test]
    fn row_terms_and_scores_do_not_leak_between_controls_or_sections() {
        for q in ["family zoom", "appearance 粘贴", "split paste", "terminal 恢复"] {
            assert!(find(q).is_empty(), "{q}");
        }
        assert_eq!(find("外观 font size")[0].label, Some("Font size"));
        assert_eq!(find("clipboard 复制")[0].label, Some("Copy on select"));
        assert_eq!(find("终端 multiline paste")[0].label, Some("Multiline paste"));
    }
    #[test]
    fn font_family_hits_focus_the_launcher_but_size_and_section_hits_do_not() {
        for q in ["Choose font", "选择字体", "FONT", "字体", "font family", "外观 monospace"] {
            let mut f = Finder::new(Section::Terminal, None);
            assert!(f.entry.insert(q));
            f.changed();
            for wanted in [None, Some(Section::Appearance)] {
                assert_eq!(f.destination(wanted).map(|h| h.landing()), Some(SettingsControl::Font), "{q}");
            }
            f.entry.composition.mark("字", None);
            assert_eq!(f.destination(None), None);
            assert_eq!(f.destination(Some(Section::Appearance)), None);
        }
        for q in ["Appearance", "外观", "Font size", "字号", "zoom"] {
            let hit = find(q)[0];
            assert_eq!(hit.section, Section::Appearance, "{q}");
            assert!(matches!(hit.landing(), SettingsControl::Section(_)), "{q}");
        }
    }
    #[test]
    fn explicit_preview_match_focuses_choose_without_starting_it() {
        assert_eq!(TABBY_PREVIEW_HIT.landing(), SettingsControl::ChoosePreview);
        for q in ["Tabby YAML", "导入", "迁移", "profiles import"] {
            assert!(find(q).contains(&TABBY_PREVIEW_HIT));
            let mut f = Finder::new(Section::Appearance, None);
            assert!(f.entry.insert(q));
            f.changed();
            for wanted in [None, Some(Section::Profiles)] {
                assert_eq!(f.destination(wanted).map(|h| h.landing()), Some(SettingsControl::ChoosePreview), "{q}");
            }
            f.entry.composition.mark("中", Some(0..1));
            assert_eq!(f.destination(None), None);
            assert_eq!(f.destination(Some(Section::Profiles)), None);
        }
        for q in ["", "Profiles", "连接", "Default profile"] {
            assert!(find(q).iter().all(|hit| hit.landing() != SettingsControl::ChoosePreview), "{q}");
        }
    }
    #[test]
    fn stale_rows_no_matches_and_preedit_do_not_open_sections() {
        let mut m = Finder::new(Section::Appearance, Some(SettingsControl::Font));
        m.step(true);
        assert_eq!(m.destination(None).map(|h| h.section), Some(Section::Language));
        assert!(m.entry.insert("clipboard")); m.changed();
        assert_eq!(m.destination(Some(Section::Language)), None);
        m.entry.composition.mark("剪", Some(0..1));
        assert_eq!(m.destination(None), None);
        assert_eq!(m.destination(Some(Section::Terminal)), None);
        m.entry.commit(None, "unknown"); m.changed();
        m.step(false); m.step(true);
        assert_eq!(m.destination(None), None);
        assert_eq!(m.return_to, Some(SettingsControl::Font));
    }
}
