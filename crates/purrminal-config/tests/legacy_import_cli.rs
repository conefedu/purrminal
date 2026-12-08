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
