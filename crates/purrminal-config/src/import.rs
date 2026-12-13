//! Import of a Tabby `config.yaml` (Electron app, config versions 1..=8+).
//!
//! Ambiguous identities and malformed local launch options fail conversion
//! rather than selecting a different program or silently changing its invocation.
//! Other limitations are reported in [`ImportReport::warnings`]. SSH secrets are never copied:
//! Tabby keeps passwords in the OS keychain or its encrypted vault, and an
//! inline `options.password` is dropped with a warning.
use crate::*;
use purrminal_keymap::Platform;
use serde_yaml::Value;
use std::collections::{BTreeMap, BTreeSet};

mod color_scheme;
mod legacy;
mod local;
mod origins;
mod ssh_auth;
mod ssh_route;
mod split_layout;
mod tab_preferences;
use origins::FreshProfileOrigins;
pub use origins::{ProfileOrigin, SourceIdForm, SourceProvider, SourceTable};
pub use split_layout::{local_split_source, LocalSplitImportError, LocalSplitNode, SplitLayoutReason};

/// A skipped named layout; no recovery token or embedded pane data is retained.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitLayoutReview {
    pub source_row: usize,
    pub name: String,
    pub reason: SplitLayoutReason,
    pub was_default: bool,
}

fn split_layout_skip_reason(reason: SplitLayoutReason) -> &'static str {
    match reason {
        SplitLayoutReason::MissingToken => "no saved layout token",
        SplitLayoutReason::InvalidLayout => "invalid saved layout structure",
        SplitLayoutReason::UnsupportedPane => "contains a non-local or unrecognized pane",
        SplitLayoutReason::UnrepresentableGeometry => "split ratios cannot be represented",
        SplitLayoutReason::UnrepresentableDepth => "needs more than eight split levels in Purrminal",
        SplitLayoutReason::ValidLocalLayout => "ordinary profile conversion does not import named local layouts",
        SplitLayoutReason::ReviewLimit => "exceeds the offline inspection limit",
        SplitLayoutReason::LiveState => "contains session recovery state",
    }
}

#[cfg(test)]
mod hotkey_tests {
    use super::*;
    use purrminal_keymap::KeySequence;

    #[test]
    fn copy_import_omits_only_the_target_platform_default() {
        for (platform, default, other) in [
            (Platform::Linux, "Ctrl-Shift-C", "⌘-C"),
            (Platform::Windows, "Ctrl-Shift-C", "⌘-C"),
            (Platform::MacOS, "⌘-C", "Ctrl-Shift-C"),
        ] {
            for chord in [default, other] {
                let yaml = format!("hotkeys: {{copy: ['{chord}']}}");
                let root: Value = serde_yaml::from_str(&yaml).unwrap();
                let mut cfg = Config::default();
                Importer::default().hotkeys(&root, &mut cfg, platform);

                assert_eq!(
                    cfg.hotkeys.contains_key("copy"),
                    chord != default,
                    "{platform:?}: {chord}"
                );
                assert_eq!(
                    cfg.keymap(platform).get("copy"),
                    &[KeySequence::parse(chord).unwrap()],
                    "{platform:?}: {chord}"
                );
            }
        }
    }
}

#[cfg(test)]
mod split_import_tests {
    use super::*;

    #[test]
    fn skipped_default_layout_never_promotes_another_saved_command() {
        for (id, other) in [
            ("saved-layout", "  - { id: 'local:default', type: local, options: { command: UNRELATED } }\n"),
            ("local:default", ""),
        ] {
            let yaml = format!(r#"terminal: {{ profile: '{id}' }}
hotkeys: {{ profile: {{ '{id}': [Ctrl-Alt-F10] }} }}
profiles:
{other}  - {{ id: 'local:default-2', type: local }}
  - {{ id: '{id}', name: Layout, type: split-layout, options: {{ recoveryToken: PRIVATE_STATE }} }}
  - {{ id: another, name: Layout, type: split-layout }}
"#);
            let report = import_tabby_yaml(&yaml).unwrap();
            let row = if other.is_empty() { 2 } else { 3 };
            assert_eq!(report.split_layout_reviews, [
                SplitLayoutReview { source_row: row, name: "Layout".into(), reason: SplitLayoutReason::InvalidLayout, was_default: true },
                SplitLayoutReview { source_row: row + 1, name: "Layout".into(), reason: SplitLayoutReason::MissingToken, was_default: false },
            ]);
            assert_eq!(report.skipped_profiles, ["Layout", "Layout"]);
            assert_eq!(report.warnings.len(), 3);
            assert!(report.warnings.last().unwrap().contains("default named split layout"));
            let default = report.config.default_profile.as_deref().unwrap();
            assert_eq!(default, "local:default-3");
            assert_eq!(report.fallback_added.as_deref(), Some(default));
            assert_eq!(report.config.profile(default).unwrap().kind, ProfileKind::Local(LocalOptions::default()));
            // Profile shortcuts are currently inactive and retained verbatim.
            // Don't rebind a source shortcut to the newly generated profile.
            assert!(report.config.hotkeys.contains_key(&format!("profile.{id}")));
            assert!(!report.config.hotkeys.contains_key(&format!("profile.{default}")));
            assert!(!format!("{report:?}").contains("PRIVATE_STATE"));
            if !other.is_empty() {
                assert_eq!(report.config.profile("local:default").unwrap().kind,
                    ProfileKind::Local(LocalOptions { command: "UNRELATED".into(), ..LocalOptions::default() }));
            }
        }
    }

    #[test]
    fn skipped_layout_retains_no_shell_id_even_when_not_the_default() {
        for (source_default, expected) in [("", "local:default-2"), ("terminal: { profile: good }\n", "good")] {
            let report = import_tabby_yaml(&format!("{source_default}profiles:\n  - {{type: split-layout, id: 'local:default'}}\n  - {{type: local, id: good}}\n")).unwrap();
            assert_eq!(report.config.default_profile.as_deref(), Some(expected));
            assert!(report.config.profile("local:default").is_none());
            assert!(!report.split_layout_reviews[0].was_default);
            assert_eq!(report.warnings.len(), 1);
        }
    }
}

/// Display-safe facts about a serial conversion. No device names, option
/// values, profile names or diagnostic strings are retained here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SerialImportReview {
    pub baudrate_fell_back: bool,
    pub stream_mode_skipped: bool,
    pub send_newlines_fell_back: bool,
    pub receive_newlines_fell_back: bool,
    pub unsupported_framing: bool,
}

