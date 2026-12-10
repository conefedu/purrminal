use purrminal_config::import::{import_tabby_yaml, SourceIdForm as Id, SourceProvider as Ty, SourceTable as Tbl};
use std::{fs, io::Write, path::Path, process::{Command, Output, Stdio}};

#[test]
fn distinguishes_the_original_yaml_even_when_the_native_toml_is_identical() {
    for (lhs, rhs, form) in [
        ("", "local:imported:0", Id::Absent),
        (", id: null", "local:imported:0", Id::Null),
        (", id: 12", "12", Id::Number),
        (", id: true", "true", Id::Boolean),
        (", id: {hidden: 1}", "local:imported:0", Id::Other),
        (", id: !custom synthetic", "local:imported:0", Id::Other),
    ] {
        let a = import_tabby_yaml(&format!("profiles: [{{type: local{lhs}}}]")).unwrap();
        let b = import_tabby_yaml(&format!("profiles: [{{type: local, id: '{rhs}'}}]")).unwrap();
        assert_eq!(a.config.to_toml_string().unwrap(), b.config.to_toml_string().unwrap());
        assert_eq!(a.profile_origins()[0].source_id, form);
        assert_eq!(b.profile_origins()[0].source_id, Id::Text);
        assert_eq!(a.profile_origins()[0].source_type, Ty::Local);
    }
}

