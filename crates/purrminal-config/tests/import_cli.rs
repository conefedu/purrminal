use std::{fs, process::Command};

#[test]
fn duplicate_identity_produces_no_output_even_with_force() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    let destination = temp.path().join("destination.toml");
    let absent = temp.path().join("absent.toml");
    let yaml = b"terminal: { profile: p }\nprofiles:\n  - { id: p, type: ssh }\n  - { id: p, type: local }\n  - { id: p-2, type: ssh }\n";
    let original = b"version = 1\n# This configuration must remain unchanged.\n";
    fs::write(&source, yaml).unwrap();
    fs::write(&destination, original).unwrap();

    for output in [destination.as_path(), absent.as_path(), std::path::Path::new("-")] {
        let result = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .arg("--force")
            .arg(&source)
            .arg(output)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        let err = String::from_utf8(result.stderr).unwrap();
        assert!(err.contains("duplicate Tabby profile ID \"p\" at profile rows 1 and 2"));
    }
    assert_eq!(fs::read(&source).unwrap(), yaml);
    assert_eq!(fs::read(&destination).unwrap(), original);
    assert!(!absent.exists());
    assert!(!temp.path().join("destination.toml.lock").exists());
    assert!(!temp.path().join("absent.toml.lock").exists());
}

#[test]
fn relative_import_creates_once_and_only_force_replaces_existing_file() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    let destination = temp.path().join("settings.toml");
    let yaml = b"profiles:\n  - { id: local-fixture, type: local, name: Local fixture }\n";
    fs::write(&source, yaml).unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .current_dir(temp.path())
            .args(args)
            .output()
            .unwrap()
    };

    let printed = invoke(&["source.yaml", "-"]);
    assert!(printed.status.success(), "{:?}", printed.stderr);
    assert!(!temp.path().join("-.lock").exists());
    assert!(!destination.exists());
    let first = invoke(&["source.yaml", "settings.toml"]);
    assert!(first.status.success(), "{:?}", first.stderr);
    assert_eq!(fs::read(&destination).unwrap(), printed.stdout);

    let independent = b"version = 1\n# Written by a separate editor.\n";
    fs::write(&destination, independent).unwrap();
    let refused = invoke(&["source.yaml", "settings.toml"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("pass --force to overwrite"));
    assert_eq!(fs::read(&destination).unwrap(), independent);

    let forced = invoke(&["--force", "source.yaml", "settings.toml"]);
    assert!(forced.status.success(), "{:?}", forced.stderr);
    assert_eq!(fs::read(&destination).unwrap(), printed.stdout);
    assert_eq!(fs::read(&source).unwrap(), yaml);
    assert!(temp.path().join("settings.toml.lock").exists());
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 3);
}

