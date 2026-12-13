use super::*;
use pretty_assertions::assert_eq;

#[test]
fn default_round_trips_through_toml() {
    let cfg = Config::default();
    let text = cfg.to_toml_string().unwrap();
    let back = Config::from_toml_str(&text).unwrap();
    assert_eq!(back, cfg);
    assert!(cfg.validate().is_empty(), "{:?}", cfg.validate());
}

#[test]
fn empty_and_partial_files_get_defaults() {
    assert_eq!(Config::from_toml_str("").unwrap(), Config::default());
    let cfg = Config::from_toml_str("[appearance]\nfont_size = 18.0\n").unwrap();
    assert_eq!(cfg.appearance.font_size, 18.0);
    assert_eq!(cfg.appearance.opacity, 1.0);
    assert_eq!(cfg.terminal.scrollback_lines, 25_000);
}

#[test]
fn all_profile_kinds_round_trip() {
    let mut cfg = Config::default();
    let mut ssh = SshOptions {
        host: "h".into(),
        user: "u".into(),
        port: 2200,
        ..Default::default()
    };
    ssh.forwarded_ports.push(ForwardedPort {
        kind: PortForwardType::Dynamic,
        host: "127.0.0.1".into(),
        port: 1080,
        target_address: String::new(),
        target_port: 0,
        description: "socks".into(),
    });
    cfg.profiles
        .push(Profile::new("ssh:1", "SSH", ProfileKind::Ssh(ssh)));
    cfg.profiles.push(Profile::new(
        "serial:1",
        "Serial",
        ProfileKind::Serial(SerialOptions {
            port: "/dev/ttyS0".into(),
            stopbits: stop_bits::StopBits::OnePointFive,
            ..Default::default()
        }),
    ));
    cfg.profiles.push(Profile::new(
        "telnet:1",
        "Telnet",
        ProfileKind::Telnet(TelnetOptions {
            host: "t".into(),
            ..Default::default()
        }),
    ));
    cfg.hotkeys.insert(
        "copy".into(),
        vec![
            Hotkey::Single("Ctrl-C".into()),
            Hotkey::Sequence(vec!["Ctrl-K".into(), "C".into()]),
        ],
    );
    let text = cfg.to_toml_string().unwrap();
    assert!(text.contains("type = \"ssh\""), "{text}");
    assert!(text.contains("stopbits = 1.5"), "{text}");
    assert_eq!(Config::from_toml_str(&text).unwrap(), cfg);
}

#[test]
fn hand_written_toml_parses() {
    let text = r##"
version = 1
default_profile = "ssh:prod"

[appearance]
color_scheme = "Dracula"
opacity = 0.9
cursor = "beam"

[hotkeys]
copy = ["Ctrl-Shift-C", ["Ctrl-K", "Ctrl-C"]]
close-tab = []

[[groups]]
id = "srv"
name = "Servers"

[[profiles]]
id = "ssh:prod"
name = "Prod"
group = "srv"
type = "ssh"

[profiles.options]
host = "prod.example.com"
user = "deploy"
auth = "public-key"
private_keys = ["~/.ssh/id_ed25519"]
"##;
    let cfg = Config::from_toml_str(text).unwrap();
    assert!(cfg.validate().is_empty(), "{:?}", cfg.validate());
    let p = cfg.default_profile();
    assert_eq!(p.id, "ssh:prod");
    let ProfileKind::Ssh(o) = &p.kind else {
        panic!()
    };
    assert_eq!(o.port, 22);
    assert_eq!(o.auth, Some(SshAuth::PublicKey));
    let km = cfg.keymap(purrminal_keymap::Platform::Linux);
    assert_eq!(km.get("copy").len(), 2);
    assert!(km.get("close-tab").is_empty());
    assert_eq!(km.get("paste").len(), 2, "untouched defaults survive");
    assert_eq!(cfg.color_scheme_for(Some(&p), true).name, "Dracula");
    assert_eq!(cfg.profiles_in_group(Some("srv")).len(), 1);
}

#[test]
fn validation_catches_problems() {
    let mut cfg = Config::default();
    cfg.appearance.opacity = 1.5;
    cfg.appearance.color_scheme = "Nope".into();
    cfg.hotkeys
        .insert("copy".into(), vec![Hotkey::Single("Hyper-Q".into())]);
    cfg.hotkeys.insert("not-an-action".into(), vec![]);
    cfg.groups.push(ProfileGroup {
        id: "a".into(),
        name: "A".into(),
        parent_group_id: Some("b".into()),
        ..Default::default()
    });
    cfg.groups.push(ProfileGroup {
        id: "b".into(),
        name: "B".into(),
        parent_group_id: Some("a".into()),
        ..Default::default()
    });
    cfg.profiles.push(Profile::new(
        "x",
        "X",
        ProfileKind::Ssh(SshOptions {
            port: 0,
            ..Default::default()
        }),
    ));
    cfg.profiles.push(Profile::new(
        "x",
        "dup",
        ProfileKind::Serial(SerialOptions {
            baudrate: 12345,
            ..Default::default()
        }),
    ));
    cfg.default_profile = Some("missing".into());
    let issues = cfg.validate();
    let paths: Vec<&str> = issues.iter().map(|i| i.path.as_str()).collect();
    for expected in [
        "appearance.opacity",
        "appearance.color_scheme",
        "hotkeys.copy[0]",
        "hotkeys.not-an-action",
        "groups[0].parent_group_id",
        "profiles[1].options.host",
        "profiles[1].options.port",
        "profiles[2].id",
        "profiles[2].options.port",
        "profiles[2].options.baudrate",
        "default_profile",
    ] {
        assert!(
            paths.contains(&expected),
            "missing {expected} in {paths:#?}"
        );
    }
    assert!(cfg.has_errors());
    // Unknown scheme falls back to Tabby default rather than failing.
    assert_eq!(cfg.color_scheme_for(None, true).name, "Tabby Default");
}

#[test]
fn save_and_load_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested/config.toml");
    assert_eq!(
        Config::load(&path).unwrap(),
        Config::default(),
        "missing file = defaults"
    );
    let mut cfg = Config::default();
    cfg.appearance.font = "Iosevka".into();
    cfg.save(&path).unwrap();
    assert!(!path.with_extension("toml.tmp").exists());
    assert_eq!(Config::load(&path).unwrap(), cfg);
}

#[test]
fn rejects_newer_versions_and_bad_toml() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.toml");
    std::fs::write(&path, "version = 99\n").unwrap();
    assert!(matches!(Config::load(&path), Err(ConfigError::TooNew(99))));
    std::fs::write(&path, "[appearance\n").unwrap();
    assert!(matches!(
        Config::load(&path),
        Err(ConfigError::Parse { .. })
    ));
}

