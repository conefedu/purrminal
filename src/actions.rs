//! Workspace actions, named with Tabby's hotkey action ids. Key bindings come from the
//! `purrminal-keymap` crate (Tabby's per-platform defaults + user overrides from `purrminal-config`).

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Action {
    NewTab,
    DuplicateTab,
    /// Tabby's fresh window, distinct from moving an existing tab.
    NewWindow,
    ProfileSelector,
    Workbench,
    CloseTab,
    NextTab,
    PreviousTab,
    ToggleLastTab,
    MoveTabLeft,
    MoveTabRight,
    /// 0-based tab index.
    SelectTab(usize),
    Copy,
    Paste,
    SelectAll,
    Search,
    ZoomIn,
    ZoomOut,
    ResetZoom,
    ScrollUp,
    ScrollDown,
    ScrollPageUp,
    ScrollPageDown,
    ScrollToTop,
    ScrollToBottom,
    SplitRight,
    SplitBottom,
    SplitLeft,
    SplitTop,
    /// 0-based position in the current tab’s pane tree.
    SelectPane(usize),
    WidenPane,
    NarrowPane,
    TallerPane,
    ShorterPane,
    PaneNavLeft,
    PaneNavRight,
    PaneNavUp,
    PaneNavDown,
    PaneNavNext,
    PaneNavPrevious,
    PaneMaximize,
    ClosePane,
    ToggleFullscreen,
    Settings,
    /// Connection manager (Purrminal-only id).
    Connections,
    /// Tabby's "Show Serial connections": the manager filtered to serial.
    SerialConnections,
    /// SFTP side panel for the focused SSH pane.
    OpenSftp,
    /// Purrminal: fuzzy command palette over actions, profiles, themes and recent hosts.
    CommandPalette,
    /// Tabby `pane-focus-all`: broadcast typed input to every pane in the tab.
    PaneFocusAll,
    PinTab,
    RenameTab,
    ReopenTab,
    /// Clear the active pane's scrollback.
    Clear,
    /// Purrminal: show or hide the dropdown (Quake) terminal.
    QuakeToggle,
    /// Purrminal: move the active tab into a new window.
    TearOffTab,
}

impl Action {
    /// Tabby action id.
    pub fn id(&self) -> String {
        match self {
            Action::NewTab => "new-tab".into(),
            Action::DuplicateTab => "duplicate-tab".into(),
            Action::NewWindow => "new-window".into(),
            Action::ProfileSelector => "profile-selector".into(),
            Action::Workbench => "command-selector".into(),
            Action::CloseTab => "close-tab".into(),
            Action::NextTab => "next-tab".into(),
            Action::PreviousTab => "previous-tab".into(),
            Action::ToggleLastTab => "toggle-last-tab".into(),
            Action::MoveTabLeft => "move-tab-left".into(),
            Action::MoveTabRight => "move-tab-right".into(),
            Action::SelectTab(i) => format!("tab-{}", i + 1),
            Action::Copy => "copy".into(),
            Action::Paste => "paste".into(),
            Action::SelectAll => "select-all".into(),
            Action::Search => "search".into(),
            Action::ZoomIn => "zoom-in".into(),
            Action::ZoomOut => "zoom-out".into(),
            Action::ResetZoom => "reset-zoom".into(),
            Action::ScrollUp => "scroll-up".into(),
            Action::ScrollDown => "scroll-down".into(),
            Action::ScrollPageUp => "scroll-page-up".into(),
            Action::ScrollPageDown => "scroll-page-down".into(),
            Action::ScrollToTop => "scroll-to-top".into(),
            Action::ScrollToBottom => "scroll-to-bottom".into(),
            Action::SplitRight => "split-right".into(),
            Action::SplitBottom => "split-bottom".into(),
            Action::SplitLeft => "split-left".into(),
            Action::SplitTop => "split-top".into(),
            Action::SelectPane(i) => format!("pane-nav-{}", i + 1),
            Action::WidenPane => "pane-increase-horizontal".into(),
            Action::NarrowPane => "pane-decrease-horizontal".into(),
            Action::TallerPane => "pane-increase-vertical".into(),
            Action::ShorterPane => "pane-decrease-vertical".into(),
            Action::PaneNavLeft => "pane-nav-left".into(),
            Action::PaneNavRight => "pane-nav-right".into(),
            Action::PaneNavUp => "pane-nav-up".into(),
            Action::PaneNavDown => "pane-nav-down".into(),
            Action::PaneNavNext => "pane-nav-next".into(),
            Action::PaneNavPrevious => "pane-nav-previous".into(),
            Action::PaneMaximize => "pane-maximize".into(),
            Action::ClosePane => "close-pane".into(),
            Action::ToggleFullscreen => "toggle-fullscreen".into(),
            Action::Settings => "settings".into(),
            Action::Connections => CONNECTIONS_ID.into(),
            Action::SerialConnections => "serial".into(),
            Action::OpenSftp => "open-sftp".into(),
            Action::CommandPalette => "purrminal-command-palette".into(),
            Action::PaneFocusAll => "pane-focus-all".into(),
            Action::PinTab => "pin-tab".into(),
            Action::RenameTab => "rename-tab".into(),
            Action::ReopenTab => "reopen-tab".into(),
            Action::Clear => "clear".into(),
            Action::QuakeToggle => "purrminal-quake".into(),
            Action::TearOffTab => "purrminal-tab-new-window".into(),
        }
    }

