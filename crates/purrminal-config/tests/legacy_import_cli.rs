use purrminal_config::{import::import_tabby_yaml, Config, LocalOptions, ProfileKind};
use std::{fs, path::Path, process::{Command, Output}};

fn invoke(dir: &Path, dest: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(dir)
        .args(["--force", "old.yaml", dest])
        .output()
        .unwrap()
}

#[test]
fn imports_pre_v2_shells_and_preferences_without_claiming_old_or_referenced_ids() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("old.yaml");
    for header in ["", "version: 0\n", "version: 1\n", "version: '1'\n"] {
        let input = format!(r#"{header}recoverTabs: true
terminal:
  profile: default
  recoverTabs: false
  environment: {{ OLD_GLOBAL: PRIVATE_DROPPED_VALUE }}
  profiles:
    - id: 'local:default'
      name: Twin
      group: My Tools
      options: {{ command: PRIVATE_SHADOWED_COMMAND }}
      sessionOptions:
        command: 'fixture program'
        args: ['one argument', '', '--']
        cwd: 'a directory'
        env: {{ FIRST: 'two words', EMPTY: '' }}
        pauseAfterExit: true
    - id: 'local:default'
      name: Twin
      group: My Tools
      options: {{ command: 'second fixture', args: ['--literal'] }}
hotkeys: {{ profile: {{ 'local:imported:0': [Ctrl-Alt-F10] }} }}
"#);
        fs::write(&src, &input).unwrap();
        let out = invoke(tmp.path(), "-");
        assert!(out.status.success(), "{:?}", out.stderr);
        let stderr = std::str::from_utf8(&out.stderr).unwrap();
        assert!(stderr.contains("terminal.environment"), "{stderr}");
        assert!(!stderr.contains("PRIVATE"));
        let toml = std::str::from_utf8(&out.stdout).unwrap();
        assert!(!toml.contains("PRIVATE"));
        let cfg = Config::from_toml_str(toml).unwrap();
        assert_eq!(cfg.profiles.len(), 3);
        assert!(!cfg.terminal.recover_tabs);
        assert_eq!(cfg.default_profile.as_deref(), Some("local:default"));
        assert_eq!(cfg.default_profile().kind, ProfileKind::Local(LocalOptions::default()));
        assert!(cfg.profile("local:imported:0").is_none());
        let first = cfg.profile("local:imported:0-2").unwrap();
        let second = cfg.profile("local:imported:1").unwrap();
        assert_eq!((&first.name, &first.group), (&second.name, &second.group));
        assert_eq!(first.name, "Twin");
        assert_eq!(cfg.groups.iter().find(|g| Some(&g.id) == first.group.as_ref()).unwrap().name, "My Tools");
        let ProfileKind::Local(o) = &first.kind else { panic!() };
        assert_eq!(o.command, "fixture program");
        assert_eq!(o.args, ["one argument", "", "--"]);
        assert_eq!(o.cwd.as_deref(), Some("a directory"));
        assert_eq!(o.env["EMPTY"], "");
        assert_eq!(o.env["FIRST"], "two words");
        assert!(o.pause_after_exit);
        let ProfileKind::Local(o) = &second.kind else { panic!() };
        assert_eq!(o.command, "second fixture");
        assert_eq!(o.args, ["--literal"]);
        assert_eq!(fs::read_to_string(&src).unwrap(), input);
    }
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
}

#[test]
fn legacy_default_is_a_builtin_reference_not_a_match_by_row_name_or_generated_id() {
    for suffix in ["a shell", "imported:0"] {
        let yaml = format!(
            "version: 1\nterminal:\n  profile: '{suffix}'\n  profiles:\n    - name: '{suffix}'\n      sessionOptions: {{ command: 'not a default' }}\n"
        );
        let r = import_tabby_yaml(&yaml).unwrap();
        assert_eq!(r.config.profiles.len(), 2);
        assert_eq!(r.config.default_profile().id, "local:default");
        assert_eq!(r.config.default_profile().kind, ProfileKind::Local(LocalOptions::default()));
        assert!(r.warnings.iter().any(|s| s.contains("default profile")));
        assert!(r.config.profile(&format!("local:{suffix}")).is_none());
    }
}

#[test]
fn scoping_respects_recovery_only_old_files_and_modern_profile_tables() {
    for version in [0, 1, 2, 8] {
        let yaml = format!("version: {version}\nrecoverTabs: true\nterminal: {{recoverTabs: false}}\n");
        let cfg = import_tabby_yaml(&yaml).unwrap().config;
        assert_eq!(cfg.terminal.recover_tabs, version >= 2);
    }
    assert!(!import_tabby_yaml("version: 1\nrecoverTabs: true\nterminal: {recoverTabs: null}\n").unwrap().config.terminal.recover_tabs);
    let yaml = "version: 8\nterminal: {recoverTabs: false, profiles: [{name: STALE}]}\nprofiles: [{type: local, id: current, name: Current}]\n";
    let cfg = import_tabby_yaml(yaml).unwrap().config;
    assert!(cfg.terminal.recover_tabs);
    assert!(cfg.profile("current").is_some());
    assert!(!cfg.to_toml_string().unwrap().contains("STALE"));
    let yaml = "version: 1\nterminal: {profiles: [], profile: current}\nprofiles: [{type: local, id: current, name: Current}]\n";
    assert_eq!(import_tabby_yaml(yaml).unwrap().config.default_profile().id, "current");
}

