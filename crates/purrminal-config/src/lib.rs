//! Configuration for purrminal.
//!
//! * [`Config`] mirrors the concepts of Tabby's `config.yaml`: profiles
//!   (local shell, SSH, serial, telnet), groups, hotkeys, appearance and
//!   terminal options.
//! * Stored as TOML ([`Config::load`] / [`Config::save`]); every field has a
//!   default so partial files work, and older schema versions are migrated.
//! * [`validate`](Config::validate) reports problems without refusing to load.
//! * [`import`] converts an existing Tabby `config.yaml`.

pub mod import;
pub mod theme_pack;
mod model;
mod validate;

pub use model::*;
pub use validate::{Issue, Severity};

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("reading {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("parsing {path}: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("serialising config: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("The settings file changed on disk. Your changes are temporary. Restart Purrminal to load the latest file.")]
    Changed,
    #[error("Another Purrminal process is saving settings. Try again.")]
    SaveBusy,
    #[error("This edit would discard unsupported fields. Use a compatible version to save it.")]
    UnsupportedEdit,
    #[error("config version {0} is newer than this build supports ({CURRENT_VERSION})")]
    TooNew(i64),
    #[error("settings version must be a non-negative integer")]
    InvalidVersion,
    #[error("duplicate Tabby profile ID {id:?} at profile rows {first} and {second}; fix the source YAML before importing")]
    DuplicateImportedProfileId {
        id: String,
        first: usize,
        second: usize,
    },
    #[error("local profile at source row {row}: options.{field} must be {expected}; fix the source YAML before importing")]
    InvalidLocalOption {
        row: usize,
        field: &'static str,
        expected: &'static str,
    },
    #[error("SSH profile at source row {row}: options.{field} must be {expected}; fix the source YAML before importing")]
    InvalidSshRouteOption {
        row: usize,
        // Generated solely from a known option name and optional list index.
        field: String,
        expected: &'static str,
    },
    #[error("SSH profile at source row {row}: options.{field} must be {expected}; fix a copy of the source YAML before importing")]
    InvalidSshAuthOption {
        row: usize,
        // Never retain a key reference, unsupported value or other source text.
        field: &'static str,
        expected: &'static str,
    },
    #[error("Tabby configuration YAML must contain a mapping at the top level")]
    TabbyYamlMustBeMapping,
    #[error(transparent)]
    TabbySource(#[from] import::TabbySourceError),
    #[error("cannot import legacy Tabby configuration: {0}")]
    LegacyTabbySource(&'static str),
    #[error("cannot import legacy Tabby terminal.profiles row {row}: {reason}")]
    LegacyTabbyRow { row: usize, reason: &'static str },
    #[error("parsing Tabby YAML: {0}")]
    Yaml(#[from] serde_yaml::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("duplicate profile ID {0:?}")]
pub struct AmbiguousProfileId(String);

#[derive(Debug, thiserror::Error)]
enum JumpChainError {
    #[error("unknown profile {0:?}")]
    UnknownRoot(String),
    #[error(transparent)]
    AmbiguousRoot(AmbiguousProfileId),
    #[error("unknown jump host profile {0:?}")]
    UnknownHop(String),
    #[error("jump host: {0}")]
    AmbiguousHop(AmbiguousProfileId),
    #[error("jump host {0:?} is not an SSH profile")]
    NonSsh(String),
    #[error("jump host chain forms a cycle at {0:?}")]
    Cycle(String),
}

/// `$XDG_CONFIG_HOME/purrminal/config.toml` (Linux), the Application
/// Support folder on macOS, `%APPDATA%` on Windows.
pub fn default_config_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("purrminal").join("config.toml"))
}

/// Where Tabby itself keeps `config.yaml` on this platform.
pub fn tabby_config_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("tabby").join("config.yaml"))
}

fn config_dir() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        env("APPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        env("XDG_CONFIG_HOME").or_else(|| env("HOME").map(|h| h.join(".config")))
    }
}

impl Config {
    /// Parses TOML text, applying defaults and migrations.
    pub fn from_toml_str(text: &str) -> Result<Self, toml::de::Error> {
        let value: toml::Table = text.parse()?;
        let version = supported_version(&value)
            .map_err(<toml::de::Error as serde::de::Error>::custom)?;
        Self::from_versioned_table(value, version)
    }

    fn from_versioned_table(mut value: toml::Table, version: u32) -> Result<Self, toml::de::Error> {
        migrate(&mut value, version);
        toml::Value::Table(value).try_into()
    }

    pub fn to_toml_string(&self) -> Result<String, toml::ser::Error> {
        toml::to_string_pretty(self)
    }

    /// Loads `path`, or returns defaults if it does not exist.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        Self::load_with_snapshot(path).map(|(config, _)| config)
    }

    /// Load and retain the exact on-disk text that was parsed (or absence).
    pub fn load_with_snapshot(path: &Path) -> Result<(Self, Option<String>), ConfigError> {
        let Some(text) = read_config_text(path)? else {
            return Ok((Self::default(), None));
        };
        let parse_error = |source| ConfigError::Parse {
            path: path.into(),
            source,
        };
        let value: toml::Table = text.parse().map_err(&parse_error)?;
        let version = supported_version(&value)?;
        let config = Self::from_versioned_table(value, version).map_err(parse_error)?;
        Ok((config, Some(text)))
    }

    /// Writes atomically (temp file + rename) and creates parent dirs.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.save_inner(path, None).map(drop)
    }

    /// Compare the current file with the loaded or last saved snapshot before
    /// replacing it. For current-schema snapshots, retain unknown keys directly
    /// at the root or in appearance, terminal and ssh. Retain opaque profile,
    /// group and palette lists as a whole, refusing edits to those lists.
    /// Return the exact new snapshot on success.
    pub fn save_if_unchanged(
        &self,
        path: &Path,
        expected: Option<&str>,
    ) -> Result<String, ConfigError> {
        self.save_inner(path, Some(expected))
    }

    fn save_inner(
        &self,
        path: &Path,
        expected: Option<Option<&str>>,
    ) -> Result<String, ConfigError> {
        let io = |source| ConfigError::Io {
            path: path.into(),
            source,
        };
        let text = match expected.flatten() {
            Some(snapshot) => self.to_toml_preserving_snapshot(snapshot)?,
            None => self.to_toml_string()?,
        };
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        fs::create_dir_all(dir).map_err(io)?;
        // Keep the sibling lock file in place so all Tabby writers lock the
        // same inode, including while the configuration is atomically replaced.
        let lock_name = sibling_with_suffix(path, ".lock");
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_name)
            .map_err(io)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Err(ConfigError::SaveBusy),
            Err(std::fs::TryLockError::Error(error)) => return Err(io(error)),
        }
        // Exclusive, same-directory staging: write and sync before the final
        // snapshot check. On Unix tempfile creates an owner-private inode.
        let mut staged = tempfile::Builder::new().prefix(".purrminal-config-").tempfile_in(dir).map_err(io)?;
        staged.write_all(text.as_bytes()).map_err(io)?;
        staged.as_file().sync_all().map_err(io)?;
        // The lock coordinates Tabby writers. Check existing snapshots just
        // before replacement; external editors are not a compare-and-swap.
        if let Some(Some(expected)) = expected {
            let actual = read_config_text(path).map_err(|error| match error {
                ConfigError::Io { source, .. }
                    if source.kind() == std::io::ErrorKind::InvalidData =>
                {
                    ConfigError::Changed
                }
                error => error,
            })?;
            if actual.as_deref() != Some(expected) {
                return Err(ConfigError::Changed);
            }
        }
        publish_staged(staged, path, matches!(expected, Some(None)))?;
        Ok(text)
    }

    fn to_toml_preserving_snapshot(&self, snapshot: &str) -> Result<String, ConfigError> {
        let mut original: toml::Table = snapshot.parse().map_err(|_| ConfigError::Changed)?;
        let version = supported_version(&original)?;
        if version != CURRENT_VERSION || self.version != CURRENT_VERSION {
            return Ok(self.to_toml_string()?);
        }

        // Compare the original keys with the representation of the *loaded*
        // model, not the edited one: a recognized Option may now be cleared.
        let old = Self::from_versioned_table(original.clone(), version)
            .map_err(|_| ConfigError::Changed)?;
        let collections = [
            ("profiles", old.profiles == self.profiles),
            ("groups", old.groups == self.groups),
            (
                "custom_color_schemes",
                old.appearance.custom_color_schemes == self.appearance.custom_color_schemes,
            ),
        ];
        let mut known = toml::Table::try_from(old)?;
        let mut protected = Vec::new();
        for (key, unchanged) in collections {
            let Some(raw) = collection_table(&mut original, key).and_then(|t| t.remove(key)) else {
                continue;
            };
            let model = collection_table(&mut known, key)
                .and_then(|t| t.get(key))
                .ok_or(ConfigError::Changed)?;
            let scope = if key == "profiles" { RowScope::Profiles } else { RowScope::Other };
            if has_unrecognized_keys(&raw, model, scope) {
                if !unchanged {
                    return Err(ConfigError::UnsupportedEdit);
                }
                protected.push((key, raw));
            }
        }

        fn take_table(table: &mut toml::Table, key: &str) -> toml::Table {
            match table.remove(key) {
                Some(toml::Value::Table(table)) => table,
                _ => toml::Table::new(),
            }
        }
        let sections = ["appearance", "terminal", "ssh"].map(|name| {
            let mut fields = take_table(&mut original, name);
            let known_fields = take_table(&mut known, name);
            fields.retain(|key, _| !known_fields.contains_key(key));
            (name, fields)
        });
        original.retain(|key, _| !known.contains_key(key));

        if protected.is_empty()
            && original.is_empty()
            && sections.iter().all(|(_, fields)| fields.is_empty())
        {
            return Ok(self.to_toml_string()?);
        }

        // Treat unknown values as opaque; do not merge known tables or arrays.
        let mut saved = toml::Table::try_from(self)?;
        for (key, rows) in protected {
            collection_table(&mut saved, key)
                .ok_or(ConfigError::Changed)?
                .insert(key.into(), rows);
        }
        for (name, fields) in sections {
            if fields.is_empty() {
                continue;
            }
            let mut target = take_table(&mut saved, name);
            for (key, value) in fields {
                target.entry(key).or_insert(value);
            }
            saved.insert(name.into(), toml::Value::Table(target));
        }
        for (key, value) in original {
            saved.entry(key).or_insert(value);
        }
        Ok(toml::to_string_pretty(&saved)?)
    }

    /// The SSH profiles a connection to `id` hops through, outermost first.
    /// Errors on unknown or ambiguous IDs, non-SSH jump profiles and cycles.
    pub fn jump_chain(&self, id: &str) -> Result<Vec<&Profile>, String> {
        self.jump_chain_typed(id).map_err(|error| error.to_string())
    }

    fn jump_chain_typed(&self, id: &str) -> Result<Vec<&Profile>, JumpChainError> {
        let mut chain: Vec<&Profile> = vec![];
        let mut seen = vec![id.to_string()];
        let mut cur = self
            .resolve_profile(id)
            .map_err(JumpChainError::AmbiguousRoot)?
            .ok_or_else(|| JumpChainError::UnknownRoot(id.to_owned()))?;
        loop {
            let ProfileKind::Ssh(o) = &cur.kind else {
                return Err(JumpChainError::NonSsh(cur.id.clone()));
            };
            let Some(j) = &o.jump_host else { break };
            if seen.contains(j) {
                return Err(JumpChainError::Cycle(j.clone()));
            }
            seen.push(j.clone());
            cur = self
                .resolve_profile(j)
                .map_err(JumpChainError::AmbiguousHop)?
                .ok_or_else(|| JumpChainError::UnknownHop(j.clone()))?;
            chain.push(cur);
        }
        chain.reverse();
        Ok(chain)
    }

    /// Resolve a stable ID. Distinguish absence from multiple matches.
    pub fn resolve_profile(&self, id: &str) -> Result<Option<&Profile>, AmbiguousProfileId> {
        let mut matches = self.profiles.iter().filter(|p| p.id == id);
        let first = matches.next();
        if matches.next().is_some() {
            return Err(AmbiguousProfileId(id.to_owned()));
        }
        Ok(first)
    }

    /// A profile is usable by ID only when it is unique.
    pub fn profile(&self, id: &str) -> Option<&Profile> {
        self.resolve_profile(id).ok().flatten()
    }

    pub fn has_ambiguous_default(&self) -> bool {
        self.default_profile.as_deref().is_some_and(|id| self.resolve_profile(id).is_err())
    }

    /// Ephemeral profiles must not share an ID with a saved connection.
    pub fn fresh_profile_id(&self, base: &str) -> String {
        let mut id = base.to_owned();
        let mut suffix = 0;
        while self.profiles.iter().any(|p| p.id == id) {
            suffix += 1;
            id = format!("{base}:{suffix}");
        }
        id
    }

    /// A fresh built-in shell, independent of saved commands and the default ID.
    pub fn builtin_local_profile(&self) -> Profile {
        let mut local = Profile::default_local();
        local.id = self.fresh_profile_id(&local.id);
        local.builtin_local = true;
        local
    }

    /// A conflicting explicit default may point to arbitrary commands or remote
    /// connections. Open only the built-in shell, never another saved command.
    /// A missing or unset default retains the first unique local fallback.
    pub fn default_profile(&self) -> Profile {
        if let Some(id) = self.default_profile.as_deref() {
            match self.resolve_profile(id) {
                Ok(Some(profile)) => return profile.clone(),
                Err(_) => return self.builtin_local_profile(),
                Ok(None) => {}
            }
        }
        self.profiles.iter()
            .find(|p| matches!(p.kind, ProfileKind::Local(_)) && self.profile(&p.id).is_some())
            .cloned()
            .unwrap_or_else(|| self.builtin_local_profile())
    }

    /// Profiles in `group_id` (or ungrouped with `None`), sorted by weight then name.
    pub fn profiles_in_group(&self, group_id: Option<&str>) -> Vec<&Profile> {
        let mut v: Vec<_> = self
            .profiles
            .iter()
            .filter(|p| p.group.as_deref() == group_id)
            .collect();
        v.sort_by(|a, b| a.weight.cmp(&b.weight).then_with(|| a.name.cmp(&b.name)));
        v
    }

    /// Platform defaults overlaid with the user's `hotkeys` overrides.
    /// Unparseable entries are skipped (they show up in `validate`).
    pub fn keymap(&self, platform: purrminal_keymap::Platform) -> purrminal_keymap::Keymap {
        let mut km = purrminal_keymap::default_keymap(platform);
        for (action, items) in &self.hotkeys {
            let seqs = items
                .iter()
                .filter_map(|h| purrminal_keymap::KeySequence::from_strokes(h.strokes()).ok())
                .collect();
            km.set(action, seqs);
        }
        km
    }

    /// Resolves a scheme by name: custom schemes first, then built-ins.
    pub fn find_color_scheme(&self, name: &str) -> Option<purrminal_themes::ColorScheme> {
        self.appearance
            .custom_color_schemes
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(name.trim()))
            .and_then(|c| c.to_scheme().ok())
            .or_else(|| purrminal_themes::find_scheme(name).cloned())
    }

    /// Scheme for `profile` (its override, else the global one for `dark`),
    /// falling back to Tabby's default if the name is unknown.
    pub fn color_scheme_for(
        &self,
        profile: Option<&Profile>,
        dark: bool,
    ) -> purrminal_themes::ColorScheme {
        let global = if dark {
            &self.appearance.color_scheme
        } else {
            &self.appearance.light_color_scheme
        };
        profile
            .and_then(|p| p.color_scheme.as_deref())
            .and_then(|n| self.find_color_scheme(n))
            .or_else(|| self.find_color_scheme(global))
            .unwrap_or_else(|| {
                if dark {
                    purrminal_themes::tabby_default()
                } else {
                    purrminal_themes::tabby_default_light()
                }
            })
    }
}

