use purrminal_config::{Config, LocalOptions, ProfileKind};
use std::{collections::BTreeMap, fs, process::Command};

fn env<const N: usize>(items: [(&str, &str); N]) -> BTreeMap<String, String> {
    items.into_iter().map(|(k, v)| (k.into(), v.into())).collect()
}

// Inspect the config actually written by the CLI; never start an imported program.
fn convert_selection(yaml: &str) -> (Config, Option<String>, String) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("in.yaml"), yaml).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(dir.path()).args(["in.yaml", "out.toml"]).output().unwrap();
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert!(result.status.success(), "{stderr}");
    assert!(!stderr.contains("FIXTURE_COMMAND"));
    assert_eq!(fs::read(dir.path().join("in.yaml")).unwrap(), yaml.as_bytes());
    let cfg = Config::from_toml_str(&fs::read_to_string(dir.path().join("out.toml")).unwrap()).unwrap();
    let report = purrminal_config::import::import_tabby_yaml(yaml).unwrap();
    assert_eq!(cfg, report.config);
    (cfg, report.fallback_added, stderr)
}

#[test]
fn default_selection_missing_or_skipped_never_promotes_a_saved_command() {
    for (selection, unresolved) in [
        ("terminal: {profile: plugin}", true),
        ("terminal: {profile: missing}", true),
        ("terminal: {profile: null}", false),
        ("", false),
    ] {
        let yaml = format!("{selection}\n\
            profileDefaults: {{local: {{options: {{args: [inherited], env: {{SYNTHETIC: setting}}}}}}}}\n\
            hotkeys: {{profile: {{'local:default-3': [F17]}}}}\n\
            profiles: [{{id: plugin, type: unsupported}}, {{id: 'local:default-2', type: unsupported}}, \
                       {{id: 'local:default', name: Custom, type: local, options: {{command: FIXTURE_COMMAND}}}}]");
        let (cfg, added, diagnostics) = convert_selection(&yaml);
        assert_eq!(cfg.default_profile.as_deref(), Some("local:default-4"), "{selection}");
        assert_eq!(added, cfg.default_profile);
        assert_eq!(cfg.default_profile().kind, ProfileKind::Local(LocalOptions::default()));
        assert!(cfg.profile("local:default-2").is_none());
        assert!(cfg.profile("local:default-3").is_none());
        assert!(cfg.hotkeys.contains_key("profile.local:default-3"));
        let saved = cfg.profile("local:default").unwrap();
        assert_eq!(saved.name, "Custom");
        assert_eq!(saved.kind, ProfileKind::Local(LocalOptions {
            command: "FIXTURE_COMMAND".into(), args: vec!["inherited".into()],
            env: env([("SYNTHETIC", "setting")]), ..LocalOptions::default()
        }));
        assert_eq!(diagnostics.contains("using \"local:default-4\""), unresolved);
    }
}

#[test]
fn default_selection_never_reuses_a_skipped_stock_id_or_implicitly_chooses_a_remote() {
    for ty in ["unsupported", "split-layout", "ssh"] {
        for selected in [None, Some("local:default"), Some("other")] {
            let selection = selected.map(|id| format!("terminal: {{profile: '{id}'}}")).unwrap_or_default();
            let yaml = format!("{selection}\nprofiles: [{{id: 'local:default', type: {ty}, options: {{host: test.invalid}}}}, {{id: other, type: local}}]");
            let (cfg, added, _) = convert_selection(&yaml);
            assert_eq!(added.as_deref(), Some("local:default-2"));
            let expected = match (selected, ty) {
                (Some("other"), _) => "other",
                (Some("local:default"), "ssh") => "local:default",
                _ => "local:default-2",
            };
            assert_eq!(cfg.default_profile().id, expected, "{ty} / {selection}");
            assert_eq!(cfg.profile("local:default").is_some(), ty == "ssh");
            assert_eq!(cfg.profile("local:default-2").unwrap().kind, ProfileKind::Local(LocalOptions::default()));
        }
    }
}