#[derive(Debug, Clone)]
pub struct ImportReport {
    profile_origins: FreshProfileOrigins,
    pub config: Config,
    pub warnings: Vec<String>,
    /// Profiles with serial import warnings, keyed by the final imported ID.
    /// These decorate the existing warnings; they are not additional warnings.
    pub serial_reviews: BTreeMap<String, SerialImportReview>,
    /// Named layouts shown in the offline preview, in source order.
    pub split_layout_reviews: Vec<SplitLayoutReview>,
    /// ID of a fallback local profile added by the importer, not present in the source.
    pub fallback_added: Option<String>,
    /// Profile names skipped because their type is not supported.
    pub skipped_profiles: Vec<String>,
}

impl ImportReport {
    /// Anonymous source positions captured during this import, not inferred
    /// from the mutable output config or its profile IDs.
    pub fn profile_origins(&self) -> &[ProfileOrigin] {
        self.profile_origins.rows()
    }

    /// One-based slot at the instant of conversion, if the importer added a
    /// fallback. A generated fallback has no source row.
    pub fn fallback_output_row(&self) -> Option<usize> {
        self.profile_origins.fallback_output_row()
    }

    /// Rows from the source in a fresh import report, with their output config indices.
    /// These are not YAML row numbers or persistent origin metadata.
    /// Excludes only the shell this conversion added. A source row with an allocated
    /// ID still counts; neither that ID nor a literal ID proves identity across devices.
    pub fn source_profile_rows(&self) -> impl Iterator<Item = (usize, &Profile)> + Clone + '_ {
        let fallback = self.fallback_added.as_deref();
        self.config.profiles.iter().enumerate()
            .filter(move |(_, profile)| Some(profile.id.as_str()) != fallback)
    }
}

/// Before migration, Tabby replaces the outer document with the config
/// inside its vault when `encrypted` is set. Outer profile-like fields are
/// not a plaintext fallback. A separate credentials vault in an otherwise
/// clear config, on the other hand, need not be opened to import profiles.
/// https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-core/src/services/config.service.ts#L440-L529
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TabbySourceError {
    #[error("cannot import a fully encrypted Tabby configuration; use a separate unencrypted copy containing only the settings you want to import")]
    Encrypted,
    #[error("the top-level Tabby encrypted flag must be a boolean or null")]
    InvalidEncryptionFlag,
    #[error("expand top-level YAML merge keys in a separate copy before importing")]
    RootMerge,
    #[error("cannot import color scheme at {field}: {reason}; fix a copy of the source YAML")]
    ColorScheme { field: &'static str, reason: &'static str },
    #[error("cannot import color scheme at {field} row {row}: {reason}; fix a copy of the source YAML")]
    ColorSchemeRow { field: &'static str, row: usize, reason: &'static str },
}

fn require_clear_source(root: &Value) -> Result<(), TabbySourceError> {
    // serde_yaml's Value does not expand merge keys. Ignoring a root merge
    // can hide the encryption marker and/or the real settings. Do not
    // traverse vault contents or try to interpret or decrypt them.
    if root.get("<<").is_some() {
        return Err(TabbySourceError::RootMerge);
    }
    match root.get("encrypted") {
        None | Some(Value::Null | Value::Bool(false)) => Ok(()),
        Some(Value::Bool(true)) => Err(TabbySourceError::Encrypted),
        Some(_) => Err(TabbySourceError::InvalidEncryptionFlag),
    }
}

pub fn import_tabby_yaml(text: &str) -> Result<ImportReport, ConfigError> {
    let mut root: Value = serde_yaml::from_str(text)?;
    if !root.is_mapping() {
        return Err(ConfigError::TabbyYamlMustBeMapping);
    }
    require_clear_source(&root)?;
    let mut importer = Importer::default();
    if let Some(rows) = get(&root, "profiles").and_then(Value::as_sequence) {
        for (i, row) in rows.iter().enumerate() {
            importer.origins.capture(SourceTable::Profiles, i + 1, row);
        }
    }
    legacy::normalize(&mut root, &mut importer)?;
    let reserved_ids = reserve_profile_ids(&root)?;
    importer.run(&root, reserved_ids)
}

pub fn import_tabby_file(path: &std::path::Path) -> Result<ImportReport, ConfigError> {
    let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.into(),
        source,
    })?;
    import_tabby_yaml(&text)
}

fn get<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.')
        .try_fold(v, |v, k| v.get(k))
        .filter(|v| !v.is_null())
}
fn s(v: &Value, path: &str) -> Option<String> {
    get(v, path).and_then(string_value)
}
fn string_value(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}
fn b(v: &Value, path: &str) -> Option<bool> {
    get(v, path).and_then(Value::as_bool)
}
fn f(v: &Value, path: &str) -> Option<f64> {
    get(v, path).and_then(number_value)
}
fn number_value(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}
fn checked_u32(x: f64) -> Option<u32> {
    if !(0.0..=u32::MAX as f64).contains(&x) || x.fract() != 0.0 {
        return None;
    }
    Some(x as u32)
}
// Never resolve an old reference to a newly generated identity just because
// the name happens to be available in the converted output.
fn reserve_profile_ids(root: &Value) -> Result<BTreeSet<String>, ConfigError> {
    let mut reserved = BTreeSet::from(["local:default".to_owned()]);
    if let Some(default) = s(root, "terminal.profile") {
        reserved.insert(default);
    }
    if let Some(hotkeys) = get(root, "hotkeys").and_then(Value::as_mapping) {
        for (action, value) in hotkeys {
            match action.as_str() {
                Some("profile") => {
                    if let Some(profiles) = value.as_mapping() {
                        reserved.extend(profiles.keys().filter_map(Value::as_str).map(str::to_owned));
                    }
                }
                Some(action) => {
                    if let Some(id) = action.strip_prefix("profile.") {
                        reserved.insert(id.to_owned());
                    }
                }
                None => {}
            }
        }
    }
    let mut explicit = BTreeMap::new();
    if let Some(profiles) = get(root, "profiles").and_then(Value::as_sequence) {
        for (index, profile) in profiles.iter().enumerate() {
            if let Some(id) = s(profile, "id") {
                let second = index + 1;
                if let Some(first) = explicit.insert(id.clone(), second) {
                    return Err(ConfigError::DuplicateImportedProfileId { id, first, second });
                }
                reserved.insert(id);
            }
            if s(profile, "type").as_deref() == Some("ssh") {
                if let Some(jump) = s(profile, "options.jumpHost") {
                    reserved.insert(jump);
                }
            }
        }
    }
    Ok(reserved)
}

fn allocate_import_id(reserved: &mut BTreeSet<String>, base: String) -> String {
    if reserved.insert(base.clone()) {
        return base;
    }
    for suffix in 2usize.. {
        let id = format!("{base}-{suffix}");
        if reserved.insert(id.clone()) {
            return id;
        }
    }
    unreachable!()
}

const SSH_ENDPOINT_KEYS: [&str; 3] = ["host", "user", "port"];