impl CustomColorScheme {
    pub fn to_scheme(&self) -> Result<purrminal_themes::ColorScheme, String> {
        let p = |what: &str, s: &str| {
            purrminal_themes::Rgb::parse(s).ok_or_else(|| format!("{what}: bad color {s:?}"))
        };
        if self.colors.len() != 16 {
            return Err(format!("expected 16 colors, found {}", self.colors.len()));
        }
        let mut colors = [purrminal_themes::Rgb::new(0, 0, 0); 16];
        for (i, c) in self.colors.iter().enumerate() {
            colors[i] = p(&format!("color{i}"), c)?;
        }
        Ok(purrminal_themes::ColorScheme {
            name: self.name.clone(),
            foreground: p("foreground", &self.foreground)?,
            background: p("background", &self.background)?,
            cursor: p("cursor", &self.cursor)?,
            colors,
        })
    }

    pub fn from_scheme(s: &purrminal_themes::ColorScheme) -> Self {
        Self {
            name: s.name.clone(),
            foreground: s.foreground.to_string(),
            background: s.background.to_string(),
            cursor: s.cursor.to_string(),
            colors: s.colors.iter().map(|c| c.to_string()).collect(),
        }
    }
}

fn collection_table<'a>(root: &'a mut toml::Table, key: &str) -> Option<&'a mut toml::Table> {
    if key == "custom_color_schemes" {
        root.get_mut("appearance")?.as_table_mut()
    } else {
        Some(root)
    }
}

