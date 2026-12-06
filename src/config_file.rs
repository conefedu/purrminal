//! Preserve the save permission associated with the startup configuration load.
use std::{cell::RefCell, path::PathBuf, rc::Rc};
use purrminal_config::{Config, ConfigError};

#[derive(Clone)]
pub(crate) enum ConfigFile {
    Writable {
        path: PathBuf,
        snapshot: Rc<RefCell<Option<String>>>,
    },
    LoadFailed(LoadBlocker),
    Unavailable,
}

/// A startup failure carries only safe data, never a path or parser detail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoadBlocker {
    NoPath,
    TooNew(i64),
    InvalidVersion,
    Malformed,
    Unreadable,
}

/// Safe recovery guidance shared by all Settings views in the same workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveFailure {
    Blocked,
    Changed,
    Busy,
    Other,
}

impl From<ConfigError> for SaveFailure {
    fn from(error: ConfigError) -> Self {
        match error {
            ConfigError::Changed => Self::Changed,
            ConfigError::SaveBusy => Self::Busy,
            _ => Self::Other,
        }
    }
}

impl SaveFailure {
    #[cfg(feature = "settings-ui")]
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Blocked => "Save unavailable",
            Self::Changed => "The settings file changed on disk. Your changes are temporary. Restart Purrminal to load the latest file.",
            Self::Busy => "Another Purrminal process is saving settings. Try again.",
            Self::Other => "Check that the settings folder is writable, then try again.",
        }
    }
}

impl ConfigFile {
    pub fn load(path: Option<PathBuf>) -> (Config, Self) {
        let Some(path) = path else {
            return (Config::default(), Self::Unavailable);
        };
        match Config::load_with_snapshot(&path) {
            // Missing is a normal first run, but a later creation counts as a change.
            Ok((config, snapshot)) => (
                config,
                Self::Writable {
                    path,
                    snapshot: Rc::new(RefCell::new(snapshot)),
                },
            ),
            Err(error) => {
                // TOML parse errors can contain source lines. Do not surface these.
                let reason = match error {
                    ConfigError::TooNew(version) => LoadBlocker::TooNew(version),
                    ConfigError::InvalidVersion => LoadBlocker::InvalidVersion,
                    ConfigError::Parse { .. } => LoadBlocker::Malformed,
                    _ => LoadBlocker::Unreadable,
                };
                log::warn!("Settings could not be loaded: {reason:?}");
                (Config::default(), Self::LoadFailed(reason))
            }
        }
    }

    /// Writable with no file on disk yet: the first launch for this config path.
    pub(crate) fn is_first_run(&self) -> bool {
        matches!(self, Self::Writable { snapshot, .. } if snapshot.borrow().is_none())
    }

    pub(crate) fn save_blocker(&self) -> Option<LoadBlocker> {
        match self {
            Self::Writable { .. } => None,
            Self::LoadFailed(reason) => Some(*reason),
            Self::Unavailable => Some(LoadBlocker::NoPath),
        }
    }

    pub(crate) fn save(&self, config: &Config) -> Result<PathBuf, SaveFailure> {
        let Self::Writable { path, snapshot } = self else {
            return Err(SaveFailure::Blocked);
        };
        let mut snapshot = snapshot.borrow_mut();
        let saved = config
            .save_if_unchanged(path, snapshot.as_deref())
            .map_err(SaveFailure::from)?;
        *snapshot = Some(saved);
        Ok(path.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use purrminal_config::{Hotkey, LocalOptions, Profile, ProfileKind};

    fn edit_font(config: &mut Config) {
        config.appearance.font_size += 2.0;
    }

    fn assert_unchanged(bytes: &[u8], expected: LoadBlocker) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, bytes).unwrap();

        let (mut config, file) = ConfigFile::load(Some(path.clone()));
        edit_font(&mut config);
        assert_eq!(file.save_blocker(), Some(expected));
        assert_eq!(file.clone().save_blocker(), Some(expected));
        assert_eq!(file.save(&config), Err(SaveFailure::Blocked));
        assert_eq!(fs::read(&path).unwrap(), bytes);
        // Inspect the entire disposable parent: no sibling lock or hidden
        // staging file should exist if Save was blocked before the write path.
        let entries: Vec<_> = fs::read_dir(dir.path()).unwrap()
            .map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(entries, [path.file_name().unwrap().to_os_string()]);
    }

    #[test]
    fn malformed_and_wide_future_versions_cannot_be_overwritten() {
        for version in ["-1", "'fixture-profile'", "1.0", "true"] {
            let bytes = format!("version = {version}\nopaque_key = 'unchanged'\n");
            assert_unchanged(bytes.as_bytes(), LoadBlocker::InvalidVersion);
        }
        assert_unchanged(b"version = 9223372036854775807\nopaque_key = 'unchanged'\n",
            LoadBlocker::TooNew(i64::MAX));
    }