    pub fn from_id(id: &str) -> Option<Action> {
        if let Some(n) = id.strip_prefix("tab-") {
            let n: usize = n.parse().ok()?;
            return (1..=20).contains(&n).then(|| Action::SelectTab(n - 1));
        }
        if let Some([n @ b'1'..=b'9']) = id.strip_prefix("pane-nav-").map(str::as_bytes) {
            return Some(Action::SelectPane(usize::from(*n - b'1')));
        }
        ALL.iter().copied().find(|a| a.id() == id)
    }
}

/// Purrminal's own action id for the connection manager (Tabby has none).
pub const CONNECTIONS_ID: &str = "purrminal-connections";

/// All actions except the numbered tab and pane targets.
pub const ALL: &[Action] = &[
    Action::NewTab,
    Action::DuplicateTab,
    Action::NewWindow,
    Action::ProfileSelector,
    Action::Workbench,
    Action::CloseTab,
    Action::NextTab,
    Action::PreviousTab,
    Action::ToggleLastTab,
    Action::MoveTabLeft,
    Action::MoveTabRight,
    Action::Copy,
    Action::Paste,
    Action::SelectAll,
    Action::Search,
    Action::ZoomIn,
    Action::ZoomOut,
    Action::ResetZoom,
    Action::ScrollUp,
    Action::ScrollDown,
    Action::ScrollPageUp,
    Action::ScrollPageDown,
    Action::ScrollToTop,
    Action::ScrollToBottom,
    Action::SplitRight,
    Action::SplitBottom,
    Action::SplitLeft,
    Action::SplitTop,
    Action::WidenPane,
    Action::NarrowPane,
    Action::TallerPane,
    Action::ShorterPane,
    Action::PaneNavLeft,
    Action::PaneNavRight,
    Action::PaneNavUp,
    Action::PaneNavDown,
    Action::PaneNavPrevious,
    Action::PaneNavNext,
    Action::PaneMaximize,
    Action::ClosePane,
    Action::ToggleFullscreen,
    Action::Settings,
    Action::Connections,
    Action::SerialConnections,
    Action::OpenSftp,
    Action::CommandPalette,
    Action::PaneFocusAll,
    Action::PinTab,
    Action::RenameTab,
    Action::ReopenTab,
    Action::Clear,
    Action::QuakeToggle,
    Action::TearOffTab,
];