#[test]
fn migrates_app_scaffold_layout() {
    // Exactly the format of purrminal's first `src/config.rs` + tools/demo-config.toml.
    let text = r##"
color_scheme = "Tabby Default Light"
default_profile = "htop"

[terminal]
font = "Liberation Mono"
font_size = 15
scrollback = 5000
bracketed_paste = false

[hotkeys]
new-tab = ["Ctrl-Shift-T"]

[[color_schemes]]
name = "Mine"
foreground = "#ffffff"
background = "#000000"
cursor = "#ffffff"
colors = ["#000000","#110000","#001100","#111100","#000011","#110011","#001111","#ffffff","#000000","#110000","#001100","#111100","#000011","#110011","#001111","#ffffff"]

[[profiles]]
name = "htop"
type = "local"
command = "htop"

[[profiles]]
name = "localhost (ssh)"
type = "ssh"
host = "localhost"
port = 2222
user = "me"
identity_file = "~/.ssh/id_ed25519"
extra_args = ["-v"]
"##;
    let cfg = Config::from_toml_str(text).unwrap();
    assert_eq!(cfg.appearance.color_scheme, "Tabby Default Light");
    assert_eq!(cfg.appearance.font_size, 15.0);
    assert_eq!(cfg.terminal.scrollback_lines, 5000);
    assert!(!cfg.terminal.bracketed_paste);
    assert_eq!(cfg.appearance.custom_color_schemes[0].name, "Mine");
    assert_eq!(
        cfg.hotkeys["new-tab"],
        vec![Hotkey::Single("Ctrl-Shift-T".into())]
    );
    assert_eq!(cfg.default_profile.as_deref(), Some("local:htop"));
    let ProfileKind::Local(l) = &cfg.profile("local:htop").unwrap().kind else {
        panic!()
    };
    assert_eq!(l.command, "htop");
    let ssh = cfg.profile("ssh:localhost--ssh-").unwrap();
    assert_eq!(ssh.name, "localhost (ssh)");
    let ProfileKind::Ssh(o) = &ssh.kind else {
        panic!()
    };
    assert_eq!(
        (o.host.as_str(), o.port, o.user.as_str()),
        ("localhost", 2222, "me")
    );
    assert_eq!(o.private_keys, vec!["~/.ssh/id_ed25519".to_string()]);
    assert!(cfg.validate().is_empty(), "{:?}", cfg.validate());
}

#[test]
fn migrates_version_zero_layout() {
    let text = "[appearance]\ntheme = \"Monokai Soda\"\n[terminal]\nfont = \"Fira Code\"\nfont_size = 13.0\nscrollback_lines = 100\n";
    let cfg = Config::from_toml_str(text).unwrap();
    assert_eq!(cfg.version, CURRENT_VERSION);
    assert_eq!(cfg.appearance.color_scheme, "Monokai Soda");
    assert_eq!(cfg.appearance.font, "Fira Code");
    assert_eq!(cfg.appearance.font_size, 13.0);
    assert_eq!(cfg.terminal.scrollback_lines, 100);
}

#[test]
fn imports_tabby_yaml() {
    let text = include_str!("../tests/fixtures/tabby-config.yaml");
    let r = import::import_tabby_yaml(text).unwrap();
    let c = &r.config;
    assert_eq!(c.appearance.opacity, 0.85);
    assert_eq!(c.appearance.tabs_location, TabsLocation::Bottom);
    assert_eq!(c.appearance.color_scheme_mode, ColorSchemeMode::Auto);
    assert_eq!(c.appearance.font, "JetBrains Mono");
    assert_eq!(c.appearance.font_weight, 300);
    assert_eq!(c.appearance.cursor, CursorShape::Beam);
    assert!(!c.appearance.cursor_blink);
    assert_eq!(c.terminal.bell, Bell::Audible);
    assert!(c.terminal.copy_on_select);
    assert!(!c.terminal.recover_tabs);
    assert_eq!(c.terminal.scrollback_lines, 50_000);
    // Built-in scheme referenced by name, unknown one stored as custom.
    assert_eq!(c.appearance.color_scheme, "Dracula");
    assert_eq!(c.appearance.light_color_scheme, "My Paper");
    assert_eq!(c.appearance.custom_color_schemes.len(), 1);
    assert_eq!(
        c.color_scheme_for(None, false).background.to_string(),
        "#fafafa"
    );

    // Hotkeys: only overrides kept; sequences and per-profile maps preserved.
    let platform = purrminal_keymap::Platform::current();
    assert_eq!(
        c.hotkeys.contains_key("copy"),
        platform == purrminal_keymap::Platform::MacOS,
        "Ctrl-Shift-C overrides the macOS copy default, not the Linux or Windows default"
    );
    assert_eq!(
        c.keymap(platform).get("copy"),
        &[purrminal_keymap::KeySequence::parse("Ctrl-Shift-C").unwrap()]
    );
    assert_eq!(
        c.hotkeys["paste"],
        vec![Hotkey::Single("Ctrl-Alt-V".into())]
    );
    assert_eq!(
        c.hotkeys["new-tab"],
        vec![Hotkey::Sequence(vec!["Ctrl-A".into(), "C".into()])]
    );
    assert_eq!(c.hotkeys["close-tab"], vec![]);
    assert!(c.hotkeys.contains_key("profile.ssh:custom:prod:1234"));

    // Profiles: split-layout skipped, local:default added.
    assert_eq!(r.skipped_profiles, vec!["Saved layout".to_string()]);
    let ids: Vec<&str> = c.profiles.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "local:default",
            "ssh:custom:prod:1234",
            "ssh:custom:child:5678",
            "local:custom:zsh:1",
            "serial:custom:r:1",
            "telnet:custom:mud:1"
        ]
    );
    assert_eq!(c.default_profile().id, "ssh:custom:prod:1234");
    let prod = c.profile("ssh:custom:prod:1234").unwrap();
    let ProfileKind::Ssh(o) = &prod.kind else {
        panic!()
    };
    assert_eq!(
        (o.host.as_str(), o.port, o.user.as_str()),
        ("prod.example.com", 2222, "deploy")
    );
    assert_eq!(o.private_keys, vec!["/home/me/.ssh/id_ed25519".to_string()]);
    assert!(o.agent_forward);
    assert_eq!(o.forwarded_ports[0].target_port, 80);
    assert_eq!(
        (o.socks_proxy_host.as_deref(), o.socks_proxy_port),
        (Some("socks.corp.example"), Some(1080))
    );
    assert_eq!(o.http_proxy_host, None);
    assert_eq!(prod.group.as_deref(), Some("grp-servers"));
    assert!(prod.disable_dynamic_title);

    let child = c.profile("ssh:custom:child:5678").unwrap();
    let legacy = c
        .groups
        .iter()
        .find(|g| g.name == "Legacy Group Name")
        .expect("legacy group created");
    assert_eq!(child.group.as_deref(), Some(legacy.id.as_str()));

    let ProfileKind::Local(l) = &c.profile("local:custom:zsh:1").unwrap().kind else {
        panic!()
    };
    assert_eq!(l.env.get("FOO").map(String::as_str), Some("bar"));
    assert!(!l.env.contains_key("__nonStructural"));
    let ProfileKind::Serial(s) = &c.profile("serial:custom:r:1").unwrap().kind else {
        panic!()
    };
    assert_eq!(
        (s.baudrate, s.parity, s.stopbits, s.input_newlines, s.output_newlines),
        (
            9600,
            Parity::Even,
            stop_bits::StopBits::OnePointFive,
            Newlines::Crlf,
            Newlines::Keep
        )
    );
    let ProfileKind::Telnet(t) = &c.profile("telnet:custom:mud:1").unwrap().kind else {
        panic!()
    };
    assert_eq!((t.port, t.input_mode), (4000, TelnetInputMode::Readline));

    // Secrets never copied, and the user is told.
    let toml = c.to_toml_string().unwrap();
    assert!(!toml.contains("hunter2"));
    assert!(
        r.warnings.iter().any(|w| w.contains("password")),
        "{:?}",
        r.warnings
    );
    assert!(
        r.warnings.iter().any(|w| w.contains("known hosts")),
        "{:?}",
        r.warnings
    );

    // Result is valid and survives a TOML round trip.
    let errors: Vec<_> = c
        .validate()
        .into_iter()
        .filter(|i| i.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    assert_eq!(&Config::from_toml_str(&toml).unwrap(), c);
}

#[test]
fn import_of_minimal_yaml() {
    let r = import::import_tabby_yaml("version: 1\n").unwrap();
    assert_eq!(r.config.profiles.len(), 1);
    assert!(r.config.validate().is_empty());
    assert!(import::import_tabby_yaml(": : :\n  - [").is_err());
}

