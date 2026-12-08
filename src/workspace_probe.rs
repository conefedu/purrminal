//! UI probe for scripted checks (see `crate::ui_probe`).
use super::*;
use crate::ui_probe::{Probe, ProbePalette, ProbeTab};

impl Workspace {
    pub(super) fn probe(&self, window: &Window, cx: &App) -> Probe {
        let tabs = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| ProbeTab {
                title: tab
                    .name
                    .clone()
                    .or_else(|| self.terminals.get(&tab.focused).map(|t| t.read(cx).title.clone()))
                    .unwrap_or_default(),
                pinned: self.tabs.is_pinned(i),
                panes: tab.panes.leaves().len(),
            })
            .collect();
        let palette = self.ix.palette.as_ref().map(|p| ProbePalette {
            query: p.entry.text().to_string(),
            scope: p.model.scope().map(|s| s.label().to_string()),
            selected: p.model.selected().map(|i| i.title.clone()),
            total: p.model.hits().len(),
            results: p.model.hits().iter().take(10).filter_map(|h| p.model.items().get(h.item)).map(|i| i.title.clone()).collect(),
        });
        #[cfg(feature = "settings-ui")]
        let (settings, recording_hotkey, hotkey_clashes, sp) = match &self.settings {
            Some(view) => {
                let v = view.read(cx);
                (Some(v.section_label().to_string()), v.recording_hotkey(), v.pending_clashes(), Some(v.probe_state()))
            }
            None => (None, false, Vec::new(), None),
        };
        #[cfg(feature = "settings-ui")]
        let (hotkey_filter, hotkey_search, hotkey_listed, hotkey_strokes, hotkey_refused) = sp
            .map(|s| (s.filter.to_string(), s.search, s.listed, s.strokes, s.rec_error))
            .unwrap_or_default();
        #[cfg(not(feature = "settings-ui"))]
        let (settings, recording_hotkey, hotkey_clashes) = (None, false, Vec::new());
        #[cfg(not(feature = "settings-ui"))]
        let (hotkey_filter, hotkey_search, hotkey_listed, hotkey_strokes, hotkey_refused) =
            (String::new(), String::new(), 0, 0, false);
        let km = crate::actions::editor_keymap(&self.config);
        let b = window.bounds();
        let hotkey_overrides = self
            .config
            .hotkeys
            .keys()
            .map(|a| format!("{a}={}", km.get(a).iter().map(|s| s.to_string()).collect::<Vec<_>>().join(", ")))
            .collect();
        Probe {
            flavor: match self.flavor {
                Flavor::Normal => "normal".into(),
                Flavor::Quake => "quake".into(),
            },
            active_tab: self.tabs.active_index(),
            tabs,
            palette,
            settings,
            recording_hotkey,
            hotkey_filter,
            hotkey_search,
            hotkey_listed,
            hotkey_strokes,
            restore_session: crate::session_restore::configured(&self.config),
            smooth_scroll: self.config.appearance.smooth_scroll,
            quake_hotkey: self.config.appearance.quake_hotkey.clone().unwrap_or_default(),
            hotkey_refused,
            window_bounds: vec![f32::from(b.origin.x) as i32, f32::from(b.origin.y) as i32, f32::from(b.size.width) as i32, f32::from(b.size.height) as i32],
            hotkey_clashes,
            hotkey_overrides,
            menu_open: self.ix.menu.is_some(),
            renaming: self.ix.rename.is_some(),
            toasts: self.ix.toasts.iter().map(|t| t.title.clone()).collect(),
        }
    }

    /// Write the probe when probing is on, this window has focus, and the
    /// state changed since the last write.
    pub(super) fn write_probe(&mut self, window: &Window, cx: &App) {
        let Some(path) = crate::ui_probe::path() else { return };
        if !window.is_window_active() && path.exists() {
            return;
        }
        let text = self.probe(window, cx).to_toml();
        if text != self.ix.probe_last {
            Probe::write(&text, &path);
            self.ix.probe_last = text;
        }
    }
}
