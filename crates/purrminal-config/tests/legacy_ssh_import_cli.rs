use purrminal_config::{import::import_tabby_yaml, Config, ProfileKind, SshAuth};
use std::{fs, path::Path, process::{Command, Output}};

fn cli(dir: &Path, destination: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(dir).args(["--force", "old.yaml", destination]).output().unwrap()
}

#[test]
fn remints_ids_and_resolves_old_jump_names_in_both_directions_without_io() {
    let tmp = tempfile::tempdir().unwrap();
    let src = r#"version: 2
terminal: {profile: 'ssh:imported:2'}
hotkeys: {profile: {'ssh:imported:1': [Ctrl-F9]}}
profiles:
  - {type: ssh, name: Existing, id: stable, options: {host: first.invalid, jumpHost: Gateway}}
ssh:
  recentConnections: [{host: SECRET_HISTORY}]
  connections:
    - {name: Destination, id: discarded, group: Work, color: '#aabbcc', disableDynamicTitle: true, host: dest.invalid, port: '2222', user: dev, auth: publicKey, privateKeys: ['file:///virtual/nonexistent key', '/virtual/other key'], jumpHost: Existing, password: SECRET_DROP}
    - {name: Gateway, group: Work, host: gateway.invalid}
serial: {connections: [{name: Cable, port: 'fixture', baudrate: 9600}]}
"#;
    fs::write(tmp.path().join("old.yaml"), src).unwrap();
    let out = cli(tmp.path(), "-");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET"));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(!text.contains("SECRET"));
    let cfg = Config::from_toml_str(&text).unwrap();
    assert_eq!(cfg.profiles.iter().map(|p| p.name.as_str()).skip(1).collect::<Vec<_>>(),
               ["Existing", "Destination", "Gateway", "Cable"]);
    let dst = cfg.profile("ssh:imported:1-2").unwrap();
    let gateway = cfg.profile("ssh:imported:2-2").unwrap();
    assert!(cfg.profile("discarded").is_none());
    assert!(cfg.profile("ssh:imported:1").is_none());
    assert!(cfg.profile("ssh:imported:2").is_none());
    assert!(matches!(cfg.default_profile().kind, ProfileKind::Local(_)));
    assert_eq!(dst.group, gateway.group);
    assert_eq!(dst.icon.as_deref(), Some("fas fa-desktop"));
    assert_eq!(dst.color.as_deref(), Some("#aabbcc"));
    assert!(dst.disable_dynamic_title);
    let ProfileKind::Ssh(o) = &dst.kind else { panic!() };
    assert_eq!((o.host.as_str(), o.user.as_str(), o.port), ("dest.invalid", "dev", 2222));
    assert_eq!(o.auth, Some(SshAuth::PublicKey));
    assert_eq!(o.private_keys, ["/virtual/nonexistent key", "/virtual/other key"]);
    assert_eq!(o.jump_host.as_deref(), Some("stable"));
    assert_eq!(cfg.jump_chain(&dst.id).unwrap().iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), [gateway.id.as_str(), "stable"]);
    assert_eq!(cfg.to_toml_string().unwrap(), import_tabby_yaml(src).unwrap().config.to_toml_string().unwrap());
    assert_eq!(fs::read_to_string(tmp.path().join("old.yaml")).unwrap(), src);
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
}

#[test]
fn singular_pre_v1_key_is_only_a_literal_file_reference_and_overrides_old_list() {
    for version in ["", "version: 0\n"] {
        let yaml = format!("{version}ssh: {{connections: [{{name: Fixture, host: fixture.invalid, privateKey: 'C:\\fixture key', privateKeys: ['/unused'], auth: publicKey}}]}}");
        let r = import_tabby_yaml(&yaml).unwrap();
        let ProfileKind::Ssh(o) = &r.config.profile("ssh:imported:0").unwrap().kind else { panic!() };
        assert_eq!(o.private_keys, [r"C:\fixture key"]);
    }
    let current = "version: 3\nprofiles: [{type: local, id: current}]\nssh: {connections: [{host: SECRET_STALE}]}";
    assert!(!import_tabby_yaml(current).unwrap().config.to_toml_string().unwrap().contains("SECRET_STALE"));
}