#[test]
fn mixed_tables_keep_separate_source_rows_skips_and_fallback_offsets() {
    let mut r = import_tabby_yaml(r#"
version: 2
profiles:
  - {id: skipped-text-id, type: private-unknown-provider}
  - {id: local:imported:2, type: local}
  - {type: local}
  - {type: split-layout, id: unimplemented}
ssh: {connections: [{id: discarded-ssh-id, host: test.invalid}]}
serial: {connections: [{name: test, type: ssh, port: fixture-port}]}
"#).unwrap();
    let receipt: Vec<_> = r.profile_origins().iter()
        .map(|p| (p.table, p.source_row, p.source_type, p.source_id, p.output_row)).collect();
    assert_eq!(receipt, [
        (Tbl::Profiles, 1, Ty::OtherText, Id::Text, None),
        (Tbl::Profiles, 2, Ty::Local, Id::Text, Some(2)),
        (Tbl::Profiles, 3, Ty::Local, Id::Absent, Some(3)),
        (Tbl::Profiles, 4, Ty::SplitLayout, Id::Text, None),
        (Tbl::LegacySsh, 1, Ty::TableDefined, Id::Text, Some(4)),
        (Tbl::LegacySerial, 1, Ty::TableDefined, Id::Absent, Some(5)),
    ]);
    assert_eq!(r.config.profiles[2].id, "local:imported:2-2");
    assert_eq!(r.fallback_output_row(), Some(1));
    // The receipt cannot be made to appear fresh for a mutated config.
    let original = r.profile_origins().to_vec();
    r.config.profiles.clear();
    r.fallback_added = None;
    assert_eq!(r.profile_origins(), &original);
    assert_eq!(r.fallback_output_row(), Some(1));
    let debug = format!("{original:?}");
    for private in ["test.invalid", "fixture-port", "discarded-ssh-id", "skipped-text-id", "private-unknown-provider"] {
        assert!(!debug.contains(private));
    }
}

#[test]
fn legacy_replacement_is_recorded_at_migration_not_inferred_from_ids() {
    let r = import_tabby_yaml(r#"
version: 1
profiles: []
terminal: {profiles: [{id: old-local, name: Demo}, {name: Second}]}
ssh: {connections: [{id: 5, host: sample.invalid}]}
serial: {connections: [{id: true, port: demo}]}
"#).unwrap();
    let rows: Vec<_> = r.profile_origins().iter()
        .map(|p| (p.table, p.source_row, p.source_id, p.output_row)).collect();
    assert_eq!(rows, [
        (Tbl::LegacyShells, 1, Id::Text, Some(2)),
        (Tbl::LegacyShells, 2, Id::Absent, Some(3)),
        (Tbl::LegacySsh, 1, Id::Number, Some(4)),
        (Tbl::LegacySerial, 1, Id::Boolean, Some(5)),
    ]);
    // Ignored old tables at modern config versions are not source observations.
    let r = import_tabby_yaml("version: 8\nssh: {connections: [{host: unused.invalid}]}").unwrap();
    assert!(r.profile_origins().is_empty());
    assert_eq!(r.fallback_output_row(), Some(1));
}

#[test]
fn literal_stock_shell_has_a_source_but_a_generated_stock_shell_does_not() {
    let empty = import_tabby_yaml("{}").unwrap();
    let explicit = import_tabby_yaml("profiles: [{id: 'local:default', name: Default shell, type: local}]\nterminal: {profile: 'local:default'}").unwrap();
    assert_eq!(explicit.config.to_toml_string().unwrap(), empty.config.to_toml_string().unwrap());
    assert!(empty.profile_origins().is_empty());
    assert_eq!(empty.fallback_output_row(), Some(1));
    assert_eq!(explicit.profile_origins().len(), 1);
    assert_eq!(explicit.profile_origins()[0].output_row, Some(1));
    assert_eq!(explicit.fallback_output_row(), None);
}

#[test]
fn unexpanded_merge_or_tagged_row_is_not_marked_as_literal() {
    let r = import_tabby_yaml("profiles:\n  - {<<: {extra: true}, type: telnet, id: fixture}\n  - !tagged {id: other, type: telnet}\n  - {type: 4, id: 2}\n  - {}").unwrap();
    let rows: Vec<_> = r.profile_origins().iter().map(|p| (p.source_id, p.source_type)).collect();
    assert_eq!(rows, [(Id::Unresolved, Ty::NotLiteral), (Id::Unresolved, Ty::NotLiteral),
        (Id::Number, Ty::NotLiteral), (Id::Absent, Ty::NotLiteral)]);
}

fn cli(cwd: &Path, args: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(cwd).env("HOME", cwd).env("XDG_CONFIG_HOME", cwd)
        .args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn stdin_inspection_reports_only_anonymous_positions_without_writes() {
    let dir = tempfile::tempdir().unwrap();
    let out = cli(dir.path(), &["--inspect-profile-origins"], b"profiles: [{id: DoNotPrint, type: local, options: {command: NEVER_RUN}}, {id: 3, type: skip-name}]");
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap().lines().collect::<Vec<_>>(), [
        "source-table source-row source-type source-id-form output-row",
        "(generated-fallback) - - - 1",
        "profiles 1 local text 2",
        "profiles 2 other-text number (skipped)",
    ]);
    assert!(out.stderr.is_empty());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn blocked_documents_or_arguments_never_emit_partial_rows_or_source_values() {
    let dir = tempfile::tempdir().unwrap();
    let many = format!("profiles:\n{}", "  - {type: unsupported}\n".repeat(4097));
    for source in [
        b"profiles: [{type: local, id: PRIVATE}, {type: unknown, id: PRIVATE}]".as_slice(),
        b"profiles: [{type: local, id: 2}, {type: split-layout, id: '2'}]",
        b"encrypted: true\nprofiles: [{type: local, id: PRIVATE}]",
        b"*PRIVATE", &[0xff], &vec![b' '; 1024*1024 + 1], many.as_bytes(),
    ] {
        let out = cli(dir.path(), &["--inspect-profile-origins"], source);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("PRIVATE"));
    }
    for args in [
        vec!["--inspect-profile-origins", "bad.yaml", "out.toml"],
        vec!["--force", "--inspect-profile-origins"],
    ] {
        let out = cli(dir.path(), &args, b"");
        assert!(!out.status.success() && out.stdout.is_empty());
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}
