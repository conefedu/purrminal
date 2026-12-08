//! Real command entry point; no display, session, or user configuration needed.
#![cfg(target_os = "linux")]

use std::{fs, path::Path, process::{Command, Output}};

fn run_fixture(dir: &Path, row: &str, name: &str, token: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_purrminal"));
    command.arg("--import-tabby-layout").arg(dir.join("source.yaml")).args([row, name, "--default-shell"]);
    if let Some(token) = token {
        command.args(["--save", token]);
    }
    command.env("PURRMINAL_CONFIG", dir.join("config.toml")).env("HOME", dir).env("SHELL", "/bin/sh")
        .env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY")
        .env_remove("PURRMINAL_VAULT").env_remove("PURRMINAL_VAULT_PASSPHRASE")
        .output().unwrap()
}

#[test]
fn reviewed_local_layout_is_saved_only_after_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let source = path.join("source.yaml");
    let config = path.join("config.toml");
    let catalog = path.join("config.toml.named-layouts");
    let yaml = r#"profiles:
  - type: local
  - type: split-layout
    options:
      recoveryToken:
        type: app:split-tab
        orientation: h
        ratios: [1, 3]
        children:
          - type: app:local-tab
            profile: {type: local, options: {cwd: /, command: not-copied-from-tabby}}
          - type: app:local-tab
            profile: {type: local, options: {cwd: /tmp}}
"#;
    fs::write(&source, yaml).unwrap();
    let run = |name: &str, token: Option<&str>| run_fixture(path, "2", name, token);

    let preview = run("Work", None);
    assert!(preview.status.success(), "{}", String::from_utf8_lossy(&preview.stderr));
    let text = std::str::from_utf8(&preview.stdout).unwrap();
    assert!(text.contains("Side by side (25.0%)"));
    assert!(!text.contains("not-copied-from-tabby"));
    let token = text.lines().find_map(|s| s.strip_prefix("Plan SHA-256: ")).unwrap();
    assert_eq!(token.len(), 64);
    assert!(!catalog.exists());

    let changed = run("Changed", Some(token));
    assert!(!changed.status.success());
    assert!(String::from_utf8_lossy(&changed.stderr).contains("plan changed"));
    assert!(!catalog.exists());

    let save = run("Work", Some(token));
    assert!(save.status.success(), "{}", String::from_utf8_lossy(&save.stderr));
    let entries: Vec<_> = fs::read_dir(&catalog).unwrap().map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "toml")).collect();
    assert_eq!(entries.len(), 1);
    let before = fs::read_to_string(&entries[0]).unwrap();
    assert!(!before.contains("not-copied-from-tabby"));
    let record: toml::Value = toml::from_str(&before).unwrap();
    assert_eq!(record["name"].as_str(), Some("Work"));
    let nodes = record["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 3);
    assert_eq!(nodes[0]["ratio"].as_float(), Some(0.25));
    assert_eq!(nodes[1]["cwd"].as_str(), Some("/"));
    assert_eq!(nodes[2]["cwd"].as_str(), Some("/tmp"));

    let again = run("Work", Some(token));
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("already exists"));
    assert_eq!(fs::read_to_string(&entries[0]).unwrap(), before);
    assert_eq!(fs::read_to_string(&source).unwrap(), yaml);
    assert!(!config.exists());
}


#[test]
fn reviewed_multiway_import_keeps_order_proportions_and_nested_axis() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let source = path.join("source.yaml");
    let catalog = path.join("config.toml.named-layouts");
    let yaml = r#"profiles:
  - type: split-layout
    options:
      recoveryToken:
        type: app:split-tab
        orientation: h
        ratios: [1, 1, 19]
        children:
          - type: app:local-tab
            profile: {type: local, options: {cwd: /, command: PRIVATE_MARKER}}
          - type: app:local-tab
            profile: {type: local, options: {cwd: /tmp}}
          - type: app:split-tab
            orientation: v
            ratios: [3, 1]
            children:
              - {type: app:local-tab, profile: {type: local, options: {cwd: /usr}}}
              - {type: app:local-tab, profile: {type: local, options: {cwd: /}}}
"#;
    fs::write(&source, yaml).unwrap();
    let run = |token: Option<&str>| run_fixture(path, "1", "Three columns", token);
    let preview = run(None);
    assert!(preview.status.success(), "{}", String::from_utf8_lossy(&preview.stderr));
    let text = std::str::from_utf8(&preview.stdout).unwrap();
    assert!(text.contains("Side by side (9.5%)"));
    assert!(text.contains("Side by side (50.0%)"));
    assert!(text.contains("Stacked (75.0%)"));
    assert!(!text.contains("PRIVATE_MARKER"));
    let token = text.lines().find_map(|s| s.strip_prefix("Plan SHA-256: ")).unwrap();
    assert!(!catalog.exists());

    fs::write(&source, yaml.replace("[1, 1, 19]", "[2, 1, 19]")).unwrap();
    let stale = run(Some(token));
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("plan changed"));
    assert!(!catalog.exists());
    fs::write(&source, yaml).unwrap();

    let saved = run(Some(token));
    assert!(saved.status.success(), "{}", String::from_utf8_lossy(&saved.stderr));
    let records: Vec<_> = fs::read_dir(catalog).unwrap().map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "toml")).collect();
    assert_eq!(records.len(), 1);
    let stored = fs::read_to_string(&records[0]).unwrap();
    assert!(!stored.contains("PRIVATE_MARKER"));
    let record: toml::Value = toml::from_str(&stored).unwrap();
    assert_eq!(record["focus"].as_integer(), Some(0));
    let nodes = record["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 7);
    for (index, vertical, ratio) in [(0, false, 2.0f32 / 21.), (1, false, 0.5), (4, true, 0.75)] {
        assert_eq!(nodes[index]["vertical"].as_bool(), Some(vertical));
        assert_eq!(nodes[index]["ratio"].as_float().unwrap() as f32, ratio);
    }
    for (index, cwd) in [(2, "/"), (3, "/tmp"), (5, "/usr"), (6, "/")] {
        assert_eq!(nodes[index]["cwd"].as_str(), Some(cwd));
    }
    assert_eq!(fs::read_to_string(source).unwrap(), yaml);
    assert!(!path.join("config.toml").exists());
}