#[test]
fn ambiguous_routes_bad_keys_or_unrepresentable_options_leave_no_partial_files_or_diagnostics() {
    let tmp = tempfile::tempdir().unwrap();
    let dst = tmp.path().join("keep.toml");
    fs::write(&dst, b"# preserve me\n").unwrap();
    for row in [
        "{host: ok.invalid, jumpHost: SECRET_MISSING}",
        "{host: ok.invalid, jumpHost: dup}",
        "{host: ok.invalid, jumpHost: Local}",
        "{name: Loop, host: ok.invalid, jumpHost: Loop}",
        "{name: A, host: ok.invalid, jumpHost: B}, {name: B, host: other.invalid, jumpHost: A}",
        "{host: ok.invalid, privateKeys: ['vault://SECRET_REFERENCE']}",
        "{host: ok.invalid, privateKeys: ['-----BEGIN SECRET MATERIAL-----']}",
        "{host: ok.invalid, privateKeys: ['/keys/%h']}",
        "{host: ok.invalid, privateKeys: ['~/SECRET_KEY']}",
        "{host: ok.invalid, privateKey: '/stale in version two'}",
        "{host: ok.invalid, forwardedPorts: [{port: 98765, targetAddress: SECRET_HOST}]}",
        "{host: ok.invalid, port: 65558}",
        "{host: ok.invalid, auth: SECRET_UNKNOWN}",
        "{host: ok.invalid, <<: {jumpHost: SECRET_HIDDEN}}",
    ] {
        let yaml = format!("version: 2\nprofiles: [{{type: local, name: Local, id: local}}, {{type: ssh, name: dup, id: a}}, {{type: ssh, name: dup, id: b}}]\nssh: {{connections: [{row}]}}\n");
        fs::write(tmp.path().join("old.yaml"), &yaml).unwrap();
        for dest in ["keep.toml", "absent/out.toml", "-"] {
            let out = cli(tmp.path(), dest);
            assert!(!out.status.success(), "unexpected success for {row}");
            assert!(out.stdout.is_empty());
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(err.contains("legacy") && err.contains("ssh"), "{err}");
            assert!(!err.contains("SECRET"), "{err}");
        }
        assert_eq!(fs::read(&dst).unwrap(), b"# preserve me\n");
        assert_eq!(fs::read_to_string(tmp.path().join("old.yaml")).unwrap(), yaml);
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
    }
}


#[test]
fn only_recognized_old_schema_rewrites_profile_jump_names_not_modern_id_references() {
    let rows = "profiles: [{type: ssh, name: Client, id: client, options: {host: client.invalid, jumpHost: chosen}}, {type: ssh, name: chosen, id: via, options: {host: via.invalid}}, {type: ssh, name: Other, id: chosen, options: {host: other.invalid}}]";
    for (header, expected_id) in [("version: 2", "via"), ("version: 3", "chosen"), ("", "chosen")] {
        let c = import_tabby_yaml(&format!("{header}\n{rows}")).unwrap().config;
        assert_eq!(c.jump_chain("client").unwrap()[0].id, expected_id);
    }
}

#[test]
fn legacy_endpoint_defaults_are_honored_but_unsupported_routing_defaults_refuse_conversion() {
    let rows = "version: 2\nssh: {connections: [{name: Dest, host: dest.invalid, group: team}]}";
    let scoped = |defaults: &str| format!("{rows}\nprofileDefaults: {{ssh: {{options: {{port: 2200}}}}}}\ngroups: [{{id: team, name: Team, defaults: {{ssh: {{options: {defaults}}}}}}}]");
    let cfg = import_tabby_yaml(&scoped("{user: from-group}")).unwrap().config;
    let ProfileKind::Ssh(o) = &cfg.profile("ssh:imported:0").unwrap().kind else { panic!() };
    assert_eq!((o.port, o.user.as_str()), (2200, "from-group"));
    assert!(import_tabby_yaml(&scoped("{jumpHost: SECRET}")).unwrap_err().to_string().contains("cannot safely inherit"));
    assert!(import_tabby_yaml(&format!("{rows}\nprofileDefaults: {{ssh: {{options: {{proxyCommand: SECRET}}}}}}")).is_err());
    // A different group's routing policy does not apply to this row.
    assert!(import_tabby_yaml(&scoped("{jumpHost: SECRET}").replace("id: team,", "id: other,")).is_ok());
}