#[test]
fn jump_host_cycles_and_proxy_conflicts_are_reported() {
    let mut c = Config::default();
    let mk = |id: &str, jump: Option<&str>| {
        Profile::new(
            id,
            id,
            ProfileKind::Ssh(SshOptions {
                host: "h".into(),
                jump_host: jump.map(Into::into),
                ..Default::default()
            }),
        )
    };
    c.profiles.push(mk("a", Some("b")));
    c.profiles.push(mk("b", Some("a")));
    let mut p = mk("c", None);
    if let ProfileKind::Ssh(o) = &mut p.kind {
        o.socks_proxy_host = Some("s".into());
        o.http_proxy_host = Some("h".into());
    }
    c.profiles.push(p);
    let issues = c.validate();
    assert!(
        issues.iter().any(|i| i.message.contains("cycle")),
        "{issues:?}"
    );
    assert!(
        issues
            .iter()
            .any(|i| i.message.contains("only the first is used")),
        "{issues:?}"
    );
    assert!(c.jump_chain("a").is_err());
    let bi = c.profiles.iter().position(|p| p.id == "b").unwrap();
    c.profiles[bi] = mk("b", None);
    let chain = c.jump_chain("a").unwrap();
    assert_eq!(
        chain.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        ["b"]
    );
}

#[test]
fn ambiguous_defaults_use_an_unconfigured_builtin_shell_but_missing_defaults_keep_unique_local() {
    let mut config = Config::default();
    let custom = |id, name| Profile::new(id, name, ProfileKind::Local(LocalOptions {
        command: "do-not-start-fixture".to_owned(), ..LocalOptions::default()
    }));
    config.profiles = vec![
        custom("local:default", "A"),
        custom("local:default", "B"),
        custom("local:default:1", "Unique"),
    ];
    config.default_profile = Some("local:default".into());
    for _ in 0..2 {
        assert!(config.resolve_profile("local:default").is_err());
        assert!(config.profile("local:default").is_none());
        assert!(matches!(config.resolve_profile("missing"), Ok(None)));
        assert!(config.has_ambiguous_default());
        assert!(config.validate().iter().any(|i| i.path == "default_profile"
            && i.severity == Severity::Error && i.message.contains("duplicate")));
        let selected = config.default_profile();
        assert_eq!(selected.id, "local:default:2");
        assert!(matches!(selected.kind, ProfileKind::Local(o) if o.command.is_empty()));
        config.profiles.swap(0, 1);
    }
    config.default_profile = Some("missing".into());
    assert!(!config.has_ambiguous_default());
    assert_eq!(config.default_profile().name, "Unique");
}

#[test]
fn jump_chain_rejects_duplicate_target_or_bastion_before_lookup() {
    let ssh = |id, name, jump: Option<&str>| {
        Profile::new(id, name, ProfileKind::Ssh(SshOptions {
            host: "fixture.invalid".into(),
            jump_host: jump.map(str::to_owned),
            ..SshOptions::default()
        }))
    };
    let mut c = Config::default();
    c.profiles = vec![
        ssh("target", "Target", Some("jump")),
        ssh("jump", "A", None),
        ssh("jump", "B", None),
    ];
    assert_eq!(c.jump_chain("target").unwrap_err(), "jump host: duplicate profile ID \"jump\"");
    assert!(c.validate().iter().any(|i| i.path.ends_with("options.jump_host")
        && i.message.contains("duplicate")));
    c.profiles.pop();
    assert_eq!(c.jump_chain("target").unwrap()[0].name, "A");
    c.profiles.push(ssh("target", "Other target", None));
    assert_eq!(c.jump_chain("target").unwrap_err(), "duplicate profile ID \"target\"");
}

#[test]
fn route_diagnostics_distinguish_missing_hops_and_real_cycles() {
    let ssh = |id, jump: Option<&str>| Profile::new(id, id, ProfileKind::Ssh(SshOptions {
        host: "offline.fixture.invalid".into(),
        user: "fixture".into(),
        jump_host: jump.map(str::to_owned),
        ..SshOptions::default()
    }));
    let local = |id| Profile::new(id, id, ProfileKind::Local(LocalOptions::default()));
    let config = Config {
        default_profile: None,
        profiles: vec![
            ssh("front", Some("relay")),                 // 0
            ssh("relay", Some("missing-cycle")),
            ssh("other-front", Some("other-relay")),
            ssh("other-relay", Some("duplicate-cycle")),
            ssh("duplicate-cycle", None),
            ssh("duplicate-cycle", None),               // 5
            ssh("local-front", Some("local-relay")),
            ssh("local-relay", Some("local-cycle")),
            local("local-cycle"),
            ssh("root-cycle", Some("hop1")),
            ssh("root-cycle", Some("hop1")),             // 10
            ssh("self", Some("self")),
            ssh("head", Some("north")),
            ssh("north", Some("south")),
            ssh("south", Some("north")),
            ssh("dup-self", Some("dup-self")),           // 15
            ssh("dup-self", None),
            ssh("left", Some("hop1")),
            ssh("right", Some("hop1")),
            ssh("hop1", Some("hop2")),
            ssh("hop2", None),                            // 20
        ],
        ..Config::default()
    };
    let issues = config.validate();
    assert_eq!(
        issues.iter().map(|i| (i.severity, i.path.as_str(), i.message.as_str())).collect::<Vec<_>>(),
        [
            (Severity::Error, "profiles[1].options.jump_host", "unknown profile \"missing-cycle\""),
            (Severity::Error, "profiles[3].options.jump_host", "duplicate profile ID \"duplicate-cycle\""),
            (Severity::Error, "profiles[5].id", "duplicate profile id \"duplicate-cycle\""),
            (Severity::Error, "profiles[10].id", "duplicate profile id \"root-cycle\""),
            (Severity::Error, "profiles[11].options.jump_host", "profile jumps through itself"),
            (Severity::Error, "profiles[12].options.jump_host", "jump host chain forms a cycle"),
            (Severity::Error, "profiles[13].options.jump_host", "jump host chain forms a cycle"),
            (Severity::Error, "profiles[14].options.jump_host", "jump host chain forms a cycle"),
            (Severity::Error, "profiles[15].options.jump_host", "duplicate profile ID \"dup-self\""),
            (Severity::Error, "profiles[16].id", "duplicate profile id \"dup-self\""),
        ]
    );
    for (id, expected) in [
        ("missing-cycle", "unknown profile \"missing-cycle\""),
        ("front", "unknown jump host profile \"missing-cycle\""),
        ("other-front", "jump host: duplicate profile ID \"duplicate-cycle\""),
        ("local-front", "jump host \"local-cycle\" is not an SSH profile"),
        ("root-cycle", "duplicate profile ID \"root-cycle\""),
        ("head", "jump host chain forms a cycle at \"north\""),
    ] {
        assert_eq!(config.jump_chain(id).unwrap_err(), expected);
    }
    for id in ["left", "right"] {
        let chain = config.jump_chain(id).unwrap();
        assert_eq!(chain.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["hop2", "hop1"]);
    }
}