// Pre-v3 connections keep their stricter, endpoint-only policy: a
// name-based jump in a legacy default is not a modern profile ID.
fn has_other_ssh_defaults(layer: &Value) -> bool {
    unhandled_ssh_defaults(layer, SshDefaults::EndpointOnly)
}

enum SshDefaults {
    EndpointOnly,
    Transport,
    Profile,
}

fn unhandled_ssh_defaults(layer: &Value, scope: SshDefaults) -> bool {
    let Some(fields) = layer.as_mapping() else {
        return !layer.is_null();
    };
    fields.iter().any(|(key, value)| match key.as_str() {
        Some("disableDynamicTitle") => !matches!(scope, SshDefaults::Profile),
        Some("options") => {
            let Some(options) = value.as_mapping() else { return !value.is_null() };
            options.keys().any(|key| match key.as_str() {
                Some(k) if SSH_ENDPOINT_KEYS.contains(&k) => false,
                Some(k) if !matches!(scope, SshDefaults::EndpointOnly) => {
                    k != "term" && !ssh_route::KEYS.contains(&k) && !ssh_auth::KEYS.contains(&k)
                }
                _ => true,
            })
        }
        _ => true,
    })
}

// Accept integral YAML numbers (including 9600.0) and decimal integer strings,
// but never round a fraction or wrap an overflow into a different endpoint.
fn option_uint(v: &Value) -> Option<u32> {
    if let Some(s) = v.as_str() {
        return s.parse().ok();
    }
    v.as_f64().and_then(checked_u32)
}

/// Match Tabby's resolveSSHTerminalType: do not coerce YAML numbers or booleans.
/// JavaScript trim includes BOM, but not Unicode NEXT LINE (U+0085).
fn ssh_terminal_type(value: Option<&Value>, default: String) -> String {
    value.and_then(Value::as_str)
        .map(|s| s.trim_matches(|c: char| c == '\u{feff}' || (c != '\u{85}' && c.is_whitespace())))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or(default)
}

fn option_port(v: &Value) -> Option<u16> {
    u16::try_from(option_uint(v)?).ok()
}

fn ssh_route_port(
    value: Option<&Value>,
    allow_zero: bool,
    row: usize,
    field: impl FnOnce() -> String,
) -> Result<u16, ConfigError> {
    value.and_then(option_port).filter(|n| allow_zero || *n != 0)
        .ok_or_else(|| ConfigError::InvalidSshRouteOption {
            row,
            field: field(),
            expected: if allow_zero { "an integer port in 0..=65535" } else { "an integer port in 1..=65535" },
        })
}

fn option_newlines(v: &Value) -> Option<Newlines> {
    if v.is_null() {
        return Some(Newlines::Keep);
    }
    match v.as_str()? {
        "cr" => Some(Newlines::Cr),
        "lf" => Some(Newlines::Lf),
        "crlf" => Some(Newlines::Crlf),
        "strip" => Some(Newlines::Strip),
        "implicit_cr" => Some(Newlines::ImplicitCr),
        "implicit_lf" => Some(Newlines::ImplicitLf),
        _ => None,
    }
}

/// Three immutable option maps, ordered profile → direct group → global.
struct ProfileOptionFields<'a> {
    layers: [Option<&'a Value>; 3],
    provider: &'static str,
    row: usize,
}

impl<'a> ProfileOptionFields<'a> {
    fn get(&self, field: &str) -> Option<&'a Value> {
        // Do not use get(): an explicit null leaf masks lower layers in Tabby.
        self.layers.iter().flatten().find_map(|map| map.get(field))
    }

    fn serial_remaps_backspace(&self) -> bool {
        // Tabby builds a nested proxy from the merged defaults. Malformed
        // containers can hide an explicit override, so only diagnose plain layers.
        fn plain(value: &Value) -> Option<&serde_yaml::Mapping> {
            let Value::Mapping(map) = value else { return None };
            map.keys().all(|key| matches!(key, Value::String(s)
                if s != "<<" && s != "__nonStructural")).then_some(map)
        }

        let mut remapped = false;
        for options in self.layers.iter().rev().flatten() {
            let Some(options) = plain(options) else { return false };
            let Some(input) = options.get("input") else { continue };
            let Some(input) = plain(input) else { return false };
            match input.get("backspace") {
                None => {}
                Some(Value::Null) => remapped = false,
                Some(Value::String(s)) => match s.as_str() {
                    "ctrl-h" | "delete" => remapped = true,
                    "backspace" | "ctrl-?" => remapped = false,
                    _ => return false,
                },
                Some(_) => return false,
            }
        }
        remapped
    }

    fn warn(&self, importer: &mut Importer, field: &str, message: &str) {
        // Only static field names and source row indices, never option contents.
        importer.warn(format!(
            "{} profile at source row {}: options.{field} {message}", self.provider, self.row
        ));
    }

    /// Preserve a port reset, but never coerce a malformed port into a real
    /// endpoint or silently inherit a different one. Zero fails validation.
    fn tcp_port(&self, importer: &mut Importer, default: u16) -> u16 {
        match self.get("port") {
            None | Some(Value::Null) => default,
            Some(v) => option_port(v)
                .filter(|n| *n != 0)
                .unwrap_or_else(|| {
                    self.warn(importer, "port", "is not a valid TCP port; set the port before connecting");
                    0
                }),
        }
    }

    fn read<T>(
        &self,
        importer: &mut Importer,
        field: &str,
        default: T,
        parse: impl FnOnce(&Value) -> Option<T>,
    ) -> T {
        let Some(value) = self.get(field) else { return default };
        parse(value).unwrap_or_else(|| {
            self.warn(importer, field, "cannot be represented; using the native default");
            default
        })
    }
}

#[derive(Default)]
struct Importer {
    origins: FreshProfileOrigins,
    warnings: Vec<String>,
    serial_reviews: BTreeMap<String, SerialImportReview>,
    split_layout_reviews: Vec<SplitLayoutReview>,
    source_owns_shell_id: bool,
    skipped: Vec<String>,
}

impl Importer {
    fn warn(&mut self, msg: impl Into<String>) {
        self.warnings.push(msg.into());
    }

