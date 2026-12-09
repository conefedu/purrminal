//! Tabby v1.0.238 profiles.service.ts getProfileDefaults / ConfigProxy:
//! options use global → raw direct-group → profile precedence; explicit null
//! masks a lower scalar and arrays replace, not append. Convert only literals.
//! https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-core/src/services/profiles.service.ts#L369-L376
//! https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-core/src/services/config.service.ts#L83-L97
use super::{get, s, ssh_route_port, ConfigError, ForwardedPort, PortForwardType, Profile, ProfileKind, ProfileOptionFields, SshOptions, Value};
use std::collections::{HashMap, HashSet};

pub(super) const KEYS: &[&str] = &[
    "jumpHost", "proxyCommand", "socksProxyHost", "socksProxyPort",
    "httpProxyHost", "httpProxyPort", "forwardedPorts",
];

pub(super) fn error(row: usize, field: &str, expected: &'static str) -> ConfigError {
    ConfigError::InvalidSshRouteOption { row, field: field.to_owned(), expected }
}

// serde_yaml::Value leaves YAML merge keys unexpanded. On a path that
// supplies SSH options, ignoring one can silently turn a proxy into direct.
pub(super) fn check_sources(row: usize, p: &Value, group: Option<&Value>, globals: Option<&Value>) -> Result<(), ConfigError> {
    let group_defaults = group.and_then(|g| g.get("defaults"));
    let provider = [group_defaults, globals].map(|m| m.and_then(|m| m.get("ssh")));
    for map in [Some(p), p.get("options"), group, group_defaults, globals].into_iter()
        .chain(provider).chain(provider.map(|p| p.and_then(|p| p.get("options"))))
        .flatten().filter(|v| !v.is_null())
    {
        if !map.is_mapping() || map.get("<<").is_some() {
            return Err(error(row, "transport", "specified in plain option/default mappings without YAML merge keys"));
        }
    }
    // A null group *options map*, unlike a null route field inside the map,
    // can replace the provider's entire options schema during configMerge.
    if provider.iter().flatten().any(|p| p.get("options").is_some_and(Value::is_null)) {
        return Err(error(row, "transport", "specified in a mapping in provider and group defaults"));
    }
    Ok(())
}