    #[test]
    fn newer_config_survives_saving_default_edits() {
        assert_unchanged(
            b"version = 2\n\n[[profiles]]\nid = 'fixture-profile'\nname = 'Future'\n",
            LoadBlocker::TooNew(2),
        );
    }

    #[test]
    fn malformed_config_survives_saving_default_edits() {
        assert_unchanged(b"version = 1\nfixture-profile = [\n", LoadBlocker::Malformed);
    }

    #[test]
    fn unreadable_settings_destination_is_not_writable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::create_dir(&path).unwrap();
        let (config, file) = ConfigFile::load(Some(path.clone()));
        assert_eq!(file.save_blocker(), Some(LoadBlocker::Unreadable));
        assert!(file.save(&config).is_err());
        assert!(path.is_dir());
        assert!(!path.with_extension("toml.tmp").exists());
    }

    #[test]
    fn no_settings_path_is_distinct_from_an_absent_writable_file() {
        let (cfg, file) = ConfigFile::load(None);
        assert_eq!(file.save_blocker(), Some(LoadBlocker::NoPath));
        assert_eq!(file.save(&cfg), Err(SaveFailure::Blocked));
    }

    #[test]
    fn missing_config_allows_first_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new/config.toml");
        let (mut config, file) = ConfigFile::load(Some(path.clone()));
        edit_font(&mut config);
        assert_eq!(file.save_blocker(), None);
        assert_eq!(file.save(&config).unwrap(), path);
        assert_eq!(Config::load(&path).unwrap().appearance.font_size, config.appearance.font_size);
    }

    #[test]
    fn valid_config_saves_edits_without_losing_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut original = Config::default();
        original.profiles.push(Profile::new(
            "fixture-profile", "Test profile", ProfileKind::Local(LocalOptions::default()),
        ));
        original.hotkeys.insert("split-right".into(), vec![Hotkey::Single("Ctrl-Shift-S".into())]);
        original.save(&path).unwrap();

        let (mut config, file) = ConfigFile::load(Some(path.clone()));
        edit_font(&mut config);
        assert_eq!(file.save_blocker(), None);
        file.save(&config).unwrap();
        let actual = Config::load(&path).unwrap();
        assert_eq!(actual.profiles, original.profiles);
        assert_eq!(actual.hotkeys, original.hotkeys);
        assert_eq!(actual.appearance.font_size, config.appearance.font_size);
    }

    #[test]
    fn stale_window_cannot_erase_a_later_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let (mut first, file_a) = ConfigFile::load(Some(path.clone()));
        let (mut second, file_b) = ConfigFile::load(Some(path.clone()));
        let clone_a = file_a.clone();
        edit_font(&mut first);
        file_a.save(&first).unwrap();
        edit_font(&mut first);
        clone_a.save(&first).unwrap();

        let latest = fs::read(&path).unwrap();
        edit_font(&mut second);
        let err = file_b.save(&second).unwrap_err();
        assert_eq!(err, SaveFailure::Changed);
        assert_eq!(fs::read(&path).unwrap(), latest);
        assert_eq!(Config::load(&path).unwrap().appearance.font_size, first.appearance.font_size);
        assert!(!path.with_extension("toml.tmp").exists());
    }

    #[test]
    fn external_edits_and_deletion_are_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let before = b"version = 1\n[appearance]\nfont_size = 17.0\n";
        fs::write(&path, before).unwrap();
        let (mut config, file) = ConfigFile::load(Some(path.clone()));
        edit_font(&mut config);
        for changed in [
            b"version = 1\n[appearance]\nfont_size = 21.0\n".as_slice(),
            b"version = 1\n[appearance]\nfont_size = 17.0\n# Keep me\n",
            b"\xff",
        ] {
            fs::write(&path, changed).unwrap();
            let err = file.save(&config).unwrap_err();
            assert_eq!(err, SaveFailure::Changed);
            assert_eq!(fs::read(&path).unwrap(), changed);
            assert!(!path.with_extension("toml.tmp").exists());
        }
        fs::remove_file(&path).unwrap();
        assert_eq!(file.save(&config), Err(SaveFailure::Changed));
        assert!(!path.exists());
    }

    #[test]
    fn save_during_another_tabby_write_can_be_retried() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let (mut config, file) = ConfigFile::load(Some(path.clone()));
        edit_font(&mut config);

        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(dir.path().join("config.toml.lock"))
            .unwrap();
        lock.try_lock().unwrap();
        let error = file.save(&config).unwrap_err();
        assert_eq!(error, SaveFailure::Busy);
        assert!(!path.exists());
        assert!(!path.with_extension("toml.tmp").exists());

        drop(lock);
        file.save(&config).unwrap();
        assert_eq!(Config::load(&path).unwrap().appearance.font_size, config.appearance.font_size);
    }
}
