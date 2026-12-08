use purrminal_config::{Config, LocalOptions, ProfileKind};
use std::{collections::BTreeMap, fs, process::Command};

fn env<const N: usize>(items: [(&str, &str); N]) -> BTreeMap<String, String> {
    items.into_iter().map(|(k, v)| (k.into(), v.into())).collect()
}

#[test]
fn local_profiles_resolve_real_tabby_defaults_without_touching_the_fallback_shell() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    let yaml = r#"version: 8
profileDefaults:
  local:
    options:
      command: "fixture program"
      args: ["one argument", ""]
      cwd: "fixture root"
      pauseAfterExit: true
      env: { BASE: global, SHARED: global, __nonStructural: true }
groups:
  - id: parent
    defaults: {local: {options: {command: "DO_NOT_INHERIT_ANCESTOR"}}}
  - id: lab
    name: Legacy Name
    parentGroupId: parent
    defaults:
      local:
        options: {args: ["two words", "--"], cwd: "lab dir", env: {SHARED: group, GROUP: ""}}
  - id: reset
    defaults: {local: {options: {command: null, args: [], env: null}}}
profiles:
  - {id: standalone, type: local}
  - {id: grouped, type: local, group: lab}
  - id: override
    type: local
    group: lab
    options: {command: "other program", args: [], cwd: null, env: {ONLY: literal}, pauseAfterExit: false}
  - {id: empty-env, type: local, group: lab, options: {env: {}}}
  - {id: reset-fields, type: local, group: reset}
  - {id: legacy-name, type: local, group: "Legacy Name"}
"#;
    fs::write(&source, yaml).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(temp.path()).args(["source.yaml", "-"]).output().unwrap();
    assert!(result.status.success(), "{:?}", result.stderr);
    assert!(result.stderr.is_empty(), "{:?}", result.stderr);
    let text = std::str::from_utf8(&result.stdout).unwrap();
    assert!(!text.contains("DO_NOT_INHERIT_ANCESTOR"));
    assert!(!text.contains("__nonStructural"));
    let cfg = Config::from_toml_str(text).unwrap();
    let options = |id| match &cfg.profile(id).unwrap().kind {
        ProfileKind::Local(options) => options,
        _ => panic!("not a local profile"),
    };
    let global = LocalOptions {
        command: "fixture program".into(),
        args: vec!["one argument".into(), "".into()],
        cwd: Some("fixture root".into()),
        env: env([("BASE", "global"), ("SHARED", "global")]),
        pause_after_exit: true,
    };
    let grouped = LocalOptions {
        args: vec!["two words".into(), "--".into()],
        cwd: Some("lab dir".into()),
        env: env([("BASE", "global"), ("GROUP", ""), ("SHARED", "group")]),
        ..global.clone()
    };
    assert_eq!(options("standalone"), &global);
    assert_eq!(options("legacy-name"), &global); // display names don't confer group defaults
    assert_eq!(options("grouped"), &grouped);
    assert_eq!(options("empty-env"), &LocalOptions { env: env([]), ..grouped });
    assert_eq!(options("override"), &LocalOptions {
        command: "other program".into(), env: env([("ONLY", "literal")]), ..LocalOptions::default()
    });
    assert_eq!(options("reset-fields"), &LocalOptions {
        cwd: global.cwd.clone(), pause_after_exit: true, ..LocalOptions::default()
    });
    assert_eq!(cfg.default_profile.as_deref(), Some("local:default"));
    assert_eq!(options("local:default"), &LocalOptions::default());
    assert_eq!(fs::read_to_string(source).unwrap(), yaml);
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn malformed_effective_launch_fields_cannot_partially_replace_a_configuration() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    let target = temp.path().join("target.toml");
    let original = b"# original native settings\n";
    fs::write(&target, original).unwrap();
    for (field, malformed) in [
        ("args", "[left, {PRIVATE: argument}, right]"),
        ("command", "{PRIVATE: program}"),
        ("cwd", "[PRIVATE_DIRECTORY]"),
        ("env", "{PRIVATE_KEY: {PRIVATE_VALUE: true}}"),
    ] {
        let yaml = format!(
            "groups:\n  - id: lab\n    defaults: {{local: {{options: {{{field}: {malformed}}}}}}}\nprofiles:\n  - {{id: good, type: local}}\n  - {{id: bad, type: local, group: lab}}\n"
        );
        fs::write(&source, &yaml).unwrap();
        for dest in ["-", "target.toml"] {
            let result = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
                .current_dir(temp.path()).args(["--force", "source.yaml", dest]).output().unwrap();
            let err = std::str::from_utf8(&result.stderr).unwrap();
            assert_eq!(result.status.code(), Some(1), "{field}: {err}");
            assert!(err.contains(&format!("local profile at source row 2: options.{field}")), "{err}");
            assert!(!err.contains("PRIVATE"), "{err}");
            assert!(result.stdout.is_empty());
        }
        assert_eq!(fs::read_to_string(&source).unwrap(), yaml);
        assert_eq!(fs::read(&target).unwrap(), original);
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
    }
}

#[test]
fn hidden_defaults_do_not_reappear_and_unsupported_options_are_never_echoed() {
    let yaml = r#"
profileDefaults:
  local:
    options:
      command: {PRIVATE_LOWER_PROGRAM: invalid}
      env: {OVERRIDE: {PRIVATE_LOWER_ENV: invalid}, KEEP: global}
groups:
  - id: lab
    defaults: {local: {options: {command: group, env: {OVERRIDE: replacement}}}}
profiles:
  - id: grouped
    type: local
    group: lab
    options: { homeDirArgs: [PRIVATE_HOME_ARG], runAsAdministrator: true }
  - id: explicit
    type: local
    options: {command: "", env: null}
"#;
    let report = purrminal_config::import::import_tabby_yaml(yaml).unwrap();
    let local = |id| match &report.config.profile(id).unwrap().kind {
        ProfileKind::Local(options) => options,
        _ => panic!("not a local profile"),
    };
    assert_eq!(local("grouped").env, env([("KEEP", "global"), ("OVERRIDE", "replacement")]));
    assert_eq!(local("explicit"), &LocalOptions::default());
    assert_eq!(report.warnings.len(), 2);
    let warnings = report.warnings.join("\n");
    assert!(warnings.contains("source row 1: options.homeDirArgs"));
    assert!(warnings.contains("source row 1: options.runAsAdministrator"));
    assert!(!warnings.contains("PRIVATE"));
    assert!(!report.config.to_toml_string().unwrap().contains("PRIVATE"));
}
