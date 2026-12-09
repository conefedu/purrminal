//! Normalize the determinate subset of pre-v3 ssh.connections. Like Tabby,
//! mint fresh identities before resolving name-based jumps on *all* SSH rows.
//! Unlike Tabby, never silently discard an unresolved route or pick a namesake.
//! https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-core/src/services/config.service.ts#L302-L356
use super::super::{allocate_import_id, has_other_ssh_defaults, option_uint, reserve_profile_ids, ConfigError, Importer};
use serde_yaml::{Mapping, Value};
use std::collections::{BTreeMap, BTreeSet};

type Error = ConfigError;
use ConfigError::LegacyTabbySource as Invalid;

pub(super) fn normalize(root: &mut Value, importer: &mut Importer, version: u32, has_rows: bool) -> Result<(), Error> {
    let connections = if has_rows {
        let provider = root.get_mut("ssh").and_then(Value::as_mapping_mut)
            .ok_or(Invalid("ssh.connections must be in a plain provider mapping"))?;
        if provider.contains_key("<<") {
            return Err(Invalid("expand merge keys in ssh before importing ssh.connections"));
        }
        let Some(Value::Sequence(rows)) = provider.remove("connections") else {
            return Err(Invalid("ssh.connections must be a list"));
        };
        rows
    } else {
        Vec::new()
    };
    // The modern importer only inherits SSH endpoint defaults. In a mixed
    // document, do not quietly lose a legacy connection's required route or
    // authentication policy during that next stage.
    if has_rows {
        let used: BTreeSet<_> = connections.iter()
            .filter_map(|c| c.get("group").and_then(Value::as_str))
            .collect();
        let global = root.get("profileDefaults").and_then(|d| d.get("ssh"));
        let groups = root.get("groups").and_then(Value::as_sequence).into_iter().flatten()
            .filter(|g| g.get("id").and_then(Value::as_str).is_some_and(|id| used.contains(id)))
            .filter_map(|g| g.get("defaults").and_then(|d| d.get("ssh")));
        if global.into_iter().chain(groups).any(has_other_ssh_defaults) {
            return Err(Invalid("ssh.connections cannot safely inherit these SSH defaults; upgrade a copy in Tabby first"));
        }
    }
    // Reserve existing defaults, hotkeys, explicit IDs and literal references
    // before minting any identities; never bind an old row ID to a new endpoint.
    let mut reserved = reserve_profile_ids(root)?;
    for c in &connections {
        if let Some(id) = c.get("id").and_then(Value::as_str) {
            reserved.insert(id.to_owned());
        }
    }
    let profiles = &mut root["profiles"];
    if profiles.is_null() {
        *profiles = Value::Sequence(Vec::new());
    }
    let profiles = profiles.as_sequence_mut().ok_or(Invalid("profiles must be a list when importing legacy ssh routes"))?;
    for row in connections {
        let id = allocate_import_id(&mut reserved, format!("ssh:imported:{}", profiles.len()));
        profiles.push(profile(row, version, id, importer)?);
    }
    resolve_jumps(profiles)
}

fn plain_key_reference(value: &Value) -> bool {
    let Some(text) = value.as_str() else { return false };
    let path = text.strip_prefix("file://").unwrap_or(text);
    // No opening files, keychain, vault, placeholder substitution or guessing
    // relative paths in a different program's working directory. No key data.
    if path.is_empty() || path.chars().any(char::is_control) || path.contains("%h") || path.contains("%r") {
        return false;
    }
    let b = path.as_bytes();
    (path.starts_with('/') && !path.starts_with("//")) || path.starts_with("~/") || path.starts_with("~\\")
        || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\'))
}

