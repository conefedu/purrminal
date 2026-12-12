use purrminal_config::{Config, ProfileKind};
use std::{fs, path::Path, process::Command};

fn preview(dir: &Path, fields: &str) -> (Config, String) {
    let yaml = format!("version: 8\nprofiles:\n  - {{id: local, type: local}}\n  - id: p\n    type: ssh\n    options: {{host: test.invalid, port: 2222{fields}}}\n");
    let source = dir.join("test.yaml");
    fs::write(&source, &yaml).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(dir)
        .args(["test.yaml", "-"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{:?}", result.stderr);
    assert_eq!(fs::read_to_string(&source).unwrap(), yaml);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    let toml = String::from_utf8(result.stdout).unwrap();
    let warnings = String::from_utf8(result.stderr).unwrap();
    assert!(!toml.contains("PRIVATE_VALUE") && !warnings.contains("PRIVATE_VALUE"));
    (Config::from_toml_str(&toml).unwrap(), warnings)
}

fn timing(config: &Config) -> (u32, u32, Option<u32>) {
    let ProfileKind::Ssh(o) = &config.profile("p").unwrap().kind else { panic!() };
    assert_eq!((o.host.as_str(), o.port), ("test.invalid", 2222));
    (o.keepalive_interval, o.keepalive_count_max, o.ready_timeout)
}

#[test]
fn representable_values_and_resets_round_trip_without_warnings() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, warnings) = preview(tmp.path(), "");
    assert_eq!(timing(&cfg), (5000, 10, None));
    assert!(warnings.is_empty());
    for (value, expected) in [
        ("null", (5000, 10, None)),
        ("0", (0, 0, Some(0))),
        ("'0'", (0, 0, Some(0))),
        ("2500.0", (2500, 2500, Some(2500))),
        ("4294967295", (u32::MAX, u32::MAX, Some(u32::MAX))),
        ("'4294967295'", (u32::MAX, u32::MAX, Some(u32::MAX))),
    ] {
        let fields = format!(", keepaliveInterval: {value}, keepaliveCountMax: {value}, readyTimeout: {value}");
        let (cfg, warnings) = preview(tmp.path(), &fields);
        assert_eq!(timing(&cfg), expected, "{value}");
        assert!(warnings.is_empty(), "{warnings}");
    }
}

#[test]
fn bad_values_never_wrap_or_truncate_and_warn_once_per_field() {
    let tmp = tempfile::tempdir().unwrap();
    for value in ["4294967296", "'4294967297'", "0.5", "'1.25'", "-1", ".nan", ".inf",
        "false", "[PRIVATE_VALUE]", "'PRIVATE_VALUE'", "'4294967295.0000000001'"]
    {
        let fields = format!(", keepaliveInterval: {value}, keepaliveCountMax: {value}, readyTimeout: {value}");
        let (cfg, warnings) = preview(tmp.path(), &fields);
        assert_eq!(timing(&cfg), (5000, 10, None), "{value}");
        assert_eq!(warnings.lines().count(), 3, "{value}: {warnings}");
        for field in ["keepaliveInterval", "keepaliveCountMax", "readyTimeout"] {
            assert!(warnings.contains(&format!("source row 2: options.{field} ")), "{warnings}");
        }
        assert!(!warnings.contains("test.invalid"));
    }
}

#[test]
fn malformed_count_does_not_reset_valid_interval_or_timeout() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, warnings) = preview(tmp.path(), ", keepaliveInterval: 250, keepaliveCountMax: 1.5, readyTimeout: '5900'");
    assert_eq!(timing(&cfg), (250, 10, Some(5900)));
    assert_eq!(warnings.lines().count(), 1);
    assert!(warnings.contains("keepaliveCountMax"));
}