#[test]
fn tab_cycle_preferences_distinguish_explicit_values_from_absence() {
    use purrminal_config::{Config, TabsLocation};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    for (field, expected) in [
        ("", None),
        ("cycleTabs: true", Some(true)),
        ("cycleTabs: false", Some(false)),
        ("cycleTabs: null", Some(false)),
        ("cycleTabs: 'false'", None),
        ("cycleTabs: [true]", None),
    ] {
        let yaml = format!(
            "appearance:\n  tabsLocation: left\n  {field}\nterminal: {{cycleTabs: false}}\n"
        );
        fs::write(&source, &yaml).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .current_dir(temp.path())
            .args(["source.yaml", "-"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{field}: {:?}", out.stderr);
        assert!(out.stderr.is_empty(), "{field}: {:?}", out.stderr);
        let text = std::str::from_utf8(&out.stdout).unwrap();
        assert_eq!(text.contains("cycle_tabs = "), expected.is_some());
        let config = Config::from_toml_str(text).unwrap();
        assert_eq!(config.appearance.cycle_tabs, expected, "{field}");
        assert_eq!(config.appearance.tabs_location, TabsLocation::Left);
        assert_eq!(fs::read(&source).unwrap(), yaml.as_bytes());
    }
}

#[test]
fn tabby_cursor_import_accepts_the_xterm_bar_spelling() {
    use purrminal_config::{Config, CursorShape};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    for (cursor, expected) in [
        ("bar", CursorShape::Beam),
        ("beam", CursorShape::Beam),
        ("block", CursorShape::Block),
        ("underline", CursorShape::Underline),
    ] {
        let yaml = format!("terminal: {{cursor: {cursor}, cursorBlink: false}}\n");
        fs::write(&source, &yaml).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .current_dir(temp.path())
            .args(["source.yaml", "-"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        assert!(output.stderr.is_empty(), "{:?}", output.stderr);
        let config = Config::from_toml_str(std::str::from_utf8(&output.stdout).unwrap()).unwrap();
        assert_eq!(config.appearance.cursor, expected, "{cursor}");
        assert!(!config.appearance.cursor_blink);
        assert_eq!(fs::read(&source).unwrap(), yaml.as_bytes());
    }
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn tabby_cursor_blink_distinguishes_a_missing_preference_from_null() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    for (fields, expected) in [
        ("", true),
        ("cursorBlink: true", true),
        ("cursorBlink: false", false),
        ("cursorBlink: null", false),
        ("cursorBlink: 'false'", true),
    ] {
        let yaml = format!("terminal: {{{fields}}}\n");
        fs::write(&source, &yaml).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .current_dir(temp.path())
            .args(["source.yaml", "-"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{fields}: {:?}", output.stderr);
        assert!(output.stderr.is_empty(), "{fields}: {:?}", output.stderr);
        let config = purrminal_config::Config::from_toml_str(
            std::str::from_utf8(&output.stdout).unwrap(),
        ).unwrap();
        assert_eq!(config.appearance.cursor_blink, expected, "{fields}");
        assert_eq!(fs::read(&source).unwrap(), yaml.as_bytes());
    }
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

const AUDIBLE_WARNING: &str = "warning: terminal.bell is set to audible in the source, but Purrminal does not play bell sounds. Choose Visual in Settings for an on-screen cue.";

#[test]
fn terminal_bell_keeps_the_imported_mode_and_warns_only_for_audible() {
    use purrminal_config::{Bell, Config};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    for (field, expected) in [
        ("", Bell::Off),
        ("bell: off", Bell::Off),
        ("bell: visual", Bell::Visual),
        ("bell: audible", Bell::Audible),
        ("bell: null", Bell::Off),
        ("bell: true", Bell::Off),
        ("bell: Audible", Bell::Off),
        ("bell: [PRIVATE_VALUE]", Bell::Off),
    ] {
        let yaml = format!("terminal: {{{field}}}\n");
        fs::write(&source, &yaml).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .current_dir(temp.path())
            .args(["source.yaml", "-"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{field}: {:?}", out.stderr);
        let config = Config::from_toml_str(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
        assert_eq!(config.terminal.bell, expected, "{field}");
        let warning = if expected == Bell::Audible { AUDIBLE_WARNING } else { "" };
        assert_eq!(std::str::from_utf8(&out.stderr).unwrap().trim_end(), warning, "{field}");
        assert_eq!(fs::read(&source).unwrap(), yaml.as_bytes());
    }
}

#[test]
fn audible_bell_warning_describes_the_source_even_when_overwrite_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    let destination = temp.path().join("settings.toml");
    let yaml = b"terminal: {bell: audible}\n";
    let original = b"version = 1\n[terminal]\nbell = \"visual\"\n";
    fs::write(&source, yaml).unwrap();
    fs::write(&destination, original).unwrap();

    let refused = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(temp.path())
        .args(["source.yaml", "settings.toml"])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(1));
    assert!(refused.stdout.is_empty());
    assert_eq!(
        std::str::from_utf8(&refused.stderr).unwrap().lines().collect::<Vec<_>>(),
        [AUDIBLE_WARNING, "settings.toml exists; pass --force to overwrite"],
    );
    assert_eq!(fs::read(&source).unwrap(), yaml);
    assert_eq!(fs::read(&destination).unwrap(), original);
}

#[test]
fn legacy_root_language_is_preserved_as_an_explicit_string() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    for (yaml, expected) in [
        ("language: zh-CN\n", Some("zh-CN")),
        ("language: zh-Hans\n", Some("zh-Hans")),
        ("language: en-US\n", Some("en-US")),
        ("language: zh-TW\n", Some("zh-TW")),
        ("language: null\n", None),
        ("language: ''\n", None),
        ("language: '  '\n", None),
        ("language: 123\n", None),
        ("language: true\n", None),
        ("language: { nested: zh-CN }\n", None),
        ("appearance: { language: zh-CN }\n", None),
        ("{}\n", None),
    ] {
        fs::write(&source, yaml).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .current_dir(temp.path())
            .args(["source.yaml", "-"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{yaml:?}: {:?}", output.stderr);
        let config = purrminal_config::Config::from_toml_str(
            std::str::from_utf8(&output.stdout).unwrap(),
        )
        .unwrap();
        assert_eq!(config.appearance.language.as_deref(), expected, "{yaml:?}");
        assert_eq!(fs::read(&source).unwrap(), yaml.as_bytes());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}

#[test]
fn tabby_animation_preference_is_preserved_by_the_import_command() {
    use purrminal_config::Config;

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    let dest = temp.path().join("settings.toml");
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .current_dir(temp.path()).args(args).output().unwrap()
    };

    for (yaml, reduced, warns) in [
        ("accessibility: { animations: false }", true, false),
        ("accessibility: { animations: true }", false, false),
        ("accessibility: { animations: null }", true, false),
        ("{}", false, false),
        ("accessibility: {}", false, false),
        ("accessibility: null", false, false),
        ("appearance: { animations: false }", false, false),
        ("accessibility: { animations: 'PRIVATE-VALUE' }", true, true),
        ("accessibility: { animations: [PRIVATE-VALUE] }", true, true),
        ("accessibility: PRIVATE-VALUE", true, true),
        ("saved: &a { animations: false }\naccessibility: { <<: *a }", true, true),
        ("saved: &a { animations: false }\naccessibility: { <<: *a, animations: true }", false, false),
    ] {
        fs::write(&source, yaml).unwrap();
        let output = invoke(&["source.yaml", "-"]);
        assert!(output.status.success(), "{yaml}: {:?}", output.stderr);
        let diagnostic = std::str::from_utf8(&output.stderr).unwrap();
        assert_eq!(diagnostic.contains("accessibility.animations"), warns, "{yaml}: {diagnostic}");
        assert!(!diagnostic.contains("PRIVATE-VALUE"));
        let toml = std::str::from_utf8(&output.stdout).unwrap();
        assert_eq!(Config::from_toml_str(toml).unwrap().appearance.reduced_motion, reduced, "{yaml}");
        // The normal setting is native's default and does not force animation on.
        assert_eq!(toml.contains("reduced_motion"), reduced, "{yaml}");
        assert_eq!(fs::read(&source).unwrap(), yaml.as_bytes());
    }
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);

    let yaml = "accessibility: { animations: false }\nterminal: { cursorBlink: true }\n";
    fs::write(&source, yaml).unwrap();
    let prior = b"# pre-existing destination";
    fs::write(&dest, prior).unwrap();
    assert!(!invoke(&["source.yaml", "settings.toml"]).status.success());
    assert_eq!(fs::read(&dest).unwrap(), prior);
    assert!(invoke(&["--force", "source.yaml", "settings.toml"]).status.success());
    let saved = Config::load(&dest).unwrap();
    assert!(saved.appearance.reduced_motion);
    assert!(saved.appearance.cursor_blink); // Don't replace the separate blink preference.
    assert_eq!(fs::read(&source).unwrap(), yaml.as_bytes());
}

#[test]
fn serial_defaults_and_newline_directions_survive_a_read_only_import() {
    use purrminal_config::{Config, Newlines, ProfileKind};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    let yaml = br#"version: 8
profileDefaults:
  serial:
    options: { baudrate: 9600, rtscts: true, inputNewlines: cr, outputNewlines: lf }
groups:
  - id: lab
    name: Offline fixture
    defaults:
      serial:
        options: { databits: 7 }
profiles:
  - { id: grouped, type: serial, group: lab, options: { port: fixture-only, baudrate: 57600 } }
  - { id: standalone, type: serial, options: { port: fixture-only, rtscts: false } }
"#;
    fs::write(&source, yaml).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(temp.path())
        .args(["source.yaml", "-"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);

    let config = Config::from_toml_str(std::str::from_utf8(&output.stdout).unwrap()).unwrap();
    for (id, baudrate, databits, rtscts) in [
        ("grouped", 57600, 7, true),
        ("standalone", 9600, 8, false),
    ] {
        let ProfileKind::Serial(options) = &config.profile(id).unwrap().kind else {
            panic!("expected a serial profile: {id}");
        };
        assert_eq!(
            (options.baudrate, options.databits, options.rtscts),
            (baudrate, databits, rtscts),
            "{id}"
        );
        assert!(matches!(options.input_newlines, Newlines::Lf), "{id}");
        assert!(matches!(options.output_newlines, Newlines::Cr), "{id}");
    }
    assert_eq!(fs::read(&source).unwrap(), yaml);
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn serial_backspace_only_warns_for_effective_remaps_without_changing_output() {
    let yaml = r#"version: 8
profileDefaults:
  serial:
    options: {port: fixture-only, baudrate: 9600, input: {backspace: ctrl-h}}
groups:
  - {id: lab, defaults: {serial: {options: {input: {backspace: delete}}}}}
  - {id: reset, defaults: {serial: {options: {input: null}}}}
  - {id: pass, defaults: {serial: {options: {input: {backspace: backspace}}}}}
profiles:
  - {type: serial, id: global}
  - {type: serial, id: group, group: lab, options: {input: {}}}
  - {type: serial, id: own, group: pass, options: {input: {backspace: delete}}}
  - {type: serial, id: masked, group: lab, options: {input: {backspace: null}}}
  - {type: serial, id: reset, group: reset}
  - {type: serial, id: pass, group: pass}
  - {type: serial, id: same, options: {input: {backspace: 'ctrl-?'}}}
  - {type: serial, id: unknown, options: {input: {backspace: PRIVATE_FIXTURE}}}
  - {type: telnet, id: other, options: {host: offline.invalid, input: {backspace: ctrl-h}}}
"#;
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    let import = |data: &str| {
        fs::write(&source, data).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .current_dir(temp.path())
            .args(["source.yaml", "-"])
            .output()
            .unwrap();
        assert!(result.status.success(), "{:?}", result.stderr);
        assert_eq!(fs::read_to_string(&source).unwrap(), data);
        result
    };
    let control = import(&yaml.replace("ctrl-h", "backspace").replace("delete", "backspace"));
    let result = import(yaml);
    assert!(control.stderr.is_empty());
    assert_eq!(result.stdout, control.stdout);
    let warnings = String::from_utf8(result.stderr).unwrap();
    assert_eq!(warnings.lines().count(), 3, "{warnings}");
    for (row, warning) in (1..=3).zip(warnings.lines()) {
        assert_eq!(warning, format!(
            "warning: serial profile at source row {row}: options.input.backspace remapping is not imported; plain Backspace sends 0x7F"
        ));
    }
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn serial_backspace_does_not_diagnose_ambiguous_input_layers() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    for input in [
        "null", "false", "0", "PRIVATE_FIXTURE", "[]", "[delete]",
        "{backspace: {private: true}}", "{backspace: [ctrl-h]}",
        "{backspace: PRIVATE_FIXTURE}", "{<<: {backspace: ctrl-h}}",
    ] {
        let yaml = format!(r#"version: 8
profileDefaults:
  serial:
    options: {{port: fixture-only, baudrate: 9600, input: {input}}}
groups:
  - {{id: lab, defaults: {{serial: {{options: {{input: {{other: true}}}}}}}}}}
profiles:
  - {{type: serial, group: lab, options: {{input: {{backspace: ctrl-h}}}}}}
  - {{type: serial, options: {{input: {{backspace: delete}}}}}}
"#);
        fs::write(&source, &yaml).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .current_dir(temp.path())
            .args(["source.yaml", "-"])
            .output()
            .unwrap();
        assert!(result.status.success());
        assert!(result.stderr.is_empty(), "{input}: {:?}", String::from_utf8_lossy(&result.stderr));
        assert_eq!(fs::read_to_string(&source).unwrap(), yaml);
    }
}

#[test]
fn telnet_inherited_endpoint_and_both_directions_are_converted_without_opening() {
    use purrminal_config::{Config, Newlines, ProfileKind, TelnetInputMode};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    let yaml = br#"version: 8
profileDefaults:
  telnet:
    options:
      host: 127.0.0.1
      port: 16010
      inputMode: local-echo
      inputNewlines: cr
      outputNewlines: lf
groups:
  - id: lab
    name: Offline fixture
    defaults:
      telnet:
        options: { port: 16011 }
profiles:
  - { id: grouped, type: telnet, group: lab }
  - { id: standalone, type: telnet, options: { inputMode: null, inputNewlines: null } }
"#;
    fs::write(&source, yaml).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(temp.path())
        .args(["source.yaml", "-"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let warnings = std::str::from_utf8(&output.stderr).unwrap();
    assert!(warnings.is_empty(), "{warnings}");
    let config = Config::from_toml_str(std::str::from_utf8(&output.stdout).unwrap()).unwrap();
    for (id, port, mode, newlines) in [
        ("grouped", 16011, TelnetInputMode::LocalEcho, Newlines::Cr),
        ("standalone", 16010, TelnetInputMode::Normal, Newlines::Keep),
    ] {
        let ProfileKind::Telnet(options) = &config.profile(id).unwrap().kind else {
            panic!("expected a Telnet profile: {id}");
        };
        assert_eq!(options.host, "127.0.0.1", "{id}");
        assert_eq!(options.port, port, "{id}");
        assert_eq!(options.input_mode, mode, "{id}");
        assert_eq!(options.output_newlines, newlines, "{id}");
        assert_eq!(options.input_newlines, Newlines::Lf, "{id}");
    }
    assert_eq!(fs::read(&source).unwrap(), yaml);
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn split_layout_needing_extra_dividers_reports_depth_and_stays_unimported() {
    use purrminal_config::Config;

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    let leaf = "{type: 'app:local-tab', profile: {type: local, options: {command: FIXTURE_LAYOUT_ONLY}}}";
    let mut tree = format!(
        "{{type: 'app:split-tab', orientation: h, ratios: [1, 1, 1, 1], children: [{leaf}, {leaf}, {leaf}, {leaf}]}}"
    );
    for _ in 0..7 {
        tree = format!(
            "{{type: 'app:split-tab', orientation: v, ratios: [1, 1], children: [{tree}, {leaf}]}}"
        );
    }
    let yaml = format!(
        "profiles:\n  - id: deep-layout\n    type: split-layout\n    options: {{recoveryToken: {tree}}}\n"
    );
    fs::write(&source, &yaml).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(temp.path())
        .args(["source.yaml", "-"])
        .output()
        .unwrap();

    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    let stderr = std::str::from_utf8(&output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("needs more than eight split levels in Purrminal"));
    assert!(!stdout.contains("FIXTURE_LAYOUT_ONLY"));
    assert!(!stderr.contains("FIXTURE_LAYOUT_ONLY"));
    assert!(Config::from_toml_str(stdout).unwrap().profile("deep-layout").is_none());
    assert_eq!(fs::read_to_string(&source).unwrap(), yaml);
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn ssh_import_never_substitutes_a_different_endpoint_for_an_invalid_port() {
    use purrminal_config::{Config, ProfileKind};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    let yaml = br#"profileDefaults:
  ssh:
    options: {host: offline.invalid, user: test, port: '2222'}
groups:
  - id: overflow
    defaults: {ssh: {options: {port: 65558}}}
profiles:
  - {id: global, type: ssh}
  - {id: too-big, type: ssh, group: overflow}
  - {id: fraction, type: ssh, options: {port: 22.5}}
  - {id: text, type: ssh, options: {port: INVALID_FIXTURE_VALUE}}
  - {id: reset, type: ssh, group: overflow, options: {port: null}}
  - {id: highest, type: ssh, group: overflow, options: {port: 65535.0}}
"#;
    fs::write(&source, yaml).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(temp.path())
        .args(["source.yaml", "-"])
        .output()
        .unwrap();
    let stderr = std::str::from_utf8(&output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    let config = Config::from_toml_str(std::str::from_utf8(&output.stdout).unwrap()).unwrap();
    for (id, expected) in [
        ("global", 2222), ("too-big", 0), ("fraction", 0),
        ("text", 0), ("reset", 22), ("highest", 65535),
    ] {
        let ProfileKind::Ssh(o) = &config.profile(id).unwrap().kind else { panic!("{id}") };
        assert_eq!(o.port, expected, "{id}");
    }
    for row in 2..=4 {
        assert!(stderr.contains(&format!("ssh profile at source row {row}: options.port ")), "{stderr}");
    }
    assert_eq!(stderr.matches("not a valid TCP port").count(), 3);
    assert_eq!(stderr.matches("options.port: port 0").count(), 3);
    assert!(!stderr.contains("INVALID_FIXTURE_VALUE"));
    assert_eq!(fs::read(&source).unwrap(), yaml);
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn recovery_choice_is_root_scoped_and_does_not_require_terminal_options() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    for (yaml, expected) in [
        ("recoverTabs: null\n", false),
        ("recoverTabs: true\n", true),
        ("version: 8\nrecoverTabs: ~\nterminal: { recoverTabs: true }\n", false),
        ("version: 1\nrecoverTabs: null\nterminal: { recoverTabs: true }\n", true),
        ("version: 1\nrecoverTabs: true\nterminal: { recoverTabs: null }\n", false),
        ("recoverTabs: false\n", false),
        ("recoverTabs: false\nterminal: null\n", false),
        ("recoverTabs: true\nterminal: { recoverTabs: false }\n", true),
        ("terminal: { recoverTabs: false }\n", true),
        ("{}\n", true),
    ] {
        fs::write(&source, yaml).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .arg(&source).arg("-").output().unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        let config = purrminal_config::Config::from_toml_str(
            std::str::from_utf8(&output.stdout).unwrap(),
        ).unwrap();
        assert_eq!(config.terminal.recover_tabs, expected, "{yaml}");
        assert_eq!(fs::read_to_string(&source).unwrap(), yaml);
    }
}

#[test]
fn import_cannot_overwrite_its_own_yaml_even_with_force() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    let yaml = b"# Keep these original YAML bytes.\nrecoverTabs: false\n";
    fs::write(&source, yaml).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("source.yaml", temp.path().join("link.yaml")).unwrap();
    for out in [
        "source.yaml",
        "./source.yaml",
        "new-dir/../source.yaml",
        #[cfg(unix)]
        "link.yaml",
    ] {
        for flags in [&["--force"][..], &[]] {
            let output = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
                .current_dir(temp.path())
                .args(flags).args(["source.yaml", out]).output().unwrap();
            assert_eq!(output.status.code(), Some(1), "{flags:?} {out}");
            assert!(String::from_utf8_lossy(&output.stderr).contains("input YAML"), "{:?}", output.stderr);
            assert!(output.stdout.is_empty());
            assert_eq!(fs::read(&source).unwrap(), yaml);
            assert!(!temp.path().join(format!("{out}.lock")).exists());
        }
    }
}

#[test]
fn local_shell_tab_titles_follow_the_profile_and_its_direct_group() {
    use purrminal_config::Config;

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("titles.yaml");
    let dest = temp.path().join("settings.toml");
    let yaml = b"version: 8
profileDefaults: {local: {disableDynamicTitle: true}}
groups:
  - {id: parent, name: Parent, defaults: {local: {disableDynamicTitle: false}}}
  - {id: child, name: Child, parentGroupId: parent}
  - {id: direct, name: Display name, defaults: {local: {disableDynamicTitle: false}}}
profiles:
  - {id: inherited, type: local}
  - {id: grouped, type: local, group: direct}
  - {id: override, type: local, group: direct, disableDynamicTitle: true}
  - {id: allowed, type: local, disableDynamicTitle: false}
  - {id: reset, type: local, disableDynamicTitle: null}
  - {id: no-ancestry, type: local, group: child}
  - {id: name-not-id, type: local, group: Display name}
  - {id: wrong-scope, type: local, options: {disableDynamicTitle: false}}
";
    fs::write(&source, yaml).unwrap();
    let invoke = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(temp.path()).args(args).output().unwrap();
    let printed = invoke(&["titles.yaml", "-"]);
    assert!(printed.status.success(), "{:?}", printed.stderr);
    assert!(printed.stderr.is_empty(), "{:?}", printed.stderr);
    let config = Config::from_toml_str(std::str::from_utf8(&printed.stdout).unwrap()).unwrap();
    for (id, fixed) in [
        ("inherited", true), ("grouped", false), ("override", true), ("allowed", false),
        ("reset", false), ("no-ancestry", true), ("name-not-id", true), ("wrong-scope", true),
        // The application-generated shell isn't a saved Tabby profile.
        ("local:default", false),
    ] {
        assert_eq!(config.profile(id).unwrap().disable_dynamic_title, fixed, "{id}");
    }
    assert!(!dest.exists());
    fs::write(&dest, b"# keep existing config").unwrap();
    assert!(!invoke(&["titles.yaml", "settings.toml"]).status.success());
    assert_eq!(fs::read(&dest).unwrap(), b"# keep existing config");
    assert!(invoke(&["--force", "titles.yaml", "settings.toml"]).status.success());
    assert_eq!(fs::read(&dest).unwrap(), printed.stdout);
    assert_eq!(fs::read(&source).unwrap(), yaml);
}

#[test]
fn local_title_import_masks_lower_layers_and_warns_without_printing_values() {
    use purrminal_config::Config;

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("titles.yaml");
    for (defaults, group, profile, fixed, warned) in [
        ("{}", "{}", "", false, false),
        ("{local: {disableDynamicTitle: true}}", "{local: {disableDynamicTitle: null}}", "", false, false),
        ("{local: {disableDynamicTitle: PRIVATE_VALUE}}", "{local: {disableDynamicTitle: false}}", "", false, false),
        ("{local: {disableDynamicTitle: PRIVATE_VALUE}}", "{}", "", true, true),
        ("{}", "{local: {<<: {disableDynamicTitle: false}}}", "", true, true),
        ("{}", "{local: {<<: {disableDynamicTitle: true}, disableDynamicTitle: false}}", "", false, false),
        ("{}", "{local: {disableDynamicTitle: [PRIVATE_VALUE]}}", ", disableDynamicTitle: false", false, false),
    ] {
        let yaml = format!("version: 8\nprofileDefaults: {defaults}\ngroups: [{{id: g, defaults: {group}}}]\nprofiles: [{{type: local, id: sample, group: g{profile}}}]\n");
        fs::write(&source, &yaml).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .current_dir(temp.path()).args(["titles.yaml", "-"]).output().unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        let diagnostic = std::str::from_utf8(&out.stderr).unwrap();
        assert_eq!(diagnostic.contains("disableDynamicTitle"), warned);
        let toml = std::str::from_utf8(&out.stdout).unwrap();
        assert!(!diagnostic.contains("PRIVATE_VALUE") && !toml.contains("PRIVATE_VALUE"));
        assert_eq!(Config::from_toml_str(toml).unwrap().profile("sample").unwrap().disable_dynamic_title, fixed);
        assert_eq!(fs::read_to_string(&source).unwrap(), yaml);
    }
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn ssh_terminal_type_survives_provider_and_direct_group_defaults() {
    use purrminal_config::{Config, ProfileKind};
    let temp = tempfile::tempdir().unwrap();
    let yaml = r#"version: 8
profileDefaults: {ssh: {options: {term: screen-256color}}}
groups:
  - {id: devices, name: Appliance group, defaults: {ssh: {options: {term: '  vt100 '}}}}
  - {id: child, name: Child, parentGroupId: devices}
  - {id: reset, name: Reset, defaults: {ssh: {options: {term: null}}}}
profiles:
  - {type: ssh, id: global, options: {host: one.invalid}}
  - {type: ssh, id: group-a, group: devices, options: {host: two.invalid}}
  - {type: ssh, id: group-b, group: devices, options: {host: three.invalid}}
  - {type: ssh, id: own, group: devices, options: {host: four.invalid, term: ' VT220 '}}
  - {type: ssh, id: blank, group: devices, options: {host: five.invalid, term: '  '}}
  - {type: ssh, id: clear, group: devices, options: {host: six.invalid, term: null}}
  - {type: ssh, id: no-ancestry, group: child, options: {host: seven.invalid}}
  - {type: ssh, id: name-not-id, group: Appliance group, options: {host: eight.invalid}}
  - {type: ssh, id: reset-by-group, group: reset, options: {host: nine.invalid}}
  - {type: local, id: unaffected}
"#;
    let source = temp.path().join("source.yaml");
    let dest = temp.path().join("settings.toml");
    fs::write(&source, yaml).unwrap();
    let invoke = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(temp.path()).args(args).output().unwrap();
    let out = invoke(&["source.yaml", "-"]);
    assert!(out.status.success(), "{:?}", out.stderr);
    let cfg = Config::from_toml_str(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
    for (id, host, term) in [
        ("global", "one", "screen-256color"), ("group-a", "two", "vt100"),
        ("group-b", "three", "vt100"), ("own", "four", "VT220"),
        ("blank", "five", "xterm-256color"), ("clear", "six", "xterm-256color"),
        ("no-ancestry", "seven", "screen-256color"), ("name-not-id", "eight", "screen-256color"),
        ("reset-by-group", "nine", "xterm-256color"),
    ] {
        let ProfileKind::Ssh(o) = &cfg.profile(id).unwrap().kind else { panic!("{id}") };
        assert_eq!(o.term, term, "{id}");
        assert_eq!(o.host, format!("{host}.invalid"));
    }
    assert!(out.stderr.is_empty(), "{:?}", out.stderr);
    assert!(matches!(cfg.profile("unaffected").unwrap().kind, ProfileKind::Local(_)));
    assert!(!dest.exists());
    fs::write(&dest, b"# retain my settings").unwrap();
    assert!(!invoke(&["source.yaml", "settings.toml"]).status.success());
    assert_eq!(fs::read(&dest).unwrap(), b"# retain my settings");
    assert!(invoke(&["--force", "source.yaml", "settings.toml"]).status.success());
    assert_eq!(fs::read(&dest).unwrap(), out.stdout);
    assert_eq!(fs::read_to_string(&source).unwrap(), yaml);
}

#[test]
fn ssh_terminal_type_resets_without_coercion_or_leaking_an_invalid_value() {
    use purrminal_config::{Config, ProfileKind};
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    for (field, term) in [
        ("", "xterm-256color"),
        (", term: 1234", "xterm-256color"),
        (", term: false", "xterm-256color"),
        (", term: [PRIVATE_TERM]", "xterm-256color"),
        (", term: \"\\uFEFF\\u00a0vt220\\u2029\"", "vt220"),
        (", term: 'screen.xterm-256color'", "screen.xterm-256color"),
    ] {
        let yaml = format!("version: 8\nprofiles: [{{type: ssh, id: p, options: {{host: fixture.invalid{field}}}}}]\n");
        fs::write(&source, &yaml).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .arg(&source).arg("-").output().unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success() && !err.contains("PRIVATE_TERM"), "{err}");
        let toml = String::from_utf8(out.stdout).unwrap();
        assert!(!toml.contains("PRIVATE_TERM"));
        let cfg = Config::from_toml_str(&toml).unwrap();
        let ProfileKind::Ssh(o) = &cfg.profile("p").unwrap().kind else { panic!() };
        assert_eq!(o.term, term, "{field}");
    }
}

#[test]
fn extra_positionals_never_select_a_partial_destination() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    let yaml = b"language: zh-CN\n";
    fs::write(&source, yaml).unwrap();
    let invoke = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(temp.path()).args(args).output().unwrap();

    // Simulate an unquoted output path after shell tokenization. Even --force
    // must not interpret only the first part as a valid destination.
    fs::write(temp.path().join("my"), b"unrelated fixture").unwrap();
    for args in [
        &["--force", "source.yaml", "my", "settings.toml"][..],
        &["source.yaml", "missing/partial", "settings.toml"],
        &["source.yaml", "-", "extra"],
        &["no-such-input", "unused", "extra"],
    ] {
        let out = invoke(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("usage: purrminal-config-import"));
        assert_eq!(fs::read(&source).unwrap(), yaml);
        assert_eq!(fs::read(temp.path().join("my")).unwrap(), b"unrelated fixture");
        // No output parent, lock, or other side effect.
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
    }

    // Quoting a path with spaces supplies it as one argument and still works.
    let printed = invoke(&["source.yaml", "-"]);
    assert!(printed.status.success());
    let saved = invoke(&["source.yaml", "my settings.toml"]);
    assert!(saved.status.success());
    assert_eq!(fs::read(temp.path().join("my settings.toml")).unwrap(), printed.stdout);
    assert_eq!(fs::read(&source).unwrap(), yaml);
}

#[test]
fn terminal_font_weights_never_wrap_or_truncate_during_import() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    for (fields, expected, warnings) in [
        ("fontWeight: 66036, fontWeightBold: 800", (400, 800), &["fontWeight"][..]),
        ("fontWeight: 350, fontWeightBold: '66136'", (350, 700), &["fontWeightBold"]),
        ("fontWeight: 300.5, fontWeightBold: 99", (400, 700), &["fontWeight", "fontWeightBold"]),
        ("fontWeight: 901, fontWeightBold: .inf", (400, 700), &["fontWeight", "fontWeightBold"]),
        ("fontWeight: 'PRIVATE-VALUE', fontWeightBold: [123]", (400, 700), &["fontWeight", "fontWeightBold"]),
        ("fontWeight: 100, fontWeightBold: 900", (100, 900), &[]),
        ("fontWeight: '450', fontWeightBold: 650.0", (450, 650), &[]),
        ("fontWeight: null", (400, 700), &[]),
    ] {
        let yaml = format!("terminal: {{{fields}}}");
        fs::write(&source, &yaml).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .current_dir(temp.path()).args(["source.yaml", "-"]).output().unwrap();
        assert!(output.status.success(), "{fields}: {:?}", output.stderr);
        let appearance = purrminal_config::Config::from_toml_str(
            std::str::from_utf8(&output.stdout).unwrap(),
        ).unwrap().appearance;
        assert_eq!((appearance.font_weight, appearance.font_weight_bold), expected, "{fields}");
        let stderr = std::str::from_utf8(&output.stderr).unwrap();
        assert_eq!(stderr.lines().count(), warnings.len(), "{fields}: {stderr}");
        for key in warnings {
            assert!(stderr.contains(&format!("terminal.{key};")), "{fields}: {stderr}");
        }
        assert!(!stderr.contains("PRIVATE-VALUE"));
        assert_eq!(fs::read(&source).unwrap(), yaml.as_bytes());
    }
}

#[test]
fn unsupported_mouse_focus_warns_without_changing_the_imported_config() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    let import = |field: &str, notice: bool| {
        let yaml = format!("terminal:\n  paneResizeStep: 0.25\n  {field}\n");
        fs::write(&source, &yaml).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .current_dir(temp.path())
            .args(["source.yaml", "-"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{field}: {:?}", out.stderr);
        let diagnostics = std::str::from_utf8(&out.stderr).unwrap();
        assert_eq!(diagnostics.lines().count(), usize::from(notice), "{field}: {diagnostics}");
        assert_eq!(diagnostics.contains("terminal.focusFollowsMouse was not imported"), notice);
        assert_eq!(diagnostics.contains("before typing"), notice);
        assert!(!diagnostics.contains("PRIVATE_VALUE"));
        assert_eq!(fs::read(&source).unwrap(), yaml.as_bytes());
        out.stdout
    };
    let baseline = import("", false);
    for (value, notice) in [("true", true), ("false", false), ("null", false), ("[PRIVATE_VALUE]", true)] {
        assert_eq!(import(&format!("focusFollowsMouse: {value}"), notice), baseline);
    }
}

#[test]
fn explicitly_requested_html_copy_warns_without_changing_copy_on_select() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    for auto in [true, false] {
        let import = |field: &str| {
            let yaml = format!("terminal:\n  copyOnSelect: {auto}\n  {field}\n");
            fs::write(&source, &yaml).unwrap();
            let out = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
                .current_dir(temp.path())
                .args(["source.yaml", "-"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{field}: {:?}", out.stderr);
            assert_eq!(fs::read(&source).unwrap(), yaml.as_bytes());
            out
        };
        let baseline = import("");
        assert!(baseline.stderr.is_empty());
        let config = purrminal_config::Config::from_toml_str(
            std::str::from_utf8(&baseline.stdout).unwrap(),
        ).unwrap();
        assert_eq!(config.terminal.copy_on_select, auto);
        for value in ["true", "false", "null", "'true'", "[PRIVATE_VALUE]"] {
            let out = import(&format!("copyAsHTML: {value}"));
            assert_eq!(out.stdout, baseline.stdout, "{auto} / {value}");
            let warning = if value == "true" {
                "warning: terminal.copyAsHTML was not imported; terminal selections are copied as plain text only."
            } else {
                ""
            };
            assert_eq!(std::str::from_utf8(&out.stderr).unwrap().trim_end(), warning);
        }
    }
}

#[test]
fn unsupported_paste_flattening_warns_without_changing_the_confirmation_choice() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    for (setting, notice) in [
        ("", false),
        ("  replaceNewlinesWithSpacesOnPaste: false", false),
        ("  replaceNewlinesWithSpacesOnPaste: null", false),
        ("  replaceNewlinesWithSpacesOnPaste: true", true),
        ("  replaceNewlinesWithSpacesOnPaste: [PRIVATE_VALUE]", true),
    ] {
        for ask in [true, false] {
            let yaml = format!("terminal:\n  warnOnMultilinePaste: {ask}\n{setting}\n");
            fs::write(&source, &yaml).unwrap();
            let out = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
                .current_dir(temp.path())
                .args(["source.yaml", "-"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{:?}", out.stderr);
            let diagnostics = std::str::from_utf8(&out.stderr).unwrap();
            assert_eq!(diagnostics.matches("terminal.replaceNewlinesWithSpacesOnPaste").count(), usize::from(notice));
            assert_eq!(diagnostics.contains("line breaks may submit commands"), notice);
            assert_eq!(diagnostics.contains("warn_on_multiline_paste = true"), notice && !ask);
            assert!(!diagnostics.contains("PRIVATE_VALUE"));
            let text = std::str::from_utf8(&out.stdout).unwrap();
            let config = purrminal_config::Config::from_toml_str(text).unwrap();
            assert_eq!(config.terminal.warn_on_multiline_paste, ask);
            assert_eq!(fs::read(&source).unwrap(), yaml.as_bytes());
        }
    }
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn scrollback_import_keeps_explicit_zero_but_rejects_lossy_counts() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    for (raw, expected, invalid) in [
        ("0.9", 25_000, true),
        ("'1024.5'", 25_000, true),
        ("-1", 25_000, true),
        ("4294967296", 25_000, true),
        (".inf", 25_000, true),
        (".nan", 25_000, true),
        ("[PRIVATE_VALUE]", 25_000, true),
        ("null", 25_000, false),
        ("0", 0, false),
        ("'1e4'", 10_000, false),
        ("5000.0", 5_000, false),
        ("'4294967295'", u32::MAX, false),
    ] {
        let yaml = format!("terminal: {{scrollbackLines: {raw}}}");
        fs::write(&source, &yaml).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .arg(&source).arg("-").output().unwrap();
        assert!(out.status.success(), "{raw}: {:?}", out.stderr);
        let config = purrminal_config::Config::from_toml_str(
            std::str::from_utf8(&out.stdout).unwrap(),
        ).unwrap();
        assert_eq!(config.terminal.scrollback_lines, expected, "{raw}");
        let warnings = std::str::from_utf8(&out.stderr).unwrap();
        assert_eq!(warnings.matches("terminal.scrollbackLines").count(), usize::from(invalid), "{raw}");
        assert_eq!(warnings.contains("terminal.scrollback_lines"), expected == u32::MAX, "{raw}");
        assert!(!warnings.contains("PRIVATE_VALUE"));
        assert_eq!(fs::read(&source).unwrap(), yaml.as_bytes());
    }
}

#[test]
fn imported_word_separators_preserve_explicit_strings_only() {
    use purrminal_config::{Config, DEFAULT_WORD_SEPARATOR, MAX_WORD_SEPARATOR_BYTES};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.yaml");
    let limit = "é".repeat(MAX_WORD_SEPARATOR_BYTES / 2);
    let over = format!("{limit}x");
    for (setting, expected, flag, warn) in [
        ("", DEFAULT_WORD_SEPARATOR, None, false),
        ("wordSeparator: null", DEFAULT_WORD_SEPARATOR, None, false),
        ("wordSeparator: false", DEFAULT_WORD_SEPARATOR, None, true),
        ("wordSeparator: 42", DEFAULT_WORD_SEPARATOR, None, true),
        ("wordSeparator: [PRIVATE]", DEFAULT_WORD_SEPARATOR, None, true),
        ("wordSeparator: {key: PRIVATE}", DEFAULT_WORD_SEPARATOR, None, true),
        ("wordSeparator: !tag 'PRIVATE'", DEFAULT_WORD_SEPARATOR, None, true),
        ("wordSeparator: 'false'", "false", Some(true), false),
        ("wordSeparator: ''", "", Some(true), false),
        ("wordSeparator: ' /'", " /", Some(true), false),
        ("wordSeparator: ' ／'", " ／", Some(true), false),
        (&format!("wordSeparator: {DEFAULT_WORD_SEPARATOR:?}"), DEFAULT_WORD_SEPARATOR, Some(true), false),
        (&format!("wordSeparator: '{limit}'"), limit.as_str(), Some(true), false),
        (&format!("wordSeparator: '{over}'"), over.as_str(), Some(false), true),
    ] {
        let yaml = format!("terminal: {{{setting}}}");
        fs::write(&source, &yaml).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .current_dir(temp.path()).args(["source.yaml", "-"]).output().unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        let warnings = std::str::from_utf8(&out.stderr).unwrap();
        assert_eq!(warnings.matches("terminal.wordSeparator").count(), usize::from(warn));
        assert!(!warnings.contains("PRIVATE") && !warnings.contains('é'));
        let config = Config::from_toml_str(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
        assert_eq!(config.terminal.word_separator, expected);
        assert_eq!(config.terminal.use_word_separator, flag);
        assert_eq!(config.terminal.configured_word_separator(), (flag == Some(true)).then_some(expected));
        assert_eq!(fs::read(&source).unwrap(), yaml.as_bytes());
    }
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}