fn profile(row: Value, version: u32, id: String, importer: &mut Importer) -> Result<Value, Error> {
    let Value::Mapping(mut o) = row else { return Err(Invalid("ssh.connections rows must be mappings")) };
    let mut p = Mapping::new();
    p.insert("type".into(), "ssh".into());
    p.insert("icon".into(), "fas fa-desktop".into());
    p.insert("id".into(), id.into());
    o.remove("id");
    if o.remove("password").is_some_and(|v| !v.is_null()) {
        importer.warn("legacy ssh.connections inline password dropped; credentials are never imported");
    }
    for field in ["name", "group", "color", "disableDynamicTitle"] {
        if let Some(value) = o.remove(field).filter(|v| !v.is_null()) {
            let valid = if field == "disableDynamicTitle" { value.is_bool() } else { value.is_string() };
            if !valid {
                return Err(Invalid("ssh.connections has malformed display metadata"));
            }
            p.insert(field.into(), value);
        }
    }
    if let Some(key) = o.remove("privateKey").filter(|v| !v.is_null() && v.as_str() != Some("")) {
        if version != 0 || !plain_key_reference(&key) {
            return Err(Invalid("ssh.connections privateKey must be a pre-v1 literal file path"));
        }
        o.insert("privateKeys".into(), Value::Sequence(vec![key]));
    }
    if !o.get("host").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty()) {
        return Err(Invalid("ssh.connections requires a fixed text host on every row"));
    }
    for (field, value) in &o {
        let valid = match field.as_str() {
            Some("host" | "user" | "term" | "cwd" | "jumpHost") => value.is_null() || value.is_string(),
            Some("port") => value.is_null() || option_uint(value).is_some_and(|p| (1..=65535).contains(&p)),
            Some("keepaliveInterval" | "keepaliveCountMax" | "readyTimeout") => value.is_null() || option_uint(value).is_some(),
            Some("agentForward" | "x11" | "skipBanner") => value.is_null() || value.is_bool(),
            Some("auth") => value.is_null() || matches!(value.as_str(), Some("password" | "publicKey" | "agent" | "keyboardInteractive")),
            Some("privateKeys") => value.is_null() || value.as_sequence().is_some_and(|list| list.iter().all(plain_key_reference)),
            // Forwarding, proxy configuration, login scripts and extension
            // options are not reconstructed by this bounded legacy migration.
            // Do not emit a plausible but different route, even with --force.
            _ => false,
        };
        if !valid {
            return Err(Invalid("ssh.connections has an unsupported option, malformed value or non-literal key reference; upgrade a copy in Tabby first"));
        }
    }
    p.insert("options".into(), Value::Mapping(o));
    Ok(Value::Mapping(p))
}

fn resolve_jumps(rows: &mut [Value]) -> Result<(), Error> {
    // Name collisions are harmless unless a route refers to that name.
    let mut names = BTreeMap::new();
    for (i, p) in rows.iter().enumerate() {
        if p.get("<<").is_some() || p.get("options").and_then(|o| o.get("<<")).is_some() {
            return Err(Invalid("expand profile merge keys before converting legacy ssh routes"));
        }
        if let Some(name) = p.get("name").and_then(Value::as_str) {
            names.entry(name).and_modify(|slot| *slot = None).or_insert(Some(i));
        }
    }
    let mut next = vec![None; rows.len()];
    for (i, p) in rows.iter().enumerate() {
        if p.get("type").and_then(Value::as_str) != Some("ssh") { continue }
        let Some(jump) = p.get("options").and_then(|o| o.get("jumpHost")).filter(|j| !j.is_null()) else { continue };
        let name = jump.as_str().ok_or(Invalid("legacy ssh jumpHost must name exactly one SSH profile"))?;
        if name.is_empty() { continue }
        let target = names.get(name).copied().flatten().ok_or(Invalid("legacy ssh jumpHost is missing or ambiguous; no direct connection was substituted"))?;
        if rows[target].get("type").and_then(Value::as_str) != Some("ssh")
            || !rows[target].get("id").and_then(Value::as_str).is_some_and(|id| !id.trim().is_empty()) {
            return Err(Invalid("legacy ssh jumpHost must resolve to an identified SSH profile"));
        }
        next[i] = Some(target);
    }
    // Check cycles with an iterative linear-time walk, including self-routes.
    let mut state = vec![0; rows.len()];
    for i in 0..rows.len() {
        let mut cur = Some(i);
        while let Some(j) = cur {
            match state[j] {
                2 => break,
                1 => return Err(Invalid("legacy ssh jumpHost forms a cycle")),
                _ => { state[j] = 1; cur = next[j]; }
            }
        }
        cur = Some(i);
        while let Some(j) = cur.filter(|&j| state[j] == 1) {
            state[j] = 2;
            cur = next[j];
        }
    }
    for (i, to) in next.into_iter().enumerate() {
        if let Some(to) = to { rows[i]["options"]["jumpHost"] = rows[to]["id"].clone(); }
    }
    Ok(())
}
