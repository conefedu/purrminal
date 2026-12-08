use purrminal_config::{import::{import_tabby_yaml, local_split_source}, Config};
use std::{fs, process::Command};

const LAYOUT: &str = r#"
profiles:
  - type: split-layout
    options:
      recoveryToken:
        type: app:split-tab
        orientation: h
        ratios: [1, 1]
        children:
          - {type: 'app:local-tab', profile: {type: local, options: {cwd: /one}}}
          - {type: 'app:local-tab', profile: {type: local, options: {cwd: /two}}}
"#;

#[test]
fn encrypted_envelopes_and_ambiguous_markers_never_generate_replacement_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source.yaml");
    let target = tmp.path().join("keep.toml");
    let before = b"version = 1\n# preserve byte-for-byte\n";
    fs::write(&target, before).unwrap();
    for (prefix, reason) in [
        ("encrypted: true\nvault: {contents: PRIVATE_TEST_MARKER}\nconfigSync: {token: PRIVATE_TEST_MARKER}", "fully encrypted"),
        ("encrypted: true", "fully encrypted"),
        ("encrypted: true\nprofiles: [{id: PRIVATE_TEST_MARKER}, {id: PRIVATE_TEST_MARKER}]", "fully encrypted"),
        ("encrypted: 'false'", "boolean"),
        ("encrypted: {unexpected: PRIVATE_TEST_MARKER}", "boolean"),
        ("<<: {encrypted: true, vault: PRIVATE_TEST_MARKER}", "merge"),
    ] {
        fs::write(&source, prefix).unwrap();
        for destination in ["-", "keep.toml", "new/config.toml"] {
            let out = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
                .current_dir(tmp.path()).args(["--force", "source.yaml", destination])
                .output().unwrap();
            assert_eq!(out.status.code(), Some(1), "{reason}");
            assert!(out.stdout.is_empty());
            let diagnostic = String::from_utf8(out.stderr).unwrap();
            assert!(diagnostic.contains(reason), "{diagnostic}");
            assert!(!diagnostic.contains("PRIVATE_TEST_MARKER"));
        }
        assert_eq!(fs::read(&source).unwrap(), prefix.as_bytes());
        assert_eq!(fs::read(&target).unwrap(), before);
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
    }
}

#[test]
fn clear_profile_data_with_a_separate_credentials_vault_still_imports_without_secret_content() {
    for marker in ["", "encrypted: false\n", "encrypted: null\n"] {
        let src = format!("{marker}vault: {{contents: PRIVATE_TEST_MARKER}}\nprofiles: [{{name: Plain, id: plain, type: local}}]");
        let report = import_tabby_yaml(&src).unwrap();
        assert_eq!(report.warnings, ["Tabby vault is present; stored secrets were not imported"]);
        let text = report.config.to_toml_string().unwrap();
        assert!(!text.contains("PRIVATE_TEST_MARKER"));
        assert_eq!(Config::from_toml_str(&text).unwrap().profile("plain").unwrap().name, "Plain");
    }
}

#[test]
fn explicit_layout_projection_rejects_encrypted_source_even_beside_a_valid_plain_row() {
    assert!(local_split_source(LAYOUT, 1).is_ok());
    for (markers, reason) in [
        ("encrypted: true\nvault: PRIVATE_TEST_MARKER\n", "fully encrypted"),
        ("encrypted: PRIVATE_TEST_MARKER\n", "boolean"),
    ] {
        let error = local_split_source(&format!("{markers}{LAYOUT}"), 1).unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
        assert!(!error.contains("PRIVATE_TEST_MARKER"));
    }
}