#[test]
fn legacy_group_import_preserves_distinct_names_in_both_profile_orders() {
    let source = [
        ("ssh:space", "Lab Ops"),
        ("ssh:hyphen", "lab-ops"),
        ("ssh:literal", "imported:lab-ops"),
        ("ssh:literal-suffix", "imported:lab-ops-2"),
        ("ssh:space-again", "Lab Ops"),
    ];
    for reversed in [false, true] {
        let mut rows = source;
        if reversed {
            rows.reverse();
        }
        let mut yaml = String::from(r#"version: 1
groups:
  - id: "imported:lab-ops-3"
    name: Declared collision guard
profiles:
"#);
        for (id, name) in rows {
            yaml.push_str(&format!(
                "  - id: {id:?}\n    name: {id:?}\n    type: ssh\n    group: {name:?}\n    options: {{ host: offline.fixture.invalid }}\n"
            ));
        }
        let report = import::import_tabby_yaml(&yaml).unwrap();
        let config = &report.config;
        let group_id = |id| config.profile(id).unwrap().group.as_deref().unwrap();
        assert_eq!(config.groups.len(), 5, "reversed={reversed}");
        assert_eq!(group_id("ssh:space"), group_id("ssh:space-again"));
        for (id, expected_name) in source {
            let group = group_id(id);
            let matching: Vec<_> = config.groups.iter().filter(|g| g.id == group).collect();
            assert_eq!(matching.len(), 1, "{id}, reversed={reversed}");
            assert_eq!(matching[0].name, expected_name, "{id}, reversed={reversed}");
            assert!(
                !["imported:lab-ops", "imported:lab-ops-2", "imported:lab-ops-3"].contains(&group),
                "{id} used reserved source spelling {group:?}, reversed={reversed}"
            );
        }
        assert_eq!(
            config.groups.iter().find(|g| g.id == "imported:lab-ops-3").unwrap().name,
            "Declared collision guard"
        );
    }
}

#[test]
fn legacy_group_import_preserves_declared_and_parent_links_and_raw_ssh_defaults() {
    let report = import::import_tabby_yaml(r#"version: 1
profileDefaults:
  ssh:
    options: { host: global.invalid, user: global, port: 2201 }
groups:
  - id: exact-id
    name: Declared display
    defaults:
      ssh:
        options: { host: exact.invalid, user: exact, port: 2202 }
  - id: second-id
    name: exact-id
    defaults:
      ssh:
        options: { host: second.invalid, user: second, port: 2203 }
  - id: child
    name: Existing child
    parentGroupId: exact-id
  - id: unresolved-child
    name: Unresolved child
    parentGroupId: "imported:future-parent"
profiles:
  - { id: "ssh:id", name: By ID, type: ssh, group: exact-id }
  - { id: "ssh:name", name: By display, type: ssh, group: Declared display }
  - { id: "ssh:child", name: By child, type: ssh, group: child }
  - { id: "ssh:inferred", name: Inferred, type: ssh, group: Future Parent }
"#).unwrap();
    let config = &report.config;
    let group = |id| config.groups.iter().find(|g| g.id == id).unwrap();
    let profile_group_and_endpoint = |id| {
        let profile = config.profile(id).unwrap();
        let ProfileKind::Ssh(options) = &profile.kind else {
            panic!("expected SSH fixture for {id}");
        };
        (
            profile.group.as_deref().unwrap(),
            options.host.as_str(),
            options.user.as_str(),
            options.port,
        )
    };
    assert_eq!(group("child").parent_group_id.as_deref(), Some("exact-id"));
    assert_eq!(
        group("unresolved-child").parent_group_id.as_deref(),
        Some("imported:future-parent")
    );
    assert_eq!(
        profile_group_and_endpoint("ssh:id"),
        ("exact-id", "exact.invalid", "exact", 2202)
    );
    // Display-name import changes group membership, not the original
    // raw source-ID lookup rule for inheriting an SSH endpoint.
    assert_eq!(
        profile_group_and_endpoint("ssh:name"),
        ("exact-id", "global.invalid", "global", 2201)
    );
    assert_eq!(
        profile_group_and_endpoint("ssh:child"),
        ("child", "global.invalid", "global", 2201)
    );
    let (inferred, host, user, port) = profile_group_and_endpoint("ssh:inferred");
    assert_ne!(inferred, "imported:future-parent");
    assert_eq!(group(inferred).name, "Future Parent");
    assert_eq!((host, user, port), ("global.invalid", "global", 2201));
    assert!(!config.groups.iter().any(|g| g.id == "imported:future-parent"));
}

#[test]
fn imports_ssh_endpoint_defaults_in_tabby_precedence_order() {
    let input = include_str!("../tests/fixtures/ssh-defaults.yaml");
    let report = import::import_tabby_yaml(input).unwrap();
    let imported = |id| {
        let ProfileKind::Ssh(options) = &report.config.profile(id).unwrap().kind else {
            panic!("not an SSH profile: {id}");
        };
        (options.host.as_str(), options.user.as_str(), options.port)
    };
    assert_eq!(imported("ssh:group"), ("lab.invalid", "bob", 2202));
    assert_eq!(imported("ssh:explicit"), ("explicit.invalid", "explicit-account", 2203));
    assert_eq!(imported("ssh:global"), ("global.invalid", "alice", 2201));
    assert_eq!(imported("ssh:parent-not-inherited"), ("global.invalid", "alice", 2201));
    assert_eq!(imported("ssh:explicit-null"), ("", "bob", 2202));
    let ProfileKind::Telnet(options) = &report.config.profile("telnet:control").unwrap().kind else {
        panic!("not a Telnet profile");
    };
    assert_eq!((options.host.as_str(), options.port), ("telnet.invalid", 23));
    // Each of the five SSH rows has an effective inline password. A
    // specific value-free notice replaces the old generic default warning.
    assert_eq!(report.warnings.iter().filter(|w| w.contains("inline password dropped")).count(), 5);
    assert!(!report.warnings.iter().any(|w| w.contains("were not inherited")));
    for secret in ["SYNTHETIC_GLOBAL_MARKER", "SYNTHETIC_GROUP_MARKER"] {
        assert!(!report.config.to_toml_string().unwrap().contains(secret));
        assert!(!report.warnings.iter().any(|w| w.contains(secret)));
    }
}

#[test]
fn imports_effective_serial_options_by_raw_group_id_and_wire_direction() {
    let report = import::import_tabby_yaml(r#"
version: 8
profileDefaults:
  serial:
    options: {port: COM7, baudrate: 9600, databits: 8, stopbits: 2, parity: odd, rtscts: false, xon: true, xoff: true, slowSend: true, inputNewlines: cr, outputNewlines: lf}
groups:
  - id: rig
    name: Display
    defaults:
      serial:
        options: {baudrate: 19200.0, databits: 7, rtscts: true, xon: false, xoff: false, inputNewlines: crlf}
  - {id: child, name: Child, parentGroupId: rig}
profiles:
  - {id: group, type: serial, group: rig}
  - {id: own, type: serial, group: rig, options: {port: COM2, baudrate: 57600, rtscts: false, xon: false, xoff: false, slowSend: false, inputNewlines: null}}
  - {id: global, type: serial}
  - {id: namesake, type: serial, group: Display}
  - {id: child, type: serial, group: child}
  - {id: control, type: telnet, group: rig, options: {host: offline.invalid, inputNewlines: lf, outputNewlines: null}}
"#).unwrap();
    let c = report.config;
    let serial = |id| {
        let ProfileKind::Serial(o) = &c.profile(id).unwrap().kind else { panic!() };
        o
    };
    let defaults = SerialOptions {
        port: "COM7".into(), baudrate: 9600, databits: 8, stopbits: stop_bits::StopBits::Two,
        parity: Parity::Odd, rtscts: false, xon: true, xoff: true, slow_send: true,
        input_newlines: Newlines::Lf, output_newlines: Newlines::Cr,
    };
    for id in ["global", "namesake", "child"] {
        assert_eq!(serial(id), &defaults, "{id}");
    }
    let grouped = SerialOptions {
        baudrate: 19200, databits: 7, rtscts: true, xon: false, xoff: false,
        output_newlines: Newlines::Crlf, ..defaults
    };
    assert_eq!(serial("group"), &grouped);
    let own = SerialOptions {
        port: "COM2".into(), baudrate: 57600, rtscts: false, xon: false, xoff: false, slow_send: false,
        output_newlines: Newlines::Keep, ..grouped
    };
    assert_eq!(serial("own"), &own);
    let ProfileKind::Telnet(t) = &c.profile("control").unwrap().kind else { panic!() };
    assert_eq!(t.output_newlines, Newlines::Lf);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(Config::from_toml_str(&c.to_toml_string().unwrap()).unwrap(), c);
}

#[test]
fn serial_import_masks_nulls_and_warns_without_copying_unsupported_option_values() {
    let report = import::import_tabby_yaml(r#"
version: 8
profileDefaults:
  serial:
    options: {port: COM7, baudrate: 9600, inputNewlines: cr, outputNewlines: crlf, inputMode: readline-hex}
groups:
  - id: group
    defaults:
      serial:
        options: {outputNewlines: null, xany: true}
profiles:
  - {id: one, type: serial, group: group, options: {port: "", baudrate: null, inputMode: null, inputNewlines: implicit_cr}}
  - {id: two, type: serial, options: {baudrate: 57600, inputNewlines: strip, outputNewlines: implicit_lf, outputMode: PRIVATE_FIXTURE, scripts: [{send: PRIVATE_SCRIPT_FIXTURE}]}}
  - {id: three, type: serial, options: {outputNewlines: implicit_PRIVATE_FIXTURE, inputMode: null}}
"#).unwrap();
    let two_way = |id| {
        let ProfileKind::Serial(o) = &report.config.profile(id).unwrap().kind else { panic!() };
        (o.input_newlines, o.output_newlines)
    };
    assert_eq!(two_way("one"), (Newlines::Keep, Newlines::ImplicitCr));
    assert_eq!(two_way("two"), (Newlines::ImplicitLf, Newlines::Strip));
    assert_eq!(two_way("three"), (Newlines::Keep, Newlines::Cr));
    let ProfileKind::Serial(o) = &report.config.profile("one").unwrap().kind else { panic!() };
    assert_eq!(o.port.as_str(), "");
    assert_eq!(o.baudrate, SerialOptions::default().baudrate);
    let warning = |row, field: &str| {
        let prefix = format!("serial profile at source row {row}: options.{field} ");
        report.warnings.iter().any(|w| w.starts_with(&prefix))
    };
    for (row, field) in [(1, "port"), (1, "baudrate"), (1, "xany"),
        (2, "inputMode"), (2, "outputMode"), (2, "scripts"),
        (3, "outputNewlines")] {
        assert!(warning(row, field), "missing {row}:{field} in {:?}", report.warnings);
    }
    assert_eq!(report.warnings.len(), 7);
    assert!(!report.warnings.join(" ").contains("PRIVATE_"));
    assert!(!report.config.to_toml_string().unwrap().contains("PRIVATE_"));
}

#[test]
fn telnet_options_inherit_per_leaf_including_an_explicit_null() {
    let report = import::import_tabby_yaml(r#"
version: 8
profileDefaults:
  telnet:
    options: {host: global.invalid, port: 16010, inputMode: local-echo, inputNewlines: cr, outputNewlines: crlf}
  serial:
    options: {port: unrelated}
groups:
  - id: rig
    name: Display
    defaults:
      telnet:
        options: {host: group.invalid, port: '16011', inputMode: null, inputNewlines: lf, outputNewlines: cr}
  - {id: child, name: Child, parentGroupId: rig}
profiles:
  - {id: global, type: telnet}
  - {id: group, type: telnet, group: rig}
  - {id: own, type: telnet, group: rig, options: {port: 16012, inputMode: local-echo, outputNewlines: lf}}
  - {id: namesake, type: telnet, group: Display}
  - {id: child, type: telnet, group: child}
  - {id: masked, type: telnet, group: rig, options: {host: null, port: null, inputNewlines: null, outputNewlines: null}}
"#).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let telnet = |id| {
        let ProfileKind::Telnet(o) = &report.config.profile(id).unwrap().kind else { panic!() };
        (o.host.as_str(), o.port, o.input_mode, o.output_newlines, o.input_newlines)
    };
    let global = ("global.invalid", 16010, TelnetInputMode::LocalEcho, Newlines::Cr, Newlines::Crlf);
    for id in ["global", "namesake", "child"] {
        assert_eq!(telnet(id), global, "{id}");
    }
    assert_eq!(telnet("group"), ("group.invalid", 16011, TelnetInputMode::Normal, Newlines::Lf, Newlines::Cr));
    assert_eq!(telnet("own"), ("group.invalid", 16012, TelnetInputMode::LocalEcho, Newlines::Lf, Newlines::Lf));
    assert_eq!(telnet("masked"), ("", 23, TelnetInputMode::Normal, Newlines::Keep, Newlines::Keep));
    assert_eq!(Config::from_toml_str(&report.config.to_toml_string().unwrap()).unwrap(), report.config);
}

#[test]
fn telnet_import_does_not_wrap_ports_or_apply_peer_line_endings_to_keys() {
    let report = import::import_tabby_yaml(r#"
version: 8
profileDefaults:
  telnet:
    options: {host: loopback.invalid}
profiles:
  - {id: defaults, type: telnet}
  - {id: opposite, type: telnet, options: {port: 65535.0, inputMode: readline, inputNewlines: cr, outputNewlines: lf}}
  - {id: masked, type: telnet, options: {port: 65536, inputMode: readline-hex, outputNewlines: null}}
  - {id: malformed, type: telnet, options: {port: 23.5, inputMode: PRIVATE_MODE, inputNewlines: PRIVATE_RULE, outputNewlines: PRIVATE_RECEIVE, outputMode: PRIVATE_VIEW, scripts: [{send: PRIVATE_PAYLOAD}]}}
  - {id: negative, type: telnet, options: {port: -1, outputNewlines: null}}
  - {id: zero, type: telnet, options: {port: 0, outputNewlines: null}}
"#).unwrap();
    let telnet = |id| {
        let ProfileKind::Telnet(o) = &report.config.profile(id).unwrap().kind else { panic!() };
        (o.port, o.input_mode, o.output_newlines, o.input_newlines)
    };
    assert_eq!(telnet("defaults"), (23, TelnetInputMode::LocalEcho, Newlines::Keep, Newlines::Crlf));
    assert_eq!(telnet("opposite"), (65535, TelnetInputMode::Readline, Newlines::Cr, Newlines::Lf));
    assert_eq!(telnet("masked"), (0, TelnetInputMode::ReadlineHex, Newlines::Keep, Newlines::Keep));
    assert_eq!(telnet("malformed"), (0, TelnetInputMode::Normal, Newlines::Keep, Newlines::Keep));
    for id in ["negative", "zero"] { assert_eq!(telnet(id).0, 0, "{id}"); }
    for (row, field) in [
        (4, "outputNewlines"),
        (3, "port"), (4, "inputMode"), (4, "inputNewlines"),
        (4, "outputMode"), (4, "scripts"), (4, "port"), (5, "port"), (6, "port"),
    ] {
        let prefix = format!("telnet profile at source row {row}: options.{field} ");
        assert!(report.warnings.iter().any(|w| w.starts_with(&prefix)), "{prefix}");
    }
    assert_eq!(report.warnings.len(), 9);
    assert!(!report.warnings.iter().any(|w| w.starts_with("telnet profile at source row 3: options.inputMode")));
    assert!(!report.warnings.join(" ").contains("PRIVATE_"));
    assert!(!report.config.to_toml_string().unwrap().contains("PRIVATE_"));
    let legacy: TelnetOptions = toml::from_str("host = 'loopback.invalid'").unwrap();
    assert_eq!(legacy.output_newlines, Newlines::Crlf);
    assert_eq!(legacy.input_newlines, Newlines::Keep, "native TOML must not adopt Tabby's receive default");
}

#[test]
fn telnet_and_serial_preserve_extended_line_endings_through_native_toml() {
    for (key, native, expected) in [
        ("strip", "strip", Newlines::Strip),
        ("implicit_cr", "implicit-cr", Newlines::ImplicitCr),
        ("implicit_lf", "implicit-lf", Newlines::ImplicitLf),
    ] {
        let source = format!(
            "profiles:\n  - {{id: t, type: telnet, options: {{inputNewlines: {key}, outputNewlines: {key}}}}}\n  - {{id: s, type: serial, options: {{port: tty-test, baudrate: 9600, inputNewlines: {key}, outputNewlines: {key}}}}}"
        );
        let report = import::import_tabby_yaml(&source).unwrap();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        let toml = report.config.to_toml_string().unwrap();
        assert!(toml.contains(&format!("input_newlines = \"{native}\"")));
        let config = Config::from_toml_str(&toml).unwrap();
        let ProfileKind::Telnet(t) = &config.profile("t").unwrap().kind else { panic!() };
        let ProfileKind::Serial(s) = &config.profile("s").unwrap().kind else { panic!() };
        assert_eq!([t.input_newlines, t.output_newlines, s.input_newlines, s.output_newlines], [expected; 4]);
    }
}

#[test]
fn unsupported_telnet_receive_modes_warn_and_do_not_mangle_the_stream() {
    for field in ["unknown", "implicit", "false", "{}", "[]"] {
        let report = import::import_tabby_yaml(&format!(
            "profileDefaults: {{ telnet: {{ options: {{ outputNewlines: crlf }} }} }}\n\
             profiles: [{{ id: one, type: telnet, options: {{ outputNewlines: {field} }} }}]"
        )).unwrap();
        let ProfileKind::Telnet(t) = &report.config.profile("one").unwrap().kind else { panic!() };
        assert_eq!(t.input_newlines, Newlines::Keep);
        assert_eq!(report.warnings, [
            "telnet profile at source row 1: options.outputNewlines cannot be represented; incoming line endings are kept"
        ]);
    }
}

#[test]
fn duplicate_source_profile_ids_stop_import_in_both_orders() {
    // The old suffix-based converter could output two p-2 profiles and
    // quietly turn "p" into a reference to whichever row came first.
    for first_kind in ["ssh", "unsupported"] {
        for swap in [false, true] {
            let a = format!("  - {{ id: p, name: A, type: {first_kind} }}\n");
            let b = "  - { id: p, name: B, type: ssh }\n";
            let (first, second) = if swap { (b, a.as_str()) } else { (a.as_str(), b) };
            let yaml = format!(
                "terminal: {{ profile: p }}\nprofiles:\n{first}{second}  - {{ id: p-2, type: ssh }}\n"
            );
            let error = import::import_tabby_yaml(&yaml).unwrap_err().to_string();
            assert!(error.contains("duplicate Tabby profile ID"), "{error}");
            assert!(error.contains("\"p\"") && error.contains("1 and 2"), "{error}");
        }
    }
}

#[test]
fn generated_import_ids_do_not_claim_explicit_or_referenced_ids() {
    let input = r#"
terminal:
  profile: ssh:imported:0
hotkeys:
  profile:
    ssh:imported:3: ["Ctrl-Shift-U"]
profiles:
  - type: ssh
    name: No ID
    options: { host: auto.invalid }
  - id: ssh:imported:0
    type: ssh
    name: Reserved explicit
    options: { host: explicit.invalid }
  - id: jump-test
    type: ssh
    name: Missing jump
    options: { host: target.invalid, jumpHost: "ssh:imported:3-2" }
  - type: ssh
    name: Second missing ID
    options: { host: another.invalid }
  - id: ssh:imported:0-2
    type: ssh
    name: Reserved suffix
    options: { host: suffix.invalid }
"#;
    let config = import::import_tabby_yaml(input).unwrap().config;
    assert_eq!(config.default_profile().name, "Reserved explicit");
    assert_eq!(config.profile("ssh:imported:0-2").unwrap().name, "Reserved suffix");
    assert_eq!(config.profile("ssh:imported:0-3").unwrap().name, "No ID");
    assert!(config.profile("ssh:imported:3").is_none());
    assert!(config.jump_chain("jump-test").unwrap_err().contains("unknown jump host"));
    assert_eq!(config.profile("ssh:imported:3-3").unwrap().name, "Second missing ID");
}

#[test]
fn generated_import_id_does_not_turn_missing_default_into_ssh() {
    let input = r#"
terminal:
  profile: ssh:imported:0
profiles:
  - type: ssh
    name: Not the default
    options: { host: placeholder.invalid }
"#;
    let config = import::import_tabby_yaml(input).unwrap().config;
    assert_eq!(config.default_profile().id, "local:default");
    assert_eq!(config.profile("ssh:imported:0-2").unwrap().name, "Not the default");
}

#[test]
fn absent_default_does_not_select_remote_named_like_builtin() {
    let input = r#"
terminal:
  profile: missing-target
profiles:
  - id: local:default
    type: ssh
    name: Not a local shell
    options: { host: placeholder.invalid }
  - id: local:default-2
    type: ssh
    name: Also not local
    options: { host: other.invalid }
"#;
    let config = import::import_tabby_yaml(input).unwrap().config;
    assert!(matches!(config.default_profile().kind, ProfileKind::Local(_)));
    assert_eq!(config.default_profile().id, "local:default-3");
    assert_eq!(config.profile("local:default").unwrap().name, "Not a local shell");
}

#[test]
fn first_publish_preserves_an_ordinary_file_created_after_staging() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let winner = b"version = 1\n# First editor's ordinary settings file.\n";

    // Stage and sync before creating the destination, just as it could
    // appear after the first-save snapshot check, without relying on timing.
    assert!(!path.exists());
    let mut staged = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
    staged.write_all(b"version = 1\n# First Tabby save.\n").unwrap();
    staged.as_file().sync_all().unwrap();
    let temporary_path = staged.path().to_owned();
    fs::write(&path, winner).unwrap();

    assert!(matches!(publish_staged(staged, &path, true), Err(ConfigError::Changed)));
    assert_eq!(fs::read(&path).unwrap(), winner);
    assert!(!temporary_path.exists(), "failed publication left staging behind");
}

#[test]
fn explicit_replacement_can_publish_over_an_ordinary_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let replacement = b"version = 1\n# Replacement requested.\n";
    fs::write(&path, b"version = 1\n# Superseded.\n").unwrap();
    let mut staged = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
    staged.write_all(replacement).unwrap();
    staged.as_file().sync_all().unwrap();
    let temporary_path = staged.path().to_owned();

    publish_staged(staged, &path, false).unwrap();
    assert_eq!(fs::read(&path).unwrap(), replacement);
    assert!(!temporary_path.exists());
}

#[cfg(unix)]
#[test]
fn first_save_and_private_replacement_do_not_grant_group_or_other_access() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut config = Config::default();

    let first = config.save_if_unchanged(&path, None).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), first);
    let mode = || fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode() & 0o077, 0);

    // Verify replacement remains private without altering global test umask.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    config.appearance.font_size = 17.0;
    let second = config.save_if_unchanged(&path, Some(&first)).unwrap();
    assert_ne!(first, second);
    assert_eq!(fs::read_to_string(&path).unwrap(), second);
    assert_eq!(mode() & 0o077, 0);
}

