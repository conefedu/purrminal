use purrminal_config::{Config, ProfileKind};
use std::{fs, process::Command};

fn preview(yaml: &str) -> (Config, String) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("test.yaml");
    fs::write(&source, yaml).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .args(["test.yaml", "-"])
        .output()
        .unwrap();
    let warnings = String::from_utf8(result.stderr).unwrap();
    assert!(result.status.success(), "{warnings}");
    assert_eq!(fs::read_to_string(source).unwrap(), yaml);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    let toml = String::from_utf8(result.stdout).unwrap();
    (Config::from_toml_str(&toml).unwrap(), warnings)
}

#[test]
fn preserved_settings_warn_once_per_source_row_without_echoing_values() {
    let (config, warnings) = preview(
        "version: 8
profiles:
  - {id: local, type: local}
  - {id: first, name: PRIVATE, type: ssh, options: {host: PRIVATE.invalid, x11: true, cwd: /PRIVATE, skipBanner: true}}
  - {id: second, name: PRIVATE, type: ssh, options: {host: PRIVATE.invalid, cwd: /OTHER}}
",
    );
    let ProfileKind::Ssh(first) = &config.profile("first").unwrap().kind else {
        panic!()
    };
    assert!(first.x11 && first.skip_banner);
    assert_eq!(first.cwd.as_deref(), Some("/PRIVATE"));
    let ProfileKind::Ssh(second) = &config.profile("second").unwrap().kind else {
        panic!()
    };
    assert!(!second.x11 && !second.skip_banner);
    assert_eq!(second.cwd.as_deref(), Some("/OTHER"));
    assert_eq!(
        warnings,
        "warning: profiles row 2: native SSH sessions do not apply these imported settings: x11, cwd, skipBanner\n\
         warning: profiles row 3: native SSH sessions do not apply these imported settings: cwd\n"
    );
}

#[test]
fn legacy_connections_use_the_original_table_and_row() {
    let (_, warnings) = preview(
        "version: 2
profiles:
  - {id: local, type: local}
ssh:
  connections:
    - {name: PRIVATE, host: PRIVATE.invalid, skipBanner: true}
",
    );
    assert_eq!(
        warnings,
        "warning: ssh.connections row 1: native SSH sessions do not apply these imported settings: skipBanner\n"
    );
}

#[test]
fn defaults_resets_and_supported_options_stay_quiet() {
    let (_, warnings) = preview(
        "version: 8
profiles:
  - {id: local, type: local, options: {cwd: /PRIVATE}}
  - {id: first, type: ssh, options: {host: PRIVATE.invalid, x11: false, cwd: '', skipBanner: false, agentForward: true, term: screen}}
  - {id: second, type: ssh, options: {host: PRIVATE.invalid, x11: null, cwd: null, skipBanner: null}}
  - {id: third, type: ssh, options: {host: PRIVATE.invalid}}
",
    );
    assert!(warnings.is_empty(), "{warnings}");
}
