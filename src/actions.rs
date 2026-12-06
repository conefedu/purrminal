//! Workspace actions, named with Tabby's hotkey action ids. Key bindings come from the
//! `purrminal-keymap` crate (Tabby's per-platform defaults + user overrides from `purrminal-config`).

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Action {
    NewTab,
    ProfileSelector,
    Workbench,
    CloseTab,
    NextTab,
    PreviousTab,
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
}

impl Action {
    /// Tabby action id.
    pub fn id(&self) -> String {
        match self {
            Action::NewTab => "new-tab".into(),
            Action::ProfileSelector => "profile-selector".into(),
            Action::Workbench => "command-selector".into(),
            Action::CloseTab => "close-tab".into(),
            Action::NextTab => "next-tab".into(),
            Action::PreviousTab => "previous-tab".into(),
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
        }
    }

    pub fn from_id(id: &str) -> Option<Action> {
        if let Some(n) = id.strip_prefix("tab-") {
            let n: usize = n.parse().ok()?;
            return (1..=20).contains(&n).then(|| Action::SelectTab(n - 1));
        }
        ALL.iter().copied().find(|a| a.id() == id)
    }
}

/// Purrminal's own action id for the connection manager (Tabby has none).
pub const CONNECTIONS_ID: &str = "purrminal-connections";

/// All actions except `SelectTab(n)`.
pub const ALL: &[Action] = &[
    Action::NewTab,
    Action::ProfileSelector,
    Action::Workbench,
    Action::CloseTab,
    Action::NextTab,
    Action::PreviousTab,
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
];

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
        assert_eq!(Action::from_id("bogus"), None);
    }

    #[test]
    fn every_action_has_a_tabby_id() {
        let ids: Vec<&str> = purrminal_keymap::ACTIONS.iter().map(|(id, _)| *id).collect();
        for a in ALL {
            if a.id().starts_with("purrminal-") {
                continue;
            }
            assert!(ids.contains(&a.id().as_str()), "{} not a Tabby action", a.id());
        }
    }
}