#[test]
fn ambiguous_or_malformed_legacy_sources_do_not_write_partial_output() {
    let tmp = tempfile::tempdir().unwrap();
    let native = b"# preserve existing output";
    fs::write(tmp.path().join("native.toml"), native).unwrap();
    for (yaml, clue) in [
        ("terminal: {profiles: [{name: PRIVATE}]}\nprofiles: [{id: other, type: local}]\n", "both"),
        ("terminal: {profiles: PRIVATE}\n", "terminal.profiles"),
        ("terminal: {profiles: [{name: good}, PRIVATE]}\n", "row 2"),
        ("terminal: {profiles: [{name: old, sessionOptions: PRIVATE}]}\n", "row 1"),
        ("terminal: {profiles: [{name: old, sessionOptions: {args: [PRIVATE, 7]}}]}\n", "options.args"),
        ("version: 1\nterminal: {profiles: [{name: a}]}\nssh: {connections: [{name: PRIVATE}]}\n", "ssh.connections"),
        ("version: 2\nserial: {connections: [{name: PRIVATE}]}\n", "serial.connections"),
        ("version: 2\nserial: {connections: [{port: fixture}, PRIVATE]}\n", "serial.connections"),
        ("version: 2\nprofiles: PRIVATE\nserial: {connections: [{port: fixture}]}\n", "profiles"),
        ("version: 2\nserial: {connections: [{port: fixture, <<: {baudrate: PRIVATE}}]}\n", "serial.connections"),
    ] {
        fs::write(tmp.path().join("old.yaml"), yaml).unwrap();
        for dest in ["native.toml", "absent.toml", "-"] {
            let out = invoke(tmp.path(), dest);
            assert!(!out.status.success(), "{clue}");
            assert!(out.stdout.is_empty());
            let stderr = std::str::from_utf8(&out.stderr).unwrap();
            assert!(stderr.contains(clue), "{stderr}");
            assert!(!stderr.contains("PRIVATE"), "{stderr}");
        }
        assert_eq!(fs::read(tmp.path().join("native.toml")).unwrap(), native);
        assert_eq!(fs::read_to_string(tmp.path().join("old.yaml")).unwrap(), yaml);
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
    }
}