impl ProfileOptionFields<'_> {
    fn route_text(&self, key: &'static str) -> Result<Option<String>, ConfigError> {
        match self.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if s.is_empty() => Ok(None),
            Some(Value::String(s)) if !s.trim().is_empty() && !s.chars().any(char::is_control) => Ok(Some(s.clone())),
            _ => Err(error(self.row, key, "literal text without control characters, an empty string, or null")),
        }
    }

    fn inherited(&self, key: &str) -> bool {
        self.layers[0].and_then(|p| p.get(key)).is_none() && self.get(key).is_some()
    }

    pub(super) fn set_ssh_routes(&self, o: &mut SshOptions) -> Result<(), ConfigError> {
        o.jump_host = self.route_text("jumpHost")?;
        o.socks_proxy_host = self.route_text("socksProxyHost")?;
        o.http_proxy_host = self.route_text("httpProxyHost")?;
        // Tabby passes a program and arguments directly, while native
        // proxy_command expands placeholders and uses /bin/sh or cmd.exe.
        // Neither an explicit profile value nor an inherited one is an opt-in
        // to the native shell. Refuse rather than dropping or copying it.
        // https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-ssh/src/session/ssh.ts#L387-L397
        match self.get("proxyCommand") {
            None | Some(Value::Null) => {}
            Some(Value::String(command)) if command.is_empty() => {}
            Some(_) => return Err(error(self.row, "proxyCommand",
                "migrated manually: Tabby passes arguments directly but native proxy_command runs in a shell; recreate this SSH profile with a reviewed route before connecting")),
        }
        let active = [("jumpHost", o.jump_host.is_some()), ("socksProxyHost", o.socks_proxy_host.is_some()),
            ("httpProxyHost", o.http_proxy_host.is_some())];
        if active.iter().filter(|(_, enabled)| *enabled).count() > 1 &&
            active.iter().any(|(key, enabled)| *enabled && self.inherited(key)) {
            return Err(error(self.row, "transport", "one unambiguous active route after applying SSH defaults"));
        }
        let proxy_port = |key: &'static str| self.get(key).filter(|v| !v.is_null())
            .map(|v| ssh_route_port(Some(v), false, self.row, || key.to_owned())).transpose();
        o.socks_proxy_port = proxy_port("socksProxyPort")?;
        o.http_proxy_port = proxy_port("httpProxyPort")?;
        let Some(forwards) = self.get("forwardedPorts").filter(|v| !v.is_null()) else { return Ok(()) };
        let seq = forwards.as_sequence().ok_or_else(|| error(self.row, "forwardedPorts", "a list of forwarding rules"))?;
        for (index, fp) in seq.iter().enumerate() {
            let field = |key: &str| format!("forwardedPorts[{index}].{key}");
            if fp.get("<<").is_some() {
                return Err(error(self.row, &field("type"), "in a plain rule without YAML merge keys"));
            }
            let kind = match fp.get("type").and_then(Value::as_str) {
                Some("Local") => PortForwardType::Local,
                Some("Remote") => PortForwardType::Remote,
                Some("Dynamic") => PortForwardType::Dynamic,
                _ => return Err(error(self.row, &field("type"), "Local, Remote or Dynamic")),
            };
            let port = |key: &'static str, zero| ssh_route_port(fp.get(key), zero, self.row, || field(key));
            let address = |key, default: &str| match fp.get(key) {
                None => Ok(default.to_owned()),
                Some(Value::String(s)) if !s.chars().any(char::is_control) => Ok(s.clone()),
                _ => Err(error(self.row, &field(key), "a literal address string")),
            };
            let dynamic = kind == PortForwardType::Dynamic;
            let target_port = if dynamic && get(fp, "targetPort").is_none() { 0 } else { port("targetPort", dynamic)? };
            // Tabby's default bind host is loopback. A fixed target, unlike
            // a dynamic rule's unused target field, must designate an address.
            let port = port("port", true)?;
            let host = address("host", "127.0.0.1")?;
            let target_address = if dynamic && get(fp, "targetAddress").is_none() {
                String::new()
            } else {
                address("targetAddress", "")?
            };
            if !dynamic && target_address.trim().is_empty() {
                return Err(error(self.row, &field("targetAddress"), "a fixed destination address"));
            }
            o.forwarded_ports.push(ForwardedPort {
                kind, host, port, target_address, target_port,
                description: s(fp, "description").unwrap_or_default(),
            });
        }
        Ok(())
    }
}

// References newly activated by inheritance must terminate at explicit source
// SSH IDs, never a colliding generated ID, skipped profile, or cyclic route.
// Memoize checked chains so a large group sharing one chain stays linear.
pub(super) fn check_inherited_jumps(profiles: &[Profile], source: &[Value], roots: &[(usize, usize)]) -> Result<(), ConfigError> {
    if roots.is_empty() { return Ok(()) }
    let explicit: HashSet<_> = source.iter().filter(|p| p.get("type").and_then(Value::as_str) == Some("ssh"))
        .filter_map(|p| p.get("id").and_then(Value::as_str)).collect();
    let ids: HashMap<_, _> = profiles.iter().enumerate().filter(|(_, p)| explicit.contains(p.id.as_str()))
        .map(|(i, p)| (p.id.as_str(), i)).collect();
    let mut states = vec![0u8; profiles.len()]; // 0 unvisited, 1 current walk, 2 checked
    let mut path = Vec::new();
    for &(root, row) in roots {
        let invalid = || error(row, "jumpHost", "an acyclic chain of explicit SSH profile IDs");
        let mut idx = root;
        loop {
            match states[idx] {
                2 => break,
                1 => return Err(invalid()),
                _ => { states[idx] = 1; path.push(idx); }
            }
            let ProfileKind::Ssh(o) = &profiles[idx].kind else { return Err(invalid()) };
            // A newly inherited jump must not indirectly activate a shell
            // command, or rely on a hop's ambiguous transport ordering.
            if o.proxy_command.is_some() || [o.socks_proxy_host.is_some(), o.http_proxy_host.is_some(), o.jump_host.is_some()]
                .into_iter().filter(|active| *active).count() > 1 {
                return Err(error(row, "jumpHost", "a chain without shell proxy commands or competing active transports"));
            }
            let Some(target) = o.jump_host.as_deref() else { break };
            idx = ids.get(target).copied().ok_or_else(invalid)?;
        }
        for i in path.drain(..) { states[i] = 2 }
    }
    Ok(())
}