/// Purrminal-only actions (not in Tabby's hotkey table) and their default keys.
pub const EXTENSION_DEFAULTS: &[(&str, &[&str])] = &[("purrminal-command-palette", &["F1", "Ctrl-Shift-K"]), (CONNECTIONS_ID, &["Ctrl-Shift-O"])];

/// Purrminal-only actions the keybinding editor lists next to Tabby's table
/// (id, English description).
pub const EXTENSION_ACTIONS: &[(&str, &str)] = &[
    ("purrminal-command-palette", "Command palette"),
    (CONNECTIONS_ID, "Connections…"),
    ("purrminal-quake", "Toggle dropdown terminal (in-app)"),
    ("purrminal-tab-new-window", "Move tab to new window"),
];

/// Tabby's platform defaults + user overrides, plus the Purrminal extras
/// (page-scroll aliases on Linux/Windows, SFTP, palette, connections) unless the user
/// rebinds those actions. This is what the app listens to, and so what the
/// keybinding editor checks conflicts against.
pub fn effective_keymap(config: &purrminal_config::Config, platform: purrminal_keymap::Platform) -> purrminal_keymap::Keymap {
    let mut km = editor_keymap_for(config, platform);
    // Imported bindings stay in Config, but an action we cannot run must
    // not reserve a chord prefix or win a duplicate match over a live one.
    km.bindings.retain(|id, _| can_dispatch(id, platform));
    km
}

fn can_dispatch(id: &str, platform: purrminal_keymap::Platform) -> bool {
    Action::from_id(id).is_some_and(|action| {
        (action != Action::Settings || cfg!(feature = "settings-ui"))
            && (action != Action::DuplicateTab
                || (cfg!(target_os = "linux") && platform == purrminal_keymap::Platform::Linux))
    })
}

/// [`effective_keymap`] before dropping actions this build cannot run: what
/// the keybinding editor lists, so every action in the table shows its keys.
pub fn editor_keymap(config: &purrminal_config::Config) -> purrminal_keymap::Keymap {
    editor_keymap_for(config, purrminal_keymap::Platform::current())
}

fn editor_keymap_for(config: &purrminal_config::Config, platform: purrminal_keymap::Platform) -> purrminal_keymap::Keymap {
    use purrminal_keymap::KeySequence;
    let mut km = config.keymap(platform);
    // Tabby v1.0.238, tabby-terminal/src/config.ts: macOS reserves Shift+Page
    // for the ends of scrollback. Even if unbound, do not fill that gap.
    if platform != purrminal_keymap::Platform::MacOS {
        for (action, key) in [("scroll-page-up", "Shift-PageUp"), ("scroll-page-down", "Shift-PageDown")] {
            if config.hotkeys.contains_key(action) { continue; }
            let alias = KeySequence::parse(key).expect("built-in scroll alias");
            // A convenience alias must not steal a runnable binding (or
            // leave a misleading conflict with the prefix of a user chord).
            let occupied = km.bindings.iter().any(|(id, seqs)| {
                seqs.iter().any(|s| s.starts_with(&alias.0)) && can_dispatch(id, platform)
            });
            if !occupied { km.bind(action, alias); }
        }
    }
    if !config.hotkeys.contains_key("open-sftp") {
        km.bind("open-sftp", KeySequence::parse("Ctrl-Shift-B").expect("built-in SFTP shortcut"));
    }
    for (action, keys) in EXTENSION_DEFAULTS {
        if !config.hotkeys.contains_key(*action) {
            for key in *keys {
                if let Ok(seq) = KeySequence::parse(key) {
                    km.bind(action, seq);
                }
            }
        }
    }
    km
}

