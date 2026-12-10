use purrminal_config::{import::import_tabby_yaml, Config};
use std::{fs, process::Command};

#[test]
fn cli_counts_source_profiles_not_generated_shells() {
    for (yaml, source_rows, stored_rows) in [
        ("{}", 0, 1),
        ("profiles: [{type: unsupported}]", 0, 1),
        ("profiles: [{type: local}]", 1, 2),
        ("terminal: {profile: 'local:default'}\nprofiles: [{type: local, id: 'local:default'}]", 1, 1),
        ("profiles: [{type: local, id: 'local:default'}, {type: local, id: 'local:default-2'}]", 2, 3),
        ("profiles: [{type: ssh, id: fixture, options: {host: example.invalid, password: SECRET_FIXTURE}}]", 1, 2),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let input = tmp.path().join("in.yaml");
        fs::write(&input, yaml).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .current_dir(tmp.path())
            .args(["in.yaml", "out.toml"])
            .output().unwrap();
        let stderr = std::str::from_utf8(&out.stderr).unwrap();
        assert!(out.status.success());
        assert!(stderr.lines().any(|line| line.starts_with(&format!("imported {source_rows} profiles,"))),
            "source rows {source_rows}, diagnostic: {stderr}");
        assert!(out.stdout.is_empty());
        assert!(!stderr.contains("SECRET_FIXTURE"));
        assert_eq!(fs::read_to_string(input).unwrap(), yaml);
        let disk = fs::read_to_string(tmp.path().join("out.toml")).unwrap();
        assert!(!disk.contains("SECRET_FIXTURE"));
        let stored = Config::from_toml_str(&disk).unwrap();
        assert_eq!(stored.profiles.len(), stored_rows);
        assert_eq!(stored, import_tabby_yaml(yaml).unwrap().config);
    }
}

#[test]
fn identical_normalized_configs_do_not_imply_identical_row_origins() {
    let generated = import_tabby_yaml("{}").unwrap();
    let explicit = import_tabby_yaml(
        "terminal: {profile: 'local:default'}\nprofiles: [{type: local, id: 'local:default', name: Default shell}]",
    ).unwrap();
    assert_eq!(generated.config, explicit.config);
    assert_eq!(generated.config.to_toml_string().unwrap(), explicit.config.to_toml_string().unwrap());
    assert_eq!(generated.source_profile_rows().count(), 0);
    assert_eq!(explicit.source_profile_rows().count(), 1);
}

#[test]
fn collisions_keep_real_source_rows_and_their_output_indices() {
    let report = import_tabby_yaml(
        "profiles: [{type: unsupported, id: 'local:default'}, {type: local, id: 'local:default-2'},\n\
         {type: local}, {type: local, id: 'local:imported:2'}]",
    ).unwrap();
    assert_eq!(report.fallback_added.as_deref(), Some("local:default-3"));
    let rows: Vec<_> = report.source_profile_rows().map(|(i, p)| (i, p.id.as_str())).collect();
    assert_eq!(rows, [(1, "local:default-2"), (2, "local:imported:2-2"), (3, "local:imported:2")]);
}

#[test]
fn previewing_source_rows_does_not_change_config_or_input_files() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("in.yaml");
    let fixture = "profiles: [{id: lab, type: ssh, options: {host: example.invalid, password: SECRET_FIXTURE}}]";
    fs::write(&input, fixture).unwrap();
    // '-' uses the existing stdout-only conversion path and must not create a config or lock.
    let output = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(tmp.path()).args(["in.yaml", "-"]).output().unwrap();
    assert!(output.status.success());
    let body = std::str::from_utf8(&output.stdout).unwrap();
    assert!(!body.contains("SECRET_FIXTURE"));
    assert!(!std::str::from_utf8(&output.stderr).unwrap().contains("SECRET_FIXTURE"));
    let report = import_tabby_yaml(fixture).unwrap();
    let before = report.config.to_toml_string().unwrap();
    assert_eq!(report.source_profile_rows().count(), 1);
    assert_eq!(report.config.to_toml_string().unwrap(), before);
    assert_eq!(body, before);
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    assert_eq!(fs::read_to_string(input).unwrap(), fixture);
}
