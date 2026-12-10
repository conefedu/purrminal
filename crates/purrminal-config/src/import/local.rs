use super::{ConfigError, Importer, LocalOptions, ProfileOptionFields, SessionEndBehavior};
use serde_yaml::{Mapping, Value};
use std::collections::BTreeMap;

/// Profile-level tab preferences, not launch options. Tabby's ConfigProxy
/// distinguishes an explicitly null leaf from a missing one.
pub(super) struct TabPreferences<'a> {
    pub profile: &'a Value,
    pub group: Option<&'a Value>,
    pub globals: Option<&'a Value>,
    pub uncertain_group: bool,
}

impl TabPreferences<'_> {
    fn field(&self, key: &str) -> Result<Option<&Value>, ()> {
        fn lookup<'a>(mut map: Option<&'a Value>, path: &[&str]) -> Result<Option<&'a Value>, ()> {
            for key in path {
                let Some(parent) = map.filter(|v| !v.is_null()) else { return Ok(None) };
                let plain = parent.as_mapping().ok_or(())?;
                map = plain.get(*key);
                // An explicit leaf wins over an unexpanded YAML merge; an
                // absent leaf behind one is not a reason to try a lower layer.
                if map.is_none() && plain.contains_key("<<") {
                    return Err(());
                }
            }
            Ok(map)
        }
        if let Some(v) = lookup(Some(self.profile), &[key])? {
            return Ok(Some(v));
        }
        if self.uncertain_group {
            return Err(());
        }
        if let Some(v) = lookup(self.group, &["defaults", "local", key])? {
            return Ok(Some(v));
        }
        lookup(self.globals, &["local", key])
    }

    pub(super) fn fixed_title(&self) -> Result<bool, ()> {
        match self.field("disableDynamicTitle")? {
            None | Some(Value::Null) => Ok(false),
            Some(Value::Bool(v)) => Ok(*v),
            _ => Err(()),
        }
    }

    pub(super) fn session_end(&self) -> Result<SessionEndBehavior, ()> {
        use SessionEndBehavior::*;
        match self.field("behaviorOnSessionEnd")? {
            None => Ok(Auto),
            // A local Tabby tab closes on 'close' or 'auto', not on null.
            Some(Value::Null) => Ok(Keep),
            Some(v) => match v.as_str() {
                Some("auto") => Ok(Auto),
                Some("close") => Ok(Close),
                Some("keep") => Ok(Keep),
                // Reconnect is offered for connectable profiles, not local shells.
                // Never silently discard the ended shell's scrollback.
                _ => Err(()),
            },
        }
    }
}

impl ProfileOptionFields<'_> {
    fn invalid_local(&self, field: &'static str, expected: &'static str) -> ConfigError {
        // Never print command strings, arguments, environment keys/values or paths.
        ConfigError::InvalidLocalOption { row: self.row, field, expected }
    }

    fn local_text(&self, field: &'static str) -> Result<Option<String>, ConfigError> {
        match self.get(field) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value.as_str().map(|s| Some(s.to_owned()))
                .ok_or_else(|| self.invalid_local(field, "text or null")),
        }
    }

    // Tabby v1.0.238 getProfileDefaults() merges the global and direct-group
    // defaults. Then ConfigProxy treats env as a non-structural leaf: an
    // explicit profile map replaces the *entire* combined default, even {}.
    fn local_env(&self) -> Result<BTreeMap<String, String>, ConfigError> {
        let [profile, group, global] = self.layers.map(|v| v.and_then(|v| v.get("env")));
        let invalid = || self.invalid_local("env", "a string-to-string mapping or null");
        let mut env = BTreeMap::new();
        let mut append = |map: &Mapping, masked: Option<&Mapping>| {
            for (k, v) in map {
                if k.as_str() == Some("__nonStructural") || masked.is_some_and(|m| m.contains_key(k)) {
                    continue;
                }
                let key = k.as_str().ok_or_else(invalid)?;
                let value = v.as_str().ok_or_else(invalid)?;
                env.insert(key.to_owned(), value.to_owned());
            }
            Ok::<_, ConfigError>(())
        };
        match (profile, group, global) {
            (Some(Value::Null), _, _) | (None, Some(Value::Null), _) => {}
            (Some(map), _, _) => append(map.as_mapping().ok_or_else(invalid)?, None)?,
            (None, Some(map), base) => {
                let map = map.as_mapping().ok_or_else(invalid)?;
                if let Some(base) = base.and_then(Value::as_mapping) {
                    append(base, Some(map))?;
                }
                append(map, None)?;
            }
            (None, None, Some(base)) if !base.is_null() => {
                append(base.as_mapping().ok_or_else(invalid)?, None)?;
            }
            (None, None, _) => {}
        }
        Ok(env)
    }

    pub(super) fn local(&self, importer: &mut Importer) -> Result<LocalOptions, ConfigError> {
        let args = match self.get("args") {
            None | Some(Value::Null) => vec![],
            Some(v) => {
                let invalid = || self.invalid_local("args", "a list of strings or null");
                v.as_sequence().ok_or_else(invalid)?.iter()
                    .map(|arg| arg.as_str().map(str::to_owned).ok_or_else(invalid))
                    .collect::<Result<_, _>>()?
            }
        };
        let pause_after_exit = match self.get("pauseAfterExit") {
            None | Some(Value::Null) => false,
            Some(value) => value.as_bool().unwrap_or_else(|| {
                self.warn(importer, "pauseAfterExit", "is not a boolean; using the native default");
                false
            }),
        };
        if self.get("runAsAdministrator").and_then(Value::as_bool) == Some(true) {
            self.warn(importer, "runAsAdministrator", "is not supported; elevation was not imported");
        }
        if self.get("homeDirArgs").is_some_and(|v| !v.is_null() && v.as_sequence().is_none_or(|a| !a.is_empty())) {
            self.warn(importer, "homeDirArgs", "is not supported; home-directory arguments were not imported");
        }
        Ok(LocalOptions {
            command: self.local_text("command")?.unwrap_or_default(),
            args,
            cwd: self.local_text("cwd")?.filter(|s| !s.is_empty()),
            env: self.local_env()?,
            pause_after_exit,
        })
    }
}