#[derive(Clone, Copy)]
enum RowScope {
    Profiles,
    Profile,
    TelnetOptions,
    Other,
}

fn has_unrecognized_keys(raw: &toml::Value, model: &toml::Value, scope: RowScope) -> bool {
    use toml::Value;
    match (raw, model) {
        (Value::Table(source), Value::Table(known)) => source.iter().any(|(key, value)| {
            let Some(field) = known.get(key) else {
                // Explicit defaults for these fields are skipped by Serialize.
                return !matches!((scope, key.as_str()),
                    (RowScope::Profile, "tags" | "favorite") | (RowScope::TelnetOptions, "output_mode")
                );
            };
            let next = match (scope, key.as_str()) {
                (RowScope::Profile, "options")
                    if known.get("type").and_then(Value::as_str) == Some("telnet") =>
                    RowScope::TelnetOptions,
                _ => RowScope::Other,
            };
            has_unrecognized_keys(value, field, next)
        }),
        (Value::Array(source), Value::Array(known)) => {
            let row = if matches!(scope, RowScope::Profiles) { RowScope::Profile } else { RowScope::Other };
            source.len() != known.len()
                || source.iter().zip(known).any(|(a, b)| has_unrecognized_keys(a, b, row))
        }
        (Value::Table(_) | Value::Array(_), _) => true,
        _ => false,
    }
}

