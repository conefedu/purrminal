//! The chooser and worker can complete after dismissal, section changes or a new choice.
//! Only a current single-file selection can request I/O. No path or setting is retained.
use purrminal_config::theme_pack::Preview;
use std::path::PathBuf;

/// ANSI names describe terminal slots, not the hue a pack assigned to them. Keep
/// identical RGB values as separate entries and do not render pack-colored text.
type AnsiBank = (&'static str, [(purrminal_themes::Rgb, String); 8]);

pub(super) fn ansi_legend(scheme: &purrminal_themes::ColorScheme, locale: crate::i18n::Locale) -> [AnsiBank; 2] {
    const ROLES: [&str; 8] = ["Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White"];
    [("Standard ANSI (0–7)", 0), ("Bright ANSI (8–15)", 8)].map(|(heading, first)| {
        (locale.text(heading), std::array::from_fn(|i| {
            let index = first + i;
            let color = scheme.colors[index];
            (color, format!("{index} {} {color}", locale.text(ROLES[i])))
        }))
    })
}

#[derive(Default)]
pub(super) enum Panel {
    #[default]
    Closed,
    Choosing,
    Reading,
    Ready(Preview),
    Failed(&'static str),
}

#[derive(Default)]
pub(super) struct State {
    ticket: u64,
    pub(super) panel: Panel,
}

impl State {
    pub(super) fn is_open(&self) -> bool { !matches!(self.panel, Panel::Closed) }

    pub(super) fn choose(&mut self) -> Option<u64> {
        if self.is_open() { return None; }
        self.ticket = self.ticket.checked_add(1)?;
        self.panel = Panel::Choosing;
        Some(self.ticket)
    }

    pub(super) fn dismiss(&mut self) -> bool {
        let was_open = self.is_open();
        self.panel = Panel::Closed;
        was_open
    }

    /// Native picker cancellation yields no path, not a failed preview.
    pub(super) fn selected(&mut self, ticket: u64, selection: Result<Option<Vec<PathBuf>>, ()>) -> Option<PathBuf> {
        if ticket != self.ticket || !matches!(self.panel, Panel::Choosing) { return None; }
        self.panel = match selection {
            Ok(None) => Panel::Closed,
            Ok(Some(paths)) if paths.is_empty() => Panel::Closed,
            Ok(Some(mut paths)) if paths.len() == 1 && paths[0].is_absolute() => {
                self.panel = Panel::Reading;
                return paths.pop();
            }
            Ok(Some(_)) => Panel::Failed("Choose one local theme pack at a time."),
            Err(()) => Panel::Failed("Could not open the file picker."),
        };
        None
    }

    pub(super) fn loaded(&mut self, ticket: u64, result: Result<Preview, &'static str>) -> bool {
        if ticket != self.ticket || !matches!(self.panel, Panel::Reading) { return false; }
        self.panel = match result {
            Ok(pack) => Panel::Ready(pack),
            // Never render or store a path, source fragment, or unvalidated message.
            Err(_) => Panel::Failed("Cannot preview this theme pack. Choose a valid regular TOML file (32 KiB max, no symlinks)."),
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use purrminal_config::theme_pack::preview;
    const PACK: &str = include_str!("../../crates/purrminal-config/tests/fixtures/theme-pack.toml");

    #[test]
    fn ansi_legend_names_each_slot_and_its_exact_value_in_both_locales() {
        use crate::i18n::Locale::{English, SimplifiedChinese};
        let mut pack = preview(PACK.as_bytes()).unwrap();
        let scheme = &mut pack.themes[0].scheme;
        // A perfectly valid theme can assign nearly the same color (or the
        // very same color) to nominal black, bright white, and everything else.
        scheme.colors = std::array::from_fn(|i| purrminal_themes::Rgb::new(0, 0xab, i as u8));
        scheme.colors[15] = scheme.colors[0];
        for (locale, headings, roles) in [
            (English, ["Standard ANSI (0–7)", "Bright ANSI (8–15)"],
                ["Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White"]),
            (SimplifiedChinese, ["ANSI 标准色（0–7）", "ANSI 亮色（8–15）"],
                ["黑色", "红色", "绿色", "黄色", "蓝色", "品红", "青色", "白色"]),
        ] {
            for (bank, (heading, entries)) in ansi_legend(scheme, locale).into_iter().enumerate() {
                assert_eq!(heading, headings[bank]);
                for (i, (swatch, caption)) in entries.into_iter().enumerate() {
                    let slot = bank * 8 + i;
                    let blue = if slot == 15 { 0 } else { slot };
                    assert_eq!(caption, format!("{slot} {} #00ab{blue:02x}", roles[i]));
                    assert_eq!(swatch, scheme.colors[slot]);
                }
            }
        }
    }

    #[test]
    fn only_an_explicit_single_current_choice_may_be_read_once() {
        let mut m = State::default();
        assert!(!m.dismiss());
        for (selection, failed) in [
            (Ok(None), false), (Ok(Some(vec![])), false), (Err(()), true),
            (Ok(Some(vec![PathBuf::from("not-an-absolute-selection")])), true),
            (Ok(Some(vec!["one".into(), "two".into()])), true),
        ] {
            let t = m.choose().unwrap();
            assert!(m.choose().is_none());
            assert!(m.selected(t, selection).is_none());
            assert!(matches!(m.panel, Panel::Failed(_)) == failed);
            assert!(matches!(m.panel, Panel::Closed) != failed);
            assert!(!m.loaded(t, preview(PACK.as_bytes())));
            assert_eq!(m.dismiss(), failed);
        }

        let path = std::env::current_dir().unwrap().join("selected.toml");
        let stale = m.choose().unwrap();
        assert!(m.dismiss()); // Escape or navigate away while the native chooser is up.
        let current = m.choose().unwrap();
        for t in [stale, current, current] {
            let was_choosing = matches!(m.panel, Panel::Choosing);
            assert_eq!(m.selected(t, Ok(Some(vec![path.clone()]))).is_some(), t == current && was_choosing);
        }
        assert!(!m.loaded(stale, preview(PACK.as_bytes())));
        assert!(m.dismiss());
        assert!(!m.loaded(current, preview(PACK.as_bytes())));
        assert!(matches!(m.panel, Panel::Closed));
    }

    #[test]
    fn read_failure_never_retains_raw_metadata_or_a_previous_pack() {
        let path = std::env::current_dir().unwrap().join("private-fixture");
        let mut m = State::default();
        let old = m.choose().unwrap();
        assert!(m.selected(old, Ok(Some(vec![path.clone()]))).is_some());
        assert!(m.loaded(old, preview(PACK.as_bytes())));
        assert!(m.dismiss());
        let t = m.choose().unwrap();
        assert!(m.selected(t, Ok(Some(vec![path]))).is_some());
        assert!(m.loaded(t, Err("arbitrary text from private-fixture")));
        assert!(matches!(m.panel, Panel::Failed(msg) if !msg.contains("private-fixture")));
        assert!(!m.loaded(old, preview(PACK.as_bytes())));
        assert!(!m.loaded(t, preview(PACK.as_bytes())));
        assert!(m.dismiss());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn selected_pack_exposes_local_swatch_data_but_does_not_apply_it_or_write_files() {
        use purrminal_config::theme_pack::read_file;
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("private\nname.toml");
        let bytes = PACK.replace("Twilight 海岸", "Tabby Default");
        let config = dir.path().join("config.toml");
        fs::write(&file, &bytes).unwrap();
        fs::write(&config, "unrelated live state").unwrap();

        let mut m = State::default();
        let t = m.choose().unwrap();
        let selected = m.selected(t, Ok(Some(vec![file.clone()]))).unwrap();
        assert!(m.loaded(t, read_file(&selected)));
        let Panel::Ready(pack) = &m.panel else { panic!("expected read-only preview"); };
        assert_eq!((&*pack.id, &*pack.name, &*pack.version), ("studio.ocean", "Ocean 夜色", "1.0.0"));
        let row = &pack.themes[0];
        assert!(row.shares_bundled_name);
        assert_eq!((&*row.id, &*row.scheme.name), ("twilight", "Tabby Default"));
        assert_eq!((row.scheme.foreground.to_u32(), row.scheme.background.to_u32(), row.scheme.cursor.to_u32()),
            (0xc3d5df, 0x0b1b2a, 0xeecb8f));
        assert_eq!(row.scheme.colors.map(|c| c.to_u32()), [0x0b1b2a, 0xbe6369, 0x75a995, 0xd9b674,
            0x538ac0, 0x9275b3, 0x54a4a5, 0xc3d5df, 0x40576b, 0xed858b, 0x98c9ae, 0xf0cf92,
            0x76aee2, 0xba99d3, 0x7ac5c2, 0xeef5fa]);
        assert!(m.dismiss());
        assert_eq!(fs::read_to_string(config).unwrap(), "unrelated live state");
        assert_eq!(fs::read_to_string(file).unwrap(), bytes);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