#[test]
fn legacy_serial_connections_append_literal_options_after_local_or_modern_rows() {
    use purrminal_config::{Newlines, Parity};
    let tmp = tempfile::tempdir().unwrap();
    for (header, existing) in [
        ("", "terminal: {profiles: [{name: Shell, sessionOptions: {command: 'fixture command'}}]}"),
        ("version: 1\n", "terminal: {profiles: [{name: Shell, sessionOptions: {command: 'fixture command'}}]}"),
        ("version: 2\n", "profiles: [{type: local, name: Shell, id: 'local:fixture', options: {command: 'fixture command'}}]"),
    ] {
        let yaml = format!(r#"{header}{existing}
hotkeys: {{profile: {{'serial:imported:1': [Ctrl-F9]}}}}
serial:
  recentConnections: [{{name: PRIVATE_IGNORED, port: PRIVATE_RECENT_PORT}}]
  connections:
    - {{name: One, id: 'local:default', color: '#aabbcc', group: Desk, port: 'fixture literal port', baudrate: 57600, parity: odd, rtscts: true, inputNewlines: implicit_cr, outputNewlines: strip}}
    - {{name: Two, group: Desk, port: 'COM test', baudrate: 9600}}
"#);
        fs::write(tmp.path().join("old.yaml"), &yaml).unwrap();
        let out = invoke(tmp.path(), "-");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
        let text = std::str::from_utf8(&out.stdout).unwrap();
        assert!(!text.contains("PRIVATE"));
        let cfg = Config::from_toml_str(text).unwrap();
        assert_eq!(cfg.profiles[0].id, "local:default");
        assert_eq!(cfg.profiles[1..].iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Shell", "One", "Two"]);
        assert!(matches!(cfg.default_profile().kind, ProfileKind::Local(_)));
        assert!(cfg.profile("serial:imported:1").is_none());
        let first = cfg.profile("serial:imported:1-2").unwrap();
        let second = cfg.profile("serial:imported:2").unwrap();
        assert_eq!(first.icon.as_deref(), Some("fas fa-microchip"));
        assert_eq!(first.color.as_deref(), Some("#aabbcc"));
        assert_eq!(first.group, second.group);
        assert_eq!(cfg.groups[0].name, "Desk");
        let ProfileKind::Serial(o) = &first.kind else { panic!() };
        assert_eq!(o.port, "fixture literal port");
        assert_eq!(o.baudrate, 57600);
        assert_eq!(o.parity, Parity::Odd);
        assert!(o.rtscts);
        assert_eq!(o.output_newlines, Newlines::ImplicitCr);
        assert_eq!(o.input_newlines, Newlines::Strip);
        assert_eq!(fs::read_to_string(tmp.path().join("old.yaml")).unwrap(), yaml);
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    }
    // v3 and newer already migrated these tables; stale history must not become profiles.
    let src = "version: 3\nprofiles: [{type: local, id: current}]\nserial: {connections: [{port: PRIVATE_STALE}]}";
    assert!(!import_tabby_yaml(src).unwrap().config.to_toml_string().unwrap().contains("PRIVATE_STALE"));
}

#[test]
fn pre_v5_serial_options_ignore_discarded_group_defaults() {
    use purrminal_config::{Parity, SerialOptions};
    let tmp = tempfile::tempdir().unwrap();
    let body = r#"profileDefaults:
  serial: {options: {port: global-device, baudrate: 9600, parity: odd}}
groups:
  - id: Desk
    name: Elsewhere
    defaults:
      serial: {options: {port: group-device, baudrate: 57600, parity: even}}
profiles:
  - {id: inherited, type: serial, group: Desk}
  - {id: other, type: telnet, group: desk, options: {host: fixture.invalid}}
"#;
    let flat = "serial: {connections: [{name: Cable, group: Desk, port: fixed-device}]}";
    for (header, extra, modern) in [
        ("version: 4\n", "", false),
        ("version: 2\n", flat, false),
        ("", flat, false),
        ("version: 5\n", "", true),
        ("", "", true),
    ] {
        let yaml = format!("{header}{body}{extra}");
        fs::write(tmp.path().join("old.yaml"), &yaml).unwrap();
        let out = invoke(tmp.path(), "-");
        assert!(out.status.success() && out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
        let cfg = Config::from_toml_str(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
        let (port, baudrate, parity) = if modern {
            ("group-device", 57600, Parity::Even)
        } else {
            ("global-device", 9600, Parity::Odd)
        };
        let device = |port: &str| ProfileKind::Serial(SerialOptions {
            port: port.into(), baudrate, parity, ..Default::default()
        });
        assert_eq!(cfg.profile("inherited").unwrap().kind, device(port), "{yaml}");
        assert_eq!(cfg.profile("other").unwrap().group.as_deref(), Some("imported:desk"));
        if !extra.is_empty() {
            let cable = cfg.profiles.iter().find(|p| p.name == "Cable").unwrap();
            assert_eq!(cable.kind, device("fixed-device"));
        }
    }
}

#[test]
fn pre_v5_telnet_options_ignore_discarded_group_defaults() {
    use purrminal_config::{Newlines, TelnetInputMode, TelnetOutputMode};

    let tmp = tempfile::tempdir().unwrap();
    let body = r#"profileDefaults:
  telnet: {options: {host: global.invalid, port: 2323, inputMode: normal}}
groups:
  - id: Desk
    name: Elsewhere
    defaults:
      telnet: {options: {host: group.invalid, port: 2424, inputMode: readline, outputMode: hex, inputNewlines: strip}}
profiles:
  - {id: inherited, type: telnet, group: Desk}
  - {id: explicit, type: telnet, group: Desk, options: {host: fixed.invalid, port: null}}
"#;
    let legacy = "ssh: {connections: [{name: Old, host: old.invalid}]}";
    for (header, extra, modern) in [
        ("version: 4\n", "", false),
        ("version: 2\n", legacy, false),
        ("", legacy, false),
        ("version: 5\n", "", true),
        ("", "", true),
    ] {
        let yaml = format!("{header}{body}{extra}");
        fs::write(tmp.path().join("old.yaml"), &yaml).unwrap();
        let out = invoke(tmp.path(), "-");
        assert!(out.status.success() && out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
        let cfg = Config::from_toml_str(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
        let ProfileKind::Telnet(t) = &cfg.profile("inherited").unwrap().kind else { panic!() };
        let expected = if modern {
            ("group.invalid", 2424, TelnetInputMode::Readline, TelnetOutputMode::Hex, Newlines::Strip)
        } else {
            ("global.invalid", 2323, TelnetInputMode::Normal, TelnetOutputMode::Normal, Newlines::Keep)
        };
        assert_eq!((t.host.as_str(), t.port, t.input_mode, t.output_mode, t.output_newlines), expected, "{yaml}");
        let ProfileKind::Telnet(t) = &cfg.profile("explicit").unwrap().kind else { panic!() };
        assert_eq!((t.host.as_str(), t.port), ("fixed.invalid", 23));
    }
}
