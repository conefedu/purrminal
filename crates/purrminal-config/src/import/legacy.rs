//! Pre-v2 Tabby kept custom shells under terminal.profiles and its recovery
//! preference under terminal. Normalize the parsed copy only. Upstream:
//! https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-core/src/services/config.service.ts#L302-L373
use super::{option_uint, ConfigError, Importer};
use serde_yaml::Value;

/// Do not accept a partially converted configuration as successful when it
/// would lose a legacy connection list. Recent connections are not profiles.
fn has_connections(root: &Value, provider: &str) -> bool {
    root.get(provider)
        .and_then(|p| p.get("connections"))
        .is_some_and(|v| !v.is_null() && v.as_sequence().is_none_or(|s| !s.is_empty()))
}

pub(super) fn normalize(root: &mut Value, importer: &mut Importer) -> Result<(), ConfigError> {
    use ConfigError::LegacyTabbySource as Error;
    let ssh = has_connections(root, "ssh");
    let serial = has_connections(root, "serial");
    let has_legacy_terminal = root.get("terminal").is_some_and(|t| {
        t.get("profiles").is_some_and(|p| !p.is_null())
            // A bare, versionless settings fragment may use today's schema.
            // Preserve the documented root-only interpretation in that case;
            // only an explicit old version or old rows identify this migration.
            || (root.get("version").is_some_and(|v| !v.is_null())
                && t.get("recoverTabs").is_some())
    });
    if !ssh && !serial && !has_legacy_terminal {
        return Ok(());
    }
    let version = match root.get("version") {
        None | Some(Value::Null) => 0,
        Some(v) => option_uint(v).ok_or(Error(
            "a non-negative integer version is required to interpret legacy fields",
        ))?,
    };
    if version < 3 {
        if ssh {
            return Err(Error("ssh.connections is an older connection list; upgrade a copy in Tabby before importing"));
        }
        if serial {
            return Err(Error("serial.connections is an older connection list; upgrade a copy in Tabby before importing"));
        }
    }
    if version >= 2 || !has_legacy_terminal {
        return Ok(());
    }

    let root = root.as_mapping_mut().expect("caller checked the YAML root");
    let terminal = root.get_mut("terminal").and_then(Value::as_mapping_mut)
        .expect("legacy terminal fields occur only in a mapping");
    let recover = terminal.remove("recoverTabs");
    let old_profiles = terminal.remove("profiles");
    if let Some(recover) = recover {
        // Same precedence as Tabby's v1 → v2 migration. Do not silently
        // enable recovery for a malformed opt-out.
        if !recover.is_null() && !recover.is_bool() {
            return Err(Error("terminal.recoverTabs must be a boolean or null"));
        }
        // null was falsey when Tabby tested the preference.
        root.insert("recoverTabs".into(), recover.as_bool().unwrap_or(false).into());
    }
    let mut rows = match old_profiles {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::Sequence(rows)) => rows,
        Some(_) => return Err(Error("terminal.profiles must be a list")),
    };

    match root.get("profiles") {
        None | Some(Value::Null) => {}
        Some(Value::Sequence(profiles)) if profiles.is_empty() => {}
        // Some exports retain an empty, unused legacy list. Do not rename
        // the default of the real, modern profile table in this case.
        Some(Value::Sequence(_)) if rows.is_empty() => return Ok(()),
        Some(Value::Sequence(_)) => {
            return Err(Error("both profiles and terminal.profiles have entries; resolve the two lists before importing"));
        }
        Some(_) => return Err(Error("profiles must be a list, not replaced by terminal.profiles")),
    }
    let terminal = root.get_mut("terminal").and_then(Value::as_mapping_mut).unwrap();
    if let Some(value) = terminal.get_mut("profile") {
        if let Value::String(shell) = value {
            // The old preference is a built-in shell selector, not a lookup
            // by an old custom name or row ID. Never choose an unrelated
            // command just because it shares the name.
            shell.insert_str(0, "local:");
        } else if !value.is_null() {
            return Err(Error("terminal.profile must be text or null"));
        }
    }
    if terminal.remove("environment").is_some_and(|v| {
        !v.is_null() && v.as_mapping().is_none_or(|m| !m.is_empty())
    }) {
        importer.warn("legacy terminal.environment is not applied; only per-profile environment settings are imported");
    }
    for (i, row) in rows.iter_mut().enumerate() {
        let fail = |reason| ConfigError::LegacyTabbyRow { row: i + 1, reason };
        let row = row.as_mapping_mut().ok_or_else(|| fail("expected a mapping"))?;
        if row.contains_key("<<") {
            return Err(fail("expand YAML merge keys before importing"));
        }
        if row.get("type").is_some_and(|v| !v.is_null() && v.as_str() != Some("local")) {
            return Err(fail("only local shell profiles are supported in this list"));
        }
        // Tabby remints every legacy custom ID. Defer allocation to the
        // ordinary importer, which reserves all explicit references first.
        row.remove("id");
        row.insert("type".into(), "local".into());
        if let Some(options) = row.remove("sessionOptions").filter(|v| !v.is_null()) {
            row.insert("options".into(), options);
        }
        if let Some(options) = row.get("options").filter(|v| !v.is_null()) {
            let options = options.as_mapping().ok_or_else(|| fail("sessionOptions/options must be a mapping"))?;
            if options.contains_key("<<") {
                return Err(fail("expand YAML merge keys in launch options before importing"));
            }
        }
    }
    root.insert("profiles".into(), Value::Sequence(rows));
    Ok(())
}