#[test]
fn effective_font_preserves_supported_sizes_and_normalizes_steps() {
    for size in [4.0, 6.0, 48.0, 49.0, 49.25, 72.0, 128.0] {
        assert_eq!(effective_font_size(size), size);
    }
    assert_eq!(Appearance::default().font_size, DEFAULT_FONT_SIZE);
    assert_eq!(effective_font_size(-100.0), FONT_SIZE_MIN);
    assert_eq!(effective_font_size(200.0), FONT_SIZE_MAX);
    for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(effective_font_size(invalid), DEFAULT_FONT_SIZE);
        assert_eq!(step_font_size(invalid, 1), DEFAULT_FONT_SIZE + 1.0);
    }
    assert_eq!(step_font_size(48.25, 1), 49.25);
    assert_eq!(step_font_size(49.25, -1), 48.25);
    assert_eq!(step_font_size(-100.0, 1), 5.0);
    assert_eq!(step_font_size(200.0, -1), 127.0);
    assert_eq!(step_font_size(FONT_SIZE_MIN, i32::MIN), FONT_SIZE_MIN);
    assert_eq!(step_font_size(FONT_SIZE_MAX, i32::MAX), FONT_SIZE_MAX);
}

#[test]
fn effective_scrollback_steps_cannot_wrap_or_reverse_direction() {
    for raw in [0, 1, 1000, 5000, 999_999, 1_000_000, u32::MAX - 4999, u32::MAX] {
        let lines = effective_scrollback_lines(raw);
        assert!(step_scrollback_lines(raw, -5000) <= lines);
        assert!(step_scrollback_lines(raw, 5000) >= lines);
        assert!(step_scrollback_lines(raw, 5000) <= MAX_SCROLLBACK_LINES);
    }
    assert_eq!(step_scrollback_lines(0, -5000), 0);
    assert_eq!(step_scrollback_lines(1, -5000), 0);
    assert_eq!(step_scrollback_lines(5000, 5000), 10_000);
    assert_eq!(step_scrollback_lines(u32::MAX, -5000), 995_000);
    assert_eq!(step_scrollback_lines(u32::MAX, i32::MIN), 0);
    assert_eq!(step_scrollback_lines(u32::MAX, i32::MAX), MAX_SCROLLBACK_LINES);
}