#[test]
fn default_selection_preserves_explicit_local_profile_and_plain_builtin_reference() {
    for selected in ["local:default", "other"] {
        let yaml = format!("terminal: {{profile: '{selected}'}}\nprofiles: [{{id: 'local:default', type: local, options: {{command: FIXTURE_COMMAND}}}}, {{id: other, type: local}}]");
        let (cfg, added, diagnostics) = convert_selection(&yaml);
        assert_eq!(cfg.default_profile().id, selected);
        assert!(added.is_none());
        assert!(!diagnostics.contains("warning:"), "{diagnostics}");
    }
    let (cfg, added, diagnostics) = convert_selection("terminal: {profile: 'local:default'}\n");
    assert_eq!(added.as_deref(), Some("local:default"));
    assert_eq!(cfg.default_profile.as_deref(), Some("local:default"));
    assert_eq!(cfg.default_profile().kind, ProfileKind::Local(LocalOptions::default()));
    assert!(!diagnostics.contains("warning:"), "{diagnostics}");
}

#[test]
fn default_selection_does_not_coerce_an_invalid_selector_to_a_saved_id() {
    for field in ["false", "7", "''", "{}", "[bad]"] {
        let yaml = format!("terminal: {{profile: {field}}}\nprofiles: [{{id: 'false', type: local}}, {{id: '7', type: local}}, {{id: '', type: local}}]");
        let (cfg, added, diagnostics) = convert_selection(&yaml);
        assert_eq!(cfg.default_profile.as_deref(), Some("local:default"));
        assert_eq!(added, cfg.default_profile);
        assert!(diagnostics.contains("terminal.profile"), "{diagnostics}");
    }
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

#[test]
fn local_tab_end_behavior_resolves_before_native_config_is_written() {
    use purrminal_config::SessionEndBehavior::{Auto, Close, Keep, Reconnect};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("in.yaml");
    let dest = temp.path().join("out.toml");
    let yaml = b"version: 8
profileDefaults: {local: {behaviorOnSessionEnd: keep}}
groups:
  - {id: direct, name: Display, defaults: {local: {behaviorOnSessionEnd: close}}}
  - {id: child, parentGroupId: direct}
profiles:
  - {type: local, id: inherited}
  - {type: local, id: group, group: direct}
  - {type: local, id: override, group: direct, behaviorOnSessionEnd: auto}
  - {type: local, id: 'null', group: direct, behaviorOnSessionEnd: null}
  - {type: local, id: child, group: child}
  - {type: local, id: display, group: Display}
  - {type: local, id: wrong-scope, options: {behaviorOnSessionEnd: close}}
  - {type: telnet, id: remote, behaviorOnSessionEnd: reconnect, options: {host: example.invalid}}
";
    fs::write(&source, yaml).unwrap();
    let run = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(temp.path()).args(args).output().unwrap();
    let stdout = run(&["in.yaml", "-"]);
    assert!(stdout.status.success(), "{:?}", stdout.stderr);
    assert!(stdout.stderr.is_empty(), "{:?}", stdout.stderr);
    let cfg = Config::from_toml_str(std::str::from_utf8(&stdout.stdout).unwrap()).unwrap();
    for (id, expected) in [
        ("inherited", Keep), ("group", Close), ("override", Auto), ("null", Keep),
        ("child", Keep), ("display", Keep), ("wrong-scope", Keep),
        ("remote", Reconnect), ("local:default", Auto),
    ] {
        assert_eq!(cfg.profile(id).unwrap().behavior_on_session_end, expected, "{id}");
    }
    assert!(!dest.exists());
    fs::write(&dest, b"# keep my current config").unwrap();
    assert!(!run(&["in.yaml", "out.toml"]).status.success());
    assert_eq!(fs::read(&dest).unwrap(), b"# keep my current config");
    assert!(run(&["--force", "in.yaml", "out.toml"]).status.success());
    assert_eq!(fs::read(&dest).unwrap(), stdout.stdout);
    assert_eq!(fs::read(&source).unwrap(), yaml);
}

#[test]
fn local_tab_end_behavior_warns_only_if_the_effective_setting_is_unusable() {
    use purrminal_config::SessionEndBehavior::{Auto, Close, Keep};
    for (global, group, profile, expected, warning) in [
        ("{}", "{}", "", Auto, false),
        ("{local: {behaviorOnSessionEnd: close}}", "{local: {behaviorOnSessionEnd: null}}", "", Keep, false),
        ("{local: {behaviorOnSessionEnd: PRIVATE_VALUE}}", "{}", "", Keep, true),
        ("{local: {behaviorOnSessionEnd: PRIVATE_VALUE}}", "{local: {behaviorOnSessionEnd: close}}", "", Close, false),
        ("{}", "{local: {<<: {behaviorOnSessionEnd: keep}}}", "", Keep, true),
        ("{}", "{local: {<<: {behaviorOnSessionEnd: keep}}}", ", behaviorOnSessionEnd: auto", Auto, false),
        ("{}", "{}", ", behaviorOnSessionEnd: reconnect", Keep, true),
    ] {
        let yaml = format!("version: 8\nprofileDefaults: {global}\ngroups: [{{id: g, defaults: {group}}}]\nprofiles: [{{type: local, id: p, group: g{profile}}}]\n");
        let (cfg, _, stderr) = convert_selection(&yaml);
        assert_eq!(cfg.profile("p").unwrap().behavior_on_session_end, expected);
        assert_eq!(stderr.contains("behaviorOnSessionEnd"), warning, "{stderr}");
        assert!(!stderr.contains("PRIVATE_VALUE"));
        assert!(!cfg.to_toml_string().unwrap().contains("PRIVATE_VALUE"));
    }
}

#[test]
fn local_old_group_names_cannot_select_a_discarded_groups_shell_or_tab_defaults() {
    use purrminal_config::SessionEndBehavior::{Auto, Close, Keep};
    let yaml = r#"profileDefaults:
  local:
    disableDynamicTitle: false
    behaviorOnSessionEnd: keep
    options: {command: global-fixture, args: [global], env: {BASE: global}}
groups:
  - id: lab
    name: Unrelated
    defaults:
      local:
        disableDynamicTitle: true
        behaviorOnSessionEnd: close
        options: {command: discarded-fixture, args: [group], cwd: group-dir, env: {GROUP: group}, pauseAfterExit: true}
profiles:
  - {id: inherited, name: Inherited, type: local, group: lab}
  - {id: explicit, name: Explicit, type: local, group: lab, disableDynamicTitle: false, behaviorOnSessionEnd: auto, options: {command: explicit-fixture, args: [], cwd: null, env: {}, pauseAfterExit: false}}
"#;
    // Versionless modern fragments retain the current import contract, but
    // actual legacy terminal.profiles also identifies a pre-v5 source.
    let legacy = yaml.replace("\nprofiles:\n", "\nterminal:\n  profiles:\n")
        .replace("\n  - {id:", "\n    - {id:");
    for (text, has_group) in [
        (format!("version: 4\n{yaml}"), false),
        (legacy, false),
        (format!("version: 5\n{yaml}"), true),
        (yaml.to_owned(), true),
    ] {
        let (cfg, _, _) = convert_selection(&text);
        let inherited = cfg.profiles.iter().find(|p| p.name == "Inherited").unwrap();
        let (command, arg, environment, on_end) = if has_group {
            ("discarded-fixture", "group", env([("BASE", "global"), ("GROUP", "group")]), Close)
        } else {
            ("global-fixture", "global", env([("BASE", "global")]), Keep)
        };
        assert_eq!(inherited.kind, ProfileKind::Local(LocalOptions {
            command: command.into(), args: vec![arg.into()], env: environment,
            cwd: has_group.then(|| "group-dir".into()), pause_after_exit: has_group,
        }), "{text}");
        assert_eq!(inherited.disable_dynamic_title, has_group);
        assert_eq!(inherited.behavior_on_session_end, on_end);
        let explicit = cfg.profiles.iter().find(|p| p.name == "Explicit").unwrap();
        assert_eq!(explicit.kind, ProfileKind::Local(LocalOptions {
            command: "explicit-fixture".into(), ..LocalOptions::default()
        }));
        assert!(!explicit.disable_dynamic_title);
        assert_eq!(explicit.behavior_on_session_end, Auto);
        assert_eq!(cfg.default_profile().kind, ProfileKind::Local(LocalOptions::default()));
    }
}

#[test]
fn pre_v5_local_group_names_remain_flat_and_do_not_bind_stale_ids() {
    // Exercise the importer that writes users' TOML. No session is launched.
    let declarations = r#"groups:
  - {id: old, name: 'Wrong label', parentGroupId: parent-id, icon: stale-icon}
  - {id: parent-id, name: Parent}
  - {id: named, name: 'Matching name', parentGroupId: parent-id}
  - {id: 'imported:old', name: Collision guard}
"#;
    let rows = r#"profiles:
  - {id: one, name: First, type: local, group: old}
  - {id: two, name: Second, type: local, group: old}
  - {id: by-name, name: Named, type: local, group: 'Matching name'}
  - {id: blank, name: Blank, type: local, group: '   '}
  - {id: spelling, name: Spelling, type: local, group: ' old '}
  - {id: stock, name: NoGroup, type: local}
  - {id: remote, name: Inert, type: telnet, group: old, options: {host: 'fixture.invalid'}}
"#;
    // Real versionless old shell rows are normalized and their IDs regenerated.
    let old_rows = rows.replace("profiles:", "terminal:\n  profiles:")
        .lines().filter(|l| !l.contains("type: telnet")).map(|l| {
            if l.starts_with("  -") { format!("  {l}") } else { l.to_owned() }
        }).collect::<Vec<_>>().join("\n");
    for source in [
        format!("version: 4\n{declarations}{rows}"),
        format!("{declarations}{old_rows}\n"),
    ] {
        let (cfg, _, _) = convert_selection(&source);
        let profile = |name: &str| cfg.profiles.iter().find(|p| p.name == name).unwrap();
        let group = |name: &str| {
            let id = profile(name).group.as_ref().unwrap();
            cfg.groups.iter().find(|g| &g.id == id).unwrap()
        };
        assert_eq!(group("First").name, "old");
        assert_eq!(group("First"), group("Second"));
        assert_ne!(group("First").id, "old");
        assert_ne!(group("First").id, "imported:old");
        assert_eq!(group("Named").name, "Matching name");
        assert_ne!(group("Named").id, "named");
        for name in ["First", "Named", "Spelling"] {
            assert_eq!(group(name).parent_group_id, None);
            assert_eq!(group(name).icon, None);
        }
        assert_eq!(group("Spelling").name, " old ");
        assert!(profile("Blank").group.is_none());
        assert!(profile("NoGroup").group.is_none());
        assert!(cfg.default_profile().group.is_none());
        if let Some(remote) = cfg.profile("remote") {
            assert_eq!(remote.group.as_deref(), Some("old"));
        }
    }
    for version in ["version: 5\n", ""] {
        let (cfg, _, _) = convert_selection(&format!("{version}{declarations}{rows}"));
        assert_eq!(cfg.profile("one").unwrap().group.as_deref(), Some("old"));
        assert_eq!(cfg.profile("two").unwrap().group.as_deref(), Some("old"));
        assert_eq!(cfg.profile("by-name").unwrap().group.as_deref(), Some("named"));
    }
}
