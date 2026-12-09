//! Offline fixtures: all names and paths are synthetic. Importing must not
//! contact SSH, ask an agent, or open a referenced key (they do not exist).
use purrminal_config::{Config, ProfileKind, SshAuth, SshOptions};
use std::{fs, path::Path, process::{Command, Output}};

fn run(root: &Path, destination: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(root)
        .env("PRIVATE_VALUE_IMPORT_USER", "PRIVATE_VALUE_RESOLVED")
        .args(["--force", "source.yaml", destination]).output().unwrap()
}

fn import(yaml: &str) -> (Config, String) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("source.yaml"), yaml).unwrap();
    let out = run(dir.path(), "-");
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{err}");
    let toml = String::from_utf8(out.stdout).unwrap();
    assert!(!toml.contains("PRIVATE_VALUE") && !err.contains("PRIVATE_VALUE"));
    (Config::from_toml_str(&toml).unwrap(), err)
}

fn ssh<'a>(cfg: &'a Config, id: &str) -> &'a SshOptions {
    match &cfg.profile(id).unwrap().kind { ProfileKind::Ssh(o) => o, _ => panic!("not SSH") }
}

#[test]
fn ssh_auth_modes_and_key_arrays_use_effective_options_without_touching_key_files() {
    let (cfg, warnings) = import(r#"version: 8
profileDefaults: {ssh: {options: {host: fixture.invalid, auth: publicKey, privateKeys: ['file:///virtual/key A', '/virtual/key B'], password: PRIVATE_VALUE}}}
groups:
  - {id: parent, defaults: {ssh: {options: {auth: agent, privateKeys: []}}}}
  - {id: child, name: Child, parentGroupId: parent, defaults: {ssh: {options: {privateKeys: ['/virtual/child 2', '/virtual/child 1']}}}}
  - {id: ask, defaults: {ssh: {options: {auth: keyboardInteractive, privateKeys: []}}}}
profiles:
  - {type: ssh, id: global}
  - {type: ssh, id: group, group: child}
  - {type: ssh, id: unlinked, group: Child}
  - {type: ssh, id: selection, group: child, options: {privateKeys: ['file://C:\virtual\key #2', '/virtual/百分比%20']}}
  - {type: ssh, id: auto, group: parent, options: {auth: null}}
  - {type: ssh, id: explicit, group: child, options: {auth: password, privateKeys: []}}
  - {type: ssh, id: interactive, group: ask}
  - {type: ssh, id: agent, group: parent}
"#);
    let global = ssh(&cfg, "global");
    assert_eq!(global.auth, Some(SshAuth::PublicKey));
    assert_eq!(global.private_keys, ["/virtual/key A", "/virtual/key B"]);
    assert_eq!(ssh(&cfg, "unlinked"), global); // group ID, not display name or parent
    let group = ssh(&cfg, "group");
    assert_eq!(group.auth, Some(SshAuth::PublicKey));
    assert_eq!(group.private_keys, ["/virtual/child 2", "/virtual/child 1"]);
    let selection = ssh(&cfg, "selection");
    assert_eq!(selection.auth, Some(SshAuth::PublicKey));
    assert_eq!(selection.private_keys, [r"C:\virtual\key #2", "/virtual/百分比%20"]);
    for (id, mode) in [
        ("auto", None), ("explicit", Some(SshAuth::Password)),
        ("interactive", Some(SshAuth::KeyboardInteractive)), ("agent", Some(SshAuth::Agent)),
    ] {
        assert_eq!(ssh(&cfg, id).auth, mode);
        assert!(ssh(&cfg, id).private_keys.is_empty());
    }
    assert!(warnings.contains("inline password dropped"));
    assert!(!warnings.contains("were not inherited"));
}

fn reject(defaults: &str, options: &str, field: &str) {
    let yaml = format!("version: 8\nprofileDefaults: {{ssh: {{options: {{{defaults}}}}}}}\nprofiles:\n  - {{type: local}}\n  - {{type: ssh, name: PRIVATE_VALUE, options: {{host: fixture.invalid, {options}}}}}\n");
    reject_yaml(&yaml, field);
}

fn reject_yaml(yaml: &str, field: &str) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("source.yaml"), yaml).unwrap();
    fs::write(root.join("out.toml"), "retain\n").unwrap();
    for dst in ["-", "uncreated/out.toml", "out.toml"] {
        let out = run(root, dst);
        assert!(!out.status.success(), "unexpectedly imported {field}");
        assert!(out.stdout.is_empty());
        let err = String::from_utf8(out.stderr).unwrap();
        for required in ["source row 2", field, "before importing"] {
            assert!(err.contains(required), "{err}");
        }
        assert!(!err.contains("PRIVATE_VALUE"), "diagnostic exposed source data");
    }
    assert_eq!(fs::read_to_string(root.join("source.yaml")).unwrap(), yaml);
    assert_eq!(fs::read_to_string(root.join("out.toml")).unwrap(), "retain\n");
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
}