    fn run(mut self, root: &Value, mut reserved: BTreeSet<String>) -> Result<ImportReport, ConfigError> {
        let mut cfg = Config {
            profiles: vec![],
            ..Config::default()
        };
        if get(root, "vault").is_some() {
            self.warn("Tabby vault is present; stored secrets were not imported");
        }
        self.appearance(root, &mut cfg);
        self.terminal(root, &mut cfg);
        let profile_schemes = color_scheme::import(root, &mut cfg.appearance, &mut self)?;
        self.hotkeys(root, &mut cfg, Platform::current());
        self.ssh_global(root, &mut cfg);
        self.groups(root, &mut cfg);
        let selector = get(root, "terminal.profile");
        let source_default = selector.and_then(Value::as_str).filter(|id| !id.trim().is_empty());
        self.profiles(root, &mut cfg, &mut reserved, source_default, profile_schemes)?;

        // Resolve only a source selection against imported rows, before adding
        // any generated ID. An absent or unresolved selector must never launch
        // an unrelated saved program/connection just because it uses the stock ID.
        let mut selected = source_default.filter(|id| cfg.profile(id).is_some()).map(str::to_owned);
        let saved_local = cfg.profile("local:default")
            .is_some_and(|p| matches!(p.kind, ProfileKind::Local(_)));
        let fallback_added = if selected.is_some() && saved_local {
            None
        } else {
            let mut shell = Profile::default_local();
            if self.source_owns_shell_id {
                // Preserve even a skipped row's identity (including shortcuts)
                // rather than attaching the generated shell to that source ID.
                shell.id = allocate_import_id(&mut reserved, shell.id);
            }
            if selected.is_none() {
                let fallback_id = &shell.id;
                if let Some(row) = self.split_layout_reviews.iter()
                    .find(|layout| layout.was_default).map(|layout| layout.source_row)
                {
                    self.warn(format!("default named split layout at profile row {row} was not imported; using the local shell profile {fallback_id:?}"));
                } else if let Some(id) = source_default {
                    // local:default with no source row is the stock shell itself.
                    if id != fallback_id {
                        self.warn(format!("default profile {id:?} was not imported; using {fallback_id:?}"));
                    }
                } else if selector.is_some() {
                    self.warn(format!("terminal.profile must be a non-empty text profile ID; using {fallback_id:?}"));
                }
                selected = Some(shell.id.clone());
            }
            let added = shell.id.clone();
            cfg.profiles.insert(0, shell);
            self.origins.prepend_fallback();
            Some(added)
        };
        cfg.default_profile = selected;
        Ok(ImportReport {
            profile_origins: self.origins,
            config: cfg,
            warnings: self.warnings,
            serial_reviews: self.serial_reviews,
            split_layout_reviews: self.split_layout_reviews,
            fallback_added,
            skipped_profiles: self.skipped,
        })
    }

    fn appearance(&mut self, root: &Value, cfg: &mut Config) {
        let a = &mut cfg.appearance;
        // Tabby's tab strip tests !accessibility.animations. An explicit null
        // is therefore off, unlike a missing leaf which defaults to true.
        if let Some(section) = get(root, "accessibility") {
            a.reduced_motion = match section.get("animations") {
                Some(Value::Bool(enabled)) => !enabled,
                Some(Value::Null) => true,
                None if section.is_mapping() && section.get("<<").is_none() => false,
                // A malformed section/leaf or unexpanded merge could hide an
                // opt-out. Prefer less motion and never echo the source value.
                _ => {
                    self.warn("accessibility.animations could not be read; enabling reduced motion. Set animations explicitly to true or false in a copy of the YAML");
                    true
                }
            };
        }
        // Original Tabby saves its interface language at the YAML root.
        a.language = get(root, "language")
            .and_then(Value::as_str)
            .filter(|tag| !tag.trim().is_empty())
            .map(str::to_owned);
        if let Some(x) = f(root, "appearance.opacity") {
            a.opacity = x as f32;
        }
        if let Some(x) = b(root, "appearance.vibrancy") {
            a.vibrancy = x;
        }
        a.cycle_tabs = match get(root, "appearance").and_then(|v| v.get("cycleTabs")) {
            Some(Value::Bool(enabled)) => Some(*enabled),
            Some(Value::Null) => Some(false),
            _ => None,
        };
        match s(root, "appearance.tabsLocation").as_deref() {
            Some("top") | None => {}
            Some("bottom") => a.tabs_location = TabsLocation::Bottom,
            Some("left") => a.tabs_location = TabsLocation::Left,
            Some("right") => a.tabs_location = TabsLocation::Right,
            Some(o) => self.warnings.push(format!("unknown tabsLocation {o:?}")),
        }
        let a = &mut cfg.appearance;
        match s(root, "appearance.colorSchemeMode").as_deref() {
            Some("light") => a.color_scheme_mode = ColorSchemeMode::Light,
            Some("auto") => a.color_scheme_mode = ColorSchemeMode::Auto,
            _ => {}
        }
    }