#[test]
fn numeric_policy_does_not_rewrite_raw_config_during_read_or_save() {
    let text = "[appearance]\nfont_size = 200.25\n[terminal]\nscrollback_lines = 4294967295\n";
    let mut config = Config::from_toml_str(text).unwrap();
    assert_eq!(config.appearance.effective_font_size(), FONT_SIZE_MAX);
    assert_eq!(config.terminal.effective_scrollback_lines(), MAX_SCROLLBACK_LINES);
    let warnings = config.validate();
    for path in ["appearance.font_size", "terminal.scrollback_lines"] {
        assert!(warnings.iter().any(|issue| issue.path == path && issue.message.contains("using")));
    }

    config.appearance.cursor_blink = false; // Change an unrelated setting.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::write(&path, text).unwrap();
    config.save_if_unchanged(&path, Some(text)).unwrap();
    let saved = Config::load(&path).unwrap();
    assert_eq!(saved.appearance.font_size, 200.25);
    assert_eq!(saved.terminal.scrollback_lines, u32::MAX);
}

#[test]
fn nonfinite_toml_and_large_yaml_keep_raw_values_but_use_safe_runtime_values() {
    let toml = Config::from_toml_str("[appearance]\nfont_size = nan\n").unwrap();
    assert!(toml.appearance.font_size.is_nan());
    assert_eq!(toml.appearance.effective_font_size(), DEFAULT_FONT_SIZE);

    let yaml = "terminal:\n  fontSize: 1.0e+100\n  scrollbackLines: 4294967295\n";
    let imported = import::import_tabby_yaml(yaml).unwrap().config;
    assert!(imported.appearance.font_size.is_infinite());
    assert_eq!(imported.terminal.scrollback_lines, u32::MAX);
    assert_eq!(imported.appearance.effective_font_size(), DEFAULT_FONT_SIZE);
    assert_eq!(imported.terminal.effective_scrollback_lines(), MAX_SCROLLBACK_LINES);
}