fn publish_staged(staged: tempfile::NamedTempFile, path: &Path, expected_absent: bool) -> Result<(), ConfigError> {
    let io = |source| ConfigError::Io { path: path.into(), source };
    if !expected_absent {
        // Keep the established replacement operation, including std::fs's
        // Windows rename behavior. keep() clears temporary file attributes.
        let (file, staged_path) = staged.keep().map_err(|failure| io(failure.error))?;
        drop(file);
        let result = fs::rename(&staged_path, path);
        if result.is_err() {
            let _ = fs::remove_file(staged_path);
        }
        return result.map_err(io);
    }

    // First Save and non-force import must not replace a destination that
    // appeared after the operation started, even if it bypassed our lock.
    staged.persist_noclobber(path).map(drop).map_err(|failure| {
        if failure.error.kind() == std::io::ErrorKind::AlreadyExists {
            ConfigError::Changed
        } else {
            io(failure.error)
        }
    })
}

fn sibling_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    name.into()
}

fn read_config_text(path: &Path) -> Result<Option<String>, ConfigError> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(ConfigError::Io {
            path: path.into(),
            source,
        }),
    }
}

fn supported_version(table: &toml::Table) -> Result<u32, ConfigError> {
    // Only an omitted version is automatically treated as legacy. Check the
    // original table before migration rewrites the marker and keep the TOML
    // integer width until after refusing newer schemas.
    let Some(raw) = table.get("version") else { return Ok(0) };
    let version = raw
        .as_integer()
        .filter(|v| *v >= 0)
        .ok_or(ConfigError::InvalidVersion)?;
    if version > i64::from(CURRENT_VERSION) {
        return Err(ConfigError::TooNew(version));
    }
    Ok(version as u32)
}