    fn terminal(&mut self, root: &Value, cfg: &mut Config) {
        // Tabby's ConfigProxy defaults a missing root key, but an explicit
        // null is falsey for both restoring and saving tabs.
        if let Some(v) = root.get("recoverTabs").filter(|v| v.is_bool() || v.is_null()) {
            cfg.terminal.recover_tabs = v.as_bool().unwrap_or(false);
        }
        let Some(t) = get(root, "terminal") else { return };
        {
            let a = &mut cfg.appearance;
            if let Some(x) = s(t, "font") {
                a.font = x;
            }
            a.fallback_font = s(t, "fallbackFont").or(a.fallback_font.take());
            if let Some(x) = f(t, "fontSize") {
                a.font_size = x as f32;
            }
            for (key, weight) in [
                ("fontWeight", &mut a.font_weight),
                ("fontWeightBold", &mut a.font_weight_bold),
            ] {
                let Some(raw) = get(t, key) else { continue };
                match number_value(raw).filter(|n| crate::valid_font_weight(*n)) {
                    Some(n) => *weight = n as u16,
                    None => self.warn(format!("invalid terminal.{key}; expected an integer from 100 to 900, using the default weight")),
                }
            }
            if let Some(x) = f(t, "linePadding") {
                a.line_padding = x as f32;
            }
            if let Some(x) = b(t, "ligatures") {
                a.ligatures = x;
            }
            // Tabby defaults a missing leaf to true; xterm treats explicit null as off.
            match t.get("cursorBlink") {
                Some(Value::Bool(blink)) => a.cursor_blink = *blink,
                Some(Value::Null) => a.cursor_blink = false,
                _ => {}
            }
            if let Some(x) = b(t, "hideTabIndex") {
                a.hide_tab_index = x;
            }
            if let Some(x) = b(t, "hideCloseButton") {
                a.hide_close_button = x;
            }
        }
        match s(t, "cursor").as_deref() {
            Some("beam" | "bar") => cfg.appearance.cursor = CursorShape::Beam,
            Some("underline") => cfg.appearance.cursor = CursorShape::Underline,
            _ => {}
        }
        let o = &mut cfg.terminal;
        if get(t, "focusFollowsMouse").is_some_and(|v| v.as_bool() != Some(false)) {
            self.warn(
                "terminal.focusFollowsMouse was not imported; moving the mouse does not switch pane focus. Check the active pane before typing.",
            );
        }
        if let Some(raw) = get(t, "paneResizeStep") {
            match number_value(raw).filter(|n| crate::valid_pane_resize_step(*n)) {
                Some(step) => o.pane_resize_step = step,
                None => self.warnings.push("invalid terminal.paneResizeStep; using the default step".into()),
            }
        }
        if let Some(raw) = get(t, "scrollbackLines") {
            match number_value(raw).and_then(checked_u32) {
                Some(lines) => o.scrollback_lines = lines,
                None => self.warn("invalid terminal.scrollbackLines; expected an integer from 0 to 4294967295, using the default line count"),
            }
        }
        o.bell = match s(t, "bell").as_deref() {
            Some("visual") => Bell::Visual,
            Some("audible") => {
                self.warn(
                    "terminal.bell is set to audible in the source, but Purrminal does not play bell sounds. Choose Visual in Settings for an on-screen cue.",
                );
                Bell::Audible
            }
            _ => o.bell,
        };
        o.right_click = match s(t, "rightClick").as_deref() {
            Some("paste") => RightClick::Paste,
            Some("clipboard") => RightClick::Clipboard,
            Some("off") => RightClick::Off,
            Some("menu") => RightClick::Menu,
            _ => o.right_click,
        };
        let bools: [(&str, &mut bool); 9] = [
            ("pasteOnMiddleClick", &mut o.paste_on_middle_click),
            ("copyOnSelect", &mut o.copy_on_select),
            ("bracketedPaste", &mut o.bracketed_paste),
            ("altIsMeta", &mut o.alt_is_meta),
            ("scrollOnInput", &mut o.scroll_on_input),
            ("warnOnMultilinePaste", &mut o.warn_on_multiline_paste),
            ("trimWhitespaceOnPaste", &mut o.trim_whitespace_on_paste),
            (
                "drawBoldTextInBrightColors",
                &mut o.draw_bold_text_in_bright_colors,
            ),
            ("showBuiltinProfiles", &mut o.show_builtin_profiles),
        ];
        for (k, slot) in bools {
            if let Some(x) = b(t, k) {
                *slot = x;
            }
        }
        if b(t, "copyAsHTML") == Some(true) {
            self.warn(
                "terminal.copyAsHTML was not imported; terminal selections are copied as plain text only.",
            );
        }
        if get(t, "replaceNewlinesWithSpacesOnPaste").is_some_and(|v| v.as_bool() != Some(false)) {
            let tip = if o.warn_on_multiline_paste {
                ""
            } else {
                " Set terminal.warn_on_multiline_paste = true in TOML to ask first on the normal screen."
            };
            self.warn(format!(
                "terminal.replaceNewlinesWithSpacesOnPaste was not imported; pasted line breaks may submit commands instead of becoming spaces.{tip}"
            ));
        }
        match get(t, "wordSeparator") {
            Some(Value::String(chars)) => {
                o.word_separator.clone_from(chars);
                let supported = chars.len() <= MAX_WORD_SEPARATOR_BYTES;
                o.use_word_separator = Some(supported);
                if !supported {
                    self.warn("terminal.wordSeparator exceeds 256 UTF-8 bytes; retained but disabled");
                }
            }
            Some(_) => self.warn("invalid terminal.wordSeparator; expected a string, using default selection boundaries"),
            None => {}
        }
        if let Some(x) = f(t, "minimumContrastRatio") {
            o.minimum_contrast_ratio = x as f32;
        }
    }

    fn hotkeys(&mut self, root: &Value, cfg: &mut Config, platform: Platform) {
        let Some(map) = get(root, "hotkeys").and_then(Value::as_mapping) else {
            return;
        };
        self.hotkey_branch(map, None, cfg, &purrminal_keymap::default_keymap(platform));
    }

    // Tabby v1.0.238 HotkeysService.getHotkeysConfigRecursive treats a
    // scalar string as one alternative and recursively joins namespace keys.
    // Arrays inside the alternatives list are ordered multi-stroke chords.
    fn hotkey_branch(
        &mut self,
        map: &serde_yaml::Mapping,
        prefix: Option<&str>,
        cfg: &mut Config,
        default: &purrminal_keymap::Keymap,
    ) {
        for (key, value) in map {
            let Some(key) = key.as_str() else { continue };
            if key == "__nonStructural" {
                continue;
            }
            if key == "<<" {
                self.warn("hotkeys: YAML merge keys were not imported; expand them in a separate copy before importing");
                continue;
            }
            let action = match prefix {
                Some(prefix) => format!("{prefix}.{key}"),
                None => key.to_owned(),
            };
            if let Value::Mapping(branch) = value {
                self.hotkey_branch(branch, Some(&action), cfg, default);
                continue;
            }
            let items = match value {
                Value::Sequence(items) => items.as_slice(),
                Value::Null => &[],
                _ => std::slice::from_ref(value),
            };
            let mut bindings = Vec::new();
            let mut parsed = Vec::new();
            for item in items {
                let Some(binding) = hotkey_binding(item) else { continue };
                if let Ok(sequence) = purrminal_keymap::KeySequence::from_strokes(binding.strokes()) {
                    bindings.push(binding);
                    parsed.push(sequence);
                }
            }
            if bindings.len() != items.len() {
                self.warn(format!("hotkey {action}: skipped invalid bindings in full; use a keystroke string or a list of keystroke strings for each alternative"));
            }
            // Keep an explicit disable, even for an action that the core
            // keymap doesn't bind: the desktop may add its own default.
            if bindings.is_empty() || default.get(&action) != parsed.as_slice() {
                cfg.hotkeys.insert(action, bindings);
            } else {
                cfg.hotkeys.remove(&action);
            }
        }
    }

    fn ssh_global(&mut self, root: &Value, cfg: &mut Config) {
        if let Some(x) = b(root, "ssh.verifyHostKeys") {
            cfg.ssh.verify_host_keys = x;
        }
        if let Some(x) = b(root, "ssh.warnOnClose") {
            cfg.ssh.warn_on_close = x;
        }
        if let Some(x) = s(root, "ssh.agentPath") {
            cfg.ssh.agent_socket = Some(x);
        }
        if get(root, "ssh.knownHosts")
            .and_then(Value::as_sequence)
            .is_some_and(|s| !s.is_empty())
        {
            self.warn("Tabby's in-config known hosts were not imported; hosts will be re-verified on first connect");
        }
    }

    fn groups(&mut self, root: &Value, cfg: &mut Config) {
        let Some(seq) = get(root, "groups").and_then(Value::as_sequence) else {
            return;
        };
        for g in seq {
            let id = s(g, "id").unwrap_or_default();
            let name = s(g, "name").unwrap_or_else(|| id.clone());
            if id.is_empty() {
                self.warn(format!("group {name:?} has no id; skipped"));
                continue;
            }
            cfg.groups.push(ProfileGroup {
                id,
                name,
                parent_group_id: s(g, "parentGroupId"),
                icon: s(g, "icon"),
                color: s(g, "color"),
            });
        }
    }