#[test]
fn indexed_route_diagnostics_match_the_typed_walk() {
    // Each case is pure configuration; no transport or cached state is used.
    let ids = ["", "same", "north", "south", "fifth", "cycle-in-id"];
    let mut rng = 0x3c16_9a9du32;
    let mut draw = |n| { rng = rng.wrapping_mul(1664525).wrapping_add(1013904223); (rng >> 12) as usize % n };
    for _ in 0..2500 {
        let mut profiles = Vec::new();
        for _ in 0..draw(19) {
            let id = ids[draw(ids.len())];
            let kind = if draw(5) == 0 {
                ProfileKind::Local(LocalOptions::default())
            } else {
                let next = draw(ids.len() + 2);
                let jump_host = if next == ids.len() + 1 { None }
                    else { Some(ids.get(next).copied().unwrap_or("missing-cycle").to_owned()) };
                ProfileKind::Ssh(SshOptions {
                    host: "offline.fixture.invalid".into(),
                    user: "fixture".into(),
                    jump_host,
                    ..SshOptions::default()
                })
            };
            profiles.push(Profile::new(id, "fixture", kind));
        }
        let choice = draw(ids.len() + 2);
        let config = Config {
            default_profile: if choice == ids.len() + 1 { None }
                else { Some(ids.get(choice).copied().unwrap_or("missing-default").to_owned()) },
            profiles,
            ..Config::default()
        };
        let mut expected = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (i, p) in config.profiles.iter().enumerate() {
            let path = |name| format!("profiles[{i}].{name}");
            if p.id.is_empty() {
                expected.push((Severity::Error, path("id"), "empty id".to_owned()));
            } else if !seen.insert(&p.id) {
                expected.push((Severity::Error, path("id"), format!("duplicate profile id {:?}", p.id)));
            }
            let ProfileKind::Ssh(o) = &p.kind else { continue };
            let Some(id) = &o.jump_host else { continue };
            let message = match config.resolve_profile(id) {
                Err(e) => Some(e.to_string()),
                Ok(None) => Some(format!("unknown profile {id:?}")),
                Ok(Some(_)) if id == &p.id => Some("profile jumps through itself".to_owned()),
                Ok(Some(_)) => match config.jump_chain_typed(&p.id) {
                    Err(JumpChainError::Cycle(_)) => Some("jump host chain forms a cycle".to_owned()),
                    _ => None,
                },
            };
            if let Some(message) = message {
                expected.push((Severity::Error, path("options.jump_host"), message));
            }
        }
        if let Some(id) = &config.default_profile {
            let def = |severity, message| (severity, "default_profile".to_owned(), message);
            match config.resolve_profile(id) {
                Err(e) => expected.push(def(Severity::Error, e.to_string())),
                Ok(None) => expected.push(def(Severity::Warning, format!("unknown profile {id:?}"))),
                Ok(Some(_)) => {}
            }
        }
        assert_eq!(config.validate().into_iter().map(|i| (i.severity, i.path, i.message)).collect::<Vec<_>>(), expected);
    }
}

#[test]
fn interface_language_is_optional_and_preserves_future_tags() {
    let base = Config::from_toml_str("version = 1").unwrap();
    assert_eq!(base.appearance.language, None);
    assert!(!base.to_toml_string().unwrap().contains("language"));
    for tag in ["en", "zh-CN", "fr-CA", "zh-TW"] {
        let raw = format!("version = 1\n[appearance]\nlanguage = {tag:?}\n");
        let config = Config::from_toml_str(&raw).unwrap();
        let decoded = Config::from_toml_str(&config.to_toml_string().unwrap()).unwrap();
        assert_eq!(decoded.appearance.language.as_deref(), Some(tag));
    }
}