/// In-place upgrades of older on-disk layouts. A file without `version`
/// is version 0: the layout of purrminal's first scaffold (`src/config.rs`
/// in the app crate), i.e. top-level `color_scheme` / `color_schemes`,
/// `font`/`font_size`/`scrollback` under `[terminal]`, profiles identified by
/// name with their options inline, and `default_profile` holding a name.
fn migrate(t: &mut toml::Table, version: u32) {
    use toml::Value;
    if version < 1 {
        let mut app = match t.remove("appearance") {
            Some(Value::Table(a)) => a,
            _ => toml::Table::new(),
        };
        if let Some(v) = t.remove("color_scheme") {
            app.entry("color_scheme").or_insert(v);
        }
        if let Some(v) = t.remove("color_schemes") {
            app.entry("custom_color_schemes").or_insert(v);
        }
        if let Some(theme) = app.remove("theme") {
            app.entry("color_scheme").or_insert(theme);
        }
        if let Some(Value::Table(term)) = t.get_mut("terminal") {
            for k in ["font", "font_size", "cursor", "cursor_blink", "ligatures"] {
                if let Some(v) = term.remove(k) {
                    app.entry(k).or_insert(v);
                }
            }
            if let Some(v) = term.remove("scrollback") {
                term.entry("scrollback_lines").or_insert(v);
            }
        }
        if !app.is_empty() {
            t.insert("appearance".into(), Value::Table(app));
        }

        // Profiles: name-keyed with inline options → id + `options` table.
        let mut name_to_id: Vec<(String, String)> =
            vec![("Local shell".into(), "local:default".into())];
        if let Some(Value::Array(profiles)) = t.get_mut("profiles") {
            let mut used = std::collections::HashSet::new();
            for p in profiles.iter_mut() {
                let Value::Table(pt) = p else { continue };
                if pt.contains_key("id") || pt.contains_key("options") {
                    continue;
                }
                let ty = pt
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("local")
                    .to_string();
                let name = pt
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Profile")
                    .to_string();
                let slug: String = name
                    .chars()
                    .map(|c| {
                        if c.is_alphanumeric() {
                            c.to_ascii_lowercase()
                        } else {
                            '-'
                        }
                    })
                    .collect();
                let mut id = format!("{ty}:{slug}");
                let mut n = 1;
                while !used.insert(id.clone()) {
                    n += 1;
                    id = format!("{ty}:{slug}-{n}");
                }
                let mut opts = toml::Table::new();
                for key in pt.keys().cloned().collect::<Vec<_>>() {
                    if !["type", "name", "group", "icon", "color", "weight"].contains(&key.as_str())
                    {
                        if let Some(v) = pt.remove(&key) {
                            opts.insert(key, v);
                        }
                    }
                }
                if ty == "ssh" {
                    if let Some(v) = opts.remove("identity_file") {
                        opts.insert("private_keys".into(), Value::Array(vec![v]));
                    }
                    opts.remove("extra_args");
                    if !opts.contains_key("user") {
                        if let Ok(u) = std::env::var("USER") {
                            opts.insert("user".into(), Value::String(u));
                        }
                    }
                }
                pt.insert("id".into(), Value::String(id.clone()));
                pt.insert("options".into(), Value::Table(opts));
                name_to_id.push((name, id));
            }
        }
        if let Some(Value::String(d)) = t.get("default_profile") {
            if let Some((_, id)) = name_to_id.iter().rev().find(|(n, _)| n == d) {
                t.insert("default_profile".into(), Value::String(id.clone()));
            }
        }
    }
    t.insert(
        "version".into(),
        toml::Value::Integer(CURRENT_VERSION as i64),
    );
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod version_tests {
    use super::*;

    #[test]
    fn unsupported_schema_is_rejected_before_migration_and_file_is_unmodified() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        for version in [i64::from(CURRENT_VERSION) + 1, i64::from(u32::MAX) + 1, i64::MAX] {
            let text = format!("version = {version}\n[future_settings]\nkeep = 'untouched'\n");
            fs::write(&path, &text).unwrap();
            assert!(matches!(
                Config::load_with_snapshot(&path),
                Err(ConfigError::TooNew(actual)) if actual == version
            ));
            assert!(Config::from_toml_str(&text).is_err());
            assert_eq!(fs::read(&path).unwrap(), text.as_bytes());
        }
    }

    #[test]
    fn explicitly_malformed_version_is_not_legacy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        for invalid in ["-1", "'1'", "1.0", "true", "[1]", "{ value = 1 }"] {
            let text = format!("version = {invalid}\n[terminal]\nfont_size = 19\n");
            fs::write(&path, &text).unwrap();
            assert!(matches!(Config::load_with_snapshot(&path), Err(ConfigError::InvalidVersion)));
            assert!(Config::from_toml_str(&text).is_err());
            assert_eq!(fs::read(&path).unwrap(), text.as_bytes());
        }
    }

    #[test]
    fn absent_zero_and_current_schema_keep_their_original_interpretation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let legacy = "[terminal]\nfont_size = 19\n";
        let explicit_legacy = format!("version = 0\n{legacy}");
        let current = format!("version = {CURRENT_VERSION}\n[appearance]\nfont_size = 21\n");
        for (text, wanted) in [(legacy, 19.0), (&explicit_legacy, 19.0), (&current, 21.0)] {
            fs::write(&path, text).unwrap();
            let (config, snapshot) = Config::load_with_snapshot(&path).unwrap();
            assert_eq!(config.version, CURRENT_VERSION);
            assert_eq!(config.appearance.font_size, wanted);
            assert_eq!(snapshot.as_deref(), Some(text));
            assert_eq!(Config::from_toml_str(text).unwrap(), config);
        }
    }
}