#[test]
fn prompted_dynamic_and_nontext_ssh_usernames_fail_before_any_output() {
    // Null and empty request a prompt; a leading dollar refers to Tabby's
    // runtime environment, not the converter's host or a literal account.
    for bad in ["null", "''", "'$PRIVATE_VALUE_IMPORT_USER'", "'$'", "true", "123",
        "[PRIVATE_VALUE]", "{from: PRIVATE_VALUE}"] {
        reject("user: fixed", &format!("user: {bad}"), "options.user");
        reject(&format!("user: {bad}"), "port: 22", "options.user");
    }
    reject_yaml(r#"version: 8
profileDefaults: {ssh: {options: {user: ordinary}}}
groups: [{id: direct, defaults: {ssh: {options: {user: '$PRIVATE_VALUE_IMPORT_USER'}}}}]
profiles: [{type: local}, {type: ssh, group: direct, options: {host: fixture.invalid}}]
"#, "options.user");
    // Pre-v3 saved connections also pass through the modern converter.
    reject_yaml(r#"version: 2
profiles: [{type: local}]
ssh: {connections: [{name: Example, host: fixture.invalid, user: '$PRIVATE_VALUE_IMPORT_USER'}]}
"#, "options.user");
}

#[test]
fn ssh_literal_usernames_resolve_per_field_without_modifying_spelling() {
    // A safe more-specific leaf masks an unrepresentable lower one. Only
    // raw direct group IDs inherit, and a dollar *inside* a name is literal.
    let (cfg, _) = import(r#"version: 8
profileDefaults: {ssh: {options: {host: fixture.invalid, user: '$PRIVATE_VALUE_IMPORT_USER'}}}
groups:
  - {id: direct, defaults: {ssh: {options: {user: 'corp\测试 $svc'}}}}
  - {id: child, parentGroupId: direct, defaults: {ssh: {options: {user: null}}}}
profiles:
  - {type: ssh, id: direct, group: direct}
  - {type: ssh, id: child, group: child, options: {user: ' lead$literal '}}
  - {type: ssh, id: explicit, options: {user: '000123'}}
"#);
    assert_eq!(ssh(&cfg, "direct").user, r"corp\测试 $svc");
    assert_eq!(ssh(&cfg, "child").user, " lead$literal ");
    assert_eq!(ssh(&cfg, "explicit").user, "000123");
    let (cfg, _) = import("profiles: [{type: ssh, id: absent, options: {host: fixture.invalid}}]");
    assert_eq!(ssh(&cfg, "absent").user, "root");
}

#[test]
fn malformed_effective_auth_never_becomes_automatic_or_leaks_its_value() {
    for bad in ["PRIVATE_VALUE", "true", "[]", "{from: PRIVATE_VALUE}"] {
        reject(&format!("auth: {bad}"), "privateKeys: []", "options.auth");
        reject("auth: password", &format!("auth: {bad}"), "options.auth");
    }
    // Shadowed invalid values are irrelevant: resolve the leaf before validation.
    let (cfg, _) = import("profileDefaults: {ssh: {options: {auth: PRIVATE_VALUE, privateKeys: ['vault://PRIVATE_VALUE']}}}\nprofiles: [{type: ssh, id: target, options: {host: fixture.invalid, auth: agent, privateKeys: []}}]");
    assert_eq!(ssh(&cfg, "target").auth, Some(SshAuth::Agent));
}

#[test]
fn nonliteral_key_references_never_get_serialized_as_local_paths() {
    for list in [
        "null", "PRIVATE_VALUE", "[{}]", "['/virtual/path', null]",
        "['vault://PRIVATE_VALUE']", "['file://relative/PRIVATE_VALUE']", "['~/PRIVATE_VALUE']",
        "['file:///virtual/%h/PRIVATE_VALUE']", "['/virtual/%r/PRIVATE_VALUE']",
        "['//server/PRIVATE_VALUE']", r#"['\\server\share\PRIVATE_VALUE']"#,
        r#"["/virtual/PRIVATE_VALUE\nsecond line"]"#, "['-----BEGIN PRIVATE_VALUE-----']",
    ] {
        reject(&format!("auth: publicKey, privateKeys: {list}"), "port: 22", "options.privateKeys");
    }
}

#[test]
fn selected_agent_identity_order_is_not_replaced_with_native_agent_enumeration() {
    for mode in ["agent", "null", "''"] {
        reject("privateKeys: ['/virtual/PRIVATE_VALUE']", &format!("auth: {mode}"), "options.privateKeys");
    }
    let (cfg, _) = import("profileDefaults: {ssh: {options: {auth: agent, privateKeys: ['/virtual/key']}}}\nprofiles: [{type: ssh, id: clear, options: {host: fixture.invalid, privateKeys: []}}]");
    assert_eq!(ssh(&cfg, "clear").auth, Some(SshAuth::Agent));
    assert!(ssh(&cfg, "clear").private_keys.is_empty());
}
