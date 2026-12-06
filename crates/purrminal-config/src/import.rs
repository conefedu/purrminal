//! Import of a Tabby `config.yaml` (Electron app, config versions 1..=8+).
//!
//! Except for ambiguous profile identities, anything we cannot map is listed in
//! [`ImportReport::warnings`] instead of failing. Secrets are never copied:
//! Tabby keeps passwords in the OS keychain or its encrypted vault, and an
//! inline `options.password` is dropped with a warning.
use crate::*;
use serde_yaml::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
pub struct ImportReport {
    pub config: Config,
    pub warnings: Vec<String>,
    /// ID of a fallback local profile added by the importer, not present in the source.
    pub fallback_added: Option<String>,
    /// Profile names skipped because their type is not supported.
    pub skipped_profiles: Vec<String>,
}

pub fn import_tabby_yaml(text: &str) -> Result<ImportReport, ConfigError> {
    let root: Value = serde_yaml::from_str(text)?;
    if !root.is_mapping() {
        return Err(ConfigError::TabbyYamlMustBeMapping);
    }
    let reserved_ids = reserve_profile_ids(&root)?;
    Ok(Importer::default().run(&root, reserved_ids))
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
fn u(v: &Value, path: &str) -> Option<u64> {
    get(v, path).and_then(unsigned_value)
}
fn unsigned_value(v: &Value) -> Option<u64> {
    number_value(v).filter(|x| *x >= 0.0).map(|x| x as u64)
}
fn strs(v: &Value, path: &str) -> Vec<String> {
    get(v, path)
        .and_then(Value::as_sequence)
        .map(|s| {
            s.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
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

fn has_other_ssh_defaults(layer: &Value) -> bool {
    let Some(fields) = layer.as_mapping() else {
        return !layer.is_null();
    };
    fields.iter().any(|(key, value)| {
        if key.as_str() == Some("options") {
            if let Some(options) = value.as_mapping() {
                options.keys().any(|key| {
                    !key.as_str().is_some_and(|s| SSH_ENDPOINT_KEYS.contains(&s))
                })
            } else {
                !value.is_null()
            }
        } else {
            true
        }
    })
}

#[derive(Default)]
struct Importer {
    warnings: Vec<String>,
    skipped: Vec<String>,
}

impl Importer {
    fn warn(&mut self, msg: impl Into<String>) {
        self.warnings.push(msg.into());
    }

    fn run(mut self, root: &Value, mut reserved: BTreeSet<String>) -> ImportReport {
        let mut cfg = Config {
            profiles: vec![],
            ..Config::default()
        };
        if b(root, "encrypted") == Some(true) || get(root, "vault").is_some() {
            self.warn("Tabby vault is present; stored secrets were not imported");
        }
        self.appearance(root, &mut cfg);
        self.terminal(root, &mut cfg);
        self.hotkeys(root, &mut cfg);
        self.ssh_global(root, &mut cfg);
        self.groups(root, &mut cfg);
        self.profiles(root, &mut cfg, &mut reserved);

        if let Some(p) = s(root, "terminal.profile") {
            cfg.default_profile = Some(p);
        }
        let mut fallback_id = "local:default".to_owned();
        let mut fallback_added = None;
        match cfg.profile(&fallback_id) {
            Some(profile) if matches!(profile.kind, ProfileKind::Local(_)) => {}
            other => {
                let mut builtin = Profile::default_local();
                if other.is_some() {
                    builtin.id = allocate_import_id(&mut reserved, builtin.id);
                }
                fallback_id = builtin.id.clone();
                fallback_added = Some(fallback_id.clone());
                cfg.profiles.insert(0, builtin);
            }
        }
        if let Some(d) = &cfg.default_profile {
            if matches!(cfg.resolve_profile(d), Ok(None)) {
                self.warn(format!("default profile {d:?} was not imported; using {fallback_id:?}"));
                cfg.default_profile = Some(fallback_id);
            }
        }
        ImportReport {
            config: cfg,
            warnings: self.warnings,
            fallback_added,
            skipped_profiles: self.skipped,
        }
    }

    fn scheme(&mut self, cfg: &mut Config, v: &Value, what: &str) -> Option<String> {
        let v = get(v, what)?;
        let name = s(v, "name").unwrap_or_else(|| "Imported".into());
        if purrminal_themes::find_scheme(&name).is_some() {
            return Some(name);
        }
        let custom = CustomColorScheme {
            name: name.clone(),
            foreground: s(v, "foreground").unwrap_or_default(),
            background: s(v, "background").unwrap_or_default(),
            cursor: s(v, "cursor").unwrap_or_default(),
            colors: strs(v, "colors"),
        };
        match custom.to_scheme() {
            Ok(_) => {
                if !cfg
                    .appearance
                    .custom_color_schemes
                    .iter()
                    .any(|c| c.name == name)
                {
                    cfg.appearance.custom_color_schemes.push(custom);
                }
                Some(name)
            }
            Err(e) => {
                self.warn(format!("color scheme {name:?} not imported: {e}"));
                None
            }
        }
    }

    fn appearance(&mut self, root: &Value, cfg: &mut Config) {
        let a = &mut cfg.appearance;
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
        let t = match get(root, "terminal") {
            Some(t) => t.clone(),
            None => return,
        };
        {
            let a = &mut cfg.appearance;
            if let Some(x) = s(&t, "font") {
                a.font = x;
            }
            a.fallback_font = s(&t, "fallbackFont").or(a.fallback_font.take());
            if let Some(x) = f(&t, "fontSize") {
                a.font_size = x as f32;
            }
            if let Some(x) = u(&t, "fontWeight") {
                a.font_weight = x as u16;
            }
            if let Some(x) = u(&t, "fontWeightBold") {
                a.font_weight_bold = x as u16;
            }
            if let Some(x) = f(&t, "linePadding") {
                a.line_padding = x as f32;
            }
            if let Some(x) = b(&t, "ligatures") {
                a.ligatures = x;
            }
            if let Some(x) = b(&t, "cursorBlink") {
                a.cursor_blink = x;
            }
            if let Some(x) = b(&t, "hideTabIndex") {
                a.hide_tab_index = x;
            }
            if let Some(x) = b(&t, "hideCloseButton") {
                a.hide_close_button = x;
            }
        }
        match s(&t, "cursor").as_deref() {
            Some("beam") => cfg.appearance.cursor = CursorShape::Beam,
            Some("underline") => cfg.appearance.cursor = CursorShape::Underline,
            _ => {}
        }
        if let Some(arr) = get(&t, "customColorSchemes").and_then(Value::as_sequence) {
            for (i, _) in arr.iter().enumerate() {
                let wrapper = {
                    let mut m = serde_yaml::Mapping::new();
                    m.insert("x".into(), arr[i].clone());
                    Value::Mapping(m)
                };
                self.scheme(cfg, &wrapper, "x");
            }
        }
        if let Some(n) = self.scheme(cfg, &t, "colorScheme") {
            cfg.appearance.color_scheme = n;
        }
        if let Some(n) = self.scheme(cfg, &t, "lightColorScheme") {
            cfg.appearance.light_color_scheme = n;
        }

        let o = &mut cfg.terminal;
        if let Some(x) = u(&t, "scrollbackLines") {
            o.scrollback_lines = x.min(u32::MAX as u64) as u32;
        }
        o.bell = match s(&t, "bell").as_deref() {
            Some("visual") => Bell::Visual,
            Some("audible") => Bell::Audible,
            _ => o.bell,
        };
        o.right_click = match s(&t, "rightClick").as_deref() {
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
            if let Some(x) = b(&t, k) {
                *slot = x;
            }
        }
        if let Some(x) = b(root, "recoverTabs") {
            o.recover_tabs = x;
        }
        if let Some(x) = s(&t, "wordSeparator") {
            o.word_separator = x;
        }
        if let Some(x) = f(&t, "minimumContrastRatio") {
            o.minimum_contrast_ratio = x as f32;
        }
    }

    fn hotkeys(&mut self, root: &Value, cfg: &mut Config) {
        let Some(map) = get(root, "hotkeys").and_then(Value::as_mapping) else {
            return;
        };
        for (k, v) in map {
            let Some(action) = k.as_str() else { continue };
            let Some(items) = v.as_sequence() else {
                // `profile`, `profile-selectors` etc. are nested maps keyed by id.
                if let Some(nested) = v.as_mapping() {
                    for (pid, seq) in nested {
                        if let (Some(pid), Some(seq)) = (pid.as_str(), seq.as_sequence()) {
                            if pid != "__nonStructural" {
                                let hk = parse_items(seq);
                                if !hk.is_empty() {
                                    cfg.hotkeys.insert(format!("{action}.{pid}"), hk);
                                }
                            }
                        }
                    }
                }
                continue;
            };
            let hk = parse_items(items);
            let default = purrminal_keymap::default_keymap(purrminal_keymap::Platform::current());
            let parsed: Vec<_> = hk
                .iter()
                .filter_map(|h| purrminal_keymap::KeySequence::from_strokes(h.strokes()).ok())
                .collect();
            if parsed.len() != hk.len() {
                self.warn(format!(
                    "hotkey {action}: some bindings could not be parsed"
                ));
            }
            // Only store real overrides to keep the TOML short.
            if default.get(action) != parsed.as_slice() {
                cfg.hotkeys.insert(action.to_string(), hk);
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
    ) -> String {
        // Only IDs present in the source can resolve a raw ID reference.
        if cfg.groups[..declared_count].iter().any(|g| g.id == raw) {
            return raw.into();
        }
        // Pre-v5 Tabby stored group names on profiles. Declared groups come
        // first; an earlier generated group only matches its exact source name.
        if let Some(g) = cfg.groups.iter().find(|g| g.name == raw) {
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

    fn profiles(&mut self, root: &Value, cfg: &mut Config, reserved: &mut BTreeSet<String>) {
        let Some(seq) = get(root, "profiles").and_then(Value::as_sequence) else {
            return;
        };
        let declared_count = cfg.groups.len();
        // Do not let an allocated ID satisfy a different profile's literal
        // reference or turn an unresolved parent into a generated group.
        let mut group_ids: BTreeSet<_> = cfg.groups.iter()
            .flat_map(|g| std::iter::once(g.id.clone()).chain(g.parent_group_id.clone()))
            .chain(seq.iter().filter_map(|p| s(p, "group").filter(|g| !g.is_empty())))
            .collect();
        for (i, p) in seq.iter().enumerate() {
            let ty = s(p, "type").unwrap_or_default();
            let name = s(p, "name").unwrap_or_else(|| format!("Profile {}", i + 1));
            let kind = match ty.as_str() {
                "local" => ProfileKind::Local(self.local(p)),
                "ssh" => {
                    let global_defaults = get(root, "profileDefaults.ssh");
                    let group_defaults = s(p, "group")
                        .filter(|id| !id.is_empty())
                        .and_then(|id| {
                            get(root, "groups")?.as_sequence()?.iter().find(|group| {
                                group.get("id").and_then(Value::as_str) == Some(id.as_str())
                            })
                        })
                        .and_then(|group| get(group, "defaults.ssh"));
                    ProfileKind::Ssh(self.ssh(p, &name, group_defaults, global_defaults))
                }
                "serial" => ProfileKind::Serial(self.serial(p, &name)),
                "telnet" => ProfileKind::Telnet(self.telnet(p)),
                other => {
                    self.warn(format!(
                        "profile {name:?}: type {other:?} is not supported; skipped"
                    ));
                    self.skipped.push(name);
                    continue;
                }
            };
            let id = s(p, "id")
                .unwrap_or_else(|| allocate_import_id(reserved, format!("{ty}:imported:{i}")));
            let mut prof = Profile::new(&id, &name, kind);
            prof.icon = s(p, "icon");
            prof.color = s(p, "color");
            if let Some(g) = s(p, "group").filter(|g| !g.is_empty()) {
                prof.group = Some(Self::resolve_group(cfg, &g, declared_count, &mut group_ids));
            }
            if let Some(x) = b(p, "disableDynamicTitle") {
                prof.disable_dynamic_title = x;
            }
            prof.behavior_on_session_end = match s(p, "behaviorOnSessionEnd").as_deref() {
                Some("keep") => SessionEndBehavior::Keep,
                Some("reconnect") => SessionEndBehavior::Reconnect,
                Some("close") => SessionEndBehavior::Close,
                _ => SessionEndBehavior::Auto,
            };
            prof.weight = f(p, "weight").map(|x| x as i32).unwrap_or(0);
            if let Some(name) = s(p, "terminalColorScheme.name") {
                let wrap = p.clone();
                prof.color_scheme = self
                    .scheme(cfg, &wrap, "terminalColorScheme")
                    .or(Some(name));
            }
            cfg.profiles.push(prof);
        }
    }

    fn local(&mut self, p: &Value) -> LocalOptions {
        let mut env = BTreeMap::new();
        if let Some(m) = get(p, "options.env").and_then(Value::as_mapping) {
            for (k, v) in m {
                if let (Some(k), Some(v)) = (k.as_str(), v.as_str()) {
                    if k != "__nonStructural" {
                        env.insert(k.to_string(), v.to_string());
                    }
                }
            }
        }
        LocalOptions {
            command: s(p, "options.command").unwrap_or_default(),
            args: strs(p, "options.args"),
            cwd: s(p, "options.cwd").filter(|c| !c.is_empty()),
            env,
            pause_after_exit: b(p, "options.pauseAfterExit").unwrap_or(false),
        }
    }

    fn ssh(
        &mut self,
        p: &Value,
        name: &str,
        group_defaults: Option<&Value>,
        global_defaults: Option<&Value>,
    ) -> SshOptions {
        let d = SshOptions::default();
        if [group_defaults, global_defaults].into_iter().flatten().any(has_other_ssh_defaults) {
            self.warn(format!(
                "profile {name:?}: SSH defaults beyond host, user and port were not inherited; review settings before connecting"
            ));
        }
        // Original Tabby uses the profile's own value if present (even null),
        // then the exact group's defaults, then the global provider defaults.
        let endpoint = |key: &str| {
            [Some(p), group_defaults, global_defaults]
                .into_iter()
                .flatten()
                .find_map(|layer| layer.get("options")?.get(key))
        };
        if get(p, "options.password").is_some() {
            self.warn(format!(
                "profile {name:?}: inline password dropped (secrets are never imported)"
            ));
        }
        let auth = match s(p, "options.auth").as_deref() {
            Some("password") => Some(SshAuth::Password),
            Some("publicKey") => Some(SshAuth::PublicKey),
            Some("agent") => Some(SshAuth::Agent),
            Some("keyboardInteractive") => Some(SshAuth::KeyboardInteractive),
            None => None,
            Some(o) => {
                self.warn(format!("profile {name:?}: unknown auth {o:?}"));
                None
            }
        };
        let private_keys = strs(p, "options.privateKeys")
            .into_iter()
            .map(|k| k.strip_prefix("file://").map(String::from).unwrap_or(k))
            .collect();
        let mut forwarded_ports = vec![];
        if let Some(seq) = get(p, "options.forwardedPorts").and_then(Value::as_sequence) {
            for fp in seq {
                let kind = match s(fp, "type").as_deref() {
                    Some("Local") => PortForwardType::Local,
                    Some("Remote") => PortForwardType::Remote,
                    Some("Dynamic") => PortForwardType::Dynamic,
                    _ => {
                        self.warn(format!(
                            "profile {name:?}: forwarded port without a valid type skipped"
                        ));
                        continue;
                    }
                };
                forwarded_ports.push(ForwardedPort {
                    kind,
                    host: s(fp, "host").unwrap_or_else(|| "127.0.0.1".into()),
                    port: u(fp, "port").unwrap_or(0) as u16,
                    target_address: s(fp, "targetAddress").unwrap_or_default(),
                    target_port: u(fp, "targetPort").unwrap_or(0) as u16,
                    description: s(fp, "description").unwrap_or_default(),
                });
            }
        }
        SshOptions {
            host: endpoint("host").and_then(string_value).unwrap_or_default(),
            port: endpoint("port").and_then(unsigned_value).map(|x| x as u16).unwrap_or(d.port),
            user: endpoint("user").and_then(string_value).unwrap_or(d.user),
            auth,
            private_keys,
            keepalive_interval: u(p, "options.keepaliveInterval")
                .map(|x| x as u32)
                .unwrap_or(d.keepalive_interval),
            keepalive_count_max: u(p, "options.keepaliveCountMax")
                .map(|x| x as u32)
                .unwrap_or(d.keepalive_count_max),
            ready_timeout: u(p, "options.readyTimeout").map(|x| x as u32),
            agent_forward: b(p, "options.agentForward").unwrap_or(false),
            x11: b(p, "options.x11").unwrap_or(false),
            jump_host: s(p, "options.jumpHost").filter(|j| !j.is_empty()),
            proxy_command: s(p, "options.proxyCommand").filter(|j| !j.is_empty()),
            socks_proxy_host: s(p, "options.socksProxyHost").filter(|h| !h.is_empty()),
            socks_proxy_port: u(p, "options.socksProxyPort").map(|x| x as u16),
            http_proxy_host: s(p, "options.httpProxyHost").filter(|h| !h.is_empty()),
            http_proxy_port: u(p, "options.httpProxyPort").map(|x| x as u16),
            forwarded_ports,
            term: s(p, "options.term").unwrap_or(d.term),
            cwd: s(p, "options.cwd").filter(|c| !c.is_empty()),
            skip_banner: b(p, "options.skipBanner").unwrap_or(false),
        }
    }

    fn newlines(&mut self, v: Option<String>, name: &str) -> Option<Newlines> {
        Some(match v?.as_str() {
            "cr" => Newlines::Cr,
            "lf" => Newlines::Lf,
            "crlf" => Newlines::Crlf,
            x if x.starts_with("implicit") => Newlines::Implicit,
            o => {
                self.warn(format!(
                    "profile {name:?}: newline mode {o:?} not supported"
                ));
                return None;
            }
        })
    }

    fn serial(&mut self, p: &Value, name: &str) -> SerialOptions {
        let d = SerialOptions::default();
        let stopbits = f(p, "options.stopbits")
            .and_then(stop_bits::StopBits::from_f64)
            .unwrap_or(d.stopbits);
        let parity = match s(p, "options.parity").as_deref() {
            Some("even") => Parity::Even,
            Some("odd") => Parity::Odd,
            Some("mark") => Parity::Mark,
            Some("space") => Parity::Space,
            _ => Parity::None,
        };
        SerialOptions {
            port: s(p, "options.port").unwrap_or_default(),
            baudrate: u(p, "options.baudrate")
                .map(|x| x as u32)
                .unwrap_or(d.baudrate),
            databits: u(p, "options.databits")
                .map(|x| x as u8)
                .unwrap_or(d.databits),
            stopbits,
            parity,
            rtscts: b(p, "options.rtscts").unwrap_or(false),
            xon: b(p, "options.xon").unwrap_or(false),
            xoff: b(p, "options.xoff").unwrap_or(false),
            input_newlines: self
                .newlines(s(p, "options.inputNewlines"), name)
                .unwrap_or_default(),
            output_newlines: self
                .newlines(s(p, "options.outputNewlines"), name)
                .unwrap_or_default(),
            slow_send: b(p, "options.slowSend").unwrap_or(false),
        }
    }

    fn telnet(&mut self, p: &Value) -> TelnetOptions {
        let d = TelnetOptions::default();
        TelnetOptions {
            host: s(p, "options.host").unwrap_or_default(),
            port: u(p, "options.port").map(|x| x as u16).unwrap_or(d.port),
            input_mode: match s(p, "options.inputMode").as_deref() {
                Some("normal") => TelnetInputMode::Normal,
                Some(x) if x.starts_with("readline") => TelnetInputMode::Readline,
                _ => TelnetInputMode::LocalEcho,
            },
            output_newlines: match s(p, "options.outputNewlines").as_deref() {
                Some("cr") => Newlines::Cr,
                Some("lf") => Newlines::Lf,
                None | Some("crlf") => Newlines::Crlf,
                _ => Newlines::Keep,
            },
        }
    }
}

fn parse_items(items: &[Value]) -> Vec<Hotkey> {
    items
        .iter()
        .filter_map(|i| match i {
            Value::String(s) => Some(Hotkey::Single(s.clone())),
            Value::Sequence(v) => {
                let v: Vec<String> = v
                    .iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect();
                (!v.is_empty()).then_some(Hotkey::Sequence(v))
            }
            _ => None,
        })
        .collect()
}
