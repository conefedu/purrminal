use super::SessionEndBehavior;
use serde_yaml::Value;

/// Profile-level tab preferences, not launch options. Tabby's ConfigProxy
/// distinguishes an explicitly null leaf from a missing one.
pub(super) struct TabPreferences<'a> {
    pub provider: &'a str,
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
        if let Some(v) = lookup(self.group, &["defaults", self.provider, key])? {
            return Ok(Some(v));
        }
        lookup(self.globals, &[self.provider, key])
    }

    pub(super) fn fixed_title(&self, default: bool) -> Result<bool, ()> {
        match self.field("disableDynamicTitle")? {
            None => Ok(default),
            Some(Value::Null) => Ok(false),
            Some(Value::Bool(v)) => Ok(*v),
            _ => Err(()),
        }
    }

    pub(super) fn session_end(&self) -> Result<SessionEndBehavior, ()> {
        use SessionEndBehavior::*;
        match self.field("behaviorOnSessionEnd")? {
            None => Ok(Auto),
            // Null masks an inherited close/reconnect and does not close a Tabby tab.
            Some(Value::Null) => Ok(Keep),
            Some(v) => match v.as_str() {
                Some("auto") => Ok(Auto),
                Some("close") => Ok(Close),
                Some("keep") => Ok(Keep),
                Some("reconnect") if matches!(self.provider, "serial" | "telnet") => Ok(Reconnect),
                // Reconnect is not a local-shell behavior.
                // Never silently discard the ended shell's scrollback.
                _ => Err(()),
            },
        }
    }
}