#[test]
fn guarded_save_preserves_same_version_opaque_root_and_settings_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let text = r#"
version = 1
opaque_switch = false
[future_root]
marker = "root"
settings = [{ retry = 3, since = 2026-12-05T23:00:00Z }]
[appearance]
font_size = 17.5
language = "zh-CN"
fallback_font = "Synthetic Fallback"
"future.dotted" = ["keep", "literal-key"]
[appearance.future_appearance]
marker = "appearance"
[terminal]
future_terminal = { values = [3, 1] }
[ssh]
future_global = ["keep"]
"#;
    std::fs::write(&path, text).unwrap();
    let (mut config, snapshot) = Config::load_with_snapshot(&path).unwrap();
    config.appearance.font_size += 1.0;
    config.appearance.language = None;
    config.appearance.fallback_font = None;
    let first = config.save_if_unchanged(&path, snapshot.as_deref()).unwrap();
    assert_eq!(first, std::fs::read_to_string(&path).unwrap());

    let source: toml::Table = text.parse().unwrap();
    let check = |saved: &str, font_size: f32| {
        let mut actual: toml::Table = saved.parse().unwrap();
        for key in ["opaque_switch", "future_root"] {
            assert_eq!(actual.remove(key).as_ref(), source.get(key), "{key}");
        }
        let appearance = actual.get_mut("appearance").unwrap().as_table_mut().unwrap();
        for key in ["future.dotted", "future_appearance"] {
            assert_eq!(appearance.remove(key).as_ref(), source["appearance"].get(key), "{key}");
        }
        assert!(!appearance.contains_key("language"));
        assert!(!appearance.contains_key("fallback_font"));
        for (section, key) in [("terminal", "future_terminal"), ("ssh", "future_global")] {
            let table = actual.get_mut(section).unwrap().as_table_mut().unwrap();
            assert_eq!(table.remove(key).as_ref(), source[section].get(key), "{section}.{key}");
        }
        let mut expected: Config = Config::from_toml_str(text).unwrap();
        expected.appearance.font_size = font_size;
        expected.appearance.language = None;
        expected.appearance.fallback_font = None;
        assert_eq!(actual, expected.to_toml_string().unwrap().parse::<toml::Table>().unwrap());
    };
    check(&first, 18.5);

    config.appearance.font_size += 1.0;
    let second = config.save_if_unchanged(&path, Some(&first)).unwrap();
    check(&second, 19.5);
    assert!(matches!(config.save_if_unchanged(&path, Some(&first)), Err(ConfigError::Changed)));
    let external = format!("{second}\n# newer external edit\n");
    std::fs::write(&path, &external).unwrap();
    assert!(matches!(config.save_if_unchanged(&path, Some(&second)), Err(ConfigError::Changed)));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), external);
}

#[test]
fn guarded_save_keeps_terminal_and_ssh_edits_authoritative() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let text = r#"
version = 1
[terminal]
pane_resize_step = 2.0
"future.dotted" = false
[ssh]
known_hosts_file = "old-hosts"
agent_socket = "old-socket"
[ssh.future]
mode = "test"
"#;
    std::fs::write(&path, text).unwrap();
    let (mut config, snapshot) = Config::load_with_snapshot(&path).unwrap();
    config.terminal.pane_resize_step = config.terminal.effective_pane_resize_step();
    config.ssh.known_hosts_file = None;
    config.ssh.agent_socket = None;
    config.ssh.warn_on_close = true;
    let saved = config.save_if_unchanged(&path, snapshot.as_deref()).unwrap();
    assert_eq!(Config::load(&path).unwrap(), config);
    let table: toml::Table = saved.parse().unwrap();
    assert_eq!(table["terminal"]["future.dotted"].as_bool(), Some(false));
    assert_eq!(table["ssh"]["future"]["mode"].as_str(), Some("test"));
}

#[test]
fn opaque_preservation_does_not_graft_fields_into_migrations_or_unguarded_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let legacy = "version = 0\nopaque_switch = true\n[appearance]\ntheme = 'Dracula'\nfuture_appearance = true\n";
    std::fs::write(&path, legacy).unwrap();
    let (config, snapshot) = Config::load_with_snapshot(&path).unwrap();
    assert_eq!(config.appearance.color_scheme, "Dracula");
    let written = config.save_if_unchanged(&path, snapshot.as_deref()).unwrap();
    assert_eq!(written, config.to_toml_string().unwrap());

    let current = "version = 1\nopaque_switch = true\n[appearance]\nfuture_appearance = true\n";
    std::fs::write(&path, current).unwrap();
    config.save(&path).unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), config.to_toml_string().unwrap());
}

#[test]
fn tags_and_favorite_roundtrip_and_stay_optional() {
    let mut c = Config::default();
    let mut p = Profile::new("ssh:x", "X", ProfileKind::Ssh(SshOptions { host: "x".into(), ..Default::default() }));
    p.tags = vec!["prod".into(), "db".into()];
    p.favorite = true;
    c.profiles.push(p);
    let text = c.to_toml_string().unwrap();
    assert!(text.contains("favorite = true"), "{text}");
    let back = Config::from_toml_str(&text).unwrap();
    assert_eq!(back, c);
    // Profiles without the keys keep serializing without them.
    let plain = Config::default().to_toml_string().unwrap();
    assert!(!plain.contains("tags") && !plain.contains("favorite"));
}

#[test]
fn telnet_receive_display_inherits_masks_and_round_trips_without_changing_input() {
    use TelnetOutputMode::{Hex, Normal};
    let report = import::import_tabby_yaml(r#"
version: 8
profileDefaults:
  telnet:
    options: {outputMode: hex}
groups:
  - {id: rig, name: Lab, defaults: {telnet: {options: {outputMode: null}}}}
profiles:
  - {type: telnet, id: global}
  - {type: telnet, id: masked, group: rig}
  - {type: telnet, id: own, group: rig, options: {outputMode: hex, inputMode: readline-hex}}
  - {type: telnet, id: override, options: {outputMode: null, inputMode: readline-hex}}
"#).unwrap();
    assert!(report.warnings.is_empty());
    let saved = report.config.to_toml_string().unwrap();
    let loaded = Config::from_toml_str(&saved).unwrap();
    assert_eq!(loaded, report.config);
    for (id, input, output) in [
        ("global", TelnetInputMode::LocalEcho, Hex),
        ("masked", TelnetInputMode::LocalEcho, Normal),
        ("own", TelnetInputMode::ReadlineHex, Hex),
        ("override", TelnetInputMode::ReadlineHex, Normal),
    ] {
        let ProfileKind::Telnet(o) = &loaded.profile(id).unwrap().kind else { panic!() };
        assert_eq!((o.input_mode, o.output_mode), (input, output));
    }
    let legacy: TelnetOptions = toml::from_str("host = 'fixture.invalid'").unwrap();
    assert_eq!(legacy.output_mode, Normal);
}

#[test]
fn guarded_save_keeps_legacy_word_separator_inert_without_reviving_cleared_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    for legacy in [DEFAULT_WORD_SEPARATOR, "", "false", " /"] {
        let text = format!("version = 1\n[terminal]\nword_separator = {legacy:?}\nfuture_flag = 42\n");
        std::fs::write(&path, &text).unwrap();
        let (mut config, mut snapshot) = Config::load_with_snapshot(&path).unwrap();
        assert_eq!(config.terminal.use_word_separator, None);
        for flag in [None, Some(true), Some(false), Some(true), None] {
            config.terminal.use_word_separator = flag;
            config.appearance.font_size += 1.0;
            let saved = config.save_if_unchanged(&path, snapshot.as_deref()).unwrap();
            assert_eq!(saved.contains("use_word_separator"), flag.is_some());
            assert_eq!(saved.parse::<toml::Table>().unwrap()["terminal"]["future_flag"].as_integer(), Some(42));
            (config, snapshot) = Config::load_with_snapshot(&path).unwrap();
            assert_eq!(config.terminal.word_separator, legacy);
            assert_eq!(config.terminal.use_word_separator, flag);
            assert_eq!(config.terminal.configured_word_separator(), (flag == Some(true)).then_some(legacy));
        }
    }
}

#[test]
fn native_oversize_word_separator_is_preserved_but_inactive() {
    let value = "私".repeat(MAX_WORD_SEPARATOR_BYTES / 3 + 1);
    let text = format!("version = 1\n[terminal]\nuse_word_separator = true\nword_separator = '{value}'");
    let config = Config::from_toml_str(&text).unwrap();
    assert_eq!(config.terminal.word_separator, value);
    assert_eq!(config.terminal.configured_word_separator(), None);
    let issues = config.validate();
    let warning = issues.iter().find(|i| i.path == "terminal.word_separator").unwrap();
    assert_eq!(warning.severity, Severity::Warning);
    assert!(!warning.message.contains('私'));
}
