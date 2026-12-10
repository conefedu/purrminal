use purrminal_config::{Config, SessionEndBehavior};
use std::{fs, process::Command};

// Exercise the shipped importer against synthetic input. This parses settings;
// neither the device nor the reserved example hostname is opened.
fn import(yaml: &str) -> (Config, String) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("titles.yaml");
    fs::write(&source, yaml).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(dir.path())
        .args(["titles.yaml", "-"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}", out.stderr);
    let stderr = String::from_utf8(out.stderr).unwrap();
    let toml = String::from_utf8(out.stdout).unwrap();
    assert!(!toml.contains("UNREADABLE_FIXTURE") && !stderr.contains("UNREADABLE_FIXTURE"));
    assert_eq!(fs::read_to_string(source).unwrap(), yaml);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    (Config::from_toml_str(&toml).unwrap(), stderr)
}

#[test]
fn serial_and_telnet_resolve_title_flags_by_direct_id_and_provider() {
    let (cfg, stderr) = import(r#"version: 8
profileDefaults:
  serial: {disableDynamicTitle: true, options: {port: fixture-device, baudrate: 9600}}
  telnet: {disableDynamicTitle: false, options: {host: terminal.example.invalid}}
groups:
  - {id: parent, name: Exhibit, defaults: {serial: {disableDynamicTitle: false}, telnet: {disableDynamicTitle: true}}}
  - {id: child, name: Child, parentGroupId: parent}
  - {id: null-group, defaults: {serial: {disableDynamicTitle: null}}}
profiles:
  - {type: serial, id: serial:global}
  - {type: serial, id: serial:direct, group: parent}
  - {type: telnet, id: telnet:global}
  - {type: telnet, id: telnet:direct, group: parent}
  - {type: serial, id: serial:explicit, group: parent, disableDynamicTitle: true}
  - {type: telnet, id: telnet:explicit, group: parent, disableDynamicTitle: false, behaviorOnSessionEnd: reconnect}
  - {type: serial, id: serial:group-null, group: null-group}
  - {type: telnet, id: telnet:profile-null, group: parent, disableDynamicTitle: null}
  - {type: serial, id: serial:child, group: child}
  - {type: telnet, id: telnet:display-name, group: Exhibit}
  - {type: serial, id: serial:wrong-field, options: {disableDynamicTitle: false}}
"#);
    assert!(stderr.is_empty(), "{stderr}");
    for (id, fixed) in [
        ("serial:global", true), ("serial:direct", false),
        ("telnet:global", false), ("telnet:direct", true),
        ("serial:explicit", true), ("telnet:explicit", false),
        ("serial:group-null", false), ("telnet:profile-null", false),
        ("serial:child", true), ("telnet:display-name", false),
        ("serial:wrong-field", true), ("local:default", false),
    ] {
        assert_eq!(cfg.profile(id).unwrap().disable_dynamic_title, fixed, "{id}");
    }
    assert_eq!(cfg.profile("telnet:explicit").unwrap().behavior_on_session_end, SessionEndBehavior::Reconnect);
}

#[test]
fn only_unreadable_effective_title_settings_warn() {
    let (cfg, stderr) = import(r#"version: 8
profileDefaults:
  serial: {disableDynamicTitle: UNREADABLE_FIXTURE, options: {port: fixture-device, baudrate: 9600}}
  telnet: {options: {host: terminal.example.invalid}}
groups:
  - {id: exact, defaults: {serial: {disableDynamicTitle: false}}}
  - {id: merged, defaults: {telnet: {<<: {disableDynamicTitle: false}}}}
profiles:
  - {type: serial, id: bad}
  - {type: serial, id: masked-by-group, group: exact}
  - {type: telnet, id: unresolved, group: merged}
  - {type: telnet, id: masked-by-profile, group: merged, disableDynamicTitle: null}
  - {type: telnet, id: dynamic-by-default}
"#);
    for (id, fixed) in [
        ("bad", true), ("masked-by-group", false),
        ("unresolved", true), ("masked-by-profile", false),
        ("dynamic-by-default", false), ("local:default", false),
    ] {
        assert_eq!(cfg.profile(id).unwrap().disable_dynamic_title, fixed, "{id}");
    }
    assert_eq!(stderr.lines().count(), 2, "{stderr}");
    for expected in ["serial profile at source row 1: disableDynamicTitle", "telnet profile at source row 3: disableDynamicTitle"] {
        assert!(stderr.contains(expected), "{stderr}");
    }
}

#[test]
fn a_later_unreadable_group_id_cannot_shadow_an_earlier_exact_match() {
    let (cfg, stderr) = import(r#"version: 8
profileDefaults:
  serial: {disableDynamicTitle: true, options: {port: fixture-device, baudrate: 9600}}
  telnet: {disableDynamicTitle: false, options: {host: terminal.example.invalid}}
groups:
  - {id: exact, defaults: {serial: {disableDynamicTitle: false}, telnet: {disableDynamicTitle: false}}}
  - {id: no-title}
  - {<<: {id: unrelated}, name: Unrelated}
profiles:
  - {type: serial, id: serial:direct, group: exact}
  - {type: telnet, id: telnet:direct, group: exact}
  - {type: serial, id: serial:global, group: no-title}
  - {type: telnet, id: telnet:global, group: no-title}
"#);
    for (id, fixed) in [
        ("serial:direct", false), ("telnet:direct", false),
        ("serial:global", true), ("telnet:global", false),
    ] {
        assert_eq!(cfg.profile(id).unwrap().disable_dynamic_title, fixed, "{id}");
    }
    // The skipped group is still reported, but none of these title flags are unreadable.
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(stderr.contains(r#"group "Unrelated" has no id; skipped"#), "{stderr}");
}

#[test]
fn an_earlier_unreadable_group_id_matters_only_if_the_flag_depends_on_it() {
    let (cfg, stderr) = import(r#"version: 8
profileDefaults:
  serial: {disableDynamicTitle: false, options: {port: fixture-device, baudrate: 9600}}
  telnet: {disableDynamicTitle: false, options: {host: terminal.example.invalid}}
groups:
  - {<<: {id: late}, name: Unknown}
  - {id: late, defaults: {serial: {disableDynamicTitle: false}, telnet: {disableDynamicTitle: false}}}
profiles:
  - {type: telnet, id: possible-shadow, group: late}
  - {type: serial, id: no-plain-match, group: missing}
  - {type: telnet, id: overridden, group: late, disableDynamicTitle: null}
  - {type: serial, id: ungrouped}
"#);
    for (id, fixed) in [
        ("possible-shadow", true), ("no-plain-match", true),
        ("overridden", false), ("ungrouped", false),
    ] {
        assert_eq!(cfg.profile(id).unwrap().disable_dynamic_title, fixed, "{id}");
    }
    assert_eq!(stderr.lines().count(), 3, "{stderr}");
    for expected in [
        r#"group "Unknown" has no id; skipped"#,
        "telnet profile at source row 1: disableDynamicTitle",
        "serial profile at source row 2: disableDynamicTitle",
    ] {
        assert!(stderr.contains(expected), "{stderr}");
    }
}

#[test]
fn remote_titles_use_group_defaults_only_from_the_tabby_v5_schema_onwards() {
    let body = r#"profileDefaults:
  serial: {disableDynamicTitle: false, options: {port: fixture-device, baudrate: 9600}}
  telnet: {disableDynamicTitle: true, options: {host: terminal.example.invalid}}
groups:
  - {id: lab, name: Other, defaults: {serial: {disableDynamicTitle: true}, telnet: {disableDynamicTitle: false}}}
profiles:
  - {id: serial:row, type: serial, group: lab}
  - {id: telnet:row, type: telnet, group: lab}
  - {id: telnet:override, type: telnet, group: lab, disableDynamicTitle: null}
  - {id: serial:override, type: serial, group: lab, disableDynamicTitle: true}
"#;
    for (version, modern_groups) in [
        ("version: 2\n", false), ("version: 4\n", false), ("version: 5\n", true),
        ("version: 8\n", true), ("", true),
    ] {
        let (cfg, stderr) = import(&format!("{version}{body}"));
        assert!(stderr.is_empty(), "{version}: {stderr}");
        for (id, fixed) in [
            ("serial:row", modern_groups), ("telnet:row", !modern_groups),
            ("telnet:override", false), ("serial:override", true),
        ] {
            assert_eq!(cfg.profile(id).unwrap().disable_dynamic_title, fixed, "{version} {id}");
        }
    }
}

#[test]
fn normalized_legacy_connections_do_not_revive_discarded_group_title_flags() {
    let body = r#"profileDefaults:
  serial: {disableDynamicTitle: false}
  telnet: {disableDynamicTitle: true}
groups: [{id: lab, name: Other, defaults: {serial: {disableDynamicTitle: true}, telnet: {disableDynamicTitle: UNREADABLE_FIXTURE}}}]
profiles: [{id: telnet:row, type: telnet, group: lab, options: {host: terminal.example.invalid}}]
serial: {connections: [{name: Legacy serial, group: lab, port: fixture-device, baudrate: 9600}]}
"#;
    for version in ["version: 2\n", ""] {
        let (cfg, stderr) = import(&format!("{version}{body}"));
        assert!(stderr.is_empty(), "{version}: {stderr}");
        let serial = cfg.profiles.iter().find(|p| p.name == "Legacy serial").unwrap();
        assert!(!serial.disable_dynamic_title, "{version}");
        assert!(cfg.profile("telnet:row").unwrap().disable_dynamic_title, "{version}");
    }
}

#[test]
fn remote_title_resolution_must_not_change_ambiguous_local_exit_behavior() {
    let (cfg, stderr) = import(r#"version: 8
groups: [{id: k}, {<<: {id: unrelated}, name: Another}]
profileDefaults: {local: {disableDynamicTitle: false, behaviorOnSessionEnd: auto}}
profiles:
  - {type: local, id: local:test, group: k}
  - {type: local, id: local:override, group: k, disableDynamicTitle: false, behaviorOnSessionEnd: close}
"#);
    let original_policy = cfg.profile("local:test").unwrap();
    assert!(original_policy.disable_dynamic_title);
    assert_eq!(original_policy.behavior_on_session_end, SessionEndBehavior::Keep);
    let explicit = cfg.profile("local:override").unwrap();
    assert!(!explicit.disable_dynamic_title);
    assert_eq!(explicit.behavior_on_session_end, SessionEndBehavior::Close);
    assert_eq!(stderr.lines().count(), 3, "{stderr}");
    for expected in [
        r#"group "Another" has no id; skipped"#,
        "local profile at source row 1: disableDynamicTitle",
        "local profile at source row 1: behaviorOnSessionEnd",
    ] {
        assert!(stderr.contains(expected), "{stderr}");
    }
}