impl Action {
    /// Palette title and search aliases (English + 中文).
    pub fn palette_entry(&self) -> (&'static str, &'static str, &'static str) {
        // (title, group, keywords)
        match self {
            Action::NewTab => ("New tab", "Tabs", "create open terminal 新建 标签 终端"),
            Action::DuplicateTab => ("Duplicate tab", "Tabs", "fresh local shell here duplicate cwd directory 复制 标签页 相同目录 本地终端"),
            Action::NewWindow => ("New window", "Windows", "open fresh terminal default profile independent 新建窗口 新窗口 默认配置"),
            Action::Connections => ("Connections…", "Connections", "ssh serial telnet hosts manager quick connect 连接 管理 主机 远程"),
            Action::SerialConnections => ("Serial connections", "Connections", "serial uart tty baud com 串口 连接"),
            Action::OpenSftp => ("Open SFTP panel", "Connections", "sftp files upload download transfer 文件 上传 下载 传输"),
            Action::ProfileSelector => ("Open profile…", "Connections", "connect ssh host profile picker 连接 配置 主机"),
            Action::Workbench => ("Open VECTOR deck", "Workspace", "deck workbench sessions 工作台"),
            Action::CloseTab => ("Close tab", "Tabs", "close remove 关闭 标签"),
            Action::NextTab => ("Next tab", "Tabs", "switch forward 下一个 标签"),
            Action::PreviousTab => ("Previous tab", "Tabs", "switch back 上一个 标签"),
            Action::ToggleLastTab => ("Toggle last tab", "Tabs", "switch back last active recent 上次使用 最近 标签页"),
            Action::MoveTabLeft => ("Move tab left", "Tabs", "reorder 左移 标签"),
            Action::MoveTabRight => ("Move tab right", "Tabs", "reorder 右移 标签"),
            Action::SelectTab(_) => ("Select tab", "Tabs", "选择 标签"),
            Action::Copy => ("Copy selection", "Edit", "clipboard 复制"),
            Action::Paste => ("Paste", "Edit", "clipboard 粘贴"),
            Action::SelectAll => ("Select all", "Edit", "全选"),
            Action::Search => ("Find in scrollback", "Edit", "search find history 搜索 查找"),
            Action::ZoomIn => ("Zoom in", "View", "bigger font larger 放大 字号"),
            Action::ZoomOut => ("Zoom out", "View", "smaller font 缩小 字号"),
            Action::ResetZoom => ("Reset zoom", "View", "font size default 重置 字号"),
            Action::ScrollUp => ("Scroll up one line", "View", "向上 滚动"),
            Action::ScrollDown => ("Scroll down one line", "View", "向下 滚动"),
            Action::ScrollPageUp => ("Scroll up one page", "View", "page 翻页 向上"),
            Action::ScrollPageDown => ("Scroll down one page", "View", "page 翻页 向下"),
            Action::ScrollToTop => ("Scroll to top", "View", "history start 顶部"),
            Action::ScrollToBottom => ("Scroll to bottom", "View", "live end 底部"),
            Action::SplitRight => ("Split right", "Panes", "vertical side by side 左右 分屏"),
            Action::SplitBottom => ("Split down", "Panes", "horizontal below 上下 分屏"),
            Action::SplitLeft => ("Split left", "Panes", "side by side left 左侧 向左 分屏"),
            Action::SplitTop => ("Split above", "Panes", "top up 上方 向上 分屏"),
            Action::SelectPane(_) => ("Focus pane", "Panes", "number position 窗格 编号 聚焦"),
            Action::WidenPane => ("Increase pane width", "Panes", "widen grow resize horizontal 加宽 窗格 水平"),
            Action::NarrowPane => ("Decrease pane width", "Panes", "narrow shrink resize horizontal 缩窄 窗格 水平"),
            Action::TallerPane => ("Increase pane height", "Panes", "taller grow resize vertical 增高 窗格 垂直"),
            Action::ShorterPane => ("Decrease pane height", "Panes", "shorter shrink resize vertical 降低 窗格 垂直"),
            Action::PaneNavLeft => ("Focus pane left", "Panes", "navigate 左侧 窗格"),
            Action::PaneNavRight => ("Focus pane right", "Panes", "navigate 右侧 窗格"),
            Action::PaneNavUp => ("Focus pane above", "Panes", "navigate 上方 窗格"),
            Action::PaneNavDown => ("Focus pane below", "Panes", "navigate 下方 窗格"),
            Action::PaneNavNext => ("Focus next pane", "Panes", "cycle 下一个 窗格"),
            Action::PaneNavPrevious => ("Focus previous pane", "Panes", "cycle 上一个 窗格"),
            Action::PaneMaximize => ("Zoom pane", "Panes", "maximize restore toggle 最大化 窗格"),
            Action::ClosePane => ("Close pane", "Panes", "remove 关闭 窗格"),
            Action::ToggleFullscreen => ("Toggle fullscreen", "View", "全屏"),
            Action::Settings => ("Open settings", "Preferences", "preferences options config 设置 偏好"),
            Action::CommandPalette => ("Command palette", "Workspace", "commands 命令面板"),
            Action::PaneFocusAll => ("Broadcast input to all panes", "Panes", "sync type all focus 广播 同步输入"),
            Action::PinTab => ("Pin / unpin tab", "Tabs", "pin keep 固定 标签"),
            Action::RenameTab => ("Rename tab", "Tabs", "title label name 重命名 标签"),
            Action::ReopenTab => ("Reopen closed tab", "Tabs", "undo restore 恢复 重新打开 标签"),
            Action::Clear => ("Clear scrollback", "Edit", "reset history clean 清屏 清除"),
            Action::QuakeToggle => ("Toggle dropdown terminal", "Windows", "quake guake dropdown hotkey 下拉 终端"),
            Action::TearOffTab => ("Move tab to new window", "Windows", "tear off detach window 拆分 新窗口 移动"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_ids_roundtrip() {
        for a in ALL {
            assert_eq!(Action::from_id(&a.id()), Some(*a), "{a:?}");
        }
        assert_eq!(Action::from_id("tab-1"), Some(Action::SelectTab(0)));
        assert_eq!(Action::from_id("tab-21"), None);
        for index in 0..9 {
            let action = Action::SelectPane(index);
            assert_eq!(Action::from_id(&action.id()), Some(action));
        }
        for id in ["pane-nav-0", "pane-nav-10", "pane-nav-01"] {
            assert_eq!(Action::from_id(id), None);
        }
        assert_eq!(Action::from_id("bogus"), None);
    }

    #[test]
    fn toggle_last_tab_uses_only_the_configured_shortcut() {
        use purrminal_config::{Config, import::import_tabby_yaml};
        use purrminal_keymap::{Keystroke, MatchResult, Matcher, Platform};

        let id = "toggle-last-tab";
        let imported = import_tabby_yaml("version: 8\nhotkeys: {toggle-last-tab: [[F17, F18]]}\n").unwrap();
        assert_eq!(Action::from_id(id), Some(Action::ToggleLastTab));
        assert!(ALL.contains(&Action::ToggleLastTab));
        for platform in [Platform::Linux, Platform::Windows, Platform::MacOS] {
            assert!(effective_keymap(&Config::default(), platform).get(id).is_empty());
            let mut matcher = Matcher::new(effective_keymap(&imported.config, platform));
            assert_eq!(matcher.push(Keystroke::parse("F17").unwrap()), MatchResult::Pending);
            assert_eq!(matcher.push(Keystroke::parse("F18").unwrap()), MatchResult::Action(id.into()));
        }
    }

    #[test]
    fn every_action_has_a_tabby_id() {
        let ids: Vec<&str> = purrminal_keymap::ACTIONS.iter().map(|(id, _)| *id).collect();
        for a in ALL {
            let id = a.id();
            if id.starts_with("purrminal-") {
                continue;
            }
            assert!(ids.contains(&id.as_str()), "{} not a Tabby action", a.id());
        }
    }
}