    fn resolve_group(
        cfg: &mut Config,
        raw: &str,
        declared_count: usize,
        reserved_ids: &mut BTreeSet<String>,
        legacy_local_name: bool,
    ) -> String {
        // A pre-v5 local group name denotes a flat group, not a stale declared
        // identity. Other profiles keep their ID/parent lookups.
        let by_name = if legacy_local_name {
            &cfg.groups[declared_count..]
        } else {
            if cfg.groups[..declared_count].iter().any(|g| g.id == raw) {
                return raw.into();
            }
            &cfg.groups[..]
        };
        if let Some(g) = by_name.iter().find(|g| g.name == raw) {
            return g.id.clone();
        }
        let base = format!(
            "imported:{}",
            raw.to_lowercase().replace(char::is_whitespace, "-")
        );
        let id = allocate_import_id(reserved_ids, base);
        cfg.groups.push(ProfileGroup {
            id: id.clone(),
            name: raw.into(),
            ..Default::default()
        });
        id
    }

    fn profiles(
        &mut self,
        root: &Value,
        cfg: &mut Config,
        reserved: &mut BTreeSet<String>,
        source_default: Option<&str>,
        mut profile_schemes: BTreeMap<usize, String>,
    ) -> Result<(), ConfigError> {
        let Some(seq) = get(root, "profiles").and_then(Value::as_sequence) else {
            return Ok(());
        };
        let declared_count = cfg.groups.len();
        // Do not let an allocated ID satisfy a different profile's literal
        // reference or turn an unresolved parent into a generated group.
        let mut group_ids: BTreeSet<_> = cfg.groups.iter()
            .flat_map(|g| std::iter::once(g.id.clone()).chain(g.parent_group_id.clone()))
            .chain(seq.iter().filter_map(|p| s(p, "group").filter(|g| !g.is_empty())))
            .collect();
        // Defaults use raw source group IDs, not resolved legacy display names
        // or ancestry. Like Tabby's find(), the first matching declaration wins.
        let mut source_groups = BTreeMap::new();
        let mut merge_hidden_group_id = false;
        if let Some(groups) = root.get("groups").and_then(Value::as_sequence) {
            for group in groups {
                if let Some(id) = group.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    // A later group with a hidden ID cannot shadow an earlier
                    // exact match. Keep only the uncertainty that preceded it.
                    source_groups.entry(id).or_insert((group, merge_hidden_group_id));
                } else if group.get("id").is_none() && group.get("<<").is_some() {
                    merge_hidden_group_id = true;
                }
            }
        }
        let defaults = |provider: &str, id: Option<&str>| {
            let (group, _) = source_groups.get(id?)?;
            let group = group.get("defaults")?;
            group.get(provider)
        };
        let global = root.get("profileDefaults");
        // Pre-v5 Tabby rebuilt groups from profile names, discarding the old
        // declarations and their defaults. A versionless modern fragment stays
        // modern; actual normalized legacy rows identify an old source.
        let groups_rebuilt_by_name = match root.get("version") {
            None | Some(Value::Null) => self.origins.rows().iter()
                .any(|row| row.table != SourceTable::Profiles),
            Some(v) => option_uint(v).is_some_and(|v| v < 5),
        };
        let mut inherited_jumps = Vec::new();
        for (i, p) in seq.iter().enumerate() {
            let ty = s(p, "type").unwrap_or_default();
            let id = s(p, "id");
            self.source_owns_shell_id |= id.as_deref() == Some("local:default");
            let name = s(p, "name").unwrap_or_else(|| format!("Profile {}", i + 1));
            let mut serial_review = None;
            // A pre-v5 profile's group is a display name, even when its text
            // collides with a discarded group's ID. Never inherit that group's
            // command/arguments/environment or its tab preferences.
            let defaults_group_id = p.get("group").and_then(Value::as_str)
                .filter(|id| !groups_rebuilt_by_name && !id.is_empty());
            let kind = match ty.as_str() {
                "local" => {
                    let group = defaults("local", defaults_group_id);
                    let layers = [Some(p), group, global.and_then(|g| g.get("local"))]
                        .map(|layer| layer.and_then(|l| l.get("options")));
                    ProfileKind::Local(ProfileOptionFields {
                        layers, provider: "local", row: i + 1,
                    }.local(self)?)
                }
                "ssh" => {
                    let group_id = p.get("group").and_then(Value::as_str);
                    if merge_hidden_group_id && group_id.is_some_and(|id| !id.is_empty()) {
                        return Err(ssh_route::error(i + 1, "transport", "specified with explicit group IDs, not YAML merge keys"));
                    }
                    let group = group_id.and_then(|id| source_groups.get(id)).map(|&(group, _)| group);
                    ssh_route::check_sources(i + 1, p, group, global)?;
                    let group_defaults = group.and_then(|g| get(g, "defaults.ssh"));
                    let global_defaults = global.and_then(|g| get(g, "ssh"));
                    let scope = if defaults_group_id.is_some() { SshDefaults::Profile } else { SshDefaults::Transport };
                    if group_defaults.is_some_and(|g| unhandled_ssh_defaults(g, scope))
                        || global_defaults.is_some_and(|g| unhandled_ssh_defaults(g, SshDefaults::Profile))
                    {
                        self.warn(format!(
                            "profile {name:?}: some SSH defaults were not inherited; review settings before connecting"
                        ));
                    }
                    let options = self.ssh(p, group_defaults, global_defaults, i + 1)?;
                    if options.jump_host.is_some() && p.get("options").and_then(|o| o.get("jumpHost")).is_none() {
                        // Do not guess whether an old by-name default denotes
                        // a modern ID even if an unrelated row happens to match.
                        if root.get("version").is_some_and(|v| !v.is_null() && option_uint(v).is_none_or(|n| n < 3)) {
                            return Err(ssh_route::error(i + 1, "jumpHost", "a modern profile ID; upgrade the legacy default in Tabby first"));
                        }
                        inherited_jumps.push((cfg.profiles.len(), i + 1));
                    }
                    self.warn_inactive_ssh_options(i, p, &options);
                    ProfileKind::Ssh(options)
                }
                "serial" => {
                    let group = defaults("serial", defaults_group_id);
                    let layers = [Some(p), group, global.and_then(|g| g.get("serial"))]
                        .map(|layer| layer.and_then(|l| l.get("options")));
                    let (options, review) = self.serial(ProfileOptionFields {
                        layers, provider: "serial", row: i + 1,
                    });
                    serial_review = review;
                    ProfileKind::Serial(options)
                }
                "telnet" => {
                    let group = defaults("telnet", defaults_group_id);
                    let layers = [Some(p), group, global.and_then(|g| g.get("telnet"))]
                        .map(|layer| layer.and_then(|l| l.get("options")));
                    ProfileKind::Telnet(self.telnet(ProfileOptionFields {
                        layers, provider: "telnet", row: i + 1,
                    }))
                }
                "split-layout" => {
                    let reason = split_layout::assess(p.get("options").unwrap_or(&Value::Null));
                    let source_row = i + 1;
                    let was_default = id.as_deref().is_some_and(|id| Some(id) == source_default);
                    self.warn(format!("named split layout at profile row {source_row}: {}; skipped", split_layout_skip_reason(reason)));
                    self.skipped.push(name);
                    let name = p.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
                    self.split_layout_reviews.push(SplitLayoutReview { source_row, name, reason, was_default });
                    continue;
                }
                other => {
                    self.warn(format!(
                        "profile {name:?}: type {other:?} is not supported; skipped"
                    ));
                    self.skipped.push(name);
                    continue;
                }
            };
            let id = id.unwrap_or_else(|| allocate_import_id(reserved, format!("{ty}:imported:{i}")));
            if let Some(review) = serial_review {
                self.serial_reviews.insert(id.clone(), review);
            }
            let mut prof = Profile::new(&id, &name, kind);
            prof.icon = s(p, "icon");
            prof.color = s(p, "color");
            let legacy_local_name = ty == "local" && groups_rebuilt_by_name;
            if let Some(g) = s(p, "group").filter(|g| {
                !g.is_empty() && (!legacy_local_name || !g.trim().is_empty())
            }) {
                prof.group = Some(Self::resolve_group(
                    cfg, &g, declared_count, &mut group_ids, legacy_local_name,
                ));
            }
            let serial_or_telnet = matches!(ty.as_str(), "serial" | "telnet");
            let direct_group = defaults_group_id.and_then(|id| source_groups.get(id)).copied();
            // Do not relax the existing local-shell ambiguity policy: its
            // session-end fallback keeps the scrollback on an uncertain match.
            let uncertain_group = defaults_group_id.is_some() && if serial_or_telnet {
                direct_group.map_or(merge_hidden_group_id, |(_, hidden_before)| hidden_before)
            } else {
                merge_hidden_group_id
            };
            let preferences = tab_preferences::TabPreferences {
                provider: &ty,
                profile: p,
                group: direct_group.map(|(group, _)| group),
                globals: global,
                uncertain_group,
            };
            prof.disable_dynamic_title = preferences.fixed_title(prof.disable_dynamic_title).unwrap_or_else(|()| {
                self.warn(format!("{ty} profile at source row {}: disableDynamicTitle could not be read; keeping the profile title. Set the flag explicitly to true or false in a copy of the YAML", i + 1));
                true
            });
            if ty == "local" {
                prof.behavior_on_session_end = preferences.session_end().unwrap_or_else(|()| {
                    self.warn(format!("local profile at source row {}: behaviorOnSessionEnd is unreadable or unsupported for a local shell; keeping the ended tab open. Set auto, keep or close explicitly in a copy of the YAML", i + 1));
                    SessionEndBehavior::Keep
                });
            } else if serial_or_telnet {
                prof.behavior_on_session_end = preferences.session_end().unwrap_or_else(|()| {
                    self.warn(format!("{ty} profile at source row {}: behaviorOnSessionEnd could not be read; keeping the ended tab open. Set auto, keep, close or reconnect explicitly in a copy of the YAML", i + 1));
                    SessionEndBehavior::Keep
                });
            } else {
                prof.behavior_on_session_end = match s(p, "behaviorOnSessionEnd").as_deref() {
                    Some("keep") => SessionEndBehavior::Keep,
                    Some("reconnect") => SessionEndBehavior::Reconnect,
                    Some("close") => SessionEndBehavior::Close,
                    _ => SessionEndBehavior::Auto,
                };
            }
            prof.weight = f(p, "weight").map(|x| x as i32).unwrap_or(0);
            prof.color_scheme = profile_schemes.remove(&i);
            cfg.profiles.push(prof);
            self.origins.converted(i, cfg.profiles.len());
        }
        ssh_route::check_inherited_jumps(&cfg.profiles, seq, &inherited_jumps)
    }

    fn warn_inactive_ssh_options(&mut self, index: usize, p: &Value, options: &SshOptions) {
        let inactive: Vec<_> = [
            (options.x11, "x11"),
            (options.cwd.is_some() && get(p, "options.cwd").is_some_and(Value::is_string), "cwd"),
            (options.skip_banner, "skipBanner"),
        ].into_iter().filter_map(|(enabled, key)| enabled.then_some(key)).collect();
        if !inactive.is_empty() {
            let origin = self.origins.rows()[index];
            self.warn(format!(
                "{} row {}: native SSH sessions do not apply these imported settings: {}",
                origin.table.path(), origin.source_row, inactive.join(", ")
            ));
        }
    }

    fn ssh(
        &mut self,
        p: &Value,
        group_defaults: Option<&Value>,
        global_defaults: Option<&Value>,
        row: usize,
    ) -> Result<SshOptions, ConfigError> {
        let d = SshOptions::default();
        let endpoint = ProfileOptionFields {
            layers: [Some(p), group_defaults, global_defaults]
                .map(|layer| layer.and_then(|l| l.get("options"))),
            provider: "ssh", row,
        };
        let (auth, private_keys) = endpoint.ssh_auth()?;
        if endpoint.get("password").is_some_and(|v| !v.is_null()) {
            self.warn(format!("SSH profile at source row {row}: inline password dropped (secrets are never imported)"));
        }
        let port = endpoint.tcp_port(self, d.port);
        let mut timing = |field: &'static str| {
            let value = p.get("options")?.get(field).filter(|v| !v.is_null())?;
            let parsed = option_uint(value);
            if parsed.is_none() {
                endpoint.warn(self, field, "must be an integer in 0..=4294967295; using the native default");
            }
            parsed
        };
        let mut options = SshOptions {
            host: endpoint.get("host").and_then(string_value).unwrap_or_default(),
            port,
            user: endpoint.ssh_username(d.user)?,
            auth,
            private_keys,
            keepalive_interval: timing("keepaliveInterval").unwrap_or(d.keepalive_interval),
            keepalive_count_max: timing("keepaliveCountMax").unwrap_or(d.keepalive_count_max),
            ready_timeout: timing("readyTimeout"),
            agent_forward: b(p, "options.agentForward").unwrap_or(false),
            x11: b(p, "options.x11").unwrap_or(false),
            term: ssh_terminal_type(endpoint.get("term"), d.term),
            cwd: s(p, "options.cwd").filter(|c| !c.is_empty()),
            skip_banner: b(p, "options.skipBanner").unwrap_or(false),
            ..Default::default()
        };
        endpoint.set_ssh_routes(&mut options)?;
        Ok(options)
    }

    fn serial(&mut self, src: ProfileOptionFields<'_>) -> (SerialOptions, Option<SerialImportReview>) {
        let before = self.warnings.len();
        let mut review = SerialImportReview::default();
        let d = SerialOptions::default();
        let baud = src.get("baudrate");
        let baudrate = baud.and_then(option_uint).filter(|n| *n > 0);
        if baudrate.is_none() {
            review.baudrate_fell_back = true;
            let prompt = baud.is_none_or(|v| {
                v.is_null() || v.as_bool() == Some(false) || v.as_f64() == Some(0.0) || v.as_str() == Some("")
            });
            let message = if prompt {
                "prompts on open in Tabby; Purrminal uses 115200 unless you set a rate before connecting"
            } else {
                "cannot be represented; set the rate before connecting (native default: 115200)"
            };
            src.warn(self, "baudrate", message);
        }
        let port = src.get("port").and_then(Value::as_str).unwrap_or_default().to_owned();
        if port.is_empty() {
            src.warn(self, "port", "has no fixed device; choose a device before connecting");
        }

        if src.serial_remaps_backspace() {
            src.warn(self, "input.backspace", "remapping is not imported; plain Backspace sends 0x7F");
        }
        for key in ["inputMode", "outputMode"] {
            if src.get(key).is_some_and(|v| !v.is_null()) {
                review.stream_mode_skipped = true;
                src.warn(self, key, "is not supported; this stream mode was not imported");
            }
        }
        if src.get("xany").is_some_and(|v| !v.is_null() && v.as_bool() != Some(false)) {
            src.warn(self, "xany", "is not supported");
        }
        if src.get("scripts").is_some_and(|v| !v.is_null() && v.as_sequence().is_none_or(|s| !s.is_empty())) {
            src.warn(self, "scripts", "is not supported; login scripts were not imported");
        }
        let options = SerialOptions {
            port,
            baudrate: baudrate.unwrap_or(d.baudrate),
            databits: src.read(self, "databits", d.databits, |v| {
                u8::try_from(option_uint(v)?).ok()
            }),
            stopbits: src.read(self, "stopbits", d.stopbits, |v| {
                stop_bits::StopBits::from_f64(number_value(v)?)
            }),
            parity: src.read(self, "parity", d.parity, |v| match v.as_str()? {
                "none" => Some(Parity::None),
                "even" => Some(Parity::Even),
                "odd" => Some(Parity::Odd),
                "mark" => Some(Parity::Mark),
                "space" => Some(Parity::Space),
                _ => None,
            }),
            rtscts: src.read(self, "rtscts", d.rtscts, Value::as_bool),
            xon: src.read(self, "xon", d.xon, Value::as_bool),
            xoff: src.read(self, "xoff", d.xoff, Value::as_bool),
            // Tabby input = keyboard → device; native input = device → terminal.
            input_newlines: src.read(self, "outputNewlines", Newlines::Keep, |v| {
                let mode = option_newlines(v);
                review.receive_newlines_fell_back = mode.is_none();
                mode
            }),
            output_newlines: src.read(self, "inputNewlines", Newlines::Keep, |v| {
                let mode = option_newlines(v);
                review.send_newlines_fell_back = mode.is_none();
                mode
            }),
            slow_send: src.read(self, "slowSend", d.slow_send, Value::as_bool),
        };
        // Keep valid source settings even where the present transport cannot
        // reproduce them. Never turn an unsupported framing into an openable one.
        if options.stopbits == stop_bits::StopBits::OnePointFive {
            review.unsupported_framing = true;
            src.warn(self, "stopbits", "is saved, but this framing cannot be opened by the native serial backend");
        }
        if matches!(options.parity, Parity::Mark | Parity::Space) {
            review.unsupported_framing = true;
            src.warn(self, "parity", "is saved, but this framing cannot be opened by the native serial backend");
        }
        if options.rtscts && (options.xon || options.xoff) {
            src.warn(self, "rtscts", "takes precedence over software flow control in the native serial backend");
        } else if options.xon != options.xoff {
            src.warn(self, "xon/xoff", "is saved, but native software flow control enables both directions");
        }
        (options, (self.warnings.len() != before).then_some(review))
    }

    fn telnet(&mut self, src: ProfileOptionFields<'_>) -> TelnetOptions {
        let host = match src.get("host") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(_) => {
                src.warn(self, "host", "is not a hostname; set the host before connecting");
                String::new()
            }
        };
        let port = src.tcp_port(self, 23);
        let input_mode = match src.get("inputMode") {
            None => TelnetInputMode::LocalEcho, // provider default, not explicit null
            Some(Value::Null) => TelnetInputMode::Normal,
            Some(v) => match v.as_str() {
                Some("normal") => TelnetInputMode::Normal,
                Some("local-echo") => TelnetInputMode::LocalEcho,
                Some("readline") => TelnetInputMode::Readline,
                Some("readline-hex") => TelnetInputMode::ReadlineHex,
                _ => {
                    src.warn(self, "inputMode", "is not supported; normal input will be used");
                    TelnetInputMode::Normal
                }
            },
        };
        // Tabby names directions from the terminal's perspective. In particular,
        // its provider forces CRLF on received data only; an explicit null
        // masks that provider default and keeps the original bytes.
        let output_newlines = src.read(self, "inputNewlines", Newlines::Keep, option_newlines);
        let input_newlines = match src.get("outputNewlines") {
            None => Newlines::Crlf,
            Some(v) => option_newlines(v).unwrap_or_else(|| {
                src.warn(self, "outputNewlines", "cannot be represented; incoming line endings are kept");
                Newlines::Keep
            }),
        };
        let output_mode = match src.get("outputMode") {
            None | Some(Value::Null) => TelnetOutputMode::Normal,
            Some(v) if v.as_str() == Some("hex") => TelnetOutputMode::Hex,
            Some(_) => {
                src.warn(self, "outputMode", "is not supported; received data will use normal terminal display");
                TelnetOutputMode::Normal
            }
        };
        if src.get("scripts").is_some_and(|v| !v.is_null() && v.as_sequence().is_none_or(|s| !s.is_empty())) {
            src.warn(self, "scripts", "is not supported; login scripts were not imported");
        }
        TelnetOptions { host, port, input_mode, output_mode, input_newlines, output_newlines }
    }
}

/// Never filter out a bad stroke inside a chord: doing so can activate an
/// entirely different (shorter) shortcut, e.g. on a destructive action.
fn hotkey_binding(item: &Value) -> Option<Hotkey> {
    match item {
        Value::String(key) => Some(Hotkey::Single(key.clone())),
        Value::Sequence(strokes) if !strokes.is_empty() => {
            let keys: Option<Vec<_>> = strokes.iter().map(|v| v.as_str().map(str::to_owned)).collect();
            keys.map(Hotkey::Sequence)
        }
        _ => None,
    }
}
