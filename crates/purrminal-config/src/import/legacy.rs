//! Pre-v2 Tabby kept custom shells and recovery under terminal; pre-v3
//! stored connection profiles in provider tables. Normalize a parsed copy only.
//! Upstream:
//! https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-core/src/services/config.service.ts#L302-L373
use super::{option_uint, ConfigError, Importer, SourceTable};
use serde_yaml::Value;

mod ssh;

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
    // A versionless fragment with only modern rows uses modern literal IDs.
    // A declared old version, or an actual old table, identifies name-based jumps.
    let old_jump_candidates = root.get("profiles").and_then(Value::as_sequence)
        .is_some_and(|rows| rows.iter().any(|p| p.get("type").and_then(Value::as_str) == Some("ssh")
            && p.get("options").and_then(|o| o.get("jumpHost")).is_some_and(|v| !v.is_null())));
    if !ssh && !serial && !has_legacy_terminal
        && !(root.get("version").is_some_and(|v| !v.is_null()) && old_jump_candidates) {
        return Ok(());
    }
    let version = match root.get("version") {
        None | Some(Value::Null) => 0,
        Some(v) => option_uint(v).ok_or(Error(
            "a non-negative integer version is required to interpret legacy fields",
        ))?,
    };
    if version < 2 && has_legacy_terminal {
        normalize_terminal(root, importer)?;
    }
    if version < 3 && (ssh || old_jump_candidates) {
        ssh::normalize(root, importer, version, ssh)?;
    }
    if version < 3 && serial {
        normalize_serial(root, importer)?;
    }
    Ok(())
}

fn normalize_terminal(root: &mut Value, importer: &mut Importer) -> Result<(), ConfigError> {
    use ConfigError::LegacyTabbySource as Error;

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
        importer.origins.capture(SourceTable::LegacyShells, i + 1, row);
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

fn normalize_serial(root: &mut Value, importer: &mut Importer) -> Result<(), ConfigError> {
    use ConfigError::LegacyTabbySource as Error;
    let source = root.get_mut("serial").and_then(Value::as_mapping_mut)
        .expect("connections on a provider imply a mapping");
    if source.contains_key("<<") {
        return Err(Error("expand merge keys in serial before importing serial.connections"));
    }
    let Some(Value::Sequence(connections)) = source.remove("connections") else {
        return Err(Error("serial.connections must be a list"));
    };
    let profiles = &mut root["profiles"];
    if profiles.is_null() { *profiles = Value::Sequence(vec![]); }
    let profiles = profiles.as_sequence_mut().ok_or(Error("profiles must be a list when importing serial.connections"))?;
    for (i, row) in connections.into_iter().enumerate() {
        importer.origins.capture(SourceTable::LegacySerial, i + 1, &row);
        let Value::Mapping(mut options) = row else {
            return Err(Error("serial.connections rows must be mappings"));
        };
        if options.contains_key("<<") || options.contains_key("options") {
            return Err(Error("serial.connections rows must contain literal, inline options"));
        }
        // This path only migrates fixed endpoints; never turn a malformed
        // device into a successful empty selection or silently drop a row.
        if !options.get("port").and_then(Value::as_str).is_some_and(|p| !p.trim().is_empty()) {
            return Err(Error("serial.connections requires a fixed text port on every row"));
        }
        let mut profile = serde_yaml::Mapping::new();
        profile.insert("type".into(), "serial".into());
        profile.insert("icon".into(), "fas fa-microchip".into());
        for key in ["name", "group", "color"] {
            if let Some(value) = options.remove(key).filter(|v| !v.is_null()) {
                if !value.is_string() {
                    return Err(Error("serial.connections profile names, groups and colors must be text"));
                }
                profile.insert(key.into(), value);
            }
        }
        // Upstream generated a fresh profile ID. Let the regular allocator
        // reserve all literal IDs and shortcuts first. Reuse the same
        // direction, framing and review rules as modern serial profiles.
        profile.insert("options".into(), Value::Mapping(options));
        profiles.push(Value::Mapping(profile));
    }
    Ok(())
}
